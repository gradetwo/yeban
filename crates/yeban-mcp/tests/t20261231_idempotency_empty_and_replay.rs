//! T-FIX-2020680 回归判据（ISS-MYA8IQV5-D7E691 + ISS-MYA8IP1Z-3D7A17）：
//! - `idempotencyKey: ""` 空串不得静默当作未传：响亮拒绝、零执行；
//!   对照 `" "` 空格键是合法键，同键异参响亮冲突。
//! - `yeban_edit_notes` 同键同参重放不得被任意中间编辑作废：中间编辑后
//!   重放仍回缓存回执（`replayed:true`），不重复建轨、不回退新改名。

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

/// 原始 JSON-RPC 响应（校验错误走 error 通道，没有 result）。
fn call_raw(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    call_raw(dispatcher, name, arguments)["result"].clone()
}

fn open_scratch(dispatcher: &mut Dispatcher, tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "yeban_idem_{tag}_{}_{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 0 }
        }),
    );
    assert_eq!(opened["status"], "success", "create scratch: {opened}");
    path
}

fn track_names(dispatcher: &mut Dispatcher) -> Vec<String> {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 1000 }),
    );
    assert_eq!(q["status"], "success", "query: {q}");
    let mut names: Vec<String> = q["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks object")
        .values()
        .filter_map(|track| track["name"].as_str().map(str::to_owned))
        .collect();
    names.sort();
    names
}

fn edit(dispatcher: &mut Dispatcher, key: Option<&str>, ops: Vec<Value>) -> Value {
    let mut args = json!({ "autoMerge": true, "ops": ops });
    if let Some(key) = key {
        args["idempotencyKey"] = json!(key);
    }
    call_tool(dispatcher, "yeban_edit_notes", args)
}

fn add_track_op(name: &str) -> Value {
    json!({ "kind": "addTrack", "name": name, "trackKind": "Midi" })
}

#[test]
fn empty_idempotency_key_is_rejected_loudly_and_space_key_still_conflicts() {
    let mut d = new_dispatcher();
    let _path = open_scratch(&mut d, "empty");

    // 空串键：响亮拒绝（error 通道或 isError），点名 idempotencyKey，零执行。
    let rejected = call_raw(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "idempotencyKey": "",
            "ops": [add_track_op("EmptyKeyTrack")],
        }),
    );
    let rejected_text = rejected.to_string();
    assert!(
        rejected.get("error").is_some_and(|e| !e.is_null())
            || rejected["result"]["isError"] == json!(true)
            || rejected["result"]["status"] == json!("error"),
        "empty idempotencyKey must be rejected loudly: {rejected}"
    );
    assert!(
        rejected_text.contains("idempotencyKey"),
        "rejection must name idempotencyKey: {rejected}"
    );
    assert!(
        !track_names(&mut d).iter().any(|n| n == "EmptyKeyTrack"),
        "empty-key call must execute nothing"
    );

    // render 同样拒绝（issue 原始复现面），且不产生成功回执。
    let render = call_raw(
        &mut d,
        "yeban_render_master",
        json!({ "durationSeconds": 0.1, "idempotencyKey": "" }),
    );
    assert!(
        render.get("error").is_some_and(|e| !e.is_null())
            || render["result"]["isError"] == json!(true)
            || render["result"]["status"] == json!("error"),
        "empty idempotencyKey on render must be rejected: {render}"
    );
    assert!(
        render.to_string().contains("idempotencyKey"),
        "render rejection must name idempotencyKey: {render}"
    );

    // 对照：空格键是合法键——首次执行成功，同键异参响亮冲突、零执行。
    let first = edit(&mut d, Some(" "), vec![add_track_op("SpaceKeyTrack")]);
    assert_eq!(first["status"], "success", "space key first call: {first}");
    let conflict = edit(&mut d, Some(" "), vec![add_track_op("SpaceKeyOther")]);
    assert_eq!(
        conflict["error"]["data"]["reason"],
        json!("idempotencyKeyConflict"),
        "space key with different args must conflict loudly: {conflict}"
    );
    let names = track_names(&mut d);
    assert!(
        names.iter().any(|n| n == "SpaceKeyTrack"),
        "names: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n == "SpaceKeyOther"),
        "conflicting call must execute nothing: {names:?}"
    );
}

#[test]
fn edit_notes_replay_survives_intermediate_edit_add_track() {
    let mut d = new_dispatcher();
    let _path = open_scratch(&mut d, "replay-add");

    let first = edit(&mut d, Some("A"), vec![add_track_op("Added")]);
    assert_eq!(first["status"], "success", "first addTrack: {first}");
    assert_ne!(first["replayed"], json!(true), "first must not replay");

    // 立即重放：缓存命中（既有正确行为）。
    let immediate = edit(&mut d, Some("A"), vec![add_track_op("Added")]);
    assert_eq!(
        immediate["replayed"],
        json!(true),
        "immediate replay must hit cache: {immediate}"
    );

    // 任意中间编辑（另一条轨）。
    let middle = edit(&mut d, None, vec![add_track_op("Middle")]);
    assert_eq!(middle["status"], "success", "intermediate edit: {middle}");

    // 中间编辑后同键同参重放：仍回缓存，不得再建一条 Added。
    let replay = edit(&mut d, Some("A"), vec![add_track_op("Added")]);
    assert_eq!(
        replay["replayed"],
        json!(true),
        "replay after intermediate edit must return cached receipt, not re-execute: {replay}"
    );
    let names = track_names(&mut d);
    assert_eq!(
        names.iter().filter(|n| n.as_str() == "Added").count(),
        1,
        "exactly one Added track: {names:?}"
    );
}

#[test]
fn edit_notes_replay_survives_intermediate_rename() {
    let mut d = new_dispatcher();
    let _path = open_scratch(&mut d, "replay-rename");

    let added = edit(&mut d, None, vec![add_track_op("Original")]);
    assert_eq!(added["status"], "success", "addTrack: {added}");
    let track_id = added["data"]["createdTrackIds"][0]
        .as_str()
        .or_else(|| added["createdTrackIds"][0].as_str())
        .expect("created track id")
        .to_owned();

    let rename =
        |name: &str| vec![json!({ "kind": "setTrackName", "trackId": track_id, "name": name })];
    let first = edit(&mut d, Some("K"), rename("First"));
    assert_eq!(first["status"], "success", "keyed rename: {first}");

    // 中间改名（无键的新编辑）。
    let middle = edit(&mut d, None, rename("Other"));
    assert_eq!(middle["status"], "success", "intermediate rename: {middle}");
    assert!(track_names(&mut d).iter().any(|n| n == "Other"));

    // 重放键 K 同参：回缓存，不得把名字静默回退到 First。
    let replay = edit(&mut d, Some("K"), rename("First"));
    assert_eq!(
        replay["replayed"],
        json!(true),
        "rename replay after intermediate edit must hit cache: {replay}"
    );
    let names = track_names(&mut d);
    assert!(
        names.iter().any(|n| n == "Other") && !names.iter().any(|n| n == "First"),
        "intermediate rename must survive replay: {names:?}"
    );
}
