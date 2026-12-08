//! 可播放的 SFZ 乐器模型：`<region>` 归约与确定性 region 选择。
//!
//! 规范来源 (Normative): `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` ROAD-M2-005 /
//! ROAD-M2-006；确定性要求见 `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` [ARCH-DET-001]
//! （同一输入必须得到同一结果，禁止随机数）。
//!
//! 语义移植来源 (learn-from, MIT): `groove/src/audio/sfz/**`（TypeScript, 2,979 行）——
//! 只借鉴 `keyswitch` / `include` / `define` / CC gate / 轮替的**语义**，Rust 重写。
//! 见 `docs/ledger/legacy-reuse-audit.md`：该目录**代码不复用**。
//!
//! 默认值全部取自 sfzformat 的机器可读 opcode 表 `_data/sfz/syntax.yml`
//! （`pitch_keycenter` 默认 60、`lokey` 0、`hikey` 127、`lovel` 0、`hivel` 127、
//! `lochan` 1、`hichan` 16、`seq_length` 1、`seq_position` 1、`lorand` 0、`hirand` 1、
//! `tune` 0、`transpose` 0、`pitch_keytrack` 100、`amp_keytrack` 0、`amp_keycenter` 60、
//! `fil_type` `lpf_2p`、`resonance` 0、`fil_gain` 0、`fil_keytrack` 0、
//! `fil_keycenter` 60、`fil_veltrack` 0；`cutoff` **无数值缺省**——缺失即滤波禁用，
//! 见 [`Region::cutoff`]）。
//!
//! ## ⚠ 三处**登记在案**的缺省偏离（⛔ 不是静默降级）
//!
//! | # | opcode | 规范缺省 | 本仓 | 依据 |
//! | :--- | :--- | :--- | :--- | :--- |
//! | ① | `loop_mode` | 有 loop 元数据时 `loop_continuous` | [`LoopMode::NoLoop`] | 本 crate 不读音频文件元数据（零重依赖），见 [`LoopMode`] 文档 |
//! | ② | `off_time` | `0.006` | 保留 `None`（"没说"）＋ [`Region::effective_off_time`] 回退 | 与"显式 0"分开，见 [`Region::off_time`] |
//! | ③ | ⭐ `ampeg_release` | `0.001` | ⭐ **`0`**（[`AMPEG_RELEASE_DEFAULT_SECONDS`]） | ⭐ 任务单 `#92` 裁决第 3 条：缺省必须让"没有 `ampeg_*`"的既有输出**逐位不变**；`0.001` 秒在 48 kHz 上是 48 帧斜坡，会改逐位读数 |
//!
//! ⚠ 这三处都只在**opcode 没出现**时生效：显式取值（含显式 `0`）一律原样读入。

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
use std::collections::{BTreeMap, BTreeSet};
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
    AMPEG_MOD_CAP, AmpegParam, CcMod, MAX_MODULATION_CC, MAX_MODULATION_CURVE_INDEX, ModTarget,
    ModUnit, ModulationForm, VarMode, VarTarget, VariableMod, VariableSource, bake_cc_mods,
    parse_modulation_name,
};
use crate::parser::Warning;
use crate::parser::{OpcodeMap, OpcodeValue, parse_int};
use crate::velocity::{
    AMP_VELTRACK_DEFAULT, AMP_VELTRACK_MAX, AMP_VELTRACK_MIN, MAX_VELCURVE_AMPLITUDE,
    MAX_VELCURVE_INDEX, MIN_VELCURVE_AMPLITUDE, MIN_VELCURVE_INDEX, VelocityCurve, veltrack_gain,
};

/// 循环模式。取值与默认语义见 <https://sfzformat.com/opcodes/loop_mode/>。
///
/// 规范默认值是「文件无 loop 元数据时 `no_loop`，有 loop 时 `loop_continuous`」；
/// 本 crate 不读音频文件元数据（依赖预算：零重依赖），因此**缺省为 [`LoopMode::NoLoop`]**，
/// 该边界记在 `docs/ledger/sfz-core-notes.md`。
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
///
/// 规范事实（<https://sfzformat.com/opcodes/end/>）：默认 `unspecified`（播到采样末尾）；
/// `end` **是含端点的**（「`end` is inclusive, so if set to 133000, the sample will play
/// all samples up to and including 133000」）；`end=-1` 时「the sample will not play」，
/// 但该 region **仍然被触发**，因此可以用 `group` / `off_by` 关掉别的 region。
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
///
/// 出处：<https://sfzformat.com/opcodes/direction/>（`Options: forward, reverse`）。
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
///
/// 出处：<https://sfzformat.com/opcodes/fil_type/>。v1 选项六个
/// （`lpf_1p` / `hpf_1p` / `lpf_2p` / `hpf_2p` / `bpf_2p` / `brf_2p`）；
/// v2 追加 `bpf_1p` / `brf_1p` / `apf_1p` / `lpf_2p_sv` / `hpf_2p_sv` /
/// `bpf_2p_sv` / `brf_2p_sv` / `pkf_2p` / `lpf_4p` / `hpf_4p` / `lpf_6p` /
/// `hpf_6p` / `comb` / `pink`；ARIA 追加 `lsh` / `hsh` / `peq`。
///
/// ⭐ **全部 23 个规范值都能解析且全部有 DSP 实现**（2026-11-24，T-FIX-278
/// 解析；2026-12-05，T-FIX-2006225 补齐最后 8 个）：白名单
/// [`Self::OPTIONS`] 与规范逐个对齐 —— 合法 SFZ 乐器⛔ 不会因为用了某个规范
/// 滤波器类型而**整份装载失败**。23 个是 v1 六个 ＋ `lpf_4p` / `hpf_4p` /
/// `lpf_6p` / `hpf_6p` ＋ `apf_1p` ＋ `pkf_2p` / `lsh` / `hsh` / `peq` ＋
/// 后补的 `bpf_1p` / `brf_1p` / `lpf_2p_sv` / `hpf_2p_sv` / `bpf_2p_sv` /
/// `brf_2p_sv` / `comb` / `pink`（[`Self::is_implemented`] 恒为 `true`）。
///
/// ⚠ **未实现类型 ≠ 未知类型**：规范外的未知字符串仍然**响亮报错**
/// （[`SfzError::InvalidOption`]）；规范内 23 个全部解析成功且有 DSP 实现，
/// [`Region::fil_type`] 原样保留、DSP 侧按类型滤波，控制面装载回执
/// （`yeban_load_sfz` 的 `unsupportedFilterTypes[]`）恒为空（能力报告机制保留，
/// 供未来新增类型复用）。
/// 拓扑取舍（⛔ 不静默近似）：`*_sv` 是状态变量拓扑（相位/谐振与 RBJ 不同，
/// 走 TPT/SVF 分子分母）、`comb` 是单节基模共振（高次梳齿不在本版结构内）、
/// `pink` 是三极点并联求和（Paul Kellet 系数，截止不参与）、`bpf_1p` /
/// `brf_1p` 是温和 Q 的 RBJ 带通/陷波节逼近 —— 各自的取舍见 `yeban-dsp` 的
/// `voice_filter` 模块文档。
///
/// 系数口径（规范只给类型名与白名单，系数设计属实现口径，本仓明记）：
/// * `pkf_2p`：RBJ 峰值 EQ，**峰值增益 ＝ `resonance`**（本仓"截止处峰值增益"
///   的统一定义；v2 没有给它的 gain opcode），`Q = 1`（v2 无带宽 opcode ⇒
///   常量，见 `yeban-dsp` 的 `PKF_Q`）；
/// * `lsh` / `hsh` / `peq`（ARIA）：增益取 [`Region::fil_gain`]（规范正文逐字
///   "used by the additional ARIA extension filter types lsh … hsh … peq"），
///   `peq` 的 `resonance` 再定带宽（Q ＝ `10^(dB/20)`，与带通同式），架子
///   斜率固定 `S = 1`（与 `yeban-dsp` 的通道条 EQ 同一套 RBJ 公式）。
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
    ///
    /// 落点是 `yeban-dsp::voice_filter::VoiceFilterKind::Allpass1p`：
    /// `H(z) = (a + z⁻¹)/(1 + a z⁻¹)`，`a = (tan(π fc / sr) − 1)/(tan(π fc / sr) + 1)`
    /// （一阶全通的标准形态，与 SFZ 规范"allpass"一致：规范只给类型名与
    /// 白名单，不给系数设计 ⇒ 系数是实现口径，本仓明记）。
    /// `resonance` 对一阶全通无意义（没有峰），与 1p 低通/高通同口径忽略。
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
    /// `resonance` 定带宽（Q ＝ `10^(dB/20)`）。
    Peaking,
}

impl FilterType {
    /// 白名单（`opcode=value` 的大小写不敏感匹配集合；**与规范 23 个值逐个
    /// 对齐**，顺序即 <https://sfzformat.com/opcodes/fil_type/> 的列出序）。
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
    /// 字符串才报错；规范内 23 个全部实现，见枚举文档）。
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

    /// ⭐ 本仓是否有该类型的 DSP 实现。
    ///
    /// T-FIX-2006225 起 23 个规范类型**全部**为 `true`（`false` 只留给未来
    /// 新增的未实现类型：届时解析成功但滤波**直通**，控制面装载回执必须在
    /// `unsupportedFilterTypes[]` 里点名，⛔ 不能靠解析失败替代能力报告）。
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
///
/// 规范只有三个值：`peak`（缺省，三段参数带通峰）、`lshelf`（低频架）、
/// `hshelf`（高频架）。三者都映射到 `yeban-dsp` 既有的三段 EQ 拓扑
/// （峰值 / RBJ 低频架 / RBJ 高频架），⛔ 不另立近似拓扑。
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
/// <https://sfzformat.com/opcodes/eqN_mode/>）。
///
/// `hz`（缺省）：`eqN_freq_onccN` / `eqN_vel2freq` 的增量按赫兹相加；
/// `cents`：同一批量按音分解释，相对静态中心频率做等比换算。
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
///
/// 语义与 SFZ 的 `_onccN` 同一条：CC 在 `0..=127` 上线性归一，增量按 `cc/127`
/// 折算；未提供 CC 探针（`None`）时增量不施加（与 `_oncc` 一律“未给出 = 0”
/// 的既有口径一致）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqCcDelta {
    /// MIDI CC 号（`0..=127`）。
    pub cc: u8,
    /// CC=127 时的增量（Hz / 八度 / dB，随所属参数而定）。
    pub amount: f32,
}

/// ⭐ **ARIA EQ 的单段静态参数与调制量**（`eq1_*` / `eq2_*` / `eq3_*`）。
///
/// 出处 <https://sfzformat.com/opcodes/> 的 EQ 表：
/// * `eqN_freq`：Hz，缺省 `eq1=50` / `eq2=500` / `eq3=5000`，Range `0..=30000`；
/// * `eqN_bw`：带宽（八度），缺省 1，Range `0.001..=4`；
/// * `eqN_gain`：dB，缺省 0，Range `-96..=24`；
/// * `eqN_gainccN`（别名 `eqN_gain_onccN`）与 `eqN_vel2gain`；
/// * `eqN_type`：`peak` / `lshelf` / `hshelf`（[`EqBandType`]）；
/// * `eqN_mode`：`hz` / `cents`（[`EqFreqMode`]）。
///
/// `var01_*` 不在本族内，见 `docs/ledger/sfz-opcode-gaps-notes.md` 的未支持清单。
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
/// 带宽 1 八度，增益 0 dB（<https://sfzformat.com/opcodes/> 的 EQ 表）。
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
    ///
    /// 调制顺序与 `_oncc` / `vel2` 的既有口径同一条：静态基准 ＋ 力度增量
    /// （`× velocity/127`）＋ CC 增量（`× cc/127`）；`cc == None` ⇒ CC 增量
    /// 不施加（⛔ 不把“没有探针”猜成 0）。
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
            // `cents`：offset 相对静态中心频率按 1200 音分/倍频换算。
            // 未给调制时 offset=0 ⇒ 逐位等于静态值。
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
            // 有增益调制（即使静态 0 dB）也必须进 DSP：否则 `eq1_gain_oncc77`
            // 在 CC 变化时永远没有效果（issue 的核心判据之一）。
            active: gain_db != 0.0 || self.gain_oncc.is_some() || self.gain_vel2 != 0.0,
        }
    }
}

/// region 收到的 MIDI 事件：`trigger` 门控的**事件口径**。
///
/// 本枚举只描述「发生了哪一类事件」，不含「由哪个 region 播放」的判断 ——
/// 后者是 [`Trigger::responds_to`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerEvent {
    /// 一个 note-on。
    NoteOn,
    /// 一个 note-off。
    ///
    /// `pedal_down` 报告延音踏板此刻是否踩下：规范里 `trigger=release` 的 region
    /// 「will play on note-off **or** sustain pedal off」，因此踏板踩下时它**不**发声
    /// （等踏板松开再报一次本事件）；`release_key` 则完全忽略踏板。
    /// 出处：<https://sfzformat.com/opcodes/trigger/>。
    NoteOff {
        /// 延音踏板此刻是否踩下。
        pedal_down: bool,
    },
    /// ⭐ **CC 事件跨过 `on_loccN` / `on_hiccN` 触发门**（T-FIX-2006224）。
    ///
    /// `old` / `new` 是同一条 CC 变化前后的 7 位值。只报**跨入**闭区间的那一步
    /// （旧值在区间外、新值在区间内）；区间内继续走同向消息不重复触发。
    ControlChange {
        /// 控制器号（`0..=127`）。
        controller: u8,
        /// 变化前的 7 位值。
        old: u8,
        /// 变化后的 7 位值。
        new: u8,
    },
    /// ⭐ **延音踏板松开**（CC64 从 >= 64 落到 < 64；本片）。
    ///
    /// 与 `NoteOff { pedal_down: false }` 的**唯一**差别：它不是「某个键松开」，而是
    /// 「踏板松开、把踏板期间挂住的键真正放掉」。
    ///
    /// 规范逐字（<https://sfzformat.com/opcodes/trigger/>）：`release` 在
    /// "note-off **or** sustain pedal off" 时发声；`release_key` 是 "same as release,
    /// but is not affected by sustain pedal" ⇒ 踏板松开时**只**有 `release` 响，
    /// ⛔ 不能重复播 `release_key` 的采样（那是另一个事件的音量）。
    PedalUp,
}

/// `trigger` opcode：region 由哪一类 MIDI 事件触发。
///
/// 规范事实（<https://sfzformat.com/opcodes/trigger/>）：
/// `attack` 是缺省值；`first` / `legato` 也是 note-on 家族，但额外要求
/// 「触发时有没有**其它**音符按着」；`release` 由 note-off / 踏板松开触发；
/// `release_key`（SFZ v2）由 note-off 触发并**忽略**踏板。
///
/// 同一页还规定：`trigger=release` / `release_key` 的 region
/// 「will play as if `loop_mode` was set to `one_shot`」。该覆盖由
/// [`Region::effective_loop_mode`] 实现。
///
/// **本切片刻意不建模**（登记在 `docs/ledger/sfz-core-notes.md`）：
/// ARIA / DropZone 要求 release region 存在「对应的 attack region」才发声，
/// 并按 `rt_decay` 缩放音量；规范自己写明这一族行为
/// 「varies considerably between SFZ players」。本 crate 只做**事件门控**，
/// 不发明「对应 attack region」的判定。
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
    /// 且按规范强制 `loop_mode=one_shot`。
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
            // 踏板踩下时 `release` 不发声，等踏板松开 —— **键松开**或**踏板松开**都算。
            Trigger::Release => matches!(
                event,
                TriggerEvent::NoteOff { pedal_down: false } | TriggerEvent::PedalUp
            ),
            // `release_key` 忽略踏板：只认**键**松开（`NoteOff`），⛔ 不认 `PedalUp`。
            Trigger::ReleaseKey => matches!(event, TriggerEvent::NoteOff { .. }),
        }
    }

    /// `first` / `legato` 的「其它按住的音符数」门控是否满足；其它取值恒 `true`。
    ///
    /// `held_notes` 是**其它**音符的当前按住数，由调用方给出。严格策略与
    /// [`RegionQuery`] 的 keyswitch / CC 门控一致：region 需要该状态而查询没有提供时
    /// 返回 `false` —— 不猜「大概没有别的音」，也不悄悄发声。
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
///
/// 出处：<https://sfzformat.com/opcodes/off_time/> 的表格（Type = float，Default = 0.006，
/// 无 Range）以及同页正文第一句 "When `off_mode` is set to `time`, this specifies the
/// fadeout time for regions being muted by voice-stealing"。
///
/// **它不是 [ARCH-RT-004] 的 3 ms 窃取淡出常量**：3 ms 是本 crate 在窃取路径上的工程常量
/// （见 `crate::voice_pool::StealFade`），本常量只是 [`Region::off_time`] 缺省时的回退值，
/// 由消费方决定何时使用。两者不互相改写。
pub const OFF_TIME_DEFAULT_SECONDS: f32 = 0.006;

/// `off_curve` 的规范缺省值（vendor 口径，<https://sfzformat.com/opcodes/off_curve/>）。
pub const OFF_CURVE_DEFAULT: i32 = 10;

/// `off_shape` 的规范缺省值（<https://sfzformat.com/opcodes/off_shape/>）。
///
/// ⚠ 它是**负数**（曲线的弯曲方向），⛔ 不是长度；长度是 [`OFF_TIME_DEFAULT_SECONDS`]。
pub const OFF_SHAPE_DEFAULT: f32 = -10.3616;

// ---------------------------------------------------------------------------
// ⭐ `ampeg_*`（幅度包络；任务单 `#92`）：单位、取值域与缺省
// ---------------------------------------------------------------------------

/// `ampeg_attack` / `ampeg_hold` / `ampeg_decay` 的规范缺省值，单位**秒**（`0`）。
///
/// 出处：三个格式页的表格行都是 `Default = 0, Range = 0 to 100, Unit = seconds`
/// （<https://sfzformat.com/opcodes/ampeg_attack/>、
/// <https://sfzformat.com/opcodes/ampeg_hold/>、
/// <https://sfzformat.com/opcodes/ampeg_decay/>）。
pub const AMPEG_TIME_DEFAULT_SECONDS: f32 = 0.0;

/// `ampeg_sustain` 的规范缺省值，单位**百分比**（`100`）。
///
/// 出处：<https://sfzformat.com/opcodes/ampeg_sustain/> 的表格行
/// （Type = float，Default = 100，Range = 0 to 100，Unit = %）。
pub const AMPEG_SUSTAIN_DEFAULT_PERCENT: f32 = 100.0;

/// ⭐ `ampeg_start` 的规范缺省值，单位**百分比**（`0`；SFZ 包络族片）。
///
/// 出处：<https://sfzformat.com/opcodes/ampeg_start/> 的表格行
/// （Type = float，Default = 0，Range = 0 to 100，Unit = %）。
/// ⚠ 与 [`AMPEG_SUSTAIN_DEFAULT_PERCENT`] 不同：`start` 是包络的**起始**电平，
/// 缺省 0 ＝ 从静默起音（与接线前逐位相同）。
pub const AMPEG_START_DEFAULT_PERCENT: f32 = 0.0;

/// ⭐ `fileg_sustain` / `pitcheg_sustain` 的规范缺省值，单位**百分比**（`0`）。
///
/// 出处：<https://sfzformat.com/opcodes/fileg_sustain/> 的表格行
/// （Type = float，Default = **0**，Range = 0 to 100，Unit = %）。
/// ⚠ 与 `ampeg_sustain` 的 100 **不同**（调制包络的静止位是 `start`，见 [`crate::eg`]）。
pub const EG_SUSTAIN_DEFAULT_PERCENT: f32 = 0.0;

/// ⭐ `fileg_depth` / `pitcheg_depth` 的规范缺省（音分，`0`）与取值域（整数）。
///
/// 出处：<https://sfzformat.com/opcodes/fileg_depth/> 的表格行
/// （Type = **integer**，Default = 0，Range = **-12000 to 12000**，Unit = cents）。
pub const EG_DEPTH_DEFAULT_CENTS: i32 = 0;
/// `fileg_depth` / `pitcheg_depth` 的规范下界（音分）。
pub const EG_DEPTH_MIN_CENTS: i32 = -12000;
/// `fileg_depth` / `pitcheg_depth` 的规范上界（音分）。
pub const EG_DEPTH_MAX_CENTS: i32 = 12000;

/// ⭐ `ampeg_release` 的**本仓**缺省值，单位**秒**（`0`）—— ⚠ **与规范缺省 `0.001` 不同**。
///
/// 出处（规范）：<https://sfzformat.com/opcodes/ampeg_release/> 的表格行是
/// `Default = 0.001, Range = 0 to 100, Unit = seconds`（同页正文另记 ARIA 用 `0.03`）。
///
/// # 为什么本仓取 `0`（一处**有裁决依据**的登记偏离）
///
/// 规范缺省 `0.001` 秒在 48 kHz 上是 **48 帧**的释放斜坡 ⇒ 只要文件里**没有** `ampeg_*`，
/// 今天"note-off ＝ `end_sample` 硬停"的输出就会**逐位改变**。任务单 `#92` 的裁决第 3 条
/// 明确要求「**未指定**（opcode 根本不出现）⇒ 用默认值」，给出的例子正是
/// 「无 `ampeg_release` ⇒ 今天的 `end_sample` 行为不变」。
///
/// 取 `0` 之后，"五个字段全在各自缺省上"恰好等于**透明包络**（各段零长、`sustain`
/// 100 %）⇒ 缺省路径与"没有包络"**一字不差**（引擎侧逐位判据 `S37`/`S33`）。
/// ⚠ 这不是"静默降级"：`ampeg_release` **显式写出**时（哪怕是 `0`）一律按
/// [`Region::ampeg_release`] 原样读入，⛔ 不静默改写；只有**根本没出现**这个 opcode 时
/// 才落到本常量。
pub const AMPEG_RELEASE_DEFAULT_SECONDS: f32 = 0.0;

/// **`amplitude` 的规范值域下界**（%）。
///
/// 出处逐字 <https://sfzformat.com/opcodes/amplitude/> 的表行
/// （`amplitude`｜ARIA｜float｜Default = 100｜**Range = 0 to 100**｜Unit = %）。
pub const AMPLITUDE_MIN_PERCENT: f32 = 0.0;

/// **`amplitude` 的规范值域上界**（%）。
pub const AMPLITUDE_MAX_PERCENT: f32 = 100.0;

/// ⭐ **`amplitude` 的规范缺省**（任务单 `#115`）：**100**（单位 %）。
///
/// 出处逐字 <https://sfzformat.com/opcodes/amplitude/> 的表行
/// （`amplitude`｜ARIA｜float｜**Default = 100**｜Range = 0 to 100｜Unit = %）。
///
/// 取 `100` 的效果：`amplitude_gain = amplitude / 100 == 1.0` ⇒ 最外层乘子恰 `1.0`
/// ⇒ **没有 `amplitude` 的文件逐位不变**（IEEE：任何有限值 × `1.0` 恒等）。
/// ⚠ **显式写出**时（含 `amplitude=0`）在装载期按规范域 `0..=100` 执法：
/// 域内原样；越界有限值钳到端点并记 [`Warning::ClampedStaticValue`]
/// （ISS-MX3395J4-C1D8B0）。非有限 / 不可解析仍走 `as_f32` 的明确 `Err`。
pub const AMPLITUDE_DEFAULT_PERCENT: f32 = 100.0;

/// `amp_random` 的取值下界（dB）。
///
/// ⚠ **规范表格写的是 `0 to 24`**；本仓把下界放宽到 **−24** 的唯一理由是**登记语料里真的**
/// 有人写了负值：`assets/samples/freepats-button-accordion-hn/PRESET Button Accordion HN
/// tuned.sfz:51` 的 `<group>` 段有 `amp_random=-6`（2026-11-16 实测，1 处 / 1 个文件）。
/// 严格按规范拒收会让那份乐器**整份不可加载**（连它上方 47 行正常的 attack 区域一起）；
/// 本仓对"语料里真实存在、旧行为能加载"的写法取**保可加载**（与 `#206` 容忍
/// `-1.6.` 同一条纪律），并把读数交给**同一条公式**：
/// `10 ^ (−(rand × amp_random) / 20)` 在负值时给出 `[0, +|amp_random|] dB` 的**提升**
/// —— ⛔ 不新造第二套语义、⛔ 不静默当 0。
///
/// 越界（`< −24` 或 `> 24`）仍是明确 [`SfzError::FloatOutOfRange`]，⛔ 不钳位。
pub const AMP_RANDOM_MIN_DB: f32 = -24.0;

/// `amp_random` 的规范取值上界（dB；格式页 Range `0 to 24`）。
///
/// 越界是明确 [`SfzError::FloatOutOfRange`]，⛔ 不静默钳位（与 `amp_veltrack` 同口径）。
/// 缺省 `0` ⇒ 随机音量乘子恰 `1.0` ⇒ 没有该 opcode 的文件**逐位不变**。
pub const AMP_RANDOM_MAX_DB: f32 = 24.0;

/// `rt_decay` 的规范取值上界（dB/秒；格式页 Range `0 to 200`）。
///
/// 越界是明确 [`SfzError::FloatOutOfRange`]，⛔ 不静默钳位。缺省 `0` ⇒ 乘子恰 `1.0`
/// ⇒ 没有该 opcode 的文件**逐位不变**。
pub const RT_DECAY_MAX_DB: f32 = 200.0;

/// ⭐ **`lorand` 的规范缺省**：**0**。
///
/// 出处逐字 <https://sfzformat.com/opcodes/lorand> 的表行
/// （`lorand`｜SFZ v1｜float｜**Default = 0**｜Range = 0 to 1）。
///
/// 取 `0` 的效果：与 [`HIRAND_DEFAULT`] 合起来，缺省区间恰是完整的 `[0, 1)`
/// ⇒ 没有 `lorand` / `hirand` 的文件在随机轮替门上**恒通过**（见
/// [`Region::accepts_rand`]），既有选择结果逐位不变。
pub const LORAND_DEFAULT: f32 = 0.0;

/// ⭐ **`hirand` 的规范缺省**：**1**。
///
/// 出处逐字 <https://sfzformat.com/opcodes/hirand> 的表行
/// （`hirand`｜SFZ v1｜float｜**Default = 1**｜Range = 0 to 1）。
/// 触发随机数恒落在 `[0, 1)`（见 [`trigger_rand`]）⇒ 上界 `1` 永不截断。
pub const HIRAND_DEFAULT: f32 = 1.0;

/// ⭐ **`pitch_keytrack` 的规范缺省**：**100**（音分/键）。
///
/// 出处逐字 <https://sfzformat.com/opcodes/pitch_keytrack/> 的表行
/// （`pitch_keytrack`｜SFZ v1｜integer｜**Default = 100**｜Range = -1200 to 1200｜
/// Unit = cents）；同页正文："Setting this value to zero means that all notes
/// in the region will play the same pitch"。
///
/// 取 `100` 的效果：每键恰好一个半音 ⇒ 与接线前的速率公式
/// （恒按 100 计算，见 [`Region::pitch_ratio`]）在全键盘上**逐位相同**。
pub const PITCH_KEYTRACK_DEFAULT: i32 = 100;

/// ⭐ **`amp_keytrack` 的规范缺省**：**0**（dB/键）。
///
/// 出处逐字 <https://sfzformat.com/opcodes/amp_keytrack/> 的表行
/// （`amp_keytrack`｜SFZ v1｜float｜**Default = 0**｜Range = -96 to 12｜Unit = dB）。
///
/// 取 `0` 的效果：键位增益偏移恒 0 dB ⇒ 因子恰 `1.0` ⇒ 没有该 opcode 的
/// 文件在增益链上**逐位不变**（见 [`crate::playback::keytrack_gain_factor`]）。
pub const AMP_KEYTRACK_DEFAULT: f32 = 0.0;

/// `amp_keytrack` 的规范取值下界（dB/键；格式页 Range `-96 to 12`）。
///
/// 越界是明确 [`SfzError::FloatOutOfRange`]，⛔ 不静默钳位（与 `amp_veltrack` 同一条口径）。
pub const AMP_KEYTRACK_MIN: f32 = -96.0;

/// `amp_keytrack` 的规范取值上界（dB/键；格式页 Range `-96 to 12`）。
pub const AMP_KEYTRACK_MAX: f32 = 12.0;

/// ⭐ **`amp_keycenter` 的规范缺省**：**60**。
///
/// 出处逐字 <https://sfzformat.com/opcodes/amp_keycenter/> 的表行
/// （`amp_keycenter`｜SFZ v1｜integer｜**Default = 60**｜Range = 0 to 127）；
/// 同页正文："In this key, the amplifier keyboard tracking will have no effect."
pub const AMP_KEYCENTER_DEFAULT: i32 = 60;

/// ⭐ **`fil_type` 的规范缺省**：`lpf_2p`。
///
/// 出处逐字 <https://sfzformat.com/opcodes/fil_type/> 的表行
/// （`fil_type`｜SFZ v1｜string｜**Default = lpf_2p**）。
/// ⚠ 缺省类型只在 `cutoff` **出现**时才有意义：`cutoff` 缺失 ⇒ 滤波禁用
/// （见 [`Region::cutoff`]），类型字段本身不激活任何处理。
pub const FIL_TYPE_DEFAULT: FilterType = FilterType::Lowpass2p;

/// ⭐ **`resonance` 的规范缺省**：**0**（dB）。
///
/// 出处逐字 <https://sfzformat.com/opcodes/resonance/> 的表行
/// （`resonance`｜SFZ v1｜float｜**Default = 0**｜Range = 0 to 40｜Unit = dB）。
pub const RESONANCE_DEFAULT_DB: f32 = 0.0;

/// ⭐ **`fil_gain` 的规范缺省**：**0** dB。
///
/// 出处逐字 <https://sfzformat.com/opcodes/fil_gain/> 的表行
/// （`fil_gain`｜ARIA｜float｜**Default = 0**｜Range 空白｜dB）。同页正文：
/// "Gain for lsh, hsh and peq filter types" —— 只有三种 ARIA 类型消费它；
/// `pkf_2p` 的峰值增益走 `resonance`（v2 没有给它的 gain opcode）。
///
/// ⚠ 规范**没有给 Range**（表里那一格是空白）⇒ 解析层只验"有限浮点"
/// （[`SfzError::NonFiniteFloat`]），⛔ 不发明值域；DSP 侧对荒谬值做防御性
/// 钳制（见 `yeban-dsp` 的 `GAIN_DB_RANGE`），与 `resonance` 的兜底同口径。
/// 缺省 0 dB ⇒ 架子/峰值滤波的系数退化为恒等（响应 0 dB），与不写该 opcode
/// 逐位相同。
pub const FIL_GAIN_DEFAULT_DB: f32 = 0.0;

/// `resonance` 的规范取值下界（dB；格式页 Range `0 to 40`）。
///
/// 越界是明确 [`SfzError::FloatOutOfRange`]，⛔ 不静默钳位（与 `amp_keytrack` 同一条口径）。
pub const RESONANCE_MIN_DB: f32 = 0.0;

/// `resonance` 的规范取值上界（dB；格式页 Range `0 to 40`）。
pub const RESONANCE_MAX_DB: f32 = 40.0;

/// ⭐ **`fil_keytrack` 的规范缺省**：**0**（音分/键）。
///
/// 出处逐字 <https://sfzformat.com/opcodes/fil_keytrack/> 的表行
/// （`fil_keytrack`｜SFZ v1｜integer｜**Default = 0**｜Range = 0 to 1200｜
/// Unit = cents）。⚠ 格式页注明 sforzando 接受负值；本仓按表 Range 校验，
/// 负值响亮报错（分歧登记在此，⛔ 不静默放行）。
pub const FIL_KEYTRACK_DEFAULT: i32 = 0;

/// `fil_keytrack` 的规范取值下界（音分/键；格式页 Range `0 to 1200`）。
pub const FIL_KEYTRACK_MIN: i32 = 0;

/// `fil_keytrack` 的规范取值上界（音分/键；格式页 Range `0 to 1200`）。
pub const FIL_KEYTRACK_MAX: i32 = 1200;

/// ⭐ **`fil_keycenter` 的规范缺省**：**60**。
///
/// 出处逐字 <https://sfzformat.com/opcodes/fil_keycenter/> 的表行
/// （`fil_keycenter`｜SFZ v1｜integer｜**Default = 60**｜Range = 0 to 127）；
/// 同页示例含音名写法（`fil_keycenter=E3`）⇒ 走 `as_note` 路径，与
/// `sw_default` 同一条口径。
pub const FIL_KEYCENTER_DEFAULT: i32 = 60;

/// ⭐ **`fil_veltrack` 的规范缺省**：**0**（音分）。
///
/// 出处逐字 <https://sfzformat.com/opcodes/fil_veltrack/> 的表行
/// （`fil_veltrack`｜SFZ v1｜integer｜**Default = 0**｜Range = -9600 to 9600｜
/// Unit = cents）。语义：力度 0→127 时截止频率总偏移量（音分），求值见
/// [`crate::playback::filter_cutoff_hz`]。
pub const FIL_VELTRACK_DEFAULT: i32 = 0;

/// `fil_veltrack` 的规范取值下界（音分；格式页 Range `-9600 to 9600`）。
pub const FIL_VELTRACK_MIN: i32 = -9600;

/// `fil_veltrack` 的规范取值上界（音分；格式页 Range `-9600 to 9600`）。
pub const FIL_VELTRACK_MAX: i32 = 9600;

/// `ampeg_attack` / `ampeg_hold` / `ampeg_decay` / `ampeg_release` 的规范取值上界，
/// 单位**秒**（四个格式页的 Range 都是 `0 to 100`）。
///
/// 越界是明确 [`SfzError::FloatOutOfRange`]，⛔ 不静默钳位（与 `amp_veltrack` 同一条口径）；
/// 负时长是明确 [`SfzError::InvalidDuration`]（与 `off_time` 同一条口径）。
pub const AMPEG_TIME_MAX_SECONDS: f32 = 100.0;

/// `ampeg_sustain` 的规范取值上界，单位**百分比**（格式页 Range = `0 to 100`）。
///
/// 越界是明确 [`SfzError::FloatOutOfRange`]，⛔ 不静默钳位。
pub const AMPEG_SUSTAIN_MAX_PERCENT: f32 = 100.0;

/// `bend_up` opcode 的规范缺省值，单位**音分**。
///
/// 出处：<https://sfzformat.com/opcodes/bend_up/> 的表格行
/// （Type = integer，Default = 200，Range = -9600 to 9600，Unit = cents）。
/// 同页正文界定了语义："Pitch bend range when Bend Wheel or Joystick is moved up,
/// in cents"，并写明取值可为负："If `bend_up` is negative, then moving the pitch wheel
/// up will cause the pitch to move down."
pub const BEND_UP_DEFAULT_CENTS: i32 = 200;

/// `bend_down` opcode 的规范缺省值，单位**音分**。
///
/// 出处：<https://sfzformat.com/opcodes/bend_down/> 的表格行
/// （Type = integer，Default = -200，Range = -9600 to 9600，Unit = cents）。
/// 同页正文："Pitch bend range when Bend Wheel or Joystick is moved down, in cents"，
/// 并写明取正值的用途："Positive values of `bend_down` can be useful with instruments
/// such as zithers or guitars ... this way, moving the pitch wheel in either direction
/// will result in a realistic-sounding upwards bend." —— 因此本 crate **不**把
/// "`bend_down` 必须非正"当校验，登记语料里也确有 `bend_down=1200`（19 次）。
pub const BEND_DOWN_DEFAULT_CENTS: i32 = -200;

/// `bend_up` / `bend_down` opcode 的规范取值域端点，单位**音分**。
///
/// 两个格式页的表格 Range 都是 `-9600 to 9600`（＝ ±8 个八度）；越界是明确
/// [`SfzError::IntegerOutOfRange`]，**不**静默钳位（与 `tune` / `transpose` 同一条口径）。
pub const BEND_RANGE_MAX_CENTS: i32 = 9600;

/// 弯音轮处于中位（未弯音）的 MIDI 值。
///
/// 弯音轮是 14 位量（0..=16383），中位是 8192；本 crate 只接收已归约到
/// `0..=127` 的**单一**弯音量（见 [`Region::bend_cents`]），其中位是 [`PITCH_BEND_CENTER`]。
pub const PITCH_BEND_CENTER: u8 = 64;

/// `off_mode` opcode：region 被**关断**时声部如何结束。
///
/// 取值集合与缺省值取自登记语料的 opcode 普查（三个取值 `normal` / `fast` / `time`，
/// 出现次数为 818 / 87 / 4，合计 909），见
/// `docs/ledger/sfz-core-notes.md` 第 11 节；格式出处
/// <https://sfzformat.com/opcodes/off_mode/>。
///
/// **出处分工**：取值集合、出现次数与缺省值 `fast` 来自上面那份**登记语料普查**；
/// 三个取值各自的含义来自上面那个**格式页**。其中「`fast` ＝ 立刻结束」一条另有台账佐证：
/// 同节写明缺省值 `fast`「与现行为等价」，而现行为就是在关断时立刻结束声部。
///
/// 格式页正文第一句界定了这一族 opcode 的作用面：它决定「region 如何被 `off_by`
/// opcode 关断」，而不是 note-off 的包络释放：
///
/// - [`OffMode::Fast`]（缺省）：立刻关断声部；release 设置不起作用。
/// - [`OffMode::Normal`]：进入 release 阶段 —— 所有包络发生器进入 release，
///   声部在**放大器包络**耗尽时结束（需要包络，引擎侧）。
/// - [`OffMode::Time`]（ARIA 扩展）：用一段**与采样 release 无关**的时间关断声部，
///   时长由 [`Region::off_time`] 给出（缺省 `OFF_TIME_DEFAULT_SECONDS`）。
///   格式页写明该时长同样落在声部窃取的淡出路径上：
///   "this specifies the fadeout time for regions being muted by voice-stealing"
///   （<https://sfzformat.com/opcodes/off_time/>）。
///
/// **本 crate 只做类型化建模，不决定包络 / 淡化的实现**（那属于引擎侧）。
/// 因此 [`OffMode::Time`] 的时长不与 [ARCH-RT-004] 的 3 ms 窃取淡出冲突：
/// 后者是本 crate 在窃取路径上给出的工程常量，本 crate 不读取采样字节、也不实现淡化。
/// 消费方得到的是一条明确契约：只有 [`OffMode::Fast`] 允许立刻切断声部。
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
    ///
    /// 另外两个取值要求一段放大器包络 release（`normal`）或一段由 `off_time`
    /// 给定的淡化时长（`time`），因此调用方**不得**把它们当成立刻切断
    /// —— 这正是规范区分三者的目的。
    #[must_use]
    pub fn cuts_voice_immediately(self) -> bool {
        self == Self::Fast
    }
}

/// `note_polyphony` 与 `note_selfmask` 的归约：**同一音高**上的同时发声数限制。
///
/// 规范来源（两页同属 SFZ v2 的 `Instrument Settings` / `Voice Lifecycle` 类）：
///
/// - <https://sfzformat.com/opcodes/note_polyphony/>：表格行是
///   Type = integer、Default = N/A、Range = 空。正文规定检查的**键**是
///   polyphony group（`group` / `polyphony_group`，无 group 时按 `group=0` 处理）：
///   "The note polyphony is checked within a polyphony group, set by the `group` or
///   `polyphony_group` opcodes. If no group is specified on the region (or its group,
///   master or globally) the note polyphony applies to the default group as if
///   `group=0` was specified."
/// - <https://sfzformat.com/opcodes/note_selfmask/>：表格行是
///   Type = string、Default = `on`、Options = `on, off`。正文规定缺省（`on`）行为是
///   "higher-or-equal-velocity notes turn off lower-velocity notes, but lower-velocity
///   notes do not turn off higher-velocity notes. A new note will always play."；
///   设为 `off` 时 "notes turn off notes with the same pitch regardless of velocity,
///   which ... does ensure that note polyphony is always preserved within the set limit"。
///
/// # 工程裁决（规范只对 `note_polyphony=1` 给出逐步规则）
///
/// 规范正文只用 `note_polyphony=1` 举例。本 crate 把同一条规则推广成「把同键在场数降到
/// `limit` 为止」：反复结束**资格最优**的在场声部，直到「在场数 + 新声部」不再超过
/// `limit`；若已无有资格的在场声部，则停止 —— 此时新声部**照常发声**（规范原句
/// "A new note will always play."），在场数可以超过 `limit`。资格由 [`NotePolyphony::masks`]
/// 给出（`self_mask` 为真时只允许结束力度**不高于**新声部的在场声部）。
/// 选择顺序由 [`crate::voice_pool::VoicePool::apply_note_polyphony`] 规定
/// （力度最低 → 触发最早 → 槽位下标最小），保证 [ARCH-DET-001] 的确定性。
///
/// # `limit = 0` 的读法（登记语料佐证的工程裁决）
///
/// 规范表格的 Range 为空，正文没有定义 `note_polyphony=0`。登记语料里 `0` 出现 26 次，
/// 且用法是**复位**：`virtuosity-drums` 的映射文件在 `<master>` 里先写
/// `note_polyphony=0`，随后对需要限制的 `<master>` 段再写 `note_polyphony=6`；
/// 若 `0` 意为「零个声部」则那些段将完全无声。因此本 crate 把 `0` 读成
/// [**不限制**](NotePolyphony::is_unlimited)，与「未给出」同义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotePolyphony {
    /// `note_polyphony` 的最大同时发声数（原样取值）；`0` 表示不限制。
    pub limit: u32,
    /// `note_selfmask`（规范缺省 `true` ＝ `on`）。
    ///
    /// `true` 时只有力度不高于新声部的在场声部可被结束；`false` 时同音高的在场声部
    /// **不分力度**都可被结束，因此限制是严格上限。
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
    ///
    /// `self_mask` 为真时是规范缺省的「高力度关掉低力度」：仅当
    /// `existing <= new`。为假时（`note_selfmask=off`）恒为真。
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
/// **跨所有音高**的同时发声数上限。与 [`NotePolyphony`] 的分工见下。
///
/// # 规范出处与语义
///
/// - <https://sfzformat.com/opcodes/polyphony/>：Type = integer、Default = N/A、Range = N/A。
///   逐字："Polyphony voice limit. This can be applied to all regions under a header such as
///   `global` or `group` or to regions which have the same `group` opcode value set." ⇒ 检查的
///   **键是 group**（与 [`NotePolyphony`] 相同），但限制**不分音高**：该 group 内所有在场声部
///   一起计入上限（而 [`NotePolyphony`] 只数同一音高）。
/// - 规范还定义三个特殊文本值 `legato_high` / `legato_last` / `legato_low`（上限 1 ＋ 选择
///   策略）。**本 crate 明确不支持这三个文本值**：遇到即由 `as_int` 抛 `InvalidInteger`，
///   ⛔ 不静默当 0/1 处理、⛔ 不静默忽略（见 [`read_polyphony`]）。登记语料里 `polyphony`
///   只有整数 `1/3/4/5/6`，无一例文本值。
///
/// # 与 [`NotePolyphony`] 的区别（⛔ 不是别名）
///
/// | opcode | 键 | 计数的声部 | 让位语义 |
/// | --- | --- | --- | --- |
/// | `polyphony`（本类型） | `group` | 该 group **所有音高** | 硬上限：在场数降到 `limit` 以下，无力度资格限制 |
/// | `note_polyphony` | `group` × 音高 | 该 group **同一音高** | hint：`note_selfmask` 限制谁可被结束 |
///
/// 两者可同时生效（规范："It's also possible to use both in combination."），各算各的、
/// ⛔ 不互相覆盖。
///
/// # `limit = 0` 的读法
///
/// 与 [`NotePolyphony`] 同口径：`0` 读成**不限制**（与「未给出」同义）。登记语料里没有
/// `polyphony=0`，但保持同族 opcode 的一致性。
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
///
/// 规范（<https://sfzformat.com/legacy/>）把 `delay_ccN` 的取值域定为
/// `-100 to 100`（秒），负值可以把区域提前（相对 `delay` 基值）；
/// 本类型保存的是**满量程（CC=127）时的秒数**，求值见
/// [`Region::delay_seconds_at`]。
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
/// 资格，设计见 `docs/ledger/sfz-core-notes.md` §14.4）。
///
/// 只有 [`Self::NoteName`] 的 region 才有资格当检测证据：数字写法的作者说的就是
/// 数字，不存在记法可猜；音名拼写的作者心里有一套记法（IPN 或 Yamaha），
/// 正是待判对象。出处按「显式 `pitch_keycenter` 优先、否则 `key` 推导、两者
/// 都没写 ⇒ [`Self::Default`]」取，与 `pitch_keycenter` 本身的取值优先级同源。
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
    ///
    /// 分派与 [`crate::parser::parse_note`] 逐字同界：数字路径的首字符只可能是
    /// 数字或 `+` / `-`，音名路径的首字符必然是 ASCII 字母（`A`–`G`，含升降号
    /// 拼写的首字母）⇒ 看首字符即可，不重跑一遍解析。
    fn of(value: &OpcodeValue<'_>) -> Self {
        match value.as_str().trim_start().chars().next() {
            Some(c) if c.is_ascii_alphabetic() => Self::NoteName,
            _ => Self::Numeric,
        }
    }
}

/// 一个可播放的 `<region>`。
///
/// 字符串字段用 [`Cow`]：无 `$VAR` 宏替换时是 `Borrowed`（零拷贝借用源缓冲），
/// 只有发生文本替换时才拥有所有权。
///
/// 采样播放的数值换算（音高比 / 步进比 / 线性增益 / 循环窗口）见
/// [`crate::playback`]。
#[derive(Debug, Clone, PartialEq)]
pub struct Region<'a> {
    /// `sample` opcode 的原始取值（未拼接 `default_path`）。
    pub sample: Cow<'a, str>,
    /// 本 region 的 `<region>` 段头**行号**（1 起算；由解析器 `region_line` 传入）。
    ///
    /// 与同一文件里被跳过的 `#include`（[`crate::parser::IncludeIssue::line`]）和
    /// 未知 opcode（[`crate::parser::Warning::UnknownOpcode`]）同一条行号口径。
    /// ⛔ 不是 opcode 自身行号：同一 region 的多行 opcode 共用一个段头行。
    pub line: usize,
    /// ⭐ region 的**效果发送量**（`effect1..4`，百分比 0..=100，原样；缺省 0）。
    ///
    /// 语义按 `ADR-0077` D2：这是**加性发送** —— 干声不扣，总线收 `干 × send%`。
    /// 消费方：`yeban-engine` 的摊平表与效果总线（`SfzVoicePool::buses`）。
    /// `[0.0; 4]` ⇒ 一切既有行为逐位不变。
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
    /// [`Self::pitch_keycenter`] 同源记下，⛔ 不是事后从数字反推（数字反推不出写法）。
    pub pitch_keycenter_spelling: KeycenterSpelling,
    /// 本 region 归约时点实际生效的**文件自带移位** (a)（半音，
    /// ＝当时有效 `<control>` 段的 `note_offset + octave_offset × 12`）。
    ///
    /// ⛔ 不含**外部移位**（解析入参，见
    /// [`crate::parser::parse_text_with_external_shift`]）：本字段回答的是
    /// 「文件自己声明了什么」，供装载回执报告 (a) 层（§14.4）。位置语义下
    /// 不同 region 可以吃到不同的 (a) ⇒ 逐 region 记，不压成乐器级单值。
    pub declared_note_shift: i32,
    /// `false` 表示 `key=-1`：该 region 不由音符触发（例如纯 CC 触发）。
    pub trigger_by_note: bool,
    /// `trigger`：该 region 由哪一类 MIDI 事件触发（缺省 [`Trigger::Attack`]）。
    ///
    /// 与 [`Region::trigger_by_note`] 的分工：`trigger_by_note` 是 `key=-1`
    /// 的布尔投影（「是否由音符触发**这件事**」），本字段是 `trigger` opcode 的原样取值
    /// （「由 note-on 还是 note-off 触发」）。二者都成立才在对应事件上播放。
    pub trigger: Trigger,
    /// `off_mode`：note-off / `off_by` 关断到达时声部如何结束（缺省 [`OffMode::Fast`]）。
    ///
    /// 与 [`Region::effective_loop_mode`] 的分工：`one_shot` 说的是「**不理会** note-off」，
    /// `off_mode` 说的是「note-off 真的到达之后**怎么结束**」。
    pub off_mode: OffMode,
    /// `off_time`（ARIA，单位**秒**）：`off_mode=time` 关断声部时的淡化时长。
    ///
    /// `None` 表示源文件**没有**给出该 opcode；此时规范缺省是
    /// [`OFF_TIME_DEFAULT_SECONDS`]，见 [`Region::effective_off_time`]。刻意区分
    /// `None` 与 `Some(0.0)`：前者是「没说」，后者是「显式要求 0 秒」。
    ///
    /// 格式页（<https://sfzformat.com/opcodes/off_time/>）只把该时长挂在
    /// `off_mode=time` 上："When `off_mode` is set to `time`, this specifies the fadeout
    /// time for regions being muted by voice-stealing"。因此它**不**改写
    /// [ARCH-RT-004] 的 3 ms 窃取淡出常量，也**不**是 `off_mode=normal` 的包络 release。
    ///
    /// 取值域：规范表格的 Range 为空 ⇒ 只要求**有限**且**非负**
    /// （负时长的取反是明确 `Err`，不静默钳位）。
    pub off_time: Option<f32>,
    /// 该 region 的 `off_curve`（淡出**曲线族**，原样；`None` ＝ 未给出）。
    ///
    /// 规范取值（<https://sfzformat.com/opcodes/off_curve/>）：`-2` 静态不变、
    /// `-1` 线性、`0` `x^n`（n ＝ [`Region::off_shape`]）、`1` `n^x`、`2` 对数、
    /// `10` vendor 口径；缺省由 [`Region::effective_off_curve`] 回退为 `10`。
    /// ⚠ 只有 `off_mode=time` 才用它。
    pub off_curve: Option<i32>,
    /// 该 region 的 `off_shape`（曲线系数，原样；`None` ＝ 未给出）。
    ///
    /// 规范缺省 `-10.3616`，见 [`Region::effective_off_shape`]。
    pub off_shape: Option<f32>,
    /// ⭐ **释放采样随按住时长衰减**（`rt_decay`，dB/秒；缺省 0）。
    ///
    /// 规范出处 <https://sfzformat.com/opcodes/rt_decay/>：
    /// "Applies only to regions that triggered through `trigger=release`. The volume
    /// decrease (in decibels) **per seconds** after the corresponding attack region was
    /// triggered."；表行 Type = float、**Default = 0**、Range = `0 to 200`、Unit = **dB**。
    /// 页面算例逐字："The sample `keyup_noise.wav` will play 3db quieter for every second
    /// the key has been on."
    ///
    /// 求值见 [`Region::rt_decay_gain`]：`10 ^ (−(rt_decay × 按住秒数) / 20)`。
    /// ⚠ **只对 release 家族生效**（`trigger=release` / `release_key`）；写在 attack 区域上
    /// 是格式页明确说"applies only to"之外的写法 ⇒ 本 crate **照读不误**、引擎在
    /// **触发期**只对 release 声部应用它（⛔ 不静默丢弃、⛔ 不改写 attack 的增益）。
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
    ///
    /// 出处 <https://sfzformat.com/opcodes/amp_veltrack/> 的表格行
    /// （Type = float，Default = 100，Range = -100 to 100，Unit = %）。
    /// 缺省值 [`AMP_VELTRACK_DEFAULT`]；越界是明确 `Err`（不静默钳位）。
    ///
    /// 与 [`Region::velocity_curve`] 的分工：本字段是**标准曲线**的跟踪量，
    /// [`Region::velocity_curve`] 是文件**显式覆写**的点表。求值见
    /// [`Region::velocity_gain`]（显式点表优先，见那里的工程裁决）。
    pub amp_veltrack: f32,
    /// `amp_velcurve_N`：显式给出的力度 → 归一化振幅点表（规范 Range 0 to 1）。
    ///
    /// `None` 表示源文件**没有**给出任何 `amp_velcurve_N`；此时力度响应由
    /// [`Region::amp_veltrack`] 决定。刻意区分 `None` 与 `Some(曲线)`：前者是
    /// 「没说」，后者是「文件显式覆写了标准曲线」——与 [`Region::off_time`] 的
    /// `None` / `Some(0.0)` 是同一条口径。
    ///
    /// 出处 <https://sfzformat.com/opcodes/amp_velcurve_N/>：点为
    /// 「该力度处的归一化振幅 (0 to 1)」，未给出的点**线性插值**，缺省端点
    /// `amp_velcurve_0 = 0`、`amp_velcurve_127 = 1`（见
    /// [`VelocityCurve::from_points`]）。
    pub velocity_curve: Option<VelocityCurve>,
    /// `amp_keytrack`：键位 → 振幅的跟踪量（**dB/键**，规范范围 -96..=12，缺省 0）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/amp_keytrack/> 的表格行
    /// （Type = float，Default = 0，Range = -96 to 12，Unit = dB）；同页正文：
    /// "Amplifier keyboard tracking (change in amplitude per key) in decibels."
    /// 缺省值 [`AMP_KEYTRACK_DEFAULT`]；越界是明确 `Err`（不静默钳位）。
    ///
    /// 增益偏移（dB）＝ `amp_keytrack × (note − amp_keycenter)`，求值见
    /// [`crate::playback::keytrack_gain_factor`]：它是增益乘积链里与
    /// [`Region::amp_veltrack`] **同层**的一段（键轴，不是力度轴），
    /// ⛔ 不折进力度曲线。
    pub amp_keytrack: f32,
    /// `amp_keycenter`：键位跟踪的中心键（MIDI 号，规范范围 0..=127，缺省 60）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/amp_keycenter/> 的表格行
    /// （Type = integer，Default = 60，Range = 0 to 127）；在该键上
    /// [`Region::amp_keytrack`] 的增益偏移恰为 0 dB。缺省值
    /// [`AMP_KEYCENTER_DEFAULT`]；越界是明确 `Err`（不静默钳位）。
    ///
    /// ⚠ 与 [`Region::pitch_keycenter`] 是**两个独立**的中心：音高跟踪绕
    /// `pitch_keycenter`、振幅跟踪绕本字段，文件可以给两者不同的值。
    pub amp_keycenter: i32,
    /// 循环起点（采样点）。
    pub loop_start: u32,
    /// 循环终点（采样点）。
    pub loop_end: u32,
    /// 循环模式。
    pub loop_mode: LoopMode,
    /// `loop_count`：循环窗口重复的次数（SFZ v2；缺省 `0` ＝ 无限循环）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/loop_count/>（Type = integer，Default N/A，
    /// Range 空）："The number of times a loop will repeat" —— "**in addition to**
    /// the time the sample is played unlooped" ⇒ **总播放次数 ＝ 1 ＋ `loop_count`**
    ///（`loop_count=3` ⇒ 循环部分播 **4** 次；"If the sample contains data after
    /// the end of the loop, this portion … will be played after all repetitions …
    /// (assuming no note-off message had been received by then)" ⇒ 次数耗尽后继续
    /// 播窗口后的尾巴、无 note-off 也能自然结束）。别名 `loopcount`（与 `loopstart` /
    /// `loopend` 同一条 ARIA 无下划线拼写）。
    ///
    /// ⚠ `one_shot` 根本没有循环窗口、次数无意义；`loop_sustain` 只在按住时循环，
    /// 次数耗尽同样停绕（释放期不循环的既有语义不变）。负值 ⇒ 明确 `Err`
    ///（`read_u32` 的域 `0..=u32::MAX`）；规范未给上界，⛔ 不发明。
    pub loop_count: u32,
    /// `count`：整段重复播放的次数（SFZ v1；`None` ＝ 未给出）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/count/>（Type = integer，Default `0`，
    /// Range `0 to 4294967296`）："The number of times the sample will be played."
    /// ＋ "If this opcode is specified, the sample will play as many times as
    /// defined." ＋ "Envelope generators will not be retriggered on sample restart."
    /// ＋ "When this opcode is defined, `loop_mode` is automatically set to
    /// **one_shot**."（同页 `loop_mode` 行亦然："This mode is engaged automatically
    /// if the `count` opcode is defined."）⇒ **总播放次数 ＝ `count`**（与
    /// `loop_count` 的「1 ＋ 次数」**不同**：`count=1` 只播一次、"effectively the
    /// same as setting `loop_mode=one_shot`"；`count=3` ⇒ 整段播 **3** 次）。
    ///
    /// ⚠ `count=0` 的裁决（T-FIX-645）：**合法、等价于未给出** —— 同页 "Practical
    /// Considerations" 逐字："count=0 behaves differently in different SFZ players.
    /// ARIA and sfz.dll treat this the same as if count was not set, and respect
    /// loop_mode settings."（Rapture / DropZone 则把它当 `count=1`。）
    /// 本仓取 **ARIA 口径**：与 `cutoff=0` 取 ARIA 口径、`loopcount` 别名取 ARIA
    /// 拼写同一条依据 —— `0` 是规范表里的 **Default**，缺省值必须产出正常行为
    /// （否则每个没写 `count` 的 region 都会静音）；`0` 不强制 `one_shot`、
    /// 不重复。见 [`Region::effective_count`]。
    ///
    /// ⚠ **不是 `loop_count` 的别名**：`loop_count` 重复的是**循环窗口**
    /// （SFZ v2，总次数 1 ＋ N，次数耗尽后继续播窗口后的尾巴）；`count` 重复的是
    /// **整段**（从 `offset` 到 `end`，不含循环窗口 —— 生效模式被强制成
    /// `one_shot` ⇒ [`Region::loop_window`] 恒 `None`），且包络在重播时**不**
    /// 重新触发。两者冲突时以 `count` 为准（见 [`Region::effective_loop_mode`]）。
    /// 负值／非整数 ⇒ 明确 `Err`（`read_u32` 的域 `0..=u32::MAX`；规范上限
    /// `4294967296` 超出 `u32` 一格 —— `u32::MAX` 之外的取值同 `loop_count` 一样
    /// 走 `Err`，⛔ 不发明 `u64` 字段）。
    pub count: Option<u32>,
    /// `loop_crossfade`：循环接缝的交叉淡化长度（**秒**；SFZ v2；缺省 `0` ＝ 硬切）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/loop_crossfade/>（Type = float，Unit = seconds）：
    /// "Loop cross fade" —— 给"循环采样里没有预烘交叉淡化"的接缝补淡化。别名
    /// `loopcrossfade`（同上）。`0` ⇒ 渲染与接线前**逐位相同**；超过窗口长度时在
    /// 渲染期钳到窗口长（⛔ 不在解析期发明上界）。负值／非有限 ⇒ 明确 `Err`
    ///（[`read_seconds`]）。
    ///
    /// ⚠ 曲线口径（登记的偏离）：sfizz 的缺省是正弦公式 `(1-cos(πx))/2`、OpenMPT
    /// 是 `pow(x, 0.75)`；本仓按任务书用**等功率**（`sqrt` 对）—— 与本 crate
    /// [`crate::crossfade`] 的既有口径（fade-in `sqrt(t)`、fade-out `sqrt(1−t)`）
    /// 同一条，见引擎 `mix_span_into` 的接缝段。
    pub loop_crossfade: f32,
    // -----------------------------------------------------------------
    // ⭐ 幅度包络（`ampeg_*`；任务单 `#92`）
    //
    // 五个字段都是 opcode 的**原样语义**（⛔ 不是引擎帧、⛔ 不是包络电平）：
    // 时间四个是**秒**、`sustain` 是**百分比**。逐样本的推进状态（段位 ＋ 段内计数）
    // **⛔ 不在本类型**（它是按区域的**参数**，不是按声部的**状态**）。
    //
    // 读法：认单位后缀（`1.5s` / `250ms` / `50%`，大小写不敏感、⛔ 不认别的后缀）；
    // 见 [`read_ampeg_time`] / [`read_ampeg_sustain`]。数值认不出 / 越界 / 为负
    // ⇒ **明确 `Err`**（第 259 条：⛔ 不静默降级、⛔ 不"认不出就落默认值"）。
    // 只有 opcode **根本没出现**才落缺省值（"缺失 ≠ 非法"）。
    // -----------------------------------------------------------------
    /// `ampeg_attack`：起音时长（**秒**；规范 Range 0..=100，Default 0，Unit = seconds）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/ampeg_attack/>：同页正文写明 ARIA 的
    /// SFZ1 包络**起音段是线性**的，而衰减/释放段带"比线性更快"的曲线
    /// （`μ = exp(−8/(t·s))` 一类乘性下降）。⚠ 本 crate **只取分段线性**，
    /// ⛔ 不假装等于那条曲线（登记在 `crates/yeban-engine/src/sfz_instrument.rs` 的模块头）。
    pub ampeg_attack: f32,
    /// `ampeg_hold`：保持段时长（**秒**；规范 Range 0..=100，Default 0）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/ampeg_hold/>："During the hold stage,
    /// EG output will remain at its maximum value."
    pub ampeg_hold: f32,
    /// `ampeg_decay`：衰减段时长（**秒**；规范 Range 0..=100，Default 0）—— 从峰值降到
    /// [`Region::ampeg_sustain`]。
    pub ampeg_decay: f32,
    /// `ampeg_sustain`：保持电平（**百分比**；规范 Range 0..=100，Default **100**，Unit = %）。
    ///
    /// ⚠ 单位是百分比而**不是** 0..1 的线性增益（出处同名的表格行：
    /// "EG sustain level, in percentage."）⇒ 换算成增益是 `percent / 100`，由消费方做。
    pub ampeg_sustain: f32,
    /// `ampeg_release`：释放段时长（**秒**；规范 Range 0..=100，⛔ **本仓 Default 0**）。
    ///
    /// ⚠ ⭐ **规范 Default 是 `0.001`、本仓取 `0`** —— 这是一处**登记的偏离**，
    /// 依据是任务单 `#92` 的裁决第 3 条（"未指定 ⇒ 默认值"而"今天的 `end_sample`
    /// 行为不变"）。完整理由见 [`AMPEG_RELEASE_DEFAULT_SECONDS`]。
    ///
    /// ⚠ 与 [`Region::off_time`] 的区别：`off_time` 是 **voice-stealing** 的淡化时长
    /// （`off_mode=time`），本字段是 **note-off** 之后的释放段时长 —— 两个量、⛔ 不互相改写。
    pub ampeg_release: f32,
    /// ⭐ `ampeg_delay`：延迟段时长（**秒**；规范 Range 0..=100，Default 0；SFZ 包络族片）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/ampeg_delay/>。延迟段内电平恒
    /// ＝ [`Region::ampeg_start`]；其起点以 [`Region::delay`] 的区域延迟之后为
    /// 0 点（EG 自实际起播那一刻起算，见 `yeban-engine` 的离线/实时延迟接线）。
    pub ampeg_delay: f32,
    /// ⭐ `ampeg_start`：起始电平（**百分比**；规范 Range 0..=100，Default **0**）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/ampeg_start/>（页注：`start = 100`
    /// 等价于 `attack = 0` 且 attack 并入 hold）。attack 段自本电平线性升到 1；
    /// 释放段**仍归零**（幅度包络的既有口径，本片⛔ 不改）。
    pub ampeg_start: f32,
    /// ⭐ **包络参数是否随 CC 消息动态重算**（`ampeg_dynamic`，ARIA；缺省 **0**）。
    ///
    /// 规范逐字（<https://sfzformat.com/opcodes/ampeg_dynamic/>）：`1` ⇒ 收到
    /// 调制包络的 MIDI CC 时重算段时长与 sustain；`0` ⇒ 只在**当前段开始时**
    /// 计算一次。本仓在三条渲染路上把 `1` 实现为每块按当前探针重算，
    /// `0` 实现为段位不变时复用上一段算出的参数（见引擎的 `AmpegShapeCache`）。
    pub ampeg_dynamic: bool,
    /// ⭐ **ARIA 变量调制**（`varNN_*`；T-FIX-2012515）。
    ///
    /// 每条记录一个变量号的目标、`add`/`mult` 合成方式、目标量（cutoff/pitch
    /// ＝ 音分、volume ＝ dB）与 CC 来源表。空 `Vec` ＝ 没有变量调制
    /// （⇒ 三条渲染路一项运算都不加，与接线前逐位相同）。
    ///
    /// 解析期只保存**曲线下标**；曲线本体在摊平期经
    /// [`crate::modulation::bake_variable_mods`] 烘焙（与既有 CC 调制同口径）。
    pub var_mods: Vec<VariableMod>,
    /// ⭐ **CC 调制项**（`ccN` / `_ccN` / `_onccN` / `_curveccN`；任务单 `#104`，
    /// ⭐ `#115` 把目标从五个 `ampeg_*` 推广成 [`ModTarget`]）。
    ///
    /// 顺序**固定**：按 [`ModTarget`] 的声明序（[`ModTarget::ALL`]：五个 `ampeg_*` 在前、
    /// `amplitude` 在末尾），同一目标内按 CC 号升序 ⇒ 同一输入得到同一个 `Vec`
    /// （二进制浮点加法不结合，求和顺序必须唯一 [ARCH-DET-001]）。
    /// ⭐ **包络族片注**：`AmpegParam` 尾加 `Delay`／`Start` 后 ampeg 目标是**七个**
    /// （仍在 `amplitude` 之前、相对序不变）⇒ 上面「五个」按七个读。
    ///
    /// 元素是**解析层**的形状（[`CcMod`]：`curve` 是**下标**而不是曲线本体）——
    /// `<curve>` 段可以出现在 `<region>` **之后**，所以解析期拿不到曲线本体；
    /// 求值走 [`Instrument::ampeg_value_with_cc`]（它用
    /// [`Instrument::modulation_curve`] 解析下标）。
    ///
    /// 空 `Vec` ＝ 该 region 没有任何本族形态（**缺省 ⇒ 无调制**，
    /// 与接线前逐位相同）。语义、公式、取值域与工程裁决见 [`crate::modulation`]。
    ///
    /// ⚠ **沿革（任务单 `#115`）**：`#104` 登记为 `ampeg_mods: Vec<AmpegCcMod>`；
    /// `#115` 改名并把目标推广成 [`ModTarget`]（⛔ 上面那两句的语义一字未改）。
    pub cc_mods: Vec<CcMod>,
    /// ⭐ **`ampeg_*` 的力度调制量**（`ampeg_vel2attack` / `…hold` / `…decay` /
    /// `…sustain` / `…release`；任务单 `#106`）。
    ///
    /// 下标 ＝ [`AmpegParam`] 的声明序（[`AmpegParam::index`]）；
    /// `None` ＝ 该参数的 `ampeg_vel2…` opcode **根本没出现**（**缺省 ⇒ 无调制**，
    /// 与接线前逐位相同）；`Some(delta)` ＝ 求值时末尾加一项 `delta × velocity / 127`。
    ///
    /// ⚠ **与 [`Region::cc_mods`] 是两支独立输入**：这支来自**音符力度**
    /// （每个声部自带、触发后不再变），那支来自 **CC 状态**（外部控制器）
    /// ⇒ 两者**相加**，⛔ 不互相顶替（规范公式、逐字出处与工程裁决见 [`crate::modulation`]）。
    ///
    /// 取值域 `-100..=100`（五个 opcode 页 Modulation 表 Range 列**逐字相同**）、
    /// 单位与目标同单位（时间 = 秒、`sustain` = 百分比）。
    ///
    /// ⭐ **追加修订段（SFZ 包络族片）**：`ampeg_vel2delay` / `ampeg_vel2start`
    /// 随 [`AmpegParam`] 尾加自动进本表（下标 5／6），域与单位随参数
    /// （delay = 秒、start = %，各页 Modulation 表 Range 同为 `-100 to 100`）。
    pub ampeg_vel2: [Option<f32>; AmpegParam::COUNT],
    /// ⭐ **滤波包络**（`fileg_*` 全族；SFZ 包络族片，审计 C19）。
    ///
    /// 形状与求值口径见 [`crate::eg`]（[`EgDef`]）：八个静态参 ＋ `vel2*`；
    /// 引擎在触发期把有效电平换算成对静态有效截止的音分偏移。
    /// 空定义（[`EgDef::EMPTY`]）＝ 该族一个 opcode 都没出现 ⇒ 逐位不变。
    /// ⚠ **生效前提**：region 有 [`Region::cutoff`]（无滤波可调时整体透明，
    /// 裁决见 [`crate::eg`] 的「播放器分歧」一节）。
    pub fileg: EgDef,
    /// ⭐ **音高包络**（`pitcheg_*` 全族；SFZ 包络族片，审计 C20）。
    ///
    /// 与 [`Region::fileg`] 同构（[`EgDef`]）；引擎把有效电平换算成速率乘子
    /// `2^(level × depth / 1200)`，与 `tune`／弯音乘子同层相乘。
    /// ⚠ 与 [`Region::pitch_eg`]（portamento 专用的 egN 子集）是**两套机制**，
    /// ⛔ 不共用形状。
    pub pitcheg: EgDef,
    /// ⭐ **幅度 LFO**（`amplfo_*` 全族；SFZ LFO 片，审计 C21）。
    ///
    /// 形状与口径见 [`crate::lfo`]（[`V1Lfo`]）：delay/fade/freq/depth
    /// ＋ depth/freq 的 cc 与 aft 伴随；depth 单位 dB。空定义
    /// （[`V1Lfo::EMPTY`]）＝ 该族一个 opcode 都没出现 ⇒ 逐位不变。
    pub amplfo: V1Lfo,
    /// ⭐ **滤波 LFO**（`fillfo_*` 全族；SFZ LFO 片，审计 C21）。
    ///
    /// 与 [`Region::amplfo`] 同构；depth 单位音分。⚠ 生效前提同
    /// [`Region::fileg`]：region 有 [`Region::cutoff`] 才有滤波可调。
    pub fillfo: V1Lfo,
    /// ⭐ **音高 LFO**（`pitchlfo_*` 全族；SFZ LFO 片，审计 C21）。
    ///
    /// 与 [`Region::amplfo`] 同构；depth 单位音分（颤音）。
    pub pitchlfo: V1Lfo,
    /// ⭐ **可分配 LFO 表**（`lfoN_*` 目标系；SFZ LFO 片，审计 C22）。
    ///
    /// 按 LFO 编号升序；空 ＝ 没有任何 `lfoN_*` opcode。目标只收
    /// pitch/cutoff/resonance/volume 四个（裁决见 [`crate::lfo`]）。
    pub lfos: Vec<GenericLfo>,
    /// 采样起始偏移（`offset`，单位采样点，规范默认 0）。
    pub offset: u32,
    /// ⭐ **区域起播延迟基值**（`delay`，SFZ v1，单位秒；缺省 `0.0`）。
    ///
    /// 规范（<https://sfzformat.com/legacy/>）：`delay` 为 region 级延迟播放秒数，
    /// 取值域 `0 to 100`。它**不是** `ampeg_delay`（包络段），而是整条 region
    /// 的起播调度量；引擎在触发期把它按引擎采样率换算成帧（见
    /// `PreparedRegion::delay_frames`）。
    pub delay: f32,
    /// ⭐ **`delay_ccN` / `delay_onccN` 的归约表**（按 CC 号升序；空 ＝ 无调制）。
    ///
    /// 规范：每个 `delay_ccN` 在 CC N 的当前值上叠加
    /// `delay_ccN × CC_N/127` 秒；`delay_ccN` 取值域 `-100 to 100`。
    /// 别名 `delay_onccN`（SFZ v2 拼写）归一到同一个键；同一 `(作用域, CC)`
    /// 后写胜（与 `loccN` / `hiccN` 的归约同形）。
    pub delay_ccs: Vec<DelayCc>,
    /// ⭐ **随机起始偏移**（`offset_random`，单位采样点，缺省 0）。
    ///
    /// 规范出处 <https://sfzformat.com/opcodes/offset_random/> 的表格行：
    /// Type = integer、**Default = 0**、Range = `0 to 4294967296`、Unit = **sample units**；
    /// 正文逐字 "Random offset added to the region offset." 与
    /// "**Computed when the note is triggered.**"、以及
    /// "**Unipolar in ARIA, Cakewalk and rcg sfz.**"。
    ///
    /// 求值见 [`Region::playback_span_with_rand`]；位移算术的唯一实现是
    /// [`offset_random_shift`]。**工程裁决**（三条）登记在
    /// `docs/ledger/sfz-random-start-notes.md`：
    ///
    /// 1. **单极** `[0, offset_random)`（ARIA / Cakewalk / rgc 三家的口径）：规范页把
    ///    双极只归给 rgc 之外的对照描述，本仓取**只加不减**的那一支；
    /// 2. **向下取整**（`floor(rand × N)`，`f64` 乘后截断）⇒ 位移恒落在 `[0, N)`；
    ///    `N = 0` ⇒ 位移恰 `0`（⇒ 与接线前**逐位相同**）；
    /// 3. 位移**加在** `offset` 上、区间终点 `end` **不动** ⇒ 位移把起点推过终点时
    ///    该 region **不发声**（沿用 `end <= offset` 那条既有归约，⛔ 不夹回起点）。
    ///
    /// 取值域：表格写的上界 `4294967296` 比 `u32::MAX` 大 1、装不进 `u32`
    /// ⇒ 本仓按 **`u32` 全域**读取（`0 ..= 4294967295`），越界是明确
    /// `SfzError::IntegerOutOfRange`（⛔ 不静默钳位）。
    pub offset_random: u32,
    /// 采样播放终点（`end`，规范默认 `unspecified`）。
    pub end: SampleEnd,
    /// 播放方向（`direction`，SFZ v2，规范默认 `forward`）。
    pub direction: PlayDirection,
    /// 微调（cents）。主名 `tune` 的范围 -100..=100；ARIA 别名 `pitch`
    /// 按 -2400..=2400 读取（`pitch` 是 `tune` 的别名，
    /// <https://sfzformat.com/opcodes/pitch/>）。
    pub tune: i32,
    /// 移调（半音，规范范围 -127..=127）。
    pub transpose: i32,
    /// `pitch_keytrack`：键位 → 音高的跟踪量（**音分/键**，规范范围
    /// -1200..=1200，缺省 100）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/pitch_keytrack/> 的表格行
    /// （Type = integer，Default = 100，Range = -1200 to 1200，Unit = cents）；
    /// 同页正文："values above 100 or negative values are occasionally useful"
    /// ⇒ **允许负值**（音高随键位反转）与大于 100 的值，⛔ 不做符号校验。
    /// 缺省值 [`PITCH_KEYTRACK_DEFAULT`]；越界是明确 `Err`（不静默钳位）。
    ///
    /// 音高偏移（音分）＝ `pitch_keytrack × (note − pitch_keycenter)`，
    /// 求值见 [`Region::pitch_ratio`]：它只缩放**键距**那一段，
    /// `transpose`（半音）与 [`Region::tune`]（音分）仍按各自单位相加，
    /// ⛔ 不被本字段缩放。
    pub pitch_keytrack: i32,
    /// `fil_type`：滤波器类型（规范缺省 [`FIL_TYPE_DEFAULT`] ＝ `lpf_2p`）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/fil_type/>。⚠ 本字段**单独出现不
    /// 激活任何处理**：滤波是否启用只看 [`Region::cutoff`] 是否给出
    /// （`cutoff` 的规范缺省是 "filter disabled"，无数值缺省）。
    /// 规范外的未知字符串在解析期响亮报错（见 [`FilterType`] 文档）；规范内
    /// 23 个全部实现。
    pub fil_type: FilterType,
    /// `cutoff`：滤波截止频率（**Hz**）；`None` ＝ **滤波禁用**。
    ///
    /// 出处 <https://sfzformat.com/opcodes/cutoff/> 的表行（Type = float、
    /// **Default = filter disabled**、Range = 0 to SampleRate/2、Unit = Hz）
    /// ⇒ 规范没有数值缺省，因此存 `Option`：缺失即 `None`，渲染逐位不变。
    ///
    /// ⚠ **`cutoff=0` 的裁决**：同页 Practical Considerations 记各播放器
    /// 分歧（ARIA/sforzando ＝ filter disabled；sfizz ＝ no sound；
    /// Dimension Pro ＝ lowest cutoff；rgc/BassMidi ＝ filter off）。
    /// 本仓取 **ARIA 口径**：`0` 与缺失同义（禁用），归约在
    /// [`crate::playback::filter_cutoff_hz`]（返回 `None`）。解析层原样
    /// 存 `Some(0.0)`，⛔ 不在此改写（"显式 0"与"没写"在模型层仍可区分）。
    ///
    /// ⚠ 上界（SampleRate/2）依赖采样率、解析期未知 ⇒ 解析层只验
    /// **有限且 ≥ 0**（负值 ⇒ [`SfzError::FloatOutOfRange`]）；系数计算时
    /// 由 `yeban-dsp` 的 `VoiceFilter` 按采样率钳制（文档明记）。
    pub cutoff: Option<f32>,
    /// `resonance`：滤波谐振（**dB**，规范范围 0..=40，缺省
    /// [`RESONANCE_DEFAULT_DB`] ＝ 0）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/resonance/>。语义换算：RBJ
    /// 双二阶在截止频率处的幅值恰为 Q（线性）⇒ `Q = 10^(dB/20)`；
    /// 级联型（`lpf_4p` 等）把总 dB 在各节均分，使截止处**总**峰值增益
    /// 等于本字段。换算在 `yeban-dsp` 的 `VoiceFilter::configure`。
    pub resonance: f32,
    /// ⭐ `fil_gain`：架子/峰值增益（**dB**，ARIA，缺省
    /// [`FIL_GAIN_DEFAULT_DB`] ＝ 0）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/fil_gain/>（Type = float、
    /// Default = 0、Range 空白、Unit = dB；"Gain for lsh, hsh and peq filter
    /// types"）。消费方只有三种 ARIA 类型：`lsh` / `hsh` 的架子增益、
    /// `peq` 的峰值增益（见 [`FilterType`] 文档）。对其它类型**不生效**
    /// （原样保留，⛔ 不因类型不同而丢弃）。
    ///
    /// 缺失 ⇒ 0 dB ⇒ 架子/峰值系数退化为恒等（响应 0 dB）；解析只验有限
    /// 浮点（规范无 Range），荒谬值的防御性钳制在 `yeban-dsp` 的系数域。
    pub fil_gain: f32,
    /// `fil_keytrack`：键位 → 截止频率的跟踪量（**音分/键**，规范范围
    /// 0..=1200，缺省 [`FIL_KEYTRACK_DEFAULT`] ＝ 0）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/fil_keytrack/>。截止偏移（音分）
    /// ＝ `fil_keytrack × (note − fil_keycenter)`，求值见
    /// [`crate::playback::filter_cutoff_hz`]。⚠ 与 `pitch_keytrack` 不同，
    /// 本 opcode 的表 Range **不含负值**（sforzando 接受负值属分歧，
    /// 见 [`FIL_KEYTRACK_MIN`] 文档）⇒ 负值解析期响亮报错。
    pub fil_keytrack: i32,
    /// `fil_keycenter`：`fil_keytrack` 的锚点键（规范范围 0..=127，缺省
    /// [`FIL_KEYCENTER_DEFAULT`] ＝ 60；接受音名写法，与 `sw_default` 同路）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/fil_keycenter/>。
    pub fil_keycenter: i32,
    /// `fil_veltrack`：力度 → 截止频率的跟踪量（**音分**，规范范围
    /// -9600..=9600，缺省 [`FIL_VELTRACK_DEFAULT`] ＝ 0）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/fil_veltrack/>。语义：力度从 0
    /// 到 127 时截止频率的总偏移（音分），按 `velocity / 127` 线性折算，
    /// 求值见 [`crate::playback::filter_cutoff_hz`]。
    pub fil_veltrack: i32,
    /// `fil2_type`：**第二级**滤波器类型（SFZ v2，缺省同第一级
    /// [`FIL_TYPE_DEFAULT`]）。⚠ 第二级是否生效只看 [`Region::cutoff2`]。
    pub fil2_type: FilterType,
    /// `cutoff2`：第二级滤波截止（Hz）；`None` ＝ 第二级 **bypass**（缺省）。
    ///
    /// 语义与 [`Region::cutoff`] 同源（0 与缺失同义 ⇒ 禁用，见 `playback::filter_cutoff2_hz`）。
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
    ///
    /// 三段固定为参数均衡（`eqN_type=peak`，规范缺省也是 peak）；缺省
    /// `[50, 500, 5000] Hz / 1 八度 / 0 dB` 见 [`EQ_BAND_DEFAULTS`]。
    /// 三段都“静态 0 dB、无增益调制”时 DSP 直通 ⇒ 未写 EQ 的语料逐位不变。
    ///
    /// ⚠ `var01_*` 是另一族 ARIA 扩展，本结构**不**承载；未支持清单见
    /// `docs/ledger/sfz-opcode-gaps-notes.md`。
    pub eq: [EqBand; 3],
    /// `bend_up`：弯音轮**向上**时的弯音范围，单位音分（规范缺省
    /// [`BEND_UP_DEFAULT_CENTS`]，范围 -9600..=9600）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/bend_up/> 的表格行（Type = integer，
    /// Default = 200，Range = -9600 to 9600，Unit = cents）。允许为负：规范正文写明
    /// "If `bend_up` is negative, then moving the pitch wheel up will cause the pitch
    /// to move down."
    ///
    /// **只喂给 [`Region::bend_cents`]**：本 crate 不接收弯音轮状态、不做 I/O，
    /// 因此它不改写 [`Region::pitch_ratio`]（那需要调用方给出轮值）。越界是明确
    /// [`SfzError::IntegerOutOfRange`]，不静默钳位。
    pub bend_up: i32,
    /// `bend_down`：弯音轮**向下**时的弯音范围，单位音分（规范缺省
    /// [`BEND_DOWN_DEFAULT_CENTS`]，范围 -9600..=9600）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/bend_down/> 的表格行（Type = integer，
    /// Default = -200，Range = -9600 to 9600，Unit = cents）。**允许为任意符号**：
    /// 规范正文明写正值在齐特琴 / 吉他一类乐器上有用（两个方向都把音高往上弯），
    /// 登记语料里 `bend_down=1200` 出现 19 次 —— 因此本 crate 不做「必须非正」的校验。
    pub bend_down: i32,
    /// 音量（dB，规范范围 -144..=6；本实现只要求有限）。
    pub volume: f32,
    /// ⭐ **层级增益**：`<global>` 的 `global_volume`、`<master>` 的 `master_volume`
    /// 与 `<group>` 的 `group_volume` 三个静态 dB 值各自转成线性后的**乘积**。
    ///
    /// 缺省 `1.0`（三个 opcode 都未声明 ⇒ 与接线前逐位相同）。它是一个**独立**
    /// 乘子，⛔ 不是 [`Region::volume`] 的别名，也⛔ 不参与 `volume` 的作用域继承：
    /// `region.volume` 仍只记 `<region>`/下层继承链上的 `volume`/`gain` 值；
    /// 本字段只在 [`Region::linear_gain`] 里与那个值相乘。
    ///
    /// 求值点覆盖离线/摊平/实时三条路：离线走 `PlaybackSpec::gain`、摊平走
    /// `PreparedRegion::volume_gain`（两者都由 [`Region::linear_gain`] 烘入）、
    /// 实时走 `Region::linear_gain` 同一条公式。
    pub scope_gain: f32,
    /// ⭐ **随机音量**（`amp_random`，dB，缺省 0）。
    ///
    /// 规范出处 <https://sfzformat.com/opcodes/amp_random/> 的表格行：Type = float、
    /// **Default = 0**、Range = `0 to 24`、Unit = **dB**；正文逐字
    /// "Random volume for the region, in decibels." 与
    /// "Computed when the note is triggered, remains the same for that region for as long
    /// as the region plays."，Practical considerations 逐字
    /// "In ARIA and Cakewalk, `amp_random` is **unipolar**."。
    ///
    /// **工程裁决**：取 ARIA / Cakewalk 的**单极衰减**读法 —— 增益乘子为
    /// `10 ^ (−(rand × amp_random) / 20)`，即实际音量落在 `[−amp_random, 0]` dB；
    /// 求值见 [`Region::amp_random_gain`]（唯一实现 [`amp_random_gain`]）。
    /// ⚠ **下界放宽到 −24**（表格是 `0 to 24`）：登记语料里有 `amp_random=-6` 的真实文件，
    /// 负值按**同一条公式**读作提升（理由与文件见 [`AMP_RANDOM_MIN_DB`]）。
    /// `amp_random = 0` ⇒ 乘子恰 `1.0`（⇒ 与接线前**逐位相同**）。
    ///
    /// 与 [`Region::lorand`] / [`Region::hirand`] 共用**同一个**每次触发的随机数
    /// （[`trigger_rand`]）—— 同次触发全部 region 一个值，规范对这三者都要求
    /// "computed when the note is triggered"。
    pub amp_random: f32,
    /// ⭐ **振幅（`amplitude`，线性百分比；任务单 `#115`）**。
    ///
    /// 规范出处 <https://sfzformat.com/opcodes/amplitude/> 的表行：Type = float、
    /// **Default = 100**、Range = `0 to 100`、Unit = **%**；同页正文："Amplitude for the
    /// specified region in percentage of full amplitude. **100% amplitude meaning no
    /// volume change** is applied to the sample when played. Can be modulated with MIDI CC."
    ///
    /// ⚠ **与 [`Region::volume`] 的关系**（逐字依据见 [`crate::modulation`] §5.2）：
    /// `volume` 是 **dB**，`amplitude` 是 **线性**因子；<https://sfzformat.com/opcodes/volume/>
    /// 的收尾段把两者写成两段：「volume … **in decibels**」＋「**linear amplitude
    /// adjustment by ampeg... opcodes, along with adjustments to that by amplitude
    /// opcodes**」⇒ 本 crate 把它们**相乘**（`amplitude/100` 作为最外层线性乘子）。
    ///
    /// ⚠ **装载期钳位**（ISS-MX3395J4-C1D8B0）：显式写出的有限值按规范域
    /// `0..=100` 执法 —— 域内原样；`<0` 钳到 `0`（不再作为反相因子）、
    /// `>100` 钳到 `100`（不再作为放大因子），并记
    /// [`Warning::ClampedStaticValue`]。缺省 `100.0` ⇒ 乘子恰 `1.0` ⇒
    /// 没有该 opcode 的文件逐位不变。非有限 / 不可解析仍是明确 `Err`。
    pub amplitude: f32,
    /// 声相（%，规范范围 -100..=100）。
    ///
    /// ⭐ 装载期已做值域执法（Wang 2026-11-18 裁决）：域内值原样；
    /// 越界值在装载期钳位到端点并记 [`Warning::ClampedStaticValue`]
    /// 告警（旧口径是原样透传、求值期才钳位 —— 求值期本来就钳位
    /// ⇒ 听感零变化，见 [`clamp_static_pan_family`]）。
    pub pan: f32,
    /// ⭐ **立体声像位置（`position`，%，规范范围 -100..=100，缺省 0）**。
    ///
    /// 规范出处 <https://sfzformat.com/opcodes/position/>：只对**立体声
    /// 样本**生效，作用在 [`Region::width`] 的通道混合**之后**；sfizz 的
    /// 实现是第二个声像级（与 `pan` 同一条等功率律，见 yeban-engine 的
    /// 立体声级 `apply_stereo_width_position`）。装载期值域执法与
    /// [`Region::pan`] 同款（[`clamp_static_pan_family`]）。
    pub position: f32,
    /// ⭐ **立体声宽度（`width`，%，规范范围 -100..=100，缺省 100）**。
    ///
    /// 规范出处 <https://sfzformat.com/opcodes/width/>：**100 ＝ 立体声
    /// 原样**（缺省值，sfizz `Defaults.cpp` 同数，⛔ 不是 0）；0 ⇒ 两声道
    /// 合成单声道；负值 ⇒ 左右互换。只对**立体声样本**生效。装载期值域
    /// 执法与 [`Region::pan`] 同款（[`clamp_static_pan_family`]）。
    pub width: f32,
    /// 轮替序号（`seq_position`，默认 1）。
    pub seq_position: u32,
    /// 轮替长度（`seq_length`，默认 1）。
    pub seq_length: u32,
    /// ⭐ **随机轮替下界**（`lorand`，缺省 [`LORAND_DEFAULT`] ＝ 0）。
    ///
    /// 规范出处 <https://sfzformat.com/opcodes/lorand/>：正文 "The region will
    /// play if the random number is equal to or higher than `lorand`, and lower
    /// than `hirand`."，表行 Type = float、Default = 0、Range = 0 to 1。
    /// 每次 note-on 只派生**一个**随机数、同次触发的全部候选 region 共用
    /// （派生口径见 [`trigger_rand`]）⇒ 相邻区间 `[lorand, hirand)` 首尾相接时
    /// **恰好一个** region 命中 —— 这正是随机 round-robin 的标准写法。
    ///
    /// ⚠ `lorand >= hirand` **不拒载**，但区间为空（`[lorand, hirand)` 连
    /// 单点都不含）⇒ 本 region 永不被随机门选中。装载器会在回执里发
    /// `EmptyRange` 告警，点名 region 序号与段头行号（ISS-MX3393QV-EAABC0）；
    /// 与 `lovel > hivel`、`lokey > hikey` 的成对端点反向同一口径：⛔ 不把
    /// 反向区间升级成 `Err`。取值越界（不在 `0..=1`）则是响亮
    /// [`SfzError::FloatOutOfRange`]（见 `read_rand_bound`，⛔ 不静默钳位）。
    pub lorand: f32,
    /// ⭐ **随机轮替上界**（`hirand`，缺省 [`HIRAND_DEFAULT`] ＝ 1）。
    ///
    /// 规范出处 <https://sfzformat.com/opcodes/hirand/>：表行 Type = float、
    /// Default = 1、Range = 0 to 1；语义与 [`Region::lorand`] 同页成对定义
    /// （`lorand <= r < hirand`，上界**开**区间 —— 规范示例特意警告
    /// `hirand=0.249` 与下一段 `lorand=0.25` 之间留缝会让随机数落空、整音
    /// 静音，本实现按规范原样：落缝 ⇒ 不发声，⛔ 不兜底改选别的 region）。
    pub hirand: f32,
    /// 独占组（`group`）。
    pub group: u32,
    /// 被谁关掉（`off_by`）。
    pub off_by: u32,
    /// `note_polyphony` / `note_selfmask`：**同一音高**在同一个 polyphony group
    /// （[`Region::group`]，缺省 0）内的同时发声数限制（缺省 [`NotePolyphony::UNLIMITED`]）。
    ///
    /// 两个 opcode 只在 `note_polyphony` 生效时有意义，因此归约进同一个 `Copy` 结构：
    /// 限制量与掩蔽规则必须一起送给声部池，分开传会允许「用缺省 `self_mask` 配一个
    /// 显式限制」这类不自洽的组合。语义、规范出处、`limit=0` 的读法与对
    /// `note_polyphony=1` 之外取值的推广裁决都写在 [`NotePolyphony`] 的文档里。
    ///
    /// 判定函数是 [`crate::voice_pool::VoicePool::apply_note_polyphony`]。
    pub note_polyphony: NotePolyphony,
    /// `polyphony`（SFZ v2）：**同一 polyphony group**（[`Region::group`]，缺省 0）内、
    /// 跨所有音高的同时发声数上限（缺省 [`Polyphony::UNLIMITED`]）。
    ///
    /// 与 [`Region::note_polyphony`] 的分工（⛔ 不是别名、可同时生效）、规范出处、
    /// 特殊文本值的处理与 `limit=0` 的读法都写在 [`Polyphony`] 的文档里。
    /// 判定函数是 [`crate::voice_pool::VoicePool::apply_polyphony`]。
    pub polyphony: Polyphony,
    /// keyswitch 期望值（`sw_last`）。
    pub sw_last: Option<u8>,
    /// `sw_default`：`sw_last` 的**开机缺省值**（「power-on default」）。
    ///
    /// 出处 <https://sfzformat.com/opcodes/sw_default/>：`sw_default` 的表格行是
    /// Type = integer、Range = 0 to 127；正文写 "Without `sw_default`, this instrument
    /// would be silent until a keyswitch is manually used to select an articulation"，
    /// 即它让「**从未**按过任何 keyswitch」时也有一级被选中（本 crate 从键盘状态里读不出
    /// 「供电以来」这件事，所以把「查询没有提供 `last_keyswitch`」当作那个时刻）。
    ///
    /// 与 [`Region::sw_last`] 的分工：`sw_last` 是该 region **要求**的 keyswitch 值；
    /// 本字段只提供**缺省**的当前值，因此它**不是**一道门控 —— 单独出现
    /// （没有 `sw_last`）时不影响任何选择，见 [`Region::has_keyswitch_gate`]。
    ///
    /// `None` 表示源文件**没有**给出该 opcode。刻意区分 `None` 与 `Some(0)`：
    /// 前者是「没说」，后者是「显式要求缺省值为 0」——与 [`Region::off_time`]、
    /// [`Region::velocity_curve`] 是同一条口径。
    ///
    /// 取值与 `sw_last` 走**同一条**解析路径（`OpcodeValue::as_note`），因此音名
    /// （如 `C0`、`$NATURAL` 展开后的形态）也被接受：登记语料里
    /// `assets/samples/salamander-grand/Salamander Grand Piano V3.sfz` 正是
    /// `sw_default=$NATURAL` 且 `$NATURAL` 定义为 `C0`（定义现位于该文件第 22 行附近）。
    pub sw_default: Option<u8>,
    /// keyswitch 有效音域下界（`sw_lokey`）。
    pub sw_lokey: u8,
    /// keyswitch 有效音域上界（`sw_hikey`）。
    pub sw_hikey: u8,
    /// 要求按下的 keyswitch（`sw_down`）。
    pub sw_down: Option<u8>,
    /// 要求未按下的 keyswitch（`sw_up`）。
    pub sw_up: Option<u8>,
    /// ⭐ **portamento 的 pitch 包络**（`egN_*` 的最小子集，见 [`crate::pitch_eg`]）。
    ///
    /// `None` ＝ 该区域**没有** `egN_pitch_oncc140|141` ⇒ 音高不随时间变化
    /// （既有语料全部落在这一支 ⇒ 逐位不变）。
    pub pitch_eg: Option<crate::pitch_eg::PitchEg>,
    /// MIDI CC 门控集合（按 CC 号升序，确定性）。
    pub cc_gates: Vec<CcGate>,
    /// ⭐ **CC 触发门集合**（`on_loccN` / `on_hiccN`，别名 `start_loccN` /
    /// `start_hiccN`；按 CC 号升序，确定性）。
    ///
    /// 规范逐字（<https://sfzformat.com/opcodes/on_loccN/>）：「If a MIDI
    /// control message with a value between `on_loccN` and `on_hiccN` is
    /// received, the region will play」＋「This does not involve playing
    /// any MIDI notes」；表格行 Type = integer、Default = **-1**
    /// （unassigned）、Range = 0 to 127。
    ///
    /// ⚠ **本片的范围裁决（与任务单口径一致，如实登记与规范的距离）**：
    /// 规范的完整语义是 **CC 事件本身触发** region（典型形态
    /// `key=-1` ＋ `on_locc64=127` 的踏板噪声），那需要触发事件面新增
    /// CC 事件分发（引擎 `Trigger` 旁路 ＋ 实时事件 ＋ 离线 MidiCc
    /// 泳道事件化，审计 C5 登记为 M 级深改）。本片只落**解析 ＋
    /// note-on 触发判定**这一层：region 在 note-on 查询里除既有门控外
    /// 还须满足本集合 —— 查询给出的 CC 探针值落在每条 `[lo, hi]`
    /// 闭区间内才触发；未提供探针时按与 [`Region::cc_gates`] 相同的
    /// **严格策略**不匹配。CC 事件直接触发（无音符发声）仍未接线，
    /// ⛔ 不在本片声称已实现。
    ///
    /// 取值口径（与 `loccN` / `hiccN` 同族一致）：只给一端时另一端取
    /// 缺省（下界 0 / 上界 127）；显式 `-1` 是规范的 unassigned 哨兵，
    /// 该端点按未给出处理，两端都未给出（或都为 `-1`）时不产生门；
    /// 其余越界值（`<-1` 或 `>127`）与非整数都是明确 `Err`（不钳位）。
    /// CC 号 `N` 的域为 `0..=127`：畸形名与越界号按未知 opcode 忽略
    /// （与 [`parse_cc_gate_name`] 同一条口径）。
    pub cc_triggers: Vec<CcGate>,
    /// 交叉淡化集合（`xfin_*` / `xfout_*`，见 [`crate::crossfade`]）。
    ///
    /// 顺序**固定**，因此同一输入得到同一个 `Vec`（`Eq` 与判据都依赖它）：
    /// 键盘淡入、键盘淡出、力度淡入、力度淡出，然后按 CC 号升序的 CC 淡入、
    /// 再按 CC 号升序的 CC 淡出。空集合表示该 region 没有任何 `xfin_*` / `xfout_*`，
    /// 此时 [`Region::crossfade_gain`] 恒为 1.0。
    pub crossfades: Vec<Crossfade>,
    /// 标签集合（`sw_label` / `label_ccN` / `region_label` / `group_label` /
    /// `master_label` / `global_label`，见 [`crate::label`]）。
    ///
    /// 标签是 ARIA 的 GUI 元数据：它**不改变**任何 region 选择、门控或渲染结果，
    /// 因此没有对应的求值方法。此处只做归约；读取助手见 [`Labels::scope_label`] /
    /// [`Labels::cc_label`]，文件级 `<control>label_ccN=…` 另见
    /// [`Instrument::cc_labels`]。
    pub labels: Labels<'a>,
    /// 该 region 的 `<region>` 段头所在行号（1-based）。
    pub source_line: usize,
}

/// ⭐ 任务单 `#217`：SFZ 的**内建静音伪样本** —— `sample=*silence`。
///
/// ## 规范逐字（<https://sfzformat.com/opcodes/sample/>）
///
/// > Each engine can also support custom oscillators. For example, ARIA supports using
/// > this opcode for some basic synthesized sound waves such as:
/// > `sample=*sine` / `sample=*saw` / `sample=*square` / `sample=*triangle` /
/// > `sample=*tri` / `sample=*noise` / `sample=*silence`
/// >
/// > "Tri is an alias for triangle. For cases where we don't want to actually play a
/// > sample but want a region to exist and be played (for example, to mute other sounds
/// > when using group and off_by), the silence value can be very convenient."
/// >
/// > "Note that in this case the `*` is a real character and not a wildcard."
///
/// ⇒ `*silence` **不是一个文件**：它是一个**内建值**，表示"这个 region 存在、会被触发、
/// 但⛔ 不产生采样输出"。把它当文件名去找（⇒ 找不到 ⇒ 回退内存正弦）会让**本该静音的
/// region 反而出声** —— 这正是任务单 `#217` 修的那条。
///
/// ⚠ 本仓**只**把 `*silence` 认成静音。同页列出的其它 ARIA 合成波形（`*sine` / `*saw` /
/// `*square` / `*triangle` / `*tri` / `*noise`）**未实现**，仍按普通样本路径处理
/// （⛔ 不在这里偷偷发明振荡器）。登记语料（`~/Library/Application Support/dev.yeban.app/
/// Samples` 的 1398 份 `.sfz`）里 `sample=*…` 共 **95 处、全部是 `*silence`**；
/// `*sine` / `*saw` / … 各 **0 处**。
///
/// ⭐ ⭐ **追加修订段（T-FIX-2014335）** —— 被修订的是上面"其它 ARIA 合成波形
/// **未实现**"那一句：六种波形本单已实现，见 [`builtin_waveform_sample`] /
/// [`builtin_waveform_pcm`] / [`Region::builtin_waveform`]。生成发生在**装载期**
/// （控制侧把生成的 PCM 放进提供表），实时回调只读已生成的 PCM，⛔ 不在回调里
/// 合成；同一条波形路径只生成一份缓冲，按**首个**引用区域的 `pitch_keycenter`
/// 定基频（与提供表"同一路径出现两次时首个为准"的口径一致）。`*silence` 的
/// 口径本单未动。
pub const BUILTIN_SILENCE_SAMPLE: &str = "*silence";

/// 一个 `sample=` 值是不是**内建静音伪样本**（[`BUILTIN_SILENCE_SAMPLE`]）。
///
/// ⚠ **逐字、大小写敏感**：
///
/// * 规范只给出小写 `*silence`；登记语料 95 处**全为小写**，大小写变体 **0 处**；
/// * `sample=` 是文件名（规范逐字："the `*` is a real character"）⇒ 把 `*Silence`
///   也认成内建值会**重新解释**作者写下的一个文件名（本仓不发明语义）。
///
/// ⇒ `*Silence` / `*SILENCE` 仍按普通样本路径处理（读不到 ⇒ 走各自的"缺样本/回退"口径）。
#[must_use]
pub fn is_builtin_silence_sample(sample: &str) -> bool {
    sample == BUILTIN_SILENCE_SAMPLE
}

/// ARIA 内建波形伪样本的种类（T-FIX-2014335；规范逐字见上面
/// [`BUILTIN_SILENCE_SAMPLE`] 的文档：`sample=*sine` / `*saw` / `*square` /
/// `*triangle` / `*tri` / `*noise`；`*tri` 是 `*triangle` 的别名）。
///
/// ⚠ 与 [`BUILTIN_SILENCE_SAMPLE`] 同口径：**逐字、大小写敏感** —— 规范只给出
/// 小写；把 `*Sine` 也认成内建值会**重新解释**作者写下的一个文件名（本仓不发明语义）。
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
///
/// 返回 `Some(波形)` ⇒ 调用方应**生成**一段 PCM（见 [`builtin_waveform_pcm`]），
/// ⛔ 不要当文件名去读盘；返回 `None` ⇒ 与本函数无关（文件样本或 `*silence`）。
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
/// 两次装载、两台机器上必须生成逐位相同的 PCM（否则同一份工程在不同机器上
/// 导出结果不一致，违反确定性契约）。种子是常量，⛔ 不是运行时刻度。
const BUILTIN_NOISE_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// 生成一段 ARIA 内建波形 PCM（T-FIX-2014335）。
///
/// * 单声道，归一化到 `[-1, 1]`，**峰值 0.5**（与 `yeban-engine` 的
///   `InMemorySample::sine` 判据/体验用正弦同一口径，留 6 dB  headroom 给层叠）；
/// * `freq_hz` 是该缓冲的**固有基频** —— 调用方传引用区域的 `pitch_keycenter`
///   音高（`440 × 2^((keycenter − 69)/12)`），于是既有
///   `Region::playback_rate`（`pitch_ratio(note) × sample_hz/engine_hz`）
///   不用改就能把波形 trans 到演奏音高；
/// * 周期数取整（`round(freq_hz × frames / sample_hz)`，至少 1）⇒ 缓冲含
///   **整数个周期**，首尾相接可无缝循环（`loop_end == frames` 整段循环）；
/// * `*noise` 是均匀分布的白噪声，由固定种子 xorshift64 生成 —— 同参数两次
///   调用逐位相同；
/// * 非法 `freq_hz`（≤ 0 / 非有限）⇒ 回退 440 Hz；非法 `sample_hz` ⇒ 回退
///   48 kHz；`frames == 0` ⇒ 空；
/// * 纯函数：除返回的 `Vec` 外零分配（⛔ 无锁、无 I/O），**只许在装载期调用**，
///   ⛔ 不许进实时回调（实时侧只读已生成的 PCM）。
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
        // 相位取小数部分再求值：正弦自变量恒落在 `[0, TAU)`，不随周期数变大丢精度。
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
///
/// 标准 SFZ 库把 `Programs/` 与 `Samples/` 放在同一级；SFZ 文件在 `Programs/` 里，
/// 采样行写 `sample=..\Samples\...`。沙箱若仍以 SFZ 父目录（`Programs/`）为根，
/// 这条合法的库内相对路径会被当成越界。本函数把根提升到库根，路径仍按
/// **SFZ 父目录**拼接（见 [`resolve_sample_under_roots`]），因此不会改变 SFZ 的
/// 相对路径语义。
///
/// `Samples/` 在样本包未安装时可以不存在；找不到 `Programs` 祖先时退回 SFZ 父目录。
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
            // `Samples/` may be absent when the sample pack is not installed;
            // the library root is still the parent of `Programs/`, otherwise
            // standard `../Samples/...` declarations are misread as escapes.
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
///
/// 只判三件事（⛔ 不碰文件系统，符号链接由调用方的 canonicalize 负责）：
/// ① NUL；② POSIX 绝对路径或 Windows 盘符绝对路径；③ 任意 `..` 组件。
/// 空串是「没声明样本」，不算违规。
///
/// # Errors
///
/// 见 [`Region::sample_path_checked`]。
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
    // ⭐ T-FIX-126：Windows **驱动器相对**路径（`C:foo.wav`、`c:..\x`）既不是
    // POSIX 绝对路径，也不是合法相对路径 —— 它在 Windows 上相对"该盘的当前目录"，
    // 落点由运行环境决定，无法被 SFZ 根目录约束。旧判据只拦 `C:/`（第 3 字节是 `/`），
    // 于是 `C:foo.wav` 会走到"相对 SFZ 目录"分支，拼出 `<sfzdir>/C:foo.wav` 这种
    // 作者没写过的路径，且在 Windows 上被解释成盘符相对路径 ⇒ 穿越。一律响亮拒绝。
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
///
/// 与 [`validate_sample_path`] 的分工：
/// * 词法层（本函数先做）：NUL、`..` 组件、Windows **驱动器绝对/相对**路径一律拒绝；
/// * 文件系统层（本函数独家）：`root` 与候选路径各自 `canonicalize`，候选必须以
///   **规范化后的 root 为前缀**（逐组件比较，`/root` 不会误配 `/rootx`）—— 这是唯一能
///   拦住"看不见 `..` 也照样出根"那类逃逸的口径：指向根外的**符号链接**、以及
///   经链接再回退的 `root/link/../../out`。
///
/// 与 [`validate_sample_path`] 的**不同**：本函数**允许**根内绝对路径（先解析再判包含），
/// 因为桌面端既有语义是"绝对路径原样使用"（`#205`）；只要它规范化后落在根内就照常加载。
///
/// # Errors
///
/// * [`SfzError::SampleInvalidPath`]：NUL，或 `root` / 候选路径无法 `canonicalize`
///   （不存在、权限不足）—— 后者**不再**被当成"读不到就回退"的静默路径，调用方必须
///   响亮登记；
/// * [`SfzError::SampleEscape`]：`..` 组件、Windows 驱动器**绝对**（`C:/x`）或**相对**
///   （`C:x`）路径，或规范化后落在 `root` 之外；⭐ **根外绝对路径即使文件当前不存在**
///   也判逃逸（`canonicalize` 失败时退到词法根前缀检查）——"缺失"不能把根外路径洗成
///   可进计划的 `SampleInvalidPath`（T-FIX-184）。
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
            // ⭐ T-FIX-184：`canonicalize` 失败**不等于**“只是缺文件”—— 根外绝对路径
            //     此刻同样没有文件系统证据。若不先做词法根检查，它会以
            //     `SampleInvalidPath` 返回，调用方（`sample_editor` 的 FIX 3 非致命
            //     分支）就会把它 `parent.join(raw)` 收回计划、随后按该路径读盘 ⇒
            //     根目录约束被“文件当前不存在”绕开（TOCTOU / 网络盘上尤其危险）。
            //     root 已 `canonicalize` 成功（存在），所以这里只判**词法**前缀。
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
///
/// 与 [`resolve_sample_under_root`] 的区别：
/// * `base` 是 SFZ 文件父目录（相对路径的拼接基准，语义不变）；
/// * `root` 是允许访问的库根（`Programs/` 与 `Samples/` 的公共父目录）。
///
/// 允许 `Programs/../Samples` 这类**仍在库根内**的 `..`：先按词法路径落到库根内的
/// 候选，再用 `canonicalize` 复核（符号链接也不能把候选带出库根）。真正越出库根
/// （如 `../../etc/passwd`）仍在词法层判 [`SfzError::SampleEscape`]，即使文件不存在
/// 也不会被“缺文件”洗成可进计划的路径。
///
/// # Errors
///
/// * [`SfzError::SampleInvalidPath`]：空串、NUL、`base` / `root` 不可规范化，或
///   候选因权限等**非“不存在”**错误无法规范化；
/// * [`SfzError::SampleAbsolutePath`]：Windows 盘符绝对路径，或库根外**不存在**的
///   绝对路径（调用方的 `sampleFailures` 要点名“absolute”）——POSIX 前导 `/` 在
///   任何宿主上都按绝对处理（⭐ T-FIX-2012702，见 [`is_absolute_sample_path`]）；
/// * [`SfzError::SampleEscape`]：Windows 驱动器相对路径、词法候选在库根外（相对
///   `../` 或已存在的绝对路径），或规范化后的候选落在库根外（含符号链接）。
///
/// 库根内**不存在**的候选返回词法路径（`Ok`），由调用方按缺样本 / `NotFound`
/// 诊断；⛔ 不是“可以静默回退成能读”。
pub fn resolve_sample_under_roots(
    base: &Path,
    root: &Path,
    sample: &str,
) -> Result<PathBuf, SfzError> {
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
    let lexical = Path::new(&normalized);
    let absolute = is_absolute_sample_path(lexical);
    let candidate = if absolute {
        lexical.to_path_buf()
    } else {
        base_canon.join(lexical)
    };
    // ⭐ 先做**词法**归一并判根：根外相对路径即使文件不存在，也必须在这里判逃逸，
    //    不能等到 canonicalize 失败后当成“缺文件”。
    let candidate_lexical = normalize_dot_components(&candidate);
    if !candidate_lexical.starts_with(&root_canon) {
        // 根外绝对路径：**存在**的候选仍走 canonicalize 前缀检查并报 Escape
        // （app 的既有判据）；**不存在**的绝对候选报 Absolute，避免与相对
        // `../` 逃逸混为一谈（MCP 的 `sampleFailures` 要点名“absolute”）。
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
            // ⭐ 缺文件不是"非法路径"：既有调用方（app 的缺样本诊断 / MCP 的
            // `NotFound` 档）要求把**根内的不存在路径**原样交回。但符号链接
            // 仍要复核：用最近的已存在祖先 canonicalize，逃出根 ⇒ Escape。
            if let Some(ancestor) = nearest_existing_ancestor(&candidate) {
                let ancestor_canon =
                    ancestor
                        .canonicalize()
                        .map_err(|_| SfzError::SampleInvalidPath {
                            path: ancestor.display().to_string(),
                        })?;
                if !ancestor_canon.starts_with(&root_canon) {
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
    if !candidate_canon.starts_with(&root_canon) {
        return Err(SfzError::SampleEscape {
            path: sample.to_owned(),
        });
    }
    Ok(candidate_canon)
}

/// `sample=` 的路径是否**绝对**：POSIX 根（前导 `/`）在**任何宿主**上都算绝对。
///
/// ⭐ T-FIX-2012702：SFZ 的分隔符语义是 POSIX 的（入口已把 `\` 归一成 `/`），而
/// `Path::is_absolute()` 在 Windows 上对 `/x` 返回 `false`。若只信它，同一条
/// `sample=/etc/passwd.wav` 在 macOS/Linux 诊断成 “is absolute and rejected”，
/// 在 Windows 却掉进 “escapes the SFZ root” —— 跨平台诊断口径不一致，且 Windows 上
/// 会被 `base.join("/x")` 拼成根内候选（可能被误判为根内可读）。与
/// [`validate_sample_path`] 的前导 `/` 判绝对**保持同一口径**。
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
/// （`..` 在本模块的入口已被判成逃逸）。
fn lexical_path(path: &Path) -> PathBuf {
    path.components()
        .filter(|component| !matches!(component, Component::CurDir))
        .collect()
}

/// 词法上判断一条**绝对**路径是否落在 `root` 内（仅用于“候选不存在”的兜底）。
///
/// 两个参照都算根内：`root` 的规范化真路径（消除符号链接差异），以及 `root` 自身
/// 的绝对词法形态（用户写的绝对路径可能经由 root 路径上的符号链接，例如
/// `/tmp` ⇒ `/private/tmp`）。两者都不匹配 ⇒ 根外。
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
/// 初始 CC（`yeban_load_sfz.initialCc` / 预制 `cc` 段），**用户值覆盖文件值**。
///
/// 产物就是引擎种子表（`CcSeedTable::from_cc_defaults`）的入参形态 —— 用户值
/// 与文件值进的是**同一张表**，⛔ 不存在第二份平行 CC 状态。两处入口
/// （工具参数与预制段）共用本函数与同一份域校验
/// （`yeban_model::preset::validate_initial_cc`），不得各写一份合并。
///
/// `user` 的键/值由调用方保证已过域校验（`0..=127`）；本函数不钳位、不拒绝，
/// 只做覆盖合并。`user` 为空 ⇒ 返回值与 `file_defaults` 逐项相等。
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
    /// 本区域的 `sample=` 是不是**内建静音伪样本** [`BUILTIN_SILENCE_SAMPLE`]
    /// （⭐ 任务单 `#217`）。
    ///
    /// ⚠ 判的是 **`sample=` 的原始值**（[`Self::sample`]），⛔ 不是
    /// [`Self::sample_path`]：后者会拼上 `<control> default_path=` 前缀，而内建值
    /// 不是相对路径。登记语料里 3 个受影响乐器的 `default_path` 出现 **0 次**，
    /// 所以这两种判法在当前语料上读数相同；判原始值是为了**语义正确**
    /// （`default_path=samples/` ＋ `sample=*silence` 仍是静音，⛔ 不是 `samples/*silence`）。
    #[must_use]
    pub fn is_builtin_silence(&self) -> bool {
        is_builtin_silence_sample(self.sample.as_ref())
    }

    /// 本区域的 `sample=` 是不是 ARIA **内建波形伪样本**（T-FIX-2014335）。
    ///
    /// ⚠ 与 [`Self::is_builtin_silence`] 同口径：判 **`sample=` 的原始值**
    /// （[`Self::sample`]），⛔ 不是 [`Self::sample_path`]：后者会拼上
    /// `<control> default_path=` 前缀，而内建值不是相对路径。
    #[must_use]
    pub fn builtin_waveform(&self) -> Option<BuiltinWaveform> {
        builtin_waveform_sample(self.sample.as_ref())
    }

    /// ⭐ **区域起播延迟的秒数**（`delay` ＋ `delay_ccN` 按当前 CC 求值）。
    ///
    /// 公式：`delay + Σ(delay_ccN × CC_N/127)`；`cc == None` ⇒ 不猜 CC 状态，
    /// 只返回 `delay` 基值。结果夹到非负（`delay_ccN` 可为负）。
    /// 帧换算由消费方用引擎采样率完成（与 `ampeg_*` / `off_time` 同一条舍入口径）。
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
    ///
    /// ⚠ 这是**纯词法拼接**，不做沙箱检查；任何要拿它去访问文件系统的调用方都必须
    /// 改用 [`Self::sample_path_checked`]（或把结果交给带根目录的解析器）。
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
    ///
    /// # Errors
    ///
    /// * [`SfzError::SampleAbsolutePath`]：POSIX 绝对路径或 Windows 盘符绝对路径；
    /// * [`SfzError::SampleEscape`]：路径含 `..` 组件；
    /// * [`SfzError::SampleInvalidPath`]：路径含 NUL。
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

    /// keyswitch 门控是否满足。
    ///
    /// `last` 是 `[sw_lokey, sw_hikey]` 范围内**最后按下**的音（调用方负责过滤），
    /// `down` 报告某个音此刻是否按下。未声明 keyswitch 的 region 恒为 `true`。
    ///
    /// `sw_default` 只在 `last` 为 `None`（调用方从未按过 keyswitch）时补位：
    /// `last` 一旦给出就**永远**胜过 `sw_default`
    /// （出处 <https://sfzformat.com/opcodes/sw_default/>：它是 `sw_last` 的
    /// "power on default"，不是「每次都参与比较」的第二个门控）。
    #[must_use]
    pub fn keyswitch_ok(&self, last: Option<u8>, down: impl Fn(u8) -> bool) -> bool {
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

    /// CC 门控是否满足。`cc` 返回某个 CC 的当前值。
    #[must_use]
    pub fn cc_gates_ok(&self, cc: impl Fn(u8) -> u8) -> bool {
        self.cc_gates
            .iter()
            .all(|gate| (gate.lo..=gate.hi).contains(&cc(gate.cc)))
    }

    /// ⭐ **CC 触发门是否被这次变化跨入**（T-FIX-2006224）。
    ///
    /// 只认 `on_loccN` / `on_hiccN`（[`Self::cc_triggers`]），⛔ 不把
    /// `loccN` / `hiccN` 的区域门控误当触发器。判定：存在本控制器的门，
    /// 旧值在闭区间外、新值在区间内；`old == new` 恒 `false`。
    #[must_use]
    pub fn cc_trigger_crosses(&self, controller: u8, old: u8, new: u8) -> bool {
        self.cc_triggers.iter().any(|gate| {
            gate.cc == controller
                && !(gate.lo..=gate.hi).contains(&old)
                && (gate.lo..=gate.hi).contains(&new)
        })
    }

    /// ⭐ **CC 触发门**（`on_loccN` / `on_hiccN`）是否满足。`cc` 返回某个
    /// CC 的当前值；判定形状与 [`Region::cc_gates_ok`] 逐字相同（每条
    /// `[lo, hi]` 闭区间都须包含探针值），只是数据来自
    /// [`Region::cc_triggers`]。空集合恒为 `true`。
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
    ///
    /// `sw_default` **不算**门控：它只给 `sw_last` 提供缺省值，
    /// 一个只有 `sw_default` 的 region 在任何键盘状态下都匹配（与未声明 keyswitch 等价）。
    #[must_use]
    pub fn has_keyswitch_gate(&self) -> bool {
        self.sw_last.is_some() || self.sw_down.is_some() || self.sw_up.is_some()
    }

    /// 生效的 `count`（整段重复次数，T-FIX-645）：`None` ＝ 未给出**或** `count=0`
    /// （ARIA 口径，见 [`Region::count`]）；`Some(n)`（`n >= 1`）⇒ 整段共播 `n` 次。
    ///
    /// 零分配、可在实时路径调用（读一个标量字段）。
    #[must_use]
    pub const fn effective_count(&self) -> Option<u32> {
        match self.count {
            Some(n) if n > 0 => Some(n),
            _ => None,
        }
    }

    /// 生效的循环模式：`trigger=release` / `release_key` 的 region 覆盖成
    /// [`LoopMode::OneShot`]；**`count` 给出（且 `> 0`）时同样覆盖成 `one_shot`**
    /// （T-FIX-645：规范逐字 "When this opcode is defined, `loop_mode` is
    /// automatically set to **one_shot**"，见 [`Region::count`]；与显式
    /// `loop_mode`／`loop_count` 冲突时以 `count` 为准 —— `count` 重复的是整段，
    /// 不是循环窗口，窗口语义在它面前**不生效**）。
    ///
    /// 规范事实（<https://sfzformat.com/opcodes/trigger/>）：「Setting trigger to
    /// release or release_key will cause the region to play as if `loop_mode` was
    /// set to **one_shot**」。该覆盖是**读取语义**上的，不改写 `region.loop_mode`
    /// 存的原样取值；[`Region::loop_window`] 与 [`crate::PlaybackSpec`] 用本方法。
    #[must_use]
    pub fn effective_loop_mode(&self) -> LoopMode {
        if self.trigger.is_release_family() || self.effective_count().is_some() {
            LoopMode::OneShot
        } else {
            self.loop_mode
        }
    }

    /// 生效的 `off_time`（秒）：源文件给出则原样返回，否则返回规范缺省
    /// [`OFF_TIME_DEFAULT_SECONDS`]（0.006 s）。
    ///
    /// 该时长只在 `off_mode=time` 关断声部时使用（见
    /// <https://sfzformat.com/opcodes/off_time/>）；`off_mode=fast` / `normal` 的
    /// 关断语义不由它决定。
    ///
    /// 零分配、可在实时路径调用（读两个标量字段）。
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
    /// `sustain` = 百分比）。
    ///
    /// 与 [`Instrument::ampeg_value_with_cc`] 的分工：本方法是 `cc = None` 那一档，
    /// 也就是"没有 CC 状态"时应该看到的读数。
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
    /// 任务单 `#115` 起目标由 [`ModTarget`] 区分）。
    ///
    /// 空切片 ＝ 没有该族 opcode（**缺省 ⇒ 无调制**）。零分配、可在实时路径调用。
    #[must_use]
    pub fn cc_modulations(&self) -> &[CcMod] {
        &self.cc_mods
    }

    /// ⚠ **沿革别名**（台账第 278 条）：`#104` 的登记名 `ampeg_modulations`；
    /// `#115` 推广后的正名是 [`Region::cc_modulations`]。⛔ 语义未变、⛔ 不是第二份数据。
    #[must_use]
    pub fn ampeg_modulations(&self) -> &[CcMod] {
        self.cc_modulations()
    }

    /// ⭐ **该区域某参数上的力度调制量**（`ampeg_vel2…`；任务单 `#106`）。
    ///
    /// `None` ＝ 该参数的 `ampeg_vel2…` opcode **根本没出现**
    /// （**缺省 ⇒ 无调制**，与接线前逐位相同：求值期一项算术都不做）；
    /// `Some(delta)` ＝ 求值时末尾加 `delta × velocity / 127`。
    ///
    /// ⚠ 与 [`Region::cc_modulations`] 是**两支独立输入**（力度 ／ CC），
    /// 语义与公式逐字出处见 [`crate::modulation`]。零分配、`const`、可在实时路径调用。
    #[must_use]
    pub const fn ampeg_vel2(&self, param: AmpegParam) -> Option<f32> {
        self.ampeg_vel2[param.index()]
    }

    /// 该 region 是否需要「其它按住的音符数」这类外部状态（`trigger=first` /
    /// `legato`）。
    #[must_use]
    pub fn has_held_notes_gate(&self) -> bool {
        matches!(self.trigger, Trigger::First | Trigger::Legato)
    }

    /// 该 region 是否满足一次**完整的**触发查询。
    ///
    /// 这是 [`Instrument::region_for_with`] 内部那个选择谓词的**公开薄包装**
    /// （实现就是同一个 `region_matches`）：门控口径 = 键 ＋ 力度 ＋ 通道 ＋
    /// `trigger` 事件（含 `held_notes`）＋ keyswitch ＋ CC，严格策略见 [`RegionQuery`]。
    ///
    /// # 为什么公开它
    ///
    /// 消费方（例如 `yeban-engine` 的**摊平表**）需要与 `region_for_with` **同一份**
    /// 区域选择口径，但又不需要「轮替 / 只取第一条」那半边语义。此前消费方只能自己拼
    /// `matches_key && matches_velocity`，于是**静默绕过**了 trigger / keyswitch /
    /// channel / CC 门控 —— `trigger=release` 的 region 会在 note-on 时被选中。
    /// 本方法是那条口径的**唯一出口**，消费方⛔ 不应再自拼谓词。
    ///
    /// 零分配、无锁、无 I/O（只读字段与调用方的探针闭包）。
    #[must_use]
    pub fn matches_query(&self, query: &RegionQuery<'_>) -> bool {
        region_matches(self, query)
    }

    /// ⭐ 本 region 有没有**生效的**随机轮替门（`lorand` / `hirand`）。
    ///
    /// 缺省对 `(0, 1)` 覆盖整个 `[0, 1)` ⇒ 不是门（[`Self::accepts_rand`]
    /// 恒 `true`）。只有文件真的写窄了区间才算有门 —— 消费方（引擎摊平表
    /// 的 `has_rand`、触发计数推进条件）用它区分「语料绝大多数」的零成本
    /// 情形，与 `seq_length > 1` 之于 `seq_*` 是同一条判形。
    #[must_use]
    pub fn has_rand_gate(&self) -> bool {
        self.lorand > LORAND_DEFAULT || self.hirand < HIRAND_DEFAULT
    }

    /// ⭐ 本次触发的随机数 `rand` 是否落在本 region 的 `[lorand, hirand)` 内。
    ///
    /// 规范口径（<https://sfzformat.com/opcodes/lorand/>）：`lorand <= r`
    /// 且 `r < hirand`。`rand` 必须由 [`trigger_rand`] 派生（`[0, 1)`），
    /// 同一次触发只派生一次、全部候选共用 —— ⛔ 不许逐 region 各抽一个
    /// （那是格式页点名的 ARIA 反例：多麦克风层会抽到不同段而错位）。
    ///
    /// ⚠ 本判定**不在** [`Self::matches_query`] 里：与 `seq_*` 同理，随机门
    /// 是**触发期选择**层（依赖「第几次触发」），不是静态门控；把它塞进
    /// 静态谓词会让按需装载 / 摊平掩码这类「还没发生触发」的消费方按某一个
    /// 固定随机数误杀 region。选择入口 [`Instrument::region_for_with`] 与
    /// 引擎触发路径各自在选择层调用本方法。
    ///
    /// 零分配、无状态，可在实时路径调用。
    #[must_use]
    pub fn accepts_rand(&self, rand: f32) -> bool {
        rand >= self.lorand && rand < self.hirand
    }

    /// `amp_veltrack` 标准曲线的力度 → 线性振幅（[`veltrack_gain`] 的绑定版）。
    ///
    /// 只在 [`Region::velocity_curve`] 为 `None` 时参与 [`Region::velocity_gain`]；
    /// 单独暴露是为了让消费方能显式选择「忽略文件里的显式点表、只用 `amp_veltrack`」。
    ///
    /// 零分配、可在实时路径调用（读一个标量字段 + 一个 `powf`）。
    #[must_use]
    pub fn veltrack_gain(&self, velocity: u8) -> f32 {
        veltrack_gain(velocity, self.amp_veltrack)
    }

    /// 力度 → **线性振幅**（0.0 = 静音，1.0 = 满幅）。
    ///
    /// 规则（出处与工程裁决见 [`crate::velocity`] 的模块文档）：
    ///
    /// | 条件 | 结果 |
    /// | :--- | :--- |
    /// | 文件给出了 `amp_velcurve_N` | [`VelocityCurve::amplitude`]（规范线性插值 + 缺省端点） |
    /// | 否则 | [`Region::veltrack_gain`]（`amp_veltrack` 幂律，缺省 100 ⇒ `(v/127)^2`） |
    ///
    /// **工程裁决**：两套都给出时**显式点表胜**。依据是 `amp_velcurve_N` 页的表格行把
    /// 该 opcode 的 Default 写成 "Standard curve (see `amp_veltrack`)" ——
    /// 即点表的缺省**就是** `amp_veltrack` 的标准曲线，所以文件一旦给出点表，它就是
    /// 对标准曲线的**覆写**而不是叠乘。同页正文也把两者说成**替代**关系：
    /// "Both `amp_velcurve_n` and `amp_veltrack` can be used together, though there's
    /// probably more risk of confusion than benefit to doing this."
    /// （登记语料里有 21 个文件同时给出两者，所以这不是纯理论问题。）
    ///
    /// **与 [`crate::playback::PlaybackSpec::gain`] 的分工**：那个只是 `volume` 的 dB→线性
    /// 换算，**不含**力度；本方法的结果由
    /// [`crate::playback::PlaybackSpec::velocity_gain`] 单独携带，两者相乘见
    /// [`crate::playback::PlaybackSpec::total_gain`]。这样「只折 volume」的既有消费方
    /// 一个字都不用改。
    ///
    /// 零分配、无锁、无 I/O，可在实时路径调用。
    #[must_use]
    pub fn velocity_gain(&self, velocity: u8) -> f32 {
        match &self.velocity_curve {
            Some(curve) => curve.amplitude(velocity),
            None => self.veltrack_gain(velocity),
        }
    }

    /// 交叉淡化增益（`xfin_*` / `xfout_*`）：0.0 = 静音，1.0 = 满幅。
    ///
    /// 规则（出处与工程裁决见 [`crate::crossfade`]）：
    ///
    /// | 条件 | 结果 |
    /// | :--- | :--- |
    /// | 该 region 没有任何 `xfin_*` / `xfout_*` | 1.0（恒等） |
    /// | 一段区间长度非正（`high <= low`） | 该段 1.0（不改变音量） |
    /// | 键盘位置轴 | `query.note` |
    /// | 力度轴 | `query.velocity` |
    /// | CC 轴且 `query.cc` 给出了探针 | 探针读数 |
    /// | CC 轴且**未**给出探针 | 该段 1.0 |
    ///
    /// 多段（多个 CC、以及淡入与淡出同时存在）的合并方式是**相乘** ——
    /// 规范正文说同时使用 `xfin_*` 与 `xfout_*` 时各 region「all will be triggered -
    /// but some of them may play at zero volume」（<https://sfzformat.com/opcodes/xfin_loccN/>），
    /// 即各段各自给出一个 [0, 1] 的音量因子。
    ///
    /// **未提供 CC 状态时取 1.0 而不是 0.0** 是刻意的：该轴于是**不贡献**衰减，
    /// 与既有行为（本 crate 在此之前完全忽略这一族）一致，也不会把整层静音。
    /// 这与 [`Region::cc_gates_ok`] 的严格策略（未提供状态 ⇒ 不匹配）不同，
    /// 因为那条决定「region 是否发声」，这条只决定「发声的层音量多大」。
    ///
    /// 零分配、无锁、无阻塞 I/O、无日志：遍历已构造好的切片，逐段做整数减法、
    /// 一次浮点除法与（`power` 曲线时）一次 `sqrt`。可在逐样本路径调用。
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
///
/// **严格策略**（刻意选择，记在 notes）：region 声明了 keyswitch / CC / `first` /
/// `legato` 门控，而查询没有提供对应状态时，该 region **不**匹配。这样「未接线的门控」
/// 不会悄悄发声，也保证同一输入永远同一结果 [ARCH-DET-001]。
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
    ///
    /// `None` 表示调用方未提供该状态；严格策略下 `first` / `legato` region 因此不匹配。
    pub held_notes: Option<u32>,
    /// `[sw_lokey, sw_hikey]` 范围内最后按下的音。
    pub last_keyswitch: Option<u8>,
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
            keys_down: None,
            cc: None,
        }
    }

    /// note-off 查询（`trigger=release` / `release_key` 用）。
    ///
    /// `pedal_down` 是延音踏板此刻是否踩下：踩下时 `release` region 不匹配，
    /// `release_key` 仍然匹配（见 [`TriggerEvent::NoteOff`]）。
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
///
/// 一次调用完成「选 region → 可渲染的采样描述」见 [`Instrument::playback_for`]
/// （实现在 [`crate::playback`]）。
#[derive(Debug, Clone, PartialEq)]
pub struct Instrument<'a> {
    regions: Vec<Region<'a>>,
    /// `<curve>` 段定义的调制曲线（文件出现顺序，确定性；同一编号重复定义会被拒绝）。
    curves: Vec<Curve>,
    /// `<effect>` 段定义的效果器总线声明（文件出现顺序，确定性；不去重）。
    effects: Vec<Effect<'a>>,
    /// `<midi>` 段定义的 MIDI 预处理器声明（文件出现顺序，确定性；不去重、空段也登记、
    /// 段内 opcode 原样保存不解释）。
    midi_sections: Vec<MidiSection<'a>>,
    /// `<control>` 段里的 `label_ccN`（按 CC 下标升序，确定性；同一下标后者覆盖前者）。
    ///
    /// 与 [`Region::labels`] 的分工：`<control>` 是**文件级**作用域
    /// （规范里 `<control>` 的 opcode 不属于 `region → group → master → global` 继承链，
    /// 本 crate 此前只用它读 `default_path`），因此这些标签放在乐器上而不是每个 region 上。
    /// 登记语料里 `label_ccN` 的 1672 处出现**全部**在 `<control>` 段里。
    control_cc_labels: BTreeMap<u16, Cow<'a, str>>,
    /// `<control>` 段里的 `set_ccN` 初始值（按 CC 下标升序，确定性；同一下标后者覆盖前者）。
    ///
    /// 规范出处、四条工程裁决与登记语料普查见 [`crate::control`]。与上面那张表同样
    /// 放在乐器上：`<control>` 不属于继承链，且这个初值是**整份文件**的属性。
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

    /// 文件自带移位 (a) 的**逐 region 归属**：产出 `(region 下标, 移位半音)`，
    /// 只含 (a) 非零的 region（文件顺序，确定性）。
    ///
    /// 口径（`docs/ledger/sfz-core-notes.md` §14.4 的 (a) 层报告）：位置语义下
    /// 不同 `<control>` 段可以给不同 region 不同的 (a) ⇒ ⛔ 不压成乐器级单值；
    /// 装载回执据此报告「哪些 region 吃到了文件自带移位、吃了多少」。
    /// 空迭代 ⇒ 文件没有对任何 region 声明移位。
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
    ///
    /// 取不到时调用方可以退回 ARIA 内建曲线，见 [`Curve::built_in`]。
    #[must_use]
    pub fn curve(&self, index: u8) -> Option<&Curve> {
        self.curves.iter().find(|curve| curve.index() == index)
    }

    /// 全部 `<effect>` 段（保持文件出现顺序，确定性；同一个 `bus` 上可以有多条）。
    ///
    /// 只含登记到了至少一个规范 opcode 的段：空 `<effect>` 段（含「只写了非规范 opcode」
    /// 的段）不产生条目，见 [`Effect`]。
    #[must_use]
    pub fn effects(&self) -> &[Effect<'a>] {
        &self.effects
    }

    /// 全部 `<midi>` 段（保持文件出现顺序，确定性；段不去重、空段也在内）。
    ///
    /// 段内 opcode 是**原样**登记的（名字 / 取值 / 行号），本 crate **不解释**它们的语义：
    /// ARIA 的 `<midi>` opcode 词汇跨播放器不一致，且本切片无法核验规范表。
    /// 读取本切片零分配、无锁、无 I/O，可在实时路径使用。
    #[must_use]
    pub fn midi_sections(&self) -> &[MidiSection<'a>] {
        &self.midi_sections
    }

    /// 文件是否声明了 ARIA 的 MIDI 预处理器。
    ///
    /// 规范原文（<https://sfzformat.com/headers/midi/>，转引自 [`EffectBus::Midi`]）：
    /// "From ARIA v1.0.8.0+ an `<effect>` section with a `bus=midi` can be used instead."
    /// ⇒ **两种写法等价**，任一出现即为 `true`：至少一个 `<midi>` 段，或至少一条
    /// `bus=midi` 的 `<effect>` 声明。
    ///
    /// 零分配、无锁、无 I/O，可在实时路径调用。
    #[must_use]
    pub fn midi_preprocessor_declared(&self) -> bool {
        !self.midi_sections.is_empty()
            || self
                .effects
                .iter()
                .any(|effect| effect.bus() == EffectBus::Midi)
    }

    /// 求一条曲线的值：**文件内定义的优先**，否则退回 ARIA 内建曲线。
    ///
    /// 返回 `None` 表示这个编号既没有定义、也不是内建（`0..=254` 之外，或 4..=6 这类
    /// 规范只说 `Nonlinear` 而没给公式的内建曲线）。该调用零分配、无锁、无 I/O，
    /// 可在实时路径使用。
    #[must_use]
    pub fn curve_value_at(&self, index: u8, x: f32) -> Option<f32> {
        if let Some(curve) = self.curve(index) {
            return Some(curve.value_at(x));
        }
        Curve::built_in(index).map(|curve| curve.value_at(x))
    }

    /// `<control>` 段里声明的 `label_ccN` 标签表（按 CC 下标升序，确定性）。
    ///
    /// 规范出处 <https://sfzformat.com/opcodes/label_ccN/>："Creates a label for the
    /// MIDI CC."。`<control>` 不是 `region → group → master → global` 继承链的一环，
    /// 因此这些标签挂在乐器上；写在四个继承作用域里的 `label_ccN` 则在
    /// [`Region::labels`] 的 `cc_labels` 上（更具体的作用域优先，由调用方合并）。
    ///
    /// 下标上界 [`crate::label::MAX_CC_LABEL_INDEX`] 的理由见 [`crate::label`] 的模块文档。
    /// 该调用零分配、无锁、无 I/O，可在实时路径使用。
    #[must_use]
    pub fn cc_labels(&self) -> &BTreeMap<u16, Cow<'a, str>> {
        &self.control_cc_labels
    }

    /// `<control>` 段里声明的 `set_ccN` 初始值（按 CC 下标升序，确定性）。
    ///
    /// 规范出处 <https://sfzformat.com/opcodes/set_ccN/>："Sets a default initial value
    /// for MIDI CC number N, when the instrument is initially loaded. Used under the
    /// ‹`control`› header."；表格 Range = `0 to 127`。
    ///
    /// **用途**：调用方（引擎）应当在加载乐器时把每个 `cc` 置为对应 `value`，
    /// 再让 [`Region::cc_gates_ok`] / [`Region::crossfade_gain`] 去读那个 CC 状态 ——
    /// 否则 `loccN` / `hiccN` 门控与 `xfin_loccN` / `xfout_*` 交叉淡化会从错的档位起步。
    /// 本 crate 自己**不**持有 CC 状态，也**不**替调用方应用这些初值。
    ///
    /// 与 [`Instrument::cc_labels`] 的分工：`label_ccN` 只影响显示，`set_ccN` 是初值。
    /// 下标域、取值域与作用域口径见 [`crate::control`]。
    /// 该调用零分配、无锁、无 I/O，可在实时路径使用。
    #[must_use]
    pub fn cc_defaults(&self) -> &BTreeMap<u16, u8> {
        &self.control_cc_defaults
    }

    /// 取某个 CC 下标的 `set_ccN` 初始值（[`None`] 表示该 CC 没有声明初值）。
    ///
    /// `BTreeMap` 查找，零分配、无锁、无 I/O，可在实时路径使用。
    #[must_use]
    pub fn cc_default(&self, cc: u16) -> Option<u8> {
        self.control_cc_defaults.get(&cc).copied()
    }

    /// ⭐ **把 `_curveccN` 的下标解析成一条曲线**（任务单 `#104` 的曲线解析点）。
    ///
    /// 次序（规范明文，见 [`crate::modulation`] 的模块文档）：
    /// 1. **内建** `0..=3`（[`Curve::built_in`]：`‹curve›` 页给出"从 A 到 B 线性"的公式）；
    /// 2. 文件里的 **`<curve>` 段**（[`Instrument::curve`]；规范要求自定义编号 ≥ 7）。
    ///
    /// 内建 `4..=6` 被规范称为 `Nonlinear` 却**没有给出任何公式**（见 [`crate::curve`]），
    /// `≥ 7` 又没有对应 `<curve>` 段 ⇒ **都返回 [`None`]**：⛔ 本 crate 不发明曲线形状。
    /// 调用方必须把 `None` 如实报出去（[`Instrument::ampeg_value_with_cc`] 把它计进
    /// 第二个返回值），⛔ 不得当成曲线 0。
    ///
    /// ⚠ 命中 `<curve>` 时会 clone 点表（构造/离线路径）⇒ ⛔ 不在实时回调里调用。
    #[must_use]
    pub fn modulation_curve(&self, index: u8) -> Option<Curve> {
        Curve::built_in(index).or_else(|| self.curve(index).cloned())
    }

    /// ⭐ **求某区域某 `ampeg_*` 参数在给定 CC 探针下的取值**：`base + Σ delta ×
    /// curve(cc)`（公式、逐字出处与工程裁决见 [`crate::modulation`] 模块文档）。
    ///
    /// * `probe == None` ⇒ **无调制**：返回基准值 ＋ 未施加数 `0`
    ///   （＝ [`Region::ampeg_base`]，与接线前的读数逐位相同）；
    /// * `probe == Some` ⇒ 逐项相加；`curve` 解析不到的项**计进第二个返回值**且
    ///   **不贡献**任何量（⛔ 不静默当成曲线 0）；
    /// * 返回 `(取值, 未施加的调制项数)`。
    ///
    /// ⚠ **只覆盖离线**：它按需 clone `<curve>` 点表（求值期分配）⇒
    /// ⛔ 不得在音频回调里调用。实时侧要用定长形状
    /// （[`crate::modulation::BakedAmpegCcMod`]，由 `yeban-engine` 的摊平表承载）。
    #[must_use]
    pub fn ampeg_value_with_cc(
        &self,
        region: &Region<'_>,
        param: AmpegParam,
        probe: Option<&dyn Fn(u8) -> u8>,
    ) -> (f32, usize) {
        let base = region.ampeg_base(param);
        let probe = some_or_return!(probe, (base, 0));
        let baked = bake_cc_mods(region.cc_modulations(), |index| {
            self.modulation_curve(index)
        });
        crate::modulation::ampeg_value_with_baked(base, param, &baked, probe)
    }

    /// ⭐ **求某区域某 `ampeg_*` 参数在给定 CC 探针 ＋ 音符力度下的取值**（任务单 `#106`）：
    /// `base + Σ delta_cc × curve(cc) + delta_vel2 × velocity / 127`
    /// （公式、逐字出处与工程裁决见 [`crate::modulation`] 模块文档 §4）。
    ///
    /// 与 [`Instrument::ampeg_value_with_cc`] 的关系：**同一份** CC 求和
    /// （`crate::modulation::ampeg_value_with_baked` 是合一求值的薄包装），
    /// 本方法**多一支力度输入**。
    ///
    /// * `probe == None` ⇒ 不读任何 CC；力度项照算（`None` ⇒ 一项算术都不做）；
    /// * `probe == Some` ⇒ CC 项逐项相加；`curve` 解析不到的项**计进第二个返回值**
    ///   且**不贡献**任何量（⛔ 不静默当成曲线 0）；
    /// * 返回 `(取值, 未施加的 CC 调制项数)`。
    ///
    /// ⚠ **只覆盖离线**：它按需 clone `<curve>` 点表（求值期分配）⇒
    /// ⛔ 不得在音频回调里调用。实时侧要用定长形状
    /// （[`crate::modulation::BakedAmpegCcMod`]，由 `yeban-engine` 的摊平表承载）。
    #[must_use]
    pub fn ampeg_value_with_cc_and_velocity(
        &self,
        region: &Region<'_>,
        param: AmpegParam,
        velocity: u8,
        probe: Option<&dyn Fn(u8) -> u8>,
    ) -> (f32, usize) {
        let base = region.ampeg_base(param);
        let vel2 = region.ampeg_vel2(param);
        let Some(probe) = probe else {
            // 没有 CC 状态 ⇒ 只剩力度项（仍是**同一份**合一求值，⛔ 不是第二套公式）。
            return crate::modulation::ampeg_value_with_baked_and_vel2(
                base,
                param,
                &[],
                vel2,
                velocity,
                None,
            );
        };
        let baked = bake_cc_mods(region.cc_modulations(), |index| {
            self.modulation_curve(index)
        });
        crate::modulation::ampeg_value_with_baked_and_vel2(
            base,
            param,
            &baked,
            vel2,
            velocity,
            Some(probe),
        )
    }

    /// ⭐ **求某区域 `amplitude` 在给定 CC 探针下的有效值**（单位 %）：
    /// `amplitude + Σ delta × curve(probe(cc))`，只计
    /// [`ModTarget::Amplitude`] 的调制项（公式与逐字出处见
    /// [`crate::modulation`] 模块文档 §5）。
    ///
    /// 与 [`Instrument::ampeg_value_with_cc`] 的分工：那支服务 `ampeg_*` 五个
    /// 参数，曲线经 [`Instrument::modulation_curve`] 烘焙后求和；本支逐项走
    /// [`Instrument::curve_value_at`]、按 [`Region::cc_modulations`] 的原序
    /// 相加。两条曲线解析次序在本仓**不可能分叉**：内建曲线只有 `0..=3`
    /// 有公式，文件 `<curve>` 的下标 `≤ 6` 又在解析期被拒
    /// （`ReservedCurveIndex`）⇒ 任一下标至多只有一个来源。
    ///
    /// * `curve` 解析不到的项**不贡献**，并计进第二个返回值
    ///   （⛔ 不当成曲线 0 —— 与 `ampeg_value_with_cc` 的计数口径一致）；
    /// * 返回 `(有效值, 未施加的调制项数)`。
    ///
    /// ⚠ 这是**装载期/离线**读法（MCP 装载普查问"缺省 CC 下有效增益是否为
    /// 0"就走它）：实时与摊平路径的振幅走烘焙表
    /// （`cc_value_with_baked_and_vel2`，判据 `S103` 钉三路一致），⛔ 不经本方法。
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
    ///
    /// 规范出处 <https://sfzformat.com/opcodes/sw_label/> 的 "Practical
    /// Considerations"："`sw_label` causes ARIA/Sforzando to display the most recent
    /// selected keyswitch label appear on its interface."。
    ///
    /// `last` 是 `[sw_lokey, sw_hikey]` 范围内最后按下的音（与
    /// [`Region::keyswitch_ok`] 的入参同口径）；传 [`None`] 表示调用方从未按过任何
    /// keyswitch，此时按 `sw_default` 的「开机缺省值」语义取值
    /// （出处 <https://sfzformat.com/opcodes/sw_default/>）。
    ///
    /// **判定规则**（工程裁决，规范只说要显示，没给算法）：按**文件出现顺序**扫描
    /// region，返回第一个满足下面两条的 region 的 [`Labels::keyswitch_label`]：
    ///
    /// 1. 它声明了 `sw_last`（只有 `sw_label` 而没有 `sw_last` 的 region 不参与 ——
    ///    没有 keyswitch 就没有「选中的 keyswitch」）；
    /// 2. `sw_last == last.unwrap_or(该 region 生效的 sw_default)`。
    ///
    /// 因此 `last` 给出时**永远**胜过 `sw_default`（与 [`Region::keyswitch_ok`] 一致）。
    /// 返回值借用 `self`；该调用零分配、无锁、无 I/O（线性扫描），可在实时路径使用。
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
    /// region（单选查询），⛔ **不是**"唯一发声的 region"。SFZ 的播放语义是
    /// **all（叠加）**：一次触发下**所有**匹配 region 都发声并相加
    /// （见 `yeban-engine/src/sfz_instrument.rs` 模块头"多匹配语义 = all"）。
    /// 不要把这里返回的"首条"当成整条音符的发声结论；要看实际排程请用
    /// [`Instrument::playback_for`] 或 [`Instrument::regions`]。
    ///
    /// 选择该音符 / 力度应该演奏的 region（note-on 事件，轮替序号为 0）。
    ///
    /// 等价于 `region_for_with(RegionQuery::new(note, velocity))`。
    /// note-on 事件**不会**选中 `trigger=release` / `release_key` 的 region
    /// （它们由 [`RegionQuery::note_off`] 选中）。
    #[must_use]
    pub fn region_for(&self, note: u8, velocity: u8) -> Option<&Region<'a>> {
        self.region_for_with(RegionQuery::new(note, velocity))
    }

    /// 带完整上下文（轮替序号 / 通道 / keyswitch / CC）确定性地选择**第一条**匹配 region。
    ///
    /// ⚠ 同 [`Instrument::region_for`]：这是**单选**查询，回放是 all 叠加；
    /// ⛔ 不可把"首条"解读为"唯一发声"（ISS-MX333DGQ-8747A3）。
    ///
    /// 轮替算法（**不使用不可复现的随机数**，满足 [ARCH-DET-001]）：
    /// 1. 由查询的触发身份派生本次触发的随机数（[`trigger_rand`]，同次触发
    ///    全部候选共用一个值）；
    /// 2. 在候选里找第一个「完整匹配 ＋ 随机门通过」的 region，取它的
    ///    `seq_length` 作为组长 `L`；
    /// 3. 目标序号 `target = (occurrence % L) + 1`；
    /// 4. 返回第一个 `seq_position == target` 且完整匹配、随机门通过的 region；
    /// 5. 若无人命中，退回「第一个完整匹配且随机门通过」的 region。
    ///
    /// ⭐ 随机门（`lorand` / `hirand`）在三段扫描里**都**生效：覆盖留缝时
    /// 第 5 步同样无人命中 ⇒ 返回 `None`（规范明示的「落缝即静音」，
    /// ⛔ 不兜底改选）。与 `seq_*` 的组合即规范示例的形状：`seq` 先按
    /// `target` 定子集，随机门在子集内选段，两门同过才命中。
    ///
    /// 全过程只做三次线性扫描，**零分配**，可在实时路径调用。
    #[must_use]
    pub fn region_for_with(&self, query: RegionQuery<'_>) -> Option<&Region<'a>> {
        self.region_for_query(&query)
    }

    /// [`Instrument::region_for_with`] 的**借用**版（同一个算法）。
    ///
    /// 供 [`Instrument::playback_for`] 复用同一次查询：它既要选 region，又要把
    /// `RegionQuery` 交给 [`Region::crossfade_gain`]（那需要 CC 状态），而
    /// `RegionQuery` 不实现 `Clone`。全过程只做三次线性扫描，**零分配**。
    pub(crate) fn region_for_query(&self, query: &RegionQuery<'_>) -> Option<&Region<'a>> {
        let bucket = self.key_buckets.get(query.note as usize)?;

        // ⭐ 本次触发的随机数：只派生**一次**，三段扫描的全部候选共用
        // （规范要求；逐 region 各抽一个是格式页点名的 ARIA 反例）。
        // 没有随机门的候选恒通过（缺省区间覆盖 [0, 1)）⇒ 既有行为逐位不变。
        let rand = trigger_rand(query.occurrence, query.note, query.channel);

        let mut seq_length = 1u32;
        for &index in bucket {
            let region = &self.regions[index as usize];
            if region_matches(region, query) && region.accepts_rand(rand) {
                seq_length = region.seq_length.max(1);
                break;
            }
        }

        let target = (query.occurrence % u64::from(seq_length)) as u32 + 1;
        for &index in bucket {
            let region = &self.regions[index as usize];
            if region.seq_position == target
                && region_matches(region, query)
                && region.accepts_rand(rand)
            {
                return Some(region);
            }
        }

        for &index in bucket {
            let region = &self.regions[index as usize];
            if region_matches(region, query) && region.accepts_rand(rand) {
                return Some(region);
            }
        }
        None
    }
}

/// ⭐ **一次触发的确定性随机数**（`lorand` / `hirand` 的唯一派生点）。
///
/// 规范（<https://sfzformat.com/opcodes/lorand/>）只要求：每次 note-on 生成
/// 一个 `[0, 1)` 的新随机数、同次触发的全部 region 共用。本仓的离线渲染
/// 必须可复现（[ARCH-DET-001]、种子绑定常驻口径），因此这里**不抽真随机**，
/// 而是把随机数定义成触发身份的纯函数：
///
/// * **种子材料** ＝ `(occurrence, note, channel)` —— `occurrence` 是该键的
///   第几次触发（与 `seq_*` 轮替同一个计数事件），逐次触发必然换值；
///   `note` / `channel` 让不同键、不同通道的同序触发互不相关。
/// * **算法** ＝ splitmix64 终混（纯整数乘加与移位，跨平台逐位一致），
///   取高 24 位映射到 `[0, 1)`（`f32` 尾数恰 24 位 ⇒ 无舍入偏倚）。
///
/// ⚠ **乐器实例标识不在种子里**：触发层（[`RegionQuery`]、引擎声部池、
/// 离线采样器）都不持有实例标识，本函数签名如实只收触发身份。后果是两件
/// 加载了**同一份库**、收到**同一串音符**的乐器会选出同一串变体 —— 音乐上
/// 无害（每件乐器各自仍是随机轮替），登记在此，⛔ 不用加载顺序计数器之类
/// 的不可复现来源硬凑实例区分。实时与离线两侧都经本函数派生（引擎触发
/// 路径的通道恒为 1，与 [`RegionQuery::new`] 的缺省一致）⇒ 同一触发身份
/// 两侧选出同一 region。
///
/// 零分配、无状态、无熵源，可在实时路径调用。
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
    // 高 24 位 → [0, 1)：`2^-24` 是精确的 2 的幂，乘法无舍入。
    ((z >> 40) as f32) * (1.0 / 16_777_216.0)
}

/// ⭐ **`offset_random` 的位移算术**（唯一实现；本片）。
///
/// 输入：`offset_random`（采样点，`u32`）与本次触发的随机数 `rand`（`[0, 1)`，
/// 由 [`trigger_rand`] 派生）。输出：加在 `offset` 上的**非负**位移（采样点）。
///
/// # 口径（三条，均为 README 级裁决，登记在
/// `docs/ledger/sfz-random-start-notes.md`）
///
/// 1. **单极**：位移 ∈ `[0, offset_random)`。格式页逐字 "**Unipolar in ARIA,
///    Cakewalk and rcg sfz.**" ⇒ 本仓取只加不减的那一支（⛔ 不造 ±N 双极）。
/// 2. **向下取整**：`floor(rand × N)`。用 `f64` 做乘再截断 —— `N` 可以到
///    `u32::MAX`，`f32` 的 24 位尾数在 `N > 2^24` 时会丢低位 ⇒ 用 `f64`（53 位）
///    才能让"随机源本身的精度"而不是算术成为唯一舍入来源。
/// 3. **退化**：`N = 0` ⇒ 恰 `0`；`rand` 非有限或越界 ⇒ 按 `0` 处理（`NaN`
///    不能污染偏移量）。`as u64` 在 Rust 里是**饱和**转换，但上面的钳位已让
///    输入落在 `[0, N]` ⇒ 不会触到饱和分支。
///
/// 零分配、无状态 ⇒ 可在实时路径调用。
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
    // `rand < 1` ⇒ 乘积 < N ⇒ 结果恒在 `[0, N)`；`as u64` 是截断（＝ floor）。
    (f64::from(rand) * f64::from(offset_random)) as u64
}

/// ⭐ **`rt_decay` 的按住时长衰减乘子**（唯一实现；本片）。
///
/// 输入：`rt_decay`（dB/秒，`0..=200`）与按住秒数。输出：`10 ^ (−(rt_decay × 秒数) / 20)`。
/// `rt_decay = 0`（缺省）⇒ 恰 `1.0`；非有限 / 负秒数 ⇒ 按 `0` 处理。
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
///
/// 输入：`amp_random`（dB，`0..=24`）与本次触发的随机数 `rand`（`[0, 1)`）。
/// 输出：线性增益乘子 `10 ^ (−(rand × amp_random) / 20)`。
///
/// # 口径
///
/// * **单极衰减**：格式页逐字 "In ARIA and Cakewalk, `amp_random` is **unipolar**."
///   ⇒ 实际音量落在 `[−amp_random, 0]` dB（⛔ 不是 ±）。
/// * **与 `volume` 分开**：`amp_random` 是**触发期**的独立乘子，⛔ 不改写
///   `Region::volume` 的读数；两者在增益链上相乘。
/// * **退化**：`amp_random = 0` ⇒ 恰 `1.0`（`powf` 的 `2^0` 之外再走一次短路，
///   让"没有该 opcode"的文件在增益链上**逐位不变**）；非有限 `rand` ⇒ 取 `0`
///   （⇒ 乘子 `1.0`）。
///
/// 零分配、无状态 ⇒ 可在实时路径调用。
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
    // 与 `volume` 同一条 dB → 线性换算（`10 ^ (dB / 20)`），只是 dB 取负、
    // 由 `rand` 在 `[0, amp_random]` 内缩放。`f32` 与既有增益链同精度。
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

    // `trigger` 事件门控：note-on 事件永不选中 `trigger=release` / `release_key`
    // 的 region，note-off 事件永不选中 note-on 家族的 region。
    if !region.trigger.responds_to(query.event) || !region.trigger.held_notes_ok(query.held_notes) {
        return false;
    }

    if region.has_keyswitch_gate() {
        // 严格策略：`sw_last` 需要「最后按下的 keyswitch」这份外部状态。唯一的例外是
        // region 自己带了 `sw_default` —— 那时「没有状态」正是开机缺省值的适用时刻
        // （见 `Region::keyswitch_ok`），不再算「未接线的门控」。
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

    // ⭐ CC 触发门（`on_loccN` / `on_hiccN`）：与 CC 门控同一条严格策略
    // （未提供探针 ⇒ 不匹配），判定在本片口径下于 note-on 查询求值
    // （范围裁决见 [`Region::cc_triggers`]）。
    if !region.cc_triggers.is_empty() {
        let probe = some_or_return!(query.cc, false);
        if !region.cc_triggers_ok(probe) {
            return false;
        }
    }

    true
}

// ---------------------------------------------------------------------------
// <region> 归约
// ---------------------------------------------------------------------------

/// 按 `region → group → master → global` 的优先级读取 opcode。
///
/// 四级链的规范依据："The master header is an extra level added inbetween group and
/// global for the ARIA player." <https://sfzformat.com/headers/>
pub(crate) struct Scopes<'m, 'a> {
    pub(crate) region: &'m OpcodeMap<'a>,
    pub(crate) group: &'m OpcodeMap<'a>,
    pub(crate) master: &'m OpcodeMap<'a>,
    pub(crate) global: &'m OpcodeMap<'a>,
    pub(crate) line: usize,
    /// ⭐ **已消费 opcode 名的登记表**（未知 opcode 告警的依据，见
    /// [`crate::parser::Warning::UnknownOpcode`]）：[`Scopes::get`] 查过的
    /// 名字与各家族遍历**认领**过的名字都记在这里；归约结束后作用域表
    /// 里**没**被记过的名字就是没有任何一处读它 ⇒ 解析器逐名告警
    /// （Wang 2026-11-18「默认不能静默」）。由解析器持有、跨 region
    /// 累积（消费事实不因 region 边界失效）。
    pub(crate) consumed: &'m RefCell<BTreeSet<String>>,
}

/// 消费登记的唯一实现（见 [`Scopes::consumed`]）：不经 `Scopes` 的
/// 收集器（如 [`collect_cc_intervals`]）共用这一份，⛔ 不各写一份。
pub(crate) fn note_consumed_name(consumed: &RefCell<BTreeSet<String>>, name: &str) {
    let mut set = consumed.borrow_mut();
    if !set.contains(name) {
        set.insert(name.to_string());
    }
}

impl<'a> Scopes<'_, 'a> {
    /// 记下「这个名字本装载器认得」（消费登记；重复登记无副作用）。
    pub(crate) fn note_consumed(&self, name: &str) {
        note_consumed_name(self.consumed, name);
    }

    fn get(&self, name: &'static str) -> Option<OpcodeValue<'a>> {
        self.note_consumed(name);
        [self.region, self.group, self.master, self.global]
            .into_iter()
            .find_map(|map| map.get(name))
            .map(|value| OpcodeValue::new(name, value.clone(), self.line))
    }

    /// 只在**一个指定作用域**里读 opcode（⛔ 不沿 `region → group → master → global`
    /// 继承）。用于 `global_volume` / `master_volume` / `group_volume` 这类**名字本身
    /// 就带作用域**的 opcode：它们的语义是「各自作用域的静态增益」，不是 `volume`
    /// 的别名，也不能由下层继承覆盖。
    ///
    /// 只有该作用域**真的有**这个名字时才登记为已消费；若名字写错作用域（例如把
    /// `global_volume` 写进 `<region>`），它仍按未知 opcode 走向告警，而不是被
    /// 这里静默吞掉。
    fn get_in_scope(&self, map: &OpcodeMap<'a>, name: &'static str) -> Option<OpcodeValue<'a>> {
        map.get(name).map(|value| {
            self.note_consumed(name);
            OpcodeValue::new(name, value.clone(), self.line)
        })
    }
}

/// `global_volume` / `master_volume` / `group_volume` 的规范范围（dB）。
///
/// 三页各只有一张表，逐字同域：`| global_volume | ARIA | float | 0 | -144 to 6 | dB |`
/// （<https://sfzformat.com/opcodes/global_volume/>、
/// <https://sfzformat.com/opcodes/master_volume/>、
/// <https://sfzformat.com/opcodes/group_volume/>）。越界是明确的
/// [`SfzError::FloatOutOfRange`]，⛔ 不静默钳位。
pub const SCOPED_VOLUME_MIN_DB: f32 = -144.0;
/// 见 [`SCOPED_VOLUME_MIN_DB`]。
pub const SCOPED_VOLUME_MAX_DB: f32 = 6.0;

/// 读取一个**作用域专属**的静态音量 opcode，返回 dB（缺省 `0.0`）。
fn read_scoped_volume(
    scopes: &Scopes<'_, '_>,
    map: &OpcodeMap<'_>,
    opcode: &'static str,
    line: usize,
) -> Result<f32, SfzError> {
    let value = some_or_return!(scopes.get_in_scope(map, opcode), Ok(0.0));
    let db = value.as_f32()?;
    if !(SCOPED_VOLUME_MIN_DB..=SCOPED_VOLUME_MAX_DB).contains(&db) {
        return Err(SfzError::FloatOutOfRange {
            line,
            opcode: opcode.to_string(),
            value: db,
            min: SCOPED_VOLUME_MIN_DB,
            max: SCOPED_VOLUME_MAX_DB,
        });
    }
    Ok(db)
}

/// dB → 线性振幅，口径与 [`Region::linear_gain`] 完全一致（`2 ^ (dB × log2(10) / 20)`）。
fn db_to_linear(db: f32) -> f32 {
    (f64::from(db) * std::f64::consts::LOG2_10 / 20.0).exp2() as f32
}

/// 把 `<control>` 的移位（`note_offset` + `octave_offset` × 12，单位半音）加到一个
/// **写在文件里**的键值（`key` / `lokey` / `hikey`）。
///
/// 负值是「无键」哨兵（`key=-1` / `lokey=-1`，见任务单 `#206`），不是音高，
/// ⛔ 不参与移位。其余值不钳位：移出 0..=127 的键区间对任何输入音符都永不匹配，
/// 这正是「整份乐器被声明移出键盘」的语义。
fn shifted_key_value(value: i32, shift: i32) -> i32 {
    if value < 0 {
        value
    } else {
        value.saturating_add(shift)
    }
}

/// 把移位加到一个**写在文件里**的音高中心（`pitch_keycenter` / `fil_keycenter`）。
///
/// 与 [`shifted_key_value`] 的区别：音高中心没有哨兵语义，负值也是音高，一并移位；
/// 同样不钳位（中心只参与音高比算术）。
fn shifted_pitch_center(value: i32, shift: i32) -> i32 {
    value.saturating_add(shift)
}

/// 把移位加到一个**写在文件里**的 keyswitch 键（`u8` 家族）。
///
/// 钳到 0..=255：大于 127 的结果对 0..=127 的输入音符永不相等、永不落入区间，
/// 与 i32 版「不钳位 ⇒ 不可达」的语义一致；负方向钳到 0 是 `u8` 的表示下限
/// （把 keyswitch 声明移位 −247 半音这类极端输入没有更精确的表达）。
fn shifted_keyswitch(value: u8, shift: i32) -> u8 {
    (i32::from(value) + shift).clamp(0, 255) as u8
}

/// 把四个作用域归约成一个可播放的 [`Region`]。
///
/// 返回 `Ok(None)` 表示该 `<region>` 没有 `sample`（例如纯 keyswitch 映射）：
/// 调用方应丢弃它并记一条 [`Warning::RegionWithoutSample`]。
///
/// **优先级**（与 ARIA 一致，见 <https://sfzformat.com/opcodes/key/>）：
/// 显式 `pitch_keycenter` 永远胜过 `key`；显式 `lokey` / `hikey` 胜过 `key` 推导值。
/// 作用域优先级是 `region → group → master → global`
/// （`<master>` 是 ARIA 在 `group` 与 `global` 之间加的一层，见
/// <https://sfzformat.com/headers/>）。
///
/// **`shift.applied`**：总移位（半音）＝ `<control>` 的 `note_offset` /
/// `octave_offset` 合成的文件自带移位 (a)（由解析器在归约时点按当时的
/// `<control>` 段求值，口径见 `parser.rs`）＋ 解析入参的外部移位（§14.4）。
/// 规范依据：两页都把移位定为作用于整份文件的音高坐标
/// （<https://sfzformat.com/opcodes/note_offset/>、
/// <https://sfzformat.com/opcodes/octave_offset/> —— 后者的例子
/// `octave_offset=-1` 让写出的 `C4` 落在 MIDI 48 而不是 60，即定义侧移位）。
/// 本实现据此把移位加在**归约侧**：文件里实际写出的每个音高值（音名与数字一视同仁
/// —— 同一个音高在文件里混写 `key=48` 与 `key=c3` 时移位后必须仍相等）统一加移位，
/// 内部关系（键区间与 `pitch_keycenter` 的相对距离）逐位不变，效果与「移位输入音符」
/// 在匹配与音高比上等价。**未写出的缺省值不移位**（缺省 `pitch_keycenter=60`、
/// `sw_lokey=0`、`sw_hikey=127` 是本实现的缺省、不是文件的声明）；
/// `shift.applied == 0` 时全部字段与未实现这两个 opcode 之前逐位相同。
///
/// 归约一条 region 时的移位双元（半音，§14.4 的合成公式）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct RegionShift {
    /// **施加**用的总移位 ＝ 文件自带 (a) ＋ 外部移位（解析入参）。
    pub applied: i32,
    /// 总移位里**文件自带** (a) 的那一份：只为逐 region 记进
    /// [`Region::declared_note_shift`] 供装载回执报告 (a) 层，
    /// ⛔ 不参与任何施加计算。
    pub declared: i32,
}

/// 声像族静态值（`pan` / `position` / `width`）的规范值域下界（%）。
///
/// 出处：三页的表格行 Range 均为 `-100 to 100`
/// （<https://sfzformat.com/opcodes/pan/>、
/// <https://sfzformat.com/opcodes/position/>、
/// <https://sfzformat.com/opcodes/width/>），与 `pan` 调制量的域
/// （[`crate::modulation::MIN_MODULATION_DELTA`]）同数 —— 但这是**静态
/// 本体**的域，⛔ 不与调制量共用常量（两条钳位线分工见
/// [`Warning::ClampedStaticValue`]）。
pub const PAN_FAMILY_MIN: f32 = -100.0;

/// 声像族静态值（`pan` / `position` / `width`）的规范值域上界（%）。
pub const PAN_FAMILY_MAX: f32 = 100.0;

/// 声像族**静态**值的装载期值域执法（Wang 2026-11-18 裁决）：
///
/// * 域内（[`PAN_FAMILY_MIN`]..=[`PAN_FAMILY_MAX`]，含两端）⇒ 原样返回、
///   无告警；
/// * 越界 ⇒ 钳位到近端边界，并经归约告警通道记一条
///   [`Warning::ClampedStaticValue`]（跨 region 去重由解析器在
///   `finalize_region` 按 (opcode, 原值, 钳位值) 做，见 `parser.rs`）；
/// * 调用方保证 `value` 有限（`pan` 走 `as_f32` 的有限检查；
///   `position` / `width` 只对解析成功且有限的数值调用本函数）⇒
///   `clamp` 不会遇到 NaN。
///
/// ⚠ 本函数只做**静态本体**的值域执法：三个参数的调制深度
/// （`*_ccN` / `*_onccN`）走 [`Warning::ClampedModulationDepth`] 的
/// 既有路径，⛔ 不经这里；钳位后的基准再与调制增量在求值期相加，
/// 求值本体 [`crate::modulation::pan_value_with_baked`] 对和值另有
/// 一次同域钳位 ⇒ 双重钳位只会收敛到端点，不产生域外怪值。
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
/// [`Warning::ClampedStaticValue`]，与声像族同一口径）。
///
/// ⚠ **不做负数到 0 的静默改写**：负的发送量在规范里没有定义，钳到 0 会让
/// "写错了"变成"看起来正常"；告警是给作者的唯一线索。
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
/// `0..=100`；域内原样、越界有限值钳到端点并记
/// [`Warning::ClampedStaticValue`]（与声像族 / 效果发送同一告警通道）。
///
/// ⚠ 本函数只执法**静态本体**；`amplitude_*ccN` 的调制深度仍走
/// [`Warning::ClampedModulationDepth`]。负值不再作为反相因子落盘，
/// `>100` 也不再作为放大因子落盘。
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

/// 归约一个 region。返回值第二元是归约期的非致命降级记录（调制深度
/// 钳位 [`Warning::ClampedModulationDepth`] 与声像族 / `amplitude`
/// 静态值钳位 [`Warning::ClampedStaticValue`]）：随结果带出，由调用方
/// （解析器）逐条过自己的告警通道（含上限与截断标记）。
// ⚠ `clippy::too_many_arguments`：四个作用域表 + 消费登记 + 路径 + 移位
// + 行号是互不相关的输入维度（消费登记是未知 opcode 告警的依据，由
// 解析器持有、跨 region 累积），与引擎侧同款裁决一致地就地 allow。
/// `effect1..4` 的 opcode 名（`scopes.get` 要 `&'static str`）。
/// `eq1_freq` / `eq2_freq` / `eq3_freq` 的静态键（`Scopes::get` 要 `&'static str`）。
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
///
/// 名字里的 N 只能运行期拼，故直接扫四个作用域的名字；继承序与
/// [`Scopes::get`] 相同（region 先命中即覆盖）。同一个作用域同时写
/// `_onccN` 与 `ccN` 时取 BTreeMap 序里的**第一条**（规范说二者等价，
/// 本仓不为冲突值发明第二条优先级）。
fn read_eq_cc_delta(
    scopes: &Scopes<'_, '_>,
    band: usize,
    param: &str,
    min: f32,
    max: f32,
) -> Result<Option<EqCcDelta>, SfzError> {
    let prefix = format!("eq{}_{}", band + 1, param);
    for map in [scopes.region, scopes.group, scopes.master, scopes.global] {
        for (name, raw) in map {
            let name = name.as_ref();
            let rest = some_or_continue!(name.strip_prefix(&prefix));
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
///
/// 键名先查 `Scopes::get` ⇒ 命中即记 consumed，因此合法取值不再落
/// `UnknownOpcode`；规范外的取值照旧 [`SfzError::InvalidOption`] 响亮报错。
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
///
/// 静态键走 [`Scopes::get`]；`_onccN` / `ccN` 走 [`read_eq_cc_delta`]；
/// 缺省见 [`EQ_BAND_DEFAULTS`]。`eqN_type` / `eqN_mode` 的规范取值在这里
/// 认领并映射到既有三段 EQ 拓扑（`peak` / `lshelf` / `hshelf`）；规范外的
/// 字符串按 [`SfzError::InvalidOption`] 报错，⛔ 不静默近似。
fn read_eq_bands(scopes: &Scopes<'_, '_>) -> Result<[EqBand; 3], SfzError> {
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
    consumed: &RefCell<BTreeSet<String>>,
    default_path: Option<Cow<'a, str>>,
    shift: RegionShift,
    line: usize,
) -> Result<(Option<Region<'a>>, Vec<Warning>), SfzError> {
    let note_shift = shift.applied;
    let scopes = Scopes {
        region: region_map,
        group: group_map,
        master: master_map,
        global: global_map,
        line,
        consumed,
    };
    let mut warnings: Vec<Warning> = Vec::new();

    let sample_value = some_or_return!(scopes.get("sample"), Ok((None, warnings)));
    if sample_value.as_str().is_empty() {
        return Ok((None, warnings));
    }
    let sample = sample_value.value;

    // ---- 触发事件（`trigger`，见 <https://sfzformat.com/opcodes/trigger/>） ----
    let trigger = match scopes.get("trigger") {
        Some(value) => value.as_option(Trigger::OPTIONS, Trigger::ALLOWED)?,
        None => Trigger::Attack,
    };

    // ---- off 语义（`off_mode`，见 <https://sfzformat.com/opcodes/off_mode/>） ----
    // 三个取值与缺省 `fast` 的出处是登记语料普查（`docs/ledger/sfz-core-notes.md` 第 11 节）。
    // `off_time` 一并读取：格式页把它定义为「`off_mode=time` 时被窃取静音的 region 的
    // 淡化时长」，与 [ARCH-RT-004] 的 3 ms 窃取淡出是**两个**量（后者是本 crate 的工程常量），
    // 因此这里只带出原样取值，不改写任何既定行为。
    let off_mode = match scopes.get("off_mode") {
        Some(value) => value.as_option(OffMode::OPTIONS, OffMode::ALLOWED)?,
        None => OffMode::Fast,
    };
    let off_time = match scopes.get("off_time") {
        // 规范表格 Range 为空、Default = 0.006（<https://sfzformat.com/opcodes/off_time/>）：
        // 只要求有限且非负；缺省记 `None`（未给出），由 `effective_off_time` 回退。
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
    // ⭐ **stage 19**：`off_curve`（淡出**曲线族**）与 `off_shape`（曲线系数）。
    // 规范（<https://sfzformat.com/opcodes/off_curve/>）：整数，Options = -2/-1/0/1/2/10，
    // Default = 10；`off_shape` 是 float，Default = -10.3616
    // （<https://sfzformat.com/opcodes/off_shape/>）。两者都只在 `off_mode=time`
    // 的淡出上有意义。缺省记 `None`（"没说"）⇒ 由 `effective_off_*` 回退。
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
    // ---- ⭐ 区域起播延迟（`delay` / `delay_ccN`，SFZ v1） ----
    // `delay` 是**整条 region** 的起播秒数（不是 `ampeg_delay`）；规范范围 0..=100。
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

    // ⭐ 释放采样随按住时长衰减（`rt_decay`）：表格 Range 0 to 200、缺省 0；
    // 越界是明确 `FloatOutOfRange`（⛔ 不静默钳位）。只对 release 家族生效。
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

    // ---- 力度 → 振幅（`amp_veltrack` / `amp_velcurve_N`，见 crate::velocity） ----
    // 规范：Default = 100，Range = -100 to 100（<https://sfzformat.com/opcodes/amp_veltrack/>）。
    let amp_veltrack = match scopes.get("amp_veltrack") {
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
            tracked
        }
        None => AMP_VELTRACK_DEFAULT,
    };
    let velocity_curve = read_velocity_curve(&scopes, line)?;

    // ---- 键位 → 振幅（`amp_keytrack` / `amp_keycenter`） ----
    // 规范：`amp_keytrack` Default = 0、Range = -96 to 12（dB/键）；
    // `amp_keycenter` Default = 60、Range = 0 to 127
    // （<https://sfzformat.com/opcodes/amp_keytrack/>、
    // <https://sfzformat.com/opcodes/amp_keycenter/>）。
    // 与 `amp_veltrack` 同一条口径：**缺失** ⇒ 缺省值；**出现但越界** ⇒ 明确
    // `Err`（⛔ 不钳位）。作用域链与其它 opcode 相同（`scopes` 已按
    // region → group → master → global 归约）。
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

    // ---- 键映射 ----
    // `<control>` 移位（`note_shift`）在此一并生效：`lokey`/`hikey`/`pitch_keycenter`
    // 的推导值继承移位后的 `key`；各自显式写出的值各自移位（哨兵 `-1` 不移，
    // 见 [`shifted_key_value`]）。缺省的 0 / 127 / 60 不移位。
    // ⚠ `trigger_by_note` 必须按**移位前**的原值判：真实音高移位后可以恰好落在
    // -1（例如 `key=0` + `note_offset=-1`），那不是哨兵，是「移出键盘下限」。
    let key_value = scopes.get("key");
    let key = match &key_value {
        Some(value) => Some(value.as_note(-1, 127)?),
        None => None,
    };
    let trigger_by_note = key != Some(-1);
    let derived = key
        .filter(|value| *value >= 0)
        .map(|value| shifted_key_value(value, note_shift));
    // ⭐ 任务单 `#206`：`lokey` / `hikey` 与 `key` 一样接受 **`-1`**（"无键"哨兵：
    // `salamander-grand` 的 `Data/pedal.txt` 用 `lokey=-1 hikey=-1` 声明只在 CC
    // 事件上发声的踏板噪声 region）。`Region::lokey/hikey` 是 i32，`matches_key`
    // 拿 0..=127 的音符比较 ⇒ `-1..=-1` 永远不匹配，行为与 `key=-1` 一致。
    // 同时接受音名（与 `key` 同一条 `as_note` 路径）。
    let lokey = match scopes.get("lokey") {
        Some(value) => shifted_key_value(value.as_note(-1, 127)?, note_shift),
        None => derived.unwrap_or(0),
    };
    let hikey = match scopes.get("hikey") {
        Some(value) => shifted_key_value(value.as_note(-1, 127)?, note_shift),
        None => derived.unwrap_or(127),
    };
    let keycenter_value = scopes.get("pitch_keycenter");
    let pitch_keycenter = match &keycenter_value {
        Some(value) => shifted_pitch_center(value.as_note(-127, 127)?, note_shift),
        None => derived.unwrap_or(60),
    };
    // 拼写出处与取值**同源**：显式 `pitch_keycenter` 的写法优先，否则 `key` 的
    // 写法，两者都没写 ⇒ 缺省（§14.4 的证据资格只认这个出处，⛔ 不从数字反推）。
    let pitch_keycenter_spelling = match (&keycenter_value, &key_value) {
        (Some(value), _) => KeycenterSpelling::of(value),
        (None, Some(value)) => KeycenterSpelling::of(value),
        (None, None) => KeycenterSpelling::Default,
    };

    // ---- 力度 / 通道 ----
    let lovel = read_u8(&scopes, "lovel", 0, 127, 0)?;
    let hivel = read_u8(&scopes, "hivel", 0, 127, 127)?;
    let lochan = read_u8(&scopes, "lochan", 1, 16, 1)?;
    let hichan = read_u8(&scopes, "hichan", 1, 16, 16)?;

    // ---- 循环 ----
    let loop_start = read_u32(&scopes, "loop_start", Some("loopstart"), 0)?;
    let loop_end = read_u32(&scopes, "loop_end", Some("loopend"), 0)?;
    let loop_mode = match scopes.get("loop_mode").or_else(|| scopes.get("loopmode")) {
        Some(value) => value.as_option(LoopMode::OPTIONS, LoopMode::ALLOWED)?,
        None => LoopMode::NoLoop,
    };
    // ⭐ 循环次数与接缝交叉淡化（T-FIX-282）：与上面三字段同一口径（缺失 ⇒ 缺省；
    // 出现但非法 ⇒ 明确 `Err`）。`loop_count` 的域是 `read_u32` 的 `0..=u32::MAX`；
    // `loop_crossfade` 走 [`read_seconds`]（⛔ 不走 `read_ampeg_time`：那份有
    // `AMPEG_TIME_MAX_SECONDS` 的 100 秒上限，是 ampeg 族的域 —— 规范没给
    // `loop_crossfade` 上界，渲染期按窗口长钳，解析期⛔ 不发明上界）。
    let loop_count = read_u32(&scopes, "loop_count", Some("loopcount"), 0)?;
    // ⭐ 整段重复（T-FIX-645）：`count` 是**独立字段**（⛔ 不是 `loop_count` 的别名），
    // 缺失 ⇒ `None`（与 `loop_count` 的缺省 `0` 不同 —— `0` 在这里是**规范缺省值**，
    // 见 [`Region::count`] 的 `count=0` 裁决：ARIA 口径下 `0` ＝ 未给出）。
    // 出现但非法 ⇒ 明确 `Err`（`read_u32` 的域 `0..=u32::MAX`）。
    // ⚠ 不能用 `read_u32(..., 0)`：它分不出"没写"与"写了 0" —— `None`／`Some` 的区分
    // 是 [`Region::effective_count`] 的输入。
    let count = match scopes.get("count") {
        Some(value) => Some(value.as_int(0, i64::from(u32::MAX))? as u32),
        None => None,
    };
    let loop_crossfade = read_seconds(&scopes, "loop_crossfade", Some("loopcrossfade"), 0.0)?;

    // ---- ⭐ 幅度包络（`ampeg_*`；任务单 `#92`）----
    // 五个 opcode 各自独立：**缺失** ⇒ 缺省值（"缺失 ≠ 非法"）；**出现但认不出 / 越界**
    // ⇒ 明确 `Err`（第 259 条）。⛔ 没有任何"降级"档：⛔ 不"认不出就当 0"、⛔ 不钳位。
    // ⚠ 四个时间字段与 `ampeg_sustain` 的**唯一**解读处就在这里（消费方只看到秒 / 百分比）。
    let ampeg_attack = read_ampeg_time(&scopes, "ampeg_attack", AMPEG_TIME_DEFAULT_SECONDS)?;
    let ampeg_hold = read_ampeg_time(&scopes, "ampeg_hold", AMPEG_TIME_DEFAULT_SECONDS)?;
    let ampeg_decay = read_ampeg_time(&scopes, "ampeg_decay", AMPEG_TIME_DEFAULT_SECONDS)?;
    let ampeg_sustain =
        read_ampeg_sustain(&scopes, "ampeg_sustain", AMPEG_SUSTAIN_DEFAULT_PERCENT)?;
    let ampeg_release = read_ampeg_time(&scopes, "ampeg_release", AMPEG_RELEASE_DEFAULT_SECONDS)?;
    // ⭐ 延迟／起始（`ampeg_delay` / `ampeg_start`；SFZ 包络族片，审计 C24）：
    // 与五参同一口径（缺失 ⇒ 规范缺省；越界 ⇒ 明确 Err）。delay 是时长
    // （走时间读，负值 `InvalidDuration`）；start 是电平（走百分比读，
    // 负值 `FloatOutOfRange`，与 sustain 同款）。
    let ampeg_delay = read_ampeg_time(&scopes, "ampeg_delay", AMPEG_TIME_DEFAULT_SECONDS)?;
    let ampeg_start = read_ampeg_sustain(&scopes, "ampeg_start", AMPEG_START_DEFAULT_PERCENT)?;
    // ⭐ 动态包络开关（`ampeg_dynamic`，ARIA；Default 0）。
    let ampeg_dynamic = match scopes.get("ampeg_dynamic") {
        Some(value) => value.as_int(0, 1)? == 1,
        None => false,
    };
    // ⭐ ARIA 变量调制（`varNN_*`；T-FIX-2012515）：与 CC 调制表**分开**归约
    // （变量可以多来源乘/加，不能压成一条 `delta × curve`）。
    let var_mods = read_variable_mods(&scopes, line, &mut warnings)?;
    // ⭐ CC 调制（`ampeg_*ccN` / `_onccN` / `_curveccN` ＋ `#115` 的 `amplitude_*`）：
    // 与基准值**分开**归约（调制量不是取值；缺失 ⇒ 空表 ⇒ 无调制）。
    let cc_mods = read_cc_mods(&scopes, line, &mut warnings)?;
    // ⭐ 力度调制（`ampeg_vel2*`；任务单 `#106`）：**第二支独立输入**，与上面那支
    // 分开归约（一个来自 CC 状态、一个来自**音符力度**；缺失 ⇒ `None` ⇒ 无调制）。
    let ampeg_vel2 = read_ampeg_vel2_mods(&scopes, line, &mut warnings)?;

    // ---- 播放区间 / 方向（显式区间与方向，见 <https://sfzformat.com/opcodes/offset/>、
    //      <https://sfzformat.com/opcodes/end/>、<https://sfzformat.com/opcodes/direction/>） ----
    let offset = read_u32(&scopes, "offset", None, 0)?;
    // ⭐ 随机起始偏移（`offset_random`，采样点；本片）：与 `offset` 同层读取，
    // 位移在**触发期**由 `offset_random_shift` 求值（⛔ 不在解析期抽随机数）。
    let offset_random = read_u32(&scopes, "offset_random", None, 0)?;
    let end = match scopes.get("end") {
        // 规范取值域是 `0 to 4294967296` 再加上文档化的 `-1`（不发声）哨兵。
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

    // ---- 音高 / 电平 ----
    // `pitch` 是 ARIA 对 `tune` 的别名（<https://sfzformat.com/opcodes/pitch/>）。
    // 主名 `tune` 保持 SFZ v1 的 -100..=100；别名按 ARIA 的 -2400..=2400
    // （语料 `karoryfer-bear-sax` 的 `pitch=-1200` 是直接动因）。
    let tune = read_i32_alias(
        &scopes,
        "tune",
        I32Range::new(-100, 100),
        "pitch",
        I32Range::new(-2400, 2400),
        0,
    )?;
    let transpose = read_i32(&scopes, "transpose", -127, 127, 0)?;
    // `pitch_keytrack`：Default = 100、Range = -1200 to 1200（音分/键，Type
    // = integer；<https://sfzformat.com/opcodes/pitch_keytrack/>）。走与
    // `tune` / `transpose` 同一条 `read_i32` 路径：缺失 ⇒ 缺省、越界 ⇒
    // 明确 `Err`（⛔ 不钳位）。
    let pitch_keytrack = read_i32(
        &scopes,
        "pitch_keytrack",
        -1200,
        1200,
        PITCH_KEYTRACK_DEFAULT,
    )?;
    // ---- 滤波静态族（`fil_type` / `cutoff` / `resonance` / `fil_gain` /
    //      `fil_keytrack` / `fil_keycenter` / `fil_veltrack`） ----
    // 规范：`fil_type` Default = lpf_2p；`cutoff` Default = **filter disabled**
    // （无数值缺省 ⇒ `Option`，缺失 = `None`）；`resonance` Default = 0、
    // Range = 0 to 40 dB；`fil_keytrack` Default = 0、Range = 0 to 1200 音分；
    // `fil_keycenter` Default = 60、Range = 0 to 127；`fil_veltrack`
    // Default = 0、Range = -9600 to 9600 音分（各页出处见对应常量文档）。
    // 与 `amp_keytrack` 同一条口径：缺失 ⇒ 缺省；出现但越界 ⇒ 明确 `Err`
    // （⛔ 不钳位）。`cutoff` 上界 SampleRate/2 在解析期未知 ⇒ 只验 ≥ 0
    // （见 [`Region::cutoff`] 文档）。`fil_keycenter` 接受音名（格式页示例
    // `fil_keycenter=E3`）⇒ 走 `as_note`，与 `sw_default` 同路。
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
    // ⭐ `fil_gain`（ARIA，dB，Default = 0、Range 空白）：只验有限浮点
    // （`as_f32` 已挡 NaN/Inf）；消费方是 `lsh` / `hsh` / `peq`，见
    // [`FilterType`] 文档。⛔ 不发明值域、⛔ 不因缺省而丢掉该字段。
    let fil_gain = match scopes.get("fil_gain") {
        Some(value) => value.as_f32()?,
        None => FIL_GAIN_DEFAULT_DB,
    };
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
    // ---- 第二级滤波（SFZ v2 fil2_* 族，T-FIX-279）----
    // 与第一级**同一条口径**：静态值原样存、越界响亮 `Err`、缺省有据。
    // `cutoff2` 缺失 ⇒ 第二级 bypass（⛔ 不因 `fil2_type` 出现就启用）。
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
    let fil2_gain = match scopes.get("fil2_gain") {
        Some(value) => value.as_f32()?,
        None => 0.0,
    };
    // ---- ⭐ 调制包络（`fileg_*` / `pitcheg_*`；SFZ 包络族片，审计 C19／C20）----
    // 两族同构（[`read_eg`] 一份实现，⛔ 不写两套）：段参走与 `ampeg_*` 同形的
    // 时间／百分比读（缺失 ⇒ 规范缺省、越界 ⇒ 明确 Err）；`depth` 是**整数**
    // 音分（走 [`read_i32`]，带小数点 ⇒ 响亮报错）；`vel2*` 单独归约
    // （[`read_eg_vel2`]）。`*_onccN` 一族⛔ 不在本片（见 [`crate::eg`] 的范围裁决）。
    // ⭐ ⭐ **追加修订段（T-FIX-281A）—— 被修订的是上面那句「`*_onccN` 一族
    // ⛔ 不在本片」**（⛔ 原文一字未删，口径同台账第 278 条）：`*_ccN` / `*_onccN` /
    // `*_curveccN` 一族**在本片（解析层）** —— 上面 `read_cc_mods` 已归约的区域调制表
    // 按族滤进各族的 [`EgDef::cc_mods`]（[`eg_cc_mods_for_family`]，⛔ 不重读 opcode）；
    // 引擎逐块接线是 281B／281C（本单只做解析层）。
    let fileg = read_eg(&scopes, "fileg", line, &mut warnings, &cc_mods)?;
    let pitcheg = read_eg(&scopes, "pitcheg", line, &mut warnings, &cc_mods)?;
    // ---- ⭐ LFO 三族 + 可分配 LFO（SFZ LFO 片，审计 C21/C22）----
    // v1 三族同构（[`read_v1_lfo`] 一份实现）：静态四参走带域浮点读
    // （缺失 ⇒ 规范缺省、越界 ⇒ 明确 Err，⛔ 不钳位）；cc/aft 伴随单独
    // 归约。depth 域随族：amplfo = dB ±10、fillfo/pitchlfo = 音分 ±1200。
    let amplfo = read_v1_lfo(&scopes, "amplfo", -10.0, 10.0, line, &mut warnings)?;
    let fillfo = read_v1_lfo(&scopes, "fillfo", -1200.0, 1200.0, line, &mut warnings)?;
    let pitchlfo = read_v1_lfo(&scopes, "pitchlfo", -1200.0, 1200.0, line, &mut warnings)?;
    let lfos = read_generic_lfos(&scopes, line)?;
    // 弯音范围：两个端点各自独立，规范缺省 200 / -200，Range 都是 ±9600 音分
    // （<https://sfzformat.com/opcodes/bend_up/>、<https://sfzformat.com/opcodes/bend_down/>）。
    let bend_up = read_i32(
        &scopes,
        "bend_up",
        -i64::from(BEND_RANGE_MAX_CENTS),
        i64::from(BEND_RANGE_MAX_CENTS),
        BEND_UP_DEFAULT_CENTS,
    )?;
    let bend_down = read_i32(
        &scopes,
        "bend_down",
        -i64::from(BEND_RANGE_MAX_CENTS),
        i64::from(BEND_RANGE_MAX_CENTS),
        BEND_DOWN_DEFAULT_CENTS,
    )?;
    let volume = match scopes.get("volume").or_else(|| scopes.get("gain")) {
        Some(value) => value.as_f32()?,
        None => 0.0,
    };
    // ⭐ 三个**作用域专属**的静态音量（ARIA 扩展；T-FIX-283）：
    // `global_volume` / `master_volume` / `group_volume` 各自只从自己的 header 读，
    // ⛔ 不沿 `region → group → master → global` 继承（否则三个名字会互相覆盖，
    // 且会把 `global_volume` 误当成 `volume` 的别名）。三个 dB 值各自转线性后相乘，
    // 缺省 0 dB ⇒ 三个乘子都是 1.0 ⇒ `scope_gain == 1.0`，既有输出逐位不变。
    let global_volume_db = read_scoped_volume(&scopes, scopes.global, "global_volume", line)?;
    let master_volume_db = read_scoped_volume(&scopes, scopes.master, "master_volume", line)?;
    let group_volume_db = read_scoped_volume(&scopes, scopes.group, "group_volume", line)?;
    let scope_gain = db_to_linear(global_volume_db)
        * db_to_linear(master_volume_db)
        * db_to_linear(group_volume_db);
    // ⭐ 随机音量（`amp_random`，dB；本片）：表格行 Default = 0、Range = `0 to 24`；
    // 越界是明确 `FloatOutOfRange`（⛔ 不静默钳位）。求值见 `Region::amp_random_gain`。
    let amp_random = match scopes.get("amp_random") {
        Some(value) => {
            let db = value.as_f32()?;
            // ⚠ 下界是 **−24**（不是表格的 0）：语料里有 `amp_random=-6` 的真实文件，
            // 拒收会让整份乐器不可加载；负值走**同一条公式**（见 `AMP_RANDOM_MIN_DB`）。
            if !(AMP_RANDOM_MIN_DB..=AMP_RANDOM_MAX_DB).contains(&db) {
                return Err(SfzError::FloatOutOfRange {
                    line,
                    opcode: "amp_random".to_string(),
                    value: db,
                    min: AMP_RANDOM_MIN_DB,
                    max: AMP_RANDOM_MAX_DB,
                });
            }
            db
        }
        None => 0.0,
    };
    // ⭐ 振幅（`amplitude`，线性 %；任务单 `#115`）—— 与 `volume`（dB）**分开**读。
    // 缺省 ＝ 规范表行的 `100`；显式值按规范域 `0..=100` 在装载期钳位并告警
    // （ISS-MX3395J4-C1D8B0；负值不再反相、>100 不再放大）。
    let amplitude = match scopes.get("amplitude") {
        Some(value) => clamp_static_amplitude(value.as_f32()?, line, &mut warnings),
        None => AMPLITUDE_DEFAULT_PERCENT,
    };
    // ⭐ 声相（`pan`，%；规范范围 −100..=100，缺省 0）。
    // ⭐ **行为变更（Wang 2026-11-18 裁决）**：旧口径是原样透传、求值期
    // 才钳位；新口径与调制深度钳位同规矩 —— **装载期钳位 ＋
    // [`Warning::ClampedStaticValue`] 告警、不拒载**（求值期本来就钳位
    // ⇒ 听感零变化）。畸形 / 非有限维持 `as_f32` 的现行明确 `Err`，
    // ⛔ 不经钳位放宽。
    let pan = match scopes.get("pan") {
        Some(value) => clamp_static_pan_family("pan", value.as_f32()?, line, &mut warnings),
        None => 0.0,
    };
    // ⭐ 声像族其余两员（`position` / `width`，%；规范范围同为
    // −100..=100）—— **建模补全（Wang 2026-11-18 令）**：上一线只有本
    // 读取点的值域检查（无存储、无求值）；现在与 `pan` **完全同款**落值：
    // 经 [`clamp_static_pan_family`] 钳位 ＋ 告警后存进 [`Region`]，
    // 作用域继承同走 `scopes.get` 的四级链。
    // ⚠ **行为变更（如实登记）**：不可解析 / 非有限的写法此前在此被
    // 忽略，现在与 `pan` 一样走 `as_f32` 的明确 `Err` —— 「默认不能
    // 静默」（Wang 2026-11-18 开发规则）的机械后果，⛔ 不再静默吞畸形值。
    let position = match scopes.get("position") {
        Some(value) => clamp_static_pan_family("position", value.as_f32()?, line, &mut warnings),
        None => 0.0,
    };
    // ⚠ `width` 的缺省是 **100**（立体声原样），⛔ 不是 0 —— sfizz
    // ---- 效果发送（`effect1..4`，ADR-0077 D2） ----
    // 规范把 `effect1..4` 放在 region / group / master 作用域（"Amount of the
    // effect on effect bus 1..4, 0 to 100"）⇒ 走同一套作用域链。⛔ 只取数值，
    // ⛔ 不在这里判断总线是否存在（那是引擎摊平期与告警的活）。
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

    // `Defaults.cpp` 与规范页表格行同数；缺省若写 0 会把所有立体声
    // 样本压成单声道。
    let width = match scopes.get("width") {
        Some(value) => clamp_static_pan_family("width", value.as_f32()?, line, &mut warnings),
        None => 100.0,
    };

    // ---- 轮替 / 分组 ----
    let seq_position = read_u32(&scopes, "seq_position", None, 1)?;
    let seq_length = read_u32(&scopes, "seq_length", None, 1)?;
    // ⭐ 随机轮替（`lorand` / `hirand`）：与 `seq_*` 同层（触发期选择），
    // 作用域链同走 `region → group → master → global`（格式页把两者都列在
    // Region Logic，group 级写 rand 区间是 round-robin 库的常见形状）。
    let lorand = read_rand_bound(&scopes, "lorand", LORAND_DEFAULT)?;
    let hirand = read_rand_bound(&scopes, "hirand", HIRAND_DEFAULT)?;
    let group = read_u32(&scopes, "group", Some("polyphony_group"), 0)?;
    let off_by = read_u32(&scopes, "off_by", Some("offby"), 0)?;

    // ---- 同音复音限制（`note_polyphony` / `note_selfmask`，SFZ v2 Voice Lifecycle） ----
    let note_polyphony = read_note_polyphony(&scopes)?;

    // ---- group 级跨音高复音上限（`polyphony`，SFZ v2；T-FIX-2003149） ----
    // ⛔ 与 `note_polyphony` 分工不同（后者只数同一音高），两者可同时生效。
    let polyphony = read_polyphony(&scopes)?;

    // ---- keyswitch ----
    // 写出的 keyswitch 键与键映射同样吃 `<control>` 移位（见 [`shifted_keyswitch`]）；
    // 缺省的 `sw_lokey=0` / `sw_hikey=127` 不移位（同 `build_region` 的缺省口径）。
    let sw_last = match scopes.get("sw_last") {
        Some(value) => Some(shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift)),
        None => None,
    };
    // `sw_default`：`sw_last` 的开机缺省值。取值域 0 to 127（出处
    // <https://sfzformat.com/opcodes/sw_default/> 的表格行），与 `sw_last` 同一条
    // `as_note` 路径 —— 因此音名（登记语料里的 `sw_default=$NATURAL` → `C0`）也被接受。
    let sw_default = match scopes.get("sw_default") {
        Some(value) => Some(shifted_keyswitch(value.as_note(0, 127)? as u8, note_shift)),
        None => None,
    };
    // ⭐ 任务单 `#206`：keyswitch 音域的**两个端点**与 `sw_last` / `sw_default` 同族，
    // 音名（`C0`）也是合法写法（`salamander-grand` 的 `sw_lokey=$NATURAL` → `C0`，
    // 该文件此前因为 include 被忽略而从未走到这里）。走同一条 `as_note` 路径：
    // 整数与音名都接受，越界仍是 `IntegerOutOfRange`（⛔ 不钳位）。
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

    // ---- CC 门控（global → master → group → region 覆盖） ----
    let cc_gates = collect_cc_intervals(
        [global_map, master_map, group_map, region_map],
        line,
        parse_cc_gate_name,
        false,
        consumed,
    )?;

    // ---- ⭐ CC 触发门（`on_loccN` / `on_hiccN`，别名 `start_*`；
    // global → master → group → region 覆盖，与 CC 门控同一条链） ----
    let cc_triggers = collect_cc_intervals(
        [global_map, master_map, group_map, region_map],
        line,
        parse_on_cc_trigger_name,
        true,
        consumed,
    )?;

    // ---- portamento 的 pitch 包络（egN_*，见 crate::pitch_eg） ----
    let pitch_eg = crate::pitch_eg::read_pitch_eg(&scopes, &mut warnings)?;

    // ---- ARIA 三段 EQ（`eq1_*` / `eq2_*` / `eq3_*`，本片） ----
    let eq = read_eq_bands(&scopes)?;

    // ---- 交叉淡化（xfin_* / xfout_*，见 crate::crossfade） ----
    let crossfades = read_crossfades(&scopes, line)?;

    // ---- 标签（`*_label` 头族，见 crate::label） ----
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
            cc_gates,
            cc_triggers,
            crossfades,
            labels,
            source_line: line,
        }),
        warnings,
    ))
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
/// 返回 `(是否下界, CC 号)`。
///
/// 只在 `locc` / `hicc` 之后是**全 ASCII 数字**且 CC 号 ≤ 127 时命中；
/// 其它形态（`on_locc`、`on_loccfoo`、`on_locc128`）返回 `None`，按未知
/// opcode 忽略 —— 与 [`parse_cc_gate_name`] 同一条口径。⚠ 前缀剥离
/// 顺序：先剥 `on_` / `start_`，余下再走 `locc` / `hicc`，因此
/// `on_locc1` ⛔ 不会被 [`parse_cc_gate_name`] 误认（它不以 `locc` 开头），
/// `xfin_locc1` 也不会被本函数误认（它不以 `on_` / `start_` 开头）。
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
/// `on_loccN`/`on_hiccN`）归约成按 CC 号升序的 [`CcGate`] 列表。
///
/// 覆盖序 ＝ `global → master → group → region`（后写者胜，与 CC 门控
/// 既有路径逐字相同）；只给一端时另一端取缺省（下界 0 / 上界 127）。
///
/// `allow_unassigned` 为真时（`on_*` 族），显式 `-1` 是规范的
/// unassigned 哨兵：该端点按未给出处理，两端都未给出时该 CC 不产生
/// 门。为假时（`loccN` 族）`-1` 与其它越界值一样是明确 `Err`。
/// 非整数与越界都是明确 `Err`（⛔ 不静默钳位、不丢弃），与既有
/// CC 门控路径同一条口径。
fn collect_cc_intervals(
    maps: [&OpcodeMap<'_>; 4],
    line: usize,
    parse_name: fn(&str) -> Option<(bool, u8)>,
    allow_unassigned: bool,
    consumed: &RefCell<BTreeSet<String>>,
) -> Result<Vec<CcGate>, SfzError> {
    let mut gates: BTreeMap<u8, (Option<u8>, Option<u8>)> = BTreeMap::new();
    for map in maps {
        for (name, value) in map {
            let Some((is_low, cc)) = parse_name(name.as_ref()) else {
                continue;
            };
            note_consumed_name(consumed, name.as_ref());
            let parsed = parse_int(value.as_ref()).ok_or_else(|| SfzError::InvalidInteger {
                line,
                opcode: name.to_string(),
                value: value.to_string(),
            })?;
            if allow_unassigned && parsed == -1 {
                // unassigned 哨兵：端点按未给出处理（不建条目）。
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
            let entry = gates.entry(cc).or_insert((None, None));
            if is_low {
                entry.0 = Some(parsed);
            } else {
                entry.1 = Some(parsed);
            }
        }
    }
    Ok(gates
        .into_iter()
        .map(|(cc, (lo, hi))| CcGate {
            cc,
            lo: lo.unwrap_or(0),
            hi: hi.unwrap_or(127),
        })
        .collect())
}

/// 识别 `amp_velcurve_N`，返回**下标文本** `N`。
///
/// 只在 `amp_velcurve_` 之后是**全 ASCII 数字**时命中；其它形态（如
/// `amp_velcurve_foo`、`amp_velcurve_`）返回 `None`，按未知 opcode 忽略 ——
/// 这条口径与 [`parse_cc_gate_name`] 一致。
///
/// 返回文本而不是 `u8`，是为了把「数字但越界 / 溢出」的输入交给调用方报
/// [`SfzError::VelocityCurveIndexOutOfRange`] 并带上原始文本（`parse::<u8>()` 溢出时
/// 拿不到值，且 `IntegerOutOfRange` 的字段是 `i64`，装不下畸形的超长数字串）。
fn parse_velocity_curve_name(name: &str) -> Option<&str> {
    let digits = name.strip_prefix("amp_velcurve_")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(digits)
}

/// 把四个作用域里的 `amp_velcurve_N` 归约成一条 [`VelocityCurve`]。
///
/// 优先级：`region → group → master → global`（与其它 opcode 同一条链，见
/// [`Scopes::get`]），实现方式是按 `global → master → group → region` 的顺序喂点，
/// 同一 `N` 上后者胜。
///
/// `Ok(None)` 表示四个作用域都没有给出任何 `amp_velcurve_N`：此时力度响应由
/// `amp_veltrack` 决定（见 [`Region::velocity_gain`]）。刻意区分 `None` 与
/// 「给了点但都是缺省端点」——后者是文件的显式覆写。
///
/// 取值域：`N` 必须能解析成 `0..=127`（规范正文 "N can be from 0 to 127"）；
/// 取值必须落在规范表格的 `0 to 1`。两者越界都是明确 `Err`（不静默丢弃、不钳位）。
fn read_velocity_curve(
    scopes: &Scopes<'_, '_>,
    line: usize,
) -> Result<Option<VelocityCurve>, SfzError> {
    let mut points: BTreeMap<u8, f32> = BTreeMap::new();
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in map {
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
///
/// 两个端点各自是**独立**的 opcode（例如 `xfin_lovel` 与 `xfin_hivel`），
/// 因此各自记「有没有被四个作用域里的任何一个提到」。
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
/// 返回 `(方向, 是否下界, CC 号)`。
///
/// 只在 `locc` / `hicc` 之后是**全 ASCII 数字**且 CC 号 ≤ 127 时命中；其它形态
/// （`xfin_hicc`、`xfin_hiccfoo`、`xfin_hicc131`）返回 `None`，按未知 opcode 忽略 ——
/// 这条口径与 [`parse_cc_gate_name`] 一致。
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
///
/// 非法整数与越界都是明确 `Err`（不静默钳位、不丢弃），与 [`read_velocity_curve`]
/// 对 `amp_velcurve_N` 取值的口径一致。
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
///
/// 规范出处与工程裁决见 [`crate::label`] 的模块文档。三条口径：
///
/// - **五个单值标签**走 [`Scopes::get`] 的四级链（`region → group → master → global`），
///   所以 `<group>sw_label=X` 会被该组下所有 region 继承 —— 这正是登记语料里的主流形态
///   （`assets/samples/vcsl/` 把 `sw_label` 写在 `<group>` 段，`sw_last` 也写在同一段）。
/// - **`label_ccN`** 与 CC 门控同一条归约方式：按 `global → master → group → region`
///   的顺序喂入，同一 CC 下标后者覆盖前者。
/// - **`label_ccN` 的下标越界**（大于 [`crate::label::MAX_CC_LABEL_INDEX`]）是明确
///   [`SfzError::IntegerOutOfRange`]，不静默丢弃、也不静默截断。
fn read_labels<'a>(scopes: &Scopes<'_, 'a>, line: usize) -> Result<Labels<'a>, SfzError> {
    let mut cc_labels: BTreeMap<u16, Cow<'a, str>> = BTreeMap::new();
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in map {
            let index = some_or_continue!(cc_label_index(name.as_ref(), line)?);
            scopes.note_consumed(name.as_ref());
            cc_labels.insert(index, value.clone());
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
///
/// 优先级是 `region → group → master → global`（与其它 opcode 同一条链，
/// 见 [`Scopes::get`]），实现方式是按 `global → master → group → region` 的顺序喂入，
/// 同一端点上后者胜。
///
/// 返回的 `Vec` 顺序固定：键盘淡入、键盘淡出、力度淡入、力度淡出、按 CC 号升序的
/// CC 淡入、按 CC 号升序的 CC 淡出 —— 保证同一输入得到同一个 `Vec`（ARCH-DET-001）。
///
/// 曲线（`xf_keycurve` / `xf_velcurve` / `xf_cccurve`）在同一个作用域链上归约：
/// **每个维度一条曲线**，作用在该维度的所有段上（与 sfizz 的
/// `crossfadeKeyCurve` / `crossfadeVelCurve` / `crossfadeCCCurve` 三个字段一致）。
fn read_crossfades(scopes: &Scopes<'_, '_>, line: usize) -> Result<Vec<Crossfade>, SfzError> {
    let mut key_in = XfEndpoints::default();
    let mut key_out = XfEndpoints::default();
    let mut vel_in = XfEndpoints::default();
    let mut vel_out = XfEndpoints::default();
    let mut cc_in: BTreeMap<u8, XfEndpoints> = BTreeMap::new();
    let mut cc_out: BTreeMap<u8, XfEndpoints> = BTreeMap::new();
    let mut key_curve = XfCurve::DEFAULT;
    let mut vel_curve = XfCurve::DEFAULT;
    let mut cc_curve = XfCurve::DEFAULT;

    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in map {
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
                let slot = match direction {
                    XfDirection::In => cc_in.entry(cc).or_default(),
                    XfDirection::Out => cc_out.entry(cc).or_default(),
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
/// `note_selfmask`（缺省 `on`），归约成 [`NotePolyphony`]。
///
/// 取值域：`note_polyphony` 的规范 Range 列为空，因此按本 crate 对「无 Range 的整数」
/// 的既有口径取存储类型全域（`0..=u32::MAX`，与 `group` / `off_by` 同）。
/// `note_selfmask` 的 Options 是 `on, off`（规范表格行），大小写不敏感，其它值 → `Err`。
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
///
/// 取值域与 [`read_note_polyphony`] 同口径：规范 Range 列为空 ⇒ 取存储类型全域
/// `0..=u32::MAX`；`0` 读成不限制。规范定义的三个文本值 `legato_high/last/low`
/// ⛔ 不支持：`as_int` 会对它们抛 `InvalidInteger`，响亮报错而非静默忽略
/// （登记语料里 `polyphony` 只有整数 `1/3/4/5/6`）。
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
///
/// 与 [`read_u32`] 同一条口径：⛔ 不能因为主名先命中就把别名报成未知。
/// 主名／别名的取值范围分开传，因为 ARIA 的 `pitch` 别名比 SFZ v1 的
/// `tune` 宽（`pitch=-1200` 是语料里的真实写法）。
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
    scopes.note_consumed(alias);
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
    // 别名拼写本身也是「认得的名字」：主名命中时别名不会被查，但文件里
    // 写了别名就必须算已消费（⛔ 不能因为主名先命中就把别名报成未知）。
    if let Some(alias) = alias {
        scopes.note_consumed(alias);
    }
    match value {
        Some(value) => Ok(value.as_int(0, i64::from(u32::MAX))? as u32),
        None => Ok(fallback),
    }
}

/// 大小写不敏感地剥掉一个**单位后缀**；要求后缀**恰好**在末尾且前面还有内容。
///
/// `strip_unit("250ms", "ms") == Some("250")`、`strip_unit("250MS", "ms") == Some("250")`、
/// `strip_unit("ms", "ms") == None`（前缀为空 ⇒ 这不是"带单位的数"）、
/// `strip_unit("1.5s", "ms") == None`（后缀不匹配 ⇒ 交给调用方报错，⛔ 不猜）。
fn strip_unit<'a>(raw: &'a str, unit: &str) -> Option<&'a str> {
    let at = raw.len().checked_sub(unit.len())?;
    let (number, suffix) = raw.split_at(at);
    (!number.is_empty() && suffix.eq_ignore_ascii_case(unit)).then_some(number)
}

/// 读一个 `ampeg_*` **时间** opcode（单位**秒**）：认 `s` / `ms` 后缀，⛔ 不认任何别的后缀。
///
/// # 政策（第 259 条：响亮 `Err`，⛔ 不静默降级）
///
/// | 输入 | 结果 |
/// | :--- | :--- |
/// | 缺失（opcode 没出现） | `Ok(fallback)` ＝ **缺省值**（"缺失 ≠ 非法"） |
/// | `1.5` / `1.5s` / `1500ms` | `Ok`（秒；后缀大小写不敏感） |
/// | `abc` / `` / `1x` / `50%` | [`SfzError::InvalidFloat`]（⛔ 不"认不出就当秒"） |
/// | `NaN` / `inf` / `1e999` | [`SfzError::NonFiniteFloat`]（与 `off_time` 同口径） |
/// | 负值 | [`SfzError::InvalidDuration`]（与 `off_time` 同口径） |
/// | 换算后 `> 100` 秒 | [`SfzError::FloatOutOfRange`]（与 `amp_veltrack` 同口径） |
///
/// ⚠ `ms` 的换算在**解析期**做（`250ms` ⇒ `0.25`），于是上层只面对"秒"这一种单位。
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
///
/// 与 [`read_ampeg_time`] 同一条单位解析（`ms` / `s` / 裸值按秒；大小写不敏感）
/// 与同一条错误口径（认不出 ⇒ [`SfzError::InvalidFloat`]；非有限 ⇒
/// [`SfzError::NonFiniteFloat`]；负值 ⇒ [`SfzError::InvalidDuration`]），
/// 唯独**没有** `AMPEG_TIME_MAX_SECONDS` 的 100 秒上限 —— 那是 ampeg 族的域，
/// 规范没给 `loop_crossfade` 上界；超长的淡化在渲染期按循环窗口长钳
/// （见引擎 `mix_span_into` 的接缝段），解析期⛔ 不发明上界。
/// 别名拼写（`loopcrossfade`）同样登记为已消费（与 [`read_u32`] 同一条纪律）。
fn read_seconds(
    scopes: &Scopes<'_, '_>,
    name: &'static str,
    alias: Option<&'static str>,
    fallback: f32,
) -> Result<f32, SfzError> {
    let value = scopes
        .get(name)
        .or_else(|| alias.and_then(|alias| scopes.get(alias)));
    if let Some(alias) = alias {
        scopes.note_consumed(alias);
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
///
/// 政策与 [`read_ampeg_time`] 同一形状（缺失 ⇒ 缺省 100；认不出 ⇒ [`SfzError::InvalidFloat`]；
/// 非有限 ⇒ [`SfzError::NonFiniteFloat`]；越界 `0..=100` ⇒ [`SfzError::FloatOutOfRange`]）。
/// ⚠ 负 sustain 在这里走 [`SfzError::FloatOutOfRange`]（下界 0）而**不是** `InvalidDuration`
/// —— 它是**电平**不是时长（`InvalidDuration` 的文档只覆盖时长类 opcode）。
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
/// 同一形状（缺失 ⇒ 缺省；认不出 ⇒ [`SfzError::InvalidFloat`]；非有限 ⇒
/// [`SfzError::NonFiniteFloat`]；越界 `0..=1` ⇒ [`SfzError::FloatOutOfRange`]，
/// ⛔ 不静默钳位 —— 与 `amp_veltrack` / `ampeg_*` 同一条口径）。
///
/// ⚠ 只校验**各自**的取值域，⛔ 不在读取层做 `lorand <= hirand` 的交叉拒绝：
/// 成对端点的既有口径（`lovel` / `hivel`、`lokey` / `hikey`、CC 门
/// `lo` / `hi`）不因写反而 `Err`。反向/相等的随机区间会在归约完成后由
/// 装载器发 `EmptyRange` 告警（点名 region 与行号），区间仍为空
/// （见 [`Region::lorand`]）；⛔ 不静默。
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

// ---------------------------------------------------------------------------
// ⭐ CC 调制（任务单 `#104`；⭐ `#115` 把目标推广成 `ModTarget`）
// ---------------------------------------------------------------------------

/// 归约一条 `<region>` 生效链上的 CC 调制（`ccN` / `_ccN` / `_onccN` / `_curveccN`）。
///
/// 语义、公式（`base + delta × curve(cc)`）、取值域与全部工程裁决**逐字**写在
/// [`crate::modulation`] 的模块文档里；这里只负责"读"：
///
/// * **作用域链**：`global → master → group → region`（弱到强）喂入
///   ⇒ 同一 `(目标, CC)` 后者胜（与 `amp_velcurve_N` 的归约同形）；同一作用域里
///   `OpcodeMap` 是 `BTreeMap` ⇒ 同一 opcode 重复出现时后写的行已经胜出；
/// * **别名**：`ccN`（SFZ1 旧形）与 `_onccN`（SFZ2）都归 [`ModulationForm::Delta`]
///   ⇒ 同一 `(目标, CC)` 上的两个写法落在**同一个键**上（规范说它们是别名）；
///   ⭐ 任务单 `#118` 起 **`pitch_*ccN` 也落同一个键**（它归 [`ModTarget::Tune`]，
///   规范逐字 "In ARIA, `tune_*ccN` can also be used as an alias for `pitch_*ccN`."
///   ⇒ **同一个调制目标的两个拼写**；裁定、理由与代价见 [`crate::modulation`] §7.2）；
/// * **`_curveccN`** 只写曲线下标，与同键的 `delta` **合并**；
/// * **缺失 ⇒ 空 `Vec`**（＝ 无调制，与接线前逐位相同）；**越界/畸形 ⇒ 明确 `Err`**
///   （第 259 条：⛔ 不静默降级、⛔ 不钳位）；**只有 `_curveccN` 没有 `delta`**
///   ⇒ 该项**不产生**调制项（退化输入，⛔ 不是错误）；
/// * **条数上限**：[`AMPEG_MOD_CAP`]，超过 ⇒ [`SfzError::TooManyAmpegModulations`]
///   （摊平表的定长容器；⭐ `#115` 的分母是**两族并集**，见本常数的语料读数）。
///
/// 顺序**确定**：`BTreeMap` 的键序 ＝ [`ModTarget`] 声明序（五个 `ampeg_*` 在前、
/// `amplitude` 在末尾）× CC 号升序（[ARCH-DET-001]）。
/// ⭐ **包络族片注**：ampeg 目标现为**七个**（尾加 `delay`／`start`），同上按七个读。
///
/// ⭐ ⭐ **追加修订段（Wang 2026-11-18 裁决）—— 被修订的是上面那句
/// 「**越界/畸形 ⇒ 明确 `Err`**（第 259 条：⛔ 不静默降级、⛔ 不钳位）」里的
/// **越界**那一支**（⛔ 原文一字未删，口径同台账第 278 条）：`delta` 是调制量
/// ⇒ 越界改为**钳位 ＋ [`Warning::ClampedModulationDepth`]**（处置与理由见
/// [`read_modulation_delta`] 的追加修订段）；**畸形**（认不出 / 非有限）与
/// **曲线下标越界**（[`read_modulation_curve_index`]，那是下标不是量）
/// **逐字未变**、仍是明确 `Err`。钳位告警只为**归约胜出**的那份取值发出：
/// 表里每项连同它的钳位记录一起被后写覆盖，未生效的取值不告警。
/// [`read_cc_mods`] 的归约中间表条目：`(delta 及其钳位记录, curve 下标)`。
type CcModSlot = (Option<(f32, Option<Warning>)>, Option<u8>);

fn read_cc_mods(
    scopes: &Scopes<'_, '_>,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<Vec<CcMod>, SfzError> {
    // 键 = (目标, CC 号)；值 = (delta 及其钳位记录, curve 下标)。两个分量各自独立合并。
    let mut table: BTreeMap<(ModTarget, u8), CcModSlot> = BTreeMap::new();
    // ⭐ T-FIX-2003217：第二级调制没有静态 `cutoff2` ⇒ bypass，必须响亮登记
    // （不能让作者以为 `cutoff2_cc112` 生效了）。只记首个无宿主的 opcode。
    let has_cutoff2 = scopes.get("cutoff2").is_some();
    let mut first_mod_without_filter2: Option<String> = None;
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in map {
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
            // ⭐ 力度形态（任务单 `#106`）**不属这张表**：它载的是**力度**调制量、
            // ⛔ 不是 CC（名字里连下标都没有），也⛔ 不走 `_curveccN` 那支曲线
            // ⇒ 由 `read_ampeg_vel2_mods` 单独归约。⚠ 必须在这里就分道，
            // 因为 `parse_modulation_cc("")` 会响亮 `Err`。
            if form == ModulationForm::Vel2 {
                continue;
            }
            let cc = parse_modulation_cc(digits, name, line)?;
            let entry = table.entry((target, cc)).or_insert((None, None));
            match form {
                ModulationForm::Delta => {
                    entry.0 = Some(read_modulation_delta(value.as_ref(), name, target, line)?);
                }
                ModulationForm::Curve => {
                    entry.1 = Some(read_modulation_curve_index(value.as_ref(), name, line)?);
                }
                // 上面 `if form == Vel2 { continue }` 已把这一支挡掉
                // （保留穷尽匹配：⛔ 不用 `_ =>` 把未来的形态静默吞掉）。
                ModulationForm::Vel2 => {}
            }
        }
    }
    let mut mods: Vec<CcMod> = Vec::new();
    for ((target, cc), (delta, curve)) in table {
        // 只有 `_curveccN`、没有 `delta` ⇒ 没有任何量被调制（模块文档裁决 4）。
        let Some((delta, clamp_note)) = delta else {
            continue;
        };
        // 钳位告警只在归约**胜出**的取值上发出（见本函数文档的追加修订段）。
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
/// `delay_cc128`、`delay_ccfoo`）返回 `None`，按未知 opcode 处理。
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
///
/// * 作用域链 `global → master → group → region`（弱到强），同一 CC 后写胜；
/// * 别名 `delay_ccN`（SFZ v1）与 `delay_onccN`（SFZ v2）落同一个键；
/// * 取值域 `-100..=100` 秒，越界是明确 `FloatOutOfRange`（⛔ 不静默钳位）；
/// * 缺失 ⇒ 空 `Vec`（无调制，与接线前逐位相同）。
fn read_delay_ccs(scopes: &Scopes<'_, '_>, line: usize) -> Result<Vec<DelayCc>, SfzError> {
    let mut table: BTreeMap<u8, f32> = BTreeMap::new();
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in map {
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
///
/// 与 [`read_cc_mods`] 是**两支独立输入**：这一支载的是**力度**调制量
/// （公式 `base + delta × velocity / 127`，逐字出处与全部工程裁决见 [`crate::modulation`]），
/// 那一支载的是 CC 调制量。⛔ 不互相顶替、⛔ 不合并到同一张表。
///
/// * **作用域链**：`global → master → group → region`（弱到强）喂入 ⇒ 同一参数后者胜
///   （与 [`read_cc_mods`] 同形）；同一作用域里 `OpcodeMap` 是 `BTreeMap`
///   ⇒ 同一 opcode 重复出现时后写的行已经胜出；
/// * **下标 ＝ 参数**：每个参数**最多一条**（规范只列这五个 opcode，名字里没有下标）
///   ⇒ 结果是 `[Option<f32>; AmpegParam::COUNT]`，⛔ 不是 `Vec`、⛔ 没有条数上限问题；
/// * **缺失 ⇒ `None`**（＝ 无调制，与接线前逐位相同：求值期一项算术都不做）；
/// * **越界/畸形 ⇒ 明确 `Err`**（第 259 条：⛔ 不静默降级、⛔ 不钳位）：
///   域与后缀政策与 `delta` **同一份**读取（[`read_modulation_delta`]），
///   因为五个 `ampeg_vel2*` 页的 Range 列与 `ccN` 那几行**逐字相同**（`-100 to 100`），
///   单位也随目标（时间 = 秒、`sustain` = %）。
///
/// 顺序**确定**：`[Option<f32>; COUNT]` 按 [`AmpegParam`] 声明序索引
/// （[ARCH-DET-001]；求和时力度项永远在 CC 项**之后**）。
///
/// ⭐ ⭐ **追加修订段（Wang 2026-11-18 裁决）—— 被修订的是上面那句
/// 「**越界/畸形 ⇒ 明确 `Err`**（第 259 条：⛔ 不静默降级、⛔ 不钳位）」里的
/// **越界**那一支**（⛔ 原文一字未删，口径同台账第 278 条）：力度调制量与
/// CC 调制量是同一类量 ⇒ 越界随 [`read_modulation_delta`] 改为**钳位 ＋
/// 告警**；畸形逐字未变、仍是明确 `Err`。
/// 归约 ARIA 变量调制（`varNN_*`；T-FIX-2012515）。
///
/// 语法（<https://sfzformat.com/opcodes/varNN_/>、`varNN_mod`、`varNN_onccX`、
/// `varNN_curveccX`）：
///
/// * `varNN_mod=add|mult`（缺省 `add`）；
/// * `varNN_<target>=<amount>`：本单支持 `cutoff` / `pitch` / `tune` / `volume`；
///   单位随目标（cutoff/pitch ＝ 音分，volume ＝ dB）；
/// * `varNN_onccX=<weight>`：权重 `0..=1`；`varNN_curveccX=<index>`：曲线 `0..=255`。
///
/// 作用域链 `global → master → group → region` 后者胜；同一变量的同一 CC
/// 的权重与曲线各自合并。只出现来源、没有目标的变量**不生效**且响亮登记
/// （`UnsupportedOpcode`，⛔ 不静默吞掉）。目标名不在本单三个目标内时也按
/// unsupported 走解析器的通用告警（本函数⛔ 不消费该名字）。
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
    let mut table: BTreeMap<u8, Build> = BTreeMap::new();
    let mut first_without_target: Option<String> = None;
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in map {
            let name = name.as_ref();
            let Some((number, suffix)) = split_var_opcode(name) else {
                continue;
            };
            let typed = OpcodeValue::new(name, value.clone(), line);
            let suffix = suffix.as_str();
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
                    // 与既有 cutoff 调制量同域（±24000 Hz 等价的音分口径放宽到
                    // 四个八度；语料最大 9000）。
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
            // 合法 `varNN_*` 形状但目标不在本单范围（或其拼写不认识）：
            // ⛔ 不 note_consumed ⇒ 解析器的通用 unsupported/unknown 扫描会响亮登记。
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
        // 只有 `oncc` 提供权重的来源才产生调制；只有 `curvecc` 的来源
        // 没有权重 ⇒ 不产生项（与 `_curveccN` 只有曲线的既有口径同形）。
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

/// 拆 `varNN_<suffix>`：`NN` 必须是两位 ASCII 数字，`suffix` 非空。
fn split_var_opcode(name: &str) -> Option<(u8, String)> {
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
    Some((number, suffix.to_string()))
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
    // 值连同钳位记录一起被后写覆盖（告警只为胜出取值发出，口径同
    // [`read_cc_mods`] 的追加修订段）。
    let mut table: [Option<(f32, Option<Warning>)>; AmpegParam::COUNT] =
        core::array::from_fn(|_| None);
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in map {
            let name = name.as_ref();
            let Some((target, form, _digits)) = parse_modulation_name(name) else {
                continue;
            };
            if form != ModulationForm::Vel2 {
                continue;
            }
            // ⭐ 力度形态只服务 `ampeg_*` 一族（`amplitude` 页没有 `vel2` 行）⇒
            // 目标不是 `ampeg` 时按未知 opcode 忽略（防御性：解析层不会产生这种组合）。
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
/// [`Scopes::get`] 与 [`read_i32`] 都要静态名 ⇒ 这里逐字列全 16 个，⛔ 不拼字符串）。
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
        // 调用点只传 "fileg" / "pitcheg"（本文件内的两个字面量）⇒ 其余不可达；
        // 兜底给前缀本身，让错误信息至少点名族（⛔ 不 panic：解析路径不许崩）。
        _ => "eg",
    }
}

/// 把区域已归约的调制表里属于本族的项滤进 [`EgDef::cc_mods`]（T-FIX-281A）。
///
/// ⛔ **不重读 opcode**：归约只有 [`read_cc_mods`] 这一处 —— 两张表（区域表与
/// 各族的 `EgDef` 表）由同一份归约结果派生，天然一致（同一 `(target, cc)` 键、
/// 同一钳位、同一曲线下标、同一 `(target, cc)` 升序）。
/// 项数天然 ≤ [`crate::eg::EG_CC_CAP`]（区域表本身以 `AMPEG_MOD_CAP` 为上限，
/// 见 [`read_cc_mods`] 的 `TooManyAmpegModulations` 腿）。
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
///
/// 与 `ampeg_*` 的读取**同一口径**（⛔ 不另立政策）：
/// * 段时（delay/attack/hold/decay/release）走 [`read_ampeg_time`]
///   （缺失 ⇒ 0、负值 ⇒ `InvalidDuration`、越界 0..=100 ⇒ `FloatOutOfRange`）；
/// * 电平（start/sustain）走 [`read_ampeg_sustain`]（缺失 ⇒ 各自缺省：
///   start ＝ 0、sustain ＝ [`EG_SUSTAIN_DEFAULT_PERCENT`] ＝ **0**）；
/// * `depth` 是**整数**音分，走 [`read_i32`]（−12000..=12000；带小数 ⇒ 响亮报错，
///   与 `fil_keytrack` 同款）；
/// * `vel2*` 走 [`read_eg_vel2`] 单独归约（与基准分开，与 `ampeg_vel2` 同形）；
/// * `*ccN` / `*_onccN` / `*_curveccN` 走 [`eg_cc_mods_for_family`]（T-FIX-281A）：
///   由调用方已归约的区域调制表按族过滤而来（⛔ 不重读 opcode）。
fn read_eg(
    scopes: &Scopes<'_, '_>,
    prefix: &'static str,
    line: usize,
    warnings: &mut Vec<Warning>,
    cc_mods: &[CcMod],
) -> Result<EgDef, SfzError> {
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
///
/// * **作用域链**：`global → master → group → region`（弱到强），同一参数后者胜；
/// * **下标 ＝ 参数**：每参数至多一条 ⇒ `[Option<f32>; EgParam::COUNT]`；
/// * **缺失 ⇒ `None`**（无调制，求值期一项算术都不做）；
/// * **越界/畸形 ⇒ 明确 `Err`**：域与后缀政策走 [`read_eg_vel2_delta`]
///   （随参数单位：时间／百分比 ±100、depth ±12000 音分）。
///
/// ⚠ 名字识别**不走** [`parse_modulation_name`]：本族⛔ 不进 `ModTarget`
/// （范围裁决见 [`crate::eg`]）⇒ `fileg_vel2attack` 在调制层仍是 `None`
/// （巡检 S118 的反例照旧），只有本函数认它。
///
/// ⭐ ⭐ **追加修订段（Wang 2026-11-18 裁决）—— 被修订的是上面那句
/// 「**越界/畸形 ⇒ 明确 `Err`**」里的**越界**那一支**（⛔ 原文一字未删，
/// 口径同台账第 278 条）：本族读的是力度**调制量** ⇒ 越界随
/// [`read_modulation_delta`] 改为**钳位 ＋ 告警**（只为归约胜出的取值
/// 发出）；畸形逐字未变、仍是明确 `Err`。基准参数（段时 / 电平 / `depth`
/// 本体）不在本函数，逐字未动。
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
        for (name, value) in map {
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
/// 只是域与单位随 [`EgParam`] 而不是 [`ModTarget`]）：
///
/// * 秒：认 `ms` / `s` 后缀；百分比：认 `%`；音分：⛔ 不剥任何后缀；
/// * 认不出 ⇒ [`SfzError::InvalidFloat`]；非有限 ⇒ [`SfzError::NonFiniteFloat`]；
/// * 越界 ⇒ [`SfzError::FloatOutOfRange`]（域 ＝ [`EgParam::vel2_range`]）。
///
/// ⭐ ⭐ **追加修订段（Wang 2026-11-18 裁决）—— 被修订的是上面第三条
/// 「越界 ⇒ `FloatOutOfRange`」那一支**（⛔ 原文一字未删，口径同台账
/// 第 278 条）：调制量越界改为**钳位 ＋ [`Warning::ClampedModulationDepth`]**，
/// 与 [`read_modulation_delta`] 同一口径；前两条逐字未变。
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
    // Wang 2026-11-18 裁决：调制量越界 ⇒ 钳位 ＋ 告警（见本函数文档的
    // 追加修订段）；`value` 已通过有限检查 ⇒ `clamp` 不会遇到 NaN。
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

// ---------------------------------------------------------------------------
// ⭐ LFO 三族 + 可分配 LFO（SFZ LFO 片，审计 C21/C22；形状见 crate::lfo）
// ---------------------------------------------------------------------------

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

/// 读一个带域的 LFO 浮点 opcode（缺失 ⇒ 缺省；认不出/非有限/越界 ⇒ 明确
/// `Err`，⛔ 不钳位 —— 与 `amp_veltrack` 同一条口径）。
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
/// [`parse_lfo_float`]（静态量，越界 `Err`）与
/// [`parse_lfo_modulation_float`]（调制量，越界钳位 ＋ 告警）共用这一份，
/// ⛔ 不让两种域政策各写一遍解析。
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
/// [`read_lfo_float`]，`max = f32::MAX` 一档表示只验有限与下界）。
///
/// ⚠ 本函数服务的是**静态量**（本体参、阶梯电平、`phase` 等）⇒ 越界维持
/// 明确 `Err`（Wang 2026-11-18 裁决只放宽**调制量**，见
/// [`parse_lfo_modulation_float`]）。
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
/// 别名形）：语法与有限检查与 [`parse_lfo_float`] 同一份
/// （[`parse_lfo_number`]），但越界处置相反 —— 调制量越界**钳位 ＋
/// [`Warning::ClampedModulationDepth`]**（Wang 2026-11-18 裁决，与
/// [`read_modulation_delta`] 同一口径），⛔ 不整份拒绝。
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
///
/// 作用域链 `global → master → group → region`，同一 cc 后者胜；
/// 归约后按 cc 升序（确定性求和）。cc 号走既有调制口径
/// [`parse_modulation_cc`]（0..=255 的写法域，存进 `u8` 时 >127 的
/// 探针永远读不到 —— 与 `CcMod` 的既有处理一致）。
///
/// ⚠ 取值是 **CC 调制量** ⇒ 越界钳位 ＋ 告警（[`parse_lfo_modulation_float`]，
/// Wang 2026-11-18 裁决；只为归约胜出的取值发出）；同一族的**本体参**
/// （`amplfo_depth` 等静态量）走 [`read_lfo_float`]，越界维持明确 `Err`。
fn read_v1_lfo_cc(
    scopes: &Scopes<'_, '_>,
    prefix: &str,
    kind: &str,
    min: f32,
    max: f32,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<Vec<LfoCcMod>, SfzError> {
    let plain = format!("{prefix}_{kind}cc");
    let oncc = format!("{prefix}_{kind}_oncc");
    let mut table: BTreeMap<u8, (f32, Option<Warning>)> = BTreeMap::new();
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in map {
            let name = name.as_ref();
            let digits = some_or_continue!(
                name.strip_prefix(plain.as_str())
                    .or_else(|| name.strip_prefix(oncc.as_str()))
            );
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
///
/// `depth` 域随族传入（amp = ±10 dB、fil/pitch = ±1200 音分）；其余域
/// 三族相同（delay/fade 0..100 秒、freq 0..20 Hz、freq 伴随 ±200 Hz、
/// depth 伴随与 depth 同域），逐项出处见 [`crate::lfo`]。
fn read_v1_lfo(
    scopes: &Scopes<'_, '_>,
    prefix: &'static str,
    depth_min: f32,
    depth_max: f32,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<V1Lfo, SfzError> {
    let ranged = |suffix: &'static str, min: f32, max: f32| {
        read_lfo_float(scopes, v1_lfo_name(prefix, suffix), min, max, 0.0)
    };
    Ok(V1Lfo {
        delay: ranged("delay", 0.0, 100.0)?,
        fade: ranged("fade", 0.0, 100.0)?,
        freq: ranged("freq", 0.0, 20.0)?,
        depth: ranged("depth", depth_min, depth_max)?,
        depth_cc: read_v1_lfo_cc(
            scopes, prefix, "depth", depth_min, depth_max, line, warnings,
        )?,
        freq_cc: read_v1_lfo_cc(scopes, prefix, "freq", -200.0, 200.0, line, warnings)?,
        depth_chanaft: ranged("depthchanaft", depth_min, depth_max)?,
        depth_polyaft: ranged("depthpolyaft", depth_min, depth_max)?,
        freq_chanaft: ranged("freqchanaft", -200.0, 200.0)?,
        freq_polyaft: ranged("freqpolyaft", -200.0, 200.0)?,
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
///
/// * 作用域链 `global → master → group → region`，同一 `(N, 参数)` 后者胜；
/// * 只收 [`crate::lfo`] 登记的形状：`wave/freq/delay/fade/phase/count/
///   steps/stepX` 本体参 ＋ `pitch/cutoff/resonance/volume` 四目标及其
///   `_onccX`，以及本体参的 `_onccX`；
/// * `*_smoothccX` / `*_stepccX`、`freq_lfoX` 等 LFO 间调制、其余目标
///   （pan/width/eq*/decim/bitred/amplitude…）**不收**（按未知忽略，
///   裁决见 [`crate::lfo`]）；
/// * 规格给了域的（`phase` 0..1、`stepX` ±100）越界响亮 `Err`；规格
///   只写 N/A 的（freq/targets/oncc 量）只验有限，⛔ 不发明域。
fn read_generic_lfos(scopes: &Scopes<'_, '_>, line: usize) -> Result<Vec<GenericLfo>, SfzError> {
    // 阶梯电平先按 (N, X) 收进侧表，最后按 X 升序拼成 Vec（见 GenericLfo::steps）。
    let mut steps: BTreeMap<u32, BTreeMap<u32, f32>> = BTreeMap::new();
    let mut table: BTreeMap<u32, GenericLfo> = BTreeMap::new();
    for map in [scopes.global, scopes.master, scopes.group, scopes.region] {
        for (name, value) in map {
            let name = name.as_ref();
            let Some((index, rest)) = parse_generic_lfo_name(name) else {
                continue;
            };
            if rest.contains("_smoothcc") || rest.contains("_stepcc") {
                continue;
            }
            let raw = value.as_ref();
            // ---- 本体参的 _onccX 与目标的 _onccX（先于本体参匹配）----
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
                let delta = parse_lfo_float(raw, name, f32::MIN, f32::MAX, line)?;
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
            // ---- 阶梯电平 stepX ----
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
                "freq" => entry.freq = parse_lfo_float(raw, name, f32::MIN, f32::MAX, line)?,
                "delay" => entry.delay = parse_lfo_float(raw, name, f32::MIN, f32::MAX, line)?,
                "fade" => entry.fade = parse_lfo_float(raw, name, f32::MIN, f32::MAX, line)?,
                "phase" => entry.phase = parse_lfo_float(raw, name, 0.0, 1.0, line)?,
                "pitch" => entry.pitch = parse_lfo_float(raw, name, f32::MIN, f32::MAX, line)?,
                "cutoff" => {
                    entry.cutoff = parse_lfo_float(raw, name, f32::MIN, f32::MAX, line)?;
                }
                "resonance" => {
                    entry.resonance = parse_lfo_float(raw, name, f32::MIN, f32::MAX, line)?;
                }
                "volume" => {
                    entry.volume = parse_lfo_float(raw, name, f32::MIN, f32::MAX, line)?;
                }
                "count" => {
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
                    entry.count = Some(parsed as u32);
                }
                "steps" => {
                    // 只验形状（整数 ≥ 0）；实际电平以 stepX 为准（见 GenericLfo::steps）。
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
/// [`crate::modulation`] 裁决 1）。
///
/// `digits` 由 [`parse_modulation_name`] 保证非空且全是 ASCII 数字 ⇒ 这里只有
/// 「超过 `u16`」与「超过 255」两种失败，都是明确 [`SfzError::IntegerOutOfRange`]。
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
///
/// 单位与目标**同单位**（`ampeg_*` 时间 = 秒、`sustain` = 百分比；
/// ⭐ `amplitude` = **百分比**；⭐⭐ `tune` = **音分**），取值域**统一**是 `-100..=100`（各 opcode 页
/// Modulation 表的 Range 列）。与基准 opcode 的读取（[`read_ampeg_time`] /
/// [`read_ampeg_sustain`]）有两处**刻意**不同：
///
/// 1. **允许负值**（基准确是 `0..=100`）：登记语料里负 `delta` 有 760 处；
/// 2. 越界一律 [`SfzError::FloatOutOfRange`]（基准确把负值单独报 `InvalidDuration`，
///    这里负数合法 ⇒ 只有一条域）。
///
/// 其余政策同基准：认 `s` / `ms`（时间）与 `%`（百分比）后缀、大小写不敏感，
/// 认不出 ⇒ [`SfzError::InvalidFloat`]，非有限 ⇒ [`SfzError::NonFiniteFloat`]。
///
/// ⭐ 任务单 `#106` 起**同一份读取**也服务 `ampeg_vel2*`；⭐ `#115` 起服务
/// `amplitude_onccN`（表行 `-100 to 100`、Unit = **%**）⇒ ⛔ 没有第二套域检查。
///
/// ⭐ ⭐ **追加修订段（任务单 `#116`）—— 被修订的是上面那句里"取值域**统一**是
/// `-100..=100`"那一支**（⛔ 原文一字未删，口径同台账第 278 条：保留原文 ＋
/// 追加修订段 ＋ 点名被修订的支）：`#116` 起域是**逐目标**的
/// （[`ModTarget::delta_range`]）—— 五个 `ampeg_*` 与 `amplitude` **仍然是**
/// `-100..=100`（上面那句**对它们逐字有效**），⭐⭐ 而 `tune` 是
/// **`-9600..=9600` 音分**（依据见 [`crate::modulation`] 模块文档 §6.3：
/// `tune_*ccN` 是 `pitch_onccN` 的 ARIA 别名，而 `pitch_onccN` 表行 Range ＝
/// `-9600 to 9600`；登记语料有 **599** 处 `|delta| > 100`、最大 **2400**）。
/// ⚠ 被修订的**只是域的来源**：报错类型、后缀政策、非有限检查、负值合法**逐字未变**。
///
/// ⭐ ⭐ **追加修订段（任务单 `#117`）—— 被修订的是上面 `#116` 修订段最后半句里
/// 「后缀政策……**逐字未变**」那一支**（⛔ 原文一字未删，口径同台账第 278 条：
/// 保留原文 ＋ 追加修订段 ＋ 点名被修订的支）：`#116` 时后缀政策确实是
/// `#104` 的二分（`is_time()` ⇒ `s` / `ms`，否则剥 `%`）⇒ `tune` 落进"否则"支、
/// **静默**认 `%`（`#116` 自己如实登记为"过度宽松"）。`#117` 把它换成
/// **逐单位类别分派**（[`ModTarget::mod_unit`] ／ [`ModUnit`]）：
///
/// | 单位类别 | 目标 | 接受的后缀 | `50%` 的处置 |
/// | :--- | :--- | :--- | :--- |
/// | [`ModUnit::Seconds`] | 四个 `ampeg_*` 时间参数 | `""` / `s` / `ms` | ⛔ `InvalidFloat`（**逐字未变**） |
/// | [`ModUnit::Percent`] | `ampeg_sustain` ／ `amplitude` | `""` / `%` | `Ok(50.0)`（**逐字未变**） |
/// | ⭐ [`ModUnit::Cents`] | ⭐ `tune` | ⭐ `""`（⛔ 无任何后缀） | ⭐ **响亮 `InvalidFloat`**（`#117` 收紧） |
///
/// ⚠ 被修订的**只是 `Cents` 一行的后缀接受集**：上表前两行**逐字**是 `#104`／`#115`
/// 的行为（判据 `S101`／`S107` 的反空判腿逐字仍绿）；`#116` 修订的**域**那一支
/// **仍未动**（[`ModTarget::delta_range`] 是唯一来源）。⭐ 处置与规范依据见
/// [`crate::modulation`] 模块文档 §6.4 的 `#117` 追加修订段。
///
/// ⭐ ⭐ **追加修订段（任务单 `#119`）—— 被修订的是上面那张表里"三行"的行数那一支**
/// （⛔ 原文一字未删，口径同台账第 278 条：保留原文 ＋ 追加修订段 ＋ 点名被修订的支）：
/// `#119` 加上**第四行** [`ModUnit::Decibels`]：
///
/// | 单位类别 | 目标 | 接受的后缀 | `50%` 的处置 |
/// | :--- | :--- | :--- | :--- |
/// | ⭐ [`ModUnit::Decibels`] | ⭐ `volume` | ⭐ `""`（⛔ 无任何后缀） | ⭐ **响亮 `InvalidFloat`**（`#119` 新增） |
///
/// ⚠ **被修订的只是行数**：上表前三行**逐字未动**（`Seconds` 仍只认 `s` / `ms`、
/// `Percent` 仍只认 `%`、`Cents` 仍只认 `""`）⇒ `#104`～`#118` 的既有读数**逐位不变**。
/// ⭐ 为什么 dB 要**新开一行**而⛔ 不并进 `Cents`：见 [`crate::modulation`] §8.2 的裁定。
///
/// ⭐ ⭐ **追加修订段（Wang 2026-11-18 裁决）—— 被修订的是本函数引言第 2 条
/// 「越界一律 [`SfzError::FloatOutOfRange`]」那一支**（⛔ 原文一字未删，口径同
/// 台账第 278 条：保留原文 ＋ 追加修订段 ＋ 点名被修订的支）：本函数读的是
/// **调制量**（modulation depth），不是静态参数值 —— 调制量越过
/// [`ModTarget::delta_range`] 时改为**钳位到值域边界**并产出一条
/// [`Warning::ClampedModulationDepth`]（经调用方的告警通道响亮记录），
/// ⛔ 不再整份拒绝装载。动因：登记语料里 4 款 Karoryfer 乐器在 `<global>`
/// 写 `pan_oncc10=200`（`pan` 的 Modulation 表域是 `-100..=100`），旧口径下
/// 整份不可加载；其它播放器（sfizz / ARIA 系）对这类写法是接受并钳制的。
/// ⚠ **被修订的只是越界处置**：后缀政策、非有限检查（`NonFiniteFloat`）、
/// 认不出（`InvalidFloat`）、负值合法、域的来源（`delta_range`）**逐字未变**；
/// 静态参数值越界（如 `amp_veltrack`）维持明确 `Err`，⛔ 不经本函数。
/// 返回值因此带上钳位记录：`(换算并钳位后的调制量, Option<Warning>)` ——
/// `None` ＝ 原值在域内（无告警）；告警由**归约的胜出方**发出（同一
/// `(目标, CC)` 被弱作用域的越界值写过、又被强作用域的域内值覆盖时，
/// 生效的是域内值 ⇒ 不为未生效的取值告警）。
fn read_modulation_delta(
    raw: &str,
    name: &str,
    target: ModTarget,
    line: usize,
) -> Result<(f32, Option<Warning>), SfzError> {
    let raw = raw.trim();
    // ⭐⭐ `#117`：后缀分支**逐单位类别分派**（[`ModTarget::mod_unit`]）——
    // ⛔ 不再是 `is_time()` 的二分（那会把 `%` 一族与 `cents` 一族混在一起）。
    let (number, scale) = match target.mod_unit() {
        // 秒：认 `ms` / `s`（⛔ 不认 `%`）。**逐字未动**（`#104` 起的口径）。
        ModUnit::Seconds => {
            if let Some(number) = strip_unit(raw, "ms") {
                (number, 1.0e-3_f32)
            } else if let Some(number) = strip_unit(raw, "s") {
                (number, 1.0_f32)
            } else {
                (raw, 1.0_f32)
            }
        }
        // 百分比：认 `%`（⛔ 不认时间后缀）。**逐字未动**（`ampeg_sustain` 起、
        // `#115` 的 `amplitude` 同款）。
        ModUnit::Percent => (strip_unit(raw, "%").unwrap_or(raw), 1.0_f32),
        // ⭐⭐ 音分：⛔ **不剥任何后缀** ⇒ `50%` / `50s` / `50ms` 都落到下面的
        // `parse::<f32>()` 失败 ⇒ 响亮 [`SfzError::InvalidFloat`]
        // （⛔ 不静默当成 50 音分；理由与规范依据见 [`crate::modulation`] §6.4 的
        // `#117` 追加修订段）。
        ModUnit::Cents => (raw, 1.0_f32),
        // ⭐⭐ `#119`：分贝与音分**同款** —— ⛔ 不剥任何后缀
        // （规范里没有 `volume_oncc1=6dB` 这种写法）⇒ `6%` / `6s` / `6ms` 都落
        // `InvalidFloat`（⛔ 不静默当成 6 dB；理由与表行见
        // [`crate::modulation`] §8.1／§8.2）。
        ModUnit::Decibels => (raw, 1.0_f32),
        // ⭐⭐ 本片 stage 5：`cutoff` 的 Hz 与上两支同款 —— ⛔ 不剥任何后缀
        // （规范里没有 `cutoff_oncc1=-400Hz` 这种写法）。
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
    // ⭐⭐ `#116`：域的**唯一**来源（`tune` ⇒ ±9600 音分；`volume` ⇒ -144..=48 dB；
    // `amplitude` ⇒ 任意有限值（`#206`）；`ampeg_*` ⇒ ±100）。
    let (min, max) = target.delta_range();
    if (min..=max).contains(&value) {
        return Ok((value, None));
    }
    // ⭐ Wang 2026-11-18 裁决：调制量越界 ⇒ 钳位 ＋ 告警（见本函数文档的
    // 追加修订段）；`value` 在此已通过有限检查 ⇒ `clamp` 不会遇到 NaN。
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
/// **一个** `.` 结尾时，去掉那个点再试一次。
///
/// 为什么（任务单 `#206`）：`karoryfer-big-rusty-drums` 的
/// `Programs/mappings/tom_14_map_brush.sfz:49` / `tom_15_map_brush.sfz:49` 写的是
/// `ampeg_decay_oncc49=-1.6.`（作者笔误）。ARIA 用 C `atof` 语义读到 `-1.6` 就停
/// ⇒ 这类笔误在真实乐器里**能响**；若我们硬报 `InvalidFloat`，70 条 include 的
/// 8 016 个 region 会整份不可加载。容忍范围**只到"末尾多一个点"**：
/// `abc` / `1,6` / `1.2.3` 仍然响亮 `InvalidFloat`（⛔ 不把任意前缀当数字）。
fn parse_modulation_float(text: &str) -> Option<f32> {
    let trimmed = text.trim();
    if let Ok(value) = trimmed.parse::<f32>() {
        return Some(value);
    }
    let without_trailing_dot = trimmed.strip_suffix('.')?;
    without_trailing_dot.parse::<f32>().ok()
}

/// 读 `_curveccN` 的**曲线下标**（整数，`0..=255`；`ampeg_attackccN` 页 Modulation 表）。
///
/// 非整数 ⇒ [`SfzError::InvalidInteger`]；越界 ⇒ [`SfzError::IntegerOutOfRange`]
/// （⛔ 不钳位、⛔ 不"认不出就当曲线 0"）。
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
mod tests {
    use super::*;
    use crate::curve::CurvePoint;
    use crate::midi::MidiOpcode;
    use crate::parser::{
        Header, ParseLimits, SfzSource, parse_sources, parse_text, parse_text_with_external_shift,
    };

    /// ⭐ `merged_cc_defaults`：用户值覆盖文件值、新增键并入、空用户表逐项
    /// 不变（种子合并的唯一实现，两处入口共用）。
    #[test]
    fn merged_cc_defaults_user_values_override_file_values() {
        let file = BTreeMap::from([(1u16, 10u8), (2, 32), (200, 7)]);
        // 空用户表 ⇒ 与文件表逐项相等。
        assert_eq!(merged_cc_defaults(&file, &BTreeMap::new()), file);
        // 覆盖 + 新增；文件独有键（含域外 N=200，合并层不裁决域）原样保留。
        let user = BTreeMap::from([(1u8, 100u8), (7, 64)]);
        assert_eq!(
            merged_cc_defaults(&file, &user),
            BTreeMap::from([(1u16, 100u8), (2, 32), (7, 64), (200, 7)])
        );
        // 文件为空 ⇒ 结果 = 用户表（键抬到 u16）。
        assert_eq!(
            merged_cc_defaults(&BTreeMap::new(), &user),
            BTreeMap::from([(1u16, 100u8), (7, 64)])
        );
    }

    fn region(note: u8, seq_position: u32, seq_length: u32) -> Region<'static> {
        Region {
            pitch_eg: None,
            effect_sends: [0.0; 4],
            sample: Cow::Borrowed("x.wav"),
            line: 1,
            default_path: None,
            lokey: i32::from(note),
            hikey: i32::from(note),
            pitch_keycenter: i32::from(note),
            pitch_keycenter_spelling: KeycenterSpelling::Numeric,
            declared_note_shift: 0,
            trigger_by_note: true,
            trigger: Trigger::Attack,
            off_mode: OffMode::Fast,
            off_time: None,
            off_curve: None,
            off_shape: None,
            delay: 0.0,
            delay_ccs: Vec::new(),
            rt_decay: 0.0,
            lovel: 0,
            hivel: 127,
            lochan: 1,
            hichan: 16,
            amp_veltrack: AMP_VELTRACK_DEFAULT,
            velocity_curve: None,
            amp_keytrack: AMP_KEYTRACK_DEFAULT,
            amp_keycenter: AMP_KEYCENTER_DEFAULT,
            loop_start: 0,
            loop_end: 0,
            loop_mode: LoopMode::NoLoop,
            loop_count: 0,
            count: None,
            loop_crossfade: 0.0,
            ampeg_attack: AMPEG_TIME_DEFAULT_SECONDS,
            ampeg_hold: AMPEG_TIME_DEFAULT_SECONDS,
            ampeg_decay: AMPEG_TIME_DEFAULT_SECONDS,
            ampeg_sustain: AMPEG_SUSTAIN_DEFAULT_PERCENT,
            ampeg_release: AMPEG_RELEASE_DEFAULT_SECONDS,
            ampeg_delay: AMPEG_TIME_DEFAULT_SECONDS,
            ampeg_start: AMPEG_START_DEFAULT_PERCENT,
            ampeg_dynamic: false,
            var_mods: Vec::new(),
            cc_mods: Vec::new(),
            amplitude: AMPLITUDE_DEFAULT_PERCENT,
            ampeg_vel2: [None; AmpegParam::COUNT],
            fileg: EgDef::EMPTY,
            pitcheg: EgDef::EMPTY,
            amplfo: V1Lfo::EMPTY.clone(),
            fillfo: V1Lfo::EMPTY.clone(),
            pitchlfo: V1Lfo::EMPTY.clone(),
            lfos: Vec::new(),
            offset: 0,
            offset_random: 0,
            end: SampleEnd::Unspecified,
            direction: PlayDirection::Forward,
            tune: 0,
            transpose: 0,
            pitch_keytrack: PITCH_KEYTRACK_DEFAULT,
            fil_type: FIL_TYPE_DEFAULT,
            cutoff: None,
            resonance: RESONANCE_DEFAULT_DB,
            fil_gain: FIL_GAIN_DEFAULT_DB,
            fil_keytrack: FIL_KEYTRACK_DEFAULT,
            fil_keycenter: FIL_KEYCENTER_DEFAULT,
            fil_veltrack: FIL_VELTRACK_DEFAULT,
            fil2_type: FIL_TYPE_DEFAULT,
            cutoff2: None,
            resonance2: RESONANCE_DEFAULT_DB,
            fil2_keytrack: FIL_KEYTRACK_DEFAULT,
            fil2_keycenter: FIL_KEYCENTER_DEFAULT,
            fil2_veltrack: FIL_VELTRACK_DEFAULT,
            fil2_gain: 0.0,
            eq: EQ_BAND_DEFAULTS,
            bend_up: BEND_UP_DEFAULT_CENTS,
            bend_down: BEND_DOWN_DEFAULT_CENTS,
            volume: 0.0,
            scope_gain: 1.0,
            amp_random: 0.0,
            pan: 0.0,
            position: 0.0,
            width: 100.0,
            seq_position,
            seq_length,
            lorand: LORAND_DEFAULT,
            hirand: HIRAND_DEFAULT,
            group: 0,
            off_by: 0,
            note_polyphony: NotePolyphony::UNLIMITED,
            polyphony: Polyphony::UNLIMITED,
            sw_last: None,
            sw_default: None,
            sw_lokey: 0,
            sw_hikey: 127,
            sw_down: None,
            sw_up: None,
            cc_gates: Vec::new(),
            cc_triggers: Vec::new(),
            crossfades: Vec::new(),
            labels: Labels::default(),
            source_line: 1,
        }
    }

    /// T-FIX-2003193：每个 region 记住自己的 `<region>` 段头行号（1 起算）。
    ///
    /// 红对照：`Region` 没有 `line` 字段时本判据无法表达；补字段但不从解析器
    /// `region_line` 传入时两条 region 会得到同一个缺省值 ⇒ 第二行断言失败。
    #[test]
    fn region_line_records_its_region_header_line() {
        let instrument = parse_text(
            "<region>sample=a.wav key=60\n<region>sample=b.wav key=64",
            &Default::default(),
        )
        .expect("parses");
        let lines: Vec<usize> = instrument
            .regions()
            .iter()
            .map(|region| region.line)
            .collect();
        assert_eq!(lines, vec![1, 2], "两条 region 必须各自记住段头行");
    }

    #[test]
    fn key_and_pitch_keycenter_precedence_follows_aria() {
        let instrument = parse_text(
            "<region>key=72 pitch_keycenter=60 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(region.lokey, 72);
        assert_eq!(region.hikey, 72);
        // 显式 pitch_keycenter 永远胜过 key（ARIA 行为）。
        assert_eq!(region.pitch_keycenter, 60);
    }

    #[test]
    fn key_minus_one_disables_note_trigger() {
        let instrument =
            parse_text("<region>key=-1 sample=a.wav", &Default::default()).expect("parses");
        let region = &instrument.regions()[0];
        assert!(!region.trigger_by_note);
        assert!(instrument.region_for(60, 100).is_none());
    }

    #[test]
    fn sample_path_joins_default_path() {
        let instrument = parse_text(
            "<control>\ndefault_path=Samples/\n<region>sample=kick.wav\n",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 1);
        assert_eq!(instrument.regions()[0].sample_path(), "Samples/kick.wav");
        // 以 `/` 开头的 sample 不拼 default_path。
        let absolute = parse_text(
            "<control>\ndefault_path=Samples/\n<region>sample=/abs/kick.wav\n",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(absolute.regions()[0].sample_path(), "/abs/kick.wav");
    }

    #[test]
    fn region_inherits_group_values_even_when_a_later_group_header_intervenes() {
        // 回归判据：`<region>` 的归约必须发生在**离开 region 作用域时**，
        // 而不是等下一个 `<region>` 段头 —— 否则中途的 `<group>` 清空 group 表，
        // 会让尚未归约的 region 丢掉继承值。
        let instrument = parse_text(
            "<group>key=36\n<region>sample=a.wav\n<group>key=48\n<region>sample=b.wav\n",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 2);
        assert_eq!(instrument.regions()[0].lokey, 36);
        assert_eq!(instrument.regions()[0].hikey, 36);
        assert_eq!(instrument.regions()[1].lokey, 48);
        assert_eq!(instrument.regions()[1].hikey, 48);
    }

    #[test]
    fn master_values_are_looked_up_between_group_and_global() {
        // 四级作用域链：region → group → master → global。
        // 每一行都比上一行少一个更内层的作用域，因此 `volume` 的读数逐级外退。
        let volume_of = |text: &str| {
            parse_text(text, &Default::default())
                .expect("parses")
                .regions()[0]
                .volume
        };
        let all_four = volume_of(
            "<global>volume=-1\n\
             <master>volume=-2\n\
             <group>volume=-3\n\
             <region>sample=a.wav volume=-4",
        );
        assert_eq!(all_four, -4.0, "region wins over group/master/global");

        let without_region = volume_of(
            "<global>volume=-1\n\
             <master>volume=-2\n\
             <group>volume=-3\n\
             <region>sample=a.wav",
        );
        assert_eq!(without_region, -3.0, "group wins over master/global");

        let without_group = volume_of(
            "<global>volume=-1\n\
             <master>volume=-2\n\
             <region>sample=a.wav",
        );
        assert_eq!(without_group, -2.0, "master wins over global");

        let only_global = volume_of("<global>volume=-1\n<region>sample=a.wav");
        assert_eq!(
            only_global, -1.0,
            "global applies when no inner scope sets it"
        );
    }

    #[test]
    fn master_values_drive_region_matching_and_pitch() {
        // 价值主张：`<master>` 层写 `key` 的库现在能被正确触发。
        // 改动前 `<master>` 被忽略 ⇒ lokey/hikey 保持 0/127，note 90 也会命中。
        let instrument = parse_text("<master>key=36\n<region>sample=a.wav", &Default::default())
            .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!((region.lokey, region.hikey), (36, 36));
        assert_eq!(region.pitch_keycenter, 36);
        assert!(instrument.region_for(36, 100).is_some());
        assert!(instrument.region_for(90, 100).is_none());
    }

    #[test]
    fn master_section_persists_across_group_headers() {
        // 规范示例的形状（<https://sfzformat.com/headers/master/>）：一个 `<master>`
        // 段里可以出现多个 `<group>`，master 层取值跨这些 `<group>` 保持有效。
        let instrument = parse_text(
            "<global>volume=0\n\
             <master>volume=-6\n\
             <group>key=36\n\
             <region>sample=a.wav\n\
             <region>sample=b.wav\n\
             <group>key=38\n\
             <region>sample=c.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 3);
        for region in instrument.regions() {
            assert_eq!(region.volume, -6.0, "master value must survive <group>");
        }
        assert_eq!(instrument.regions()[0].lokey, 36);
        assert_eq!(instrument.regions()[1].lokey, 36);
        assert_eq!(instrument.regions()[2].lokey, 38);
    }

    #[test]
    fn a_new_master_header_resets_the_previous_group() {
        // 工程裁决：新 `<master>` 清空 `<group>`（与「新 `<global>` 清空 master+group」一致）。
        // 若不清空，第二个 master 的 region 会继承第一个 master 的 `group` 取值。
        let instrument = parse_text(
            "<master>volume=-1\n\
             <group>key=36\n\
             <region>sample=a.wav\n\
             <master>volume=-2\n\
             <region>sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 2);
        assert_eq!(
            (instrument.regions()[0].lokey, instrument.regions()[0].hikey),
            (36, 36)
        );
        assert_eq!(instrument.regions()[0].volume, -1.0);
        // 第二个 region 不再看到任何 group：回到 0..=127 默认音域。
        assert_eq!(
            (instrument.regions()[1].lokey, instrument.regions()[1].hikey),
            (0, 127)
        );
        assert_eq!(instrument.regions()[1].volume, -2.0);
    }

    #[test]
    fn master_header_is_recognized_instead_of_ignored() {
        let instrument = parse_text("<master>key=36", &Default::default()).expect("parses");
        assert!(
            !instrument.warnings().iter().any(
                |warning| matches!(warning, Warning::IgnoredHeader { name, .. } if name == "master")
            ),
            "master must not be reported as an ignored header"
        );
        // ⭐ R102 的**正对照**：上面那条是 negated-`any` —— 若 `warnings()` 为空它会**真空通过**
        // （而"master 被识别"时警告本来就该是空的，所以真空是**常态** ✗）。
        // 这里先证明**同一个谓词能命中**（借一个真正未知的段头），再断言 master 不在其中。
        let control = parse_text("<master>key=36\n<bogus>\n", &Default::default()).expect("parses");
        assert!(
            control
                .warnings()
                .iter()
                .any(|warning| matches!(warning, Warning::IgnoredHeader { .. })),
            "the positive control must produce an ignored-header warning, got {:?}",
            control.warnings()
        );
        assert!(
            !control.warnings().iter().any(
                |warning| matches!(warning, Warning::IgnoredHeader { name, .. } if name == "master")
            ),
            "even with warnings present, master must not be among them"
        );
        assert_eq!(Header::from_name("master"), Some(Header::Master));
        assert_eq!(Header::from_name("MASTER"), Some(Header::Master));
        assert_eq!(Header::Master.name(), "master");
    }

    #[test]
    fn master_cc_gates_override_global_and_yield_to_group_and_region() {
        // CC 门控走的是与普通 opcode 不同的合并代码路径，必须单独证明。
        let gate_of = |text: &str| {
            parse_text(text, &Default::default())
                .expect("parses")
                .regions()[0]
                .cc_gates
                .clone()
        };
        assert_eq!(
            gate_of(
                "<global>locc1=0 hicc1=10\n<master>locc1=20\n<group>hicc1=30\n<region>sample=a.wav"
            ),
            vec![CcGate {
                cc: 1,
                lo: 20,
                hi: 30
            }],
            "master overrides global; group overrides master"
        );
        assert_eq!(
            gate_of("<global>locc1=0\n<master>locc1=20\n<group>locc1=40\n<region>sample=a.wav"),
            vec![CcGate {
                cc: 1,
                lo: 40,
                hi: 127
            }],
            "group beats master"
        );
        assert_eq!(
            gate_of("<global>locc1=0\n<master>locc1=20\n<region>sample=a.wav locc1=60"),
            vec![CcGate {
                cc: 1,
                lo: 60,
                hi: 127
            }],
            "region beats master"
        );
    }

    #[test]
    fn region_inherits_default_path_across_a_later_control_header() {
        let instrument = parse_text(
            "<control>\ndefault_path=A/\n<region>sample=a.wav\n<control>\ndefault_path=B/\n<region>sample=b.wav\n",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 2);
        assert_eq!(instrument.regions()[0].sample_path(), "A/a.wav");
        assert_eq!(instrument.regions()[1].sample_path(), "B/b.wav");
    }

    #[test]
    fn header_may_be_followed_by_opcodes_on_the_same_line() {
        let instrument = parse_text(
            "<region> lokey=36 hikey=38 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!((region.lokey, region.hikey), (36, 38));
        assert_eq!(region.sample, "a.wav");
    }

    #[test]
    fn a_header_name_with_surrounding_whitespace_is_still_recognized() {
        // `process_line` 先把尖括号里的名字 `trim` 再交给 `Header::from_name`。
        // 少了那个 `trim`，`<curve >` / `< region >` 会落进「未知段头」告警，
        // 整段 opcode 被丢掉且不产生任何条目。规范没有规定段头名是否带空白，
        // 但本 crate 的既有口径是「段头名大小写不敏感、首尾空白无关」。
        let instrument = parse_text(
            "<curve >curve_index=7\nv000=0\nv095=1\n<effect >bus=aux1\n< region >sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert!(
            !instrument
                .warnings()
                .iter()
                .any(|warning| matches!(warning, Warning::IgnoredHeader { .. })),
            "a padded header name must not be reported as unknown: {:?}",
            instrument.warnings()
        );
        assert_eq!(
            instrument.curves().len(),
            1,
            "the padded <curve> is modeled"
        );
        assert_eq!(instrument.curve_value_at(7, 95.0), Some(1.0));
        assert_eq!(
            instrument.effects().len(),
            1,
            "the padded <effect> is modeled"
        );
        assert_eq!(instrument.effects()[0].bus(), EffectBus::Aux(1));
        assert_eq!(instrument.len(), 1, "the padded <region> is modeled");
        assert_eq!(instrument.regions()[0].sample, "a.wav");
    }

    #[test]
    fn region_without_sample_is_skipped_with_warning() {
        let instrument = parse_text("<region>key=36", &Default::default()).expect("parses");
        assert!(instrument.is_empty());
        assert!(
            instrument
                .warnings()
                .iter()
                .any(|w| matches!(w, Warning::RegionWithoutSample { .. }))
        );
    }

    #[test]
    fn cc_gates_are_merged_and_enforced() {
        let instrument = parse_text(
            "<region>sample=a.wav locc1=64 hicc1=127",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(
            region.cc_gates,
            vec![CcGate {
                cc: 1,
                lo: 64,
                hi: 127
            }]
        );
        // 未提供 CC 状态 → 严格策略下不匹配。
        assert!(instrument.region_for(60, 100).is_none());
        let cc = |number: u8| if number == 1 { 100 } else { 0 };
        assert!(
            instrument
                .region_for_with(RegionQuery::new(60, 100).with_cc(&cc))
                .is_some()
        );
        let low = |_number: u8| 0;
        assert!(
            instrument
                .region_for_with(RegionQuery::new(60, 100).with_cc(&low))
                .is_none()
        );
    }

    // ------------------------------------------------------------------
    // ⭐ CC 触发门（`on_loccN` / `on_hiccN`）：解析、值域、触发判定
    // ------------------------------------------------------------------

    #[test]
    fn on_cc_triggers_are_parsed_with_defaults_alias_and_scope_chain() {
        let triggers_of = |text: &str| {
            parse_text(text, &Default::default())
                .expect("parses")
                .regions()[0]
                .cc_triggers
                .clone()
        };
        // 双端齐全。
        assert_eq!(
            triggers_of("<region>sample=a.wav on_locc1=64 on_hicc1=100"),
            vec![CcGate {
                cc: 1,
                lo: 64,
                hi: 100
            }]
        );
        // 只给一端：另一端取缺省（下界 0 / 上界 127），与 locc/hicc 同口径。
        assert_eq!(
            triggers_of("<region>sample=a.wav on_locc1=64"),
            vec![CcGate {
                cc: 1,
                lo: 64,
                hi: 127
            }]
        );
        assert_eq!(
            triggers_of("<region>sample=a.wav on_hicc1=63"),
            vec![CcGate {
                cc: 1,
                lo: 0,
                hi: 63
            }]
        );
        // 别名 `start_loccN` / `start_hiccN`（审计 C5 登记的 v1/v2 别名形）。
        assert_eq!(
            triggers_of("<region>sample=a.wav start_locc64=127 start_hicc64=127"),
            vec![CcGate {
                cc: 64,
                lo: 127,
                hi: 127
            }]
        );
        // 作用域链：group 覆 global、region 覆 group（逐端点独立覆盖）。
        assert_eq!(
            triggers_of(
                "<global>on_locc1=0 on_hicc1=10\n<group>on_locc1=20\n<region>sample=a.wav on_hicc1=30"
            ),
            vec![CcGate {
                cc: 1,
                lo: 20,
                hi: 30
            }]
        );
        // 多个 CC 按号升序（确定性）。
        assert_eq!(
            triggers_of("<region>sample=a.wav on_locc7=1 on_locc1=2"),
            vec![
                CcGate {
                    cc: 1,
                    lo: 2,
                    hi: 127
                },
                CcGate {
                    cc: 7,
                    lo: 1,
                    hi: 127
                },
            ]
        );
        // 规范哨兵 -1 = unassigned：两端都 -1 ⇒ 不产生门；一端 -1 ⇒ 该端按未给出。
        assert_eq!(
            triggers_of("<region>sample=a.wav on_locc1=-1 on_hicc1=-1"),
            Vec::<CcGate>::new()
        );
        assert_eq!(
            triggers_of("<region>sample=a.wav on_locc1=-1 on_hicc1=63"),
            vec![CcGate {
                cc: 1,
                lo: 0,
                hi: 63
            }]
        );
        // 畸形名 / 越界 CC 号按未知 opcode 忽略（与 loccN 同一条口径），不产生门也不报错。
        assert_eq!(
            triggers_of("<region>sample=a.wav on_locc128=10 on_locc=10 on_locc1x=10"),
            Vec::<CcGate>::new()
        );
        // 无关族不误认：locc 仍只进 cc_gates，xfin_locc 仍只进 crossfades。
        let region = first_region("<region>sample=a.wav locc1=64 xfin_locc1=0 xfin_hicc1=100");
        assert!(region.cc_triggers.is_empty());
        assert_eq!(region.cc_gates.len(), 1);
    }

    #[test]
    fn on_cc_trigger_values_out_of_range_are_loud_errors() {
        for text in [
            "<region>sample=a.wav on_locc1=128",
            "<region>sample=a.wav on_hicc1=-2",
            "<region>sample=a.wav on_locc1=abc",
        ] {
            assert!(
                parse_text(text, &Default::default()).is_err(),
                "must be a loud Err: {text}"
            );
        }
    }

    #[test]
    fn on_cc_triggers_gate_note_on_matching_at_closed_bounds() {
        let instrument = parse_text(
            "<region>sample=a.wav key=60 on_locc1=64 on_hicc1=100",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert!(region.has_cc_trigger());
        assert!(region.cc_triggers_ok(|_| 64), "lo bound is inclusive");
        assert!(region.cc_triggers_ok(|_| 100), "hi bound is inclusive");
        assert!(!region.cc_triggers_ok(|_| 63), "below lo does not trigger");
        assert!(!region.cc_triggers_ok(|_| 101), "above hi does not trigger");
        // 未提供 CC 状态 → 严格策略下不匹配（与 cc_gates 同一条纪律）。
        assert!(instrument.region_for(60, 100).is_none());
        for (value, expected) in [(63u8, false), (64, true), (100, true), (101, false)] {
            let cc = move |number: u8| if number == 1 { value } else { 0 };
            assert_eq!(
                instrument
                    .region_for_with(RegionQuery::new(60, 100).with_cc(&cc))
                    .is_some(),
                expected,
                "cc1={value}"
            );
        }
    }

    #[test]
    fn on_cc_triggers_stack_with_cc_gates_and_select_among_regions() {
        // 多 region 叠加：同键两层由 on_cc 区间分工，探针落在哪段选哪层。
        let instrument = parse_text(
            "<region>sample=low.wav key=60 on_locc1=0 on_hicc1=63\n\
             <region>sample=high.wav key=60 on_locc1=64 on_hicc1=127",
            &Default::default(),
        )
        .expect("parses");
        let pick = |value: u8| {
            let cc = move |_: u8| value;
            instrument
                .region_for_with(RegionQuery::new(60, 100).with_cc(&cc))
                .map(|region| region.sample.clone())
        };
        assert_eq!(pick(0).as_deref(), Some("low.wav"));
        assert_eq!(pick(63).as_deref(), Some("low.wav"));
        assert_eq!(pick(64).as_deref(), Some("high.wav"));
        assert_eq!(pick(127).as_deref(), Some("high.wav"));

        // 与 locc 门控叠加：两道门都须成立（AND），任一不成立即不触发。
        let both = parse_text(
            "<region>sample=a.wav key=60 locc1=10 hicc1=127 on_locc2=64 on_hicc2=100",
            &Default::default(),
        )
        .expect("parses");
        let matches = |cc1: u8, cc2: u8| {
            let cc = move |number: u8| match number {
                1 => cc1,
                2 => cc2,
                _ => 0,
            };
            both.region_for_with(RegionQuery::new(60, 100).with_cc(&cc))
                .is_some()
        };
        assert!(matches(50, 64), "both gates open at bounds");
        assert!(!matches(5, 64), "locc gate closed");
        assert!(!matches(50, 101), "on_cc trigger closed");
    }

    #[test]
    fn round_robin_selection_is_deterministic_and_cycles() {
        let text = "<group>key=36 seq_length=3\n\
                    <region>seq_position=1 sample=k1.wav\n\
                    <region>seq_position=2 sample=k2.wav\n\
                    <region>seq_position=3 sample=k3.wav";
        let instrument = parse_text(text, &Default::default()).expect("parses");
        assert_eq!(instrument.len(), 3);
        let pick = |occurrence: u64| {
            instrument
                .region_for_with(RegionQuery::new(36, 100).with_occurrence(occurrence))
                .map(|region| region.sample.to_string())
        };
        assert_eq!(pick(0).as_deref(), Some("k1.wav"));
        assert_eq!(pick(1).as_deref(), Some("k2.wav"));
        assert_eq!(pick(2).as_deref(), Some("k3.wav"));
        assert_eq!(pick(3).as_deref(), Some("k1.wav"));
    }

    #[test]
    fn keyswitch_gate_requires_state() {
        let instrument =
            parse_text("<region>sample=a.wav sw_last=36", &Default::default()).expect("parses");
        assert!(instrument.region_for(60, 100).is_none());
        let down = |_key: u8| true;
        assert!(
            instrument
                .region_for_with(RegionQuery::new(60, 100).with_keyswitch(36, &down))
                .is_some()
        );
        let down_other = |_key: u8| true;
        assert!(
            instrument
                .region_for_with(RegionQuery::new(60, 100).with_keyswitch(40, &down_other))
                .is_none()
        );
    }

    #[test]
    fn sw_default_makes_the_power_on_keyswitch_select_a_region() {
        // 规范正文（<https://sfzformat.com/opcodes/sw_default/>）："Without `sw_default`,
        // this instrument would be silent until a keyswitch is manually used"。查询没有提供
        // `last_keyswitch` 就是那个「还没有手动用过 keyswitch」的时刻。
        let instrument = parse_text(
            "<global>sw_lokey=36 sw_hikey=40 sw_default=36\n\
             <region>sw_last=36 sample=picked.wav\n\
             <region>sw_last=38 sample=triangle.wav\n",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 2);
        assert_eq!(instrument.regions()[0].sw_default, Some(36));
        assert_eq!(instrument.regions()[1].sw_default, Some(36), "global 继承");
        let picked = instrument
            .region_for(60, 100)
            .expect("the power-on default sw_last=36 must be selected without any state");
        assert_eq!(picked.sample, "picked.wav");
        // 对照：同一份文本去掉 `sw_default` 后开机是静音的（既有口径，见上一条判据）。
        let silent = parse_text(
            "<global>sw_lokey=36 sw_hikey=40\n\
             <region>sw_last=36 sample=picked.wav\n\
             <region>sw_last=38 sample=triangle.wav\n",
            &Default::default(),
        )
        .expect("parses");
        assert!(silent.region_for(60, 100).is_none());
    }

    #[test]
    fn an_explicit_keyswitch_overrides_the_power_on_default() {
        let instrument = parse_text(
            "<global>sw_default=36\n\
             <region>sw_last=36 sample=picked.wav\n\
             <region>sw_last=38 sample=triangle.wav\n",
            &Default::default(),
        )
        .expect("parses");
        let down = |_key: u8| true;
        let triangle = instrument
            .region_for_with(RegionQuery::new(60, 100).with_keyswitch(38, &down))
            .expect("an explicit sw_last=38 must beat the sw_default=36");
        assert_eq!(triangle.sample, "triangle.wav");
        // 显式值落在两个 region 之外 ⇒ 谁都不匹配（`sw_default` 不得再补位）。
        let down_other = |_key: u8| true;
        assert!(
            instrument
                .region_for_with(RegionQuery::new(60, 100).with_keyswitch(40, &down_other))
                .is_none()
        );
    }

    #[test]
    fn sw_default_follows_the_four_level_scope_chain() {
        let instrument = parse_text(
            "<global>sw_default=36\n\
             <master>sw_default=38\n\
             <group>sw_default=40\n\
             <region>sw_last=40 sample=a.wav\n\
             <region>sw_default=42 sw_last=42 sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            instrument.regions()[0].sw_default,
            Some(40),
            "group beats master"
        );
        assert_eq!(
            instrument.regions()[1].sw_default,
            Some(42),
            "region beats group"
        );
        assert_eq!(
            instrument.region_for(60, 100).map(|r| r.sample.to_string()),
            Some("a.wav".to_string())
        );
    }

    #[test]
    fn sw_default_reads_note_names_like_sw_last() {
        // 登记语料的真实形态：`assets/samples/salamander-grand/Salamander Grand Piano V3.sfz`
        // 写 `sw_default=$NATURAL`，而 `$NATURAL` 定义为 `C0`（IPN 下 C0 = 12）。
        let instrument = parse_text(
            "#define $NATURAL C0\n\
             <region>sw_last=$NATURAL sw_default=$NATURAL sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.regions()[0].sw_last, Some(12));
        assert_eq!(instrument.regions()[0].sw_default, Some(12));
        assert!(instrument.region_for(60, 100).is_some());
        // 字面音名走的是同一条 `as_note` 路径。
        let literal = parse_text(
            "<region>sw_last=C0 sw_default=C0 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(literal.regions()[0].sw_default, Some(12));
    }

    #[test]
    fn octave_offset_shifts_a_written_note_name_key() {
        // 任务单口径（Wang 2026-11-17 裁决的阶段 1）：`octave_offset=1` 时
        // `key=c3`（IPN 解析为 48）归约后落在 60。
        let instrument = parse_text(
            "<control>octave_offset=1\n\
             <region>key=c3 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(region.lokey, 60);
        assert_eq!(region.hikey, 60);
        assert_eq!(region.pitch_keycenter, 60);
        assert!(instrument.region_for(60, 100).is_some());
        assert!(instrument.region_for(48, 100).is_none());
    }

    #[test]
    fn octave_offset_shifts_numeric_keys_too() {
        // 规范结论：移位作用于整份文件的音高坐标，数字与音名一视同仁 ——
        // 同一音高在文件里混写 `key=48` 与 `key=c3`，移位后必须仍相等。
        let instrument = parse_text(
            "<control>octave_offset=1\n\
             <region>key=48 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.regions()[0].lokey, 60);
        assert_eq!(instrument.regions()[0].pitch_keycenter, 60);
    }

    #[test]
    fn note_offset_shifts_by_semitones_and_combines_with_octave_offset() {
        let by_semitones = parse_text(
            "<control>note_offset=-3\n\
             <region>key=c4 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(by_semitones.regions()[0].lokey, 57);
        assert_eq!(by_semitones.regions()[0].pitch_keycenter, 57);

        let combined = parse_text(
            "<control>note_offset=2 octave_offset=1\n\
             <region>key=48 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(combined.regions()[0].lokey, 62);
    }

    #[test]
    fn without_offsets_note_names_parse_exactly_as_before() {
        // 缺省 0 ⇒ 逐位不变：没有 `<control>` 移位声明时 `key=c3` 仍落在 48。
        let instrument =
            parse_text("<region>key=c3 sample=a.wav", &Default::default()).expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(region.lokey, 48);
        assert_eq!(region.hikey, 48);
        assert_eq!(region.pitch_keycenter, 48);
        assert!(instrument.region_for(48, 100).is_some());
        assert!(instrument.region_for(60, 100).is_none());
    }

    #[test]
    fn an_explicit_pitch_keycenter_still_wins_under_an_offset() {
        // 优先级不变：显式 `pitch_keycenter` 胜过 `key` 推导；两者各自移位。
        let instrument = parse_text(
            "<control>octave_offset=1\n\
             <region>key=c3 pitch_keycenter=c4 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(region.lokey, 60);
        assert_eq!(region.hikey, 60);
        assert_eq!(region.pitch_keycenter, 72);
    }

    #[test]
    fn defaults_are_not_shifted_only_written_values_are() {
        // 只写键区间、不写 `key`/`pitch_keycenter`：区间移位，缺省中心 60 不移位。
        let instrument = parse_text(
            "<control>octave_offset=1\n\
             <region>lokey=c3 hikey=c4 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(region.lokey, 60);
        assert_eq!(region.hikey, 72);
        assert_eq!(region.pitch_keycenter, 60);
    }

    #[test]
    fn offsets_shift_keyswitch_keys_and_the_filter_keycenter() {
        let instrument = parse_text(
            "<control>octave_offset=1\n\
             <region>sw_last=c0 sw_lokey=c0 sw_hikey=c1 fil_keycenter=e3 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(region.sw_last, Some(24));
        assert_eq!(region.sw_lokey, 24);
        assert_eq!(region.sw_hikey, 36);
        assert_eq!(region.fil_keycenter, 64);
    }

    #[test]
    fn the_minus_one_sentinel_is_not_shifted() {
        // `key=-1` / `lokey=-1` 是「无键」哨兵，不是音高：移位不得把它变成真实键。
        let instrument = parse_text(
            "<control>octave_offset=1\n\
             <region>key=-1 sample=a.wav\n\
             <region>lokey=-1 hikey=-1 sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        assert!(!instrument.regions()[0].trigger_by_note);
        assert_eq!(instrument.regions()[1].lokey, -1);
        assert_eq!(instrument.regions()[1].hikey, -1);
    }

    #[test]
    fn a_later_control_header_resets_the_offsets() {
        // 位置语义（与 `default_path` 同口径）：新的 `<control>` 段重置移位，
        // 只作用于其后归约的 region。
        let instrument = parse_text(
            "<control>octave_offset=1\n\
             <region>key=c3 sample=a.wav\n\
             <control>\n\
             <region>key=c3 sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.regions()[0].lokey, 60);
        assert_eq!(instrument.regions()[1].lokey, 48);
    }

    #[test]
    fn offset_values_may_come_from_a_define() {
        // 取值先过宏展开、再做类型化校验：`#define` 可以给这两个 opcode 供值。
        let instrument = parse_text(
            "#define $OCT 1\n\
             <control>octave_offset=$OCT\n\
             <region>key=c3 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.regions()[0].lokey, 60);
    }

    #[test]
    fn out_of_range_or_non_integer_offsets_are_loud_errors() {
        let too_far = parse_text(
            "<control>note_offset=128\n<region>key=c3 sample=a.wav",
            &Default::default(),
        );
        assert!(
            matches!(too_far, Err(SfzError::IntegerOutOfRange { .. })),
            "got {too_far:?}"
        );
        let too_many_octaves = parse_text(
            "<control>octave_offset=11\n<region>key=c3 sample=a.wav",
            &Default::default(),
        );
        assert!(
            matches!(too_many_octaves, Err(SfzError::IntegerOutOfRange { .. })),
            "got {too_many_octaves:?}"
        );
        let not_a_number = parse_text(
            "<control>note_offset=abc\n<region>key=c3 sample=a.wav",
            &Default::default(),
        );
        assert!(
            matches!(not_a_number, Err(SfzError::InvalidInteger { .. })),
            "got {not_a_number:?}"
        );
    }

    // ------------------------------------------------------------------
    // ⭐ 阶段 2 的三个小口子（§14.4.4 的 S1）：外部移位入参 / 拼写出处 /
    // (a) 生效值访问器。
    // ------------------------------------------------------------------

    #[test]
    fn external_shift_adds_to_the_file_declared_shift() {
        // 合成公式（§14.4 总形状）：总移位 = (a) + 外部移位。
        // `key=c3` = 48，(a) = octave_offset 1 ⇒ +12，外部 +12 ⇒ 落在 72；
        // `declared_note_shift` 只记 (a) 那一份（12），⛔ 不含外部移位。
        let instrument = parse_text_with_external_shift(
            "<control>octave_offset=1\n\
             <region>key=c3 sample=a.wav",
            &Default::default(),
            12,
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(region.lokey, 72);
        assert_eq!(region.hikey, 72);
        assert_eq!(region.pitch_keycenter, 72);
        assert_eq!(region.declared_note_shift, 12);
    }

    #[test]
    fn external_shift_alone_shifts_written_values_but_not_defaults() {
        // 外部移位走阶段 1 的同一组助手 ⇒ 同一条口径：只移写出的值，
        // 缺省 `pitch_keycenter=60` 不移；文件没声明 (a) ⇒ 逐 region 记 0。
        let instrument = parse_text_with_external_shift(
            "<region>key=c3 sample=a.wav\n\
             <region>lokey=c3 hikey=c4 sample=b.wav",
            &Default::default(),
            -12,
        )
        .expect("parses");
        assert_eq!(instrument.regions()[0].lokey, 36);
        assert_eq!(instrument.regions()[0].pitch_keycenter, 36);
        assert_eq!(instrument.regions()[0].declared_note_shift, 0);
        assert_eq!(instrument.regions()[1].lokey, 36);
        assert_eq!(instrument.regions()[1].hikey, 48);
        assert_eq!(instrument.regions()[1].pitch_keycenter, 60);
        assert_eq!(instrument.regions()[1].declared_note_shift, 0);
    }

    #[test]
    fn external_shift_zero_is_bit_identical_to_plain_parse() {
        // 入参缺省 0 的保命不变量：与 `parse_text` 逐位相同（含新字段）。
        let text = "<control>note_offset=2\n\
                    <region>key=c3 pitch_keycenter=e3 sample=a.wav\n\
                    <region>key=48 sample=b.wav";
        let plain = parse_text(text, &Default::default()).expect("parses");
        let shifted = parse_text_with_external_shift(text, &Default::default(), 0).expect("parses");
        assert_eq!(plain.regions(), shifted.regions());
    }

    #[test]
    fn keycenter_spelling_follows_the_winning_value() {
        // 出处与取值同源：显式 `pitch_keycenter` 优先，否则 `key`，都没写 ⇒ 缺省。
        let from_key_name =
            parse_text("<region>key=c3 sample=a.wav", &Default::default()).expect("parses");
        assert_eq!(
            from_key_name.regions()[0].pitch_keycenter_spelling,
            KeycenterSpelling::NoteName
        );
        let from_key_number =
            parse_text("<region>key=48 sample=a.wav", &Default::default()).expect("parses");
        assert_eq!(
            from_key_number.regions()[0].pitch_keycenter_spelling,
            KeycenterSpelling::Numeric
        );
        // 显式中心是数字、`key` 是音名 ⇒ 出处取显式中心（数字）。
        let explicit_number_wins = parse_text(
            "<region>key=c3 pitch_keycenter=64 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            explicit_number_wins.regions()[0].pitch_keycenter_spelling,
            KeycenterSpelling::Numeric
        );
        // 显式中心是音名、`key` 是数字 ⇒ 出处取显式中心（音名）。
        let explicit_name_wins = parse_text(
            "<region>key=48 pitch_keycenter=e3 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            explicit_name_wins.regions()[0].pitch_keycenter_spelling,
            KeycenterSpelling::NoteName
        );
        // 继承链上的写法同样算数（group 级音名 `key`）。
        let from_group =
            parse_text("<group>key=g2\n<region>sample=a.wav", &Default::default()).expect("parses");
        assert_eq!(
            from_group.regions()[0].pitch_keycenter_spelling,
            KeycenterSpelling::NoteName
        );
        // 只写键区间、不写 `key`/中心 ⇒ 缺省。
        let defaulted = parse_text(
            "<region>lokey=40 hikey=50 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            defaulted.regions()[0].pitch_keycenter_spelling,
            KeycenterSpelling::Default
        );
        assert_eq!(defaulted.regions()[0].pitch_keycenter, 60);
    }

    #[test]
    fn declared_note_shifts_reports_per_region_attribution() {
        // 位置语义：第一段 `<control>` 的 (a) 只归属其后的 region；新段重置后
        // 第二条 region 的 (a) = 0 ⇒ 访问器只产出第一条。
        let instrument = parse_text(
            "<control>octave_offset=1\n\
             <region>key=c3 sample=a.wav\n\
             <control>\n\
             <region>key=c3 sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        let declared: Vec<(usize, i32)> = instrument.declared_note_shifts().collect();
        assert_eq!(declared, vec![(0, 12)]);
        // 没有任何声明时访问器为空（回执据此不写 (a) 报告行）。
        let plain = parse_text("<region>key=c3 sample=a.wav", &Default::default()).expect("parses");
        assert_eq!(plain.declared_note_shifts().count(), 0);
    }

    #[test]
    fn an_absent_sw_default_is_not_the_same_as_an_explicit_zero() {
        // 「没说」与「显式要求 0」必须可区分：`sw_last=0` 的 region 在开机时**不**匹配。
        let absent =
            parse_text("<region>sample=a.wav sw_last=0", &Default::default()).expect("parses");
        assert_eq!(absent.regions()[0].sw_default, None);
        assert!(absent.region_for(60, 100).is_none());

        let explicit = parse_text(
            "<region>sample=a.wav sw_last=0 sw_default=0",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(explicit.regions()[0].sw_default, Some(0));
        assert!(explicit.region_for(60, 100).is_some());
    }

    #[test]
    fn a_lone_sw_default_is_not_a_keyswitch_gate() {
        // `sw_default` 只给 `sw_last` 提供缺省值，本身不是门控。
        let instrument =
            parse_text("<region>sample=a.wav sw_default=36", &Default::default()).expect("parses");
        assert!(!instrument.regions()[0].has_keyswitch_gate());
        assert!(instrument.region_for(60, 100).is_some());
    }

    #[test]
    fn sw_down_and_sw_up_gate_on_the_held_keys() {
        // `sw_down` ＝「要求**按下**的 keyswitch」、`sw_up` ＝「要求**未按下**的 keyswitch」
        // （两字段的文档注释）。本 crate 的 keyswitch 判据此前只读过 `sw_last`，
        // 这两个字段**从未**被任何判据碰过 ⇒ 三个单点改写（`sw_down` 取反、`sw_up` 取反、
        // 以及 `query.keys_down` 缺失时的严格策略只覆盖 `sw_down`）都全绿。
        let instrument = parse_text(
            "<region>sample=a.wav key=60 sw_down=36\n\
             <region>sample=b.wav key=62 sw_up=36",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.regions()[0].sw_down, Some(36));
        assert_eq!(instrument.regions()[1].sw_up, Some(36));

        // 没有 keys-down 状态 ⇒ 严格策略：两道门控都算「未接线」，两个 region 都不选。
        assert!(instrument.region_for(60, 100).is_none());
        assert!(instrument.region_for(62, 100).is_none());

        let held = |key: u8| key == 36;
        let released = |_key: u8| false;
        let held_query = |note: u8| RegionQuery::new(note, 100).with_keyswitch(0, &held);
        let released_query = |note: u8| RegionQuery::new(note, 100).with_keyswitch(0, &released);
        assert!(
            instrument.region_for_with(held_query(60)).is_some(),
            "sw_down=36 matches while 36 is held"
        );
        assert!(
            instrument.region_for_with(held_query(62)).is_none(),
            "sw_up=36 must not match while 36 is held"
        );
        assert!(
            instrument.region_for_with(released_query(60)).is_none(),
            "sw_down=36 must not match while 36 is released"
        );
        assert!(
            instrument.region_for_with(released_query(62)).is_some(),
            "sw_up=36 matches while 36 is released"
        );
    }

    #[test]
    fn sw_default_outside_zero_to_127_is_an_explicit_error() {
        // 表格行 Range = 0 to 127（<https://sfzformat.com/opcodes/sw_default/>）：越界是
        // 明确 Err，不静默钳位（`sample` 必须存在，否则 region 在读到该 opcode 前就被丢弃）。
        let error = parse_text("<region>sample=a.wav sw_default=128", &Default::default())
            .expect_err("128 is outside 0 to 127");
        assert!(
            matches!(
                &error,
                SfzError::IntegerOutOfRange { opcode, value, min, max, .. }
                    if opcode == "sw_default" && *value == 128 && *min == 0 && *max == 127
            ),
            "unexpected error: {error:?}"
        );
        // 非音符文本走 `InvalidNote`（与 `sw_last` 同一条 `as_note` 路径）。
        let error = parse_text(
            "<region>sample=a.wav sw_default=notakey",
            &Default::default(),
        )
        .expect_err("notakey is not a note");
        assert!(
            matches!(&error, SfzError::InvalidNote { opcode, .. } if opcode == "sw_default"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn a_region_without_any_label_has_an_empty_label_set() {
        // 规范表里这一族的 Default 列全是 N/A ⇒「没说」= `None` / 空表。
        let instrument = parse_text("<region>sample=a.wav", &Default::default()).expect("parses");
        let labels = &instrument.regions()[0].labels;
        assert!(labels.is_empty());
        assert_eq!(labels.scope_label(), None);
        assert_eq!(labels.keyswitch_label, None);
        assert_eq!(labels.cc_label_count(), 0);
        assert!(instrument.cc_labels().is_empty());
        assert_eq!(instrument.keyswitch_label(None), None);
    }

    #[test]
    fn sw_label_is_inherited_from_the_group_like_sw_last() {
        // 登记语料的形态：`assets/samples/vcsl/` 把 `sw_last` 与 `sw_label` 一起写在
        // `<group>` 段，`<region>` 只带 `sample`。
        let instrument = parse_text(
            "<group>sw_last=93 sw_label=Bowed\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            instrument.regions()[0].labels.keyswitch_label.as_deref(),
            Some("Bowed")
        );
    }

    #[test]
    fn sw_label_keeps_spaces_and_punctuation_verbatim() {
        // 登记语料里的真实取值：`A - F#m`（含空格与 `#`）、`4'+8'`（含撇号）、
        // `Loud Pedal`（同一行后面还跟着别的 opcode 时的切分边界）。
        let instrument = parse_text(
            "<region>sample=a.wav sw_label=A - F#m\n\
             <region>sample=b.wav sw_label=4'+8'\n\
             <region>sample=c.wav sw_label=Loud Pedal key=36",
            &Default::default(),
        )
        .expect("parses");
        let regions = instrument.regions();
        assert_eq!(
            regions[0].labels.keyswitch_label.as_deref(),
            Some("A - F#m")
        );
        assert_eq!(regions[1].labels.keyswitch_label.as_deref(), Some("4'+8'"));
        assert_eq!(
            regions[2].labels.keyswitch_label.as_deref(),
            Some("Loud Pedal")
        );
        // 「一行多 opcode」的切分没有把后面的 `key=36` 吃进取值。
        assert_eq!(regions[2].lokey, 36);
        assert_eq!(regions[2].hikey, 36);
    }

    #[test]
    fn a_label_without_macro_substitution_borrows_the_source_buffer() {
        // 零拷贝契约：无 `$VAR` 时必须是 `Cow::Borrowed`。
        let instrument = parse_text(
            "<region>sample=a.wav sw_label=Loud Pedal group_label=Edge label_cc7=Volume",
            &Default::default(),
        )
        .expect("parses");
        let labels = &instrument.regions()[0].labels;
        assert!(matches!(
            labels.keyswitch_label,
            Some(Cow::Borrowed("Loud Pedal"))
        ));
        assert!(matches!(labels.group_label, Some(Cow::Borrowed("Edge"))));
        assert!(matches!(
            labels.cc_labels.get(&7),
            Some(Cow::Borrowed("Volume"))
        ));
    }

    #[test]
    fn a_label_with_macro_substitution_is_owned_and_still_exact() {
        // 宏替换后那一行降级为 `Cow::Owned`，取值仍是替换后的文本（与 `sample` 同口径）。
        let instrument = parse_text(
            "#define $ART marcato\n<region>sample=a.wav sw_label=$ART",
            &Default::default(),
        )
        .expect("parses");
        let labels = &instrument.regions()[0].labels;
        assert!(matches!(labels.keyswitch_label, Some(Cow::Owned(_))));
        assert_eq!(labels.keyswitch_label.as_deref(), Some("marcato"));
    }

    #[test]
    fn the_four_scope_labels_are_read_along_the_four_level_chain() {
        let instrument = parse_text(
            "<global>global_label=G\n\
             <master>master_label=M\n\
             <group>group_label=Grp\n\
             <region>sample=a.wav region_label=R\n\
             <region>sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        let regions = instrument.regions();
        assert_eq!(regions[0].labels.global_label.as_deref(), Some("G"));
        assert_eq!(regions[0].labels.master_label.as_deref(), Some("M"));
        assert_eq!(regions[0].labels.group_label.as_deref(), Some("Grp"));
        assert_eq!(regions[0].labels.region_label.as_deref(), Some("R"));
        // 生效标签取最具体的一个（工程裁决第 2 条，见 `crate::label`）。
        assert_eq!(regions[0].labels.scope_label(), Some("R"));
        // 第二个 region 没有自己的 `region_label`，退回 group 的。
        assert_eq!(regions[1].labels.region_label, None);
        assert_eq!(regions[1].labels.scope_label(), Some("Grp"));
    }

    #[test]
    fn control_scope_cc_labels_are_file_level_and_not_regions() {
        // 登记语料里 `label_ccN` 的 1672 处出现全部在 `<control>` 段。
        let instrument = parse_text(
            "<control>label_cc7=Volume label_cc400=Limiter thresh\n\
             <region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            instrument.cc_labels().get(&7).map(Cow::as_ref),
            Some("Volume")
        );
        assert_eq!(
            instrument.cc_labels().get(&400).map(Cow::as_ref),
            Some("Limiter thresh")
        );
        // `<control>` 不是继承链的一环：region 上不重复出现这些标签。
        assert!(instrument.regions()[0].labels.cc_labels.is_empty());
    }

    #[test]
    fn a_repeated_control_cc_label_keeps_the_last_value() {
        // `Instrument::cc_labels` 的文档写「同一下标后者覆盖前者」（与 `set_ccN` 同一条
        // 口径）。既有判据只给过**不同**下标 ⇒ 把 `insert` 写成
        // `entry(..).or_insert(..)`（先者胜）也全绿。
        let instrument = parse_text(
            "<control>label_cc7=Volume\n\
             <control>label_cc7=Master volume\n\
             <region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            instrument.cc_labels().get(&7).map(Cow::as_ref),
            Some("Master volume")
        );
        assert_eq!(instrument.cc_labels().len(), 1, "one CC, one entry");
        // 非空证明：先写的那个值必须确实进了同一张表的候选集。
        assert_ne!(
            instrument.cc_labels().get(&7).map(Cow::as_ref),
            Some("Volume")
        );
    }

    #[test]
    fn control_scope_set_cc_defaults_are_file_level_and_not_regions() {
        // 登记语料里 `set_ccN` 的 1137 处出现全部在 `<control>` 段（见 `crate::control`）。
        // `set_cc400=63` 与 `label_cc400` 出现在同样 19 个文件里
        // （`assets/samples/karoryfer-big-rusty-drums/`），因此用它做对照。
        let instrument = parse_text(
            "<control>set_cc7=100 set_cc101=0 set_cc400=63\n\
             <region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.cc_default(7), Some(100));
        assert_eq!(instrument.cc_default(101), Some(0));
        assert_eq!(instrument.cc_default(400), Some(63));
        assert_eq!(instrument.cc_default(8), None);
        assert_eq!(instrument.cc_defaults().len(), 3);
        // 确定性：表的迭代顺序由 CC 下标唯一确定（BTreeMap），不是文件出现顺序。
        let cc_keys: Vec<u16> = instrument.cc_defaults().keys().copied().collect();
        assert_eq!(cc_keys, vec![7, 101, 400]);
        // ⭐ R183 判据内红臂：把期望值**改坏** ⇒ 同一个比较必须拒绝。
        assert_ne!(
            cc_keys,
            vec![7, 101, 401],
            "red arm: a mutated expectation must be rejected"
        );
        assert_ne!(
            cc_keys,
            vec![7, 101],
            "red arm: a shortened expectation must be rejected"
        );
        // `<control>` 不是继承链的一环：region 上不带初值，region 选择也不看它。
        assert_eq!(instrument.regions().len(), 1);
        assert_eq!(
            instrument.region_for(60, 100).map(|r| r.sample.as_ref()),
            Some("a.wav")
        );
    }

    #[test]
    fn set_cc_defaults_need_the_control_header_and_the_last_value_wins() {
        // 只认 `<control>`（规范："Used under the ‹control› header."）。
        let region_only =
            parse_text("<region>sample=a.wav set_cc7=100", &Default::default()).expect("parses");
        assert!(region_only.cc_defaults().is_empty());
        // 同一文件里后写的胜出（与 `label_ccN` 同一条口径）；语料里没有两个
        // `<control>` 段的文件，因此这条是纯工程裁决。
        let twice = parse_text(
            "<control>set_cc7=1\n<region>sample=a.wav\n<control>set_cc7=2",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(twice.cc_default(7), Some(2));
        assert_eq!(twice.cc_defaults().len(), 1);
        // `set_cc` 系列里名字不成形的仍按未知 opcode 忽略（不误报）。
        let malformed = parse_text(
            "<control>set_cc=1 set_ccX=2 set_cc7x=3\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert!(malformed.cc_defaults().is_empty());
    }

    #[test]
    fn a_decimal_master_tune_seed_reaches_cc_defaults() {
        // Virtuosity Drums 的真实形状（`01-basic-kit.sfz`）：`<control>` 用
        // `set_cc90=63.5` 给主调音旋钮播种，`<global>` 以 `tune_cc90=1200` +
        // `tune_curvecc90=1`（双极）消费它。种子被丢弃时 CC 落 0、双极曲线给
        // −1200 音分，全库低一个八度（2026-11-18 耳验/审计定位，见
        // `crate::control` 裁决第 2 条修订段）。修订后种子必须是 64（中点）。
        let instrument = parse_text(
            "<control>set_cc90=63.5\n<global>tune_cc90=1200 tune_curvecc90=1\n\
             <group>key=36\n<region>sample=kick.wav lovel=96 hivel=127",
            &Default::default(),
        )
        .expect("the kit shape must parse");
        assert_eq!(instrument.cc_default(90), Some(64));
        assert!(
            instrument.warnings().is_empty(),
            "no warning expected: {:?}",
            instrument.warnings()
        );
    }

    #[test]
    fn an_out_of_range_set_cc_value_is_an_explicit_error() {
        // **整数越界**是明确 Err（规范表格 Range = `0 to 127`）；登记语料里出现 0 次。
        let error = parse_text(
            "<control>set_cc7=128\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect_err("128 is above the specification table range");
        assert!(
            matches!(
                &error,
                SfzError::IntegerOutOfRange { line: 1, opcode, value: 128, min: 0, max: 127 }
                    if opcode == "set_cc7"
            ),
            "{error:?}"
        );
        // **小数取值**（登记语料里 42 处 `63.5`、10 个文件）按 `round` 取整为种子
        // （2026-11-18 修订，见 `crate::control` 工程裁决第 2 条的修订段）：作者用
        // `63.5` 表示 7 位域精确中点，丢弃它会让双极 `tune_ccN` 在种子 0 处把
        // 整库拉低至多 2400 音分。修订后无告警、种子为 64。
        let rounded = parse_text(
            "<control>set_cc7=63.5 set_cc8=64\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("a decimal value must not make the whole file unloadable");
        assert_eq!(rounded.cc_default(7), Some(64));
        assert_eq!(rounded.cc_default(8), Some(64));
        assert!(
            rounded.warnings().is_empty(),
            "a decimal seed must not warn: {:?}",
            rounded.warnings()
        );
        // **非数值取值**只丢弃那一条并告警，文件继续解析。
        let coerced = parse_text(
            "<control>set_cc7=abc set_cc8=64\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("a non-numeric value must not make the whole file unloadable");
        assert_eq!(coerced.cc_default(7), None);
        assert_eq!(coerced.cc_default(8), Some(64));
        assert!(
            matches!(
                coerced.warnings(),
                [Warning::MalformedSetCc { line: 1, opcode, value }]
                    if opcode == "set_cc7" && value == "abc"
            ),
            "{:?}",
            coerced.warnings()
        );
        // 下标越界（u16 容器界，与 `label_ccN` 同一域）仍是明确 Err。
        let index = parse_text(
            "<control>set_cc65536=1\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect_err("index is above the u16 container bound");
        assert!(
            matches!(
                &index,
                SfzError::IntegerOutOfRange {
                    line: 1,
                    value: 65536,
                    min: 0,
                    max: 65535,
                    ..
                }
            ),
            "{index:?}"
        );
    }

    #[test]
    fn set_cc_defaults_are_not_applied_by_this_crate() {
        // 交接契约：`set_ccN` 只是把初值交给调用方。本 crate **不**持有 CC 状态，
        // 因此没有 CC 探针时那条 `loccN` 门控仍旧不匹配 —— 免得把「文件声明了初值」
        // 误当成「门控已满足」。
        let instrument = parse_text(
            "<control>set_cc7=100\n\
             <region>sample=a.wav locc7=64 hicc7=127",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.cc_default(7), Some(100));
        assert!(instrument.region_for(60, 100).is_none());
        let zero = |_cc: u8| 0u8;
        assert!(
            instrument
                .region_for_with(RegionQuery::new(60, 100).with_cc(&zero))
                .is_none()
        );
        // 调用方自己按 `cc_defaults()` 初始化 CC 状态之后，门控才匹配。
        let initial = instrument.cc_default(7).expect("declared");
        let applied = move |_cc: u8| initial;
        assert!(
            instrument
                .region_for_with(RegionQuery::new(60, 100).with_cc(&applied))
                .is_some()
        );
    }

    #[test]
    fn region_scope_cc_labels_follow_the_inheritance_chain() {
        let instrument = parse_text(
            "<global>label_cc7=Global volume\n\
             <group>label_cc7=Group volume label_cc10=Pan\n\
             <region>sample=a.wav label_cc7=Region volume",
            &Default::default(),
        )
        .expect("parses");
        let labels = &instrument.regions()[0].labels;
        // 更具体的作用域覆盖更宽的（与 CC 门控同一条归约方式）。
        assert_eq!(labels.cc_label(7), Some("Region volume"));
        assert_eq!(labels.cc_label(10), Some("Pan"));
        assert_eq!(labels.cc_label_count(), 2);
    }

    #[test]
    fn an_out_of_container_cc_label_index_is_an_explicit_error() {
        // 上界是 u16 的容器界（`crate::label::MAX_CC_LABEL_INDEX`）；越界明确 Err，
        // 不静默丢弃。名字不像 `label_ccN` 的仍旧按未知 opcode 忽略。
        let error = parse_text("<region>sample=a.wav label_cc65536=x", &Default::default())
            .expect_err("65536 is above the u16 container bound");
        assert!(
            matches!(
                &error,
                SfzError::IntegerOutOfRange { opcode, value, min, max, .. }
                    if opcode == "label_cc65536" && *value == 65536 && *min == 0
                        && *max == i64::from(crate::label::MAX_CC_LABEL_INDEX)
            ),
            "unexpected error: {error:?}"
        );
        // 上界本身是合法的。
        let instrument = parse_text(
            "<control>label_cc65535=Top\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            instrument.cc_labels().get(&65535).map(Cow::as_ref),
            Some("Top")
        );
        // 不像 `label_ccN` 的名字仍旧被忽略（不是错误）。
        let instrument = parse_text(
            "<region>sample=a.wav label_cc=Empty label_ccX=Bad label_cc7x=Bad",
            &Default::default(),
        )
        .expect("parses");
        assert!(instrument.regions()[0].labels.cc_labels.is_empty());
    }

    #[test]
    fn an_overflowing_cc_label_index_reports_the_saturated_value() {
        // 名字已保证是全 ASCII 数字，因此 `parse::<u16>` 只有「超过 u16」这一种失败，
        // 错误载荷按 `i64` 饱和取值（更长的数字串仍能报出行号与 opcode 名）。
        // 上面那条判据只核对 65536 这个恰好可表示的值 ⇒ 把饱和值改成 0 也全绿。
        let error = parse_text(
            "<region>sample=a.wav label_cc99999999999999999999999=x",
            &Default::default(),
        )
        .expect_err("above the u16 container");
        assert!(
            matches!(
                &error,
                SfzError::IntegerOutOfRange { opcode, value, min: 0, max, .. }
                    if opcode == "label_cc99999999999999999999999"
                        && *value == i64::MAX
                        && *max == i64::from(crate::label::MAX_CC_LABEL_INDEX)
            ),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn keyswitch_label_reads_the_active_keyswitch_and_the_power_on_default() {
        // 与 <https://sfzformat.com/opcodes/sw_label/> 的示例结构一致：
        // `sw_default` 开机缺省 36，三个 region 各自 `sw_last` + `sw_label`。
        let instrument = parse_text(
            "<global>sw_lokey=36 sw_hikey=40 sw_default=36\n\
             <region>sw_last=36 sw_label=Sine lokey=41 sample=*sine\n\
             <region>sw_last=38 sw_label=Triangle lokey=41 sample=*triangle\n\
             <region>sw_last=40 sw_label=Saw lokey=41 sample=*saw",
            &Default::default(),
        )
        .expect("parses");
        // 从未按过任何 keyswitch ⇒ 走 `sw_default` 的开机缺省。
        assert_eq!(instrument.keyswitch_label(None), Some("Sine"));
        assert_eq!(instrument.keyswitch_label(Some(36)), Some("Sine"));
        assert_eq!(instrument.keyswitch_label(Some(38)), Some("Triangle"));
        assert_eq!(instrument.keyswitch_label(Some(40)), Some("Saw"));
        // 落在 keyswitch 音域之外的值没有对应 region。
        assert_eq!(instrument.keyswitch_label(Some(37)), None);
    }

    #[test]
    fn keyswitch_label_needs_sw_last_and_an_explicit_default() {
        // 只有 `sw_label` 而没有 `sw_last` 的 region 不参与：没有 keyswitch 就没有
        // 「选中的 keyswitch」。
        let instrument = parse_text("<region>sample=a.wav sw_label=Orphan", &Default::default())
            .expect("parses");
        assert_eq!(instrument.keyswitch_label(None), None);
        assert_eq!(instrument.keyswitch_label(Some(60)), None);

        // 有 `sw_last` 但没有 `sw_default` 时，`None` 不匹配任何 keyswitch。
        let instrument = parse_text(
            "<region>sample=a.wav sw_last=36 sw_label=Sine",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.keyswitch_label(None), None);
        assert_eq!(instrument.keyswitch_label(Some(36)), Some("Sine"));
    }

    #[test]
    fn keyswitch_label_is_deterministic_and_keeps_file_order() {
        // 同一 keyswitch 值被多个 region 声明时取**文件顺序的第一个**（ARCH-DET-001）。
        let source = "<region>sw_last=36 sw_label=First sample=a.wav\n\
                      <region>sw_last=36 sw_label=Second sample=b.wav";
        let first = parse_text(source, &Default::default()).expect("parses");
        let second = parse_text(source, &Default::default()).expect("parses");
        assert_eq!(first.keyswitch_label(Some(36)), Some("First"));
        assert_eq!(
            first.keyswitch_label(Some(36)),
            second.keyswitch_label(Some(36))
        );
    }

    #[test]
    fn labels_do_not_change_region_selection() {
        // 标签是纯元数据：加不加它们，**选中的 region** 与**可渲染描述**必须相同。
        // 判据比 `PlaybackSpec`（`Copy` + `PartialEq`，不含任何标签字段），
        // 不比 `Region`（标签是它的字段，本来就该不同）。
        // 两份源码的**行数相同**：`PlaybackSpec` 带 `source_line`，行号不同会让判据
        // 比出无关的差异。
        let plain = parse_text(
            "<control>\n\
             <group>sw_last=36 sw_default=36\n\
             <region>sample=a.wav\n<region>sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        let labelled = parse_text(
            "<control>label_cc7=Volume\n\
             <group>sw_last=36 sw_default=36 sw_label=Sine group_label=Edge\n\
             <region>sample=a.wav\n<region>sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        let rates = crate::playback::RenderRates::default();
        // 两个乐器都真的选中了一个 region（否则下面的相等是空绿）。
        let plain_play = plain
            .playback_for(RegionQuery::new(60, 100), rates)
            .expect("sw_default makes the keyswitch region selectable");
        let labelled_play = labelled
            .playback_for(RegionQuery::new(60, 100), rates)
            .expect("sw_default makes the keyswitch region selectable");
        assert_eq!(plain_play.region.sample, labelled_play.region.sample);
        assert_eq!(plain_play.spec, labelled_play.spec);
        // 标签确实进了 `Region`（否则这条判据没有对照物）。
        assert_eq!(
            labelled_play.region.labels.keyswitch_label.as_deref(),
            Some("Sine")
        );
        assert_eq!(plain_play.region.labels.keyswitch_label, None);
    }

    #[test]
    fn instrument_region_lookup_uses_key_range() {
        let instrument = Instrument::new(
            vec![region(60, 1, 1), region(62, 1, 1)],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            Vec::new(),
        );
        assert_eq!(instrument.region_for(60, 100).map(|r| r.lokey), Some(60));
        assert_eq!(instrument.region_for(62, 100).map(|r| r.lokey), Some(62));
        assert!(instrument.region_for(61, 100).is_none());
    }

    #[test]
    fn offset_end_and_direction_default_to_the_spec_values() {
        // 规范默认值：`offset` 0、`end` unspecified、`direction` forward。
        // 出处 <https://sfzformat.com/opcodes/offset/>、`.../end/`、`.../direction/`。
        let instrument = parse_text("<region>sample=a.wav", &Default::default()).expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(region.offset, 0);
        assert_eq!(region.end, SampleEnd::Unspecified);
        assert_eq!(region.direction, PlayDirection::Forward);
    }

    #[test]
    fn offset_end_and_direction_are_read_from_the_four_scope_chain() {
        let instrument = parse_text(
            "<global>offset=1 end=99\n\
             <master>direction=reverse\n\
             <group>offset=10\n\
             <region>sample=a.wav end=19",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(region.offset, 10, "group beats global");
        assert_eq!(region.end, SampleEnd::Inclusive(19), "region beats global");
        assert_eq!(region.direction, PlayDirection::Reverse, "master applies");
        // `direction` 的取值匹配大小写不敏感（与 `loop_mode` 同一条 `as_option` 路径）。
        let upper = parse_text(
            "<region>sample=a.wav direction=REVERSE",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(upper.regions()[0].direction, PlayDirection::Reverse);
    }

    #[test]
    fn end_minus_one_keeps_a_silent_region_that_still_triggers() {
        // 规范：`end=-1` 时采样不发声，但 region「is still triggered」，
        // 于是可以用 `group` / `off_by` 关掉别的 region。
        // <https://sfzformat.com/opcodes/end/>
        let instrument = parse_text(
            "<region>sample=silence.wav end=-1 group=3 off_by=4",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 1, "silent region must not be dropped");
        let region = &instrument.regions()[0];
        assert_eq!(region.end, SampleEnd::Silent);
        assert_eq!((region.group, region.off_by), (3, 4));
        assert!(
            instrument.region_for(60, 100).is_some(),
            "a silent region still triggers"
        );
    }

    #[test]
    fn out_of_range_offset_end_and_direction_are_err_not_panic() {
        // `end` 的文档化取值域是 `-1`（哨兵）加 `0..=4294967295`。
        assert!(matches!(
            parse_text("<region>sample=a.wav end=-2", &Default::default()),
            Err(SfzError::IntegerOutOfRange { .. })
        ));
        assert!(matches!(
            parse_text(
                "<region>sample=a.wav offset=4294967296",
                &Default::default()
            ),
            Err(SfzError::IntegerOutOfRange { .. })
        ));
        assert!(matches!(
            parse_text("<region>sample=a.wav end=abc", &Default::default()),
            Err(SfzError::InvalidInteger { .. })
        ));
        assert!(matches!(
            parse_text(
                "<region>sample=a.wav direction=sideways",
                &Default::default()
            ),
            Err(SfzError::InvalidOption { .. })
        ));
        // 上界本身必须被接受（规范 Range `0 to 4294967296`）。
        let max = parse_text(
            "<region>sample=a.wav offset=4294967295 end=4294967295",
            &Default::default(),
        )
        .expect("the documented upper bound is in range");
        assert_eq!(max.regions()[0].offset, u32::MAX);
        assert_eq!(max.regions()[0].end, SampleEnd::Inclusive(u32::MAX));
    }

    // -----------------------------------------------------------------------
    // `trigger`（<https://sfzformat.com/opcodes/trigger/>）
    // -----------------------------------------------------------------------

    #[test]
    fn trigger_defaults_to_attack_and_accepts_the_five_documented_values() {
        // 规范表：默认 `attack`，Options `attack, release, first, legato`（SFZ v1）
        // 加 `release_key`（SFZ v2）。五个取值逐一读回。
        let default = parse_text("<region>sample=a.wav", &Default::default()).expect("parses");
        assert_eq!(default.regions()[0].trigger, Trigger::Attack);

        for (text, expected) in [
            ("attack", Trigger::Attack),
            ("release", Trigger::Release),
            ("release_key", Trigger::ReleaseKey),
            ("first", Trigger::First),
            ("legato", Trigger::Legato),
            // 取值匹配大小写不敏感（与 `loop_mode` 同一条 `as_option` 路径）。
            ("RELEASE", Trigger::Release),
        ] {
            let source = format!("<region>sample=a.wav trigger={text}");
            let instrument = parse_text(&source, &Default::default()).expect("parses");
            assert_eq!(instrument.regions()[0].trigger, expected, "trigger={text}");
        }

        assert!(matches!(
            parse_text("<region>sample=a.wav trigger=sustain", &Default::default()),
            Err(SfzError::InvalidOption { .. })
        ));
    }

    #[test]
    fn trigger_is_read_from_the_four_scope_chain() {
        // 与其它 opcode 同一条 `region → group → master → global` 查找链：
        // region 覆盖 group，group 覆盖 master。
        let inherited = parse_text(
            "<master>trigger=release\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(inherited.regions()[0].trigger, Trigger::Release);

        let overridden = parse_text(
            "<global>trigger=release\n<group>trigger=legato\n\
             <region>sample=a.wav trigger=first",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(overridden.regions()[0].trigger, Trigger::First);
    }

    // -----------------------------------------------------------------------
    // `off_mode`（<https://sfzformat.com/opcodes/off_mode/>）
    // -----------------------------------------------------------------------

    #[test]
    fn off_mode_defaults_to_fast_and_accepts_the_three_corpus_values() {
        // 三个取值与缺省 `fast` 的出处是登记语料普查（`docs/ledger/sfz-core-notes.md`
        // 第 11 节）：normal 818 / fast 87 / time 4，合计 909 次，无集合外取值。
        let default = parse_text("<region>sample=a.wav", &Default::default()).expect("parses");
        assert_eq!(default.regions()[0].off_mode, OffMode::Fast);

        for (text, expected) in [
            ("fast", OffMode::Fast),
            ("normal", OffMode::Normal),
            ("time", OffMode::Time),
            // 取值匹配大小写不敏感（与 `trigger` / `loop_mode` 同一条 `as_option` 路径）。
            ("NORMAL", OffMode::Normal),
        ] {
            let source = format!("<region>sample=a.wav off_mode={text}");
            let instrument = parse_text(&source, &Default::default()).expect("parses");
            assert_eq!(
                instrument.regions()[0].off_mode,
                expected,
                "off_mode={text}"
            );
        }
    }

    #[test]
    fn an_out_of_set_off_mode_is_an_error_not_a_silent_default() {
        // 改动前：`off_mode` 根本不读，任意字面量都被静默忽略。
        // 改动后：集合外取值走 `as_option`，返回明确的 `Err` —— 不可信输入不许静默降级。
        for bad in ["slow", "0", "fastest"] {
            let source = format!("<region>sample=a.wav off_mode={bad}");
            assert!(
                matches!(
                    parse_text(&source, &Default::default()),
                    Err(SfzError::InvalidOption { .. })
                ),
                "off_mode={bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn the_off_mode_error_lists_exactly_the_option_table() {
        // `as_option` 的 `allowed` 载荷是给调用方的可读白名单。上面那条判据只核对
        // `InvalidOption` 这个变体，因此「白名单少写一项」不可观测（改 `ALLOWED` 时
        // 错误载荷跟着一起改，所以只核对载荷里那个字段是自证的）。这里把白名单与
        // 选项表做**机械**对照：两边的名字与顺序必须逐项相同。
        let listed: Vec<&str> = OffMode::ALLOWED.split(", ").collect();
        let table: Vec<&str> = OffMode::OPTIONS.iter().map(|(text, _)| *text).collect();
        assert_eq!(listed, table, "ALLOWED must mirror the option table");
        assert_eq!(OffMode::ALLOWED, "fast, normal, time");
        let error = parse_text("<region>sample=a.wav off_mode=slow", &Default::default())
            .expect_err("slow is not an option");
        assert!(
            matches!(
                &error,
                SfzError::InvalidOption { opcode, value, allowed, .. }
                    if opcode == "off_mode" && value == "slow" && *allowed == OffMode::ALLOWED
            ),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn off_mode_is_read_from_the_four_scope_chain() {
        // 与其它 opcode 同一条 `region → group → master → global` 查找链。
        let inherited = parse_text(
            "<master>off_mode=normal\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(inherited.regions()[0].off_mode, OffMode::Normal);

        let overridden = parse_text(
            "<global>off_mode=normal\n<group>off_mode=time\n\
             <region>sample=a.wav off_mode=fast",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(overridden.regions()[0].off_mode, OffMode::Fast);
    }

    #[test]
    fn off_mode_does_not_gate_region_selection() {
        // `off_mode` 只描述 note-off 之后怎么结束，**不**参与 region 选择：
        // 三个取值下 note-on 都选中同一个 region。
        for text in ["fast", "normal", "time"] {
            let source = format!("<region>sample=a.wav off_mode={text}");
            let instrument = parse_text(&source, &Default::default()).expect("parses");
            assert_eq!(instrument.len(), 1, "off_mode={text}");
            assert!(
                instrument.region_for(60, 100).is_some(),
                "off_mode={text} must not gate region selection"
            );
        }
    }

    #[test]
    fn off_mode_is_independent_of_the_one_shot_loop_override() {
        // `trigger=release` 把 `loop_mode` 覆盖成 `one_shot`；`off_mode` 是另一个 opcode，
        // 保持自己的取值（`one_shot` 说「不理会 note-off」，`off_mode` 说「note-off 后怎么结束」）。
        let instrument = parse_text(
            "<region>sample=a.wav trigger=release off_mode=normal",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(region.effective_loop_mode(), LoopMode::OneShot);
        assert_eq!(region.off_mode, OffMode::Normal);
    }

    // -----------------------------------------------------------------------
    // `off_time`（<https://sfzformat.com/opcodes/off_time/>）
    // -----------------------------------------------------------------------
    //
    // 观测方式：`assert_eq!` 直接比较 f32 值，**不**用 `abs() < eps` 容差比较 ——
    // 判目标字面量就是 f32 字面量本身，不需要放宽。`off_time` 只有两条产生路径
    // （解析期十进制字面量取最近 f32、缺省常量），没有超越函数参与，逐位确定。

    /// ⭐ **stage 19**：`off_curve` / `off_shape` 的解析 ＋ 缺省 ＋ 响亮拒绝。
    #[test]
    fn off_curve_and_off_shape_are_read_with_spec_defaults_and_loud_rejection() {
        // 缺省：两者都记 `None`（"没说"），生效值回退到规范缺省。
        let bare = parse_text("<region>sample=a.wav", &Default::default()).expect("parses");
        let region = &bare.regions()[0];
        assert_eq!(region.off_curve, None);
        assert_eq!(region.off_shape, None);
        assert_eq!(region.effective_off_curve(), 10);
        assert_eq!(region.effective_off_shape(), -10.3616);
        assert_ne!(region.effective_off_shape(), 0.0);

        // 显式取值：六个合法曲线族逐个回读。
        for text in ["-2", "-1", "0", "1", "2", "10"] {
            let source = format!("<region>sample=a.wav off_curve={text} off_shape=2.5");
            let instrument = parse_text(&source, &Default::default()).expect("parses");
            let region = &instrument.regions()[0];
            assert_eq!(
                region.off_curve,
                Some(text.parse::<i32>().unwrap()),
                "off_curve={text}"
            );
            assert_eq!(region.off_shape, Some(2.5));
            assert_eq!(region.effective_off_shape(), 2.5);
        }

        // 响亮拒绝：不在白名单里的整数 / 越界 / 非数字 / 非有限。
        for text in ["5", "11", "abc", "inf", "1.5"] {
            let source = format!("<region>sample=a.wav off_curve={text}");
            assert!(
                parse_text(&source, &Default::default()).is_err(),
                "off_curve={text} 必须响亮报错"
            );
        }
        // 同批数据里的合法样例必须被接受（⛔ 判据不是"整批都拒"）。
        assert!(
            parse_text("<region>sample=a.wav off_curve=-1", &Default::default()).is_ok(),
            "合法样例必须被接受"
        );
        println!("[stage19] off_curve/off_shape 解析判据：缺省 10 / -10.3616、六族合法、五类拒绝");
    }

    #[test]
    fn off_time_defaults_to_the_spec_value_and_is_not_folded_into_a_zero() {
        // 规范表格 Default = 0.006 秒（<https://sfzformat.com/opcodes/off_time/>）。
        // 缺省必须是「未给出」（`None`）+ 生效值 0.006，**不是** 0.0：
        // 0.0 会让 `off_mode=time` 变成"立刻切断"，与 fast 混淆。
        let default = parse_text("<region>sample=a.wav", &Default::default()).expect("parses");
        let region = &default.regions()[0];
        assert_eq!(region.off_time, None);
        assert_eq!(region.effective_off_time(), 0.006);
        assert_ne!(region.effective_off_time(), 0.0);

        // 扫描语料实测（1398 个登记 `.sfz` 里 `off_time=` 的取值分布，
        // 重复次数：0.05×8、0.5×2、0.25×2、0.2×2、0.4×1、0.3×1）都落在这个回退之上：
        // 没有一个取值是 0，因此把缺省读成 0.0 会让整批 region 静默变成立刻切断。
        let explicit =
            parse_text("<region>sample=a.wav off_time=0.0", &Default::default()).expect("parses");
        assert_eq!(explicit.regions()[0].off_time, Some(0.0));
        assert_eq!(
            explicit.regions()[0].effective_off_time(),
            0.0,
            "an explicit 0 must survive as 0 (it is not the same request as `unspecified`)"
        );
    }

    #[test]
    fn off_time_reads_every_distinct_value_found_in_the_registered_corpus() {
        // 出处：对 `git ls-files` 的 1398 个登记 `.sfz` 逐文件取
        // `off_time=<literal>`（探针命令见本票报告）；不同取值共 6 个，这里是全部 6 个。
        for text in ["0.05", "0.5", "0.25", "0.2", "0.4", "0.3"] {
            let source = format!("<region>sample=a.wav off_mode=time off_time={text}");
            let instrument = parse_text(&source, &Default::default()).expect("parses");
            let region = &instrument.regions()[0];
            let expected: f32 = text.parse().expect("literal parses as f32");
            assert_eq!(region.off_time, Some(expected), "off_time={text}");
            assert_eq!(region.effective_off_time(), expected, "off_time={text}");
        }
    }

    #[test]
    fn off_time_is_read_from_the_four_scope_chain() {
        // 与其它 opcode 同一条 `region → group → master → global` 查找链。
        let inherited = parse_text(
            "<master>off_time=0.25\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(inherited.regions()[0].off_time, Some(0.25));

        let overridden = parse_text(
            "<global>off_time=0.4\n<group>off_time=0.3\n\
             <region>sample=a.wav off_time=0.05",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(overridden.regions()[0].off_time, Some(0.05));
    }

    #[test]
    fn a_negative_off_time_is_an_error_not_a_silent_zero() {
        // 规范表格的 Range 为空，但时长取反没有定义：明确 `Err`，不静默钳位成 0。
        assert!(
            matches!(
                parse_text("<region>sample=a.wav off_time=-0.5", &Default::default()),
                Err(SfzError::InvalidDuration { value: -0.5, .. })
            ),
            "a negative off_time must be rejected"
        );
    }

    #[test]
    fn a_non_finite_or_non_numeric_off_time_is_an_error() {
        for bad in ["nan", "inf", "-inf", "abc", ""] {
            let source = format!("<region>sample=a.wav off_time={bad}");
            let outcome = parse_text(&source, &Default::default());
            assert!(
                matches!(
                    outcome,
                    Err(SfzError::NonFiniteFloat { .. } | SfzError::InvalidFloat { .. })
                ),
                "off_time={bad:?} must be an explicit error, got {outcome:?}"
            );
        }
    }

    // -----------------------------------------------------------------------
    // `note_polyphony` / `note_selfmask`（同音同时发声数限制）
    // -----------------------------------------------------------------------

    #[test]
    fn note_polyphony_defaults_to_unlimited_and_self_mask_on() {
        // 规范两页（<https://sfzformat.com/opcodes/note_polyphony/>、
        // <https://sfzformat.com/opcodes/note_selfmask/>）的 Default 列分别是 N/A 与 `on`：
        // 缺省必须读成「不限制」，而不是任何正数上限。
        let default = first_region("<region>sample=a.wav");
        assert_eq!(default.note_polyphony, NotePolyphony::UNLIMITED);
        assert_eq!(default.note_polyphony.limit, 0);
        assert!(default.note_polyphony.is_unlimited());
        assert!(default.note_polyphony.self_mask, "spec default is `on`");
        assert_eq!(NotePolyphony::default(), NotePolyphony::UNLIMITED);
    }

    #[test]
    fn note_polyphony_reads_every_distinct_value_found_in_the_registered_corpus() {
        // 出处：对 `git ls-files` 的 1398 个登记 `.sfz` 逐文件取
        // `note_polyphony=<literal>`（探针命令见本票报告）。取值只有 4 个，
        // 重复次数 0×26、3×23、6×20、1×18，合计 87；这里是全部 4 个。
        for (text, expected) in [("0", 0u32), ("1", 1), ("3", 3), ("6", 6)] {
            let source = format!("<region>sample=a.wav note_polyphony={text}");
            let instrument = parse_text(&source, &Default::default()).expect("parses");
            let policy = instrument.regions()[0].note_polyphony;
            assert_eq!(policy.limit, expected, "note_polyphony={text}");
            assert_eq!(
                policy.is_unlimited(),
                expected == 0,
                "note_polyphony={text}"
            );
            assert!(policy.self_mask, "no note_selfmask in this source");
        }
    }

    #[test]
    fn a_zero_note_polyphony_is_unlimited_not_zero_voices() {
        // 登记语料里 `note_polyphony=0` 出现 26 次，用法是复位：virtuosity-drums 的映射
        // 文件在 `<master>` 里写 0，随后对需要限制的段再写 6。若 0 意为「零个声部」，
        // 那些段将完全无声，因此本 crate 把 0 读成不限制（裁决写在 `NotePolyphony` 文档里）。
        let region = first_region("<region>sample=a.wav note_polyphony=0");
        assert!(region.note_polyphony.is_unlimited());
        assert_ne!(region.note_polyphony.limit, 1, "0 is not a one-voice limit");
    }

    #[test]
    fn note_selfmask_is_read_case_insensitively_and_rejects_other_values() {
        // 规范表格 Options = `on, off`、Default = `on`，Type = string。
        for (literal, expected) in [
            ("off", false),
            ("OFF", false),
            ("Off", false),
            ("on", true),
            ("ON", true),
        ] {
            let source = format!("<region>sample=a.wav note_polyphony=1 note_selfmask={literal}");
            let policy = first_region(&source).note_polyphony;
            assert_eq!(policy.self_mask, expected, "note_selfmask={literal}");
        }
        assert!(matches!(
            parse_text(
                "<region>sample=a.wav note_selfmask=maybe",
                &Default::default()
            ),
            Err(SfzError::InvalidOption { .. })
        ));
    }

    #[test]
    fn note_polyphony_is_read_from_the_four_scope_chain() {
        let inherited = parse_text(
            "<master>note_polyphony=6 note_selfmask=off\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(inherited.regions()[0].note_polyphony.limit, 6);
        assert!(!inherited.regions()[0].note_polyphony.self_mask);

        let group_wins = parse_text(
            "<global>note_polyphony=1\n<group>note_polyphony=6\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(group_wins.regions()[0].note_polyphony.limit, 6);

        let region_wins = parse_text(
            "<global>note_polyphony=1\n<master>note_polyphony=3\n<group>note_polyphony=6\n\
             <region>sample=a.wav note_polyphony=12",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(region_wins.regions()[0].note_polyphony.limit, 12);
    }

    #[test]
    fn a_negative_or_non_numeric_note_polyphony_is_an_error() {
        // 规范 Type = integer、Range 为空 ⇒ 按本 crate 对「无 Range 整数」的口径取
        // `0..=u32::MAX`（与 `group` / `off_by` 的 `read_u32` 同一条路径）。
        assert!(matches!(
            parse_text(
                "<region>sample=a.wav note_polyphony=-1",
                &Default::default()
            ),
            Err(SfzError::IntegerOutOfRange { value: -1, .. })
        ));
        assert!(matches!(
            parse_text(
                "<region>sample=a.wav note_polyphony=abc",
                &Default::default()
            ),
            Err(SfzError::InvalidInteger { .. })
        ));
        assert!(matches!(
            parse_text(
                "<region>sample=a.wav note_polyphony=4294967296",
                &Default::default()
            ),
            Err(SfzError::IntegerOutOfRange { .. })
        ));
    }

    #[test]
    fn note_polyphony_masks_like_the_spec_default_and_like_selfmask_off() {
        // 规范正文对 `note_polyphony=1` 的逐步规则：力度**不低**的新声部关掉在场声部，
        // 严格更低的力度不关掉更高的在场声部（新声部照常发声）。
        let on = NotePolyphony {
            limit: 1,
            self_mask: true,
        };
        assert!(on.masks(40, 100), "a louder note kills the quieter one");
        assert!(on.masks(100, 100), "an equal-velocity note also kills");
        assert!(
            !on.masks(101, 100),
            "a strictly quieter note does not kill a louder one"
        );
        // `note_selfmask=off`：同音高不分力度都可被结束。
        let off = NotePolyphony {
            limit: 1,
            self_mask: false,
        };
        assert!(off.masks(127, 0), "selfmask off ignores velocity");
        assert!(off.masks(0, 127));
    }

    #[test]
    fn bend_up_and_bend_down_default_to_the_spec_values() {
        // 规范表格（<https://sfzformat.com/opcodes/bend_up/>、
        // <https://sfzformat.com/opcodes/bend_down/>）的 Default 列分别是 200 与 -200。
        // 来源是字段声明，因此两个缺省必须**成对**出现在每一个没有写这两个 opcode 的 region 上。
        let default = parse_text("<region>sample=a.wav", &Default::default()).expect("parses");
        let region = &default.regions()[0];
        assert_eq!(region.bend_up, 200);
        assert_eq!(region.bend_down, -200);
        assert_eq!(region.bend_up, BEND_UP_DEFAULT_CENTS);
        assert_eq!(region.bend_down, BEND_DOWN_DEFAULT_CENTS);

        // 显式 0 是「弯音轮不改变音高」，与缺省 200 / -200 不是一回事：
        // 缺省轮子推到底会弯 200 音分，显式 0 则一个音分都不弯。
        let zero = parse_text(
            "<region>sample=a.wav bend_up=0 bend_down=0",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(zero.regions()[0].bend_up, 0);
        assert_eq!(zero.regions()[0].bend_down, 0);
        assert_eq!(zero.regions()[0].bend_cents(127), 0);
        assert_eq!(zero.regions()[0].bend_cents(0), 0);
    }

    #[test]
    fn bend_opcodes_read_every_distinct_value_found_in_the_registered_corpus() {
        // 出处：对 `git ls-files` 引入的 1398 个登记 `.sfz` 逐文件剥掉 `//` 注释后取
        // `bend_up=<literal>` / `bend_down=<literal>`（探针命令见本票报告）。
        // 两个 opcode 各出现 708 次（合计 1416 次赋值，71 个文件），不同取值共 13 个，
        // 这里是全部 13 个。注意 `bend_up=0` / `bend_down=0` 与 `bend_down=1200` 都在其中：
        // 前者要求「显式 0 ≠ 缺省」，后者要求「`bend_down` 不强制非正」。
        for (opcode, literals) in [
            ("bend_up", &["0", "300", "500", "1200", "2400"][..]),
            (
                "bend_down",
                &[
                    "-3600", "-2400", "-1200", "-700", "-500", "-400", "0", "1200",
                ][..],
            ),
        ] {
            // R93：`literals` 是**具名切片**，先钉住非空，避免整批真空通过。
            assert!(
                !literals.is_empty(),
                "the corpus slice for {opcode} must stay populated (R93)"
            );
            for literal in literals {
                let source = format!("<region>sample=a.wav {opcode}={literal}");
                let instrument = parse_text(&source, &Default::default()).expect("parses");
                let region = &instrument.regions()[0];
                let expected: i32 = literal.parse().expect("literal parses as i32");
                let parsed = if opcode == "bend_up" {
                    region.bend_up
                } else {
                    region.bend_down
                };
                assert_eq!(parsed, expected, "{opcode}={literal}");
            }
        }

        // 语料里两个 opcode 的极值（1200 / -3600）都落在规范 Range ±9600 之内，
        // 因此上面那条循环**不会**因为越界而失败 —— 这一点是测量结论，不是假设。
        let extremes = parse_text(
            "<region>sample=a.wav bend_up=2400 bend_down=-3600",
            &Default::default(),
        )
        .expect("parses");
        let region = &extremes.regions()[0];
        assert!(region.bend_up.abs() <= BEND_RANGE_MAX_CENTS);
        assert!(region.bend_down.abs() <= BEND_RANGE_MAX_CENTS);
        assert_eq!(region.bend_up, 2400);
        assert_eq!(region.bend_down, -3600);
    }

    #[test]
    fn bend_opcodes_are_read_from_the_four_scope_chain() {
        // 与其它 opcode 同一条 `region → group → master → global` 查找链。
        // 语料实测：1416 次赋值里 58 次在 `<global>`、647 次在 `<group>`、1 次在 `<master>`，
        // 因此这条链的每一级都必须能带出取值。
        let inherited = parse_text(
            "<global>bend_up=1200\n<master>bend_down=1200\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(inherited.regions()[0].bend_up, 1200);
        assert_eq!(inherited.regions()[0].bend_down, 1200);

        let by_group = parse_text(
            "<group>bend_up=500\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(by_group.regions()[0].bend_up, 500);

        let overridden = parse_text(
            "<global>bend_up=300\n<group>bend_up=500\n<region>sample=a.wav bend_up=1200",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(overridden.regions()[0].bend_up, 1200);
    }

    #[test]
    fn a_one_sided_declaration_leaves_the_other_lane_at_its_own_default() {
        // 类别 6 的「只填一路 / 另一路留缺省」。本 crate 不含音频缓冲（没有左/右声道），
        // 因此这条口径落在 SFZ 的**成对独立 opcode** 上：每一路都有自己的规范缺省，
        // 只写一路时另一路必须原样保留自己的缺省，不被邻路污染、也不被隐式取 0。

        // --- 弯音范围：bend_up（缺省 200） / bend_down（缺省 -200） ---
        let up_only = first_region("<region>sample=a.wav bend_up=500");
        assert_eq!(up_only.bend_up, 500);
        assert_eq!(up_only.bend_down, BEND_DOWN_DEFAULT_CENTS);
        // 未写的那一路仍然按**自己的**刻度参与插值（不是 0、也不是上界的值）。
        assert_eq!(up_only.bend_cents(127), 500);
        assert_eq!(up_only.bend_cents(0), BEND_DOWN_DEFAULT_CENTS);

        let down_only = first_region("<region>sample=a.wav bend_down=500");
        assert_eq!(down_only.bend_up, BEND_UP_DEFAULT_CENTS);
        assert_eq!(down_only.bend_down, 500);
        assert_eq!(down_only.bend_cents(0), 500);
        assert_eq!(down_only.bend_cents(127), BEND_UP_DEFAULT_CENTS);

        // 只写一路与「把另一路显式写成它的缺省值」逐位等价（`PlaybackSpec` 上也一样）。
        let explicit = first_region("<region>sample=a.wav bend_up=500 bend_down=-200");
        assert_eq!(up_only.bend_down, explicit.bend_down);
        let rates = crate::RenderRates::default();
        for wheel in [0u8, 1, 63, 64, 65, 127] {
            assert_eq!(
                up_only.bend_cents(wheel),
                explicit.bend_cents(wheel),
                "wheel {wheel}"
            );
            assert_eq!(
                up_only.bend_ratio(60, wheel).to_bits(),
                explicit.bend_ratio(60, wheel).to_bits(),
                "wheel {wheel}"
            );
        }
        let spec = up_only.playback_spec(60, 100, rates);
        assert_eq!(spec.bend_up, 500);
        assert_eq!(spec.bend_down, BEND_DOWN_DEFAULT_CENTS);

        // --- 力度窗口：lovel（缺省 0） / hivel（缺省 127） ---
        let lovel_only = first_region("<region>sample=a.wav lovel=64");
        assert_eq!((lovel_only.lovel, lovel_only.hivel), (64, 127));
        assert!(lovel_only.matches_velocity(64) && lovel_only.matches_velocity(127));
        assert!(!lovel_only.matches_velocity(63));

        let hivel_only = first_region("<region>sample=a.wav hivel=64");
        assert_eq!((hivel_only.lovel, hivel_only.hivel), (0, 64));
        assert!(hivel_only.matches_velocity(0) && hivel_only.matches_velocity(64));
        assert!(!hivel_only.matches_velocity(65));

        // --- 音域窗口：lokey（缺省 0） / hikey（缺省 127） ---
        let lokey_only = first_region("<region>sample=a.wav lokey=41");
        assert_eq!((lokey_only.lokey, lokey_only.hikey), (41, 127));
        assert!(lokey_only.matches_key(41) && lokey_only.matches_key(127));
        assert!(!lokey_only.matches_key(40));

        let hikey_only = first_region("<region>sample=a.wav hikey=41");
        assert_eq!((hikey_only.lokey, hikey_only.hikey), (0, 41));
        assert!(hikey_only.matches_key(0) && hikey_only.matches_key(41));
        assert!(!hikey_only.matches_key(42));

        // 缺省全写（不声明任何一路）与上面每一对的「另一路缺省」一致：这条把三个族
        // 的缺省钉成同一组常量，防止将来把某一族的缺省改成邻路的值。
        let none_declared = first_region("<region>sample=a.wav");
        assert_eq!(none_declared.bend_up, BEND_UP_DEFAULT_CENTS);
        assert_eq!(none_declared.bend_down, BEND_DOWN_DEFAULT_CENTS);
        assert_eq!((none_declared.lovel, none_declared.hivel), (0, 127));
        assert_eq!((none_declared.lokey, none_declared.hikey), (0, 127));
    }

    #[test]
    fn an_out_of_range_bend_range_is_an_error_not_a_silent_clamp() {
        // 两个格式页的表格 Range 都是 -9600 to 9600。越界是明确 `Err`。
        for source in [
            "<region>sample=a.wav bend_up=9601",
            "<region>sample=a.wav bend_up=-9601",
            "<region>sample=a.wav bend_down=9601",
            "<region>sample=a.wav bend_down=-9601",
        ] {
            let outcome = parse_text(source, &Default::default());
            assert!(
                matches!(
                    outcome,
                    Err(SfzError::IntegerOutOfRange {
                        min: -9600,
                        max: 9600,
                        ..
                    })
                ),
                "{source} must be rejected, got {outcome:?}"
            );
        }
        // 两个端点本身是合法取值（Range 是闭区间）。
        let edges = parse_text(
            "<region>sample=a.wav bend_up=9600 bend_down=-9600",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(edges.regions()[0].bend_up, 9600);
        assert_eq!(edges.regions()[0].bend_down, -9600);
    }

    #[test]
    fn a_non_integer_bend_range_is_an_error() {
        for bad in ["", "abc", "12.5", "1e3"] {
            for opcode in ["bend_up", "bend_down"] {
                let source = format!("<region>sample=a.wav {opcode}={bad}");
                let outcome = parse_text(&source, &Default::default());
                assert!(
                    matches!(outcome, Err(SfzError::InvalidInteger { .. })),
                    "{opcode}={bad:?} must be an explicit error, got {outcome:?}"
                );
            }
        }
    }

    #[test]
    fn bend_opcodes_do_not_change_region_selection_or_the_static_pitch_ratio() {
        // 弯音范围**不**参与 region 选择，也不改写 `pitch_ratio` / `transpose` / `tune`：
        // 中位轮值下的音高比必须和没有这两个 opcode 时逐位相同。
        let plain = parse_text(
            "<region>sample=a.wav pitch_keycenter=60 transpose=2 tune=50",
            &Default::default(),
        )
        .expect("parses");
        let bent = parse_text(
            "<region>sample=a.wav pitch_keycenter=60 transpose=2 tune=50 \
             bend_up=1200 bend_down=-1200",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(bent.len(), 1);
        assert_eq!(
            plain.regions()[0].pitch_ratio(36),
            bent.regions()[0].pitch_ratio(36)
        );
        assert_eq!(
            bent.regions()[0].bend_ratio(36, PITCH_BEND_CENTER),
            plain.regions()[0].pitch_ratio(36)
        );
        assert!(
            bent.region_for(60, 100).is_some(),
            "a bend range must not gate region selection"
        );
    }

    #[test]
    fn off_time_does_not_change_region_selection_or_the_loop_override() {
        // `off_time` 只喂给关断时长，**不**参与 region 选择，也不碰 `loop_mode`。
        let source = "<region>sample=a.wav off_mode=time off_time=0.25 trigger=release";
        let instrument = parse_text(source, &Default::default()).expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(region.off_time, Some(0.25));
        assert_eq!(region.effective_loop_mode(), LoopMode::OneShot);
        assert!(
            instrument.region_for(60, 100).is_none(),
            "a trigger=release region must stay out of note-on selection"
        );
    }

    #[test]
    fn a_release_region_is_not_selected_by_a_note_on() {
        // 缺口修复判据：改动前 `trigger=release` 的 region 会在 note-on 被选中
        // （把 release 采样当成 attack 采样播放）。改动后 note-on 永不选中它。
        let instrument = parse_text(
            "<region>sample=release.wav trigger=release",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 1, "the region is still parsed");
        assert!(
            instrument.region_for(60, 100).is_none(),
            "a trigger=release region must not be selected by a note-on"
        );
        // 它仍然由 note-off（踏板松开）选中。
        let picked = instrument
            .region_for_with(RegionQuery::note_off(60, 100, false))
            .expect("note-off selects the release region");
        assert_eq!(picked.sample, "release.wav");
    }

    #[test]
    fn matches_query_is_the_same_predicate_as_region_selection() {
        // `Region::matches_query` 是 `region_for_with` 内部谓词的**公开薄包装**：
        // 二者必须对同一组输入给出同一答案（含 trigger 门控）。
        let instrument = parse_text(
            "<region>sample=attack.wav key=60\n<region>sample=release.wav key=60 trigger=release",
            &Default::default(),
        )
        .expect("parses");
        let note_on = RegionQuery::new(60, 100);
        assert!(
            instrument.regions()[0].matches_query(&note_on),
            "the attack region matches a note-on"
        );
        assert!(
            !instrument.regions()[1].matches_query(&note_on),
            "a trigger=release region must not match a note-on query"
        );
        let note_off = RegionQuery::note_off(60, 100, false);
        assert!(
            instrument.regions()[1].matches_query(&note_off),
            "the release region matches a note-off query"
        );
        assert!(
            !instrument.regions()[0].matches_query(&note_off),
            "the attack region must not match a note-off query"
        );
        // 与「选择」那一半逐条对账：只有 attack region 该在 note-on 上为真
        for region in instrument.regions() {
            assert_eq!(
                region.matches_query(&note_on),
                region.sample.as_ref() == "attack.wav",
                "selection and matches_query must agree (note-on), sample={}",
                region.sample
            );
        }
    }

    #[test]
    fn release_and_release_key_differ_on_the_sustain_pedal() {
        // 规范：「`release` will play on note-off **or** sustain pedal off」，
        // 「`release_key` will play on note-off. Ignores sustain pedal.」
        let release = parse_text("<region>sample=r.wav trigger=release", &Default::default())
            .expect("parses");
        assert!(
            release
                .region_for_with(RegionQuery::note_off(60, 100, false))
                .is_some(),
            "release plays when the pedal is up"
        );
        assert!(
            release
                .region_for_with(RegionQuery::note_off(60, 100, true))
                .is_none(),
            "release waits for the pedal to come up"
        );

        let key = parse_text(
            "<region>sample=k.wav trigger=release_key",
            &Default::default(),
        )
        .expect("parses");
        assert!(
            key.region_for_with(RegionQuery::note_off(60, 100, true))
                .is_some(),
            "release_key ignores the pedal"
        );
        assert!(
            key.region_for_with(RegionQuery::note_off(60, 100, false))
                .is_some(),
            "release_key also plays with the pedal up"
        );
        assert!(
            key.region_for(60, 100).is_none(),
            "release_key is still not a note-on trigger"
        );
    }

    #[test]
    fn attack_regions_are_not_selected_by_a_note_off() {
        // 反向门控：note-off 事件永不选中 note-on 家族的 region。
        let instrument = parse_text(
            "<region>sample=a.wav\n<region>sample=b.wav trigger=first\n\
             <region>sample=c.wav trigger=legato",
            &Default::default(),
        )
        .expect("parses");
        for pedal_down in [false, true] {
            assert!(
                instrument
                    .region_for_with(RegionQuery::note_off(60, 100, pedal_down))
                    .is_none(),
                "note-off must not select note-on regions (pedal_down={pedal_down})"
            );
        }
    }

    #[test]
    fn a_mixed_instrument_switches_region_family_with_the_event() {
        let instrument = parse_text(
            "<region>sample=attack.wav trigger=attack\n\
             <region>sample=release.wav trigger=release",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            instrument.region_for(60, 100).map(|r| r.sample.as_ref()),
            Some("attack.wav")
        );
        assert_eq!(
            instrument
                .region_for_with(RegionQuery::note_off(60, 100, false))
                .map(|r| r.sample.as_ref()),
            Some("release.wav")
        );
    }

    #[test]
    fn first_and_legato_require_the_held_note_count() {
        // `first`：note-on 且没有**其它**音符按着；`legato`：note-on 且有其它音符按着。
        // 严格策略：调用方不给按住数 ⇒ 两者都不匹配（不猜「大概没有别的音」）。
        let first =
            parse_text("<region>sample=f.wav trigger=first", &Default::default()).expect("parses");
        assert!(first.region_for(60, 100).is_none(), "state not provided");
        assert!(
            first
                .region_for_with(RegionQuery::new(60, 100).with_held_notes(0))
                .is_some(),
            "first plays when no other note is held"
        );
        assert!(
            first
                .region_for_with(RegionQuery::new(60, 100).with_held_notes(1))
                .is_none(),
            "first must not play inside a legato phrase"
        );

        let legato =
            parse_text("<region>sample=l.wav trigger=legato", &Default::default()).expect("parses");
        assert!(legato.region_for(60, 100).is_none(), "state not provided");
        assert!(
            legato
                .region_for_with(RegionQuery::new(60, 100).with_held_notes(1))
                .is_some(),
            "legato plays when another note is held"
        );
        assert!(
            legato
                .region_for_with(RegionQuery::new(60, 100).with_held_notes(0))
                .is_none(),
            "legato must not play on the first note"
        );

        assert!(first.regions()[0].has_held_notes_gate());
        assert!(
            !parse_text("<region>sample=a.wav", &Default::default())
                .unwrap()
                .regions()[0]
                .has_held_notes_gate()
        );
    }

    #[test]
    fn key_minus_one_release_regions_never_trigger() {
        // `key=-1`（`trigger_by_note == false`）与 `trigger` 是两道独立的门：
        // 两道都过才播放。
        let instrument = parse_text(
            "<region>key=-1 sample=r.wav trigger=release",
            &Default::default(),
        )
        .expect("parses");
        assert!(!instrument.regions()[0].trigger_by_note);
        assert!(
            instrument
                .region_for_with(RegionQuery::note_off(60, 100, false))
                .is_none(),
            "key=-1 blocks note-off triggering too"
        );
    }

    #[test]
    fn release_regions_force_one_shot_loop_mode() {
        // 规范：「Setting trigger to release or release_key will cause the region to
        // play as if `loop_mode` was set to one_shot」。
        let instrument = parse_text(
            "<region>sample=r.wav trigger=release loop_mode=loop_continuous \
             loop_start=10 loop_end=20",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(
            region.loop_mode,
            LoopMode::LoopContinuous,
            "stored as written"
        );
        assert_eq!(
            region.effective_loop_mode(),
            LoopMode::OneShot,
            "overridden"
        );
        assert_eq!(region.loop_window(), None, "one_shot does not loop");

        let attack = parse_text(
            "<region>sample=a.wav loop_mode=loop_continuous loop_start=10 loop_end=20",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            attack.regions()[0].effective_loop_mode(),
            LoopMode::LoopContinuous
        );
        assert!(attack.regions()[0].loop_window().is_some());
    }

    #[test]
    fn trigger_event_matching_table_is_total() {
        // 事件口径逐条固定（4 条规则），避免以后被"顺手"改宽。
        let cases = [
            (Trigger::Attack, TriggerEvent::NoteOn, true),
            (
                Trigger::Attack,
                TriggerEvent::NoteOff { pedal_down: false },
                false,
            ),
            (Trigger::Release, TriggerEvent::NoteOn, false),
            (
                Trigger::Release,
                TriggerEvent::NoteOff { pedal_down: false },
                true,
            ),
            (
                Trigger::Release,
                TriggerEvent::NoteOff { pedal_down: true },
                false,
            ),
            (Trigger::ReleaseKey, TriggerEvent::NoteOn, false),
            (
                Trigger::ReleaseKey,
                TriggerEvent::NoteOff { pedal_down: false },
                true,
            ),
            (
                Trigger::ReleaseKey,
                TriggerEvent::NoteOff { pedal_down: true },
                true,
            ),
            (Trigger::First, TriggerEvent::NoteOn, true),
            (
                Trigger::First,
                TriggerEvent::NoteOff { pedal_down: false },
                false,
            ),
            (Trigger::Legato, TriggerEvent::NoteOn, true),
            (
                Trigger::Legato,
                TriggerEvent::NoteOff { pedal_down: true },
                false,
            ),
            // ⭐ `PedalUp`（本片）：只有 `release` 认它；`release_key` 与 note-on 家族都不认。
            (Trigger::Release, TriggerEvent::PedalUp, true),
            (Trigger::ReleaseKey, TriggerEvent::PedalUp, false),
            (Trigger::Attack, TriggerEvent::PedalUp, false),
        ];
        for (trigger, event, expected) in cases {
            assert_eq!(
                trigger.responds_to(event),
                expected,
                "{trigger:?} vs {event:?}"
            );
        }
        assert!(Trigger::Release.is_release_family());
        assert!(Trigger::ReleaseKey.is_release_family());
        assert!(!Trigger::Attack.is_release_family());
        assert!(!Trigger::First.is_release_family());
        assert!(!Trigger::Legato.is_release_family());
    }

    // ------------------------------------------------------------------
    // `<curve>` 头（规范 <https://sfzformat.com/headers/curve/>）
    // ------------------------------------------------------------------

    /// 登记语料里的真实曲线块（`assets/samples/aliexpress-erhu/…/curves.sfz` 的形状）。
    const CORPUS_CURVES: &str = "\
<curve>curve_index=7
v000=0
v095=1
v127=1
<curve>curve_index=8
v000=0
v095=0.5
v127=1
<region>sample=a.wav";

    #[test]
    fn curve_blocks_are_reduced_in_file_order_with_the_spec_defaults() {
        let instrument = parse_text(CORPUS_CURVES, &Default::default()).expect("parses");
        assert_eq!(instrument.len(), 1, "the region after the curves survives");
        let indices: Vec<u8> = instrument.curves().iter().map(Curve::index).collect();
        assert_eq!(indices, vec![7, 8], "file order, deterministic");
        assert_eq!(
            instrument.curve(7).map(Curve::points),
            Some(
                &[
                    CurvePoint { at: 0, value: 0.0 },
                    CurvePoint { at: 95, value: 1.0 },
                    CurvePoint {
                        at: 127,
                        value: 1.0
                    },
                ][..]
            )
        );
        // 未显式给出的 v000 / v127 用规范缺省补齐（0 与 1）。
        let sparse =
            parse_text("<curve>curve_index=9\nv064=0.25", &Default::default()).expect("parses");
        assert_eq!(
            sparse.curve(9).map(Curve::points),
            Some(
                &[
                    CurvePoint { at: 0, value: 0.0 },
                    CurvePoint {
                        at: 64,
                        value: 0.25
                    },
                    CurvePoint {
                        at: 127,
                        value: 1.0
                    },
                ][..]
            )
        );
        // 未定义的编号：既不是文件里的，也不是 0..=3 内建 ⇒ None。
        assert_eq!(instrument.curve_value_at(11, 64.0), None);
        assert_eq!(instrument.curve(9), None);
    }

    #[test]
    fn curve_values_are_not_clamped_and_keep_their_sign() {
        // 内建 `Bipolar` 是 -1..1，语料里也曾出现 v000=-1（例如 `docs/ledger` 第 11 节的
        // 普查口径），因此取值不钳位。
        let instrument = parse_text("<curve>curve_index=7\nv000=-1\nv127=1", &Default::default())
            .expect("parses");
        let curve = instrument.curve(7).expect("defined");
        assert_eq!(curve.value_at(0.0), -1.0);
        assert_eq!(curve.value_at(63.5), 0.0);
        assert_eq!(curve.value_at(127.0), 1.0);
    }

    #[test]
    fn curve_opcodes_do_not_leak_into_the_inheritance_chain() {
        // `<curve>` 是定义段：段内 opcode 不得写进 group/global，也不得变成 region。
        let instrument = parse_text(
            "<group>key=36 volume=-3\n\
             <region>sample=a.wav\n\
             <curve>curve_index=7\nsample=b.wav\nvolume=99\nkey=48\nv000=0\n\
             <region>sample=c.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 2, "only two real regions");
        assert_eq!(instrument.regions()[0].sample, "a.wav");
        assert_eq!(instrument.regions()[1].sample, "c.wav");
        for region in instrument.regions() {
            assert_eq!(
                region.volume, -3.0,
                "the curve block must not change volume"
            );
            assert_eq!((region.lokey, region.hikey), (36, 36));
        }
        assert_eq!(instrument.curves().len(), 1);
        assert_eq!(
            instrument
                .curve(7)
                .map(Curve::points)
                .map(<[CurvePoint]>::len),
            Some(2)
        );
    }

    #[test]
    fn a_curve_block_without_points_or_index_is_accepted_and_empty() {
        let instrument = parse_text("<curve>", &Default::default()).expect("parses");
        assert!(instrument.curves().is_empty());
        assert!(instrument.warnings().is_empty(), "nothing was dropped");
        // 只有 `curve_index` 没有点：规范缺省就是 0 → 1 的直线。
        let identity = parse_text("<curve>curve_index=7", &Default::default()).expect("parses");
        assert_eq!(identity.curve_value_at(7, 63.5), Some(0.5));
    }

    #[test]
    fn a_curve_block_with_points_but_no_index_is_an_error() {
        let error = parse_text("<curve>\nv000=0", &Default::default())
            .expect_err("points without curve_index are ambiguous");
        assert!(
            matches!(error, SfzError::CurveWithoutIndex { line: 1 }),
            "unexpected verdict: {error:?}"
        );
    }

    #[test]
    fn a_reserved_built_in_curve_index_is_an_error_not_a_silent_overwrite() {
        // 规范原文："These cannot be overwritten. Use `curve_index` numbers of 7 and above
        // for custom curves." ⇒ 0..=6 一律 Err。
        for index in 0u8..=6 {
            let source = format!("<curve>curve_index={index}\nv000=0\nv127=1");
            let error = parse_text(&source, &Default::default()).expect_err("reserved index");
            assert!(
                matches!(error, SfzError::ReservedCurveIndex { line: 1, index: got } if got == index),
                "unexpected verdict for {index}: {error:?}"
            );
        }
        // 7 与 254 是合法自定义编号；255 越界成显式 Err（不是 panic）。
        for index in [7u8, 254] {
            let source = format!("<curve>curve_index={index}\nv000=0\nv127=1");
            let instrument = parse_text(&source, &Default::default()).expect("custom index");
            assert_eq!(instrument.curve(index).map(Curve::index), Some(index));
        }
        let error = parse_text("<curve>curve_index=255\nv000=0", &Default::default())
            .expect_err("255 is above the ARIA ceiling");
        assert!(
            matches!(
                error,
                SfzError::IntegerOutOfRange {
                    line: 1,
                    value: 255,
                    min: 0,
                    max: 254,
                    ..
                }
            ),
            "unexpected verdict: {error:?}"
        );
    }

    #[test]
    fn a_duplicate_curve_index_is_an_error_not_a_guess() {
        let error = parse_text(
            "<curve>curve_index=7\nv000=0\n<curve>curve_index=7\nv000=1",
            &Default::default(),
        )
        .expect_err("duplicate index has no normative resolution");
        assert!(
            matches!(error, SfzError::DuplicateCurveIndex { line: 3, index: 7 }),
            "unexpected verdict: {error:?}"
        );
    }

    #[test]
    fn a_curve_point_above_v127_is_an_error_and_a_malformed_point_is_ignored() {
        let error = parse_text("<curve>curve_index=7\nv128=0", &Default::default())
            .expect_err("v128 is outside v000..=v127");
        assert!(
            matches!(
                error,
                SfzError::IntegerOutOfRange {
                    line: 1,
                    value: 128,
                    min: 0,
                    max: 127,
                    ..
                }
            ),
            "unexpected verdict: {error:?}"
        );
        // 不是 `vNNN` 形态的名字（`v5` / `v0000` / 未知 opcode）与全文件口径一致地忽略。
        let instrument = parse_text(
            "<curve>curve_index=7\nv5=0.5\nv0000=0.5\nv096=0.5",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            instrument.curve(7).map(Curve::points),
            Some(
                &[
                    CurvePoint { at: 0, value: 0.0 },
                    CurvePoint { at: 96, value: 0.5 },
                    CurvePoint {
                        at: 127,
                        value: 1.0
                    },
                ][..]
            )
        );
    }

    #[test]
    fn a_curve_point_name_with_a_non_digit_is_ignored_like_any_unknown_opcode() {
        // `vNNN` 的三个字符必须**全是** ASCII 数字（两条判定：长度 3、且全是数字）。
        // 上面那条判据只覆盖了长度那一半（`v5` / `v0000`），因此「把两条判定合并成只判
        // 长度」这类改写它看不见：`v0x0` 会被折成一个越界的横坐标（非数字字节的数值
        // 参与十进制折叠）⇒ 整份文件变成 `IntegerOutOfRange`，而全文件口径是
        // 「不像规范 opcode 的名字一律忽略」。
        let instrument = parse_text(
            "<curve>curve_index=7\nv0x0=0.5\nv1_2=0.5\nv064=0.25",
            &Default::default(),
        )
        .expect("a non-digit vNNN name must be ignored, not an error");
        assert_eq!(
            instrument.curve(7).map(Curve::points),
            Some(
                &[
                    CurvePoint { at: 0, value: 0.0 },
                    CurvePoint {
                        at: 64,
                        value: 0.25
                    },
                    CurvePoint {
                        at: 127,
                        value: 1.0
                    },
                ][..]
            )
        );
    }

    #[test]
    fn a_repeated_point_in_one_block_keeps_the_last_value() {
        // 与其它作用域「后者覆盖」的 `BTreeMap` 口径一致，也保证点表没有重复 `at`
        // （重复 `at` 会让插值分母为 0）。
        let instrument = parse_text(
            "<curve>curve_index=7\nv064=1\nv064=0.25",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.curve_value_at(7, 64.0), Some(0.25));
    }

    #[test]
    fn a_non_finite_curve_value_is_an_error() {
        for bad in ["nan", "inf", "-inf", "1e999"] {
            let source = format!("<curve>curve_index=7\nv000={bad}");
            let error = parse_text(&source, &Default::default()).expect_err("non-finite value");
            assert!(
                matches!(
                    error,
                    SfzError::NonFiniteFloat { .. } | SfzError::InvalidFloat { .. }
                ),
                "unexpected verdict for {bad}: {error:?}"
            );
        }
    }

    #[test]
    fn too_many_curves_hits_the_explicit_limit() {
        let limits = ParseLimits {
            max_curves: 1,
            ..ParseLimits::default()
        };
        let error = parse_text(
            "<curve>curve_index=7\nv000=0\n<curve>curve_index=8\nv000=0",
            &limits,
        )
        .expect_err("second curve exceeds max_curves");
        assert!(
            matches!(error, SfzError::TooManyCurves { limit: 1 }),
            "unexpected verdict: {error:?}"
        );
    }

    #[test]
    fn too_many_opcodes_in_a_curve_block_hits_the_explicit_limit() {
        let limits = ParseLimits {
            max_opcodes_per_header: 2,
            ..ParseLimits::default()
        };
        let error = parse_text("<curve>curve_index=7\nv000=0\nv001=0", &limits)
            .expect_err("third opcode exceeds the per-header limit");
        assert!(
            matches!(
                error,
                SfzError::TooManyOpcodes {
                    scope: "curve",
                    limit: 2
                }
            ),
            "unexpected verdict: {error:?}"
        );
        // 边界另一侧：正好 `limit` 行必须被接受。少了这一半，「上限」实际是
        // `limit - 1`，而上面那条只会看到「Err 仍然是 Err」⇒ 抓不到差一。
        let at_limit = parse_text("<curve>curve_index=7\nv000=0", &limits)
            .expect("exactly max_opcodes_per_header lines must be accepted");
        assert_eq!(at_limit.curves().len(), 1);
        assert_eq!(at_limit.curve_value_at(7, 0.0), Some(0.0));
    }

    #[test]
    fn curve_lookup_prefers_file_data_over_the_built_in_table() {
        // 内建曲线 1 是 -1 → 1；文件里的 40 是 0 → 1（语料里 `*_curveccN=40` 出现过 76 次）。
        let instrument = parse_text("<curve>curve_index=40\nv000=0\nv127=1", &Default::default())
            .expect("parses");
        assert_eq!(instrument.curve_value_at(40, 0.0), Some(0.0));
        assert_eq!(instrument.curve_value_at(1, 0.0), Some(-1.0), "built-in 1");
        assert_eq!(instrument.curve_value_at(1, 127.0), Some(1.0));
        assert_eq!(
            instrument.curve_value_at(5, 0.0),
            None,
            "4..=6 have no formula"
        );
        assert_eq!(
            instrument.curve_value_at(200, 0.0),
            None,
            "undefined and not built in"
        );
    }

    #[test]
    fn curve_reduction_is_deterministic_across_independent_parses() {
        let limits: ParseLimits = Default::default();
        let first = parse_text(CORPUS_CURVES, &limits).expect("parses");
        let second = parse_text(CORPUS_CURVES, &limits).expect("parses");
        assert_eq!(first.curves(), second.curves());
        let samples: Vec<f32> = (0..=127)
            .map(|x| {
                first
                    .curve_value_at(8, f32::from(x as u8))
                    .expect("curve 8")
            })
            .collect();
        let again: Vec<f32> = (0..=127)
            .map(|x| {
                second
                    .curve_value_at(8, f32::from(x as u8))
                    .expect("curve 8")
            })
            .collect();
        assert_eq!(samples, again);
    }

    // ------------------------------------------------------------------
    // `<effect>` 头（规范 <https://sfzformat.com/headers/effect/>）
    // ------------------------------------------------------------------

    #[test]
    fn definition_headers_are_recognized_case_insensitively() {
        // `Header::from_name` 的大小写不敏感是全段头的口径（`<MASTER>` 已由
        // `master_header_is_recognized_instead_of_ignored` 钉住）。`<curve>` 与
        // `<effect>` 是后加的两个定义段，必须同口径 —— 否则大写写法会被降级成
        // 「未知段头」告警，整段 opcode 被丢掉且不产生条目。
        let instrument = parse_text(
            "<CURVE>curve_index=7\nv000=0\nv095=1\n<EFFECT>bus=aux1\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert!(
            !instrument.warnings().iter().any(|warning| matches!(
                warning,
                Warning::IgnoredHeader { name, .. }
                    if name.eq_ignore_ascii_case("curve") || name.eq_ignore_ascii_case("effect")
            )),
            "uppercase definition headers must not be ignored: {:?}",
            instrument.warnings()
        );
        assert_eq!(instrument.curves().len(), 1, "the <CURVE> block is modeled");
        assert_eq!(instrument.curve_value_at(7, 95.0), Some(1.0));
        assert_eq!(
            instrument.effects().len(),
            1,
            "the <EFFECT> block is modeled"
        );
        assert_eq!(instrument.effects()[0].bus(), EffectBus::Aux(1));
        assert_eq!(Header::from_name("CURVE"), Some(Header::Curve));
        assert_eq!(Header::from_name("EFFECT"), Some(Header::Effect));
    }

    /// 登记语料里的真实 `<effect>` 形状（`assets/samples/karoryfer-big-rusty-drums/Programs/`
    /// 下 8 个**可解析**文件里的那两行；`param_offset` + ARIA MDA `type`）。
    const CORPUS_EFFECT: &str = "\
<effect>
param_offset=400
type=com.mda.Limiter

<region>sample=a.wav";

    #[test]
    fn corpus_effect_block_is_reduced_with_the_specification_defaults() {
        let instrument = parse_text(CORPUS_EFFECT, &Default::default()).expect("parses");
        assert_eq!(instrument.len(), 1, "the region after the effect survives");
        let effects = instrument.effects();
        assert_eq!(effects.len(), 1);
        let effect = &effects[0];
        // `bus` 未给出 ⇒ 规范缺省 `main`。
        assert_eq!(effect.bus(), crate::effect::EffectBus::Main);
        assert_eq!(effect.type_name(), Some("com.mda.Limiter"));
        assert_eq!(effect.param_offset(), Some(400));
        assert_eq!(effect.dsp_order(), None, "dsp_order not given");
        assert_eq!(
            effect.sends(),
            &[0.0, 0.0, 0.0, 0.0],
            "effect1..4 default 0"
        );
    }

    #[test]
    fn param_offset_accepts_the_whole_u32_range_and_rejects_one_past_it() {
        // 规范页 <https://sfzformat.com/opcodes/param_offset/> 没有给 Range；
        // 本 crate 的裁决是「非负且不超过 `u32` 的容器界」（与 `offset` / `loop_start`
        // 同口径）。既有判据只读过 400，于是把上界写成 `u32::MAX - 1` 也全绿 ——
        // 上界本身必须被接受，否则判定 `<= u32::MAX` 与 `< u32::MAX` 无从区分。
        let top = parse_text(
            "<effect>param_offset=4294967295\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("u32::MAX is the documented ceiling");
        assert_eq!(top.effects()[0].param_offset(), Some(4_294_967_295));

        // 下界是 0（不是 1）：`param_offset=0` 必须被接受。
        let zero = parse_text(
            "<effect>param_offset=0\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("zero is in range");
        assert_eq!(zero.effects()[0].param_offset(), Some(0));

        // 上界 + 1 ⇒ 明确 Err，不静默钳位、不 saturating 到上界。
        let error = parse_text(
            "<effect>param_offset=4294967296\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect_err("one past the container bound");
        assert!(
            matches!(
                &error,
                SfzError::IntegerOutOfRange { opcode, value, min: 0, .. }
                    if opcode == "param_offset" && *value == 4_294_967_296
            ),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn effect_reduction_is_deterministic_across_independent_parses() {
        let limits: ParseLimits = Default::default();
        let first = parse_text(CORPUS_EFFECT, &limits).expect("parses");
        let second = parse_text(CORPUS_EFFECT, &limits).expect("parses");
        assert_eq!(first.effects(), second.effects());
        assert_eq!(
            format!("{:?}", first.effects()),
            format!("{:?}", second.effects())
        );
    }

    #[test]
    fn too_many_opcodes_in_an_effect_block_hits_the_explicit_limit() {
        let limits = ParseLimits {
            max_opcodes_per_header: 2,
            ..ParseLimits::default()
        };
        let error = parse_text("<effect>bus=aux1\ntype=comp\nparam_offset=1", &limits)
            .expect_err("third opcode exceeds the per-header limit");
        assert!(
            matches!(
                error,
                SfzError::TooManyOpcodes {
                    scope: "effect",
                    limit: 2
                }
            ),
            "unexpected verdict: {error:?}"
        );
        // 边界另一侧：正好 `limit` 行必须被接受（与 `<curve>` 同口径）。
        let at_limit = parse_text("<effect>bus=aux1\ntype=comp", &limits)
            .expect("exactly max_opcodes_per_header lines must be accepted");
        assert_eq!(at_limit.effects().len(), 1);
        assert_eq!(at_limit.effects()[0].type_name(), Some("comp"));
    }

    #[test]
    fn an_effect_header_between_two_regions_keeps_both_regions() {
        // 定义段不得吞掉相邻 region，也不得让前一个 region 丢掉继承值。
        let instrument = parse_text(
            "<global>volume=-6\n<region>sample=a.wav\n<effect>bus=aux1\n<region>sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 2);
        assert_eq!(instrument.regions()[0].sample, "a.wav");
        assert_eq!(instrument.regions()[1].sample, "b.wav");
        assert_eq!(instrument.regions()[0].volume, -6.0);
        assert_eq!(instrument.regions()[1].volume, -6.0);
        assert_eq!(instrument.effects().len(), 1);
    }

    // ------------------------------------------------------------------
    // `<midi>` 头（ARIA；规范 <https://sfzformat.com/headers/midi/>）
    // ------------------------------------------------------------------

    #[test]
    fn midi_opcodes_are_registered_verbatim_in_file_order_with_their_own_lines() {
        let instrument = parse_text(
            "<group>key=36\n\
             <midi>cc1=64\n\
             curve_index=7\n\
             cc1=1\n\
             <region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 1, "the region after the <midi> survives");
        let sections = instrument.midi_sections();
        assert_eq!(sections.len(), 1);
        let section = &sections[0];
        assert_eq!(section.line(), 2, "the <midi> header line");
        assert_eq!(section.len(), 3);
        // 原样登记：顺序 = 文件顺序，同名不被归并（与继承链的「后者胜」口径相反）。
        let names: Vec<&str> = section.opcodes().iter().map(MidiOpcode::name).collect();
        assert_eq!(names, vec!["cc1", "curve_index", "cc1"]);
        let values: Vec<&str> = section.opcodes().iter().map(MidiOpcode::value).collect();
        assert_eq!(values, vec!["64", "7", "1"]);
        // 每个 opcode 记的是**它自己**的行号，不是段头行。
        let lines: Vec<usize> = section.opcodes().iter().map(MidiOpcode::line).collect();
        assert_eq!(lines, vec![2, 3, 4]);
        assert_eq!(section.opcode("cc1"), Some("64"), "first match wins");
        assert_eq!(section.opcode("curve_index"), Some("7"));
        assert_eq!(section.opcode("CC1"), None, "lookup does not fold case");
        // 关键回归：`<midi>` 是定义段，**不**清空继承链。
        assert_eq!(instrument.regions()[0].lokey, 36, "group key survives");
        assert_eq!(instrument.regions()[0].hikey, 36);
    }

    #[test]
    fn an_empty_midi_section_is_registered_unlike_curve_and_effect() {
        // `<midi>` 段本身就是声明（规范把 `bus=midi` 的 `<effect>` 说成它的替代写法），
        // 所以空段也登记；`<curve>` / `<effect>` 的空段没有数据可丢，不产生条目。
        let instrument = parse_text(
            "<midi>\n<curve>\n<effect>\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.midi_sections().len(), 1);
        assert!(instrument.midi_sections()[0].is_empty());
        assert_eq!(instrument.midi_sections()[0].line(), 1);
        assert!(instrument.curves().is_empty(), "empty <curve> has no data");
        assert!(
            instrument.effects().is_empty(),
            "empty <effect> has no data"
        );
    }

    #[test]
    fn midi_preprocessor_declaration_covers_both_equivalent_spellings() {
        // 规范原文（<https://sfzformat.com/headers/midi/>，转引自 `EffectBus::Midi`）：
        // "From ARIA v1.0.8.0+ an `<effect>` section with a `bus=midi` can be used instead."
        let none = parse_text("<region>sample=a.wav", &Default::default()).expect("parses");
        assert!(!none.midi_preprocessor_declared());
        let header =
            parse_text("<midi>\n<region>sample=a.wav", &Default::default()).expect("parses");
        assert!(header.midi_preprocessor_declared(), "<midi> declaration");
        let alternative = parse_text(
            "<effect>bus=midi\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert!(
            alternative.midi_preprocessor_declared(),
            "<effect>bus=midi is the specification's alternative spelling"
        );
        assert!(
            alternative.midi_sections().is_empty(),
            "the alternative spelling does not invent a <midi> section"
        );
        let other_bus = parse_text(
            "<effect>bus=aux1\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert!(!other_bus.midi_preprocessor_declared());
    }

    #[test]
    fn a_midi_section_between_two_regions_keeps_both_regions() {
        let instrument = parse_text(
            "<global>volume=-6\n<region>sample=a.wav\n<midi>cc1=64\n<region>sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 2);
        assert_eq!(instrument.regions()[0].volume, -6.0);
        assert_eq!(instrument.regions()[1].volume, -6.0);
        assert_eq!(instrument.midi_sections().len(), 1);
    }

    #[test]
    fn midi_reduction_is_deterministic_across_independent_parses() {
        let text = "<midi>cc1=64\ncurve_index=7\n<midi>\n<region>sample=a.wav";
        let limits: ParseLimits = Default::default();
        let first = parse_text(text, &limits).expect("parses");
        let second = parse_text(text, &limits).expect("parses");
        assert_eq!(first.midi_sections(), second.midi_sections());
        assert_eq!(
            format!("{:?}", first.midi_sections()),
            format!("{:?}", second.midi_sections())
        );
    }

    #[test]
    fn too_many_midi_sections_hits_the_explicit_limit() {
        // 显式小上限：`DEFAULT_MAX_MIDI_SECTIONS` 调大也抓不到这条（见报告里的「没红的注入」）。
        let limits = ParseLimits {
            max_midi_sections: 1,
            ..ParseLimits::default()
        };
        let error = parse_text("<midi>\n<midi>\n<region>sample=a.wav", &limits)
            .expect_err("second section exceeds max_midi_sections");
        assert!(
            matches!(error, SfzError::TooManyMidiSections { limit: 1 }),
            "unexpected verdict: {error:?}"
        );
    }

    #[test]
    fn too_many_opcodes_in_a_midi_block_hits_the_per_header_limit() {
        let limits = ParseLimits {
            max_opcodes_per_header: 2,
            ..ParseLimits::default()
        };
        let error = parse_text("<midi>cc1=64\ncurve_index=7\ncc2=1", &limits)
            .expect_err("third opcode exceeds the per-header limit");
        assert!(
            matches!(
                error,
                SfzError::TooManyOpcodes {
                    scope: "midi",
                    limit: 2
                }
            ),
            "unexpected verdict: {error:?}"
        );
    }

    #[test]
    fn the_total_midi_opcode_budget_is_enforced_across_sections() {
        // 两个段各 1 条：单段上限（默认 4096）抓不到，只有**总**预算能抓到。
        let limits = ParseLimits {
            max_midi_opcodes: 1,
            ..ParseLimits::default()
        };
        let error = parse_text("<midi>cc1=64\n<midi>cc2=1", &limits)
            .expect_err("second entry exceeds the total budget");
        assert!(
            matches!(error, SfzError::TooManyMidiOpcodes { limit: 1 }),
            "unexpected verdict: {error:?}"
        );
        // 空段不消耗预算：4 个空段在 `max_midi_opcodes: 0` 下仍然全是合法声明。
        let limits = ParseLimits {
            max_midi_opcodes: 0,
            ..ParseLimits::default()
        };
        let empty = parse_text("<midi>\n<midi>\n<midi>\n<midi>", &limits).expect("parses");
        assert_eq!(empty.midi_sections().len(), 4);
    }

    #[test]
    fn a_midi_opcode_is_registered_verbatim_and_never_typed() {
        // 原样登记口径：本 crate 不做类型化读取，所以「不是数字」「超长」「重复」的取值
        // 都只是字符串，不产生 Err（与继承链里的未知 opcode 同一条「未知不报错」口径）。
        let instrument = parse_text(
            "<midi>cc1=not-a-number\ncurve_index=99999999999999999999\ncc1=\ncc3=\u{00e9}",
            &Default::default(),
        )
        .expect("arbitrary text is registered verbatim, not typed");
        let section = &instrument.midi_sections()[0];
        assert_eq!(section.len(), 4);
        assert_eq!(section.opcodes()[0].value(), "not-a-number");
        assert_eq!(section.opcodes()[1].value(), "99999999999999999999");
        assert_eq!(section.opcodes()[2].value(), "");
        assert_eq!(section.opcodes()[3].value(), "\u{00e9}");
    }

    // ------------------------------------------------------------------
    // amp_veltrack / amp_velcurve_N（力度 → 振幅）
    // ------------------------------------------------------------------

    /// 解析出第一个 region，便于逐条判据读字段。
    fn first_region(text: &str) -> Region<'_> {
        parse_text(text, &Default::default())
            .expect("parses")
            .regions()
            .first()
            .cloned()
            .expect("one region")
    }

    #[test]
    fn lfo_v1_families_parse_with_spec_defaults_and_ranges() {
        let absent = first_region("<region>sample=a.wav");
        assert!(absent.amplfo.is_empty());
        assert!(absent.fillfo.is_empty());
        assert!(absent.pitchlfo.is_empty());
        assert!(absent.lfos.is_empty());
        assert!(absent.amplfo.is_transparent());

        let region = first_region(
            "<global>pitchlfo_freq=5 pitchlfo_depth=50\n             <region>sample=a.wav amplfo_delay=0.4 amplfo_fade=1 amplfo_freq=2 amplfo_depth=3              amplfo_depthcc1=2 amplfo_depth_oncc2=1 amplfo_freqcc1=-10              amplfo_depthchanaft=4 fillfo_freq=3 fillfo_depth=-600              pitchlfo_depthcc7=25",
        );
        assert_eq!(region.amplfo.delay, 0.4);
        assert_eq!(region.amplfo.fade, 1.0);
        assert_eq!(region.amplfo.freq, 2.0);
        assert_eq!(region.amplfo.depth, 3.0);
        assert_eq!(region.amplfo.depth_chanaft, 4.0);
        assert_eq!(
            region.amplfo.depth_cc,
            vec![
                crate::lfo::LfoCcMod { cc: 1, delta: 2.0 },
                crate::lfo::LfoCcMod { cc: 2, delta: 1.0 },
            ],
            "depthcc 与 depth_oncc 别名归到同一张表、按 cc 升序"
        );
        assert_eq!(
            region.amplfo.freq_cc,
            vec![crate::lfo::LfoCcMod {
                cc: 1,
                delta: -10.0
            }]
        );
        assert_eq!(region.fillfo.freq, 3.0);
        assert_eq!(region.fillfo.depth, -600.0);
        // <global> 的 pitchlfo 被 region 继承；region 级 depthcc 追加。
        assert_eq!(region.pitchlfo.freq, 5.0);
        assert_eq!(region.pitchlfo.depth, 50.0);
        assert_eq!(
            region.pitchlfo.depth_cc,
            vec![crate::lfo::LfoCcMod { cc: 7, delta: 25.0 }]
        );
        // CC 探针求值：depth = 3 + 2×1 + 1×0 = 5（cc1=127、cc2=0）。
        let probe = |cc: u8| if cc == 1 { 127 } else { 0 };
        assert_eq!(region.amplfo.effective_depth(Some(&probe)), 5.0);
        assert_eq!(
            region.amplfo.effective_freq(Some(&probe)),
            0.0_f32.max(2.0 - 10.0)
        );
    }

    #[test]
    fn lfo_v1_out_of_range_is_a_loud_error() {
        // ⚠ 本表只剩**本体参**（静态量）：`amplfo_depth` / `pitchlfo_freq` /
        // `pitchlfo_delay` 这类静态值越界维持响亮 `Err`（Wang 2026-11-18
        // 裁决只放宽调制量）。原表里的两条 CC 调制量
        // （`amplfo_freqcc1=201` / `amplfo_depthcc1=11`）已移到
        // `lfo_v1_cc_depth_out_of_range_is_clamped_with_a_warning`。
        for text in [
            "<region>sample=a.wav amplfo_depth=10.5",
            "<region>sample=a.wav amplfo_depth=-11",
            "<region>sample=a.wav pitchlfo_depth=1201",
            "<region>sample=a.wav fillfo_depth=-1201",
            "<region>sample=a.wav pitchlfo_freq=21",
            "<region>sample=a.wav pitchlfo_delay=101",
        ] {
            assert!(
                parse_text(text, &Default::default()).is_err(),
                "越界必须响亮报错：{text}"
            );
        }
    }

    #[test]
    fn lfo_v1_cc_depth_out_of_range_is_clamped_with_a_warning() {
        // ⭐ Wang 2026-11-18 裁决：`*_depthccN` / `*_freqccN` 是 CC 调制量
        // ⇒ 越界钳位到该族的值域端点 ＋ 一条 `ClampedModulationDepth` 告警
        // （freq 伴随域 ±200、amp depth 域 ±10），⛔ 不整份拒绝。
        let freq = parse_text(
            "<region>sample=a.wav amplfo_freqcc1=201",
            &Default::default(),
        )
        .expect("越界的 freq 调制量必须可装载");
        assert_eq!(
            freq.regions()[0].amplfo.freq_cc,
            vec![crate::lfo::LfoCcMod {
                cc: 1,
                delta: 200.0
            }]
        );
        assert!(
            freq.warnings().iter().any(|warning| matches!(
                warning,
                Warning::ClampedModulationDepth { opcode, value, clamped, .. }
                    if opcode == "amplfo_freqcc1" && value == "201" && clamped == "200"
            )),
            "钳位必须留下告警，实得 {:?}",
            freq.warnings()
        );
        let depth = parse_text(
            "<region>sample=a.wav amplfo_depthcc1=11",
            &Default::default(),
        )
        .expect("越界的 depth 调制量必须可装载");
        assert_eq!(
            depth.regions()[0].amplfo.depth_cc,
            vec![crate::lfo::LfoCcMod { cc: 1, delta: 10.0 }]
        );
        assert!(
            depth.warnings().iter().any(|warning| matches!(
                warning,
                Warning::ClampedModulationDepth { opcode, value, clamped, .. }
                    if opcode == "amplfo_depthcc1" && value == "11" && clamped == "10"
            )),
            "钳位必须留下告警，实得 {:?}",
            depth.warnings()
        );
    }

    #[test]
    fn lfo_generic_families_parse_targets_wave_and_steps() {
        let region = first_region(
            "<region>sample=a.wav lfo01_wave=6 lfo01_freq=2 lfo01_pitch=100              lfo01_cutoff=-300 lfo01_volume=2 lfo01_pitch_oncc11=22              lfo02_freq=1 lfo02_phase=0.5 lfo02_count=3 lfo02_resonance=4              lfo03_steps=2 lfo03_step01=100 lfo03_step02=-100 lfo03_freq=1 lfo03_pitch=50              lfo01_pan=50 lfo01_freq_smoothcc9=10",
        );
        assert_eq!(region.lfos.len(), 3, "pan/smoothcc 不产生条目");
        let (l1, l2, l3) = (&region.lfos[0], &region.lfos[1], &region.lfos[2]);
        assert_eq!(l1.index, 1);
        assert_eq!(l1.wave, crate::lfo::LfoWave::SawUp);
        assert_eq!(l1.freq, 2.0);
        assert_eq!(l1.pitch, 100.0);
        assert_eq!(l1.cutoff, -300.0);
        assert_eq!(l1.volume, 2.0);
        assert_eq!(
            l1.pitch_oncc,
            vec![crate::lfo::LfoCcMod {
                cc: 11,
                delta: 22.0
            }]
        );
        assert!(!l1.is_transparent());
        assert_eq!(l2.phase, 0.5);
        assert_eq!(l2.count, Some(3));
        assert_eq!(l2.resonance, 4.0);
        assert_eq!(l3.steps, vec![100.0, -100.0]);
        assert_eq!(l3.value_at(0.25, None), 1.0);
        // 未知目标不产生条目、坏 wave 响亮报错、phase 越界响亮报错。
        let pan_only = first_region("<region>sample=a.wav lfo01_pan=50");
        assert!(pan_only.lfos.is_empty());
        assert!(parse_text("<region>sample=a.wav lfo01_wave=9", &Default::default()).is_err());
        assert!(parse_text("<region>sample=a.wav lfo01_phase=2", &Default::default()).is_err());
        assert!(parse_text("<region>sample=a.wav lfo01_step01=101", &Default::default()).is_err());
    }

    #[test]
    fn amp_veltrack_defaults_to_the_specification_value_and_gives_identity_at_127() {
        // 规范表格：Default = 100（<https://sfzformat.com/opcodes/amp_veltrack/>）。
        let absent = first_region("<region>sample=a.wav");
        assert_eq!(absent.amp_veltrack, AMP_VELTRACK_DEFAULT);
        assert_eq!(absent.velocity_curve, None, "no amp_velcurve_N given");
        assert_eq!(absent.velocity_gain(127), 1.0);
        // 缺省 100 ⇒ 规范公式 (v/127)^2。
        let expected = (64.0f32 / 127.0) * (64.0 / 127.0);
        assert!((absent.velocity_gain(64) - expected).abs() <= 1.0e-6);

        // 显式 0 ⇒ 力度不改变振幅（教程：dynamics 由别的东西控制时设 0）。
        let off = first_region("<region>sample=a.wav amp_veltrack=0");
        assert_eq!(off.amp_veltrack, 0.0);
        assert_eq!(off.velocity_gain(64), 1.0);
    }

    #[test]
    fn amp_veltrack_out_of_range_is_an_explicit_error() {
        for value in ["101", "-100.5", "1e9"] {
            let error = parse_text(
                &format!("<region>sample=a.wav amp_veltrack={value}"),
                &Default::default(),
            )
            .expect_err("outside the -100..=100 range");
            assert!(
                matches!(error, SfzError::FloatOutOfRange { .. }),
                "value {value} gave {error:?}"
            );
        }
        // 边界值（含端点）合法。
        for value in ["-100", "100"] {
            parse_text(
                &format!("<region>sample=a.wav amp_veltrack={value}"),
                &Default::default(),
            )
            .expect("endpoints are inside the range");
        }
    }

    #[test]
    fn amp_velcurve_points_are_read_with_the_specification_endpoint_defaults() {
        let region = first_region("<region>sample=a.wav amp_velcurve_1=0.2 amp_velcurve_3=0.3");
        let curve = region.velocity_curve.as_ref().expect("explicit curve");
        assert_eq!(curve.points().first().map(|p| p.at), Some(0));
        assert_eq!(curve.points().first().map(|p| p.value), Some(0.0));
        assert_eq!(curve.points().last().map(|p| p.at), Some(127));
        assert_eq!(curve.points().last().map(|p| p.value), Some(1.0));
        // 规范原文算例：amp_velcurve_2 是 0.25。
        assert_eq!(region.velocity_gain(2), 0.25);
    }

    #[test]
    fn amp_velcurve_wins_over_amp_veltrack_when_both_are_given() {
        // 工程裁决：显式点表是「覆写标准曲线」而不是叠乘（出处见 velocity 模块文档）。
        // 登记语料里有 21 个文件同时给出两者，所以这条不是纯理论。
        let region = first_region("<region>sample=a.wav amp_veltrack=0 amp_velcurve_1=0.5");
        assert_eq!(region.amp_veltrack, 0.0, "the field is still carried");
        assert_eq!(
            region.velocity_gain(1),
            0.5,
            "the explicit table must win over amp_veltrack=0"
        );
        // 对照：同一条 region 去掉点表后，amp_veltrack=0 给出恒等。
        let without_curve = first_region("<region>sample=a.wav amp_veltrack=0");
        assert_eq!(without_curve.velocity_gain(1), 1.0);
    }

    #[test]
    fn amp_velcurve_follows_the_four_level_scope_chain() {
        // 优先级 region → group → master → global；同一 N 上内层胜。
        let region = first_region(
            "<global>amp_velcurve_64=0.1\n\
             <master>amp_velcurve_64=0.2 amp_velcurve_32=0.7\n\
             <group>amp_velcurve_64=0.3\n\
             <region>sample=a.wav amp_velcurve_64=0.4",
        );
        assert!(region.velocity_curve.is_some(), "explicit curve");
        assert_eq!(
            region.velocity_gain(64),
            0.4,
            "region wins over the other three"
        );
        assert_eq!(region.velocity_gain(32), 0.7, "master value survives");
    }

    #[test]
    fn amp_velcurve_index_and_value_ranges_are_enforced() {
        let index = parse_text(
            "<region>sample=a.wav amp_velcurve_128=0.5",
            &Default::default(),
        )
        .expect_err("N must be 0..=127");
        assert!(
            matches!(
                index,
                SfzError::VelocityCurveIndexOutOfRange { ref index, .. } if index == "128"
            ),
            "unexpected verdict: {index:?}"
        );

        // 数字但超出 u8：解析溢出也必须报同一个错误，而不是 panic 或静默丢弃。
        let overflow = parse_text(
            "<region>sample=a.wav amp_velcurve_99999999999999999999=0.5",
            &Default::default(),
        )
        .expect_err("a 20-digit index cannot be a u8");
        assert!(
            matches!(overflow, SfzError::VelocityCurveIndexOutOfRange { .. }),
            "unexpected verdict: {overflow:?}"
        );

        let value = parse_text(
            "<region>sample=a.wav amp_velcurve_1=1.5",
            &Default::default(),
        )
        .expect_err("amplitude must be 0..=1");
        assert!(
            matches!(
                value,
                SfzError::FloatOutOfRange {
                    min: 0.0,
                    max: 1.0,
                    ..
                }
            ),
            "unexpected verdict: {value:?}"
        );

        // 端点（含）合法。
        parse_text(
            "<region>sample=a.wav amp_velcurve_1=0 amp_velcurve_2=1",
            &Default::default(),
        )
        .expect("0 and 1 are inside the range");
    }

    #[test]
    fn amp_velcurve_non_numeric_value_uses_the_shared_float_errors() {
        let invalid = parse_text("<region>sample=a.wav amp_velcurve_1=x", &Default::default())
            .expect_err("not a number");
        assert!(
            matches!(invalid, SfzError::InvalidFloat { .. }),
            "unexpected verdict: {invalid:?}"
        );
        let non_finite = parse_text(
            "<region>sample=a.wav amp_velcurve_1=inf",
            &Default::default(),
        )
        .expect_err("not finite");
        assert!(
            matches!(non_finite, SfzError::NonFiniteFloat { .. }),
            "unexpected verdict: {non_finite:?}"
        );
    }

    #[test]
    fn names_that_only_look_like_amp_velcurve_are_ignored_like_any_unknown_opcode() {
        // 「未知不报错」口径与 `loccN` / `hiccN` 的识别函数一致：只有
        // `amp_velcurve_` + 全数字才按下标处理。
        let region = first_region(
            "<region>sample=a.wav amp_velcurve_foo=0.5 amp_velcurve_=0.5 amp_velcurve_1x=0.5",
        );
        assert_eq!(region.velocity_curve, None);
        assert_eq!(region.velocity_gain(64), region.veltrack_gain(64));
    }

    #[test]
    fn velocity_gain_is_deterministic_and_never_panics_over_the_whole_domain() {
        // 叶子 crate 红线：任意已解析输入都不得 panic，也不得产生 NaN / inf。
        let instrument = parse_text(
            "<region>sample=a.wav amp_veltrack=-100\n\
             <region>sample=b.wav amp_velcurve_0=0 amp_velcurve_127=1\n\
             <region>sample=c.wav amp_velcurve_1=0.4 amp_velcurve_63=1",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.len(), 3);
        for region in instrument.regions() {
            for velocity in 0u8..=127 {
                let gain = region.velocity_gain(velocity);
                assert!(
                    gain.is_finite(),
                    "velocity {velocity} on {} gave {gain}",
                    region.sample
                );
                assert_eq!(gain, region.velocity_gain(velocity), "not deterministic");
            }
        }
    }

    // ------------------------------------------------------------------
    // xfin_* / xfout_*（交叉淡化 → 振幅）
    // ------------------------------------------------------------------

    /// 固定 CC 读数的探针（判据用；`cc()` 是零分配的闭包）。
    fn cc_value(value: u8) -> impl Fn(u8) -> u8 {
        move |_| value
    }

    #[test]
    fn a_region_without_any_xf_opcode_has_no_crossfade_and_identity_gain() {
        let region = first_region("<region>sample=a.wav volume=-6");
        assert!(region.crossfades.is_empty());
        let query = RegionQuery::new(60, 100);
        assert_eq!(region.crossfade_gain(&query), 1.0);
    }

    #[test]
    fn a_lone_xfin_hicc_is_a_real_fade_in_from_zero() {
        // 语料里的主导写法（只给上界）：下界取 `xfin_loccN` 的规范 Default 0。
        let region = first_region("<region>sample=a.wav xfin_hicc1=100");
        assert_eq!(
            region.crossfades,
            vec![Crossfade::new(
                XfAxis::Cc(1),
                XfDirection::In,
                XfRange { low: 0, high: 100 },
                XfCurve::Power,
            )]
        );
        let probe = cc_value(0);
        assert_eq!(
            region.crossfade_gain(&RegionQuery::new(60, 100).with_cc(&probe)),
            0.0
        );
        let probe = cc_value(100);
        assert_eq!(
            region.crossfade_gain(&RegionQuery::new(60, 100).with_cc(&probe)),
            1.0
        );
        // 中点是等功率曲线 sqrt(0.5)，不是线性档的 0.5。
        let probe = cc_value(50);
        let half = region.crossfade_gain(&RegionQuery::new(60, 100).with_cc(&probe));
        assert!((half - 0.5f32.sqrt()).abs() <= 1.0e-6, "{half}");
    }

    #[test]
    fn a_lone_xfout_locc_is_a_real_fade_out_to_127() {
        // `xfout_locc1` 的 Default 取 127（整个 xfout 族一致），理由见 crate::crossfade。
        let region = first_region("<region>sample=a.wav xfout_locc1=64");
        assert_eq!(
            region.crossfades,
            vec![Crossfade::new(
                XfAxis::Cc(1),
                XfDirection::Out,
                XfRange { low: 64, high: 127 },
                XfCurve::Power,
            )]
        );
        let probe = cc_value(64);
        assert_eq!(
            region.crossfade_gain(&RegionQuery::new(60, 100).with_cc(&probe)),
            1.0
        );
        let probe = cc_value(127);
        assert_eq!(
            region.crossfade_gain(&RegionQuery::new(60, 100).with_cc(&probe)),
            0.0
        );
    }

    #[test]
    fn the_velocity_and_key_axes_use_the_query_fields() {
        // 力度轴用 `xfin_lovel` / `xfin_hivel` 的显式端点（语料里的动态层写法）。
        let velocity_fade =
            first_region("<region>sample=a.wav xfin_lovel=45 xfin_hivel=65 amp_veltrack=0");
        let query = RegionQuery::new(60, 45);
        assert_eq!(velocity_fade.crossfade_gain(&query), 0.0);
        let query = RegionQuery::new(60, 65);
        assert_eq!(velocity_fade.crossfade_gain(&query), 1.0);

        // 键盘轴用触发音号（`xfin_lokey` / `xfin_hikey`，语料里 0 次 ⇒ 规范完备性）。
        let key_fade =
            first_region("<region>sample=a.wav lokey=0 hikey=127 xfin_lokey=60 xfin_hikey=72");
        assert_eq!(key_fade.crossfade_gain(&RegionQuery::new(60, 100)), 0.0);
        assert_eq!(key_fade.crossfade_gain(&RegionQuery::new(72, 100)), 1.0);
        assert_eq!(key_fade.crossfade_gain(&RegionQuery::new(40, 100)), 0.0);
        assert_eq!(key_fade.crossfade_gain(&RegionQuery::new(100, 100)), 1.0);
    }

    #[test]
    fn a_missing_cc_state_leaves_the_cc_axis_at_identity() {
        // 与 CC 门控的严格策略不同：未提供状态只让该轴不贡献衰减，绝不静音整层。
        let region = first_region("<region>sample=a.wav xfin_hicc1=100");
        assert_eq!(region.crossfade_gain(&RegionQuery::new(60, 100)), 1.0);
    }

    #[test]
    fn several_crossfades_multiply_in_a_fixed_order() {
        // 顺序固定（键盘 in / out、力度 in / out、CC 升序 in、CC 升序 out），
        // 因此同一个体得到同一个 `Vec`（ARCH-DET-001）。
        let region = first_region(
            "<region>sample=a.wav xfout_hicc2=100 xfin_locc2=0 xfin_hicc1=100 \
             xfout_locc1=64 xfin_lovel=0 xfin_hivel=64 xfin_lokey=0 xfin_hikey=60",
        );
        let axes: Vec<(XfAxis, XfDirection)> = region
            .crossfades
            .iter()
            .map(|crossfade| (crossfade.axis, crossfade.direction))
            .collect();
        assert_eq!(
            axes,
            vec![
                (XfAxis::Key, XfDirection::In),
                (XfAxis::Velocity, XfDirection::In),
                (XfAxis::Cc(1), XfDirection::In),
                (XfAxis::Cc(2), XfDirection::In),
                (XfAxis::Cc(1), XfDirection::Out),
                (XfAxis::Cc(2), XfDirection::Out),
            ]
        );
        // 两段都生效时是**相乘**：CC1 的淡出段在 127 处归零，整条因此是 0；
        // 在 50 处只有淡入段在动，读数是等功率曲线的 sqrt(0.5)。
        let probe = cc_value(127);
        assert_eq!(
            region.crossfade_gain(&RegionQuery::new(60, 100).with_cc(&probe)),
            0.0
        );
        let probe = cc_value(50);
        let gain = region.crossfade_gain(&RegionQuery::new(60, 100).with_cc(&probe));
        assert!((gain - 0.5f32.sqrt()).abs() <= 1.0e-6, "{gain}");
    }

    #[test]
    fn the_curve_opcodes_are_per_axis_and_case_insensitive() {
        // `xf_cccurve` 落在 CC 轴上；缺省 `power` 是 sqrt。
        let linear =
            first_region("<region>sample=a.wav xfin_locc1=0 xfin_hicc1=100 xf_cccurve=GAIN");
        let probe = cc_value(25);
        let gain = linear.crossfade_gain(&RegionQuery::new(60, 100).with_cc(&probe));
        assert!((gain - 0.25).abs() <= 1.0e-6, "{gain}");

        // 力度轴**不**读 `xf_cccurve`：同一段在 `xf_velcurve=power`（缺省）下是 sqrt。
        let velocity =
            first_region("<region>sample=a.wav xfin_lovel=0 xfin_hivel=100 xf_cccurve=gain");
        let gain = velocity.crossfade_gain(&RegionQuery::new(60, 25));
        assert!((gain - 0.25f32.sqrt()).abs() <= 1.0e-6, "{gain}");
    }

    #[test]
    fn the_crossfade_opcodes_follow_the_four_level_scope_chain() {
        let instrument = parse_text(
            "<global>xfin_hicc1=100 xf_cccurve=gain\n\
             <master>xfin_hicc1=80\n\
             <group>xfin_locc1=20\n\
             <region>sample=a.wav xfin_hicc1=60",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(
            region.crossfades,
            vec![Crossfade::new(
                XfAxis::Cc(1),
                XfDirection::In,
                XfRange { low: 20, high: 60 },
                XfCurve::Gain,
            )],
            "region wins for the high endpoint, group supplies the low one, \
             and the global curve survives"
        );
    }

    #[test]
    fn a_curve_value_outside_the_whitelist_is_an_explicit_error() {
        let outcome = parse_text(
            "<region>sample=a.wav xfin_hicc1=100 xf_cccurve=linear",
            &Default::default(),
        );
        assert!(
            matches!(outcome, Err(SfzError::InvalidOption { ref opcode, .. }) if opcode == "xf_cccurve"),
            "unexpected verdict: {outcome:?}"
        );
    }

    #[test]
    fn xf_endpoints_and_cc_indices_are_range_checked_explicitly() {
        // 端点越界：明确 Err，不静默钳位。
        let outcome = parse_text("<region>sample=a.wav xfin_hicc1=128", &Default::default());
        assert!(
            matches!(
                outcome,
                Err(SfzError::IntegerOutOfRange {
                    ref opcode,
                    value: 128,
                    min: 0,
                    max: 127,
                    ..
                }) if opcode == "xfin_hicc1"
            ),
            "unexpected verdict: {outcome:?}"
        );
        let outcome = parse_text("<region>sample=a.wav xfout_lovel=-1", &Default::default());
        assert!(
            matches!(outcome, Err(SfzError::IntegerOutOfRange { .. })),
            "unexpected verdict: {outcome:?}"
        );
        // 非数字取值：明确 Err。
        let outcome = parse_text("<region>sample=a.wav xfin_hivel=loud", &Default::default());
        assert!(
            matches!(outcome, Err(SfzError::InvalidInteger { .. })),
            "unexpected verdict: {outcome:?}"
        );
        // CC 号 > 127 与畸形名字按未知 opcode 忽略（与 `loccN` / `hiccN` 同一条口径）；
        // 但**认得出来的**名字配空取值是明确 Err（与 `locc1=` 同一条口径）。
        let ignored =
            first_region("<region>sample=a.wav xfin_hicc131=10 xfin_hicc=10 xfin_hiccfoo=10");
        assert!(ignored.crossfades.is_empty(), "{:?}", ignored.crossfades);
        // 上界的**闭**性质：CC 127 是合法的 7-bit 值，必须被识别（不是被当成未知
        // opcode 丢掉）；128 才是越界。少了 127 这一半，判定 `cc <= 127` 与
        // `cc < 127` 就无从区分。
        let cc127 = first_region("<region>sample=a.wav xfin_hicc127=64");
        assert_eq!(
            cc127.crossfades,
            vec![Crossfade::new(
                XfAxis::Cc(127),
                XfDirection::In,
                XfRange { low: 0, high: 64 },
                XfCurve::Power,
            )],
            "xfin_hicc127 is a crossfade on CC 127"
        );
        let locc127 = first_region("<region>sample=a.wav xfout_locc127=10");
        assert_eq!(
            locc127.crossfades,
            vec![Crossfade::new(
                XfAxis::Cc(127),
                XfDirection::Out,
                XfRange { low: 10, high: 127 },
                XfCurve::Power,
            )],
            "xfout_locc127 is a crossfade on CC 127"
        );
        let cc128 = first_region("<region>sample=a.wav xfin_hicc128=10");
        assert!(
            cc128.crossfades.is_empty(),
            "128 is above the 7-bit CC domain: {:?}",
            cc128.crossfades
        );
        let outcome = parse_text("<region>sample=a.wav xfin_hicc1=", &Default::default());
        assert!(
            matches!(outcome, Err(SfzError::InvalidInteger { ref opcode, .. }) if opcode == "xfin_hicc1"),
            "unexpected verdict: {outcome:?}"
        );
    }

    #[test]
    fn a_cc_index_above_the_container_is_ignored_not_read_as_cc_zero() {
        // `parse_cc_crossfade_name` 用 `digits.parse::<u8>().ok()?` 读 CC 号：
        // 128..=255 能装进 `u8` 但越过 7-bit 域 ⇒ 忽略；256 以上连 `u8` 都装不下
        // ⇒ 同样忽略。把 `.ok()?` 放宽成「解析失败就取 0」会让 `xfin_hicc256` 静默变成
        // 「CC 0 上的一段淡化」—— 这是文件字节可达的（`xfin_hicc` 之后只要全是数字
        // 就进这条路径），而既有判据只到 131，看不见 256 这一档。
        let region =
            first_region("<region>sample=a.wav xfin_hicc256=10 xfin_hicc257=10 xfin_hicc99999=10");
        assert!(
            region.crossfades.is_empty(),
            "a CC index above the u8 container must be ignored: {:?}",
            region.crossfades
        );
        // 对照（非空证明）：上界 127 是合法 CC，必须被认出来。
        let cc127 = first_region("<region>sample=a.wav xfin_hicc127=10");
        assert_eq!(cc127.crossfades.len(), 1);
        assert_eq!(cc127.crossfades[0].axis, XfAxis::Cc(127));
    }

    #[test]
    fn a_degenerate_crossfade_range_is_preserved_and_stays_inactive() {
        // 两端同值：区间长度 0 ⇒ 不生效（不 panic、不除零、不改音量）。
        let region = first_region("<region>sample=a.wav xfout_locc1=64 xfout_hicc1=64");
        assert_eq!(
            region.crossfades,
            vec![Crossfade::new(
                XfAxis::Cc(1),
                XfDirection::Out,
                XfRange { low: 64, high: 64 },
                XfCurve::Power,
            )]
        );
        let probe = cc_value(64);
        assert_eq!(
            region.crossfade_gain(&RegionQuery::new(60, 100).with_cc(&probe)),
            1.0
        );
    }

    #[test]
    fn crossfade_gain_is_deterministic_and_never_panics_over_the_whole_domain() {
        // 叶子 crate 红线：任意已解析输入都不得 panic，也不得产生 NaN / inf。
        let instrument = parse_text(
            "<region>sample=a.wav xfin_lovel=0 xfin_hivel=127 xfin_hicc1=64\n\
             <region>sample=b.wav xfout_lovel=64 xfout_hivel=64 xfout_locc1=100\n\
             <region>sample=c.wav xfin_lokey=60 xfin_hikey=60",
            &Default::default(),
        )
        .expect("parses");
        // R93：先钉住被扫集合**非空**，否则下面四层循环可以整体真空通过。
        assert!(
            instrument.regions().len() >= 2,
            "the crossfade fixture must keep its regions (R93)"
        );
        for region in instrument.regions() {
            for note in [0u8, 1, 60, 127] {
                for velocity in [0u8, 1, 64, 127] {
                    for cc in [0u8, 1, 64, 127] {
                        let probe = cc_value(cc);
                        let query = RegionQuery::new(note, velocity).with_cc(&probe);
                        let gain = region.crossfade_gain(&query);
                        assert!(
                            gain.is_finite() && (0.0..=1.0).contains(&gain),
                            "{} gave {gain} at note {note} velocity {velocity} cc {cc}",
                            region.sample
                        );
                        assert_eq!(
                            gain.to_bits(),
                            region.crossfade_gain(&query).to_bits(),
                            "not deterministic"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_cc_crossfade_reads_the_cc_index_of_its_own_segment() {
        // 两个 CC 段挂在**不同**的 CC 号上（`xfin_locc1` / `xfin_hicc1` 与
        // `xfin_locc3` / `xfin_hicc3`），探针按编号给不同读数。上面那些判据的探针
        // 全是 `cc_value`（对任何编号都给同一个数），因此「求值时把段自己的 CC 号
        // 丢掉、恒读第 0 路」这个改写它们都观测不到。本条是唯一能观测到它的位置。
        let region = first_region(
            "<region>sample=a.wav xfin_locc1=0 xfin_hicc1=100 \
             xfin_locc3=0 xfin_hicc3=100 xf_cccurve=gain",
        );
        let probe = |cc: u8| match cc {
            1 => 25,
            3 => 75,
            _ => 0,
        };
        let gain = region.crossfade_gain(&RegionQuery::new(60, 100).with_cc(&probe));
        // 线性档：25/100 = 0.25、75/100 = 0.75，两段相乘是 0.1875（二进制精确）。
        // 链路只有整数→f32 转换、减、除与乘 ⇒ 裁决 ADR-0001 的 IEEE 精确类。
        assert_eq!(gain.to_bits(), (0.25f32 * 0.75).to_bits());
        // 非空证明：两段读到同一个读数（恒读第 0 路）时是 0.25 * 0.25，位型不同。
        assert_ne!(gain.to_bits(), (0.25f32 * 0.25).to_bits());
        assert_eq!(gain, 0.1875);
    }

    #[test]
    fn the_fade_out_key_and_velocity_skeletons_stay_fade_outs() {
        // 既有的键盘 / 力度判据只用 `xfin_*`（淡入）；CC 轴才有 `xfout_*` 的判据。
        // 键盘与力度两个轴的**淡出**骨架（`xfout_lokey` / `xfout_hikey` /
        // `xfout_lovel` / `xfout_hivel`）从未被读过，于是「把 `key_out` 当成淡入段
        // 压栈」这类改写没有任何判据能看见。这里四个端点全部给出，钉住轴、方向与端点。
        let region = first_region(
            "<region>sample=a.wav lokey=0 hikey=127 \
             xfout_lokey=40 xfout_hikey=100 xfout_lovel=20 xfout_hivel=110",
        );
        let axes: Vec<(XfAxis, XfDirection, XfRange)> = region
            .crossfades
            .iter()
            .map(|crossfade| (crossfade.axis, crossfade.direction, crossfade.range))
            .collect();
        assert_eq!(
            axes,
            vec![
                (
                    XfAxis::Key,
                    XfDirection::Out,
                    XfRange { low: 40, high: 100 }
                ),
                (
                    XfAxis::Velocity,
                    XfDirection::Out,
                    XfRange { low: 20, high: 110 }
                ),
            ]
        );
        // 规范正文（`xfout_lovel` / `xfout_loccN` 两页）：淡出在下界处满幅、
        // 上界处归零。两个轴同时落在端点时乘积逐位是 1.0 / 0.0。
        assert_eq!(region.crossfade_gain(&RegionQuery::new(40, 20)), 1.0);
        assert_eq!(region.crossfade_gain(&RegionQuery::new(100, 110)), 0.0);
    }

    #[test]
    fn the_key_and_velocity_curve_opcodes_are_not_cross_wired() {
        // 三条曲线 opcode 各自只作用于一个轴。既有判据只给 `xf_cccurve` 做过路由
        // （`the_curve_opcodes_are_per_axis_and_case_insensitive`），`xf_keycurve` 与
        // `xf_velcurve` 从未被钉过 —— 把其中一条写进另一个轴的变量也没有判据会红。
        let key_linear = first_region(
            "<region>sample=a.wav lokey=0 hikey=127 xfin_lokey=0 xfin_hikey=100 xf_keycurve=gain",
        );
        let gain = key_linear.crossfade_gain(&RegionQuery::new(25, 50));
        assert!(
            (gain - 0.25).abs() <= 1.0e-6,
            "key axis must use xf_keycurve: {gain}"
        );

        let velocity_linear =
            first_region("<region>sample=a.wav xfin_lovel=0 xfin_hivel=100 xf_velcurve=gain");
        let gain = velocity_linear.crossfade_gain(&RegionQuery::new(60, 25));
        assert!(
            (gain - 0.25).abs() <= 1.0e-6,
            "velocity axis must use xf_velcurve: {gain}"
        );

        // 串线反证：只给 `xf_velcurve=gain` 时键盘轴必须仍走缺省的等功率曲线
        // （缺省 `power` 在 0.25 处给 sqrt(0.25) = 0.5，不是线性档的 0.25）。
        let key_default = first_region(
            "<region>sample=a.wav lokey=0 hikey=127 xfin_lokey=0 xfin_hikey=100 xf_velcurve=gain",
        );
        let gain = key_default.crossfade_gain(&RegionQuery::new(25, 50));
        assert!(
            (gain - 0.25f32.sqrt()).abs() <= 1.0e-6,
            "xf_velcurve must not reach the key axis: {gain}"
        );

        // 反向反证：只给 `xf_keycurve=gain` 时力度轴必须仍走缺省的等功率曲线。
        let velocity_default =
            first_region("<region>sample=a.wav xfin_lovel=0 xfin_hivel=100 xf_keycurve=gain");
        let gain = velocity_default.crossfade_gain(&RegionQuery::new(60, 25));
        assert!(
            (gain - 0.25f32.sqrt()).abs() <= 1.0e-6,
            "xf_keycurve must not reach the velocity axis: {gain}"
        );
    }

    #[test]
    fn the_cc_curve_reaches_the_cc_fade_out_segments_too() {
        // 上面那条判据只给 `xfin_*`（淡入）段配过 `xf_cccurve`。淡入与淡出在
        // `read_crossfades` 里是两个独立的循环、各自选曲线，因此「淡出循环读错了曲线
        // 变量」这类改写没有判据能看见。`xfout_locc1=64` 归约成区间 `[64, 127]`：
        // 96 处的位置是 `32/63`，线性档给 `1 - 32/63`，等功率档给 `sqrt(1 - 32/63)`。
        // 链路只有整数→f32 转换、减、除与 `sqrt` ⇒ 裁决 ADR-0001 的 IEEE 精确类。
        let power = 1.0f32 - 32.0f32 / 63.0;
        let linear = first_region("<region>sample=a.wav xfout_locc1=64 xf_cccurve=gain");
        let gain = linear.crossfade_gain(&RegionQuery::new(60, 100).with_cc(&cc_value(96)));
        assert_eq!(gain.to_bits(), power.to_bits());
        // 非空证明：缺省的等功率曲线在同一点给出 `sqrt(1 - 32/63)`，位型不同。
        assert_ne!(power.to_bits(), power.sqrt().to_bits());

        // 串线反证：只给 `xf_velcurve=gain` 时，CC **淡出**段必须仍走缺省的等功率曲线。
        let not_wired = first_region("<region>sample=a.wav xfout_locc1=64 xf_velcurve=gain");
        let gain = not_wired.crossfade_gain(&RegionQuery::new(60, 100).with_cc(&cc_value(96)));
        assert_eq!(gain.to_bits(), power.sqrt().to_bits());
    }

    // ------------------------------------------------------------------
    // 类别 3：重新加载 / 重新打开之后与全新实例一致
    // ------------------------------------------------------------------

    /// 一份**每一类段头都在场**的语料：`<control>` / `<global>` / `<master>` /
    /// `<group>` / `<region>` / `<curve>` / `<effect>` / `<midi>`。
    ///
    /// 与 `CORPUS_CURVES` / `CORPUS_EFFECT` 的分工：那两条只带一类定义段，
    /// 本条同时带三类定义段与三层继承（`global` / `master` / `group`），用来测
    /// 「整结构」而不是某一刀切片。
    const CORPUS_ALL_SECTIONS: &str = "\
<control>default_path=samples/ set_cc7=100 label_cc1=Volume
<global>volume=-3 amp_veltrack=80 bend_up=300 bend_down=-300
<master>sw_last=36 sw_default=36
<group>key=36 seq_length=2 lovel=1 hivel=127
<region>seq_position=1 sample=k1.wav pitch_keycenter=48 xfin_locc1=0 xfin_hicc1=64
<region>seq_position=2 sample=k2.wav pitch_keycenter=48 loop_mode=loop_continuous loop_start=10 loop_end=200
<curve>curve_index=8
v000=0
v064=0.5
v127=1
<effect>bus=aux1 type=com.mda.Limiter param_offset=400 dsp_order=2 effect1=50
<midi>cc1=64 curve_index=8
<region>sample=a.wav trigger=release";

    /// 类别 3：同一份 `.sfz` 连续解析两次必须归约出**同一个结构**。
    ///
    /// 已有的判据里，`curve` / `effect` / `midi` 三条只比较各自的切片；
    /// `structured_random_input_never_panics_and_is_deterministic` 比较整结构的
    /// `Debug`，但输入是 96 字节的随机串。本条用一份每一类段头都在场的语料，
    /// 直接比较 [`Instrument`] 的 `PartialEq` —— 它包含 region 表、`<curve>` /
    /// `<effect>` / `<midi>` 三张定义段表、`<control>` 的两张乐器级表、
    /// `warnings` 与 [`Instrument::new`] 派生的 `key_buckets`。
    ///
    /// 先断言各类条目数，再比相等：否则「两份空结构相等」也能变绿。
    #[test]
    fn the_whole_instrument_is_structurally_equal_across_independent_parses() {
        let limits = ParseLimits::default();
        let first = parse_text(CORPUS_ALL_SECTIONS, &limits).expect("parses");
        let second = parse_text(CORPUS_ALL_SECTIONS, &limits).expect("parses");

        assert_eq!(first.regions().len(), 3, "regions");
        assert_eq!(first.curves().len(), 1, "curves");
        assert_eq!(first.effects().len(), 1, "effects");
        assert_eq!(first.midi_sections().len(), 1, "midi sections");
        assert_eq!(first.cc_labels().len(), 1, "control label_ccN");
        assert_eq!(first.cc_defaults().len(), 1, "control set_ccN");
        // ⭐ 2026-11-19：语料里那条 `<effect>` 声明现在**必然**产一条"未处理"告警
        // （DSP 未实现的响亮提示）；除此之外语料仍然干净。
        assert_eq!(
            first.warnings().len(),
            1,
            "the corpus is well formed apart from the declared <effect>: {:?}",
            first.warnings()
        );
        assert!(
            matches!(
                first.warnings()[0],
                crate::parser::Warning::EffectNotProcessed { .. }
            ),
            "唯一的告警必须是 EffectNotProcessed，实得 {:?}",
            first.warnings()[0]
        );

        assert_eq!(
            first, second,
            "the same bytes must reduce to the same structure"
        );
    }

    /// 类别 3：「重新打开」在本 crate 里的形态是把同一批字节再交给解析器一次。入口有两条
    /// —— 整段文本（[`parse_text`]）与已展开的片段表（[`parse_sources`]）。三条路径必须
    /// 归约出同一个结构：
    ///
    /// 1. 整段文本；
    /// 2. 同一批字节装进单条 [`SfzSource`]；
    /// 3. 同一批字节在段头边界切成两条 [`SfzSource`]，第二条的 `first_line` 接着第一条数。
    ///
    /// 第 3 条是真正的「重新打开」形态（`IncludeResolver` 交付的就是片段表），而
    /// `Region::source_line` 是结构里的一个字段 ⇒ 片段行号接不上就会在这里变红。
    /// 解析状态跨片段延续是 [`parse_sources`] 的文档契约，不是这条判据的疏漏。
    #[test]
    fn reopening_the_same_bytes_as_sources_reduces_to_the_same_structure() {
        let limits = ParseLimits::default();
        let whole = parse_text(CORPUS_ALL_SECTIONS, &limits).expect("parses");
        assert_eq!(whole.regions().len(), 3, "the fixture must not be empty");

        let single = [SfzSource {
            path: "instrument.sfz".to_string(),
            text: CORPUS_ALL_SECTIONS.to_string(),
            first_line: 1,
        }];
        let via_single = parse_sources(&single, &limits).expect("parses");
        assert_eq!(whole, via_single, "one source must equal the whole text");

        let split_at = CORPUS_ALL_SECTIONS.find("<effect>").expect("marker");
        let head = SfzSource {
            path: "instrument.sfz".to_string(),
            text: CORPUS_ALL_SECTIONS[..split_at].to_string(),
            first_line: 1,
        };
        let tail = SfzSource {
            path: "instrument.sfz".to_string(),
            text: CORPUS_ALL_SECTIONS[split_at..].to_string(),
            first_line: 1 + CORPUS_ALL_SECTIONS[..split_at].matches('\n').count(),
        };
        let split = [head, tail];
        let via_split = parse_sources(&split, &limits).expect("parses");
        assert_eq!(
            whole, via_split,
            "a two-way split of the same bytes must keep every line number"
        );
    }

    // ------------------------------------------------------------------
    // `<midi>` 的段隔离、总预算边界与 `is_empty` 的单条下界
    // ------------------------------------------------------------------

    #[test]
    fn a_second_midi_section_carries_only_its_own_opcodes() {
        // 「定义段不继承上一段」是这一族的判据本身：段头必须重置段内寄存器，
        // 否则第二个 `<midi>` 会把第一个的 opcode 再登记一遍（数据重复而不是丢失）。
        let instrument = parse_text(
            "<midi>cc1=64\n<midi>cc2=1\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        let sections = instrument.midi_sections();
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].len(), 1);
        assert_eq!(sections[0].opcodes()[0].name(), "cc1");
        assert_eq!(sections[1].len(), 1, "a new <midi> header starts empty");
        assert_eq!(sections[1].opcodes()[0].name(), "cc2");
        assert_eq!(sections[1].opcodes()[0].value(), "1");
    }

    #[test]
    fn a_single_opcode_midi_section_is_not_empty() {
        // `is_empty` 的边界是「零条」而不是「一条」：空段也登记，所以有 1 条 opcode
        // 的段必须读作非空 —— 否则消费方会把一条真实声明当成占位符。
        let instrument =
            parse_text("<midi>cc1=64\n<region>sample=a.wav", &Default::default()).expect("parses");
        let section = &instrument.midi_sections()[0];
        assert_eq!(section.len(), 1);
        assert!(!section.is_empty(), "one opcode is not an empty section");
        let empty =
            parse_text("<midi>\n<region>sample=a.wav", &Default::default()).expect("parses");
        assert!(empty.midi_sections()[0].is_empty());
    }

    #[test]
    fn the_midi_opcode_budget_boundary_is_exact() {
        // 总预算是**闭**上界：`max_midi_opcodes = n` 恰好放行 n 条，第 n + 1 条才 `Err`。
        let limits = ParseLimits {
            max_midi_opcodes: 2,
            ..ParseLimits::default()
        };
        let accepted =
            parse_text("<midi>cc1=64\n<midi>cc2=1", &limits).expect("exactly the budget fits");
        assert_eq!(accepted.midi_sections().len(), 2);
        let error = parse_text("<midi>cc1=64\n<midi>cc2=1\n<midi>cc3=2", &limits)
            .expect_err("one entry past the budget");
        assert!(
            matches!(error, SfzError::TooManyMidiOpcodes { limit: 2 }),
            "unexpected verdict: {error:?}"
        );
    }

    // ------------------------------------------------------------------
    // 第六批：`<global>` 复位、key 映射、seq 轮替、off_* 与 pan 的缺省、
    //         sample 路径、循环窗口与别名优先序
    // ------------------------------------------------------------------

    #[test]
    fn a_new_global_header_clears_master_and_group() {
        // 与「新 `<master>` 清空 `<group>`」同一条口径：新的 `<global>` 必须把
        // `master` 与 `group` 一起清空，否则上一个 master / group 段的取值会泄漏到
        // 下一个 `global` 段（映射会串味）。
        let instrument = parse_text(
            "<master>lokey=40\n<group>hikey=41\n<global>volume=0\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(
            region.lokey, 0,
            "the master value must not survive <global>"
        );
        assert_eq!(
            region.hikey, 127,
            "the group value must not survive <global>"
        );
    }

    #[test]
    fn a_one_character_default_path_is_kept() {
        // `default_path` 只在**空**时被丢弃（`filter(|path| !path.is_empty())`）：
        // 长度 1 的前缀是合法取值，必须参与拼接。
        let instrument = parse_text(
            "<control>\ndefault_path=A\n<region>sample=k.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.regions()[0].sample_path(), "A/k.wav");
    }

    #[test]
    fn an_empty_default_path_is_stored_as_absent() {
        // 空 `default_path` 必须等价于「没有 default_path」：`build_region` 的 `filter`
        // 与 `sample_path` 的 `!prefix.is_empty()` 是**两道**互为冗余的防线。
        // 这条判据同时钉住两道：字段层（第一行断言）与拼接结果（第二行断言）——
        // 单独打坏任一道都不可观测，两道同时打坏时第二行断言变红。
        let instrument = parse_text(
            "<control>\ndefault_path=\n<region>sample=k.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(instrument.regions()[0].default_path.as_deref(), None);
        assert_eq!(instrument.regions()[0].sample_path(), "k.wav");
    }

    #[test]
    fn key_zero_pins_the_whole_range_to_zero() {
        // `key=0` 是合法取值（`-1` 才是「不由音符触发」的哨兵）：推导出的
        // lokey / hikey / pitch_keycenter 三个字段都是 0。
        let region = first_region("<region>sample=a.wav key=0");
        assert_eq!(
            (region.lokey, region.hikey, region.pitch_keycenter),
            (0, 0, 0)
        );
    }

    #[test]
    fn pitch_keycenter_rejects_one_below_the_documented_floor() {
        // `pitch_keycenter` 的域是 `-127..=127`：`key=-1` 的哨兵语义不属于这个 opcode。
        let error = parse_text(
            "<region>sample=a.wav pitch_keycenter=-128",
            &Default::default(),
        )
        .expect_err("-128 is out of range");
        assert!(
            matches!(
                error,
                SfzError::IntegerOutOfRange {
                    min: -127,
                    max: 127,
                    ..
                }
            ),
            "unexpected verdict: {error:?}"
        );
    }

    #[test]
    fn the_outer_notes_of_the_key_range_are_still_bucketed() {
        // `key_buckets` 用 `clamp(0, 127)`：`lokey=0` 与 `hikey=127` 两个端点都必须能命中。
        let low = parse_text("<region>sample=a.wav lokey=0 hikey=0", &Default::default())
            .expect("parses");
        assert!(low.region_for(0, 100).is_some(), "note 0 with lokey=0");
        let high = parse_text(
            "<region>sample=a.wav lokey=127 hikey=127",
            &Default::default(),
        )
        .expect("parses");
        assert!(
            high.region_for(127, 100).is_some(),
            "note 127 with hikey=127"
        );
    }

    #[test]
    fn a_one_step_cycle_never_reaches_the_second_position() {
        // 周期由第一个匹配 region 的 `seq_length.max(1)` 决定：`seq_length=1` ⇒ target 恒为 1，
        // 因此 `seq_position=2` 的 region 永远不会被轮替选中。
        let instrument = parse_text(
            "<region>seq_position=1 seq_length=1 sample=a.wav\n\
             <region>seq_position=2 seq_length=1 sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        let pick = |occurrence: u64| {
            instrument
                .region_for_with(RegionQuery::new(60, 100).with_occurrence(occurrence))
                .map(|region| region.sample.to_string())
        };
        assert_eq!(pick(0).as_deref(), Some("a.wav"));
        assert_eq!(
            pick(1).as_deref(),
            Some("a.wav"),
            "a one-step cycle never reaches position 2"
        );
    }

    #[test]
    fn an_absent_seq_position_defaults_to_one() {
        // 缺省 `seq_position` 是 1（不是 0）：没写它的 region 必须能在周期起点被选中。
        let instrument = parse_text(
            "<region>seq_position=2 seq_length=2 sample=a.wav\n\
             <region>seq_length=2 sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        // 周期 = 2（第一个匹配 region 的 seq_length）；occurrence 0 ⇒ target 1 ⇒ 第二个 region。
        let picked = instrument
            .region_for_with(RegionQuery::new(60, 100).with_occurrence(0))
            .map(|region| region.sample.to_string());
        assert_eq!(picked.as_deref(), Some("b.wav"));
    }

    #[test]
    fn an_absent_seq_length_and_position_are_read_as_one() {
        // 两个 opcode 的缺省值都是 1（原样字段读数，不是 0）。
        let region = first_region("<region>sample=a.wav");
        assert_eq!((region.seq_length, region.seq_position), (1, 1));
        let explicit = first_region("<region>sample=a.wav seq_length=4 seq_position=3");
        assert_eq!((explicit.seq_length, explicit.seq_position), (4, 3));
    }

    #[test]
    fn a_region_outside_the_cycle_is_still_selectable() {
        // 第三个循环是兜底：没有任何 region 的 `seq_position` 命中 target 时，
        // 仍然返回第一个满足门控的 region（不是 None）。
        let instrument = parse_text(
            "<region>seq_position=2 seq_length=2 sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        // 周期 2：occurrence 0 ⇒ target 1，而唯一的 region 在位置 2 ⇒ 兜底必须命中它。
        let picked = instrument
            .region_for_with(RegionQuery::new(60, 100).with_occurrence(0))
            .map(|region| region.sample.to_string());
        assert_eq!(picked.as_deref(), Some("a.wav"));
    }

    #[test]
    fn a_zero_seq_length_never_panics_and_cycles_once() {
        // `seq_length=0` 可从文件解析出来（范围 0..=u32::MAX）。`max(1)` 把它读作
        // 「周期 1」，所以取模**不会**除以零 —— 这是叶子 crate 的硬约束。
        let instrument = parse_text(
            "<region>seq_position=1 seq_length=0 sample=a.wav\n\
             <region>seq_position=2 seq_length=0 sample=b.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            instrument.regions()[0].seq_length,
            0,
            "the raw value is kept"
        );
        for occurrence in 0..4u64 {
            let picked = instrument
                .region_for_with(RegionQuery::new(60, 100).with_occurrence(occurrence))
                .map(|region| region.sample.to_string());
            assert_eq!(picked.as_deref(), Some("a.wav"), "occurrence {occurrence}");
        }
    }

    #[test]
    fn rand_bounds_default_to_the_full_unit_interval() {
        // 缺省对 (0, 1)：规范表行 Default（lorand=0 / hirand=1）⇒ 不是门。
        let region = first_region("<region>sample=a.wav");
        assert_eq!((region.lorand, region.hirand), (0.0, 1.0));
        assert!(!region.has_rand_gate());
        // 显式值原样读入。
        let explicit = first_region("<region>sample=a.wav lorand=0.25 hirand=0.5");
        assert_eq!((explicit.lorand, explicit.hirand), (0.25, 0.5));
        assert!(explicit.has_rand_gate());
    }

    #[test]
    fn rand_bounds_follow_the_scope_chain() {
        // global 给下界、group 给上界、region 只覆写下界 ⇒ (0.3, 0.9)。
        let region = first_region(
            "<global>lorand=0.1\n\
             <group>hirand=0.9\n\
             <region>sample=a.wav lorand=0.3",
        );
        assert_eq!((region.lorand, region.hirand), (0.3, 0.9));
    }

    #[test]
    fn rand_bounds_out_of_range_are_loud_errors() {
        // 越界（不在 0..=1）⇒ FloatOutOfRange（与 `ampeg_*` 同口径，⛔ 不钳位）。
        for text in [
            "<region>sample=a.wav lorand=1.5",
            "<region>sample=a.wav lorand=-0.25",
            "<region>sample=a.wav hirand=1.01",
            "<region>sample=a.wav hirand=-1",
        ] {
            let outcome = parse_text(text, &Default::default());
            assert!(
                matches!(outcome, Err(SfzError::FloatOutOfRange { .. })),
                "`{text}` 必须 Err(FloatOutOfRange)，实得 {outcome:?}"
            );
        }
        // 认不出 ⇒ InvalidFloat；非有限 ⇒ NonFiniteFloat。
        assert!(matches!(
            parse_text("<region>sample=a.wav lorand=abc", &Default::default()),
            Err(SfzError::InvalidFloat { .. })
        ));
        assert!(matches!(
            parse_text("<region>sample=a.wav hirand=inf", &Default::default()),
            Err(SfzError::NonFiniteFloat { .. })
        ));
    }

    #[test]
    fn keytrack_opcodes_default_to_the_spec_values() {
        // 缺省三元组 (100, 0, 60)：规范表行 Default
        // （pitch_keytrack=100 音分/键、amp_keytrack=0 dB/键、amp_keycenter=60）
        // ⇒ 音高恒按半音、增益恒 1.0，与接线前逐位相同。
        let region = first_region("<region>sample=a.wav");
        assert_eq!(region.pitch_keytrack, PITCH_KEYTRACK_DEFAULT);
        assert_eq!(region.amp_keytrack, AMP_KEYTRACK_DEFAULT);
        assert_eq!(region.amp_keycenter, AMP_KEYCENTER_DEFAULT);
        // 显式值原样读入（负 pitch_keytrack 与小数 amp_keytrack 都是规范内形状）。
        let explicit = first_region(
            "<region>sample=a.wav pitch_keytrack=-100 amp_keytrack=-1.4 amp_keycenter=48",
        );
        assert_eq!(explicit.pitch_keytrack, -100);
        assert_eq!(explicit.amp_keytrack, -1.4);
        assert_eq!(explicit.amp_keycenter, 48);
        // 边界值合法：±1200 音分、-96 / +12 dB、0 / 127 键。
        let edges = first_region(
            "<region>sample=a.wav pitch_keytrack=1200 amp_keytrack=12 amp_keycenter=127",
        );
        assert_eq!(
            (
                edges.pitch_keytrack,
                edges.amp_keytrack,
                edges.amp_keycenter
            ),
            (1200, 12.0, 127)
        );
        let edges = first_region(
            "<region>sample=a.wav pitch_keytrack=-1200 amp_keytrack=-96 amp_keycenter=0",
        );
        assert_eq!(
            (
                edges.pitch_keytrack,
                edges.amp_keytrack,
                edges.amp_keycenter
            ),
            (-1200, -96.0, 0)
        );
    }

    #[test]
    fn keytrack_opcodes_follow_the_scope_chain() {
        // header 级（global / group）设定被 region 继承，region 可单独覆写。
        let inherited = first_region(
            "<global>pitch_keytrack=50 amp_keytrack=1.5\n\
             <group>amp_keycenter=48\n\
             <region>sample=a.wav",
        );
        assert_eq!(
            (
                inherited.pitch_keytrack,
                inherited.amp_keytrack,
                inherited.amp_keycenter
            ),
            (50, 1.5, 48)
        );
        let overridden = first_region(
            "<group>pitch_keytrack=50 amp_keytrack=1.5 amp_keycenter=48\n\
             <region>sample=a.wav pitch_keytrack=0 amp_keycenter=60",
        );
        assert_eq!(
            (
                overridden.pitch_keytrack,
                overridden.amp_keytrack,
                overridden.amp_keycenter
            ),
            (0, 1.5, 60)
        );
    }

    #[test]
    fn second_filter_stage_opcodes_are_parsed_and_gate_on_cutoff2() {
        // T-FIX-279：fil2_* 族必须被解析（此前全族落 UnknownOpcode 并被静默忽略）。
        let both = first_region(
            "<region>sample=a.wav fil_type=lpf_2p cutoff=1200 resonance=6              fil2_type=hpf_2p cutoff2=250 resonance2=3 fil2_keytrack=100              fil2_keycenter=72 fil2_veltrack=-200 fil2_gain=-3.5",
        );
        assert_eq!(both.fil2_type, FilterType::Highpass2p);
        assert_eq!(both.cutoff2, Some(250.0));
        assert_eq!(both.resonance2, 3.0);
        assert_eq!(both.fil2_keytrack, 100);
        assert_eq!(both.fil2_keycenter, 72);
        assert_eq!(both.fil2_veltrack, -200);
        assert_eq!(both.fil2_gain, -3.5);

        // 缺省：第二级 bypass（cutoff2 = None），⛔ 不因 fil2_type 出现就启用。
        let only_type = first_region("<region>sample=a.wav fil2_type=hpf_2p");
        assert_eq!(only_type.cutoff2, None);
        assert_eq!(only_type.fil2_type, FilterType::Highpass2p);

        let none = first_region("<region>sample=a.wav");
        assert_eq!(none.cutoff2, None);
        assert_eq!(none.fil2_type, FIL_TYPE_DEFAULT);
        assert_eq!(none.resonance2, RESONANCE_DEFAULT_DB);
        assert_eq!(none.fil2_keytrack, FIL_KEYTRACK_DEFAULT);
        assert_eq!(none.fil2_keycenter, FIL_KEYCENTER_DEFAULT);
        assert_eq!(none.fil2_veltrack, FIL_VELTRACK_DEFAULT);
        assert_eq!(none.fil2_gain, 0.0);
    }

    #[test]
    fn second_filter_stage_out_of_range_values_are_loud_errors() {
        // 与第一级同口径：越界响亮 Err，⛔ 不钳位、⛔ 不当 warning 吞掉。
        for (text, opcode) in [
            ("<region>sample=a.wav cutoff2=-1", "cutoff2"),
            ("<region>sample=a.wav resonance2=41", "resonance2"),
            ("<region>sample=a.wav fil2_keytrack=1201", "fil2_keytrack"),
            ("<region>sample=a.wav fil2_veltrack=9601", "fil2_veltrack"),
        ] {
            let error = parse_text(text, &Default::default()).expect_err("must be an error");
            let got = match &error {
                SfzError::FloatOutOfRange { opcode, .. } => opcode.clone(),
                SfzError::IntegerOutOfRange { opcode, .. } => opcode.clone(),
                other => panic!("opcode {opcode}: 期望越界错误，实得 {other:?}"),
            };
            assert_eq!(got, opcode, "错误必须点名越界的那个 opcode");
        }
    }

    #[test]
    fn keytrack_opcodes_out_of_range_are_loud_errors() {
        // pitch_keytrack 越出 -1200..=1200 ⇒ IntegerOutOfRange（read_i32 路径，⛔ 不钳位）。
        for text in [
            "<region>sample=a.wav pitch_keytrack=1201",
            "<region>sample=a.wav pitch_keytrack=-1201",
            "<region>sample=a.wav amp_keycenter=128",
            "<region>sample=a.wav amp_keycenter=-1",
        ] {
            let outcome = parse_text(text, &Default::default());
            assert!(
                matches!(outcome, Err(SfzError::IntegerOutOfRange { .. })),
                "`{text}` 必须 Err(IntegerOutOfRange)，实得 {outcome:?}"
            );
        }
        // amp_keytrack 越出 -96..=12 ⇒ FloatOutOfRange（与 `amp_veltrack` 同口径）。
        for text in [
            "<region>sample=a.wav amp_keytrack=12.5",
            "<region>sample=a.wav amp_keytrack=-96.5",
        ] {
            let outcome = parse_text(text, &Default::default());
            assert!(
                matches!(outcome, Err(SfzError::FloatOutOfRange { .. })),
                "`{text}` 必须 Err(FloatOutOfRange)，实得 {outcome:?}"
            );
        }
        // pitch_keytrack 是 integer 型：小数文本认不出 ⇒ 响亮错误（⛔ 不静默取整）。
        assert!(
            parse_text(
                "<region>sample=a.wav pitch_keytrack=99.5",
                &Default::default()
            )
            .is_err()
        );
    }

    #[test]
    fn filter_opcodes_default_to_a_disabled_filter() {
        // 规范缺省：`cutoff` 缺失 ＝ filter disabled（无数值缺省）；
        // 其余五个取各自表行缺省。类型缺省 `lpf_2p` 本身不激活处理。
        let region = first_region("<region>sample=a.wav");
        assert_eq!(region.fil_type, FilterType::Lowpass2p);
        assert_eq!(region.cutoff, None, "没有 `cutoff` ⇒ 滤波禁用");
        assert_eq!(region.resonance, 0.0);
        assert_eq!(region.fil_keytrack, 0);
        assert_eq!(region.fil_keycenter, 60);
        assert_eq!(region.fil_veltrack, 0);
    }

    #[test]
    fn filter_opcodes_are_read_verbatim_and_inherit() {
        let explicit = first_region(
            "<region>sample=a.wav cutoff=1000 resonance=6 fil_type=hpf_2p \
             fil_keytrack=100 fil_keycenter=E3 fil_veltrack=-1200",
        );
        assert_eq!(explicit.cutoff, Some(1000.0));
        assert_eq!(explicit.resonance, 6.0);
        assert_eq!(explicit.fil_type, FilterType::Highpass2p);
        assert_eq!(explicit.fil_keytrack, 100);
        // 音名写法（格式页示例 `fil_keycenter=E3`）：E3 = 52。
        assert_eq!(explicit.fil_keycenter, 52);
        assert_eq!(explicit.fil_veltrack, -1200);
        // 作用域链与其它 opcode 相同（global → region 覆盖）。
        let inherited = first_region("<global>cutoff=500 fil_type=bpf_2p\n<region>sample=a.wav");
        assert_eq!(inherited.cutoff, Some(500.0));
        assert_eq!(inherited.fil_type, FilterType::Bandpass2p);
        let overridden = first_region("<global>cutoff=500\n<region>sample=a.wav cutoff=250.5");
        assert_eq!(overridden.cutoff, Some(250.5));
        // `cutoff=0` 原样存 Some(0.0)：解析层不改写，"0 ＝ 禁用"的 ARIA
        // 口径归约在 playback 的 `filter_cutoff_hz`（见 Region::cutoff 文档）。
        assert_eq!(
            first_region("<region>sample=a.wav cutoff=0").cutoff,
            Some(0.0)
        );
    }

    #[test]
    fn filter_opcodes_out_of_range_are_loud_errors() {
        // 浮点族越界 ⇒ FloatOutOfRange（⛔ 不钳位）。
        for text in [
            "<region>sample=a.wav cutoff=-1",
            "<region>sample=a.wav resonance=40.5",
            "<region>sample=a.wav resonance=-0.5",
        ] {
            let outcome = parse_text(text, &Default::default());
            assert!(
                matches!(outcome, Err(SfzError::FloatOutOfRange { .. })),
                "`{text}` 必须 Err(FloatOutOfRange)，实得 {outcome:?}"
            );
        }
        // 整数族越界 ⇒ IntegerOutOfRange；`fil_keytrack` 负值按表 Range
        // （0..=1200）同样报错（与 sforzando 的分歧登记在常量文档）。
        for text in [
            "<region>sample=a.wav fil_keytrack=1201",
            "<region>sample=a.wav fil_keytrack=-1",
            "<region>sample=a.wav fil_keycenter=128",
            "<region>sample=a.wav fil_veltrack=9601",
            "<region>sample=a.wav fil_veltrack=-9601",
        ] {
            let outcome = parse_text(text, &Default::default());
            assert!(
                matches!(outcome, Err(SfzError::IntegerOutOfRange { .. })),
                "`{text}` 必须 Err(IntegerOutOfRange)，实得 {outcome:?}"
            );
        }
        // ⭐ T-FIX-278：**规范外**的未知 fil_type 仍响亮报错（⛔ 与规范内
        // 已实现的规范类型混为一谈）。
        for text in [
            "<region>sample=a.wav fil_type=bogus",
            "<region>sample=a.wav fil_type=lpf_9p",
        ] {
            let outcome = parse_text(text, &Default::default());
            assert!(
                matches!(outcome, Err(SfzError::InvalidOption { .. })),
                "`{text}` 必须 Err(InvalidOption)，实得 {outcome:?}"
            );
        }
        // 边界值全部合法。
        for text in [
            "<region>sample=a.wav resonance=40 fil_keytrack=1200 fil_veltrack=9600",
            "<region>sample=a.wav fil_veltrack=-9600 fil_keycenter=0",
            "<region>sample=a.wav fil_type=lpf_6p cutoff=0.5",
            // ⭐ 2026-11-19：`apf_1p` 进白名单后同样是合法值（此前被响亮拒绝）。
            "<region>sample=a.wav fil_type=apf_1p cutoff=1000",
            "<region>sample=a.wav fil_type=APF_1P cutoff=1000",
        ] {
            assert!(
                parse_text(text, &Default::default()).is_ok(),
                "`{text}` 在规范域边界内，必须解析成功"
            );
        }
    }

    /// ⭐ T-FIX-278：全部 23 个规范 `fil_type` 值都能解析、读数逐值正确。
    ///
    /// 修前有 12 个规范值落进 `InvalidOption` ⇒ 整份乐器装载失败；修后
    /// **规范外**字符串仍是响亮错误，规范内 23 个全部识别且全部有 DSP 实现
    /// （T-FIX-2006225 后 `unsupportedFilterTypes` 恒为空）。
    #[test]
    fn every_specification_filter_type_parses_and_reads_back() {
        assert_eq!(FilterType::OPTIONS.len(), 23, "规范 23 个值");
        let mut names = std::collections::BTreeSet::new();
        let mut implemented = 0usize;
        for (name, expected) in FilterType::OPTIONS {
            assert!(names.insert(*name), "`{name}` 重复登记");
            assert_eq!(expected.name(), *name, "name() 与白名单必须一一对应");
            let text = format!("<region>sample=a.wav fil_type={name} cutoff=1000");
            let region = first_region(&text);
            assert_eq!(region.fil_type, *expected, "`{name}` 读数必须逐值正确");
            assert_eq!(region.cutoff, Some(1000.0));
            if expected.is_implemented() {
                implemented += 1;
            }
        }
        assert_eq!(implemented, 23, "23 个规范类型全部有 DSP 实现");
        // T-FIX-2006225：最后 8 个（bpf_1p/brf_1p/*_sv/comb/pink）现已实现。
        for name in [
            "bpf_1p",
            "brf_1p",
            "lpf_2p_sv",
            "hpf_2p_sv",
            "bpf_2p_sv",
            "brf_2p_sv",
            "comb",
            "pink",
        ] {
            let text = format!("<region>sample=a.wav fil_type={name}");
            let region = first_region(&text);
            assert!(
                region.fil_type.is_implemented(),
                "`{name}` 必须登记为已实现"
            );
        }
        // 规范外字符串不许借"识别"混进来。
        for text in [
            "<region>sample=a.wav fil_type=pkf_4p",
            "<region>sample=a.wav fil_type=lsh_2p",
            "<region>sample=a.wav fil_type=",
        ] {
            assert!(
                matches!(
                    parse_text(text, &Default::default()),
                    Err(SfzError::InvalidOption { .. })
                ),
                "`{text}` 必须 Err(InvalidOption)"
            );
        }
    }

    /// ⭐ T-FIX-278：`fil_gain`（ARIA，dB）解析、缺省与作用域继承。
    #[test]
    fn fil_gain_is_read_verbatim_and_inherits() {
        assert_eq!(
            first_region("<region>sample=a.wav").fil_gain,
            FIL_GAIN_DEFAULT_DB,
            "规范缺省 0 dB"
        );
        let explicit = first_region("<region>sample=a.wav fil_type=lsh cutoff=150 fil_gain=-6.5");
        assert_eq!(explicit.fil_gain, -6.5);
        assert_eq!(explicit.fil_type, FilterType::LowShelf);
        let inherited =
            first_region("<global>fil_gain=3\n<region>sample=a.wav fil_type=hsh cutoff=800");
        assert_eq!(inherited.fil_gain, 3.0, "作用域链与其它 opcode 相同");
        // 非有限值是响亮错误（规范无 Range，只验有限）。
        assert!(matches!(
            parse_text("<region>sample=a.wav fil_gain=NaN", &Default::default()),
            Err(SfzError::NonFiniteFloat { .. })
        ));
        assert!(matches!(
            parse_text("<region>sample=a.wav fil_gain=inf", &Default::default()),
            Err(SfzError::NonFiniteFloat { .. })
        ));
    }

    #[test]
    fn a_reversed_rand_interval_is_an_empty_interval_not_an_error() {
        // `lorand > hirand` 与 `lovel > hivel` 同口径：不报错，区间为空 ⇒ 永不选中。
        let instrument = parse_text(
            "<region>sample=a.wav lorand=0.75 hirand=0.25",
            &Default::default(),
        )
        .expect("parses");
        for occurrence in 0..16u64 {
            assert!(
                instrument
                    .region_for_with(RegionQuery::new(60, 100).with_occurrence(occurrence))
                    .is_none(),
                "occurrence {occurrence} 不该选中空区间 region"
            );
        }
    }

    #[test]
    fn trigger_rand_stays_in_the_unit_interval_and_varies() {
        let mut seen = std::collections::BTreeSet::new();
        for occurrence in 0..2048u64 {
            let rand = trigger_rand(occurrence, 60, 1);
            assert!((0.0..1.0).contains(&rand), "rand {rand} 必须落在 [0, 1)");
            seen.insert(rand.to_bits());
        }
        // 2048 次派生在 2^24 的值域里应近乎全互异（哈希退化成立柱即红）。
        assert!(seen.len() > 1900, "distinct {} / 2048", seen.len());
        // 纯函数：同输入同输出（可复现的地基）。
        assert_eq!(trigger_rand(7, 60, 1), trigger_rand(7, 60, 1));
        assert_ne!(trigger_rand(7, 60, 1), trigger_rand(7, 61, 1));
    }

    #[test]
    fn two_region_random_round_robin_never_doubles_and_covers_both() {
        // 最小复现（原始缺陷：两段随机轮替被静默忽略 ⇒ 两层同相位叠加）。
        let instrument = parse_text(
            "<region>sample=a.wav hirand=0.25\n\
             <region>sample=b.wav lorand=0.25 hirand=0.5",
            &Default::default(),
        )
        .expect("parses");
        let mut picked_a = 0usize;
        let mut picked_b = 0usize;
        for occurrence in 0..256u64 {
            let rand = trigger_rand(occurrence, 60, 1);
            // 同次触发至多一个 region 接受这个随机数（区间不重叠）。
            let accepting = instrument
                .regions()
                .iter()
                .filter(|region| region.accepts_rand(rand))
                .count();
            assert!(
                accepting <= 1,
                "occurrence {occurrence} 有 {accepting} 个接受者"
            );
            // 选择结果与接受者一致：有人接受 ⇒ 恰选它；无人接受（落进
            // [0.5, 1) 的覆盖缝）⇒ 不发声（规范明示，⛔ 不兜底改选）。
            let picked = instrument
                .region_for_with(RegionQuery::new(60, 100).with_occurrence(occurrence))
                .map(|region| region.sample.to_string());
            match (accepting, picked.as_deref()) {
                (1, Some("a.wav")) => picked_a += 1,
                (1, Some("b.wav")) => picked_b += 1,
                (0, None) => {}
                other => panic!("occurrence {occurrence} 选择不一致：{other:?}"),
            }
        }
        assert!(picked_a > 0, "a.wav 应被选到过（256 次触发）");
        assert!(picked_b > 0, "b.wav 应被选到过（256 次触发）");
    }

    #[test]
    fn a_tiling_random_round_robin_picks_exactly_one_per_trigger() {
        // 两段首尾相接铺满 [0, 1)：每次触发恰好一个，两个都被选到过。
        let instrument = parse_text(
            "<region>sample=a.wav hirand=0.25\n\
             <region>sample=b.wav lorand=0.25",
            &Default::default(),
        )
        .expect("parses");
        let mut counts = [0usize; 2];
        for occurrence in 0..256u64 {
            let picked = instrument
                .region_for_with(RegionQuery::new(60, 100).with_occurrence(occurrence))
                .expect("铺满区间 ⇒ 每次必有命中");
            match &*picked.sample {
                "a.wav" => counts[0] += 1,
                "b.wav" => counts[1] += 1,
                other => panic!("未登记的 sample {other}"),
            }
        }
        assert!(counts[0] > 0 && counts[1] > 0, "两段都应被选到：{counts:?}");
    }

    #[test]
    fn rand_selection_is_reproducible_across_runs() {
        // 同一触发序列跑两遍 ⇒ 选择序列逐一相同（种子绑定，⛔ 不用真随机）。
        let instrument = parse_text(
            "<region>sample=a.wav hirand=0.25\n\
             <region>sample=b.wav lorand=0.25 hirand=0.5\n\
             <region>sample=c.wav lorand=0.5 hirand=0.75\n\
             <region>sample=d.wav lorand=0.75",
            &Default::default(),
        )
        .expect("parses");
        let sweep = |instrument: &Instrument<'_>| {
            (0..128u64)
                .map(|occurrence| {
                    instrument
                        .region_for_with(RegionQuery::new(60, 100).with_occurrence(occurrence))
                        .map(|region| region.sample.to_string())
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(sweep(&instrument), sweep(&instrument));
    }

    #[test]
    fn seq_and_rand_compose_as_in_the_spec_example() {
        // 规范示例（sfzformat lorand 页）：seq_length=2 先分两个子集，
        // 每个子集内 rand 四等分 ⇒ 每注恰好一个命中，且子集由 occurrence 定。
        let instrument = parse_text(
            "<region>sample=rr1.wav seq_length=2 seq_position=1 hirand=0.25\n\
             <region>sample=rr2.wav seq_length=2 seq_position=1 lorand=0.25 hirand=0.5\n\
             <region>sample=rr3.wav seq_length=2 seq_position=1 lorand=0.5 hirand=0.75\n\
             <region>sample=rr4.wav seq_length=2 seq_position=1 lorand=0.75\n\
             <region>sample=rr5.wav seq_length=2 seq_position=2 hirand=0.25\n\
             <region>sample=rr6.wav seq_length=2 seq_position=2 lorand=0.25 hirand=0.5\n\
             <region>sample=rr7.wav seq_length=2 seq_position=2 lorand=0.5 hirand=0.75\n\
             <region>sample=rr8.wav seq_length=2 seq_position=2 lorand=0.75",
            &Default::default(),
        )
        .expect("parses");
        let mut seen = std::collections::BTreeSet::new();
        for occurrence in 0..128u64 {
            let picked = instrument
                .region_for_with(RegionQuery::new(60, 100).with_occurrence(occurrence))
                .expect("规范示例每注恰好一个命中");
            assert_eq!(
                picked.seq_position,
                (occurrence % 2) as u32 + 1,
                "occurrence {occurrence} 的子集应由 seq 定"
            );
            assert!(
                picked.accepts_rand(trigger_rand(occurrence, 60, 1)),
                "occurrence {occurrence} 的命中必须通过本次随机门"
            );
            seen.insert(picked.sample.to_string());
        }
        assert_eq!(seen.len(), 8, "128 次触发应覆盖全部 8 个变体：{seen:?}");
    }

    #[test]
    fn the_default_group_and_off_by_are_zero() {
        let region = first_region("<region>sample=a.wav");
        assert_eq!(region.group, 0, "the default polyphony group is 0");
        assert_eq!(region.off_by, 0, "off_by closes nothing by default");
    }

    #[test]
    fn the_two_documented_group_aliases_are_read() {
        // `polyphony_group` 是 `group` 的别名、`offby` 是 `off_by` 的别名
        // （两条都登记在 `read_u32` 的 `alias` 参数里）。
        let polyphony = first_region("<region>sample=a.wav polyphony_group=7");
        assert_eq!(polyphony.group, 7);
        let offby = first_region("<region>sample=a.wav offby=9");
        assert_eq!(offby.off_by, 9);
    }

    #[test]
    fn the_pan_default_is_zero_and_the_value_is_verbatim() {
        // `pan` 缺省 0.0；取值以百分比原样带出（声相定律由调用方决定）。
        assert_eq!(first_region("<region>sample=a.wav").pan, 0.0);
        assert_eq!(first_region("<region>sample=a.wav pan=-100").pan, -100.0);
        assert_eq!(first_region("<region>sample=a.wav pan=100").pan, 100.0);
    }

    #[test]
    fn an_out_of_range_pan_is_clamped_at_load_time_with_a_warning() {
        // ⭐ **追加判据（Wang 2026-11-18 裁决）—— 修订的是上面
        // `the_pan_default_is_zero_and_the_value_is_verbatim` 的隐含口径**
        // （旧口径：越界 `pan` 原样透传、求值期才钳位）：越界静态 `pan`
        // 改为**装载期钳位 ＋ `ClampedStaticValue` 告警**；域内三条断言
        // 逐字未变（仍在上面那条测试里）。告警的完整钉法（载荷 / 去重 /
        // `position` / `width`）在集成判据 `tests/static_pan_clamp.rs`。
        let over = parse_text("<region>sample=a.wav pan=200", &Default::default())
            .expect("越界静态 pan 必须可装载（钳位、不拒载）");
        assert_eq!(over.regions()[0].pan, 100.0);
        assert_eq!(
            over.warnings(),
            &[Warning::ClampedStaticValue {
                line: 1,
                opcode: "pan".to_string(),
                value: "200".to_string(),
                clamped: "100".to_string(),
            }]
        );
        let under = parse_text("<region>sample=a.wav pan=-250", &Default::default())
            .expect("越界静态 pan 必须可装载（钳位、不拒载）");
        assert_eq!(under.regions()[0].pan, -100.0);
        assert_eq!(under.warnings().len(), 1);
    }

    #[test]
    fn an_empty_sample_is_not_a_region() {
        // `sample=` 有值但是空串 ⇒ 与「没有 sample」同一条路径：丢弃 + 警告。
        let instrument = parse_text("<region>sample=", &Default::default()).expect("parses");
        assert!(instrument.is_empty());
        assert!(
            instrument
                .warnings()
                .iter()
                .any(|w| matches!(w, Warning::RegionWithoutSample { .. }))
        );
    }

    #[test]
    fn a_slash_default_path_is_a_real_prefix() {
        // `default_path=/` 是合法前缀（不是空串）：拼接结果是 `/<sample>`。
        let rooted = parse_text(
            "<control>\ndefault_path=/\n<region>sample=k.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(rooted.regions()[0].sample_path(), "/k.wav");
        let bare = parse_text(
            "<control>\ndefault_path=Samples\n<region>sample=k.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(bare.regions()[0].sample_path(), "Samples/k.wav");
    }

    #[test]
    fn an_interior_slash_in_the_sample_still_joins_the_prefix() {
        // 判据是「**以** `/` 开头」（绝对路径），不是「含 `/`」：相对子路径必须拼接。
        let instrument = parse_text(
            "<control>\ndefault_path=Samples/\n<region>sample=kick/hard.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_eq!(
            instrument.regions()[0].sample_path(),
            "Samples/kick/hard.wav"
        );
    }

    #[test]
    fn the_loop_window_boundary_is_one_frame() {
        // `loop_end > loop_start` 是**严格**判据：长度 1 帧的窗口合法（`end = start + 1`）。
        let instrument = parse_text(
            "<region>sample=a.wav loop_mode=loop_continuous loop_start=5 loop_end=6",
            &Default::default(),
        )
        .expect("parses");
        let window = instrument.regions()[0]
            .loop_window()
            .expect("a one-frame window");
        assert_eq!((window.start, window.end), (5, 6));
        let degenerate = parse_text(
            "<region>sample=a.wav loop_mode=loop_continuous loop_start=5 loop_end=5",
            &Default::default(),
        )
        .expect("parses");
        assert!(degenerate.regions()[0].loop_window().is_none());
    }

    #[test]
    fn no_loop_and_one_shot_are_distinct_options() {
        // `no_loop` 与 `one_shot` 是两个不同的取值（后者让 note-off 不结束声部）。
        let no_loop = first_region("<region>sample=a.wav loop_mode=no_loop");
        assert_eq!(no_loop.loop_mode, LoopMode::NoLoop);
        assert_ne!(no_loop.loop_mode, LoopMode::OneShot);
        let one_shot = first_region("<region>sample=a.wav loop_mode=one_shot");
        assert_eq!(one_shot.loop_mode, LoopMode::OneShot);
    }

    #[test]
    fn the_loop_point_defaults_are_zero() {
        let region = first_region("<region>sample=a.wav loop_mode=loop_continuous");
        assert_eq!((region.loop_start, region.loop_end), (0, 0));
        // 只给一个端点时另一个仍是 0，因此单端点文件里的窗口仍然成立。
        let only_end = first_region("<region>sample=a.wav loop_mode=loop_continuous loop_end=8");
        assert_eq!((only_end.loop_start, only_end.loop_end), (0, 8));
        assert_eq!(
            only_end.loop_window().map(crate::playback::LoopWindow::len),
            Some(8)
        );
    }

    #[test]
    fn the_loop_mode_error_lists_exactly_the_option_table() {
        // 与 `the_off_mode_error_lists_exactly_the_option_table` 同一条机械对照：
        // 白名单必须与选项表逐项同序同名（少写一项否则不可观测）。
        let listed: Vec<&str> = LoopMode::ALLOWED.split(", ").collect();
        let table: Vec<&str> = LoopMode::OPTIONS.iter().map(|(text, _)| *text).collect();
        assert_eq!(listed, table, "ALLOWED must mirror the option table");
        assert_eq!(
            LoopMode::ALLOWED,
            "no_loop, one_shot, loop_continuous, loop_sustain"
        );
    }

    #[test]
    fn the_legacy_loop_point_spellings_are_read() {
        // `loopstart` / `loopend` 是 `loop_start` / `loop_end` 的旧拼写
        // （别名登记在 `read_u32` 的 `alias` 参数里）。
        let region =
            first_region("<region>sample=a.wav loop_mode=loop_continuous loopstart=3 loopend=9");
        assert_eq!((region.loop_start, region.loop_end), (3, 9));
    }

    #[test]
    fn loop_count_and_loop_crossfade_are_read_with_aliases() {
        // ⭐ T-FIX-282：缺省 `loop_count = 0`（无限）／`loop_crossfade = 0.0`（硬切）。
        let bare = first_region("<region>sample=a.wav loop_mode=loop_continuous");
        assert_eq!((bare.loop_count, bare.loop_crossfade), (0, 0.0));
        // 取值与别名（`loopcount` / `loopcrossfade`，与 `loopstart` 同款）。
        let region = first_region(
            "<region>sample=a.wav loop_mode=loop_continuous loop_count=3 loop_crossfade=0.01",
        );
        assert_eq!((region.loop_count, region.loop_crossfade), (3, 0.01));
        let aliased = first_region(
            "<region>sample=a.wav loop_mode=loop_continuous loopcount=5 loopcrossfade=250ms",
        );
        // ⚠ `10ms` 的 f32 乘积是 `0.010000001` ≠ 字面 `0.01`；用 250ms（精确 0.25）。
        assert_eq!((aliased.loop_count, aliased.loop_crossfade), (5, 0.25));
        // 规范名胜出（与 `the_canonical_spelling_wins_for_every_aliased_opcode` 同口径）。
        let both = first_region(
            "<region>sample=a.wav loop_mode=loop_continuous loop_count=3 loopcount=9 \
             loop_crossfade=0.02 loopcrossfade=0.5",
        );
        assert_eq!((both.loop_count, both.loop_crossfade), (3, 0.02));
    }

    #[test]
    fn loop_count_and_loop_crossfade_reject_bad_values_loudly() {
        // 负次数 ⇒ 明确 Err（`read_u32` 的域 `0..=u32::MAX`，⛔ 不钳位、不静默）。
        let err = parse_text(
            "<region>sample=a.wav loop_mode=loop_continuous loop_count=-1",
            &Default::default(),
        )
        .expect_err("负 `loop_count` 必须响亮");
        assert!(err.to_string().contains("loop_count"), "实得 {err}");
        // 负淡化 ⇒ `InvalidDuration`；非有限／认不出／百分号 ⇒ 各自的明确 Err。
        for bad in [
            "loop_crossfade=-0.01",
            "loop_crossfade=inf",
            "loop_crossfade=abc",
            "loop_crossfade=50%",
        ] {
            let text = format!("<region>sample=a.wav loop_mode=loop_continuous {bad}");
            let err =
                parse_text(&text, &Default::default()).expect_err("非法 `loop_crossfade` 必须响亮");
            assert!(
                err.to_string().contains("loop_crossfade"),
                "`{bad}` 实得 {err}"
            );
        }
        // 超长淡化（> 100 s）⛔ 不在解析期拒载：规范没给上界，渲染期按窗口钳。
        let long =
            first_region("<region>sample=a.wav loop_mode=loop_continuous loop_crossfade=250");
        assert_eq!(long.loop_crossfade, 250.0);
    }

    #[test]
    fn count_is_parsed_as_own_field_not_loop_count() {
        // ⭐ T-FIX-645：`count` 是独立字段（⛔ 不是 `loop_count` 的别名）；解析后
        // 不再落 `UnknownOpcode` 警告。
        let instrument = parse_text(
            "<region>sample=a.wav count=3 loop_count=5",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!(region.count, Some(3));
        assert_eq!(
            region.loop_count, 5,
            "`loop_count` 原样保留、⛔ 不被 `count` 改写"
        );
        assert!(
            instrument.warnings().is_empty(),
            "`count` 已建模 ⇒ 必须不再报 UnknownOpcode（也不得报别的告警），实得 {:?}",
            instrument.warnings()
        );
    }

    #[test]
    fn count_forces_one_shot_and_kills_the_loop_window() {
        // ⭐ T-FIX-645：`count` 给出 ⇒ 生效模式强制 `one_shot`（规范逐字），窗口恒 `None`；
        // 存的原样取值不动（`loop_mode` 仍是文件写的 `loop_continuous`）。
        let region = first_region(
            "<region>sample=a.wav count=3 loop_mode=loop_continuous loop_start=10 loop_end=200 \
             loop_count=7",
        );
        assert_eq!(region.effective_count(), Some(3));
        assert_eq!(region.effective_loop_mode(), LoopMode::OneShot);
        assert_eq!(region.loop_mode, LoopMode::LoopContinuous, "原样取值不动");
        assert_eq!(region.loop_count, 7, "原样取值不动");
        assert_eq!(region.loop_window(), None, "`count` 重复整段、不是窗口");
        let spec = region.playback_spec(60, 127, crate::playback::RenderRates::default());
        assert_eq!(spec.count, Some(3));
        assert_eq!(spec.loop_mode, LoopMode::OneShot);
        assert_eq!(spec.loop_window, None);
        assert!(spec.ignores_note_off(), "`count` 必须忽略 note-off");
    }

    #[test]
    fn count_zero_is_absent_and_respects_loop_mode() {
        // ⭐ T-FIX-645：`count=0` 取 ARIA 口径 —— 等价于未给出（见 `Region::count`）：
        // 不强制 `one_shot`、`loop_mode` 照旧生效。
        let region = first_region(
            "<region>sample=a.wav count=0 loop_mode=loop_continuous loop_start=10 loop_end=200",
        );
        assert_eq!(region.count, Some(0), "存的仍是文件写的 0");
        assert_eq!(region.effective_count(), None);
        assert_eq!(region.effective_loop_mode(), LoopMode::LoopContinuous);
        assert!(region.loop_window().is_some(), "`count=0` 时窗口照旧成立");
        let spec = region.playback_spec(60, 127, crate::playback::RenderRates::default());
        assert_eq!(spec.count, None);
        assert_eq!(spec.loop_mode, LoopMode::LoopContinuous);
    }

    #[test]
    fn count_one_forces_one_shot_but_plays_once() {
        // 规范逐字："count=1 will play the sample once, so it's effectively the same
        // as setting loop_mode=one_shot." ⇒ 生效值是 `Some(1)`、模式是 `one_shot`。
        let region = first_region("<region>sample=a.wav count=1");
        assert_eq!(region.effective_count(), Some(1));
        assert_eq!(region.effective_loop_mode(), LoopMode::OneShot);
        let spec = region.playback_spec(60, 127, crate::playback::RenderRates::default());
        assert_eq!(spec.count, Some(1));
    }

    #[test]
    fn count_rejects_bad_values_loudly() {
        // 负值／非整数／小数／超 `u32` ⇒ 明确 `Err`（`read_u32` 的域，⛔ 不钳位、不静默）。
        for bad in ["count=-1", "count=abc", "count=1.5", "count=4294967296"] {
            let text = format!("<region>sample=a.wav {bad}");
            let err = parse_text(&text, &Default::default()).expect_err("非法 `count` 必须响亮");
            assert!(err.to_string().contains("count"), "`{bad}` 实得 {err}");
        }
    }

    #[test]
    fn the_canonical_spelling_wins_for_every_aliased_opcode() {
        // 别名对共用「规范名先查」的口径：两个拼写同时出现时规范名胜出。
        let volume = first_region("<region>sample=a.wav volume=-6 gain=-12");
        assert_eq!(volume.volume, -6.0, "volume wins over gain");
        let loop_mode =
            first_region("<region>sample=a.wav loop_mode=loop_sustain loopmode=loop_continuous");
        assert_eq!(loop_mode.loop_mode, LoopMode::LoopSustain);
        let loop_start =
            first_region("<region>sample=a.wav loop_mode=loop_continuous loop_start=2 loopstart=7");
        assert_eq!(loop_start.loop_start, 2);
        let loop_end =
            first_region("<region>sample=a.wav loop_mode=loop_continuous loop_end=8 loopend=3");
        assert_eq!(loop_end.loop_end, 8);
        let group = first_region("<region>sample=a.wav group=1 polyphony_group=2");
        assert_eq!(group.group, 1);
        let off_by = first_region("<region>sample=a.wav off_by=3 offby=4");
        assert_eq!(off_by.off_by, 3);
    }

    #[test]
    fn sample_path_borrows_when_there_is_no_prefix() {
        // 无前缀时 `sample_path` 必须**零拷贝**返回（`Cow::Borrowed`）；有前缀时才拥有。
        // 这条口径同时让调用方能区分「原样返回」与「拼接结果」。
        let plain = first_region("<region>sample=k.wav");
        assert!(matches!(plain.sample_path(), Cow::Borrowed(_)));
        let prefixed = first_region("<control>\ndefault_path=S/\n<region>sample=k.wav");
        assert!(matches!(prefixed.sample_path(), Cow::Owned(_)));
    }

    #[test]
    fn a_hand_built_region_with_an_empty_sample_keeps_the_prefix_join() {
        // `Region` 的字段是 `pub`：手工构造的空 `sample` 是到达该分支的**唯一**方式
        // （解析路径由 `an_empty_sample_is_not_a_region` 挡住）。
        let mut bare = region(60, 1, 1);
        bare.sample = Cow::Borrowed("");
        assert_eq!(bare.sample_path(), "");
        let mut prefixed = bare.clone();
        prefixed.default_path = Some(Cow::Borrowed("S"));
        assert_eq!(
            prefixed.sample_path(),
            "S/",
            "an empty sample still takes the prefix and its separator"
        );
    }

    // ------------------------------------------------------------------
    // 第七批：CC 门控的上界闭合、sample 路径的「不清洗」口径
    // ------------------------------------------------------------------

    #[test]
    fn a_cc_gate_upper_bound_is_inclusive() {
        // `hiccN=V` 把上界设为 V，且上下界都是**闭**的：`cc == V` 必须放行。
        let region = first_region("<region>sample=a.wav hicc64=64");
        assert!(region.cc_gates_ok(|_| 64), "the upper bound is inclusive");
        assert!(
            !region.cc_gates_ok(|_| 65),
            "one past the bound is excluded"
        );
        assert!(region.cc_gates_ok(|_| 0));
        // 下界同样是闭的。
        let low = first_region("<region>sample=a.wav locc64=64");
        assert!(low.cc_gates_ok(|_| 64), "the lower bound is inclusive");
        assert!(!low.cc_gates_ok(|_| 63));
    }

    #[test]
    fn sample_paths_are_rejected_outside_the_instrument_root() {
        // 连接口分两层：
        // * `sample_path()` 仍是纯词法拼接（历史调用方与引擎表键继续可用）；
        // * 任何要读文件系统的调用方必须用 `sample_path_checked()`，绝对路径与 `..`
        //   一律响亮拒绝（P1-6）。
        for bad in ["../x.wav", "/abs/x.wav", "C:/abs/x.wav", "sub/../../x.wav"] {
            let source = format!("<region>sample={bad}");
            let region = first_region(&source);
            assert_eq!(
                region.sample_path(),
                bad,
                "legacy lexical join is unchanged"
            );
            let error = region
                .sample_path_checked()
                .expect_err("escaping sample path must be rejected");
            assert!(
                matches!(
                    error,
                    SfzError::SampleAbsolutePath { .. } | SfzError::SampleEscape { .. }
                ),
                "unexpected verdict for {bad:?}: {error:?}"
            );
        }
        for good in ["sub\\x.wav", "a\u{1}b.wav", "x.wav"] {
            let source = format!("<region>sample={good}");
            let region = first_region(&source);
            assert_eq!(
                region
                    .sample_path_checked()
                    .expect("relative path is allowed"),
                good,
                "normal relative path must be unchanged"
            );
        }
        let prefixed = first_region("<control>\ndefault_path=S/\n<region>sample=../x.wav");
        let error = prefixed
            .sample_path_checked()
            .expect_err("a `..` introduced through the prefix join is still an escape");
        assert!(matches!(error, SfzError::SampleEscape { .. }));
    }

    #[test]
    fn the_sample_path_matrix_is_pinned() {
        // `sample_path()` 是**纯函数**：拼接规则只有两条 ——
        // ① 前缀为空 ⇒ 原样返回 `sample`；② `sample` 以 `/` 开头 ⇒ 视为绝对路径，不拼前缀；
        // 否则拼「前缀 + 分隔符 + sample」，分隔符在前缀已以 `/` 结尾时是空串。
        // 下表把每一格的取值**逐字**钉住（含空串、单字符、双斜杠、反斜杠、`..`、控制字符）。
        //
        // (default_path, sample, expected)
        let cases: &[(Option<&str>, &str, &str)] = &[
            // 无前缀：原样。
            (None, "", ""),
            (None, "k.wav", "k.wav"),
            (None, "/abs/k.wav", "/abs/k.wav"),
            (None, "sub/k.wav", "sub/k.wav"),
            (None, "..", ".."),
            (None, "..\\k.wav", "..\\k.wav"),
            (None, "\\k.wav", "\\k.wav"),
            (None, "a\u{1}b.wav", "a\u{1}b.wav"),
            // 空前缀（解析期已被丢弃 ⇒ `None`，见 `an_empty_default_path_is_stored_as_absent`）。
            (Some(""), "k.wav", "k.wav"),
            // 单字符前缀：补一个分隔符。
            (Some("A"), "", "A/"),
            (Some("A"), "k.wav", "A/k.wav"),
            (Some("A"), "/abs/k.wav", "/abs/k.wav"),
            // 以 `/` 结尾的前缀：不再补分隔符（因此 `A//` 会留下双斜杠）。
            (Some("A/"), "k.wav", "A/k.wav"),
            (Some("A//"), "k.wav", "A//k.wav"),
            // 以反斜杠结尾的前缀**不**算分隔符（只认 `/`）。
            (Some("A\\"), "k.wav", "A\\/k.wav"),
            // 前缀本身是 `/`：结果是绝对路径。
            (Some("/"), "k.wav", "/k.wav"),
            // 前缀含 `..`：原样保留，不做规范化。
            (Some("../s"), "k.wav", "../s/k.wav"),
            // 前缀含控制字符：原样。
            (Some("a\u{1}"), "k.wav", "a\u{1}/k.wav"),
            // sample 含内部 `/`：仍然拼前缀（只有**开头**的 `/` 才算绝对）。
            (Some("S/"), "sub/k.wav", "S/sub/k.wav"),
            (Some("S"), "sub/deep/k.wav", "S/sub/deep/k.wav"),
            // sample 含 `..`：原样拼接。
            (Some("S/"), "../k.wav", "S/../k.wav"),
        ];
        for (prefix, sample, expected) in cases {
            let mut region = region(60, 1, 1);
            region.default_path = prefix.map(Cow::Borrowed);
            region.sample = Cow::Borrowed(sample);
            assert_eq!(
                region.sample_path(),
                *expected,
                "sample_path(prefix={prefix:?}, sample={sample:?})"
            );
        }
    }

    // ------------------------------------------------------------------
    // 第九批：`sw_lokey` / `sw_hikey`（调用方数据）与 `Warning` 的
    //         line / 载荷（`Warning` 没有 `Display`，`Debug` 是唯一通道）
    // ------------------------------------------------------------------

    #[test]
    fn the_keyswitch_range_defaults_to_the_whole_keyboard() {
        // `sw_lokey` / `sw_hikey` 是**调用方数据**：`keyswitch_ok` 的文档写明
        // 「`last` 是 `[sw_lokey, sw_hikey]` 范围内最后按下的音（调用方负责过滤）」，
        // 本 crate **从不读**这两个字段 ⇒ 它们的解析值只能由判据守。
        let region = first_region("<region>sample=a.wav");
        assert_eq!((region.sw_lokey, region.sw_hikey), (0, 127));
        let explicit = first_region("<region>sample=a.wav sw_lokey=36 sw_hikey=48");
        assert_eq!((explicit.sw_lokey, explicit.sw_hikey), (36, 48));
        // 域 `0..=127` 的两个端点都合法，且两端可以相等。
        let zero = first_region("<region>sample=a.wav sw_lokey=0 sw_hikey=0");
        assert_eq!((zero.sw_lokey, zero.sw_hikey), (0, 0));
        let top = first_region("<region>sample=a.wav sw_lokey=127 sw_hikey=127");
        assert_eq!((top.sw_lokey, top.sw_hikey), (127, 127));
    }

    #[test]
    fn the_keyswitch_range_follows_the_scope_chain_and_is_range_checked() {
        // 两个端点**各自独立**地沿 `region → group → master → global` 解析：
        // 这里 `sw_lokey` 来自 `<global>`、`sw_hikey` 来自 `<group>`。
        let instrument = parse_text(
            "<global>sw_lokey=10 sw_hikey=100\n<group>sw_hikey=90\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        let region = &instrument.regions()[0];
        assert_eq!((region.sw_lokey, region.sw_hikey), (10, 90));
        // 越界是明确 `Err`（`IntegerOutOfRange`），不是静默钳位。
        for bad in ["sw_lokey=128", "sw_hikey=-1"] {
            let error = parse_text(&format!("<region>sample=a.wav {bad}"), &Default::default())
                .expect_err("out of range");
            assert!(
                matches!(
                    error,
                    SfzError::IntegerOutOfRange {
                        min: 0,
                        max: 127,
                        ..
                    }
                ),
                "unexpected verdict for {bad}: {error:?}"
            );
        }
    }

    #[test]
    fn every_reachable_warning_carries_its_line_and_payload() {
        // ⚠️ `Warning` **没有** `Display` 实现（登记为 API 缺口），所以 `line` 与载荷就是
        // 调用方唯一的定位信息。此前：`IncludeIgnored` / `RegionWithoutSample` 只以
        // `{ .. }` 匹配（`line` 从未断言），而 `UnknownDirective` / `UndefinedMacro` /
        // `MalformedDefine` **一个断言都没有**。这里让 6 个可达变体落在**不同行**上，
        // 逐条钉住 line 与载荷（第 8 个变体 `Truncated` 不可达，见报告）。
        let instrument = parse_text(
            "<sample>key=1\n#bogus\n$NOPE=1\n#include \"x.sfz\"\n#define $\n#define noDollar\n<region>key=1\n",
            &Default::default(),
        )
        .expect("warnings never fail the parse");
        assert_eq!(
            instrument.warnings().to_vec(),
            vec![
                Warning::IgnoredHeader {
                    line: 1,
                    name: "sample".to_string()
                },
                Warning::UnknownDirective {
                    line: 2,
                    text: "bogus".to_string()
                },
                Warning::UndefinedMacro {
                    line: 3,
                    name: "NOPE".to_string()
                },
                Warning::IncludeIgnored { line: 4 },
                // `#define $`：有 `$` 但名字为空（`handle_define` 的第二处告警）。
                Warning::MalformedDefine { line: 5 },
                // `#define noDollar`：连 `$` 都没有（`handle_define` 的第一处告警）。
                Warning::MalformedDefine { line: 6 },
                Warning::RegionWithoutSample { line: 7 },
            ]
        );
        assert!(instrument.is_empty(), "no region survives these lines");
    }

    // ------------------------------------------------------------------
    // 第十一批（R58）：凡判据体依赖某个 `==`，必须在**同一个 `==`** 上有反向断言
    // ------------------------------------------------------------------

    #[test]
    fn instrument_equality_discriminates_different_reductions() {
        // 背景（裁决 R58）：`assert_eq!(whole, via_split)` 这类判据只有在 `Instrument` 的
        // `==` **真的有牙**时才有意义 —— 把 `PartialEq` 削弱成「恒真」会让它们**同时变空
        // 而一条都不红**。因此这里在**同一个 `==`** 上放反向断言。
        let a = parse_text("<region>sample=a.wav", &Default::default()).expect("parses");
        let b = parse_text("<region>sample=b.wav", &Default::default()).expect("parses");
        assert_eq!(a, a.clone(), "the reflexive case stays");
        assert_ne!(a, b, "a different sample path must not compare equal");

        // 数值字段参与相等性。
        let quiet =
            parse_text("<region>sample=a.wav volume=-6", &Default::default()).expect("parses");
        assert_ne!(a, quiet, "a different volume must not compare equal");

        // 警告表参与相等性（两个不同的未知段头 ⇒ 两条不同的警告）。
        let ignored_sample =
            parse_text("<sample>key=1\n<region>sample=a.wav", &Default::default()).expect("parses");
        let ignored_other =
            parse_text("<zzz>key=1\n<region>sample=a.wav", &Default::default()).expect("parses");
        assert_ne!(
            ignored_sample, ignored_other,
            "different warning payloads must not compare equal"
        );

        // 曲线表参与相等性。
        let low = parse_text(
            "<curve>curve_index=7 v000=0.25\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        let high = parse_text(
            "<curve>curve_index=7 v000=0.75\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_ne!(low, high, "different curve data must not compare equal");
        assert_ne!(
            low.curves(),
            high.curves(),
            "the curve slice keeps its teeth"
        );
        assert_eq!(low.curves(), low.clone().curves());

        // `<effect>` / `<midi>` 的归约同样要有牙。
        let effect_a = parse_text(
            "<effect>bus=main\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        let effect_b = parse_text(
            "<effect>bus=midi\n<region>sample=a.wav",
            &Default::default(),
        )
        .expect("parses");
        assert_ne!(effect_a.effects(), effect_b.effects());
        let midi_a = parse_text("<midi>cc1=1", &Default::default()).expect("parses");
        let midi_b = parse_text("<midi>cc1=2", &Default::default()).expect("parses");
        assert_ne!(midi_a.midi_sections(), midi_b.midi_sections());
    }

    #[test]
    fn playback_spec_equality_discriminates_different_values() {
        // 同 R58：`assert_eq!(spec, region.playback_spec(..))` 必须有反向断言陪着。
        let region = first_region("<region>sample=a.wav volume=-3");
        let spec = region.playback_spec(60, 100, crate::playback::RenderRates::default());
        assert_eq!(
            spec,
            region.playback_spec(60, 100, crate::playback::RenderRates::default()),
            "the same build repeats"
        );
        let louder = first_region("<region>sample=a.wav volume=-2");
        assert_ne!(
            spec,
            louder.playback_spec(60, 100, crate::playback::RenderRates::default()),
            "a different volume must not produce an equal spec"
        );
        let other_note = region.playback_spec(61, 100, crate::playback::RenderRates::default());
        assert_ne!(
            spec, other_note,
            "a different note must not produce an equal spec"
        );
    }

    #[test]
    fn the_sample_path_matrix_covers_separators_dotdot_and_overlong_prefixes() {
        // 第十一批的延伸（同一把尺子）：混合分隔符、多级 `..`、重复／尾随分隔符、
        // UNC 形状前缀与**超长**前缀 —— 全部都是「原样拼接、不做规范化、不设长度上限」。
        let long = "x".repeat(200);
        let cases: Vec<(Option<&str>, &str, String)> = vec![
            (Some("A/"), "sub\\k.wav", String::from("A/sub\\k.wav")),
            (Some("A\\"), "sub/k.wav", String::from("A\\/sub/k.wav")),
            (Some("A//B//"), "k.wav", String::from("A//B//k.wav")),
            (Some("../../a"), "k.wav", String::from("../../a/k.wav")),
            (Some(".."), "..", String::from("../..")),
            (Some("a/b/c"), "d/e/f.wav", String::from("a/b/c/d/e/f.wav")),
            (None, "a/../../b.wav", String::from("a/../../b.wav")),
            (Some("/"), "/abs", String::from("/abs")),
            (Some("A/"), "..", String::from("A/..")),
            (Some("A/"), ".", String::from("A/.")),
            (Some("A/"), "k.wav/", String::from("A/k.wav/")),
            (
                Some("\\\\srv\\share"),
                "k.wav",
                String::from("\\\\srv\\share/k.wav"),
            ),
            (Some(&long), "k.wav", format!("{long}/k.wav")),
        ];
        for (prefix, sample, expected) in &cases {
            let mut region: Region<'_> = region(60, 1, 1);
            region.default_path = (*prefix).map(Cow::Borrowed);
            region.sample = Cow::Borrowed(sample);
            assert_eq!(
                region.sample_path(),
                expected.as_str(),
                "prefix={prefix:?} sample={sample:?}"
            );
            // ⭐ R183 判据内**自带红臂**（把外部注入转为判据内对照）：
            // 把期望值**故意改坏** ⇒ 同一个比较**必须拒绝**它 ⇒ 证明上表不是恒真。
            let mutated = format!("{}MUTATED", expected);
            assert_ne!(
                region.sample_path().as_ref(),
                mutated.as_str(),
                "red arm: a mutated expectation must be rejected (prefix={prefix:?})"
            );
        }
        // ⭐ 更强的一层：把**整行**改坏（样本也改）⇒ 比较必须拒绝。
        let (prefix, sample, expected) = &cases[0];
        let mut region: Region<'_> = region(60, 1, 1);
        region.default_path = (*prefix).map(Cow::Borrowed);
        region.sample = Cow::Borrowed(sample);
        assert_ne!(
            region.sample_path().as_ref(),
            format!("{expected}MUTATED").as_str(),
            "red arm (whole row): a mutated row must be rejected"
        );
        // 超长前缀不截断：200 字节前缀 + `/` + `k.wav`。
        assert_eq!(cases[12].2.len(), long.len() + 6);
    }

    #[test]
    fn the_reopened_structure_matches_literal_expectations() {
        // R70② 的 sfz 版：本 crate **没有字节产物**（无序列化面 ⇒ 无压缩级别可换），
        // 所以「两次运行相同」的最近类比是「多条解析路径归约出同一个结构」。
        // **只有自比不够**：这里把语料里每一段的取值逐条钉成**字面期望**，
        // 让 reopen 那条判据不再只是「A == B」。
        let limits = ParseLimits::default();
        let whole = parse_text(CORPUS_ALL_SECTIONS, &limits).expect("parses");

        // region 表：顺序 + 样本路径（`default_path` 已拼接）+ 每段的关键字段。
        let samples: Vec<String> = whole
            .regions()
            .iter()
            .map(|region| region.sample_path().into_owned())
            .collect();
        assert_eq!(
            samples,
            vec!["samples/k1.wav", "samples/k2.wav", "samples/a.wav"]
        );
        assert_eq!(whole.regions()[0].seq_position, 1);
        assert_eq!(whole.regions()[0].crossfades.len(), 1);
        assert_eq!(whole.regions()[1].seq_position, 2);
        assert_eq!(
            whole.regions()[1]
                .loop_window()
                .map(crate::playback::LoopWindow::len),
            Some(190)
        );
        assert_eq!(whole.regions()[2].trigger, Trigger::Release);
        // `<global>` / `<group>` 的取值落到每个 region 上。
        assert_eq!(whole.regions()[0].volume, -3.0);
        assert_eq!(whole.regions()[0].amp_veltrack, 80.0);
        assert_eq!(whole.regions()[0].bend_up, 300);
        assert_eq!(whole.regions()[0].lokey, 36);

        // 曲线：定义域是 **0..=127**（MIDI CC 取值域），三个字面点恰好命中。
        assert_eq!(whole.curves().len(), 1);
        assert_eq!(whole.curve_value_at(8, 0.0), Some(0.0));
        assert_eq!(whole.curve_value_at(8, 64.0), Some(0.5));
        assert_eq!(whole.curve_value_at(8, 127.0), Some(1.0));

        // 效果器：总线 / 类型 / 参数偏移 / 序号。
        assert_eq!(whole.effects().len(), 1);
        assert_eq!(whole.effects()[0].bus(), EffectBus::Aux(1));
        assert_eq!(whole.effects()[0].type_name(), Some("com.mda.Limiter"));
        assert_eq!(whole.effects()[0].param_offset(), Some(400));
        assert_eq!(whole.effects()[0].dsp_order(), Some(2));

        // `<midi>`：原样登记的 opcode（顺序与原文都保留）。
        assert_eq!(whole.midi_sections().len(), 1);
        assert_eq!(whole.midi_sections()[0].opcode("cc1"), Some("64"));
        assert_eq!(whole.midi_sections()[0].opcode("curve_index"), Some("8"));
        assert_eq!(whole.midi_sections()[0].len(), 2);

        // `<control>` 的两张**文件级**表。
        assert_eq!(whole.cc_defaults().get(&7), Some(&100));
        assert_eq!(
            whole.cc_labels().get(&1).map(|label| label.as_ref()),
            Some("Volume")
        );
        // ⭐ 2026-11-19：同上 —— 唯一的告警是 `<effect>` 的"未处理"提示。
        assert_eq!(whole.warnings().len(), 1, "{:?}", whole.warnings());
        assert!(
            matches!(
                whole.warnings()[0],
                crate::parser::Warning::EffectNotProcessed { .. }
            ),
            "唯一的告警必须是 EffectNotProcessed，实得 {:?}",
            whole.warnings()[0]
        );
    }

    #[test]
    fn the_sample_path_ends_are_pinned() {
        // `sample_path()` 的两端：**恰好 1 字节**的前缀 / 样本，以及「样本恰好等于前缀本身」。
        let cases: &[(Option<&str>, &str, &str)] = &[
            (None, "a", "a"),
            (Some("a"), "b", "a/b"),
            (Some("a"), "a", "a/a"),
            (Some("a"), "", "a/"),
            (Some(""), "", ""),
            (Some("/"), "/", "/"),
            (Some("a/"), "a/", "a/a/"),
            (Some("a/"), "/", "/"),
            (Some("."), ".", "./."),
        ];
        for (prefix, sample, expected) in cases {
            let mut region: Region<'_> = region(60, 1, 1);
            region.default_path = (*prefix).map(Cow::Borrowed);
            region.sample = Cow::Borrowed(sample);
            assert_eq!(
                region.sample_path(),
                *expected,
                "prefix={prefix:?} sample={sample:?}"
            );
        }
    }

    #[test]
    fn the_sample_path_has_no_cap_but_the_parser_line_cap_bounds_it() {
        // 契约①（**构造层**）：`sample_path()` **没有**长度上限 —— 恰好 64 KiB
        // （= `DEFAULT_MAX_LINE_BYTES`）与 64 KiB + 1 的前缀都**原样**拼接。
        for extra in [0usize, 1] {
            let prefix = "p".repeat(crate::parser::DEFAULT_MAX_LINE_BYTES + extra);
            let mut region: Region<'_> = region(60, 1, 1);
            region.default_path = Some(Cow::Owned(prefix.clone()));
            region.sample = Cow::Borrowed("k.wav");
            assert_eq!(region.sample_path().len(), prefix.len() + "/k.wav".len());
            assert!(region.sample_path().starts_with(&prefix));
            assert!(region.sample_path().ends_with("/k.wav"));
        }
        // 契约②（**解析层**）：这么长的前缀经 `.sfz` 文本**不可达** —— `max_line_bytes`
        // 先一步拦下 ⇒ ①的"无上限"在实践中被**输入上限**包住（R60：两条契约都写）。
        let too_long = format!(
            "<region>default_path={} sample=k.wav",
            "p".repeat(crate::parser::DEFAULT_MAX_LINE_BYTES)
        );
        let error = parse_text(&too_long, &ParseLimits::default()).expect_err("line cap");
        assert!(
            matches!(error, SfzError::LineTooLong { limit, .. }
                if limit == crate::parser::DEFAULT_MAX_LINE_BYTES),
            "{error:?}"
        );
    }

    #[test]
    fn the_note_polyphony_default_is_the_unlimited_state() {
        // R86：`Default` 与 `UNLIMITED` 是**两个合法状态**，`Default ≡ UNLIMITED` 是唯一契约。
        assert_eq!(NotePolyphony::default(), NotePolyphony::UNLIMITED);
        assert_eq!(NotePolyphony::default().limit, 0);
        assert!(NotePolyphony::default().self_mask);
        // 真探针（R69）：**同一类型、不同载荷**必须不等 —— 两个字段各来一条。
        assert_ne!(
            NotePolyphony::default(),
            NotePolyphony {
                limit: 1,
                self_mask: true
            },
            "a one-voice limit must not compare equal to the default"
        );
        assert_ne!(
            NotePolyphony::default(),
            NotePolyphony {
                limit: 0,
                self_mask: false
            },
            "self_mask participates in equality"
        );
    }

    // -----------------------------------------------------------------------
    // ⭐ `ampeg_*`：解析层的五条腿（任务单 `#92`；判据 S34 在引擎侧**同一批数据**复读）
    //
    // 分工：
    //   * `ampeg_five_opcodes_are_read_with_unit_suffixes` —— 五个 opcode 各自一条腿，
    //     且**一条合法样例在同一批数据里被正确接受**；
    //   * `ampeg_defaults_are_used_only_when_the_opcode_is_absent` —— **缺失 ⇒ 缺省**
    //     （与"非法"**分开**断言）；
    //   * `ampeg_illegal_values_are_loud_errors` —— 认不出 / 越界 / 为负 ⇒ 响亮 `Err`
    //     （第 259 条：⛔ 不静默降级、⛔ 不"认不出就当 0"）。
    // -----------------------------------------------------------------------

    /// ⭐ 五个 opcode 各一个**非缺省**取值，且**故意混用**单位后缀写法。
    const AMPEG_ALL: &str = "<region> sample=a.wav ampeg_attack=1.5s ampeg_hold=250ms \
                             ampeg_decay=0.25 ampeg_sustain=50% ampeg_release=2s\n";

    #[test]
    fn ampeg_five_opcodes_are_read_with_unit_suffixes() {
        let instrument = parse_text(AMPEG_ALL, &Default::default()).expect("合法样例必须被接受");
        let region = &instrument.regions()[0];
        // 五条腿**各自**断言（⛔ 不是"打印五个数"）：
        assert_eq!(region.ampeg_attack, 1.5, "`1.5s` ⇒ 1.5 秒");
        assert_eq!(region.ampeg_hold, 0.25, "`250ms` ⇒ 0.25 秒");
        assert_eq!(region.ampeg_decay, 0.25, "裸值按**秒**读");
        assert_eq!(region.ampeg_sustain, 50.0, "`50%` ⇒ 50 个百分点");
        assert_eq!(region.ampeg_release, 2.0, "`2s` ⇒ 2 秒");
        // ⭐ 后缀大小写不敏感（`S` / `MS` 同义），且 `ms` **优先**于 `s` 匹配
        // （`1.5Ms` 是 1.5 **毫秒**而⛔ 不是 1.5 秒）；⛔ 别的前缀/后缀照样报错（见下一条判据）。
        for (text, expected) in [("1S", 1.0f32), ("1.5Ms", 0.0015), ("250mS", 0.25)] {
            let source = format!("<region> sample=a.wav ampeg_attack={text}\n");
            let instrument = parse_text(&source, &Default::default()).expect("合法样例");
            assert_eq!(
                instrument.regions()[0].ampeg_attack,
                expected,
                "`{text}` 必须按秒读入"
            );
        }
        // ⭐ 与既有 `loop_*` **同款**的作用域继承（`<global>` → `<region>`）。
        let inherited = parse_text(
            "<global> ampeg_attack=0.5 ampeg_sustain=25\n<region> sample=a.wav\n",
            &Default::default(),
        )
        .expect("作用域继承必须成功");
        assert_eq!(inherited.regions()[0].ampeg_attack, 0.5);
        assert_eq!(inherited.regions()[0].ampeg_sustain, 25.0);
    }

    #[test]
    fn ampeg_defaults_are_used_only_when_the_opcode_is_absent() {
        let instrument =
            parse_text("<region> sample=a.wav", &Default::default()).expect("缺省必须成功");
        let region = &instrument.regions()[0];
        println!(
            "[sfz/ampeg] 缺省读数：attack={} hold={} decay={} sustain={} release={}",
            region.ampeg_attack,
            region.ampeg_hold,
            region.ampeg_decay,
            region.ampeg_sustain,
            region.ampeg_release,
        );
        // ⭐ 前三个与 sustain 是**规范缺省**；release 是本仓缺省（⚠ 与规范的 0.001 不同）。
        assert_eq!(region.ampeg_attack, AMPEG_TIME_DEFAULT_SECONDS);
        assert_eq!(region.ampeg_hold, AMPEG_TIME_DEFAULT_SECONDS);
        assert_eq!(region.ampeg_decay, AMPEG_TIME_DEFAULT_SECONDS);
        assert_eq!(region.ampeg_sustain, AMPEG_SUSTAIN_DEFAULT_PERCENT);
        assert_eq!(region.ampeg_release, AMPEG_RELEASE_DEFAULT_SECONDS);
        assert_eq!(
            region.ampeg_release, 0.0,
            "⭐ 本仓 `ampeg_release` 缺省是 0（⛔ 不是规范的 0.001）—— 依据与理由见\
             `AMPEG_RELEASE_DEFAULT_SECONDS`"
        );
        // ⭐ **显式 0 ≠ 缺失**：两者都读 0，但"缺失"是缺省、"显式"是文件说的 —— 断言它们**并存不冲突**。
        let explicit = parse_text(
            "<region> sample=a.wav ampeg_release=0 ampeg_attack=0s\n",
            &Default::default(),
        )
        .expect("显式 0 必须成功");
        assert_eq!(explicit.regions()[0].ampeg_release, 0.0);
        assert_eq!(explicit.regions()[0].ampeg_attack, 0.0);
        // 反向腿：给一个**非缺省**取值 ⇒ 必须读得不同（否则上面那组断言可能恒真）。
        let changed = parse_text(
            "<region> sample=a.wav ampeg_release=0.001\n",
            &Default::default(),
        )
        .expect("规范缺省值本身是合法输入");
        assert_ne!(
            changed.regions()[0].ampeg_release,
            AMPEG_RELEASE_DEFAULT_SECONDS,
            "⭐ 文件显式写出规范的 0.001 时必须**原样读入**（⛔ 不被本仓缺省覆盖）"
        );
    }

    #[test]
    fn ampeg_illegal_values_are_loud_errors() {
        // 认不出（⛔ 不"认不出就当秒"、⛔ 不落缺省）：空串 / 非数 / 未知后缀 / 时间 opcode 收到 `%`。
        for bad in ["", "abc", "1x", "50%", "1.5ss", "ms", "s"] {
            let source = format!("<region> sample=a.wav ampeg_attack={bad}\n");
            let outcome = parse_text(&source, &Default::default());
            println!("[sfz/ampeg] ampeg_attack={bad:?} ⇒ {outcome:?}");
            assert!(
                matches!(outcome, Err(SfzError::InvalidFloat { .. })),
                "`ampeg_attack={bad}` 必须响亮 `Err(InvalidFloat)`，实得 {outcome:?}"
            );
        }
        // 非有限：与 `off_time` 同口径。
        for bad in ["NaN", "inf", "-inf", "1e999"] {
            let source = format!("<region> sample=a.wav ampeg_release={bad}\n");
            let outcome = parse_text(&source, &Default::default());
            assert!(
                matches!(outcome, Err(SfzError::NonFiniteFloat { .. })),
                "`ampeg_release={bad}` 必须 `Err(NonFiniteFloat)`，实得 {outcome:?}"
            );
        }
        // 负时长（与 `off_time` 同口径）；越界 `> 100` 秒（与 `amp_veltrack` 同口径）。
        for (opcode, bad, expected) in [
            ("ampeg_attack", "-0.5", "duration"),
            ("ampeg_hold", "-1ms", "duration"),
            ("ampeg_decay", "-2", "duration"),
            ("ampeg_release", "-3s", "duration"),
            ("ampeg_attack", "100.5", "range"),
            ("ampeg_release", "1e9ms", "range"),
        ] {
            let source = format!("<region> sample=a.wav {opcode}={bad}\n");
            let outcome = parse_text(&source, &Default::default());
            println!("[sfz/ampeg] {opcode}={bad} ⇒ {outcome:?}");
            match expected {
                "duration" => assert!(
                    matches!(outcome, Err(SfzError::InvalidDuration { .. })),
                    "`{opcode}={bad}` 必须 `Err(InvalidDuration)`，实得 {outcome:?}"
                ),
                _ => assert!(
                    matches!(outcome, Err(SfzError::FloatOutOfRange { .. })),
                    "`{opcode}={bad}` 必须 `Err(FloatOutOfRange)`，实得 {outcome:?}"
                ),
            }
        }
        // `ampeg_sustain` 的越界（下界 0 / 上界 100 都在同一条 `FloatOutOfRange` 上）。
        for bad in ["-1", "-1%", "100.5", "200%"] {
            let source = format!("<region> sample=a.wav ampeg_sustain={bad}\n");
            let outcome = parse_text(&source, &Default::default());
            assert!(
                matches!(outcome, Err(SfzError::FloatOutOfRange { .. })),
                "`ampeg_sustain={bad}` 必须 `Err(FloatOutOfRange)`，实得 {outcome:?}"
            );
        }
        // ⭐ **同一批数据里必须有一个合法样例被正确接受**（否则上面全是"输入永远被拒"的假绿）。
        let mixed = "<region> sample=a.wav ampeg_attack=abc\n\
                     <region> sample=b.wav ampeg_attack=1.5s\n";
        let outcome = parse_text(mixed, &Default::default());
        println!("[sfz/ampeg] 同批数据（一条非法 ＋ 一条合法）⇒ {outcome:?}");
        assert!(outcome.is_err(), "同一批里只要有一条非法，整份必须 `Err`");
        let legal_only = "<region> sample=b.wav ampeg_attack=1.5s\n";
        assert!(
            parse_text(legal_only, &Default::default()).is_ok(),
            "⭐ 反向腿：同批数据里那条**合法**样例单独解析必须 `Ok`"
        );
    }

    /// ⭐ 任务单 `#106`：`ampeg_vel2*` 的**作用域链归约**（`global → master → group →
    /// region`，后者胜）＋ **合一求值**（`base + Σ delta_cc × curve(cc) + vel2 × v/127`）。
    ///
    /// 对象 ＝ 一条区域在四个作用域上的 `vel2` 读数 ＋ `Instrument::ampeg_value_with_cc_and_velocity`
    /// 的取值；单位 ＝ `Option<f32>`（与目标同单位）＋ `f32` 秒。
    #[test]
    fn ampeg_vel2_is_reduced_over_the_scope_chain_and_added_to_the_cc_term() {
        // 同一参数在**强**作用域里被改写（region 胜 group 胜 master 胜 global）；
        // 别的参数只在**弱**作用域里出现（必须**穿透**下来）。
        let text = "<global> ampeg_vel2attack=1 ampeg_vel2hold=2\n\
                    <master> ampeg_vel2attack=3\n\
                    <group> ampeg_vel2attack=4\n\
                    <region> sample=a.wav ampeg_vel2attack=5 ampeg_vel2sustain=-10\n";
        let instrument = parse_text(text, &Default::default()).expect("解析");
        let region = &instrument.regions()[0];
        assert_eq!(
            region.ampeg_vel2(AmpegParam::Attack),
            Some(5.0),
            "⭐ 强作用域必须胜（region > group > master > global）"
        );
        assert_eq!(
            region.ampeg_vel2(AmpegParam::Hold),
            Some(2.0),
            "⭐ 弱作用域必须**穿透**下来"
        );
        assert_eq!(region.ampeg_vel2(AmpegParam::Sustain), Some(-10.0));
        assert_eq!(
            region.ampeg_vel2(AmpegParam::Decay),
            None,
            "没出现的 ⇒ None"
        );
        assert_eq!(region.ampeg_vel2(AmpegParam::Release), None);

        // ⭐ 合一求值：`base + Σ_cc delta × curve(cc) ＋ delta_vel2 × v/127`。
        // `ampeg_attackcc100=0.5`（curve 0 ⇒ cc=127 时权重恰 1.0）＋ `vel2 = 5`。
        let text = "<region> sample=a.wav ampeg_attack=0.5 ampeg_attackcc100=0.5 \
                    ampeg_vel2attack=-0.25\n";
        let instrument = parse_text(text, &Default::default()).expect("解析");
        let region = &instrument.regions()[0];
        let probe = |_: u8| 127u8;
        // CC 支：0.5 + 0.5 × 1.0 = 1.0；力度支：−0.25 × 127/127 = −0.25 ⇒ 0.75。
        let (with_both, unresolved) = instrument.ampeg_value_with_cc_and_velocity(
            region,
            AmpegParam::Attack,
            127,
            Some(&probe),
        );
        assert_eq!((with_both, unresolved), (0.75, 0));
        // ⭐ 单臂：只给 CC 探针（＝ `#104` 的既有入口，⛔ 不读力度）⇒ 1.0。
        assert_eq!(
            instrument
                .ampeg_value_with_cc(region, AmpegParam::Attack, Some(&probe))
                .0,
            1.0,
            "⭐ `ampeg_value_with_cc` 是**没有力度输入**的那一支（⛔ 不是「按力度 0 求值」）"
        );
        // ⭐ 单臂：不给 CC 探针 ⇒ 只剩力度支 ⇒ 0.5 − 0.25 = 0.25。
        assert_eq!(
            instrument
                .ampeg_value_with_cc_and_velocity(region, AmpegParam::Attack, 127, None)
                .0,
            0.25
        );
        // ⭐ 力度 0 ⇒ 力度支为 0（⛔ 不是"缺失"）。
        assert_eq!(
            instrument
                .ampeg_value_with_cc_and_velocity(region, AmpegParam::Attack, 0, None)
                .0,
            0.5
        );
    }

    /// ⭐ `amplitude_value_with_cc`：只计 `amplitude` 目标、按探针逐项
    /// `delta × curve(cc)` 相加；解析不到的曲线不贡献且计进未施加数。
    #[test]
    fn amplitude_value_with_cc_sums_amplitude_mods_and_counts_unresolved() {
        // 基值缺省 100 ＋ `amplitude_oncc7=100`（曲线缺省 0 = 线性）：
        // 探针全 0 ⇒ curve(0) = 0 ⇒ 恰 100（MCP 普查「只写 amplitude_ccN、
        // 基值缺省 100 不算静音」钉的就是这个数）；探针 127 ⇒ 200。
        let instrument = parse_text(
            "<region> sample=a.wav amplitude_oncc7=100",
            &Default::default(),
        )
        .expect("解析");
        let region = &instrument.regions()[0];
        assert_eq!(
            instrument.amplitude_value_with_cc(region, &|_| 0),
            (100.0, 0)
        );
        assert_eq!(
            instrument.amplitude_value_with_cc(region, &|_| 127),
            (200.0, 0)
        );

        // ⭐ 恰为 0 的判定：基值 100 ＋ delta −100 × curve0(127) = 0。
        let instrument = parse_text(
            "<region> sample=a.wav amplitude=100 amplitude_oncc1=-100",
            &Default::default(),
        )
        .expect("解析");
        let region = &instrument.regions()[0];
        assert_eq!(
            instrument.amplitude_value_with_cc(region, &|_| 127),
            (0.0, 0)
        );

        // 探针按 CC 号取：cc1 给 127、cc2 给 0 ⇒ 只吃 cc1 那项（10 ＋ 30）。
        let instrument = parse_text(
            "<region> sample=a.wav amplitude=10 amplitude_oncc1=30 amplitude_oncc2=50",
            &Default::default(),
        )
        .expect("解析");
        let region = &instrument.regions()[0];
        assert_eq!(
            instrument.amplitude_value_with_cc(region, &|cc| u8::from(cc == 1) * 127),
            (40.0, 0)
        );

        // 曲线下标 200 未定义 ⇒ 该项不贡献、计进未施加数；
        // `ampeg_*` 目标的调制项不进本求值。
        let instrument = parse_text(
            "<region> sample=a.wav amplitude=25 amplitude_oncc3=80 amplitude_curvecc3=200 \
             ampeg_attack_oncc4=50",
            &Default::default(),
        )
        .expect("解析");
        let region = &instrument.regions()[0];
        assert_eq!(
            instrument.amplitude_value_with_cc(region, &|_| 127),
            (25.0, 1)
        );
    }

    /// ⭐ T-FIX-281A：`fileg_*ccN` / `pitcheg_*ccN` 进表 —— 区域调制表与各族的
    /// `EgDef` CC 表同源（同一份归约）、`value_with_cc` 叠加 delta、无 CC 时逐位不变。
    #[test]
    fn fileg_and_pitcheg_cc_mods_enter_both_tables_and_value_with_cc() {
        // 两族各写两条 CC 项（不同参数、不同后缀、不同 CC 号）＋ 一条静态基准。
        // `pitcheg_attack` 同时给 delta 与 curve（同一 `(target, cc)` 键的两分量各自合并）。
        let text = "<region> sample=a.wav fileg_attack=0.5 fileg_attackcc100=0.5 \
                    fileg_decay_oncc7=-0.25 pitcheg_attack_oncc3=2 pitcheg_attack_curvecc3=1 \
                    pitcheg_depthcc1=100\n";
        let instrument = parse_text(text, &Default::default()).expect("解析");
        let region = &instrument.regions()[0];
        // ⭐ 区域调制表：四条都进表（按 `(target, cc)` 升序；`Fileg` 在 `Pitcheg` 之前）。
        let mods = region.cc_modulations();
        assert_eq!(mods.len(), 4);
        assert_eq!(
            mods.iter().map(|item| item.target).collect::<Vec<_>>(),
            vec![
                ModTarget::Fileg(EgParam::Attack),
                ModTarget::Fileg(EgParam::Decay),
                ModTarget::Pitcheg(EgParam::Attack),
                ModTarget::Pitcheg(EgParam::Depth),
            ]
        );
        // ⭐ 各族的 `EgDef` 表：只含本族的项（与区域表同源，⛔ 不是第二份归约）。
        let fileg_cc: Vec<CcMod> = region.fileg.cc_mods.iter().flatten().copied().collect();
        assert_eq!(fileg_cc, mods[..2].to_vec());
        let pitcheg_cc: Vec<CcMod> = region.pitcheg.cc_mods.iter().flatten().copied().collect();
        assert_eq!(pitcheg_cc, mods[2..].to_vec());
        // 曲线下标也进了表（`pitcheg_attack` 的 curve ＝ 1，双极）。
        assert_eq!(pitcheg_cc[0].curve, 1);
        // ⭐ 静态基准未动：`fileg_attack` 仍是 0.5（CC 项不顶替基准）。
        assert_eq!(region.fileg.params.attack, 0.5);
        assert_eq!(region.fileg.value(EgParam::Attack, 127), 0.5);
        // ⭐ `value_with_cc` 叠加 delta（curve 0 ＝ 线性 0 → 1、curve 1 ＝ 双极 −1 → 1）。
        let probe = |_: u8| 127u8;
        assert_eq!(
            region
                .fileg
                .value_with_cc(EgParam::Attack, 127, &probe, Curve::built_in),
            (1.0, 0),
            "attack：0.5 ＋ 0.5 × curve0(127) ＝ 1.0"
        );
        assert_eq!(
            region
                .fileg
                .value_with_cc(EgParam::Decay, 127, &probe, Curve::built_in),
            (-0.25, 0),
            "decay：0 ＋ (−0.25) × curve0(127) ＝ −0.25"
        );
        assert_eq!(
            region
                .pitcheg
                .value_with_cc(EgParam::Attack, 127, &probe, Curve::built_in),
            (2.0, 0),
            "pitcheg attack：0 ＋ 2 × curve1(127) ＝ 2.0"
        );
        assert_eq!(
            region
                .pitcheg
                .value_with_cc(EgParam::Depth, 127, &probe, Curve::built_in),
            (100.0, 0),
            "pitcheg depth：0 ＋ 100 × curve0(127) ＝ 100（域 ±12000，未钳位）"
        );
        // ⭐ 域：越界的 delta 被钳位（`attack` ±100、`depth` ±12000；与 `read_modulation_delta` 同口径）。
        let text = "<region> sample=a.wav fileg_attackcc100=200 fileg_depthcc1=13000\n";
        let instrument = parse_text(text, &Default::default()).expect("解析");
        let region = &instrument.regions()[0];
        let fileg_cc: Vec<CcMod> = region.fileg.cc_mods.iter().flatten().copied().collect();
        assert_eq!(fileg_cc.len(), 2);
        assert_eq!(fileg_cc[0].delta, 100.0, "`attack` 的 delta 钳到 ＋100");
        assert_eq!(fileg_cc[1].delta, 12000.0, "`depth` 的 delta 钳到 ＋12000");
        // ⭐ 作用域链：`<global>` 里的 CC 项穿透下来（`read_cc_mods` 读全部四层作用域）。
        let text = "<global> fileg_attackcc100=0.5\n<region> sample=a.wav\n";
        let instrument = parse_text(text, &Default::default()).expect("解析");
        let region = &instrument.regions()[0];
        assert_eq!(region.cc_modulations().len(), 1);
        assert_eq!(region.fileg.cc_mods.iter().flatten().count(), 1);
        assert_eq!(region.pitcheg.cc_mods.iter().flatten().count(), 0);
    }

    /// ⭐ T-FIX-281A：**红对照** —— 无 CC 时逐位不变。
    /// 同一份静态 ＋ vel2 文本，加 CC 行与不加 CC 行相比：基准 ＋ vel2 ＋ `value()` 逐位相同，
    /// 差别**只有** CC 表（无 CC 臂的表为空）。
    #[test]
    fn eg_cc_mods_do_not_change_anything_without_cc() {
        let plain = "<region> sample=a.wav fileg_attack=0.5 fileg_decay=1 pitcheg_depth=100 \
                     fileg_vel2attack=-0.25\n";
        let with_cc = "<region> sample=a.wav fileg_attack=0.5 fileg_decay=1 pitcheg_depth=100 \
                       fileg_vel2attack=-0.25 fileg_attackcc100=0.5 pitcheg_depthcc1=100\n";
        let plain = parse_text(plain, &Default::default()).expect("解析");
        let with_cc = parse_text(with_cc, &Default::default()).expect("解析");
        let a = &plain.regions()[0];
        let b = &with_cc.regions()[0];
        for param in EgParam::ALL {
            assert_eq!(
                a.fileg.value(param, 127),
                b.fileg.value(param, 127),
                "fileg {param:?} 的 `value()` 必须逐位相同"
            );
            assert_eq!(
                a.pitcheg.value(param, 127),
                b.pitcheg.value(param, 127),
                "pitcheg {param:?} 的 `value()` 必须逐位相同"
            );
        }
        assert_eq!(a.fileg.params, b.fileg.params);
        assert_eq!(a.fileg.vel2, b.fileg.vel2);
        assert_eq!(a.pitcheg.params, b.pitcheg.params);
        assert_eq!(a.pitcheg.vel2, b.pitcheg.vel2);
        assert_eq!(a.fileg.cc_mods.iter().flatten().count(), 0);
        assert_eq!(a.pitcheg.cc_mods.iter().flatten().count(), 0);
        assert_eq!(b.fileg.cc_mods.iter().flatten().count(), 1);
        assert_eq!(b.pitcheg.cc_mods.iter().flatten().count(), 1);
        // 无 CC 臂的 `value_with_cc` 与 `value()` 逐位相同（CC 表空 ⇒ 一项算术都不多做）。
        for param in EgParam::ALL {
            assert_eq!(
                a.fileg.value_with_cc(param, 127, &|_| 127, Curve::built_in),
                (a.fileg.value(param, 127), 0),
                "fileg {param:?}"
            );
        }
    }

    /// ⭐ 任务单 `#106`：**五形态的域与单位后缀**（`-100..=100`；时间认 `s`/`ms`、
    /// `sustain` 认 `%`）＋ 畸形 ⇒ 响亮 `Err` ＋ 同类里的合法样例被接受。
    ///
    /// ⭐ ⭐ **追加修订段（Wang 2026-11-18 裁决）—— 被修订的是下面
    /// 「越界 ⇒ 响亮 `Err`」那一支**（⛔ 原判据文本在代码里以修订形保留）：
    /// 力度调制量越界改为**钳位到 ±100 ＋ `ClampedModulationDepth` 告警**
    /// （与 CC 调制量同一口径，见 [`read_modulation_delta`] 的追加修订段）；
    /// 畸形（认不出 / 非有限）逐字未变、仍是响亮 `Err`。
    #[test]
    fn ampeg_vel2_values_are_read_with_unit_suffixes_and_loud_errors() {
        let text = "<region> sample=a.wav \
                    ampeg_vel2attack=-100 ampeg_vel2hold=250ms ampeg_vel2decay=1.5s \
                    ampeg_vel2sustain=-25% ampeg_vel2release=100\n";
        let instrument = parse_text(text, &Default::default()).expect("五形态必须解析成功");
        let region = &instrument.regions()[0];
        assert_eq!(region.ampeg_vel2(AmpegParam::Attack), Some(-100.0));
        assert_eq!(region.ampeg_vel2(AmpegParam::Hold), Some(0.25));
        assert_eq!(region.ampeg_vel2(AmpegParam::Decay), Some(1.5));
        assert_eq!(region.ampeg_vel2(AmpegParam::Sustain), Some(-25.0));
        assert_eq!(region.ampeg_vel2(AmpegParam::Release), Some(100.0));
        // ⭐ 修订后口径（Wang 2026-11-18 裁决）：**越界 ⇒ 钳位 ＋ 告警**
        //（读数落到值域端点、告警载荷逐字钉住）；**畸形 ⇒ 响亮 `Err`**（逐字未变）。
        let clamped_cases: [(&str, AmpegParam, f32, &str, &str); 3] = [
            (
                "ampeg_vel2attack=100.5",
                AmpegParam::Attack,
                100.0,
                "100.5",
                "100",
            ),
            (
                "ampeg_vel2attack=-100.5",
                AmpegParam::Attack,
                -100.0,
                "-100.5",
                "-100",
            ),
            (
                "ampeg_vel2sustain=101",
                AmpegParam::Sustain,
                100.0,
                "101",
                "100",
            ),
        ];
        for (opcode, param, want_delta, want_value, want_clamped) in clamped_cases {
            let source = format!("<region> sample=a.wav {opcode}\n");
            let instrument = parse_text(&source, &Default::default())
                .unwrap_or_else(|error| panic!("`{opcode}` 越界调制量必须可装载：{error}"));
            assert_eq!(
                instrument.regions()[0].ampeg_vel2(param),
                Some(want_delta),
                "`{opcode}` 必须钳位到值域端点"
            );
            let notes: Vec<&Warning> = instrument
                .warnings()
                .iter()
                .filter(|warning| matches!(warning, Warning::ClampedModulationDepth { .. }))
                .collect();
            assert_eq!(notes.len(), 1, "`{opcode}` 必须恰一条钳位告警");
            match notes[0] {
                Warning::ClampedModulationDepth {
                    opcode: warned_opcode,
                    value,
                    clamped,
                    ..
                } => {
                    assert_eq!(warned_opcode, opcode.split('=').next().unwrap());
                    assert_eq!(value, want_value);
                    assert_eq!(clamped, want_clamped);
                }
                _ => unreachable!(),
            }
        }
        let bad: [(&str, &str); 3] = [
            ("ampeg_vel2attack=abc", "InvalidFloat"),
            ("ampeg_vel2hold=50%", "InvalidFloat"),
            ("ampeg_vel2attack=inf", "NonFiniteFloat"),
        ];
        for (opcode, want) in bad {
            let source = format!("<region> sample=a.wav {opcode}\n");
            let outcome = parse_text(&source, &Default::default());
            println!("[sfz/ampeg-vel2] {opcode} ⇒ {outcome:?}");
            let ok = match want {
                "InvalidFloat" => matches!(outcome, Err(SfzError::InvalidFloat { .. })),
                _ => matches!(outcome, Err(SfzError::NonFiniteFloat { .. })),
            };
            assert!(ok, "`{opcode}` 必须是 `{want}`，实得 {outcome:?}");
        }
        // ⭐ 同批数据里的**合法样例**单独出现必须被接受（负判据的正对照）。
        for legal in ["ampeg_vel2decay=0", "ampeg_vel2sustain=100%"] {
            let source = format!("<region> sample=a.wav {legal}\n");
            let outcome = parse_text(&source, &Default::default());
            assert!(
                outcome.is_ok(),
                "⭐ 合法样例 `{legal}` 必须被接受：{outcome:?}"
            );
        }
        // `-100.5s` ⇒ 换算后 −100.5 < −100：修订前是「换算后越界仍必须
        // `Err`」，修订后是钳位到 −100 ＋ 一条告警（换算在钳位之前，逐字钉住）。
        let converted = parse_text(
            "<region> sample=a.wav ampeg_vel2attack=-100.5s\n",
            &Default::default(),
        )
        .expect("换算后越界的调制量必须可装载");
        assert_eq!(
            converted.regions()[0].ampeg_vel2(AmpegParam::Attack),
            Some(-100.0)
        );
        assert!(
            converted.warnings().iter().any(|warning| matches!(
                warning,
                Warning::ClampedModulationDepth { value, clamped, .. }
                    if value == "-100.5" && clamped == "-100"
            )),
            "换算后的钳位必须留下告警，实得 {:?}",
            converted.warnings()
        );
        // ⛔ 不属本族的名字按未知 opcode 忽略（既有口径）：整份仍 `Ok`，且**不产生**读数。
        let ignored = parse_text(
            "<region> sample=a.wav ampeg_vel2foo=1 ampeg_vel2=1 ampeg_vel2attackcc1=1\n",
            &Default::default(),
        )
        .expect("不属本族的名字不构成错误");
        assert_eq!(ignored.regions()[0].ampeg_vel2(AmpegParam::Attack), None);
    }

    /// ⭐ 任务单 `#217`：`sample=*silence` 是**内建伪样本**，且判据**逐字大小写敏感**。
    ///
    /// 读数（每个断言都是机械读数）：
    /// * `*silence` ⇒ `is_builtin_silence() == true`；
    /// * `*Silence` / `*SILENCE` ⇒ `false`（规范只给 lowercase；语料变体 0 处）；
    /// * `*sine` / `*saw` / `*square` / `*triangle` / `*tri` / `*noise` ⇒ `false`
    ///   （同页的 ARIA 合成波形：它们**不是**静音 —— T-FIX-2014335 起由
    ///   [`Region::builtin_waveform`] 识别并生成 PCM，⛔ 不再按普通样本路径）；
    /// * `silence.wav` / `*silence.wav` ⇒ `false`（不是"包含/前缀"匹配）。
    #[test]
    fn the_silence_pseudo_sample_is_recognized_verbatim_and_case_sensitively() {
        let cases: [(&str, bool); 11] = [
            ("*silence", true),
            ("*Silence", false),
            ("*SILENCE", false),
            ("*sine", false),
            ("*saw", false),
            ("*square", false),
            ("*triangle", false),
            ("*tri", false),
            ("*noise", false),
            ("silence.wav", false),
            ("*silence.wav", false),
        ];
        for (sample, want) in cases {
            let text = format!("<region> key=60 sample={sample}");
            let instrument = parse_text(&text, &Default::default())
                .unwrap_or_else(|error| panic!("`{sample}` 必须可解析：{error}"));
            let region = &instrument.regions()[0];
            println!(
                "[sfz/silence] sample={sample} ⇒ sample={:?} sample_path={:?} builtin_silence={} \
                 (want {want})",
                region.sample,
                region.sample_path(),
                region.is_builtin_silence()
            );
            assert_eq!(
                region.is_builtin_silence(),
                want,
                "`sample={sample}` 的内建静音判定"
            );
            assert_eq!(
                is_builtin_silence_sample(sample),
                want,
                "自由函数与 Region 方法必须同口径"
            );
        }
    }

    /// ⭐ 任务单 `#217`：判据是 **`sample=` 原值**，⛔ 不是拼了 `default_path` 的
    /// [`Region::sample_path`] —— 因此 `default_path` 不会把内建静音变成一条假路径。
    #[test]
    fn default_path_does_not_hide_the_builtin_silence_value() {
        let instrument = parse_text(
            "<control> default_path=samples/\n<region> key=60 sample=*silence",
            &Default::default(),
        )
        .expect("解析");
        let region = &instrument.regions()[0];
        println!(
            "[sfz/silence+default_path] sample={:?} sample_path={:?} builtin_silence={}",
            region.sample,
            region.sample_path(),
            region.is_builtin_silence()
        );
        assert_eq!(region.sample_path(), "samples/*silence");
        assert!(
            region.is_builtin_silence(),
            "`default_path` 只作用于文件路径，⛔ 不改变内建值判定"
        );
    }

    /// ⭐ T-FIX-2014335：六种 ARIA 内建波形按**逐字写法**识别，大小写敏感，
    /// `*tri` 是 `*triangle` 的别名；`*silence` 与文件样本都不属此类。
    #[test]
    fn builtin_waveform_names_are_recognized_verbatim_and_case_sensitively() {
        use BuiltinWaveform::{Noise, Saw, Sine, Square, Triangle};
        let cases: [(&str, Option<BuiltinWaveform>); 14] = [
            ("*sine", Some(Sine)),
            ("*saw", Some(Saw)),
            ("*square", Some(Square)),
            ("*triangle", Some(Triangle)),
            ("*tri", Some(Triangle)),
            ("*noise", Some(Noise)),
            ("*Sine", None),
            ("*SINE", None),
            ("*Tri", None),
            ("*TRI", None),
            ("*silence", None),
            ("*Silence", None),
            ("sine.wav", None),
            ("*sine.wav", None),
        ];
        for (sample, want) in cases {
            assert_eq!(
                builtin_waveform_sample(sample),
                want,
                "`sample={sample}` 的内建波形判定"
            );
            let text = format!("<region> key=60 sample={sample}");
            let instrument = parse_text(&text, &Default::default())
                .unwrap_or_else(|error| panic!("`{sample}` 必须可解析：{error}"));
            let region = &instrument.regions()[0];
            println!(
                "[sfz/waveform] sample={sample} ⇒ builtin_waveform={:?} (want {want:?})",
                region.builtin_waveform()
            );
            assert_eq!(
                region.builtin_waveform(),
                want,
                "自由函数与 Region 方法必须同口径"
            );
            assert_eq!(
                region.builtin_waveform().map(BuiltinWaveform::sample_name),
                want.map(BuiltinWaveform::sample_name),
                "`sample_name` 必须与识别互逆（`*tri` ⇒ `*triangle`）"
            );
        }
    }

    /// ⭐ T-FIX-2014335：与静音同口径 —— 判据是 **`sample=` 原值**，`default_path`
    /// 不会把内建波形变成一条假路径。
    #[test]
    fn default_path_does_not_hide_the_builtin_waveform_value() {
        let instrument = parse_text(
            "<control> default_path=samples/\n<region> key=60 sample=*sine",
            &Default::default(),
        )
        .expect("解析");
        let region = &instrument.regions()[0];
        println!(
            "[sfz/waveform+default_path] sample={:?} sample_path={:?} builtin_waveform={:?}",
            region.sample,
            region.sample_path(),
            region.builtin_waveform()
        );
        assert_eq!(region.sample_path(), "samples/*sine");
        assert_eq!(
            region.builtin_waveform(),
            Some(BuiltinWaveform::Sine),
            "`default_path` 只作用于文件路径，⛔ 不改变内建值判定"
        );
    }

    /// 上升沿过零点计数 ⇒ 估计基频（Hz）：周期波每周期恰一次上升沿过零。
    fn rising_zero_crossing_freq(pcm: &[f32], sample_hz: f32) -> f32 {
        let mut crossings = 0usize;
        for pair in pcm.windows(2) {
            if pair[0] <= 0.0 && pair[1] > 0.0 {
                crossings += 1;
            }
        }
        crossings as f32 * sample_hz / pcm.len().max(1) as f32
    }

    /// ⭐ T-FIX-2014335：四种周期波形**发声且基频正确** —— 峰值 0.5、RMS 显著、
    /// 上升沿过零估计的基频在目标 1% 以内；`*noise` 非静音、均值近 0、确定性。
    #[test]
    fn builtin_waveform_pcm_sounds_at_the_right_fundamental() {
        const SAMPLE_HZ: f32 = 48_000.0;
        const FRAMES: usize = 48_000;
        const FREQ_HZ: f32 = 440.0;
        for waveform in [
            BuiltinWaveform::Sine,
            BuiltinWaveform::Saw,
            BuiltinWaveform::Square,
            BuiltinWaveform::Triangle,
        ] {
            let pcm = builtin_waveform_pcm(waveform, SAMPLE_HZ, FREQ_HZ, FRAMES);
            assert_eq!(pcm.len(), FRAMES, "帧数必须原样");
            let peak = pcm.iter().fold(0.0f32, |acc, v| acc.max(v.abs()));
            let rms = (pcm.iter().map(|v| v * v).sum::<f32>() / FRAMES as f32).sqrt();
            let freq = rising_zero_crossing_freq(&pcm, SAMPLE_HZ);
            println!(
                "[sfz/waveform-pcm] {waveform:?} peak={peak:.4} rms={rms:.4} freq={freq:.2}Hz (want {FREQ_HZ})"
            );
            assert!(
                (peak - 0.5).abs() < 0.01,
                "{waveform:?} 峰值必须是 0.5：{peak}"
            );
            assert!(rms > 0.1, "{waveform:?} 必须出声（RMS 显著）：{rms}");
            assert!(
                (freq - FREQ_HZ).abs() / FREQ_HZ < 0.01,
                "{waveform:?} 基频必须是 {FREQ_HZ}Hz（±1%）：{freq}"
            );
        }
        // `*noise`：白噪声无周期可数 —— 判峰值/RMS/均值/确定性。
        let noise = builtin_waveform_pcm(BuiltinWaveform::Noise, SAMPLE_HZ, FREQ_HZ, FRAMES);
        let peak = noise.iter().fold(0.0f32, |acc, v| acc.max(v.abs()));
        let rms = (noise.iter().map(|v| v * v).sum::<f32>() / FRAMES as f32).sqrt();
        let mean = noise.iter().sum::<f32>() / FRAMES as f32;
        let noise_again = builtin_waveform_pcm(BuiltinWaveform::Noise, SAMPLE_HZ, FREQ_HZ, FRAMES);
        println!("[sfz/waveform-pcm] Noise peak={peak:.4} rms={rms:.4} mean={mean:.5}");
        assert!(peak > 0.4, "噪声必须出声：peak={peak}");
        assert!(peak <= 0.5 + 1e-6, "噪声峰值不得超过 0.5：{peak}");
        assert!(
            (rms - 0.5 / 3.0f32.sqrt()).abs() < 0.05,
            "均匀白噪声 RMS 应 ≈ 0.5/√3：{rms}"
        );
        assert!(mean.abs() < 0.02, "白噪声均值应近 0：{mean}");
        assert_eq!(noise, noise_again, "同参数两次生成必须逐位相同（确定性）");
    }

    /// ⭐ T-FIX-2014335：`*tri` 与 `*triangle` 生成**逐位相同**的 PCM。
    #[test]
    fn tri_is_an_alias_for_triangle() {
        assert_eq!(
            builtin_waveform_sample("*tri"),
            builtin_waveform_sample("*triangle"),
            "`*tri` 必须是 `*triangle` 的别名"
        );
        let tri = builtin_waveform_pcm(BuiltinWaveform::Triangle, 48_000.0, 261.63, 48_000);
        let triangle = builtin_waveform_pcm(
            builtin_waveform_sample("*tri").expect("别名必须识别"),
            48_000.0,
            261.63,
            48_000,
        );
        assert_eq!(tri, triangle, "别名生成的 PCM 必须逐位相同");
    }

    /// ⭐ T-FIX-2014335：周期波形的缓冲含**整数个周期** ⇒ 首尾相接无缝循环：
    /// 480 Hz @ 48 kHz ⇒ 周期恰好 100 帧，缓冲含 480 个整周期 —— 任意一帧与
    /// 一个周期后的帧必须逐位（≈1e-5）相同；若周期数不是整数，相位会漂移，
    /// 本判据立刻红（差值 ~1.0 量级）。
    #[test]
    fn builtin_waveform_pcm_loops_seamlessly() {
        const FREQ: f32 = 480.0;
        const FRAMES: usize = 48_000;
        const PERIOD: usize = 100;
        for waveform in [
            BuiltinWaveform::Sine,
            BuiltinWaveform::Saw,
            BuiltinWaveform::Square,
            BuiltinWaveform::Triangle,
        ] {
            let pcm = builtin_waveform_pcm(waveform, 48_000.0, FREQ, FRAMES);
            let mut worst = 0.0f32;
            for index in 0..PERIOD {
                worst = worst.max((pcm[index] - pcm[index + PERIOD]).abs());
            }
            println!("[sfz/waveform-seam] {waveform:?} worst_period_drift={worst:.8}");
            assert!(
                worst < 1e-5,
                "{waveform:?} 一个周期后的值必须与本帧相同：最坏漂移 {worst}"
            );
        }
        // 非法入参不 panic：0 帧 ⇒ 空；非法频率/采样率 ⇒ 回退值仍出声。
        assert!(
            builtin_waveform_pcm(BuiltinWaveform::Sine, 48_000.0, 440.0, 0).is_empty(),
            "0 帧 ⇒ 空"
        );
        let fallback = builtin_waveform_pcm(BuiltinWaveform::Sine, 48_000.0, -3.0, 4_800);
        assert_eq!(fallback.len(), 4_800, "非法频率回退 440Hz，帧数不变");
        assert!(fallback.iter().any(|v| v.abs() > 0.1), "回退后仍须出声");
    }
}
