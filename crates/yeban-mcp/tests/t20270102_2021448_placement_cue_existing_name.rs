//! T-FIX-2021448 (ISS-MYCW3KSJ-E99DD4): a duplicate placement cue name
//! rejection must report the stored cue name in `existingName` (and in the
//! message naming the existing cue), not echo the proposed input. Trim and
//! ASCII case variants of the stored name collide, so echoing the input
//! misreports which name is taken; `proposedName` keeps the raw input,
//! matching the duplicate cue number rejection.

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
        "yeban-cue-existing-name-{}-{}-{seq}",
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

#[test]
fn duplicate_cue_name_existing_name_reports_stored_name_for_variants() {
    let dir = scratch_dir();
    let path = dir.join("cue-existing-name.yeban");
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
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "Cue B", "number": "Q2" },
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "Cue A", "number": "Q1" }
            ]
        }),
    );
    let baseline = domain.active_project().unwrap().placement_cues.clone();

    // Whitespace and case variants of the stored name collide; the
    // rejection names the stored cue, while proposedName keeps the input.
    for proposed in [" Cue B ", "cue b"] {
        let rejected = run_result(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": proposed, "overwrite": true }]
            }),
        );
        assert_eq!(rejected["status"], json!("error"), "{rejected}");
        assert_eq!(rejected["error"]["code"], json!("CONFLICT"), "{rejected}");
        let data = &rejected["error"]["data"];
        assert_eq!(
            data["reason"],
            json!("duplicatePlacementCueName"),
            "{rejected}"
        );
        assert_eq!(data["existingName"], json!("Cue B"), "{rejected}");
        assert_eq!(data["proposedName"], json!(proposed), "{rejected}");
        assert_eq!(data["conflictingPlacementId"], json!(p1), "{rejected}");
        assert_eq!(data["stateChanged"], json!(false), "{rejected}");
        let message = rejected["error"]["message"].as_str().expect("message");
        assert!(
            message.contains("cue 名称 `Cue B`"),
            "message must name the stored cue: {message}"
        );
        assert_eq!(domain.active_project().unwrap().placement_cues, baseline);
    }
}
