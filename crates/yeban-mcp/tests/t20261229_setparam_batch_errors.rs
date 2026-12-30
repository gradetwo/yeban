//! T-FIX-2020349 regression tests (ISS-MY8LNYAQ-1C71AB):
//! batch `setParam` errors must aggregate every bad op and must not echo
//! the whole batch back in `nextStep` (512 ops used to produce a
//! 136682-char response reporting only the first bad op).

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

fn open_project(dispatcher: &mut Dispatcher) -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-setparam-batch-{}-{}-{seq}.yeban",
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
        json!({ "create": true, "path": path.display().to_string(), "title": "SetParam Batch" }),
    );
    assert_eq!(
        opened["result"]["status"], "success",
        "open failed: {opened}"
    );
    let queried = call_raw(
        dispatcher,
        "q-track",
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let project = &queried["result"]["data"]["project"];
    let master_id = project["master_bus_track_id"].as_str().unwrap_or("");
    project["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track")
}

fn good_op(track_id: &str) -> Value {
    json!({ "kind": "setParam", "trackId": track_id, "lane": "TrackVolume", "value": -3.0 })
}

fn bad_op(track_id: &str) -> Value {
    json!({
        "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
        "slotIndex": 99, "paramIndex": 0, "value": 0.5
    })
}

fn error_data(response: &Value) -> &Value {
    // Domain errors surface either as result.error or top-level error.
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

#[test]
fn batch_set_param_single_bad_op_response_is_bounded() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let mut ops: Vec<Value> = (0..512).map(|_| good_op(&track_id)).collect();
    ops[300] = bad_op(&track_id);
    let response = call_raw(
        &mut dispatcher,
        "batch-1bad",
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    );
    let serialized = response.to_string();
    eprintln!(
        "512 ops / 1 bad: response {} chars",
        serialized.chars().count()
    );
    let data = error_data(&response);
    eprintln!(
        "data keys: {:?}",
        data.as_object().map(|o| o.keys().collect::<Vec<_>>())
    );
    assert_eq!(data["reason"], "slotOutOfRange", "data: {data}");
    assert_eq!(data["opIndex"], 300, "data: {data}");
    assert!(
        serialized.chars().count() <= 8000,
        "response must be bounded, got {} chars",
        serialized.chars().count()
    );
    // Atomic rejection: volume unchanged is implied by stateChanged=false.
    assert_eq!(data["stateChanged"], false, "data: {data}");
}

#[test]
fn batch_set_param_many_bad_ops_are_aggregated() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let mut ops: Vec<Value> = (0..512).map(|_| good_op(&track_id)).collect();
    for i in 0..32 {
        ops[i * 16] = bad_op(&track_id);
    }
    let response = call_raw(
        &mut dispatcher,
        "batch-32bad",
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    );
    let serialized = response.to_string();
    eprintln!(
        "512 ops / 32 bad: response {} chars",
        serialized.chars().count()
    );
    let data = error_data(&response);
    assert_eq!(data["errorCount"], 32, "data: {data}");
    let errors = data["errors"].as_array().expect("errors array");
    assert_eq!(errors.len(), 32, "all 32 bad ops listed: {data}");
    for (n, entry) in errors.iter().enumerate() {
        assert_eq!(entry["opIndex"], n * 16, "entry {n}: {entry}");
        assert_eq!(entry["reason"], "slotOutOfRange", "entry {n}: {entry}");
    }
    assert!(
        serialized.chars().count() <= 8000,
        "response must be bounded, got {} chars",
        serialized.chars().count()
    );
    assert_eq!(data["stateChanged"], false, "data: {data}");
}

#[test]
fn batch_set_param_all_bad_ops_truncation_is_disclosed() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let ops: Vec<Value> = (0..512).map(|_| bad_op(&track_id)).collect();
    let response = call_raw(
        &mut dispatcher,
        "batch-allbad",
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    );
    let serialized = response.to_string();
    eprintln!(
        "512 ops / 512 bad: response {} chars",
        serialized.chars().count()
    );
    let data = error_data(&response);
    assert_eq!(data["errorCount"], 512, "total disclosed: {data}");
    let errors = data["errors"].as_array().expect("errors array");
    assert!(errors.len() < 512, "errors list bounded: {}", errors.len());
    assert_eq!(
        data["errorsTruncated"], true,
        "truncation disclosed: {data}"
    );
    assert!(
        serialized.chars().count() <= 8000,
        "response must be bounded, got {} chars",
        serialized.chars().count()
    );
}

#[test]
fn batch_set_param_two_bad_ops_keep_full_error_entries() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let ops = vec![bad_op(&track_id), good_op(&track_id), bad_op(&track_id)];
    let response = call_raw(
        &mut dispatcher,
        "batch-2bad",
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    );
    let data = error_data(&response);
    assert_eq!(data["reason"], "opsValidationFailed", "data: {data}");
    assert_eq!(data["errorCount"], 2, "data: {data}");
    assert_eq!(data["opIndex"], 0, "first bad op: {data}");
    assert_eq!(data["errorsTruncated"], false, "data: {data}");
    let errors = data["errors"].as_array().expect("errors array");
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0]["opIndex"], 0);
    assert_eq!(errors[1]["opIndex"], 2);
    assert_eq!(errors[1]["reason"], "slotOutOfRange");
    assert!(errors[1]["message"].as_str().is_some_and(|m| !m.is_empty()));
    assert_eq!(data["stateChanged"], false, "data: {data}");
}
