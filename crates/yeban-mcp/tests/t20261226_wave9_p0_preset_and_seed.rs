//! Wave 9 P0 regression tests:
//! - Instrument-scope presets must NOT overwrite track pan/mute/solo/fader_db.
//! - Track-scope presets DO restore track pan/mute/solo/fader_db and report changes.
//! - `yeban_open_project` `seed.muted` and `seed.enabled` are documented in tool spec and schema.

use yeban_mcp::domain::preset::{PRESET_CATEGORIES, build_apply_ops};
use yeban_mcp::tools::TOOLS;
use yeban_model::preset::Preset;
use yeban_model::{EntityId, Op, TrackKind, TrackV3, YebanProjectV1};

fn make_project_with_mixed_track() -> (YebanProjectV1, EntityId) {
    let mut project = YebanProjectV1::default();
    let track_id = EntityId::new();
    let track = TrackV3 {
        id: track_id,
        name: "Lead".to_owned(),
        kind: TrackKind::Midi,
        volume_db: -8.5,
        pan: -0.45,
        mute: true,
        solo: true,
        ..TrackV3::default()
    };
    project.tracks.insert(track_id, track);
    (project, track_id)
}

#[test]
fn instrument_scope_preset_preserves_fader_pan_mute_solo() {
    let (project, track_id) = make_project_with_mixed_track();
    let preset = Preset::parse(
        br#"{
            "format": 1,
            "id": "user:test-inst",
            "name": "Test Inst",
            "instrument": "yeban-synth",
            "instrument_sfz": "",
            "scope": "instrument",
            "strip": {},
            "mix": {
                "fader_db": 0.0,
                "pan": 0.0,
                "mute": false,
                "solo": false
            }
        }"#,
    )
    .expect("instrument preset JSON must parse");

    let plan = build_apply_ops(&project, &track_id, &preset, &PRESET_CATEGORIES)
        .expect("apply instrument preset should succeed");

    assert_eq!(plan.fader_changed, None);
    assert_eq!(plan.pan_changed, None);
    assert!(
        !plan.ops.iter().any(|op| matches!(
            op,
            Op::SetParam { .. } | Op::SetTrackMute { .. } | Op::SetTrackSolo { .. }
        )),
        "instrument-scope preset must not emit mix ops, got: {:?}",
        plan.ops
    );
}

#[test]
fn track_scope_preset_restores_fader_pan_mute_solo() {
    let (project, track_id) = make_project_with_mixed_track();
    let preset = Preset::parse(
        br#"{
            "format": 1,
            "id": "user:test-track",
            "name": "Test Track",
            "instrument": "yeban-synth",
            "instrument_sfz": "",
            "scope": "track",
            "strip": {},
            "mix": {
                "fader_db": -3.0,
                "pan": 0.35,
                "mute": false,
                "solo": false
            }
        }"#,
    )
    .expect("track preset JSON must parse");

    let plan = build_apply_ops(&project, &track_id, &preset, &PRESET_CATEGORIES)
        .expect("apply track preset should succeed");

    assert_eq!(plan.fader_changed, Some((-8.5, -3.0)));
    assert_eq!(plan.pan_changed, Some((-0.45, 0.35)));
    assert!(plan.ops.iter().any(|op| matches!(
        op,
        Op::SetTrackMute {
            new_mute: false,
            ..
        }
    )));
    assert!(plan.ops.iter().any(|op| matches!(
        op,
        Op::SetTrackSolo {
            new_solo: false,
            ..
        }
    )));
}

#[test]
fn seed_muted_and_enabled_are_documented_in_tool_spec_and_schema() {
    let open_tool = TOOLS
        .iter()
        .find(|t| t.name == "yeban_open_project")
        .expect("yeban_open_project tool must exist");
    let seed_param = open_tool
        .params
        .iter()
        .find(|p| p.name == "seed")
        .expect("seed param must exist");
    assert!(seed_param.doc.contains("muted"));
    assert!(seed_param.doc.contains("enabled"));

    let schema = include_str!("../../../schemas/mcp-tools.schema.json");
    assert!(schema.contains("muted?: boolean, enabled?: boolean"));
}
