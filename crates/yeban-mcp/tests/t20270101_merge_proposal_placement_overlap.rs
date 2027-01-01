//! T-FIX-2021122 / ISS-MYC50I26-350688: a placement.move proposal that
//! overlaps another placement discloses `placementOverlap` at proposal
//! creation, but the `yeban_merge_proposal` receipt dropped it
//! (`warnings=[]`). Merge must disclose the same overlap, exactly once.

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
        "yeban-merge-overlap-{tag}-{}-{}",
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

fn track_id(domain: &mut Domain) -> String {
    let project = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    )["project"]
        .clone();
    let master = project["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("content track")
        .clone()
}

fn create_placed_clip(
    domain: &mut Domain,
    track: &str,
    name: &str,
    pitch: u64,
    start_tick: u64,
    duration_ticks: u64,
) -> (String, String) {
    let created = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "create": true,
            "clipName": name,
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": pitch, "startTick": 0, "durationTicks": 120, "velocity": 96 } }
            ],
            "placement": { "kind": "add", "startTick": start_tick, "durationTicks": duration_ticks }
        }),
    );
    (
        created["clip"]["clipId"]
            .as_str()
            .expect("clipId")
            .to_owned(),
        created["placement"]["placementId"]
            .as_str()
            .expect("placementId")
            .to_owned(),
    )
}

fn overlap_warnings(data: &Value) -> Vec<Value> {
    data["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter(|w| w["code"] == "placementOverlap")
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn proposal_id(data: &Value) -> String {
    data["proposal"]["proposalId"]
        .as_str()
        .or_else(|| data["proposalId"].as_str())
        .unwrap_or_else(|| panic!("proposalId missing: {data}"))
        .to_owned()
}

#[test]
fn merge_proposal_receipt_keeps_placement_overlap_warning() {
    let dir = scratch_dir("move");
    let path = dir.join("merge-overlap.yeban");
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1, "notes": [] } }),
    );
    assert_eq!(opened["created"], json!(true), "{opened}");
    let track = track_id(&mut domain);
    let (_first_clip, first_placement) =
        create_placed_clip(&mut domain, &track, "First", 60, 0, 960);
    let (second_clip, second_placement) =
        create_placed_clip(&mut domain, &track, "Second", 64, 1920, 960);

    // Propose (do not auto-merge) moving Second onto First's start.
    let proposed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": second_clip,
            "autoMerge": false,
            "ops": [],
            "placement": { "kind": "move", "placementId": second_placement, "startTick": 0 }
        }),
    );
    let proposed_overlaps = overlap_warnings(&proposed);
    assert_eq!(
        proposed_overlaps.len(),
        1,
        "proposal receipt must disclose the overlap exactly once: {proposed}"
    );

    let merged = run_tool(
        &mut domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id(&proposed) }),
    );
    let merged_overlaps = overlap_warnings(&merged);
    assert_eq!(
        merged_overlaps.len(),
        1,
        "merge receipt must keep placementOverlap exactly once: {merged}"
    );
    assert_eq!(merged_overlaps[0]["placementId"], json!(second_placement));
    assert_eq!(
        merged_overlaps[0]["otherPlacementId"],
        json!(first_placement)
    );
    assert_eq!(merged_overlaps[0]["sameStart"], json!(true));

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
