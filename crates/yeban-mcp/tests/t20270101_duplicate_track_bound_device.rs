//! T-FIX-2021093 (ISS-MYC12I0D-95FE2E): `duplicateTrack` must remap copied
//! DeviceParam automation lanes' `bound_device_id` to the copy's fresh
//! device ids. Before the fix the copy lane stayed bound to the source
//! track's device: deleting the source left a dangling binding that
//! reopened with `warnings=[]`, and `moveDevice` on the copy silently
//! applied the automation to the wrong slot's parameter.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const DEV_A: &str = "01J8ZQ000000000000000000DA";
const DEV_B: &str = "01J8ZQ000000000000000000DB";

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
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn scratch_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270101-duplicate-bound-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join(format!("{tag}.yeban"))
}

fn edit_notes(dispatcher: &mut Dispatcher, track_id: &str, ops: Value) -> Value {
    call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    )
}

fn query_track(dispatcher: &mut Dispatcher, track_id: &str) -> Value {
    let queried = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    assert_eq!(queried["status"], "success", "query failed: {queried}");
    queried["data"]["project"]["tracks"][track_id].clone()
}

fn device_param_lane(track: &Value) -> Value {
    track["automation_lanes"]
        .as_array()
        .expect("automation_lanes array")
        .iter()
        .find(|lane| lane["target"].get("DeviceParam").is_some())
        .cloned()
        .unwrap_or_else(|| panic!("DeviceParam lane missing: {track}"))
}

/// Brief repro setup: track with ReverbA (slot 0) + SatB (slot 1) and a
/// DeviceParam lane bound to ReverbA; returns (path, source track id).
fn setup(dispatcher: &mut Dispatcher, tag: &str) -> (PathBuf, String) {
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
    let master_id = project["master_bus_track_id"].as_str().unwrap_or("");
    let track_id = project["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track");
    for (device_id, name, param, value) in [
        (DEV_A, "ReverbA", "reverb_wet", 0.3),
        (DEV_B, "SatB", "saturation_drive", 0.4),
    ] {
        let inserted = edit_notes(
            dispatcher,
            &track_id,
            json!([{
                "kind": "insertDevice",
                "trackId": track_id,
                "device": {
                    "deviceId": device_id,
                    "name": name,
                    "kind": "InternalEffect",
                    "params": [{ "name": param, "value": value }]
                }
            }]),
        );
        assert_eq!(inserted["status"], "success", "insert {name}: {inserted}");
    }
    let wrote = call_tool(
        dispatcher,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "paramName": "reverb_wet",
            "point": { "tick": 0, "value": 0.25 }
        }),
    );
    assert_eq!(wrote["status"], "success", "write lane: {wrote}");
    let lane = device_param_lane(&query_track(dispatcher, &track_id));
    assert_eq!(
        lane["bound_device_id"],
        json!(DEV_A),
        "source lane bound to ReverbA: {lane}"
    );
    (path, track_id)
}

fn duplicate(dispatcher: &mut Dispatcher, track_id: &str) -> String {
    let resp = edit_notes(
        dispatcher,
        track_id,
        json!([{ "kind": "duplicateTrack", "trackId": track_id, "name": "Copy" }]),
    );
    assert_eq!(resp["status"], "success", "duplicateTrack: {resp}");
    resp["data"]["createdTrackIds"][0]
        .as_str()
        .expect("createdTrackIds names the copy")
        .to_owned()
}

#[test]
fn duplicate_track_remaps_bound_device_id_and_lane_follows_move() {
    let mut d = new_dispatcher();
    let (_path, track_id) = setup(&mut d, "remap-move");
    let copy_id = duplicate(&mut d, &track_id);

    let copy = query_track(&mut d, &copy_id);
    let copy_devices = copy["devices"].as_array().expect("copy devices");
    assert_eq!(copy_devices.len(), 2, "copy device chain: {copy}");
    let copy_dev_a = copy_devices[0]["id"].as_str().expect("copy slot0 id");
    assert_ne!(copy_dev_a, DEV_A, "copy devices get fresh ids");
    let lane = device_param_lane(&copy);
    assert_eq!(
        lane["bound_device_id"],
        json!(copy_dev_a),
        "copy lane must bind to the copy's own ReverbA, not the source device: {lane}"
    );

    // Deleting the source must not leave the copy lane dangling.
    let removed = edit_notes(
        &mut d,
        &track_id,
        json!([{ "kind": "removeTrack", "trackId": track_id }]),
    );
    assert_eq!(removed["status"], "success", "removeTrack: {removed}");
    let copy = query_track(&mut d, &copy_id);
    let lane = device_param_lane(&copy);
    let copy_device_ids: Vec<&str> = copy["devices"]
        .as_array()
        .expect("copy devices")
        .iter()
        .filter_map(|device| device["id"].as_str())
        .collect();
    assert!(
        copy_device_ids.contains(&lane["bound_device_id"].as_str().expect("bound id")),
        "bound id must exist on the copy after source deletion: {lane} vs {copy_device_ids:?}"
    );

    // moveDevice 0->1 on the copy: the lane must follow ReverbA to slot 1
    // instead of silently applying reverb_wet automation to SatB at slot 0.
    let moved = edit_notes(
        &mut d,
        &copy_id,
        json!([{ "kind": "moveDevice", "trackId": copy_id, "fromSlot": 0, "toSlot": 1 }]),
    );
    assert_eq!(moved["status"], "success", "moveDevice: {moved}");
    let read_slot1 = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": copy_id, "lane": "DeviceParam", "slotIndex": 1, "ticks": [0] }),
    );
    assert_eq!(read_slot1["status"], "success", "read slot1: {read_slot1}");
    assert_eq!(
        read_slot1["data"]["lane"]["exists"], true,
        "lane must follow ReverbA to slot 1: {read_slot1}"
    );
    assert_eq!(
        read_slot1["data"]["lane"]["points"][0]["value"].as_f64(),
        Some(0.25),
        "lane value follows ReverbA: {read_slot1}"
    );
    let read_slot0 = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": copy_id, "lane": "DeviceParam", "slotIndex": 0, "ticks": [0] }),
    );
    assert_eq!(read_slot0["status"], "success", "read slot0: {read_slot0}");
    assert_eq!(
        read_slot0["data"]["lane"]["exists"], false,
        "SatB at slot 0 must not inherit the lane: {read_slot0}"
    );
}

#[test]
fn duplicated_copy_reopens_without_dangling_bound_device_warning() {
    let mut d = new_dispatcher();
    let (path, track_id) = setup(&mut d, "remap-reopen");
    let copy_id = duplicate(&mut d, &track_id);
    let removed = edit_notes(
        &mut d,
        &track_id,
        json!([{ "kind": "removeTrack", "trackId": track_id }]),
    );
    assert_eq!(removed["status"], "success", "removeTrack: {removed}");
    let saved = call_tool(&mut d, "yeban_save_project", json!({ "force": true }));
    assert_eq!(saved["status"], "success", "save: {saved}");
    let closed = call_tool(&mut d, "yeban_close_project", json!({}));
    assert_eq!(closed["status"], "success", "close: {closed}");

    let mut d2 = new_dispatcher();
    let reopened = call_tool(
        &mut d2,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(reopened["status"], "success", "reopen: {reopened}");
    let warnings = reopened["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        warnings
            .iter()
            .all(|warning| warning["code"] != json!("danglingBoundDeviceId")),
        "remapped copy must not reopen with a dangling binding warning: {warnings:?}"
    );
    let copy = query_track(&mut d2, &copy_id);
    let lane = device_param_lane(&copy);
    assert_ne!(
        lane["bound_device_id"],
        json!(DEV_A),
        "persisted copy lane must not reference the deleted source device: {lane}"
    );
}
