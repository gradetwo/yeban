//! Regression tests (ISS-MY7TXBMP-4D376C): a batch mix proposal merge
//! conflict must name the conflicting op (opIndex/track/lane/values), the
//! list `opSummary` must distinguish SetParam entries, and the conflict
//! nextStep must not replay the same merge.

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
        "yeban-batch-mix-conflict-{tag}-{}-{}",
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

#[test]
fn batch_mix_conflict_names_op_track_lane_and_values() {
    let dir = scratch_dir("batch");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 4 } }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["track_order", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let tracks: Vec<String> = query["project"]["track_order"]
        .as_array()
        .expect("track_order")
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| *id != master)
        .map(str::to_owned)
        .collect();
    assert_eq!(tracks.len(), 4, "seed order: {query}");

    // Batch proposal: set every track volume to -12.
    let ops: Vec<Value> = tracks
        .iter()
        .map(|track_id| {
            json!({ "kind": "setParam", "trackId": track_id,
                    "lane": "TrackVolume", "value": -12.0 })
        })
        .collect();
    let proposed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({ "trackId": tracks[0], "autoMerge": false, "ops": ops }),
    );
    let proposal_id = proposed["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("proposalId missing: {proposed}"))
        .to_owned();

    // Mainline changes only the third track (opIndex 2) to -6.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({ "trackId": tracks[2], "autoMerge": true,
                "ops": [{ "kind": "setParam", "trackId": tracks[2],
                          "lane": "TrackVolume", "value": -6.0 }] }),
    );

    // list opSummary must distinguish the SetParam entries.
    let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    let entry = listed["proposals"]
        .as_array()
        .expect("proposals")
        .iter()
        .find(|entry| entry["proposalId"].as_str() == Some(proposal_id.as_str()))
        .unwrap_or_else(|| panic!("proposal not listed: {listed}"))
        .clone();
    assert_eq!(entry["conflict"], json!(true), "{entry}");
    let summary = entry["opSummary"].as_array().expect("opSummary").clone();
    assert_eq!(summary.len(), 4, "{entry}");
    for (index, item) in summary.iter().enumerate() {
        assert_eq!(item["op"], json!("SetParam"), "{item}");
        assert_eq!(item["track_id"], json!(tracks[index]), "{item}");
        assert_eq!(item["lane"], json!("TrackVolume"), "{item}");
        assert_eq!(item["newValue"], json!(-12.0), "{item}");
    }

    // Merge conflict must name the conflicting op with values.
    let rejected = run_result(
        &mut domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(rejected["status"], json!("error"), "{rejected}");
    let data = &rejected["error"]["data"];
    assert_eq!(data["reason"], json!("proposalConflict"), "{rejected}");
    let conflicting = data["conflictingOps"]
        .as_array()
        .unwrap_or_else(|| panic!("conflictingOps missing: {rejected}"))
        .clone();
    assert_eq!(conflicting.len(), 1, "{rejected}");
    let conflict = &conflicting[0];
    assert_eq!(conflict["opIndex"], json!(2), "{conflict}");
    assert_eq!(conflict["op"], json!("SetParam"), "{conflict}");
    assert_eq!(conflict["trackId"], json!(tracks[2]), "{conflict}");
    assert_eq!(conflict["lane"], json!("TrackVolume"), "{conflict}");
    assert_eq!(conflict["proposalNewValue"], json!(-12.0), "{conflict}");
    assert_eq!(conflict["currentValue"], json!(-6.0), "{conflict}");
    assert_eq!(data["conflictingOpCount"], json!(1), "{rejected}");
    assert_ne!(
        data["nextStep"]["tool"],
        json!("yeban_merge_proposal"),
        "nextStep must not replay merge: {rejected}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
