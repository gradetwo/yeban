//! T-FIX-2021020 (ISS-MYBONTRM-F1E42E): duplicating/placing a clip that has a
//! cued source placement must not silently produce a cue-less new placement
//! with `warnings: []`. Both `duplicateClip` copy-and-place and `placement.add`
//! disclose `placementCueNotCopied` naming the source cue, and the source cue
//! stays attached only to its original placement.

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

fn scratch_dir() -> PathBuf {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-dup-cue-disclosure-{}-{}-{seq}",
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

fn warnings_with_code<'a>(data: &'a Value, code: &str) -> Vec<&'a Value> {
    data["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter(|warning| warning["code"] == json!(code))
                .collect()
        })
        .unwrap_or_default()
}

/// Seed project with two non-master tracks; the source clip is placed at tick 0
/// on track 1 with cue A-1 "Curtain Up", and track 2 is an empty destination.
/// Returns (domain, dir, track1, track2, clip_id, source_placement_id).
fn cued_two_track_project() -> (Domain, PathBuf, String, String, String, String) {
    let dir = scratch_dir();
    let path = dir.join("dup-cue-disclosure.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 2 } }),
    );
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 50 }),
    )["project"]
        .clone();
    let master = project["master_bus_track_id"].as_str().expect("master");
    let tracks: Vec<String> = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    assert!(tracks.len() >= 2, "expected two content tracks: {project}");
    let track1 = tracks[0].clone();
    let track2 = tracks[1].clone();
    let (source_placement_id, clip_id) = project["tracks"][&track1]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .next()
        .map(|(pid, placement)| {
            (
                pid.clone(),
                placement["clip_id"].as_str().expect("clip_id").to_owned(),
            )
        })
        .expect("seed placement");
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track1, "placementId": source_placement_id, "name": "Curtain Up", "number": "A-1", "notes": "lights", "standby": false }
            ]
        }),
    );
    (domain, dir, track1, track2, clip_id, source_placement_id)
}

fn assert_source_cue_intact(domain: &Domain, source_placement_id: &str) {
    let active = domain.active_project().expect("active project");
    assert_eq!(
        active.placement_cues.len(),
        1,
        "cue must remain only on the source placement: {:?}",
        active.placement_cues
    );
    let cue = active
        .placement_cues
        .get(&source_placement_id.parse().expect("placement id"))
        .expect("source cue must remain on original placement");
    assert_eq!(cue.number, "A-1");
    assert_eq!(cue.name, "Curtain Up");
}

#[test]
fn duplicate_clip_copy_and_place_discloses_source_cue_not_copied() {
    let (mut domain, dir, _track1, track2, clip_id, source_placement_id) = cued_two_track_project();
    let receipt = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "clipId": clip_id,
            "trackId": track2,
            "ops": [{
                "kind": "duplicateClip",
                "name": "copy with cue source",
                "trackId": track2,
                "startTick": 7680
            }]
        }),
    );
    let disclosed = warnings_with_code(&receipt, "placementCueNotCopied");
    assert!(
        !disclosed.is_empty(),
        "duplicateClip must disclose dropped cue: {receipt}"
    );
    assert!(
        disclosed.iter().any(|warning| {
            warning["cueNumber"] == json!("A-1")
                && warning["cueName"] == json!("Curtain Up")
                && warning["placementId"] == json!(source_placement_id)
        }),
        "warning must name source cue/placement: {receipt}"
    );
    assert_source_cue_intact(&domain, &source_placement_id);
    let active = domain.active_project().expect("active project");
    let track2_id: yeban_model::EntityId = track2.parse().expect("track id");
    let new_placements: Vec<_> = active
        .tracks
        .get(&track2_id)
        .expect("track2")
        .clips
        .values()
        .filter(|placement| placement.start_tick == 7680)
        .collect();
    assert_eq!(new_placements.len(), 1, "copy placement must exist at 7680");
    assert!(
        !active.placement_cues.contains_key(&new_placements[0].id),
        "new placement must not inherit a cue"
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn placement_add_on_cued_clip_discloses_source_cue_not_copied() {
    let (mut domain, dir, _track1, track2, clip_id, source_placement_id) = cued_two_track_project();
    let placed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "clipId": clip_id,
            "trackId": track2,
            "ops": [],
            "placement": { "kind": "add", "startTick": 480, "durationTicks": 480 }
        }),
    );
    let disclosed = warnings_with_code(&placed, "placementCueNotCopied");
    assert!(
        !disclosed.is_empty(),
        "placement.add must disclose dropped cue: {placed}"
    );
    assert!(
        disclosed.iter().any(|warning| {
            warning["cueNumber"] == json!("A-1")
                && warning["cueName"] == json!("Curtain Up")
                && warning["placementId"] == json!(source_placement_id)
        }),
        "warning must name source cue/placement: {placed}"
    );
    assert_source_cue_intact(&domain, &source_placement_id);
    let active = domain.active_project().expect("active project");
    let track2_id: yeban_model::EntityId = track2.parse().expect("track id");
    let new_placement = active
        .tracks
        .get(&track2_id)
        .expect("track2")
        .clips
        .values()
        .find(|placement| placement.start_tick == 480)
        .expect("added placement");
    assert!(
        !active.placement_cues.contains_key(&new_placement.id),
        "added placement must not inherit a cue"
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
