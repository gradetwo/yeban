//! T-FIX-2020340 (ISS-MY8ITBTB-3E2302): an explicit render duration far
//! beyond the project content end silently padded a long silent tail with
//! an empty `warnings` array. The export length semantics stay unchanged,
//! but `warnings` must now name the content end and the silent tail.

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
        "yeban-t20261229-silent-tail-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn silent_tail_warning(data: &Value) -> Option<Value> {
    data["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .find(|warning| warning["code"] == "silentTailPadding")
        .cloned()
}

#[test]
fn t20261229_render_master_warns_on_far_beyond_duration_but_not_normal_tail() {
    let dir = scratch_dir("main");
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

    // Far beyond content: 60 s requested for a short demo project.
    let far = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 60.0,
            "path": dir.join("far.wav").to_string_lossy(),
        }),
    );
    // Export duration semantics unchanged: still a full 60 s render.
    let effective = far["effectiveDurationSeconds"]
        .as_f64()
        .expect("effectiveDurationSeconds");
    assert!(
        (effective - 60.0).abs() < 0.01,
        "explicit duration must still be honored, got {effective}"
    );
    let warning = silent_tail_warning(&far).unwrap_or_else(|| {
        panic!(
            "far-beyond durationSeconds must warn silentTailPadding, warnings={}",
            far["warnings"]
        )
    });
    let content_ends = warning["contentEndsAtSeconds"]
        .as_f64()
        .expect("contentEndsAtSeconds");
    let silent_tail = warning["silentTailSeconds"]
        .as_f64()
        .expect("silentTailSeconds");
    assert!(content_ends > 0.0 && content_ends < 30.0, "{warning}");
    assert!(silent_tail > 5.0, "{warning}");
    assert!(
        (content_ends + silent_tail - 60.0).abs() < 0.01,
        "content end + silent tail must account for the request: {warning}"
    );
    assert_eq!(warning["durationSource"], "request.durationSeconds");
    assert!(
        warning["hint"]
            .as_str()
            .is_some_and(|hint| !hint.is_empty()),
        "warning must carry a hint: {warning}"
    );

    // The same padding via explicit frames shares the one warning definition.
    let sample_rate = far["sampleRate"].as_u64().expect("sampleRate");
    let far_frames = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "frames": 60 * sample_rate,
            "path": dir.join("far-frames.wav").to_string_lossy(),
        }),
    );
    let frames_warning = silent_tail_warning(&far_frames).unwrap_or_else(|| {
        panic!(
            "far-beyond frames must warn silentTailPadding, warnings={}",
            far_frames["warnings"]
        )
    });
    assert_eq!(frames_warning["durationSource"], "request.frames");
    assert!(
        (frames_warning["silentTailSeconds"].as_f64().expect("tail") - silent_tail).abs() < 0.01,
        "{frames_warning}"
    );

    // A normal reverb-length tail past the content end must not warn.
    let normal = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": content_ends + 4.0,
            "path": dir.join("normal.wav").to_string_lossy(),
        }),
    );
    assert!(
        silent_tail_warning(&normal).is_none(),
        "normal 4 s tail must not warn, warnings={}",
        normal["warnings"]
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
