//! T-FIX-2020589: three silent-inert / unbounded `insertDevice` defects.
//! - ISS-MYA1Z1IE-8D6F4C: `InternalEffect` with no arming params was a
//!   silent passthrough (the name is a free label, params arm the effect).
//! - ISS-MYA0TR9C-140570: `device.params[]` was unbounded; 3000 unknown
//!   instrument params produced 3001 per-param warnings and an 872KB
//!   receipt, and the params persisted into the project.
//! - ISS-MYA0TQPC-14A41B: `InternalInstrument` on an Audio/Master track
//!   was silently inert, and `setParam` on it was silent too.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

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
        "yeban-insert-device-inert-{tag}-{}-{}",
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

/// Open a seeded project; return (midi track id, master track id).
fn open_seeded(domain: &mut Domain, dir: &Path) -> (String, String) {
    let path = dir.join("proj.yeban");
    let _ = run_tool(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true,
                "seed": { "trackCount": 1 } }),
    );
    let q = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = q["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let midi = q["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("seed track")
        .clone();
    (midi, master)
}

fn warnings_with_code<'a>(data: &'a Value, code: &str) -> Vec<&'a Value> {
    data["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter(|w| w["code"] == json!(code))
                .collect()
        })
        .unwrap_or_default()
}

fn insert(domain: &mut Domain, track: &str, device: Value) -> Value {
    run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "insertDevice", "trackId": track, "device": device }],
        }),
    )
}

#[test]
fn internal_effect_without_arming_params_warns() {
    let dir = scratch_dir("effect-no-arming");
    let mut domain = Domain::new();
    let (midi, _master) = open_seeded(&mut domain, &dir);

    let bare = insert(
        &mut domain,
        &midi,
        json!({ "name": "Reverb", "kind": "InternalEffect" }),
    );
    let warnings = warnings_with_code(&bare, "internalEffectNoArmingParams");
    assert_eq!(
        warnings.len(),
        1,
        "InternalEffect with no params must warn it is inert: {bare}"
    );
    assert_eq!(warnings[0]["deviceName"], json!("Reverb"), "{warnings:?}");

    let armed = insert(
        &mut domain,
        &midi,
        json!({ "name": "Wet", "kind": "InternalEffect",
                "params": [{ "name": "reverb_wet", "value": 1.0 }] }),
    );
    assert!(
        warnings_with_code(&armed, "internalEffectNoArmingParams").is_empty(),
        "armed InternalEffect must not warn: {armed}"
    );
}

#[test]
fn insert_device_params_capped_and_instrument_warnings_aggregated() {
    let dir = scratch_dir("params-cap");
    let mut domain = Domain::new();
    let (midi, _master) = open_seeded(&mut domain, &dir);

    let many: Vec<Value> = (0..3000)
        .map(|i| json!({ "name": format!("bogus_{i}"), "value": 1.0 }))
        .collect();
    let rejected = domain::execute(
        &mut domain,
        &call(
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{ "kind": "insertDevice", "trackId": midi,
                          "device": { "name": "Big", "kind": "InternalInstrument",
                                      "params": many } }],
            }),
        ),
    )
    .expect("execute tool");
    assert_ne!(
        rejected["status"],
        json!("success"),
        "3000 params must be rejected, not stored: {}",
        rejected.to_string().len()
    );
    assert!(
        rejected.to_string().contains("deviceParamsTooMany"),
        "rejection must name the cap: {rejected}"
    );

    // Under the cap, unknown instrument params still warn, but aggregated:
    // at most 32 expanded entries plus one summary carrying the count.
    let hundred: Vec<Value> = (0..100)
        .map(|i| json!({ "name": format!("bogus_{i}"), "value": 1.0 }))
        .collect();
    let data = insert(
        &mut domain,
        &midi,
        json!({ "name": "Noisy", "kind": "InternalInstrument", "params": hundred }),
    );
    let warnings = warnings_with_code(&data, "unrecognisedInstrumentParam");
    assert!(
        warnings.len() <= 33,
        "instrument param warnings must be aggregated, got {}: {data}",
        warnings.len()
    );
    let summary = warnings
        .iter()
        .find(|w| w.get("count").is_some())
        .expect("aggregated summary warning with count");
    assert_eq!(summary["count"], json!(68), "{warnings:?}");
}

#[test]
fn internal_instrument_on_audio_and_master_warns_including_set_param() {
    let dir = scratch_dir("instrument-non-midi");
    let mut domain = Domain::new();
    let (midi, master) = open_seeded(&mut domain, &dir);

    let audio_id = yeban_model::EntityId::new().to_canonical_string();
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "addTrack", "trackId": audio_id,
                      "name": "Bass", "trackKind": "Audio" }],
        }),
    );

    let on_audio = insert(
        &mut domain,
        &audio_id,
        json!({ "name": "OnAudio", "kind": "InternalInstrument",
                "params": [{ "name": "cutoff", "value": 200.0 }] }),
    );
    let warnings = warnings_with_code(&on_audio, "internalInstrumentOnNonMidiTrack");
    assert_eq!(
        warnings.len(),
        1,
        "InternalInstrument on Audio track must warn: {on_audio}"
    );
    assert_eq!(warnings[0]["trackKind"], json!("Audio"), "{warnings:?}");

    let set = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setParam", "trackId": audio_id,
                      "lane": "DeviceParam", "slotIndex": 0,
                      "paramName": "cutoff", "value": 19000.0 }],
        }),
    );
    assert_eq!(
        warnings_with_code(&set, "internalInstrumentOnNonMidiTrack").len(),
        1,
        "setParam on an inert instrument must warn: {set}"
    );

    let on_master = insert(
        &mut domain,
        &master,
        json!({ "name": "OnMaster", "kind": "InternalInstrument",
                "params": [{ "name": "cutoff", "value": 200.0 }] }),
    );
    let warnings = warnings_with_code(&on_master, "internalInstrumentOnNonMidiTrack");
    assert_eq!(
        warnings.len(),
        1,
        "InternalInstrument on Master track must warn: {on_master}"
    );
    assert_eq!(warnings[0]["trackKind"], json!("Master"), "{warnings:?}");

    let on_midi = insert(
        &mut domain,
        &midi,
        json!({ "name": "OnMidi", "kind": "InternalInstrument",
                "params": [{ "name": "cutoff", "value": 200.0 }] }),
    );
    assert!(
        warnings_with_code(&on_midi, "internalInstrumentOnNonMidiTrack").is_empty(),
        "InternalInstrument on Midi track must not warn: {on_midi}"
    );
}
