//! T-FIX-2020750：export_diagnostics 静默参考假成功、match+align 重复叠加 trim、
//! 多模式参数静默丢弃三项回归。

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

fn run_tool_err_debug(domain: &mut Domain, name: &str, args: Value) -> String {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let err = domain::plan(domain, &call).expect_err("expected plan to fail");
    format!("{err:?}")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/t2020750-scratch")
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

fn domain_with_track(dir: &Path) -> Domain {
    let proj_path = dir.join("proj.yeban");
    let src_wav = dir.join("src_vox.wav");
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
            "name": "vox",
            "license": "CC0-1.0"
        }),
    );
    domain
}

#[test]
fn silent_reference_match_and_align_do_not_fake_success() {
    let dir = scratch_dir("silent-ref");
    let ref_dir = dir.join("refs");
    std::fs::create_dir_all(&ref_dir).unwrap();
    write_stereo_wav(&ref_dir.join("vox.wav"), 44_100, 44_100, 0.0, 440.0);
    let silent_master = dir.join("silent_master.wav");
    write_stereo_wav(&silent_master, 44_100, 44_100, 0.0, 440.0);

    let mut domain = domain_with_track(&dir);
    let tid = track_id(&domain);
    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "matchReferenceDir": ref_dir.to_string_lossy(),
            "referenceTrackMap": { tid.clone(): "vox.wav" },
            "dryRun": false,
            "alignMasterToReference": silent_master.to_string_lossy()
        }),
    );
    assert_eq!(data["matchedCount"], 1, "{data}");
    let row = &data["tracks"][0];
    assert_eq!(row["status"], "silentReference", "{row}");
    assert_eq!(row["referenceSilent"], true);
    assert!(row["deltaDb"].is_null(), "{row}");
    assert_eq!(row["deviceWritten"], false, "{row}");
    assert!(row["appliedDb"].is_null(), "{row}");
    let ma = &data["masterAlignment"];
    assert_eq!(ma["status"], "silentReference", "{ma}");
    assert_eq!(ma["masterTrimWritten"], false);
    assert!(ma["referenceLufs"].is_null());
    // 工程不得被写出校准设备或母带 trim
    let project = domain.active_project().unwrap();
    assert!(project.master_input_trim_db().is_none());
    assert!(
        project
            .tracks
            .values()
            .all(|t| t.devices.iter().all(|d| !d.name.contains("电平校准"))),
        "silent reference must not write calibration device"
    );
}

#[test]
fn match_align_repeat_does_not_double_stack_master_trim() {
    let dir = scratch_dir("double-trim");
    let ref_dir = dir.join("refs");
    std::fs::create_dir_all(&ref_dir).unwrap();
    write_stereo_wav(&ref_dir.join("vox.wav"), 44_100, 44_100, 0.50, 440.0);
    let master_ref = dir.join("master_ref.wav");
    write_stereo_wav(&master_ref, 44_100, 44_100, 0.35, 440.0);

    let mut domain = domain_with_track(&dir);
    let tid = track_id(&domain);
    let args = json!({
        "matchReferenceDir": ref_dir.to_string_lossy(),
        "referenceTrackMap": { tid: "vox.wav" },
        "dryRun": false,
        "alignMasterToReference": master_ref.to_string_lossy()
    });
    let first = run_tool(&mut domain, "yeban_export_diagnostics", args.clone());
    assert_eq!(first["matchedCount"], 1, "{first}");
    assert_eq!(first["tracks"][0]["deviceWritten"], true, "{first}");
    let trim1 = first["masterAlignment"]["masterTrimDb"]
        .as_f64()
        .expect("first trim written");
    assert_eq!(first["masterAlignment"]["masterTrimWritten"], true);

    let second = run_tool(&mut domain, "yeban_export_diagnostics", args);
    let ma2 = &second["masterAlignment"];
    assert_eq!(ma2["masterTrimWritten"], true, "{ma2}");
    let prev2 = ma2["previousMasterTrimDb"].as_f64().unwrap();
    let trim2 = ma2["masterTrimDb"].as_f64().unwrap();
    assert!((prev2 - trim1).abs() <= 0.01, "prev2={prev2} trim1={trim1}");
    assert!(
        (trim2 - trim1).abs() <= 0.25,
        "repeat match+align must be idempotent, trim1={trim1} trim2={trim2}"
    );
}

#[test]
fn multi_mode_and_orphan_params_reject_loudly() {
    let dir = scratch_dir("modes");
    let mut domain = domain_with_track(&dir);
    let wav = dir.join("src_vox.wav");

    let err = run_tool_err_debug(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "analyzeAudioPath": wav.to_string_lossy(),
            "matchReferenceDir": dir.to_string_lossy()
        }),
    );
    assert!(err.contains("exportDiagnosticsMultipleModes"), "{err}");

    let err = run_tool_err_debug(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "preflight": true, "setProjectConfig": { "masterInputTrimDb": 1.0 } }),
    );
    assert!(err.contains("exportDiagnosticsMultipleModes"), "{err}");

    // referenceAudioPath 单独给此前会静默落到诊断包导出
    let err = run_tool_err_debug(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "referenceAudioPath": wav.to_string_lossy() }),
    );
    assert!(err.contains("exportDiagnosticsOrphanParameter"), "{err}");
    assert!(err.contains("referenceAudioPath"), "{err}");

    let err = run_tool_err_debug(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "dryRun": false }),
    );
    assert!(err.contains("exportDiagnosticsOrphanParameter"), "{err}");

    let err = run_tool_err_debug(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "matchReferenceDir": dir.to_string_lossy(),
            "outDir": dir.join("bundle").to_string_lossy()
        }),
    );
    assert!(
        err.contains("exportDiagnosticsBundleParamsWithMode"),
        "{err}"
    );

    // align 与非 match 模式混给不得被吞
    let err = run_tool_err_debug(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "analyzeAudioPath": wav.to_string_lossy(),
            "alignMasterToReference": wav.to_string_lossy()
        }),
    );
    assert!(
        err.contains("alignMasterRequiresMatchReferenceDir"),
        "{err}"
    );
}

#[test]
fn compare_silent_reference_discloses_and_suggests_no_peq() {
    let dir = scratch_dir("compare-silent");
    let target = dir.join("target.wav");
    let reference = dir.join("reference.wav");
    write_stereo_wav(&target, 44_100, 44_100, 0.30, 440.0);
    write_stereo_wav(&reference, 44_100, 44_100, 0.0, 440.0);
    let mut domain = Domain::new();
    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "compareMasterPath": target.to_string_lossy(),
            "referenceAudioPath": reference.to_string_lossy(),
            "suggestPeq": true
        }),
    );
    assert_eq!(data["referenceSilent"], true, "{data}");
    assert_eq!(data["targetSilent"], false);
    assert_eq!(data["peqSuggestions"].as_array().unwrap().len(), 0);
}

fn track_id(domain: &Domain) -> String {
    let project = domain.active_project().unwrap();
    project
        .tracks
        .keys()
        .find(|&&id| id != project.master_bus_track_id)
        .unwrap()
        .to_canonical_string()
}
