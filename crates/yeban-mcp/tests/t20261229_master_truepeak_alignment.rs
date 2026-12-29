//! T-FIX-2020325 / ISS-MY8H0GI7-DE2DC5 regression tests:
//! `yeban_render_master` with `targetLufs` + `targetTruePeakDb` must either
//! apply a reachable gain until the loudness target is met under the peak
//! ceiling, or reject non-convergence loudly without writing a file. The
//! omitted `toleranceLu` must stay the disclosed 0.5 LU default instead of
//! being silently tightened to 0.05 LU in the multi-pass path.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::{ErrorCode, ToolCall};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-master-truepeak-{tag}-{}-{}",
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

/// 30 s narration-like mono PCM16 WAV: harmonic carrier + syllable/slow
/// amplitude envelopes, peak normalized to -5.46 dBFS.
fn write_narration_wav(path: &Path) {
    let sr = 48_000u32;
    let frames = sr * 30;
    let mut peak = 0.0_f32;
    let mut buf = Vec::with_capacity(frames as usize);
    for i in 0..frames {
        let t = i as f32 / sr as f32;
        let syllable = 0.5 + 0.5 * (2.0 * std::f32::consts::PI * 3.2 * t).sin();
        let slow = 0.35 + 0.65 * (0.5 + 0.5 * (2.0 * std::f32::consts::PI * 0.42 * t).sin());
        let mut s = 0.0_f32;
        for k in 1..=8 {
            s += (2.0 * std::f32::consts::PI * 140.0 * k as f32 * t).sin() / k as f32;
        }
        let v = s * syllable * slow;
        if v.abs() > peak {
            peak = v.abs();
        }
        buf.push(v);
    }
    let scale = 10f32.powf(-5.46 / 20.0) / peak;
    let data_len = frames * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sr.to_le_bytes());
    bytes.extend_from_slice(&(sr * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for v in buf {
        let sample = (v * scale * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write narration wav");
}

/// Project at 60 BPM with the 30 s clip placed at tick 29568 so the chapter
/// range 29568..58368 renders exactly 30 s of audio.
fn fixture(tag: &str) -> (Domain, PathBuf) {
    let dir = scratch_dir(tag);
    let wav = dir.join("narration.wav");
    write_narration_wav(&wav);
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": dir.join("project.yeban").to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 1, "notes": [] }
        }),
    );
    assert_eq!(opened["created"], json!(true), "{opened}");
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let track = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("non-master track")
        .clone();
    let tempo = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "autoMerge": true,
            "ops": [{ "kind": "setTempo", "bpm": 60 }]
        }),
    );
    assert_eq!(tempo["status"], json!("success"), "{tempo}");
    let imported = run_result(
        &mut domain,
        "yeban_import_audio",
        json!({
            "path": wav.to_string_lossy(),
            "name": "Narration",
            "license": "CC0-1.0",
            "trackId": track,
            "startTick": 29568
        }),
    );
    assert_eq!(imported["status"], json!("success"), "{imported}");
    assert_eq!(
        imported["data"]["placement"]["durationTicks"],
        json!(28800),
        "{imported}"
    );
    (domain, dir)
}

#[test]
fn target_truepeak_applies_reachable_gain_and_reports_disclosed_default_tolerance() {
    let (mut domain, dir) = fixture("gain");
    let out = dir.join("master.wav");
    let resp = run_result(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "startTick": 29568,
            "endTick": 58368,
            "targetLufs": -19.0,
            "targetTruePeakDb": -3.0,
            "path": out.to_string_lossy()
        }),
    );
    assert_eq!(resp["status"], json!("success"), "{resp}");
    let data = &resp["data"];
    assert_eq!(
        data["request"]["truePeakCeilingDbtp"],
        json!(-3.0),
        "{data}"
    );
    assert_eq!(data["request"]["targetToleranceLu"], json!(0.5), "{data}");
    assert_eq!(data["loudness"]["toleranceLu"], json!(0.5), "{data}");
    assert_eq!(data["masterAlignment"]["toleranceLu"], json!(0.5), "{data}");
    let alignment = &data["masterAlignment"];
    assert_eq!(alignment["converged"], json!(true), "{alignment}");
    let applied = data["loudness"]["appliedGainDb"]
        .as_f64()
        .expect("appliedGainDb");
    assert!(
        applied > 0.0,
        "reachable target under peak ceiling must apply positive gain: {data}"
    );
    let measured = data["loudness"]["measuredIntegratedLufs"]
        .as_f64()
        .expect("measuredIntegratedLufs");
    assert!(
        (measured + 19.0).abs() <= 0.5,
        "measured {measured} must be within disclosed 0.5 LU tolerance"
    );
    let tp = data["truePeakDbtp"].as_f64().expect("truePeakDbtp");
    assert!(tp <= -3.0 + 0.05, "true peak {tp} must respect -3 dBTP");
    assert!(out.exists(), "converged render must write the output file");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn omitted_tolerance_is_not_silently_tightened_to_005() {
    let (mut domain, dir) = fixture("tolerance");
    let out = dir.join("master.wav");
    // Raw loudness is -28.244 LUFS; -27.9 is +0.344 LU away: within the
    // disclosed 0.5 LU default but outside a silently tightened 0.05 LU.
    let result = run_result(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "startTick": 29568,
            "endTick": 58368,
            "targetLufs": -27.9,
            "targetTruePeakDb": -3.0,
            "maxPasses": 1,
            "path": out.to_string_lossy()
        }),
    );
    assert_eq!(
        result["status"],
        json!("success"),
        "0.344 LU miss is within the disclosed 0.5 LU default tolerance: {result}"
    );
    assert_eq!(
        result["data"]["masterAlignment"]["toleranceLu"],
        json!(0.5),
        "{}",
        result["data"]
    );
    assert_eq!(
        result["data"]["loudness"]["toleranceLu"],
        json!(0.5),
        "{}",
        result["data"]
    );
    assert_eq!(result["data"]["masterAlignment"]["converged"], json!(true));
    assert!(out.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn peak_constrained_nonconvergence_is_rejected_without_writing() {
    let (domain, dir) = fixture("reject");
    let out = dir.join("master.wav");
    let args = json!({
        "format": "wav",
        "startTick": 29568,
        "endTick": 58368,
        "targetLufs": -19.0,
        "targetTruePeakDb": -12.0,
        "path": out.to_string_lossy()
    });
    let err = domain::plan(&domain, &call("yeban_render_master", args)).expect_err(
        "peak-constrained target must fail loudly instead of writing a low-loudness master",
    );
    let Fault::Domain { code, data, .. } = err else {
        panic!("expected RenderFailed, got {err:?}");
    };
    assert_eq!(code, ErrorCode::RenderFailed);
    let data = data.expect("failure data");
    assert_eq!(data["outputWritten"], json!(false), "{data}");
    assert_eq!(data["masterAlignment"]["converged"], json!(false), "{data}");
    assert_eq!(data["masterAlignment"]["toleranceLu"], json!(0.5), "{data}");
    assert_eq!(data["loudness"]["verdict"], json!("fail"), "{data}");
    assert!(
        !out.exists(),
        "failed alignment must not leave an output file"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
