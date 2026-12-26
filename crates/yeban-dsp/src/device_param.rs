//! 设备参数落点表（任务单 `#267` / `#293` / `#304`；本模块由 `yeban-render` 下移）。

use std::sync::OnceLock;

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

/// 零外部依赖、零堆分配查询、确定性的 ASCII 大小写不敏感开放寻址拼写索引表。
/// 由各器件族的 `SPELLINGS` 静态表在首次查询时按声明顺序一次性构表（先声明者胜出，与线性 `.find()` 语义逐一等价）。
struct SpellingIndex<T: Copy> {
    buckets: Box<[Option<(&'static str, T)>]>,
    mask: usize,
}

impl<T: Copy> SpellingIndex<T> {
    #[inline]
    fn hash_ascii_ci(name: &str) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for &b in name.as_bytes() {
            h ^= u64::from(b.to_ascii_lowercase());
            h = h.wrapping_mul(0x1000_0000_01b3);
        }
        h
    }

    fn build(spellings: &[(&'static str, T)]) -> Self {
        let cap = (spellings.len().saturating_mul(2))
            .next_power_of_two()
            .max(16);
        let mask = cap - 1;
        let mut buckets: Vec<Option<(&'static str, T)>> = vec![None; cap];
        for &(spelling, value) in spellings {
            let mut slot = (Self::hash_ascii_ci(spelling) as usize) & mask;
            loop {
                match buckets[slot] {
                    None => {
                        buckets[slot] = Some((spelling, value));
                        break;
                    }
                    Some((existing, _)) if existing.eq_ignore_ascii_case(spelling) => {
                        // 保持与 `SPELLINGS.iter().find()` 一致：先声明者胜出。
                        break;
                    }
                    Some(_) => {
                        slot = (slot + 1) & mask;
                    }
                }
            }
        }
        Self {
            buckets: buckets.into_boxed_slice(),
            mask,
        }
    }

    fn build_from_slices(slices: &[&[(&'static str, T)]]) -> Self {
        let total: usize = slices.iter().map(|s| s.len()).sum();
        let cap = (total.saturating_mul(2)).next_power_of_two().max(16);
        let mask = cap - 1;
        let mut buckets: Vec<Option<(&'static str, T)>> = vec![None; cap];
        for slice in slices {
            for &(spelling, value) in *slice {
                let mut slot = (Self::hash_ascii_ci(spelling) as usize) & mask;
                loop {
                    match buckets[slot] {
                        None => {
                            buckets[slot] = Some((spelling, value));
                            break;
                        }
                        Some((existing, _)) if existing.eq_ignore_ascii_case(spelling) => {
                            break;
                        }
                        Some(_) => {
                            slot = (slot + 1) & mask;
                        }
                    }
                }
            }
        }
        Self {
            buckets: buckets.into_boxed_slice(),
            mask,
        }
    }

    #[inline]
    fn lookup(&self, name: &str) -> Option<T> {
        let mut slot = (Self::hash_ascii_ci(name) as usize) & self.mask;
        loop {
            match self.buckets[slot] {
                None => return None,
                Some((spelling, value)) if spelling.eq_ignore_ascii_case(name) => {
                    return Some(value);
                }
                Some(_) => {
                    slot = (slot + 1) & self.mask;
                }
            }
        }
    }
}

/// 通道条**实际会用的**输出增益值（`dB`）—— 与器件内部同一次钳制
#[must_use]
pub fn sanitised_output_gain_db(value: f32) -> f32 {
    StripField::OutputGainDb.sanitise(value)
}

/// 通道条上**可被设备参数自动化落点**的字段（任务单 `#267`；`#304` 扩压缩）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StripField {
    /// 输入增益（trim，dB）。`input_gain_db` / `input_gain` / `trim_db`。
    InputGainDb,
    /// 输出增益（通道条末级，非界面推子；界面无读数，仅自动化/MCP 可写，dB）。
    OutputGainDb,
    /// 通道条输出硬上限（dBFS，-24..=0，默认 0）。`strip_ceiling_db` / `channel_ceiling_db` / `strip_limit_db`。
    CeilingDb,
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
    /// EQ 第三中频增益（dB）。`eq_mid3_gain` / `mid3_gain`。
    EqMid3Gain,
    /// EQ 第三中频中心频率（Hz）。`eq_mid3_freq` / `mid3_freq`。
    EqMid3Freq,
    /// EQ 第三中频品质因数。`eq_mid3_q` / `mid3_q`。
    EqMid3Q,
    /// EQ 第四中频增益（dB）。`eq_mid4_gain` / `mid4_gain`。
    EqMid4Gain,
    /// EQ 第四中频中心频率（Hz）。`eq_mid4_freq` / `mid4_freq`。
    EqMid4Freq,
    /// EQ 第四中频品质因数。`eq_mid4_q` / `mid4_q`。
    EqMid4Q,
    /// EQ 低架声场路由（0=Stereo, 1=Mid, 2=Side）。`eq_low_ms`。
    EqLowMs,
    /// EQ 第一中频声场路由（0=Stereo, 1=Mid, 2=Side）。`eq_mid_ms`。
    EqMidMs,
    /// EQ 第二中频声场路由（0=Stereo, 1=Mid, 2=Side）。`eq_mid2_ms`。
    EqMid2Ms,
    /// EQ 第三中频声场路由（0=Stereo, 1=Mid, 2=Side）。`eq_mid3_ms`。
    EqMid3Ms,
    /// EQ 第四中频声场路由（0=Stereo, 1=Mid, 2=Side）。`eq_mid4_ms`。
    EqMid4Ms,
    /// EQ 高架声场路由（0=Stereo, 1=Mid, 2=Side）。`eq_high_ms`。
    EqHighMs,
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
    /// 并行压缩干湿混合比（0..1）。`comp_mix`。
    CompMix,
    /// 压缩器侧链高通截止频率（Hz，`0` 旁路，`20..=300`）。`sidechain_hpf_hz` / `comp_sc_hpf_hz`。
    CompSidechainHpfHz,
    /// 压缩器增益保持时长（秒，`0.0..=1.0`）。`comp_hold_s` / `compressor_hold_s`。
    CompHoldS,
    /// 压缩器自动补偿增益开关（`0.0` = 关，`1.0` = 开）。`comp_auto_makeup` / `compressor_auto_makeup`。
    CompAutoMakeup,
    /// 压缩器前瞻缓冲时长（ms，`0.0..=5.0`）。`comp_lookahead_ms` / `compressor_lookahead_ms`。
    CompLookaheadMs,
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
    /// 动态 EQ 向上提升开关（`0` = 衰减，`1` = 向上动态提升）。`deq_upward` / `dyn_eq_upward`。
    DynEqUpward,
    /// 动态 EQ 起音时间（ms，0.5..=200，默认 8）。`deq_attack_ms` / `dyn_eq_attack_ms`。
    DynEqAttackMs,
    /// 动态 EQ 释音时间（ms，5..=2000，默认 160）。`deq_release_ms` / `dyn_eq_release_ms`。
    DynEqReleaseMs,
    /// 通道条低通斜率（12 = 二阶 Butterworth，24 = 四阶 Ladder）。`filter_slope` / `lp_slope`。
    FilterSlope,
    /// 立体声宽度（M/S 缩放，`1` = 原样）。`strip_width` / `channel_width`。
    Width,
    /// 分频立体声宽度转折频率（Hz，0..2000；`0` = 全频段）。`strip_width_crossover_hz` / `width_crossover_hz`。
    WidthCrossoverHz,
    /// 分频立体声宽度低通斜率（dB/oct，12 或 24；默认 12）。`strip_width_slope` / `width_slope`。
    WidthSlope,
    /// mono-maker 的转折频率（Hz，`0` = 旁通）。`mono_below_hz` / `mono_maker_hz`。
    MonoBelowHz,
    /// 分频宽度低频 side 衰减（0..=1，`1` = 低频全单声道、高频仍按 width 展宽）。
    /// `strip_width_bass_mono` / `width_bass_mono`。
    WidthBassMono,
    /// M/S 侧频增益（dB，`0` = 旁通）。`ms_side_gain_db` / `ms_side_gain`。
    MsSideGainDb,
    /// M/S 中频增益（dB，`0` = 旁通）。`ms_mid_gain_db` / `ms_mid_gain`。
    MsMidGainDb,
    /// M/S 中频中心频率（Hz）。`ms_mid_freq_hz` / `ms_mid_freq`。
    MsMidFreqHz,
    /// 立体声平衡（-1..=1，缺省 0）。`balance` / `stereo_balance` / `balance_lr`。
    Balance,
    /// 交换左右声道（0/1）。`swap_lr` / `swap_channels` / `channel_swap`。
    SwapLr,
    /// 左声道极性反转（0/1）。`invert_left` / `polarity_left` / `phase_invert_left`。
    InvertLeft,
    /// 右声道极性反转（0/1）。`invert_right` / `polarity_right` / `phase_invert_right`。
    InvertRight,
}

impl StripField {
    /// 全部字段（每个字段的**规范名**见 [`Self::canonical_name`]）。
    pub const ALL: &'static [Self] = &[
        Self::InputGainDb,
        Self::OutputGainDb,
        Self::CeilingDb,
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
        Self::EqMid3Gain,
        Self::EqMid3Freq,
        Self::EqMid3Q,
        Self::EqMid4Gain,
        Self::EqMid4Freq,
        Self::EqMid4Q,
        Self::EqLowMs,
        Self::EqMidMs,
        Self::EqMid2Ms,
        Self::EqMid3Ms,
        Self::EqMid4Ms,
        Self::EqHighMs,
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
        Self::CompMix,
        Self::CompSidechainHpfHz,
        Self::CompHoldS,
        Self::CompAutoMakeup,
        Self::CompLookaheadMs,
        Self::HpfHz,
        Self::DynEqFreq,
        Self::DynEqThresholdDb,
        Self::DynEqMaxCutDb,
        Self::DynEqQ,
        Self::DynEqRatio,
        Self::DynEqUpward,
        Self::DynEqAttackMs,
        Self::DynEqReleaseMs,
        Self::FilterSlope,
        Self::Width,
        Self::WidthCrossoverHz,
        Self::WidthSlope,
        Self::MonoBelowHz,
        Self::WidthBassMono,
        Self::MsSideGainDb,
        Self::MsMidGainDb,
        Self::MsMidFreqHz,
        Self::Balance,
        Self::SwapLr,
        Self::InvertLeft,
        Self::InvertRight,
    ];

    /// **全部拼写** → 字段（`67` 条；这是"哪个名字能落点"的**唯一**名字表）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("input_gain_db", Self::InputGainDb),
        ("input_gain", Self::InputGainDb),
        ("trim_db", Self::InputGainDb),
        ("output_gain_db", Self::OutputGainDb),
        ("output_gain", Self::OutputGainDb),
        ("fader_db", Self::OutputGainDb),
        ("strip_ceiling_db", Self::CeilingDb),
        ("channel_ceiling_db", Self::CeilingDb),
        ("strip_limit_db", Self::CeilingDb),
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
        ("eq_mid3_gain", Self::EqMid3Gain),
        ("mid3_gain", Self::EqMid3Gain),
        ("eq_mid3_freq", Self::EqMid3Freq),
        ("mid3_freq", Self::EqMid3Freq),
        ("eq_mid3_q", Self::EqMid3Q),
        ("mid3_q", Self::EqMid3Q),
        ("eq_mid4_gain", Self::EqMid4Gain),
        ("mid4_gain", Self::EqMid4Gain),
        ("eq_mid4_freq", Self::EqMid4Freq),
        ("mid4_freq", Self::EqMid4Freq),
        ("eq_mid4_q", Self::EqMid4Q),
        ("mid4_q", Self::EqMid4Q),
        ("eq_low_ms", Self::EqLowMs),
        ("eq_mid_ms", Self::EqMidMs),
        ("eq_mid2_ms", Self::EqMid2Ms),
        ("eq_mid3_ms", Self::EqMid3Ms),
        ("eq_mid4_ms", Self::EqMid4Ms),
        ("eq_high_ms", Self::EqHighMs),
        ("eq_high_gain", Self::EqHighGain),
        ("high_gain", Self::EqHighGain),
        ("eq_high_freq", Self::EqHighFreq),
        ("high_freq", Self::EqHighFreq),
        ("cutoff_hz", Self::CutoffHz),
        ("resonance", Self::Resonance),
        ("filter_resonance", Self::Resonance),
        ("drive", Self::Drive),
        ("filter_drive", Self::Drive),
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
        ("comp_mix", Self::CompMix),
        ("compressor_mix", Self::CompMix),
        ("sidechain_hpf_hz", Self::CompSidechainHpfHz),
        ("comp_sc_hpf_hz", Self::CompSidechainHpfHz),
        ("comp_hold_s", Self::CompHoldS),
        ("compressor_hold_s", Self::CompHoldS),
        ("comp_auto_makeup", Self::CompAutoMakeup),
        ("compressor_auto_makeup", Self::CompAutoMakeup),
        ("comp_lookahead_ms", Self::CompLookaheadMs),
        ("compressor_lookahead_ms", Self::CompLookaheadMs),
        ("hpf_hz", Self::HpfHz),
        ("high_pass_hz", Self::HpfHz),
        ("deq_freq", Self::DynEqFreq),
        ("dyn_eq_freq", Self::DynEqFreq),
        ("deq_threshold_db", Self::DynEqThresholdDb),
        ("dyn_eq_threshold_db", Self::DynEqThresholdDb),
        ("deq_cut_db", Self::DynEqMaxCutDb),
        ("dyn_eq_cut_db", Self::DynEqMaxCutDb),
        ("filter_slope", Self::FilterSlope),
        ("lp_slope", Self::FilterSlope),
        ("strip_width", Self::Width),
        ("channel_width", Self::Width),
        ("strip_width_crossover_hz", Self::WidthCrossoverHz),
        ("width_crossover_hz", Self::WidthCrossoverHz),
        ("strip_width_slope", Self::WidthSlope),
        ("width_slope", Self::WidthSlope),
        ("mono_below_hz", Self::MonoBelowHz),
        ("mono_maker_hz", Self::MonoBelowHz),
        ("deq_q", Self::DynEqQ),
        ("dyn_eq_q", Self::DynEqQ),
        ("deq_ratio", Self::DynEqRatio),
        ("dyn_eq_ratio", Self::DynEqRatio),
        ("deq_upward", Self::DynEqUpward),
        ("dyn_eq_upward", Self::DynEqUpward),
        ("deq_attack_ms", Self::DynEqAttackMs),
        ("dyn_eq_attack_ms", Self::DynEqAttackMs),
        ("deq_release_ms", Self::DynEqReleaseMs),
        ("dyn_eq_release_ms", Self::DynEqReleaseMs),
        ("strip_width_bass_mono", Self::WidthBassMono),
        ("width_bass_mono", Self::WidthBassMono),
        ("ms_side_gain_db", Self::MsSideGainDb),
        ("ms_side_gain", Self::MsSideGainDb),
        ("ms_mid_gain_db", Self::MsMidGainDb),
        ("ms_mid_gain", Self::MsMidGainDb),
        ("ms_mid_freq_hz", Self::MsMidFreqHz),
        ("ms_mid_freq", Self::MsMidFreqHz),
        ("balance", Self::Balance),
        ("stereo_balance", Self::Balance),
        ("balance_lr", Self::Balance),
        ("swap_lr", Self::SwapLr),
        ("swap_channels", Self::SwapLr),
        ("channel_swap", Self::SwapLr),
        ("invert_left", Self::InvertLeft),
        ("polarity_left", Self::InvertLeft),
        ("phase_invert_left", Self::InvertLeft),
        ("invert_right", Self::InvertRight),
        ("polarity_right", Self::InvertRight),
        ("phase_invert_right", Self::InvertRight),
    ];

    /// 名字 → 字段（**大小写不敏感**，别名表与 `yeban_render::inserts::StripProjection::apply` 逐字同集）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        static INDEX: OnceLock<SpellingIndex<StripField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
    }

    /// 规范名（进读数 / 文档的那一个拼写）。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::InputGainDb => "input_gain_db",
            Self::OutputGainDb => "output_gain_db",
            Self::CeilingDb => "strip_ceiling_db",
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
            Self::EqMid3Gain => "eq_mid3_gain",
            Self::EqMid3Freq => "eq_mid3_freq",
            Self::EqMid3Q => "eq_mid3_q",
            Self::EqMid4Gain => "eq_mid4_gain",
            Self::EqMid4Freq => "eq_mid4_freq",
            Self::EqMid4Q => "eq_mid4_q",
            Self::EqLowMs => "eq_low_ms",
            Self::EqMidMs => "eq_mid_ms",
            Self::EqMid2Ms => "eq_mid2_ms",
            Self::EqMid3Ms => "eq_mid3_ms",
            Self::EqMid4Ms => "eq_mid4_ms",
            Self::EqHighMs => "eq_high_ms",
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
            Self::CompMix => "comp_mix",
            Self::CompSidechainHpfHz => "sidechain_hpf_hz",
            Self::CompHoldS => "comp_hold_s",
            Self::CompAutoMakeup => "comp_auto_makeup",
            Self::CompLookaheadMs => "comp_lookahead_ms",
            Self::HpfHz => "hpf_hz",
            Self::DynEqFreq => "deq_freq",
            Self::DynEqThresholdDb => "deq_threshold_db",
            Self::DynEqMaxCutDb => "deq_cut_db",
            Self::DynEqQ => "deq_q",
            Self::DynEqRatio => "deq_ratio",
            Self::DynEqUpward => "deq_upward",
            Self::DynEqAttackMs => "deq_attack_ms",
            Self::DynEqReleaseMs => "deq_release_ms",
            Self::FilterSlope => "filter_slope",
            Self::Width => "strip_width",
            Self::WidthCrossoverHz => "strip_width_crossover_hz",
            Self::WidthSlope => "strip_width_slope",
            Self::MonoBelowHz => "mono_below_hz",
            Self::WidthBassMono => "strip_width_bass_mono",
            Self::MsSideGainDb => "ms_side_gain_db",
            Self::MsMidGainDb => "ms_mid_gain_db",
            Self::MsMidFreqHz => "ms_mid_freq_hz",
            Self::Balance => "balance",
            Self::SwapLr => "swap_lr",
            Self::InvertLeft => "invert_left",
            Self::InvertRight => "invert_right",
        }
    }

    /// 本字段是否是**开关**（读作 `1.0` / `0.0`，写时非零即真）。
    #[must_use]
    pub const fn is_flag(self) -> bool {
        matches!(
            self,
            Self::EqEnabled | Self::FilterEnabled | Self::CompressorEnabled | Self::CompAutoMakeup
        )
    }

    /// 从**已 sanitised 的**通道条参数里读这个字段（开关读成 `1.0` / `0.0`）。
    #[must_use]
    pub fn read(self, params: &ChannelStripParams) -> f32 {
        match self {
            Self::InputGainDb => params.input_gain_db,
            Self::OutputGainDb => params.output_gain_db,
            Self::CeilingDb => params.ceiling_db,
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
            Self::EqMid3Gain => params.eq.mid3_gain,
            Self::EqMid3Freq => params.eq.mid3_freq,
            Self::EqMid3Q => params.eq.mid3_q,
            Self::EqMid4Gain => params.eq.mid4_gain,
            Self::EqMid4Freq => params.eq.mid4_freq,
            Self::EqMid4Q => params.eq.mid4_q,
            Self::EqLowMs => f32::from(params.eq.low_ms),
            Self::EqMidMs => f32::from(params.eq.mid_ms),
            Self::EqMid2Ms => f32::from(params.eq.mid2_ms),
            Self::EqMid3Ms => f32::from(params.eq.mid3_ms),
            Self::EqMid4Ms => f32::from(params.eq.mid4_ms),
            Self::EqHighMs => f32::from(params.eq.high_ms),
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
            Self::CompMix => params.compressor.mix,
            Self::CompSidechainHpfHz => params.compressor.sidechain_hpf_hz,
            Self::CompHoldS => params.compressor.hold_s,
            Self::CompAutoMakeup => f32::from(u8::from(params.compressor.auto_makeup)),
            Self::CompLookaheadMs => params.compressor.lookahead_ms,
            Self::HpfHz => params.hpf.freq_hz,
            Self::DynEqFreq => params.dyn_eq.freq_hz,
            Self::DynEqThresholdDb => params.dyn_eq.threshold_db,
            Self::DynEqMaxCutDb => params.dyn_eq.max_cut_db,
            Self::DynEqQ => params.dyn_eq.q,
            Self::DynEqRatio => params.dyn_eq.ratio,
            Self::DynEqUpward => {
                if params.dyn_eq.upward {
                    1.0
                } else {
                    0.0
                }
            }
            Self::DynEqAttackMs => params.dyn_eq.attack_ms,
            Self::DynEqReleaseMs => params.dyn_eq.release_ms,
            Self::FilterSlope => params.filter.slope_db_oct,
            Self::Width => params.width,
            Self::WidthCrossoverHz => params.width_crossover_hz,
            Self::WidthSlope => params.width_slope,
            Self::MonoBelowHz => params.mono_below_hz,
            Self::WidthBassMono => params.width_bass_mono,
            Self::MsSideGainDb => params.ms_side_gain_db,
            Self::MsMidGainDb => params.ms_mid_gain_db,
            Self::MsMidFreqHz => params.ms_mid_freq_hz,
            Self::Balance => params.balance,
            Self::SwapLr => {
                if params.swap_lr {
                    1.0
                } else {
                    0.0
                }
            }
            Self::InvertLeft => {
                if params.invert_left {
                    1.0
                } else {
                    0.0
                }
            }
            Self::InvertRight => {
                if params.invert_right {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }

    /// 把**原生绝对值**写进参数（开关：非零即真，与 `yeban_render::inserts::flag` 同式）。
    pub fn store(self, params: &mut ChannelStripParams, value: f32) {
        match self {
            Self::InputGainDb => params.input_gain_db = value,
            Self::OutputGainDb => params.output_gain_db = value,
            Self::CeilingDb => params.ceiling_db = value,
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
            Self::EqMid3Gain => params.eq.mid3_gain = value,
            Self::EqMid3Freq => params.eq.mid3_freq = value,
            Self::EqMid3Q => params.eq.mid3_q = value,
            Self::EqMid4Gain => params.eq.mid4_gain = value,
            Self::EqMid4Freq => params.eq.mid4_freq = value,
            Self::EqMid4Q => params.eq.mid4_q = value,
            Self::EqLowMs => params.eq.low_ms = value.round().clamp(0.0, 2.0) as u8,
            Self::EqMidMs => params.eq.mid_ms = value.round().clamp(0.0, 2.0) as u8,
            Self::EqMid2Ms => params.eq.mid2_ms = value.round().clamp(0.0, 2.0) as u8,
            Self::EqMid3Ms => params.eq.mid3_ms = value.round().clamp(0.0, 2.0) as u8,
            Self::EqMid4Ms => params.eq.mid4_ms = value.round().clamp(0.0, 2.0) as u8,
            Self::EqHighMs => params.eq.high_ms = value.round().clamp(0.0, 2.0) as u8,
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
            Self::CompMix => params.compressor.mix = value,
            Self::CompSidechainHpfHz => params.compressor.sidechain_hpf_hz = value,
            Self::CompHoldS => params.compressor.hold_s = value,
            Self::CompAutoMakeup => params.compressor.auto_makeup = value >= 0.5,
            Self::CompLookaheadMs => params.compressor.lookahead_ms = value,
            Self::HpfHz => params.hpf.freq_hz = value,
            Self::DynEqFreq => params.dyn_eq.freq_hz = value,
            Self::DynEqThresholdDb => params.dyn_eq.threshold_db = value,
            Self::DynEqMaxCutDb => params.dyn_eq.max_cut_db = value,
            Self::DynEqQ => params.dyn_eq.q = value,
            Self::DynEqRatio => params.dyn_eq.ratio = value,
            Self::DynEqUpward => params.dyn_eq.upward = value >= 0.5,
            Self::DynEqAttackMs => params.dyn_eq.attack_ms = value,
            Self::DynEqReleaseMs => params.dyn_eq.release_ms = value,
            Self::FilterSlope => params.filter.slope_db_oct = value,
            Self::Width => params.width = value,
            Self::WidthCrossoverHz => params.width_crossover_hz = value,
            Self::WidthSlope => params.width_slope = value,
            Self::MonoBelowHz => params.mono_below_hz = value,
            Self::WidthBassMono => params.width_bass_mono = value,
            Self::MsSideGainDb => params.ms_side_gain_db = value,
            Self::MsMidGainDb => params.ms_mid_gain_db = value,
            Self::MsMidFreqHz => params.ms_mid_freq_hz = value,
            Self::Balance => params.balance = value,
            Self::SwapLr => params.swap_lr = value >= 0.5,
            Self::InvertLeft => params.invert_left = value >= 0.5,
            Self::InvertRight => params.invert_right = value >= 0.5,
        }
    }

    /// 与器件内部**同一次**钳制：把值写进一份 `DEFAULT` 参数、`sanitised()`、再读回来。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = ChannelStripParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// Freeverb 上**可被 `DeviceParam` 自动化落点**的字段。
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
    /// 瞬态自闪避量（0..1）。`reverb_duck`。
    Duck,
    /// 门限混响保持时间（秒，0..2.0）。`reverb_gate_s`。
    GateS,
    /// Shimmer 八度泛音反馈强度（0..=1）。`reverb_shimmer` / `shimmer`。
    Shimmer,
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
        Self::Duck,
        Self::GateS,
        Self::Shimmer,
    ];

    /// **全部拼写** → 字段（`14` 条 = `9` 个字段）。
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
        ("reverb_duck", Self::Duck),
        ("reverb_gate_s", Self::GateS),
        ("reverb_gate", Self::GateS),
        ("reverb_shimmer", Self::Shimmer),
        ("shimmer", Self::Shimmer),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        static INDEX: OnceLock<SpellingIndex<ReverbField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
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
            Self::Duck => "reverb_duck",
            Self::GateS => "reverb_gate_s",
            Self::Shimmer => "reverb_shimmer",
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
            Self::Duck => params.duck,
            Self::GateS => params.gate_s,
            Self::Shimmer => params.shimmer,
        }
    }

    /// 把**原生绝对值**写进投影参数（⛔ 不在这里钳制：钳制在器件的 `set_params`）。
    pub fn store(self, params: &mut ReverbParams, value: f32) {
        match self {
            Self::Size => params.size = value,
            Self::Damp => params.damp = value,
            Self::Wet => params.mix = value,
            Self::Predelay => params.predelay = value,
            Self::Kind => params.kind = ReverbKind::from_f32(value),
            Self::Decay => params.decay_s = value,
            Self::Duck => params.duck = value,
            Self::GateS => params.gate_s = value,
            Self::Shimmer => params.shimmer = value,
        }
    }

    /// 与 `Reverb::set_params` **同一次**钳制/回落（只给恒等判定用）。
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
            Self::Duck => finite(value, 0.0).clamp(0.0, 1.0),
            Self::GateS => finite(value, 0.0).clamp(0.0, 2.0),
            Self::Shimmer => finite(value, 0.0).clamp(0.0, 1.0),
        }
    }
}

/// 卷积混响上**可被 `DeviceParam` 自动化落点**的**标量**字段。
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
    /// 湿声微调增益（dB，−24..+24）。`conv_wet_trim_db` / `wet_trim_db`。
    WetTrimDb,
}

impl ConvolutionField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[
        Self::PreDelay,
        Self::Dry,
        Self::Wet,
        Self::IrGainDb,
        Self::WetTrimDb,
    ];

    /// **全部拼写** → 字段（`10` 条 = `5` 个字段）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("conv_predelay_s", Self::PreDelay),
        ("conv_pre_delay_s", Self::PreDelay),
        ("conv_predelay", Self::PreDelay),
        ("conv_dry", Self::Dry),
        ("conv_wet", Self::Wet),
        ("conv_wet_mix", Self::Wet),
        ("conv_ir_gain_db", Self::IrGainDb),
        ("conv_ir_gain", Self::IrGainDb),
        ("conv_wet_trim_db", Self::WetTrimDb),
        ("wet_trim_db", Self::WetTrimDb),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        static INDEX: OnceLock<SpellingIndex<ConvolutionField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::PreDelay => "conv_predelay_s",
            Self::Dry => "conv_dry",
            Self::Wet => "conv_wet",
            Self::IrGainDb => "conv_ir_gain_db",
            Self::WetTrimDb => "conv_wet_trim_db",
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
            Self::WetTrimDb => params.wet_trim_db,
        }
    }

    /// 把**原生绝对值**写进投影参数（⛔ 钳制在器件的 `set_params`）。
    pub fn store(self, params: &mut ConvolutionReverbParams, value: f32) {
        match self {
            Self::PreDelay => params.pre_delay_s = value,
            Self::Dry => params.dry = value,
            Self::Wet => params.wet = value,
            Self::IrGainDb => params.ir_gain_db = value,
            Self::WetTrimDb => params.wet_trim_db = value,
        }
    }

    /// 与 `ConvolutionReverb::set_params` **同一次**钳制/回落（只给恒等判定用）。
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
            Self::WetTrimDb => finite(value, fallback.wet_trim_db).clamp(
                crate::convolution_reverb::MIN_WET_TRIM_DB,
                crate::convolution_reverb::MAX_WET_TRIM_DB,
            ),
        }
    }
}

/// 乒乓延迟的**投影期参数**：器件的 5 个标量字段 ＋ 音符同步的 4 个输入字段。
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
    /// 附点/连音模式：0=直拍(×1.0)，1=附点(×1.5)，2=复附点(×1.75)，3=三连音(×2/3)。
    pub sync_dotted: u8,
    /// 湿声输出增益（dB，−24..=24）。
    pub output_db: f32,
    /// 输出硬上限（dBFS，−24..=0）。
    pub ceiling_db: f32,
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
            sync_num: 1.0,
            sync_den: 8.0,
            sync_dotted: 1,
            output_db: 0.0,
            ceiling_db: 0.0,
        }
    }
}

/// 乒乓延迟上**可被 `DeviceParam` 自动化落点**的字段。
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
    /// 湿声输出增益（dB，−24..=24）。`delay_output_db` / `delay_trim_db` / `delay_wet_gain_db`。
    OutputDb,
    /// 输出硬上限（dBFS，−24..=0）。`delay_ceiling_db` / `delay_limit_db`。
    CeilingDb,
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
        Self::OutputDb,
        Self::CeilingDb,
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
        ("delay_output_db", Self::OutputDb),
        ("delay_trim_db", Self::OutputDb),
        ("delay_wet_gain_db", Self::OutputDb),
        ("delay_ceiling_db", Self::CeilingDb),
        ("delay_limit_db", Self::CeilingDb),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        static INDEX: OnceLock<SpellingIndex<DelayField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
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
            Self::OutputDb => "delay_output_db",
            Self::CeilingDb => "delay_ceiling_db",
        }
    }

    /// 本字段是否是**开关**（读作 `1.0` / `0.0`，写时非零即真）。
    #[must_use]
    pub const fn is_flag(self) -> bool {
        matches!(self, Self::PingPong | Self::SyncEnabled)
    }

    /// 本字段能否作 `DeviceParam` **自动化**落点（唯一判定，`T-FIX-2016882`）。
    ///
    /// 同步四字段（`SyncEnabled`/`SyncNum`/`SyncDen`/`SyncDotted`）只在投影期
    /// 换算成 `time_s`（[`delay_params_from_stage`]），块边界与实时侧均无落点；
    /// 接受其泳道即静默失效，故不可自动化（泳道响亮报残留）。静态写面不受影响。
    #[must_use]
    pub const fn is_automatable(self) -> bool {
        matches!(
            self,
            Self::TimeS
                | Self::Feedback
                | Self::Mix
                | Self::Damp
                | Self::PingPong
                | Self::OutputDb
                | Self::CeilingDb
        )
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
            Self::SyncDotted => f32::from(params.sync_dotted),
            Self::OutputDb => params.output_db,
            Self::CeilingDb => params.ceiling_db,
        }
    }

    /// 把**原生绝对值**写进投影参数（⛔ 不在这里钳制：钳制在器件的 `process`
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
            Self::SyncDotted => {
                params.sync_dotted = if value.is_finite() {
                    value.round().clamp(0.0, 3.0) as u8
                } else {
                    1
                };
            }
            Self::OutputDb => params.output_db = value,
            Self::CeilingDb => params.ceiling_db = value,
        }
    }

    /// 与器件**同一次**钳制/回落（只给恒等判定与运行态的建级门用）。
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
            Self::PingPong | Self::SyncEnabled => f32::from(u8::from(value != 0.0)),
            Self::SyncDotted => {
                if value.is_finite() {
                    value.round().clamp(0.0, 3.0)
                } else {
                    1.0
                }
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
            Self::OutputDb => {
                if value.is_finite() {
                    value.clamp(-24.0, 24.0)
                } else {
                    0.0
                }
            }
            Self::CeilingDb => {
                if value.is_finite() {
                    value.clamp(-24.0, 0.0)
                } else {
                    0.0
                }
            }
        }
    }
}

/// 采样延迟上**可被 `DeviceParam` 自动化落点**的字段。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SampleDelayField {
    /// 延迟量（整数采样，`0..=MAX_SAMPLE_DELAY_SAMPLES`）。`sample_delay_samples` /
    Samples,
    /// 极性反转开关。`sample_delay_invert` / `sample_delay_polarity_invert`。
    Invert,
    /// REQ-13：亚采样小数延迟（`0.0..1.0` sample 线性插值）。`sample_delay_frac`。
    FracSamples,
    /// REQ-13：循环移位模式（0=线性延迟线，1=块内循环 roll）。`sample_delay_cyclic`。
    Cyclic,
}

impl SampleDelayField {
    /// 全部字段。
    pub const ALL: &'static [Self] =
        &[Self::Samples, Self::Invert, Self::FracSamples, Self::Cyclic];

    /// **全部拼写** → 字段（`8` 条 = `4` 个字段）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("sample_delay_samples", Self::Samples),
        ("sample_delay", Self::Samples),
        ("sample_delay_invert", Self::Invert),
        ("sample_delay_polarity_invert", Self::Invert),
        ("sample_delay_frac", Self::FracSamples),
        ("delay_frac", Self::FracSamples),
        ("sample_delay_cyclic", Self::Cyclic),
        ("delay_cyclic", Self::Cyclic),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        static INDEX: OnceLock<SpellingIndex<SampleDelayField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Samples => "sample_delay_samples",
            Self::Invert => "sample_delay_invert",
            Self::FracSamples => "sample_delay_frac",
            Self::Cyclic => "sample_delay_cyclic",
        }
    }

    /// 本字段是否是**开关**（读作 `1.0` / `0.0`，写时非零即真）。
    #[must_use]
    pub const fn is_flag(self) -> bool {
        matches!(self, Self::Invert | Self::Cyclic)
    }

    /// 从投影参数里读这个字段（开关读成 `1.0` / `0.0`）。
    #[must_use]
    pub fn read(self, params: &SampleDelayParams) -> f32 {
        match self {
            Self::Samples => params.delay_samples as f32,
            Self::Invert => f32::from(u8::from(params.invert)),
            Self::FracSamples => params.delay_frac(),
            Self::Cyclic => f32::from(u8::from(params.cyclic)),
        }
    }

    /// 把**原生绝对值**写进投影参数（⛔ 不在这里钳制到器件域：钳制在器件的 `process`
    pub fn store(self, params: &mut SampleDelayParams, value: f32) {
        match self {
            Self::Samples => {
                if value.is_finite() {
                    params.delay_samples =
                        value.round().clamp(0.0, MAX_SAMPLE_DELAY_SAMPLES as f32) as usize;
                }
            }
            Self::Invert => params.invert = value != 0.0,
            Self::FracSamples => params.set_delay_frac(value),
            Self::Cyclic => params.cyclic = value.clamp(0.0, 1.0) >= 0.5,
        }
    }

    /// 与器件**同一次**钳制/回落（只给恒等判定与运行态的建级门用）。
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
            Self::Cyclic => f32::from(u8::from(value.clamp(0.0, 1.0) >= 0.5)),
            Self::FracSamples => {
                if value.is_finite() {
                    value.clamp(0.0, 0.999_984_74)
                } else {
                    0.0
                }
            }
        }
    }
}

/// 音符同步换算（投影期、控制线程做）：`time_s = 60/bpm × 4 × num/den × factor(mode)`。
/// `dotted_mode`: `0` = straight (1.0), `1` = dotted (1.5), `2` = double-dotted (1.75), `3` = triplet (2/3).
#[must_use]
pub fn delay_sync_time_s(bpm: f64, num: f32, den: f32, dotted_mode: u8) -> f32 {
    let num = num.clamp(1.0, 16.0).round();
    let den = den.clamp(1.0, 16.0).round();
    let factor = match dotted_mode {
        0 => 1.0,
        1 => 1.5,
        2 => 1.75,
        3 => 2.0 / 3.0,
        _ => 1.5,
    };
    let quarters = 4.0 * (f64::from(num) / f64::from(den)) * factor;
    ((60.0 / bpm) * quarters) as f32
}

/// 投影期参数 → 器件参数：同步开且 `bpm` 有效时 `time_s` 被换算值覆盖，
#[must_use]
pub fn delay_params_from_stage(stage: &DelayStageParams, bpm: f64) -> DelayParams {
    let mut params = DelayParams {
        time_s: stage.time_s,
        feedback: stage.feedback,
        mix: stage.mix,
        damp: stage.damp,
        ping_pong: stage.ping_pong,
        output_db: stage.output_db,
        ceiling_db: stage.ceiling_db,
    };
    if stage.sync_enabled && bpm.is_finite() && bpm > 0.0 {
        params.time_s = delay_sync_time_s(bpm, stage.sync_num, stage.sync_den, stage.sync_dotted)
            .clamp(0.001, MAX_DELAY_SECONDS);
    }
    params
}

/// 磁带饱和上**可被 `DeviceParam` 自动化落点**的字段。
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
    Asym,
    /// wow 速率（Hz，0.05..2）。`tape_wow_rate_hz` / `saturation_wow_rate_hz`。
    WowRateHz,
    /// ⭐ wow 深度（ms，0..8；`0` ＝ 无 wow）。`tape_wow_depth_ms` / `saturation_wow_depth_ms`。
    WowDepthMs,
    /// flutter 速率（Hz，2..15）。`tape_flutter_rate_hz` / `saturation_flutter_rate_hz`。
    FlutterRateHz,
    /// ⭐ flutter 深度（ms，0..2；`0` ＝ 无 flutter）。`tape_flutter_depth_ms` / `saturation_flutter_depth_ms`。
    FlutterDepthMs,
    /// 调制种子（整数，0..=2²⁴−1）。`tape_seed` / `saturation_seed`。
    Seed,
    /// 带通谐波激励下限频率（Hz，0..16000）。`tape_exciter_lo_hz`。
    ExciterLoHz,
    /// 带通谐波激励上限频率（Hz，0..20000）。`tape_exciter_hi_hz`。
    ExciterHiHz,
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
        Self::ExciterLoHz,
        Self::ExciterHiHz,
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
        ("tape_exciter_lo_hz", Self::ExciterLoHz),
        ("tape_exciter_hi_hz", Self::ExciterHiHz),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        static INDEX: OnceLock<SpellingIndex<TapeField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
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
            Self::ExciterLoHz => "tape_exciter_lo_hz",
            Self::ExciterHiHz => "tape_exciter_hi_hz",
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
            Self::ExciterLoHz => params.exciter_lo_hz,
            Self::ExciterHiHz => params.exciter_hi_hz,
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
            Self::ExciterLoHz => params.exciter_lo_hz = value,
            Self::ExciterHiHz => params.exciter_hi_hz = value,
        }
    }

    /// 与器件内部**同一次**钳制：把值写进一份 `DEFAULT` 参数、`sanitised()`、再读回来。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = TapeParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 插入式限制器上**可被 `DeviceParam` 自动化落点**的字段。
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
        static INDEX: OnceLock<SpellingIndex<LimiterField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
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
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = crate::limiter::LimiterParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 软削波器上**可被 `DeviceParam` 自动化落点**的字段（第五份报告 C-1）。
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
    /// 削波曲线（0 = 指数软膝，1 = 全幅 tanh，2 = 膝点 tanh）。`clipper_curve`。
    Curve,
    /// 输出 trim / makeup（dB，−24..24）。`clipper_trim_db`。
    TrimDb,
}

impl ClipperField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[
        Self::DriveDb,
        Self::CeilingDb,
        Self::KneeDb,
        Self::Mix,
        Self::Oversample,
        Self::Curve,
        Self::TrimDb,
    ];

    /// **全部拼写** → 字段（`6` 条 = `6` 个字段）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("clipper_drive_db", Self::DriveDb),
        ("clipper_ceiling_db", Self::CeilingDb),
        ("clipper_knee_db", Self::KneeDb),
        ("clipper_mix", Self::Mix),
        ("clipper_oversample", Self::Oversample),
        ("clipper_curve", Self::Curve),
        ("clipper_trim_db", Self::TrimDb),
        ("clipper_makeup_db", Self::TrimDb),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        static INDEX: OnceLock<SpellingIndex<ClipperField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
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
            Self::Curve => "clipper_curve",
            Self::TrimDb => "clipper_trim_db",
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
            Self::Curve => params.curve,
            Self::TrimDb => params.trim_db,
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
            Self::Curve => params.curve = value,
            Self::TrimDb => params.trim_db = value,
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
        static INDEX: OnceLock<SpellingIndex<TransientField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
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
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = TransientParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 比特碾碎上**可被 `DeviceParam` 自动化落点**的字段（鼓机缺口 D4 接线）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CrusherField {
    /// 量化位数（4..16）。`crush_bits`。
    Bits,
    /// 采样保持除数（1..64）。`crush_down`。
    Down,
    /// 抗混叠量（0..1）。`crush_aa`。
    Aa,
    /// 确定性 TPDF dither 量（0..1）。`crush_dither`。
    Dither,
    /// 湿声后级补偿增益（dB，-24..24）。`crush_makeup_db` / `crush_trim_db`。
    MakeupDb,
    /// 干湿混合比（0..1）。`crush_mix`。
    Mix,
    /// 输出硬上限（dBFS，-24..=0）。`crush_ceiling_db`。
    CeilingDb,
}

impl CrusherField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[
        Self::Bits,
        Self::Down,
        Self::Aa,
        Self::Dither,
        Self::MakeupDb,
        Self::Mix,
        Self::CeilingDb,
    ];

    /// **全部拼写** → 字段。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("crush_bits", Self::Bits),
        ("crush_down", Self::Down),
        ("crush_aa", Self::Aa),
        ("crush_dither", Self::Dither),
        ("crush_makeup_db", Self::MakeupDb),
        ("crush_trim_db", Self::MakeupDb),
        ("crush_trim", Self::MakeupDb),
        ("crush_mix", Self::Mix),
        ("crush_wet", Self::Mix),
        ("crush_ceiling_db", Self::CeilingDb),
        ("crush_ceiling", Self::CeilingDb),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        static INDEX: OnceLock<SpellingIndex<CrusherField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Bits => "crush_bits",
            Self::Down => "crush_down",
            Self::Aa => "crush_aa",
            Self::Dither => "crush_dither",
            Self::MakeupDb => "crush_makeup_db",
            Self::Mix => "crush_mix",
            Self::CeilingDb => "crush_ceiling_db",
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
            Self::Dither => params.dither,
            Self::MakeupDb => params.makeup_db,
            Self::Mix => params.mix,
            Self::CeilingDb => params.ceiling_db,
        }
    }

    /// 把**原生绝对值**写进参数结构（⛔ 不在这里钳制：钳制在 `sanitised()`）。
    pub fn store(self, params: &mut CrushParams, value: f32) {
        match self {
            Self::Bits => params.bits = value,
            Self::Down => params.down = value,
            Self::Aa => params.aa = value,
            Self::Dither => params.dither = value,
            Self::MakeupDb => params.makeup_db = value,
            Self::Mix => params.mix = value,
            Self::CeilingDb => params.ceiling_db = value,
        }
    }

    /// 与器件**同一次**钳制：把值写进一份 `DEFAULT`、`sanitised()`、再读回来。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = CrushParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 噪声源上**可被 `DeviceParam` 自动化落点**的字段（鼓机缺口 D5 新器件）。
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
        static INDEX: OnceLock<SpellingIndex<NoiseField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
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
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = NoiseParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 一条 `DeviceParam` 泳道在离线插入链上的**落点**：器件族 ＋ 字段。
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
    /// 吉他/贝斯箱头 + 箱体 IR 字段。
    AmpCab(AmpCabField),
    /// 三段多段压缩器字段。
    MultibandComp(MultibandCompField),
    /// 专属人声齿音消除器字段。
    DeEsser(DeEsserField),
    /// 前瞻式自动人声电平骑乘器字段。
    VocalRider(VocalRiderField),
    /// 实时共振峰移调/人声质地塑形器字段。
    VocalShifter(VocalShifterField),
    /// 独立带通谐波激励器字段。
    Exciter(ExciterField),
    /// 噪声门 / 扩展器 / 闪避器字段（审计 544 I1）。
    Gate(GateField),
    /// 反馈梳状滤波器字段。
    Comb(CombField),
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
    /// 调制效果（合唱 / 镶边 / 颤音 / 微移调）。
    Modulation,
    /// 吉他/贝斯箱头 + 箱体 IR。
    AmpCab,
    /// 三段多段压缩器。
    MultibandComp,
    /// 专属人声齿音消除器。
    DeEsser,
    /// 前瞻式自动人声电平骑乘器。
    VocalRider,
    /// 实时共振峰移调/人声质地塑形器。
    VocalShifter,
    /// 独立带通谐波激励器。
    Exciter,
    /// 噪声门 / 扩展器 / 闪避器。
    Gate,
    /// 反馈梳状滤波器。
    Comb,
}

impl DeviceParamField {
    /// 名字 → 落点（大小写不敏感）。顺序：通道条 → 饱和 → 混响 → 卷积 → 延迟
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        static INDEX: OnceLock<SpellingIndex<DeviceParamField>> = OnceLock::new();
        let index = INDEX.get_or_init(|| {
            let mut entries: Vec<(&'static str, DeviceParamField)> = Vec::with_capacity(256);
            entries.extend(
                StripField::SPELLINGS
                    .iter()
                    .map(|&(s, f)| (s, Self::Strip(f))),
            );
            entries.extend(
                TapeField::SPELLINGS
                    .iter()
                    .map(|&(s, f)| (s, Self::Tape(f))),
            );
            entries.extend(
                ReverbField::SPELLINGS
                    .iter()
                    .map(|&(s, f)| (s, Self::Reverb(f))),
            );
            entries.extend(
                ConvolutionField::SPELLINGS
                    .iter()
                    .map(|&(s, f)| (s, Self::Convolution(f))),
            );
            entries.extend(
                DelayField::SPELLINGS
                    .iter()
                    .map(|&(s, f)| (s, Self::Delay(f))),
            );
            entries.extend(
                LimiterField::SPELLINGS
                    .iter()
                    .map(|&(s, f)| (s, Self::Limiter(f))),
            );
            entries.extend(
                ClipperField::SPELLINGS
                    .iter()
                    .map(|&(s, f)| (s, Self::Clipper(f))),
            );
            entries.extend(
                TransientField::SPELLINGS
                    .iter()
                    .map(|&(s, f)| (s, Self::Transient(f))),
            );
            entries.extend(
                CrusherField::SPELLINGS
                    .iter()
                    .map(|&(s, f)| (s, Self::Crusher(f))),
            );
            entries.extend(
                NoiseField::SPELLINGS
                    .iter()
                    .map(|&(s, f)| (s, Self::Noise(f))),
            );
            entries.extend(
                SampleDelayField::SPELLINGS
                    .iter()
                    .map(|&(s, f)| (s, Self::SampleDelay(f))),
            );
            SpellingIndex::build_from_slices(&[&entries])
        });
        index
            .lookup(name)
            .or_else(|| {
                ModulationField::from_name(name).map(|(kind, field)| Self::Modulation(kind, field))
            })
            .or_else(|| AmpCabField::from_name(name).map(Self::AmpCab))
            .or_else(|| MultibandCompField::from_name(name).map(Self::MultibandComp))
            .or_else(|| DeEsserField::from_name(name).map(Self::DeEsser))
            .or_else(|| VocalRiderField::from_name(name).map(Self::VocalRider))
            .or_else(|| VocalShifterField::from_name(name).map(Self::VocalShifter))
            .or_else(|| ExciterField::from_name(name).map(Self::Exciter))
            .or_else(|| GateField::from_name(name).map(Self::Gate))
            .or_else(|| CombField::from_name(name).map(Self::Comb))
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
            Self::AmpCab(field) => field.canonical_name(),
            Self::MultibandComp(field) => field.canonical_name(),
            Self::DeEsser(field) => field.canonical_name(),
            Self::VocalRider(field) => field.canonical_name(),
            Self::VocalShifter(field) => field.canonical_name(),
            Self::Exciter(field) => field.canonical_name(),
            Self::Gate(field) => field.canonical_name(),
            Self::Comb(field) => field.canonical_name(),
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
            Self::AmpCab(_) => DeviceParamFamily::AmpCab,
            Self::MultibandComp(_) => DeviceParamFamily::MultibandComp,
            Self::DeEsser(_) => DeviceParamFamily::DeEsser,
            Self::VocalRider(_) => DeviceParamFamily::VocalRider,
            Self::VocalShifter(_) => DeviceParamFamily::VocalShifter,
            Self::Exciter(_) => DeviceParamFamily::Exciter,
            Self::Gate(_) => DeviceParamFamily::Gate,
            Self::Comb(_) => DeviceParamFamily::Comb,
        }
    }

    /// 本字段能否作 `DeviceParam` **自动化**落点（唯一判定，`T-FIX-2016882`）：
    /// 只有延迟同步四字段不可（见 [`DelayField::is_automatable`]）。
    #[must_use]
    pub const fn is_automatable(self) -> bool {
        match self {
            Self::Delay(field) => field.is_automatable(),
            Self::Limiter(LimiterField::Lookahead) => false,
            Self::VocalRider(VocalRiderField::LookaheadMs) => false,
            _ => true,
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
            Self::AmpCab(field) => field.sanitise(value),
            Self::MultibandComp(field) => field.sanitise(value),
            Self::DeEsser(field) => field.sanitise(value),
            Self::VocalRider(field) => field.sanitise(value),
            Self::VocalShifter(field) => field.sanitise(value),
            Self::Exciter(field) => field.sanitise(value),
            Self::Gate(field) => field.sanitise(value),
            Self::Comb(field) => field.sanitise(value),
        }
    }
}

/// 调制效果的一个参数落点（`T-FIX-2012500`）。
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
    /// 输出增益（dB，−24..=24）。`<prefix>output_db` / `<prefix>trim_db`。
    OutputDb,
    /// 输出硬上限（dBFS，−24..=0）。`<prefix>ceiling_db` / `<prefix>limit_db`。
    CeilingDb,
}

impl ModulationField {
    /// 解析一个**带族前缀**的参数名（大小写不敏感，零堆分配）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<(crate::modulation::ModulationKind, Self)> {
        use crate::modulation::ModulationKind;
        let bytes = name.as_bytes();
        let (kind, prefix_len) = match bytes.first().copied()?.to_ascii_lowercase() {
            b'c' if bytes.len() > 7 && bytes[..7].eq_ignore_ascii_case(b"chorus_") => {
                (ModulationKind::Chorus, 7)
            }
            b'f' if bytes.len() > 8 && bytes[..8].eq_ignore_ascii_case(b"flanger_") => {
                (ModulationKind::Flanger, 8)
            }
            b'v' if bytes.len() > 8 && bytes[..8].eq_ignore_ascii_case(b"vibrato_") => {
                (ModulationKind::Vibrato, 8)
            }
            b'm' if bytes.len() > 11 && bytes[..11].eq_ignore_ascii_case(b"micropitch_") => {
                (ModulationKind::MicroPitch, 11)
            }
            b'm' if bytes.len() > 12 && bytes[..12].eq_ignore_ascii_case(b"micro_pitch_") => {
                (ModulationKind::MicroPitch, 12)
            }
            _ => return None,
        };
        let suffix = &name[prefix_len..];
        let field = if suffix.eq_ignore_ascii_case("rate_hz") || suffix.eq_ignore_ascii_case("rate")
        {
            Self::RateHz
        } else if suffix.eq_ignore_ascii_case("depth_ms")
            || suffix.eq_ignore_ascii_case("depth")
            || suffix.eq_ignore_ascii_case("cents")
        {
            Self::DepthMs
        } else if suffix.eq_ignore_ascii_case("delay_ms") || suffix.eq_ignore_ascii_case("delay") {
            Self::DelayMs
        } else if suffix.eq_ignore_ascii_case("feedback") || suffix.eq_ignore_ascii_case("fb") {
            Self::Feedback
        } else if suffix.eq_ignore_ascii_case("mix") || suffix.eq_ignore_ascii_case("wet") {
            Self::Mix
        } else if suffix.eq_ignore_ascii_case("stereo_phase")
            || suffix.eq_ignore_ascii_case("phase")
            || suffix.eq_ignore_ascii_case("width")
        {
            Self::StereoPhase
        } else if suffix.eq_ignore_ascii_case("output_db")
            || suffix.eq_ignore_ascii_case("trim_db")
            || suffix.eq_ignore_ascii_case("wet_gain_db")
        {
            Self::OutputDb
        } else if suffix.eq_ignore_ascii_case("ceiling_db")
            || suffix.eq_ignore_ascii_case("limit_db")
        {
            Self::CeilingDb
        } else {
            return None;
        };
        Some((kind, field))
    }

    /// 把绝对值写进参数结构；非有限/越界由 `ModulationParams::sanitised` 统一收口。
    #[must_use]
    pub const fn canonical_name(self, kind: ModulationKind) -> &'static str {
        match (kind, self) {
            (ModulationKind::Chorus, Self::RateHz) => "chorus_rate_hz",
            (ModulationKind::Chorus, Self::DepthMs) => "chorus_depth_ms",
            (ModulationKind::Chorus, Self::DelayMs) => "chorus_delay_ms",
            (ModulationKind::Chorus, Self::Feedback) => "chorus_feedback",
            (ModulationKind::Chorus, Self::Mix) => "chorus_mix",
            (ModulationKind::Chorus, Self::StereoPhase) => "chorus_stereo_phase",
            (ModulationKind::Chorus, Self::OutputDb) => "chorus_output_db",
            (ModulationKind::Chorus, Self::CeilingDb) => "chorus_ceiling_db",
            (ModulationKind::Flanger, Self::RateHz) => "flanger_rate_hz",
            (ModulationKind::Flanger, Self::DepthMs) => "flanger_depth_ms",
            (ModulationKind::Flanger, Self::DelayMs) => "flanger_delay_ms",
            (ModulationKind::Flanger, Self::Feedback) => "flanger_feedback",
            (ModulationKind::Flanger, Self::Mix) => "flanger_mix",
            (ModulationKind::Flanger, Self::StereoPhase) => "flanger_stereo_phase",
            (ModulationKind::Flanger, Self::OutputDb) => "flanger_output_db",
            (ModulationKind::Flanger, Self::CeilingDb) => "flanger_ceiling_db",
            (ModulationKind::Vibrato, Self::RateHz) => "vibrato_rate_hz",
            (ModulationKind::Vibrato, Self::DepthMs) => "vibrato_depth_ms",
            (ModulationKind::Vibrato, Self::DelayMs) => "vibrato_delay_ms",
            (ModulationKind::Vibrato, Self::Feedback) => "vibrato_feedback",
            (ModulationKind::Vibrato, Self::Mix) => "vibrato_mix",
            (ModulationKind::Vibrato, Self::StereoPhase) => "vibrato_stereo_phase",
            (ModulationKind::Vibrato, Self::OutputDb) => "vibrato_output_db",
            (ModulationKind::Vibrato, Self::CeilingDb) => "vibrato_ceiling_db",
            (ModulationKind::MicroPitch, Self::RateHz) => "micropitch_rate_hz",
            (ModulationKind::MicroPitch, Self::DepthMs) => "micropitch_cents",
            (ModulationKind::MicroPitch, Self::DelayMs) => "micropitch_delay_ms",
            (ModulationKind::MicroPitch, Self::Feedback) => "micropitch_feedback",
            (ModulationKind::MicroPitch, Self::Mix) => "micropitch_mix",
            (ModulationKind::MicroPitch, Self::StereoPhase) => "micropitch_width",
            (ModulationKind::MicroPitch, Self::OutputDb) => "micropitch_output_db",
            (ModulationKind::MicroPitch, Self::CeilingDb) => "micropitch_ceiling_db",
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
            Self::OutputDb => params.output_db,
            Self::CeilingDb => params.ceiling_db,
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
            Self::OutputDb => params.output_db = value,
            Self::CeilingDb => params.ceiling_db = value,
        }
    }
}

/// 噪声门 / 扩展器 / 闪避器上**可被 `DeviceParam` 自动化落点**的字段（审计 544 I1）。
///
/// 拼写双认：插入种子与 MCP 写入用 snake 名（`gate_threshold_db` 等，规范名），
/// 旧工程与自动化用 dotted 名（`gate.threshold_db` 等）。两套拼写只在
/// [`GateField::SPELLINGS`] 一处登记，投影（`yeban-mix`）与实时自动化
/// （`yeban-engine`）共用，避免一处认、一处不认时设备装得上却听不见。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GateField {
    /// 开门阈值（dBFS）。`gate_threshold_db` / `gate.threshold_db`。
    ThresholdDb,
    /// 最大衰减下限（dB）。`gate_range_db` / `gate.range_db`。
    RangeDb,
    /// 扩展/关门斜率比率。`gate_ratio` / `gate.ratio`。
    Ratio,
    /// 起振开门时间（秒）。`gate_attack_s` / `gate.attack_s`。
    AttackS,
    /// 保持时间（秒）。`gate_hold_s` / `gate.hold_s`。
    HoldS,
    /// 释放关门时间（秒）。`gate_release_s` / `gate.release_s`。
    ReleaseS,
    /// 工作模式（0=Gate, 1=Expander, 2=Ducker）。`gate_mode` / `gate.mode`。
    Mode,
    /// 侧链高通截止频率（Hz）。`gate_hpf_hz` / `gate.hpf_hz`。
    HpfHz,
    /// 侧链低通截止频率（Hz）。`gate_lpf_hz` / `gate.lpf_hz`。
    LpfHz,
    /// 关门迟滞量（dB）。`gate_hysteresis_db` / `gate.hysteresis_db`。
    HysteresisDb,
}

impl GateField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[
        Self::ThresholdDb,
        Self::RangeDb,
        Self::Ratio,
        Self::AttackS,
        Self::HoldS,
        Self::ReleaseS,
        Self::Mode,
        Self::HpfHz,
        Self::LpfHz,
        Self::HysteresisDb,
    ];

    /// **全部拼写** → 字段（`20` 条 = `10` 个字段 × snake / dotted 双认）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("gate_threshold_db", Self::ThresholdDb),
        ("gate.threshold_db", Self::ThresholdDb),
        ("gate_range_db", Self::RangeDb),
        ("gate.range_db", Self::RangeDb),
        ("gate_ratio", Self::Ratio),
        ("gate.ratio", Self::Ratio),
        ("gate_attack_s", Self::AttackS),
        ("gate.attack_s", Self::AttackS),
        ("gate_hold_s", Self::HoldS),
        ("gate.hold_s", Self::HoldS),
        ("gate_release_s", Self::ReleaseS),
        ("gate.release_s", Self::ReleaseS),
        ("gate_mode", Self::Mode),
        ("gate.mode", Self::Mode),
        ("gate_hpf_hz", Self::HpfHz),
        ("gate.hpf_hz", Self::HpfHz),
        ("gate_lpf_hz", Self::LpfHz),
        ("gate.lpf_hz", Self::LpfHz),
        ("gate_hysteresis_db", Self::HysteresisDb),
        ("gate.hysteresis_db", Self::HysteresisDb),
    ];

    /// 名字 → 字段（大小写不敏感，snake / dotted 双认）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        static INDEX: OnceLock<SpellingIndex<GateField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
    }

    /// 规范名（snake，与插入种子 / MCP 写入一致）。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::ThresholdDb => "gate_threshold_db",
            Self::RangeDb => "gate_range_db",
            Self::Ratio => "gate_ratio",
            Self::AttackS => "gate_attack_s",
            Self::HoldS => "gate_hold_s",
            Self::ReleaseS => "gate_release_s",
            Self::Mode => "gate_mode",
            Self::HpfHz => "gate_hpf_hz",
            Self::LpfHz => "gate_lpf_hz",
            Self::HysteresisDb => "gate_hysteresis_db",
        }
    }

    /// 本字段是否是**开关**（噪声门没有开关字段）。
    #[must_use]
    pub const fn is_flag(self) -> bool {
        false
    }

    /// 从参数结构里读这个字段。
    #[must_use]
    pub fn read(self, params: &crate::gate::NoiseGateParams) -> f32 {
        match self {
            Self::ThresholdDb => params.threshold_db,
            Self::RangeDb => params.range_db,
            Self::Ratio => params.ratio,
            Self::AttackS => params.attack_s,
            Self::HoldS => params.hold_s,
            Self::ReleaseS => params.release_s,
            Self::Mode => match params.mode {
                crate::gate::GateMode::Gate => 0.0,
                crate::gate::GateMode::Expander => 1.0,
                crate::gate::GateMode::Ducker => 2.0,
            },
            Self::HpfHz => params.hpf_hz,
            Self::LpfHz => params.lpf_hz,
            Self::HysteresisDb => params.hysteresis_db,
        }
    }

    /// 把**原生绝对值**写进参数结构（⛔ 不在这里钳制：钳制在 `sanitised()`；
    /// 非有限值不写入，免得 NaN 毒化整台门）。
    pub fn store(self, params: &mut crate::gate::NoiseGateParams, value: f32) {
        if !value.is_finite() {
            return;
        }
        match self {
            Self::ThresholdDb => params.threshold_db = value,
            Self::RangeDb => params.range_db = value,
            Self::Ratio => params.ratio = value,
            Self::AttackS => params.attack_s = value,
            Self::HoldS => params.hold_s = value,
            Self::ReleaseS => params.release_s = value,
            Self::Mode => {
                params.mode = match value.round().clamp(0.0, 2.0) as i32 {
                    1 => crate::gate::GateMode::Expander,
                    2 => crate::gate::GateMode::Ducker,
                    _ => crate::gate::GateMode::Gate,
                };
            }
            Self::HpfHz => params.hpf_hz = value,
            Self::LpfHz => params.lpf_hz = value,
            Self::HysteresisDb => params.hysteresis_db = value,
        }
    }

    /// 与器件**同一次**钳制：把值写进一份 `DEFAULT`、`sanitised()`、再读回来。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = crate::gate::NoiseGateParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 反馈梳状滤波器（`comb`）的三旋钮字段映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CombField {
    /// 谐振基频（Hz）。`comb_freq_hz` / `comb_freq`。
    FreqHz,
    /// 反馈谐振度（0..=1）。`comb_feedback` / `comb_resonance`。
    Resonance,
    /// 干湿比（0..=1）。`comb_mix`。
    Mix,
    /// 输出增益（dB，−24..=24）。`comb_output_db` / `comb_trim_db` / `comb_makeup_db`。
    OutputDb,
    /// 输出硬上限（dBFS，−24..=0）。`comb_ceiling_db` / `comb_limit_db`。
    CeilingDb,
}

impl CombField {
    /// 全部字段。
    pub const ALL: &'static [Self] = &[
        Self::FreqHz,
        Self::Resonance,
        Self::Mix,
        Self::OutputDb,
        Self::CeilingDb,
    ];

    /// 拼写表（与 `yeban_mix::comb_of` 双认口径一致）。
    pub const SPELLINGS: &'static [(&'static str, Self)] = &[
        ("comb_freq_hz", Self::FreqHz),
        ("comb_freq", Self::FreqHz),
        ("comb_feedback", Self::Resonance),
        ("comb_resonance", Self::Resonance),
        ("comb_mix", Self::Mix),
        ("comb_output_db", Self::OutputDb),
        ("comb_trim_db", Self::OutputDb),
        ("comb_makeup_db", Self::OutputDb),
        ("comb_wet_gain_db", Self::OutputDb),
        ("comb_ceiling_db", Self::CeilingDb),
        ("comb_limit_db", Self::CeilingDb),
    ];

    /// 名字 → 字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        static INDEX: OnceLock<SpellingIndex<CombField>> = OnceLock::new();
        INDEX
            .get_or_init(|| SpellingIndex::build(Self::SPELLINGS))
            .lookup(name)
    }

    /// 规范名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::FreqHz => "comb_freq_hz",
            Self::Resonance => "comb_feedback",
            Self::Mix => "comb_mix",
            Self::OutputDb => "comb_output_db",
            Self::CeilingDb => "comb_ceiling_db",
        }
    }

    /// 读取字段值。
    #[must_use]
    pub fn read(self, params: &crate::comb::CombParams) -> f32 {
        match self {
            Self::FreqHz => params.freq_hz,
            Self::Resonance => params.resonance,
            Self::Mix => params.mix,
            Self::OutputDb => params.output_db,
            Self::CeilingDb => params.ceiling_db,
        }
    }

    /// 写入原生绝对值（钳制在 `sanitise`）。
    pub fn store(self, params: &mut crate::comb::CombParams, value: f32) {
        match self {
            Self::FreqHz => params.freq_hz = value,
            Self::Resonance => params.resonance = value,
            Self::Mix => params.mix = value,
            Self::OutputDb => params.output_db = value,
            Self::CeilingDb => params.ceiling_db = value,
        }
    }

    /// 与器件同一份 `sanitised` 钳制。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = crate::comb::CombParams::default();
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 吉他/贝斯箱头 + 箱体 IR（`amp_cab`）参数字段映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AmpCabField {
    /// 前级过载驱动量（0..=1）。`amp_drive` / `amp_gain`。
    Drive,
    /// 低频音色堆栈（-12..=12 dB）。`amp_bass_db` / `amp_bass`。
    BassDb,
    /// 中频音色堆栈（-12..=12 dB）。`amp_mid_db` / `amp_mid`。
    MidDb,
    /// 高频音色堆栈（-12..=12 dB）。`amp_treble_db` / `amp_treble`。
    TrebleDb,
    /// 功放临场度（-12..=12 dB）。`amp_presence_db` / `amp_presence`。
    PresenceDb,
    /// 功放动态压降（0..=1）。`amp_sag`。
    Sag,
    /// 内置箱体 IR 型号（0=Bypass, 1=4x12 British, 2=4x12 Recto, 3=2x12 Twin, 4=2x12 AC30, 5=8x10 Bass）。`amp_cab_model` / `cab_model`。
    CabModel,
    /// 输出增益（-24..=12 dB）。`amp_output_db` / `amp_output`。
    OutputDb,
    /// 干湿比（0..=1）。`amp_mix`。
    Mix,
    /// 输出硬上限（dBFS，−24..=0）。`amp_ceiling_db` / `cab_ceiling_db`。
    CeilingDb,
}

impl AmpCabField {
    /// 按参数名查找字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "amp_drive" | "amp_gain" => Some(Self::Drive),
            "amp_bass_db" | "amp_bass" => Some(Self::BassDb),
            "amp_mid_db" | "amp_mid" => Some(Self::MidDb),
            "amp_treble_db" | "amp_treble" => Some(Self::TrebleDb),
            "amp_presence_db" | "amp_presence" => Some(Self::PresenceDb),
            "amp_sag" => Some(Self::Sag),
            "amp_cab_model" | "cab_model" => Some(Self::CabModel),
            "amp_output_db" | "amp_output" => Some(Self::OutputDb),
            "amp_mix" => Some(Self::Mix),
            "amp_ceiling_db" | "cab_ceiling_db" | "amp_limit_db" => Some(Self::CeilingDb),
            _ => None,
        }
    }

    /// 将参数写入 `AmpCabParams`。
    pub fn store(self, params: &mut crate::amp_cab::AmpCabParams, value: f32) {
        if !value.is_finite() {
            return;
        }
        match self {
            Self::Drive => params.drive = value,
            Self::BassDb => params.bass_db = value,
            Self::MidDb => params.mid_db = value,
            Self::TrebleDb => params.treble_db = value,
            Self::PresenceDb => params.presence_db = value,
            Self::Sag => params.sag = value,
            Self::CabModel => params.cab_model = crate::amp_cab::CabModel::from_f32(value),
            Self::OutputDb => params.output_db = value,
            Self::Mix => params.mix = value,
            Self::CeilingDb => params.ceiling_db = value,
        }
    }

    /// 规范参数名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Drive => "amp_drive",
            Self::BassDb => "amp_bass",
            Self::MidDb => "amp_mid",
            Self::TrebleDb => "amp_treble",
            Self::PresenceDb => "amp_presence",
            Self::Sag => "amp_sag",
            Self::CabModel => "amp_cab_model",
            Self::OutputDb => "amp_output_db",
            Self::Mix => "amp_mix",
            Self::CeilingDb => "amp_ceiling_db",
        }
    }

    /// 从 `AmpCabParams` 读出当前标量值。
    #[must_use]
    pub const fn read(self, params: &crate::amp_cab::AmpCabParams) -> f32 {
        match self {
            Self::Drive => params.drive,
            Self::BassDb => params.bass_db,
            Self::MidDb => params.mid_db,
            Self::TrebleDb => params.treble_db,
            Self::PresenceDb => params.presence_db,
            Self::Sag => params.sag,
            Self::CabModel => (params.cab_model as u8) as f32,
            Self::OutputDb => params.output_db,
            Self::Mix => params.mix,
            Self::CeilingDb => params.ceiling_db,
        }
    }

    /// 与器件同口径钳制单个标量值。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = crate::amp_cab::AmpCabParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 三段多段压缩器（`multiband_comp`）参数字段映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MultibandCompField {
    /// 低/中分频点（Hz）。`mb_low_hz` / `mb_low_crossover_hz`。
    LowCrossoverHz,
    /// 中/高分频点（Hz）。`mb_high_hz` / `mb_high_crossover_hz`。
    HighCrossoverHz,
    /// 低频阈值（dBFS）。`mb_low_thresh_db` / `mb_low_threshold_db`。
    LowThresholdDb,
    /// 低频压缩比。`mb_low_ratio`。
    LowRatio,
    /// 低频补偿增益（dB）。`mb_low_gain_db`。
    LowGainDb,
    /// 中频阈值（dBFS）。`mb_mid_thresh_db` / `mb_mid_threshold_db`。
    MidThresholdDb,
    /// 中频压缩比。`mb_mid_ratio`。
    MidRatio,
    /// 中频补偿增益（dB）。`mb_mid_gain_db`。
    MidGainDb,
    /// 高频阈值（dBFS）。`mb_high_thresh_db` / `mb_high_threshold_db`。
    HighThresholdDb,
    /// 高频压缩比。`mb_high_ratio`。
    HighRatio,
    /// 高频补偿增益（dB）。`mb_high_gain_db`。
    HighGainDb,
    /// 起音时间（ms）。`mb_attack_ms`。
    AttackMs,
    /// 释音时间（ms）。`mb_release_ms`。
    ReleaseMs,
    /// 干湿比（0..=1）。`mb_mix`。
    Mix,
    /// 独奏频段（0=全部, 1=低, 2=中, 3=高）。`mb_solo_band`。
    SoloBand,
    /// 外部侧链仅触发低频段（0=全频段, 1=仅低频段）。`mb_sc_low_only`。
    SidechainLowOnly,
    /// 外部侧链分频段位掩码（0=跟随 `mb_sc_low_only`，1=低，2=中，4=高，7=全三段）。`mb_sc_band_mask`。
    SidechainBandMask,
    /// 外部侧链带通滤波下限（Hz，0=关闭）。`mb_sc_band_lo_hz`。
    SidechainBandLoHz,
    /// 外部侧链带通滤波上限（Hz，0=关闭）。`mb_sc_band_hi_hz`。
    SidechainBandHiHz,
    /// 外部侧链固定最大闪避深度（dB，0=传统阈值压缩）。`mb_sc_duck_db`。
    SidechainDuckDb,
}

impl MultibandCompField {
    /// 按参数名查找字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "mb_low_hz" | "mb_low_xover_hz" | "mb_low_crossover_hz" => Some(Self::LowCrossoverHz),
            "mb_high_hz" | "mb_high_xover_hz" | "mb_high_crossover_hz" => {
                Some(Self::HighCrossoverHz)
            }
            "mb_low_thresh_db" | "mb_low_threshold_db" => Some(Self::LowThresholdDb),
            "mb_low_ratio" => Some(Self::LowRatio),
            "mb_low_gain_db" | "mb_low_makeup_db" => Some(Self::LowGainDb),
            "mb_mid_thresh_db" | "mb_mid_threshold_db" => Some(Self::MidThresholdDb),
            "mb_mid_ratio" => Some(Self::MidRatio),
            "mb_mid_gain_db" | "mb_mid_makeup_db" => Some(Self::MidGainDb),
            "mb_high_thresh_db" | "mb_high_threshold_db" => Some(Self::HighThresholdDb),
            "mb_high_ratio" => Some(Self::HighRatio),
            "mb_high_gain_db" | "mb_high_makeup_db" => Some(Self::HighGainDb),
            "mb_attack_ms" => Some(Self::AttackMs),
            "mb_release_ms" => Some(Self::ReleaseMs),
            "mb_mix" => Some(Self::Mix),
            "mb_solo_band" => Some(Self::SoloBand),
            "mb_sc_low_only" | "mb_sidechain_low_only" => Some(Self::SidechainLowOnly),
            "mb_sc_band_mask" | "mb_sc_bands" => Some(Self::SidechainBandMask),
            "mb_sc_band_lo_hz" | "mb_sc_lo_hz" => Some(Self::SidechainBandLoHz),
            "mb_sc_band_hi_hz" | "mb_sc_hi_hz" => Some(Self::SidechainBandHiHz),
            "mb_sc_duck_db" | "mb_sc_depth_db" => Some(Self::SidechainDuckDb),
            _ => None,
        }
    }

    /// 将参数写入 `MultibandCompParams`。
    pub fn store(self, params: &mut crate::multiband_comp::MultibandCompParams, value: f32) {
        if !value.is_finite() {
            return;
        }
        match self {
            Self::LowCrossoverHz => params.low_crossover_hz = value,
            Self::HighCrossoverHz => params.high_crossover_hz = value,
            Self::LowThresholdDb => params.low_threshold_db = value,
            Self::LowRatio => params.low_ratio = value,
            Self::LowGainDb => params.low_gain_db = value,
            Self::MidThresholdDb => params.mid_threshold_db = value,
            Self::MidRatio => params.mid_ratio = value,
            Self::MidGainDb => params.mid_gain_db = value,
            Self::HighThresholdDb => params.high_threshold_db = value,
            Self::HighRatio => params.high_ratio = value,
            Self::HighGainDb => params.high_gain_db = value,
            Self::AttackMs => params.attack_ms = value,
            Self::ReleaseMs => params.release_ms = value,
            Self::Mix => params.mix = value,
            Self::SoloBand => params.solo_band = value.round().clamp(0.0, 3.0) as u8,
            Self::SidechainLowOnly => params.sidechain_low_only = value >= 0.5,
            Self::SidechainBandMask => {
                params.sidechain_band_mask = value.round().clamp(0.0, 7.0) as u8
            }
            Self::SidechainBandLoHz => params.sidechain_band_lo_hz = value,
            Self::SidechainBandHiHz => params.sidechain_band_hi_hz = value,
            Self::SidechainDuckDb => params.sidechain_duck_db = value,
        }
    }

    /// 规范参数名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::LowCrossoverHz => "mb_low_xover_hz",
            Self::HighCrossoverHz => "mb_high_xover_hz",
            Self::LowThresholdDb => "mb_low_thresh_db",
            Self::LowRatio => "mb_low_ratio",
            Self::LowGainDb => "mb_low_makeup_db",
            Self::MidThresholdDb => "mb_mid_thresh_db",
            Self::MidRatio => "mb_mid_ratio",
            Self::MidGainDb => "mb_mid_makeup_db",
            Self::HighThresholdDb => "mb_high_thresh_db",
            Self::HighRatio => "mb_high_ratio",
            Self::HighGainDb => "mb_high_makeup_db",
            Self::AttackMs => "mb_attack_ms",
            Self::ReleaseMs => "mb_release_ms",
            Self::Mix => "mb_mix",
            Self::SoloBand => "mb_solo_band",
            Self::SidechainLowOnly => "mb_sc_low_only",
            Self::SidechainBandMask => "mb_sc_band_mask",
            Self::SidechainBandLoHz => "mb_sc_band_lo_hz",
            Self::SidechainBandHiHz => "mb_sc_band_hi_hz",
            Self::SidechainDuckDb => "mb_sc_duck_db",
        }
    }

    /// 从 `MultibandCompParams` 读出当前标量值。
    #[must_use]
    pub const fn read(self, params: &crate::multiband_comp::MultibandCompParams) -> f32 {
        match self {
            Self::LowCrossoverHz => params.low_crossover_hz,
            Self::HighCrossoverHz => params.high_crossover_hz,
            Self::LowThresholdDb => params.low_threshold_db,
            Self::LowRatio => params.low_ratio,
            Self::LowGainDb => params.low_gain_db,
            Self::MidThresholdDb => params.mid_threshold_db,
            Self::MidRatio => params.mid_ratio,
            Self::MidGainDb => params.mid_gain_db,
            Self::HighThresholdDb => params.high_threshold_db,
            Self::HighRatio => params.high_ratio,
            Self::HighGainDb => params.high_gain_db,
            Self::AttackMs => params.attack_ms,
            Self::ReleaseMs => params.release_ms,
            Self::Mix => params.mix,
            Self::SoloBand => params.solo_band as f32,
            Self::SidechainLowOnly => {
                if params.sidechain_low_only {
                    1.0
                } else {
                    0.0
                }
            }
            Self::SidechainBandMask => params.sidechain_band_mask as f32,
            Self::SidechainBandLoHz => params.sidechain_band_lo_hz,
            Self::SidechainBandHiHz => params.sidechain_band_hi_hz,
            Self::SidechainDuckDb => params.sidechain_duck_db,
        }
    }

    /// 与器件同口径钳制单个标量值。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = crate::multiband_comp::MultibandCompParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 专属齿音消除器（`deesser`）参数字段映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeEsserField {
    /// 齿音中心频率（Hz）。`deesser_freq_hz` / `deesser_freq`。
    FreqHz,
    /// 触发阈值（dBFS）。`deesser_threshold_db` / `deesser_thresh_db`。
    ThresholdDb,
    /// 最大衰减深度（dB）。`deesser_range_db` / `deesser_depth_db`。
    RangeDb,
    /// 压缩比。`deesser_ratio`。
    Ratio,
    /// 分频/宽带切换（1=分频, 0=宽带）。`deesser_split_band` / `deesser_split`。
    SplitBand,
    /// 侧链监听（0=关, 1=开）。`deesser_listen`。
    Listen,
    /// 齿音带通 Q 值（0.5..=8.0）。`deesser_q`。
    Q,
    /// 检波起振时间（ms）。`deesser_attack_ms` / `deesser_attack`。
    AttackMs,
    /// 检波释放时间（ms）。`deesser_release_ms` / `deesser_release`。
    ReleaseMs,
}

impl DeEsserField {
    /// 按参数名查找字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "deesser_freq_hz" | "deesser_freq" => Some(Self::FreqHz),
            "deesser_threshold_db" | "deesser_thresh_db" => Some(Self::ThresholdDb),
            "deesser_range_db" | "deesser_depth_db" => Some(Self::RangeDb),
            "deesser_ratio" => Some(Self::Ratio),
            "deesser_split_band" | "deesser_split" => Some(Self::SplitBand),
            "deesser_listen" => Some(Self::Listen),
            "deesser_q" => Some(Self::Q),
            "deesser_attack_ms" | "deesser_attack" => Some(Self::AttackMs),
            "deesser_release_ms" | "deesser_release" => Some(Self::ReleaseMs),
            _ => None,
        }
    }

    /// 将参数写入 `DeEsserParams`。
    pub fn store(self, params: &mut crate::deesser::DeEsserParams, value: f32) {
        if !value.is_finite() {
            return;
        }
        match self {
            Self::FreqHz => params.freq_hz = value,
            Self::ThresholdDb => params.threshold_db = value,
            Self::RangeDb => params.range_db = value,
            Self::Ratio => params.ratio = value,
            Self::SplitBand => params.split_band = value >= 0.5,
            Self::Listen => params.listen = value >= 0.5,
            Self::Q => params.q = value,
            Self::AttackMs => params.attack_ms = value,
            Self::ReleaseMs => params.release_ms = value,
        }
    }

    /// 规范参数名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::FreqHz => "deesser_freq_hz",
            Self::ThresholdDb => "deesser_threshold_db",
            Self::RangeDb => "deesser_range_db",
            Self::Ratio => "deesser_ratio",
            Self::SplitBand => "deesser_split_band",
            Self::Listen => "deesser_listen",
            Self::Q => "deesser_q",
            Self::AttackMs => "deesser_attack_ms",
            Self::ReleaseMs => "deesser_release_ms",
        }
    }

    /// 从 `DeEsserParams` 读出当前标量值。
    #[must_use]
    pub const fn read(self, params: &crate::deesser::DeEsserParams) -> f32 {
        match self {
            Self::FreqHz => params.freq_hz,
            Self::ThresholdDb => params.threshold_db,
            Self::RangeDb => params.range_db,
            Self::Ratio => params.ratio,
            Self::SplitBand => {
                if params.split_band {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Listen => {
                if params.listen {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Q => params.q,
            Self::AttackMs => params.attack_ms,
            Self::ReleaseMs => params.release_ms,
        }
    }

    /// 与器件同口径钳制单个标量值。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = crate::deesser::DeEsserParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 前瞻式自动人声电平骑乘器（`vocal_rider`）参数字段映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VocalRiderField {
    /// 器件总开关（0 = 零延迟直通，1 = 开启）。`vocal_rider_enabled` / `rider_enabled`。
    Enabled,
    /// 目标电平（dBFS）。`vocal_rider_target_db` / `rider_target_db`。
    TargetDb,
    /// 最大自动提升量（dB）。`vocal_rider_max_boost_db` / `rider_max_boost_db`。
    MaxBoostDb,
    /// 最大自动衰减量（dB）。`vocal_rider_max_cut_db` / `rider_max_cut_db`。
    MaxCutDb,
    /// 静音/呼吸门控阈值（dBFS）。`vocal_rider_gate_db` / `rider_gate_db`。
    GateDb,
    /// 推子响应速度（ms）。`vocal_rider_speed_ms` / `rider_speed_ms`。
    SpeedMs,
    /// 前瞻时间（ms）。`vocal_rider_lookahead_ms` / `rider_lookahead_ms`。
    LookaheadMs,
    /// 输出微调（dB）。`vocal_rider_output_db` / `rider_output_db`。
    OutputDb,
    /// 干湿比（0..=1）。`vocal_rider_mix` / `rider_mix`。
    Mix,
    /// 输出硬上限（dBFS，−24..=0）。`vocal_rider_ceiling_db` / `rider_ceiling_db`。
    CeilingDb,
}

impl VocalRiderField {
    /// 按参数名查找字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "vocal_rider_enabled" | "rider_enabled" => Some(Self::Enabled),
            "vocal_rider_target_db" | "rider_target_db" => Some(Self::TargetDb),
            "vocal_rider_max_boost_db" | "rider_max_boost_db" => Some(Self::MaxBoostDb),
            "vocal_rider_max_cut_db" | "rider_max_cut_db" => Some(Self::MaxCutDb),
            "vocal_rider_gate_db" | "rider_gate_db" => Some(Self::GateDb),
            "vocal_rider_speed_ms" | "rider_speed_ms" => Some(Self::SpeedMs),
            "vocal_rider_lookahead_ms" | "rider_lookahead_ms" => Some(Self::LookaheadMs),
            "vocal_rider_output_db" | "rider_output_db" => Some(Self::OutputDb),
            "vocal_rider_mix" | "rider_mix" => Some(Self::Mix),
            "vocal_rider_ceiling_db" | "rider_ceiling_db" => Some(Self::CeilingDb),
            _ => None,
        }
    }

    /// 将参数写入 `VocalRiderParams`。
    pub fn store(self, params: &mut crate::vocal_rider::VocalRiderParams, value: f32) {
        if !value.is_finite() {
            return;
        }
        match self {
            Self::Enabled => params.enabled = value >= 0.5,
            Self::TargetDb => params.target_db = value,
            Self::MaxBoostDb => params.max_boost_db = value,
            Self::MaxCutDb => params.max_cut_db = value,
            Self::GateDb => params.gate_db = value,
            Self::SpeedMs => params.speed_ms = value,
            Self::LookaheadMs => params.lookahead_ms = value,
            Self::OutputDb => params.output_db = value,
            Self::Mix => params.mix = value,
            Self::CeilingDb => params.ceiling_db = value,
        }
    }

    /// 规范参数名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Enabled => "vocal_rider_enabled",
            Self::TargetDb => "vocal_rider_target_db",
            Self::MaxBoostDb => "vocal_rider_max_boost_db",
            Self::MaxCutDb => "vocal_rider_max_cut_db",
            Self::GateDb => "vocal_rider_gate_db",
            Self::SpeedMs => "vocal_rider_speed_ms",
            Self::LookaheadMs => "vocal_rider_lookahead_ms",
            Self::OutputDb => "vocal_rider_output_db",
            Self::Mix => "vocal_rider_mix",
            Self::CeilingDb => "vocal_rider_ceiling_db",
        }
    }

    /// 从 `VocalRiderParams` 读出当前标量值。
    #[must_use]
    pub const fn read(self, params: &crate::vocal_rider::VocalRiderParams) -> f32 {
        match self {
            Self::Enabled => {
                if params.enabled {
                    1.0
                } else {
                    0.0
                }
            }
            Self::TargetDb => params.target_db,
            Self::MaxBoostDb => params.max_boost_db,
            Self::MaxCutDb => params.max_cut_db,
            Self::GateDb => params.gate_db,
            Self::SpeedMs => params.speed_ms,
            Self::LookaheadMs => params.lookahead_ms,
            Self::OutputDb => params.output_db,
            Self::Mix => params.mix,
            Self::CeilingDb => params.ceiling_db,
        }
    }

    /// 与器件同口径钳制单个标量值。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = crate::vocal_rider::VocalRiderParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 实时共振峰移调 / 人声质地塑形器（`vocal_shifter`）参数字段映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VocalShifterField {
    /// 音高偏移（半音，-12..=+12）。`vocal_shifter_pitch_st` / `shifter_pitch_st`。
    PitchSt,
    /// 精细微调（音分，-50..=+50）。`vocal_shifter_detune_cents` / `shifter_detune_cents`。
    DetuneCents,
    /// 共振峰偏移（半音，-12..=+12）。`vocal_shifter_formant_st` / `shifter_formant_st`。
    FormantSt,
    /// 共振峰联动（0=独立/保共振峰, 1=随音高联动）。`vocal_shifter_formant_link` / `shifter_formant_link`。
    FormantLink,
    /// 模拟电子管驱动（0..=1）。`vocal_shifter_drive` / `shifter_drive`。
    Drive,
    /// 输出微调（dB）。`vocal_shifter_output_db` / `shifter_output_db`。
    OutputDb,
    /// 干湿比（0..=1）。`vocal_shifter_mix` / `shifter_mix`。
    Mix,
    /// 输出硬上限（dBFS，−24..=0）。`vocal_shifter_ceiling_db` / `shifter_ceiling_db`。
    CeilingDb,
}

impl VocalShifterField {
    /// 按参数名查找字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "vocal_shifter_pitch_st" | "shifter_pitch_st" => Some(Self::PitchSt),
            "vocal_shifter_detune_cents" | "shifter_detune_cents" => Some(Self::DetuneCents),
            "vocal_shifter_formant_st" | "shifter_formant_st" => Some(Self::FormantSt),
            "vocal_shifter_formant_link" | "shifter_formant_link" => Some(Self::FormantLink),
            "vocal_shifter_drive" | "shifter_drive" => Some(Self::Drive),
            "vocal_shifter_output_db" | "shifter_output_db" => Some(Self::OutputDb),
            "vocal_shifter_mix" | "shifter_mix" => Some(Self::Mix),
            "vocal_shifter_ceiling_db" | "shifter_ceiling_db" | "vocal_shifter_limit_db" => {
                Some(Self::CeilingDb)
            }
            _ => None,
        }
    }

    /// 将参数写入 `VocalShifterParams`。
    pub fn store(self, params: &mut crate::vocal_shifter::VocalShifterParams, value: f32) {
        if !value.is_finite() {
            return;
        }
        match self {
            Self::PitchSt => params.pitch_st = value,
            Self::DetuneCents => params.detune_cents = value,
            Self::FormantSt => params.formant_st = value,
            Self::FormantLink => params.formant_link = if value >= 0.5 { 1.0 } else { 0.0 },
            Self::Drive => params.drive = value,
            Self::OutputDb => params.output_db = value,
            Self::Mix => params.mix = value,
            Self::CeilingDb => params.ceiling_db = value,
        }
    }

    /// 规范参数名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::PitchSt => "vocal_shifter_pitch_st",
            Self::DetuneCents => "vocal_shifter_detune_cents",
            Self::FormantSt => "vocal_shifter_formant_st",
            Self::FormantLink => "vocal_shifter_formant_link",
            Self::Drive => "vocal_shifter_drive",
            Self::OutputDb => "vocal_shifter_output_db",
            Self::Mix => "vocal_shifter_mix",
            Self::CeilingDb => "vocal_shifter_ceiling_db",
        }
    }

    /// 从 `VocalShifterParams` 读出当前标量值。
    #[must_use]
    pub const fn read(self, params: &crate::vocal_shifter::VocalShifterParams) -> f32 {
        match self {
            Self::PitchSt => params.pitch_st,
            Self::DetuneCents => params.detune_cents,
            Self::FormantSt => params.formant_st,
            Self::FormantLink => params.formant_link,
            Self::Drive => params.drive,
            Self::OutputDb => params.output_db,
            Self::Mix => params.mix,
            Self::CeilingDb => params.ceiling_db,
        }
    }

    /// 与器件同口径钳制单个标量值。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = crate::vocal_shifter::VocalShifterParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}

/// 独立带通谐波激励器（`exciter`）参数字段映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExciterField {
    /// 输入高通频率（Hz）。`exc_lo_hz`。
    LoHz,
    /// 输入低通频率（Hz）。`exc_hi_hz`。
    HiHz,
    /// 谐波驱动量（dB）。`exc_drive_db`。
    DriveDb,
    /// 偶次谐波不对称偏置（0..=1）。`exc_asym`。
    Asym,
    /// 过采样档位（0=1x, 1=2x, 2=4x）。`exc_oversample`。
    Oversample,
    /// 湿声输出高通频率（Hz，0=关闭）。`exc_out_lo_hz`。
    OutLoHz,
    /// 湿声输出低通频率（Hz，0=关闭）。`exc_out_hi_hz`。
    OutHiHz,
    /// 干湿比（0..=1）。`exc_mix`。
    Mix,
    /// 湿声微调增益（dB）。`exc_trim_db`。
    TrimDb,
    /// 右声道微延迟（ms）。`exc_r_delay_ms`。
    RDelayMs,
    /// 输出硬上限（dBFS，-24..=0）。`exc_ceiling_db`。
    CeilingDb,
}

impl ExciterField {
    /// 按参数名查找字段（大小写不敏感）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "exc_lo_hz" | "exciter_lo_hz" => Some(Self::LoHz),
            "exc_hi_hz" | "exciter_hi_hz" => Some(Self::HiHz),
            "exc_drive_db" | "exciter_drive_db" => Some(Self::DriveDb),
            "exc_asym" | "exciter_asym" => Some(Self::Asym),
            "exc_oversample" | "exciter_oversample" => Some(Self::Oversample),
            "exc_out_lo_hz" | "exciter_out_lo_hz" => Some(Self::OutLoHz),
            "exc_out_hi_hz" | "exciter_out_hi_hz" => Some(Self::OutHiHz),
            "exc_mix" | "exciter_mix" => Some(Self::Mix),
            "exc_trim_db" | "exciter_trim_db" => Some(Self::TrimDb),
            "exc_r_delay_ms" | "exciter_r_delay_ms" => Some(Self::RDelayMs),
            "exc_ceiling_db" | "exciter_ceiling_db" => Some(Self::CeilingDb),
            _ => None,
        }
    }

    /// 将参数写入 `ExciterParams`。
    pub fn store(self, params: &mut crate::exciter::ExciterParams, value: f32) {
        if !value.is_finite() {
            return;
        }
        match self {
            Self::LoHz => params.lo_hz = value,
            Self::HiHz => params.hi_hz = value,
            Self::DriveDb => params.drive_db = value,
            Self::Asym => params.asym = value,
            Self::Oversample => params.oversample = value.round().clamp(0.0, 2.0) as u8,
            Self::OutLoHz => params.out_lo_hz = value,
            Self::OutHiHz => params.out_hi_hz = value,
            Self::Mix => params.mix = value,
            Self::TrimDb => params.trim_db = value,
            Self::RDelayMs => params.r_delay_ms = value,
            Self::CeilingDb => params.ceiling_db = value,
        }
    }

    /// 规范参数名。
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::LoHz => "exc_lo_hz",
            Self::HiHz => "exc_hi_hz",
            Self::DriveDb => "exc_drive_db",
            Self::Asym => "exc_asym",
            Self::Oversample => "exc_oversample",
            Self::OutLoHz => "exc_out_lo_hz",
            Self::OutHiHz => "exc_out_hi_hz",
            Self::Mix => "exc_mix",
            Self::TrimDb => "exc_trim_db",
            Self::RDelayMs => "exc_r_delay_ms",
            Self::CeilingDb => "exc_ceiling_db",
        }
    }

    /// 从 `ExciterParams` 读出当前标量值。
    #[must_use]
    pub const fn read(self, params: &crate::exciter::ExciterParams) -> f32 {
        match self {
            Self::LoHz => params.lo_hz,
            Self::HiHz => params.hi_hz,
            Self::DriveDb => params.drive_db,
            Self::Asym => params.asym,
            Self::Oversample => params.oversample as f32,
            Self::OutLoHz => params.out_lo_hz,
            Self::OutHiHz => params.out_hi_hz,
            Self::Mix => params.mix,
            Self::TrimDb => params.trim_db,
            Self::RDelayMs => params.r_delay_ms,
            Self::CeilingDb => params.ceiling_db,
        }
    }

    /// 与器件同口径钳制单个标量值。
    #[must_use]
    pub fn sanitise(self, value: f32) -> f32 {
        let mut params = crate::exciter::ExciterParams::DEFAULT;
        self.store(&mut params, value);
        self.read(&params.sanitised())
    }
}
