//! T-FIX-2020813 probe/regression: async render receipt field consistency.
//! - terminal progress must not be 0/0 when frames were rendered;
//! - with warnings present, content + structuredContent must carry renderId.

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
        "yeban-t20270101-async-receipt-{tag}-{}-{}",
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

#[test]
fn async_render_receipt_fields_with_warnings() {
    let dir = scratch_dir("main");
    let path = dir.join("proj.yeban");
    let mut dispatcher = new_dispatcher();
    let opened = call_json(
        &mut dispatcher,
        "open",
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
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
    let track_id = query["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("seeded track")
        .clone();
    let edit = call_json(
        &mut dispatcher,
        "edit",
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "create": true, "clipName": "LeadClip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 69, "startTick": 0,
                      "durationTicks": 7680, "velocity": 100 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 7680 }
        }),
    );
    assert_eq!(edit["status"], json!("success"), "edit: {edit}");
    // Pending proposal (no autoMerge) so render receipts carry warnings.
    let proposal = call_json(
        &mut dispatcher,
        "proposal",
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "clipName": "LeadClip",
            "ops": [{ "kind": "add", "note": { "pitch": 71, "startTick": 7680,
                      "durationTicks": 1920, "velocity": 90 } }]
        }),
    );
    assert_eq!(proposal["status"], json!("success"), "proposal: {proposal}");

    // threads far above cap => threadsClamped warning on the start receipt.
    let started = call_json(
        &mut dispatcher,
        "start",
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("out.wav").to_string_lossy(),
                "durationSeconds": 2, "threads": 2_147_483_647_u64 }),
    );
    assert_eq!(started["status"], json!("success"), "start: {started}");
    println!("START structuredContent={}", started["structuredContent"]);
    println!("START content={}", started["content"][0]["text"]);
    println!("START data.warnings={}", started["data"]["warnings"]);
    let render_id = started["data"]["renderId"]
        .as_str()
        .expect("renderId in data")
        .to_owned();
    assert_eq!(
        started["structuredContent"]["renderId"],
        json!(render_id),
        "start structuredContent must carry renderId even with warnings: {started}"
    );
    let start_text = started["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        start_text.contains(&render_id),
        "start content must carry renderId even with warnings: {start_text}"
    );

    let deadline = Instant::now() + Duration::from_secs(120);
    let done = loop {
        let status = call_json(
            &mut dispatcher,
            "status",
            "yeban_render_master_status",
            json!({ "renderId": render_id }),
        );
        assert_eq!(status["status"], json!("success"), "status: {status}");
        if status["data"]["state"] != json!("rendering") {
            break status;
        }
        assert!(Instant::now() < deadline, "timeout: {status}");
        std::thread::sleep(Duration::from_millis(10));
    };
    println!("DONE structuredContent={}", done["structuredContent"]);
    println!("DONE content={}", done["content"][0]["text"]);
    println!("DONE progress={}", done["data"]["progress"]);
    println!("DONE data.warnings={}", done["data"]["warnings"]);
    assert_eq!(done["data"]["state"], json!("done"), "done: {done}");
    let progress = &done["data"]["progress"];
    assert!(
        progress["totalFrames"].as_u64().unwrap_or(0) > 0,
        "terminal progress totalFrames must not be 0: {progress}"
    );
    assert_eq!(
        progress["doneFrames"], progress["totalFrames"],
        "terminal progress doneFrames must equal totalFrames: {progress}"
    );
    assert_eq!(
        done["structuredContent"]["renderId"],
        json!(render_id),
        "done structuredContent must carry renderId even with warnings: {done}"
    );
    let done_text = done["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        done_text.contains(&render_id),
        "done content must carry renderId even with warnings: {done_text}"
    );
    // Done structuredContent must keep result path/sha256/bytes even when
    // warnings + pending proposals compete for the summary fact cap.
    for key in ["path", "sha256", "bytes"] {
        assert!(
            !done["structuredContent"][key].is_null(),
            "done structuredContent must carry {key} even with warnings: {done}"
        );
    }

    // Queued-cancel terminal progress must not be 0/0 when the requested
    // duration is explicit: occupy the single render slot, queue a second
    // render, cancel it while queued.
    let long = call_json(
        &mut dispatcher,
        "start-long",
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("long.wav").to_string_lossy(),
                "durationSeconds": 120, "threads": 1 }),
    );
    assert_eq!(long["status"], json!("success"), "long: {long}");
    let long_id = long["data"]["renderId"]
        .as_str()
        .expect("long id")
        .to_owned();
    let queued = call_json(
        &mut dispatcher,
        "start-queued",
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("queued.wav").to_string_lossy(),
                "durationSeconds": 2, "threads": 1 }),
    );
    assert_eq!(queued["status"], json!("success"), "queued: {queued}");
    let queued_id = queued["data"]["renderId"]
        .as_str()
        .expect("queued id")
        .to_owned();
    let cancelled = call_json(
        &mut dispatcher,
        "cancel-queued",
        "yeban_render_master_cancel",
        json!({ "renderId": queued_id }),
    );
    assert_eq!(cancelled["status"], json!("success"), "cancel: {cancelled}");
    let status = call_json(
        &mut dispatcher,
        "status-queued",
        "yeban_render_master_status",
        json!({ "renderId": queued_id }),
    );
    println!("CANCELLED progress={}", status["data"]["progress"]);
    println!(
        "CANCELLED structuredContent={}",
        status["structuredContent"]
    );
    assert_eq!(
        status["data"]["state"],
        json!("cancelled"),
        "status: {status}"
    );
    assert!(
        status["data"]["progress"]["totalFrames"]
            .as_u64()
            .unwrap_or(0)
            > 0,
        "cancelled terminal progress must not be 0/0 with explicit duration: {status}"
    );
    assert_eq!(
        status["structuredContent"]["renderId"],
        json!(queued_id),
        "cancelled structuredContent must carry renderId: {status}"
    );
    let _ = call_json(
        &mut dispatcher,
        "cancel-long",
        "yeban_render_master_cancel",
        json!({ "renderId": long_id }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}
