//! T-FIX-2020298: retrogradeClip input schema exposes the shared selection
//! filter (`noteIds` / `startTick` / `endTick`) and edit_notes always returns
//! `affectedNoteCount`, while unknown noteIds are loudly rejected.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_raw(dispatcher: &mut Dispatcher, method: &str, params: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": method,
        "params": params,
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let resp = call_raw(
        dispatcher,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    );
    resp["result"].clone()
}

fn create_project_with_eight_notes(dispatcher: &mut Dispatcher) -> (String, String, Vec<String>) {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-retrograde-schema-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "Retrograde Schema" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let track_id = q["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track");
    let notes: Vec<Value> = (0..8u64)
        .map(|i| {
            json!({
                "startTick": 100_000 + i * 240,
                "pitch": 60 + i as u8,
                "durationTicks": 120,
                "velocity": 90,
            })
        })
        .collect();
    let created = call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "RetroClip",
            "autoMerge": true,
            "ops": [{ "kind": "addNotes", "notes": notes }]
        }),
    );
    assert_eq!(
        created["status"], "success",
        "create clip failed: {created}"
    );
    let clip_id = created["data"]["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let ids: Vec<String> = created["data"]["addedNotes"]
        .as_array()
        .expect("addedNotes")
        .iter()
        .map(|n| n["noteId"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), 8);
    (track_id, clip_id, ids)
}

fn note_starts(dispatcher: &mut Dispatcher, clip_id: &str) -> Vec<(String, u64)> {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "clipId": clip_id }),
    );
    assert_eq!(q["status"], "success", "query notes failed: {q}");
    let notes = q["data"]["project"]["clip_pool"][clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("midi notes object");
    notes
        .iter()
        .map(|(id, note)| (id.clone(), note["start_tick"].as_u64().unwrap()))
        .collect()
}

#[test]
fn retrograde_clip_schema_exposes_selection_filter_fields() {
    let mut d = new_dispatcher();
    let listed = call_raw(&mut d, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    let edit = tools
        .iter()
        .find(|t| t["name"] == "yeban_edit_notes")
        .expect("yeban_edit_notes tool");
    // The ops schema is a oneOf of per-kind branches; locate retrogradeClip by title.
    let text = serde_json::to_string(edit).unwrap();
    let branch = edit["inputSchema"]["properties"]["ops"]["items"]["oneOf"]
        .as_array()
        .and_then(|branches| {
            branches
                .iter()
                .find(|b| b["properties"]["kind"]["const"] == "retrogradeClip")
        })
        .or_else(|| {
            edit["inputSchema"]["properties"]["ops"]["anyOf"]
                .as_array()
                .and_then(|branches| {
                    branches
                        .iter()
                        .find(|b| b["properties"]["kind"]["const"] == "retrogradeClip")
                })
        })
        .unwrap_or_else(|| panic!("retrogradeClip branch missing from schema: {text}"));
    for field in ["noteIds", "startTick", "endTick"] {
        assert!(
            branch["properties"].get(field).is_some(),
            "retrogradeClip schema missing `{field}`: {branch}"
        );
    }
}

#[test]
fn retrograde_clip_bogus_note_ids_loudly_rejected() {
    let mut d = new_dispatcher();
    let (track_id, clip_id, _ids) = create_project_with_eight_notes(&mut d);
    let bogus = "01JZZZZZZZZZZZZZZZZZZZZZZZ";
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "retrogradeClip", "noteIds": [bogus] }]
        }),
    );
    let text = serde_json::to_string(&resp).unwrap();
    assert_eq!(
        resp["status"], "error",
        "bogus noteIds must fail loudly: {text}"
    );
    assert!(
        text.contains("selectionNoteIdsNotFound") && text.contains(bogus),
        "bogus selection noteId must name the unknown id: {text}"
    );
}

#[test]
fn retrograde_clip_selection_reverses_window_and_reports_count() {
    let mut d = new_dispatcher();
    let (track_id, clip_id, ids) = create_project_with_eight_notes(&mut d);
    let before = note_starts(&mut d, &clip_id);
    let start_of = |starts: &[(String, u64)], id: &str| -> u64 {
        starts.iter().find(|(nid, _)| nid == id).unwrap().1
    };
    let lo = 100_000u64;
    let hi = 100_000 + 7 * 240 + 120;

    // Explicit noteIds covering all 8 notes reverses them and reports the count.
    let all_ids: Vec<Value> = ids.iter().map(|id| json!(id)).collect();
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "retrogradeClip", "noteIds": all_ids }]
        }),
    );
    assert_eq!(
        resp["status"], "success",
        "noteIds retrograde failed: {resp}"
    );
    assert_eq!(
        resp["data"]["affectedNoteCount"], 8,
        "retrograde must report affectedNoteCount: {resp}"
    );
    let after = note_starts(&mut d, &clip_id);
    for id in &ids {
        let old = start_of(&before, id);
        let want = lo + hi - old - 120;
        assert_eq!(
            start_of(&after, id),
            want,
            "retrograde mirror for note {id}: {resp}"
        );
    }

    // Window-shaped selection (left-closed/right-open) selects the first four starts.
    let window = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "retrogradeClip", "startTick": 100_000, "endTick": 100_960 }]
        }),
    );
    assert_eq!(
        window["status"], "success",
        "window retrograde failed: {window}"
    );
    assert_eq!(
        window["data"]["affectedNoteCount"], 4,
        "window selection must report affectedNoteCount=4: {window}"
    );

    // Window-shaped selection with zero matching notes must still return affectedNoteCount.
    let empty = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "retrogradeClip", "startTick": 900_000, "endTick": 900_500 }]
        }),
    );
    assert_eq!(
        empty["status"], "success",
        "empty selection response: {empty}"
    );
    assert_eq!(
        empty["data"]["affectedNoteCount"], 0,
        "empty selection must still report affectedNoteCount=0: {empty}"
    );
}
