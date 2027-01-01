//! T-FIX-2020770: reading an automation lane that does not exist must be a
//! clean static read (lane.exists=false, effective=static, no
//! automationLanesNotApplied warning). The warning is only for an existing
//! lane that offline render cannot apply (readEnabled=false, bypassed, or an
//! inert target).

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let resp = serde_json::to_value(resp).expect("serialize response");
    resp["result"].clone()
}

fn scratch_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270101-automation-lane-warning-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join(format!("{tag}.yeban"))
}

fn open_created(dispatcher: &mut Dispatcher, tag: &str) -> (String, String) {
    let path = scratch_path(tag);
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": tag }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let queried = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let project = &queried["data"]["project"];
    let master_id = project["master_bus_track_id"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    let track_id = project["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track");
    (track_id, master_id)
}

fn warning_codes(data: &Value) -> Vec<String> {
    data["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter_map(|w| w["code"].as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn nonexistent_lane_reads_are_clean_and_existing_disabled_lane_still_warns() {
    let mut d = new_dispatcher();
    let (track_id, master_id) = open_created(&mut d, "lane-warning");

    let no_lane_cases = [
        (
            "TrackVolume",
            json!({ "lane": "TrackVolume", "ticks": [0] }),
        ),
        ("TrackPan", json!({ "lane": "TrackPan", "ticks": [0] })),
        (
            "Master/TrackVolume",
            json!({ "trackId": master_id, "lane": "TrackVolume", "ticks": [0] }),
        ),
        (
            "Master/TrackPan",
            json!({ "trackId": master_id, "lane": "TrackPan", "ticks": [0] }),
        ),
        (
            "MidiCc7",
            json!({
                "lane": "MidiCc",
                "controller": 7,
                "ticks": [0]
            }),
        ),
    ];
    for (name, extra) in no_lane_cases {
        let mut args = json!({ "trackId": track_id });
        if let Value::Object(map) = extra {
            for (key, value) in map {
                args[key] = value;
            }
        }
        let resp = call_tool(&mut d, "yeban_edit_automation", args);
        assert_eq!(resp["status"], "success", "{name} read failed: {resp}");
        let data = &resp["data"];
        assert_eq!(data["lane"]["exists"], false, "{name}: {data}");
        assert_eq!(
            data["appliedInOfflineRender"], false,
            "{name}: no lane is not applied: {data}"
        );
        let values = data["read"]["values"]
            .as_array()
            .expect("read.values array");
        assert_eq!(values.len(), 1, "{name}: {data}");
        assert_eq!(
            values[0]["effectiveValue"], values[0]["staticValue"],
            "{name}: {data}"
        );
        assert_eq!(values[0]["source"], "static", "{name}: {data}");
        let codes = warning_codes(data);
        assert!(
            codes.is_empty(),
            "{name}: nonexistent lane must not emit warnings, got {codes:?}: {data}"
        );
        assert_eq!(data["residualReason"], Value::Null, "{name}: {data}");
    }

    // Create an existing lane with a point, then switch readEnabled off.
    let created = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "point": { "tick": 0, "value": -6.0 }
        }),
    );
    assert_eq!(created["status"], "success", "write lane point: {created}");
    let disabled = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{
                "kind": "setAutomationLane",
                "lane": { "lane": "TrackVolume", "readEnabled": false }
            }]
        }),
    );
    assert_eq!(
        disabled["status"], "success",
        "disable lane read: {disabled}"
    );
    let read_off = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "ticks": [0] }),
    );
    assert_eq!(
        read_off["status"], "success",
        "read disabled lane: {read_off}"
    );
    let data_off = &read_off["data"];
    assert_eq!(data_off["lane"]["exists"], true, "{data_off}");
    assert_eq!(data_off["lane"]["readEnabled"], false, "{data_off}");
    assert_eq!(data_off["appliedInOfflineRender"], false, "{data_off}");
    assert_eq!(
        data_off["read"]["values"][0]["source"], "static",
        "{data_off}"
    );
    assert!(
        warning_codes(data_off)
            .iter()
            .any(|code| code == "automationLanesNotApplied"),
        "existing readEnabled=false lane must still warn: {data_off}"
    );

    // Remove the lane and read again: it must return to a clean static read.
    let removed = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{
                "kind": "setAutomationLane",
                "lane": { "lane": "TrackVolume", "remove": true }
            }]
        }),
    );
    assert_eq!(removed["status"], "success", "remove lane: {removed}");
    let read_removed = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "ticks": [0] }),
    );
    assert_eq!(
        read_removed["status"], "success",
        "read removed lane: {read_removed}"
    );
    let data_removed = &read_removed["data"];
    assert_eq!(data_removed["lane"]["exists"], false, "{data_removed}");
    assert_eq!(
        data_removed["read"]["values"][0]["source"], "static",
        "{data_removed}"
    );
    assert!(
        warning_codes(data_removed).is_empty(),
        "removed lane must not warn: {data_removed}"
    );

    let _ = call_tool(&mut d, "yeban_close_project", json!({}));
}
