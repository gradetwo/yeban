//! T-FIX-2020534 (ISS-MY9WKHY8-F45086): an async master render that is
//! still pending must be disclosed loudly by save, close and reopen.
//! Async renders are session-only state: they are not persisted into the
//! project file, so ending the session before `done` abandons them and a
//! fresh session cannot recover the old renderId. Save/close/open receipts
//! must say so (pendingRenders + warnings), never silently drop the task.
//! Within the same session the task stays queryable after close/reopen.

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
        "yeban-render-pending-disclosure-{tag}-{}-{}",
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

fn assert_pending_renders_disclosed(data: &Value, surface: &str, render_id: &str) {
    let pending = &data["pendingRenders"];
    assert!(
        pending["count"].as_u64().unwrap_or(0) >= 1,
        "{surface} must disclose pendingRenders.count>=1: {data}"
    );
    assert_eq!(
        pending["persisted"],
        json!(false),
        "{surface} must state pending renders are not persisted: {data}"
    );
    assert_eq!(
        pending["recoverableAfterRestart"],
        json!(false),
        "{surface} must state old renderId is not recoverable after restart: {data}"
    );
    let ids: Vec<&str> = pending["renderIds"]
        .as_array()
        .unwrap_or_else(|| panic!("{surface} must carry pendingRenders.renderIds: {data}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        ids.contains(&render_id),
        "{surface} must name pending renderId {render_id}: {data}"
    );
    let entry = pending["renders"]
        .as_array()
        .unwrap_or_else(|| panic!("{surface} must carry pendingRenders.renders: {data}"))
        .iter()
        .find(|r| r["renderId"] == json!(render_id))
        .unwrap_or_else(|| panic!("{surface} renders must include {render_id}: {data}"));
    assert_eq!(entry["state"], json!("rendering"), "{surface}: {data}");
    assert!(
        entry["outputPath"].as_str().is_some_and(|p| !p.is_empty()),
        "{surface} must disclose outputPath: {data}"
    );
    let warning = data["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("{surface} must carry warnings array: {data}"))
        .iter()
        .find(|w| w["kind"] == json!("pendingRenders"))
        .unwrap_or_else(|| panic!("{surface} must carry pendingRenders warning: {data}"));
    assert!(
        warning["count"].as_u64().unwrap_or(0) >= 1,
        "{surface}: {data}"
    );
    let message = warning["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("yeban_render_master_status"),
        "{surface} warning must tell how to wait/check: {data}"
    );
}

#[test]
fn save_close_reopen_disclose_pending_async_render() {
    let dir = scratch_dir("pending");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    // Reopen/open always explains the session-only render semantics, even
    // with nothing pending, so a fresh session is not silent about it.
    assert_eq!(
        opened["pendingRenders"]["count"],
        json!(0),
        "open must disclose pendingRenders count: {opened}"
    );
    assert_eq!(
        opened["pendingRenders"]["persisted"],
        json!(false),
        "{opened}"
    );

    // Long-running render occupies the single slot; a second one queues.
    // Both are pending when save/close/reopen happen immediately after.
    let first = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("pending-first.wav").to_string_lossy(),
                "durationSeconds": 120, "threads": 1 }),
    );
    let first_id = first["renderId"].as_str().expect("renderId").to_owned();
    let second = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("pending-second.wav").to_string_lossy() }),
    );
    let second_id = second["renderId"].as_str().expect("renderId").to_owned();
    assert_eq!(second["phase"], json!("queued"), "{second}");

    let saved = run_tool(&mut domain, "yeban_save_project", json!({}));
    assert_pending_renders_disclosed(&saved, "save", &second_id);

    let closed = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": true }),
    );
    assert_eq!(closed["closed"], json!(true), "{closed}");
    assert_pending_renders_disclosed(&closed, "close", &second_id);

    // Same session reopen: still pending and disclosed, and the old
    // renderId remains queryable (not ENTITY_NOT_FOUND).
    let reopened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    assert_pending_renders_disclosed(&reopened, "reopen", &second_id);
    let status = run_tool(
        &mut domain,
        "yeban_render_master_status",
        json!({ "renderId": second_id }),
    );
    assert_eq!(status["state"], json!("rendering"), "{status}");

    // Cleanup: cancel the queued render, wait for the running one.
    let cancelled = run_tool(
        &mut domain,
        "yeban_render_master_cancel",
        json!({ "renderId": second_id }),
    );
    assert_eq!(cancelled["state"], json!("cancelled"), "{cancelled}");
    let started = Instant::now();
    loop {
        let status = run_tool(
            &mut domain,
            "yeban_render_master_status",
            json!({ "renderId": first_id }),
        );
        if status["state"] == json!("done") || status["state"] == json!("failed") {
            assert_eq!(status["state"], json!("done"), "first render: {status}");
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(180),
            "timeout waiting for first render; last status: {status}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // Clean control: nothing pending, close reports count 0 and no warning.
    let closed_clean = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": true }),
    );
    assert_eq!(
        closed_clean["pendingRenders"]["count"],
        json!(0),
        "{closed_clean}"
    );
    if let Some(warnings) = closed_clean["warnings"].as_array() {
        assert!(
            warnings
                .iter()
                .all(|w| w["kind"] != json!("pendingRenders")),
            "clean close must not warn pendingRenders: {closed_clean}"
        );
    }
}
