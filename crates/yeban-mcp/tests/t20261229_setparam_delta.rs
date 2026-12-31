//! T-FIX-2020347 regression tests (ISS-MY8LNHH2-23599A):
//! `setParam` gains a relative `delta` mode (mutually exclusive with the
//! absolute `value`) so a batch can shift many instances by the same amount
//! server-side while preserving per-instance offsets, instead of forcing a
//! full-table read-back or flattening offsets with one absolute value.
//! Delta results that leave the range clamp to the boundary with the
//! clamp disclosed (ISS-MY9WD7HN-446BE2; absolute out-of-range values
//! still reject), and a 512-op batch response stays bounded.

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

/// Open a fresh project with three named tracks; returns their ids in order.
fn open_three_tracks(dispatcher: &mut Dispatcher) -> Vec<String> {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-setparam-delta-{}-{}-{seq}.yeban",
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
        json!({ "create": true, "path": path.display().to_string(), "title": "SetParam Delta" }),
    );
    assert_success(&opened);
    let ops: Vec<Value> = ["DeltaA", "DeltaB", "DeltaC"]
        .iter()
        .map(|name| json!({ "kind": "addTrack", "name": name, "trackKind": "Midi" }))
        .collect();
    assert_success(&edit(dispatcher, "add-tracks", Value::Array(ops)));
    ["DeltaA", "DeltaB", "DeltaC"]
        .iter()
        .map(|name| track_id_by_name(dispatcher, name))
        .collect()
}

fn commit_count(dispatcher: &mut Dispatcher) -> u64 {
    let queried = call_raw(
        dispatcher,
        "q-history",
        "yeban_query_project",
        json!({ "fields": ["title"], "limit": 10 }),
    );
    queried["result"]["data"]["historyCommits"]
        .as_u64()
        .or_else(|| queried["result"]["data"]["commitCount"].as_u64())
        .unwrap_or_else(|| panic!("commit count missing: {queried}"))
}

fn query_tracks(dispatcher: &mut Dispatcher) -> Value {
    let queried = call_raw(
        dispatcher,
        "q-tracks",
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    queried["result"]["data"]["project"]["tracks"].clone()
}

fn track_id_by_name(dispatcher: &mut Dispatcher, name: &str) -> String {
    let tracks = query_tracks(dispatcher);
    tracks
        .as_object()
        .and_then(|tracks| {
            tracks
                .iter()
                .find(|(_, track)| track["name"] == name)
                .map(|(id, _)| id.clone())
        })
        .unwrap_or_else(|| panic!("track {name} not found"))
}

fn volumes(dispatcher: &mut Dispatcher, ids: &[String]) -> Vec<f64> {
    let tracks = query_tracks(dispatcher);
    ids.iter()
        .map(|id| {
            tracks[id]["volume_db"]
                .as_f64()
                .unwrap_or_else(|| panic!("no volume_db for {id}: {}", tracks[id]))
        })
        .collect()
}

fn set_volume(track_id: &str, value: f64) -> Value {
    json!({ "kind": "setParam", "trackId": track_id, "lane": "TrackVolume", "value": value })
}

#[test]
fn delta_batch_preserves_per_instance_offsets() {
    let mut dispatcher = new_dispatcher();
    let ids = open_three_tracks(&mut dispatcher);
    // Absolute mode still works and seeds distinct offsets.
    assert_success(&edit(
        &mut dispatcher,
        "seed",
        json!([
            set_volume(&ids[0], -3.0),
            set_volume(&ids[1], -1.5),
            set_volume(&ids[2], 0.5)
        ]),
    ));
    assert_eq!(volumes(&mut dispatcher, &ids), vec![-3.0, -1.5, 0.5]);
    // One relative batch: +1 dB on every instance, offsets preserved.
    let ops: Vec<Value> = ids
        .iter()
        .map(|id| json!({ "kind": "setParam", "trackId": id, "lane": "TrackVolume", "delta": 1.0 }))
        .collect();
    assert_success(&edit(&mut dispatcher, "delta", Value::Array(ops)));
    assert_eq!(
        volumes(&mut dispatcher, &ids),
        vec![-2.0, -0.5, 1.5],
        "delta must shift each instance from its own current value"
    );
}

#[test]
fn delta_and_value_are_mutually_exclusive_and_named() {
    let mut dispatcher = new_dispatcher();
    let ids = open_three_tracks(&mut dispatcher);
    let both = edit(
        &mut dispatcher,
        "both",
        json!([{ "kind": "setParam", "trackId": ids[0], "lane": "TrackVolume",
                 "value": -3.0, "delta": 1.0 }]),
    );
    let data = error_data(&both);
    assert_eq!(
        data["reason"], "setParamValueDeltaAmbiguous",
        "data: {data}"
    );
    assert!(
        data.to_string().contains("value") && data.to_string().contains("delta"),
        "rejection must name both fields: {data}"
    );
    let neither = edit(
        &mut dispatcher,
        "neither",
        json!([{ "kind": "setParam", "trackId": ids[0], "lane": "TrackVolume" }]),
    );
    let data = error_data(&neither);
    assert_eq!(
        data["reason"], "setParamValueOrDeltaRequired",
        "data: {data}"
    );
    // Unknown keys are still rejected loudly, not silently ignored.
    let unknown = edit(
        &mut dispatcher,
        "unknown",
        json!([{ "kind": "setParam", "trackId": ids[0], "lane": "TrackVolume",
                 "relative": 1.0 }]),
    );
    let data = error_data(&unknown);
    assert_eq!(data["reason"], "unknownSetParamField", "data: {data}");
}

#[test]
fn delta_out_of_range_clamps_with_disclosure() {
    let mut dispatcher = new_dispatcher();
    let ids = open_three_tracks(&mut dispatcher);
    assert_success(&edit(
        &mut dispatcher,
        "seed-pan",
        json!([
            { "kind": "setParam", "trackId": ids[0], "lane": "TrackPan", "value": 0.9 },
            set_volume(&ids[1], -6.0)
        ]),
    ));
    // Pan 0.9 + 0.5 leaves -1.0..=1.0: clamp to 1.0, disclose in
    // warnings, and the sibling volume delta still lands.
    let response = edit(
        &mut dispatcher,
        "delta-oob",
        json!([
            { "kind": "setParam", "trackId": ids[1], "lane": "TrackVolume", "delta": 2.0 },
            { "kind": "setParam", "trackId": ids[0], "lane": "TrackPan", "delta": 0.5 }
        ]),
    );
    assert_success(&response);
    let warnings = response["result"]["data"]["warnings"]
        .as_array()
        .expect("warnings array");
    assert!(
        warnings.iter().any(|w| w["code"] == "setParamDeltaClamped"
            && w["lane"] == "TrackPan"
            && w["appliedValue"] == 1.0),
        "clamp must be disclosed: {warnings:?}"
    );
    assert_eq!(volumes(&mut dispatcher, &ids[1..2]), vec![-4.0]);
    let tracks = query_tracks(&mut dispatcher);
    assert_eq!(tracks[&ids[0]]["pan"], 1.0, "pan clamped to boundary");
    // Absolute out-of-range values still reject.
    let response = edit(
        &mut dispatcher,
        "abs-oob",
        json!([{ "kind": "setParam", "trackId": ids[0], "lane": "TrackPan", "value": 1.5 }]),
    );
    assert_ne!(
        response["result"]["status"], "success",
        "absolute OOB rejects"
    );
}

#[test]
fn delta_512_device_ops_response_is_bounded() {
    let mut dispatcher = new_dispatcher();
    let ids = open_three_tracks(&mut dispatcher);
    assert_success(&edit(
        &mut dispatcher,
        "insert-eq",
        json!([{
            "kind": "insertDevice", "trackId": ids[0],
            "device": {
                "name": "EQ", "kind": "InternalEffect",
                "params": [{ "name": "eq_low_gain", "value": -3.0 }]
            }
        }]),
    ));
    let ops: Vec<Value> = (0..512)
        .map(|_| {
            json!({ "kind": "setParam", "trackId": ids[0], "lane": "DeviceParam",
                    "slotIndex": 0, "paramName": "eq_low_gain", "delta": 1.0 })
        })
        .collect();
    let response = edit(&mut dispatcher, "delta-512", Value::Array(ops));
    assert_success(&response);
    let serialized = response.to_string();
    eprintln!(
        "512 delta device ops: response {} chars",
        serialized.chars().count()
    );
    assert!(
        serialized.chars().count() <= 16000,
        "response must be bounded, got {} chars",
        serialized.chars().count()
    );
    let data = &response["result"]["data"];
    assert_eq!(
        data["resolvedParamsCount"], 512,
        "data keys bounded: {data}"
    );
    assert_eq!(data["resolvedParamsTruncated"], true, "data: {data}");
    assert!(
        data["resolvedParams"]
            .as_array()
            .is_some_and(|echoes| echoes.len() < 512),
        "echo list bounded: {data}"
    );
}

// T-FIX-2020578 P2-①②：delta=0（以及绝对同值）不再空转建提交，走既有 noOp 披露；
// 设备参数 resolvedParams 回显 previousValue/appliedValue 与 delta 模式请求的 delta。
#[test]
fn set_param_delta_zero_is_noop_and_echo_reports_result_and_delta() {
    let mut dispatcher = new_dispatcher();
    let ids = open_three_tracks(&mut dispatcher);
    let seeded = edit(
        &mut dispatcher,
        "seed",
        json!([
            { "kind": "setParam", "trackId": ids[0], "lane": "TrackVolume", "value": -3.0 },
            {
                "kind": "insertDevice", "trackId": ids[0],
                "device": {
                    "name": "EQ", "kind": "InternalEffect",
                    "params": [{ "name": "eq_low_gain", "value": -3.0 }]
                }
            }
        ]),
    );
    assert_success(&seeded);
    let commits_before = commit_count(&mut dispatcher);

    // Track-level delta 0 -> loud no-op, no commit.
    let zero_track = edit(
        &mut dispatcher,
        "zero-track",
        json!([{ "kind": "setParam", "trackId": ids[0], "lane": "TrackVolume", "delta": 0.0 }]),
    );
    assert_ne!(
        zero_track["result"]["status"], "error",
        "delta=0 must be a non-error no-op response: {zero_track}"
    );
    let data = &zero_track["result"]["data"];
    assert_eq!(data["applied"], false, "track delta=0 data: {data}");
    assert_eq!(data["unchanged"], true, "track delta=0 data: {data}");
    assert_eq!(data["noOpCount"], 1, "track delta=0 data: {data}");
    assert_eq!(
        data["warnings"][0]["code"], "noOp",
        "track delta=0 data: {data}"
    );
    assert_eq!(
        data["commitCount"], commits_before,
        "no commit for delta=0: {data}"
    );
    assert_eq!(volumes(&mut dispatcher, &ids), vec![-3.0, 0.0, 0.0]);

    // Device delta 0 -> same loud no-op, no commit.
    let zero_device = edit(
        &mut dispatcher,
        "zero-device",
        json!([{
            "kind": "setParam", "trackId": ids[0], "lane": "DeviceParam",
            "slotIndex": 0, "paramName": "eq_low_gain", "delta": 0.0
        }]),
    );
    assert_ne!(
        zero_device["result"]["status"], "error",
        "device delta=0 must be a non-error no-op response: {zero_device}"
    );
    let data = &zero_device["result"]["data"];
    assert_eq!(data["applied"], false, "device delta=0 data: {data}");
    assert_eq!(data["unchanged"], true, "device delta=0 data: {data}");
    assert_eq!(data["noOpCount"], 1, "device delta=0 data: {data}");
    assert_eq!(
        data["warnings"][0]["code"], "noOp",
        "device delta=0 data: {data}"
    );
    assert_eq!(
        data["commitCount"], commits_before,
        "device delta=0 data: {data}"
    );

    // Nonzero device delta -> echo reports previous/applied/delta.
    let delta_device = edit(
        &mut dispatcher,
        "delta-device",
        json!([{
            "kind": "setParam", "trackId": ids[0], "lane": "DeviceParam",
            "slotIndex": 0, "paramName": "eq_low_gain", "delta": 1.5
        }]),
    );
    assert_success(&delta_device);
    let echo = &delta_device["result"]["data"]["resolvedParams"][0];
    assert_eq!(echo["previousValue"], -3.0, "echo: {echo}");
    assert_eq!(echo["appliedValue"], -1.5, "echo: {echo}");
    assert_eq!(echo["delta"], 1.5, "echo: {echo}");
    assert!(echo.get("clamped").is_none(), "not clamped: {echo}");

    // Absolute device set -> echo has no delta key but still reports before/after.
    let abs_device = edit(
        &mut dispatcher,
        "abs-device",
        json!([{
            "kind": "setParam", "trackId": ids[0], "lane": "DeviceParam",
            "slotIndex": 0, "paramName": "eq_low_gain", "value": 0.0
        }]),
    );
    assert_success(&abs_device);
    let echo = &abs_device["result"]["data"]["resolvedParams"][0];
    assert_eq!(echo["previousValue"], -1.5, "echo: {echo}");
    assert_eq!(echo["appliedValue"], 0.0, "echo: {echo}");
    assert!(
        echo.get("delta").is_none(),
        "absolute mode must not carry delta: {echo}"
    );
}
