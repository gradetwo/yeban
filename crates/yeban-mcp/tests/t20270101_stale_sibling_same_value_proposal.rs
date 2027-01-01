//! Regression tests (T-FIX-2021120, ISS-MYC4RLK6-9E359E): a stale sibling
//! same-value proposal must not false-succeed after the first sibling moved
//! mainline to the opposite value. `list_proposals` must report the conflict,
//! dry-run merge must refuse loudly, and the real merge must refuse without
//! an empty merge commit / dead undo step. Mute and solo, both directions.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-stale-sibling-{tag}-{}-{}",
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

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    track_id: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 2 } }),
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
    let mut tracks: Vec<String> = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    assert_eq!(tracks.len(), 2, "seed must create two tracks: {query}");
    Fixture {
        domain,
        dir,
        track_id: tracks[0].clone(),
    }
}

impl Fixture {
    fn propose(&mut self, kind: &str, value: bool) -> String {
        let data = run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id,
                "autoMerge": false,
                "ops": [{ "kind": kind, "trackId": self.track_id, "value": value }],
            }),
        );
        data["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("proposalId missing: {data}"))
            .to_owned()
    }

    fn set_mainline(&mut self, kind: &str, value: bool) {
        let _ = run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id,
                "autoMerge": true,
                "ops": [{ "kind": kind, "trackId": self.track_id, "value": value }],
            }),
        );
    }

    fn flag(&mut self, field: &str) -> Value {
        let query = run_tool(
            &mut self.domain,
            "yeban_query_project",
            json!({ "fields": ["tracks"], "limit": 100 }),
        );
        query["project"]["tracks"][&self.track_id][field].clone()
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
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// One direction: base = `initial`; p1 flips it, p2 restates `initial`
/// (same-value at creation). Merge p1, then p2 must conflict loudly.
fn stale_sibling_conflicts(tag: &str, kind: &str, field: &str, initial: bool) {
    let mut fx = fixture(tag);
    if initial {
        fx.set_mainline(kind, true);
    }
    assert_eq!(fx.flag(field), json!(initial), "{tag} base flag");
    let p1 = fx.propose(kind, !initial);
    let p2 = fx.propose(kind, initial);

    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": p1 }),
    );
    assert_eq!(merged["merged"], json!(true), "{tag} p1 merge: {merged}");
    assert_eq!(merged["appliedOps"], json!(1), "{tag} p1 appliedOps");
    assert_eq!(fx.flag(field), json!(!initial), "{tag} after p1");

    // list_proposals must disclose the stale sibling as conflicted.
    let entry = fx.listed(&p2);
    assert_eq!(
        entry["baseCommitMoved"],
        json!(true),
        "{tag} listed: {entry}"
    );
    assert_eq!(
        entry["conflict"],
        json!(true),
        "{tag} stale same-value sibling must list conflict=true: {entry}"
    );

    // Dry-run must refuse loudly, not claim wouldApply/wouldChangeState.
    let dry = run_result(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": p2, "dryRun": true }),
    );
    assert_ne!(
        dry["status"],
        json!("success"),
        "{tag} dryRun of stale sibling must not succeed: {dry}"
    );

    // Real merge must refuse: no merged:true/appliedOps:0 false success,
    // no empty commit, proposal stays pending, flag keeps p1's value.
    let refused = run_result(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": p2 }),
    );
    assert_ne!(
        refused["status"],
        json!("success"),
        "{tag} stale sibling merge must refuse, not false-succeed: {refused}"
    );
    assert_eq!(
        fx.flag(field),
        json!(!initial),
        "{tag} flag after refused merge"
    );
    let entry = fx.listed(&p2);
    assert_eq!(
        entry["status"],
        json!("open"),
        "{tag} p2 stays open: {entry}"
    );

    // Undo must consume p1's real step (no dead empty step in between):
    // one undo restores the initial value.
    let undone = run_tool(&mut fx.domain, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(undone["undone"], json!(true), "{tag} undo: {undone}");
    assert_eq!(
        fx.flag(field),
        json!(initial),
        "{tag} single undo must revert p1 (no empty merge step): {undone}"
    );
}

#[test]
fn stale_sibling_same_value_mute_conflicts_both_directions() {
    stale_sibling_conflicts("mute-false", "setTrackMute", "mute", false);
    stale_sibling_conflicts("mute-true", "setTrackMute", "mute", true);
}

#[test]
fn stale_sibling_same_value_solo_conflicts_both_directions() {
    stale_sibling_conflicts("solo-false", "setTrackSolo", "solo", false);
    stale_sibling_conflicts("solo-true", "setTrackSolo", "solo", true);
}
