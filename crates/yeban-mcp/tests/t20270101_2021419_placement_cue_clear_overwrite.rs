//! T-FIX-2021419 (ISS-MYCPJOPT-1146F9): clearing a placement cue to
//! fully empty is an overwrite of the existing cue. Without explicit
//! overwrite:true it must reject loudly (placementCueOverwrite) with
//! state unchanged — direct, pending creation and merge alike — and
//! overwrite:true must disclose placementCueOverwritten with the old
//! cue. Partial clears and renames keep their existing guard.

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

fn set_cue(domain: &mut Domain, args: Value) -> Value {
    run_result(domain, "yeban_edit_notes", args)
}

fn assert_overwrite_reject(result: &Value, placement_id: &str) {
    assert_eq!(result["status"], json!("error"), "{result}");
    assert_eq!(result["error"]["code"], json!("CONFLICT"), "{result}");
    let data = &result["error"]["data"];
    assert_eq!(data["reason"], json!("placementCueOverwrite"), "{result}");
    assert_eq!(data["placementId"], json!(placement_id), "{result}");
    assert_eq!(data["stateChanged"], json!(false), "{result}");
}

fn overwritten_warnings(data: &Value) -> Vec<Value> {
    data["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .filter(|w| w["code"] == json!("placementCueOverwritten"))
        .cloned()
        .collect()
}

#[test]
fn full_clear_of_existing_cue_requires_overwrite_and_discloses() {
    let (mut domain, dir, track_id, p1, p2) = setup();
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1,
                      "name": "KeepMe", "number": "K1", "notes": "important", "standby": true }]
        }),
    );
    let baseline = domain.active_project().unwrap().placement_cues.clone();
    let hist = history(&mut domain);
    let proposals = domain.proposal_count();

    // Full clear without overwrite, and with explicit overwrite:false,
    // both reject; state, history and proposals unchanged.
    for extra in [json!({}), json!({ "overwrite": false })] {
        let mut op = json!({ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1,
                             "name": null, "number": null, "notes": null, "standby": false });
        op.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let rejected = set_cue(&mut domain, json!({ "autoMerge": true, "ops": [op] }));
        assert_overwrite_reject(&rejected, &p1);
        let data = &rejected["error"]["data"];
        assert_eq!(data["existingName"], json!("KeepMe"), "{rejected}");
        assert_eq!(data["existingNumber"], json!("K1"), "{rejected}");
        assert_eq!(data["cueCleared"], json!(true), "{rejected}");
        assert_eq!(
            data["changedFields"],
            json!(["name", "number", "notes", "standby"]),
            "{rejected}"
        );
        assert_eq!(domain.active_project().unwrap().placement_cues, baseline);
        assert_eq!(history(&mut domain), hist);
        assert_eq!(domain.proposal_count(), proposals);
    }

    // Pending creation without overwrite rejects too and creates nothing.
    let pending_rejected = set_cue(
        &mut domain,
        json!({
            "autoMerge": false,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1,
                      "name": null, "number": null, "notes": null, "standby": false }]
        }),
    );
    assert_overwrite_reject(&pending_rejected, &p1);
    assert_eq!(domain.proposal_count(), proposals);
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);

    // Partial clear (cue stays non-empty) still rejects as before.
    let partial = set_cue(
        &mut domain,
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "number": null }]
        }),
    );
    assert_overwrite_reject(&partial, &p1);
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);

    // Pending full clear with overwrite:true discloses at creation and
    // at merge; the cue is gone only after merge.
    let pending = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": false,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1,
                      "name": null, "number": null, "notes": null, "standby": false,
                      "overwrite": true }]
        }),
    );
    let warnings = overwritten_warnings(&pending);
    assert_eq!(warnings.len(), 1, "{pending}");
    assert_eq!(warnings[0]["oldCue"]["name"], json!("KeepMe"), "{pending}");
    assert_eq!(warnings[0]["oldCue"]["number"], json!("K1"), "{pending}");
    assert_eq!(warnings[0]["cueCleared"], json!(true), "{pending}");
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);
    let proposal_id = pending["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = run_tool(
        &mut domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    let warnings = overwritten_warnings(&merged);
    assert_eq!(warnings.len(), 1, "{merged}");
    assert_eq!(warnings[0]["oldCue"]["name"], json!("KeepMe"), "{merged}");
    assert_eq!(warnings[0]["cueCleared"], json!(true), "{merged}");
    assert!(domain.active_project().unwrap().placement_cues.is_empty());
    let cleared_cue = cue(&mut domain, &p1);
    assert!(cleared_cue.get("name").is_none(), "{cleared_cue}");

    // Undo restores the cleared cue; redo clears it again.
    let _ = run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);
    let _ = run_tool(&mut domain, "yeban_redo", json!({ "steps": 1 }));
    assert!(domain.active_project().unwrap().placement_cues.is_empty());

    // Name-only cue cleared via name:null is the same overwrite.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2,
                      "name": "OnlyName" }]
        }),
    );
    let rejected = set_cue(
        &mut domain,
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": null }]
        }),
    );
    assert_overwrite_reject(&rejected, &p2);
    assert_eq!(cue(&mut domain, &p2)["name"], json!("OnlyName"));
    let cleared = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2,
                      "name": null, "overwrite": true }]
        }),
    );
    let warnings = overwritten_warnings(&cleared);
    assert_eq!(warnings.len(), 1, "{cleared}");
    assert_eq!(
        warnings[0]["oldCue"]["name"],
        json!("OnlyName"),
        "{cleared}"
    );
    assert_eq!(warnings[0]["cueCleared"], json!(true), "{cleared}");
    assert!(cue(&mut domain, &p2).get("name").is_none());

    // Clearing a placement with no cue rejects loudly since
    // T-FIX-2021429 (was a disclosed no-op before): no fake success.
    let rejected = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2,
                      "name": null, "number": null, "notes": null, "standby": false }]
        }),
    );
    assert_eq!(rejected["status"], json!("error"), "{rejected}");
    assert_eq!(rejected["error"]["code"], json!("CONFLICT"), "{rejected}");
    assert_eq!(
        rejected["error"]["data"]["reason"],
        json!("placementCueNotFound"),
        "{rejected}"
    );
    assert_eq!(
        rejected["error"]["data"]["stateChanged"],
        json!(false),
        "{rejected}"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
