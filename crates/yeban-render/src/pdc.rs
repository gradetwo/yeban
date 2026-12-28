//! 内部插件延迟补偿 (PDC) 的关键路径分析与延迟分配 [ARCH-PDC-001] [ARCH-PDC-002]。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;

/// 参与 PDC 分析的有向无环图 (路由图的 PDC 投影)。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Graph<K> {
    /// 全部节点。
    pub nodes: Vec<K>,
    /// 全部有向边。
    pub edges: Vec<(K, K)>,
    /// 每个节点**自身**引入的处理延迟 (采样帧数), 即
    pub latencies: BTreeMap<K, u32>,
}

/// PDC 分析可能失败的方式。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PdcError {
    /// 图里有环 —— 路由图必须无环 [ARCH-PDC-001 "DAG"]。
    Cycle {
        /// 未能完成拓扑排序、因而留在环里的节点 (升序)。
        remaining: Vec<String>,
    },
    /// 某条边的端点不在 `nodes` 里。
    UnknownNode {
        /// 缺失的节点。
        node: String,
    },
    /// Master 节点不在图里。
    MasterNotInGraph {
        /// 传入的 master。
        master: String,
    },
}

impl core::fmt::Display for PdcError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Cycle { remaining } => write!(f, "路由图有环, 剩余节点: {remaining:?}"),
            Self::UnknownNode { node } => write!(f, "边的端点不在节点表里: {node}"),
            Self::MasterNotInGraph { master } => write!(f, "Master 节点不在图里: {master}"),
        }
    }
}

impl std::error::Error for PdcError {}

/// 一次 PDC 分析的完整结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan<K> {
    /// 到达各节点的累积延迟 = 全部入边的 `output_latency` 最大值 (无入边则为 0)。
    pub arrival: BTreeMap<K, u32>,
    /// 离开各节点的累积延迟 = `arrival + 该节点自身延迟`。
    pub output_latency: BTreeMap<K, u32>,
    /// 最长延迟关键路径 `L_max` = Master 的 `output_latency`。补偿之后, 它同时是
    pub longest_path: u32,
    /// 每条边需要插入的补偿延迟（帧）: `arrival[destination] − output_latency[source]`。
    pub edge_delay: BTreeMap<(K, K), u32>,
    /// 确定性拓扑序 (Kahn + 最小键优先)。
    pub topological_order: Vec<K>,
}

impl<K: Ord + Copy> Plan<K> {
    /// 取出某条边的补偿延迟 (未登记的边返回 `None`)。
    #[must_use]
    pub fn delay_of(&self, source: K, destination: K) -> Option<u32> {
        self.edge_delay.get(&(source, destination)).copied()
    }
}

/// 分析 `graph` 到 `master` 的延迟, 分配每条边的补偿延迟。
pub fn plan<K>(graph: &Graph<K>, master: K) -> Result<Plan<K>, PdcError>
where
    K: Ord + Copy + Debug,
{
    let node_set: BTreeSet<K> = graph.nodes.iter().copied().collect();
    if !node_set.contains(&master) {
        return Err(PdcError::MasterNotInGraph {
            master: format!("{master:?}"),
        });
    }
    for &(source, destination) in &graph.edges {
        for node in [source, destination] {
            if !node_set.contains(&node) {
                return Err(PdcError::UnknownNode {
                    node: format!("{node:?}"),
                });
            }
        }
    }

    let mut incoming: BTreeMap<K, Vec<K>> =
        node_set.iter().map(|&node| (node, Vec::new())).collect();
    let mut outgoing: BTreeMap<K, Vec<K>> =
        node_set.iter().map(|&node| (node, Vec::new())).collect();
    let mut indegree: BTreeMap<K, usize> = node_set.iter().map(|&node| (node, 0)).collect();
    for &(source, destination) in &graph.edges {
        incoming
            .get_mut(&destination)
            .expect("端点已校验：本函数上方 :173-181 的 `node_set.contains` 循环已确认每条边的两个端点都在集合里")
            .push(source);
        outgoing
            .get_mut(&source)
            .expect("端点已校验：出边端点已包含于 node_set")
            .push(destination);
        *indegree.get_mut(&destination).expect("端点已校验：本函数上方 :173-181 的 `node_set.contains` 循环已确认每条边的两个端点都在集合里") += 1;
    }

    let mut ready: BTreeSet<K> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(&node, _)| node)
        .collect();
    let mut order = Vec::with_capacity(node_set.len());
    let mut arrival: BTreeMap<K, u32> = BTreeMap::new();
    let mut output_latency: BTreeMap<K, u32> = BTreeMap::new();

    while let Some(&node) = ready.iter().next() {
        ready.remove(&node);
        order.push(node);

        let arrives = incoming
            .get(&node)
            .expect("入边表覆盖全部节点")
            .iter()
            .map(|source| output_latency.get(source).copied().unwrap_or(0))
            .max()
            .unwrap_or(0);
        arrival.insert(node, arrives);
        let own = graph.latencies.get(&node).copied().unwrap_or(0);
        output_latency.insert(node, arrives.saturating_add(own));

        for &destination in outgoing.get(&node).expect("出边表覆盖全部节点") {
            let degree = indegree.get_mut(&destination).expect("端点已校验：本函数上方 :173-181 的 `node_set.contains` 循环已确认每条边的两个端点都在集合里");
            *degree -= 1;
            if *degree == 0 {
                ready.insert(destination);
            }
        }
    }

    if order.len() != node_set.len() {
        let remaining = node_set
            .iter()
            .filter(|node| !order.contains(node))
            .map(|node| format!("{node:?}"))
            .collect();
        return Err(PdcError::Cycle { remaining });
    }

    let longest_path = output_latency.get(&master).copied().unwrap_or(0);
    let mut edge_delay: BTreeMap<(K, K), u32> = BTreeMap::new();
    for &(source, destination) in &graph.edges {
        let source_latency = output_latency.get(&source).copied().unwrap_or(0);
        let destination_arrival = arrival.get(&destination).copied().unwrap_or(0);
        edge_delay.insert(
            (source, destination),
            destination_arrival.saturating_sub(source_latency),
        );
    }

    Ok(Plan {
        arrival,
        output_latency,
        longest_path,
        edge_delay,
        topological_order: order,
    })
}

/// 按 [ARCH-PDC-002] 的预算表把采样帧数换算成毫秒。
#[must_use]
pub fn frames_to_millis(frames: u32, sample_rate: u32) -> f64 {
    f64::from(frames) * 1000.0 / f64::from(sample_rate)
}

/// 单个 PDC 延迟线允许的最大帧数（Batch 17 #2：192 000 = 4s @ 48 kHz；
/// 纵深防御，阻止任何手工构造的图触发数十 GB 分配 abort）。
pub const MAX_PDC_DELAY_LINE_FRAMES: usize = 192_000;

/// 交错多声道的环形延迟线 (PDC Delay Line)。
#[derive(Clone, Debug)]
pub struct DelayLine {
    buffer: Vec<f32>,
    channels: usize,
    frame_cursor: usize,
    delay_frames: usize,
}

impl DelayLine {
    /// 构造一条 `delay_frames` 帧、`channels` 声道的延迟线。
    #[must_use]
    pub fn new(delay_frames: usize, channels: usize) -> Self {
        let clamped_frames = delay_frames.min(MAX_PDC_DELAY_LINE_FRAMES);
        Self {
            buffer: vec![0.0; clamped_frames.saturating_mul(channels)],
            channels,
            frame_cursor: 0,
            delay_frames: clamped_frames,
        }
    }

    /// 该延迟线引入的延迟 (帧)。
    #[must_use]
    pub const fn delay_frames(&self) -> usize {
        self.delay_frames
    }

    /// 声道数。
    #[must_use]
    pub const fn channels(&self) -> usize {
        self.channels
    }

    /// `true` 表示零延迟, [`Self::process`] 会把输入原样拷到输出。
    #[must_use]
    pub const fn is_bypass(&self) -> bool {
        self.delay_frames == 0
    }

    /// 把这条线复位到**与 [`Self::new`] 逐位一致**的状态: 环形缓冲清零、帧游标归零。
    pub fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.frame_cursor = 0;
    }

    /// 交错块的延迟处理: 读写 `input` 指向的交错块, 把延迟后的样本写进 `out`。
    pub fn process(&mut self, input: &[f32], out: &mut [f32]) {
        let common = input.len().min(out.len());
        if self.channels == 0 {
            return;
        }
        if self.is_bypass() {
            out[..common].copy_from_slice(&input[..common]);
            return;
        }
        let channels = self.channels;
        let frames = common / channels;
        let capacity_frames = self.delay_frames;
        let mut cursor = self.frame_cursor;
        let mut frame = 0usize;
        while frame < frames {
            let seg = (frames - frame).min(capacity_frames - cursor);
            let sample_count = seg * channels;
            let io_base = frame * channels;
            let slot_base = cursor * channels;
            out[io_base..io_base + sample_count]
                .copy_from_slice(&self.buffer[slot_base..slot_base + sample_count]);
            self.buffer[slot_base..slot_base + sample_count]
                .copy_from_slice(&input[io_base..io_base + sample_count]);
            cursor += seg;
            if cursor == capacity_frames {
                cursor = 0;
            }
            frame += seg;
        }
        self.frame_cursor = cursor;
        let tail = frames * channels;
        out[tail..common].copy_from_slice(&input[tail..common]);
    }
}
