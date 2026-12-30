//! T-FIX-2020542 回归：全程自动渲染无隐式 2 秒尾；省略/0 不加尾，
//! 显式 tailSeconds 恰加 N 秒，并在回执披露 effectiveTailSeconds 与来源。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tfix-2020542-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// 1 个音符 3840 tick = 2.0 s @ 120 BPM / 960 PPQ / 48 kHz = 96000 帧。
fn seed_two_second_project(dir: &Path) -> (PathBuf, yeban_model::YebanProjectV1) {
    let path = dir.join("two_seconds.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "seed": {
                "trackCount": 1,
                "notes": [{ "pitch": 69, "startTick": 0, "durationTicks": 3840, "velocity": 100 }]
            }
        }),
    );
    let project = domain.active_project().expect("active project").clone();
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    (path, project)
}

fn open_project(path: &Path, project: yeban_model::YebanProjectV1) -> Domain {
    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(path.to_path_buf(), project, false, BTreeMap::new())
        .expect("open in-memory project");
    domain
}

#[test]
fn render_master_has_no_implicit_tail_and_discloses_explicit_tail() {
    let dir = scratch_dir("no-implicit-tail");
    let (path, project) = seed_two_second_project(&dir);
    let mut domain = open_project(&path, project);

    let default = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "wav", "path": dir.join("default.wav").display().to_string() }),
    );
    assert_eq!(default["frames"].as_u64(), Some(96_000), "{default}");
    assert_eq!(
        default["effectiveDurationSeconds"].as_f64(),
        Some(2.0),
        "{default}"
    );
    assert_eq!(
        default["durationSource"].as_str(),
        Some("auto.lastNote"),
        "{default}"
    );
    assert_eq!(
        default["effectiveTailSeconds"].as_f64(),
        Some(0.0),
        "{default}"
    );
    assert_eq!(
        default["effectiveTailSource"].as_str(),
        Some("none"),
        "{default}"
    );

    let zero = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": dir.join("zero.wav").display().to_string(),
            "tailSeconds": 0.0
        }),
    );
    assert_eq!(zero["frames"].as_u64(), Some(96_000), "{zero}");
    assert_eq!(zero["effectiveTailSeconds"].as_f64(), Some(0.0), "{zero}");
    assert_eq!(zero["effectiveTailSource"].as_str(), Some("none"), "{zero}");

    let one = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": dir.join("one.wav").display().to_string(),
            "tailSeconds": 1.0
        }),
    );
    assert_eq!(one["frames"].as_u64(), Some(144_000), "{one}");
    assert_eq!(one["effectiveDurationSeconds"].as_f64(), Some(3.0), "{one}");
    assert_eq!(one["effectiveTailSeconds"].as_f64(), Some(1.0), "{one}");
    assert_eq!(
        one["effectiveTailSource"].as_str(),
        Some("request.tailSeconds"),
        "{one}"
    );

    let five = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": dir.join("five.wav").display().to_string(),
            "tailSeconds": 5.0
        }),
    );
    assert_eq!(five["frames"].as_u64(), Some(336_000), "{five}");
    assert_eq!(
        five["effectiveDurationSeconds"].as_f64(),
        Some(7.0),
        "{five}"
    );
    assert_eq!(five["effectiveTailSeconds"].as_f64(), Some(5.0), "{five}");
    assert_eq!(
        five["effectiveTailSource"].as_str(),
        Some("request.tailSeconds"),
        "{five}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
