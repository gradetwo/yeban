//! T-FIX-2020736 (ISS-MYAD496K-C42B9A): re-enabling an automation lane
//! silently re-shadowed the static value written while the lane was
//! read-disabled (lane point -20, static -3, warnings=[] on both the
//! shadowed write and the re-enable). Both moments must disclose the
//! lane and both values instead of staying silent.

use std::path::PathBuf;

use serde_json::{Value, json};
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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-lane-reenable-{tag}-{}-{}",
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

fn open_seeded(tag: &str) -> (Domain, PathBuf, String) {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let track_id = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .cloned()
        .expect("non-master track");
    (domain, dir, track_id)
}

fn edit_notes(domain: &mut Domain, track_id: &str, ops: Value) -> Value {
    run_tool(
        domain,
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    )
}

fn set_lane_read_enabled(domain: &mut Domain, track_id: &str, enabled: bool) -> Value {
    edit_notes(
        domain,
        track_id,
        json!([{
            "kind": "setAutomationLane",
            "lane": { "lane": "TrackVolume", "readEnabled": enabled }
        }]),
    )
}

fn shadow_warning<'a>(data: &'a Value, reason: &str) -> Option<&'a Value> {
    data["warnings"].as_array().and_then(|warnings| {
        warnings.iter().find(|warning| {
            warning["code"] == json!("parameterShadowedByAutomation")
                && warning["reason"] == json!(reason)
        })
    })
}

#[test]
fn reenable_and_disabled_write_disclose_reshadowed_static_value() {
    let (mut domain, dir, track_id) = open_seeded("reshadow");
    // Lane point -20 at tick 0 (read enabled by default).
    let written = run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "ticks": [0],
            "point": { "tick": 0, "value": -20.0 }
        }),
    );
    assert_eq!(written["lane"]["readEnabled"], json!(true), "{written}");

    // Disabling read is not itself a shadow event: no shadow warning.
    let disabled = set_lane_read_enabled(&mut domain, &track_id, false);
    assert!(
        shadow_warning(&disabled, "laneReenabled").is_none(),
        "disable must not claim re-enable shadow: {disabled}"
    );

    // Writing the static value while the lane is read-disabled must warn
    // that re-enabling will shadow it, naming both values.
    let static_write = edit_notes(
        &mut domain,
        &track_id,
        json!([{ "kind": "setParam", "lane": "TrackVolume", "value": -3.0 }]),
    );
    let warning = shadow_warning(&static_write, "laneReadDisabled")
        .unwrap_or_else(|| panic!("disabled-lane static write must disclose: {static_write}"));
    assert_eq!(warning["staticValue"], json!(-3.0), "{warning}");
    assert_eq!(warning["automationValue"], json!(-20.0), "{warning}");
    assert!(
        warning["laneTarget"]
            .as_str()
            .is_some_and(|target| target.contains("TrackVolume")),
        "warning must name the lane: {warning}"
    );

    // Re-enabling must warn that the lane value shadows the static -3.
    let reenabled = set_lane_read_enabled(&mut domain, &track_id, true);
    let warning = shadow_warning(&reenabled, "laneReenabled")
        .unwrap_or_else(|| panic!("re-enable must disclose re-shadow: {reenabled}"));
    assert_eq!(warning["staticValue"], json!(-3.0), "{warning}");
    assert_eq!(warning["automationValue"], json!(-20.0), "{warning}");
    assert!(
        warning["laneTarget"]
            .as_str()
            .is_some_and(|target| target.contains("TrackVolume")),
        "warning must name the lane: {warning}"
    );

    // Effective value really is the lane's, static really is -3.
    let read = run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "ticks": [0] }),
    );
    let value = &read["read"]["values"][0];
    assert_eq!(value["effectiveValue"], json!(-20.0), "{read}");
    assert_eq!(value["staticValue"], json!(-3.0), "{read}");
    assert_eq!(value["source"], json!("automation"), "{read}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_reshadow_warning_without_transition_or_points() {
    let (mut domain, dir, track_id) = open_seeded("controls");
    // No lane at all: static write stays quiet.
    let plain = edit_notes(
        &mut domain,
        &track_id,
        json!([{ "kind": "setParam", "lane": "TrackVolume", "value": -3.0 }]),
    );
    assert!(
        plain["warnings"].as_array().is_none_or(|warnings| warnings
            .iter()
            .all(|w| w["code"] != json!("parameterShadowedByAutomation"))),
        "no lane, no shadow warning: {plain}"
    );

    // Lane with a point, already enabled: setting readEnabled=true again
    // is not a transition and must not claim a re-enable.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "ticks": [0],
            "point": { "tick": 0, "value": -20.0 }
        }),
    );
    let again = set_lane_read_enabled(&mut domain, &track_id, true);
    assert!(
        shadow_warning(&again, "laneReenabled").is_none(),
        "already-enabled lane is not a re-enable: {again}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
