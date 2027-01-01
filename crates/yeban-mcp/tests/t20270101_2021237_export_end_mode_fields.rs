//! T-FIX-2021237 regression: mode-irrelevant `exportEnd` fields must be
//! rejected loudly at set time, never silently persisted and ignored by
//! the render resolver with `warnings=[]`.
//!
//! `endPaddingSeconds` is relevant in all three modes (T-FIX-2021059), so
//! the residual mismatches are `endDurationSeconds` outside
//! `fixedDuration` and `endMarkerName` outside `marker`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{EntityId, SectionV3, YebanProjectV1};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args))
        .unwrap_or_else(|error| panic!("{name} plan failed: {error:?}"));
    let resp = domain::apply(domain, plan)
        .unwrap_or_else(|error| panic!("{name} apply failed: {error:?}"));
    let value = resp.to_value();
    assert_eq!(value["status"].as_str(), Some("success"), "{name}: {value}");
    value["data"].clone()
}

fn run_tool_err_debug(domain: &mut Domain, name: &str, args: Value) -> String {
    let err = domain::plan(domain, &call(name, args)).expect_err("expected plan to fail");
    format!("{err:?}")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2021237-{tag}-{}-{}",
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

/// Seed a project with section `E1` so `marker` mode has a real name.
fn seed_domain(dir: &Path) -> Domain {
    let path = dir.join("seed.yeban");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "seed": { "trackCount": 1, "notes": [] }
        }),
    );
    let mut project: YebanProjectV1 = domain.active_project().expect("active project").clone();
    run_tool(&mut domain, "yeban_close_project", json!({}));
    let section_id = EntityId::new();
    project.sections.insert(
        section_id,
        SectionV3 {
            id: section_id,
            name: "E1".to_owned(),
            start_tick: 0,
            end_tick: 7680,
            color: None,
        },
    );
    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(path, project, false, std::collections::BTreeMap::new())
        .expect("open in-memory project");
    domain
}

fn set_export_end(domain: &mut Domain, export_end: Value) -> Value {
    run_tool(
        domain,
        "yeban_export_diagnostics",
        json!({ "setProjectConfig": { "exportEnd": export_end } }),
    )
}

#[test]
fn mode_irrelevant_export_end_fields_reject_loudly() {
    let dir = scratch_dir("reject");
    let mut domain = seed_domain(&dir);

    // Baseline: a relevant config that must survive every rejection below.
    let receipt = set_export_end(
        &mut domain,
        json!({ "endMode": "fixedDuration", "endDurationSeconds": 1.5 }),
    );
    assert_eq!(receipt["exportEnd"]["endMode"], "fixedDuration");

    let mismatches = [
        // The two directions named in the brief.
        (
            json!({ "endMode": "lastNote", "endDurationSeconds": 3.0 }),
            "endDurationSeconds",
        ),
        (
            json!({ "endMode": "fixedDuration", "endDurationSeconds": 3.0, "endMarkerName": "E1" }),
            "endMarkerName",
        ),
        // The remaining mode-irrelevant combinations.
        (
            json!({ "endMode": "lastNote", "endMarkerName": "E1" }),
            "endMarkerName",
        ),
        (
            json!({ "endMode": "marker", "endMarkerName": "E1", "endDurationSeconds": 3.0 }),
            "endDurationSeconds",
        ),
        // Both irrelevant fields at once must both be named.
        (
            json!({ "endMode": "lastNote", "endDurationSeconds": 3.0, "endMarkerName": "E1" }),
            "endDurationSeconds",
        ),
    ];
    for (export_end, field) in mismatches {
        let err = run_tool_err_debug(
            &mut domain,
            "yeban_export_diagnostics",
            json!({ "setProjectConfig": { "exportEnd": export_end } }),
        );
        assert!(err.contains("InvalidParameterRange"), "{err}");
        assert!(err.contains(field), "error must name {field}: {err}");
        assert!(err.contains("stateChanged"), "{err}");
    }
    // The combined case names the second field too.
    let err = run_tool_err_debug(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "setProjectConfig": { "exportEnd": {
            "endMode": "lastNote", "endDurationSeconds": 3.0, "endMarkerName": "E1"
        } } }),
    );
    assert!(err.contains("endMarkerName"), "{err}");

    // Nothing was persisted by the rejected writes.
    let queried = run_tool(&mut domain, "yeban_query_project", json!({}));
    assert_eq!(
        queried["projectConfig"]["exportEnd"]["endMode"], "fixedDuration",
        "{queried}"
    );
    assert_eq!(
        queried["projectConfig"]["exportEnd"]["endDurationSeconds"],
        1.5
    );
}

#[test]
fn mode_relevant_export_end_fields_still_apply() {
    let dir = scratch_dir("accept");
    let mut domain = seed_domain(&dir);

    // Padding is relevant in every mode (T-FIX-2021059).
    for export_end in [
        json!({ "endMode": "lastNote", "endPaddingSeconds": 0.5 }),
        json!({ "endMode": "marker", "endMarkerName": "E1", "endPaddingSeconds": 0.5 }),
        json!({ "endMode": "fixedDuration", "endDurationSeconds": 3.0, "endPaddingSeconds": 5.0 }),
        // Explicit null means absent, as with the other optional fields.
        json!({ "endMode": "lastNote", "endDurationSeconds": null, "endMarkerName": null }),
    ] {
        let receipt = set_export_end(&mut domain, export_end.clone());
        assert_eq!(
            receipt["exportEnd"]["endMode"], export_end["endMode"],
            "{receipt}"
        );
    }
}
