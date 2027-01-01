//! T-FIX-2020598: deleting or moving a placement that carries a placement
//! cue must disclose the cue in the edit receipt warnings. Cleanup of the
//! cue entry itself already landed with the orphan-cue work; this pins the
//! disclosure half (remove, removeTrack, deleteRange, batch move) so the
//! cue never vanishes or travels silently.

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
        "yeban-cue-disclosure-{}-{}-{seq}",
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

/// Fresh project with one cued placement (cue Q7 "Show A") on one track.
/// Returns (domain, dir, track_id, clip_id, placement_id).
fn cued_project() -> (Domain, PathBuf, String, String, String) {
    let dir = scratch_dir();
    let path = dir.join("cue-disclosure.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 50 }),
    )["project"]
        .clone();
    let master = project["master_bus_track_id"].as_str().expect("master");
    let track_id = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .cloned()
        .expect("track");
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "Cue Clip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    )["project"]
        .clone();
    let placement_id = project["tracks"][&track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find_map(|(pid, placement)| (placement["clip_id"] == json!(clip_id)).then(|| pid.clone()))
        .expect("placement");
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": placement_id, "name": "Show A", "number": "7", "notes": "actor entrance", "standby": true }
            ]
        }),
    );
    (domain, dir, track_id, clip_id, placement_id)
}

fn assert_cue_removed_disclosed(data: &Value, placement_id: &str) {
    let removed = warnings_with_code(data, "placementCueRemoved");
    assert_eq!(removed.len(), 1, "cue removal must be disclosed: {data}");
    assert_eq!(removed[0]["placementId"], json!(placement_id), "{data}");
    assert_eq!(removed[0]["cueNumber"], json!("7"), "{data}");
    assert_eq!(removed[0]["cueName"], json!("Show A"), "{data}");
}

#[test]
fn placement_remove_discloses_removed_cue() {
    let (mut domain, dir, _track_id, clip_id, placement_id) = cued_project();
    let removed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "remove", "placementId": placement_id }
        }),
    );
    assert_cue_removed_disclosed(&removed, &placement_id);
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn remove_track_discloses_removed_cue() {
    let (mut domain, dir, track_id, _clip_id, placement_id) = cued_project();
    let removed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "removeTrack", "trackId": track_id }]
        }),
    );
    assert_cue_removed_disclosed(&removed, &placement_id);
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn delete_range_discloses_removed_cue() {
    let (mut domain, dir, track_id, _clip_id, placement_id) = cued_project();
    let removed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "deleteRange", "trackIds": [track_id], "startTick": 0, "endTick": 3840 }]
        }),
    );
    assert_cue_removed_disclosed(&removed, &placement_id);
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn placement_move_discloses_retained_cue() {
    let (mut domain, dir, _track_id, clip_id, placement_id) = cued_project();
    let moved = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "move", "placementIds": [placement_id], "deltaTick": 960 }
        }),
    );
    let disclosed = warnings_with_code(&moved, "placementCueMoved");
    assert_eq!(disclosed.len(), 1, "cue move must be disclosed: {moved}");
    assert_eq!(disclosed[0]["placementId"], json!(placement_id), "{moved}");
    assert_eq!(disclosed[0]["cueNumber"], json!("7"), "{moved}");
    assert_eq!(disclosed[0]["cueName"], json!("Show A"), "{moved}");
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
