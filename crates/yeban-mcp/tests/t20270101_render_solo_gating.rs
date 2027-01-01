//! T-FIX-2020815 regression: render_master must gate non-solo MIDI tracks
//! when a solo is active, and the async path (start/status, incl. slim
//! done) must disclose the solo state like the sync receipt does.

use std::path::PathBuf;
use std::time::{Duration, Instant};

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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270101-solo-gating-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn add_note(dispatcher: &mut Dispatcher, id: &str, track_id: &str, clip: &str, pitch: u8) {
    let edit = call_json(
        dispatcher,
        id,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "create": true, "clipName": clip,
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": pitch, "startTick": 0,
                      "durationTicks": 7680, "velocity": 100 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 7680 }
        }),
    );
    assert_eq!(edit["status"], json!("success"), "edit {clip}: {edit}");
}

fn track_op(dispatcher: &mut Dispatcher, id: &str, track_id: &str, kind: &str) {
    let edit = call_json(
        dispatcher,
        id,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "autoMerge": true,
            "ops": [{ "kind": kind, "value": true }]
        }),
    );
    assert_eq!(edit["status"], json!("success"), "{kind}: {edit}");
}

fn has_solo_warning(data: &Value) -> bool {
    data["warnings"]
        .as_array()
        .is_some_and(|warnings| warnings.iter().any(|w| w["code"] == "soloStateActive"))
}

#[test]
fn render_master_gates_non_solo_midi_and_async_discloses_solo() {
    let dir = scratch_dir("main");
    let path = dir.join("proj.yeban");
    let mut dispatcher = new_dispatcher();
    let opened = call_json(
        &mut dispatcher,
        "open",
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 2 } }),
    );
    assert_eq!(opened["status"], json!("success"), "open: {opened}");
    let query = call_json(
        &mut dispatcher,
        "query",
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["data"]["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let mut track_ids: Vec<String> = query["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    track_ids.sort();
    assert_eq!(track_ids.len(), 2, "seeded tracks: {query}");
    let (solo_track, other_track) = (track_ids[0].clone(), track_ids[1].clone());
    add_note(&mut dispatcher, "note-a", &solo_track, "SoloClip", 69);
    add_note(&mut dispatcher, "note-b", &other_track, "OtherClip", 45);
    track_op(&mut dispatcher, "solo", &solo_track, "setTrackSolo");

    // Sync render with solo active: non-solo MIDI track must not sound.
    let sync = call_json(
        &mut dispatcher,
        "render-sync",
        "yeban_render_master",
        json!({ "format": "wav", "path": dir.join("sync.wav").to_string_lossy(),
                "durationSeconds": 2 }),
    );
    assert_eq!(sync["status"], json!("success"), "sync render: {sync}");
    assert!(
        has_solo_warning(&sync["data"]),
        "sync receipt must warn soloStateActive: {}",
        sync["data"]["warnings"]
    );
    let solo_sha = sync["data"]["sha256"].as_str().expect("sha").to_owned();

    // Async start/status must disclose the same solo state.
    let started = call_json(
        &mut dispatcher,
        "start",
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("async.wav").to_string_lossy(),
                "durationSeconds": 2 }),
    );
    assert_eq!(started["status"], json!("success"), "start: {started}");
    assert_eq!(
        started["data"]["soloTrackIds"],
        json!([solo_track]),
        "start receipt must disclose soloTrackIds: {}",
        started["data"]
    );
    assert!(
        has_solo_warning(&started["data"]),
        "start receipt must warn soloStateActive: {}",
        started["data"]["warnings"]
    );
    let render_id = started["data"]["renderId"]
        .as_str()
        .expect("renderId")
        .to_owned();
    let deadline = Instant::now() + Duration::from_secs(60);
    let done = loop {
        let status = call_json(
            &mut dispatcher,
            "status",
            "yeban_render_master_status",
            json!({ "renderId": render_id }),
        );
        assert_eq!(status["status"], json!("success"), "status: {status}");
        if status["data"]["state"] == "done" {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "async render did not finish: {}",
            status["data"]
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(
        done["data"]["soloTrackIds"],
        json!([solo_track]),
        "status (slim done) must disclose soloTrackIds: {}",
        done["data"]
    );
    assert!(
        has_solo_warning(&done["data"]),
        "status (slim done) must warn soloStateActive: {}",
        done["data"]["warnings"]
    );

    // Muting the non-solo track on top of solo must not change the master:
    // if the non-solo track leaked into the solo render, bytes differ.
    track_op(&mut dispatcher, "mute-other", &other_track, "setTrackMute");
    let muted = call_json(
        &mut dispatcher,
        "render-muted",
        "yeban_render_master",
        json!({ "format": "wav", "path": dir.join("muted.wav").to_string_lossy(),
                "durationSeconds": 2 }),
    );
    assert_eq!(muted["status"], json!("success"), "muted render: {muted}");
    assert_eq!(
        muted["data"]["sha256"].as_str().expect("sha"),
        solo_sha,
        "solo render must equal solo+muted-other render (non-solo track gated)"
    );
}
