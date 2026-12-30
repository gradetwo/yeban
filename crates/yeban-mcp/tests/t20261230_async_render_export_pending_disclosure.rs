//! T-FIX-2020512: async render start/status and export_stems must disclose
//! unmerged pending proposals with the same shape as sync render/export
//! (`pendingProposals.count` + `warnings[kind=pendingProposals]`), and must
//! not report any when there is no pending proposal.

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
        "yeban-async-pending-disclosure-{tag}-{}-{}",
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

fn assert_pending_disclosed(data: &Value, surface: &str) {
    assert_eq!(
        data["pendingProposals"]["count"],
        json!(1),
        "{surface} must disclose pendingProposals.count=1: {data}"
    );
    let warning = data["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("{surface} must carry warnings array: {data}"))
        .iter()
        .find(|w| w["kind"] == json!("pendingProposals"))
        .unwrap_or_else(|| panic!("{surface} must carry pendingProposals warning: {data}"));
    assert_eq!(warning["count"], json!(1), "{surface}: {data}");
}

fn assert_no_pending(data: &Value, surface: &str) {
    assert!(
        data.get("pendingProposals").is_none(),
        "{surface} must not report pendingProposals without pending: {data}"
    );
    if let Some(warnings) = data["warnings"].as_array() {
        assert!(
            warnings
                .iter()
                .all(|w| w["kind"] != json!("pendingProposals")),
            "{surface} must not warn pendingProposals without pending: {data}"
        );
    }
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

#[test]
fn async_render_and_export_stems_disclose_pending_proposals() {
    let dir = scratch_dir("pending");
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

    // Clean control: no pending proposal, no disclosure anywhere.
    let clean_start = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("clean.wav").to_string_lossy() }),
    );
    assert_no_pending(&clean_start, "clean render start");
    let clean_id = clean_start["renderId"]
        .as_str()
        .expect("renderId")
        .to_owned();
    let clean_status = wait_done(&mut domain, &clean_id);
    assert_no_pending(&clean_status, "clean render status");
    assert_no_pending(&clean_status["result"], "clean render result");
    let clean_stems_dir = dir.join("clean-stems");
    let clean_stems = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": clean_stems_dir.to_string_lossy() }),
    );
    assert_no_pending(&clean_stems, "clean export_stems");
    let clean_manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(clean_stems_dir.join("stems-manifest.json"))
            .expect("clean manifest"),
    )
    .expect("parse clean manifest");
    assert_no_pending(&clean_manifest, "clean stems manifest");

    // One unmerged pending proposal.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "clipId": clip_id, "autoMerge": false,
            "ops": [{ "kind": "setClipName", "clipId": clip_id, "name": "PendingName" }]
        }),
    );

    let start = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dir.join("pending.wav").to_string_lossy() }),
    );
    assert_pending_disclosed(&start, "pending render start");
    let render_id = start["renderId"].as_str().expect("renderId").to_owned();
    let status = wait_done(&mut domain, &render_id);
    assert_pending_disclosed(&status, "pending render status");
    assert_pending_disclosed(&status["result"], "pending render result");

    let stems_dir = dir.join("pending-stems");
    let stems = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": stems_dir.to_string_lossy() }),
    );
    assert_pending_disclosed(&stems, "pending export_stems");
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(stems_dir.join("stems-manifest.json")).expect("manifest"),
    )
    .expect("parse manifest");
    assert_pending_disclosed(&manifest, "pending stems manifest");
}
