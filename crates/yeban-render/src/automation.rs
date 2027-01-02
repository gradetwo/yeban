//! 离线导出里的**音量 / 发送增益 / 声相自动化**：目标求值 → 乘子或声相位置 → 5 ms

use std::collections::{BTreeMap, BTreeSet};

use yeban_dsp::channel_strip::ChannelStripParams;
use yeban_dsp::smoothing::ParamSmoother;
use yeban_engine::sfz_instrument::CcSeedTable;
use yeban_model::automation::CompiledAutomationLane;
use yeban_model::ids::macro_cascade_point_id;
use yeban_model::time_math::TempoMap;
use yeban_model::{
    AutomationLane, AutomationTarget, EntityId, ModRoute, ModSource, ModWaveform, PPQ, TrackV3,
    YebanProjectV1,
};

use crate::inserts::{
    DeviceParamFamily, DeviceParamField, ForcedInsertInstances, StripField,
    convolution_source_params, convolution_source_slot, delay_source_params, delay_source_slot,
    forced_identity_strip, resolve_device_param, reverb_source_params, reverb_source_slot,
    saturation_source_params, saturation_source_slot, strip_source_params, strip_source_slot,
};
use crate::render::{L1_BLOCK_SIZE, db_to_linear};

/// 自动化求值的块大小（帧）。与 [ARCH-DET-001] 的统一处理块一致。
pub const AUTOMATION_BLOCK_SIZE: usize = L1_BLOCK_SIZE;

/// 把母带帧号换成该帧起点的 tick（整数向下取整）。
#[must_use]
pub fn tick_at_frame(frame: u64, bpm: f64, sample_rate: u32) -> u64 {
    if !bpm.is_finite() || bpm <= 0.0 || sample_rate == 0 {
        return 0;
    }
    #[allow(clippy::cast_precision_loss)]
    let ticks = (frame as f64) * (PPQ as f64) * bpm / (f64::from(sample_rate) * 60.0);
    if !ticks.is_finite() || ticks <= 0.0 {
        return 0;
    }
    #[allow(clippy::cast_precision_loss)]
    if ticks >= u64::MAX as f64 {
        return u64::MAX;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let tick = ticks.floor() as u64;
    tick
}

/// 一条 `Macro` 泳道对**某个目标**的级联贡献（任务单 `#297`）。
#[derive(Clone, Debug)]
struct MacroLaneSource {
    /// 映射振幅，**目标单位**（[`yeban_model::MacroMapping::depth`]）。
    depth: f32,
    /// 预编译的宏位置曲线（`0.0..=1.0`；与 `AutomationLane::value_at` 逐位一致）。
    lane: CompiledAutomationLane,
    /// 宏曲线原始点数（读数用）。
    point_count: usize,
    /// 宏曲线是否处处为 `0.0`（构造期一次判定）。
    all_zero: bool,
}

/// 目标泳道上是否已有这条映射的**两个**确定性物化点。
fn mapping_is_materialised(
    target_lane: Option<&AutomationLane>,
    track_id: EntityId,
    macro_index: usize,
    mapping_index: usize,
) -> bool {
    target_lane.is_some_and(|lane| {
        [0_usize, 1].into_iter().all(|step| {
            lane.points.contains_key(&macro_cascade_point_id(
                track_id,
                macro_index,
                mapping_index,
                step,
            ))
        })
    })
}

/// 一个目标上的全部宏级联贡献（`#297`）。
#[derive(Clone, Debug, Default)]
pub struct MacroCascade {
    /// 每一路映射的振幅与宏曲线。
    sources: Vec<MacroLaneSource>,
}

/// 宏→宏级联的最大展开深度（防环上限，与 `yeban-engine` 快照期一致）。
const MAX_MACRO_CASCADE_DEPTH: usize = 8;

/// 沿宏映射图深度优先展开一条 `Macro` 泳道到所有非宏叶子目标（防环、支持最多 8 层 `Macro -> Macro` 级联）。
#[allow(clippy::too_many_arguments)]
fn expand_macro_lane_to_leaves(
    project: &YebanProjectV1,
    src_track_id: EntityId,
    src_macro_index: usize,
    acc_depth: f32,
    is_direct_hop: bool,
    lane: &AutomationLane,
    compiled: &mut Option<(CompiledAutomationLane, usize, bool)>,
    visited: &mut Vec<(EntityId, usize)>,
    depth_remaining: usize,
    by_target: &mut BTreeMap<AutomationTarget, MacroCascade>,
) {
    let Some(macro_track) = project.tracks.get(&src_track_id) else {
        return;
    };
    let Some(macro_parameter) = macro_track.macros.get(src_macro_index) else {
        return;
    };
    for (mapping_index, mapping) in macro_parameter.mappings.iter().enumerate() {
        if !mapping.depth.is_finite() || mapping.depth == 0.0 {
            continue;
        }
        let next_depth = acc_depth * mapping.depth;
        if !next_depth.is_finite() || next_depth == 0.0 {
            continue;
        }
        match mapping.target {
            AutomationTarget::Macro {
                track_id: dst_track,
                macro_index: dst_macro,
            } => {
                if depth_remaining == 0 || visited.contains(&(dst_track, dst_macro)) {
                    continue;
                }
                visited.push((dst_track, dst_macro));
                expand_macro_lane_to_leaves(
                    project,
                    dst_track,
                    dst_macro,
                    next_depth,
                    false,
                    lane,
                    compiled,
                    visited,
                    depth_remaining - 1,
                    by_target,
                );
                visited.pop();
            }
            leaf_target => {
                if is_direct_hop {
                    let target_lane = project.automation_lane(&leaf_target);
                    if mapping_is_materialised(
                        target_lane,
                        src_track_id,
                        src_macro_index,
                        mapping_index,
                    ) {
                        continue;
                    }
                }
                let (compiled_lane, point_count, all_zero) = compiled.get_or_insert_with(|| {
                    (
                        CompiledAutomationLane::from_lane(lane),
                        lane.points.len(),
                        lane.points.values().all(|point| point.value == 0.0),
                    )
                });
                by_target
                    .entry(leaf_target)
                    .or_default()
                    .sources
                    .push(MacroLaneSource {
                        depth: next_depth,
                        lane: compiled_lane.clone(),
                        point_count: *point_count,
                        all_zero: *all_zero,
                    });
            }
        }
    }
}

impl MacroCascade {
    /// 扫描工程里**全部 `Macro` 泳道**，按目标一次性建立级联索引（支持 `Macro -> Macro` 多跳防环展开，与逐目标调用 `for_target` 逐位一致）。
    #[must_use]
    pub fn index_for_project(project: &YebanProjectV1) -> BTreeMap<AutomationTarget, Self> {
        let mut by_target: BTreeMap<AutomationTarget, Self> = BTreeMap::new();
        let mut visited: Vec<(EntityId, usize)> = Vec::with_capacity(MAX_MACRO_CASCADE_DEPTH + 1);
        for track in project.tracks.values() {
            for (lane_target, lane) in &track.automation_lanes {
                let AutomationTarget::Macro {
                    track_id,
                    macro_index,
                } = lane_target
                else {
                    continue;
                };
                if !lane.read_enabled || lane.points.is_empty() {
                    continue;
                }
                let mut compiled: Option<(CompiledAutomationLane, usize, bool)> = None;
                visited.clear();
                visited.push((*track_id, *macro_index));
                expand_macro_lane_to_leaves(
                    project,
                    *track_id,
                    *macro_index,
                    1.0,
                    true,
                    lane,
                    &mut compiled,
                    &mut visited,
                    MAX_MACRO_CASCADE_DEPTH,
                    &mut by_target,
                );
            }
        }
        by_target
    }

    /// 扫描工程里**全部 `Macro` 泳道**，收集映射到 `target` 的贡献（含 `Macro -> Macro` 级联）。
    pub(crate) fn for_target(project: &YebanProjectV1, target: &AutomationTarget) -> Self {
        Self::index_for_project(project)
            .remove(target)
            .unwrap_or_default()
    }

    /// 这一目标上是否有宏级联（哪怕此刻所有点都是 0）。
    #[must_use]
    pub fn has_sources(&self) -> bool {
        !self.sources.is_empty()
    }

    /// 级联在 `tick` 处的偏移（**目标单位**）。
    pub fn offset_at(&mut self, tick: u64) -> f32 {
        let mut offset = 0.0_f32;
        for source in &mut self.sources {
            if let Some(value) = source.lane.value_at(tick)
                && value.is_finite()
            {
                offset += source.depth * value;
            }
        }
        offset
    }

    /// 重置全部宏泳道游标。
    pub fn reset(&mut self) {
        for source in &mut self.sources {
            source.lane.reset();
        }
    }

    /// 级联是否**处处**为 0（⇒ 目标可与没有宏泳道时逐位相同）。
    fn is_zero(&self) -> bool {
        self.sources.iter().all(|source| source.all_zero)
    }

    /// 宏曲线上的点数（读数用）。
    fn points(&self) -> usize {
        self.sources.iter().map(|source| source.point_count).sum()
    }
}

/// 工程里是否有**可求值**的宏泳道映射到 `target`（任务单 `#297`）。
#[must_use]
pub fn macro_cascade_reaches(project: &YebanProjectV1, target: &AutomationTarget) -> bool {
    MacroCascade::for_target(project, target).has_sources()
}

/// Deterministic SplitMix64 mapping `(seed, step)` to `[-1.0, 1.0]`.
fn random_snh_value(seed: u64, step: u64) -> f32 {
    let mut z = seed ^ step.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    let unit = ((z >> 40) as f32) / ((1u32 << 24) as f32);
    unit * 2.0 - 1.0
}

/// Evaluate a [`ModSource`] at `time_s` seconds (L1 deterministic via `libm`).
///
/// For `EnvFollower`, stateless point queries return `0.0`; use
/// [`eval_env_follower_samples`] for offline audio envelope extraction.
#[must_use]
pub fn eval_mod_source_at(source: &ModSource, time_s: f64) -> f32 {
    let t = if time_s.is_finite() {
        time_s.max(0.0)
    } else {
        0.0
    };
    match source {
        ModSource::Lfo {
            waveform,
            rate_hz,
            phase,
        } => {
            if !rate_hz.is_finite() || *rate_hz <= 0.0 || !phase.is_finite() {
                return 0.0;
            }
            let p = (t * f64::from(*rate_hz) + f64::from(*phase)).rem_euclid(1.0);
            match waveform {
                ModWaveform::Sine => libm::sin(2.0 * core::f64::consts::PI * p) as f32,
                ModWaveform::Triangle => (4.0 * (p - 0.5).abs() - 1.0) as f32,
                ModWaveform::Saw => (2.0 * p - 1.0) as f32,
                ModWaveform::Square => {
                    if p < 0.5 {
                        1.0
                    } else {
                        -1.0
                    }
                }
            }
        }
        ModSource::RandomSnh { rate_hz, seed } => {
            if !rate_hz.is_finite() || *rate_hz <= 0.0 {
                return 0.0;
            }
            let step = (t * f64::from(*rate_hz)).floor().max(0.0) as u64;
            random_snh_value(*seed, step)
        }
        ModSource::EnvFollower { .. } => 0.0,
    }
}

/// Extract a deterministic peak envelope (`0.0..`) from a mono audio buffer.
#[must_use]
pub fn eval_env_follower_samples(
    samples: &[f32],
    sample_rate: u32,
    attack_ms: f32,
    release_ms: f32,
) -> Vec<f32> {
    if samples.is_empty() || sample_rate == 0 {
        return Vec::new();
    }
    let sr = sample_rate as f32;
    let coeff = |ms: f32| -> f32 {
        if !ms.is_finite() || ms <= 0.0 {
            0.0
        } else {
            libm::expf(-1000.0 / (ms * sr))
        }
    };
    let atk = coeff(attack_ms);
    let rel = coeff(release_ms);
    let mut env = 0.0f32;
    let mut out = Vec::with_capacity(samples.len());
    for &s in samples {
        let level = if s.is_finite() { s.abs() } else { 0.0 };
        let c = if level > env { atk } else { rel };
        env = c * env + (1.0 - c) * level;
        out.push(env);
    }
    out
}

/// Collection of enabled [`ModRoute`] sources feeding a single [`AutomationTarget`].
#[derive(Clone, Debug, Default)]
pub struct ModRouteCascade {
    routes: Vec<ModRoute>,
}

impl ModRouteCascade {
    /// Index all enabled finite modulation routes in `project` by target.
    #[must_use]
    pub fn index_for_project(project: &YebanProjectV1) -> BTreeMap<AutomationTarget, Self> {
        let mut by_target: BTreeMap<AutomationTarget, Self> = BTreeMap::new();
        for route in &project.mod_routes {
            if !route.enabled || !route.depth.is_finite() || route.depth == 0.0 {
                continue;
            }
            by_target
                .entry(route.target)
                .or_default()
                .routes
                .push(route.clone());
        }
        by_target
    }

    /// Collect all enabled routes targeting `target`.
    #[must_use]
    pub fn for_target(project: &YebanProjectV1, target: &AutomationTarget) -> Self {
        let routes = project
            .mod_routes
            .iter()
            .filter(|r| r.enabled && r.depth.is_finite() && r.depth != 0.0 && &r.target == target)
            .cloned()
            .collect();
        Self { routes }
    }

    /// True when no active modulation routes target this parameter.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.routes.is_empty()
    }

    /// True when at least one active modulation route exists.
    #[must_use]
    pub fn has_sources(&self) -> bool {
        !self.routes.is_empty()
    }

    /// Summed modulation offset in target units at `time_s` seconds.
    #[must_use]
    pub fn offset_at(&self, time_s: f64) -> f32 {
        let mut offset = 0.0f32;
        for route in &self.routes {
            let v = eval_mod_source_at(&route.source, time_s);
            if v.is_finite() {
                offset += route.depth * v;
            }
        }
        offset
    }
}

/// Evaluate the summed modulation offset for `target` at project `tick`.
#[must_use]
pub fn mod_route_offset_at(project: &YebanProjectV1, target: &AutomationTarget, tick: u64) -> f32 {
    let cascade = ModRouteCascade::for_target(project, target);
    if cascade.is_empty() {
        return 0.0;
    }
    let time_s = project
        .tempo()
        .micros_at_tick(tick, PPQ)
        .map_or(0.0, |us| us as f64 / 1_000_000.0);
    cascade.offset_at(time_s)
}

/// 目标在 `tick` 处的宏级联偏移（目标单位）与是否有宏级联（任务单 T-FIX-2012325）。
#[must_use]
pub fn macro_cascade_offset_at(
    project: &YebanProjectV1,
    target: &AutomationTarget,
    tick: u64,
) -> (f32, bool) {
    let mut cascade = MacroCascade::for_target(project, target);
    (cascade.offset_at(tick), cascade.has_sources())
}

/// 该轨是否存在**读取启用且非空**的 `TrackVolume` 泳道（静态推子被完全遮蔽）。
/// 离线渲染在构造源/输出级前把这类轨的静态 `volume_db` 置 0，使自动化曲线按绝对值
/// 生效，避免先乘静态值再除/乘比率带来的浮点舍入差异（ISS-MY9T7JG3-5092BA）。
#[must_use]
pub fn track_volume_automation_overrides_static(
    project: &YebanProjectV1,
    track_id: EntityId,
) -> bool {
    project.tracks.contains_key(&track_id)
        && project
            .automation_lane(&AutomationTarget::TrackVolume { track_id })
            .is_some_and(|lane| lane.read_enabled && !lane.points.is_empty())
}

/// 一条音轨的音量自动化（`TrackVolume`）。
#[derive(Clone, Debug)]
pub struct TrackGainAutomation {
    /// 静态推子的 dB 值（`TrackV3::volume_db`）。
    static_db: f32,
    /// 静态推子的线性增益 = `db_to_linear(static_db)`。
    static_gain: f32,
    /// 曲线是否**处处**等于静态推子 ⇒ 恒等快路径。
    identity: bool,
    /// 预编译的目标泳道（构造期已完成目标对账与排序，顺序求值 O(1) 均摊）。
    compiled_lane: CompiledAutomationLane,
    /// 5 ms 一阶低通。
    smoother: ParamSmoother,
    /// 工程速度表（tick ↔ 帧；空表 = 恒定 `project.bpm`，与接线前逐位相同）。
    tempo: TempoMap,
    /// 采样率。
    sample_rate: u32,
    /// 泳道是否可求值（有点且 `read_enabled`）。
    evaluable: bool,
    /// 泳道的点数（读数用；恒等时也保留）。
    points: usize,
    /// 映射到本目标的宏级联（`#297`；空 = 没有 `Macro` 泳道映射到它）。
    macro_cascade: MacroCascade,
    /// Active modulation routes targeting this parameter.
    mod_cascade: ModRouteCascade,
    /// 已被求值的块数（读数用）。
    blocks: u64,
    /// 最近一次块级曲线值（dB）。
    last_db: Option<f32>,
    /// 与 `last_db` 对应的已换算线性比率（平段免重复调 `libm::powf`）。
    last_target: f32,
}

impl TrackGainAutomation {
    /// 构造一条轨的音量自动化求值器。
    #[must_use]
    pub fn new(project: &YebanProjectV1, track_id: EntityId, sample_rate: u32) -> Self {
        let target = AutomationTarget::TrackVolume { track_id };
        let macro_cascade = MacroCascade::for_target(project, &target);
        Self::with_target_and_macro(project, target, track_id, sample_rate, macro_cascade)
    }

    /// 复用已建好的全工程宏级联索引构造音量自动化求值器（多轨批量装配避免 O(T^2) 重扫）。
    #[must_use]
    pub fn new_with_macro_index(
        project: &YebanProjectV1,
        track_id: EntityId,
        sample_rate: u32,
        macro_index: &BTreeMap<AutomationTarget, MacroCascade>,
    ) -> Self {
        let target = AutomationTarget::TrackVolume { track_id };
        let macro_cascade = macro_index.get(&target).cloned().unwrap_or_default();
        Self::with_target_and_macro(project, target, track_id, sample_rate, macro_cascade)
    }

    /// 两个目标（`TrackVolume` / `SendGain`）**共用**的构造器。
    fn with_target_and_macro(
        project: &YebanProjectV1,
        target: AutomationTarget,
        track_id: EntityId,
        sample_rate: u32,
        macro_cascade: MacroCascade,
    ) -> Self {
        let static_db = match target {
            AutomationTarget::TrackVolume { .. } => project
                .tracks
                .get(&track_id)
                .map_or(0.0, |track| track.volume_db),
            AutomationTarget::SendGain { edge_id, .. } => project
                .routing_graph
                .edges
                .get(&edge_id)
                .map_or(0.0, |edge| edge.gain_db.unwrap_or(0.0)),
            AutomationTarget::TrackPan { .. }
            | AutomationTarget::DeviceParam { .. }
            | AutomationTarget::Macro { .. }
            | AutomationTarget::MidiCc { .. } => 0.0,
        };
        let static_gain = db_to_linear(static_db);
        let target_exists = match target {
            AutomationTarget::SendGain { edge_id, .. } => {
                project.routing_graph.edges.contains_key(&edge_id)
            }
            _ => true,
        };
        let lane = project.automation_lane(&target);
        let (evaluable, points, lane_identity) = match lane {
            None => (false, 0, true),
            Some(lane) if !lane.read_enabled => (false, lane.points.len(), true),
            Some(lane) if lane.points.is_empty() => (false, 0, true),
            Some(lane) => {
                let identity = !target_exists
                    || lane
                        .points
                        .values()
                        .all(|point| db_to_linear(point.value).to_bits() == static_gain.to_bits());
                (target_exists, lane.points.len(), identity)
            }
        };
        let mod_cascade = ModRouteCascade::for_target(project, &target);
        let identity =
            !target_exists || (lane_identity && macro_cascade.is_zero() && mod_cascade.is_empty());
        let evaluable = target_exists
            && (evaluable || macro_cascade.has_sources() || mod_cascade.has_sources());
        let points = points + macro_cascade.points() + mod_cascade.routes.len();
        let compiled_lane = CompiledAutomationLane::from_project(project, &target);
        #[allow(clippy::cast_precision_loss)]
        let smoother = ParamSmoother::with_default_time(sample_rate as f32);
        let mut automation = Self {
            static_db,
            static_gain,
            identity,
            compiled_lane,
            smoother,
            tempo: project.tempo(),
            sample_rate,
            evaluable,
            points,
            macro_cascade,
            mod_cascade,
            blocks: 0,
            last_db: None,
            last_target: 1.0,
        };
        automation.snap_to_start();
        automation
    }

    /// 把平滑器直接置于 tick 0 的曲线值（构造与复位共用）。
    fn snap_to_start(&mut self) {
        if self.identity {
            return;
        }
        if let Some(value) = self.composed_db_at(0) {
            let ratio = automation_ratio(value, self.static_gain);
            self.smoother.snap_to(ratio);
        }
    }

    /// 本目标在 `tick` 处的**有效 dB**：目标泳道（若有）＋ 宏级联偏移，钳位到合法范围。
    fn composed_db_at(&mut self, tick: u64) -> Option<f32> {
        let lane_value = match self.compiled_lane.value_at(tick) {
            Some(value) if value.is_finite() => Some(value),
            _ => None,
        };
        let offset = self.macro_cascade.offset_at(tick);
        let mod_offset = if self.mod_cascade.is_empty() {
            0.0
        } else {
            let time_s = self
                .tempo
                .micros_at_tick(tick, PPQ)
                .map_or(0.0, |us| us as f64 / 1_000_000.0);
            self.mod_cascade.offset_at(time_s)
        };
        let total_offset = offset + mod_offset;
        let value = match lane_value {
            Some(value) => value + total_offset,
            None if self.macro_cascade.has_sources() || self.mod_cascade.has_sources() => {
                self.static_db + total_offset
            }
            None => return None,
        };
        value
            .is_finite()
            .then_some(value.clamp(-96.0, yeban_model::NOMINAL_GAIN_MAX_DB))
    }

    /// 复位到“全新构造”的状态（同一个计划连续执行时调用）。
    pub fn reset_for_execution(&mut self) {
        self.blocks = 0;
        self.last_db = None;
        self.last_target = 1.0;
        self.compiled_lane.reset();
        self.macro_cascade.reset();
        self.snap_to_start();
    }

    /// 曲线是否**处处**等于静态推子（⇒ 一个样本都不用碰）。
    #[must_use]
    pub const fn is_identity(&self) -> bool {
        self.identity
    }

    /// 泳道是否有可求值点（有点且 `read_enabled`）。
    #[must_use]
    pub const fn is_evaluable(&self) -> bool {
        self.evaluable
    }

    /// 泳道的点数。
    #[must_use]
    pub const fn points(&self) -> usize {
        self.points
    }

    /// 静态推子的 dB 值。
    #[must_use]
    pub const fn static_db(&self) -> f32 {
        self.static_db
    }

    /// 静态推子的线性增益。
    #[must_use]
    pub const fn static_gain(&self) -> f32 {
        self.static_gain
    }

    /// 已被求值的块数（只统计**非恒等**路径）。
    #[must_use]
    pub const fn evaluated_blocks(&self) -> u64 {
        self.blocks
    }

    /// 最近一次块级曲线值（dB）；恒等路径不更新。
    #[must_use]
    pub const fn last_db(&self) -> Option<f32> {
        self.last_db
    }

    /// 对源输出乘 R55 比率（源里已经含静态推子）。
    pub fn apply_ratio_block(
        &mut self,
        out: &mut [f32],
        first_frame: u64,
        frames: usize,
        channels: usize,
    ) {
        if self.identity || channels == 0 {
            return;
        }
        let frames = frames.min(out.len() / channels);
        if frames == 0 {
            return;
        }
        let mut offset = 0usize;
        while offset < frames {
            let chunk = (frames - offset).min(AUTOMATION_BLOCK_SIZE);
            let block_first = first_frame.saturating_add(offset as u64);
            self.begin_block(block_first);
            let width = chunk * channels;
            let block = &mut out[offset * channels..offset * channels + width];
            if self.smoother.is_settled() {
                let gain = self.smoother.value();
                if gain != 1.0 {
                    for sample in block.iter_mut() {
                        *sample *= gain;
                    }
                }
            } else if channels == 2 {
                for pair in block.as_chunks_mut::<2>().0 {
                    let gain = self.smoother.process();
                    if gain != 1.0 {
                        pair[0] *= gain;
                        pair[1] *= gain;
                    }
                }
            } else {
                for frame in 0..chunk {
                    let gain = self.smoother.process();
                    if gain == 1.0 {
                        continue;
                    }
                    for channel in 0..channels {
                        block[frame * channels + channel] *= gain;
                    }
                }
            }
            offset += chunk;
        }
    }

    /// 对**主总线**乘“静态主推子 × R55 比率”。
    pub fn apply_gain_block(
        &mut self,
        out: &mut [f32],
        first_frame: u64,
        frames: usize,
        channels: usize,
        base_gain: f32,
    ) {
        if channels == 0 || frames == 0 {
            return;
        }
        let frames = frames.min(out.len() / channels);
        if self.identity {
            if base_gain == 1.0 {
                return;
            }
            for sample in &mut out[..frames * channels] {
                *sample *= base_gain;
            }
            return;
        }
        let mut offset = 0usize;
        while offset < frames {
            let chunk = (frames - offset).min(AUTOMATION_BLOCK_SIZE);
            let block_first = first_frame.saturating_add(offset as u64);
            self.begin_block(block_first);
            let width = chunk * channels;
            let block = &mut out[offset * channels..offset * channels + width];
            if self.smoother.is_settled() {
                let gain = base_gain * self.smoother.value();
                if gain != 1.0 {
                    for sample in block.iter_mut() {
                        *sample *= gain;
                    }
                }
            } else if channels == 2 {
                for pair in block.as_chunks_mut::<2>().0 {
                    let gain = base_gain * self.smoother.process();
                    if gain != 1.0 {
                        pair[0] *= gain;
                        pair[1] *= gain;
                    }
                }
            } else {
                for frame in 0..chunk {
                    let gain = base_gain * self.smoother.process();
                    if gain == 1.0 {
                        continue;
                    }
                    for channel in 0..channels {
                        block[frame * channels + channel] *= gain;
                    }
                }
            }
            offset += chunk;
        }
    }

    /// 一块开始：求一次曲线值，把平滑器目标设成对应比率。
    fn begin_block(&mut self, first_frame: u64) {
        self.blocks = self.blocks.saturating_add(1);
        let tick = self
            .tempo
            .ticks_at_frame(first_frame, PPQ, self.sample_rate)
            .unwrap_or(0);
        let target = match self.composed_db_at(tick) {
            Some(value) => {
                if self.last_db.map(f32::to_bits) == Some(value.to_bits()) {
                    self.last_target
                } else {
                    self.last_db = Some(value);
                    let ratio = automation_ratio(value, self.static_gain);
                    self.last_target = ratio;
                    ratio
                }
            }
            None => 1.0,
        };
        self.smoother.set_target(target);
    }
}

/// 一条**发送边**的增益自动化（`AutomationTarget::SendGain`）。
#[derive(Clone, Debug)]
pub struct SendGainAutomation {
    /// 共用核心（目标永远是 `SendGain`）。
    inner: TrackGainAutomation,
    /// 路由边身份（`inner.target` 的冗余只读副本，方便调用方与计划对账）。
    edge_id: EntityId,
}

impl SendGainAutomation {
    /// 构造一条发送边的求值器。
    #[must_use]
    pub fn new(
        project: &YebanProjectV1,
        track_id: EntityId,
        edge_id: EntityId,
        sample_rate: u32,
    ) -> Self {
        let target = AutomationTarget::SendGain { track_id, edge_id };
        let macro_cascade = MacroCascade::for_target(project, &target);
        Self {
            inner: TrackGainAutomation::with_target_and_macro(
                project,
                target,
                track_id,
                sample_rate,
                macro_cascade,
            ),
            edge_id,
        }
    }

    /// 复用已建好的全工程宏级联索引构造发送增益自动化求值器。
    #[must_use]
    pub fn new_with_macro_index(
        project: &YebanProjectV1,
        track_id: EntityId,
        edge_id: EntityId,
        sample_rate: u32,
        macro_index: &BTreeMap<AutomationTarget, MacroCascade>,
    ) -> Self {
        let target = AutomationTarget::SendGain { track_id, edge_id };
        let macro_cascade = macro_index.get(&target).cloned().unwrap_or_default();
        Self {
            inner: TrackGainAutomation::with_target_and_macro(
                project,
                target,
                track_id,
                sample_rate,
                macro_cascade,
            ),
            edge_id,
        }
    }

    /// 这条自动化所属的路由边身份。
    #[must_use]
    pub const fn edge_id(&self) -> EntityId {
        self.edge_id
    }

    /// 曲线是否**处处**等于静态边增益（⇒ 一个样本都不用碰）。
    #[must_use]
    pub const fn is_identity(&self) -> bool {
        self.inner.is_identity()
    }

    /// 泳道是否有可求值点（有点且 `read_enabled`）。
    #[must_use]
    pub const fn is_evaluable(&self) -> bool {
        self.inner.is_evaluable()
    }

    /// 泳道的点数。
    #[must_use]
    pub const fn points(&self) -> usize {
        self.inner.points()
    }

    /// 静态边增益的 dB 值。
    #[must_use]
    pub const fn static_db(&self) -> f32 {
        self.inner.static_db()
    }

    /// 静态边增益的线性值。
    #[must_use]
    pub const fn static_gain(&self) -> f32 {
        self.inner.static_gain()
    }

    /// 已被求值的块数（只统计**非恒等**路径）。
    #[must_use]
    pub const fn evaluated_blocks(&self) -> u64 {
        self.inner.evaluated_blocks()
    }

    /// 最近一次块级曲线值（dB）；恒等路径不更新。
    #[must_use]
    pub const fn last_db(&self) -> Option<f32> {
        self.inner.last_db()
    }

    /// 复位到“全新构造”的状态（同一个 [`crate::render::RenderPlan`] 连续执行时调用）。
    pub fn reset_for_execution(&mut self) {
        self.inner.reset_for_execution();
    }

    /// 把 `src` 按“静态边增益 × R55 比率”累加到 `dst`。
    pub fn accumulate_block(
        &mut self,
        src: &[f32],
        dst: &mut [f32],
        first_frame: u64,
        frames: usize,
        channels: usize,
        base_gain: f32,
    ) {
        if channels == 0 || frames == 0 {
            return;
        }
        let frames = frames.min(src.len() / channels).min(dst.len() / channels);
        if frames == 0 {
            return;
        }
        if self.inner.identity {
            crate::sum::accumulate_into(
                &src[..frames * channels],
                &mut dst[..frames * channels],
                base_gain,
            );
            return;
        }
        let mut offset = 0usize;
        while offset < frames {
            let chunk = (frames - offset).min(AUTOMATION_BLOCK_SIZE);
            let block_first = first_frame.saturating_add(offset as u64);
            self.inner.begin_block(block_first);
            let start = offset * channels;
            let end = start + chunk * channels;
            if self.inner.smoother.is_settled() {
                let gain = base_gain * self.inner.smoother.value();
                crate::sum::accumulate_into(&src[start..end], &mut dst[start..end], gain);
            } else if channels == 2 {
                for (&[sl, sr], [dl, dr]) in src[start..end]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(dst[start..end].as_chunks_mut::<2>().0.iter_mut())
                {
                    let gain = base_gain * self.inner.smoother.process();
                    *dl += sl * gain;
                    *dr += sr * gain;
                }
            } else {
                for frame in 0..chunk {
                    let gain = base_gain * self.inner.smoother.process();
                    for channel in 0..channels {
                        let index = start + frame * channels + channel;
                        dst[index] += src[index] * gain;
                    }
                }
            }
            offset += chunk;
        }
    }
}

/// **连续中心恒等声相规则**：`pan == 0` ⇒ `(1.0, 1.0)`，离开中心时按调用方声相律连续衰减对侧声道，
/// 与 `yeban_engine::mixer::centered_pan_gains` 逐位一致，消除中心附近 3–6 dB 跳变。
#[must_use]
pub fn centered_pan_gains<F>(pan: f32, curve: F) -> (f32, f32)
where
    F: Fn(f32) -> (f32, f32),
{
    yeban_dsp::math::centered_pan_gains_with(pan, curve)
}

/// 一条音轨的**声相**自动化（`AutomationTarget::TrackPan`）。
#[derive(Clone, Debug)]
pub struct TrackPanAutomation {
    /// 静态声相位置（`TrackV3::pan`）。
    static_pan: f32,
    /// 曲线是否**处处**等于静态位置 ⇒ 恒等快路径。
    identity: bool,
    /// 预编译的目标泳道（构造期已完成目标对账与排序，顺序求值 O(1) 均摊）。
    compiled_lane: CompiledAutomationLane,
    /// 5 ms 一阶低通（平滑的是**声相位置**，不是增益）。
    smoother: ParamSmoother,
    /// 工程速度表（tick ↔ 帧；空表 = 恒定 `project.bpm`，与接线前逐位相同）。
    tempo: TempoMap,
    /// 采样率。
    sample_rate: u32,
    /// 泳道是否可求值（有点且 `read_enabled`）。
    evaluable: bool,
    /// 泳道的点数（读数用）。
    points: usize,
    /// 映射到本目标的宏级联（`#297`；空 = 没有 `Macro` 泳道映射到它）。
    macro_cascade: MacroCascade,
    /// Active modulation routes targeting this parameter.
    mod_cascade: ModRouteCascade,
    /// 已被求值的块数（读数用）。
    blocks: u64,
    /// 最近一次块级曲线值（声相位置）。
    last_pan: Option<f32>,
}

impl TrackPanAutomation {
    /// 构造一条轨的声相自动化求值器。
    #[must_use]
    pub fn new(project: &YebanProjectV1, track_id: EntityId, sample_rate: u32) -> Self {
        let target = AutomationTarget::TrackPan { track_id };
        let macro_cascade = MacroCascade::for_target(project, &target);
        Self::with_macro_cascade(project, track_id, sample_rate, macro_cascade)
    }

    /// 复用已建好的全工程宏级联索引构造声相自动化求值器。
    #[must_use]
    pub fn new_with_macro_index(
        project: &YebanProjectV1,
        track_id: EntityId,
        sample_rate: u32,
        macro_index: &BTreeMap<AutomationTarget, MacroCascade>,
    ) -> Self {
        let target = AutomationTarget::TrackPan { track_id };
        let macro_cascade = macro_index.get(&target).cloned().unwrap_or_default();
        Self::with_macro_cascade(project, track_id, sample_rate, macro_cascade)
    }

    fn with_macro_cascade(
        project: &YebanProjectV1,
        track_id: EntityId,
        sample_rate: u32,
        macro_cascade: MacroCascade,
    ) -> Self {
        let target = AutomationTarget::TrackPan { track_id };
        let static_pan = project.tracks.get(&track_id).map_or(0.0, |track| track.pan);
        let lane = project.automation_lane(&target);
        let (evaluable, points, lane_identity) = match lane {
            None => (false, 0, true),
            Some(lane) if !lane.read_enabled => (false, lane.points.len(), true),
            Some(lane) if lane.points.is_empty() => (false, 0, true),
            Some(lane) => {
                let identity = lane
                    .points
                    .values()
                    .all(|point| point.value.to_bits() == static_pan.to_bits());
                (true, lane.points.len(), identity)
            }
        };
        let mod_cascade = ModRouteCascade::for_target(project, &target);
        let identity = lane_identity && macro_cascade.is_zero() && mod_cascade.is_empty();
        let evaluable = evaluable || macro_cascade.has_sources() || mod_cascade.has_sources();
        let points = points + macro_cascade.points() + mod_cascade.routes.len();
        let compiled_lane = CompiledAutomationLane::from_project(project, &target);
        #[allow(clippy::cast_precision_loss)]
        let smoother = ParamSmoother::with_default_time(sample_rate as f32);
        let mut automation = Self {
            static_pan,
            identity,
            compiled_lane,
            smoother,
            tempo: project.tempo(),
            sample_rate,
            evaluable,
            points,
            macro_cascade,
            mod_cascade,
            blocks: 0,
            last_pan: None,
        };
        automation.snap_to_start();
        automation
    }

    /// 把平滑器直接置于 tick 0 的曲线值（构造与复位共用）。
    fn snap_to_start(&mut self) {
        if self.identity {
            return;
        }
        let start = self.composed_pan_at(0).unwrap_or(self.static_pan);
        self.smoother
            .snap_to(if start.is_finite() { start } else { 0.0 });
    }

    /// 本目标在 `tick` 处的**有效声相位置**：目标泳道（若有）＋ 宏级联偏移。
    fn composed_pan_at(&mut self, tick: u64) -> Option<f32> {
        let lane_value = match self.compiled_lane.value_at(tick) {
            Some(value) if value.is_finite() => Some(value),
            _ => None,
        };
        let offset = self.macro_cascade.offset_at(tick);
        let mod_offset = if self.mod_cascade.is_empty() {
            0.0
        } else {
            let time_s = self
                .tempo
                .micros_at_tick(tick, PPQ)
                .map_or(0.0, |us| us as f64 / 1_000_000.0);
            self.mod_cascade.offset_at(time_s)
        };
        let total_offset = offset + mod_offset;
        let has_mod = self.macro_cascade.has_sources() || self.mod_cascade.has_sources();
        let value = match lane_value {
            Some(value) => value + total_offset,
            None if has_mod => self.static_pan + total_offset,
            None => return None,
        };
        if !value.is_finite() {
            return None;
        }
        if has_mod {
            Some(value.clamp(-1.0, 1.0))
        } else {
            Some(value)
        }
    }

    /// 复位到“全新构造”的状态（同一个计划连续执行时调用）。
    pub fn reset_for_execution(&mut self) {
        self.blocks = 0;
        self.last_pan = None;
        self.compiled_lane.reset();
        self.macro_cascade.reset();
        self.snap_to_start();
    }

    /// 曲线是否**处处**等于静态声相（⇒ 调用方应保持源侧静态声相并整段跳过）。
    #[must_use]
    pub const fn is_identity(&self) -> bool {
        self.identity
    }

    /// 泳道是否有可求值点（有点且 `read_enabled`）。
    #[must_use]
    pub const fn is_evaluable(&self) -> bool {
        self.evaluable
    }

    /// 泳道的点数。
    #[must_use]
    pub const fn points(&self) -> usize {
        self.points
    }

    /// 静态声相位置。
    #[must_use]
    pub const fn static_pan(&self) -> f32 {
        self.static_pan
    }

    /// 已被求值的块数（只统计**非恒等**路径）。
    #[must_use]
    pub const fn evaluated_blocks(&self) -> u64 {
        self.blocks
    }

    /// 最近一次块级曲线值（声相位置）；恒等路径不更新。
    #[must_use]
    pub const fn last_pan(&self) -> Option<f32> {
        self.last_pan
    }

    /// 对**源输出**乘自动化声相的左右增益（绝对增益，不是比率）。
    pub fn apply_pan_block<F>(
        &mut self,
        out: &mut [f32],
        first_frame: u64,
        frames: usize,
        channels: usize,
        curve: F,
    ) where
        F: Fn(f32) -> (f32, f32),
    {
        self.apply_pan_block_with_mode(
            out,
            first_frame,
            frames,
            channels,
            yeban_model::PanMode::StereoBalance,
            curve,
        );
    }

    /// 同 [`Self::apply_pan_block`]，并按 [`yeban_model::PanMode`] 切换立体声平衡 / TruePan 2×2 折叠。
    pub fn apply_pan_block_with_mode<F>(
        &mut self,
        out: &mut [f32],
        first_frame: u64,
        frames: usize,
        channels: usize,
        pan_mode: yeban_model::PanMode,
        curve: F,
    ) where
        F: Fn(f32) -> (f32, f32),
    {
        if self.identity || channels == 0 {
            return;
        }
        let frames = frames.min(out.len() / channels);
        if frames == 0 {
            return;
        }
        if matches!(pan_mode, yeban_model::PanMode::TruePan) && channels >= 2 {
            let mut offset = 0usize;
            while offset < frames {
                let chunk = (frames - offset).min(AUTOMATION_BLOCK_SIZE);
                let block_first = first_frame.saturating_add(offset as u64);
                self.begin_block(block_first);
                let block = &mut out[offset * channels..(offset + chunk) * channels];
                if self.smoother.is_settled() {
                    let pan = self.smoother.value();
                    if pan != 0.0 {
                        if channels == 2 {
                            for pair in block.as_chunks_mut::<2>().0 {
                                let (nl, nr) =
                                    yeban_dsp::math::apply_true_pan(pair[0], pair[1], pan);
                                pair[0] = nl;
                                pair[1] = nr;
                            }
                        } else {
                            for frame in block.chunks_exact_mut(channels) {
                                let (nl, nr) =
                                    yeban_dsp::math::apply_true_pan(frame[0], frame[1], pan);
                                frame[0] = nl;
                                frame[1] = nr;
                                if let Some(extra) = frame.get_mut(2..) {
                                    extra.fill(0.0);
                                }
                            }
                        }
                    }
                } else if channels == 2 {
                    for pair in block.as_chunks_mut::<2>().0 {
                        let pan = self.smoother.process();
                        let (nl, nr) = yeban_dsp::math::apply_true_pan(pair[0], pair[1], pan);
                        pair[0] = nl;
                        pair[1] = nr;
                    }
                } else {
                    for frame in block.chunks_exact_mut(channels) {
                        let pan = self.smoother.process();
                        let (nl, nr) = yeban_dsp::math::apply_true_pan(frame[0], frame[1], pan);
                        frame[0] = nl;
                        frame[1] = nr;
                        if let Some(extra) = frame.get_mut(2..) {
                            extra.fill(0.0);
                        }
                    }
                }
                offset += chunk;
            }
            return;
        }
        let mut offset = 0usize;
        let mut cached_pan_bits: Option<u32> = None;
        let mut cached_gains = (1.0_f32, 1.0_f32);
        while offset < frames {
            let chunk = (frames - offset).min(AUTOMATION_BLOCK_SIZE);
            let block_first = first_frame.saturating_add(offset as u64);
            self.begin_block(block_first);
            let block = &mut out[offset * channels..(offset + chunk) * channels];
            if self.smoother.is_settled() {
                let pan = self.smoother.value();
                let pan_bits = pan.to_bits();
                let (left, right) = if cached_pan_bits == Some(pan_bits) {
                    cached_gains
                } else {
                    let gains = centered_pan_gains(pan, &curve);
                    cached_pan_bits = Some(pan_bits);
                    cached_gains = gains;
                    gains
                };
                if !(left == 1.0 && right == 1.0) {
                    if channels == 2 {
                        for pair in block.as_chunks_mut::<2>().0 {
                            pair[0] *= left;
                            pair[1] *= right;
                        }
                    } else {
                        for frame in block.chunks_exact_mut(channels) {
                            frame[0] *= left;
                            if channels > 1 {
                                frame[1] *= right;
                            }
                            if let Some(extra) = frame.get_mut(2..) {
                                extra.fill(0.0);
                            }
                        }
                    }
                }
            } else if channels == 2 {
                for [l, r] in block.as_chunks_mut::<2>().0 {
                    let pan = self.smoother.process();
                    let pan_bits = pan.to_bits();
                    let (left, right) = if cached_pan_bits == Some(pan_bits) {
                        cached_gains
                    } else {
                        let gains = centered_pan_gains(pan, &curve);
                        cached_pan_bits = Some(pan_bits);
                        cached_gains = gains;
                        gains
                    };
                    if left == 1.0 && right == 1.0 {
                        continue;
                    }
                    *l *= left;
                    *r *= right;
                }
            } else {
                for frame in 0..chunk {
                    let pan = self.smoother.process();
                    let pan_bits = pan.to_bits();
                    let (left, right) = if cached_pan_bits == Some(pan_bits) {
                        cached_gains
                    } else {
                        let gains = centered_pan_gains(pan, &curve);
                        cached_pan_bits = Some(pan_bits);
                        cached_gains = gains;
                        gains
                    };
                    if left == 1.0 && right == 1.0 {
                        continue;
                    }
                    let base = frame * channels;
                    block[base] *= left;
                    if channels > 1 {
                        block[base + 1] *= right;
                    }
                    for channel in 2..channels {
                        block[base + channel] = 0.0;
                    }
                }
            }
            offset += chunk;
        }
    }

    /// 一块开始：求一次曲线值，把平滑器目标设成该声相位置。
    fn begin_block(&mut self, first_frame: u64) {
        self.blocks = self.blocks.saturating_add(1);
        let tick = self
            .tempo
            .ticks_at_frame(first_frame, PPQ, self.sample_rate)
            .unwrap_or(0);
        let pan = match self.composed_pan_at(tick) {
            Some(value) => {
                self.last_pan = Some(value);
                value
            }
            None => self.static_pan,
        };
        self.smoother.set_target(pan);
    }
}

/// 本切片**真的会落点**的设备参数名（**含别名**，`138` 个拼写 = `82` 个字段；
/// 延迟同步四参数不可自动化，不在名单内，见 `DelayField::is_automatable`）。
pub const APPLIED_DEVICE_PARAM_NAMES: &[&str] = &[
    "input_gain_db",
    "input_gain",
    "trim_db",
    "output_gain_db",
    "output_gain",
    "fader_db",
    "eq_enabled",
    "filter_enabled",
    "eq_low_gain",
    "low_gain",
    "eq_low_freq",
    "low_freq",
    "eq_mid_gain",
    "mid_gain",
    "eq_mid_freq",
    "mid_freq",
    "eq_mid_q",
    "mid_q",
    "eq_mid2_gain",
    "mid2_gain",
    "eq_mid2_freq",
    "mid2_freq",
    "eq_mid2_q",
    "mid2_q",
    "eq_high_gain",
    "high_gain",
    "eq_high_freq",
    "high_freq",
    "cutoff_hz",
    "resonance",
    "filter_resonance",
    "drive",
    "filter_drive",
    "compressor_enabled",
    "threshold_db",
    "threshold",
    "ratio",
    "knee_db",
    "knee",
    "detector_s",
    "detector",
    "attack_s",
    "attack",
    "release_s",
    "release",
    "makeup_db",
    "makeup",
    "hpf_hz",
    "high_pass_hz",
    "deq_freq",
    "dyn_eq_freq",
    "deq_threshold_db",
    "dyn_eq_threshold_db",
    "deq_cut_db",
    "dyn_eq_cut_db",
    "strip_width",
    "channel_width",
    "mono_below_hz",
    "mono_maker_hz",
    "deq_q",
    "dyn_eq_q",
    "deq_ratio",
    "dyn_eq_ratio",
    "ms_mid_gain_db",
    "ms_mid_gain",
    "ms_mid_freq_hz",
    "ms_mid_freq",
    "reverb_size",
    "reverb_damp",
    "reverb_wet",
    "reverb_wet_mix",
    "reverb_predelay",
    "reverb_predelay_s",
    "reverb_kind",
    "reverb_decay_s",
    "reverb_decay",
    "conv_predelay_s",
    "conv_pre_delay_s",
    "conv_predelay",
    "conv_dry",
    "conv_wet",
    "conv_wet_mix",
    "conv_ir_gain_db",
    "conv_ir_gain",
    "delay_time_s",
    "delay_time",
    "delay_feedback",
    "delay_fb",
    "delay_mix",
    "delay_wet",
    "delay_damp",
    "delay_damping",
    "delay_ping_pong",
    "delay_pingpong",
    "tape_drive",
    "saturation_drive",
    "tape_mix",
    "saturation_mix",
    "tape_trim_db",
    "saturation_trim_db",
    "tape_hf_hz",
    "saturation_hf_hz",
    "tape_asym",
    "saturation_asym",
    "tape_wow_rate_hz",
    "saturation_wow_rate_hz",
    "tape_wow_depth_ms",
    "saturation_wow_depth_ms",
    "tape_flutter_rate_hz",
    "saturation_flutter_rate_hz",
    "tape_flutter_depth_ms",
    "saturation_flutter_depth_ms",
    "tape_seed",
    "saturation_seed",
    "limiter_threshold_db",
    "limiter_ceiling_db",
    "limiter_release_ms",
    "limiter_true_peak",
    "clipper_drive_db",
    "clipper_ceiling_db",
    "clipper_knee_db",
    "clipper_mix",
    "clipper_oversample",
    "transient_attack",
    "transient_sustain",
    "crush_bits",
    "crush_down",
    "crush_aa",
    "noise_level",
    "noise_color",
    "noise_crackle_density",
    "noise_crackle_level",
    "noise_seed",
    "sample_delay_samples",
    "sample_delay",
    "sample_delay_invert",
    "sample_delay_polarity_invert",
    "gate_threshold_db",
    "gate.threshold_db",
    "gate_range_db",
    "gate.range_db",
    "gate_ratio",
    "gate.ratio",
    "gate_attack_s",
    "gate.attack_s",
    "gate_hold_s",
    "gate.hold_s",
    "gate_release_s",
    "gate.release_s",
    "gate_mode",
    "gate.mode",
    "gate_hpf_hz",
    "gate.hpf_hz",
    "gate_lpf_hz",
    "gate.lpf_hz",
    "gate_hysteresis_db",
    "gate.hysteresis_db",
    "comb_freq_hz",
    "comb_freq",
    "comb_feedback",
    "comb_resonance",
    "comb_mix",
];

/// 名字是否是本切片会落点的设备参数（**大小写不敏感**，与静态投影的同一口径）。
#[must_use]
pub fn is_applied_device_param_name(name: &str) -> bool {
    DeviceParamField::from_name(name).is_some_and(DeviceParamField::is_automatable)
}

/// 本轨通道条的**静态基值**：投影来源的参数；没有来源时是
fn static_strip(track: &TrackV3) -> ChannelStripParams {
    strip_source_params(track).unwrap_or_else(forced_identity_strip)
}

/// 本轨某个**插入器件族**的静态字段值（恒等判定用）。
fn static_insert_field_value(track: &TrackV3, field: DeviceParamField) -> Option<f32> {
    match field {
        DeviceParamField::Strip(field) => Some(field.read(&static_strip(track))),
        DeviceParamField::Tape(field) => {
            let params = saturation_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::Reverb(field) => {
            let params = reverb_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::Convolution(field) => {
            let params = convolution_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::Delay(field) => {
            let params = delay_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::Limiter(field) => {
            let params = crate::inserts::limiter_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::Clipper(field) => {
            let params = crate::inserts::clipper_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::Transient(field) => {
            let params = crate::inserts::transient_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::Crusher(field) => {
            let params = crate::inserts::crusher_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::Noise(field) => {
            let params = crate::inserts::noise_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::SampleDelay(field) => {
            let params = crate::inserts::sample_delay_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::Modulation(kind, field) => {
            let params = crate::inserts::modulation_source_params(track)?;
            if params.kind != kind {
                return None;
            }
            Some(field.sanitise(kind, field.read(&params)))
        }
        DeviceParamField::AmpCab(field) => {
            let params = crate::inserts::amp_cab_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::MultibandComp(field) => {
            let params = crate::inserts::multiband_comp_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::DeEsser(field) => {
            let params = crate::inserts::deesser_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::VocalRider(field) => {
            let params = crate::inserts::vocal_rider_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::VocalShifter(field) => {
            let params = crate::inserts::vocal_shifter_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::Exciter(field) => {
            let params = crate::inserts::exciter_source_params(track)?;
            Some(field.read(&params))
        }
        DeviceParamField::Gate(field) => {
            let params = crate::inserts::gate_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
        DeviceParamField::Comb(field) => {
            let params = crate::inserts::comb_source_params(track)?;
            Some(field.sanitise(field.read(&params)))
        }
    }
}

/// 把一条 `DeviceParam` 泳道**解析成落点**：
fn applicable_device_param(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: usize,
) -> Option<(String, EntityId, DeviceParamField, f32)> {
    let resolved = resolve_device_param(project, track_id, slot_index, param_index).ok()?;
    let field = DeviceParamField::from_name(&resolved.param_name)?;
    if !field.is_automatable() {
        // 延迟同步四参数：投影期换算、无块边界落点。无落点 ⇒ 泳道响亮报残留
        // （`LaneResidual::DeviceParamNotChannelStrip`），不静默接受（T-FIX-2016882）。
        return None;
    }
    let track = project.tracks.get(&track_id)?;
    let slot_is_source = match field.family() {
        DeviceParamFamily::Strip => match strip_source_slot(track) {
            Some(source) => source == slot_index,
            None => track.devices.get(slot_index).is_some_and(|device| {
                !device.bypassed && device.kind == yeban_model::DeviceKind::InternalEffect
            }),
        },
        DeviceParamFamily::Saturation => saturation_source_slot(track) == Some(slot_index),
        DeviceParamFamily::Reverb => reverb_source_slot(track) == Some(slot_index),
        DeviceParamFamily::Convolution => convolution_source_slot(track) == Some(slot_index),
        DeviceParamFamily::Delay => delay_source_slot(track) == Some(slot_index),
        DeviceParamFamily::Limiter => {
            crate::inserts::limiter_source_slot(track) == Some(slot_index)
        }
        DeviceParamFamily::Clipper => {
            crate::inserts::clipper_source_slot(track) == Some(slot_index)
        }
        DeviceParamFamily::Transient => {
            crate::inserts::transient_source_slot(track) == Some(slot_index)
        }
        DeviceParamFamily::Crusher => {
            crate::inserts::crusher_source_slot(track) == Some(slot_index)
        }
        DeviceParamFamily::Noise => crate::inserts::noise_source_slot(track) == Some(slot_index),
        DeviceParamFamily::SampleDelay => {
            crate::inserts::sample_delay_source_slot(track) == Some(slot_index)
        }
        DeviceParamFamily::Modulation => {
            crate::inserts::modulation_source_slot(track) == Some(slot_index)
        }
        DeviceParamFamily::AmpCab => crate::inserts::amp_cab_source_slot(track) == Some(slot_index),
        DeviceParamFamily::MultibandComp => {
            crate::inserts::multiband_comp_source_slot(track) == Some(slot_index)
        }
        DeviceParamFamily::DeEsser => {
            crate::inserts::deesser_source_slot(track) == Some(slot_index)
        }
        DeviceParamFamily::VocalRider => {
            crate::inserts::vocal_rider_source_slot(track) == Some(slot_index)
        }
        DeviceParamFamily::VocalShifter => {
            crate::inserts::vocal_shifter_source_slot(track) == Some(slot_index)
        }
        DeviceParamFamily::Exciter => {
            crate::inserts::exciter_source_slot(track) == Some(slot_index)
        }
        DeviceParamFamily::Gate => crate::inserts::gate_source_slot(track) == Some(slot_index),
        DeviceParamFamily::Comb => crate::inserts::comb_source_slot(track) == Some(slot_index),
    };
    if !slot_is_source {
        return None;
    }
    let static_value = static_insert_field_value(track, field)?;
    Some((resolved.param_name, resolved.device_id, field, static_value))
}

/// 判定一条 `InternalInstrument` 的 `DeviceParam` 泳道是否可由离线合成器逐块应用。
#[must_use]
pub fn applicable_instrument_device_param(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: usize,
) -> Option<(String, EntityId, f32)> {
    let resolved = resolve_device_param(project, track_id, slot_index, param_index).ok()?;
    if !yeban_engine::synth::SynthEngine::is_automatable_instrument_param(&resolved.param_name) {
        return None;
    }
    let track = project.tracks.get(&track_id)?;
    let device = track.devices.get(slot_index)?;
    if device.bypassed || device.kind != yeban_model::DeviceKind::InternalInstrument {
        return None;
    }
    let static_value = device.params.get(param_index)?.value;
    Some((
        resolved.param_name.trim().to_ascii_lowercase(),
        resolved.device_id,
        static_value,
    ))
}

/// 轨道是否挂有未旁路的民族物理建模内置乐器（`folk_preset` 识别键）。
fn track_has_active_folk_instrument(track: &yeban_model::TrackV3) -> bool {
    track.devices.iter().any(|device| {
        !device.bypassed
            && device.kind == yeban_model::DeviceKind::InternalInstrument
            && device
                .params
                .iter()
                .any(|param| param.name.trim().eq_ignore_ascii_case("folk_preset"))
    })
}

fn track_has_active_modal_instrument(track: &yeban_model::TrackV3) -> bool {
    track.devices.iter().any(|device| {
        !device.bypassed
            && device.kind == yeban_model::DeviceKind::InternalInstrument
            && device.params.iter().any(|param| {
                let name = param.name.trim();
                name.eq_ignore_ascii_case("modal_preset")
                    || name.eq_ignore_ascii_case("modal_model")
            })
    })
}

fn track_has_active_external_instrument(track: &yeban_model::TrackV3) -> bool {
    track.devices.iter().any(|device| {
        !device.bypassed && device.kind == yeban_model::DeviceKind::ExternalInstrument
    })
}

fn track_supports_midi_cc(track: &yeban_model::TrackV3, controller: u8) -> bool {
    if track.sampler.is_some() || track_has_active_external_instrument(track) {
        return true;
    }
    if track_has_active_folk_instrument(track) {
        return yeban_engine::synth::SynthEngine::is_folk_supported_midi_cc(controller);
    }
    if track_has_active_modal_instrument(track) {
        return yeban_engine::synth::SynthEngine::is_modal_supported_midi_cc(controller);
    }
    if track.kind == yeban_model::TrackKind::Midi
        && yeban_engine::drums::DrumsParams::from_devices(&track.devices).is_none()
    {
        return yeban_engine::synth::SynthEngine::is_polysynth_supported_midi_cc(controller);
    }
    false
}

/// 一条 `DeviceParam` 泳道是否**会被**接上（MCP 的 `AutomationReport` 用）。
#[must_use]
pub fn device_param_lane_is_applicable(
    project: &YebanProjectV1,
    target: &AutomationTarget,
) -> bool {
    match target {
        AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        } => {
            applicable_device_param(project, *track_id, *slot_index, *param_index).is_some()
                || applicable_instrument_device_param(project, *track_id, *slot_index, *param_index)
                    .is_some()
        }
        _ => false,
    }
}

/// 一条自动化目标在**离线渲染**里**没有落点**的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneResidual {
    /// `Macro`：宏泳道**没有可落点**（`#297`）。
    Macro,
    /// `DeviceParam`：没有插入链落点（名字不是通道条（含压缩）/ Freeverb / 卷积
    DeviceParamNotChannelStrip,
    /// 目标轨**没有落点**（**只有不可达轨**）：
    BusTrack,
    /// `SendGain` 的路由边不在**保留子图**里（被剪枝）。
    PrunedEdge,
    /// `DeviceParam`：目标设备已被**旁路**（bypassed），泳道不生效的真实原因
    /// 是旁路而非参数无落点（ISS-MYAC8608-DC03DE）。
    DeviceBypassed,
    /// `MidiCc`：目标轨在离线渲染里不消费 CC（仅 SFZ 采样器轨接线 CC 探针；
    /// 内置合成器/插件/音频轨没有 CC 消费者），不能虚报 applied。
    MidiCcInert,
}

impl LaneResidual {
    /// 响应里的稳定名字（`yeban_edit_automation` 的 `residualReason`）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Macro => "macro",
            Self::DeviceParamNotChannelStrip => "deviceParamNotChannelStrip",
            Self::BusTrack => "busTrack",
            Self::PrunedEdge => "prunedEdge",
            Self::DeviceBypassed => "deviceBypassed",
            Self::MidiCcInert => "midiCcInert",
        }
    }
}

/// 离线渲染对一条自动化目标**有没有落点**的**唯一判定**（`None` = 有落点）。
#[must_use]
pub fn unsupported_lane_reason(
    project: &YebanProjectV1,
    target: &AutomationTarget,
    source_nodes: &[EntityId],
    rendered_edges: &[EntityId],
    rendered_nodes: &[EntityId],
) -> Option<LaneResidual> {
    match target {
        AutomationTarget::TrackVolume { track_id } => {
            if *track_id == project.master_bus_track_id || rendered_nodes.contains(track_id) {
                None
            } else {
                Some(LaneResidual::BusTrack)
            }
        }
        AutomationTarget::SendGain { edge_id, .. } => {
            if rendered_edges.contains(edge_id) {
                None
            } else {
                Some(LaneResidual::PrunedEdge)
            }
        }
        AutomationTarget::TrackPan { track_id } => {
            if *track_id == project.master_bus_track_id || rendered_nodes.contains(track_id) {
                None
            } else {
                Some(LaneResidual::BusTrack)
            }
        }
        AutomationTarget::MidiCc {
            track_id,
            controller,
            ..
        } => {
            if !source_nodes.contains(track_id) {
                Some(LaneResidual::BusTrack)
            } else if project
                .tracks
                .get(track_id)
                .is_some_and(|track| track_supports_midi_cc(track, *controller))
            {
                // SFZ 与外部插件轨消费全部 CC；yeban-folk 消费 CC1/2/5/11/20/64/68/74；
                // yeban-modal 消费 CC11/64；内置 PolySynth 消费 CC1/11/64/71/74；
                // 音频轨、鼓机轨或未支持的 CC 仍如实报告 MidiCcInert。
                None
            } else {
                Some(LaneResidual::MidiCcInert)
            }
        }
        AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            ..
        } => {
            if rendered_nodes.contains(track_id) && device_param_lane_is_applicable(project, target)
            {
                None
            } else if project
                .tracks
                .get(track_id)
                .and_then(|track| track.devices.get(*slot_index))
                .is_some_and(|device| device.bypassed)
            {
                // 旁路的通道条效果器参数本身有落点，真实原因是 bypass，
                // 不得误报 deviceParamNotChannelStrip。
                Some(LaneResidual::DeviceBypassed)
            } else {
                Some(LaneResidual::DeviceParamNotChannelStrip)
            }
        }
        AutomationTarget::Macro {
            track_id,
            macro_index,
        } => {
            if macro_lane_lands(
                project,
                *track_id,
                *macro_index,
                source_nodes,
                rendered_edges,
                rendered_nodes,
            ) {
                None
            } else {
                Some(LaneResidual::Macro)
            }
        }
    }
}

/// 递归判定一条 `Macro` 节点的所有映射是否均落到可执行叶子目标（防环，上限 `MAX_MACRO_CASCADE_DEPTH`）。
#[allow(clippy::too_many_arguments)]
fn macro_lane_lands_recursive(
    project: &YebanProjectV1,
    track_id: EntityId,
    macro_index: usize,
    source_nodes: &[EntityId],
    rendered_edges: &[EntityId],
    rendered_nodes: &[EntityId],
    visiting: &mut BTreeSet<AutomationTarget>,
    depth_remaining: usize,
) -> bool {
    let track = some_or_return!(project.tracks.get(&track_id), false);
    let macro_parameter = some_or_return!(track.macros.get(macro_index), false);
    if macro_parameter.mappings.is_empty() {
        return false;
    }
    macro_parameter.mappings.iter().all(|mapping| {
        let target = mapping.target;
        if !visiting.insert(target) {
            return false;
        }
        let lands = match target {
            AutomationTarget::Macro {
                track_id: dst_track,
                macro_index: dst_macro,
            } => {
                depth_remaining > 0
                    && macro_lane_lands_recursive(
                        project,
                        dst_track,
                        dst_macro,
                        source_nodes,
                        rendered_edges,
                        rendered_nodes,
                        visiting,
                        depth_remaining - 1,
                    )
            }
            _ => unsupported_lane_reason(
                project,
                &target,
                source_nodes,
                rendered_edges,
                rendered_nodes,
            )
            .is_none(),
        };
        visiting.remove(&target);
        lands
    })
}

/// 一条 `Macro` 泳道是否**真的会落点**（任务单 `#297` 的唯一判定；支持 `Macro -> Macro` 防环级联）。
fn macro_lane_lands(
    project: &YebanProjectV1,
    track_id: EntityId,
    macro_index: usize,
    source_nodes: &[EntityId],
    rendered_edges: &[EntityId],
    rendered_nodes: &[EntityId],
) -> bool {
    let mut visiting = BTreeSet::new();
    visiting.insert(AutomationTarget::Macro {
        track_id,
        macro_index,
    });
    macro_lane_lands_recursive(
        project,
        track_id,
        macro_index,
        source_nodes,
        rendered_edges,
        rendered_nodes,
        &mut visiting,
        MAX_MACRO_CASCADE_DEPTH,
    )
}

/// 一条音轨上的**设备参数**自动化（`AutomationTarget::DeviceParam`）。
#[derive(Clone, Debug)]
pub struct DeviceParamAutomation {
    /// 被自动化的目标（永远是 `DeviceParam`）。
    target: AutomationTarget,
    /// 目标所属音轨（`target.track_id()` 的只读副本）。
    track_id: EntityId,
    /// 是否**有落点**（名字/来源设备/序数都对得上）；`false` ⇒ 恒等。
    applicable: bool,
    /// 参数名**原文**（读数用）。
    param_name: String,
    /// 这条泳道改的是**哪个插入器件字段**（没有落点时为 `None`）。
    field: Option<DeviceParamField>,
    /// 该字段的静态值（与器件拿到的投影参数同源，已按器件钳制；开关是 `0.0`/`1.0`）。
    static_value: f32,
    /// 曲线是否**处处**等于静态值（或本就没有落点）⇒ 恒等快路径。
    identity: bool,
    /// 预编译的目标泳道（构造期已完成目标对账与排序，顺序求值 O(1) 均摊）。
    compiled_lane: CompiledAutomationLane,
    /// 工程速度表（tick ↔ 帧；空表 = 恒定 `project.bpm`，与接线前逐位相同）。
    tempo: TempoMap,
    /// 采样率。
    sample_rate: u32,
    /// 泳道是否可求值（有点且 `read_enabled`）。
    evaluable: bool,
    /// 泳道的点数（读数用）。
    points: usize,
    /// 映射到本目标的宏级联（`#297`；空 = 没有 `Macro` 泳道映射到它）。
    macro_cascade: MacroCascade,
    /// 已被求值的块数（只统计非恒等路径）。
    blocks: u64,
    /// 最近一次块级输出值（连续字段已施加 5 ms 一阶平滑；开关/离散字段直通）。
    last_value: Option<f32>,
    /// 最近一次求值对应的起始帧（用于按子块跨度计算 5 ms 一阶平滑系数）。
    last_frame: Option<u64>,
    /// 5 ms 一阶平滑时间常数（采样点数，`0.005 * sample_rate`）。
    smooth_tau_samples: f32,
    /// 是否为离散开关/枚举/整型索引字段（此类字段直接跳变，不做连续插值平滑）。
    is_discrete: bool,
}

impl DeviceParamAutomation {
    /// 构造一条设备参数自动化求值器。
    #[must_use]
    pub fn new(
        project: &YebanProjectV1,
        track_id: EntityId,
        slot_index: usize,
        param_index: usize,
        sample_rate: u32,
    ) -> Self {
        let target = AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        };
        let macro_cascade = MacroCascade::for_target(project, &target);
        Self::with_macro_cascade(
            project,
            track_id,
            slot_index,
            param_index,
            sample_rate,
            macro_cascade,
        )
    }

    /// 复用已建好的全工程宏级联索引构造设备参数自动化求值器。
    #[must_use]
    pub fn new_with_macro_index(
        project: &YebanProjectV1,
        track_id: EntityId,
        slot_index: usize,
        param_index: usize,
        sample_rate: u32,
        macro_index: &BTreeMap<AutomationTarget, MacroCascade>,
    ) -> Self {
        let target = AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        };
        let macro_cascade = macro_index.get(&target).cloned().unwrap_or_default();
        Self::with_macro_cascade(
            project,
            track_id,
            slot_index,
            param_index,
            sample_rate,
            macro_cascade,
        )
    }

    fn with_macro_cascade(
        project: &YebanProjectV1,
        track_id: EntityId,
        slot_index: usize,
        param_index: usize,
        sample_rate: u32,
        macro_cascade: MacroCascade,
    ) -> Self {
        let target = AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        };
        let resolved = applicable_device_param(project, track_id, slot_index, param_index);
        let current_device_id = resolved.as_ref().map(|(_, device_id, _, _)| *device_id);
        let applicable = resolved.is_some();
        let (param_name, field, static_value) = resolved.map_or_else(
            || (String::new(), None, 0.0),
            |(name, _device_id, field, static_value)| (name, Some(field), static_value),
        );
        // ISS-MXUJ3ZM4-4BEE55: ignore dangling DeviceParam lanes whose bound_device_id no longer matches the slot.
        let lane = project.automation_lane(&target).filter(|lane| {
            lane.bound_device_id
                .is_none_or(|bound| current_device_id == Some(bound))
        });
        let (evaluable, points, curve_identity) = match lane {
            None => (false, 0, true),
            Some(lane) if !lane.read_enabled => (false, lane.points.len(), true),
            Some(lane) if lane.points.is_empty() => (false, 0, true),
            Some(lane) => {
                let identity = match field {
                    Some(field) => lane.points.values().all(|point| {
                        field.sanitise(point.value).to_bits() == static_value.to_bits()
                    }),
                    None => true,
                };
                (true, lane.points.len(), identity)
            }
        };
        let compiled_lane = CompiledAutomationLane::from_project(project, &target);
        let identity = !applicable || (curve_identity && macro_cascade.is_zero());
        let evaluable = evaluable || macro_cascade.has_sources();
        let points = points + macro_cascade.points();
        let is_discrete = is_discrete_param_name(&param_name);
        Self {
            target,
            track_id,
            applicable,
            param_name,
            field,
            static_value,
            identity,
            compiled_lane,
            tempo: project.tempo(),
            sample_rate,
            evaluable,
            points,
            macro_cascade,
            blocks: 0,
            last_value: None,
            last_frame: None,
            smooth_tau_samples: (0.005 * (sample_rate.max(1) as f32)).max(1.0),
            is_discrete,
        }
    }

    /// 目标（永远是 `DeviceParam`）。
    #[must_use]
    pub const fn target(&self) -> AutomationTarget {
        self.target
    }

    /// 目标所属音轨。
    #[must_use]
    pub const fn track_id(&self) -> EntityId {
        self.track_id
    }

    /// 是否有落点（名字 ∈ [`APPLIED_DEVICE_PARAM_NAMES`] 且指向对应器件族的来源设备）。
    #[must_use]
    pub const fn is_applicable(&self) -> bool {
        self.applicable
    }

    /// 参数名原文（没有落点时为 `""`）。
    #[must_use]
    pub fn param_name(&self) -> &str {
        &self.param_name
    }

    /// 这条泳道改的**插入器件字段**（没有落点时为 `None`）。
    #[must_use]
    pub const fn field(&self) -> Option<DeviceParamField> {
        self.field
    }

    /// 该字段的**静态值**（与器件拿到的投影参数同源；开关是 `0.0` / `1.0`）。
    #[must_use]
    pub const fn static_value(&self) -> f32 {
        self.static_value
    }

    /// 曲线是否**处处**等于静态值（或没有落点）⇒ 一个器件都不用实例化。
    #[must_use]
    pub const fn is_identity(&self) -> bool {
        self.identity
    }

    /// 泳道是否有可求值点（有点且 `read_enabled`）。
    #[must_use]
    pub const fn is_evaluable(&self) -> bool {
        self.evaluable
    }

    /// 泳道的点数。
    #[must_use]
    pub const fn points(&self) -> usize {
        self.points
    }

    /// 已被求值的块数（只统计非恒等路径）。
    #[must_use]
    pub const fn evaluated_blocks(&self) -> u64 {
        self.blocks
    }

    /// 最近一次块级曲线值（原生绝对值；开关是 `0.0` / `1.0`）；恒等路径不更新。
    #[must_use]
    pub const fn last_value(&self) -> Option<f32> {
        self.last_value
    }

    /// 复位到"全新构造"的状态（同一个 [`crate::render::RenderPlan`] 连续执行时调用）。
    pub fn reset_for_execution(&mut self) {
        self.blocks = 0;
        self.last_value = None;
        self.last_frame = None;
        self.compiled_lane.reset();
        self.macro_cascade.reset();
    }

    /// 一块开始：求一次曲线值（**块边界**调用一次，⛔ 不是逐样本）。
    pub fn value_at_block(&mut self, first_frame: u64) -> Option<f32> {
        if self.identity {
            return None;
        }
        self.blocks = self.blocks.saturating_add(1);
        let tick = self
            .tempo
            .ticks_at_frame(first_frame, PPQ, self.sample_rate)
            .unwrap_or(0);
        let mut value = match self.compiled_lane.value_at(tick) {
            Some(value) if value.is_finite() => value,
            _ => self.static_value,
        };
        value += self.macro_cascade.offset_at(tick);
        if !value.is_finite() {
            value = self.static_value;
        }
        let smoothed = if self.is_discrete {
            value
        } else if let (Some(prev_val), Some(prev_frame)) = (self.last_value, self.last_frame) {
            if first_frame < prev_frame {
                value
            } else {
                let dt = first_frame - prev_frame;
                if dt == 0 {
                    prev_val
                } else {
                    let alpha = libm::expf(-(dt as f32) / self.smooth_tau_samples);
                    let next = value + alpha * (prev_val - value);
                    let eps = 1e-5 * value.abs().max(1.0);
                    if (next - value).abs() <= eps {
                        value
                    } else {
                        next
                    }
                }
            }
        } else {
            value
        };
        self.last_frame = Some(first_frame);
        self.last_value = Some(smoothed);
        Some(smoothed)
    }

    /// 块边界求值，且仅当与上一块值比特不同（或首块）时返回 `Some(value)`，
    /// 供渲染器在平段跳过重复的 `apply_device_params` 系数重算（逐位等价）。
    pub fn value_changed_at_block(&mut self, first_frame: u64) -> Option<f32> {
        let prev = self.last_value;
        let value = self.value_at_block(first_frame)?;
        if prev.map(f32::to_bits) == Some(value.to_bits()) {
            None
        } else {
            Some(value)
        }
    }
}

fn collect_macro_mapped_leaves(
    project: &YebanProjectV1,
    track_id: EntityId,
    macro_index: usize,
    visited: &mut Vec<(EntityId, usize)>,
    depth_remaining: usize,
    targets: &mut BTreeSet<AutomationTarget>,
) {
    let Some(macro_track) = project.tracks.get(&track_id) else {
        return;
    };
    let Some(macro_parameter) = macro_track.macros.get(macro_index) else {
        return;
    };
    for mapping in &macro_parameter.mappings {
        match mapping.target {
            AutomationTarget::Macro {
                track_id: dst_track,
                macro_index: dst_macro,
            } => {
                if depth_remaining == 0 || visited.contains(&(dst_track, dst_macro)) {
                    continue;
                }
                visited.push((dst_track, dst_macro));
                collect_macro_mapped_leaves(
                    project,
                    dst_track,
                    dst_macro,
                    visited,
                    depth_remaining - 1,
                    targets,
                );
                visited.pop();
            }
            leaf => {
                targets.insert(leaf);
            }
        }
    }
}

/// 工程里**被 `Macro` 泳道映射到的目标**（去重；支持 `Macro -> Macro` 多跳展开，`Macro` 目标本身除外）。
pub fn macro_mapped_targets(project: &YebanProjectV1) -> BTreeSet<AutomationTarget> {
    let mut targets = BTreeSet::new();
    let mut visited: Vec<(EntityId, usize)> = Vec::with_capacity(MAX_MACRO_CASCADE_DEPTH + 1);
    for track in project.tracks.values() {
        for lane_target in track.automation_lanes.keys() {
            let AutomationTarget::Macro {
                track_id,
                macro_index,
            } = lane_target
            else {
                continue;
            };
            visited.clear();
            visited.push((*track_id, *macro_index));
            collect_macro_mapped_leaves(
                project,
                *track_id,
                *macro_index,
                &mut visited,
                MAX_MACRO_CASCADE_DEPTH,
                &mut targets,
            );
        }
    }
    targets
}

/// 扫描工程里**全部** `DeviceParam` 泳道，按轨分组（按轨身份升序）。
#[must_use]
pub fn device_param_automations(
    project: &YebanProjectV1,
    sample_rate: u32,
) -> BTreeMap<EntityId, Vec<DeviceParamAutomation>> {
    let mut wanted: BTreeSet<(EntityId, usize, usize)> = BTreeSet::new();
    for (track_id, track) in &project.tracks {
        for target in track.automation_lanes.keys() {
            if let AutomationTarget::DeviceParam {
                slot_index,
                param_index,
                ..
            } = target
            {
                wanted.insert((*track_id, *slot_index, *param_index));
            }
        }
    }
    for target in macro_mapped_targets(project) {
        if let AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        } = target
        {
            wanted.insert((track_id, slot_index, param_index));
        }
    }
    let macro_index = if wanted.is_empty() {
        BTreeMap::new()
    } else {
        MacroCascade::index_for_project(project)
    };
    let mut out: BTreeMap<EntityId, Vec<DeviceParamAutomation>> = BTreeMap::new();
    for (track_id, slot_index, param_index) in wanted {
        out.entry(track_id)
            .or_default()
            .push(DeviceParamAutomation::new_with_macro_index(
                project,
                track_id,
                slot_index,
                param_index,
                sample_rate,
                &macro_index,
            ));
    }
    out
}

/// 需要**按器件族强制实例化**的轨（任务单 `#266` 的通道条 ＋ `#293` 的混响/卷积）。
#[must_use]
pub fn forced_insert_instances(
    automations: &BTreeMap<EntityId, Vec<DeviceParamAutomation>>,
) -> ForcedInsertInstances {
    let mut forced = ForcedInsertInstances::default();
    for (track_id, list) in automations {
        for automation in list.iter().filter(|automation| !automation.is_identity()) {
            let field = some_or_continue!(automation.field());
            match field.family() {
                DeviceParamFamily::Strip => {
                    forced.strip.insert(*track_id);
                }
                DeviceParamFamily::Saturation => {
                    forced.saturation.insert(*track_id);
                }
                DeviceParamFamily::Reverb => {
                    forced.reverb.insert(*track_id);
                }
                DeviceParamFamily::Convolution => {
                    forced.convolution.insert(*track_id);
                }
                DeviceParamFamily::Delay => {
                    forced.delay.insert(*track_id);
                }
                DeviceParamFamily::Limiter => {
                    forced.limiter.insert(*track_id);
                }
                DeviceParamFamily::Clipper => {
                    forced.clipper.insert(*track_id);
                }
                DeviceParamFamily::Transient => {
                    forced.transient.insert(*track_id);
                }
                DeviceParamFamily::Crusher => {
                    forced.crusher.insert(*track_id);
                }
                DeviceParamFamily::Noise => {
                    forced.noise.insert(*track_id);
                }
                DeviceParamFamily::SampleDelay => {
                    forced.sample_delay.insert(*track_id);
                }
                DeviceParamFamily::Modulation => {
                    forced.modulation.insert(*track_id);
                }
                DeviceParamFamily::AmpCab => {
                    forced.amp_cab.insert(*track_id);
                }
                DeviceParamFamily::MultibandComp => {
                    forced.multiband_comp.insert(*track_id);
                }
                DeviceParamFamily::DeEsser => {
                    forced.deesser.insert(*track_id);
                }
                DeviceParamFamily::VocalRider => {
                    forced.vocal_rider.insert(*track_id);
                }
                DeviceParamFamily::VocalShifter => {
                    forced.vocal_shifter.insert(*track_id);
                }
                DeviceParamFamily::Exciter => {
                    forced.exciter.insert(*track_id);
                }
                DeviceParamFamily::Gate => {
                    forced.gate.insert(*track_id);
                }
                DeviceParamFamily::Comb => {
                    forced.comb.insert(*track_id);
                }
            }
        }
    }
    forced
}

/// 需要**强制实例化通道条**的轨（`forced_insert_instances` 的 `strip` 族）。
#[must_use]
pub fn forced_strip_tracks(
    automations: &BTreeMap<EntityId, Vec<DeviceParamAutomation>>,
) -> BTreeSet<EntityId> {
    forced_insert_instances(automations).strip
}

/// 需要**强制实例化磁带饱和**的轨（`forced_insert_instances` 的 `saturation` 族）。
#[must_use]
pub fn forced_saturation_tracks(
    automations: &BTreeMap<EntityId, Vec<DeviceParamAutomation>>,
) -> BTreeSet<EntityId> {
    forced_insert_instances(automations).saturation
}

/// 一条 `DeviceParam` 泳道是否是**非恒等**的 `compressor_enabled` 开关（`#309`）。
#[must_use]
pub fn switches_compressor(automation: &DeviceParamAutomation) -> bool {
    !automation.is_identity()
        && matches!(
            automation.field(),
            Some(DeviceParamField::Strip(
                StripField::CompressorEnabled | StripField::DynEqMaxCutDb
            ))
        )
}

/// ⭐ 逐件＋侧链期 4：把工程里每条带 `lane_chains` 的轨投影成
#[must_use]
pub fn lane_key_layouts(
    project: &YebanProjectV1,
    sample_rate: u32,
) -> BTreeMap<EntityId, crate::render::LaneKeyLayout> {
    let mut out = BTreeMap::new();
    for (track_id, track) in &project.tracks {
        if track.lane_chains.is_empty() {
            continue;
        }
        let groups = track
            .lane_chains
            .iter()
            .map(|chain| chain.keys.clone())
            .collect();
        let armed_groups = track
            .lane_chains
            .iter()
            .map(|chain| {
                crate::inserts::InsertChain::from_devices(&chain.devices, sample_rate, project.bpm)
                    .compresses_statically()
            })
            .collect();
        out.insert(
            *track_id,
            crate::render::LaneKeyLayout {
                groups,
                armed_groups,
            },
        );
    }
    out
}

/// 会执行压缩的轨 = **静态投影会压缩** ∪ **有一条非恒等 `compressor_enabled` 泳道**。
#[must_use]
pub fn compressing_nodes_with_lanes(
    tracks: &BTreeMap<EntityId, TrackV3>,
    automations: &BTreeMap<EntityId, Vec<DeviceParamAutomation>>,
) -> BTreeSet<EntityId> {
    let mut nodes = crate::inserts::statically_compressing_nodes(tracks);
    for (track_id, list) in automations {
        if list.iter().any(switches_compressor) {
            nodes.insert(*track_id);
        }
    }
    nodes
}

/// 扫描工程里**全部** `SendGain` 泳道，给每条边构造一个求值器（按边身份升序）。
#[must_use]
pub fn send_gain_automations(
    project: &YebanProjectV1,
    sample_rate: u32,
) -> BTreeMap<EntityId, SendGainAutomation> {
    let mut wanted: BTreeSet<(EntityId, EntityId)> = BTreeSet::new();
    for (track_id, track) in &project.tracks {
        for target in track.automation_lanes.keys() {
            if let AutomationTarget::SendGain { edge_id, .. } = target {
                wanted.insert((*track_id, *edge_id));
            }
        }
    }
    for target in macro_mapped_targets(project) {
        if let AutomationTarget::SendGain { track_id, edge_id } = target {
            wanted.insert((track_id, edge_id));
        }
    }
    let macro_index = if wanted.is_empty() {
        BTreeMap::new()
    } else {
        MacroCascade::index_for_project(project)
    };
    let mut out = BTreeMap::new();
    for (track_id, edge_id) in wanted {
        out.insert(
            edge_id,
            SendGainAutomation::new_with_macro_index(
                project,
                track_id,
                edge_id,
                sample_rate,
                &macro_index,
            ),
        );
    }
    out
}

/// 扫描工程里**全部** `TrackPan` 泳道，给每条轨构造一个求值器（按轨身份升序）。
#[must_use]
pub fn pan_automations(
    project: &YebanProjectV1,
    sample_rate: u32,
) -> BTreeMap<EntityId, TrackPanAutomation> {
    let mut wanted: BTreeSet<EntityId> = BTreeSet::new();
    for (track_id, track) in &project.tracks {
        if track
            .automation_lanes
            .keys()
            .any(|target| matches!(target, AutomationTarget::TrackPan { .. }))
        {
            wanted.insert(*track_id);
        }
    }
    for target in macro_mapped_targets(project) {
        if let AutomationTarget::TrackPan { track_id } = target {
            wanted.insert(track_id);
        }
    }
    let macro_index = if wanted.is_empty() {
        BTreeMap::new()
    } else {
        MacroCascade::index_for_project(project)
    };
    let mut out = BTreeMap::new();
    for track_id in wanted {
        out.insert(
            track_id,
            TrackPanAutomation::new_with_macro_index(project, track_id, sample_rate, &macro_index),
        );
    }
    out
}

/// R55 换域：`db_to_linear(自动化 dB) / db_to_linear(静态 dB)`。///
#[must_use]
fn automation_ratio(automation_db: f32, static_gain: f32) -> f32 {
    if !automation_db.is_finite() || static_gain <= 0.0 {
        return 1.0;
    }
    let clamped_db = automation_db.clamp(-96.0, yeban_model::NOMINAL_GAIN_MAX_DB);
    let ratio = db_to_linear(clamped_db) / static_gain;
    if ratio.is_finite() { ratio } else { 1.0 }
}

/// 一条轨的内置乐器 `DeviceParam` 逐块求值器（离线渲染用：`cutoff_hz`/`resonance`/`drive`）。
#[derive(Clone, Debug)]
pub struct InstrumentParamProbe {
    lanes: Vec<InstrumentParamLane>,
    tempo: TempoMap,
    sample_rate: u32,
}

#[derive(Clone, Debug)]
struct InstrumentParamLane {
    param_name: String,
    lane: CompiledAutomationLane,
    last_value: Option<f32>,
}

impl InstrumentParamProbe {
    /// 扫描指定轨道上所有可由内置合成器逐块消费的 `DeviceParam` 自动化泳道。
    #[must_use]
    pub fn new(project: &YebanProjectV1, track_id: EntityId, sample_rate: u32) -> Self {
        let mut lanes = Vec::new();
        if let Some(track) = project.tracks.get(&track_id) {
            for (target, lane) in &track.automation_lanes {
                let AutomationTarget::DeviceParam {
                    track_id: tid,
                    slot_index,
                    param_index,
                } = *target
                else {
                    continue;
                };
                if tid != track_id || !lane.read_enabled || lane.points.is_empty() {
                    continue;
                }
                let Some((param_name, _device_id, _static_value)) =
                    applicable_instrument_device_param(project, tid, slot_index, param_index)
                else {
                    continue;
                };
                lanes.push(InstrumentParamLane {
                    param_name,
                    lane: CompiledAutomationLane::from_lane(lane),
                    last_value: None,
                });
            }
        }
        Self {
            lanes,
            tempo: project.tempo(),
            sample_rate,
        }
    }

    /// 是否不存在任何可应用的内置乐器参数泳道。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lanes.is_empty()
    }

    /// 在 `first_frame` 处求值并向回调推送发生变化的 `(param_name, value)`。
    pub fn apply_changes_at(&mut self, first_frame: u64, mut apply: impl FnMut(&str, f32)) {
        if self.lanes.is_empty() {
            return;
        }
        let tick = self
            .tempo
            .ticks_at_frame(first_frame, PPQ, self.sample_rate)
            .unwrap_or(0);
        for lane in &mut self.lanes {
            let Some(value) = lane.lane.value_at(tick) else {
                continue;
            };
            if !value.is_finite() {
                continue;
            }
            if lane
                .last_value
                .is_none_or(|prev| prev.to_bits() != value.to_bits())
            {
                lane.last_value = Some(value);
                apply(&lane.param_name, value);
            }
        }
    }

    /// 重置上次下发值缓存（用于 `seek_to` 后强制重算）。
    pub fn reset_cache(&mut self) {
        for lane in &mut self.lanes {
            lane.last_value = None;
        }
    }
}

/// 一条轨的 **MIDI CC 求值器**：把 `MidiCc` 泳道折算成**逐块**的 `[u8; 128]` 表。
#[derive(Clone, Debug)]
pub struct CcProbe {
    /// 每个被自动化的控制器一项（按控制器号升序 ⇒ 逐块求值顺序确定）。
    lanes: Vec<CcLane>,
    /// 预展开的乐器 `set_ccN` 初值表（种子层）；`None` = 未注入或空表。
    seed_table: Option<[u8; 128]>,
    /// 工程速度表（tick ↔ 帧；空表 = 恒定 `project.bpm`）。
    tempo: TempoMap,
    /// 采样率。
    sample_rate: u32,
    /// 已被求值的块数（读数用）。
    blocks: u64,
}

/// [`CcProbe`] 里的一路控制器。
#[derive(Clone, Debug)]
struct CcLane {
    /// 控制器号（恒 `0..=127`）。
    controller: u8,
    /// 该控制器的预编译泳道（`read_enabled == false` 或空泳道 ⇒ `None`；单调游标 O(1) 均摊）。
    lane: Option<CompiledAutomationLane>,
    /// 映射到本目标的宏级联（与 `TrackVolume` 共用同一份实现）。
    cascade: MacroCascade,
}

impl CcProbe {
    /// 扫描一条轨的 `MidiCc` 泳道。
    #[must_use]
    pub fn new(project: &YebanProjectV1, track_id: EntityId, sample_rate: u32) -> Self {
        let mut lanes = Vec::new();
        let mut macro_index: Option<BTreeMap<AutomationTarget, MacroCascade>> = None;
        if let Some(track) = project.tracks.get(&track_id) {
            for (target, lane) in &track.automation_lanes {
                let AutomationTarget::MidiCc { controller, .. } = target else {
                    continue;
                };
                if *controller > 127 {
                    continue;
                }
                let cascade = macro_index
                    .get_or_insert_with(|| MacroCascade::index_for_project(project))
                    .get(target)
                    .cloned()
                    .unwrap_or_default();
                let lane = if lane.read_enabled && !lane.points.is_empty() {
                    Some(CompiledAutomationLane::from_lane(lane))
                } else {
                    None
                };
                if lane.is_none() && cascade.is_zero() {
                    continue;
                }
                lanes.push(CcLane {
                    controller: *controller,
                    lane,
                    cascade,
                });
            }
        }
        lanes.sort_by_key(|lane| lane.controller);
        Self {
            lanes,
            seed_table: None,
            tempo: project.tempo(),
            sample_rate,
            blocks: 0,
        }
    }

    /// 注入乐器自带的 `set_ccN` 初值表作探针**底层**（路线 a 的离线播种）。
    #[must_use]
    pub fn with_seeds(mut self, seeds: CcSeedTable) -> Self {
        if !seeds.is_empty() {
            let mut table = [0u8; 128];
            seeds.for_each(|cc, value| table[usize::from(cc)] = value);
            self.seed_table = Some(table);
        }
        self
    }

    /// 本轨是否**没有**任何 CC 来源（泳道与种子都空 ⇒ 调用方走不带探针的快路径）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lanes.is_empty() && self.seed_table.is_none()
    }

    /// 被自动化的控制器个数（读数用）。
    #[must_use]
    pub fn controllers(&self) -> usize {
        self.lanes.len()
    }

    /// 枚举本探针中实际存在自动化/调制泳道的 MIDI CC 控制器编号（不含未自动化的零值占位项）。
    pub fn active_controllers(&self) -> impl Iterator<Item = u8> + '_ {
        self.lanes.iter().map(|lane| lane.controller)
    }

    /// 已被求值的块数（读数用）。
    #[must_use]
    pub fn blocks(&self) -> u64 {
        self.blocks
    }

    /// 取 `first_frame` 所在块的 128 项 CC 表。
    pub fn table_at(&mut self, first_frame: u64) -> Option<[u8; 128]> {
        if self.is_empty() {
            return None;
        }
        self.blocks = self.blocks.saturating_add(1);
        let tick = self
            .tempo
            .ticks_at_frame(first_frame, PPQ, self.sample_rate)
            .unwrap_or(0);
        let mut table = self.seed_table.unwrap_or([0u8; 128]);
        for lane in &mut self.lanes {
            let base = lane.lane.as_mut().and_then(|curve| curve.value_at(tick));
            let offset = lane.cascade.offset_at(tick);
            let value = match base {
                Some(value) => value + offset,
                None if lane.cascade.is_zero() => 0.0,
                None => offset,
            };
            let clamped = if value.is_finite() {
                value.round().clamp(0.0, 127.0)
            } else {
                0.0
            };
            table[usize::from(lane.controller)] = clamped as u8;
        }
        Some(table)
    }
}

/// 判断设备参数名是否属于离散开关/枚举/整型索引字段（不做连续 5 ms 平滑）。
fn is_discrete_param_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("enabled")
        || lower.contains("bypass")
        || lower.contains("invert")
        || lower.contains("polarity")
        || lower.contains("swap")
        || lower.contains("ping_pong")
        || lower.contains("pingpong")
        || lower.contains("sync")
        || lower.contains("mode")
        || lower.contains("model")
        || lower.contains("kind")
        || lower.contains("type")
        || lower.contains("auto_makeup")
        || lower.contains("upward")
        || lower.contains("division")
        || lower.contains("samples")
}

#[cfg(test)]
mod macro_cascade_chain_tests {
    use super::*;
    use std::collections::BTreeMap;
    use yeban_model::{
        AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, CurveType,
        EntityId, MacroMapping, MacroParameter, SampleRate, TrackKind, TrackV3, YebanProjectV1,
    };

    #[test]
    fn macro_to_macro_cascade_and_cycle_guard() {
        let mut project = YebanProjectV1::default();
        project.audio_config.sample_rate = SampleRate::Hz48000;
        let track_id = EntityId::new();
        let mut track = TrackV3 {
            id: track_id,
            name: "Lead".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };

        let vol_target = AutomationTarget::TrackVolume { track_id };
        let m0_target = AutomationTarget::Macro {
            track_id,
            macro_index: 0,
        };
        let m1_target = AutomationTarget::Macro {
            track_id,
            macro_index: 1,
        };

        // Macro 0 -> Macro 1 (depth 0.5) -> TrackVolume (depth -6.0 dB), plus cycle Macro 1 -> Macro 0
        track.macros.push(MacroParameter {
            name: "M0".to_owned(),
            value: 0.0,
            mappings: vec![MacroMapping {
                target: m1_target,
                depth: 0.5,
            }],
        });
        track.macros.push(MacroParameter {
            name: "M1".to_owned(),
            value: 0.0,
            mappings: vec![
                MacroMapping {
                    target: vol_target,
                    depth: -6.0,
                },
                MacroMapping {
                    target: m0_target,
                    depth: 0.25,
                },
            ],
        });

        let pt_id = EntityId::new();
        let mut points = BTreeMap::new();
        points.insert(
            pt_id,
            AutomationPoint {
                id: pt_id,
                tick: 0,
                value: 0.8,
                curve: CurveType::Linear,
            },
        );
        track.automation_lanes.insert(
            m0_target,
            AutomationLane {
                target: m0_target,
                domain: None,
                bound_device_id: None,
                points,
                read_enabled: true,
                write_mode: AutomationWriteMode::Off,
            },
        );
        project.tracks.insert(track_id, track);

        let mut index = MacroCascade::index_for_project(&project);
        let cascade = index
            .get_mut(&vol_target)
            .expect("Macro 0 -> Macro 1 -> TrackVolume should cascade");
        // Expected offset: 0.8 * (0.5 * -6.0) = -2.4 dB
        let offset = cascade.offset_at(0);
        assert!((offset - (-2.4)).abs() < 1e-5, "got {offset}");

        let mapped = macro_mapped_targets(&project);
        assert!(mapped.contains(&vol_target));
    }

    #[test]
    fn mod_sources_and_track_gain_modulation_are_deterministic() {
        let lfo = ModSource::Lfo {
            waveform: ModWaveform::Sine,
            rate_hz: 1.0,
            phase: 0.0,
        };
        assert!(eval_mod_source_at(&lfo, 0.0).abs() < 1e-5);
        assert!((eval_mod_source_at(&lfo, 0.25) - 1.0).abs() < 1e-5);
        assert!((eval_mod_source_at(&lfo, 0.75) - (-1.0)).abs() < 1e-5);

        let snh = ModSource::RandomSnh {
            rate_hz: 2.0,
            seed: 42,
        };
        let v0 = eval_mod_source_at(&snh, 0.1);
        let v1 = eval_mod_source_at(&snh, 0.4);
        assert_eq!(v0, v1, "RandomSnh must hold within the same step");
        assert!((-1.0..=1.0).contains(&v0));

        let env = eval_env_follower_samples(&[0.0, 1.0, 1.0, 0.0, 0.0], 1000, 1.0, 10.0);
        assert_eq!(env.len(), 5);
        assert!(env[1] > env[0] && env[2] > env[1]);
        assert!(env[4] < env[2]);

        let mut project = yeban_model::samples::default_project();
        let track_id = EntityId::new();
        let track = TrackV3 {
            id: track_id,
            volume_db: 0.0,
            ..TrackV3::default()
        };
        project.tracks.insert(track_id, track);
        let target = AutomationTarget::TrackVolume { track_id };
        project.mod_routes.push(ModRoute {
            id: EntityId::new(),
            source: lfo,
            target,
            depth: -6.0,
            enabled: true,
        });
        let mut auto = TrackGainAutomation::new(&project, track_id, 48_000);
        assert!(!auto.is_identity());
        // At 120 BPM, tick 480 = 0.25s -> sin(2*pi*0.25) = 1.0 -> -6.0 dB.
        let db = auto.composed_db_at(480).expect("modulated db");
        assert!((db - (-6.0)).abs() < 1e-4, "got {db}");
    }
}
