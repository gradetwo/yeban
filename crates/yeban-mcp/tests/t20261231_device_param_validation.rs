//! T-FIX-2020549 regressions: device parameter validation and addressing
//! disclosure (ISS-MY9WD7HN-446BE2 delta clamp, ISS-MY9VVKH9-C2C327
//! duplicate param names, ISS-MY9VL429-18D04C osc wave docs,
//! ISS-MY9V9TLX-C4F256 moveDevice slot interval, ISS-MY9SGEVT-AAE0F6
//! param unit validation).

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_raw(dispatcher: &mut Dispatcher, id: &str, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
    .to_string();
    let response = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(&response).expect("serialize response")
}

fn edit(dispatcher: &mut Dispatcher, id: &str, ops: Value) -> Value {
    call_raw(
        dispatcher,
        id,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": ops }),
    )
}

fn assert_success(response: &Value) {
    assert_eq!(
        response["result"]["status"],
        "success",
        "edit failed: {}",
        &response.to_string()[..2000.min(response.to_string().len())]
    );
}

fn error_data(response: &Value) -> &Value {
    if response["result"]["error"]["data"].is_object() {
        &response["result"]["error"]["data"]
    } else if response["error"]["data"].is_object() {
        &response["error"]["data"]
    } else {
        panic!(
            "no error data in response: {}",
            &response.to_string()[..2000.min(response.to_string().len())]
        );
    }
}

fn open_one_track(dispatcher: &mut Dispatcher) -> String {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-device-param-validation-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_raw(
        dispatcher,
        "open",
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "Device Param Validation" }),
    );
    assert_success(&opened);
    assert_success(&edit(
        dispatcher,
        "add-track",
        json!([{ "kind": "addTrack", "name": "Keys", "trackKind": "Midi" }]),
    ));
    let queried = call_raw(
        dispatcher,
        "q-tracks",
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    queried["result"]["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| {
            tracks
                .iter()
                .find(|(_, track)| track["name"] == "Keys")
                .map(|(id, _)| id.clone())
        })
        .expect("Keys track")
}

fn insert_device(track_id: &str, params: Value) -> Value {
    json!([{
        "kind": "insertDevice", "trackId": track_id,
        "device": { "name": "FX", "kind": "InternalEffect", "params": params }
    }])
}

#[test]
fn device_delta_clamps_and_echo_discloses() {
    let mut dispatcher = new_dispatcher();
    let track = open_one_track(&mut dispatcher);
    assert_success(&edit(
        &mut dispatcher,
        "insert",
        insert_device(&track, json!([{ "name": "eq_low_gain", "value": 23.0 }])),
    ));
    // eq_low_gain range tops at 24 dB: +5 delta clamps to 24, disclosed.
    let response = edit(
        &mut dispatcher,
        "delta-clamp",
        json!([{ "kind": "setParam", "trackId": track, "lane": "DeviceParam",
                 "slotIndex": 0, "paramName": "eq_low_gain", "delta": 5.0 }]),
    );
    assert_success(&response);
    let echoes = response["result"]["data"]["resolvedParams"]
        .as_array()
        .expect("resolvedParams");
    assert_eq!(echoes.len(), 1, "echoes: {echoes:?}");
    assert_eq!(echoes[0]["clamped"], true, "echo: {}", echoes[0]);
    assert_eq!(echoes[0]["requestedValue"], 28.0, "echo: {}", echoes[0]);
    assert_eq!(echoes[0]["appliedValue"], 24.0, "echo: {}", echoes[0]);
    // T-FIX-2020578：resolvedParams 同时回显写入前值与请求的 delta。
    assert_eq!(echoes[0]["previousValue"], 23.0, "echo: {}", echoes[0]);
    assert_eq!(echoes[0]["delta"], 5.0, "echo: {}", echoes[0]);
    // Absolute out-of-range still rejects.
    let response = edit(
        &mut dispatcher,
        "abs-oob",
        json!([{ "kind": "setParam", "trackId": track, "lane": "DeviceParam",
                 "slotIndex": 0, "paramName": "eq_low_gain", "value": 25.0 }]),
    );
    assert_ne!(response["result"]["status"], "success");
}

#[test]
fn insert_device_rejects_duplicate_param_names() {
    let mut dispatcher = new_dispatcher();
    let track = open_one_track(&mut dispatcher);
    let response = edit(
        &mut dispatcher,
        "dup",
        insert_device(
            &track,
            json!([
                { "name": "crush_bits", "value": 4.0 },
                { "name": "crush_bits", "value": 16.0 }
            ]),
        ),
    );
    let data = error_data(&response);
    assert_eq!(data["reason"], "duplicateDeviceParam", "data: {data}");
    // Alias + canonical spelling of the same parameter is also a duplicate.
    let response = edit(
        &mut dispatcher,
        "dup-alias",
        insert_device(
            &track,
            json!([
                { "name": "input_gain", "value": 1.0 },
                { "name": "input_gain_db", "value": 2.0 }
            ]),
        ),
    );
    let data = error_data(&response);
    assert_eq!(data["reason"], "duplicateDeviceParam", "data: {data}");
}

#[test]
fn insert_device_validates_param_unit() {
    let mut dispatcher = new_dispatcher();
    let track = open_one_track(&mut dispatcher);
    // Wrong unit for a recognised parameter rejects with the canonical unit.
    let response = edit(
        &mut dispatcher,
        "unit-mismatch",
        insert_device(
            &track,
            json!([{ "name": "input_gain_db", "value": 3.0, "unit": "Hz" }]),
        ),
    );
    let data = error_data(&response);
    assert_eq!(data["reason"], "deviceParamUnitMismatch", "data: {data}");
    assert_eq!(data["expectedUnit"], "dB", "data: {data}");
    // Canonical unit and omitted unit both pass.
    assert_success(&edit(
        &mut dispatcher,
        "unit-ok",
        insert_device(
            &track,
            json!([{ "name": "input_gain_db", "value": 3.0, "unit": "dB" }]),
        ),
    ));
    // Control characters and over-long units on unrecognised names reject.
    let response = edit(
        &mut dispatcher,
        "unit-ctrl",
        insert_device(
            &track,
            json!([{ "name": "mystery_knob", "value": 1.0, "unit": "a\u{1}b" }]),
        ),
    );
    assert_eq!(error_data(&response)["reason"], "deviceParamUnitInvalid");
    let response = edit(
        &mut dispatcher,
        "unit-long",
        insert_device(
            &track,
            json!([{ "name": "mystery_knob", "value": 1.0, "unit": "x".repeat(5000) }]),
        ),
    );
    assert_eq!(error_data(&response)["reason"], "deviceParamUnitInvalid");
}

#[test]
fn move_device_slot_out_of_range_reports_true_interval() {
    let mut dispatcher = new_dispatcher();
    let track = open_one_track(&mut dispatcher);
    assert_success(&edit(
        &mut dispatcher,
        "insert-a",
        insert_device(&track, json!([{ "name": "eq_low_gain", "value": 1.0 }])),
    ));
    assert_success(&edit(
        &mut dispatcher,
        "insert-b",
        insert_device(&track, json!([{ "name": "eq_mid_gain", "value": 1.0 }])),
    ));
    let response = edit(
        &mut dispatcher,
        "move-oob",
        json!([{ "kind": "moveDevice", "trackId": track, "fromSlot": 0, "toSlot": 5 }]),
    );
    let data = error_data(&response);
    assert_eq!(data["reason"], "slotOutOfRange", "data: {data}");
    assert_eq!(data["field"], "toSlot", "data: {data}");
    assert_eq!(data["max"], 1, "two devices => valid slots 0..=1: {data}");
    assert_eq!(data["received"], 5, "data: {data}");
    assert!(
        data["nextStep"]["action"]
            .as_str()
            .is_some_and(|action| action.contains("0..=1")),
        "nextStep names the true interval: {data}"
    );
}

#[test]
fn osc_wave_docs_cover_full_range() {
    let mut dispatcher = new_dispatcher();
    let line = json!({ "jsonrpc": "2.0", "id": "list", "method": "tools/list" }).to_string();
    let response = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let text = serde_json::to_value(&response)
        .expect("serialize")
        .to_string();
    assert!(
        text.contains("8=triangle") && text.contains("osc1/2_wave 整数 0..=8"),
        "tools/list must document osc wave 0..=8 with names"
    );
    assert!(
        !text.contains("osc1/2_wave 整数 0..=4"),
        "stale 0..=4 doc must be gone"
    );
}
