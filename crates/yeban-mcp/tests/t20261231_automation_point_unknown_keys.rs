//! T-FIX-2020631 (ISS-MYA3O455-80E439): `yeban_edit_automation` 的 singular
//! `point{}` 曾静默吞掉未知键（`delta` / `deviceId` / `bogusKey`），并按绝对值
//! 写入 `applied=true`。现在点对象未知键一律响亮拒绝并点名支持集
//! `{tick, value, curve, pointId}`，状态不变；`point` 与 `points[]` 共用
//! `parse_point` 里的同一处校验。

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

fn read_lane(dispatcher: &mut Dispatcher, track_id: &str) -> Value {
    call_tool(
        dispatcher,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "ticks": [0, 960, 1920, 2880] }),
    )
}

fn error_data(resp: &Value) -> Value {
    if resp["error"]["data"].is_object() {
        resp["error"]["data"].clone()
    } else {
        panic!("no error data in response: {resp}");
    }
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

#[test]
fn singular_point_unknown_keys_reject_loudly_and_state_unchanged() {
    let mut d = new_dispatcher();
    let track_id = open_default(&mut d);
    let before = read_lane(&mut d, &track_id);
    let before_points = before["data"]["lane"]["points"].clone();
    assert_eq!(before_points.as_array().map(Vec::len), Some(3), "{before}");
    assert_eq!(history_ops(&mut d, &track_id), 0);

    // 三个原始 repro：delta / deviceId / bogusKey 均不得再被静默吞掉。
    let cases = [
        (json!({ "tick": 960, "value": -15, "delta": 3 }), "delta"),
        (
            json!({ "tick": 1920, "value": -16, "deviceId": "x" }),
            "deviceId",
        ),
        (
            json!({ "tick": 2880, "value": -17, "bogusKey": 1 }),
            "bogusKey",
        ),
    ];
    for (point, key) in cases {
        let resp = call_tool(
            &mut d,
            "yeban_edit_automation",
            json!({ "trackId": track_id, "lane": "TrackVolume", "point": point }),
        );
        assert_ne!(
            resp["status"], "success",
            "unknown key {key} must reject: {resp}"
        );
        let data = error_data(&resp);
        assert_eq!(data["reason"], "unknownPointField", "{key}: {data}");
        assert_eq!(data["field"], format!("point.{key}"), "{key}: {data}");
        assert_eq!(data["unsupportedFields"], json!([key]), "{key}: {data}");
        assert_eq!(data["unsupportedFieldsTotal"], 1, "{key}: {data}");
        assert_eq!(data["unsupportedFieldsTruncated"], false, "{key}: {data}");
        let supported = data["supportedPointFields"]
            .as_array()
            .expect("supportedPointFields array");
        for name in ["tick", "value", "curve", "pointId"] {
            assert!(
                supported.iter().any(|item| item == name),
                "supported set must name {name}: {data}"
            );
        }
        let text = resp.to_string();
        assert!(
            text.contains("支持集合"),
            "error must name supported set: {text}"
        );
        assert_eq!(
            history_ops(&mut d, &track_id),
            0,
            "{key} must not write: {resp}"
        );
        let after = read_lane(&mut d, &track_id);
        assert_eq!(
            after["data"]["lane"]["points"], before_points,
            "{key} must leave lane points unchanged"
        );
        assert_eq!(
            after["data"]["read"]["values"], before["data"]["read"]["values"],
            "{key} must leave readback values unchanged: {after}"
        );
    }
}

#[test]
fn multiple_unknown_keys_are_all_disclosed_sorted() {
    let mut d = new_dispatcher();
    let track_id = open_default(&mut d);
    let resp = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "point": { "tick": 480, "value": -9, "zeta": 1, "alpha": 2 }
        }),
    );
    assert_ne!(resp["status"], "success", "{resp}");
    let data = error_data(&resp);
    assert_eq!(data["reason"], "unknownPointField");
    assert_eq!(data["unsupportedFields"], json!(["alpha", "zeta"]));
    assert_eq!(data["unsupportedFieldsTotal"], 2);
    assert_eq!(data["field"], "point.alpha");
}

#[test]
fn valid_point_fields_still_write_including_nested_and_top_level_point_id() {
    let mut d = new_dispatcher();
    let track_id = open_default(&mut d);
    let ok = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "point": { "tick": 960, "value": -15, "curve": "Hold" }
        }),
    );
    assert_eq!(ok["status"], "success", "valid point must still work: {ok}");
    assert_eq!(ok["data"]["applied"], true, "{ok}");
    assert_eq!(history_ops(&mut d, &track_id), 1);

    // 支持集内的 pointId 两种写法仍然被接受。
    let nested_id = "01AAAAAAAAAAAAAAAAAAAAAAAA";
    let with_nested = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "point": { "tick": 1920, "value": -16, "pointId": nested_id }
        }),
    );
    assert_eq!(with_nested["status"], "success", "{with_nested}");
    let top_id = "01BBBBBBBBBBBBBBBBBBBBBBBB";
    let with_top = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "pointId": top_id,
            "point": { "tick": 2880, "value": -17 }
        }),
    );
    assert_eq!(with_top["status"], "success", "{with_top}");
    let lane = read_lane(&mut d, &track_id);
    let points = lane["data"]["lane"]["points"].as_array().expect("points");
    assert!(
        points
            .iter()
            .any(|p| p["id"] == nested_id && p["tick"] == 1920),
        "nested pointId kept: {lane}"
    );
    assert!(
        points
            .iter()
            .any(|p| p["id"] == top_id && p["tick"] == 2880),
        "top-level pointId kept: {lane}"
    );
}

#[test]
fn batch_points_share_unknown_key_rejection_and_index_field() {
    let mut d = new_dispatcher();
    let track_id = open_default(&mut d);
    let resp = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": [
                { "tick": 960, "value": -15 },
                { "tick": 1920, "value": -16, "locale": "en" }
            ]
        }),
    );
    assert_ne!(
        resp["status"], "success",
        "batch unknown key must reject: {resp}"
    );
    let data = error_data(&resp);
    assert_eq!(data["reason"], "unknownPointField", "{data}");
    assert_eq!(data["field"], "points[1].locale", "{data}");
    assert_eq!(data["pointIndex"], 1, "{data}");
    assert_eq!(
        history_ops(&mut d, &track_id),
        0,
        "atomic reject wrote nothing"
    );
    let lane = read_lane(&mut d, &track_id);
    assert_eq!(
        lane["data"]["lane"]["points"].as_array().map(Vec::len),
        Some(3)
    );
}
