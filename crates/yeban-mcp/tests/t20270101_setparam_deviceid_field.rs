//! T-FIX-2021189 (ISS-MYC8EX2K-526CB8): a `setParam` op with an illegal
//! `deviceId` must name the offending field in the structured error
//! metadata (`field: "deviceId"`, like the `deviceNotFound` branch),
//! `trackIdRequired` must carry `field: "trackId"`, and the placeholder
//! warning in `nextStep.action` must appear exactly once.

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

/// Open a fresh project and return one non-master track id.
fn open_track(dispatcher: &mut Dispatcher) -> String {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-t2021189-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "T2021189" }),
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
fn set_param_illegal_device_id_names_field_and_warns_once() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_track(&mut dispatcher);
    for bad in [json!(""), json!("   "), json!(null), json!(12345)] {
        let resp = call_tool(
            &mut dispatcher,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{
                    "kind": "setParam",
                    "trackId": track_id,
                    "lane": "DeviceParam",
                    "deviceId": bad,
                    "paramName": "input_gain_db",
                    "value": -5.0
                }]
            }),
        );
        assert_ne!(resp["status"], "success", "{resp}");
        let data = &resp["error"]["data"];
        assert_eq!(resp["error"]["code"], "INVALID_PARAMETER_RANGE", "{resp}");
        assert_eq!(
            data["field"], "deviceId",
            "illegal deviceId must name the field: {resp}"
        );
        let next = &data["nextStep"];
        assert_eq!(next["needsReplacement"], json!(true), "{resp}");
        assert_eq!(next["placeholders"], json!(["ops[0].deviceId"]), "{resp}");
        assert_eq!(
            next["arguments"]["ops"][0]["deviceId"], "<replace>",
            "{resp}"
        );
        let action = next["action"].as_str().unwrap_or_default();
        assert_eq!(
            action.matches("必须替换成真实值后才能调用").count(),
            1,
            "placeholder warning must appear exactly once: {action}"
        );
    }
}

#[test]
fn track_id_required_names_field() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_track(&mut dispatcher);
    // Envelope form: op carries no trackId and neither does the call.
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setParam", "lane": "TrackVolume", "value": -5.0 }]
        }),
    );
    assert_ne!(resp["status"], "success", "{resp}");
    assert_eq!(resp["error"]["data"]["reason"], "trackIdRequired", "{resp}");
    assert_eq!(
        resp["error"]["data"]["field"], "trackId",
        "trackIdRequired must name the field: {resp}"
    );
    // Device form: the missing address is the op's own trackId.
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "removeDevice", "deviceId": track_id }]
        }),
    );
    assert_ne!(resp["status"], "success", "{resp}");
    assert_eq!(resp["error"]["data"]["reason"], "trackIdRequired", "{resp}");
    assert_eq!(
        resp["error"]["data"]["field"], "ops[0].trackId",
        "device-form trackIdRequired must name ops[0].trackId: {resp}"
    );
}
