//! T-FIX-2021034 (ISS-MYBS7CT1-ECF554): a TrackVolume / TrackPan
//! `setParam` delta that clamps to the boundary must disclose the clamp
//! in `resolvedParams[]` (lane / trackId / previousValue / appliedValue /
//! requestedValue / clamped / delta) and carry `clamped` + `previousValue`
//! on the `setParamDeltaClamped` warning, exactly like DeviceParam
//! (T-FIX-2021027). Unclamped delta and absolute `value` writes echo the
//! same per-parameter shape without the clamp fields.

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

fn sole_echo(response: &Value) -> Value {
    let data = &response["result"]["data"];
    assert_eq!(
        data["resolvedParamsCount"], 1,
        "resolvedParamsCount: {data}"
    );
    data["resolvedParams"][0].clone()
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

fn assert_clamped_echo(
    response: &Value,
    lane: &str,
    track: &str,
    previous: f64,
    applied: f64,
    delta: f64,
) {
    let echo = sole_echo(response);
    assert_eq!(echo["lane"], lane, "echo: {echo}");
    assert_eq!(echo["trackId"], track, "echo: {echo}");
    assert_close(&echo["previousValue"], previous, "echo previousValue");
    assert_close(&echo["appliedValue"], applied, "echo appliedValue");
    assert_eq!(echo["clamped"], true, "echo: {echo}");
    assert!(
        echo["requestedValue"].as_f64().is_some_and(|v| {
            (v - (previous + delta)).abs() <= (previous + delta).abs() * 1e-6 + 1e-6
        }),
        "echo requestedValue: {echo}"
    );
    assert!(
        echo["delta"]
            .as_f64()
            .is_some_and(|v| (v - delta).abs() <= delta.abs() * 1e-6 + 1e-6),
        "echo delta: {echo}"
    );
    let warning = clamp_warning(response)
        .unwrap_or_else(|| panic!("clamp warning missing: {}", response["result"]["data"]));
    assert_eq!(warning["lane"], lane, "warning: {warning}");
    assert_eq!(warning["trackId"], track, "warning: {warning}");
    assert_eq!(warning["clamped"], true, "warning: {warning}");
    assert_close(&warning["previousValue"], previous, "warning previousValue");
    assert_close(&warning["appliedValue"], applied, "warning appliedValue");
    assert!(
        warning["requestedValue"].as_f64().is_some(),
        "warning requestedValue: {warning}"
    );
}

#[test]
fn track_volume_and_pan_delta_clamp_echoes_like_device_param() {
    let mut dispatcher = new_dispatcher();
    let path = std::env::temp_dir().join(format!(
        "yeban-setparam-track-clamp-{}-{}.yeban",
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
        json!({ "create": true, "path": path.display().to_string(), "title": "Track Clamp" }),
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

    // Absolute value mode echoes previous/applied with no delta/clamp keys.
    let response = edit(
        &mut dispatcher,
        "vol-value",
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "value": -18.0 }]),
    );
    assert_success(&response);
    let echo = sole_echo(&response);
    assert_eq!(echo["lane"], "TrackVolume", "echo: {echo}");
    assert_close(&echo["appliedValue"], -18.0, "value appliedValue");
    assert!(echo["previousValue"].as_f64().is_some(), "echo: {echo}");
    assert!(echo.get("delta").is_none(), "echo: {echo}");
    assert!(echo.get("clamped").is_none(), "echo: {echo}");
    assert!(
        clamp_warning(&response).is_none(),
        "value mode must not warn"
    );

    // Issue reproduction: huge deltas clamp and must disclose structurally.
    let response = edit(
        &mut dispatcher,
        "vol-over",
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": 1e30 }]),
    );
    assert_success(&response);
    assert_clamped_echo(&response, "TrackVolume", &track, -18.0, 24.0, 1e30);

    let response = edit(
        &mut dispatcher,
        "vol-under",
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": -1e30 }]),
    );
    assert_success(&response);
    assert_clamped_echo(&response, "TrackVolume", &track, 24.0, -60.0, -1e30);

    let response = edit(
        &mut dispatcher,
        "pan-over",
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackPan", "delta": 1e30 }]),
    );
    assert_success(&response);
    assert_clamped_echo(&response, "TrackPan", &track, 0.0, 1.0, 1e30);

    let response = edit(
        &mut dispatcher,
        "pan-under",
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackPan", "delta": -1e30 }]),
    );
    assert_success(&response);
    assert_clamped_echo(&response, "TrackPan", &track, 1.0, -1.0, -1e30);

    // Unclamped delta echoes previous/applied/delta, no clamp fields/warning.
    let response = edit(
        &mut dispatcher,
        "vol-in-range",
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": 6.0 }]),
    );
    assert_success(&response);
    let echo = sole_echo(&response);
    assert_close(&echo["previousValue"], -60.0, "in-range previousValue");
    assert_close(&echo["appliedValue"], -54.0, "in-range appliedValue");
    assert_close(&echo["delta"], 6.0, "in-range delta");
    assert!(echo.get("clamped").is_none(), "echo: {echo}");
    assert!(echo.get("requestedValue").is_none(), "echo: {echo}");
    assert!(
        clamp_warning(&response).is_none(),
        "in-range delta must not warn"
    );

    // Already at the boundary: clamped delta is a no-op, but the clamp is
    // still disclosed in both warnings and resolvedParams.
    assert_success(&edit(
        &mut dispatcher,
        "vol-boundary",
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "value": 24.0 }]),
    ));
    let response = edit(
        &mut dispatcher,
        "vol-at-boundary",
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": 10.0 }]),
    );
    assert_success(&response);
    assert_eq!(
        response["result"]["data"]["applied"], false,
        "at-boundary clamp is a no-op: {}",
        response["result"]["data"]
    );
    assert_clamped_echo(&response, "TrackVolume", &track, 24.0, 24.0, 10.0);
}
