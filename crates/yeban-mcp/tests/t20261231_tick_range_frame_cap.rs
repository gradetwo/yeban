//! T-FIX-2020764 (ISS-MYAIGAPR-8FEA79): a tick range converting to more
//! than the single-render frame cap (1h @ 48kHz = 172,800,000 frames) must
//! be rejected loudly by render_master / render_master_start / export_stems
//! (actual and dryRun), with no file written, instead of being clamped to
//! the content end and succeeding. Legal ranges still clamp to the content
//! end with the existing warning; explicit frames/durationSeconds over the
//! cap still reject.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

const OVER_CAP_END_TICK: u64 = 6_912_001; // 172,800,025 frames @120BPM/48kHz
const AT_CAP_END_TICK: u64 = 6_912_000; // exactly 172,800,000 frames

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args))
        .unwrap_or_else(|error| panic!("{name} execute failed: {error:?}"));
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

/// Error `ToolResponse` value for a call that must be rejected in `plan`
/// (render_master builds in plan; render_master_start pre-checks in plan;
/// export_stems renders in plan), so nothing is applied or written.
fn plan_error_value(domain: &Domain, name: &str, args: Value) -> Value {
    match domain::plan(domain, &call(name, args)) {
        Err(fault) => fault
            .to_tool_response()
            .unwrap_or_else(|| panic!("{name} fault has no tool response: {fault:?}")),
        Ok(_) => panic!("{name} plan unexpectedly succeeded"),
    }
}

fn preview_error_value(domain: &Domain, name: &str, args: Value) -> Value {
    match domain::preview(domain, &call(name, args)) {
        Err(fault) => fault
            .to_tool_response()
            .unwrap_or_else(|| panic!("{name} fault has no tool response: {fault:?}")),
        Ok(preview) => panic!("{name} dryRun preview unexpectedly succeeded: {preview}"),
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tick-cap-{tag}-{}-{}",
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

fn seed_domain(dir: &Path) -> Domain {
    let path = dir.join("song.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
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
    domain
}

fn assert_over_cap_rejection(value: &Value, label: &str) {
    assert_eq!(value["status"], json!("error"), "{label}: {value}");
    assert_eq!(
        value["error"]["code"],
        json!("RENDER_FAILED"),
        "{label}: {value}"
    );
    let detail = &value["error"]["data"];
    assert_eq!(detail["stateChanged"], json!(false), "{label}: {value}");
    assert_eq!(
        detail["requestedFrames"].as_u64(),
        Some(172_800_025),
        "{label}: {value}"
    );
    assert_eq!(
        detail["maxFrames"].as_u64(),
        Some(172_800_000),
        "{label}: {value}"
    );
}

#[test]
fn tick_range_over_frame_cap_rejected_by_all_entries() {
    let dir = scratch_dir("over-cap");
    let domain = seed_domain(&dir);

    // Sync render_master, actual and dryRun.
    let sync_out = dir.join("sync.wav");
    let sync_args = json!({
        "format": "wav",
        "path": sync_out.display().to_string(),
        "overwrite": true,
        "startTick": 0,
        "endTick": OVER_CAP_END_TICK
    });
    assert_over_cap_rejection(
        &plan_error_value(&domain, "yeban_render_master", sync_args.clone()),
        "render_master actual",
    );
    assert!(!sync_out.exists(), "rejected sync render wrote a file");
    assert_over_cap_rejection(
        &preview_error_value(&domain, "yeban_render_master", sync_args),
        "render_master dryRun",
    );
    assert!(!sync_out.exists(), "rejected sync dryRun wrote a file");

    // Async render_master_start, actual (plan pre-check) and dryRun.
    let async_out = dir.join("async.wav");
    let async_args = json!({
        "format": "wav",
        "path": async_out.display().to_string(),
        "overwrite": true,
        "startTick": 0,
        "endTick": OVER_CAP_END_TICK
    });
    assert_over_cap_rejection(
        &plan_error_value(&domain, "yeban_render_master_start", async_args.clone()),
        "render_master_start actual",
    );
    assert!(!async_out.exists(), "rejected async start wrote a file");
    assert_over_cap_rejection(
        &preview_error_value(&domain, "yeban_render_master_start", async_args),
        "render_master_start dryRun",
    );
    assert!(!async_out.exists(), "rejected async dryRun wrote a file");

    // export_stems, actual and dryRun: no stem or manifest files.
    let stems_dir = dir.join("stems");
    let stems_args = json!({
        "outDir": stems_dir.display().to_string(),
        "overwrite": true,
        "startTick": 0,
        "endTick": OVER_CAP_END_TICK
    });
    assert_over_cap_rejection(
        &plan_error_value(&domain, "yeban_export_stems", stems_args.clone()),
        "export_stems actual",
    );
    assert_over_cap_rejection(
        &preview_error_value(&domain, "yeban_export_stems", stems_args),
        "export_stems dryRun",
    );
    let written: Vec<_> = std::fs::read_dir(&stems_dir)
        .map(|entries| entries.flatten().collect())
        .unwrap_or_default();
    assert!(
        written.is_empty(),
        "rejected stems wrote files: {written:?}"
    );
}

#[test]
fn tick_range_at_cap_and_legal_clamp_unchanged() {
    let dir = scratch_dir("at-cap");
    let mut domain = seed_domain(&dir);

    // Exactly at the cap passes the async pre-check (plan only, never
    // applied, so no one-hour render runs) and the stems dryRun preview.
    let at_cap = domain::plan(
        &domain,
        &call(
            "yeban_render_master_start",
            json!({
                "format": "wav",
                "path": dir.join("at-cap.wav").display().to_string(),
                "overwrite": true,
                "startTick": 0,
                "endTick": AT_CAP_END_TICK
            }),
        ),
    );
    assert!(at_cap.is_ok(), "at-cap async plan rejected: {at_cap:?}");
    let stems_preview = domain::preview(
        &domain,
        &call(
            "yeban_export_stems",
            json!({
                "outDir": dir.join("stems-at-cap").display().to_string(),
                "overwrite": true,
                "startTick": 0,
                "endTick": AT_CAP_END_TICK
            }),
        ),
    );
    assert!(
        stems_preview.is_ok(),
        "at-cap stems dryRun rejected: {stems_preview:?}"
    );

    // A legal range past the content end still clamps with the warning.
    let clamped_out = dir.join("clamped.wav");
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": clamped_out.display().to_string(),
            "overwrite": true,
            "startTick": 0,
            "endTick": 7680
        }),
    );
    assert!(clamped_out.exists(), "legal clamped render wrote no file");
    assert!(
        data["warnings"].as_array().is_some_and(|warnings| warnings
            .iter()
            .any(|warning| warning["code"] == json!("renderRangeClampedToContentEnd"))),
        "legal clamp lost its warning: {data}"
    );
    assert_eq!(
        data["renderRange"]["requestedEndFrame"].as_u64(),
        Some(192_000),
        "{data}"
    );
}

#[test]
fn explicit_frames_and_duration_over_cap_still_rejected() {
    let dir = scratch_dir("explicit");
    let domain = seed_domain(&dir);
    let out = dir.join("explicit.wav").display().to_string();

    for (label, args) in [
        (
            "frames",
            json!({
                "format": "wav", "path": out, "overwrite": true,
                "frames": 172_800_001_u64
            }),
        ),
        (
            "durationSeconds",
            json!({
                "format": "wav", "path": out, "overwrite": true,
                "durationSeconds": 3600.1
            }),
        ),
    ] {
        let value = plan_error_value(&domain, "yeban_render_master", args);
        assert_eq!(value["status"], json!("error"), "{label}: {value}");
        assert_eq!(
            value["error"]["code"],
            json!("RENDER_FAILED"),
            "{label}: {value}"
        );
        let text = value.to_string();
        assert!(text.contains("172800000"), "{label}: {value}");
    }
    assert!(
        !Path::new(&out).exists(),
        "rejected explicit render wrote a file"
    );
}
