//! T-FIX-2021027 (ISS-MYBOWMSO-B0FEB5): a DeviceParam `setParam` delta
//! that leaves the legal range clamps to the boundary; the clamp must be
//! disclosed in `warnings` (and therefore in the summary text and
//! `structuredContent` facts), not only inside the nested
//! `resolvedParams` array that scalar-fact surfaces never show.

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

fn clamp_warning(response: &Value) -> Option<Value> {
    response["result"]["data"]["warnings"]
        .as_array()
        .and_then(|warnings| {
            warnings
                .iter()
                .find(|w| w["code"] == "setParamDeltaClamped")
                .cloned()
        })
}

fn assert_close(actual: &Value, expected: f64, what: &str) {
    let value = actual
        .as_f64()
        .unwrap_or_else(|| panic!("{what} not a number: {actual}"));
    assert!(
        (value - expected).abs() < 1e-6,
        "{what}: {value} != {expected}"
    );
}

#[test]
fn device_delta_clamp_warns_on_every_receipt_surface() {
    let mut dispatcher = new_dispatcher();
    let path = std::env::temp_dir().join(format!(
        "yeban-setparam-delta-clamp-{}-{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    assert_success(&call_raw(
        &mut dispatcher,
        "open",
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "Delta Clamp" }),
    ));
    assert_success(&edit(
        &mut dispatcher,
        "add-track",
        json!([{ "kind": "addTrack", "name": "Keys", "trackKind": "Midi" }]),
    ));
    let queried = call_raw(
        &mut dispatcher,
        "q-tracks",
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let track = queried["result"]["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| {
            tracks
                .iter()
                .find(|(_, track)| track["name"] == "Keys")
                .map(|(id, _)| id.clone())
        })
        .expect("Keys track");
    let inserted = edit(
        &mut dispatcher,
        "insert",
        json!([{
            "kind": "insertDevice", "trackId": track,
            "device": { "name": "Reverb", "kind": "InternalEffect",
                        "params": [{ "name": "reverb_size", "value": 0.45 }] }
        }]),
    );
    assert_success(&inserted);
    let device_id = inserted["result"]["data"]["insertedDeviceIds"][0]
        .as_str()
        .expect("insertedDeviceIds[0]")
        .to_owned();

    // 0.45 + 0.9 = 1.35 > 1.0: clamps to 1.0 and must say so in
    // warnings, the summary text, and structuredContent facts.
    let response = edit(
        &mut dispatcher,
        "delta-over",
        json!([{ "kind": "setParam", "lane": "DeviceParam", "trackId": track,
                 "deviceId": device_id, "paramName": "reverb_size", "delta": 0.9 }]),
    );
    assert_success(&response);
    let warning = clamp_warning(&response)
        .unwrap_or_else(|| panic!("clamp warning missing: {}", response["result"]["data"]));
    assert_eq!(warning["lane"], "DeviceParam", "warning: {warning}");
    assert_eq!(warning["paramName"], "reverb_size", "warning: {warning}");
    assert_eq!(warning["deviceId"], device_id, "warning: {warning}");
    assert_close(&warning["previousValue"], 0.45, "previousValue");
    assert_close(&warning["delta"], 0.9, "delta");
    assert_close(&warning["requestedValue"], 1.35, "requestedValue");
    assert_close(&warning["appliedValue"], 1.0, "appliedValue");
    let facts = &response["result"]["structuredContent"];
    assert!(
        facts["warningCodes"]
            .as_str()
            .is_some_and(|codes| codes.contains("setParamDeltaClamped")),
        "structuredContent must disclose the clamp: {facts}"
    );
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .expect("summary text");
    assert!(
        text.contains("setParamDeltaClamped"),
        "summary text must disclose the clamp: {text}"
    );
    let echoes = response["result"]["data"]["resolvedParams"]
        .as_array()
        .expect("resolvedParams");
    assert_eq!(echoes[0]["clamped"], true, "echo: {}", echoes[0]);
    assert_eq!(echoes[0]["appliedValue"], 1.0, "echo: {}", echoes[0]);

    // 1.0 - 5.0 = -4.0 < 0.0: clamps to 0.0, same disclosure.
    let response = edit(
        &mut dispatcher,
        "delta-under",
        json!([{ "kind": "setParam", "lane": "DeviceParam", "trackId": track,
                 "deviceId": device_id, "paramName": "reverb_size", "delta": -5.0 }]),
    );
    assert_success(&response);
    let warning = clamp_warning(&response)
        .unwrap_or_else(|| panic!("clamp warning missing: {}", response["result"]["data"]));
    assert_close(&warning["previousValue"], 1.0, "previousValue");
    assert_close(&warning["requestedValue"], -4.0, "requestedValue");
    assert_close(&warning["appliedValue"], 0.0, "appliedValue");

    // In-range delta stays a plain success: no clamp warning.
    let response = edit(
        &mut dispatcher,
        "delta-in-range",
        json!([{ "kind": "setParam", "lane": "DeviceParam", "trackId": track,
                 "deviceId": device_id, "paramName": "reverb_size", "delta": 0.15 }]),
    );
    assert_success(&response);
    assert!(
        clamp_warning(&response).is_none(),
        "in-range delta must not warn: {}",
        response["result"]["data"]["warnings"]
    );

    // Already at the boundary: the clamped delta compiles to a no-op,
    // but the clamp must still be disclosed beside the noOp warning.
    assert_success(&edit(
        &mut dispatcher,
        "set-boundary",
        json!([{ "kind": "setParam", "lane": "DeviceParam", "trackId": track,
                 "deviceId": device_id, "paramName": "reverb_size", "value": 1.0 }]),
    ));
    let response = edit(
        &mut dispatcher,
        "delta-at-boundary",
        json!([{ "kind": "setParam", "lane": "DeviceParam", "trackId": track,
                 "deviceId": device_id, "paramName": "reverb_size", "delta": 0.9 }]),
    );
    assert_success(&response);
    assert_eq!(
        response["result"]["data"]["applied"], false,
        "at-boundary clamp is a no-op: {}",
        response["result"]["data"]
    );
    let warning = clamp_warning(&response)
        .unwrap_or_else(|| panic!("clamp warning missing: {}", response["result"]["data"]));
    assert_close(&warning["previousValue"], 1.0, "previousValue");
    assert_close(&warning["requestedValue"], 1.9, "requestedValue");
    assert_close(&warning["appliedValue"], 1.0, "appliedValue");
}
