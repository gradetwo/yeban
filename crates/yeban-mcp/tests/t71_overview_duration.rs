//! T-71 / ISS-MY7ZUREV-6D8640: `get_song_overview` must not coarse-round
//! `song_meta.duration_sec` to 0.1 s or `bar_series[].time_sec` to 0.01 s
//! while the render receipt exposes exact duration (measured deviation up
//! to 44 ms at bpm 123.456). Time fields are full precision, consistent
//! with the T-70 overview-precision direction.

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
fn t71_overview_duration_and_time_sec_are_full_precision() {
    let dir = std::env::temp_dir().join(format!("yeban-t71-overview-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path: PathBuf = dir.join("precise.yeban");

    let mut project = yeban_model::samples::demo_project();
    project.bpm = 123.456;
    let assets: BTreeMap<_, _> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let bytes = write_project_container(&project, &[], &assets).expect("container");
    std::fs::write(&path, bytes).expect("write project");

    let mut domain = Domain::new();
    let _opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );

    let overview = run_tool(
        &mut domain,
        "get_song_overview",
        json!({ "scoreOnly": true, "resolution": "beat" }),
    );

    // Demo project spans 3 beats; at 123.456 BPM the exact tempo-integrated
    // duration is 3 * 60 / 123.456 s. Provider timing is f32/microsecond
    // grade, so allow 5e-6; 0.1 s quantization would report 1.5 (42 ms off).
    let duration_sec = overview["song_meta"]["duration_sec"]
        .as_f64()
        .expect("duration_sec");
    let expected_duration = 3.0 * 60.0 / 123.456;
    assert!(
        (duration_sec - expected_duration).abs() < 5e-6,
        "duration_sec must be unquantized: got {duration_sec}, expected ~{expected_duration}"
    );

    let rows = overview["bar_series"].as_array().expect("bar_series");
    assert!(rows.len() >= 2, "beat rows present: {overview}");
    // Beat 2 starts after 1 beat at 123.456 BPM: 60/123.456 s.
    // 0.01 quantization would give 0.49.
    let time_sec = rows[1]["time_sec"].as_f64().expect("time_sec");
    let expected_time = 60.0 / 123.456;
    assert!(
        (time_sec - expected_time).abs() < 5e-6,
        "bar_series time_sec must be unquantized: got {time_sec}, expected ~{expected_time}"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
