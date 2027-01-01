//! Regression tests for T-FIX-2021306 (ISS-MYCDM419-AA1FBE):
//! `yeban_query_project`'s `pendingProposals` omitted `conflictCount` /
//! `conflictProposalIds` even when a pending proposal conflicts with the
//! main branch, unlike write receipts and `yeban_list_proposals`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use serde_json::{Value, json};
use std::path::PathBuf;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args }))).expect("parse")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args))
        .unwrap_or_else(|error| panic!("tool {name} plan failed: {error:?}"));
    let response = domain::apply(domain, plan)
        .unwrap_or_else(|error| panic!("tool {name} apply failed: {error:?}"));
    response.to_value()["data"].clone()
}

fn open_seed(tag: &str) -> Domain {
    let dir = std::env::temp_dir().join(format!(
        "yeban-2021306-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path: PathBuf = dir.join("p.yeban");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({"path": path.to_string_lossy(), "create": true, "seed": {"trackCount": 1}}),
    );
    domain
}

fn edit_tempo(domain: &mut Domain, bpm: u64, auto_merge: bool) -> Value {
    run_tool(
        domain,
        "yeban_edit_notes",
        json!({"autoMerge": auto_merge, "ops": [{"kind": "setTempo", "bpm": bpm}]}),
    )
}

#[test]
fn query_pending_proposals_discloses_conflict_count_and_ids() {
    // Zero pending: stable shape with explicit zero conflict fields.
    let mut domain = open_seed("zero");
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({"fields": ["pendingProposals"]}),
    );
    let pending = &query["pendingProposals"];
    assert_eq!(pending["count"], 0, "{pending}");
    assert_eq!(pending["conflictCount"], 0, "{pending}");
    assert_eq!(pending["conflictProposalIds"], json!([]), "{pending}");

    // Pending without conflict: fields present, zero.
    let proposal = edit_tempo(&mut domain, 90, false);
    let proposal_id = proposal["proposalId"].as_str().unwrap().to_owned();
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({"fields": ["pendingProposals"]}),
    );
    let pending = &query["pendingProposals"];
    assert_eq!(pending["count"], 1, "{pending}");
    assert_eq!(pending["conflictCount"], 0, "{pending}");
    assert_eq!(pending["conflictProposalIds"], json!([]), "{pending}");

    // Mainline moves past the pending proposal: query must disclose the
    // conflict, both on explicit request and in the sparse summary.
    edit_tempo(&mut domain, 140, true);
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({"fields": ["pendingProposals"]}),
    );
    let pending = &query["pendingProposals"];
    assert_eq!(pending["count"], 1, "{pending}");
    assert_eq!(pending["conflictCount"], 1, "{pending}");
    assert_eq!(
        pending["conflictProposalIds"],
        json!([proposal_id]),
        "{pending}"
    );
    assert_eq!(pending["conflictProposalIdsTruncated"], false, "{pending}");
    assert_eq!(pending["omittedConflictProposalIdCount"], 0, "{pending}");

    let sparse = run_tool(&mut domain, "yeban_query_project", json!({}));
    let pending = &sparse["pendingProposals"];
    assert_eq!(pending["conflictCount"], 1, "{pending}");
    assert_eq!(
        pending["conflictProposalIds"],
        json!([proposal_id]),
        "{pending}"
    );
}
