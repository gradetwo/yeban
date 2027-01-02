//! T-FIX-2021140 (ISS-MYC7G3C5-46E04B): setProjectConfig exportEnd must
//! reject over-cap endDurationSeconds/endPaddingSeconds (and fixedDuration
//! combined duration+padding) with INVALID_PARAMETER_RANGE, stateChanged:false,
//! leaving the persisted config unchanged; 3600s boundary stays valid.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn set_end(dispatcher: &mut Dispatcher, export_end: Value) -> Value {
    call_tool(
        dispatcher,
        "yeban_export_diagnostics",
        json!({ "setProjectConfig": { "exportEnd": export_end } }),
    )
}

fn read_end(dispatcher: &mut Dispatcher) -> Value {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["transport"], "limit": 10 }),
    );
    assert_eq!(q["status"], json!("success"), "query transport: {q}");
    q["data"]["projectConfig"]["exportEnd"].clone()
}

fn assert_rejected(response: &Value, label: &str, field: &str) {
    assert_eq!(response["status"], json!("error"), "{label}: {response}");
    assert_eq!(
        response["error"]["code"],
        json!("INVALID_PARAMETER_RANGE"),
        "{label}: {response}"
    );
    let data = &response["error"]["data"];
    assert_eq!(data["stateChanged"], json!(false), "{label}: {response}");
    assert_eq!(data["field"], json!(field), "{label}: {response}");
    assert_eq!(data["maxFrames"], json!(172_800_000), "{label}: {response}");
}

#[test]
fn export_end_over_cap_rejected_before_dirty_and_boundary_kept() {
    let scratch = std::env::temp_dir().join(format!(
        "yeban-2021140-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let appdata = scratch.join("appdata");
    std::fs::create_dir_all(&appdata).expect("appdata dir");
    // SAFETY: this test binary contains a single test; no other thread
    // reads the environment concurrently.
    unsafe {
        std::env::set_var("HOME", &scratch);
        std::env::set_var("USERPROFILE", &scratch);
        std::env::set_var("XDG_DATA_HOME", scratch.join("xdg"));
        std::env::set_var("APPDATA", &appdata);
    }

    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let project = scratch.join("bounds.yeban");
    let opened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "create": true, "path": project.display().to_string(), "seed": { "trackCount": 1 } }),
    );
    assert_eq!(opened["status"], json!("success"), "open: {opened}");

    let baseline = set_end(
        &mut d,
        json!({ "endMode": "fixedDuration", "endDurationSeconds": 1.0 }),
    );
    assert_eq!(baseline["status"], json!("success"), "baseline: {baseline}");
    let saved = call_tool(
        &mut d,
        "yeban_save_project",
        json!({ "path": project.display().to_string() }),
    );
    assert_eq!(saved["status"], json!("success"), "save baseline: {saved}");

    // Boundary 3600s @48kHz == 172800000 frames is valid and not rounded up.
    let boundary = set_end(
        &mut d,
        json!({ "endMode": "fixedDuration", "endDurationSeconds": 3600.0 }),
    );
    assert_eq!(
        boundary["status"],
        json!("success"),
        "3600s boundary: {boundary}"
    );
    assert_eq!(read_end(&mut d)["endDurationSeconds"], json!(3600.0));
    // Restore saved baseline before refused writes.
    let restored = set_end(
        &mut d,
        json!({ "endMode": "fixedDuration", "endDurationSeconds": 1.0 }),
    );
    assert_eq!(restored["status"], json!("success"), "restore: {restored}");
    let saved = call_tool(
        &mut d,
        "yeban_save_project",
        json!({ "path": project.display().to_string() }),
    );
    assert_eq!(saved["status"], json!("success"), "save restored: {saved}");

    let over_duration = set_end(
        &mut d,
        json!({ "endMode": "fixedDuration", "endDurationSeconds": 3600.001 }),
    );
    assert_rejected(
        &over_duration,
        "3600.001s duration",
        "exportEnd.endDurationSeconds",
    );
    let huge_duration = set_end(
        &mut d,
        json!({ "endMode": "fixedDuration", "endDurationSeconds": 1e15 }),
    );
    assert_rejected(
        &huge_duration,
        "1e15 duration",
        "exportEnd.endDurationSeconds",
    );
    let huge_padding = set_end(
        &mut d,
        json!({ "endMode": "lastNote", "endPaddingSeconds": 999_999_999_999.0 }),
    );
    assert_rejected(&huge_padding, "1e12 padding", "exportEnd.endPaddingSeconds");
    assert_eq!(
        over_duration["error"]["data"]["derivedFrames"],
        json!(172_800_048.0),
        "{over_duration}"
    );
    let combined = set_end(
        &mut d,
        json!({
            "endMode": "fixedDuration",
            "endDurationSeconds": 3599.0,
            "endPaddingSeconds": 2.0
        }),
    );
    assert_rejected(&combined, "fixed duration+padding over cap", "exportEnd");
    assert_eq!(
        combined["error"]["data"]["endDurationFrames"],
        json!(172_752_000),
        "{combined}"
    );
    assert_eq!(
        combined["error"]["data"]["endPaddingFrames"],
        json!(96_000),
        "{combined}"
    );

    let after = read_end(&mut d);
    assert_eq!(after["endMode"], json!("fixedDuration"), "{after}");
    assert_eq!(after["endDurationSeconds"], json!(1.0), "{after}");

    // Persisted file also keeps baseline config after save/close/reopen.
    let closed = call_tool(&mut d, "yeban_close_project", json!({ "saveFirst": false }));
    assert_eq!(closed["status"], json!("success"), "close: {closed}");
    let reopened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "path": project.display().to_string() }),
    );
    assert_eq!(reopened["status"], json!("success"), "reopen: {reopened}");
    let reread = read_end(&mut d);
    assert_eq!(reread["endMode"], json!("fixedDuration"), "{reread}");
    assert_eq!(reread["endDurationSeconds"], json!(1.0), "{reread}");
}
