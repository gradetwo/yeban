//! T-FIX-2021198 (ISS-MYC8W4B4-BE4A91): batch `placementIds` remove mixed
//! with placements on multiple frozen tracks must stay atomic, and the
//! error must summarize ALL offending placements / blocking tracks
//! (`blockers:[{placementId,trackId,trackName}]` + count + locator),
//! not just the first internal trackId.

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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-batch-remove-frozen-{tag}-{}-{}",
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

fn query_project(domain: &mut Domain) -> Value {
    run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    )["project"]
        .clone()
}

fn placement_present(domain: &mut Domain, placement_id: &str) -> bool {
    let project = query_project(domain);
    project["tracks"]
        .as_object()
        .expect("tracks")
        .values()
        .any(|track| track["clips"].get(placement_id).is_some())
}

fn create_placed_clip(
    domain: &mut Domain,
    track: &str,
    name: &str,
    start_tick: u64,
    pitch: u64,
) -> String {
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
            "placement": { "kind": "add", "startTick": start_tick, "durationTicks": 480 }
        }),
    );
    created["placement"]["placementId"]
        .as_str()
        .expect("placementId")
        .to_owned()
}

#[test]
fn batch_remove_mixed_multiple_frozen_tracks_lists_all_blockers() {
    let mut domain = Domain::new();
    let dir = scratch_dir("mixed");
    let path = dir.join("frozen.yeban");
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 4 } }),
    );
    assert_eq!(opened["created"], json!(true), "{opened}");
    let project = query_project(&mut domain);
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
    let track_name = |domain: &mut Domain, track: &str| -> String {
        query_project(domain)["tracks"][track]["name"]
            .as_str()
            .expect("track name")
            .to_owned()
    };

    // Good placement on tracks[0]; frozen placements on tracks[1] (x2) and
    // tracks[2] (x1): two distinct blocking frozen tracks.
    let good = create_placed_clip(&mut domain, &tracks[0], "Good", 0, 60);
    let frozen_a1 = create_placed_clip(&mut domain, &tracks[1], "FrozenA1", 0, 62);
    let frozen_a2 = create_placed_clip(&mut domain, &tracks[1], "FrozenA2", 960, 64);
    let frozen_b = create_placed_clip(&mut domain, &tracks[2], "FrozenB", 0, 65);
    let name_a = track_name(&mut domain, &tracks[1]);
    let name_b = track_name(&mut domain, &tracks[2]);
    for track in [&tracks[1], &tracks[2]] {
        let _ = run_tool(
            &mut domain,
            "yeban_freeze_track",
            json!({ "trackId": track, "autoMerge": true }),
        );
    }

    let value = run_raw(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "placement": {
                "kind": "remove",
                "placementIds": [good, frozen_a1, frozen_b, frozen_a2]
            }
        }),
    );
    assert_eq!(value["status"], json!("error"), "must reject: {value}");
    let error = &value["error"];
    let data = &error["data"];
    assert_eq!(data["stateChanged"], json!(false), "{error}");
    assert_eq!(data["removedCount"], json!(0), "{error}");
    assert_eq!(data["field"], json!("placement.placementIds"), "{error}");
    assert_eq!(data["blockerCount"], json!(3), "{error}");
    assert_eq!(data["blockingTrackCount"], json!(2), "{error}");
    assert_eq!(data["reason"], json!("frozenTrackBlockers"), "{error}");
    assert_eq!(data["affectedIdCount"], json!(4), "{error}");

    let blockers = data["blockers"].as_array().expect("blockers array");
    assert_eq!(blockers.len(), 3, "{error}");
    let expected = [
        (&frozen_a1, &tracks[1], &name_a, 1usize),
        (&frozen_b, &tracks[2], &name_b, 2usize),
        (&frozen_a2, &tracks[1], &name_a, 3usize),
    ];
    for (blocker, (placement_id, track_id, name, index)) in blockers.iter().zip(expected) {
        assert_eq!(blocker["placementId"], json!(placement_id), "{error}");
        assert_eq!(blocker["trackId"], json!(track_id), "{error}");
        assert_eq!(blocker["trackName"], json!(name), "{error}");
        assert_eq!(blocker["batchIndex"], json!(index), "{error}");
    }
    // Message itself names every offending placement and blocking track.
    let message = error["message"].as_str().expect("message");
    for needle in [&frozen_a1, &frozen_a2, &frozen_b, &name_a, &name_b] {
        assert!(
            message.contains(needle.as_str()),
            "message must name {needle}: {message}"
        );
    }
    assert!(
        data["nextStep"]["action"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "rejection must carry nextStep: {error}"
    );

    // Atomic: even the good placement stays.
    for placement_id in [&good, &frozen_a1, &frozen_a2, &frozen_b] {
        assert!(
            placement_present(&mut domain, placement_id),
            "atomic reject must keep {placement_id}"
        );
    }
}
