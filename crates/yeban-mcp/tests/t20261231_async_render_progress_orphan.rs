//! T-FIX-2020672: ISS-MYA9EVT1-BC0EEE (async render progress.percent
//! pinned near 100 for most of the wall time during the contributions
//! phase) and ISS-MYA9EF17-9A669A (an orphaned async render closed
//! mid-render silently overwrites a newer sync render at the same path,
//! so the sync receipt sha diverges from disk).
//!
//! Progress must reflect total work (master + contribution renders).
//! The final publish must re-check the target identity captured at
//! start: a file created or changed after the start must not be
//! clobbered by the stale overwrite grant; the job fails loudly
//! instead. An unchanged pre-existing target still overwrites normally.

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
        "yeban-t20261231-progress-orphan-{tag}-{}-{}",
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
            started.elapsed() < Duration::from_secs(300),
            "timeout waiting for render {render_id}; last status: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn open_sample(domain: &mut Domain) {
    let _ = run_tool(domain, "yeban_open_project", json!({ "sample": "default" }));
}

#[test]
fn contributions_phase_progress_reflects_total_work() {
    let dir = scratch_dir("progress");
    let mut domain = Domain::new();
    open_sample(&mut domain);
    let started = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("progress.wav").to_string_lossy(),
                "durationSeconds": 120, "contributions": true, "overwrite": true,
                "threads": 1 }),
    );
    let render_id = started["renderId"].as_str().expect("renderId").to_owned();
    let extra = started["contributions"]["extraRenders"]
        .as_u64()
        .expect("extraRenders");
    assert!(
        extra >= 2,
        "sample must plan contribution renders: {started}"
    );

    // Poll until the contributions phase, then progress.percent must be
    // bounded by (1 master + completed extras) / (1 + extra) of total
    // work, not pinned near 100 while most renders remain.
    let deadline = Instant::now() + Duration::from_secs(120);
    let observed = loop {
        let status = run_tool(
            &mut domain,
            "yeban_render_master_status",
            json!({ "renderId": render_id }),
        );
        if status["phase"] == json!("contributions") {
            break status;
        }
        assert!(
            status["state"] == json!("rendering") && Instant::now() < deadline,
            "never observed contributions phase: {status}"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    let completed = observed["contributions"]["extraRendersCompleted"]
        .as_u64()
        .unwrap_or(0);
    let percent = observed["progress"]["percent"]
        .as_f64()
        .expect("progress.percent");
    let bound = (1 + completed) as f64 / (1 + extra) as f64 * 100.0;
    assert!(
        percent <= bound + 0.001,
        "percent {percent} exceeds total-work bound {bound} \
         (completed {completed}/{extra}): {observed}"
    );
    assert_eq!(
        observed["progress"]["scope"],
        json!("masterPlusContributions"),
        "progress must label its scope: {observed}"
    );

    let cancelled = run_tool(
        &mut domain,
        "yeban_render_master_cancel",
        json!({ "renderId": render_id }),
    );
    assert_eq!(cancelled["state"], json!("cancelled"), "{cancelled}");
}

#[test]
fn orphaned_async_render_does_not_clobber_newer_sync_render() {
    let dir = scratch_dir("orphan");
    let out = dir.join("orphan.wav");
    let mut domain = Domain::new();
    open_sample(&mut domain);
    let started = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": out.to_string_lossy(),
                "durationSeconds": 120, "contributions": true, "overwrite": true,
                "threads": 1 }),
    );
    let render_id = started["renderId"].as_str().expect("renderId").to_owned();

    let closed = run_tool(&mut domain, "yeban_close_project", json!({}));
    assert_eq!(closed["closed"], json!(true), "{closed}");
    open_sample(&mut domain);
    let sync = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "wav", "path": out.to_string_lossy(),
                "startTick": 0, "endTick": 960 }),
    );
    let sync_bytes = std::fs::read(&out).expect("sync render on disk");
    assert_eq!(
        sync["bytes"].as_u64().expect("sync bytes"),
        sync_bytes.len() as u64,
        "{sync}"
    );

    let terminal = wait_terminal(&mut domain, &render_id);
    assert_eq!(
        terminal["state"],
        json!("failed"),
        "orphan must fail loudly instead of clobbering the newer file: {terminal}"
    );
    assert_eq!(
        terminal["reason"]["data"]["reason"],
        json!("outputTargetChangedDuringRender"),
        "{terminal}"
    );
    assert_eq!(
        std::fs::read(&out).expect("file after orphan"),
        sync_bytes,
        "newer sync render must survive the orphan publish attempt"
    );
}

#[test]
fn async_render_refuses_target_changed_after_start_but_overwrites_unchanged() {
    let dir = scratch_dir("changed");
    let mut domain = Domain::new();
    open_sample(&mut domain);

    // Existing target changed by someone else mid-render: refuse.
    let changed = dir.join("changed.wav");
    std::fs::write(&changed, b"sentinel-before").expect("write sentinel");
    let started = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": changed.to_string_lossy(),
                "durationSeconds": 120, "contributions": true, "overwrite": true,
                "threads": 1 }),
    );
    let render_id = started["renderId"].as_str().expect("renderId").to_owned();
    std::fs::write(&changed, b"newer-external-content").expect("external rewrite");
    let terminal = wait_terminal(&mut domain, &render_id);
    assert_eq!(terminal["state"], json!("failed"), "{terminal}");
    assert_eq!(
        terminal["reason"]["data"]["reason"],
        json!("outputTargetChangedDuringRender"),
        "{terminal}"
    );
    assert_eq!(
        std::fs::read(&changed).expect("changed file"),
        b"newer-external-content",
        "externally changed target must not be clobbered"
    );

    // Control: unchanged pre-existing target still overwrites normally.
    let control = dir.join("control.wav");
    std::fs::write(&control, b"sentinel-control").expect("write control");
    let started = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": control.to_string_lossy(),
                "durationSeconds": 1, "overwrite": true }),
    );
    let control_id = started["renderId"].as_str().expect("renderId").to_owned();
    let terminal = wait_terminal(&mut domain, &control_id);
    assert_eq!(terminal["state"], json!("done"), "{terminal}");
    assert_eq!(terminal["progress"]["percent"], json!(100.0), "{terminal}");
    assert_ne!(
        std::fs::read(&control).expect("control file"),
        b"sentinel-control",
        "unchanged target must be overwritten as authorized"
    );
}
