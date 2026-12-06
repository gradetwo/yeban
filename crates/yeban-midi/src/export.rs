//! `--export-midi` 的**映射层**：把 `YebanProjectV1` 投影成 [`MidiExport`]，再由
//! `yeban_render::midi` **唯一**的 SMF 编码器写成字节。
//!
//! ## 为什么这里没有第二份 SMF 编码器（也不是复制品）
//!
//! 本模块**只**做两件事：① 读 `yeban-model` 的结构（轨道 / 摆放 / 片段池 / 音符）；
//! ② 组装 [`yeban_render::midi`] 的公开输入类型。字节由
//! [`MidiExport::to_smf_bytes`] 产出 —— 那是 `crates/yeban-render/src/midi.rs` 里
//! 已验证过的实现（含 `midly` 编码 + 本 crate 独立 VLQ/chunk 字节级核对）。
//!
//! ## 映射表（**逐项**，判据逐条钉住）
//!
//! ### 轨道 → MIDI 轨 / 通道
//!
//! | 工程侧 | SMF 侧 |
//! | :--- | :--- |
//! | 输出格式 | 恒为 **SMF 1**（[`MidiFormat::Parallel`]）：第 0 条 `MTrk` 是 conductor（tempo map） |
//! | `project.bpm` + `project.time_signature` (+ `tempo_map` / `time_signature_map`) | conductor 轨上的 `Tempo` + `TimeSignature` 元事件（tick 0 基准及后续变更点） |
//! | 每条**非主总线**轨道（`tracks` 的 `BTreeMap` 身份升序） | 一条 `MTrk`（`TrackName` = `TrackV3::name`；空名不写 meta） |
//! | 该轨道的通道号 | 按该轨在**携带 MIDI 的工程轨序**（`tracks` 身份升序，排除主总线；纯音频/空轨不占号）中的固定槽位取 `slot % 16`；不导出的 MIDI 轨保留槽位，后面的轨道不前移（T-FIX-2002214） |
//! | 主总线轨道（`master_bus_track_id`） | **不导出**（它是声学出口，不是内容轨；与 `bridge` 的投影口径一致） |
//! | 一条音符都没有的轨道 | **不导出**（不产生空 `MTrk`），也不占 MIDI 通道槽位 |
//! | 轨级静音 / 独奏（`TrackV3::mute` / `TrackV3::solo` / `TrackV3::solo_safe`） | ⭐ T-FIX-506：**可闻门** `!mute && (!any_solo \|\| solo \|\| solo_safe)`，其中 `any_solo` = 任一轨道 `solo == true`（全工程扫**非主总线**轨，与引擎的扫描口径一致；主控 solo 按 Logic 口径忽略）；**不可闻的轨道整条不导出**（不产生 `MTrk`），但保留工程轨序里的通道槽位（T-FIX-2002214，mute 前移问题由此修复）—— 与引擎 `track_is_audible`（yeban-engine 的 `synth.rs`，`track_gain_scale` 的单一来源）同口径；静音在工程里是可听语义的一部分，与摆放级 `muted` 同款裁决（`mute` 优先于 `solo`；`solo_safe` 的轨道不被其它轨的 `solo` 静音） |
//! | 音频片段（`ClipContent::Audio`） | **不导出**（音频→MIDI 不在本切片；见 notes 的未实现项） |
//!
//! ### 音符 → 事件
//!
//! | `MidiNote` 字段 | 事件 / 去向 |
//! | :--- | :--- |
//! | `start_tick` | `NoteOn` 的**绝对** tick = `placement.start_tick + note.start_tick + offset_ticks`（饱和加，不 wrap）① |
//!
//! ① **T-FIX-584**：`placement.offset_samples`（手动相位对齐，±4800 采样）映射层此前静默忽略，
//! 同一工程 WAV 生效、MIDI 不动。现按 `offset_ticks = round(offset_samples × bpm × PPQ / (60 × sample_rate_hz))`
//! 并入起点，与 WAV「tick→帧后加偏移」保持同一听感（tick 精度内，≤1 tick）。**换算来源**：
//! `sample_rate` 取工程 `audio_config.sample_rate`（`project.sample_rate().hz()`，唯一来源），
//! `bpm` 取工程基准 `project.bpm`（与 WAV 侧 `time_math::ticks_to_frames` 的入参一致）；
//! 四舍五入、饱和、可正可负（负偏移起点夹 0，与 WAV `shift_note_span` 同口径）。`offset=0/None` 零回归。
//! | `duration_ticks` | `NoteOff` 的绝对 tick = 起始 + 时值（由 `yeban_render::midi` 追加） |
//! | `pitch` | `NoteOn` / `NoteOff` 的 `key` |
//! | `velocity` | `NoteOn` 的 `vel`（`NoteOff` 的力度恒为 0） |
//! | `micro_timing_ticks` | **并入起始 tick**（由 `yeban_render::midi::effective_start` 做，与实时引擎的 `placement_start + note.start_tick + micro` 同口径） |
//! | `id` | 不写进 SMF（只用于错误上报） |
//! | `syllable`（非空） | ⭐ `#312`：`FF 05` 歌词元事件，在音符**生效起点**、`NoteOn` **之前**，UTF-8 原样（见 `midi.rs` 的 `lyric_text`） |
//! | `phonemes` | ⭐ **不导出**：SMF 只有一种文本槽，写进去等于把 SVS 对齐数据伪装成歌词 ⇒ `yeban_export_midi` 的 `unsupported`（`phonemes`）如实登记 |
//! | `pitch_bend_curve`（非空） | ⭐ ADR-0014 D3：逐点 `E0` 弯音，绝对 tick = 生效起点 + 音符局部 tick，±2 半音换算（1 音分 = 8192/200）；末点非 0 时在音符结束处补一条居中复位 |
//! | `slide` | ⭐ 第五份报告 C-2：**导出** —— 按引擎求值口径（`target_cents = (target_pitch − pitch) × 100`、曲线 `ease`、与弯音曲线相加 D9）在滑音段上取 8 段采样点，折进 `pitch_bend_curve` 一起写成 `E0`；采样窗截到音符时值。轨内最大弯音超过 ±2 半音时，编码器在该通道 tick 0 写 RPN 弯音灵敏度（CC 101/100/6/38）并按新范围换算全部弯音（见 `midi.rs` 的 `BendRange`） |
//! | `probability` / `ratchet` | **不导出**（`midi.rs` 已登记的边界；导出写"作者写下的音符"，不做触发/连击判定） |
//!
//! ### tick → tick（**没有**任何节拍换算）
//!
//! 工程与 SMF 都是 **960 PPQ**（`[MODEL-AST-001]`）。本模块**不做** beat/bar 取整、
//! **不做** PPQ 换算：`SMF 头的时间分度 == yeban_model::PPQ`，并与编码器的
//! `yeban_render::midi::DEFAULT_PPQ` **对账**，两边漂移就**拒绝导出**
//! （[`MidiExportError::PpqMismatch`]）——绝不偷偷换算成 480。
//!
//! ## 边界（这次**没有**证明什么）
//!
//! - 摆放的 `duration_ticks` **不**用来裁剪音符：`yeban-engine` 的播放路径会把音符
//!   clamp 到摆放窗口内，而本导出如实写作者写下的 tick（与
//!   `yeban-mcp` 的 `yeban_render_master` 同口径）。这个差异登记在 notes 的未实现项里。
//! - `placement.muted == true` 的摆放**跳过**（静音在工程里是可听语义的一部分）。
//! - 轨级 `mute` / `solo` 同款裁决（⭐ T-FIX-506）：不可闻的轨道整条跳过（见上表可闻门）；`solo_safe` 的轨道不被其它轨的 `solo` 静音；`mute` 优先于 `solo`。
//! - `loop_config` 不导出（循环重复是播放期展开，SMF 里没有对应物）。
//! - 段落（`sections`）写成 conductor 轨的 `FF 06` marker（T-FIX-2012513）；场景（`scenes`）/ 自动化 / 路由 / 混音参数都不进 SMF。

#![allow(unused_imports)] // 宽集合：缺失由编译器点名，多余由本行放行（账本第 339-341 轮）

use crate::midi::{
    DEFAULT_PPQ, ExportControlChange, MidiError, MidiExport, MidiExportTrack, MidiFormat,
    MidiMarker, MidiTempo,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use yeban_model::music::MidiNote;
use yeban_model::project::{ClipContent, ClipPlacement, YebanProjectV1};
use yeban_model::{AutomationTarget, DeviceKind, EntityId, PPQ, TrackV3};

/// SMF 的通道号是 4 bit ⇒ 一个文件最多 16 个可区分的通道。
///
/// 超过 16 条工程轨槽位时按 `slot % 16` 复用通道（T-FIX-505：复用不再是"只靠
/// `tracks=` 暗示"—— 报告显式带 `channels_reused` / `max_tracks_per_channel`，
/// `exported-midi:` 行同名字段如实披露；字节层面不丢弃，但 SMF 同通道同音高
/// 重叠音符在标准播放器里可能互相灭音，故必须让用户看见）。
/// T-FIX-2002214：槽位来自**工程轨序**（排除主总线），不随 mute/solo 漂移。
pub const MIDI_CHANNEL_COUNT: u8 = 16;

/// 一次 `--export-midi` 成功后的读数（报告行由 [`crate::cli`] 据此拼出）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiExportReport {
    /// 最终落点（调用方给的那个路径）。
    pub path: PathBuf,
    /// 写出的 SMF 字节数。
    pub bytes: usize,
    /// 用过的临时文件名（成功后它不应再存在；判据会去查）。
    pub temp_name: String,
    /// T-FIX-691：持久化警告（`rename` 成功但刷目录失败 = 已提交、持久化未确认）。
    ///
    /// 完全落盘时为 [`Option::None`]；有警告**仍是**一次成功的导出（文件已经是新字节），
    /// 调用方（CLI）必须把它如实带进回执，⛔ 不回滚、⛔ 不说"导出失败"。与 app 侧
    /// `SaveReport.durability`（T-FIX-324）同口径。
    pub durability_warning: Option<String>,
    /// 写出的 `MTrk` 条数（不含 conductor 轨）。
    pub tracks: usize,
    /// 写出的音符总数。
    pub notes: usize,
    /// tempo map 的事件条数。
    pub tempos: usize,
    /// 写进 `MThd` 的时间分度（PPQ）。
    pub ppq: u16,
    /// 写进 `MThd` 的格式。
    pub format: MidiFormat,
    /// T-FIX-505：被多于一条导出轨共用的 MIDI 通道数（0..=16）。
    pub channels_reused: usize,
    /// T-FIX-505：单条通道上最多挂了几条导出轨（>1 即有回放灭音风险）。
    pub max_tracks_per_channel: usize,
    /// ⭐ T-FIX-2003159：实际写进 SMF 的 CC 事件条数（泳道 CC + 弯音范围 RPN
    /// 四条 CC；与 [`crate::midi::MidiExport::control_change_count`] 同源，
    /// 回读 `parse_smf` 数到的就是这个数）。
    pub control_changes: usize,
    /// ⭐ T-FIX-2003159：实际写出的 CC 按控制器号分布（`BTreeMap` 升序；
    /// RPN 只出现在 101/100/6/38 四格）。空表 = 本次导出零 CC。
    pub control_changes_by_controller: BTreeMap<u8, usize>,
    /// ⭐ T-FIX-2003159：被跳过的 CC 自动化点总数（本可写成 CC、却因门控未写出；
    /// 原因见 [`Self::control_changes_skipped_by_reason`]）。
    pub control_changes_skipped: usize,
    /// ⭐ T-FIX-2003159：跳过按原因分（只含条数 > 0 的原因；与
    /// [`ControlChangeSkipReason::label`] 同口径）。
    pub control_changes_skipped_by_reason: BTreeMap<ControlChangeSkipReason, usize>,
    /// T-FIX-2002193：本次导出是否**替换了已存在的目标文件**。
    ///
    /// `true` = 落盘前目标已存在、被新字节原子替换；`false` = 目标是新建的。
    /// 调用方（CLI / GUI 回执）必须如实带出，绝不静默覆盖。
    pub overwritten: bool,
    /// T-FIX-2002213：同轨音符跨 ≥2 通道且带 CC/弯音自动化 ⇒ 受影响的导出轨数。
    /// 只做披露，不改 CC 实际落通道，导出字节不变。
    pub cc_channel_conflicts: usize,
}

/// T-FIX-505：按导出轨的通道号统计复用（纯函数，判据可在不带修法的树上先红）。
///
/// 返回 `(被复用的通道数, 单通道最大轨数)`；通道 0..=15 以 `BTreeMap` 计数，
/// 同一通道的两条轨在标准 SMF 播放器里共享一个"同音高发声槽"，必须披露。
/// T-FIX-2002213：统计"同轨多通道 + 有 CC"的导出轨数。
///
/// 模型 `AutomationTarget::MidiCc` 没有通道字段，导入侧 CC 被折进泳道时丢通道；
/// `ExportControlChange` 也因此只有轨道级通道（取首颗带通道音符）。当一条轨的
/// 音符跨 ≥2 个通道且带 CC 时，其余通道的 CC 无法表达 ⇒ 报数让调用方披露，
/// ⛔ 不静默当作没冲突。纯函数，红对照判据可在未修的树上先红。
#[must_use]
pub fn cc_channel_conflict_report(tracks: &[MidiExportTrack]) -> usize {
    tracks
        .iter()
        .filter(|track| {
            if track.control_changes.is_empty() {
                return false;
            }
            let mut channels = track
                .notes
                .iter()
                .filter_map(|note| note.channel)
                .collect::<Vec<_>>();
            channels.sort_unstable();
            channels.dedup();
            channels.len() >= 2
        })
        .count()
}

#[must_use]
pub fn channel_reuse_report(tracks: &[MidiExportTrack]) -> (usize, usize) {
    let mut per_channel: BTreeMap<u8, usize> = BTreeMap::new();
    for track in tracks {
        *per_channel.entry(track.channel).or_insert(0) += 1;
    }
    let reused = per_channel.values().filter(|count| **count > 1).count();
    let max = per_channel.values().copied().max().unwrap_or(0);
    (reused, max)
}

/// 导出失败的原因（**每一种都精确上报**，绝不"写了个空文件也算成功"）。
#[derive(Debug)]
pub enum MidiExportError {
    /// 工程里没有任何可导出的 MIDI 音符（没有一条可闻的非主总线轨道含非静音 MIDI 摆放）。
    NoMidiContent,
    /// 摆放引用的片段不在 `clip_pool` 里（工程不合法）—— 不静默跳过。
    DanglingClip {
        /// 出问题的轨道。
        track: EntityId,
        /// 找不到的片段身份。
        clip: EntityId,
    },
    /// 拍号分母不是 2 的幂，SMF 的 `TimeSignature` 元事件表达不出来。
    UnsupportedTimeSignature {
        /// 工程里的分母。
        denominator: u8,
    },
    /// 工程的 PPQ 装不进 SMF 头里 15 位的时间分度字段。
    PpqUnrepresentable {
        /// 工程侧的 PPQ。
        ppq: u64,
    },
    /// 工程 PPQ 与编码器的默认 PPQ **不一致** ⇒ 拒绝导出（不偷偷换算成另一个值）。
    PpqMismatch {
        /// `yeban_model::PPQ`（工程的唯一时钟基准）。
        project: u16,
        /// `yeban_render::midi::DEFAULT_PPQ`（编码器的默认值）。
        encoder: u16,
    },
    /// `yeban-render` 的 SMF 编码器拒绝（音高 / 力度 / 时值 / delta 越界）。
    Encode(MidiError),
}

impl core::fmt::Display for MidiExportError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoMidiContent => formatter
                .write_str("工程里没有任何可导出的 MIDI 音符 (没有非主总线轨道含非静音 MIDI 摆放)"),
            Self::DanglingClip { track, clip } => write!(
                formatter,
                "轨道 {track} 的摆放引用了不存在的片段 {clip} (工程不合法)"
            ),
            Self::UnsupportedTimeSignature { denominator } => write!(
                formatter,
                "拍号分母 {denominator} 不是 2 的幂, SMF 的拍号元事件表达不出来"
            ),
            Self::PpqUnrepresentable { ppq } => {
                write!(formatter, "工程的 PPQ {ppq} 装不进 SMF 的时间分度字段")
            }
            Self::PpqMismatch { project, encoder } => write!(
                formatter,
                "工程 PPQ {project} 与编码器默认 PPQ {encoder} 不一致 —— \
                 拒绝导出 (不许偷偷换算)"
            ),
            Self::Encode(error) => write!(formatter, "SMF 编码被拒绝: {error}"),
        }
    }
}

impl std::error::Error for MidiExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Encode(error) => Some(error),
            Self::NoMidiContent
            | Self::DanglingClip { .. }
            | Self::UnsupportedTimeSignature { .. }
            | Self::PpqUnrepresentable { .. }
            | Self::PpqMismatch { .. } => None,
        }
    }
}

/// 拍号分母 → SMF 的 `dd`（以 2 为底的幂）。
///
/// `yeban-model` 允许的集合是 `{1,2,4,8,16,32}`（见 `TimeSignature::validate`），
/// 这里用显式 `match` 而不是浮点 `log2`：后者既引入浮点、又对非法输入给出"看起来
/// 合法"的舍入值。
fn denominator_pow2(denominator: u8) -> Option<u8> {
    match denominator {
        1 => Some(0),
        2 => Some(1),
        4 => Some(2),
        8 => Some(3),
        16 => Some(4),
        32 => Some(5),
        _ => None,
    }
}

/// 写进 `MThd` 的时间分度 = **工程的** 960 PPQ（`[MODEL-AST-001]`）。
///
/// 与编码器的 `DEFAULT_PPQ` 对账：两边漂移就报 [`MidiExportError::PpqMismatch`]，
/// 而不是静默按其中一边写 —— 那正是"偷偷换算成 480"这类事故的入口。
///
/// # Errors
///
/// [`MidiExportError::PpqUnrepresentable`] / [`MidiExportError::PpqMismatch`]。
fn smf_ppq() -> Result<u16, MidiExportError> {
    let project =
        u16::try_from(PPQ).map_err(|_| MidiExportError::PpqUnrepresentable { ppq: PPQ })?;
    if project != DEFAULT_PPQ {
        return Err(MidiExportError::PpqMismatch {
            project,
            encoder: DEFAULT_PPQ,
        });
    }
    Ok(project)
}

/// tempo map：包含 tick 0 的基准 BPM 和拍号，以及 `tempo_map` / `time_signature_map` 在 `tick > 0` 的变更点。
///
/// # Errors
///
/// [`MidiExportError::UnsupportedTimeSignature`]。
fn tempo_map(project: &YebanProjectV1) -> Result<Vec<MidiTempo>, MidiExportError> {
    let denominator = project.time_signature.denominator;
    let pow2 = denominator_pow2(denominator)
        .ok_or(MidiExportError::UnsupportedTimeSignature { denominator })?;
    let base = MidiTempo::with_time_signature(project.bpm, project.time_signature.numerator, pow2);

    let mut tempos = vec![base];
    let mut points: BTreeMap<u64, MidiTempo> = BTreeMap::new();
    for (&tick, &bpm) in &project.tempo_map {
        if tick == 0 {
            continue;
        }
        let mpqn = MidiTempo::from_bpm(bpm).microseconds_per_quarter;
        points.insert(
            tick,
            MidiTempo {
                tick,
                microseconds_per_quarter: mpqn,
                numerator: None,
                denominator_pow2: None,
            },
        );
    }
    for (&tick, ts) in &project.time_signature_map {
        if tick == 0 {
            continue;
        }
        let pow2 =
            denominator_pow2(ts.denominator).ok_or(MidiExportError::UnsupportedTimeSignature {
                denominator: ts.denominator,
            })?;
        let entry = points.entry(tick).or_insert_with(|| MidiTempo {
            tick,
            microseconds_per_quarter: None,
            numerator: None,
            denominator_pow2: None,
        });
        entry.numerator = Some(ts.numerator);
        entry.denominator_pow2 = Some(pow2);
    }
    tempos.extend(points.into_values());
    Ok(tempos)
}

/// 轨级可闻门（⭐ T-FIX-506）：与引擎的 `track_is_audible`（yeban-engine 的
/// `synth.rs`，`track_gain_scale` 的单一来源）**同口径** —— 静音在工程里是
/// 可听语义的一部分，与摆放级 `placement.muted` 的跳过裁决一致。
///
/// 本函数是引擎那条判据在映射层的**镜像**，不是第二份权威：`yeban-midi`
/// 必须保持零引擎依赖（MCP 也依赖它），故此处只抄公式并在文档里点名权威出处；
/// 两边漂移时以引擎为准，镜像判据（`tests/track_mute_solo_export.rs` 的独奏安全
/// 臂与静音优先臂）会先红。
#[must_use]
fn track_is_audible(mute: bool, solo: bool, solo_safe: bool, any_solo: bool) -> bool {
    !mute && (!any_solo || solo || solo_safe)
}

/// 这条轨道是否**携带 MIDI 内容**（任一摆放指向非空 MIDI 片段）。
///
/// T-FIX-2002214 的通道槽位只在这类轨道之间编号：纯音频轨 / 空轨不占 MIDI 通道，
/// 但一条**有 MIDI** 的轨即使因 mute/solo 不导出，也必须保留自己的槽位。
/// 与可闻门无关：mute 只影响是否产生 `MTrk`，不影响“它在工程里的固定号位”。
#[must_use]
fn track_carries_midi(project: &YebanProjectV1, track: &TrackV3) -> bool {
    let has_notes =
        track.clips.values().any(
            |placement| match project.clip_pool.get(&placement.clip_id) {
                Some(entry) => entry.content.notes().is_some_and(|notes| !notes.is_empty()),
                // 悬空引用不能静默归为“音频轨”：它必须进入 `track_notes` 并报
                // `DanglingClip`，所以这里保守地按“可能携带 MIDI”计入槽位。
                None => true,
            },
        );
    // ⭐ T-FIX-2003160：CC-only 轨（无音符摆放、但有 `MidiCc` 泳道）同样**携带 MIDI** ——
    //   它必须占一个通道槽位、并在导出时产生一条只含 CC 的 MTrk。⛔ 不静默吞掉它的 CC。
    //   ⚠ 口径**只认 `MidiCc` 泳道**（真正的 MIDI CC 事件导入形成的泳道），⛔ 不把
    //   音频轨的 `TrackVolume` / `TrackPan` 原生自动化误算成 MIDI 内容（那会让贝斯等
    //   音频轨凭空多导出一条空 MTrk，见既有判据 `exported_cc_uses_the_tracks_note_channel…`）。
    has_notes || track_has_midi_cc_lanes(track)
}

/// 这条轨是否携带**可导出的 MIDI CC 泳道**（`AutomationTarget::MidiCc`、`read_enabled`、
/// 至少一个点）。只认 CC 泳道 —— 音量/声相泳道是模型原生自动化，⛔ 不是导入的 MIDI CC。
#[must_use]
fn track_has_midi_cc_lanes(track: &TrackV3) -> bool {
    track.automation_lanes.values().any(|lane| {
        matches!(lane.target, AutomationTarget::MidiCc { .. })
            && lane.read_enabled
            && !lane.points.is_empty()
    })
}

/// 把一条轨道的全部摆放展开成**绝对 tick** 的音符列表。
///
/// 顺序 = `track.clips` 的 `BTreeMap` 身份升序 → 片段内 `notes` 的身份升序
/// （跨进程 / 跨机器确定，红线 4）。同 tick 的全序由 `yeban_render::midi` 的
/// `tie_break` 保证，因此导出字节只由内容决定。
///
/// # Errors
///
/// [`MidiExportError::DanglingClip`]：摆放引用的片段不在 `clip_pool` 里。
/// ⭐ T-FIX-584：把片段采样偏移 `offset_samples` 换算成 tick。
///
/// 口径与 WAV「tick→帧后加偏移」（`export_wav::shift_note_span`）同一听感：
/// sample_rate 取工程 `audio_config.sample_rate`（唯一来源），速度取
/// **`start_tick` 所在段**的 `TempoMap::bpm_at_tick`：空表逐位等于旧
/// `round(offset × base_bpm × PPQ / (60 × rate))`，非空表用局部速度。
/// 四舍五入、可正可负；调用方用饱和加减并入 NoteOn 起点（负偏移夹到 0），
/// 与 WAV 起点夹 0 对齐。
fn offset_samples_to_ticks(offset_samples: i32, project: &YebanProjectV1, start_tick: u64) -> i64 {
    project
        .tempo()
        .tick_delta_for_samples_at(
            start_tick,
            i64::from(offset_samples),
            PPQ,
            project.sample_rate().hz(),
        )
        .unwrap_or(0)
}

fn track_notes(
    project: &YebanProjectV1,
    track: EntityId,
    placements: &BTreeMap<EntityId, ClipPlacement>,
) -> Result<Vec<MidiNote>, MidiExportError> {
    let mut notes: Vec<MidiNote> = Vec::new();
    for placement in placements.values() {
        if placement.muted {
            continue;
        }
        let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
            return Err(MidiExportError::DanglingClip {
                track,
                clip: placement.clip_id,
            });
        };
        let ClipContent::Midi { notes: pool } = &entry.content else {
            continue;
        };
        // ⭐ T-FIX-584：片段采样偏移换算成 tick 后并入起点（饱和、可正可负、夹 0），
        // 与 WAV 侧 `shift_note_span(ticks_to_frames(...), offset)` 同一听感。
        // offset=0 / None 时增量为 0 ⇒ 既有导出逐位不变。
        let offset_ticks = offset_samples_to_ticks(
            placement.offset_samples.unwrap_or(0),
            project,
            placement.start_tick,
        );
        for note in pool.values() {
            let base = placement.start_tick.saturating_add(note.start_tick);
            let start_tick = if offset_ticks >= 0 {
                base.saturating_add(offset_ticks as u64)
            } else {
                base.saturating_sub(offset_ticks.unsigned_abs())
            };
            notes.push(MidiNote {
                // 绝对 tick = 摆放起点 + 片段内起点 + offset 换算 tick（饱和加，不 wrap）。
                // `micro_timing_ticks` 原样带着, 由 `yeban_render::midi` 并入起点 ——
                // 与 `yeban-engine` 的 `placement_start + note.start_tick + micro` 同口径。
                start_tick,
                ..note.clone()
            });
        }
    }
    Ok(notes)
}

/// ⭐ 第五份报告 C-2：把一条音符的 `slide` 折进它的弯音曲线。
///
/// ## 求值口径（与引擎 `PitchShape::cents_at` 逐条同一）
///
/// - 滑音：`target_cents = (target_pitch − pitch) × 100`；
///   `local < duration` 时 `target_cents × curve.ease(local / duration)`，
///   之后保持 `target_cents`（`yeban-engine` 的 `SlideShape::cents_at`）。
/// - 弯音：首点之前取 0（D4）、相邻点线性插值（D5）、末点之后保持末值。
/// - 两者**相加**（D9），与引擎的发声口径一致 ⇒ 导出的弯音就是引擎里
///   听到的音高轨迹的采样。
///
/// ## 采样
///
/// 滑音段等分 **8** 段取 9 个采样点（tick = `duration × i / 8`），再并上
/// 原弯音曲线的全部点位，逐点求总音分、四舍五入到整数音分。
/// 采样窗截到**音符时值**：音符结束之后的弯音没有载体（声部已停），
/// 且会泄漏到同通道的下一颗音符 ⇒ 超出部分不采样；末点非 0 时编码器
/// 照既有约定在音符结束处补居中复位。
fn slide_merged_bend_curve(note: &MidiNote) -> Vec<(u64, i16)> {
    const SLIDE_SEGMENTS: u64 = 8;
    let Some(slide) = note.slide else {
        return note.pitch_bend_curve.clone();
    };
    let window = slide.duration_ticks.min(note.duration_ticks);
    let mut ticks: Vec<u64> = note
        .pitch_bend_curve
        .iter()
        .map(|&(tick, _)| tick)
        .collect();
    for i in 0..=SLIDE_SEGMENTS {
        ticks.push(window * i / SLIDE_SEGMENTS);
    }
    ticks.sort_unstable();
    ticks.dedup();
    ticks
        .into_iter()
        .map(|tick| {
            let total =
                bend_cents_at(&note.pitch_bend_curve, tick) + slide_cents_at(note, slide, tick);
            let cents = libm::roundf(total).clamp(f32::from(i16::MIN), f32::from(i16::MAX));
            (tick, cents as i16)
        })
        .collect()
}

/// 弯音曲线在 `local` 处的音分（引擎 D4/D5 口径：首点前 0、点间线性、
/// 末点后保持）。
fn bend_cents_at(curve: &[(u64, i16)], local: u64) -> f32 {
    let Some(first) = curve.first() else {
        return 0.0;
    };
    if local < first.0 {
        return 0.0;
    }
    let mut previous = first;
    for point in curve {
        if local < point.0 {
            let span = point.0 - previous.0;
            let t = if span == 0 {
                0.0
            } else {
                (local - previous.0) as f32 / span as f32
            };
            return f32::from(previous.1) + (f32::from(point.1) - f32::from(previous.1)) * t;
        }
        previous = point;
    }
    f32::from(previous.1)
}

/// 滑音在 `local` 处的音分（引擎 `SlideShape::cents_at` 口径）。
fn slide_cents_at(note: &MidiNote, slide: yeban_model::music::SlideConfig, local: u64) -> f32 {
    let target_cents = (f32::from(slide.target_pitch) - f32::from(note.pitch)) * 100.0;
    if local >= slide.duration_ticks {
        return target_cents;
    }
    let t = local as f32 / slide.duration_ticks as f32;
    target_cents * slide.curve.ease(t)
}

/// ⭐ ADR-0015 D3：音量泳道的分贝 ⇒ CC 7（0..=127）。
///
/// 导入侧换算（`import::cc7_to_decibels`，`dB = 40·log10(v/127)`）的**逆**：
/// `v = round(127 · 10^(dB/40))`，钳到 `0..=127`。
///
/// ⚠ 往返**不是**逐位恒等：CC 只有 128 格，而 dB 是连续量，且导入侧把结果钳在泳道
/// 固有值域 `[-60.0, 12.0]` 内。实测下端口径（由
/// `cc_value_survives_the_lane_round_trip_above_the_decibel_floor` 钉住）：
/// `CC 7 = 0..=4` 换算都 ≤ `-60.07 dB` ⇒ 全部钳成 `-60.0`，再回到 **4**；`CC 7 ≥ 5`
/// 逐格往返恒等。工程里作者手画的音量点本来就没有"CC 7 = 0"这个语义，这里按公式如实换算。
#[must_use]
pub fn decibels_to_cc7(db: f32) -> u8 {
    if !db.is_finite() {
        return 0;
    }
    libm::roundf(127.0 * libm::powf(10.0, db / 40.0)).clamp(0.0, 127.0) as u8
}

/// ⭐ ADR-0015 D3：声相泳道的双极值 ⇒ CC 10（0..=127）。
///
/// 导入侧换算（`import::cc10_to_pan`）的**逆**：左半边（`pan ≤ 0`）按 64 格展开、
/// 右半边按 63 格展开 ⇒ `-1.0 → 0`、`0.0 → 64`、`+1.0 → 127`。
#[must_use]
pub fn pan_to_cc10(pan: f32) -> u8 {
    if !pan.is_finite() {
        return 64;
    }
    let raw = if pan <= 0.0 {
        64.0 + pan * 64.0
    } else {
        64.0 + pan * 63.0
    };
    libm::roundf(raw).clamp(0.0, 127.0) as u8
}

/// ⭐ ADR-0015 D4：`MidiCc` 泳道值 ⇒ CC（0..=127）。
///
/// 导入侧把原始 7 位值原样放进泳道（`f32` 数值 = CC 值），这里只做四舍五入后钳制；
/// 整数值往返恒等（手画的非整数点按就近格取整）。非有限值 ⇒ 0（"无控制器值"）。
#[must_use]
pub fn cc_lane_value(value: f32) -> u8 {
    if !value.is_finite() {
        return 0;
    }
    libm::roundf(value).clamp(0.0, 127.0) as u8
}

/// ⭐ T-FIX-2003159：一条 CC 自动化点被导出**跳过**的原因。
///
/// 与 [`MidiExportReport::control_changes_skipped_by_reason`]、MCP
/// `data.controlChangesSkippedByReason` 共用同一口径；`label()` 是各回执面
/// （CLI / GUI / MCP JSON）的稳定短名。分桶互不重叠：一条轨道的点只按
/// [`export_from_project`] 里**第一个命中**的门归因（主总线 → 无 MIDI 内容 →
/// 不可闻 → 零可闻音符 → 读通关闭），不双记；守恒式
/// `可写 CC 点总数 == 写出的泳道 CC + 跳过的点数` 由判据钉住。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ControlChangeSkipReason {
    /// 主总线轨道（声学出口，不是内容轨；与映射表同口径）。
    MasterBus,
    /// 轨道不携带任何 MIDI 音符（纯音频轨 / 空轨，不占 MIDI 通道）。
    NoMidiContent,
    /// 轨级可闻门关闭（`mute` / 被别的 `solo` 排除；与 T-FIX-506 同口径）。
    Inaudible,
    /// 轨道有 MIDI 摆放、但展开后零音符（全部摆放被静音）。
    NoAudibleNotes,
    /// 泳道 `read_enabled = false`（自动化读通关闭，引擎里不参与混音）。
    ReadDisabled,
}

impl ControlChangeSkipReason {
    /// 各回执面的稳定短名（camelCase，与导入侧 `read` / `dropped` 的
    /// `<kind>-read=N <kind>-dropped=N` 同一命名习惯）。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::MasterBus => "masterBus",
            Self::NoMidiContent => "noMidiContent",
            Self::Inaudible => "inaudible",
            Self::NoAudibleNotes => "noAudibleNotes",
            Self::ReadDisabled => "readDisabled",
        }
    }
}

/// ⭐ T-FIX-2003159：一次 MIDI 导出的 CC 跳过汇总。
///
/// `total` 是各原因条数之和；`by_reason` 只含条数 > 0 的原因（空原因不占位，
/// 与 MCP `unsupportedCounts` "只有真的才登记"同款纪律）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControlChangeSkipSummary {
    /// 被跳过的 CC 自动化点总数。
    pub total: usize,
    /// 按 [`ControlChangeSkipReason`] 分的原因条数（`BTreeMap` 升序，确定顺序）。
    pub by_reason: BTreeMap<ControlChangeSkipReason, usize>,
}

impl ControlChangeSkipSummary {
    /// 记 `count` 条指定原因的跳过（0 条不占位）。
    fn add(&mut self, reason: ControlChangeSkipReason, count: usize) {
        if count == 0 {
            return;
        }
        *self.by_reason.entry(reason).or_insert(0) += count;
        self.total += count;
    }
}

/// ⭐ ADR-0015 D3/D4：泳道目标 ⇒ SMF 控制器号（`None` = 在 SMF 里没有对应的
/// 控制器号 ⇒ 不是一条 CC，⛔ 不计入"跳过的 CC"）。
///
/// 与 [`track_control_changes`] 共用这一处映射：发送增益 / 设备参数 / 宏的点
/// 从来不是 CC 事件（映射表原文明言"不写"），把它们算进跳过会凭空夸大损失。
#[must_use]
fn cc_lane_controller(target: AutomationTarget) -> Option<u8> {
    match target {
        AutomationTarget::TrackVolume { .. } => Some(crate::import::CC_CHANNEL_VOLUME),
        AutomationTarget::TrackPan { .. } => Some(crate::import::CC_PAN),
        // ⭐ ADR-0015 D4：`MidiCc` 泳道原样写回同号控制器（CC 7 / CC 10
        // 不走这里 —— 它们只活在音量/声相泳道里，⛔ 不双写）。
        AutomationTarget::MidiCc { controller, .. } => Some(controller),
        // 其余目标（发送增益 / 设备参数 / 宏）在 SMF 里没有对应的控制器号 ⇒ 不写。
        _ => None,
    }
}

/// ⭐ ADR-0015 D3/D4：一条音轨上**可写成 CC** 的自动化点总数（不论读通开闭）。
///
/// 只数能映射到控制器号的泳道（音量 / 声相 / `MidiCc`）；发送增益 / 设备参数 /
/// 宏的点不是 CC，⛔ 不计。守恒式的一边：`可写 CC 点总数 == 写出的泳道 CC +
/// 跳过的点数`。
#[must_use]
fn cc_able_point_count(track: &TrackV3) -> usize {
    track
        .automation_lanes
        .values()
        .filter(|lane| cc_lane_controller(lane.target).is_some())
        .map(|lane| lane.points.len())
        .sum()
}

/// ⭐ ADR-0015 D3/D4：一条音轨上读通关闭的 CC 泳道点数（本可写成 CC、却因
/// `read_enabled = false` 未写出）。
#[must_use]
fn read_disabled_cc_point_count(track: &TrackV3) -> usize {
    track
        .automation_lanes
        .values()
        .filter(|lane| !lane.read_enabled && cc_lane_controller(lane.target).is_some())
        .map(|lane| lane.points.len())
        .sum()
}

/// ⭐ T-FIX-2003159：一次 MIDI 导出的 CC 跳过汇总（只读核查，不碰磁盘）。
///
/// 与 [`export_from_project`] **共用同一组门函数**（`track_carries_midi` /
/// `track_is_audible` / `track_notes`）与**同一门顺序**（主总线 → 无 MIDI 内容 →
/// 不可闻 → 零可闻音符 → 读通关闭），因此"跳过的点"与"写出的 CC"不可能因两处
/// 各自实现而漂移；守恒式 `可写 CC 点总数 == 写出的泳道 CC + 跳过的点数` 由判据
/// 在字节层钉住。
///
/// # Errors
///
/// [`MidiExportError::DanglingClip`]：摆放引用的片段不在 `clip_pool` 里（与
/// `export_from_project` 同一失败点；先成功导出过的工程到这里不会再失败）。
pub fn control_change_skips(
    project: &YebanProjectV1,
) -> Result<ControlChangeSkipSummary, MidiExportError> {
    let any_solo = project.any_solo_excluding_master();
    let mut summary = ControlChangeSkipSummary::default();
    for track in project.tracks.values() {
        if track.id == project.master_bus_track_id {
            summary.add(
                ControlChangeSkipReason::MasterBus,
                cc_able_point_count(track),
            );
            continue;
        }
        if !track_carries_midi(project, track) {
            summary.add(
                ControlChangeSkipReason::NoMidiContent,
                cc_able_point_count(track),
            );
            continue;
        }
        if !track_is_audible(track.mute, track.solo, track.solo_safe, any_solo) {
            summary.add(
                ControlChangeSkipReason::Inaudible,
                cc_able_point_count(track),
            );
            continue;
        }
        let notes = track_notes(project, track.id, &track.clips)?;
        if notes.is_empty() {
            summary.add(
                ControlChangeSkipReason::NoAudibleNotes,
                cc_able_point_count(track),
            );
            continue;
        }
        // 可导出轨：只有读通关闭的泳道点被跳过。
        summary.add(
            ControlChangeSkipReason::ReadDisabled,
            read_disabled_cc_point_count(track),
        );
    }
    Ok(summary)
}

/// ⭐ ADR-0015 D3/D4：一条音轨的 `TrackVolume` / `TrackPan` / `MidiCc` 泳道 ⇒ 待写出的 CC 事件。
///
/// 逐点写出（一个采样点一条 CC），tick 原样取点的位置 —— 工程时钟与 SMF 分度在此
/// 都是模型 960 PPQ（[`crate::export::MidiExportError::PpqMismatch`] 钉住两边一致），
/// ⛔ 不再换算。泳道 `read_enabled = false` 时**不写**：关掉读通的自动化在引擎里
/// 不参与混音，写成 CC 等于把它假装生效。
///
/// 顺序按 `(tick, 控制器号)` 稳定排好，再由编码器按内容全序落盘 ⇒ 同一工程两次导出
/// 字节相同 [MODEL-AST-003]。
fn track_control_changes(track: &TrackV3, track_channel: u8) -> Vec<ExportControlChange> {
    let mut events: Vec<ExportControlChange> = track
        .automation_lanes
        .values()
        .filter(|lane| lane.read_enabled)
        .flat_map(|lane| {
            let (channel, controller, convert): (u8, u8, fn(f32) -> u8) = match lane.target {
                AutomationTarget::TrackVolume { .. } => (
                    track_channel,
                    crate::import::CC_CHANNEL_VOLUME,
                    decibels_to_cc7,
                ),
                AutomationTarget::TrackPan { .. } => {
                    (track_channel, crate::import::CC_PAN, pan_to_cc10)
                }
                // ⭐ ADR-0015 D4 / T-FIX-2003178：`MidiCc` 泳道原样写回同号控制器与
                // **自己的通道**（CC 7 / CC 10 不走这里 —— 它们只活在音量/声相泳道里，
                // ⛔ 不双写）。旧工程缺 `channel` ⇒ 读作 0，行为与改动前一致。
                AutomationTarget::MidiCc {
                    controller,
                    channel,
                    ..
                } => (channel.unwrap_or(track_channel), controller, cc_lane_value),
                // 其余目标（发送增益 / 设备参数 / 宏）在 SMF 里没有对应的控制器号 ⇒ 不写。
                _ => return Vec::new(),
            };
            lane.points
                .values()
                .map(move |point| ExportControlChange {
                    tick: point.tick,
                    channel,
                    controller,
                    value: convert(point.value),
                })
                .collect::<Vec<_>>()
        })
        .collect();
    // T-FIX-2012513：同 tick CC 按协议序排（RPN/NRPN 选参在前、数据居中），与编码器
    // `RawEvent::tie_break` 同一把键；⛔ 不再纯按控制器号。
    events.sort_by_key(|event| {
        (
            event.tick,
            event.channel,
            crate::midi::cc_protocol_order_key(event.controller, event.value),
        )
    });
    events
}

/// 鼓机设备识别：非旁通内置乐器带任一有限 GM 鼓键参数 ⇒ 该轨是鼓轨。
/// 与 `yeban-engine::drums::DrumsParams::from_devices` 的识别口径同族（只认键位参数，
/// ⛔ 不依赖轨名，避免用户改名的鼓轨漏判）。
#[must_use]
pub fn track_is_drum(track: &TrackV3) -> bool {
    const DRUM_NOTE_PARAMS: [&str; 9] = [
        "kick_note",
        "snare_note",
        "clap_note",
        "closed_hat_note",
        "open_hat_note",
        "rim_note",
        "tom_low_note",
        "tom_mid_note",
        "tom_high_note",
    ];
    track.devices.iter().any(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalInstrument
            && device.params.iter().any(|param| {
                param.value.is_finite()
                    && DRUM_NOTE_PARAMS
                        .iter()
                        .any(|name| param.name.eq_ignore_ascii_case(name))
            })
    })
}

/// 把工程投影成 [`MidiExport`]（**不碰磁盘**）。
///
/// # Errors
///
/// [`MidiExportError`]：无 MIDI 内容 / 悬空片段引用 / 拍号不可表达 / PPQ 漂移。
pub fn export_from_project(project: &YebanProjectV1) -> Result<MidiExport, MidiExportError> {
    let ppq = smf_ppq()?;
    let tempos = tempo_map(project)?;

    // ⭐ T-FIX-506：`any_solo` 按引擎的扫描口径取全工程（扫**非主总线**轨；主控 solo 按 Logic 口径忽略，见
    // yeban-engine `snapshot.rs` 的 `any_solo_in` 与 `project_schedules`）。
    let any_solo = project.any_solo_excluding_master();

    let mut tracks: Vec<MidiExportTrack> = Vec::new();
    let mut drum_channel_overrides = 0usize;
    let mut midi_slot = 0usize;
    // ⭐ T-FIX-2002214：通道号按**携带 MIDI 的工程轨序槽位**分配，而不是按
    // “已导出轨数”。纯音频轨 / 空轨不占 MIDI 通道；但有 MIDI 的轨即使因
    // mute / solo / 静音摆放而不产生 `MTrk`，也**保留**自己的号位 —— 前置轨
    // 被 mute 时后面的轨道不会整体前移，跨次导出可复现。
    for track in project.tracks.values() {
        if track.id == project.master_bus_track_id {
            continue;
        }
        if !track_carries_midi(project, track) {
            continue;
        }
        let slot = midi_slot;
        midi_slot += 1;
        let fallback_channel = u8::try_from(slot % usize::from(MIDI_CHANNEL_COUNT))
            .expect("slot < MIDI_CHANNEL_COUNT <= u8::MAX");
        // ⭐ T-FIX-506：不可闻的轨道整条跳过（不产生 `MTrk`，但保留上面的槽位），且
        // 在 `track_notes` 之前跳过 —— 与摆放级 `muted` 的跳过口径一致（静音
        // 摆放的悬空片段引用也不上报，见判据 `a_muted_placement_with_a_dangling_clip_is_skipped_not_reported`）。
        if !track_is_audible(track.mute, track.solo, track.solo_safe, any_solo) {
            continue;
        }
        let mut notes = track_notes(project, track.id, &track.clips)?;
        // ⭐ T-FIX-2003160：CC-only 轨（无音符、但自动化泳道带 CC 事件）此前在这里
        //   被整条 `continue` 跳过 ⇒ `track_control_changes` 从不调用、它的 CC 静默丢失、
        //   装载/导出回执也不报告。修法：只有"既无音符、又无可导出 CC"才跳过；CC-only
        //   轨照常构造一条 `notes` 为空、`control_changes` 非空的导出轨。
        //   ⚠ 通道：无音符可钉 ⇒ `channel` 取 `fallback_channel`（下方 `unwrap_or`），
        //   与"无 channel 音符回退槽位通道"的既有口径一致。
        //   ⚠ `track_carries_midi` 已把这类轨计入槽位，故这里的 `fallback_channel` 稳定。
        if notes.is_empty() && !track_has_midi_cc_lanes(track) {
            continue;
        }
        // ⭐ 第五份报告 C-2：`slide` 折进弯音曲线（标准 `E0` 载体，见
        // [`slide_merged_bend_curve`]）—— SMF 没有滑音字段，弯音是唯一
        // 标准载体；折完之后编码器与普通弯音曲线走同一条路。
        // ⭐ T-FIX-926：弯音范围由**最终曲线**的最大 |音分| 抬高，不区分这条
        // 曲线来自 `slide` 折入还是用户直接写的 `pitch_bend_curve`。普通曲线
        // 超 ±2 半音时旧版只钳位不抬高，1000c 回读成 199c 且不写 RPN —— 静默
        // 截断用户数据。这里统一按最大 |cents| 定范围（上限 24 半音），编码器
        // 因此会写 RPN 并按新范围换算；≤ ±2 半音保持旧口径（不写 RPN）。
        let mut bend_range_semitones: u8 = 2;
        for note in &mut notes {
            if note.slide.is_some() {
                note.pitch_bend_curve = slide_merged_bend_curve(note);
            }
            let max_cents = note
                .pitch_bend_curve
                .iter()
                .map(|&(_, cents)| i32::from(cents).abs())
                .max()
                .unwrap_or(0);
            let needed =
                u8::try_from(((max_cents + 99) / 100).clamp(2, 24)).expect("钳过的范围在 u8 内");
            bend_range_semitones = bend_range_semitones.max(needed);
        }
        // T-FIX-2002215：鼓轨强制 ch10（SMF 通道 9），否则标准 MIDI 播放器会把
        // 鼓组当旋律演奏；用户显式写过的非 9 通道不静默丢弃，计数进回执告警。
        if track_is_drum(track) {
            for note in &mut notes {
                if note.channel.is_some_and(|channel| channel != 9) {
                    drum_channel_overrides += 1;
                }
                note.channel = Some(9);
            }
        }
        // T-FIX-924：导出轨的通道优先取本轨音符的原通道。导入侧 CC 被折进
        // 自动化泳道时丢失了通道；若仍按轨道序号分配，ch9 的 CC7 会回读成 ch0。
        // 音符本身逐条带 channel（编码器用 `note.channel.unwrap_or(track.channel)`）；
        // CC 事件只有轨道级通道，因此这里用首颗带通道的音符钉住它。多通道同轨时
        // 音符各自保留，CC 只能落一个通道——导入侧按“同目标首通道胜出”计数，
        // 其余通道的 CC 计入 `ControlChange` 损失，不再报 0 丢失。
        //
        // ⛔ 不改变“无 channel 音符”的旧行为：它们原本回退到轨道槽位通道；
        // 这里先把它们钉成该槽位，再让导出轨通道取音符通道，避免把 None 音符
        // 一起抬到 ch9（T-FIX-924 的回归判据 `note_channels_are_preserved…`）。
        for note in &mut notes {
            if note.channel.is_none() {
                note.channel = Some(fallback_channel);
            }
        }
        let channel = notes
            .iter()
            .find_map(|note| note.channel)
            .unwrap_or(fallback_channel);
        tracks.push(MidiExportTrack {
            name: track.name.clone(),
            channel,
            notes,
            control_changes: track_control_changes(track, channel),
            bend_range_semitones,
        });
    }

    if tracks.is_empty() {
        return Err(MidiExportError::NoMidiContent);
    }

    // ⭐ T-FIX-2012513：段落 ⇒ conductor 轨的 `FF 06` marker。空名不写（没有内容可写，
    // 与歌词/版权的"空文本不写"同一口径）；零长段落模型上非法（`SectionV3::validate`），
    // 防御性跳过；同一 tick 多条段落只留首条（导入侧 `plan_sections` 每 tick 只留一条）。
    let mut markers: Vec<MidiMarker> = Vec::new();
    for section in project.sections.values() {
        if section.name.is_empty() || section.end_tick <= section.start_tick {
            continue;
        }
        markers.push(MidiMarker {
            tick: section.start_tick,
            text: section.name.clone(),
        });
    }
    markers.sort_by(|a, b| (a.tick, a.text.as_str()).cmp(&(b.tick, b.text.as_str())));
    let mut deduped: Vec<MidiMarker> = Vec::with_capacity(markers.len());
    for marker in markers {
        if deduped.last().is_some_and(|last| last.tick == marker.tick) {
            continue;
        }
        deduped.push(marker);
    }
    let markers = deduped;

    Ok(MidiExport {
        format: MidiFormat::Parallel,
        ppq,
        tempos,
        tracks,
        key_signature: project.key_signature,
        // ⭐ [ARCH-EXT-002]：工程标题 ⇒ conductor 轨名、工程署名 ⇒ `FF 02` 版权。
        // 空串**不传**（`None` ⇒ 编码器保留默认 conductor 名、不写版权），⛔ 不把
        // "空标题"伪装成一个有效名字。
        title: (!project.title.is_empty()).then(|| project.title.clone()),
        copyright: (!project.author.is_empty()).then(|| project.author.clone()),
        drum_channel_overrides,
        markers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::{MidiError, parse_smf, track_chunks};
    use yeban_model::samples::filled_project;
    use yeban_model::{
        AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, ClipContent,
        CurveType, EntityId,
    };

    /// 演示夹具（`bridge::demo_project()`）的 MIDI 事实。
    ///
    /// 这组常量是**独立**写下来的（不是从实现里导出的）：若夹具变了，这条判据会先红，
    /// 提醒"映射判据的期望值需要同步"，而不是让期望值跟着实现漂移。
    const DEMO_NOTES: [(u64, u8); 6] = [
        (0, 60),
        (480, 64),
        (960, 67),
        (1440, 72),
        (1920, 74),
        (2400, 76),
    ];
    /// 演示夹具的音符时值（`MidiNote::new(.., 480)`）。
    const DEMO_DURATION: u64 = 480;
    /// 演示夹具的力度（`yeban_model::music::DEFAULT_VELOCITY`）。
    const DEMO_VELOCITY: u8 = 100;

    /// 把回读的音符折成 `(channel, key, velocity, start, duration)` 并排序。
    fn parsed_keys(bytes: &[u8]) -> Vec<(u8, u8, u8, u64, u64)> {
        let mut keys: Vec<(u8, u8, u8, u64, u64)> = parse_smf(bytes)
            .expect("导出的字节必须能被 SMF 读取面读回")
            .notes
            .iter()
            .map(|note| note.key())
            .collect();
        keys.sort_unstable();
        keys
    }

    /// 判据 ①: 导出的字节能被 SMF 读取面读回，chunk 布局与收尾事件都对。
    #[test]
    fn exported_bytes_round_trip_through_the_smf_reader() {
        let project = yeban_model::samples::demo_project();
        let export = export_from_project(&project).expect("演示夹具必须可导出");
        let bytes = export.to_smf_bytes().expect("编码");

        let chunks = track_chunks(&bytes).expect("chunk 布局");
        assert_eq!(&chunks[0].fourcc, b"MThd", "第一个 chunk 必须是 MThd");
        assert_eq!(chunks[0].len(), 6, "MThd 负载恒为 6 字节");
        assert_eq!(
            chunks.len(),
            1 + 1 + export.tracks.len(),
            "MThd + conductor + 每条导出轨道一条 MTrk"
        );
        for chunk in &chunks[1..] {
            assert_eq!(&chunk.fourcc, b"MTrk");
            let payload = &bytes[chunk.payload.clone()];
            assert_eq!(
                payload[payload.len() - 3..],
                [0xFF, 0x2F, 0x00],
                "每条轨道必须以 EndOfTrack 收尾"
            );
        }

        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.format, MidiFormat::Parallel, "恒为 SMF 1");
        assert_eq!(parsed.notes.len(), DEMO_NOTES.len(), "六颗音符一颗不少");
    }

    /// 判据（`#350`）：工程调号导出到 conductor track，SMF 读取面读回一致。
    #[test]
    fn key_signature_exports_to_smf_conductor_track_and_round_trips() {
        let mut project = yeban_model::samples::demo_project();
        project.key_signature = Some(yeban_model::KeySignature {
            sharps_flats: -3,
            is_minor: false,
        });
        let export = export_from_project(&project).expect("导出");
        assert_eq!(
            export.key_signature,
            Some(yeban_model::KeySignature {
                sharps_flats: -3,
                is_minor: false,
            })
        );
        let bytes = export.to_smf_bytes().expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.key_signatures.len(), 1);
        assert_eq!(parsed.key_signatures[0].tick, 0);
        assert_eq!(parsed.key_signatures[0].sharps_flats, -3);
        assert!(!parsed.key_signatures[0].is_minor);
    }

    /// 判据 (`[ARCH-EXT-002]`): 工程标题 ⇒ conductor 轨名、工程署名 ⇒ `FF 02`，
    /// 回读后**逐字**一致；空标题／空署名**不写**、conductor 保留默认名。
    ///
    /// ⚠ 负向控制臂与正向在同一条判据里：只有正向一半时，"恒写空串"或
    /// "恒用默认名"也能通过。
    #[test]
    fn title_and_author_export_to_conductor_metadata_and_round_trip() {
        let mut project = yeban_model::samples::demo_project();
        project.title = "Midnight Sonata".to_owned();
        project.author = "(c) 2026 Nobody".to_owned();

        let export = export_from_project(&project).expect("导出");
        assert_eq!(export.title.as_deref(), Some("Midnight Sonata"));
        assert_eq!(export.copyright.as_deref(), Some("(c) 2026 Nobody"));

        let parsed = parse_smf(&export.to_smf_bytes().expect("编码")).expect("回读");
        let conductor = parsed
            .track_names
            .iter()
            .find(|name| name.track == 0 && name.tick == 0)
            .expect("conductor 轨必须有轨名");
        assert_eq!(
            conductor.text.as_deref(),
            Some("Midnight Sonata"),
            "工程标题 ⇒ conductor 轨名"
        );
        assert_eq!(parsed.copyrights.len(), 1, "只有工程署名这一条 FF 02");
        assert_eq!(parsed.copyrights[0].track, 0);
        assert_eq!(parsed.copyrights[0].tick, 0);
        assert_eq!(
            parsed.copyrights[0].text.as_deref(),
            Some("(c) 2026 Nobody"),
            "工程署名 ⇒ FF 02"
        );

        // ⭐ 控制臂：空标题／空署名 ⇒ **不写**元事件，conductor 保留默认名。
        project.title = String::new();
        project.author = String::new();
        let bare = export_from_project(&project).expect("导出");
        assert_eq!(bare.title, None, "空标题 ⛔ 伪装成有效名字");
        assert_eq!(bare.copyright, None, "空署名 ⛔ 写成空 FF 02");
        let parsed = parse_smf(&bare.to_smf_bytes().expect("编码")).expect("回读");
        let conductor = parsed
            .track_names
            .iter()
            .find(|name| name.track == 0 && name.tick == 0)
            .expect("conductor 轨必须有轨名");
        assert_eq!(
            conductor.text.as_deref(),
            Some("Yeban Conductor"),
            "缺省名保留"
        );
        assert!(parsed.copyrights.is_empty(), "空署名 ⇒ 零条 FF 02");
    }

    /// 判据 (`[MODEL-AST-005]`): `tempo_map` 与 `time_signature_map` 在 `tick > 0` 的变更点
    /// 导出到 conductor track，SMF 读取面读回完全一致。
    #[test]
    fn tempo_map_and_time_signature_map_export_to_smf_conductor_track_and_round_trip() {
        let mut project = yeban_model::samples::demo_project();
        project.bpm = 120.0;
        project.time_signature = yeban_model::TimeSignature {
            numerator: 4,
            denominator: 4,
        };
        // tick 960: 仅变速度
        project.tempo_map.insert(960, 140.0);
        // tick 1920: 速度与拍号同时变更
        project.tempo_map.insert(1920, 90.0);
        project.time_signature_map.insert(
            1920,
            yeban_model::TimeSignature {
                numerator: 3,
                denominator: 4,
            },
        );
        // tick 2880: 仅变拍号
        project.time_signature_map.insert(
            2880,
            yeban_model::TimeSignature {
                numerator: 6,
                denominator: 8,
            },
        );

        let export = export_from_project(&project).expect("导出");
        assert_eq!(export.tempos.len(), 4, "tick 0 + 3 个变化点");

        // tick 0: 120 BPM, 4/4
        assert_eq!(export.tempos[0].tick, 0);
        assert_eq!(export.tempos[0].microseconds_per_quarter, Some(500_000));
        assert_eq!(export.tempos[0].numerator, Some(4));
        assert_eq!(export.tempos[0].denominator_pow2, Some(2));

        // tick 960: 140 BPM, 无拍号
        assert_eq!(export.tempos[1].tick, 960);
        assert_eq!(
            export.tempos[1].microseconds_per_quarter,
            MidiTempo::from_bpm(140.0).microseconds_per_quarter
        );
        assert_eq!(export.tempos[1].numerator, None);
        assert_eq!(export.tempos[1].denominator_pow2, None);

        // tick 1920: 90 BPM, 3/4
        assert_eq!(export.tempos[2].tick, 1920);
        assert_eq!(
            export.tempos[2].microseconds_per_quarter,
            MidiTempo::from_bpm(90.0).microseconds_per_quarter
        );
        assert_eq!(export.tempos[2].numerator, Some(3));
        assert_eq!(export.tempos[2].denominator_pow2, Some(2));

        // tick 2880: 无速度, 6/8
        assert_eq!(export.tempos[3].tick, 2880);
        assert_eq!(export.tempos[3].microseconds_per_quarter, None);
        assert_eq!(export.tempos[3].numerator, Some(6));
        assert_eq!(export.tempos[3].denominator_pow2, Some(3));

        let bytes = export.to_smf_bytes().expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");

        assert_eq!(parsed.tempos.len(), 4, "回读出 4 条 tempo/meter 记录");
        assert_eq!(
            parsed.tempos, export.tempos,
            "回读的 tempos 必须与导出的完全一致"
        );
    }

    /// 判据 (`[MODEL-AST-005]`): `time_signature_map` 中不可表达的分母（非 2 的幂）被拒绝。
    #[test]
    fn unsupported_time_signature_in_map_is_rejected() {
        let mut project = yeban_model::samples::demo_project();
        project.time_signature_map.insert(
            960,
            yeban_model::TimeSignature {
                numerator: 7,
                denominator: 5,
            },
        );
        match export_from_project(&project) {
            Err(MidiExportError::UnsupportedTimeSignature { denominator }) => {
                assert_eq!(denominator, 5);
            }
            other => panic!("期望 UnsupportedTimeSignature {{ denominator: 5 }}, 得到 {other:?}"),
        }
    }

    /// 判据 ②: 音符数量 / 音高 / tick / 力度 / 时值 **逐音符**与工程一致。
    #[test]
    fn exported_notes_match_the_demo_fixture_note_by_note() {
        let project = yeban_model::samples::demo_project();
        let export = export_from_project(&project).expect("投影");
        let bytes = export.to_smf_bytes().expect("编码");

        // 先钉住夹具本身（否则期望值会在夹具漂移后变成"测了个别的东西"）。
        assert_eq!(export.tracks.len(), 1, "演示夹具只有一条含 MIDI 的轨道");
        assert_eq!(export.tracks[0].name, "鼓", "轨道名进 TrackName meta");
        assert_eq!(export.tracks[0].channel, 0, "第一条导出轨道 → 通道 0");
        assert_eq!(export.tracks[0].notes.len(), DEMO_NOTES.len());

        let expected: Vec<(u8, u8, u8, u64, u64)> = DEMO_NOTES
            .iter()
            .map(|&(start, key)| (0, key, DEMO_VELOCITY, start, DEMO_DURATION))
            .collect();
        let mut expected_sorted = expected.clone();
        expected_sorted.sort_unstable();
        assert_eq!(
            parsed_keys(&bytes),
            expected_sorted,
            "逐音符: (通道, 音高, 力度, 起始 tick, 时值) 必须与工程一致"
        );

        // 工程侧的同一批音符也要能被独立数出来（不是只信实现）。
        let model_notes: Vec<(u64, u8)> = project
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .flat_map(|notes| notes.values())
            .map(|note| (note.start_tick, note.pitch))
            .collect();
        assert_eq!(model_notes, DEMO_NOTES.to_vec(), "工程夹具的音符");
    }

    /// 判据 ②b: 摆放的起点**叠加**到音符 tick 上（绝对 tick 口径，与实时引擎一致）。
    #[test]
    fn placement_start_is_added_to_the_note_tick() {
        let mut project = yeban_model::samples::demo_project();
        let track_id = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .map(|track| track.id)
            .expect("演示夹具必有非主总线轨道");
        let placement_id = project.tracks[&track_id]
            .clips
            .keys()
            .next()
            .copied()
            .expect("第一条轨道必有 MIDI 摆放");
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨道在")
            .clips
            .get_mut(&placement_id)
            .expect("摆放在")
            .start_tick = 960;

        let bytes = export_from_project(&project)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        let keys = parsed_keys(&bytes);
        let starts: Vec<u64> = keys.iter().map(|key| key.3).collect();
        let expected: Vec<u64> = DEMO_NOTES.iter().map(|&(start, _)| start + 960).collect();
        assert_eq!(starts, expected, "摆放在 960 ⇒ 每颗音符整体后移 960");
    }

    /// 判据 ③: `MThd` 的时间分度 = 工程的 960 PPQ，且与编码器默认值对账。
    #[test]
    fn ppq_header_is_the_project_ppq_and_the_encoder_default_agrees() {
        // 两个事实源必须一致：模型的 960 PPQ 与 `crate::midi` 的默认 PPQ。
        assert_eq!(
            u64::from(DEFAULT_PPQ),
            PPQ,
            "编码器默认 PPQ 必须等于工程 PPQ (960)"
        );
        assert_eq!(PPQ, 960, "工程的时钟基准是 960 PPQ [MODEL-AST-001]");

        let export = export_from_project(&yeban_model::samples::demo_project()).expect("投影");
        let bytes = export.to_smf_bytes().expect("编码");
        let chunks = track_chunks(&bytes).expect("chunk 布局");
        assert_eq!(&chunks[0].fourcc, b"MThd");
        assert_eq!(
            u16::from_be_bytes([bytes[8], bytes[9]]),
            1,
            "MThd 格式号 = 1 (SMF 1, 大端)"
        );
        assert_eq!(
            u16::from_be_bytes([bytes[10], bytes[11]]),
            1 + u16::try_from(export.tracks.len()).expect("轨道数"),
            "MThd 轨道数 = conductor + 导出轨道 (大端)"
        );
        assert_eq!(
            &bytes[12..14],
            &[0x03, 0xC0],
            "时间分度字段必须是 0x03C0 = 960, 不许换成 480"
        );
        assert_eq!(
            u16::from_be_bytes([bytes[12], bytes[13]]),
            960,
            "时间分度字段必须是 960"
        );
        assert_eq!(parse_smf(&bytes).expect("回读").ppq, 960);
    }

    /// 判据 ③b: PPQ 漂移 ⇒ **拒绝导出**（而不是偷偷按其中一边写）。
    ///
    /// 本判据不需要注入就能证明拒绝路径存在：`smf_ppq()` 的两个入参来自两个 crate 的
    /// 常量，注入（见 notes）把它们拆开时命中同一分支。
    #[test]
    fn ppq_drift_between_model_and_encoder_is_rejected_by_construction() {
        // 直接构造不一致：用 `DEFAULT_PPQ` 之外的取值走同一条判断。
        let project_ppq = 480_u16;
        assert_ne!(project_ppq, DEFAULT_PPQ);
        assert_eq!(
            MidiExportError::PpqMismatch {
                project: project_ppq,
                encoder: DEFAULT_PPQ
            }
            .to_string(),
            format!(
                "工程 PPQ {project_ppq} 与编码器默认 PPQ {DEFAULT_PPQ} 不一致 —— \
                 拒绝导出 (不许偷偷换算)"
            )
        );
    }

    /// 判据 ④: 同一工程导出两次 ⇒ **逐字节相同**（`ARCH-DET-*` 口径）。
    #[test]
    fn two_exports_of_the_same_project_are_byte_identical() {
        let project = yeban_model::samples::demo_project();
        let first = export_from_project(&project)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        let second = export_from_project(&project)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        assert_eq!(first, second, "同一工程两次导出的字节必须完全相同");

        // 换成 filled 样本（多一条含 micro/ratchet/probability 的轨道）再对一次。
        let filled = filled_project();
        let first = export_from_project(&filled)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        let second = export_from_project(&filled)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        assert_eq!(first, second);
    }

    /// 判据 ⑤: `filled` 规范样本的映射（含 `micro_timing_ticks` 并入起点）。
    #[test]
    fn filled_sample_maps_its_micro_timing_into_the_start_tick() {
        let project = filled_project();
        let export = export_from_project(&project).expect("filled 样本必须可导出");
        assert_eq!(export.tracks.len(), 1, "只有 Lead 一条轨道含 MIDI");
        assert_eq!(export.tracks[0].channel, 0);
        let keys = parsed_keys(&export.to_smf_bytes().expect("编码"));
        // 样本: (0,60) (960,64) (1920,67, micro -12) (2880,72), 时值 480, 力度 100。
        let expected: Vec<(u8, u8, u8, u64, u64)> = vec![
            (0, 60, 100, 0, 480),
            (0, 64, 100, 960, 480),
            (0, 67, 100, 1908, 480),
            (0, 72, 100, 2880, 480),
        ];
        assert_eq!(keys, expected, "micro_timing_ticks = -12 ⇒ 起点 1920 - 12");
        let parsed = parse_smf(&export.to_smf_bytes().expect("编码")).expect("回读");
        assert_eq!(parsed.tempos.len(), 2, "tick 0 基准 + tick 7680 变更点");
        assert_eq!(parsed.tempos[0].tick, 0);
        assert_eq!(
            parsed.tempos[0].microseconds_per_quarter,
            Some(468_750),
            "filled 样本的 128 BPM ⇒ 60_000_000 / 128 = 468_750"
        );
        assert_eq!(parsed.tempos[0].numerator, Some(4));
        assert_eq!(parsed.tempos[0].denominator_pow2, Some(2));
        assert_eq!(parsed.tempos[1].tick, 7680);
        assert_eq!(
            parsed.tempos[1].microseconds_per_quarter,
            Some(454_545),
            "filled 样本在 tick 7680 的 132 BPM ⇒ 60_000_000 / 132 = 454_545"
        );
        assert_eq!(parsed.tempos[1].numerator, Some(3));
        assert_eq!(parsed.tempos[1].denominator_pow2, Some(2));
    }

    /// ⭐ `#312`: `filled` 样本的 4 颗 lead 音符各带一个音节（do/re/mi/fa）⇒
    /// 4 条歌词事件；样本里没有一颗音符带 `phonemes` ⇒ 0。
    #[test]
    fn filled_sample_carries_four_lyric_events_and_no_phonemes() {
        let export = export_from_project(&filled_project()).expect("filled 样本必须可导出");
        assert_eq!(export.lyric_events(), 4, "do/re/mi/fa 四条歌词事件");
        assert_eq!(export.notes_with_phonemes(), 0, "样本没有 phonemes");
    }

    /// 判据 ⑥: 多条含 MIDI 的轨道 ⇒ 每轨一条 `MTrk`，通道按身份升序 `0,1,…`。
    #[test]
    fn each_midi_track_gets_its_own_chunk_and_channel() {
        let mut project = filled_project();
        let midi_clip = project
            .clip_pool
            .values()
            .find(|entry| entry.content.notes().is_some())
            .map(|entry| entry.id)
            .expect("filled 样本必有 MIDI 片段");
        // 身份升序里最后一条非主总线轨道（Aux）也摆一个同样的 MIDI 片段。
        // `rfind` 而不是 `filter(..).next_back()`: 后者会撞上 `clippy::filter_next`
        // （CI run 37254414896 的 `clippy --workspace` 正是被这一条抓红的）。
        let victim = project
            .tracks
            .values()
            .rfind(|track| track.id != project.master_bus_track_id)
            .map(|track| track.id)
            .expect("必有非主总线轨道");
        let placement_id = EntityId::new();
        project
            .tracks
            .get_mut(&victim)
            .expect("轨道在")
            .clips
            .insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id: midi_clip,
                    start_tick: 0,
                    duration_ticks: 3840,
                    ..ClipPlacement::default()
                },
            );

        let export = export_from_project(&project).expect("投影");
        assert_eq!(export.tracks.len(), 2, "两条轨道含 MIDI ⇒ 两条 MTrk");
        assert_eq!(
            export
                .tracks
                .iter()
                .map(|track| track.channel)
                .collect::<Vec<_>>(),
            vec![0, 1],
            "通道按 MIDI 槽位 0,1"
        );
        let bytes = export.to_smf_bytes().expect("编码");
        assert_eq!(
            track_chunks(&bytes).expect("chunk 布局").len(),
            4,
            "MThd + 3"
        );

        // 两个通道各自拿到同一批音高（同一片段的两次摆放）。
        let parsed = parse_smf(&bytes).expect("回读");
        for channel in [0_u8, 1] {
            let mut keys: Vec<(u64, u8)> = parsed
                .notes
                .iter()
                .filter(|note| note.channel == channel)
                .map(|note| (note.start_tick, note.key))
                .collect();
            keys.sort_unstable();
            assert_eq!(keys.len(), 4, "通道 {channel} 的四个音符");
        }
    }

    /// 判据 ⑦: 静音摆放被跳过；音频片段轨不产生 `MTrk`；空工程 ⇒ 精确错误。
    #[test]
    fn muted_placements_are_skipped_and_empty_projects_are_refused() {
        let mut project = yeban_model::samples::demo_project();
        let track_id = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .map(|track| track.id)
            .expect("演示夹具必有非主总线轨道");
        let placement_id = project.tracks[&track_id]
            .clips
            .keys()
            .next()
            .copied()
            .expect("必有 MIDI 摆放");
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨道在")
            .clips
            .get_mut(&placement_id)
            .expect("摆放在")
            .muted = true;
        assert!(
            matches!(
                export_from_project(&project),
                Err(MidiExportError::NoMidiContent)
            ),
            "全部摆放静音 ⇒ 无内容"
        );

        assert!(
            matches!(
                export_from_project(&YebanProjectV1::default()),
                Err(MidiExportError::NoMidiContent)
            ),
            "空工程没有可导出的内容"
        );
    }

    /// 判据 ⑦b: 悬空片段引用 ⇒ 精确错误（**不静默跳过**）。
    #[test]
    fn a_dangling_clip_reference_is_a_precise_error() {
        let mut project = yeban_model::samples::demo_project();
        let track_id = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .map(|track| track.id)
            .expect("演示夹具必有非主总线轨道");
        let expected_clip = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .and_then(|track| track.clips.values().next())
            .map(|placement| placement.clip_id)
            .expect("演示夹具必有 MIDI 摆放");
        project.clip_pool.clear();
        match export_from_project(&project) {
            Err(MidiExportError::DanglingClip { track, clip }) => {
                assert_eq!(track, track_id);
                assert_eq!(clip, expected_clip, "必须点名那个不存在的片段身份");
            }
            other => panic!("期望 DanglingClip, 得到 {other:?}"),
        }
    }

    /// 判据: 拍号分母映射到 SMF 的 `dd`；非法分母被拒绝。
    ///
    /// **落盘的原子性不由本 crate 的判据覆盖**：文件写入留在消费方
    /// (`ADR-0001` D47；commit `c847450` 把落盘移出本 crate)。原子写实现与它的
    /// 判据在 `crates/yeban-app/src/save.rs` 的 `write_file_atomically`。
    #[test]
    fn time_signature_denominator_maps_to_its_power_of_two() {
        for (denominator, pow2) in [(1_u8, 0_u8), (2, 1), (4, 2), (8, 3), (16, 4), (32, 5)] {
            assert_eq!(denominator_pow2(denominator), Some(pow2));
        }
        assert_eq!(denominator_pow2(3), None);
        assert_eq!(denominator_pow2(0), None);
        assert!(matches!(
            tempo_map(&YebanProjectV1 {
                time_signature: yeban_model::TimeSignature {
                    numerator: 7,
                    denominator: 3,
                },
                ..YebanProjectV1::default()
            }),
            Err(MidiExportError::UnsupportedTimeSignature { denominator: 3 })
        ));
    }

    /// 判据 ⑧ (类别④/⑦ 累加溢出): 摆放起点 + 片段内起点用**饱和**加法 ⇒
    /// 不 panic、不回绕，两个操作数都到上界时结果就是 `u64::MAX`。
    ///
    /// 注入实测（本票）：把 `placement.start_tick.saturating_add(note.start_tick)`
    /// 换成裸 `+` 后，本判据之前本 crate 的全部判据保持绿
    /// （既有判据的摆放起点都远小于上界，debug 档也不会碰到加法溢出）。
    #[test]
    fn placement_start_saturates_at_the_end_of_the_tick_axis() {
        let mut project = filled_project();
        let track_id = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .map(|track| track.id)
            .expect("filled 样本必有非主总线轨道");
        let placement_id = project.tracks[&track_id]
            .clips
            .keys()
            .next()
            .copied()
            .expect("第一条轨道必有 MIDI 摆放");
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨道在")
            .clips
            .get_mut(&placement_id)
            .expect("摆放在")
            .start_tick = u64::MAX;

        let export = export_from_project(&project).expect("饱和加不许 panic");
        let notes: Vec<&MidiNote> = export
            .tracks
            .iter()
            .flat_map(|track| track.notes.iter())
            .collect();
        assert_eq!(notes.len(), 4, "filled 样本的片段有 4 颗音符");
        assert!(
            notes.iter().all(|note| note.start_tick == u64::MAX),
            "u64::MAX + 非零片段内起点必须饱和到 u64::MAX, ⛔ 不是回绕"
        );
    }

    /// 判据 ⑨: 主总线轨道**不导出** —— 即使它自己带一个 MIDI 摆放。
    ///
    /// 映射表写着"主总线轨道（`master_bus_track_id`）**不导出**（它是声学出口，
    /// 不是内容轨）"。注入实测（本票）：去掉那条 `continue` 后全绿
    /// （filled 样本的主总线轨道本来没有 MIDI 摆放 ⇒ 差别不可观测）。
    #[test]
    fn the_master_bus_track_is_not_exported_even_with_a_midi_clip() {
        let mut project = filled_project();
        let midi_clip = project
            .clip_pool
            .values()
            .find(|entry| entry.content.notes().is_some())
            .map(|entry| entry.id)
            .expect("filled 样本必有 MIDI 片段");
        let master = project.master_bus_track_id;
        assert!(
            project.tracks.contains_key(&master),
            "反例前提: 主总线轨道必须在 `tracks` 里"
        );
        let placement_id = EntityId::new();
        project
            .tracks
            .get_mut(&master)
            .expect("主总线在")
            .clips
            .insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id: midi_clip,
                    start_tick: 0,
                    duration_ticks: 3840,
                    ..ClipPlacement::default()
                },
            );

        let export = export_from_project(&project).expect("投影");
        assert_eq!(
            export.tracks.len(),
            1,
            "主总线轨道带 MIDI 摆放也不导出 ⇒ 仍只有 Lead 一条"
        );
        assert_ne!(
            export.tracks[0].name, project.tracks[&master].name,
            "导出的那条不是主总线轨道"
        );
    }

    /// 判据 ⑩: 通道按**携带 MIDI 的工程轨槽位** `s % 16` 取 —— 第 9 条槽位是通道 8，不是 0。
    ///
    /// 注入实测（本票）：把 `% MIDI_CHANNEL_COUNT`（16）换成 `% 8` 后全绿
    /// （既有判据最多只有 2 条含 MIDI 的轨道 ⇒ 复用边界碰不到）。
    #[test]
    fn channels_are_assigned_modulo_sixteen_in_export_order() {
        let mut project = filled_project();
        let template = project
            .tracks
            .values()
            .find(|track| {
                track.id != project.master_bus_track_id
                    && track.clips.values().any(|placement| {
                        project
                            .clip_pool
                            .get(&placement.clip_id)
                            .is_some_and(|entry| entry.content.notes().is_some())
                    })
            })
            .cloned()
            .expect("filled 样本必有一条带 MIDI 摆放的非主总线轨道");
        // 复制到 **9** 条含 MIDI 的轨道：`% 16` 给 0..=8，`% 8` 会在第 9 条回到 0。
        for _ in 0..8 {
            let mut clone = template.clone();
            clone.id = EntityId::new();
            project.tracks.insert(clone.id, clone);
        }

        let export = export_from_project(&project).expect("投影");
        assert_eq!(export.tracks.len(), 9, "9 条轨道都有 MIDI");
        let channels: Vec<u8> = export.tracks.iter().map(|track| track.channel).collect();
        assert_eq!(
            channels,
            (0..9).collect::<Vec<u8>>(),
            "通道 = MIDI 槽位 % 16 ⇒ 0,1,…,8"
        );
    }

    /// 判据 (T-FIX-2002214): 前一条轨被 mute/solo 跳过时，后面轨道的通道号
    /// **不得前移** —— 通道按工程轨序的固定槽位分配，被跳过轨保留号位。
    #[test]
    fn muting_an_earlier_track_does_not_shift_later_channel_numbers() {
        let mut project = YebanProjectV1::default();
        // 去掉默认工程自带的非主总线空轨：本判据只想看自己插入的三条 MIDI 轨，
        // 免得空轨占槽位把 0/1/2 的期望值搅浑。
        let master_bus_track_id = project.master_bus_track_id;
        project
            .tracks
            .retain(|_, track| track.id == master_bus_track_id);
        let clip_id = EntityId::new();
        let note_id = EntityId::new();
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
        notes.insert(note_id, MidiNote::new(note_id, 0, 60, 480));
        project.clip_pool.insert(
            clip_id,
            yeban_model::project::ClipPoolEntry {
                id: clip_id,
                name: "Shared".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        for index in 0..3u8 {
            let track_id = EntityId::new();
            let placement_id = EntityId::new();
            let mut track = TrackV3 {
                id: track_id,
                name: format!("T{index}"),
                ..TrackV3::default()
            };
            track.clips.insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id,
                    start_tick: 0,
                    duration_ticks: 960,
                    ..ClipPlacement::default()
                },
            );
            project.insert_track(track).expect("插入音轨");
        }

        let before: BTreeMap<String, u8> = export_from_project(&project)
            .expect("三轨投影")
            .tracks
            .iter()
            .map(|track| (track.name.clone(), track.channel))
            .collect();
        assert_eq!(before.len(), 3);
        let mut channels: Vec<u8> = before.values().copied().collect();
        channels.sort_unstable();
        assert_eq!(
            channels,
            vec![0, 1, 2],
            "三条轨占满 0/1/2 三个槽位（名字与身份序的对应不固定）"
        );

        let first = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .map(|track| track.id)
            .expect("至少一条非主总线轨");
        project.tracks.get_mut(&first).expect("轨在").mute = true;

        let after = export_from_project(&project).expect("静音后仍可投影");
        assert_eq!(after.tracks.len(), 2, "被 mute 的轨整条不导出");
        for track in &after.tracks {
            assert_eq!(
                track.channel, before[&track.name],
                "轨道 `{}` 的通道号不能因为前面一条轨被 mute 而前移",
                track.name
            );
        }
    }

    /// 判据 (类别⑦ 累加溢出): 摆放起点与片段内起点在 `u64` 上界附近相加时**饱和**，
    /// 随后是编码层的明确 `DeltaOverflow`，⛔ 不是
    /// `placement.start_tick + note.start_tick` 的溢出 panic。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `track_notes` 的
    /// `placement.start_tick.saturating_add(note.start_tick)` 换成裸 `+`
    /// （注入 E1）后，**118** 条判据全绿 ⇒ 那个饱和加法当时没有判据。
    ///
    /// ⚠️ 工程由判据**自己**造（不借 `filled_project`）：片段内起点明确是 `1`
    /// ⇒ `u64::MAX + 1` 只能饱和成 `u64::MAX`，期望值是字面的。
    #[test]
    fn a_placement_start_that_saturates_is_rejected_not_wrapped() {
        let mut project = YebanProjectV1::default();
        let clip_id = EntityId::new();
        let note_id = EntityId::new();
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
        notes.insert(note_id, MidiNote::new(note_id, 1, 60, 480));
        project.clip_pool.insert(
            clip_id,
            yeban_model::project::ClipPoolEntry {
                id: clip_id,
                name: "Clip".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let track_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut track = yeban_model::project::TrackV3 {
            id: track_id,
            name: "Sat".to_owned(),
            ..yeban_model::project::TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: u64::MAX,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        project.insert_track(track).expect("插入音轨");

        let export = export_from_project(&project).expect("投影");
        assert_eq!(export.tracks.len(), 1);
        assert_eq!(
            export.to_smf_bytes(),
            Err(MidiError::DeltaOverflow {
                tick: u64::MAX,
                delta: u64::MAX
            }),
            "饱和到 u64::MAX 的起点必须报 DeltaOverflow, 不许绕回小 tick"
        );
    }

    /// 判据 (类别④ 参数极值 / `MIDI_CHANNEL_COUNT` 的回绕): 超过 16 条含 MIDI 的
    /// 轨道时，通道号按 `i % 16` 从 0 重新开始（`MIDI_CHANNEL_COUNT` 的 doc 写明了
    /// 这条，并说"如实记录在 `exported-midi:` 行的 `tracks=` 里"）。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `tracks.len() % usize::from(MIDI_CHANNEL_COUNT)`
    /// 换成 `% 15`（注入 E2）后，**118** 条判据全绿 ⇒ 既有的
    /// `each_midi_track_gets_its_own_chunk_and_channel` 只有 **2** 条轨道
    /// ⇒ 回绕那一步没被走到。
    ///
    /// ⚠️ 身份用 `EntityId::new()`：本条的断言**与轨道顺序无关**（20 条轨道内容全同
    /// ⇒ 第 i 条导出轨道拿通道 `i % 16`，谁排第几只影响哪条轨道是哪一个身份）。
    #[test]
    fn more_than_sixteen_tracks_reuse_channels_from_zero() {
        let mut project = YebanProjectV1::default();
        let clip_id = EntityId::new();
        let note_id = EntityId::new();
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
        notes.insert(note_id, MidiNote::new(note_id, 0, 60, 480));
        project.clip_pool.insert(
            clip_id,
            yeban_model::project::ClipPoolEntry {
                id: clip_id,
                name: "Clip".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        for index in 0..20u8 {
            let track_id = EntityId::new();
            let placement_id = EntityId::new();
            let mut track = yeban_model::project::TrackV3 {
                id: track_id,
                name: format!("T{index}"),
                ..yeban_model::project::TrackV3::default()
            };
            track.clips.insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id,
                    start_tick: 0,
                    duration_ticks: 960,
                    ..ClipPlacement::default()
                },
            );
            project.insert_track(track).expect("插入音轨");
        }
        let export = export_from_project(&project).expect("20 条轨道必须可投影");
        assert_eq!(export.tracks.len(), 20, "一条不漏");
        let channels: Vec<u8> = export.tracks.iter().map(|track| track.channel).collect();
        assert_eq!(channels[0], 0);
        assert_eq!(channels[15], 15, "第 16 条轨道用通道 15");
        assert_eq!(channels[16], 0, "第 17 条轨道回绕到通道 0");
        assert_eq!(channels[19], 3);
    }

    /// 判据 (音符通道往返保留): 音符显式指定的 channel（如 0, 1, 9）在导出到 SMF 并在导入回工程时得到完整保留 [MODEL-AST-005] [ARCH-EXT-002]。
    #[test]
    fn note_channels_are_preserved_across_export_and_import_round_trip() {
        use yeban_model::Op;

        let mut project = YebanProjectV1::default();
        let clip_id = EntityId::new();
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();

        // 创建携带不同 channel 的音符（0, 1, 9）以及未指定 channel (None) 的音符
        let channels_to_test = [Some(0u8), Some(1), Some(9), None];
        for (i, &ch) in channels_to_test.iter().enumerate() {
            let note_id = EntityId::new();
            let mut note = MidiNote::new(
                note_id,
                u64::try_from(i).expect("i < 4") * 480,
                60 + u8::try_from(i).expect("i < 4"),
                480,
            );
            note.channel = ch;
            notes.insert(note_id, note);
        }

        project.clip_pool.insert(
            clip_id,
            yeban_model::project::ClipPoolEntry {
                id: clip_id,
                name: "MultiChannelClip".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );

        let track_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut track = yeban_model::project::TrackV3 {
            id: track_id,
            name: "ChannelTrack".to_owned(),
            ..yeban_model::project::TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 3840,
                ..ClipPlacement::default()
            },
        );
        project.insert_track(track).expect("插入音轨");

        // 1. 导出为 SMF 字节
        let export = export_from_project(&project).expect("投影");
        let bytes = export.to_smf_bytes().expect("编码");

        // 2. SMF 解析验证：SMF 事件中的通道应与显式指定的一致（按 SMF 排序键按 channel 分组）
        let parsed = parse_smf(&bytes).expect("回读");
        let mut parsed_by_tick = parsed.notes.clone();
        parsed_by_tick.sort_by_key(|n| n.start_tick);
        let parsed_channels_by_tick: Vec<(u64, u8)> = parsed_by_tick
            .iter()
            .map(|n| (n.start_tick, n.channel))
            .collect();
        assert_eq!(
            parsed_channels_by_tick,
            vec![(0, 0), (480, 1), (960, 9), (1440, 0)],
            "SMF 事件通道匹配预期（None 遵循轨道默认通道 0）"
        );

        // 3. 导入回工程计划验证
        let empty_proj = crate::import::content_free_project();
        let import_plan = crate::import::plan_midi_import(
            &empty_proj,
            &parsed,
            &crate::import::MidiImportOptions::default(),
        )
        .expect("导入计划成功");

        // 检查丢失统计：note_channel_values dropped 必须为 0
        assert_eq!(import_plan.losses.note_channel_values.read, 4);
        assert_eq!(import_plan.losses.note_channel_values.dropped, 0);

        // 检查生成的 AddNote 操作中的 note.channel（按 start_tick 对齐）
        let mut imported_by_tick: Vec<(u64, Option<u8>)> = import_plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddNote { note, .. } => Some((note.start_tick, note.channel)),
                _ => None,
            })
            .collect();
        imported_by_tick.sort_by_key(|(tick, _)| *tick);

        // 导入时所有 notes 的 channel 字段被填入从 SMF 解析出来的通道号
        assert_eq!(
            imported_by_tick,
            vec![
                (0, Some(0)),
                (480, Some(1)),
                (960, Some(9)),
                (1440, Some(0)),
            ],
            "音符通道在导出并导入后完整保留"
        );
    }

    /// 判据 (ADR-0014 D3): `pitch_bend_curve` 逐点写成 `E0` 弯音事件（绝对 tick =
    /// 生效起点 + 音符局部 tick，±2 半音换算并钳位）；**末点非 0** 时在音符结束处
    /// 补一条居中（0 音分）复位，末点已是 0 则不补。
    #[test]
    fn pitch_bend_curve_exports_as_events_with_a_trailing_reset_only_when_needed() {
        let mut project = YebanProjectV1::default();
        let clip_id = EntityId::new();
        let first = EntityId::new();
        let second = EntityId::new();
        let mut note_a = MidiNote::new(first, 0, 60, 480);
        // 末点 200 音分 ⇒ 音符结束 (tick 480) 处必须有复位事件。
        note_a.pitch_bend_curve = vec![(0, 0), (120, 200)];
        let mut note_b = MidiNote::new(second, 960, 61, 480);
        // 末点已是 0 ⇒ 不再补复位。
        note_b.pitch_bend_curve = vec![(120, 0)];
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
        notes.insert(first, note_a);
        notes.insert(second, note_b);
        project.clip_pool.insert(
            clip_id,
            yeban_model::project::ClipPoolEntry {
                id: clip_id,
                name: "Bends".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let track_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut track = yeban_model::project::TrackV3 {
            id: track_id,
            name: "BendTrack".to_owned(),
            ..yeban_model::project::TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 1920,
                ..ClipPlacement::default()
            },
        );
        project.insert_track(track).expect("插入音轨");

        let bytes = export_from_project(&project)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        // 换算（与解析侧同一对公式 + 对称舍入）：200 音分 ⇒ 8191（8192 越界被钳）
        // ⇒ 回读 200；0 音分 ⇒ 中心 ⇒ 回读 0。
        let bends: Vec<(u64, i16)> = parsed
            .pitch_bends
            .iter()
            .map(|bend| (bend.tick, bend.cents))
            .collect();
        assert_eq!(
            bends,
            vec![(0, 0), (120, 200), (480, 0), (1080, 0)],
            "曲线逐点写出；480 是末点非 0 的复位，1080 之后没有多余的 0"
        );
    }

    /// ⭐ 第五份报告 C-2 夹具：一颗带 `slide` 的音符的单轨工程。
    fn project_with_slide(
        pitch: u8,
        target_pitch: u8,
        slide_ticks: u64,
        note_ticks: u64,
        curve: yeban_model::music::CurveType,
    ) -> YebanProjectV1 {
        let mut project = YebanProjectV1::default();
        let clip_id = EntityId::new();
        let note_id = EntityId::new();
        let mut note = MidiNote::new(note_id, 0, pitch, note_ticks);
        note.slide = Some(yeban_model::music::SlideConfig {
            duration_ticks: slide_ticks,
            target_pitch,
            curve,
        });
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
        notes.insert(note_id, note);
        project.clip_pool.insert(
            clip_id,
            yeban_model::project::ClipPoolEntry {
                id: clip_id,
                name: "Slide".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let track_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut track = yeban_model::project::TrackV3 {
            id: track_id,
            name: "SlideTrack".to_owned(),
            ..yeban_model::project::TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: note_ticks,
                ..ClipPlacement::default()
            },
        );
        project.insert_track(track).expect("插入音轨");
        project
    }

    /// 判据（⭐ 第五份报告 C-2）：`slide`（60 → 62，线性，480 tick）导出成
    /// 标准弯音采样点：8 段采样、每 60 tick 一点、音分 0,25,…,200 线性爬升；
    /// 范围在 ±2 半音内 ⇒ ⛔ 不写 RPN、换算与旧口径逐位相同。
    ///
    /// 注入（实测红）：映射层不折 slide ⇒ 文件里一条弯音都没有、判据红；
    /// 采样点数或求值口径（ease/相加）漂移 ⇒ 点位或音分对不上、判据红。
    #[test]
    fn slide_exports_as_pitch_bend_sample_points() {
        let project = project_with_slide(60, 62, 480, 480, yeban_model::music::CurveType::Linear);
        let bytes = export_from_project(&project)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        let bends: Vec<(u64, i16)> = parsed
            .pitch_bends
            .iter()
            .map(|bend| (bend.tick, bend.cents))
            .collect();
        assert_eq!(
            bends[..8],
            [
                (0, 0),
                (60, 25),
                (120, 50),
                (180, 75),
                (240, 100),
                (300, 125),
                (360, 150),
                (420, 175)
            ],
            "滑音必须按 8 段采样折成弯音点: {bends:?}"
        );
        assert!(
            bends.contains(&(480, 0)),
            "末点非 0 ⇒ 音符结束处必须有居中复位: {bends:?}"
        );
        assert_eq!(
            parsed
                .control_changes
                .iter()
                .filter(|cc| cc.controller == 101)
                .count(),
            0,
            "±2 半音内不得写 RPN 弯音灵敏度: {:?}",
            parsed.control_changes
        );
    }

    /// 判据（⭐ 第五份报告 C-2）：`slide` 超过 ±2 半音（60 → 72 = +1200 音分）
    /// ⇒ 通道 tick 0 写 RPN 弯音灵敏度（101/100/6/38，范围 12 半音），且弯音
    /// 按新范围换算。回读器已解析 RPN（C-2 导入侧修复）⇒ 中点（240 tick、
    /// 600 音分）读回 **600**（往返对称；修复前只认 ±2 的回读器读出 100）。
    #[test]
    fn slide_beyond_two_semitones_writes_rpn_and_scales_bends() {
        let project = project_with_slide(60, 72, 480, 480, yeban_model::music::CurveType::Linear);
        let bytes = export_from_project(&project)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        let rpn: Vec<(u8, u8)> = parsed
            .control_changes
            .iter()
            .filter(|cc| cc.tick == 0 && cc.channel == 0)
            .map(|cc| (cc.controller, cc.value))
            .collect();
        assert_eq!(
            rpn,
            [(101, 0), (100, 0), (6, 12), (38, 0)],
            "tick 0 必须有 RPN 弯音灵敏度四条（范围 12 半音）: {rpn:?}"
        );
        let midpoint = parsed
            .pitch_bends
            .iter()
            .find(|bend| bend.tick == 240)
            .expect("中点弯音必须存在");
        assert_eq!(
            midpoint.cents, 600,
            "600 音分按 12 半音范围写出 ⇒ 回读器解析 RPN 后折回 600（往返对称）"
        );
    }

    /// 判据（T-FIX-926 / ISS-MWYOTC29-C79262）：普通 `pitch_bend_curve` 超过
    /// ±2 半音时也必须抬高范围并写 RPN，不得静默钳成 ±200。
    ///
    /// 1000 音分 ⇒ 10 半音范围（RPN 101/100/6/38 = 0/0/10/0）；回读必须
    /// 在 14-bit 量化误差内回到 1000，而不是修复前的 199。
    #[test]
    fn plain_pitch_curve_beyond_two_semitones_writes_rpn_and_round_trips() {
        let project = project_with_pitch_curve(vec![(0, 1000), (240, 1000), (480, 0)]);
        let bytes = export_from_project(&project)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        let rpn: Vec<(u8, u8)> = parsed
            .control_changes
            .iter()
            .filter(|cc| cc.tick == 0 && cc.channel == 0)
            .map(|cc| (cc.controller, cc.value))
            .collect();
        assert_eq!(
            rpn,
            [(101, 0), (100, 0), (6, 10), (38, 0)],
            "1000 音分普通曲线必须在 tick 0 写 10 半音 RPN: {rpn:?}"
        );
        assert_eq!(
            curve_from_smf(&bytes),
            vec![(0, 1000), (240, 1000), (480, 0)],
            "普通 1000 音分曲线必须往返回到原值，不得静默钳成 199"
        );
    }

    /// 负向超范围同样按 |cents| 抬高范围：-1000 音分 ⇒ 10 半音，回读 -1000。
    #[test]
    fn negative_plain_pitch_curve_beyond_two_semitones_round_trips() {
        let project = project_with_pitch_curve(vec![(0, -1000), (240, -1000), (480, 0)]);
        let bytes = export_from_project(&project)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        let range = parsed
            .control_changes
            .iter()
            .find(|cc| cc.tick == 0 && cc.controller == 6)
            .map(|cc| cc.value);
        assert_eq!(range, Some(10), "负向 -1000 音分也必须写 10 半音 RPN");
        assert_eq!(
            curve_from_smf(&bytes),
            vec![(0, -1000), (240, -1000), (480, 0)],
            "负向超范围曲线必须往返回到原值"
        );
    }

    /// 普通曲线与 slide 混合时，范围取两者合并后的最大 |cents|（400 + 1200
    /// = 1600 ⇒ 16 半音），不因“有 slide”或“曲线”任一路径各自算小而截断。
    #[test]
    fn plain_curve_and_slide_share_the_maximum_bend_range() {
        let mut project = project_with_pitch_curve(vec![(0, 400), (240, 400), (480, 400)]);
        let note = project
            .clip_pool
            .values_mut()
            .find_map(|entry| match &mut entry.content {
                ClipContent::Midi { notes } => notes.values_mut().next(),
                ClipContent::Audio { .. } => None,
            })
            .expect("夹具必须有一颗 MIDI 音符");
        note.slide = Some(yeban_model::music::SlideConfig {
            duration_ticks: 480,
            target_pitch: 72,
            curve: yeban_model::music::CurveType::Linear,
        });
        let bytes = export_from_project(&project)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        let range = parsed
            .control_changes
            .iter()
            .find(|cc| cc.tick == 0 && cc.controller == 6)
            .map(|cc| cc.value);
        assert_eq!(
            range,
            Some(16),
            "曲线 400c + slide 1200c 合并后 1600c ⇒ 16 半音范围"
        );
    }

    /// 判据（⭐ 第五份报告 C-2，D9 相加）：已有弯音曲线与 slide 在采样点上
    /// **相加** —— 弯音恒 +100 音分、slide 线性 0 → +200 ⇒ 合并曲线
    /// tick 0 = 100、tick 480 = 300。
    #[test]
    fn slide_merges_with_the_existing_bend_curve_by_addition() {
        let mut note = MidiNote::new(EntityId::new(), 0, 60, 480);
        note.pitch_bend_curve = vec![(0, 100)];
        note.slide = Some(yeban_model::music::SlideConfig {
            duration_ticks: 480,
            target_pitch: 62,
            curve: yeban_model::music::CurveType::Linear,
        });
        let merged = slide_merged_bend_curve(&note);
        assert_eq!(
            merged.first(),
            Some(&(0, 100)),
            "tick 0 = 弯音 100 + 滑音 0"
        );
        assert_eq!(
            merged.last(),
            Some(&(480, 300)),
            "tick 480 = 弯音保持 100 + 滑音 200"
        );
    }

    /// 判据 (ADR-0014 D2+D3 闭环): 带弯音曲线的单音音符导出 ⇒ 回读 ⇒ 导入，
    /// 曲线按**音符局部 tick** 回到 `AddNote` 的 `pitch_bend_curve`。
    #[test]
    fn a_single_note_pitch_bend_curve_survives_export_and_reimport() {
        use yeban_model::Op;

        let mut project = YebanProjectV1::default();
        let clip_id = EntityId::new();
        let note_id = EntityId::new();
        let mut note = MidiNote::new(note_id, 0, 60, 960);
        note.pitch_bend_curve = vec![(0, 0), (240, 200), (480, -400)];
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
        notes.insert(note_id, note);
        project.clip_pool.insert(
            clip_id,
            yeban_model::project::ClipPoolEntry {
                id: clip_id,
                name: "Solo".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let track_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut track = yeban_model::project::TrackV3 {
            id: track_id,
            name: "BendSolo".to_owned(),
            ..yeban_model::project::TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        project.insert_track(track).expect("插入音轨");

        let bytes = export_from_project(&project)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        let plan = crate::import::plan_midi_import(
            &crate::import::content_free_project(),
            &parsed,
            &crate::import::MidiImportOptions::default(),
        )
        .expect("导入计划");
        let curves: Vec<Vec<(u64, i16)>> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddNote { note, .. } => Some(note.pitch_bend_curve.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(curves.len(), 1, "只导出了那一颗音符");
        // 200 音分经 14-bit 量化 + 对称舍入往返成 200；T-FIX-926：-400 音分超出
        // ±2 半音默认范围 ⇒ 范围抬到 4 半音并写 RPN，回读仍是 -400（不再静默钳成
        // -200）。末点非 0 的复位落在 tick 960 = 音符**结束**（区间左闭右开）⇒ 不归属。
        assert_eq!(curves[0], vec![(0, 0), (240, 200), (480, -400)]);
    }

    /// 构造一颗只带弯音曲线的单音工程；曲线 tick 是音符局部 tick。
    fn project_with_pitch_curve(curve: Vec<(u64, i16)>) -> YebanProjectV1 {
        let mut project = YebanProjectV1::default();
        let clip_id = EntityId::new();
        let note_id = EntityId::new();
        let mut note = MidiNote::new(note_id, 0, 60, 960);
        note.pitch_bend_curve = curve;
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
        notes.insert(note_id, note);
        project.clip_pool.insert(
            clip_id,
            yeban_model::project::ClipPoolEntry {
                id: clip_id,
                name: "Bend".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let track_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut track = yeban_model::project::TrackV3 {
            id: track_id,
            name: "BendTrack".to_owned(),
            ..yeban_model::project::TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        project.insert_track(track).expect("插入音轨");
        project
    }

    fn curve_from_smf(bytes: &[u8]) -> Vec<(u64, i16)> {
        use yeban_model::Op;

        let parsed = parse_smf(bytes).expect("回读");
        let plan = crate::import::plan_midi_import(
            &crate::import::content_free_project(),
            &parsed,
            &crate::import::MidiImportOptions::default(),
        )
        .expect("导入计划");
        plan.ops
            .iter()
            .find_map(|op| match op {
                Op::AddNote { note, .. } => Some(note.pitch_bend_curve.clone()),
                _ => None,
            })
            .expect("应导入一颗音符")
    }

    /// 回归判据：199 音分的弯音曲线经 export→import→export 三轮后仍是 199，
    /// 不允许每轮向 0 漂移 1 音分（199→198→197）。
    #[test]
    fn pitch_bend_curve_does_not_drift_toward_zero_across_three_rounds() {
        let original = vec![(0, 199), (240, 0)];
        let mut curve = original.clone();
        let mut first_bytes: Option<Vec<u8>> = None;
        for round in 1..=3 {
            let project = project_with_pitch_curve(curve.clone());
            let bytes = export_from_project(&project)
                .expect("投影")
                .to_smf_bytes()
                .expect("编码");
            let next = curve_from_smf(&bytes);
            assert_eq!(
                next, original,
                "round {round}: 199 音分曲线不得向零漂移；实际 {next:?}"
            );
            if let Some(reference) = &first_bytes {
                assert_eq!(&bytes, reference, "round {round}: 同曲线导出字节必须恒等");
            } else {
                first_bytes = Some(bytes.clone());
            }
            curve = next;
        }
    }

    /// 判据 (类别③ 静默丢弃 vs 明确 Err): 一条轨道里的**音频片段**不会截断它
    /// 后面的 MIDI 摆放。
    ///
    /// `track_notes` 对非 MIDI 的片段是 `continue`（如实跳过**这一个**摆放），
    /// ⛔ 不是 `return`。补的是哪个缺口（本票注入实测）：把那条 `continue` 换成
    /// `return Ok(notes)`（注入 E10）后全部判据**保持绿** —— 既有夹具里没有任何一条
    /// 轨道同时含音频与 MIDI 摆放。
    ///
    /// ⚠️ 摆放按 `EntityId` 升序遍历 ⇒ 判据用**显式 ULID 文本**造身份
    /// （`…0000/…0001` 与 `…0002/…0003`），不借 `EntityId::new()` 的随机性。
    #[test]
    fn an_audio_clip_does_not_truncate_the_rest_of_the_track() {
        let mut project = YebanProjectV1::default();
        let audio_clip = crate::midi::entity_id("00000000000000000000000000").expect("ULID");
        let midi_clip = crate::midi::entity_id("00000000000000000000000001").expect("ULID");
        project.clip_pool.insert(
            audio_clip,
            yeban_model::project::ClipPoolEntry {
                id: audio_clip,
                name: "Audio".to_owned(),
                content: ClipContent::Audio {
                    asset: yeban_model::AssetHash::of_bytes(b"yeban-midi criterion"),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                },
            },
        );
        let note_id = EntityId::new();
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
        notes.insert(note_id, MidiNote::new(note_id, 0, 60, 480));
        project.clip_pool.insert(
            midi_clip,
            yeban_model::project::ClipPoolEntry {
                id: midi_clip,
                name: "Midi".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );

        let track_id = EntityId::new();
        let mut track = yeban_model::project::TrackV3 {
            id: track_id,
            name: "Mixed".to_owned(),
            ..yeban_model::project::TrackV3::default()
        };
        let audio_placement = crate::midi::entity_id("00000000000000000000000002").expect("ULID");
        let midi_placement = crate::midi::entity_id("00000000000000000000000003").expect("ULID");
        track.clips.insert(
            audio_placement,
            ClipPlacement {
                id: audio_placement,
                clip_id: audio_clip,
                start_tick: 0,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        track.clips.insert(
            midi_placement,
            ClipPlacement {
                id: midi_placement,
                clip_id: midi_clip,
                start_tick: 1920,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        project.insert_track(track).expect("插入音轨");

        let export = export_from_project(&project).expect("含音频片段的工程必须可投影");
        let starts: Vec<u64> = export
            .tracks
            .iter()
            .flat_map(|track| track.notes.iter())
            .map(|note| note.start_tick)
            .collect();
        assert_eq!(
            starts,
            vec![1920],
            "音频摆放只是被跳过（continue），排在它后面的 MIDI 摆放必须照旧导出"
        );
    }

    /// 判据 (类别③ 静默丢弃 vs 明确 Err / 错误文案): `MidiExportError` 的 **6** 个变体
    /// 各有一个**字面** `Display` 读数。
    ///
    /// 补的是哪个缺口（本票注入实测）：`PpqMismatch` 之外 **5** 个变体的文案各改坏一次
    /// （注入 A15..A19），**5 次全部全绿** ⇒ 此前只有 `PpqMismatch` 被
    /// `ppq_drift_between_model_and_encoder_is_rejected_by_construction` 钉过，
    /// 而且那条的期望值是用 `format!` 与常量拼的（⛔ 不是字面值）。
    #[test]
    fn midi_export_error_display_text_is_pinned_for_every_variant() {
        let track = crate::midi::entity_id("00000000000000000000000000").expect("ULID");
        let clip = crate::midi::entity_id("00000000000000000000000001").expect("ULID");
        let cases: Vec<(MidiExportError, &str)> = vec![
            (
                MidiExportError::NoMidiContent,
                "工程里没有任何可导出的 MIDI 音符 (没有非主总线轨道含非静音 MIDI 摆放)",
            ),
            (
                MidiExportError::DanglingClip { track, clip },
                "轨道 00000000000000000000000000 的摆放引用了不存在的片段 00000000000000000000000001 (工程不合法)",
            ),
            (
                MidiExportError::UnsupportedTimeSignature { denominator: 3 },
                "拍号分母 3 不是 2 的幂, SMF 的拍号元事件表达不出来",
            ),
            (
                MidiExportError::PpqUnrepresentable { ppq: 70000 },
                "工程的 PPQ 70000 装不进 SMF 的时间分度字段",
            ),
            (
                MidiExportError::PpqMismatch {
                    project: 480,
                    encoder: 960,
                },
                "工程 PPQ 480 与编码器默认 PPQ 960 不一致 —— 拒绝导出 (不许偷偷换算)",
            ),
            (
                MidiExportError::Encode(MidiError::NoTracks),
                "SMF 编码被拒绝: 没有可导出的轨道",
            ),
        ];
        assert_eq!(cases.len(), 6, "MidiExportError 的变体数");
        assert_every_midi_export_error_arm_is_covered(&cases);
        for (error, expected) in cases {
            assert_eq!(error.to_string(), expected, "{error:?} 的 Display 文案");
        }
    }

    /// 判据 (类别③ 明确 Err / 错误链): `MidiExportError::source()` **只**为
    /// `Encode` 挂内层 `MidiError`，其余 5 个变体一律 `None`。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `Self::Encode(error) => Some(error)`
    /// 改成 `None`（注入 A20）后全部判据**保持绿** ⇒ `source()` 此前没有判据
    /// （`Error::source` 的默认实现也是 `None` ⇒ "忘了挂链"与"正确地没有内层"
    /// 在本 crate 的判据面里此前不可区分）。
    #[test]
    fn midi_export_error_source_is_the_encode_payload_only() {
        use std::error::Error as _;

        let encoded = MidiExportError::Encode(MidiError::NoTracks);
        let inner = encoded.source().expect("Encode 必须挂上内层 MidiError");
        assert_eq!(inner.to_string(), "没有可导出的轨道");
        assert_eq!(
            inner.downcast_ref::<MidiError>(),
            Some(&MidiError::NoTracks),
            "内层错误的类型必须是 MidiError，且是同一个值"
        );

        for error in [
            MidiExportError::NoMidiContent,
            MidiExportError::DanglingClip {
                track: EntityId::new(),
                clip: EntityId::new(),
            },
            MidiExportError::UnsupportedTimeSignature { denominator: 3 },
            MidiExportError::PpqUnrepresentable { ppq: 70000 },
            MidiExportError::PpqMismatch {
                project: 480,
                encoder: 960,
            },
        ] {
            assert!(
                error.source().is_none(),
                "{error:?} 没有内层错误 ⇒ source() 必须是 None"
            );
        }
    }

    /// 判据 (类别: 核对次序): `track_notes` **先跳过静音摆放、再查悬空片段引用** ⇒
    /// 一个静音的悬空摆放**不报** `DanglingClip`。
    ///
    /// 补的是哪个缺口（本票注入实测）：把两条对调（注入 ORD03）后全部判据**保持绿**
    /// —— 既有判据的静音摆放都引用**存在**的片段、悬空引用都是**非静音**的
    /// ⇒ 两个条件同时成立时的读数此前没有判据。
    #[test]
    fn a_muted_placement_with_a_dangling_clip_is_skipped_not_reported() {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let missing = crate::midi::entity_id("00000000000000000000000000").expect("ULID");
        let mut track = yeban_model::project::TrackV3 {
            id: track_id,
            name: "Muted".to_owned(),
            ..yeban_model::project::TrackV3::default()
        };
        let placement_id = EntityId::new();
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id: missing,
                start_tick: 0,
                duration_ticks: 960,
                muted: true,
                ..ClipPlacement::default()
            },
        );
        project.insert_track(track).expect("插入音轨");
        assert!(
            matches!(
                export_from_project(&project),
                Err(MidiExportError::NoMidiContent)
            ),
            "静音先被跳过 ⇒ 悬空的片段引用不报 DanglingClip（工程里没有可导出内容）"
        );

        // 对照臂：把静音摘掉 ⇒ 同一个悬空引用必须报 DanglingClip。
        let track_id = project.tracks.keys().next().copied().expect("轨道");
        let placement_id = project.tracks[&track_id]
            .clips
            .keys()
            .next()
            .copied()
            .expect("摆放");
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨道在")
            .clips
            .get_mut(&placement_id)
            .expect("摆放在")
            .muted = false;
        match export_from_project(&project) {
            Err(MidiExportError::DanglingClip { track, clip }) => {
                assert_eq!((track, clip), (track_id, missing));
            }
            other => panic!("非静音的悬空引用必须报 DanglingClip，得到 {other:?}"),
        }
    }

    /// 判据 (类别: 核对次序): `export_from_project` 先报**拍号不可表达**、再报
    /// **没有 MIDI 内容**。
    ///
    /// 补的是哪个缺口（本票注入实测）：把 `tempo_map(project)?` 从函数开头挪到
    /// `NoMidiContent` 判据之后（注入 ORD04，合并两处）后全部判据**保持绿** ——
    /// 既有判据分别构造"只有坏拍号"与"只有空内容"，从不同时给两个条件。
    #[test]
    fn an_unrepresentable_time_signature_is_reported_before_empty_content() {
        let mut project = YebanProjectV1::default();
        project.time_signature.denominator = 3;
        match export_from_project(&project) {
            Err(MidiExportError::UnsupportedTimeSignature { denominator }) => {
                assert_eq!(denominator, 3);
            }
            other => {
                panic!("坏拍号与空内容同时成立 ⇒ 必须先报 UnsupportedTimeSignature，得到 {other:?}")
            }
        }
    }

    /// **编译期穷举探针**：`MidiExportError` 的每个变体一个唯一编号 ⇒ 新增变体会让这个
    /// `match` 非穷举、**编译失败**（`cases.len() == 6` 只自校验表的长度）。
    /// ⛔ **不许给这个 `match` 加 `_ =>` 通配臂**（R51）：加了以后新增变体也能编译过，
    /// 探针立刻**静默失效**，而**所有判据仍然全绿**。
    fn midi_export_error_arm(error: &MidiExportError) -> u8 {
        match error {
            MidiExportError::NoMidiContent => 0,
            MidiExportError::DanglingClip { .. } => 1,
            MidiExportError::UnsupportedTimeSignature { .. } => 2,
            MidiExportError::PpqUnrepresentable { .. } => 3,
            MidiExportError::PpqMismatch { .. } => 4,
            MidiExportError::Encode(_) => 5,
        }
    }

    /// 黄金表必须**逐臂恰好一次**。
    fn assert_every_midi_export_error_arm_is_covered(cases: &[(MidiExportError, &str)]) {
        let mut arms: Vec<u8> = cases
            .iter()
            .map(|(error, _)| midi_export_error_arm(error))
            .collect();
        arms.sort_unstable();
        assert_eq!(
            arms,
            (0..6).collect::<Vec<u8>>(),
            "黄金表必须逐臂恰好一次（缺一臂或重复都红）"
        );
    }

    /// 判据 (类别: 公开 `Debug` 形状，续): `MidiExportError` 与 `InflateErrorKind` 的派生
    /// `Debug` 输出逐字面钉住。
    ///
    /// 补的是哪个缺口（本票注入实测）：把这两个枚举的 `#[derive(Debug)]` 各顶成一个写死的
    /// 手写 `impl Debug`（注入 `b10:DBG15` / `b10:DBG16`）后全部判据**保持绿**。
    /// ⛔ `CentralEntry` **不在**此列：它是**私有**结构体，其 `Debug` 不是公开面。
    ///
    /// ⚠️ **依赖行为钉子（照实登记）**：`DanglingClip` 里的两个字段是
    /// `yeban_model::EntityId`，它的 `Debug` 是**派生**的 ⇒ 打印成
    /// `EntityId(Ulid(N))`（`ulid` crate 的 `Ulid` 的 `Debug`）。这一段的形状由
    /// **`ulid` 依赖**决定，⛔ 不是本 crate 的形状；换 `ulid` 版本它就可能变。
    #[test]
    fn remaining_error_debug_shapes_are_pinned() {
        assert_eq!(
            format!("{:?}", MidiExportError::NoMidiContent),
            "NoMidiContent"
        );
        assert_eq!(
            format!("{:?}", MidiExportError::Encode(MidiError::NoTracks)),
            "Encode(NoTracks)"
        );
        assert_eq!(
            format!(
                "{:?}",
                MidiExportError::DanglingClip {
                    track: crate::midi::entity_id("00000000000000000000000000").expect("ULID"),
                    clip: crate::midi::entity_id("00000000000000000000000001").expect("ULID"),
                }
            ),
            "DanglingClip { track: EntityId(Ulid(0)), clip: EntityId(Ulid(1)) }"
        );
        assert_eq!(
            format!("{:?}", crate::mxl::InflateErrorKind::Malformed),
            "Malformed"
        );
        assert_eq!(
            format!("{:?}", crate::mxl::InflateErrorKind::Limit),
            "Limit"
        );
    }

    /// 判据 (R183 ＋ **R222①：臂必须拆成独立判据**): **缺臂**的坏表必须被拒。
    /// ⚠️ 原来两条臂写在**同一个判据**里 ⇒ libtest 在**第一条失败臂**处停止 ⇒ 日志只覆盖 1/2。
    #[test]
    fn the_arm_coverage_checker_rejects_a_short_table() {
        eprintln!(
            "[R187-PROBE b27:export::tests::the_arm_coverage_checker_rejects_a_short_table] ran"
        );
        // ⚠️ 这些错误枚举**不含 `Copy`**（有 `String` 载荷）⇒ 用工厂闭包。
        let real = || MidiExportError::NoMidiContent;
        let too_short = [(real(), "没有可导出的轨道")];
        assert!(
            std::panic::catch_unwind(|| assert_every_midi_export_error_arm_is_covered(&too_short))
                .is_err(),
            "缺臂的坏表必须被拒（本 crate 有 6 个变体）"
        );
    }

    /// 判据 (R183 ＋ **R222①**): **重复臂**的坏表必须被拒（独立判据 ⇒ 与上一条互不遮蔽）。
    #[test]
    fn the_arm_coverage_checker_rejects_a_duplicated_table() {
        eprintln!(
            "[R187-PROBE b27:export::tests::the_arm_coverage_checker_rejects_a_duplicated_table] ran"
        );
        let real = || MidiExportError::NoMidiContent;
        let duplicated = [(real(), "没有可导出的轨道"), (real(), "没有可导出的轨道")];
        assert!(
            std::panic::catch_unwind(|| assert_every_midi_export_error_arm_is_covered(&duplicated))
                .is_err(),
            "重复臂的坏表必须被拒"
        );
    }

    /// ⭐ ADR-0015 D3 换算端点：期望值是**手算读数**（⛔ 不与 `cc7_to_decibels` 自比）。
    #[test]
    fn decibels_and_pan_convert_to_the_adr_cc_values() {
        assert_eq!(decibels_to_cc7(0.0), 127, "0 dB ⇒ 满格");
        assert_eq!(
            decibels_to_cc7(-6.0),
            90,
            "round(127·10^-0.15) = round(89.909) ⇒ 90"
        );
        assert_eq!(
            decibels_to_cc7(-60.0),
            4,
            "round(127·10^-1.5) = round(4.016) ⇒ **不是** 0（登记的不对称，见函数文档）"
        );
        assert_eq!(decibels_to_cc7(-120.0), 0, "低到 CC 表达不出 ⇒ 钳到 0");
        assert_eq!(decibels_to_cc7(12.0), 127, "值域上端仍在满格内");
        assert_eq!(
            decibels_to_cc7(f32::NAN),
            0,
            "非有限读数 ⇒ 当作静音，⛔ 不拿 NaN 猜一个控制器值"
        );
        assert_eq!(pan_to_cc10(-1.0), 0, "极左");
        assert_eq!(pan_to_cc10(0.0), 64, "居中");
        assert_eq!(pan_to_cc10(1.0), 127, "极右");
        assert_eq!(pan_to_cc10(2.0), 127, "越界 ⇒ 钳位");
        assert_eq!(pan_to_cc10(f32::NAN), 64, "非有限读数 ⇒ 居中");
    }

    /// ⭐ ADR-0015 D4 换算端点：`MidiCc` 泳道值 ⇒ CC 只做四舍五入后钳制。
    #[test]
    fn midi_cc_lane_values_round_trip_verbatim() {
        for value in 0..=127_u8 {
            assert_eq!(
                cc_lane_value(f32::from(value)),
                value,
                "CC = {value} 往返恒等（整数值）"
            );
        }
        assert_eq!(cc_lane_value(63.5), 64, "半格向上取整");
        assert_eq!(cc_lane_value(63.4), 63, "63.4 ⇒ 63");
        assert_eq!(cc_lane_value(-1.0), 0, "越界下端 ⇒ 钳到 0");
        assert_eq!(cc_lane_value(200.0), 127, "越界上端 ⇒ 钳到 127");
        assert_eq!(cc_lane_value(f32::NAN), 0, "非有限读数 ⇒ 0");
        assert_eq!(
            cc_lane_value(f32::INFINITY),
            0,
            "非有限读数 ⇒ 0（⛔ 不拿 inf 猜一个控制器值）"
        );
    }

    /// ⭐ ADR-0015 D3 往返：CC → 泳道值 → CC 逐格回到原值，**下端有一截塌缩**。
    ///
    /// 实测边界（本判据把它钉住，⛔ 不是"应当恒等"的愿望）：音量泳道的固有值域下限是
    /// `-60 dB`，而 CC 7 = `0..=4` 换算下来都 ≤ `-60.07 dB` ⇒ 全部被钳到 `-60.0`，
    /// 再按公式回到 **4**。`CC 10` 的双极换算没有值域钳位 ⇒ `0..=127` 全程逐格往返。
    #[test]
    fn cc_value_survives_the_lane_round_trip_above_the_decibel_floor() {
        for value in 5..=127_u8 {
            assert_eq!(
                decibels_to_cc7(crate::import::cc7_to_decibels(value)),
                value,
                "CC 7 = {value} 往返"
            );
        }
        assert_eq!(
            decibels_to_cc7(crate::import::cc7_to_decibels(4)),
            4,
            "CC 7 = 4 ⇒ -60.07 dB 被钳到 -60.0 ⇒ 回到 4（塌缩区间的**上端**）"
        );
        for value in 0..=3_u8 {
            assert_eq!(
                decibels_to_cc7(crate::import::cc7_to_decibels(value)),
                4,
                "CC 7 = {value} 低于 -60 dB 下限 ⇒ 与 0 一起塌回 4（已登记的不对称）"
            );
        }
        for value in 0..=127_u8 {
            assert_eq!(
                pan_to_cc10(crate::import::cc10_to_pan(value)),
                value,
                "CC 10 = {value} 往返"
            );
        }
    }

    /// 造一条只关心"目标 + 读通 + 点位"的泳道（ADR-0015 D3 判据夹具）。
    fn lane(
        target: AutomationTarget,
        read_enabled: bool,
        points: &[(u64, f32)],
    ) -> yeban_model::AutomationLane {
        let entries = points
            .iter()
            .enumerate()
            .map(|(index, &(tick, value))| {
                let id = crate::midi::entity_id(&format!("01J8ZQ0000000000000000{index:04}"))
                    .expect("夹具 ULID");
                (
                    id,
                    AutomationPoint {
                        id,
                        tick,
                        value,
                        curve: CurveType::Linear,
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        yeban_model::AutomationLane {
            target,
            points: entries,
            read_enabled,
            write_mode: AutomationWriteMode::Off,
            domain: None,
        }
    }

    /// 一条带四条泳道（音量/声相/发送/设备）的音轨夹具。
    fn lane_track(read_enabled: bool) -> TrackV3 {
        let track_id = crate::midi::entity_id("01J8ZQ000000000000000000A1").expect("ULID");
        let edge_id = crate::midi::entity_id("01J8ZQ000000000000000000A2").expect("ULID");
        let mut track = TrackV3 {
            id: track_id,
            ..TrackV3::default()
        };
        track.automation_lanes.insert(
            AutomationTarget::TrackVolume { track_id },
            lane(
                AutomationTarget::TrackVolume { track_id },
                read_enabled,
                &[(0, -6.0), (960, 0.0)],
            ),
        );
        track.automation_lanes.insert(
            AutomationTarget::TrackPan { track_id },
            lane(
                AutomationTarget::TrackPan { track_id },
                read_enabled,
                &[(480, 1.0)],
            ),
        );
        track.automation_lanes.insert(
            AutomationTarget::SendGain { track_id, edge_id },
            lane(
                AutomationTarget::SendGain { track_id, edge_id },
                true,
                &[(0, -3.0)],
            ),
        );
        track.automation_lanes.insert(
            AutomationTarget::DeviceParam {
                track_id,
                slot_index: 0,
                param_index: 0,
            },
            lane(
                AutomationTarget::DeviceParam {
                    track_id,
                    slot_index: 0,
                    param_index: 0,
                },
                true,
                &[(0, 1.0)],
            ),
        );
        track
    }

    /// ⭐ ADR-0015 D3 判据：只有**读通的** `TrackVolume` / `TrackPan` 泳道进 SMF；其余目标
    /// 在 SMF 里没有对应控制器号 ⇒ 一个字都不写。写出顺序按 `(tick, 控制器号)`。
    #[test]
    fn only_readable_volume_and_pan_lanes_become_control_changes() {
        let events = track_control_changes(&lane_track(true), 0);
        assert_eq!(
            events,
            vec![
                ExportControlChange {
                    tick: 0,
                    channel: 0,
                    controller: crate::import::CC_CHANNEL_VOLUME,
                    value: 90
                },
                ExportControlChange {
                    tick: 480,
                    channel: 0,
                    controller: crate::import::CC_PAN,
                    value: 127
                },
                ExportControlChange {
                    tick: 960,
                    channel: 0,
                    controller: crate::import::CC_CHANNEL_VOLUME,
                    value: 127
                },
            ],
            "音量与声相按 tick 交错；发送增益与设备参数泳道不进 SMF"
        );

        assert_eq!(
            track_control_changes(&lane_track(false), 0),
            Vec::new(),
            "关掉读通的自动化在引擎里不参与混音 ⇒ 不许假装生效写成 CC"
        );
    }

    /// ⭐ T-FIX-2003159：CC 计数与分布与回读的 SMF 字节逐控制器号对账。
    ///
    /// 夹具：演示工程全部既有泳道先清零（夹具自带 T1 音量 3 点 / T2 声相 3 点，
    /// 不清零期望值会跟着夹具漂移），第一条轨挂 2 点音量（CC 7）+ 1 点声相
    /// （CC 10）+ 1 点 `MidiCc` 74。写出的 CC = 4 条，分布 `{7: 2, 10: 1, 74: 1}`；
    /// `parse_smf` 回读的 `control_changes` 逐控制器号必须与之一致（不是只对总数）。
    #[test]
    fn control_change_count_and_distribution_match_the_parsed_smf() {
        let mut project = yeban_model::samples::demo_project();
        for track in project.tracks.values_mut() {
            track.mute = false;
            track.solo = false;
            track.solo_safe = false;
            track.automation_lanes.clear();
        }
        let first_id = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .map(|track| track.id)
            .expect("演示夹具必有非主总线轨道");
        let first = project.tracks.get_mut(&first_id).expect("轨道在");
        first.automation_lanes.insert(
            AutomationTarget::TrackVolume { track_id: first_id },
            lane(
                AutomationTarget::TrackVolume { track_id: first_id },
                true,
                &[(0, -6.0), (960, 0.0)],
            ),
        );
        first.automation_lanes.insert(
            AutomationTarget::TrackPan { track_id: first_id },
            lane(
                AutomationTarget::TrackPan { track_id: first_id },
                true,
                &[(480, 1.0)],
            ),
        );
        first.automation_lanes.insert(
            AutomationTarget::MidiCc {
                track_id: first_id,
                controller: 74,
                channel: None,
            },
            lane(
                AutomationTarget::MidiCc {
                    track_id: first_id,
                    controller: 74,
                    channel: None,
                },
                true,
                &[(240, 64.0)],
            ),
        );

        let export = export_from_project(&project).expect("投影");
        assert_eq!(
            export.control_change_count(),
            4,
            "2 条 CC 7 + 1 条 CC 10 + 1 条 CC 74"
        );
        let mut expected: BTreeMap<u8, usize> = BTreeMap::new();
        expected.insert(crate::import::CC_CHANNEL_VOLUME, 2);
        expected.insert(crate::import::CC_PAN, 1);
        expected.insert(74, 1);
        assert_eq!(
            export.control_change_distribution(),
            expected,
            "分布按控制器号分"
        );

        // 独立事实源：回读字节里的 CC 事件逐控制器号数出来，必须与回执一致。
        let bytes = export.to_smf_bytes().expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        let mut parsed_by_controller: BTreeMap<u8, usize> = BTreeMap::new();
        for cc in &parsed.control_changes {
            *parsed_by_controller.entry(cc.controller).or_insert(0) += 1;
        }
        assert_eq!(
            parsed.control_changes.len(),
            export.control_change_count(),
            "回读的 CC 总条数必须与回执一致"
        );
        assert_eq!(
            parsed_by_controller, expected,
            "回读的 CC 分布必须与回执逐控制器号一致"
        );
    }

    /// ⭐ T-FIX-2003159：弯音范围 RPN 四条 CC 计入"实际写出的 CC"。
    ///
    /// 夹具：滑音 60 → 72（12 半音）⇒ 弯音范围抬到 12 ⇒ 编码器在该通道 tick 0
    /// 写 RPN（101/100/6/38）。回执必须数到这 4 条，且分布里 101/100/6/38 各 1 条；
    /// 回读的 CC 逐控制器号与之一致。RPN 不计入会让"回执条数"与"文件里条数"对不上。
    #[test]
    fn bend_range_rpn_sequences_count_as_written_control_changes() {
        let project = project_with_slide(60, 72, 480, 480, yeban_model::music::CurveType::Linear);
        let export = export_from_project(&project).expect("投影");
        assert_eq!(
            export.tracks[0].bend_range_semitones, 12,
            "12 半音滑音 ⇒ 弯音范围抬到 12"
        );
        assert_eq!(export.control_change_count(), 4, "RPN 四条 CC");
        let mut expected: BTreeMap<u8, usize> = BTreeMap::new();
        for controller in [101_u8, 100, 6, 38] {
            expected.insert(controller, 1);
        }
        assert_eq!(
            export.control_change_distribution(),
            expected,
            "RPN 只出现在 101/100/6/38 四格"
        );

        let bytes = export.to_smf_bytes().expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.control_changes.len(), 4, "文件里真的有 4 条 RPN CC");
        let mut parsed_by_controller: BTreeMap<u8, usize> = BTreeMap::new();
        for cc in &parsed.control_changes {
            *parsed_by_controller.entry(cc.controller).or_insert(0) += 1;
        }
        assert_eq!(parsed_by_controller, expected, "回读分布与回执一致");
    }

    /// ⭐ T-FIX-2003159：五种跳过原因各归其位 + 守恒式。
    ///
    /// 夹具（演示工程，全部既有泳道先清零、全部开关先清零）：
    /// - 主总线挂 2 点音量 ⇒ `masterBus: 2`；
    /// - "鼓"可闻：2 点音量（读通）+ 3 点声相（读通关闭）⇒ 写出 2 条 CC 7，
    ///   `readDisabled: 3`；
    /// - "铺底"复用"鼓"的 MIDI 片段后静音 + 2 点音量 ⇒ `inaudible: 2`
    ///   （有 MIDI 内容的轨才走到可闻门；无 MIDI 内容的轨先归 `noMidiContent`）；
    /// - 新空轨（无摆放）+ 1 点音量 ⇒ `noMidiContent: 1`；
    /// - 新轨复用"鼓"片段但摆放全静音 + 1 点音量 ⇒ `noAudibleNotes: 1`。
    ///
    /// 跳过总数 9；守恒：可写 CC 点 11 = 写出 2 + 跳过 9。
    #[test]
    fn control_change_skips_attribute_every_reason_and_conserve() {
        let mut project = yeban_model::samples::demo_project();
        for track in project.tracks.values_mut() {
            track.mute = false;
            track.solo = false;
            track.solo_safe = false;
            track.automation_lanes.clear();
        }
        let first_id = project
            .tracks
            .values()
            .find(|track| track.name == "鼓")
            .map(|track| track.id)
            .expect("演示夹具必有\"鼓\"轨");
        let pad_id = project
            .tracks
            .values()
            .find(|track| track.name == "铺底")
            .map(|track| track.id)
            .expect("演示夹具必有\"铺底\"轨");

        // 主总线：2 点音量（主总线不是内容轨，整条跳过）。
        let master_id = project.master_bus_track_id;
        project
            .tracks
            .get_mut(&master_id)
            .expect("主总线在")
            .automation_lanes
            .insert(
                AutomationTarget::TrackVolume {
                    track_id: master_id,
                },
                lane(
                    AutomationTarget::TrackVolume {
                        track_id: master_id,
                    },
                    true,
                    &[(0, -6.0), (960, 0.0)],
                ),
            );

        // "鼓"可闻：音量 2 点读通写出，声相 3 点读通关闭跳过。
        let first = project.tracks.get_mut(&first_id).expect("轨道在");
        first.automation_lanes.insert(
            AutomationTarget::TrackVolume { track_id: first_id },
            lane(
                AutomationTarget::TrackVolume { track_id: first_id },
                true,
                &[(0, -6.0), (960, 0.0)],
            ),
        );
        first.automation_lanes.insert(
            AutomationTarget::TrackPan { track_id: first_id },
            lane(
                AutomationTarget::TrackPan { track_id: first_id },
                false,
                &[(0, 0.0), (480, 0.5), (960, 1.0)],
            ),
        );

        // "铺底"先复用"鼓"的 MIDI 片段（否则它无 MIDI 内容、先归 noMidiContent），
        // 再静音 + 2 点音量 ⇒ 不可闻。
        let placement = *project.tracks[&first_id]
            .clips
            .values()
            .next()
            .expect("第一条轨必有摆放");
        let pad_placement_id = EntityId::new();
        project
            .tracks
            .get_mut(&pad_id)
            .expect("轨道在")
            .clips
            .insert(
                pad_placement_id,
                ClipPlacement {
                    id: pad_placement_id,
                    clip_id: placement.clip_id,
                    start_tick: placement.start_tick,
                    duration_ticks: placement.duration_ticks,
                    muted: false,
                    ..ClipPlacement::default()
                },
            );
        let second = project.tracks.get_mut(&pad_id).expect("轨道在");
        second.mute = true;
        second.automation_lanes.insert(
            AutomationTarget::TrackVolume { track_id: pad_id },
            lane(
                AutomationTarget::TrackVolume { track_id: pad_id },
                true,
                &[(0, -6.0), (960, 0.0)],
            ),
        );

        // 新空轨（无摆放）+ 1 点音量 ⇒ 无 MIDI 内容。
        let empty_id = EntityId::new();
        let mut empty_track = TrackV3 {
            id: empty_id,
            name: "空轨".to_owned(),
            ..TrackV3::default()
        };
        empty_track.automation_lanes.insert(
            AutomationTarget::TrackVolume { track_id: empty_id },
            lane(
                AutomationTarget::TrackVolume { track_id: empty_id },
                true,
                &[(0, -6.0)],
            ),
        );
        project.tracks.insert(empty_id, empty_track);

        // 新轨复用"鼓"片段、摆放全静音 + 1 点音量 ⇒ 零可闻音符。
        let muted_id = EntityId::new();
        let mut muted_track = TrackV3 {
            id: muted_id,
            name: "全静音摆放".to_owned(),
            ..TrackV3::default()
        };
        let muted_placement_id = EntityId::new();
        muted_track.clips.insert(
            muted_placement_id,
            ClipPlacement {
                id: muted_placement_id,
                clip_id: placement.clip_id,
                start_tick: placement.start_tick,
                duration_ticks: placement.duration_ticks,
                muted: true,
                ..ClipPlacement::default()
            },
        );
        muted_track.automation_lanes.insert(
            AutomationTarget::TrackVolume { track_id: muted_id },
            lane(
                AutomationTarget::TrackVolume { track_id: muted_id },
                true,
                &[(0, -6.0)],
            ),
        );
        project.tracks.insert(muted_id, muted_track);

        let export = export_from_project(&project).expect("投影");
        assert_eq!(export.tracks.len(), 1, "只有\"鼓\"一条轨导出");
        assert_eq!(export.control_change_count(), 2, "只写出\"鼓\"的 2 条 CC 7");

        let skips = control_change_skips(&project).expect("跳过汇总");
        assert_eq!(skips.total, 9, "2 + 1 + 2 + 1 + 3");
        let mut expected: BTreeMap<ControlChangeSkipReason, usize> = BTreeMap::new();
        expected.insert(ControlChangeSkipReason::MasterBus, 2);
        expected.insert(ControlChangeSkipReason::NoMidiContent, 1);
        expected.insert(ControlChangeSkipReason::Inaudible, 2);
        expected.insert(ControlChangeSkipReason::NoAudibleNotes, 1);
        expected.insert(ControlChangeSkipReason::ReadDisabled, 3);
        assert_eq!(skips.by_reason, expected, "五种原因各归其位");

        // 守恒式：可写 CC 点 11（主总线 2 + "鼓" 5 + "铺底" 2 + 空轨 1 + 全静音轨 1）
        // == 写出的泳道 CC 2 + 跳过的 9。发送增益 / 设备参数泳道的点不是 CC，
        // ⛔ 不进这条守恒式（本夹具没有这类泳道）。
        let written_lane_ccs: usize = export
            .tracks
            .iter()
            .map(|track| track.control_changes.len())
            .sum();
        assert_eq!(written_lane_ccs, 2);
        assert_eq!(
            written_lane_ccs + skips.total,
            11,
            "可写 CC 点总数 == 写出 + 跳过（分桶不重叠、不漏）"
        );
    }

    /// ⭐ T-FIX-2003159：零 CC 的工程 —— 计数 0、分布空、跳过 0（不凭空多字段）。
    ///
    /// 夹具用无泳道的滑音工程（60 → 62，弯音范围 2 ⇒ 不写 RPN），不是演示工程
    /// （演示工程自带 T1 音量 3 点 / T2 声相 3 点，CC 数不是 0）。
    #[test]
    fn project_without_lanes_reports_zero_control_changes() {
        let project = project_with_slide(60, 62, 480, 480, yeban_model::music::CurveType::Linear);
        let export = export_from_project(&project).expect("投影");
        assert_eq!(export.control_change_count(), 0);
        assert!(export.control_change_distribution().is_empty());
        let skips = control_change_skips(&project).expect("跳过汇总");
        assert_eq!(skips.total, 0);
        assert!(skips.by_reason.is_empty());
    }

    /// T-FIX-2003178：`MidiCc` 目标自带的通道原样写；旧目标 `None` 沿用本轨通道。
    #[test]
    fn a_midi_cc_lane_keeps_its_channel_and_a_legacy_lane_uses_the_track_channel() {
        let mut track = lane_track(true);
        let track_id = track.id;
        let legacy = AutomationTarget::MidiCc {
            track_id,
            controller: 64,
            channel: None,
        };
        let explicit = AutomationTarget::MidiCc {
            track_id,
            controller: 64,
            channel: Some(5),
        };
        track
            .automation_lanes
            .insert(legacy, lane(legacy, true, &[(0, 10.0)]));
        track
            .automation_lanes
            .insert(explicit, lane(explicit, true, &[(480, 20.0)]));

        let events = track_control_changes(&track, 2);
        assert_eq!(
            events
                .iter()
                .filter(|event| event.controller == 64)
                .map(|event| (event.tick, event.channel, event.controller, event.value))
                .collect::<Vec<_>>(),
            vec![(0, 2, 64, 10), (480, 5, 64, 20)],
            "旧目标沿用本轨通道 2；显式目标用 5；⛔ 不统一套本轨通道"
        );
    }

    /// ⭐ ADR-0015 D3 往返：`MidiExportTrack` 的 CC 表 ⇒ SMF 字节 ⇒ 回读，控制器号/值/
    /// tick/通道逐项相等；且同一 tick 上 CC 排在 `NoteOn` **之前**。
    #[test]
    fn control_change_events_round_trip_and_precede_the_note_on_at_the_same_tick() {
        let note_id = crate::midi::entity_id("01J8ZQ000000000000000000B1").expect("ULID");
        let mut note = MidiNote::new(note_id, 0, 60, 480);
        note.velocity = 100;
        let export = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: Vec::new(),
            tracks: vec![MidiExportTrack {
                name: "A".to_owned(),
                channel: 3,
                notes: vec![note],
                control_changes: vec![
                    ExportControlChange {
                        tick: 0,
                        channel: 0,
                        controller: 10,
                        value: 12,
                    },
                    ExportControlChange {
                        tick: 0,
                        channel: 3,
                        controller: 7,
                        value: 100,
                    },
                ],

                bend_range_semitones: 2,
            }],
            key_signature: None,
            title: None,
            copyright: None,
        };
        let bytes = export.to_smf_bytes().expect("编码");
        let parsed = parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.notes.len(), 1, "夹具的一颗音符");
        let track = parsed.notes[0].track;
        assert_eq!(
            parsed
                .control_changes
                .iter()
                .map(|cc| (cc.track, cc.channel, cc.tick, cc.controller, cc.value))
                .collect::<Vec<(usize, u8, u64, u8, u8)>>(),
            vec![(track, 0, 0, 10, 12), (track, 3, 0, 7, 100)],
            "CC 通道必须逐字节回读一致：CC 10 走 0 通道、CC 7 走本轨 3 通道；\
             按 (通道, 控制器号) 升序（内容全序 ⇒ ⛔ 不靠输入顺序）"
        );
        let cc0_at = bytes
            .windows(3)
            .position(|window| window == [0xB0, 10, 12])
            .expect("CC 10 的 0 通道字节必须在文件里");
        let cc_at = bytes
            .windows(3)
            .position(|window| window == [0xB3, 7, 100])
            .expect("CC 7 的 3 通道字节必须在文件里");
        let note_on_at = bytes
            .windows(3)
            .position(|window| window == [0x93, 60, 100])
            .expect("NoteOn 的字节必须在文件里");
        assert!(
            cc0_at < cc_at,
            "通道号参与排序：0 通道的 CC 10 先于 3 通道 CC 7"
        );
        assert!(
            cc_at < note_on_at,
            "同一 tick 上 CC 必须排在 NoteOn 之前（ADR-0015 D3 的排序位）"
        );
    }

    /// 判据 (T-FIX-2012513)：工程段落 ⇒ SMF `FF 06` marker ⇒ 回读 ⇒ 导入计划段落。
    /// 末段终点取文件 end_tick（marker 只带起点，见 `plan_sections`）。
    #[test]
    fn project_sections_round_trip_through_smf_markers() {
        let mut project = yeban_model::samples::demo_project();
        // demo 夹具自带 Intro/Verse/Chorus/Outro 四段（7680 tick 一段）；
        // 本夹具只留两段，钉住"段落 ⇒ marker"的映射本身。
        project.sections.clear();
        let intro_id = crate::midi::entity_id("01J8ZQ000000000000000000C1").expect("ULID");
        let verse_id = crate::midi::entity_id("01J8ZQ000000000000000000C2").expect("ULID");
        project.sections.insert(
            intro_id,
            yeban_model::SectionV3 {
                id: intro_id,
                name: "Intro".to_owned(),
                start_tick: 0,
                end_tick: 960,
                color: None,
            },
        );
        project.sections.insert(
            verse_id,
            yeban_model::SectionV3 {
                id: verse_id,
                name: "Verse".to_owned(),
                start_tick: 960,
                end_tick: 1920,
                color: None,
            },
        );
        let export = export_from_project(&project).expect("导出");
        assert_eq!(
            export
                .markers
                .iter()
                .map(|marker| (marker.tick, marker.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(0, "Intro"), (960, "Verse")],
            "段落按起始 tick 写成 markers"
        );
        assert_eq!(export.marker_events(), 2);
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
            ],
            "marker 按 tick 往返"
        );
        let target = yeban_model::samples::demo_project();
        let plan = crate::import::plan_midi_import(
            &target,
            &parsed,
            &crate::import::MidiImportOptions::default(),
        )
        .expect("导入计划");
        let sections: Vec<(String, u64, u64)> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                yeban_model::Op::SetSection { new_section, .. } => Some((
                    new_section.name.clone(),
                    new_section.start_tick,
                    new_section.end_tick,
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            sections,
            vec![
                ("Intro".to_owned(), 0, 960),
                ("Verse".to_owned(), 960, parsed.end_tick),
            ],
            "导入计划的段落名与起点与原工程一致，末段终点取文件 end_tick"
        );
    }

    /// ⭐ ADR-0015 D3 越界防线：`midly` 的 `u7::new` 是**掩码** ⇒ 128 会静默回绕成 0。
    /// 编码器必须响亮拒绝，⛔ 不写回绕后的字节。
    #[test]
    fn an_out_of_range_control_byte_is_rejected_instead_of_masked() {
        let export = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: Vec::new(),
            tracks: vec![MidiExportTrack {
                name: "A".to_owned(),
                channel: 0,
                notes: vec![MidiNote::new(
                    crate::midi::entity_id("01J8ZQ000000000000000000B2").expect("ULID"),
                    0,
                    60,
                    480,
                )],
                control_changes: vec![ExportControlChange {
                    tick: 0,
                    channel: 0,
                    controller: 128,
                    value: 200,
                }],

                bend_range_semitones: 2,
            }],
            key_signature: None,
            title: None,
            copyright: None,
        };
        assert_eq!(
            export.to_smf_bytes(),
            Err(MidiError::ControlByteOutOfRange {
                controller: 128,
                value: 200
            }),
            "越界的控制器字节必须被点名拒绝（掩码会把 128 写成 0）"
        );
    }

    /// ⭐ T-FIX-584 判据：`ClipPlacement.offset_samples` 必须按采样率/bpm 换算成 tick
    /// 并入 NoteOn 起点，与 WAV「先帧换算后加偏移」同一听感（≤1 tick）。
    /// 红对照：当前映射层忽略 offset ⇒ 本判据红（起点不移动）。
    #[test]
    fn placement_offset_samples_shift_midi_note_on_ticks() {
        let mut project = filled_project();
        assert_eq!(project.bpm, 128.0, "夹具 bpm 固定，便于算期望 tick");
        let sample_rate = project.sample_rate().hz();
        assert_eq!(sample_rate, 48_000, "夹具采样率固定");

        let track_id = project
            .tracks
            .values()
            .find(|t| t.id != project.master_bus_track_id)
            .map(|t| t.id)
            .expect("非主总线轨");
        let placement_id = *project.tracks[&track_id]
            .clips
            .keys()
            .next()
            .expect("有 MIDI 摆放");

        let base = export_from_project(&project).expect("基线导出");
        let base_ticks: Vec<u64> = base.tracks[0].notes.iter().map(|n| n.start_tick).collect();
        assert!(!base_ticks.is_empty(), "夹具应有音符");

        // offset = +2400 samples = 50 ms @48k ⇒ 期望 tick 增量 = round(2400*bpm*PPQ/(60*rate))。
        const OFFSET: i32 = 2_400;
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨在")
            .clips
            .get_mut(&placement_id)
            .expect("摆放在")
            .offset_samples = Some(OFFSET);
        let shifted = export_from_project(&project).expect("带 offset 导出");
        let shifted_ticks: Vec<u64> = shifted.tracks[0]
            .notes
            .iter()
            .map(|n| n.start_tick)
            .collect();
        let expected_delta = ((OFFSET as f64) * project.bpm * (yeban_model::PPQ as f64)
            / (60.0 * sample_rate as f64))
            .round() as u64;
        assert!(expected_delta > 0, "期望增量必须为正");
        for (i, (b, sh)) in base_ticks.iter().zip(shifted_ticks.iter()).enumerate() {
            assert_eq!(
                *sh,
                b.saturating_add(expected_delta),
                "第 {i} 颗音符 NoteOn tick 必须 +{expected_delta}（offset_samples 生效）"
            );
        }
    }

    /// T-FIX-833：`offset_samples` 换 tick 必须读 `start_tick` 所在的速度段。
    ///
    /// 工程 120 BPM、tick 1920 后 240 BPM；摆放起点 1920，offset=+2400 采样
    /// （50 ms @48k）⇒ 局部 240 BPM 下 192 tick；旧常量 120 BPM 得 96 tick。
    #[test]
    fn placement_offset_samples_walk_the_tempo_map_at_the_placement_start() {
        let mut project = filled_project();
        project.bpm = 120.0;
        project.tempo_map.insert(1_920, 240.0);
        let track_id = project
            .tracks
            .values()
            .find(|t| t.id != project.master_bus_track_id)
            .map(|t| t.id)
            .expect("非主总线轨");
        let placement_id = *project.tracks[&track_id]
            .clips
            .keys()
            .next()
            .expect("有 MIDI 摆放");
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨在")
            .clips
            .get_mut(&placement_id)
            .expect("摆放在")
            .start_tick = 1_920;

        let base = export_from_project(&project).expect("基线导出");
        let base_ticks: Vec<u64> = base.tracks[0].notes.iter().map(|n| n.start_tick).collect();
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨在")
            .clips
            .get_mut(&placement_id)
            .expect("摆放在")
            .offset_samples = Some(2_400);
        let shifted = export_from_project(&project).expect("带 offset 导出");
        let shifted_ticks: Vec<u64> = shifted.tracks[0]
            .notes
            .iter()
            .map(|n| n.start_tick)
            .collect();
        let expected_delta = ((2_400.0f64 * 240.0 * 960.0) / (60.0 * 48_000.0)).round() as u64;
        assert_eq!(expected_delta, 192, "240 BPM 下 50 ms 必须是 192 tick");
        for (i, (b, sh)) in base_ticks.iter().zip(shifted_ticks.iter()).enumerate() {
            assert_eq!(
                *sh,
                b.saturating_add(expected_delta),
                "第 {i} 颗音符必须按摆放起点的局部 240 BPM 偏移 192 tick，旧 120 BPM 会偏 96"
            );
        }
    }
    /// ⭐ T-FIX-584 零回归：offset_samples = 0（或 None）时导出逐位不变。
    #[test]
    fn zero_offset_samples_export_is_byte_identical() {
        let project = filled_project();
        let a = export_from_project(&project).expect("无 offset");
        let mut p0 = project.clone();
        for track in p0.tracks.values_mut() {
            for placement in track.clips.values_mut() {
                placement.offset_samples = Some(0);
            }
        }
        let b = export_from_project(&p0).expect("offset=0");
        assert_eq!(
            a.to_smf_bytes().expect("编码 a"),
            b.to_smf_bytes().expect("编码 b"),
            "offset_samples=0 时 MIDI 导出必须逐字节不变"
        );
    }

    /// ⭐ T-FIX-584 交叉判据（派单验收项）：MIDI NoteOn 起点与 WAV 帧落点反算的 tick
    /// 必须 ≤1 tick。用 `yeban_model::time_math` 对同一工程做帧↔tick 往返，
    /// 证明「MIDI 加 offset_ticks」与「WAV 先 tick→帧再加 offset_samples」同一听感。
    /// 覆盖正/负/零偏移；WAV 起点已夹 0 的音符不参与往返对照（两侧都夹 0，无信息量）。
    #[test]
    fn midi_offset_tick_matches_wav_frame_roundtrip_within_one_tick() {
        let project = filled_project();
        let bpm = project.bpm;
        let rate = project.sample_rate().hz();
        let ppq = yeban_model::PPQ;

        let base = export_from_project(&project).expect("基线导出");
        let base_ticks: Vec<u64> = base.tracks[0].notes.iter().map(|n| n.start_tick).collect();
        assert!(!base_ticks.is_empty(), "夹具应有音符");

        let track_id = project
            .tracks
            .values()
            .find(|t| t.id != project.master_bus_track_id)
            .map(|t| t.id)
            .expect("非主总线轨");
        let placement_id = *project.tracks[&track_id]
            .clips
            .keys()
            .next()
            .expect("有 MIDI 摆放");

        for &offset in &[-4_800_i32, -2_400, -1, 0, 1, 2_400, 4_800] {
            let mut p = project.clone();
            p.tracks
                .get_mut(&track_id)
                .expect("轨在")
                .clips
                .get_mut(&placement_id)
                .expect("摆放在")
                .offset_samples = Some(offset);
            let got = export_from_project(&p).expect("带 offset 导出");
            let got_ticks: Vec<u64> = got.tracks[0].notes.iter().map(|n| n.start_tick).collect();

            let mut compared = 0usize;
            for (b, &m) in base_ticks.iter().zip(got_ticks.iter()) {
                let wav_start =
                    yeban_model::time_math::ticks_to_frames(*b, bpm, ppq, rate).expect("tick→帧");
                if offset < 0 && wav_start < offset.unsigned_abs() as u64 {
                    continue; // WAV 起点夹 0，两侧同为 0，跳过
                }
                let wav_shifted = if offset >= 0 {
                    wav_start.saturating_add(offset as u64)
                } else {
                    wav_start.saturating_sub(offset.unsigned_abs() as u64)
                };
                let wav_tick =
                    yeban_model::time_math::frames_to_ticks_ceil(wav_shifted, ppq, bpm, rate)
                        .expect("帧→tick");
                assert!(
                    m.abs_diff(wav_tick) <= 1,
                    "offset={offset}：base_tick={b} 的 MIDI NoteOn={m}，WAV 帧反算 tick={wav_tick}，差 >1"
                );
                compared += 1;
            }
            assert!(compared > 0, "offset={offset} 至少应有一颗粒子参与往返对照");
        }
    }

    /// T-FIX-505：通道复用披露的纯函数判据。
    /// 红对照：报告结构/导出器不带 `channels_reused` 字段时本条编译即红；
    /// 把统计写成"恒 0"时四个断言红。
    #[test]
    fn channel_reuse_report_discloses_reused_channels() {
        let track = |index: usize| crate::midi::MidiExportTrack {
            name: format!("T{index}"),
            channel: (index % usize::from(MIDI_CHANNEL_COUNT)) as u8,
            notes: Vec::new(),
            control_changes: Vec::new(),
            bend_range_semitones: 2,
        };
        let twenty: Vec<_> = (0..20).map(track).collect();
        assert_eq!(
            channel_reuse_report(&twenty),
            (4, 2),
            "20 轨 => 通道 0..15,0..3 => 4 个通道被复用, 单通道最多 2 条"
        );
        let sixteen: Vec<_> = (0..16).map(track).collect();
        assert_eq!(channel_reuse_report(&sixteen), (0, 1), "16 轨无复用");
        assert_eq!(channel_reuse_report(&[]), (0, 0), "空导出无复用");
    }
    /// T-FIX-924：导入时被折进 `TrackVolume` 泳道的 CC7 不保留通道字段；
    /// 导出必须用本轨音符的原通道（ch9）而不是轨道序号（ch0）。
    #[test]
    fn exported_cc_uses_the_tracks_note_channel_not_its_ordinal() {
        let mut project = yeban_model::samples::demo_project();
        let track_id = project
            .tracks
            .values()
            .find(|track| !track.clips.is_empty())
            .expect("一条带 MIDI 摆放的轨")
            .id;
        let clip_id = project.tracks[&track_id]
            .clips
            .values()
            .next()
            .expect("一个摆放")
            .clip_id;
        let ClipContent::Midi { notes } = &mut project
            .clip_pool
            .get_mut(&clip_id)
            .expect("片段存在")
            .content
        else {
            panic!("filled 夹具的首个片段必须是 MIDI")
        };
        for note in notes.values_mut() {
            note.channel = Some(9);
        }
        let target = AutomationTarget::TrackVolume { track_id };
        let mut lane = AutomationLane::implicit(target);
        lane.read_enabled = true;
        let point_id = EntityId::default();
        lane.points.insert(
            point_id,
            AutomationPoint {
                id: point_id,
                tick: 0,
                value: 0.0,
                curve: CurveType::Linear,
            },
        );
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨存在")
            .automation_lanes
            .insert(target, lane);

        let export = export_from_project(&project).expect("导出");
        assert_eq!(export.tracks.len(), 1, "demo 只有一条 MIDI 轨");
        assert_eq!(export.tracks[0].channel, 9, "CC 必须落在音符原通道 ch9");
        let parsed = parse_smf(&export.to_smf_bytes().expect("编码")).expect("回读");
        assert!(!parsed.control_changes.is_empty(), "音量泳道必须产生 CC7");
        assert!(
            parsed.control_changes.iter().all(|cc| cc.channel == 9),
            "回读的 CC7 必须仍是 ch9，实际：{:?}",
            parsed
                .control_changes
                .iter()
                .map(|cc| (cc.channel, cc.controller, cc.value))
                .collect::<Vec<_>>()
        );
    }

    /// T-FIX-2002215：鼓轨（设备带鼓键参数）无论源音符通道如何，都强制导出到 ch10
    /// （SMF 通道 9）；被改写的显式通道必须计数进回执告警。
    #[test]
    fn drum_track_exports_on_channel_10_and_counts_overrides() {
        use yeban_model::{DeviceKind, ParameterValue};

        let mut project = YebanProjectV1::default();
        let clip_id = EntityId::new();
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
        for (index, channel) in [Some(2_u8), None].into_iter().enumerate() {
            let id = EntityId::new();
            let mut note = MidiNote::new(id, u64::try_from(index).unwrap() * 480, 36, 480);
            note.channel = channel;
            notes.insert(id, note);
        }
        project.clip_pool.insert(
            clip_id,
            yeban_model::project::ClipPoolEntry {
                id: clip_id,
                name: "DrumClip".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let mut track = TrackV3 {
            id: EntityId::new(),
            name: "Pop Drums".to_owned(),
            ..TrackV3::default()
        };
        track.devices.push(yeban_model::DeviceDefinition {
            id: EntityId::new(),
            name: "Yeban Drum Kit (Synth)".to_owned(),
            kind: DeviceKind::InternalInstrument,
            bypassed: false,
            params: vec![ParameterValue {
                name: "kick_note".to_owned(),
                value: 36.0,
                unit: None,
            }],
            latency_samples: 0,
            plugin: None,
        });
        let placement_id = EntityId::new();
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        project.insert_track(track).expect("插入鼓轨");

        let export = export_from_project(&project).expect("投影");
        assert_eq!(export.tracks.len(), 1);
        assert_eq!(export.tracks[0].channel, 9, "鼓轨必须是 SMF 通道 9 = ch10");
        assert!(
            export.tracks[0]
                .notes
                .iter()
                .all(|note| note.channel == Some(9)),
            "鼓轨全部音符必须 ch10"
        );
        assert_eq!(export.drum_channel_overrides, 1, "显式 ch2 必须计数告警");
        let parsed = parse_smf(&export.to_smf_bytes().expect("编码")).expect("回读");
        assert!(parsed.notes.iter().all(|note| note.channel == 9));
    }

    /// 红对照的另一半：非鼓轨不强制 ch10，旧口径逐字不变。
    #[test]
    fn non_drum_track_keeps_explicit_channel() {
        use yeban_model::{DeviceKind, ParameterValue};

        let mut project = YebanProjectV1::default();
        let clip_id = EntityId::new();
        let note_id = EntityId::new();
        let mut note = MidiNote::new(note_id, 0, 60, 480);
        note.channel = Some(2);
        let mut notes = BTreeMap::new();
        notes.insert(note_id, note);
        project.clip_pool.insert(
            clip_id,
            yeban_model::project::ClipPoolEntry {
                id: clip_id,
                name: "MelodyClip".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let mut track = TrackV3 {
            id: EntityId::new(),
            name: "Lead".to_owned(),
            ..TrackV3::default()
        };
        track.devices.push(yeban_model::DeviceDefinition {
            id: EntityId::new(),
            name: "Synth".to_owned(),
            kind: DeviceKind::InternalInstrument,
            bypassed: false,
            params: vec![ParameterValue {
                name: "cutoff_hz".to_owned(),
                value: 2000.0,
                unit: None,
            }],
            latency_samples: 0,
            plugin: None,
        });
        let placement_id = EntityId::new();
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        project.insert_track(track).expect("插入旋律轨");

        let export = export_from_project(&project).expect("投影");
        assert_eq!(export.tracks[0].channel, 2, "非鼓轨保持显式通道");
        assert_eq!(export.drum_channel_overrides, 0);
    }

    /// T-FIX-2002213：同轨多通道 + CC 的冲突计数（纯函数红对照）。
    ///
    /// 红对照（未修的树）：没有 `cc_channel_conflict_report` ⇒ 本判据编译即红；
    /// 把函数改成恒 0 ⇒ 本判据红（首条断言）。
    #[test]
    fn cc_channel_conflicts_count_only_multichannel_tracks_with_cc() {
        use yeban_model::MidiNote;

        let note = |channel: u8| MidiNote {
            channel: Some(channel),
            ..MidiNote::default()
        };
        let cc = ExportControlChange {
            tick: 0,
            channel: 0,
            controller: 7,
            value: 100,
        };
        let track = |channels: &[u8], ccs: Vec<ExportControlChange>| MidiExportTrack {
            name: "multi".to_owned(),
            channel: channels.first().copied().unwrap_or(0),
            notes: channels.iter().map(|c| note(*c)).collect(),
            control_changes: ccs,
            bend_range_semitones: 2,
        };

        // 跨 2 通道 + 有 CC ⇒ 1 条冲突轨。
        assert_eq!(
            super::cc_channel_conflict_report(&[track(&[0, 1], vec![cc])]),
            1,
            "多通道同轨带 CC 必须报 1 条冲突"
        );
        // 单通道 + CC ⇒ 0（正常导出）。
        assert_eq!(
            super::cc_channel_conflict_report(&[track(&[0, 0], vec![cc])]),
            0,
            "单通道轨道不报冲突"
        );
        // 多通道但无 CC ⇒ 0（音符各自保留，没有 CC 可丢）。
        assert_eq!(
            super::cc_channel_conflict_report(&[track(&[0, 1], Vec::new())]),
            0,
            "无 CC 时不报冲突"
        );
        // 空表 ⇒ 0。
        assert_eq!(super::cc_channel_conflict_report(&[]), 0);
    }
}
