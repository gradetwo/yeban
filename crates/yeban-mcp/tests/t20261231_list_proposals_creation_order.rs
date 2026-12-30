//! Regression tests (T-FIX-2020731 / ISS-MYAE5XKX-177A1B):
//! `yeban_list_proposals` must list open proposals in creation order.
//! Proposals created within the same millisecond share `createdAt`, and
//! the old `(created_at, id)` sort then fell back to hash-id order, so
//! `index` implied a chronology the list did not have and
//! `pendingProposals.proposalIds` carried the same scrambled order,
//! stable across save/reopen. "Merge in listed order" silently merged
//! in hash order.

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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-list-proposals-order-{tag}-{}-{}",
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

fn listed_ids(domain: &mut Domain) -> Vec<String> {
    let listed = run_tool(domain, "yeban_list_proposals", json!({}));
    let proposals = listed["proposals"].as_array().expect("proposals array");
    let mut previous_seq = 0_u64;
    for (position, entry) in proposals.iter().enumerate() {
        assert_eq!(
            entry["index"],
            json!(position as u64 + 1),
            "index must be the 1-based creation position: {listed}"
        );
        // The receipt itself must disclose the true creation order:
        // createdAt ties at millisecond resolution, so a monotonic
        // createdSeq is what makes the order reconstructable.
        let seq = entry["createdSeq"]
            .as_u64()
            .expect("createdSeq disclosed in list entry");
        assert!(
            seq > previous_seq,
            "createdSeq must strictly increase in listed order: {listed}"
        );
        previous_seq = seq;
    }
    proposals
        .iter()
        .map(|entry| entry["proposalId"].as_str().expect("proposalId").to_owned())
        .collect()
}

#[test]
fn list_proposals_returns_creation_order_and_proposal_ids_match() {
    let dir = scratch_dir("order");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    // Pin the clock so every proposal shares one createdAt millisecond:
    // the exact tie that used to scramble the order by hash id.
    domain.set_now_ms(1_700_000_000_000);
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
            "trackId": track_id,
            "create": true,
            "clipName": "LeadClip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 69, "startTick": 0, "durationTicks": 480, "velocity": 100 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 7680 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();

    // Pending proposals created in sequence at the same tick of the
    // pinned clock, mirroring the issue repro (eight there; more here
    // so hash-id tie-breaking cannot pass by luck).
    let mut creation_order: Vec<String> = Vec::new();
    for step in 0..24_u64 {
        let receipt = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": false,
                "ops": [
                    { "kind": "add", "note": { "pitch": 40 + step, "startTick": step * 240, "durationTicks": 240, "velocity": 80 } }
                ]
            }),
        );
        creation_order.push(
            receipt["proposalId"]
                .as_str()
                .expect("proposalId in creation receipt")
                .to_owned(),
        );
    }

    assert_eq!(
        listed_ids(&mut domain),
        creation_order,
        "list_proposals must return creation order, not hash-id order"
    );

    // pendingProposals.proposalIds carries the same creation order.
    let queried = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"], "limit": 100 }),
    );
    let pending_ids: Vec<String> = queried["pendingProposals"]["proposalIds"]
        .as_array()
        .expect("proposalIds array")
        .iter()
        .map(|id| id.as_str().expect("proposal id").to_owned())
        .collect();
    assert_eq!(
        pending_ids, creation_order,
        "pendingProposals.proposalIds must match creation order: {queried}"
    );

    // The order survives save and reopen (persisted, not recomputed
    // from hash ids on restore).
    let _ = run_tool(&mut domain, "yeban_save_project", json!({ "force": true }));
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    assert_eq!(
        listed_ids(&mut domain),
        creation_order,
        "creation order must survive save/reopen"
    );
}
