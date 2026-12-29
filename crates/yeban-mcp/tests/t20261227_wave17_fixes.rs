//! Wave 17 regression tests:
//! - P1-1: `opIndex` on single/multi batch errors (`yeban_edit_notes` & `yeban_edit_automation`)
//!   and persistent idempotency journal across `Dispatcher` restarts.
//! - P1-2: 3-way `trackId` / `trackName` / `trackIndex` addressing on remaining single-track tools.
//! - P1-7: Optional selection filter (`noteIds` / `startTick` / `endTick`) on clip transforms
//!   and `affectedNoteCount` / `deletedNoteCount` / `deletedNoteIds` receipts.
//! - P1-8: Pre-render static `gainStaging` in `yeban_query_engine_state`.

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
        "params": {
            "name": tool,
            "arguments": arguments,
        }
    })
    .to_string();
    dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response")
        .result
        .expect("result")
}

fn open_demo(dispatcher: &mut Dispatcher) -> (String, String) {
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
        json!({ "fields": ["tracks", "master_bus_track_id", "clip_pool"], "limit": 100 }),
    );
    let master_id = queried["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let track_id = queried["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master demo track");
    let clip_id = queried["data"]["project"]["clip_pool"]
        .as_object()
        .and_then(|pool| pool.keys().next().cloned())
        .expect("demo clip");
    (track_id, clip_id)
}

#[test]
fn notes_batch_error_reports_op_index() {
    let mut dispatcher = new_dispatcher();
    let (track_id, clip_id) = open_demo(&mut dispatcher);
    let res = call_json(
        &mut dispatcher,
        "edit-bad",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [
                { "kind": "transposeClip", "deltaPitch": 0 },
                { "kind": "noSuchOpKind" }
            ]
        }),
    );
    assert_eq!(res["isError"], true, "invalid op must fail: {res}");
    assert_eq!(
        res["error"]["data"]["opIndex"], 1,
        "single failing op in batch must preserve opIndex=1: {res}"
    );
}

#[test]
fn automation_batch_error_reports_op_index() {
    let mut dispatcher = new_dispatcher();
    let (track_id, _) = open_demo(&mut dispatcher);
    let res = call_json(
        &mut dispatcher,
        "auto-bad",
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": [
                { "tick": 0, "value": -3.0, "curve": "Linear" },
                { "tick": 480, "value": 999.0, "curve": "Linear" }
            ]
        }),
    );
    assert_eq!(res["isError"], true, "out-of-range point must fail: {res}");
    assert_eq!(
        res["error"]["data"]["opIndex"], 1,
        "failing automation point must carry opIndex=1: {res}"
    );
    assert_eq!(res["error"]["data"]["pointIndex"], 1);
}

#[test]
fn persistent_idempotency_journal_survives_dispatcher_restart() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-wave17-idem-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let project_path = dir.join("persist.yeban");

    let mut d1 = new_dispatcher();
    let _ = open_demo(&mut d1);
    let saved = call_json(
        &mut d1,
        "save",
        "yeban_save_project",
        json!({ "path": project_path.display().to_string() }),
    );
    assert_eq!(saved["status"], "success", "save failed: {saved}");

    let first = call_json(
        &mut d1,
        "prop-1",
        "yeban_propose_section",
        json!({
            "sectionName": "Persist Test",
            "stylePreset": "pop",
            "bars": 2,
            "idempotencyKey": "wave17-persist-key"
        }),
    );
    assert_eq!(first["status"], "success", "first propose failed: {first}");
    let first_data = first["data"].clone();
    drop(d1);

    // Simulate process restart with a brand-new Dispatcher opening the same file.
    let mut d2 = new_dispatcher();
    let reopened = call_json(
        &mut d2,
        "reopen",
        "yeban_open_project",
        json!({ "path": project_path.display().to_string() }),
    );
    assert_eq!(reopened["status"], "success", "reopen failed: {reopened}");

    let replay = call_json(
        &mut d2,
        "prop-2",
        "yeban_propose_section",
        json!({
            "sectionName": "Persist Test",
            "stylePreset": "pop",
            "bars": 2,
            "idempotencyKey": "wave17-persist-key"
        }),
    );
    assert_eq!(
        replay["replayed"], true,
        "must replay across restart: first_id={} replay_id={} replay={replay}",
        first_data["proposal"]["proposalId"], replay["data"]["proposal"]["proposalId"]
    );
    assert_eq!(replay.pointer("/response/result/data"), Some(&first_data));

    let conflict = call_json(
        &mut d2,
        "prop-3",
        "yeban_propose_section",
        json!({
            "sectionName": "Different Args",
            "stylePreset": "pop",
            "bars": 4,
            "idempotencyKey": "wave17-persist-key"
        }),
    );
    assert_eq!(
        conflict["isError"], true,
        "conflicting args with persisted key must fail: {conflict}"
    );
    assert_eq!(
        conflict["error"]["data"]["reason"],
        "idempotencyKeyConflict"
    );

    let canonical = project_path
        .canonicalize()
        .unwrap_or_else(|_| project_path.clone());
    let journal_hash = yeban_model::AssetHash::of_bytes(canonical.to_string_lossy().as_bytes());
    let _ = std::fs::remove_file(
        std::env::temp_dir()
            .join("yeban-mcp-idempotency")
            .join(format!("{}.json", journal_hash.as_str())),
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn three_way_track_addressing_works_on_engine_state() {
    let mut dispatcher = new_dispatcher();
    let _ = open_demo(&mut dispatcher);
    let by_index = call_json(
        &mut dispatcher,
        "es-idx",
        "yeban_query_engine_state",
        json!({ "trackIndex": 0 }),
    );
    assert_eq!(
        by_index["status"], "success",
        "trackIndex failed: {by_index}"
    );
    assert!(by_index["data"]["track"].is_object());
    let track_name = by_index["data"]["track"]["name"]
        .as_str()
        .expect("track name")
        .to_owned();

    let by_name = call_json(
        &mut dispatcher,
        "es-name",
        "yeban_query_engine_state",
        json!({ "trackName": track_name }),
    );
    assert_eq!(by_name["status"], "success", "trackName failed: {by_name}");
    assert_eq!(
        by_name["data"]["track"]["id"],
        by_index["data"]["track"]["id"]
    );
}

#[test]
fn clip_transform_selection_filter_scopes_transpose_and_receipts() {
    let mut dispatcher = new_dispatcher();
    let (track_id, _) = open_demo(&mut dispatcher);
    let created = call_json(
        &mut dispatcher,
        "create",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "SelTest",
            "autoMerge": true,
            "ops": [
                {
                    "kind": "add",
                    "note": { "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 90 }
                },
                {
                    "kind": "add",
                    "note": { "pitch": 64, "startTick": 960, "durationTicks": 480, "velocity": 90 }
                }
            ]
        }),
    );
    assert_eq!(created["status"], "success", "create failed: {created}");
    assert_eq!(created["data"]["affectedNoteCount"], 2);
    let clip_id = created["data"]["clip"]["clipId"]
        .as_str()
        .unwrap()
        .to_owned();
    let added = created["data"]["addedNotes"].as_array().unwrap();
    let first_note_id = added.iter().find(|n| n["pitch"] == 60).unwrap()["noteId"]
        .as_str()
        .unwrap()
        .to_owned();
    let second_note_id = added.iter().find(|n| n["pitch"] == 64).unwrap()["noteId"]
        .as_str()
        .unwrap()
        .to_owned();

    let transposed = call_json(
        &mut dispatcher,
        "tx",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [
                {
                    "kind": "transposeClip",
                    "deltaPitch": 2,
                    "noteIds": [first_note_id]
                }
            ]
        }),
    );
    assert_eq!(
        transposed["status"], "success",
        "transpose failed: {transposed}"
    );
    assert_eq!(
        transposed["data"]["affectedNoteCount"], 1,
        "only selected note must be mutated: {transposed}"
    );

    let queried = call_json(
        &mut dispatcher,
        "q-clip",
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "clipId": clip_id }),
    );
    let notes = queried["data"]["project"]["clip_pool"][&clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("midi notes");
    assert_eq!(notes[&first_note_id]["pitch"], 62);
    assert_eq!(notes[&second_note_id]["pitch"], 64);

    let deleted = call_json(
        &mut dispatcher,
        "del",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "delete", "noteId": second_note_id }]
        }),
    );
    assert_eq!(deleted["status"], "success", "delete failed: {deleted}");
    assert_eq!(deleted["data"]["deletedNoteCount"], 1);
    assert_eq!(deleted["data"]["deletedNoteIds"], json!([second_note_id]));
}

#[test]
fn engine_state_exposes_static_gain_staging() {
    let mut dispatcher = new_dispatcher();
    let _ = open_demo(&mut dispatcher);
    let res = call_json(&mut dispatcher, "es", "yeban_query_engine_state", json!({}));
    assert_eq!(res["status"], "success", "engine state failed: {res}");
    let gs = &res["data"]["gainStaging"];
    assert!(gs.is_object(), "missing gainStaging: {res}");
    assert!(gs["masterVolumeDb"].is_number());
    assert!(gs["anyHeadroomRisk"].is_boolean());
    assert!(
        gs["tracks"].as_array().is_some_and(|t| !t.is_empty()),
        "gainStaging.tracks must list non-master tracks: {gs}"
    );
}

#[test]
fn idempotency_key_is_scoped_to_active_project() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-idem-scope-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path_a = dir.join("a.yeban");
    let path_b = dir.join("b.yeban");
    let mut dispatcher = new_dispatcher();

    let open_a = call_json(
        &mut dispatcher,
        "open-a",
        "yeban_open_project",
        json!({ "create": true, "path": path_a.display().to_string() }),
    );
    assert_eq!(open_a["status"], "success", "open A failed: {open_a}");
    let edit_args = |bpm: f64| {
        json!({
            "ops": [{ "kind": "setTempo", "bpm": bpm }],
            "autoMerge": true,
            "idempotencyKey": "shared-xk",
        })
    };
    let first_a = call_json(
        &mut dispatcher,
        "a-edit",
        "yeban_edit_notes",
        edit_args(90.0),
    );
    assert_eq!(first_a["status"], "success", "A edit failed: {first_a}");
    let replay_a = call_json(
        &mut dispatcher,
        "a-replay",
        "yeban_edit_notes",
        edit_args(90.0),
    );
    assert_eq!(
        replay_a["replayed"], true,
        "A same-key replay must replay: {replay_a}"
    );

    let close_a = call_json(&mut dispatcher, "close-a", "yeban_close_project", json!({}));
    assert_eq!(close_a["status"], "success", "close A failed: {close_a}");
    let open_b = call_json(
        &mut dispatcher,
        "open-b",
        "yeban_open_project",
        json!({ "create": true, "path": path_b.display().to_string() }),
    );
    assert_eq!(open_b["status"], "success", "open B failed: {open_b}");

    // 同键同参切到 B：按新工程作用域执行，不回放 A、不报冲突。
    let edit_b = call_json(
        &mut dispatcher,
        "b-edit",
        "yeban_edit_notes",
        edit_args(90.0),
    );
    assert_ne!(
        edit_b["replayed"], true,
        "cross-project must not replay A: {edit_b}"
    );
    assert_eq!(edit_b["status"], "success", "B edit failed: {edit_b}");
    let replay_b = call_json(
        &mut dispatcher,
        "b-replay",
        "yeban_edit_notes",
        edit_args(90.0),
    );
    assert_eq!(replay_b["replayed"], true, "B replay failed: {replay_b}");

    // B 内同键异参：冲突绑定来自 B 自己，而不是已关闭的 A。
    let conflict_b = call_json(
        &mut dispatcher,
        "b-conflict",
        "yeban_edit_notes",
        edit_args(91.0),
    );
    assert_eq!(
        conflict_b["isError"], true,
        "B conflict must fail: {conflict_b}"
    );
    assert_eq!(
        conflict_b["error"]["data"]["reason"],
        "idempotencyKeyConflict"
    );

    // 切回 A：同键异参仍与 A 自己的首次调用冲突，同参仍回放 A。
    let _ = call_json(&mut dispatcher, "close-b", "yeban_close_project", json!({}));
    let open_a2 = call_json(
        &mut dispatcher,
        "open-a2",
        "yeban_open_project",
        json!({ "path": path_a.display().to_string() }),
    );
    assert_eq!(open_a2["status"], "success", "reopen A failed: {open_a2}");
    let conflict_a = call_json(
        &mut dispatcher,
        "a-conflict",
        "yeban_edit_notes",
        edit_args(91.0),
    );
    assert_eq!(
        conflict_a["isError"], true,
        "A conflict must fail: {conflict_a}"
    );
    assert_eq!(
        conflict_a["error"]["data"]["reason"],
        "idempotencyKeyConflict"
    );

    for path in [&path_a, &path_b] {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        let journal_hash = yeban_model::AssetHash::of_bytes(canonical.to_string_lossy().as_bytes());
        let _ = std::fs::remove_file(
            std::env::temp_dir()
                .join("yeban-mcp-idempotency")
                .join(format!("{}.json", journal_hash.as_str())),
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
