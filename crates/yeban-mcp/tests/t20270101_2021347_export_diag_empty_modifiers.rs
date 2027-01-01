//! T-FIX-2021347 / ISS-MYCETQR1-CC9AA3: empty modifiers of
//! `yeban_export_diagnostics` must reject loudly instead of false success:
//! `wetDryTargets:{}` calibrated nothing yet returned success with
//! calibratedCount 0, and `trackFilter:[]` silently excluded every track
//! and read as a clean match report.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn run_tool_err_debug(domain: &mut Domain, name: &str, args: Value) -> String {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let err = domain::plan(domain, &call).expect_err("expected plan to fail");
    format!("{err:?}")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/t2021347-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_project(domain: &mut Domain, dir: &std::path::Path) {
    let _ = run_tool(
        domain,
        "yeban_open_project",
        json!({
            "path": dir.join("proj.yeban").to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 1 }
        }),
    );
}

#[test]
fn empty_wet_dry_targets_rejects_loudly() {
    let dir = scratch_dir("wetdry");
    let mut domain = Domain::new();
    open_project(&mut domain, &dir);

    let err = run_tool_err_debug(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "wetDryTargets": {} }),
    );
    assert!(err.contains("exportDiagnosticsEmptyModifier"), "{err}");
    assert!(err.contains("wetDryTargets"), "{err}");
}

#[test]
fn empty_track_filter_rejects_instead_of_exclude_all() {
    let dir = scratch_dir("filter");
    let refs = dir.join("refs");
    std::fs::create_dir_all(&refs).expect("create empty reference dir");
    let mut domain = Domain::new();
    open_project(&mut domain, &dir);

    let err = run_tool_err_debug(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "matchReferenceDir": refs.to_string_lossy(),
            "trackFilter": []
        }),
    );
    assert!(err.contains("exportDiagnosticsEmptyModifier"), "{err}");
    assert!(err.contains("trackFilter"), "{err}");

    // Control: the same match without a filter still runs and reports.
    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "matchReferenceDir": refs.to_string_lossy() }),
    );
    assert!(data.get("matchedCount").is_some(), "{data}");
}
