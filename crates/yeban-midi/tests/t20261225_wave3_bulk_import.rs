//! Regression test for Wave 3 P2-9: split-track MIDI import packs notes directly into
//! freshly created `Op::AddClip` entries instead of emitting thousands of `Op::AddNote` ops.

use std::collections::BTreeMap;

use yeban_midi::import::{MidiImportOptions, plan_midi_import};
use yeban_midi::midi::parse_smf;
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, EntityId, Op, TrackKind, TrackV3, YebanProjectV1,
};

fn push_vlq(out: &mut Vec<u8>, mut value: u32) {
    let mut buf = [0u8; 5];
    let mut len = 0usize;
    buf[len] = (value & 0x7F) as u8;
    len += 1;
    value >>= 7;
    while value > 0 {
        buf[len] = ((value & 0x7F) | 0x80) as u8;
        len += 1;
        value >>= 7;
    }
    for i in (0..len).rev() {
        out.push(buf[i]);
    }
}

fn build_two_track_smf(track1_notes: usize) -> Vec<u8> {
    let mut smf = Vec::new();
    smf.extend_from_slice(b"MThd");
    smf.extend_from_slice(&6u32.to_be_bytes());
    smf.extend_from_slice(&1u16.to_be_bytes()); // format 1
    smf.extend_from_slice(&2u16.to_be_bytes()); // 2 tracks
    smf.extend_from_slice(&480u16.to_be_bytes());

    // Track 0: 4 quarter notes.
    let mut t0 = Vec::new();
    for i in 0..4 {
        push_vlq(&mut t0, if i == 0 { 0 } else { 240 });
        t0.extend_from_slice(&[0x90, 60, 100]);
        push_vlq(&mut t0, 240);
        t0.extend_from_slice(&[0x80, 60, 0]);
    }
    t0.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    smf.extend_from_slice(b"MTrk");
    smf.extend_from_slice(&(t0.len() as u32).to_be_bytes());
    smf.extend_from_slice(&t0);

    // Track 1: 10,000 short notes.
    let mut t1 = Vec::with_capacity(track1_notes * 8 + 4);
    for i in 0..track1_notes {
        let key = (48 + (i % 24)) as u8;
        t1.extend_from_slice(&[0x00, 0x91, key, 90, 60, 0x81, key, 0]);
    }
    t1.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    smf.extend_from_slice(b"MTrk");
    smf.extend_from_slice(&(t1.len() as u32).to_be_bytes());
    smf.extend_from_slice(&t1);

    smf
}

#[test]
fn split_track_midi_import_packs_10k_notes_into_add_clip() {
    let mut project = YebanProjectV1::default();
    let master = project.master_bus_track_id;
    project.tracks.entry(master).or_insert_with(|| TrackV3 {
        id: master,
        name: "Master".to_owned(),
        kind: TrackKind::Master,
        ..TrackV3::default()
    });
    let t0 = EntityId::new();
    let c0 = EntityId::new();
    let p0 = EntityId::new();
    project.clip_pool.insert(
        c0,
        ClipPoolEntry {
            id: c0,
            name: "Seed".to_owned(),
            content: ClipContent::Midi {
                notes: BTreeMap::new(),
            },
        },
    );
    let mut tr = TrackV3 {
        id: t0,
        name: "Track 1".to_owned(),
        kind: TrackKind::Midi,
        ..TrackV3::default()
    };
    tr.clips.insert(
        p0,
        ClipPlacement {
            id: p0,
            clip_id: c0,
            start_tick: 0,
            duration_ticks: 3840,
            ..ClipPlacement::default()
        },
    );
    project.tracks.insert(t0, tr);

    let smf = build_two_track_smf(10_000);
    let parsed = parse_smf(&smf).expect("parse_smf");
    let plan = plan_midi_import(
        &project,
        &parsed,
        &MidiImportOptions {
            track_id: Some(t0),
            clip_id: Some(c0),
            split_tracks: true,
            adopt_track_name: false,
        },
    )
    .expect("plan_midi_import");

    let add_note_count = plan
        .ops
        .iter()
        .filter(|op| matches!(op, Op::AddNote { .. }))
        .count();
    let packed_notes: usize = plan
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::AddClip { clip } => match &clip.content {
                ClipContent::Midi { notes } => Some(notes.len()),
                ClipContent::Audio { .. } => None,
            },
            _ => None,
        })
        .sum();
    assert_eq!(
        add_note_count, 4,
        "only the 4 notes targeting the pre-existing seed clip should emit Op::AddNote"
    );
    assert_eq!(
        packed_notes, 10_000,
        "all 10,000 notes targeting the new split clip must be packed into Op::AddClip"
    );
}
