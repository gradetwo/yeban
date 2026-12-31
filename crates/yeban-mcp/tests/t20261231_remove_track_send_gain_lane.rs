//! ISS-MYA7PGBE-165754: `removeTrack` on an AuxReturn must cascade-delete
//! the surviving track's SendGain automation lane targeting the deleted
//! SendToAux edge and disclose it with an `automationLaneAffected`
//! warning in both dry-run preview and apply receipts (previously the
//! lane persisted dangling with `warnings: []`).

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

const VERB: &str = "01J8ZQ000000000000000000VB";
const EDGE: &str = "01J8ZQ000000000000000000EG";

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn has_lane_warning(data: &Value, verb: &str) -> bool {
    data["warnings"].as_array().is_some_and(|warnings| {
        warnings.iter().any(|warning| {
            warning["code"] == json!("automationLaneAffected")
                && warning["reason"] == json!("sendEdgeTrackRemoved")
                && warning["edgeId"] == json!(EDGE)
                && warning["removedTrackId"] == json!(verb)
        })
    })
}

#[test]
fn remove_track_aux_return_cascade_deletes_send_gain_lane_with_warning() {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "yeban-remove-track-send-gain-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    run_tool(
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
    let source = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("non-master track")
        .clone();

    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": source,
            "autoMerge": true,
            "ops": [{ "kind": "addTrack", "name": "Verb", "trackKind": "AuxReturn", "trackId": VERB }]
        }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let verb = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .iter()
        .find(|(_, track)| track["name"] == json!("Verb"))
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| panic!("verb track created: {}", query["project"]["tracks"]));
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": source,
            "autoMerge": true,
            "ops": [{
                "kind": "connectRouting",
                "edgeId": EDGE,
                "sourceNode": source,
                "destinationNode": verb,
                "edgeKind": "SendToAux",
                "gainDb": -6.0
            }]
        }),
    );
    run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": source,
            "lane": "SendGain",
            "edgeId": EDGE,
            "point": { "tick": 0, "value": -12.0 }
        }),
    );

    // Dry-run preview must disclose the cascade.
    let preview = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": source,
            "dryRun": true,
            "ops": [{ "kind": "removeTrack", "trackId": verb }]
        }),
    );
    assert!(
        has_lane_warning(&preview, &verb),
        "dryRun must warn automationLaneAffected/sendEdgeTrackRemoved: {preview}"
    );

    // Apply: warning present, lane gone from the surviving track.
    let applied = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": source,
            "autoMerge": true,
            "ops": [{ "kind": "removeTrack", "trackId": verb }]
        }),
    );
    assert!(
        has_lane_warning(&applied, &verb),
        "apply must warn automationLaneAffected/sendEdgeTrackRemoved: {applied}"
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let tracks = query["project"]["tracks"].as_object().expect("tracks");
    assert!(!tracks.contains_key(&verb), "aux return removed");
    let source_json = serde_json::to_string(&tracks[&source]).expect("source json");
    assert!(
        !source_json.contains(EDGE),
        "SendGain lane targeting the deleted edge must not persist: {source_json}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
