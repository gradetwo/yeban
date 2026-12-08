//! 内部 PDC（Plugin Delay Compensation）拓扑与环形延迟线。
//! [ARCH-PDC-001, ARCH-PDC-002, ROAD-M2-004, ARCH-DET-002]
//!
//! ## 算法（规范 §3.4 的机械化形式）
//!
//! 1. **拓扑排序**：对 `yeban-model` 的 [`RoutingGraph`] 做 Kahn 排序。
//!    排序键是 `EntityId`（ULID，字典序 = 创建序）[MODEL-AST-003]，
//!    因此同层节点的处理顺序是**跨进程、跨重启确定**的 —— 这是
//!    [ARCH-DET-002] "串行归约确定性铁律" 的前提。
//!    成环图返回 [`PdcError::Cycle`]，**绝不死循环、绝不 panic**。
//! 2. **关键路径**：`L(v)` = 从任一信号源到达 `v` **输入端**的最长累积延迟；
//!    `arrival(v) = L(v) + own_latency(v)` 是信号离开 `v` 输出端的时刻。
//!    关键路径延迟 `L_max = L(master)` —— **求和节点输入端**的最长支路延迟
//!    （规范 §3.4 第 2 条："从每个信号源到 Master 总线的所有声学通路…确定最长延迟
//!    关键路径 $L_{\max}$"）[ARCH-PDC-001]。
//!    ⚠ **不是** `arrival(master)`：`master` 自身的处理延迟发生在**求和之后**
//!    （母线限制器**开启时**的 33 帧），它是**引擎输出延迟**的一部分，见
//!    [`PdcPlan::output_latency`]。把 `arrival(master)` 当作 `L_max` 会给**每一条**
//!    支路白加 33 帧延迟线，而对齐一个相位也补不回来。
//! 3. **延迟分配**：对每条可达 master 的**支路**插入
//!    `D(v) = L_max - arrival(v)` 个采样点的环形延迟。
//!
//! ### 定义性不变量（这是 PDC 的判据，不是实现细节）
//!
//! ```text
//! ∀ v ∈ Reachable(master) \ {master}:  arrival(v) + D(v) == L_max
//! ```
//!
//! 即"所有分支经过延迟线后总延迟相等"。任何并行支路在汇入求和节点时相位完全对齐。
//! `master` 自己被排除在外：它是**求和节点本身**，它的自身延迟在求和**之后**，
//! 不属于任何支路的相位（`D(master)` 因此恒为 0）。
//! 该不变量在测试里被机械断言（见 `mod tests` 的 `pdc_alignment_invariant_*`）。
//!
//! ## ⭐ stage 21：两种补偿口径并存（**纯函数层已落，实时侧未切换**）
//!
//! * [`PdcPlan::compensation`]（**上游到达式**，`D(v) = L_max − arrival(v)`）——
//!   实时侧与离线渲染器**当前**用的就是它，只对**轨**施加。
//! * [`PdcPlan::chain_compensation`]（**下游关键路径式**，`D(v) = L_max − down(v)`，
//!   `down(v)` 是"从 `v` 输入端到 `master` 求和输入端"的最长剩余延迟）——
//!   Logic 同款口径：**关键路径上的节点一格不补，只延迟短支路**。
//!
//! 差别只在"支路下游还有延迟"时显形（多级总线／总线里挂延迟器件）：
//! `t → b1(0) → b2(64) → m` ＋ 并行 `e → m` 上，上游式给 `t`／`b1` 各补 64，
//! 与 `b2` 自己的 64 叠成 **128**（比 `e` 支路多 64 帧）；下游式给三者全 0、
//! 只给 `e` 补 64 —— 两条支路都是 64。判据见 `stage21_*` 两条。
//!
//! ⚠ 切换实时侧之前必须先把"总线输出也要走延迟线"接上（`rt.rs` 的
//! "总线 PDC 仍未接"登记），否则新口径算出的非零 `D` 无处施加。
//!
//! ## 与离线渲染共用
//!
//! [`PdcPlan::compute`] 是**不依赖 cpal 的纯函数**：输入 `RoutingGraph` + 延迟表，
//! 输出纯数据。`yeban-render` 的 Rayon 离线母带渲染器直接复用它，从而保证
//! "实时与离线绝对相位对齐"（规范 §3.4 第 3 条）。
//!
//! ## 节点延迟的来源（**两处，且只有这两处**）
//!
//! [ARCH-PDC-001] 要求"每个插件与内置设备必须精确上报其引入的处理延迟
//! (`DeviceDefinition::latency_samples`)"。该字段在 `yeban-model` 里是**必需字段**
//! [ADR-0001 D43]：**缺字段由反序列化直接报错**，因此不存在"未上报"这个状态 ——
//! 读到的 `0` **就是**"这台设备真的零延迟"。
//! 本 crate 用 [`LatencyTable::from_project`] / [`LatencyTable::from_tracks`]
//! 从**设备链**汇总每个节点的自身延迟：未旁通设备的 `latency_samples` 饱和求和。
//!
//! 第二处是**引擎自己知道**的一段固定延迟：母线总线限制器的
//! [`BUS_LIMITER_LATENCY_FRAMES`](crate::mixer::BUS_LIMITER_LATENCY_FRAMES)（33 帧）。
//! [ADR-0001 D44(b)] 要求它"必须回填进 `LatencyTable`"（"引擎链路上每一段延迟都可被
//! PDC 看见"）—— **只在限制器真的跑时**：`EngineSnapshot::from_project_with_limiter(.., true)`
//! 在**构造期**用 [`LatencyTable::add`] 把它加到 `master` 节点上；默认档
//! （`from_project`，任务单 `#302`）**不跑限制器、不回填**，因此
//! `output_latency() == total_latency()`。它接在总线求和**之后**，因此只进
//! [`PdcPlan::output_latency`]、**不**产生任何 `D(v)`。
//!
//! [`LatencyTable`] 仍然可以显式注入（[`PdcPlan::compute`] 接收它），
//! 供离线对账/测量注入使用；但**默认路径**永远走上面这两处。

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;
use yeban_model::{EntityId, RoutingGraph, RoutingKind, TrackV3, YebanProjectV1};

/// PDC 计算的错误类型。
///
/// 只派生 `PartialEq`/`Eq`（不含 `f32`），因此测试可以直接对错误做断言。
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PdcError {
    /// 指定的 master 节点不在 `RoutingGraph::nodes` 里。
    #[error("PDC: master node is not present in routing graph nodes")]
    UnknownMaster {
        /// 传入的 master 身份。
        master: EntityId,
    },

    /// 某条边的端点不在 `RoutingGraph::nodes` 里。
    ///
    /// `RoutingGraph::validate()` 也会拒绝这种图；这里再查一遍是因为
    /// [`PdcPlan::compute`] 不假设调用方已经 `validate()` 过（离线渲染器可能
    /// 直接从反序列化结果构造）。
    #[error("PDC: routing edge endpoint is not present in routing graph nodes")]
    DanglingEdge {
        /// 缺失的节点身份。
        node: EntityId,
    },

    /// 路由图成环。`nodes` 是拓扑排序**无法消化**的节点（按键升序，确定性）。
    ///
    /// 返回错误而不是死循环是硬要求 —— 无效输入（损毁工程 / 恶意 MCP 请求）
    /// 不得让引擎挂死。
    #[error("PDC: routing graph contains a cycle ({} unresolved nodes)", nodes.len())]
    Cycle {
        /// 参与环（或依赖环）的节点，按键升序。
        nodes: Vec<EntityId>,
    },
}

/// 每个节点的**自身处理延迟**（采样点）[ARCH-PDC-001]。
///
/// 键是节点身份（音轨/总线），值是该节点内部（设备链、限幅器前瞻等）引入的延迟。
/// 用 `BTreeMap` 而不是 `HashMap`：迭代顺序必须确定 [红线 4 / MODEL-AST-003]。
///
/// 缺省值语义：**未登记的节点延迟为 0**（`get` 不返回 `Option`）。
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
    ///
    /// 用途：设备链之外的、**引擎自己知道**的一段固定延迟 —— 目前唯一的调用点是
    /// 母线总线限制器的前瞻环长（[ADR-0001 D44(b)]，见
    /// [`crate::mixer::BUS_LIMITER_LATENCY_FRAMES`]）。
    /// 模型的 `DeviceDefinition::latency_samples` 仍然是**设备**延迟的唯一事实源；
    /// 本方法只做"把两段延迟落在同一个节点上"这一件事，不引入第三个来源。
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
    ///
    /// **设备**延迟的唯一来源：`DeviceDefinition::latency_samples`（模型层的权威字段）。
    /// 本函数**只**做设备链汇总；引擎自己知道的那一段固定延迟（母线限制器的 33 帧）
    /// 由 [`crate::snapshot::EngineSnapshot::from_project`] 随后用 [`Self::add`] 追加
    /// —— 两处来源在 `graph` 模块文档里逐条登记。
    #[must_use]
    pub fn from_project(project: &YebanProjectV1) -> Self {
        Self::from_tracks(&project.tracks)
    }

    /// 从工程音轨集合投影出延迟表 [ARCH-PDC-001]。
    ///
    /// 节点的自身延迟 = 该节点设备链上所有**未旁通**设备的 `latency_samples` **之和**
    /// （饱和相加，避免恶意工程用 `u32::MAX` 造出回绕）。
    ///
    /// 两个刻意的语义决定：
    ///
    /// 1. **旁通设备不计入**：`bypassed == true` 表示该设备不在信号路径上，
    ///    它对相位没有贡献。若将来发现某些宿主仍然报告旁通设备的延迟，只改这一处。
    /// 2. **`0` 就是"真的零延迟"**：`DeviceDefinition::latency_samples` 是**必需字段**
    ///    [ADR-0001 D43]，**缺字段由 `yeban-model` 在反序列化时报错** ⇒ "未上报"这个状态
    ///    不存在，本函数没有必要（也没有能力）去区分"漏报"与"零延迟"。
    ///    它只做一件事：把设备链上的上报值加起来。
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
}

/// 一次 PDC 计算的结果：拓扑序 + 每节点累积延迟 + 每节点补偿延迟。
///
/// 纯数据、可 `Clone`、可放进 [`crate::snapshot::EngineSnapshot`] 并被 `Arc` 共享。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PdcPlan {
    order: Vec<EntityId>,
    latency: BTreeMap<EntityId, u32>,
    arrival: BTreeMap<EntityId, u32>,
    compensation: BTreeMap<EntityId, u32>,
    /// ⭐ **stage 21**：`remaining(v)` —— 从 `v` 的**输出端**到主总线**求和输入端**
    /// 的最长**内在**剩余延迟（采样点；⛔ 不含任何补偿、⛔ 不含 `master` 自己的延迟）。
    /// 它只用于读数与对账（补偿量本身见 [`Self::chain_compensation`]）。
    downstream: BTreeMap<EntityId, u32>,
    /// ⭐ **stage 21**：`D_chain(v) = max over 后继 s of ( L(s) − arrival(v) )` ——
    /// **下游求和式**补偿（Logic 同款口径：只延迟**短支路**，关键路径一格不补）。
    ///
    /// 与 [`Self::compensation`]（**全局上游式**，`D(v) = L_max − arrival(v)`）的差别
    /// 只在"支路下游还有延迟"时显形：**串行总线链**（`T → B(64) → M`）里全局式给
    /// `T` 补 64，与 `B` 自己的 64 叠成 128 ⇒ 过补、反而错位 64 帧；下游求和式给
    /// `T`／`B` 全 0（`B` 单入边 ⇒ `L(B) = arrival(T)` ⇒ 差为 0）。
    ///
    /// 逐边不变量：`∀ u → s:  arrival(u) + D_chain(u) == L(s)`。
    ///
    /// ⚠ 实时侧在 **stage 22** 起改为按本表武装（`CompensationBank::rearm` 读它）。
    chain_compensation: BTreeMap<EntityId, u32>,
    /// ⭐ **stage 26 —— 逐边补偿 `D(u→s) = L(s) − arrival(u)`**（`(源, 目的)` 升序）。
    ///
    /// 与 [`Self::chain_compensation`] 的关系：后者把**同一节点的所有出边取 `max`**
    /// （一个节点只有一条延迟线时唯一可行的解）；本表把每条边单独记下来 ⇒ 一个节点
    /// 出多条边、且各边下游求和点不同时，**每条边拿自己的补偿量**，不再被 `max`
    /// 拖着走。
    ///
    /// 逐边不变量不变：`∀ u → s: arrival(u) + D(u→s) == L(s)`。
    ///
    /// ⚠ 单出边节点上两列**恒等**（`max` 只有一项）⇒ 老工程的听感与读数一位不动。
    edge_compensation: BTreeMap<(EntityId, EntityId), u32>,
    excluded: Vec<EntityId>,
    total_latency: u32,
    output_latency: u32,
}

impl PdcPlan {
    /// 计算 PDC 计划 [ARCH-PDC-001]。
    ///
    /// - `graph`：唯一路由事实源 [MODEL-AST-004]（不要求预先 `validate()`）；
    /// - `master`：主总线节点身份（来自 `YebanProjectV1::master_bus_track_id`）；
    /// - `latencies`：各节点自身处理延迟。
    ///
    /// # Errors
    ///
    /// - [`PdcError::UnknownMaster`]：`master` 不在 `graph.nodes` 里；
    /// - [`PdcError::DanglingEdge`]：有边的端点不在 `graph.nodes` 里；
    /// - [`PdcError::Cycle`]：图成环（返回无法归约的节点集合，**不死循环**）。
    pub fn compute(
        graph: &RoutingGraph,
        master: EntityId,
        latencies: &LatencyTable,
    ) -> Result<Self, PdcError> {
        let nodes: BTreeSet<EntityId> = graph.nodes.iter().copied().collect();
        if !nodes.contains(&master) {
            return Err(PdcError::UnknownMaster { master });
        }

        // --- 邻接表（BTreeMap ⇒ 迭代确定；同一对节点的重边去重） ---
        let mut successors: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut predecessors: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        for edge in graph.edges.values() {
            // ⭐ 逐件＋侧链期 4：侧链边是**键输入**、不是音频通路 ——
            // 它不搬样本、不带延迟，不得进 PDC 邻接：否则同轨自键
            // （源 = 目的）或两轨互键都会被误判成环、整份快照建不出来。
            // 键边的求值规则在渲染计划侧（`yeban-render` 的键挂接），
            // 悬空键边在那里计未求值，不归 PDC 管。
            if edge.kind == RoutingKind::Sidechain {
                continue;
            }
            for endpoint in [edge.source_node, edge.destination_node] {
                if !nodes.contains(&endpoint) {
                    return Err(PdcError::DanglingEdge { node: endpoint });
                }
            }
            successors
                // R215③（如实登记）：本函数内 insert（7 处，**单值存储** ⇒ 后者胜）与这里的
                // entry(..).or_default().push(..)（2 处，**累积** ⇒ 两条都留、顺序保持）并存。
                // 二者**不是同一情形的两种政策**，差异是**故意的**（遍历确定性依赖累积顺序）。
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

        // --- 1. Kahn 拓扑排序（键序 ⇒ 确定性） ---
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

        // --- 2. 关键路径：L(v) 与 arrival(v) ---
        // L(v) = max over 前驱 p of arrival(p)；arrival(v) = L(v) + own_latency(v)。
        // 注意 arrival(p) **已经包含** p 自身的处理延迟，不能再加一次。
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
        // `L_max` = 求和节点**输入端**的最长支路延迟 = `L(master)`（规范 §3.4 第 2 条）。
        // `master` 自身的处理延迟（母线限制器的 33 帧）发生在求和**之后**，因此它
        // **不参与** `D(v)` 的对齐基准 —— 算进去只会给每条支路白加 N 帧延迟线，
        // 一个相位也补不回来。它进 [`PdcPlan::output_latency`]（引擎输出的固定后移）。
        let total_latency = latency.get(&master).copied().unwrap_or(0);
        let output_latency = arrival.get(&master).copied().unwrap_or(0);

        // --- 3. 只对"能到达 master"的子图分配补偿延迟 ---
        // 若 p → v 且 v 能到达 master, 则 p 也能到达 master, 因此该子图对前驱封闭,
        // 于是 ∀v ∈ Reachable \ {master}: arrival(v) <= L_max,
        // D(v) = L_max - arrival(v) 不会下溢。
        // `master` 自己：`arrival(master) = L_max + own_latency(master) >= L_max`
        // ⇒ `saturating_sub` 恒得 0（求和节点不需要、也不能有延迟线）。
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
        // --- 4. ⭐ **stage 21**：下游求和式补偿 `D_chain(v)` ---
        //
        // 真正的对齐判据是**逐条入边**的：对每条 `u → s`，`arrival(u) + D(u)`
        // 必须等于 `L(s)`（`s` 的**求和输入端**累积延迟）。于是
        //
        //     D(v) = max over 后继 s of ( L(s) − arrival(v) )
        //
        // —— `L(master)` 就是 `L_max`；`s` 是总线时 `L(s)` **不含** `s` 自己的
        // 链延迟（那段发生在它内部求和之后），所以串行总线链上 `D` 恒为 0，
        // ⛔ 不会像全局式那样把"下游自己的延迟"再补一遍。
        //
        // 关键性质：**关键路径上的节点补偿为 0，只有短支路被延迟**（Logic 同款）。
        // `max` 取所有后继 ⇒ 一个节点出多条边时按"最长的那个下游求和点"对齐
        // （同一节点只有一条延迟线，`⛔` 无法逐边不同 —— 这条边界如实登记）。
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
                // 求和节点本身：补偿恒 0（给它延迟只会把整个输出再后移）。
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

        // --- 5. ⭐ **stage 26**：逐边补偿表 ---
        //
        // 与第 4 段同一个 `need`（`L(s) − arrival(u)`），只是**不再对出边取 max**：
        // 每条边一行。`master` 作为源的边恒 0（求和节点不延迟自己）。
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
    /// **内在**剩余延迟（⛔ 无补偿、⛔ 不含 `master` 自己的延迟）。
    #[must_use]
    pub fn downstream(&self, node: &EntityId) -> Option<u32> {
        self.downstream.get(node).copied()
    }

    /// ⭐ **stage 21**：**下游求和式**补偿 `D_chain(v) = max over 后继 s of (L(s) − arrival(v))`。
    ///
    /// 与 [`Self::compensation`] 的区别见 `chain_compensation` 字段文档：
    /// **串行总线链**下全局式会过补，本式不会。`v` 不可达 master（或无 `master`）时
    /// 返回 `None`，与 [`Self::compensation`] 同口径。
    ///
    /// ⚠ 实时侧自 **stage 22** 起按本表武装（见 `CompensationBank::rearm`）。
    #[must_use]
    pub fn chain_compensation(&self, node: &EntityId) -> Option<u32> {
        self.chain_compensation.get(node).copied()
    }

    /// 按 `EntityId` 升序的全部下游式补偿（`master` 自己的值恒为 0，故不单独过滤）。
    pub fn chain_compensations(&self) -> impl Iterator<Item = (&EntityId, &u32)> {
        self.chain_compensation.iter()
    }

    /// ⭐ **stage 26**：`u → s` 这一条边的补偿量 `D(u→s)`（采样点）。
    ///
    /// 边不在计划里（含 `s` 不可达 master）⇒ `None`。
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
    ///
    /// 它是 `D(v)` 的对齐基准，**不包含** `master` 自身的处理延迟（求和之后、
    /// 限制器**开启时**的 33 帧）。需要"引擎输出相对工程时间轴后移多少"请读
    /// [`Self::output_latency`]（默认档两者相等）。
    #[must_use]
    pub fn total_latency(&self) -> u32 {
        self.total_latency
    }

    /// 引擎**输出**总延迟：`arrival(master) = L_max + own_latency(master)`（采样点）。
    ///
    /// 它是"喂进引擎第 0 帧的信号在第几帧出现在输出"的那个数 —— 既含支路对齐用的
    /// `L_max`，也含接在**总线求和之后**的 `master` 自身延迟
    /// （母线限制器**开启时**的 [`BUS_LIMITER_LATENCY_FRAMES`](crate::mixer::BUS_LIMITER_LATENCY_FRAMES)
    /// = 33 帧，[ADR-0001 D44(b)]；默认档限制器关 ⇒ 没有这 33 帧）。
    ///
    /// ⚠ 它**不是** [`Self::total_latency`]：后者只是支路对齐基准。
    /// **默认档（限制器关）两者相等**；只有开启档才相差 33 帧。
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
///
/// - 缓冲在构造期一次性分配（`Vec<f32>`），`process*` **零分配、零锁、无分支预测悬崖**
///   [ARCH-RT-001]；
/// - `delay == 0` 是显式直通快路径（**不读**旧样本，避免"延迟 0 却读到陈旧值"的经典
///   bug）—— 注意它仍然**写**（见下面的不变量）；
/// - 索引按下标取模而非 `%` 运算，避免每样本一次除法。
///
/// ## 环的**不变量**：它是输入端最近 `capacity − 1` 个样本的连续记录
///
/// `process*` 每处理一帧都把那帧写进环 —— `delay == 0` 时也写，只是不做抽头读。
/// 于是"写头之前 `delay` 格"永远是"`delay` 帧之前的那个输入样本"。这条不变量是
/// 两件事的前提：
///
/// 1. **换延迟**只改抽头距离 ⇒ 输出永远是新延迟下的输入，不会吐出"上一次非零延迟
///    留下、此后从未被读出的陈音频"（[ARCH-DET-001] 要求可复现的输出，而"吐什么"
///    取决于上一次调过什么延迟，那不是可复现的输出）；
/// 2. **清线**（[`Self::reset`]）之后，本线与一个全新的 `DelayLine::new(capacity)`
///    加 `set_delay(delay)` **逐样本逐位相同**。
///
/// ⚠ 少了"`delay == 0` 也写"这一条，环会在直通期间**冻结**在直通之前的时刻：
/// 之后延迟再变正，抽头读到的就是那段陈音频（可能来自几秒前），而不是零历史。
/// 这与 `crate::rt` 逐轨循环里"停住时也喂延迟线 —— 不推进它会让恢复播放时吐出
/// 上一次停住前的陈音频"是同一条理由，只是这里冻结的触发条件是 `delay == 0`。
///
/// ## 代价与**被否决的替代方案**（写进代码，因为这是取舍不是疏忽）
///
/// 记录意味着 `delay == 0` 的直通分支不再是"整块 O(1) 直接返回"，而是每帧一次
/// `buffer[write] = sample` 加一次写头推进（**没有设备链延迟的工程里全部节点的
/// `D(v)` 都是 0** ⇒ 那条分支对每条轨都跑）。换来的回报是"把延迟开正"那一刻输出
/// **无缝**变成 `x(t − delay)`（正是 PDC 要的对齐，没有空档）。
///
/// 替代方案是"直通期间不记录，但在 `delay` 由 0 变正时清线"：稳态零代价，代价是
/// 那一刻**吞掉 `delay` 帧**（`delay = 400` 时是 8 ms 的空档）。两者都会动到一段
/// 音频（插入延迟这件事本身如此），但"吞掉 8 ms"是一条听得见的断口，而"重复最近
/// `delay` 帧"只是相位跳变 —— 与 `crate::rt` 已有的"停住时也喂线"同口径，故选前者。
#[derive(Clone, Debug)]
pub struct DelayLine {
    buffer: Vec<f32>,
    /// ⭐ stage 8：**右声道环**（与 `buffer` 同容量、同游标）。
    ///
    /// 单声道通路只碰 `buffer`；分声道通路（[`Self::process_pair_in_place`]）
    /// 一次推进**一个**游标、同时读写两条环 ⇒ 两个声道拿到**同一份延迟相位**，
    /// 且线上状态只前进一次（⛔ 不是"跑两遍单声道线"）。
    buffer_r: Vec<f32>,
    write: usize,
    delay: usize,
}

impl DelayLine {
    /// 构造一条最大延迟为 `max_delay_samples` 的延迟线。
    ///
    /// 缓冲长度为 `max_delay_samples + 1`，因此 `delay == max_delay_samples` 也是合法的
    /// （读写指针在环上恰好相差 `max_delay_samples` 格）。
    #[must_use]
    pub fn new(max_delay_samples: usize) -> Self {
        let capacity = max_delay_samples.saturating_add(1).max(1);
        Self {
            buffer: vec![0.0; capacity],
            buffer_r: vec![0.0; capacity],
            write: 0,
            delay: 0,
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
    pub fn set_delay(&mut self, samples: usize) -> usize {
        self.delay = samples.min(self.buffer.len() - 1);
        self.delay
    }

    /// 清零缓冲内容并把写头归零（**保留延迟设置**）。
    ///
    /// ## 语义口径：清完之后与一个**全新实例**逐位相同
    ///
    /// 结果状态 = `DelayLine::new(capacity)` 加 `set_delay(delay)` 两条调用之后的
    /// 状态：缓冲全零、写头 `0`。因此接下来的 `delay` 个输出样本是**逐位零**，
    /// 之后是本线自己的输入 —— 环里**不留**任何旧抽头（这正是
    /// [`CompensationBank::rearm`] 在槽位换主人时要它的理由）。
    ///
    /// 代价是一次 `fill`（零分配、零锁、零 I/O [MUST-GATE-001]）⇒ 只在
    /// **配置变更**时调用，绝不进逐样本路径。
    pub fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.buffer_r.fill(0.0);
        self.write = 0;
    }

    /// 是否处于直通状态（`delay == 0`）。
    #[must_use]
    pub fn is_passthrough(&self) -> bool {
        self.delay == 0
    }

    /// 就地处理一个块：`buf[i] = buf[i - delay]`。
    ///
    /// 因为是就地环形推进，块边界天然连续 —— PDC 的对齐在任意块长下都成立，
    /// 不要求 `buf.len()` 等于渲染量子。
    ///
    /// ⚠ `delay == 0` 时输出**逐位等于输入**，但输入仍然写进环：见类型文档的
    /// "环的不变量"。少了这次写，之后把延迟开正就会重放陈音频。
    pub fn process_in_place(&mut self, buf: &mut [f32]) {
        if buf.is_empty() {
            return;
        }
        let capacity = self.buffer.len();
        let mut write = self.write;
        if self.delay == 0 {
            for sample in buf.iter() {
                self.buffer[write] = *sample;
                write += 1;
                if write == capacity {
                    write = 0;
                }
            }
            self.write = write;
            return;
        }
        let mut read = (write + capacity - self.delay) % capacity;
        for sample in buf.iter_mut() {
            let delayed = self.buffer[read];
            self.buffer[write] = *sample;
            *sample = delayed;
            write += 1;
            if write == capacity {
                write = 0;
            }
            read += 1;
            if read == capacity {
                read = 0;
            }
        }
        self.write = write;
    }

    /// 处理 `input` 写入 `output`（按较短者长度工作，不 panic）。
    ///
    /// `delay == 0` 的分支与 [`Self::process_in_place`] 同款：输出逐位等于输入，
    /// 但输入仍然写进环（见类型文档的不变量）。
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        let capacity = self.buffer.len();
        let mut write = self.write;
        if self.delay == 0 {
            for (out, inp) in output.iter_mut().zip(input) {
                *out = *inp;
                self.buffer[write] = *inp;
                write += 1;
                if write == capacity {
                    write = 0;
                }
            }
            self.write = write;
            return;
        }
        let mut read = (write + capacity - self.delay) % capacity;
        for (out, inp) in output.iter_mut().zip(input) {
            let delayed = self.buffer[read];
            self.buffer[write] = *inp;
            *out = delayed;
            write += 1;
            if write == capacity {
                write = 0;
            }
            read += 1;
            if read == capacity {
                read = 0;
            }
        }
        self.write = write;
    }
    /// ⭐ stage 8：**一对声道共用一个游标**的就地处理（分声道通路专用）。
    ///
    /// 语义与 [`Self::process_in_place`] **逐声道等价**：左用 `buffer`、右用 `buffer_r`，
    /// 延迟量、预热静音、块边界连续性全部相同；区别只有一个 —— **游标只推进一次**。
    /// 「对两条缓冲各跑一次单声道」会把写头推进两次，右声道的相位就会与左错开
    /// 一整个块长 ⇒ 分声道通路必须走这里。
    ///
    /// ⚠ `delay == 0` 时输出仍**逐位等于输入**，但两条环照样写入（环的不变量同上）。
    pub fn process_pair_in_place(&mut self, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        let capacity = self.buffer.len();
        let mut write = self.write;
        let delay = self.delay;
        if delay == 0 {
            for index in 0..frames {
                self.buffer[write] = left[index];
                self.buffer_r[write] = right[index];
                write += 1;
                if write == capacity {
                    write = 0;
                }
            }
            self.write = write;
            return;
        }
        let mut read = (write + capacity - delay) % capacity;
        for index in 0..frames {
            let delayed_left = self.buffer[read];
            let delayed_right = self.buffer_r[read];
            self.buffer[write] = left[index];
            self.buffer_r[write] = right[index];
            left[index] = delayed_left;
            right[index] = delayed_right;
            write += 1;
            if write == capacity {
                write = 0;
            }
            read += 1;
            if read == capacity {
                read = 0;
            }
        }
        self.write = write;
    }
}

/// 一次 PDC 计划对应的延迟线集合（每个需要补偿的节点一条）。
///
/// 构造期完成全部 `Vec` 分配；[`apply`](Self::apply) 走 `binary_search` 定位，
/// **处理期零分配** [ARCH-RT-001]。
///
/// ## 两条构造路径（离线 vs 实时）
///
/// | 路径 | 构造 | 重新武装 |
/// | :--- | :--- | :--- |
/// | 离线（`from_plan`） | 按计划**精确**分配：每条线容量恰为 `D_i + 1` | 不需要（一次渲染一份计划） |
/// | 实时（`preallocated` + [`rearm`](Self::rearm)） | 构造期按上限**预分配**定长池 | 快照边界只写 `set_delay` ⇒ 零分配 |
///
/// 实时路径不能按计划分配：计划来自**控制线程**、随时可能变大，而回调内分配是
/// [MUST-GATE-001] 的一票否决。代价是池有一条**容量上限**，超出时
/// [`rearm`](Self::rearm) 不静默丢样本，而是把差额回报给调用方（`EngineRuntime`
/// 把它记进 `EngineStats` 的 `pdc_unarmed_nodes` / `pdc_clamped_frames`）。
#[derive(Clone, Debug)]
pub struct CompensationBank {
    /// 按键升序（`PdcPlan::compensation` 是 `BTreeMap`，天然有序）。
    ///
    /// `preallocated` 之后本 `Vec` 的长度固定不变（**绝不在处理期增长或截断**：
    /// 增长会分配、`truncate` 会 `Drop` 延迟线 ⇒ `dealloc`），只有**前 `armed` 项**
    /// 参与查找。
    entries: Vec<(EntityId, DelayLine)>,
    /// 已武装的条数（`entries[..armed]` 有效且按键升序）。
    armed: usize,
    /// **见证计数**：槽位**换了主人**的累计次数（每个"绑定变更·槽位"记 1）。
    ///
    /// 它是"重绑分支真的被走到"的机械证据。重绑是**唯一**会清延迟线的路径，而
    /// "走过重绑"与"没走过"在分配/锁/I/O 读数上完全一样（两支都不分配）⇒ 没有
    /// 这个数，零分配判据对那条新分支就是**盲的**（可以删掉它而全绿）。
    /// 与 [`Self::processed_blocks`] 同族：只增不减，`wrapping_add` 无分支。
    rebindings: u64,
    /// **见证计数**：`apply` 真的施加过**非零**延迟的"节点·块"次数。
    ///
    /// 只增不减、`delay == 0` 的直通不计。它是"延迟线真的在信号路径上"的机械证据：
    /// 「武装了」不等于「被调用了」，而一个被武装却从不被调用的 bank 在音频读数上
    /// 就是一个**静默的**相位错位。递增是 `wrapping_add(u64::from(..))`，**无分支**、
    /// **零分配**，仍满足 [ARCH-RT-001]。
    processed_blocks: u64,
}

/// [`CompensationBank::rearm`] 未能精确兑现的补偿量。
///
/// **正常恒为全零**。非零意味着实时侧的定长池装不下这一份计划：调用方必须把它
/// 记成可读的读数，而不是当作"补偿成功"。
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
        // ⭐ stage 22：按**下游求和式**补偿表分配（与 `rearm` 同一张表，离线/实时同口径）。
        for (node, samples) in plan.chain_compensation.iter() {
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
    ///
    /// 构造期一次分配；之后只用 [`rearm`](Self::rearm) 重新绑定节点与延迟，
    /// 因此回调内零分配。初始状态一条都没武装（`len() == 0`）。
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

    /// 用一份新计划重新武装（**零分配**：只写节点键、`set_delay` 与"换主人时清线"）。
    ///
    /// 武装顺序就是计划里 `compensation` 的迭代顺序（`BTreeMap` 按键升序），因此
    /// `entries[..armed]` 始终保持按键升序 —— [`apply`](Self::apply) 的
    /// `binary_search` 前提由此成立。
    ///
    /// ## 槽位绑定变更时必须清线
    ///
    /// 槽位是**按下标**绑定的（"计划里的第 i 个键"→"第 i 条延迟线"），而计划里的键
    /// 就是**能到达母线**的节点集合 ⇒ 工程里删掉一条轨（或任何节点）会让它后面的
    /// 每个节点**各下移一格**。那条线里留着上一任节点的输入历史与写头位置
    /// （[`DelayLine`] 的不变量）⇒ 新主人会先把**另一个节点的音频**播出来，最长
    /// `delay` 帧。修法是"换主人就 [`DelayLine::reset`]"：清完之后那条线与一个全新
    /// 实例逐位相同。同一张表在 `crate::rt` 里的三个姊妹实现（通道条 / 混响 /
    /// 卷积混响）都按"身份变了就复位或重建"处理，这里是那张表的第四条。
    ///
    /// 这一支是**逐修订**的（不是逐样本），只做一次 `fill` 加两个标量写：
    /// 零分配、零锁、零 I/O [MUST-GATE-001]。稳态（节点集合不变）下一次都不跑 ——
    /// 那时 `slot_node` 与计划键逐位相同。
    ///
    /// 两个上限（都由构造期容量决定，**都不静默**）：
    /// 1. 槽位不够 ⇒ 多出来的节点进 [`RearmShortfall::unarmed_nodes`]；
    /// 2. 延迟超过线容量 ⇒ 钳到容量上界（[`DelayLine::set_delay`] 的语义），
    ///    差额进 [`RearmShortfall::clamped_frames`]。
    pub fn rearm(&mut self, plan: &PdcPlan) -> RearmShortfall {
        let mut shortfall = RearmShortfall::default();
        let mut armed = 0usize;
        let mut rebindings = 0u64;
        // ⭐ stage 22：实时侧改按**下游求和式**表武装（`D(v) = max over 后继 s of
        // (L(s) − arrival(v))`）。串行总线链上 `D` 为 0 ⇒ 不会把下游自己的链延迟
        // 再补一遍；**关键路径一格不补，只延迟短支路**。
        //
        // ⚠ 顺序不变：`chain_compensation` 与 `compensation` 是**同一组键**（都是
        // `Reachable(master)`），因此 `entries[..armed]` 仍然按键升序，
        // `apply` 的 `binary_search` 前提不依赖"换了哪张表"。
        for (node, &wanted) in plan.chain_compensation.iter() {
            if armed >= self.entries.len() {
                shortfall.unarmed_nodes += 1;
                continue;
            }
            let wanted = wanted as usize;
            let (slot_node, line) = &mut self.entries[armed];
            if *slot_node != *node {
                line.reset();
                *slot_node = *node;
                rebindings = rebindings.wrapping_add(1);
            }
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
    ///
    /// 用途是**覆盖度见证**：零分配/零锁/零 I/O 判据必须能回答"那条清线分支真的
    /// 被走到了吗"。调用方（`crate::rt`）把它转成
    /// [`EngineRuntime::pdc_rebindings`](crate::rt::EngineRuntime::pdc_rebindings)。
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
    ///
    /// 返回 `true` 表示该节点确实有一条延迟线（即使是直通），`false` 表示该节点
    /// 不在本计划内（调用方应视为"无需补偿"）。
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
    ///
    /// 语义与 [`Self::apply`] 相同（未武装 ⇒ `false`、计数口径相同），区别只在
    /// 它把左右两条缓冲交给**同一条延迟线的一个游标**（[`DelayLine::process_pair_in_place`]）
    /// ⇒ 补偿延迟对两个声道**同值**，且线上状态只推进一次。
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
///
/// 与 [`CompensationBank`] 同形（构造期预分配 ＋ 快照边界 `rearm` ＋ 逐块
/// `apply_pair`），差别只有一处：**键是一条边**，不是节点。
///
/// 为什么需要它：`chain_compensation` 对一个节点的**所有出边取 `max`** ⇒ 出边
/// 下游求和点不同时，短边被那条 `max` 拖着多补（或被少补），逐边不变量
/// `arrival(u) + D(u→s) == L(s)` 就只在最长的那条边上成立。本池让每条边拿
/// 自己的补偿量。
///
/// ⚠ 口径：键 `(源, 目的)` 是**路由图里的有向边**，与模型侧的边身份**不是**同一个
/// 概念（后者是 `EntityId`，一条边一个 id）。这里要的是"同一个源、两条不同的
/// 目的"能分开 ⇒ 必须用二元键。
pub struct EdgeBank {
    /// 键升序（`PdcPlan::edge_compensation` 是 `BTreeMap<(EntityId, EntityId), u32>`）。
    entries: Vec<((EntityId, EntityId), DelayLine)>,
    /// 已武装条数（`entries[..armed]` 有效且按键升序）。
    armed: usize,
    /// 槽位换主人的累计次数（与 [`CompensationBank::rebindings`] 同口径）。
    rebindings: u64,
    /// 真的施加过**非零**延迟的"边·块"次数（与 [`CompensationBank::processed_blocks`]
    /// 同口径）。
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

    /// 按计划的逐边表重新武装（零分配：只写键、`set_delay`、换主人时 `reset`）。
    pub fn rearm(&mut self, plan: &PdcPlan) -> RearmShortfall {
        let mut shortfall = RearmShortfall::default();
        let mut armed = 0usize;
        let mut rebindings = 0u64;
        for (edge, &wanted) in plan.edge_compensation.iter() {
            if armed >= self.entries.len() {
                shortfall.unarmed_nodes += 1;
                continue;
            }
            let wanted = wanted as usize;
            let (slot_edge, line) = &mut self.entries[armed];
            if *slot_edge != *edge {
                line.reset();
                *slot_edge = *edge;
                rebindings = rebindings.wrapping_add(1);
            }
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
    ///
    /// 返回 `true` 表示池里确实有这条边（即使是直通），`false` 表示这条边不在
    /// 本计划里（调用方应视为"无需补偿"）。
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
///
/// 与 [`CompensationBank`] 同形（预分配定长池＋快照边界 `rearm`＋逐块
/// `apply`），但事实源不同：PDC 的延迟来自插件延迟补偿计划（`PdcPlan`），
/// 这里的延迟来自用户在轨上写的 `delay_samples` / `invert_polarity`
/// （`TrackV3` → `TrackParams` → 快照边界的一张 `(轨, 延时, 反转)` 表）。
///
/// ## 最小值平移（负延时 = 相对提前）
///
/// 与离线侧 [`yeban_render::render::RenderPlan`] 同一条口径：`rearm` 对
/// 输入表取 `min(0, 全部延时)`，每轨有效延时 = `delay − min`（最早那轨
/// 为 0，其余按差值延迟），整曲只整体后移 `|min|`。有效延时上界 =
/// `2 × 4800 = 9600` 采样 ⇒ 池的线容量由调用方按此定（见
/// `crate::rt::MAX_PHASE_DELAY_FRAMES`），`set_delay` 的钳制在正常输入下
/// 恒不触发；一旦触发仍进 `RearmShortfall::clamped_frames`（不静默）。
///
/// ## 恒等轨不占槽位
///
/// 延时 0 且不反转的轨**不进** `rearm` 的输入表（调用方过滤）或在 `rearm`
/// 里被跳过 ⇒ `apply` 对它返回 `false`、样本一位不动。
pub struct PhaseBank {
    /// 按键升序（输入表是 `BTreeMap` 的迭代顺序，天然有序）。
    ///
    /// `preallocated` 之后本 `Vec` 的长度固定不变（**绝不在处理期增长或截断**），
    /// 只有**前 `armed` 项**参与查找。
    entries: Vec<(EntityId, DelayLine)>,
    /// 与 `entries` 下标对齐的极性反转标志（`true` = 该轨输出乘 −1）。
    ///
    /// 与延迟线**同一张表**：换主人时反转标志随槽位一起换（`rearm` 里同下标写），
    /// 不存在"线是 A 的、标志是 B 的"这种错位。
    invert: Vec<bool>,
    /// 已武装的条数（`entries[..armed]` 有效且按键升序）。
    armed: usize,
    /// **见证计数**：槽位**换了主人**的累计次数（每个"绑定变更·槽位"记 1）。
    ///
    /// 与 [`CompensationBank::rebindings`] 同族：它是"重绑分支真的被走到"的
    /// 机械证据。
    rebindings: u64,
    /// **见证计数**：`apply` 真的施加过**非零延迟或反转**的"节点·块"次数。
    ///
    /// 只增不减、恒等直通不计。它是"延迟线真的在信号路径上"的机械证据。
    processed_blocks: u64,
}

impl PhaseBank {
    /// 预分配 `slots` 条上限为 `max_delay_samples` 的延迟线（**实时路径**）。
    ///
    /// 构造期一次分配；之后只用 [`rearm`](Self::rearm) 重新绑定节点与延迟，
    /// 因此回调内零分配。初始状态一条都没武装（`len() == 0`）。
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
    ///
    /// `phases` 是 `(轨, 延时, 反转)` 表，**必须按键升序**（调用方从
    /// `EngineSnapshot::tracks()`——`BTreeMap`——迭代得到，天然有序），
    /// 因此 `entries[..armed]` 始终保持按键升序 —— [`apply`](Self::apply) 的
    /// `binary_search` 前提由此成立。恒等项（延时 0 且不反转）在这里被跳过，
    /// 不占槽位。
    ///
    /// ## 槽位绑定变更时必须清线
    ///
    /// 与 [`CompensationBank::rearm`] 同一条规则（见那里的文档）：槽位是按
    /// 下标绑定的，换主人就 [`DelayLine::reset`]，否则新主人会先把另一个节点
    /// 的音频播出来。反转标志随槽位一起换写，不留上一任的值。
    ///
    /// 两个上限（都由构造期容量决定，**都不静默**）：
    /// 1. 槽位不够 ⇒ 多出来的节点进 [`RearmShortfall::unarmed_nodes`]；
    /// 2. 延迟超过线容量 ⇒ 钳到容量上界，差额进 [`RearmShortfall::clamped_frames`]。
    pub fn rearm(&mut self, phases: &[(EntityId, i32, bool)]) -> RearmShortfall {
        let mut shortfall = RearmShortfall::default();
        // 最小值平移：对表里的**全部**项取最小值（恒等项以 0 参与 —— 恒等项的 0
        // 不会把 min 拉得更低，但它自己的有效延时 = 0 − min：min < 0 时 > 0 ⇒
        // 它也必须占槽，否则相对偏移就丢了。R4 的 A −240 / B 0 正是此例：B 原值
        // 0、有效 240，不占槽就会在第 0 帧出声）。
        // 占槽只看**有效**值：有效 0 且不反转才跳过（直通，不占槽）。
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
    ///
    /// 返回 `true` = 该节点有武装（延时或反转至少其一非恒等）；`false` =
    /// 无武装，`buf` 一位不动。走带停住时调用方**也**调它（喂的是静音）：
    /// 延迟线是时间状态，不推进它会让恢复播放时吐出陈音频（与 PDC 同一条规则）。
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
    ///
    /// 与 [`Self::apply`] 同一口径（未武装 ⇒ `false`；`processed_blocks` 只按
    /// "延时非零或反转"计数），区别只在：左右两条缓冲交给**同一个延迟线游标**
    /// （[`DelayLine::process_pair_in_place`]）⇒ 对齐延时对两声道同值、极性同时反转、
    /// 线上状态只推进一次。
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
