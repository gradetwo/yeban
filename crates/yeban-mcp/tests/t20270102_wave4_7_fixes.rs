//! Regression tests for Wave 4–7 fixes (2027-01-02).

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::export_musicxml::UNSUPPORTED_KEYS;
use yeban_mcp::domain::phase_align_auto::{
    MeasurementConfidence, PhaseAlignAutoProvider, PhaseDelayMeasurement, measure_phase_alignment,
};
use yeban_mcp::domain::stems::{STEM_FILE_NAME_MAX_BYTES, stem_file_name};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::recovery::is_placeholder;
use yeban_mcp::tools::{ErrorCode, ToolCall};
use yeban_model::ids::EntityId;
use yeban_model::preset::validate_preset_id;
use yeban_model::project::{ClipContent, ClipPoolEntry, YebanProjectV1};
use yeban_model::{CurveType, MidiNote, Op, SlideConfig};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_exec(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270102-wave4-7-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_seed_project(domain: &mut Domain, tag: &str) -> (PathBuf, Vec<EntityId>) {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let opened = run_exec(
        domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": {
                "trackCount": 2,
                "notes": [{ "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 }]
            }
        }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    let project = domain.active_project().expect("active project");
    let master = project.master_bus_track_id;
    let tracks: Vec<EntityId> = project
        .tracks
        .keys()
        .copied()
        .filter(|id| *id != master)
        .collect();
    assert!(tracks.len() >= 2, "expected at least 2 tracks");
    (dir, tracks)
}

#[derive(Debug)]
struct LowCorrNegProvider;

impl PhaseAlignAutoProvider for LowCorrNegProvider {
    fn name(&self) -> &'static str {
        "low-corr-neg"
    }

    fn measure(
        &self,
        _project: &YebanProjectV1,
        _reference: EntityId,
        _target: EntityId,
        _max_lag_samples: usize,
    ) -> Result<PhaseDelayMeasurement, Fault> {
        Ok(PhaseDelayMeasurement {
            lag_samples: 0.0,
            lag_samples_rounded: 0,
            correlation: -0.05,
            polarity_inverted: true,
            confidence: MeasurementConfidence::Low,
            window_start_frame: 0,
            window_frames: 1024,
            sample_rate_hz: 48_000,
        })
    }
}

#[test]
fn low_correlation_negative_noise_does_not_plan_or_apply_polarity_flip() {
    let mut domain = Domain::new();
    let (_dir, tracks) = open_seed_project(&mut domain, "low-corr");
    let project = domain.active_project().expect("active project");
    let (a, b) = (tracks[0], tracks[1]);

    let outcome = measure_phase_alignment(project, &LowCorrNegProvider, a, b, 20.0, false)
        .expect("apply=false should succeed");
    assert!(
        outcome.ops.is_empty(),
        "low-correlation noise must not plan polarity flip ops: {:?}",
        outcome.ops
    );
    let err = measure_phase_alignment(project, &LowCorrNegProvider, a, b, 20.0, true)
        .err()
        .expect("apply=true with low-correlation polarity flag must reject");
    match err {
        Fault::Domain { code, .. } => assert_eq!(code, ErrorCode::Conflict),
        other => panic!("expected Conflict domain fault, got {other:?}"),
    }
}

#[test]
fn musicxml_registry_includes_placement_cues_and_note_trim() {
    assert!(UNSUPPORTED_KEYS.contains(&"placement-cues-not-exported"));
    assert!(UNSUPPORTED_KEYS.contains(&"note-trimmed-to-placement"));
}

#[test]
fn stem_file_name_reserves_temp_suffix_headroom() {
    let long = "a".repeat(400);
    let name = stem_file_name(1, 10, &long);
    let temp_len = 1 + name.len() + yeban_model::container::TEMP_INFIX.len() + 26;
    assert!(
        temp_len <= STEM_FILE_NAME_MAX_BYTES,
        "temp filename {temp_len} exceeds {STEM_FILE_NAME_MAX_BYTES}: {name}"
    );
}

#[test]
fn preset_id_rejects_traversal_and_control_chars() {
    assert!(validate_preset_id("user:valid-id").is_ok());
    assert!(validate_preset_id("user:..\\evil").is_err());
    assert!(validate_preset_id("user:bad\\slash").is_err());
    assert!(validate_preset_id("sys:a:b\n").is_err());
}

#[test]
fn remove_routing_node_rejects_master_bus() {
    let mut domain = Domain::new();
    let (_dir, _tracks) = open_seed_project(&mut domain, "rm-master");
    let mut project = domain.active_project().expect("active project").clone();
    let master = project.master_bus_track_id;
    let op = Op::RemoveRoutingNode { node: master };
    assert!(op.apply(&mut project).is_err());
}

#[test]
fn move_note_transposes_slide_target_pitch() {
    let mut domain = Domain::new();
    let (_dir, tracks) = open_seed_project(&mut domain, "move-slide");
    let mut project = domain.active_project().expect("active project").clone();
    let track_id = tracks[0];
    let clip_id = EntityId::new();
    let note_id = EntityId::new();
    let mut notes = BTreeMap::new();
    notes.insert(
        note_id,
        MidiNote {
            slide: Some(SlideConfig {
                target_pitch: 67,
                duration_ticks: 240,
                curve: CurveType::Linear,
            }),
            ..MidiNote::new(note_id, 0, 60, 480)
        },
    );
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "C".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    let op = Op::MoveNote {
        track_id,
        clip_id,
        note_id,
        delta_tick: 0,
        delta_pitch: 5,
        from_start_tick: Some(0),
        from_pitch: Some(60),
    };
    op.apply(&mut project).expect("move note");
    let moved = project.note(&clip_id, &note_id).expect("moved note");
    assert_eq!(moved.pitch, 65);
    assert_eq!(moved.slide.expect("slide").target_pitch, 72);
}

#[test]
fn mcp_guards_render_range_conflict_and_placeholder() {
    let mut domain = Domain::new();
    let (_dir, _tracks) = open_seed_project(&mut domain, "render-conflict");

    let err = run_exec(
        &mut domain,
        "yeban_render_master",
        json!({"format": "wav", "startTick": 0, "endTick": 960, "durationSeconds": 1.0}),
    );
    assert_eq!(err["status"], "error", "{err}");
    assert_eq!(
        err["error"]["data"]["reason"], "conflictingRenderRange",
        "{err}"
    );

    assert!(is_placeholder("<replace>"));
}
