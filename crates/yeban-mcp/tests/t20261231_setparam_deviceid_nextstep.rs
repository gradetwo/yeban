//! T-FIX-2020746 (ISS-MYAG7HZP-8E6D66): `setParam` `lane=DeviceParam`
//! with a malformed `deviceId` rejects loudly, but the recovery
//! `nextStep` must not claim a default device applies or suggest an
//! unaddressed replay (that immediately fails `deviceAddressRequired`).
//! It must guide supplying a valid `deviceId` or `slotIndex`. The
//! served `tools/list` schema must also carry descriptions for the
//! four addressing fields stating the actual contract.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools;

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
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-setparam-deviceid-nextstep-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "NextStep" }),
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

#[test]
fn invalid_device_id_next_step_guides_supplying_address() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "autoMerge": true,
            "ops": [{
                "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
                "deviceId": "short", "paramName": "cutoff_hz", "value": 999
            }]
        }),
    );
    assert_ne!(
        resp["status"], "success",
        "malformed id must reject: {resp}"
    );
    assert_eq!(
        resp["error"]["code"], "INVALID_PARAMETER_RANGE",
        "resp: {resp}"
    );
    let next = &resp["error"]["data"]["nextStep"];
    let action = next["action"].as_str().expect("nextStep action");
    assert!(
        !action.contains("default applies"),
        "nextStep must not claim a default device applies: {action}"
    );
    assert!(
        action.contains("deviceId") && action.contains("slotIndex"),
        "nextStep must guide supplying deviceId or slotIndex: {action}"
    );
    assert!(
        action.contains("26") && action.contains("ULID"),
        "nextStep must state the deviceId shape: {action}"
    );
    assert!(
        action.contains("yeban_query_project") || action.contains("yeban_query_engine_state"),
        "nextStep must say where to list devices: {action}"
    );
    // The template must not be an unaddressed DeviceParam replay.
    let op = &next["arguments"]["ops"][0];
    assert!(
        op.get("deviceId").is_some() || op.get("slotIndex").is_some(),
        "nextStep template must keep device addressing (placeholder ok): {next}"
    );
    assert_ne!(
        op["deviceId"], "short",
        "nextStep must not echo the rejected deviceId: {next}"
    );
}

#[test]
fn set_param_schema_addressing_fields_have_descriptions() {
    let catalog = tools::catalog();
    let tool = catalog["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .find(|tool| tool["name"] == "yeban_edit_notes")
        .expect("yeban_edit_notes in catalog");
    let branches = tool["inputSchema"]["properties"]["ops"]["items"]["oneOf"]
        .as_array()
        .expect("ops oneOf branches");
    let branch = branches
        .iter()
        .find(|branch| branch["properties"]["kind"]["const"] == "setParam")
        .expect("setParam branch");
    let props = &branch["properties"];
    for field in ["deviceId", "paramName", "paramIndex", "slotIndex"] {
        let description = props[field]["description"]
            .as_str()
            .unwrap_or_else(|| panic!("setParam {field} must have a description: {props}"));
        assert!(
            !description.trim().is_empty(),
            "setParam {field} description must be non-empty"
        );
    }
    let device_id = props["deviceId"]["description"].as_str().unwrap();
    assert!(
        device_id.contains("slotIndex"),
        "deviceId description must state the slotIndex alternative: {device_id}"
    );
    let slot_index = props["slotIndex"]["description"].as_str().unwrap();
    assert!(
        slot_index.contains("deviceId"),
        "slotIndex description must state the deviceId alternative: {slot_index}"
    );
    let param_name = props["paramName"]["description"].as_str().unwrap();
    assert!(
        param_name.contains("paramIndex"),
        "paramName description must state the paramIndex alternative: {param_name}"
    );
    let param_index = props["paramIndex"]["description"].as_str().unwrap();
    assert!(
        param_index.contains("paramName"),
        "paramIndex description must state the paramName alternative: {param_index}"
    );
}
