//! T-FIX-2020658 (ISS-MYA8SQLI-CA16D7): setPlacementCue must not silently
//! duplicate a write, silently overwrite an existing cue, or reuse a cue
//! number across placements. Overwrite and duplicate number reject
//! atomically; explicit overwrite:true is the only overwrite path and
//! discloses old→new. Same-value repeat is a disclosed no-op since
//! T-FIX-2021009 (no commit/proposal), superseding the former CONFLICT.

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
        "yeban-cue-write-guard-{}-{}-{seq}",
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

fn add_cue_placement(
    domain: &mut Domain,
    track_id: &str,
    name: &str,
    start: u64,
    pitch: u8,
) -> String {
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
    let path = dir.join("cue-guard.yeban");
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
    let p1 = add_cue_placement(&mut domain, &track_id, "Cue Clip 1", 5000, 60);
    let p2 = add_cue_placement(&mut domain, &track_id, "Cue Clip 2", 6000, 61);
    (domain, dir, track_id, p1, p2)
}

fn history(domain: &mut Domain) -> Value {
    run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    )["historyCommits"]
        .clone()
}

fn cue(domain: &mut Domain, placement_id: &str) -> Value {
    let project = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    )["project"]
        .clone();
    project["tracks"]
        .as_object()
        .expect("tracks")
        .values()
        .find_map(|track| track["clips"].get(placement_id).cloned())
        .expect("placement")
}

#[test]
fn set_placement_cue_noops_same_value_and_rejects_overwrite_and_duplicate_number() {
    let (mut domain, dir, track_id, p1, p2) = setup();
    let first = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "CueA", "number": "1" }]
        }),
    );
    assert_eq!(first["warnings"], json!([]), "{first}");
    let baseline = domain.active_project().unwrap().placement_cues.clone();
    let hist = history(&mut domain);

    // Case 1: exact same-value duplicate write is a disclosed no-op
    // (T-FIX-2021009), creating neither history nor a proposal.
    let proposals_before = domain.proposal_count();
    let same = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "CueA", "number": "1" }]
        }),
    );
    assert_eq!(same["applied"], json!(false), "{same}");
    assert_eq!(same["unchanged"], json!(true), "{same}");
    assert_eq!(same["projectUnchanged"], json!(true), "{same}");
    assert_eq!(same["proposalCreated"], json!(false), "{same}");
    assert_eq!(same["noOpCount"], json!(1), "{same}");
    assert_eq!(same["warnings"][0]["code"], json!("noOp"), "{same}");
    assert_eq!(domain.proposal_count(), proposals_before);
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);
    assert_eq!(
        history(&mut domain),
        hist,
        "same-value no-op must not add history"
    );

    // Case 2: overwriting an existing cue (rename/renumber) rejects and names existing values.
    let overwrite = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "CueA2", "number": "2" }]
        }),
    );
    assert_eq!(overwrite["status"], json!("error"), "{overwrite}");
    assert_eq!(overwrite["error"]["code"], json!("CONFLICT"), "{overwrite}");
    let data = &overwrite["error"]["data"];
    assert_eq!(
        data["reason"],
        json!("placementCueOverwrite"),
        "{overwrite}"
    );
    assert_eq!(data["placementId"], json!(p1), "{overwrite}");
    assert_eq!(data["existingName"], json!("CueA"), "{overwrite}");
    assert_eq!(data["existingNumber"], json!("1"), "{overwrite}");
    assert_eq!(data["proposedName"], json!("CueA2"), "{overwrite}");
    assert_eq!(data["proposedNumber"], json!("2"), "{overwrite}");
    assert_eq!(
        data["changedFields"],
        json!(["name", "number"]),
        "{overwrite}"
    );
    assert_eq!(data["stateChanged"], json!(false), "{overwrite}");
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);
    assert_eq!(
        history(&mut domain),
        hist,
        "overwrite reject must not add history"
    );

    // Batch atomicity: an overwrite rejection must drop the other op in the same batch too.
    let batch = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "ShouldNotLand", "number": "9" },
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "CueA3" }
            ]
        }),
    );
    assert_eq!(
        batch["error"]["data"]["reason"],
        json!("placementCueOverwrite"),
        "{batch}"
    );
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);
    assert_eq!(history(&mut domain), hist);

    // Case 3: cross-placement duplicate cue number rejects and names conflicting placement/number.
    let duplicate = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "CueB", "number": " 1 " }]
        }),
    );
    assert_eq!(duplicate["status"], json!("error"), "{duplicate}");
    assert_eq!(duplicate["error"]["code"], json!("CONFLICT"), "{duplicate}");
    let data = &duplicate["error"]["data"];
    assert_eq!(
        data["reason"],
        json!("duplicatePlacementCueNumber"),
        "{duplicate}"
    );
    assert_eq!(data["placementId"], json!(p2), "{duplicate}");
    assert_eq!(data["conflictingPlacementId"], json!(p1), "{duplicate}");
    assert_eq!(data["existingNumber"], json!("1"), "{duplicate}");
    assert_eq!(data["stateChanged"], json!(false), "{duplicate}");
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);
    assert_eq!(history(&mut domain), hist);

    // Explicit overwrite:true succeeds, discloses old→new, and undo/redo restores both values.
    let explicit = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "CueA2", "number": "2", "notes": "new", "standby": true, "overwrite": true }]
        }),
    );
    let overwritten: Vec<&Value> = explicit["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .filter(|w| w["code"] == json!("placementCueOverwritten"))
        .collect();
    assert_eq!(overwritten.len(), 1, "{explicit}");
    assert_eq!(overwritten[0]["placementId"], json!(p1), "{explicit}");
    assert_eq!(
        overwritten[0]["oldCue"]["name"],
        json!("CueA"),
        "{explicit}"
    );
    assert_eq!(overwritten[0]["oldCue"]["number"], json!("1"), "{explicit}");
    assert_eq!(
        overwritten[0]["newCue"]["name"],
        json!("CueA2"),
        "{explicit}"
    );
    assert_eq!(overwritten[0]["newCue"]["number"], json!("2"), "{explicit}");
    assert_eq!(
        overwritten[0]["changedFields"],
        json!(["name", "number", "notes", "standby"]),
        "{explicit}"
    );
    let after = cue(&mut domain, &p1);
    assert_eq!(after["name"], json!("CueA2"));
    assert_eq!(after["number"], json!("2"));
    assert_eq!(after["standby"], json!(true));

    let _ = run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    let undone = cue(&mut domain, &p1);
    assert_eq!(undone["name"], json!("CueA"));
    assert_eq!(undone["number"], json!("1"));
    let _ = run_tool(&mut domain, "yeban_redo", json!({ "steps": 1 }));
    let redone = cue(&mut domain, &p1);
    assert_eq!(redone["name"], json!("CueA2"));
    assert_eq!(redone["number"], json!("2"));

    // Normal set on a fresh placement still works without overwrite;
    // clearing an existing cue needs overwrite:true (T-FIX-2021419).
    let normal = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "CueB", "number": "3" }]
        }),
    );
    assert_eq!(normal["warnings"], json!([]), "{normal}");
    assert_eq!(cue(&mut domain, &p2)["number"], json!("3"));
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
    assert_eq!(
        cleared["warnings"][0]["cueCleared"],
        json!(true),
        "{cleared}"
    );
    let cleared_cue = cue(&mut domain, &p2);
    assert!(cleared_cue.get("name").is_none(), "{cleared_cue}");
    assert!(cleared_cue.get("number").is_none(), "{cleared_cue}");

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
