//! 标准 MIDI 文件 (SMF) 0/1 导出与回读 [ARCH-FMT-001 §5.5]。
//!
//! > **[ARCH-FMT-001 §5.5]** 基于 `midly` 库实现零堆分配的高速 SMF 序列化导出,
//! > 支持 Tempo Map 拍速标记、拍号变更与多通道独立分轨导出。
//!
//! ## 用别人的编码器 + 自己的解码器
//!
//! 导出走 `midly`（上游实现, 已核验 API 与 feature 门: `Smf::write_std` 需要
//! `midly` 的 `std` feature, 而根清单用 `default-features = false` 登记,
//! 因此本 crate 显式打开 `std` —— 见 `Cargo.toml` 注释）。
//!
//! **回读走 `midly` 的解析器, 但结构断言走本 crate 自己的字节级检查**:
//! [`track_chunks`] 直接按 SMF 的 chunk 头解析 `MThd`/`MTrk`（返回 [`TrackChunk`]）,
//! [`crate::vlq`] 是
//! 一份独立的 VLQ 解码器。因此判据是"两个独立实现互相钉住", 而不是"`midly`
//! 读自己写的东西" —— 后者对"库的编码与规范不符"完全无感。
//!
//! ## 关键事实（已核验, 见 notes §1）
//!
//! - SMF 头是 `MThd` + 大端 `u32` 长度(6) + 大端 `u16` 格式 + 大端 `u16` 轨道数
//!   + 大端 `u16` 时间分度 (Metrical 时的 PPQ);
//! - delta-time 与 meta 长度用 VLQ, 单值上限 `0x0FFF_FFFF` (28 位);
//! - `midly` **不会**自动追加 `EndOfTrack`（已核对 `smf.rs` 的 `write_raw` 只写
//!   传入的事件）; 因此本模块显式追加 `FF 2F 00`;
//! - `NoteOn` 且力度为 0 在约定上等价于 `NoteOff`。
//!
//! ## 边界（这次没有证明什么）
//!
//! - 拍号变更 (`TimeSignature`)、调号、滑音 (`SlideConfig`)、连击 (`ratchet`)、
//!   触发概率 (< 1.0) **不导出**; 登记在 notes 的 `pending`。
//!   `micro_timing_ticks` 会并入起始 tick。
//! - ⭐ ADR-0014 D3：`pitch_bend_curve` **逐点导出**为 `E0` 弯音事件（音符局部 tick
//!   ⇒ 绝对 tick）；量化规则见 `encode_pitch_bend_cents` / `decode_pitch_bend_cents`
//!   的对称舍入说明。
//! - ⭐ `#312`：**歌词**（`MidiNote::syllable`，非空）写成 `FF 05` 歌词元事件，
//!   位置是音符的**生效起点**（`micro_timing_ticks` 已并入）、排在同一 tick 的
//!   `NoteOn` **之前**，文本按 UTF-8 原样。
//!   ⚠ **音素**（`MidiNote::phonemes`）仍**不导出**：SMF 只有一种文本槽，
//!   把 SVS 的对齐数据写进歌词槽等于把对齐数据**伪装成歌词** ⇒ 由
//!   `yeban_export_midi` 的 `unsupported`（`phonemes`）如实登记。
//! - ⭐ `#317`：**回读侧也读** `FF 05` ⇒ [`ParsedMidi::lyrics`]（严格 UTF-8、非空、
//!   按 `(tick, text)` 排序）；空文本与非 UTF-8 分别计入
//!   [`ParsedMidi::empty_lyrics`] / [`ParsedMidi::non_utf8_lyrics`]（⛔ lossy）。
//!   ⚠ 解析器**只读不归属**：一条歌词属于哪颗音符由 `yeban-app` 的导入映射决定。
//! - ⭐ `#318`：**其余事件不静默丢弃** —— [`ParsedMidi::aux_events`] 按
//!   [`MidiAuxEventKind`] 的 24 类逐一计数（read），[`ParsedMidi::tracks`] 给出
//!   `MTrk` 条数。本 crate 只**读**这些数；"丢掉几条"由 `yeban-app` 的导入报告成对给出。
//! - ⭐ `#342`：**能落地的四类把内容也读出来** —— [`ParsedMidi::markers`]
//!   （`FF 06`，含文件 tick 与严格 UTF-8 文本）、[`ParsedMidi::track_names`]
//!   （`FF 03`）、[`ParsedMidi::tempos`]（`FF 51`/`FF 58` 的 tick 与值）、
//!   [`ParsedMidi::end_tick`]（文件最后一个事件的 tick）。落点是 `yeban-app`：
//!   marker → `SectionV3`、轨名 → `TrackV3::name`、唯一 tick 0 tempo/拍号 →
//!   `project.bpm` / `project.time_signature`（都是**单标量** ⇒ 只有不带 map 的文件
//!   能落）。⚠ **值一样 ≠ 没丢**：判据是"有没有被写进工程"。
//! - 歌词文本**不裁剪**：`Some("")` 不写事件，`Some(" ")` 原样写（不发明
//!   "空白算空"的规则）; 同一 tick 多条按**文本字节序**排，导出字节仍只由内容决定。
//! - 只导出 Metrical (PPQ) 时间分度; SMPTE 时间码文件在回读时被拒绝
//!   ([`MidiError::UnsupportedTimecode`])。
//! - 回读是**严格**的: 未闭合的音符与未匹配的 `NoteOff` 都是错误, 而不是被忽略。

use std::collections::BTreeMap;
use std::str::FromStr;

use midly::num::{u4, u7, u15, u24, u28};
use midly::{
    Format, Header, MetaMessage, MidiMessage, PitchBend, Smf, Timing, Track, TrackEvent,
    TrackEventKind,
};
use yeban_model::{EntityId, MidiNote};

/// 默认 PPQ（夜半的整数时钟基准 [MODEL-AST-001]）。
pub const DEFAULT_PPQ: u16 = 960;

/// ⭐ ADR-0015 D3：导出侧的一条控制器事件 —— **已经**是 7 位线的 `(controller, value)`。
///
/// 为什么这里不放 dB / 双极值：`midi.rs` 是 SMF **编码器**，只认 MIDI 字节语义；
/// 把自动化泳道换算成 CC 数值是映射层（`export.rs`）的事，两个单位放一起会造出
/// 第二份会漂移的换算事实源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportControlChange {
    /// 绝对 tick。
    pub tick: u64,
    /// MIDI 通道（0..=15）。
    ///
    /// T-FIX-2003178：`MidiCc` 泳道自带通道；音量/声相泳道没有通道字段，
    /// 由映射层填本轨的 `channel`。编码器⛔ 不再统一套一个轨道通道。
    pub channel: u8,
    /// 控制器号（0..=127）。
    pub controller: u8,
    /// 控制器值（0..=127）。
    pub value: u8,
}

/// 一个待导出的轨道。
///
/// 只有 `PartialEq`（没有 `Eq`）: 内含的 `yeban_model::MidiNote` 带 `probability: Option<f32>`。
#[derive(Clone, Debug, PartialEq)]
pub struct MidiExportTrack {
    /// 轨道名（写进 `TrackName` meta; 空字符串则不写该 meta）。
    pub name: String,
    /// MIDI 通道 0..=15。
    pub channel: u8,
    /// 音符（来自 `yeban_model::MidiNote`, 单一事实源）。
    pub notes: Vec<MidiNote>,
    /// ⭐ ADR-0015 D3/D4：控制器事件（CC 7 音量 / CC 10 声相由泳道换算而来；
    /// 其余控制器由 `MidiCc` 泳道原样写回）。
    ///
    /// 每条事件自带 `channel`（`MidiCc` 泳道按目标通道；音量/声相泳道按本轨
    /// `channel`）；空表 ⇒ **一个 CC 事件都不写** ⇒ 没有自动化泳道的工程导出字节
    /// 与改动前逐位相同。
    pub control_changes: Vec<ExportControlChange>,
    /// ⭐ 第五份报告 C-2：本轨弯音范围（半音，2..=24）。
    ///
    /// 2 = SMF 通行缺省（ADR-0014 D3 的换算逐位不变，⛔ 不写 RPN）。
    /// 大于 2 只由**映射层**在轨内有 `slide` 折入的宽弯音时给出
    /// （`yeban-midi::export` 按折入曲线的最大 |音分| 算）；编码器据此在
    /// 用到弯音的通道 tick 0 写 RPN 弯音灵敏度并按新范围换算。
    /// 纯 `pitch_bend_curve` 内容**不**抬范围 —— 它在 ±2 内钳位的既有
    /// 口径（D3 判据）不因本字段改变。
    pub bend_range_semitones: u8,
}

/// tempo map 里的一条记录。
///
/// 一条记录最多携带**两个** SMF 元事件: 一个 `Tempo` (`FF 51 03`) 与一个
/// `TimeSignature` (`FF 58 04`)。两个字段各自可以为 `None`
/// ⇒ 记录因此能如实表达真文件的三种形状: "只有 tempo"、"只有拍号"、"两者都有"。
/// "只有拍号"**不必**再凭空合成一条 `500000 µs` 的 tempo
/// （凭空合成是被修掉的缺陷; 见 `docs/ledger/integration-rulings-notes.md` 的 R5）。
///
/// ⚠️ `numerator` 与 `denominator_pow2` 是**一对**：只给其中一个时 `to_smf_bytes`
/// 回 [`MidiError::HalfTimeSignature`]（既不写事件、也不许凭空补另一半，更不许静默
/// 丢掉整条记录）。两个都 `None` 才是"这条记录不带拍号"。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiTempo {
    /// 绝对 tick。
    pub tick: u64,
    /// 每四分音符的微秒数 (`mpqn`)。`None` = 这条记录**不写** `Tempo` 事件
    /// （只写拍号）。
    pub microseconds_per_quarter: Option<u32>,
    /// 拍号分子 (拍/小节)。`None` 表示不写拍号事件。
    pub numerator: Option<u8>,
    /// 拍号分母的以 2 为底的幂 (4 = 四分音符)。
    pub denominator_pow2: Option<u8>,
}

impl MidiTempo {
    /// 由 BPM 换算 `mpqn`（四舍五入到微秒）。
    ///
    /// `mpqn = 60_000_000 / bpm`。走 `f64` 再四舍五入: BPM 是用户输入的十进制数,
    /// 用整数除法会把 120 BPM 变成 499999 微秒（真值 500000）。
    #[must_use]
    pub fn from_bpm(bpm: f64) -> Self {
        let mpqn = if bpm > 0.0 && bpm.is_finite() {
            (60_000_000.0 / bpm).round().clamp(1.0, 16_777_215.0) as u32
        } else {
            500_000
        };
        Self {
            tick: 0,
            microseconds_per_quarter: Some(mpqn),
            numerator: None,
            denominator_pow2: None,
        }
    }

    /// 由 BPM 与拍号构造。
    #[must_use]
    pub fn with_time_signature(bpm: f64, numerator: u8, denominator_pow2: u8) -> Self {
        Self {
            numerator: Some(numerator),
            denominator_pow2: Some(denominator_pow2),
            ..Self::from_bpm(bpm)
        }
    }
}

/// 导出格式: SMF 0 (单轨) 或 SMF 1 (多轨并行)。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiFormat {
    /// `MThd` 格式 0: 整个文件只有一条 `MTrk`, 所有通道塞在一起。
    SingleTrack,
    /// `MThd` 格式 1: 多条 `MTrk` 同时播放, 第 0 条是 conductor (tempo map)。
    Parallel,
}

impl MidiFormat {
    /// 写进 `MThd` 的格式号。
    #[must_use]
    pub const fn number(self) -> u16 {
        match self {
            Self::SingleTrack => 0,
            Self::Parallel => 1,
        }
    }

    /// 由格式号反解。
    #[must_use]
    pub const fn from_number(number: u16) -> Option<Self> {
        match number {
            0 => Some(Self::SingleTrack),
            1 => Some(Self::Parallel),
            _ => None,
        }
    }
}

/// 写出的一条 `FF 06` marker 事件（段落边界；T-FIX-2012513）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiMarker {
    /// 绝对 tick（960 PPQ）。
    pub tick: u64,
    /// 段落名；空串不写（与歌词/版权的"空文本不写"同一口径）。
    pub text: String,
}

/// 一次导出的完整输入。
#[derive(Clone, Debug, PartialEq)]
pub struct MidiExport {
    /// 格式。
    pub format: MidiFormat,
    /// 时间分度 (PPQ)。
    pub ppq: u16,
    /// Tempo map。每条记录带 `tick` 与可选的事件对 (tempo / 拍号)。
    ///
    /// 写出前按**内容**规范化排序（不是按本 `Vec` 的输入顺序）⇒ 导出字节只由内容
    /// 决定; 同一 tick 上"只有拍号"的记录排在"带 tempo"的记录之前。
    pub tempos: Vec<MidiTempo>,
    /// 轨道。
    pub tracks: Vec<MidiExportTrack>,
    /// 调号 [MODEL-AST-002]（写入 conductor 轨的首个元事件之一）。
    pub key_signature: Option<yeban_model::project::KeySignature>,
    /// 工程标题（⭐ [ARCH-EXT-002]：`MidiFormat::Parallel` 下作为 conductor 轨的
    /// `FF 03` 轨名写出；`None` / 空串 ⇒ 保留默认名 `"Yeban Conductor"`）。
    pub title: Option<String>,
    /// 版权声明（⭐ [ARCH-EXT-002]：非 `None` 且非空时写成 conductor 轨 tick 0 的
    /// `FF 02` 版权元事件；`None` / 空串 ⇒ 不写）。
    pub copyright: Option<String>,
    /// 段落标记（⭐ T-FIX-2012513：`FF 06` marker 事件，写在 conductor 轨——
    /// `Parallel` 下是第 0 条轨，`SingleTrack` 下并入唯一轨；空文本不写，
    /// 与歌词/版权的"空文本不写"同一口径）。
    pub markers: Vec<MidiMarker>,
    /// 鼓轨上被显式改成非 ch10（SMF 通道 9）的音符数（只作告警计数，不静默吞掉）。
    pub drum_channel_overrides: usize,
}

/// 导出失败的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MidiError {
    /// PPQ 为 0 或超过 15 位上限。
    InvalidPpq(u16),
    /// 通道号超过 15。
    ChannelOutOfRange(u8),
    /// 音高超过 127。
    PitchOutOfRange(u8),
    /// 力度超过 127。
    VelocityOutOfRange(u8),
    /// 时值为 0。
    ZeroDuration {
        /// 出问题的音符身份。
        note: EntityId,
    },
    /// 音符力度为 0 —— SMF **表达不了**这个值，导出必须拒绝而不是写出坏文件。
    ///
    /// 为什么必须拒绝（T-FIX-2003924 实测）：SMF 约定「`NoteOn` 力度 0 ≡ `NoteOff`」，
    /// 于是力度 0 的音符写出去会变成一条 `NoteOn vel=0`。回读时它被当作 `NoteOff`：
    /// 轻则那颗音符**静默消失**，重则把同通道同音高**另一颗仍在响的音符**提前关掉
    /// （截短一颗无关音符）。实测最小例：单颗力度 0 的音符导出 44 字节，回读直接
    /// `UnmatchedNoteOff`（整个文件读不出来）。
    ///
    /// 模型层 `MidiNote::velocity` 的契约是 `0..=127`（[`yeban_model::MidiNote`]），
    /// 所以 0 是**合法的工程状态**，⛔ 不在模型层禁；缺口只在 SMF 这一侧的表达力，
    /// 因此在这里**响亮拒绝**并点名那颗音符，⛔ 不钳位成 1（钳位会静默改写作者数据）。
    ZeroVelocity {
        /// 出问题的音符身份。
        note: EntityId,
    },
    /// 某个 delta-time 超过 VLQ 的 28 位上限。
    DeltaOverflow {
        /// 绝对 tick。
        tick: u64,
        /// 实际 delta。
        delta: u64,
    },
    /// 没有可写的轨道 (格式 1 至少需要一条)。
    NoTracks,
    /// `midly` 编码失败。
    Encode(String),
    /// `midly` 解析失败。
    Decode(String),
    /// 回读遇到 SMPTE 时间码 (`Timing::Timecode`), 本切片不支持。
    UnsupportedTimecode,
    /// 回读遇到非 0/1 的 SMF 格式号。
    UnsupportedFormat(u16),
    /// 回读发现未闭合的音符 (缺少 `NoteOff`)。
    UnclosedNote {
        /// `NoteOn` 所在的绝对 tick。
        start_tick: u64,
        /// 音高。
        key: u8,
    },
    /// 回读发现没有对应 `NoteOn` 的 `NoteOff`。
    UnmatchedNoteOff {
        /// 绝对 tick。
        tick: u64,
        /// 音高。
        key: u8,
    },
    /// tempo map 里的一条记录**只给了一半**拍号（分子与分母的以 2 为底的幂只有一个）。
    ///
    /// `FF 58 04` 的两个字段必须**成对**：只给一个时既写不出这个元事件，也**不许凭空补**
    /// 另一半（R5 修掉的正是"凭空合成"）。修之前这条记录被**静默丢掉**（整个 tick 上的
    /// 内容一起消失，调用方收到的却是 `Ok`）⇒ 现在明确拒绝。
    HalfTimeSignature {
        /// 出问题的 tick。
        tick: u64,
        /// 分子；`None` = 没给。
        numerator: Option<u8>,
        /// 分母的以 2 为底的幂；`None` = 没给。
        denominator_pow2: Option<u8>,
    },
    /// ⭐ ADR-0015 D3：控制器号或控制器值超过 **7 位**字段上限（0..=127）。
    ///
    /// 为什么必须拒绝而不是钳位：`midly` 的 `u7::new` 是**掩码**（`raw & 0x7F`）而不是
    /// 拒绝 ⇒ 越界的 `128` 会静默回绕成 `0`（与 [`Self::InvalidPpq`] 点名过的 `u15`
    /// 同一个坑）。控制器号与值都是作者给的数据，钳位会**改写**它。
    ControlByteOutOfRange {
        /// 越界的控制器号（⛔ 两个字段一起报，读数只有一条）。
        controller: u8,
        /// 越界的控制器值。
        value: u8,
    },
    /// 文件尾部剩余不足 8 字节，凑不出一个完整的 chunk 头。
    ///
    /// 旧行为是静默丢掉这段残渣并返回 `Ok`；现在必须响亮拒绝：
    /// 未处理/越界的数据不得被悄悄丢弃。
    TrailingResidue {
        /// 未被任何 chunk 覆盖的尾部字节数。
        bytes: usize,
    },
}

impl core::fmt::Display for MidiError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidPpq(ppq) => write!(f, "PPQ 非法: {ppq}"),
            Self::ChannelOutOfRange(channel) => write!(f, "通道号越界: {channel}"),
            Self::PitchOutOfRange(pitch) => write!(f, "音高越界: {pitch}"),
            Self::VelocityOutOfRange(velocity) => write!(f, "力度越界: {velocity}"),
            Self::ZeroDuration { note } => write!(f, "音符 {note} 的时值为 0"),
            Self::ZeroVelocity { note } => write!(
                f,
                "音符 {note} 的力度为 0: SMF 无法表达 0 力度 (NoteOn 力度 0 等价于 NoteOff), \
                 导出会写出回读不出来的文件"
            ),
            Self::DeltaOverflow { tick, delta } => {
                write!(f, "tick {tick} 处的 delta {delta} 超过 VLQ 的 28 位上限")
            }
            Self::NoTracks => f.write_str("没有可导出的轨道"),
            Self::Encode(message) => write!(f, "SMF 编码失败: {message}"),
            Self::Decode(message) => write!(f, "SMF 解析失败: {message}"),
            Self::UnsupportedTimecode => f.write_str("不支持 SMPTE 时间码分度"),
            Self::UnsupportedFormat(number) => write!(f, "不支持的 SMF 格式号: {number}"),
            Self::UnclosedNote { start_tick, key } => {
                write!(f, "tick {start_tick} 的音符 (key {key}) 没有 NoteOff")
            }
            Self::UnmatchedNoteOff { tick, key } => {
                write!(f, "tick {tick} 的 NoteOff (key {key}) 没有对应 NoteOn")
            }
            Self::HalfTimeSignature {
                tick,
                numerator,
                denominator_pow2,
            } => write!(
                f,
                "tick {tick} 的拍号只给了一半: numerator = {numerator:?}, \
                 denominator_pow2 = {denominator_pow2:?}"
            ),
            Self::ControlByteOutOfRange { controller, value } => {
                write!(f, "控制器字节越界: controller {controller}, value {value}")
            }
            Self::TrailingResidue { bytes } => {
                write!(f, "SMF 文件尾部残留 {bytes} 字节, 不足 8 字节的 chunk 头")
            }
        }
    }
}

impl std::error::Error for MidiError {}

/// `to_smf_bytes` 内部的一个**事件组**: 一条 [`MidiTempo`] 折成的
/// "可选 `Tempo` + 可选拍号"。
///
/// 它同时是排序键 (`Ord` 按字段顺序): 先 `tick`, 再 `Option<u32>` 的 `None < Some`
/// ⇒ "只有拍号"的组排在"带 tempo"的组之前。这正是回读规则的逆: 回读把拍号挂到
/// **紧邻的前一条**未配拍号的 tempo 上, 因此没有前驱 tempo 的拍号必然落成
/// "只有拍号"的记录, 而带 tempo 的组里两个事件相邻 ⇒ 配对原样回来。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TempoGroup {
    /// 绝对 tick。
    tick: u64,
    /// 折进 u24 的 `mpqn`; `None` = 这一组不写 `Tempo` 事件。
    microseconds_per_quarter: Option<u32>,
    /// 拍号 `(numerator, denominator_pow2)`; `None` = 这一组不写拍号事件。
    signature: Option<(u8, u8)>,
}

impl TempoGroup {
    /// 由一条 [`MidiTempo`] 折成一组 (两个事件值都取 u8/u24 的可表达范围)。
    ///
    /// # Errors
    ///
    /// 拍号**只给了一半** ⇒ [`MidiError::HalfTimeSignature`]。`FF 58 04` 的两个字段必须
    /// 成对：只给一个时既写不出拍号事件，也不许凭空补另一半（R5 修掉的正是"凭空合成"），
    /// 而静默丢掉整条记录会让调用方以为它写出去了。
    fn of(tempo: &MidiTempo) -> Result<Self, MidiError> {
        let signature = match (tempo.numerator, tempo.denominator_pow2) {
            (Some(numerator), Some(denominator_pow2)) => Some((numerator, denominator_pow2)),
            (None, None) => None,
            (numerator, denominator_pow2) => {
                return Err(MidiError::HalfTimeSignature {
                    tick: tempo.tick,
                    numerator,
                    denominator_pow2,
                });
            }
        };
        Ok(Self {
            tick: tempo.tick,
            microseconds_per_quarter: tempo
                .microseconds_per_quarter
                .map(|mpqn| mpqn.min(0x00FF_FFFF)),
            signature,
        })
    }

    /// 这一组是否会写出至少一个事件 (两个都是 `None` 的组写不出任何字节)。
    fn carries_an_event(&self) -> bool {
        self.microseconds_per_quarter.is_some() || self.signature.is_some()
    }
}

/// 内部规范化事件。
///
/// ⚠ 自 `#312` 起**不再** `Copy`: 歌词事件的文本是工程里的字符串（`String`），
/// 让它直接住在事件里（而不是靠一个只在单条轨道内有效的下标），排序键就能含文本
/// ⇒ 导出字节仍然只由**内容**决定（见 [`RawEvent::tie_break`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
enum RawEvent {
    NoteOn {
        tick: u64,
        channel: u8,
        key: u8,
        velocity: u8,
    },
    NoteOff {
        tick: u64,
        channel: u8,
        key: u8,
    },
    /// ⭐ `#312`：SMF 歌词元事件（`FF 05`）。文本按 UTF-8 原样写；
    /// 每颗 [`lyric_text`] 命中的音符**恰好一条**，位置是它的**生效起点**
    /// （`micro_timing_ticks` 已并入），且排在同一 tick 的 `NoteOn` **之前**
    /// （SMF 只把歌词锚在**时间**上，⛔ 不把它绑到某一颗具体音符：和弦上同一 tick
    /// 可能有多条歌词）。
    Lyric {
        tick: u64,
        text: String,
    },
    /// ⭐ ADR-0014 D3：通道弯音（`E0`）。`cents` 是音分；`range_semitones` 是
    /// 本轨的弯音范围（半音）—— 编码时按它换算 14 位值（缺省 2 = SMF 通行
    /// 缺省，1 音分 = 8192/200）。
    ///
    /// ⭐ 第五份报告 C-2：范围不再恒为 2 —— 轨内弯音（原曲线或 `slide` 折入
    /// 的曲线）超过 ±2 半音时，[`track_events`] 先在本通道 tick 0 放一条
    /// [`Self::BendRange`]（展开成 RPN 灵敏度四条 CC），再按新范围换算；
    /// 范围 ≤ 2 半音的轨不写 RPN、换算与改前逐位相同。
    PitchBend {
        tick: u64,
        channel: u8,
        cents: i16,
        range_semitones: u8,
    },
    /// ⭐ 第五份报告 C-2：弯音范围设定（RPN 弯音灵敏度）。只由
    /// [`track_events`] 在排序后**就地展开**成四条 [`Self::ControlChange`]
    /// （CC 101=0、CC 100=0、CC 6=`semitones`、CC 38=0），⛔ 不进编码器；
    /// 排序键让它落在同通道弯音之前（同为 rank 2、组内序 0）。
    BendRange {
        tick: u64,
        channel: u8,
        semitones: u8,
    },
    /// ⭐ ADR-0015 D3/D4：控制器改变（`B0`）。`controller` / `value` 都是 7 位线值
    /// （0..=127），由泳道换算而来（CC 7 = 音量、CC 10 = 声相、其余 = `MidiCc`
    /// 泳道的原始值）。
    ControlChange {
        tick: u64,
        channel: u8,
        controller: u8,
        value: u8,
    },
    Tempo {
        tick: u64,
        /// tempo map 里的**组号**: 同一条 [`MidiTempo`] 的两个事件共享它 ⇒
        /// 它们相邻落盘, 回读时才能配对回同一条记录。
        group: u32,
        microseconds_per_quarter: u32,
    },
    TimeSignature {
        tick: u64,
        /// 见 [`RawEvent::Tempo`] 的 `group`。
        group: u32,
        numerator: u8,
        denominator_pow2: u8,
    },
    KeySignature {
        tick: u64,
        sharps_flats: i8,
        is_minor: bool,
    },
    /// ⭐ [ARCH-EXT-002]：SMF 版权元事件（`FF 02`）。工程的 `author` 作为
    /// conductor 轨 tick 0 的版权声明写出；与 [`Self::Lyric`] 同理，文本住在
    /// 事件里 ⇒ 排序键含文本，导出字节仍只由**内容**决定。
    Copyright {
        tick: u64,
        text: String,
    },
    /// ⭐ T-FIX-2012513：SMF 段落标记元事件（`FF 06`）。文本按 UTF-8 原样写；
    /// 段落边界由 `export_from_project` 从 `project.sections` 取。
    /// 排序键与 tempo map 同组（rank 5、组内序 4）：同一 tick 多条 marker 按
    /// 文本字节序排 ⇒ 字节只由内容决定；落在 tempo 事件之后，不拆 tempo 组
    /// （回读配对只看 `tempos.last_mut()`，与 marker 无关）。
    Marker {
        tick: u64,
        text: String,
    },
}

impl RawEvent {
    fn tick(&self) -> u64 {
        match self {
            Self::NoteOn { tick, .. }
            | Self::NoteOff { tick, .. }
            | Self::Lyric { tick, .. }
            | Self::PitchBend { tick, .. }
            | Self::BendRange { tick, .. }
            | Self::ControlChange { tick, .. }
            | Self::Tempo { tick, .. }
            | Self::TimeSignature { tick, .. }
            | Self::KeySignature { tick, .. }
            | Self::Copyright { tick, .. }
            | Self::Marker { tick, .. } => *tick,
        }
    }

    /// 同一 tick 内的全序键: `(rank, 组, 组内序, 值, 文本)`。
    ///
    /// 必须给出**全序**, 否则同一 tick 的多个事件会按输入顺序落到文件里,
    /// 让"同一工程两次导出字节不同"。
    ///
    /// `rank` 的顺序是
    /// **NoteOff (0) < Lyric (1) < PitchBend (2) < ControlChange (3) < NoteOn (4)
    /// < tempo map (5)**:
    ///
    /// - 歌词在 `NoteOn` **之前**（SMF 的惯例："文本先于它所描述的音符"）——
    ///   但 SMF 只把歌词锚在**时间**上，⛔ 没有"这条歌词属于哪颗音符"的字段;
    /// - 同一 tick 多条歌词按**文本字节序**排（键的最后一元是 `&str`），
    ///   因此和弦上两颗音符各带一个音节时，字节仍只由内容决定;
    /// - 弯音在 `NoteOn` **之前**（ADR-0014 D3：起点处的曲线点要先设好，音符才以
    ///   弯音后的音高发声）、在 `NoteOff` 之后（收尾复位不许跑到关音前面）；
    ///   同 tick 同通道的多条弯音按**音分值**升序排（键的第四元由 `cents` 平移而得），
    ///   因此字节仍只由内容决定;
    /// - 控制器同样在 `NoteOn` **之前**（ADR-0015 D3：音量/声相要先就位，音符才以
    ///   该通道状态发声）；同 tick 同通道的多条 CC 按协议序排
    ///   （见 [`cc_protocol_order_key`]：RPN/NRPN 选参 101/100/99/98 在前、数据 6/38 居中、
    ///   其余按控制器号；⛔ 不再纯按控制器号，否则 RPN/NRPN 序列会被排散），
    ///   第四元由协议序键拼成 ⇒ 两条**不同**的 CC 永远比不出平局;
    /// - tempo map 的两类事件以 `(组, 组内序)` 排序: 一条记录的 `Tempo` 是组内序 `0`、
    ///   它的拍号是组内序 `1` ⇒ 两者**相邻**, 而回读时"拍号挂到紧邻的前一条
    ///   未配拍号的 tempo"恰好把它配回同一条记录。组号由内容决定
    ///   (见 `to_smf_bytes`), 因此字节仍然只由内容决定。
    fn tie_break(&self) -> (u8, u32, u8, u32, &str) {
        match self {
            Self::NoteOff { channel, key, .. } => (0, u32::from(*channel), 0, u32::from(*key), ""),
            Self::Lyric { text, .. } => (1, 0, 0, 0, text.as_str()),
            Self::PitchBend { channel, cents, .. } => (
                2,
                u32::from(*channel),
                // 组内序 1：同 tick 同通道的 `BendRange`（组内序 0）先落盘，
                // 范围先于用它的弯音（第五份报告 C-2）。
                1,
                // 平移到非负：i16::MIN ⇒ 0，保持音分大小的升序全序。
                (i32::from(*cents) - i32::from(i16::MIN)) as u32,
                "",
            ),
            Self::BendRange {
                channel, semitones, ..
            } => (2, u32::from(*channel), 0, u32::from(*semitones), ""),
            Self::ControlChange {
                channel,
                controller,
                value,
                ..
            } => (
                3,
                u32::from(*channel),
                0,
                cc_protocol_order_key(*controller, *value),
                "",
            ),
            Self::NoteOn {
                channel,
                key,
                velocity,
                ..
            } => (
                4,
                u32::from(*channel),
                0,
                (u32::from(*key) << 8) | u32::from(*velocity),
                "",
            ),
            Self::Tempo {
                group,
                microseconds_per_quarter,
                ..
            } => (5, *group, 0, *microseconds_per_quarter, ""),
            Self::TimeSignature {
                group,
                numerator,
                denominator_pow2,
                ..
            } => (
                5,
                *group,
                1,
                (u32::from(*numerator) << 8) | u32::from(*denominator_pow2),
                "",
            ),
            Self::KeySignature {
                sharps_flats,
                is_minor,
                ..
            } => (
                5,
                0,
                2,
                (((*sharps_flats as u8) as u32) << 8) | if *is_minor { 1 } else { 0 },
                "",
            ),
            // ⭐ [ARCH-EXT-002]：版权排在调号（组内序 2）之后（组内序 3），同 tick
            // 多条版权按**文本字节序**排 ⇒ 字节仍只由内容决定。
            Self::Copyright { text, .. } => (5, 0, 3, 0, text.as_str()),
            // ⭐ T-FIX-2012513：marker 排在版权（组内序 3）之后（组内序 4），同 tick
            // 多条按**文本字节序**排 ⇒ 字节仍只由内容决定。
            Self::Marker { text, .. } => (5, 0, 4, 0, text.as_str()),
        }
    }
}

/// ⭐ `#312`：**什么算一条歌词事件**的唯一定义 —— 导出编码器与
/// `yeban_export_midi` 的读数都调它，不写第二份判定。
///
/// - `syllable: Some(非空)` ⇒ 一条 `FF 05`（UTF-8 原样，不裁剪、不替换）;
/// - `syllable: None` 或 `Some("")` ⇒ **没有事件**（空文本没有内容可写）；
/// - `phonemes` **不在这里**：SMF 只有一种文本槽，把 SVS 的对齐数据写进歌词槽
///   等于**把对齐数据伪装成歌词** ⇒ 它们仍不导出，由 `yeban_export_midi` 的
///   `unsupported` 如实登记（`phonemes`）。
#[must_use]
pub fn lyric_text(note: &MidiNote) -> Option<&str> {
    match note.syllable.as_deref() {
        Some(text) if !text.is_empty() => Some(text),
        _ => None,
    }
}

/// 对称四舍五入（half away from zero）的整数除法：`numer / denom`。
///
/// 导出/回读的 14-bit 弯音换算共用这一条规则。向零截断会让正的音分值每轮
/// 少 1 音分（199→198→197），对称舍入则使整数音分在量化步长内稳定复现。
fn round_div(numer: i32, denom: i32) -> i32 {
    debug_assert!(denom > 0);
    let quotient = numer / denom;
    let remainder = numer % denom;
    if remainder.unsigned_abs() * 2 >= denom.unsigned_abs() {
        quotient + i32::signum(numer) * i32::signum(denom)
    } else {
        quotient
    }
}

/// 音分 ⇒ 居中 14-bit 弯音原值（`-8192..=8191`，`0 = center`）。
///
/// `range_semitones` 是轨内弯音范围（模型/导出侧保证 2..=24）；先按
/// `range_semitones × 100` 音分换算，再对称舍入并钳位到 midly 的 14-bit 域。
fn encode_pitch_bend_cents(cents: i16, range_semitones: u8) -> i16 {
    let range_cents = i32::from(range_semitones) * 100;
    debug_assert!(range_cents > 0, "弯音范围必须为正");
    round_div(i32::from(cents) * 8192, range_cents).clamp(-8192, 8191) as i16
}

/// 居中 14-bit 弯音原值 ⇒ 音分；与 [`encode_pitch_bend_cents`] 对称舍入。
fn decode_pitch_bend_cents(raw: i16, range_cents: i32) -> i16 {
    debug_assert!(range_cents > 0, "弯音范围必须为正");
    round_div(i32::from(raw) * range_cents, 8192).clamp(-range_cents, range_cents) as i16
}

/// 同 tick 同通道 CC 的协议序键（T-FIX-2012513）：RPN/NRPN 选参在前、数据居中、其余按控制器号。
///
/// 按控制器号升序会把一条 RPN 序列（101→100→6→38）排成 6→38→100→101、把 NRPN
/// 序列（99→98→6→38）排成 6→38→98→99，语义破坏；改用协议序后，选参（101/100/99/98）
/// 先于数据（6/38），其余控制器仍按控制器号。键的低位拼控制器号与值保全序
/// （同一控制器同一 tick 两条不同值的 CC 在模型里不存在，但手写 `MidiExport` 可能造出，
/// 不能比出平局）。编码器（[`RawEvent::tie_break`]）与映射层
/// （`export::track_control_changes`）共用此键。
#[must_use]
pub(crate) fn cc_protocol_order_key(controller: u8, value: u8) -> u32 {
    let rank = match controller {
        101 => 0,
        100 => 1,
        99 => 2,
        98 => 3,
        6 => 4,
        38 => 5,
        _ => 6,
    };
    (rank << 16) | (u32::from(controller) << 8) | u32::from(value)
}

/// 把一个音符的起始 tick 规范化 (把微时值并入, 并钳到 0)。
fn effective_start(note: &MidiNote) -> u64 {
    let offset = note.micro_timing_ticks.unwrap_or(0);
    if offset >= 0 {
        note.start_tick.saturating_add(offset as u64)
    } else {
        note.start_tick.saturating_sub(offset.unsigned_abs() as u64)
    }
}

/// 校验一个音符可以导出。
fn validate_note(note: &MidiNote, channel: u8) -> Result<(), MidiError> {
    if channel > 15 {
        return Err(MidiError::ChannelOutOfRange(channel));
    }
    if note.pitch > 127 {
        return Err(MidiError::PitchOutOfRange(note.pitch));
    }
    if note.velocity > 127 {
        return Err(MidiError::VelocityOutOfRange(note.velocity));
    }
    // ⭐ T-FIX-2003924：力度 0 是**合法工程状态**（模型契约 `0..=127`），但 SMF 表达不了
    // —— `NoteOn` 力度 0 在 SMF 里等价于 `NoteOff`，写出去的文件回读时那颗音符消失，
    // 甚至会把同通道同音高的另一颗音符提前关掉。⛔ 不钳位成 1（静默改写作者数据），
    // 在这里响亮拒绝并点名那颗音符。
    if note.velocity == 0 {
        return Err(MidiError::ZeroVelocity { note: note.id });
    }
    if note.duration_ticks == 0 {
        return Err(MidiError::ZeroDuration { note: note.id });
    }
    Ok(())
}

/// 把一条轨道的音符展开成规范化事件。
fn track_events(track: &MidiExportTrack) -> Result<Vec<RawEvent>, MidiError> {
    let mut events = Vec::with_capacity(track.notes.len() * 3 + track.control_changes.len());
    // ⭐ ADR-0015 D3 / T-FIX-2003178：控制器事件写在**各自记录的通道**上
    // （`MidiCc` 泳道可能来自不同于音符的多通道 SMF）。`u4::new` / `u7::new` 都是
    // **掩码**，越界会静默回绕 ⇒ 先响亮拒绝（同 `InvalidPpq` 的理由）。
    for cc in &track.control_changes {
        if cc.channel > 15 {
            return Err(MidiError::ChannelOutOfRange(cc.channel));
        }
        if cc.controller > 127 || cc.value > 127 {
            return Err(MidiError::ControlByteOutOfRange {
                controller: cc.controller,
                value: cc.value,
            });
        }
        events.push(RawEvent::ControlChange {
            tick: cc.tick,
            channel: cc.channel,
            controller: cc.controller,
            value: cc.value,
        });
    }
    // ⭐ 第五份报告 C-2：弯音范围由映射层经 `track.bend_range_semitones`
    // 给出（只为 `slide` 折入的宽弯音抬高，见该字段）。范围 ≤ 2 时不写
    // RPN、换算逐位旧；超过时先在每个用到弯音的通道 tick 0 放
    // `BendRange`（排序后展开成 RPN 四条 CC），全部弯音按新范围换算。
    let range_semitones = track.bend_range_semitones.clamp(2, 24);
    if range_semitones > 2 {
        let mut channels: Vec<u8> = Vec::new();
        for note in &track.notes {
            if !note.pitch_bend_curve.is_empty() {
                let channel = note.channel.unwrap_or(track.channel);
                if !channels.contains(&channel) {
                    channels.push(channel);
                }
            }
        }
        channels.sort_unstable();
        for channel in channels {
            events.push(RawEvent::BendRange {
                tick: 0,
                channel,
                semitones: range_semitones,
            });
        }
    }
    for note in &track.notes {
        let channel = note.channel.unwrap_or(track.channel);
        validate_note(note, channel)?;
        let start = effective_start(note);
        let end = start.saturating_add(note.duration_ticks);
        // ⭐ `#312`：歌词写在**生效起点**（与 NoteOn 同一个 tick），排序键保证它
        // 落在 NoteOn 之前。⛔ 不写 `phonemes`（见 [`lyric_text`]）。
        if let Some(text) = lyric_text(note) {
            events.push(RawEvent::Lyric {
                tick: start,
                text: text.to_owned(),
            });
        }
        // ⭐ ADR-0014 D3：逐点写 `pitch_bend_curve`（音符局部 tick ⇒ 绝对 tick）。
        // 末点不是 0 音分时在**音符结束处**补一条居中复位，⛔ 不让弯音泄漏到
        // 同通道的后续音符。
        if let Some(&(_, last_cents)) = note.pitch_bend_curve.last() {
            for &(rel_tick, cents) in &note.pitch_bend_curve {
                events.push(RawEvent::PitchBend {
                    tick: start.saturating_add(rel_tick),
                    channel,
                    cents,
                    range_semitones,
                });
            }
            if last_cents != 0 {
                events.push(RawEvent::PitchBend {
                    tick: end,
                    channel,
                    cents: 0,
                    range_semitones,
                });
            }
        }
        events.push(RawEvent::NoteOn {
            tick: start,
            channel,
            key: note.pitch,
            velocity: note.velocity,
        });
        events.push(RawEvent::NoteOff {
            tick: end,
            channel,
            key: note.pitch,
        });
    }
    sort_events(&mut events);
    // ⭐ 第五份报告 C-2：`BendRange` 在排序后就地展开成 RPN 四条 CC ——
    // 展开继承它排好的位置（同通道弯音之前），四条的相对顺序即 RPN 协议
    // 顺序（101 → 100 → 6 → 38）。
    expand_bend_ranges(&mut events);
    Ok(events)
}

/// 把 [`RawEvent::BendRange`] 就地展开成 RPN 弯音灵敏度的四条 CC
/// （CC 101=0、CC 100=0、CC 6=半音数、CC 38=0），其余事件原样保留。
fn expand_bend_ranges(events: &mut Vec<RawEvent>) {
    if !events
        .iter()
        .any(|event| matches!(event, RawEvent::BendRange { .. }))
    {
        return;
    }
    let mut expanded = Vec::with_capacity(events.len() + 3);
    for event in events.drain(..) {
        match event {
            RawEvent::BendRange {
                tick,
                channel,
                semitones,
            } => {
                for (controller, value) in [(101, 0), (100, 0), (6, semitones), (38, 0)] {
                    expanded.push(RawEvent::ControlChange {
                        tick,
                        channel,
                        controller,
                        value,
                    });
                }
            }
            other => expanded.push(other),
        }
    }
    *events = expanded;
}

/// 按 `(tick, tie_break)` 全序排序 —— 导出字节因此只由内容决定。
///
/// 用 `sort_by`（而不是 `sort_by_key`）：排序键里含歌词的 `&str`（借用自事件），
/// 让它只在比较期间借出，不要求键活过整个排序。
fn sort_events(events: &mut [RawEvent]) {
    events.sort_by(|left, right| {
        left.tick()
            .cmp(&right.tick())
            .then_with(|| left.tie_break().cmp(&right.tie_break()))
    });
}

/// 把绝对 tick 序列折成 delta, 并按 VLQ 上限校验。
fn deltas(ticks: impl Iterator<Item = u64>) -> Result<Vec<u32>, MidiError> {
    let mut out = Vec::new();
    let mut previous = 0u64;
    for tick in ticks {
        let delta = tick.saturating_sub(previous);
        if delta > u64::from(crate::vlq::VLQ_MAX) {
            return Err(MidiError::DeltaOverflow { tick, delta });
        }
        out.push(delta as u32);
        previous = tick;
    }
    Ok(out)
}

/// ISS-MX3399TW-94C318：由轨名推 GM 音色号。只认明确的乐器关键词；
/// 推不出时返回 `None` ⇒ 不写 Program Change（⛔ 不猜、旧字节逐位不变）。
fn gm_program_from_name(name: &str) -> Option<u8> {
    let lower = name.to_lowercase();
    let table: [(&str, u8); 12] = [
        ("piano", 0),
        ("organ", 16),
        ("guitar", 24),
        ("bass", 32),
        ("violin", 40),
        ("strings", 48),
        ("brass", 56),
        ("sax", 64),
        ("flute", 72),
        ("synth", 80),
        ("pad", 88),
        ("drum", 0),
    ];
    table
        .iter()
        .find(|(keyword, _)| lower.contains(keyword))
        .map(|(_, program)| *program)
}

fn lane_channel(events: &[RawEvent]) -> u8 {
    events
        .iter()
        .find_map(|event| match event {
            RawEvent::NoteOn { channel, .. }
            | RawEvent::NoteOff { channel, .. }
            | RawEvent::ControlChange { channel, .. }
            | RawEvent::PitchBend { channel, .. } => Some(*channel),
            _ => None,
        })
        .unwrap_or(0)
}

impl MidiExport {
    /// 编码为 SMF 字节。
    ///
    /// # Errors
    ///
    /// 见 [`MidiError`]。
    pub fn to_smf_bytes(&self) -> Result<Vec<u8>, MidiError> {
        // `MThd` 的时间分度是 **15 位**字段, 而 `midly` 的 `u15::new` 是**掩码**
        // (`raw & 0x7FFF`)、不是拒绝 ⇒ 超过上界的 ppq 会被**静默回绕**成另一个值。
        // 实测 (修之前, 单位 = 无量纲的 ppq 读数): 请求 `0x8000` 落盘成 `0x0000`,
        // 请求 `0x83C0` 落盘成 `0x03C0` (= 960), 请求 `0xFFFF` 落盘成 `0x7FFF`。
        // 那正是 `InvalidPpq` 的文档已经点名、却只实现了一半的情形。
        if self.ppq == 0 || self.ppq > 0x7FFF {
            return Err(MidiError::InvalidPpq(self.ppq));
        }
        if self.tracks.is_empty() {
            return Err(MidiError::NoTracks);
        }

        // tempo map 独立于轨道, 先规范化。
        //
        // 步骤 ①: 把每条 `MidiTempo` 折成一个**组** [`TempoGroup`], 丢掉两个事件都
        // 没有的空组; 步骤 ②: 组按**内容**升序排列 (不是按 `self.tempos` 的
        // 输入顺序) ⇒ 字节只由内容决定; 步骤 ③: 组号就是排序后的下标, 同一组的两个
        // 事件共享组号 ⇒ 它们相邻落盘 (见 `RawEvent::tie_break`)。
        let mut groups: Vec<TempoGroup> = self
            .tempos
            .iter()
            .map(TempoGroup::of)
            .collect::<Result<_, _>>()?;
        groups.retain(TempoGroup::carries_an_event);
        groups.sort_unstable();

        let mut tempo_events: Vec<RawEvent> = Vec::new();
        for (group, entry) in groups.into_iter().enumerate() {
            let group = u32::try_from(group).expect("组的条数远小于 u32 的上限");
            if let Some(microseconds_per_quarter) = entry.microseconds_per_quarter {
                tempo_events.push(RawEvent::Tempo {
                    tick: entry.tick,
                    group,
                    microseconds_per_quarter,
                });
            }
            if let Some((numerator, denominator_pow2)) = entry.signature {
                tempo_events.push(RawEvent::TimeSignature {
                    tick: entry.tick,
                    group,
                    numerator,
                    denominator_pow2,
                });
            }
        }
        if let Some(ks) = self.key_signature {
            tempo_events.push(RawEvent::KeySignature {
                tick: 0,
                sharps_flats: ks.sharps_flats,
                is_minor: ks.is_minor,
            });
        }
        // ⭐ [ARCH-EXT-002]：工程的 `author` ⇒ conductor 轨 tick 0 的 `FF 02`。
        // 空串没有内容可写（与歌词的"空文本不写"同一口径）。
        if let Some(copyright) = self.copyright.as_deref().filter(|text| !text.is_empty()) {
            tempo_events.push(RawEvent::Copyright {
                tick: 0,
                text: copyright.to_owned(),
            });
        }
        // ⭐ T-FIX-2012513：段落标记 ⇒ conductor 轨的 `FF 06`。空文本不写
        // （与歌词/版权的"空文本不写"同一口径）。
        for marker in &self.markers {
            if marker.text.is_empty() {
                continue;
            }
            tempo_events.push(RawEvent::Marker {
                tick: marker.tick,
                text: marker.text.clone(),
            });
        }
        sort_events(&mut tempo_events);

        // 每条输出轨道 = 一串规范化事件。
        let mut lanes: Vec<(Vec<u8>, Vec<RawEvent>)> = Vec::new();
        match self.format {
            MidiFormat::Parallel => {
                // ⭐ [ARCH-EXT-002]：conductor 轨名 = 工程标题；未给（`None` / 空串）
                // 时保留默认名 "Yeban Conductor"。
                let conductor_name = match self.title.as_deref() {
                    Some(title) if !title.is_empty() => title,
                    _ => "Yeban Conductor",
                };
                lanes.push((conductor_name.as_bytes().to_vec(), tempo_events));
                for track in &self.tracks {
                    lanes.push((track.name.as_bytes().to_vec(), track_events(track)?));
                }
            }
            MidiFormat::SingleTrack => {
                // 格式 0: 全部塞进一条 MTrk; 轨道名只在恰好一条输入轨道时保留。
                let name = if self.tracks.len() == 1 {
                    self.tracks[0].name.as_bytes().to_vec()
                } else {
                    Vec::new()
                };
                let mut events = tempo_events;
                for track in &self.tracks {
                    events.extend(track_events(track)?);
                }
                sort_events(&mut events);
                lanes.push((name, events));
            }
        }

        let header = Header::new(
            match self.format {
                MidiFormat::SingleTrack => Format::SingleTrack,
                MidiFormat::Parallel => Format::Parallel,
            },
            Timing::Metrical(u15::new(self.ppq)),
        );

        // 名字的字节必须活得比 `tracks` 久, 因此用 `unzip` 把名字从车道里**移出**来,
        // 而不是 clone 一份（`names` 的借用要活到 `tracks` 用完为止）。
        let (names, event_lanes): (Vec<Vec<u8>>, Vec<Vec<RawEvent>>) = lanes.into_iter().unzip();
        let mut tracks: Vec<Track<'_>> = Vec::with_capacity(event_lanes.len());
        for (index, events) in event_lanes.iter().enumerate() {
            let delta_list = deltas(events.iter().map(|event| event.tick()))?;
            let mut lane: Track<'_> = Vec::with_capacity(events.len() + 2);
            if !names[index].is_empty() {
                lane.push(TrackEvent {
                    delta: u28::new(0),
                    kind: TrackEventKind::Meta(MetaMessage::TrackName(&names[index])),
                });
            }
            // ⭐ ISS-MX3399TW-94C318：有明确乐器名时，在 tick 0 写 ProgramName
            // meta（FF 08）与 GM Program Change（C0），先于该轨任何音符。
            let name_text = String::from_utf8_lossy(&names[index]);
            if let Some(program) = gm_program_from_name(&name_text) {
                lane.push(TrackEvent {
                    delta: u28::new(0),
                    kind: TrackEventKind::Meta(MetaMessage::ProgramName(&names[index])),
                });
                lane.push(TrackEvent {
                    delta: u28::new(0),
                    kind: TrackEventKind::Midi {
                        channel: u4::new(lane_channel(events)),
                        message: MidiMessage::ProgramChange {
                            program: u7::new(program),
                        },
                    },
                });
            }
            for (event, delta) in events.iter().zip(&delta_list) {
                let kind = match event {
                    RawEvent::NoteOn {
                        channel,
                        key,
                        velocity,
                        ..
                    } => TrackEventKind::Midi {
                        channel: u4::new(*channel),
                        message: MidiMessage::NoteOn {
                            key: u7::new(*key),
                            vel: u7::new(*velocity),
                        },
                    },
                    RawEvent::NoteOff { channel, key, .. } => TrackEventKind::Midi {
                        channel: u4::new(*channel),
                        message: MidiMessage::NoteOff {
                            key: u7::new(*key),
                            vel: u7::new(0),
                        },
                    },
                    // ⭐ `#312`：`FF 05` 歌词元事件。文本按 UTF-8 原样写
                    // （`midly` 自己写 meta 长度 VLQ，不截断、不转义）。
                    RawEvent::Lyric { text, .. } => {
                        TrackEventKind::Meta(MetaMessage::Lyric(text.as_bytes()))
                    }
                    // ⭐ ADR-0014 D3 / T-FIX-925：音分 ⇒ `midly` 的**居中** 14-bit 值
                    // （0 = 中心）。换算按事件自带的弯音范围（半音）：范围 2 时
                    // 1 音分 = 8192/200。**对称四舍五入**（不是向零截断）—— 导出与
                    // 回读用同一规则，整数音分多轮往返不再逐轮向零漂移；越界钳位。
                    RawEvent::PitchBend {
                        channel,
                        cents,
                        range_semitones,
                        ..
                    } => TrackEventKind::Midi {
                        channel: u4::new(*channel),
                        message: MidiMessage::PitchBend {
                            bend: PitchBend::from_int(encode_pitch_bend_cents(
                                *cents,
                                *range_semitones,
                            )),
                        },
                    },
                    // ⭐ 第五份报告 C-2：`BendRange` 恒由 `track_events` 在排序后
                    // 展开成四条 CC，⛔ 到不了编码器；本臂只是穷尽匹配的兜底，
                    // 按 RPN 序列的第一条（CC 101=0）编码。
                    RawEvent::BendRange { channel, .. } => TrackEventKind::Midi {
                        channel: u4::new(*channel),
                        message: MidiMessage::Controller {
                            controller: u7::new(101),
                            value: u7::new(0),
                        },
                    },
                    // ⭐ ADR-0015 D3：`B0` 控制器事件。两个字节都是 7 位线
                    // （`track_events` 已拒绝越界值，这里不再钳位、也不再掩码）。
                    RawEvent::ControlChange {
                        channel,
                        controller,
                        value,
                        ..
                    } => TrackEventKind::Midi {
                        channel: u4::new(*channel),
                        message: MidiMessage::Controller {
                            controller: u7::new(*controller),
                            value: u7::new(*value),
                        },
                    },
                    RawEvent::Tempo {
                        microseconds_per_quarter,
                        ..
                    } => TrackEventKind::Meta(MetaMessage::Tempo(u24::new(
                        *microseconds_per_quarter,
                    ))),
                    RawEvent::TimeSignature {
                        numerator,
                        denominator_pow2,
                        ..
                    } => TrackEventKind::Meta(MetaMessage::TimeSignature(
                        *numerator,
                        *denominator_pow2,
                        24,
                        8,
                    )),
                    RawEvent::KeySignature {
                        sharps_flats,
                        is_minor,
                        ..
                    } => TrackEventKind::Meta(MetaMessage::KeySignature(*sharps_flats, *is_minor)),
                    // ⭐ [ARCH-EXT-002]：`FF 02` 版权元事件（UTF-8 原样，不截断）。
                    RawEvent::Copyright { text, .. } => {
                        TrackEventKind::Meta(MetaMessage::Copyright(text.as_bytes()))
                    }
                    // ⭐ T-FIX-2012513：`FF 06` 段落标记元事件（UTF-8 原样，不截断）。
                    RawEvent::Marker { text, .. } => {
                        TrackEventKind::Meta(MetaMessage::Marker(text.as_bytes()))
                    }
                };
                lane.push(TrackEvent {
                    delta: u28::new(*delta),
                    kind,
                });
            }
            // `midly` 不会自动追加 `EndOfTrack`（已核对上游 `write_raw`）, 必须自己写。
            lane.push(TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
            });
            tracks.push(lane);
        }

        let smf = Smf { header, tracks };
        let mut out = Vec::new();
        smf.write_std(&mut out)
            .map_err(|error| MidiError::Encode(error.to_string()))?;
        Ok(out)
    }
}

impl MidiExport {
    /// ⭐ `#312`：`to_smf_bytes` **会写出**的 `FF 05` 条数。
    ///
    /// 与编码器共用 [`lyric_text`] 这唯一判定 ⇒ "响应报几条"与"文件里几条"
    /// 不可能漂移。空字符串的 `syllable` 不计（没有内容可写）。
    #[must_use]
    pub fn lyric_events(&self) -> usize {
        self.tracks
            .iter()
            .flat_map(|track| track.notes.iter())
            .filter(|note| lyric_text(note).is_some())
            .count()
    }

    /// ⭐ T-FIX-2012513：`to_smf_bytes` **会写出**的 `FF 06` 条数。
    ///
    /// 与编码器共用同一判定（空文本不写）⇒ "响应报几条"与"文件里几条"
    /// 不可能漂移。
    #[must_use]
    pub fn marker_events(&self) -> usize {
        self.markers
            .iter()
            .filter(|marker| !marker.text.is_empty())
            .count()
    }

    /// ⭐ `#312`：带 `phonemes` 的音符数 —— SMF **没有**载体承载它们
    /// （只有一种文本槽，写进歌词槽等于把对齐数据伪装成歌词）。
    ///
    /// `yeban_export_midi` 的 `data.unsupported` / `data.unsupportedCounts`
    /// 直接读这个数（⛔ 不在 MCP 层重数一遍）。
    #[must_use]
    pub fn notes_with_phonemes(&self) -> u64 {
        let count = self
            .tracks
            .iter()
            .flat_map(|track| track.notes.iter())
            .filter(|note| !note.phonemes.is_empty())
            .count();
        u64::try_from(count).unwrap_or(u64::MAX)
    }

    /// ⭐ T-FIX-2003159：**实际写进 SMF** 的 CC 事件条数（与
    /// [`Self::control_change_distribution`] 同源，两者不可能漂移）。
    ///
    /// 计数 = 泳道 CC（各轨 `control_changes` 之和）+ 弯音范围 RPN 序列：
    /// 与 [`track_events`] 同口径，`bend_range_semitones > 2` 的轨上、有弯音音符的
    /// 每个通道在 tick 0 写四条 CC（101/100/6/38）。RPN 计入是**有意**的：
    /// 它们是文件里真实存在的 CC 事件，回读（`parse_smf`）数到的就是这个数；
    /// 不计入会让"回执条数"与"文件里条数"对不上。泳道 CC 与 RPN 在分布里按控制
    /// 器号分开可见（RPN 只出现在 101/100/6/38 四格）。
    #[must_use]
    pub fn control_change_count(&self) -> usize {
        self.control_change_distribution().values().sum()
    }

    /// ⭐ T-FIX-2003159：实际写进 SMF 的 CC 事件**按控制器号分布**
    ///（`BTreeMap` 升序；与 [`Self::control_change_count`] 同源）。
    ///
    /// 与编码器共用同一判定（见 [`track_events`]）：泳道 CC 直接按
    /// `control_changes` 的控制器号计；弯音范围 RPN 只在
    /// `bend_range_semitones > 2` 且本轨有弯音音符的通道上出现，每通道四条
    ///（101/100/6/38）。判据拿 `parse_smf` 回读的 `control_changes` 逐控制器
    /// 号对账，编码器口径漂移时先红。
    #[must_use]
    pub fn control_change_distribution(&self) -> BTreeMap<u8, usize> {
        let mut by_controller: BTreeMap<u8, usize> = BTreeMap::new();
        for track in &self.tracks {
            for cc in &track.control_changes {
                *by_controller.entry(cc.controller).or_insert(0) += 1;
            }
            // 弯音范围 RPN：与 `track_events` 的 `BendRange` 投放同口径 ——
            // 范围 > 2 时，有弯音音符的每个通道（音符自带通道，未给则落本轨通道）
            // 在 tick 0 写一条 RPN 序列（展开后四条 CC）。
            let range_semitones = track.bend_range_semitones.clamp(2, 24);
            if range_semitones > 2 {
                let mut channels: Vec<u8> = Vec::new();
                for note in &track.notes {
                    if !note.pitch_bend_curve.is_empty() {
                        let channel = note.channel.unwrap_or(track.channel);
                        if !channels.contains(&channel) {
                            channels.push(channel);
                        }
                    }
                }
                for controller in [101_u8, 100, 6, 38] {
                    *by_controller.entry(controller).or_insert(0) += channels.len();
                }
            }
        }
        by_controller
    }
}

/// 回读得到的一个音符。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParsedNote {
    /// 所在 `MTrk` 轨道索引（从 0 开始）。
    pub track: usize,
    /// MIDI 通道。
    pub channel: u8,
    /// 音高。
    pub key: u8,
    /// 力度。
    pub velocity: u8,
    /// 起始绝对 tick。
    pub start_tick: u64,
    /// 结束绝对 tick。
    pub end_tick: u64,
}

impl ParsedNote {
    /// 时值 (tick)。
    #[must_use]
    pub const fn duration_ticks(self) -> u64 {
        self.end_tick - self.start_tick
    }

    /// 与导出侧比较时的规范化键 `(channel, key, velocity, start_tick, duration)`。
    #[must_use]
    pub const fn key(self) -> (u8, u8, u8, u64, u64) {
        (
            self.channel,
            self.key,
            self.velocity,
            self.start_tick,
            self.duration_ticks(),
        )
    }
}

/// 回读得到的一条 `FF 05` 歌词事件。
///
/// ⭐ `#317`：**只在解析层读出来**，⛔ 不在这里发明"这条歌词属于哪颗音符"的归属 ——
/// 那是 `yeban-app` 的 `plan_midi_import` 的事（SMF 只把歌词锚在**时间**上）。
/// 文本按**严格 UTF-8** 解码：解码失败的事件不进本结构，只计入
/// [`ParsedMidi::non_utf8_lyrics`]。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedLyric {
    /// 这条事件在**文件里**的绝对 tick（⛔ 已换算到模型 960 PPQ 之前）。
    pub tick: u64,
    /// 严格 UTF-8 解码后的文本（**非空**；空事件只计入 [`ParsedMidi::empty_lyrics`]）。
    pub text: String,
}

/// 回读得到的一条 `FF 06` marker 事件。
///
/// ⭐ `#342`：**只在解析层读出来**，⛔ 不在这里发明"这条 marker 到哪结束"——
/// 区间由 `yeban-app` 的 `plan_midi_import` 按相邻 marker 的 tick 决定。
///
/// 与歌词的差别：非法 UTF-8 的 marker **仍保留在列表里**（`text == None`），因为它
/// 的 **tick 仍然是一个段落边界**；丢掉它会让下一段跨过那条边界（比丢文本更糟）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedMarker {
    /// 这条事件在**文件里**的绝对 tick（⛔ 已换算到模型 960 PPQ 之前）。
    pub tick: u64,
    /// 严格 UTF-8 文本；`None` = 负载**不是**合法 UTF-8（⛔ `from_utf8_lossy`、⛔ 猜）。
    pub text: Option<String>,
}

/// 回读得到的一条 `FF 03` 轨名 / `FF 04` 乐器名 / `FF 08` 程序名事件（ADR-0013）。
///
/// ⭐ `#342`：轨名是**每条 `MTrk` 自己的**属性，所以带上 `track`（文件里的 `MTrk`
/// 下标，0 起）。导入落点只有**一条** `TrackV3` ⇒ 去重规则在 `yeban-app` 里。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedTrackName {
    /// 这条事件所在的 `MTrk` 下标（文件顺序，0 起；⛔ 不是模型的 `EntityId`）。
    pub track: usize,
    /// 这条事件在**文件里**的绝对 tick。
    pub tick: u64,
    /// 严格 UTF-8 文本；`None` = 非法 UTF-8（⛔ lossy）。
    pub text: Option<String>,
}

/// SMF 里**除音符与歌词之外**、解析器读到的事件种类（⭐ `#318`，`#342` 改写口径）。
///
/// ⚠ 单位 = **事件条数**（⛔ 字节、⛔ tick）。
///
/// 这是"其余静默丢弃"清单的**闭集**：每个变体对应 SMF 的一种具名事件，
/// [`MidiAuxEventCounts`] 对每条事件**恰加一**（互不重叠、不漏）。`EndOfTrack`
/// **不在表里**：它是结构终止符，没有内容可丢（`midly` 消费它，本解析器不把它当载荷）。
///
/// ## 每一类今天有没有落点（`#342` 实测，⛔ 不再用"值一样就不算丢"当判据）
///
/// 判据是"导入路径**有没有把它写进工程**"。`yeban-midi` 的 `plan_midi_import` 今天
/// 能落地的是十类（[`crate::import::STORABLE_KINDS`]）：
///
/// - [`Self::Tempo`] → `project.bpm`（tick 0 的 `f64` 单标量）＋ `project.tempo_map`
///   （tick > 0，`Op::SetTempoPoint`；#349 扩展）。只在**导入空工程**时采纳；同一 tick
///   后到者生效。非空工程 ⇒ 整类 `dropped` 并列出全部值（不是"tempo map 无处可住"）。
/// - [`Self::TimeSignature`] → `project.time_signature`（tick 0 单标量）＋
///   `project.time_signature_map`（tick > 0）；门槛同 tempo（仅空工程采纳）。
/// - [`Self::TrackName`] → `TrackV3::name`。文件里**去重后恰一个非空合法名字**才落
///   （`MTrk` 很多、名字只有一种时，那个名字就是整份文件的名字）。
/// - [`Self::Marker`] → `YebanProjectV1::sections` 的一个 `SectionV3`
///   （相邻 marker 之间是一个 tick 区间）。零长度 / 非 UTF-8 的 marker 落不下去，
///   逐条报 `dropped`。
/// - [`Self::KeySignature`] → `project.key_signature`（**单标量**，同前两类的门槛）。
/// - [`Self::PitchBend`] → 音符的 `pitch_bend_curve`（ADR-0014 D2：只归属"该 tick 唯一
///   在发声"的那颗音符，空档 / 复音逐条报 `dropped`）。
/// - [`Self::ControlChange`] → 音轨的自动化泳道（ADR-0015 D2/D4：CC 7 → `TrackVolume`、
///   CC 10 → `TrackPan`，其余控制器原样进各自的 `MidiCc` 泳道；`plan_cc_lanes`
///   一条不丢，`dropped` 恒为 0）。
/// - [`Self::Copyright`] → `project.author`（⭐ [ARCH-EXT-002]：仅当导入**空工程**
///   且 `project.author` 为空时采纳 conductor 轨（第 0 轨）上唯一一条有效版权文本；
///   其余情形逐条 `dropped`）。
/// - [`Self::InstrumentName`] → 多轨拆分新建音轨的 `TrackV3::name`（⭐ ADR-0013 D1/D2/D3：
///   当前轨无有效 TrackName 时回退采纳唯一有效 InstrumentName；未采纳逐条 `dropped`）。
/// - [`Self::ProgramName`] → 多轨拆分新建音轨的 `TrackV3::name`（⭐ ADR-0013 D1/D2/D3：
///   当前轨无有效 TrackName 与 InstrumentName 时回退采纳唯一有效 ProgramName；未采纳逐条 `dropped`）。
/// - 其余 14 类：模型**没有**对应字段或没有映射规则 ⇒ 今天**全部**是 dropped。
///
/// ⚠ **"值一样"不等于"没丢"**：非空工程里 `tempo` 就算数值恰好等于工程 `bpm`，
/// 整类仍是 `dropped`（门槛是空工程，不是值相等）；空工程的多 tempo 文件可表达
/// （tick 0 → `bpm`、tick > 0 → `tempo_map`），不报整类丢失。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MidiAuxEventKind {
    /// `FF 51` tempo → `project.bpm` 与 `project.tempo_map`；工程为空时如实采纳（tick 0 进 bpm，tick > 0 进 tempo_map）。
    /// 非空工程或值越界时 dropped 且报告列出每个值。
    Tempo,
    /// `FF 58` 拍号 → `project.time_signature` 与 `project.time_signature_map`；工程为空时如实采纳（tick 0 进 time_signature，tick > 0 进 time_signature_map）。
    /// 非空工程或值越界时 dropped 且报告列出每个值。
    TimeSignature,
    /// `FF 03` 轨名 → `TrackV3::name`（导入**唯一**落点音轨）。去重后恰一个非空、
    /// 严格 UTF-8 的名字才落；多个不同名字 / 空名 / 非 UTF-8 ⇒ 该条 dropped。
    TrackName,
    /// `FF 06` marker → `YebanProjectV1::sections`（相邻 marker 之间一个 tick 区间）。
    /// 末尾与 `end_tick` 重合（零长度）/ 同一 tick 被后一条顶掉 / 非 UTF-8 ⇒ dropped。
    Marker,
    /// `FF 59` 调号 → `project.key_signature`（**单标量**，门槛同 tempo：仅导入空工程
    /// 时采纳 tick 0 的唯一一条；`Op::SetKeySignature`）。多条 / tick > 0 的调号图
    /// 没有落点（`key-signature-map-not-representable`），不再说"模型里没有家"。
    KeySignature,
    /// `B0` 控制器。⭐ ADR-0015 D1/D2/D4：解析层**全部读出**（⛔ 不筛控制器号），导入侧
    /// **全部有落点**：CC 7（通道音量）与 CC 10（声相）换算成音量/声相泳道的
    /// 采样点；其余控制器原样进各自的 `MidiCc` 泳道（原始 7 位值）。
    ControlChange,
    /// `C0` 音色切换。丢掉：`TrackV3::sampler` 是外部采样器**文件路径**，不是 program
    /// number；两者不是一回事。
    ProgramChange,
    /// `E0` 弯音。⭐ ADR-0014 D2：导入侧**有落点** —— 同轨同通道上**恰一颗**发声
    /// 音符时归属该音符的 `MidiNote::pitch_bend_curve`（与歌词同一条"唯一才归属"
    /// 原则）；0 颗或多颗（和弦复音共用通道）时无法诚实判定 ⇒ 逐条 dropped。
    PitchBend,
    /// `A0` 复音触后。丢掉：模型没有该字段。
    PolyAftertouch,
    /// `D0` 通道触后。丢掉：模型没有该字段。
    ChannelAftertouch,
    /// `F0` SysEx。丢掉：模型没有承载。
    SysEx,
    /// `F7` escape。丢掉：模型没有承载。
    Escape,
    /// `FF 01` 文本。⭐ [ARCH-EXT-002]：内容与计数同时读出（[`ParsedMidi::texts`]），
    /// 导入**空工程**时可作 `project.title` 的回退载体（conductor 轨无有效轨名时）；
    /// 未采纳时逐条 `dropped`。
    Text,
    /// `FF 02` 版权。⭐ [ARCH-EXT-002]：内容与计数同时读出（[`ParsedMidi::copyrights`]）；
    /// 导入**空工程**且 `project.author` 为空时采纳为 `project.author`（该条记入
    /// attached，不进 dropped）；其余情形逐条 `dropped`。
    Copyright,
    /// `FF 04` 乐器名。⭐ ADR-0013 D1/D2/D3：多轨拆分时若该轨无有效轨名，回退采纳为音轨名
    /// （已采纳记入落地）；其余情形逐条 `dropped`。
    InstrumentName,
    /// `FF 00` 轨号。丢掉：模型没有该字段。
    TrackNumber,
    /// `FF 07` cue point。丢掉：cue 是混音提示点，与 `SectionV3`（曲式区间）语义不同，
    /// 且模型没有 cue 实体。
    CuePoint,
    /// `FF 08` 音色名。⭐ ADR-0013 D1/D2/D3：多轨拆分时若该轨无有效轨名与乐器名，回退采纳为音轨名
    /// （已采纳记入落地）；其余情形逐条 `dropped`。
    ProgramName,
    /// `FF 09` 设备名。丢掉：模型没有该字段。
    DeviceName,
    /// `FF 20` MIDI 通道前缀。丢掉：`MidiNote` 没有 channel 字段（见导入报告的
    /// `note-channel-values`）。
    MidiChannelPrefix,
    /// `FF 21` MIDI 端口。丢掉：模型没有该字段。
    MidiPort,
    /// `FF 54` SMPTE 偏移。丢掉：模型没有该字段（SMPTE **时间分度**在解析层已拒绝，
    /// 但这条是 offset，另一件事）。
    SmpteOffset,
    /// `FF 7F` 音序器私有。丢掉：模型没有承载。
    SequencerSpecific,
    /// 未识别的 meta id。丢掉：模型没有承载（且本解析器不猜它的语义）。
    UnknownMeta,
}

impl MidiAuxEventKind {
    /// 全部变体，按**报告行里的固定顺序**排列（与枚举声明顺序一致）。
    pub const ALL: [Self; 24] = [
        Self::Tempo,
        Self::TimeSignature,
        Self::TrackName,
        Self::Marker,
        Self::KeySignature,
        Self::ControlChange,
        Self::ProgramChange,
        Self::PitchBend,
        Self::PolyAftertouch,
        Self::ChannelAftertouch,
        Self::SysEx,
        Self::Escape,
        Self::Text,
        Self::Copyright,
        Self::InstrumentName,
        Self::TrackNumber,
        Self::CuePoint,
        Self::ProgramName,
        Self::DeviceName,
        Self::MidiChannelPrefix,
        Self::MidiPort,
        Self::SmpteOffset,
        Self::SequencerSpecific,
        Self::UnknownMeta,
    ];

    /// 变体个数（计数数组的长度；报告遍历它）。
    pub const COUNT: usize = Self::ALL.len();

    /// 报告里用的稳定键名（kebab-case；⛔ 随枚举声明顺序变化 —— 顺序即 `ALL`）。
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Tempo => "tempo",
            Self::TimeSignature => "time-signature",
            Self::TrackName => "track-name",
            Self::Marker => "marker",
            Self::KeySignature => "key-signature",
            Self::ControlChange => "control-change",
            Self::ProgramChange => "program-change",
            Self::PitchBend => "pitch-bend",
            Self::PolyAftertouch => "poly-aftertouch",
            Self::ChannelAftertouch => "channel-aftertouch",
            Self::SysEx => "sysex",
            Self::Escape => "escape",
            Self::Text => "text",
            Self::Copyright => "copyright",
            Self::InstrumentName => "instrument-name",
            Self::TrackNumber => "track-number",
            Self::CuePoint => "cue-point",
            Self::ProgramName => "program-name",
            Self::DeviceName => "device-name",
            Self::MidiChannelPrefix => "midi-channel-prefix",
            Self::MidiPort => "midi-port",
            Self::SmpteOffset => "smpte-offset",
            Self::SequencerSpecific => "sequencer-specific",
            Self::UnknownMeta => "unknown-meta",
        }
    }
}

/// [`MidiAuxEventKind`] 的计数器：每条被读到的事件**恰加一**。
///
/// ⚠ 本结构只存 **read**（解析器读到的条数）；"丢掉几条"由 `yeban-app` 的
/// `MidiImportLosses` 成对给出。⭐ ADR-0014 / ADR-0015 之后**有落点的七类**
/// （tempo / 拍号 / 轨名 / marker / 调号 / 弯音 / 控制器）**可能** `dropped < read`
/// （内容真的进了工程）；其余 17 类仍是全损。
/// ⛔ 判据不许删 —— 它要能在"某一类从有落点退回全损"时自己说出来。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MidiAuxEventCounts {
    counts: [usize; MidiAuxEventKind::COUNT],
}

impl MidiAuxEventCounts {
    /// 读到的该类事件条数。
    #[must_use]
    pub const fn count(self, kind: MidiAuxEventKind) -> usize {
        self.counts[kind as usize]
    }

    /// 记一条（解析器内部用；`yeban-app` 只读）。
    pub fn record(&mut self, kind: MidiAuxEventKind) {
        self.counts[kind as usize] += 1;
    }

    /// 全部 aux 事件条数之和。
    #[must_use]
    pub fn total(self) -> usize {
        self.counts.iter().sum()
    }
}

/// 回读结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedMidi {
    /// 格式。
    pub format: MidiFormat,
    /// 时间分度 (PPQ)。
    pub ppq: u16,
    /// 文件里的 `MTrk` 条数（`MThd` 的轨道数；⭐ `#318` 的"轨分区"读数用它）。
    pub tracks: usize,
    /// ⭐ `#318`：除音符/歌词外、读到的事件计数（read 列）。
    ///
    /// 这是"其余静默丢弃"变成读数的地方；每个 [`MidiAuxEventKind`] 恰加一。
    /// ⚠ `EndOfTrack` 不计数（结构终止符，没有载荷）。
    /// ⭐ `#342`：`tempo` / `time-signature` / `track-name` / `marker` 四类的内容由
    /// [`Self::tempos`] / [`Self::track_names`] / [`Self::markers`] **同时**读出；
    /// **落不落进工程**由 `yeban-app` 决定（这里只保证"读到"与"读全"）。
    pub aux_events: MidiAuxEventCounts,
    /// tempo / 拍号记录（按**文件里出现的顺序**，逐 `MTrk` 拼接）。
    ///
    /// ⚠ 两条独立事件的配对（同一 tick 的 tempo 与拍号合进一条记录）是导出侧的
    /// 历史形状；导入侧**按字段过滤**取各自的序列（`microseconds_per_quarter` /
    /// `numerator`），⛔ 不假设"一条记录 = 一条事件"。
    pub tempos: Vec<MidiTempo>,
    /// ⭐ `#342`：全部 `FF 03` 轨名事件（**文件顺序**，⛔ 不去重、⛔ 不丢非 UTF-8）。
    pub track_names: Vec<ParsedTrackName>,
    /// ⭐ [ARCH-EXT-002]：全部 `FF 02` 版权事件（**文件顺序**，⛔ 不去重、⛔ 不丢非 UTF-8）。
    ///
    /// 与轨名同形状读出；**落不落进 `project.author`** 由 `plan_midi_import` 决定。
    pub copyrights: Vec<ParsedTrackName>,
    /// ⭐ [ARCH-EXT-002]：全部 `FF 01` 文本事件（**文件顺序**，⛔ 不去重、⛔ 不丢非 UTF-8）。
    ///
    /// 与轨名同形状读出；空工程导入时可作 `project.title` 的回退载体。
    pub texts: Vec<ParsedTrackName>,
    /// ⭐ ADR-0013：全部 `FF 04` 乐器名事件（**文件顺序**，⛔ 不去重、⛔ 不丢非 UTF-8）。
    pub instrument_names: Vec<ParsedTrackName>,
    /// ⭐ ADR-0013：全部 `FF 08` 程序名事件（**文件顺序**，⛔ 不去重、⛔ 不丢非 UTF-8）。
    pub program_names: Vec<ParsedTrackName>,
    /// ⭐ `#342`：全部 `FF 06` marker 事件（**文件顺序**，⛔ 不排序、⛔ 不去重）。
    ///
    /// 非 UTF-8 的 marker 也在表里（`text == None`）：它的 tick 仍是段落边界。
    pub markers: Vec<ParsedMarker>,
    /// ⭐ `#342`：文件里**最后一个事件**的绝对 tick（含 `EndOfTrack` 的 delta）。
    ///
    /// 最后一个 marker 的区间右端用它（SMF 的"文件结束"）。
    pub end_tick: u64,
    /// 全部音符, 按 `(start_tick, channel, key, velocity)` 排序。
    pub notes: Vec<ParsedNote>,
    /// ⭐ `#317`：可归属的歌词事件（**非空**且严格 UTF-8），按 `(tick, text)` 排序。
    ///
    /// 多条轨道的事件会合并到这一个列表里（与 [`Self::notes`] 的全轨合并同口径）；
    /// ⛔ 不丢、⛔ 不去重。空 `FF 05` 与非 UTF-8 事件不在这里（见下面两个计数）。
    pub lyrics: Vec<ParsedLyric>,
    /// `FF 05` 的负载**不是**合法 UTF-8 的事件数（⛔ 不做 lossy 替换、⛔ 不猜文本）。
    pub non_utf8_lyrics: usize,
    /// `FF 05` 的负载是**空**的事件数（空文本没有音节可写，⛔ 不是"丢失"）。
    pub empty_lyrics: usize,
    /// 全部 `FF 59` 调号事件（**文件顺序**）。
    pub key_signatures: Vec<ParsedKeySignature>,
    /// 全部 `E0` 弯音事件（**文件顺序**）。
    pub pitch_bends: Vec<ParsedPitchBend>,
    /// ⭐ ADR-0015 D1：全部 `B0` 控制器事件（**文件顺序**，⛔ 不筛选控制器号）。
    ///
    /// 解析层只负责"读到"；**哪些控制器有落点**（CC 7 → 音量、CC 10 → 声相、
    /// 其余 → 各自的 `MidiCc` 泳道）由 `yeban-midi` 的 `plan_midi_import` 决定
    /// （与 [`Self::pitch_bends`] 同一分工）。
    pub control_changes: Vec<ParsedControlChange>,
}

/// 回读得到的一条 `B0` 控制器事件（⭐ ADR-0015 D1）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedControlChange {
    /// 这条事件所在的 `MTrk` 下标（文件顺序，0 起；⛔ 不是模型的 `EntityId`）。
    pub track: usize,
    /// MIDI 通道（0..=15）。
    pub channel: u8,
    /// 这条事件在**文件里**的绝对 tick（⛔ 已换算到模型 960 PPQ 之前）。
    pub tick: u64,
    /// 控制器号（0..=127）。
    pub controller: u8,
    /// 控制器值（0..=127）。
    pub value: u8,
}

/// 回读的一条 `FF 59` 调号事件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParsedKeySignature {
    /// 绝对 tick。
    pub tick: u64,
    /// 升降号数量（-7 到 +7）。
    pub sharps_flats: i8,
    /// 是否为小调（false = Major, true = Minor）。
    pub is_minor: bool,
}

/// 回读得到的一条 `E0` 弯音事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedPitchBend {
    /// 这条事件所在的 `MTrk` 下标（文件顺序，0 起；⛔ 不是模型的 `EntityId`）。
    pub track: usize,
    /// MIDI 通道（0..=15）。
    pub channel: u8,
    /// 这条事件在**文件里**的绝对 tick（⛔ 已换算到模型 960 PPQ 之前）。
    pub tick: u64,
    /// 弯音深度（音分；按事件当刻该通道的 RPN 0 弯音灵敏度换算，
    /// 未设过 RPN 时缺省 ±2 半音 ⇒ ±200 音分内）。
    pub cents: i16,
}

/// 单个通道的 RPN 0（弯音灵敏度）状态机（⭐ 第五份报告 C-2 导入侧修复）。
///
/// `parse_smf` 按 (轨, 通道) 各持一份，轨首重置，缺省范围 ±2 半音
/// （与旧口径逐位一致）。只认 RPN 0：CC 101/100 选 RPN、CC 99/98 选
/// NRPN（数据录入 ⛔ 不作用于弯音范围）；CC 6（半音）/ CC 38（音分）
/// 仅在选中 RPN (0, 0) 时更新范围；RPN Null (127, 127) 后数据录入
/// 不再改范围。其它 RPN（如 1 号主音细调）的数据录入同样不碰范围。
#[derive(Clone, Copy)]
struct BendRangeState {
    /// 当前由 CC 101/100 选中的 RPN 号（高字节, 低字节）；(127, 127) = Null。
    rpn: (u8, u8),
    /// 数据录入当前是否作用于 RPN（`false` = NRPN 或未选）。
    rpn_selected: bool,
    /// 弯音范围的半音部分（CC 6 写入）。
    semitones: u8,
    /// 弯音范围的音分部分（CC 38 写入，按原值取）。
    cents_part: u8,
}

impl Default for BendRangeState {
    fn default() -> Self {
        Self {
            rpn: (127, 127),
            rpn_selected: false,
            semitones: 2,
            cents_part: 0,
        }
    }
}

impl BendRangeState {
    /// 喂一条 CC；只有 RPN 0 的数据录入会改弯音范围。
    fn on_controller(&mut self, controller: u8, value: u8) {
        match controller {
            101 => {
                self.rpn.0 = value;
                self.rpn_selected = true;
            }
            100 => {
                self.rpn.1 = value;
                self.rpn_selected = true;
            }
            99 | 98 => {
                self.rpn_selected = false;
            }
            6 if self.rpn_selected && self.rpn == (0, 0) => {
                self.semitones = value;
            }
            38 if self.rpn_selected && self.rpn == (0, 0) => {
                self.cents_part = value;
            }
            _ => {}
        }
    }

    /// 当前弯音范围（音分）= 半音 × 100 + 音分部分。
    fn range_cents(&self) -> i32 {
        i32::from(self.semitones) * 100 + i32::from(self.cents_part)
    }
}

/// SMF 里的一个 chunk: fourcc 与它在文件里的负载范围。
///
/// 用具名结构而不是 `([u8; 4], Range<usize>)` 元组: 后者会触发
/// `clippy::type_complexity`, 而且 `chunk.0` / `chunk.1` 在调用点无法自解释。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackChunk {
    /// chunk 标识 (`MThd` / `MTrk` / 其他)。
    pub fourcc: [u8; 4],
    /// 负载在文件字节里的范围。
    pub payload: std::ops::Range<usize>,
}

impl TrackChunk {
    /// 负载长度。
    #[must_use]
    pub fn len(&self) -> usize {
        self.payload.len()
    }

    /// `true` 表示空负载。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.payload.is_empty()
    }
}

/// 按 SMF 的 chunk 头把一个文件拆成 [`TrackChunk`] 列表。
///
/// 这是**本 crate 自己的**结构解析（大端 `u32` 长度）, 用来独立核验 `midly`
/// 写出的 chunk 布局, 而不是相信 `midly` 自己的解析器。
///
/// # Errors
///
/// 声明长度超出实际字节时返回 [`MidiError::Decode`]；文件尾部剩余不足 8 字节、
/// 凑不出下一个 chunk 头时返回 [`MidiError::TrailingResidue`]（不再静默丢弃）。
pub fn track_chunks(bytes: &[u8]) -> Result<Vec<TrackChunk>, MidiError> {
    let mut cursor = 0usize;
    let mut out = Vec::new();
    while cursor + 8 <= bytes.len() {
        let fourcc: [u8; 4] = bytes[cursor..cursor + 4].try_into().expect("4 字节");
        let len = u32::from_be_bytes([
            bytes[cursor + 4],
            bytes[cursor + 5],
            bytes[cursor + 6],
            bytes[cursor + 7],
        ]) as usize;
        let start = cursor + 8;
        if start + len > bytes.len() {
            return Err(MidiError::Decode(format!(
                "chunk {} 声明 {len} 字节, 但文件只剩 {} 字节",
                String::from_utf8_lossy(&fourcc),
                bytes.len() - start
            )));
        }
        out.push(TrackChunk {
            fourcc,
            payload: start..start + len,
        });
        cursor = start + len;
    }
    if cursor < bytes.len() {
        return Err(MidiError::TrailingResidue {
            bytes: bytes.len() - cursor,
        });
    }
    Ok(out)
}

/// 解析 SMF 字节。
///
/// SMF 1.0 要求 `MThd` 的 Metrical 时间分度是**正数** ⇒ 分度为 0 的头部明确
/// [`MidiError::InvalidPpq`]，而不是回出一个 `ppq == 0` 的读数（下游按 ppq 换算 tick
/// 就会除零，而本 crate 的导出侧本来就拒绝写出 0 ⇒ 只拒一半是不对称的）。
///
/// # Errors
///
/// 见 [`MidiError`]。
pub fn parse_smf(bytes: &[u8]) -> Result<ParsedMidi, MidiError> {
    let smf = Smf::parse(bytes).map_err(|error| MidiError::Decode(error.to_string()))?;
    let format = match smf.header.format {
        Format::SingleTrack => MidiFormat::SingleTrack,
        Format::Parallel => MidiFormat::Parallel,
        Format::Sequential => {
            return Err(MidiError::UnsupportedFormat(2));
        }
    };
    let ppq = match smf.header.timing {
        Timing::Metrical(division) => division.as_int(),
        Timing::Timecode(..) => return Err(MidiError::UnsupportedTimecode),
    };
    if ppq == 0 {
        return Err(MidiError::InvalidPpq(ppq));
    }

    let mut notes = Vec::new();
    let mut tempos = Vec::new();
    // ⭐ `#318`：除音符/歌词外的事件**逐类计数**（read 列）。
    // ⭐ `#342`：marker / 轨名的**内容**也在这里读出（tick + 严格 UTF-8 文本）；
    // 落不落进工程由 `yeban-app` 决定，本 crate ⛔ 不依赖模型。
    let mut aux_events = MidiAuxEventCounts::default();
    // ⭐ `#317`：`FF 05` 的三种命运在此分叉 —— 可解码的非空文本进 `lyrics`，
    // 空文本与非 UTF-8 各自计数（⛔ lossy、⛔ 静默丢）。
    let mut lyrics = Vec::new();
    let mut non_utf8_lyrics = 0usize;
    let mut empty_lyrics = 0usize;
    // ⭐ `#342`：`FF 06` / `FF 03` 的内容；非法 UTF-8 保留在表里（`text == None`），
    // 因为 marker 的 tick 仍是段落边界。
    let mut markers = Vec::new();
    let mut track_names = Vec::new();
    // ⭐ [ARCH-EXT-002]：`FF 02` / `FF 01` 的内容也读出（与轨名同形状），
    // 供空工程导入采纳 `project.author` / `project.title`。
    let mut copyrights = Vec::new();
    let mut texts = Vec::new();
    // ⭐ ADR-0013：`FF 04` / `FF 08` 的内容也读出（与轨名同形状），供拆分规划器回退。
    let mut instrument_names = Vec::new();
    let mut program_names = Vec::new();
    let mut key_signatures = Vec::new();
    let mut pitch_bends = Vec::new();
    // ⭐ ADR-0015 D1：`B0` 的内容与计数同时读出（落不落进工程由 `plan_midi_import` 决定）。
    let mut control_changes = Vec::new();
    let mut end_tick = 0u64;
    for (track_index, track) in smf.tracks.iter().enumerate() {
        let mut tick = 0u64;
        // ⭐ C-2：本轨 16 通道各一份 RPN 弯音灵敏度状态（轨首重置、缺省 ±2）。
        let mut bend_ranges = [BendRangeState::default(); 16];
        // (channel, key) -> (start_tick, velocity); 用 Vec 保序, 便于"后开先关"匹配。
        let mut open: Vec<(u8, u8, u64, u8)> = Vec::new();
        for event in track {
            tick += u64::from(event.delta.as_int());
            match event.kind {
                TrackEventKind::Midi { channel, message } => {
                    let channel = channel.as_int();
                    match message {
                        MidiMessage::NoteOn { key, vel } => {
                            let key = key.as_int();
                            let vel = vel.as_int();
                            if vel == 0 {
                                close_note(&mut open, &mut notes, track_index, channel, key, tick)?;
                            } else {
                                open.push((channel, key, tick, vel));
                            }
                        }
                        MidiMessage::NoteOff { key, .. } => {
                            // ⚠ 这里的 `..` 包含 note-off 的**释放力度**：模型没有
                            // 承载它的字段 ⇒ 导入侧按"每颗音符一个"如实报丢
                            // （`note-off-velocity-*`），⛔ 不冒充已处理。
                            close_note(
                                &mut open,
                                &mut notes,
                                track_index,
                                channel,
                                key.as_int(),
                                tick,
                            )?;
                        }
                        MidiMessage::Aftertouch { .. } => {
                            aux_events.record(MidiAuxEventKind::PolyAftertouch);
                        }
                        MidiMessage::Controller { controller, value } => {
                            aux_events.record(MidiAuxEventKind::ControlChange);
                            // ⭐ ADR-0015 D1：计数之外**还把内容读出来**（控制器号与值都是
                            // 7 位线，`as_int()` 已在解析层保证 < 128）。落不落进工程由
                            // `plan_midi_import` 决定，这里 ⛔ 不筛控制器号。
                            control_changes.push(ParsedControlChange {
                                track: track_index,
                                channel,
                                tick,
                                controller: controller.as_int(),
                                value: value.as_int(),
                            });
                            // ⭐ C-2：同一条 CC 同步喂给本通道的 RPN 状态机
                            //（只有 RPN 0 的数据录入会改弯音范围，见
                            // [`BendRangeState`]）。
                            bend_ranges[usize::from(channel)]
                                .on_controller(controller.as_int(), value.as_int());
                        }
                        MidiMessage::ProgramChange { .. } => {
                            aux_events.record(MidiAuxEventKind::ProgramChange);
                        }
                        MidiMessage::ChannelAftertouch { .. } => {
                            aux_events.record(MidiAuxEventKind::ChannelAftertouch);
                        }
                        MidiMessage::PitchBend { bend } => {
                            aux_events.record(MidiAuxEventKind::PitchBend);
                            // `as_int()` 已是**居中**的 14-bit 值（-8192..=8191，0 = 中心）；
                            // 换算按本通道**当刻**的 RPN 0 弯音灵敏度（缺省 ±2
                            // 半音，与旧口径逐位一致）。⭐ 第五份报告 C-2 的往返
                            // 不对称在此修复：导出侧对超 ±2 半音的轨写 RPN 并按
                            // 新范围换算，回读按同一范围折回。
                            // T-FIX-925：回读也走**对称舍入**，与导出侧同一规则；
                            // 否则整数音分多轮往返会逐轮向零漂移。
                            let range_cents = bend_ranges[usize::from(channel)].range_cents();
                            let cents = decode_pitch_bend_cents(bend.as_int(), range_cents);
                            pitch_bends.push(ParsedPitchBend {
                                track: track_index,
                                channel,
                                tick,
                                cents,
                            });
                        }
                    }
                }
                TrackEventKind::SysEx(_) => {
                    aux_events.record(MidiAuxEventKind::SysEx);
                }
                TrackEventKind::Escape(_) => {
                    aux_events.record(MidiAuxEventKind::Escape);
                }
                TrackEventKind::Meta(meta) => match meta {
                    // ⭐ `#317`：歌词的**唯一**读取点。严格 UTF-8（⛔ `from_utf8_lossy`）：
                    // 解不出来的字节**不冒充**文本，只让计数加一。
                    MetaMessage::Lyric(bytes) => match std::str::from_utf8(bytes) {
                        Ok("") => empty_lyrics += 1,
                        Ok(text) => lyrics.push(ParsedLyric {
                            tick,
                            text: text.to_owned(),
                        }),
                        Err(_) => non_utf8_lyrics += 1,
                    },
                    MetaMessage::Tempo(mpqn) => {
                        aux_events.record(MidiAuxEventKind::Tempo);
                        tempos.push(MidiTempo {
                            tick,
                            microseconds_per_quarter: Some(mpqn.as_int()),
                            numerator: None,
                            denominator_pow2: None,
                        });
                    }
                    MetaMessage::TimeSignature(numerator, denominator_pow2, _clocks, _notes) => {
                        aux_events.record(MidiAuxEventKind::TimeSignature);
                        // 配对按**出现顺序**, 且只看**紧邻的前一条**记录:
                        // 拍号挂到紧邻的那条同 tick、有 tempo、还没配拍号的记录上。
                        // 没有这样的前驱 ⇒ 这条拍号**如实**落成"只有拍号"的记录,
                        // **不**凭空合成 tempo (R5 修掉的正是合成)。
                        let attached = match tempos.last_mut() {
                            Some(last)
                                if last.tick == tick
                                    && last.microseconds_per_quarter.is_some()
                                    && last.numerator.is_none() =>
                            {
                                last.numerator = Some(numerator);
                                last.denominator_pow2 = Some(denominator_pow2);
                                true
                            }
                            _ => false,
                        };
                        if !attached {
                            tempos.push(MidiTempo {
                                tick,
                                microseconds_per_quarter: None,
                                numerator: Some(numerator),
                                denominator_pow2: Some(denominator_pow2),
                            });
                        }
                    }
                    // `FF 2F 00` 是结构终止符：没有载荷可丢，⛔ 不进 aux 计数。
                    MetaMessage::EndOfTrack => {}
                    MetaMessage::TrackNumber(_) => {
                        aux_events.record(MidiAuxEventKind::TrackNumber);
                    }
                    MetaMessage::Text(bytes) => {
                        aux_events.record(MidiAuxEventKind::Text);
                        // ⭐ [ARCH-EXT-002]：与轨名同形状读出，供空工程标题回退。
                        texts.push(ParsedTrackName {
                            track: track_index,
                            tick,
                            text: std::str::from_utf8(bytes).ok().map(str::to_owned),
                        });
                    }
                    MetaMessage::Copyright(bytes) => {
                        aux_events.record(MidiAuxEventKind::Copyright);
                        // ⭐ [ARCH-EXT-002]：与轨名同形状读出，落不落进 `project.author`
                        // 由 `plan_midi_import` 决定（这里 ⛔ 不筛）。
                        copyrights.push(ParsedTrackName {
                            track: track_index,
                            tick,
                            text: std::str::from_utf8(bytes).ok().map(str::to_owned),
                        });
                    }
                    MetaMessage::TrackName(bytes) => {
                        aux_events.record(MidiAuxEventKind::TrackName);
                        // ⭐ `#342`：轨名属于**这条 `MTrk`**，所以带上 `track_index`。
                        track_names.push(ParsedTrackName {
                            track: track_index,
                            tick,
                            text: std::str::from_utf8(bytes).ok().map(str::to_owned),
                        });
                    }
                    MetaMessage::InstrumentName(bytes) => {
                        aux_events.record(MidiAuxEventKind::InstrumentName);
                        // ⭐ ADR-0013：与轨名同形状读出，供拆分新轨命名回退链使用。
                        instrument_names.push(ParsedTrackName {
                            track: track_index,
                            tick,
                            text: std::str::from_utf8(bytes).ok().map(str::to_owned),
                        });
                    }
                    MetaMessage::Marker(bytes) => {
                        aux_events.record(MidiAuxEventKind::Marker);
                        // ⭐ `#342`：非法 UTF-8 **仍入表**（`text == None`）—— 它的
                        // tick 仍是段落边界，丢掉它会让下一段跨过那条边界。
                        markers.push(ParsedMarker {
                            tick,
                            text: std::str::from_utf8(bytes).ok().map(str::to_owned),
                        });
                    }
                    MetaMessage::CuePoint(_) => {
                        aux_events.record(MidiAuxEventKind::CuePoint);
                    }
                    MetaMessage::ProgramName(bytes) => {
                        aux_events.record(MidiAuxEventKind::ProgramName);
                        // ⭐ ADR-0013：与轨名同形状读出，供拆分新轨命名回退链使用。
                        program_names.push(ParsedTrackName {
                            track: track_index,
                            tick,
                            text: std::str::from_utf8(bytes).ok().map(str::to_owned),
                        });
                    }
                    MetaMessage::DeviceName(_) => {
                        aux_events.record(MidiAuxEventKind::DeviceName);
                    }
                    MetaMessage::MidiChannel(_) => {
                        aux_events.record(MidiAuxEventKind::MidiChannelPrefix);
                    }
                    MetaMessage::MidiPort(_) => {
                        aux_events.record(MidiAuxEventKind::MidiPort);
                    }
                    MetaMessage::SmpteOffset(_) => {
                        aux_events.record(MidiAuxEventKind::SmpteOffset);
                    }
                    MetaMessage::KeySignature(sf, mi) => {
                        aux_events.record(MidiAuxEventKind::KeySignature);
                        key_signatures.push(ParsedKeySignature {
                            tick,
                            sharps_flats: sf,
                            is_minor: mi,
                        });
                    }
                    MetaMessage::SequencerSpecific(_) => {
                        aux_events.record(MidiAuxEventKind::SequencerSpecific);
                    }
                    MetaMessage::Unknown(..) => {
                        aux_events.record(MidiAuxEventKind::UnknownMeta);
                    }
                },
            }
        }
        if let Some(&(_, key, start_tick, _)) = open.first() {
            return Err(MidiError::UnclosedNote { start_tick, key });
        }
        // ⭐ `#342`：`tick` 已经加过这条 `MTrk` 的**全部** delta（含 `EndOfTrack`
        // 之前的尾巴）⇒ 它是这条轨的结束 tick；文件结束 = 各轨的最大值。
        end_tick = end_tick.max(tick);
    }

    notes.sort_by_key(|note| note.key());
    // 确定性：歌词按 `(tick, text)` 排序（同一 tick 内按文本字节序）。归属只看
    // tick 上的**计数**，因此排序不影响"唯一才归属"的判定。
    lyrics.sort_by(|left, right| {
        left.tick
            .cmp(&right.tick)
            .then_with(|| left.text.cmp(&right.text))
    });
    Ok(ParsedMidi {
        format,
        ppq,
        tracks: smf.tracks.len(),
        aux_events,
        tempos,
        track_names,
        copyrights,
        texts,
        instrument_names,
        program_names,
        markers,
        end_tick,
        notes,
        lyrics,
        non_utf8_lyrics,
        empty_lyrics,
        key_signatures,
        pitch_bends,
        control_changes,
    })
}

/// 关掉一个已开启的音符 (后开先关)。
fn close_note(
    open: &mut Vec<(u8, u8, u64, u8)>,
    notes: &mut Vec<ParsedNote>,
    track: usize,
    channel: u8,
    key: u8,
    tick: u64,
) -> Result<(), MidiError> {
    let Some(index) = open
        .iter()
        .rposition(|&(open_channel, open_key, _, _)| open_channel == channel && open_key == key)
    else {
        return Err(MidiError::UnmatchedNoteOff { tick, key });
    };
    let (_, _, start_tick, velocity) = open.remove(index);
    notes.push(ParsedNote {
        track,
        channel,
        key,
        velocity,
        start_tick,
        end_tick: tick,
    });
    Ok(())
}

/// 由模型层的 `MidiNote` 集合构造一条导出轨道。
///
/// 通道按 `channel` 参数统一给定; 分通道导出请调用方按通道拆成多条轨道。
#[must_use]
pub fn track_from_notes(
    name: impl Into<String>,
    channel: u8,
    notes: &[MidiNote],
) -> MidiExportTrack {
    MidiExportTrack {
        name: name.into(),
        channel,
        notes: notes.to_vec(),
        control_changes: Vec::new(),
        bend_range_semitones: 2,
    }
}

/// 解析一个 26 字符 ULID 文本（测试与工具用）。
///
/// # Errors
///
/// 非法 ULID 文本。
pub fn entity_id(text: &str) -> Result<EntityId, MidiError> {
    EntityId::from_str(text).map_err(|error| MidiError::Decode(error.to_string()))
}
