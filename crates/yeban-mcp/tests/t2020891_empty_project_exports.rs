//! T-FIX-2020891 (ISS-MYB1N3QD-BF49A1): an empty project (Master only,
//! 0 clips, 0 assets) must not silently succeed on render_master,
//! export_stems or export_musicxml with empty warnings, while
//! export_midi loudly refuses. Each empty export must disclose the
//! zero content in `data.warnings[]` with an actionable hint.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::write_project_container;

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020891-empty-exports-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn warning_with_code<'a>(data: &'a Value, code: &str) -> Option<&'a Value> {
    data["warnings"]
        .as_array()?
        .iter()
        .find(|warning| warning["code"] == code)
}

fn assert_actionable(warning: &Value) {
    assert!(
        warning["hint"]
            .as_str()
            .is_some_and(|hint| !hint.is_empty()),
        "empty-export warning must carry an actionable hint: {warning}"
    );
}

#[test]
fn t2020891_empty_project_exports_warn_instead_of_silent_success() {
    let dir = scratch_dir("empty");
    let project_path = dir.join("empty.yeban");
    let project = yeban_model::samples::default_project();
    assert_eq!(project.tracks.len(), 1, "fixture is Master only");
    assert!(project.clip_pool.is_empty());
    assert!(project.assets.is_empty());
    let assets: BTreeMap<_, _> = BTreeMap::new();
    let bytes = write_project_container(&project, &[], &assets).expect("write container");
    std::fs::write(&project_path, bytes).expect("write project file");

    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": project_path.to_string_lossy() }),
    );

    let render = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 0.1,
            "path": dir.join("master.wav").to_string_lossy(),
        }),
    );
    let warning = warning_with_code(&render, "emptyProject").unwrap_or_else(|| {
        panic!(
            "empty render_master must warn emptyProject, warnings={}",
            render["warnings"]
        )
    });
    assert_eq!(warning["clips"], 0, "{warning}");
    assert_eq!(warning["assets"], 0, "{warning}");
    assert_actionable(warning);

    // Stems export already refuses loudly on 0 content (0 frames),
    // consistent with export_midi; pin that so it cannot regress to a
    // silent stemCount=0 success.
    let stems_call = ToolCall::from_params(Some(&json!({
        "name": "yeban_export_stems",
        "arguments": { "outDir": dir.join("stems").to_string_lossy() },
    })))
    .expect("parse stems call");
    let stems_error = match domain::plan(&domain, &stems_call) {
        Ok(_) => panic!("empty export_stems must refuse loudly, not silently succeed"),
        Err(error) => error,
    };
    let stems_error = format!("{stems_error:?}");
    assert!(
        stems_error.contains("没有可渲染的内容") && stems_error.contains("hint"),
        "empty export_stems refusal must be actionable: {stems_error}"
    );
    let musicxml = run_tool(
        &mut domain,
        "yeban_export_musicxml",
        json!({ "path": dir.join("score.musicxml").to_string_lossy() }),
    );
    assert_eq!(musicxml["notes"], 0, "{musicxml}");
    let warning = warning_with_code(&musicxml, "emptyProject").unwrap_or_else(|| {
        panic!(
            "empty export_musicxml must warn emptyProject, warnings={}",
            musicxml["warnings"]
        )
    });
    assert_eq!(warning["notes"], 0, "{warning}");
    assert_actionable(warning);

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t2020891_non_empty_musicxml_has_no_empty_project_warning() {
    let dir = scratch_dir("filled");
    let project_path = dir.join("demo.yeban");
    let project = yeban_model::samples::demo_project();
    let assets: BTreeMap<_, _> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let bytes = write_project_container(&project, &[], &assets).expect("write container");
    std::fs::write(&project_path, bytes).expect("write project file");

    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": project_path.to_string_lossy() }),
    );
    let musicxml = run_tool(&mut domain, "yeban_export_musicxml", json!({}));
    assert!(
        musicxml["notes"].as_u64().is_some_and(|notes| notes > 0),
        "demo fixture must export notes: {musicxml}"
    );
    assert!(
        warning_with_code(&musicxml, "emptyProject").is_none(),
        "non-empty export must not warn emptyProject: {}",
        musicxml["warnings"]
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
