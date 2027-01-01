//! T-FIX-2021220 (ISS-MYCA2SC7-579309): `yeban_edit_automation`
//! `pointsLimit` boundary wording was self-contradictory: `0` rejected
//! as `pointsLimitOutOfRange` ("must be in 1..=10000") while `-5`
//! rejected as `invalidPointsLimit` ("must be a non-negative
//! integer"), implying 0 is legal, and its `nextStep` dropped the
//! parameter back to the default instead of correcting into the legal
//! range. The input schema also declared no `minimum`/`maximum` for
//! `pointsLimit`/`pointsOffset`. Negative, zero and over-max limits
//! must share one reason and wording matching the actual range, the
//! schema must broadcast the bounds, and `nextStep` must clamp into
//! 1..=10000.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_raw(dispatcher: &mut Dispatcher, method: &str, params: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": method,
        "params": params
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(&resp).expect("serialize response")
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    call_raw(
        dispatcher,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    )["result"]
        .clone()
}

fn open_project(dispatcher: &mut Dispatcher) -> String {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-pointslimit-range-{}-{seq}.yeban",
        std::process::id()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "PointsLimit" }),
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

fn read_lane(dispatcher: &mut Dispatcher, track_id: &str, extra: Value) -> Value {
    let mut args = json!({ "trackId": track_id, "lane": "TrackVolume" });
    for (key, value) in extra.as_object().expect("extra object") {
        args[key] = value.clone();
    }
    call_tool(dispatcher, "yeban_edit_automation", args)
}

#[test]
fn points_limit_negative_zero_over_max_share_range_reason_and_next_step() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);

    // Negative, zero and over-max: one reason, wording naming the
    // actual legal range, never claiming non-negative suffices.
    for (limit, clamped) in [(-5, 1), (0, 1), (10001, 10000)] {
        let resp = read_lane(&mut dispatcher, &track_id, json!({ "pointsLimit": limit }));
        assert_ne!(
            resp["status"], "success",
            "limit {limit} must reject: {resp}"
        );
        let data = &resp["error"]["data"];
        assert_eq!(
            data["reason"], "pointsLimitOutOfRange",
            "limit {limit} data: {data}"
        );
        assert_eq!(data["field"], "pointsLimit", "limit {limit} data: {data}");
        assert_eq!(data["min"], 1, "limit {limit} data: {data}");
        assert_eq!(data["max"], 10000, "limit {limit} data: {data}");
        assert_eq!(data["received"], limit, "limit {limit} data: {data}");
        let text = resp.to_string();
        assert!(
            text.contains("1..=10000"),
            "limit {limit} wording must name legal range: {resp}"
        );
        assert!(
            !text.contains("必须是非负整数"),
            "limit {limit} wording must not claim non-negative is enough: {resp}"
        );
        // nextStep corrects into the legal range instead of dropping
        // the parameter back to the default.
        let next = &data["nextStep"];
        assert_eq!(
            next["arguments"]["pointsLimit"], clamped,
            "limit {limit} nextStep must clamp into 1..=10000: {next}"
        );
        let replay = call_tool(
            &mut dispatcher,
            "yeban_edit_automation",
            next["arguments"].clone(),
        );
        assert_eq!(
            replay["status"], "success",
            "limit {limit} nextStep replay must succeed: {replay}"
        );
    }

    // Positive in-range limits keep working, including both bounds.
    for limit in [1, 64, 10000] {
        let resp = read_lane(&mut dispatcher, &track_id, json!({ "pointsLimit": limit }));
        assert_eq!(resp["status"], "success", "limit {limit} must pass: {resp}");
    }

    // Negative offset stays its own accurate reason, and its
    // nextStep clamps to the legal minimum 0.
    let resp = read_lane(&mut dispatcher, &track_id, json!({ "pointsOffset": -1 }));
    assert_ne!(resp["status"], "success", "offset -1 must reject: {resp}");
    let data = &resp["error"]["data"];
    assert_eq!(data["reason"], "invalidPointsOffset", "data: {data}");
    assert_eq!(
        data["nextStep"]["arguments"]["pointsOffset"], 0,
        "offset nextStep must clamp to 0: {data}"
    );

    // Schema broadcasts the bounds clients were missing.
    let listed = call_raw(&mut dispatcher, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    let tool = tools
        .iter()
        .find(|t| t["name"] == "yeban_edit_automation")
        .expect("edit_automation tool");
    let props = &tool["inputSchema"]["properties"];
    assert_eq!(props["pointsLimit"]["minimum"], 1, "schema: {props}");
    assert_eq!(props["pointsLimit"]["maximum"], 10000, "schema: {props}");
    assert_eq!(props["pointsLimit"]["default"], 64, "schema: {props}");
    assert_eq!(props["pointsOffset"]["minimum"], 0, "schema: {props}");
    assert_eq!(props["pointsOffset"]["default"], 0, "schema: {props}");
}
