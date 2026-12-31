//! T-FIX-2020626 / ISS-MYA404QH-24E710, ISS-MYA403VT-7FCC91:
//!
//! - ISS-MYA404QH-24E710: two async renders at the same path (`overwrite:true`)
//!   must not both be accepted into a silent race. The second in-flight start
//!   is refused at start time with `renderOutputPathInUse` regardless of the
//!   overwrite grant; the already-running task is not displaced.
//! - ISS-MYA403VT-7FCC91: `yeban_export_diagnostics` must not silently overwrite
//!   a same-named zip. Default refuses with `CONFLICT/exportTargetExists`;
//!   `overwrite:true` replaces it and the receipt discloses `overwritten`.

use std::path::PathBuf;
use std::time::Duration;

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

fn run_tool_err(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(
        value["status"],
        json!("error"),
        "{name} should have failed: {value}"
    );
    value
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020626-{tag}-{}-{}",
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
    let started = std::time::Instant::now();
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
            started.elapsed() < Duration::from_secs(120),
            "timeout waiting for render {render_id}; last status: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Sleep until just after the next wall-clock second boundary so that two
/// consecutive calls land in the same epoch-second stamp used by bundle names.
fn align_to_second_start() {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_millis())
        .unwrap_or(0);
    if millis > 50 {
        std::thread::sleep(Duration::from_millis(u64::from(1000 - millis)));
    }
}

#[test]
fn second_async_same_path_overwrite_true_is_refused_at_start() {
    let dir = scratch_dir("race");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": dir.join("proj.yeban").to_string_lossy(), "create": true,
                "seed": { "trackCount": 1 } }),
    );

    let out = dir.join("vrace.wav");
    // First async render (long enough to still be in flight).
    let first = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": out.to_string_lossy(),
                "durationSeconds": 60, "threads": 1, "overwrite": true }),
    );
    assert_eq!(first["phase"], json!("master"), "first start: {first}");
    let id_first = first["renderId"]
        .as_str()
        .expect("renderId first")
        .to_owned();

    // Second async start at the same path, also overwrite:true: loud refuse.
    let conflict = run_tool_err(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": out.to_string_lossy(),
                "durationSeconds": 2, "threads": 1, "overwrite": true }),
    );
    let data = &conflict["error"]["data"];
    assert_eq!(data["reason"], json!("renderOutputPathInUse"), "{conflict}");
    assert_eq!(
        data["existingRenderId"].as_str(),
        Some(id_first.as_str()),
        "conflict must name the in-flight task: {conflict}"
    );
    assert_eq!(
        data["overwrite"],
        json!(true),
        "conflict must echo overwrite grant: {conflict}"
    );

    // The in-flight task still reaches a terminal state and owns the path.
    let terminal = wait_terminal(&mut domain, &id_first);
    assert_eq!(
        terminal["state"],
        json!("done"),
        "first terminal: {terminal}"
    );
    assert_eq!(terminal["outputFile"]["exists"], json!(true), "{terminal}");
}

#[test]
fn diagnostics_bundle_refuses_silent_overwrite_and_discloses_on_grant() {
    let dir = scratch_dir("diag");
    let mut domain = Domain::new();
    let q = || json!({ "outDir": dir.to_string_lossy() });

    // The bundle name embeds the epoch-second stamp (`yeban-diagnostics-<sec>-<sha7>.zip`),
    // so a same-name collision only happens when both exports land inside one
    // wall-clock second. Align to a fresh second and retry if we straddle one.
    let mut verified = false;
    for attempt in 0..5 {
        align_to_second_start();
        let first = run_tool(&mut domain, "yeban_export_diagnostics", q());
        let bundle_path = first["path"].as_str().expect("bundle path").to_owned();
        assert!(!first["overwritten"].as_bool().unwrap_or(false), "{first}");
        assert!(
            std::fs::metadata(&bundle_path).is_ok(),
            "bundle written: {bundle_path}"
        );

        // Pre-seed a tampered bundle at the generated name.
        std::fs::write(&bundle_path, b"TAMPER-SENTINEL").expect("write sentinel bundle");

        // Default policy: refuse, sentinel intact.
        let refused = run_tool_err(&mut domain, "yeban_export_diagnostics", q());
        if refused["status"] == json!("success") {
            // Straddled a second boundary: the second export got a fresh name.
            assert_ne!(
                refused["data"]["path"].as_str(),
                Some(bundle_path.as_str()),
                "attempt {attempt}: silent overwrite of the sentinel bundle: {refused}"
            );
            assert_eq!(
                std::fs::read(&bundle_path).expect("read sentinel"),
                b"TAMPER-SENTINEL",
                "attempt {attempt}: pre-existing bundle changed"
            );
            continue;
        }
        let data = &refused["error"]["data"];
        assert_eq!(data["reason"], json!("exportTargetExists"), "{refused}");
        assert_eq!(
            data["path"].as_str(),
            Some(bundle_path.as_str()),
            "{refused}"
        );
        assert_eq!(
            std::fs::read(&bundle_path).expect("read sentinel"),
            b"TAMPER-SENTINEL",
            "refused export must not touch the pre-existing bundle"
        );

        // Explicit overwrite grant: replace the same name and disclose.
        let replaced = run_tool(
            &mut domain,
            "yeban_export_diagnostics",
            json!({ "outDir": dir.to_string_lossy(), "overwrite": true }),
        );
        if replaced["path"].as_str() != Some(bundle_path.as_str()) {
            // Straddled a second boundary again: retry the whole scenario.
            continue;
        }
        assert!(
            replaced["overwritten"].as_bool().unwrap_or(false),
            "must disclose overwrite: {replaced}"
        );
        assert_ne!(
            std::fs::read(&bundle_path).expect("read replaced bundle"),
            b"TAMPER-SENTINEL",
            "granted overwrite must replace the sentinel"
        );
        verified = true;
        break;
    }
    assert!(
        verified,
        "could not land the same-second export scenario after 5 aligned attempts"
    );
}
