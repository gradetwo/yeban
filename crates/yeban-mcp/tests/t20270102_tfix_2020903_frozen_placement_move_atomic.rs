//! T-FIX-2020903 (ISS-MYB4DFTZ-6E31D8): a `placement.move` batch with
//! `autoMerge:true` that the model rejects because one placement sits on a
//! frozen track must roll back atomically: no leftover open conflict
//! proposal, no `historyCommits` / `pendingProposals` change, placements
//! unmoved. The fast placement-move path used to run only
//! `Op::precondition` (which does not check frozen tracks) before creating
//! the proposal branch/commit, so the frozen rejection surfaced only at
//! merge time and left an open proposal behind while reporting
//! `stateChanged:false`. A successful autoMerge move stays the control.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn run_raw(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    domain::execute(domain, &call).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_raw(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020903-{}-{}",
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

/// (historyCommits, pendingProposals.count, openCount)
fn counters(domain: &mut Domain) -> (Value, Value, Value) {
    let data = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"] }),
    );
    let listed = run_tool(domain, "yeban_list_proposals", json!({}));
    (
        data["historyCommits"].clone(),
        data["pendingProposals"]["count"].clone(),
        listed["openCount"].clone(),
    )
}

fn placements(domain: &mut Domain) -> Vec<(String, String, u64)> {
    let project = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    )["project"]
        .clone();
    let master = project["master_bus_track_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let mut out = Vec::new();
    for (track_id, track) in project["tracks"].as_object().expect("tracks map") {
        if track_id == &master {
            continue;
        }
        for (placement_id, placement) in track["clips"].as_object().expect("clips map") {
            out.push((
                track_id.clone(),
                placement_id.clone(),
                placement["start_tick"].as_u64().expect("start_tick"),
            ));
        }
    }
    out.sort();
    out
}

#[test]
fn frozen_track_auto_merge_placement_move_rolls_back_atomically() {
    let dir = scratch_dir();
    let mut domain = Domain::new();
    let path = dir.join("frozen-move.yeban");
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "seed": { "trackCount": 2 }
        }),
    );
    let entries = placements(&mut domain);
    assert_eq!(entries.len(), 2, "seed must give 2 placements: {entries:?}");
    let (frozen_track, frozen_placement, frozen_start) = entries[0].clone();
    let (_, other_placement, other_start) = entries[1].clone();

    // Control: the same batch shape succeeds while nothing is frozen.
    let moved = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "placement": {
                "kind": "move",
                "placementIds": [frozen_placement, other_placement],
                "deltaTick": 480
            }
        }),
    );
    assert_eq!(moved["movedCount"], json!(2), "{moved}");
    let after_control = placements(&mut domain);
    assert_eq!(after_control[0].2, frozen_start + 480);
    assert_eq!(after_control[1].2, other_start + 480);

    run_tool(
        &mut domain,
        "yeban_freeze_track",
        json!({ "trackId": frozen_track, "autoMerge": true }),
    );

    let (history_before, pending_before, open_before) = counters(&mut domain);
    assert_eq!(pending_before, json!(0));
    assert_eq!(open_before, json!(0));

    // The rejected batch: one placement on the frozen track, one on a
    // normal track, autoMerge:true (the fast placement-move path).
    let rejected = run_raw(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "placement": {
                "kind": "move",
                "placementIds": [frozen_placement, other_placement],
                "deltaTick": 480
            }
        }),
    );
    assert_eq!(rejected["status"], json!("error"), "{rejected}");
    let text = serde_json::to_string(&rejected).expect("serialize rejection");
    assert!(
        text.contains("is frozen"),
        "rejection must name the frozen track: {text}"
    );

    // Atomicity: placements unmoved, no history commit, no pending or
    // open proposal left behind for the caller to clean up.
    let after_reject = placements(&mut domain);
    assert_eq!(after_reject, after_control, "placements must not move");
    let (history_after, pending_after, open_after) = counters(&mut domain);
    assert_eq!(
        history_after, history_before,
        "failed autoMerge move must not add a history commit"
    );
    assert_eq!(
        pending_after, pending_before,
        "failed autoMerge move must not leave a pending proposal"
    );
    assert_eq!(
        open_after, open_before,
        "failed autoMerge move must not leave an open conflict proposal"
    );
}
