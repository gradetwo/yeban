//! T-FIX-2020821: partially missing SFZ samples must disclose consistently:
//! load_sfz must not claim whole-track silence when only some layers are
//! missing, and render_master must not report warnings=[] / diagnostics.ok
//! while a declared sampler sample is unreadable.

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
        "yeban-tfix-2020821-{tag}-{}-{}",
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

fn warning_with_code<'a>(data: &'a Value, code: &str) -> Option<&'a Value> {
    data["warnings"]
        .as_array()?
        .iter()
        .find(|w| w["code"].as_str() == Some(code))
}

#[test]
fn partial_missing_sfz_disclosure_consistent_across_load_and_render() {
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
        json!({ "path": path.to_string_lossy(), "create": true, "title": "PartialConsistency" }),
    );
    let queried = run_tool(&mut domain, "yeban_query_project", json!({}));
    let track_id = find_track_id(&queried)
        .or_else(|| find_track_id(&created))
        .expect("trackId discoverable");

    // load_sfz on the partially missing instrument: the hint must scope the
    // silence to the missing layers, not claim whole-track silence.
    let loaded = run_tool(
        &mut domain,
        "yeban_load_sfz",
        json!({ "path": sfz.to_string_lossy() }),
    );
    let load_warning = warning_with_code(&loaded, "sfzSamplesUnreadable")
        .unwrap_or_else(|| panic!("load_sfz must warn about unreadable samples: {loaded}"));
    assert_eq!(
        load_warning["allSamplesUnreadable"],
        json!(false),
        "partial case must not claim all samples unreadable: {load_warning}"
    );
    let hint = load_warning["hint"].as_str().unwrap_or_default();
    assert!(
        !hint.contains("整轨"),
        "partial-missing hint must not claim whole-track silence: {hint}"
    );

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
            "ops": [
                { "kind": "add", "note": { "startTick": 0, "pitch": 60, "durationTicks": 480 } },
                { "kind": "add", "note": { "startTick": 480, "pitch": 61, "durationTicks": 480 } },
            ],
        }),
    );
    let clip_id = added["clip"]["clipId"].as_str().expect("clipId").to_owned();
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id, "autoMerge": true, "ops": [],
            "placement": { "kind": "add", "startTick": 0, "trackId": track_id },
        }),
    );

    let rendered = run_result(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav", "frames": 96000, "sampleRate": 48000,
            "path": dir.join("out.wav").to_string_lossy(), "overwrite": true,
        }),
    );
    assert_eq!(
        rendered["status"],
        json!("success"),
        "render failed: {rendered}"
    );
    let data = &rendered["data"];
    assert!(
        warning_with_code(data, "sfzSamplesUnreadable").is_some(),
        "render top-level warnings must flag the missing layer, got warnings={} diagnostics={}",
        data["warnings"],
        data["diagnostics"]
    );
    assert_eq!(
        data["diagnostics"]["ok"],
        json!(false),
        "diagnostics.ok must not be true while warnings are present: {}",
        data["diagnostics"]
    );
    assert!(
        data["diagnostics"]["warnings"]
            .as_array()
            .is_some_and(|ws| ws
                .iter()
                .any(|w| w["code"].as_str() == Some("sfzSamplesUnreadable"))),
        "diagnostics.warnings must carry the missing-layer warning: {}",
        data["diagnostics"]
    );

    // All-missing instrument: whole-track silence claim stays accurate.
    let all_missing = dir.join("all_missing.sfz");
    std::fs::write(
        &all_missing,
        "<region> sample=missing_a.wav lokey=60 hikey=60 pitch_keycenter=60\n",
    )
    .expect("write all-missing sfz");
    let loaded_all = run_tool(
        &mut domain,
        "yeban_load_sfz",
        json!({ "path": all_missing.to_string_lossy() }),
    );
    let all_warning = warning_with_code(&loaded_all, "sfzSamplesUnreadable")
        .unwrap_or_else(|| panic!("load_sfz must warn for all-missing: {loaded_all}"));
    assert_eq!(all_warning["allSamplesUnreadable"], json!(true));
    assert!(
        all_warning["hint"]
            .as_str()
            .unwrap_or_default()
            .contains("整轨"),
        "all-missing hint should still disclose whole-track silence: {all_warning}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
