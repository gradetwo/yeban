//! T-FIX-2021048 (ISS-MYBT118I-7D0274): `duplicateClip` copy-and-place onto
//! an overlapping interval returned `warnings=[]`, while `placement.add`
//! at the same position disclosed `placementOverlap`. The duplicate path
//! must disclose the same warning; adjacent (non-overlapping) placement
//! stays warning-free.

use std::path::PathBuf;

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
        "yeban-duplicate-clip-overlap-{tag}-{}-{}",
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

fn content_tracks(domain: &mut Domain) -> Vec<String> {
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
    let mut tracks: Vec<String> = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    tracks
}

fn create_placed_clip(
    domain: &mut Domain,
    track: &str,
    name: &str,
    start_tick: u64,
    duration_ticks: u64,
    pitch: u64,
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
                { "kind": "add", "note": { "pitch": pitch, "startTick": 0, "durationTicks": 120, "velocity": 96 } }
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

fn overlap_warnings(data: &Value) -> Vec<Value> {
    data["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter(|w| w["code"] == "placementOverlap")
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn seeded(tag: &str) -> (Domain, Vec<String>, String, String) {
    let dir = scratch_dir(tag);
    let path = dir.join("pv.yeban");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 2, "notes": [] } }),
    );
    let tracks = content_tracks(&mut domain);
    assert_eq!(tracks.len(), 2, "seed must give two content tracks");
    let (clip_id, placement_id) = create_placed_clip(&mut domain, &tracks[0], "Motif", 0, 3840, 60);
    (domain, tracks, clip_id, placement_id)
}

#[test]
fn duplicate_clip_same_track_overlap_warns() {
    let (mut domain, tracks, clip_id, placement_id) = seeded("same");
    let dup = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "duplicateClip", "trackId": tracks[0], "startTick": 1920, "name": "DupOverlap" }]
        }),
    );
    let warnings = overlap_warnings(&dup);
    assert_eq!(warnings.len(), 1, "overlap must warn once: {dup}");
    let warning = &warnings[0];
    assert_eq!(warning["blocking"], json!(false));
    assert_eq!(warning["trackId"], json!(tracks[0]));
    assert_eq!(warning["otherPlacementId"], json!(placement_id));
    assert_eq!(warning["startTick"], json!(1920));
    assert_eq!(warning["endTick"], json!(5760));
    assert_eq!(warning["otherStartTick"], json!(0));
    assert_eq!(warning["otherEndTick"], json!(3840));
    assert_eq!(warning["overlapStartTick"], json!(1920));
    assert_eq!(warning["overlapEndTick"], json!(3840));
    assert_eq!(warning["sameStart"], json!(false));

    let same_start = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "duplicateClip", "trackId": tracks[0], "startTick": 0, "name": "DupSameStart" }]
        }),
    );
    assert!(
        overlap_warnings(&same_start)
            .iter()
            .any(|w| w["sameStart"] == json!(true) && w["otherPlacementId"] == json!(placement_id)),
        "same-start duplicate must warn with sameStart: {same_start}"
    );
}

#[test]
fn duplicate_clip_cross_track_overlap_warns() {
    let (mut domain, tracks, clip_id, _placement_id) = seeded("cross");
    let (_other_clip, other_placement) =
        create_placed_clip(&mut domain, &tracks[1], "Other", 0, 3840, 64);
    let dup = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "duplicateClip", "trackId": tracks[1], "startTick": 3839, "name": "DupCross" }]
        }),
    );
    let warnings = overlap_warnings(&dup);
    assert_eq!(
        warnings.len(),
        1,
        "1-tick cross-track overlap must warn: {dup}"
    );
    assert_eq!(warnings[0]["trackId"], json!(tracks[1]));
    assert_eq!(warnings[0]["otherPlacementId"], json!(other_placement));
    assert_eq!(warnings[0]["overlapStartTick"], json!(3839));
    assert_eq!(warnings[0]["overlapEndTick"], json!(3840));
}

#[test]
fn duplicate_clip_adjacent_placement_stays_warning_free() {
    let (mut domain, tracks, clip_id, _placement_id) = seeded("adjacent");
    let dup = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "duplicateClip", "trackId": tracks[0], "startTick": 3840, "name": "DupAdjacent" }]
        }),
    );
    assert!(
        overlap_warnings(&dup).is_empty(),
        "adjacent placement must not warn overlap: {dup}"
    );
}
