//! 离线导出里的**音量 / 发送增益 / 声相自动化**：目标求值 → 乘子或声相位置 → 5 ms
//! 平滑 [ARCH-DSP-001]。
//!
//! ## 这一层只做三件事
//!
//! 1. **求值**：每块（[`AUTOMATION_BLOCK_SIZE`] = 128 帧）调一次模型层的**唯一入口**
//!    [`YebanProjectV1::automation_value_at`]（目标对账 + `read_enabled` 闸 + 分段曲线
//!    插值都在那边，本模块**不**复制任何插值）；
//! 2. **平滑**：复用 `yeban_dsp::smoothing::ParamSmoother`（规范时间常数 5 ms），
//!    块内逐样本走一阶低通 —— 所以导出的不是监听侧 60 Hz 的 16.7 ms 阶梯，
//!    块级目标 + 样本级平滑是 S1 口径；
//! 3. **换域**（R55）：自动化值是 **dB**，而源输出已经含静态推子
//!    `db_to_linear(track.volume_db)`，因此这里给出的是**乘子**
//!    `db_to_linear(自动化 dB) / db_to_linear(track.volume_db)`。
//!    ⭐ 这就是“自动化遮蔽静态值”：有自动化值时用自动化值，静态值被除掉
//!    （`static × (auto / static) = auto`）；无自动化值时 `is_identity` 为真，
//!    整段跳过、静态值原样起作用。
//!    ⛔ 分母**不是** `mute`/`solo` 之后的轨增益（那个在静音时是 `0.0`）：
//!    把它当分母会除零，或者把静音轨“复活”。
//!    ⚠ **声相不走 R55**：它的值域是位置（`-1 ..= 1`），平滑的是位置本身，乘的是
//!    [`centered_pan_gains`] 给出的**绝对**左右增益（见 [`TrackPanAutomation`]）。
//!
//! ## 恒等快路径（一个样本都不碰）
//!
//! 没有泳道、`read_enabled == false`、泳道没有点，或者**每个点的值都等于静态值**
//! （音量/发送比的是线性增益的位型，声相比的是位置的位型，设备参数比的是**钳制后**
//! 的 dB 位型）⇒ `is_identity` 为真，整段跳过。
//! 这与 `crates/yeban-engine/src/param.rs` 的“整段跳过”是同一口径：不是乘 `1.0`
//! （那会动 `-0.0` 的符号与次正规位型），而是**一条样本都不读不写**。
//!
//! ## 为什么求值器是一个“只含本轨的模型工程”
//!
//! 源的 trait 对象要求 `'static`（[`crate::render::AudioSource`]），而离线导出的工程
//! 是借来的；把 `&YebanProjectV1` 塞进源会逼着整条渲染链加生命周期参数。这里存一份
//! **只含本轨（及其泳道）的最小工程**，每块对它调**同一个** `automation_value_at`。
//! 求值语义没有第二份：泳道数据是构造期从原工程克隆的，之后只读。
//!
//! ## 边界（本模块没有证明什么）
//!
//! - 只接 [`AutomationTarget::TrackVolume`]（含主总线）、[`AutomationTarget::SendGain`]、
//!   [`AutomationTarget::TrackPan`] 与 [`AutomationTarget::DeviceParam`] 里**插入链能改的
//!   标量字段**（[`APPLIED_DEVICE_PARAM_NAMES`]：143 个拼写 = 86 个字段，含别名；
//!   通道条 35（17 增益/EQ/滤波 ＋ 8 压缩 ＋ 1 低切 ＋ 5 动态 EQ ＋ 1 宽度 ＋ 1 mono-maker ＋ 2 ms_mid）＋ 磁带饱和 10 ＋ Freeverb 6 ＋ 卷积标量 4 ＋ 延迟 9 ＋ 限制器 5 ＋ 软削波 5 ＋ 瞬态塑形 2 ＋ 比特碾碎 3 ＋ 噪声源 5 ＋ 采样延迟 2）；**卷积
//!   IR 形状**（`conv_ir_decay*` / `conv_ir_seed` / `conv_ir_stereo`）如实登记（⛔ 不冒充已支持）；
//!   ⭐ `#304` 起**压缩 8 字段**也在这张表里（`compressor_enabled` + 7 个标量），
//!   静态投影与自动化因此读**同一张**名字表；
//! - `#297` 起 [`AutomationTarget::Macro`] **接上了离线渲染**，口径是
//!   `目标当前值 + depth × macro_value`（`depth` 是目标单位的振幅）。只有**存在
//!   `Macro` 泳道**时才做动态级联：没有宏泳道的静态宏不参与渲染（`yeban_set_macro`
//!   已经把级联物化进目标泳道，再算一次就是双计）。⚠ 若同一个宏**既有** `Macro`
//!   泳道、又已被 `set_macro` 物化，目标泳道上的两个确定性 `macro-cascade:` 点
//!   是**唯一**来源：`MacroCascade` 按同一身份公式跳过该映射，⛔ 不再叠加；
//! - 设备参数自动化的形状**不同**（任务单 `#266`）：它改的是**器件参数**、要重算系数
//!   ⇒ 只在**块边界**调 [`crate::inserts::InsertRuntime::apply_device_params`]，
//!   ⛔ 不逐样本平滑，也 ⛔ 不乘样本；单位是**原生绝对值**（`_db` = dB、`_hz` = Hz、
//!   秒 = 秒、开关 `0.0`/`1.0`），没有 R55 换域；混响/卷积的 128 帧块边界改参数
//!   **没有平滑**（与既有 `DeviceParam` 同一条纪律）⇒ 本模块只保证“字节变了 ＋
//!   分段读数”，⛔ 不证听感；
//! - 主总线的第二个站点在调用方（主总线没有源，它的 `volume_db` 在源侧无法表达）；
//! - 发送量的落点在 [`crate::render::RenderPlan`] 的**入边归约**里（见
//!   [`SendGainAutomation`]）：它乘的是该边的**静态增益**，与源节点的 `TrackVolume`
//!   是两个不同的站点，互不叠加；
//! - 声相（[`TrackPanAutomation`]）的落点在调用方的**逐轨源输出之后**：调用方必须在
//!   非恒等时把源侧静态声相关掉（`pan = 0` ⇒ `(1, 1)`），否则会乘两次 —— 本模块只
//!   提供那个乘子，⛔ 不替调用方改源；
//! - 没有把“自动化值”写回快照或模型：这是**离线渲染的一次性读数**。

use std::collections::{BTreeMap, BTreeSet};

use yeban_dsp::channel_strip::ChannelStripParams;
use yeban_dsp::smoothing::ParamSmoother;
use yeban_engine::sfz_instrument::CcSeedTable;
use yeban_model::automation::CompiledAutomationLane;
use yeban_model::ids::macro_cascade_point_id;
use yeban_model::time_math::TempoMap;
use yeban_model::{AutomationLane, AutomationTarget, EntityId, PPQ, TrackV3, YebanProjectV1};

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
///
/// 这是 `tick → frame` 的**逆**方向：`frame * PPQ * bpm / (sample_rate * 60)`。
/// 用 `f64` 是因为 `bpm` 本身就是 `f64`，且块起点只用于**块级**求值 —— 一个块最多
/// 128 帧（2.7 ms @48 kHz）的量化误差，落在 S1 的“块级取一次”口径内。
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
///
/// 只由**存在的 `Macro` 泳道**产生，且该映射在目标泳道上**还没有**两个确定性
/// 物化点：`yeban_set_macro` 已经把级联**物化**进目标泳道，再算一次就是同一份
/// 映射**双计**。因此本类型只在“目标有一条映射到它的 `Macro` 泳道、而物化点
/// 尚未接管”时才非空。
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
///
/// 两个都在 ⇒ `yeban_set_macro` 已经把整条映射物化完，动态级联必须让位；
/// 只缺一个（手删/半写）⇒ 仍走动态路径，⛔ 不把半条物化当成完整真相。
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
///
/// 求值口径逐字照裁决：`获得值 = 目标静态值 + depth × macro_value`。
/// 同一目标被多条宏泳道映射时**相加**（每条映射都是独立的一路摆动）。
#[derive(Clone, Debug, Default)]
struct MacroCascade {
    /// 每一路映射的振幅与宏曲线。
    sources: Vec<MacroLaneSource>,
}

impl MacroCascade {
    /// 扫描工程里**全部 `Macro` 泳道**，收集映射到 `target` 的贡献。
    ///
    /// - 只认 `read_enabled` 且有点的宏泳道（关掉/空泳道 = 此刻没有宏值）；
    /// - ⭐ 该映射在目标泳道上已经有**两个**本宏确定性物化点时，跳过它：
    ///   `yeban_set_macro` 已经把这条映射写进目标泳道，动态路径再加一次就是双计；
    /// - 目标为 `Macro` 的映射**不在这里递归**：嵌套宏本切片不消费，判定侧
    ///   （[`unsupported_lane_reason`]）也把它报成 `macro`；
    /// - 只收集 `depth != 0.0` 的映射（`0.0` 的摆动恒为 0，收进来只会多一次乘法）。
    fn for_target(project: &YebanProjectV1, target: &AutomationTarget) -> Self {
        let mut sources = Vec::new();
        let target_lane = project.automation_lane(target);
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
                let macro_track = some_or_continue!(project.tracks.get(track_id));
                let macro_parameter = some_or_continue!(macro_track.macros.get(*macro_index));
                for (mapping_index, mapping) in macro_parameter.mappings.iter().enumerate() {
                    if mapping.target == *target
                        && !matches!(mapping.target, AutomationTarget::Macro { .. })
                        && mapping.depth != 0.0
                        && !mapping_is_materialised(
                            target_lane,
                            *track_id,
                            *macro_index,
                            mapping_index,
                        )
                    {
                        sources.push(MacroLaneSource {
                            depth: mapping.depth,
                            lane: CompiledAutomationLane::from_lane(lane),
                            point_count: lane.points.len(),
                            all_zero: lane.points.values().all(|point| point.value == 0.0),
                        });
                    }
                }
            }
        }
        Self { sources }
    }

    /// 这一目标上是否有宏级联（哪怕此刻所有点都是 0）。
    fn has_sources(&self) -> bool {
        !self.sources.is_empty()
    }

    /// 级联在 `tick` 处的偏移（**目标单位**）。
    fn offset_at(&mut self, tick: u64) -> f32 {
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
    fn reset(&mut self) {
        for source in &mut self.sources {
            source.lane.reset();
        }
    }

    /// 级联是否**处处**为 0（⇒ 目标可与没有宏泳道时逐位相同）。
    ///
    /// 分段插值在两端的点都为 0 时整段恒 0（边界是保持）⇒ 所有点都是 `0.0`
    /// 就是充要条件。
    fn is_zero(&self) -> bool {
        self.sources.iter().all(|source| source.all_zero)
    }

    /// 宏曲线上的点数（读数用）。
    fn points(&self) -> usize {
        self.sources.iter().map(|source| source.point_count).sum()
    }
}

/// 工程里是否有**可求值**的宏泳道映射到 `target`（任务单 `#297`）。
///
/// 调用方用它决定"目标自己没有泳道时还要不要挂自动化"（总线推子等）；
/// 扫描器共享的是同一个 [`MacroCascade`] 实现，⛔ 不各自再拼一份映射表。
#[must_use]
pub fn macro_cascade_reaches(project: &YebanProjectV1, target: &AutomationTarget) -> bool {
    MacroCascade::for_target(project, target).has_sources()
}

/// 目标在 `tick` 处的宏级联偏移（目标单位）与是否有宏级联（任务单 T-FIX-2012325）。
///
/// 与 [`macro_cascade_reaches`] 同一个 [`MacroCascade`] 实现、一次扫描：
/// 实时路径（`EngineHost::publish_automation`）用它把级联偏移叠进采样值，
/// 与离线 `composed_*_at` 同一条"泳道值＋偏移"口径；`bool` 位供声相钳制
/// （离线 `composed_pan_at` 只在有级联时钳到 `-1.0..=1.0`）与"无泳道但有级联
/// 时基值 = 静态值"的判定共用，⛔ 不各自再扫一遍映射表。
#[must_use]
pub fn macro_cascade_offset_at(
    project: &YebanProjectV1,
    target: &AutomationTarget,
    tick: u64,
) -> (f32, bool) {
    let mut cascade = MacroCascade::for_target(project, target);
    (cascade.offset_at(tick), cascade.has_sources())
}

/// 一条音轨的音量自动化（`TrackVolume`）。
///
/// 用法（两个导出共用）：
///
/// ```text
/// let mut automation = TrackGainAutomation::new(project, track_id, sample_rate);
/// if !automation.is_identity() {
///     automation.apply_ratio_block(&mut out, first_frame, frames, channels);
/// }
/// ```
///
/// `apply_ratio_block` 对 `out` 乘的是 **R55 比率**；对主总线还多一个
/// [`Self::apply_gain_block`]，它把静态主推子一起乘进来（主总线没有源可乘）。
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
    /// 已被求值的块数（读数用）。
    blocks: u64,
    /// 最近一次块级曲线值（dB）。
    last_db: Option<f32>,
}

impl TrackGainAutomation {
    /// 构造一条轨的音量自动化求值器。
    ///
    /// 没有泳道 / `read_enabled == false` / 空泳道 / 每个点的线性增益都等于静态推子
    /// ⇒ [`Self::is_identity`] 为真（调用方应整段跳过）。
    #[must_use]
    pub fn new(project: &YebanProjectV1, track_id: EntityId, sample_rate: u32) -> Self {
        Self::with_target(
            project,
            AutomationTarget::TrackVolume { track_id },
            track_id,
            sample_rate,
        )
    }

    /// 两个目标（`TrackVolume` / `SendGain`）**共用**的构造器。
    ///
    /// 唯一的差别是“静态值从哪里读”：`TrackVolume` 来自 `TrackV3::volume_db`，
    /// `SendGain` 来自 `RoutingEdge::gain_db`（`None` = 单位增益 = 0 dB）。求值、
    /// 平滑与恒等判定**没有**第二份实现 —— 这正是 [`SendGainAutomation`] 复用它的原因。
    fn with_target(
        project: &YebanProjectV1,
        target: AutomationTarget,
        track_id: EntityId,
        sample_rate: u32,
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
            // 本模块不构造其它目标；退回单位增益并让恒等快路径兜住。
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
        let macro_cascade = MacroCascade::for_target(project, &target);
        let (evaluable, points, lane_identity) = match lane {
            None => (false, 0, true),
            Some(lane) if !lane.read_enabled => (false, lane.points.len(), true),
            Some(lane) if lane.points.is_empty() => (false, 0, true),
            Some(lane) => {
                // “曲线值处处等于静态值”的充要条件：每个采样点上的**线性增益**都与
                // 静态推子逐位相同。分段插值在两端相等时整段恒定，边界是保持；
                // 因此只要所有点相等，整条曲线就处处相等。
                let identity = !target_exists
                    || lane
                        .points
                        .values()
                        .all(|point| db_to_linear(point.value).to_bits() == static_gain.to_bits());
                (target_exists, lane.points.len(), identity)
            }
        };
        // `#297`：宏级联是非恒等的一条独立来源 —— 即便目标自己没有泳道，
        // 只要有一条 `Macro` 泳道映射到它，曲线就不再处处等于静态值。
        // 全部宏点都是 0 时偏移恒 0 ⇒ 仍走恒等快路径（正对照的机械保证）。
        let identity = !target_exists || (lane_identity && macro_cascade.is_zero());
        let evaluable = target_exists && (evaluable || macro_cascade.has_sources());
        let points = points + macro_cascade.points();
        // 构造期完成目标对账与预编译（与 `YebanProjectV1::automation_value_at` 逐位一致），
        // 块循环里 O(1) 均摊游标求值，不再克隆最小工程或逐块线性扫 `BTreeMap`。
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
            blocks: 0,
            last_db: None,
        };
        // 首块的曲线值就是起点：不从这里“淡入”，否则 tick 0 处的自动化值会被
        // 5 ms 的上升沿改写（那是监听侧才需要的防咔嗒行为；离线母带从 0 帧开始，
        // 曲线在 0 帧的值就是作者写的值）。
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

    /// 本目标在 `tick` 处的**有效 dB**：目标泳道（若有）＋ 宏级联偏移。
    ///
    /// - 目标有可求值泳道 ⇒ 基值 = 泳道值；
    /// - 没有（无泳道 / 关掉 / 空泳道）但存在宏级联 ⇒ 基值 = 静态值；
    /// - 两者都没有 ⇒ `None`（下游走静态快路径）。
    fn composed_db_at(&mut self, tick: u64) -> Option<f32> {
        let lane_value = match self.compiled_lane.value_at(tick) {
            Some(value) if value.is_finite() => Some(value),
            _ => None,
        };
        let offset = self.macro_cascade.offset_at(tick);
        let value = match lane_value {
            Some(value) => value + offset,
            None if self.macro_cascade.has_sources() => self.static_db + offset,
            None => return None,
        };
        value.is_finite().then_some(value)
    }

    /// 复位到“全新构造”的状态（同一个计划连续执行时调用）。
    ///
    /// 重置游标、5 ms 平滑器与读数计数器。
    pub fn reset_for_execution(&mut self) {
        self.blocks = 0;
        self.last_db = None;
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
    ///
    /// 恒等 ⇒ **整段跳过**（一个样本都不碰）。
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
            for frame in 0..chunk {
                let gain = self.smoother.process();
                if gain == 1.0 {
                    continue;
                }
                for channel in 0..channels {
                    block[frame * channels + channel] *= gain;
                }
            }
            offset += chunk;
        }
    }

    /// 对**主总线**乘“静态主推子 × R55 比率”。
    ///
    /// 主总线没有源：它的静态增益在源侧无法表达，只能在执行之后乘。`base_gain` 是
    /// 调用方算好的静态主增益（`mute` 时传 `0.0`，与 MCP 的既有口径一致）。
    ///
    /// 恒等 ⇒ 只乘 `base_gain`（`1.0` 时一个样本都不碰，调用方也可以直接跳过）。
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
            for frame in 0..chunk {
                let gain = base_gain * self.smoother.process();
                if gain == 1.0 {
                    continue;
                }
                for channel in 0..channels {
                    block[frame * channels + channel] *= gain;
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
        // 唯一入口：目标对账 + `read_enabled` 闸 + 曲线插值都在模型层；
        // `#297` 的宏级联在同一处叠加（⛔ 没有第二份插值）。
        let target = match self.composed_db_at(tick) {
            Some(value) => {
                self.last_db = Some(value);
                automation_ratio(value, self.static_gain)
            }
            // 没有自动化值（也没有宏级联）⇒ 退回静态推子（比率 1.0）。
            None => 1.0,
        };
        self.smoother.set_target(target);
    }
}

/// 一条**发送边**的增益自动化（`AutomationTarget::SendGain`）。
///
/// ## 与 `TrackVolume` 的关系
///
/// 求值、5 ms 平滑、恒等快路径**全部**复用 [`TrackGainAutomation`]（同一个
/// `automation_value_at`、同一个 [`ParamSmoother`]、同一套“曲线处处等于静态值”判定）。
/// 本类型只多两件事：
///
/// 1. **静态值来自路由边**（`RoutingEdge::gain_db`，`None` = 单位增益 = 0 dB），
///    不是 `TrackV3::volume_db`；
/// 2. **落点在入边归约**（[`crate::render::RenderPlan`] 的 `render_node`）：把
///    “静态边增益 × R55 比率”逐样本加到目标节点缓冲，而不是乘在一个源的输出上。
///
/// ## 分母
///
/// 与 `TrackVolume` 同一条 R55 纪律：分母是**静态边增益**，⛔ 不是静音/独奏之后的
/// 增益。发送的源若被静音，源输出已经是 0，乘任何比率仍是 0 —— 不会被“复活”。
#[derive(Clone, Debug)]
pub struct SendGainAutomation {
    /// 共用核心（目标永远是 `SendGain`）。
    inner: TrackGainAutomation,
    /// 路由边身份（`inner.target` 的冗余只读副本，方便调用方与计划对账）。
    edge_id: EntityId,
}

impl SendGainAutomation {
    /// 构造一条发送边的求值器。
    ///
    /// 没有泳道 / `read_enabled == false` / 空泳道 / 每个点的线性增益都等于静态边增益
    /// ⇒ [`Self::is_identity`] 为真（调用方走原来的静态累加，一个样本都不多碰）。
    #[must_use]
    pub fn new(
        project: &YebanProjectV1,
        track_id: EntityId,
        edge_id: EntityId,
        sample_rate: u32,
    ) -> Self {
        Self {
            inner: TrackGainAutomation::with_target(
                project,
                AutomationTarget::SendGain { track_id, edge_id },
                track_id,
                sample_rate,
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
    ///
    /// 逐样本平滑（块级求值 + [`ParamSmoother`]）与 [`TrackGainAutomation::apply_gain_block`]
    /// 同一个形状；区别只是这里是 `dst += src * gain`，不是 `dst *= gain`。
    ///
    /// 恒等 ⇒ 走与没有自动化**逐位相同**的 [`crate::sum::accumulate_into`]。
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
            for frame in 0..chunk {
                let gain = base_gain * self.inner.smoother.process();
                for channel in 0..channels {
                    let index = offset * channels + frame * channels + channel;
                    dst[index] += src[index] * gain;
                }
            }
            offset += chunk;
        }
    }
}

/// **声相位置的恒等规则**：`pan == 0`（或非有限）⇒ `(1.0, 1.0)`，否则走调用方给的曲线。
///
/// 这条规则是静声相与声相自动化的**同一个**入口（`#255` 在两侧统一的就是它）：
/// - `crates/yeban-app/src/audio_clip.rs::track_pan_gains`（CLI）
/// - `crates/yeban-mcp/src/domain/render.rs::track_pan_gains`（MCP）
///
/// 都调本函数；于是 `pan == 0` 的“居中是**不衰减**”与 `pan != 0` 的等功率曲线
/// **只有一份实现**。⚠ 自动化曲线在中心附近同样按这条规则取值 ⇒ 同一 `pan` 值下，
/// 自动化给出的左右增益与静态轨逐位相同（乘法的结合次序可能差 ≤ 1 LSB）。
#[must_use]
pub fn centered_pan_gains<F>(pan: f32, curve: F) -> (f32, f32)
where
    F: Fn(f32) -> (f32, f32),
{
    if !pan.is_finite() || pan == 0.0 {
        (1.0, 1.0)
    } else {
        curve(pan)
    }
}

/// 一条音轨的**声相**自动化（`AutomationTarget::TrackPan`）。
///
/// ## 与 [`TrackGainAutomation`] 的关系
///
/// 求值入口、块大小（[`AUTOMATION_BLOCK_SIZE`] = 128 帧）、[`ParamSmoother`]（5 ms）
/// 与恒等快路径**同一套形状**；区别只有三点：
///
/// 1. **值域是声相位置**（`-1.0 ..= 1.0`），不是 dB ⇒ 没有 R55 的“比率”换域，
///    平滑器直接平滑**位置**；
/// 2. **每帧乘的是两个不同的增益**（左 / 右），曲线由调用方以闭包给出
///    （CLI 走 `yeban_engine::mixer::pan_gains`，MCP 走 `render::pan_gains`）——
///    本模块 ⛔ 不复制 `cos`/`sin`，也 ⛔ 不新增依赖；
/// 3. **落点是绝对增益**：调用方必须在非恒等时把源侧静态声相关掉（见模块文档末条），
///    本类型只负责“曲线值 → 平滑 → 左右乘子”。
///
/// ## 恒等快路径
///
/// 没有泳道、`read_enabled == false`、泳道没有点，或者**每个点的值都与静态 `pan` 逐位
/// 相同** ⇒ [`Self::is_identity`] 为真，调用方保持源侧静态声相、整段跳过。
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
    /// 已被求值的块数（读数用）。
    blocks: u64,
    /// 最近一次块级曲线值（声相位置）。
    last_pan: Option<f32>,
}

impl TrackPanAutomation {
    /// 构造一条轨的声相自动化求值器。
    ///
    /// 没有泳道 / `read_enabled == false` / 空泳道 / 每个点的值都等于静态 `pan`
    /// ⇒ [`Self::is_identity`] 为真（调用方应保持静态声相、整段跳过）。
    #[must_use]
    pub fn new(project: &YebanProjectV1, track_id: EntityId, sample_rate: u32) -> Self {
        let target = AutomationTarget::TrackPan { track_id };
        let static_pan = project.tracks.get(&track_id).map_or(0.0, |track| track.pan);
        let lane = project.automation_lane(&target);
        let macro_cascade = MacroCascade::for_target(project, &target);
        let (evaluable, points, lane_identity) = match lane {
            None => (false, 0, true),
            Some(lane) if !lane.read_enabled => (false, lane.points.len(), true),
            Some(lane) if lane.points.is_empty() => (false, 0, true),
            Some(lane) => {
                // 与 `TrackGainAutomation` 同一条充要条件：分段插值在两端相等时整段恒定，
                // 边界是保持 ⇒ 所有点逐位相等就等于整条曲线处处相等。
                let identity = lane
                    .points
                    .values()
                    .all(|point| point.value.to_bits() == static_pan.to_bits());
                (true, lane.points.len(), identity)
            }
        };
        // `#297`：宏级联是独立来源；全部宏点为 0 ⇒ 偏移恒 0，仍走恒等快路径。
        let identity = lane_identity && macro_cascade.is_zero();
        let evaluable = evaluable || macro_cascade.has_sources();
        let points = points + macro_cascade.points();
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
            blocks: 0,
            last_pan: None,
        };
        automation.snap_to_start();
        automation
    }

    /// 把平滑器直接置于 tick 0 的曲线值（构造与复位共用）。
    ///
    /// 非有限的静态/曲线值退回**居中**（`0.0`），保持平滑器状态干净。
    fn snap_to_start(&mut self) {
        if self.identity {
            return;
        }
        let start = self.composed_pan_at(0).unwrap_or(self.static_pan);
        self.smoother
            .snap_to(if start.is_finite() { start } else { 0.0 });
    }

    /// 本目标在 `tick` 处的**有效声相位置**：目标泳道（若有）＋ 宏级联偏移。
    ///
    /// 宏级联存在时把结果钳到 `-1.0..=1.0`（位置值域）；没有宏级联时与接线前
    /// 逐位相同（⛔ 不因为本单去钳一条既有泳道）。
    fn composed_pan_at(&mut self, tick: u64) -> Option<f32> {
        let lane_value = match self.compiled_lane.value_at(tick) {
            Some(value) if value.is_finite() => Some(value),
            _ => None,
        };
        let offset = self.macro_cascade.offset_at(tick);
        let value = match lane_value {
            Some(value) => value + offset,
            None if self.macro_cascade.has_sources() => self.static_pan + offset,
            None => return None,
        };
        if !value.is_finite() {
            return None;
        }
        if self.macro_cascade.has_sources() {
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
    ///
    /// 调用方前置条件：非恒等时源侧静态声相已被关掉（`pan = 0`），否则乘两次。
    ///
    /// `curve` 是该侧的**唯一**等功率曲线（`pan → (左, 右)`）；中心（`pan == 0`）
    /// 的“不衰减”由 [`centered_pan_gains`] 统一处理。恒等 ⇒ **整段跳过**。
    ///
    /// 声道口径与源侧静态声相**同一形状**：第 0 声道左、第 1 声道右，其余声道在
    /// 非中心时保持 0（源侧静态声相就是只写这两路）。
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
        if self.identity || channels == 0 {
            return;
        }
        let frames = frames.min(out.len() / channels);
        if frames == 0 {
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
                // 与源侧静态声相同口径：非中心时其余声道不参与。
                for channel in 2..channels {
                    block[base + channel] = 0.0;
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
        // 唯一入口：目标对账 + `read_enabled` 闸 + 曲线插值都在模型层；
        // `#297` 的宏级联在同一处叠加。
        let pan = match self.composed_pan_at(tick) {
            Some(value) => {
                self.last_pan = Some(value);
                value
            }
            // 此刻没有自动化值（也没有宏级联）⇒ 退回静态声相（源侧已被关掉，
            // 所以这里必须是静态位置，而不是居中）。
            None => self.static_pan,
        };
        self.smoother.set_target(pan);
    }
}

/// 本切片**真的会落点**的设备参数名（**含别名**，`143` 个拼写 = `86` 个字段）。
///
/// `#266` 只开 `output_gain_db`；`#267` 扩到**通道条那一整组**（27 拼写 / 14 字段）；
/// `#293` 再扩到 **Freeverb 的 4 个标量字段**（6 拼写）与**卷积混响的 4 个标量字段**
/// （8 拼写）；⭐ `#304` 扩到**压缩的 8 个字段**（14 拼写）；
/// 乒乓延迟（ADR-0061）扩到**延迟的 9 个字段**（15 拼写）；磁带饱和（ADR-0062）
/// 扩到**磁带的 4 个字段**（8 拼写）。
///
/// ⛔ 不是"白名单"：`crates/yeban-render/src/inserts.rs::is_supported_param` 的名字是
/// **静态投影**消费的全集（只多三个构造期 IR 形状名）；本表是**自动化**这一层接上的
/// 子集。判别处**只有一处** —— [`crate::inserts::DeviceParamField::from_name`]；
/// 本表是它的可读清单，两者由 `the_applied_names_and_the_field_table_agree` 双向钉住
/// （⛔ 不许只改一边）。
///
/// ## ⭐ `#304`：名字表只剩**一张**
///
/// `#303` 让静态投影执行压缩参数，但压缩 14 拼写只在 `inserts.rs` 的
/// `STRIP_COMPRESSOR_SPELLINGS` 里，而自动化走 `DeviceParamField::from_name` ——
/// **两张表并存**正是"静态支持被误读成自动化支持"的根源。`#304` 删掉那张独立表，
/// 把 14 拼写并进 [`crate::inserts::StripField::SPELLINGS`] ⇒ 静态投影与自动化
/// 读**同一组名字**；`is_supported_param` 与 `from_name` 从此只在三个构造期 IR
/// 形状名上不同。
///
/// ## 为什么**是**这些
///
/// - 53 个通道条拼写对应 [`crate::inserts::StripField`] 的 28 个字段
///   （14 增益/EQ/滤波 ＋ 8 压缩 ＋ 1 低切 ＋ 3 动态 EQ ＋ 1 宽度 ＋ 1 mono-maker）；
/// - 9 个混响拼写对应 [`crate::inserts::ReverbField`] 的 6 个字段
///   （`reverb_size` / `reverb_damp` / `reverb_wet`(＋`_mix`) / `reverb_predelay`(＋`_s`) /
///   `reverb_kind` / `reverb_decay_s`(＋`reverb_decay`)）；
/// - 8 个卷积拼写对应 [`crate::inserts::ConvolutionField`] 的 4 个字段
///   （`conv_predelay*` / `conv_dry` / `conv_wet`(＋`_mix`) / `conv_ir_gain*`）；
/// - 15 个延迟拼写对应 [`crate::inserts::DelayField`] 的 9 个字段
///   （`delay_time*` / `delay_feedback` / `delay_mix` / `delay_damp` / `delay_ping_pong` /
///   `delay_sync*`）；
/// - 20 个磁带拼写对应 [`crate::inserts::TapeField`] 的 10 个字段
///   （`tape_drive` / `tape_mix` / `tape_trim_db` / `tape_hf_hz` / `tape_asym` /
///   `tape_wow_rate_hz` / `tape_wow_depth_ms` / `tape_flutter_rate_hz` /
///   `tape_flutter_depth_ms` / `tape_seed`，各＋`saturation_*` 别名）。
/// - 4 个采样延迟拼写对应 [`crate::inserts::SampleDelayField`] 的 2 个字段
///   （`sample_delay_samples`（＋`sample_delay`） / `sample_delay_invert`（＋`sample_delay_polarity_invert`）；
///   手动相位对齐第一层，块边界改运行参数，器件按满上限容量读延迟线）。
///
/// 六者与静态投影**同一张拼写表** ⇒ 一条泳道改的正是静态投影会交给对应器件
/// `set_params` 的那个字段。
///
/// ## 为什么**不**是别的名字
///
/// - **卷积 IR 形状**（`conv_ir_decay_s` / `conv_ir_decay` / `conv_ir_seed` / `conv_ir_stereo`）：那是
///   **构造期烘焙**，换值要重新合成 IR 并走 `set_impulse_response`（分配入口）⇒
///   每 128 帧重烘会破坏“IR 构造期烘好 / `process` 零分配”的架构契约；
/// - 未知旋钮。
///
/// ## ⚠ `#304` 登记的两条边界
///
/// 1. 静态 `compressor_enabled == false` 时，`threshold_db` 等泳道仍**有落点**
///    （报 applied），但压缩级不执行 ⇒ **听不出**（与 `eq_enabled: 0` ＋ EQ 参数泳道
///    同款）。判据 `an_explicitly_disabled_compressor_is_applied_but_has_zero_gr`
///    用 **GR == 0** 把这条"静默假话"变成读数；`compressor_enabled` 自己的泳道可以
///    把这一级打开。
/// 2. 把静态关闭的压缩器从 `0` 自动到 `1` 时，pre-pan tap 的编译期判据
///    [`crate::inserts::statically_compressing_nodes`] 仍看**静态** `compressor_enabled`
///    ⇒ `pan != 0` 的轨检波参考点会不同。`#304` 明确登记、当时 ⛔ 不扩到预扫描。
///    ⭐ `#309` 起这一条**已修**：pre-pan tap 的判据改为
///    [`compressing_nodes_with_lanes`]（静态投影 ∪ 非恒等 `compressor_enabled`
///    泳道）⇒ `pan != 0` 时检波器仍在声相之前（三档 `GR` 相对差 < 1e-5，
///    app/MCP 的 `#308` 判据改名后钉住）。
pub const APPLIED_DEVICE_PARAM_NAMES: &[&str] = &[
    // 通道条（33 = 17 个增益/EQ/滤波字段，含别名）。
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
    // ⭐ 压缩（14 = 8 个字段，含别名；`#304`）。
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
    // 低切与动态 EQ（8 = 4 个字段；`#341` / `#342`）。
    "hpf_hz",
    "high_pass_hz",
    "deq_freq",
    "dyn_eq_freq",
    "deq_threshold_db",
    "dyn_eq_threshold_db",
    "deq_cut_db",
    "dyn_eq_cut_db",
    // 立体声宽度（2 = 1 个字段；⛔ 不叫 `width`，那是 Freeverb 的）。
    "strip_width",
    "channel_width",
    // mono-maker（`#344`，2 = 1 个字段）。
    "mono_below_hz",
    "mono_maker_hz",
    // nightfall v14 落地：动态 EQ Q/比率与 ms_mid（8 = 4 个字段）。
    "deq_q",
    "dyn_eq_q",
    "deq_ratio",
    "dyn_eq_ratio",
    "ms_mid_gain_db",
    "ms_mid_gain",
    "ms_mid_freq_hz",
    "ms_mid_freq",
    // Freeverb 标量（9 = 6 个字段；含类型档位与混响时间）。
    "reverb_size",
    "reverb_damp",
    "reverb_wet",
    "reverb_wet_mix",
    "reverb_predelay",
    "reverb_predelay_s",
    "reverb_kind",
    "reverb_decay_s",
    "reverb_decay",
    // 卷积混响标量（8 = 4 个字段；⛔ 不含 `conv_ir_decay*` / `conv_ir_seed` / `conv_ir_stereo`）。
    "conv_predelay_s",
    "conv_pre_delay_s",
    "conv_predelay",
    "conv_dry",
    "conv_wet",
    "conv_wet_mix",
    "conv_ir_gain_db",
    "conv_ir_gain",
    // 乒乓延迟（15 = 9 个字段；音符同步四字段只在投影期换算）。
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
    "delay_sync_enabled",
    "delay_sync",
    "delay_sync_num",
    "delay_sync_den",
    "delay_sync_dotted",
    // 磁带饱和标量（20 = 10 个字段；`ADR-0062`，`tape_asym` 为 0001 片新增，
    // wow/flutter 五字段为 P7 新增）。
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
    // 插入式限制器（5 = 5 个字段；⛔ 无别名：裸 `threshold_db` 会撞压缩器）。
    "limiter_threshold_db",
    "limiter_ceiling_db",
    "limiter_release_ms",
    "limiter_lookahead",
    "limiter_true_peak",
    // 软削波器（5 = 5 个字段；C-1，⛔ 无别名：裸 `drive` / `mix` 会撞通道条与磁带）。
    "clipper_drive_db",
    "clipper_ceiling_db",
    "clipper_knee_db",
    "clipper_mix",
    "clipper_oversample",
    // 瞬态塑形（2 = 2 个字段；D3 接线，⛔ 无别名：裸 `attack` 是通道条压缩的起振别名）。
    "transient_attack",
    "transient_sustain",
    // 比特碾碎（3 = 3 个字段；D4 接线，⛔ 无别名：裸名过泛、易与未来器件撞名）。
    "crush_bits",
    "crush_down",
    "crush_aa",
    // 噪声源（5 = 5 个字段；D5 新器件，⛔ 无别名：裸 `level` / `seed` 过泛、易撞名）。
    "noise_level",
    "noise_color",
    "noise_crackle_density",
    "noise_crackle_level",
    "noise_seed",
    // 采样延迟（4 = 2 个字段；手动相位对齐第一层）。
    "sample_delay_samples",
    "sample_delay",
    "sample_delay_invert",
    "sample_delay_polarity_invert",
];

/// 名字是否是本切片会落点的设备参数（**大小写不敏感**，与静态投影的同一口径）。
///
/// 唯一判定处是 [`crate::inserts::DeviceParamField::from_name`]（本表只是它的可读清单）。
#[must_use]
pub fn is_applied_device_param_name(name: &str) -> bool {
    DeviceParamField::from_name(name).is_some()
}

/// 本轨通道条的**静态基值**：投影来源的参数；没有来源时是
/// [`forced_identity_strip`]（`#266` 的缝，`#267` 原样沿用）。
///
/// 为什么必须是**这一份**而不是 `ChannelStripParams::DEFAULT`：强制实例化时器件拿到的
/// 就是 `effective_strip()` 的这一个分支（三级全关），它的 `eq_enabled` / `filter_enabled`
/// 与 `DEFAULT`（三级全开）**不同** —— 恒等判定若比 `DEFAULT`，一条 `eq_enabled: 0`
/// 的泳道会被误判成"非恒等"，于是白实例化一台器件。
fn static_strip(track: &TrackV3) -> ChannelStripParams {
    strip_source_params(track).unwrap_or_else(forced_identity_strip)
}

/// 本轨某个**插入器件族**的静态字段值（恒等判定用）。
///
/// - 通道条沿用 [`static_strip`] 的 `#266` 缝（全恒等增益设备也是来源）；
/// - Freeverb / 卷积没有那条缝：目标参数名本身就是 `reverb_of` / `convolution_of`
///   的“已识别”证据 ⇒ 来源设备必然存在，`None` 只是“不是来源”的报错。
///
/// 混响/卷积的静态值在这里先过 [`DeviceParamField::sanitise`]（与器件 `set_params`
/// 同一次钳制），因此恒等判定比的是**器件读数**，不是原始旋钮值。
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
    }
}

/// 把一条 `DeviceParam` 泳道**解析成落点**：
/// `(参数名原文, 设备身份, 落点字段, 该字段的静态值)`。
///
/// 返回 `None` 的情形（全部是"不落点"，⛔ 不是沉默）：
///
/// 1. 序数地址解析失败（轨 / 插槽 / 参数下标越界）；
/// 2. 参数名不是任何器件族的字段（[`crate::inserts::DeviceParamField::from_name`]）；
/// 3. 设备被旁通 / 不是内置效果器（规则同 `from_devices`）；
/// 4. 该插槽**不是**本轨对应器件族的来源设备（`strip_source_slot` /
///    `saturation_source_slot` / `reverb_source_slot` / `convolution_source_slot` / `delay_source_slot`）—— 那台设备的参数根本不会
///    进 DSP，改它没有落点。
///
/// ## "全恒等设备"也是来源（`#266` 的边界裁决，`#267` 逐条沿用）
///
/// [`crate::inserts::InsertChain::from_devices`] 的"已识别"规则有一条兜底：
/// `params != DEFAULT`（与实时引擎 `InsertParams::from_devices` 的 `into_params`
/// 逐字同式）。于是**只写 `output_gain_db: 0.0`**（或 `input_gain_db: 0.0` —— 两个增益
/// 是唯一"写默认值也不置 `seen` 位"的字段）的设备投影成 `None` —— 它在引擎侧
/// **不武装**通道条。但它的静态投影**恰好就是恒等**，所以一条泳道指向它时，
/// "强制实例化一台 [`forced_identity_strip`] 参数的通道条"就是它的忠实静态基值。
/// 本函数因此在这一个缝里承认它是来源：**仅当整条轨没有任何其它通道条来源**时
/// （有来源 ⇒ 只认那台，⛔ 不把参数改到另一台设备上）。
///
/// ⚠ 缝只对**增益**字段存在：`eq_*` / `cutoff_hz` / `resonance` / `drive` / 两个开关
/// 只要出现就把 `StripProjection` 的 `seen` 位置起 ⇒ `strip_of` 返回 `Some`，走的是
/// 正常来源分支（静态值仍是投影出来的那一个）。因此"设备改不动"的情形不会因为
/// 扩名字而出现。混响/卷积**没有**这条缝：任何已识别名字都让对应 `*_of` 返回 `Some`。
///
/// 这是**唯一**的判定处：`DeviceParamAutomation::new` 与 MCP 的 `AutomationReport`
/// 都调它 ⇒ "报告说应用了"与"真的挂上了"不会各判一套。
fn applicable_device_param(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: usize,
) -> Option<(String, EntityId, DeviceParamField, f32)> {
    let resolved = resolve_device_param(project, track_id, slot_index, param_index).ok()?;
    let field = DeviceParamField::from_name(&resolved.param_name)?;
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
    };
    if !slot_is_source {
        return None;
    }
    // 静态值 = **器件实际拿到的**投影参数里这个字段的值（混响/卷积已按器件同一次
    // 钳制算过；通道条投影本身已 `sanitised`，缝里那一份也是全定义）。
    let static_value = static_insert_field_value(track, field)?;
    Some((resolved.param_name, resolved.device_id, field, static_value))
}

/// 一条 `DeviceParam` 泳道是否**会被**接上（MCP 的 `AutomationReport` 用）。
///
/// 与 [`DeviceParamAutomation::new`] 的 `applicable` 位**同一处判定**
/// （[`applicable_device_param`]），⛔ 不写第二套规则。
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
        } => applicable_device_param(project, *track_id, *slot_index, *param_index).is_some(),
        _ => false,
    }
}

/// 一条自动化目标在**离线渲染**里**没有落点**的原因。
///
/// 这是 [`unsupported_lane_reason`] 的返回值，也是 `yeban_edit_automation` 读侧
/// `residualReason` 的**唯一**字面量来源（⛔ 不在 MCP 侧再拼一份）。
///
/// ⚠ 名字 `BusTrack` 的口径是"**该轨在渲染计划里没有落点**"：它现在**只**覆盖
/// "不在保留子图里的不可达轨（`TrackVolume` / `TrackPan` 都没有落点）"。B2 起
/// **可达的总线轨**也有 `TrackPan` 落点（输出级的静态声相 / 自动化），不再报它。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneResidual {
    /// `Macro`：宏泳道**没有可落点**（`#297`）。
    ///
    /// 落点 = 宏存在 ∧ 至少一条 mapping ∧ **每条** mapping 的目标都落点（递归判定；
    /// 目标是 `Macro` 或成环、空 mappings 都仍报本残差）。
    Macro,
    /// `DeviceParam`：没有插入链落点（名字不是通道条（含压缩）/ Freeverb / 卷积
    /// 标量 / 延迟字段、设备被旁通、或指向的不是该器件族的来源设备）。
    ///
    /// ⚠ 名字里的 `NotChannelStrip` 是**外部契约的稳定串**，本单 `#293` 扩到
    /// Freeverb/卷积、`#304` 扩到压缩后**不改**：它仍是“离线插入链没有这个落点”
    /// 的唯一残差值。
    DeviceParamNotChannelStrip,
    /// 目标轨**没有落点**（**只有不可达轨**）：
    /// - `TrackVolume`：不在渲染计划里。计划内的总线轨与源轨**都有**落点
    ///   （总线轨是 `#296` 新增的输出级推子；源轨是源侧静态推子）；
    /// - `TrackPan`：不在渲染计划里。计划内的源轨走 `#257` 的源侧门，**总线轨**走
    ///   B2 的输出级声相（静态与自动化同一处落点）。
    BusTrack,
    /// `SendGain` 的路由边不在**保留子图**里（被剪枝）。
    PrunedEdge,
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
        }
    }
}

/// 离线渲染对一条自动化目标**有没有落点**的**唯一判定**（`None` = 有落点）。
///
/// 三个切片是**同一次**计划探针的三个视图（`RenderPlan::nodes()`、其中的源节点、
/// `RenderPlan::edge_ids()`），因此本函数与 `yeban_render_master` 的
/// `AutomationReport`（`data.automation[].supported`）是**同一份事实**：
///
/// - `TrackVolume`：主总线，或**计划里的任何节点**（`#296`；源节点在源侧乘、总线节点
///   在新增的输出级乘；只有**不可达轨**仍为 `busTrack`）；
/// - `SendGain`：边在保留子图里（`#256`）；
/// - `TrackPan`：主总线（`#296` 起有声相落点）、计划里的源节点（`#257`）或
///   **计划里的总线轨**（B2：输出级声相；只有不可达轨仍是 `busTrack`）；
/// - `DeviceParam`：节点在计划里且参数名有**插入链落点**（通道条 — 含压缩 — /
///   Freeverb 标量 / 卷积标量；`#266`/`#267`/`#293`/`#304`）；
/// - `Macro`：宏存在、至少一条 mapping、且每条 mapping 的目标本身有落点
///   （`#297`；目标是 `Macro` / 成环 / 空 mappings ⇒ 仍报 `macro`）。
///
/// ⛔ 这里是判定落点的**唯一处**：`yeban-mcp` 的 `AutomationReport` 与
/// `yeban_edit_automation` 的读侧都调它 —— 第二份 match 就是第二份会漂移的事实。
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
            // ⭐ `#296`：计划里的**总线轨**也有落点了（`render_node` 的输出级推子）。
            // 因此判据从"有源落点"改成"在保留子图里"：不可达轨仍如实报 `busTrack`。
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
            // ⭐ B2：与 `TrackVolume` 同一条判据 —— 主总线，或**保留子图里的任何节点**。
            // 源节点走 `#257` 的源侧门；总线节点走 B2 的输出级声相（`render_node`）；
            // 只有不可达轨（不在 `rendered_nodes`）仍如实报 `busTrack`。
            if *track_id == project.master_bus_track_id || rendered_nodes.contains(track_id) {
                None
            } else {
                Some(LaneResidual::BusTrack)
            }
        }
        AutomationTarget::MidiCc { track_id, .. } => {
            // ⭐ `#341`：CC 只在**引擎音源**（源节点）上有落点 —— 探针由
            // `EngineTrackSource` 每块喂给 `render_track_with_cc`，而只有源节点
            // 才跑引擎乐器。总线轨没有音源 ⇒ 与 `TrackVolume` / `TrackPan`
            // 对"不可达轨"的裁决同款，如实报 `BusTrack`。
            if source_nodes.contains(track_id) {
                None
            } else {
                Some(LaneResidual::BusTrack)
            }
        }
        AutomationTarget::DeviceParam { track_id, .. } => {
            if rendered_nodes.contains(track_id) && device_param_lane_is_applicable(project, target)
            {
                None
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

/// 一条 `Macro` 泳道是否**真的会落点**（任务单 `#297` 的唯一判定）。
///
/// 条件（裁决逐条）：宏存在 ∧ 至少一条 mapping ∧ 每条 mapping 的目标都落点。
/// - 目标本身是 `Macro` ⇒ `false`（嵌套宏本切片不消费；也正因如此，
///   这个判定**不会递归进宏链**，自指/成环不会栈溢出）；
/// - `visiting` 仍显式记录已经走过的目标：即便将来改成递归消费嵌套宏，
///   环会被在这里挡住（⛔ 不是靠调用深度兜底）。
fn macro_lane_lands(
    project: &YebanProjectV1,
    track_id: EntityId,
    macro_index: usize,
    source_nodes: &[EntityId],
    rendered_edges: &[EntityId],
    rendered_nodes: &[EntityId],
) -> bool {
    let track = some_or_return!(project.tracks.get(&track_id), false);
    let macro_parameter = some_or_return!(track.macros.get(macro_index), false);
    if macro_parameter.mappings.is_empty() {
        return false;
    }
    let mut visiting = BTreeSet::new();
    visiting.insert(AutomationTarget::Macro {
        track_id,
        macro_index,
    });
    macro_parameter.mappings.iter().all(|mapping| {
        let target = mapping.target;
        if !visiting.insert(target) {
            return false;
        }
        let lands = match target {
            AutomationTarget::Macro { .. } => false,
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

/// 一条音轨上的**设备参数**自动化（`AutomationTarget::DeviceParam`）。
///
/// ## 与增益 / 声相自动化的形状差别（任务单 `#262` 逐条，本类型必须照它）
///
/// `TrackVolume` / `SendGain` 是"**逐样本乘一个标量**"，所以它们走
/// [`ParamSmoother`]（5 ms）；`TrackPan` 平滑的是位置、乘的是两个绝对增益。而
/// `DeviceParam` 改的是**一台器件的参数**，器件换参数就要**重算系数**
/// （[`crate::inserts::InsertRuntime::apply_device_params`] 走对应器件的 `set_params`）
/// ⇒ 只能在**块边界**做一次，⛔ 不能逐样本线性插值"效果"。本类型因此：
///
/// - 每 [`AUTOMATION_BLOCK_SIZE`]（128）帧求值一次，把该字段的**原生绝对值**交给运行态
///   （字段由 [`Self::field`] 给出：`#267` 起是通道条整组，`#293` 起含 Freeverb /
///   卷积标量，`#304` 起含压缩 8 字段；⛔ 不再只有输出增益）；
/// - **不持有** `ParamSmoother`，也**不**乘任何样本；
/// - 恒等（没有落点 / 没有泳道 / `read_enabled:false` / 空泳道 / 每个点的
///   **钳制后**值都等于静态值）⇒ 调用方一个器件都不强制实例化。
///
/// ## 单位
///
/// **原生绝对值**，与 `TrackPan`／`SendGain` 同一条先例：⛔ 没有 0..1
/// 归一化，也 ⛔ 没有 R55 换域 —— 交出去的数直接就是器件参数（`_db` = dB、
/// `_hz` = Hz、秒 = 秒、开关 `0.0`/`1.0`）。
///
/// ## 为什么求值器仍是一份"只含本轨的模型工程"
///
/// 与 [`TrackGainAutomation`] 同一手法：泳道与**设备链**（目标对账要按下标取设备）
/// 在构造期克隆，之后只读；每块对同一份 [`YebanProjectV1::automation_value_at`] 求值。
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
    /// 最近一次块级曲线值（原生绝对值；开关是 `0.0`/`1.0`）。
    last_value: Option<f32>,
}

impl DeviceParamAutomation {
    /// 构造一条设备参数自动化求值器。
    ///
    /// 没有落点 / 没有泳道 / `read_enabled == false` / 空泳道 / 每个点的钳制后值都
    /// 等于静态值 ⇒ [`Self::is_identity`] 为真（调用方应整段跳过、且不强制实例化器件）。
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
        let resolved = applicable_device_param(project, track_id, slot_index, param_index);
        let applicable = resolved.is_some();
        let (param_name, field, static_value) = resolved.map_or_else(
            || (String::new(), None, 0.0),
            |(name, _device_id, field, static_value)| (name, Some(field), static_value),
        );
        let lane = project.automation_lane(&target);
        let macro_cascade = MacroCascade::for_target(project, &target);
        let (evaluable, points, curve_identity) = match lane {
            None => (false, 0, true),
            Some(lane) if !lane.read_enabled => (false, lane.points.len(), true),
            Some(lane) if lane.points.is_empty() => (false, 0, true),
            Some(lane) => {
                // 与 `TrackGainAutomation` 同一条充要条件：分段插值在两端相等时整段恒定，
                // 边界是保持 ⇒ 所有点**钳制后**相等就等于整条曲线处处相等。
                // 钳制走 `DeviceParamField::sanitise`（对应器件 `set_params` 内部同一次
                // 钳制；混响/卷积的镜像由真实器件网格判据钉住）⇒ 恒等判定不会因为
                // "`-100 dB` 与 `-60 dB` 交给器件是同一个值"而漏判。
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
        // `#297`：宏级联是独立来源；全部宏点为 0 ⇒ 偏移恒 0，仍走恒等快路径
        // （不强制实例化器件、一个参数都不改）。
        let identity = !applicable || (curve_identity && macro_cascade.is_zero());
        let evaluable = evaluable || macro_cascade.has_sources();
        let points = points + macro_cascade.points();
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
    ///
    /// `value_at_block` 返回 `Some` ⇒ 这里必然是 `Some`（非恒等 ⇒ 有落点）。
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
    ///
    /// 本类型**没有**跨块时间状态（没有平滑器、器件状态在 [`crate::inserts`] 里），
    /// 因此只清读数；器件的复位由 `RenderPlan::execute` 对 `InsertRuntime::reset` 做。
    pub fn reset_for_execution(&mut self) {
        self.blocks = 0;
        self.last_value = None;
        self.compiled_lane.reset();
        self.macro_cascade.reset();
    }

    /// 一块开始：求一次曲线值（**块边界**调用一次，⛔ 不是逐样本）。
    ///
    /// 恒等 ⇒ `None`（调用方不改任何参数）。非恒等但此刻没有曲线值
    /// （`Ok(None)` / `Err(_)`）⇒ 退回静态值（与 `TrackGainAutomation` 同一条兜底）。
    pub fn value_at_block(&mut self, first_frame: u64) -> Option<f32> {
        if self.identity {
            return None;
        }
        self.blocks = self.blocks.saturating_add(1);
        let tick = self
            .tempo
            .ticks_at_frame(first_frame, PPQ, self.sample_rate)
            .unwrap_or(0);
        // 唯一入口：目标对账 + `read_enabled` 闸 + 曲线插值都在模型层；
        // `#297` 的宏级联在同一处叠加（目标没有泳道时基值 = 静态值）。
        let mut value = match self.compiled_lane.value_at(tick) {
            Some(value) if value.is_finite() => value,
            _ => self.static_value,
        };
        value += self.macro_cascade.offset_at(tick);
        if !value.is_finite() {
            value = self.static_value;
        }
        self.last_value = Some(value);
        Some(value)
    }
}

/// 工程里**被 `Macro` 泳道映射到的目标**（去重；`Macro` 目标本身除外）。
///
/// 只从**存在的 `Macro` 泳道**出发：没有宏泳道的静态宏不参与渲染（否则与
/// `yeban_set_macro` 物化进目标泳道的级联双计）。关掉/空泳道也算"存在"——
/// 它产出的自动化是恒等的，调用方按既有快路径跳过。
///
/// 实时路径（`EngineHost::publish_automation`）也用它枚举"没有自己泳道、
/// 只有宏级联"的目标（任务单 T-FIX-2012325）：这类目标离线按静态值＋偏移求值，
/// 实时也要下发同一值；调用方用 [`macro_cascade_reaches`] / [`macro_cascade_offset_at`]
/// 再判定本 tick 是否真有贡献，⛔ 不在这里收窄口径。
pub fn macro_mapped_targets(project: &YebanProjectV1) -> BTreeSet<AutomationTarget> {
    let mut targets = BTreeSet::new();
    for track in project.tracks.values() {
        for lane_target in track.automation_lanes.keys() {
            let AutomationTarget::Macro {
                track_id,
                macro_index,
            } = lane_target
            else {
                continue;
            };
            let macro_track = some_or_continue!(project.tracks.get(track_id));
            let macro_parameter = some_or_continue!(macro_track.macros.get(*macro_index));
            for mapping in &macro_parameter.mappings {
                if !matches!(mapping.target, AutomationTarget::Macro { .. }) {
                    targets.insert(mapping.target);
                }
            }
        }
    }
    targets
}

/// 扫描工程里**全部** `DeviceParam` 泳道，按轨分组（按轨身份升序）。
///
/// 两个导出（MCP 的 `yeban_render_master` 与 app 的 `--export-wav`）都调它 ⇒
/// "哪些设备参数泳道要被接上"只有一份实现。**没有落点的泳道也会返回**（恒等）：
/// 调用方按 [`DeviceParamAutomation::is_identity`] 决定是否强制实例化器件。
///
/// `#297`：宏泳道映射到的设备参数也会被包含（它可能没有自己的泳道）。
#[must_use]
pub fn device_param_automations(
    project: &YebanProjectV1,
    sample_rate: u32,
) -> BTreeMap<EntityId, Vec<DeviceParamAutomation>> {
    // `#297`：除了既有 `DeviceParam` 泳道，宏泳道映射到的设备参数也要接上
    // （它可能没有自己的泳道）。按 `(轨, 槽, 参数)` 去重，构造顺序与接线前一致。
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
    let mut out: BTreeMap<EntityId, Vec<DeviceParamAutomation>> = BTreeMap::new();
    for (track_id, slot_index, param_index) in wanted {
        out.entry(track_id)
            .or_default()
            .push(DeviceParamAutomation::new(
                project,
                track_id,
                slot_index,
                param_index,
                sample_rate,
            ));
    }
    out
}

/// 需要**按器件族强制实例化**的轨（任务单 `#266` 的通道条 ＋ `#293` 的混响/卷积）。
///
/// 这就是"编译期开关"的数据：`project_inserts_with_forced_instances` 用它让
/// 通道条在"全恒等参数"下也返回 `Some`、让 Freeverb/卷积在 `wet = 0`（`is_active()`
/// 为假）时仍建出运行态 —— 否则块边界没有器件可改，泳道会"报 applied 却静默无效"。
///
/// ⚠ **按族收窄**：只有落点族等于该族的非恒等泳道才置位。混响泳道不会白实例化一条
/// 恒等通道条（`#293` 判据）；恒等泳道一律不置位（否则产物会变）。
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
            }
        }
    }
    forced
}

/// 需要**强制实例化通道条**的轨（`forced_insert_instances` 的 `strip` 族）。
///
/// 保留这个入口是为了既有调用点/判据的签名不变；它是同一个扫描器的**投影**，
/// ⛔ 不是第二套判定。
#[must_use]
pub fn forced_strip_tracks(
    automations: &BTreeMap<EntityId, Vec<DeviceParamAutomation>>,
) -> BTreeSet<EntityId> {
    forced_insert_instances(automations).strip
}

/// 需要**强制实例化磁带饱和**的轨（`forced_insert_instances` 的 `saturation` 族）。
///
/// 与 [`forced_strip_tracks`] 同式：同一个扫描器的**投影**，⛔ 不是第二套判定。
#[must_use]
pub fn forced_saturation_tracks(
    automations: &BTreeMap<EntityId, Vec<DeviceParamAutomation>>,
) -> BTreeSet<EntityId> {
    forced_insert_instances(automations).saturation
}

/// 一条 `DeviceParam` 泳道是否是**非恒等**的 `compressor_enabled` 开关（`#309`）。
///
/// `#308` 的缺陷：pre-pan tap 的判据（[`crate::inserts::statically_compressing_nodes`] /
/// [`crate::inserts::InsertChain::compresses_statically`]）只看静态投影 ⇒ 静态关的压缩器被
/// 泳道 `0 → 1` 打开时，检波器仍留在声相之后（`GR` 随 pan 变，Δ = `+0.515761 dB`）。
///
/// ⚠ **精度必须匹配**：⛔ 不能拿 [`forced_insert_instances`] 的 `strip` 族当判据 ——
/// 它的粒度是"任一非恒等通道条泳道"（EQ / 增益轨也会被置位），用它会**静默扩大**
/// "把声相搬进输出级"的改动面。这里只认 [`StripField::CompressorEnabled`]。
#[must_use]
pub fn switches_compressor(automation: &DeviceParamAutomation) -> bool {
    !automation.is_identity()
        && automation.field() == Some(DeviceParamField::Strip(StripField::CompressorEnabled))
}

/// ⭐ 逐件＋侧链期 4：把工程里每条带 `lane_chains` 的轨投影成
/// [`crate::render::LaneKeyLayout`]（组键集合 ＋ 逐组武装判定），供
/// [`crate::render::RenderPlan::attach_lane_key_routes`] 消费。
///
/// 武装判定 = 该组的链投影 `InsertChain::compresses_statically` —— 与
/// [`crate::engine_source::LaneSplitSource`] 构造组运行态的**同一份投影**
/// （`InsertChain::from_devices`），⛔ 不是第二套判定。lane 器件不可
/// 自动化（期 3 既定边界）⇒ 静态判定即运行事实，不需要泳道并集。
/// 没有 `lane_chains` 的轨不进表（其 lane 边无布局可解析 ⇒ 未求值）。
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
///
/// 这是 pre-pan tap 的**唯一**生产判据（app 的 `render_core` 与 MCP 的
/// `domain::render` 共用）。静态那一半原样来自
/// [`crate::inserts::statically_compressing_nodes`]（与
/// [`crate::inserts::InsertChain::compresses_statically`]
/// 同解，`tests/insert_chain.rs` 钉住）；泳道那一半来自 [`switches_compressor`]。
///
/// 恒等泳道（`read_enabled:false` / 空 / 每点钳制后等于静态值 / 宏级联不落点）不置位；
/// 只自动化了 `threshold_db` 等其它压缩参数的轨也**不**置位 —— 静态关时那台压缩器
/// 仍然不执行（`#304` 边界 1），检波参考点无需搬。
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
///
/// 两个导出（MCP 的 `yeban_render_master` 与 app 的 `--export-wav`）都调它 ⇒
/// “哪些泳道要被接上”只有一份实现。恒等泳道也会返回（调用方按
/// [`SendGainAutomation::is_identity`] 走静态路径，结果与“没有泳道”逐字节相同）。
#[must_use]
pub fn send_gain_automations(
    project: &YebanProjectV1,
    sample_rate: u32,
) -> BTreeMap<EntityId, SendGainAutomation> {
    // `#297`：既有 `SendGain` 泳道 ＋ 宏泳道映射到的发送边。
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
    let mut out = BTreeMap::new();
    for (track_id, edge_id) in wanted {
        out.insert(
            edge_id,
            SendGainAutomation::new(project, track_id, edge_id, sample_rate),
        );
    }
    out
}

/// 扫描工程里**全部** `TrackPan` 泳道，给每条轨构造一个求值器（按轨身份升序）。
///
/// 两个导出（MCP 的 `yeban_render_master` 与 app 的 `--export-wav`）都走同一个
/// [`TrackPanAutomation`] ⇒ “哪些声相泳道要被接上”只有一份实现。恒等泳道也会返回
/// （调用方保持源侧静态声相，结果与“没有泳道”逐字节相同）。
#[must_use]
pub fn pan_automations(
    project: &YebanProjectV1,
    sample_rate: u32,
) -> BTreeMap<EntityId, TrackPanAutomation> {
    // `#297`：既有 `TrackPan` 泳道所在轨 ＋ 宏泳道映射到的轨。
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
    let mut out = BTreeMap::new();
    for track_id in wanted {
        out.insert(
            track_id,
            TrackPanAutomation::new(project, track_id, sample_rate),
        );
    }
    out
}

/// R55 换域：`db_to_linear(自动化 dB) / db_to_linear(静态 dB)`。///
/// 分母为 0（静态推子下溢到 0）时比率不可表示 ⇒ 返回 `1.0`（退回静态推子），
/// 而不是造出 `inf`/`NaN` 再污染整段母带。
#[must_use]
fn automation_ratio(automation_db: f32, static_gain: f32) -> f32 {
    if !automation_db.is_finite() || static_gain <= 0.0 {
        return 1.0;
    }
    let ratio = db_to_linear(automation_db) / static_gain;
    if ratio.is_finite() { ratio } else { 1.0 }
}

/// 一条轨的 **MIDI CC 求值器**：把 `MidiCc` 泳道折算成**逐块**的 `[u8; 128]` 表。
///
/// # 为什么要它（`#341`）
///
/// 引擎的 SFZ 分支早就接受一个 `Fn(u8) -> u8` 的 CC 探针
/// （[`crate`] 之外的 `SynthEngine::render_track_with_cc`），但**离线路径**
/// （`EngineTrackSource`）一直传 `None`。而 `None` 在引擎里的语义是**严格失败**，
/// 不是"取缺省值"：
///
/// - `PreparedRegion::cc_gates_ok(None)` ⇒ `false` ⇒ 带 `loccN` / `hiccN` 的区域
///   **永不触发**；
/// - `cc_value_with_baked(None)` ⇒ 基值 ⇒ `*_onccN` 的调制量恒为 `0`；
/// - `Trigger::held_notes_ok(None)` ⇒ `false` ⇒ `trigger=first` / `legato` 恒不匹配。
///
/// ⇒ 探针缺失时，任何依赖 CC 的音源都会被**静默**削成"只剩不依赖 CC 的那一层"：
/// 不报错、不影响上下文之外的区域，只是那一层永远不响。本类型把工程里的
/// `MidiCc` 泳道求值成那张表，[`crate::engine_source::EngineTrackSource`] 每块取一次。
///
/// # 取值与舍入
///
/// 泳道值是 `f32`（模型允许连续点与曲线），CC 是 7 位整数 ⇒ 这里**四舍五入**后
/// 钳到 `0..=127`。钳制不是"修正输入"：SFZ 的 CC 域本来就到 127 为止，
/// 越界的曲线值只能投影到边界。
///
/// `controller > 127` 的泳道（`u8` 允许到 255）**整条忽略** —— 模型层不拦它
/// （见 `AutomationTarget::MidiCc` 的文档），消费侧也不猜"最接近的控制器"。
///
/// # 种子层（`set_ccN` 离线播种，路线 a）
///
/// 探针的表有**两层**：底层是本轨乐器自带的 `set_ccN` 初值表
/// （[`CcSeedTable`]，由 [`Self::with_seeds`] 注入，来源是该轨摊平表的
/// `PreparedSfz::cc_seeds()`），上层是工程 `MidiCc` 泳道的逐块求值。
/// **泳道赢**：同一控制器只要有泳道项，它的求值（含"读禁用且无宏级联 ⇒ 不进表"
/// 的既有口径）就完全决定该格，种子不参与；没有泳道的控制器才读种子值，
/// 两者都没有的格保持 `0`。这与实时会话的播种语义同构：`set_ccN` 是乐器的
/// **初始状态**，演奏数据（这里是泳道）到达后即以演奏数据为准。
/// 空种子表 ⇒ `with_seeds` 是 no-op，探针行为与接线前**逐位相同**
/// （没有 `set_ccN` 的工程离线渲染不变，见 `setcc` 判据族）。
#[derive(Clone, Debug)]
pub struct CcProbe {
    /// 每个被自动化的控制器一项（按控制器号升序 ⇒ 逐块求值顺序确定）。
    lanes: Vec<CcLane>,
    /// 乐器自带的 `set_ccN` 初值表（种子层）；`None` = 未注入或空表。
    seeds: Option<CcSeedTable>,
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
    /// 该控制器的泳道副本（`read_enabled == false` 或空泳道 ⇒ `None`）。
    lane: Option<AutomationLane>,
    /// 映射到本目标的宏级联（与 `TrackVolume` 共用同一份实现）。
    cascade: MacroCascade,
}

impl CcProbe {
    /// 扫描一条轨的 `MidiCc` 泳道。
    #[must_use]
    pub fn new(project: &YebanProjectV1, track_id: EntityId, sample_rate: u32) -> Self {
        let mut lanes = Vec::new();
        if let Some(track) = project.tracks.get(&track_id) {
            for (target, lane) in &track.automation_lanes {
                let AutomationTarget::MidiCc { controller, .. } = target else {
                    continue;
                };
                if *controller > 127 {
                    continue;
                }
                let cascade = MacroCascade::for_target(project, target);
                // `read_enabled == false` ⇒ 曲线不参与，但宏级联仍要保留：
                // 与 `composed_db_at` 的 `None if has_sources` 分支**同一条口径**。
                let lane = if lane.read_enabled && !lane.points.is_empty() {
                    Some(lane.clone())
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
            seeds: None,
            tempo: project.tempo(),
            sample_rate,
            blocks: 0,
        }
    }

    /// 注入乐器自带的 `set_ccN` 初值表作探针**底层**（路线 a 的离线播种）。
    ///
    /// 空表 ⇒ no-op（保持 `None`）：没有 `set_ccN` 的乐器一个字节都不动，
    /// 调用方据 [`Self::is_empty`] 仍可走不带探针的快路径。
    /// 注入后即使本轨没有任何 `MidiCc` 泳道，探针也不再为空 —— 带 `set_ccN`
    /// 的乐器第一次在离线渲染里吃到自己的初值（推翻任务单 `#112` 的等待状态，
    /// Wang 2026-11-14 裁决；引擎侧零改动，播种只发生在本探针的组表处）。
    #[must_use]
    pub fn with_seeds(mut self, seeds: CcSeedTable) -> Self {
        if !seeds.is_empty() {
            self.seeds = Some(seeds);
        }
        self
    }

    /// 本轨是否**没有**任何 CC 来源（泳道与种子都空 ⇒ 调用方走不带探针的快路径）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lanes.is_empty() && self.seeds.is_none()
    }

    /// 被自动化的控制器个数（读数用）。
    #[must_use]
    pub fn controllers(&self) -> usize {
        self.lanes.len()
    }

    /// 已被求值的块数（读数用）。
    #[must_use]
    pub fn blocks(&self) -> u64 {
        self.blocks
    }

    /// 取 `first_frame` 所在块的 128 项 CC 表。
    ///
    /// 没有任何 CC 来源（泳道与种子都空）⇒ `None`：调用方**必须**走 `render_track`，
    /// 于是未使用 CC 的工程与接线前**逐位相同**。
    /// 组表顺序：先铺种子层，再用泳道求值逐格覆写（泳道赢，见类型文档）。
    pub fn table_at(&mut self, first_frame: u64) -> Option<[u8; 128]> {
        if self.is_empty() {
            return None;
        }
        self.blocks = self.blocks.saturating_add(1);
        let tick = self
            .tempo
            .ticks_at_frame(first_frame, PPQ, self.sample_rate)
            .unwrap_or(0);
        let mut table = [0u8; 128];
        if let Some(seeds) = &self.seeds {
            seeds.for_each(|cc, value| table[usize::from(cc)] = value);
        }
        for lane in &mut self.lanes {
            let base = lane.lane.as_ref().and_then(|curve| curve.value_at(tick));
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
