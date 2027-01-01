//! Regression (ISS-MYAF7961-1F6C85): `deleteRange` and single placement
//! remove receipts must disclose destroyed placement cues and ripple-shifted
//! survivors with truthful counts. Before the fix the receipt carried only
//! all-zero note counts, so a caller could not audit cue loss (Q1/Q2) or
//! the survivor's ripple shift (7680 -> 1920) from the receipt.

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
        "yeban-delete-range-receipt-{tag}-{}-{}",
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

fn ulid(n: u64) -> String {
    format!("01MA{n:022}")
}

/// One track, three placements at 0/3840/7680 (duration 3840), cues
/// Q1 "LX1" / Q2 "LX2" / Q3 "LX3". Returns (domain, dir, track, clip).
fn cued_fixture(tag: &str) -> (Domain, PathBuf, String, String) {
    let dir = scratch_dir(tag);
    let path = dir.join("delete-range-receipt.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true,
                "seed": { "trackCount": 1 } }),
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
            "placement": { "kind": "add", "placementId": ulid(1), "startTick": 0, "durationTicks": 1920 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    // Remove seed placements so counts below are exact.
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    )["project"]
        .clone();
    let seed: Vec<(String, String)> = project["tracks"][&track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .filter(|(id, _)| id.as_str() != ulid(1))
        .map(|(id, placement)| {
            (
                id.clone(),
                placement["clip_id"].as_str().expect("seed clip").to_owned(),
            )
        })
        .collect();
    for (placement_id, seed_clip_id) in seed {
        run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": seed_clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "remove", "placementId": placement_id }
            }),
        );
    }
    for (n, start) in [(2u64, 3840u64), (3, 7680)] {
        run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "add", "placementId": ulid(n), "startTick": start, "durationTicks": 1920 }
            }),
        );
    }
    for (n, number, name) in [(1u64, "Q1", "LX1"), (2, "Q2", "LX2"), (3, "Q3", "LX3")] {
        run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{
                    "kind": "setPlacementCue", "trackId": track_id, "placementId": ulid(n),
                    "name": name, "number": number, "notes": "", "standby": false
                }]
            }),
        );
    }
    (domain, dir, track_id, clip_id)
}

#[test]
fn delete_range_receipt_discloses_destroyed_cues_and_shifted_survivor() {
    let (mut domain, dir, track_id, _clip_id) = cued_fixture("range");
    let data = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "deleteRange", "startTick": 0, "endTick": 5760,
                "trackIds": [track_id]
            }]
        }),
    );
    // Q1 [0,1920) and Q2 [3840,5760) are fully inside [0,5760): both
    // placements and their cues are destroyed; Q3 ripple-shifts.
    // Counts must say so, never all-zero.
    assert_eq!(data["removedPlacementCount"], json!(2), "{data}");
    assert_eq!(data["destroyedCueCount"], json!(2), "{data}");
    let destroyed = data["destroyedCues"].as_array().expect("destroyedCues");
    assert_eq!(destroyed.len(), 2, "{data}");
    assert_eq!(destroyed[0]["placementId"], json!(ulid(1)), "{data}");
    assert_eq!(destroyed[0]["cueNumber"], json!("Q1"), "{data}");
    assert_eq!(destroyed[0]["cueName"], json!("LX1"), "{data}");
    assert_eq!(destroyed[1]["placementId"], json!(ulid(2)), "{data}");
    assert_eq!(destroyed[1]["cueNumber"], json!("Q2"), "{data}");
    let removed = data["removedPlacements"]
        .as_array()
        .expect("removedPlacements");
    assert_eq!(removed.len(), 2, "{data}");
    assert_eq!(removed[0]["placementId"], json!(ulid(1)), "{data}");
    assert_eq!(removed[0]["startTick"], json!(0), "{data}");

    assert_eq!(data["shiftedPlacementCount"], json!(1), "{data}");
    let shifted = data["shiftedPlacements"]
        .as_array()
        .expect("shiftedPlacements");
    let q3 = shifted
        .iter()
        .find(|entry| entry["placementId"] == json!(ulid(3)))
        .expect("Q3 survivor shift disclosed");
    assert_eq!(q3["oldStartTick"], json!(7680), "{data}");
    assert_eq!(q3["newStartTick"], json!(1920), "{data}");
    assert_eq!(q3["cueNumber"], json!("Q3"), "{data}");

    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn single_placement_remove_receipt_discloses_destroyed_cue() {
    let (mut domain, dir, _track_id, clip_id) = cued_fixture("single");
    let data = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "remove", "placementId": ulid(2) }
        }),
    );
    assert_eq!(data["removedPlacementCount"], json!(1), "{data}");
    assert_eq!(data["destroyedCueCount"], json!(1), "{data}");
    let destroyed = data["destroyedCues"].as_array().expect("destroyedCues");
    assert_eq!(destroyed.len(), 1, "{data}");
    assert_eq!(destroyed[0]["placementId"], json!(ulid(2)), "{data}");
    assert_eq!(destroyed[0]["cueNumber"], json!("Q2"), "{data}");
    assert_eq!(destroyed[0]["cueName"], json!("LX2"), "{data}");

    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}
