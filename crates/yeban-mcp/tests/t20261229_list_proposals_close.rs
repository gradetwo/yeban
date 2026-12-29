//! Regression tests (T-FIX-2020332 / ISS-MY7NDUTB-4D7B87): `yeban_list_proposals`
//! must not return a closed project's stale proposals or guide the caller to
//! merge/reject them (both fail with noActiveProject). No active project is
//! one uniform shape: empty list plus a note saying so. Reopening the project
//! restores its saved proposals; switching projects never mixes lists.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-list-proposals-close-{tag}-{}-{}",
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

fn assert_no_active_shape(listed: &Value) {
    assert_eq!(listed["openCount"], json!(0), "{listed}");
    assert_eq!(listed["totalCount"], json!(0), "{listed}");
    assert_eq!(listed["proposals"], json!([]), "{listed}");
    let note = listed["note"].as_str().expect("note");
    assert!(note.contains("没有活跃工程"), "note must say so: {note}");
    assert!(
        !note.contains("yeban_merge_proposal") && !note.contains("yeban_reject_proposal"),
        "note must not guide to merge/reject with no active project: {note}"
    );
}

/// Create a project with one pending (unmerged) notes proposal; returns
/// (proposal_id, track_id, clip_id).
fn project_with_proposal(domain: &mut Domain, path: &Path) -> (String, String, String) {
    let _ = run_tool(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
    );
    let query = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let track_id = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("seeded track")
        .clone();
    let created = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "LeadClip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 69, "startTick": 0, "durationTicks": 480, "velocity": 100 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let proposed = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": false,
            "ops": [
                { "kind": "add", "note": { "pitch": 72, "startTick": 480, "durationTicks": 480, "velocity": 80 } }
            ]
        }),
    );
    let proposal_id = proposed["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("proposalId missing: {proposed}"))
        .to_owned();
    (proposal_id, track_id, clip_id)
}

#[test]
fn list_proposals_no_active_project_is_uniform_empty() {
    let dir = scratch_dir("uniform");
    let path = dir.join("proj.yeban");
    let other = dir.join("other.yeban");
    let mut domain = Domain::new();

    // Fresh process, nothing ever opened.
    let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_no_active_shape(&listed);

    // Open -> proposal -> save+close -> list must not show the stale proposal.
    let (proposal_id, _, _) = project_with_proposal(&mut domain, &path);
    let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_eq!(listed["openCount"], json!(1), "{listed}");
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_no_active_shape(&listed);

    // Switching to another project must not inherit the first project's list.
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": other.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
    );
    let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_eq!(listed["openCount"], json!(0), "{listed}");
    assert_eq!(listed["totalCount"], json!(0), "{listed}");
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));

    // Reopening the first project restores its saved proposal, same id.
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_eq!(listed["openCount"], json!(1), "{listed}");
    assert_eq!(
        listed["proposals"][0]["proposalId"],
        json!(proposal_id),
        "{listed}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
