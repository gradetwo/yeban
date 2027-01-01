//! T-FIX-2021010 (ISS-MYBMTJ0C-183B62): setPlacementCue with `name: ""`
//! must reject loudly like a whitespace-only name instead of persisting an
//! empty cue name. Clearing a name is explicit `name: null` only, and the
//! cleared field reads back absent (never as an empty string), while a
//! normal rename keeps working.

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
        "yeban-cue-empty-name-{}-{}-{seq}",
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

fn placement(domain: &mut Domain, placement_id: &str) -> Value {
    project(domain)["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .values()
        .find_map(|track| track["clips"].get(placement_id).cloned())
        .expect("placement")
}

#[test]
fn set_placement_cue_empty_name_rejects_and_null_clears_explicitly() {
    let dir = scratch_dir();
    let path = dir.join("cue-empty-name.yeban");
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
    let placement_id = project(&mut domain)["project"]["tracks"][&track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find_map(|(pid, clip)| (clip["clip_id"] == json!(clip_id)).then(|| pid.clone()))
        .expect("placement id");

    // Empty name on a fresh placement rejects atomically: no cue is created.
    let fresh_empty = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": placement_id, "name": "", "number": "Q1" }]
        }),
    );
    assert_eq!(fresh_empty["status"], json!("error"), "{fresh_empty}");
    assert_eq!(
        fresh_empty["error"]["code"],
        json!("INVALID_PARAMETER_RANGE"),
        "{fresh_empty}"
    );
    assert_eq!(
        fresh_empty["error"]["data"]["reason"],
        json!("placementCueNameMustBeNonEmpty"),
        "{fresh_empty}"
    );
    assert!(
        domain.active_project().unwrap().placement_cues.is_empty(),
        "empty-name reject must not create a cue"
    );

    // Normal set, then empty and whitespace names both reject without
    // touching the existing cue or history (overwrite:true proves the
    // rejection is the name guard, not the overwrite guard).
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": placement_id, "name": "Opening", "number": "Q1" }]
        }),
    );
    let baseline = domain.active_project().unwrap().placement_cues.clone();
    let history = project(&mut domain)["historyCommits"].clone();
    for bad_name in ["", "   "] {
        let rejected = run_result(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": placement_id, "name": bad_name, "overwrite": true }]
            }),
        );
        assert_eq!(rejected["status"], json!("error"), "{rejected}");
        assert_eq!(
            rejected["error"]["code"],
            json!("INVALID_PARAMETER_RANGE"),
            "{rejected}"
        );
        assert_eq!(
            domain.active_project().unwrap().placement_cues,
            baseline,
            "rejected name {bad_name:?} must not mutate the cue"
        );
        assert_eq!(project(&mut domain)["historyCommits"], history);
    }

    // Explicit null clears only the name, discloses old→new, and the
    // cleared field reads back absent rather than as an empty string.
    let cleared = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": placement_id, "name": null, "overwrite": true }]
        }),
    );
    let overwritten: Vec<&Value> = cleared["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .filter(|warning| warning["code"] == json!("placementCueOverwritten"))
        .collect();
    assert_eq!(overwritten.len(), 1, "{cleared}");
    assert_eq!(overwritten[0]["oldName"], json!("Opening"), "{cleared}");
    assert_eq!(
        overwritten[0]["changedFields"],
        json!(["name"]),
        "{cleared}"
    );
    let after_clear = placement(&mut domain, &placement_id);
    assert!(
        after_clear.get("name").is_none(),
        "cleared cue name must read back absent, not empty: {after_clear}"
    );
    assert_eq!(after_clear["number"], json!("Q1"), "{after_clear}");

    // Normal rename still works and reads back.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": placement_id, "name": "Finale", "overwrite": true }]
        }),
    );
    assert_eq!(
        placement(&mut domain, &placement_id)["name"],
        json!("Finale")
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
