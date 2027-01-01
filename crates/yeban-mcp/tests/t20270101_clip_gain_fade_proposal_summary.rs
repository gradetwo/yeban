//! Regression tests (ISS-MYBU9JCL-FB826E): pending `setClipGain` and
//! `setClipPlacementFade` proposals created without an envelope `trackId`
//! must stay reviewable in `yeban_list_proposals`: the `opSummary` entry
//! names the target clip or placement with old and new values, and neither
//! `title` nor `description` carries the all-zero placeholder id. The same
//! holds after saving and reopening the project.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

const ZERO_ID: &str = "00000000000000000000000000";

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-clip-gain-fade-summary-{tag}-{}-{}",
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

fn write_stereo_wav(path: &Path, sr: u32, frames: usize) {
    let channels: u16 = 2;
    let bits_per_sample: u16 = 16;
    let byte_rate = sr * u32::from(channels) * u32::from(bits_per_sample) / 8;
    let block_align = channels * bits_per_sample / 8;
    let data_bytes = (frames * usize::from(block_align)) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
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
        let sample = 0.25 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin();
        let quantized = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
        buf.extend_from_slice(&quantized.to_le_bytes());
        buf.extend_from_slice(&quantized.to_le_bytes());
    }
    std::fs::write(path, buf).expect("write wav");
}

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    path: PathBuf,
    track_id: String,
    clip_id: String,
    placement_id: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120 }),
    );
    let track_id = "01JAAAAAAAAAAAAAAAAAAAAAAA".to_owned();
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [
            { "kind": "addTrack", "name": "Audio 1", "trackKind": "Audio",
              "trackId": track_id }
        ] }),
    );
    let wav = dir.join("tone.wav");
    write_stereo_wav(&wav, 48_000, 96_000);
    let imported = run_tool(
        &mut domain,
        "yeban_import_audio",
        json!({ "path": wav.to_string_lossy(), "name": "Tone",
                "license": "CC0-1.0", "trackId": track_id }),
    );
    let clip_id = imported["clip"]["clipId"]
        .as_str()
        .unwrap_or_else(|| panic!("imported clipId missing: {imported}"))
        .to_owned();
    let placement_id = imported["placementId"]
        .as_str()
        .unwrap_or_else(|| panic!("imported placementId missing: {imported}"))
        .to_owned();
    Fixture {
        domain,
        dir,
        path,
        track_id,
        clip_id,
        placement_id,
    }
}

impl Fixture {
    fn listed(&mut self) -> Vec<Value> {
        let listed = run_tool(&mut self.domain, "yeban_list_proposals", json!({}));
        listed["proposals"].as_array().expect("proposals").clone()
    }
}

fn assert_reviewable(entries: &[Value], fx: &Fixture) {
    assert_eq!(entries.len(), 2, "{entries:?}");
    for entry in entries {
        for field in ["title", "description"] {
            let text = entry[field].as_str().expect("text field");
            assert!(
                !text.contains(ZERO_ID),
                "{field} must not carry the all-zero placeholder: {entry}"
            );
        }
    }
    let gain = entries
        .iter()
        .find(|entry| entry["opKinds"] == json!(["SetClipGain"]))
        .expect("gain proposal listed");
    let gain_summary = &gain["opSummary"][0];
    assert_eq!(gain_summary["op"], json!("SetClipGain"), "{gain}");
    assert_eq!(gain_summary["clip_id"], json!(fx.clip_id), "{gain}");
    assert_eq!(gain_summary["oldGainDb"], json!(0.0), "{gain}");
    assert_eq!(gain_summary["newGainDb"], json!(-6.0), "{gain}");

    let fade = entries
        .iter()
        .find(|entry| entry["opKinds"] == json!(["SetClipPlacementFade"]))
        .expect("fade proposal listed");
    let fade_summary = &fade["opSummary"][0];
    assert_eq!(fade_summary["op"], json!("SetClipPlacementFade"), "{fade}");
    assert_eq!(fade_summary["track_id"], json!(fx.track_id), "{fade}");
    assert_eq!(
        fade_summary["placement_id"],
        json!(fx.placement_id),
        "{fade}"
    );
    assert_eq!(fade_summary["oldFadeInTicks"], Value::Null, "{fade}");
    assert_eq!(fade_summary["newFadeInTicks"], json!(960), "{fade}");
    assert_eq!(fade_summary["oldFadeOutTicks"], Value::Null, "{fade}");
    assert_eq!(fade_summary["newFadeOutTicks"], json!(1440), "{fade}");
}

#[test]
fn pending_clip_gain_and_fade_proposals_stay_reviewable_after_reopen() {
    let mut fx = fixture("gain-fade");
    // No envelope trackId: each op addresses its own target, as in the
    // reported reproduction.
    let gain = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({ "autoMerge": false, "ops": [
            { "kind": "setClipGain", "clipId": fx.clip_id, "gainDb": -6 }
        ] }),
    );
    assert!(gain["proposalId"].is_string(), "{gain}");
    let fade = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({ "autoMerge": false, "ops": [
            { "kind": "setClipPlacementFade", "trackId": fx.track_id,
              "placementId": fx.placement_id,
              "fadeInTicks": 960, "fadeOutTicks": 1440 }
        ] }),
    );
    assert!(fade["proposalId"].is_string(), "{fade}");

    assert_reviewable(&fx.listed(), &fx);

    let _ = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    // Drop the first session so its project lock is released, then
    // reopen from disk as a fresh session would.
    fx.domain = Domain::new();
    let _ = run_tool(
        &mut fx.domain,
        "yeban_open_project",
        json!({ "path": fx.path.to_string_lossy() }),
    );
    assert_reviewable(&fx.listed(), &fx);

    let _ = std::fs::remove_dir_all(&fx.dir);
}
