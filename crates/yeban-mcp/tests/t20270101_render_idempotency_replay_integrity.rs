//! T-FIX-2020728 回归（ISS-MYAEU0ZG-DA2483 + ISS-MYADJTHF-B34C19）：
//! - 同步 render / export_midi / musicxml / stems 的幂等重放必须重验落盘内容，
//!   被替换/篡改后不得回放描述旧 sha 的成功回执，必须重算并恢复产物。
//! - render_master_start 同键同参重放回结构化信封（status/data 齐全）且
//!   state/phase 反映任务当前真实状态（done 不再陈旧报 rendering）。
//! - render_master 与 render_master_start 共用幂等键命名空间：同键同参跨入口
//!   重放，不并发/二次渲染；同键异参响亮冲突、零执行、不落第二份文件。

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call(d: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = d
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(resp).expect("serialize response");
    value
        .get("result")
        .cloned()
        .unwrap_or_else(|| panic!("missing result: {value}"))
}

fn scratch_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270101-idem-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn open_demo(d: &mut Dispatcher) {
    let opened = call(d, "yeban_open_project", json!({ "sample": "demo" }));
    assert_eq!(opened["status"], "success", "open demo: {opened}");
}

fn sha_of(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    yeban_model::AssetHash::of_bytes(&bytes).as_str().to_owned()
}

fn assert_receipt_sha_matches_disk(receipt: &Value, path: &Path) {
    let expected = receipt["data"]["sha256"]
        .as_str()
        .unwrap_or_else(|| panic!("receipt missing sha256: {receipt}"));
    assert_eq!(
        sha_of(path),
        expected,
        "receipt sha256 must certify bytes actually on disk: {path:?}"
    );
}

fn poll_done(d: &mut Dispatcher, render_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let status = call(
            d,
            "yeban_render_master_status",
            json!({ "renderId": render_id, "includeResult": true }),
        );
        let state = status["data"]["state"].as_str().unwrap_or("");
        if state == "done" {
            return status;
        }
        assert!(
            state == "rendering",
            "render {render_id} unexpectedly terminal non-done: {status}"
        );
        assert!(
            Instant::now() < deadline,
            "render {render_id} timeout: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sync_render_and_exports_revalidate_output_content_on_replay() {
    let dir = scratch_dir("content");
    let mut d = new_dispatcher();
    open_demo(&mut d);

    // 1) 同步 render：替换 SENTINEL / 同长翻转末字节后，重放必须重算恢复产物。
    let wav = dir.join("master.wav");
    let render_args = json!({
        "format": "wav",
        "frames": 4800,
        "path": wav.display().to_string(),
        "overwrite": true,
        "idempotencyKey": "VK1",
    });
    let first = call(&mut d, "yeban_render_master", render_args.clone());
    assert_eq!(first["status"], "success", "first render: {first}");
    assert_ne!(
        first["replayed"],
        json!(true),
        "first call cannot be replay"
    );
    assert_receipt_sha_matches_disk(&first, &wav);

    std::fs::write(&wav, b"SENTINEL").expect("tamper");
    let replay = call(&mut d, "yeban_render_master", render_args.clone());
    assert_eq!(replay["status"], "success", "replay after tamper: {replay}");
    assert_ne!(
        replay["replayed"],
        json!(true),
        "tampered output must invalidate cache and re-execute, not replay: {replay}"
    );
    assert_eq!(std::fs::read(&wav).unwrap(), std::fs::read(&wav).unwrap());
    assert_ne!(std::fs::read(&wav).unwrap(), b"SENTINEL");
    assert_receipt_sha_matches_disk(&replay, &wav);

    // 同大小篡改（只翻转最后一个字节）也必须被发现。
    let mut bytes = std::fs::read(&wav).unwrap();
    *bytes.last_mut().unwrap() ^= 0xFF;
    std::fs::write(&wav, &bytes).unwrap();
    let replay_same_size = call(&mut d, "yeban_render_master", render_args.clone());
    assert_eq!(replay_same_size["status"], "success");
    assert_ne!(
        replay_same_size["replayed"],
        json!(true),
        "same-size tamper must invalidate cache: {replay_same_size}"
    );
    assert_receipt_sha_matches_disk(&replay_same_size, &wav);

    // 删文件仍重算（既有行为保持）。
    std::fs::remove_file(&wav).unwrap();
    let replay_deleted = call(&mut d, "yeban_render_master", render_args.clone());
    assert_eq!(replay_deleted["status"], "success");
    assert_ne!(replay_deleted["replayed"], json!(true));
    assert_receipt_sha_matches_disk(&replay_deleted, &wav);

    // 2) export_midi：篡改 .mid 后重放不得回旧 sha 缓存。
    let midi = dir.join("a.mid");
    let midi_args = json!({
        "path": midi.display().to_string(),
        "overwrite": true,
        "idempotencyKey": "MK",
    });
    let first_midi = call(&mut d, "yeban_export_midi", midi_args.clone());
    assert_eq!(first_midi["status"], "success", "export midi: {first_midi}");
    assert_receipt_sha_matches_disk(&first_midi, &midi);
    std::fs::write(&midi, b"SENTINEL").unwrap();
    let replay_midi = call(&mut d, "yeban_export_midi", midi_args.clone());
    assert_eq!(
        replay_midi["status"], "success",
        "midi replay: {replay_midi}"
    );
    assert_ne!(
        replay_midi["replayed"],
        json!(true),
        "tampered midi must re-execute: {replay_midi}"
    );
    assert_ne!(std::fs::read(&midi).unwrap(), b"SENTINEL");
    assert_receipt_sha_matches_disk(&replay_midi, &midi);

    // 3) export_musicxml：篡改 .musicxml 后重放不得回旧 sha 缓存。
    let xml = dir.join("a.musicxml");
    let xml_args = json!({
        "path": xml.display().to_string(),
        "overwrite": true,
        "idempotencyKey": "XK",
    });
    let first_xml = call(&mut d, "yeban_export_musicxml", xml_args.clone());
    assert_eq!(
        first_xml["status"], "success",
        "export musicxml: {first_xml}"
    );
    assert_receipt_sha_matches_disk(&first_xml, &xml);
    std::fs::write(&xml, b"SENTINEL").unwrap();
    let replay_xml = call(&mut d, "yeban_export_musicxml", xml_args.clone());
    assert_eq!(replay_xml["status"], "success", "xml replay: {replay_xml}");
    assert_ne!(
        replay_xml["replayed"],
        json!(true),
        "tampered musicxml must re-execute: {replay_xml}"
    );
    assert_ne!(std::fs::read(&xml).unwrap(), b"SENTINEL");
    assert_receipt_sha_matches_disk(&replay_xml, &xml);

    // 4) export_stems：目录内清单被篡改也必须使整条缓存失效并重写。
    let stems = dir.join("stems");
    let stems_args = json!({
        "outDir": stems.display().to_string(),
        "overwrite": true,
        "idempotencyKey": "SK1",
        "trackIds": [],
    });
    // trackIds 空数组会被拒绝；省略 trackIds 导出全部。
    let mut stems_args = stems_args;
    stems_args.as_object_mut().unwrap().remove("trackIds");
    let first_stems = call(&mut d, "yeban_export_stems", stems_args.clone());
    assert_eq!(
        first_stems["status"], "success",
        "export stems: {first_stems}"
    );
    let manifest = first_stems["data"]["manifestPath"]
        .as_str()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| stems.join("stems-manifest.json"));
    let original_manifest = std::fs::read(&manifest).expect("manifest exists");
    std::fs::write(&manifest, b"SENTINEL").unwrap();
    let replay_stems = call(&mut d, "yeban_export_stems", stems_args.clone());
    assert_eq!(
        replay_stems["status"], "success",
        "stems replay: {replay_stems}"
    );
    assert_ne!(
        replay_stems["replayed"],
        json!(true),
        "tampered stems manifest must re-execute: {replay_stems}"
    );
    assert_ne!(std::fs::read(&manifest).unwrap(), b"SENTINEL");
    assert_eq!(
        std::fs::read(&manifest).unwrap(),
        original_manifest,
        "stems re-execution must restore the manifest bytes"
    );
}

#[test]
fn async_render_start_replay_is_structured_and_reflects_current_state() {
    let dir = scratch_dir("async");
    let mut d = new_dispatcher();
    open_demo(&mut d);
    let wav = dir.join("async.wav");
    let args = json!({
        "format": "wav",
        "frames": 4800,
        "path": wav.display().to_string(),
        "overwrite": true,
        "idempotencyKey": "AK",
    });
    let first = call(&mut d, "yeban_render_master_start", args.clone());
    assert_eq!(first["status"], "success", "start: {first}");
    assert_ne!(first["replayed"], json!(true));
    let render_id = first["data"]["renderId"]
        .as_str()
        .expect("renderId")
        .to_owned();
    assert_eq!(first["data"]["state"], "rendering");

    // 同步入口同 key 同参立刻重试：必须命中异步缓存回放，不得并发再渲一份。
    let sync_retry = call(&mut d, "yeban_render_master", args.clone());
    assert_eq!(
        sync_retry["status"], "success",
        "sync cross replay: {sync_retry}"
    );
    assert_eq!(
        sync_retry["replayed"],
        json!(true),
        "sync retry during/after async must replay: {sync_retry}"
    );
    assert_eq!(
        sync_retry["data"]["renderId"],
        json!(render_id),
        "cross replay must return the same async render identity: {sync_retry}"
    );

    poll_done(&mut d, &render_id);

    // 完成后同 key 同参重放：结构化信封齐全，且 state/phase 为真实 done。
    let replay = call(&mut d, "yeban_render_master_start", args.clone());
    assert_eq!(replay["status"], "success", "start replay: {replay}");
    assert_eq!(replay["isError"], json!(false), "replay: {replay}");
    assert_eq!(replay["replayed"], json!(true), "replay: {replay}");
    assert_eq!(
        replay["data"]["renderId"],
        json!(render_id),
        "replay: {replay}"
    );
    assert_eq!(
        replay["data"]["state"], "done",
        "replay must reflect actual done state, not stale rendering: {replay}"
    );
    assert_eq!(replay["data"]["phase"], "done", "replay: {replay}");
    assert_eq!(
        replay["structuredContent"]["state"], "done",
        "structuredContent must carry actual state: {replay}"
    );
    let text = replay["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        text.contains("state=done") && !text.contains("state=rendering"),
        "text summary must not claim stale rendering: {text:?}"
    );

    // 异步 done 产物被替换后重放：失效并启动新任务恢复盘上文件。
    std::fs::write(&wav, b"SENTINEL").unwrap();
    let restarted = call(&mut d, "yeban_render_master_start", args.clone());
    assert_eq!(
        restarted["status"], "success",
        "restart after tamper: {restarted}"
    );
    assert_ne!(
        restarted["replayed"],
        json!(true),
        "tampered async output must not replay cached success: {restarted}"
    );
    let new_id = restarted["data"]["renderId"]
        .as_str()
        .expect("new renderId");
    assert_ne!(new_id, render_id, "must be a fresh render after tamper");
    poll_done(&mut d, new_id);
    assert_ne!(std::fs::read(&wav).unwrap(), b"SENTINEL");
}

#[test]
fn render_idempotency_key_is_shared_and_cross_checked_between_sync_and_async() {
    let dir = scratch_dir("cross");
    let mut d = new_dispatcher();
    open_demo(&mut d);
    let a = dir.join("a.wav");
    let b = dir.join("b.wav");
    let c = dir.join("c.wav");
    let e = dir.join("e.wav");

    // async 绑定 XK → sync 同 key 异参必须响亮冲突且零执行。
    let async_args = json!({
        "format": "wav",
        "frames": 4800,
        "path": a.display().to_string(),
        "overwrite": true,
        "idempotencyKey": "XK",
    });
    let started = call(&mut d, "yeban_render_master_start", async_args.clone());
    assert_eq!(started["status"], "success", "start XK: {started}");
    let rid = started["data"]["renderId"]
        .as_str()
        .expect("renderId")
        .to_owned();
    poll_done(&mut d, &rid);

    let conflict_sync = call(
        &mut d,
        "yeban_render_master",
        json!({
            "format": "wav",
            "frames": 9600,
            "path": b.display().to_string(),
            "overwrite": true,
            "idempotencyKey": "XK",
        }),
    );
    assert_eq!(
        conflict_sync["error"]["data"]["reason"], "idempotencyKeyConflict",
        "sync with same key different args must conflict: {conflict_sync}"
    );
    assert!(
        !b.exists(),
        "conflicting sync call must not write: {conflict_sync}"
    );

    // sync 同参回放 async 回执（同 renderId，无新任务）。
    let sync_same = call(&mut d, "yeban_render_master", async_args.clone());
    assert_eq!(
        sync_same["status"], "success",
        "sync same args: {sync_same}"
    );
    assert_eq!(
        sync_same["replayed"],
        json!(true),
        "sync same args: {sync_same}"
    );
    assert_eq!(sync_same["data"]["renderId"], json!(rid));

    // sync 绑定 SK → async 同 key 异参必须响亮冲突且零任务/零落盘。
    let sync_args = json!({
        "format": "wav",
        "frames": 4800,
        "path": c.display().to_string(),
        "overwrite": true,
        "idempotencyKey": "SK",
    });
    let first_sync = call(&mut d, "yeban_render_master", sync_args.clone());
    assert_eq!(first_sync["status"], "success", "sync SK: {first_sync}");
    let conflict_async = call(
        &mut d,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "frames": 9600,
            "path": e.display().to_string(),
            "overwrite": true,
            "idempotencyKey": "SK",
        }),
    );
    assert_eq!(
        conflict_async["error"]["data"]["reason"], "idempotencyKeyConflict",
        "async with same key different args must conflict: {conflict_async}"
    );
    assert!(
        !e.exists(),
        "conflicting async call must not write: {conflict_async}"
    );
    assert!(
        conflict_async["data"].get("renderId").is_none(),
        "conflicting async call must not start a task: {conflict_async}"
    );

    // async 同参回放 sync 回执（不得另起任务）。
    let async_same = call(&mut d, "yeban_render_master_start", sync_args.clone());
    assert_eq!(
        async_same["status"], "success",
        "async same args: {async_same}"
    );
    assert_eq!(
        async_same["replayed"],
        json!(true),
        "async same args: {async_same}"
    );
    assert!(
        async_same["data"].get("renderId").is_none(),
        "async replay of sync receipt must not start a new render: {async_same}"
    );
    assert_eq!(
        async_same["data"]["path"],
        json!(c.display().to_string()),
        "async replay returns the original sync receipt target: {async_same}"
    );
}
