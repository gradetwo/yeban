//! T-FIX-2021231 (ISS-MYCB2K7V-13AF1F): quantizeClip receipts must count
//! notes already on the grid as unchanged. Quantize expands to ops only
//! for notes that actually move (or are dropped as collisions), so the
//! receipt summary must be seeded with the whole scoped note set or
//! `changed + unchanged` never adds up to the scoped total.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_json(dispatcher: &mut Dispatcher, id: &str, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
    .to_string();
    dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response")
        .result
        .expect("result")
}

/// Fresh demo project plus a placed clip holding `notes` as
/// (startTick, pitch) pairs; returns (track_id, clip_id).
fn create_clip(dispatcher: &mut Dispatcher, notes: &[(u64, u8)]) -> (String, String) {
    let opened = call_json(
        dispatcher,
        "open",
        "yeban_open_project",
        json!({ "sample": "demo" }),
    );
    assert_eq!(opened["status"], "success", "open demo failed: {opened}");
    let queried = call_json(
        dispatcher,
        "q",
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = queried["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let track_id = queried["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master demo track");
    let ops: Vec<Value> = notes
        .iter()
        .map(|(start, pitch)| {
            json!({
                "kind": "add",
                "note": {
                    "pitch": pitch,
                    "startTick": start,
                    "durationTicks": 200,
                    "velocity": 100
                }
            })
        })
        .collect();
    let created = call_json(
        dispatcher,
        "create",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "QuantizeCounts",
            "autoMerge": true,
            "ops": ops,
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    assert_eq!(created["status"], "success", "create failed: {created}");
    let clip_id = created["data"]["clip"]["clipId"]
        .as_str()
        .expect("created clip id")
        .to_owned();
    (track_id, clip_id)
}

fn quantize(dispatcher: &mut Dispatcher, track_id: &str, clip_id: &str, op: Value) -> Value {
    call_json(
        dispatcher,
        "quantize",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [op]
        }),
    )
}

fn note_starts(dispatcher: &mut Dispatcher, clip_id: &str) -> Vec<(i64, i64)> {
    let readback = call_json(
        dispatcher,
        "readback",
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "clipId": clip_id }),
    );
    let notes = readback["data"]["project"]["clip_pool"][clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("midi notes");
    let mut starts: Vec<(i64, i64)> = notes
        .values()
        .map(|note| {
            (
                note["start_tick"].as_i64().expect("start_tick"),
                note["pitch"].as_i64().expect("pitch"),
            )
        })
        .collect();
    starts.sort_unstable();
    starts
}

#[test]
fn quantize_partial_move_counts_on_grid_notes_as_unchanged() {
    let mut dispatcher = new_dispatcher();
    let (track_id, clip_id) = create_clip(&mut dispatcher, &[(130, 60), (375, 62), (700, 64)]);
    let res = quantize(
        &mut dispatcher,
        &track_id,
        &clip_id,
        json!({ "kind": "quantizeClip", "gridTicks": 2 }),
    );
    assert_eq!(res["status"], "success", "quantize failed: {res}");
    assert_eq!(res["data"]["affectedNoteCount"], 1, "{res}");
    assert_eq!(res["data"]["changedNoteCount"], 1, "{res}");
    assert_eq!(
        res["data"]["unchangedNoteCount"], 2,
        "130/700 stayed on grid, only 375->376 moved: {res}"
    );
    assert_eq!(res["data"]["deletedNoteCount"], 0, "{res}");
    assert_eq!(res["data"]["clip"]["noteCount"], 3, "{res}");
    assert_eq!(
        note_starts(&mut dispatcher, &clip_id),
        vec![(130, 60), (376, 62), (700, 64)]
    );
}

#[test]
fn quantize_swing_partial_move_counts_on_grid_notes_as_unchanged() {
    let mut dispatcher = new_dispatcher();
    let (track_id, clip_id) = create_clip(&mut dispatcher, &[(130, 60), (375, 62), (700, 64)]);
    let res = quantize(
        &mut dispatcher,
        &track_id,
        &clip_id,
        json!({ "kind": "quantizeClip", "gridTicks": 120, "swingPermille": 250 }),
    );
    assert_eq!(res["status"], "success", "quantize failed: {res}");
    assert_eq!(res["data"]["changedNoteCount"], 2, "{res}");
    assert_eq!(
        res["data"]["unchangedNoteCount"], 1,
        "one note stayed put under swing: {res}"
    );
    assert_eq!(res["data"]["deletedNoteCount"], 0, "{res}");
}

#[test]
fn quantize_all_moved_reports_zero_unchanged() {
    let mut dispatcher = new_dispatcher();
    let (track_id, clip_id) = create_clip(&mut dispatcher, &[(131, 60), (375, 62), (701, 64)]);
    let res = quantize(
        &mut dispatcher,
        &track_id,
        &clip_id,
        json!({ "kind": "quantizeClip", "gridTicks": 2 }),
    );
    assert_eq!(res["status"], "success", "quantize failed: {res}");
    assert_eq!(res["data"]["affectedNoteCount"], 3, "{res}");
    assert_eq!(res["data"]["changedNoteCount"], 3, "{res}");
    assert_eq!(res["data"]["unchangedNoteCount"], 0, "{res}");
    assert_eq!(res["data"]["deletedNoteCount"], 0, "{res}");
}

#[test]
fn quantize_all_on_grid_noop_reports_every_note_unchanged() {
    let mut dispatcher = new_dispatcher();
    let (track_id, clip_id) = create_clip(&mut dispatcher, &[(120, 60), (360, 62), (720, 64)]);
    let res = quantize(
        &mut dispatcher,
        &track_id,
        &clip_id,
        json!({ "kind": "quantizeClip", "gridTicks": 120 }),
    );
    assert_eq!(res["status"], "success", "quantize failed: {res}");
    assert_eq!(res["data"]["affectedNoteCount"], 0, "{res}");
    assert_eq!(res["data"]["changedNoteCount"], 0, "{res}");
    assert_eq!(
        res["data"]["unchangedNoteCount"], 3,
        "all-on-grid no-op must still account for every scoped note: {res}"
    );
    assert_eq!(res["data"]["deletedNoteCount"], 0, "{res}");
    assert_eq!(
        note_starts(&mut dispatcher, &clip_id),
        vec![(120, 60), (360, 62), (720, 64)]
    );
}
