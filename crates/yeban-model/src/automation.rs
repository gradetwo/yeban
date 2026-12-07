//! 自动化泳道求值、目标对账与取值域 [MODEL-AST-002, ARCH-DET-001]。
//!
//! ## 这是自动化求值的**唯一入口**
//!
//! 下游三条线（离线/实时渲染、音频引擎的音符调度与参数平滑、界面曲线绘制）
//! **不得**各自再写一份插值：
//!
//! - [`YebanProjectV1::automation_value_at`] —— 给目标 + tick，拿"此刻该用哪个值"；
//! - [`AutomationLane::value_at`] —— 已经拿到泳道时的纯计算版本（无 `Result`）；
//! - [`AutomationTarget::static_value`] —— 该泳道没有任何自动化值时的**静态值**
//!   （下游若自己读 `track.volume_db` / 设备参数，就又造出第二份事实源）；
//! - [`AutomationTarget::validate_against`] —— 目标在文档里是否真的存在。
//!
//! ⭐ 遮蔽：[`YebanProjectV1::automation_value_at`] 返回 `Some(value)` 时，该值就是该 tick
//! 用的值，静态值被**遮蔽**（不叠加、不平均）；返回 `None` 时调用方退回静态值。Macro 泳道
//! 不在这条遮蔽里：它是目标当前值之上的偏移（`目标当前值 + depth × macro_value`，
//! 见渲染层级联）。
//!
//! ## 求值口径（确定性）
//!
//! 采样点集合是 `BTreeMap<EntityId, AutomationPoint>`（键是点身份，不是 tick），
//! 因此求值前先按 `(tick, point_id)` 排序 —— 于是**同一 tick 上的多个点有一个确定的
//! 胜者**（`point_id` 字典序最大者），求值与"曲线端点"不会因 `BTreeMap` 的键序而不同。
//!
//! 设 `T` 为查询 tick，排序后的点为 `p₀…pₙ₋₁`，`a` 为 `tick <= T` 的**最后**一个点
//! （按 `(tick,id)` 序，即该 tick 的胜者），`b` 为 `tick > T` 的**第一个 tick** 上的
//! **胜者**（该 tick 上 `point_id` 最大者）：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | 泳道没有采样点 | `None`（"无自动化值"，下游应退回静态值） |
//! | `T` 在首点之前 | 首点的值（**保持**，不外推；"首点"按 `(tick,id)` 序） |
//! | `T` 在末 tick 之后（含等于末 tick） | 末 tick 胜者的值（**保持**，不外推） |
//! | 只有一个点 | 该点的值（处处保持） |
//! | `T` 恰好落在某个点上 | 该 tick 胜者的值**逐位精确**（`t=0` ⇒ `u=0`） |
//! | `a.tick < T < b.tick` | `a.value + (b.value − a.value)·u`，`u = a.curve.ease(t)`，`t = (T−a.tick)/(b.tick−a.tick)` |
//!
//! ⚠ `b` 必须是**下一 tick 的胜者**，不能取排序序列里下一 tick 的第一个点：否则区间
//! 会朝着被同 tick 胜者遮蔽的败者收敛，`T` 到达该 tick 的瞬间又跳到胜者，曲线出现
//! 一段没有任何理由的断崖。判据 `automation_point_boundaries` 的重复点删除用例钉住
//! "区间终点换人后两侧同步改写"。
//!
//! 曲线形状的口径在 [`crate::CurveType::ease`]（只有 `+` `-` `*`，无超越函数 ⇒
//! 跨架构逐位可复现，ADR-0001 D32 的"IEEE 精确类零容差"）。
//!
//! ## 阶梯还是曲线？—— 规范措辞优先的裁决
//!
//! 规范把 `AutomationPoint::curve` 定义为"**到下一个点**的曲线形状"，也就是说
//! 采样点之间是**分段插值（曲线段）**，不是阶梯。本线因此**不新增**
//! `CurveType` 变体（规范列出的四个就是全集；`CurveType` 还被 `MidiNote.slide`
//! 复用，加变体会同时改动滑音语义）。"阶梯"只出现在边界：区间之外与单点情形为**保持**。

use crate::error::ModelError;
use crate::ids::EntityId;
use crate::project::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationUnit, AutomationValueDomain,
    YebanProjectV1,
};

/// 推子类目标（音轨音量、发送增益）的固有取值域下界 (dB)。
pub const NOMINAL_GAIN_MIN_DB: f32 = -60.0;

/// 推子类目标（音轨音量、发送增益）的固有取值域上界 (dB)。
pub const NOMINAL_GAIN_MAX_DB: f32 = 12.0;

impl AutomationTarget {
    /// 本目标所属的音轨身份（五个变体都有音轨）。
    ///
    /// 自动化泳道永远挂在音轨上（`: TrackV3::automation_lanes`），
    /// 因此这是"泳道在文档里的位置"的唯一推导口径。
    #[must_use]
    pub const fn track_id(&self) -> EntityId {
        match self {
            Self::TrackVolume { track_id }
            | Self::TrackPan { track_id }
            | Self::SendGain { track_id, .. }
            | Self::DeviceParam { track_id, .. }
            | Self::Macro { track_id, .. }
            | Self::MidiCc { track_id, .. } => *track_id,
        }
    }

    /// 本目标的固有**单位**（总可判定）。
    #[must_use]
    pub const fn nominal_unit(&self) -> AutomationUnit {
        match self {
            Self::TrackVolume { .. } | Self::SendGain { .. } => AutomationUnit::Decibels,
            Self::TrackPan { .. } => AutomationUnit::Bipolar,
            Self::Macro { .. } => AutomationUnit::Normalized,
            Self::DeviceParam { .. } | Self::MidiCc { .. } => AutomationUnit::Native,
        }
    }

    /// 本目标的固有**取值域**。
    ///
    /// 设备参数是唯一的例外：模型里没有任何地方声明过参数的合法区间
    /// （`ParameterValue` 只有一个自由文本 `unit`），所以这里诚实地返回 `None`
    /// （"取域不可知"）而不是编一个 `0..=1`。界面此时应当用曲线自身的最值自适应，
    /// 或由泳道的显式 `domain` 覆盖。
    #[must_use]
    pub fn nominal_domain(&self) -> Option<AutomationValueDomain> {
        let domain = match self {
            Self::TrackVolume { .. } | Self::SendGain { .. } => {
                AutomationValueDomain::pinned(NOMINAL_GAIN_MIN_DB, NOMINAL_GAIN_MAX_DB)
            }
            Self::TrackPan { .. } => AutomationValueDomain::pinned(-1.0, 1.0),
            Self::Macro { .. } => AutomationValueDomain::pinned(0.0, 1.0),
            Self::MidiCc { .. } => AutomationValueDomain::pinned(0.0, 127.0),
            Self::DeviceParam { .. } => return None,
        };
        Some(domain)
    }

    /// 与文档**对账**：目标指向的音轨/设备插槽/参数下标/宏下标/路由边是否真的存在。
    ///
    /// 这是"目标不存在时给出明确错误"的唯一判据入口：错误是**具体**的
    /// （哪个音轨 / 哪个插槽 / 哪条边），而不是笼统的"找不到东西"。
    ///
    /// # Errors
    ///
    /// - 音轨不存在 → [`ModelError::TrackNotFound`]；
    /// - `SendGain` 的路由边不存在 → [`ModelError::RoutingEdgeNotFound`]；
    /// - `DeviceParam` 的设备插槽/参数下标越界 → [`ModelError::DeviceSlotOutOfRange`] /
    ///   [`ModelError::ParamIndexOutOfRange`]；
    /// - `Macro` 的宏下标越界 → [`ModelError::MacroIndexOutOfRange`]。
    pub fn validate_against(&self, doc: &YebanProjectV1) -> Result<(), ModelError> {
        let track = doc.track(&self.track_id())?;
        match self {
            Self::TrackVolume { .. } | Self::TrackPan { .. } => Ok(()),
            // `MidiCc` 的取值是控制器原始 7 位值：`u8` 允许 128..=255，而 SFZ 的
            // `*_onccN` / `loccN` 域只到 127 ⇒ 越界值在这里拒掉，⛔ 不让它一路
            // 走到渲染层再"静默不生效"。
            Self::MidiCc {
                controller,
                channel,
                ..
            } => {
                if *controller <= 127 && channel.is_none_or(|channel| channel <= 15) {
                    Ok(())
                } else {
                    Err(ModelError::AutomationTargetNotApplicable {
                        detail: "MIDI CC controller must be within 0..=127 and channel 0..=15",
                    })
                }
            }
            Self::SendGain { edge_id, .. } => {
                if doc.routing_graph.edges.contains_key(edge_id) {
                    Ok(())
                } else {
                    Err(ModelError::RoutingEdgeNotFound { id: *edge_id })
                }
            }
            Self::DeviceParam {
                slot_index,
                param_index,
                ..
            } => {
                let device =
                    track
                        .devices
                        .get(*slot_index)
                        .ok_or(ModelError::DeviceSlotOutOfRange {
                            index: *slot_index,
                            len: track.devices.len(),
                        })?;
                if *param_index >= device.params.len() {
                    return Err(ModelError::ParamIndexOutOfRange {
                        index: *param_index,
                        len: device.params.len(),
                    });
                }
                Ok(())
            }
            Self::Macro { macro_index, .. } => {
                if *macro_index >= track.macros.len() {
                    return Err(ModelError::MacroIndexOutOfRange {
                        index: *macro_index,
                        len: track.macros.len(),
                    });
                }
                Ok(())
            }
        }
    }

    /// 该目标的**静态值**（"此刻没有自动化"时应使用的值）。
    ///
    /// 为什么要它：`SetAutomationPoint` 之前的下游若各自去读
    /// `track.volume_db` / `device.params[i].value`，就又造出第二份"目标 → 值"的映射。
    /// 这里刻意**不**复用 `SetParam` 的读法：`SendGain` 的取值是
    /// `Option<f32>`（`None` = 单位增益 = `0.0 dB`），而 `SetParam` 必须**拒绝**
    /// 发送增益以保住那个 `Option` 语义。
    ///
    /// # Errors
    ///
    /// - 音轨不存在 → [`ModelError::TrackNotFound`]；
    /// - `SendGain` 的路由边不存在 → [`ModelError::RoutingEdgeNotFound`]；
    /// - `DeviceParam` / `Macro` 下标越界 → 对应的下标错误。
    pub fn static_value(&self, doc: &YebanProjectV1) -> Result<f32, ModelError> {
        match self {
            Self::SendGain { edge_id, .. } => {
                let edge = doc
                    .routing_graph
                    .edges
                    .get(edge_id)
                    .ok_or(ModelError::RoutingEdgeNotFound { id: *edge_id })?;
                // `None` = 单位增益（0 dB）。这不是"猜"：`SetRoutingGain` 明确规定
                // `None` 表示单位增益，`Some(0.0)` 与它必须可区分。
                Ok(edge.gain_db.unwrap_or(0.0))
            }
            // `MidiCc` 没有文档里的静态参数（`read_param` 因此拒绝它），但读模式
            // 需要一个确定的缺省读数：控制器原始值的缺省就是 0（与渲染侧
            // `CcProbe` 对无泳道控制器的 0 读数同一口径）。
            Self::MidiCc { .. } => Ok(0.0),
            other => crate::ops::read_param(doc, *other),
        }
    }
}

impl AutomationLane {
    /// 采样点按 `(tick, point_id)` 升序的确定序列。
    ///
    /// 引擎/界面若要批量求值，应当**缓存这一次排序的结果**并自己二分；
    /// [`AutomationLane::value_at`] 自身已是 O(n) 零分配的单遍扫描
    /// （与本函数的排序+二分逐位等价），单点查询无需再走"排序再二分"。
    #[must_use]
    pub fn points_in_tick_order(&self) -> Vec<AutomationPoint> {
        let mut ordered: Vec<AutomationPoint> = self.points.values().copied().collect();
        ordered.sort_by_key(|point| (point.tick, point.id));
        ordered
    }

    /// `tick` 处的自动化值；`None` 表示"本泳道没有值"（空泳道）。
    ///
    /// 口径（边界行为）见模块文档；纯函数、无分配之外的副作用、**确定性**：
    /// 同一泳道同一 tick 两次求值逐位相同。
    ///
    /// 实现上是**单遍线性扫描**（O(n)、零分配）：一次遍历同时确定
    /// `(tick, point_id)` 全序下的首点、末点、`tick <= T` 的最大点 (low)
    /// 与 `tick > T` 的最小点 (high)。选择键与 [`Self::points_in_tick_order`]
    /// 的排序键完全一致（`(tick, id)` 全序、键唯一），因此与排序+二分版本
    /// 逐位等价；热路径上不再需要"缓存排序结果再二分"。
    #[must_use]
    pub fn value_at(&self, tick: u64) -> Option<f32> {
        // 首点（`(tick,id)` 序第一个，保留既有"首点之前保持"口径）、
        // `tick <= T` 的胜者、下一 tick 的胜者。低端点与高端点必须按胜者取：
        // 同 tick 的败者只在排序里占一个位置，不能成为插值端点（否则曲线会断崖）。
        let mut first: Option<AutomationPoint> = None;
        let mut low: Option<AutomationPoint> = None;
        let mut high: Option<AutomationPoint> = None;
        for &point in self.points.values() {
            let key = (point.tick, point.id);
            if first.is_none_or(|f| key < (f.tick, f.id)) {
                first = Some(point);
            }
            if point.tick <= tick && low.is_none_or(|l| key > (l.tick, l.id)) {
                low = Some(point);
            }
            if point.tick > tick
                && high.is_none_or(|h| {
                    point.tick < h.tick || (point.tick == h.tick && key > (h.tick, h.id))
                })
            {
                high = Some(point);
            }
        }
        let first = first?;
        // 首点之前：保持首点的值（不外推，既有口径）。
        if tick < first.tick {
            return Some(first.value);
        }
        // 能到首点或之后 ⇒ `low` 必然存在。
        let low = low.expect("tick >= first.tick 时 low 必存在");
        // 没有下一 tick（含 `T == u64::MAX`）：保持末 tick 胜者的值（不外推）。
        let Some(high) = high else {
            return Some(low.value);
        };
        Some(interpolate(&low, &high, tick))
    }

    /// 批量求值：`ticks` 中每个 tick 的结果，语义与逐点调用 [`Self::value_at`]
    /// **逐位相同**（同一 `(tick, id)` 全序、同一条 [`interpolate`]）。
    ///
    /// # 为什么批量入口是必须的（T-FIX-51）
    ///
    /// [`Self::value_at`] 是**单次查询** O(P) 的单遍扫描。只要调用方对同一泳道问
    /// N 个 tick（例如界面在每两个采样点之间再细采样 64 段来画缓动曲线），总代价就是
    /// **N × O(P)** —— P 个点的泳道因此变成 P² 量级（T-TRIAL-DB4-1 的复现）。
    /// 这里把"排序"提到批量入口只做一次（O(P log P)），每个 tick 走一次二分
    /// （O(log P)）⇒ O((P + N) log P)，且**不改变任何一个返回值**。
    #[must_use]
    pub fn values_at(&self, ticks: &[u64]) -> Vec<Option<f32>> {
        self.values_at_counting(ticks).0
    }

    /// 同 [`Self::values_at`]，并返回**实际比较过的采样点数** —— 复杂度的可观测读数，
    /// 供判据钉住"不再按 P 逐点重扫"（计数型断言，不用墙钟计时）。
    #[doc(hidden)]
    #[must_use]
    pub fn values_at_counting(&self, ticks: &[u64]) -> (Vec<Option<f32>>, usize) {
        if self.points.is_empty() {
            return (vec![None; ticks.len()], 0);
        }
        let ordered = self.points_in_tick_order();
        let mut touched = 0_usize;
        let values = ticks
            .iter()
            .map(|&tick| {
                let (value, comparisons) = value_at_ordered(&ordered, tick);
                touched += comparisons;
                value
            })
            .collect();
        (values, touched)
    }

    /// 本泳道的**单位**（由目标派生，恒可判定）。
    #[must_use]
    pub const fn unit(&self) -> AutomationUnit {
        self.target.nominal_unit()
    }

    /// 本泳道的**有效取值域**：泳道显式声明的覆盖优先，否则取目标的固有值域。
    #[must_use]
    pub fn effective_domain(&self) -> Option<AutomationValueDomain> {
        self.domain.or_else(|| self.target.nominal_domain())
    }
}

/// 在 `low`/`high` 之间按 `low.curve` 插值；调用者保证 `low.tick < high.tick`。
///
/// ## 端点极值下的有限性（类别 4）
///
/// 两个端点的值都只要求**有限**，因此它们的**差**可以溢出到 `±inf`
/// （实测：两端点为 `-f32::MAX` 与 `f32::MAX` 时差值为 `+inf`）。既有的
/// `low.value + delta * eased` 在这种输入上会吐出非有限值：
///
/// - `eased == 0` ⇒ `inf * 0.0 == NaN`（于是"`T` 恰在点上"的逐位精确承诺被击穿）；
/// - `eased > 0` ⇒ `low.value + inf == inf`。
///
/// 于是这里分三段，且**只在端点命中与差值溢出时**与旧公式不同：
///
/// 1. `offset == 0`（`T` 恰在 `low` 上）⇒ 直接返回 `low.value`。这既是模块文档
///    承诺的"逐位精确"，也顺带保住 `low.value == -0.0` 的符号
///    （`-0.0 + 0.0 == +0.0` 会把它丢掉）；
/// 2. 差值有限 ⇒ **原公式**，逐位不变（既有判据的期望值因此一个都不动）；
/// 3. 差值溢出 ⇒ 数学等价的凸组合 `low·(1−u) + high·u`。差值溢出蕴含
///    `low < 0 < high`，两项异号，因此和必然有限（不会二次溢出）。
///
fn interpolate(low: &AutomationPoint, high: &AutomationPoint, tick: u64) -> f32 {
    debug_assert!(high.tick > low.tick, "插值区间必须非空");
    let span = high.tick - low.tick;
    let offset = tick - low.tick;
    if offset == 0 {
        return low.value;
    }
    let t = offset as f32 / span as f32;
    let eased = low.curve.ease(t);
    let delta = high.value - low.value;
    if delta.is_finite() {
        low.value + delta * eased
    } else {
        low.value * (1.0 - eased) + high.value * eased
    }
}

/// 已排序序列上的单点求值：与 [`AutomationLane::value_at`] **同一口径**
/// （首点之前保持首点的值、末 tick 之后保持末 tick 胜者的值；`tick` 恰好落在点上时
/// 逐位返回该 tick 胜者的值；插值终点取下一 tick 的胜者，⛔ 不取排序序列里的
/// 第一个同 tick 点），但用**二分**定位 `tick > T` 的第一个位置，再在下一 tick
/// 内前进到胜者。
///
/// 返回 `(值, 比较次数)`；比较次数是判据用的复杂度读数，不参与求值。
fn value_at_ordered(ordered: &[AutomationPoint], tick: u64) -> (Option<f32>, usize) {
    debug_assert!(!ordered.is_empty(), "空序列没有可求的值");
    let mut low = 0_usize;
    let mut high = ordered.len();
    let mut comparisons = 0_usize;
    // 第一个 `tick > T` 的位置。
    while low < high {
        let mid = low + (high - low) / 2;
        comparisons += 1;
        if ordered[mid].tick <= tick {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    if low == 0 {
        // 首点之前：保持首点的值（既有口径，按 `(tick,id)` 序的第一个点）。
        return (Some(ordered[0].value), comparisons);
    }
    if low == ordered.len() {
        // 末 tick 之后（含等于末 tick）：保持末 tick 胜者的值。
        return (Some(ordered[ordered.len() - 1].value), comparisons);
    }
    // `low` 是下一 tick 的第一个点；该 tick 的胜者是最后一个同 tick 点。
    let next_tick = ordered[low].tick;
    let mut winner = low;
    while winner + 1 < ordered.len() && ordered[winner + 1].tick == next_tick {
        comparisons += 1;
        winner += 1;
    }
    (
        Some(interpolate(&ordered[low - 1], &ordered[winner], tick)),
        comparisons,
    )
}

/// 预编译的自动化泳道：构造时做一次排序与同 tick 胜者归约，
/// 顺序走带求值 O(1) 均摊（回退 / 随机跳转自动走 O(log P) 二分），
/// 且与 [`AutomationLane::value_at`] 在全部 tick 上**逐位一致**。
#[derive(Clone, Debug, Default)]
pub struct CompiledAutomationLane {
    first_tick: u64,
    first_value: f32,
    /// 按 `tick` 严格递增，每个 tick 只保留 `(tick, id)` 最大的胜者。
    winners: Vec<AutomationPoint>,
    /// 单调游标：指向最近命中的下端点索引。
    cursor: usize,
}

impl CompiledAutomationLane {
    /// 从一条泳道预编译求值表。
    ///
    /// 关闭（`read_enabled == false`）或空泳道返回空表（求值恒为 `None`）。
    #[must_use]
    pub fn from_lane(lane: &AutomationLane) -> Self {
        if !lane.read_enabled || lane.points.is_empty() {
            return Self::default();
        }
        let ordered = lane.points_in_tick_order();
        let first_tick = ordered[0].tick;
        let first_value = ordered[0].value;
        let mut winners: Vec<AutomationPoint> = Vec::with_capacity(ordered.len());
        for point in ordered {
            if let Some(last) = winners.last_mut()
                && last.tick == point.tick
            {
                // `ordered` 按 `(tick, id)` 升序，后到的同 tick 点 `id` 更大，是胜者。
                *last = point;
            } else {
                winners.push(point);
            }
        }
        Self {
            first_tick,
            first_value,
            winners,
            cursor: 0,
        }
    }

    /// 目标对账通过且泳道可求值时预编译，否则返回空表。
    #[must_use]
    pub fn from_project(project: &YebanProjectV1, target: &AutomationTarget) -> Self {
        if target.validate_against(project).is_err() {
            return Self::default();
        }
        match project.automation_lane(target) {
            Some(lane) => Self::from_lane(lane),
            None => Self::default(),
        }
    }

    /// 重置单调游标（同一个 `RenderPlan` 重复执行时调用）。
    pub fn reset(&mut self) {
        self.cursor = 0;
    }

    /// 是否有可求值点。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.winners.is_empty()
    }

    /// 单调游标求值：顺序推进 O(1) 均摊，乱序 / 回退自动退化为 O(log P) 二分。
    ///
    /// 返回值与 [`AutomationLane::value_at`] 在所有 `tick` 上**逐位相同**。
    #[must_use]
    pub fn value_at(&mut self, tick: u64) -> Option<f32> {
        let len = self.winners.len();
        if len == 0 {
            return None;
        }
        if tick < self.first_tick {
            return Some(self.first_value);
        }
        let c = self.cursor;
        if self.winners[c].tick <= tick {
            if c + 1 == len {
                return Some(self.winners[c].value);
            }
            if tick < self.winners[c + 1].tick {
                return Some(interpolate(&self.winners[c], &self.winners[c + 1], tick));
            }
            // 顺序推进常见情形：刚好进入下一段。
            let next = c + 1;
            if next + 1 == len {
                self.cursor = next;
                return Some(self.winners[next].value);
            }
            if tick < self.winners[next + 1].tick {
                self.cursor = next;
                return Some(interpolate(
                    &self.winners[next],
                    &self.winners[next + 1],
                    tick,
                ));
            }
        }
        // 大步跳转或回退：O(log P) 二分定位第一个 `tick > T`。
        let idx = self.winners.partition_point(|p| p.tick <= tick);
        let low = idx - 1;
        self.cursor = low;
        if idx == len {
            Some(self.winners[low].value)
        } else {
            Some(interpolate(&self.winners[low], &self.winners[idx], tick))
        }
    }

    /// 无状态二分求值（O(log P)，与 [`Self::value_at`] 逐位相同）。
    #[must_use]
    pub fn value_at_binary(&self, tick: u64) -> Option<f32> {
        let len = self.winners.len();
        if len == 0 {
            return None;
        }
        if tick < self.first_tick {
            return Some(self.first_value);
        }
        let idx = self.winners.partition_point(|p| p.tick <= tick);
        let low = idx - 1;
        if idx == len {
            Some(self.winners[low].value)
        } else {
            Some(interpolate(&self.winners[low], &self.winners[idx], tick))
        }
    }
}

impl YebanProjectV1 {
    /// 取出目标对应的自动化泳道；音轨不存在或该目标没有泳道都返回 `None`。
    #[must_use]
    pub fn automation_lane(&self, target: &AutomationTarget) -> Option<&AutomationLane> {
        self.tracks
            .get(&target.track_id())
            .and_then(|track| track.automation_lanes.get(target))
    }

    /// **下游唯一求值入口**：目标在 `tick` 处的自动化值。
    ///
    /// 返回值的三种语义：
    /// - `Err(_)`：目标本身在文档里不存在（[`AutomationTarget::validate_against`]）；
    /// - `Ok(None)`：目标存在，但**没有**可用的自动化值（无泳道 / 空泳道 /
    ///   泳道 `read_enabled == false`）⇒ 调用方应退回
    ///   [`AutomationTarget::static_value`]；
    /// - `Ok(Some(value))`：该 tick 处的自动化值；静态值被**遮蔽**（不叠加、不平均）。
    ///
    /// # Errors
    ///
    /// 目标对账失败时返回具体错误（见 [`AutomationTarget::validate_against`]）。
    pub fn automation_value_at(
        &self,
        target: &AutomationTarget,
        tick: u64,
    ) -> Result<Option<f32>, ModelError> {
        target.validate_against(self)?;
        let Some(lane) = self.automation_lane(target) else {
            return Ok(None);
        };
        if !lane.read_enabled {
            return Ok(None);
        }
        Ok(lane.value_at(tick))
    }

    /// **下游唯一批量求值入口**：同一目标在一批 tick 上的自动化值。
    ///
    /// 语义与逐点调用 [`Self::automation_value_at`] **逐个逐位相同**（含 `Err` / `None`
    /// 的三种情形），但排序只做一次、每点二分 —— 见 [`AutomationLane::values_at`]。
    ///
    /// # Errors
    ///
    /// 目标对账失败时返回具体错误（与 [`Self::automation_value_at`] 同一判据）。
    pub fn automation_values_at(
        &self,
        target: &AutomationTarget,
        ticks: &[u64],
    ) -> Result<Vec<Option<f32>>, ModelError> {
        target.validate_against(self)?;
        let Some(lane) = self.automation_lane(target) else {
            return Ok(vec![None; ticks.len()]);
        };
        if !lane.read_enabled {
            return Ok(vec![None; ticks.len()]);
        }
        Ok(lane.values_at(ticks))
    }
}
