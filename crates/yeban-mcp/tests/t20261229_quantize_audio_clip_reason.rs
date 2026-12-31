//! T-FIX-2020339 regression tests (ISS-MY8IT3NJ-F83FD0):
//! `edit_notes` clip-level ops must distinguish a truly missing clip
//! (`clipNotFound`) from an existing clip of the wrong content kind
//! (`clipNotMidi` / `clipNotAudio`), and the wrong-kind hint must name the
//! usable alternative instead of telling the caller to re-check the id.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_json(dispatcher: &mut Dispatcher, id: &str, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
    .to_string();
    dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response")
        .result
        .expect("result")
}

fn write_pcm16_mono_wav(path: &std::path::Path, sample_rate: u32, frames: u32) {
    let data_len = frames * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.resize(44 + data_len as usize, 0);
    std::fs::write(path, bytes).expect("write wav");
}

/// Project with one MIDI clip and one (pool-only) audio clip.
/// Returns (track_id, midi_clip_id, audio_clip_id).
fn project_with_midi_and_audio_clips(dispatcher: &mut Dispatcher) -> (String, String, String) {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stamp = format!(
        "{}-{}-{seq}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let dir = std::env::temp_dir().join(format!("yeban-quantize-audio-reason-{stamp}"));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let project_path = dir.join("project.yeban");
    let opened = call_json(
        dispatcher,
        "open",
        "yeban_open_project",
        json!({ "create": true, "path": project_path.display().to_string(), "title": "Clip Kind" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let queried = call_json(
        dispatcher,
        "q-track",
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = queried["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let track_id = queried["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track");
    let created = call_json(
        dispatcher,
        "create-midi",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "MidiClip",
            "autoMerge": true,
            "ops": [{ "kind": "addNotes", "notes": [
                { "startTick": 10, "pitch": 60, "durationTicks": 240, "velocity": 80 }
            ]}]
        }),
    );
    assert_eq!(
        created["status"], "success",
        "create midi failed: {created}"
    );
    let midi_clip_id = created["data"]["clip"]["clipId"]
        .as_str()
        .expect("midi clipId")
        .to_owned();

    let wav_path = dir.join("tone.wav");
    write_pcm16_mono_wav(&wav_path, 48_000, 4_800);
    let imported = call_json(
        dispatcher,
        "import-audio",
        "yeban_import_audio",
        json!({
            "path": wav_path.display().to_string(),
            "name": "AudioClip",
            "license": "CC0-1.0"
        }),
    );
    assert_eq!(imported["status"], "success", "import failed: {imported}");
    let audio_clip_id = imported["data"]["clip"]["clipId"]
        .as_str()
        .expect("audio clipId")
        .to_owned();
    (track_id, midi_clip_id, audio_clip_id)
}

fn hint_and_next_step(resp: &Value) -> String {
    let data = &resp["error"]["data"];
    format!(
        "{} {}",
        data["hint"].as_str().unwrap_or(""),
        data["nextStep"]["action"].as_str().unwrap_or("")
    )
}

#[test]
fn quantize_clip_on_audio_clip_reports_clip_not_midi_with_alignment_hint() {
    let mut d = new_dispatcher();
    let (track_id, _midi_clip_id, audio_clip_id) = project_with_midi_and_audio_clips(&mut d);

    let resp = call_json(
        &mut d,
        "quantize-audio",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": audio_clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "quantizeClip", "gridTicks": 240 }]
        }),
    );
    assert_eq!(resp["isError"], true, "quantize audio must fail: {resp}");
    assert_ne!(
        resp["error"]["code"], "CLIP_NOT_FOUND",
        "existing audio clip is not missing: {resp}"
    );
    assert_eq!(
        resp["error"]["data"]["reason"], "clipNotMidi",
        "wrong-kind reason must be clipNotMidi: {resp}"
    );
    assert_eq!(
        resp["error"]["data"]["clipId"], audio_clip_id,
        "error must echo the existing clip id: {resp}"
    );
    assert_eq!(
        resp["error"]["data"]["stateChanged"], false,
        "rejected quantize must not change state: {resp}"
    );
    let guidance = hint_and_next_step(&resp);
    assert!(
        guidance.contains("move") && guidance.contains("startTick"),
        "hint/nextStep must name the placement-move alignment means: {resp}"
    );
    assert!(
        guidance.contains("round(startTick/gridTicks)*gridTicks"),
        "hint/nextStep must give the snapped-tick math: {resp}"
    );
    for misleading in ["entities", "确认目标 id", "确认 id", "check the id"] {
        assert!(
            !guidance.contains(misleading),
            "hint/nextStep must not guide to re-checking the id ({misleading}): {resp}"
        );
    }
}

#[test]
fn quantize_clip_on_missing_clip_still_reports_clip_not_found() {
    let mut d = new_dispatcher();
    let (track_id, _midi_clip_id, _audio_clip_id) = project_with_midi_and_audio_clips(&mut d);
    // Syntactically valid ULID that is not in the clip pool.
    let missing_clip_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

    let resp = call_json(
        &mut d,
        "quantize-missing",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": missing_clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "quantizeClip", "gridTicks": 240 }]
        }),
    );
    assert_eq!(resp["isError"], true, "quantize missing must fail: {resp}");
    assert_eq!(
        resp["error"]["code"], "CLIP_NOT_FOUND",
        "truly missing clip keeps CLIP_NOT_FOUND: {resp}"
    );
    assert_eq!(
        resp["error"]["data"]["reason"], "clipNotFound",
        "truly missing clip keeps clipNotFound reason: {resp}"
    );
}

#[test]
fn set_clip_gain_on_midi_clip_reports_clip_not_audio() {
    let mut d = new_dispatcher();
    let (track_id, midi_clip_id, _audio_clip_id) = project_with_midi_and_audio_clips(&mut d);

    let resp = call_json(
        &mut d,
        "gain-midi",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": midi_clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "setClipGain", "clipId": midi_clip_id, "gainDb": -3.0 }]
        }),
    );
    assert_eq!(
        resp["isError"], true,
        "setClipGain on MIDI must fail: {resp}"
    );
    assert_ne!(
        resp["error"]["code"], "CLIP_NOT_FOUND",
        "existing MIDI clip is not missing: {resp}"
    );
    assert_eq!(
        resp["error"]["data"]["reason"], "clipNotAudio",
        "wrong-kind reason must be clipNotAudio: {resp}"
    );
    let guidance = hint_and_next_step(&resp);
    assert!(
        guidance.contains("音频片段"),
        "hint/nextStep must state gain applies to audio clips only: {resp}"
    );
    assert!(
        !guidance.contains("entities") && !guidance.contains("确认目标 id"),
        "hint/nextStep must not guide to re-checking the id: {resp}"
    );
}
