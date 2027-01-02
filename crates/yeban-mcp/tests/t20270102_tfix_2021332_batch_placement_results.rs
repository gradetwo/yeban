//! T-FIX-2021332 / ISS-MYCE78EL-E212C0: batch `placementIds` move/remove
//! success receipts must disclose per-item results (placementId, success,
//! affected cue / overlap-conflict identity) as structured data, in both
//! `data` and `structuredContent` — not only aggregate counts plus a
//! comma-joined `warningCodes` string.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_raw(dispatcher: &mut Dispatcher, id: &str, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
    .to_string();
    let response = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(&response).expect("serialize response")
}

fn assert_success(response: &Value) -> Value {
    assert_eq!(
        response["result"]["status"],
        "success",
        "call failed: {}",
        &response.to_string()[..3000.min(response.to_string().len())]
    );
    response["result"].clone()
}

fn scratch_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-batch-placement-results-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join("batch-results.yeban")
}

fn content_tracks(dispatcher: &mut Dispatcher) -> Vec<String> {
    let result = assert_success(&call_raw(
        dispatcher,
        "q-tracks",
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    ));
    let project = result["data"]["project"].clone();
    let master = project["master_bus_track_id"]
        .as_str()
        .expect("master_bus_track_id")
        .to_owned();
    let mut tracks: Vec<String> = project["tracks"]
        .as_object()
        .expect("tracks object")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    tracks
}

fn create_placed_clip(
    dispatcher: &mut Dispatcher,
    id: &str,
    track: &str,
    name: &str,
    pitch: u64,
    start_tick: u64,
) -> String {
    let result = assert_success(&call_raw(
        dispatcher,
        id,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "create": true,
            "clipName": name,
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": pitch, "startTick": 0, "durationTicks": 120, "velocity": 96 } }
            ],
            "placement": { "kind": "add", "startTick": start_tick, "durationTicks": 480 }
        }),
    ));
    result["data"]["placement"]["placementId"]
        .as_str()
        .expect("placementId")
        .to_owned()
}

/// Two tracks; track A holds cued p1 at 0 and p2 at 960 (both 480 long),
/// track B holds p3 at 240. Returns (dispatcher, track_a, track_b, p1, p2, p3).
fn fixture(tag: &str) -> (Dispatcher, String, String, String, String, String) {
    let mut dispatcher = new_dispatcher();
    let path = scratch_path(tag);
    let _ = assert_success(&call_raw(
        &mut dispatcher,
        "open",
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 2, "notes": [] } }),
    ));
    let tracks = content_tracks(&mut dispatcher);
    assert_eq!(tracks.len(), 2, "seed tracks: {tracks:?}");
    let (track_a, track_b) = (tracks[0].clone(), tracks[1].clone());
    let p1 = create_placed_clip(&mut dispatcher, "add-p1", &track_a, "P1", 60, 0);
    let p2 = create_placed_clip(&mut dispatcher, "add-p2", &track_a, "P2", 62, 960);
    let p3 = create_placed_clip(&mut dispatcher, "add-p3", &track_b, "P3", 64, 240);
    let _ = assert_success(&call_raw(
        &mut dispatcher,
        "cue-p1",
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_a, "placementId": p1, "name": "Show A", "number": "7", "notes": "actor entrance", "standby": true }
            ]
        }),
    ));
    (dispatcher, track_a, track_b, p1, p2, p3)
}

fn result_entry<'a>(results: &'a [Value], placement_id: &str) -> &'a Value {
    results
        .iter()
        .find(|entry| entry["placementId"] == json!(placement_id))
        .unwrap_or_else(|| panic!("no placementResults entry for {placement_id}: {results:?}"))
}

fn assert_results_mirrored(result: &Value, expected_ids: &[&str]) -> Vec<Value> {
    let data_results = result["data"]["placementResults"]
        .as_array()
        .unwrap_or_else(|| panic!("data.placementResults missing: {}", result["data"]))
        .clone();
    assert_eq!(
        result["data"]["placementResultCount"],
        json!(expected_ids.len()),
        "{}",
        result["data"]
    );
    assert_eq!(
        result["data"]["placementResultsTruncated"],
        json!(false),
        "{}",
        result["data"]
    );
    assert_eq!(data_results.len(), expected_ids.len(), "{data_results:?}");
    for id in expected_ids {
        let entry = result_entry(&data_results, id);
        assert_eq!(entry["success"], json!(true), "{entry}");
    }
    // structuredContent-only clients must see the same per-item disclosure,
    // not only aggregate counts and comma-joined warningCodes.
    let structured = &result["structuredContent"];
    assert_eq!(
        structured["placementResults"],
        Value::Array(data_results.clone()),
        "structuredContent: {structured}"
    );
    assert_eq!(
        structured["placementResultCount"],
        json!(expected_ids.len()),
        "structuredContent: {structured}"
    );
    data_results
}

#[test]
fn batch_move_discloses_per_item_results_and_cue() {
    let (mut dispatcher, track_a, _track_b, p1, p2, _p3) = fixture("move");
    let result = assert_success(&call_raw(
        &mut dispatcher,
        "batch-move",
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "move", "placementIds": [p1, p2], "deltaTick": 240 }
        }),
    ));
    let results = assert_results_mirrored(&result, &[&p1, &p2]);
    let first = result_entry(&results, &p1);
    assert_eq!(first["action"], json!("move"), "{first}");
    assert_eq!(first["sourceTrackId"], json!(track_a), "{first}");
    assert_eq!(first["targetTrackId"], json!(track_a), "{first}");
    assert_eq!(first["oldStartTick"], json!(0), "{first}");
    assert_eq!(first["newStartTick"], json!(240), "{first}");
    assert_eq!(first["cueNumber"], json!("7"), "{first}");
    assert_eq!(first["cueName"], json!("Show A"), "{first}");
    let second = result_entry(&results, &p2);
    assert_eq!(second["oldStartTick"], json!(960), "{second}");
    assert_eq!(second["newStartTick"], json!(1200), "{second}");
}

#[test]
fn batch_remove_discloses_per_item_results_and_destroyed_cue() {
    let (mut dispatcher, track_a, _track_b, p1, p2, _p3) = fixture("remove");
    let result = assert_success(&call_raw(
        &mut dispatcher,
        "batch-remove",
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "remove", "placementIds": [p1, p2] }
        }),
    ));
    assert_eq!(
        result["data"]["removedPlacementCount"],
        json!(2),
        "{}",
        result["data"]
    );
    assert_eq!(
        result["data"]["destroyedCueCount"],
        json!(1),
        "{}",
        result["data"]
    );
    let results = assert_results_mirrored(&result, &[&p1, &p2]);
    let first = result_entry(&results, &p1);
    assert_eq!(first["action"], json!("remove"), "{first}");
    assert_eq!(first["trackId"], json!(track_a), "{first}");
    assert_eq!(first["startTick"], json!(0), "{first}");
    assert_eq!(first["cueNumber"], json!("7"), "{first}");
    assert_eq!(first["cueName"], json!("Show A"), "{first}");
    let second = result_entry(&results, &p2);
    assert_eq!(second["action"], json!("remove"), "{second}");
    assert_eq!(second["startTick"], json!(960), "{second}");
}

#[test]
fn cross_track_batch_move_discloses_overlap_conflict_identity() {
    let (mut dispatcher, _track_a, track_b, p1, p2, p3) = fixture("cross");
    let result = assert_success(&call_raw(
        &mut dispatcher,
        "cross-move",
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "move", "placementIds": [p1, p2], "deltaTick": 240, "trackId": track_b }
        }),
    ));
    let results = assert_results_mirrored(&result, &[&p1, &p2]);
    let first = result_entry(&results, &p1);
    assert_eq!(first["targetTrackId"], json!(track_b), "{first}");
    assert_eq!(first["newStartTick"], json!(240), "{first}");
    assert_eq!(first["cueNumber"], json!("7"), "{first}");
    let overlaps = first["overlaps"]
        .as_array()
        .unwrap_or_else(|| panic!("overlaps missing: {first}"));
    assert_eq!(overlaps.len(), 1, "{first}");
    assert_eq!(overlaps[0]["otherPlacementId"], json!(p3), "{first}");
    assert_eq!(overlaps[0]["trackId"], json!(track_b), "{first}");
    let second = result_entry(&results, &p2);
    assert_eq!(second["targetTrackId"], json!(track_b), "{second}");
    assert_eq!(second["overlaps"], json!([]), "{second}");
}
