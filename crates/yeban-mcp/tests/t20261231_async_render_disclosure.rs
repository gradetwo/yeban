//! T-FIX-2020566: async render status/progress/staleness disclosure.
//!
//! Covers ISS-MY9ZCSCW-F5E61E (range tail fade), ISS-MY9ZCRDH-4963DE
//! (same-path async overwrite race), ISS-MY9X1QCN-1A0AD4 (done progress
//! 0/0), ISS-MY9X1PK1-4DFF84 (cancelled reason.code), ISS-MY9VVLZ8-100311
//! (done output file check), ISS-MY9VVLB4-D8F623 (project changed during
//! render), ISS-MY9VRJI7-84A508 (start queue receipt). Progress 100%
//! cap (ISS-MY9VRIRY-9624B8) and structuredContent facts
//! (ISS-MY9T57VT-676B4A) are unit-tested in render_task/dispatch.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20261231-async-disclosure-{tag}-{}-{}",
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

fn wait_terminal(domain: &mut Domain, render_id: &str) -> Value {
    let started = Instant::now();
    loop {
        let status = run_tool(
            domain,
            "yeban_render_master_status",
            json!({ "renderId": render_id, "includeResult": true }),
        );
        if status["state"] != json!("rendering") {
            return status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "timeout waiting for render {render_id}; last status: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn async_render_disclosure_queue_conflict_stale_output_and_cancel() {
    let dir = scratch_dir("main");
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
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "create": true, "clipName": "LeadClip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 69, "startTick": 0,
                      "durationTicks": 7680, "velocity": 100 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 7680 }
        }),
    );

    // Range render discloses the end tail fade (ISS-MY9ZCSCW-F5E61E).
    let range = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "wav", "path": dir.join("range.wav").to_string_lossy(),
                "startTick": 0, "endTick": 1920 }),
    );
    let tail_fade = &range["renderRange"]["tailFade"];
    assert_eq!(tail_fade["applied"], json!(true), "range tailFade: {range}");
    assert!(
        tail_fade["frames"].as_u64().unwrap_or(0) > 0,
        "range tailFade frames: {range}"
    );

    // Long async render: start receipt queue must agree with phase=master
    // (ISS-MY9VRJI7-84A508).
    let out_a = dir.join("a.wav");
    let start_a = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": out_a.to_string_lossy(),
                "durationSeconds": 60, "threads": 1, "overwrite": false }),
    );
    assert_eq!(start_a["phase"], json!("master"), "start A: {start_a}");
    assert_eq!(
        start_a["queue"]["running"],
        json!(1),
        "start A queue: {start_a}"
    );
    assert_eq!(
        start_a["queue"]["queued"],
        json!(0),
        "start A queue: {start_a}"
    );
    assert_eq!(
        start_a["queue"]["position"],
        Value::Null,
        "start A queue: {start_a}"
    );
    let id_a = start_a["renderId"].as_str().expect("renderId A").to_owned();

    // Same output path while A is in flight: loud reject at start, even
    // with overwrite:false (ISS-MY9ZCRDH-4963DE).
    let conflict = run_result(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": out_a.to_string_lossy(),
                "durationSeconds": 30, "threads": 1, "overwrite": false }),
    );
    assert_eq!(
        conflict["status"],
        json!("error"),
        "same-path start: {conflict}"
    );
    let conflict_text = conflict.to_string();
    assert!(
        conflict_text.contains("renderOutputPathInUse"),
        "same-path start must name renderOutputPathInUse: {conflict}"
    );

    // Queued render B on another path, then cancel it: reason.code must
    // be RENDER_CANCELLED, not RENDER_FAILED (ISS-MY9X1PK1-4DFF84).
    let start_b = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("b.wav").to_string_lossy(),
                "durationSeconds": 4, "overwrite": true }),
    );
    let id_b = start_b["renderId"].as_str().expect("renderId B").to_owned();
    let cancelled = run_tool(
        &mut domain,
        "yeban_render_master_cancel",
        json!({ "renderId": id_b }),
    );
    assert_eq!(
        cancelled["cancelledSnapshot"]["reason"]["code"],
        json!("RENDER_CANCELLED"),
        "cancelled snapshot: {cancelled}"
    );

    // Edit the project while A renders: done must disclose staleness
    // (ISS-MY9VVLB4-D8F623), real progress frames (ISS-MY9X1QCN-1A0AD4)
    // and a matching output file check (ISS-MY9VVLZ8-100311).
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "create": true, "clipName": "SecondClip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 72, "startTick": 0,
                      "durationTicks": 480, "velocity": 90 } }],
            "placement": { "kind": "add", "startTick": 7680, "durationTicks": 960 }
        }),
    );
    let done_a = wait_terminal(&mut domain, &id_a);
    assert_eq!(done_a["state"], json!("done"), "A terminal: {done_a}");
    assert_eq!(
        done_a["projectChangedDuringRender"],
        json!(true),
        "A staleness disclosure: {done_a}"
    );
    let total = done_a["progress"]["totalFrames"].as_u64().unwrap_or(0);
    assert!(total > 0, "A progress totalFrames: {done_a}");
    assert_eq!(
        done_a["progress"]["doneFrames"].as_u64().unwrap_or(0),
        total,
        "A progress doneFrames: {done_a}"
    );
    assert_eq!(
        done_a["outputFileMatchesReceipt"],
        json!(true),
        "A output file check: {done_a}"
    );
    assert_eq!(
        done_a["outputFile"]["exists"],
        json!(true),
        "A outputFile: {done_a}"
    );
    assert_eq!(
        done_a["outputFile"]["sha256Matches"],
        json!(true),
        "A outputFile sha: {done_a}"
    );

    // Delete the output: status must no longer present done+sha as if
    // the file were present and matching.
    std::fs::remove_file(&out_a).expect("delete rendered output");
    let after_delete = run_tool(
        &mut domain,
        "yeban_render_master_status",
        json!({ "renderId": id_a }),
    );
    assert_eq!(
        after_delete["state"],
        json!("done"),
        "after delete: {after_delete}"
    );
    assert_eq!(
        after_delete["outputFile"]["exists"],
        json!(false),
        "after delete outputFile: {after_delete}"
    );
    assert_eq!(
        after_delete["outputFileMatchesReceipt"],
        json!(false),
        "after delete matches: {after_delete}"
    );
}

#[test]
fn t2020582_async_render_progress_timestamps_and_cached_done_frames() {
    let dir = scratch_dir("t20582");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    domain.set_wall_clock();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
    );
    let out = dir.join("first.wav");
    let start = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": out.to_string_lossy(),
                "durationSeconds": 8, "threads": 1, "overwrite": false }),
    );
    let id = start["renderId"].as_str().expect("renderId").to_owned();
    let status = run_tool(
        &mut domain,
        "yeban_render_master_status",
        json!({ "renderId": id }),
    );
    let started_at = status["startedAtMs"].as_u64().expect("startedAtMs");
    assert!(
        started_at > 1_600_000_000_000,
        "startedAtMs must be real wall clock: {status}"
    );
    std::thread::sleep(Duration::from_millis(80));
    let mid = run_tool(
        &mut domain,
        "yeban_render_master_status",
        json!({ "renderId": id }),
    );
    if mid["state"] == json!("rendering") {
        let elapsed = mid["updatedAtMs"].as_u64().unwrap() - started_at;
        assert!(
            elapsed >= 20,
            "rendering updatedAtMs must track wall clock, got {elapsed}ms: {mid}"
        );
    }
    let done = wait_terminal(&mut domain, &id);
    assert_eq!(done["state"], json!("done"), "done status: {done}");
    let result_frames = done["result"]["frames"].as_u64().expect("result frames");
    assert!(result_frames > 0, "result frames: {done}");
    assert_eq!(
        done["progress"]["totalFrames"],
        json!(result_frames),
        "progress totalFrames must match result.frames: {done}"
    );
    assert_eq!(
        done["progress"]["doneFrames"],
        json!(result_frames),
        "progress doneFrames must match result.frames: {done}"
    );
    assert_eq!(done["progress"]["percent"], json!(100.0), "{done}");
    let history = done["phaseHistory"].as_array().expect("phaseHistory");
    assert_eq!(
        history.last().expect("last phase")["atMs"],
        done["updatedAtMs"],
        "phaseHistory and updatedAtMs must agree: {done}"
    );
    let done_elapsed = done["updatedAtMs"].as_u64().unwrap() - started_at;
    assert!(
        done_elapsed >= 60,
        "done timestamps must track wall clock, got {done_elapsed}ms: {done}"
    );

    // Second identical render hits the in-process master PCM cache (no
    // progress callbacks): done progress must still report real frames.
    let out2 = dir.join("second.wav");
    let start2 = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": out2.to_string_lossy(),
                "durationSeconds": 8, "threads": 1, "overwrite": false }),
    );
    let id2 = start2["renderId"].as_str().expect("renderId2").to_owned();
    let done2 = wait_terminal(&mut domain, &id2);
    assert_eq!(done2["state"], json!("done"), "cached done status: {done2}");
    let cached_frames = done2["result"]["frames"].as_u64().expect("cached frames");
    assert_eq!(
        cached_frames, result_frames,
        "cached result frames: {done2}"
    );
    assert_eq!(
        done2["progress"]["totalFrames"],
        json!(cached_frames),
        "cached totalFrames: {done2}"
    );
    assert_eq!(
        done2["progress"]["doneFrames"],
        json!(cached_frames),
        "cached doneFrames: {done2}"
    );
    assert_eq!(done2["progress"]["percent"], json!(100.0), "{done2}");
}
