//! 设备参数落点表（任务单 `#267` / `#293` / `#304`；本模块由 `yeban-render` 下移）。
//!
//! ## 为什么住在 `yeban-dsp`
//!
//! 依赖方向是 `render → engine → dsp`：离线渲染链（`yeban-render`）与实时插入链
//! （`yeban-engine`）都要读**同一组**"哪个名字有落点、落点字段怎么钳制"的规则，
//! 而它们唯一共同的下游是 `yeban-dsp`。这张表放在任何一侧都会让另一侧要么复制一份、
//! 要么反向依赖 ⇒ 只能下移到这里。
//!
//! ## 表的内容
//!
//! 每个**器件族**各一张字段表 ＋ 一张把各族合起来的落点枚举：
//!
//! | 类型 | 内容 |
//! | :--- | :--- |
//! | [`StripField`] | 通道条 35 个可自动化字段（`67` 个拼写） |
//! | [`TapeField`] | 磁带饱和与 wow/flutter 的 10 个标量字段（`20` 个拼写） |
//! | [`ReverbField`] | Freeverb 的 6 个字段（`9` 个拼写；含类型档位与混响时间） |
//! | [`ConvolutionField`] | 卷积混响的 4 个标量字段（`8` 个拼写；IR 形状不落点） |
//! | [`DelayField`] | 乒乓延迟的 9 个字段（`15` 个拼写；音符同步四字段只在投影期换算） |
//! | [`LimiterField`] | 插入式限制器的 5 个字段（`5` 个拼写） |
//! | [`ClipperField`] | 软削波器的 5 个字段（`5` 个拼写） |
//! | [`TransientField`] | 瞬态塑形的 2 个字段（`2` 个拼写；D3 接线） |
//! | [`CrusherField`] | 比特碾碎的 3 个字段（`3` 个拼写；D4 接线） |
//! | [`NoiseField`] | 噪声源的 5 个字段（`5` 个拼写；D5 新器件） |
//! | [`DeviceParamField`] / [`DeviceParamFamily`] | 十族的合流枚举与器件族标签 |
//!
//! ⛔ **本模块不含**任何 I/O、模型类型或 GUI：每个 `sanitise` 都与器件内部**同一次**
//! 钳制对齐（[`ChannelStripParams::sanitised`] / [`crate::reverb::Reverb::set_params`] /
//! [`crate::convolution_reverb::ConvolutionReverb::set_params`]），`read`/`store` 只读写这三个参数结构。
//! 名字表的消费方（静态投影 `strip_of` / `tape_of` / `reverb_of` / `convolution_of`、离线施加、
//! 实时块边界落点）都在 `yeban-render` 与 `yeban-engine`，它们⛔ 不得再造第二张表。

use crate::channel_strip::ChannelStripParams;
use crate::clipper::ClipperParams;
use crate::convolution_reverb::{
    ConvolutionReverbParams, MAX_IR_GAIN_DB, MAX_PRE_DELAY_SECONDS, MIN_IR_GAIN_DB,
};
use crate::delay::{DelayParams, MAX_DELAY_SECONDS};
use crate::modulation::{ModulationKind, ModulationParams};
use crate::noise_source::NoiseParams;
use crate::reverb::{REVERB_MAX_DECAY_S, REVERB_MAX_PREDELAY_S, ReverbKind, ReverbParams};
use crate::sample_delay::{MAX_SAMPLE_DELAY_SAMPLES, SampleDelayParams};
use crate::shaping::{CrushParams, TransientParams};
use crate::tape::TapeParams;

/// 通道条**实际会用的**输出增益值（`dB`）—— 与器件内部同一次钳制
/// （[`ChannelStripParams::sanitised`]，非有限值归 `0 dB`）。
///
/// 设备参数自动化的恒等判定必须比这个值，而不是比原始参数：`-100 dB` 与
/// `-60 dB` 交给器件是**同一个值**，把它们当"不同"会让恒等快路径漏掉一次
/// 不必要的器件实例化。
/// 任务单 `#267` 起它只是 [`StripField::sanitise`] 的一个特例（⛔ 不是第二套钳制）。
#[must_use]
pub fn sanitised_output_gain_db(value: f32) -> f32 {
    StripField::OutputGainDb.sanitise(value)
}

/// 通道条上**可被设备参数自动化落点**的字段（任务单 `#267`；`#304` 扩压缩）。
///
/// 与 `yeban_render::inserts::StripProjection::apply` 的**通道条分支一一对应**：同一组名字、同一个别名表、
/// 同一个目标字段。⛔ 刻意**不含**：
///
/// - **混响 / 卷积**（`reverb_*` / `conv_*`）：它们不是**通道条**字段，而是
///   [`ReverbField`] / [`ConvolutionField`] 的落点（`#293`）。其中卷积的 IR 形状
///   （`conv_ir_decay*` / `conv_ir_seed` / `conv_ir_stereo`）是构造期烘焙、不可自动化；其余标量由对应
///   器件的 `set_params` 在块边界改（⛔ 不是 `ChannelStrip::set_params`）；
/// - 未知旋钮。
///
/// ⭐ **压缩 8 字段自 `#304` 起在本表里**（14 个拼写：`compressor_enabled`、
/// `threshold_db` / `threshold`、`ratio`、`knee_db` / `knee`、`detector_s` /
/// `detector`、`attack_s` / `attack`、`release_s` / `release`、`makeup_db` /
/// `makeup`）。它们与增益 / EQ / 滤波共用**同一台** `ChannelStrip`：块边界写进
/// `ChannelStripParams`，`ChannelStrip::set_params` 转给 `Compressor::set_params`
/// （⚠ 该函数**不清弹道状态**）。`compressor_enabled` 是这一级的开关字段；
/// 静态关闭时，其它压缩字段的泳道仍会报 applied 但**听不出**（与 `eq_enabled: 0`
/// ＋ EQ 参数泳道同款，`#304` 明确登记）。
///
/// ## 单位（原生绝对值，⛔ 不归一化）
///
/// 字段名自带单位：`_db` = dB、`_hz` = Hz、`_s` = 秒、`resonance` / `drive` /
/// `mid_q` / `ratio` = 旋钮原值。
/// 开关字段（[`Self::EqEnabled`] / [`Self::FilterEnabled`] /
/// [`Self::CompressorEnabled`]）的自动化值是 `0.0` = 假、其它 = 真（与 `yeban_render::inserts::flag` 的
/// "非零即真"同式）—— 读数与写入都用这个口径。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StripField {
    /// 输入增益（trim，dB）。`input_gain_db` / `input_gain` / `trim_db`。
    InputGainDb,
    /// 输出增益（通道条末级，非界面推子；界面无读数，仅自动化/MCP 可写，dB）。
    /// `output_gain_db` / `output_gain` / `fader_db`。
    OutputGainDb,
    /// EQ 级开关。`eq_enabled`。
    EqEnabled,
    /// 滤波级开关。`filter_enabled`。
    FilterEnabled,
    /// EQ 低频增益（dB）。`eq_low_gain` / `low_gain`。
    EqLowGain,
    /// EQ 低频转折频率（Hz）。`eq_low_freq` / `low_freq`。
    EqLowFreq,
    /// EQ 中频增益（dB）。`eq_mid_gain` / `mid_gain`。
    EqMidGain,
    /// EQ 中频中心频率（Hz）。`eq_mid_freq` / `mid_freq`。
    EqMidFreq,
    /// EQ 中频 Q。`eq_mid_q` / `mid_q`。
    EqMidQ,
    /// EQ 第二中频增益（dB，T-FIX-2005119：规范 §5.1 的 high-mid）。`eq_mid2_gain` / `mid2_gain`。
    EqMid2Gain,
    /// EQ 第二中频中心频率（Hz）。`eq_mid2_freq` / `mid2_freq`。
    EqMid2Freq,
    /// EQ 第二中频 Q。`eq_mid2_q` / `mid2_q`。
    EqMid2Q,
    /// EQ 高频增益（dB）。`eq_high_gain` / `high_gain`。
    EqHighGain,
    /// EQ 高频转折频率（Hz）。`eq_high_freq` / `high_freq`。
    EqHighFreq,
    /// 低通截止频率（Hz）。`cutoff_hz`（⚠ `filter_cutoff_hz` 与引擎一样**不认**）。
    CutoffHz,
    /// 低通谐振。`resonance` / `filter_resonance`。
    Resonance,
    /// 低通驱动。`drive` / `filter_drive`。
    Drive,
    /// 压缩级开关（`0.0` = 关，其它 = 开）。`compressor_enabled`。
    CompressorEnabled,
    /// 压缩阈值（dBFS）。`threshold_db` / `threshold`。
    ThresholdDb,
    /// 压缩比率（`≥ 1`）。`ratio`。
    Ratio,
    /// 压缩软膝宽度（dB）。`knee_db` / `knee`。
    KneeDb,
    /// 检波器平均窗口（秒）。`detector_s` / `detector`。
    DetectorS,
    /// 起振时间常数（秒）。`attack_s` / `attack`。
    AttackS,
    /// 释放时间常数（秒）。`release_s` / `release`。
    ReleaseS,
    /// makeup 补偿增益（dB）。`makeup_db` / `makeup`。
    MakeupDb,
    /// 低切转折频率（Hz，`<= 0` 旁通）。`hpf_hz` / `high_pass_hz`。
    HpfHz,
    /// 动态 EQ 的中心频率（Hz）。`deq_freq` / `dyn_eq_freq`。
    DynEqFreq,
    /// 动态 EQ 的触发阈值（dBFS）。`deq_threshold_db` / `dyn_eq_threshold_db`。
    DynEqThresholdDb,
    /// 动态 EQ 的最大衰减量（dB，`0` 旁通）。`deq_cut_db` / `dyn_eq_cut_db`。
    DynEqMaxCutDb,
    /// 动态 EQ 带通/峰值的 Q。`deq_q` / `dyn_eq_q`（钳 `0.3..=8.0`，缺省 `0.9`）。
    DynEqQ,
    /// 动态 EQ 的压缩比。`deq_ratio` / `dyn_eq_ratio`（钳 `1.0..=20.0`，缺省 `4.0`）。
    DynEqRatio,
    /// 立体声宽度（M/S 缩放，`1` = 原样）。`strip_width` / `channel_width`。
    ///
    /// ⛔ **不叫 `width`**：Freeverb 自己有一个 `width`（`ReverbField::Width`），
    /// 两条拼写撞车会让 `from_name` 把混响的宽度解析成通道条的宽度 —— 实测
    /// 那会让返回总线整体相位错乱（全曲相关度 0.81 → 0.00）。
    Width,
    /// mono-maker 的转折频率（Hz，`0` = 旁通）。`mono_below_hz` / `mono_maker_hz`。
    ///
    /// `#344`：把这一频率以下的 side 整段丢掉（`0 = 旁通`），让 120 Hz 以下钉在中间。
    /// ⛔ **不叫 `width` / `mono`**：`mono` 太泛（会被误当成"整条单声道开关"，
    /// 那是 `strip_width = 0`），而 `width` 已经归 [`Self::Width`]。
    MonoBelowHz,
    /// M/S 中频增益（dB，`0` = 旁通）。`ms_mid_gain_db` / `ms_mid_gain`。
    MsMidGainDb,
    /// M/S 中频中心频率（Hz）。`ms_mid_freq_hz` / `ms_mid_freq`。
    MsMidFreqHz,
}

impl StripField {
    /// 全部字段（每个字段的**规范名**见 [`Self::canonical_name`]）。
    pub const ALL: &'static [Self] = &[
        Self::InputGainDb,
        Self::OutputGainDb,
        Self::EqEnabled,
        Self::FilterEnabled,
        Self::EqLowGain,
        Self::EqLowFreq,
        Self::EqMidGain,
        Self::EqMidFreq,
        Self::EqMidQ,
        Self::EqMid2Gain,
        Self::EqMid2Freq,
        Self::EqMid2Q,
        Self::EqHighGain,
        Self::EqHighFreq,
        Self::CutoffHz,
        Self::Resonance,
        Self::Drive,
        Self::CompressorEnabled,
        Self::ThresholdDb,
        Self::Ratio,
        Self::KneeDb,
        Self::DetectorS,
        Self::AttackS,
        Self::ReleaseS,
        Self::MakeupDb,
        Self::HpfHz,
        Self::DynEqFreq,
        Self::DynEqThresholdDb,
        Self::DynEqMaxCutDb,
        Self::DynEqQ,
        Self::DynEqRatio,
        Self::Width,
        Self::MonoBelowHz,
        Self::MsMidGainDb,
        Self::MsMidFreqHz,
    ];

    /// **全部拼写** → 字段（`67` 条；这是"哪个名字能落点"的**唯一**名字表）。
    ///
    /// 与 `yeban_render::inserts::StripProjection::apply` 的通道条分支逐字同集：7 个参数各有 2 个拼写，
    /// 两个增益各有 3 个，两个开关与 `cutoff_hz` 各 1 个；⭐ `#304` 起压缩的 8 个
    /// 字段共 14 个拼写也在这里（⛔ 不再有第二张 `STRIP_COMPRESSOR_SPELLINGS`）。
    /// `yeban_render::automation::APPLIED_DEVICE_PARAM_NAMES` 必须与本表**完全一致**
    /// （由 `the_applied_names_and_the_field_table_agree` 双向钉住）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("input_gain_db", Self::InputGainDb),
        ("input_gain", Self::InputGainDb),
        ("trim_db", Self::InputGainDb),
        ("output_gain_db", Self::OutputGainDb),
        ("output_gain", Self::OutputGainDb),
        ("fader_db", Self::OutputGainDb),
        ("eq_enabled", Self::EqEnabled),
        ("filter_enabled", Self::FilterEnabled),
        ("eq_low_gain", Self::EqLowGain),
        ("low_gain", Self::EqLowGain),
        ("eq_low_freq", Self::EqLowFreq),
        ("low_freq", Self::EqLowFreq),
        ("eq_mid_gain", Self::EqMidGain),
        ("mid_gain", Self::EqMidGain),
        ("eq_mid_freq", Self::EqMidFreq),
        ("mid_freq", Self::EqMidFreq),
        ("eq_mid_q", Self::EqMidQ),
        ("mid_q", Self::EqMidQ),
        ("eq_mid2_gain", Self::EqMid2Gain),
        ("mid2_gain", Self::EqMid2Gain),
        ("eq_mid2_freq", Self::EqMid2Freq),
        ("mid2_freq", Self::EqMid2Freq),
        ("eq_mid2_q", Self::EqMid2Q),
        ("mid2_q", Self::EqMid2Q),
        ("eq_high_gain", Self::EqHighGain),
        ("high_gain", Self::EqHighGain),
        ("eq_high_freq", Self::EqHighFreq),
        ("high_freq", Self::EqHighFreq),
        ("cutoff_hz", Self::CutoffHz),
        ("resonance", Self::Resonance),
        ("filter_resonance", Self::Resonance),
        ("drive", Self::Drive),
        ("filter_drive", Self::Drive),
        // ⭐ `#304`：压缩 8 字段 / 14 拼写（与 `StripProjection::apply` 同集）。
        ("compressor_enabled", Self::CompressorEnabled),
        ("threshold_db", Self::ThresholdDb),
        ("threshold", Self::ThresholdDb),
        ("ratio", Self::Ratio),
        ("knee_db", Self::KneeDb),
        ("knee", Self::KneeDb),
        ("detector_s", Self::DetectorS),
        ("detector", Self::DetectorS),
        ("attack_s", Self::AttackS),
        ("attack", Self::AttackS),
        ("release_s", Self::ReleaseS),
        ("release", Self::ReleaseS),
        ("makeup_db", Self::MakeupDb),
        ("makeup", Self::MakeupDb),
        ("hpf_hz", Self::HpfHz),
        ("high_pass_hz", Self::HpfHz),
        ("deq_freq", Self::DynEqFreq),
        ("dyn_eq_freq", Self::DynEqFreq),
        ("deq_threshold_db", Self::DynEqThresholdDb),
        ("dyn_eq_threshold_db", Self::DynEqThresholdDb),
        ("deq_cut_db", Self::DynEqMaxCutDb),
        ("dyn_eq_cut_db", Self::DynEqMaxCutDb),
        ("strip_width", Self::Width),
        ("channel_width", Self::Width),
        // `#344` mono-maker：一个字段两个拼写（`mono_below_hz` 是规范名）。
        ("mono_below_hz", Self::MonoBelowHz),
        ("mono_maker_hz", Self::MonoBelowHz),
        // ⭐ nightfall v14 落地：0001 的四字段各两拼写（与两路投影的 `apply` 臂同集，
        // 否则引擎拼写判据报单侧漂移）。DynEq 两字段的规范名沿 `deq_*` 短式。
        ("deq_q", Self::DynEqQ),
        ("dyn_eq_q", Self::DynEqQ),
        ("deq_ratio", Self::DynEqRatio),
        ("dyn_eq_ratio", Self::DynEqRatio),
        ("ms_mid_gain_db", Self::MsMidGainDb),
        ("ms_mid_gain", Self::MsMidGainDb),
        ("ms_mid_freq_hz", Self::MsMidFreqHz),
        ("ms_mid_freq", Self::MsMidFreqHz),
    ];

    /// 名字 → 字段（**大小写不敏感**，别名表与 `yeban_render::inserts::StripProjection::apply` 逐字同集）。
    ///
    /// `None` = 本字段集不认这个名字（混响 / 卷积 / 未知旋钮）。⚠ 本函数是
    /// "哪个名字能落点"的唯一判定处：`yeban_render::automation::APPLIED_DEVICE_PARAM_NAMES`
    /// 是它的**可读清单**，两者由 `the_applied_names_and_the_field_table_agree` 钉住。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::SPELLINGS
            .iter()
            .find(|(spelling, _)| name.eq_ignore_ascii_case(spelling))
            .map(|(_, field)| *field)
    }

    /// 规范名（进读数 / 文档的那一个拼写）。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::InputGainDb => "input_gain_db",
            Self::OutputGainDb => "output_gain_db",
            Self::EqEnabled => "eq_enabled",
            Self::FilterEnabled => "filter_enabled",
            Self::EqLowGain => "eq_low_gain",
            Self::EqLowFreq => "eq_low_freq",
            Self::EqMidGain => "eq_mid_gain",
            Self::EqMidFreq => "eq_mid_freq",
            Self::EqMidQ => "eq_mid_q",
            Self::EqMid2Gain => "eq_mid2_gain",
            Self::EqMid2Freq => "eq_mid2_freq",
            Self::EqMid2Q => "eq_mid2_q",
            Self::EqHighGain => "eq_high_gain",
            Self::EqHighFreq => "eq_high_freq",
            Self::CutoffHz => "cutoff_hz",
            Self::Resonance => "resonance",
            Self::Drive => "drive",
            Self::CompressorEnabled => "compressor_enabled",
            Self::ThresholdDb => "threshold_db",
            Self::Ratio => "ratio",
            Self::KneeDb => "knee_db",
            Self::DetectorS => "detector_s",
            Self::AttackS => "attack_s",
            Self::ReleaseS => "release_s",
            Self::MakeupDb => "makeup_db",
            Self::HpfHz => "hpf_hz",
            Self::DynEqFreq => "deq_freq",
            Self::DynEqThresholdDb => "deq_threshold_db",
            Self::DynEqMaxCutDb => "deq_cut_db",
            Self::DynEqQ => "deq_q",
            Self::DynEqRatio => "deq_ratio",
            Self::Width => "strip_width",
            Self::MonoBelowHz => "mono_below_hz",
            Self::MsMidGainDb => "ms_mid_gain_db",
            Self::MsMidFreqHz => "ms_mid_freq_hz",
        }
    }

    /// 本字段是否是**开关**（读作 `1.0` / `0.0`，写时非零即真）。
    #[must_use]
    pub const fn is_flag(self) -> bool {
        matches!(
            self,
            Self::EqEnabled | Self::FilterEnabled | Self::CompressorEnabled
        )
    }

    /// 从**已 sanitised 的**通道条参数里读这个字段（开关读成 `1.0` / `0.0`）。
    ///
    /// 与 [`Self::store`] 是同一张字段表的两个方向：`store` 之后 `read` 必得
    /// （钳制后的）存入值。
    #[must_use]
    pub fn read(self, params: &ChannelStripParams) -> f32 {
        match self {
            Self::InputGainDb => params.input_gain_db,
            Self::OutputGainDb => params.output_gain_db,
            Self::EqEnabled => f32::from(u8::from(params.eq_enabled)),
            Self::FilterEnabled => f32::from(u8::from(params.filter_enabled)),
            Self::EqLowGain => params.eq.low_gain,
            Self::EqLowFreq => params.eq.low_freq,
            Self::EqMidGain => params.eq.mid_gain,
            Self::EqMidFreq => params.eq.mid_freq,
            Self::EqMidQ => params.eq.mid_q,
            Self::EqMid2Gain => params.eq.mid2_gain,
            Self::EqMid2Freq => params.eq.mid2_freq,
            Self::EqMid2Q => params.eq.mid2_q,
            Self::EqHighGain => params.eq.high_gain,
            Self::EqHighFreq => params.eq.high_freq,
            Self::CutoffHz => params.filter.cutoff_hz,
            Self::Resonance => params.filter.resonance,
            Self::Drive => params.filter.drive,
            Self::CompressorEnabled => f32::from(u8::from(params.compressor_enabled)),
            Self::ThresholdDb => params.compressor.threshold_db,
            Self::Ratio => params.compressor.ratio,
            Self::KneeDb => params.compressor.knee_db,
            Self::DetectorS => params.compressor.detector_s,
            Self::AttackS => params.compressor.attack_s,
            Self::ReleaseS => params.compressor.release_s,
            Self::MakeupDb => params.compressor.makeup_db,
            Self::HpfHz => params.hpf.freq_hz,
            Self::DynEqFreq => params.dyn_eq.freq_hz,
            Self::DynEqThresholdDb => params.dyn_eq.threshold_db,
            Self::DynEqMaxCutDb => params.dyn_eq.max_cut_db,
            Self::DynEqQ => params.dyn_eq.q,
            Self::DynEqRatio => params.dyn_eq.ratio,
            Self::Width => params.width,
            Self::MonoBelowHz => params.mono_below_hz,
            Self::MsMidGainDb => params.ms_mid_gain_db,
            Self::MsMidFreqHz => params.ms_mid_freq_hz,
        }
    }

    /// 把**原生绝对值**写进参数（开关：非零即真，与 `yeban_render::inserts::flag` 同式）。
    ///
    /// ⚠ 不在这里钳制：钳制是器件自己的纪律（`ChannelStrip::set_params` 内部调
    /// [`ChannelStripParams::sanitised`]）。[`Self::sanitise`] 只是把**同一次**钳制
    /// 提前算给恒等判定看。
    pub fn store(self, params: &mut ChannelStripParams, value: f32) {
        match self {
            Self::InputGainDb => params.input_gain_db = value,
            Self::OutputGainDb => params.output_gain_db = value,
            Self::EqEnabled => params.eq_enabled = value != 0.0,
            Self::FilterEnabled => params.filter_enabled = value != 0.0,
            Self::EqLowGain => params.eq.low_gain = value,
            Self::EqLowFreq => params.eq.low_freq = value,
            Self::EqMidGain => params.eq.mid_gain = value,
            Self::EqMidFreq => params.eq.mid_freq = value,
            Self::EqMidQ => params.eq.mid_q = value,
            Self::EqMid2Gain => params.eq.mid2_gain = value,
            Self::EqMid2Freq => params.eq.mid2_freq = value,
            Self::EqMid2Q => params.eq.mid2_q = value,
            Self::EqHighGain => params.eq.high_gain = value,
            Self::EqHighFreq => params.eq.high_freq = value,
            Self::CutoffHz => params.filter.cutoff_hz = value,
            Self::Resonance => params.filter.resonance = value,
            Self::Drive => params.filter.drive = value,
            Self::CompressorEnabled => params.compressor_enabled = value != 0.0,
            Self::ThresholdDb => params.compressor.threshold_db = value,
            Self::Ratio => params.compressor.ratio = value,
            Self::KneeDb => params.compressor.knee_db = value,
            Self::DetectorS => params.compressor.detector_s = value,
            Self::AttackS => params.compressor.attack_s = value,
            Self::ReleaseS => params.compressor.release_s = value,
            Self::MakeupDb => params.compressor.makeup_db = value,
            Self::HpfHz => params.hpf.freq_hz = value,
            Self::DynEqFreq => params.dyn_eq.freq_hz = value,
            Self::DynEqThresholdDb => params.dyn_eq.threshold_db = value,
            Self::DynEqMaxCutDb => params.dyn_eq.max_cut_db = value,
            Self::DynEqQ => params.dyn_eq.q = value,
            Self::DynEqRatio => params.dyn_eq.ratio = value,
            Self::Width => params.width = value,
            Self::MonoBelowHz => params.mono_below_hz = value,
            Self::MsMidGainDb => params.ms_mid_gain_db = value,
            Self::MsMidFreqHz => params.ms_mid_freq_hz = value,
        }
    }

    /// 与器件内部**同一次**钳制：把值写进一份 `DEFAULT` 参数、`sanitised()`、再读回来。
    ///
    /// ⛔ 不复制上下界：`ChannelStripParams::sanitised` 是唯一一份钳制规则（包括
    /// `cutoff_hz` 的非有限值归**上界**这条不对称裁决）。把它抄到这里必然漂移。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = ChannelStripParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// Freeverb 上**可被 `DeviceParam` 自动化落点**的字段。
///
/// 与 `reverb_of` 的静态投影**同一张拼写表**（[`Self::SPELLINGS`]）：静态投影与
/// 块边界自动化读的是同一组名字，⛔ 不写第二份。刻意**不含** `reverb_mix` /
/// `reverb_width`（与引擎 `ReverbProjection::apply` 同口径，那两个名字**不认**）。
///
/// 六个字段都是器件 `Reverb::set_params` 的入参；该函数文档承诺**零分配、可逐块**
/// ⇒ 块边界自动化不需要重新分配延迟线（`set_sample_rate` 才是分配入口）。
/// [`Self::Kind`] 是离散档位（以数值承载，见 [`ReverbKind::index`]）：
/// 自动化落到它上面时，值在块边界被量化到最近档 —— 与延迟的同步分频
/// 数字段（`SyncNum` / `SyncDen`）同款口径。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReverbField {
    /// 衰减长度（0..1）。`reverb_size`。
    Size,
    /// 尾巴高频阻尼（0..1）。`reverb_damp`。
    Damp,
    /// 湿/干平衡（0..1）。`reverb_wet` / `reverb_wet_mix`。
    Wet,
    /// 湿路预延迟（秒）。规范名 `reverb_predelay`，别名 `reverb_predelay_s`。
    Predelay,
    /// 空间类型（档位数值，见 [`ReverbKind::index`]）。`reverb_kind`。
    Kind,
    /// 混响时间（秒，T60；0 = 未设）。`reverb_decay_s` / `reverb_decay`。
    Decay,
}

impl ReverbField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[
        Self::Size,
        Self::Damp,
        Self::Wet,
        Self::Predelay,
        Self::Kind,
        Self::Decay,
    ];

    /// **全部拼写** → 字段（`9` 条 = `6` 个字段）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("reverb_size", Self::Size),
        ("reverb_damp", Self::Damp),
        ("reverb_wet", Self::Wet),
        ("reverb_wet_mix", Self::Wet),
        ("reverb_predelay", Self::Predelay),
        ("reverb_predelay_s", Self::Predelay),
        ("reverb_kind", Self::Kind),
        ("reverb_decay_s", Self::Decay),
        ("reverb_decay", Self::Decay),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::SPELLINGS
            .iter()
            .find(|(spelling, _)| name.eq_ignore_ascii_case(spelling))
            .map(|(_, field)| *field)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Size => "reverb_size",
            Self::Damp => "reverb_damp",
            Self::Wet => "reverb_wet",
            Self::Predelay => "reverb_predelay",
            Self::Kind => "reverb_kind",
            Self::Decay => "reverb_decay_s",
        }
    }

    /// 从投影参数里读这个字段。
    #[must_use]
    pub fn read(self, params: &ReverbParams) -> f32 {
        match self {
            Self::Size => params.size,
            Self::Damp => params.damp,
            Self::Wet => params.mix,
            Self::Predelay => params.predelay,
            Self::Kind => params.kind.index(),
            Self::Decay => params.decay_s,
        }
    }

    /// 把**原生绝对值**写进投影参数（⛔ 不在这里钳制：钳制在器件的 `set_params`）。
    ///
    /// ⚠ [`Self::Kind`] 例外：它的载体是枚举，没有「未钳制的中间值」可存，
    /// 写入即按 [`ReverbKind::from_f32`] 量化（四舍五入＋钳档＋非有限回落
    /// 缺省档）。这与器件侧的读数恒等：`set_params` 存的就是枚举本身。
    pub fn store(self, params: &mut ReverbParams, value: f32) {
        match self {
            Self::Size => params.size = value,
            Self::Damp => params.damp = value,
            Self::Wet => params.mix = value,
            Self::Predelay => params.predelay = value,
            Self::Kind => params.kind = ReverbKind::from_f32(value),
            Self::Decay => params.decay_s = value,
        }
    }

    /// 与 `Reverb::set_params` **同一次**钳制/回落（只给恒等判定用）。
    ///
    /// 非有限值：`size` / `damp` / `mix` 回落到 [`ReverbParams::default`] 的对应值，
    /// `predelay` / `decay_s` 回落到 `0.0`，`kind` 回落到缺省档（与器件逐字一致）。
    /// 由真实器件的网格判据钉住。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let fallback = ReverbParams::default();
        let finite = |value: f32, fallback: f32| {
            if value.is_finite() { value } else { fallback }
        };
        match self {
            Self::Size => finite(value, fallback.size).clamp(0.0, 1.0),
            Self::Damp => finite(value, fallback.damp).clamp(0.0, 1.0),
            Self::Wet => finite(value, fallback.mix).clamp(0.0, 1.0),
            Self::Predelay => finite(value, 0.0).clamp(0.0, REVERB_MAX_PREDELAY_S),
            Self::Kind => ReverbKind::from_f32(value).index(),
            Self::Decay => finite(value, 0.0).clamp(0.0, REVERB_MAX_DECAY_S),
        }
    }
}

/// 卷积混响上**可被 `DeviceParam` 自动化落点**的**标量**字段。
///
/// 刻意**不含** IR 形状（`conv_ir_decay_s` / `conv_ir_decay` / `conv_ir_seed` / `conv_ir_stereo`）：
/// 那四个是**构造期烘焙**，换值要重新合成 IR 并走 `set_impulse_response`
/// （`yeban-dsp` 文档逐字“分配入口之一”）⇒ 不是块边界能改的标量。
///
/// 四个字段都是 `ConvolutionReverb::set_params` 的入参；该函数文档承诺**零分配、
/// 可以逐块调用** ⇒ 块边界自动化不需要重烘 IR。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConvolutionField {
    /// 湿路预延迟（秒，0..0.1）。`conv_predelay*`。
    PreDelay,
    /// 干路电平（0..1）。`conv_dry`。
    Dry,
    /// 湿路电平（0..1）。`conv_wet` / `conv_wet_mix`。
    Wet,
    /// IR 增益（dB，−60..+24）。`conv_ir_gain_db` / `conv_ir_gain`。
    IrGainDb,
}

impl ConvolutionField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[Self::PreDelay, Self::Dry, Self::Wet, Self::IrGainDb];

    /// **全部拼写** → 字段（`8` 条 = `4` 个字段）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("conv_predelay_s", Self::PreDelay),
        ("conv_pre_delay_s", Self::PreDelay),
        ("conv_predelay", Self::PreDelay),
        ("conv_dry", Self::Dry),
        ("conv_wet", Self::Wet),
        ("conv_wet_mix", Self::Wet),
        ("conv_ir_gain_db", Self::IrGainDb),
        ("conv_ir_gain", Self::IrGainDb),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::SPELLINGS
            .iter()
            .find(|(spelling, _)| name.eq_ignore_ascii_case(spelling))
            .map(|(_, field)| *field)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::PreDelay => "conv_predelay_s",
            Self::Dry => "conv_dry",
            Self::Wet => "conv_wet",
            Self::IrGainDb => "conv_ir_gain_db",
        }
    }

    /// 从投影参数里读这个字段。
    #[must_use]
    pub fn read(self, params: &ConvolutionReverbParams) -> f32 {
        match self {
            Self::PreDelay => params.pre_delay_s,
            Self::Dry => params.dry,
            Self::Wet => params.wet,
            Self::IrGainDb => params.ir_gain_db,
        }
    }

    /// 把**原生绝对值**写进投影参数（⛔ 钳制在器件的 `set_params`）。
    pub fn store(self, params: &mut ConvolutionReverbParams, value: f32) {
        match self {
            Self::PreDelay => params.pre_delay_s = value,
            Self::Dry => params.dry = value,
            Self::Wet => params.wet = value,
            Self::IrGainDb => params.ir_gain_db = value,
        }
    }

    /// 与 `ConvolutionReverb::set_params` **同一次**钳制/回落（只给恒等判定用）。
    ///
    /// 上下界直接引用 `yeban-dsp` 的 `pub` 常量（`MAX_PRE_DELAY_SECONDS` /
    /// `MIN_IR_GAIN_DB` / `MAX_IR_GAIN_DB`），⛔ 不手抄数字。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let fallback = ConvolutionReverbParams::default();
        let finite = |value: f32, fallback: f32| {
            if value.is_finite() { value } else { fallback }
        };
        match self {
            Self::PreDelay => finite(value, fallback.pre_delay_s).clamp(0.0, MAX_PRE_DELAY_SECONDS),
            Self::Dry => finite(value, fallback.dry).clamp(0.0, 1.0),
            Self::Wet => finite(value, fallback.wet).clamp(0.0, 1.0),
            Self::IrGainDb => {
                finite(value, fallback.ir_gain_db).clamp(MIN_IR_GAIN_DB, MAX_IR_GAIN_DB)
            }
        }
    }
}

/// 乒乓延迟的**投影期参数**：器件的 5 个标量字段 ＋ 音符同步的 4 个输入字段。
///
/// 为什么不直接用 [`DelayParams`]：同步四字段是**投影期输入**（按工程 `bpm` 换算成
/// `time_s`），不是器件的运行参数；`delay.rs` 本单零改动 ⇒ 器件结构不能扩。
/// 投影层（`yeban-render` / `yeban-engine` 各自的 `delay_of`）先把设备参数读进
/// 这一份，再经 [`delay_params_from_stage`] 换算成器件参数。
///
/// 舞台缺省遵设计 §3.3（与器件缺省**在两处不同**：`mix = 0` ⇒ 级缺省关闭，
/// `ping_pong = true` ⇒ 功能缺省即乒乓；其余与 [`DelayParams::new`] 同值）；
/// 同步字段的缺省按设计 §3.3（关、3、8、附点）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DelayStageParams {
    /// 延迟时间（秒，写值；同步开时被换算值覆盖）。
    pub time_s: f32,
    /// 反馈量（0..0.95）。
    pub feedback: f32,
    /// 湿电平（0..1）；钳制后为 0 ⇒ 运行态不建器件（见 `-0.0` 注记）。
    pub mix: f32,
    /// 反馈高频阻尼（0..1）。
    pub damp: f32,
    /// 交叉馈送（回声左右交替）。
    pub ping_pong: bool,
    /// 音符同步开关。
    pub sync_enabled: bool,
    /// 同步分子（拍数，全音符为单位的分母体系）。
    pub sync_num: f32,
    /// 同步分母。
    pub sync_den: f32,
    /// 附点（×1.5）。
    pub sync_dotted: bool,
}

impl Default for DelayStageParams {
    fn default() -> Self {
        Self {
            time_s: 0.3,
            feedback: 0.3,
            mix: 0.0,
            damp: 0.0,
            ping_pong: true,
            sync_enabled: false,
            sync_num: 3.0,
            sync_den: 8.0,
            sync_dotted: true,
        }
    }
}

/// 乒乓延迟上**可被 `DeviceParam` 自动化落点**的字段。
///
/// 与静态投影（`delay_projection` / 引擎 `delay_of`）**同一张拼写表**
///（[`Self::SPELLINGS`]）：静态投影与块边界自动化读的是同一组名字，⛔ 不写第二份。
///
/// 同步四字段只在投影期换算：块边界写同步字段只改投影结构里的输入值，
/// 不重算 `time_s`（块边界没有 `bpm`）；同步泳道的"应用"口径见 ADR-0061。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DelayField {
    /// 延迟时间（秒）。`delay_time_s` / `delay_time`。
    TimeS,
    /// 反馈量（0..0.95）。`delay_feedback` / `delay_fb`。
    Feedback,
    /// 湿电平（0..1）。`delay_mix` / `delay_wet`。
    Mix,
    /// 反馈高频阻尼（0..1）。`delay_damp` / `delay_damping`。
    Damp,
    /// 交叉馈送开关。`delay_ping_pong` / `delay_pingpong`。
    PingPong,
    /// 音符同步开关。`delay_sync_enabled` / `delay_sync`。
    SyncEnabled,
    /// 同步分子（1..16）。`delay_sync_num`。
    SyncNum,
    /// 同步分母（1..16）。`delay_sync_den`。
    SyncDen,
    /// 附点开关。`delay_sync_dotted`。
    SyncDotted,
}

impl DelayField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[
        Self::TimeS,
        Self::Feedback,
        Self::Mix,
        Self::Damp,
        Self::PingPong,
        Self::SyncEnabled,
        Self::SyncNum,
        Self::SyncDen,
        Self::SyncDotted,
    ];

    /// **全部拼写** → 字段（`15` 条 = `9` 个字段）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("delay_time_s", Self::TimeS),
        ("delay_time", Self::TimeS),
        ("delay_feedback", Self::Feedback),
        ("delay_fb", Self::Feedback),
        ("delay_mix", Self::Mix),
        ("delay_wet", Self::Mix),
        ("delay_damp", Self::Damp),
        ("delay_damping", Self::Damp),
        ("delay_ping_pong", Self::PingPong),
        ("delay_pingpong", Self::PingPong),
        ("delay_sync_enabled", Self::SyncEnabled),
        ("delay_sync", Self::SyncEnabled),
        ("delay_sync_num", Self::SyncNum),
        ("delay_sync_den", Self::SyncDen),
        ("delay_sync_dotted", Self::SyncDotted),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::SPELLINGS
            .iter()
            .find(|(spelling, _)| name.eq_ignore_ascii_case(spelling))
            .map(|(_, field)| *field)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::TimeS => "delay_time_s",
            Self::Feedback => "delay_feedback",
            Self::Mix => "delay_mix",
            Self::Damp => "delay_damp",
            Self::PingPong => "delay_ping_pong",
            Self::SyncEnabled => "delay_sync_enabled",
            Self::SyncNum => "delay_sync_num",
            Self::SyncDen => "delay_sync_den",
            Self::SyncDotted => "delay_sync_dotted",
        }
    }

    /// 本字段是否是**开关**（读作 `1.0` / `0.0`，写时非零即真）。
    #[must_use]
    pub const fn is_flag(self) -> bool {
        matches!(self, Self::PingPong | Self::SyncEnabled | Self::SyncDotted)
    }

    /// 从投影参数里读这个字段（开关读成 `1.0` / `0.0`）。
    #[must_use]
    pub fn read(self, params: &DelayStageParams) -> f32 {
        match self {
            Self::TimeS => params.time_s,
            Self::Feedback => params.feedback,
            Self::Mix => params.mix,
            Self::Damp => params.damp,
            Self::PingPong => f32::from(u8::from(params.ping_pong)),
            Self::SyncEnabled => f32::from(u8::from(params.sync_enabled)),
            Self::SyncNum => params.sync_num,
            Self::SyncDen => params.sync_den,
            Self::SyncDotted => f32::from(u8::from(params.sync_dotted)),
        }
    }

    /// 把**原生绝对值**写进投影参数（⛔ 不在这里钳制：钳制在器件的 `process`
    /// 与 [`Self::sanitise`] 的恒等判定里）。
    pub fn store(self, params: &mut DelayStageParams, value: f32) {
        match self {
            Self::TimeS => params.time_s = value,
            Self::Feedback => params.feedback = value,
            Self::Mix => params.mix = value,
            Self::Damp => params.damp = value,
            Self::PingPong => params.ping_pong = value != 0.0,
            Self::SyncEnabled => params.sync_enabled = value != 0.0,
            Self::SyncNum => params.sync_num = value,
            Self::SyncDen => params.sync_den = value,
            Self::SyncDotted => params.sync_dotted = value != 0.0,
        }
    }

    /// 与器件**同一次**钳制/回落（只给恒等判定与运行态的建级门用）。
    ///
    /// 器件字段沿 `Delay::process` 的入口钳制（`time` 钳到 `0.001..MAX_DELAY_SECONDS`、
    /// `feedback` 钳到 `0..0.95`、`mix` / `damp` 钳到 `0..1`，非有限值回落到下界）；
    /// 同步分子/分母钳到 `1..16`（非有限值回落到缺省 3 / 8）；开关读作 `1.0` / `0.0`。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        match self {
            Self::TimeS => {
                if value.is_finite() {
                    value.clamp(0.001, MAX_DELAY_SECONDS)
                } else {
                    0.001
                }
            }
            Self::Feedback => {
                if value.is_finite() {
                    value.clamp(0.0, 0.95)
                } else {
                    0.0
                }
            }
            Self::Mix | Self::Damp => {
                if value.is_finite() {
                    value.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
            Self::PingPong | Self::SyncEnabled | Self::SyncDotted => {
                f32::from(u8::from(value != 0.0))
            }
            Self::SyncNum => {
                if value.is_finite() {
                    value.clamp(1.0, 16.0)
                } else {
                    3.0
                }
            }
            Self::SyncDen => {
                if value.is_finite() {
                    value.clamp(1.0, 16.0)
                } else {
                    8.0
                }
            }
        }
    }
}

/// 采样延迟上**可被 `DeviceParam` 自动化落点**的字段。
///
/// 手动相位对齐第一层。与 [`DelayField`] 同一款拆分：静态投影（`sample_delay_of` /
/// 引擎 `sample_delay_of`）与块边界自动化读的是同一组名字（[`Self::SPELLINGS`]），
/// ⛔ 不写第二份。**没有** `sample_delay_ms` 拼写：投影只拿到 `bpm`，没有采样率，
/// 毫秒换算不在这一层（毫秒是表现层单位，见 [`crate::sample_delay::millis_to_samples`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SampleDelayField {
    /// 延迟量（整数采样，`0..=MAX_SAMPLE_DELAY_SAMPLES`）。`sample_delay_samples` /
    /// `sample_delay`。
    Samples,
    /// 极性反转开关。`sample_delay_invert` / `sample_delay_polarity_invert`。
    Invert,
}

impl SampleDelayField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[Self::Samples, Self::Invert];

    /// **全部拼写** → 字段（`4` 条 = `2` 个字段）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("sample_delay_samples", Self::Samples),
        ("sample_delay", Self::Samples),
        ("sample_delay_invert", Self::Invert),
        ("sample_delay_polarity_invert", Self::Invert),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::SPELLINGS
            .iter()
            .find(|(spelling, _)| name.eq_ignore_ascii_case(spelling))
            .map(|(_, field)| *field)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Samples => "sample_delay_samples",
            Self::Invert => "sample_delay_invert",
        }
    }

    /// 本字段是否是**开关**（读作 `1.0` / `0.0`，写时非零即真）。
    #[must_use]
    pub const fn is_flag(self) -> bool {
        matches!(self, Self::Invert)
    }

    /// 从投影参数里读这个字段（开关读成 `1.0` / `0.0`）。
    #[must_use]
    pub fn read(self, params: &SampleDelayParams) -> f32 {
        match self {
            Self::Samples => params.delay_samples as f32,
            Self::Invert => f32::from(u8::from(params.invert)),
        }
    }

    /// 把**原生绝对值**写进投影参数（⛔ 不在这里钳制到器件域：钳制在器件的 `process`
    /// 入口；但 `usize` 字段没有\"原样存 f32\"的形态 ⇒ 小数**四舍五入**到最近整数，
    /// 非有限值**保留现值**、不编一个数）。
    pub fn store(self, params: &mut SampleDelayParams, value: f32) {
        match self {
            Self::Samples => {
                if value.is_finite() {
                    params.delay_samples =
                        value.round().clamp(0.0, MAX_SAMPLE_DELAY_SAMPLES as f32) as usize;
                }
            }
            Self::Invert => params.invert = value != 0.0,
        }
    }

    /// 与器件**同一次**钳制/回落（只给恒等判定与运行态的建级门用）。
    ///
    /// 采样数钳到 `0..=MAX_SAMPLE_DELAY_SAMPLES`（非有限值回落到 `0`）；开关读作
    /// `1.0` / `0.0`。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        match self {
            Self::Samples => {
                if value.is_finite() {
                    value.round().clamp(0.0, MAX_SAMPLE_DELAY_SAMPLES as f32)
                } else {
                    0.0
                }
            }
            Self::Invert => f32::from(u8::from(value != 0.0)),
        }
    }
}

/// 音符同步换算（投影期、控制线程做）：`time_s = 60/bpm × 4 × num/den × (附点 ? 1.5 : 1)`。
///
/// `num` / `den` 先钳到 `1..16` 再取整（拍数是整数）；结果钳到器件域
/// `0.001..MAX_DELAY_SECONDS`（84 BPM 附点二分 2.1429 s ⇒ 钳到 2.0 s）。
#[must_use]
pub fn delay_sync_time_s(bpm: f64, num: f32, den: f32, dotted: bool) -> f32 {
    let num = num.clamp(1.0, 16.0).round();
    let den = den.clamp(1.0, 16.0).round();
    let quarters = 4.0 * (f64::from(num) / f64::from(den)) * if dotted { 1.5 } else { 1.0 };
    ((60.0 / bpm) * quarters) as f32
}

/// 投影期参数 → 器件参数：同步开且 `bpm` 有效时 `time_s` 被换算值覆盖，
/// 否则保留写值（器件 `process` 入口再钳制一次）。
///
/// `bpm` 无效（非有限或 ≤ 0）时同步**不换算**（退回写值，不静默编一个速度）；
/// 该回落口径见 ADR-0061。
#[must_use]
pub fn delay_params_from_stage(stage: &DelayStageParams, bpm: f64) -> DelayParams {
    let mut params = DelayParams {
        time_s: stage.time_s,
        feedback: stage.feedback,
        mix: stage.mix,
        damp: stage.damp,
        ping_pong: stage.ping_pong,
    };
    if stage.sync_enabled && bpm.is_finite() && bpm > 0.0 {
        params.time_s = delay_sync_time_s(bpm, stage.sync_num, stage.sync_den, stage.sync_dotted)
            .clamp(0.001, MAX_DELAY_SECONDS);
    }
    params
}

/// 磁带饱和上**可被 `DeviceParam` 自动化落点**的字段。
///
/// 与 `tape_of` 的静态投影**同一张拼写表**（[`Self::SPELLINGS`]）：静态投影与
/// 块边界自动化读的是同一组名字，⛔ 不写第二份。
///
/// 十个字段都是 `TapeSaturation::set_params` 的入参；该函数文档承诺**零分配、
/// 可以逐块调用** ⇒ 块边界自动化不需要重建过采样器（`configure` 才是状态初始化入口）。
/// wow/flutter 五字段（鼓机缺口 P7）同理：深度/速率/种子在块边界改，
/// 调制相位是 `(seed, 帧号)` 的纯函数 ⇒ 改 seed 等价于重播种（与
/// [`NoiseField::Seed`] 同口径），改深度不复位帧计数、不切断延迟线。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TapeField {
    /// 饱和驱动（0..1）。`tape_drive` / `saturation_drive`。
    Drive,
    /// 干湿比（0..1）。`tape_mix` / `saturation_mix`。
    Mix,
    /// 输出补偿增益（dB，−24..+24）。`tape_trim_db` / `saturation_trim_db`。
    TrimDb,
    /// 湿路低通截止频率（Hz，2000..20000）。`tape_hf_hz` / `saturation_hf_hz`。
    HfHz,
    /// ⭐ 曲线不对称量（0..0.5；`0` ＝ 对称 ⇒ 纯奇次）。`tape_asym` / `saturation_asym`。
    ///
    /// 它产生**偶次**谐波（磁带"暖"的来源）—— `pade_tanh` 是奇函数，只出奇次。
    /// 见 `crate::tape` 模块文档的「⭐ 偶次谐波」一节。
    Asym,
    /// wow 速率（Hz，0.05..2）。`tape_wow_rate_hz` / `saturation_wow_rate_hz`。
    WowRateHz,
    /// ⭐ wow 深度（ms，0..8；`0` ＝ 无 wow）。`tape_wow_depth_ms` / `saturation_wow_depth_ms`。
    ///
    /// 延迟线长度的慢速峰值偏离；见 `crate::tape` 模块文档的「wow / flutter」节。
    WowDepthMs,
    /// flutter 速率（Hz，2..15）。`tape_flutter_rate_hz` / `saturation_flutter_rate_hz`。
    FlutterRateHz,
    /// ⭐ flutter 深度（ms，0..2；`0` ＝ 无 flutter）。`tape_flutter_depth_ms` / `saturation_flutter_depth_ms`。
    FlutterDepthMs,
    /// 调制种子（整数，0..=2²⁴−1）。`tape_seed` / `saturation_seed`。
    Seed,
}

impl TapeField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[
        Self::Drive,
        Self::Mix,
        Self::TrimDb,
        Self::HfHz,
        Self::Asym,
        Self::WowRateHz,
        Self::WowDepthMs,
        Self::FlutterRateHz,
        Self::FlutterDepthMs,
        Self::Seed,
    ];

    /// **全部拼写** → 字段（`20` 条 = `10` 个字段）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("tape_drive", Self::Drive),
        ("saturation_drive", Self::Drive),
        ("tape_mix", Self::Mix),
        ("saturation_mix", Self::Mix),
        ("tape_trim_db", Self::TrimDb),
        ("saturation_trim_db", Self::TrimDb),
        ("tape_hf_hz", Self::HfHz),
        ("saturation_hf_hz", Self::HfHz),
        ("tape_asym", Self::Asym),
        ("saturation_asym", Self::Asym),
        ("tape_wow_rate_hz", Self::WowRateHz),
        ("saturation_wow_rate_hz", Self::WowRateHz),
        ("tape_wow_depth_ms", Self::WowDepthMs),
        ("saturation_wow_depth_ms", Self::WowDepthMs),
        ("tape_flutter_rate_hz", Self::FlutterRateHz),
        ("saturation_flutter_rate_hz", Self::FlutterRateHz),
        ("tape_flutter_depth_ms", Self::FlutterDepthMs),
        ("saturation_flutter_depth_ms", Self::FlutterDepthMs),
        ("tape_seed", Self::Seed),
        ("saturation_seed", Self::Seed),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::SPELLINGS
            .iter()
            .find(|(spelling, _)| name.eq_ignore_ascii_case(spelling))
            .map(|(_, field)| *field)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Drive => "tape_drive",
            Self::Mix => "tape_mix",
            Self::TrimDb => "tape_trim_db",
            Self::HfHz => "tape_hf_hz",
            Self::Asym => "tape_asym",
            Self::WowRateHz => "tape_wow_rate_hz",
            Self::WowDepthMs => "tape_wow_depth_ms",
            Self::FlutterRateHz => "tape_flutter_rate_hz",
            Self::FlutterDepthMs => "tape_flutter_depth_ms",
            Self::Seed => "tape_seed",
        }
    }

    /// 从投影参数里读这个字段。
    #[must_use]
    pub fn read(self, params: &TapeParams) -> f32 {
        match self {
            Self::Drive => params.drive,
            Self::Mix => params.mix,
            Self::TrimDb => params.trim_db,
            Self::HfHz => params.hf_hz,
            Self::Asym => params.asym,
            Self::WowRateHz => params.wow_rate_hz,
            Self::WowDepthMs => params.wow_depth_ms,
            Self::FlutterRateHz => params.flutter_rate_hz,
            Self::FlutterDepthMs => params.flutter_depth_ms,
            Self::Seed => params.seed,
        }
    }

    /// 把**原生绝对值**写进投影参数（⛔ 不在这里钳制：钳制在器件的 `set_params`）。
    pub fn store(self, params: &mut TapeParams, value: f32) {
        match self {
            Self::Drive => params.drive = value,
            Self::Mix => params.mix = value,
            Self::TrimDb => params.trim_db = value,
            Self::HfHz => params.hf_hz = value,
            Self::Asym => params.asym = value,
            Self::WowRateHz => params.wow_rate_hz = value,
            Self::WowDepthMs => params.wow_depth_ms = value,
            Self::FlutterRateHz => params.flutter_rate_hz = value,
            Self::FlutterDepthMs => params.flutter_depth_ms = value,
            Self::Seed => params.seed = value,
        }
    }

    /// 与器件内部**同一次**钳制：把值写进一份 `DEFAULT` 参数、`sanitised()`、再读回来。
    ///
    /// ⛔ 不复制上下界：[`TapeParams::sanitised`] 是唯一一份钳制规则。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = TapeParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 插入式限制器上**可被 `DeviceParam` 自动化落点**的字段。
///
/// 与 `limiter_of` 的静态投影**同一张拼写表**（[`Self::SPELLINGS`]）。
///
/// 五个字段全部是 `Limiter::configure` 的入参；`configure` 不分配、不动状态
/// ⇒ 块边界自动化可以逐块调用（与 `TapeSaturation::set_params` 同一纪律）。
///
/// ⚠ `Lookahead` 是唯一一个**改了会动延迟**的字段：`configure` 允许改，
/// 但渲染侧的上报延迟（`DeviceDefinition::latency_samples`）只在建立渲染计划时读一次，
/// 播放途中改前瞻会让补偿量与真实延迟脱钩。判据见 `inserts.rs` 的
/// `limiter_latency_is_reported_from_the_projection`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LimiterField {
    /// 阈值（dBFS，−30..0）。`limiter_threshold_db`。
    ThresholdDb,
    /// 天花板（dBFS，−6..0）。`limiter_ceiling_db`。
    CeilingDb,
    /// 释放时间（ms，10..1000）。`limiter_release_ms`。
    ReleaseMs,
    /// 前瞻（帧，1..192）。`limiter_lookahead`。
    Lookahead,
    /// 真峰值检测开关。`limiter_true_peak`。
    TruePeak,
}

impl LimiterField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[
        Self::ThresholdDb,
        Self::CeilingDb,
        Self::ReleaseMs,
        Self::Lookahead,
        Self::TruePeak,
    ];

    /// **全部拼写** → 字段（`5` 条 = `5` 个字段）。
    ///
    /// ⛔ 不提供 `threshold_db` / `ceiling_db` 这类裸名：它们与压缩器的
    /// `threshold_db` 同名，`recognise()` 只认第一个命中者 —— 裸名会让"限制器的阈值"
    /// 悄悄写进压缩器。这也与 `tape_` / `delay_` / `conv_` 的前缀惯例一致。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("limiter_threshold_db", Self::ThresholdDb),
        ("limiter_ceiling_db", Self::CeilingDb),
        ("limiter_release_ms", Self::ReleaseMs),
        ("limiter_lookahead", Self::Lookahead),
        ("limiter_true_peak", Self::TruePeak),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::SPELLINGS
            .iter()
            .find(|(spelling, _)| name.eq_ignore_ascii_case(spelling))
            .map(|(_, field)| *field)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::ThresholdDb => "limiter_threshold_db",
            Self::CeilingDb => "limiter_ceiling_db",
            Self::ReleaseMs => "limiter_release_ms",
            Self::Lookahead => "limiter_lookahead",
            Self::TruePeak => "limiter_true_peak",
        }
    }

    /// 本字段是否是**开关**（读作 `1.0` / `0.0`）。
    #[must_use]
    pub const fn is_flag(self) -> bool {
        matches!(self, Self::TruePeak)
    }

    /// 从参数结构里读这个字段。
    #[must_use]
    pub fn read(self, params: &crate::limiter::LimiterParams) -> f32 {
        match self {
            Self::ThresholdDb => params.threshold_db,
            Self::CeilingDb => params.ceiling_db,
            Self::ReleaseMs => params.release_ms,
            Self::Lookahead => params.lookahead,
            Self::TruePeak => f32::from(u8::from(params.true_peak > 0.5)),
        }
    }

    /// 把**原生绝对值**写进参数结构（⛔ 不在这里钳制：钳制在 `sanitised()`）。
    pub fn store(self, params: &mut crate::limiter::LimiterParams, value: f32) {
        match self {
            Self::ThresholdDb => params.threshold_db = value,
            Self::CeilingDb => params.ceiling_db = value,
            Self::ReleaseMs => params.release_ms = value,
            Self::Lookahead => params.lookahead = value,
            Self::TruePeak => params.true_peak = if value != 0.0 { 1.0 } else { 0.0 },
        }
    }

    /// 与器件**同一次**钳制：把值写进一份 `DEFAULT`、`sanitised()`、再读回来。
    ///
    /// ⛔ 不复制上下界：[`crate::limiter::LimiterParams::sanitised`] 是唯一一份规则。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = crate::limiter::LimiterParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 软削波器上**可被 `DeviceParam` 自动化落点**的字段（第五份报告 C-1）。
///
/// 与 `clipper_of` 的静态投影**同一张拼写表**（[`Self::SPELLINGS`]），
/// 全部带 `clipper_` 前缀（⛔ 不提供裸 `drive` / `mix`：会撞通道条与磁带）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ClipperField {
    /// 输入驱动（dB，0..24）。`clipper_drive_db`。
    DriveDb,
    /// 削波渐近线（dBFS，−6..0）。`clipper_ceiling_db`。
    CeilingDb,
    /// 软膝宽度（dB，0..6）。`clipper_knee_db`。
    KneeDb,
    /// 干湿比（0..1）。`clipper_mix`。
    Mix,
    /// 过采样倍数（1/2/4/8）。`clipper_oversample`。
    Oversample,
}

impl ClipperField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[
        Self::DriveDb,
        Self::CeilingDb,
        Self::KneeDb,
        Self::Mix,
        Self::Oversample,
    ];

    /// **全部拼写** → 字段（`5` 条 = `5` 个字段）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("clipper_drive_db", Self::DriveDb),
        ("clipper_ceiling_db", Self::CeilingDb),
        ("clipper_knee_db", Self::KneeDb),
        ("clipper_mix", Self::Mix),
        ("clipper_oversample", Self::Oversample),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::SPELLINGS
            .iter()
            .find(|(spelling, _)| name.eq_ignore_ascii_case(spelling))
            .map(|(_, field)| *field)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::DriveDb => "clipper_drive_db",
            Self::CeilingDb => "clipper_ceiling_db",
            Self::KneeDb => "clipper_knee_db",
            Self::Mix => "clipper_mix",
            Self::Oversample => "clipper_oversample",
        }
    }

    /// 本字段是否是**开关**（削波器没有开关字段）。
    #[must_use]
    pub const fn is_flag(self) -> bool {
        false
    }

    /// 从参数结构里读这个字段。
    #[must_use]
    pub fn read(self, params: &ClipperParams) -> f32 {
        match self {
            Self::DriveDb => params.drive_db,
            Self::CeilingDb => params.ceiling_db,
            Self::KneeDb => params.knee_db,
            Self::Mix => params.mix,
            Self::Oversample => params.oversample,
        }
    }

    /// 把**原生绝对值**写进参数结构（⛔ 不在这里钳制：钳制在 `sanitised()`）。
    pub fn store(self, params: &mut ClipperParams, value: f32) {
        match self {
            Self::DriveDb => params.drive_db = value,
            Self::CeilingDb => params.ceiling_db = value,
            Self::KneeDb => params.knee_db = value,
            Self::Mix => params.mix = value,
            Self::Oversample => params.oversample = value,
        }
    }

    /// 与器件**同一次**钳制：把值写进一份 `DEFAULT`、`sanitised()`、再读回来。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = ClipperParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 瞬态塑形上**可被 `DeviceParam` 自动化落点**的字段（鼓机缺口 D3 接线）。
///
/// 与 `transient_of` 的静态投影**同一张拼写表**（[`Self::SPELLINGS`]），
/// 全部带 `transient_` 前缀（⛔ 不提供裸 `attack` / `sustain`：`attack`
/// 已是通道条压缩起振时间的别名，裸名会把塑形量悄悄写进压缩器）。
///
/// 器件（`TransientShaper`）不持有参数：参数按块传入 `process`，因此块边界
/// 自动化只需改运行态保存的那一份 [`TransientParams`]，无 `set_params` 往返
/// （与乒乓延迟的运行口径同款）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TransientField {
    /// 起音瞬态强度（−1..1；`+` 抬起音、 `-` 压起音）。`transient_attack`。
    Attack,
    /// 延音包络强度（−1..1；`+` 抬尾巴、 `-` 收尾巴）。`transient_sustain`。
    Sustain,
}

impl TransientField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[Self::Attack, Self::Sustain];

    /// **全部拼写** → 字段（`2` 条 = `2` 个字段；⛔ 无别名，理由见类型文档）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("transient_attack", Self::Attack),
        ("transient_sustain", Self::Sustain),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::SPELLINGS
            .iter()
            .find(|(spelling, _)| name.eq_ignore_ascii_case(spelling))
            .map(|(_, field)| *field)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Attack => "transient_attack",
            Self::Sustain => "transient_sustain",
        }
    }

    /// 本字段是否是**开关**（瞬态塑形没有开关字段）。
    #[must_use]
    pub const fn is_flag(self) -> bool {
        false
    }

    /// 从参数结构里读这个字段。
    #[must_use]
    pub fn read(self, params: &TransientParams) -> f32 {
        match self {
            Self::Attack => params.attack_amt,
            Self::Sustain => params.sustain_amt,
        }
    }

    /// 把**原生绝对值**写进参数结构（⛔ 不在这里钳制：钳制在 `sanitised()`）。
    pub fn store(self, params: &mut TransientParams, value: f32) {
        match self {
            Self::Attack => params.attack_amt = value,
            Self::Sustain => params.sustain_amt = value,
        }
    }

    /// 与器件**同一次**钳制：把值写进一份 `DEFAULT`、`sanitised()`、再读回来。
    ///
    /// ⛔ 不复制上下界：[`TransientParams::sanitised`] 是唯一一份规则。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = TransientParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 比特碾碎上**可被 `DeviceParam` 自动化落点**的字段（鼓机缺口 D4 接线）。
///
/// 与 `crusher_of` 的静态投影**同一张拼写表**（[`Self::SPELLINGS`]），
/// 全部带 `crush_` 前缀（⛔ 不提供裸 `bits` / `down` / `aa`：过泛的裸名
/// 会与未来器件撞名，与 `limiter_` / `clipper_` 的前缀惯例一致）。
///
/// 器件（`BitCrusher`）不持有参数：参数按块传入 `process`，块边界自动化
/// 只改运行态保存的那一份 [`CrushParams`]（与 [`TransientField`] 同款）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CrusherField {
    /// 量化位数（4..16）。`crush_bits`。
    Bits,
    /// 采样保持除数（1..64）。`crush_down`。
    Down,
    /// 抗混叠量（0..1）。`crush_aa`。
    Aa,
}

impl CrusherField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[Self::Bits, Self::Down, Self::Aa];

    /// **全部拼写** → 字段（`3` 条 = `3` 个字段；⛔ 无别名，理由见类型文档）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("crush_bits", Self::Bits),
        ("crush_down", Self::Down),
        ("crush_aa", Self::Aa),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::SPELLINGS
            .iter()
            .find(|(spelling, _)| name.eq_ignore_ascii_case(spelling))
            .map(|(_, field)| *field)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Bits => "crush_bits",
            Self::Down => "crush_down",
            Self::Aa => "crush_aa",
        }
    }

    /// 本字段是否是**开关**（比特碾碎没有开关字段）。
    #[must_use]
    pub const fn is_flag(self) -> bool {
        false
    }

    /// 从参数结构里读这个字段。
    #[must_use]
    pub fn read(self, params: &CrushParams) -> f32 {
        match self {
            Self::Bits => params.bits,
            Self::Down => params.down,
            Self::Aa => params.aa,
        }
    }

    /// 把**原生绝对值**写进参数结构（⛔ 不在这里钳制：钳制在 `sanitised()`）。
    pub fn store(self, params: &mut CrushParams, value: f32) {
        match self {
            Self::Bits => params.bits = value,
            Self::Down => params.down = value,
            Self::Aa => params.aa = value,
        }
    }

    /// 与器件**同一次**钳制：把值写进一份 `DEFAULT`、`sanitised()`、再读回来。
    ///
    /// ⛔ 不复制上下界：[`CrushParams::sanitised`] 是唯一一份规则。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = CrushParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 噪声源上**可被 `DeviceParam` 自动化落点**的字段（鼓机缺口 D5 新器件）。
///
/// 与 `noise_of` 的静态投影**同一张拼写表**（[`Self::SPELLINGS`]），全部带
/// `noise_` 前缀（⛔ 不提供裸 `level` / `seed`：过泛的裸名会与未来器件
/// 撞名，与 `limiter_` / `clipper_` / `crush_` 的前缀惯例一致）。
///
/// 器件（`NoiseSource`）按块读参数：块边界自动化改运行态保存的那一份
/// [`NoiseParams`]，`process_in_place` 下一块自然读到；`seed` 在块头与
/// 当前种子不同 ⇒ 重播种（见 `noise_source` 模块文档的确定性口径）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NoiseField {
    /// 连续底噪电平（0..1）。`noise_level`。
    Level,
    /// 噪声颜色（0 = 白、1 = 粉红）。`noise_color`。
    Color,
    /// 爆裂声密度（次/秒/声道）。`noise_crackle_density`。
    CrackleDensity,
    /// 爆裂声电平（0..1）。`noise_crackle_level`。
    CrackleLevel,
    /// 随机种子（0..=2²⁴−1，取整）。`noise_seed`。
    Seed,
}

impl NoiseField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[
        Self::Level,
        Self::Color,
        Self::CrackleDensity,
        Self::CrackleLevel,
        Self::Seed,
    ];

    /// **全部拼写** → 字段（`5` 条 = `5` 个字段；⛔ 无别名，理由见类型文档）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("noise_level", Self::Level),
        ("noise_color", Self::Color),
        ("noise_crackle_density", Self::CrackleDensity),
        ("noise_crackle_level", Self::CrackleLevel),
        ("noise_seed", Self::Seed),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::SPELLINGS
            .iter()
            .find(|(spelling, _)| name.eq_ignore_ascii_case(spelling))
            .map(|(_, field)| *field)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Level => "noise_level",
            Self::Color => "noise_color",
            Self::CrackleDensity => "noise_crackle_density",
            Self::CrackleLevel => "noise_crackle_level",
            Self::Seed => "noise_seed",
        }
    }

    /// 本字段是否是**开关**（噪声源没有开关字段）。
    #[must_use]
    pub const fn is_flag(self) -> bool {
        false
    }

    /// 从参数结构里读这个字段。
    #[must_use]
    pub fn read(self, params: &NoiseParams) -> f32 {
        match self {
            Self::Level => params.level,
            Self::Color => params.color,
            Self::CrackleDensity => params.crackle_density,
            Self::CrackleLevel => params.crackle_level,
            Self::Seed => params.seed,
        }
    }

    /// 把**原生绝对值**写进参数结构（⛔ 不在这里钳制：钳制在 `sanitised()`）。
    pub fn store(self, params: &mut NoiseParams, value: f32) {
        match self {
            Self::Level => params.level = value,
            Self::Color => params.color = value,
            Self::CrackleDensity => params.crackle_density = value,
            Self::CrackleLevel => params.crackle_level = value,
            Self::Seed => params.seed = value,
        }
    }

    /// 与器件**同一次**钳制：把值写进一份 `DEFAULT`、`sanitised()`、再读回来。
    ///
    /// ⛔ 不复制上下界：[`NoiseParams::sanitised`] 是唯一一份规则。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = NoiseParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 一条 `DeviceParam` 泳道在离线插入链上的**落点**：器件族 ＋ 字段。
///
/// [`Self::from_name`] 是“哪个名字有落点”的**唯一**判定处：静态投影
/// （`strip_of` / `tape_of` / `reverb_of` / `convolution_of`）与块边界自动化都从这张表出发。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeviceParamField {
    /// 通道条字段。
    Strip(StripField),
    /// 磁带饱和标量字段。
    Tape(TapeField),
    /// Freeverb 标量字段。
    Reverb(ReverbField),
    /// 卷积混响**标量**字段。
    Convolution(ConvolutionField),
    /// 乒乓延迟字段。
    Delay(DelayField),
    /// 插入式限制器字段。
    Limiter(LimiterField),
    /// 软削波器字段。
    Clipper(ClipperField),
    /// 瞬态塑形字段（D3 接线）。
    Transient(TransientField),
    /// 比特碾碎字段（D4 接线）。
    Crusher(CrusherField),
    /// 噪声源字段（D5 新器件）。
    Noise(NoiseField),
    /// 采样延迟字段（手动相位对齐第一层）。
    SampleDelay(SampleDelayField),
    /// 调制效果字段（`T-FIX-2012500`；族 + 字段）。
    Modulation(ModulationKind, ModulationField),
}

/// 强制实例化按**器件族**分开。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeviceParamFamily {
    /// 通道条。
    Strip,
    /// 磁带饱和。
    Saturation,
    /// Freeverb。
    Reverb,
    /// 卷积混响。
    Convolution,
    /// 乒乓延迟。
    Delay,
    /// 限制器。
    Limiter,
    /// 软削波器。
    Clipper,
    /// 瞬态塑形（D3 接线）。
    Transient,
    /// 比特碾碎（D4 接线）。
    Crusher,
    /// 噪声源（D5 新器件）。
    Noise,
    /// 采样延迟（手动相位对齐第一层）。
    SampleDelay,
    /// 调制效果（合唱 / 镶边 / 颤音）。
    Modulation,
}

impl DeviceParamField {
    /// 名字 → 落点（大小写不敏感）。顺序：通道条 → 饱和 → 混响 → 卷积 → 延迟
    /// → 限制器 → 削波器 → 瞬态塑形 → 比特碾碎 → 噪声源 → 采样延迟（各族拼写互不重叠，
    /// 顺序只定撞名时的优先级）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        StripField::from_name(name)
            .map(Self::Strip)
            .or_else(|| TapeField::from_name(name).map(Self::Tape))
            .or_else(|| ReverbField::from_name(name).map(Self::Reverb))
            .or_else(|| ConvolutionField::from_name(name).map(Self::Convolution))
            .or_else(|| DelayField::from_name(name).map(Self::Delay))
            .or_else(|| LimiterField::from_name(name).map(Self::Limiter))
            .or_else(|| ClipperField::from_name(name).map(Self::Clipper))
            .or_else(|| TransientField::from_name(name).map(Self::Transient))
            .or_else(|| CrusherField::from_name(name).map(Self::Crusher))
            .or_else(|| NoiseField::from_name(name).map(Self::Noise))
            .or_else(|| SampleDelayField::from_name(name).map(Self::SampleDelay))
            .or_else(|| {
                ModulationField::from_name(name).map(|(kind, field)| Self::Modulation(kind, field))
            })
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Strip(field) => field.canonical_name(),
            Self::Tape(field) => field.canonical_name(),
            Self::Reverb(field) => field.canonical_name(),
            Self::Convolution(field) => field.canonical_name(),
            Self::Delay(field) => field.canonical_name(),
            Self::Limiter(field) => field.canonical_name(),
            Self::Clipper(field) => field.canonical_name(),
            Self::Transient(field) => field.canonical_name(),
            Self::Crusher(field) => field.canonical_name(),
            Self::Noise(field) => field.canonical_name(),
            Self::SampleDelay(field) => field.canonical_name(),
            Self::Modulation(kind, field) => field.canonical_name(kind),
        }
    }

    /// 器件族（强制实例化用）。
    #[must_use]
    pub const fn family(self) -> DeviceParamFamily {
        match self {
            Self::Strip(_) => DeviceParamFamily::Strip,
            Self::Tape(_) => DeviceParamFamily::Saturation,
            Self::Reverb(_) => DeviceParamFamily::Reverb,
            Self::Convolution(_) => DeviceParamFamily::Convolution,
            Self::Delay(_) => DeviceParamFamily::Delay,
            Self::Limiter(_) => DeviceParamFamily::Limiter,
            Self::Clipper(_) => DeviceParamFamily::Clipper,
            Self::Transient(_) => DeviceParamFamily::Transient,
            Self::Crusher(_) => DeviceParamFamily::Crusher,
            Self::Noise(_) => DeviceParamFamily::Noise,
            Self::SampleDelay(_) => DeviceParamFamily::SampleDelay,
            Self::Modulation(..) => DeviceParamFamily::Modulation,
        }
    }

    /// 与器件**同一次**钳制/回落（只给恒等判定用）。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        match self {
            Self::Strip(field) => field.sanitise(value),
            Self::Tape(field) => field.sanitise(value),
            Self::Reverb(field) => field.sanitise(value),
            Self::Convolution(field) => field.sanitise(value),
            Self::Delay(field) => field.sanitise(value),
            Self::Limiter(field) => field.sanitise(value),
            Self::Clipper(field) => field.sanitise(value),
            Self::Transient(field) => field.sanitise(value),
            Self::Crusher(field) => field.sanitise(value),
            Self::Noise(field) => field.sanitise(value),
            Self::SampleDelay(field) => field.sanitise(value),
            Self::Modulation(kind, field) => field.sanitise(kind, value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 84 BPM 音符同步换算表（设计 §3.3 的数值逐项断言；附点二分换算值为 2.142857，
    /// 钳制到 2.0 s 发生在 `delay_params_from_stage`，不在纯换算里）。
    #[test]
    fn delay_sync_conversion_table_at_84_bpm() {
        let bpm = 84.0;
        let cases = [
            (1.0, 8.0, false, 0.357_142_87),
            (1.0, 8.0, true, 0.535_714_27),
            (1.0, 4.0, false, 0.714_285_73),
            (1.0, 4.0, true, 1.071_428_5),
            (1.0, 2.0, false, 1.428_571_5),
            (1.0, 2.0, true, 2.142_857),
        ];
        for (num, den, dotted, expected) in cases {
            let got = delay_sync_time_s(bpm, num, den, dotted);
            assert!(
                (got - expected).abs() < 1e-4,
                "84 BPM {num}/{den} dotted={dotted}：期望 {expected}，实得 {got}"
            );
        }
        // 钳制在换算的下一层：附点二分经 `delay_params_from_stage` 落到 2.0 s。
        let stage = DelayStageParams {
            sync_enabled: true,
            sync_num: 1.0,
            sync_den: 2.0,
            sync_dotted: true,
            ..DelayStageParams::default()
        };
        assert_eq!(delay_params_from_stage(&stage, bpm).time_s, 2.0);
    }

    /// 同步关 ⇒ 保留写值；bpm 无效 ⇒ 同步不换算（退回写值，不编速度）。
    #[test]
    fn delay_sync_off_or_bad_bpm_keeps_written_time() {
        let mut stage = DelayStageParams {
            time_s: 0.5,
            ..Default::default()
        };
        assert_eq!(
            delay_params_from_stage(&stage, 120.0).time_s,
            0.5,
            "同步关时写值原样进器件"
        );
        stage.sync_enabled = true;
        stage.sync_num = 1.0;
        stage.sync_den = 2.0;
        stage.sync_dotted = true;
        for bad_bpm in [f64::NAN, f64::INFINITY, 0.0, -120.0] {
            assert_eq!(
                delay_params_from_stage(&stage, bad_bpm).time_s,
                0.5,
                "bpm={bad_bpm} 时同步不换算"
            );
        }
        assert!(
            (delay_params_from_stage(&stage, 84.0).time_s - 2.0).abs() < f32::EPSILON,
            "84 BPM 附点二分换算后钳到 2.0 s"
        );
    }

    /// 延迟拼写表：规范名与别名指向同一字段。
    #[test]
    fn delay_spellings_resolve_to_the_same_field() {
        for field in DelayField::ALL {
            assert_eq!(
                DelayField::from_name(field.canonical_name()),
                Some(*field),
                "规范名 {} 必须解析",
                field.canonical_name()
            );
        }
        for (alias, field) in [
            ("delay_time", DelayField::TimeS),
            ("delay_fb", DelayField::Feedback),
            ("delay_wet", DelayField::Mix),
            ("delay_damping", DelayField::Damp),
            ("delay_pingpong", DelayField::PingPong),
            ("delay_sync", DelayField::SyncEnabled),
        ] {
            assert_eq!(
                DelayField::from_name(alias),
                Some(field),
                "别名 {alias} 必须指向同一字段"
            );
        }
        assert_eq!(DelayField::SPELLINGS.len(), 15, "延迟拼写共 15 条");
    }

    /// 采样延迟字段表：规范名往返、别名指向同一字段、拼写数钉死；`store` 的小数
    /// 四舍五入、非有限保留现值、越界钳制；合流解析落到采样延迟族。
    #[test]
    fn sample_delay_field_spellings_round_trip() {
        for field in SampleDelayField::ALL {
            assert_eq!(
                SampleDelayField::from_name(field.canonical_name()),
                Some(*field),
                "规范名必须往返"
            );
            assert_eq!(
                SampleDelayField::from_name(&field.canonical_name().to_ascii_uppercase()),
                Some(*field),
                "大小写不敏感"
            );
            assert_eq!(
                DeviceParamField::from_name(field.canonical_name()),
                Some(DeviceParamField::SampleDelay(*field)),
                "合流解析必须落到采样延迟族"
            );
            assert_eq!(
                DeviceParamField::SampleDelay(*field).family(),
                DeviceParamFamily::SampleDelay
            );
        }
        for (alias, field) in [
            ("sample_delay", SampleDelayField::Samples),
            ("sample_delay_polarity_invert", SampleDelayField::Invert),
        ] {
            assert_eq!(
                SampleDelayField::from_name(alias),
                Some(field),
                "别名 {alias} 必须指向同一字段"
            );
        }
        assert_eq!(SampleDelayField::SPELLINGS.len(), 4, "采样延迟拼写共 4 条");
        assert_eq!(SampleDelayField::ALL.len(), 2, "采样延迟共 2 个字段");
        assert!(SampleDelayField::Invert.is_flag());
        assert!(!SampleDelayField::Samples.is_flag());
        // 别名经合流枚举也指向同一字段；合流 `sanitise` 与族内同解。
        assert_eq!(
            DeviceParamField::from_name("sample_delay"),
            Some(DeviceParamField::SampleDelay(SampleDelayField::Samples)),
            "别名 sample_delay 必须经合流落到采样延迟族"
        );
        assert_eq!(
            DeviceParamField::from_name("sample_delay_polarity_invert"),
            Some(DeviceParamField::SampleDelay(SampleDelayField::Invert)),
            "别名 sample_delay_polarity_invert 必须经合流落到采样延迟族"
        );
        assert_eq!(
            DeviceParamField::SampleDelay(SampleDelayField::Samples).sanitise(240.4),
            240.0
        );
        assert_eq!(
            DeviceParamField::SampleDelay(SampleDelayField::Samples).sanitise(f32::NAN),
            0.0
        );
        assert_eq!(
            DeviceParamField::SampleDelay(SampleDelayField::Invert).sanitise(0.5),
            1.0
        );

        let mut params = SampleDelayParams::new();
        SampleDelayField::Samples.store(&mut params, 240.4);
        assert_eq!(params.delay_samples, 240, "240.4 四舍五入到 240");
        SampleDelayField::Samples.store(&mut params, 240.5);
        assert_eq!(
            params.delay_samples, 241,
            "240.5 四舍五入到 241（half away from zero）"
        );
        SampleDelayField::Samples.store(&mut params, f32::NAN);
        assert_eq!(params.delay_samples, 241, "非有限保留现值");
        SampleDelayField::Samples.store(&mut params, -5.0);
        assert_eq!(params.delay_samples, 0, "负数钳到 0");
        SampleDelayField::Samples.store(&mut params, 999_999.0);
        assert_eq!(
            params.delay_samples, MAX_SAMPLE_DELAY_SAMPLES,
            "越界钳到上限"
        );
        SampleDelayField::Invert.store(&mut params, 1.0);
        assert!(params.invert);
        assert_eq!(SampleDelayField::Invert.read(&params), 1.0);
        assert_eq!(
            SampleDelayField::Samples.read(&params),
            MAX_SAMPLE_DELAY_SAMPLES as f32
        );
        SampleDelayField::Invert.store(&mut params, 0.0);
        assert!(!params.invert);
    }

    /// 瞬态塑形字段表（D3 接线）：规范名往返、拼写数钉死、合流解析、
    /// `sanitise` 与器件钳制同解；裸 `attack` 必须仍归通道条压缩（撞名防线）。
    #[test]
    fn transient_field_spellings_round_trip() {
        for field in TransientField::ALL {
            assert_eq!(
                TransientField::from_name(field.canonical_name()),
                Some(*field),
                "规范名 {} 必须解析",
                field.canonical_name()
            );
            assert_eq!(
                DeviceParamField::from_name(field.canonical_name()),
                Some(DeviceParamField::Transient(*field)),
                "合流解析必须落到瞬态族"
            );
            assert_eq!(
                DeviceParamField::Transient(*field).family(),
                DeviceParamFamily::Transient
            );
            assert!(!field.is_flag());
        }
        assert_eq!(TransientField::SPELLINGS.len(), 2, "瞬态拼写共 2 条");
        assert_eq!(TransientField::ALL.len(), 2, "瞬态共 2 个字段");
        // 撞名防线：裸 `attack` 是压缩起振的别名，绝不能被塑形族抢走。
        assert_eq!(
            DeviceParamField::from_name("attack"),
            Some(DeviceParamField::Strip(StripField::AttackS)),
            "裸 attack 必须仍归通道条压缩"
        );
        assert_eq!(TransientField::Attack.sanitise(2.5), 1.0);
        assert_eq!(TransientField::Sustain.sanitise(-2.5), -1.0);
        assert_eq!(TransientField::Attack.sanitise(f32::NAN), 0.0);
        let mut params = TransientParams::DEFAULT;
        TransientField::Attack.store(&mut params, 0.45);
        assert_eq!(TransientField::Attack.read(&params), 0.45);
    }

    /// 比特碾碎字段表（D4 接线）：规范名往返、拼写数钉死、合流解析、
    /// `sanitise` 与器件钳制同解。
    #[test]
    fn crusher_field_spellings_round_trip() {
        for field in CrusherField::ALL {
            assert_eq!(
                CrusherField::from_name(field.canonical_name()),
                Some(*field),
                "规范名 {} 必须解析",
                field.canonical_name()
            );
            assert_eq!(
                DeviceParamField::from_name(field.canonical_name()),
                Some(DeviceParamField::Crusher(*field)),
                "合流解析必须落到碾碎族"
            );
            assert_eq!(
                DeviceParamField::Crusher(*field).family(),
                DeviceParamFamily::Crusher
            );
            assert!(!field.is_flag());
        }
        assert_eq!(CrusherField::SPELLINGS.len(), 3, "碾碎拼写共 3 条");
        assert_eq!(CrusherField::ALL.len(), 3, "碾碎共 3 个字段");
        assert_eq!(CrusherField::Bits.sanitise(99.0), 16.0);
        assert_eq!(CrusherField::Bits.sanitise(2.0), 4.0);
        assert_eq!(CrusherField::Down.sanitise(0.0), 1.0);
        assert_eq!(CrusherField::Down.sanitise(100.0), 64.0);
        assert_eq!(CrusherField::Aa.sanitise(f32::NAN), 0.0);
        let mut params = CrushParams::DEFAULT;
        CrusherField::Bits.store(&mut params, 10.0);
        assert_eq!(CrusherField::Bits.read(&params), 10.0);
    }

    /// 噪声源字段表（D5 新器件）：规范名往返、拼写数钉死、合流解析、
    /// `sanitise` 与器件钳制同解；裸 `level` / `seed` 必须无落点（撞名防线）。
    #[test]
    fn noise_field_spellings_round_trip() {
        for field in NoiseField::ALL {
            assert_eq!(
                NoiseField::from_name(field.canonical_name()),
                Some(*field),
                "规范名 {} 必须解析",
                field.canonical_name()
            );
            assert_eq!(
                DeviceParamField::from_name(field.canonical_name()),
                Some(DeviceParamField::Noise(*field)),
                "合流解析必须落到噪声族"
            );
            assert_eq!(
                DeviceParamField::Noise(*field).family(),
                DeviceParamFamily::Noise
            );
            assert!(!field.is_flag());
        }
        assert_eq!(NoiseField::SPELLINGS.len(), 5, "噪声拼写共 5 条");
        assert_eq!(NoiseField::ALL.len(), 5, "噪声共 5 个字段");
        // 撞名防线：裸名过泛，绝不能被噪声族抢走。
        assert_eq!(DeviceParamField::from_name("level"), None);
        assert_eq!(DeviceParamField::from_name("seed"), None);
        assert_eq!(NoiseField::Level.sanitise(2.5), 1.0);
        assert_eq!(NoiseField::Level.sanitise(f32::NAN), 0.0);
        assert_eq!(NoiseField::Color.sanitise(f32::NAN), 1.0);
        assert_eq!(NoiseField::CrackleDensity.sanitise(999.0), 240.0);
        assert_eq!(NoiseField::Seed.sanitise(2026.4), 2026.0);
        assert_eq!(NoiseField::Seed.sanitise(1.0e9), 16_777_215.0);
        let mut params = NoiseParams::DEFAULT;
        NoiseField::Level.store(&mut params, 0.035);
        assert_eq!(NoiseField::Level.read(&params), 0.035);
    }
}

// ---------------------------------------------------------------------------
// 调制效果（合唱 / 镶边 / 颤音）
// ---------------------------------------------------------------------------

/// 调制效果的一个参数落点（`T-FIX-2012500`）。
///
/// 名字分三族：`chorus_*` / `flanger_*` / `vibrato_*`；每族共享同一组
/// 后缀（`rate_hz`/`rate`、`depth_ms`/`depth`、`delay_ms`/`delay`、
/// `feedback`/`fb`、`mix`/`wet`、`stereo_phase`/`phase`）。本表是
/// `yeban_mix::modulation_of` 的**唯一拼写源**，⛔ 投影侧不再写第二份。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModulationField {
    /// LFO 速率（Hz）。
    RateHz,
    /// 调制深度（ms）。
    DepthMs,
    /// 基延迟（ms）。
    DelayMs,
    /// 反馈量（−0.9..=0.9）。
    Feedback,
    /// 干湿比（0..=1）。
    Mix,
    /// 右声道 LFO 相位偏移（周期数）。
    StereoPhase,
}

impl ModulationField {
    /// 解析一个**带族前缀**的参数名（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<(crate::modulation::ModulationKind, Self)> {
        use crate::modulation::ModulationKind;
        let lowered = name.to_ascii_lowercase();
        let (kind, suffix) = [
            (ModulationKind::Chorus, "chorus_"),
            (ModulationKind::Flanger, "flanger_"),
            (ModulationKind::Vibrato, "vibrato_"),
        ]
        .iter()
        .find_map(|(kind, prefix)| lowered.strip_prefix(prefix).map(|rest| (*kind, rest)))?;
        let field = match suffix {
            "rate_hz" | "rate" => Self::RateHz,
            "depth_ms" | "depth" => Self::DepthMs,
            "delay_ms" | "delay" => Self::DelayMs,
            "feedback" | "fb" => Self::Feedback,
            "mix" | "wet" => Self::Mix,
            "stereo_phase" | "phase" => Self::StereoPhase,
            _ => return None,
        };
        Some((kind, field))
    }

    /// 把绝对值写进参数结构；非有限/越界由 `ModulationParams::sanitised` 统一收口。
    /// 规范名（带族前缀）。
    #[must_use]
    pub const fn canonical_name(self, kind: ModulationKind) -> &'static str {
        match (kind, self) {
            (ModulationKind::Chorus, Self::RateHz) => "chorus_rate_hz",
            (ModulationKind::Chorus, Self::DepthMs) => "chorus_depth_ms",
            (ModulationKind::Chorus, Self::DelayMs) => "chorus_delay_ms",
            (ModulationKind::Chorus, Self::Feedback) => "chorus_feedback",
            (ModulationKind::Chorus, Self::Mix) => "chorus_mix",
            (ModulationKind::Chorus, Self::StereoPhase) => "chorus_stereo_phase",
            (ModulationKind::Flanger, Self::RateHz) => "flanger_rate_hz",
            (ModulationKind::Flanger, Self::DepthMs) => "flanger_depth_ms",
            (ModulationKind::Flanger, Self::DelayMs) => "flanger_delay_ms",
            (ModulationKind::Flanger, Self::Feedback) => "flanger_feedback",
            (ModulationKind::Flanger, Self::Mix) => "flanger_mix",
            (ModulationKind::Flanger, Self::StereoPhase) => "flanger_stereo_phase",
            (ModulationKind::Vibrato, Self::RateHz) => "vibrato_rate_hz",
            (ModulationKind::Vibrato, Self::DepthMs) => "vibrato_depth_ms",
            (ModulationKind::Vibrato, Self::DelayMs) => "vibrato_delay_ms",
            (ModulationKind::Vibrato, Self::Feedback) => "vibrato_feedback",
            (ModulationKind::Vibrato, Self::Mix) => "vibrato_mix",
            (ModulationKind::Vibrato, Self::StereoPhase) => "vibrato_stereo_phase",
        }
    }

    /// 从参数结构读这个字段。
    #[must_use]
    pub fn read(self, params: &ModulationParams) -> f32 {
        match self {
            Self::RateHz => params.rate_hz,
            Self::DepthMs => params.depth_ms,
            Self::DelayMs => params.delay_ms,
            Self::Feedback => params.feedback,
            Self::Mix => params.mix,
            Self::StereoPhase => params.stereo_phase,
        }
    }

    /// 与器件同一份 `sanitised` 钳制（先按族取默认，再写入、钳制、读回）。
    #[must_use]
    pub fn sanitise(self, kind: ModulationKind, value: f32) -> f32 {
        let mut params = ModulationParams::for_kind(kind);
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }

    /// 把原生绝对值写进参数结构（钳制在 `sanitised`）。
    pub fn store(self, params: &mut crate::modulation::ModulationParams, value: f32) {
        match self {
            Self::RateHz => params.rate_hz = value,
            Self::DepthMs => params.depth_ms = value,
            Self::DelayMs => params.delay_ms = value,
            Self::Feedback => params.feedback = value,
            Self::Mix => params.mix = value,
            Self::StereoPhase => params.stereo_phase = value,
        }
    }
}
