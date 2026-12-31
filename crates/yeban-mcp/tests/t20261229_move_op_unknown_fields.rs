//! T-FIX-2020314: `move` ops must reject per-op `clipId` / `trackId` and any
//! unknown key instead of silently editing the envelope clip; schema matches.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::op_schema::ops_items;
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

struct Fixture {
    track_a: String,
    track_b: String,
    clip_a: String,
    clip_b: String,
    note_a: String,
    note_b: String,
}

fn create_clip(
    dispatcher: &mut Dispatcher,
    id: &str,
    track_id: &str,
    name: &str,
    start_tick: u64,
    pitch: u8,
) -> (String, String) {
    let created = call_json(
        dispatcher,
        id,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": name,
            "autoMerge": true,
            "ops": [{ "kind": "addNotes", "notes": [{
                "startTick": start_tick, "pitch": pitch, "durationTicks": 240, "velocity": 90
            }] }]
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
    let note_id = created["data"]["addedNotes"][0]["noteId"]
        .as_str()
        .expect("noteId")
        .to_owned();
    (clip_id, note_id)
}

fn setup(dispatcher: &mut Dispatcher) -> Fixture {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-move-unknown-fields-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_json(
        dispatcher,
        "open",
        "yeban_open_project",
        json!({
            "create": true,
            "path": path.display().to_string(),
            "title": "Move Unknown Fields",
            "seed": { "trackCount": 2 }
        }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let queried = call_json(
        dispatcher,
        "q-tracks",
        "yeban_query_project",
        json!({ "fields": ["tracks", "track_order", "master_bus_track_id"], "limit": 100 }),
    );
    assert_eq!(
        queried["status"], "success",
        "query tracks failed: {queried}"
    );
    let master_id = queried["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let track_ids: Vec<String> = queried["data"]["project"]["track_order"]
        .as_array()
        .expect("track_order")
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| *id != master_id)
        .map(str::to_owned)
        .collect();
    assert!(
        track_ids.len() >= 2,
        "need two non-master tracks: {queried}"
    );
    let (track_a, track_b) = (track_ids[0].clone(), track_ids[1].clone());
    let (clip_a, note_a) = create_clip(dispatcher, "clip-a", &track_a, "ClipA", 0, 60);
    let (clip_b, note_b) = create_clip(dispatcher, "clip-b", &track_b, "ClipB", 960, 72);
    Fixture {
        track_a,
        track_b,
        clip_a,
        clip_b,
        note_a,
        note_b,
    }
}

fn counters(dispatcher: &mut Dispatcher) -> (u64, u64) {
    let q = call_json(
        dispatcher,
        "q-counters",
        "yeban_query_project",
        json!({ "fields": [] }),
    );
    assert_eq!(q["status"], "success", "query counters failed: {q}");
    (
        q["data"]["snapshotRevision"]
            .as_u64()
            .expect("snapshotRevision"),
        q["data"]["historyCommits"].as_u64().unwrap_or(0),
    )
}

fn note_state(dispatcher: &mut Dispatcher, clip_id: &str, note_id: &str) -> (u64, u8) {
    let q = call_json(
        dispatcher,
        "q-note",
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "clipId": clip_id }),
    );
    assert_eq!(q["status"], "success", "query note failed: {q}");
    let note = &q["data"]["project"]["clip_pool"][clip_id]["content"]["Midi"]["notes"][note_id];
    (
        note["start_tick"].as_u64().expect("start_tick"),
        note["pitch"].as_u64().expect("pitch") as u8,
    )
}

#[test]
fn move_op_schema_is_closed_and_forbids_per_op_addressing() {
    let schema = ops_items();
    let branch = schema["oneOf"]
        .as_array()
        .and_then(|branches| {
            branches
                .iter()
                .find(|branch| branch["properties"]["kind"]["const"] == "move")
        })
        .expect("move schema branch");
    assert_eq!(branch["additionalProperties"], false, "{branch}");
    assert!(branch["properties"].get("clipId").is_none(), "{branch}");
    assert!(branch["properties"].get("trackId").is_none(), "{branch}");
    let mut keys: Vec<&str> = branch["properties"]
        .as_object()
        .expect("properties")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["deltaPitch", "deltaTick", "kind", "noteId"]);
    let description = branch["description"].as_str().unwrap_or("");
    assert!(
        description.contains("clipId") && description.contains("trackId"),
        "move description must point away from per-op addressing: {description}"
    );
    assert!(
        !description.contains("静默忽略"),
        "move description must not promise silent ignoring: {description}"
    );
}

#[test]
fn move_rejects_per_op_clip_track_and_bogus_keys_atomically() {
    let mut d = new_dispatcher();
    let fixture = setup(&mut d);
    let (rev_before, commits_before) = counters(&mut d);
    let note_before = note_state(&mut d, &fixture.clip_a, &fixture.note_a);
    let cases = [
        ("clipId", json!(fixture.clip_b)),
        ("trackId", json!(fixture.track_b)),
        ("bogusKeyXYZ", json!(123)),
    ];
    for (index, (field, value)) in cases.iter().enumerate() {
        let mut op = json!({
            "kind": "move",
            "noteId": fixture.note_a,
            "deltaTick": 480
        });
        op.as_object_mut()
            .expect("move op object")
            .insert((*field).to_owned(), value.clone());
        let resp = call_json(
            &mut d,
            &format!("reject-{index}"),
            "yeban_edit_notes",
            json!({
                "trackId": fixture.track_a,
                "clipId": fixture.clip_a,
                "autoMerge": true,
                "ops": [op]
            }),
        );
        assert_eq!(
            resp["isError"], true,
            "per-op `{field}` on move must be rejected: {resp}"
        );
        assert_eq!(
            resp["error"]["code"], "INVALID_PARAMETER_RANGE",
            "unexpected error code: {resp}"
        );
        let data = &resp["error"]["data"];
        assert_eq!(
            data["reason"], "unknownMoveField",
            "reject must carry a structured unknownMoveField reason: {resp}"
        );
        assert!(
            data["unsupportedFields"]
                .as_array()
                .is_some_and(|fields| fields.iter().any(|item| item == *field)),
            "unsupportedFields must name `{field}`: {resp}"
        );
        assert!(
            data["supportedFields"].as_array().is_some_and(|fields| {
                fields.iter().any(|item| item == "noteId")
                    && fields
                        .iter()
                        .all(|item| item != "clipId" && item != "trackId")
            }),
            "supportedFields must list move keys and exclude per-op addressing: {resp}"
        );
        let hint = data["hint"].as_str().unwrap_or("");
        assert!(
            hint.contains("顶层") && hint.contains("clipId") && hint.contains("trackId"),
            "hint must guide callers to top-level clipId/trackId: {resp}"
        );
        assert_eq!(data["stateChanged"], false, "{resp}");
        assert_eq!(
            note_state(&mut d, &fixture.clip_a, &fixture.note_a),
            note_before
        );
        assert_eq!(counters(&mut d), (rev_before, commits_before));
    }
}

#[test]
fn normal_move_without_per_op_overrides_still_works() {
    let mut d = new_dispatcher();
    let fixture = setup(&mut d);
    let (start_before, pitch_before) = note_state(&mut d, &fixture.clip_a, &fixture.note_a);
    let note_b_before = note_state(&mut d, &fixture.clip_b, &fixture.note_b);
    let resp = call_json(
        &mut d,
        "move-ok",
        "yeban_edit_notes",
        json!({
            "trackId": fixture.track_a,
            "clipId": fixture.clip_a,
            "autoMerge": true,
            "ops": [{ "kind": "move", "noteId": fixture.note_a, "deltaTick": 240, "deltaPitch": 3 }]
        }),
    );
    assert_eq!(resp["status"], "success", "normal move failed: {resp}");
    assert_eq!(resp["data"]["affectedNoteCount"], 1, "{resp}");
    assert_eq!(
        note_state(&mut d, &fixture.clip_a, &fixture.note_a),
        (start_before + 240, pitch_before + 3)
    );
    assert_eq!(
        note_state(&mut d, &fixture.clip_b, &fixture.note_b),
        note_b_before,
        "move must not touch the other clip"
    );
}
