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
    right.pitch_bend_curve = note
        .pitch_bend_curve
        .iter()
        .copied()
        .filter(|(t, _)| *t > rel_split)
        .map(|(t, cents)| (t - rel_split, cents))
        .collect();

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
    use crate::music::MidiNote;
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
        assert_eq!(right.pitch_bend_curve, vec![(240, -200)]);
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
}
