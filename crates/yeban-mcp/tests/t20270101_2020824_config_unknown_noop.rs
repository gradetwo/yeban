//! T-FIX-2020824: unknown keys in `setProjectConfig` / `setPlacementCue`
//! must reject loudly without dirtying (already guarded by T-FIX-2020565 /
//! reject_unknown_keys; kept as regression), and a same-value
//! `setProjectConfig` patch must be a loud no-op whose receipt does not
//! claim `dirty: true` on a clean project.

use std::path::PathBuf;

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

fn scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020824-{}-{}",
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
fn unknown_keys_reject_and_same_value_config_is_noop() {
    let dir = scratch_dir();
    let path = dir.join("cfg.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );

    // Unknown setProjectConfig key: loud reject naming the key, no dirty.
    let rejected = run_result(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "setProjectConfig": { "bogusKey": 1, "masterInputTrimDb": 3 } }),
    );
    assert_ne!(rejected["status"], json!("success"), "{rejected}");
    assert!(
        rejected.to_string().contains("bogusKey"),
        "rejection must name the unknown key: {rejected}"
    );
    assert!(!domain.is_dirty(), "rejected patch must not dirty");

    // Unknown setPlacementCue field: loud reject naming the field.
    let cue = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({ "ops": [{
            "kind": "setPlacementCue",
            "placementId": "00000000000000000000000000",
            "name": "Q1",
            "bogusField": 1
        }] }),
    );
    assert_ne!(cue["status"], json!("success"), "{cue}");
    assert!(
        cue.to_string().contains("bogusField"),
        "rejection must name the unknown field: {cue}"
    );
    assert!(!domain.is_dirty(), "rejected cue op must not dirty");

    // Real change applies and reports dirty.
    let applied = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "setProjectConfig": { "masterInputTrimDb": 3 } }),
    );
    assert_eq!(applied["changed"], json!(true), "{applied}");
    assert_eq!(applied["applied"], json!(true), "{applied}");
    assert_eq!(applied["dirty"], json!(true), "{applied}");
    assert!(domain.is_dirty());

    let _ = run_tool(&mut domain, "yeban_save_project", json!({}));
    assert!(!domain.is_dirty(), "saved project must be clean");
    let modified_before = domain
        .active_project()
        .expect("active")
        .metadata
        .modified_at_unix_ms;

    // Same-value patch on a clean project: loud no-op, receipt dirty
    // follows the real (clean) state, no modified-at bump.
    let noop = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "setProjectConfig": { "masterInputTrimDb": 3 } }),
    );
    assert_eq!(noop["changed"], json!(false), "{noop}");
    assert_eq!(noop["applied"], json!(false), "{noop}");
    assert_eq!(noop["unchanged"], json!(true), "{noop}");
    assert_eq!(
        noop["dirty"],
        json!(false),
        "same-value patch must not claim dirty: {noop}"
    );
    assert!(!domain.is_dirty());
    assert_eq!(
        domain
            .active_project()
            .expect("active")
            .metadata
            .modified_at_unix_ms,
        modified_before,
        "no-op patch must not bump modified_at"
    );

    // Clearing an already-null value is likewise a no-op.
    let clear_noop = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "setProjectConfig": { "sfzDefaultAmpVeltrack": null } }),
    );
    assert_eq!(clear_noop["unchanged"], json!(true), "{clear_noop}");
    assert_eq!(clear_noop["dirty"], json!(false), "{clear_noop}");
}
