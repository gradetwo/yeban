//! T-FIX-2020730 (ISS-MYAE5ZCD-F0B123):
//! A. frozen-track removeDevice must name RemoveDevice, not the internal
//!    SetMacroMappings cascade op, when the removed device is macro-targeted.
//! B. `yeban_load_sfz.initialCc` keys that canonicalize to the same controller
//!    (`"01"` and `"1"`) must be rejected loudly instead of silently collapsing.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn write_wav(path: &Path) {
    let samples = [0i16; 64];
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

fn sfz_fixture(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020730-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    write_wav(&dir.join("a.wav"));
    let sfz = dir.join("test.sfz");
    std::fs::write(
        &sfz,
        "<region> sample=a.wav lokey=60 hikey=60 pitch_keycenter=60\n",
    )
    .expect("write sfz");
    sfz
}

#[test]
fn frozen_remove_device_reports_remove_device_not_macro_cascade() {
    let mut dispatcher = new_dispatcher();
    let opened = call_tool(
        &mut dispatcher,
        "yeban_open_project",
        json!({ "sample": "default" }),
    );
    assert_eq!(opened["status"], "success", "open default: {opened}");
    let before = call_tool(
        &mut dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    );
    let track_id = before["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.ends_with("T4"))
        .expect("lead track")
        .clone();
    let applied = call_tool(
        &mut dispatcher,
        "yeban_apply_preset",
        json!({
            "presetId": "sys:yeban-synth:warm-analog-pad",
            "trackId": track_id,
            "autoMerge": true,
        }),
    );
    assert_eq!(applied["status"], "success", "apply preset: {applied}");
    let with_preset = call_tool(
        &mut dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    );
    let devices = with_preset["data"]["project"]["tracks"][&track_id]["devices"]
        .as_array()
        .expect("devices array")
        .clone();
    let reverb = devices
        .iter()
        .find(|device| device["name"].as_str() == Some("Preset: Reverb"))
        .expect("Preset Reverb device");
    let reverb_id = reverb["id"].as_str().expect("reverb id").to_owned();
    let frozen = call_tool(
        &mut dispatcher,
        "yeban_freeze_track",
        json!({ "trackId": track_id, "autoMerge": true }),
    );
    assert_eq!(frozen["status"], "success", "freeze track: {frozen}");
    let removed = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{ "kind": "removeDevice", "deviceId": reverb_id }],
        }),
    );
    assert_ne!(
        removed["status"], "success",
        "frozen remove must fail: {removed}"
    );
    let rendered = removed.to_string();
    assert!(
        rendered.contains("RemoveDevice"),
        "refusal must name the requested RemoveDevice op: {rendered}"
    );
    assert!(
        !rendered.contains("SetMacroMappings"),
        "internal cascade op must not leak into frozen refusal guidance: {rendered}"
    );
    assert!(
        rendered.contains("frozen"),
        "must state frozen refusal: {rendered}"
    );
    let after = call_tool(
        &mut dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    );
    let after_devices = after["data"]["project"]["tracks"][&track_id]["devices"]
        .as_array()
        .expect("devices array")
        .len();
    assert_eq!(
        after_devices,
        devices.len(),
        "rejected edit must change nothing"
    );
}

#[test]
fn load_sfz_initial_cc_duplicate_canonical_keys_reject_loudly() {
    let sfz = sfz_fixture("dupcc");
    let mut dispatcher = new_dispatcher();
    let opened = call_tool(
        &mut dispatcher,
        "yeban_open_project",
        json!({ "sample": "default" }),
    );
    assert_eq!(opened["status"], "success", "open default: {opened}");
    let duplicated = call_tool(
        &mut dispatcher,
        "yeban_load_sfz",
        json!({
            "path": sfz.display().to_string(),
            "initialCc": { "01": 64, "1": 65 },
        }),
    );
    assert_ne!(
        duplicated["status"], "success",
        "duplicate canonical controller keys must reject: {duplicated}"
    );
    let rendered = serde_json::to_string(&duplicated).expect("serialize");
    assert!(
        rendered.contains("duplicateInitialCcController"),
        "duplicate rejection must carry a stable reason code: {rendered}"
    );
    assert!(
        rendered.contains("duplicateKeys") && rendered.contains("01") && rendered.contains("\"1\""),
        "duplicate rejection must name both colliding keys: {rendered}"
    );
    assert!(
        rendered.contains("64") && rendered.contains("65"),
        "duplicate rejection must name both values: {rendered}"
    );

    // A single leading-zero key is a legal decimal spelling and must still
    // work and echo the canonical controller number, proving the rejected
    // duplicate call left no stale state behind.
    let single = call_tool(
        &mut dispatcher,
        "yeban_load_sfz",
        json!({
            "path": sfz.display().to_string(),
            "initialCc": { "01": 64 },
        }),
    );
    assert_eq!(
        single["status"], "success",
        "single canonical key must load: {single}"
    );
    assert_eq!(
        single["data"]["initialCc"],
        json!({ "1": 64 }),
        "effective initialCc must echo canonical controller key: {single}"
    );
}
