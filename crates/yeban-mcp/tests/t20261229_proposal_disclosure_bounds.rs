//! Regression tests (T-FIX-2020276): pending-proposal disclosure must be
//! bounded and truthful. Open proposals are capped, creation/merge/reject
//! receipts disclose the pending set, the pendingProposals note never claims
//! a save persisted the segment when no save happened, and merging one
//! proposal explicitly reports sibling proposals left open (incl. conflicts).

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
        "yeban-proposal-disclosure-{tag}-{}-{}",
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
    clip_id: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = scratch_dir(tag);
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
        track_id,
        clip_id,
    }
}

impl Fixture {
    fn propose_rename(&mut self, name: &str) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id, "clipId": self.clip_id,
                "autoMerge": false,
                "ops": [{ "kind": "setClipName", "clipId": self.clip_id, "name": name }]
            }),
        )
    }
    fn proposal_id(data: &Value) -> String {
        data["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("proposalId missing: {data}"))
            .to_owned()
    }
}

#[test]
fn create_receipt_discloses_pending_and_note_never_claims_unsaved_persistence() {
    let mut fx = fixture("note");
    let first = fx.propose_rename("Alpha");
    let first_id = Fixture::proposal_id(&first);
    assert_eq!(first["pendingProposals"]["count"], json!(1), "{first}");
    let second = fx.propose_rename("Beta");
    let second_id = Fixture::proposal_id(&second);
    assert_eq!(second["pendingProposals"]["count"], json!(2), "{second}");
    let ids = second["pendingProposals"]["proposalIds"]
        .as_array()
        .expect("ids");
    assert!(ids.iter().any(|id| id == &json!(first_id)), "{second}");
    assert!(ids.iter().any(|id| id == &json!(second_id)), "{second}");

    // Read-only query before any save: note must not claim persistence.
    let query = run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"], "limit": 10 }),
    );
    let pending = &query["pendingProposals"];
    assert_eq!(pending["count"], json!(2), "{query}");
    assert_eq!(pending["persisted"], json!(false), "{query}");
    let note = pending["note"].as_str().expect("note");
    assert!(
        !note.contains("已持久化"),
        "false persistence claim: {note}"
    );

    // Save writes the segment: receipt may claim it, query now persisted.
    let saved = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    assert_eq!(saved["saved"], json!(true), "{saved}");
    assert_eq!(
        saved["pendingProposals"]["persisted"],
        json!(true),
        "{saved}"
    );
    let query = run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"], "limit": 10 }),
    );
    assert_eq!(
        query["pendingProposals"]["persisted"],
        json!(true),
        "{query}"
    );

    // Skipped save writes nothing: note must not claim this save persisted.
    let skipped = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    assert_eq!(skipped["skipped"], json!(true), "{skipped}");
    let note = skipped["pendingProposals"]["note"].as_str().expect("note");
    assert!(
        !note.contains("本次保存已持久化"),
        "skipped save false claim: {note}"
    );
    assert_eq!(
        skipped["pendingProposals"]["persisted"],
        json!(true),
        "{skipped}"
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn merge_receipt_discloses_remaining_siblings_and_conflict() {
    let mut fx = fixture("sibling");
    let alpha = Fixture::proposal_id(&fx.propose_rename("Alpha"));
    let beta = Fixture::proposal_id(&fx.propose_rename("Beta"));
    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": alpha }),
    );
    let remaining = &merged["remainingPendingProposals"];
    assert_eq!(remaining["count"], json!(1), "{merged}");
    let siblings = remaining["proposals"].as_array().expect("siblings");
    assert_eq!(siblings.len(), 1, "{merged}");
    assert_eq!(siblings[0]["proposalId"], json!(beta), "{merged}");
    assert_eq!(siblings[0]["status"], json!("open"), "{merged}");
    assert_eq!(siblings[0]["conflict"], json!(true), "{merged}");
    let warnings = merged["warnings"].as_array().expect("warnings");
    assert!(
        warnings
            .iter()
            .any(|w| w["code"] == json!("siblingProposalConflict")),
        "merge must warn about conflicted sibling: {merged}"
    );

    // Reject receipt discloses the now-empty pending set.
    let rejected = run_tool(
        &mut fx.domain,
        "yeban_reject_proposal",
        json!({ "proposalId": beta, "reason": "superseded" }),
    );
    assert_eq!(
        rejected["remainingPendingProposals"]["count"],
        json!(0),
        "{rejected}"
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn open_proposals_are_bounded_and_id_disclosure_is_capped() {
    let mut fx = fixture("bound");
    for index in 0..64 {
        let _ = fx.propose_rename(&format!("Name{index}"));
    }
    let query = run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"], "limit": 10 }),
    );
    let pending = &query["pendingProposals"];
    assert_eq!(pending["count"], json!(64), "{query}");
    assert_eq!(
        pending["proposalIds"].as_array().expect("ids").len(),
        32,
        "id disclosure must be capped: {query}"
    );
    assert_eq!(pending["proposalIdsTruncated"], json!(true), "{query}");
    assert_eq!(pending["limit"], json!(32), "{query}");

    let over = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id, "clipId": fx.clip_id, "autoMerge": false,
            "ops": [{ "kind": "setClipName", "clipId": fx.clip_id, "name": "OneTooMany" }]
        }),
    );
    assert_eq!(over["status"], json!("error"), "{over}");
    let text = over.to_string();
    assert!(text.contains("tooManyOpenProposals"), "{over}");
    let listed = run_tool(&mut fx.domain, "yeban_list_proposals", json!({}));
    assert_eq!(listed["openCount"], json!(64), "{listed}");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn pending_limit_matches_actual_id_cap_on_all_surfaces() {
    // T-FIX-2021316 (ISS-MYCCL3U0-6C241F): `limit` is the disclosure cap for
    // the returned id/entry list, not the 64-open-proposal admission cap.
    let mut fx = fixture("limit-cap");
    for index in 0..33 {
        let _ = fx.propose_rename(&format!("At33Name{index}"));
    }
    let explicit33 = run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"], "limit": 10 }),
    );
    let pending = &explicit33["pendingProposals"];
    assert_eq!(pending["count"], json!(33), "{explicit33}");
    assert_eq!(pending["limit"], json!(32), "{explicit33}");
    assert_eq!(
        pending["proposalIds"].as_array().expect("ids").len(),
        32,
        "{explicit33}"
    );
    assert_eq!(pending["proposalIdsTruncated"], json!(true), "{explicit33}");
    assert_eq!(pending["omittedProposalIdCount"], json!(1), "{explicit33}");

    for index in 33..64 {
        let _ = fx.propose_rename(&format!("At64Name{index}"));
    }
    let sparse = run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["title"], "limit": 1 }),
    );
    let pending = &sparse["pendingProposals"];
    assert_eq!(pending["count"], json!(64), "{sparse}");
    assert_eq!(pending["limit"], json!(8), "{sparse}");
    assert_eq!(
        pending["proposalIds"].as_array().expect("ids").len(),
        8,
        "{sparse}"
    );
    assert_eq!(pending["proposalIdsTruncated"], json!(true), "{sparse}");
    assert_eq!(pending["omittedProposalIdCount"], json!(56), "{sparse}");

    let explicit = run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"], "limit": 10 }),
    );
    let pending = &explicit["pendingProposals"];
    assert_eq!(pending["count"], json!(64), "{explicit}");
    assert_eq!(pending["limit"], json!(32), "{explicit}");
    assert_eq!(
        pending["proposalIds"].as_array().expect("ids").len(),
        32,
        "{explicit}"
    );
    assert_eq!(pending["proposalIdsTruncated"], json!(true), "{explicit}");
    assert_eq!(pending["omittedProposalIdCount"], json!(32), "{explicit}");

    let exported = run_tool(&mut fx.domain, "yeban_export_midi", json!({}));
    let pending = &exported["pendingProposals"];
    assert_eq!(pending["count"], json!(64), "{exported}");
    assert_eq!(pending["limit"], json!(32), "{exported}");
    assert_eq!(
        pending["proposalIds"].as_array().expect("ids").len(),
        32,
        "{exported}"
    );
    assert_eq!(pending["proposalIdsTruncated"], json!(true), "{exported}");
    assert_eq!(pending["omittedProposalIdCount"], json!(32), "{exported}");

    let wav = fx.dir.join("limit-cap.wav");
    let rendered = run_tool(
        &mut fx.domain,
        "yeban_render_master",
        json!({ "path": wav.display().to_string(), "format": "wav",
                "durationSeconds": 0.1 }),
    );
    let pending = &rendered["pendingProposals"];
    assert_eq!(pending["count"], json!(64), "{rendered}");
    assert_eq!(pending["limit"], json!(32), "{rendered}");
    assert_eq!(
        pending["proposalIds"].as_array().expect("ids").len(),
        32,
        "{rendered}"
    );
    assert_eq!(pending["proposalIdsTruncated"], json!(true), "{rendered}");
    assert_eq!(pending["omittedProposalIdCount"], json!(32), "{rendered}");

    let first_id = pending["proposalIds"]
        .as_array()
        .expect("ids")
        .first()
        .and_then(Value::as_str)
        .expect("first proposal id")
        .to_owned();
    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": first_id }),
    );
    let remaining = &merged["remainingPendingProposals"];
    assert_eq!(remaining["count"], json!(63), "{merged}");
    assert_eq!(remaining["limit"], json!(32), "{merged}");
    assert_eq!(
        remaining["proposals"].as_array().expect("entries").len(),
        32,
        "{merged}"
    );
    assert_eq!(remaining["proposalsTruncated"], json!(true), "{merged}");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn query_pending_proposals_zero_shape_is_same_sparse_and_explicit() {
    // T-FIX-2020444: count=0 must not change shape with the request style.
    // A sparse query (pendingProposals not named) and an explicit
    // fields=["pendingProposals"] query both carry the same count-level
    // block; with proposals open the T-85 summary/full disclosure stays.
    let mut fx = fixture("zero-shape");
    let sparse = run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 10 }),
    );
    let explicit = run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"], "limit": 10 }),
    );
    let sparse_pending = sparse
        .get("pendingProposals")
        .unwrap_or_else(|| panic!("sparse query must carry pendingProposals: {sparse}"));
    let explicit_pending = explicit
        .get("pendingProposals")
        .unwrap_or_else(|| panic!("explicit query must carry pendingProposals: {explicit}"));
    assert_eq!(sparse_pending["count"], json!(0), "{sparse}");
    assert_eq!(explicit_pending["count"], json!(0), "{explicit}");
    let sparse_keys: Vec<&String> = sparse_pending
        .as_object()
        .expect("sparse pending object")
        .keys()
        .collect();
    let explicit_keys: Vec<&String> = explicit_pending
        .as_object()
        .expect("explicit pending object")
        .keys()
        .collect();
    assert_eq!(sparse_keys, explicit_keys, "{sparse} vs {explicit}");
    assert_eq!(sparse_pending["proposalIds"], json!([]), "{sparse}");
    assert_eq!(
        sparse_pending["proposalIdsTruncated"],
        json!(false),
        "{sparse}"
    );
    assert_eq!(
        sparse_pending["omittedProposalIdCount"],
        json!(0),
        "{sparse}"
    );

    // T-85 with proposals open: sparse summary and explicit full block both
    // disclose the same count and id, with the same key set.
    let proposal_id = Fixture::proposal_id(&fx.propose_rename("PendingName"));
    let sparse = run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 10 }),
    );
    let explicit = run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"], "limit": 10 }),
    );
    for query in [&sparse, &explicit] {
        let pending = &query["pendingProposals"];
        assert_eq!(pending["count"], json!(1), "{query}");
        assert_eq!(pending["proposalIds"], json!([proposal_id]), "{query}");
        assert_eq!(pending["proposalIdsTruncated"], json!(false), "{query}");
        assert_eq!(pending["omittedProposalIdCount"], json!(0), "{query}");
    }
    let _ = std::fs::remove_dir_all(&fx.dir);
}
