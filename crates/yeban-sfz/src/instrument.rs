//! 可播放的 SFZ 乐器模型：`<region>` 归约与确定性 region 选择。

macro_rules! some_or_return {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => return,
        }
    };
    ($opt:expr, $ret:expr) => {
        match $opt {
            Some(v) => v,
            None => return $ret,
        }
    };
}

macro_rules! some_or_continue {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => continue,
        }
    };
}

macro_rules! ok_or_continue {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => continue,
        }
    };
}

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::path::{Component, Path, PathBuf};

use crate::crossfade::{Crossfade, XfAxis, XfCurve, XfDirection, XfRange};
use crate::curve::{Curve, CurvePoint};
use crate::effect::{Effect, EffectBus};
use crate::eg::{EgDef, EgParam, EgParams};
use crate::error::SfzError;
use crate::label::{Labels, cc_label_index};
use crate::lfo::{GenericLfo, LfoCcMod, LfoWave, V1Lfo};
use crate::midi::MidiSection;
use crate::modulation::{
    AMPEG_MOD_CAP, AmpegParam, CcMod, MAX_CUTOFF_MODULATION_DELTA, MAX_MODULATION_CC,
    MAX_MODULATION_CURVE_INDEX, MAX_RESONANCE_MODULATION_DELTA, MAX_TUNE_MODULATION_DELTA,
    MAX_VOLUME_MODULATION_DELTA, MIN_CUTOFF_MODULATION_DELTA, MIN_RESONANCE_MODULATION_DELTA,
    MIN_TUNE_MODULATION_DELTA, MIN_VOLUME_MODULATION_DELTA, ModTarget, ModUnit, ModulationForm,
    VarMode, VarTarget, VariableMod, VariableSource, parse_modulation_name,
};
use crate::parser::Warning;
use crate::parser::{OpcodeMap, OpcodeValue, parse_int};
use crate::velocity::{
    AMP_VELTRACK_DEFAULT, AMP_VELTRACK_MAX, AMP_VELTRACK_MIN, MAX_VELCURVE_AMPLITUDE,
    MAX_VELCURVE_INDEX, MIN_VELCURVE_AMPLITUDE, MIN_VELCURVE_INDEX, VelocityCurve, veltrack_gain,
};

/// 循环模式。取值与默认语义见 <https://sfzformat.com/opcodes/loop_mode/>。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopMode {
    /// `no_loop`：从头播到尾，或到 note-off。
    NoLoop,
    /// `one_shot`：完整播放，忽略 note-off（鼓组常用）。
    OneShot,
    /// `loop_continuous`：到 loop 点后持续循环，包括 release 阶段。
    LoopContinuous,
    /// `loop_sustain`：按住（或踩住延音踏板）时循环，release 阶段不循环。
    LoopSustain,
}

impl LoopMode {
    /// 白名单（`opcode=value` 的大小写不敏感匹配集合）。
    pub const OPTIONS: &'static [(&'static str, LoopMode)] = &[
        ("no_loop", LoopMode::NoLoop),
        ("one_shot", LoopMode::OneShot),
        ("loop_continuous", LoopMode::LoopContinuous),
        ("loop_sustain", LoopMode::LoopSustain),
    ];

    /// 用于错误信息的允许值列表。
    pub const ALLOWED: &'static str = "no_loop, one_shot, loop_continuous, loop_sustain";
}

/// 采样播放区间的终点（`end` opcode，取值**含**端点，单位采样点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleEnd {
    /// 未指定 `end`：播放到采样末尾（终点只能由解码器给出）。
    Unspecified,
    /// `end=-1`：不产生采样输出，但仍参与触发与 `group` / `off_by` 互斥。
    Silent,
    /// 显式终点（采样点，**含**该点）。
    Inclusive(u32),
}

/// 采样播放方向（`direction` opcode，SFZ v2，默认 `forward`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayDirection {
    /// `forward`（默认）：从起点向终点播放。
    Forward,
    /// `reverse`：从终点向起点播放。
    Reverse,
}

impl PlayDirection {
    /// 白名单（`opcode=value` 的大小写不敏感匹配集合）。
    pub const OPTIONS: &'static [(&'static str, PlayDirection)] = &[
        ("forward", PlayDirection::Forward),
        ("reverse", PlayDirection::Reverse),
    ];

    /// 用于错误信息的允许值列表。
    pub const ALLOWED: &'static str = "forward, reverse";
}

/// 滤波器类型（`fil_type` opcode，SFZ v1/v2/ARIA，默认 `lpf_2p`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterType {
    /// `lpf_1p`：一阶低通（单极点 RC 形）。
    Lowpass1p,
    /// `hpf_1p`：一阶高通（单极点 RC 形）。
    Highpass1p,
    /// `lpf_2p`：二阶低通（RBJ 双二阶；规范缺省）。
    Lowpass2p,
    /// `hpf_2p`：二阶高通（RBJ 双二阶）。
    Highpass2p,
    /// `bpf_2p`：二阶带通（RBJ，恒 0 dB 峰值增益形）。
    Bandpass2p,
    /// `brf_2p`：二阶带阻 / 陷波（RBJ）。
    Bandreject2p,
    /// `lpf_4p`：四阶低通（两节 RBJ 级联）。
    Lowpass4p,
    /// `hpf_4p`：四阶高通（两节 RBJ 级联）。
    Highpass4p,
    /// `lpf_6p`：六阶低通（三节 RBJ 级联）。
    Lowpass6p,
    /// `hpf_6p`：六阶高通（三节 RBJ 级联）。
    Highpass6p,
    /// ⭐ `apf_1p`：一阶全通（SFZ v2 选项；幅度恒 0 dB、只改相位）。
    Allpass1p,
    /// `bpf_1p`：一阶带通（SFZ v2）。**已实现**。
    Bpf1p,
    /// `brf_1p`：一阶带阻（SFZ v2）。**已实现**。
    Brf1p,
    /// `lpf_2p_sv`：二阶低通，状态变量拓扑（SFZ v2）。**已实现**。
    Lpf2pSv,
    /// `hpf_2p_sv`：二阶高通，状态变量拓扑（SFZ v2）。**已实现**。
    Hpf2pSv,
    /// `bpf_2p_sv`：二阶带通，状态变量拓扑（SFZ v2）。**已实现**。
    Bpf2pSv,
    /// `brf_2p_sv`：二阶带阻，状态变量拓扑（SFZ v2）。**已实现**。
    Brf2pSv,
    /// ⭐ `pkf_2p`：二阶峰值 EQ（SFZ v2）。峰值增益 ＝ `resonance`（dB）。
    Peak2p,
    /// `comb`：梳状滤波（SFZ v2，延迟 ＝ 1/cutoff）。**已实现**。
    Comb,
    /// `pink`：粉噪整形（SFZ v2）。**已实现**。
    Pink,
    /// ⭐ `lsh`：低架 EQ（ARIA）。架子增益 ＝ `fil_gain`（dB）。
    LowShelf,
    /// ⭐ `hsh`：高架 EQ（ARIA）。架子增益 ＝ `fil_gain`（dB）。
    HighShelf,
    /// ⭐ `peq`：参数均衡（ARIA）。峰值增益 ＝ `fil_gain`（dB），
    Peaking,
}

impl FilterType {
    /// 白名单（`opcode=value` 的大小写不敏感匹配集合；**与规范 23 个值逐个
    pub const OPTIONS: &'static [(&'static str, FilterType)] = &[
        ("lpf_1p", FilterType::Lowpass1p),
        ("hpf_1p", FilterType::Highpass1p),
        ("lpf_2p", FilterType::Lowpass2p),
        ("hpf_2p", FilterType::Highpass2p),
        ("bpf_2p", FilterType::Bandpass2p),
        ("brf_2p", FilterType::Bandreject2p),
        ("bpf_1p", FilterType::Bpf1p),
        ("brf_1p", FilterType::Brf1p),
        ("apf_1p", FilterType::Allpass1p),
        ("lpf_2p_sv", FilterType::Lpf2pSv),
        ("hpf_2p_sv", FilterType::Hpf2pSv),
        ("bpf_2p_sv", FilterType::Bpf2pSv),
        ("brf_2p_sv", FilterType::Brf2pSv),
        ("pkf_2p", FilterType::Peak2p),
        ("lpf_4p", FilterType::Lowpass4p),
        ("hpf_4p", FilterType::Highpass4p),
        ("lpf_6p", FilterType::Lowpass6p),
        ("hpf_6p", FilterType::Highpass6p),
        ("comb", FilterType::Comb),
        ("pink", FilterType::Pink),
        ("lsh", FilterType::LowShelf),
        ("hsh", FilterType::HighShelf),
        ("peq", FilterType::Peaking),
    ];

    /// 用于错误信息的允许值列表（**全部 23 个规范值**：只有规范外的未知
    pub const ALLOWED: &'static str = "lpf_1p, hpf_1p, lpf_2p, hpf_2p, bpf_2p, brf_2p, bpf_1p, \
         brf_1p, apf_1p, lpf_2p_sv, hpf_2p_sv, bpf_2p_sv, brf_2p_sv, pkf_2p, lpf_4p, hpf_4p, \
         lpf_6p, hpf_6p, comb, pink, lsh, hsh, peq";

    /// 规范名（`fil_type=` 的字符串；与 [`Self::OPTIONS`] 一一对应）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            FilterType::Lowpass1p => "lpf_1p",
            FilterType::Highpass1p => "hpf_1p",
            FilterType::Lowpass2p => "lpf_2p",
            FilterType::Highpass2p => "hpf_2p",
            FilterType::Bandpass2p => "bpf_2p",
            FilterType::Bandreject2p => "brf_2p",
            FilterType::Bpf1p => "bpf_1p",
            FilterType::Brf1p => "brf_1p",
            FilterType::Allpass1p => "apf_1p",
            FilterType::Lpf2pSv => "lpf_2p_sv",
            FilterType::Hpf2pSv => "hpf_2p_sv",
            FilterType::Bpf2pSv => "bpf_2p_sv",
            FilterType::Brf2pSv => "brf_2p_sv",
            FilterType::Peak2p => "pkf_2p",
            FilterType::Lowpass4p => "lpf_4p",
            FilterType::Highpass4p => "hpf_4p",
            FilterType::Lowpass6p => "lpf_6p",
            FilterType::Highpass6p => "hpf_6p",
            FilterType::Comb => "comb",
            FilterType::Pink => "pink",
            FilterType::LowShelf => "lsh",
            FilterType::HighShelf => "hsh",
            FilterType::Peaking => "peq",
        }
    }

    /// ⭐ 该类型是否消费 `fil_gain` / `fil2_gain`（SFZ ARIA 扩展：仅
    /// `lsh` / `hsh` / `peq` 使用滤波增益，其余类型按规范忽略）。
    #[must_use]
    pub const fn uses_filter_gain(self) -> bool {
        matches!(self, Self::LowShelf | Self::HighShelf | Self::Peaking)
    }

    /// ⭐ 本仓是否有该类型的 DSP 实现。
    #[must_use]
    pub const fn is_implemented(self) -> bool {
        matches!(
            self,
            FilterType::Lowpass1p
                | FilterType::Highpass1p
                | FilterType::Lowpass2p
                | FilterType::Highpass2p
                | FilterType::Bandpass2p
                | FilterType::Bandreject2p
                | FilterType::Allpass1p
                | FilterType::Peak2p
                | FilterType::Lowpass4p
                | FilterType::Highpass4p
                | FilterType::Lowpass6p
                | FilterType::Highpass6p
                | FilterType::LowShelf
                | FilterType::HighShelf
                | FilterType::Peaking
                | FilterType::Bpf1p
                | FilterType::Brf1p
                | FilterType::Lpf2pSv
                | FilterType::Hpf2pSv
                | FilterType::Bpf2pSv
                | FilterType::Brf2pSv
                | FilterType::Comb
                | FilterType::Pink
        )
    }
}

/// ⭐ **ARIA EQ 的滤波器类型**（`eqN_type`，<https://sfzformat.com/opcodes/eqN_type/>）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqBandType {
    /// `peak`：RBJ 参数峰值（缺省）。
    Peak,
    /// `lshelf`：RBJ 低频架。
    LowShelf,
    /// `hshelf`：RBJ 高频架。
    HighShelf,
}

impl EqBandType {
    /// 规范白名单（大小写不敏感）。
    pub const OPTIONS: &'static [(&'static str, EqBandType)] = &[
        ("peak", EqBandType::Peak),
        ("lshelf", EqBandType::LowShelf),
        ("hshelf", EqBandType::HighShelf),
    ];

    /// 错误信息里的允许值列表。
    pub const ALLOWED: &'static str = "peak, lshelf, hshelf";
}

/// ⭐ **ARIA EQ 的频率调制单位**（`eqN_mode`，
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqFreqMode {
    /// `hz`（缺省）：增量是赫兹。
    Hz,
    /// `cents`：增量是音分（1200 音分 = 一倍频）。
    Cents,
}

impl EqFreqMode {
    /// 规范白名单（大小写不敏感）。
    pub const OPTIONS: &'static [(&'static str, EqFreqMode)] =
        &[("hz", EqFreqMode::Hz), ("cents", EqFreqMode::Cents)];

    /// 错误信息里的允许值列表。
    pub const ALLOWED: &'static str = "hz, cents";
}

/// ⭐ **ARIA EQ 的一个参数**（`eqN_gain_onccN` 一族）：CC 号与 CC=127 时的增量。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqCcDelta {
    /// MIDI CC 号（`0..=127`）。
    pub cc: u8,
    /// CC=127 时的增量（Hz / 八度 / dB，随所属参数而定）。
    pub amount: f32,
}

/// ⭐ **ARIA EQ 的单段静态参数与调制量**（`eq1_*` / `eq2_*` / `eq3_*`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqBand {
    /// 滤波器类型（`eqN_type`，缺省 `peak`）。
    pub kind: EqBandType,
    /// 频率调制单位（`eqN_mode`，缺省 `hz`）。
    pub mode: EqFreqMode,
    /// 静态中心频率（Hz）。
    pub freq_hz: f32,
    /// 静态带宽（八度，RBJ 的 bandwidth 参数）。
    pub bw_octaves: f32,
    /// 静态增益（dB）。
    pub gain_db: f32,
    /// `eqN_freq_onccN`（`eqN_freqccN` 别名）的增量。
    pub freq_oncc: Option<EqCcDelta>,
    /// `eqN_bw_onccN`（`eqN_bwccN` 别名）的增量。
    pub bw_oncc: Option<EqCcDelta>,
    /// `eqN_gain_onccN`（`eqN_gainccN` 别名）的增量。
    pub gain_oncc: Option<EqCcDelta>,
    /// `eqN_vel2freq`（力度从 0 到 127 的总频率增量，Hz）。
    pub freq_vel2: f32,
    /// `eqN_vel2gain`（力度从 0 到 127 的总增益增量，dB）。
    pub gain_vel2: f32,
}

/// 三段 EQ 的规范缺省：`eq1_freq=50`、`eq2_freq=500`、`eq3_freq=5000`，
pub const EQ_BAND_DEFAULTS: [EqBand; 3] = [
    EqBand {
        kind: EqBandType::Peak,
        mode: EqFreqMode::Hz,
        freq_hz: 50.0,
        bw_octaves: 1.0,
        gain_db: 0.0,
        freq_oncc: None,
        bw_oncc: None,
        gain_oncc: None,
        freq_vel2: 0.0,
        gain_vel2: 0.0,
    },
    EqBand {
        kind: EqBandType::Peak,
        mode: EqFreqMode::Hz,
        freq_hz: 500.0,
        bw_octaves: 1.0,
        gain_db: 0.0,
        freq_oncc: None,
        bw_oncc: None,
        gain_oncc: None,
        freq_vel2: 0.0,
        gain_vel2: 0.0,
    },
    EqBand {
        kind: EqBandType::Peak,
        mode: EqFreqMode::Hz,
        freq_hz: 5000.0,
        bw_octaves: 1.0,
        gain_db: 0.0,
        freq_oncc: None,
        bw_oncc: None,
        gain_oncc: None,
        freq_vel2: 0.0,
        gain_vel2: 0.0,
    },
];

/// ⭐ 一段 EQ 在给定 (velocity, CC) 下的生效读数（引擎配置三段 EQ 的最小面）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqBandReading {
    /// 滤波器类型（`peak` / `lshelf` / `hshelf`）。
    pub kind: EqBandType,
    /// 生效中心频率（Hz，已按 `0..=30000` 钳制）。
    pub freq_hz: f32,
    /// 生效带宽（八度，已按 `0.001..=4` 钳制）。
    pub bw_octaves: f32,
    /// 生效增益（dB，已按 `-96..=24` 钳制）。
    pub gain_db: f32,
    /// 该段是否需要进 DSP（`gain_db == 0` 且没有增益调制 ⇒ 恒等 ⇒ 可跳过）。
    pub active: bool,
}

impl EqBand {
    /// 求一段 EQ 在给定力度与 CC 探针下的生效读数。
    #[must_use]
    pub fn reading(&self, velocity: u8, cc: Option<&dyn Fn(u8) -> u8>) -> EqBandReading {
        let vel = f32::from(velocity) / 127.0;
        let cc_scale = |delta: Option<EqCcDelta>| match (delta, cc) {
            (Some(delta), Some(probe)) => delta.amount * f32::from(probe(delta.cc)) / 127.0,
            _ => 0.0,
        };
        let freq_offset = self.freq_vel2 * vel + cc_scale(self.freq_oncc);
        let freq_hz = match self.mode {
            EqFreqMode::Hz => self.freq_hz + freq_offset,
            EqFreqMode::Cents => self.freq_hz * (freq_offset / 1200.0).exp2(),
        }
        .clamp(0.0, 30_000.0);
        let bw_octaves = (self.bw_octaves + cc_scale(self.bw_oncc)).clamp(0.001, 4.0);
        let gain_db =
            (self.gain_db + self.gain_vel2 * vel + cc_scale(self.gain_oncc)).clamp(-96.0, 24.0);
        EqBandReading {
            kind: self.kind,
            freq_hz,
            bw_octaves,
            gain_db,
            active: gain_db != 0.0 || self.gain_oncc.is_some() || self.gain_vel2 != 0.0,
        }
    }
}

/// region 收到的 MIDI 事件：`trigger` 门控的**事件口径**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerEvent {
    /// 一个 note-on。
    NoteOn,
    /// 一个 note-off。
    NoteOff {
        /// 延音踏板此刻是否踩下。
        pedal_down: bool,
    },
    /// ⭐ **CC 事件跨过 `on_loccN` / `on_hiccN` 触发门**（T-FIX-2006224）。
    ControlChange {
        /// 控制器号（`0..=127`）。
        controller: u8,
        /// 变化前的 7 位值。
        old: u8,
        /// 变化后的 7 位值。
        new: u8,
    },
    /// ⭐ **延音踏板松开**（CC64 从 >= 64 落到 < 64；本片）。
    PedalUp,
}

/// `trigger` opcode：region 由哪一类 MIDI 事件触发。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// `attack`（缺省）：note-on 触发。
    Attack,
    /// `release`：note-off 触发；踏板踩下时推迟到踏板松开。
    Release,
    /// `release_key`（SFZ v2）：note-off 触发，忽略延音踏板。
    ReleaseKey,
    /// `first`：note-on 触发，且触发时没有其它音符按着。
    First,
    /// `legato`：note-on 触发，且触发时有其它音符按着。
    Legato,
}

impl Trigger {
    /// 白名单（`opcode=value` 的大小写不敏感匹配集合）。
    pub const OPTIONS: &'static [(&'static str, Trigger)] = &[
        ("attack", Trigger::Attack),
        ("release", Trigger::Release),
        ("release_key", Trigger::ReleaseKey),
        ("first", Trigger::First),
        ("legato", Trigger::Legato),
    ];

    /// 用于错误信息的允许值列表。
    pub const ALLOWED: &'static str = "attack, release, first, legato, release_key";

    /// 是否属于 release 家族（`release` / `release_key`）：由 note-off 触发，
    #[must_use]
    pub fn is_release_family(self) -> bool {
        matches!(self, Trigger::Release | Trigger::ReleaseKey)
    }

    /// 该 region 是否响应这个事件。
    #[must_use]
    pub fn responds_to(self, event: TriggerEvent) -> bool {
        match self {
            Trigger::Attack | Trigger::First | Trigger::Legato => {
                matches!(
                    event,
                    TriggerEvent::NoteOn | TriggerEvent::ControlChange { .. }
                )
            }
            Trigger::Release => matches!(
                event,
                TriggerEvent::NoteOff { pedal_down: false } | TriggerEvent::PedalUp
            ),
            Trigger::ReleaseKey => matches!(event, TriggerEvent::NoteOff { .. }),
        }
    }

    /// `first` / `legato` 的「其它按住的音符数」门控是否满足；其它取值恒 `true`。
    #[must_use]
    pub fn held_notes_ok(self, held_notes: Option<u32>) -> bool {
        match self {
            Trigger::First => held_notes == Some(0),
            Trigger::Legato => held_notes.is_some_and(|held| held > 0),
            Trigger::Attack | Trigger::Release | Trigger::ReleaseKey => true,
        }
    }
}

/// `off_time` opcode 的规范缺省值，单位**秒**。
pub const OFF_TIME_DEFAULT_SECONDS: f32 = 0.006;

/// `off_curve` 的规范缺省值（vendor 口径，<https://sfzformat.com/opcodes/off_curve/>）。
pub const OFF_CURVE_DEFAULT: i32 = 10;

/// `off_shape` 的规范缺省值（<https://sfzformat.com/opcodes/off_shape/>）。
pub const OFF_SHAPE_DEFAULT: f32 = -10.3616;

/// `ampeg_attack` / `ampeg_hold` / `ampeg_decay` 的规范缺省值，单位**秒**（`0`）。
pub const AMPEG_TIME_DEFAULT_SECONDS: f32 = 0.0;

/// `ampeg_sustain` 的规范缺省值，单位**百分比**（`100`）。
pub const AMPEG_SUSTAIN_DEFAULT_PERCENT: f32 = 100.0;

/// ⭐ `ampeg_start` 的规范缺省值，单位**百分比**（`0`；SFZ 包络族片）。
pub const AMPEG_START_DEFAULT_PERCENT: f32 = 0.0;

/// ⭐ `fileg_sustain` / `pitcheg_sustain` 的规范缺省值，单位**百分比**（`0`）。
pub const EG_SUSTAIN_DEFAULT_PERCENT: f32 = 0.0;

/// ⭐ `fileg_depth` / `pitcheg_depth` 的规范缺省（音分，`0`）与取值域（整数）。
pub const EG_DEPTH_DEFAULT_CENTS: i32 = 0;
/// `fileg_depth` / `pitcheg_depth` 的规范下界（音分）。
pub const EG_DEPTH_MIN_CENTS: i32 = -12000;
/// `fileg_depth` / `pitcheg_depth` 的规范上界（音分）。
pub const EG_DEPTH_MAX_CENTS: i32 = 12000;

/// ⭐ `ampeg_release` 的**本仓**缺省值，单位**秒**（`0`）—— ⚠ **与规范缺省 `0.001` 不同**。
pub const AMPEG_RELEASE_DEFAULT_SECONDS: f32 = 0.0;

/// **`amplitude` 的规范值域下界**（%）。
pub const AMPLITUDE_MIN_PERCENT: f32 = 0.0;

/// **`amplitude` 的规范值域上界**（%）。
pub const AMPLITUDE_MAX_PERCENT: f32 = 100.0;

/// ⭐ **`amplitude` 的规范缺省**（任务单 `#115`）：**100**（单位 %）。
pub const AMPLITUDE_DEFAULT_PERCENT: f32 = 100.0;

/// `amp_random` 的取值下界（dB）。
pub const AMP_RANDOM_MIN_DB: f32 = -24.0;

/// `amp_random` 的规范取值上界（dB；格式页 Range `0 to 24`）。
pub const AMP_RANDOM_MAX_DB: f32 = 24.0;

/// `rt_decay` 的规范取值上界（dB/秒；格式页 Range `0 to 200`）。
pub const RT_DECAY_MAX_DB: f32 = 200.0;

/// ⭐ **`lorand` 的规范缺省**：**0**。
pub const LORAND_DEFAULT: f32 = 0.0;

/// ⭐ **`hirand` 的规范缺省**：**1**。
pub const HIRAND_DEFAULT: f32 = 1.0;

/// ⭐ **`pitch_keytrack` 的规范缺省**：**100**（音分/键）。
pub const PITCH_KEYTRACK_DEFAULT: i32 = 100;

/// ⭐ **`amp_keytrack` 的规范缺省**：**0**（dB/八度）。
pub const AMP_KEYTRACK_DEFAULT: f32 = 0.0;

/// `amp_keytrack` 的规范取值下界（dB/八度；格式页 Range `-96 to 12`）。
pub const AMP_KEYTRACK_MIN: f32 = -96.0;

/// `amp_keytrack` 的规范取值上界（dB/八度；格式页 Range `-96 to 12`）。
pub const AMP_KEYTRACK_MAX: f32 = 12.0;

/// ⭐ **`amp_keycenter` 的规范缺省**：**60**。
pub const AMP_KEYCENTER_DEFAULT: i32 = 60;

/// ⭐ **`fil_type` 的规范缺省**：`lpf_2p`。
pub const FIL_TYPE_DEFAULT: FilterType = FilterType::Lowpass2p;

/// ⭐ **`resonance` 的规范缺省**：**0**（dB）。
pub const RESONANCE_DEFAULT_DB: f32 = 0.0;

/// ⭐ **`fil_gain` 的规范缺省**：**0** dB。
pub const FIL_GAIN_DEFAULT_DB: f32 = 0.0;

/// `fil_gain` / `fil2_gain` 的防御值域（dB；与 DSP 滤波器同级，
/// 越界钳位并响亮告警，不再静默钳位）。
pub const FIL_GAIN_MIN_DB: f32 = -96.0;
/// 见 [`FIL_GAIN_MIN_DB`]。
pub const FIL_GAIN_MAX_DB: f32 = 96.0;

/// `resonance` 的规范取值下界（dB；格式页 Range `0 to 40`）。
pub const RESONANCE_MIN_DB: f32 = 0.0;

/// `resonance` 的规范取值上界（dB；格式页 Range `0 to 40`）。
pub const RESONANCE_MAX_DB: f32 = 40.0;

/// ⭐ **`fil_keytrack` 的规范缺省**：**0**（音分/键）。
pub const FIL_KEYTRACK_DEFAULT: i32 = 0;

/// `fil_keytrack` 的规范取值下界（音分/键；格式页 Range `0 to 1200`）。
pub const FIL_KEYTRACK_MIN: i32 = 0;

/// `fil_keytrack` 的规范取值上界（音分/键；格式页 Range `0 to 1200`）。
pub const FIL_KEYTRACK_MAX: i32 = 1200;

/// ⭐ **`fil_keycenter` 的规范缺省**：**60**。
pub const FIL_KEYCENTER_DEFAULT: i32 = 60;

/// ⭐ **`fil_veltrack` 的规范缺省**：**0**（音分）。
pub const FIL_VELTRACK_DEFAULT: i32 = 0;

/// `fil_veltrack` 的规范取值下界（音分；格式页 Range `-9600 to 9600`）。
pub const FIL_VELTRACK_MIN: i32 = -9600;

/// `fil_veltrack` 的规范取值上界（音分；格式页 Range `-9600 to 9600`）。
pub const FIL_VELTRACK_MAX: i32 = 9600;

/// `ampeg_attack` / `ampeg_hold` / `ampeg_decay` / `ampeg_release` 的规范取值上界，
pub const AMPEG_TIME_MAX_SECONDS: f32 = 100.0;

/// `ampeg_sustain` 的规范取值上界，单位**百分比**（格式页 Range = `0 to 100`）。
pub const AMPEG_SUSTAIN_MAX_PERCENT: f32 = 100.0;

/// `bend_up` opcode 的规范缺省值，单位**音分**。
pub const BEND_UP_DEFAULT_CENTS: i32 = 200;

/// `bend_down` opcode 的规范缺省值，单位**音分**。
pub const BEND_DOWN_DEFAULT_CENTS: i32 = -200;

/// `bend_up` / `bend_down` opcode 的规范取值域端点，单位**音分**。
pub const BEND_RANGE_MAX_CENTS: i32 = 9600;

/// 弯音轮处于中位（未弯音）的 MIDI 值。
pub const PITCH_BEND_CENTER: u8 = 64;

/// `off_mode` opcode：region 被**关断**时声部如何结束。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffMode {
    /// `fast`（缺省）：立刻结束声部。
    Fast,
    /// `normal`：进入 release 阶段，按放大器包络结束声部（需要包络，引擎侧）。
    Normal,
    /// `time`（ARIA 扩展）：在 [`Region::off_time`] 秒后结束声部。
    Time,
}

impl OffMode {
    /// 白名单（`opcode=value` 的大小写不敏感匹配集合）。
    pub const OPTIONS: &'static [(&'static str, OffMode)] = &[
        ("fast", OffMode::Fast),
        ("normal", OffMode::Normal),
        ("time", OffMode::Time),
    ];

    /// 用于错误信息的允许值列表。
    pub const ALLOWED: &'static str = "fast, normal, time";

    /// 是否允许**立刻**切断声部：只有 `fast`。
    #[must_use]
    pub fn cuts_voice_immediately(self) -> bool {
        self == Self::Fast
    }
}

/// `note_polyphony` 与 `note_selfmask` 的归约：**同一音高**上的同时发声数限制。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotePolyphony {
    /// `note_polyphony` 的最大同时发声数（原样取值）；`0` 表示不限制。
    pub limit: u32,
    /// `note_selfmask`（规范缺省 `true` ＝ `on`）。
    pub self_mask: bool,
}

impl NotePolyphony {
    /// 不限制（`note_polyphony` 缺省，或显式 `note_polyphony=0`）。
    pub const UNLIMITED: Self = Self {
        limit: 0,
        self_mask: true,
    };

    /// `note_selfmask` 的白名单（`on` / `off`，大小写不敏感）。
    pub const SELF_MASK_OPTIONS: &'static [(&'static str, bool)] = &[("on", true), ("off", false)];

    /// `note_selfmask` 的允许值列表（错误信息用）。
    pub const SELF_MASK_ALLOWED: &'static str = "on, off";

    /// 是否不限制同时发声数（`limit == 0`）。
    #[must_use]
    pub fn is_unlimited(self) -> bool {
        self.limit == 0
    }

    /// 在场力度 `existing` 的声部是否**有资格**被新力度 `new` 的声部结束。
    #[must_use]
    pub fn masks(self, existing: u8, new: u8) -> bool {
        if self.self_mask {
            existing <= new
        } else {
            true
        }
    }
}

impl Default for NotePolyphony {
    fn default() -> Self {
        Self::UNLIMITED
    }
}

/// SFZ v2 的 `polyphony`：**同一 polyphony group**（[`Region::group`]，缺省 0）内、
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Polyphony {
    /// `polyphony` 的最大同时发声数（原样取值）；`0` 表示不限制。
    pub limit: u32,
}

impl Polyphony {
    /// 不限制（`polyphony` 缺省，或显式 `polyphony=0`）。
    pub const UNLIMITED: Self = Self { limit: 0 };

    /// 是否不限制同时发声数（`limit == 0`）。
    #[must_use]
    pub const fn is_unlimited(self) -> bool {
        self.limit == 0
    }
}

impl Default for Polyphony {
    fn default() -> Self {
        Self::UNLIMITED
    }
}

/// 一个 `delay_ccN` 调制项：有效延迟 = `delay + Σ(seconds_per_full_scale × CC_N/127)`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DelayCc {
    /// CC 编号（0..=127）。
    pub cc: u8,
    /// `delay_ccN` 原值：CC=127 时叠加的秒数（可为负）。
    pub seconds_per_full_scale: f32,
}

/// 一个 MIDI CC 门控：`loccN` / `hiccN` 归约成 `[lo, hi]` 闭区间。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CcGate {
    /// CC 编号 (0..=127)。
    pub cc: u8,
    /// 下界（含）。
    pub lo: u8,
    /// 上界（含）。
    pub hi: u8,
}

/// 有效 `pitch_keycenter` 在源文件里的**拼写出处**（阶段 2 装载侧记法检测的证据
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeycenterSpelling {
    /// 写成了音名（`c3` / `C#4` / `eb2` …，经 `parse_note` 的音名路径读出）。
    NoteName,
    /// 写成了 MIDI 号数字（`48` …，经 `parse_note` 的数字路径读出）。
    Numeric,
    /// `pitch_keycenter` 与 `key` 都没写，根音是实现缺省（60）。
    Default,
}

impl KeycenterSpelling {
    /// 由一个**已通过 `as_note` 读取**的原始值判拼写。
    fn of(value: &OpcodeValue<'_>) -> Self {
        match value.as_str().trim_start().chars().next() {
            Some(c) if c.is_ascii_alphabetic() => Self::NoteName,
            _ => Self::Numeric,
        }
    }
}

/// 一个可播放的 `<region>`。
#[derive(Debug, Clone, PartialEq)]
pub struct Region<'a> {
    /// `sample` opcode 的原始取值（未拼接 `default_path`）。
    pub sample: Cow<'a, str>,
    /// 本 region 的 `<region>` 段头**行号**（1 起算；由解析器 `region_line` 传入）。
    pub line: usize,
    /// ⭐ region 的**效果发送量**（`effect1..4`，百分比 0..=100，原样；缺省 0）。
    pub effect_sends: [f32; 4],
    /// `<control>default_path`：播放时拼在 `sample` 前面，见 [`Region::sample_path`]。
    pub default_path: Option<Cow<'a, str>>,
    /// 音域下界（MIDI 号）。
    pub lokey: i32,
    /// 音域上界（MIDI 号）。
    pub hikey: i32,
    /// 根音（`pitch_keycenter`，默认 60 = C4）。
    pub pitch_keycenter: i32,
    /// 有效根音的拼写出处（见 [`KeycenterSpelling`]）：归约时与
    pub pitch_keycenter_spelling: KeycenterSpelling,
    /// 本 region 归约时点实际生效的**文件自带移位** (a)（半音，
    pub declared_note_shift: i32,
    /// `false` 表示 `key=-1`：该 region 不由音符触发（例如纯 CC 触发）。
    pub trigger_by_note: bool,
    /// `trigger`：该 region 由哪一类 MIDI 事件触发（缺省 [`Trigger::Attack`]）。
    pub trigger: Trigger,
    /// `off_mode`：note-off / `off_by` 关断到达时声部如何结束（缺省 [`OffMode::Fast`]）。
    pub off_mode: OffMode,
    /// `off_time`（ARIA，单位**秒**）：`off_mode=time` 关断声部时的淡化时长。
    pub off_time: Option<f32>,
    /// 该 region 的 `off_curve`（淡出**曲线族**，原样；`None` ＝ 未给出）。
    pub off_curve: Option<i32>,
    /// 该 region 的 `off_shape`（曲线系数，原样；`None` ＝ 未给出）。
    pub off_shape: Option<f32>,
    /// ⭐ **释放采样随按住时长衰减**（`rt_decay`，dB/秒；缺省 0）。
    pub rt_decay: f32,
    /// 力度下界（含）。
    pub lovel: u8,
    /// 力度上界（含）。
    pub hivel: u8,
    /// MIDI 通道下界（含，1..=16）。
    pub lochan: u8,
    /// MIDI 通道上界（含，1..=16）。
    pub hichan: u8,
    /// `amp_veltrack`：力度 → 振幅的跟踪量（%，规范范围 -100..=100，缺省 100）。
    pub amp_veltrack: f32,
    /// 该 region 的 `amp_veltrack` 是否因 SFZ 未显式声明而采用默认曲线（REQ-04）。
    pub amp_veltrack_default_applied: bool,
    /// `amp_velcurve_N`：显式给出的力度 → 归一化振幅点表（规范 Range 0 to 1）。
    pub velocity_curve: Option<VelocityCurve>,
    /// `amp_keytrack`：键位 → 振幅的跟踪量（**dB/八度**，规范范围 -96..=12，缺省 0）。
    pub amp_keytrack: f32,
    /// `amp_keycenter`：键位跟踪的中心键（MIDI 号，规范范围 0..=127，缺省 60）。
    pub amp_keycenter: i32,
    /// 循环起点（采样点）。
    pub loop_start: u32,
    /// 循环终点（采样点）。
    pub loop_end: u32,
    /// 循环模式。
    pub loop_mode: LoopMode,
    /// `loop_count`：循环窗口重复的次数（SFZ v2；缺省 `0` ＝ 无限循环）。
    pub loop_count: u32,
    /// `count`：整段重复播放的次数（SFZ v1；`None` ＝ 未给出）。
    pub count: Option<u32>,
    /// `loop_crossfade`：循环接缝的交叉淡化长度（**秒**；SFZ v2；缺省 `0` ＝ 硬切）。
    pub loop_crossfade: f32,
    /// `ampeg_attack`：起音时长（**秒**；规范 Range 0..=100，Default 0，Unit = seconds）。
    pub ampeg_attack: f32,
    /// `ampeg_hold`：保持段时长（**秒**；规范 Range 0..=100，Default 0）。
    pub ampeg_hold: f32,
    /// `ampeg_decay`：衰减段时长（**秒**；规范 Range 0..=100，Default 0）—— 从峰值降到
    pub ampeg_decay: f32,
    /// `ampeg_sustain`：保持电平（**百分比**；规范 Range 0..=100，Default **100**，Unit = %）。
    pub ampeg_sustain: f32,
    /// `ampeg_release`：释放段时长（**秒**；规范 Range 0..=100，⛔ **本仓 Default 0**）。
    pub ampeg_release: f32,
    /// ⭐ `ampeg_delay`：延迟段时长（**秒**；规范 Range 0..=100，Default 0；SFZ 包络族片）。
    pub ampeg_delay: f32,
    /// ⭐ `ampeg_start`：起始电平（**百分比**；规范 Range 0..=100，Default **0**）。
    pub ampeg_start: f32,
    /// ⭐ **包络参数是否随 CC 消息动态重算**（`ampeg_dynamic`，ARIA；缺省 **0**）。
    pub ampeg_dynamic: bool,
    /// ⭐ **ARIA 变量调制**（`varNN_*`；T-FIX-2012515）。
    pub var_mods: Vec<VariableMod>,
    /// ⭐ **CC 调制项**（`ccN` / `_ccN` / `_onccN` / `_curveccN`；任务单 `#104`，
    pub cc_mods: Vec<CcMod>,
    /// ⭐ **`ampeg_*` 的力度调制量**（`ampeg_vel2attack` / `…hold` / `…decay` /
    pub ampeg_vel2: [Option<f32>; AmpegParam::COUNT],
    /// ⭐ **滤波包络**（`fileg_*` 全族；SFZ 包络族片，审计 C19）。
    pub fileg: EgDef,
    /// ⭐ **音高包络**（`pitcheg_*` 全族；SFZ 包络族片，审计 C20）。
    pub pitcheg: EgDef,
    /// ⭐ **幅度 LFO**（`amplfo_*` 全族；SFZ LFO 片，审计 C21）。
    pub amplfo: V1Lfo,
    /// ⭐ **滤波 LFO**（`fillfo_*` 全族；SFZ LFO 片，审计 C21）。
    pub fillfo: V1Lfo,
    /// ⭐ **音高 LFO**（`pitchlfo_*` 全族；SFZ LFO 片，审计 C21）。
    pub pitchlfo: V1Lfo,
    /// ⭐ **可分配 LFO 表**（`lfoN_*` 目标系；SFZ LFO 片，审计 C22）。
    pub lfos: Vec<GenericLfo>,
    /// 采样起始偏移（`offset`，单位采样点，规范默认 0）。
    pub offset: u32,
    /// ⭐ **区域起播延迟基值**（`delay`，SFZ v1，单位秒；缺省 `0.0`）。
    pub delay: f32,
    /// ⭐ **`delay_ccN` / `delay_onccN` 的归约表**（按 CC 号升序；空 ＝ 无调制）。
    pub delay_ccs: Vec<DelayCc>,
    /// ⭐ **随机起始偏移**（`offset_random`，单位采样点，缺省 0）。
    pub offset_random: u32,
    /// 采样播放终点（`end`，规范默认 `unspecified`）。
    pub end: SampleEnd,
    /// 播放方向（`direction`，SFZ v2，规范默认 `forward`）。
    pub direction: PlayDirection,
    /// 微调（cents）。主名 `tune` 的范围 -100..=100；ARIA 别名 `pitch`
    pub tune: i32,
    /// 移调（半音，规范范围 -127..=127）。
    pub transpose: i32,
    /// `pitch_keytrack`：键位 → 音高的跟踪量（**音分/键**，规范范围
    pub pitch_keytrack: i32,
    /// `fil_type`：滤波器类型（规范缺省 [`FIL_TYPE_DEFAULT`] ＝ `lpf_2p`）。
    pub fil_type: FilterType,
    /// `cutoff`：滤波截止频率（**Hz**）；`None` ＝ **滤波禁用**。
    pub cutoff: Option<f32>,
    /// `resonance`：滤波谐振（**dB**，规范范围 0..=40，缺省
    pub resonance: f32,
    /// ⭐ `fil_gain`：架子/峰值增益（**dB**，ARIA，缺省
    pub fil_gain: f32,
    /// `fil_keytrack`：键位 → 截止频率的跟踪量（**音分/键**，规范范围
    pub fil_keytrack: i32,
    /// `fil_keycenter`：`fil_keytrack` 的锚点键（规范范围 0..=127，缺省
    pub fil_keycenter: i32,
    /// `fil_veltrack`：力度 → 截止频率的跟踪量（**音分**，规范范围
    pub fil_veltrack: i32,
    /// `fil2_type`：**第二级**滤波器类型（SFZ v2，缺省同第一级
    pub fil2_type: FilterType,
    /// `cutoff2`：第二级滤波截止（Hz）；`None` ＝ 第二级 **bypass**（缺省）。
    pub cutoff2: Option<f32>,
    /// `resonance2`：第二级谐振（dB，0..=40，缺省 0）。
    pub resonance2: f32,
    /// `fil2_keytrack`：第二级的键位跟踪量（音分/键，0..=1200，缺省 0）。
    pub fil2_keytrack: i32,
    /// `fil2_keycenter`：第二级跟踪锚点键（0..=127，缺省 60）。
    pub fil2_keycenter: i32,
    /// `fil2_veltrack`：第二级的力度跟踪量（音分，-9600..=9600，缺省 0）。
    pub fil2_veltrack: i32,
    /// `fil2_gain`：第二级滤波之后的增益（**dB**，SFZ v2，缺省 0）。
    pub fil2_gain: f32,
    /// ⭐ **ARIA 三段 EQ**（`eq1_*` / `eq2_*` / `eq3_*`；本片）。
    pub eq: [EqBand; 3],
    /// `bend_up`：弯音轮**向上**时的弯音范围，单位音分（规范缺省
    pub bend_up: i32,
    /// `bend_down`：弯音轮**向下**时的弯音范围，单位音分（规范缺省
    pub bend_down: i32,
    /// 音量（dB，规范范围 -144..=6；本实现只要求有限）。
    pub volume: f32,
    /// ⭐ **层级增益**：`<global>` 的 `global_volume`、`<master>` 的 `master_volume`
    pub scope_gain: f32,
    /// ⭐ **随机音量**（`amp_random`，dB，缺省 0）。
    pub amp_random: f32,
    /// ⭐ **振幅（`amplitude`，线性百分比；任务单 `#115`）**。
    pub amplitude: f32,
    /// 声相（%，规范范围 -100..=100）。
    pub pan: f32,
    /// ⭐ **立体声像位置（`position`，%，规范范围 -100..=100，缺省 0）**。
    pub position: f32,
    /// ⭐ **立体声宽度（`width`，%，规范范围 -100..=100，缺省 100）**。
    pub width: f32,
    /// 轮替序号（`seq_position`，默认 1）。
    pub seq_position: u32,
    /// 轮替长度（`seq_length`，默认 1）。
    pub seq_length: u32,
    /// ⭐ **随机轮替下界**（`lorand`，缺省 [`LORAND_DEFAULT`] ＝ 0）。
    pub lorand: f32,
    /// ⭐ **随机轮替上界**（`hirand`，缺省 [`HIRAND_DEFAULT`] ＝ 1）。
    pub hirand: f32,
    /// 独占组（`group`）。
    pub group: u32,
    /// 被谁关掉（`off_by`）。
    pub off_by: u32,
    /// `note_polyphony` / `note_selfmask`：**同一音高**在同一个 polyphony group
    pub note_polyphony: NotePolyphony,
    /// `polyphony`（SFZ v2）：**同一 polyphony group**（[`Region::group`]，缺省 0）内、
    pub polyphony: Polyphony,
    /// keyswitch 期望值（`sw_last`）。
    pub sw_last: Option<u8>,
    /// `sw_default`：`sw_last` 的**开机缺省值**（「power-on default」）。
    pub sw_default: Option<u8>,
    /// keyswitch 有效音域下界（`sw_lokey`）。
    pub sw_lokey: u8,
    /// keyswitch 有效音域上界（`sw_hikey`）。
    pub sw_hikey: u8,
    /// 要求按下的 keyswitch（`sw_down`）。
    pub sw_down: Option<u8>,
    /// 要求未按下的 keyswitch（`sw_up`）。
    pub sw_up: Option<u8>,
    /// 前一演奏音符门控（`sw_previous`，真连奏滑音/音程采样用）。
    pub sw_previous: Option<u8>,
    /// ⭐ **portamento 的 pitch 包络**（`egN_*` 的最小子集，见 [`crate::pitch_eg`]）。
    pub pitch_eg: Option<crate::pitch_eg::PitchEg>,
    /// MIDI CC 门控集合（按 CC 号升序，确定性）。
    pub cc_gates: Vec<CcGate>,
    /// ⭐ **CC 触发门集合**（`on_loccN` / `on_hiccN`，别名 `start_loccN` /
    pub cc_triggers: Vec<CcGate>,
    /// 交叉淡化集合（`xfin_*` / `xfout_*`，见 [`crate::crossfade`]）。
    pub crossfades: Vec<Crossfade>,
    /// 标签集合（`sw_label` / `label_ccN` / `region_label` / `group_label` /
    pub labels: Labels<'a>,
    /// 该 region 的 `<region>` 段头所在行号（1-based）。
    pub source_line: usize,
}

/// ⭐ **keyswitch 门控几何**（T-FIX-2016973）：一条区域的 `sw_*` 静态声明，
/// 引擎摊平表与 MCP 可达性判定共用同一份、同一个 [`Self::ok`] 判定，
/// ⛔ 不得在消费侧复制第二份门控逻辑。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyswitchGate {
    /// keyswitch 期望值（`sw_last`）：当前奏法键必须等于它。
    pub sw_last: Option<u8>,
    /// `sw_default`：`sw_last` 的开机缺省值（尚无按键记录时生效）。
    pub sw_default: Option<u8>,
    /// keyswitch 有效音域下界（`sw_lokey`）：域内按键更新"最后按下"。
    pub sw_lokey: u8,
    /// keyswitch 有效音域上界（`sw_hikey`）。
    pub sw_hikey: u8,
    /// 要求按下的 keyswitch（`sw_down`）：该键按住期间才发声。
    pub sw_down: Option<u8>,
    /// 要求未按下的 keyswitch（`sw_up`）：该键按住期间静默。
    pub sw_up: Option<u8>,
    /// 前一演奏音符门控（`sw_previous`，真连奏滑音/音程采样用）。
    pub sw_previous: Option<u8>,
}

impl Default for KeyswitchGate {
    /// 无门控（与解析缺省一致：音域 `0..=127`，其余未声明）。
    fn default() -> Self {
        Self {
            sw_last: None,
            sw_default: None,
            sw_lokey: 0,
            sw_hikey: 127,
            sw_down: None,
            sw_up: None,
            sw_previous: None,
        }
    }
}

impl KeyswitchGate {
    /// 是否声明了任何需要外部状态的 keyswitch 门控。
    #[must_use]
    pub const fn has_gate(&self) -> bool {
        self.sw_last.is_some() || self.sw_down.is_some() || self.sw_up.is_some()
    }

    /// ⭐ **门控判定唯一实现**：`last` ＝ 演奏中最后按下的 keyswitch 键
    /// （`None` ＝ 开机态，落到 `sw_default`）；`down` ＝ 某键此刻是否按住。
    #[must_use]
    pub fn ok(&self, last: Option<u8>, down: impl Fn(u8) -> bool) -> bool {
        let effective_last = last.or(self.sw_default);
        if let Some(expected) = self.sw_last
            && effective_last != Some(expected)
        {
            return false;
        }
        if let Some(expected) = self.sw_down
            && !down(expected)
        {
            return false;
        }
        if let Some(expected) = self.sw_up
            && down(expected)
        {
            return false;
        }
        true
    }

    /// 检查 `sw_previous` 前置音符门控（未声明时恒为 `true`）。
    #[must_use]
    pub const fn previous_ok(&self, previous_note: Option<u8>) -> bool {
        match self.sw_previous {
            Some(expected) => matches!(previous_note, Some(prev) if prev == expected),
            None => true,
        }
    }
}

/// ⭐ 任务单 `#217`：SFZ 的**内建静音伪样本** —— `sample=*silence`。
pub const BUILTIN_SILENCE_SAMPLE: &str = "*silence";

/// 一个 `sample=` 值是不是**内建静音伪样本**（[`BUILTIN_SILENCE_SAMPLE`]）。
#[must_use]
pub fn is_builtin_silence_sample(sample: &str) -> bool {
    sample == BUILTIN_SILENCE_SAMPLE
}

/// ARIA 内建波形伪样本的种类（T-FIX-2014335；规范逐字见上面
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinWaveform {
    /// 正弦波。
    Sine,
    /// 锯齿波（上升沿：相位 0 处 −1、相位 1 处回到 −1 之前为 +1）。
    Saw,
    /// 方波（占空比 50%：前半周期 +1、后半周期 −1）。
    Square,
    /// 三角波（相位 0 处 −1、0.5 处 +1、1 处 −1）。
    Triangle,
    /// 白噪声（确定性伪随机，见 [`builtin_waveform_pcm`]）。
    Noise,
}

impl BuiltinWaveform {
    /// 该波形的规范写法（`*tri` 归约成 `*triangle`）。
    #[must_use]
    pub const fn sample_name(self) -> &'static str {
        match self {
            Self::Sine => "*sine",
            Self::Saw => "*saw",
            Self::Square => "*square",
            Self::Triangle => "*triangle",
            Self::Noise => "*noise",
        }
    }
}

/// 一个 `sample=` 值是不是 ARIA **内建波形伪样本**（不是文件、不是 `*silence`）。
#[must_use]
pub fn builtin_waveform_sample(sample: &str) -> Option<BuiltinWaveform> {
    match sample {
        "*sine" => Some(BuiltinWaveform::Sine),
        "*saw" => Some(BuiltinWaveform::Saw),
        "*square" => Some(BuiltinWaveform::Square),
        "*triangle" | "*tri" => Some(BuiltinWaveform::Triangle),
        "*noise" => Some(BuiltinWaveform::Noise),
        _ => None,
    }
}

/// ⭐ **内建波形噪声的固定种子**：`*noise` 必须是**确定性**的 —— 同一份 SFZ 在
const BUILTIN_NOISE_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// 生成一段 ARIA 内建波形 PCM（T-FIX-2014335）。
#[must_use]
pub fn builtin_waveform_pcm(
    waveform: BuiltinWaveform,
    sample_hz: f32,
    freq_hz: f32,
    frames: usize,
) -> Vec<f32> {
    if frames == 0 {
        return Vec::new();
    }
    let sample_hz = if sample_hz.is_finite() && sample_hz > 0.0 {
        sample_hz
    } else {
        48_000.0
    };
    let freq_hz = if freq_hz.is_finite() && freq_hz > 0.0 {
        freq_hz
    } else {
        440.0
    };
    let cycles = ((freq_hz * frames as f32) / sample_hz).round().max(1.0);
    let mut noise_state = BUILTIN_NOISE_SEED;
    let mut pcm = Vec::with_capacity(frames);
    for index in 0..frames {
        let phase = cycles * index as f32 / frames as f32;
        let frac = phase - phase.floor();
        let value = match waveform {
            BuiltinWaveform::Sine => (core::f32::consts::TAU * frac).sin(),
            BuiltinWaveform::Saw => 2.0 * frac - 1.0,
            BuiltinWaveform::Square => {
                if frac < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            BuiltinWaveform::Triangle => 1.0 - 4.0 * (frac - 0.5).abs(),
            BuiltinWaveform::Noise => {
                noise_state ^= noise_state << 13;
                noise_state ^= noise_state >> 7;
                noise_state ^= noise_state << 17;
                let unit = (noise_state >> 11) as f64 / 9_007_199_254_740_992.0;
                (unit * 2.0 - 1.0) as f32
            }
        };
        pcm.push(value * 0.5);
    }
    pcm
}

/// 找到 SFZ 文件的**库根**：最近的 `Programs/` 祖先目录的父目录。
#[must_use]
pub fn library_root_for_sfz(sfz_path: &Path) -> PathBuf {
    let base = sfz_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let mut current = Some(base.as_path());
    while let Some(dir) = current {
        if dir
            .file_name()
            .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("Programs"))
        {
            if let Some(parent) = dir.parent() {
                return parent.to_path_buf();
            }
            return dir.to_path_buf();
        }
        current = dir.parent();
    }
    base
}

/// 对一条已经拼好 `default_path=` 的 `sample=` 路径做**词法沙箱检查**。
pub fn validate_sample_path(sample: &str) -> Result<(), SfzError> {
    if sample.is_empty() {
        return Ok(());
    }
    if sample.contains('\0') {
        return Err(SfzError::SampleInvalidPath {
            path: sample.to_owned(),
        });
    }
    let normalized = sample.replace('\\', "/");
    if normalized.starts_with('/')
        || (normalized.as_bytes().get(1) == Some(&b':')
            && normalized
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
            && normalized.as_bytes().get(2) == Some(&b'/'))
    {
        return Err(SfzError::SampleAbsolutePath {
            path: sample.to_owned(),
        });
    }
    if normalized.as_bytes().get(1) == Some(&b':')
        && normalized
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
    {
        return Err(SfzError::SampleEscape {
            path: sample.to_owned(),
        });
    }
    if normalized.split('/').any(|component| component == "..") {
        return Err(SfzError::SampleEscape {
            path: sample.to_owned(),
        });
    }
    Ok(())
}

/// ⭐ T-FIX-126：把一条 `sample=` 解析成**根内**的规范化真路径（⛔ 桌面端唯一收口）。
pub fn resolve_sample_under_root(root: &Path, sample: &str) -> Result<PathBuf, SfzError> {
    if sample.is_empty() {
        return Err(SfzError::SampleInvalidPath {
            path: sample.to_owned(),
        });
    }
    if sample.contains('\0') {
        return Err(SfzError::SampleInvalidPath {
            path: sample.to_owned(),
        });
    }
    let normalized = sample.replace('\\', "/");
    if normalized.split('/').any(|component| component == "..") {
        return Err(SfzError::SampleEscape {
            path: sample.to_owned(),
        });
    }
    if normalized.as_bytes().get(1) == Some(&b':')
        && normalized
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
    {
        return Err(SfzError::SampleEscape {
            path: sample.to_owned(),
        });
    }
    let root_canon = root
        .canonicalize()
        .map_err(|_| SfzError::SampleInvalidPath {
            path: root.display().to_string(),
        })?;
    let lexical = lexical_path(Path::new(&normalized));
    let candidate = if lexical.is_absolute() {
        lexical.clone()
    } else {
        root_canon.join(&lexical)
    };
    let candidate_canon = match candidate.canonicalize() {
        Ok(canon) => canon,
        Err(_) => {
            if lexical.is_absolute() && !absolute_within_root(&lexical, root, &root_canon) {
                return Err(SfzError::SampleEscape {
                    path: sample.to_owned(),
                });
            }
            return Err(SfzError::SampleInvalidPath {
                path: candidate.display().to_string(),
            });
        }
    };
    if !candidate_canon.starts_with(&root_canon) {
        return Err(SfzError::SampleEscape {
            path: sample.to_owned(),
        });
    }
    Ok(candidate_canon)
}

/// 在**库根**约束下，按 **SFZ 父目录**拼接并解析 `sample=`。
pub fn resolve_sample_under_roots(
    base: &Path,
    root: &Path,
    sample: &str,
) -> Result<PathBuf, SfzError> {
    validate_sample_syntax_for_roots(sample)?;
    let root_canon = root
        .canonicalize()
        .map_err(|_| SfzError::SampleInvalidPath {
            path: root.display().to_string(),
        })?;
    let base_canon = base
        .canonicalize()
        .map_err(|_| SfzError::SampleInvalidPath {
            path: base.display().to_string(),
        })?;
    resolve_sample_under_canonical_roots(&base_canon, &root_canon, sample)
}

/// 在已规范化的 `base_canon` 与 `root_canon` 下解析 `sample=`（批量解析时复用，免去逐样本重复 `canonicalize`）。
pub fn resolve_sample_under_canonical_roots(
    base_canon: &Path,
    root_canon: &Path,
    sample: &str,
) -> Result<PathBuf, SfzError> {
    let normalized = validate_sample_syntax_for_roots(sample)?;
    let lexical = Path::new(normalized.as_ref());
    let absolute = is_absolute_sample_path(lexical);
    let candidate = if absolute {
        lexical.to_path_buf()
    } else {
        base_canon.join(lexical)
    };
    let candidate_lexical = normalize_dot_components(&candidate);
    if !candidate_lexical.starts_with(root_canon) {
        return Err(if absolute && !candidate.exists() {
            SfzError::SampleAbsolutePath {
                path: sample.to_owned(),
            }
        } else {
            SfzError::SampleEscape {
                path: sample.to_owned(),
            }
        });
    }
    let candidate_canon = match candidate.canonicalize() {
        Ok(candidate_canon) => candidate_canon,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if let Some(ancestor) = nearest_existing_ancestor(&candidate) {
                let ancestor_canon =
                    ancestor
                        .canonicalize()
                        .map_err(|_| SfzError::SampleInvalidPath {
                            path: ancestor.display().to_string(),
                        })?;
                if !ancestor_canon.starts_with(root_canon) {
                    return Err(SfzError::SampleEscape {
                        path: sample.to_owned(),
                    });
                }
            }
            return Ok(candidate_lexical);
        }
        Err(_) => {
            return Err(SfzError::SampleInvalidPath {
                path: candidate.display().to_string(),
            });
        }
    };
    if !candidate_canon.starts_with(root_canon) {
        return Err(SfzError::SampleEscape {
            path: sample.to_owned(),
        });
    }
    Ok(candidate_canon)
}

fn validate_sample_syntax_for_roots(sample: &str) -> Result<std::borrow::Cow<'_, str>, SfzError> {
    if sample.is_empty() || sample.contains('\0') {
        return Err(SfzError::SampleInvalidPath {
            path: sample.to_owned(),
        });
    }
    let normalized = if sample.contains('\\') {
        std::borrow::Cow::Owned(sample.replace('\\', "/"))
    } else {
        std::borrow::Cow::Borrowed(sample)
    };
    if normalized.as_bytes().get(1) == Some(&b':')
        && normalized
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
    {
        return if normalized.as_bytes().get(2) == Some(&b'/') {
            Err(SfzError::SampleAbsolutePath {
                path: sample.to_owned(),
            })
        } else {
            Err(SfzError::SampleEscape {
                path: sample.to_owned(),
            })
        };
    }
    Ok(normalized)
}

/// `sample=` 的路径是否**绝对**：POSIX 根（前导 `/`）在**任何宿主**上都算绝对。
fn is_absolute_sample_path(path: &Path) -> bool {
    path.is_absolute() || path.to_str().is_some_and(|text| text.starts_with('/'))
}

/// 从 `path` 往上找第一个存在的祖先（`path` 自身存在就用它）。
fn nearest_existing_ancestor(path: &Path) -> Option<&Path> {
    let mut current = path;
    loop {
        if current.exists() {
            return Some(current);
        }
        current = current.parent()?;
    }
}

/// 词法上用 `..` / `.` 归一路径；⛔ 不碰文件系统。
fn normalize_dot_components(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !path.is_absolute() {
                    out.push("..");
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

/// 词法归一：只丢 `CurDir`（`.`）组件，⛔ 不碰文件系统、⛔ 不折叠 `..`
fn lexical_path(path: &Path) -> PathBuf {
    path.components()
        .filter(|component| !matches!(component, Component::CurDir))
        .collect()
}

/// 词法上判断一条**绝对**路径是否落在 `root` 内（仅用于“候选不存在”的兜底）。
fn absolute_within_root(absolute: &Path, root: &Path, root_canon: &Path) -> bool {
    let absolute = lexical_path(absolute);
    if absolute.starts_with(root_canon) {
        return true;
    }
    let lexical_root = if root.is_absolute() {
        Some(root.to_path_buf())
    } else {
        std::env::current_dir().ok().map(|cwd| cwd.join(root))
    };
    lexical_root.is_some_and(|root_lex| absolute.starts_with(lexical_path(&root_lex)))
}

/// ⭐ **CC 种子表的唯一合并实现**：文件 `<control> set_ccN` 初值 ⊕ 用户显式
#[must_use]
pub fn merged_cc_defaults(
    file_defaults: &BTreeMap<u16, u8>,
    user: &BTreeMap<u8, u8>,
) -> BTreeMap<u16, u8> {
    let mut merged = file_defaults.clone();
    for (controller, value) in user {
        merged.insert(u16::from(*controller), *value);
    }
    merged
}

impl<'a> Region<'a> {
    /// 将借用的文本切片提升为 `'static` 所有权，供缓存跨解析调用复用。
    #[must_use]
    pub fn into_owned(self) -> Region<'static> {
        Region {
            sample: Cow::Owned(self.sample.into_owned()),
            line: self.line,
            effect_sends: self.effect_sends,
            default_path: self.default_path.map(|path| Cow::Owned(path.into_owned())),
            lokey: self.lokey,
            hikey: self.hikey,
            pitch_keycenter: self.pitch_keycenter,
            pitch_keycenter_spelling: self.pitch_keycenter_spelling,
            declared_note_shift: self.declared_note_shift,
            trigger_by_note: self.trigger_by_note,
            trigger: self.trigger,
            off_mode: self.off_mode,
            off_time: self.off_time,
            off_curve: self.off_curve,
            off_shape: self.off_shape,
            rt_decay: self.rt_decay,
            lovel: self.lovel,
            hivel: self.hivel,
            lochan: self.lochan,
            hichan: self.hichan,
            amp_veltrack: self.amp_veltrack,
            amp_veltrack_default_applied: self.amp_veltrack_default_applied,
            velocity_curve: self.velocity_curve,
            amp_keytrack: self.amp_keytrack,
            amp_keycenter: self.amp_keycenter,
            loop_start: self.loop_start,
            loop_end: self.loop_end,
            loop_mode: self.loop_mode,
            loop_count: self.loop_count,
            count: self.count,
            loop_crossfade: self.loop_crossfade,
            ampeg_attack: self.ampeg_attack,
            ampeg_hold: self.ampeg_hold,
            ampeg_decay: self.ampeg_decay,
            ampeg_sustain: self.ampeg_sustain,
            ampeg_release: self.ampeg_release,
            ampeg_delay: self.ampeg_delay,
            ampeg_start: self.ampeg_start,
            ampeg_dynamic: self.ampeg_dynamic,
            var_mods: self.var_mods,
            cc_mods: self.cc_mods,
            ampeg_vel2: self.ampeg_vel2,
            fileg: self.fileg,
            pitcheg: self.pitcheg,
            amplfo: self.amplfo,
            fillfo: self.fillfo,
            pitchlfo: self.pitchlfo,
            lfos: self.lfos,
            offset: self.offset,
            delay: self.delay,
            delay_ccs: self.delay_ccs,
            offset_random: self.offset_random,
            end: self.end,
            direction: self.direction,
            tune: self.tune,
            transpose: self.transpose,
            pitch_keytrack: self.pitch_keytrack,
            fil_type: self.fil_type,
            cutoff: self.cutoff,
            resonance: self.resonance,
            fil_gain: self.fil_gain,
            fil_keytrack: self.fil_keytrack,
            fil_keycenter: self.fil_keycenter,
            fil_veltrack: self.fil_veltrack,
            fil2_type: self.fil2_type,
            cutoff2: self.cutoff2,
            resonance2: self.resonance2,
            fil2_keytrack: self.fil2_keytrack,
            fil2_keycenter: self.fil2_keycenter,
            fil2_veltrack: self.fil2_veltrack,
            fil2_gain: self.fil2_gain,
            eq: self.eq,
            bend_up: self.bend_up,
            bend_down: self.bend_down,
            volume: self.volume,
            scope_gain: self.scope_gain,
            amp_random: self.amp_random,
            amplitude: self.amplitude,
            pan: self.pan,
            position: self.position,
            width: self.width,
            seq_position: self.seq_position,
            seq_length: self.seq_length,
            lorand: self.lorand,
            hirand: self.hirand,
            group: self.group,
            off_by: self.off_by,
            note_polyphony: self.note_polyphony,
            polyphony: self.polyphony,
            sw_last: self.sw_last,
            sw_default: self.sw_default,
            sw_lokey: self.sw_lokey,
            sw_hikey: self.sw_hikey,
            sw_down: self.sw_down,
            sw_up: self.sw_up,
            sw_previous: self.sw_previous,
            pitch_eg: self.pitch_eg,
            cc_gates: self.cc_gates,
            cc_triggers: self.cc_triggers,
            crossfades: self.crossfades,
            labels: self.labels.into_owned(),
            source_line: self.source_line,
        }
    }

    /// 本区域的 `sample=` 是不是**内建静音伪样本** [`BUILTIN_SILENCE_SAMPLE`]
    #[must_use]
    pub fn is_builtin_silence(&self) -> bool {
        is_builtin_silence_sample(self.sample.as_ref())
    }

    /// 本区域的 `sample=` 是不是 ARIA **内建波形伪样本**（T-FIX-2014335）。
    #[must_use]
    pub fn builtin_waveform(&self) -> Option<BuiltinWaveform> {
        builtin_waveform_sample(self.sample.as_ref())
    }

    /// ⭐ **区域起播延迟的秒数**（`delay` ＋ `delay_ccN` 按当前 CC 求值）。
    #[must_use]
    pub fn delay_seconds_at(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        let mut seconds = self.delay;
        if let Some(probe) = cc {
            for modulation in &self.delay_ccs {
                seconds +=
                    modulation.seconds_per_full_scale * f32::from(probe(modulation.cc)) / 127.0;
            }
        }
        seconds.max(0.0)
    }

    /// 播放路径：把 `default_path` 拼到 `sample` 上（`sample` 以 `/` 开头时不拼）。
    #[must_use]
    pub fn sample_path(&self) -> Cow<'_, str> {
        match self.default_path.as_deref() {
            Some(prefix) if !prefix.is_empty() && !self.sample.starts_with('/') => {
                let separator = if prefix.ends_with('/') { "" } else { "/" };
                Cow::Owned(format!("{prefix}{separator}{}", self.sample))
            }
            _ => Cow::Borrowed(self.sample.as_ref()),
        }
    }

    /// [`Self::sample_path`] 的沙箱检查版本：绝对路径、`..` 穿越与 NUL 一律响亮拒绝。
    pub fn sample_path_checked(&self) -> Result<Cow<'_, str>, SfzError> {
        let path = self.sample_path();
        validate_sample_path(path.as_ref())?;
        Ok(path)
    }

    /// 是否由该音符触发（`key=-1` 的 region 永远返回 `false`）。
    #[must_use]
    pub fn matches_key(&self, note: u8) -> bool {
        self.trigger_by_note && i32::from(note) >= self.lokey && i32::from(note) <= self.hikey
    }

    /// 力度是否落在 `[lovel, hivel]`。
    #[must_use]
    pub fn matches_velocity(&self, velocity: u8) -> bool {
        velocity >= self.lovel && velocity <= self.hivel
    }

    /// MIDI 通道是否落在 `[lochan, hichan]`（通道从 1 开始）。
    #[must_use]
    pub fn matches_channel(&self, channel: u8) -> bool {
        channel >= self.lochan && channel <= self.hichan
    }

    /// keyswitch 门控是否满足（唯一判定实现见 [`KeyswitchGate::ok`]）。
    #[must_use]
    pub fn keyswitch_ok(&self, last: Option<u8>, down: impl Fn(u8) -> bool) -> bool {
        self.keyswitch_gate().ok(last, down)
    }

    /// ⭐ 本区域的 keyswitch 门控几何（T-FIX-2016973）：摊平/可达性判定共用同一份。
    #[must_use]
    pub const fn keyswitch_gate(&self) -> KeyswitchGate {
        KeyswitchGate {
            sw_last: self.sw_last,
            sw_default: self.sw_default,
            sw_lokey: self.sw_lokey,
            sw_hikey: self.sw_hikey,
            sw_down: self.sw_down,
            sw_up: self.sw_up,
            sw_previous: self.sw_previous,
        }
    }

    /// CC 门控是否满足。`cc` 返回某个 CC 的当前值。
    #[must_use]
    pub fn cc_gates_ok(&self, cc: impl Fn(u8) -> u8) -> bool {
        self.cc_gates
            .iter()
            .all(|gate| (gate.lo..=gate.hi).contains(&cc(gate.cc)))
    }

    /// ⭐ **CC 触发门是否被这次变化跨入**（T-FIX-2006224）。
    #[must_use]
    pub fn cc_trigger_crosses(&self, controller: u8, old: u8, new: u8) -> bool {
        self.cc_triggers.iter().any(|gate| {
            gate.cc == controller
                && !(gate.lo..=gate.hi).contains(&old)
                && (gate.lo..=gate.hi).contains(&new)
        })
    }

    /// ⭐ **CC 触发门**（`on_loccN` / `on_hiccN`）是否满足。`cc` 返回某个
    #[must_use]
    pub fn cc_triggers_ok(&self, cc: impl Fn(u8) -> u8) -> bool {
        self.cc_triggers
            .iter()
            .all(|gate| (gate.lo..=gate.hi).contains(&cc(gate.cc)))
    }

    /// 该 region 是否声明了任何 `on_loccN` / `on_hiccN` 触发门。
    #[must_use]
    pub fn has_cc_trigger(&self) -> bool {
        !self.cc_triggers.is_empty()
    }

    /// 该 region 是否声明了任何需要外部状态的 keyswitch 门控。
    #[must_use]
    pub fn has_keyswitch_gate(&self) -> bool {
        self.sw_last.is_some() || self.sw_down.is_some() || self.sw_up.is_some()
    }

    /// 生效的 `count`（整段重复次数，T-FIX-645）：`None` ＝ 未给出**或** `count=0`
    #[must_use]
    pub const fn effective_count(&self) -> Option<u32> {
        match self.count {
            Some(n) if n > 0 => Some(n),
            _ => None,
        }
    }

    /// 生效的循环模式：`trigger=release` / `release_key` 的 region 覆盖成
    #[must_use]
    pub fn effective_loop_mode(&self) -> LoopMode {
        if self.trigger.is_release_family() || self.effective_count().is_some() {
            LoopMode::OneShot
        } else {
            self.loop_mode
        }
    }

    /// 生效的 `off_time`（秒）：源文件给出则原样返回，否则返回规范缺省
    #[must_use]
    pub fn effective_off_time(&self) -> f32 {
        self.off_time.unwrap_or(OFF_TIME_DEFAULT_SECONDS)
    }

    /// 生效的淡出**曲线族**（缺省 [`OFF_CURVE_DEFAULT`]）。
    #[must_use]
    pub fn effective_off_curve(&self) -> i32 {
        self.off_curve.unwrap_or(OFF_CURVE_DEFAULT)
    }

    /// 生效的曲线**系数**（缺省 [`OFF_SHAPE_DEFAULT`]）。
    #[must_use]
    pub fn effective_off_shape(&self) -> f32 {
        self.off_shape.unwrap_or(OFF_SHAPE_DEFAULT)
    }

    /// ⭐ **该区域某参数的基准值**（不含任何 CC 调制；单位见字段文档：时间 = 秒、
    #[must_use]
    pub const fn ampeg_base(&self, param: AmpegParam) -> f32 {
        match param {
            AmpegParam::Attack => self.ampeg_attack,
            AmpegParam::Hold => self.ampeg_hold,
            AmpegParam::Decay => self.ampeg_decay,
            AmpegParam::Sustain => self.ampeg_sustain,
            AmpegParam::Release => self.ampeg_release,
            AmpegParam::Delay => self.ampeg_delay,
            AmpegParam::Start => self.ampeg_start,
        }
    }

    /// ⭐ 该区域的 **CC 调制项**（顺序与语义见 [`Region::cc_mods`]；
    #[must_use]
    pub fn cc_modulations(&self) -> &[CcMod] {
        &self.cc_mods
    }

    /// ⚠ **沿革别名**（台账第 278 条）：`#104` 的登记名 `ampeg_modulations`；
    #[must_use]
    pub fn ampeg_modulations(&self) -> &[CcMod] {
        self.cc_modulations()
    }

    /// ⭐ **该区域某参数上的力度调制量**（`ampeg_vel2…`；任务单 `#106`）。
    #[must_use]
    pub const fn ampeg_vel2(&self, param: AmpegParam) -> Option<f32> {
        self.ampeg_vel2[param.index()]
    }

    /// 该 region 是否需要「其它按住的音符数」这类外部状态（`trigger=first` /
    #[must_use]
    pub fn has_held_notes_gate(&self) -> bool {
        matches!(self.trigger, Trigger::First | Trigger::Legato)
    }

    /// 该 region 是否满足一次**完整的**触发查询。
    #[must_use]
    pub fn matches_query(&self, query: &RegionQuery<'_>) -> bool {
        region_matches(self, query)
    }

    /// ⭐ 本 region 有没有**生效的**随机轮替门（`lorand` / `hirand`）。
    #[must_use]
    pub fn has_rand_gate(&self) -> bool {
        self.lorand > LORAND_DEFAULT || self.hirand < HIRAND_DEFAULT
    }

    /// ⭐ 本次触发的随机数 `rand` 是否落在本 region 的 `[lorand, hirand)` 内。
    #[must_use]
    pub fn accepts_rand(&self, rand: f32) -> bool {
        rand >= self.lorand && rand < self.hirand
    }

    /// `amp_veltrack` 标准曲线的力度 → 线性振幅（[`veltrack_gain`] 的绑定版）。
    #[must_use]
    pub fn veltrack_gain(&self, velocity: u8) -> f32 {
        veltrack_gain(velocity, self.amp_veltrack)
    }

    /// 力度 → **线性振幅**（0.0 = 静音，1.0 = 满幅）。
    #[must_use]
    pub fn velocity_gain(&self, velocity: u8) -> f32 {
        match &self.velocity_curve {
            Some(curve) => curve.amplitude(velocity),
            None => self.veltrack_gain(velocity),
        }
    }

    /// 交叉淡化增益（`xfin_*` / `xfout_*`）：0.0 = 静音，1.0 = 满幅。
    #[must_use]
    pub fn crossfade_gain(&self, query: &RegionQuery<'_>) -> f32 {
        let mut gain = 1.0f32;
        for crossfade in &self.crossfades {
            let value = match crossfade.axis {
                XfAxis::Key => query.note,
                XfAxis::Velocity => query.velocity,
                XfAxis::Cc(cc) => match query.cc {
                    Some(probe) => probe(cc),
                    None => continue,
                },
            };
            gain *= crossfade.gain_at(value);
        }
        gain
    }
}

/// 一次触发查询的条件。
pub struct RegionQuery<'q> {
    /// 触发的音符（MIDI 号 0..=127）。
    pub note: u8,
    /// 力度 0..=127。
    pub velocity: u8,
    /// MIDI 通道（1..=16）。
    pub channel: u8,
    /// 第几次触发（0-based）。轮替 `seq_length` 靠它确定性选择。
    pub occurrence: u64,
    /// 触发事件：note-on（[`RegionQuery::new`] 的缺省）或 note-off。
    pub event: TriggerEvent,
    /// **其它**音符此刻的按住数（`trigger=first` / `legato` 用）。
    pub held_notes: Option<u32>,
    /// `[sw_lokey, sw_hikey]` 范围内最后按下的音。
    pub last_keyswitch: Option<u8>,
    /// 前一次触发的演奏音符（`sw_previous` 真连奏音程门控用）。
    pub previous_note: Option<u8>,
    /// 某音此刻是否按下。
    pub keys_down: Option<&'q dyn Fn(u8) -> bool>,
    /// 某 CC 的当前值。
    pub cc: Option<&'q dyn Fn(u8) -> u8>,
}

impl<'q> RegionQuery<'q> {
    /// 最简查询：note-on，只有音符与力度，通道默认 1，轮替序号 0，门控状态未提供。
    #[must_use]
    pub fn new(note: u8, velocity: u8) -> Self {
        Self {
            note,
            velocity,
            channel: 1,
            occurrence: 0,
            event: TriggerEvent::NoteOn,
            held_notes: None,
            last_keyswitch: None,
            previous_note: None,
            keys_down: None,
            cc: None,
        }
    }

    /// note-off 查询（`trigger=release` / `release_key` 用）。
    #[must_use]
    pub fn note_off(note: u8, velocity: u8, pedal_down: bool) -> Self {
        Self::new(note, velocity).with_event(TriggerEvent::NoteOff { pedal_down })
    }

    /// 设置触发事件。
    #[must_use]
    pub fn with_event(mut self, event: TriggerEvent) -> Self {
        self.event = event;
        self
    }

    /// 设置前一次触发的演奏音符（`sw_previous` 真连奏滑音/音程采样用）。
    #[must_use]
    pub fn with_previous_note(mut self, previous_note: u8) -> Self {
        self.previous_note = Some(previous_note);
        self
    }

    /// 设置「其它音符的按住数」（`trigger=first` / `legato` 用）。
    #[must_use]
    pub fn with_held_notes(mut self, held_notes: u32) -> Self {
        self.held_notes = Some(held_notes);
        self
    }

    /// 设置轮替触发序号（确定性轮替）。
    #[must_use]
    pub fn with_occurrence(mut self, occurrence: u64) -> Self {
        self.occurrence = occurrence;
        self
    }

    /// 设置 MIDI 通道。
    #[must_use]
    pub fn with_channel(mut self, channel: u8) -> Self {
        self.channel = channel;
        self
    }

    /// 设置 keyswitch 状态。
    #[must_use]
    pub fn with_keyswitch(mut self, last: u8, keys_down: &'q dyn Fn(u8) -> bool) -> Self {
        self.last_keyswitch = Some(last);
        self.keys_down = Some(keys_down);
        self
    }

    /// 设置 CC 状态。
    #[must_use]
    pub fn with_cc(mut self, cc: &'q dyn Fn(u8) -> u8) -> Self {
        self.cc = Some(cc);
        self
    }
}

/// 一个已解析的 SFZ 乐器：region 列表 + 解析警告。
#[derive(Debug, Clone, PartialEq)]
pub struct Instrument<'a> {
    regions: Vec<Region<'a>>,
    /// `<curve>` 段定义的调制曲线（文件出现顺序，确定性；同一编号重复定义会被拒绝）。
    curves: Vec<Curve>,
    /// `<effect>` 段定义的效果器总线声明（文件出现顺序，确定性；不去重）。
    effects: Vec<Effect<'a>>,
    /// `<midi>` 段定义的 MIDI 预处理器声明（文件出现顺序，确定性；不去重、空段也登记、
    midi_sections: Vec<MidiSection<'a>>,
    /// `<control>` 段里的 `label_ccN`（按 CC 下标升序，确定性；同一下标后者覆盖前者）。
    control_cc_labels: BTreeMap<u16, Cow<'a, str>>,
    /// `<control>` 段里的 `set_ccN` 初始值（按 CC 下标升序，确定性；同一下标后者覆盖前者）。
    control_cc_defaults: BTreeMap<u16, u8>,
    /// 按音符分桶的 region 下标（加速 `region_for`，构造后只读）。
    key_buckets: Vec<Vec<u32>>,
    warnings: Vec<Warning>,
}

impl<'a> Instrument<'a> {
    /// 从 region 列表构造乐器（并建立音符索引）。
    pub(crate) fn new(
        regions: Vec<Region<'a>>,
        curves: Vec<Curve>,
        effects: Vec<Effect<'a>>,
        midi_sections: Vec<MidiSection<'a>>,
        control_cc_labels: BTreeMap<u16, Cow<'a, str>>,
        control_cc_defaults: BTreeMap<u16, u8>,
        warnings: Vec<Warning>,
    ) -> Self {
        let mut key_buckets: Vec<Vec<u32>> = vec![Vec::new(); 128];
        for (index, region) in regions.iter().enumerate() {
            if !region.trigger_by_note {
                continue;
            }
            let low = region.lokey.clamp(0, 127);
            let high = region.hikey.clamp(0, 127);
            if low > high {
                continue;
            }
            for note in low..=high {
                key_buckets[note as usize].push(index as u32);
            }
        }
        Self {
            regions,
            curves,
            effects,
            midi_sections,
            control_cc_labels,
            control_cc_defaults,
            key_buckets,
            warnings,
        }
    }

    /// 全部 region（保持文件出现顺序，确定性）。
    #[must_use]
    pub fn regions(&self) -> &[Region<'a>] {
        &self.regions
    }

    /// 按 MIDI 音符（`0..=127`）返回覆盖该音符的 region 下标切片（严格按文件出现顺序升序）。
    #[must_use]
    pub fn key_bucket_indices(&self, note: u8) -> &[u32] {
        self.key_buckets
            .get(usize::from(note))
            .map_or(&[], Vec::as_slice)
    }

    /// 将借用的解析结果提升为 `'static` 所有权，供 `SfzInstrument` 缓存免重复解析。
    #[must_use]
    pub fn into_owned(self) -> Instrument<'static> {
        Instrument {
            regions: self.regions.into_iter().map(Region::into_owned).collect(),
            curves: self.curves,
            effects: self.effects.into_iter().map(Effect::into_owned).collect(),
            midi_sections: self
                .midi_sections
                .into_iter()
                .map(MidiSection::into_owned)
                .collect(),
            control_cc_labels: self
                .control_cc_labels
                .into_iter()
                .map(|(cc, label)| (cc, Cow::Owned(label.into_owned())))
                .collect(),
            control_cc_defaults: self.control_cc_defaults,
            key_buckets: self.key_buckets,
            warnings: self.warnings,
        }
    }

    /// 文件自带移位 (a) 的**逐 region 归属**：产出 `(region 下标, 移位半音)`，
    pub fn declared_note_shifts(&self) -> impl Iterator<Item = (usize, i32)> + '_ {
        self.regions
            .iter()
            .enumerate()
            .filter(|(_, region)| region.declared_note_shift != 0)
            .map(|(index, region)| (index, region.declared_note_shift))
    }

    /// 全部 `<curve>`（保持文件出现顺序，确定性；`curve_index` 不保证升序）。
    #[must_use]
    pub fn curves(&self) -> &[Curve] {
        &self.curves
    }

    /// 按 `curve_index` 取一条**文件内定义**的曲线（线性扫描，零分配）。
    #[must_use]
    pub fn curve(&self, index: u8) -> Option<&Curve> {
        self.curves.iter().find(|curve| curve.index() == index)
    }

    /// 全部 `<effect>` 段（保持文件出现顺序，确定性；同一个 `bus` 上可以有多条）。
    #[must_use]
    pub fn effects(&self) -> &[Effect<'a>] {
        &self.effects
    }

    /// 全部 `<midi>` 段（保持文件出现顺序，确定性；段不去重、空段也在内）。
    #[must_use]
    pub fn midi_sections(&self) -> &[MidiSection<'a>] {
        &self.midi_sections
    }

    /// 文件是否声明了 ARIA 的 MIDI 预处理器。
    #[must_use]
    pub fn midi_preprocessor_declared(&self) -> bool {
        !self.midi_sections.is_empty()
            || self
                .effects
                .iter()
                .any(|effect| effect.bus() == EffectBus::Midi)
    }

    /// 求一条曲线的值：**文件内定义的优先**，否则退回 ARIA 内建曲线。
    #[must_use]
    pub fn curve_value_at(&self, index: u8, x: f32) -> Option<f32> {
        if let Some(curve) = self.curve(index) {
            return Some(curve.value_at(x));
        }
        Curve::built_in(index).map(|curve| curve.value_at(x))
    }

    /// `<control>` 段里声明的 `label_ccN` 标签表（按 CC 下标升序，确定性）。
    #[must_use]
    pub fn cc_labels(&self) -> &BTreeMap<u16, Cow<'a, str>> {
        &self.control_cc_labels
    }

    /// `<control>` 段里声明的 `set_ccN` 初始值（按 CC 下标升序，确定性）。
    #[must_use]
    pub fn cc_defaults(&self) -> &BTreeMap<u16, u8> {
        &self.control_cc_defaults
    }

    /// 取某个 CC 下标的 `set_ccN` 初始值（[`None`] 表示该 CC 没有声明初值）。
    #[must_use]
    pub fn cc_default(&self, cc: u16) -> Option<u8> {
        self.control_cc_defaults.get(&cc).copied()
    }

    /// ⭐ **把 `_curveccN` 的下标解析成一条曲线**（任务单 `#104` 的曲线解析点）。
    #[must_use]
    pub fn modulation_curve(&self, index: u8) -> Option<Curve> {
        Curve::built_in(index).or_else(|| self.curve(index).cloned())
    }

    /// 零分配计算一条已烘焙语义的调制曲线（与 `modulation_curve` + `BakedCurve::bake` 同序同限）。
    #[inline]
    fn eval_baked_modulation_curve(&self, index: u8, x: f32) -> Option<f32> {
        if let Some(curve) = Curve::built_in(index) {
            let points = curve.points();
            if points.is_empty() || points.len() > crate::modulation::MAX_BAKED_CURVE_POINTS {
                return None;
            }
            return Some(crate::curve::curve_value_at(points, x));
        }
        let curve = self.curve(index)?;
        let points = curve.points();
        if points.is_empty() || points.len() > crate::modulation::MAX_BAKED_CURVE_POINTS {
            return None;
        }
        Some(crate::curve::curve_value_at(points, x))
    }

    /// ⭐ **求某区域某 `ampeg_*` 参数在给定 CC 探针下的取值**：`base + Σ delta ×
    #[must_use]
    pub fn ampeg_value_with_cc(
        &self,
        region: &Region<'_>,
        param: AmpegParam,
        probe: Option<&dyn Fn(u8) -> u8>,
    ) -> (f32, usize) {
        let base = region.ampeg_base(param);
        let probe = some_or_return!(probe, (base, 0));
        let target = ModTarget::Ampeg(param);
        let mut value = base;
        let mut unresolved = 0usize;
        for item in region.cc_modulations() {
            if item.target != target {
                continue;
            }
            let x = crate::modulation::extended_cc_value(item.cc, probe(item.cc));
            match self.eval_baked_modulation_curve(item.curve, x) {
                Some(curve_value) => value += item.delta * curve_value,
                None => unresolved += 1,
            }
        }
        (value, unresolved)
    }

    /// ⭐ **求某区域某 `ampeg_*` 参数在给定 CC 探针 ＋ 音符力度下的取值**（任务单 `#106`）：
    #[must_use]
    pub fn ampeg_value_with_cc_and_velocity(
        &self,
        region: &Region<'_>,
        param: AmpegParam,
        velocity: u8,
        probe: Option<&dyn Fn(u8) -> u8>,
    ) -> (f32, usize) {
        let mut value = region.ampeg_base(param);
        let mut unresolved = 0usize;
        if let Some(probe) = probe {
            let target = ModTarget::Ampeg(param);
            for item in region.cc_modulations() {
                if item.target != target {
                    continue;
                }
                let x = crate::modulation::extended_cc_value(item.cc, probe(item.cc));
                match self.eval_baked_modulation_curve(item.curve, x) {
                    Some(curve_value) => value += item.delta * curve_value,
                    None => unresolved += 1,
                }
            }
        }
        if let Some(delta) = region.ampeg_vel2(param) {
            value += delta * crate::modulation::velocity_scale(velocity);
        }
        (value, unresolved)
    }

    /// ⭐ **求某区域 `amplitude` 在给定 CC 探针下的有效值**（单位 %）：
    #[must_use]
    pub fn amplitude_value_with_cc(
        &self,
        region: &Region<'_>,
        probe: &dyn Fn(u8) -> u8,
    ) -> (f32, usize) {
        let mut value = region.amplitude;
        let mut unresolved = 0usize;
        for m in region
            .cc_modulations()
            .iter()
            .filter(|m| m.target == ModTarget::Amplitude)
        {
            match self.curve_value_at(m.curve, f32::from(probe(m.cc))) {
                Some(curve_value) => value += m.delta * curve_value,
                None => unresolved += 1,
            }
        }
        (value, unresolved)
    }

    /// 「当前生效的 keyswitch」对应的 `sw_label`（ARIA 的 GUI 行为）。
    #[must_use]
    pub fn keyswitch_label(&self, last: Option<u8>) -> Option<&str> {
        self.regions.iter().find_map(|region| {
            let expected = region.sw_last?;
            if last.or(region.sw_default) != Some(expected) {
                return None;
            }
            region.labels.keyswitch_label.as_deref()
        })
    }

    /// region 数量。
    #[must_use]
    pub fn len(&self) -> usize {
        self.regions.len()
    }

    /// 是否没有任何 region。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    /// 解析期间记录的非致命警告。
    #[must_use]
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// ⚠ **语义边界（ISS-MX333DGQ-8747A3）**：本 API 返回**第一条**匹配的
    #[must_use]
    pub fn region_for(&self, note: u8, velocity: u8) -> Option<&Region<'a>> {
        self.region_for_with(RegionQuery::new(note, velocity))
    }

    /// 带完整上下文（轮替序号 / 通道 / keyswitch / CC）确定性地选择**第一条**匹配 region。
    #[must_use]
    pub fn region_for_with(&self, query: RegionQuery<'_>) -> Option<&Region<'a>> {
        self.region_for_query(&query)
    }

    /// [`Instrument::region_for_with`] 的**借用**版（同一个算法）。
    pub(crate) fn region_for_query(&self, query: &RegionQuery<'_>) -> Option<&Region<'a>> {
        let bucket = self.key_buckets.get(query.note as usize)?;

        let rand = trigger_rand(query.occurrence, query.note, query.channel);

        let mut first_match: Option<(usize, &Region<'a>)> = None;
        for (pos, &index) in bucket.iter().enumerate() {
            let region = &self.regions[index as usize];
            if region_matches(region, query) && region.accepts_rand(rand) {
                first_match = Some((pos, region));
                break;
            }
        }
        let (first_pos, first) = first_match?;
        let seq_length = first.seq_length.max(1);
        let target = (query.occurrence % u64::from(seq_length)) as u32 + 1;
        if seq_length == 1 || first.seq_position == target {
            return Some(first);
        }
        for &index in &bucket[first_pos + 1..] {
            let region = &self.regions[index as usize];
            if region.seq_position == target
                && region_matches(region, query)
                && region.accepts_rand(rand)
            {
                return Some(region);
            }
        }
        Some(first)
    }
}

/// ⭐ **一次触发的确定性随机数**（`lorand` / `hirand` 的唯一派生点）。
#[must_use]
pub fn trigger_rand(occurrence: u64, note: u8, channel: u8) -> f32 {
    let mut z = occurrence
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(u64::from(note) << 32)
        .wrapping_add(u64::from(channel) << 48)
        .wrapping_add(0xD1B5_4A32_D192_ED03);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    ((z >> 40) as f32) * (1.0 / 16_777_216.0)
}

/// ⭐ **`offset_random` 的位移算术**（唯一实现；本片）。
#[must_use]
pub fn offset_random_shift(offset_random: u32, rand: f32) -> u64 {
    if offset_random == 0 {
        return 0;
    }
    let rand = if rand.is_finite() {
        rand.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (f64::from(rand) * f64::from(offset_random)) as u64
}

/// ⭐ **`rt_decay` 的按住时长衰减乘子**（唯一实现；本片）。
#[must_use]
pub fn rt_decay_gain(rt_decay: f32, held_seconds: f32) -> f32 {
    if !rt_decay.is_finite() || rt_decay <= 0.0 {
        return 1.0;
    }
    let held = if held_seconds.is_finite() {
        held_seconds.max(0.0)
    } else {
        0.0
    };
    if held == 0.0 {
        return 1.0;
    }
    10.0f32.powf(-(rt_decay * held) / 20.0)
}

/// ⭐ **`amp_random` 的增益乘子**（唯一实现；本片）。
#[must_use]
pub fn amp_random_gain(amp_random: f32, rand: f32) -> f32 {
    if !amp_random.is_finite() || amp_random == 0.0 {
        return 1.0;
    }
    let rand = if rand.is_finite() {
        rand.clamp(0.0, 1.0)
    } else {
        0.0
    };
    10.0f32.powf(-(rand * amp_random) / 20.0)
}

/// 单个 region 是否满足查询（严格门控策略见 [`RegionQuery`]）。
fn region_matches(region: &Region<'_>, query: &RegionQuery<'_>) -> bool {
    if !region.matches_key(query.note)
        || !region.matches_velocity(query.velocity)
        || !region.matches_channel(query.channel)
    {
        return false;
    }

    if !region.trigger.responds_to(query.event) || !region.trigger.held_notes_ok(query.held_notes) {
        return false;
    }

    if !region.keyswitch_gate().previous_ok(query.previous_note) {
        return false;
    }

    if region.has_keyswitch_gate() {
        if region.sw_last.is_some() && query.last_keyswitch.is_none() && region.sw_default.is_none()
        {
            return false;
        }
        if (region.sw_down.is_some() || region.sw_up.is_some()) && query.keys_down.is_none() {
            return false;
        }
        let down = |key: u8| query.keys_down.is_some_and(|probe| probe(key));
        if !region.keyswitch_ok(query.last_keyswitch, down) {
            return false;
        }
    }

    if !region.cc_gates.is_empty() {
        let probe = some_or_return!(query.cc, false);
        if !region.cc_gates_ok(probe) {
            return false;
        }
    }

    if !region.cc_triggers.is_empty() {
        let probe = some_or_return!(query.cc, false);
        if !region.cc_triggers_ok(probe) {
            return false;
        }
    }

    true
}

/// 单个作用域的轻量 256-bit 布隆摘要（零假阴性）：
/// 在 `build_region` 的上百次缺省 opcode 探测里把绝大多数未出现键挡在 `BTreeMap` 查找之外。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ScopeMask {
    exact: [u64; 4],
    prefix2: [u64; 4],
    flags: u16,
}

impl ScopeMask {
    pub(crate) const EMPTY: Self = Self {
        exact: [0; 4],
        prefix2: [0; 4],
        flags: 0,
    };
    const FLAG_HAS_CC: u16 = 1 << 0;
    const FLAG_HAS_AMPEG_VEL2: u16 = 1 << 1;
    const FLAG_HAS_CC_GATE: u16 = 1 << 2;
    const FLAG_HAS_CC_TRIGGER: u16 = 1 << 3;
    const FLAG_HAS_EG: u16 = 1 << 4;
    const FLAG_HAS_FILEG: u16 = 1 << 5;
    const FLAG_HAS_PITCHEG: u16 = 1 << 6;
    const FLAG_HAS_AMPLFO: u16 = 1 << 7;
    const FLAG_HAS_FILLFO: u16 = 1 << 8;
    const FLAG_HAS_PITCHLFO: u16 = 1 << 9;
    const FLAG_HAS_GENERIC_LFO: u16 = 1 << 10;
    const FLAG_HAS_VELCURVE: u16 = 1 << 11;
    const FLAG_HAS_EQ: u16 = 1 << 12;
    const FLAG_HAS_XF: u16 = 1 << 13;
    const FLAG_HAS_VAR: u16 = 1 << 14;
    const FLAG_HAS_DELAY_CC: u16 = 1 << 15;

    #[inline]
    const fn exact_bits(name: &str) -> (usize, u64, usize, u64) {
        let bytes = name.as_bytes();
        let mut h1: u64 = 0xcbf29ce484222325;
        let mut h2: u64 = 0x9e3779b97f4a7c15;
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i] as u64;
            h1 ^= b;
            h1 = h1.wrapping_mul(0x100000001b3);
            h2 = h2.wrapping_mul(31).wrapping_add(b);
            i += 1;
        }
        let b1 = (h1 as usize) & 255;
        let b2 = ((h2 ^ (h2 >> 17)) as usize) & 255;
        (b1 >> 6, 1u64 << (b1 & 63), b2 >> 6, 1u64 << (b2 & 63))
    }

    #[inline]
    const fn prefix2_bit(name: &str) -> (usize, u64) {
        let bytes = name.as_bytes();
        let b0 = if bytes.is_empty() {
            0
        } else {
            bytes[0] as usize
        };
        let b1 = if bytes.len() < 2 {
            0
        } else {
            bytes[1] as usize
        };
        let idx = (b0.wrapping_mul(33) ^ b1) & 255;
        (idx >> 6, 1u64 << (idx & 63))
    }

    #[inline]
    pub(crate) fn insert(&mut self, name: &str) {
        let (w1, m1, w2, m2) = Self::exact_bits(name);
        self.exact[w1] |= m1;
        self.exact[w2] |= m2;
        let (wp, mp) = Self::prefix2_bit(name);
        self.prefix2[wp] |= mp;
        if name.contains("cc") {
            if name.starts_with("locc") || name.starts_with("hicc") {
                self.flags |= Self::FLAG_HAS_CC_GATE;
            } else if name.starts_with("on_locc")
                || name.starts_with("on_hicc")
                || name.starts_with("start_locc")
                || name.starts_with("start_hicc")
            {
                self.flags |= Self::FLAG_HAS_CC_TRIGGER;
            } else if name.starts_with("delay_cc") || name.starts_with("delay_oncc") {
                self.flags |= Self::FLAG_HAS_DELAY_CC;
            } else if !name.starts_with("xfin_")
                && !name.starts_with("xfout_")
                && !name.starts_with("label_cc")
                && !name.starts_with("set_cc")
                && !name.starts_with("var")
                && !name.starts_with("lfo")
                && !name.starts_with("eg")
                && !name.starts_with("eq")
            {
                self.flags |= Self::FLAG_HAS_CC;
            }
        }
        match name.as_bytes().first().copied().unwrap_or(0) {
            b'a' => {
                if name.starts_with("ampeg_vel2") {
                    self.flags |= Self::FLAG_HAS_AMPEG_VEL2;
                } else if name.starts_with("amplfo") {
                    self.flags |= Self::FLAG_HAS_AMPLFO;
                } else if name.starts_with("amp_velcurve_") {
                    self.flags |= Self::FLAG_HAS_VELCURVE;
                }
            }
            b'e' => {
                if name.starts_with("eg") {
                    self.flags |= Self::FLAG_HAS_EG;
                } else if name.starts_with("eq") {
                    self.flags |= Self::FLAG_HAS_EQ;
                }
            }
            b'f' => {
                if name.starts_with("fileg") {
                    self.flags |= Self::FLAG_HAS_FILEG;
                } else if name.starts_with("fillfo") {
                    self.flags |= Self::FLAG_HAS_FILLFO;
                }
            }
            b'l' if name.starts_with("lfo") => {
                self.flags |= Self::FLAG_HAS_GENERIC_LFO;
            }
            b'p' => {
                if name.starts_with("pitcheg") {
                    self.flags |= Self::FLAG_HAS_PITCHEG;
                } else if name.starts_with("pitchlfo") {
                    self.flags |= Self::FLAG_HAS_PITCHLFO;
                }
            }
            b'v' if name.starts_with("var") => {
                self.flags |= Self::FLAG_HAS_VAR;
            }
            b'x' if name.starts_with("xf") => {
                self.flags |= Self::FLAG_HAS_XF;
            }
            _ => {}
        }
    }

    #[inline]
    pub(crate) const fn union(self, other: Self) -> Self {
        Self {
            exact: [
                self.exact[0] | other.exact[0],
                self.exact[1] | other.exact[1],
                self.exact[2] | other.exact[2],
                self.exact[3] | other.exact[3],
            ],
            prefix2: [
                self.prefix2[0] | other.prefix2[0],
                self.prefix2[1] | other.prefix2[1],
                self.prefix2[2] | other.prefix2[2],
                self.prefix2[3] | other.prefix2[3],
            ],
            flags: self.flags | other.flags,
        }
    }

    #[inline]
    pub(crate) const fn may_contain_exact_bits(&self, bits: (usize, u64, usize, u64)) -> bool {
        let (w1, m1, w2, m2) = bits;
        (self.exact[w1] & m1) != 0 && (self.exact[w2] & m2) != 0
    }

    #[inline]
    pub(crate) const fn may_contain_exact(&self, name: &str) -> bool {
        self.may_contain_exact_bits(Self::exact_bits(name))
    }

    #[inline]
    pub(crate) const fn may_contain_prefix(&self, prefix: &str) -> bool {
        if prefix.len() < 2 {
            return true;
        }
        let (wp, mp) = Self::prefix2_bit(prefix);
        (self.prefix2[wp] & mp) != 0
    }

    #[inline]
    const fn has_cc_mod(&self) -> bool {
        (self.flags & Self::FLAG_HAS_CC) != 0
    }

    #[inline]
    const fn has_ampeg_vel2(&self) -> bool {
        (self.flags & Self::FLAG_HAS_AMPEG_VEL2) != 0
    }

    #[inline]
    const fn has_cc_gate(&self) -> bool {
        (self.flags & Self::FLAG_HAS_CC_GATE) != 0
    }

    #[inline]
    const fn has_cc_trigger(&self) -> bool {
        (self.flags & Self::FLAG_HAS_CC_TRIGGER) != 0
    }

    #[inline]
    pub(crate) const fn has_eg(&self) -> bool {
        (self.flags & Self::FLAG_HAS_EG) != 0
    }

    #[inline]
    const fn has_fileg(&self) -> bool {
        (self.flags & Self::FLAG_HAS_FILEG) != 0
    }

    #[inline]
    const fn has_pitcheg(&self) -> bool {
        (self.flags & Self::FLAG_HAS_PITCHEG) != 0
    }

    #[inline]
    const fn has_amplfo(&self) -> bool {
        (self.flags & Self::FLAG_HAS_AMPLFO) != 0
    }

    #[inline]
    const fn has_fillfo(&self) -> bool {
        (self.flags & Self::FLAG_HAS_FILLFO) != 0
    }

    #[inline]
    const fn has_pitchlfo(&self) -> bool {
        (self.flags & Self::FLAG_HAS_PITCHLFO) != 0
    }

    #[inline]
    const fn has_generic_lfo(&self) -> bool {
        (self.flags & Self::FLAG_HAS_GENERIC_LFO) != 0
    }

    #[inline]
    const fn has_velcurve(&self) -> bool {
        (self.flags & Self::FLAG_HAS_VELCURVE) != 0
    }

    #[inline]
    const fn has_eq(&self) -> bool {
        (self.flags & Self::FLAG_HAS_EQ) != 0
    }

    #[inline]
    const fn has_xf(&self) -> bool {
        (self.flags & Self::FLAG_HAS_XF) != 0
    }

    #[inline]
    const fn has_var(&self) -> bool {
        (self.flags & Self::FLAG_HAS_VAR) != 0
    }

    #[inline]
    const fn has_delay_cc(&self) -> bool {
        (self.flags & Self::FLAG_HAS_DELAY_CC) != 0
    }
}

/// 零依赖 FNV-1a 哈希器，供解析期内部 `consumed_opcodes` / `noted_unknown_opcodes` 集合使用。
#[derive(Default)]
pub(crate) struct FnvHasher(u64);

impl Hasher for FnvHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 {
            0xcbf2_9ce4_8422_2325
        } else {
            self.0
        };
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x1000_0000_01b3);
        }
        self.0 = h;
    }
}

pub(crate) type FnvBuildHasher = BuildHasherDefault<FnvHasher>;
pub(crate) type ConsumedSet = HashSet<Cow<'static, str>, FnvBuildHasher>;

/// 按 `region → group → master → global` 的优先级读取 opcode。
pub(crate) struct Scopes<'m, 'a> {
    pub(crate) region: &'m OpcodeMap<'a>,
    pub(crate) group: &'m OpcodeMap<'a>,
    pub(crate) master: &'m OpcodeMap<'a>,
    pub(crate) global: &'m OpcodeMap<'a>,
    pub(crate) region_mask: ScopeMask,
    pub(crate) group_mask: ScopeMask,
    pub(crate) master_mask: ScopeMask,
    pub(crate) global_mask: ScopeMask,
    pub(crate) combined_mask: ScopeMask,
    pub(crate) line: usize,
    /// ⭐ **已消费 opcode 名的登记表**（未知 opcode 告警的依据，见
    pub(crate) consumed: &'m RefCell<ConsumedSet>,
}

/// 消费登记的唯一实现（见 [`Scopes::consumed`]）：不经 `Scopes` 的
pub(crate) fn note_consumed_name(consumed: &RefCell<ConsumedSet>, name: &str) {
    let mut set = consumed.borrow_mut();
    if !set.contains(name) {
        set.insert(Cow::Owned(name.to_string()));
    }
}

/// 静态名称的零分配消费登记。
#[inline]
pub(crate) fn note_consumed_static(consumed: &RefCell<ConsumedSet>, name: &'static str) {
    let mut set = consumed.borrow_mut();
    if !set.contains(name) {
        set.insert(Cow::Borrowed(name));
    }
}

/// 在 [`OpcodeMap`] 中按前缀做 $O(\log K + M)$ 范围迭代，无匹配键时零全表扫描。
#[inline]
fn prefix_range<'m, 'a>(
    map: &'m OpcodeMap<'a>,
    prefix: &'m str,
) -> impl Iterator<Item = (&'m Cow<'a, str>, &'m Cow<'a, str>)> + 'm {
    map.prefix_range(prefix)
}

impl<'a> Scopes<'_, 'a> {
    /// 记下「这个名字本装载器认得」（消费登记；重复登记无副作用）。
    #[inline]
    pub(crate) fn note_consumed(&self, name: &str) {
        note_consumed_name(self.consumed, name);
    }

    /// 记下静态 opcode 名（零堆分配）。
    #[inline]
    pub(crate) fn note_consumed_static(&self, name: &'static str) {
        note_consumed_static(self.consumed, name);
    }

    #[inline]
    fn get_with_depth(&self, name: &'static str) -> Option<(usize, OpcodeValue<'a>)> {
        let bits = ScopeMask::exact_bits(name);
        if !self.combined_mask.may_contain_exact_bits(bits) {
            return None;
        }
        for (depth, (map, mask)) in [
            (self.region, &self.region_mask),
            (self.group, &self.group_mask),
            (self.master, &self.master_mask),
            (self.global, &self.global_mask),
        ]
        .into_iter()
        .enumerate()
        {
            if mask.may_contain_exact_bits(bits)
                && !map.is_empty()
                && let Some(value) = map.get(name)
            {
                self.note_consumed_static(name);
                return Some((depth, OpcodeValue::new(name, value.clone(), self.line)));
            }
        }
        None
    }

    #[inline]
    fn get(&self, name: &'static str) -> Option<OpcodeValue<'a>> {
        self.get_with_depth(name).map(|(_, v)| v)
    }

    /// Resolve `lokey`/`hikey`/`pitch_keycenter` respecting scope specificity:
    /// a narrower-scope `key=` (e.g. `<region> key=60`) overrides a broader-scope
    /// `lokey`/`hikey`/`pitch_keycenter` (e.g. `<master> lokey=0 hikey=127`)
    /// (`ISS-MXVT1A0T-FCC5D0`).
    #[inline]
    fn get_key_bound(
        &self,
        name: &'static str,
        key_with_depth: Option<&(usize, OpcodeValue<'a>)>,
    ) -> Option<OpcodeValue<'a>> {
        match (self.get_with_depth(name), key_with_depth) {
            (Some((spec_depth, val)), Some((key_depth, _))) if *key_depth < spec_depth => {
                let _ = val;
                None
            }
            (Some((_, val)), _) => Some(val),
            (None, _) => None,
        }
    }

    /// 只在**一个指定作用域**里读 opcode（⛔ 不沿 `region → group → master → global`
    #[inline]
    fn has_prefix(&self, prefix: &str) -> bool {
        if !self.combined_mask.may_contain_prefix(prefix) {
            return false;
        }
        for (map, mask) in [
            (self.region, &self.region_mask),
            (self.group, &self.group_mask),
            (self.master, &self.master_mask),
            (self.global, &self.global_mask),
        ] {
            if mask.may_contain_prefix(prefix) && !map.is_empty() && map.has_prefix(prefix) {
                return true;
            }
        }
        false
    }

    #[inline]
    fn get_in_scope(
        &self,
        map: &OpcodeMap<'a>,
        mask: &ScopeMask,
        name: &'static str,
    ) -> Option<OpcodeValue<'a>> {
        if !mask.may_contain_exact(name) || map.is_empty() {
            return None;
        }
        map.get(name).map(|value| {
            self.note_consumed_static(name);
            OpcodeValue::new(name, value.clone(), self.line)
        })
    }
}

/// `global_volume` / `master_volume` / `group_volume` 的规范范围（dB）。
pub const SCOPED_VOLUME_MIN_DB: f32 = -144.0;
/// 见 [`SCOPED_VOLUME_MIN_DB`]。
pub const SCOPED_VOLUME_MAX_DB: f32 = 6.0;

/// 读取一个**作用域专属**的静态音量 opcode，返回 dB（缺省 `0.0`；越界钳位并告警）。
fn read_scoped_volume(
    scopes: &Scopes<'_, '_>,
    map: &OpcodeMap<'_>,
    mask: &ScopeMask,
    opcode: &'static str,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<f32, SfzError> {
    let value = some_or_return!(scopes.get_in_scope(map, mask, opcode), Ok(0.0));
    let db = value.as_f32()?;
    if (SCOPED_VOLUME_MIN_DB..=SCOPED_VOLUME_MAX_DB).contains(&db) {
        return Ok(db);
    }
    let clamped = db.clamp(SCOPED_VOLUME_MIN_DB, SCOPED_VOLUME_MAX_DB);
    warnings.push(Warning::ClampedStaticValue {
        line,
        opcode: opcode.to_string(),
        value: format!("{db}"),
        clamped: format!("{clamped}"),
    });
    Ok(clamped)
}

/// dB → 线性振幅，口径与 [`Region::linear_gain`] 完全一致（`2 ^ (dB × log2(10) / 20)`）。
#[inline]
fn db_to_linear(db: f32) -> f32 {
    if db == 0.0 {
        return 1.0;
    }
    (f64::from(db) * std::f64::consts::LOG2_10 / 20.0).exp2() as f32
}

/// 把 `<control>` 的移位（`note_offset` + `octave_offset` × 12，单位半音）加到一个
fn shifted_key_value(value: i32, shift: i32) -> i32 {
    if value < 0 {
        value
    } else {
        value.saturating_add(shift)
    }
}

/// 把移位加到一个**写在文件里**的音高中心（`pitch_keycenter` / `fil_keycenter`）。
fn shifted_pitch_center(value: i32, shift: i32) -> i32 {
    value.saturating_add(shift)
}

/// 把移位加到一个**写在文件里**的 keyswitch 键（`u8` 家族）。
fn shifted_keyswitch(value: u8, shift: i32) -> u8 {
    (i32::from(value) + shift).clamp(0, 255) as u8
}

/// 把四个作用域归约成一个可播放的 [`Region`]。
#[derive(Debug, Clone, Copy)]
pub(crate) struct RegionShift {
    /// **施加**用的总移位 ＝ 文件自带 (a) ＋ 外部移位（解析入参）。
    pub applied: i32,
    /// 总移位里**文件自带** (a) 的那一份：只为逐 region 记进
    pub declared: i32,
}

/// 声像族静态值（`pan` / `position` / `width`）的规范值域下界（%）。
pub const PAN_FAMILY_MIN: f32 = -100.0;

/// 声像族静态值（`pan` / `position` / `width`）的规范值域上界（%）。
pub const PAN_FAMILY_MAX: f32 = 100.0;

/// 声像族**静态**值的装载期值域执法（Wang 2026-11-18 裁决）：
fn clamp_static_pan_family(
    opcode: &'static str,
    value: f32,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> f32 {
    if (PAN_FAMILY_MIN..=PAN_FAMILY_MAX).contains(&value) {
        return value;
    }
    let clamped = value.clamp(PAN_FAMILY_MIN, PAN_FAMILY_MAX);
    warnings.push(Warning::ClampedStaticValue {
        line,
        opcode: opcode.to_string(),
        value: format!("{value}"),
        clamped: format!("{clamped}"),
    });
    clamped
}

/// `effect1..4` 的取值钳制（百分比 0..=100；越界走既有的
fn clamp_effect_send(key: &str, value: f32, line: usize, warnings: &mut Vec<Warning>) -> f32 {
    if (0.0..=100.0).contains(&value) {
        return value;
    }
    let clamped = value.clamp(0.0, 100.0);
    warnings.push(Warning::ClampedStaticValue {
        line,
        opcode: key.to_string(),
        value: format!("{value}"),
        clamped: format!("{clamped}"),
    });
    clamped
}

/// `amplitude` 的装载期值域执法（ISS-MX3395J4-C1D8B0）：规范域
fn clamp_static_amplitude(value: f32, line: usize, warnings: &mut Vec<Warning>) -> f32 {
    if (AMPLITUDE_MIN_PERCENT..=AMPLITUDE_MAX_PERCENT).contains(&value) {
        return value;
    }
    let clamped = value.clamp(AMPLITUDE_MIN_PERCENT, AMPLITUDE_MAX_PERCENT);
    warnings.push(Warning::ClampedStaticValue {
        line,
        opcode: "amplitude".to_string(),
        value: format!("{value}"),
        clamped: format!("{clamped}"),
    });
    clamped
}

const VOLUME_MIN_DB: f32 = -144.0;
const VOLUME_MAX_DB: f32 = 24.0;

fn clamp_static_volume(value: f32, line: usize, warnings: &mut Vec<Warning>) -> f32 {
    if (VOLUME_MIN_DB..=VOLUME_MAX_DB).contains(&value) {
        return value;
    }
    let clamped = if value.is_finite() {
        value.clamp(VOLUME_MIN_DB, VOLUME_MAX_DB)
    } else {
        0.0
    };
    warnings.push(Warning::ClampedStaticValue {
        line,
        opcode: "volume".to_string(),
        value: format!("{value}"),
        clamped: format!("{clamped}"),
    });
    clamped
}

/// 归约一个 region。返回值第二元是归约期的非致命降级记录（调制深度
/// `effect1..4` 的 opcode 名（`scopes.get` 要 `&'static str`）。
const EQ_FREQ_KEYS: [&str; 3] = ["eq1_freq", "eq2_freq", "eq3_freq"];
/// `eq1_type` / `eq2_type` / `eq3_type` 的静态键。
const EQ_TYPE_KEYS: [&str; 3] = ["eq1_type", "eq2_type", "eq3_type"];
/// `eq1_mode` / `eq2_mode` / `eq3_mode` 的静态键。
const EQ_MODE_KEYS: [&str; 3] = ["eq1_mode", "eq2_mode", "eq3_mode"];
/// `eq1_bw` / `eq2_bw` / `eq3_bw` 的静态键。
const EQ_BW_KEYS: [&str; 3] = ["eq1_bw", "eq2_bw", "eq3_bw"];
/// `eq1_gain` / `eq2_gain` / `eq3_gain` 的静态键。
const EQ_GAIN_KEYS: [&str; 3] = ["eq1_gain", "eq2_gain", "eq3_gain"];
/// `eq1_vel2freq` / `eq2_vel2freq` / `eq3_vel2freq` 的静态键。
const EQ_VEL2FREQ_KEYS: [&str; 3] = ["eq1_vel2freq", "eq2_vel2freq", "eq3_vel2freq"];
/// `eq1_vel2gain` / `eq2_vel2gain` / `eq3_vel2gain` 的静态键。
const EQ_VEL2GAIN_KEYS: [&str; 3] = ["eq1_vel2gain", "eq2_vel2gain", "eq3_vel2gain"];

/// 读一个静态 EQ 浮点（缺失 ⇒ `None`；出现但越界 ⇒ 响亮 `FloatOutOfRange`）。
fn read_eq_static(
    scopes: &Scopes<'_, '_>,
    key: &'static str,
    min: f32,
    max: f32,
) -> Result<Option<f32>, SfzError> {
    let value = some_or_return!(scopes.get(key), Ok(None));
    let parsed = value.as_f32()?;
    if !(min..=max).contains(&parsed) {
        return Err(SfzError::FloatOutOfRange {
            line: scopes.line,
            opcode: key.to_string(),
            value: parsed,
            min,
            max,
        });
    }
    Ok(Some(parsed))
}

/// 读一个 `eqN_<param>_onccN`（或 `eqN_<param>ccN` 别名）的 CC 调制。
fn eq_cc_prefix(band: usize, param: &str) -> Option<&'static str> {
    match (band, param) {
        (0, "freq") => Some("eq1_freq"),
        (0, "gain") => Some("eq1_gain"),
        (0, "bw") => Some("eq1_bw"),
        (1, "freq") => Some("eq2_freq"),
        (1, "gain") => Some("eq2_gain"),
        (1, "bw") => Some("eq2_bw"),
        (2, "freq") => Some("eq3_freq"),
        (2, "gain") => Some("eq3_gain"),
        (2, "bw") => Some("eq3_bw"),
        _ => None,
    }
}

fn read_eq_cc_delta(
    scopes: &Scopes<'_, '_>,
    band: usize,
    param: &str,
    min: f32,
    max: f32,
) -> Result<Option<EqCcDelta>, SfzError> {
    let prefix_owned;
    let prefix: &str = match eq_cc_prefix(band, param) {
        Some(static_prefix) => static_prefix,
        None => {
            prefix_owned = format!("eq{}_{}", band + 1, param);
            &prefix_owned
        }
    };
    for map in [scopes.region, scopes.group, scopes.master, scopes.global] {
        for (name, raw) in prefix_range(map, prefix) {
            let name = name.as_ref();
            let rest = some_or_continue!(name.strip_prefix(prefix));
            let cc_text = some_or_continue!(
                rest.strip_prefix("_oncc")
                    .or_else(|| rest.strip_prefix("cc"))
            );
            let cc = ok_or_continue!(cc_text.parse::<u8>());
            if cc > 127 {
                continue;
            }
            scopes.note_consumed(name);
            let parsed = OpcodeValue::new(name, raw.clone(), scopes.line).as_f32()?;
            if !(min..=max).contains(&parsed) {
                return Err(SfzError::FloatOutOfRange {
                    line: scopes.line,
                    opcode: name.to_string(),
                    value: parsed,
                    min,
                    max,
                });
            }
            return Ok(Some(EqCcDelta { cc, amount: parsed }));
        }
    }
    Ok(None)
}

/// 读一段 EQ 的字符串枚举参数（`eqN_type` / `eqN_mode`）。
fn read_eq_option<T: Copy>(
    scopes: &Scopes<'_, '_>,
    key: &'static str,
    options: &[(&str, T)],
    allowed: &'static str,
    default: T,
) -> Result<T, SfzError> {
    match scopes.get(key) {
        Some(value) => value.as_option(options, allowed),
        None => Ok(default),
    }
}

/// ⭐ **ARIA EQ 三段归约**（`eq1_*` / `eq2_*` / `eq3_*`）。
fn read_eq_bands(scopes: &Scopes<'_, '_>) -> Result<[EqBand; 3], SfzError> {
    if !scopes.combined_mask.has_eq() {
        return Ok(EQ_BAND_DEFAULTS);
    }
    let mut bands = EQ_BAND_DEFAULTS;
    for band in 0..3 {
        let kind = read_eq_option(
            scopes,
            EQ_TYPE_KEYS[band],
            EqBandType::OPTIONS,
            EqBandType::ALLOWED,
            EqBandType::Peak,
        )?;
        let mode = read_eq_option(
            scopes,
            EQ_MODE_KEYS[band],
            EqFreqMode::OPTIONS,
            EqFreqMode::ALLOWED,
            EqFreqMode::Hz,
        )?;
        let freq = read_eq_static(scopes, EQ_FREQ_KEYS[band], 0.0, 30_000.0)?
            .unwrap_or(bands[band].freq_hz);
        let bw =
            read_eq_static(scopes, EQ_BW_KEYS[band], 0.001, 4.0)?.unwrap_or(bands[band].bw_octaves);
        let gain =
            read_eq_static(scopes, EQ_GAIN_KEYS[band], -96.0, 24.0)?.unwrap_or(bands[band].gain_db);
        let freq_vel2 =
            read_eq_static(scopes, EQ_VEL2FREQ_KEYS[band], -30_000.0, 30_000.0)?.unwrap_or(0.0);
        let gain_vel2 = read_eq_static(scopes, EQ_VEL2GAIN_KEYS[band], -96.0, 24.0)?.unwrap_or(0.0);
        bands[band] = EqBand {
            kind,
            mode,
            freq_hz: freq,
            bw_octaves: bw,
            gain_db: gain,
            freq_oncc: read_eq_cc_delta(scopes, band, "freq", -30_000.0, 30_000.0)?,
            bw_oncc: read_eq_cc_delta(scopes, band, "bw", -4.0, 4.0)?,
            gain_oncc: read_eq_cc_delta(scopes, band, "gain", -96.0, 24.0)?,
            freq_vel2,
            gain_vel2,
        };
    }
    Ok(bands)
}

const EFFECT_SEND_KEYS: [&str; 4] = ["effect1", "effect2", "effect3", "effect4"];

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_region<'a>(
    region_map: &OpcodeMap<'a>,
    group_map: &OpcodeMap<'a>,
    master_map: &OpcodeMap<'a>,
    global_map: &OpcodeMap<'a>,
    region_mask: ScopeMask,
    group_mask: ScopeMask,
    master_mask: ScopeMask,
    global_mask: ScopeMask,
    consumed: &RefCell<ConsumedSet>,
    default_path: Option<Cow<'a, str>>,
    shift: RegionShift,
    line: usize,
) -> Result<(Option<Region<'a>>, Vec<Warning>), SfzError> {
    let note_shift = shift.applied;
    let combined_mask = region_mask
        .union(group_mask)
        .union(master_mask)
        .union(global_mask);
    let scopes = Scopes {
        region: region_map,
        group: group_map,
        master: master_map,
        global: global_map,
        region_mask,
        group_mask,
        master_mask,
        global_mask,
        combined_mask,
        line,
        consumed,
    };
    let mut warnings: Vec<Warning> = Vec::new();

    let sample_value = some_or_return!(scopes.get("sample"), Ok((None, warnings)));
    if sample_value.as_str().is_empty() {
        return Ok((None, warnings));
    }
    let sample = sample_value.value;

    let trigger = match scopes.get("trigger") {
        Some(value) => value.as_option(Trigger::OPTIONS, Trigger::ALLOWED)?,
        None => Trigger::Attack,
    };

    let off_mode = match scopes.get("off_mode") {
        Some(value) => value.as_option(OffMode::OPTIONS, OffMode::ALLOWED)?,
        None => OffMode::Fast,
    };
    let off_time = match scopes.get("off_time") {
        Some(value) => {
            let seconds = value.as_f32()?;
            if seconds < 0.0 {
                return Err(SfzError::InvalidDuration {
                    line,
                    opcode: "off_time".to_string(),
                    value: seconds,
                });
            }
            Some(seconds)
        }
        None => None,
    };
    let off_curve = match scopes.get("off_curve") {
        Some(value) => {
            let curve = value.as_int(-2, 10)? as i32;
            if !matches!(curve, -2 | -1 | 0 | 1 | 2 | 10) {
                return Err(SfzError::InvalidOption {
                    line,
                    opcode: "off_curve".to_string(),
                    value: value.as_str().to_string(),
                    allowed: "-2,-1,0,1,2,10",
                });
            }
            Some(curve)
        }
        None => None,
    };
    let off_shape = match scopes.get("off_shape") {
        Some(value) => Some(value.as_f32()?),
        None => None,
    };
    let delay = match scopes.get("delay") {
        Some(value) => {
            let seconds = value.as_f32()?;
            if !(0.0..=100.0).contains(&seconds) {
                return Err(SfzError::FloatOutOfRange {
                    line,
                    opcode: "delay".to_string(),
                    value: seconds,
                    min: 0.0,
                    max: 100.0,
                });
            }
            seconds
        }
        None => 0.0,
    };
    let delay_ccs = read_delay_ccs(&scopes, line)?;

    let rt_decay = match scopes.get("rt_decay") {
        Some(value) => {
            let db = value.as_f32()?;
            if !(0.0..=RT_DECAY_MAX_DB).contains(&db) {
                return Err(SfzError::FloatOutOfRange {
                    line,
                    opcode: "rt_decay".to_string(),
                    value: db,
                    min: 0.0,
                    max: RT_DECAY_MAX_DB,
                });
            }
            db
        }
        None => 0.0,
    };

    let (amp_veltrack, amp_veltrack_default_applied) = match scopes.get("amp_veltrack") {
        Some(value) => {
            let tracked = value.as_f32()?;
            if !(AMP_VELTRACK_MIN..=AMP_VELTRACK_MAX).contains(&tracked) {
                return Err(SfzError::FloatOutOfRange {
                    line,
                    opcode: "amp_veltrack".to_string(),
                    value: tracked,
                    min: AMP_VELTRACK_MIN,
                    max: AMP_VELTRACK_MAX,
                });
            }
            (tracked, false)
        }
        None => (AMP_VELTRACK_DEFAULT, true),
    };
    let velocity_curve = read_velocity_curve(&scopes, line)?;

    let amp_keytrack = match scopes.get("amp_keytrack") {
        Some(value) => {
            let tracked = value.as_f32()?;
            if !(AMP_KEYTRACK_MIN..=AMP_KEYTRACK_MAX).contains(&tracked) {
                return Err(SfzError::FloatOutOfRange {
                    line,
                    opcode: "amp_keytrack".to_string(),
                    value: tracked,
                    min: AMP_KEYTRACK_MIN,
                    max: AMP_KEYTRACK_MAX,
                });
            }
            tracked
        }
        None => AMP_KEYTRACK_DEFAULT,
    };
    let amp_keycenter = read_i32(&scopes, "amp_keycenter", 0, 127, AMP_KEYCENTER_DEFAULT)?;

    let key_with_depth = scopes.get_with_depth("key");
    let key_value = key_with_depth.as_ref().map(|(_, v)| v.clone());
    let key = match &key_value {
        Some(value) => Some(value.as_note(-1, 127)?),
        None => None,
    };
    let trigger_by_note = key != Some(-1);
    let derived = key
        .filter(|value| *value >= 0)
        .map(|value| shifted_key_value(value, note_shift));
    let lokey = match scopes.get_key_bound("lokey", key_with_depth.as_ref()) {
        Some(value) => shifted_key_value(value.as_note(-1, 127)?, note_shift),
        None => derived.unwrap_or(0),
    };
    let hikey = match scopes.get_key_bound("hikey", key_with_depth.as_ref()) {
        Some(value) => shifted_key_value(value.as_note(-1, 127)?, note_shift),
        None => derived.unwrap_or(127),
    };
    let keycenter_value = scopes.get_key_bound("pitch_keycenter", key_with_depth.as_ref());
    let pitch_keycenter = match &keycenter_value {
        Some(value) => shifted_pitch_center(value.as_note(-127, 127)?, note_shift),
        None => derived.unwrap_or(60),
    };
    let pitch_keycenter_spelling = match (&keycenter_value, &key_value) {
        (Some(value), _) => KeycenterSpelling::of(value),
        (None, Some(value)) => KeycenterSpelling::of(value),
        (None, None) => KeycenterSpelling::Default,
    };

    let lovel = read_u8(&scopes, "lovel", 0, 127, 0)?;
    let hivel = read_u8(&scopes, "hivel", 0, 127, 127)?;
    let lochan = read_u8(&scopes, "lochan", 1, 16, 1)?;
    let hichan = read_u8(&scopes, "hichan", 1, 16, 16)?;

    let loop_start = read_u32(&scopes, "loop_start", Some("loopstart"), 0)?;
    let loop_end = read_u32(&scopes, "loop_end", Some("loopend"), 0)?;
    let loop_mode = match scopes.get("loop_mode").or_else(|| scopes.get("loopmode")) {
        Some(value) => value.as_option(LoopMode::OPTIONS, LoopMode::ALLOWED)?,
        None => LoopMode::NoLoop,
    };
    let loop_count = read_u32(&scopes, "loop_count", Some("loopcount"), 0)?;
    let count = match scopes.get("count") {
        Some(value) => Some(value.as_int(1, i64::from(u32::MAX))? as u32),
        None => None,
    };
    let loop_crossfade = read_seconds(&scopes, "loop_crossfade", Some("loopcrossfade"), 0.0)?;

    let ampeg_attack = read_ampeg_time(&scopes, "ampeg_attack", AMPEG_TIME_DEFAULT_SECONDS)?;
    let ampeg_hold = read_ampeg_time(&scopes, "ampeg_hold", AMPEG_TIME_DEFAULT_SECONDS)?;
    let ampeg_decay = read_ampeg_time(&scopes, "ampeg_decay", AMPEG_TIME_DEFAULT_SECONDS)?;
    let ampeg_sustain =
        read_ampeg_sustain(&scopes, "ampeg_sustain", AMPEG_SUSTAIN_DEFAULT_PERCENT)?;
    let ampeg_release = read_ampeg_time(&scopes, "ampeg_release", AMPEG_RELEASE_DEFAULT_SECONDS)?;
    let ampeg_delay = read_ampeg_time(&scopes, "ampeg_delay", AMPEG_TIME_DEFAULT_SECONDS)?;
    let ampeg_start = read_ampeg_sustain(&scopes, "ampeg_start", AMPEG_START_DEFAULT_PERCENT)?;
    let ampeg_dynamic = match scopes.get("ampeg_dynamic") {
        Some(value) => value.as_int(0, 1)? == 1,
        None => false,
    };
    let var_mods = read_variable_mods(&scopes, line, &mut warnings)?;
    let cc_mods = read_cc_mods(&scopes, line, &mut warnings)?;
    let ampeg_vel2 = read_ampeg_vel2_mods(&scopes, line, &mut warnings)?;

    let offset = read_u32(&scopes, "offset", None, 0)?;
    let offset_random = read_u32(&scopes, "offset_random", None, 0)?;
    let end = match scopes.get("end") {
        Some(value) => match value.as_int(-1, i64::from(u32::MAX))? {
            -1 => SampleEnd::Silent,
            end => SampleEnd::Inclusive(end as u32),
        },
        None => SampleEnd::Unspecified,
    };
    let direction = match scopes.get("direction") {
        Some(value) => value.as_option(PlayDirection::OPTIONS, PlayDirection::ALLOWED)?,
        None => PlayDirection::Forward,
    };

    let tune = read_i32_alias(
        &scopes,
        "tune",
        I32Range::new(-100, 100),
        "pitch",
        I32Range::new(-2400, 2400),
        0,
    )?;
    let transpose = read_i32(&scopes, "transpose", -127, 127, 0)?;
    let pitch_keytrack = read_i32(
        &scopes,
        "pitch_keytrack",
        -1200,
        1200,
        PITCH_KEYTRACK_DEFAULT,
    )?;
    let fil_type = match scopes.get("fil_type") {
        Some(value) => value.as_option(FilterType::OPTIONS, FilterType::ALLOWED)?,
        None => FIL_TYPE_DEFAULT,
    };
    let cutoff = match scopes.get("cutoff") {
        Some(value) => {
            let hz = value.as_f32()?;
            if hz < 0.0 {
                return Err(SfzError::FloatOutOfRange {
                    line,
                    opcode: "cutoff".to_string(),
                    value: hz,
                    min: 0.0,
                    max: f32::MAX,
                });
            }
            if hz == 0.0 {
                warnings.push(Warning::ZeroCutoffBypassesFilter {
                    line,
                    opcode: "cutoff".to_string(),
                });
            }
            Some(hz)
        }
        None => None,
    };
    let resonance = match scopes.get("resonance") {
        Some(value) => {
            let db = value.as_f32()?;
            if !(RESONANCE_MIN_DB..=RESONANCE_MAX_DB).contains(&db) {
                return Err(SfzError::FloatOutOfRange {
                    line,
                    opcode: "resonance".to_string(),
                    value: db,
                    min: RESONANCE_MIN_DB,
                    max: RESONANCE_MAX_DB,
                });
            }
            db
        }
        None => RESONANCE_DEFAULT_DB,
    };
    let fil_gain = read_filter_gain(&scopes, "fil_gain", line, &mut warnings)?;
    let fil_keytrack = read_i32(
        &scopes,
        "fil_keytrack",
        i64::from(FIL_KEYTRACK_MIN),
        i64::from(FIL_KEYTRACK_MAX),
        FIL_KEYTRACK_DEFAULT,
    )?;
    let fil_keycenter = match scopes.get("fil_keycenter") {
        Some(value) => shifted_pitch_center(value.as_note(0, 127)?, note_shift),
        None => FIL_KEYCENTER_DEFAULT,
    };
    let fil_veltrack = read_i32(
        &scopes,
        "fil_veltrack",
        i64::from(FIL_VELTRACK_MIN),
        i64::from(FIL_VELTRACK_MAX),
        FIL_VELTRACK_DEFAULT,
    )?;
    let fil2_type = match scopes.get("fil2_type") {
        Some(value) => value.as_option(FilterType::OPTIONS, FilterType::ALLOWED)?,
        None => FIL_TYPE_DEFAULT,
    };
    let cutoff2 = match scopes.get("cutoff2") {
        Some(value) => {
            let hz = value.as_f32()?;
            if hz < 0.0 {
                return Err(SfzError::FloatOutOfRange {
                    line,
                    opcode: "cutoff2".to_string(),
                    value: hz,
                    min: 0.0,
                    max: f32::MAX,
                });
            }
            if hz == 0.0 {
                warnings.push(Warning::ZeroCutoffBypassesFilter {
                    line,
                    opcode: "cutoff2".to_string(),
                });
            }
            Some(hz)
        }
        None => None,
    };
    let resonance2 = match scopes.get("resonance2") {
        Some(value) => {
            let db = value.as_f32()?;
            if !(RESONANCE_MIN_DB..=RESONANCE_MAX_DB).contains(&db) {
                return Err(SfzError::FloatOutOfRange {
                    line,
                    opcode: "resonance2".to_string(),
                    value: db,
                    min: RESONANCE_MIN_DB,
                    max: RESONANCE_MAX_DB,
                });
            }
            db
        }
        None => RESONANCE_DEFAULT_DB,
    };
    let fil2_keytrack = read_i32(
        &scopes,
        "fil2_keytrack",
        i64::from(FIL_KEYTRACK_MIN),
        i64::from(FIL_KEYTRACK_MAX),
        FIL_KEYTRACK_DEFAULT,
    )?;
    let fil2_keycenter = match scopes.get("fil2_keycenter") {
        Some(value) => shifted_pitch_center(value.as_note(0, 127)?, note_shift),
        None => FIL_KEYCENTER_DEFAULT,
    };
    let fil2_veltrack = read_i32(
        &scopes,
        "fil2_veltrack",
        i64::from(FIL_VELTRACK_MIN),
        i64::from(FIL_VELTRACK_MAX),
        FIL_VELTRACK_DEFAULT,
    )?;
    let fil2_gain = read_filter_gain(&scopes, "fil2_gain", line, &mut warnings)?;
    warn_unused_filter_gain(
        &mut warnings,
        line,
        "fil_gain",
        fil_gain,
        "fil_type",
        fil_type,
        "cutoff",
        cutoff,
    );
    warn_unused_filter_gain(
        &mut warnings,
        line,
        "fil2_gain",
        fil2_gain,
        "fil2_type",
        fil2_type,
        "cutoff2",
        cutoff2,
    );
    let fileg = read_eg(&scopes, "fileg", line, &mut warnings, &cc_mods)?;
    let pitcheg = read_eg(&scopes, "pitcheg", line, &mut warnings, &cc_mods)?;
    let amplfo = read_v1_lfo(
        &scopes,
        "amplfo",
        LFO_AMP_DEPTH_RANGE.0,
        LFO_AMP_DEPTH_RANGE.1,
        line,
        &mut warnings,
    )?;
    let fillfo = read_v1_lfo(
        &scopes,
        "fillfo",
        LFO_CENTS_DEPTH_RANGE.0,
        LFO_CENTS_DEPTH_RANGE.1,
        line,
        &mut warnings,
    )?;
    let pitchlfo = read_v1_lfo(
        &scopes,
        "pitchlfo",
        LFO_CENTS_DEPTH_RANGE.0,
        LFO_CENTS_DEPTH_RANGE.1,
        line,
        &mut warnings,
    )?;
    let lfos = read_generic_lfos(&scopes, line, &mut warnings)?;
    // Sign discipline (T-FIX-2021038): bend_up<0 / bend_down>0 silently
    // inverted the wheel; spec ranges are 0..=9600 / -9600..=0.
    let bend_up = read_i32(
        &scopes,
        "bend_up",
        0,
        i64::from(BEND_RANGE_MAX_CENTS),
        BEND_UP_DEFAULT_CENTS,
    )?;
    let bend_down = read_i32(
        &scopes,
        "bend_down",
        -i64::from(BEND_RANGE_MAX_CENTS),
        0,
        BEND_DOWN_DEFAULT_CENTS,
    )?;
    let volume = match scopes.get("volume").or_else(|| scopes.get("gain")) {
        Some(value) => clamp_static_volume(value.as_f32()?, line, &mut warnings),
        None => 0.0,
    };
    let global_volume_db = read_scoped_volume(
        &scopes,
        scopes.global,
        &scopes.global_mask,
        "global_volume",
        line,
        &mut warnings,
    )?;
    let master_volume_db = read_scoped_volume(
        &scopes,
        scopes.master,
        &scopes.master_mask,
        "master_volume",
        line,
        &mut warnings,
    )?;
    let group_volume_db = read_scoped_volume(
        &scopes,
        scopes.group,
        &scopes.group_mask,
        "group_volume",
        line,
        &mut warnings,
    )?;
    let scope_gain = db_to_linear(global_volume_db)
        * db_to_linear(master_volume_db)
        * db_to_linear(group_volume_db);
    let amp_random = match scopes.get("amp_random") {
        Some(value) => {
            let db = value.as_f32()?;
            if !(AMP_RANDOM_MIN_DB..=AMP_RANDOM_MAX_DB).contains(&db) {
                return Err(SfzError::FloatOutOfRange {
                    line,
                    opcode: "amp_random".to_string(),
                    value: db,
                    min: AMP_RANDOM_MIN_DB,
                    max: AMP_RANDOM_MAX_DB,
                });
            }
            if db < 0.0 {
                // Spec range is 0..=24; negative values exist in real
                // corpus files, so clamp to 0 with a warning instead of
                // silently boosting (T-FIX-2021038).
                warnings.push(Warning::ClampedStaticValue {
                    line,
                    opcode: "amp_random".to_string(),
                    value: format!("{db}"),
                    clamped: "0".to_string(),
                });
                0.0
            } else {
                db
            }
        }
        None => 0.0,
    };
    let amplitude = match scopes.get("amplitude") {
        Some(value) => clamp_static_amplitude(value.as_f32()?, line, &mut warnings),
        None => AMPLITUDE_DEFAULT_PERCENT,
    };
    let pan = match scopes.get("pan") {
        Some(value) => clamp_static_pan_family("pan", value.as_f32()?, line, &mut warnings),
        None => 0.0,
    };
    let position = match scopes.get("position") {
        Some(value) => clamp_static_pan_family("position", value.as_f32()?, line, &mut warnings),
        None => 0.0,
    };
    let mut effect_sends = [0.0f32; 4];
    for (key, slot) in EFFECT_SEND_KEYS
        .iter()
        .copied()
        .zip(effect_sends.iter_mut())
    {
        if let Some(value) = scopes.get(key) {
            *slot = clamp_effect_send(key, value.as_f32()?, line, &mut warnings);
        }
    }

    let width = match scopes.get("width") {
        Some(value) => clamp_static_pan_family("width", value.as_f32()?, line, &mut warnings),
        None => 100.0,
    };

    let seq_position = read_u32(&scopes, "seq_position", None, 1)?;
    let seq_length = read_u32(&scopes, "seq_length", None, 1)?;
    let lorand = read_rand_bound(&scopes, "lorand", LORAND_DEFAULT)?;
    let hirand = read_rand_bound(&scopes, "hirand", HIRAND_DEFAULT)?;
    let group = read_u32(&scopes, "group", Some("polyphony_group"), 0)?;
    let off_by = read_u32(&scopes, "off_by", Some("offby"), 0)?;

    let note_polyphony = read_note_polyphony(&scopes)?;

    let polyphony = read_polyphony(&scopes)?;

    let sw_last = match scopes.get("sw_last") {
        Some(value) => Some(shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift)),
        None => None,
    };
    let sw_default = match scopes.get("sw_default") {
        Some(value) => Some(shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift)),
        None => None,
    };
    let sw_lokey = match scopes.get("sw_lokey") {
        Some(value) => shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift),
        None => 0,
    };
    let sw_hikey = match scopes.get("sw_hikey") {
        Some(value) => shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift),
        None => 127,
    };
    let sw_down = match scopes.get("sw_down") {
        Some(value) => Some(shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift)),
        None => None,
    };
    let sw_up = match scopes.get("sw_up") {
        Some(value) => Some(shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift)),
        None => None,
    };
    let sw_previous = match scopes.get("sw_previous") {
        Some(value) => Some(shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift)),
        None => None,
    };

    let cc_gates = collect_cc_intervals(&scopes, line, parse_cc_gate_name, false)?;

    let cc_triggers = collect_cc_intervals(&scopes, line, parse_on_cc_trigger_name, true)?;

    let pitch_eg = crate::pitch_eg::read_pitch_eg(&scopes, &mut warnings)?;

    let eq = read_eq_bands(&scopes)?;

    let crossfades = read_crossfades(&scopes, line)?;

    let labels = read_labels(&scopes, line)?;

    Ok((
        Some(Region {
            sample,
            line,
            effect_sends,
            default_path: default_path.filter(|path| !path.is_empty()),
            lokey,
            hikey,
            pitch_keycenter,
            pitch_keycenter_spelling,
            declared_note_shift: shift.declared,
            trigger_by_note,
            trigger,
            off_mode,
            off_time,
            off_curve,
            off_shape,
            delay,
            delay_ccs,
            rt_decay,
            lovel,
            hivel,
            lochan,
            hichan,
            amp_veltrack,
            amp_veltrack_default_applied,
            velocity_curve,
            amp_keytrack,
            amp_keycenter,
            loop_start,
            loop_end,
            loop_mode,
            loop_count,
            count,
            loop_crossfade,
            offset_random,
            ampeg_attack,
            ampeg_hold,
            ampeg_decay,
            ampeg_sustain,
            ampeg_release,
            ampeg_delay,
            ampeg_start,
            ampeg_dynamic,
            var_mods,
            cc_mods,
            ampeg_vel2,
            fileg,
            pitcheg,
            amplfo,
            fillfo,
            pitchlfo,
            lfos,
            pitch_eg,
            offset,
            end,
            direction,
            tune,
            transpose,
            pitch_keytrack,
            fil_type,
            cutoff,
            resonance,
            fil_gain,
            fil_keytrack,
            fil_keycenter,
            fil_veltrack,
            fil2_type,
            cutoff2,
            resonance2,
            fil2_keytrack,
            fil2_keycenter,
            fil2_veltrack,
            fil2_gain,
            eq,
            bend_up,
            bend_down,
            volume,
            scope_gain,
            amp_random,
            amplitude,
            pan,
            position,
            width,
            seq_position,
            seq_length,
            lorand,
            hirand,
            group,
            off_by,
            note_polyphony,
            polyphony,
            sw_last,
            sw_default,
            sw_lokey,
            sw_hikey,
            sw_down,
            sw_up,
            sw_previous,
            cc_gates,
            cc_triggers,
            crossfades,
            labels,
            source_line: line,
        }),
        warnings,
    ))
}

/// 单个 `<region>` 仅覆盖以下常见局部 opcode 时，可复用 `<group>/<master>/<global>` 预构建模板，
/// 按 `region_map` 里的实际键做局部增量修补（其余复杂/未知 opcode 回退至完整 `build_region`）。
#[inline]
pub(crate) fn is_fast_patchable_region_opcode(name: &str) -> bool {
    matches!(
        name,
        "sample"
            | "key"
            | "lokey"
            | "hikey"
            | "pitch_keycenter"
            | "lovel"
            | "hivel"
            | "lochan"
            | "hichan"
            | "tune"
            | "pitch"
            | "transpose"
            | "pitch_keytrack"
            | "volume"
            | "gain"
            | "amplitude"
            | "pan"
            | "position"
            | "width"
            | "loop_start"
            | "loopstart"
            | "loop_end"
            | "loopend"
            | "loop_mode"
            | "loopmode"
            | "loop_count"
            | "loopcount"
            | "count"
            | "loop_crossfade"
            | "loopcrossfade"
            | "offset"
            | "offset_random"
            | "end"
            | "direction"
            | "seq_position"
            | "seq_length"
            | "lorand"
            | "hirand"
            | "group"
            | "polyphony_group"
            | "off_by"
            | "offby"
            | "amp_veltrack"
            | "amp_keytrack"
            | "amp_keycenter"
            | "rt_decay"
            | "delay"
            | "sw_last"
            | "sw_default"
            | "sw_lokey"
            | "sw_hikey"
            | "sw_down"
            | "sw_up"
            | "sw_previous"
            | "trigger"
            | "off_mode"
            | "off_time"
            | "off_curve"
            | "off_shape"
    )
}

/// 为当前 `<group>/<master>/<global>` 继承链构建一次可复用的 [`Region`] 模板。
/// 仅在继承链无错误且无告警时返回 `Some`；否则由调用方回退至完整 [`build_region`]。
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_inherited_template<'a>(
    group_map: &OpcodeMap<'a>,
    master_map: &OpcodeMap<'a>,
    global_map: &OpcodeMap<'a>,
    group_mask: ScopeMask,
    master_mask: ScopeMask,
    global_mask: ScopeMask,
    consumed: &RefCell<ConsumedSet>,
    default_path: Option<Cow<'a, str>>,
    shift: RegionShift,
    line: usize,
) -> Option<Box<Region<'a>>> {
    let mut placeholder_region = OpcodeMap::new();
    let _ = placeholder_region.insert_with_limit(
        Cow::Borrowed("sample"),
        Cow::Borrowed("__yeban_template_placeholder__"),
        1,
    );
    let mut placeholder_mask = ScopeMask::EMPTY;
    placeholder_mask.insert("sample");
    match build_region(
        &placeholder_region,
        group_map,
        master_map,
        global_map,
        placeholder_mask,
        group_mask,
        master_mask,
        global_mask,
        consumed,
        default_path,
        shift,
        line,
    ) {
        Ok((Some(region), warnings)) if warnings.is_empty() => Some(Box::new(region)),
        _ => None,
    }
}

/// 基于已预解析的 `<group>/<master>/<global>` 模板，只对 `region_map` 中实际出现的局部 opcode
/// 做增量修补。前置条件：`region_map` 的全部键均满足 [`is_fast_patchable_region_opcode`]。
#[allow(clippy::too_many_arguments)]
pub(crate) fn patch_region_from_template<'a>(
    template: &Region<'a>,
    region_map: &OpcodeMap<'a>,
    group_map: &OpcodeMap<'a>,
    master_map: &OpcodeMap<'a>,
    global_map: &OpcodeMap<'a>,
    region_mask: ScopeMask,
    group_mask: ScopeMask,
    master_mask: ScopeMask,
    global_mask: ScopeMask,
    consumed: &RefCell<ConsumedSet>,
    shift: RegionShift,
    line: usize,
) -> Result<(Option<Region<'a>>, Vec<Warning>), SfzError> {
    let note_shift = shift.applied;
    let combined_mask = region_mask
        .union(group_mask)
        .union(master_mask)
        .union(global_mask);
    let scopes = Scopes {
        region: region_map,
        group: group_map,
        master: master_map,
        global: global_map,
        region_mask,
        group_mask,
        master_mask,
        global_mask,
        combined_mask,
        line,
        consumed,
    };
    let mut warnings: Vec<Warning> = Vec::new();

    let sample_value = some_or_return!(scopes.get("sample"), Ok((None, warnings)));
    if sample_value.as_str().is_empty() {
        return Ok((None, warnings));
    }

    let mut out = template.clone();
    out.sample = sample_value.value;
    out.line = line;
    out.source_line = line;

    let mut key_group_dirty = false;
    let mut tune_dirty = false;
    let mut volume_dirty = false;
    let mut loop_start_dirty = false;
    let mut loop_end_dirty = false;
    let mut loop_mode_dirty = false;
    let mut loop_count_dirty = false;
    let mut loop_crossfade_dirty = false;
    let mut group_dirty = false;
    let mut off_by_dirty = false;

    for (raw_name, _) in region_map.iter() {
        match raw_name.as_ref() {
            "sample" => {}
            "key" | "lokey" | "hikey" | "pitch_keycenter" => key_group_dirty = true,
            "tune" | "pitch" => tune_dirty = true,
            "volume" | "gain" => volume_dirty = true,
            "loop_start" | "loopstart" => loop_start_dirty = true,
            "loop_end" | "loopend" => loop_end_dirty = true,
            "loop_mode" | "loopmode" => loop_mode_dirty = true,
            "loop_count" | "loopcount" => loop_count_dirty = true,
            "loop_crossfade" | "loopcrossfade" => loop_crossfade_dirty = true,
            "group" | "polyphony_group" => group_dirty = true,
            "off_by" | "offby" => off_by_dirty = true,
            "lovel" => out.lovel = read_u8(&scopes, "lovel", 0, 127, 0)?,
            "hivel" => out.hivel = read_u8(&scopes, "hivel", 0, 127, 127)?,
            "lochan" => out.lochan = read_u8(&scopes, "lochan", 1, 16, 1)?,
            "hichan" => out.hichan = read_u8(&scopes, "hichan", 1, 16, 16)?,
            "transpose" => out.transpose = read_i32(&scopes, "transpose", -127, 127, 0)?,
            "pitch_keytrack" => {
                out.pitch_keytrack = read_i32(
                    &scopes,
                    "pitch_keytrack",
                    -1200,
                    1200,
                    PITCH_KEYTRACK_DEFAULT,
                )?;
            }
            "amplitude" => {
                out.amplitude = match scopes.get("amplitude") {
                    Some(value) => clamp_static_amplitude(value.as_f32()?, line, &mut warnings),
                    None => AMPLITUDE_DEFAULT_PERCENT,
                };
            }
            "pan" => {
                out.pan = match scopes.get("pan") {
                    Some(value) => {
                        clamp_static_pan_family("pan", value.as_f32()?, line, &mut warnings)
                    }
                    None => 0.0,
                };
            }
            "position" => {
                out.position = match scopes.get("position") {
                    Some(value) => {
                        clamp_static_pan_family("position", value.as_f32()?, line, &mut warnings)
                    }
                    None => 0.0,
                };
            }
            "width" => {
                out.width = match scopes.get("width") {
                    Some(value) => {
                        clamp_static_pan_family("width", value.as_f32()?, line, &mut warnings)
                    }
                    None => 100.0,
                };
            }
            "count" => {
                out.count = match scopes.get("count") {
                    Some(value) => Some(value.as_int(1, i64::from(u32::MAX))? as u32),
                    None => None,
                };
            }
            "offset" => out.offset = read_u32(&scopes, "offset", None, 0)?,
            "offset_random" => out.offset_random = read_u32(&scopes, "offset_random", None, 0)?,
            "end" => {
                out.end = match scopes.get("end") {
                    Some(value) => match value.as_int(-1, i64::from(u32::MAX))? {
                        -1 => SampleEnd::Silent,
                        end => SampleEnd::Inclusive(end as u32),
                    },
                    None => SampleEnd::Unspecified,
                };
            }
            "direction" => {
                out.direction = match scopes.get("direction") {
                    Some(value) => {
                        value.as_option(PlayDirection::OPTIONS, PlayDirection::ALLOWED)?
                    }
                    None => PlayDirection::Forward,
                };
            }
            "seq_position" => out.seq_position = read_u32(&scopes, "seq_position", None, 1)?,
            "seq_length" => out.seq_length = read_u32(&scopes, "seq_length", None, 1)?,
            "lorand" => out.lorand = read_rand_bound(&scopes, "lorand", LORAND_DEFAULT)?,
            "hirand" => out.hirand = read_rand_bound(&scopes, "hirand", HIRAND_DEFAULT)?,
            "amp_veltrack" => {
                let (tracked, defaulted) = match scopes.get("amp_veltrack") {
                    Some(value) => {
                        let tracked = value.as_f32()?;
                        if !(AMP_VELTRACK_MIN..=AMP_VELTRACK_MAX).contains(&tracked) {
                            return Err(SfzError::FloatOutOfRange {
                                line,
                                opcode: "amp_veltrack".to_string(),
                                value: tracked,
                                min: AMP_VELTRACK_MIN,
                                max: AMP_VELTRACK_MAX,
                            });
                        }
                        (tracked, false)
                    }
                    None => (AMP_VELTRACK_DEFAULT, true),
                };
                out.amp_veltrack = tracked;
                out.amp_veltrack_default_applied = defaulted;
            }
            "amp_keytrack" => {
                out.amp_keytrack = match scopes.get("amp_keytrack") {
                    Some(value) => {
                        let tracked = value.as_f32()?;
                        if !(AMP_KEYTRACK_MIN..=AMP_KEYTRACK_MAX).contains(&tracked) {
                            return Err(SfzError::FloatOutOfRange {
                                line,
                                opcode: "amp_keytrack".to_string(),
                                value: tracked,
                                min: AMP_KEYTRACK_MIN,
                                max: AMP_KEYTRACK_MAX,
                            });
                        }
                        tracked
                    }
                    None => AMP_KEYTRACK_DEFAULT,
                };
            }
            "amp_keycenter" => {
                out.amp_keycenter =
                    read_i32(&scopes, "amp_keycenter", 0, 127, AMP_KEYCENTER_DEFAULT)?;
            }
            "rt_decay" => {
                out.rt_decay = match scopes.get("rt_decay") {
                    Some(value) => {
                        let db = value.as_f32()?;
                        if !(0.0..=RT_DECAY_MAX_DB).contains(&db) {
                            return Err(SfzError::FloatOutOfRange {
                                line,
                                opcode: "rt_decay".to_string(),
                                value: db,
                                min: 0.0,
                                max: RT_DECAY_MAX_DB,
                            });
                        }
                        db
                    }
                    None => 0.0,
                };
            }
            "delay" => {
                out.delay = match scopes.get("delay") {
                    Some(value) => {
                        let seconds = value.as_f32()?;
                        if !(0.0..=100.0).contains(&seconds) {
                            return Err(SfzError::FloatOutOfRange {
                                line,
                                opcode: "delay".to_string(),
                                value: seconds,
                                min: 0.0,
                                max: 100.0,
                            });
                        }
                        seconds
                    }
                    None => 0.0,
                };
            }
            "sw_last" => {
                out.sw_last = match scopes.get("sw_last") {
                    Some(value) => {
                        Some(shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift))
                    }
                    None => None,
                };
            }
            "sw_default" => {
                out.sw_default = match scopes.get("sw_default") {
                    Some(value) => {
                        Some(shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift))
                    }
                    None => None,
                };
            }
            "sw_lokey" => {
                out.sw_lokey = match scopes.get("sw_lokey") {
                    Some(value) => shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift),
                    None => 0,
                };
            }
            "sw_hikey" => {
                out.sw_hikey = match scopes.get("sw_hikey") {
                    Some(value) => shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift),
                    None => 127,
                };
            }
            "sw_down" => {
                out.sw_down = match scopes.get("sw_down") {
                    Some(value) => {
                        Some(shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift))
                    }
                    None => None,
                };
            }
            "sw_up" => {
                out.sw_up = match scopes.get("sw_up") {
                    Some(value) => {
                        Some(shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift))
                    }
                    None => None,
                };
            }
            "sw_previous" => {
                out.sw_previous = match scopes.get("sw_previous") {
                    Some(value) => {
                        Some(shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift))
                    }
                    None => None,
                };
            }
            "trigger" => {
                out.trigger = match scopes.get("trigger") {
                    Some(value) => value.as_option(Trigger::OPTIONS, Trigger::ALLOWED)?,
                    None => Trigger::Attack,
                };
            }
            "off_mode" => {
                out.off_mode = match scopes.get("off_mode") {
                    Some(value) => value.as_option(OffMode::OPTIONS, OffMode::ALLOWED)?,
                    None => OffMode::Fast,
                };
            }
            "off_time" => {
                out.off_time = match scopes.get("off_time") {
                    Some(value) => {
                        let seconds = value.as_f32()?;
                        if seconds < 0.0 {
                            return Err(SfzError::InvalidDuration {
                                line,
                                opcode: "off_time".to_string(),
                                value: seconds,
                            });
                        }
                        Some(seconds)
                    }
                    None => None,
                };
            }
            "off_curve" => {
                out.off_curve = match scopes.get("off_curve") {
                    Some(value) => {
                        let curve = value.as_int(-2, 10)? as i32;
                        if !matches!(curve, -2 | -1 | 0 | 1 | 2 | 10) {
                            return Err(SfzError::InvalidOption {
                                line,
                                opcode: "off_curve".to_string(),
                                value: value.as_str().to_string(),
                                allowed: "-2,-1,0,1,2,10",
                            });
                        }
                        Some(curve)
                    }
                    None => None,
                };
            }
            "off_shape" => {
                out.off_shape = match scopes.get("off_shape") {
                    Some(value) => Some(value.as_f32()?),
                    None => None,
                };
            }
            _ => unreachable!(
                "non-fast-patchable opcode should never reach patch_region_from_template"
            ),
        }
    }

    if key_group_dirty {
        let key_with_depth = scopes.get_with_depth("key");
        let key_value = key_with_depth.as_ref().map(|(_, v)| v.clone());
        let key = match &key_value {
            Some(value) => Some(value.as_note(-1, 127)?),
            None => None,
        };
        out.trigger_by_note = key != Some(-1);
        let derived = key
            .filter(|value| *value >= 0)
            .map(|value| shifted_key_value(value, note_shift));
        out.lokey = match scopes.get_key_bound("lokey", key_with_depth.as_ref()) {
            Some(value) => shifted_key_value(value.as_note(-1, 127)?, note_shift),
            None => derived.unwrap_or(0),
        };
        out.hikey = match scopes.get_key_bound("hikey", key_with_depth.as_ref()) {
            Some(value) => shifted_key_value(value.as_note(-1, 127)?, note_shift),
            None => derived.unwrap_or(127),
        };
        let keycenter_value = scopes.get_key_bound("pitch_keycenter", key_with_depth.as_ref());
        out.pitch_keycenter = match &keycenter_value {
            Some(value) => shifted_pitch_center(value.as_note(-127, 127)?, note_shift),
            None => derived.unwrap_or(60),
        };
        out.pitch_keycenter_spelling = match (&keycenter_value, &key_value) {
            (Some(value), _) => KeycenterSpelling::of(value),
            (None, Some(value)) => KeycenterSpelling::of(value),
            (None, None) => KeycenterSpelling::Default,
        };
    }
    if tune_dirty {
        out.tune = read_i32_alias(
            &scopes,
            "tune",
            I32Range::new(-100, 100),
            "pitch",
            I32Range::new(-2400, 2400),
            0,
        )?;
    }
    if volume_dirty {
        out.volume = match scopes.get("volume").or_else(|| scopes.get("gain")) {
            Some(value) => clamp_static_volume(value.as_f32()?, line, &mut warnings),
            None => 0.0,
        };
    }
    if loop_start_dirty {
        out.loop_start = read_u32(&scopes, "loop_start", Some("loopstart"), 0)?;
    }
    if loop_end_dirty {
        out.loop_end = read_u32(&scopes, "loop_end", Some("loopend"), 0)?;
    }
    if loop_mode_dirty {
        out.loop_mode = match scopes.get("loop_mode").or_else(|| scopes.get("loopmode")) {
            Some(value) => value.as_option(LoopMode::OPTIONS, LoopMode::ALLOWED)?,
            None => LoopMode::NoLoop,
        };
    }
    if loop_count_dirty {
        out.loop_count = read_u32(&scopes, "loop_count", Some("loopcount"), 0)?;
    }
    if loop_crossfade_dirty {
        out.loop_crossfade = read_seconds(&scopes, "loop_crossfade", Some("loopcrossfade"), 0.0)?;
    }
    if group_dirty {
        out.group = read_u32(&scopes, "group", Some("polyphony_group"), 0)?;
    }
    if off_by_dirty {
        out.off_by = read_u32(&scopes, "off_by", Some("offby"), 0)?;
    }

    Ok((Some(out), warnings))
}

/// 识别 `loccN` / `hiccN`，返回 `(是否下界, CC 号)`。
fn parse_cc_gate_name(name: &str) -> Option<(bool, u8)> {
    let (is_low, digits) = if let Some(rest) = name.strip_prefix("locc") {
        (true, rest)
    } else {
        (false, name.strip_prefix("hicc")?)
    };
    if digits.is_empty() {
        return None;
    }
    let cc: u8 = digits.parse().ok()?;
    if cc > 127 { None } else { Some((is_low, cc)) }
}

/// ⭐ 识别 `on_loccN` / `on_hiccN`（别名 `start_loccN` / `start_hiccN`），
fn parse_on_cc_trigger_name(name: &str) -> Option<(bool, u8)> {
    let rest = name
        .strip_prefix("on_")
        .or_else(|| name.strip_prefix("start_"))?;
    let (is_low, digits) = if let Some(rest) = rest.strip_prefix("locc") {
        (true, rest)
    } else {
        (false, rest.strip_prefix("hicc")?)
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let cc: u8 = digits.parse().ok()?;
    if cc > 127 { None } else { Some((is_low, cc)) }
}

/// 把四个作用域里的某一族 CC 区间 opcode（`loccN`/`hiccN` 或
fn collect_cc_intervals(
    scopes: &Scopes<'_, '_>,
    line: usize,
    parse_name: fn(&str) -> Option<(bool, u8)>,
    allow_unassigned: bool,
) -> Result<Vec<CcGate>, SfzError> {
    let has_any = if allow_unassigned {
        scopes.combined_mask.has_cc_trigger()
    } else {
        scopes.combined_mask.has_cc_gate()
    };
    if !has_any {
        return Ok(Vec::new());
    }
    let prefixes: &[&str] = if allow_unassigned {
        &["on_hicc", "on_locc", "start_hicc", "start_locc"]
    } else {
        &["hicc", "locc"]
    };
    let mut gates: Vec<(u8, Option<u8>, Option<u8>)> = Vec::new();
    for (map, mask) in [
        (scopes.global, &scopes.global_mask),
        (scopes.master, &scopes.master_mask),
        (scopes.group, &scopes.group_mask),
        (scopes.region, &scopes.region_mask),
    ] {
        let scope_has = if allow_unassigned {
            mask.has_cc_trigger()
        } else {
            mask.has_cc_gate()
        };
        if !scope_has {
            continue;
        }
        for &prefix in prefixes {
            for (name, value) in prefix_range(map, prefix) {
                let Some((is_low, cc)) = parse_name(name.as_ref()) else {
                    continue;
                };
                scopes.note_consumed(name.as_ref());
                let parsed = parse_int(value.as_ref()).ok_or_else(|| SfzError::InvalidInteger {
                    line,
                    opcode: name.to_string(),
                    value: value.to_string(),
                })?;
                if allow_unassigned && parsed == -1 {
                    continue;
                }
                if !(0..=127).contains(&parsed) {
                    return Err(SfzError::IntegerOutOfRange {
                        line,
                        opcode: name.to_string(),
                        value: parsed,
                        min: 0,
                        max: 127,
                    });
                }
                let parsed = parsed as u8;
                let slot = match gates.binary_search_by_key(&cc, |entry| entry.0) {
                    Ok(idx) => &mut gates[idx],
                    Err(idx) => {
                        gates.insert(idx, (cc, None, None));
                        &mut gates[idx]
                    }
                };
                if is_low {
                    slot.1 = Some(parsed);
                } else {
                    slot.2 = Some(parsed);
                }
            }
        }
    }
    Ok(gates
        .into_iter()
        .map(|(cc, lo, hi)| CcGate {
            cc,
            lo: lo.unwrap_or(0),
            hi: hi.unwrap_or(127),
        })
        .collect())
}

/// 识别 `amp_velcurve_N`，返回**下标文本** `N`。
fn parse_velocity_curve_name(name: &str) -> Option<&str> {
    let digits = name.strip_prefix("amp_velcurve_")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(digits)
}

/// 把四个作用域里的 `amp_velcurve_N` 归约成一条 [`VelocityCurve`]。
fn read_velocity_curve(
    scopes: &Scopes<'_, '_>,
    line: usize,
) -> Result<Option<VelocityCurve>, SfzError> {
    if !scopes.combined_mask.has_velcurve() {
        return Ok(None);
    }
    let mut points: BTreeMap<u8, f32> = BTreeMap::new();
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in prefix_range(map, "amp_velcurve_") {
            let digits = some_or_continue!(parse_velocity_curve_name(name.as_ref()));
            scopes.note_consumed(name.as_ref());
            let index: u8 = digits
                .parse()
                .ok()
                .filter(|index| (MIN_VELCURVE_INDEX..=MAX_VELCURVE_INDEX).contains(index))
                .ok_or_else(|| SfzError::VelocityCurveIndexOutOfRange {
                    line,
                    opcode: name.to_string(),
                    index: digits.to_string(),
                })?;
            let opcode = || format!("amp_velcurve_{index}");
            let amplitude = match value.as_ref().parse::<f32>() {
                Err(_) => {
                    return Err(SfzError::InvalidFloat {
                        line,
                        opcode: opcode(),
                        value: value.to_string(),
                    });
                }
                Ok(amplitude) if !amplitude.is_finite() => {
                    return Err(SfzError::NonFiniteFloat {
                        line,
                        opcode: opcode(),
                        value: value.to_string(),
                    });
                }
                Ok(amplitude)
                    if !(MIN_VELCURVE_AMPLITUDE..=MAX_VELCURVE_AMPLITUDE).contains(&amplitude) =>
                {
                    return Err(SfzError::FloatOutOfRange {
                        line,
                        opcode: opcode(),
                        value: amplitude,
                        min: MIN_VELCURVE_AMPLITUDE,
                        max: MAX_VELCURVE_AMPLITUDE,
                    });
                }
                Ok(amplitude) => amplitude,
            };
            points.insert(index, amplitude);
        }
    }
    if points.is_empty() {
        return Ok(None);
    }
    Ok(Some(VelocityCurve::from_points(
        points
            .into_iter()
            .map(|(at, value)| CurvePoint { at, value }),
    )))
}

/// 交叉淡化的一个骨架（`xfin_*` 或 `xfout_*`）在两个端点上的归约结果。
#[derive(Debug, Default, Clone, Copy)]
struct XfEndpoints {
    low: Option<u8>,
    high: Option<u8>,
}

impl XfEndpoints {
    /// 按方向补齐缺省端点。两个端点都没被提到时返回 `None`（该骨架不产生一段交叉淡化）。
    fn resolve(self, direction: XfDirection) -> Option<XfRange> {
        if self.low.is_none() && self.high.is_none() {
            return None;
        }
        let default = direction.default_range();
        Some(XfRange {
            low: self.low.unwrap_or(default.low),
            high: self.high.unwrap_or(default.high),
        })
    }
}

/// 识别 `xfin_loccN` / `xfin_hiccN` / `xfout_loccN` / `xfout_hiccN`，
fn parse_cc_crossfade_name(name: &str) -> Option<(XfDirection, bool, u8)> {
    let (direction, rest) = if let Some(rest) = name.strip_prefix("xfin_") {
        (XfDirection::In, rest)
    } else {
        (XfDirection::Out, name.strip_prefix("xfout_")?)
    };
    let (is_low, digits) = if let Some(rest) = rest.strip_prefix("locc") {
        (true, rest)
    } else {
        (false, rest.strip_prefix("hicc")?)
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let cc: u8 = digits.parse().ok()?;
    if cc > 127 {
        None
    } else {
        Some((direction, is_low, cc))
    }
}

/// 读一个交叉淡化端点（规范表格 Range = `0 to 127`）。
fn read_xf_endpoint(name: &str, value: &str, line: usize) -> Result<u8, SfzError> {
    let parsed = parse_int(value).ok_or_else(|| SfzError::InvalidInteger {
        line,
        opcode: name.to_string(),
        value: value.to_string(),
    })?;
    if !(0..=127).contains(&parsed) {
        return Err(SfzError::IntegerOutOfRange {
            line,
            opcode: name.to_string(),
            value: parsed,
            min: 0,
            max: 127,
        });
    }
    Ok(parsed as u8)
}

/// 把四个作用域里的 `*_label` 归约成一个 [`Labels`]。
fn read_labels<'a>(scopes: &Scopes<'_, 'a>, line: usize) -> Result<Labels<'a>, SfzError> {
    let mut cc_labels: BTreeMap<u16, Cow<'a, str>> = BTreeMap::new();
    if scopes.combined_mask.may_contain_prefix("label_cc") {
        for (map, mask) in [
            (scopes.global, &scopes.global_mask),
            (scopes.master, &scopes.master_mask),
            (scopes.group, &scopes.group_mask),
            (scopes.region, &scopes.region_mask),
        ] {
            if !mask.may_contain_prefix("label_cc") {
                continue;
            }
            for (name, value) in prefix_range(map, "label_cc") {
                let index = some_or_continue!(cc_label_index(name.as_ref(), line)?);
                scopes.note_consumed(name.as_ref());
                cc_labels.insert(index, value.clone());
            }
        }
    }
    let single = |name: &'static str| scopes.get(name).map(|value| value.value);
    Ok(Labels {
        region_label: single("region_label"),
        group_label: single("group_label"),
        master_label: single("master_label"),
        global_label: single("global_label"),
        keyswitch_label: single("sw_label"),
        cc_labels,
    })
}

/// 把四个作用域里的 `xfin_*` / `xfout_*` 归约成一段交叉淡化集合。
fn read_crossfades(scopes: &Scopes<'_, '_>, line: usize) -> Result<Vec<Crossfade>, SfzError> {
    let mut key_in = XfEndpoints::default();
    let mut key_out = XfEndpoints::default();
    let mut vel_in = XfEndpoints::default();
    let mut vel_out = XfEndpoints::default();
    let mut cc_in: Vec<(u8, XfEndpoints)> = Vec::new();
    let mut cc_out: Vec<(u8, XfEndpoints)> = Vec::new();
    let mut key_curve = XfCurve::DEFAULT;
    let mut vel_curve = XfCurve::DEFAULT;
    let mut cc_curve = XfCurve::DEFAULT;

    if !scopes.combined_mask.has_xf() {
        return Ok(Vec::new());
    }
    for (map, mask) in [
        (scopes.global, &scopes.global_mask),
        (scopes.master, &scopes.master_mask),
        (scopes.group, &scopes.group_mask),
        (scopes.region, &scopes.region_mask),
    ] {
        if !mask.has_xf() {
            continue;
        }
        for (name, value) in prefix_range(map, "xf") {
            let name = name.as_ref();
            match name {
                "xf_keycurve" => {
                    scopes.note_consumed(name);
                    key_curve = OpcodeValue::new("xf_keycurve", value.clone(), line)
                        .as_option(XfCurve::OPTIONS, XfCurve::ALLOWED)?;
                    continue;
                }
                "xf_velcurve" => {
                    scopes.note_consumed(name);
                    vel_curve = OpcodeValue::new("xf_velcurve", value.clone(), line)
                        .as_option(XfCurve::OPTIONS, XfCurve::ALLOWED)?;
                    continue;
                }
                "xf_cccurve" => {
                    scopes.note_consumed(name);
                    cc_curve = OpcodeValue::new("xf_cccurve", value.clone(), line)
                        .as_option(XfCurve::OPTIONS, XfCurve::ALLOWED)?;
                    continue;
                }
                _ => {}
            }

            let endpoint = match name {
                "xfin_lokey" => Some((&mut key_in, true)),
                "xfin_hikey" => Some((&mut key_in, false)),
                "xfout_lokey" => Some((&mut key_out, true)),
                "xfout_hikey" => Some((&mut key_out, false)),
                "xfin_lovel" => Some((&mut vel_in, true)),
                "xfin_hivel" => Some((&mut vel_in, false)),
                "xfout_lovel" => Some((&mut vel_out, true)),
                "xfout_hivel" => Some((&mut vel_out, false)),
                _ => None,
            };
            if let Some((slot, is_low)) = endpoint {
                scopes.note_consumed(name);
                let parsed = read_xf_endpoint(name, value.as_ref(), line)?;
                if is_low {
                    slot.low = Some(parsed);
                } else {
                    slot.high = Some(parsed);
                }
                continue;
            }

            if let Some((direction, is_low, cc)) = parse_cc_crossfade_name(name) {
                scopes.note_consumed(name);
                let parsed = read_xf_endpoint(name, value.as_ref(), line)?;
                let list = match direction {
                    XfDirection::In => &mut cc_in,
                    XfDirection::Out => &mut cc_out,
                };
                let slot = match list.binary_search_by_key(&cc, |item| item.0) {
                    Ok(idx) => &mut list[idx].1,
                    Err(idx) => {
                        list.insert(idx, (cc, XfEndpoints::default()));
                        &mut list[idx].1
                    }
                };
                if is_low {
                    slot.low = Some(parsed);
                } else {
                    slot.high = Some(parsed);
                }
            }
        }
    }

    let mut crossfades = Vec::new();
    for (axis, direction, endpoints, curve) in [
        (XfAxis::Key, XfDirection::In, key_in, key_curve),
        (XfAxis::Key, XfDirection::Out, key_out, key_curve),
        (XfAxis::Velocity, XfDirection::In, vel_in, vel_curve),
        (XfAxis::Velocity, XfDirection::Out, vel_out, vel_curve),
    ] {
        if let Some(range) = endpoints.resolve(direction) {
            crossfades.push(Crossfade::new(axis, direction, range, curve));
        }
    }
    for (cc, endpoints) in cc_in {
        if let Some(range) = endpoints.resolve(XfDirection::In) {
            crossfades.push(Crossfade::new(
                XfAxis::Cc(cc),
                XfDirection::In,
                range,
                cc_curve,
            ));
        }
    }
    for (cc, endpoints) in cc_out {
        if let Some(range) = endpoints.resolve(XfDirection::Out) {
            crossfades.push(Crossfade::new(
                XfAxis::Cc(cc),
                XfDirection::Out,
                range,
                cc_curve,
            ));
        }
    }
    Ok(crossfades)
}

/// 读取 `note_polyphony`（同音同时发声数上限，`0` ＝ 不限制）与
fn read_note_polyphony(scopes: &Scopes<'_, '_>) -> Result<NotePolyphony, SfzError> {
    let limit = read_u32(scopes, "note_polyphony", None, 0)?;
    let self_mask = match scopes.get("note_selfmask") {
        Some(value) => value.as_option(
            NotePolyphony::SELF_MASK_OPTIONS,
            NotePolyphony::SELF_MASK_ALLOWED,
        )?,
        None => true,
    };
    Ok(NotePolyphony { limit, self_mask })
}

/// 读取 `polyphony`（SFZ v2 的 group 级跨音高复音上限），归约成 [`Polyphony`]。
fn read_polyphony(scopes: &Scopes<'_, '_>) -> Result<Polyphony, SfzError> {
    let limit = read_u32(scopes, "polyphony", None, 0)?;
    Ok(Polyphony { limit })
}

fn read_u8(
    scopes: &Scopes<'_, '_>,
    name: &'static str,
    min: i64,
    max: i64,
    fallback: u8,
) -> Result<u8, SfzError> {
    match scopes.get(name) {
        Some(value) => Ok(value.as_int(min, max)? as u8),
        None => Ok(fallback),
    }
}

/// 读取 `fil_gain` / `fil2_gain`（dB，缺省 0）；越界像静态音量一样钳位进
/// [`FIL_GAIN_MIN_DB`]..=[`FIL_GAIN_MAX_DB`] 并压 `ClampedStaticValue` 告警。
fn read_filter_gain(
    scopes: &Scopes<'_, '_>,
    opcode: &'static str,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<f32, SfzError> {
    let Some(value) = scopes.get(opcode) else {
        return Ok(FIL_GAIN_DEFAULT_DB);
    };
    let db = value.as_f32()?;
    if (FIL_GAIN_MIN_DB..=FIL_GAIN_MAX_DB).contains(&db) {
        return Ok(db);
    }
    let clamped = if db.is_finite() {
        db.clamp(FIL_GAIN_MIN_DB, FIL_GAIN_MAX_DB)
    } else {
        FIL_GAIN_DEFAULT_DB
    };
    warnings.push(Warning::ClampedStaticValue {
        line,
        opcode: opcode.to_string(),
        value: format!("{db}"),
        clamped: format!("{clamped}"),
    });
    Ok(clamped)
}

/// 非零 `fil_gain` / `fil2_gain` 没有消费宿主时（非 `lsh`/`hsh`/`peq`，或对应
/// 截止缺失/为 0 导致滤波旁通）响亮告警，避免「写了增益却与无增益逐位一致且零警告」。
#[allow(clippy::too_many_arguments)]
fn warn_unused_filter_gain(
    warnings: &mut Vec<Warning>,
    line: usize,
    opcode: &'static str,
    gain_db: f32,
    type_opcode: &'static str,
    filter_type: FilterType,
    cutoff_opcode: &'static str,
    cutoff: Option<f32>,
) {
    if gain_db == 0.0 {
        return;
    }
    let active_cutoff = cutoff.is_some_and(|hz| hz > 0.0);
    if active_cutoff && filter_type.uses_filter_gain() {
        return;
    }
    warnings.push(Warning::FilterGainIgnored {
        line,
        opcode: opcode.to_string(),
        value: format!("{gain_db}"),
        type_opcode: type_opcode.to_string(),
        filter_type: filter_type.name().to_string(),
        cutoff_opcode: cutoff_opcode.to_string(),
        active_cutoff,
    });
}

fn read_i32(
    scopes: &Scopes<'_, '_>,
    name: &'static str,
    min: i64,
    max: i64,
    fallback: i32,
) -> Result<i32, SfzError> {
    match scopes.get(name) {
        Some(value) => Ok(value.as_int(min, max)? as i32),
        None => Ok(fallback),
    }
}

/// 闭区间整数域；带别名读取时主名与别名各有自己的范围。
#[derive(Clone, Copy)]
struct I32Range {
    min: i64,
    max: i64,
}

impl I32Range {
    const fn new(min: i64, max: i64) -> Self {
        Self { min, max }
    }
}

/// 读一个主名或别名；主名在场时**主名胜**，但别名拼写仍登记为已消费。
fn read_i32_alias(
    scopes: &Scopes<'_, '_>,
    name: &'static str,
    range: I32Range,
    alias: &'static str,
    alias_range: I32Range,
    fallback: i32,
) -> Result<i32, SfzError> {
    let value = scopes.get(name);
    let alias_value = scopes.get(alias);
    if scopes.combined_mask.may_contain_exact(alias) {
        scopes.note_consumed_static(alias);
    }
    match value {
        Some(value) => Ok(value.as_int(range.min, range.max)? as i32),
        None => match alias_value {
            Some(value) => Ok(value.as_int(alias_range.min, alias_range.max)? as i32),
            None => Ok(fallback),
        },
    }
}

fn read_u32(
    scopes: &Scopes<'_, '_>,
    name: &'static str,
    alias: Option<&'static str>,
    fallback: u32,
) -> Result<u32, SfzError> {
    let value = scopes
        .get(name)
        .or_else(|| alias.and_then(|alias| scopes.get(alias)));
    if let Some(alias) = alias
        && scopes.combined_mask.may_contain_exact(alias)
    {
        scopes.note_consumed_static(alias);
    }
    match value {
        Some(value) => Ok(value.as_int(0, i64::from(u32::MAX))? as u32),
        None => Ok(fallback),
    }
}

/// 大小写不敏感地剥掉一个**单位后缀**；要求后缀**恰好**在末尾且前面还有内容。
fn strip_unit<'a>(raw: &'a str, unit: &str) -> Option<&'a str> {
    let at = raw.len().checked_sub(unit.len())?;
    let (number, suffix) = raw.split_at(at);
    (!number.is_empty() && suffix.eq_ignore_ascii_case(unit)).then_some(number)
}

/// 读一个 `ampeg_*` **时间** opcode（单位**秒**）：认 `s` / `ms` 后缀，⛔ 不认任何别的后缀。
fn read_ampeg_time(
    scopes: &Scopes<'_, '_>,
    name: &'static str,
    fallback: f32,
) -> Result<f32, SfzError> {
    let value = some_or_return!(scopes.get(name), Ok(fallback));
    let raw = value.as_str().trim();
    let (number, scale) = if let Some(number) = strip_unit(raw, "ms") {
        (number, 1.0e-3_f32)
    } else if let Some(number) = strip_unit(raw, "s") {
        (number, 1.0_f32)
    } else {
        (raw, 1.0_f32)
    };
    let parsed = number
        .trim()
        .parse::<f32>()
        .map_err(|_| SfzError::InvalidFloat {
            line: value.line,
            opcode: name.to_string(),
            value: value.value.to_string(),
        })?;
    if !parsed.is_finite() {
        return Err(SfzError::NonFiniteFloat {
            line: value.line,
            opcode: name.to_string(),
            value: value.value.to_string(),
        });
    }
    if parsed < 0.0 {
        return Err(SfzError::InvalidDuration {
            line: value.line,
            opcode: name.to_string(),
            value: parsed,
        });
    }
    let seconds = parsed * scale;
    if seconds > AMPEG_TIME_MAX_SECONDS {
        return Err(SfzError::FloatOutOfRange {
            line: value.line,
            opcode: name.to_string(),
            value: seconds,
            min: 0.0,
            max: AMPEG_TIME_MAX_SECONDS,
        });
    }
    Ok(seconds)
}

/// 读一个**无上界**的秒数（T-FIX-282：`loop_crossfade` 用）。
fn read_seconds(
    scopes: &Scopes<'_, '_>,
    name: &'static str,
    alias: Option<&'static str>,
    fallback: f32,
) -> Result<f32, SfzError> {
    let value = scopes
        .get(name)
        .or_else(|| alias.and_then(|alias| scopes.get(alias)));
    if let Some(alias) = alias
        && scopes.combined_mask.may_contain_exact(alias)
    {
        scopes.note_consumed_static(alias);
    }
    let value = some_or_return!(value, Ok(fallback));
    let raw = value.as_str().trim();
    let (number, scale) = if let Some(number) = strip_unit(raw, "ms") {
        (number, 1.0e-3_f32)
    } else if let Some(number) = strip_unit(raw, "s") {
        (number, 1.0_f32)
    } else {
        (raw, 1.0_f32)
    };
    let parsed = number
        .trim()
        .parse::<f32>()
        .map_err(|_| SfzError::InvalidFloat {
            line: value.line,
            opcode: name.to_string(),
            value: value.value.to_string(),
        })?;
    if !parsed.is_finite() {
        return Err(SfzError::NonFiniteFloat {
            line: value.line,
            opcode: name.to_string(),
            value: value.value.to_string(),
        });
    }
    if parsed < 0.0 {
        return Err(SfzError::InvalidDuration {
            line: value.line,
            opcode: name.to_string(),
            value: parsed,
        });
    }
    Ok(parsed * scale)
}

/// 读 `ampeg_sustain`（单位**百分比**）：认 `%` 后缀，⛔ 不认时间后缀。
fn read_ampeg_sustain(
    scopes: &Scopes<'_, '_>,
    name: &'static str,
    fallback: f32,
) -> Result<f32, SfzError> {
    let value = some_or_return!(scopes.get(name), Ok(fallback));
    let raw = value.as_str().trim();
    let number = strip_unit(raw, "%").unwrap_or(raw);
    let parsed = number
        .trim()
        .parse::<f32>()
        .map_err(|_| SfzError::InvalidFloat {
            line: value.line,
            opcode: name.to_string(),
            value: value.value.to_string(),
        })?;
    if !parsed.is_finite() {
        return Err(SfzError::NonFiniteFloat {
            line: value.line,
            opcode: name.to_string(),
            value: value.value.to_string(),
        });
    }
    if !(0.0..=AMPEG_SUSTAIN_MAX_PERCENT).contains(&parsed) {
        return Err(SfzError::FloatOutOfRange {
            line: value.line,
            opcode: name.to_string(),
            value: parsed,
            min: 0.0,
            max: AMPEG_SUSTAIN_MAX_PERCENT,
        });
    }
    Ok(parsed)
}

/// 读 `lorand` / `hirand`（无量纲概率边界）：政策与 [`read_ampeg_sustain`]
fn read_rand_bound(
    scopes: &Scopes<'_, '_>,
    name: &'static str,
    fallback: f32,
) -> Result<f32, SfzError> {
    let value = some_or_return!(scopes.get(name), Ok(fallback));
    let parsed = value
        .as_str()
        .trim()
        .parse::<f32>()
        .map_err(|_| SfzError::InvalidFloat {
            line: value.line,
            opcode: name.to_string(),
            value: value.value.to_string(),
        })?;
    if !parsed.is_finite() {
        return Err(SfzError::NonFiniteFloat {
            line: value.line,
            opcode: name.to_string(),
            value: value.value.to_string(),
        });
    }
    if !(0.0..=1.0).contains(&parsed) {
        return Err(SfzError::FloatOutOfRange {
            line: value.line,
            opcode: name.to_string(),
            value: parsed,
            min: 0.0,
            max: 1.0,
        });
    }
    Ok(parsed)
}

/// 归约一条 `<region>` 生效链上的 CC 调制（`ccN` / `_ccN` / `_onccN` / `_curveccN`）。
type CcModSlot = (Option<(f32, Option<Warning>)>, Option<u8>);

fn read_cc_mods(
    scopes: &Scopes<'_, '_>,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<Vec<CcMod>, SfzError> {
    if !scopes.combined_mask.has_cc_mod() {
        return Ok(Vec::new());
    }
    let mut table: Vec<((ModTarget, u8), CcModSlot)> = Vec::new();
    let has_cutoff2 = scopes.get("cutoff2").is_some();
    let mut first_mod_without_filter2: Option<String> = None;
    for (map, mask) in [
        (scopes.global, &scopes.global_mask),
        (scopes.master, &scopes.master_mask),
        (scopes.group, &scopes.group_mask),
        (scopes.region, &scopes.region_mask),
    ] {
        if !mask.has_cc_mod() {
            continue;
        }
        for (name, value) in map.iter() {
            let name = name.as_ref();
            let Some((target, form, digits)) = parse_modulation_name(name) else {
                continue;
            };
            scopes.note_consumed(name);
            if first_mod_without_filter2.is_none()
                && !has_cutoff2
                && form == ModulationForm::Delta
                && matches!(target, ModTarget::Cutoff2 | ModTarget::Resonance2)
            {
                first_mod_without_filter2 = Some(name.to_string());
            }
            if form == ModulationForm::Vel2 {
                continue;
            }
            let cc = parse_modulation_cc(digits, name, line)?;
            let key = (target, cc);
            let entry = match table.binary_search_by_key(&key, |item| item.0) {
                Ok(idx) => &mut table[idx].1,
                Err(idx) => {
                    table.insert(idx, (key, (None, None)));
                    &mut table[idx].1
                }
            };
            match form {
                ModulationForm::Delta => {
                    entry.0 = Some(read_modulation_delta(value.as_ref(), name, target, line)?);
                }
                ModulationForm::Curve => {
                    entry.1 = Some(read_modulation_curve_index(value.as_ref(), name, line)?);
                }
                ModulationForm::Vel2 => {}
            }
        }
    }
    let mut mods: Vec<CcMod> = Vec::with_capacity(table.len());
    for ((target, cc), (delta, curve)) in table {
        let Some((delta, clamp_note)) = delta else {
            continue;
        };
        if let Some(note) = clamp_note {
            warnings.push(note);
        }
        mods.push(CcMod {
            target,
            cc,
            delta,
            curve: curve.unwrap_or(0),
        });
    }
    if !has_cutoff2
        && mods
            .iter()
            .any(|m| matches!(m.target, ModTarget::Cutoff2 | ModTarget::Resonance2))
        && let Some(opcode) = first_mod_without_filter2
    {
        warnings.push(Warning::ModulationWithoutSecondFilter { line, opcode });
    }
    if mods.len() > AMPEG_MOD_CAP {
        return Err(SfzError::TooManyAmpegModulations {
            line,
            count: mods.len(),
            max: AMPEG_MOD_CAP,
        });
    }
    Ok(mods)
}

/// 识别 `delay_ccN` / `delay_onccN`，返回 CC 号；其它形态（`delay_cc`、
fn parse_delay_cc_name(name: &str) -> Option<u8> {
    let digits = name
        .strip_prefix("delay_cc")
        .or_else(|| name.strip_prefix("delay_oncc"))?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let cc: u8 = digits.parse().ok()?;
    if cc > 127 { None } else { Some(cc) }
}

/// 归约一条 `<region>` 生效链上的 `delay_ccN` / `delay_onccN`。
fn read_delay_ccs(scopes: &Scopes<'_, '_>, line: usize) -> Result<Vec<DelayCc>, SfzError> {
    if !scopes.combined_mask.has_delay_cc() {
        return Ok(Vec::new());
    }
    let mut table: BTreeMap<u8, f32> = BTreeMap::new();
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in prefix_range(map, "delay_") {
            let name = name.as_ref();
            let cc = some_or_continue!(parse_delay_cc_name(name));
            scopes.note_consumed(name);
            let seconds = OpcodeValue::new(name, value.clone(), line).as_f32()?;
            if !(-100.0..=100.0).contains(&seconds) {
                return Err(SfzError::FloatOutOfRange {
                    line,
                    opcode: name.to_string(),
                    value: seconds,
                    min: -100.0,
                    max: 100.0,
                });
            }
            table.insert(cc, seconds);
        }
    }
    Ok(table
        .into_iter()
        .map(|(cc, seconds_per_full_scale)| DelayCc {
            cc,
            seconds_per_full_scale,
        })
        .collect())
}

/// ⭐ 归约一条 `<region>` 生效链上的 **`ampeg_vel2*`**（力度调制；任务单 `#106`）。
fn read_variable_mods(
    scopes: &Scopes<'_, '_>,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<Vec<VariableMod>, SfzError> {
    #[derive(Default)]
    struct Build {
        target: Option<(VarTarget, f32)>,
        mode: Option<VarMode>,
        sources: BTreeMap<u8, (Option<f32>, Option<u8>)>,
    }
    if !scopes.combined_mask.has_var() {
        return Ok(Vec::new());
    }
    let mut table: BTreeMap<u8, Build> = BTreeMap::new();
    let mut first_without_target: Option<String> = None;
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in prefix_range(map, "var") {
            let name = name.as_ref();
            let Some((number, suffix)) = split_var_opcode(name) else {
                continue;
            };
            let typed = OpcodeValue::new(name, value.clone(), line);
            if suffix == "mod" {
                let mode =
                    VarMode::parse(typed.as_str()).ok_or_else(|| SfzError::InvalidOption {
                        line,
                        opcode: name.to_string(),
                        value: typed.as_str().to_string(),
                        allowed: "add,mult",
                    })?;
                scopes.note_consumed(name);
                table.entry(number).or_default().mode = Some(mode);
                continue;
            }
            if let Some(target) = VarTarget::parse(suffix) {
                let amount = typed.as_f32()?;
                let (min, max) = match target {
                    VarTarget::Cutoff => (-24000.0, 24000.0),
                    VarTarget::Pitch => (-9600.0, 9600.0),
                    VarTarget::Volume => (-144.0, 48.0),
                };
                if !(min..=max).contains(&amount) {
                    return Err(SfzError::FloatOutOfRange {
                        line,
                        opcode: name.to_string(),
                        value: amount,
                        min,
                        max,
                    });
                }
                scopes.note_consumed(name);
                table.entry(number).or_default().target = Some((target, amount));
                continue;
            }
            if let Some(cc_digits) = suffix.strip_prefix("oncc") {
                let cc = parse_var_cc(cc_digits, name, line)?;
                let weight = typed.as_f32()?;
                if !(0.0..=1.0).contains(&weight) {
                    return Err(SfzError::FloatOutOfRange {
                        line,
                        opcode: name.to_string(),
                        value: weight,
                        min: 0.0,
                        max: 1.0,
                    });
                }
                scopes.note_consumed(name);
                let entry = table.entry(number).or_default();
                entry.sources.entry(cc).or_default().0 = Some(weight);
                continue;
            }
            if let Some(cc_digits) = suffix.strip_prefix("curvecc") {
                let cc = parse_var_cc(cc_digits, name, line)?;
                let curve = typed.as_int(0, i64::from(u8::MAX))? as u8;
                scopes.note_consumed(name);
                let entry = table.entry(number).or_default();
                entry.sources.entry(cc).or_default().1 = Some(curve);
                continue;
            }
            if first_without_target.is_none() {
                first_without_target = Some(name.to_string());
            }
        }
    }
    let mut mods = Vec::new();
    for (number, build) in table {
        let Some((target, amount)) = build.target else {
            if build.mode.is_some() || !build.sources.is_empty() {
                let name = first_without_target
                    .clone()
                    .unwrap_or_else(|| format!("var{number:02}_"));
                warnings.push(Warning::UnsupportedOpcode {
                    line,
                    name,
                    feature: "ARIA varNN_* variable without a supported target",
                });
            }
            continue;
        };
        let sources: Vec<VariableSource> = build
            .sources
            .into_iter()
            .filter_map(|(cc, (weight, curve))| {
                let weight = weight?;
                Some(VariableSource {
                    cc,
                    weight,
                    curve: curve.unwrap_or(0),
                })
            })
            .collect();
        if sources.is_empty() {
            continue;
        }
        mods.push(VariableMod {
            number,
            target,
            mode: build.mode.unwrap_or_default(),
            amount,
            sources,
        });
    }
    Ok(mods)
}

/// 拆 `varNN_<suffix>`：`NN` 必须是两位 ASCII 数字，`suffix` 非空（零堆分配）。
fn split_var_opcode(name: &str) -> Option<(u8, &str)> {
    let rest = name.strip_prefix("var")?;
    let bytes = rest.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_digit()
        || !bytes[1].is_ascii_digit()
        || bytes[2] != b'_'
    {
        return None;
    }
    let number = (bytes[0] - b'0') * 10 + (bytes[1] - b'0');
    let suffix = &rest[3..];
    if suffix.is_empty() {
        return None;
    }
    Some((number, suffix))
}

/// 变量来源的 CC 号：规范扩展 CC 允许 `0..=255`（与既有调制 CC 同域）。
fn parse_var_cc(digits: &str, name: &str, line: usize) -> Result<u8, SfzError> {
    let cc = crate::parser::parse_int(digits).ok_or_else(|| SfzError::InvalidInteger {
        line,
        opcode: name.to_string(),
        value: digits.to_string(),
    })?;
    if !(0..=i64::from(MAX_MODULATION_CC)).contains(&cc) {
        return Err(SfzError::IntegerOutOfRange {
            line,
            opcode: name.to_string(),
            value: cc,
            min: 0,
            max: i64::from(MAX_MODULATION_CC),
        });
    }
    Ok(cc as u8)
}

fn read_ampeg_vel2_mods(
    scopes: &Scopes<'_, '_>,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<[Option<f32>; AmpegParam::COUNT], SfzError> {
    if !scopes.combined_mask.has_ampeg_vel2() {
        return Ok([None; AmpegParam::COUNT]);
    }
    let mut table: [Option<(f32, Option<Warning>)>; AmpegParam::COUNT] =
        core::array::from_fn(|_| None);
    for (map, mask) in [
        (scopes.global, &scopes.global_mask),
        (scopes.master, &scopes.master_mask),
        (scopes.group, &scopes.group_mask),
        (scopes.region, &scopes.region_mask),
    ] {
        if !mask.has_ampeg_vel2() {
            continue;
        }
        for (name, value) in prefix_range(map, "ampeg_vel2") {
            let name = name.as_ref();
            let Some((target, form, _digits)) = parse_modulation_name(name) else {
                continue;
            };
            if form != ModulationForm::Vel2 {
                continue;
            }
            let param = some_or_continue!(target.ampeg());
            scopes.note_consumed(name);
            table[param.index()] = Some(read_modulation_delta(value.as_ref(), name, target, line)?);
        }
    }
    Ok(table.map(|entry| {
        let (delta, clamp_note) = entry?;
        if let Some(note) = clamp_note {
            warnings.push(note);
        }
        Some(delta)
    }))
}

/// ⭐ `fileg_<param>` / `pitcheg_<param>` 的全名（`&'static str`；
fn eg_opcode_name(prefix: &str, param: EgParam) -> &'static str {
    match (prefix, param) {
        ("fileg", EgParam::Delay) => "fileg_delay",
        ("fileg", EgParam::Start) => "fileg_start",
        ("fileg", EgParam::Attack) => "fileg_attack",
        ("fileg", EgParam::Hold) => "fileg_hold",
        ("fileg", EgParam::Decay) => "fileg_decay",
        ("fileg", EgParam::Sustain) => "fileg_sustain",
        ("fileg", EgParam::Release) => "fileg_release",
        ("fileg", EgParam::Depth) => "fileg_depth",
        ("pitcheg", EgParam::Delay) => "pitcheg_delay",
        ("pitcheg", EgParam::Start) => "pitcheg_start",
        ("pitcheg", EgParam::Attack) => "pitcheg_attack",
        ("pitcheg", EgParam::Hold) => "pitcheg_hold",
        ("pitcheg", EgParam::Decay) => "pitcheg_decay",
        ("pitcheg", EgParam::Sustain) => "pitcheg_sustain",
        ("pitcheg", EgParam::Release) => "pitcheg_release",
        ("pitcheg", EgParam::Depth) => "pitcheg_depth",
        _ => "eg",
    }
}

/// 把区域已归约的调制表里属于本族的项滤进 [`EgDef::cc_mods`]（T-FIX-281A）。
fn eg_cc_mods_for_family(prefix: &str, cc_mods: &[CcMod]) -> [Option<CcMod>; crate::eg::EG_CC_CAP] {
    let mut table = [None; crate::eg::EG_CC_CAP];
    let mut count = 0usize;
    for entry in cc_mods {
        let is_family = match entry.target {
            ModTarget::Fileg(_) => prefix == "fileg",
            ModTarget::Pitcheg(_) => prefix == "pitcheg",
            _ => false,
        };
        if !is_family {
            continue;
        }
        debug_assert!(count < crate::eg::EG_CC_CAP, "一族的项数天然 ≤ 区域表上限");
        table[count] = Some(*entry);
        count += 1;
    }
    table
}

/// ⭐ 归约一族调制包络（`fileg_*` 或 `pitcheg_*`；SFZ 包络族片）。
fn read_eg(
    scopes: &Scopes<'_, '_>,
    prefix: &'static str,
    line: usize,
    warnings: &mut Vec<Warning>,
    cc_mods: &[CcMod],
) -> Result<EgDef, SfzError> {
    let has_eg_opcodes = match prefix {
        "fileg" => scopes.combined_mask.has_fileg(),
        "pitcheg" => scopes.combined_mask.has_pitcheg(),
        _ => scopes.has_prefix(prefix),
    };
    let has_family_cc = cc_mods.iter().any(|entry| match entry.target {
        ModTarget::Fileg(_) => prefix == "fileg",
        ModTarget::Pitcheg(_) => prefix == "pitcheg",
        _ => false,
    });
    if !has_eg_opcodes && !has_family_cc {
        return Ok(EgDef::default());
    }
    let time = |param: EgParam| {
        read_ampeg_time(
            scopes,
            eg_opcode_name(prefix, param),
            AMPEG_TIME_DEFAULT_SECONDS,
        )
    };
    let params = EgParams {
        delay: time(EgParam::Delay)?,
        start: read_ampeg_sustain(
            scopes,
            eg_opcode_name(prefix, EgParam::Start),
            AMPEG_START_DEFAULT_PERCENT,
        )?,
        attack: time(EgParam::Attack)?,
        hold: time(EgParam::Hold)?,
        decay: time(EgParam::Decay)?,
        sustain: read_ampeg_sustain(
            scopes,
            eg_opcode_name(prefix, EgParam::Sustain),
            EG_SUSTAIN_DEFAULT_PERCENT,
        )?,
        release: time(EgParam::Release)?,
        depth: read_i32(
            scopes,
            eg_opcode_name(prefix, EgParam::Depth),
            i64::from(EG_DEPTH_MIN_CENTS),
            i64::from(EG_DEPTH_MAX_CENTS),
            EG_DEPTH_DEFAULT_CENTS,
        )? as f32,
    };
    Ok(EgDef {
        params,
        vel2: read_eg_vel2(scopes, prefix, line, warnings)?,
        cc_mods: eg_cc_mods_for_family(prefix, cc_mods),
    })
}

/// ⭐ 归约一族的 `*_vel2<param>`（力度调制；与 [`read_ampeg_vel2_mods`] 同形）。
fn read_eg_vel2(
    scopes: &Scopes<'_, '_>,
    prefix: &str,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<[Option<f32>; EgParam::COUNT], SfzError> {
    let vel2_prefix = if prefix == "fileg" {
        "fileg_vel2"
    } else {
        "pitcheg_vel2"
    };
    let mut table: [Option<(f32, Option<Warning>)>; EgParam::COUNT] =
        core::array::from_fn(|_| None);
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in prefix_range(map, vel2_prefix) {
            let name = name.as_ref();
            let param_name = some_or_continue!(name.strip_prefix(vel2_prefix));
            let param = some_or_continue!(EgParam::from_name(param_name));
            scopes.note_consumed(name);
            table[param.index()] = Some(read_eg_vel2_delta(value.as_ref(), name, param, line)?);
        }
    }
    Ok(table.map(|entry| {
        let (delta, clamp_note) = entry?;
        if let Some(note) = clamp_note {
            warnings.push(note);
        }
        Some(delta)
    }))
}

/// 读一个 `*_vel2<param>` 的 `delta`（政策与 [`read_modulation_delta`] 同形，
fn read_eg_vel2_delta(
    raw: &str,
    name: &str,
    param: EgParam,
    line: usize,
) -> Result<(f32, Option<Warning>), SfzError> {
    let raw = raw.trim();
    let (number, scale) = match param.mod_unit() {
        ModUnit::Seconds => {
            if let Some(number) = strip_unit(raw, "ms") {
                (number, 1.0e-3_f32)
            } else if let Some(number) = strip_unit(raw, "s") {
                (number, 1.0_f32)
            } else {
                (raw, 1.0_f32)
            }
        }
        ModUnit::Percent => (strip_unit(raw, "%").unwrap_or(raw), 1.0_f32),
        _ => (raw, 1.0_f32),
    };
    let parsed = parse_modulation_float(number).ok_or_else(|| SfzError::InvalidFloat {
        line,
        opcode: name.to_string(),
        value: raw.to_string(),
    })?;
    if !parsed.is_finite() {
        return Err(SfzError::NonFiniteFloat {
            line,
            opcode: name.to_string(),
            value: raw.to_string(),
        });
    }
    let value = parsed * scale;
    let (min, max) = param.vel2_range();
    if (min..=max).contains(&value) {
        return Ok((value, None));
    }
    let clamped = value.clamp(min, max);
    Ok((
        clamped,
        Some(Warning::ClampedModulationDepth {
            line,
            opcode: name.to_string(),
            value: format!("{value}"),
            clamped: format!("{clamped}"),
        }),
    ))
}

/// v1 LFO 的全名（`&'static str`；与 [`eg_opcode_name`] 同款逐字列全）。
fn v1_lfo_name(prefix: &str, suffix: &str) -> &'static str {
    match (prefix, suffix) {
        ("amplfo", "delay") => "amplfo_delay",
        ("amplfo", "fade") => "amplfo_fade",
        ("amplfo", "freq") => "amplfo_freq",
        ("amplfo", "depth") => "amplfo_depth",
        ("amplfo", "depthchanaft") => "amplfo_depthchanaft",
        ("amplfo", "depthpolyaft") => "amplfo_depthpolyaft",
        ("amplfo", "freqchanaft") => "amplfo_freqchanaft",
        ("amplfo", "freqpolyaft") => "amplfo_freqpolyaft",
        ("fillfo", "delay") => "fillfo_delay",
        ("fillfo", "fade") => "fillfo_fade",
        ("fillfo", "freq") => "fillfo_freq",
        ("fillfo", "depth") => "fillfo_depth",
        ("fillfo", "depthchanaft") => "fillfo_depthchanaft",
        ("fillfo", "depthpolyaft") => "fillfo_depthpolyaft",
        ("fillfo", "freqchanaft") => "fillfo_freqchanaft",
        ("fillfo", "freqpolyaft") => "fillfo_freqpolyaft",
        ("pitchlfo", "delay") => "pitchlfo_delay",
        ("pitchlfo", "fade") => "pitchlfo_fade",
        ("pitchlfo", "freq") => "pitchlfo_freq",
        ("pitchlfo", "depth") => "pitchlfo_depth",
        ("pitchlfo", "depthchanaft") => "pitchlfo_depthchanaft",
        ("pitchlfo", "depthpolyaft") => "pitchlfo_depthpolyaft",
        ("pitchlfo", "freqchanaft") => "pitchlfo_freqchanaft",
        ("pitchlfo", "freqpolyaft") => "pitchlfo_freqpolyaft",
        _ => "lfo",
    }
}

/// LFO 静态值域表（v1 三族与可分配 `lfoN_*` 共用，T-FIX-2021038）：
/// delay/fade 秒、freq Hz 与 v1 规范域一致；目标深度复用调制 delta
/// 的既有界（pitch/cutoff/resonance/volume），不再无界静默接受。
const LFO_TIME_RANGE: (f32, f32) = (0.0, 100.0);
/// 见 [`LFO_TIME_RANGE`]。
const LFO_FREQ_RANGE: (f32, f32) = (0.0, 20.0);
/// LFO freq 的 CC 调制量值域（v1 `*_freqccN` 既有口径）。
const LFO_FREQ_DELTA_RANGE: (f32, f32) = (-200.0, 200.0);
/// amplfo depth 值域（dB；v1 规范域）。
const LFO_AMP_DEPTH_RANGE: (f32, f32) = (-10.0, 10.0);
/// fillfo/pitchlfo depth 值域（音分；v1 规范域）。
const LFO_CENTS_DEPTH_RANGE: (f32, f32) = (-1200.0, 1200.0);

/// 可分配 LFO 静态 opcode 的值域；非浮点静态 opcode ⇒ `None`。
fn generic_lfo_static_range(rest: &str) -> Option<(f32, f32)> {
    Some(match rest {
        "freq" => LFO_FREQ_RANGE,
        "delay" | "fade" => LFO_TIME_RANGE,
        "phase" => (0.0, 1.0),
        "pitch" => (MIN_TUNE_MODULATION_DELTA, MAX_TUNE_MODULATION_DELTA),
        "cutoff" => (MIN_CUTOFF_MODULATION_DELTA, MAX_CUTOFF_MODULATION_DELTA),
        "resonance" => (
            MIN_RESONANCE_MODULATION_DELTA,
            MAX_RESONANCE_MODULATION_DELTA,
        ),
        "volume" => (MIN_VOLUME_MODULATION_DELTA, MAX_VOLUME_MODULATION_DELTA),
        _ => return None,
    })
}

/// 可分配 LFO `_onccN` 调制量的值域（钳位+告警，口径同 v1 depthcc）：
/// 目标类同静态域；freq/delay/fade/phase 的 delta 可为负。
fn generic_lfo_delta_range(base: &str) -> Option<(f32, f32)> {
    Some(match base {
        "freq" => LFO_FREQ_DELTA_RANGE,
        "delay" | "fade" => (-LFO_TIME_RANGE.1, LFO_TIME_RANGE.1),
        "phase" => (-1.0, 1.0),
        _ => return generic_lfo_static_range(base),
    })
}

/// 读一个带域的 LFO 浮点 opcode（缺失 ⇒ 缺省；认不出/非有限/越界 ⇒ 明确
fn read_lfo_float(
    scopes: &Scopes<'_, '_>,
    name: &'static str,
    min: f32,
    max: f32,
    fallback: f32,
) -> Result<f32, SfzError> {
    match scopes.get(name) {
        Some(value) => {
            let parsed = value.as_f32()?;
            if !(min..=max).contains(&parsed) {
                return Err(SfzError::FloatOutOfRange {
                    line: value.line,
                    opcode: name.to_string(),
                    value: parsed,
                    min,
                    max,
                });
            }
            Ok(parsed)
        }
        None => Ok(fallback),
    }
}

/// 读一个原始字符串形式的 LFO 浮点数（**只**做语法与有限检查，⛔ 不查域）：
fn parse_lfo_number(raw: &str, name: &str, line: usize) -> Result<f32, SfzError> {
    let parsed = raw
        .trim()
        .parse::<f32>()
        .map_err(|_| SfzError::InvalidFloat {
            line,
            opcode: name.to_string(),
            value: raw.to_string(),
        })?;
    if !parsed.is_finite() {
        return Err(SfzError::NonFiniteFloat {
            line,
            opcode: name.to_string(),
            value: raw.to_string(),
        });
    }
    Ok(parsed)
}

/// 读一个原始字符串形式的 LFO 浮点量（迭代 opcode 表时用；政策同
fn parse_lfo_float(
    raw: &str,
    name: &str,
    min: f32,
    max: f32,
    line: usize,
) -> Result<f32, SfzError> {
    let parsed = parse_lfo_number(raw, name, line)?;
    if parsed < min || (max != f32::MAX && parsed > max) {
        return Err(SfzError::FloatOutOfRange {
            line,
            opcode: name.to_string(),
            value: parsed,
            min,
            max,
        });
    }
    Ok(parsed)
}

/// 读一个 LFO 的 **CC 调制量**（`*_depthccN` / `*_freqccN` 及其 `_onccN`
fn parse_lfo_modulation_float(
    raw: &str,
    name: &str,
    min: f32,
    max: f32,
    line: usize,
) -> Result<(f32, Option<Warning>), SfzError> {
    let parsed = parse_lfo_number(raw, name, line)?;
    if (min..=max).contains(&parsed) {
        return Ok((parsed, None));
    }
    let clamped = parsed.clamp(min, max);
    Ok((
        clamped,
        Some(Warning::ClampedModulationDepth {
            line,
            opcode: name.to_string(),
            value: format!("{parsed}"),
            clamped: format!("{clamped}"),
        }),
    ))
}

/// 归约一族 v1 LFO 的 `*_depthccN` / `*_freqccN`（含 `_onccN` 别名形）。
fn read_v1_lfo_cc(
    scopes: &Scopes<'_, '_>,
    prefix: &str,
    kind: &str,
    min: f32,
    max: f32,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<Vec<LfoCcMod>, SfzError> {
    let (plain_owned, oncc_owned, base_owned);
    let (plain, oncc, base): (&str, &str, &str) = match (prefix, kind) {
        ("amplfo", "depth") => ("amplfo_depthcc", "amplfo_depth_oncc", "amplfo_depth"),
        ("amplfo", "freq") => ("amplfo_freqcc", "amplfo_freq_oncc", "amplfo_freq"),
        ("fillfo", "depth") => ("fillfo_depthcc", "fillfo_depth_oncc", "fillfo_depth"),
        ("fillfo", "freq") => ("fillfo_freqcc", "fillfo_freq_oncc", "fillfo_freq"),
        ("pitchlfo", "depth") => ("pitchlfo_depthcc", "pitchlfo_depth_oncc", "pitchlfo_depth"),
        ("pitchlfo", "freq") => ("pitchlfo_freqcc", "pitchlfo_freq_oncc", "pitchlfo_freq"),
        _ => {
            plain_owned = format!("{prefix}_{kind}cc");
            oncc_owned = format!("{prefix}_{kind}_oncc");
            base_owned = format!("{prefix}_{kind}");
            (&plain_owned, &oncc_owned, &base_owned)
        }
    };
    let mut table: BTreeMap<u8, (f32, Option<Warning>)> = BTreeMap::new();
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in prefix_range(map, base) {
            let name = name.as_ref();
            let digits =
                some_or_continue!(name.strip_prefix(plain).or_else(|| name.strip_prefix(oncc)));
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            scopes.note_consumed(name);
            let cc = parse_modulation_cc(digits, name, line)?;
            table.insert(
                cc,
                parse_lfo_modulation_float(value.as_ref(), name, min, max, line)?,
            );
        }
    }
    Ok(table
        .into_iter()
        .map(|(cc, (delta, clamp_note))| {
            if let Some(note) = clamp_note {
                warnings.push(note);
            }
            LfoCcMod { cc, delta }
        })
        .collect())
}

/// ⭐ 归约一族 v1 LFO（`amplfo` / `fillfo` / `pitchlfo` 共用一份实现）。
fn read_v1_lfo(
    scopes: &Scopes<'_, '_>,
    prefix: &'static str,
    depth_min: f32,
    depth_max: f32,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<V1Lfo, SfzError> {
    let has_lfo = match prefix {
        "amplfo" => scopes.combined_mask.has_amplfo(),
        "fillfo" => scopes.combined_mask.has_fillfo(),
        "pitchlfo" => scopes.combined_mask.has_pitchlfo(),
        _ => scopes.has_prefix(prefix),
    };
    if !has_lfo {
        return Ok(V1Lfo::default());
    }
    let ranged = |suffix: &'static str, min: f32, max: f32| {
        read_lfo_float(scopes, v1_lfo_name(prefix, suffix), min, max, 0.0)
    };
    let depth_chanaft = ranged("depthchanaft", depth_min, depth_max)?;
    let depth_polyaft = ranged("depthpolyaft", depth_min, depth_max)?;
    let freq_chanaft = ranged(
        "freqchanaft",
        LFO_FREQ_DELTA_RANGE.0,
        LFO_FREQ_DELTA_RANGE.1,
    )?;
    let freq_polyaft = ranged(
        "freqpolyaft",
        LFO_FREQ_DELTA_RANGE.0,
        LFO_FREQ_DELTA_RANGE.1,
    )?;
    for (suffix, val) in [
        ("depthchanaft", depth_chanaft),
        ("depthpolyaft", depth_polyaft),
        ("freqchanaft", freq_chanaft),
        ("freqpolyaft", freq_polyaft),
    ] {
        if val != 0.0 {
            warnings.push(Warning::UnsupportedOpcode {
                line,
                name: format!("{prefix}_{suffix}"),
                feature: "SFZ v1 LFO aftertouch modulation is parsed but not applied",
            });
        }
    }
    Ok(V1Lfo {
        delay: ranged("delay", LFO_TIME_RANGE.0, LFO_TIME_RANGE.1)?,
        fade: ranged("fade", LFO_TIME_RANGE.0, LFO_TIME_RANGE.1)?,
        freq: ranged("freq", LFO_FREQ_RANGE.0, LFO_FREQ_RANGE.1)?,
        depth: ranged("depth", depth_min, depth_max)?,
        depth_cc: read_v1_lfo_cc(
            scopes, prefix, "depth", depth_min, depth_max, line, warnings,
        )?,
        freq_cc: read_v1_lfo_cc(
            scopes,
            prefix,
            "freq",
            LFO_FREQ_DELTA_RANGE.0,
            LFO_FREQ_DELTA_RANGE.1,
            line,
            warnings,
        )?,
        depth_chanaft,
        depth_polyaft,
        freq_chanaft,
        freq_polyaft,
    })
}

/// 识别 `lfoN_<rest>` 名字：返回 `(N, rest)`；不是这个形状 ⇒ `None`。
fn parse_generic_lfo_name(name: &str) -> Option<(u32, &str)> {
    let after = name.strip_prefix("lfo")?;
    let digit_len = after.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_len == 0 {
        return None;
    }
    let (digits, rest) = after.split_at(digit_len);
    let rest = rest.strip_prefix('_')?;
    let index: u32 = digits.parse().ok()?;
    Some((index, rest))
}

/// ⭐ 归约全部可分配 LFO（`lfoN_*`；SFZ LFO 片，审计 C22）。
fn read_generic_lfos(
    scopes: &Scopes<'_, '_>,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<Vec<GenericLfo>, SfzError> {
    if !scopes.combined_mask.has_generic_lfo() {
        return Ok(Vec::new());
    }
    let mut steps: BTreeMap<u32, BTreeMap<u32, f32>> = BTreeMap::new();
    let mut table: BTreeMap<u32, GenericLfo> = BTreeMap::new();
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in prefix_range(map, "lfo") {
            let name = name.as_ref();
            let Some((index, rest)) = parse_generic_lfo_name(name) else {
                continue;
            };
            if rest.contains("_smoothcc") || rest.contains("_stepcc") {
                continue;
            }
            let raw = value.as_ref();
            if let Some((base, digits)) = rest.split_once("_oncc") {
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                if !matches!(
                    base,
                    "pitch"
                        | "cutoff"
                        | "resonance"
                        | "volume"
                        | "freq"
                        | "delay"
                        | "fade"
                        | "phase"
                ) {
                    continue;
                }
                let cc = parse_modulation_cc(digits, name, line)?;
                let (min, max) = generic_lfo_delta_range(base).unwrap_or((f32::MIN, f32::MAX));
                let (delta, clamp_note) = parse_lfo_modulation_float(raw, name, min, max, line)?;
                if let Some(note) = clamp_note {
                    warnings.push(note);
                }
                let entry = table
                    .entry(index)
                    .or_insert_with(|| GenericLfo::empty(index));
                let slot = match base {
                    "pitch" => &mut entry.pitch_oncc,
                    "cutoff" => &mut entry.cutoff_oncc,
                    "resonance" => &mut entry.resonance_oncc,
                    "volume" => &mut entry.volume_oncc,
                    "freq" => &mut entry.freq_oncc,
                    "delay" => &mut entry.delay_oncc,
                    "fade" => &mut entry.fade_oncc,
                    "phase" => &mut entry.phase_oncc,
                    _ => continue,
                };
                slot.retain(|item| item.cc != cc);
                slot.push(LfoCcMod { cc, delta });
                slot.sort_by_key(|item| item.cc);
                scopes.note_consumed(name);
                continue;
            }
            if let Some(digits) = rest.strip_prefix("step")
                && !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
            {
                let step_index: u32 = digits.parse().map_err(|_| SfzError::InvalidInteger {
                    line,
                    opcode: name.to_string(),
                    value: digits.to_string(),
                })?;
                let level = parse_lfo_float(raw, name, -100.0, 100.0, line)?;
                steps.entry(index).or_default().insert(step_index, level);
                table
                    .entry(index)
                    .or_insert_with(|| GenericLfo::empty(index));
                scopes.note_consumed(name);
                continue;
            }
            if !matches!(
                rest,
                "wave"
                    | "freq"
                    | "delay"
                    | "fade"
                    | "phase"
                    | "pitch"
                    | "cutoff"
                    | "resonance"
                    | "volume"
                    | "count"
                    | "steps"
            ) {
                continue;
            }
            scopes.note_consumed(name);
            let entry = table
                .entry(index)
                .or_insert_with(|| GenericLfo::empty(index));
            match rest {
                "wave" => {
                    let parsed = parse_int(raw).ok_or_else(|| SfzError::InvalidInteger {
                        line,
                        opcode: name.to_string(),
                        value: raw.to_string(),
                    })?;
                    entry.wave =
                        LfoWave::from_index(parsed).ok_or_else(|| SfzError::InvalidOption {
                            line,
                            opcode: name.to_string(),
                            value: raw.to_string(),
                            allowed: "0, 1, 2, 3, 4, 5, 6, 7",
                        })?;
                }
                _ if generic_lfo_static_range(rest).is_some() => {
                    let (min, max) = generic_lfo_static_range(rest).expect("checked above");
                    let parsed = parse_lfo_float(raw, name, min, max, line)?;
                    match rest {
                        "freq" => entry.freq = parsed,
                        "delay" => entry.delay = parsed,
                        "fade" => entry.fade = parsed,
                        "phase" => entry.phase = parsed,
                        "pitch" => entry.pitch = parsed,
                        "cutoff" => entry.cutoff = parsed,
                        "resonance" => entry.resonance = parsed,
                        "volume" => entry.volume = parsed,
                        _ => {}
                    }
                }
                "count" => {
                    let parsed = parse_int(raw).ok_or_else(|| SfzError::InvalidInteger {
                        line,
                        opcode: name.to_string(),
                        value: raw.to_string(),
                    })?;
                    if parsed < 1 {
                        return Err(SfzError::IntegerOutOfRange {
                            line,
                            opcode: name.to_string(),
                            value: parsed,
                            min: 1,
                            max: i64::from(u32::MAX),
                        });
                    }
                    entry.count = Some(parsed as u32);
                }
                "steps" => {
                    let parsed = parse_int(raw).ok_or_else(|| SfzError::InvalidInteger {
                        line,
                        opcode: name.to_string(),
                        value: raw.to_string(),
                    })?;
                    if parsed < 0 {
                        return Err(SfzError::IntegerOutOfRange {
                            line,
                            opcode: name.to_string(),
                            value: parsed,
                            min: 0,
                            max: i64::from(u32::MAX),
                        });
                    }
                    warnings.push(Warning::UnsupportedOpcode {
                        line,
                        name: name.to_string(),
                        feature: "SFZ v2 generic LFO step count (lfoN_steps) is parsed but not applied",
                    });
                }
                _ => {}
            }
        }
    }
    for (index, step_map) in steps {
        if let Some(entry) = table.get_mut(&index) {
            entry.steps = step_map.into_values().collect();
        }
    }
    Ok(table.into_values().collect())
}

/// 解析 `ccN` / `_onccN` / `_curveccN` 里的 **CC 号**（`0..=255`，见
fn parse_modulation_cc(digits: &str, name: &str, line: usize) -> Result<u8, SfzError> {
    let cc = digits
        .parse::<u16>()
        .map_err(|_| SfzError::IntegerOutOfRange {
            line,
            opcode: name.to_string(),
            value: digits.parse::<i64>().unwrap_or(i64::MAX),
            min: 0,
            max: i64::from(MAX_MODULATION_CC),
        })?;
    if cc > MAX_MODULATION_CC {
        return Err(SfzError::IntegerOutOfRange {
            line,
            opcode: name.to_string(),
            value: i64::from(cc),
            min: 0,
            max: i64::from(MAX_MODULATION_CC),
        });
    }
    Ok(cc as u8)
}

/// 读 `delta`（`ampeg_*ccN` / `ampeg_*_onccN` / ⭐ `amplitude_*` / ⭐⭐ `tune_*` 的取值）。
fn read_modulation_delta(
    raw: &str,
    name: &str,
    target: ModTarget,
    line: usize,
) -> Result<(f32, Option<Warning>), SfzError> {
    let raw = raw.trim();
    let (number, scale) = match target.mod_unit() {
        ModUnit::Seconds => {
            if let Some(number) = strip_unit(raw, "ms") {
                (number, 1.0e-3_f32)
            } else if let Some(number) = strip_unit(raw, "s") {
                (number, 1.0_f32)
            } else {
                (raw, 1.0_f32)
            }
        }
        ModUnit::Percent => (strip_unit(raw, "%").unwrap_or(raw), 1.0_f32),
        ModUnit::Cents => (raw, 1.0_f32),
        ModUnit::Decibels => (raw, 1.0_f32),
        ModUnit::Hertz => (raw, 1.0_f32),
    };
    let parsed = parse_modulation_float(number).ok_or_else(|| SfzError::InvalidFloat {
        line,
        opcode: name.to_string(),
        value: raw.to_string(),
    })?;
    if !parsed.is_finite() {
        return Err(SfzError::NonFiniteFloat {
            line,
            opcode: name.to_string(),
            value: raw.to_string(),
        });
    }
    let value = parsed * scale;
    let (min, max) = target.delta_range();
    if (min..=max).contains(&value) {
        return Ok((value, None));
    }
    let clamped = value.clamp(min, max);
    Ok((
        clamped,
        Some(Warning::ClampedModulationDepth {
            line,
            opcode: name.to_string(),
            value: format!("{value}"),
            clamped: format!("{clamped}"),
        }),
    ))
}

/// 读调制量的浮点：**严格 `parse::<f32>()` 优先**；只有严格解析失败、且文本以
fn parse_modulation_float(text: &str) -> Option<f32> {
    let trimmed = text.trim();
    if let Ok(value) = trimmed.parse::<f32>() {
        return Some(value);
    }
    let without_trailing_dot = trimmed.strip_suffix('.')?;
    without_trailing_dot.parse::<f32>().ok()
}

/// 读 `_curveccN` 的**曲线下标**（整数，`0..=255`；`ampeg_attackccN` 页 Modulation 表）。
fn read_modulation_curve_index(raw: &str, name: &str, line: usize) -> Result<u8, SfzError> {
    let text = raw.trim();
    let parsed = text.parse::<i64>().map_err(|_| SfzError::InvalidInteger {
        line,
        opcode: name.to_string(),
        value: text.to_string(),
    })?;
    if !(0..=i64::from(MAX_MODULATION_CURVE_INDEX)).contains(&parsed) {
        return Err(SfzError::IntegerOutOfRange {
            line,
            opcode: name.to_string(),
            value: parsed,
            min: 0,
            max: i64::from(MAX_MODULATION_CURVE_INDEX),
        });
    }
    Ok(parsed as u8)
}

#[cfg(test)]
mod sw_previous_tests {
    use super::*;

    #[test]
    fn sw_previous_matches_true_legato_interval_transitions() {
        let sfz = "
<master>
<group> trigger=first
<region> sample=erhu_d4_attack.wav key=62
<region> sample=erhu_e4_attack.wav key=64
<group> trigger=legato
<region> sample=erhu_d4_to_e4_slide.wav key=64 sw_previous=62
<region> sample=erhu_f4_to_e4_slide.wav key=64 sw_previous=65
";
        let inst = crate::parse_text(sfz, &crate::ParseLimits::default())
            .expect("valid sfz with sw_previous");
        let first_q = RegionQuery::new(64, 100).with_held_notes(0);
        let first_m = inst.region_for_with(first_q).expect("first note matches");
        assert_eq!(first_m.sample, "erhu_e4_attack.wav");

        let leg_up = RegionQuery::new(64, 100)
            .with_held_notes(1)
            .with_previous_note(62);
        let up_m = inst.region_for_with(leg_up).expect("legato up matches");
        assert_eq!(up_m.sample, "erhu_d4_to_e4_slide.wav");

        let leg_down = RegionQuery::new(64, 100)
            .with_held_notes(1)
            .with_previous_note(65);
        let down_m = inst.region_for_with(leg_down).expect("legato down matches");
        assert_eq!(down_m.sample, "erhu_f4_to_e4_slide.wav");
    }
}

impl Instrument<'_> {
    /// 对所有未显式声明 `amp_veltrack` 的 region 应用工程级默认力度曲线（REQ-04），
    /// 返回应用默认值的 region 数量（显式写过 `amp_veltrack` 的 region 保持原样）。
    pub fn apply_default_amp_veltrack(&mut self, default_veltrack: f32) -> usize {
        let clamped = if default_veltrack.is_finite() {
            default_veltrack.clamp(AMP_VELTRACK_MIN, AMP_VELTRACK_MAX)
        } else {
            AMP_VELTRACK_DEFAULT
        };
        let mut applied = 0_usize;
        for region in &mut self.regions {
            if region.amp_veltrack_default_applied {
                region.amp_veltrack = clamped;
                applied += 1;
            }
        }
        applied
    }
}

#[cfg(test)]
mod default_amp_veltrack_tests {
    use crate::parser::{ParseLimits, parse_text};

    #[test]
    fn apply_default_amp_veltrack_only_overrides_undeclared_regions() {
        let sfz_text =
            "<region> sample=a.wav key=60\n<region> sample=b.wav key=62 amp_veltrack=75\n";
        let mut inst = parse_text(sfz_text, &ParseLimits::default()).expect("parse sfz");
        assert_eq!(inst.regions.len(), 2);
        assert!(inst.regions[0].amp_veltrack_default_applied);
        assert!(!inst.regions[1].amp_veltrack_default_applied);

        let applied = inst.apply_default_amp_veltrack(crate::velocity::AMP_VELTRACK_LINEAR);
        assert_eq!(applied, 1);
        assert!((inst.regions[0].amp_veltrack - 50.0).abs() < 1e-6);
        assert!((inst.regions[1].amp_veltrack - 75.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod sfz_opcode_case_and_scoped_volume_tests {
    use crate::parser::{ParseLimits, Warning, parse_text};

    #[test]
    fn uppercase_sample_and_mixed_case_opcodes_are_recognized() {
        let text = "<region> Sample=112-Shanai.wav Key=60 LoKey=60 HiKey=60\n";
        let inst = parse_text(text, &ParseLimits::default()).expect("uppercase Sample must parse");
        assert_eq!(inst.regions.len(), 1);
        assert_eq!(inst.regions[0].sample, "112-Shanai.wav");
        assert_eq!(inst.regions[0].lokey, 60);
        assert_eq!(inst.regions[0].hikey, 60);
        assert!(
            !inst.warnings().iter().any(|warning| matches!(
                warning,
                Warning::UnknownOpcode { .. } | Warning::RegionWithoutSample { .. }
            )),
            "unexpected warnings: {:?}",
            inst.warnings()
        );
    }

    #[test]
    fn scoped_volume_out_of_range_is_clamped_with_warning() {
        let text = "<global> Global_Volume=-200\n<master> MASTER_VOLUME=7.5\n<group> group_volume=9\n<region> sample=a.wav\n";
        let inst = parse_text(text, &ParseLimits::default())
            .expect("out-of-range scoped volumes must clamp, not reject");
        assert_eq!(inst.regions.len(), 1);
        let expected =
            super::db_to_linear(-144.0) * super::db_to_linear(6.0) * super::db_to_linear(6.0);
        assert!(
            (inst.regions[0].scope_gain - expected).abs() <= 1e-6,
            "scope_gain {} != {expected}",
            inst.regions[0].scope_gain
        );
        let clamped: Vec<(&str, &str, &str)> = inst
            .warnings()
            .iter()
            .filter_map(|warning| match warning {
                Warning::ClampedStaticValue {
                    opcode,
                    value,
                    clamped,
                    ..
                } => Some((opcode.as_str(), value.as_str(), clamped.as_str())),
                _ => None,
            })
            .collect();
        assert!(
            clamped.contains(&("global_volume", "-200", "-144")),
            "{clamped:?}"
        );
        assert!(
            clamped.contains(&("master_volume", "7.5", "6")),
            "{clamped:?}"
        );
        assert!(clamped.contains(&("group_volume", "9", "6")), "{clamped:?}");
    }
}

#[cfg(test)]
mod zero_cutoff_bypass_warning_tests {
    use crate::parser::{ParseLimits, Warning, parse_text};

    #[test]
    fn t20270101_zero_cutoff_and_cutoff2_warn_bypass() {
        let text = "<region> sample=a.wav cutoff=0 cutoff2=0\n\
                    <region> sample=b.wav cutoff=800 cutoff2=1200\n";
        let inst = parse_text(text, &ParseLimits::default()).expect("parse sfz");
        assert_eq!(inst.regions.len(), 2);
        let zero: Vec<&str> = inst
            .warnings()
            .iter()
            .filter_map(|warning| match warning {
                Warning::ZeroCutoffBypassesFilter { opcode, .. } => Some(opcode.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            zero,
            ["cutoff", "cutoff2"],
            "warnings: {:?}",
            inst.warnings()
        );
        // 行为不变：0 仍是整级旁通（全频通过），正截止照常生效。
        assert_eq!(inst.regions[0].filter_cutoff(60, 100), None);
        assert_eq!(inst.regions[0].filter_cutoff2(60, 100), None);
        assert_eq!(inst.regions[1].filter_cutoff(60, 100), Some(800.0));
        assert_eq!(inst.regions[1].filter_cutoff2(60, 100), Some(1200.0));
        // 披露文案点名旁通与全频通过。
        let shown: Vec<String> = inst.warnings().iter().map(ToString::to_string).collect();
        assert!(
            shown.iter().any(|w| w.contains("`cutoff=0`")
                && w.contains("bypasses the filter entirely")
                && w.contains("full-range unfiltered")),
            "{shown:?}"
        );
        assert!(shown.iter().any(|w| w.contains("`cutoff2=0`")), "{shown:?}");
    }
}

#[cfg(test)]
mod filter_gain_disclosure_tests {
    use crate::parser::{ParseLimits, Warning, parse_text};

    #[test]
    fn non_eq_filter_and_bypassed_filter_with_nonzero_gain_warn() {
        let text = "<region> sample=a.wav cutoff=1000 fil_gain=12\n\
                    <region> sample=b.wav cutoff2=1000 fil2_gain=6\n\
                    <region> sample=c.wav fil_gain=6\n\
                    <region> sample=d.wav cutoff=0 fil_gain=6\n";
        let inst = parse_text(text, &ParseLimits::default()).expect("in-range gains parse");
        assert_eq!(inst.regions.len(), 4);
        let ignored: Vec<(&str, &str, bool)> = inst
            .warnings()
            .iter()
            .filter_map(|warning| match warning {
                Warning::FilterGainIgnored {
                    opcode,
                    filter_type,
                    active_cutoff,
                    ..
                } => Some((opcode.as_str(), filter_type.as_str(), *active_cutoff)),
                _ => None,
            })
            .collect();
        assert_eq!(ignored.len(), 4, "warnings: {:?}", inst.warnings());
        assert!(ignored.contains(&("fil_gain", "lpf_2p", true)));
        assert!(ignored.contains(&("fil2_gain", "lpf_2p", true)));
        assert_eq!(
            ignored
                .iter()
                .filter(|(op, _, active)| *op == "fil_gain" && !active)
                .count(),
            2
        );
        let shown: Vec<String> = inst.warnings().iter().map(ToString::to_string).collect();
        assert!(
            shown.iter().any(|w| w.contains("`fil_gain=12`")
                && w.contains("`fil_type=lpf_2p`")
                && w.contains("lsh/hsh/peq")),
            "{shown:?}"
        );
        assert!(
            shown
                .iter()
                .any(|w| w.contains("`fil2_gain=6`") && w.contains("`fil2_type=lpf_2p`")),
            "{shown:?}"
        );
        assert!(
            shown
                .iter()
                .any(|w| w.contains("`fil_gain=6`") && w.contains("`cutoff` is absent or 0")),
            "{shown:?}"
        );
    }

    #[test]
    fn eq_filter_types_consume_gain_without_warning() {
        let text = "<region> sample=a.wav fil_type=lsh cutoff=800 fil_gain=12\n\
                    <region> sample=b.wav fil_type=hsh cutoff=1200 fil_gain=-6\n\
                    <region> sample=c.wav fil_type=peq cutoff=1000 fil_gain=6\n";
        let inst = parse_text(text, &ParseLimits::default()).expect("eq filters parse");
        assert!(
            !inst
                .warnings()
                .iter()
                .any(|warning| matches!(warning, Warning::FilterGainIgnored { .. })),
            "eq filter gains must not warn: {:?}",
            inst.warnings()
        );
        assert_eq!(inst.regions[0].fil_gain, 12.0);
        assert_eq!(inst.regions[1].fil_gain, -6.0);
        assert_eq!(inst.regions[2].fil_gain, 6.0);
    }

    #[test]
    fn out_of_range_filter_gain_is_clamped_with_warning() {
        for (key, bad, clamped) in [
            ("fil_gain", "1000000000", 96.0_f32),
            ("fil_gain", "-100", -96.0),
            ("fil2_gain", "1000000000", 96.0),
        ] {
            let text = format!("<region> sample=a.wav cutoff=1000 cutoff2=1000 {key}={bad}\n");
            let inst = parse_text(&text, &ParseLimits::default())
                .expect("out-of-range filter gain clamps with warning, not silent");
            let gain = if key == "fil_gain" {
                inst.regions[0].fil_gain
            } else {
                inst.regions[0].fil2_gain
            };
            assert_eq!(gain, clamped, "{key}={bad} must clamp to {clamped}");
            assert!(
                inst.warnings().iter().any(|warning| matches!(
                    warning,
                    Warning::ClampedStaticValue { opcode, value, clamped: shown, .. }
                        if opcode == key && value == bad && shown == &format!("{clamped}")
                )),
                "{key}={bad}: missing clamp warning: {:?}",
                inst.warnings()
            );
        }
    }
}
