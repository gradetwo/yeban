//! Regression tests (T-FIX-2020710 / ISS-MYADKQAL-4169B5): after a
//! saved proposal is merged/rejected in memory only (not yet saved),
//! query/list/close disclosures must not claim `persisted: true` or
//! "no pending proposals" while the file on disk still holds the
//! proposal open. They must disclose `persisted: false`, the on-disk
//! recoverable count/ids, and that reopening restores them; the close
//! recoverable count must match the actual reopen. After saving, all
//! surfaces are consistent again (no resurrection).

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
    clip_id: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "yeban-pending-persisted-{tag}-{}-{}",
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
    Fixture {
        domain,
        dir,
        path,
        track_id,
        clip_id,
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn tool(&mut self, name: &str, args: Value) -> Value {
        run_tool(&mut self.domain, name, args)
    }

    /// Create a proposal and save it, so the file on disk holds it open.
    fn saved_proposal(&mut self) -> String {
        let data = self.tool(
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id, "clipId": self.clip_id,
                "autoMerge": false,
                "ops": [{ "kind": "setClipName", "clipId": self.clip_id,
                          "name": "PendingName" }]
            }),
        );
        let proposal_id = data["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("proposalId missing: {data}"))
            .to_owned();
        let _ = self.tool("yeban_save_project", json!({}));
        let query = self.tool(
            "yeban_query_project",
            json!({ "fields": ["pendingProposals"] }),
        );
        assert_eq!(query["pendingProposals"]["count"], json!(1), "{query}");
        assert_eq!(
            query["pendingProposals"]["persisted"],
            json!(true),
            "saved proposal must read persisted: {query}"
        );
        proposal_id
    }

    fn resolve(&mut self, action: &str, proposal_id: &str) {
        let tool = if action == "merge" {
            "yeban_merge_proposal"
        } else {
            "yeban_reject_proposal"
        };
        let args = if action == "merge" {
            json!({ "proposalId": proposal_id })
        } else {
            json!({ "proposalId": proposal_id, "reason": "regression" })
        };
        let _ = self.tool(tool, args);
    }

    /// Query (explicit + sparse) and list must disclose the unsaved
    /// merge/reject truthfully while disk still holds the proposal.
    fn assert_unsaved_disclosure(&mut self, proposal_id: &str) {
        for args in [
            json!({ "fields": ["pendingProposals"] }),
            json!({ "fields": ["tracks"], "limit": 10 }),
        ] {
            let query = self.tool("yeban_query_project", args);
            assert_eq!(query["dirty"], json!(true), "{query}");
            let pending = &query["pendingProposals"];
            assert_eq!(pending["count"], json!(0), "{query}");
            assert_eq!(
                pending["persisted"],
                json!(false),
                "unsaved merge/reject must not claim persisted: {query}"
            );
            assert_eq!(pending["restoredPendingCount"], json!(1), "{query}");
            assert_eq!(
                pending["restoredProposalIds"],
                json!([proposal_id]),
                "{query}"
            );
            let note = pending["note"].as_str().expect("note");
            assert_ne!(note, "当前没有未合并提案。", "{query}");
            assert!(
                note.contains("重开"),
                "note must say reopen restores: {note}"
            );
        }
        let list = self.tool("yeban_list_proposals", json!({}));
        assert_eq!(list["openCount"], json!(0), "{list}");
        assert_eq!(
            list["persisted"],
            json!(false),
            "list must not imply the empty set is persisted: {list}"
        );
        assert_eq!(list["restoredPendingCount"], json!(1), "{list}");
        assert_eq!(list["restoredProposalIds"], json!([proposal_id]), "{list}");
        let note = list["note"].as_str().expect("note");
        assert!(
            note.contains("重开"),
            "list note must say reopen restores: {note}"
        );
    }
}

fn unsaved_scenario(action: &str) {
    let mut fx = fixture(&format!("{action}-unsaved"));
    let proposal_id = fx.saved_proposal();
    fx.resolve(action, &proposal_id);
    fx.assert_unsaved_disclosure(&proposal_id);

    // Discard-close: recoverable count/ids must match the reopen.
    let closed = fx.tool("yeban_close_project", json!({ "saveFirst": false }));
    let pending = &closed["pendingProposals"];
    assert_eq!(pending["count"], json!(0), "{closed}");
    assert_eq!(
        pending["persisted"],
        json!(false),
        "close pending block must not claim persisted: {closed}"
    );
    assert_eq!(pending["restoredPendingCount"], json!(1), "{closed}");
    assert_eq!(
        pending["restoredProposalIds"],
        json!([proposal_id]),
        "{closed}"
    );
    let note = pending["note"].as_str().expect("note");
    assert!(
        note.contains("重开"),
        "close note must say reopen restores: {note}"
    );
    assert_eq!(closed["discardedPendingCount"], json!(0), "{closed}");
    assert_eq!(closed["preservedPendingCount"], json!(0), "{closed}");
    assert_eq!(closed["restoredPendingCount"], json!(1), "{closed}");
    assert_eq!(
        closed["restoredProposalIds"],
        json!([proposal_id]),
        "{closed}"
    );

    // Reopen in a fresh domain: exactly the disclosed proposal returns.
    let mut domain = Domain::new();
    let reopened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": fx.path.to_string_lossy() }),
    );
    assert_eq!(
        reopened["pendingProposals"]["count"],
        json!(1),
        "{reopened}"
    );
    assert_eq!(
        reopened["pendingProposals"]["proposalIds"],
        json!([proposal_id]),
        "{reopened}"
    );
    assert_eq!(
        reopened["pendingProposals"]["persisted"],
        json!(true),
        "{reopened}"
    );
    let list = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_eq!(list["openCount"], json!(1), "{list}");
}

#[test]
fn merge_unsaved_query_list_close_reopen_disclose_restored() {
    unsaved_scenario("merge");
}

#[test]
fn reject_unsaved_query_list_close_reopen_disclose_restored() {
    unsaved_scenario("reject");
}

#[test]
fn merge_and_reject_after_save_are_consistent() {
    for action in ["merge", "reject"] {
        let mut fx = fixture(&format!("{action}-saved"));
        let proposal_id = fx.saved_proposal();
        fx.resolve(action, &proposal_id);
        let _ = fx.tool("yeban_save_project", json!({}));

        let query = fx.tool(
            "yeban_query_project",
            json!({ "fields": ["pendingProposals"] }),
        );
        let pending = &query["pendingProposals"];
        assert_eq!(pending["count"], json!(0), "{action}: {query}");
        assert_eq!(pending["persisted"], json!(true), "{action}: {query}");
        assert_eq!(
            pending["restoredPendingCount"],
            json!(0),
            "{action}: {query}"
        );
        assert_eq!(
            pending["restoredProposalIds"],
            json!([]),
            "{action}: {query}"
        );
        assert_eq!(
            pending["note"],
            json!("当前没有未合并提案。"),
            "{action}: {query}"
        );

        let list = fx.tool("yeban_list_proposals", json!({}));
        assert_eq!(list["openCount"], json!(0), "{action}: {list}");
        assert_eq!(list["persisted"], json!(true), "{action}: {list}");
        assert_eq!(list["restoredPendingCount"], json!(0), "{action}: {list}");

        let closed = fx.tool("yeban_close_project", json!({ "saveFirst": false }));
        assert_eq!(
            closed["restoredPendingCount"],
            json!(0),
            "{action}: {closed}"
        );
        assert_eq!(
            closed["restoredProposalIds"],
            json!([]),
            "{action}: {closed}"
        );
        assert_eq!(
            closed["pendingProposals"]["persisted"],
            json!(true),
            "{action}: {closed}"
        );

        let mut domain = Domain::new();
        let reopened = run_tool(
            &mut domain,
            "yeban_open_project",
            json!({ "path": fx.path.to_string_lossy() }),
        );
        assert_eq!(
            reopened["pendingProposals"]["count"],
            json!(0),
            "{action}: saved {action} must not resurrect: {reopened}"
        );
        let list = run_tool(&mut domain, "yeban_list_proposals", json!({}));
        assert_eq!(list["openCount"], json!(0), "{action}: {list}");
    }
}
