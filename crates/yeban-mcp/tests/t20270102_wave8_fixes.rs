//! Regression tests for Wave 8 high-leverage Tier-A fixes (2027-01-02).

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{
    AutomationLane, AutomationPoint, AutomationTarget, CurveType, DeviceDefinition, DeviceKind,
    EntityId, ParameterValue, SlideConfig,
};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_exec(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270102-wave8-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_seed_project(domain: &mut Domain, tag: &str) -> (PathBuf, PathBuf, String, String) {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let opened = run_exec(
        domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": {
                "trackCount": 1,
                "notes": [{ "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 }]
            }
        }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    let project = domain.active_project().expect("active project");
    let master = project.master_bus_track_id;
    let track_id = project
        .tracks
        .keys()
        .copied()
        .find(|id| *id != master)
        .expect("track id")
        .to_canonical_string();
    let clip_id = project
        .clip_pool
        .keys()
        .next()
        .expect("clip id")
        .to_canonical_string();
    (dir, path, track_id, clip_id)
}

#[test]
fn dangling_device_param_lane_does_not_attach_to_replacement_device() {
    let mut domain = Domain::new();
    let (_dir, _path, track_str, _clip) = open_seed_project(&mut domain, "dangling-lane");
    let mut project = domain.active_project().expect("active project").clone();
    let track_id: EntityId = track_str.parse().expect("track id");
    let removed_dev_id = EntityId::new();
    let replacement_dev_id = EntityId::new();

    let track = project.tracks.get_mut(&track_id).expect("track");
    track.devices.push(DeviceDefinition {
        id: replacement_dev_id,
        name: "Gain".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![ParameterValue {
            name: "input_gain_db".to_owned(),
            value: 0.0,
            unit: None,
            param_id: None,
        }],
        latency_samples: 0,
        ..DeviceDefinition::default()
    });
    let target = AutomationTarget::DeviceParam {
        track_id,
        slot_index: 0,
        param_index: 0,
    };
    let mut points = BTreeMap::new();
    let pt_id = EntityId::new();
    points.insert(
        pt_id,
        AutomationPoint {
            id: pt_id,
            tick: 0,
            value: -20.0,
            curve: CurveType::Linear,
        },
    );
    track.automation_lanes.insert(
        target,
        AutomationLane {
            target,
            points,
            write_mode: yeban_model::AutomationWriteMode::Off,
            read_enabled: true,
            domain: None,
            bound_device_id: Some(removed_dev_id),
        },
    );

    let compiled_mismatch =
        yeban_model::automation::CompiledAutomationLane::from_project(&project, &target);
    assert!(
        compiled_mismatch.is_empty(),
        "lane bound to removed device must not compile for replacement device"
    );

    // Matching bound_device_id still compiles normally.
    project
        .tracks
        .get_mut(&track_id)
        .unwrap()
        .automation_lanes
        .get_mut(&target)
        .unwrap()
        .bound_device_id = Some(replacement_dev_id);
    let compiled_match =
        yeban_model::automation::CompiledAutomationLane::from_project(&project, &target);
    assert!(
        !compiled_match.is_empty(),
        "lane bound to current device must still compile"
    );
}

#[test]
fn time_signature_rejects_plus_prefix() {
    let mut domain = Domain::new();
    let dir = scratch_dir("ts-plus");
    let path = dir.join("proj.yeban");
    let err = run_exec(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "timeSignature": "+3/4"
        }),
    );
    assert_eq!(err["status"], "error", "{err}");
}

#[test]
fn invert_clip_rejects_out_of_range_slide_target_and_retrograde_mirrors_slide() {
    let mut domain = Domain::new();
    let (_dir, _path, track_id, clip_id) = open_seed_project(&mut domain, "slide-ops");
    let note_id = EntityId::new().to_canonical_string();
    let added = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [{
                "kind": "add",
                "note": {
                    "id": note_id,
                    "pitch": 60,
                    "startTick": 480,
                    "durationTicks": 480,
                    "velocity": 100,
                    "slide": { "targetPitch": 120, "durationTicks": 240, "curve": "Linear" }
                }
            }]
        }),
    );
    assert_eq!(added["status"], "success", "{added}");

    // Axis 40 mirrors pitch 60 -> 20 (valid) but slide target 120 -> -40 (invalid, must reject).
    let inv_err = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [{ "kind": "invertClip", "axisPitch": 40 }]
        }),
    );
    assert_eq!(inv_err["status"], "error", "{inv_err}");
    assert_eq!(
        inv_err["error"]["data"]["reason"], "invertSlideTargetOutOfRange",
        "{inv_err}"
    );

    // Retrograde mirrors slide: pitch 60 <-> target_pitch 120.
    let retro = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [{ "kind": "retrogradeClip" }]
        }),
    );
    assert_eq!(retro["status"], "success", "{retro}");
    let proj = domain.active_project().expect("active project");
    let cid: EntityId = clip_id.parse().unwrap();
    let nid: EntityId = note_id.parse().unwrap();
    let note = proj.note(&cid, &nid).expect("retrograded note");
    assert_eq!(note.pitch, 120);
    assert_eq!(
        note.slide,
        Some(SlideConfig {
            duration_ticks: 240,
            target_pitch: 60,
            curve: CurveType::Linear,
        })
    );
}
