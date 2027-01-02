//! T-FIX-2021429 (ISS-MYCSFAQU-F12279): clearing a placement cue that
//! does not exist — re-clearing after a successful clear, or clearing a
//! placement that never had a cue — must reject loudly
//! (CONFLICT/placementCueNotFound, stateChanged:false, no partial
//! write), never return success with a soft noOp warning. Same-value
//! rewrites of an existing cue stay disclosed no-ops.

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
        "yeban-cue-reclear-{}-{}-{seq}",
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
    let path = dir.join("cue-reclear.yeban");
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

fn full_clear(track_id: &str, placement_id: &str) -> Value {
    json!({
        "kind": "setPlacementCue",
        "trackId": track_id,
        "placementId": placement_id,
        "name": null,
        "number": null,
        "notes": null,
        "standby": false
    })
}

fn assert_reclear_rejected(domain: &mut Domain, args: Value, placement_id: &str, label: &str) {
    let commits = domain.commit_count();
    let proposals = domain.proposal_count();
    let result = run_result(domain, "yeban_edit_notes", args);
    assert_eq!(result["status"], json!("error"), "{label}: {result}");
    assert_eq!(
        result["error"]["code"],
        json!("CONFLICT"),
        "{label}: {result}"
    );
    let data = &result["error"]["data"];
    assert_eq!(
        data["reason"],
        json!("placementCueNotFound"),
        "{label}: {result}"
    );
    assert_eq!(
        data["placementId"],
        json!(placement_id),
        "{label}: {result}"
    );
    assert_eq!(data["cueExists"], json!(false), "{label}: {result}");
    assert_eq!(data["stateChanged"], json!(false), "{label}: {result}");
    assert_eq!(domain.commit_count(), commits, "{label} grew history");
    assert_eq!(domain.proposal_count(), proposals, "{label} grew proposals");
}

#[test]
fn reclearing_a_cleared_or_never_set_cue_rejects_loudly() {
    let (mut domain, dir, track_id, p1, p2) = setup();

    // Never-set placement: full clear rejects in both modes, and a
    // partial clear (single null field) rejects the same way.
    assert_reclear_rejected(
        &mut domain,
        json!({ "autoMerge": true, "ops": [full_clear(&track_id, &p1)] }),
        &p1,
        "never-set full clear autoMerge",
    );
    assert_reclear_rejected(
        &mut domain,
        json!({ "ops": [full_clear(&track_id, &p1)] }),
        &p1,
        "never-set full clear pending",
    );
    assert_reclear_rejected(
        &mut domain,
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "notes": null }]
        }),
        &p1,
        "never-set partial clear",
    );

    // Create a cue, then clear it for real (overwrite:true per
    // T-FIX-2021419).
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1,
                      "name": "CueX", "number": "K7", "notes": "important memo", "standby": true }]
        }),
    );
    assert_eq!(domain.active_project().unwrap().placement_cues.len(), 1);

    // Same-value rewrite of the existing cue stays a disclosed no-op,
    // not an error: the guard only fires when no cue exists.
    let same = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1,
                      "name": "CueX", "number": "K7", "notes": "important memo", "standby": true }]
        }),
    );
    assert_eq!(same["applied"], json!(false), "{same}");
    assert_eq!(same["noOpCount"], json!(1), "{same}");

    let mut clear_with_overwrite = full_clear(&track_id, &p1);
    clear_with_overwrite["overwrite"] = json!(true);
    let cleared = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [clear_with_overwrite] }),
    );
    assert_eq!(
        cleared["warnings"][0]["code"],
        json!("placementCueOverwritten"),
        "{cleared}"
    );
    assert_eq!(domain.active_project().unwrap().placement_cues.len(), 0);

    // The reported defect: repeating the identical clear must not
    // return success/noOp again, in either mode.
    assert_reclear_rejected(
        &mut domain,
        json!({ "autoMerge": true, "ops": [full_clear(&track_id, &p1)] }),
        &p1,
        "re-clear after clear autoMerge",
    );
    assert_reclear_rejected(
        &mut domain,
        json!({ "ops": [full_clear(&track_id, &p1)] }),
        &p1,
        "re-clear after clear pending",
    );

    // Mixed batch: a real op batched with a re-clear rejects atomically;
    // the real op must not land.
    assert_reclear_rejected(
        &mut domain,
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p2,
                  "name": "CueY", "number": "K8" },
                full_clear(&track_id, &p1)
            ]
        }),
        &p1,
        "mixed batch with re-clear",
    );
    assert_eq!(
        domain.active_project().unwrap().placement_cues.len(),
        0,
        "atomic reject must not apply the real op"
    );

    // Undo still restores the cleared cue (history untouched by the
    // rejected re-clears).
    let _ = run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(domain.active_project().unwrap().placement_cues.len(), 1);

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
