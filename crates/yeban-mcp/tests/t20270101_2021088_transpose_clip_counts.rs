//! T-FIX-2021088: whole-clip transpose/shift (compact `ShiftClipNotes`)
//! receipts must count the notes actually shifted. Counting basis is
//! unique notes inside the shared clip: extra placements of the same clip
//! never multiply the count, so 6 notes behind 3 placements report 6.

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

#[test]
fn transpose_clip_receipt_counts_unique_clip_notes_not_placements() {
    let mut dispatcher = new_dispatcher();
    let opened = call_json(
        &mut dispatcher,
        "open",
        "yeban_open_project",
        json!({ "sample": "demo" }),
    );
    assert_eq!(opened["status"], "success", "open demo failed: {opened}");
    let queried = call_json(
        &mut dispatcher,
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

    let notes: Vec<Value> = [(0, 60), (0, 64), (0, 67), (960, 57), (960, 60), (960, 64)]
        .into_iter()
        .map(|(start, pitch)| {
            json!({
                "kind": "add",
                "note": {
                    "pitch": pitch,
                    "startTick": start,
                    "durationTicks": 960,
                    "velocity": 90
                }
            })
        })
        .collect();
    let created = call_json(
        &mut dispatcher,
        "create",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "ChordProg",
            "autoMerge": true,
            "ops": notes
        }),
    );
    assert_eq!(created["status"], "success", "create failed: {created}");
    let clip_id = created["data"]["clip"]["clipId"]
        .as_str()
        .expect("created clip id")
        .to_owned();

    // Three placements share the one clip; the count must stay per-note.
    for (index, start) in [0, 1920, 3840].into_iter().enumerate() {
        let placed = call_json(
            &mut dispatcher,
            &format!("place-{index}"),
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "add", "startTick": start, "durationTicks": 1920 }
            }),
        );
        assert_eq!(placed["status"], "success", "placement failed: {placed}");
    }

    let transposed = call_json(
        &mut dispatcher,
        "transpose",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "transposeClip", "deltaPitch": 2 }]
        }),
    );
    assert_eq!(
        transposed["status"], "success",
        "transpose failed: {transposed}"
    );
    assert_eq!(
        transposed["data"]["affectedNoteCount"], 6,
        "6 transposed notes behind 3 placements must report 6, not 0 or 18: {transposed}"
    );
    assert_eq!(transposed["data"]["changedNoteCount"], 6, "{transposed}");
    assert_eq!(transposed["data"]["unchangedNoteCount"], 0, "{transposed}");
    let summary = transposed["data"]["proposal"]["opSummary"]
        .as_array()
        .expect("opSummary array");
    assert!(
        summary.iter().any(|entry| {
            entry["op"] == "ShiftClipNotes"
                && entry["deltaPitch"] == 2
                && entry["clip_id"] == clip_id.as_str()
        }),
        "opSummary must disclose the shift target and delta: {transposed}"
    );

    // Query readback agrees: every note moved +2 exactly once.
    let readback = call_json(
        &mut dispatcher,
        "readback",
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "clipId": clip_id }),
    );
    let notes = readback["data"]["project"]["clip_pool"][&clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("midi notes");
    let mut pitches: Vec<i64> = notes
        .values()
        .map(|note| note["pitch"].as_i64().expect("pitch"))
        .collect();
    pitches.sort_unstable();
    assert_eq!(pitches, vec![59, 62, 62, 66, 66, 69], "{readback}");

    // The tick-axis twin (shiftClip, same compact op) counts the same way.
    let shifted = call_json(
        &mut dispatcher,
        "shift",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "shiftClip", "deltaTick": 480 }]
        }),
    );
    assert_eq!(shifted["status"], "success", "shift failed: {shifted}");
    assert_eq!(shifted["data"]["affectedNoteCount"], 6, "{shifted}");
    assert_eq!(shifted["data"]["changedNoteCount"], 6, "{shifted}");
    assert_eq!(shifted["data"]["unchangedNoteCount"], 0, "{shifted}");
}
