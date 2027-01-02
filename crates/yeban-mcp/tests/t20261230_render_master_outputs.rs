//! T-FIX-2020391 / ISS-MY860CP1-450642：`yeban_render_master` 的 `outputs[]`
//! 多集批量导出原语回归（逐项排队渲染、逐项结果、部分失败不吞其余项、
//! 空/超限/重复 path/越界区间响亮拒绝、覆盖先拒绝、旧单输出逐位兼容）。

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::{ErrorCode, ToolCall};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .unwrap_or_else(|error| panic!("parse ToolCall {name}: {error}"))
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

fn run_tool_fault(domain: &mut Domain, name: &str, args: Value) -> Fault {
    let tool_call = call(name, args);
    match domain::plan(domain, &tool_call) {
        Err(fault) => fault,
        Ok(plan) => domain::apply(domain, plan).expect_err("expected domain fault"),
    }
}

fn fault_parts(fault: &Fault) -> (ErrorCode, &str, &Value) {
    match fault {
        Fault::Domain {
            code,
            message,
            data,
        } => (
            *code,
            message.as_str(),
            data.as_ref().unwrap_or(&Value::Null),
        ),
        Fault::Impl { error } => {
            panic!("expected domain fault, got implementation error: {error:?}")
        }
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("yeban-mcp-tfix-2020391")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// 打开一份 1 轨、单音符 1920 tick（120 BPM 下 1 秒）的可渲染工程。
fn open_seed_project(dir: &Path) -> (PathBuf, Domain) {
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
    (path, domain)
}

fn output_paths(dir: &Path) -> [String; 3] {
    [
        dir.join("part-1.wav").display().to_string(),
        dir.join("part-2.wav").display().to_string(),
        dir.join("full.wav").display().to_string(),
    ]
}

fn three_outputs(paths: &[String; 3]) -> Value {
    json!([
        {"path": paths[0], "startTick": 0, "endTick": 960},
        {"path": paths[1], "startTick": 960, "endTick": 1920},
        {"path": paths[2], "startTick": 0, "endTick": 1920}
    ])
}

#[test]
fn render_master_outputs_batch_writes_three_files_and_reports_each_item() {
    let dir = scratch_dir("batch-green");
    let (_project, mut domain) = open_seed_project(&dir);
    let paths = output_paths(&dir);
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "outputs": three_outputs(&paths)
        }),
    );

    assert_eq!(data["batch"].as_bool(), Some(true), "{data}");
    assert_eq!(data["ok"].as_bool(), Some(true), "{data}");
    let outputs = data["outputs"].as_array().expect("outputs array");
    assert_eq!(outputs.len(), 3, "{data}");
    assert_eq!(data["batchSummary"]["requested"].as_u64(), Some(3));
    assert_eq!(data["batchSummary"]["succeeded"].as_u64(), Some(3));
    assert_eq!(data["batchSummary"]["failed"].as_u64(), Some(0));
    assert_eq!(data["batchSummary"]["ok"].as_bool(), Some(true));

    for (index, item) in outputs.iter().enumerate() {
        let path = Path::new(&paths[index]);
        assert_eq!(item["index"].as_u64(), Some(index as u64), "{item}");
        assert_eq!(item["path"].as_str(), Some(paths[index].as_str()));
        assert_eq!(item["success"].as_bool(), Some(true), "{item}");
        assert_eq!(item["rendered"].as_bool(), Some(true), "{item}");
        assert_eq!(item["fileWritten"].as_bool(), Some(true), "{item}");
        assert!(item["bytes"].as_u64().unwrap_or(0) > 0, "{item}");
        assert!(item["durationMs"].as_f64().is_some(), "{item}");
        assert!(
            item["sha256"].as_str().is_some_and(|v| v.len() == 64),
            "{item}"
        );
        let actual = std::fs::metadata(path)
            .unwrap_or_else(|error| panic!("missing output {}: {error}", path.display()));
        assert_eq!(item["bytes"].as_u64(), Some(actual.len()), "{item}");
        assert!(
            actual.len() > 44,
            "WAV should contain audio payload: {item}"
        );
    }

    let frames_1 = outputs[0]["frames"].as_u64().expect("frames item 0");
    let frames_2 = outputs[1]["frames"].as_u64().expect("frames item 1");
    let frames_full = outputs[2]["frames"].as_u64().expect("frames item 2");
    assert_eq!(frames_1, frames_2, "two half ranges should match");
    assert_eq!(frames_1 + frames_2, frames_full, "half + half = full");
    let schema = yeban_mcp::output_schema::for_tool("yeban_render_master")
        .expect("render_master output schema");
    yeban_mcp::output_schema::validate(&schema, &data)
        .unwrap_or_else(|violation| panic!("batch data violates output schema: {violation}"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_master_outputs_partial_failure_keeps_other_results_and_fails_overall() {
    let dir = scratch_dir("batch-partial-fail");
    let (_project, mut domain) = open_seed_project(&dir);
    let paths = output_paths(&dir);
    std::fs::write(&paths[1], b"KEEP-EXISTING").expect("seed existing target");

    let fault = run_tool_fault(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "outputs": three_outputs(&paths)
        }),
    );
    let (code, message, data) = fault_parts(&fault);
    assert_eq!(code, ErrorCode::Conflict, "{data}");
    assert!(
        message.contains("1"),
        "top-level message must state failure: {message}"
    );
    assert_eq!(data["batch"].as_bool(), Some(true), "{data}");
    assert_eq!(data["ok"].as_bool(), Some(false), "{data}");
    assert_eq!(data["rendered"].as_bool(), Some(false), "{data}");
    assert_eq!(
        data["batchSummary"]["requested"].as_u64(),
        Some(3),
        "{data}"
    );
    assert_eq!(
        data["batchSummary"]["succeeded"].as_u64(),
        Some(2),
        "{data}"
    );
    assert_eq!(data["batchSummary"]["failed"].as_u64(), Some(1), "{data}");
    assert_eq!(data["batchSummary"]["ok"].as_bool(), Some(false), "{data}");

    let outputs = data["outputs"].as_array().expect("outputs array");
    assert_eq!(outputs.len(), 3, "{data}");
    assert_eq!(outputs[0]["success"].as_bool(), Some(true), "{data}");
    assert_eq!(outputs[2]["success"].as_bool(), Some(true), "{data}");
    let failed = &outputs[1];
    assert_eq!(failed["path"].as_str(), Some(paths[1].as_str()));
    assert_eq!(failed["success"].as_bool(), Some(false), "{failed}");
    assert_eq!(failed["rendered"].as_bool(), Some(false), "{failed}");
    assert_eq!(failed["fileWritten"].as_bool(), Some(false), "{failed}");
    assert_eq!(failed["bytes"].as_u64(), Some(0), "{failed}");
    assert!(failed["durationMs"].as_f64().is_some(), "{failed}");
    assert_eq!(
        failed["reason"].as_str(),
        Some("exportTargetExists"),
        "{failed}"
    );
    assert_eq!(
        failed["error"]["code"].as_str(),
        Some("CONFLICT"),
        "{failed}"
    );

    assert!(
        Path::new(&paths[0]).exists(),
        "item 1 must still be written"
    );
    assert!(
        Path::new(&paths[2]).exists(),
        "item 3 must still be written"
    );
    assert_eq!(
        std::fs::read(&paths[1]).expect("existing target remains readable"),
        b"KEEP-EXISTING",
        "existing target must not be overwritten"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_master_outputs_rejects_empty_over_cap_and_duplicate_paths_loudly() {
    let dir = scratch_dir("batch-validation");
    let (_project, mut domain) = open_seed_project(&dir);

    let empty = run_tool_fault(
        &mut domain,
        "yeban_render_master",
        json!({"format": "wav", "outputs": []}),
    );
    let (code, _message, data) = fault_parts(&empty);
    assert_eq!(code, ErrorCode::InvalidParameterRange, "{data}");
    assert_eq!(
        data["reason"].as_str(),
        Some("renderOutputsEmpty"),
        "{data}"
    );
    assert_eq!(data["maxOutputs"].as_u64(), Some(64usize as u64));
    assert_eq!(data["minOutputs"].as_u64(), Some(1), "{data}");

    let too_many: Vec<Value> = (0..=64usize)
        .map(|index| json!({"path": dir.join(format!("over-{index}.wav")).display().to_string()}))
        .collect();
    let over = run_tool_fault(
        &mut domain,
        "yeban_render_master",
        json!({"format": "wav", "outputs": too_many}),
    );
    let (code, _message, data) = fault_parts(&over);
    assert_eq!(code, ErrorCode::InvalidParameterRange, "{data}");
    assert_eq!(
        data["reason"].as_str(),
        Some("renderOutputsLimitExceeded"),
        "{data}"
    );
    assert_eq!(data["maxOutputs"].as_u64(), Some(64usize as u64));
    assert_eq!(
        data["requestedOutputs"].as_u64(),
        Some((64usize + 1) as u64)
    );

    let duplicate_path = dir.join("dup.wav").display().to_string();
    let duplicate = run_tool_fault(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "outputs": [
                {"path": duplicate_path, "startTick": 0, "endTick": 480},
                {"path": duplicate_path, "startTick": 480, "endTick": 960}
            ]
        }),
    );
    let (code, _message, data) = fault_parts(&duplicate);
    assert_eq!(code, ErrorCode::InvalidParameterRange, "{data}");
    assert_eq!(
        data["reason"].as_str(),
        Some("renderOutputsDuplicatePath"),
        "{data}"
    );
    assert_eq!(data["firstIndex"].as_u64(), Some(0), "{data}");
    assert_eq!(data["duplicateIndex"].as_u64(), Some(1), "{data}");
    assert!(!dir.join("dup.wav").exists(), "no file may be written");

    let bad_range = run_tool_fault(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "outputs": [{
                "path": dir.join("bad-range.wav").display().to_string(),
                "startTick": 960,
                "endTick": 960
            }]
        }),
    );
    let (code, _message, data) = fault_parts(&bad_range);
    assert_eq!(code, ErrorCode::InvalidParameterRange, "{data}");
    assert_eq!(
        data["reason"].as_str(),
        Some("renderOutputsInvalidRange"),
        "{data}"
    );
    assert_eq!(data["index"].as_u64(), Some(0), "{data}");
    assert_eq!(data["startTick"].as_u64(), Some(960), "{data}");
    assert_eq!(data["endTick"].as_u64(), Some(960), "{data}");
    assert!(
        !dir.join("bad-range.wav").exists(),
        "no file may be written"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_master_outputs_rejects_scalar_selector_mix_and_async_start() {
    let dir = scratch_dir("batch-mix-async");
    let (_project, mut domain) = open_seed_project(&dir);
    let paths = output_paths(&dir);

    let mixed = run_tool_fault(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": dir.join("single.wav").display().to_string(),
            "outputs": three_outputs(&paths)
        }),
    );
    let (code, _message, data) = fault_parts(&mixed);
    assert_eq!(code, ErrorCode::InvalidParameterRange, "{data}");
    assert_eq!(
        data["reason"].as_str(),
        Some("renderOutputsWithScalarSelector"),
        "{data}"
    );
    assert_eq!(data["field"].as_str(), Some("path"), "{data}");

    // Async `yeban_render_master_start` now supports `outputs` batch cleanly.
    let started = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "outputs": three_outputs(&paths)
        }),
    );
    let render_id = started["renderId"].as_str().expect("renderId").to_owned();
    let mut final_status = json!({});
    for _ in 0..200 {
        final_status = run_tool(
            &mut domain,
            "yeban_render_master_status",
            json!({ "renderId": render_id, "includeResult": true }),
        );
        if final_status["state"].as_str() != Some("rendering") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert_eq!(
        final_status["state"].as_str(),
        Some("done"),
        "{final_status}"
    );
    assert_eq!(
        final_status["result"]["succeededCount"].as_u64(),
        Some(3),
        "{final_status}"
    );
    for path in &paths {
        assert!(
            std::path::Path::new(path).exists(),
            "async batch output missing: {path}"
        );
    }
    assert!(!dir.join("single.wav").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_master_outputs_overwrite_true_explicitly_replaces_target() {
    let dir = scratch_dir("batch-overwrite");
    let (_project, mut domain) = open_seed_project(&dir);
    let paths = output_paths(&dir);
    std::fs::write(&paths[1], b"OLD").expect("seed existing target");
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "overwrite": true,
            "outputs": three_outputs(&paths)
        }),
    );
    assert_eq!(data["ok"].as_bool(), Some(true), "{data}");
    assert_eq!(
        data["batchSummary"]["succeeded"].as_u64(),
        Some(3),
        "{data}"
    );
    let replaced = std::fs::read(&paths[1]).expect("replaced target");
    assert_ne!(replaced, b"OLD");
    assert_eq!(
        data["outputs"][1]["bytes"].as_u64(),
        Some(replaced.len() as u64)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_master_single_output_legacy_call_shape_is_unchanged() {
    let dir = scratch_dir("single-legacy");
    let (_project, mut domain) = open_seed_project(&dir);
    let path = dir.join("legacy.wav").display().to_string();
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({"format": "wav", "path": path}),
    );
    assert_eq!(data["rendered"].as_bool(), Some(true), "{data}");
    assert_eq!(data["path"].as_str(), Some(path.as_str()), "{data}");
    assert!(data["bytes"].as_u64().unwrap_or(0) > 0, "{data}");
    assert!(data["sha256"].as_str().is_some(), "{data}");
    assert!(
        data.get("outputs").is_none(),
        "legacy response must not grow outputs: {data}"
    );
    assert!(
        data.get("batch").is_none(),
        "legacy response must not grow batch: {data}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// T-FIX-2021305 / ISS-MYCCPGBG-CEB2FA：批量子项非法（扩展名与 format
/// 不符等 guard 类）必须整批预检拒绝，合法前项不得先落盘。
#[test]
fn render_master_outputs_illegal_item_rejects_whole_batch_before_any_write() {
    let dir = scratch_dir("batch-illegal-item");
    let (_project, mut domain) = open_seed_project(&dir);
    let good = dir.join("good.wav").display().to_string();
    let bad = dir.join("bad.mp3").display().to_string();
    let fault = run_tool_fault(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "outputs": [
                {"path": good, "startTick": 0, "endTick": 960},
                {"path": bad, "startTick": 960, "endTick": 1920}
            ]
        }),
    );
    let (_code, _message, data) = fault_parts(&fault);
    assert_eq!(data["index"].as_u64(), Some(1), "{data}");
    assert!(
        !Path::new(&good).exists(),
        "legal first item must not be written when a later item is illegal"
    );
    assert!(
        !Path::new(&bad).exists(),
        "illegal item must not be written"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
