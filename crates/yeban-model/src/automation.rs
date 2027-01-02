//! 自动化泳道求值、目标对账与取值域 [MODEL-AST-002, ARCH-DET-001]。

use crate::error::ModelError;
use crate::ids::EntityId;
use crate::project::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationUnit, AutomationValueDomain,
    YebanProjectV1,
};

/// 推子类目标（音轨音量、发送增益）的固有取值域下界 (dB)。
pub const NOMINAL_GAIN_MIN_DB: f32 = -60.0;

/// 推子类目标（音轨音量、发送增益）的固有取值域上界 (dB)。
pub const NOMINAL_GAIN_MAX_DB: f32 = 24.0;

impl AutomationTarget {
    /// 本目标所属的音轨身份（六个变体都有音轨）。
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

    /// 目标**自身**的取值上界（不依赖文档）：MidiCc 的控制器号 `0..=127`、
    /// 通道 `0..=15`（`None` = 旧文档缺省）。泳道校验与文档对账共用这一份，
    /// 越界泳道在落盘面（文档校验 / `SetAutomationLane`）即被拒绝。
    pub fn validate_intrinsic(&self) -> Result<(), ModelError> {
        match self {
            Self::MidiCc {
                controller,
                channel,
                ..
            } if *controller > 127 || !channel.is_none_or(|channel| channel <= 15) => {
                Err(ModelError::AutomationTargetNotApplicable {
                    detail: "MIDI CC controller must be within 0..=127 and channel 0..=15",
                })
            }
            _ => Ok(()),
        }
    }

    /// 与文档**对账**：目标指向的音轨/设备插槽/参数下标/宏下标/路由边是否真的存在。
    pub fn validate_against(&self, doc: &YebanProjectV1) -> Result<(), ModelError> {
        let track = doc.track(&self.track_id())?;
        match self {
            Self::TrackVolume { .. } | Self::TrackPan { .. } => Ok(()),
            Self::MidiCc { .. } => self.validate_intrinsic(),
            Self::SendGain { edge_id, track_id } => {
                let edge = doc
                    .routing_graph
                    .edges
                    .get(edge_id)
                    .ok_or(ModelError::RoutingEdgeNotFound { id: *edge_id })?;
                if edge.source_node != *track_id {
                    return Err(ModelError::AutomationTargetNotApplicable {
                        detail: "SendGain lane trackId must equal the routing edge source_node",
                    });
                }
                Ok(())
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
                        .ok_or(ModelError::device_slot_out_of_range(
                            *slot_index,
                            track.devices.len(),
                        ))?;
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
    pub fn static_value(&self, doc: &YebanProjectV1) -> Result<f32, ModelError> {
        match self {
            Self::SendGain { edge_id, .. } => {
                let edge = doc
                    .routing_graph
                    .edges
                    .get(edge_id)
                    .ok_or(ModelError::RoutingEdgeNotFound { id: *edge_id })?;
                Ok(edge.gain_db.unwrap_or(0.0))
            }
            Self::MidiCc { .. } => Ok(0.0),
            other => crate::ops::read_param(doc, *other),
        }
    }
}

impl AutomationLane {
    /// 采样点按 `(tick, point_id)` 升序的确定序列。
    #[must_use]
    pub fn points_in_tick_order(&self) -> Vec<AutomationPoint> {
        let mut ordered: Vec<AutomationPoint> = self.points.values().copied().collect();
        ordered.sort_by_key(|point| (point.tick, point.id));
        ordered
    }

    /// `tick` 处的自动化值；`None` 表示"本泳道没有值"（空泳道）。
    #[must_use]
    pub fn value_at(&self, tick: u64) -> Option<f32> {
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
        if tick < first.tick {
            return Some(high.expect("首 tick 前必有后继点").value);
        }
        let low = low.expect("tick >= first.tick 时 low 必存在");
        let high = some_or_return!(high, Some(low.value));
        Some(interpolate(&low, &high, tick))
    }

    /// 批量求值：`ticks` 中每个 tick 的结果，语义与逐点调用 [`Self::value_at`]
    #[must_use]
    pub fn values_at(&self, ticks: &[u64]) -> Vec<Option<f32>> {
        self.values_at_counting(ticks).0
    }

    /// 同 [`Self::values_at`]，并返回**实际比较过的采样点数** —— 复杂度的可观测读数，
    #[doc(hidden)]
    #[must_use]
    pub fn values_at_counting(&self, ticks: &[u64]) -> (Vec<Option<f32>>, usize) {
        if self.points.is_empty() {
            return (vec![None; ticks.len()], 0);
        }
        let ordered = self.points_in_tick_order();
        let is_sorted = ticks.windows(2).all(|w| w[0] <= w[1]);
        if is_sorted {
            let mut winners: Vec<AutomationPoint> = Vec::with_capacity(ordered.len());
            for point in ordered {
                if let Some(last) = winners.last_mut()
                    && last.tick == point.tick
                {
                    *last = point;
                } else {
                    winners.push(point);
                }
            }
            let first_val = winners[0].value;
            let first_tick = winners[0].tick;
            let last_idx = winners.len() - 1;
            let mut cursor = 0_usize;
            let mut touched = 0_usize;
            let mut values = Vec::with_capacity(ticks.len());
            for &tick in ticks {
                if tick < first_tick {
                    values.push(Some(first_val));
                    continue;
                }
                while cursor < last_idx && winners[cursor + 1].tick <= tick {
                    cursor += 1;
                    touched += 1;
                }
                touched += 1;
                if cursor == last_idx {
                    values.push(Some(winners[cursor].value));
                } else {
                    values.push(Some(interpolate(
                        &winners[cursor],
                        &winners[cursor + 1],
                        tick,
                    )));
                }
            }
            return (values, touched);
        }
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
        let nominal = self.target.nominal_domain();
        match (self.domain, nominal) {
            (Some(custom), Some(nominal)) => {
                // 自定义缩放域只能收窄，不得越过目标标称物理量程（否则自动化可把推子写到 +48 dB）。
                Some(AutomationValueDomain::pinned(
                    custom.min().clamp(nominal.min(), nominal.max()),
                    custom.max().clamp(nominal.min(), nominal.max()),
                ))
            }
            (Some(custom), None) => Some(custom),
            (None, nominal) => nominal,
        }
    }
}

/// 在 `low`/`high` 之间按 `low.curve` 插值；调用者保证 `low.tick < high.tick`。
fn interpolate(low: &AutomationPoint, high: &AutomationPoint, tick: u64) -> f32 {
    debug_assert!(high.tick > low.tick, "插值区间必须非空");
    let span = high.tick - low.tick;
    let offset = tick - low.tick;
    if offset == 0 {
        return low.value;
    }
    if low.value == high.value && low.value.is_finite() {
        return low.value + 0.0;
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

/// 首 tick 胜者下标：已按 `(tick, id)` 升序的序列中，首 tick 上 id 最大的点。
///
/// 首 tick 前的保持值与首 tick 当刻值同取此点（T-FIX-2020135）：模型求值
/// 与 GUI 投影共用这一定义，不各自扫描。
#[must_use]
pub fn first_tick_winner_index(ordered: &[AutomationPoint]) -> usize {
    let first_tick = ordered[0].tick;
    let mut winner = 0;
    while winner + 1 < ordered.len() && ordered[winner + 1].tick == first_tick {
        winner += 1;
    }
    winner
}

/// 已排序序列上的单点求值：与 [`AutomationLane::value_at`] **同一口径**
fn value_at_ordered(ordered: &[AutomationPoint], tick: u64) -> (Option<f32>, usize) {
    debug_assert!(!ordered.is_empty(), "空序列没有可求的值");
    let mut low = 0_usize;
    let mut high = ordered.len();
    let mut comparisons = 0_usize;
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
        let winner = first_tick_winner_index(ordered);
        comparisons += winner;
        return (Some(ordered[winner].value), comparisons);
    }
    if low == ordered.len() {
        return (Some(ordered[ordered.len() - 1].value), comparisons);
    }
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
    #[must_use]
    pub fn from_lane(lane: &AutomationLane) -> Self {
        if !lane.read_enabled || lane.points.is_empty() {
            return Self::default();
        }
        let ordered = lane.points_in_tick_order();
        let mut winners: Vec<AutomationPoint> = Vec::with_capacity(ordered.len());
        for point in ordered {
            if let Some(last) = winners.last_mut()
                && last.tick == point.tick
            {
                *last = point;
            } else {
                winners.push(point);
            }
        }
        let first_tick = winners[0].tick;
        let first_value = winners[0].value;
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
            Some(lane) => {
                // ISS-MXUJ3ZM4-4BEE55: never let a DeviceParam lane bound to a removed device
                // silently attach to a different device inserted at the same slot.
                if let (
                    AutomationTarget::DeviceParam {
                        track_id,
                        slot_index,
                        ..
                    },
                    Some(bound_id),
                ) = (target, lane.bound_device_id)
                {
                    let current_id = project
                        .tracks
                        .get(track_id)
                        .and_then(|t| t.devices.get(*slot_index))
                        .map(|d| d.id);
                    if current_id != Some(bound_id) {
                        return Self::default();
                    }
                }
                Self::from_lane(lane)
            }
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
    pub fn automation_value_at(
        &self,
        target: &AutomationTarget,
        tick: u64,
    ) -> Result<Option<f32>, ModelError> {
        target.validate_against(self)?;
        let lane = some_or_return!(self.automation_lane(target), Ok(None));
        if !lane.read_enabled {
            return Ok(None);
        }
        Ok(lane.value_at(tick))
    }

    /// **下游唯一批量求值入口**：同一目标在一批 tick 上的自动化值。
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

#[cfg(test)]
mod midi_cc_channel_tests {
    use super::*;
    use crate::project::AutomationWriteMode;
    use std::collections::BTreeMap;

    fn midi_cc_lane(controller: u8, channel: Option<u8>) -> AutomationLane {
        AutomationLane {
            target: AutomationTarget::MidiCc {
                track_id: EntityId::new(),
                controller,
                channel,
            },
            points: BTreeMap::new(),
            read_enabled: true,
            write_mode: AutomationWriteMode::Off,
            domain: None,
            bound_device_id: None,
        }
    }

    /// MidiCc 泳道 channel 越界（>15）必须在泳道校验层响亮拒绝，
    /// 使文档校验与 `SetAutomationLane` 入口都落不下盘；
    /// channel 15 与 None（旧文档缺省）仍接受。
    #[test]
    fn midi_cc_lane_channel_above_15_is_rejected_by_lane_validate() {
        assert!(midi_cc_lane(64, Some(16)).validate().is_err());
        assert!(midi_cc_lane(64, Some(200)).validate().is_err());
        assert!(midi_cc_lane(64, Some(15)).validate().is_ok());
        assert!(midi_cc_lane(64, None).validate().is_ok());
    }
}

#[cfg(test)]
mod first_tick_winner_tests {
    use super::CompiledAutomationLane;
    use crate::ids::EntityId;
    use crate::music::CurveType;
    use crate::project::{AutomationLane, AutomationPoint, AutomationTarget};

    fn lane_with_same_first_tick() -> AutomationLane {
        let track_id = "00000000000000000000000003"
            .parse::<EntityId>()
            .expect("track id");
        let mut lane = AutomationLane::implicit(AutomationTarget::TrackVolume { track_id });
        let min_id = "00000000000000000000000001"
            .parse::<EntityId>()
            .expect("min id");
        let max_id = "00000000000000000000000002"
            .parse::<EntityId>()
            .expect("max id");
        lane.points.insert(
            min_id,
            AutomationPoint {
                id: min_id,
                tick: 10,
                value: 0.1,
                curve: CurveType::Linear,
            },
        );
        lane.points.insert(
            max_id,
            AutomationPoint {
                id: max_id,
                tick: 10,
                value: 0.9,
                curve: CurveType::Linear,
            },
        );
        lane
    }

    #[test]
    fn value_before_first_tick_holds_first_tick_winner() {
        let lane = lane_with_same_first_tick();
        assert_eq!(lane.value_at(0), Some(0.9));
        assert_eq!(lane.values_at(&[0]), vec![Some(0.9)]);
        assert_eq!(lane.values_at(&[10, 0]), vec![Some(0.9), Some(0.9)]);
        let mut compiled = CompiledAutomationLane::from_lane(&lane);
        assert_eq!(compiled.value_at(0), Some(0.9));
        assert_eq!(compiled.value_at_binary(0), Some(0.9));
    }
    #[test]
    fn custom_domain_can_narrow_but_never_exceed_nominal_gain_range() {
        use crate::{AutomationValueDomain, NOMINAL_GAIN_MAX_DB, NOMINAL_GAIN_MIN_DB};
        let track_id = "00000000000000000000000003"
            .parse::<EntityId>()
            .expect("track id");
        let mut lane = AutomationLane::implicit(AutomationTarget::TrackVolume { track_id });
        lane.domain = Some(AutomationValueDomain::new(-120.0, 48.0).expect("custom domain"));
        let effective = lane.effective_domain().expect("effective domain");
        assert_eq!(effective.min(), NOMINAL_GAIN_MIN_DB);
        assert_eq!(effective.max(), NOMINAL_GAIN_MAX_DB);
        lane.domain = Some(AutomationValueDomain::new(-20.0, 6.0).expect("narrow domain"));
        let narrow = lane.effective_domain().expect("narrow effective domain");
        assert_eq!(narrow.min(), -20.0);
        assert_eq!(narrow.max(), 6.0);
    }
}
