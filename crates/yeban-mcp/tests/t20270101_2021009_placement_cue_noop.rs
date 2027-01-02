//! T-FIX-2021009 (ISS-MYBMTJUF-862474): same-value setPlacementCue is a
//! loud no-op (existing noOp convention), never a phantom
//! commit/proposal; real changes and undo/redo still work. Clearing a
//! nonexistent cue was originally a no-op here too; since T-FIX-2021429
//! it rejects loudly (placementCueNotFound) instead of fake success.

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
        "yeban-cue-noop-{}-{}-{seq}",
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

fn add_placement(domain: &mut Domain, track_id: &str, name: &str, start: u64, pitch: u8) -> String {
    let created = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": name,
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": pitch, "startTick": 0, "durationTicks": 480, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": start, "durationTicks": 480 }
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
    project["tracks"][track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find_map(|(pid, placement)| (placement["clip_id"] == json!(clip_id)).then(|| pid.clone()))
        .expect("new placement id")
}

fn setup() -> (Domain, PathBuf, String, String, String) {
    let dir = scratch_dir();
    let path = dir.join("cue-noop.yeban");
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
    let p1 = add_placement(&mut domain, &track_id, "Cue Clip 1", 5000, 60);
    let p2 = add_placement(&mut domain, &track_id, "Cue Clip 2", 6000, 61);
    (domain, dir, track_id, p1, p2)
}

fn assert_noop(domain: &mut Domain, args: Value, label: &str) {
    let commits = domain.commit_count();
    let proposals = domain.proposal_count();
    let data = run_tool(domain, "yeban_edit_notes", args);
    assert_eq!(data["applied"], json!(false), "{label}: {data}");
    assert_eq!(data["unchanged"], json!(true), "{label}: {data}");
    assert_eq!(data["projectUnchanged"], json!(true), "{label}: {data}");
    assert_eq!(data["proposalCreated"], json!(false), "{label}: {data}");
    assert_eq!(data["noOpCount"], json!(1), "{label}: {data}");
    assert_eq!(
        data["warnings"][0]["code"],
        json!("noOp"),
        "{label}: {data}"
    );
    assert!(data.get("proposalId").is_none(), "{label}: {data}");
    assert_eq!(domain.commit_count(), commits, "{label} grew history");
    assert_eq!(domain.proposal_count(), proposals, "{label} grew proposals");
}

fn assert_cue_not_found(domain: &mut Domain, args: Value, label: &str) {
    let commits = domain.commit_count();
    let proposals = domain.proposal_count();
    let result = run_result(domain, "yeban_edit_notes", args);
    assert_eq!(result["status"], json!("error"), "{label}: {result}");
    assert_eq!(
        result["error"]["code"],
        json!("CONFLICT"),
        "{label}: {result}"
    );
    assert_eq!(
        result["error"]["data"]["reason"],
        json!("placementCueNotFound"),
        "{label}: {result}"
    );
    assert_eq!(
        result["error"]["data"]["stateChanged"],
        json!(false),
        "{label}: {result}"
    );
    assert_eq!(domain.commit_count(), commits, "{label} grew history");
    assert_eq!(domain.proposal_count(), proposals, "{label} grew proposals");
}

#[test]
fn set_placement_cue_same_value_is_noop_and_clear_nonexistent_rejects() {
    let (mut domain, dir, track_id, p1, p2) = setup();

    // Clearing a cue that does not exist rejects loudly since
    // T-FIX-2021429 (was a no-op under T-FIX-2021009): null name and
    // standby:false, in default (proposal) mode, must not fake success
    // or create a phantom proposal.
    assert_cue_not_found(
        &mut domain,
        json!({ "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": null }] }),
        "clear nonexistent name",
    );
    assert_cue_not_found(
        &mut domain,
        json!({ "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "standby": false }] }),
        "standby false on no cue",
    );
    assert_cue_not_found(
        &mut domain,
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": null, "number": null, "notes": null, "standby": false }]
        }),
        "clear all on no cue",
    );

    // Real change lands.
    let first = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "CueA", "number": "1" }]
        }),
    );
    assert_eq!(first["warnings"], json!([]), "{first}");
    assert_eq!(domain.active_project().unwrap().placement_cues.len(), 1);

    // Exact same-value repeat: no-op in both proposal and autoMerge modes.
    assert_noop(
        &mut domain,
        json!({ "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "CueA", "number": "1" }] }),
        "same value proposal mode",
    );
    assert_noop(
        &mut domain,
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "CueA", "number": "1" }]
        }),
        "same value autoMerge",
    );
    // Partial same-value (omitted fields retain) and clearing an already
    // empty field of an existing cue are also no-ops.
    assert_noop(
        &mut domain,
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "CueA" }]
        }),
        "partial same value",
    );
    assert_noop(
        &mut domain,
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "notes": null, "standby": false }]
        }),
        "clear already-empty fields",
    );

    // Mixed batch: same-value op is skipped with disclosure, real op lands.
    let commits = domain.commit_count();
    let mixed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "CueA", "number": "1" },
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "CueB", "number": "2" }
            ]
        }),
    );
    assert!(
        mixed["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|w| w["code"] == json!("noOp") && w["count"] == json!(1)),
        "mixed batch must disclose skipped no-op: {mixed}"
    );
    assert_eq!(domain.active_project().unwrap().placement_cues.len(), 2);
    assert!(domain.commit_count() > commits, "real op must commit");

    // Undo/redo of the real change still work (no phantom entry on top).
    let _ = run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(domain.active_project().unwrap().placement_cues.len(), 1);
    let _ = run_tool(&mut domain, "yeban_redo", json!({ "steps": 1 }));
    assert_eq!(domain.active_project().unwrap().placement_cues.len(), 2);

    // Clearing an existing cue is a real change (overwrite:true since
    // T-FIX-2021419), then clearing again rejects (T-FIX-2021429).
    let cleared = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": null, "number": null, "notes": null, "standby": false, "overwrite": true }]
        }),
    );
    assert_eq!(
        cleared["warnings"][0]["code"],
        json!("placementCueOverwritten"),
        "{cleared}"
    );
    assert_eq!(domain.active_project().unwrap().placement_cues.len(), 1);
    assert_cue_not_found(
        &mut domain,
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": null }]
        }),
        "clear already-cleared cue",
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
