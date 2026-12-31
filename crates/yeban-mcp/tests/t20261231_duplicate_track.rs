//! T-FIX-2020568 (ISS-MYA0PDGK-2EACD9 / ISS-MYA0PEK2-F29E41):
//! `duplicateClip` must accept a per-op source `clipId` (batch copies of
//! different clips in one call, no envelope needed), and MCP must offer a
//! `duplicateTrack` op mirroring the GUI track-duplicate semantics (deep
//! copy of pool entries/placements/devices/automation/out-edges, all ids
//! remapped, loud rejections).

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
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn query_project(dispatcher: &mut Dispatcher) -> Value {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({
            "fields": ["tracks", "master_bus_track_id", "clip_pool", "routing_graph"],
            "limit": 100
        }),
    );
    assert_eq!(q["status"], "success", "query failed: {q}");
    q["data"]["project"].clone()
}

/// (master_id, [(track_id, clip_id), ...]) for non-master tracks with clips.
fn demo_clips(dispatcher: &mut Dispatcher) -> (String, Vec<(String, String)>, Value) {
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "sample": "demo" }),
    );
    assert_eq!(opened["status"], "success", "open demo failed: {opened}");
    let project = query_project(dispatcher);
    let master_id = project["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let mut found = Vec::new();
    for (id, track) in project["tracks"].as_object().expect("tracks") {
        if id.as_str() == master_id {
            continue;
        }
        if let Some(clips) = track["clips"].as_object()
            && let Some((_, placement)) = clips.iter().next()
            && let Some(clip_id) = placement["clip_id"].as_str()
        {
            found.push((id.clone(), clip_id.to_owned()));
        }
    }
    assert!(!found.is_empty(), "demo must have a track with a clip");
    (master_id, found, project)
}

#[test]
fn duplicate_clip_op_level_clip_id_places_without_envelope() {
    let mut d = new_dispatcher();
    let (_master, clips, _project) = demo_clips(&mut d);
    let (track_id, clip_id) = &clips[0];
    // No top-level clipId/trackId at all: the op names its source and target.
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "duplicateClip",
                "clipId": clip_id,
                "name": "op-source-copy",
                "trackId": track_id,
                "startTick": 30720
            }]
        }),
    );
    assert_eq!(
        resp["status"], "success",
        "op-source duplicate failed: {resp}"
    );
    let project = query_project(&mut d);
    let starts: Vec<u64> = project["tracks"][track_id]["clips"]
        .as_object()
        .expect("clips")
        .values()
        .filter_map(|placement| placement["start_tick"].as_u64())
        .collect();
    assert!(starts.contains(&30720), "copy placed at 30720: {starts:?}");
}

#[test]
fn duplicate_clip_batch_copies_different_sources() {
    let mut d = new_dispatcher();
    let (_master, clips, _project) = demo_clips(&mut d);
    let (track_a, clip_a) = &clips[0];
    // Second source: another track's clip if present, else the same clip
    // under a different new name (still proves per-op source addressing).
    let (track_b, clip_b) = clips.get(1).unwrap_or(&clips[0]);
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "duplicateClip", "clipId": clip_a, "name": "batch-copy-a",
                  "trackId": track_a, "startTick": 61440 },
                { "kind": "duplicateClip", "clipId": clip_b, "name": "batch-copy-b",
                  "trackId": track_b, "startTick": 61440 }
            ]
        }),
    );
    assert_eq!(resp["status"], "success", "batch duplicate failed: {resp}");
    let project = query_project(&mut d);
    let names: Vec<&str> = project["clip_pool"]
        .as_object()
        .expect("clip pool")
        .values()
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    assert!(names.contains(&"batch-copy-a"), "pool names: {names:?}");
    assert!(names.contains(&"batch-copy-b"), "pool names: {names:?}");
}

#[test]
fn duplicate_track_deep_copies_with_remapped_ids() {
    let mut d = new_dispatcher();
    let (master_id, clips, project) = demo_clips(&mut d);
    let (track_id, _clip_id) = &clips[0];
    let source_name = project["tracks"][track_id]["name"]
        .as_str()
        .expect("source name")
        .to_owned();
    let source_placements = project["tracks"][track_id]["clips"]
        .as_object()
        .expect("source clips")
        .len();
    // Give the source a device so the copy must remap device ids too.
    let inserted = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "insertDevice",
                "trackId": track_id,
                "device": {
                    "deviceId": "01J8ZQ000000000000000000DV",
                    "name": "Probe",
                    "kind": "InternalEffect",
                    "bypassed": false,
                    "latencySamples": 8,
                    "params": []
                }
            }]
        }),
    );
    assert_eq!(
        inserted["status"], "success",
        "insertDevice failed: {inserted}"
    );
    let project = query_project(&mut d);
    let source_device_count = project["tracks"][track_id]["devices"]
        .as_array()
        .expect("source devices")
        .len();

    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "duplicateTrack", "trackId": track_id }]
        }),
    );
    assert_eq!(resp["status"], "success", "duplicateTrack failed: {resp}");
    let new_track_id = resp["data"]["createdTrackIds"][0]
        .as_str()
        .expect("createdTrackIds must name the new track")
        .to_owned();
    assert_ne!(&new_track_id, track_id);

    let project = query_project(&mut d);
    let copy = &project["tracks"][&new_track_id];
    assert_eq!(
        copy["name"],
        json!(format!("{source_name} copy")),
        "default name is \"{{src}} copy\""
    );
    let copy_clips = copy["clips"].as_object().expect("copy clips");
    assert_eq!(copy_clips.len(), source_placements, "placements copied");
    let source_clip_ids: Vec<&str> = project["tracks"][track_id]["clips"]
        .as_object()
        .expect("source clips")
        .values()
        .filter_map(|placement| placement["clip_id"].as_str())
        .collect();
    for placement in copy_clips.values() {
        let copied_clip = placement["clip_id"].as_str().expect("copied clip id");
        assert!(
            !source_clip_ids.contains(&copied_clip),
            "copied clip must be a fresh pool entry, not shared with source"
        );
        assert!(
            project["clip_pool"].get(copied_clip).is_some(),
            "copied clip entry must exist in pool"
        );
    }
    let copy_devices = copy["devices"].as_array().expect("copy devices");
    assert_eq!(
        copy_devices.len(),
        source_device_count,
        "device chain copied"
    );
    assert!(
        copy_devices
            .iter()
            .all(|device| device["id"] != json!("01J8ZQ000000000000000000DV")),
        "device ids remapped"
    );
    // Out-edge to master copied for the new track.
    let edges = project["routing_graph"]["edges"]
        .as_array()
        .expect("routing edges");
    assert!(
        edges.iter().any(|edge| {
            edge["source_node"] == json!(new_track_id)
                && edge["destination_node"] == json!(master_id)
        }),
        "new track must have its own out-edge to master: {edges:?}"
    );

    // Second duplicate of the same source dedupes the default name.
    let again = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "duplicateTrack", "trackId": track_id }]
        }),
    );
    assert_eq!(
        again["status"], "success",
        "second duplicate failed: {again}"
    );
    let second_id = again["data"]["createdTrackIds"][0]
        .as_str()
        .expect("second createdTrackIds")
        .to_owned();
    assert_ne!(second_id, new_track_id);
    let project = query_project(&mut d);
    assert_eq!(
        project["tracks"][&second_id]["name"],
        json!(format!("{source_name} copy 2")),
        "default name dedupes with suffix"
    );
}

#[test]
fn duplicate_track_rejections_are_loud() {
    let mut d = new_dispatcher();
    let (master_id, clips, project) = demo_clips(&mut d);
    let (track_id, _clip_id) = &clips[0];
    let source_name = project["tracks"][track_id]["name"]
        .as_str()
        .expect("source name")
        .to_owned();

    let master = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "duplicateTrack", "trackId": master_id }]
        }),
    );
    assert_ne!(
        master["status"], "success",
        "master duplicate must fail: {master}"
    );
    assert!(
        master
            .to_string()
            .contains("masterBusTrackCannotBeDuplicated"),
        "master rejection reason: {master}"
    );

    let unknown = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "duplicateTrack", "trackId": "01J8ZQ000000000000000000ZZ" }]
        }),
    );
    assert_ne!(
        unknown["status"], "success",
        "unknown source must fail: {unknown}"
    );
    assert!(
        unknown.to_string().contains("trackNotFound"),
        "unknown rejection reason: {unknown}"
    );

    let name_clash = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "duplicateTrack",
                "trackId": track_id,
                "name": source_name
            }]
        }),
    );
    assert_ne!(
        name_clash["status"], "success",
        "name clash must fail: {name_clash}"
    );
    assert!(
        name_clash.to_string().contains("duplicateTrackName"),
        "name clash reason: {name_clash}"
    );

    let id_clash = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "duplicateTrack",
                "trackId": track_id,
                "newTrackId": track_id
            }]
        }),
    );
    assert_ne!(
        id_clash["status"], "success",
        "id clash must fail: {id_clash}"
    );
    assert!(
        id_clash.to_string().contains("entityIdCollision")
            || id_clash.to_string().contains("trackAlreadyExists"),
        "id clash reason: {id_clash}"
    );

    let unknown_field = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "duplicateTrack",
                "trackId": track_id,
                "placementId": "01J8ZQ000000000000000000ZZ"
            }]
        }),
    );
    assert_ne!(
        unknown_field["status"], "success",
        "unknown field must fail: {unknown_field}"
    );
    assert!(
        unknown_field
            .to_string()
            .contains("unknownDuplicateTrackField"),
        "unknown field reason: {unknown_field}"
    );
}
