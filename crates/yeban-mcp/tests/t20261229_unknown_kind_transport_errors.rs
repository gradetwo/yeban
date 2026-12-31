//! T-FIX-2020311: unknown-kind errors must not dump the full supportedKinds
//! list, and transport-like kinds must state that stdio has no
//! play/seek/playhead op. Rejections remain atomic with unchanged history.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_json(dispatcher: &mut Dispatcher, id: &str, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
    .to_string();
    dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response")
        .result
        .expect("result")
}

fn open_project(dispatcher: &mut Dispatcher) -> String {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-unknown-kind-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_json(
        dispatcher,
        "open",
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "Unknown Kind Guards" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let queried = call_json(
        dispatcher,
        "q-tracks",
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    assert_eq!(queried["status"], "success", "query failed: {queried}");
    let master_id = queried["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    queried["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track")
}

fn project_counters(dispatcher: &mut Dispatcher) -> (u64, u64) {
    let q = call_json(
        dispatcher,
        "q-counters",
        "yeban_query_project",
        json!({ "fields": [] }),
    );
    assert_eq!(q["status"], "success", "query counters failed: {q}");
    let revision = q["data"]["snapshotRevision"]
        .as_u64()
        .expect("snapshotRevision");
    let commits = q["data"]["historyCommits"].as_u64().unwrap_or(0);
    (revision, commits)
}

fn assert_capped_list(data: &Value, field: &str, values: &Value, max: usize) -> usize {
    let list = data
        .get(field)
        .or_else(|| data.get("accepted"))
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("missing {field} in error data: {data}"));
    assert!(
        list.len() <= max,
        "{field} must be capped to {max} entries, got {}: {list:?}",
        list.len()
    );
    let _ = values;
    list.len()
}

#[test]
fn unknown_transport_kinds_are_compact_and_explicitly_unsupported() {
    let mut d = new_dispatcher();
    let track_id = open_project(&mut d);
    for (index, kind) in ["seek", "play", "setPlayhead"].iter().enumerate() {
        let (rev_before, commits_before) = project_counters(&mut d);
        let response = call_json(
            &mut d,
            &format!("unknown-{index}"),
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "autoMerge": true,
                "ops": [{ "kind": kind, "tick": 3840 }]
            }),
        );
        let serialized = response.to_string();
        assert_eq!(
            response["isError"], true,
            "unknown kind must be rejected: {response}"
        );
        assert_eq!(
            response["error"]["code"], "INVALID_PARAMETER_RANGE",
            "{response}"
        );
        assert!(
            serialized.chars().count() < 3000,
            "kind={kind}: response must not dump full supportedKinds ({} chars): {serialized}",
            serialized.chars().count()
        );
        let data = &response["error"]["data"];
        if let Some(list) = data.get("supportedKinds").and_then(Value::as_array) {
            assert!(
                list.len() <= 8,
                "kind={kind}: supportedKinds must be capped (len={})",
                list.len()
            );
            assert!(
                !list.iter().any(|value| value == kind),
                "kind={kind}: invalid kind must not appear in supportedKinds"
            );
        }
        if let Some(list) = data.get("accepted").and_then(Value::as_array) {
            assert!(
                list.len() <= 8,
                "kind={kind}: accepted must be capped: {list:?}"
            );
        }
        if let Some(list) = data.pointer("/expected/oneOf").and_then(Value::as_array) {
            assert!(
                list.len() <= 8,
                "kind={kind}: expected.oneOf must be capped: {list:?}"
            );
        }
        let detail = data["detail"].as_str().unwrap_or("");
        let hint = data["hint"].as_str().unwrap_or("");
        let next_action = data["nextStep"]["action"].as_str().unwrap_or("");
        let combined = format!("{detail}\n{hint}\n{next_action}");
        assert!(
            combined.contains("stdio")
                && combined.contains("play")
                && combined.contains("seek")
                && combined.contains("playhead"),
            "kind={kind}: transport error must state stdio has no play/seek/playhead op: {combined}"
        );
        assert_eq!(data["path"], "ops[0].kind", "{response}");
        assert_eq!(data["received"], *kind, "{response}");
        assert_eq!(data["opIndex"], 0, "{response}");
        assert_eq!(data["stateChanged"], false, "{response}");
        assert_eq!(data["retryable"], false, "{response}");
        let (rev_after, commits_after) = project_counters(&mut d);
        assert_eq!(
            rev_before, rev_after,
            "kind={kind}: revision must not change"
        );
        assert_eq!(
            commits_before, commits_after,
            "kind={kind}: history must not gain commits"
        );
    }
}

#[test]
fn batch_with_valid_then_unknown_transport_op_rejects_atomically() {
    let mut d = new_dispatcher();
    let track_id = open_project(&mut d);
    let (rev_before, commits_before) = project_counters(&mut d);
    let response = call_json(
        &mut d,
        "mixed-batch",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [
                { "kind": "setTempo", "bpm": 133 },
                { "kind": "seek", "tick": 3840 }
            ]
        }),
    );
    assert_eq!(response["isError"], true, "{response}");
    assert_eq!(
        response["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{response}"
    );
    let data = &response["error"]["data"];
    assert_eq!(data["path"], "ops[1].kind", "{response}");
    assert_eq!(data["opIndex"], 1, "{response}");
    assert_eq!(data["received"], "seek", "{response}");
    assert!(
        response.to_string().chars().count() < 3000,
        "mixed batch error too large: {}",
        response.to_string().chars().count()
    );
    let (rev_after, commits_after) = project_counters(&mut d);
    assert_eq!(
        rev_before, rev_after,
        "batch rejection must not change revision"
    );
    assert_eq!(
        commits_before, commits_after,
        "batch rejection must not change history"
    );
    let q = call_json(
        &mut d,
        "q-tempo",
        "yeban_query_project",
        json!({ "fields": ["transport"] }),
    );
    assert_eq!(q["status"], "success", "{q}");
    let bpm = q["data"]["project"]["transport"]["tempo_bpm"]
        .as_f64()
        .or_else(|| q["data"]["project"]["transport"]["bpm"].as_f64())
        .unwrap_or(120.0);
    assert_ne!(
        bpm, 133.0,
        "earlier setTempo in rejected batch must not apply: {q}"
    );
}

#[test]
fn unknown_non_transport_kind_is_capped_and_points_to_full_schema() {
    let mut d = new_dispatcher();
    let track_id = open_project(&mut d);
    let response = call_json(
        &mut d,
        "bogus",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{ "kind": "definitelyNotAKind" }]
        }),
    );
    assert_eq!(response["isError"], true, "{response}");
    let serialized = response.to_string();
    eprintln!(
        "non_transport kind response_chars={}",
        serialized.chars().count()
    );
    assert!(
        serialized.chars().count() < 3000,
        "unknown kind response too large: {}",
        serialized.chars().count()
    );
    let data = &response["error"]["data"];
    let n = assert_capped_list(data, "supportedKinds", &data["supportedKinds"], 8);
    assert!(n > 0, "supportedKinds sample must not be empty");
    assert_eq!(data["path"], "ops[0].kind", "{response}");
    assert_eq!(data["received"], "definitelyNotAKind", "{response}");
    let combined = format!(
        "{}\n{}\n{}",
        data["hint"].as_str().unwrap_or(""),
        data["nextStep"]["action"].as_str().unwrap_or(""),
        data["detail"].as_str().unwrap_or("")
    );
    assert!(
        combined.contains("tools/list") || combined.contains("yeban_edit_notes.ops"),
        "non-transport unknown kind should point to full kind discovery: {combined}"
    );
}
