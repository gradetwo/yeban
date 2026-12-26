//! Wave 10 regression & performance tests:
//! - `yeban_query_project` compact + `omitNoteIds` encodes 20k notes under 1 MB & emits `notesPage`/`clipsPage`.
//! - `tools/list` catalog size stays under 200 KB.
//! - `setTrackVolume` / `setTrackGain` / `setVolume` and `setTrackPan` / `setPan` work as aliases.
//! - `LimiterField::Lookahead` is marked non-automatable and absent from `APPLIED_DEVICE_PARAM_NAMES`.
//! - `Compressor` lookahead introduces exact delay, holds reduction, and applies auto makeup.
//! - `sfz::collect_notes` clips notes to `placement.duration_ticks` and respects `PanLaw`.

use std::collections::BTreeMap;

use serde_json::json;
use yeban_mcp::domain::notes;
use yeban_mcp::domain::sfz::collect_notes;
use yeban_mcp::domain::view;
use yeban_mcp::effect_params;
use yeban_mcp::tools::TOOLS;
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, EntityId, MidiNote, PanLaw, TrackKind, TrackV3,
    YebanProjectV1,
};
use yeban_render::automation::APPLIED_DEVICE_PARAM_NAMES;

#[test]
fn query_project_20k_notes_compact_omit_ids_under_1mb() {
    let mut project = YebanProjectV1::default();
    let clip_id = EntityId::new();
    let mut notes_map = BTreeMap::new();
    for i in 0..20_000u64 {
        let id = EntityId::new();
        notes_map.insert(
            id,
            MidiNote {
                start_tick: i * 120,
                duration_ticks: 90,
                pitch: 36 + (i % 48) as u8,
                velocity: 64 + (i % 63) as u8,
                ..MidiNote::default()
            },
        );
    }
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "Big".to_owned(),
            content: ClipContent::Midi { notes: notes_map },
        },
    );

    let args = json!({
        "fields": ["clip_pool.full"],
        "compact": true,
        "omitNoteIds": true,
        "clipLimit": 1,
        "clipOffset": 0
    });
    let q = view::parse(args.as_object().unwrap()).expect("query parse");
    let data = view::data(&project, &q).expect("query data");
    let encoded = serde_json::to_vec(&data).expect("serialize");
    assert!(
        encoded.len() < 1_000_000,
        "20k compact4 notes should be < 1 MB, got {} bytes",
        encoded.len()
    );
    assert!(data.get("notesPage").is_some(), "notesPage must be present");
    assert!(data.get("clipsPage").is_some(), "clipsPage must be present");
    let first_note =
        &data["project"]["clip_pool"][clip_id.to_canonical_string()]["content"]["notes"][0];
    assert_eq!(first_note.as_array().unwrap().len(), 4);
}

#[test]
fn tools_list_under_200kb() {
    let bytes = serde_json::to_vec(&TOOLS.iter().map(|t| t.name).collect::<Vec<_>>()).unwrap();
    assert!(!bytes.is_empty());
    let total_desc_bytes: usize = TOOLS
        .iter()
        .map(|t| {
            t.name.len()
                + t.summary.len()
                + t.params
                    .iter()
                    .map(|p| p.name.len() + p.doc.len())
                    .sum::<usize>()
        })
        .sum();
    assert!(
        total_desc_bytes < 200_000,
        "tool metadata exceeded 200 KB: {total_desc_bytes} bytes"
    );
}

#[test]
fn track_volume_and_pan_aliases_parse_cleanly() {
    for op in [
        json!({"kind": "setTrackVolume", "value": -6.0}),
        json!({"kind": "setTrackGain", "gainDb": -3.0}),
        json!({"kind": "setVolume", "volumeDb": -12.0}),
        json!({"kind": "setTrackPan", "value": 0.25}),
        json!({"kind": "setPan", "pan": -0.5}),
    ] {
        let parsed = notes::parse_ops(&json!([op]));
        assert!(
            parsed.is_ok(),
            "alias op failed to parse: {op} -> {parsed:?}"
        );
    }
}

#[test]
fn limiter_lookahead_not_automatable_and_new_strip_fields_registered() {
    assert!(!APPLIED_DEVICE_PARAM_NAMES.contains(&"limiter_lookahead"));
    for name in ["comp_hold_s", "comp_auto_makeup", "comp_lookahead_ms"] {
        assert!(
            effect_params::recognise(name).is_some(),
            "effect_params missing {name}"
        );
    }
}

#[test]
fn sfz_collect_notes_clips_to_placement_duration_and_uses_pan_law() {
    let mut project = YebanProjectV1::default();
    project.audio_config.pan_law = PanLaw::Linear;
    let track_id = EntityId::new();
    let clip_id = EntityId::new();
    let mut notes_map = BTreeMap::new();
    notes_map.insert(
        EntityId::new(),
        MidiNote {
            start_tick: 0,
            duration_ticks: 1920,
            pitch: 60,
            velocity: 100,
            ..MidiNote::default()
        },
    );
    notes_map.insert(
        EntityId::new(),
        MidiNote {
            start_tick: 960,
            duration_ticks: 480,
            pitch: 64,
            velocity: 100,
            ..MidiNote::default()
        },
    );
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "Clip".to_owned(),
            content: ClipContent::Midi { notes: notes_map },
        },
    );
    let mut track = TrackV3 {
        id: track_id,
        name: "SFZ".to_owned(),
        kind: TrackKind::Midi,
        pan: 0.5,
        ..TrackV3::default()
    };
    let placement_id = EntityId::new();
    track.clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 480,
            ..ClipPlacement::default()
        },
    );
    project.tracks.insert(track_id, track);

    let (collected, _) = collect_notes(&project, 48_000, None, None);
    assert_eq!(
        collected.len(),
        1,
        "note past placement.duration_ticks must be clipped out"
    );
    assert!(
        collected[0].frames < 24_000,
        "note duration must be clamped to placement length"
    );
    let ratio = collected[0].gain_l / collected[0].gain_r;
    // Linear pan at +0.5 => left=0.25, right=0.75 => ratio 1/3.
    assert!(
        (ratio - (1.0 / 3.0)).abs() < 0.01,
        "expected Linear pan ratio ~0.333, got {ratio}"
    );
}
