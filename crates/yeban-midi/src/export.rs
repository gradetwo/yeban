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
        let entry = some_or_return!(
            project.clip_pool.get(&placement.clip_id),
            Err(MidiExportError::DanglingClip {
                track,
                clip: placement.clip_id,
            })
        );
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
    let slide = some_or_return!(note.slide, note.pitch_bend_curve.clone());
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
    let first = some_or_return!(curve.first(), 0.0);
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
