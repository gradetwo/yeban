//! Regression tests for Wave 2B MCP semantics & validation (P1-1, P1-2, P1-5, P1-6, P1-8).

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn plan_err(domain: &mut Domain, name: &str, args: Value) -> Value {
    let err = domain::plan(domain, &call(name, args)).expect_err("expected plan error");
    match err {
        Fault::Domain { data, .. } => json!({ "data": data.unwrap_or(Value::Null) }),
        Fault::Impl { error } => serde_json::to_value(error).unwrap_or(Value::Null),
    }
}

fn run_preview(domain: &Domain, name: &str, args: Value) -> Value {
    domain::preview(domain, &call(name, args)).expect("preview tool")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/wave2b-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_seeded(tag: &str) -> (Domain, PathBuf, String, String) {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = q["project"]["master_bus_track_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (track_id, track_val) = q["project"]["tracks"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(id, _)| id.as_str() != master)
        .unwrap();
    let track_id = track_id.clone();
    let clip_id = track_val["clips"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()["clip_id"]
        .as_str()
        .unwrap()
        .to_owned();
    (domain, dir, track_id, clip_id)
}

#[test]
fn instrument_accepts_fm_params_and_delay_sync_dotted_accepts_0_to_3() {
    let (mut domain, dir, track_id, _clip_id) = open_seeded("fm-and-delay");

    let fm_preview = run_preview(
        &domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": false,
            "trackId": track_id,
            "ops": [{
                "kind": "insertDevice",
                "device": {
                    "name": "FM Test Synth",
                    "kind": "InternalInstrument",
                    "params": [
                        { "name": "cutoff_hz", "value": 1800.0 },
                        { "name": "fm_amount", "value": 2.5 },
                        { "name": "fm_ratio", "value": 3.5 },
                        { "name": "vel_to_cutoff", "value": 1.2 },
                        { "name": "key_track", "value": 0.5 }
                    ]
                }
            }]
        }),
    );
    assert!(
        fm_preview["nextStep"].get("tool").is_none(),
        "dryRun preview with autoMerge:false must not tell caller to call yeban_merge_proposal directly: {}",
        fm_preview["nextStep"]
    );

    for mode in [0.0, 1.0, 2.0, 3.0] {
        let _ = run_preview(
            &domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "ops": [{
                    "kind": "insertDevice",
                    "device": {
                        "name": "Sync Delay",
                        "kind": "InternalEffect",
                        "params": [
                            { "name": "delay_sync_enabled", "value": 1.0 },
                            { "name": "delay_sync_dotted", "value": mode }
                        ]
                    }
                }]
            }),
        );
    }

    let bad_mode = plan_err(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "ops": [{
                "kind": "insertDevice",
                "device": {
                    "name": "Sync Delay",
                    "kind": "InternalEffect",
                    "params": [
                        { "name": "delay_sync_dotted", "value": 1.5 }
                    ]
                }
            }]
        }),
    );
    assert_eq!(bad_mode["data"]["reason"], "deviceParamOutOfRange");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn set_clip_audio_extras_rejects_out_of_range_pan_and_send() {
    let (mut domain, dir, track_id, clip_id) = open_seeded("clip-extras-range");

    let bad_pan = plan_err(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [{ "kind": "setClipAudioExtras", "pan": 2.5 }]
        }),
    );
    assert_eq!(bad_pan["data"]["reason"], "panOutOfRange");

    let bad_send = plan_err(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [{ "kind": "setClipAudioExtras", "sendDb": -90.0 }]
        }),
    );
    assert_eq!(bad_send["data"]["reason"], "sendDbOutOfRange");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn automation_batch_tick_fault_sanitizes_points_array() {
    let (mut domain, dir, track_id, _clip_id) = open_seeded("tick-fault-batch");

    let err = plan_err(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "lane": "TrackVolume",
            "trackId": track_id,
            "points": [
                { "tick": 0, "value": -6.0 },
                { "tick": -5, "value": -3.0 }
            ]
        }),
    );
    let points = err["data"]["nextStep"]["arguments"]["points"]
        .as_array()
        .expect("sanitized points array");
    assert_eq!(points[1]["tick"], json!(0));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hard_pan_in_stereo_balance_emits_warning_on_render() {
    let (mut domain, dir, track_id, _clip_id) = open_seeded("hard-pan-warn");
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "trackId": track_id,
            "ops": [{ "kind": "setParam", "trackId": track_id, "lane": "TrackPan", "value": -1.0 }]
        }),
    );
    let out_wav = dir.join("out.wav");
    let res = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": out_wav.to_string_lossy(),
            "format": "wav",
            "frames": 1024
        }),
    );
    let warnings = res["warnings"].as_array().expect("warnings array");
    assert!(
        warnings.iter().any(|w| w["code"] == "stereoBalanceHardPan"),
        "expected stereoBalanceHardPan warning, got {warnings:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
