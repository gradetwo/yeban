//! T-FIX-2021123 回归判据（ISS-MYC52QHX-948DAF）：
//! `yeban_save_project` 同 idempotencyKey 同参重放必须在回执 `data`
//! （及 structuredContent）标 `replayed:true`；期间有新编辑（dirty）
//! 或磁盘已被其它保存推进时，不得回旧 `saved:true` 假成功——必须
//! 响亮 `idempotencyKeyConflict` 并披露 dirty 未写、零落盘。跨进程
//! （新 Dispatcher 水合持久化日志）同口径，不得命中旧回执误导。

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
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
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn scratch_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "yeban_save_idem_{tag}_{}_{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ))
}

fn open_create(dispatcher: &mut Dispatcher, path: &std::path::Path) {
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
}

fn add_track(dispatcher: &mut Dispatcher, name: &str) {
    let edited = call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "addTrack", "name": name, "trackKind": "Midi" }],
        }),
    );
    assert_eq!(edited["status"], "success", "addTrack {name}: {edited}");
}

fn save(dispatcher: &mut Dispatcher, key: Option<&str>) -> Value {
    let mut args = json!({});
    if let Some(key) = key {
        args["idempotencyKey"] = json!(key);
    }
    call_tool(dispatcher, "yeban_save_project", args)
}

fn dirty(dispatcher: &mut Dispatcher) -> bool {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 10 }),
    );
    assert_eq!(q["status"], "success", "query: {q}");
    q["data"]["dirty"].as_bool().expect("dirty bool")
}

fn disk_len(path: &std::path::Path) -> u64 {
    std::fs::metadata(path).expect("project file").len()
}

#[test]
fn save_replay_marks_replayed_and_conflicts_after_edit() {
    let mut d = new_dispatcher();
    let path = scratch_path("same");
    open_create(&mut d, &path);
    add_track(&mut d, "I1");

    let first = save(&mut d, Some("K1-save-replay"));
    assert_eq!(first["status"], "success", "first save: {first}");
    assert_eq!(first["data"]["saved"], json!(true), "first save: {first}");
    assert_ne!(
        first["data"]["replayed"],
        json!(true),
        "first save must not claim replay: {first}"
    );
    let bytes1 = first["data"]["bytes"].as_u64().expect("bytes");
    let digest1 = first["data"]["projectDigest"]
        .as_str()
        .expect("digest")
        .to_owned();
    assert_eq!(disk_len(&path), bytes1, "receipt bytes must match disk");
    assert!(!dirty(&mut d), "clean after first save");

    // 干净重放：回缓存，但 data 与 structuredContent 必须标 replayed。
    let replay = save(&mut d, Some("K1-save-replay"));
    assert_eq!(replay["status"], "success", "clean replay: {replay}");
    assert_eq!(replay["replayed"], json!(true), "clean replay: {replay}");
    assert_eq!(
        replay["data"]["replayed"],
        json!(true),
        "save receipt data must mark replayed:true: {replay}"
    );
    assert_eq!(
        replay["structuredContent"]["replayed"],
        json!(true),
        "structuredContent must mark replayed:true: {replay}"
    );
    assert_eq!(replay["data"]["bytes"].as_u64(), Some(bytes1));
    assert_eq!(
        replay["data"]["projectDigest"].as_str(),
        Some(digest1.as_str())
    );
    assert_eq!(disk_len(&path), bytes1);

    // 编辑后同键重放：不得回旧 saved:true 假成功；响亮冲突、披露
    // dirty 未写、文件一字节不动。
    add_track(&mut d, "I2");
    assert!(dirty(&mut d), "dirty after edit");
    let conflict = save(&mut d, Some("K1-save-replay"));
    assert_eq!(
        conflict["status"],
        json!("error"),
        "dirty replay must not fake saved:true: {conflict}"
    );
    assert_eq!(
        conflict["error"]["data"]["reason"],
        json!("idempotencyKeyConflict"),
        "dirty replay must conflict loudly: {conflict}"
    );
    assert_eq!(
        conflict["error"]["data"]["dirty"],
        json!(true),
        "conflict must disclose dirty unwritten: {conflict}"
    );
    assert_eq!(
        conflict["error"]["data"]["saved"],
        json!(false),
        "conflict must state nothing was saved: {conflict}"
    );
    assert_eq!(disk_len(&path), bytes1, "conflict must write nothing");
    assert!(dirty(&mut d), "still dirty after conflict");

    // 无键保存真正落盘后，旧键重放仍不得回旧 digest/bytes。
    let saved = save(&mut d, None);
    assert_eq!(saved["data"]["saved"], json!(true), "real save: {saved}");
    let bytes2 = saved["data"]["bytes"].as_u64().expect("bytes2");
    assert_ne!(bytes2, bytes1, "new state must change file size here");
    assert_eq!(disk_len(&path), bytes2);
    assert!(!dirty(&mut d));

    let stale = save(&mut d, Some("K1-save-replay"));
    assert_eq!(
        stale["status"],
        json!("error"),
        "stale replay after other save must not return old receipt: {stale}"
    );
    assert_eq!(
        stale["error"]["data"]["reason"],
        json!("idempotencyKeyConflict"),
        "stale replay must conflict loudly: {stale}"
    );
    assert_eq!(
        stale["error"]["data"]["cachedBytes"].as_u64(),
        Some(bytes1),
        "conflict discloses cached bytes: {stale}"
    );
    assert_eq!(
        stale["error"]["data"]["diskBytes"].as_u64(),
        Some(bytes2),
        "conflict discloses current disk bytes: {stale}"
    );
    assert_eq!(disk_len(&path), bytes2, "stale conflict writes nothing");
}

#[test]
fn save_replay_cross_process_never_hits_stale_receipt() {
    let path = scratch_path("xproc");
    let (bytes1, digest1) = {
        let mut d = new_dispatcher();
        open_create(&mut d, &path);
        add_track(&mut d, "P1");
        let first = save(&mut d, Some("XP-save-replay"));
        assert_eq!(first["data"]["saved"], json!(true), "first: {first}");
        let closed = call_tool(&mut d, "yeban_close_project", json!({ "saveFirst": false }));
        assert_eq!(closed["status"], "success", "close: {closed}");
        (
            first["data"]["bytes"].as_u64().expect("bytes"),
            first["data"]["projectDigest"]
                .as_str()
                .expect("digest")
                .to_owned(),
        )
    };
    assert_eq!(disk_len(&path), bytes1);

    // 新进程（新 Dispatcher）打开同一工程：干净时同键重放回缓存且
    // 标 replayed；编辑后同键必须冲突，不得回 P1 的 saved:true。
    let mut d = new_dispatcher();
    let opened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    assert_eq!(opened["status"], "success", "reopen: {opened}");
    assert!(!dirty(&mut d), "clean on reopen");

    let replay = save(&mut d, Some("XP-save-replay"));
    assert_eq!(replay["status"], "success", "xproc clean replay: {replay}");
    assert_eq!(
        replay["data"]["replayed"],
        json!(true),
        "cross-process replay data must mark replayed:true: {replay}"
    );
    assert_eq!(replay["data"]["bytes"].as_u64(), Some(bytes1));
    assert_eq!(
        replay["data"]["projectDigest"].as_str(),
        Some(digest1.as_str())
    );

    add_track(&mut d, "P2");
    assert!(dirty(&mut d), "dirty after P2 edit");
    let conflict = save(&mut d, Some("XP-save-replay"));
    assert_eq!(
        conflict["status"],
        json!("error"),
        "xproc dirty replay must not fake saved:true: {conflict}"
    );
    assert_eq!(
        conflict["error"]["data"]["reason"],
        json!("idempotencyKeyConflict"),
        "xproc dirty replay must conflict: {conflict}"
    );
    assert_eq!(conflict["error"]["data"]["dirty"], json!(true));
    assert_eq!(disk_len(&path), bytes1, "P2 must not be written by replay");
    assert!(dirty(&mut d), "P2 still unwritten");

    let saved = save(&mut d, None);
    assert_eq!(saved["data"]["saved"], json!(true), "real save: {saved}");
    assert!(!dirty(&mut d));
    assert_eq!(
        disk_len(&path),
        saved["data"]["bytes"].as_u64().expect("bytes")
    );
}
