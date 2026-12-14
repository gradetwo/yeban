//! SFZ 的 **MIDI CC 调制**：`ccN`（SFZ1 旧形）／`_ccN`／`_onccN`（SFZ2）／`_curveccN`（曲线）。

use crate::curve::{Curve, CurvePoint, curve_value_at};
use crate::eg::EgParam;

/// `ampeg_*` 参数里可被 CC 调制的那一个。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AmpegParam {
    /// `ampeg_attack`（秒）。
    Attack,
    /// `ampeg_hold`（秒）。
    Hold,
    /// `ampeg_decay`（秒）。
    Decay,
    /// `ampeg_sustain`（百分比）。
    Sustain,
    /// `ampeg_release`（秒）。
    Release,
    /// ⭐ `ampeg_delay`（秒；SFZ 包络族片尾加，下标 5）。
    Delay,
    /// ⭐ `ampeg_start`（百分比；SFZ 包络族片尾加，下标 6）。
    Start,
}

impl AmpegParam {
    /// 参数个数（`[T; AmpegParam::COUNT]` 的下标域 ＝ `0..COUNT`）。
    pub const COUNT: usize = 7;

    /// 全部七个参数（声明序；判据与遍历用）。
    pub const ALL: [Self; 7] = [
        Self::Attack,
        Self::Hold,
        Self::Decay,
        Self::Sustain,
        Self::Release,
        Self::Delay,
        Self::Start,
    ];

    /// 在 [`Self::ALL`] 里的下标（`0..=6`）。
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Attack => 0,
            Self::Hold => 1,
            Self::Decay => 2,
            Self::Sustain => 3,
            Self::Release => 4,
            Self::Delay => 5,
            Self::Start => 6,
        }
    }

    /// 不带 `ampeg_` 前缀的参数名（诊断文案用）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Attack => "attack",
            Self::Hold => "hold",
            Self::Decay => "decay",
            Self::Sustain => "sustain",
            Self::Release => "release",
            Self::Delay => "delay",
            Self::Start => "start",
        }
    }

    /// 该参数是不是**时间**（秒）；`false` ⇒ 百分比（`sustain` 与 ⭐ `start`）。
    #[must_use]
    pub const fn is_time(self) -> bool {
        !matches!(self, Self::Sustain | Self::Start)
    }

    /// 按 [`Self::ALL`] 的顺序取第 `index` 个（越界 ⇒ `None`）。
    #[must_use]
    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Attack),
            1 => Some(Self::Hold),
            2 => Some(Self::Decay),
            3 => Some(Self::Sustain),
            4 => Some(Self::Release),
            5 => Some(Self::Delay),
            6 => Some(Self::Start),
            _ => None,
        }
    }
}

/// ⭐⭐ `delta` 的**单位类别**（任务单 `#117`）：把 `#104` 的 `is_time()` **布尔**
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModUnit {
    /// **秒**（`ampeg_attack` / `hold` / `decay` / `release`）：认 `s` / `ms` 后缀。
    Seconds,
    /// **百分比**（`ampeg_sustain` ／ `amplitude`）：认 `%` 后缀。
    Percent,
    /// ⭐⭐ **音分**（`tune`）：⛔ **不认任何后缀** —— 规范里 `cents` 没有后缀写法，
    Cents,
    /// ⭐⭐ **分贝**（`volume`；任务单 `#119`）：⛔ **不认任何后缀** —— 规范里 `dB`
    Decibels,
    /// ⭐⭐ **赫兹**（`cutoff`；本片）——**第五个**单位类别，与 `Cents`／`Decibels`
    Hertz,
}

impl ModUnit {
    /// 该单位类别**接受的后缀**（诊断与判据文案用；空串 ＝ 无后缀）。
    #[must_use]
    pub const fn suffixes(self) -> &'static [&'static str] {
        match self {
            Self::Seconds => &["", "s", "ms"],
            Self::Percent => &["", "%"],
            Self::Cents => &[""],
            Self::Decibels => &[""],
            Self::Hertz => &[""],
        }
    }
}

/// ⭐ **调制目标**（任务单 `#115`：把 `#104` 写死的 `AmpegParam` 推广成"目标"）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModTarget {
    /// 五个 `ampeg_*` 参数之一（`#104` 的原始目标、`#106` 的力度支）。
    Ampeg(AmpegParam),
    /// ⭐ `amplitude`（**线性**百分比；任务单 `#115` 的第一个增益族目标）。
    Amplitude,
    /// ⭐⭐ `tune`（**音分**；任务单 `#116` 的第二个被推广目标）。
    Tune,
    /// ⭐⭐ `volume`（**分贝**；任务单 `#119` 的第三个被推广目标，也是**第三个**
    Volume,
    /// ⭐⭐ `pan`（**百分比**；本片的第四个被推广目标，与 `Amplitude` 同单位类别）。
    Pan,
    /// ⭐⭐ `cutoff`（**赫兹**；本片：调制族第五个被推广目标、第五个单位类别 `Hertz`）。
    Cutoff,
    /// ⭐⭐ `position`（**百分比**；声像族建模补全片的新目标，与 `pan` 同单位类别）。
    Position,
    /// ⭐⭐ `width`（**百分比**；声像族建模补全片的新目标，与 `pan` 同单位类别）。
    Width,
    /// ⭐⭐ `fileg`（**滤波包络**；T-FIX-281A 的新目标，`EgParam` 参数化）。
    Fileg(EgParam),
    /// ⭐⭐ `pitcheg`（**音高包络**；T-FIX-281A 的新目标，与 [`Self::Fileg`] 同构）。
    Pitcheg(EgParam),
    /// ⭐⭐ **`resonance` 族**（T-FIX-280）：滤波**谐振**的 CC 调制量，单位 **dB**，
    Resonance,
    /// ⭐⭐ **第二级 `cutoff2` 族**（T-FIX-2003217）：第二级滤波截止的 CC 调制量，
    Cutoff2,
    /// ⭐⭐ **第二级 `resonance2` 族**（T-FIX-2003217）：第二级滤波谐振的 CC
    Resonance2,
}

impl ModTarget {
    /// 目标个数（[`Self::ALL`] 的长度）。
    pub const COUNT: usize = 33;

    /// 全部三十三个目标（声明序；判据与遍历用）。
    pub const ALL: [Self; 33] = [
        Self::Ampeg(AmpegParam::Attack),
        Self::Ampeg(AmpegParam::Hold),
        Self::Ampeg(AmpegParam::Decay),
        Self::Ampeg(AmpegParam::Sustain),
        Self::Ampeg(AmpegParam::Release),
        Self::Ampeg(AmpegParam::Delay),
        Self::Ampeg(AmpegParam::Start),
        Self::Amplitude,
        Self::Tune,
        Self::Volume,
        Self::Pan,
        Self::Cutoff,
        Self::Position,
        Self::Width,
        Self::Fileg(EgParam::Delay),
        Self::Fileg(EgParam::Start),
        Self::Fileg(EgParam::Attack),
        Self::Fileg(EgParam::Hold),
        Self::Fileg(EgParam::Decay),
        Self::Fileg(EgParam::Sustain),
        Self::Fileg(EgParam::Release),
        Self::Fileg(EgParam::Depth),
        Self::Pitcheg(EgParam::Delay),
        Self::Pitcheg(EgParam::Start),
        Self::Pitcheg(EgParam::Attack),
        Self::Pitcheg(EgParam::Hold),
        Self::Pitcheg(EgParam::Decay),
        Self::Pitcheg(EgParam::Sustain),
        Self::Pitcheg(EgParam::Release),
        Self::Pitcheg(EgParam::Depth),
        Self::Resonance,
        Self::Cutoff2,
        Self::Resonance2,
    ];

    /// 在 [`Self::ALL`] 里的下标（`0..=32`）；**这个序就是求和序**。
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Ampeg(param) => param.index(),
            Self::Amplitude => AmpegParam::COUNT,
            Self::Tune => AmpegParam::COUNT + 1,
            Self::Volume => AmpegParam::COUNT + 2,
            Self::Pan => AmpegParam::COUNT + 3,
            Self::Cutoff => AmpegParam::COUNT + 4,
            Self::Position => AmpegParam::COUNT + 5,
            Self::Width => AmpegParam::COUNT + 6,
            Self::Fileg(param) => AmpegParam::COUNT + 7 + param.index(),
            Self::Pitcheg(param) => AmpegParam::COUNT + 15 + param.index(),
            Self::Resonance => AmpegParam::COUNT + 23,
            Self::Cutoff2 => AmpegParam::COUNT + 24,
            Self::Resonance2 => AmpegParam::COUNT + 25,
        }
    }

    /// 规范里的目标名（诊断与判据文案用）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ampeg(AmpegParam::Attack) => "ampeg_attack",
            Self::Ampeg(AmpegParam::Hold) => "ampeg_hold",
            Self::Ampeg(AmpegParam::Decay) => "ampeg_decay",
            Self::Ampeg(AmpegParam::Sustain) => "ampeg_sustain",
            Self::Ampeg(AmpegParam::Release) => "ampeg_release",
            Self::Ampeg(AmpegParam::Delay) => "ampeg_delay",
            Self::Ampeg(AmpegParam::Start) => "ampeg_start",
            Self::Amplitude => "amplitude",
            Self::Tune => "tune",
            Self::Volume => "volume",
            Self::Pan => "pan",
            Self::Cutoff => "cutoff",
            Self::Position => "position",
            Self::Width => "width",
            Self::Fileg(param) => match param {
                EgParam::Delay => "fileg_delay",
                EgParam::Start => "fileg_start",
                EgParam::Attack => "fileg_attack",
                EgParam::Hold => "fileg_hold",
                EgParam::Decay => "fileg_decay",
                EgParam::Sustain => "fileg_sustain",
                EgParam::Release => "fileg_release",
                EgParam::Depth => "fileg_depth",
            },
            Self::Pitcheg(param) => match param {
                EgParam::Delay => "pitcheg_delay",
                EgParam::Start => "pitcheg_start",
                EgParam::Attack => "pitcheg_attack",
                EgParam::Hold => "pitcheg_hold",
                EgParam::Decay => "pitcheg_decay",
                EgParam::Sustain => "pitcheg_sustain",
                EgParam::Release => "pitcheg_release",
                EgParam::Depth => "pitcheg_depth",
            },
            Self::Resonance => "resonance",
            Self::Cutoff2 => "cutoff2",
            Self::Resonance2 => "resonance2",
        }
    }

    /// 目标是不是 `ampeg_*` 那一族；`Some(param)` ⇒ 该参数（力度支只服务这一族）。
    #[must_use]
    pub const fn ampeg(self) -> Option<AmpegParam> {
        match self {
            Self::Ampeg(param) => Some(param),
            Self::Amplitude
            | Self::Tune
            | Self::Volume
            | Self::Pan
            | Self::Cutoff
            | Self::Position
            | Self::Width
            | Self::Fileg(_)
            | Self::Pitcheg(_)
            | Self::Resonance
            | Self::Cutoff2
            | Self::Resonance2 => None,
        }
    }

    /// ⭐⭐ `delta` 的**单位类别**（任务单 `#117`）—— **单位政策的唯一来源**。
    #[must_use]
    pub const fn mod_unit(self) -> ModUnit {
        match self {
            Self::Ampeg(param) => {
                if param.is_time() {
                    ModUnit::Seconds
                } else {
                    ModUnit::Percent
                }
            }
            Self::Amplitude => ModUnit::Percent,
            Self::Tune => ModUnit::Cents,
            Self::Volume => ModUnit::Decibels,
            Self::Pan => ModUnit::Percent,
            Self::Cutoff => ModUnit::Hertz,
            Self::Position => ModUnit::Percent,
            Self::Width => ModUnit::Percent,
            Self::Fileg(param) | Self::Pitcheg(param) => param.mod_unit(),
            Self::Resonance => ModUnit::Decibels,
            Self::Cutoff2 => ModUnit::Hertz,
            Self::Resonance2 => ModUnit::Decibels,
        }
    }

    /// `delta` 的单位是不是**时间**（秒）；`false` ⇒ 百分比或音分。
    #[must_use]
    pub const fn is_time(self) -> bool {
        matches!(self.mod_unit(), ModUnit::Seconds)
    }

    /// ⭐⭐ `delta` 的**单位名**（规范表行 Unit 列的字面；诊断与判据文案用）。
    #[must_use]
    pub const fn unit(self) -> &'static str {
        match self.mod_unit() {
            ModUnit::Seconds => "seconds",
            ModUnit::Percent => "%",
            ModUnit::Cents => "cents",
            ModUnit::Decibels => "dB",
            ModUnit::Hertz => "Hz",
        }
    }

    /// ⭐⭐ `delta` 的**取值域**（下界，上界），**逐目标不同**。
    #[must_use]
    pub const fn delta_range(self) -> (f32, f32) {
        match self {
            Self::Ampeg(_) => (MIN_MODULATION_DELTA, MAX_MODULATION_DELTA),
            Self::Amplitude => (
                MIN_AMPLITUDE_MODULATION_DELTA,
                MAX_AMPLITUDE_MODULATION_DELTA,
            ),
            Self::Tune => (MIN_TUNE_MODULATION_DELTA, MAX_TUNE_MODULATION_DELTA),
            Self::Volume => (MIN_VOLUME_MODULATION_DELTA, MAX_VOLUME_MODULATION_DELTA),
            Self::Pan => (MIN_MODULATION_DELTA, MAX_MODULATION_DELTA),
            Self::Cutoff => (MIN_CUTOFF_MODULATION_DELTA, MAX_CUTOFF_MODULATION_DELTA),
            Self::Position => (MIN_MODULATION_DELTA, MAX_MODULATION_DELTA),
            Self::Width => (MIN_MODULATION_DELTA, MAX_MODULATION_DELTA),
            Self::Fileg(param) | Self::Pitcheg(param) => param.vel2_range(),
            Self::Resonance => (
                MIN_RESONANCE_MODULATION_DELTA,
                MAX_RESONANCE_MODULATION_DELTA,
            ),
            Self::Cutoff2 => (MIN_CUTOFF_MODULATION_DELTA, MAX_CUTOFF_MODULATION_DELTA),
            Self::Resonance2 => (
                MIN_RESONANCE_MODULATION_DELTA,
                MAX_RESONANCE_MODULATION_DELTA,
            ),
        }
    }
}

/// CC 号上界（**容器界**：既有探针是 `&dyn Fn(u8) -> u8`）。见模块文档裁决 1。
pub const MAX_MODULATION_CC: u16 = u8::MAX as u16;

/// SFZ 扩展 CC：unipolar random，取值 `0..=1`。
pub const CC_UNIPOLAR_RANDOM: u8 = 135;
/// SFZ 扩展 CC：bipolar random，取值 `-1..=1`。
pub const CC_BIPOLAR_RANDOM: u8 = 136;
/// ARIA 扩展 CC：半音数（粗调，一格一个半音）。
pub const CC_SEMITONES_COARSE: u8 = 140;
/// ARIA 扩展 CC：半音数（细调，一格半个半音）。
pub const CC_SEMITONES_FINE: u8 = 141;

/// 把探针读回的原始 `u8` 按 CC 号解释成调制量（纯函数，无分配）。
#[must_use]
pub fn extended_cc_value(cc: u8, raw: u8) -> f32 {
    match cc {
        CC_UNIPOLAR_RANDOM => f32::from(raw) / 127.0,
        CC_BIPOLAR_RANDOM => f32::from(raw) * (2.0 / 127.0) - 1.0,
        CC_SEMITONES_COARSE => f32::from(raw),
        CC_SEMITONES_FINE => f32::from(raw) / 2.0,
        _ => f32::from(raw),
    }
}

/// `_curveccN` 取值的上界（`ampeg_attackccN` 页 Modulation 表 Range = `0 to 255`）。
pub const MAX_MODULATION_CURVE_INDEX: u16 = u8::MAX as u16;

/// `delta` 的下界（各 opcode 页 Modulation 表 Range = `-100 to 100`）。
pub const MIN_MODULATION_DELTA: f32 = -100.0;

/// `delta` 的上界（同上）。
pub const MAX_MODULATION_DELTA: f32 = 100.0;

/// ⭐⭐ `cutoff_*ccN` 的 `delta` 下界／上界（本片）：**±24000 Hz**。
pub const MIN_CUTOFF_MODULATION_DELTA: f32 = -24000.0;

/// `cutoff_*ccN` 的 `delta` 上界（见 [`MIN_CUTOFF_MODULATION_DELTA`]）。
pub const MAX_CUTOFF_MODULATION_DELTA: f32 = 24000.0;

/// ⭐⭐ `resonance_*ccN` 的 `delta` 下界（T-FIX-280）。
pub const MIN_RESONANCE_MODULATION_DELTA: f32 = -40.0;

/// `resonance_*ccN` 的 `delta` 上界（见 [`MIN_RESONANCE_MODULATION_DELTA`]）。
pub const MAX_RESONANCE_MODULATION_DELTA: f32 = 40.0;

/// ⭐⭐ `amplitude_*ccN` 的 `delta` 下界（任务单 `#206`）：**负无穷**（只受
pub const MIN_AMPLITUDE_MODULATION_DELTA: f32 = -f32::MAX;

/// ⭐⭐ `amplitude_*ccN` 的 `delta` 上界（`+f32::MAX`；依据同
pub const MAX_AMPLITUDE_MODULATION_DELTA: f32 = f32::MAX;

/// ⭐⭐ `tune_*ccN` 的 `delta` 下界（**音分**；任务单 `#116`）。
pub const MIN_TUNE_MODULATION_DELTA: f32 = -9600.0;

/// ⭐⭐ `tune_*ccN` 的 `delta` 上界（`+9600` 音分；依据同 [`MIN_TUNE_MODULATION_DELTA`]）。
pub const MAX_TUNE_MODULATION_DELTA: f32 = 9600.0;

/// ⭐⭐ `volume_*ccN` 的 `delta` 下界（**dB**；任务单 `#119`）。
pub const MIN_VOLUME_MODULATION_DELTA: f32 = -144.0;

/// ⭐⭐ `volume_*ccN` 的 `delta` 上界（`+48` dB；依据同
pub const MAX_VOLUME_MODULATION_DELTA: f32 = 48.0;

/// ⭐⭐ `volume` 调制的**唯一换算**（任务单 `#119`）：dB 增量 → 线性增益乘子。
#[must_use]
pub fn volume_ratio_with_baked(mods: &[BakedCcMod], probe: Option<&dyn Fn(u8) -> u8>) -> f32 {
    let Some(probe) = probe else {
        return 1.0;
    };
    let (decibels, _unresolved) = cc_value_with_baked(0.0, ModTarget::Volume, mods, probe);
    (decibels * std::f32::consts::LOG2_10 / 20.0).exp2()
}

/// ⭐⭐ `pan` 调制的**唯一求值**（本片 stage 3）：百分比基准 ＋ CC 增量，**钳到 `-100..=100`**。
#[must_use]
pub fn pan_value_with_baked(
    base: f32,
    mods: &[BakedCcMod],
    probe: Option<&dyn Fn(u8) -> u8>,
) -> f32 {
    let Some(probe) = probe else {
        return base;
    };
    let (pan, _unresolved) = cc_value_with_baked(base, ModTarget::Pan, mods, probe);
    pan.clamp(MIN_MODULATION_DELTA, MAX_MODULATION_DELTA)
}

/// ⭐⭐ `position` 调制的**唯一求值**（声像族建模补全片）：百分比基准 ＋ CC
#[must_use]
pub fn position_value_with_baked(
    base: f32,
    mods: &[BakedCcMod],
    probe: Option<&dyn Fn(u8) -> u8>,
) -> f32 {
    let Some(probe) = probe else {
        return base;
    };
    let (position, _unresolved) = cc_value_with_baked(base, ModTarget::Position, mods, probe);
    position.clamp(MIN_MODULATION_DELTA, MAX_MODULATION_DELTA)
}

/// ⭐⭐ `width` 调制的**唯一求值**（声像族建模补全片）：百分比基准 ＋ CC
#[must_use]
pub fn width_value_with_baked(
    base: f32,
    mods: &[BakedCcMod],
    probe: Option<&dyn Fn(u8) -> u8>,
) -> f32 {
    let Some(probe) = probe else {
        return base;
    };
    let (width, _unresolved) = cc_value_with_baked(base, ModTarget::Width, mods, probe);
    width.clamp(MIN_MODULATION_DELTA, MAX_MODULATION_DELTA)
}

/// ⭐⭐ 一个八度的音分数（**音分 → 音高比** 换算的唯一分母；任务单 `#116`）。
pub const TUNE_CENTS_PER_OCTAVE: f32 = 1200.0;

/// ⭐⭐ **`cutoff` 调制的唯一求值**（本片 stage 5）：基准截止 ＋ `Σ delta × curve(cc)`。
#[must_use]
pub fn cutoff_hz_with_baked(
    base_hz: f32,
    mods: &[BakedCcMod],
    probe: Option<&dyn Fn(u8) -> u8>,
) -> f32 {
    let Some(probe) = probe else {
        return base_hz;
    };
    let (hz, _unresolved) = cc_value_with_baked(base_hz, ModTarget::Cutoff, mods, probe);
    hz.max(0.0)
}

/// ⭐⭐ **第二级 `cutoff2` 调制的唯一求值**（T-FIX-2003217）：与
#[must_use]
pub fn cutoff2_hz_with_baked(
    base_hz: f32,
    mods: &[BakedCcMod],
    probe: Option<&dyn Fn(u8) -> u8>,
) -> f32 {
    let Some(probe) = probe else {
        return base_hz;
    };
    let (hz, _unresolved) = cc_value_with_baked(base_hz, ModTarget::Cutoff2, mods, probe);
    hz.max(0.0)
}

/// ⭐⭐ `tune` 调制的**唯一换算**（任务单 `#116`）：音分增量 → 音高比乘子。
#[must_use]
pub fn tune_ratio_with_baked(mods: &[BakedCcMod], probe: Option<&dyn Fn(u8) -> u8>) -> f32 {
    let Some(probe) = probe else {
        return 1.0;
    };
    let (cents, _unresolved) = cc_value_with_baked(0.0, ModTarget::Tune, mods, probe);
    (cents / TUNE_CENTS_PER_OCTAVE).exp2()
}

/// ⭐⭐ 轨级调律偏移（B8，第四份报告）的**同一份换算**：恒定音分 → 音高比乘子。
#[must_use]
pub fn tune_ratio_from_cents(cents: f32) -> f32 {
    (cents / TUNE_CENTS_PER_OCTAVE).exp2()
}

/// 摊平表里**烘进**一条曲线的点数上限（[`BakedCurve`]）。
pub const MAX_BAKED_CURVE_POINTS: usize = 32;

/// **每区域**的调制项数上限（摊平表的定长容器）。
pub const AMPEG_MOD_CAP: usize = 21;

/// 一个调制项的**形态**（名字后缀）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModulationForm {
    /// `ccN`（SFZ1 旧形）或 `_onccN`（SFZ2）——载**调制量 `delta`**。
    Delta,
    /// `_curveccN`（ARIA）——载**曲线下标**。
    Curve,
    /// ⭐ `ampeg_vel2<param>`（任务单 `#106`）——载**力度调制量**（`-100..=100`，
    Vel2,
}

/// 识别 `ampeg_<param><suffix>` ／ ⭐ `ampeg_vel2<param>` ／ ⭐ **`amplitude<suffix>`**
#[must_use]
pub fn parse_modulation_name(name: &str) -> Option<(ModTarget, ModulationForm, &str)> {
    if let Some(tail) = name.strip_prefix("pan") {
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Pan, form, digits));
    }
    if let Some(tail) = name.strip_prefix("position") {
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Position, form, digits));
    }
    if let Some(tail) = name.strip_prefix("width") {
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Width, form, digits));
    }
    if let Some(tail) = name.strip_prefix("cutoff2") {
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Cutoff2, form, digits));
    }
    if let Some(tail) = name.strip_prefix("resonance2") {
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Resonance2, form, digits));
    }
    if let Some(tail) = name.strip_prefix("cutoff") {
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Cutoff, form, digits));
    }
    if let Some(tail) = name.strip_prefix("resonance") {
        if tail.starts_with(|ch: char| ch.is_ascii_digit()) {
            return None;
        }
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Resonance, form, digits));
    }
    if let Some(tail) = name.strip_prefix("amplitude") {
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Amplitude, form, digits));
    }
    if let Some(tail) = name.strip_prefix("fileg") {
        let tail = tail.strip_prefix('_')?;
        let (param, tail) = EgParam::ALL
            .into_iter()
            .find_map(|param| tail.strip_prefix(param.name()).map(|rest| (param, rest)))?;
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Fileg(param), form, digits));
    }
    if let Some(tail) = name.strip_prefix("pitcheg") {
        let tail = tail.strip_prefix('_')?;
        let (param, tail) = EgParam::ALL
            .into_iter()
            .find_map(|param| tail.strip_prefix(param.name()).map(|rest| (param, rest)))?;
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Pitcheg(param), form, digits));
    }
    if let Some(tail) = name.strip_prefix("pitch") {
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Tune, form, digits));
    }
    if let Some(tail) = name.strip_prefix("tune") {
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Tune, form, digits));
    }
    if let Some(tail) = name.strip_prefix("gain") {
        let digits = tail.strip_prefix("_cc")?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Volume, ModulationForm::Delta, digits));
    }
    if let Some(tail) = name.strip_prefix("volume") {
        let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
            (ModulationForm::Curve, digits)
        } else if let Some(digits) = tail.strip_prefix("_oncc") {
            (ModulationForm::Delta, digits)
        } else if let Some(digits) = tail.strip_prefix("_cc") {
            (ModulationForm::Delta, digits)
        } else {
            (ModulationForm::Delta, tail.strip_prefix("cc")?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((ModTarget::Volume, form, digits));
    }
    let rest = name.strip_prefix("ampeg_")?;
    if let Some(param_name) = rest.strip_prefix("vel2") {
        let param = AmpegParam::ALL
            .into_iter()
            .find(|param| param.name() == param_name)?;
        return Some((ModTarget::Ampeg(param), ModulationForm::Vel2, ""));
    }
    let (param, tail) = AmpegParam::ALL
        .into_iter()
        .find_map(|param| rest.strip_prefix(param.name()).map(|tail| (param, tail)))?;
    let (form, digits) = if let Some(digits) = tail.strip_prefix("_curvecc") {
        (ModulationForm::Curve, digits)
    } else if let Some(digits) = tail.strip_prefix("_oncc") {
        (ModulationForm::Delta, digits)
    } else {
        (ModulationForm::Delta, tail.strip_prefix("cc")?)
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((ModTarget::Ampeg(param), form, digits))
}

/// 一条**解析层**的 CC 调制项（[`crate::instrument::Region::cc_modulations`] 的元素）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CcMod {
    /// 被调制的**目标**（五个 `ampeg_*` 之一，或 `#115` 的 `amplitude`）。
    pub target: ModTarget,
    /// MIDI CC 号（`0..=255`；标准 `0..=127`，扩展 `128..=155`）。
    pub cc: u8,
    /// 调制量 `delta`（与目标同单位；规范 Range `-100..=100`）。
    pub delta: f32,
    /// `_curveccN` 的曲线下标（缺省 `0` = 线性 `0 → 1`）。
    pub curve: u8,
}

/// ⚠ **沿革别名**（台账第 278 条）：`#104` 的登记名 `AmpegCcMod`；`#115` 推广后
pub type AmpegCcMod = CcMod;

/// 一条**烘好曲线**的 CC 调制项（摊平表 [`crate::modulation`] 的 `Copy` 形状）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BakedCcMod {
    /// 被调制的**目标**。
    pub target: ModTarget,
    /// MIDI CC 号。
    pub cc: u8,
    /// 调制量。
    pub delta: f32,
    /// 已烘焙的曲线。
    pub curve: BakedCurve,
}

/// ⚠ **沿革别名**（台账第 278 条）：`#104` 的登记名 `BakedAmpegCcMod`；正名是
pub type BakedAmpegCcMod = BakedCcMod;

impl BakedCcMod {
    /// 定长容器的**空槽**填充值。
    pub const EMPTY: Self = Self {
        target: ModTarget::Ampeg(AmpegParam::Attack),
        cc: 0,
        delta: 0.0,
        curve: BakedCurve::UNRESOLVED,
    };
}

/// 占位点（`BakedCurve::UNRESOLVED` 用；值恒被 `len == 0` 挡掉）。
const NO_POINT: CurvePoint = CurvePoint { at: 0, value: 0.0 };

/// **定长、`Copy` 的曲线**：下标 ＋ 至多 [`MAX_BAKED_CURVE_POINTS`] 个显式点。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BakedCurve {
    /// 曲线下标（原样保留，便于诊断）。
    index: u8,
    /// 有效点数（`0` ＝ 不可烘焙）。
    len: u8,
    /// 点表（`..len` 有效；首点 `at == 0`、末点 `at == 127` 由 [`Curve`] 契约保证）。
    points: [CurvePoint; MAX_BAKED_CURVE_POINTS],
}

impl BakedCurve {
    /// **不可烘焙**的哨兵（`len == 0`）。
    pub const UNRESOLVED: Self = Self {
        index: 0,
        len: 0,
        points: [NO_POINT; MAX_BAKED_CURVE_POINTS],
    };

    /// 把一条**已解析**的曲线烘成定长形状；点数超过 [`MAX_BAKED_CURVE_POINTS`]
    #[must_use]
    pub fn bake(curve: &Curve) -> Self {
        let points = curve.points();
        if points.len() > MAX_BAKED_CURVE_POINTS {
            return Self::UNRESOLVED;
        }
        if points.is_empty() {
            return Self::UNRESOLVED;
        }
        let count = points.len() as u8;
        let mut baked = Self {
            index: curve.index(),
            len: count,
            points: [NO_POINT; MAX_BAKED_CURVE_POINTS],
        };
        baked.points[..points.len()].copy_from_slice(points);
        baked
    }

    /// 曲线下标（原样）。
    #[must_use]
    pub const fn index(&self) -> u8 {
        self.index
    }

    /// 是否烘焙成功（`len > 0`）。
    #[must_use]
    pub const fn is_resolved(&self) -> bool {
        self.len > 0
    }

    /// 求 `x`（＝ CC 值，`0..=127`）处的曲线值。
    #[must_use]
    pub fn value_at(&self, x: f32) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        curve_value_at(&self.points[..usize::from(self.len)], x)
    }
}

/// ARIA 变量可以调制的目标（本单只接线三个；其余目标仍走
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VarTarget {
    /// 截止频率偏移，单位**音分**（`varNN_cutoff=4800` ⇒ 打开约 4 个八度）。
    Cutoff,
    /// 音高偏移，单位**音分**。
    Pitch,
    /// 音量偏移，单位 **dB**。
    Volume,
}

impl VarTarget {
    /// 名字（`cutoff` / `pitch` / `volume`）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Cutoff => "cutoff",
            Self::Pitch => "pitch",
            Self::Volume => "volume",
        }
    }

    /// 从 opcode 后缀解析（`tune` 是 `pitch` 的 ARIA 别名）。
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "cutoff" => Some(Self::Cutoff),
            "pitch" | "tune" => Some(Self::Pitch),
            "volume" => Some(Self::Volume),
            _ => None,
        }
    }
}

/// 变量的合成方式（`varNN_mod`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum VarMode {
    /// 各来源的归一化值**相加**（规范默认；音量/截止等调制目标的默认行为）。
    #[default]
    Add,
    /// 各来源的归一化值**相乘**（规范 `mult`，1 为满量程）。
    Mult,
}

impl VarMode {
    /// 从 opcode 取值解析。
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "add" => Some(Self::Add),
            "mult" => Some(Self::Mult),
            _ => None,
        }
    }
}

/// 一条变量的 CC 来源（解析层形状；`curve` 是下标）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VariableSource {
    /// 控制器号。
    pub cc: u8,
    /// 归一化权重（规范域 `0..=1`）。
    pub weight: f32,
    /// 曲线下标（`0..=255`；缺省 0 ＝ 线性）。
    pub curve: u8,
}

/// 一条解析层的 ARIA 变量定义（`varNN_*`）。
#[derive(Clone, Debug, PartialEq)]
pub struct VariableMod {
    /// 变量号（`var01_*` ⇒ 1）。
    pub number: u8,
    /// 被调制目标。
    pub target: VarTarget,
    /// 合成方式。
    pub mode: VarMode,
    /// 目标量（单位随目标：cutoff/pitch ＝ 音分，volume ＝ dB）。
    pub amount: f32,
    /// 来源列表（按 CC 号升序）。
    pub sources: Vec<VariableSource>,
}

/// 摊平层的一条变量来源（曲线已烘焙成定长形状）。
#[derive(Clone, Debug, PartialEq)]
pub struct BakedVariableSource {
    /// 控制器号。
    pub cc: u8,
    /// 归一化权重。
    pub weight: f32,
    /// 已烘焙曲线。
    pub curve: BakedCurve,
}

/// 摊平层的一条变量定义；由 [`bake_variable_mods`] 产生。
#[derive(Clone, Debug, PartialEq)]
pub struct BakedVariableMod {
    /// 变量号。
    pub number: u8,
    /// 被调制目标。
    pub target: VarTarget,
    /// 合成方式。
    pub mode: VarMode,
    /// 目标量（单位随目标）。
    pub amount: f32,
    /// 来源列表。
    pub sources: Vec<BakedVariableSource>,
}

impl BakedVariableMod {
    /// 在给定 CC 探针下的变量值；第二个返回值是**曲线不可解析**的来源数。
    #[must_use]
    pub fn value_with(&self, probe: &dyn Fn(u8) -> u8) -> (f32, usize) {
        if self.sources.is_empty() {
            return (0.0, 0);
        }
        let mut acc = match self.mode {
            VarMode::Add => 0.0f32,
            VarMode::Mult => 1.0f32,
        };
        let mut resolved = 0usize;
        let mut unresolved = 0usize;
        for source in &self.sources {
            if !source.curve.is_resolved() {
                unresolved += 1;
                continue;
            }
            let normalized = source.weight * source.curve.value_at(f32::from(probe(source.cc)));
            match self.mode {
                VarMode::Add => acc += normalized,
                VarMode::Mult => acc *= normalized,
            }
            resolved += 1;
        }
        if resolved == 0 {
            return (0.0, unresolved);
        }
        (acc * self.amount, unresolved)
    }
}

/// 把解析层的变量表烘成摊平层（曲线经 `resolve` 查 `<curve>` 段）。
#[must_use]
pub fn bake_variable_mods(
    mods: &[VariableMod],
    mut resolve: impl FnMut(u8) -> Option<Curve>,
) -> Vec<BakedVariableMod> {
    mods.iter()
        .map(|item| BakedVariableMod {
            number: item.number,
            target: item.target,
            mode: item.mode,
            amount: item.amount,
            sources: item
                .sources
                .iter()
                .map(|source| BakedVariableSource {
                    cc: source.cc,
                    weight: source.weight,
                    curve: resolve(source.curve)
                        .map_or(BakedCurve::UNRESOLVED, |curve| BakedCurve::bake(&curve)),
                })
                .collect(),
        })
        .collect()
}

/// 给定目标与探针，汇总变量产生的偏移量（单位随目标）。
#[must_use]
pub fn variable_offset_with(
    target: VarTarget,
    mods: &[BakedVariableMod],
    probe: &dyn Fn(u8) -> u8,
) -> f32 {
    let mut total = 0.0f32;
    for item in mods.iter().filter(|item| item.target == target) {
        total += item.value_with(probe).0;
    }
    total
}

/// 变量目标为 `cutoff` / `pitch` 时的线性乘子：`2^(音分/1200)`。
#[must_use]
pub fn variable_cents_ratio(cents: f32) -> f32 {
    (cents / 1200.0).exp2()
}

/// 变量目标为 `volume` 时的线性乘子：`2^(dB × log2(10)/20)`（与既有 dB 换算同一份）。
#[must_use]
pub fn variable_db_ratio(db: f32) -> f32 {
    (f64::from(db) * std::f64::consts::LOG2_10 / 20.0).exp2() as f32
}

/// ⭐ **调制求值的唯一实现**（任务单 `#115` 起按 [`ModTarget`] 过滤）：
#[must_use]
pub fn cc_value_with_baked(
    base: f32,
    target: ModTarget,
    mods: &[BakedCcMod],
    probe: &dyn Fn(u8) -> u8,
) -> (f32, usize) {
    cc_value_with_baked_and_vel2(base, target, mods, None, 0, Some(probe))
}

/// ⚠ **沿革薄包装**（台账第 278 条）：`#104` 的 `ampeg_value_with_baked(base, param, …)`
#[must_use]
pub fn ampeg_value_with_baked(
    base: f32,
    param: AmpegParam,
    mods: &[BakedCcMod],
    probe: &dyn Fn(u8) -> u8,
) -> (f32, usize) {
    cc_value_with_baked(base, ModTarget::Ampeg(param), mods, probe)
}

/// ⭐ **力度调制的唯一换算**：规范的 `velocity / 127`（`velocity` ∈ `0..=127`）。
#[must_use]
pub fn velocity_scale(velocity: u8) -> f32 {
    f32::from(velocity) / 127.0
}

/// ⭐ **两支输入的合一求值**（任务单 `#106`）：
#[must_use]
pub fn cc_value_with_baked_and_vel2(
    base: f32,
    target: ModTarget,
    mods: &[BakedCcMod],
    vel2: Option<f32>,
    velocity: u8,
    probe: Option<&dyn Fn(u8) -> u8>,
) -> (f32, usize) {
    let mut value = base;
    let mut unresolved = 0usize;
    if let Some(probe) = probe {
        for item in mods {
            if item.target != target {
                continue;
            }
            if !item.curve.is_resolved() {
                unresolved += 1;
                continue;
            }
            value += item.delta
                * item
                    .curve
                    .value_at(extended_cc_value(item.cc, probe(item.cc)));
        }
    }
    if let Some(delta) = vel2 {
        value += delta * velocity_scale(velocity);
    }
    (value, unresolved)
}

/// ⚠ **沿革薄包装**（台账第 278 条）：`#106` 的
#[must_use]
pub fn ampeg_value_with_baked_and_vel2(
    base: f32,
    param: AmpegParam,
    mods: &[BakedCcMod],
    vel2: Option<f32>,
    velocity: u8,
    probe: Option<&dyn Fn(u8) -> u8>,
) -> (f32, usize) {
    cc_value_with_baked_and_vel2(base, ModTarget::Ampeg(param), mods, vel2, velocity, probe)
}

/// 把解析层的调制项烘成摊平层的定长形状（目标**原样**带过，任务单 `#115`）。
#[must_use]
pub fn bake_cc_mods(
    mods: &[CcMod],
    mut resolve: impl FnMut(u8) -> Option<Curve>,
) -> Vec<BakedCcMod> {
    mods.iter()
        .map(|item| BakedCcMod {
            target: item.target,
            cc: item.cc,
            delta: item.delta,
            curve: resolve(item.curve)
                .map_or(BakedCurve::UNRESOLVED, |curve| BakedCurve::bake(&curve)),
        })
        .collect()
}

/// ⚠ **沿革薄包装**（台账第 278 条）：`#104` 的 `bake_ampeg_mods` ＝ [`bake_cc_mods`]。
#[must_use]
pub fn bake_ampeg_mods(
    mods: &[CcMod],
    resolve: impl FnMut(u8) -> Option<Curve>,
) -> Vec<BakedCcMod> {
    bake_cc_mods(mods, resolve)
}
