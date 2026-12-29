//! T-FIX-2020328：`yeban_render_master` 的 `targetRmsDb` RMS 目标与
//! `channels` 单声道导出选项回归。
//!
//! - 缺省：立体声、只报实测 RMS、不改增益（与显式 `channels:2` 逐字节一致）。
//! - `targetRmsDb`：施加增益使交付信号 RMS 达标（±0.5 dB），响应披露
//!   目标/施加前/达成 RMS 与增益；与 `targetLufs` 同给响亮拒绝。
//! - `channels:1`：`(L+R)/2` 下混单声道，WAV fmt 声道数=1、帧数不变；
//!   与 `targetRmsDb` 同给时按单声道交付信号口径达标。
//! - 非法 `channels` / 越界 `targetRmsDb` 响亮拒绝。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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

fn run_tool_err(domain: &mut Domain, name: &str, args: Value) -> String {
    let call = match ToolCall::from_params(Some(&json!({ "name": name, "arguments": args }))) {
        Ok(call) => call,
        Err(err) => return format!("{err:?}"),
    };
    match domain::plan(domain, &call) {
        Err(fault) => format!("{fault:?}"),
        Ok(plan) => match domain::apply(domain, plan) {
            Err(fault) => format!("{fault:?}"),
            Ok(resp) => panic!("expected error, got success: {}", resp.to_value()),
        },
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020328-rms-channels-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_demo(domain: &mut Domain, dir: &Path) {
    let project = yeban_model::samples::demo_project();
    let assets: BTreeMap<_, _> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let bytes = write_project_container(&project, &[], &assets).expect("write container");
    let path = dir.join("demo.yeban");
    std::fs::write(&path, bytes).expect("write project file");
    let _ = run_tool(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
}

/// 解析 WAV fmt/data：返回 (channels, frames, rms_dbfs)。
fn wav_stats(path: &PathBuf) -> (u16, usize, f64) {
    let bytes = std::fs::read(path).expect("read wav");
    assert_eq!(&bytes[0..4], b"RIFF");
    let mut channels = 0_u16;
    let mut bits = 0_u16;
    let mut data: &[u8] = &[];
    let mut offset = 12_usize;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let body = &bytes[offset + 8..(offset + 8 + size).min(bytes.len())];
        match id {
            b"fmt " => {
                channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
                bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
            }
            b"data" => data = body,
            _ => {}
        }
        offset += 8 + size + (size % 2);
    }
    assert_eq!(bits, 24, "master wav is 24-bit");
    let bytes_per_sample = 3_usize;
    let samples = data.len() / bytes_per_sample;
    let mut sum_sq = 0.0_f64;
    for index in 0..samples {
        let raw = &data[index * 3..index * 3 + 3];
        let value = i32::from_le_bytes([
            raw[0],
            raw[1],
            raw[2],
            if raw[2] & 0x80 != 0 { 0xFF } else { 0 },
        ]);
        let normalized = f64::from(value) / 8_388_608.0;
        sum_sq += normalized * normalized;
    }
    let rms = (sum_sq / samples.max(1) as f64).sqrt();
    let rms_db = 20.0 * rms.log10();
    (channels, samples / usize::from(channels.max(1)), rms_db)
}

#[test]
fn t2020328_target_rms_and_mono_channels() {
    let dir = scratch_dir("main");
    let mut domain = Domain::new();
    open_demo(&mut domain, &dir);

    // 缺省：立体声 + 实测 RMS 披露 + 无目标。
    let default_path = dir.join("default.wav");
    let default = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "wav", "durationSeconds": 2.0, "path": default_path.to_string_lossy() }),
    );
    assert_eq!(default["channels"], 2);
    assert_eq!(default["request"]["channels"], 2);
    assert!(default["request"]["targetRmsDb"].is_null());
    let measured = default["rms"]["measuredRmsDbfs"]
        .as_f64()
        .expect("rms.measuredRmsDbfs disclosed by default");
    assert!(default["rms"]["targetRmsDb"].is_null());
    let (ch, frames, file_rms) = wav_stats(&default_path);
    assert_eq!(ch, 2);
    assert!(
        (file_rms - measured).abs() < 0.6,
        "file RMS {file_rms} vs disclosed {measured}"
    );

    // 显式 channels:2 与缺省逐字节一致。
    let explicit_path = dir.join("explicit2.wav");
    let explicit = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "wav", "durationSeconds": 2.0, "channels": 2, "path": explicit_path.to_string_lossy() }),
    );
    assert_eq!(explicit["sha256"], default["sha256"]);

    // targetRmsDb 达标（选一个明显偏离实测的目标）。
    let target = (measured - 6.0).clamp(-40.0, -6.0);
    let rms_path = dir.join("rms.wav");
    let rms = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "wav", "durationSeconds": 2.0, "targetRmsDb": target, "path": rms_path.to_string_lossy() }),
    );
    assert_eq!(rms["rms"]["targetRmsDb"].as_f64().unwrap(), target);
    let achieved = rms["rms"]["achievedRmsDbfs"].as_f64().unwrap();
    assert!(
        (achieved - target).abs() <= 0.5,
        "achieved {achieved} vs target {target}"
    );
    let gain = rms["rms"]["appliedGainDb"].as_f64().unwrap();
    assert!((gain - (target - measured)).abs() < 0.6, "gain {gain}");
    let (ch, _, file_rms) = wav_stats(&rms_path);
    assert_eq!(ch, 2);
    assert!(
        (file_rms - target).abs() <= 0.6,
        "file RMS {file_rms} vs target {target}"
    );

    // channels:1 单声道下混：fmt=1、帧数不变。
    let mono_path = dir.join("mono.wav");
    let mono = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "wav", "durationSeconds": 2.0, "channels": 1, "path": mono_path.to_string_lossy() }),
    );
    assert_eq!(mono["channels"], 1);
    assert_eq!(mono["request"]["channels"], 1);
    // 单声道立体声读数口径响亮披露（下混前），lossy 衰减字段恒发（wav 为 null）。
    assert!(
        mono["warnings"]
            .as_array()
            .expect("warnings array")
            .iter()
            .any(|w| w["code"] == "monoStereoMetricsPreDownmix"),
        "mono must disclose pre-downmix stereo metrics: {}",
        mono["warnings"]
    );
    assert!(mono["rms"]["lossyAttenuationDb"].is_null());
    assert!(
        mono["rms"]["basis"]
            .as_str()
            .expect("rms basis")
            .contains("lossy"),
        "rms basis must disclose lossy attenuation basis"
    );
    assert_eq!(mono["frames"], default["frames"]);
    let (ch, mono_frames, _) = wav_stats(&mono_path);
    assert_eq!(ch, 1);
    assert_eq!(mono_frames, frames);

    // channels:1 + targetRmsDb：按单声道交付口径达标。
    let mono_rms_path = dir.join("mono-rms.wav");
    let mono_rms = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "wav", "durationSeconds": 2.0, "channels": 1, "targetRmsDb": target, "path": mono_rms_path.to_string_lossy() }),
    );
    let mono_achieved = mono_rms["rms"]["achievedRmsDbfs"].as_f64().unwrap();
    assert!(
        (mono_achieved - target).abs() <= 0.5,
        "mono achieved {mono_achieved} vs target {target}"
    );
    eprintln!(
        "T2020328 measured={measured:.3} target={target:.3} achieved={achieved:.3} gain={gain:.3} mono_achieved={mono_achieved:.3} frames={frames}"
    );
    let (ch, _, file_rms) = wav_stats(&mono_rms_path);
    assert_eq!(ch, 1);
    assert!((file_rms - target).abs() <= 0.6, "mono file RMS {file_rms}");
}

#[test]
fn t2020328_invalid_rms_channels_rejected_loudly() {
    let dir = scratch_dir("invalid");
    let mut domain = Domain::new();
    open_demo(&mut domain, &dir);
    for (tag, args) in [
        ("channels3", json!({ "format": "wav", "channels": 3 })),
        ("channels0", json!({ "format": "wav", "channels": 0 })),
        ("channelsStr", json!({ "format": "wav", "channels": "1" })),
        ("rmsHigh", json!({ "format": "wav", "targetRmsDb": 3.0 })),
        ("rmsLow", json!({ "format": "wav", "targetRmsDb": -90.0 })),
        (
            "rmsAndLufs",
            json!({ "format": "wav", "targetRmsDb": -20.0, "targetLufs": -16.0 }),
        ),
    ] {
        let err = run_tool_err(&mut domain, "yeban_render_master", args);
        assert!(
            err.contains("channels") || err.contains("targetRmsDb"),
            "{tag} error should name the field: {err}"
        );
    }
}
