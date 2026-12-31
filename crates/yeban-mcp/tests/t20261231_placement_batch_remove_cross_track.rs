//! T-FIX-2020682: placement batch remove (`placementIds`) and cross-track
//! move (target `trackId`, single and batch) must be atomic: any bad id or
//! bad target track rejects the whole batch with `stateChanged: false`,
//! success is one undo step, and undo/redo restore track and start exactly.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_raw(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_raw(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn run_error(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_raw(domain, name, args);
    assert_eq!(
        value["status"],
        json!("error"),
        "{name} unexpectedly ok: {value}"
    );
    value["error"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-placement-batch-{tag}-{}-{}",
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

/// Open a seeded project and return its content track ids (master excluded).
fn open_tracks(domain: &mut Domain, tag: &str) -> Vec<String> {
    let dir = scratch_dir(tag);
    let path = dir.join("batch.yeban");
    let opened = run_tool(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 4 } }),
    );
    assert_eq!(opened["created"], json!(true), "{opened}");
    let project = query_project(domain);
    let master = project["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let tracks: Vec<String> = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    assert!(tracks.len() >= 3, "need 3 content tracks: {tracks:?}");
    tracks
}

fn query_project(domain: &mut Domain) -> Value {
    run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    )["project"]
        .clone()
}

/// `(trackId, startTick)` of a placement, or `None` when absent project-wide.
fn placement_at(domain: &mut Domain, placement_id: &str) -> Option<(String, u64)> {
    let project = query_project(domain);
    for (track_id, track) in project["tracks"].as_object().expect("tracks") {
        if let Some(placement) = track["clips"].get(placement_id) {
            return Some((
                track_id.clone(),
                placement["start_tick"].as_u64().expect("start_tick"),
            ));
        }
    }
    None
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
                { "kind": "add", "note": { "pitch": 60 + (start_tick / 240), "startTick": 0, "durationTicks": 120, "velocity": 96 } }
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

const BOGUS_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

#[test]
fn batch_remove_is_atomic_and_one_undo_restores_all() {
    let mut domain = Domain::new();
    let tracks = open_tracks(&mut domain, "remove");
    let (_clip_a, place_a) = create_placed_clip(&mut domain, &tracks[0], "A", 0, 480);
    let (_clip_b, place_b) = create_placed_clip(&mut domain, &tracks[1], "B", 960, 480);
    let (_clip_c, place_c) = create_placed_clip(&mut domain, &tracks[0], "C", 1920, 480);

    // One bad id rejects the whole batch: nothing removed, loudly.
    let error = run_error(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "placement": { "kind": "remove", "placementIds": [place_a, BOGUS_ULID] }
        }),
    );
    let data = &error["data"];
    assert_eq!(data["reason"], json!("placementNotFound"), "{error}");
    assert_eq!(data["placementId"], json!(BOGUS_ULID), "{error}");
    assert_eq!(data["stateChanged"], json!(false), "{error}");
    assert!(
        data["nextStep"]["action"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "bad-id rejection must carry nextStep: {error}"
    );
    assert_eq!(
        placement_at(&mut domain, &place_a),
        Some((tracks[0].clone(), 0)),
        "atomic batch remove must not remove the good id"
    );

    // Empty / duplicate / unknown-field forms are loud, never silent.
    for placement in [
        json!({ "kind": "remove", "placementIds": [] }),
        json!({ "kind": "remove", "placementIds": [place_a, place_a] }),
        json!({ "kind": "remove", "placementIds": [place_a], "bogusField": 1 }),
        json!({ "kind": "remove", "placementId": place_a, "placementIds": [place_b] }),
    ] {
        let error = run_error(
            &mut domain,
            "yeban_edit_notes",
            json!({ "ops": [], "autoMerge": true, "placement": placement }),
        );
        assert_eq!(
            error["data"]["stateChanged"],
            json!(false),
            "rejected remove form must disclose stateChanged:false: {error}"
        );
    }
    assert!(placement_at(&mut domain, &place_a).is_some());

    // Cross-track batch remove in one call, no envelope track/clip needed.
    let removed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "placement": { "kind": "remove", "placementIds": [place_a, place_b] }
        }),
    );
    assert_eq!(removed["removedCount"], json!(2), "{removed}");
    assert_eq!(placement_at(&mut domain, &place_a), None);
    assert_eq!(placement_at(&mut domain, &place_b), None);
    assert_eq!(
        placement_at(&mut domain, &place_c),
        Some((tracks[0].clone(), 1920)),
        "unselected placement stays"
    );

    // One undo restores the whole batch on the original tracks/starts.
    let _ = run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(
        placement_at(&mut domain, &place_a),
        Some((tracks[0].clone(), 0))
    );
    assert_eq!(
        placement_at(&mut domain, &place_b),
        Some((tracks[1].clone(), 960))
    );
    let _ = run_tool(&mut domain, "yeban_redo", json!({ "steps": 1 }));
    assert_eq!(placement_at(&mut domain, &place_a), None);
    assert_eq!(placement_at(&mut domain, &place_b), None);
}

#[test]
fn batch_cross_track_move_is_atomic_and_one_undo_restores_all() {
    let mut domain = Domain::new();
    let tracks = open_tracks(&mut domain, "move-batch");
    let (_clip_a, place_a) = create_placed_clip(&mut domain, &tracks[0], "A", 0, 480);
    let (_clip_b, place_b) = create_placed_clip(&mut domain, &tracks[1], "B", 960, 480);
    // Existing placement on the target track overlapping A's destination.
    let (_clip_c, place_c) = create_placed_clip(&mut domain, &tracks[2], "C", 240, 480);

    // Bad target track rejects the whole batch before anything moves.
    let error = run_error(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "placement": {
                "kind": "move",
                "placementIds": [place_a, place_b],
                "deltaTick": 480,
                "trackId": BOGUS_ULID
            }
        }),
    );
    assert_eq!(error["data"]["stateChanged"], json!(false), "{error}");
    assert_eq!(
        placement_at(&mut domain, &place_a),
        Some((tracks[0].clone(), 0)),
        "bad target track must not move any placement"
    );
    assert_eq!(
        placement_at(&mut domain, &place_b),
        Some((tracks[1].clone(), 960))
    );

    // Bad placement id with a good target track also rejects whole batch.
    let error = run_error(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "placement": {
                "kind": "move",
                "placementIds": [place_a, BOGUS_ULID],
                "deltaTick": 480,
                "trackId": tracks[2]
            }
        }),
    );
    assert_eq!(error["data"]["stateChanged"], json!(false), "{error}");
    assert_eq!(
        placement_at(&mut domain, &place_a),
        Some((tracks[0].clone(), 0))
    );

    // Batch cross-track move: both land on tracks[2], shifted by deltaTick,
    // and the overlap with C is disclosed as placementOverlap.
    let moved = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "placement": {
                "kind": "move",
                "placementIds": [place_a, place_b],
                "deltaTick": 480,
                "trackId": tracks[2]
            }
        }),
    );
    assert_eq!(
        placement_at(&mut domain, &place_a),
        Some((tracks[2].clone(), 480))
    );
    assert_eq!(
        placement_at(&mut domain, &place_b),
        Some((tracks[2].clone(), 1440))
    );
    assert_eq!(
        placement_at(&mut domain, &place_c),
        Some((tracks[2].clone(), 240))
    );
    assert!(
        moved["warnings"].as_array().is_some_and(|warnings| warnings
            .iter()
            .any(|w| w["code"] == "placementOverlap" && w["trackId"] == json!(tracks[2]))),
        "cross-track move overlap must warn placementOverlap: {moved}"
    );

    // One undo restores original tracks and starts exactly; redo reapplies.
    let _ = run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(
        placement_at(&mut domain, &place_a),
        Some((tracks[0].clone(), 0))
    );
    assert_eq!(
        placement_at(&mut domain, &place_b),
        Some((tracks[1].clone(), 960))
    );
    let _ = run_tool(&mut domain, "yeban_redo", json!({ "steps": 1 }));
    assert_eq!(
        placement_at(&mut domain, &place_a),
        Some((tracks[2].clone(), 480))
    );
    assert_eq!(
        placement_at(&mut domain, &place_b),
        Some((tracks[2].clone(), 1440))
    );
}

#[test]
fn single_cross_track_move_forms_and_validation() {
    let mut domain = Domain::new();
    let tracks = open_tracks(&mut domain, "move-single");
    let (clip_a, place_a) = create_placed_clip(&mut domain, &tracks[0], "A", 0, 480);

    // Pure cross-track move: only placementId + target trackId, start kept.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "placement": { "kind": "move", "placementId": place_a, "trackId": tracks[1] }
        }),
    );
    assert_eq!(
        placement_at(&mut domain, &place_a),
        Some((tracks[1].clone(), 0))
    );
    let _ = run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(
        placement_at(&mut domain, &place_a),
        Some((tracks[0].clone(), 0))
    );

    // Absolute single move with target track (envelope clip still honoured).
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_a,
            "ops": [],
            "autoMerge": true,
            "placement": {
                "kind": "move",
                "placementId": place_a,
                "startTick": 1920,
                "trackId": tracks[2]
            }
        }),
    );
    assert_eq!(
        placement_at(&mut domain, &place_a),
        Some((tracks[2].clone(), 1920))
    );

    // Bad target track / unknown field / empty batch ids: loud, unchanged.
    for placement in [
        json!({ "kind": "move", "placementId": place_a, "trackId": BOGUS_ULID }),
        json!({ "kind": "move", "placementIds": [place_a], "trackId": tracks[0], "bogusField": 1 }),
        json!({ "kind": "move", "placementIds": [], "trackId": tracks[0] }),
        json!({ "kind": "move", "placementIds": [place_a, place_a], "trackId": tracks[0] }),
    ] {
        let error = run_error(
            &mut domain,
            "yeban_edit_notes",
            json!({ "ops": [], "autoMerge": true, "placement": placement }),
        );
        assert_eq!(
            error["data"]["stateChanged"],
            json!(false),
            "rejected move form must disclose stateChanged:false: {error}"
        );
        assert_eq!(
            placement_at(&mut domain, &place_a),
            Some((tracks[2].clone(), 1920)),
            "rejected move must not change placement: {error}"
        );
    }

    // Batch pure cross-track move without deltaTick.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "placement": { "kind": "move", "placementIds": [place_a], "trackId": tracks[0] }
        }),
    );
    assert_eq!(
        placement_at(&mut domain, &place_a),
        Some((tracks[0].clone(), 1920))
    );
}
