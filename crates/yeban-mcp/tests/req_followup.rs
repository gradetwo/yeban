//! 遗留项跟进文档（§1.4 / §2.4 / §3.4 / §4.3）端到端验收测试。

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{DeviceDefinition, DeviceKind, EntityId, ParameterValue};

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn run_tool_err_debug(domain: &mut Domain, name: &str, args: Value) -> String {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let err = domain::plan(domain, &call).expect_err("expected plan to fail");
    format!("{err:?}")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/req-followup-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// 写一个最小 16-bit PCM 立体声 WAV 文件（不依赖额外 dev-dependency）。
fn write_stereo_wav(path: &Path, sr: u32, frames: usize, amp: f32, freq_hz: f32) {
    let channels: u16 = 2;
    let bits_per_sample: u16 = 16;
    let byte_rate = sr * u32::from(channels) * u32::from(bits_per_sample) / 8;
    let block_align = channels * bits_per_sample / 8;
    let data_bytes = (frames * usize::from(block_align)) as u32;
    let riff_size = 36 + data_bytes;

    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&channels.to_le_bytes());
    buf.extend_from_slice(&sr.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&block_align.to_le_bytes());
    buf.extend_from_slice(&bits_per_sample.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..frames {
        let s = amp * (2.0 * std::f32::consts::PI * freq_hz * i as f32 / sr as f32).sin();
        let q = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        buf.extend_from_slice(&q.to_le_bytes());
        buf.extend_from_slice(&q.to_le_bytes());
    }
    std::fs::write(path, buf).expect("write wav");
}

#[test]
fn req03_req04_mcp_set_project_config_persist_and_validation() {
    let dir = scratch_dir("req03-04");
    let proj_path = dir.join("cfg_test.yeban");
    let render_path = dir.join("cfg_render.wav");

    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy(), "create": true }),
    );

    // 1. 非法输入必须返回结构化 InvalidParameterRange 错误，且不污染工程
    let err = run_tool_err_debug(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "setProjectConfig": {
                "exportEnd": { "endMode": "fixedDuration", "endDurationSeconds": -1.5 }
            }
        }),
    );
    assert!(err.contains("InvalidParameterRange"), "{err}");
    assert!(err.contains("\"fix\""), "{err}");

    let err_vel = run_tool_err_debug(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "setProjectConfig": { "sfzDefaultAmpVeltrack": -5.0 }
        }),
    );
    assert!(err_vel.contains("InvalidParameterRange"), "{err_vel}");

    let err_marker = run_tool_err_debug(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "setProjectConfig": {
                "exportEnd": { "endMode": "marker", "endMarkerName": "   " }
            }
        }),
    );
    assert!(err_marker.contains("InvalidParameterRange"), "{err_marker}");

    // 2. 合法写入 exportEnd + sfzDefaultAmpVeltrack
    let receipt = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "setProjectConfig": {
                "exportEnd": { "endMode": "fixedDuration", "endDurationSeconds": 1.5 },
                "sfzDefaultAmpVeltrack": 50.0
            }
        }),
    );
    assert_eq!(receipt["dirty"], true);
    assert_eq!(receipt["exportEnd"]["endMode"], "fixedDuration");
    assert_eq!(receipt["sfzDefaultAmpVeltrack"], 50.0);
    let queried = run_tool(&mut domain, "yeban_query_project", json!({}));
    assert_eq!(
        queried["projectConfig"]["exportEnd"]["endMode"],
        "fixedDuration"
    );
    assert_eq!(queried["projectConfig"]["sfzDefaultAmpVeltrack"], 50.0);

    // 3. 立即渲染验证 effectiveDurationSeconds 与 sfzDefaults
    let render = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "path": render_path.to_string_lossy(), "format": "wav", "sampleRate": 44100 }),
    );
    let dur = render["effectiveDurationSeconds"].as_f64().unwrap();
    assert!((dur - 1.5).abs() < 0.002, "dur={dur}");
    assert_eq!(render["durationSource"], "project.exportEnd.fixedDuration");
    assert_eq!(render["sfzDefaults"]["defaultAmpVeltrack"], 50.0);
    assert_eq!(render["sfzDefaults"]["configured"], true);

    // 4. 保存 → 关闭 → 重开，验证持久化保留
    let _ = run_tool(&mut domain, "yeban_save_project", json!({ "force": true }));
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy() }),
    );
    let render_reopened = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "path": dir.join("reopened.wav").to_string_lossy(), "format": "wav", "sampleRate": 44100 }),
    );
    let dur2 = render_reopened["effectiveDurationSeconds"]
        .as_f64()
        .unwrap();
    assert!((dur2 - 1.5).abs() < 0.002, "dur2={dur2}");
    assert_eq!(render_reopened["sfzDefaults"]["defaultAmpVeltrack"], 50.0);
}

#[test]
fn req10_match_reference_map_pattern_write_idempotent_and_master_align() {
    let dir = scratch_dir("req10");
    let proj_path = dir.join("ref_match.yeban");
    let ref_dir = dir.join("refs");
    std::fs::create_dir_all(&ref_dir).unwrap();

    // 工程音频：amp = 0.25
    let src_wav = dir.join("src_vox.wav");
    write_stereo_wav(&src_wav, 44_100, 44_100, 0.25, 440.0);

    // 参考分轨 p_vox.wav：高出 ~6.02 dB（amp = 0.50）
    let ref_vox = ref_dir.join("p_vox.wav");
    write_stereo_wav(&ref_vox, 44_100, 44_100, 0.50, 440.0);
    // 多余未用参考文件
    let unused_wav = ref_dir.join("p_unused.wav");
    write_stereo_wav(&unused_wav, 44_100, 44_100, 0.20, 220.0);
    // 整曲参考 WAV
    let master_ref = dir.join("master_ref.wav");
    write_stereo_wav(&master_ref, 44_100, 44_100, 0.35, 440.0);

    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy(), "create": true }),
    );
    let _ = run_tool(
        &mut domain,
        "yeban_import_audio",
        json!({
            "path": src_wav.to_string_lossy(),
            "name": "人声·主唱",
            "license": "CC0-1.0"
        }),
    );
    // 将导入的音频轨命名为中文“人声·主唱”，复现遗留项文档场景
    let mut proj_renamed = domain.active_project().unwrap().clone();
    let audio_tid = *proj_renamed
        .tracks
        .keys()
        .find(|&&id| id != proj_renamed.master_bus_track_id)
        .unwrap();
    proj_renamed.tracks.get_mut(&audio_tid).unwrap().name = "人声·主唱".to_owned();
    let wav_bytes = std::fs::read(&src_wav).unwrap();
    let wav_hash = yeban_model::AssetHash::of_bytes(&wav_bytes);
    domain
        .open_in_memory_with_assets(
            &proj_path,
            proj_renamed,
            false,
            std::iter::once((wav_hash, wav_bytes)),
        )
        .unwrap();

    // 1. dryRun=true + referenceTrackMap 匹配中文轨名 -> p_vox.wav
    let dry = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "matchReferenceDir": ref_dir.to_string_lossy(),
            "referenceTrackMap": { "人声·主唱": "p_vox.wav" },
            "trackFilter": ["人声·主唱"],
            "dryRun": true
        }),
    );
    assert_eq!(dry["matchedCount"], 1);
    assert_eq!(dry["unmatchedTracks"].as_array().unwrap().len(), 0);
    assert_eq!(dry["unusedReferenceFiles"].as_array().unwrap().len(), 1);
    let row0 = &dry["tracks"][0];
    let delta0 = row0["deltaDb"].as_f64().unwrap();
    assert!(
        delta0 > 5.0 && delta0 < 12.0,
        "expected positive delta (~+6 dB + pan/bus law), got {delta0}"
    );
    assert_eq!(row0["deviceWritten"], false);

    // 2. dryRun=false 写入电平校准 + alignMasterToReference 对齐母带
    let applied = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "matchReferenceDir": ref_dir.to_string_lossy(),
            "referenceTrackMap": { "人声·主唱": "p_vox.wav" },
            "trackFilter": ["人声·主唱"],
            "dryRun": false,
            "alignMasterToReference": master_ref.to_string_lossy()
        }),
    );
    assert_eq!(applied["tracks"][0]["deviceWritten"], true);
    assert!(applied["tracks"][0]["deviceId"].as_str().is_some());
    assert!(applied["tracks"][0]["appliedDb"].as_f64().is_some());
    let ma = &applied["masterAlignment"];
    let ref_lufs = ma["referenceLufs"].as_f64().unwrap();
    let ren_lufs = ma["renderedLufs"].as_f64().unwrap();
    assert_eq!(ma["masterTrimWritten"], true);
    assert!(
        (ren_lufs - ref_lufs).abs() <= 0.1,
        "master alignment diff too large: ref={ref_lufs}, ren={ren_lufs}"
    );

    // 3. 再次运行 dryRun=true 验证幂等（|deltaDb| <= 0.15 dB，不叠加增益）
    let verify = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "matchReferenceDir": ref_dir.to_string_lossy(),
            "referenceTrackMap": { "人声·主唱": "p_vox.wav" },
            "trackFilter": ["人声·主唱"],
            "dryRun": true
        }),
    );
    let delta_after = verify["tracks"][0]["deltaDb"].as_f64().unwrap();
    assert!(
        delta_after.abs() <= 0.15,
        "expected idempotent |deltaDb| <= 0.15 dB, got {delta_after}"
    );
}

#[test]
fn req12_req13_parameterized_reverb_calibration_and_sample_delay_report() {
    let dir = scratch_dir("req12-13");
    let proj_path = dir.join("conv_sd.yeban");
    let src_wav = dir.join("tone.wav");
    write_stereo_wav(&src_wav, 44_100, 44_100, 0.30, 440.0);

    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy(), "create": true }),
    );
    let imported = run_tool(
        &mut domain,
        "yeban_import_audio",
        json!({
            "path": src_wav.to_string_lossy(),
            "name": "主唱",
            "license": "CC0-1.0"
        }),
    );
    let _ = imported;
    let track_id: EntityId = *domain
        .active_project()
        .unwrap()
        .tracks
        .keys()
        .find(|&&id| id != domain.active_project().unwrap().master_bus_track_id)
        .expect("imported audio track");

    // 给主唱轨加上参数化卷积混响（ir_asset: None）与亚采样 SampleDelay
    let mut proj = domain.active_project().unwrap().clone();
    let conv_id = EntityId::new();
    let sd_id = EntityId::new();
    proj.tracks.get_mut(&track_id).unwrap().devices.extend([
        DeviceDefinition {
            id: conv_id,
            name: "参数化卷积混响".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "conv_wet".to_owned(),
                    value: 0.35,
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
                    name: "conv_ir_len_s".to_owned(),
                    value: 0.4,
                    unit: Some("s".to_owned()),
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        },
        DeviceDefinition {
            id: sd_id,
            name: "亚采样延迟".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "sample_delay_samples".to_owned(),
                    value: 5.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "sample_delay_frac".to_owned(),
                    value: 0.5,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        },
    ]);
    let wav_bytes = std::fs::read(&src_wav).unwrap();
    let wav_hash = yeban_model::AssetHash::of_bytes(&wav_bytes);
    domain
        .open_in_memory_with_assets(
            &proj_path,
            proj,
            false,
            std::iter::once((wav_hash, wav_bytes)),
        )
        .unwrap();

    // 1. 渲染报告：参数化卷积混响出现在 irSources[] 且有实测 measuredWetDryRatioDb；sampleDelayDevices[] 回显 fractional 模式
    let rendered = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "path": dir.join("out.wav").to_string_lossy(), "format": "wav", "sampleRate": 44100 }),
    );
    let ir_sources = rendered["irSources"]
        .as_array()
        .expect("irSources must be non-empty for parameterized conv reverb");
    assert_eq!(ir_sources.len(), 1);
    assert_eq!(ir_sources[0]["source"], "parameterized");
    assert!(ir_sources[0]["irAsset"].is_null());
    let measured = ir_sources[0]["measuredWetDryRatioDb"]
        .as_f64()
        .expect("measuredWetDryRatioDb must be measured");
    assert!(measured.is_finite());
    assert!(ir_sources[0]["dryRmsDb"].as_f64().is_some());
    assert!(ir_sources[0]["wetRmsDb"].as_f64().is_some());

    let sd_list = rendered["sampleDelayDevices"]
        .as_array()
        .expect("sampleDelayDevices must be present");
    assert_eq!(sd_list.len(), 1);
    assert_eq!(sd_list[0]["mode"], "fractional");
    assert_eq!(sd_list[0]["delaySamples"], 5);
    assert_eq!(sd_list[0]["delayFrac"], 0.5);

    // 2. 自动湿比标定：目标 -10.0 dB，写回 conv_wet_trim_db 并重渲验证 <= 0.5 dB
    let dev_key = conv_id.to_canonical_string();
    let cal = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "wetDryTargets": { dev_key: -10.0 },
            "dryRun": false
        }),
    );
    assert_eq!(cal["calibratedCount"], 1);
    let d0 = &cal["devices"][0];
    assert_eq!(d0["applied"], true);
    assert_eq!(d0["written"], true);
    assert_eq!(d0["clamped"], false);
    let verified = d0["verifiedMeasuredDb"].as_f64().unwrap();
    assert!(
        (verified - (-10.0)).abs() <= 0.5,
        "calibrated wet/dry ratio mismatch: verified={verified}"
    );
}
