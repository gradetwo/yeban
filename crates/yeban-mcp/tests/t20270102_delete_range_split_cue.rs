//! T-FIX-2021323 (ISS-MYCDUB7T-6210B6): `deleteRange` splitting a placement
//! that carries a placement cue must disclose that the new right-segment
//! placement has no cue (cue name/number are project-unique, so it is not
//! copied); and a head trim that leaves `startTick` unchanged must not
//! falsely report `placementCueMoved`.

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
        "yeban-delete-range-split-cue-{}-{}-{seq}",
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

/// Seed project (1 track, one placement at tick 0) with cue A-1 "Curtain Up"
/// on its only placement. Returns (domain, dir, track_id, placement_id,
/// duration_ticks).
fn cued_seed_project() -> (Domain, PathBuf, String, String, u64) {
    let dir = scratch_dir();
    let path = dir.join("split-cue.yeban");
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
    let (placement_id, duration) = project["tracks"][&track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .next()
        .map(|(pid, placement)| {
            assert_eq!(placement["start_tick"], json!(0), "{placement}");
            (
                pid.clone(),
                placement["duration_ticks"].as_u64().expect("duration"),
            )
        })
        .expect("seed placement");
    assert!(duration > 1921, "seed placement too short: {duration}");
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": placement_id, "name": "Curtain Up", "number": "A-1", "notes": "lights", "standby": false }
            ]
        }),
    );
    (domain, dir, track_id, placement_id, duration)
}

fn placements(domain: &mut Domain, track_id: &str) -> Vec<(String, u64, u64)> {
    let project = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    )["project"]
        .clone();
    let mut found: Vec<(String, u64, u64)> = project["tracks"][track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .map(|(pid, placement)| {
            (
                pid.clone(),
                placement["start_tick"].as_u64().expect("start_tick"),
                placement["duration_ticks"]
                    .as_u64()
                    .expect("duration_ticks"),
            )
        })
        .collect();
    found.sort_by_key(|(_, start, _)| *start);
    found
}

#[test]
fn delete_range_split_discloses_right_segment_without_cue() {
    let (mut domain, dir, track_id, placement_id, duration) = cued_seed_project();
    let split = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "deleteRange", "startTick": 1920, "endTick": 1921 }]
        }),
    );
    let found = placements(&mut domain, &track_id);
    assert_eq!(found.len(), 2, "split must yield two placements: {found:?}");
    assert_eq!(found[0], (placement_id.clone(), 0, 1920));
    assert_eq!(found[1].1, 1920);
    assert_eq!(found[1].2, duration - 1921);
    assert_ne!(found[1].0, placement_id, "right segment is a new placement");

    let disclosed = warnings_with_code(&split, "placementCueNotCopied");
    assert_eq!(
        disclosed.len(),
        1,
        "split right segment without cue must be disclosed: {split}"
    );
    assert_eq!(disclosed[0]["placementId"], json!(placement_id), "{split}");
    assert_eq!(disclosed[0]["cueNumber"], json!("A-1"), "{split}");
    assert_eq!(disclosed[0]["cueName"], json!("Curtain Up"), "{split}");
    assert_eq!(disclosed[0]["newPlacementId"], json!(found[1].0), "{split}");
    assert_eq!(
        disclosed[0]["newPlacementStartTick"],
        json!(1920),
        "{split}"
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn delete_range_head_trim_does_not_falsely_report_cue_moved() {
    let (mut domain, dir, track_id, placement_id, duration) = cued_seed_project();
    let trimmed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "deleteRange", "startTick": 0, "endTick": 960 }]
        }),
    );
    let found = placements(&mut domain, &track_id);
    assert_eq!(
        found,
        vec![(placement_id, 0, duration - 960)],
        "head trim keeps identity and startTick"
    );
    assert!(
        warnings_with_code(&trimmed, "placementCueMoved").is_empty(),
        "startTick 0->0 must not report placementCueMoved: {trimmed}"
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
