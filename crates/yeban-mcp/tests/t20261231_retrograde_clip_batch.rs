//! T-FIX-2020597 (ISS-MY895UZE-C47497): `retrogradeClip` gains a multi-clip
//! batch form via `clipIds`, so reversing N distinct clips is one atomic
//! `yeban_edit_notes` call (one undo step) instead of N calls. Unknown or
//! duplicate clip ids are loudly rejected and nothing is applied.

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

/// Open a project and create three MIDI clips (4 notes each, distinct spans)
/// on one track. Returns (track_id, [(clip_id, note_ids, span_lo, span_hi)]).
type ClipFixture = (String, Vec<String>, u64, u64);

fn project_with_three_clips(dispatcher: &mut Dispatcher) -> (String, Vec<ClipFixture>) {
    let path = std::env::temp_dir().join(format!(
        "yeban-retrograde-batch-{}-{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "Retrograde Batch" }),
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

    let mut clips = Vec::new();
    for clip_index in 0..3u64 {
        let base = 10_000 + clip_index * 100_000;
        let notes: Vec<Value> = (0..4u64)
            .map(|i| {
                json!({
                    "startTick": base + i * 480,
                    "pitch": 55 + clip_index as u8 * 5 + i as u8,
                    "durationTicks": 240,
                    "velocity": 90,
                })
            })
            .collect();
        let created = call_tool(
            dispatcher,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": format!("01J{}0{}", "0".repeat(21), clip_index),
                "create": true,
                "clipName": format!("BatchClip{clip_index}"),
                "autoMerge": true,
                "ops": [{ "kind": "addNotes", "notes": notes }]
            }),
        );
        assert_eq!(
            created["status"], "success",
            "create clip {clip_index} failed: {created}"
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
        assert_eq!(ids.len(), 4);
        clips.push((clip_id, ids, base, base + 3 * 480 + 240));
    }
    (track_id, clips)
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

fn start_of(starts: &[(String, u64)], id: &str) -> u64 {
    starts.iter().find(|(nid, _)| nid == id).unwrap().1
}

#[test]
fn retrograde_clip_ids_reverses_many_clips_in_one_call() {
    let mut d = new_dispatcher();
    let (track_id, clips) = project_with_three_clips(&mut d);
    let before: Vec<Vec<(String, u64)>> = clips
        .iter()
        .map(|(clip_id, ..)| note_starts(&mut d, clip_id))
        .collect();
    let clip_ids: Vec<Value> = clips.iter().map(|(clip_id, ..)| json!(clip_id)).collect();

    // One call, no top-level clipId: clipIds carries every target.
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{ "kind": "retrogradeClip", "clipIds": clip_ids }]
        }),
    );
    assert_eq!(resp["status"], "success", "batch retrograde failed: {resp}");
    assert_eq!(
        resp["data"]["affectedNoteCount"], 12,
        "batch retrograde must report every clip's notes: {resp}"
    );
    for (index, (clip_id, ids, lo, hi)) in clips.iter().enumerate() {
        let after = note_starts(&mut d, clip_id);
        for id in ids {
            let old = start_of(&before[index], id);
            assert_eq!(
                start_of(&after, id),
                lo + hi - old - 240,
                "clip {clip_id} note {id} must mirror within its own span"
            );
        }
    }

    // Atomic: a single undo restores every clip.
    let undone = call_tool(&mut d, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "undo failed: {undone}");
    for (index, (clip_id, ids, ..)) in clips.iter().enumerate() {
        let restored = note_starts(&mut d, clip_id);
        for id in ids {
            assert_eq!(
                start_of(&restored, id),
                start_of(&before[index], id),
                "one undo must restore clip {clip_id} note {id}"
            );
        }
    }
}

#[test]
fn retrograde_clip_ids_unknown_or_duplicate_is_loud_and_atomic() {
    let mut d = new_dispatcher();
    let (track_id, clips) = project_with_three_clips(&mut d);
    let before: Vec<Vec<(String, u64)>> = clips
        .iter()
        .map(|(clip_id, ..)| note_starts(&mut d, clip_id))
        .collect();
    let bogus = "01JZZZZZZZZZZZZZZZZZZZZZZZ";

    let unknown = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{ "kind": "retrogradeClip", "clipIds": [clips[0].0, bogus] }]
        }),
    );
    let text = serde_json::to_string(&unknown).unwrap();
    assert_eq!(
        unknown["status"], "error",
        "unknown clipId in clipIds must fail loudly: {text}"
    );
    assert!(
        text.contains(bogus),
        "unknown clip error must name the id: {text}"
    );

    let duplicate = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{ "kind": "retrogradeClip", "clipIds": [clips[0].0, clips[0].0] }]
        }),
    );
    let text = serde_json::to_string(&duplicate).unwrap();
    assert_eq!(
        duplicate["status"], "error",
        "duplicate clipId in clipIds must fail loudly: {text}"
    );
    assert!(
        text.contains("duplicateClipIds"),
        "duplicate clip error must carry its reason: {text}"
    );

    // Neither rejected call touched any clip.
    for (index, (clip_id, ids, ..)) in clips.iter().enumerate() {
        let after = note_starts(&mut d, clip_id);
        for id in ids {
            assert_eq!(
                start_of(&after, id),
                start_of(&before[index], id),
                "rejected batch must not modify clip {clip_id}"
            );
        }
    }
}

#[test]
fn retrograde_clip_schema_exposes_clip_ids() {
    let mut d = new_dispatcher();
    let listed = call_raw(&mut d, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    let edit = tools
        .iter()
        .find(|t| t["name"] == "yeban_edit_notes")
        .expect("yeban_edit_notes tool");
    let branch = edit["inputSchema"]["properties"]["ops"]["items"]["oneOf"]
        .as_array()
        .and_then(|branches| {
            branches
                .iter()
                .find(|b| b["properties"]["kind"]["const"] == "retrogradeClip")
        })
        .expect("retrogradeClip branch");
    assert!(
        branch["properties"].get("clipIds").is_some(),
        "retrogradeClip schema missing `clipIds`: {branch}"
    );
}
