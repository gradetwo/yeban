//! T-FIX-2021147 (ISS-MYC9373U-52BD16): `yeban_edit_automation` silently
//! accepted and persisted ticks beyond the project content end with
//! `warnings=[]`. Now beyond-end points carry an explicit
//! `automationPointBeyondProjectEnd` warning naming the project end, and
//! ticks past the model timeline cap reject loudly (also covering
//! ISS-MXSOI4CZ-A9984C tick=1e12 and ISS-MY9RJKPP-23B514 i64max/u64max),
//! with whole-batch atomicity.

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

fn beyond_warning(resp: &Value) -> Option<Value> {
    resp["data"]["warnings"]
        .as_array()?
        .iter()
        .find(|w| w["code"] == "automationPointBeyondProjectEnd")
        .cloned()
}

#[test]
fn beyond_end_warns_and_timeline_cap_rejects_atomically() {
    let mut d = new_dispatcher();
    let track_id = open_default(&mut d);

    // Single point far past content end: written, but disclosed.
    let resp = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume",
                "point": { "tick": 100_000, "value": -9 } }),
    );
    assert_eq!(resp["status"], "success", "{resp}");
    let warning = beyond_warning(&resp).expect("beyond-end warning must be disclosed");
    let end = warning["projectEndTick"]
        .as_u64()
        .expect("projectEndTick named");
    assert!(end < 100_000, "end {end} must precede the point: {warning}");
    assert_eq!(warning["beyondEndTicks"], json!([100_000]));
    assert_eq!(warning["beyondEndCount"], 1);

    // Out-of-order batch past the end: one aggregated warning, both ticks.
    let resp = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume",
                "points": [
                    { "tick": 200_000, "value": -8 },
                    { "tick": 150_000, "value": -7 },
                ] }),
    );
    assert_eq!(resp["status"], "success", "{resp}");
    let warning = beyond_warning(&resp).expect("batch beyond-end warning");
    assert_eq!(warning["beyondEndCount"], 2, "{warning}");
    assert_eq!(warning["beyondEndTicks"], json!([200_000, 150_000]));

    // In-range point: no beyond-end warning.
    let resp = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume",
                "point": { "tick": 0, "value": -6 } }),
    );
    assert_eq!(resp["status"], "success", "{resp}");
    assert!(beyond_warning(&resp).is_none(), "{resp}");

    // Timeline cap: 1e12, i64max and u64max reject loudly, state unchanged.
    let lane_before = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "ticks": [0] }),
    );
    let points_before = lane_before["data"]["lane"]["points"].clone();
    for tick in [1_000_000_000_000u64, i64::MAX as u64, u64::MAX] {
        let resp = call_tool(
            &mut d,
            "yeban_edit_automation",
            json!({ "trackId": track_id, "lane": "TrackVolume",
                    "point": { "tick": tick, "value": -5 } }),
        );
        assert_ne!(resp["status"], "success", "tick {tick} must reject: {resp}");
        let data = &resp["error"]["data"];
        assert_eq!(data["reason"], "tickOutOfRange", "tick {tick}: {data}");
        assert_eq!(data["field"], "point.tick", "tick {tick}: {data}");
        assert_eq!(
            data["max"].as_u64(),
            Some(yeban_model::project::MAX_TIMELINE_TICK),
            "tick {tick}: {data}"
        );
    }

    // Batch with one capped tick: whole batch rejected, valid member not written.
    let resp = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume",
                "points": [
                    { "tick": 480, "value": -4 },
                    { "tick": 1_000_000_000_000u64, "value": -3 },
                ] }),
    );
    assert_ne!(resp["status"], "success", "{resp}");
    assert_eq!(resp["error"]["data"]["reason"], "tickOutOfRange", "{resp}");
    assert_eq!(resp["error"]["data"]["field"], "points[1].tick", "{resp}");

    let lane_after = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "ticks": [0] }),
    );
    assert_eq!(
        lane_after["data"]["lane"]["points"], points_before,
        "rejected ticks must not change the lane"
    );
}
