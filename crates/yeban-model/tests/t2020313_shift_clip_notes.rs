//! Regression tests (T-FIX-2020313): `Op::ShiftClipNotes` whole-clip
//! shift — atomic bounds validation, anchor precondition, inverse.

use yeban_model::ops::Op;
use yeban_model::samples::demo_project;
use yeban_model::{EntityId, YebanProjectV1};

fn midi_clip(project: &YebanProjectV1) -> (EntityId, EntityId, Vec<(u64, u8)>) {
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            if let Some(clip) = project.clip_pool.get(&placement.clip_id)
                && let Some(notes) = clip.content.notes()
                && !notes.is_empty()
            {
                let mut positions: Vec<(u64, u8)> = notes
                    .values()
                    .map(|note| (note.start_tick, note.pitch))
                    .collect();
                positions.sort();
                return (track.id, placement.clip_id, positions);
            }
        }
    }
    panic!("demo project must contain a non-empty midi clip");
}

fn positions(project: &YebanProjectV1, clip_id: EntityId) -> Vec<(u64, u8)> {
    let mut out: Vec<(u64, u8)> = project.clip_pool[&clip_id]
        .content
        .notes()
        .expect("midi clip")
        .values()
        .map(|note| (note.start_tick, note.pitch))
        .collect();
    out.sort();
    out
}

#[test]
fn shift_clip_notes_applies_and_inverts_atomically() {
    let mut project = demo_project();
    let (track_id, clip_id, before) = midi_clip(&project);
    let min_start = before.iter().map(|(start, _)| *start).min().expect("notes");
    let min_pitch = before.iter().map(|(_, pitch)| *pitch).min().expect("notes");
    let op = Op::ShiftClipNotes {
        track_id,
        clip_id,
        delta_tick: 240,
        delta_pitch: 2,
        from_min_start_tick: Some(min_start),
        from_min_pitch: Some(min_pitch),
    };
    op.apply(&mut project).expect("shift applies");
    let shifted: Vec<(u64, u8)> = before
        .iter()
        .map(|(start, pitch)| (start + 240, pitch + 2))
        .collect();
    assert_eq!(positions(&project, clip_id), shifted);
    // Re-applying the same anchored op must fail (anchor moved).
    assert!(op.apply(&mut project).is_err());
    assert_eq!(positions(&project, clip_id), shifted);
    op.apply_inverse(&mut project).expect("inverse applies");
    assert_eq!(positions(&project, clip_id), before);
}

#[test]
fn shift_clip_notes_rejects_out_of_bounds_without_mutating() {
    let mut project = demo_project();
    let (track_id, clip_id, before) = midi_clip(&project);
    // Pitch overflow: +127 semitones pushes every note out of range.
    let op = Op::ShiftClipNotes {
        track_id,
        clip_id,
        delta_tick: 0,
        delta_pitch: 127,
        from_min_start_tick: None,
        from_min_pitch: None,
    };
    assert!(op.apply(&mut project).is_err());
    assert_eq!(positions(&project, clip_id), before, "no partial shift");
    // Negative tick overflow.
    let op = Op::ShiftClipNotes {
        track_id,
        clip_id,
        delta_tick: -1_000_000,
        delta_pitch: 0,
        from_min_start_tick: None,
        from_min_pitch: None,
    };
    assert!(op.apply(&mut project).is_err());
    assert_eq!(positions(&project, clip_id), before, "no partial shift");
}
