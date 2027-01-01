//! T-FIX-2020775:
//! - compareMaster with sample-rate/channel/duration mismatch must disclose
//!   mismatches, explain a null LUFS diff and suppress PEQ above the lower Nyquist;
//! - matchReference with silent/unmeasurable references must warn loudly and skip
//!   calibration, and every calibration write must be committed to undo history.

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

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    domain::execute(domain, &call).expect("execute tool")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/t2020775-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn write_wav(path: &Path, sr: u32, channels: u16, frames: usize, amp: f32, freq_hz: f32) {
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
        for _ in 0..channels {
            buf.extend_from_slice(&q.to_le_bytes());
        }
    }
    std::fs::write(path, buf).expect("write wav");
}

/// Project with one audio track named `Track 1` (source amp 0.25).
fn domain_with_track1(dir: &Path) -> Domain {
    let proj_path = dir.join("proj.yeban");
    let src_wav = dir.join("src.wav");
    write_wav(&src_wav, 44_100, 2, 44_100, 0.25, 440.0);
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

fn query_project(domain: &mut Domain) -> Value {
    run_tool(domain, "yeban_query_project", json!({}))
}

fn report_mismatch(data: &Value) -> String {
    data["mismatches"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .filter_map(|m| m["kind"].as_str())
        .collect::<Vec<_>>()
        .join(",")
}

#[test]
fn compare_mismatch_warns_explains_null_lufs_and_suppresses_above_lower_nyquist() {
    let dir = scratch_dir("compare-sr-ch");
    let target = dir.join("target-8k-mono.wav");
    let reference = dir.join("ref-48k-stereo.wav");
    write_wav(&target, 8_000, 1, 8_000, 0.3, 440.0);
    write_wav(&reference, 48_000, 2, 48_000, 0.3, 440.0);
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

    let warnings = data["warnings"].as_array().expect("warnings array");
    assert!(!warnings.is_empty(), "mismatch must warn: {data}");
    let kinds = report_mismatch(&data);
    assert!(kinds.contains("sampleRate"), "missing SR mismatch: {data}");
    assert!(
        kinds.contains("channels"),
        "missing channel mismatch: {data}"
    );
    assert_eq!(data["target"]["sampleRate"], 8000);
    assert_eq!(data["reference"]["sampleRate"], 48000);
    assert_eq!(data["target"]["channels"], 1);
    assert_eq!(data["reference"]["channels"], 2);

    assert!(data["lufsDiffDb"].is_null(), "{data}");
    assert!(
        data["lufsDiffReason"]
            .as_str()
            .is_some_and(|r| !r.is_empty()),
        "null lufsDiffDb needs a reason: {data}"
    );

    assert_eq!(data["nyquistLimitHz"], 4000.0, "{data}");
    let nyquist = data["nyquistLimitHz"].as_f64().unwrap();
    for suggestion in data["peqSuggestions"].as_array().unwrap() {
        let freq = suggestion["freqHz"].as_f64().unwrap();
        assert!(
            freq < nyquist,
            "PEQ suggestion {freq} Hz is not below lower Nyquist {nyquist} Hz: {data}"
        );
    }
    let suppressed = data["suppressedPeqBands"]
        .as_array()
        .expect("suppressedPeqBands array");
    assert!(
        !suppressed.is_empty(),
        "expected above-Nyquist bans: {data}"
    );
    assert!(
        suppressed
            .iter()
            .all(|b| { b["freqHz"].as_f64().is_some_and(|f| f >= nyquist) }),
        "every suppressed PEQ band must be above Nyquist: {data}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().is_some_and(|s| s.contains("Nyquist"))),
        "Nyquist suppression must appear in warnings: {data}"
    );
}

#[test]
fn compare_duration_mismatch_warns_and_clean_self_compare_does_not() {
    let dir = scratch_dir("compare-duration");
    let target = dir.join("target-1s.wav");
    let reference = dir.join("ref-2s.wav");
    write_wav(&target, 44_100, 2, 44_100, 0.3, 440.0);
    write_wav(&reference, 44_100, 2, 88_200, 0.3, 440.0);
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
    assert!(
        data["warnings"].as_array().is_some_and(|w| !w.is_empty()),
        "duration mismatch must warn: {data}"
    );
    assert!(
        report_mismatch(&data).contains("duration"),
        "missing duration mismatch entry: {data}"
    );
    assert!(data["lufsDiffDb"].is_number(), "{data}");
    assert!(data["lufsDiffReason"].is_null(), "{data}");

    let clean = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "compareMasterPath": target.to_string_lossy(),
            "referenceAudioPath": target.to_string_lossy(),
            "suggestPeq": true
        }),
    );
    assert_eq!(
        clean["warnings"].as_array().map(Vec::len),
        Some(0),
        "{clean}"
    );
    assert_eq!(
        clean["mismatches"].as_array().map(Vec::len),
        Some(0),
        "{clean}"
    );
    assert_eq!(
        clean["suppressedPeqBands"].as_array().map(Vec::len),
        Some(0),
        "{clean}"
    );
}

#[test]
fn match_silent_near_silent_short_and_8k_mono_reference_skips_with_warning() {
    let dir = scratch_dir("match-unmeasurable");
    let ref_dir = dir.join("refs");
    std::fs::create_dir_all(&ref_dir).unwrap();
    let ref_path = ref_dir.join("Track 1.wav");
    let mut domain = domain_with_track1(&dir);
    let before_history = query_project(&mut domain)["historyCommits"]
        .as_u64()
        .unwrap();

    let cases = [
        ("digital-silence", 44_100, 2, 44_100, 0.0, "silentReference"),
        (
            "near-silent-1e-4",
            44_100,
            2,
            44_100,
            1.0e-4,
            "unmeasurableReference",
        ),
        (
            "short-200ms",
            44_100,
            2,
            8_820,
            0.3,
            "unmeasurableReference",
        ),
        ("8k-mono", 8_000, 1, 8_000, 0.3, "unmeasurableReference"),
    ];
    for (tag, sr, channels, frames, amp, expected_status) in cases {
        write_wav(&ref_path, sr, channels, frames, amp, 440.0);
        for dry_run in [true, false] {
            let data = run_tool(
                &mut domain,
                "yeban_export_diagnostics",
                json!({
                    "matchReferenceDir": ref_dir.to_string_lossy(),
                    "dryRun": dry_run
                }),
            );
            assert_eq!(data["matchedCount"], 1, "{tag} dry={dry_run}: {data}");
            let row = &data["tracks"][0];
            assert_ne!(row["status"], "ok", "{tag} dry={dry_run}: {row}");
            assert_eq!(row["status"], expected_status, "{tag} dry={dry_run}: {row}");
            assert_eq!(row["deviceWritten"], false, "{tag} dry={dry_run}: {row}");
            assert!(row["appliedDb"].is_null(), "{tag} dry={dry_run}: {row}");
            assert!(
                row["suggestedGainDb"].is_null(),
                "{tag} dry={dry_run}: skipped calibration must not suggest -60: {row}"
            );
            assert_eq!(
                row["calibrationSkipped"], true,
                "{tag} dry={dry_run}: {row}"
            );
            assert!(
                row["calibrationSkippedReason"]
                    .as_str()
                    .is_some_and(|r| !r.is_empty()),
                "{tag} dry={dry_run}: {row}"
            );
            assert!(
                row["matchWarnings"]
                    .as_array()
                    .is_some_and(|w| !w.is_empty()),
                "{tag} dry={dry_run}: per-track warning required: {row}"
            );
            assert!(
                data["warnings"].as_array().is_some_and(|w| !w.is_empty()),
                "{tag} dry={dry_run}: top-level warning required: {data}"
            );
        }
    }

    assert_eq!(
        query_project(&mut domain)["historyCommits"]
            .as_u64()
            .unwrap(),
        before_history,
        "skipped calibration must not add history commits"
    );
    let project = domain.active_project().unwrap();
    assert!(
        project
            .tracks
            .values()
            .all(|t| t.devices.iter().all(|d| !d.name.contains("电平校准"))),
        "unmeasurable references must not write calibration devices"
    );
}

#[test]
fn match_calibration_write_is_in_undo_history_and_undo_restores() {
    let dir = scratch_dir("match-history");
    let ref_dir = dir.join("refs");
    std::fs::create_dir_all(&ref_dir).unwrap();
    write_wav(&ref_dir.join("Track 1.wav"), 44_100, 2, 44_100, 0.5, 440.0);
    let mut domain = domain_with_track1(&dir);
    let before_history = query_project(&mut domain)["historyCommits"]
        .as_u64()
        .unwrap();
    let before_devices = domain
        .active_project()
        .unwrap()
        .tracks
        .values()
        .map(|t| t.devices.len())
        .sum::<usize>();

    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "matchReferenceDir": ref_dir.to_string_lossy(),
            "dryRun": false
        }),
    );
    assert_eq!(data["tracks"][0]["deviceWritten"], true, "{data}");
    assert_eq!(data["tracks"][0]["status"], "ok", "{data}");
    let after_history = query_project(&mut domain)["historyCommits"]
        .as_u64()
        .unwrap();
    assert_eq!(
        after_history,
        before_history + 1,
        "calibration write must create exactly one history commit: {data}"
    );
    let after_devices = domain
        .active_project()
        .unwrap()
        .tracks
        .values()
        .map(|t| t.devices.len())
        .sum::<usize>();
    assert_eq!(after_devices, before_devices + 1);

    let undone = run_result(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(undone["status"], "success", "{undone}");
    let restored_devices = domain
        .active_project()
        .unwrap()
        .tracks
        .values()
        .map(|t| t.devices.len())
        .sum::<usize>();
    assert_eq!(
        restored_devices, before_devices,
        "undo must remove the calibration device written by match"
    );
}
