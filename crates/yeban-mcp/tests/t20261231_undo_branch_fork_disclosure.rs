//! T-FIX-2020765 (ISS-MYAIMWE1-83731C): undo 后新编辑/合并提案按 ARCH-OPS-002
//! 派生匿名分支保全被撤销历史，但响应必须响亮披露新分支名与原因，
//! 不得静默把活跃分支从 main 切到 anon-<ULID>。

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
        "yeban-undo-fork-{tag}-{}-{}",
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

fn create_clip(domain: &mut Domain, track_id: &str, name: &str, pitch: u64) -> Value {
    run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": name,
            "autoMerge": true,
            "ops": [{
                "kind": "add",
                "note": { "pitch": pitch, "startTick": 0, "durationTicks": 480, "velocity": 90 }
            }]
        }),
    )
}

fn fork_warning(data: &Value) -> Option<&Value> {
    data["warnings"].as_array().and_then(|warnings| {
        warnings
            .iter()
            .find(|warning| warning["code"] == json!("undoForkedAnonymousBranch"))
    })
}

fn assert_fork_disclosed(data: &Value) -> String {
    let warning = fork_warning(data)
        .unwrap_or_else(|| panic!("response must disclose anonymous branch fork: {data}"));
    let branch = warning["branch"]
        .as_str()
        .expect("warning branch")
        .to_owned();
    assert!(branch.starts_with("anon-"), "fork branch name: {warning}");
    assert_eq!(warning["previousBranch"], json!("main"), "{warning}");
    assert!(
        warning["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains(&branch)),
        "hint must name the new branch: {warning}"
    );
    assert_eq!(data["branchFork"]["branch"], json!(branch), "{data}");
    assert_eq!(
        data["branchFork"]["previousBranch"],
        json!("main"),
        "{data}"
    );
    assert_eq!(data["activeBranch"], json!(branch), "{data}");
    branch
}

#[test]
fn undo_then_automerge_edit_discloses_fork_and_reopen_stays_on_it() {
    let (mut domain, dir, path, track_id) = open_seeded("automerge");
    let first = create_clip(&mut domain, &track_id, "First", 36);
    assert!(
        fork_warning(&first).is_none(),
        "no fork without undo: {first}"
    );
    assert_eq!(domain.active_branch(), "main");

    let undo = run_tool(&mut domain, "yeban_undo", json!({}));
    assert_eq!(undo["branch"], json!("main"), "{undo}");

    let second = create_clip(&mut domain, &track_id, "Second", 38);
    let branch = assert_fork_disclosed(&second);
    assert_eq!(domain.active_branch(), branch);

    // 保存重开后仍停留在同一匿名分支（行为一致且已披露），undo 文本分支同名。
    let saved = run_tool(&mut domain, "yeban_save_project", json!({}));
    assert_eq!(saved["saved"], json!(true), "{saved}");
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
    assert_eq!(reopened.active_branch(), branch);
    let undo = run_tool(&mut reopened, "yeban_undo", json!({}));
    assert_eq!(undo["branch"], json!(branch), "{undo}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn undo_then_merge_proposal_discloses_fork() {
    let (mut domain, dir, _path, track_id) = open_seeded("merge");
    let first = create_clip(&mut domain, &track_id, "First", 36);
    let clip_id = first["clip"]["clipId"].as_str().expect("clipId").to_owned();
    let note_id = first["addedNotes"][0]["noteId"]
        .as_str()
        .expect("noteId")
        .to_owned();
    let _second = create_clip(&mut domain, &track_id, "Second", 38);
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

    let undo = run_tool(&mut domain, "yeban_undo", json!({}));
    assert_eq!(undo["branch"], json!("main"), "{undo}");

    let merged = run_tool(
        &mut domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(merged["merged"], json!(true), "{merged}");
    let branch = assert_fork_disclosed(&merged);
    assert_eq!(merged["commit"]["branch"], json!(branch), "{merged}");
    assert_eq!(domain.active_branch(), branch);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn undo_redo_then_edit_stays_on_main_without_fork_warning() {
    let (mut domain, dir, _path, track_id) = open_seeded("redo");
    let _first = create_clip(&mut domain, &track_id, "First", 36);
    let _ = run_tool(&mut domain, "yeban_undo", json!({}));
    let redo = run_tool(&mut domain, "yeban_redo", json!({}));
    assert_eq!(redo["branch"], json!("main"), "{redo}");
    let second = create_clip(&mut domain, &track_id, "Second", 38);
    assert!(
        fork_warning(&second).is_none(),
        "redo restores head, no fork: {second}"
    );
    assert_eq!(domain.active_branch(), "main");
    let _ = std::fs::remove_dir_all(&dir);
}
