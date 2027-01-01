//! ISS-MYAIR849-C004AA: a setPlacementCue metadata edit must mark the
//! project dirty so the default save actually writes, on both the
//! autoMerge path and the pending-proposal merge path. Before the fix the
//! content digest ignored placement_cues, so dirty stayed false, the
//! default save skipped as unchanged, and the rename was silently lost
//! on reopen.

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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-cue-dirty-{tag}-{}-{}",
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

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    path: PathBuf,
    track_id: String,
    placement_id: String,
}

fn cue_op(
    track_id: &str,
    placement_id: &str,
    name: &str,
    number: &str,
    notes: &str,
    standby: bool,
) -> Value {
    json!({
        "kind": "setPlacementCue",
        "trackId": track_id,
        "placementId": placement_id,
        "name": name,
        "number": number,
        "notes": notes,
        "standby": standby,
        "overwrite": true
    })
}

fn placement_cue(domain: &mut Domain, placement_id: &str) -> Value {
    let project = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 200 }),
    )["project"]
        .clone();
    project["tracks"]
        .as_object()
        .expect("tracks")
        .values()
        .find_map(|track| track["clips"].get(placement_id).cloned())
        .expect("placement")
}

/// Project saved clean on disk with the old cue already persisted.
fn fixture(tag: &str) -> Fixture {
    let dir = scratch_dir(tag);
    let path = dir.join("cue-dirty.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 200 }),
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
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "Cue Clip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 200 }),
    )["project"]
        .clone();
    let placement_id = project["tracks"]
        .as_object()
        .expect("tracks")
        .values()
        .find_map(|track| {
            track["clips"].as_object().and_then(|clips| {
                clips
                    .iter()
                    .find(|(_, p)| p["clip_id"] == json!(clip_id))
                    .map(|(pid, _)| pid.clone())
            })
        })
        .expect("placement");
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [cue_op(&track_id, &placement_id, "Old Cue", "OLD-1", "old note", false)] }),
    );
    let saved = run_tool(&mut domain, "yeban_save_project", json!({}));
    assert_eq!(saved["saved"], json!(true), "initial save: {saved}");
    assert!(!domain.is_dirty(), "clean after initial save");
    Fixture {
        domain,
        dir,
        path,
        track_id,
        placement_id,
    }
}

fn assert_new_cue_persists(fx: &mut Fixture) {
    assert!(fx.domain.is_dirty(), "cue edit must mark dirty");
    let saved = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    assert_eq!(
        saved["saved"],
        json!(true),
        "default save must write: {saved}"
    );
    assert_ne!(
        saved["skipped"],
        json!(true),
        "default save must not skip: {saved}"
    );
    assert!(!fx.domain.is_dirty(), "clean after save");
    // No-change save still skips.
    let skipped = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    assert_eq!(
        skipped["skipped"],
        json!(true),
        "unchanged save skips: {skipped}"
    );
    let _ = run_tool(&mut fx.domain, "yeban_close_project", json!({}));
    let _ = run_tool(
        &mut fx.domain,
        "yeban_open_project",
        json!({ "path": fx.path.to_string_lossy() }),
    );
    assert!(!fx.domain.is_dirty(), "clean after reopen");
    let placement = placement_cue(&mut fx.domain, &fx.placement_id);
    assert_eq!(placement["name"], json!("New Cue RENAMED"), "{placement}");
    assert_eq!(placement["number"], json!("NEW-2"), "{placement}");
    assert_eq!(placement["notes"], json!("new note"), "{placement}");
    assert_eq!(placement["standby"], json!(true), "{placement}");
    let _ = run_tool(&mut fx.domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn set_placement_cue_automerge_marks_dirty_and_default_save_persists() {
    let mut fx = fixture("automerge");
    let _ = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [cue_op(&fx.track_id, &fx.placement_id, "New Cue RENAMED", "NEW-2", "new note", true)] }),
    );
    assert_new_cue_persists(&mut fx);
}

#[test]
fn set_placement_cue_pending_merge_marks_dirty_and_default_save_persists() {
    let mut fx = fixture("pending");
    let proposed = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({ "autoMerge": false, "ops": [cue_op(&fx.track_id, &fx.placement_id, "New Cue RENAMED", "NEW-2", "new note", true)] }),
    );
    let proposal_id = proposed["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("proposalId missing: {proposed}"))
        .to_owned();
    let _ = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_new_cue_persists(&mut fx);
}

#[test]
fn clearing_cue_marks_dirty_and_invalid_reference_is_loud() {
    let mut fx = fixture("clear");
    // Invalid reference: loud reject, nothing changes, still clean.
    let bogus = yeban_model::EntityId::new().to_canonical_string();
    let bad = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [cue_op(&fx.track_id, &bogus, "Nope", "X-1", "nope", true)] }),
    );
    assert_eq!(bad["status"], json!("error"), "{bad}");
    assert!(!fx.domain.is_dirty(), "rejected edit must not dirty");
    let placement = placement_cue(&mut fx.domain, &fx.placement_id);
    assert_eq!(placement["name"], json!("Old Cue"), "{placement}");

    // Clearing every cue field deletes the cue and must mark dirty.
    let _ = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setPlacementCue", "trackId": fx.track_id,
                "placementId": fx.placement_id,
                "name": null,
                "number": null,
                "notes": null,
                "standby": false,
                "overwrite": true
            }]
        }),
    );
    assert!(fx.domain.is_dirty(), "clearing cue must mark dirty");
    let saved = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    assert_eq!(
        saved["saved"],
        json!(true),
        "default save must write: {saved}"
    );
    let _ = run_tool(&mut fx.domain, "yeban_close_project", json!({}));
    let _ = run_tool(
        &mut fx.domain,
        "yeban_open_project",
        json!({ "path": fx.path.to_string_lossy() }),
    );
    let placement = placement_cue(&mut fx.domain, &fx.placement_id);
    assert!(
        placement.get("name").is_none(),
        "cue gone after reopen: {placement}"
    );
    assert!(
        placement.get("number").is_none(),
        "cue gone after reopen: {placement}"
    );
    let _ = run_tool(&mut fx.domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&fx.dir);
}
