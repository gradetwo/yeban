//! 标准 MIDI 文件 (SMF) 0/1 导出与回读 [ARCH-FMT-001 §5.5]。

use std::collections::BTreeMap;
use std::str::FromStr;

use midly::{Format, MetaMessage, MidiMessage, Timing, TrackEventKind};
use yeban_model::{EntityId, MidiNote};

/// 默认 PPQ（夜半的整数时钟基准 [MODEL-AST-001]）：源头是 `yeban_model::PPQ`
/// （u64），SMF division 是 u16，在此显式转换，不另写字面量。
pub const DEFAULT_PPQ: u16 = yeban_model::PPQ as u16;

/// ⭐ ADR-0015 D3：导出侧的一条控制器事件 —— **已经**是 7 位线的 `(controller, value)`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportControlChange {
    /// 绝对 tick。
    pub tick: u64,
    /// MIDI 通道（0..=15）。
    pub channel: u8,
    /// 控制器号（0..=127）。
    pub controller: u8,
    /// 控制器值（0..=127）。
    pub value: u8,
}

/// 单次 SMF 解析允许展开的音符上限（与导入上限同一事实源）。
pub const MIDI_PARSE_NOTE_LIMIT: usize = 250_000;

/// 一个待导出的轨道。
#[derive(Clone, Debug, PartialEq)]
pub struct MidiExportTrack {
    /// 轨道名（写进 `TrackName` meta; 空字符串则不写该 meta）。
    pub name: String,
    /// 导入保留的 Program Change 音色号（`Some` 时按它写出，不按轨名猜）。
    pub program: Option<u8>,
    /// MIDI 通道 0..=15。
    pub channel: u8,
    /// 音符（来自 `yeban_model::MidiNote`, 单一事实源）。
    pub notes: Vec<MidiNote>,
    /// ⭐ ADR-0015 D3/D4：控制器事件（CC 7 音量 / CC 10 声相由泳道换算而来；
    pub control_changes: Vec<ExportControlChange>,
    /// ⭐ 第五份报告 C-2：本轨弯音范围（半音，2..=24）。
    pub bend_range_semitones: u8,
}

/// tempo map 里的一条记录。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiTempo {
    /// 绝对 tick。
    pub tick: u64,
    /// 每四分音符的微秒数 (`mpqn`)。`None` = 这条记录**不写** `Tempo` 事件
    pub microseconds_per_quarter: Option<u32>,
    /// 拍号分子 (拍/小节)。`None` 表示不写拍号事件。
    pub numerator: Option<u8>,
    /// 拍号分母的以 2 为底的幂 (4 = 四分音符)。
    pub denominator_pow2: Option<u8>,
}

impl MidiTempo {
    /// 由 BPM 换算 `mpqn`（四舍五入到微秒）。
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
    pub tempos: Vec<MidiTempo>,
    /// 轨道。
    pub tracks: Vec<MidiExportTrack>,
    /// 调号 [MODEL-AST-002]（写入 conductor 轨的首个元事件之一）。
    pub key_signature: Option<yeban_model::project::KeySignature>,
    /// 工程标题（⭐ [ARCH-EXT-002]：`MidiFormat::Parallel` 下作为 conductor 轨的
    pub title: Option<String>,
    /// 版权声明（⭐ [ARCH-EXT-002]：非 `None` 且非空时写成 conductor 轨 tick 0 的
    pub copyright: Option<String>,
    /// 段落标记（⭐ T-FIX-2012513：`FF 06` marker 事件，写在 conductor 轨——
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
    HalfTimeSignature {
        /// 出问题的 tick。
        tick: u64,
        /// 分子；`None` = 没给。
        numerator: Option<u8>,
        /// 分母的以 2 为底的幂；`None` = 没给。
        denominator_pow2: Option<u8>,
    },
    /// ⭐ ADR-0015 D3：控制器号或控制器值超过 **7 位**字段上限（0..=127）。
    ControlByteOutOfRange {
        /// 越界的控制器号（⛔ 两个字段一起报，读数只有一条）。
        controller: u8,
        /// 越界的控制器值。
        value: u8,
    },
    /// 文件尾部剩余不足 8 字节，凑不出一个完整的 chunk 头。
    TrailingResidue {
        /// 未被任何 chunk 覆盖的尾部字节数。
        bytes: usize,
    },
    /// 解析到的音符数超过单次上限（流式计数早停，不展开剩余事件）。
    NoteLimitExceeded {
        /// 允许的音符上限。
        limit: usize,
        /// 触发中止时观察到的音符数。
        observed: usize,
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
            Self::NoteLimitExceeded { limit, observed } => write!(
                f,
                "导入音符数超过单次上限 {limit}（流式解析在达到 {observed} 个音符时提前中止）"
            ),
        }
    }
}

impl std::error::Error for MidiError {}

/// `to_smf_bytes` 内部的一个**事件组**: 一条 [`MidiTempo`] 折成的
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

/// 内部规范化事件载荷（紧凑 8 字节；文本存入旁路表以压缩排序元素尺寸至 24 字节）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawEventKind {
    NoteOn {
        channel: u8,
        key: u8,
        velocity: u8,
    },
    NoteOff {
        channel: u8,
        key: u8,
    },
    /// ⭐ `#312`：SMF 歌词元事件（`FF 05`），索引旁路文本表。
    Lyric(u32),
    /// ⭐ ADR-0014 D3：通道弯音（`E0`）。
    PitchBend {
        channel: u8,
        cents: i16,
        range_semitones: u8,
    },
    /// ⭐ 第五份报告 C-2：弯音范围设定（RPN 弯音灵敏度）。
    BendRange {
        channel: u8,
        semitones: u8,
    },
    /// ⭐ ADR-0015 D3/D4：控制器改变（`B0`）。
    ControlChange {
        channel: u8,
        controller: u8,
        value: u8,
    },
    Tempo {
        microseconds_per_quarter: u32,
    },
    TimeSignature {
        numerator: u8,
        denominator_pow2: u8,
    },
    KeySignature {
        sharps_flats: i8,
        is_minor: bool,
    },
    /// ⭐ [ARCH-EXT-002]：SMF 版权元事件（`FF 02`），索引旁路文本表。
    Copyright(u32),
    /// ⭐ T-FIX-2012513：SMF 段落标记元事件（`FF 06`），索引旁路文本表。
    Marker(u32),
}

/// 带预计算全序键的内部规范化事件（24 字节 `Copy`）：将 `(rank, group, sub, value)` 压入单个 `u64`，
/// 使排序热路径绝大多数比较退化为两次整数比较并显著提升缓存密度。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RawEvent {
    tick: u64,
    order: u64,
    kind: RawEventKind,
}

impl RawEvent {
    #[inline]
    const fn pack_order(rank: u8, group: u32, sub: u8, value: u32) -> u64 {
        ((rank as u64) << 61)
            | (((group as u64) & 0x1FFF_FFFF) << 32)
            | (((sub as u64) & 0xF) << 28)
            | ((value as u64) & 0x0FFF_FFFF)
    }

    #[inline]
    const fn note_on(tick: u64, channel: u8, key: u8, velocity: u8) -> Self {
        Self {
            tick,
            order: Self::pack_order(
                4,
                channel as u32,
                0,
                ((key as u32) << 8) | (velocity as u32),
            ),
            kind: RawEventKind::NoteOn {
                channel,
                key,
                velocity,
            },
        }
    }

    #[inline]
    const fn note_off(tick: u64, channel: u8, key: u8) -> Self {
        Self {
            tick,
            order: Self::pack_order(0, channel as u32, 0, key as u32),
            kind: RawEventKind::NoteOff { channel, key },
        }
    }

    #[inline]
    const fn lyric(tick: u64, text_idx: u32) -> Self {
        Self {
            tick,
            order: Self::pack_order(1, 0, 0, 0),
            kind: RawEventKind::Lyric(text_idx),
        }
    }

    #[inline]
    const fn pitch_bend(tick: u64, channel: u8, cents: i16, range_semitones: u8) -> Self {
        let value = (cents as i32 - i16::MIN as i32) as u32;
        Self {
            tick,
            order: Self::pack_order(2, channel as u32, 1, value),
            kind: RawEventKind::PitchBend {
                channel,
                cents,
                range_semitones,
            },
        }
    }

    /// Note-end pitch-bend reset sorts after active curve points at the same tick
    /// (`sub = 2 > 1`), preventing positive bends at `rel_tick == duration_ticks`
    /// from sorting after the reset to 0 (`ISS-MXW129WN-B21288`).
    #[inline]
    const fn pitch_bend_reset(tick: u64, channel: u8, range_semitones: u8) -> Self {
        let value = (-(i16::MIN as i32)) as u32;
        Self {
            tick,
            order: Self::pack_order(2, channel as u32, 2, value),
            kind: RawEventKind::PitchBend {
                channel,
                cents: 0,
                range_semitones,
            },
        }
    }

    #[inline]
    const fn bend_range(tick: u64, channel: u8, semitones: u8) -> Self {
        Self {
            tick,
            order: Self::pack_order(2, channel as u32, 0, semitones as u32),
            kind: RawEventKind::BendRange { channel, semitones },
        }
    }

    #[inline]
    fn control_change(tick: u64, channel: u8, controller: u8, value: u8) -> Self {
        Self {
            tick,
            order: Self::pack_order(
                3,
                u32::from(channel),
                0,
                cc_protocol_order_key(controller, value),
            ),
            kind: RawEventKind::ControlChange {
                channel,
                controller,
                value,
            },
        }
    }

    #[inline]
    const fn tempo(tick: u64, group: u32, microseconds_per_quarter: u32) -> Self {
        Self {
            tick,
            order: Self::pack_order(5, group, 0, microseconds_per_quarter),
            kind: RawEventKind::Tempo {
                microseconds_per_quarter,
            },
        }
    }

    #[inline]
    const fn time_signature(tick: u64, group: u32, numerator: u8, denominator_pow2: u8) -> Self {
        Self {
            tick,
            order: Self::pack_order(
                5,
                group,
                1,
                ((numerator as u32) << 8) | (denominator_pow2 as u32),
            ),
            kind: RawEventKind::TimeSignature {
                numerator,
                denominator_pow2,
            },
        }
    }

    #[inline]
    const fn key_signature(tick: u64, sharps_flats: i8, is_minor: bool) -> Self {
        let value = (((sharps_flats as u8) as u32) << 8) | (is_minor as u32);
        Self {
            tick,
            order: Self::pack_order(5, 0, 2, value),
            kind: RawEventKind::KeySignature {
                sharps_flats,
                is_minor,
            },
        }
    }

    #[inline]
    const fn copyright(tick: u64, text_idx: u32) -> Self {
        Self {
            tick,
            order: Self::pack_order(5, 0, 3, 0),
            kind: RawEventKind::Copyright(text_idx),
        }
    }

    #[inline]
    const fn marker(tick: u64, text_idx: u32) -> Self {
        Self {
            tick,
            order: Self::pack_order(5, 0, 4, 0),
            kind: RawEventKind::Marker(text_idx),
        }
    }

    #[inline]
    fn text<'a>(&self, texts: &[&'a str]) -> &'a str {
        match self.kind {
            RawEventKind::Lyric(idx) | RawEventKind::Copyright(idx) | RawEventKind::Marker(idx) => {
                texts[idx as usize]
            }
            _ => "",
        }
    }
}

/// ⭐ `#312`：**什么算一条歌词事件**的唯一定义 —— 导出编码器与
#[must_use]
pub fn lyric_text(note: &MidiNote) -> Option<&str> {
    match note.syllable.as_deref() {
        Some(text) if !text.is_empty() => Some(text),
        _ => None,
    }
}

/// 对称四舍五入（half away from zero）的整数除法：`numer / denom`。
#[inline]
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
#[inline]
fn encode_pitch_bend_cents(cents: i16, range_semitones: u8) -> i16 {
    let range_cents = i32::from(range_semitones) * 100;
    if range_cents <= 0 {
        return 0;
    }
    round_div(i32::from(cents) * 8192, range_cents).clamp(-8192, 8191) as i16
}

/// 居中 14-bit 弯音原值 ⇒ 音分；与 [`encode_pitch_bend_cents`] 对称舍入。
#[inline]
fn decode_pitch_bend_cents(raw: i16, range_cents: i32) -> i16 {
    if range_cents <= 0 {
        return 0;
    }
    round_div(i32::from(raw) * range_cents, 8192).clamp(-range_cents, range_cents) as i16
}

/// 同 tick 同通道 CC 的协议序键（T-FIX-2012513）：RPN/NRPN 选参在前、数据居中、其余按控制器号。
#[must_use]
#[inline]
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
#[inline]
fn effective_start(note: &MidiNote) -> u64 {
    let offset = note.micro_timing_ticks.unwrap_or(0);
    if offset >= 0 {
        note.start_tick.saturating_add(offset as u64)
    } else {
        note.start_tick.saturating_sub(offset.unsigned_abs() as u64)
    }
}

/// 校验一个音符可以导出。
#[inline]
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
    if note.velocity == 0 {
        return Err(MidiError::ZeroVelocity { note: note.id });
    }
    if note.duration_ticks == 0 {
        return Err(MidiError::ZeroDuration { note: note.id });
    }
    Ok(())
}

/// 把一条轨道的音符展开成规范化事件。
fn push_track_events<'a>(
    track: &'a MidiExportTrack,
    events: &mut Vec<RawEvent>,
    texts: &mut Vec<&'a str>,
    sort_and_expand: bool,
) -> Result<(), MidiError> {
    let pb_extra: usize = track
        .notes
        .iter()
        .map(|n| {
            let pb = n.pitch_bend_curve.len();
            let pb_total = if pb > 0 { pb + 1 } else { 0 };
            pb_total + usize::from(lyric_text(n).is_some())
        })
        .sum();
    events.reserve(track.notes.len() * 2 + track.control_changes.len() + pb_extra + 4);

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
        events.push(RawEvent::control_change(
            cc.tick,
            cc.channel,
            cc.controller,
            cc.value,
        ));
    }
    let range_semitones = track.bend_range_semitones.clamp(2, 24);
    let mut bend_range_channels = 0u16;
    let track_bend_ranges = range_semitones > 2;
    // Collect (channel, abs_tick) where a note explicitly sets an initial pitch bend at rel_tick == 0,
    // so a preceding back-to-back note's end-of-note reset at the exact same tick doesn't clobber it.
    let mut next_note_bend_starts: std::collections::BTreeSet<(u8, u64)> =
        std::collections::BTreeSet::new();
    for note in &track.notes {
        if note
            .pitch_bend_curve
            .first()
            .is_some_and(|&(rel, _)| rel == 0)
        {
            let ch = note.channel.unwrap_or(track.channel);
            next_note_bend_starts.insert((ch, effective_start(note)));
        }
    }
    for note in &track.notes {
        let channel = note.channel.unwrap_or(track.channel);
        validate_note(note, channel)?;
        let start = effective_start(note);
        let end = start.saturating_add(note.duration_ticks);
        if let Some(text) = lyric_text(note) {
            let idx = texts.len() as u32;
            texts.push(text);
            events.push(RawEvent::lyric(start, idx));
        }
        if let Some(&(_, last_cents)) = note.pitch_bend_curve.last() {
            if track_bend_ranges {
                bend_range_channels |= 1u16 << channel;
            }
            for &(rel_tick, cents) in &note.pitch_bend_curve {
                events.push(RawEvent::pitch_bend(
                    start.saturating_add(rel_tick),
                    channel,
                    cents,
                    range_semitones,
                ));
            }
            if last_cents != 0 && !next_note_bend_starts.contains(&(channel, end)) {
                events.push(RawEvent::pitch_bend_reset(end, channel, range_semitones));
            }
        }
        events.push(RawEvent::note_on(start, channel, note.pitch, note.velocity));
        events.push(RawEvent::note_off(end, channel, note.pitch));
    }
    if bend_range_channels != 0 {
        for ch in 0..16u8 {
            if (bend_range_channels & (1u16 << ch)) != 0 {
                events.push(RawEvent::bend_range(0, ch, range_semitones));
            }
        }
    }
    if sort_and_expand {
        sort_events_unstable(events, texts);
        if bend_range_channels != 0 {
            expand_bend_ranges(events);
        }
    }
    Ok(())
}

/// 把 [`RawEventKind::BendRange`] 就地展开成 RPN 弯音灵敏度的四条 CC。
fn expand_bend_ranges(events: &mut Vec<RawEvent>) {
    let bend_count = events
        .iter()
        .filter(|event| matches!(event.kind, RawEventKind::BendRange { .. }))
        .count();
    if bend_count == 0 {
        return;
    }
    let mut expanded = Vec::with_capacity(events.len() + bend_count * 3);
    for event in events.drain(..) {
        match event.kind {
            RawEventKind::BendRange { channel, semitones } => {
                for (controller, value) in [(101, 0), (100, 0), (6, semitones), (38, 0)] {
                    expanded.push(RawEvent::control_change(
                        event.tick, channel, controller, value,
                    ));
                }
            }
            _ => expanded.push(event),
        }
    }
    *events = expanded;
}

#[inline]
fn cmp_raw_events(left: &RawEvent, right: &RawEvent, texts: &[&str]) -> core::cmp::Ordering {
    left.tick
        .cmp(&right.tick)
        .then_with(|| left.order.cmp(&right.order))
        .then_with(|| left.text(texts).cmp(right.text(texts)))
}

/// 按 `(tick, tie_break)` 全序排序（单轨内所有字段均由全序键唯一确定，使用不稳定排序零额外分配）。
fn sort_events_unstable(events: &mut [RawEvent], texts: &[&str]) {
    if texts.is_empty() {
        events.sort_unstable_by_key(|e| (e.tick, e.order));
    } else {
        events.sort_unstable_by(|a, b| cmp_raw_events(a, b, texts));
    }
}

/// 按 `(tick, tie_break)` 稳定排序（用于多轨合并进单轨 SMF0）。
fn sort_events_stable(events: &mut [RawEvent], texts: &[&str]) {
    if texts.is_empty() {
        events.sort_by_key(|e| (e.tick, e.order));
    } else {
        events.sort_by(|a, b| cmp_raw_events(a, b, texts));
    }
}

/// 零分配 ASCII 不区分大小写子串匹配。
#[inline]
fn contains_ascii_case_insensitive(haystack: &str, needle_lower: &[u8]) -> bool {
    let hay = haystack.as_bytes();
    let n = needle_lower.len();
    if n > hay.len() {
        return false;
    }
    hay.windows(n).any(|w| {
        w.iter()
            .zip(needle_lower.iter())
            .all(|(&a, &b)| a.to_ascii_lowercase() == b)
    })
}

/// ISS-MX3399TW-94C318：由轨名推 GM 音色号。只认明确的乐器关键词；
fn gm_program_from_name(name: &str) -> Option<u8> {
    const TABLE: [(&[u8], u8); 12] = [
        (b"piano", 0),
        (b"organ", 16),
        (b"guitar", 24),
        (b"bass", 32),
        (b"violin", 40),
        (b"strings", 48),
        (b"brass", 56),
        (b"sax", 64),
        (b"flute", 72),
        (b"synth", 80),
        (b"pad", 88),
        (b"drum", 0),
    ];
    TABLE
        .iter()
        .find(|&&(keyword, _)| contains_ascii_case_insensitive(name, keyword))
        .map(|&(_, program)| program)
}

fn lane_channel(events: &[RawEvent]) -> u8 {
    events
        .iter()
        .find_map(|event| match event.kind {
            RawEventKind::NoteOn { channel, .. }
            | RawEventKind::NoteOff { channel, .. }
            | RawEventKind::ControlChange { channel, .. }
            | RawEventKind::PitchBend { channel, .. } => Some(channel),
            _ => None,
        })
        .unwrap_or(0)
}

#[inline]
fn push_vlq_fast(value: u32, out: &mut Vec<u8>) {
    if value < 0x80 {
        out.push(value as u8);
    } else if value < 0x4000 {
        out.push(((value >> 7) as u8) | 0x80);
        out.push((value & 0x7F) as u8);
    } else if value < 0x0020_0000 {
        out.push(((value >> 14) as u8) | 0x80);
        out.push((((value >> 7) & 0x7F) as u8) | 0x80);
        out.push((value & 0x7F) as u8);
    } else {
        out.push(((value >> 21) as u8) | 0x80);
        out.push((((value >> 14) & 0x7F) as u8) | 0x80);
        out.push((((value >> 7) & 0x7F) as u8) | 0x80);
        out.push((value & 0x7F) as u8);
    }
}

#[inline]
fn push_meta_bytes(meta_type: u8, data: &[u8], out: &mut Vec<u8>) -> Result<(), MidiError> {
    let len = u32::try_from(data.len())
        .ok()
        .filter(|&n| n <= crate::vlq::VLQ_MAX)
        .ok_or_else(|| MidiError::Encode(format!("meta 负载过长: {} 字节", data.len())))?;
    out.push(0xFF);
    out.push(meta_type);
    push_vlq_fast(len, out);
    out.extend_from_slice(data);
    Ok(())
}

/// 将单条轨道直接序列化为 `MTrk` chunk 写入 `out`（零中间 `TrackEvent` 分配）。
#[inline]
fn push_midi_2(running_status: &mut u8, status: u8, d1: u8, d2: u8, out: &mut Vec<u8>) {
    if *running_status != status {
        out.push(status);
        *running_status = status;
    }
    out.push(d1);
    out.push(d2);
}

fn write_mtrk(
    name: &str,
    events: &[RawEvent],
    texts: &[&str],
    program: Option<u8>,
    infer_program_from_name: bool,
    out: &mut Vec<u8>,
) -> Result<(), MidiError> {
    out.extend_from_slice(b"MTrk");
    let len_pos = out.len();
    out.extend_from_slice(&[0u8; 4]);
    let body_start = out.len();
    let mut running_status: u8 = 0;

    if !name.is_empty() {
        out.push(0x00);
        push_meta_bytes(0x03, name.as_bytes(), out)?;
        running_status = 0;
    }
    let (program, from_name) = match program {
        Some(program) => (Some(program & 0x7F), false),
        None if infer_program_from_name => (gm_program_from_name(name), true),
        None => (None, false),
    };
    if let Some(program) = program {
        if from_name {
            out.push(0x00);
            push_meta_bytes(0x08, name.as_bytes(), out)?;
        }
        let status = 0xC0 | (lane_channel(events) & 0x0F);
        out.extend_from_slice(&[0x00, status, program & 0x7F]);
        running_status = status;
    }

    let mut previous_tick = 0u64;
    for event in events {
        let delta = event.tick.saturating_sub(previous_tick);
        if delta > u64::from(crate::vlq::VLQ_MAX) {
            return Err(MidiError::DeltaOverflow {
                tick: event.tick,
                delta,
            });
        }
        previous_tick = event.tick;
        push_vlq_fast(delta as u32, out);
        match event.kind {
            RawEventKind::NoteOn {
                channel,
                key,
                velocity,
            } => {
                push_midi_2(
                    &mut running_status,
                    0x90 | (channel & 0x0F),
                    key & 0x7F,
                    velocity & 0x7F,
                    out,
                );
            }
            RawEventKind::NoteOff { channel, key } => {
                push_midi_2(
                    &mut running_status,
                    0x80 | (channel & 0x0F),
                    key & 0x7F,
                    0,
                    out,
                );
            }
            RawEventKind::Lyric(idx) => {
                push_meta_bytes(0x05, texts[idx as usize].as_bytes(), out)?;
                running_status = 0;
            }
            RawEventKind::PitchBend {
                channel,
                cents,
                range_semitones,
            } => {
                let raw =
                    (i32::from(encode_pitch_bend_cents(cents, range_semitones)) + 8192) as u16;
                push_midi_2(
                    &mut running_status,
                    0xE0 | (channel & 0x0F),
                    (raw & 0x7F) as u8,
                    ((raw >> 7) & 0x7F) as u8,
                    out,
                );
            }
            RawEventKind::BendRange { channel, .. } => {
                push_midi_2(&mut running_status, 0xB0 | (channel & 0x0F), 101, 0, out);
            }
            RawEventKind::ControlChange {
                channel,
                controller,
                value,
            } => {
                push_midi_2(
                    &mut running_status,
                    0xB0 | (channel & 0x0F),
                    controller & 0x7F,
                    value & 0x7F,
                    out,
                );
            }
            RawEventKind::Tempo {
                microseconds_per_quarter,
            } => {
                out.extend_from_slice(&[
                    0xFF,
                    0x51,
                    0x03,
                    ((microseconds_per_quarter >> 16) & 0xFF) as u8,
                    ((microseconds_per_quarter >> 8) & 0xFF) as u8,
                    (microseconds_per_quarter & 0xFF) as u8,
                ]);
                running_status = 0;
            }
            RawEventKind::TimeSignature {
                numerator,
                denominator_pow2,
            } => {
                out.extend_from_slice(&[0xFF, 0x58, 0x04, numerator, denominator_pow2, 24, 8]);
                running_status = 0;
            }
            RawEventKind::KeySignature {
                sharps_flats,
                is_minor,
            } => {
                out.extend_from_slice(&[0xFF, 0x59, 0x02, sharps_flats as u8, u8::from(is_minor)]);
                running_status = 0;
            }
            RawEventKind::Copyright(idx) => {
                push_meta_bytes(0x02, texts[idx as usize].as_bytes(), out)?;
                running_status = 0;
            }
            RawEventKind::Marker(idx) => {
                push_meta_bytes(0x06, texts[idx as usize].as_bytes(), out)?;
                running_status = 0;
            }
        }
    }

    // EndOfTrack (delta = 0, FF 2F 00)
    out.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    let body_len = u32::try_from(out.len() - body_start)
        .map_err(|_| MidiError::Encode("轨道字节长度超过 u32 上限".to_owned()))?;
    out[len_pos..len_pos + 4].copy_from_slice(&body_len.to_be_bytes());
    Ok(())
}

impl MidiExport {
    /// 编码为 SMF 字节。
    pub fn to_smf_bytes(&self) -> Result<Vec<u8>, MidiError> {
        if self.ppq == 0 || self.ppq > 0x7FFF {
            return Err(MidiError::InvalidPpq(self.ppq));
        }
        if self.tracks.is_empty() {
            return Err(MidiError::NoTracks);
        }

        let mut groups: Vec<TempoGroup> = self
            .tempos
            .iter()
            .map(TempoGroup::of)
            .collect::<Result<_, _>>()?;
        groups.retain(TempoGroup::carries_an_event);
        groups.sort_unstable();

        let mut tempo_events: Vec<RawEvent> =
            Vec::with_capacity(groups.len() * 2 + self.markers.len() + 2);
        let mut tempo_texts: Vec<&str> = Vec::new();
        for (group, entry) in groups.into_iter().enumerate() {
            let group = u32::try_from(group).expect("组的条数远小于 u32 的上限");
            if let Some(microseconds_per_quarter) = entry.microseconds_per_quarter {
                tempo_events.push(RawEvent::tempo(entry.tick, group, microseconds_per_quarter));
            }
            if let Some((numerator, denominator_pow2)) = entry.signature {
                tempo_events.push(RawEvent::time_signature(
                    entry.tick,
                    group,
                    numerator,
                    denominator_pow2,
                ));
            }
        }
        if let Some(ks) = self.key_signature {
            tempo_events.push(RawEvent::key_signature(0, ks.sharps_flats, ks.is_minor));
        }
        if let Some(copyright) = self.copyright.as_deref().filter(|text| !text.is_empty()) {
            let idx = tempo_texts.len() as u32;
            tempo_texts.push(copyright);
            tempo_events.push(RawEvent::copyright(0, idx));
        }
        for marker in &self.markers {
            if marker.text.is_empty() {
                continue;
            }
            let idx = tempo_texts.len() as u32;
            tempo_texts.push(marker.text.as_str());
            tempo_events.push(RawEvent::marker(marker.tick, idx));
        }
        sort_events_unstable(&mut tempo_events, &tempo_texts);

        let track_count: u16 = match self.format {
            MidiFormat::Parallel => u16::try_from(self.tracks.len() + 1)
                .map_err(|_| MidiError::Encode("轨道数超过 u16 上限".to_owned()))?,
            MidiFormat::SingleTrack => 1,
        };
        let estimated_events: usize = self
            .tracks
            .iter()
            .map(|t| t.notes.len() * 2 + t.control_changes.len())
            .sum();
        let mut out = Vec::with_capacity(14 + usize::from(track_count) * 32 + estimated_events * 5);

        // MThd (14 bytes)
        out.extend_from_slice(b"MThd");
        out.extend_from_slice(&6u32.to_be_bytes());
        out.extend_from_slice(&self.format.number().to_be_bytes());
        out.extend_from_slice(&track_count.to_be_bytes());
        out.extend_from_slice(&self.ppq.to_be_bytes());

        match self.format {
            MidiFormat::Parallel => {
                let conductor_name = match self.title.as_deref() {
                    Some(title) if !title.is_empty() => title,
                    _ => "Yeban Conductor",
                };
                write_mtrk(
                    conductor_name,
                    &tempo_events,
                    &tempo_texts,
                    None,
                    false,
                    &mut out,
                )?;
                let mut lane_events: Vec<RawEvent> = Vec::new();
                let mut lane_texts: Vec<&str> = Vec::new();
                for track in &self.tracks {
                    lane_events.clear();
                    lane_texts.clear();
                    push_track_events(track, &mut lane_events, &mut lane_texts, true)?;
                    write_mtrk(
                        &track.name,
                        &lane_events,
                        &lane_texts,
                        track.program,
                        track.program.is_none(),
                        &mut out,
                    )?;
                }
            }
            MidiFormat::SingleTrack => {
                let (name, program, infer_program) = if self.tracks.len() == 1 {
                    let track = &self.tracks[0];
                    (track.name.as_str(), track.program, track.program.is_none())
                } else {
                    ("", None, false)
                };
                let mut events = tempo_events;
                let mut texts = tempo_texts;
                for track in &self.tracks {
                    push_track_events(track, &mut events, &mut texts, false)?;
                }
                sort_events_stable(&mut events, &texts);
                expand_bend_ranges(&mut events);
                write_mtrk(name, &events, &texts, program, infer_program, &mut out)?;
            }
        }

        Ok(out)
    }
}

impl MidiExport {
    /// ⭐ `#312`：`to_smf_bytes` **会写出**的 `FF 05` 条数。
    #[must_use]
    pub fn lyric_events(&self) -> usize {
        self.tracks
            .iter()
            .flat_map(|track| track.notes.iter())
            .filter(|note| lyric_text(note).is_some())
            .count()
    }

    /// ⭐ T-FIX-2012513：`to_smf_bytes` **会写出**的 `FF 06` 条数。
    #[must_use]
    pub fn marker_events(&self) -> usize {
        self.markers
            .iter()
            .filter(|marker| !marker.text.is_empty())
            .count()
    }

    /// ⭐ `#312`：带 `phonemes` 的音符数 —— SMF **没有**载体承载它们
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
    #[must_use]
    pub fn control_change_count(&self) -> usize {
        self.control_change_distribution().values().sum()
    }

    /// ⭐ T-FIX-2003159：实际写进 SMF 的 CC 事件**按控制器号分布**
    #[must_use]
    pub fn control_change_distribution(&self) -> BTreeMap<u8, usize> {
        let mut counts = [0usize; 256];
        for track in &self.tracks {
            for cc in &track.control_changes {
                counts[usize::from(cc.controller)] += 1;
            }
            let range_semitones = track.bend_range_semitones.clamp(2, 24);
            if range_semitones > 2 {
                let mut ch_mask = 0u16;
                for note in &track.notes {
                    if !note.pitch_bend_curve.is_empty() {
                        let channel = note.channel.unwrap_or(track.channel);
                        if channel < 16 {
                            ch_mask |= 1u16 << channel;
                        }
                    }
                }
                let n = ch_mask.count_ones() as usize;
                if n > 0 {
                    counts[101] += n;
                    counts[100] += n;
                    counts[6] += n;
                    counts[38] += n;
                }
            }
        }
        let mut by_controller: BTreeMap<u8, usize> = BTreeMap::new();
        for (ctrl, &count) in counts.iter().enumerate() {
            if count > 0 {
                by_controller.insert(ctrl as u8, count);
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedLyric {
    /// 这条事件在**文件里**的绝对 tick（⛔ 已换算到模型 960 PPQ 之前）。
    pub tick: u64,
    /// 严格 UTF-8 解码后的文本（**非空**；空事件只计入 [`ParsedMidi::empty_lyrics`]）。
    pub text: String,
}

/// 回读得到的一条 `FF 06` marker 事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedMarker {
    /// 这条事件在**文件里**的绝对 tick（⛔ 已换算到模型 960 PPQ 之前）。
    pub tick: u64,
    /// 严格 UTF-8 文本；`None` = 负载**不是**合法 UTF-8（⛔ `from_utf8_lossy`、⛔ 猜）。
    pub text: Option<String>,
}

/// 回读得到的一条 `FF 03` 轨名 / `FF 04` 乐器名 / `FF 08` 程序名事件（ADR-0013）。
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MidiAuxEventKind {
    /// `FF 51` tempo → `project.bpm` 与 `project.tempo_map`；工程为空时如实采纳（tick 0 进 bpm，tick > 0 进 tempo_map）。
    Tempo,
    /// `FF 58` 拍号 → `project.time_signature` 与 `project.time_signature_map`；工程为空时如实采纳（tick 0 进 time_signature，tick > 0 进 time_signature_map）。
    TimeSignature,
    /// `FF 03` 轨名 → `TrackV3::name`（导入**唯一**落点音轨）。去重后恰一个非空、
    TrackName,
    /// `FF 06` marker → `YebanProjectV1::sections`（相邻 marker 之间一个 tick 区间）。
    Marker,
    /// `FF 59` 调号 → `project.key_signature`（**单标量**，门槛同 tempo：仅导入空工程
    KeySignature,
    /// `B0` 控制器。⭐ ADR-0015 D1/D2/D4：解析层**全部读出**（⛔ 不筛控制器号），导入侧
    ControlChange,
    /// `C0` 音色切换。丢掉：`TrackV3::sampler` 是外部采样器**文件路径**，不是 program
    ProgramChange,
    /// `E0` 弯音。⭐ ADR-0014 D2：导入侧**有落点** —— 同轨同通道上**恰一颗**发声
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
    Text,
    /// `FF 02` 版权。⭐ [ARCH-EXT-002]：内容与计数同时读出（[`ParsedMidi::copyrights`]）；
    Copyright,
    /// `FF 04` 乐器名。⭐ ADR-0013 D1/D2/D3：多轨拆分时若该轨无有效轨名，回退采纳为音轨名
    InstrumentName,
    /// `FF 00` 轨号。丢掉：模型没有该字段。
    TrackNumber,
    /// `FF 07` cue point。丢掉：cue 是混音提示点，与 `SectionV3`（曲式区间）语义不同，
    CuePoint,
    /// `FF 08` 音色名。⭐ ADR-0013 D1/D2/D3：多轨拆分时若该轨无有效轨名与乐器名，回退采纳为音轨名
    ProgramName,
    /// `FF 09` 设备名。丢掉：模型没有该字段。
    DeviceName,
    /// `FF 20` MIDI 通道前缀。丢掉：`MidiNote` 没有 channel 字段（见导入报告的
    MidiChannelPrefix,
    /// `FF 21` MIDI 端口。丢掉：模型没有该字段。
    MidiPort,
    /// `FF 54` SMPTE 偏移。丢掉：模型没有该字段（SMPTE **时间分度**在解析层已拒绝，
    SmpteOffset,
    /// `FF 7F` 音序器私有。丢掉：模型没有承载。
    SequencerSpecific,
    /// 未识别的 meta id。丢掉：模型没有承载（且本解析器不猜它的语义）。
    UnknownMeta,
    /// 系统公共 / 实时状态字节（`F1`–`F6`、`F8`–`FE`）。SMF 里不该出现，
    /// midly 遇到会静默截断该轨余部；解析前剥离并计数，导入侧如实披露丢弃，
    /// 轨道其余事件完整保留（T-FIX-2021062）。
    SystemRealtime,
}

impl MidiAuxEventKind {
    /// 全部变体，按**报告行里的固定顺序**排列（与枚举声明顺序一致）。
    pub const ALL: [Self; 25] = [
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
        Self::SystemRealtime,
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
            Self::SystemRealtime => "system-realtime",
        }
    }
}

/// [`MidiAuxEventKind`] 的计数器：每条被读到的事件**恰加一**。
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
    pub aux_events: MidiAuxEventCounts,
    /// tempo / 拍号记录（按**文件里出现的顺序**，逐 `MTrk` 拼接）。
    pub tempos: Vec<MidiTempo>,
    /// ⭐ `#342`：全部 `FF 03` 轨名事件（**文件顺序**，⛔ 不去重、⛔ 不丢非 UTF-8）。
    pub track_names: Vec<ParsedTrackName>,
    /// ⭐ [ARCH-EXT-002]：全部 `FF 02` 版权事件（**文件顺序**，⛔ 不去重、⛔ 不丢非 UTF-8）。
    pub copyrights: Vec<ParsedTrackName>,
    /// ⭐ [ARCH-EXT-002]：全部 `FF 01` 文本事件（**文件顺序**，⛔ 不去重、⛔ 不丢非 UTF-8）。
    pub texts: Vec<ParsedTrackName>,
    /// ⭐ ADR-0013：全部 `FF 04` 乐器名事件（**文件顺序**，⛔ 不去重、⛔ 不丢非 UTF-8）。
    pub instrument_names: Vec<ParsedTrackName>,
    /// ⭐ ADR-0013：全部 `FF 08` 程序名事件（**文件顺序**，⛔ 不去重、⛔ 不丢非 UTF-8）。
    pub program_names: Vec<ParsedTrackName>,
    /// ⭐ `#342`：全部 `FF 06` marker 事件（**文件顺序**，⛔ 不排序、⛔ 不去重）。
    pub markers: Vec<ParsedMarker>,
    /// ⭐ `#342`：文件里**最后一个事件**的绝对 tick（含 `EndOfTrack` 的 delta）。
    pub end_tick: u64,
    /// 全部音符, 按 `(start_tick, channel, key, velocity)` 排序。
    pub notes: Vec<ParsedNote>,
    /// ⭐ `#317`：可归属的歌词事件（**非空**且严格 UTF-8），按 `(tick, text)` 排序。
    pub lyrics: Vec<ParsedLyric>,
    /// `FF 05` 的负载**不是**合法 UTF-8 的事件数（⛔ 不做 lossy 替换、⛔ 不猜文本）。
    pub non_utf8_lyrics: usize,
    /// `FF 05` 的负载是**空**的事件数（空文本没有音节可写，⛔ 不是"丢失"）。
    pub empty_lyrics: usize,
    /// 全部 `FF 59` 调号事件（**文件顺序**）。
    pub key_signatures: Vec<ParsedKeySignature>,
    /// `FF 59` 中 `mi` 字节非 0/1 的非法取值（去重升序；midly 会把任意非零值折叠成
    /// `minor=true`，这里保留原始字节供导入侧响亮披露，`ISS-MXWLILJK-396C5E`）。
    pub invalid_key_signature_minor: Vec<u8>,
    /// 全部 `E0` 弯音事件（**文件顺序**）。
    pub pitch_bends: Vec<ParsedPitchBend>,
    /// ⭐ ADR-0015 D1：全部 `B0` 控制器事件（**文件顺序**，⛔ 不筛选控制器号）。
    pub control_changes: Vec<ParsedControlChange>,
    /// 全部 `C0` 音色切换事件（**文件顺序**，供导入写入 `TrackV3::midi_program`）。
    pub program_changes: Vec<ParsedProgramChange>,
    /// 携带非零释放力度（`NoteOff vel != 0`）的事件数；`NoteOn(vel=0)` 与 `NoteOff(vel=0)` 不计入损失（`ISS-MXWG8JFI-85053A`）。
    pub note_off_velocity_count: usize,
}

/// 回读得到的一条 `C0` 音色切换事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedProgramChange {
    /// 这条事件所在的 `MTrk` 下标（文件顺序，0 起）。
    pub track: usize,
    /// MIDI 通道（0..=15）。
    pub channel: u8,
    /// 这条事件在文件里的绝对 tick。
    pub tick: u64,
    /// 音色号（0..=127）。
    pub program: u8,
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
    pub cents: i16,
}

/// 单个通道的 RPN 0（弯音灵敏度）状态机（⭐ 第五份报告 C-2 导入侧修复）。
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

/// 原始扫描 `MTrk` 流里的 `FF 59` 事件，收集 `mi` 字节不是 0/1 的非法值。
///
/// midly 把 `mi != 0` 一律解析成 `minor=true`，拿不到原始字节；这个轻量扫描只读
/// 结构合法的文件（遇到任何歧义直接停止，不改变 midly 的权威解析结果）。
fn scan_invalid_key_signature_minors(bytes: &[u8]) -> Vec<u8> {
    let mut bad = Vec::new();
    let Ok(chunks) = track_chunks(bytes) else {
        return bad;
    };
    for chunk in chunks {
        if &chunk.fourcc != b"MTrk" {
            continue;
        }
        let data = &bytes[chunk.payload.clone()];
        let mut pos = 0usize;
        let mut running: Option<u8> = None;
        while pos < data.len() {
            let Some(_delta) = crate::vlq::decode(data, &mut pos) else {
                break;
            };
            let Some(&first) = data.get(pos) else {
                break;
            };
            let status = if first & 0x80 != 0 {
                pos += 1;
                if first < 0xF0 {
                    running = Some(first);
                } else {
                    running = None;
                }
                first
            } else if let Some(status) = running {
                status
            } else {
                break;
            };
            match status {
                0xFF => {
                    let Some(&meta_type) = data.get(pos) else {
                        break;
                    };
                    pos += 1;
                    let Some(len) = crate::vlq::decode(data, &mut pos) else {
                        break;
                    };
                    let len = len as usize;
                    if pos + len > data.len() {
                        break;
                    }
                    if meta_type == 0x59 && len >= 2 {
                        let mi = data[pos + 1];
                        if mi > 1 && !bad.contains(&mi) {
                            bad.push(mi);
                        }
                    }
                    pos += len;
                }
                0xF0 | 0xF7 => {
                    let Some(len) = crate::vlq::decode(data, &mut pos) else {
                        break;
                    };
                    let len = len as usize;
                    if pos + len > data.len() {
                        break;
                    }
                    pos += len;
                }
                0x80..=0xEF => {
                    let data_len = match status & 0xF0 {
                        0xC0 | 0xD0 => 1,
                        _ => 2,
                    };
                    if pos + data_len > data.len() {
                        break;
                    }
                    pos += data_len;
                }
                _ => break,
            }
        }
    }
    bad.sort_unstable();
    bad.dedup();
    bad
}

/// 拒绝结构损坏的 meta 事件：负载声明长度越过所在 `MTrk` 末尾，或
/// `FF 51` tempo 声明长度不等于规范的 3 字节。
///
/// midly 的流式解析在遇到截断 meta 时不会报错，而是把声明长度之外仅剩的
/// 字节当作完整负载交出来（例如 `FF 03` 声明 `0x0FFFFFFF` 字节、实际只剩
/// `"abc"` 时会被当作合法轨名 `"abc"`，且事件流在轨尾静默结束）。tempo
/// 声明长度大于 3 时，后续事件字节被当作 tempo 负载吞掉（音符静默丢失、
/// 导入假成功，T-FIX-2021155 实测）；小于 3 时 tempo 被静默丢弃。负载与
/// 被吞事件不可区分、无法计数恢复，属结构损坏，必须在解析阶段响亮拒绝；
/// chunk 本身的结构问题（例如 chunk-size 谎报）已在 `parse_smf` 入口由
/// `track_chunks(bytes)?` 统一响亮拒绝，这里只校验 meta 事件负载。
fn reject_malformed_meta_events(bytes: &[u8], max_notes: usize) -> Result<(), MidiError> {
    let Ok(chunks) = track_chunks(bytes) else {
        return Ok(());
    };
    let mut note_ons = 0usize;
    for chunk in chunks {
        if &chunk.fourcc != b"MTrk" {
            continue;
        }
        let data = &bytes[chunk.payload.clone()];
        let mut pos = 0usize;
        let mut running: Option<u8> = None;
        while pos < data.len() {
            let Some(_delta) = crate::vlq::decode(data, &mut pos) else {
                break;
            };
            let Some(&first) = data.get(pos) else {
                break;
            };
            let status = if first & 0x80 != 0 {
                pos += 1;
                if first < 0xF0 {
                    running = Some(first);
                } else {
                    running = None;
                }
                first
            } else if let Some(status) = running {
                status
            } else {
                break;
            };
            match status {
                0xFF => {
                    let Some(&meta_type) = data.get(pos) else {
                        break;
                    };
                    pos += 1;
                    let Some(len) = crate::vlq::decode(data, &mut pos) else {
                        break;
                    };
                    let len = len as usize;
                    if pos.checked_add(len).is_none_or(|end| end > data.len()) {
                        return Err(MidiError::Decode(format!(
                            concat!(
                                "truncated meta event 0x{:02X}: declares {} payload bytes, ",
                                "but track has only {} bytes remaining"
                            ),
                            meta_type,
                            len,
                            data.len().saturating_sub(pos)
                        )));
                    }
                    if meta_type == 0x51 && len != 3 {
                        return Err(MidiError::Decode(format!(
                            concat!(
                                "malformed tempo meta event 0x51: declares {} payload ",
                                "bytes, but tempo payload is exactly 3 bytes; ",
                                "refusing to silently swallow following events"
                            ),
                            len
                        )));
                    }
                    // ISS-MY9RTLM9-374845: reject malformed key signature meta event (0x59) too.
                    if meta_type == 0x59 && len != 2 {
                        return Err(MidiError::Decode(format!(
                            concat!(
                                "malformed key signature meta event 0x59: declares {} payload ",
                                "bytes, but key signature payload is exactly 2 bytes; ",
                                "refusing to silently swallow following events"
                            ),
                            len
                        )));
                    }
                    pos += len;
                    if meta_type == 0x2F {
                        break;
                    }
                }
                0xF0 | 0xF7 => {
                    let Some(len) = crate::vlq::decode(data, &mut pos) else {
                        break;
                    };
                    let len = len as usize;
                    if pos.checked_add(len).is_none_or(|end| end > data.len()) {
                        break;
                    }
                    pos += len;
                }
                0x80..=0xEF => {
                    let data_len = match status & 0xF0 {
                        0xC0 | 0xD0 => 1,
                        _ => 2,
                    };
                    if pos.checked_add(data_len).is_none_or(|end| end > data.len()) {
                        break;
                    }
                    if (status & 0xF0) == 0x90
                        && data_len == 2
                        && data.get(pos + 1).is_some_and(|&velocity| velocity != 0)
                    {
                        note_ons = note_ons.saturating_add(1);
                        if note_ons > max_notes {
                            return Err(MidiError::NoteLimitExceeded {
                                limit: max_notes,
                                observed: note_ons,
                            });
                        }
                    }
                    pos += data_len;
                }
                _ => break,
            }
        }
    }
    Ok(())
}

/// 剥离 `MTrk` 里的系统公共 / 实时状态字节（`F1`–`F6`、`F8`–`FE`），返回
/// (新字节, 剥离条数)。这类字节在 SMF 里不合法，但真实文件里会出现（尤其
/// `F8` 时钟）；midly 遇到它们会**静默截断该轨余部**（T-FIX-2021062 实测：
/// 其后音符全丢且不报错）。剥离时被删事件的 delta 累进下一事件，时序不变；
/// `F1`/`F3` 带 1 个数据字节、`F2` 带 2 个、其余无数据。扫描遇歧义（结构
/// 已损坏）时余部原样保留交给 midly 响亮报错，不猜。无此类字节时逐字节原样。
fn strip_system_realtime_bytes(bytes: &[u8]) -> (std::borrow::Cow<'_, [u8]>, usize) {
    let Ok(chunks) = track_chunks(bytes) else {
        return (std::borrow::Cow::Borrowed(bytes), 0);
    };
    // 常见 SMF 的 MTrk 负载不含系统实时状态字节：直接借用原缓冲，避免 512MB 级文件额外整份复制。
    // 只扫 MTrk 负载，不能扫 chunk 头（track 长度字节可能落在 0xF8..=0xFE 造成误判）。
    let has_realtime = chunks.iter().any(|chunk| {
        &chunk.fourcc == b"MTrk"
            && bytes[chunk.payload.clone()]
                .iter()
                .any(|byte| matches!(byte, 0xF1..=0xF6 | 0xF8..=0xFE))
    });
    if !has_realtime {
        return (std::borrow::Cow::Borrowed(bytes), 0);
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut total = 0usize;
    for chunk in chunks {
        if &chunk.fourcc != b"MTrk" {
            out.extend_from_slice(&bytes[chunk.payload.start - 8..chunk.payload.end]);
            continue;
        }
        let (data, count) = strip_track_system_realtime(&bytes[chunk.payload.clone()]);
        total += count;
        out.extend_from_slice(b"MTrk");
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(&data);
    }
    if total == 0 {
        return (std::borrow::Cow::Borrowed(bytes), 0);
    }
    (std::borrow::Cow::Owned(out), total)
}

/// 单轨剥离，见 [`strip_system_realtime_bytes`]。本轨无此类字节时原样返回。
fn strip_track_system_realtime(data: &[u8]) -> (Vec<u8>, usize) {
    let mut out = Vec::with_capacity(data.len());
    let mut pos = 0usize;
    let mut running: Option<u8> = None;
    let mut carry: u64 = 0;
    let mut count = 0usize;
    while pos < data.len() {
        let Some(delta) = crate::vlq::decode(data, &mut pos) else {
            break;
        };
        let Some(&first) = data.get(pos) else {
            break;
        };
        let (status, explicit) = if first & 0x80 != 0 {
            (first, true)
        } else if let Some(status) = running {
            (status, false)
        } else {
            break;
        };
        let body_start = pos;
        let body_len = match status {
            0xF1..=0xF6 | 0xF8..=0xFE => {
                let data_len = match status {
                    0xF1 | 0xF3 => 1,
                    0xF2 => 2,
                    _ => 0,
                };
                if pos + 1 + data_len > data.len()
                    || data[pos + 1..pos + 1 + data_len]
                        .iter()
                        .any(|b| b & 0x80 != 0)
                {
                    break;
                }
                carry += u64::from(delta);
                count += 1;
                if status <= 0xF6 {
                    running = None;
                }
                pos += 1 + data_len;
                continue;
            }
            0xFF => {
                if data.get(pos + 1).is_none() {
                    break;
                }
                let mut len_pos = pos + 2;
                let Some(len) = crate::vlq::decode(data, &mut len_pos) else {
                    break;
                };
                if len_pos + len as usize > data.len() {
                    break;
                }
                running = None;
                len_pos + len as usize - body_start
            }
            0xF0 | 0xF7 => {
                let mut len_pos = pos + 1;
                let Some(len) = crate::vlq::decode(data, &mut len_pos) else {
                    break;
                };
                if len_pos + len as usize > data.len() {
                    break;
                }
                running = None;
                len_pos + len as usize - body_start
            }
            0x80..=0xEF => {
                let data_len = match status & 0xF0 {
                    0xC0 | 0xD0 => 1,
                    _ => 2,
                };
                let total = usize::from(explicit) + data_len;
                if pos + total > data.len() {
                    break;
                }
                if explicit {
                    running = Some(status);
                }
                total
            }
            _ => break,
        };
        let merged = u64::from(delta) + carry;
        let Ok(merged) = u32::try_from(merged) else {
            break;
        };
        let Ok(vlq) = crate::vlq::encode(merged) else {
            break;
        };
        out.extend_from_slice(&vlq);
        out.extend_from_slice(&data[body_start..body_start + body_len]);
        carry = 0;
        pos = body_start + body_len;
    }
    if count == 0 {
        return (data.to_vec(), 0);
    }
    if pos < data.len() {
        // 结构歧义：余部原样保留（midly 响亮报错），待累 delta 并入余部首个
        // delta，时序不丢；首个 delta 也解不出则原样拼接。
        let mut rest_pos = pos;
        match crate::vlq::decode(data, &mut rest_pos) {
            Some(first_delta) => {
                let merged = u32::try_from(u64::from(first_delta) + carry)
                    .ok()
                    .and_then(|v| crate::vlq::encode(v).ok());
                match merged {
                    Some(vlq) => {
                        out.extend_from_slice(&vlq);
                        out.extend_from_slice(&data[rest_pos..]);
                    }
                    None => out.extend_from_slice(&data[pos..]),
                }
            }
            None => out.extend_from_slice(&data[pos..]),
        }
    } else if carry > 0 {
        // 轨尾被剥事件的 delta 无下一事件可累：补一个带该 delta 的 EndOfTrack，
        // end_tick 不缩水。
        if let Some(vlq) = u32::try_from(carry)
            .ok()
            .and_then(|v| crate::vlq::encode(v).ok())
        {
            out.extend_from_slice(&vlq);
            out.extend_from_slice(&[0xFF, 0x2F, 0x00]);
        }
    }
    (out, count)
}

/// 解析 SMF 字节（流式 `midly::parse`，免去全文件 `Vec<TrackEvent>` 中间物化，保持完全一致的错误优先级）。
pub fn parse_smf(bytes: &[u8]) -> Result<ParsedMidi, MidiError> {
    // chunk 头声明的负载长度必须落在文件内；midly 对截断 chunk 过于宽松，
    // 会接受完整音符后静默结束（T-FIX-2020818）。先按同一 chunk 契约响亮拒绝。
    track_chunks(bytes)?;
    // 系统/实时状态字节先剥离并计数（T-FIX-2021062），否则 midly 静默截断轨道。
    // 先对原始字节做一次流式预检：超限文件在达到 250001 个音符处立即中止，
    // 不必为了确认「是否含系统实时字节」而整文件扫描/复制。含实时字节的文件
    // 剥离后再复检一次，保证原有 malformed meta 判定不丢。
    reject_malformed_meta_events(bytes, MIDI_PARSE_NOTE_LIMIT)?;
    let (stripped, system_realtime_count) = strip_system_realtime_bytes(bytes);
    let bytes: &[u8] = &stripped;
    if system_realtime_count > 0 {
        reject_malformed_meta_events(bytes, MIDI_PARSE_NOTE_LIMIT)?;
    }
    let (header, track_iter) =
        midly::parse(bytes).map_err(|error| MidiError::Decode(error.to_string()))?;

    let mut track_count = 0usize;
    let raw_smpte_zero = bytes.len() >= 14 && u16::from_be_bytes([bytes[12], bytes[13]]) == 0x8000;
    let header_err = match header.format {
        Format::SingleTrack | Format::Parallel => {
            if raw_smpte_zero {
                Some(MidiError::UnsupportedTimecode)
            } else {
                match header.timing {
                    Timing::Metrical(division) if division.as_int() == 0 => {
                        Some(MidiError::InvalidPpq(0))
                    }
                    Timing::Metrical(_) => None,
                    Timing::Timecode(..) => Some(MidiError::UnsupportedTimecode),
                }
            }
        }
        Format::Sequential => Some(MidiError::UnsupportedFormat(2)),
    };
    if let Some(err) = header_err {
        // 与旧 `Smf::parse` 一致：解码错误优先于头语义错误。
        for track_res in track_iter {
            let events = track_res.map_err(|error| MidiError::Decode(error.to_string()))?;
            for event_res in events {
                let _ = event_res.map_err(|error| MidiError::Decode(error.to_string()))?;
            }
        }
        return Err(err);
    }

    let format = match header.format {
        Format::SingleTrack => MidiFormat::SingleTrack,
        Format::Parallel => MidiFormat::Parallel,
        Format::Sequential => unreachable!("Sequential 已被 header_err 提前响亮拒绝"),
    };
    let ppq = match header.timing {
        Timing::Metrical(division) => division.as_int(),
        Timing::Timecode(..) => unreachable!("Timecode 已被 header_err 提前响亮拒绝"),
    };

    let estimated_notes = (bytes.len() / 8).min(1 << 20);
    let mut notes = Vec::with_capacity(estimated_notes);
    let mut tempos = Vec::new();
    let mut aux_events = MidiAuxEventCounts::default();
    for _ in 0..system_realtime_count {
        aux_events.record(MidiAuxEventKind::SystemRealtime);
    }
    let mut lyrics = Vec::new();
    let mut non_utf8_lyrics = 0usize;
    let mut empty_lyrics = 0usize;
    let mut note_off_velocity_count = 0usize;
    let mut markers = Vec::new();
    let mut track_names = Vec::new();
    let mut copyrights = Vec::new();
    let mut texts = Vec::new();
    let mut instrument_names = Vec::new();
    let mut program_names = Vec::new();
    let mut key_signatures = Vec::new();
    let mut pitch_bends = Vec::new();
    let mut control_changes = Vec::new();
    let mut program_changes = Vec::new();
    let mut end_tick = 0u64;
    let mut open = OpenNoteTable::new();
    let mut first_semantic_err: Option<MidiError> = None;

    for track_res in track_iter {
        let events = track_res.map_err(|error| MidiError::Decode(error.to_string()))?;
        let track_index = track_count;
        track_count += 1;
        if first_semantic_err.is_some() {
            for event_res in events {
                let _ = event_res.map_err(|error| MidiError::Decode(error.to_string()))?;
            }
            continue;
        }
        let mut tick = 0u64;
        let mut bend_ranges = [BendRangeState::default(); 16];
        let mut in_sysex = false;
        for event_res in events {
            let event = event_res.map_err(|error| MidiError::Decode(error.to_string()))?;
            if first_semantic_err.is_some() {
                continue;
            }
            if in_sysex && !matches!(event.kind, TrackEventKind::Escape(_)) {
                first_semantic_err = Some(MidiError::Decode(
                    "unterminated SysEx message (missing F7 terminator)".to_owned(),
                ));
                continue;
            }
            tick += u64::from(event.delta.as_int());
            match event.kind {
                TrackEventKind::Midi { channel, message } => {
                    let channel = channel.as_int();
                    match message {
                        MidiMessage::NoteOn { key, vel } => {
                            let key = key.as_int();
                            let vel = vel.as_int();
                            if vel == 0 {
                                if let Err(err) = close_note(
                                    &mut open,
                                    &mut notes,
                                    track_index,
                                    channel,
                                    key,
                                    tick,
                                ) {
                                    first_semantic_err = Some(err);
                                }
                            } else {
                                let observed = notes.len().saturating_add(open.count);
                                if observed >= MIDI_PARSE_NOTE_LIMIT {
                                    return Err(MidiError::NoteLimitExceeded {
                                        limit: MIDI_PARSE_NOTE_LIMIT,
                                        observed: observed.saturating_add(1),
                                    });
                                }
                                open.push(channel, key, tick, vel);
                            }
                        }
                        MidiMessage::NoteOff { key, vel } => {
                            if vel.as_int() != 0 {
                                note_off_velocity_count = note_off_velocity_count.saturating_add(1);
                            }
                            if let Err(err) = close_note(
                                &mut open,
                                &mut notes,
                                track_index,
                                channel,
                                key.as_int(),
                                tick,
                            ) {
                                first_semantic_err = Some(err);
                            }
                        }
                        MidiMessage::Aftertouch { .. } => {
                            aux_events.record(MidiAuxEventKind::PolyAftertouch);
                        }
                        MidiMessage::Controller { controller, value } => {
                            aux_events.record(MidiAuxEventKind::ControlChange);
                            control_changes.push(ParsedControlChange {
                                track: track_index,
                                channel,
                                tick,
                                controller: controller.as_int(),
                                value: value.as_int(),
                            });
                            bend_ranges[usize::from(channel)]
                                .on_controller(controller.as_int(), value.as_int());
                        }
                        MidiMessage::ProgramChange { program } => {
                            aux_events.record(MidiAuxEventKind::ProgramChange);
                            program_changes.push(ParsedProgramChange {
                                track: track_index,
                                channel,
                                tick,
                                program: program.as_int(),
                            });
                        }
                        MidiMessage::ChannelAftertouch { .. } => {
                            aux_events.record(MidiAuxEventKind::ChannelAftertouch);
                        }
                        MidiMessage::PitchBend { bend } => {
                            aux_events.record(MidiAuxEventKind::PitchBend);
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
                TrackEventKind::SysEx(payload) => {
                    aux_events.record(MidiAuxEventKind::SysEx);
                    if !payload.ends_with(&[0xF7]) {
                        in_sysex = true;
                    }
                }
                TrackEventKind::Escape(payload) => {
                    aux_events.record(MidiAuxEventKind::Escape);
                    if in_sysex && payload.ends_with(&[0xF7]) {
                        in_sysex = false;
                    }
                }
                TrackEventKind::Meta(meta) => match meta {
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
                    MetaMessage::EndOfTrack => {
                        break;
                    }
                    MetaMessage::TrackNumber(_) => {
                        aux_events.record(MidiAuxEventKind::TrackNumber);
                    }
                    MetaMessage::Text(bytes) => {
                        aux_events.record(MidiAuxEventKind::Text);
                        texts.push(ParsedTrackName {
                            track: track_index,
                            tick,
                            text: std::str::from_utf8(bytes).ok().map(str::to_owned),
                        });
                    }
                    MetaMessage::Copyright(bytes) => {
                        aux_events.record(MidiAuxEventKind::Copyright);
                        copyrights.push(ParsedTrackName {
                            track: track_index,
                            tick,
                            text: std::str::from_utf8(bytes).ok().map(str::to_owned),
                        });
                    }
                    MetaMessage::TrackName(bytes) => {
                        aux_events.record(MidiAuxEventKind::TrackName);
                        track_names.push(ParsedTrackName {
                            track: track_index,
                            tick,
                            text: std::str::from_utf8(bytes).ok().map(str::to_owned),
                        });
                    }
                    MetaMessage::InstrumentName(bytes) => {
                        aux_events.record(MidiAuxEventKind::InstrumentName);
                        instrument_names.push(ParsedTrackName {
                            track: track_index,
                            tick,
                            text: std::str::from_utf8(bytes).ok().map(str::to_owned),
                        });
                    }
                    MetaMessage::Marker(bytes) => {
                        aux_events.record(MidiAuxEventKind::Marker);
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
        if first_semantic_err.is_none() && in_sysex {
            first_semantic_err = Some(MidiError::Decode(
                "unterminated SysEx message at end of track (missing F7 terminator)".to_owned(),
            ));
        }
        if first_semantic_err.is_none()
            && let Some((start_tick, key)) = open.first_unclosed()
        {
            first_semantic_err = Some(MidiError::UnclosedNote { start_tick, key });
        }
        end_tick = end_tick.max(tick);
    }

    if let Some(err) = first_semantic_err {
        return Err(err);
    }

    notes.sort_unstable_by_key(|note| note.key());
    lyrics.sort_by(|left, right| {
        left.tick
            .cmp(&right.tick)
            .then_with(|| left.text.cmp(&right.text))
    });
    Ok(ParsedMidi {
        format,
        ppq,
        tracks: track_count,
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
        invalid_key_signature_minor: scan_invalid_key_signature_minors(bytes),
        pitch_bends,
        control_changes,
        program_changes,
        note_off_velocity_count,
    })
}

struct OpenNoteTable {
    top: Box<[Option<(u64, u8)>; 2048]>,
    overflow: Vec<(u16, u64, u8)>,
    count: usize,
}

impl OpenNoteTable {
    fn new() -> Self {
        Self {
            top: Box::new([None; 2048]),
            overflow: Vec::new(),
            count: 0,
        }
    }

    #[inline]
    fn slot(channel: u8, key: u8) -> usize {
        (usize::from(channel & 0x0F) << 7) | usize::from(key & 0x7F)
    }

    #[inline]
    fn push(&mut self, channel: u8, key: u8, tick: u64, vel: u8) {
        let idx = Self::slot(channel, key);
        if let Some((prev_tick, prev_vel)) = self.top[idx].replace((tick, vel)) {
            self.overflow.push((idx as u16, prev_tick, prev_vel));
        }
        self.count += 1;
    }

    #[inline]
    fn pop(&mut self, channel: u8, key: u8) -> Option<(u64, u8)> {
        let idx = Self::slot(channel, key);
        let popped = self.top[idx].take()?;
        self.count -= 1;
        if !self.overflow.is_empty()
            && let Some(pos) = self
                .overflow
                .iter()
                .rposition(|&(s, _, _)| usize::from(s) == idx)
        {
            let (_, prev_tick, prev_vel) = self.overflow.remove(pos);
            self.top[idx] = Some((prev_tick, prev_vel));
        }
        Some(popped)
    }

    fn first_unclosed(&self) -> Option<(u64, u8)> {
        if self.count == 0 {
            return None;
        }
        let mut best: Option<(u64, u8)> = None;
        for (idx, entry) in self.top.iter().enumerate() {
            if let Some((tick, _)) = *entry {
                let key = (idx & 0x7F) as u8;
                if best.is_none_or(|(bt, _)| tick < bt) {
                    best = Some((tick, key));
                }
            }
        }
        for &(slot, tick, _) in &self.overflow {
            let key = (slot & 0x7F) as u8;
            if best.is_none_or(|(bt, _)| tick < bt) {
                best = Some((tick, key));
            }
        }
        best
    }
}

/// 关掉一个已开启的音符 (后开先关，$O(1)$ 通道×音高桶索引)。
fn close_note(
    open: &mut OpenNoteTable,
    notes: &mut Vec<ParsedNote>,
    track: usize,
    channel: u8,
    key: u8,
    tick: u64,
) -> Result<(), MidiError> {
    let Some((start_tick, velocity)) = open.pop(channel, key) else {
        return Err(MidiError::UnmatchedNoteOff { tick, key });
    };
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
#[must_use]
pub fn track_from_notes(
    name: impl Into<String>,
    channel: u8,
    notes: &[MidiNote],
) -> MidiExportTrack {
    MidiExportTrack {
        name: name.into(),
        program: None,
        channel,
        notes: notes.to_vec(),
        control_changes: Vec::new(),
        bend_range_semitones: 2,
    }
}

/// 解析一个 26 字符 ULID 文本（测试与工具用）。
pub fn entity_id(text: &str) -> Result<EntityId, MidiError> {
    EntityId::from_str(text).map_err(|error| MidiError::Decode(error.to_string()))
}
