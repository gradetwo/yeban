//! T-FIX-2021087 (ISS-MYC0KDXL-1ADB09): `yeban_save_project` dryRun preview
//! must disclose pending async renders (`pendingRenders` + `warnings[kind=
//! pendingRenders]`) and pending proposals (`pendingProposals` +
//! `pendingCount`) with the same facts as the real save and close dryRun,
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
        "yeban-save-dryrun-pending-{tag}-{}-{}",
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

fn open_seed(domain: &mut Domain, dir: &Path) -> PathBuf {
    let path = dir.join("proj.yeban");
    run_tool(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    path
}

fn assert_pending_render_warning(data: &Value, surface: &str, render_id: &str) {
    let pending = &data["pendingRenders"];
    let count = pending["count"].as_u64().unwrap_or(0);
    assert!(
        count >= 1,
        "{surface} must disclose pendingRenders.count>=1: {data}"
    );
    assert_eq!(
        pending["persisted"],
        json!(false),
        "{surface} must state pending renders are not persisted: {data}"
    );
    assert_eq!(
        pending["recoverableAfterRestart"],
        json!(false),
        "{surface} must state renderId recovery is impossible: {data}"
    );
    let ids: Vec<&str> = pending["renderIds"]
        .as_array()
        .unwrap_or_else(|| panic!("{surface} must carry pendingRenders.renderIds: {data}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        ids.contains(&render_id),
        "{surface} must name renderId {render_id}: {data}"
    );
    let entry = pending["renders"]
        .as_array()
        .unwrap_or_else(|| panic!("{surface} must carry pendingRenders.renders: {data}"))
        .iter()
        .find(|r| r["renderId"] == json!(render_id))
        .unwrap_or_else(|| panic!("{surface} renders must include {render_id}: {data}"));
    assert_eq!(entry["state"], json!("rendering"), "{surface}: {data}");
    assert!(
        entry["outputPath"].as_str().is_some_and(|p| !p.is_empty()),
        "{surface} must disclose outputPath: {data}"
    );
    let warning = data["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("{surface} must carry warnings array: {data}"))
        .iter()
        .find(|w| w["kind"] == json!("pendingRenders"))
        .unwrap_or_else(|| panic!("{surface} must warn pendingRenders: {data}"));
    assert!(
        warning["count"].as_u64().unwrap_or(0) >= 1,
        "{surface} warning count: {data}"
    );
    let message = warning["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("yeban_render_master_cancel"),
        "{surface} warning must explain cancellation: {data}"
    );
}

fn assert_pending_proposal_disclosure(
    data: &Value,
    surface: &str,
    proposal_id: &str,
    expected_count: u64,
    require_pending_count: bool,
) {
    if require_pending_count {
        assert_eq!(
            data["pendingCount"], expected_count,
            "{surface} pendingCount: {data}"
        );
    } else if let Some(count) = data.get("pendingCount") {
        assert_eq!(count, expected_count, "{surface} pendingCount: {data}");
    }
    if expected_count == 0 {
        let absent_or_zero = data
            .get("pendingProposals")
            .is_none_or(|p| p["count"] == json!(0));
        assert!(
            absent_or_zero,
            "{surface} clean project must not report pending proposals: {data}"
        );
        return;
    }
    let pending = &data["pendingProposals"];
    assert_eq!(
        pending["count"], expected_count,
        "{surface} pendingProposals.count: {data}"
    );
    let ids: Vec<&str> = pending["proposalIds"]
        .as_array()
        .unwrap_or_else(|| panic!("{surface} must carry proposalIds: {data}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        ids.contains(&proposal_id),
        "{surface} must name proposalId {proposal_id}: {data}"
    );
    assert!(
        pending["persisted"].is_boolean(),
        "{surface} must disclose persisted flag: {data}"
    );
    assert!(
        pending["note"].as_str().is_some_and(|n| !n.is_empty()),
        "{surface} must disclose a non-empty note: {data}"
    );
}

#[test]
fn save_dryrun_preview_discloses_pending_render_and_proposal_like_save_and_close() {
    let dir = scratch_dir("pending");
    let mut domain = Domain::new();
    let _project_path = open_seed(&mut domain, &dir);

    let pending_edit = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [{ "kind": "setTempo", "bpm": 97 }],
            "autoMerge": false
        }),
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

    let preview = domain::preview(
        &domain,
        &call(
            "yeban_save_project",
            json!({ "dryRun": true, "force": true }),
        ),
    )
    .expect("preview save with pending state");
    assert_pending_render_warning(&preview, "save dryRun preview", &render_id);
    assert_pending_proposal_disclosure(&preview, "save dryRun preview", &proposal_id, 1, true);
    assert_eq!(
        preview["proposalsPersisted"],
        json!(true),
        "preview must preserve existing proposalsPersisted flag: {preview}"
    );
    // Preview is read-only: the render stays rendering and the proposal stays open.
    let status = run_tool(
        &mut domain,
        "yeban_render_master_status",
        json!({ "renderId": render_id }),
    );
    assert_eq!(status["state"], json!("rendering"), "{status}");
    let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_eq!(
        listed["openCount"],
        json!(1),
        "dryRun must not consume pending proposal: {listed}"
    );

    // Real save on the same state carries the matching disclosure facts.
    let real = run_tool(&mut domain, "yeban_save_project", json!({ "force": true }));
    assert_pending_render_warning(&real, "real save", &render_id);
    assert_pending_proposal_disclosure(&real, "real save", &proposal_id, 1, false);
    assert_eq!(
        preview["pendingRenders"]["count"], real["pendingRenders"]["count"],
        "preview and real save pendingRenders count must match"
    );
    assert_eq!(
        preview["pendingRenders"]["renderIds"], real["pendingRenders"]["renderIds"],
        "preview and real save renderIds must match"
    );
    assert_eq!(
        preview["pendingProposals"]["count"], real["pendingProposals"]["count"],
        "preview and real save pendingProposals count must match"
    );
    assert_eq!(
        preview["pendingProposals"]["proposalIds"], real["pendingProposals"]["proposalIds"],
        "preview and real save proposalIds must match"
    );

    // Close dryRun on the same state uses the same pendingRenders/pendingCount facts.
    let close_preview = domain::preview(
        &domain,
        &call(
            "yeban_close_project",
            json!({ "dryRun": true, "saveFirst": true }),
        ),
    )
    .expect("preview close with pending state");
    assert_pending_render_warning(&close_preview, "close dryRun preview", &render_id);
    assert_eq!(
        preview["pendingCount"], close_preview["pendingCount"],
        "save and close dryRun pendingCount must match"
    );
    assert_eq!(
        preview["pendingRenders"]["count"], close_preview["pendingRenders"]["count"],
        "save and close dryRun pendingRenders count must match"
    );

    let cancelled = run_tool(
        &mut domain,
        "yeban_render_master_cancel",
        json!({ "renderId": render_id }),
    );
    assert_eq!(cancelled["state"], json!("cancelled"), "{cancelled}");
}

#[test]
fn save_dryrun_preview_clean_project_reports_zero_pending_without_warnings() {
    let dir = scratch_dir("clean");
    let mut domain = Domain::new();
    let _path = open_seed(&mut domain, &dir);
    let preview = domain::preview(
        &domain,
        &call(
            "yeban_save_project",
            json!({ "dryRun": true, "force": true }),
        ),
    )
    .expect("preview clean save");
    assert_eq!(
        preview["pendingRenders"]["count"],
        json!(0),
        "clean save preview must carry pendingRenders count 0: {preview}"
    );
    assert_eq!(
        preview["pendingRenders"]["persisted"],
        json!(false),
        "clean save preview pendingRenders shape: {preview}"
    );
    if let Some(warnings) = preview["warnings"].as_array() {
        assert!(
            warnings
                .iter()
                .all(|w| w["kind"] != json!("pendingRenders")),
            "clean save preview must not warn pendingRenders: {preview}"
        );
    }
    assert_pending_proposal_disclosure(&preview, "clean save dryRun preview", "", 0, true);
    let real = run_tool(&mut domain, "yeban_save_project", json!({ "force": true }));
    if let Some(pending) = real.get("pendingRenders") {
        assert_eq!(
            pending["count"],
            json!(0),
            "clean real save must not report pending renders: {real}"
        );
    }
    if let Some(warnings) = real["warnings"].as_array() {
        assert!(
            warnings
                .iter()
                .all(|w| w["kind"] != json!("pendingRenders")),
            "clean real save must not warn pendingRenders: {real}"
        );
    }
}
