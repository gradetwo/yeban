//! T-FIX-2021344 (ISS-MYCETT62-559B26): a pending proposal must not bypass
//! the duplicateTrackName guard at merge time. If the mainline takes the
//! proposal's target track name after the proposal was created, disclosure
//! must report conflict=true, merge dryRun must not be clean, and the merge
//! itself must reject loudly instead of creating duplicate track names.
//! Covers both the rename face and the addTrack face, plus recovery once
//! the mainline name is freed and a same-proposal name swap staying legal.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::EntityId;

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

fn scratch_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban_pending_dup_track_{tag}_{}_{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ))
}

struct Fixture {
    domain: Domain,
    path: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let path = scratch_path(tag);
        let mut domain = Domain::new();
        let _ = run_tool(
            &mut domain,
            "yeban_open_project",
            json!({
                "path": path.to_string_lossy(),
                "create": true,
                "seed": { "trackCount": 0 }
            }),
        );
        Self { domain, path }
    }

    fn edit(&mut self, auto_merge: bool, ops: Vec<Value>) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({ "autoMerge": auto_merge, "ops": ops }),
        )
    }

    fn propose(&mut self, ops: Vec<Value>) -> String {
        let data = self.edit(false, ops);
        data["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("proposalId missing: {data}"))
            .to_owned()
    }

    fn listed(&mut self, proposal_id: &str) -> Value {
        let listed = run_tool(&mut self.domain, "yeban_list_proposals", json!({}));
        listed["proposals"]
            .as_array()
            .expect("proposals")
            .iter()
            .find(|entry| entry["proposalId"].as_str() == Some(proposal_id))
            .unwrap_or_else(|| panic!("proposal {proposal_id} not listed: {listed}"))
            .clone()
    }

    fn track_names(&mut self) -> Vec<String> {
        let query = run_tool(
            &mut self.domain,
            "yeban_query_project",
            json!({ "fields": ["tracks"], "limit": 1000 }),
        );
        let mut names: Vec<String> = query["project"]["tracks"]
            .as_object()
            .expect("tracks")
            .values()
            .filter_map(|track| track["name"].as_str().map(str::to_owned))
            .collect();
        names.sort();
        names
    }

    fn assert_merge_rejected_duplicate(&mut self, proposal_id: &str, name: &str) {
        let entry = self.listed(proposal_id);
        assert_eq!(
            entry["conflict"],
            json!(true),
            "pending disclosure must report the duplicate-name conflict: {entry}"
        );
        let dry = run_result(
            &mut self.domain,
            "yeban_merge_proposal",
            json!({ "proposalId": proposal_id, "dryRun": true }),
        );
        assert_eq!(
            dry["status"],
            json!("error"),
            "merge dryRun not clean: {dry}"
        );
        assert_eq!(
            dry["error"]["data"]["reason"],
            json!("duplicateTrackName"),
            "dryRun reason: {dry}"
        );
        let merged = run_result(
            &mut self.domain,
            "yeban_merge_proposal",
            json!({ "proposalId": proposal_id }),
        );
        assert_eq!(
            merged["status"],
            json!("error"),
            "merge must reject instead of duplicating `{name}`: {merged}"
        );
        assert_eq!(
            merged["error"]["data"]["reason"],
            json!("duplicateTrackName"),
            "merge reason: {merged}"
        );
        assert_eq!(
            merged["error"]["data"]["name"],
            json!(name),
            "merge names the colliding track name: {merged}"
        );
        let names = self.track_names();
        assert_eq!(
            names.iter().filter(|n| n.as_str() == name).count(),
            1,
            "exactly one track named `{name}` after rejected merge: {names:?}"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn add_track(id: &str, name: &str) -> Value {
    json!({ "kind": "addTrack", "trackId": id, "name": name, "trackKind": "Midi" })
}

fn rename(id: &str, name: &str) -> Value {
    json!({ "kind": "setTrackName", "trackId": id, "name": name })
}

#[test]
fn pending_rename_merge_rejects_duplicate_track_name() {
    let mut fx = Fixture::new("rename");
    let a = EntityId::new().to_canonical_string();
    let b = EntityId::new().to_canonical_string();
    fx.edit(true, vec![add_track(&a, "Alpha"), add_track(&b, "Beta")]);

    // Pending proposal renames Beta -> Cname; mainline then takes Cname.
    let proposal_id = fx.propose(vec![rename(&b, "Cname")]);
    fx.edit(true, vec![rename(&a, "Cname")]);

    fx.assert_merge_rejected_duplicate(&proposal_id, "Cname");
    assert!(fx.track_names().contains(&"Beta".to_owned()));

    // Once the mainline frees the name, the same proposal merges cleanly:
    // the check judges the merge final state, not a stale snapshot.
    fx.edit(true, vec![rename(&a, "Alpha")]);
    let entry = fx.listed(&proposal_id);
    assert_eq!(entry["conflict"], json!(false), "freed name: {entry}");
    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(merged["merged"], json!(true), "merge after free: {merged}");
    let names = fx.track_names();
    assert!(names.contains(&"Cname".to_owned()), "{names:?}");
    assert!(!names.contains(&"Beta".to_owned()), "{names:?}");
}

#[test]
fn pending_add_track_merge_rejects_duplicate_track_name() {
    let mut fx = Fixture::new("add");
    let mainline = EntityId::new().to_canonical_string();
    let pending = EntityId::new().to_canonical_string();
    fx.edit(true, vec![add_track(&mainline, "Main")]);

    let proposal_id = fx.propose(vec![add_track(&pending, "PendTrack")]);
    fx.edit(
        true,
        vec![add_track(
            &EntityId::new().to_canonical_string(),
            "PendTrack",
        )],
    );

    fx.assert_merge_rejected_duplicate(&proposal_id, "PendTrack");
}

#[test]
fn pending_name_swap_merge_stays_legal() {
    let mut fx = Fixture::new("swap");
    let a = EntityId::new().to_canonical_string();
    let b = EntityId::new().to_canonical_string();
    fx.edit(true, vec![add_track(&a, "Alpha"), add_track(&b, "Beta")]);

    // Final state of the swap has no duplicates, so merge must succeed even
    // though each rename targets a name held at proposal creation time.
    let proposal_id = fx.propose(vec![rename(&a, "Beta"), rename(&b, "Alpha")]);
    let entry = fx.listed(&proposal_id);
    assert_eq!(entry["conflict"], json!(false), "swap listed: {entry}");
    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(merged["merged"], json!(true), "swap merge: {merged}");
    let names = fx.track_names();
    assert_eq!(
        names.iter().filter(|n| n.as_str() == "Alpha").count(),
        1,
        "{names:?}"
    );
    assert_eq!(
        names.iter().filter(|n| n.as_str() == "Beta").count(),
        1,
        "{names:?}"
    );
}
