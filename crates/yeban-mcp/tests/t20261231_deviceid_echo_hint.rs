//! T-FIX-2020538 (ISS-MY9ZVYAQ-925F9B / ISS-MY9ZW6P7-84A3B8): a malformed
//! `deviceId` must not be echoed back unbounded in the error detail, and
//! the `deviceNotFound` hint must point at the real device-id path
//! (`yeban_query_project` `project.tracks.<trackId>.devices[].id`), not
//! the nonexistent `yeban_query_engine_state` `tracks[].devices[]`.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const DEV_UNKNOWN: &str = "01J8ZQ000000000000000000DZ";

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

fn open_project(dispatcher: &mut Dispatcher) -> String {
    let path = std::env::temp_dir().join(format!(
        "yeban-deviceid-echo-hint-{}-{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "EchoHint" }),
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

fn edit(dispatcher: &mut Dispatcher, track_id: &str, ops: Value) -> Value {
    call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    )
}

fn error_data(resp: &Value) -> Value {
    if resp["error"]["data"].is_object() {
        resp["error"]["data"].clone()
    } else {
        panic!("no error data in response: {resp}");
    }
}

#[test]
fn malformed_device_id_echo_is_bounded_and_hint_points_at_real_path() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);

    // 200k-char malformed deviceId: rejection detail must stay bounded
    // (truncated echo + total length), not amplify the input back.
    let huge = "0".repeat(200_000);
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "deviceId": huge, "paramName": "cutoff_hz", "value": 999
        }]),
    );
    assert_ne!(resp["status"], "success", "malformed id must reject");
    let detail = error_data(&resp)["detail"]
        .as_str()
        .expect("detail string")
        .to_owned();
    assert!(
        detail.chars().count() < 300,
        "detail must be bounded, got {} chars",
        detail.chars().count()
    );
    assert!(
        detail.contains("200000"),
        "detail must disclose total input length: {detail}"
    );

    // removeDevice shares the same parse path.
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{ "kind": "removeDevice", "trackId": track_id, "deviceId": huge }]),
    );
    assert_ne!(resp["status"], "success", "malformed id must reject");
    let detail = error_data(&resp)["detail"]
        .as_str()
        .expect("detail string")
        .to_owned();
    assert!(
        detail.chars().count() < 300,
        "removeDevice detail must be bounded, got {} chars",
        detail.chars().count()
    );

    // Unknown (well-formed) deviceId: hint must name the real path.
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "deviceId": DEV_UNKNOWN, "paramName": "cutoff_hz", "value": 999
        }]),
    );
    assert_ne!(resp["status"], "success", "unknown id must reject: {resp}");
    let data = error_data(&resp);
    assert_eq!(data["reason"], "deviceNotFound", "data: {data}");
    let hint = data["hint"].as_str().expect("hint string");
    assert!(
        hint.contains("yeban_query_project") && hint.contains("project.tracks"),
        "hint must point at query_project tracks map: {hint}"
    );
    assert!(
        !hint.contains("tracks[].devices[]"),
        "hint must not cite the nonexistent engine-state path: {hint}"
    );
}
