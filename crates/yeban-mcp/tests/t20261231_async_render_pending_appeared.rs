//! ISS-MYA9HZ44-E4A503: a pending proposal created after an async render
//! starts must be disclosed by `yeban_render_master_status` (done included),
//! not hidden behind the start-time capture (`pendingProposals=null` while
//! `yeban_list_proposals` reports openCount=1).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-async-pending-appeared-{tag}-{}-{}",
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

fn wait_done(domain: &mut Domain, render_id: &str) -> Value {
    let started = Instant::now();
    loop {
        let status = run_tool(
            domain,
            "yeban_render_master_status",
            json!({ "renderId": render_id, "includeResult": true }),
        );
        if status["state"] == json!("done") || status["state"] == json!("failed") {
            assert_eq!(status["state"], json!("done"), "render failed: {status}");
            return status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "timeout waiting for render {render_id}; last status: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn assert_pending(data: &Value, surface: &str, count: u64, at_start: u64) {
    assert_eq!(
        data["pendingProposals"]["count"],
        json!(count),
        "{surface} must disclose pendingProposals.count={count}: {data}"
    );
    assert_eq!(
        data["pendingProposals"]["countAtRenderStart"],
        json!(at_start),
        "{surface} must disclose countAtRenderStart={at_start}: {data}"
    );
    assert_eq!(
        data["pendingProposals"]["appearedAfterRenderStart"],
        json!(true),
        "{surface} must flag proposals that appeared after render start: {data}"
    );
    let warning = data["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("{surface} must carry warnings array: {data}"))
        .iter()
        .find(|w| w["kind"] == json!("pendingProposals"))
        .unwrap_or_else(|| panic!("{surface} must carry pendingProposals warning: {data}"));
    assert_eq!(warning["count"], json!(count), "{surface}: {data}");
}

#[test]
fn async_render_status_discloses_pending_created_after_start() {
    let dir = scratch_dir("appeared");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let track_id = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("seeded track")
        .clone();
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "create": true, "clipName": "LeadClip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 69, "startTick": 0,
                      "durationTicks": 480, "velocity": 100 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();

    // No pending at start; one appears while the render runs (or just after
    // it finishes — either way it is not in the render and must be told).
    let start = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("cross.wav").to_string_lossy() }),
    );
    assert!(
        start.get("pendingProposals").is_none(),
        "start with no pending must not report pendingProposals: {start}"
    );
    let render_id = start["renderId"].as_str().expect("renderId").to_owned();
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "clipId": clip_id, "autoMerge": false,
            "ops": [{ "kind": "setClipName", "clipId": clip_id, "name": "PendingName" }]
        }),
    );
    let status = wait_done(&mut domain, &render_id);
    assert_pending(&status, "done status", 1, 0);
    assert_pending(&status["result"], "done result", 1, 0);

    // One pending at start, a second appears after start: status must report
    // the current count (2), not only the start-time capture (1).
    let start2 = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("cross2.wav").to_string_lossy() }),
    );
    assert_eq!(
        start2["pendingProposals"]["count"],
        json!(1),
        "second start must disclose the one pending at start: {start2}"
    );
    let render_id2 = start2["renderId"].as_str().expect("renderId").to_owned();
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "clipId": clip_id, "autoMerge": false,
            "ops": [{ "kind": "setClipName", "clipId": clip_id, "name": "PendingName2" }]
        }),
    );
    let status2 = wait_done(&mut domain, &render_id2);
    assert_pending(&status2, "second done status", 2, 1);
    assert_pending(&status2["result"], "second done result", 2, 1);
}
