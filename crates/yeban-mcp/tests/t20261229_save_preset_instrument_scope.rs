//! T-FIX-2020337 (ISS-MY8IF3QE-B9FE25): `save_preset` with the default
//! instrument scope rejected both instruments a user can actually play:
//! (1) a built-in synth track (e.g. after applying
//! `sys:yeban-synth:hollow-lead`, whose InternalInstrument device is named
//! "Hollow Lead" with plain `osc1_wave`-style params) and (2) a track bound
//! to a custom SFZ via `setTrackSampler` (not in the factory registry).
//! Instrument scope must save the InternalInstrument device chain / the
//! custom SFZ path (plus its octave override), list it, and apply it back
//! restoring the same instrument; a vanished SFZ must fail loudly on apply.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn track_json(dispatcher: &mut Dispatcher, track_id: &str) -> Value {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    assert_eq!(q["status"], "success", "query tracks: {q}");
    q["data"]["project"]["tracks"][track_id].clone()
}

fn write_wav(path: &std::path::Path) {
    let samples: [i16; 256] = [1200; 256];
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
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

#[test]
fn instrument_scope_save_list_apply_synth_and_custom_sfz() {
    let scratch = std::env::temp_dir().join(format!(
        "yeban-2020337-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let appdata = scratch.join("appdata");
    std::fs::create_dir_all(&appdata).expect("appdata dir");
    // SAFETY: this test binary contains a single test; no other thread
    // reads the environment concurrently.
    unsafe {
        std::env::set_var("HOME", &scratch);
        std::env::set_var("USERPROFILE", &scratch);
        std::env::set_var("XDG_DATA_HOME", scratch.join("xdg"));
        std::env::set_var("APPDATA", &appdata);
    }

    let token = BearerToken::generate().token;
    let mut d = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let proj = scratch.join("instrument-scope.yeban");
    let opened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "create": true, "path": proj.display().to_string(), "title": "InstrumentScope" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let q = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    let track_id = q["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track");

    // ---- (1) built-in synth track: apply hollow-lead, save instrument scope
    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({
            "trackId": track_id,
            "presetId": "sys:yeban-synth:hollow-lead",
            "autoMerge": true
        }),
    );
    assert_eq!(applied["status"], "success", "apply hollow-lead: {applied}");

    let saved = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({ "trackId": track_id, "name": "My Hollow Lead" }),
    );
    assert_eq!(
        saved["status"], "success",
        "instrument-scope save of synth track must succeed: {saved}"
    );
    let synth_id = saved["data"]["id"].as_str().expect("saved id").to_owned();
    let synth_path = saved["data"]["path"]
        .as_str()
        .expect("saved path")
        .to_owned();
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(&synth_path).expect("read synth preset"))
            .expect("synth preset json");
    assert_eq!(doc["scope"], "instrument", "saved scope: {doc}");
    assert_eq!(doc["instrument"], "yeban-synth", "saved instrument: {doc}");
    assert!(
        doc["devices"].as_array().is_some_and(|devices| devices
            .iter()
            .any(|dev| dev["name"] == "Hollow Lead" && dev["kind"] == "InternalInstrument")),
        "saved preset must carry the InternalInstrument device chain: {doc}"
    );

    // ---- (2) custom SFZ track: bind own SFZ (with octave override), save
    let wav = scratch.join("tone.wav");
    let sfz = scratch.join("my-instrument.sfz");
    write_wav(&wav);
    std::fs::write(
        &sfz,
        "<region> sample=tone.wav lokey=0 hikey=127 pitch_keycenter=60\n",
    )
    .expect("write sfz");
    let bound = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{
                "kind": "setTrackSampler",
                "trackId": track_id,
                "sampler": { "path": sfz.display().to_string(), "noteOctaveOverride": -12 }
            }]
        }),
    );
    assert_eq!(bound["status"], "success", "bind custom SFZ: {bound}");

    let saved = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({ "trackId": track_id, "name": "My Custom SFZ" }),
    );
    assert_eq!(
        saved["status"], "success",
        "instrument-scope save of custom SFZ track must succeed: {saved}"
    );
    let sfz_preset_id = saved["data"]["id"].as_str().expect("saved id").to_owned();
    let sfz_preset_path = saved["data"]["path"]
        .as_str()
        .expect("saved path")
        .to_owned();
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(&sfz_preset_path).expect("read sfz preset"))
            .expect("sfz preset json");
    assert_eq!(doc["scope"], "instrument", "saved scope: {doc}");
    assert_eq!(doc["instrument"], "custom-sfz", "saved instrument: {doc}");
    assert_eq!(
        doc["instrument_sfz"],
        sfz.display().to_string(),
        "saved preset must carry the custom SFZ path: {doc}"
    );
    assert_eq!(
        doc["instrument_note_octave_override"], -12,
        "saved preset must carry the sampler octave override: {doc}"
    );

    // ---- list surfaces both, with their instrument identity
    let listed = call_tool(&mut d, "yeban_list_presets", json!({ "kind": "user" }));
    assert_eq!(listed["status"], "success", "list_presets: {listed}");
    let rows = listed["data"]["presets"].as_array().expect("preset rows");
    let synth_row = rows
        .iter()
        .find(|row| row["id"] == synth_id)
        .unwrap_or_else(|| panic!("synth preset missing from list: {listed}"));
    assert_eq!(synth_row["instrument"], "yeban-synth");
    assert_eq!(synth_row["scope"], "instrument");
    let sfz_row = rows
        .iter()
        .find(|row| row["id"] == sfz_preset_id)
        .unwrap_or_else(|| panic!("custom SFZ preset missing from list: {listed}"));
    assert_eq!(sfz_row["instrument"], "custom-sfz");
    assert_eq!(sfz_row["instrumentSfz"], sfz.display().to_string());

    // ---- apply the synth preset back: sampler cleared, device restored
    let reapplied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": track_id, "presetId": synth_id, "autoMerge": true }),
    );
    assert_eq!(
        reapplied["status"], "success",
        "apply saved synth preset: {reapplied}"
    );
    let track = track_json(&mut d, &track_id);
    assert!(
        track["devices"].as_array().is_some_and(|devices| devices
            .iter()
            .any(|dev| dev["name"] == "Hollow Lead" && dev["kind"] == "InternalInstrument")),
        "synth device must be restored on the track: {track}"
    );
    assert!(
        track["sampler"].is_null(),
        "applying the synth instrument must unbind the SFZ sampler: {track}"
    );

    // ---- apply the custom SFZ preset back: sampler path + override restored
    let reapplied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": track_id, "presetId": sfz_preset_id, "autoMerge": true }),
    );
    assert_eq!(
        reapplied["status"], "success",
        "apply saved custom SFZ preset: {reapplied}"
    );
    let track = track_json(&mut d, &track_id);
    assert_eq!(
        track["sampler"]["path"],
        sfz.display().to_string(),
        "custom SFZ path must be restored on the track: {track}"
    );
    assert_eq!(
        track["sampler"]["note_octave_override"], -12,
        "octave override must be restored on the track: {track}"
    );

    // ---- vanished SFZ: apply must fail loudly, never silently dry
    std::fs::rename(&sfz, scratch.join("moved-away.sfz")).expect("move sfz away");
    let failed = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": track_id, "presetId": sfz_preset_id, "autoMerge": true }),
    );
    assert_ne!(
        failed["status"], "success",
        "apply with vanished SFZ must fail loudly: {failed}"
    );
    assert!(
        failed.to_string().contains("presetSamplesMissing"),
        "failure must name presetSamplesMissing: {failed}"
    );

    let _ = std::fs::remove_dir_all(&scratch);
}
