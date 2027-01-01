//! T-FIX-2020732 (ISS-MYAE5WMN-253DBD) 定向回归：
//! 1) 多轮母带对齐（maxPasses / toleranceLu / targetTruePeakDb）不得吞掉
//!    normalize 与 autoHeadroomPeakDb 的覆盖告警，同步渲染与 dryRun 预览同口径；
//! 2) render 回执 request/effective 参数必须回显实际生效的容差与真峰值上限。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_json(dispatcher: &mut Dispatcher, id: &str, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
    .to_string();
    dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response")
        .result
        .expect("result")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020732-{tag}-{}-{}",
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

fn open_with_audio(dispatcher: &mut Dispatcher, dir: &Path) -> Value {
    let path = dir.join("proj.yeban");
    let opened = call_json(
        dispatcher,
        "open",
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
    );
    assert_eq!(opened["status"], json!("success"), "open: {opened}");
    let query = call_json(
        dispatcher,
        "query",
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["data"]["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let track_id = query["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("seeded track")
        .clone();
    let edit = call_json(
        dispatcher,
        "edit",
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "create": true, "clipName": "LeadClip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 69, "startTick": 0,
                      "durationTicks": 7680, "velocity": 100 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 7680 }
        }),
    );
    assert_eq!(edit["status"], json!("success"), "edit: {edit}");
    opened["data"].clone()
}

fn render(dispatcher: &mut Dispatcher, id: &str, dir: &Path, extra: Value) -> Value {
    let path = dir.join(format!("{id}.wav"));
    let mut args = json!({
        "format": "wav",
        "frames": 48000,
        "path": path.to_string_lossy(),
    });
    let base = args.as_object_mut().expect("object");
    for (key, value) in extra.as_object().expect("extra object") {
        base.insert(key.clone(), value.clone());
    }
    let result = call_json(dispatcher, id, "yeban_render_master", args);
    assert_eq!(result["status"], json!("success"), "render {id}: {result}");
    result["data"].clone()
}

fn assert_f32_echo(value: &Value, expected: f64, label: &str) {
    let actual = value
        .as_f64()
        .unwrap_or_else(|| panic!("{label}: not a number: {value}"));
    assert!(
        (actual - expected).abs() < 1e-5,
        "{label}: expected {expected}, got {actual}"
    );
}

fn warning_codes(data: &Value) -> Vec<String> {
    data["warnings"]
        .as_array()
        .or_else(|| data["preview"]["warnings"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|warning| warning["code"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn multipass_keeps_normalize_and_headroom_override_warnings() {
    let dir = scratch_dir("warnings");
    let mut dispatcher = new_dispatcher();
    let _ = open_with_audio(&mut dispatcher, &dir);

    let single_norm = render(
        &mut dispatcher,
        "single-norm",
        &dir,
        json!({ "normalize": true, "targetLufs": -14.0 }),
    );
    assert!(
        warning_codes(&single_norm)
            .iter()
            .any(|c| c == "normalizeIgnoredByTargetLufs"),
        "single-pass normalize warning missing: {single_norm}"
    );

    let multi_norm = render(
        &mut dispatcher,
        "multi-norm",
        &dir,
        json!({ "normalize": true, "targetLufs": -14.0, "maxPasses": 8 }),
    );
    assert!(
        warning_codes(&multi_norm)
            .iter()
            .any(|c| c == "normalizeIgnoredByTargetLufs"),
        "multipass normalize warning missing: {multi_norm}"
    );

    let single_headroom = render(
        &mut dispatcher,
        "single-headroom",
        &dir,
        json!({ "normalize": true, "targetLufs": -14.0, "autoHeadroomPeakDb": -6.0 }),
    );
    assert!(
        warning_codes(&single_headroom)
            .iter()
            .any(|c| c == "normalizeOverridesHeadroom"),
        "single-pass headroom warning missing: {single_headroom}"
    );

    // 三种多轮触发都必须保留两条覆盖告警。
    let triggers = [
        ("max-passes", json!({ "maxPasses": 8 })),
        ("tolerance-lu", json!({ "toleranceLu": 0.1 })),
        ("target-true-peak", json!({ "targetTruePeakDb": -3.0 })),
    ];
    for (tag, trigger) in triggers {
        let mut args = json!({
            "normalize": true,
            "targetLufs": -14.0,
            "autoHeadroomPeakDb": -6.0
        });
        for (key, value) in trigger.as_object().expect("trigger") {
            args.as_object_mut()
                .expect("args")
                .insert(key.clone(), value.clone());
        }
        let data = render(
            &mut dispatcher,
            &format!("multi-headroom-{tag}"),
            &dir,
            args,
        );
        let codes = warning_codes(&data);
        assert!(
            codes.iter().any(|c| c == "normalizeIgnoredByTargetLufs"),
            "{tag}: normalize warning missing: {data}"
        );
        assert!(
            codes.iter().any(|c| c == "normalizeOverridesHeadroom"),
            "{tag}: headroom warning missing: {data}"
        );
    }

    // sync dryRun 预览与真实多轮渲染同口径披露两条覆盖告警。
    let preview = render(
        &mut dispatcher,
        "dryrun-multi-headroom",
        &dir,
        json!({
            "normalize": true,
            "targetLufs": -14.0,
            "autoHeadroomPeakDb": -6.0,
            "maxPasses": 8,
            "dryRun": true
        }),
    );
    let preview_codes = warning_codes(&preview);
    assert!(
        preview_codes
            .iter()
            .any(|c| c == "normalizeIgnoredByTargetLufs"),
        "dryRun normalize warning missing: {preview}"
    );
    assert!(
        preview_codes
            .iter()
            .any(|c| c == "normalizeOverridesHeadroom"),
        "dryRun headroom warning missing: {preview}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_receipt_echoes_effective_supplied_mastering_params() {
    let dir = scratch_dir("echo");
    let mut dispatcher = new_dispatcher();
    let _ = open_with_audio(&mut dispatcher, &dir);

    let supplied = render(
        &mut dispatcher,
        "supplied",
        &dir,
        json!({
            "targetLufs": -14.0,
            "toleranceLu": 0.1,
            "targetTruePeakDb": -3.0,
            "maxPasses": 8
        }),
    );
    assert_f32_echo(
        &supplied["request"]["targetToleranceLu"],
        0.1,
        "request targetToleranceLu",
    );
    assert_f32_echo(
        &supplied["request"]["truePeakCeilingDbtp"],
        -3.0,
        "request truePeakCeilingDbtp",
    );
    assert_f32_echo(
        &supplied["loudness"]["toleranceLu"],
        0.1,
        "loudness toleranceLu",
    );
    assert_f32_echo(
        &supplied["loudness"]["truePeakCeilingDbtp"],
        -3.0,
        "loudness truePeakCeilingDbtp",
    );
    assert_f32_echo(
        &supplied["masterAlignment"]["toleranceLu"],
        0.1,
        "masterAlignment toleranceLu",
    );
    assert_f32_echo(
        &supplied["masterAlignment"]["targetTruePeakDb"],
        -3.0,
        "masterAlignment targetTruePeakDb",
    );

    let defaulted = render(
        &mut dispatcher,
        "defaulted",
        &dir,
        json!({ "targetLufs": -14.0, "maxPasses": 8 }),
    );
    assert_f32_echo(
        &defaulted["request"]["targetToleranceLu"],
        0.5,
        "default request targetToleranceLu",
    );
    assert_f32_echo(
        &defaulted["request"]["truePeakCeilingDbtp"],
        -1.0,
        "default request truePeakCeilingDbtp",
    );
    assert_f32_echo(
        &defaulted["loudness"]["toleranceLu"],
        0.5,
        "default loudness toleranceLu",
    );
    assert_f32_echo(
        &defaulted["loudness"]["truePeakCeilingDbtp"],
        -1.0,
        "default loudness truePeakCeilingDbtp",
    );
    assert_f32_echo(
        &defaulted["masterAlignment"]["toleranceLu"],
        0.5,
        "default masterAlignment toleranceLu",
    );
    assert_f32_echo(
        &defaulted["masterAlignment"]["targetTruePeakDb"],
        -1.0,
        "default masterAlignment targetTruePeakDb",
    );

    // 异步 start 回执同样回显 supplied 容差/真峰值上限。
    let async_path = dir.join("async-supplied.wav");
    let started = call_json(
        &mut dispatcher,
        "async-start",
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "frames": 48000,
            "path": async_path.to_string_lossy(),
            "targetLufs": -14.0,
            "toleranceLu": 2.0,
            "targetTruePeakDb": -6.0,
            "maxPasses": 2
        }),
    );
    assert_eq!(
        started["status"],
        json!("success"),
        "async start: {started}"
    );
    assert_f32_echo(
        &started["data"]["request"]["targetToleranceLu"],
        2.0,
        "async request targetToleranceLu",
    );
    assert_f32_echo(
        &started["data"]["request"]["truePeakCeilingDbtp"],
        -6.0,
        "async request truePeakCeilingDbtp",
    );
    let render_id = started["data"]["renderId"]
        .as_str()
        .expect("renderId")
        .to_owned();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let status = call_json(
            &mut dispatcher,
            "async-status",
            "yeban_render_master_status",
            json!({ "renderId": render_id }),
        );
        assert_eq!(status["status"], json!("success"), "async status: {status}");
        if status["data"]["state"] != json!("rendering") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "async render did not finish: {status}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
