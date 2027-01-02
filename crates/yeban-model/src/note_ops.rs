//! Shared MIDI note split & merge operations used by both GUI and MCP.

use crate::ids::EntityId;
use crate::music::MidiNote;
use crate::ops::Op;
use crate::project::YebanProjectV1;

/// Split a single MIDI note at `split_tick`, returning undoable `Op`s.
///
/// Syllable/phoneme annotations stay on the left half only (fixing the previous
/// duplication bug where both halves inherited identical lyrics), and pitch-bend
/// curve points are partitioned at the relative offset `split_tick - start_tick`
/// with right-half points shifted to start relative to the right half.
#[must_use]
pub fn split_note_ops(
    project: &YebanProjectV1,
    track_id: EntityId,
    clip_id: EntityId,
    note_id: EntityId,
    split_tick: u64,
) -> Vec<Op> {
    let Ok(note) = project.note(&clip_id, &note_id) else {
        return Vec::new();
    };
    let start = note.start_tick;
    let Some(end) = start.checked_add(note.duration_ticks) else {
        return Vec::new();
    };
    if split_tick <= start || split_tick >= end {
        return Vec::new();
    }
    let rel_split = split_tick - start;

    let mut left = note.clone();
    left.id = EntityId::new();
    left.start_tick = start;
    left.duration_ticks = rel_split;
    if let Some(slide) = &mut left.slide {
        // Segment the slide at the split: the left half keeps only the
        // portion inside its own span instead of a copy that overruns it.
        slide.duration_ticks = slide.duration_ticks.min(rel_split);
    }
    left.pitch_bend_curve = note
        .pitch_bend_curve
        .iter()
        .copied()
        .filter(|(t, _)| *t <= rel_split)
        .collect();

    let mut right = note.clone();
    right.id = EntityId::new();
    right.start_tick = split_tick;
    right.duration_ticks = end - split_tick;
    right.syllable = None;
    right.phonemes.clear();
    // Micro-timing offsets the onset; copying it would shift the right half
    // off the split point, so it stays on the left half only.
    right.micro_timing_ticks = None;
    // Ratchet subdivides the whole note; copying it would double the hits.
    right.ratchet = None;
    right.slide = match &note.slide {
        // A slide still in progress at the split continues over its remaining
        // ticks; one that already finished does not restart on the right half.
        Some(slide) if slide.duration_ticks > rel_split => {
            let mut rest = *slide;
            rest.duration_ticks = slide.duration_ticks - rel_split;
            Some(rest)
        }
        _ => None,
    };
    let mut right_bend: Vec<(u64, i16)> = Vec::new();
    if !note.pitch_bend_curve.is_empty() {
        // Seed the right half with the bend value at the split point (exact
        // point or linear interpolation) so the boundary value is not lost.
        right_bend.push((0, bend_value_at(&note.pitch_bend_curve, rel_split)));
    }
    right_bend.extend(
        note.pitch_bend_curve
            .iter()
            .copied()
            .filter(|(t, _)| *t > rel_split)
            .map(|(t, cents)| (t - rel_split, cents)),
    );
    right.pitch_bend_curve = right_bend;

    vec![
        Op::DeleteNote {
            track_id,
            clip_id,
            note_id,
            previous_note: note.clone(),
        },
        Op::AddNote {
            track_id,
            clip_id,
            note: left,
        },
        Op::AddNote {
            track_id,
            clip_id,
            note: right,
        },
    ]
}

/// Bend value (cents) at relative tick `at`: exact point if present, else
/// linear interpolation between the surrounding points (clamped to the
/// nearest endpoint outside the curve span).
fn bend_value_at(curve: &[(u64, i16)], at: u64) -> i16 {
    let mut previous: Option<(u64, i16)> = None;
    for &(tick, cents) in curve {
        if tick == at {
            return cents;
        }
        if tick > at {
            return match previous {
                None => cents,
                Some((prev_tick, prev_cents)) => {
                    let span = (tick - prev_tick) as f64;
                    let frac = (at - prev_tick) as f64 / span;
                    (f64::from(prev_cents) + frac * f64::from(cents - prev_cents)).round() as i16
                }
            };
        }
        previous = Some((tick, cents));
    }
    previous.map_or(0, |(_, cents)| cents)
}

/// Merge 2+ same-pitch MIDI notes in the same clip into one spanning note.
///
/// Preserves the maximum velocity, the first non-empty `syllable`/`phonemes`
/// ordered by `start_tick`, and merges pitch-bend curves shifted into the new
/// note's coordinate frame (sorted ascending by tick).
pub fn merge_notes_ops(
    project: &YebanProjectV1,
    track_id: EntityId,
    clip_id: EntityId,
    note_ids: &[EntityId],
) -> Result<Vec<Op>, String> {
    if note_ids.len() < 2 {
        return Err("merge requires at least 2 note IDs".to_owned());
    }
    let mut notes: Vec<&MidiNote> = Vec::with_capacity(note_ids.len());
    let mut seen = std::collections::BTreeSet::new();
    for &id in note_ids {
        if !seen.insert(id) {
            continue;
        }
        notes.push(project.note(&clip_id, &id).map_err(|e| e.to_string())?);
    }
    if notes.len() < 2 {
        return Err("merge requires at least 2 distinct note IDs".to_owned());
    }
    let target_pitch = notes[0].pitch;
    if notes.iter().any(|n| n.pitch != target_pitch) {
        return Err("cannot merge notes with different pitches".to_owned());
    }
    notes.sort_by_key(|n| (n.start_tick, n.id));

    // A gap between consecutive notes would be silently filled with sounding
    // material; refuse loudly instead of inventing notes over the rest.
    for pair in notes.windows(2) {
        let prev_end = pair[0].start_tick.saturating_add(pair[0].duration_ticks);
        if prev_end < pair[1].start_tick {
            return Err(format!(
                "cannot merge non-contiguous notes: gap of {} ticks between end {} and start {}",
                pair[1].start_tick - prev_end,
                prev_end,
                pair[1].start_tick
            ));
        }
    }
    // The merged note keeps the earliest note expression (velocity is the
    // documented maximum); differing expression on later notes would be
    // silently dropped, so refuse and name the field.
    let first = notes[0];
    for note in &notes[1..] {
        let lost = if note.probability != first.probability {
            Some("probability")
        } else if note.ratchet != first.ratchet {
            Some("ratchet")
        } else if note.micro_timing_ticks != first.micro_timing_ticks {
            Some("microTimingTicks")
        } else if note.slide != first.slide {
            Some("slide")
        } else if note.channel != first.channel {
            Some("channel")
        } else {
            None
        };
        if let Some(field) = lost {
            return Err(format!(
                "cannot merge: later note {field} differs from the earliest note and would be lost"
            ));
        }
    }

    let min_start = notes.iter().map(|n| n.start_tick).min().unwrap_or(0);
    let max_end = notes
        .iter()
        .map(|n| n.start_tick.saturating_add(n.duration_ticks))
        .max()
        .unwrap_or(min_start);
    let duration_ticks = max_end.saturating_sub(min_start).max(1);
    let max_velocity = notes.iter().map(|n| n.velocity).max().unwrap_or(100);
    let syllable = notes.iter().find_map(|n| n.syllable.clone());
    let phonemes = notes
        .iter()
        .find(|n| !n.phonemes.is_empty())
        .map(|n| n.phonemes.clone())
        .unwrap_or_default();

    let mut bend: Vec<(u64, i16)> = Vec::new();
    for n in &notes {
        let offset = n.start_tick.saturating_sub(min_start);
        for &(t, cents) in &n.pitch_bend_curve {
            bend.push((t.saturating_add(offset), cents));
        }
    }
    bend.sort_by_key(|&(t, _)| t);
    bend.dedup_by_key(|(t, _)| *t);

    let mut merged = notes[0].clone();
    merged.id = EntityId::new();
    merged.start_tick = min_start;
    merged.duration_ticks = duration_ticks;
    merged.velocity = max_velocity;
    merged.syllable = syllable;
    merged.phonemes = phonemes;
    merged.pitch_bend_curve = bend;

    let mut ops = Vec::with_capacity(notes.len() + 1);
    for n in &notes {
        ops.push(Op::DeleteNote {
            track_id,
            clip_id,
            note_id: n.id,
            previous_note: (*n).clone(),
        });
    }
    ops.push(Op::AddNote {
        track_id,
        clip_id,
        note: merged,
    });
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use super::{merge_notes_ops, split_note_ops};
    use crate::ids::EntityId;
    use crate::music::{CurveType, MidiNote, SlideConfig};
    use crate::ops::Op;
    use crate::project::{ClipContent, ClipPlacement, ClipPoolEntry};
    use crate::samples::filled_project;
    use std::collections::BTreeMap;

    fn project_with_note(note: MidiNote) -> (crate::project::YebanProjectV1, EntityId, EntityId) {
        let mut project = filled_project();
        let track_id = *project
            .tracks
            .keys()
            .find(|id| **id != project.master_bus_track_id)
            .expect("non-master track");
        let clip_id = EntityId::new();
        let mut notes = BTreeMap::new();
        notes.insert(note.id, note);
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "test".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let placement_id = EntityId::new();
        project.tracks.get_mut(&track_id).unwrap().clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 3840,
                muted: false,
                solo: false,
                loop_config: crate::project::LoopConfig::default(),
                fade_in_ticks: None,
                fade_out_ticks: None,
                offset_samples: None,
                source_start_samples: None,
            },
        );
        (project, track_id, clip_id)
    }

    #[test]
    fn split_note_keeps_lyrics_on_left_and_shifts_pitch_bend_to_right() {
        let note_id = EntityId::new();
        let note = MidiNote {
            id: note_id,
            start_tick: 480,
            duration_ticks: 960,
            pitch: 60,
            velocity: 100,
            channel: None,
            probability: None,
            ratchet: None,
            micro_timing_ticks: None,
            slide: None,
            pitch_bend_curve: vec![(0, 0), (480, 100), (720, -200)],
            syllable: Some("la".to_owned()),
            phonemes: vec!["l".to_owned(), "a".to_owned()],
            detune_cents: None,
        };
        let (project, track_id, clip_id) = project_with_note(note);
        let ops = split_note_ops(&project, track_id, clip_id, note_id, 960);
        assert_eq!(ops.len(), 3);
        let (Op::AddNote { note: left, .. }, Op::AddNote { note: right, .. }) = (&ops[1], &ops[2])
        else {
            panic!("expected AddNote pair");
        };
        assert_eq!(left.start_tick, 480);
        assert_eq!(left.duration_ticks, 480);
        assert_eq!(left.syllable.as_deref(), Some("la"));
        assert_eq!(left.phonemes, vec!["l", "a"]);
        assert_eq!(left.pitch_bend_curve, vec![(0, 0), (480, 100)]);

        assert_eq!(right.start_tick, 960);
        assert_eq!(right.duration_ticks, 480);
        assert!(right.syllable.is_none());
        assert!(right.phonemes.is_empty());
        assert_eq!(right.pitch_bend_curve, vec![(0, 100), (240, -200)]);
    }

    #[test]
    fn merge_notes_combines_span_velocity_lyrics_and_bends() {
        let id1 = EntityId::new();
        let id2 = EntityId::new();
        let n1 = MidiNote {
            id: id1,
            start_tick: 0,
            duration_ticks: 480,
            pitch: 64,
            velocity: 80,
            channel: None,
            probability: None,
            ratchet: None,
            micro_timing_ticks: None,
            slide: None,
            pitch_bend_curve: vec![(0, 50)],
            syllable: Some("mi".to_owned()),
            phonemes: vec!["m".to_owned(), "i".to_owned()],
            detune_cents: None,
        };
        let n2 = MidiNote {
            id: id2,
            start_tick: 480,
            duration_ticks: 480,
            pitch: 64,
            velocity: 110,
            channel: None,
            probability: None,
            ratchet: None,
            micro_timing_ticks: None,
            slide: None,
            pitch_bend_curve: vec![(120, -50)],
            syllable: None,
            phonemes: Vec::new(),
            detune_cents: None,
        };
        let (mut project, track_id, clip_id) = project_with_note(n1);
        if let ClipContent::Midi { notes } =
            &mut project.clip_pool.get_mut(&clip_id).unwrap().content
        {
            notes.insert(id2, n2);
        }
        let ops = merge_notes_ops(&project, track_id, clip_id, &[id2, id1]).expect("merge ok");
        assert_eq!(ops.len(), 3);
        let Op::AddNote { note: merged, .. } = &ops[2] else {
            panic!("expected merged AddNote");
        };
        assert_eq!(merged.start_tick, 0);
        assert_eq!(merged.duration_ticks, 960);
        assert_eq!(merged.velocity, 110);
        assert_eq!(merged.syllable.as_deref(), Some("mi"));
        assert_eq!(merged.pitch_bend_curve, vec![(0, 50), (600, -50)]);
    }

    fn plain_note(id: EntityId, start_tick: u64, duration_ticks: u64) -> MidiNote {
        MidiNote {
            id,
            start_tick,
            duration_ticks,
            pitch: 60,
            velocity: 100,
            channel: None,
            probability: None,
            ratchet: None,
            micro_timing_ticks: None,
            slide: None,
            pitch_bend_curve: Vec::new(),
            syllable: None,
            phonemes: Vec::new(),
            detune_cents: None,
        }
    }

    fn insert_note(
        project: &mut crate::project::YebanProjectV1,
        clip_id: EntityId,
        note: MidiNote,
    ) {
        if let ClipContent::Midi { notes } =
            &mut project.clip_pool.get_mut(&clip_id).unwrap().content
        {
            notes.insert(note.id, note);
        }
    }

    #[test]
    fn split_segments_slide_micro_ratchet_and_bend_boundary() {
        let note_id = EntityId::new();
        let mut note = plain_note(note_id, 0, 480);
        note.probability = Some(0.5);
        note.ratchet = Some(4);
        note.micro_timing_ticks = Some(100);
        note.slide = Some(SlideConfig {
            duration_ticks: 480,
            target_pitch: 72,
            curve: CurveType::Linear,
        });
        note.pitch_bend_curve = vec![(0, 100), (240, 200), (479, -100)];
        let (project, track_id, clip_id) = project_with_note(note);
        let ops = split_note_ops(&project, track_id, clip_id, note_id, 240);
        let (Op::AddNote { note: left, .. }, Op::AddNote { note: right, .. }) = (&ops[1], &ops[2])
        else {
            panic!("expected AddNote pair");
        };
        assert_eq!(left.slide.as_ref().unwrap().duration_ticks, 240);
        assert_eq!(left.micro_timing_ticks, Some(100));
        assert_eq!(left.ratchet, Some(4));
        assert_eq!(left.pitch_bend_curve, vec![(0, 100), (240, 200)]);
        // Right half: slide continues over remaining ticks, micro/ratchet not
        // copied, bend seeded with the boundary value at the split.
        assert_eq!(right.slide.as_ref().unwrap().duration_ticks, 240);
        assert_eq!(right.micro_timing_ticks, None);
        assert_eq!(right.ratchet, None);
        assert_eq!(right.pitch_bend_curve, vec![(0, 200), (239, -100)]);
    }

    #[test]
    fn merge_rejects_gap_and_expression_loss() {
        let id1 = EntityId::new();
        let id2 = EntityId::new();
        let mut n1 = plain_note(id1, 3840, 480);
        n1.velocity = 80;
        n1.probability = Some(0.5);
        let mut n2 = plain_note(id2, 4800, 480);
        n2.velocity = 120;
        n2.ratchet = Some(4);
        let (mut project, track_id, clip_id) = project_with_note(n1);
        insert_note(&mut project, clip_id, n2);
        let err = merge_notes_ops(&project, track_id, clip_id, &[id1, id2])
            .expect_err("gap merge refused");
        assert!(err.contains("gap of 480 ticks"), "{err}");

        // Contiguous but the later ratchet would be silently dropped.
        let id3 = EntityId::new();
        let mut n3 = plain_note(id3, 4320, 480);
        n3.probability = Some(0.5);
        n3.ratchet = Some(4);
        insert_note(&mut project, clip_id, n3);
        let err = merge_notes_ops(&project, track_id, clip_id, &[id1, id3])
            .expect_err("ratchet loss refused");
        assert!(err.contains("ratchet"), "{err}");
    }
}
