//! T-FIX-2021090 / ISS-MYC132Z8-079C3B：render_master_cancel 在 finalizing 阶段
//! 返回 cancelled 前必须等后台 worker 收尾并释放唯一渲染槽位，立即重提不应排队。
//!
//! 红对照（基线 adba7dbc4）：cancel 立即返回但 queue.running 仍为 1，紧接着的新 render
//! 以 phase=queued 排在已取消任务后。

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
        "yeban-t20270102-finalizing-cancel-{tag}-{}",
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
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn finalizing_cancel_releases_slot_before_returning_and_next_render_starts_master() {
    let dir = scratch_dir("finalizing");
    let project_path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": project_path.to_string_lossy(),
            "create": true,
            "seed": {
                "trackCount": 3,
                "notes": [
                    {"pitch": 60, "startTick": 0, "durationTicks": 480},
                    {"pitch": 64, "startTick": 480, "durationTicks": 480},
                    {"pitch": 67, "startTick": 960, "durationTicks": 480}
                ]
            }
        }),
    );

    let output = dir.join("stall.wav");
    let started = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "path": output.to_string_lossy(),
            "durationSeconds": 120,
            "threads": 1,
            "overwrite": true
        }),
    );
    let render_id = started["renderId"].as_str().expect("renderId").to_owned();
    let finalizing = wait_status(&mut domain, &render_id, Duration::from_secs(60), |status| {
        status["state"] == json!("rendering")
            && status["phase"] == json!("master")
            && status["progress"]["finalizing"] == json!(true)
    });
    assert_eq!(
        finalizing["progress"]["doneFrames"], finalizing["progress"]["totalFrames"],
        "finalizing must be reported after all frames are rendered: {finalizing}"
    );
    assert_eq!(finalizing["queue"]["running"], json!(1), "{finalizing}");

    let cancel_started = Instant::now();
    let cancelled = run_tool(
        &mut domain,
        "yeban_render_master_cancel",
        json!({ "renderId": render_id }),
    );
    let cancel_elapsed = cancel_started.elapsed();
    assert_eq!(cancelled["state"], json!("cancelled"), "{cancelled}");
    assert_eq!(cancelled["phase"], json!("cancelled"), "{cancelled}");
    assert_eq!(cancelled["cancelled"], json!(true), "{cancelled}");
    assert_eq!(cancelled["wasRunning"], json!(true), "{cancelled}");
    assert_eq!(cancelled["fileWritten"], json!(false), "{cancelled}");
    assert_eq!(
        cancelled["queue"]["running"],
        json!(0),
        "cancel success must not return while the cancelled task still occupies the slot: {cancelled}"
    );

    let after = run_tool(
        &mut domain,
        "yeban_render_master_status",
        json!({ "renderId": render_id }),
    );
    assert_eq!(after["state"], json!("cancelled"), "{after}");
    assert_eq!(after["phase"], json!("cancelled"), "{after}");
    assert_eq!(
        after["queue"]["running"],
        json!(0),
        "status and queue must agree immediately after cancel returns: {after}"
    );
    assert!(
        !output.exists(),
        "cancelled render must not publish output file"
    );

    // 立即重提：旧任务槽位已释放，新任务必须直接 phase=master 而不是 queued。
    let next_started = Instant::now();
    let next = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "path": output.to_string_lossy(),
            "durationSeconds": 0.5,
            "threads": 1,
            "overwrite": false
        }),
    );
    let next_id = next["renderId"].as_str().expect("next renderId").to_owned();
    assert_eq!(
        next["phase"],
        json!("master"),
        "immediate resubmit must enter master, not queue behind a cancelled task: {next}"
    );
    assert_eq!(next["queue"]["running"], json!(1), "{next}");
    assert_eq!(next["queue"]["queued"], json!(0), "{next}");
    let done = wait_status(&mut domain, &next_id, Duration::from_secs(30), |status| {
        status["state"] == json!("done")
    });
    let next_elapsed = next_started.elapsed();
    eprintln!(
        "finalizing_cancel_ms={} next_render_done_ms={} cancel_queue_running={} next_phase={} done_phase={}",
        cancel_elapsed.as_millis(),
        next_elapsed.as_millis(),
        cancelled["queue"]["running"],
        next["phase"],
        done["phase"]
    );
    assert_eq!(done["state"], json!("done"), "{done}");
    assert!(output.is_file(), "new render must publish output");
    assert!(
        next_elapsed < Duration::from_millis(700),
        "new 0.5s render queued unnecessarily; elapsed={next_elapsed:?}, cancel_wait={cancel_elapsed:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
