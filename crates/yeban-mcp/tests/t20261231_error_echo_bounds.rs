//! T-FIX-2020737 (ISS-MYAD48H3-4A1D19): error receipts must not echo
//! caller strings/lists unbounded. A 100k-char paramName/lane/kind/
//! field/writeMode/presetId/curve (or a long unknown-params list) used
//! to come back whole 1-3x in the error data (100-300KB). Echoes now
//! reuse the single `bounded_echo` helper (T-FIX-2020538) and lists
//! show the first entries plus the total count. Rejection semantics
//! and short-input wording are unchanged.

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

fn open_project(dispatcher: &mut Dispatcher) -> String {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-error-echo-bounds-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "EchoBounds" }),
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

/// The whole serialized response stays small and the original length
/// of the overlong input is disclosed instead of echoed.
fn assert_bounded(resp: &Value, label: &str) {
    assert_ne!(resp["status"], "success", "{label} must reject: {resp}");
    let serialized = resp.to_string();
    assert!(
        serialized.len() < 20_000,
        "{label} response must stay bounded, got {} bytes",
        serialized.len()
    );
    assert!(
        serialized.contains("100000"),
        "{label} must disclose the original length: {serialized}"
    );
}

#[test]
fn overlong_caller_strings_reject_with_bounded_echo() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let huge = "x".repeat(100_000);

    // Seed a device so setParam paramName addressing reaches the
    // paramNameNotFound receipt.
    let inserted = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "insertDevice",
            "trackId": track_id,
            "device": {
                "name": "Noise Gate",
                "kind": "InternalEffect",
                "params": [{ "name": "gate_threshold_db", "value": -30.0 }]
            }
        }]),
    );
    assert_eq!(inserted["status"], "success", "seed device: {inserted}");

    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "slotIndex": 0, "paramName": huge, "value": 1.0
        }]),
    );
    assert_bounded(&resp, "setParam paramName");
    assert!(
        resp.to_string().contains("paramNameNotFound"),
        "paramName reason kept: {resp}"
    );

    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": huge, "ticks": [0] }),
    );
    assert_bounded(&resp, "edit_automation lane");

    let resp = edit(&mut dispatcher, &track_id, json!([{ "kind": huge }]));
    assert_bounded(&resp, "unknown op kind");

    let mut op = json!({
        "kind": "setParam", "trackId": track_id,
        "lane": "TrackVolume", "value": -3.0
    });
    op[huge.as_str()] = json!(1);
    let resp = edit(&mut dispatcher, &track_id, json!([op]));
    assert_bounded(&resp, "unknown setParam field");
    assert!(
        resp.to_string().contains("unknownSetParamField"),
        "field reason kept: {resp}"
    );

    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setAutomationLane",
            "lane": { "lane": "TrackVolume", "writeMode": huge }
        }]),
    );
    assert_bounded(&resp, "setAutomationLane writeMode");
    assert!(
        resp.to_string().contains("unknownWriteMode"),
        "writeMode reason kept: {resp}"
    );

    let resp = call_tool(
        &mut dispatcher,
        "yeban_apply_preset",
        json!({ "presetId": huge, "trackId": track_id }),
    );
    assert_bounded(&resp, "apply_preset presetId");

    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        json!({
            "trackId": track_id, "lane": "TrackVolume",
            "point": { "tick": 0, "value": -3.0, "curve": huge }
        }),
    );
    assert_bounded(&resp, "automation curve");
}

#[test]
fn unknown_effect_param_list_is_capped_with_total() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let params: Vec<Value> = (0..100)
        .map(|i| json!({ "name": format!("unknown{i}_{}", "x".repeat(1000)), "value": 0.0 }))
        .collect();
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "insertDevice",
            "trackId": track_id,
            "device": { "name": "Mystery", "kind": "InternalEffect", "params": params }
        }]),
    );
    assert_ne!(resp["status"], "success", "must reject: {resp}");
    let serialized = resp.to_string();
    assert!(
        serialized.len() < 20_000,
        "response must stay bounded, got {} bytes",
        serialized.len()
    );
    let data = &resp["error"]["data"];
    assert_eq!(data["reason"], "unknownEffectParam", "data: {data}");
    let listed = data["unrecognisedParams"]
        .as_array()
        .expect("unrecognisedParams list");
    assert!(
        listed.len() <= 16,
        "list capped at first entries, got {}",
        listed.len()
    );
    assert_eq!(
        data["unrecognisedParamsTotal"], 100,
        "total count disclosed: {data}"
    );
    assert_eq!(
        data["unrecognisedParamsTruncated"], true,
        "truncation disclosed: {data}"
    );
}

#[test]
fn short_input_echoes_stay_verbatim() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);

    let resp = edit(&mut dispatcher, &track_id, json!([{ "kind": "bogusKind" }]));
    assert_ne!(resp["status"], "success", "must reject: {resp}");
    assert!(
        resp.to_string().contains("bogusKind"),
        "short kind echoed verbatim: {resp}"
    );

    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setAutomationLane",
            "lane": { "lane": "TrackVolume", "writeMode": "sideways" }
        }]),
    );
    assert_ne!(resp["status"], "success", "must reject: {resp}");
    assert!(
        resp.to_string().contains("sideways"),
        "short writeMode echoed verbatim: {resp}"
    );
}
