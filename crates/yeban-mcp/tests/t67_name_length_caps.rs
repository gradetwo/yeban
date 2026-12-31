//! T-67 (ISS-MY81F4AY-8F894B): remaining display-name surfaces share the
//! 200-codepoint cap already enforced for track/clip/section renames
//! (T-FIX-2020299): addTrack creation, insertDevice / setDeviceName,
//! setScene, duplicateClip new name, and save_preset name. Overlong names
//! are loudly rejected without mutation; schemas expose maxLength=200;
//! error receipts must not echo an unbounded received name verbatim.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_raw(dispatcher: &mut Dispatcher, method: &str, params: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": method,
        "params": params,
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let resp = call_raw(
        dispatcher,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    );
    resp["result"].clone()
}

struct Fixture {
    track_id: String,
    clip_id: String,
    device_id: String,
}

fn setup(dispatcher: &mut Dispatcher) -> Fixture {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-t67-name-caps-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "Name Caps" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let track_id = q["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track");
    let created = call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "NamingTarget",
            "autoMerge": true,
            "ops": [{ "kind": "addNotes", "notes": [{ "startTick": 0, "pitch": 60, "durationTicks": 120 }] }]
        }),
    );
    assert_eq!(
        created["status"], "success",
        "create clip failed: {created}"
    );
    let clip_id = created["data"]["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let inserted = call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "insertDevice",
                "trackId": track_id,
                "device": { "name": "EQ", "kind": "InternalEffect", "bypassed": false, "params": [] }
            }]
        }),
    );
    assert_eq!(
        inserted["status"], "success",
        "insert device failed: {inserted}"
    );
    let device_id = inserted["data"]["insertedDeviceIds"][0]
        .as_str()
        .expect("insertedDeviceIds[0]")
        .to_owned();
    Fixture {
        track_id,
        clip_id,
        device_id,
    }
}

fn assert_name_too_long(kind: &str, resp: &Value) {
    let text = serde_json::to_string(resp).unwrap();
    assert_eq!(
        resp["status"], "error",
        "{kind} must reject 201-char name loudly: {text}"
    );
    assert!(
        text.contains("nameTooLong") && text.contains("200") && text.contains("201"),
        "{kind} error must name reason/limit/actual length: {text}"
    );
}

#[test]
fn overlong_names_rejected_on_remaining_surfaces() {
    let mut d = new_dispatcher();
    let fx = setup(&mut d);
    let long = "N".repeat(201);
    let scene_id = EntityId::new().to_canonical_string();

    let cases: Vec<(&str, Value)> = vec![
        (
            "addTrack",
            json!({ "autoMerge": true, "ops": [{ "kind": "addTrack", "name": long, "trackKind": "Midi" }] }),
        ),
        (
            "insertDevice",
            json!({ "autoMerge": true, "ops": [{
                "kind": "insertDevice", "trackId": fx.track_id,
                "device": { "name": long, "kind": "InternalEffect", "bypassed": false, "params": [] }
            }] }),
        ),
        (
            "setDeviceName",
            json!({ "autoMerge": true, "ops": [{
                "kind": "setDeviceName", "trackId": fx.track_id, "deviceId": fx.device_id, "name": long
            }] }),
        ),
        (
            "setScene",
            json!({ "autoMerge": true, "ops": [{
                "kind": "setScene",
                "scene": { "sceneId": scene_id, "create": true, "name": long }
            }] }),
        ),
        (
            "duplicateClip",
            json!({ "autoMerge": true, "clipId": fx.clip_id, "ops": [{
                "kind": "duplicateClip", "name": long
            }] }),
        ),
    ];
    for (kind, args) in cases {
        let resp = call_tool(&mut d, "yeban_edit_notes", args);
        assert_name_too_long(kind, &resp);
    }

    // save_preset name: top-level param cap and/or runtime guard, loud either way.
    // Top-level param length violations surface as an RPC-level error
    // (result is null), so assert on the whole envelope.
    let resp = call_raw(
        &mut d,
        "tools/call",
        json!({
            "name": "yeban_save_preset",
            "arguments": { "trackId": fx.track_id, "name": long, "scope": "track" }
        }),
    );
    let text = serde_json::to_string(&resp).unwrap();
    assert!(
        resp["result"]["status"] == "error" || resp.get("error").is_some(),
        "save_preset long name must error: {text}"
    );
    assert!(
        text.contains("200"),
        "save_preset error must name the 200 limit: {text}"
    );
}

#[test]
fn names_at_exact_boundary_still_pass() {
    let mut d = new_dispatcher();
    let fx = setup(&mut d);
    let exact = "轨".repeat(200);
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [
            { "kind": "addTrack", "name": exact, "trackKind": "Midi" },
            { "kind": "setDeviceName", "trackId": fx.track_id, "deviceId": fx.device_id, "name": exact },
        ] }),
    );
    assert_eq!(
        resp["status"], "success",
        "200-char names must pass: {resp}"
    );
}

#[test]
fn error_receipt_does_not_echo_unbounded_received_name() {
    let mut d = new_dispatcher();
    let _fx = setup(&mut d);
    // 5001 chars incl. NUL: rejected by the non-empty/control guard; the
    // receipt must not echo the whole received string back.
    let bad = format!("{}\u{0}", "x".repeat(5000));
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [{ "kind": "addTrack", "name": bad, "trackKind": "Midi" }] }),
    );
    let text = serde_json::to_string(&resp).unwrap();
    assert_eq!(
        resp["status"], "error",
        "control-char name rejected: {text}"
    );
    assert!(
        text.len() < 4000,
        "error receipt must truncate received echo, got {} bytes",
        text.len()
    );
}

#[test]
fn schemas_expose_max_length_on_remaining_surfaces() {
    let mut d = new_dispatcher();
    let listed = call_raw(&mut d, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    let tool = |name: &str| {
        tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("{name} tool missing"))
    };
    let branches = tool("yeban_edit_notes")["inputSchema"]["properties"]["ops"]["items"]["oneOf"]
        .as_array()
        .expect("ops oneOf branches");
    let branch = |kind: &str| {
        branches
            .iter()
            .find(|b| b["properties"]["kind"]["const"] == kind)
            .unwrap_or_else(|| panic!("{kind} branch missing"))
    };
    let max_length = |value: &Value| value.get("maxLength").and_then(Value::as_u64);
    assert_eq!(
        max_length(&branch("addTrack")["properties"]["name"]),
        Some(200),
        "addTrack name schema"
    );
    assert_eq!(
        max_length(&branch("setDeviceName")["properties"]["name"]),
        Some(200),
        "setDeviceName name schema"
    );
    assert_eq!(
        max_length(&branch("duplicateClip")["properties"]["name"]),
        Some(200),
        "duplicateClip name schema"
    );
    assert_eq!(
        max_length(&branch("insertDevice")["properties"]["device"]["properties"]["name"]),
        Some(200),
        "insertDevice device.name schema"
    );
    assert_eq!(
        max_length(&branch("setScene")["properties"]["scene"]["properties"]["name"]),
        Some(200),
        "setScene scene.name schema"
    );
    assert_eq!(
        max_length(&tool("yeban_save_preset")["inputSchema"]["properties"]["name"]),
        Some(200),
        "save_preset name schema"
    );
}
