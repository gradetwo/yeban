//! T-FIX-2020319: 异步母带渲染队列修复回归：
//! - `yeban_render_master_start` 入队即返、默认并发=1（FIFO），阻塞不随队列深度增长；
//! - 5 段批量异步总墙钟不劣于同机串行同步；
//! - `yeban_render_master_cancel` 排队中取消：终态可查、不落盘；运行中/终态/未知响亮拒绝；
//! - `done` 状态默认 result 瘦身（显式 `resultSlim`），`includeResult:true` 取回完整 result。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::{self, ToolCall};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

/// 完整回执（成功 `{status,data}` / 领域失败 `{status,error}`）。
fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20261229-render-async-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_seed_project(domain: &mut Domain, tag: &str, notes: Option<u64>) -> PathBuf {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut seed = json!({ "trackCount": 1 });
    if let Some(count) = notes {
        let list: Vec<Value> = (0..count)
            .map(|index| {
                json!({
                    "pitch": 48 + (index % 24) as u8,
                    "startTick": index * 480,
                    "durationTicks": 480,
                    "velocity": 96
                })
            })
            .collect();
        seed["notes"] = Value::Array(list);
    }
    let _ = run_tool(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": seed }),
    );
    dir
}

fn wait_status(
    domain: &mut Domain,
    render_id: &str,
    timeout: Duration,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let started = Instant::now();
    loop {
        let status = run_tool(
            domain,
            "yeban_render_master_status",
            json!({ "renderId": render_id }),
        );
        if predicate(&status) {
            return status;
        }
        assert!(
            started.elapsed() < timeout,
            "timeout waiting for render {render_id}; last status: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn async_render_start_cancel_slim_and_fifo_batch_contract() {
    assert_eq!(tools::TOOL_COUNT, 62);
    assert!(tools::tool("yeban_render_master_cancel").is_some());

    // ---------- 1) 排队取消不落盘 + 运行中/终态响亮拒绝 ----------
    let mut cancel_domain = Domain::new();
    let cancel_dir = open_seed_project(&mut cancel_domain, "cancel", Some(64));
    let running_path = cancel_dir.join("cancel-running.wav");
    let queued_path = cancel_dir.join("cancel-queued.wav");
    let first = run_tool(
        &mut cancel_domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": running_path.to_string_lossy() }),
    );
    assert_eq!(first["queue"]["limit"], 1);
    let running_id = first["renderId"].as_str().expect("renderId").to_owned();
    let running_status = wait_status(
        &mut cancel_domain,
        &running_id,
        Duration::from_secs(10),
        |status| status["phase"] == json!("master") || status["phase"] == json!("contributions"),
    );
    assert_eq!(running_status["state"], json!("rendering"));

    let second = run_tool(
        &mut cancel_domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": queued_path.to_string_lossy() }),
    );
    let queued_id = second["renderId"].as_str().expect("renderId").to_owned();
    assert_eq!(second["state"], json!("rendering"));
    assert_eq!(second["phase"], json!("queued"), "{second}");
    assert_eq!(second["queue"]["limit"], 1);

    let cancelled = run_tool(
        &mut cancel_domain,
        "yeban_render_master_cancel",
        json!({ "renderId": queued_id }),
    );
    assert_eq!(cancelled["renderId"], json!(queued_id));
    assert_eq!(cancelled["state"], json!("cancelled"));
    assert_eq!(cancelled["phase"], json!("cancelled"));
    assert_eq!(cancelled["wasQueued"], json!(true));
    assert_eq!(cancelled["fileWritten"], json!(false));
    assert!(
        !queued_path.exists(),
        "cancelled queued render must not write file"
    );

    let queued_status = run_tool(
        &mut cancel_domain,
        "yeban_render_master_status",
        json!({ "renderId": queued_id }),
    );
    assert_eq!(queued_status["state"], json!("cancelled"));
    assert_eq!(queued_status["phase"], json!("cancelled"));
    assert_eq!(
        queued_status["reason"]["data"]["reason"],
        json!("renderCancelled")
    );
    assert_eq!(queued_status["reason"]["data"]["fileWritten"], json!(false));
    assert_eq!(queued_status["queue"]["position"], Value::Null);
    assert!(queued_status.get("result").is_none());

    let cancel_again = run_result(
        &mut cancel_domain,
        "yeban_render_master_cancel",
        json!({ "renderId": queued_id }),
    );
    assert_eq!(cancel_again["status"], json!("error"), "{cancel_again}");
    assert_eq!(cancel_again["error"]["code"], json!("CONFLICT"));
    assert_eq!(
        cancel_again["error"]["data"]["reason"],
        json!("renderAlreadyTerminal")
    );

    // 运行中的任务必须响亮拒绝取消（只支持排队中取消，避免半成品文件/状态歧义）。
    let running_still = run_tool(
        &mut cancel_domain,
        "yeban_render_master_status",
        json!({ "renderId": running_id }),
    );
    if running_still["state"] == json!("rendering") {
        let reject_running = run_result(
            &mut cancel_domain,
            "yeban_render_master_cancel",
            json!({ "renderId": running_id }),
        );
        assert_eq!(reject_running["status"], json!("error"), "{reject_running}");
        assert_eq!(reject_running["error"]["code"], json!("CONFLICT"));
        assert_eq!(
            reject_running["error"]["data"]["reason"],
            json!("renderCancelOnlyQueued")
        );
    }
    let unknown = run_result(
        &mut cancel_domain,
        "yeban_render_master_cancel",
        json!({ "renderId": "01ARZ3NDEKTSV4RRFFQ69G5FAV" }),
    );
    assert_eq!(unknown["status"], json!("error"), "{unknown}");
    assert_eq!(unknown["error"]["code"], json!("ENTITY_NOT_FOUND"));
    assert_eq!(unknown["error"]["data"]["reason"], json!("renderNotFound"));

    // 让运行中的任务自然完成，验证终态后再取消被响亮拒绝。
    let done_running = wait_status(
        &mut cancel_domain,
        &running_id,
        Duration::from_secs(120),
        |status| status["state"] == json!("done") || status["state"] == json!("failed"),
    );
    assert_eq!(done_running["state"], json!("done"), "{done_running}");
    assert!(
        running_path.exists(),
        "running task should complete and write its file"
    );
    let cancel_done = run_result(
        &mut cancel_domain,
        "yeban_render_master_cancel",
        json!({ "renderId": running_id }),
    );
    assert_eq!(cancel_done["status"], json!("error"), "{cancel_done}");
    assert_eq!(cancel_done["error"]["code"], json!("CONFLICT"));
    assert_eq!(
        cancel_done["error"]["data"]["reason"],
        json!("renderAlreadyTerminal")
    );

    // ---------- 2) start 阻塞曲线 + 5 段批量异步 vs 串行同步墙钟 ----------
    let mut perf_domain = Domain::new();
    let perf_dir = open_seed_project(&mut perf_domain, "perf", None);

    let mut serial_ms = Vec::with_capacity(5);
    let serial_wall = Instant::now();
    for index in 0..5 {
        let output = perf_dir.join(format!("serial-{index}.wav"));
        let started = Instant::now();
        let rendered = run_tool(
            &mut perf_domain,
            "yeban_render_master",
            json!({ "format": "wav", "path": output.to_string_lossy() }),
        );
        assert_eq!(rendered["rendered"], json!(true));
        assert!(output.exists());
        serial_ms.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    let serial_total_ms = serial_wall.elapsed().as_secs_f64() * 1000.0;

    let mut start_ms = Vec::with_capacity(5);
    let mut async_ids = Vec::with_capacity(5);
    let mut async_paths = Vec::with_capacity(5);
    let async_wall = Instant::now();
    for index in 0..5 {
        let output = perf_dir.join(format!("async-{index}.wav"));
        let started = Instant::now();
        let response = run_tool(
            &mut perf_domain,
            "yeban_render_master_start",
            json!({ "format": "wav", "path": output.to_string_lossy() }),
        );
        start_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(response["queue"]["limit"], 1, "{response}");
        assert_eq!(response["state"], json!("rendering"));
        assert_eq!(response["cancelTool"], json!("yeban_render_master_cancel"));
        async_ids.push(response["renderId"].as_str().expect("renderId").to_owned());
        async_paths.push(output);
    }
    let mut done_snapshots = Vec::with_capacity(5);
    for (index, id) in async_ids.iter().enumerate() {
        let snapshot = wait_status(&mut perf_domain, id, Duration::from_secs(180), |status| {
            status["state"] == json!("done") || status["state"] == json!("failed")
        });
        assert_eq!(
            snapshot["state"],
            json!("done"),
            "async[{index}]: {snapshot}"
        );
        assert!(async_paths[index].exists());
        done_snapshots.push(snapshot);
    }
    let async_total_ms = async_wall.elapsed().as_secs_f64() * 1000.0;

    let max_start_ms = start_ms.iter().copied().fold(0.0_f64, f64::max);
    let mut sorted_starts = start_ms.clone();
    sorted_starts.sort_by(f64::total_cmp);
    let p95_start_ms = sorted_starts[4]; // n=5 -> max is p95 conservative
    eprintln!(
        "render async metrics: serial_ms={serial_ms:?} serial_total_ms={serial_total_ms:.2} \
         start_ms={start_ms:?} p95_start_ms={p95_start_ms:.2} max_start_ms={max_start_ms:.2} \
         async_total_ms={async_total_ms:.2}"
    );
    assert!(
        max_start_ms < 50.0,
        "render_master_start must be non-blocking (<50ms) even at queue depth up to 4; got {start_ms:?}"
    );
    assert!(
        start_ms[4] <= start_ms[0] + 20.0,
        "start latency must not grow with queue depth; got {start_ms:?}"
    );
    assert!(
        async_total_ms <= serial_total_ms + 250.0,
        "5-render async batch wall ({async_total_ms:.2}ms) must not be worse than serial sync \
         ({serial_total_ms:.2}ms); start_ms={start_ms:?}"
    );
    assert!(
        async_total_ms <= serial_total_ms * 1.15 + 50.0,
        "5-render async batch wall ({async_total_ms:.2}ms) should stay near serial \
         ({serial_total_ms:.2}ms)"
    );

    // ---------- 2b) 大资产池 start：Arc COW 快照不应复制 128MB 字节 ----------
    let _big_asset = perf_domain
        .put_asset(vec![0_u8; 128 * 1024 * 1024])
        .expect("put 128MB asset");
    let big_path = perf_dir.join("async-big-asset.wav");
    let big_started = Instant::now();
    let big_response = run_tool(
        &mut perf_domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": big_path.to_string_lossy() }),
    );
    let big_start_ms = big_started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(big_response["queue"]["limit"], 1, "{big_response}");
    let big_id = big_response["renderId"]
        .as_str()
        .expect("big renderId")
        .to_owned();
    let big_done = wait_status(
        &mut perf_domain,
        &big_id,
        Duration::from_secs(180),
        |status| status["state"] == json!("done") || status["state"] == json!("failed"),
    );
    assert_eq!(big_done["state"], json!("done"), "{big_done}");
    assert!(big_path.exists());
    eprintln!("128MB asset start_ms = {big_start_ms:.3}");
    assert!(
        big_start_ms < 50.0,
        "start with a 128MB CAS asset pool must stay non-blocking via Arc COW, got {big_start_ms:.3}ms"
    );

    // ---------- 3) done status 默认瘦身 + includeResult:true 取回完整 ----------
    let done_id = &async_ids[0];
    let slim = run_tool(
        &mut perf_domain,
        "yeban_render_master_status",
        json!({ "renderId": done_id }),
    );
    assert_eq!(slim["state"], json!("done"));
    assert_eq!(slim["resultSlim"], json!(true));
    assert_eq!(
        slim["result"]["path"],
        json!(async_paths[0].to_string_lossy())
    );
    assert!(slim["result"]["sha256"].is_string());
    assert!(slim["result"]["masterDigest"].is_string());
    assert!(
        slim["result"].get("sources").is_none(),
        "slim result must omit sources"
    );
    let slim_chars = serde_json::to_string(&slim)
        .expect("serialize slim")
        .chars()
        .count();
    assert!(
        slim_chars < 4000,
        "slim done status should stay compact, got {slim_chars} chars"
    );

    let full = run_tool(
        &mut perf_domain,
        "yeban_render_master_status",
        json!({ "renderId": done_id, "includeResult": true }),
    );
    assert_eq!(full["state"], json!("done"));
    assert!(full.get("resultSlim").is_none());
    assert!(full["result"]["sources"].is_array(), "{full}");
    let full_chars = serde_json::to_string(&full)
        .expect("serialize full")
        .chars()
        .count();
    eprintln!(
        "status chars: slim={slim_chars} full={full_chars} resultCharsFull={}",
        slim["resultCharsFull"]
    );
    assert!(
        full_chars > slim_chars * 3,
        "default done status ({slim_chars} chars) must be far smaller than includeResult:true ({full_chars} chars)"
    );
    // 已完成任务的结果快照仍与同步输出 sha256 一致（取独立同步生成的 serial-0 不应假定相同，
    // 这里核对异步 done 的完整 result 与瘦身摘要同源）。
    assert_eq!(full["result"]["sha256"], slim["result"]["sha256"]);
    assert_eq!(done_snapshots[0]["state"], json!("done"));
}
