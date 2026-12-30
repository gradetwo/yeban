//! T-FIX-2020699 (ISS-MYABJ09P-EE3D5B): a parent directory swapped for a
//! symlink mid-render must not silently redirect the final write. The job
//! must fail loudly with `outputParentChanged` and write nothing, while a
//! normal parent and a parent that was already a symlink at start (and did
//! not change) still render to completion.

#![cfg(unix)]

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
        "yeban-async-parent-symlink-{tag}-{}-{}",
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
        if status["state"] == json!("done") || status["state"] == json!("failed") {
            return status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "timeout waiting for render {render_id}; last status: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn async_render_parent_dir_symlink_swap_fails_loudly_without_writing() {
    let dir = scratch_dir("swap");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": dir.join("proj.yeban").to_string_lossy(), "create": true,
                "seed": { "trackCount": 1 } }),
    );

    // Repro: parent is a real directory at start, swapped for a symlink to a
    // sibling directory while the (long) render is still running.
    let parent = dir.join("out").join("s4");
    let elsewhere = dir.join("out").join("s4-elsewhere");
    std::fs::create_dir_all(&parent).expect("create parent");
    std::fs::create_dir_all(&elsewhere).expect("create elsewhere");
    let start = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": parent.join("t.wav").to_string_lossy(),
                "overwrite": true, "durationSeconds": 120, "contributions": true }),
    );
    let render_id = start["renderId"].as_str().expect("renderId").to_owned();
    std::fs::remove_dir_all(&parent).expect("remove parent mid-render");
    std::os::unix::fs::symlink(&elsewhere, &parent).expect("swap parent for symlink");

    let status = wait_terminal(&mut domain, &render_id);
    assert_eq!(
        status["state"],
        json!("failed"),
        "swapped parent must fail loudly, not silently write elsewhere: {status}"
    );
    assert_eq!(
        status["reason"]["data"]["reason"],
        json!("outputParentChanged"),
        "{status}"
    );
    assert!(
        !elsewhere.join("t.wav").exists(),
        "no file may land in the swapped-in directory"
    );

    // Contrast 1: unchanged real parent still completes and writes.
    let ok_parent = dir.join("ok");
    std::fs::create_dir_all(&ok_parent).expect("create ok parent");
    let ok_start = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": ok_parent.join("ok.wav").to_string_lossy(),
                "overwrite": true }),
    );
    let ok_id = ok_start["renderId"].as_str().expect("renderId").to_owned();
    let ok_status = wait_terminal(&mut domain, &ok_id);
    assert_eq!(ok_status["state"], json!("done"), "{ok_status}");
    assert!(ok_parent.join("ok.wav").exists());

    // Contrast 2: parent already a symlink at start and unchanged is a
    // legitimate destination; it must still complete where it pointed.
    let real = dir.join("real");
    std::fs::create_dir_all(&real).expect("create real dir");
    let link = dir.join("link");
    std::os::unix::fs::symlink(&real, &link).expect("pre-existing symlink parent");
    let link_start = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": link.join("linked.wav").to_string_lossy(),
                "overwrite": true }),
    );
    let link_id = link_start["renderId"]
        .as_str()
        .expect("renderId")
        .to_owned();
    let link_status = wait_terminal(&mut domain, &link_id);
    assert_eq!(link_status["state"], json!("done"), "{link_status}");
    assert!(real.join("linked.wav").exists());
}
