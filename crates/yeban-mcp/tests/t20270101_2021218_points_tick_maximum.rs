//! T-FIX-2021218 (ISS-MYCA2R0O-C488FB): `yeban_edit_automation`
//! `points[].tick` schema declared no `maximum` while `point.tick`
//! declared u64max, and an over-u64 integer tick in the batch form was
//! misreported as `nonIntegerTick`. The schema must declare the u64max
//! maximum, an integer past the bound must report the range reason
//! against `points[i].tick`, and the correction template must not be
//! silently replayable with a substituted tick 0.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_line(dispatcher: &mut Dispatcher, line: &str) -> Value {
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(&resp).expect("serialize response");
    value["result"].clone()
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args }
    })
    .to_string();
    call_line(dispatcher, &line)
}

/// Raw line so the tick literal reaches the JSON parser verbatim; a
/// `json!` value cannot hold 2^64.
fn call_points_tick_literal(
    dispatcher: &mut Dispatcher,
    track_id: &str,
    tick_literal: &str,
) -> Value {
    let line = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"1\",\"method\":\"tools/call\",\"params\":\
         {{\"name\":\"yeban_edit_automation\",\"arguments\":{{\"trackId\":\"{track_id}\",\
         \"lane\":\"TrackVolume\",\"points\":[{{\"tick\":{tick_literal},\"value\":-6}}]}}}}}}"
    );
    call_line(dispatcher, &line)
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

fn lane_points(dispatcher: &mut Dispatcher, track_id: &str) -> Value {
    let resp = call_tool(
        dispatcher,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "ticks": [0] }),
    );
    resp["data"]["lane"]["points"].clone()
}

#[test]
fn points_tick_schema_declares_u64max_maximum() {
    let schema: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-tools.schema.json"))
            .expect("schema parses");
    let args = &schema["definitions"]["ExtensionToolArguments"]["$defs"]["yeban_edit_automation"]["properties"];
    let point_tick = &args["point"]["properties"]["tick"];
    let points_tick = &args["points"]["items"]["properties"]["tick"];
    assert_eq!(point_tick["maximum"], json!(u64::MAX), "{point_tick}");
    assert_eq!(points_tick["minimum"], json!(0), "{points_tick}");
    assert_eq!(
        points_tick["maximum"],
        json!(u64::MAX),
        "points[].tick must declare the same u64max maximum as point.tick: {points_tick}"
    );
}

#[test]
fn points_tick_past_u64_reports_range_error_not_non_integer() {
    let mut d = new_dispatcher();
    let track_id = open_default(&mut d);
    let points_before = lane_points(&mut d, &track_id);

    for literal in ["18446744073709551616", "100000000000000000000"] {
        let resp = call_points_tick_literal(&mut d, &track_id, literal);
        assert_ne!(
            resp["status"], "success",
            "tick {literal} must reject: {resp}"
        );
        let data = &resp["error"]["data"];
        assert_eq!(
            data["reason"], "tickOutOfRange",
            "integer tick {literal} past u64 is a range error, not non-integer: {resp}"
        );
        assert_eq!(data["field"], "points[0].tick", "{resp}");
        let message = resp["error"]["message"].as_str().unwrap_or("");
        assert!(
            !message.contains("decimal point"),
            "message must not claim a decimal point: {message}"
        );
        assert_eq!(
            data["nextStep"]["needsReplacement"],
            json!(true),
            "correction template substitutes a placeholder tick and must \
             not be silently replayable: {resp}"
        );
    }

    // Genuine decimals in the batch form keep the non-integer reason.
    let resp = call_points_tick_literal(&mut d, &track_id, "480.5");
    assert_ne!(
        resp["status"], "success",
        "decimal tick must reject: {resp}"
    );
    assert_eq!(resp["error"]["data"]["reason"], "nonIntegerTick", "{resp}");
    assert_eq!(resp["error"]["data"]["field"], "points[0].tick", "{resp}");

    assert_eq!(
        lane_points(&mut d, &track_id),
        points_before,
        "rejected overflow ticks must not change the lane"
    );
}
