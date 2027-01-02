//! Regression tests (T-FIX-2021019 / ISS-MYBOIUV7-2E0A75):
//! merge/reject proposal archive persistence.
//!
//! Resolved proposal records (rejected reason / merged resolution) must be
//! serialized into `proposals.json` so `persisted` is truthful, saving
//! actually writes the archive segment, and reopening keeps `totalCount`
//! and the recorded resolution/reason.

use std::path::PathBuf;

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

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    path: PathBuf,
    track_id: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "yeban-proposal-archive-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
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
    Fixture {
        domain,
        dir,
        path,
        track_id,
    }
}

impl Fixture {
    fn propose_rename(&mut self, name: &str) -> String {
        let data = run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id, "autoMerge": false,
                "ops": [{ "kind": "setTrackName", "trackId": self.track_id, "name": name }]
            }),
        );
        data["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("proposalId missing: {data}"))
            .to_owned()
    }

    fn reopen(&mut self) {
        self.domain = Domain::new();
        let _ = run_tool(
            &mut self.domain,
            "yeban_open_project",
            json!({ "path": self.path.to_string_lossy() }),
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn reject_unsaved_pending_archive_persists_reason_across_reopen() {
    let mut fx = fixture("reject-unsaved");
    let proposal_id = fx.propose_rename("Arch Track");
    let rejected = run_tool(
        &mut fx.domain,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "archive reason XYZ" }),
    );
    assert_eq!(rejected["rejected"], json!(true), "{rejected}");
    assert_eq!(rejected["archived"], json!(true), "{rejected}");
    assert_eq!(
        rejected["persisted"],
        json!(false),
        "archive record is only in memory until saved: {rejected}"
    );
    assert_eq!(
        rejected["nextStep"]["tool"],
        json!("yeban_save_project"),
        "{rejected}"
    );
    let listed = run_tool(&mut fx.domain, "yeban_list_proposals", json!({}));
    assert_eq!(listed["openCount"], json!(0), "{listed}");
    assert_eq!(listed["totalCount"], json!(1), "{listed}");
    assert_eq!(listed["persisted"], json!(false), "{listed}");
    assert!(
        listed["note"]
            .as_str()
            .is_some_and(|note| note.contains("yeban_save_project")),
        "list note must point at save for the unsaved archive: {listed}"
    );
    let query = run_tool(&mut fx.domain, "yeban_query_project", json!({}));
    assert_eq!(query["dirty"], json!(true), "{query}");
    assert_eq!(query["pendingProposals"]["count"], json!(0), "{query}");
    assert_eq!(
        query["pendingProposals"]["persisted"],
        json!(false),
        "{query}"
    );
    assert!(
        query["pendingProposals"]["note"]
            .as_str()
            .is_some_and(|note| note.contains("yeban_save_project")),
        "pending note must disclose the unsaved archive: {query}"
    );

    let saved = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    assert_eq!(saved["saved"], json!(true), "{saved}");
    assert_eq!(saved["skipped"], json!(false), "{saved}");
    let listed = run_tool(&mut fx.domain, "yeban_list_proposals", json!({}));
    assert_eq!(listed["totalCount"], json!(1), "{listed}");
    assert_eq!(listed["persisted"], json!(true), "{listed}");

    fx.reopen();
    let reopened = run_tool(&mut fx.domain, "yeban_list_proposals", json!({}));
    assert_eq!(reopened["openCount"], json!(0), "{reopened}");
    assert_eq!(
        reopened["totalCount"],
        json!(1),
        "rejected archive record must survive reopen: {reopened}"
    );
    assert_eq!(reopened["persisted"], json!(true), "{reopened}");
    let again = run_tool(
        &mut fx.domain,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "another reason" }),
    );
    assert_eq!(again["alreadyRejected"], json!(true), "{again}");
    assert_eq!(again["proposal"]["status"], json!("rejected"), "{again}");
    assert_eq!(
        again["proposal"]["resolution"],
        json!("archive reason XYZ"),
        "reject reason must survive reopen: {again}"
    );
    assert_eq!(again["persisted"], json!(true), "{again}");
}

#[test]
fn reject_saved_pending_archive_is_written_and_not_lost_on_reopen() {
    let mut fx = fixture("reject-saved");
    let proposal_id = fx.propose_rename("Saved Then Rejected");
    let saved_open = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    assert_eq!(saved_open["saved"], json!(true), "{saved_open}");
    let rejected = run_tool(
        &mut fx.domain,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "rejected after save" }),
    );
    assert_eq!(rejected["persisted"], json!(false), "{rejected}");
    let saved = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    assert_eq!(saved["saved"], json!(true), "{saved}");
    assert_eq!(saved["skipped"], json!(false), "{saved}");
    let listed = run_tool(&mut fx.domain, "yeban_list_proposals", json!({}));
    assert_eq!(listed["openCount"], json!(0), "{listed}");
    assert_eq!(listed["totalCount"], json!(1), "{listed}");
    assert_eq!(listed["persisted"], json!(true), "{listed}");

    fx.reopen();
    let reopened = run_tool(&mut fx.domain, "yeban_list_proposals", json!({}));
    assert_eq!(reopened["openCount"], json!(0), "{reopened}");
    assert_eq!(reopened["totalCount"], json!(1), "{reopened}");
    let again = run_tool(
        &mut fx.domain,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "ignored" }),
    );
    assert_eq!(again["alreadyRejected"], json!(true), "{again}");
    assert_eq!(
        again["proposal"]["resolution"],
        json!("rejected after save"),
        "{again}"
    );
}

#[test]
fn merge_archive_persists_and_survives_reopen() {
    let mut fx = fixture("merge");
    let proposal_id = fx.propose_rename("Merged Track");
    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "merge archive message" }),
    );
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert_eq!(
        merged["persisted"],
        json!(false),
        "merge archive record still needs saving: {merged}"
    );
    let listed = run_tool(&mut fx.domain, "yeban_list_proposals", json!({}));
    assert_eq!(listed["openCount"], json!(0), "{listed}");
    assert_eq!(listed["totalCount"], json!(1), "{listed}");
    assert_eq!(listed["persisted"], json!(false), "{listed}");

    let saved = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    assert_eq!(saved["saved"], json!(true), "{saved}");
    assert_eq!(saved["skipped"], json!(false), "{saved}");
    let listed = run_tool(&mut fx.domain, "yeban_list_proposals", json!({}));
    assert_eq!(listed["persisted"], json!(true), "{listed}");

    fx.reopen();
    let reopened = run_tool(&mut fx.domain, "yeban_list_proposals", json!({}));
    assert_eq!(reopened["openCount"], json!(0), "{reopened}");
    assert_eq!(
        reopened["totalCount"],
        json!(1),
        "merged archive record must survive reopen: {reopened}"
    );
    assert_eq!(reopened["persisted"], json!(true), "{reopened}");
    let again = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(again["alreadyMerged"], json!(true), "{again}");
    assert_eq!(again["proposal"]["status"], json!("merged"), "{again}");
    assert_eq!(
        again["proposal"]["resolution"],
        json!("merge archive message"),
        "{again}"
    );
    assert_eq!(again["persisted"], json!(true), "{again}");
    let reject = domain::execute(
        &mut fx.domain,
        &call(
            "yeban_reject_proposal",
            json!({ "proposalId": proposal_id, "reason": "late reject" }),
        ),
    )
    .expect("execute reject");
    assert_eq!(reject["status"], json!("error"), "{reject}");
    assert_eq!(
        reject["error"]["data"]["reason"],
        json!("proposalAlreadyMerged"),
        "{reject}"
    );
}

#[test]
fn discard_close_discloses_unsaved_archive_loss() {
    let mut fx = fixture("archive-discard-close");
    let proposal_id = fx.propose_rename("Discard Archive");
    let rejected = run_tool(
        &mut fx.domain,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "discard me" }),
    );
    assert_eq!(rejected["persisted"], json!(false), "{rejected}");
    let closed = run_tool(
        &mut fx.domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    assert_eq!(closed["discardedUnsavedEdits"], json!(true), "{closed}");
    assert!(
        closed["warning"]
            .as_str()
            .is_some_and(|warning| warning.contains("提案归档")),
        "close must disclose unsaved archive loss: {closed}"
    );
    fx.reopen();
    let reopened = run_tool(&mut fx.domain, "yeban_list_proposals", json!({}));
    assert_eq!(reopened["openCount"], json!(0), "{reopened}");
    assert_eq!(reopened["totalCount"], json!(0), "{reopened}");
    assert_eq!(reopened["persisted"], json!(true), "{reopened}");
}
