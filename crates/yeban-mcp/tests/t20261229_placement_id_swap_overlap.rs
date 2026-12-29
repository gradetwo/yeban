//! T-FIX-2020333 / ISS-MY8HYXZ5-018F54 + ISS-MY8HZPOR-699638:
//! default placement IDs must not collide after a move vacates a start tick,
//! two cues must be swappable in one call, and add/move overlap must expose
//! the same warning policy.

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
        "yeban-placement-id-swap-{tag}-{}-{}",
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

fn track_id(domain: &mut Domain) -> String {
    let project = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    )["project"]
        .clone();
    let master = project["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("content track")
        .clone()
}

fn create_placed_clip(
    domain: &mut Domain,
    track: &str,
    name: &str,
    start_tick: u64,
    duration_ticks: u64,
) -> (String, String) {
    let created = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "create": true,
            "clipName": name,
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 120, "velocity": 96 } }
            ],
            "placement": { "kind": "add", "startTick": start_tick, "durationTicks": duration_ticks }
        }),
    );
    (
        created["clip"]["clipId"]
            .as_str()
            .expect("clipId")
            .to_owned(),
        created["placement"]["placementId"]
            .as_str()
            .expect("placementId")
            .to_owned(),
    )
}

fn track_clips(domain: &mut Domain, track: &str) -> Value {
    run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    )["project"]["tracks"][track]["clips"]
        .clone()
}

fn warnings_have_code(data: &Value, code: &str) -> bool {
    data["warnings"]
        .as_array()
        .is_some_and(|warnings| warnings.iter().any(|w| w["code"] == code))
}

#[test]
fn default_placement_id_is_minted_after_move_frees_original_start() {
    let dir = scratch_dir("mint");
    let path = dir.join("pv.yeban");
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1, "notes": [] } }),
    );
    assert_eq!(opened["created"], json!(true), "{opened}");
    let track = track_id(&mut domain);
    let (clip_id, original_placement) = create_placed_clip(&mut domain, &track, "Cue", 0, 480);

    let moved = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "move", "placementId": original_placement, "startTick": 480 }
        }),
    );
    assert_eq!(moved["placement"]["startTick"], json!(480), "{moved}");

    let readded = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    let new_placement = readded["placement"]["placementId"]
        .as_str()
        .expect("new placementId");
    assert_ne!(
        new_placement, original_placement,
        "default id must not reuse the moved placement's id: {readded}"
    );
    assert_eq!(readded["placement"]["startTick"], json!(0), "{readded}");

    let clips = track_clips(&mut domain, &track);
    assert_eq!(
        clips[&original_placement]["start_tick"],
        json!(480),
        "{clips}"
    );
    assert_eq!(clips[new_placement]["start_tick"], json!(0), "{clips}");

    // Explicit id collision must stay loud, never auto-minted.
    let explicit_conflict = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": {
                "kind": "add",
                "placementId": original_placement,
                "startTick": 0,
                "durationTicks": 480
            }
        }),
    );
    assert_eq!(
        explicit_conflict["status"],
        json!("error"),
        "{explicit_conflict}"
    );
    assert_eq!(
        explicit_conflict["error"]["data"]["reason"],
        json!("placementIdConflict"),
        "{explicit_conflict}"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn swap_placement_op_exchanges_two_cues_in_one_call() {
    let dir = scratch_dir("swap");
    let path = dir.join("swap.yeban");
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1, "notes": [] } }),
    );
    assert_eq!(opened["created"], json!(true), "{opened}");
    let track = track_id(&mut domain);
    let (clip_id, first) = create_placed_clip(&mut domain, &track, "CueA", 0, 480);
    let added_second = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "add", "startTick": 480, "durationTicks": 480 }
        }),
    );
    let second = added_second["placement"]["placementId"]
        .as_str()
        .expect("second placementId")
        .to_owned();
    assert_ne!(first, second, "{added_second}");

    let swapped = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "swap", "placementId": first, "otherPlacementId": second }
        }),
    );
    assert_eq!(
        swapped["placement"]["placementId"],
        json!(first),
        "{swapped}"
    );

    let clips = track_clips(&mut domain, &track);
    assert_eq!(clips[&first]["start_tick"], json!(480), "{clips}");
    assert_eq!(clips[&second]["start_tick"], json!(0), "{clips}");

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn add_and_move_overlap_warnings_use_one_policy() {
    let dir = scratch_dir("overlap");
    let path = dir.join("overlap.yeban");
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1, "notes": [] } }),
    );
    assert_eq!(opened["created"], json!(true), "{opened}");
    let track = track_id(&mut domain);
    let (_first_clip, first_placement) = create_placed_clip(&mut domain, &track, "CueOne", 0, 480);

    // Adding a second clip at the same start overlaps the first: allow, but warn.
    let added = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "create": true,
            "clipName": "CueTwo",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 64, "startTick": 0, "durationTicks": 120, "velocity": 96 } }
            ],
            "placement": { "kind": "add", "startTick": 960, "durationTicks": 480 }
        }),
    );
    let (second_clip, second_placement) = (
        added["clip"]["clipId"].as_str().expect("clipId").to_owned(),
        added["placement"]["placementId"]
            .as_str()
            .expect("placementId")
            .to_owned(),
    );

    // Move the second clip onto the first clip's start: same warning contract.
    let moved = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": second_clip,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "move", "placementId": second_placement, "startTick": 0 }
        }),
    );
    let warnings = moved["warnings"].as_array().cloned().unwrap_or_default();
    assert!(
        warnings
            .iter()
            .any(|w| w["code"] == "placementOverlap" && w["sameStart"] == json!(true)),
        "move overlap must warn placementOverlap with sameStart: {moved}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w["otherPlacementId"] == json!(first_placement)),
        "warning must name the overlapped placement: {moved}"
    );

    // Add overlap on a third clip gets the identical warning code and policy.
    let added_overlap = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "create": true,
            "clipName": "CueThree",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 67, "startTick": 0, "durationTicks": 120, "velocity": 96 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    assert!(
        warnings_have_code(&added_overlap, "placementOverlap"),
        "add overlap must warn with the same code: {added_overlap}"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn swap_placement_op_supports_cross_track_positions() {
    let dir = scratch_dir("swap-cross-track");
    let path = dir.join("swap-cross.yeban");
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 2, "notes": [] } }),
    );
    assert_eq!(opened["created"], json!(true), "{opened}");
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    )["project"]
        .clone();
    let master = project["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let mut tracks: Vec<String> = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    assert_eq!(tracks.len(), 2, "{project}");
    let (clip_id, first) = create_placed_clip(&mut domain, &tracks[0], "CueA", 0, 480);
    let added_second = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": tracks[1],
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "add", "startTick": 480, "durationTicks": 480 }
        }),
    );
    let second = added_second["placement"]["placementId"]
        .as_str()
        .expect("second placementId")
        .to_owned();

    let swapped = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "swap", "placementId": first, "otherPlacementId": second }
        }),
    );
    assert_eq!(
        swapped["placement"]["trackId"],
        json!(tracks[1]),
        "{swapped}"
    );
    assert_eq!(swapped["placement"]["startTick"], json!(480), "{swapped}");
    let clips_first = track_clips(&mut domain, &tracks[1]);
    let clips_second = track_clips(&mut domain, &tracks[0]);
    assert_eq!(
        clips_first[&first]["start_tick"],
        json!(480),
        "{clips_first}"
    );
    assert_eq!(
        clips_second[&second]["start_tick"],
        json!(0),
        "{clips_second}"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}

fn write_tone_wav(path: &std::path::Path) {
    let frames = 24_000u32;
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

#[test]
fn audio_import_default_placement_id_is_minted_after_move() {
    let dir = scratch_dir("audio-mint");
    let path = dir.join("audio.yeban");
    let wav = dir.join("tone.wav");
    write_tone_wav(&wav);
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1, "notes": [] } }),
    );
    assert_eq!(opened["created"], json!(true), "{opened}");
    let track = track_id(&mut domain);
    let imported = run_tool(
        &mut domain,
        "yeban_import_audio",
        json!({
            "path": wav.to_string_lossy(),
            "name": "Tone",
            "license": "CC0-1.0",
            "trackId": track,
            "startTick": 0,
            "durationTicks": 480
        }),
    );
    let clip_id = imported["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let old_placement = imported["placement"]["placementId"]
        .as_str()
        .expect("placementId")
        .to_owned();
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "move", "placementId": old_placement, "startTick": 480 }
        }),
    );
    let reimported = run_tool(
        &mut domain,
        "yeban_import_audio",
        json!({
            "path": wav.to_string_lossy(),
            "name": "Tone",
            "license": "CC0-1.0",
            "trackId": track,
            "startTick": 0,
            "durationTicks": 480
        }),
    );
    let new_placement = reimported["placement"]["placementId"]
        .as_str()
        .expect("new placementId");
    assert_ne!(new_placement, old_placement, "{reimported}");
    let clips = track_clips(&mut domain, &track);
    assert_eq!(clips[new_placement]["start_tick"], json!(0), "{clips}");
    assert_eq!(clips[&old_placement]["start_tick"], json!(480), "{clips}");

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
