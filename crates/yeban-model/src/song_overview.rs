//! 谱面特征提取：`YebanProjectV1` → [`yeban_dsp::song_overview::ScoreInput`]。

use crate::ids::PPQ;
use crate::music::MidiNote;
use crate::project::{ClipContent, KeySignature, TrackV3, YebanProjectV1};
use yeban_dsp::song_overview::{NoteEvent, ScoreInput, SectionMarker, TempoChange};

/// `time_signature_map` 无法构造小节网格时的总览缺口事实（合法拍号图已由谱面输入逐段表达）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterGap {
    /// 拍号图存在但无法构造小节网格。
    InvalidMap,
    /// 拍号图合法；音符拍轴仍按顶层拍号。
    TopLevelMeter,
}

/// 工程是否触发 [`MeterGap`]：非空 `time_signature_map` ⇒ `Some`。
#[must_use]
pub fn meter_gap_notice(project: &YebanProjectV1) -> Option<MeterGap> {
    if project.time_signature_map.is_empty() {
        None
    } else if crate::BarGrid::new(project.time_signature, &project.time_signature_map).is_none() {
        Some(MeterGap::InvalidMap)
    } else {
        None
    }
}

/// 一次谱面投影的规模统计（不物化 `NoteEvent`）；用于在超限时报告真实投影数、
/// 上限与成因，并让总览在超限时仍能返回明确的 partial overview。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteProjectionReport {
    /// 本应物化的全部音符事件数（含循环展开、连击拆分的有效脉冲）。
    pub projected_notes: u64,
    /// 假设所有摆放都只播放单遍时的音符事件数（用于区分循环展开/摆放铺排）。
    pub projected_without_loops: u64,
    /// 允许物化的上限（`MAX_MATERIALIZED_NOTE_COPIES`）。
    pub cap: u64,
    /// 可闻 MIDI 摆放数量。
    pub audible_midi_placements: u64,
    /// 实际触发循环展开（`loop_repeat().is_some()`）的可闻 MIDI 摆放数量。
    pub loop_enabled_placements: u64,
    /// 同一个 clip 被多个可闻 MIDI 摆放复用的最大摆放数（>1 即 placement tiling）。
    pub max_clip_placement_reuse: u64,
    /// 是否有任何实际生效的循环展开。
    pub loops_enabled: bool,
    /// 是否由共享片段的多摆放铺排（placement tiling）贡献投影。
    pub placement_tiling: bool,
}

impl NoteProjectionReport {
    /// 投影是否超过可物化上限（总览需要 partial/sampled）。
    #[must_use]
    pub const fn truncated(&self) -> bool {
        self.projected_notes > self.cap
    }

    /// 超限成因（只列出真实存在的成因；无 loop 启用时绝不出现 `loopExpansion`）。
    #[must_use]
    pub fn causes(&self) -> Vec<&'static str> {
        let mut causes = Vec::new();
        if self.loops_enabled && self.projected_notes > self.projected_without_loops {
            causes.push("loopExpansion");
        }
        if self.placement_tiling {
            causes.push("placementTiling");
        }
        if causes.is_empty() && self.projected_notes > self.cap {
            causes.push("noteDensity");
        }
        causes
    }

    /// 给用户/调用方的可执行建议；无 loop 启用时不得把责任归给循环。
    #[must_use]
    pub fn advice(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.loops_enabled && self.projected_notes > self.projected_without_loops {
            parts.push("缩短循环区间或关闭部分片段的循环".to_owned());
        }
        if self.placement_tiling {
            parts.push(format!(
                "共享片段被 {} 个可闻摆放复用（placement tiling）：请减少摆放数量，或拆分成更短的片段/多个工程",
                self.max_clip_placement_reuse
            ));
        }
        if parts.is_empty() {
            parts.push("单个片段内的音符事件过多：请精简音符或拆分片段".to_owned());
        }
        parts.join("；")
    }

    /// 超限错误的中文文案（数字与原因均为真实投影口径）。
    #[must_use]
    pub fn error_message(&self) -> String {
        format!(
            "谱面投影要生成 {} 个音符事件，超过上限 {}：{}（工程本身没有被改动）",
            self.projected_notes,
            self.cap,
            self.advice()
        )
    }
}

fn count_note_events(
    note: &MidiNote,
    placement: &crate::project::ClipPlacement,
    placement_start: i128,
    placement_end: i128,
) -> u64 {
    let ratchet = u64::from(note.ratchet.unwrap_or(1).clamp(1, 16));
    let micro = i128::from(note.micro_timing_ticks.unwrap_or(0));
    // 常见情形（单脉冲、无微移）：每份有效副本恰好产生一个事件，O(1) 计数，
    // 避免超长 loop 区间拖垮报告计算。
    if ratchet == 1 && micro == 0 {
        if placement.duration_ticks == 0 || placement_end <= placement_start {
            return 0;
        }
        return placement.note_copy_count(note.start_tick, note.duration_ticks);
    }
    let copies = placement.note_copy_count(note.start_tick, note.duration_ticks);
    if copies > 1_000_000 {
        return copies.saturating_mul(ratchet);
    }
    let mut count = 0u64;
    placement.for_each_note_copy_limited(
        note.start_tick,
        note.duration_ticks,
        usize::MAX,
        |copy_start, copy_duration| {
            let step = (copy_duration / ratchet).max(1);
            let offset = i128::from(copy_start) + micro;
            for pulse in 0..ratchet {
                let raw_start = placement_start + offset + (pulse * step) as i128;
                let start_tick = raw_start.clamp(0, placement_end).min(i128::from(u64::MAX));
                let end_tick = (start_tick + i128::from(step))
                    .min(placement_end)
                    .min(i128::from(u64::MAX));
                if end_tick > start_tick {
                    count = count.saturating_add(1);
                }
            }
        },
    );
    count
}

/// 扫描工程并统计真实投影规模（不物化音符事件）。
#[must_use]
pub fn note_projection_report(project: &YebanProjectV1) -> NoteProjectionReport {
    let track_index: std::collections::BTreeMap<crate::ids::EntityId, u32> = project
        .display_track_ids()
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, u32::try_from(index).unwrap_or(u32::MAX)))
        .collect();
    let any_track_solo = project.any_solo_excluding_master();
    let any_clip_solo = project.any_clip_solo();
    let mut projected_notes = 0u64;
    let mut projected_without_loops = 0u64;
    let mut audible_midi_placements = 0u64;
    let mut loop_enabled_placements = 0u64;
    let mut clip_placements: std::collections::BTreeMap<crate::ids::EntityId, u64> =
        std::collections::BTreeMap::new();
    for track in project.tracks.values() {
        let Some(&_index) = track_index.get(&track.id) else {
            continue;
        };
        if !project.track_is_audible_with(track.id, any_track_solo) {
            continue;
        }
        for placement in track.clips.values() {
            if !YebanProjectV1::placement_is_audible_with(placement, any_clip_solo) {
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let ClipContent::Midi { notes: pool } = &entry.content else {
                continue;
            };
            audible_midi_placements = audible_midi_placements.saturating_add(1);
            *clip_placements.entry(placement.clip_id).or_insert(0) += 1;
            if placement.loop_repeat().is_some() {
                loop_enabled_placements = loop_enabled_placements.saturating_add(1);
            }
            let placement_start = i128::from(placement.start_tick);
            let placement_end = placement_start + i128::from(placement.duration_ticks);
            let mut single_placement = *placement;
            single_placement.loop_config.enabled = false;
            for note in pool.values() {
                if note.velocity == 0 || !note.triggers(project.rng_seed) {
                    continue;
                }
                let count = count_note_events(note, placement, placement_start, placement_end);
                projected_notes = projected_notes.saturating_add(count);
                if placement.loop_repeat().is_some() {
                    projected_without_loops = projected_without_loops.saturating_add(
                        count_note_events(note, &single_placement, placement_start, placement_end),
                    );
                } else {
                    projected_without_loops = projected_without_loops.saturating_add(count);
                }
            }
        }
    }
    let max_clip_placement_reuse = clip_placements.values().copied().max().unwrap_or(0);
    let placement_tiling = max_clip_placement_reuse > 1;
    let loops_enabled = loop_enabled_placements > 0;
    NoteProjectionReport {
        projected_notes,
        projected_without_loops,
        cap: crate::loop_plan::MAX_MATERIALIZED_NOTE_COPIES as u64,
        audible_midi_placements,
        loop_enabled_placements,
        max_clip_placement_reuse,
        loops_enabled,
        placement_tiling,
    }
}

/// 把一份工程投影成 dsp 分析的谱面输入。
pub fn score_input_from_project(
    project: &YebanProjectV1,
) -> Result<ScoreInput, crate::error::ModelError> {
    let projection = note_projection_report(project);
    if projection.truncated() {
        return Err(crate::error::ModelError::NoteProjectionTooLarge {
            copies: projection.projected_notes,
            limit: crate::loop_plan::MAX_MATERIALIZED_NOTE_COPIES,
            loop_enabled: projection.loops_enabled,
            placement_tiling: projection.placement_tiling,
            advice: projection.advice(),
        });
    }
    let beats_per_bar = beats_per_bar(project);
    let exact_beats_per_bar = exact_beats_per_bar(project);
    let bar_grid = (!project.time_signature_map.is_empty())
        .then(|| crate::BarGrid::new(project.time_signature, &project.time_signature_map))
        .flatten();
    let (key_tonic_pc, is_minor) = key_tonic_pc(project.key_signature);
    let mut meter_changes = vec![(0.0_f32, exact_beats_per_bar)];
    for (tick, signature) in &project.time_signature_map {
        if *tick > 0 {
            meter_changes.push((
                *tick as f32 / PPQ as f32,
                exact_beats_for_signature(*signature),
            ));
        }
    }
    Ok(ScoreInput {
        notes: project_notes(
            project,
            crate::loop_plan::MAX_MATERIALIZED_NOTE_COPIES,
            false,
        )?,
        tempo_map: project_tempo_map(project),
        beats_per_bar,
        exact_beats_per_bar: Some(exact_beats_per_bar),
        meter_changes,
        key_tonic_pc,
        is_minor,
        markers: if !project.time_signature_map.is_empty() && bar_grid.is_none() {
            Vec::new()
        } else {
            project_markers(project, exact_beats_per_bar, bar_grid.as_ref())
        },
    })
}

/// 把工程投影成谱面输入，但超过上限时截取前 `cap` 个音符事件并返回真实投影报告。
/// 这是总览在超大投影下的显式 partial 出口（不静默裁掉：调用方必须把报告写进响应）。
#[must_use]
pub fn score_input_from_project_partial(
    project: &YebanProjectV1,
) -> (ScoreInput, NoteProjectionReport) {
    let projection = note_projection_report(project);
    let cap = crate::loop_plan::MAX_MATERIALIZED_NOTE_COPIES;
    let beats_per_bar = beats_per_bar(project);
    let exact_beats_per_bar = exact_beats_per_bar(project);
    let bar_grid = (!project.time_signature_map.is_empty())
        .then(|| crate::BarGrid::new(project.time_signature, &project.time_signature_map))
        .flatten();
    let (key_tonic_pc, is_minor) = key_tonic_pc(project.key_signature);
    let mut meter_changes = vec![(0.0_f32, exact_beats_per_bar)];
    for (tick, signature) in &project.time_signature_map {
        if *tick > 0 {
            meter_changes.push((
                *tick as f32 / PPQ as f32,
                exact_beats_for_signature(*signature),
            ));
        }
    }
    let notes = project_notes(project, cap, true).unwrap_or_default();
    (
        ScoreInput {
            notes,
            tempo_map: project_tempo_map(project),
            beats_per_bar,
            exact_beats_per_bar: Some(exact_beats_per_bar),
            meter_changes,
            key_tonic_pc,
            is_minor,
            markers: if !project.time_signature_map.is_empty() && bar_grid.is_none() {
                Vec::new()
            } else {
                project_markers(project, exact_beats_per_bar, bar_grid.as_ref())
            },
        },
        projection,
    )
}

/// 调号 → （主音音高类别，是否小调）。
#[must_use]
pub fn key_tonic_pc(key: Option<KeySignature>) -> (u8, bool) {
    let key = some_or_return!(key, (0, false));
    let major_tonic = (i32::from(key.sharps_flats) * 7).rem_euclid(12);
    if key.is_minor {
        (
            u8::try_from((major_tonic + 9).rem_euclid(12)).unwrap_or(0),
            true,
        )
    } else {
        (u8::try_from(major_tonic).unwrap_or(0), false)
    }
}

/// 每小节拍数（四分音符拍数，向下取整供旧 u32 字段）：`numerator × 4 / denominator`。
#[must_use]
fn beats_per_bar(project: &YebanProjectV1) -> u32 {
    let numerator = u32::from(project.time_signature.numerator);
    let denominator = u32::from(project.time_signature.denominator);
    if denominator == 0 {
        return 4;
    }
    (numerator.saturating_mul(4) / denominator).max(1)
}

/// 精确每小节拍数（四分音符拍数）：`5/8 → 2.5`、`7/16 → 1.75`、`3/8 → 1.5`、`9/8 → 4.5`、`1/32 → 0.125`。
#[must_use]
fn exact_beats_per_bar(project: &YebanProjectV1) -> f32 {
    exact_beats_for_signature(project.time_signature)
}

fn exact_beats_for_signature(signature: crate::project::TimeSignature) -> f32 {
    let numerator = f32::from(signature.numerator);
    let denominator = f32::from(signature.denominator);
    if denominator <= 0.0 || numerator <= 0.0 {
        return 4.0;
    }
    numerator * 4.0 / denominator
}

/// 打击轨判定：采样器路径、轨预设 ID 或内置乐器名包含打击乐特征词。
#[must_use]
fn track_is_percussion(track: &TrackV3) -> bool {
    fn has_perc_keyword(raw: &str) -> bool {
        let lower = raw.to_ascii_lowercase();
        const KEYWORDS: &[&str] = &[
            "drum",
            "perc",
            "kick",
            "snare",
            "hihat",
            "hi-hat",
            "cymbal",
            "taiko",
            "808",
            "909",
            "conga",
            "bongo",
            "shaker",
            "tambourine",
        ];
        KEYWORDS.iter().any(|kw| lower.contains(kw))
    }

    if track
        .sampler
        .as_ref()
        .is_some_and(|binding| has_perc_keyword(&binding.path))
    {
        return true;
    }
    if track
        .preset
        .as_deref()
        .and_then(|p| p.preset_id.as_deref())
        .is_some_and(has_perc_keyword)
    {
        return true;
    }
    track.devices.iter().any(|device| {
        device.kind == crate::project::DeviceKind::InternalInstrument
            && has_perc_keyword(&device.name)
    })
}

/// tick → 拍（`PPQ` = 960 tick/拍）。
#[must_use]
fn ticks_to_beats(tick: u64) -> f32 {
    tick as f32 / PPQ as f32
}

/// 工程的全部音符事件（可闻轨、已触发、循环展开、连击拆分、裁到摆放末端）。
fn project_notes(
    project: &YebanProjectV1,
    limit: usize,
    truncate: bool,
) -> Result<Vec<NoteEvent>, crate::error::ModelError> {
    let track_index: std::collections::BTreeMap<crate::ids::EntityId, u32> = project
        .display_track_ids()
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, u32::try_from(index).unwrap_or(u32::MAX)))
        .collect();
    let any_track_solo = project.any_solo_excluding_master();
    let any_clip_solo = project.any_clip_solo();
    let mut notes = Vec::new();
    for track in project.tracks.values() {
        let &index = some_or_continue!(track_index.get(&track.id));
        if !project.track_is_audible_with(track.id, any_track_solo) {
            continue;
        }
        let percussion_by_path = track_is_percussion(track);
        for placement in track.clips.values() {
            if truncate && notes.len() >= limit {
                break;
            }
            if !YebanProjectV1::placement_is_audible_with(placement, any_clip_solo) {
                continue;
            }
            let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
            let ClipContent::Midi { notes: pool } = &entry.content else {
                continue;
            };
            let placement_start = i128::from(placement.start_tick);
            let placement_end = placement_start + i128::from(placement.duration_ticks);
            for note in pool.values() {
                if truncate && notes.len() >= limit {
                    break;
                }
                // 力度 0 的 MIDI 音符在引擎里是静音的，不得计入概览时长/密度。
                if note.velocity == 0 || !note.triggers(project.rng_seed) {
                    continue;
                }
                let is_percussion = percussion_by_path || note.channel == Some(9);
                push_note_copies(
                    &mut notes,
                    note,
                    placement,
                    placement_start,
                    placement_end,
                    index,
                    is_percussion,
                    limit,
                    truncate,
                )?;
            }
        }
    }
    notes.sort_by(|a, b| {
        a.start_beat
            .total_cmp(&b.start_beat)
            .then_with(|| a.midi.cmp(&b.midi))
            .then_with(|| a.duration_beats.total_cmp(&b.duration_beats))
            .then_with(|| a.track.cmp(&b.track))
    });
    Ok(notes)
}

/// 一个音符在一个摆放里的全部副本（循环展开 × 连击拆分），写进 `out`。
#[allow(clippy::too_many_arguments)]
fn push_note_copies(
    out: &mut Vec<NoteEvent>,
    note: &MidiNote,
    placement: &crate::project::ClipPlacement,
    placement_start: i128,
    placement_end: i128,
    track: u32,
    is_percussion: bool,
    limit: usize,
    truncate: bool,
) -> Result<(), crate::error::ModelError> {
    let ratchet = u64::from(note.ratchet.unwrap_or(1).clamp(1, 16));
    let micro = i128::from(note.micro_timing_ticks.unwrap_or(0));
    let remaining = limit.saturating_sub(out.len());
    let (emitted, omitted) = placement.for_each_note_copy_limited(
        note.start_tick,
        note.duration_ticks,
        remaining,
        |copy_start, copy_duration| {
            let step = (copy_duration / ratchet).max(1);
            let offset = i128::from(copy_start) + micro;
            for pulse in 0..ratchet {
                if truncate && out.len() >= limit {
                    break;
                }
                let raw_start = placement_start + offset + (pulse * step) as i128;
                let start_tick = raw_start.clamp(0, placement_end).min(i128::from(u64::MAX));
                let end_tick = (start_tick + i128::from(step))
                    .min(placement_end)
                    .min(i128::from(u64::MAX));
                if end_tick <= start_tick {
                    continue;
                }
                let start_tick = start_tick as u64;
                let end_tick = end_tick as u64;
                out.push(NoteEvent {
                    start_beat: ticks_to_beats(start_tick),
                    duration_beats: ticks_to_beats(end_tick - start_tick),
                    midi: note.pitch,
                    velocity: note.velocity,
                    track,
                    is_percussion,
                });
            }
        },
    );
    if omitted > 0 && !truncate {
        return Err(crate::error::ModelError::LoopExpansionTooLarge {
            copies: emitted + omitted,
            limit,
        });
    }
    Ok(())
}

/// 速度图：0 拍条目（工程 `bpm`）+ `tempo_map` 的点（tick → 拍）。
fn project_tempo_map(project: &YebanProjectV1) -> Vec<TempoChange> {
    let mut map = Vec::with_capacity(project.tempo_map.len() + 1);
    if project.bpm.is_finite() && project.bpm > 0.0 {
        map.push(TempoChange {
            beat: 0.0,
            bpm: project.bpm as f32,
        });
    }
    for (tick, bpm) in &project.tempo_map {
        if bpm.is_finite() && *bpm > 0.0 {
            map.push(TempoChange {
                beat: ticks_to_beats(*tick),
                bpm: *bpm as f32,
            });
        }
    }
    map
}

/// 按拍号图投影段落标记；同一小节只保留最早的段落，并尊重 `section.end_tick`。
fn project_markers(
    project: &YebanProjectV1,
    exact_bpb: f32,
    bar_grid: Option<&crate::BarGrid>,
) -> Vec<SectionMarker> {
    let mut sections: Vec<_> = project.sections.values().collect();
    sections.sort_by_key(|section| (section.start_tick, section.id));
    let mut markers = Vec::with_capacity(sections.len());
    for section in sections {
        let bar = match bar_grid {
            Some(grid) => u32::try_from(grid.position_at(section.start_tick).bar)
                .unwrap_or(u32::MAX)
                .saturating_add(1),
            None => ((ticks_to_beats(section.start_tick) / exact_bpb + 1e-4).floor() as u32)
                .saturating_add(1),
        };
        let end_bar = if section.end_tick > section.start_tick {
            let last_tick = section.end_tick - 1;
            let raw_end = match bar_grid {
                Some(grid) => u32::try_from(grid.position_at(last_tick).bar)
                    .unwrap_or(u32::MAX)
                    .saturating_add(1),
                None => ((ticks_to_beats(last_tick) / exact_bpb + 1e-4).floor() as u32)
                    .saturating_add(1),
            };
            Some(raw_end.max(bar))
        } else {
            None
        };
        if markers
            .last()
            .is_some_and(|last: &SectionMarker| last.bar == bar)
        {
            continue;
        }
        markers.push(SectionMarker {
            bar,
            end_bar,
            label: section.name.clone(),
            expected_level: None,
        });
    }
    markers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_velocity_notes_are_excluded_from_overview_input() {
        let mut project = crate::samples::project_with_notes(2);
        let baseline = score_input_from_project(&project)
            .expect("baseline")
            .notes
            .len();
        for entry in project.clip_pool.values_mut() {
            if let ClipContent::Midi { notes } = &mut entry.content
                && let Some(note) = notes.values_mut().next()
            {
                note.velocity = 0;
                break;
            }
        }
        let score = score_input_from_project(&project).expect("zero-velocity projection");
        assert!(
            !score.notes.is_empty(),
            "零力度音符剔除后必须至少留下一个可闻音符"
        );
        assert!(
            score.notes.iter().all(|note| note.velocity > 0),
            "不可闻的零力度音符不得计入概览谱面"
        );
        assert!(
            score.notes.len() < baseline,
            "零力度音符必须从概览时长/密度里剔除"
        );
    }

    #[test]
    fn time_signature_map_projects_meter_changes_for_overview() {
        use crate::project::TimeSignature;
        let mut project = crate::samples::project_with_notes(2);
        project.time_signature = TimeSignature {
            numerator: 4,
            denominator: 4,
        };
        project.time_signature_map.clear();
        project.time_signature_map.insert(
            crate::ids::PPQ * 4,
            TimeSignature {
                numerator: 3,
                denominator: 4,
            },
        );
        let score = score_input_from_project(&project).expect("meter projection");
        assert_eq!(
            score.meter_changes,
            vec![(0.0, 4.0), (4.0, 3.0)],
            "拍号图必须进入谱面输入，才能驱动概览分段小节"
        );
        assert!(
            meter_gap_notice(&project).is_none(),
            "合法拍号图已支持，不应再报告 TopLevelMeter 缺口"
        );
    }

    #[test]
    fn one_over_32_overview_grid_covers_full_duration() {
        use crate::project::TimeSignature;
        // 2.0s @120BPM = 4 quarter beats; 1/32 bar = 0.125 beat, so 32 bars
        // with the last starting at 3.875 beats (1.9375s). Neighbouring
        // signatures that already worked must not regress.
        for (numerator, denominator, exact, bars) in [
            (1_u8, 32_u8, 0.125_f32, 32_usize),
            (1, 16, 0.25, 16),
            (2, 32, 0.25, 16),
            (5, 8, 2.5, 2),
        ] {
            let mut project = crate::samples::project_with_notes(2);
            project.time_signature = TimeSignature {
                numerator,
                denominator,
            };
            project.time_signature_map.clear();
            let score = score_input_from_project(&project).expect("overview projection");
            assert_eq!(
                score.exact_beats_per_bar,
                Some(exact),
                "{numerator}/{denominator} exact beats per bar"
            );
            assert_eq!(score.meter_changes, vec![(0.0, exact)]);
            let bounds = score.bar_bounds_until(4.0);
            assert_eq!(bounds.len(), bars, "{numerator}/{denominator} bar count");
            assert_eq!(
                bounds.last().map(|bound| bound.1),
                Some(exact * bars as f32)
            );
        }
        let mut project = crate::samples::project_with_notes(2);
        project.time_signature = TimeSignature {
            numerator: 1,
            denominator: 32,
        };
        project.time_signature_map.clear();
        let score = score_input_from_project(&project).expect("1/32 projection");
        let bounds = score.bar_bounds_until(12.0);
        assert_eq!(bounds.len(), 96, "6.0s at 1/32 must yield 96 bars");
        assert_eq!(bounds.last(), Some(&(11.875, 12.0)));
    }
}
