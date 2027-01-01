//! T-FIX-2021008 (ISS-MYBMTKLW-36A054): an unknown or other-track
//! `placementId` in `setPlacementCue` must blame the placement identity,
//! not the material clip. The enriched error field/path must name
//! `placementId` and its candidates must be placement identities (with
//! their track and clip names), never clip-pool material ids that a
//! retry would reject again. A legal placementId still succeeds.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::recovery::enrich_tool_value;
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

/// Run one edit and return the enriched error data, exactly as the
/// dispatch layer presents it to the caller.
fn enriched_error(domain: &mut Domain, args: Value) -> Value {
    let tool_call = call("yeban_edit_notes", args);
    let value = domain::execute(domain, &tool_call).expect("execute tool");
    assert_eq!(value["status"], json!("error"), "expected error: {value}");
    let enriched = enrich_tool_value(value, &tool_call, domain);
    enriched["error"]["data"].clone()
}

fn scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-cue-error-field-{}-{}",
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

fn placement_on(
    domain: &mut Domain,
    track_id: &str,
    clip_name: &str,
    pitch: u64,
) -> (String, String) {
    let created = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": clip_name,
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": pitch, "startTick": 0, "durationTicks": 480, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": 5000, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let project = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    )["project"]
        .clone();
    let placement_id = project["tracks"][track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find_map(|(pid, placement)| (placement["clip_id"] == json!(clip_id)).then(|| pid.clone()))
        .expect("placement id");
    (placement_id, clip_id)
}

fn assert_placement_attribution(data: &Value, material_clip_ids: &[&str]) {
    assert_eq!(
        data["reason"],
        json!("clipPlacementNotFound"),
        "reason: {data}"
    );
    assert_eq!(data["field"], json!("placementId"), "field: {data}");
    assert_eq!(data["path"], json!("placementId"), "path: {data}");
    let candidates = data["candidates"]
        .as_array()
        .unwrap_or_else(|| panic!("candidates must be present: {data}"));
    assert!(!candidates.is_empty(), "candidates empty: {data}");
    for candidate in candidates {
        let id = candidate["id"].as_str().expect("candidate id");
        assert!(
            !material_clip_ids.contains(&id),
            "candidate {id} is a material clip id, retrying it must fail: {data}"
        );
        assert_eq!(
            candidate["placementId"],
            json!(id),
            "candidate names its placement identity: {data}"
        );
        assert!(
            candidate["trackId"].as_str().is_some_and(|t| !t.is_empty()),
            "candidate names its track: {data}"
        );
        assert!(
            candidate["clipName"]
                .as_str()
                .is_some_and(|n| !n.is_empty()),
            "candidate names its clip: {data}"
        );
    }
}

#[test]
fn set_placement_cue_unknown_placement_blames_placement_identity() {
    let dir = scratch_dir();
    let path = dir.join("cue-error-field.yeban");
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
    let mut tracks: Vec<String> = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    assert_eq!(tracks.len(), 2, "two seeded tracks: {project}");
    let (track_a, track_b) = (tracks[0].clone(), tracks[1].clone());
    let (placement_a, clip_a) = placement_on(&mut domain, &track_a, "Cue Clip A", 60);
    let (placement_b, clip_b) = placement_on(&mut domain, &track_b, "Cue Clip B", 64);
    let material = [clip_a.as_str(), clip_b.as_str()];

    // Unknown placementId on the named track (trackId is required
    // since T-FIX-2021312, so candidates are that track's placements).
    let unknown = enriched_error(
        &mut domain,
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setPlacementCue", "trackId": track_a,
                "placementId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
                "name": "Opening"
            }]
        }),
    );
    assert_placement_attribution(&unknown, &material);
    assert_eq!(
        unknown["received"],
        json!("01ARZ3NDEKTSV4RRFFQ69G5FAV"),
        "received echoes the rejected placement identity: {unknown}"
    );
    let unknown_ids: Vec<&str> = unknown["candidates"]
        .as_array()
        .expect("candidates")
        .iter()
        .filter_map(|c| c["id"].as_str())
        .collect();
    assert!(
        unknown_ids.contains(&placement_a.as_str()) && !unknown_ids.contains(&placement_b.as_str()),
        "candidates offer the named track's real placements: {unknown}"
    );

    // A real placement addressed on the wrong track: candidates are the
    // placements that do live on the named track.
    let other_track = enriched_error(
        &mut domain,
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setPlacementCue",
                "trackId": track_b,
                "placementId": placement_a,
                "name": "Opening"
            }]
        }),
    );
    assert_placement_attribution(&other_track, &material);
    for candidate in other_track["candidates"].as_array().expect("candidates") {
        assert_eq!(
            candidate["trackId"],
            json!(track_b),
            "other-track candidates live on the named track: {other_track}"
        );
    }

    // The material clip id passed as placementId (the exact confusion
    // the hint warns about) still blames placementId, and a candidate
    // retry is a placement identity that succeeds below.
    let material_as_placement = enriched_error(
        &mut domain,
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setPlacementCue",
                "trackId": track_a,
                "placementId": clip_a,
                "name": "Opening"
            }]
        }),
    );
    assert_placement_attribution(&material_as_placement, &material);

    // Legal placementId succeeds unchanged.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setPlacementCue",
                "trackId": track_a,
                "placementId": placement_a,
                "name": "Opening",
                "number": "Q1"
            }]
        }),
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
