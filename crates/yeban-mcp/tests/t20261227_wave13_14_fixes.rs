//! Wave 13-14 regression tests:
//! - `target_label` disambiguates `TrackVolume` vs `TrackPan` (no duplicate EntityId).
//! - `yeban_query_project` rejects invalid/nonexistent `clipId` and caps `clip_pool.full`.
//! - `yeban_save_project` refuses in-place save on ephemeral demo temp copy.
//! - `yeban_render_master` multi-pass preserves caller `request.targetLufs` and raw `peak.before`.
//! - `yeban_edit_automation` truncates bulk echoes (> 64 points) cleanly.
//! - `response_facts` / `envelope_summary` surface warnings prominently.

use yeban_mcp::Dispatcher;
use yeban_mcp::domain::extension_pure::{LaneKind, target_label};
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_json(
    dispatcher: &mut Dispatcher,
    id: &str,
    tool: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    let line = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": tool,
            "arguments": arguments,
        }
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    resp.result.expect("result")
}

#[test]
fn target_label_disambiguates_track_volume_and_pan() {
    let track = "01J8Z5Q0R7K3M9X2V4B6N8P1F9";
    let vol = target_label(LaneKind::TrackVolume, track, None, 0, 0, 0, 0, None);
    let pan = target_label(LaneKind::TrackPan, track, None, 0, 0, 0, 0, None);
    assert_ne!(
        vol, pan,
        "TrackVolume and TrackPan must produce distinct point-id labels"
    );
}

#[test]
fn query_project_rejects_invalid_and_missing_clip_id() {
    let mut dispatcher = new_dispatcher();
    let opened = call_json(
        &mut dispatcher,
        "open",
        "yeban_open_project",
        serde_json::json!({ "sample": "demo" }),
    );
    assert_eq!(opened["status"], "success");

    let bad = call_json(
        &mut dispatcher,
        "q-bad",
        "yeban_query_project",
        serde_json::json!({ "fields": ["clip_pool.full"], "clipId": "not-a-ulid" }),
    );
    assert_eq!(bad["isError"], true, "malformed clipId must fail: {bad}");

    let missing = call_json(
        &mut dispatcher,
        "q-miss",
        "yeban_query_project",
        serde_json::json!({
            "fields": ["clip_pool.full"],
            "clipId": "01J8Z5Q0R7K3M9X2V4B6N8P9Z9"
        }),
    );
    assert_eq!(
        missing["isError"], true,
        "nonexistent clipId must fail instead of returning empty pool: {missing}"
    );
}

#[test]
fn ephemeral_demo_save_requires_explicit_path() {
    let mut dispatcher = new_dispatcher();
    let opened = call_json(
        &mut dispatcher,
        "open",
        "yeban_open_project",
        serde_json::json!({ "sample": "demo" }),
    );
    assert_eq!(opened["status"], "success");

    let saved = call_json(
        &mut dispatcher,
        "save",
        "yeban_save_project",
        serde_json::json!({}),
    );
    assert_eq!(
        saved["isError"], true,
        "in-place save on ephemeral demo copy must be refused: {saved}"
    );
}

#[test]
fn bulk_automation_edit_caps_echoed_points() {
    let mut dispatcher = new_dispatcher();
    let opened = call_json(
        &mut dispatcher,
        "open",
        "yeban_open_project",
        serde_json::json!({ "sample": "demo" }),
    );
    assert_eq!(opened["status"], "success");
    let queried = call_json(
        &mut dispatcher,
        "q-tracks",
        "yeban_query_project",
        serde_json::json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    assert_eq!(
        queried["status"], "success",
        "query tracks failed: {queried}"
    );
    let master_id = queried["data"]["project"]["master_bus_track_id"].as_str();
    let track_id = queried["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| {
            tracks
                .keys()
                .find(|id| Some(id.as_str()) != master_id)
                .or_else(|| tracks.keys().next())
                .cloned()
        })
        .expect("demo track");

    let points: Vec<serde_json::Value> = (0..100)
        .map(|i| serde_json::json!({ "tick": i * 10, "value": -6.0, "curve": "Linear" }))
        .collect();
    let res = call_json(
        &mut dispatcher,
        "auto",
        "yeban_edit_automation",
        serde_json::json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": points,
        }),
    );
    assert_eq!(res["status"], "success", "bulk auto failed: {res}");
    assert_eq!(res["data"]["writtenCount"], 100);
    assert_eq!(res["data"]["writtenPointsTruncated"], true);
    assert_eq!(res["data"]["lane"]["pointsTruncated"], true);
    assert!(
        res["data"]["writtenPoints"].as_array().unwrap().len() <= 64,
        "bulk echo must be capped at 64 entries"
    );
}

#[test]
fn query_project_unused_pagination_params_warns_in_top_level_summary() {
    let mut dispatcher = new_dispatcher();
    let opened = call_json(
        &mut dispatcher,
        "open",
        "yeban_open_project",
        serde_json::json!({ "sample": "demo" }),
    );
    assert_eq!(opened["status"], "success");

    let res = call_json(
        &mut dispatcher,
        "q-unused",
        "yeban_query_project",
        serde_json::json!({ "fields": ["tracks"], "noteLimit": 10 }),
    );
    assert_eq!(res["status"], "success");
    assert_eq!(res["data"]["warnings"][0]["code"], "unusedPaginationParams");
    let summary = res["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        summary.contains("unusedPaginationParams"),
        "warning code must be surfaced in top-level content summary: {summary}"
    );
}
