//! T-FIX-2020999 (ISS-MYBKCZ9Q-730A1D): setPlacementCue must reject a cue
//! name already used by another placement, with the same loud atomic
//! conflict shape as duplicate cue numbers. Same-batch name swaps (and
//! renaming away in the same batch) stay legal because the guard judges
//! the batch final state, like the track and section name guards.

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
        "yeban-cue-dup-name-{}-{}-{seq}",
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

fn project(domain: &mut Domain) -> Value {
    run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 50 }),
    )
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
    project(domain)["project"]["tracks"][track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find_map(|(pid, placement)| (placement["clip_id"] == json!(clip_id)).then(|| pid.clone()))
        .expect("placement id")
}

fn set_cue(domain: &mut Domain, ops: Value) -> Value {
    run_result(
        domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": ops }),
    )
}

fn cue_name(domain: &Domain, placement_id: &str) -> String {
    domain.active_project().unwrap().placement_cues
        [&placement_id.parse::<yeban_model::EntityId>().unwrap()]
        .name
        .clone()
}

#[test]
fn duplicate_cue_name_rejects_atomically_and_batch_swap_stays_legal() {
    let dir = scratch_dir();
    let path = dir.join("cue-dup-name.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let queried = project(&mut domain);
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
    let p1 = add_placement(&mut domain, &track_id, "Cue Clip 1", 5000, 60);
    let p2 = add_placement(&mut domain, &track_id, "Cue Clip 2", 6000, 61);
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "Cue One", "number": "Q1" },
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "Cue Four", "number": "Q4" }
            ]
        }),
    );
    let baseline = domain.active_project().unwrap().placement_cues.clone();
    let history = project(&mut domain)["historyCommits"].clone();

    // Cross-placement rename onto an existing cue name rejects loudly and
    // atomically, naming the conflicting placement, number and tick.
    let rejected = set_cue(
        &mut domain,
        json!([{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "Cue One", "overwrite": true }]),
    );
    assert_eq!(rejected["status"], json!("error"), "{rejected}");
    assert_eq!(rejected["error"]["code"], json!("CONFLICT"), "{rejected}");
    let data = &rejected["error"]["data"];
    assert_eq!(
        data["reason"],
        json!("duplicatePlacementCueName"),
        "{rejected}"
    );
    assert_eq!(data["placementId"], json!(p2), "{rejected}");
    assert_eq!(data["conflictingPlacementId"], json!(p1), "{rejected}");
    assert_eq!(data["conflictingNumber"], json!("Q1"), "{rejected}");
    assert_eq!(data["conflictingTick"], json!(5000), "{rejected}");
    assert_eq!(data["existingName"], json!("Cue One"), "{rejected}");
    assert_eq!(data["stateChanged"], json!(false), "{rejected}");
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);
    assert_eq!(project(&mut domain)["historyCommits"], history);

    // Trim and ASCII case variants of an existing name collide too, the
    // same normalisation as duplicate cue numbers.
    let variant = set_cue(
        &mut domain,
        json!([{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": " cue one ", "overwrite": true }]),
    );
    assert_eq!(variant["status"], json!("error"), "{variant}");
    assert_eq!(
        variant["error"]["data"]["reason"],
        json!("duplicatePlacementCueName"),
        "{variant}"
    );
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);

    // Two ops in one batch taking the same new name reject atomically.
    let same_batch = set_cue(
        &mut domain,
        json!([
            { "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "Shared", "overwrite": true },
            { "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "Shared", "overwrite": true }
        ]),
    );
    assert_eq!(same_batch["status"], json!("error"), "{same_batch}");
    assert_eq!(
        same_batch["error"]["data"]["reason"],
        json!("duplicatePlacementCueName"),
        "{same_batch}"
    );
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);

    // A fresh name, an empty name (existing non-empty guard) and explicit
    // null clearing keep their established behaviour.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "Cue Five", "overwrite": true }]
        }),
    );
    assert_eq!(cue_name(&domain, &p2), "Cue Five");
    let empty = set_cue(
        &mut domain,
        json!([{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "", "overwrite": true }]),
    );
    assert_eq!(empty["status"], json!("error"), "{empty}");
    assert_eq!(
        empty["error"]["data"]["reason"],
        json!("placementCueNameMustBeNonEmpty"),
        "{empty}"
    );
    assert_eq!(cue_name(&domain, &p2), "Cue Five");
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": null, "overwrite": true }]
        }),
    );
    assert_eq!(cue_name(&domain, &p2), "");
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "Cue Four", "overwrite": true }]
        }),
    );

    // Same-batch swap: final state has no duplicate, so it is legal even
    // though each name is occupied before the batch.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "Cue Four", "overwrite": true },
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "Cue One", "overwrite": true }
            ]
        }),
    );
    assert_eq!(cue_name(&domain, &p1), "Cue Four");
    assert_eq!(cue_name(&domain, &p2), "Cue One");

    // Taking a name the other placement vacates in the same batch is
    // likewise legal in final state.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "Cue Four", "overwrite": true },
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "Cue Nine", "overwrite": true }
            ]
        }),
    );
    assert_eq!(cue_name(&domain, &p1), "Cue Nine");
    assert_eq!(cue_name(&domain, &p2), "Cue Four");

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
