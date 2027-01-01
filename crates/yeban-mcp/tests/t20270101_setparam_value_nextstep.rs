//! T-FIX-2021068 (ISS-MYBXLOTY-188650): a non-number `setParam`
//! `value` ("NaN" string or null) rejects `valueMustBeNumber`, but
//! its `nextStep` must not guess a concrete 0 and call it a legal
//! value: replaying that template wrote an unrequested 0 dB for
//! TrackVolume, while 0 is still out of range for a DeviceParam
//! `cutoff_hz` (20..=20000). The same scalar-repair rule covers
//! `yeban_edit_automation` `point.value` (T-FIX-2021064): type
//! errors keep the original arguments, are marked
//! `needsReplacement`, and cannot be replayed verbatim into a
//! successful write.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const DEV: &str = "01J8ZQ000000000000000000DA";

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
        "yeban-setparam-value-nextstep-{}-{seq}.yeban",
        std::process::id()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "ValueNext" }),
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
    assert_ne!(resp["status"], "success", "call must reject: {resp}");
    resp["error"]["data"].clone()
}

fn volume_db(dispatcher: &mut Dispatcher, track_id: &str) -> f64 {
    let queried = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    queried["data"]["project"]["tracks"][track_id]["volume_db"]
        .as_f64()
        .expect("volume_db")
}

fn insert_filter(dispatcher: &mut Dispatcher, track_id: &str) -> u64 {
    let resp = edit(
        dispatcher,
        track_id,
        json!([{
            "kind": "insertDevice",
            "trackId": track_id,
            "device": {
                "deviceId": DEV,
                "name": "Filter",
                "kind": "InternalEffect",
                "params": [
                    { "name": "cutoff_hz", "value": 1000.0 },
                    { "name": "resonance", "value": 0.5 }
                ]
            }
        }]),
    );
    assert_eq!(resp["status"], "success", "insert failed: {resp}");
    let state = call_tool(
        dispatcher,
        "yeban_query_engine_state",
        json!({ "trackId": track_id }),
    );
    state["data"]["track"]["devices"]
        .as_array()
        .expect("devices array")
        .iter()
        .find(|d| d["deviceId"] == DEV)
        .unwrap_or_else(|| panic!("device not on track: {state}"))["slotIndex"]
        .as_u64()
        .expect("slotIndex")
}

fn cutoff_hz(dispatcher: &mut Dispatcher, track_id: &str) -> f64 {
    let state = call_tool(
        dispatcher,
        "yeban_query_engine_state",
        json!({ "trackId": track_id }),
    );
    state["data"]["track"]["devices"]
        .as_array()
        .expect("devices array")
        .iter()
        .find(|d| d["deviceId"] == DEV)
        .unwrap_or_else(|| panic!("device not on track: {state}"))["params"]
        .as_array()
        .expect("params array")
        .iter()
        .find(|p| p["name"] == "cutoff_hz")
        .unwrap_or_else(|| panic!("cutoff_hz missing: {state}"))["value"]
        .as_f64()
        .expect("cutoff value")
}

/// The template must not claim a guessed 0 is legal, must be marked
/// non-replayable, and replaying it verbatim must not succeed.
fn assert_no_guessed_zero(
    dispatcher: &mut Dispatcher,
    tool: &str,
    data: &Value,
    template_value: &Value,
) {
    let next = &data["nextStep"];
    assert_eq!(
        next["needsReplacement"], true,
        "nextStep must be marked needsReplacement: {next}"
    );
    let action = next["action"].as_str().unwrap_or("");
    assert!(
        !action.contains("legal value 0"),
        "nextStep must not claim 0 is a legal value: {action}"
    );
    assert!(
        !template_value.is_number(),
        "template must not substitute a replayable number for a type error: {next}"
    );
    let replay = call_tool(dispatcher, tool, next["arguments"].clone());
    assert_ne!(
        replay["status"], "success",
        "verbatim nextStep replay must not succeed: {replay}"
    );
}

#[test]
fn setparam_track_volume_non_number_next_step_not_writable_zero() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let seed = edit(
        &mut dispatcher,
        &track_id,
        json!([{ "kind": "setParam", "trackId": track_id, "lane": "TrackVolume", "value": -12.0 }]),
    );
    assert_eq!(seed["status"], "success", "seed volume: {seed}");

    for value in [json!("NaN"), Value::Null] {
        let resp = edit(
            &mut dispatcher,
            &track_id,
            json!([{ "kind": "setParam", "trackId": track_id, "lane": "TrackVolume", "value": value }]),
        );
        let data = error_data(&resp);
        assert_eq!(data["reason"], "valueMustBeNumber", "data: {data}");
        assert_eq!(data["stateChanged"], false, "data: {data}");
        let template_value = data["nextStep"]["arguments"]["ops"][0]["value"].clone();
        assert_no_guessed_zero(&mut dispatcher, "yeban_edit_notes", &data, &template_value);
        assert_eq!(
            volume_db(&mut dispatcher, &track_id),
            -12.0,
            "replay must not write an unrequested 0 dB"
        );
    }
}

#[test]
fn setparam_device_param_cutoff_non_number_next_step_not_out_of_range_zero() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let _slot = insert_filter(&mut dispatcher, &track_id);

    for value in [json!("NaN"), Value::Null] {
        let resp = edit(
            &mut dispatcher,
            &track_id,
            json!([{
                "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
                "deviceId": DEV, "paramName": "cutoff_hz", "value": value
            }]),
        );
        let data = error_data(&resp);
        assert_eq!(data["reason"], "valueMustBeNumber", "data: {data}");
        let template_value = data["nextStep"]["arguments"]["ops"][0]["value"].clone();
        assert_no_guessed_zero(&mut dispatcher, "yeban_edit_notes", &data, &template_value);
        assert_eq!(
            cutoff_hz(&mut dispatcher, &track_id),
            1000.0,
            "replay must not move cutoff_hz"
        );
    }
}

#[test]
fn automation_point_non_number_next_step_shares_scalar_rule() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let slot = insert_filter(&mut dispatcher, &track_id);

    // TrackVolume point: a guessed in-range number would replay into
    // an unrequested automation write.
    for value in [json!("NaN"), Value::Null] {
        let resp = call_tool(
            &mut dispatcher,
            "yeban_edit_automation",
            json!({
                "trackId": track_id, "lane": "TrackVolume",
                "point": { "tick": 0, "value": value }
            }),
        );
        let data = error_data(&resp);
        assert_eq!(data["reason"], "valueMustBeNumber", "data: {data}");
        let template_value = data["nextStep"]["arguments"]["point"]["value"].clone();
        assert_no_guessed_zero(
            &mut dispatcher,
            "yeban_edit_automation",
            &data,
            &template_value,
        );
    }

    // DeviceParam cutoff point: a guessed 0 is outside 20..=20000.
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        json!({
            "trackId": track_id, "lane": "DeviceParam",
            "slotIndex": slot, "paramName": "cutoff_hz",
            "point": { "tick": 0, "value": "NaN" }
        }),
    );
    let data = error_data(&resp);
    let template_value = data["nextStep"]["arguments"]["point"]["value"].clone();
    assert_no_guessed_zero(
        &mut dispatcher,
        "yeban_edit_automation",
        &data,
        &template_value,
    );
    assert_eq!(cutoff_hz(&mut dispatcher, &track_id), 1000.0);
}
