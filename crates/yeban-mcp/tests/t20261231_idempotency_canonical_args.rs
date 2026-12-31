//! T-FIX-2020630 回归（ISS-MYA3O4TR-CC6AE3）：idempotencyKey 指纹按规范化参数计算。
//! - yeban_export_stems 的 trackIds 顺序无关、重复去重（schema 声明且执行去重），
//!   等价形式同 key 必须 replay 而非 idempotencyKeyConflict。
//! - yeban_render_master 的区间等价形式（startTick:0+endTick / 仅 endTick /
//!   durationSeconds）在 120bpm/48kHz 下同为 48000 帧，同 key 必须 replay。
//! - 真正不同的实参仍须响亮冲突，零执行。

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

fn scratch_path(tag: &str, ext: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "yeban_idem_canon_{tag}_{}_{}.{ext}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ))
}

fn open_seed(dispatcher: &mut Dispatcher, tag: &str) -> std::path::PathBuf {
    let path = scratch_path(tag, "yeban");
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": {
                "trackCount": 2,
                "notes": [{
                    "pitch": 69,
                    "startTick": 0,
                    "durationTicks": 3840,
                    "velocity": 100
                }]
            }
        }),
    );
    assert_eq!(opened["status"], "success", "open seed: {opened}");
    path
}

fn content_track_ids(dispatcher: &mut Dispatcher) -> Vec<String> {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 1000 }),
    );
    assert_eq!(q["status"], "success", "query tracks: {q}");
    let tracks = q["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks object");
    let mut ids: Vec<String> = tracks
        .iter()
        .filter(|(_, track)| track["kind"].as_str() != Some("Master"))
        .map(|(id, _)| id.clone())
        .collect();
    ids.sort();
    assert!(ids.len() >= 2, "need two content tracks: {ids:?}");
    ids
}

#[test]
fn export_stems_track_ids_reorder_and_duplicate_replay_same_key() {
    let mut d = new_dispatcher();
    let _project = open_seed(&mut d, "stems");
    let ids = content_track_ids(&mut d);
    let (id1, id2) = (&ids[0], &ids[1]);
    let out = scratch_path("stems_out", "dir");
    let out_str = out.display().to_string();

    let first = call_tool(
        &mut d,
        "yeban_export_stems",
        json!({
            "outDir": out_str,
            "trackIds": [id1, id2],
            "overwrite": true,
            "idempotencyKey": "KS",
        }),
    );
    assert_eq!(first["status"], "success", "first export_stems: {first}");
    assert_ne!(first["replayed"], json!(true));

    let reversed = call_tool(
        &mut d,
        "yeban_export_stems",
        json!({
            "outDir": out_str,
            "trackIds": [id2, id1],
            "overwrite": true,
            "idempotencyKey": "KS",
        }),
    );
    assert_eq!(
        reversed["replayed"],
        json!(true),
        "reversed trackIds must replay, not conflict: {reversed}"
    );
    assert_eq!(
        reversed["data"], first["data"],
        "reversed replay payload must match first"
    );
    assert_eq!(d.replayed(), 1);

    let duplicate = call_tool(
        &mut d,
        "yeban_export_stems",
        json!({
            "outDir": out_str,
            "trackIds": [id1, id2, id1],
            "overwrite": true,
            "idempotencyKey": "KS",
        }),
    );
    assert_eq!(
        duplicate["replayed"],
        json!(true),
        "duplicate trackIds must replay, not conflict: {duplicate}"
    );
    assert_eq!(d.replayed(), 2);

    let conflict = call_tool(
        &mut d,
        "yeban_export_stems",
        json!({
            "outDir": out_str,
            "trackIds": [id1],
            "overwrite": true,
            "idempotencyKey": "KS",
        }),
    );
    assert_eq!(
        conflict["error"]["data"]["reason"],
        json!("idempotencyKeyConflict"),
        "different track subset must still conflict: {conflict}"
    );
}

#[test]
fn render_master_equivalent_intervals_replay_same_key() {
    let mut d = new_dispatcher();
    let _project = open_seed(&mut d, "render");
    let out = scratch_path("render_out", "wav");
    let out_str = out.display().to_string();

    let first = call_tool(
        &mut d,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": out_str,
            "overwrite": true,
            "idempotencyKey": "K1",
            "startTick": 0,
            "endTick": 1920,
        }),
    );
    assert_eq!(first["status"], "success", "first render: {first}");
    assert_eq!(first["data"]["frames"], json!(48_000), "{first}");
    assert_ne!(first["replayed"], json!(true));

    let end_only = call_tool(
        &mut d,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": out_str,
            "overwrite": true,
            "idempotencyKey": "K1",
            "endTick": 1920,
        }),
    );
    assert_eq!(
        end_only["replayed"],
        json!(true),
        "endTick-only must replay startTick:0+endTick: {end_only}"
    );
    assert_eq!(end_only["data"], first["data"]);
    assert_eq!(d.replayed(), 1);

    let duration = call_tool(
        &mut d,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": out_str,
            "overwrite": true,
            "idempotencyKey": "K1",
            "durationSeconds": 1,
        }),
    );
    assert_eq!(
        duration["replayed"],
        json!(true),
        "durationSeconds:1 (48000 frames) must replay tick range: {duration}"
    );
    assert_eq!(duration["data"], first["data"]);
    assert_eq!(d.replayed(), 2);

    let frames = call_tool(
        &mut d,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": out_str,
            "overwrite": true,
            "idempotencyKey": "K1",
            "frames": 48_000,
        }),
    );
    assert_eq!(
        frames["replayed"],
        json!(true),
        "frames:48000 must replay tick range/durationSeconds: {frames}"
    );
    assert_eq!(frames["data"], first["data"]);
    assert_eq!(d.replayed(), 3);

    let conflict = call_tool(
        &mut d,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": out_str,
            "overwrite": true,
            "idempotencyKey": "K1",
            "endTick": 960,
        }),
    );
    assert_eq!(
        conflict["error"]["data"]["reason"],
        json!("idempotencyKeyConflict"),
        "different interval must still conflict: {conflict}"
    );
}
