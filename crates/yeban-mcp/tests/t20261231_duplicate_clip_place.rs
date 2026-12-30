//! T-FIX-2020697 (ISS-MYAC843C-16F6F3): `duplicateClip` copy-and-place
//! (`trackId` + `startTick` on the op) always failed `CLIP_NOT_FOUND` with
//! the all-zero id because the self-addressed envelope shortcut dropped the
//! top-level `clipId`/`clipName` source. Bare `duplicateClip` (pool copy)
//! worked. The placed form must resolve the same top-level source.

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

/// Demo project: returns (track_id, clip_id, clip_name) for a placed clip.
fn demo_source(dispatcher: &mut Dispatcher) -> (String, String, String) {
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "sample": "demo" }),
    );
    assert_eq!(opened["status"], "success", "open demo failed: {opened}");
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id", "clip_pool"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let tracks = q["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks object");
    for (id, track) in tracks {
        if id.as_str() == master_id {
            continue;
        }
        if let Some(clips) = track["clips"].as_object()
            && let Some((_, placement)) = clips.iter().next()
            && let Some(clip_id) = placement["clip_id"].as_str()
        {
            let name = q["data"]["project"]["clip_pool"][clip_id]["name"]
                .as_str()
                .expect("clip name")
                .to_owned();
            return (id.clone(), clip_id.to_owned(), name);
        }
    }
    panic!("no track with clip in demo");
}

fn placement_starts(dispatcher: &mut Dispatcher, track_id: &str) -> Vec<u64> {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let mut starts: Vec<u64> = q["data"]["project"]["tracks"][track_id]["clips"]
        .as_object()
        .expect("clips object")
        .values()
        .filter_map(|placement| placement["start_tick"].as_u64())
        .collect();
    starts.sort_unstable();
    starts
}

#[test]
fn duplicate_clip_copy_and_place_resolves_top_level_clip_id() {
    let mut d = new_dispatcher();
    let (track_id, clip_id, _name) = demo_source(&mut d);
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "clipId": clip_id,
            "trackId": track_id,
            "ops": [{ "kind": "duplicateClip", "trackId": track_id, "startTick": 7680 }]
        }),
    );
    assert_eq!(resp["status"], "success", "placed duplicate failed: {resp}");
    assert!(
        placement_starts(&mut d, &track_id).contains(&7680),
        "copy must be placed at 7680"
    );
}

#[test]
fn duplicate_clip_copy_and_place_resolves_top_level_clip_name() {
    let mut d = new_dispatcher();
    let (track_id, _clip_id, clip_name) = demo_source(&mut d);
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "clipName": clip_name,
            "trackId": track_id,
            "ops": [{
                "kind": "duplicateClip",
                "name": "placed-by-name",
                "trackId": track_id,
                "startTick": 15360
            }]
        }),
    );
    assert_eq!(
        resp["status"], "success",
        "placed duplicate by name failed: {resp}"
    );
    assert!(
        placement_starts(&mut d, &track_id).contains(&15360),
        "copy must be placed at 15360"
    );
}

#[test]
fn duplicate_clip_bare_pool_copy_still_works() {
    let mut d = new_dispatcher();
    let (track_id, clip_id, _name) = demo_source(&mut d);
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "clipId": clip_id,
            "trackId": track_id,
            "ops": [{ "kind": "duplicateClip", "name": "bare-copy" }]
        }),
    );
    assert_eq!(resp["status"], "success", "bare duplicate failed: {resp}");
}

#[test]
fn duplicate_clip_copy_and_place_without_source_is_loud() {
    let mut d = new_dispatcher();
    let (track_id, _clip_id, _name) = demo_source(&mut d);
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "duplicateClip", "trackId": track_id, "startTick": 7680 }]
        }),
    );
    assert_ne!(
        resp["status"], "success",
        "missing source must be rejected loudly: {resp}"
    );
    let text = resp.to_string();
    assert!(
        text.contains("clipIdRequired"),
        "rejection must name the missing top-level clipId/clipName: {resp}"
    );
    assert!(
        !text.contains("00000000000000000000000000"),
        "rejection must not blame the all-zero id: {resp}"
    );
}
