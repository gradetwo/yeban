//! T-FIX-2020890 (ISS-MYB1UQBM-CF1B73): a rejected conflicting
//! DeviceParam address (`deviceIdSlotMismatch` /
//! `paramNameIndexMismatch`) must not yield a `nextStep` template that
//! mechanically deletes the rejected field while keeping the conflicting
//! `slotIndex` / `paramIndex`: replaying that template verbatim silently
//! writes the wrong device / parameter. The same template must not drop
//! the sole required field for `paramNameNotFound`, nor silently
//! substitute a writable value for `nonFiniteValue` /
//! `valueMustBeNumber`. Every such template keeps the original
//! arguments, is marked `needsReplacement`, and cannot be replayed
//! verbatim into a successful wrong-target write.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const DEV_A: &str = "01J8ZQ000000000000000000DA";
const DEV_B: &str = "01J8ZQ000000000000000000DB";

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
        "yeban-setparam-conflict-nextstep-{}-{seq}.yeban",
        std::process::id()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "Conflict" }),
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

/// Insert two filter devices (A then B), each cutoff_hz=1000,
/// resonance=0.5. Returns (slot_a, slot_b, cutoff_index).
fn two_filters(dispatcher: &mut Dispatcher, track_id: &str) -> (u64, u64, u64) {
    for id in [DEV_A, DEV_B] {
        let resp = edit(
            dispatcher,
            track_id,
            json!([{
                "kind": "insertDevice",
                "trackId": track_id,
                "device": {
                    "deviceId": id,
                    "name": "Filter",
                    "kind": "InternalEffect",
                    "params": [
                        { "name": "cutoff_hz", "value": 1000.0 },
                        { "name": "resonance", "value": 0.5 }
                    ]
                }
            }]),
        );
        assert_eq!(resp["status"], "success", "insert {id} failed: {resp}");
    }
    let (slot_a, cutoff_index) = device_slot_and_param(dispatcher, track_id, DEV_A, "cutoff_hz");
    let (slot_b, _) = device_slot_and_param(dispatcher, track_id, DEV_B, "cutoff_hz");
    (slot_a, slot_b, cutoff_index)
}

fn device_slot_and_param(
    dispatcher: &mut Dispatcher,
    track_id: &str,
    device_id: &str,
    param: &str,
) -> (u64, u64) {
    let state = call_tool(
        dispatcher,
        "yeban_query_engine_state",
        json!({ "trackId": track_id }),
    );
    assert_eq!(state["status"], "success", "engine state failed: {state}");
    let device = state["data"]["track"]["devices"]
        .as_array()
        .expect("devices array")
        .iter()
        .find(|d| d["deviceId"] == device_id)
        .unwrap_or_else(|| panic!("device {device_id} not on track: {state}"))
        .clone();
    let index = device["params"]
        .as_array()
        .expect("params array")
        .iter()
        .position(|p| p["name"] == param)
        .unwrap_or_else(|| panic!("param {param} missing: {device}"));
    (
        device["slotIndex"].as_u64().expect("slotIndex"),
        index as u64,
    )
}

fn param_value(dispatcher: &mut Dispatcher, track_id: &str, device_id: &str, param: &str) -> f64 {
    let state = call_tool(
        dispatcher,
        "yeban_query_engine_state",
        json!({ "trackId": track_id }),
    );
    state["data"]["track"]["devices"]
        .as_array()
        .expect("devices array")
        .iter()
        .find(|d| d["deviceId"] == device_id)
        .unwrap_or_else(|| panic!("device {device_id} not on track: {state}"))["params"]
        .as_array()
        .expect("params array")
        .iter()
        .find(|p| p["name"] == param)
        .unwrap_or_else(|| panic!("param {param} missing: {state}"))["value"]
        .as_f64()
        .expect("param value")
}

fn error_data(resp: &Value) -> Value {
    assert_ne!(resp["status"], "success", "call must reject: {resp}");
    resp["error"]["data"].clone()
}

/// The nextStep template must be marked non-replayable, and replaying
/// its arguments verbatim through the same tool must not succeed.
fn assert_template_not_replayable(dispatcher: &mut Dispatcher, tool: &str, data: &Value) {
    let next = &data["nextStep"];
    assert_eq!(
        next["needsReplacement"], true,
        "nextStep must be marked needsReplacement: {next}"
    );
    let arguments = next["arguments"].clone();
    assert!(
        arguments.is_object(),
        "nextStep must carry the original arguments: {next}"
    );
    let replay = call_tool(dispatcher, tool, arguments);
    assert_ne!(
        replay["status"], "success",
        "verbatim nextStep replay must not succeed: {replay}"
    );
}

#[test]
fn device_id_slot_mismatch_next_step_keeps_both_addresses() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let (slot_a, _slot_b, _cutoff) = two_filters(&mut dispatcher, &track_id);

    // Intended target B by identity, but slotIndex points at A.
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "deviceId": DEV_B, "slotIndex": slot_a,
            "paramName": "cutoff_hz", "value": 1234.0
        }]),
    );
    let data = error_data(&resp);
    assert_eq!(data["reason"], "deviceIdSlotMismatch", "data: {data}");
    let op = &data["nextStep"]["arguments"]["ops"][0];
    assert_eq!(
        op["deviceId"], DEV_B,
        "template must keep the original deviceId, not delete or placeholder it: {op}"
    );
    assert_eq!(
        op["slotIndex"], slot_a,
        "template must keep the conflicting slotIndex for the caller to resolve: {op}"
    );
    assert_template_not_replayable(&mut dispatcher, "yeban_edit_notes", &data);
    assert_eq!(
        param_value(&mut dispatcher, &track_id, DEV_A, "cutoff_hz"),
        1000.0,
        "replay must not write device A"
    );
    assert_eq!(
        param_value(&mut dispatcher, &track_id, DEV_B, "cutoff_hz"),
        1000.0,
        "replay must not write device B either"
    );
}

#[test]
fn param_name_index_mismatch_next_step_keeps_both_addresses() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let (slot_a, _slot_b, cutoff_index) = two_filters(&mut dispatcher, &track_id);

    // Notes surface: paramName resonance vs paramIndex of cutoff_hz.
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "deviceId": DEV_A, "paramIndex": cutoff_index,
            "paramName": "resonance", "value": 100.0
        }]),
    );
    let data = error_data(&resp);
    assert_eq!(data["reason"], "paramNameIndexMismatch", "data: {data}");
    let op = &data["nextStep"]["arguments"]["ops"][0];
    assert_eq!(
        op["paramName"], "resonance",
        "template keeps paramName: {op}"
    );
    assert_eq!(
        op["paramIndex"], cutoff_index,
        "template keeps paramIndex: {op}"
    );
    assert_template_not_replayable(&mut dispatcher, "yeban_edit_notes", &data);
    assert_eq!(
        param_value(&mut dispatcher, &track_id, DEV_A, "cutoff_hz"),
        1000.0,
        "replay must not write cutoff_hz"
    );

    // Automation surface: addressing fields are top-level, where the
    // generic template used to delete paramName and keep paramIndex.
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        json!({
            "trackId": track_id, "lane": "DeviceParam",
            "slotIndex": slot_a, "paramIndex": cutoff_index,
            "paramName": "resonance",
            "point": { "tick": 0, "value": 100.0 }
        }),
    );
    let data = error_data(&resp);
    assert_eq!(data["reason"], "paramNameIndexMismatch", "data: {data}");
    let args = &data["nextStep"]["arguments"];
    assert_eq!(
        args["paramName"], "resonance",
        "template must not delete paramName: {args}"
    );
    assert_eq!(
        args["paramIndex"], cutoff_index,
        "template keeps paramIndex: {args}"
    );
    assert_template_not_replayable(&mut dispatcher, "yeban_edit_automation", &data);
}

#[test]
fn param_name_not_found_next_step_keeps_required_name() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let (slot_a, _slot_b, _cutoff) = two_filters(&mut dispatcher, &track_id);

    // No paramIndex: deleting paramName would leave the template to
    // fall back to paramIndex 0 and write the wrong parameter.
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        json!({
            "trackId": track_id, "lane": "DeviceParam",
            "slotIndex": slot_a,
            "paramName": "no_such_param_xyz",
            "point": { "tick": 0, "value": 100.0 }
        }),
    );
    let data = error_data(&resp);
    assert_eq!(data["reason"], "paramNameNotFound", "data: {data}");
    let args = &data["nextStep"]["arguments"];
    assert_eq!(
        args["paramName"], "no_such_param_xyz",
        "template must not delete the sole parameter address: {args}"
    );
    assert_template_not_replayable(&mut dispatcher, "yeban_edit_automation", &data);
}

#[test]
fn bad_value_next_step_is_not_silently_writable() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let _ = two_filters(&mut dispatcher, &track_id);

    for (value, reason) in [
        (json!("0.9"), "valueMustBeNumber"),
        (json!(1e308), "nonFiniteValue"),
    ] {
        let resp = edit(
            &mut dispatcher,
            &track_id,
            json!([{
                "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
                "deviceId": DEV_A, "paramName": "resonance", "value": value
            }]),
        );
        let data = error_data(&resp);
        assert_eq!(data["reason"], reason, "data: {data}");
        let op = &data["nextStep"]["arguments"]["ops"][0];
        assert!(
            op.get("value").is_some(),
            "template must not delete the required value field: {op}"
        );
        assert_template_not_replayable(&mut dispatcher, "yeban_edit_notes", &data);
        assert_eq!(
            param_value(&mut dispatcher, &track_id, DEV_A, "resonance"),
            0.5,
            "replay must not write a substituted resonance value"
        );
    }
}
