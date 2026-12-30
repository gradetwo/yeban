//! T-FIX-2020531: `yeban_render_master_cancel` 必须能取消正在运行（phase=master）
//! 的异步母带渲染：进入 `cancelled` 终态、停止后台 worker、不发布输出文件/清理临时文件。
//!
//! 红对照（修复前）：运行中 cancel 返回 CONFLICT `renderCancelOnlyQueued`。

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
        "yeban-t20261231-running-cancel-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn wait_status(
    domain: &mut Domain,
    render_id: &str,
    timeout: Duration,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let started = Instant::now();
    loop {
        let status = run_tool(
            domain,
            "yeban_render_master_status",
            json!({ "renderId": render_id }),
        );
        if predicate(&status) {
            return status;
        }
        assert!(
            started.elapsed() < timeout,
            "timeout waiting for render {render_id}; last status: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn running_render_cancel_becomes_cancelled_and_writes_no_file() {
    let dir = scratch_dir("master");
    let project_path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": project_path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );

    let output = dir.join("long-running.wav");
    let started = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "path": output.to_string_lossy(),
            "durationSeconds": 600,
            "threads": 1,
            "overwrite": true
        }),
    );
    let render_id = started["renderId"].as_str().expect("renderId").to_owned();
    assert_eq!(started["state"], json!("rendering"), "{started}");

    let running = wait_status(&mut domain, &render_id, Duration::from_secs(20), |status| {
        status["phase"] == json!("master") && status["state"] == json!("rendering")
    });
    assert_eq!(running["state"], json!("rendering"), "{running}");

    let cancelled = run_tool(
        &mut domain,
        "yeban_render_master_cancel",
        json!({ "renderId": render_id }),
    );
    assert_eq!(cancelled["renderId"], json!(render_id), "{cancelled}");
    assert_eq!(cancelled["state"], json!("cancelled"), "{cancelled}");
    assert_eq!(cancelled["phase"], json!("cancelled"), "{cancelled}");
    assert_eq!(cancelled["cancelled"], json!(true), "{cancelled}");
    assert_eq!(cancelled["wasQueued"], json!(false), "{cancelled}");
    assert_eq!(cancelled["wasRunning"], json!(true), "{cancelled}");
    assert_eq!(cancelled["fileWritten"], json!(false), "{cancelled}");
    assert_eq!(cancelled["phaseBefore"], json!("master"), "{cancelled}");

    let after = run_tool(
        &mut domain,
        "yeban_render_master_status",
        json!({ "renderId": render_id }),
    );
    assert_eq!(after["state"], json!("cancelled"), "{after}");
    assert_eq!(after["phase"], json!("cancelled"), "{after}");
    assert_eq!(
        after["reason"]["data"]["reason"],
        json!("renderCancelled"),
        "{after}"
    );
    assert_eq!(
        after["reason"]["data"]["fileWritten"],
        json!(false),
        "{after}"
    );
    assert_eq!(
        after["reason"]["data"]["wasQueued"],
        json!(false),
        "{after}"
    );
    assert!(after.get("result").is_none(), "{after}");

    // 后台 worker 必须收手并释放运行位；取消后的长渲染不能继续跑完。
    let stopped = wait_status(&mut domain, &render_id, Duration::from_secs(20), |status| {
        status["queue"]["running"] == json!(0)
    });
    assert_eq!(stopped["queue"]["running"], json!(0), "{stopped}");
    assert!(
        !output.exists(),
        "cancelled running render must not publish its output file: {}",
        output.display()
    );
    let leftovers: Vec<String> = std::fs::read_dir(&dir)
        .expect("read scratch dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "proj.yeban" && !name.ends_with(".lock"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "cancelled running render must leave no output/temp files, found: {leftovers:?}"
    );

    let cancel_again = run_result(
        &mut domain,
        "yeban_render_master_cancel",
        json!({ "renderId": render_id }),
    );
    assert_eq!(cancel_again["status"], json!("error"), "{cancel_again}");
    assert_eq!(cancel_again["error"]["code"], json!("CONFLICT"));
    assert_eq!(
        cancel_again["error"]["data"]["reason"],
        json!("renderAlreadyTerminal"),
        "{cancel_again}"
    );
}
