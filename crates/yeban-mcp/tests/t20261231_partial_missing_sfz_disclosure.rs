//! T-FIX-2020567 repro: partially missing SFZ samples must be disclosed on
//! save / reopen / render, not silently ok (ISS-MYA0K4DT-89F8D5).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020567-{tag}-{}-{}",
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

fn write_tone_wav(path: &Path, frames: u32) {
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
        let sample = if i % 2 == 0 { 8_000i16 } else { -8_000i16 };
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write wav");
}

fn find_track_id(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            if let Some(id) = map.get("trackId").and_then(Value::as_str) {
                return Some(id.to_owned());
            }
            map.values().find_map(find_track_id)
        }
        Value::Array(items) => items.iter().find_map(find_track_id),
        _ => None,
    }
}

#[test]
fn partial_missing_sfz_disclosed_on_save_reopen_render() {
    let dir = scratch_dir("partial");
    write_tone_wav(&dir.join("sample.wav"), 12_000);
    let sfz = dir.join("partial.sfz");
    std::fs::write(
        &sfz,
        "<region> sample=sample.wav lokey=60 hikey=60 pitch_keycenter=60\n\
         <region> sample=missing_layer.wav lokey=61 hikey=61 pitch_keycenter=61\n",
    )
    .expect("write sfz");

    let mut domain = Domain::new();
    let path = dir.join("proj.yeban");
    let created = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "title": "PartialOnly" }),
    );
    let queried = run_tool(&mut domain, "yeban_query_project", json!({}));
    let track_id = find_track_id(&queried)
        .or_else(|| find_track_id(&created))
        .expect("trackId discoverable");

    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTrackSampler", "trackId": track_id,
                      "sampler": sfz.to_string_lossy() }],
        }),
    );

    let added = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "create": true, "autoMerge": true, "clipName": "C",
            "ops": [{ "kind": "add", "note": { "startTick": 0, "pitch": 61, "durationTicks": 480 } }],
        }),
    );

    let saved = run_tool(&mut domain, "yeban_save_project", json!({}));
    assert!(
        saved["missingSamples"]["count"].as_u64().unwrap_or(0) >= 1,
        "save must disclose the missing layer sample: {saved}"
    );

    run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let reopened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    assert_eq!(
        reopened["preflight"]["ok"],
        json!(false),
        "reopen preflight must not be ok with a missing layer: {reopened}"
    );
    assert!(
        reopened["preflight"]["summary"]["missingCount"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "reopen preflight must count the missing layer: {reopened}"
    );

    let rendered = run_result(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav", "frames": 28800, "sampleRate": 48000,
            "path": dir.join("out.wav").to_string_lossy(), "overwrite": true,
        }),
    );
    let rendered_text = serde_json::to_string(&rendered).unwrap();
    assert!(
        rendered_text.contains("missing_layer"),
        "render must name the missing layer sample: {rendered}"
    );
    assert!(
        rendered_text.contains("sfzSamplesUnreadable"),
        "render top-level warnings must flag the missing layer: {rendered}"
    );

    // Place the note-61 clip so the direct render actually schedules it
    // (until now it was an orphan: the missing layer was declared but
    // untriggered, which is exactly the save/preflight case above).
    let clip_id = added["clip"]["clipId"].as_str().expect("clipId").to_owned();
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id, "autoMerge": true, "ops": [],
            "placement": { "kind": "add", "startTick": 0, "trackId": track_id },
        }),
    );

    let loaded = run_tool(
        &mut domain,
        "yeban_load_sfz",
        json!({ "path": sfz.to_string_lossy() }),
    );
    let instrument_id = loaded["instrumentId"].as_u64().expect("instrumentId");
    let direct = run_result(
        &mut domain,
        "yeban_render_sfz_wav",
        json!({
            "instrumentId": instrument_id, "frames": 24000, "note": 61,
            "path": dir.join("note61.wav").to_string_lossy(), "overwrite": true,
        }),
    );
    let direct_text = serde_json::to_string(&direct).unwrap();
    assert!(
        direct_text.contains("missing_layer"),
        "render_sfz_wav on the missing layer must warn naming it: {direct}"
    );
    assert!(
        direct_text.contains("sfzSamplesUnreadable"),
        "render_sfz_wav warnings must flag the missing layer: {direct}"
    );
}
