//! `--export-midi` 的**映射层**：把 `YebanProjectV1` 投影成 [`MidiExport`]，再由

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
    pub control_changes: usize,
    /// ⭐ T-FIX-2003159：实际写出的 CC 按控制器号分布（`BTreeMap` 升序；
    pub control_changes_by_controller: BTreeMap<u8, usize>,
    /// ⭐ T-FIX-2003159：被跳过的 CC 自动化点总数（本可写成 CC、却因门控未写出；
    pub control_changes_skipped: usize,
    /// ⭐ T-FIX-2003159：跳过按原因分（只含条数 > 0 的原因；与
    pub control_changes_skipped_by_reason: BTreeMap<ControlChangeSkipReason, usize>,
    /// T-FIX-2002193：本次导出是否**替换了已存在的目标文件**。
    pub overwritten: bool,
    /// T-FIX-2002213：同轨音符跨 ≥2 通道且带 CC/弯音自动化 ⇒ 受影响的导出轨数。
    pub cc_channel_conflicts: usize,
}

/// T-FIX-505：按导出轨的通道号统计复用（纯函数，判据可在不带修法的树上先红）。
#[must_use]
pub fn cc_channel_conflict_report(tracks: &[MidiExportTrack]) -> usize {
    tracks
        .iter()
        .filter(|track| {
            if track.control_changes.is_empty() {
                return false;
            }
            let mut first_channel: Option<u8> = None;
            for note in &track.notes {
                if let Some(ch) = note.channel {
                    match first_channel {
                        None => first_channel = Some(ch),
                        Some(prev) if prev != ch => return true,
                        Some(_) => {}
                    }
                }
            }
            false
        })
        .count()
}

/// 通道复用报告：返回 `(被多条轨共用的通道数, 单通道最多承载的轨数)`，
/// 供导出面如实提示通道挤压。
#[must_use]
pub fn channel_reuse_report(tracks: &[MidiExportTrack]) -> (usize, usize) {
    let mut per_channel = [0usize; 256];
    for track in tracks {
        per_channel[usize::from(track.channel)] += 1;
    }
    let mut reused = 0usize;
    let mut max = 0usize;
    for count in per_channel {
        if count > 1 {
            reused += 1;
        }
        if count > max {
            max = count;
        }
    }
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

/// 这条轨道是否**携带 MIDI 内容**（任一摆放指向非空 MIDI 片段）。
#[must_use]
fn track_carries_midi(project: &YebanProjectV1, track: &TrackV3) -> bool {
    let has_notes =
        track.clips.values().any(
            |placement| match project.clip_pool.get(&placement.clip_id) {
                Some(entry) => entry.content.notes().is_some_and(|notes| !notes.is_empty()),
                None => true,
            },
        );
    has_notes || track_has_midi_cc_lanes(track)
}

/// 这条轨是否携带**可导出的 MIDI CC 泳道**（`AutomationTarget::MidiCc`、`read_enabled`、
#[must_use]
fn track_has_midi_cc_lanes(track: &TrackV3) -> bool {
    track.automation_lanes.values().any(|lane| {
        matches!(lane.target, AutomationTarget::MidiCc { .. })
            && lane.read_enabled
            && !lane.points.is_empty()
    })
}

/// 把一条轨道的全部摆放展开成**绝对 tick** 的音符列表。
fn offset_samples_to_ticks(offset_samples: i32, project: &YebanProjectV1, start_tick: u64) -> i64 {
    if offset_samples == 0 {
        return 0;
    }
    let sample_rate = project.sample_rate().hz();
    if PPQ == 0 || sample_rate == 0 {
        return 0;
    }
    let bpm = project.bpm_at_tick(start_tick);
    if !bpm.is_finite() || bpm <= 0.0 {
        return 0;
    }
    let ticks =
        (i64::from(offset_samples) as f64) * bpm * (PPQ as f64) / (60.0 * f64::from(sample_rate));
    if !ticks.is_finite() {
        return 0;
    }
    if ticks >= i64::MAX as f64 {
        return i64::MAX;
    }
    if ticks <= i64::MIN as f64 {
        return i64::MIN;
    }
    ticks.round() as i64
}

/// 零克隆判定一条轨是否存在至少一颗可闻 MIDI 音符，同时保留与 [`track_notes`] 完全一致的悬空片段校验。
fn track_has_audible_notes(
    project: &YebanProjectV1,
    track: EntityId,
    placements: &BTreeMap<EntityId, ClipPlacement>,
    any_clip_solo: bool,
) -> Result<bool, MidiExportError> {
    let mut has_notes = false;
    for placement in placements.values() {
        if !YebanProjectV1::placement_is_audible_with(placement, any_clip_solo) {
            continue;
        }
        let entry = some_or_return!(
            project.clip_pool.get(&placement.clip_id),
            Err(MidiExportError::DanglingClip {
                track,
                clip: placement.clip_id,
            })
        );
        if let ClipContent::Midi { notes: pool } = &entry.content
            && !pool.is_empty()
        {
            has_notes = true;
        }
    }
    Ok(has_notes)
}

fn build_export_track_notes(
    project: &YebanProjectV1,
    track: EntityId,
    placements: &BTreeMap<EntityId, ClipPlacement>,
    is_drum: bool,
    fallback_channel: u8,
    drum_channel_overrides: &mut usize,
    any_clip_solo: bool,
) -> Result<(Vec<MidiNote>, u8), MidiExportError> {
    let mut notes: Vec<MidiNote> = Vec::new();
    let mut bend_range_semitones: u8 = 2;
    for placement in placements.values() {
        if !YebanProjectV1::placement_is_audible_with(placement, any_clip_solo) {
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
        if pool.is_empty() {
            continue;
        }
        notes.reserve(pool.len());
        let raw_offset = placement.offset_samples.unwrap_or(0);
        let offset_ticks = if raw_offset == 0 {
            0
        } else {
            offset_samples_to_ticks(raw_offset, project, placement.start_tick)
        };
        let mut copies_emitted: usize = 0;
        for note in pool.values() {
            let base_curve = if note.slide.is_some() {
                slide_merged_bend_curve(note)
            } else if note.pitch_bend_curve.len() >= 2 {
                densify_pitch_bend_curve(&note.pitch_bend_curve)
            } else {
                note.pitch_bend_curve.clone()
            };
            let pitch_bend_curve = detune_merged_bend_curve(base_curve, note.detune_cents);
            if !pitch_bend_curve.is_empty() {
                let mut max_cents = 0i32;
                for &(_, cents) in &pitch_bend_curve {
                    let abs = i32::from(cents).abs();
                    if abs > max_cents {
                        max_cents = abs;
                    }
                }
                let needed = u8::try_from(((max_cents + 99) / 100).clamp(2, 24))
                    .expect("钳过的范围在 u8 内");
                bend_range_semitones = bend_range_semitones.max(needed);
            }
            let channel = if is_drum {
                if note.channel.is_some_and(|ch| ch != 9) {
                    *drum_channel_overrides += 1;
                }
                Some(9)
            } else {
                Some(note.channel.unwrap_or(fallback_channel))
            };
            if placement.duration_ticks > 0 {
                let remaining = yeban_model::loop_plan::MAX_MATERIALIZED_NOTE_COPIES
                    .saturating_sub(copies_emitted);
                if remaining == 0 {
                    break;
                }
                let batch =
                    placement.note_copies_limited(note.start_tick, note.duration_ticks, remaining);
                copies_emitted = copies_emitted.saturating_add(batch.copies.len());
                for (copy_start, copy_duration) in batch.copies {
                    let base = placement.start_tick.saturating_add(copy_start);
                    let start_tick = if offset_ticks == 0 {
                        base
                    } else if offset_ticks > 0 {
                        base.saturating_add(offset_ticks as u64)
                    } else {
                        base.saturating_sub(offset_ticks.unsigned_abs())
                    };
                    notes.push(MidiNote {
                        id: note.id,
                        start_tick,
                        duration_ticks: copy_duration,
                        pitch: note.pitch,
                        velocity: note.velocity,
                        channel,
                        probability: note.probability,
                        ratchet: note.ratchet,
                        micro_timing_ticks: note.micro_timing_ticks,
                        slide: note.slide,
                        pitch_bend_curve: pitch_bend_curve.clone(),
                        syllable: note.syllable.clone(),
                        phonemes: note.phonemes.clone(),
                        detune_cents: note.detune_cents,
                    });
                }
            } else {
                let base = placement.start_tick.saturating_add(note.start_tick);
                let start_tick = if offset_ticks == 0 {
                    base
                } else if offset_ticks > 0 {
                    base.saturating_add(offset_ticks as u64)
                } else {
                    base.saturating_sub(offset_ticks.unsigned_abs())
                };
                notes.push(MidiNote {
                    id: note.id,
                    start_tick,
                    duration_ticks: note.duration_ticks,
                    pitch: note.pitch,
                    velocity: note.velocity,
                    channel,
                    probability: note.probability,
                    ratchet: note.ratchet,
                    micro_timing_ticks: note.micro_timing_ticks,
                    slide: note.slide,
                    pitch_bend_curve,
                    syllable: note.syllable.clone(),
                    phonemes: note.phonemes.clone(),
                    detune_cents: note.detune_cents,
                });
            }
        }
    }
    Ok((notes, bend_range_semitones))
}

/// 对纯 `pitch_bend_curve` 的多点斜坡做线性致密化（ISS-MY61KWXJ-CDD8E8），
/// 与 `slide_merged_bend_curve` 的 8 段口径一致；保留原始端点且跳过平台段。
fn densify_pitch_bend_curve(curve: &[(u64, i16)]) -> Vec<(u64, i16)> {
    const RAMP_SEGMENTS: u64 = 8;
    if curve.len() < 2 || !curve.windows(2).all(|w| w[0].0 <= w[1].0) {
        return curve.to_vec();
    }
    let mut out = Vec::with_capacity(curve.len() * 2);
    for (idx, &(t0, c0)) in curve.iter().enumerate() {
        if out.last().copied() != Some((t0, c0)) {
            out.push((t0, c0));
        }
        if let Some(&(t1, c1)) = curve.get(idx + 1)
            && t1 > t0
            && c1 != c0
        {
            let span = t1 - t0;
            let steps = span.min(RAMP_SEGMENTS);
            for s in 1..steps {
                let tick = t0 + (span * s) / steps;
                let cents =
                    f64::from(c0) + (f64::from(c1) - f64::from(c0)) * (s as f64 / steps as f64);
                let rounded = cents
                    .round()
                    .clamp(f64::from(i16::MIN), f64::from(i16::MAX))
                    as i16;
                if out.last().map(|&(pt, _)| pt) != Some(tick) {
                    out.push((tick, rounded));
                }
            }
        }
    }
    out
}

/// 把音符的逐音微分音偏移（`detune_cents`）折进导出弯音曲线，使 SMF 导出与往返保留三分损益/微分音。
fn detune_merged_bend_curve(
    mut curve: Vec<(u64, i16)>,
    detune_cents: Option<f32>,
) -> Vec<(u64, i16)> {
    let Some(detune) = detune_cents.filter(|c| c.is_finite()) else {
        return curve;
    };
    let offset = libm::roundf(detune).clamp(-2400.0, 2400.0) as i16;
    if offset == 0 {
        return curve;
    }
    if curve.is_empty() {
        return vec![(0, offset)];
    }
    for (_, cents) in &mut curve {
        *cents = i32::from(*cents)
            .saturating_add(i32::from(offset))
            .clamp(-2400, 2400) as i16;
    }
    if curve[0].0 > 0 {
        curve.insert(0, (0, offset));
    }
    curve
}

/// ⭐ 第五份报告 C-2：把一条音符的 `slide` 折进它的弯音曲线。
fn slide_merged_bend_curve(note: &MidiNote) -> Vec<(u64, i16)> {
    const SLIDE_SEGMENTS: u64 = 8;
    let slide = some_or_return!(note.slide, note.pitch_bend_curve.clone());
    let window = slide.duration_ticks.min(note.duration_ticks);
    let curve = &note.pitch_bend_curve;

    let mut slide_ticks = [0u64; 9];
    for (i, slot) in slide_ticks.iter_mut().enumerate() {
        *slot = window * (i as u64) / SLIDE_SEGMENTS;
    }

    if curve.windows(2).all(|w| w[0].0 <= w[1].0) {
        let mut out = Vec::with_capacity(curve.len() + slide_ticks.len());
        let mut ci = 0usize;
        let mut si = 0usize;
        let mut bend_cursor = 0usize;
        let mut last_tick: Option<u64> = None;

        while ci < curve.len() || si < slide_ticks.len() {
            let tick = match (curve.get(ci), slide_ticks.get(si)) {
                (Some(&(ct, _)), Some(&st)) => {
                    if ct <= st {
                        ci += 1;
                        if ct == st {
                            si += 1;
                        }
                        ct
                    } else {
                        si += 1;
                        st
                    }
                }
                (Some(&(ct, _)), None) => {
                    ci += 1;
                    ct
                }
                (None, Some(&st)) => {
                    si += 1;
                    st
                }
                (None, None) => break,
            };
            if last_tick == Some(tick) {
                continue;
            }
            last_tick = Some(tick);

            let bend = if curve.is_empty() || tick < curve[0].0 {
                0.0
            } else {
                while bend_cursor < curve.len() && curve[bend_cursor].0 <= tick {
                    bend_cursor += 1;
                }
                let prev = curve[bend_cursor - 1];
                if bend_cursor < curve.len() {
                    let next = curve[bend_cursor];
                    let span = next.0 - prev.0;
                    let t = if span == 0 {
                        0.0
                    } else {
                        (tick - prev.0) as f32 / span as f32
                    };
                    f32::from(prev.1) + (f32::from(next.1) - f32::from(prev.1)) * t
                } else {
                    f32::from(prev.1)
                }
            };
            let total = bend + slide_cents_at(note, slide, tick);
            let cents = libm::roundf(total).clamp(f32::from(i16::MIN), f32::from(i16::MAX));
            out.push((tick, cents as i16));
        }
        return out;
    }

    let mut ticks: Vec<u64> = Vec::with_capacity(curve.len() + slide_ticks.len());
    ticks.extend(curve.iter().map(|&(tick, _)| tick));
    ticks.extend_from_slice(&slide_ticks);
    ticks.sort_unstable();
    ticks.dedup();
    ticks
        .into_iter()
        .map(|tick| {
            let total = bend_cents_at(curve, tick) + slide_cents_at(note, slide, tick);
            let cents = libm::roundf(total).clamp(f32::from(i16::MIN), f32::from(i16::MAX));
            (tick, cents as i16)
        })
        .collect()
}

/// 弯音曲线在 `local` 处的音分（引擎 D4/D5 口径：首点前 0、点间线性、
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
#[must_use]
pub fn decibels_to_cc7(db: f32) -> u8 {
    if !db.is_finite() {
        return 0;
    }
    libm::roundf(127.0 * libm::powf(10.0, db / 40.0)).clamp(0.0, 127.0) as u8
}

/// ⭐ ADR-0015 D3：声相泳道的双极值 ⇒ CC 10（0..=127）。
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
#[must_use]
pub fn cc_lane_value(value: f32) -> u8 {
    if !value.is_finite() {
        return 0;
    }
    libm::roundf(value).clamp(0.0, 127.0) as u8
}

/// ⭐ T-FIX-2003159：一条 CC 自动化点被导出**跳过**的原因。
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
#[must_use]
fn cc_lane_controller(target: AutomationTarget) -> Option<u8> {
    match target {
        AutomationTarget::TrackVolume { .. } => Some(crate::import::CC_CHANNEL_VOLUME),
        AutomationTarget::TrackPan { .. } => Some(crate::import::CC_PAN),
        AutomationTarget::MidiCc { controller, .. } => Some(controller),
        _ => None,
    }
}

/// ⭐ ADR-0015 D3/D4：一条音轨上**可写成 CC** 的自动化点总数（不论读通开闭）。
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
pub fn control_change_skips(
    project: &YebanProjectV1,
) -> Result<ControlChangeSkipSummary, MidiExportError> {
    let mut summary = ControlChangeSkipSummary::default();
    let any_track_solo = project.any_solo_excluding_master();
    let any_clip_solo = project.any_clip_solo();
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
        if !project.track_is_audible_with(track.id, any_track_solo) {
            summary.add(
                ControlChangeSkipReason::Inaudible,
                cc_able_point_count(track),
            );
            continue;
        }
        if !track_has_audible_notes(project, track.id, &track.clips, any_clip_solo)?
            && !track_has_midi_cc_lanes(track)
        {
            summary.add(
                ControlChangeSkipReason::NoAudibleNotes,
                cc_able_point_count(track),
            );
            continue;
        }
        summary.add(
            ControlChangeSkipReason::ReadDisabled,
            read_disabled_cc_point_count(track),
        );
    }
    Ok(summary)
}

/// ⭐ ADR-0015 D3/D4：一条音轨的 `TrackVolume` / `TrackPan` / `MidiCc` 泳道 ⇒ 待写出的 CC 事件。
fn track_control_changes(track: &TrackV3, track_channel: u8) -> Vec<ExportControlChange> {
    let total_points: usize = track
        .automation_lanes
        .values()
        .filter(|lane| lane.read_enabled && cc_lane_controller(lane.target).is_some())
        .map(|lane| lane.points.len())
        .sum();
    if total_points == 0 {
        return Vec::new();
    }
    let mut events = Vec::with_capacity(total_points);
    for lane in track.automation_lanes.values() {
        if !lane.read_enabled || lane.points.is_empty() {
            continue;
        }
        match lane.target {
            AutomationTarget::TrackVolume { .. } => {
                for point in lane.points.values() {
                    events.push(ExportControlChange {
                        tick: point.tick,
                        channel: track_channel,
                        controller: crate::import::CC_CHANNEL_VOLUME,
                        value: decibels_to_cc7(point.value),
                    });
                }
            }
            AutomationTarget::TrackPan { .. } => {
                for point in lane.points.values() {
                    events.push(ExportControlChange {
                        tick: point.tick,
                        channel: track_channel,
                        controller: crate::import::CC_PAN,
                        value: pan_to_cc10(point.value),
                    });
                }
            }
            AutomationTarget::MidiCc {
                controller,
                channel,
                ..
            } => {
                let ch = channel.unwrap_or(track_channel);
                for point in lane.points.values() {
                    events.push(ExportControlChange {
                        tick: point.tick,
                        channel: ch,
                        controller,
                        value: cc_lane_value(point.value),
                    });
                }
            }
            _ => {}
        }
    }
    events.sort_unstable_by_key(|event| {
        (
            event.tick,
            event.channel,
            crate::midi::cc_protocol_order_key(event.controller, event.value),
        )
    });
    events
}

/// 鼓机设备识别：非旁通内置乐器带任一有限 GM 鼓键参数，或绑定鼓组 SFZ 采样器 ⇒ 该轨是鼓轨。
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
    let has_drum_device = track.devices.iter().any(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalInstrument
            && device.params.iter().any(|param| {
                param.value.is_finite()
                    && DRUM_NOTE_PARAMS
                        .iter()
                        .any(|name| param.name.eq_ignore_ascii_case(name))
            })
    });
    let has_drum_sampler = track.sampler.as_ref().is_some_and(|sampler| {
        let lower = sampler.path.to_ascii_lowercase();
        lower.contains("drum")
            || lower.contains("percussion")
            || lower.contains("kit")
            || lower.contains("808")
            || lower.contains("909")
    });
    has_drum_device || has_drum_sampler
}

/// 把工程投影成 [`MidiExport`]（**不碰磁盘**）。
pub fn export_from_project(project: &YebanProjectV1) -> Result<MidiExport, MidiExportError> {
    let ppq = smf_ppq()?;
    let tempos = tempo_map(project)?;

    let mut tracks: Vec<MidiExportTrack> = Vec::new();
    let mut drum_channel_overrides = 0usize;
    let mut midi_slot = 0usize;
    let any_track_solo = project.any_solo_excluding_master();
    let any_clip_solo = project.any_clip_solo();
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
        if !project.track_is_audible_with(track.id, any_track_solo) {
            continue;
        }
        let is_drum = track_is_drum(track);
        let (notes, bend_range_semitones) = build_export_track_notes(
            project,
            track.id,
            &track.clips,
            is_drum,
            fallback_channel,
            &mut drum_channel_overrides,
            any_clip_solo,
        )?;
        if notes.is_empty() && !track_has_midi_cc_lanes(track) {
            continue;
        }
        let channel = notes
            .first()
            .and_then(|note| note.channel)
            .unwrap_or(fallback_channel);
        tracks.push(MidiExportTrack {
            name: track.name.clone(),
            program: track.midi_program,
            channel,
            notes,
            control_changes: track_control_changes(track, channel),
            bend_range_semitones,
        });
    }

    if tracks.is_empty() {
        return Err(MidiExportError::NoMidiContent);
    }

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
        title: (!project.title.is_empty()).then(|| project.title.clone()),
        copyright: (!project.author.is_empty()).then(|| project.author.clone()),
        drum_channel_overrides,
        markers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use yeban_model::{ClipContent, ClipPoolEntry, EntityId, LoopConfig, MidiNote, Op, samples};

    #[test]
    fn smf_export_merges_detune_cents_into_pitch_bend_and_roundtrips() {
        let mut project = samples::filled_project();
        let track_id = project
            .tracks
            .iter()
            .find(|(id, t)| {
                **id != project.master_bus_track_id && t.kind == yeban_model::TrackKind::Midi
            })
            .map(|(&id, _)| id)
            .unwrap();
        for t in project.tracks.values_mut() {
            t.clips.clear();
        }
        let clip_id = EntityId::new();
        let mut note = MidiNote::new(EntityId::new(), 0, 60, 960);
        note.detune_cents = Some(22.0);
        let mut note_wide = MidiNote::new(EntityId::new(), 960, 62, 960);
        note_wide.detune_cents = Some(350.0);
        note_wide.pitch_bend_curve = vec![(0, 0), (480, 100)];
        let mut notes = BTreeMap::new();
        notes.insert(note.id, note);
        notes.insert(note_wide.id, note_wide);
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "micro".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let placement_id = EntityId::new();
        project.tracks.get_mut(&track_id).unwrap().clips.insert(
            placement_id,
            yeban_model::ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 1920,
                offset_samples: None,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        let exported = export_from_project(&project).expect("export_from_project");
        assert!(
            exported.tracks[0].bend_range_semitones >= 5,
            "350+100=450 cents needs >= 5 st range, got {}",
            exported.tracks[0].bend_range_semitones
        );
        let smf_bytes = exported.to_smf_bytes().expect("to_bytes");
        let parsed = crate::midi::parse_smf(&smf_bytes).expect("parse_smf");
        assert!(
            !parsed.pitch_bends.is_empty(),
            "detune_cents must emit SMF pitch bend events"
        );
        let mut dest = samples::filled_project();
        let dest_track = dest
            .tracks
            .iter()
            .find(|(id, t)| {
                **id != dest.master_bus_track_id && t.kind == yeban_model::TrackKind::Midi
            })
            .map(|(&id, _)| id)
            .unwrap();
        dest.tracks.get_mut(&dest_track).unwrap().clips.clear();
        let dest_clip = EntityId::new();
        dest.clip_pool.insert(
            dest_clip,
            ClipPoolEntry {
                id: dest_clip,
                name: "in".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::new(),
                },
            },
        );
        let options = crate::import::MidiImportOptions {
            track_id: Some(dest_track),
            clip_id: Some(dest_clip),
            ..crate::import::MidiImportOptions::default()
        };
        let plan =
            crate::import::plan_midi_import(&dest, &parsed, &options).expect("plan_midi_import");
        let bends: Vec<Vec<(u64, i16)>> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddNote { note, .. } => Some(note.pitch_bend_curve.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(bends.len(), 2);
        assert!(
            bends[0].iter().any(|&(_, c)| (c - 22).abs() <= 2),
            "expected ~22 cents, got {:?}",
            bends[0]
        );
        assert!(
            bends[1].iter().any(|&(_, c)| (c - 350).abs() <= 3),
            "expected ~350 cents, got {:?}",
            bends[1]
        );
        assert!(
            bends[1].iter().any(|&(_, c)| (c - 450).abs() <= 3),
            "expected ~450 cents, got {:?}",
            bends[1]
        );
    }
}
