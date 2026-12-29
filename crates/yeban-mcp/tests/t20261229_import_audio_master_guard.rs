//! T-FIX-2020355 / T-FIX-2020358: `yeban_import_audio` must loudly reject
//! non-content tracks (Master bus and AuxReturn) as placement targets
//! (ISS-MY8N4WII-9D999C / ISS-MY8NW9UV-FC7FBB). They are buses, not clip
//! lanes: audio placed there sounded while bypassing track
//! mixing/mute/solo/routing. The target check runs before any file read or
//! decode, and the rejection must be atomic (no clip, no placement, no
//! asset registration, no history growth), while normal tracks and
//! pool-only import keep working. `yeban_edit_notes` placement `add`
//! shares the same guard.

use std::path::PathBuf;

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
        "yeban-import-audio-master-guard-{tag}-{}-{}",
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

/// 0.25 s of non-silent PCM16 mono at 48 kHz (the issue's repro shape).
fn write_tone_wav(path: &std::path::Path) {
    let frames = 12_000u32;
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

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    wav: PathBuf,
    master_id: String,
    track_id: String,
    aux_id: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let wav = dir.join("tone.wav");
    write_tone_wav(&wav);
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true,
                "seed": { "trackCount": 1 } }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let track_id = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master_id)
        .expect("one normal track")
        .clone();
    let aux_id = "01J8ZQ000000000000000000AX".to_owned();
    let added = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true,
                "ops": [{ "kind": "addTrack", "name": "Aux",
                          "trackKind": "AuxReturn", "trackId": aux_id }] }),
    );
    assert_eq!(added["status"], json!("success"), "addTrack Aux: {added}");
    Fixture {
        domain,
        dir,
        wav,
        master_id,
        track_id,
        aux_id,
    }
}

impl Fixture {
    fn import(&mut self, extra: Value) -> Value {
        let mut args = json!({
            "path": self.wav.to_string_lossy(),
            "name": "Tone",
            "license": "CC0-1.0",
        });
        args.as_object_mut()
            .expect("args object")
            .extend(extra.as_object().expect("extra object").clone());
        run_result(&mut self.domain, "yeban_import_audio", args)
    }

    fn clip_count(&mut self, track_id: &str) -> usize {
        let query = run_tool(
            &mut self.domain,
            "yeban_query_project",
            json!({ "fields": ["tracks"], "limit": 100 }),
        );
        query["project"]["tracks"][track_id]["clips"]
            .as_object()
            .map_or(0, serde_json::Map::len)
    }
}

fn assert_master_rejection(result: &Value, track_id: &str, master_id: &str) {
    assert_eq!(
        result["status"],
        json!("error"),
        "import onto Master must be rejected, not silently placed: {result}"
    );
    let data = &result["error"]["data"];
    assert_eq!(
        data["reason"],
        json!("masterBusTrackCannotReceiveClips"),
        "{result}"
    );
    assert_eq!(data["trackId"], json!(track_id), "{result}");
    assert_eq!(data["masterBusTrackId"], json!(master_id), "{result}");
    assert_eq!(data["trackKind"], json!("Master"), "{result}");
    assert_eq!(data["stateChanged"], json!(false), "{result}");
    let hint = data["hint"].as_str().unwrap_or_default();
    assert!(
        hint.contains("trackId") && hint.contains("普通音频轨") && !hint.contains("AuxReturn"),
        "hint must name the actionable alternative: {result}"
    );
}

#[test]
fn import_audio_onto_master_bus_is_loudly_rejected_atomically() {
    let mut fx = fixture("reject");
    let commits = fx.domain.commit_count();
    let assets = fx.domain.asset_count();

    let result = fx.import(json!({ "trackId": fx.master_id, "startTick": 0 }));
    assert_master_rejection(&result, &fx.master_id.clone(), &fx.master_id.clone());

    // Atomic: no placement, no clip/asset side effects, no history growth.
    assert_eq!(fx.clip_count(&fx.master_id.clone()), 0);
    assert_eq!(fx.domain.commit_count(), commits);
    assert_eq!(fx.domain.asset_count(), assets);

    // The same file still imports pool-only afterwards and is really
    // created (proves the rejection left no half-registered clip behind).
    let pooled = fx.import(json!({}));
    assert_eq!(pooled["status"], json!("success"), "{pooled}");
    assert_eq!(pooled["data"]["created"], json!(true), "{pooled}");
    assert_eq!(pooled["data"]["placement"], Value::Null, "{pooled}");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn import_audio_onto_extra_master_kind_track_is_rejected() {
    // A surplus Master-kind track that is not the bus id (legacy/crafted
    // project; addTrack refuses to create one) must not become a clip lane
    // either — same is_master_bus_track rule as mute/solo.
    use std::str::FromStr as _;
    let dir = scratch_dir("extra-master");
    let wav = dir.join("tone.wav");
    write_tone_wav(&wav);
    let mut project = yeban_model::samples::demo_project();
    let bus_id = project.master_bus_track_id;
    let extra_id =
        yeban_model::EntityId::from_str("01J8ZQ000000000000000000MS").expect("extra master id");
    let mut spare = project.tracks.get(&bus_id).expect("demo master").clone();
    spare.id = extra_id;
    spare.name = "Spare Master".to_owned();
    spare.clips.clear();
    project.tracks.insert(extra_id, spare);
    let assets: std::collections::BTreeMap<_, _> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let bytes = yeban_model::container::write_project_container(&project, &[], &assets)
        .expect("write legacy project");
    let path = dir.join("legacy.yeban");
    std::fs::write(&path, bytes).expect("save legacy project");

    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    let mut fx = Fixture {
        domain,
        dir,
        wav,
        master_id: bus_id.to_canonical_string(),
        track_id: String::new(),
        aux_id: String::new(),
    };
    let commits = fx.domain.commit_count();
    let extra = extra_id.to_canonical_string();
    let result = fx.import(json!({ "trackId": extra, "startTick": 0 }));
    assert_master_rejection(&result, &extra, &fx.master_id.clone());
    assert_eq!(fx.clip_count(&extra), 0);
    assert_eq!(fx.domain.commit_count(), commits);
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn import_audio_onto_normal_track_still_places() {
    let mut fx = fixture("normal");
    let before = fx.clip_count(&fx.track_id.clone());
    let result = fx.import(json!({ "trackId": fx.track_id, "startTick": 0 }));
    assert_eq!(result["status"], json!("success"), "{result}");
    assert_eq!(result["data"]["applied"], json!(true), "{result}");
    assert_eq!(
        result["data"]["placement"]["placed"],
        json!(true),
        "{result}"
    );
    assert_eq!(
        result["data"]["placement"]["trackId"],
        json!(fx.track_id),
        "{result}"
    );
    assert_eq!(fx.clip_count(&fx.track_id.clone()), before + 1);
    assert_eq!(fx.clip_count(&fx.master_id.clone()), 0);
    let _ = std::fs::remove_dir_all(&fx.dir);
}

fn assert_aux_rejection(result: &Value, aux_id: &str) {
    assert_eq!(
        result["status"],
        json!("error"),
        "import onto AuxReturn must be rejected, not silently placed: {result}"
    );
    let data = &result["error"]["data"];
    assert_eq!(
        data["reason"],
        json!("auxReturnTrackCannotHoldPlacement"),
        "{result}"
    );
    assert_eq!(data["trackId"], json!(aux_id), "{result}");
    assert_eq!(data["trackKind"], json!("AuxReturn"), "{result}");
    assert_eq!(data["stateChanged"], json!(false), "{result}");
    let hint = data["hint"].as_str().unwrap_or_default();
    assert!(
        hint.contains("trackId") && hint.contains("普通音频轨"),
        "hint must point at a content track or pool-only: {result}"
    );
}

#[test]
fn import_audio_onto_aux_return_is_loudly_rejected_atomically() {
    let mut fx = fixture("aux-reject");
    let commits = fx.domain.commit_count();
    let assets = fx.domain.asset_count();

    let result = fx.import(json!({ "trackId": fx.aux_id, "startTick": 0 }));
    assert_aux_rejection(&result, &fx.aux_id.clone());

    // dryRun takes the same rejection (shared plan()).
    let dry = fx.import(json!({ "trackId": fx.aux_id, "startTick": 0, "dryRun": true }));
    assert_aux_rejection(&dry, &fx.aux_id.clone());
    let dry_master = fx.import(json!({ "trackId": fx.master_id, "startTick": 0, "dryRun": true }));
    assert_master_rejection(&dry_master, &fx.master_id.clone(), &fx.master_id.clone());

    assert_eq!(fx.clip_count(&fx.aux_id.clone()), 0);
    assert_eq!(fx.domain.commit_count(), commits);
    assert_eq!(fx.domain.asset_count(), assets);

    // Pool-only afterwards really creates the clip (no half-registration).
    let pooled = fx.import(json!({}));
    assert_eq!(pooled["status"], json!("success"), "{pooled}");
    assert_eq!(pooled["data"]["created"], json!(true), "{pooled}");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn bad_file_onto_non_content_track_reports_target_not_decode_error() {
    // Target validation precedes reading/decoding: a garbage file aimed at
    // Master/AuxReturn must report the target reason, not a decode failure.
    let mut fx = fixture("bad-file");
    let bad = fx.dir.join("garbage.wav");
    std::fs::write(&bad, b"not audio at all").expect("write garbage");
    let commits = fx.domain.commit_count();

    let onto_master = fx.import(json!({
        "path": bad.to_string_lossy(), "trackId": fx.master_id, "startTick": 0
    }));
    assert_master_rejection(&onto_master, &fx.master_id.clone(), &fx.master_id.clone());

    let onto_aux = fx.import(json!({
        "path": bad.to_string_lossy(), "trackId": fx.aux_id, "startTick": 0
    }));
    assert_aux_rejection(&onto_aux, &fx.aux_id.clone());

    // Even a nonexistent file reports the target first (no disk read yet).
    let missing = fx.import(json!({
        "path": fx.dir.join("nope.wav").to_string_lossy(),
        "trackId": fx.aux_id, "startTick": 0
    }));
    assert_aux_rejection(&missing, &fx.aux_id.clone());
    assert_eq!(fx.domain.commit_count(), commits);
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn edit_notes_placement_add_onto_non_content_track_is_rejected() {
    // Audit follow-through: placement `add` via edit_notes had the same
    // hole (pool clip could be placed on Master/AuxReturn and sound).
    let mut fx = fixture("edit-notes-add");
    let pooled = fx.import(json!({}));
    assert_eq!(pooled["status"], json!("success"), "{pooled}");
    let clip_id = pooled["data"]["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let commits = fx.domain.commit_count();

    for (target, reason) in [
        (fx.aux_id.clone(), "auxReturnTrackCannotHoldPlacement"),
        (fx.master_id.clone(), "masterBusTrackCannotReceiveClips"),
    ] {
        let result = run_result(
            &mut fx.domain,
            "yeban_edit_notes",
            json!({ "trackId": target, "clipId": clip_id, "autoMerge": true,
                    "ops": [],
                    "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 } }),
        );
        assert_eq!(result["status"], json!("error"), "{result}");
        assert_eq!(result["error"]["data"]["reason"], json!(reason), "{result}");
        assert_eq!(
            result["error"]["data"]["stateChanged"],
            json!(false),
            "{result}"
        );
        assert_eq!(fx.clip_count(&target), 0);
    }
    assert_eq!(fx.domain.commit_count(), commits);

    // The same placement onto the normal track still works.
    let before = fx.clip_count(&fx.track_id.clone());
    let ok = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({ "trackId": fx.track_id, "clipId": clip_id, "autoMerge": true,
                "ops": [],
                "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 } }),
    );
    assert_eq!(ok["status"], json!("success"), "{ok}");
    assert_eq!(fx.clip_count(&fx.track_id.clone()), before + 1);
    let _ = std::fs::remove_dir_all(&fx.dir);
}
