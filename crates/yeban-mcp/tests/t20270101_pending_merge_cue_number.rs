//! T-FIX-2021236 (ISS-MYCAGWBQ-0AF308): a pending proposal merge must not
//! bypass placement-cue number uniqueness. If the mainline (or an earlier
//! merged proposal) takes the proposal's target cue number after the
//! proposal was created, disclosure must report conflict=true, merge dryRun
//! must not be clean, and the merge itself must reject loudly with
//! duplicatePlacementCueNumber instead of silently creating duplicate cue
//! numbers that wedge later name-only cue edits. A same-proposal number
//! swap stays legal, and freeing the number lets the same proposal merge.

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
        "yeban-pending-cue-number-{tag}-{}-{}",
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
    p1: String,
    p2: String,
}

fn add_placement(domain: &mut Domain, track_id: &str, name: &str, start: u64, pitch: u8) -> String {
    let created = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": name,
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": pitch, "startTick": 0, "durationTicks": 480, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": start, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let project = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    )["project"]
        .clone();
    project["tracks"][track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find_map(|(pid, placement)| (placement["clip_id"] == json!(clip_id)).then(|| pid.clone()))
        .expect("new placement id")
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = scratch_dir(tag);
        let path = dir.join("proj.yeban");
        let mut domain = Domain::new();
        let _ = run_tool(
            &mut domain,
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
        );
        let project = run_tool(
            &mut domain,
            "yeban_query_project",
            json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 50 }),
        )["project"]
            .clone();
        let master = project["master_bus_track_id"].as_str().expect("master");
        let track_id = project["tracks"]
            .as_object()
            .expect("tracks")
            .keys()
            .find(|id| id.as_str() != master)
            .cloned()
            .expect("track");
        let p1 = add_placement(&mut domain, &track_id, "Cue Clip 1", 5000, 60);
        let p2 = add_placement(&mut domain, &track_id, "Cue Clip 2", 6000, 61);
        Self {
            domain,
            dir,
            track_id,
            p1,
            p2,
        }
    }

    fn cue_op(&self, placement_id: &str, name: &str, number: &str) -> Value {
        json!({
            "kind": "setPlacementCue",
            "trackId": self.track_id,
            "placementId": placement_id,
            "name": name,
            "number": number,
            "overwrite": true
        })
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

    fn cue_number(&self, placement_id: &str) -> Option<String> {
        let id: yeban_model::EntityId = placement_id.parse().expect("placement id");
        self.domain
            .active_project()
            .expect("active")
            .placement_cues
            .get(&id)
            .map(|cue| cue.number.clone())
    }

    fn assert_merge_rejected_duplicate(&mut self, proposal_id: &str) {
        let entry = self.listed(proposal_id);
        assert_eq!(
            entry["conflict"],
            json!(true),
            "pending disclosure must report the duplicate cue number conflict: {entry}"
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
            json!("duplicatePlacementCueNumber"),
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
            "merge must reject instead of duplicating the cue number: {merged}"
        );
        assert_eq!(
            merged["error"]["data"]["reason"],
            json!("duplicatePlacementCueNumber"),
            "merge reason: {merged}"
        );
        assert!(
            merged["error"]["data"]["placementId"].is_string(),
            "merge names the introduced placement: {merged}"
        );
        assert!(
            merged["error"]["data"]["conflictingPlacementId"].is_string(),
            "merge names the conflicting placement: {merged}"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn pending_cue_renumber_merge_rejects_duplicate_number() {
    let mut fx = Fixture::new("renumber");
    let p1 = fx.p1.clone();
    let p2 = fx.p2.clone();
    fx.edit(
        true,
        vec![fx.cue_op(&p1, "Alpha", "Q1"), fx.cue_op(&p2, "Beta", "Q2")],
    );

    // Pending proposal renumbers p1 Q1 -> Q7; mainline then takes q7
    // (trim + case-insensitive same key) on p2.
    let proposal_id = fx.propose(vec![fx.cue_op(&p1, "Alpha", "Q7")]);
    fx.edit(true, vec![fx.cue_op(&p2, "Beta", " q7 ")]);

    fx.assert_merge_rejected_duplicate(&proposal_id);
    assert_eq!(fx.cue_number(&p1).as_deref(), Some("Q1"));
    assert_eq!(fx.cue_number(&p2).as_deref(), Some(" q7 "));

    // Name-only cue edits are not wedged by a silent duplicate. Restore
    // the authored name afterwards so the proposal old-cue snapshot
    // matches again for the freeing merge below.
    fx.edit(true, vec![fx.cue_op(&p1, "Alpha Renamed", "Q1")]);
    fx.edit(true, vec![fx.cue_op(&p1, "Alpha", "Q1")]);

    // Once the mainline frees the number, the same proposal merges cleanly:
    // the check judges the merge final state, not a stale snapshot.
    fx.edit(true, vec![fx.cue_op(&p2, "Beta", "Q8")]);
    let entry = fx.listed(&proposal_id);
    assert_eq!(entry["conflict"], json!(false), "freed number: {entry}");
    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(merged["merged"], json!(true), "merge after free: {merged}");
    assert_eq!(fx.cue_number(&p1).as_deref(), Some("Q7"));
    assert_eq!(fx.cue_number(&p2).as_deref(), Some("Q8"));
}

#[test]
fn second_pending_cue_proposal_merge_rejects_duplicate_number() {
    let mut fx = Fixture::new("two-pending");
    let p1 = fx.p1.clone();
    let p2 = fx.p2.clone();

    // Two pending proposals each create Q5 on a different placement; each
    // creation validates against the mainline only, so both are accepted.
    let first = fx.propose(vec![fx.cue_op(&p1, "Alpha", "Q5")]);
    let second = fx.propose(vec![fx.cue_op(&p2, "Beta", "Q5")]);

    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": first }),
    );
    assert_eq!(merged["merged"], json!(true), "first merge: {merged}");
    assert_eq!(fx.cue_number(&p1).as_deref(), Some("Q5"));

    fx.assert_merge_rejected_duplicate(&second);
    assert_eq!(fx.cue_number(&p2), None);
}

#[test]
fn pending_cue_number_swap_merge_stays_legal() {
    let mut fx = Fixture::new("swap");
    let p1 = fx.p1.clone();
    let p2 = fx.p2.clone();
    fx.edit(
        true,
        vec![fx.cue_op(&p1, "Alpha", "Q1"), fx.cue_op(&p2, "Beta", "Q2")],
    );

    // Final state of the swap has no duplicates, so merge must succeed even
    // though each renumber targets a number held at proposal creation time.
    let proposal_id = fx.propose(vec![
        fx.cue_op(&p1, "Alpha", "Q2"),
        fx.cue_op(&p2, "Beta", "Q1"),
    ]);
    let entry = fx.listed(&proposal_id);
    assert_eq!(entry["conflict"], json!(false), "swap listed: {entry}");
    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(merged["merged"], json!(true), "swap merge: {merged}");
    assert_eq!(fx.cue_number(&p1).as_deref(), Some("Q2"));
    assert_eq!(fx.cue_number(&p2).as_deref(), Some("Q1"));
}
