//! T-FIX-2020787 / ISS-MYAJYFR2-60BDBD: `yeban_export_stems` must not
//! report `partial=false` success onto a path an in-flight async render
//! has already claimed; the render would silently overwrite the stem
//! afterwards and the manifest would lie. The stems precheck refuses
//! loudly with CONFLICT naming the in-flight renderId and path, and
//! writes nothing. After the render reaches a terminal state the same
//! export proceeds.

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
        "yeban-t2020787-{tag}-{}-{}",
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
            started.elapsed() < Duration::from_secs(180),
            "timeout waiting for render {render_id}; last status: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn export_stems_refuses_target_claimed_by_inflight_async_render() {
    let dir = scratch_dir("stems-inflight");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "sample": "default" }),
    );

    let out_dir = dir.join("out");
    std::fs::create_dir_all(&out_dir).expect("out dir");
    // Learn the first stem target from the dryRun plan.
    let preview = domain::preview(
        &domain,
        &call(
            "yeban_export_stems",
            json!({ "outDir": out_dir.display().to_string(), "dryRun": true }),
        ),
    )
    .expect("dryRun preview");
    let stem_path = preview["stems"][0]["path"]
        .as_str()
        .expect("first stem path")
        .to_owned();

    // Long async render claiming exactly that stem path, overwrite:true.
    let started = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": stem_path,
                "durationSeconds": 60, "threads": 1, "overwrite": true }),
    );
    let render_id = started["renderId"].as_str().expect("renderId").to_owned();

    // Stems export onto the claimed path: loud CONFLICT, nothing written.
    let conflict = run_tool_err(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": out_dir.display().to_string() }),
    );
    let data = &conflict["error"]["data"];
    assert_eq!(data["reason"], json!("renderOutputPathInUse"), "{conflict}");
    assert_eq!(
        data["existingRenderId"].as_str(),
        Some(render_id.as_str()),
        "conflict must name the in-flight render: {conflict}"
    );
    assert_eq!(
        data["outputPath"].as_str(),
        Some(stem_path.as_str()),
        "conflict must name the claimed stem path: {conflict}"
    );
    assert!(
        !out_dir.join("stems-manifest.json").exists(),
        "refused export must not write a manifest"
    );

    // Once the render is terminal the path is free; export proceeds
    // (overwrite:true because the render file now occupies the stem name).
    let terminal = wait_terminal(&mut domain, &render_id);
    assert_eq!(terminal["state"], json!("done"), "terminal: {terminal}");
    let exported = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": out_dir.display().to_string(), "overwrite": true }),
    );
    assert_eq!(exported["partial"], json!(false), "export: {exported}");
    assert!(out_dir.join("stems-manifest.json").exists());
}
