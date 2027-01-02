//! Regression coverage for SFZ three-band EQ opcodes (`eq1_*` / `eq2_*` / `eq3_*`):
//! the project render applies all three bands (T-FIX-2021031 follow-up for
//! ISS-MYBQ4C45-8F5819), and the standalone preview never silently drops them.

use std::f32::consts::TAU;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args }))).expect("parse call")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let result = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(
        result["status"],
        json!("success"),
        "{name} failed: {result}"
    );
    result["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-sfz-eq-{tag}-{}-{}",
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

fn write_sine_wav(path: &Path, frames: u32) {
    let data_len = frames * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&96_000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let sample = (0.5 * (TAU * 440.0 * i as f32 / 48_000.0).sin() * i16::MAX as f32) as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write sine wav");
}

fn find_peak(value: &Value) -> f64 {
    match value {
        Value::Object(map) => {
            if let Some(peak) = map.get("peak").and_then(Value::as_f64) {
                return peak;
            }
            map.values()
                .find_map(|value| {
                    let peak = find_peak(value);
                    (peak > 0.0).then_some(peak)
                })
                .unwrap_or(0.0)
        }
        Value::Array(items) => items
            .iter()
            .find_map(|value| {
                let peak = find_peak(value);
                (peak > 0.0).then_some(peak)
            })
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

struct SfzSession {
    domain: Domain,
    dir: PathBuf,
    sfz: PathBuf,
}

impl SfzSession {
    fn new(tag: &str, eq: &str) -> Self {
        let dir = scratch_dir(tag);
        write_sine_wav(&dir.join("a.wav"), 24_000);
        let sfz = dir.join("t.sfz");
        std::fs::write(
            &sfz,
            format!("<region> sample=a.wav lokey=0 hikey=127 pitch_keycenter=60 {eq}\n"),
        )
        .expect("write sfz");
        let mut domain = Domain::new();
        let path = dir.join("proj.yeban");
        run_tool(
            &mut domain,
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
        );
        let query = run_tool(
            &mut domain,
            "yeban_query_project",
            json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
        );
        let master = query["project"]["master_bus_track_id"]
            .as_str()
            .expect("master track id")
            .to_owned();
        let track_id = query["project"]["tracks"]
            .as_object()
            .expect("tracks")
            .keys()
            .find(|id| id.as_str() != master)
            .expect("seeded track")
            .clone();
        run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{ "kind": "setTrackSampler", "trackId": track_id,
                          "sampler": sfz.to_string_lossy() }],
            }),
        );
        run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id, "create": true, "autoMerge": true, "clipName": "C",
                "ops": [{ "kind": "add", "note": { "startTick": 0, "pitch": 60, "durationTicks": 480 } }],
                "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 },
            }),
        );
        Self { domain, dir, sfz }
    }

    fn render_master_peak(&mut self) -> f64 {
        let rendered = run_tool(
            &mut self.domain,
            "yeban_render_master",
            json!({
                "format": "wav", "frames": 48000, "sampleRate": 48000,
                "path": self.dir.join("master.wav").to_string_lossy(), "overwrite": true,
            }),
        );
        let peak = rendered["peak"]["after"].as_f64().expect("master peak");
        assert!(
            peak.is_finite() && peak > 0.0,
            "non-silent master peak: {rendered}"
        );
        peak
    }

    fn render_preview(&mut self) -> Value {
        let loaded = run_tool(
            &mut self.domain,
            "yeban_load_sfz",
            json!({ "path": self.sfz.to_string_lossy() }),
        );
        let instrument_id = loaded["instrumentId"].as_u64().expect("instrument id");
        run_tool(
            &mut self.domain,
            "yeban_render_sfz_wav",
            json!({
                "instrumentId": instrument_id, "frames": 48000, "note": 60,
                "path": self.dir.join("direct.wav").to_string_lossy(), "overwrite": true,
            }),
        )
    }
}

impl Drop for SfzSession {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn eq2_and_eq3_apply_in_project_render_like_eq1() {
    let plain = SfzSession::new("plain", "").render_master_peak();
    let eq1 = SfzSession::new("eq1", "eq1_freq=440 eq1_bw=1 eq1_gain=-24").render_master_peak();
    let eq2 = SfzSession::new("eq2", "eq2_freq=440 eq2_bw=1 eq2_gain=-24").render_master_peak();
    let eq3 = SfzSession::new("eq3", "eq3_freq=440 eq3_bw=1 eq3_gain=24").render_master_peak();
    let eq2_gain_only = SfzSession::new("eq2-gain", "eq2_gain=-24").render_master_peak();

    assert!(
        eq2 < plain * 0.5,
        "eq2 -24 dB must cut the 440 Hz tone (plain={plain}, eq2={eq2})"
    );
    assert!(
        (eq1 - eq2).abs() <= 1e-4,
        "eq2 must match eq1 for identical band settings (eq1={eq1}, eq2={eq2})"
    );
    assert!(
        eq3 > plain * 2.0,
        "eq3 +24 dB must boost the 440 Hz tone (plain={plain}, eq3={eq3})"
    );
    assert!(
        eq2_gain_only < plain * 0.5,
        "gain-only eq2_gain=-24 must apply (plain={plain}, eq2_gain={eq2_gain_only})"
    );
}

#[test]
fn preview_render_discloses_unapplied_eqn_opcodes() {
    for (tag, eq) in [
        ("preview-eq1", "eq1_freq=440 eq1_bw=1 eq1_gain=-24"),
        ("preview-eq2", "eq2_freq=440 eq2_bw=1 eq2_gain=-24"),
        ("preview-eq3", "eq3_freq=440 eq3_bw=1 eq3_gain=24"),
    ] {
        let preview = SfzSession::new(tag, eq).render_preview();
        let warnings = preview["warnings"]
            .as_array()
            .unwrap_or_else(|| panic!("preview warnings array missing for {tag}: {preview}"));
        let disclosure = warnings.iter().find(|warning| {
            warning["code"] == json!("sfzPreviewUnappliedOpcodes")
                && warning["opcodes"]
                    .as_array()
                    .is_some_and(|opcodes| opcodes.iter().any(|op| *op == json!("eqN_*")))
        });
        assert!(
            disclosure.is_some(),
            "preview must loudly disclose unapplied eqN_* for {tag}: {preview}"
        );
        assert!(
            find_peak(&preview) > 0.0,
            "preview remains rendered for {tag}: {preview}"
        );
    }
}
