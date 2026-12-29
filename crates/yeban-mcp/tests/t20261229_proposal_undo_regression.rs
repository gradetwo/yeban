//! Regression tests: proposal branch must never become the undo active branch,
//! and undo after propose/reject must loudly identify the non-undoable proposal action.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-proposal-undo-{tag}-{}-{}",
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

fn open_seeded(tag: &str) -> (Domain, PathBuf, PathBuf, String) {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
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
        .cloned()
        .expect("non-master track");
    (domain, dir, path, track_id)
}

struct MainAndProposal {
    domain: Domain,
    dir: PathBuf,
    path: PathBuf,
    proposal_id: String,
}

/// Shared setup: one real main-branch edit (create clip) then one unmerged MoveNote proposal.
fn main_edit_then_move_proposal(tag: &str) -> MainAndProposal {
    let (mut domain, dir, path, track_id) = open_seeded(tag);
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "MainBass",
            "autoMerge": true,
            "ops": [{
                "kind": "add",
                "note": { "pitch": 36, "startTick": 0, "durationTicks": 480, "velocity": 90 }
            }]
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("created clipId")
        .to_owned();
    let note_id = created["addedNotes"]
        .as_array()
        .expect("addedNotes")
        .first()
        .expect("first added note")["noteId"]
        .as_str()
        .expect("noteId")
        .to_owned();
    let proposed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": false,
            "ops": [{ "kind": "move", "noteId": note_id, "deltaTick": 0, "deltaPitch": 1 }]
        }),
    );
    let proposal_id = proposed["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    MainAndProposal {
        domain,
        dir,
        path,
        proposal_id,
    }
}

fn proposal_warning<'a>(undo: &'a Value, proposal_id: &str) -> &'a Value {
    undo["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("undo receipt must carry warnings, got: {undo}"))
        .iter()
        .find(|warning| warning["proposalId"].as_str() == Some(proposal_id))
        .unwrap_or_else(|| panic!("warning must identify proposal {proposal_id}: {undo}"))
}

#[test]
fn save_reopen_with_open_proposal_keeps_undo_on_main_branch() {
    let MainAndProposal {
        mut domain,
        dir,
        path,
        proposal_id,
    } = main_edit_then_move_proposal("reopen-open");
    let saved = run_tool(&mut domain, "yeban_save_project", json!({}));
    assert_eq!(saved["saved"], json!(true), "save failed: {saved}");
    let closed = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    assert_eq!(closed["closed"], json!(true), "{closed}");
    drop(domain);

    let mut reopened = Domain::new();
    let opened = run_tool(
        &mut reopened,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    assert_eq!(opened["path"], json!(path.to_string_lossy()), "{opened}");
    let undo = run_tool(&mut reopened, "yeban_undo", json!({}));
    assert_eq!(undo["undone"], json!(true), "undo must succeed: {undo}");
    assert_eq!(
        undo["branch"],
        json!("main"),
        "undo must stay on main after reopen: {undo}"
    );
    assert!(
        undo["opKinds"]
            .as_array()
            .is_some_and(|kinds| kinds.iter().any(|kind| kind == "AddClip")),
        "undo must undo the previous main-line edit, not the proposal MoveNote: {undo}"
    );
    let warning = proposal_warning(&undo, &proposal_id);
    assert_eq!(warning["code"], json!("proposalNotInUndoStack"));
    assert_eq!(warning["status"], json!("open"));
    let listed = run_tool(&mut reopened, "yeban_list_proposals", json!({}));
    assert_eq!(
        listed["openCount"],
        json!(1),
        "proposal stays open: {listed}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_reopen_with_rejected_proposal_keeps_undo_on_main_branch() {
    let MainAndProposal {
        mut domain,
        dir,
        path,
        proposal_id,
    } = main_edit_then_move_proposal("reopen-rejected");
    let rejected = run_tool(
        &mut domain,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "test reject" }),
    );
    assert_eq!(rejected["rejected"], json!(true), "{rejected}");
    let saved = run_tool(&mut domain, "yeban_save_project", json!({}));
    assert_eq!(saved["saved"], json!(true), "save failed: {saved}");
    let closed = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    assert_eq!(closed["closed"], json!(true), "{closed}");
    drop(domain);

    let mut reopened = Domain::new();
    let _ = run_tool(
        &mut reopened,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    let undo = run_tool(&mut reopened, "yeban_undo", json!({}));
    assert_eq!(undo["undone"], json!(true), "undo must succeed: {undo}");
    assert_eq!(undo["branch"], json!("main"), "{undo}");
    assert!(
        undo["opKinds"]
            .as_array()
            .is_some_and(|kinds| kinds.iter().any(|kind| kind == "AddClip")),
        "undo must undo the previous main-line edit, not the rejected proposal MoveNote: {undo}"
    );
    // 已拒绝提案只保留在会话内（proposals.json 仅持久化 open 提案）；重开后的关键判据是
    // 不再落到提案分支、不再永久 CONFLICT，而拒绝后的身份 warning 由会话内测试覆盖。
    let _ = proposal_id;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn undo_right_after_propose_warns_identifies_open_proposal() {
    let MainAndProposal {
        mut domain,
        dir,
        path: _,
        proposal_id,
    } = main_edit_then_move_proposal("undo-open");
    let undo = run_tool(&mut domain, "yeban_undo", json!({}));
    assert_eq!(undo["undone"], json!(true), "{undo}");
    let warning = proposal_warning(&undo, &proposal_id);
    assert_eq!(warning["code"], json!("proposalNotInUndoStack"));
    assert_eq!(warning["status"], json!("open"));
    assert_eq!(warning["kind"], json!("notes"));
    assert!(
        warning["branch"]
            .as_str()
            .is_some_and(|branch| branch.starts_with("ai/proposal-")),
        "warning must carry proposal branch identity: {warning}"
    );
    let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_eq!(listed["openCount"], json!(1), "{listed}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn undo_right_after_reject_warns_identifies_rejected_proposal() {
    let MainAndProposal {
        mut domain,
        dir,
        path: _,
        proposal_id,
    } = main_edit_then_move_proposal("undo-rejected");
    let _ = run_tool(
        &mut domain,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "test reject" }),
    );
    let undo = run_tool(&mut domain, "yeban_undo", json!({}));
    assert_eq!(undo["undone"], json!(true), "{undo}");
    let warning = proposal_warning(&undo, &proposal_id);
    assert_eq!(warning["code"], json!("proposalNotInUndoStack"));
    assert_eq!(warning["status"], json!("rejected"));
    assert!(
        warning["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("yeban_reject_proposal")),
        "warning must tell caller how to act on proposals: {warning}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
