//! 内部插件延迟补偿 (PDC) 的关键路径分析与延迟分配 [ARCH-PDC-001] [ARCH-PDC-002]。
//!
//! ## 规范化要求
//!
//! > **[ARCH-PDC-001]** 每个插件与内置设备必须精确上报其引入的处理延迟
//! > (`DeviceDefinition::latency_samples`)。
//! >
//! > **DAG 关键路径拓扑分析**: 在非实时线程构建 `EngineSnapshot` 时, 分析
//! > `RoutingGraph` 中从每个信号源到 Master 总线的所有声学通路, 计算各并行分支的
//! > 累积延迟, 确定最长延迟关键路径 `L_max`。
//! >
//! > **自动补偿对齐**: 对于累积延迟为 `L_i` 的并行分支, 在进入总线求和节点前自动
//! > 插入 `D_i = L_max − L_i` 采样点的环形延迟缓冲 (PDC Delay Line); 实时音频引擎与
//! > Rayon 离线母带渲染器**完全共用同一套 PDC 算法**。
//!
//! ## 本模块的状态: 引擎现在**有** PDC API 了, 但两者还不是同一个式子
//!
//! `crates/yeban-engine` 已经落地了 `graph::PdcPlan::compute`（拓扑排序 + 关键路径
//! `L(v)` / `arrival(v)` + 每节点补偿 `compensation`）, 并且按 [ADR-0001 D19] 用
//! `default-features = false` 就能不拖 `cpal` 消费它。**可直接复用的是它的拓扑排序
//! 与关键路径**；**不能**整段换成它的 `compensation`，因为那是另一个式子:
//!
//! | | 本模块（逐边） | `yeban-engine` 的 `compensation`（逐节点, 施加在节点输出） |
//! | :--- | :--- | :--- |
//! | 公式 | `D(s→d) = arrival[d] − output_latency[s]` | `D(v) = L_max − arrival(v)` |
//! | 基准 | **目的节点自己**的 `arrival`（局部） | **Master 的** `L_max`（全局） |
//!
//! 两者在星形图（所有源直连 Master）上给出相同的数, 但在"中间节点自己有延迟"的图上
//! 不同。取 `a(自身 0) → m`、`b(自身 0) → v(自身 5) → m`、`m(自身 0)`:
//! `L_max = 5` ⇒ 引擎给 `D(a)=5, D(b)=5, D(v)=0`, 于是 `v` 的输出落在第 10 帧
//! （`b` 的 5 帧 + `v` 自身的 5 帧）, 而 `a` 落在第 5 帧 —— **两条支路相差 5 帧**;
//! 本模块给 `D(a→m)=5, D(b→v)=0, D(v→m)=0` ⇒ 两条支路都在第 5 帧到达 `m`。
//! 差异的根源正是本模块文档下面第 2 条警告的"用全局 `L_max` 会把下游节点的自身延迟
//! 补偿第二次" —— `render.rs` 的判据 `pdc_compensation_is_inserted_only_where_branches_merge`
//! 就是为消灭这个行为写的（它的文档把这一形态称作"旧实现"）。
//!
//! 因此"整体退役 `plan()`"这件事**不是**一次替换: 要么引擎先按上表的逐边口径收敛,
//! 要么本模块只把**拓扑排序 + 关键路径**换成引擎的实现而保留逐边分配。本模块仍未
//! 依赖 `yeban-engine`（那需要给本 crate 加一条依赖边, 见 [ADR-0001 D19] 与
//! `docs/ledger/render-master-notes.md` 的 `needs` 清单）。
//!
//! 在那之前, 本模块是**纯函数、零 cpal 依赖、零第三方依赖**的, 因此本机可以用
//! `rustc --edition 2024 --test` 单独验证 (见 `verify/pure_modules.rs`)。
//!
//! ## 补偿延迟插在哪条边上: `D = arrival[目的] − output_latency[源]`
//!
//! 规范正文写的是 `D_i = L_max − L_i`, 并指定插在"进入总线求和节点前"。
//! 本实现把同一个式子**逐边**求解成 `Plan::edge_delay`:
//!
//! ```text
//! D(s → d) = arrival[d] − output_latency[s]      (饱和减; 结果恒 ≥ 0)
//! ```
//!
//! `arrival[d]` 是 `d` 全部入边 `output_latency` 的**最大值**, 也就是 `d` 自己的 `L_max`。
//! 三条可算的后果:
//!
//! 1. **单入边节点不补**。入边只有一条时 `arrival[d] == output_latency[s]` ⇒ `D = 0`。
//!    ⇒ 补偿只出现在**多入边**（真正的求和）节点上, 与规范的"进入总线求和节点前"一致。
//! 2. **求和节点用自己的 `arrival`, 不用 Master 的全局 `L_max`**。用全局值会把下游节点
//!    的**自身延迟补偿第二次**: 同一份信号在 Master 上分成相差数十帧的两波, 正是
//!    [ARCH-PDC-001] 要消灭的低频相位干涉。判据
//!    `a_deeper_bus_uses_its_own_arrival_not_the_master_critical_path` 钉住这一点。
//! 3. **`longest_path` 就是补偿后的实际前滚量**。逐边按上式补偿后 `A(n) == output_latency[n]`
//!    （归纳见 `every_branch_arrives_at_its_summing_node_together` 的文档）,
//!    因此 Master 的输出时刻恰好是 `longest_path` 而不是"比它更大"。
//!
//! ## 本模块零第三方依赖
//!
//! 图用泛型键 `K` 表达, 因此这里不出现 `EntityId` —— `render.rs` 负责把
//! `yeban_model::RoutingGraph` 投影成本模块的 [`Graph`]。副作用是 `pdc.rs` 可以
//! 被单独编译执行, 而"实体身份"这件事仍然只有一个事实源。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;

/// 参与 PDC 分析的有向无环图 (路由图的 PDC 投影)。
///
/// `edges` 是 `(source, destination)` 对。允许重复对 (同一对节点之间有并行边),
/// 因为"取入边延迟最大值"对重复是幂等的。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Graph<K> {
    /// 全部节点。
    pub nodes: Vec<K>,
    /// 全部有向边。
    pub edges: Vec<(K, K)>,
    /// 每个节点**自身**引入的处理延迟 (采样帧数), 即
    /// `DeviceDefinition::latency_samples` 的投影 [ARCH-PDC-001]。
    /// 未登记的节点按 0 处理。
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
    /// Master 输出的**实际前滚量**（帧）。
    pub longest_path: u32,
    /// 每条边需要插入的补偿延迟（帧）: `arrival[destination] − output_latency[source]`。
    ///
    /// 单入边节点上的值恒为 `0`（见模块文档第 1 条）; 多入边（求和）节点上, 它就是
    /// 规范 `D_i = L_max − L_i` 在**该节点**上的取值（`L_max` 取该节点自己的 `arrival`）。
    pub edge_delay: BTreeMap<(K, K), u32>,
    /// 确定性拓扑序 (Kahn + 最小键优先)。
    ///
    /// 求最大值的算法本身与处理顺序无关, 但**顺序本身也要确定**: `render.rs` 用它
    /// 来分层并行, 而层级划分必须逐次运行一致。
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
///
/// 每条边的补偿延迟是 `D(s → d) = arrival[d] − output_latency[s]`（见模块文档）。
/// 单入边节点因此恒得 `0`; 补偿只出现在真正合并多条支路的求和节点上。
///
/// # Errors
///
/// - [`PdcError::Cycle`] 图有环;
/// - [`PdcError::UnknownNode`] 边的端点不在 `nodes` 里;
/// - [`PdcError::MasterNotInGraph`] `master` 不在 `nodes` 里。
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

    // 入边表按"目的节点"分组, 并用 BTreeMap 保证组内顺序确定。同时算入度。
    let mut incoming: BTreeMap<K, Vec<K>> =
        node_set.iter().map(|&node| (node, Vec::new())).collect();
    let mut indegree: BTreeMap<K, usize> = node_set.iter().map(|&node| (node, 0)).collect();
    for &(source, destination) in &graph.edges {
        incoming
            .get_mut(&destination)
            .expect("端点已校验：本函数上方 :173-181 的 `node_set.contains` 循环已确认每条边的两个端点都在集合里")
            .push(source);
        *indegree.get_mut(&destination).expect("端点已校验：本函数上方 :173-181 的 `node_set.contains` 循环已确认每条边的两个端点都在集合里") += 1;
    }

    // Kahn 拓扑排序。就绪集合用 BTreeSet: 每一步取**最小键**, 因此拓扑序唯一。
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

        for &(source, destination) in &graph.edges {
            if source != node {
                continue;
            }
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
        // 目的节点的 `arrival` 是它全部入边 `output_latency` 的最大值, 因此对**每一条**
        // 入边都有 `arrival[destination] >= output_latency[source]`。取 `arrival` 而不是
        // Master 的 `longest_path`: 后者会把目的节点下游堆起来的自身延迟补偿第二次,
        // 让同一份信号在 Master 上分成两波（见模块文档的第 2 条）。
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
///
/// 规范表在 48 kHz 下给出: 64 帧 = **1.33 ms**, 128 帧 = 2.67 ms。本函数是那张表
/// 的可执行形式, 判据见本模块测试 `latency_budget_table_matches_the_spec`。
#[must_use]
pub fn frames_to_millis(frames: u32, sample_rate: u32) -> f64 {
    f64::from(frames) * 1000.0 / f64::from(sample_rate)
}

/// 交错多声道的环形延迟线 (PDC Delay Line)。
///
/// 延迟量以**帧**计 (一帧 = 每声道一个采样点), 与 `latency_samples` 的口径一致:
/// 规范里的"延迟采样点"在监听回路预算表里是按帧算的 (64 帧 = 1.33 ms @48 kHz)。
///
/// 语义: 输出比输入**晚** `delay_frames` 帧。因此前 `delay_frames` 帧输出静音 ——
/// 这正是延迟线应有的行为, 不是 bug。
#[derive(Clone, Debug)]
pub struct DelayLine {
    buffer: Vec<f32>,
    channels: usize,
    frame_cursor: usize,
    delay_frames: usize,
}

impl DelayLine {
    /// 构造一条 `delay_frames` 帧、`channels` 声道的延迟线。
    ///
    /// `channels == 0` 时退化为"丢弃一切"的空线 (不会 panic), 但调用方应在此之前
    /// 拒绝 0 声道。
    #[must_use]
    pub fn new(delay_frames: usize, channels: usize) -> Self {
        Self {
            buffer: vec![0.0; delay_frames.saturating_mul(channels)],
            channels,
            frame_cursor: 0,
            delay_frames,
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
    ///
    /// # 为什么需要显式复位
    ///
    /// 环形缓冲与帧游标是**跨调用存活**的可变状态 (这是延迟线的定义)。同一个实例
    /// 处理第二段信号时若不先复位, 输出的前 `delay_frames` 帧读到的是**上一段信号
    /// 留在环里的尾部样本** —— 旧数据被重放, 同一份输入两次执行得到不同的母带。
    /// 判据见本模块的 `reset_returns_the_line_to_its_fresh_state`。
    ///
    /// 旁路 (零延迟) 线不持有可读的采样数据, 但清零仍是"定义明确的值"里最省事的一个,
    /// 且它让 `reset` 对**任何**延迟值都是同一条式子。
    ///
    /// 零分配、逐位确定: 只写自己已经拥有的缓冲。
    pub fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.frame_cursor = 0;
    }

    /// 交错块的延迟处理: 读写 `input` 指向的交错块, 把延迟后的样本写进 `out`。
    ///
    /// **只处理两条切片共有的那一段**, 即 `common = input.len().min(out.len())`:
    /// 长度不等时按最短者处理, 不越界、不分配、不 panic。
    /// `out[common..]` **不被本函数写入** —— 那是调用方的字节。
    ///
    /// 整帧 (每帧 `channels` 个样本) 走延迟线; 不足一整帧的尾巴**逐位透传**。
    /// 零延迟时是整段 `common` 的**逐位拷贝** —— 旁路路径不得引入任何浮点运算,
    /// 否则确定性契约会在"有/无 PDC"之间出现 LSB 差异。
    /// `channels == 0` 退化为"丢弃一切": 一个字节都不写。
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
        for frame in 0..frames {
            let in_base = frame * channels;
            let out_base = in_base;
            let slot = self.frame_cursor * channels;
            // 先读出 slot 里的旧样本 (恰好是 delay_frames 帧之前写进去的),
            out[out_base..out_base + channels].copy_from_slice(&self.buffer[slot..slot + channels]);
            // 再把新样本写回同一个 slot。
            self.buffer[slot..slot + channels].copy_from_slice(&input[in_base..in_base + channels]);
            self.frame_cursor += 1;
            if self.frame_cursor == capacity_frames {
                self.frame_cursor = 0;
            }
        }
        // 尾部 (不足一整帧的部分) 原样透传, 避免调用方读到未初始化的旧数据。
        // 上界是 `common` 而不是 `input.len()`: 两条切片长度不等时只写共有段。
        let tail = frames * channels;
        out[tail..common].copy_from_slice(&input[tail..common]);
    }
}
