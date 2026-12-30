//! T-FIX-2020591 回归：tailSeconds 不得绕过单次渲染帧上限；
//! preRollSeconds 是内部预热（不落盘）必须在回执里响亮披露实际预滚帧数。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::YebanProjectV1;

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

/// 只跑 plan（不 apply）：异步 start 的 plan 做时长预检，超限必须在这里拒，
/// 且绝不真的启动一小时渲染。
fn plan_err(domain: &Domain, name: &str, args: Value) -> String {
    match domain::plan(domain, &call(name, args)) {
        Err(error) => format!("{error:?}"),
        Ok(_) => panic!("{name} plan unexpectedly succeeded"),
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tfix-2020591-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn seed_domain(dir: &Path) -> Domain {
    let path = dir.join("song.yeban");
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
    let project: YebanProjectV1 = domain.active_project().expect("active project").clone();
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(path, project, false, BTreeMap::new())
        .expect("open in-memory project");
    domain
}

#[test]
fn tail_seconds_count_toward_single_render_frame_ceiling() {
    let dir = scratch_dir("tail-cap");
    let domain = seed_domain(&dir);
    let out = dir.join("cap.wav").display().to_string();

    // 3600s + 30s tail = 174240000 帧 > maxFrames 172800000，必须拒（异步预检）。
    let err = plan_err(
        &domain,
        "yeban_render_master_start",
        json!({
            "format": "wav", "path": out, "overwrite": true,
            "durationSeconds": 3600, "tailSeconds": 30
        }),
    );
    assert!(err.contains("174240000"), "{err}");
    assert!(err.contains("172800000"), "{err}");

    // frames 形态同理。
    let err = plan_err(
        &domain,
        "yeban_render_master_start",
        json!({
            "format": "wav", "path": out, "overwrite": true,
            "frames": 172800000_u64, "tailSeconds": 30
        }),
    );
    assert!(err.contains("174240000"), "{err}");

    // 192 kHz：900s + 30s tail = 178560000 > 上限。
    let err = plan_err(
        &domain,
        "yeban_render_master_start",
        json!({
            "format": "wav", "path": out, "overwrite": true,
            "sampleRate": 192000, "durationSeconds": 900, "tailSeconds": 30
        }),
    );
    assert!(err.contains("178560000"), "{err}");

    // 同步入口在参数校验阶段就拒（不进渲染）。
    let err = plan_err(
        &domain,
        "yeban_render_master",
        json!({
            "format": "wav", "path": out, "overwrite": true,
            "durationSeconds": 3600, "tailSeconds": 30
        }),
    );
    assert!(err.contains("174240000"), "{err}");

    // 边界：3570s + 30s tail 恰好等于上限，plan 通过（不 apply，不真渲）。
    let plan = domain::plan(
        &domain,
        &call(
            "yeban_render_master_start",
            json!({
                "format": "wav", "path": out, "overwrite": true,
                "durationSeconds": 3570, "tailSeconds": 30
            }),
        ),
    );
    assert!(plan.is_ok(), "{plan:?}");
}

#[test]
fn pre_roll_is_disclosed_as_internal_warm_up_not_output_silence() {
    let dir = scratch_dir("preroll");
    let mut domain = seed_domain(&dir);

    // 区间 960..1920 ticks @120bpm = 0.5s = 24000 帧，起点帧 24000。
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": dir.join("range-pre1.wav").display().to_string(),
            "overwrite": true,
            "startTick": 960, "endTick": 1920, "preRollSeconds": 1
        }),
    );
    assert_eq!(data["frames"].as_u64(), Some(24_000), "{data}");
    let pre = &data["preRoll"];
    assert_eq!(
        pre["mode"].as_str(),
        Some("internalWarmUpDiscarded"),
        "{data}"
    );
    assert_eq!(pre["outputFramesAdded"].as_u64(), Some(0), "{data}");
    // 请求 1s = 48000 帧，但起点前只有 24000 帧，实际预滚钳到起点。
    assert_eq!(pre["appliedFrames"].as_u64(), Some(24_000), "{data}");
    assert_eq!(pre["effectiveSeconds"].as_f64(), Some(1.0), "{data}");

    // 省略 preRollSeconds：默认 2.0s 生效且回执明说（不再只回显 null）。
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": dir.join("range-pre-omit.wav").display().to_string(),
            "overwrite": true,
            "startTick": 960, "endTick": 1920
        }),
    );
    assert_eq!(data["frames"].as_u64(), Some(24_000), "{data}");
    assert_eq!(
        data["preRoll"]["effectiveSeconds"].as_f64(),
        Some(2.0),
        "{data}"
    );
    assert_eq!(
        data["preRoll"]["appliedFrames"].as_u64(),
        Some(24_000),
        "{data}"
    );
    assert_eq!(
        data["preRoll"]["outputFramesAdded"].as_u64(),
        Some(0),
        "{data}"
    );

    // preRollSeconds=0：明确关闭，appliedFrames=0。
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": dir.join("range-pre0.wav").display().to_string(),
            "overwrite": true,
            "startTick": 960, "endTick": 1920, "preRollSeconds": 0
        }),
    );
    assert_eq!(data["preRoll"]["appliedFrames"].as_u64(), Some(0), "{data}");

    // 全程渲染显式给 preRollSeconds：不生效也必须披露，而不是静默忽略。
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": dir.join("full-pre.wav").display().to_string(),
            "overwrite": true,
            "preRollSeconds": 5
        }),
    );
    assert_eq!(data["preRoll"]["appliedFrames"].as_u64(), Some(0), "{data}");
    assert_eq!(
        data["preRoll"]["outputFramesAdded"].as_u64(),
        Some(0),
        "{data}"
    );
}
