//! T-FIX-2021116 (ISS-MYC3WSLV-82974D): `yeban_open_project` dryRun preview
//! must disclose pending async renders (`pendingRenders` +
//! `warnings[kind=pendingRenders]`) and pending proposals with the same
//! facts as the real open, save dryRun (T-FIX-2021087) and close dryRun,
//! and must not falsely report pending state on a clean project.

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
        "yeban-open-dryrun-pending-{tag}-{}-{}",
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

fn open_seed(domain: &mut Domain, dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    run_tool(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    path
}

fn assert_pending_render_warning(data: &Value, surface: &str, render_id: &str) {
    let pending = &data["pendingRenders"];
    assert!(
        pending["count"].as_u64().unwrap_or(0) >= 1,
        "{surface} must disclose pendingRenders.count>=1: {data}"
    );
    assert_eq!(pending["persisted"], json!(false), "{surface}: {data}");
    assert_eq!(
        pending["recoverableAfterRestart"],
        json!(false),
        "{surface}: {data}"
    );
    let ids: Vec<&str> = pending["renderIds"]
        .as_array()
        .unwrap_or_else(|| panic!("{surface} must carry pendingRenders.renderIds: {data}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        ids.contains(&render_id),
        "{surface} must name {render_id}: {data}"
    );
    let warning = data["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("{surface} must carry warnings array: {data}"))
        .iter()
        .find(|w| w["kind"] == json!("pendingRenders"))
        .unwrap_or_else(|| panic!("{surface} must warn pendingRenders: {data}"));
    assert!(
        warning["count"].as_u64().unwrap_or(0) >= 1,
        "{surface}: {data}"
    );
    assert!(
        warning["message"]
            .as_str()
            .is_some_and(|m| m.contains("yeban_render_master_")),
        "{surface} warning must name a render follow-up tool: {data}"
    );
}

#[test]
fn open_dryrun_preview_discloses_pending_render_and_proposal_like_real_open() {
    let dir = scratch_dir("pending");
    let mut domain = Domain::new();
    let project_path = open_seed(&mut domain, &dir, "proj.yeban");

    let pending_edit = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({ "ops": [{ "kind": "setTempo", "bpm": 97 }], "autoMerge": false }),
    );
    let proposal_id = pending_edit["proposal"]["proposalId"]
        .as_str()
        .or_else(|| pending_edit["proposalId"].as_str())
        .unwrap_or_else(|| panic!("pending proposal id missing: {pending_edit}"))
        .to_owned();
    let started = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "path": dir.join("pending.wav").to_string_lossy(),
            "durationSeconds": 120,
            "threads": 1
        }),
    );
    let render_id = started["renderId"].as_str().expect("renderId").to_owned();
    assert_eq!(started["state"], json!("rendering"), "{started}");

    // Issue repro: dryRun open of the already-open project.
    let preview = domain::preview(
        &domain,
        &call(
            "yeban_open_project",
            json!({ "path": project_path.to_string_lossy(), "dryRun": true }),
        ),
    )
    .expect("preview open with pending state");
    assert_eq!(preview["alreadyOpen"], json!(true), "{preview}");
    assert_pending_render_warning(&preview, "open dryRun preview", &render_id);
    assert_eq!(preview["pendingCount"], json!(1), "{preview}");
    assert_eq!(preview["pendingProposals"]["count"], json!(1), "{preview}");
    let proposal_ids: Vec<&str> = preview["pendingProposals"]["proposalIds"]
        .as_array()
        .unwrap_or_else(|| panic!("open preview must carry proposalIds: {preview}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        proposal_ids.contains(&proposal_id.as_str()),
        "open preview must name proposalId {proposal_id}: {preview}"
    );

    // Preview is read-only: render and proposal survive it.
    let status = run_tool(
        &mut domain,
        "yeban_render_master_status",
        json!({ "renderId": render_id }),
    );
    assert_eq!(status["state"], json!("rendering"), "{status}");
    let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_eq!(listed["openCount"], json!(1), "{listed}");

    // Real open (alreadyOpen) on the same state: matching facts.
    let real = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": project_path.to_string_lossy() }),
    );
    assert_eq!(real["alreadyOpen"], json!(true), "{real}");
    assert_pending_render_warning(&real, "real open", &render_id);
    assert_eq!(
        preview["pendingRenders"]["count"], real["pendingRenders"]["count"],
        "preview and real open pendingRenders count must match"
    );
    assert_eq!(
        preview["pendingRenders"]["renderIds"], real["pendingRenders"]["renderIds"],
        "preview and real open renderIds must match"
    );
    assert_eq!(
        preview["pendingProposals"]["count"], real["pendingProposals"]["count"],
        "preview and real open pendingProposals count must match"
    );
    assert_eq!(
        preview["pendingProposals"]["proposalIds"], real["pendingProposals"]["proposalIds"],
        "preview and real open proposalIds must match"
    );

    // Save dryRun / close dryRun on the same state agree (three surfaces).
    let save_preview = domain::preview(
        &domain,
        &call(
            "yeban_save_project",
            json!({ "dryRun": true, "force": true }),
        ),
    )
    .expect("preview save with pending state");
    assert_pending_render_warning(&save_preview, "save dryRun preview", &render_id);
    assert_eq!(
        preview["pendingRenders"]["count"], save_preview["pendingRenders"]["count"],
        "open and save dryRun pendingRenders count must match"
    );
    assert_eq!(
        preview["pendingCount"], save_preview["pendingCount"],
        "open and save dryRun pendingCount must match"
    );
    let close_preview = domain::preview(
        &domain,
        &call(
            "yeban_close_project",
            json!({ "dryRun": true, "saveFirst": false }),
        ),
    )
    .expect("preview close with pending state");
    assert_pending_render_warning(&close_preview, "close dryRun preview", &render_id);
    assert_eq!(
        preview["pendingCount"], close_preview["pendingCount"],
        "open and close dryRun pendingCount must match"
    );

    let cancelled = run_tool(
        &mut domain,
        "yeban_render_master_cancel",
        json!({ "renderId": render_id }),
    );
    assert_eq!(cancelled["state"], json!("cancelled"), "{cancelled}");
}

#[test]
fn open_dryrun_preview_clean_project_reports_zero_pending_without_warnings() {
    let dir = scratch_dir("clean");
    let mut domain = Domain::new();
    let path = open_seed(&mut domain, &dir, "proj.yeban");
    let preview = domain::preview(
        &domain,
        &call(
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "dryRun": true }),
        ),
    )
    .expect("preview clean open");
    assert_eq!(
        preview["pendingRenders"]["count"],
        json!(0),
        "clean open preview must carry pendingRenders count 0: {preview}"
    );
    assert_eq!(
        preview["pendingRenders"]["persisted"],
        json!(false),
        "{preview}"
    );
    assert_eq!(preview["pendingCount"], json!(0), "{preview}");
    assert_eq!(preview["pendingProposals"]["count"], json!(0), "{preview}");
    let warnings = preview["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("clean open preview must carry warnings array: {preview}"));
    assert!(
        warnings
            .iter()
            .all(|w| w["kind"] != json!("pendingRenders")),
        "clean open preview must not warn pendingRenders: {preview}"
    );
}

#[test]
fn open_dryrun_preview_other_project_discloses_target_pending_proposals() {
    let dir = scratch_dir("target");
    // Target project file carrying one persisted open proposal.
    let mut other = Domain::new();
    let target_path = open_seed(&mut other, &dir, "target.yeban");
    let pending_edit = run_tool(
        &mut other,
        "yeban_edit_notes",
        json!({ "ops": [{ "kind": "setTempo", "bpm": 88 }], "autoMerge": false }),
    );
    let proposal_id = pending_edit["proposal"]["proposalId"]
        .as_str()
        .or_else(|| pending_edit["proposalId"].as_str())
        .unwrap_or_else(|| panic!("pending proposal id missing: {pending_edit}"))
        .to_owned();
    run_tool(&mut other, "yeban_save_project", json!({ "force": true }));
    run_tool(
        &mut other,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );

    // Session render survives closing the current project; previewing the
    // target open must disclose both it and the target file proposals.
    let mut domain = Domain::new();
    let _current = open_seed(&mut domain, &dir, "current.yeban");
    let started = run_tool(
        &mut domain,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "path": dir.join("pending.wav").to_string_lossy(),
            "durationSeconds": 120,
            "threads": 1
        }),
    );
    let render_id = started["renderId"].as_str().expect("renderId").to_owned();
    run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let preview = domain::preview(
        &domain,
        &call(
            "yeban_open_project",
            json!({ "path": target_path.to_string_lossy(), "dryRun": true }),
        ),
    )
    .expect("preview open other project");
    assert_eq!(preview["alreadyOpen"], json!(false), "{preview}");
    assert_pending_render_warning(&preview, "open other dryRun preview", &render_id);
    assert_eq!(preview["pendingCount"], json!(1), "{preview}");
    assert_eq!(preview["pendingProposals"]["count"], json!(1), "{preview}");
    let proposal_ids: Vec<&str> = preview["pendingProposals"]["proposalIds"]
        .as_array()
        .unwrap_or_else(|| panic!("open preview must carry proposalIds: {preview}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        proposal_ids.contains(&proposal_id.as_str()),
        "open preview must name target proposalId {proposal_id}: {preview}"
    );
    assert_eq!(
        preview["pendingProposals"]["persisted"],
        json!(true),
        "target proposals are persisted in the file: {preview}"
    );
    let cancelled = run_tool(
        &mut domain,
        "yeban_render_master_cancel",
        json!({ "renderId": render_id }),
    );
    assert_eq!(cancelled["state"], json!("cancelled"), "{cancelled}");
}
