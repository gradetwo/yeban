//! T-FIX-2020747 (ISS-MYAGEA1S-0E31B4): a malformed `setParam` `delta`
//! (or `value`) given as an overlong string must still reject with
//! `valueMustBeNumber` and `stateChanged:false`, but the error detail
//! must not echo the input in full (100k chars in, ~301KB out). The
//! bounded echo reuses the single helper from T-FIX-2020538 (malformed
//! deviceId); normal numeric delta accumulation is unchanged.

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
        "yeban-setparam-delta-echo-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "DeltaEcho" }),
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
    if resp["error"]["data"].is_object() {
        resp["error"]["data"].clone()
    } else {
        panic!("no error data in response: {resp}");
    }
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

#[test]
fn overlong_delta_and_value_strings_reject_with_bounded_echo() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let huge = "x".repeat(100_000);

    for field in ["delta", "value"] {
        let mut op = json!({
            "kind": "setParam", "trackId": track_id, "lane": "TrackVolume"
        });
        op[field] = Value::String(huge.clone());
        let resp = edit(&mut dispatcher, &track_id, json!([op]));
        assert_ne!(resp["status"], "success", "malformed {field} must reject");
        let data = error_data(&resp);
        assert_eq!(data["reason"], "valueMustBeNumber", "data: {data}");
        assert_eq!(data["field"], field, "data: {data}");
        assert_eq!(data["stateChanged"], false, "data: {data}");
        let detail = data["detail"].as_str().expect("detail string");
        assert!(
            detail.chars().count() < 300,
            "{field} detail must be bounded, got {} chars",
            detail.chars().count()
        );
        assert!(
            detail.contains("100000"),
            "{field} detail must disclose original length: {detail}"
        );
        let serialized = resp.to_string();
        assert!(
            serialized.len() < 10_000,
            "{field} response must stay bounded, got {} bytes",
            serialized.len()
        );
    }

    // Short malformed input keeps its exact echo (existing wording).
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id,
            "lane": "TrackVolume", "delta": "loud"
        }]),
    );
    let data = error_data(&resp);
    assert_eq!(data["reason"], "valueMustBeNumber", "data: {data}");
    let detail = data["detail"].as_str().expect("detail string");
    assert!(
        detail.contains("\"loud\""),
        "short echo unchanged: {detail}"
    );
}

#[test]
fn normal_numeric_delta_accumulation_unchanged() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id,
            "lane": "TrackVolume", "value": -3.0
        }]),
    );
    assert_eq!(resp["status"], "success", "seed value: {resp}");
    for _ in 0..2 {
        let resp = edit(
            &mut dispatcher,
            &track_id,
            json!([{
                "kind": "setParam", "trackId": track_id,
                "lane": "TrackVolume", "delta": 1.0
            }]),
        );
        assert_eq!(resp["status"], "success", "delta step: {resp}");
    }
    assert_eq!(
        volume_db(&mut dispatcher, &track_id),
        -1.0,
        "two +1 dB deltas accumulate from the seeded -3 dB"
    );
}
