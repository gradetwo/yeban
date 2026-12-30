//! T-FIX-2020453: MCP insert stored only the written parameter subset, so a
//! later `setParam` by name (e.g. `gate_hold_s`) could not address the
//! unwritten parameters and the only way out was delete-and-recreate; and
//! headless `yeban_query_engine_state` readings were all null with no
//! reachable analytic surface, while the render receipt carried no mean
//! gain reduction. Insert now backfills the full parameter set, `setParam`
//! auto-instantiates known-but-unwritten parameters on stock subset
//! devices, the render receipt always carries per-insert max/mean GR, and
//! engine state without a mirror points at the offline render readings.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-param-backfill-gr-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_one_track(domain: &mut Domain, dir: &Path) -> String {
    let path = dir.join("proj.yeban");
    let _ = run_tool(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
    );
    let query = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("seed track")
        .clone()
}

fn insert_device(domain: &mut Domain, track: &str, name: &str, params: Value) -> String {
    let data = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "insertDevice",
                "trackId": track,
                "device": { "name": name, "kind": "InternalEffect", "params": params },
            }],
        }),
    );
    data["insertedDeviceIds"][0]
        .as_str()
        .unwrap_or_else(|| panic!("insertedDeviceIds missing: {data}"))
        .to_owned()
}

fn device_params(domain: &Domain, track: &str, device_id: &str) -> Vec<(String, f32)> {
    let project = domain.active_project().expect("active project");
    let track_id: yeban_model::EntityId = track.parse().expect("track id");
    let device = project.tracks[&track_id]
        .devices
        .iter()
        .find(|device| device.id.to_canonical_string() == device_id)
        .expect("device present");
    device
        .params
        .iter()
        .map(|param| (param.name.clone(), param.value))
        .collect()
}

fn set_param(domain: &mut Domain, track: &str, device_id: &str, name: &str, value: f64) -> Value {
    run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setParam",
                "trackId": track,
                "lane": "DeviceParam",
                "deviceId": device_id,
                "paramName": name,
                "value": value,
            }],
        }),
    )
}

#[test]
fn insert_backfills_full_param_set_and_set_param_reaches_unwritten() {
    let dir = scratch_dir("insert");
    let mut domain = Domain::new();
    let track = open_one_track(&mut domain, &dir);
    // Only one gate parameter written at insert time.
    let device_id = insert_device(
        &mut domain,
        &track,
        "Noise Gate",
        json!([{ "name": "gate_threshold_db", "value": -30.0 }]),
    );
    let params = device_params(&domain, &track, &device_id);
    let names: Vec<&str> = params.iter().map(|(name, _)| name.as_str()).collect();
    for expected in [
        "gate_threshold_db",
        "gate_range_db",
        "gate_ratio",
        "gate_attack_s",
        "gate_hold_s",
        "gate_release_s",
        "gate_mode",
    ] {
        assert!(names.contains(&expected), "missing {expected}: {names:?}");
    }
    // The unwritten parameter is now addressable by name.
    let _ = set_param(&mut domain, &track, &device_id, "gate_hold_s", 0.25);
    let params = device_params(&domain, &track, &device_id);
    let hold = params
        .iter()
        .find(|(name, _)| name == "gate_hold_s")
        .map(|(_, value)| *value)
        .expect("gate_hold_s present");
    assert!((hold - 0.25).abs() < 1e-6, "hold={hold}");

    // Unknown names still reject loudly and list the available names.
    let rejected = domain::execute(
        &mut domain,
        &call(
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{
                    "kind": "setParam",
                    "trackId": track,
                    "lane": "DeviceParam",
                    "deviceId": device_id,
                    "paramName": "gate_hold_seconds_xyz",
                    "value": 0.5,
                }],
            }),
        ),
    )
    .expect("execute tool");
    assert_ne!(rejected["status"], json!("success"), "{rejected}");
    let text = rejected.to_string();
    assert!(text.contains("availableParamNames"), "{rejected}");
    assert!(text.contains("gate_hold_s"), "{rejected}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stock_subset_device_backfills_on_set_param_and_undo_restores_subset() {
    let dir = scratch_dir("stock");
    let mut domain = Domain::new();
    let track = open_one_track(&mut domain, &dir);
    // A stock subset device with no gate parameter stored at all, as
    // projects saved before the insert backfill would hold (here only an
    // EQ parameter set is present).
    let device_id = insert_device(
        &mut domain,
        &track,
        "Legacy Gate",
        json!([{ "name": "eq_low_gain", "value": 1.0 }]),
    );
    let before = device_params(&domain, &track, &device_id);
    assert!(
        !before.iter().any(|(name, _)| name == "gate_hold_s"),
        "{before:?}"
    );

    let _ = set_param(&mut domain, &track, &device_id, "gate_hold_s", 0.4);
    let params = device_params(&domain, &track, &device_id);
    let names: Vec<&str> = params.iter().map(|(name, _)| name.as_str()).collect();
    assert!(names.contains(&"eq_low_gain"), "{names:?}");
    assert!(names.contains(&"gate_hold_s"), "{names:?}");
    assert!(names.contains(&"gate_threshold_db"), "{names:?}");
    let hold = params
        .iter()
        .find(|(name, _)| name == "gate_hold_s")
        .map(|(_, value)| *value)
        .expect("gate_hold_s present");
    assert!((hold - 0.4).abs() < 1e-6, "hold={hold}");

    // Undo restores the exact pre-backfill table.
    let _ = run_tool(&mut domain, "yeban_undo", json!({}));
    let params = device_params(&domain, &track, &device_id);
    assert_eq!(params, before, "{params:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_receipt_reports_max_and_mean_gr_and_engine_state_points_to_it() {
    let dir = scratch_dir("render");
    let mut domain = Domain::new();
    let track = open_one_track(&mut domain, &dir);
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "create": true,
            "clipName": "Loud",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 60, "startTick": 0,
                    "durationTicks": 1920, "velocity": 127 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    // Hard-driven compressor: threshold far below the note level.
    let _ = insert_device(
        &mut domain,
        &track,
        "Compressor",
        json!([
            { "name": "threshold_db", "value": -50.0 },
            { "name": "ratio", "value": 10.0 },
        ]),
    );

    // Headless engine state: readings null, but a reachable next step.
    let state = run_tool(&mut domain, "yeban_query_engine_state", json!({}));
    assert_eq!(state["engine"]["mirrorPresent"], json!(false), "{state}");
    assert_eq!(
        state["engine"]["nextStep"]["tool"],
        json!("yeban_render_master"),
        "{state}"
    );

    let out = dir.join("gr.wav");
    let rendered = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "path": out.to_string_lossy(), "format": "wav", "durationSeconds": 1.0 }),
    );
    let meters = rendered["dynamicsMeters"]
        .as_array()
        .unwrap_or_else(|| panic!("dynamicsMeters missing: {rendered}"));
    let entry = meters
        .iter()
        .find(|entry| entry["trackId"] == json!(track))
        .unwrap_or_else(|| panic!("no meter for track: {meters:?}"));
    let max_gr = entry["maxReductionDb"].as_f64().expect("maxReductionDb");
    let mean_gr = entry["meanReductionDb"]
        .as_f64()
        .unwrap_or_else(|| panic!("meanReductionDb null: {entry}"));
    // Known signal vs -50 dB threshold at 10:1 must reduce by many dB,
    // and the mean sits strictly between silence and the max.
    assert!(max_gr > 3.0, "max GR too small: {entry}");
    assert!(mean_gr > 0.1 && mean_gr <= max_gr, "mean GR: {entry}");
    let devices = entry["devices"].as_array().expect("devices");
    assert!(
        devices
            .iter()
            .any(|device| device["deviceName"] == json!("Compressor")),
        "{entry}"
    );
    assert_eq!(rendered["dynamicsMetersOmitted"], json!(0), "{rendered}");
    let _ = std::fs::remove_dir_all(&dir);
}
