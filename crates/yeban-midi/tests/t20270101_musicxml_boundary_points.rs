//! T-FIX-2020839: tempo/time-signature points on a barline boundary must
//! survive a MusicXML export -> import round trip at their own tick.
//!
//! Regression: when the writer cursor reached the boundary via rests
//! (a gap in the part, or a short first part), `rest_to` closed the
//! measure and rested past the pending events, emitting them late so
//! they collapsed onto a later tick. A long chord tone likewise jumped
//! the cursor over points inside its span. Both were silent
//! (`unsupported` empty).

use std::collections::BTreeMap;

use yeban_midi::musicxml::parse_musicxml;
use yeban_midi::musicxml_export::{export_musicxml, project_to_export_score};
use yeban_model::music::MidiNote;
use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, TimeSignature};
use yeban_model::{EntityId, LoopConfig, TrackKind, TrackV3, YebanProjectV1};

fn project(
    tempos: &[(u64, f64)],
    sigs: &[(u64, u8, u8)],
    tracks_notes: &[&[(u64, u8, u64)]],
) -> YebanProjectV1 {
    let mut project = YebanProjectV1 {
        bpm: 120.0,
        time_signature: TimeSignature {
            numerator: 4,
            denominator: 4,
        },
        ..YebanProjectV1::default()
    };
    for (tick, bpm) in tempos {
        project.tempo_map.insert(*tick, *bpm);
    }
    for (tick, numerator, denominator) in sigs {
        project.time_signature_map.insert(
            *tick,
            TimeSignature {
                numerator: *numerator,
                denominator: *denominator,
            },
        );
    }
    for (index, track_notes) in tracks_notes.iter().enumerate() {
        let (track_id, clip_id) = (EntityId::new(), EntityId::new());
        let mut notes = BTreeMap::new();
        let mut end = 0u64;
        for (start, key, duration) in *track_notes {
            let id = EntityId::new();
            notes.insert(id, MidiNote::new(id, *start, *key, *duration));
            end = end.max(start + duration);
        }
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: format!("P{index}"),
                content: ClipContent::Midi { notes },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: format!("Part {index}"),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        track.clips.insert(
            EntityId::new(),
            ClipPlacement {
                id: EntityId::new(),
                clip_id,
                start_tick: 0,
                duration_ticks: end,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        project.tracks.insert(track_id, track);
    }
    project
}

/// (tick, mpqn) tempo points and (tick, numerator) meter points after
/// export -> parse, excluding the tick-0 baseline records.
type Points = (Vec<(u64, u32)>, Vec<(u64, u8)>);

fn roundtrip_points(project: &YebanProjectV1) -> Points {
    let (score, counts) = project_to_export_score(project);
    assert!(counts.is_empty(), "mapping skips: {counts:?}");
    let export = export_musicxml(&score).expect("export");
    assert!(
        export.report.unsupported.is_empty(),
        "writer degradations: {:?}",
        export.report.unsupported
    );
    let parsed = parse_musicxml(export.xml.as_bytes()).expect("parse");
    let tempos = parsed
        .tempos
        .iter()
        .filter(|record| record.tick > 0)
        .filter_map(|record| {
            record
                .microseconds_per_quarter
                .map(|mpqn| (record.tick, mpqn))
        })
        .collect();
    let meters = parsed
        .tempos
        .iter()
        .filter(|record| record.tick > 0)
        .filter_map(|record| record.numerator.map(|numerator| (record.tick, numerator)))
        .collect();
    (tempos, meters)
}

#[test]
fn boundary_points_after_gap_keep_their_ticks() {
    // Gap across the barline at 3840: tempo + meter points sit exactly
    // on the boundary, a second tempo point follows at 5760.
    let project = project(
        &[(3840, 90.0), (5760, 80.0)],
        &[(3840, 3, 4)],
        &[&[(0, 60, 1920), (5760, 62, 1920)]],
    );
    let (tempos, meters) = roundtrip_points(&project);
    assert_eq!(tempos, vec![(3840, 666_667), (5760, 750_000)]);
    assert_eq!(meters, vec![(3840, 3)]);
}

#[test]
fn boundary_points_with_short_first_part_keep_their_ticks() {
    // Tempo is emitted in the first part only; that part ends at 1920
    // while the second part runs to 7680.
    let project = project(
        &[(3840, 90.0)],
        &[(3840, 3, 4)],
        &[&[(0, 60, 1920)], &[(0, 64, 7680)]],
    );
    let (tempos, meters) = roundtrip_points(&project);
    assert_eq!(tempos, vec![(3840, 666_667)]);
    assert_eq!(meters, vec![(3840, 3)]);
}

#[test]
fn boundary_points_inside_long_chord_tone_keep_their_ticks() {
    // Chord tones at tick 0: short (1920) + long (7680). Points at
    // 3840 (tempo + meter) and 5760 (tempo) lie inside the long tone.
    let project = project(
        &[(3840, 90.0), (5760, 80.0)],
        &[(3840, 3, 4)],
        &[&[(0, 60, 1920), (0, 64, 7680)]],
    );
    let (score, _) = project_to_export_score(&project);
    let export = export_musicxml(&score).expect("export");
    let parsed = parse_musicxml(export.xml.as_bytes()).expect("parse");
    let (tempos, meters) = roundtrip_points(&project);
    assert_eq!(tempos, vec![(3840, 666_667), (5760, 750_000)]);
    assert_eq!(meters, vec![(3840, 3)]);
    // The segmented chord tone still imports as one note 0..7680.
    let notes: Vec<(u64, u8, u64)> = parsed.parts[0]
        .notes
        .iter()
        .map(|note| (note.start_tick, note.key, note.duration_ticks))
        .collect();
    assert_eq!(notes, vec![(0, 60, 1920), (0, 64, 7680)]);
}
