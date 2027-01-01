//! T-FIX-2021096 regression: duplicateOperationTarget hint must not claim
//! last-wins when duplicate setParam delta ops accumulate sequentially.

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
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn open_track(dispatcher: &mut Dispatcher) -> String {
    let path = std::env::temp_dir().join(format!(
        "yeban-t20270101-dup-delta-{}.yeban",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "dup-delta",
            "seed": { "trackCount": 1 }
        }),
    );
    assert_eq!(opened["status"], "success", "create failed: {opened}");
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    q["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .cloned()
        .expect("seeded track")
}

fn volume(dispatcher: &mut Dispatcher, track_id: &str) -> f64 {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    q["data"]["project"]["tracks"][track_id]["volume_db"]
        .as_f64()
        .expect("volume_db")
}

fn duplicate_warning(resp: &Value) -> Value {
    resp["data"]["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .find(|w| w["code"] == "duplicateOperationTarget")
        .cloned()
        .unwrap_or_else(|| panic!("duplicateOperationTarget missing: {resp}"))
}

#[test]
fn duplicate_delta_hint_describes_sequential_accumulation() {
    let mut d = new_dispatcher();
    let track_id = open_track(&mut d);

    // Two delta ops on the same target accumulate: initial + (-3) + (-3),
    // which is not last-wins (that would apply only one -3).
    let initial = volume(&mut d, &track_id);
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [
                { "kind": "setParam", "trackId": track_id, "lane": "TrackVolume", "delta": -3.0 },
                { "kind": "setParam", "trackId": track_id, "lane": "TrackVolume", "delta": -3.0 }
            ]
        }),
    );
    assert_eq!(resp["status"], "success", "{resp}");
    assert_eq!(
        volume(&mut d, &track_id),
        initial - 6.0,
        "deltas accumulate"
    );
    let warning = duplicate_warning(&resp);
    let hint = warning["hint"].as_str().expect("hint");
    assert!(
        !hint.contains("last-wins") && !hint.contains("只有最后一条生效"),
        "delta duplicate hint must not claim last-wins: {warning}"
    );
    assert!(
        hint.contains("累加") || hint.contains("顺序"),
        "delta duplicate hint must describe sequential accumulation: {warning}"
    );
    assert_eq!(
        warning["semantics"],
        json!("sequentialAccumulation"),
        "{warning}"
    );

    // Absolute duplicates remain last-wins and keep saying so.
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [
                { "kind": "setParam", "trackId": track_id, "lane": "TrackVolume", "value": 0.0 },
                { "kind": "setParam", "trackId": track_id, "lane": "TrackVolume", "value": -6.0 }
            ]
        }),
    );
    assert_eq!(resp["status"], "success", "{resp}");
    assert_eq!(volume(&mut d, &track_id), -6.0);
    let warning = duplicate_warning(&resp);
    assert_eq!(warning["semantics"], json!("lastWins"), "{warning}");
    assert!(
        warning["hint"]
            .as_str()
            .is_some_and(|h| h.contains("last-wins")),
        "{warning}"
    );
}
