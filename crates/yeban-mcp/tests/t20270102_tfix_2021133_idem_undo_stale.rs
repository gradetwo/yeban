//! T-FIX-2021133 / ISS-MYC6DH4Z-1B4860:
//! `yeban_edit_notes` multi-placement remove with an `idempotencyKey`, then
//! `yeban_undo`, then replaying the exact same key/args must never read as an
//! ordinary fresh success claiming the delete is still applied. Cached replay
//! must disclose `replayed=true`, `applied=false`, the changed-state flag, and
//! a current-state summary in top-level/data/structuredContent; before undo the
//! replay still hits the cache, and same-key/different-args still CONFLICTs.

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

fn call_ok(dispatcher: &mut Dispatcher, id: &str, tool: &str, arguments: Value) -> Value {
    let response = call_raw(dispatcher, id, tool, arguments);
    let result = response["result"].clone();
    assert_eq!(
        result["status"],
        json!("success"),
        "{tool} failed: {result}"
    );
    assert_eq!(result["isError"], json!(false), "{tool}: {result}");
    result
}

fn scratch_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-idem-undo-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join("idem-undo.yeban")
}

fn open_seed(dispatcher: &mut Dispatcher, tag: &str) -> (PathBuf, Vec<String>) {
    let path = scratch_path(tag);
    let opened = call_ok(
        dispatcher,
        "open",
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "title": "Idem",
            "seed": { "trackCount": 3 }
        }),
    );
    let placements = placement_ids(dispatcher);
    assert_eq!(
        placements.len(),
        3,
        "seed trackCount=3 must create three placements: {opened}"
    );
    (path, placements)
}

fn query(dispatcher: &mut Dispatcher, id: &str) -> Value {
    call_ok(
        dispatcher,
        id,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 1000 }),
    )
}

fn placement_ids(dispatcher: &mut Dispatcher) -> Vec<String> {
    let q = query(dispatcher, "q-placements");
    let project = &q["data"]["project"];
    let master = project["master_bus_track_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let mut ids = Vec::new();
    for (track_id, track) in project["tracks"].as_object().expect("tracks object") {
        if track_id == &master {
            continue;
        }
        if let Some(clips) = track["clips"].as_object() {
            ids.extend(clips.keys().cloned());
        }
    }
    ids.sort();
    ids
}

fn remove_args(placements: &[String], key: &str) -> Value {
    json!({
        "ops": [],
        "placement": { "kind": "remove", "placementIds": [placements[0], placements[1]] },
        "autoMerge": true,
        "idempotencyKey": key
    })
}

fn assert_stale_replay_disclosure(replay: &Value, expected_placements: usize) {
    assert_eq!(replay["status"], json!("success"), "{replay}");
    assert_eq!(replay["replayed"], json!(true), "{replay}");
    assert_eq!(
        replay["applied"],
        json!(false),
        "replayed edit must not claim applied=true: {replay}"
    );
    assert_eq!(
        replay["stateChangedSinceFirstExecution"],
        json!(true),
        "undo/redo state change must be disclosed: {replay}"
    );
    for (surface, object) in [
        ("data", &replay["data"]),
        ("structuredContent", &replay["structuredContent"]),
    ] {
        assert_eq!(
            object["replayed"],
            json!(true),
            "{surface} must mark replayed=true: {replay}"
        );
        assert_eq!(
            object["applied"],
            json!(false),
            "{surface} must mark applied=false: {replay}"
        );
        assert_eq!(
            object["stateChangedSinceFirstExecution"],
            json!(true),
            "{surface} must disclose state change: {replay}"
        );
        let state = &object["currentState"];
        assert!(
            state.is_object(),
            "{surface}.currentState summary missing: {replay}"
        );
        assert_eq!(
            state["placementCount"].as_u64(),
            Some(expected_placements as u64),
            "{surface}.currentState must report actual current placements: {replay}"
        );
        assert!(state["snapshotRevision"].as_u64().is_some(), "{state}");
        assert!(state["historyCommits"].as_u64().is_some(), "{state}");
        assert!(state["dirty"].is_boolean(), "{state}");
        assert!(state["undoable"].as_u64().is_some(), "{state}");
    }
    let text = replay["content"][0]["text"].as_str().expect("content text");
    assert!(
        text.contains("replayed=true") && text.contains("applied=false"),
        "text summary must disclose replay/not-applied: {text:?}"
    );
}

#[test]
fn replay_after_undo_discloses_stale_cache_and_actual_state() {
    let mut d = new_dispatcher();
    let (_path, placements) = open_seed(&mut d, "undo");
    let key = "K-multi-undo";

    let first = call_ok(
        &mut d,
        "edit",
        "yeban_edit_notes",
        remove_args(&placements, key),
    );
    assert_eq!(first["data"]["removedCount"], json!(2), "{first}");
    assert_eq!(first["data"]["removedPlacementCount"], json!(2), "{first}");
    assert_eq!(placement_ids(&mut d).len(), 1, "first remove must apply");

    // Before undo: same-key same-args still replays the cache (no re-execute),
    // now with explicit applied=false + current-state summary.
    let immediate = call_ok(
        &mut d,
        "replay-before-undo",
        "yeban_edit_notes",
        remove_args(&placements, key),
    );
    assert_eq!(immediate["replayed"], json!(true), "{immediate}");
    assert_eq!(immediate["applied"], json!(false), "{immediate}");
    assert_eq!(
        immediate["currentState"]["placementCount"],
        json!(1),
        "{immediate}"
    );
    assert!(
        immediate.get("stateChangedSinceFirstExecution").is_none(),
        "no edit happened since first execution: {immediate}"
    );
    assert_eq!(placement_ids(&mut d).len(), 1);

    // Same key with different args must still loudly conflict.
    let conflict = call_raw(
        &mut d,
        "conflict",
        "yeban_edit_notes",
        json!({
            "ops": [],
            "placement": { "kind": "remove", "placementIds": [placements[2]] },
            "autoMerge": true,
            "idempotencyKey": key
        }),
    );
    assert_eq!(
        conflict["result"]["error"]["data"]["reason"],
        json!("idempotencyKeyConflict"),
        "{conflict}"
    );
    assert_eq!(placement_ids(&mut d).len(), 1);

    // Undo restores the removed placements.
    let undo = call_ok(&mut d, "undo", "yeban_undo", json!({}));
    assert_eq!(undo["data"]["undone"], json!(true), "{undo}");
    assert_eq!(undo["data"]["after"]["canUndo"], json!(false), "{undo}");
    assert_eq!(undo["data"]["after"]["canRedo"], json!(true), "{undo}");
    assert_eq!(placement_ids(&mut d).len(), 3, "undo restores all 3");
    let before_replay = query(&mut d, "q-before-replay");

    // Replay the old delete key/args after undo: must be visibly stale/not
    // applied and summarize the real restored model, without mutating it.
    let replay = call_ok(
        &mut d,
        "replay-after-undo",
        "yeban_edit_notes",
        remove_args(&placements, key),
    );
    assert_stale_replay_disclosure(&replay, 3);
    assert_eq!(placement_ids(&mut d).len(), 3, "replay must not delete");
    let after_replay = query(&mut d, "q-after-replay");
    assert_eq!(
        after_replay["data"]["snapshotRevision"], before_replay["data"]["snapshotRevision"],
        "replay must not advance snapshotRevision"
    );
    assert_eq!(
        after_replay["data"]["historyCommits"], before_replay["data"]["historyCommits"],
        "replay must not add a history commit"
    );
    assert_eq!(
        after_replay["data"]["dirty"], before_replay["data"]["dirty"],
        "replay must not change dirty state"
    );
    assert_eq!(
        replay["data"]["currentState"]["snapshotRevision"],
        after_replay["data"]["snapshotRevision"]
    );
    assert_eq!(
        replay["data"]["currentState"]["historyCommits"],
        after_replay["data"]["historyCommits"]
    );
    assert_eq!(
        replay["data"]["currentState"]["dirty"], after_replay["data"]["dirty"],
        "currentState must match the live query dirty flag"
    );
    assert_eq!(
        replay["data"]["currentState"]["canUndo"],
        json!(false),
        "after undo the session has no undoable step: {replay}"
    );

    // Same-key/different-args after undo must still be a loud CONFLICT
    // (never re-executed, never mistaken for the stale replay).
    let conflict_after_undo = call_raw(
        &mut d,
        "conflict-after-undo",
        "yeban_edit_notes",
        json!({
            "ops": [],
            "placement": { "kind": "remove", "placementIds": [placements[2]] },
            "autoMerge": true,
            "idempotencyKey": key
        }),
    );
    assert_eq!(
        conflict_after_undo["result"]["error"]["data"]["reason"],
        json!("idempotencyKeyConflict"),
        "{conflict_after_undo}"
    );
    assert_eq!(placement_ids(&mut d).len(), 3);

    // The stale replay did not create an undo step: another undo still sees no history.
    let no_history = call_raw(&mut d, "undo-again", "yeban_undo", json!({}));
    assert_eq!(
        no_history["result"]["error"]["data"]["reason"],
        json!("no-history"),
        "{no_history}"
    );

    // Redo restores the deletion; replay remains a disclosed cache entry and
    // matches the actual placement count of that state.
    let redo = call_ok(&mut d, "redo", "yeban_redo", json!({}));
    assert_eq!(redo["data"]["after"]["canUndo"], json!(true), "{redo}");
    assert_eq!(placement_ids(&mut d).len(), 1);
    let replay_redo = call_ok(
        &mut d,
        "replay-after-redo",
        "yeban_edit_notes",
        remove_args(&placements, key),
    );
    assert_eq!(replay_redo["replayed"], json!(true), "{replay_redo}");
    assert_eq!(replay_redo["applied"], json!(false), "{replay_redo}");
    assert_eq!(
        replay_redo["data"]["applied"],
        json!(false),
        "{replay_redo}"
    );
    assert_eq!(
        replay_redo["data"]["currentState"]["placementCount"],
        json!(1),
        "{replay_redo}"
    );
    assert_eq!(placement_ids(&mut d).len(), 1);
}
