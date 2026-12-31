//! T-FIX-2020350 regression tests (ISS-MY8M7T91-CA10D2):
//! a `setClipPlacementFade` op carrying 512 `placementIds` plus an
//! unsupported key used to expand into 512 identical errors (285246-char
//! response, supported-keys list omitting `placementIds` itself), and a
//! 512-op `setClipGain` batch with the last `gainDb` out of range used
//! to echo the whole batch in `nextStep` (77931 chars) without naming
//! the bad op's `clipId`. Both responses must stay bounded, locate the
//! failure, and disclose any collapsed total.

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
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-batch-gain-fade-{}-{}-{seq}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("project.yeban");
    let opened = call_raw(
        dispatcher,
        "open",
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "Batch Gain Fade" }),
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

fn fake_ulid(n: usize) -> String {
    format!("{n:026}")
}

#[test]
fn placement_ids_same_cause_error_collapses_to_one_bounded_entry() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let placement_ids: Vec<String> = (0..512).map(fake_ulid).collect();
    let response = call_raw(
        &mut dispatcher,
        "fade-512",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{
                "kind": "setClipPlacementFade",
                "trackId": track_id,
                "placementIds": placement_ids,
                "fadeInTicks": 480,
                "fadeOutTicks": 480,
                "curveType": "linear"
            }]
        }),
    );
    let serialized = response.to_string();
    eprintln!(
        "fade placementIds 512 unsupported key: response {} chars",
        serialized.chars().count()
    );
    let data = error_data(&response);
    // One collapsed entry, not 512 (nor a 32-entry cap of duplicates).
    assert_eq!(
        data["reason"], "unknownSetClipPlacementFadeField",
        "data: {data}"
    );
    assert_eq!(data["opIndex"], 0, "data: {data}");
    assert_eq!(data["batchField"], "placementIds", "data: {data}");
    assert_eq!(data["affectedIdCount"], 512, "total disclosed: {data}");
    let sample = data["affectedIdsSample"].as_array().expect("sample array");
    assert_eq!(sample.len(), 8, "bounded sample: {data}");
    assert_eq!(sample[0], fake_ulid(0), "data: {data}");
    assert_eq!(data["affectedIdsTruncated"], true, "data: {data}");
    assert_eq!(data["omittedAffectedIdCount"], 504, "data: {data}");
    // Supported-keys list names the batch key itself.
    let supported = data["supportedFields"].as_array().expect("supportedFields");
    assert!(
        supported.iter().any(|key| key == "placementIds"),
        "supportedFields must list placementIds: {data}"
    );
    assert!(
        serialized.contains("placementIds"),
        "message must mention placementIds"
    );
    assert_eq!(data["stateChanged"], false, "data: {data}");
    assert!(
        serialized.chars().count() <= 8000,
        "response must be bounded, got {} chars",
        serialized.chars().count()
    );
}

#[test]
fn gain_batch_out_of_range_locates_op_without_echoing_batch() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let mut ops: Vec<Value> = (0..512)
        .map(|i| json!({ "kind": "setClipGain", "clipId": fake_ulid(i), "gainDb": -3.0 }))
        .collect();
    ops[511]["gainDb"] = json!(25.0);
    let response = call_raw(
        &mut dispatcher,
        "gain-512",
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    );
    let serialized = response.to_string();
    eprintln!(
        "gain 512 ops last out of range: response {} chars",
        serialized.chars().count()
    );
    let data = error_data(&response);
    assert_eq!(data["reason"], "gainOutOfRange", "data: {data}");
    assert_eq!(data["opIndex"], 511, "bad op located: {data}");
    assert_eq!(data["clipId"], fake_ulid(511), "bad clip located: {data}");
    assert_eq!(data["field"], "gainDb", "data: {data}");
    assert_eq!(data["stateChanged"], false, "atomic reject: {data}");
    // nextStep must not echo the whole batch; omission is disclosed.
    let next_step = data["nextStep"].to_string();
    assert!(
        !next_step.contains(&fake_ulid(0)) && !next_step.contains(&fake_ulid(300)),
        "nextStep echoes batch ops: {next_step}"
    );
    assert!(
        serialized.chars().count() <= 8000,
        "response must be bounded, got {} chars",
        serialized.chars().count()
    );
}

#[test]
fn small_batch_gain_errors_keep_per_op_entries_with_clip_ids() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let ops = vec![
        json!({ "kind": "setClipGain", "clipId": fake_ulid(1), "gainDb": 25.0 }),
        json!({ "kind": "setClipGain", "clipId": fake_ulid(2), "gainDb": -3.0 }),
        json!({ "kind": "setClipGain", "clipId": fake_ulid(3), "gainDb": -100.0 }),
    ];
    let response = call_raw(
        &mut dispatcher,
        "gain-small",
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    );
    let data = error_data(&response);
    assert_eq!(data["reason"], "opsValidationFailed", "data: {data}");
    assert_eq!(data["errorCount"], 2, "data: {data}");
    let errors = data["errors"].as_array().expect("errors array");
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0]["opIndex"], 0);
    assert_eq!(errors[0]["clipId"], fake_ulid(1), "entry: {}", errors[0]);
    assert_eq!(errors[1]["opIndex"], 2);
    assert_eq!(errors[1]["clipId"], fake_ulid(3), "entry: {}", errors[1]);
    assert_eq!(data["stateChanged"], false, "data: {data}");
}
