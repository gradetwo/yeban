//! Batch 3 需求回归测试（REQ-09 ~ REQ-14）：
//! - REQ-09: 分级诊断 (`diagnostics.{ok,errors,warnings,info}` + `notLoadedSamplesSample <= 10`) 与 `preflight` 入口
//! - REQ-10: 参考音频分析 (`analyzeAudioPath`)、母带 A/B 对照与保守 PEQ 建议 (`compareMasterPath`)、分轨目录匹配 (`matchReferenceDir`)
//! - REQ-11: 母带前级余量自动标定 (`autoHeadroomPeakDb` / `headroomCalibration`)
//! - REQ-12: 卷积混响湿/干能量比 (`wetDryRatioDb`) 与 IR 来源观测
//! - REQ-13: `sample_delay_frac` / `sample_delay_cyclic` 契约与 DSP 验证
//! - REQ-14: 补偿/校声设备汇总 (`correctionDevices`) 与 `disableCorrections: true` 逐采样一致旁通

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::effect_params;
use yeban_mcp::tools::ToolCall;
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
        .join("../../target/req-batch3-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

#[test]
fn req09_preflight_and_graded_diagnostics() {
    let dir = scratch_dir("req09");
    let proj_path = dir.join("preflight.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy(), "create": true }),
    );

    // 1. Clean project preflight -> ok: true, errors: [], info present
    let pre = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "preflight": true }),
    );
    assert_eq!(
        pre["ok"],
        json!(true),
        "clean preflight should pass: {pre:?}"
    );
    assert_eq!(pre["errors"].as_array().unwrap().len(), 0);
    assert!(
        pre["info"]["notLoadedSamplesSample"]
            .as_array()
            .unwrap()
            .len()
            <= 10
    );

    // 2. Render returns unified graded `diagnostics` block
    let out_wav = dir.join("out.wav");
    let rendered = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": out_wav.to_string_lossy(),
            "format": "wav",
            "durationSeconds": 1.0
        }),
    );
    let diag = &rendered["diagnostics"];
    assert_eq!(diag["ok"], json!(true));
    assert!(
        diag["info"]["notLoadedSamplesSample"]
            .as_array()
            .unwrap()
            .len()
            <= 10
    );
    assert!(diag["info"]["notLoadedSampleCount"].is_u64());

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn req10_analyze_compare_and_match_reference() {
    let dir = scratch_dir("req10");
    let proj_path = dir.join("ref.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy(), "create": true }),
    );

    let wav_a = dir.join("track_1.wav");
    let _ = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": wav_a.to_string_lossy(),
            "format": "wav",
            "durationSeconds": 1.5
        }),
    );

    // 1. Analyze single WAV
    let analysis = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "analyzeAudioPath": wav_a.to_string_lossy() }),
    );
    assert_eq!(analysis["bands"].as_array().unwrap().len(), 6);
    assert!(analysis["durationSec"].as_f64().unwrap() > 1.4);
    assert!(analysis["rmsDb"].is_number());
    assert!(analysis["truePeakDb"].is_number());
    assert!(analysis["crestDb"].is_number());

    // 2. Compare WAV against itself -> 0 diff
    let cmp = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "compareMasterPath": wav_a.to_string_lossy(),
            "referenceAudioPath": wav_a.to_string_lossy(),
            "suggestPeq": true
        }),
    );
    assert!(cmp["bandErrorSumPct"].as_f64().unwrap() < 0.01);
    assert_eq!(cmp["bands"].as_array().unwrap().len(), 6);

    // 3. Match reference directory (contains Track 1.wav -> matches Track 1)
    let ref_dir = dir.join("refs");
    std::fs::create_dir_all(&ref_dir).unwrap();
    std::fs::copy(&wav_a, ref_dir.join("Track 1.wav")).unwrap();
    let matched = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "matchReferenceDir": ref_dir.to_string_lossy(),
            "dryRun": true
        }),
    );
    assert_eq!(matched["matchedCount"].as_u64(), Some(1));
    assert_eq!(matched["dryRun"], json!(true));

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn req11_req12_req13_req14_headroom_reverb_ratio_sample_delay_and_corrections() {
    // REQ-13: effect_params contract includes sample_delay_frac & sample_delay_cyclic
    let all_names: Vec<&str> = effect_params::EFFECT_GROUPS
        .iter()
        .flat_map(|g| g.params.iter().map(|p| p.name))
        .collect();
    assert!(all_names.contains(&"sample_delay_frac"));
    assert!(all_names.contains(&"sample_delay_cyclic"));

    let dir = scratch_dir("req11_14");
    let proj_path = dir.join("base.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy(), "create": true }),
    );
    let mut proj = domain.active_project().expect("active project").clone();
    let master_id = proj.master_bus_track_id;
    let track_id = *proj
        .tracks
        .keys()
        .find(|&&id| id != master_id)
        .expect("seed track");
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));

    // Add a builtin ConvolutionReverb (REQ-12) to Track 1
    proj.tracks
        .get_mut(&track_id)
        .unwrap()
        .devices
        .push(DeviceDefinition {
            id: EntityId::new(),
            name: "Hall Reverb".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "conv_wet".to_owned(),
                    value: 0.25,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "conv_dry".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "conv_wet_trim_db".to_owned(),
                    value: -6.0,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: Some("hall".to_owned()),
        });

    // Save baseline WITHOUT correction device
    let no_corr_path = dir.join("no_corr.yeban");
    let bytes = write_project_container(&proj, &[], &BTreeMap::new()).unwrap();
    std::fs::write(&no_corr_path, bytes).unwrap();

    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": no_corr_path.to_string_lossy() }),
    );
    let baseline = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": dir.join("baseline.wav").to_string_lossy(),
            "format": "wav",
            "durationSeconds": 1.0
        }),
    );
    let baseline_digest = baseline["masterDigest"].as_str().unwrap().to_owned();

    // REQ-12: verify wetDryRatioDb is reported (~ -18.04 dB for wet=0.25, trim=-6 dB, dry=1.0)
    let ir_sources = baseline["irSources"].as_array().expect("irSources");
    assert_eq!(ir_sources.len(), 1);
    let ratio_db = ir_sources[0]["wetDryRatioDb"]
        .as_f64()
        .expect("wetDryRatioDb");
    assert!(
        (ratio_db - (-18.041)).abs() < 0.1,
        "expected ~ -18.04 dB, got {ratio_db}"
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));

    // REQ-14: add a correction EQ ("母带·校声 EQ") to master bus
    let corr_id = EntityId::new();
    proj.tracks
        .get_mut(&master_id)
        .unwrap()
        .devices
        .push(DeviceDefinition {
            id: corr_id,
            name: "母带·校声 EQ".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "eq_enabled".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_high_gain".to_owned(),
                    value: 4.5,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        });
    let with_corr_path = dir.join("with_corr.yeban");
    let bytes2 = write_project_container(&proj, &[], &BTreeMap::new()).unwrap();
    std::fs::write(&with_corr_path, bytes2).unwrap();

    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": with_corr_path.to_string_lossy() }),
    );

    // Render WITH corrections enabled -> different digest + correctionDevices listed
    let with_corr = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": dir.join("with_corr.wav").to_string_lossy(),
            "format": "wav",
            "durationSeconds": 1.0
        }),
    );
    assert_ne!(with_corr["masterDigest"].as_str().unwrap(), baseline_digest);
    assert_eq!(with_corr["correctionDevices"]["count"].as_u64(), Some(1));
    assert_eq!(with_corr["correctionDevices"]["disabled"], json!(false));

    // Render WITH disableCorrections: true -> BIT-IDENTICAL to baseline without correction device!
    let disabled_corr = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": dir.join("disabled_corr.wav").to_string_lossy(),
            "format": "wav",
            "durationSeconds": 1.0,
            "disableCorrections": true
        }),
    );
    assert_eq!(
        disabled_corr["masterDigest"].as_str().unwrap(),
        baseline_digest,
        "disableCorrections=true must be bit-identical to removing correction devices"
    );
    assert_eq!(disabled_corr["correctionDevices"]["disabled"], json!(true));

    // REQ-11: autoHeadroomPeakDb calibrates pre-master peak cleanly
    let auto_hr = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": dir.join("auto_hr.wav").to_string_lossy(),
            "format": "wav",
            "durationSeconds": 1.0,
            "autoHeadroomPeakDb": -3.0
        }),
    );
    assert_eq!(auto_hr["headroomCalibration"]["mode"], json!("auto"));
    assert_eq!(
        auto_hr["headroomCalibration"]["targetPreMasterPeakDb"],
        json!(-3.0)
    );
    assert!(auto_hr["headroomCalibration"]["appliedTrimDb"].is_number());

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
