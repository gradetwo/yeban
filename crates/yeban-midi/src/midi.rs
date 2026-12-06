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

#[cfg(test)]
mod tests {
    use super::*;

    fn note(start_tick: u64, pitch: u8, duration_ticks: u64, velocity: u8) -> MidiNote {
        MidiNote {
            velocity,
            ..MidiNote::new(EntityId::new(), start_tick, pitch, duration_ticks)
        }
    }

    fn export(format: MidiFormat, tracks: Vec<MidiExportTrack>) -> MidiExport {
        MidiExport {
            drum_channel_overrides: 0,
            format,
            ppq: DEFAULT_PPQ,
            tempos: vec![MidiTempo::with_time_signature(120.0, 4, 2)],
            tracks,
            key_signature: None,
            title: None,
            copyright: None,
            markers: Vec::new(),
        }
    }

    /// 在字节里找一段子序列（判据用；只找**唯一**的歌词/音符前缀）。
    fn position(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    /// 判据 (T-FIX-2012513)：段落标记写成 conductor 轨的 `FF 06` 并往返；
    /// 空文本 marker 不写（与歌词/版权的"空文本不写"同一口径）。
    #[test]
    fn section_markers_round_trip_as_ff06_on_the_conductor_track() {
        let track = MidiExportTrack {
            name: "Lead".to_owned(),
            channel: 0,
            notes: vec![note(1920, 60, 480, 100)],
            control_changes: Vec::new(),
            bend_range_semitones: 2,
        };
        let export = MidiExport {
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: vec![MidiTempo::with_time_signature(120.0, 4, 2)],
            tracks: vec![track],
            key_signature: None,
            title: Some("Song".to_owned()),
            copyright: None,
            markers: vec![
                MidiMarker {
                    tick: 0,
                    text: "Intro".to_owned(),
                },
                MidiMarker {
                    tick: 960,
                    text: "Verse".to_owned(),
                },
                MidiMarker {
                    tick: 1920,
                    text: "Chorus".to_owned(),
                },
                MidiMarker {
                    tick: 2880,
                    text: String::new(),
                },
            ],
        };
        assert_eq!(export.marker_events(), 3, "空文本 marker 不计入也不写出");
        let bytes = export.to_smf_bytes().expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(
            parsed
                .markers
                .iter()
                .map(|marker| (marker.tick, marker.text.clone()))
                .collect::<Vec<_>>(),
            vec![
                (0, Some("Intro".to_owned())),
                (960, Some("Verse".to_owned())),
                (1920, Some("Chorus".to_owned())),
            ],
            "三条 marker 按 tick 往返，空文本那条不存在"
        );
        // marker 在 conductor 轨（第 0 条 MTrk）⇒ 其字节先于任何音符字节。
        let intro_at = position(&bytes, b"Intro").expect("Intro 字节必须在文件里");
        let note_on_at = position(&bytes, &[0x90, 60, 100]).expect("NoteOn 字节必须在文件里");
        assert!(
            intro_at < note_on_at,
            "marker 字节（conductor 轨）必须先于音符字节（音符轨）"
        );
    }

    /// 判据 (T-FIX-2012513)：同 tick 同通道的 CC 按 RPN/NRPN 协议序落盘，
    /// ⛔ 不按控制器号。输入 Vec 故意按控制器号排（6→38→100→101），
    /// 编码器必须把它排回协议序（101→100→6→38）。
    #[test]
    fn same_tick_cc_follow_rpn_protocol_order_not_controller_order() {
        let track = MidiExportTrack {
            name: "Lead".to_owned(),
            channel: 0,
            notes: vec![note(1920, 60, 480, 100)],
            control_changes: vec![
                ExportControlChange {
                    tick: 960,
                    channel: 0,
                    controller: 6,
                    value: 12,
                },
                ExportControlChange {
                    tick: 960,
                    channel: 0,
                    controller: 38,
                    value: 0,
                },
                ExportControlChange {
                    tick: 960,
                    channel: 0,
                    controller: 100,
                    value: 0,
                },
                ExportControlChange {
                    tick: 960,
                    channel: 0,
                    controller: 101,
                    value: 0,
                },
                ExportControlChange {
                    tick: 960,
                    channel: 0,
                    controller: 99,
                    value: 2,
                },
                ExportControlChange {
                    tick: 960,
                    channel: 0,
                    controller: 98,
                    value: 1,
                },
                ExportControlChange {
                    tick: 960,
                    channel: 0,
                    controller: 7,
                    value: 100,
                },
            ],
            bend_range_semitones: 2,
        };
        let bytes = export(MidiFormat::Parallel, vec![track])
            .to_smf_bytes()
            .expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(
            parsed
                .control_changes
                .iter()
                .map(|cc| (cc.tick, cc.channel, cc.controller, cc.value))
                .collect::<Vec<_>>(),
            vec![
                (960, 0, 101, 0),
                (960, 0, 100, 0),
                (960, 0, 99, 2),
                (960, 0, 98, 1),
                (960, 0, 6, 12),
                (960, 0, 38, 0),
                (960, 0, 7, 100),
            ],
            "RPN 选参 101/100 在前、NRPN 选参 99/98 其次、数据 6/38 居中、其余 CC 7 殿后"
        );
    }

    /// ⭐ `#312` 判据 1: 非空 `syllable` 写成 `FF 05`，排在同一 tick 的 `NoteOn`
    /// **之前**，文本按 UTF-8 原样（`"啊"` = `E5 95 8A`）。
    #[test]
    fn lyric_syllables_become_ff05_events_before_their_note_on() {
        let mut first = note(0, 60, 480, 100);
        first.syllable = Some("la".to_owned());
        let mut second = note(960, 62, 480, 100);
        second.syllable = Some("啊".to_owned());
        let source = export(
            MidiFormat::SingleTrack,
            vec![track_from_notes("", 0, &[first, second])],
        );
        assert_eq!(source.lyric_events(), 2, "两颗音符各一条歌词");
        let bytes = source.to_smf_bytes().expect("导出");
        let chunks = track_chunks(&bytes).expect("chunk 布局");
        let lane = &bytes[chunks[1].payload.clone()];

        let la = [0xFF, 0x05, 0x02, b'l', b'a'];
        let ah = [0xFF, 0x05, 0x03, 0xE5, 0x95, 0x8A];
        let la_at = position(lane, &la).expect("`la` 的 FF 05 必须在");
        let ah_at = position(lane, &ah).expect("`啊` 的 FF 05 必须在（UTF-8 原样）");
        assert!(la_at < ah_at, "两条歌词按 tick 升序落盘");
        let first_note_on = position(lane, &[0x90, 60, 100]).expect("第一颗 NoteOn 必须在");
        assert!(
            la_at < first_note_on,
            "同一 tick 的歌词必须排在 NoteOn **之前**"
        );

        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.notes.len(), 2, "歌词事件不影响音符回读");
    }

    /// ⭐ `#317` 判据 1: 回读侧把 `FF 05` 读成 `(文件 tick, 文本)`，tick 是**生效起点**
    ///（第三颗 `micro_timing_ticks = -12` ⇒ 1908），⛔ 不是模型 960 PPQ 换算后的值。
    #[test]
    fn parser_reads_ff05_lyrics_with_their_file_ticks() {
        let mut first = note(0, 60, 480, 100);
        first.syllable = Some("do".to_owned());
        let mut second = note(960, 64, 480, 100);
        second.syllable = Some("re".to_owned());
        let mut third = note(1920, 67, 480, 100);
        third.micro_timing_ticks = Some(-12);
        third.syllable = Some("mi".to_owned());
        let mut fourth = note(2880, 72, 480, 100);
        fourth.syllable = Some("fa".to_owned());
        let bytes = export(
            MidiFormat::SingleTrack,
            vec![track_from_notes("", 0, &[first, second, third, fourth])],
        )
        .to_smf_bytes()
        .expect("导出");
        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(
            parsed.lyrics,
            vec![
                ParsedLyric {
                    tick: 0,
                    text: "do".to_owned(),
                },
                ParsedLyric {
                    tick: 960,
                    text: "re".to_owned(),
                },
                ParsedLyric {
                    tick: 1908,
                    text: "mi".to_owned(),
                },
                ParsedLyric {
                    tick: 2880,
                    text: "fa".to_owned(),
                },
            ],
            "歌词按 (tick, text) 排序；tick = 音符的生效起点（含 micro -12）"
        );
        assert_eq!(
            (parsed.non_utf8_lyrics, parsed.empty_lyrics),
            (0, 0),
            "四条都是非空合法 UTF-8"
        );
        assert_eq!(parsed.notes.len(), 4, "歌词不影响音符回读");
    }

    /// ⭐ `#317` 判据 2: 空 `FF 05` 只计数（没有音节可写），非 UTF-8 **严格拒绝**
    /// —— ⛔ `from_utf8_lossy`，⛔ 猜文本；两者都不进 `lyrics`。
    #[test]
    fn parser_counts_empty_and_non_utf8_lyrics_without_guessing() {
        fn hand_built(lyric: &[u8]) -> Vec<u8> {
            let mut payload = vec![0x00, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x05];
            payload.push(u8::try_from(lyric.len()).expect("测试文本很短"));
            payload.extend_from_slice(lyric);
            payload.extend_from_slice(&[0x60, 0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00]);
            let mut bytes = Vec::new();
            bytes.extend_from_slice(b"MThd");
            bytes.extend_from_slice(&6u32.to_be_bytes());
            bytes.extend_from_slice(&0u16.to_be_bytes());
            bytes.extend_from_slice(&1u16.to_be_bytes());
            bytes.extend_from_slice(&96u16.to_be_bytes());
            bytes.extend_from_slice(b"MTrk");
            bytes.extend_from_slice(
                &u32::try_from(payload.len())
                    .expect("测试负载很短")
                    .to_be_bytes(),
            );
            bytes.extend_from_slice(&payload);
            bytes
        }

        let empty = parse_smf(&hand_built(b"")).expect("空歌词是合法 SMF");
        assert!(empty.lyrics.is_empty(), "空文本没有音节");
        assert_eq!((empty.empty_lyrics, empty.non_utf8_lyrics), (1, 0));
        assert_eq!(empty.notes.len(), 1, "音符照常回读");

        let invalid = parse_smf(&hand_built(&[0xFF, 0xFE])).expect("非 UTF-8 歌词是合法 SMF");
        assert!(invalid.lyrics.is_empty(), "⛔ lossy：不产生替换文本");
        assert_eq!((invalid.empty_lyrics, invalid.non_utf8_lyrics), (0, 1));
        assert_eq!(invalid.notes.len(), 1, "音符照常回读");
    }

    /// ⭐ [ARCH-EXT-002] 判据 1（导出面）：`title` ⇒ conductor 轨的 `FF 03` 名，
    /// `copyright` ⇒ conductor 轨 tick 0 的 `FF 02`；两者为空时分别回到默认名与
    /// "不写版权"。UTF-8 原样写出，逐字节核对。
    #[test]
    fn title_and_copyright_land_on_the_conductor_track() {
        let source = {
            let mut base = export(
                MidiFormat::Parallel,
                vec![track_from_notes("Piano", 0, &[note(0, 60, 480, 100)])],
            );
            base.title = Some("夜半".to_owned());
            base.copyright = Some("(c) 2026".to_owned());
            base
        };
        let bytes = source.to_smf_bytes().expect("导出");
        let chunks = track_chunks(&bytes).expect("chunk 布局");
        let conductor = &bytes[chunks[1].payload.clone()];

        // 轨名 = 标题（`FF 03 06 E5 A4 9C E5 8D 8A`），⛔ 不再写默认名。
        assert!(
            position(
                conductor,
                &[0xFF, 0x03, 0x06, 0xE5, 0xA4, 0x9C, 0xE5, 0x8D, 0x8A]
            )
            .is_some(),
            "conductor 轨名必须是工程标题（UTF-8 原样）"
        );
        assert!(
            position(conductor, b"Yeban Conductor").is_none(),
            "给了标题就不许再出现默认名"
        );
        // 版权 = `FF 02`，delta 0（tick 0），排在轨名之后。
        let ff02 = position(
            conductor,
            &[
                0xFF, 0x02, 0x08, b'(', b'c', b')', b' ', b'2', b'0', b'2', b'6',
            ],
        )
        .expect("FF 02 版权必须在");
        let ff03 = position(conductor, &[0xFF, 0x03]).expect("FF 03 轨名必须在");
        assert!(ff03 < ff02, "轨名是 lane 首事件，版权随 tempo map 落在其后");

        // 回读：内容进 `copyrights`（轨 0、tick 0），计数照旧加一。
        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(
            parsed.copyrights,
            vec![ParsedTrackName {
                track: 0,
                tick: 0,
                text: Some("(c) 2026".to_owned()),
            }],
            "FF 02 必须与轨名同形状读出"
        );
        assert_eq!(
            parsed
                .track_names
                .iter()
                .filter(|name| name.track == 0)
                .map(|name| name.text.clone())
                .collect::<Vec<_>>(),
            vec![Some("夜半".to_owned())],
            "conductor 轨名 = 标题"
        );
        assert_eq!(
            parsed.aux_events.count(MidiAuxEventKind::Copyright),
            1,
            "计数与内容同时读出（⛔ 读了不数、数了不读）"
        );

        // 空标题 / 空版权 ⇒ 默认名 + 不写 `FF 02`（⛔ 写空串版权）。
        let mut empty = source.clone();
        empty.title = Some(String::new());
        empty.copyright = Some(String::new());
        let bytes = empty.to_smf_bytes().expect("导出");
        let chunks = track_chunks(&bytes).expect("chunk 布局");
        let conductor = &bytes[chunks[1].payload.clone()];
        assert!(
            position(conductor, b"Yeban Conductor").is_some(),
            "空标题 ⇒ 保留默认 conductor 名"
        );
        assert!(
            position(conductor, &[0xFF, 0x02]).is_none(),
            "空版权 ⇒ 不写 FF 02"
        );
        let parsed = parse_smf(&bytes).expect("回读");
        assert!(parsed.copyrights.is_empty());
        assert_eq!(parsed.aux_events.count(MidiAuxEventKind::Copyright), 0);
    }

    /// ⭐ [ARCH-EXT-002] 判据 2（回读面）：手写的 `FF 01` / `FF 02` 与 `FF 03` 一并
    /// 读成 `texts` / `copyrights` / `track_names`（同形状，带 `MTrk` 下标）；
    /// 非 UTF-8 保留在表里（`text == None`），⛔ lossy。
    #[test]
    fn parser_reads_ff01_and_ff02_content_per_track() {
        fn hand_built() -> Vec<u8> {
            let mut payload: Vec<u8> = Vec::new();
            payload.extend_from_slice(&[0x00, 0xFF, 0x03, 0x04, b'S', b'o', b'n', b'g']);
            payload.extend_from_slice(&[0x00, 0xFF, 0x01, 0x04, b'a', b'b', b'c', b'd']);
            payload.extend_from_slice(&[0x00, 0xFF, 0x02, 0x03, b'(', b'c', b')']);
            payload.extend_from_slice(&[0x00, 0xFF, 0x02, 0x02, 0xFF, 0xFE]); // 非 UTF-8 版权
            payload.extend_from_slice(&[0x00, 0x90, 0x3C, 0x64]);
            payload.extend_from_slice(&[0x60, 0x80, 0x3C, 0x40]);
            payload.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
            let mut bytes = Vec::new();
            bytes.extend_from_slice(b"MThd");
            bytes.extend_from_slice(&6u32.to_be_bytes());
            bytes.extend_from_slice(&0u16.to_be_bytes());
            bytes.extend_from_slice(&1u16.to_be_bytes());
            bytes.extend_from_slice(&960u16.to_be_bytes());
            bytes.extend_from_slice(b"MTrk");
            bytes.extend_from_slice(
                &u32::try_from(payload.len())
                    .expect("测试负载很短")
                    .to_be_bytes(),
            );
            bytes.extend_from_slice(&payload);
            bytes
        }

        let parsed = parse_smf(&hand_built()).expect("回读");
        assert_eq!(
            parsed.track_names,
            vec![ParsedTrackName {
                track: 0,
                tick: 0,
                text: Some("Song".to_owned()),
            }]
        );
        assert_eq!(
            parsed.texts,
            vec![ParsedTrackName {
                track: 0,
                tick: 0,
                text: Some("abcd".to_owned()),
            }]
        );
        assert_eq!(
            parsed.copyrights,
            vec![
                ParsedTrackName {
                    track: 0,
                    tick: 0,
                    text: Some("(c)".to_owned()),
                },
                ParsedTrackName {
                    track: 0,
                    tick: 0,
                    text: None,
                },
            ],
            "⛔ lossy：非 UTF-8 版权仍入表（text == None）"
        );
        assert_eq!(parsed.aux_events.count(MidiAuxEventKind::Text), 1);
        assert_eq!(parsed.aux_events.count(MidiAuxEventKind::Copyright), 2);
    }

    /// ⭐ `#318`：解析器把**除音符/歌词外的每一类事件**各数一遍，且**不漏不重**
    ///（24 个具名 kind；`EndOfTrack` 是结构终止符，⛔ 不数）。
    ///
    /// 字节**手工拼**（⛔ 借导出器）：导出器只写少数几类，用它构造会让"没写"与
    /// "没读"混在一起。控制臂是"同一条夹具有 3 条 `MTrk`、5 类出现两次"：计数若
    /// 塌成 0 或只数第一轨，下面每一条都会红。
    #[test]
    fn parser_counts_every_aux_event_kind_once_per_event() {
        fn vlq(mut value: u32) -> Vec<u8> {
            let mut out = vec![u8::try_from(value & 0x7F).expect("7 bit")];
            value >>= 7;
            while value > 0 {
                out.push(0x80 | u8::try_from(value & 0x7F).expect("7 bit"));
                value >>= 7;
            }
            out.reverse();
            out
        }
        fn meta(kind: u8, payload: &[u8]) -> Vec<u8> {
            let mut out = vec![0xFF, kind, u8::try_from(payload.len()).expect("短负载")];
            out.extend_from_slice(payload);
            out
        }
        fn track(events: &[(u32, Vec<u8>)]) -> Vec<u8> {
            let mut body = Vec::new();
            for (delta, event) in events {
                body.extend(vlq(*delta));
                body.extend_from_slice(event);
            }
            let mut out = b"MTrk".to_vec();
            out.extend_from_slice(&u32::try_from(body.len()).expect("短轨").to_be_bytes());
            out.extend(body);
            out
        }

        let conductor = track(&[
            (0, meta(0x00, &[0x00, 0x01])),          // TrackNumber
            (0, meta(0x03, b"Conductor")),           // TrackName
            (0, meta(0x51, &[0x03, 0xD0, 0x90])),    // Tempo 250000
            (0, meta(0x58, &[6, 3, 24, 8])),         // TimeSignature 6/8
            (0, meta(0x59, &[2, 0])),                // KeySignature 2♯ major
            (0, meta(0x06, b"Verse")),               // Marker
            (0, meta(0x01, b"text")),                // Text
            (0, meta(0x02, b"(c)")),                 // Copyright
            (0, meta(0x04, b"Piano")),               // InstrumentName
            (0, meta(0x07, b"Cue")),                 // CuePoint
            (0, meta(0x08, b"P1")),                  // ProgramName
            (0, meta(0x09, b"Dev")),                 // DeviceName
            (0, meta(0x20, &[1])),                   // MidiChannelPrefix
            (0, meta(0x21, &[0])),                   // MidiPort
            (0, meta(0x54, &[0; 5])),                // SmpteOffset
            (0, meta(0x7F, &[1, 2, 3])),             // SequencerSpecific
            (0, meta(0x60, &[0xAB])),                // Unknown meta id
            (0, vec![0xF0, 0x03, 0x01, 0x02, 0xF7]), // SysEx
            (0, vec![0xF7, 0x02, 0x03, 0x04]),       // Escape
            (0, vec![0xB0, 7, 100]),                 // ControlChange
            (0, vec![0xC0, 33]),                     // ProgramChange
            (0, vec![0xD0, 40]),                     // ChannelAftertouch
            (0, vec![0xA0, 60, 33]),                 // PolyAftertouch
            (0, vec![0xE0, 0x00, 0x40]),             // PitchBend 8192
            (480, meta(0x51, &[0x07, 0xA1, 0x20])),  // Tempo 500000
            (1440, meta(0x06, b"Chorus")),           // Marker (2nd)
            (0, meta(0x58, &[3, 2, 24, 8])),         // TimeSignature 3/4 (2nd)
            (0, meta(0x2F, &[])),                    // EndOfTrack
        ]);
        let lead = track(&[
            (0, meta(0x03, b"Lead")), // TrackName (2nd)
            (0, vec![0x90, 60, 100]),
            (480, vec![0x80, 60, 64]),
            (0, meta(0x05, b"re")), // Lyric（不进 aux）
            (0, meta(0x2F, &[])),
        ]);
        let bass = track(&[
            (0, meta(0x03, b"Bass")), // TrackName (3rd)
            (0, vec![0x91, 48, 110]),
            (960, vec![0x81, 48, 8]),
            (0, meta(0x2F, &[])),
        ]);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes()); // format 1
        bytes.extend_from_slice(&3u16.to_be_bytes()); // 3 tracks
        bytes.extend_from_slice(&960u16.to_be_bytes());
        bytes.extend_from_slice(&conductor);
        bytes.extend_from_slice(&lead);
        bytes.extend_from_slice(&bass);

        let parsed = parse_smf(&bytes).expect("自造 SMF 必须可解析");
        assert_eq!(parsed.format, MidiFormat::Parallel);
        assert_eq!(parsed.tracks, 3, "三条 MTrk 必须逐条数进来");
        assert_eq!(parsed.notes.len(), 2, "音符照常回读（不受计数影响）");
        assert_eq!(parsed.lyrics.len(), 1, "歌词照常回读（不进 aux）");
        // 夹具在首轨 tick 0 有一条 E0 弯音（LSB 0x00 / MSB 0x40 ⇒ 14-bit 原值 8192 = 中心 ⇒ 0 音分）。
        assert_eq!(
            parsed.pitch_bends,
            vec![ParsedPitchBend {
                track: 0,
                channel: 0,
                tick: 0,
                cents: 0,
            }],
            "夹具在首轨 tick 0 有一条 E0 弯音"
        );
        assert_eq!(parsed.aux_events.count(MidiAuxEventKind::Tempo), 2);
        // ⭐ ADR-0015 D1：夹具在首轨 tick 0 有一条 `B0 07 64`（CC 7 = 100）—— 计数之外
        // 内容也必须读出来（控制器号与值逐字面）。
        assert_eq!(
            parsed.control_changes,
            vec![ParsedControlChange {
                track: 0,
                channel: 0,
                tick: 0,
                controller: 7,
                value: 100,
            }],
            "夹具在首轨 tick 0 有一条 CC 7 = 100"
        );
        assert_eq!(parsed.aux_events.count(MidiAuxEventKind::TimeSignature), 2);
        assert_eq!(parsed.aux_events.count(MidiAuxEventKind::TrackName), 3);
        assert_eq!(parsed.aux_events.count(MidiAuxEventKind::Marker), 2);
        // ⭐ ADR-0013：`FF 04` / `FF 08` 的**内容**与计数同时读出（同形状 ParsedTrackName）。
        assert_eq!(
            parsed.instrument_names,
            vec![ParsedTrackName {
                track: 0,
                tick: 0,
                text: Some("Piano".to_owned()),
            }],
            "夹具在首轨 tick 0 有一条 FF 04 Piano"
        );
        assert_eq!(
            parsed.program_names,
            vec![ParsedTrackName {
                track: 0,
                tick: 0,
                text: Some("P1".to_owned()),
            }],
            "夹具在首轨 tick 0 有一条 FF 08 P1"
        );
        let expected: [(MidiAuxEventKind, usize); MidiAuxEventKind::COUNT] = [
            (MidiAuxEventKind::Tempo, 2),
            (MidiAuxEventKind::TimeSignature, 2),
            (MidiAuxEventKind::TrackName, 3),
            (MidiAuxEventKind::Marker, 2),
            (MidiAuxEventKind::KeySignature, 1),
            (MidiAuxEventKind::ControlChange, 1),
            (MidiAuxEventKind::ProgramChange, 1),
            (MidiAuxEventKind::PitchBend, 1),
            (MidiAuxEventKind::PolyAftertouch, 1),
            (MidiAuxEventKind::ChannelAftertouch, 1),
            (MidiAuxEventKind::SysEx, 1),
            (MidiAuxEventKind::Escape, 1),
            (MidiAuxEventKind::Text, 1),
            (MidiAuxEventKind::Copyright, 1),
            (MidiAuxEventKind::InstrumentName, 1),
            (MidiAuxEventKind::TrackNumber, 1),
            (MidiAuxEventKind::CuePoint, 1),
            (MidiAuxEventKind::ProgramName, 1),
            (MidiAuxEventKind::DeviceName, 1),
            (MidiAuxEventKind::MidiChannelPrefix, 1),
            (MidiAuxEventKind::MidiPort, 1),
            (MidiAuxEventKind::SmpteOffset, 1),
            (MidiAuxEventKind::SequencerSpecific, 1),
            (MidiAuxEventKind::UnknownMeta, 1),
        ];
        let mut total = 0usize;
        for (kind, want) in expected {
            assert_eq!(
                parsed.aux_events.count(kind),
                want,
                "{} 的 read 条数（控制臂：源文件里确实有 {want} 条）",
                kind.key()
            );
            total += want;
        }
        assert_eq!(parsed.aux_events.total(), total, "总数 = 逐类之和");
        assert_eq!(total, 29, "夹具的 aux 事件总数口径：29 条");
    }

    /// ⭐ `#342`：解析器把 `FF 06` marker 与 `FF 03` 轨名的**内容**也读出来 ——
    /// tick + 严格 UTF-8 文本（非法 UTF-8 = `None`，**仍在表里**，因为 tick 仍是
    /// 段落边界），以及文件最后一个事件的 `end_tick`（含 `EndOfTrack` 的尾巴）。
    ///
    /// 控制臂：3 条 marker（1 条非 UTF-8、1 条空文本）+ 2 条轨名 + 两条轨的 EOT
    /// 在**不同** tick（480 / 1200）⇒ `end_tick` 若塌成 0 或只取第一条轨，下面每条都红。
    #[test]
    fn parser_reads_marker_and_track_name_content_and_the_file_end_tick() {
        fn vlq(mut value: u32) -> Vec<u8> {
            let mut out = vec![u8::try_from(value & 0x7F).expect("7 bit")];
            value >>= 7;
            while value > 0 {
                out.push(0x80 | u8::try_from(value & 0x7F).expect("7 bit"));
                value >>= 7;
            }
            out.reverse();
            out
        }
        fn meta(kind: u8, payload: &[u8]) -> Vec<u8> {
            let mut out = vec![0xFF, kind, u8::try_from(payload.len()).expect("短负载")];
            out.extend_from_slice(payload);
            out
        }
        fn track(events: &[(u32, Vec<u8>)]) -> Vec<u8> {
            let mut body = Vec::new();
            for (delta, event) in events {
                body.extend(vlq(*delta));
                body.extend_from_slice(event);
            }
            let mut out = b"MTrk".to_vec();
            out.extend_from_slice(&u32::try_from(body.len()).expect("短轨").to_be_bytes());
            out.extend(body);
            out
        }

        let conductor = track(&[
            (0, meta(0x03, b"Conductor")),    // TrackName（轨 0）
            (0, meta(0x06, b"Intro")),        // Marker @0
            (0, meta(0x06, b"")),             // Marker @0，空文本
            (480, meta(0x06, &[0xFF, 0xFE])), // Marker @480，非法 UTF-8
            (0, meta(0x2F, &[])),             // EOT @480
        ]);
        let piano = track(&[
            (0, meta(0x03, b"Piano")), // TrackName（轨 1）
            (0, vec![0x90, 60, 100]),  // NoteOn @0
            (960, vec![0x80, 60, 0]),  // NoteOff @960
            (0, meta(0x06, b"Outro")), // Marker @960
            (240, meta(0x2F, &[])),    // EOT @1200
        ]);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes()); // format 1
        bytes.extend_from_slice(&2u16.to_be_bytes()); // 2 tracks
        bytes.extend_from_slice(&96u16.to_be_bytes());
        bytes.extend_from_slice(&conductor);
        bytes.extend_from_slice(&piano);

        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(
            parsed.markers,
            vec![
                ParsedMarker {
                    tick: 0,
                    text: Some("Intro".to_owned()),
                },
                ParsedMarker {
                    tick: 0,
                    text: Some(String::new()),
                },
                ParsedMarker {
                    tick: 480,
                    // ⛔ lossy：非法 UTF-8 不产替换文本，但 tick 不许丢。
                    text: None,
                },
                ParsedMarker {
                    tick: 960,
                    text: Some("Outro".to_owned()),
                },
            ],
            "marker 按**文件顺序**（逐 MTrk 拼接），⛔ 不排序、⛔ 去重、⛔ 丢弃非法 UTF-8"
        );
        assert_eq!(
            parsed.track_names,
            vec![
                ParsedTrackName {
                    track: 0,
                    tick: 0,
                    text: Some("Conductor".to_owned()),
                },
                ParsedTrackName {
                    track: 1,
                    tick: 0,
                    text: Some("Piano".to_owned()),
                },
            ],
            "轨名带 MTrk 下标（控制臂：两条轨名字不同）"
        );
        assert_eq!(
            parsed.end_tick, 1200,
            "文件结束 = 各轨 EOT tick 的最大值（480 vs 1200）"
        );
        assert_eq!(
            parsed.aux_events.count(MidiAuxEventKind::Marker),
            parsed.markers.len(),
            "每条 marker 恰计一次（含非 UTF-8）"
        );
        assert_eq!(parsed.aux_events.count(MidiAuxEventKind::Marker), 4);
        assert_eq!(
            parsed.aux_events.count(MidiAuxEventKind::TrackName),
            parsed.track_names.len(),
            "每条轨名恰计一次"
        );
        assert_eq!(parsed.aux_events.count(MidiAuxEventKind::TrackName), 2);
    }

    /// 造一条 format 0 单轨 SMF（480 PPQ），事件 = (delta, 原始字节)。
    fn smf_single_track(events: &[(u32, Vec<u8>)]) -> Vec<u8> {
        fn vlq(mut value: u32) -> Vec<u8> {
            let mut bytes = vec![(value & 0x7F) as u8];
            value >>= 7;
            while value > 0 {
                bytes.push(((value & 0x7F) as u8) | 0x80);
                value >>= 7;
            }
            bytes.reverse();
            bytes
        }
        let mut body = Vec::new();
        for (delta, event) in events {
            body.extend(vlq(*delta));
            body.extend_from_slice(event);
        }
        body.extend(vlq(0));
        body.extend_from_slice(&[0xFF, 0x2F, 0x00]);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&480u16.to_be_bytes());
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&u32::try_from(body.len()).expect("短轨").to_be_bytes());
        bytes.extend(body);
        bytes
    }

    fn cc(channel: u8, controller: u8, value: u8) -> Vec<u8> {
        vec![0xB0 | channel, controller, value]
    }

    /// 弯音事件字节：`raw` 是居中 14 位值（-8192..=8191）。
    fn bend_ev(channel: u8, raw: i32) -> Vec<u8> {
        let value = u16::try_from(raw + 8192).expect("弯音原值在 14 位内");
        vec![0xE0 | channel, (value & 0x7F) as u8, (value >> 7) as u8]
    }

    fn bend_cents(parsed: &ParsedMidi) -> Vec<i16> {
        parsed.pitch_bends.iter().map(|bend| bend.cents).collect()
    }

    /// 判据（⭐ C-2 导入侧）：RPN 只对**其后**的弯音生效；RPN Null 之后
    /// 再发 CC 6 ⛔ 不改范围（范围保留 12 半音）。
    #[test]
    fn rpn_range_applies_to_later_bends_only_and_null_freezes_it() {
        let bytes = smf_single_track(&[
            (0, bend_ev(0, 4096)), // RPN 之前：缺省 ±2 ⇒ 100 音分
            (0, cc(0, 101, 0)),
            (0, cc(0, 100, 0)),
            (0, cc(0, 6, 12)),
            (0, cc(0, 38, 0)),
            (480, bend_ev(0, 4096)), // 范围 12 ⇒ 600 音分
            (0, cc(0, 101, 127)),    // RPN Null
            (0, cc(0, 100, 127)),
            (0, cc(0, 6, 2)),        // Null 后数据录入不生效
            (480, bend_ev(0, 4096)), // 仍按 12 ⇒ 600 音分
        ]);
        let parsed = parse_smf(&bytes).expect("自造 SMF 必须可解析");
        assert_eq!(bend_cents(&parsed), [100, 600, 600]);
    }

    /// 判据（⭐ C-2 导入侧）：NRPN 的数据录入与其它 RPN（如 1 号主音
    /// 细调）的 CC 6 ⛔ 不碰弯音范围；之后选回 RPN 0 仍可正常设范围。
    #[test]
    fn nrpn_and_other_rpn_data_entry_do_not_touch_bend_range() {
        let bytes = smf_single_track(&[
            (0, cc(0, 99, 1)), // 选 NRPN
            (0, cc(0, 98, 2)),
            (0, cc(0, 6, 12)),
            (0, bend_ev(0, 4096)), // 仍缺省 ±2 ⇒ 100
            (0, cc(0, 101, 0)),    // 选 RPN 1（细调），不是 RPN 0
            (0, cc(0, 100, 1)),
            (0, cc(0, 6, 12)),
            (480, bend_ev(0, 4096)), // 仍 100
            (0, cc(0, 101, 0)),      // 选回 RPN 0
            (0, cc(0, 100, 0)),
            (0, cc(0, 6, 12)),
            (480, bend_ev(0, 4096)), // 600
        ]);
        let parsed = parse_smf(&bytes).expect("自造 SMF 必须可解析");
        assert_eq!(bend_cents(&parsed), [100, 100, 600]);
    }

    /// 判据（⭐ C-2 导入侧）：CC 38 的音分部分计入范围（2 半音 + 50 音分
    /// = 250）；范围按通道隔离（通道 1 的设置不影响通道 0）。
    /// 对称舍入误差 ≤ 1 音分：8191 × 250 / 8192 = 249.97 ⇒ 250。
    #[test]
    fn rpn_range_includes_cc38_cents_and_is_per_channel() {
        let bytes = smf_single_track(&[
            (0, cc(1, 101, 0)),
            (0, cc(1, 100, 0)),
            (0, cc(1, 6, 2)),
            (0, cc(1, 38, 50)),
            (0, bend_ev(1, 8191)),  // 通道 1：250
            (0, bend_ev(0, 4096)),  // 通道 0：缺省 ±2 ⇒ 100
            (0, bend_ev(0, -8192)), // 通道 0：-200（缺省范围下限恰达）
        ]);
        let parsed = parse_smf(&bytes).expect("自造 SMF 必须可解析");
        assert_eq!(bend_cents(&parsed), [250, 100, -200]);
    }

    /// 判据（⭐ C-2 导入侧）：范围边界 —— 12 半音时满幅负弯恰 −1200，
    /// 满幅正弯因 14 位不对称（+8191）经对称舍入读 1200，与理想值一致。
    #[test]
    fn rpn_range_boundary_values() {
        let bytes = smf_single_track(&[
            (0, cc(0, 101, 0)),
            (0, cc(0, 100, 0)),
            (0, cc(0, 6, 12)),
            (0, cc(0, 38, 0)),
            (0, bend_ev(0, -8192)),
            (0, bend_ev(0, 8191)),
        ]);
        let parsed = parse_smf(&bytes).expect("自造 SMF 必须可解析");
        assert_eq!(bend_cents(&parsed), [-1200, 1200]);
    }

    /// 单次量化断言：整数音分经 编码→解码 一次的误差不超过 1 音分
    /// （只证明单步不越界，不替多轮稳定性背书）。
    #[test]
    fn pitch_bend_single_round_quantization_error_is_at_most_one_cent() {
        for range_semitones in 2_u8..=24 {
            let range_cents = i32::from(range_semitones) * 100;
            // `MidiNote::pitch_bend_curve` 的音分上限是 ±1200；范围更窄时以范围为界。
            let model_max = range_cents.min(1200);
            for cents in [-model_max, -199, -1, 0, 1, 199, model_max] {
                let raw = encode_pitch_bend_cents(cents as i16, range_semitones);
                let decoded = decode_pitch_bend_cents(raw, range_cents);
                assert!(
                    (i32::from(decoded) - cents).abs() <= 1,
                    "范围 {range_semitones} 半音：{cents} 音分 ⇒ {raw} ⇒ {decoded}，误差 > 1"
                );
            }
        }
    }

    /// 多轮稳定断言：每个合法整数音分在同一范围下连续三轮 编码→解码 都回到自身，
    /// 不出现单向漂移（199→198→197 的回归）。
    #[test]
    fn pitch_bend_integer_cents_are_stable_across_three_rounds() {
        for range_semitones in 2_u8..=24 {
            let range_cents = i32::from(range_semitones) * 100;
            let model_max = range_cents.min(1200);
            for cents in -model_max..=model_max {
                let mut raw = encode_pitch_bend_cents(cents as i16, range_semitones);
                for round in 1..=3 {
                    let decoded = decode_pitch_bend_cents(raw, range_cents);
                    assert_eq!(
                        i32::from(decoded),
                        cents,
                        "范围 {range_semitones} 半音：{cents} 音分第 {round} 轮漂到 {decoded}"
                    );
                    raw = encode_pitch_bend_cents(decoded, range_semitones);
                }
            }
        }
    }

    /// ⭐ `#312` 判据 2: `None` / `Some("")` 都**不写**歌词事件（空文本没有内容），
    /// 因此无歌词的导出里一条 `FF 05` 都没有（与加这个能力之前逐字节相同）。
    #[test]
    fn absent_or_empty_syllable_writes_no_lyric_event() {
        let plain = note(0, 60, 480, 100);
        let mut empty = note(480, 62, 480, 100);
        empty.syllable = Some(String::new());
        let source = export(
            MidiFormat::SingleTrack,
            vec![track_from_notes("", 0, &[plain, empty])],
        );
        assert_eq!(source.lyric_events(), 0);
        let bytes = source.to_smf_bytes().expect("导出");
        let chunks = track_chunks(&bytes).expect("chunk 布局");
        let lane = &bytes[chunks[1].payload.clone()];
        assert!(
            position(lane, &[0xFF, 0x05]).is_none(),
            "没有非空 syllable ⇒ 一条 `FF 05` 都不许有"
        );
    }

    /// ⭐ `#312` 判据 3: 同一 tick 的多条歌词按**文本字节序**排 —— 即使调用方
    /// 把音符按相反顺序喂进来，导出字节也相同（`ARCH-DET-001`）。
    #[test]
    fn lyrics_at_the_same_tick_are_ordered_by_text() {
        let mut late = note(0, 64, 480, 100);
        late.syllable = Some("b".to_owned());
        let mut early = note(0, 60, 480, 100);
        early.syllable = Some("a".to_owned());
        let source = export(
            MidiFormat::SingleTrack,
            vec![track_from_notes("", 0, &[late, early])],
        );
        let bytes = source.to_smf_bytes().expect("导出");
        let chunks = track_chunks(&bytes).expect("chunk 布局");
        let lane = &bytes[chunks[1].payload.clone()];
        let a_at = position(lane, &[0xFF, 0x05, 0x01, b'a']).expect("`a` 的歌词");
        let b_at = position(lane, &[0xFF, 0x05, 0x01, b'b']).expect("`b` 的歌词");
        assert!(a_at < b_at, "同一 tick 的多条歌词按文本字节序");

        // 反过来喂一遍：字节必须相同（排序键只由内容决定）。
        let mut late = note(0, 64, 480, 100);
        late.syllable = Some("b".to_owned());
        let mut early = note(0, 60, 480, 100);
        early.syllable = Some("a".to_owned());
        let reversed = export(
            MidiFormat::SingleTrack,
            vec![track_from_notes("", 0, &[early, late])],
        );
        assert_eq!(
            reversed.to_smf_bytes().expect("导出"),
            bytes,
            "输入顺序不得改变字节"
        );
    }

    /// ⭐ `#312` 判据 4: 两个读数（`lyric_events` / `notes_with_phonemes`）是
    /// 编码器与 MCP 共用的**唯一**判定：空 syllable 不计、phonemes 只看非空。
    #[test]
    fn the_lyric_and_phoneme_counts_are_the_single_shared_readout() {
        let mut with_lyric = note(0, 60, 480, 100);
        with_lyric.syllable = Some("la".to_owned());
        with_lyric.phonemes = vec!["l".to_owned(), "a".to_owned()];
        let mut empty = note(480, 62, 480, 100);
        empty.syllable = Some(String::new());
        let plain = note(960, 64, 480, 100);
        let source = export(
            MidiFormat::SingleTrack,
            vec![track_from_notes("", 0, &[with_lyric, empty, plain])],
        );
        assert_eq!(source.lyric_events(), 1, "只有 `la` 一条（空串不算）");
        assert_eq!(
            source.notes_with_phonemes(),
            1,
            "只有一颗音符带非空 phonemes"
        );
    }

    /// 判据 1: 导出的字节能被解析回**同一个音符集合** (格式 1, 多通道)。
    #[test]
    fn parallel_export_round_trips_the_same_note_set() {
        let source = export(
            MidiFormat::Parallel,
            vec![
                track_from_notes(
                    "Bass",
                    1,
                    &[
                        note(0, 36, 480, 100),
                        note(480, 38, 240, 90),
                        note(960, 41, 960, 110),
                    ],
                ),
                track_from_notes(
                    "Lead",
                    2,
                    &[note(240, 72, 480, 80), note(960, 74, 120, 127)],
                ),
            ],
        );
        let bytes = source.to_smf_bytes().expect("导出");
        let parsed = parse_smf(&bytes).expect("回读");

        assert_eq!(parsed.format, MidiFormat::Parallel);
        assert_eq!(parsed.ppq, DEFAULT_PPQ);
        assert_eq!(parsed.notes.len(), 5, "五颗音符一颗不少");

        let mut expected: Vec<(u8, u8, u8, u64, u64)> = vec![
            (1, 36, 100, 0, 480),
            (1, 38, 90, 480, 240),
            (1, 41, 110, 960, 960),
            (2, 72, 80, 240, 480),
            (2, 74, 127, 960, 120),
        ];
        expected.sort_unstable();
        let mut actual: Vec<(u8, u8, u8, u64, u64)> =
            parsed.notes.iter().map(|note| note.key()).collect();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }

    /// 判据 2: 格式 0 把所有通道压进一条 `MTrk`, 且音符集合不变。
    #[test]
    fn single_track_export_merges_channels_into_one_chunk() {
        let source = export(
            MidiFormat::SingleTrack,
            vec![
                track_from_notes("A", 0, &[note(0, 60, 480, 64)]),
                track_from_notes("B", 3, &[note(0, 64, 480, 64), note(480, 67, 480, 64)]),
            ],
        );
        let bytes = source.to_smf_bytes().expect("导出");
        assert_eq!(bytes[8..10], [0x00, 0x00], "MThd 格式号必须是 0");
        assert_eq!(bytes[10..12], [0x00, 0x01], "格式 0 只能有一条轨道");

        let chunks = track_chunks(&bytes).expect("chunk 布局");
        assert_eq!(chunks.len(), 2, "MThd + 一条 MTrk");
        assert_eq!(&chunks[0].fourcc, b"MThd");
        // `payload` 是**文件内**的字节范围（不是相对 chunk 起点的范围）:
        // fourcc 0..4, 大端长度 4..8, 负载 8..14。
        assert_eq!(chunks[0].payload, 8..14, "MThd 负载在文件里的范围");
        assert_eq!(chunks[0].len(), 6);
        assert!(!chunks[0].is_empty());
        assert_eq!(&chunks[1].fourcc, b"MTrk");

        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.format, MidiFormat::SingleTrack);
        assert_eq!(parsed.notes.len(), 3);
        let mut actual: Vec<(u8, u8, u8, u64, u64)> =
            parsed.notes.iter().map(|note| note.key()).collect();
        actual.sort_unstable();
        assert_eq!(
            actual,
            vec![
                (0, 60, 64, 0, 480),
                (3, 64, 64, 0, 480),
                (3, 67, 64, 480, 480)
            ]
        );
    }

    /// 判据 3 (**VLQ 边界**, 用本 crate 独立的 VLQ 解码器核验 `midly` 的字节):
    /// tick = `0x0FFF_FFFF` 必须编码成 `FF FF FF 7F`; PPQ 与格式号按大端写在
    /// `MThd` 里。
    #[test]
    fn vlq_boundary_tick_is_encoded_as_four_bytes() {
        let boundary = u64::from(crate::vlq::VLQ_MAX);
        let source = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::SingleTrack,
            ppq: DEFAULT_PPQ,
            tempos: Vec::new(),
            // 轨道名为空 -> 不写 TrackName meta, 于是 MTrk 的第一个事件就是这颗音符。
            tracks: vec![track_from_notes("", 0, &[note(boundary, 60, 120, 64)])],
            key_signature: None,
            title: None,
            copyright: None,
        };
        let bytes = source.to_smf_bytes().expect("导出");

        // 独立核验 MThd: 大端格式号 + 轨道数 + 时间分度。
        let chunks = track_chunks(&bytes).expect("chunk 布局");
        assert_eq!(&chunks[0].fourcc, b"MThd");
        assert_eq!(
            u16::from_be_bytes([bytes[8], bytes[9]]),
            0,
            "格式号 0 (大端)"
        );
        assert_eq!(
            u16::from_be_bytes([bytes[10], bytes[11]]),
            1,
            "轨道数 1 (大端)"
        );
        assert_eq!(
            u16::from_be_bytes([bytes[12], bytes[13]]),
            DEFAULT_PPQ,
            "时间分度 = 960 PPQ (大端)"
        );

        // MTrk 负载从 delta 开始: 4 字节 VLQ + `90 3C 40` (NoteOn ch0 key60 vel64)。
        let payload = &bytes[chunks[1].payload.clone()];
        assert_eq!(
            &payload[0..4],
            &[0xFF, 0xFF, 0xFF, 0x7F],
            "0x0FFF_FFFF 的 VLQ 必须是 FF FF FF 7F"
        );
        let mut cursor = 0;
        assert_eq!(
            crate::vlq::decode(payload, &mut cursor),
            Some(0x0FFF_FFFF),
            "本 crate 的独立 VLQ 解码器必须读出同一个值"
        );
        assert_eq!(cursor, 4);
        assert_eq!(
            &payload[4..7],
            &[0x90, 0x3C, 0x40],
            "NoteOn ch0 key60 vel64"
        );
        assert_eq!(
            payload[payload.len() - 3..],
            [0xFF, 0x2F, 0x00],
            "每条轨道必须以 EndOfTrack 收尾"
        );

        // 而且真的能读回同一颗音符。
        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.notes.len(), 1);
        assert_eq!(parsed.notes[0].start_tick, boundary);
        assert_eq!(parsed.notes[0].duration_ticks(), 120);
    }

    /// 判据 4: 超出 28 位的 delta 被**拒绝**, 而不是被截断。
    #[test]
    fn delta_beyond_vlq_limit_is_rejected() {
        let too_far = u64::from(crate::vlq::VLQ_MAX) + 1;
        let source = export(
            MidiFormat::SingleTrack,
            vec![track_from_notes("", 0, &[note(too_far, 60, 120, 64)])],
        );
        assert_eq!(
            source.to_smf_bytes(),
            Err(MidiError::DeltaOverflow {
                tick: too_far,
                delta: too_far
            })
        );
    }

    /// 判据 5: tempo 事件按 tick 写出并可读回 (`mpqn` 与拍号)。
    #[test]
    fn tempo_map_round_trips() {
        let source = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: vec![
                MidiTempo::with_time_signature(120.0, 4, 2),
                MidiTempo {
                    tick: 960,
                    ..MidiTempo::from_bpm(90.0)
                },
            ],
            tracks: vec![track_from_notes("T", 0, &[note(0, 60, 960, 64)])],
            key_signature: None,
            title: None,
            copyright: None,
        };
        let bytes = source.to_smf_bytes().expect("导出");
        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.tempos.len(), 2);
        assert_eq!(
            parsed.tempos[0].microseconds_per_quarter,
            Some(500_000),
            "120 BPM"
        );
        assert_eq!(parsed.tempos[0].numerator, Some(4));
        assert_eq!(parsed.tempos[0].denominator_pow2, Some(2));
        assert_eq!(parsed.tempos[1].tick, 960);
        assert_eq!(
            parsed.tempos[1].microseconds_per_quarter,
            Some(666_667),
            "90 BPM"
        );
        // conductor 轨道存在 -> 格式 1 有两条 MTrk
        let chunks = track_chunks(&bytes).expect("chunk 布局");
        assert_eq!(chunks.len(), 3, "MThd + conductor + 一条音符轨");
    }

    /// 判据 5d: 调号事件写进 conductor 轨并在回读时忠实保留。
    #[test]
    fn key_signature_round_trips_to_smf_conductor_track() {
        let ks = yeban_model::project::KeySignature {
            sharps_flats: -3,
            is_minor: true,
        };
        let source = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: vec![MidiTempo::with_time_signature(120.0, 4, 2)],
            tracks: vec![track_from_notes("T", 0, &[note(0, 60, 960, 64)])],
            key_signature: Some(ks),
            title: None,
            copyright: None,
        };
        let bytes = source.to_smf_bytes().expect("导出");
        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.aux_events.count(MidiAuxEventKind::KeySignature), 1);
        assert_eq!(parsed.key_signatures.len(), 1);
        assert_eq!(parsed.key_signatures[0].tick, 0);
        assert_eq!(parsed.key_signatures[0].sharps_flats, -3);
        assert!(parsed.key_signatures[0].is_minor);

        // 字节级核验：conductor 轨包含 `FF 59 02 FD 01` (0xFD == -3i8 as u8)
        assert!(
            bytes
                .windows(5)
                .any(|window| window == [0xFF, 0x59, 0x02, 0xFD, 0x01]),
            "SMF 导出的字节必须包含 0xFF 0x59 0x02 sf mi 元事件"
        );
    }

    /// 判据 5b (R5): 同一 tick 上"只有拍号"的记录与"tempo + 拍号"的记录
    /// 往返后**逐条不变**, 且不凭空多出 tempo 事件。
    ///
    /// 台账 `docs/ledger/integration-rulings-notes.md` 的 R5 (MIDI tempo map
    /// 往返不保真) 修复后加牙: 修好之前, `parse_smf` 会给"只有拍号"的记录合成一条
    /// `500000 µs` 的 tempo, 而 `to_smf_bytes` 再把它写进文件 ⇒ 事件集合多一条。
    #[test]
    fn a_signature_only_record_survives_the_round_trip_without_a_synthesised_tempo() {
        // tick 0: 只有拍号 3/8; tick 0 之后 960: 120 BPM + 4/4。
        let source = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: vec![
                MidiTempo {
                    tick: 0,
                    microseconds_per_quarter: None,
                    numerator: Some(3),
                    denominator_pow2: Some(3),
                },
                MidiTempo {
                    tick: 960,
                    ..MidiTempo::with_time_signature(120.0, 4, 2)
                },
            ],
            tracks: vec![track_from_notes("T", 0, &[note(0, 60, 960, 64)])],
            key_signature: None,
            title: None,
            copyright: None,
        };
        let bytes = source.to_smf_bytes().expect("导出");
        let parsed = parse_smf(&bytes).expect("回读");

        assert_eq!(
            parsed.tempos, source.tempos,
            "只有拍号的记录必须原样回来, 且不得多出合成的 tempo"
        );
        assert_eq!(parsed.tempos.len(), 2, "两条记录 ⇒ 两个事件组");
        assert_eq!(
            parsed.tempos[0].microseconds_per_quarter, None,
            "源文件里 tick 0 没有 tempo 事件 ⇒ 回读也不许有"
        );
        assert_eq!(parsed.tempos[1].microseconds_per_quarter, Some(500_000));
    }

    /// 判据 5c (R5): 同一 tick 上**两条** tempo + **两条**拍号, 源顺序交错 ⇒
    /// 往返后配对不换人, 事件集合逐条不变。
    #[test]
    fn two_tempos_and_two_signatures_on_one_tick_keep_their_pairing() {
        // 输出顺序由内容决定: 带 tempo 的组按 (tempo, 拍号) 升序相邻写出。
        // 这里两条记录各自带自己的拍号, 因此回读必须配回**同一条**记录。
        let source = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: vec![
                MidiTempo {
                    tick: 0,
                    microseconds_per_quarter: Some(833_333),
                    numerator: Some(3),
                    denominator_pow2: Some(2),
                },
                MidiTempo {
                    tick: 0,
                    microseconds_per_quarter: Some(500_000),
                    numerator: Some(4),
                    denominator_pow2: Some(2),
                },
            ],
            tracks: vec![track_from_notes("T", 0, &[note(0, 60, 960, 64)])],
            key_signature: None,
            title: None,
            copyright: None,
        };
        let parsed = parse_smf(&source.to_smf_bytes().expect("导出")).expect("回读");
        // 记录**多重集**相等（`tick, tempo, 拍号` 三者成组比较 ⇒ 配对也在此断言里）。
        let key = |tempo: &MidiTempo| {
            (
                tempo.tick,
                tempo.microseconds_per_quarter,
                tempo.numerator,
                tempo.denominator_pow2,
            )
        };
        let mut want: Vec<_> = source.tempos.iter().map(key).collect();
        want.sort_unstable();
        let mut got: Vec<_> = parsed.tempos.iter().map(key).collect();
        got.sort_unstable();
        assert_eq!(
            got, want,
            "同一 tick 的两条记录必须配回各自的原值 (不许换人)"
        );
    }

    /// 判据 6: 同一导出两次调用产出**逐字节相同**的文件。
    #[test]
    fn export_is_byte_deterministic() {
        let source = export(
            MidiFormat::Parallel,
            vec![
                track_from_notes("X", 0, &[note(0, 60, 240, 64), note(240, 62, 240, 64)]),
                track_from_notes("Y", 5, &[note(120, 48, 480, 100)]),
            ],
        );
        let first = source.to_smf_bytes().expect("导出");
        let second = source.to_smf_bytes().expect("导出");
        assert_eq!(first, second);
    }

    /// 判据 7: 非法输入 (音高/力度/通道/时值/PPQ) 被明确拒绝。
    #[test]
    fn invalid_notes_are_rejected() {
        let mut bad_pitch = note(0, 60, 120, 64);
        bad_pitch.pitch = 200;
        assert_eq!(
            export(
                MidiFormat::SingleTrack,
                vec![track_from_notes("", 0, &[bad_pitch])]
            )
            .to_smf_bytes(),
            Err(MidiError::PitchOutOfRange(200))
        );

        let mut bad_velocity = note(0, 60, 120, 64);
        bad_velocity.velocity = 128;
        assert_eq!(
            export(
                MidiFormat::SingleTrack,
                vec![track_from_notes("", 0, &[bad_velocity])]
            )
            .to_smf_bytes(),
            Err(MidiError::VelocityOutOfRange(128))
        );

        let bad_channel = track_from_notes("", 16, &[note(0, 60, 120, 64)]);
        assert_eq!(
            export(MidiFormat::SingleTrack, vec![bad_channel]).to_smf_bytes(),
            Err(MidiError::ChannelOutOfRange(16))
        );

        let zero = note(0, 60, 0, 64);
        // `zero` 会被移入 `&[zero]` 这个临时数组, 因此先把 id 取出来（`EntityId` 是 `Copy`）。
        let zero_id = zero.id;
        match export(
            MidiFormat::SingleTrack,
            vec![track_from_notes("", 0, &[zero])],
        )
        .to_smf_bytes()
        {
            Err(MidiError::ZeroDuration { note }) => assert_eq!(note, zero_id),
            other => panic!("期望 ZeroDuration, 得到 {other:?}"),
        }

        let no_ppq = MidiExport {
            ppq: 0,
            ..export(MidiFormat::SingleTrack, vec![track_from_notes("", 0, &[])])
        };
        assert_eq!(no_ppq.to_smf_bytes(), Err(MidiError::InvalidPpq(0)));

        let no_tracks = MidiExport {
            tracks: Vec::new(),
            ..export(MidiFormat::SingleTrack, vec![track_from_notes("", 0, &[])])
        };
        assert_eq!(no_tracks.to_smf_bytes(), Err(MidiError::NoTracks));
    }

    /// 判据（T-FIX-2003924）：力度 0 **必须响亮拒绝**，⛔ 不写出会静默丢音符的坏文件。
    ///
    /// 修之前的实测：单颗力度 0 的音符导出成 44 字节、回读 `UnmatchedNoteOff`（整个文件
    /// 读不出来）；若同通道同音高另有一颗音符在响，这条 `NoteOn vel=0` 会被当作
    /// `NoteOff` 把它**提前关掉**（截短一颗无关音符）。
    ///
    /// 负向控制臂在同一条判据里：力度 **1** 与 **127** 必须照原样写出并可回读 ——
    /// 只断言"0 被拒"时，把 `validate_note` 改成"拒绝一切力度"也能通过。
    #[test]
    fn zero_velocity_is_refused_loudly_while_boundary_velocities_round_trip() {
        let silent = note(0, 60, 480, 0);
        let silent_id = silent.id;
        match export(
            MidiFormat::SingleTrack,
            vec![track_from_notes("", 0, &[silent])],
        )
        .to_smf_bytes()
        {
            Err(MidiError::ZeroVelocity { note }) => assert_eq!(note, silent_id),
            other => panic!("期望 ZeroVelocity, 得到 {other:?}"),
        }

        let low = note(0, 60, 480, 1);
        let high = note(480, 60, 480, 127);
        let bytes = export(
            MidiFormat::SingleTrack,
            vec![track_from_notes("", 0, &[low, high])],
        )
        .to_smf_bytes()
        .expect("力度 1 / 127 是 SMF 的两端, 必须可导出");
        let parsed = parse_smf(&bytes).expect("导出的字节必须能被读取面读回");
        let mut velocities: Vec<u8> = parsed.notes.iter().map(|note| note.velocity).collect();
        velocities.sort_unstable();
        assert_eq!(velocities, vec![1, 127], "1 与 127 必须逐值保留");
    }

    /// 判据 8: 回读是严格的 —— 未闭合音符与孤立 `NoteOff` 都报错。
    #[test]
    fn parser_rejects_unbalanced_notes() {
        // 手工拼一个只有 NoteOn 的文件 (格式 0, 96 PPQ)。
        let mut payload = vec![0x00, 0x90, 0x3C, 0x40];
        payload.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&96u16.to_be_bytes());
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&payload);
        match parse_smf(&bytes) {
            Err(MidiError::UnclosedNote { start_tick, key }) => {
                assert_eq!(start_tick, 0);
                assert_eq!(key, 60);
            }
            other => panic!("期望 UnclosedNote, 得到 {other:?}"),
        }

        // 只有 NoteOff。
        let mut payload = vec![0x00, 0x80, 0x3C, 0x40];
        payload.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&96u16.to_be_bytes());
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&payload);
        assert!(matches!(
            parse_smf(&bytes),
            Err(MidiError::UnmatchedNoteOff { .. })
        ));
    }

    /// 判据 9: `NoteOn` 力度 0 按约定等价于 `NoteOff`。
    #[test]
    fn note_on_with_zero_velocity_closes_the_note() {
        let mut payload = vec![0x00, 0x90, 0x3C, 0x40]; // NoteOn
        payload.extend_from_slice(&[0x60, 0x90, 0x3C, 0x00]); // +96 tick, NoteOn vel 0
        payload.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&96u16.to_be_bytes());
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&payload);

        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.ppq, 96);
        assert_eq!(parsed.notes.len(), 1);
        assert_eq!(parsed.notes[0].start_tick, 0);
        assert_eq!(parsed.notes[0].end_tick, 96);
    }

    /// 判据 10: `micro_timing_ticks` 并入起始 tick, 且不会下溢到负数。
    #[test]
    fn micro_timing_shifts_the_start_tick_without_underflow() {
        let mut shifted = note(100, 60, 120, 64);
        shifted.micro_timing_ticks = Some(-30);
        assert_eq!(effective_start(&shifted), 70);
        let mut forward = note(100, 60, 120, 64);
        forward.micro_timing_ticks = Some(30);
        assert_eq!(effective_start(&forward), 130);
        let mut underflow = note(10, 60, 120, 64);
        underflow.micro_timing_ticks = Some(-100);
        assert_eq!(effective_start(&underflow), 0, "必须饱和到 0, 不能下溢");

        let bytes = export(
            MidiFormat::SingleTrack,
            vec![track_from_notes("", 0, &[shifted])],
        )
        .to_smf_bytes()
        .expect("导出");
        assert_eq!(parse_smf(&bytes).expect("回读").notes[0].start_tick, 70);
    }

    /// 判据 11: 同一 tick 上先关后开 —— 相邻同音高音符不会被并成一个长音。
    #[test]
    fn note_off_precedes_note_on_at_the_same_tick() {
        let bytes = export(
            MidiFormat::SingleTrack,
            vec![track_from_notes(
                "",
                0,
                &[note(0, 60, 480, 64), note(480, 60, 480, 64)],
            )],
        )
        .to_smf_bytes()
        .expect("导出");
        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.notes.len(), 2, "必须是两颗音符, 不是一颗长音");
        assert_eq!(parsed.notes[0].end_tick, 480);
        assert_eq!(parsed.notes[1].start_tick, 480);
    }

    /// 判据 12: `from_bpm` 的取整与钳制。
    #[test]
    fn bpm_conversion_is_correct_and_clamped() {
        assert_eq!(
            MidiTempo::from_bpm(120.0).microseconds_per_quarter,
            Some(500_000)
        );
        assert_eq!(
            MidiTempo::from_bpm(90.0).microseconds_per_quarter,
            Some(666_667)
        );
        assert_eq!(
            MidiTempo::from_bpm(60.0).microseconds_per_quarter,
            Some(1_000_000)
        );
        assert_eq!(
            MidiTempo::from_bpm(0.0).microseconds_per_quarter,
            Some(500_000),
            "非法 BPM 回退到 120"
        );
        assert!(MidiTempo::from_bpm(1.0e12).microseconds_per_quarter <= Some(0x00FF_FFFF));
    }

    /// 判据 (类别⑦ delta 累加溢出): 起点 + 时值在 `u64` 上界附近**饱和**时，
    /// `to_smf_bytes` 必须给出明确的 `Err`，⛔ 不许 wrap、也不许 panic。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `track_events` 里的
    /// `start.saturating_add(note.duration_ticks)` 换成裸 `+`（注入 M4）后，
    /// 本 crate 的 **118** 条判据**全绿**（0 failed、退出码 0）⇒ 那个饱和加法
    /// 当时没有任何判据钉住。
    #[test]
    fn a_note_end_that_saturates_is_rejected_not_wrapped() {
        // 起点已经大于 VLQ 上限 ⇒ 第一颗事件本身就是 `DeltaOverflow`。
        // 关键在**时值那一步不许溢出**：`start + 100` 在 debug 构建会 panic。
        let start = u64::MAX - 10;
        let source = export(
            MidiFormat::SingleTrack,
            vec![track_from_notes("", 0, &[note(start, 60, 100, 64)])],
        );
        assert_eq!(
            source.to_smf_bytes(),
            Err(MidiError::DeltaOverflow {
                tick: start,
                delta: start
            })
        );
    }

    /// 判据 (类别④ 参数极值 / 类别⑦ 累加溢出): 正的 `micro_timing_ticks` 把起点推到
    /// `u64` 上界之外时，起点**饱和**成 `u64::MAX`，随后是明确的 `DeltaOverflow`。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `effective_start` 的正偏移分支换成裸 `+`
    /// （注入 M6）后，**118** 条判据全绿 ⇒ 只有负偏移的下溢有判据
    /// （`micro_timing_shifts_the_start_tick_without_underflow`），上溢那一半没有。
    #[test]
    fn a_positive_micro_offset_that_saturates_is_rejected_not_wrapped() {
        let start = u64::MAX - 5;
        let mut shifted = note(start, 60, 120, 64);
        shifted.micro_timing_ticks = Some(10);
        assert_eq!(
            effective_start(&shifted),
            u64::MAX,
            "起点必须饱和到 u64 的上界，不许绕回小 tick"
        );
        assert_eq!(
            export(
                MidiFormat::SingleTrack,
                vec![track_from_notes("", 0, &[shifted])]
            )
            .to_smf_bytes(),
            Err(MidiError::DeltaOverflow {
                tick: u64::MAX,
                delta: u64::MAX
            })
        );
    }

    /// 判据 (类别⑤ 幂等性 / `[ARCH-DET-001]`): **同一组** tempo map 记录，只把
    /// `tempos` 这个 `Vec` 的输入顺序换一下 ⇒ 导出字节**逐字节相同**。
    ///
    /// 补的是哪个缺口（本票注入实测）：删掉 `to_smf_bytes` 里那句
    /// `groups.sort_unstable()`（注入 M10 —— 换成一个恒等的比较器以保持可编译）后，
    /// **118** 条判据全绿 ⇒ "导出字节只由内容决定"当时只被
    /// `export_is_byte_deterministic`（同一份 `Vec` 导两次）覆盖，而那一条**看不见**
    /// 输入顺序。本条同时钉住配对：同一 tick 上"只有 tempo"与"只有拍号"的两条记录
    /// 不得被回读成**一条**合并记录（旧顺序下它们会相邻 ⇒ 拍号会挂到 tempo 上）。
    #[test]
    fn one_tempo_map_content_in_two_input_orders_is_byte_identical() {
        let tempo_only = MidiTempo {
            tick: 0,
            microseconds_per_quarter: Some(600_000),
            numerator: None,
            denominator_pow2: None,
        };
        let signature_only = MidiTempo {
            tick: 0,
            microseconds_per_quarter: None,
            numerator: Some(3),
            denominator_pow2: Some(2),
        };
        let build = |first: MidiTempo, second: MidiTempo| MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: vec![first, second],
            tracks: vec![track_from_notes("T", 0, &[note(0, 60, 960, 64)])],
            key_signature: None,
            title: None,
            copyright: None,
        };
        let forward = build(tempo_only, signature_only);
        let reverse = build(signature_only, tempo_only);
        let first = forward.to_smf_bytes().expect("编码");
        let second = reverse.to_smf_bytes().expect("编码");
        assert_eq!(
            first, second,
            "同一组 tempo 记录的两种输入顺序必须写出同一份字节"
        );
        for bytes in [&first, &second] {
            let parsed = parse_smf(bytes).expect("回读");
            assert_eq!(parsed.tempos.len(), 2, "两条记录必须各自回来, 不许被合并");
            assert!(
                parsed
                    .tempos
                    .iter()
                    .any(|tempo| tempo.microseconds_per_quarter == Some(600_000)
                        && tempo.numerator.is_none()),
                "只有 tempo 的记录必须原样回来: {:?}",
                parsed.tempos
            );
            assert!(
                parsed
                    .tempos
                    .iter()
                    .any(|tempo| tempo.microseconds_per_quarter.is_none()
                        && tempo.numerator == Some(3)),
                "只有拍号的记录必须原样回来: {:?}",
                parsed.tempos
            );
        }
    }

    /// 判据 (类别⑥ 通道一致性 / 格式号): `MidiFormat` 的**格式号**与反解互为逆。
    ///
    /// 这两个公开方法是 `MThd` 那个 `u16` 格式号的唯一权威映射。补的是哪个缺口
    /// （本票注入实测）：把 `number()` 的 0/1 两臂互换、把 `from_number()` 的
    /// 0/1 两臂互换，**4 次注入全部全绿** —— 本 crate 内部对这两个函数**零调用点**
    /// （`to_smf_bytes` 直接 `match` 枚举、`parse_smf` 直接构造枚举）
    /// ⇒ 这对公开函数此前既无判据也无覆盖。
    #[test]
    fn midi_format_numbers_round_trip_through_from_number() {
        assert_eq!(MidiFormat::SingleTrack.number(), 0, "SMF 格式 0");
        assert_eq!(MidiFormat::Parallel.number(), 1, "SMF 格式 1");
        for format in [MidiFormat::SingleTrack, MidiFormat::Parallel] {
            assert_eq!(
                MidiFormat::from_number(format.number()),
                Some(format),
                "{format:?} 的格式号必须能原样反解回来"
            );
        }
        assert_eq!(
            MidiFormat::from_number(2),
            None,
            "格式 2 (Sequential) 不在本枚举里 ⇒ 明确的 None"
        );
        assert_eq!(MidiFormat::from_number(u16::MAX), None);
    }

    /// 判据 (类别⑥ 通道一致性 / 字节全序): 同一 tick 上音符的**关闭**必须先于
    /// **开启**写出 —— 跨通道时也一样。
    ///
    /// `RawEvent::tie_break` 给 `NoteOff` 的 rank 是 `0`、`NoteOn` 是 `4`，
    /// 这条全序就是"先关后开"的实现。补的是哪个缺口（本票注入实测）：把
    /// `NoteOff` 的 rank 从 `0` 改成 `1`（注入 M21）后全部判据**保持绿** ——
    /// 既有的 `note_off_precedes_note_on_at_the_same_tick` 用的是**同通道同音高**
    /// 的两颗音符，那种情形下 rank 相同也仍按 `key < (key << 8)` 排对。
    ///
    /// ⚠️ 只有 `NoteOff` 的通道号**大于** `NoteOn` 的通道号时，rank 才是唯一的分辨者：
    /// 同 rank 时通道号先比较 ⇒ 关闭在**低**通道上时两种 rank 排出同一个顺序。
    /// 本判据因此把关闭放在通道 **1**、开启放在通道 **0**。
    #[test]
    fn a_note_off_precedes_a_note_on_of_another_channel_at_the_same_tick() {
        let source = export(
            MidiFormat::SingleTrack,
            vec![
                track_from_notes("High", 1, &[note(0, 60, 480, 100)]),
                track_from_notes("Low", 0, &[note(480, 62, 480, 100)]),
            ],
        );
        let bytes = source.to_smf_bytes().expect("导出");
        let chunks = track_chunks(&bytes).expect("chunk 布局");
        let payload = &bytes[chunks[1].payload.clone()];

        let find = |needle: &[u8]| {
            payload
                .windows(needle.len())
                .position(|window| window == needle)
                .unwrap_or_else(|| panic!("负载里找不到 {needle:02X?}: {payload:02X?}"))
        };
        // 只按**状态字节 + 数据字节**定位（不带 delta：tick 480 上先出的那个事件的
        // delta 是 480 而不是 0 ⇒ 把 delta 写进 needle 会把判据钉在 delta 编码细节上）。
        let close = find(&[0x81, 0x3C, 0x00]); // NoteOff ch1 key 60
        let open = find(&[0x90, 0x3E, 0x64]); // NoteOn  ch0 key 62 vel 100
        assert!(
            close < open,
            "同一 tick 480 上必须先写 NoteOff (ch1) 再写 NoteOn (ch0); \
             实际 NoteOff 在 {close}, NoteOn 在 {open}: {payload:02X?}"
        );
    }

    /// 判据 (⭐ ADR-0015 D3 的排序位): 同一 tick 上 `ControlChange` 必须排在
    /// `NoteOff` / `Lyric` **之后**、`NoteOn` **之前** —— 先关掉上一颗、写完该 tick 的
    /// 歌词，再让新音符一发声就带上新音量（CC 若排在 NoteOn 之后，那颗音符的开头一帧
    /// 仍按旧控制器值发声）。
    ///
    /// 补的是哪个缺口：把 `tie_break` 里 CC 的 rank 从 `3` 顶成 `4`（与 `NoteOn` 同 rank）
    /// 后，同 tick 的比较会退到通道/键值分支 ⇒ 只有这条按内容定位字节的判据能看见。
    #[test]
    fn a_control_change_lands_between_the_lyric_and_the_note_on_at_one_tick() {
        let mut starting = note(480, 62, 480, 100);
        starting.syllable = Some("di".to_owned());
        let source = export(
            MidiFormat::SingleTrack,
            vec![
                track_from_notes("A", 0, &[note(0, 60, 480, 100)]),
                MidiExportTrack {
                    name: "B".to_owned(),
                    channel: 0,
                    notes: vec![starting],
                    control_changes: vec![ExportControlChange {
                        tick: 480,
                        channel: 0,
                        controller: 7,
                        value: 100,
                    }],

                    bend_range_semitones: 2,
                },
            ],
        );
        let bytes = source.to_smf_bytes().expect("导出");
        let chunks = track_chunks(&bytes).expect("chunk 布局");
        let payload = &bytes[chunks[1].payload.clone()];
        let find = |needle: &[u8]| {
            payload
                .windows(needle.len())
                .position(|window| window == needle)
                .unwrap_or_else(|| panic!("负载里找不到 {needle:02X?}: {payload:02X?}"))
        };
        // tick 480 上四件事同 tick：A 轨的音符收尾、B 轨的歌词、CC 7、B 轨的 NoteOn。
        let close = find(&[0x80, 0x3C, 0x00]); // NoteOff ch0 key 60
        let lyric = find(&[0xFF, 0x05, 0x02, b'd', b'i']); // Lyric "di"
        let change = find(&[0xB0, 7, 100]); // CC 7 = 100
        let open = find(&[0x90, 0x3E, 100]); // NoteOn ch0 key 62 vel 100
        assert!(
            close < lyric && lyric < change && change < open,
            "同一 tick 上必须 NoteOff < Lyric < ControlChange < NoteOn; \
             实际 {close} / {lyric} / {change} / {open}: {payload:02X?}"
        );
    }

    /// 判据 (类别⑦ 块长度): 文件尾一个**负载长度 0** 的 chunk（它的头恰好占满
    /// 最后 8 字节）也必须被列出。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `track_chunks` 的循环条件从
    /// `cursor + 8 <= bytes.len()` 收紧成 `<`（注入 M32）后全部判据**保持绿**
    /// —— 已提交夹具里最后一条 `MTrk` 的负载都非空，"头落在文件尾"这一步没被走到。
    /// 本判据同时是 `TrackChunk::len()` / `is_empty()` 的**零值面**。
    #[test]
    fn a_zero_length_chunk_at_the_end_of_the_file_is_listed() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x03, 0xC0]);
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&0u32.to_be_bytes());
        assert_eq!(bytes.len(), 22, "MThd 头 8 + 负载 6 + 空 MTrk 头 8");

        let chunks = track_chunks(&bytes).expect("两个 chunk 都必须被列出");
        assert_eq!(chunks.len(), 2, "尾部负载为 0 的 chunk 不许被静默丢掉");
        assert_eq!(&chunks[1].fourcc, b"MTrk");
        assert_eq!(chunks[1].len(), 0);
        assert!(chunks[1].is_empty());
        assert_eq!(chunks[1].payload, 22..22, "空负载的范围是空的");
    }

    /// 判据 (类别③ 静默丢弃 vs 明确 Err / 错误文案): `MidiError` 的 **16** 个变体
    /// 各有一个**字面** `Display` 读数。
    ///
    /// 补的是哪个缺口（本票注入实测）：把每一个变体的文案各改坏一次（注入
    /// A01..A14），**14 次全部全绿** ⇒ 本 crate 的 `tests/` 里对 `MidiError` 的
    /// `to_string()` / `Display` 引用次数此前是 **0**。
    ///
    /// ⚠️ 期望值一律是**字面字符串**（⛔ 不与 `DEFAULT_PPQ` / `VLQ_MAX` 之类的常量自比：
    /// 那样在常量被改时恒真）。
    #[test]
    fn midi_error_display_text_is_pinned_for_every_variant() {
        let zero = entity_id("00000000000000000000000000").expect("ULID");
        let cases: Vec<(MidiError, &str)> = vec![
            (MidiError::InvalidPpq(0), "PPQ 非法: 0"),
            (MidiError::ChannelOutOfRange(16), "通道号越界: 16"),
            (MidiError::PitchOutOfRange(128), "音高越界: 128"),
            (MidiError::VelocityOutOfRange(200), "力度越界: 200"),
            (
                MidiError::ZeroDuration { note: zero },
                "音符 00000000000000000000000000 的时值为 0",
            ),
            (
                MidiError::ZeroVelocity { note: zero },
                "音符 00000000000000000000000000 的力度为 0: SMF 无法表达 0 力度 \
                 (NoteOn 力度 0 等价于 NoteOff), 导出会写出回读不出来的文件",
            ),
            (
                MidiError::DeltaOverflow { tick: 7, delta: 9 },
                "tick 7 处的 delta 9 超过 VLQ 的 28 位上限",
            ),
            (MidiError::NoTracks, "没有可导出的轨道"),
            (MidiError::Encode("boom".to_owned()), "SMF 编码失败: boom"),
            (MidiError::Decode("bad".to_owned()), "SMF 解析失败: bad"),
            (MidiError::UnsupportedTimecode, "不支持 SMPTE 时间码分度"),
            (MidiError::UnsupportedFormat(2), "不支持的 SMF 格式号: 2"),
            (
                MidiError::UnclosedNote {
                    start_tick: 480,
                    key: 60,
                },
                "tick 480 的音符 (key 60) 没有 NoteOff",
            ),
            (
                MidiError::UnmatchedNoteOff { tick: 960, key: 61 },
                "tick 960 的 NoteOff (key 61) 没有对应 NoteOn",
            ),
            (
                MidiError::HalfTimeSignature {
                    tick: 0,
                    numerator: Some(4),
                    denominator_pow2: None,
                },
                "tick 0 的拍号只给了一半: numerator = Some(4), denominator_pow2 = None",
            ),
            (
                MidiError::ControlByteOutOfRange {
                    controller: 128,
                    value: 200,
                },
                "控制器字节越界: controller 128, value 200",
            ),
            (
                MidiError::TrailingResidue { bytes: 5 },
                "SMF 文件尾部残留 5 字节, 不足 8 字节的 chunk 头",
            ),
        ];
        assert_eq!(cases.len(), 17, "MidiError 的变体数");
        assert_every_midi_error_arm_is_covered(&cases);
        for (error, expected) in cases {
            assert_eq!(error.to_string(), expected, "{error:?} 的 Display 文案");
        }

        // ⚠️ **登记（未被注入验证）**：`MidiError` 的 `Error::source()` 恒为 `None`。
        // 那是 std 默认实现的默认行为，而 `impl std::error::Error for MidiError {}`
        // 里没有可做字面替换的臂 ⇒ 本票**没有**能打它的注入。这一句是
        // **依赖/默认行为钉子**，⛔ 不计入"已注入验证"。
        assert!(
            std::error::Error::source(&MidiError::NoTracks).is_none(),
            "MidiError 没有内层错误 ⇒ source() 必须是 std 的默认 None"
        );
    }

    /// 判据 (类别① 越界输入 / 块布局): `track_chunks` **如实**返回任何 fourcc
    /// （⛔ 不按 `MThd`/`MTrk` 白名单过滤），越界时错误文案**点名**那个 fourcc。
    ///
    /// 补的是哪个缺口（本票注入实测）：① 只保留 `MThd`/`MTrk`、丢掉其它 fourcc
    /// （注入 C01）与 ② 文案里少一个逗号（注入 C03）**都全绿** —— 已提交的判据只在
    /// `fourcc` 上断言过 `MThd` 与 `MTrk` 两个值，越界文案只被 `contains("声明 999 字节")`
    /// 这种**片段**断言碰过。
    #[test]
    fn track_chunks_keeps_unknown_fourcc_bytes_verbatim() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x03, 0xC0]);
        bytes.extend_from_slice(b"XxXx");
        bytes.extend_from_slice(&2u32.to_be_bytes());
        bytes.extend_from_slice(&[0xAB, 0xCD]);
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&0u32.to_be_bytes());
        assert_eq!(bytes.len(), 32, "14 + (8 + 2) + 8");

        let chunks = track_chunks(&bytes).expect("三个 chunk 都必须被列出");
        assert_eq!(chunks.len(), 3, "未知 fourcc 的 chunk 不许被过滤掉");
        assert_eq!(&chunks[1].fourcc, b"XxXx");
        assert_eq!(chunks[1].len(), 2);
        assert_eq!(&bytes[chunks[1].payload.clone()], &[0xAB, 0xCD]);

        // 越界：`XxXx` 声明 2 字节，文件在它之后只剩 1 字节。
        let mut lying = bytes.clone();
        lying.truncate(23);
        match track_chunks(&lying) {
            Err(MidiError::Decode(message)) => assert_eq!(
                message, "chunk XxXx 声明 2 字节, 但文件只剩 1 字节",
                "错误文案必须点名 fourcc 与两个长度（字面读数）"
            ),
            other => panic!("期望 Decode, 得到 {other:?}"),
        }
    }

    /// 判据 (类别: 公开 **`Debug` 形状** —— `Display` 之后的第二族诊断面):
    /// 四个公开结果类型的派生 `Debug` 输出**逐字面**钉住。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `TrackChunk` / `MidiTempo` / `ParsedNote` /
    /// `MusicXmlNote` 的 `#[derive(Debug)]` 各顶成一个写死的手写 `impl Debug`
    /// （注入 DBG01..DBG04）后全部判据**保持绿** —— `{x:?}` 被大量 `assert_eq!` 的
    /// **失败消息**用到，但**没有任何判据断言过它的形状**。
    ///
    /// ⚠️ 派生 `Debug` 的形状由**类型定义**决定 ⇒ 单点字面替换打不到它；要打就必须像
    /// 本批那样**插入一个手写 `impl Debug` 顶掉 derive**。
    #[test]
    fn public_result_debug_shapes_are_pinned() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&0u32.to_be_bytes());
        let chunks = track_chunks(&bytes).expect("chunk 布局");
        assert_eq!(
            format!("{:?}", chunks[0]),
            "TrackChunk { fourcc: [77, 84, 104, 100], payload: 8..8 }"
        );
        assert_eq!(
            format!(
                "{:?}",
                MidiTempo {
                    tick: 0,
                    microseconds_per_quarter: Some(500000),
                    numerator: Some(4),
                    denominator_pow2: Some(2),
                }
            ),
            "MidiTempo { tick: 0, microseconds_per_quarter: Some(500000), \
             numerator: Some(4), denominator_pow2: Some(2) }"
        );
        assert_eq!(
            format!(
                "{:?}",
                ParsedNote {
                    track: 0,
                    channel: 0,
                    key: 60,
                    velocity: 100,
                    start_tick: 0,
                    end_tick: 480,
                }
            ),
            "ParsedNote { track: 0, channel: 0, key: 60, velocity: 100, start_tick: 0, end_tick: 480 }"
        );
        assert_eq!(
            format!(
                "{:?}",
                crate::musicxml::MusicXmlNote {
                    key: 60,
                    velocity: 80,
                    start_tick: 0,
                    duration_ticks: 480,
                    voice: 1,
                    staff: 1,
                }
            ),
            "MusicXmlNote { key: 60, velocity: 80, start_tick: 0, \
             duration_ticks: 480, voice: 1, staff: 1 }"
        );
    }

    /// 判据 (类别: **核对次序** —— 本批新开的一族契约): `validate_note` 的四条检查有
    /// **固定优先级**，通道在最前。
    ///
    /// 补的是哪个缺口（本票注入实测）：把通道检查与音高检查**对调**（注入 ORD01）后
    /// 全部判据**保持绿** —— 既有判据每次只弄坏**一个**字段 ⇒ "两个都坏时报哪一条"
    /// 此前没有判据（与 `the_length_check_runs_before_the_crc_check` 同一族）。
    #[test]
    fn the_note_validation_order_is_pinned() {
        let source = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::SingleTrack,
            ppq: DEFAULT_PPQ,
            tempos: Vec::new(),
            tracks: vec![MidiExportTrack {
                name: String::new(),
                channel: 16,
                notes: vec![note(0, 200, 480, 100)],
                control_changes: Vec::new(),

                bend_range_semitones: 2,
            }],
            key_signature: None,
            title: None,
            copyright: None,
        };
        assert_eq!(
            source.to_smf_bytes(),
            Err(MidiError::ChannelOutOfRange(16)),
            "通道与音高同时越界 ⇒ 必须先报通道"
        );
    }

    /// 判据 (类别: 核对次序): `to_smf_bytes` 先查**时间分度**、再查**轨道表**。
    ///
    /// 补的是哪个缺口（本票注入实测）：把两条对调（注入 ORD02）后全部判据**保持绿**
    /// —— 既有判据分别构造 `ppq = 0` 与空轨道，从不同时给两个坏条件。
    #[test]
    fn a_zero_ppq_is_reported_before_an_empty_track_list() {
        let source = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::SingleTrack,
            ppq: 0,
            tempos: Vec::new(),
            tracks: Vec::new(),
            key_signature: None,
            title: None,
            copyright: None,
        };
        assert_eq!(
            source.to_smf_bytes(),
            Err(MidiError::InvalidPpq(0)),
            "分度 0 与空轨道同时成立 ⇒ 必须先报 InvalidPpq"
        );
    }

    /// **编译期穷举探针**：给 `MidiError` 的每个变体一个唯一编号 ⇒ **新增一个变体**
    /// 就让这个 `match` 变成非穷举、**编译失败**。
    ///
    /// ⚠️ 为什么需要它：黄金表里的 `assert_eq!(cases.len(), 15, …)` 只自校验**表**的
    /// 长度，⛔ 读不到枚举本身 —— "加了变体、也加了产线 `Display` 臂、却忘了往表里加
    /// 一行"这种情形它抓不到（表长仍是 15）。下面的
    /// `assert_every_midi_error_arm_is_covered` 把表与穷举探针绑在一起。
    /// ⛔ **不许给这个 `match` 加 `_ =>` 通配臂**（R51）：加了以后新增变体也能编译过，
    /// 探针立刻**静默失效**，而**所有判据仍然全绿**。
    fn midi_error_arm(error: &MidiError) -> u8 {
        match error {
            MidiError::InvalidPpq(_) => 0,
            MidiError::ChannelOutOfRange(_) => 1,
            MidiError::PitchOutOfRange(_) => 2,
            MidiError::VelocityOutOfRange(_) => 3,
            MidiError::ZeroDuration { .. } => 4,
            MidiError::ZeroVelocity { .. } => 16,
            MidiError::DeltaOverflow { .. } => 5,
            MidiError::NoTracks => 6,
            MidiError::Encode(_) => 7,
            MidiError::Decode(_) => 8,
            MidiError::UnsupportedTimecode => 9,
            MidiError::UnsupportedFormat(_) => 10,
            MidiError::UnclosedNote { .. } => 11,
            MidiError::UnmatchedNoteOff { .. } => 12,
            MidiError::HalfTimeSignature { .. } => 13,
            MidiError::ControlByteOutOfRange { .. } => 14,
            MidiError::TrailingResidue { .. } => 15,
        }
    }

    /// 黄金表必须**逐臂恰好一次**（缺一臂 ⇒ 编号集合不完整 ⇒ 红）。
    fn assert_every_midi_error_arm_is_covered(cases: &[(MidiError, &str)]) {
        let mut arms: Vec<u8> = cases
            .iter()
            .map(|(error, _)| midi_error_arm(error))
            .collect();
        arms.sort_unstable();
        assert_eq!(
            arms,
            (0..17).collect::<Vec<u8>>(),
            "黄金表必须逐臂恰好一次（缺一臂或不重复都红）"
        );
    }

    /// 判据 (类别: 公开 **`Debug` 形状**，续): 其余 **8** 个公开类型的派生 `Debug`
    /// 输出逐字面钉住（`MidiExportTrack` / `MidiExport` / `MidiFormat` / `MidiError` /
    /// `ParsedMidi` / `MusicXmlPart` / `MusicXmlScore` / `MxlLimits`）。
    ///
    /// 补的是哪个缺口（本票注入实测）：把这 8 个类型的 `#[derive(Debug)]` 各顶成一个
    /// 写死的手写 `impl Debug`（注入 DBG05..DBG12）后全部判据**保持绿**。
    /// ⚠️ 派生 `Debug` 的形状由类型定义决定 ⇒ 只能靠**插入手写 `impl` 顶掉 derive**
    /// 才造得出牙（与第七批同一机制）。
    /// ⛔ `CentralEntry` 不在此列：它是**私有**结构体，它的 `Debug` 不是公开面。
    #[test]
    fn more_public_debug_shapes_are_pinned() {
        assert_eq!(format!("{:?}", MidiFormat::SingleTrack), "SingleTrack");
        assert_eq!(format!("{:?}", MidiFormat::Parallel), "Parallel");
        assert_eq!(format!("{:?}", MidiError::NoTracks), "NoTracks");
        assert_eq!(format!("{:?}", MidiError::InvalidPpq(0)), "InvalidPpq(0)");
        assert_eq!(
            format!(
                "{:?}",
                MidiExportTrack {
                    name: "A".to_owned(),
                    channel: 0,
                    notes: Vec::new(),
                    control_changes: Vec::new(),

                    bend_range_semitones: 2,
                }
            ),
            "MidiExportTrack { name: \"A\", channel: 0, notes: [], control_changes: [], \
                bend_range_semitones: 2 }"
        );
        assert_eq!(
            format!(
                "{:?}",
                MidiExport {
                    markers: Vec::new(),
                    drum_channel_overrides: 0,
                    format: MidiFormat::SingleTrack,
                    ppq: 960,
                    tempos: Vec::new(),
                    tracks: Vec::new(),
                    key_signature: None,
                    title: None,
                    copyright: None,
                }
            ),
            "MidiExport { format: SingleTrack, ppq: 960, tempos: [], tracks: [], key_signature: None, title: None, copyright: None, markers: [], drum_channel_overrides: 0 }"
        );
        assert_eq!(
            format!(
                "{:?}",
                ParsedMidi {
                    format: MidiFormat::Parallel,
                    ppq: 480,
                    tracks: 0,
                    aux_events: MidiAuxEventCounts::default(),
                    tempos: Vec::new(),
                    track_names: Vec::new(),
                    copyrights: Vec::new(),
                    texts: Vec::new(),
                    instrument_names: Vec::new(),
                    program_names: Vec::new(),
                    markers: Vec::new(),
                    end_tick: 0,
                    notes: Vec::new(),
                    lyrics: Vec::new(),
                    non_utf8_lyrics: 0,
                    empty_lyrics: 0,
                    key_signatures: Vec::new(),
                    pitch_bends: Vec::new(),
                    control_changes: Vec::new(),
                }
            ),
            "ParsedMidi { format: Parallel, ppq: 480, tracks: 0, aux_events: \
             MidiAuxEventCounts { counts: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, \
             0, 0, 0, 0, 0, 0, 0] }, tempos: [], track_names: [], copyrights: [], texts: [], \
             instrument_names: [], \
             program_names: [], markers: [], end_tick: 0, \
             notes: [], lyrics: [], non_utf8_lyrics: 0, empty_lyrics: 0, key_signatures: [], \
             pitch_bends: [], control_changes: [] }"
        );
        assert_eq!(
            format!(
                "{:?}",
                crate::musicxml::MusicXmlPart {
                    id: "P".to_owned(),
                    name: "N".to_owned(),
                    notes: Vec::new(),
                }
            ),
            "MusicXmlPart { id: \"P\", name: \"N\", notes: [] }"
        );
        assert_eq!(
            format!(
                "{:?}",
                crate::musicxml::MusicXmlScore {
                    divisions: 1,
                    ppq: 960,
                    tempos: Vec::new(),
                    parts: Vec::new(),
                    ignored_elements: std::collections::BTreeMap::new(),
                    unsupported_elements: std::collections::BTreeMap::new(),
                }
            ),
            "MusicXmlScore { divisions: 1, ppq: 960, tempos: [], parts: [], \
             ignored_elements: {}, unsupported_elements: {} }"
        );
        assert_eq!(
            format!(
                "{:?}",
                crate::mxl::MxlLimits {
                    max_entry_bytes: 1,
                    max_entries: 2,
                    max_name_bytes: 3,
                }
            ),
            "MxlLimits { max_entry_bytes: 1, max_entries: 2, max_name_bytes: 3 }"
        );
    }

    /// 判据 (类别: **`PartialEq` 语义 / 浮点自反性**): `MidiExportTrack` 与 `MidiExport`
    /// 因 `MidiNote::probability: Option<f32>` **只有 `PartialEq`**（没有 `Eq`）
    /// ⇒ 含 `NaN` 概率的音符让**整个导出输入不等于一份字段完全相同的拷贝**。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `MidiExportTrack` / `MidiExport` 的
    /// `#[derive(PartialEq)]` 各顶成一个只看 `name` / `ppq` 的手写 `impl PartialEq`
    /// （注入 PEQ01/PEQ02）后全部判据**保持绿**。
    ///
    /// ⚠️ 这是**登记在案的语言级现状**（`f32::NAN != f32::NAN`），⛔ 不是缺陷；
    /// 钉住它是为了让"某天有人给这两个类型手写 `PartialEq`／加上 `Eq`"**可观测**。
    /// ⛔ 本判据**不用** `x == x` 写法（会触发 `clippy::eq_op`），而是构造两份字段
    /// 完全相同、但概率是 `NaN` 的值。
    #[test]
    fn an_export_track_with_a_nan_probability_is_not_equal_to_itself() {
        let note_id = entity_id("00000000000000000000000000").expect("ULID");
        let with_nan = || MidiExportTrack {
            name: "A".to_owned(),
            channel: 0,
            notes: vec![MidiNote {
                probability: Some(f32::NAN),
                ..MidiNote::new(note_id, 0, 60, 480)
            }],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        };
        assert!(
            with_nan() != with_nan(),
            "两份字段完全相同、概率是 NaN 的轨道**不相等** ⇒ NaN 的自反性不成立"
        );

        let export = || MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::SingleTrack,
            ppq: DEFAULT_PPQ,
            tempos: Vec::new(),
            tracks: vec![with_nan()],
            key_signature: None,
            title: None,
            copyright: None,
        };
        assert!(
            export() != export(),
            "外层 `MidiExport` 的相等语义同样被 NaN 污染（它逐字段委托给轨道）"
        );

        // 对照臂：把 NaN 换成有限值 ⇒ 自反性回来（证明上面红的是 NaN、不是别的东西）。
        let finite = || MidiExportTrack {
            name: "A".to_owned(),
            channel: 0,
            notes: vec![MidiNote {
                probability: Some(0.5),
                ..MidiNote::new(note_id, 0, 60, 480)
            }],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        };
        assert!(finite() == finite(), "有限概率 ⇒ 两份相同的轨道必须相等");
    }

    /// 判据 (类别: `PartialEq` 的**浮点面**): `-0.0` 与 `+0.0` **相等**、次正规数与自身
    /// **相等** —— `PartialEq` 用的是 IEEE 的 `==`（⛔ 不是按位比较）。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `MidiExportTrack` 的 `PartialEq` 改成比较概率的
    /// **位模式**（`f32::to_bits`，注入 `b10:FLT03`）后全部判据里只有本批之前的 NaN 判据变红；
    /// 而**按位比较**与 **NaN 判据**是两件不同的事：一个"字段全等才算相等"的实现会让
    /// `-0.0` 与 `+0.0` 不等，而 NaN 那一侧的反自反性仍然成立。
    #[test]
    fn float_sign_and_subnormals_do_not_break_track_equality() {
        let note_id = entity_id("00000000000000000000000000").expect("ULID");
        let track = |probability: f32| MidiExportTrack {
            name: "A".to_owned(),
            channel: 0,
            notes: vec![MidiNote {
                probability: Some(probability),
                ..MidiNote::new(note_id, 0, 60, 480)
            }],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        };

        // IEEE：`-0.0 == 0.0` ⇒ 两个**符号位不同**的轨道必须相等。
        assert!(
            track(-0.0) == track(0.0),
            "-0.0 与 +0.0 必须相等（⛔ 不是按位比较）"
        );

        // 次正规数（最小正正规数的一半）与自身相等。
        let subnormal = f32::MIN_POSITIVE / 2.0;
        assert!(
            subnormal > 0.0 && subnormal < f32::MIN_POSITIVE,
            "前提：这个值确实是次正规数"
        );
        assert!(
            track(subnormal) == track(subnormal),
            "次正规数与自身必须相等"
        );

        // 反向臂：真正不同的值必须不等。
        assert!(track(0.1) != track(0.2), "不同概率必须不等");
        // 反向臂：`None` 与 `Some(0.0)` 必须不等。
        let none = MidiExportTrack {
            name: "A".to_owned(),
            channel: 0,
            notes: vec![MidiNote::new(note_id, 0, 60, 480)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        };
        assert!(none != track(0.0), "None 与 Some(0.0) 必须不等");
    }

    /// 判据 (类别: `Clone` 的**深拷贝**语义): `MidiExportTrack::clone` 必须把
    /// `Vec<MidiNote>` 里的载荷（以及 `MidiNote` 自己的 `String` / `Vec` 载荷）
    /// **真的复制**一份 —— 改克隆不影响原件。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `Clone` 顶成一个丢掉 `notes` 的手写实现
    /// （注入 `b10:CLN01`）后全部判据**保持绿** ⇒ 本 crate 此前没有任何判据查过
    /// `clone()` 的**深拷贝**语义（判据都用 `clone()`，但从没验证它复制了载荷）。
    #[test]
    fn clone_of_an_export_track_copies_every_payload() {
        let note_id = entity_id("00000000000000000000000000").expect("ULID");
        let mut note = MidiNote::new(note_id, 0, 60, 480);
        note.probability = Some(0.5);
        note.syllable = Some("la".to_owned());
        note.phonemes = vec!["l".to_owned(), "a".to_owned()];
        note.pitch_bend_curve = vec![(0, 0), (240, 100)];
        let original = MidiExportTrack {
            name: "A".to_owned(),
            channel: 3,
            notes: vec![note],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        };

        let mut clone = original.clone();
        assert!(clone == original, "克隆必须与原件相等");
        assert_eq!(clone.notes.len(), 1, "音符必须被复制");
        assert_eq!(clone.notes[0].syllable.as_deref(), Some("la"));
        assert_eq!(clone.notes[0].phonemes.len(), 2);
        assert_eq!(clone.notes[0].pitch_bend_curve.len(), 2);

        // 改克隆 ⇒ 原件必须不受影响（深拷贝的第一条直接证据）。
        clone.notes[0].syllable = Some("changed".to_owned());
        clone.notes[0].phonemes.clear();
        clone.notes[0].pitch_bend_curve.clear();
        clone.notes[0].probability = None;
        clone.name.push('!');
        assert_eq!(original.notes.len(), 1, "原件仍有 1 颗音符");
        assert_eq!(original.notes[0].syllable.as_deref(), Some("la"));
        assert_eq!(original.notes[0].phonemes.len(), 2);
        assert_eq!(original.notes[0].pitch_bend_curve.len(), 2);
        assert_eq!(original.notes[0].probability, Some(0.5));
        assert_eq!(original.name, "A");
    }

    /// 判据 (类别: `PartialEq` 的**顺序敏感**面): `MidiExport` 的相等用的是 `Vec` 的
    /// 逐元素比较 ⇒ **同一批轨道/速度记录换个顺序就不相等**（⛔ 不是多重集语义）。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `MidiExport` 的 `PartialEq` 顶成一个
    /// "按 `name` 排序后再比较"的手写实现（注入 `b11:FLT04`）后全部判据**保持绿**
    /// ⇒ 这个顺序敏感面此前没有判据。
    #[test]
    fn export_equality_is_sensitive_to_track_order() {
        let lane = |name: &str, channel: u8| MidiExportTrack {
            name: name.to_owned(),
            channel,
            notes: Vec::new(),
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        };
        let forward = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: Vec::new(),
            tracks: vec![lane("A", 0), lane("B", 1)],
            key_signature: None,
            title: None,
            copyright: None,
        };
        let reversed = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: Vec::new(),
            tracks: vec![lane("B", 1), lane("A", 0)],
            key_signature: None,
            title: None,
            copyright: None,
        };
        assert!(forward == forward.clone(), "对照臂：同一顺序必须相等");
        assert!(
            forward != reversed,
            "换个顺序必须不相等（`Vec` 是顺序敏感的）"
        );

        // `tempos` 同样顺序敏感。
        let with_tempos = |first: u64, second: u64| MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: vec![
                MidiTempo {
                    tick: first,
                    microseconds_per_quarter: Some(500_000),
                    numerator: None,
                    denominator_pow2: None,
                },
                MidiTempo {
                    tick: second,
                    microseconds_per_quarter: Some(600_000),
                    numerator: None,
                    denominator_pow2: None,
                },
            ],
            tracks: Vec::new(),
            key_signature: None,
            title: None,
            copyright: None,
        };
        assert!(
            with_tempos(0, 100) != with_tempos(100, 0),
            "`tempos` 也是顺序敏感的"
        );
    }

    /// 判据 (R75: **常量的字面钉子**): 本 crate 的公开常量一律用**字面值**钉住。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `musicxml::DEFAULT_VELOCITY` 从 `80` 改成 `81`
    /// （注入 `b11:CONST01`）后全部判据**保持绿** ⇒ 该常量此前只有"**与自己比**"的断言
    /// （`musicxml_contract.rs` 里的 `.all(|n| n.velocity == DEFAULT_VELOCITY)`）——
    /// 那是**常量自比**：常量改了、期望值跟着改、恒真。
    #[test]
    fn public_constants_are_pinned_by_literals() {
        assert_eq!(
            DEFAULT_PPQ, 960,
            "工程与 SMF 的时间分度基准 [MODEL-AST-001]"
        );
        assert_eq!(crate::musicxml::DEFAULT_VELOCITY, 80, "MusicXML 默认力度");
        assert_eq!(crate::musicxml::MAX_DEPTH, 256, "元素嵌套深度上限");
        assert_eq!(crate::vlq::VLQ_MAX, 0x0FFF_FFFF, "VLQ 的 28 位上界");
        assert_eq!(crate::vlq::VLQ_MAX_BYTES, 4, "VLQ 的最大字节数");
        assert_eq!(crate::export::MIDI_CHANNEL_COUNT, 16, "SMF 的通道数");
    }

    /// 判据 (R69 的**单字段差异**形状): `MidiExport` 的相等必须区分 `format` 与 `ppq`
    /// 这两个**单字段**差异。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `MidiExport` 的 `PartialEq` 顶成一个
    /// **忽略 `format`** 的手写实现（注入 `b12:PFEQ`）后全部判据**保持绿** ——
    /// 批十一打了 `tracks`/`tempos` 的**顺序**敏感，但 `format`/`ppq` 的单字段差异
    /// 此前没有判据。
    #[test]
    fn export_equality_distinguishes_format_and_ppq() {
        let base = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: Vec::new(),
            tracks: Vec::new(),
            key_signature: None,
            title: None,
            copyright: None,
        };
        // 单字段差异 ①：只改 `format`。
        assert!(
            base != MidiExport {
                format: MidiFormat::SingleTrack,
                ..base.clone()
            },
            "只改 `format` 就必须不相等"
        );
        // 单字段差异 ②：只改 `ppq`。
        assert!(
            base != MidiExport {
                ppq: 480,
                ..base.clone()
            },
            "只改 `ppq` 就必须不相等"
        );
        // 单字段差异 ③：只改 `key_signature`。
        assert!(
            base != MidiExport {
                key_signature: Some(yeban_model::project::KeySignature {
                    sharps_flats: 1,
                    is_minor: false
                }),
                ..base.clone()
            },
            "只改 `key_signature` 就必须不相等"
        );
        // 对照臂：原样拷贝必须相等。
        assert!(base == base.clone(), "对照臂：同值必须相等");
    }

    /// 判据 (R183 ＋ **R222①：臂必须拆成独立判据**): **缺臂**的坏表必须被拒。
    /// ⚠️ 原来两条臂写在**同一个判据**里 ⇒ libtest 在**第一条失败臂**处停止 ⇒ 日志只覆盖 1/2。
    #[test]
    fn the_arm_coverage_checker_rejects_a_short_table() {
        eprintln!(
            "[R187-PROBE b27:midi::tests::the_arm_coverage_checker_rejects_a_short_table] ran"
        );
        // ⚠️ 这些错误枚举**不含 `Copy`**（有 `String` 载荷）⇒ 用工厂闭包。
        let real = || MidiError::NoTracks;
        let too_short = [(real(), "没有可导出的轨道")];
        assert!(
            std::panic::catch_unwind(|| assert_every_midi_error_arm_is_covered(&too_short))
                .is_err(),
            "缺臂的坏表必须被拒（本 crate 有 15 个变体）"
        );
    }

    /// 判据 (R183 ＋ **R222①**): **重复臂**的坏表必须被拒（独立判据 ⇒ 与上一条互不遮蔽）。
    #[test]
    fn the_arm_coverage_checker_rejects_a_duplicated_table() {
        eprintln!(
            "[R187-PROBE b27:midi::tests::the_arm_coverage_checker_rejects_a_duplicated_table] ran"
        );
        let real = || MidiError::NoTracks;
        let duplicated = [(real(), "没有可导出的轨道"), (real(), "没有可导出的轨道")];
        assert!(
            std::panic::catch_unwind(|| assert_every_midi_error_arm_is_covered(&duplicated))
                .is_err(),
            "重复臂的坏表必须被拒"
        );
    }

    /// ISS-MX3399TW-94C318：乐器名可判时写 C0 + FF 08；不可判时旧字节不变。
    #[test]
    fn program_change_follows_instrument_name() {
        let export = |name: &str| MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: 960,
            tempos: Vec::new(),
            tracks: vec![MidiExportTrack {
                name: name.to_owned(),
                channel: 0,
                notes: vec![MidiNote {
                    start_tick: 0,
                    duration_ticks: 96,
                    pitch: 60,
                    velocity: 100,
                    channel: None,
                    ..MidiNote::default()
                }],
                control_changes: Vec::new(),
                bend_range_semitones: 2,
            }],
            key_signature: None,
            title: None,
            copyright: None,
        };
        let named = export("Grand Piano").to_smf_bytes().expect("导出");
        assert!(named.windows(2).any(|w| w == [0xC0, 0x00]), "必须写 C0 00");
        assert!(
            named.windows(14).any(|w| w == b"\xFF\x08\x0BGrand Piano"),
            "必须写 ProgramName meta"
        );
        let plain = export("Track 1").to_smf_bytes().expect("导出");
        assert!(
            !plain.windows(2).any(|w| w == [0xC0, 0x00]),
            "不可判时不得写 C0"
        );
        assert!(
            !plain.windows(2).any(|w| w == [0xFF, 0x08]),
            "不可判时不得写 FF 08"
        );
    }
}
