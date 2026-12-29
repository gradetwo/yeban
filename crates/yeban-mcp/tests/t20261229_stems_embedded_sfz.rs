//! Regression: `yeban_export_stems` must render tracks whose SFZ was bound with
//! `setTrackSampler` after the project is saved and reopened. Save embeds the
//! SFZ and triggered samples into the session CAS pool; stem export previously
//! built a scoped pool that omitted those hashes, so the per-track render failed
//! with `samplerUnreadable` while `yeban_render_master` on the same file succeeded.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).unwrap_or_else(|error| {
        panic!("{name} plan failed: {error:?}");
    });
    let resp = domain::apply(domain, plan).unwrap_or_else(|error| {
        panic!("{name} apply failed: {error:?}");
    });
    let value = resp.to_value();
    assert_eq!(
        value["status"].as_str(),
        Some("success"),
        "{name} must succeed: {value}"
    );
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("stems-embedded-sfz-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn write_wav(path: &Path) {
    let samples: [i16; 256] = [1200; 256];
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&44_100u32.to_le_bytes());
    bytes.extend_from_slice(&(44_100u32 * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write wav");
}

fn first_midi_track(domain: &mut Domain) -> String {
    let queried = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = queried["project"]["master_bus_track_id"]
        .as_str()
        .expect("master bus id")
        .to_owned();
    queried["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .cloned()
        .expect("seed midi track")
}

#[test]
fn export_stems_renders_reopened_direct_sfz_binding() {
    let dir = scratch_dir("reopen");
    let wav = dir.join("tone.wav");
    let sfz = dir.join("direct.sfz");
    write_wav(&wav);
    std::fs::write(
        &sfz,
        "<region> sample=tone.wav lokey=60 hikey=60 pitch_keycenter=60\n",
    )
    .expect("write sfz");

    let proj_path = dir.join("song.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": proj_path.to_string_lossy(),
            "create": true
        }),
    );
    let track_id = first_midi_track(&mut domain);
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [
                {
                    "kind": "setTrackSampler",
                    "trackId": track_id,
                    "sampler": sfz.to_string_lossy(),
                }
            ]
        }),
    );
    let _ = run_tool(&mut domain, "yeban_save_project", json!({ "force": true }));
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );

    // Force the CAS/embedded path: disk SFZ and WAV are gone after reopen.
    std::fs::remove_file(&sfz).expect("remove disk sfz");
    std::fs::remove_file(&wav).expect("remove disk wav");

    let mut reopened = Domain::new();
    let _ = run_tool(
        &mut reopened,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy() }),
    );

    let master_wav = dir.join("master.wav");
    let master = run_tool(
        &mut reopened,
        "yeban_render_master",
        json!({
            "path": master_wav.to_string_lossy(),
            "format": "wav",
            "durationSeconds": 0.2
        }),
    );
    assert!(
        master_wav.is_file(),
        "render_master must write a wav: {master}"
    );

    let stems_dir = dir.join("stems");
    let stems = run_tool(
        &mut reopened,
        "yeban_export_stems",
        json!({ "outDir": stems_dir.to_string_lossy() }),
    );
    let stem_count = stems["stemCount"].as_u64().unwrap_or(0);
    assert!(
        stem_count >= 1,
        "export_stems must emit at least one stem for the SFZ track: {stems}"
    );
    let wavs: Vec<_> = std::fs::read_dir(&stems_dir)
        .expect("stems dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "wav"))
        .collect();
    assert!(
        !wavs.is_empty(),
        "export_stems must write wav files: {stems}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
