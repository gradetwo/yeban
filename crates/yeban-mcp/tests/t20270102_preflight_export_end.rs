//! T-FIX-2021325 / ISS-MYCDRPS6-466427: export_diagnostics preflight must
//! mirror render validation for the persisted exportEnd config. A dangling
//! end marker (section renamed/removed after setProjectConfig) and an
//! endPaddingSeconds that alone exceeds the render frame cap both used to
//! preflight false-green (ok=true, warnings=[]) while render fell back to a
//! different range or failed late on the frame cap.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{ExportEndConfig, ExportEndMode, YebanProjectV1};

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan =
        domain::plan(domain, &call).unwrap_or_else(|error| panic!("{name} plan failed: {error:?}"));
    let resp = domain::apply(domain, plan)
        .unwrap_or_else(|error| panic!("{name} apply failed: {error:?}"));
    let value = resp.to_value();
    assert_eq!(value["status"].as_str(), Some("success"), "{name}: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tfix-2021325-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn seed_project(dir: &Path, tag: &str) -> (PathBuf, YebanProjectV1) {
    let path = dir.join(format!("{tag}.yeban"));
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
                    "durationTicks": 3840,
                    "velocity": 100
                }]
            }
        }),
    );
    let project = domain.active_project().expect("active project").clone();
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    (path, project)
}

fn preflight(path: &Path, project: YebanProjectV1) -> Value {
    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(path.to_path_buf(), project, false, BTreeMap::new())
        .expect("open in-memory project");
    run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "preflight": true }),
    )
}

#[test]
fn preflight_reports_dangling_export_end_marker() {
    let dir = scratch_dir("marker");
    let (path, mut project) = seed_project(&dir, "marker");
    // Persisted state after the named section was renamed/removed.
    project.set_export_end_config(Some(ExportEndConfig {
        end_mode: ExportEndMode::Marker,
        end_padding_seconds: None,
        end_duration_seconds: None,
        end_marker_name: Some("Outro".to_owned()),
    }));
    let pre = preflight(&path, project);
    let warnings = pre["warnings"].as_array().expect("warnings array");
    assert!(
        warnings
            .iter()
            .any(|w| w["code"].as_str() == Some("exportEndMarkerNotFound")
                && w["endMarkerName"].as_str() == Some("Outro")),
        "dangling exportEnd marker must warn in preflight like render: {pre}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preflight_rejects_frame_cap_end_padding() {
    let dir = scratch_dir("padding");
    let (path, mut project) = seed_project(&dir, "padding");
    project.set_export_end_config(Some(ExportEndConfig {
        end_mode: ExportEndMode::LastNote,
        end_padding_seconds: Some(10_000.0),
        end_duration_seconds: None,
        end_marker_name: None,
    }));
    let pre = preflight(&path, project);
    assert_eq!(
        pre["ok"],
        json!(false),
        "frame-cap endPaddingSeconds must not preflight green: {pre}"
    );
    let errors = pre["errors"].as_array().expect("errors array");
    assert!(
        errors.iter().any(
            |e| e["code"].as_str() == Some("exportEndPaddingExceedsFrameCap")
                && e["maxFrames"].as_u64() == Some(yeban_model::MAX_RENDER_FRAMES)
        ),
        "preflight error must name the frame cap: {pre}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preflight_clean_export_end_stays_green() {
    let dir = scratch_dir("clean");
    let (path, mut project) = seed_project(&dir, "clean");
    project.set_export_end_config(Some(ExportEndConfig {
        end_mode: ExportEndMode::LastNote,
        end_padding_seconds: Some(2.0),
        end_duration_seconds: None,
        end_marker_name: None,
    }));
    let pre = preflight(&path, project);
    assert_eq!(pre["ok"], json!(true), "clean exportEnd: {pre}");
    assert!(
        !pre["warnings"]
            .as_array()
            .expect("warnings array")
            .iter()
            .any(|w| w["code"].as_str() == Some("exportEndMarkerNotFound")),
        "{pre}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
