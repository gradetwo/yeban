//! T-FIX-2020814 regression: a legal project-level `exportEnd` (and the
//! other known top-level extension keys stored alongside it) must not be
//! reported as an unknown top-level field in `projectLoadNote` warnings
//! after save + reopen, while a genuinely unknown top-level field still is.

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::{ContainerEntry, ContainerLimits, read_container, write_container};

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn inject_unknown_top_field(path: &std::path::Path) {
    let bytes = std::fs::read(path).expect("read saved project");
    let container = read_container(&bytes, &ContainerLimits::default()).expect("read container");
    let mut entries = Vec::new();
    for entry in container.entries() {
        let mut data = entry.data.clone();
        if entry.name == "project.json" {
            let mut value: Value = serde_json::from_slice(&data).expect("parse project json");
            value["futureTopField"] = json!({ "fromNewerWriter": true });
            data = serde_json::to_vec(&value).expect("serialize project json");
        }
        entries.push(ContainerEntry::new(entry.name.clone(), data));
    }
    std::fs::write(path, write_container(&entries).expect("write container"))
        .expect("write modified project");
}

#[test]
fn legal_export_end_is_not_an_unknown_top_level_field_on_reopen() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t-fix-2020814-export-end-load-note-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("export-end.yeban");
    let path_text = path.display().to_string();

    let mut domain = Domain::new();
    let created = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "create": true, "path": path_text }),
    );
    assert_eq!(created["opened"], json!(true), "create response: {created}");
    let receipt = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "setProjectConfig": {
                "exportEnd": { "endMode": "fixedDuration", "endDurationSeconds": 1.5 },
                "sfzDefaultAmpVeltrack": 50.0,
                "masterInputTrimDb": -3.0,
                "masterAutoHeadroomPeakDb": -1.0
            }
        }),
    );
    assert_eq!(receipt["exportEnd"]["endMode"], "fixedDuration");
    let _ = run_tool(&mut domain, "yeban_save_project", json!({ "force": true }));
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    inject_unknown_top_field(&path);

    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path_text }),
    );
    assert_eq!(opened["opened"], json!(true), "open response: {opened}");
    let warnings = opened["warnings"].as_array().cloned().unwrap_or_default();
    let joined = warnings
        .iter()
        .filter_map(|warning| warning["message"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for known in [
        "exportEnd",
        "sfzDefaultAmpVeltrack",
        "masterInputTrimDb",
        "masterAutoHeadroomPeakDb",
    ] {
        assert!(
            !joined.contains(known),
            "known top-level extension key `{known}` must not be reported as unknown, got: {joined}"
        );
    }
    assert!(
        joined.contains("futureTopField"),
        "genuinely unknown top-level field must still be named, got: {joined}"
    );
    assert!(
        joined.contains("含 1 个"),
        "unknown-field count must exclude known extension keys, got: {joined}"
    );

    let queried = run_tool(&mut domain, "yeban_query_project", json!({}));
    assert_eq!(
        queried["projectConfig"]["exportEnd"]["endMode"], "fixedDuration",
        "exportEnd must survive save/reopen: {queried}"
    );

    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}
