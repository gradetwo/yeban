//! Batch 2 需求回归测试：REQ-06（带通侧链多段压 / DynEQ 起释音）、
//! REQ-07（独立带通谐波激励器 Exciter）、REQ-08（多轮母带目标响度对齐 + legacy-master-tanh-2x 预设）。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::effect_params;
use yeban_mcp::tools::{ErrorCode, ToolCall};
use yeban_model::container::write_project_container;
use yeban_model::{DeviceDefinition, DeviceKind, EntityId, ParameterValue};

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/req-batch2-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

#[test]
fn req06_and_req07_effect_params_and_exciter_render() {
    // REQ-06: DynEq attack/release + MultibandComp bandpass sidechain params in effect_params contract
    let all_names: Vec<&str> = effect_params::EFFECT_GROUPS
        .iter()
        .flat_map(|g| g.params.iter().map(|p| p.name))
        .collect();
    for expected in [
        "deq_attack_ms",
        "deq_release_ms",
        "mb_sc_band_lo_hz",
        "mb_sc_band_hi_hz",
        "mb_sc_duck_db",
        "exc_lo_hz",
        "exc_hi_hz",
        "exc_drive_db",
        "exc_asym",
        "exc_oversample",
        "exc_out_lo_hz",
        "exc_out_hi_hz",
        "exc_mix",
        "exc_trim_db",
        "exc_r_delay_ms",
    ] {
        assert!(
            all_names.contains(&expected),
            "missing effect param {expected} in EFFECT_GROUPS"
        );
    }

    // REQ-07: End-to-end Exciter render alters audio when exc_mix > 0
    let dir = scratch_dir("exciter");
    let proj_path = dir.join("exciter.yeban");
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy(), "create": true }),
    );
    let _ = opened;
    let proj = domain.active_project().expect("active project");
    let track_id = proj
        .tracks
        .keys()
        .find(|&&id| id != proj.master_bus_track_id)
        .expect("seed track")
        .to_string();

    let dry_wav = dir.join("dry.wav");
    let dry = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "path": dry_wav.to_string_lossy(), "format": "wav", "durationSeconds": 1.0 }),
    );
    let dry_digest = dry["masterDigest"].as_str().unwrap().to_owned();

    let mut proj_copy = domain.active_project().expect("active project").clone();
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let tid: EntityId = track_id.parse().expect("track EntityId");
    proj_copy
        .tracks
        .get_mut(&tid)
        .expect("track exists")
        .devices
        .push(DeviceDefinition {
            id: EntityId::new(),
            name: "Vocal Air Exciter".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "exc_lo_hz".to_owned(),
                    value: 1500.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "exc_hi_hz".to_owned(),
                    value: 10000.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "exc_drive_db".to_owned(),
                    value: 18.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "exc_asym".to_owned(),
                    value: 0.4,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "exc_oversample".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "exc_mix".to_owned(),
                    value: 0.6,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "exc_r_delay_ms".to_owned(),
                    value: 1.5,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        });
    let wet_proj_path = dir.join("exciter_wet.yeban");
    let bytes =
        write_project_container(&proj_copy, &[], &BTreeMap::new()).expect("write wet project");
    std::fs::write(&wet_proj_path, bytes).expect("save wet project");
    let _reopened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": wet_proj_path.to_string_lossy() }),
    );

    let wet_wav = dir.join("wet.wav");
    let wet = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "path": wet_wav.to_string_lossy(), "format": "wav", "durationSeconds": 1.0 }),
    );
    let wet_digest = wet["masterDigest"].as_str().unwrap().to_owned();
    assert_ne!(
        dry_digest, wet_digest,
        "exciter with exc_mix=0.6 should alter rendered audio"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn req08_legacy_master_preset_and_multi_pass_alignment() {
    let dir = scratch_dir("master_align");
    let proj_path = dir.join("align.yeban");
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy(), "create": true }),
    );
    let _ = opened;
    let master_id = domain
        .active_project()
        .expect("active project")
        .master_bus_track_id
        .to_string();

    // Apply legacy-master-tanh-2x preset via short alias
    let _applied = run_tool(
        &mut domain,
        "yeban_apply_preset",
        json!({ "trackId": master_id, "presetId": "legacy-master-tanh-2x" }),
    );

    // Multi-pass alignment to a reachable target (-16 LUFS, ceiling -1.0 dBTP, tol 0.1 LU)
    let aligned_wav = dir.join("aligned.wav");
    let aligned = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": aligned_wav.to_string_lossy(),
            "format": "wav",
            "durationSeconds": 2.0,
            "targetLufs": -16.0,
            "targetTruePeakDb": -1.0,
            "toleranceLu": 0.1,
            "maxPasses": 4,
            "normalize": true
        }),
    );
    let ma = &aligned["masterAlignment"];
    assert_eq!(ma["converged"], json!(true), "should converge: {ma:?}");
    let passes = ma["passes"].as_array().expect("passes array");
    assert!(!passes.is_empty() && passes.len() <= 4);
    let last_delta = passes.last().unwrap()["deltaDb"].as_f64().unwrap().abs();
    assert!(last_delta <= 0.11, "delta {last_delta} > 0.11");
    assert_eq!(
        aligned["request"]["truePeakCeilingDbtp"],
        json!(-1.0),
        "回执请求必须回显显式真峰值上限而不是默认 0.0: {}",
        aligned["request"]
    );
    assert!(
        (aligned["request"]["targetToleranceLu"]
            .as_f64()
            .expect("targetToleranceLu")
            - 0.1)
            .abs()
            < 1e-6
    );
    let warning_codes: Vec<&str> = aligned["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .filter_map(|warning| warning["code"].as_str())
        .collect();
    assert!(
        warning_codes.contains(&"normalizeIgnoredByTargetLufs"),
        "targetLufs 与 normalize 双给必须明确 warning: {warning_codes:?}"
    );
    let loudness = &aligned["loudness"];
    let before = loudness["beforeGainLufs"].as_f64().expect("beforeGainLufs");
    let measured = loudness["measuredIntegratedLufs"]
        .as_f64()
        .expect("measuredIntegratedLufs");
    let applied = loudness["appliedGainDb"].as_f64().expect("appliedGainDb");
    assert!(
        ((measured - before) - applied).abs() <= 0.02,
        "appliedGainDb 必须等于成品实测增益: before={before}, measured={measured}, applied={applied}"
    );

    // Unreachable target (-1.0 LUFS with -1.0 dBTP limiter ceiling) -> hard fail,
    // verdict=fail must NOT return success or write the output file.
    let impossible_wav = dir.join("impossible.wav");
    let impossible_call = ToolCall::from_params(Some(&json!({
        "name": "yeban_render_master",
        "arguments": {
            "path": impossible_wav.to_string_lossy(),
            "format": "wav",
            "durationSeconds": 2.0,
            "targetLufs": -1.0,
            "targetTruePeakDb": -1.0,
            "toleranceLu": 0.05,
            "maxPasses": 3,
            "normalize": true
        }
    })))
    .expect("parse ToolCall");
    let err = domain::plan(&domain, &impossible_call)
        .expect_err("verdict=fail 的不可达目标必须任务失败而不是 ok 落盘");
    let Fault::Domain { code, data, .. } = err else {
        panic!("应为领域失败 RenderFailed: {err:?}");
    };
    assert_eq!(code, ErrorCode::RenderFailed);
    let data = data.expect("failure data");
    assert!(
        matches!(
            data["reason"].as_str(),
            Some("truePeakCeilingConflict" | "truePeakCeilingBound" | "maxPassesReached")
        ),
        "unexpected failure reason: {data}"
    );
    assert_eq!(data["outputWritten"], json!(false), "{data}");
    assert_eq!(data["loudness"]["verdict"], json!("fail"), "{data}");
    assert_eq!(data["masterAlignment"]["converged"], json!(false), "{data}");
    assert!(data["masterAlignment"]["reason"].is_string(), "{data}");
    assert!(data["masterAlignment"]["advice"].is_string(), "{data}");
    let fail_warnings: Vec<&str> = data["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .filter_map(|warning| warning["code"].as_str())
        .collect();
    assert!(
        fail_warnings.contains(&"normalizeIgnoredByTargetLufs"),
        "{fail_warnings:?}"
    );
    assert!(
        fail_warnings.contains(&"masterAlignmentNotConverged"),
        "{fail_warnings:?}"
    );
    assert!(!impossible_wav.exists(), "失败时不得写出成品文件");

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
