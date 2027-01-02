//! Regression test for T-FIX-2021410 (ISS-MYCNAU38-891E4A): two mutually
//! exclusive pending proposals (move_track D->0 and D->1) warned
//! `siblingProposalConflict` on the creation receipt, but
//! `yeban_list_proposals` and `yeban_query_project`
//! (`fields=["pendingProposals"]`) reported `conflict=false` /
//! `conflictCount=0` with no sibling fields — a false-clean disclosure
//! for agents polling list. List and query must disclose the sibling
//! conflict with the same computation as the creation receipt; a single
//! pending proposal must not false-positive; after merging one of the
//! pair the other must still report conflict (now against mainline).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use serde_json::{Value, json};
use std::path::PathBuf;
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

struct Fixture {
    dispatcher: Dispatcher,
    authorization: String,
    dir: PathBuf,
    seq: u64,
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-2021410-{tag}-{}-{}",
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

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = scratch_dir(tag);
        let token = BearerToken::generate().token;
        let authorization = format!("Bearer {}", token.expose());
        let mut fixture = Self {
            dispatcher: Dispatcher::new(token, ScopeSet::all(), RunMode::Production),
            authorization,
            dir: dir.clone(),
            seq: 0,
        };
        fixture.dispatcher.domain_mut().set_now_ms(0);
        let path = dir.join("proj.yeban");
        let opened = fixture.call(
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "create": true,
                    "seed": { "trackCount": 4 } }),
        );
        assert_eq!(opened["status"], json!("success"), "open failed: {opened}");
        fixture
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.seq += 1;
        let line = json!({
            "jsonrpc": "2.0",
            "id": self.seq,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        })
        .to_string();
        let outcome = self
            .dispatcher
            .handle_line(Channel::Http, Some(&self.authorization), &line);
        let response = outcome.response.expect("response");
        match response.result {
            Some(result) => result,
            None => response
                .error
                .map(|error| serde_json::to_value(error).expect("error value"))
                .unwrap_or(Value::Null),
        }
    }

    fn pending_move(&mut self, new_index: u64) -> Value {
        self.call(
            "yeban_move_track",
            json!({ "trackIndex": 3, "newIndex": new_index, "autoMerge": false }),
        )
    }

    fn list(&mut self) -> Value {
        let listed = self.call("yeban_list_proposals", json!({}));
        assert_eq!(listed["status"], json!("success"), "{listed}");
        listed["data"].clone()
    }

    fn query_pending(&mut self) -> Value {
        let query = self.call(
            "yeban_query_project",
            json!({ "fields": ["pendingProposals"], "limit": 100 }),
        );
        assert_eq!(query["status"], json!("success"), "{query}");
        query["data"]["pendingProposals"].clone()
    }
}

fn proposal_id(receipt: &Value) -> String {
    receipt["data"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned()
}

fn sorted_ids(value: &Value) -> Vec<String> {
    let mut ids: Vec<String> = value
        .as_array()
        .expect("id array")
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn list_and_query_disclose_sibling_conflict_for_mutually_exclusive_pending() {
    let mut fx = Fixture::new("pair");
    let first = fx.pending_move(0);
    assert_eq!(first["status"], json!("success"), "{first}");
    let first_id = proposal_id(&first);

    // Single pending proposal: no false conflict on either surface.
    let listed = fx.list();
    assert_eq!(listed["conflictCount"], json!(0), "{listed}");
    assert_eq!(listed["siblingConflictCount"], json!(0), "{listed}");
    assert_eq!(listed["proposals"][0]["conflict"], json!(false), "{listed}");
    assert_eq!(
        listed["proposals"][0]["siblingConflict"],
        json!(false),
        "{listed}"
    );
    let pending = fx.query_pending();
    assert_eq!(pending["conflictCount"], json!(0), "{pending}");
    assert_eq!(pending["siblingConflictCount"], json!(0), "{pending}");

    let second = fx.pending_move(1);
    assert_eq!(second["status"], json!("success"), "{second}");
    let second_id = proposal_id(&second);
    // Creation receipt already warned; list/query must agree.
    assert_eq!(
        second["data"]["pendingProposals"]["conflictCount"],
        json!(2),
        "{second}"
    );

    let listed = fx.list();
    assert_eq!(listed["openCount"], json!(2), "{listed}");
    assert_eq!(listed["conflictCount"], json!(2), "{listed}");
    assert_eq!(listed["siblingConflictCount"], json!(2), "{listed}");
    let mut expected = vec![first_id.clone(), second_id.clone()];
    expected.sort_unstable();
    assert_eq!(
        sorted_ids(&listed["siblingConflictProposalIds"]),
        expected,
        "{listed}"
    );
    for entry in listed["proposals"].as_array().expect("proposals") {
        assert_eq!(entry["conflict"], json!(true), "{entry}");
        assert_eq!(entry["siblingConflict"], json!(true), "{entry}");
        assert_eq!(entry["conflictWith"], json!("siblingProposal"), "{entry}");
        let other = if entry["proposalId"] == json!(first_id) {
            &second_id
        } else {
            &first_id
        };
        assert_eq!(entry["conflictWithProposalIds"], json!([other]), "{entry}");
    }

    let pending = fx.query_pending();
    assert_eq!(pending["count"], json!(2), "{pending}");
    assert_eq!(pending["conflictCount"], json!(2), "{pending}");
    assert_eq!(pending["siblingConflictCount"], json!(2), "{pending}");
    assert_eq!(
        sorted_ids(&pending["conflictProposalIds"]),
        expected,
        "{pending}"
    );
    assert_eq!(
        sorted_ids(&pending["siblingConflictProposalIds"]),
        expected,
        "{pending}"
    );

    // After merging one, the other still reports conflict on list/query.
    let merged = fx.call("yeban_merge_proposal", json!({ "proposalId": first_id }));
    assert_eq!(merged["status"], json!("success"), "{merged}");
    let listed = fx.list();
    assert_eq!(listed["openCount"], json!(1), "{listed}");
    assert_eq!(listed["conflictCount"], json!(1), "{listed}");
    assert_eq!(
        listed["proposals"][0]["proposalId"],
        json!(second_id),
        "{listed}"
    );
    assert_eq!(listed["proposals"][0]["conflict"], json!(true), "{listed}");
    let pending = fx.query_pending();
    assert_eq!(pending["conflictCount"], json!(1), "{pending}");
    assert_eq!(
        pending["conflictProposalIds"],
        json!([second_id]),
        "{pending}"
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}
