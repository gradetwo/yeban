//! Regression tests for Wave 5 MCP pre-lossy MASTER_PCM_CACHE (P2-8).

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/wave5-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn has_warning(resp: &Value, code: &str) -> bool {
    resp["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|w| w["code"].as_str() == Some(code))
}

#[test]
fn consecutive_wav_flac_mp3_exports_share_pcm_without_mutating_cache() {
    yeban_mcp::domain::render::clear_master_pcm_cache();
    let dir = scratch_dir("pcm-cache");
    let proj_path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = q["project"]["master_bus_track_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (track_id, track_val) = q["project"]["tracks"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(id, _)| id.as_str() != master)
        .unwrap();
    let track_id = track_id.clone();
    let clip_id = track_val["clips"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()["clip_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Insert a loud synth note so lossy headroom protection activates for MP3.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [
                { "kind": "setParam", "trackId": track_id, "lane": "TrackVolume", "value": 12.0 },
                { "kind": "addNotes", "notes": [
                    { "pitch": 60, "startTick": 0, "durationTicks": 960, "velocity": 127 },
                    { "pitch": 64, "startTick": 0, "durationTicks": 960, "velocity": 127 },
                    { "pitch": 67, "startTick": 0, "durationTicks": 960, "velocity": 127 }
                ] }
            ]
        }),
    );

    let wav1 = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "wav", "durationSeconds": 0.5, "path": dir.join("out1.wav").to_string_lossy() }),
    );
    let flac = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "flac", "durationSeconds": 0.5, "path": dir.join("out.flac").to_string_lossy() }),
    );
    let mp3 = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "mp3", "durationSeconds": 0.5, "path": dir.join("out.mp3").to_string_lossy() }),
    );
    let wav2 = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "wav", "durationSeconds": 0.5, "path": dir.join("out2.wav").to_string_lossy() }),
    );

    // WAV1, FLAC, and WAV2 share exact pre-lossy masterDigest.
    assert_eq!(wav1["masterDigest"], flac["masterDigest"]);
    assert_eq!(wav1["masterDigest"], wav2["masterDigest"]);
    assert_eq!(wav1["truePeakDbtp"], flac["truePeakDbtp"]);
    assert_eq!(wav1["truePeakDbtp"], wav2["truePeakDbtp"]);
    // MP3 must apply lossy headroom protection without polluting cached lossless PCM.
    assert!(
        has_warning(&mp3, "lossyHeadroomAttenuated"),
        "expected lossyHeadroomAttenuated warning on hot MP3: {mp3}"
    );
    assert!(!has_warning(&wav2, "lossyHeadroomAttenuated"));

    let _ = std::fs::remove_dir_all(&dir);
    yeban_mcp::domain::render::clear_master_pcm_cache();
}
