//! T-FIX-2021148 (ISS-MYC93XX5-ADEB0B): `yeban_edit_automation`
//! `point.tick=2^64` (18446744073709551616, past u64) was misreported as
//! `nonIntegerTick` ("no decimal point") and echoed float-ified as
//! 1.8446744073709552e+19; negative `-u64max` echoed the same way. An
//! integer-valued tick past the representable range must report the true
//! reason (out of range / negative), echo faithfully as an exact integer
//! string or disclose the double-precision approximation, and leave the
//! lane unchanged. Genuine decimal ticks keep `nonIntegerTick`.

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
/// `json!` value cannot hold 2^64 or -u64max.
fn call_tick_literal(dispatcher: &mut Dispatcher, track_id: &str, tick_literal: &str) -> Value {
    let line = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"1\",\"method\":\"tools/call\",\"params\":\
         {{\"name\":\"yeban_edit_automation\",\"arguments\":{{\"trackId\":\"{track_id}\",\
         \"lane\":\"TrackVolume\",\"point\":{{\"tick\":{tick_literal},\"value\":-5}}}}}}}}"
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
fn tick_past_u64_reports_out_of_range_with_faithful_echo() {
    let mut d = new_dispatcher();
    let track_id = open_default(&mut d);
    let points_before = lane_points(&mut d, &track_id);

    // 2^64: an integer past u64, not a decimal. The f64 the parser holds
    // is exactly 18446744073709551616, so the echo must say so, never
    // 1.8446744073709552e+19.
    let resp = call_tick_literal(&mut d, &track_id, "18446744073709551616");
    assert_ne!(resp["status"], "success", "2^64 tick must reject: {resp}");
    let data = &resp["error"]["data"];
    assert_eq!(data["reason"], "tickOutOfRange", "{resp}");
    assert_eq!(data["field"], "point.tick", "{resp}");
    assert_eq!(
        data["received"],
        json!("18446744073709551616"),
        "echo must be the exact integer string: {resp}"
    );
    let message = resp["error"]["message"].as_str().unwrap_or("");
    assert!(
        !message.contains("decimal point") && !message.contains("e+19"),
        "message must not claim a decimal point or float-ify: {message}"
    );
    assert!(
        message.contains("18446744073709551616"),
        "message must echo the received tick faithfully: {message}"
    );
    assert!(
        !resp.to_string().contains("1.8446744073709552e+19"),
        "no float-ified echo anywhere: {resp}"
    );

    // -u64max: negative past i64. The parser rounds it to -2^64, so the
    // echo is an exact integer string of the held value plus an explicit
    // approximation disclosure, never scientific notation.
    let resp = call_tick_literal(&mut d, &track_id, "-18446744073709551615");
    assert_ne!(
        resp["status"], "success",
        "-u64max tick must reject: {resp}"
    );
    let data = &resp["error"]["data"];
    assert_eq!(data["reason"], "negativeTick", "{resp}");
    let received = data["received"].as_str().unwrap_or("");
    assert!(
        received.starts_with("-184467440737095516"),
        "echo must be an integer string near -u64max: {resp}"
    );
    let message = resp["error"]["message"].as_str().unwrap_or("");
    assert!(
        message.contains("近似"),
        "rounded echo must disclose the approximation: {message}"
    );
    assert!(
        !resp.to_string().contains("e+19"),
        "no float-ified echo anywhere: {resp}"
    );

    // Genuine decimals keep the non-integer reason.
    for literal in ["480.5", "480.0"] {
        let resp = call_tick_literal(&mut d, &track_id, literal);
        assert_ne!(
            resp["status"], "success",
            "tick {literal} must reject: {resp}"
        );
        assert_eq!(
            resp["error"]["data"]["reason"], "nonIntegerTick",
            "tick {literal}: {resp}"
        );
    }

    assert_eq!(
        lane_points(&mut d, &track_id),
        points_before,
        "rejected overflow ticks must not change the lane"
    );
}
