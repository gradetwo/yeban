//! T-FIX-2020657 (ISS-MYA75F3N-5FA926): closing a project while an async
//! master render is in flight must never be silent about the render that
//! keeps writing its output file after close. The real close receipt
//! already discloses `pendingRenders` (T-FIX-2020534); the dryRun close
//! preview must disclose the same facts so a caller previewing the close
//! sees the in-flight renderId/outputPath before deciding.

use std::path::PathBuf;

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
        "yeban-close-dryrun-pending-render-{tag}-{}-{}",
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
fn close_dryrun_preview_discloses_pending_async_render() {
    let dir = scratch_dir("dryrun");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );

    // Clean control: preview with nothing pending reports count 0.
    let clean = domain::preview(
        &domain,
        &call("yeban_close_project", json!({ "saveFirst": false })),
    )
    .expect("preview close");
    assert_eq!(
        clean["pendingRenders"]["count"],
        json!(0),
        "clean close preview must carry pendingRenders count 0: {clean}"
    );

    // Long-running render occupies the single slot; a second one queues.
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

    // The dryRun preview must name the in-flight renders and warn, exactly
    // like the real close receipt; it must not close anything.
    let preview = domain::preview(
        &domain,
        &call("yeban_close_project", json!({ "saveFirst": false })),
    )
    .expect("preview close with pending render");
    let pending = &preview["pendingRenders"];
    assert!(
        pending["count"].as_u64().unwrap_or(0) >= 1,
        "close preview must disclose pendingRenders.count>=1: {preview}"
    );
    let ids: Vec<&str> = pending["renderIds"]
        .as_array()
        .unwrap_or_else(|| panic!("close preview must carry renderIds: {preview}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        ids.contains(&second_id.as_str()),
        "close preview must name queued renderId {second_id}: {preview}"
    );
    let entry = pending["renders"]
        .as_array()
        .unwrap_or_else(|| panic!("close preview must carry renders: {preview}"))
        .iter()
        .find(|r| r["renderId"] == json!(second_id))
        .unwrap_or_else(|| panic!("close preview renders must include {second_id}: {preview}"));
    assert!(
        entry["outputPath"].as_str().is_some_and(|p| !p.is_empty()),
        "close preview must disclose outputPath: {preview}"
    );
    let warning = preview["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("close preview must carry warnings: {preview}"))
        .iter()
        .find(|w| w["kind"] == json!("pendingRenders"))
        .unwrap_or_else(|| panic!("close preview must warn pendingRenders: {preview}"));
    let message = warning["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("yeban_render_master_cancel"),
        "close preview warning must tell how to cancel: {preview}"
    );

    // Preview did not close: the project is still open and queryable.
    let status = run_tool(
        &mut domain,
        "yeban_render_master_status",
        json!({ "renderId": second_id }),
    );
    assert_eq!(status["state"], json!("rendering"), "{status}");

    // Cleanup: cancel both the queued and the running render.
    for render_id in [&second_id, &first_id] {
        let cancelled = run_tool(
            &mut domain,
            "yeban_render_master_cancel",
            json!({ "renderId": render_id }),
        );
        assert_eq!(cancelled["state"], json!("cancelled"), "{cancelled}");
    }
}
