//! T-FIX-2021312 (ISS-MYCD1EGW-23CBBB): `setPlacementCue` declares
//! `required=[kind,trackId,placementId]` in its schema, so omitting
//! `trackId` must reject loudly with the same `missingField` shape as a
//! missing `placementId` (`stateChanged:false`, cue table untouched)
//! instead of silently inferring the track from the placement and
//! writing the cue. A fully specified op still succeeds.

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

fn scratch_dir() -> PathBuf {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-cue-missing-track-{}-{}-{seq}",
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

fn assert_missing_field(result: &Value, field: &str) {
    assert_eq!(result["status"], json!("error"), "{result}");
    assert_eq!(
        result["error"]["data"]["reason"],
        json!("missingField"),
        "{result}"
    );
    assert_eq!(result["error"]["data"]["field"], json!(field), "{result}");
    assert_eq!(
        result["error"]["data"]["stateChanged"],
        json!(false),
        "{result}"
    );
}

#[test]
fn set_placement_cue_missing_track_id_rejects_like_missing_placement_id() {
    let dir = scratch_dir();
    let path = dir.join("cue-missing-track.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let queried = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 50 }),
    );
    let master = queried["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let track_id = queried["project"]["tracks"]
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
            "placement": { "kind": "add", "startTick": 5000, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let placement_id = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    )["project"]["tracks"][&track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find_map(|(pid, clip)| (clip["clip_id"] == json!(clip_id)).then(|| pid.clone()))
        .expect("placement id");
    let cues_before = domain.active_project().unwrap().placement_cues.clone();
    let proposals_before = domain.proposal_count();

    // Missing trackId: loud missingField rejection, nothing written
    // (previously created:true with the track silently inferred).
    let missing_track = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "placementId": placement_id, "name": "Opening", "number": "Q1" }]
        }),
    );
    assert_missing_field(&missing_track, "trackId");
    assert_eq!(
        domain.active_project().unwrap().placement_cues,
        cues_before,
        "missing trackId must not write a cue"
    );
    assert_eq!(domain.proposal_count(), proposals_before);

    // Parity: missing placementId keeps the same missingField shape.
    let missing_placement = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "name": "Opening" }]
        }),
    );
    assert_missing_field(&missing_placement, "placementId");
    assert_eq!(domain.active_project().unwrap().placement_cues, cues_before);

    // Batch atomicity: a valid op ahead of a missing-trackId op must
    // not land either; the whole cue table stays unchanged.
    let batch = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": placement_id, "name": "Opening", "number": "Q1" },
                { "kind": "setPlacementCue", "placementId": placement_id, "notes": "GO" }
            ]
        }),
    );
    assert_missing_field(&batch, "trackId");
    assert_eq!(
        domain.active_project().unwrap().placement_cues,
        cues_before,
        "batch with a missing trackId must be atomic"
    );

    // Fully specified op still succeeds.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": placement_id, "name": "Opening", "number": "Q1" }]
        }),
    );
    assert_eq!(
        domain.active_project().unwrap().placement_cues.len(),
        cues_before.len() + 1
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
