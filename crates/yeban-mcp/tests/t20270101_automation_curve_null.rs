//! T-FIX-2021224 (ISS-MYCAG9VP-3CCD3A): explicit `point.curve: null` was
//! silently treated as omitted (`applied: true`, existing Step point kept
//! its curve, new point defaulted to Linear), while `[]`/`{}`/`false`/`1`
//! were loudly rejected. Explicit null must reject loudly with
//! `field: point.curve` and `stateChanged: false`, atomically for batches;
//! omitting `curve` keeps the existing semantics.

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
        "params": { "name": name, "arguments": args }
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(&resp).expect("serialize response");
    value["result"].clone()
}

fn open_default(dispatcher: &mut Dispatcher) -> String {
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "sample": "default" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let queried = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let project = &queried["data"]["project"];
    let master_id = project["master_bus_track_id"].as_str().unwrap_or("");
    project["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track")
}

fn read_points(dispatcher: &mut Dispatcher, track_id: &str) -> Value {
    let lane = call_tool(
        dispatcher,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "ticks": [0, 960, 1920, 2880] }),
    );
    assert_eq!(lane["status"], "success", "read lane: {lane}");
    lane["data"]["lane"]["points"].clone()
}

fn history_ops(dispatcher: &mut Dispatcher, track_id: &str) -> u64 {
    let state = call_tool(
        dispatcher,
        "yeban_query_engine_state",
        json!({ "trackId": track_id }),
    );
    state["data"]["session"]["historyOps"]
        .as_u64()
        .unwrap_or_else(|| panic!("historyOps missing: {state}"))
}

fn edit(dispatcher: &mut Dispatcher, track_id: &str, extra: Value) -> Value {
    let mut args = json!({ "trackId": track_id, "lane": "TrackVolume" });
    args.as_object_mut()
        .expect("args object")
        .extend(extra.as_object().expect("extra object").clone());
    call_tool(dispatcher, "yeban_edit_automation", args)
}

fn assert_curve_null_rejected(resp: &Value, field: &str) {
    assert_ne!(
        resp["status"], "success",
        "explicit curve:null must reject, not fake-succeed: {resp}"
    );
    let data = &resp["error"]["data"];
    assert!(data.is_object(), "error data present: {resp}");
    assert_eq!(data["field"], field, "{resp}");
    assert_eq!(data["reason"], "curveMustBeString", "{resp}");
    assert_eq!(data["received"], Value::Null, "{resp}");
    assert_eq!(data["stateChanged"], false, "{resp}");
}

#[test]
fn explicit_curve_null_rejects_for_existing_and_new_points() {
    let mut d = new_dispatcher();
    let track_id = open_default(&mut d);

    // Existing point: give tick 960 a Step curve first.
    let ok = edit(
        &mut d,
        &track_id,
        json!({ "point": { "tick": 960, "value": -15, "curve": "Step" } }),
    );
    assert_eq!(ok["status"], "success", "{ok}");
    let before = read_points(&mut d, &track_id);
    let ops_before = history_ops(&mut d, &track_id);

    // curve:null on the existing Step point must reject and change nothing.
    let resp = edit(
        &mut d,
        &track_id,
        json!({ "point": { "tick": 960, "value": -20, "curve": null } }),
    );
    assert_curve_null_rejected(&resp, "point.curve");
    assert_eq!(history_ops(&mut d, &track_id), ops_before, "{resp}");
    assert_eq!(read_points(&mut d, &track_id), before, "{resp}");

    // curve:null on a brand-new point must reject and create nothing.
    let resp = edit(
        &mut d,
        &track_id,
        json!({ "point": { "tick": 480, "value": -9, "curve": null } }),
    );
    assert_curve_null_rejected(&resp, "point.curve");
    assert_eq!(history_ops(&mut d, &track_id), ops_before, "{resp}");
    assert_eq!(read_points(&mut d, &track_id), before, "{resp}");
}

#[test]
fn omitted_curve_keeps_existing_semantics() {
    let mut d = new_dispatcher();
    let track_id = open_default(&mut d);

    // New point without curve defaults to Linear.
    let ok = edit(
        &mut d,
        &track_id,
        json!({ "point": { "tick": 480, "value": -9 } }),
    );
    assert_eq!(ok["status"], "success", "{ok}");
    let points = read_points(&mut d, &track_id);
    let new_point = points
        .as_array()
        .expect("points")
        .iter()
        .find(|p| p["tick"] == 480)
        .unwrap_or_else(|| panic!("new point present: {points}"));
    assert_eq!(new_point["curve"], "Linear", "{points}");

    // Existing Step point without curve keeps Step.
    let ok = edit(
        &mut d,
        &track_id,
        json!({ "point": { "tick": 960, "value": -15, "curve": "Step" } }),
    );
    assert_eq!(ok["status"], "success", "{ok}");
    let ok = edit(
        &mut d,
        &track_id,
        json!({ "point": { "tick": 960, "value": -18 } }),
    );
    assert_eq!(ok["status"], "success", "{ok}");
    let points = read_points(&mut d, &track_id);
    let existing = points
        .as_array()
        .expect("points")
        .iter()
        .find(|p| p["tick"] == 960)
        .unwrap_or_else(|| panic!("existing point present: {points}"));
    assert_eq!(existing["curve"], "Step", "{points}");
    assert_eq!(existing["value"], -18.0, "{points}");
}

#[test]
fn batch_curve_null_rejects_atomically_with_indexed_field() {
    let mut d = new_dispatcher();
    let track_id = open_default(&mut d);
    let before = read_points(&mut d, &track_id);

    let resp = edit(
        &mut d,
        &track_id,
        json!({
            "points": [
                { "tick": 960, "value": -15 },
                { "tick": 1920, "value": -16, "curve": null }
            ]
        }),
    );
    assert_curve_null_rejected(&resp, "points[1].curve");
    assert_eq!(history_ops(&mut d, &track_id), 0, "atomic: {resp}");
    assert_eq!(read_points(&mut d, &track_id), before, "atomic: {resp}");
}
