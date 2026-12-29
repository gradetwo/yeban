//! T-FIX-2020278: Master/system-edge guards and freeze disclosure closure.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(resp).expect("serialize response");
    value["result"].clone()
}

fn open_demo(dispatcher: &mut Dispatcher) -> String {
    let resp = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "sample": "demo" }),
    );
    assert_eq!(resp["status"], "success", "open demo failed: {resp}");
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["master_bus_track_id", "tracks.mix"], "compact": true }),
    );
    q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned()
}

#[test]
fn master_and_system_edge_silent_writes_are_loudly_rejected() {
    let mut d = new_dispatcher();
    let master_id = open_demo(&mut d);

    // ISS-MY7ZW84X: setTrackPolarity on Master must error, not store a no-op.
    let polarity = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": master_id,
            "autoMerge": true,
            "ops": [{ "kind": "setTrackPolarity", "value": true }]
        }),
    );
    let text = serde_json::to_string(&polarity).unwrap();
    assert_eq!(
        polarity["status"], "error",
        "Master polarity must be rejected: {text}"
    );
    assert!(
        text.contains("masterPolarityUnsupported"),
        "reason missing: {text}"
    );

    // ISS-MY7WD715: setRoutingGain on TrackToBus/BusToMaster system edge must error.
    let q = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["routing_graph"], "limit": 100 }),
    );
    let graph = &q["data"]["project"]["routing_graph"];
    let mut edge_pairs: Vec<(String, String)> = Vec::new();
    if let Some(edges) = graph["edges"].as_object() {
        for (id, edge) in edges {
            if let Some(kind) = edge["kind"].as_str() {
                edge_pairs.push((id.clone(), kind.to_owned()));
            }
        }
    } else if let Some(edges) = graph["edges"].as_array() {
        for edge in edges {
            if let (Some(id), Some(kind)) = (edge["id"].as_str(), edge["kind"].as_str()) {
                edge_pairs.push((id.to_owned(), kind.to_owned()));
            }
        }
    }
    let (edge_id, edge_kind) = edge_pairs
        .into_iter()
        .find(|(_, kind)| matches!(kind.as_str(), "TrackToBus" | "BusToMaster"))
        .unwrap_or_else(|| panic!("demo has no system routing edge: {q}"));
    let routing = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": master_id,
            "autoMerge": true,
            "ops": [{ "kind": "setRoutingGain", "edgeId": edge_id, "value": -60.0 }]
        }),
    );
    let text = serde_json::to_string(&routing).unwrap();
    assert_eq!(
        routing["status"], "error",
        "system edge gain must be rejected: {text}"
    );
    assert!(
        text.contains("systemRoutingEdgeGainUnsupported"),
        "reason missing: {text}"
    );
    assert!(text.contains(&edge_kind), "edge kind missing: {text}");

    // ISS-MY7QEO2X: track-scope preset on Master must error loudly.
    let presets = call_tool(
        &mut d,
        "yeban_list_presets",
        json!({ "kind": "system", "compact": true }),
    );
    let preset_id = presets["data"]["presets"]
        .as_array()
        .expect("presets")
        .iter()
        .find(|p| p["scope"].as_str() == Some("track"))
        .and_then(|p| p["id"].as_str())
        .expect("track-scope system preset")
        .to_owned();
    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": master_id, "presetId": preset_id, "autoMerge": true }),
    );
    let text = serde_json::to_string(&applied).unwrap();
    assert_eq!(
        applied["status"], "error",
        "Master track-scope preset must be rejected: {text}"
    );
    assert!(
        text.contains("presetTrackScopeUnsupportedOnMaster"),
        "reason missing: {text}"
    );
}

#[test]
fn save_and_close_receipts_disclose_frozen_tracks() {
    let mut d = new_dispatcher();
    open_demo(&mut d);
    let save_path =
        std::env::temp_dir().join(format!("t_fix_2020278_save_{}.yeban", std::process::id()));
    let _ = std::fs::remove_file(&save_path);
    let saved = call_tool(
        &mut d,
        "yeban_save_project",
        json!({ "force": true, "path": save_path.display().to_string() }),
    );
    assert_eq!(saved["status"], "success", "save failed: {saved}");
    assert!(
        saved["data"].get("frozenTracks").is_some(),
        "save missing frozenTracks: {saved}"
    );
    assert!(
        saved["data"].get("frozenTrackCount").is_some(),
        "save missing frozenTrackCount: {saved}"
    );
    let closed = call_tool(&mut d, "yeban_close_project", json!({ "saveFirst": false }));
    assert_eq!(closed["status"], "success", "close failed: {closed}");
    assert!(
        closed["data"].get("frozenTracks").is_some(),
        "close missing frozenTracks: {closed}"
    );
    assert!(
        closed["data"].get("frozenTrackCount").is_some(),
        "close missing frozenTrackCount: {closed}"
    );
}
