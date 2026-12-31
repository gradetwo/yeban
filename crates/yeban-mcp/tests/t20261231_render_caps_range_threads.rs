//! T-FIX-2020551 回归：
//! 1. `threads` 超过单次上限不得原样透传/回显，必须钳位并披露 requested/effective + warning。
//! 2. 部分区间渲染的帧上限按请求区间（+ tail）计算，不得被工程远端 placement 的整曲末端拖爆。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

const MAX_THREADS: u64 = 64;
const FAR_TICK: u64 = 99_520_000;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args))
        .unwrap_or_else(|error| panic!("{name} execute failed: {error:?}"));
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-render-caps-{tag}-{}-{}",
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
                    "durationTicks": 1920,
                    "velocity": 100
                }]
            }
        }),
    );
    domain
}

fn add_far_placement(domain: &mut Domain) {
    let query = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let track_id = query["project"]["tracks"]
        .as_object()
        .expect("tracks object")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("seeded track")
        .clone();
    let edited = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "FarPlacement",
            "autoMerge": true,
            "ops": [{
                "kind": "add",
                "note": {
                    "pitch": 60,
                    "startTick": 0,
                    "durationTicks": 480,
                    "velocity": 90
                }
            }],
            "placement": {
                "kind": "add",
                "startTick": FAR_TICK,
                "durationTicks": 1920
            }
        }),
    );
    assert_eq!(edited["warnings"], json!([]), "far placement: {edited}");
}

fn warning_with_code<'a>(data: &'a Value, code: &str) -> Option<&'a Value> {
    data["warnings"]
        .as_array()?
        .iter()
        .find(|warning| warning["code"] == json!(code))
}

fn wait_done(domain: &mut Domain, render_id: &str) -> Value {
    let started = Instant::now();
    loop {
        let status = run_tool(
            domain,
            "yeban_render_master_status",
            json!({ "renderId": render_id, "includeResult": true }),
        );
        if status["state"] == json!("done") || status["state"] == json!("failed") {
            assert_eq!(status["state"], json!("done"), "render failed: {status}");
            return status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "timeout waiting for render {render_id}; last status: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn excessive_threads_are_clamped_and_disclosed() {
    let dir = scratch_dir("threads");
    let mut domain = seed_domain(&dir);

    // 同步渲染：请求 2147483647 线程，不得原样透传/回显。
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": dir.join("threads-sync.wav").display().to_string(),
            "overwrite": true,
            "durationSeconds": 0.2,
            "threads": 2_147_483_647_u64
        }),
    );
    assert_eq!(
        data["request"]["threads"].as_u64(),
        Some(MAX_THREADS),
        "{data}"
    );
    assert_eq!(
        data["request"]["threadsRequested"].as_u64(),
        Some(2_147_483_647),
        "{data}"
    );
    let warning = warning_with_code(&data, "threadsClamped")
        .unwrap_or_else(|| panic!("clamped threads must warn: {data}"));
    assert_eq!(warning["requestedThreads"].as_u64(), Some(2_147_483_647));
    assert_eq!(warning["effectiveThreads"].as_u64(), Some(MAX_THREADS));
    assert_eq!(warning["maxThreads"].as_u64(), Some(MAX_THREADS));

    // 上限内显式值原样生效且不产生钳位 warning。
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": dir.join("threads-exact.wav").display().to_string(),
            "overwrite": true,
            "durationSeconds": 0.1,
            "threads": MAX_THREADS
        }),
    );
    assert_eq!(
        data["request"]["threads"].as_u64(),
        Some(MAX_THREADS),
        "{data}"
    );
    assert!(
        warning_with_code(&data, "threadsClamped").is_none(),
        "in-range threads must not warn: {data}"
    );

    // 异步 start 的启动回执与完成 result 同样披露 effective/requested + warning。
    let start = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "path": dir.join("threads-async.wav").display().to_string(),
            "overwrite": true,
            "durationSeconds": 0.2,
            "threads": 100_000_u64
        }),
    );
    assert_eq!(
        start["request"]["threads"].as_u64(),
        Some(MAX_THREADS),
        "{start}"
    );
    assert_eq!(
        start["request"]["threadsRequested"].as_u64(),
        Some(100_000),
        "{start}"
    );
    assert!(
        warning_with_code(&start, "threadsClamped").is_some(),
        "async start must warn clamped threads: {start}"
    );
    let render_id = start["renderId"].as_str().expect("renderId").to_owned();
    let status = wait_done(&mut domain, &render_id);
    let result = &status["result"];
    assert_eq!(
        result["request"]["threads"].as_u64(),
        Some(MAX_THREADS),
        "{result}"
    );
    assert_eq!(
        result["request"]["threadsRequested"].as_u64(),
        Some(100_000),
        "{result}"
    );
    assert!(
        warning_with_code(result, "threadsClamped").is_some(),
        "done result must warn clamped threads: {result}"
    );
}

#[test]
fn interval_render_frame_cap_uses_requested_range_not_far_project_end() {
    let dir = scratch_dir("interval");
    let mut domain = seed_domain(&dir);
    add_far_placement(&mut domain);

    let range_args = json!({
        "format": "wav",
        "path": dir.join("range-sync.wav").display().to_string(),
        "overwrite": true,
        "startTick": 0,
        "endTick": 1920
    });

    // dryRun 预览与同步渲染同一路径：远端 placement 不得让小间区渲染触发整曲帧上限。
    let preview = domain::preview(&domain, &call("yeban_render_master", range_args.clone()))
        .unwrap_or_else(|error| panic!("dryRun preview failed: {error:?}"));
    assert_eq!(preview["frames"].as_u64(), Some(48_000), "{preview}");
    assert_eq!(
        preview["renderRange"]["frames"].as_u64(),
        Some(48_000),
        "{preview}"
    );

    let data = run_tool(&mut domain, "yeban_render_master", range_args.clone());
    assert_eq!(data["frames"].as_u64(), Some(48_000), "{data}");
    assert_eq!(
        data["renderRange"]["frames"].as_u64(),
        Some(48_000),
        "{data}"
    );
    assert!(Path::new(&dir.join("range-sync.wav")).exists());

    // 异步 start 预检与后台任务同口径：提交即通过，最终 done 而非 failed。
    let async_args = json!({
        "format": "wav",
        "path": dir.join("range-async.wav").display().to_string(),
        "overwrite": true,
        "startTick": 0,
        "endTick": 1920
    });
    let start = run_tool(&mut domain, "yeban_render_master_start", async_args);
    let render_id = start["renderId"].as_str().expect("renderId").to_owned();
    let status = wait_done(&mut domain, &render_id);
    assert_eq!(
        status["result"]["frames"].as_u64(),
        Some(48_000),
        "{status}"
    );
    assert_eq!(
        status["result"]["renderRange"]["frames"].as_u64(),
        Some(48_000),
        "{status}"
    );

    // 全程渲染仍受单次上限约束，且错误提示给出区间/显式帧数的绕行方向。
    let full = domain::preview(
        &domain,
        &call(
            "yeban_render_master",
            json!({
                "format": "wav",
                "path": dir.join("full.wav").display().to_string(),
                "overwrite": true
            }),
        ),
    )
    .expect_err("full render over far placement must still hit the cap");
    let full_text = format!("{full:?}");
    assert!(full_text.contains("172800000"), "{full_text}");
    assert!(full_text.contains("startTick"), "{full_text}");
}
