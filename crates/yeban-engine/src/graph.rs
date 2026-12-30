//! 内部 PDC（Plugin Delay Compensation）拓扑与环形延迟线。

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;
use yeban_model::{EntityId, RoutingGraph, RoutingKind, TrackV3, YebanProjectV1};

/// PDC 计算的错误类型。
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PdcError {
    /// 指定的 master 节点不在 `RoutingGraph::nodes` 里。
    #[error("PDC: master node is not present in routing graph nodes")]
    UnknownMaster {
        /// 传入的 master 身份。
        master: EntityId,
    },

    /// 某条边的端点不在 `RoutingGraph::nodes` 里。
    #[error("PDC: routing edge endpoint is not present in routing graph nodes")]
    DanglingEdge {
        /// 缺失的节点身份。
        node: EntityId,
    },

    /// 路由图成环。`nodes` 是拓扑排序**无法消化**的节点（按键升序，确定性）。
    #[error("PDC: routing graph contains a cycle ({} unresolved nodes)", nodes.len())]
    Cycle {
        /// 参与环（或依赖环）的节点，按键升序。
        nodes: Vec<EntityId>,
    },
}

/// 每个节点的**自身处理延迟**（采样点）[ARCH-PDC-001]。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LatencyTable {
    entries: BTreeMap<EntityId, u32>,
}

impl LatencyTable {
    /// 空表（全部节点延迟为 0）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记/覆盖一个节点的处理延迟。
    pub fn set(&mut self, node: EntityId, latency_samples: u32) {
        if latency_samples == 0 {
            self.entries.remove(&node);
        } else {
            self.entries.insert(node, latency_samples);
        }
    }

    /// 读取一个节点的处理延迟（未登记为 0）。
    #[must_use]
    pub fn get(&self, node: &EntityId) -> u32 {
        self.entries.get(node).copied().unwrap_or(0)
    }

    /// 在节点**已有**自身延迟上追加一段（饱和相加；`extra_samples == 0` 是空操作）。
    pub fn add(&mut self, node: EntityId, extra_samples: u32) {
        if extra_samples == 0 {
            return;
        }
        let current = self.get(&node);
        self.set(node, current.saturating_add(extra_samples));
    }

    /// 已登记的条目数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否没有任何非零条目。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按键升序迭代（确定性）。
    pub fn iter(&self) -> impl Iterator<Item = (&EntityId, &u32)> {
        self.entries.iter()
    }

    /// 从整个工程投影出延迟表 [ARCH-PDC-001]。
    #[must_use]
    pub fn from_project(project: &YebanProjectV1) -> Self {
        Self::from_tracks(&project.tracks)
    }

    /// 从工程音轨集合投影出延迟表 [ARCH-PDC-001]（仅声明值）。
    #[must_use]
    pub fn from_tracks(tracks: &BTreeMap<EntityId, TrackV3>) -> Self {
        let mut table = Self::new();
        for (id, track) in tracks {
            let mut node_latency = 0u32;
            for device in &track.devices {
                if !device.bypassed {
                    node_latency = node_latency.saturating_add(device.latency_samples);
                }
            }
            table.set(*id, node_latency);
        }
        table
    }

    /// ⭐ 统一实时/离线 PDC 延迟表（`ADR-0078`）：在声明延迟基础上叠加内置器件推导延迟
    /// （限制器前瞻、磁带过采样/调制中心延迟、软削波过采样级联）以及逐件 `lane_chains` 并行最大延迟。
    #[must_use]
    pub fn from_project_with_derived(project: &YebanProjectV1) -> Self {
        Self::from_tracks_with_derived(&project.tracks, project.sample_rate().hz())
    }

    /// 同 [`Self::from_project_with_derived`]，按显式采样率推导。
    #[must_use]
    pub fn from_tracks_with_derived(
        tracks: &BTreeMap<EntityId, TrackV3>,
        sample_rate: u32,
    ) -> Self {
        let mut table = Self::new();
        for (id, track) in tracks {
            let mut node_latency = derived_devices_latency(&track.devices, sample_rate);
            let max_lane = track
                .lane_chains
                .iter()
                .map(|chain| derived_devices_latency(&chain.devices, sample_rate))
                .max()
                .unwrap_or(0);
            node_latency = node_latency.saturating_add(max_lane);
            table.set(*id, node_latency);
        }
        table
    }
}

/// 一次 PDC 计算的结果：拓扑序 + 每节点累积延迟 + 每节点补偿延迟。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PdcPlan {
    order: Vec<EntityId>,
    latency: BTreeMap<EntityId, u32>,
    arrival: BTreeMap<EntityId, u32>,
    compensation: BTreeMap<EntityId, u32>,
    /// ⭐ **stage 21**：`remaining(v)` —— 从 `v` 的**输出端**到主总线**求和输入端**
    downstream: BTreeMap<EntityId, u32>,
    /// ⭐ **stage 21**：`D_chain(v) = max over 后继 s of ( L(s) − arrival(v) )` ——
    chain_compensation: BTreeMap<EntityId, u32>,
    /// ⭐ **stage 26 —— 逐边补偿 `D(u→s) = L(s) − arrival(u)`**（`(源, 目的)` 升序）。
    edge_compensation: BTreeMap<(EntityId, EntityId), u32>,
    excluded: Vec<EntityId>,
    total_latency: u32,
    output_latency: u32,
}

impl PdcPlan {
    /// 计算 PDC 计划 [ARCH-PDC-001]。
    pub fn compute(
        graph: &RoutingGraph,
        master: EntityId,
        latencies: &LatencyTable,
    ) -> Result<Self, PdcError> {
        let nodes: BTreeSet<EntityId> = graph.nodes.iter().copied().collect();
        if !nodes.contains(&master) {
            return Err(PdcError::UnknownMaster { master });
        }

        let mut successors: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut predecessors: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        for edge in graph.edges.values() {
            if edge.kind == RoutingKind::Sidechain {
                continue;
            }
            for endpoint in [edge.source_node, edge.destination_node] {
                if !nodes.contains(&endpoint) {
                    return Err(PdcError::DanglingEdge { node: endpoint });
                }
            }
            successors
                .entry(edge.source_node)
                .or_default()
                .push(edge.destination_node);
            predecessors
                .entry(edge.destination_node)
                .or_default()
                .push(edge.source_node);
        }
        for list in successors.values_mut() {
            list.sort_unstable();
            list.dedup();
        }
        for list in predecessors.values_mut() {
            list.sort_unstable();
            list.dedup();
        }

        let mut indegree: BTreeMap<EntityId, usize> = BTreeMap::new();
        for node in &nodes {
            indegree.insert(*node, predecessors.get(node).map_or(0, Vec::len));
        }
        let mut ready: BTreeSet<EntityId> = indegree
            .iter()
            .filter(|(_, degree)| **degree == 0)
            .map(|(node, _)| *node)
            .collect();
        let mut order: Vec<EntityId> = Vec::with_capacity(nodes.len());
        while let Some(&node) = ready.iter().next() {
            ready.remove(&node);
            order.push(node);
            if let Some(next) = successors.get(&node) {
                for successor in next {
                    if let Some(degree) = indegree.get_mut(successor) {
                        *degree = degree.saturating_sub(1);
                        if *degree == 0 {
                            ready.insert(*successor);
                        }
                    }
                }
            }
        }
        if order.len() != nodes.len() {
            let unresolved: Vec<EntityId> = nodes
                .iter()
                .copied()
                .filter(|node| !order.contains(node))
                .collect();
            return Err(PdcError::Cycle { nodes: unresolved });
        }

        let mut latency: BTreeMap<EntityId, u32> = BTreeMap::new();
        let mut arrival: BTreeMap<EntityId, u32> = BTreeMap::new();
        for node in &order {
            let mut longest_input = 0u32;
            if let Some(sources) = predecessors.get(node) {
                for source in sources {
                    let candidate = arrival.get(source).copied().unwrap_or(0);
                    if candidate > longest_input {
                        longest_input = candidate;
                    }
                }
            }
            latency.insert(*node, longest_input);
            arrival.insert(*node, longest_input.saturating_add(latencies.get(node)));
        }
        let total_latency = latency.get(&master).copied().unwrap_or(0);
        let output_latency = arrival.get(&master).copied().unwrap_or(0);

        let mut reachable: BTreeSet<EntityId> = BTreeSet::new();
        let mut stack: Vec<EntityId> = vec![master];
        reachable.insert(master);
        while let Some(node) = stack.pop() {
            if let Some(sources) = predecessors.get(&node) {
                for source in sources {
                    if reachable.insert(*source) {
                        stack.push(*source);
                    }
                }
            }
        }

        let mut compensation: BTreeMap<EntityId, u32> = BTreeMap::new();
        for node in &reachable {
            let node_arrival = arrival.get(node).copied().unwrap_or(0);
            compensation.insert(*node, total_latency.saturating_sub(node_arrival));
        }
        let mut downstream: BTreeMap<EntityId, u32> = BTreeMap::new();
        for node in order.iter().rev() {
            let mut longest_rest = 0u32;
            if let Some(next) = successors.get(node) {
                for successor in next {
                    let rest = if successor == &master {
                        0
                    } else {
                        latencies
                            .get(successor)
                            .saturating_add(downstream.get(successor).copied().unwrap_or(0))
                    };
                    if rest > longest_rest {
                        longest_rest = rest;
                    }
                }
            }
            downstream.insert(*node, longest_rest);
        }
        let reachable_latency = |node: &EntityId| -> u32 {
            if node == &master {
                total_latency
            } else {
                latency.get(node).copied().unwrap_or(0)
            }
        };
        let mut chain_compensation: BTreeMap<EntityId, u32> = BTreeMap::new();
        for node in &reachable {
            if node == &master {
                chain_compensation.insert(*node, 0);
                continue;
            }
            let node_arrival = arrival.get(node).copied().unwrap_or(0);
            let mut wanted = 0u32;
            if let Some(next) = successors.get(node) {
                for successor in next {
                    let target = reachable_latency(successor);
                    let need = target.saturating_sub(node_arrival);
                    if need > wanted {
                        wanted = need;
                    }
                }
            }
            chain_compensation.insert(*node, wanted);
        }

        let mut edge_compensation: BTreeMap<(EntityId, EntityId), u32> = BTreeMap::new();
        for node in &reachable {
            let node_arrival = arrival.get(node).copied().unwrap_or(0);
            if let Some(next) = successors.get(node) {
                for successor in next {
                    if !reachable.contains(successor) {
                        continue;
                    }
                    let need = if node == &master {
                        0
                    } else {
                        reachable_latency(successor).saturating_sub(node_arrival)
                    };
                    edge_compensation.insert((*node, *successor), need);
                }
            }
        }

        let excluded: Vec<EntityId> = nodes
            .iter()
            .copied()
            .filter(|node| !reachable.contains(node))
            .collect();

        Ok(Self {
            order,
            latency,
            arrival,
            compensation,
            downstream,
            chain_compensation,
            edge_compensation,
            excluded,
            total_latency,
            output_latency,
        })
    }

    /// 拓扑序（节点身份，全部节点；确定性）。
    #[must_use]
    pub fn order(&self) -> &[EntityId] {
        &self.order
    }

    /// `L(v)`：到达 `v` 输入端的最长累积延迟。未在图中则返回 `None`。
    #[must_use]
    pub fn latency(&self, node: &EntityId) -> Option<u32> {
        self.latency.get(node).copied()
    }

    /// `arrival(v) = L(v) + own_latency(v)`；`v` 不可达 master 时返回 `None`。
    #[must_use]
    pub fn arrival(&self, node: &EntityId) -> Option<u32> {
        if self.compensation.contains_key(node) {
            self.arrival.get(node).copied()
        } else {
            None
        }
    }

    /// ⭐ **stage 21**：`remaining(v)` —— 从 `v` 输出端到主总线求和输入端的最长
    #[must_use]
    pub fn downstream(&self, node: &EntityId) -> Option<u32> {
        self.downstream.get(node).copied()
    }

    /// ⭐ **stage 21**：**下游求和式**补偿 `D_chain(v) = max over 后继 s of (L(s) − arrival(v))`。
    #[must_use]
    pub fn chain_compensation(&self, node: &EntityId) -> Option<u32> {
        self.chain_compensation.get(node).copied()
    }

    /// 按 `EntityId` 升序的全部下游式补偿（`master` 自己的值恒为 0，故不单独过滤）。
    pub fn chain_compensations(&self) -> impl Iterator<Item = (&EntityId, &u32)> {
        self.chain_compensation.iter()
    }

    /// ⭐ **stage 26**：`u → s` 这一条边的补偿量 `D(u→s)`（采样点）。
    #[must_use]
    pub fn edge_compensation(&self, from: &EntityId, to: &EntityId) -> Option<u32> {
        self.edge_compensation.get(&(*from, *to)).copied()
    }

    /// 全部逐边补偿，按 `(源, 目的)` 升序。
    pub fn edge_compensations(&self) -> impl Iterator<Item = ((&EntityId, &EntityId), &u32)> {
        self.edge_compensation
            .iter()
            .map(|((from, to), shift)| ((from, to), shift))
    }

    /// 逐边表里最大的一个补偿量（0 = 全表都是直通）。
    #[must_use]
    pub fn max_edge_compensation(&self) -> u32 {
        self.edge_compensation.values().copied().max().unwrap_or(0)
    }

    /// `D(v) = L_max - arrival(v)`；`v` 不可达 master 时返回 `None`（无对齐意义）。
    #[must_use]
    pub fn compensation(&self, node: &EntityId) -> Option<u32> {
        self.compensation.get(node).copied()
    }

    /// 关键路径总延迟 `L_max` = 求和节点**输入端**的最长支路延迟 [ARCH-PDC-001]。
    #[must_use]
    pub fn total_latency(&self) -> u32 {
        self.total_latency
    }

    /// 引擎**输出**总延迟：`arrival(master) = L_max + own_latency(master)`（采样点）。
    #[must_use]
    pub fn output_latency(&self) -> u32 {
        self.output_latency
    }

    /// 不参与 master 求和（因此无需补偿）的节点，按键升序。
    #[must_use]
    pub fn excluded(&self) -> &[EntityId] {
        &self.excluded
    }

    /// 需要插入延迟线的节点数。
    #[must_use]
    pub fn compensated_len(&self) -> usize {
        self.compensation.len()
    }
}

/// 预分配的单通道环形延迟线 [ARCH-PDC-002]。
#[derive(Clone, Debug)]
pub struct DelayLine {
    buffer: Vec<f32>,
    /// ⭐ stage 8：**右声道环**（与 `buffer` 同容量、同游标）。
    buffer_r: Vec<f32>,
    write: usize,
    delay: usize,
    /// 播放期重新武装延迟时的旧延迟（用于 64 采样交叉淡化防咔哒）。
    prev_delay: usize,
    /// 交叉淡化进度（`>= DELAY_XFADE_FRAMES` 表示已完成）。
    xfade_pos: usize,
    /// Freshly-armed buffer write-side fade-in counter so delayed signal emergence
    /// ramps smoothly from 0.0 instead of hard-stepping at frame `delay` (ISS-MY5VZMM9-35119C).
    write_fade_in_pos: usize,
    /// 是否已有音频流过本延迟线（首次配置前不做淡化，保持冷启动脉冲精确对齐）。
    has_processed: bool,
}

/// PDC 延迟线实时切换时的防咔哒交叉淡化长度（帧）。
const DELAY_XFADE_FRAMES: usize = 64;

impl DelayLine {
    /// 构造一条最大延迟为 `max_delay_samples` 的延迟线。
    #[must_use]
    pub fn new(max_delay_samples: usize) -> Self {
        let capacity = max_delay_samples.saturating_add(1).max(1);
        Self {
            buffer: vec![0.0; capacity],
            buffer_r: vec![0.0; capacity],
            write: 0,
            delay: 0,
            prev_delay: 0,
            xfade_pos: DELAY_XFADE_FRAMES,
            write_fade_in_pos: DELAY_XFADE_FRAMES,
            has_processed: false,
        }
    }

    /// 缓冲格数（`= max_delay_samples + 1`）。
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.buffer.len()
    }

    /// 当前延迟（采样点）。
    #[must_use]
    pub fn delay(&self) -> usize {
        self.delay
    }

    /// 设置延迟，返回钳制后的实际值（上界 `capacity() - 1`，**不 panic**）。
    /// 若延迟线已在播放状态且延迟值变化，自动启动 64 采样零分配交叉淡化避免读指针跳变爆音。
    pub fn set_delay(&mut self, samples: usize) -> usize {
        let next = samples.min(self.buffer.len() - 1);
        if next != self.delay {
            if self.has_processed {
                self.prev_delay = self.delay;
                self.xfade_pos = 0;
            } else {
                self.prev_delay = next;
                self.xfade_pos = DELAY_XFADE_FRAMES;
            }
            self.delay = next;
        }
        self.delay
    }

    /// Arm a freshly-bound delay line from live passthrough audio, crossfading over
    /// `DELAY_XFADE_FRAMES` samples from `prev_delay = 0` so mid-playback PDC rearm
    /// never injects a hard step click (ISS-MY5VZMM9-35119C).
    pub(crate) fn arm_from_passthrough(&mut self, samples: usize) -> usize {
        self.buffer.fill(0.0);
        self.buffer_r.fill(0.0);
        self.write = 0;
        let next = samples.min(self.buffer.len() - 1);
        self.prev_delay = 0;
        self.delay = next;
        self.xfade_pos = 0;
        self.write_fade_in_pos = if next > 0 { 0 } else { DELAY_XFADE_FRAMES };
        self.has_processed = true;
        next
    }

    /// 清零缓冲内容并把写头归零（**保留延迟设置**）。
    pub fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.buffer_r.fill(0.0);
        self.write = 0;
        self.prev_delay = self.delay;
        self.xfade_pos = DELAY_XFADE_FRAMES;
        self.write_fade_in_pos = DELAY_XFADE_FRAMES;
        self.has_processed = false;
    }

    /// 是否处于直通状态（`delay == 0`）。
    #[must_use]
    pub fn is_passthrough(&self) -> bool {
        self.delay == 0
    }

    /// 就地处理一个块：`buf[i] = buf[i - delay]`。
    pub fn process_in_place(&mut self, buf: &mut [f32]) {
        if buf.is_empty() {
            return;
        }
        self.has_processed = true;
        let capacity = self.buffer.len();
        let mut write = self.write;
        if self.xfade_pos < DELAY_XFADE_FRAMES {
            let delay = self.delay;
            let prev_delay = self.prev_delay;
            let mut xfade = self.xfade_pos;
            let mut read = (write + capacity - delay) % capacity;
            let mut prev_read = (write + capacity - prev_delay) % capacity;
            for sample in buf.iter_mut() {
                let input = *sample;
                let new_s = if delay == 0 { input } else { self.buffer[read] };
                if xfade < DELAY_XFADE_FRAMES {
                    let old_s = if prev_delay == 0 {
                        input
                    } else {
                        self.buffer[prev_read]
                    };
                    let w = (xfade + 1) as f32 / (DELAY_XFADE_FRAMES + 1) as f32;
                    *sample = old_s * (1.0 - w) + new_s * w;
                    xfade += 1;
                } else {
                    *sample = new_s;
                }
                let write_gain = if self.write_fade_in_pos < DELAY_XFADE_FRAMES {
                    let g = (self.write_fade_in_pos + 1) as f32 / (DELAY_XFADE_FRAMES + 1) as f32;
                    self.write_fade_in_pos += 1;
                    g
                } else {
                    1.0
                };
                self.buffer[write] = input * write_gain;
                write += 1;
                if write == capacity {
                    write = 0;
                }
                read += 1;
                if read == capacity {
                    read = 0;
                }
                prev_read += 1;
                if prev_read == capacity {
                    prev_read = 0;
                }
            }
            self.write = write;
            self.xfade_pos = xfade;
            return;
        }
        if self.delay == 0 {
            let mut offset = 0usize;
            while offset < buf.len() {
                let seg = (buf.len() - offset).min(capacity - write);
                self.buffer[write..write + seg].copy_from_slice(&buf[offset..offset + seg]);
                write += seg;
                if write == capacity {
                    write = 0;
                }
                offset += seg;
            }
            self.write = write;
            return;
        }
        let delay = self.delay;
        let mut read = (write + capacity - delay) % capacity;
        let mut scratch = [0.0f32; 128];
        let mut offset = 0usize;
        while offset < buf.len() {
            let seg = (buf.len() - offset)
                .min(capacity - write)
                .min(capacity - read)
                .min(delay);
            // `seg <= delay` 且 `read` 落后 `write` 恰好 `delay` 帧，因此 `[read..read+seg]`
            // 与 `[write..write+seg]` 永不重叠，先读出再写入与逐帧循环逐位一致。
            let chunk = seg.min(scratch.len());
            scratch[..chunk].copy_from_slice(&self.buffer[read..read + chunk]);
            self.buffer[write..write + chunk].copy_from_slice(&buf[offset..offset + chunk]);
            buf[offset..offset + chunk].copy_from_slice(&scratch[..chunk]);
            write += chunk;
            if write == capacity {
                write = 0;
            }
            read += chunk;
            if read == capacity {
                read = 0;
            }
            offset += chunk;
        }
        self.write = write;
    }

    /// 处理 `input` 写入 `output`（按较短者长度工作，不 panic）。
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        let len = input.len().min(output.len());
        if len == 0 {
            return;
        }
        let capacity = self.buffer.len();
        let mut write = self.write;
        if self.delay == 0 {
            output[..len].copy_from_slice(&input[..len]);
            let mut offset = 0usize;
            while offset < len {
                let seg = (len - offset).min(capacity - write);
                self.buffer[write..write + seg].copy_from_slice(&input[offset..offset + seg]);
                write += seg;
                if write == capacity {
                    write = 0;
                }
                offset += seg;
            }
            self.write = write;
            return;
        }
        let delay = self.delay;
        let mut read = (write + capacity - delay) % capacity;
        let mut offset = 0usize;
        while offset < len {
            let seg = (len - offset)
                .min(capacity - write)
                .min(capacity - read)
                .min(delay);
            output[offset..offset + seg].copy_from_slice(&self.buffer[read..read + seg]);
            self.buffer[write..write + seg].copy_from_slice(&input[offset..offset + seg]);
            write += seg;
            if write == capacity {
                write = 0;
            }
            read += seg;
            if read == capacity {
                read = 0;
            }
            offset += seg;
        }
        self.write = write;
    }
    /// ⭐ stage 8：**一对声道共用一个游标**的就地处理（分声道通路专用）。
    pub fn process_pair_in_place(&mut self, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        self.has_processed = true;
        let capacity = self.buffer.len();
        let mut write = self.write;
        let delay = self.delay;
        if self.xfade_pos < DELAY_XFADE_FRAMES {
            let prev_delay = self.prev_delay;
            let mut xfade = self.xfade_pos;
            let mut read = (write + capacity - delay) % capacity;
            let mut prev_read = (write + capacity - prev_delay) % capacity;
            for i in 0..frames {
                let in_l = left[i];
                let in_r = right[i];
                let new_l = if delay == 0 { in_l } else { self.buffer[read] };
                let new_r = if delay == 0 {
                    in_r
                } else {
                    self.buffer_r[read]
                };
                if xfade < DELAY_XFADE_FRAMES {
                    let old_l = if prev_delay == 0 {
                        in_l
                    } else {
                        self.buffer[prev_read]
                    };
                    let old_r = if prev_delay == 0 {
                        in_r
                    } else {
                        self.buffer_r[prev_read]
                    };
                    let w = (xfade + 1) as f32 / (DELAY_XFADE_FRAMES + 1) as f32;
                    left[i] = old_l * (1.0 - w) + new_l * w;
                    right[i] = old_r * (1.0 - w) + new_r * w;
                    xfade += 1;
                } else {
                    left[i] = new_l;
                    right[i] = new_r;
                }
                let write_gain = if self.write_fade_in_pos < DELAY_XFADE_FRAMES {
                    let g = (self.write_fade_in_pos + 1) as f32 / (DELAY_XFADE_FRAMES + 1) as f32;
                    self.write_fade_in_pos += 1;
                    g
                } else {
                    1.0
                };
                self.buffer[write] = in_l * write_gain;
                self.buffer_r[write] = in_r * write_gain;
                write += 1;
                if write == capacity {
                    write = 0;
                }
                read += 1;
                if read == capacity {
                    read = 0;
                }
                prev_read += 1;
                if prev_read == capacity {
                    prev_read = 0;
                }
            }
            self.write = write;
            self.xfade_pos = xfade;
            return;
        }
        if delay == 0 {
            let mut offset = 0usize;
            while offset < frames {
                let seg = (frames - offset).min(capacity - write);
                self.buffer[write..write + seg].copy_from_slice(&left[offset..offset + seg]);
                self.buffer_r[write..write + seg].copy_from_slice(&right[offset..offset + seg]);
                write += seg;
                if write == capacity {
                    write = 0;
                }
                offset += seg;
            }
            self.write = write;
            return;
        }
        let mut read = (write + capacity - delay) % capacity;
        let mut scratch_l = [0.0f32; 128];
        let mut scratch_r = [0.0f32; 128];
        let mut offset = 0usize;
        while offset < frames {
            let seg = (frames - offset)
                .min(capacity - write)
                .min(capacity - read)
                .min(delay);
            let chunk = seg.min(scratch_l.len());
            scratch_l[..chunk].copy_from_slice(&self.buffer[read..read + chunk]);
            scratch_r[..chunk].copy_from_slice(&self.buffer_r[read..read + chunk]);
            self.buffer[write..write + chunk].copy_from_slice(&left[offset..offset + chunk]);
            self.buffer_r[write..write + chunk].copy_from_slice(&right[offset..offset + chunk]);
            left[offset..offset + chunk].copy_from_slice(&scratch_l[..chunk]);
            right[offset..offset + chunk].copy_from_slice(&scratch_r[..chunk]);
            write += chunk;
            if write == capacity {
                write = 0;
            }
            read += chunk;
            if read == capacity {
                read = 0;
            }
            offset += chunk;
        }
        self.write = write;
    }
}

/// 一次 PDC 计划对应的延迟线集合（每个需要补偿的节点一条）。
#[derive(Clone, Debug)]
pub struct CompensationBank {
    /// 按键升序（`PdcPlan::compensation` 是 `BTreeMap`，天然有序）。
    entries: Vec<(EntityId, DelayLine)>,
    /// 已武装的条数（`entries[..armed]` 有效且按键升序）。
    armed: usize,
    /// **见证计数**：槽位**换了主人**的累计次数（每个"绑定变更·槽位"记 1）。
    rebindings: u64,
    /// **见证计数**：`apply` 真的施加过**非零**延迟的"节点·块"次数。
    processed_blocks: u64,
}

/// [`CompensationBank::rearm`] 未能精确兑现的补偿量。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RearmShortfall {
    /// 计划里需要补偿、但没有分到延迟线的节点数（池的槽位用尽）。
    pub unarmed_nodes: usize,
    /// 被容量钳制的延迟点数之和（`wanted - actual`，采样点）。
    pub clamped_frames: u64,
}

impl RearmShortfall {
    /// 是否**逐点精确**兑现了计划。
    #[must_use]
    pub const fn is_exact(&self) -> bool {
        self.unarmed_nodes == 0 && self.clamped_frames == 0
    }
}

impl CompensationBank {
    /// 按 PDC 计划构造延迟线集合（**离线路径**：容量精确匹配计划）。
    #[must_use]
    pub fn from_plan(plan: &PdcPlan) -> Self {
        let mut entries: Vec<(EntityId, DelayLine)> = Vec::with_capacity(plan.compensated_len());
        for (node, samples) in plan.chain_compensation.iter() {
            if *samples == 0 {
                continue;
            }
            let mut line = DelayLine::new(*samples as usize);
            line.set_delay(*samples as usize);
            entries.push((*node, line));
        }
        let armed = entries.len();
        Self {
            entries,
            armed,
            rebindings: 0,
            processed_blocks: 0,
        }
    }

    /// 预分配 `slots` 条上限为 `max_delay_samples` 的延迟线（**实时路径**）。
    #[must_use]
    pub fn preallocated(slots: usize, max_delay_samples: usize) -> Self {
        let entries = (0..slots)
            .map(|_| (EntityId::default(), DelayLine::new(max_delay_samples)))
            .collect();
        Self {
            entries,
            armed: 0,
            rebindings: 0,
            processed_blocks: 0,
        }
    }

    /// 用一份新计划重新武装（**零分配**：原地保留仍在计划内的节点延迟线，仅对新入列
    /// 节点换绑并从直通平滑交叉淡化，避免播放中批量改延迟引发爆音，ISS-MY5VZMM9-35119C）。
    pub fn rearm(&mut self, plan: &PdcPlan) -> RearmShortfall {
        let mut shortfall = RearmShortfall::default();
        let mut armed = 0usize;
        let mut scan_end = self.armed;
        let mut rebindings = 0u64;
        let mid_playback = self.processed_blocks > 0;
        for (node, &wanted) in plan.chain_compensation.iter() {
            if wanted == 0 {
                continue;
            }
            if armed >= self.entries.len() {
                shortfall.unarmed_nodes += 1;
                continue;
            }
            let wanted = wanted as usize;
            let actual = if let Some(rel) = self
                .entries
                .get(armed..scan_end)
                .and_then(|slice| slice.iter().position(|(candidate, _)| candidate == node))
            {
                let pos = armed + rel;
                if pos != armed {
                    self.entries.swap(armed, pos);
                }
                self.entries[armed].1.set_delay(wanted)
            } else {
                let occupant_needed = armed < scan_end
                    && plan
                        .chain_compensation
                        .get(&self.entries[armed].0)
                        .copied()
                        .unwrap_or(0)
                        > 0;
                if occupant_needed
                    && let Some(free_idx) = ((armed + 1)..self.entries.len()).find(|&idx| {
                        idx >= scan_end
                            || plan
                                .chain_compensation
                                .get(&self.entries[idx].0)
                                .copied()
                                .unwrap_or(0)
                                == 0
                    })
                {
                    self.entries.swap(armed, free_idx);
                    scan_end = scan_end.max(free_idx + 1);
                }
                let (slot_node, line) = &mut self.entries[armed];
                *slot_node = *node;
                rebindings = rebindings.wrapping_add(1);
                if mid_playback {
                    line.arm_from_passthrough(wanted)
                } else {
                    line.reset();
                    line.set_delay(wanted)
                }
            };
            if actual != wanted {
                shortfall.clamped_frames += (wanted - actual) as u64;
            }
            armed += 1;
        }
        self.armed = armed;
        self.rebindings = self.rebindings.wrapping_add(rebindings);
        shortfall
    }

    /// 预分配的槽位数（与武装了多少条无关）。
    #[must_use]
    pub fn slots(&self) -> usize {
        self.entries.len()
    }

    /// 已武装的延迟线数量（= 参与了补偿的节点数）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.armed
    }

    /// 见 [`Self::processed_blocks`] 字段（累计；采样点级不动，每个"节点·块"一次）。
    #[must_use]
    pub const fn processed_blocks(&self) -> u64 {
        self.processed_blocks
    }

    /// 见 [`Self::rebindings`] 字段（累计；每个"槽位换主人"一次）。
    #[must_use]
    pub const fn rebindings(&self) -> u64 {
        self.rebindings
    }

    /// 是否没有武装任何延迟线。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.armed == 0
    }

    /// 本 bank 中最大的延迟线容量（预分配用）。
    #[must_use]
    pub fn max_capacity(&self) -> usize {
        self.entries
            .iter()
            .map(|(_, line)| line.capacity())
            .max()
            .unwrap_or(0)
    }

    /// 对 `node` 的输出块施加补偿延迟。
    pub fn apply(&mut self, node: &EntityId, buf: &mut [f32]) -> bool {
        match self.entries[..self.armed].binary_search_by(|(candidate, _)| candidate.cmp(node)) {
            Ok(index) => {
                let line = &mut self.entries[index].1;
                self.processed_blocks = self
                    .processed_blocks
                    .wrapping_add(u64::from(line.delay() != 0));
                line.process_in_place(buf);
                true
            }
            Err(_) => false,
        }
    }

    /// ⭐ stage 8：**一对声道的 PDC 延迟**（分声道通路专用）。
    pub fn apply_pair(&mut self, node: &EntityId, left: &mut [f32], right: &mut [f32]) -> bool {
        match self.entries[..self.armed].binary_search_by(|(candidate, _)| candidate.cmp(node)) {
            Ok(index) => {
                let line = &mut self.entries[index].1;
                self.processed_blocks = self
                    .processed_blocks
                    .wrapping_add(u64::from(line.delay() != 0));
                line.process_pair_in_place(left, right);
                true
            }
            Err(_) => false,
        }
    }

    /// 只读访问某个节点的延迟线（未武装的槽位不可达）。
    #[must_use]
    pub fn line(&self, node: &EntityId) -> Option<&DelayLine> {
        self.entries[..self.armed]
            .binary_search_by(|(candidate, _)| candidate.cmp(node))
            .ok()
            .map(|index| &self.entries[index].1)
    }
}

/// ⭐ **stage 26 —— 逐边补偿延迟池**（`(源, 目的)` 键控）。
pub struct EdgeBank {
    /// 键升序（`PdcPlan::edge_compensation` 是 `BTreeMap<(EntityId, EntityId), u32>`）。
    entries: Vec<((EntityId, EntityId), DelayLine)>,
    /// 已武装条数（`entries[..armed]` 有效且按键升序）。
    armed: usize,
    /// 槽位换主人的累计次数（与 [`CompensationBank::rebindings`] 同口径）。
    rebindings: u64,
    /// 真的施加过**非零**延迟的"边·块"次数（与 [`CompensationBank::processed_blocks`]
    processed_blocks: u64,
}

impl EdgeBank {
    /// 构造期预分配 `slots` 条上限 `max_delay_samples` 的线（实时路径：回调内零分配）。
    #[must_use]
    pub fn preallocated(slots: usize, max_delay_samples: usize) -> Self {
        let entries = (0..slots)
            .map(|_| {
                (
                    (EntityId::default(), EntityId::default()),
                    DelayLine::new(max_delay_samples),
                )
            })
            .collect();
        Self {
            entries,
            armed: 0,
            rebindings: 0,
            processed_blocks: 0,
        }
    }

    /// 按计划的逐边表重新武装（零分配：原地保留仍在计划内的边延迟线，仅对新入列
    /// 边换绑并从直通平滑交叉淡化，ISS-MY5VZMM9-35119C）。
    pub fn rearm(&mut self, plan: &PdcPlan) -> RearmShortfall {
        let mut shortfall = RearmShortfall::default();
        let mut armed = 0usize;
        let mut scan_end = self.armed;
        let mut rebindings = 0u64;
        let mid_playback = self.processed_blocks > 0;
        for (edge, &wanted) in plan.edge_compensation.iter() {
            if wanted == 0 {
                continue;
            }
            if armed >= self.entries.len() {
                shortfall.unarmed_nodes += 1;
                continue;
            }
            let wanted = wanted as usize;
            let actual = if let Some(rel) = self
                .entries
                .get(armed..scan_end)
                .and_then(|slice| slice.iter().position(|(candidate, _)| candidate == edge))
            {
                let pos = armed + rel;
                if pos != armed {
                    self.entries.swap(armed, pos);
                }
                self.entries[armed].1.set_delay(wanted)
            } else {
                let occupant_needed = armed < scan_end
                    && plan
                        .edge_compensation
                        .get(&self.entries[armed].0)
                        .copied()
                        .unwrap_or(0)
                        > 0;
                if occupant_needed
                    && let Some(free_idx) = ((armed + 1)..self.entries.len()).find(|&idx| {
                        idx >= scan_end
                            || plan
                                .edge_compensation
                                .get(&self.entries[idx].0)
                                .copied()
                                .unwrap_or(0)
                                == 0
                    })
                {
                    self.entries.swap(armed, free_idx);
                    scan_end = scan_end.max(free_idx + 1);
                }
                let (slot_edge, line) = &mut self.entries[armed];
                *slot_edge = *edge;
                rebindings = rebindings.wrapping_add(1);
                if mid_playback {
                    line.arm_from_passthrough(wanted)
                } else {
                    line.reset();
                    line.set_delay(wanted)
                }
            };
            if actual != wanted {
                shortfall.clamped_frames += (wanted - actual) as u64;
            }
            armed += 1;
        }
        self.armed = armed;
        self.rebindings = self.rebindings.wrapping_add(rebindings);
        shortfall
    }

    /// 已武装的条数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.armed
    }

    /// 预分配的槽位数。
    #[must_use]
    pub fn slots(&self) -> usize {
        self.entries.len()
    }

    /// 是否一条都没武装。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.armed == 0
    }

    /// 见 [`Self::processed_blocks`]。
    #[must_use]
    pub const fn processed_blocks(&self) -> u64 {
        self.processed_blocks
    }

    /// 见 [`Self::rebindings`]。
    #[must_use]
    pub const fn rebindings(&self) -> u64 {
        self.rebindings
    }

    /// 这条边计划上的补偿量（`None` = 这条边不在池里）。
    #[must_use]
    pub fn delay_of(&self, from: &EntityId, to: &EntityId) -> Option<usize> {
        let key = (*from, *to);
        self.entries[..self.armed]
            .binary_search_by(|(candidate, _)| candidate.cmp(&key))
            .ok()
            .map(|index| self.entries[index].1.delay())
    }

    /// 对**一条边**的搬运用块施加补偿延迟（左右共用一条线的一个游标）。
    pub fn apply_pair(
        &mut self,
        from: &EntityId,
        to: &EntityId,
        left: &mut [f32],
        right: &mut [f32],
    ) -> bool {
        let key = (*from, *to);
        match self.entries[..self.armed].binary_search_by(|(candidate, _)| candidate.cmp(&key)) {
            Ok(index) => {
                let line = &mut self.entries[index].1;
                self.processed_blocks = self
                    .processed_blocks
                    .wrapping_add(u64::from(line.delay() != 0));
                line.process_pair_in_place(left, right);
                true
            }
            Err(_) => false,
        }
    }
}

/// 手动相位对齐第一层：逐轨延时＋极性反转的预分配池（实时路径）。
pub struct PhaseBank {
    /// 按键升序（输入表是 `BTreeMap` 的迭代顺序，天然有序）。
    entries: Vec<(EntityId, DelayLine)>,
    /// 与 `entries` 下标对齐的极性反转标志（`true` = 该轨输出乘 −1）。
    invert: Vec<bool>,
    /// 已武装的条数（`entries[..armed]` 有效且按键升序）。
    armed: usize,
    /// **见证计数**：槽位**换了主人**的累计次数（每个"绑定变更·槽位"记 1）。
    rebindings: u64,
    /// **见证计数**：`apply` 真的施加过**非零延迟或反转**的"节点·块"次数。
    processed_blocks: u64,
}

impl PhaseBank {
    /// 预分配 `slots` 条上限为 `max_delay_samples` 的延迟线（**实时路径**）。
    #[must_use]
    pub fn preallocated(slots: usize, max_delay_samples: usize) -> Self {
        Self {
            entries: (0..slots)
                .map(|_| (EntityId::default(), DelayLine::new(max_delay_samples)))
                .collect(),
            invert: vec![false; slots],
            armed: 0,
            rebindings: 0,
            processed_blocks: 0,
        }
    }

    /// 用一份新相位表重新武装（**零分配**：只写节点键、`set_delay` 与"换主人时清线"）。
    pub fn rearm(&mut self, phases: &[(EntityId, i32, bool)]) -> RearmShortfall {
        let mut shortfall = RearmShortfall::default();
        let min_delay = phases
            .iter()
            .map(|(_, delay, _)| *delay)
            .min()
            .unwrap_or(0)
            .min(0);
        let mut armed = 0usize;
        let mut rebindings = 0u64;
        for (node, delay, invert) in phases {
            let wanted = (*delay - min_delay).max(0) as usize;
            if wanted == 0 && !*invert {
                continue;
            }
            if armed >= self.entries.len() {
                shortfall.unarmed_nodes += 1;
                continue;
            }
            let (slot_node, line) = &mut self.entries[armed];
            if *slot_node != *node {
                line.reset();
                *slot_node = *node;
                rebindings = rebindings.wrapping_add(1);
            }
            self.invert[armed] = *invert;
            let actual = line.set_delay(wanted);
            if actual != wanted {
                shortfall.clamped_frames += (wanted - actual) as u64;
            }
            armed += 1;
        }
        self.armed = armed;
        self.rebindings = self.rebindings.wrapping_add(rebindings);
        shortfall
    }

    /// 预分配的槽位数（与武装了多少条无关）。
    #[must_use]
    pub fn slots(&self) -> usize {
        self.entries.len()
    }

    /// 已武装的条数（= 有效延时非零或反转的节点数；有效恒等不占槽）。
    #[must_use]
    pub const fn len(&self) -> usize {
        self.armed
    }

    /// 是否没有武装任何相位设置。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.armed == 0
    }

    /// 见 [`Self::processed_blocks`] 字段（累计；采样点级不动，每个"节点·块"一次）。
    #[must_use]
    pub const fn processed_blocks(&self) -> u64 {
        self.processed_blocks
    }

    /// 见 [`Self::rebindings`] 字段（累计；每个"槽位换主人"一次）。
    #[must_use]
    pub const fn rebindings(&self) -> u64 {
        self.rebindings
    }

    /// 对 `node` 的本块样本施加武装好的延时与反转（**零分配**）。
    pub fn apply(&mut self, node: &EntityId, buf: &mut [f32]) -> bool {
        match self.entries[..self.armed].binary_search_by(|(candidate, _)| candidate.cmp(node)) {
            Ok(index) => {
                let line = &mut self.entries[index].1;
                let active = line.delay() != 0 || self.invert[index];
                self.processed_blocks = self.processed_blocks.wrapping_add(u64::from(active));
                line.process_in_place(buf);
                if self.invert[index] {
                    for sample in buf.iter_mut() {
                        *sample = -*sample;
                    }
                }
                true
            }
            Err(_) => false,
        }
    }

    /// ⭐ stage 9：**一对声道的手动相位对齐**（分声道通路专用）。
    pub fn apply_pair(&mut self, node: &EntityId, left: &mut [f32], right: &mut [f32]) -> bool {
        match self.entries[..self.armed].binary_search_by(|(candidate, _)| candidate.cmp(node)) {
            Ok(index) => {
                let line = &mut self.entries[index].1;
                let active = line.delay() != 0 || self.invert[index];
                self.processed_blocks = self.processed_blocks.wrapping_add(u64::from(active));
                line.process_pair_in_place(left, right);
                if self.invert[index] {
                    for (sample_l, sample_r) in left.iter_mut().zip(right.iter_mut()) {
                        *sample_l = -*sample_l;
                        *sample_r = -*sample_r;
                    }
                }
                true
            }
            Err(_) => false,
        }
    }

    /// 只读访问某个节点的有效延时（采样；未武装的节点不可达）。
    #[must_use]
    pub fn effective_delay(&self, node: &EntityId) -> Option<usize> {
        self.entries[..self.armed]
            .binary_search_by(|(candidate, _)| candidate.cmp(node))
            .ok()
            .map(|index| self.entries[index].1.delay())
    }

    /// 只读访问某个节点的反转标志（未武装的节点不可达）。
    #[must_use]
    pub fn invert(&self, node: &EntityId) -> Option<bool> {
        self.entries[..self.armed]
            .binary_search_by(|(candidate, _)| candidate.cmp(node))
            .ok()
            .map(|index| self.invert[index])
    }

    /// 只读访问某个节点的延迟线（未武装的槽位不可达）。
    #[must_use]
    pub fn line(&self, node: &EntityId) -> Option<&DelayLine> {
        self.entries[..self.armed]
            .binary_search_by(|(candidate, _)| candidate.cmp(node))
            .ok()
            .map(|index| &self.entries[index].1)
    }
}

pub(crate) fn derived_devices_latency(
    devices: &[yeban_model::project::DeviceDefinition],
    sample_rate: u32,
) -> u32 {
    let mut total = 0u32;
    for device in devices.iter().filter(|device| !device.bypassed) {
        total = total.saturating_add(device.latency_samples);
        if device.kind != yeban_model::project::DeviceKind::InternalEffect {
            continue;
        }
        if let Some(params) = yeban_mix::limiter_of(device) {
            total = total.saturating_add(params.latency_frames());
        }
        if let Some(params) = yeban_mix::tape_of(device) {
            let mut state = yeban_dsp::tape::TapeSaturation::new();
            state.configure(sample_rate as f32);
            state.set_params(params);
            if state.is_active() {
                let frames = state.latency_samples() + state.modulation_latency_samples();
                total = total.saturating_add(u32::try_from(frames).unwrap_or(u32::MAX));
            }
        }
        if let Some(params) = yeban_mix::clipper_of(device) {
            let params = params.sanitised();
            if !params.is_identity() {
                let stages = params.oversample_stages();
                if stages > 0 {
                    let denom = 1u32 << stages;
                    let numerator = 2 * yeban_dsp::oversample::OS_LATENCY as u32 * (denom - 1);
                    total = total.saturating_add((numerator + denom / 2) / denom);
                }
            }
        }
        if let Some(params) = yeban_mix::vocal_rider_of(device) {
            total = total.saturating_add(params.latency_frames(sample_rate));
        }
        if let Some(params) = yeban_mix::vocal_shifter_of(device) {
            total = total.saturating_add(params.latency_frames(sample_rate));
        }
    }
    total
}

#[cfg(test)]
mod zero_compensation_tests {
    use super::{CompensationBank, EdgeBank, PdcPlan};
    use std::collections::BTreeMap;
    use yeban_model::EntityId;

    fn plan_with_zeros(zero_count: usize) -> (PdcPlan, EntityId) {
        let mut chain = BTreeMap::new();
        let mut edge = BTreeMap::new();
        for _ in 0..zero_count {
            let node = EntityId::new();
            chain.insert(node, 0);
            edge.insert((node, EntityId::new()), 0);
        }
        let mut keys: Vec<EntityId> = chain.keys().copied().collect();
        keys.sort();
        let true_node = *keys.last().expect("keys");
        chain.insert(true_node, 7);
        let mut edge_keys: Vec<(EntityId, EntityId)> = edge.keys().copied().collect();
        edge_keys.sort();
        let true_edge = *edge_keys.last().expect("edge keys");
        edge.insert(true_edge, 9);
        let plan = PdcPlan {
            order: Vec::new(),
            latency: BTreeMap::new(),
            arrival: BTreeMap::new(),
            compensation: chain.clone(),
            downstream: BTreeMap::new(),
            chain_compensation: chain,
            edge_compensation: edge,
            excluded: Vec::new(),
            total_latency: 0,
            output_latency: 0,
        };
        (plan, true_node)
    }

    #[test]
    fn zero_latency_nodes_do_not_consume_pdc_slots() {
        let (plan, true_node) = plan_with_zeros(65);
        let mut nodes = CompensationBank::preallocated(64, 128);
        let shortfall = nodes.rearm(&plan);
        assert_eq!(shortfall.unarmed_nodes, 0, "零量节点不得占槽或计未武装");
        assert_eq!(nodes.len(), 1, "只应为真需补偿节点武装 1 条线");
        assert!(
            nodes.line(&true_node).is_some(),
            "真需补偿节点不得被零量项挤掉"
        );

        let mut edges = EdgeBank::preallocated(64, 128);
        let shortfall = edges.rearm(&plan);
        assert_eq!(shortfall.unarmed_nodes, 0, "零量边不得占槽或计未武装");
        assert_eq!(edges.len(), 1, "只应为真需补偿边武装 1 条线");
        let true_edge = plan
            .edge_compensation
            .iter()
            .find(|(_, v)| **v == 9)
            .unwrap()
            .0;
        assert_eq!(edges.delay_of(&true_edge.0, &true_edge.1), Some(9));
    }

    #[test]
    fn pdc_rearm_preserves_live_lines_and_crossfades_newly_delayed_tracks() {
        let mut ids: Vec<EntityId> = (0..10).map(|_| EntityId::new()).collect();
        ids.sort();
        // Start with 2 live compensated tracks (higher IDs: ids[8], ids[9]).
        let mut initial_chain = BTreeMap::new();
        initial_chain.insert(ids[8], 240);
        initial_chain.insert(ids[9], 360);
        let initial_plan = PdcPlan {
            order: Vec::new(),
            latency: BTreeMap::new(),
            arrival: BTreeMap::new(),
            compensation: initial_chain.clone(),
            downstream: BTreeMap::new(),
            chain_compensation: initial_chain,
            edge_compensation: BTreeMap::new(),
            excluded: Vec::new(),
            total_latency: 0,
            output_latency: 0,
        };
        let mut bank = CompensationBank::preallocated(16, 1024);
        let shortfall = bank.rearm(&initial_plan);
        assert!(shortfall.is_exact());
        let rebindings_before = bank.rebindings();

        let sr = 48_000.0_f32;
        let block = 128usize;
        let mut phase = 0usize;
        let mut last_l = [0.0_f32; 10];
        let fill_sine = |buf_l: &mut [f32], buf_r: &mut [f32], start: usize| {
            for i in 0..buf_l.len() {
                let s = 0.5 * (core::f32::consts::TAU * 440.0 * (start + i) as f32 / sr).sin();
                buf_l[i] = s;
                buf_r[i] = s;
            }
        };
        for _ in 0..8 {
            for (ti, id) in ids.iter().enumerate() {
                let mut l = vec![0.0_f32; block];
                let mut r = vec![0.0_f32; block];
                fill_sine(&mut l, &mut r, phase);
                bank.apply_pair(id, &mut l, &mut r);
                last_l[ti] = l[block - 1];
            }
            phase += block;
        }

        // Mid-playback: insert 8 lower-ID tracks with 120..960 samples delay while keeping ids[8]/ids[9].
        let mut next_chain = BTreeMap::new();
        for (i, id) in ids[..8].iter().enumerate() {
            next_chain.insert(*id, 120 * (i as u32 + 1));
        }
        next_chain.insert(ids[8], 240);
        next_chain.insert(ids[9], 360);
        let next_plan = PdcPlan {
            order: Vec::new(),
            latency: BTreeMap::new(),
            arrival: BTreeMap::new(),
            compensation: next_chain.clone(),
            downstream: BTreeMap::new(),
            chain_compensation: next_chain,
            edge_compensation: BTreeMap::new(),
            excluded: Vec::new(),
            total_latency: 0,
            output_latency: 0,
        };
        let shortfall = bank.rearm(&next_plan);
        assert!(shortfall.is_exact());
        assert_eq!(
            bank.rebindings() - rebindings_before,
            8,
            "existing tracks ids[8]/ids[9] must preserve their live delay lines without rebinding"
        );

        // Run 10 blocks so every newly-delayed line (120..960 samples) emerges and ramps in.
        for b in 0..10 {
            for (ti, id) in ids.iter().enumerate() {
                let mut l = vec![0.0_f32; block];
                let mut r = vec![0.0_f32; block];
                fill_sine(&mut l, &mut r, phase);
                bank.apply_pair(id, &mut l, &mut r);
                let mut prev = last_l[ti];
                for (fi, &s) in l.iter().enumerate() {
                    let jump = (s - prev).abs();
                    assert!(
                        jump < 0.08,
                        "track {ti} block {b} frame {fi} had hard step jump {jump:.4} (prev={prev:.4}, cur={s:.4})"
                    );
                    prev = s;
                }
                last_l[ti] = l[block - 1];
            }
            phase += block;
        }
    }
}
