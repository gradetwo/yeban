//! ISS-MYCSZCRN-44D2EB: a proposal pending at async render start and merged
//! before the status query must not stay listed as currently pending.
//! `pendingProposals.count` and `proposalIds` report the current open set
//! (matching `yeban_list_proposals`); the start-time set is kept only under
//! `proposalIdsAtRenderStart`, and `nextStep` must not ask to merge the
//! already-merged proposal again.

use std::path::PathBuf;
use std::time::{Duration, Instant};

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
        "yeban-async-pending-resolved-{tag}-{}-{}",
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

fn wait_done(domain: &mut Domain, render_id: &str) -> Value {
    let started = Instant::now();
    loop {
        let status = run_tool(
            domain,
            "yeban_render_master_status",
            json!({ "renderId": render_id, "includeResult": true }),
        );
        if status["state"] == json!("done") || status["state"] == json!("failed") {
            assert_eq!(status["state"], json!("done"), "render failed: {status}");
            return status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "timeout waiting for render {render_id}; last status: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn assert_resolved(data: &Value, surface: &str, proposal_id: &str) {
    let pending = &data["pendingProposals"];
    assert_eq!(
        pending["count"],
        json!(0),
        "{surface} must report the current pending count 0 after merge: {data}"
    );
    assert_eq!(
        pending["proposalIds"],
        json!([]),
        "{surface} must not list the merged proposal as pending: {data}"
    );
    assert_eq!(
        pending["countAtRenderStart"],
        json!(1),
        "{surface} must keep the start-time count: {data}"
    );
    assert_eq!(
        pending["proposalIdsAtRenderStart"],
        json!([proposal_id]),
        "{surface} must keep the start-time ids under the snapshot field: {data}"
    );
    assert_eq!(
        pending["appearedAfterRenderStart"],
        json!(false),
        "{surface}: {data}"
    );
    assert_eq!(
        pending["resolvedAfterRenderStart"],
        json!(true),
        "{surface} must flag the start-time pending as resolved: {data}"
    );
    let warning = data["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("{surface} must carry warnings array: {data}"))
        .iter()
        .find(|w| w["kind"] == json!("pendingProposals"))
        .unwrap_or_else(|| panic!("{surface} must carry pendingProposals warning: {data}"));
    assert_eq!(warning["count"], json!(0), "{surface}: {data}");
    assert_eq!(warning["blocking"], json!(false), "{surface}: {data}");
    let next_step = &data["nextStep"];
    assert_ne!(
        next_step["tool"],
        json!("yeban_merge_proposal"),
        "{surface} must not ask to merge an already-merged proposal: {data}"
    );
    assert!(
        !next_step.to_string().contains(proposal_id),
        "{surface} nextStep must not name the merged proposal: {data}"
    );
}

#[test]
fn async_render_status_reports_current_pending_after_merge_during_render() {
    let dir = scratch_dir("resolved");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
    );
    let query = run_tool(
        &mut domain,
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
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "create": true, "clipName": "LeadClip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 69, "startTick": 0,
                      "durationTicks": 480, "velocity": 100 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let pending = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "clipId": clip_id, "autoMerge": false,
            "ops": [{ "kind": "setClipName", "clipId": clip_id, "name": "PendingName" }]
        }),
    );
    let proposal_id = pending["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("pending edit must carry proposalId: {pending}"))
        .to_owned();

    let start = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("cross.wav").to_string_lossy() }),
    );
    assert_eq!(
        start["pendingProposals"]["count"],
        json!(1),
        "start must disclose the one pending at start: {start}"
    );
    let render_id = start["renderId"].as_str().expect("renderId").to_owned();

    let merged = run_tool(
        &mut domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(
        merged["pendingProposals"]["count"],
        json!(0),
        "merge receipt must report no pending left: {merged}"
    );
    let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_eq!(
        listed["openCount"],
        json!(0),
        "list_proposals must agree nothing is open: {listed}"
    );

    let status = wait_done(&mut domain, &render_id);
    assert_resolved(&status, "done status", &proposal_id);
    assert_resolved(&status["result"], "done result", &proposal_id);
}
