//! Regression tests (T-FIX-2021318, ISS-MYCCL21W-C99D58): a dryRun of
//! `yeban_render_master` with `outputs[]` must not report top-level false
//! success. When any batch item would fail (e.g. target exists with
//! overwrite=false), the real call returns an error carrying the per-item
//! results; the dryRun preview must mirror that instead of
//! `status: success` + `wouldChangeState: true` while `preview.ok` is
//! false. All-items-failed must also disclose `wouldChangeState: false`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(resp).expect("serialize response");
    value["result"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("yeban-mcp-tfix-2021318")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_seed_project(dispatcher: &mut Dispatcher, dir: &Path) {
    let path = dir.join("song.yeban");
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "seed": {
                "trackCount": 1,
                "notes": [{
                    "pitch": 69,
                    "startTick": 0,
                    "durationTicks": 1920,
                    "velocity": 100
                }]
            }
        }),
    );
    assert_eq!(opened["status"], "success", "open seed: {opened}");
}

#[test]
fn outputs_dry_run_partial_failure_is_not_top_level_success() {
    let dir = scratch_dir("partial");
    let mut dispatcher = new_dispatcher();
    open_seed_project(&mut dispatcher, &dir);
    let existing = dir.join("existing.wav");
    std::fs::write(&existing, b"keep-me").expect("seed existing target");
    let fresh = dir.join("fresh.wav");

    let dry = call_tool(
        &mut dispatcher,
        "yeban_render_master",
        json!({
            "format": "wav",
            "dryRun": true,
            "outputs": [
                {"path": fresh.display().to_string(), "startTick": 0, "endTick": 960},
                {"path": existing.display().to_string(), "startTick": 960, "endTick": 1920}
            ]
        }),
    );

    assert_eq!(
        dry["status"], "error",
        "partial-failure dryRun must not be top-level success: {dry}"
    );
    let data = &dry["data"];
    assert_eq!(data["dryRun"], json!(true), "{dry}");
    assert_eq!(
        data["wouldChangeState"],
        json!(true),
        "one item would still write: {dry}"
    );
    assert_eq!(data["preview"]["ok"], json!(false), "{dry}");
    assert_eq!(data["preview"]["partial"], json!(true), "{dry}");
    assert_eq!(data["preview"]["failedIndexes"], json!([1]), "{dry}");
    assert_eq!(
        data["preview"]["batchSummary"]["succeeded"],
        json!(1),
        "{dry}"
    );
    assert_eq!(data["preview"]["batchSummary"]["failed"], json!(1), "{dry}");
    assert!(!fresh.exists(), "dryRun must not write the fresh target");
    assert_eq!(
        std::fs::read(&existing).expect("existing target untouched"),
        b"keep-me"
    );
}

#[test]
fn outputs_dry_run_all_failed_reports_no_state_change() {
    let dir = scratch_dir("all-failed");
    let mut dispatcher = new_dispatcher();
    open_seed_project(&mut dispatcher, &dir);
    let first = dir.join("first.wav");
    let second = dir.join("second.wav");
    std::fs::write(&first, b"keep-1").expect("seed first target");
    std::fs::write(&second, b"keep-2").expect("seed second target");

    let dry = call_tool(
        &mut dispatcher,
        "yeban_render_master",
        json!({
            "format": "wav",
            "dryRun": true,
            "outputs": [
                {"path": first.display().to_string(), "startTick": 0, "endTick": 960},
                {"path": second.display().to_string(), "startTick": 960, "endTick": 1920}
            ]
        }),
    );

    assert_eq!(
        dry["status"], "error",
        "all-failed dryRun must not be top-level success: {dry}"
    );
    let data = &dry["data"];
    assert_eq!(data["dryRun"], json!(true), "{dry}");
    assert_eq!(
        data["wouldChangeState"],
        json!(false),
        "no item would write, so no state change: {dry}"
    );
    assert_eq!(data["preview"]["ok"], json!(false), "{dry}");
    assert_eq!(data["preview"]["partial"], json!(false), "{dry}");
    assert_eq!(data["preview"]["failedIndexes"], json!([0, 1]), "{dry}");
    assert_eq!(
        data["preview"]["batchSummary"]["succeeded"],
        json!(0),
        "{dry}"
    );
    assert_eq!(data["preview"]["batchSummary"]["failed"], json!(2), "{dry}");
    assert_eq!(std::fs::read(&first).expect("first untouched"), b"keep-1");
    assert_eq!(std::fs::read(&second).expect("second untouched"), b"keep-2");
}

#[test]
fn outputs_dry_run_all_ready_stays_success() {
    let dir = scratch_dir("all-ready");
    let mut dispatcher = new_dispatcher();
    open_seed_project(&mut dispatcher, &dir);
    let first = dir.join("first.wav");
    let second = dir.join("second.wav");

    let dry = call_tool(
        &mut dispatcher,
        "yeban_render_master",
        json!({
            "format": "wav",
            "dryRun": true,
            "outputs": [
                {"path": first.display().to_string(), "startTick": 0, "endTick": 960},
                {"path": second.display().to_string(), "startTick": 960, "endTick": 1920}
            ]
        }),
    );

    assert_eq!(dry["status"], "success", "all-ready dryRun: {dry}");
    let data = &dry["data"];
    assert_eq!(data["wouldChangeState"], json!(true), "{dry}");
    assert_eq!(data["preview"]["ok"], json!(true), "{dry}");
    assert_eq!(data["preview"]["partial"], json!(false), "{dry}");
    assert!(!first.exists() && !second.exists(), "dryRun writes nothing");
}
