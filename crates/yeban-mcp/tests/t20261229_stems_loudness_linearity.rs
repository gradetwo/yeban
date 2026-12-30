//! Stems loudness disclosure and scale-invariant gain alignment regressions.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan =
        domain::plan(domain, &call(name, args)).unwrap_or_else(|e| panic!("{name} plan: {e:?}"));
    let resp = domain::apply(domain, plan).unwrap_or_else(|e| panic!("{name} apply: {e:?}"));
    let value = resp.to_value();
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("stems-loudness-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 0.5 s decaying 1 kHz sine + 3.5 s silence; 6 s rendered project (4 s clip + 2 s auto tail).
fn write_decay_wav(path: &Path) {
    let sr = 48_000u32;
    let frames = 4 * sr;
    let active = sr / 2;
    let data_len = frames * 4;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sr.to_le_bytes());
    bytes.extend_from_slice(&(sr * 4).to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let sample = if i < active {
            let t = i as f32 / sr as f32;
            let env = 10f32.powf(-30.0 * t / 20.0);
            0.894 * env * (2.0 * std::f32::consts::PI * 1000.0 * t).sin()
        } else {
            0.0
        };
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).unwrap();
}

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    track_id: String,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = scratch(tag);
        let wav = dir.join("sfx.wav");
        write_decay_wav(&wav);
        let proj = dir.join("proj.yeban");
        let mut domain = Domain::new();
        let _ = run_tool(
            &mut domain,
            "yeban_open_project",
            json!({
                "path": proj.to_string_lossy(),
                "create": true,
                "seed": {"trackCount": 1, "notes": []}
            }),
        );
        let query = run_tool(
            &mut domain,
            "yeban_query_project",
            json!({
                "fields": ["tracks", "master_bus_track_id"],
                "limit": 100
            }),
        );
        let master = query["project"]["master_bus_track_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let track_id = query["project"]["tracks"]
            .as_object()
            .unwrap()
            .keys()
            .find(|id| id.as_str() != master)
            .unwrap()
            .clone();
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "autoMerge": true,
                "ops": [{"kind": "setTrackPan", "value": -1.0}]
            }),
        );
        let _ = run_tool(
            &mut domain,
            "yeban_import_audio",
            json!({
                "path": wav.to_string_lossy(),
                "name": "sfx",
                "license": "CC0-1.0",
                "trackId": track_id,
                "startTick": 0
            }),
        );
        Self {
            domain,
            dir,
            track_id,
        }
    }

    fn set_gain(&mut self, gain_db: f64) {
        let _ = run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id,
                "autoMerge": true,
                "ops": [{"kind": "setTrackGain", "gainDb": gain_db}]
            }),
        );
    }

    fn export(&mut self, label: &str) -> Value {
        let out = self.dir.join(label);
        run_tool(
            &mut self.domain,
            "yeban_export_stems",
            json!({"outDir": out.to_string_lossy()}),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn f64_value(value: &Value, field: &str) -> f64 {
    value[field]
        .as_f64()
        .unwrap_or_else(|| panic!("{field} must be numeric: {value}"))
}

#[test]
fn stems_disclose_loudness_measurement_and_scale_invariant_reading_is_gain_linear() {
    let mut fx = Fixture::new("disclosure");
    let gains = [0.0_f64, -6.0, -12.0, -20.0, 6.0];
    let mut gated = Vec::new();
    let mut scale = Vec::new();
    let mut first_data = None;
    for (index, gain) in gains.iter().enumerate() {
        fx.set_gain(*gain);
        let data = fx.export(&format!("stem-{index}"));
        let stem = &data["stems"][0];
        assert_eq!(
            stem["frames"],
            json!(192_000),
            "rendered project is 4 s (no implicit 2 s tail)"
        );
        let gated_lufs = f64_value(stem, "integratedLufs");
        let scale_lufs = f64_value(stem, "scaleInvariantIntegratedLufs");
        gated.push(gated_lufs);
        scale.push(scale_lufs);
        if first_data.is_none() {
            first_data = Some(data);
        }
    }

    // Standard BS.1770-4 reading keeps its threshold jump; it is not rewritten.
    let jump_at_minus_12 = gated[2] - (gated[0] - 12.0);
    assert!(
        jump_at_minus_12 > 0.5,
        "expected disclosed BS.1770 gated threshold jump at -12 dB, got {jump_at_minus_12} LU (gated={gated:?})"
    );
    let jump_at_minus_20 = gated[3] - (gated[0] - 20.0);
    assert!(
        jump_at_minus_20 > 0.5,
        "expected disclosed BS.1770 gated threshold jump at -20 dB, got {jump_at_minus_20} LU (gated={gated:?})"
    );

    // Scale-invariant reference reading moves exactly 1 LU per 1 dB of gain.
    for (gain, value) in gains.iter().zip(scale.iter()) {
        let expected = scale[0] + gain;
        assert!(
            (value - expected).abs() <= 0.01,
            "scaleInvariantIntegratedLufs at {gain} dB: got {value}, expected {expected}"
        );
    }

    eprintln!("stems loudness gains={gains:?} gated={gated:?} scale={scale:?}");
    let data = first_data.expect("at least one export");
    let disclosure = &data["loudnessMeasurement"];
    assert!((f64_value(&disclosure["blocks"], "blockSeconds") - 0.4).abs() <= 1e-6);
    assert!((f64_value(&disclosure["blocks"], "hopSeconds") - 0.1).abs() <= 1e-6);
    assert_eq!(
        disclosure["gatedIntegrated"]["field"],
        json!("integratedLufs")
    );
    assert_eq!(
        disclosure["gatedIntegrated"]["absoluteGateLufs"],
        json!(-70.0)
    );
    assert_eq!(
        disclosure["gatedIntegrated"]["relativeGateLu"],
        json!(-10.0)
    );
    assert_eq!(
        disclosure["gatedIntegrated"]["trailingSilentPaddingParticipates"],
        json!(false)
    );
    assert_eq!(
        disclosure["scaleInvariantIntegrated"]["field"],
        json!("scaleInvariantIntegratedLufs")
    );
    assert!(disclosure["scaleInvariantIntegrated"]["absoluteGateLufs"].is_null());
    assert_eq!(
        disclosure["scaleInvariantIntegrated"]["blockEligibilityLuBelowMax"],
        json!(60.0)
    );
    assert_eq!(
        disclosure["scaleInvariantIntegrated"]["relativeGateLu"],
        json!(-10.0)
    );
    assert_eq!(
        disclosure["scaleInvariantIntegrated"]["trailingSilentPaddingParticipates"],
        json!(false)
    );
    assert_eq!(
        disclosure["scaleInvariantIntegrated"]["gainLinear"],
        json!(true)
    );
    assert_eq!(
        disclosure["scaleInvariantIntegrated"]["recommendedForGainAlignment"],
        json!(true)
    );

    let manifest_path = fx.dir.join("stem-0").join("stems-manifest.json");
    let manifest: Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(&manifest["loudnessMeasurement"], disclosure);
    let manifest_scale = f64_value(&manifest["stems"][0], "scaleInvariantIntegratedLufs");
    assert!((manifest_scale - scale[0]).abs() <= 1e-6);
}

#[test]
fn short_sfx_alignment_using_scale_invariant_reading_hits_target_in_one_pass() {
    let mut fx = Fixture::new("alignment");
    let target_lufs = -16.0_f64;
    let initial_gains = [-20.0_f64, -15.0, -12.0, -9.0, -6.0, -3.0, 0.0, 6.0];
    let mut checked = 0usize;
    let mut max_deviation = 0.0_f64;
    for (index, initial_gain) in initial_gains.iter().enumerate() {
        fx.set_gain(*initial_gain);
        let initial = fx.export(&format!("init-{index}"));
        let stem = &initial["stems"][0];
        let linear_lufs = f64_value(stem, "scaleInvariantIntegratedLufs");
        let delta_db = target_lufs - linear_lufs;
        let final_gain = initial_gain + delta_db;
        fx.set_gain(final_gain);
        let final_data = fx.export(&format!("final-{index}"));
        let final_stem = &final_data["stems"][0];
        let final_gated = f64_value(final_stem, "integratedLufs");
        assert!(
            (final_gated - target_lufs).abs() <= 0.05,
            "variant {index} (initial {initial_gain} dB, delta {delta_db:.3} dB, final gain {final_gain:.3} dB): \
             final integratedLufs={final_gated}, target={target_lufs}"
        );
        max_deviation = max_deviation.max((final_gated - target_lufs).abs());
        checked += 1;
    }
    eprintln!(
        "stems alignment variants={checked} target={target_lufs} maxAbsDeviationLu={max_deviation:.6}"
    );
    assert_eq!(checked, initial_gains.len());
}
