//! T-70 / ISS-MY80AOMA-D19A28: `get_song_overview` must not silently quantize
//! `base_bpm` to 0.1 or `bar_series` metrics to 0.01/0.1 while query/render
//! expose full precision. Overview numbers are full precision: `base_bpm`
//! equals the project BPM exactly, derived metrics are unquantized.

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

#[test]
fn t70_overview_base_bpm_and_bar_series_are_full_precision() {
    let dir = std::env::temp_dir().join(format!("yeban-t70-overview-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path: PathBuf = dir.join("precise.yeban");

    let mut project = yeban_model::samples::demo_project();
    project.bpm = 89.999_955;
    let assets: BTreeMap<_, _> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let bytes = write_project_container(&project, &[], &assets).expect("container");
    std::fs::write(&path, bytes).expect("write project");

    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    // Query surface: full-precision BPM (the contract overview must match).
    let query_bpm = opened["project"]["bpm"]
        .as_f64()
        .unwrap_or_else(|| panic!("open summary bpm in {opened}"));
    assert_eq!(query_bpm, 89.999_955);

    let overview = run_tool(
        &mut domain,
        "get_song_overview",
        json!({ "scoreOnly": true, "resolution": "beat" }),
    );
    let base_bpm = overview["song_meta"]["base_bpm"]
        .as_f64()
        .expect("base_bpm");
    assert_eq!(
        base_bpm, query_bpm,
        "base_bpm must equal project bpm exactly, not round to 0.1 (got {base_bpm})"
    );

    let rows = overview["bar_series"].as_array().expect("bar_series");
    assert!(rows.len() >= 2, "beat rows present: {overview}");
    // Beat 2 starts after 1 beat at 89.999955 BPM: 60/89.999955 s.
    // Provider timing is microsecond-exact; 0.01 quantization would give 0.67.
    let time_sec = rows[1]["time_sec"].as_f64().expect("time_sec");
    let expected = 60.0 / 89.999_955;
    assert!(
        (time_sec - expected).abs() < 2e-6,
        "bar_series time_sec must be unquantized: got {time_sec}, expected ~{expected}"
    );
    // A normalized metric must not be snapped to the 0.01 grid.
    let tension = rows[0]["tension"].as_f64().expect("tension");
    assert!(
        (tension * 100.0 - (tension * 100.0).round()).abs() > 1e-9,
        "tension must not be quantized to 0.01 (got {tension})"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
