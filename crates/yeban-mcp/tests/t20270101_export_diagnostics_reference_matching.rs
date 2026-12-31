//! T-FIX-2020980：export_diagnostics 参考匹配不得静默模糊子串替换。
//! 显式 map/pattern 未命中须 unmatched 披露；扫描须精确同名优先；
//! 模糊回退须披露方法并 warning，dryRun=false 不得静默写入模糊校准。

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/t2020980-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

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

/// 工程含一条名为 `Track 1` 的音频轨（源 amp 0.25）。
fn domain_with_track1(dir: &Path) -> Domain {
    let proj_path = dir.join("proj.yeban");
    let src_wav = dir.join("src.wav");
    write_stereo_wav(&src_wav, 44_100, 44_100, 0.25, 440.0);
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
            "name": "src",
            "license": "CC0-1.0"
        }),
    );
    let mut proj = domain.active_project().unwrap().clone();
    let tid = *proj
        .tracks
        .keys()
        .find(|&&id| id != proj.master_bus_track_id)
        .unwrap();
    proj.tracks.get_mut(&tid).unwrap().name = "Track 1".to_owned();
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
    domain
}

fn refs_exact_and_fuzzy(dir: &Path) -> PathBuf {
    let ref_dir = dir.join("refs");
    std::fs::create_dir_all(&ref_dir).unwrap();
    write_stereo_wav(&ref_dir.join("Track 1.wav"), 44_100, 44_100, 0.5, 440.0);
    write_stereo_wav(&ref_dir.join("a.wav"), 44_100, 44_100, 0.125, 440.0);
    ref_dir
}

#[test]
fn scan_prefers_exact_name_over_fuzzy_substring_and_writes() {
    let dir = scratch_dir("exact");
    let ref_dir = refs_exact_and_fuzzy(&dir);
    let mut domain = domain_with_track1(&dir);

    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "matchReferenceDir": ref_dir.to_string_lossy(), "dryRun": true }),
    );
    assert_eq!(data["matchedCount"], 1, "{data}");
    let row = &data["tracks"][0];
    assert!(
        row["referencePath"]
            .as_str()
            .unwrap()
            .ends_with("Track 1.wav"),
        "exact-name file must win over fuzzy a.wav: {row}"
    );
    assert_eq!(row["matchMethod"], "exactName", "{row}");
    assert_eq!(row["fuzzyMatch"], false, "{row}");
    let delta = row["deltaDb"].as_f64().expect("delta");
    assert!(delta > 0.0, "exact ref amp 0.5 vs src 0.25, delta={delta}");
    assert!(
        data["unusedReferenceFiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p.as_str().unwrap().ends_with("a.wav")),
        "{data}"
    );

    // 精确匹配 dryRun=false 正常写入（回归）
    let applied = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "matchReferenceDir": ref_dir.to_string_lossy(), "dryRun": false }),
    );
    assert_eq!(applied["tracks"][0]["deviceWritten"], true, "{applied}");
    assert!(applied["tracks"][0]["appliedDb"].as_f64().is_some());
}

#[test]
fn explicit_map_and_pattern_misses_are_unmatched_not_substituted() {
    let dir = scratch_dir("explicit-miss");
    let ref_dir = refs_exact_and_fuzzy(&dir);
    let mut domain = domain_with_track1(&dir);

    let by_pattern = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "matchReferenceDir": ref_dir.to_string_lossy(),
            "referenceNamePattern": "zzz_{key}.wav",
            "dryRun": false
        }),
    );
    assert_eq!(by_pattern["matchedCount"], 0, "{by_pattern}");
    let unmatched = by_pattern["unmatchedTracks"].as_array().unwrap();
    assert_eq!(unmatched.len(), 1, "{by_pattern}");
    assert_eq!(unmatched[0]["explicit"], true, "{by_pattern}");
    assert!(
        unmatched[0]["reason"]
            .as_str()
            .unwrap()
            .contains("zzz_{key}.wav"),
        "{by_pattern}"
    );
    assert!(
        !by_pattern["warnings"].as_array().unwrap().is_empty(),
        "{by_pattern}"
    );

    let by_map = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "matchReferenceDir": ref_dir.to_string_lossy(),
            "referenceTrackMap": { "Track 1": "missing.wav" },
            "dryRun": false
        }),
    );
    assert_eq!(by_map["matchedCount"], 0, "{by_map}");
    let unmatched = by_map["unmatchedTracks"].as_array().unwrap();
    assert_eq!(unmatched.len(), 1, "{by_map}");
    assert_eq!(unmatched[0]["explicit"], true, "{by_map}");
    assert!(
        unmatched[0]["reason"]
            .as_str()
            .unwrap()
            .contains("missing.wav"),
        "{by_map}"
    );
    // 两次显式未命中都不得写入校准设备
    let project = domain.active_project().unwrap();
    assert!(
        project
            .tracks
            .values()
            .all(|t| t.devices.iter().all(|d| !d.name.contains("电平校准"))),
        "explicit miss must not write calibration"
    );
}

#[test]
fn fuzzy_fallback_is_disclosed_and_not_written_on_wet_run() {
    let dir = scratch_dir("fuzzy");
    let ref_dir = dir.join("refs");
    std::fs::create_dir_all(&ref_dir).unwrap();
    write_stereo_wav(&ref_dir.join("a.wav"), 44_100, 44_100, 0.125, 440.0);
    let mut domain = domain_with_track1(&dir);

    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "matchReferenceDir": ref_dir.to_string_lossy(), "dryRun": false }),
    );
    assert_eq!(data["matchedCount"], 1, "{data}");
    let row = &data["tracks"][0];
    assert_eq!(row["matchMethod"], "fuzzySubstring", "{row}");
    assert_eq!(row["fuzzyMatch"], true, "{row}");
    assert_eq!(row["status"], "fuzzyMatchWriteBlocked", "{row}");
    assert_eq!(row["deviceWritten"], false, "{row}");
    assert!(row["appliedDb"].is_null(), "{row}");
    assert!(
        !row["matchWarnings"].as_array().unwrap().is_empty(),
        "{row}"
    );
    assert!(!data["warnings"].as_array().unwrap().is_empty(), "{data}");
    let project = domain.active_project().unwrap();
    assert!(
        project
            .tracks
            .values()
            .all(|t| t.devices.iter().all(|d| !d.name.contains("电平校准"))),
        "fuzzy match must not write calibration on dryRun=false"
    );
}

#[test]
fn true_no_match_reports_unmatched_with_reason() {
    let dir = scratch_dir("no-match");
    let ref_dir = dir.join("refs");
    std::fs::create_dir_all(&ref_dir).unwrap();
    write_stereo_wav(&ref_dir.join("zzz.wav"), 44_100, 44_100, 0.3, 440.0);
    let mut domain = domain_with_track1(&dir);

    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "matchReferenceDir": ref_dir.to_string_lossy(), "dryRun": true }),
    );
    assert_eq!(data["matchedCount"], 0, "{data}");
    let unmatched = data["unmatchedTracks"].as_array().unwrap();
    assert_eq!(unmatched.len(), 1, "{data}");
    assert_eq!(unmatched[0]["explicit"], false, "{data}");
    assert!(
        !unmatched[0]["reason"].as_str().unwrap().is_empty(),
        "{data}"
    );
}
