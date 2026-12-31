//! T-FIX-2020552 回归：
//! 1. 同批重复目标写不再静默 last-wins（warnings 披露重复目标 op）
//! 2. orphan clip nextStep 可调用 placement 形式 + title/opSummary 音符数 + 多 orphan 全披露
//! 3. save-as 目标存在 nextStep 保留 path 占位 + needsReplacement，不降级为原地保存
//! 4. create 失败（锁障碍）回滚孤儿工程文件（或披露孤儿恢复路径）
//! 5. import_beats beatFileInvalid nextStep 保持 string path 并让人先修文件内容
//! 6. idempotent replay 顶层保留首次完整 data/status/isError
//! 7. edit_notes 错误 nextStep 对必填字段给合法值、弯音曲线钳位保持 [[tick,cents]]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn scratch_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20261231-batch-{tag}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn open_created(dispatcher: &mut Dispatcher, dir: &Path, tag: &str) -> (PathBuf, String) {
    let path = dir.join(format!("{tag}.yeban"));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": tag,
            "seed": { "trackCount": 1 }
        }),
    );
    assert_eq!(opened["status"], "success", "create failed: {opened}");
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let track_id = q["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .cloned()
        .expect("seeded track");
    (path, track_id)
}

fn warning_codes(resp: &Value) -> Vec<String> {
    resp["data"]["warnings"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|w| w["code"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn replace_placeholder(value: &mut Value, replacement: &str) {
    match value {
        Value::String(text) if text == "<replace>" => *text = replacement.to_owned(),
        Value::Array(items) => {
            for item in items {
                replace_placeholder(item, replacement);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                replace_placeholder(item, replacement);
            }
        }
        _ => {}
    }
}

#[test]
fn duplicate_target_writes_warn_instead_of_silent_last_wins() {
    let dir = scratch_dir("dup");
    let mut d = new_dispatcher();
    let (_path, track_id) = open_created(&mut d, &dir, "dup");

    // 插入一台设备供 bypass/setParam 复用。
    let inserted = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{
                "kind": "insertDevice",
                "device": {
                    "deviceId": "01J8ZQ000000000000000000DV",
                    "name": "Probe",
                    "kind": "InternalEffect",
                    "bypassed": false,
                    "latencySamples": 0,
                    "params": []
                }
            }]
        }),
    );
    assert_eq!(inserted["status"], "success", "insert device: {inserted}");

    let cases = [
        json!([
            { "kind": "setTrackMute", "trackIds": [track_id], "value": true },
            { "kind": "setTrackMute", "trackId": track_id, "value": false }
        ]),
        json!([
            { "kind": "setTrackSolo", "trackId": track_id, "value": true },
            { "kind": "setTrackSolo", "trackId": track_id, "value": false }
        ]),
        json!([
            { "kind": "setTrackName", "trackId": track_id, "name": "Alpha" },
            { "kind": "setTrackName", "trackId": track_id, "name": "Beta" }
        ]),
        json!([
            { "kind": "setDeviceBypassed", "trackId": track_id, "deviceId": "01J8ZQ000000000000000000DV", "bypassed": true },
            { "kind": "setDeviceBypassed", "trackId": track_id, "deviceId": "01J8ZQ000000000000000000DV", "bypassed": false }
        ]),
        json!([
            { "kind": "setParam", "trackId": track_id, "lane": "TrackVolume", "value": 0.0 },
            { "kind": "setParam", "trackId": track_id, "lane": "TrackVolume", "value": -6.0 }
        ]),
    ];
    for ops in cases {
        let resp = call_tool(
            &mut d,
            "yeban_edit_notes",
            json!({ "trackId": track_id, "autoMerge": true, "ops": ops.clone() }),
        );
        if resp["status"] == "success" {
            let warnings = warning_codes(&resp);
            assert!(
                warnings.contains(&"duplicateOperationTarget".to_owned()),
                "duplicate target write must be disclosed, got warnings={warnings:?}: {resp}"
            );
            let duplicate = resp["data"]["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .find(|w| w["code"] == "duplicateOperationTarget")
                .unwrap();
            assert!(duplicate.get("target").is_some(), "{duplicate}");
            assert!(duplicate.get("firstOpIndex").is_some(), "{duplicate}");
            assert!(duplicate.get("opIndex").is_some(), "{duplicate}");
            assert!(
                duplicate["hint"].as_str().is_some_and(|h| !h.is_empty()),
                "{duplicate}"
            );
        } else {
            // 例外型的严格模型校验（如 SetTrackName 同批 op 状态串行不一致）
            // 会把整批响亮拒绝；不能静默返回 success 无 warning。
            assert_eq!(resp["status"], json!("error"), "{resp}");
            let text = resp["data"].to_string();
            assert!(
                text.contains("duplicateOperationTarget")
                    || text.contains("SetTrackName")
                    || text.contains("OpStateMismatch"),
                "loud rejection must identify the conflict: {resp}"
            );
            assert_eq!(resp["data"]["stateChanged"], json!(false), "{resp}");
        }
    }
}

#[test]
fn orphan_create_nextstep_is_callable_and_counts_notes() {
    let dir = scratch_dir("orphan");
    let mut d = new_dispatcher();
    let (_path, track_id) = open_created(&mut d, &dir, "orphan");

    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "create": true,
            "clipName": "Second",
            "trackId": track_id,
            "ops": [{
                "kind": "addNotes",
                "notes": [
                    { "startTick": 0, "pitch": 50, "durationTicks": 480 },
                    { "startTick": 480, "pitch": 52, "durationTicks": 480 }
                ]
            }]
        }),
    );
    assert_eq!(resp["status"], "success", "orphan create: {resp}");
    assert!(
        warning_codes(&resp).contains(&"orphanClipCreated".to_owned()),
        "{resp}"
    );
    let title = resp["data"]["proposal"]["title"].as_str().unwrap_or("");
    assert!(
        title.contains("2 个音符"),
        "title must count addNotes: {resp}"
    );
    let summary = resp["data"]["proposal"]["opSummary"]
        .as_array()
        .and_then(|items| items.first())
        .expect("opSummary");
    assert_eq!(summary["note_count"], json!(2), "opSummary: {summary}");

    let next = &resp["data"]["nextStep"];
    assert_eq!(next["tool"], json!("yeban_edit_notes"), "{next}");
    let args = next["arguments"].as_object().expect("nextStep arguments");
    assert!(
        args.get("ops")
            .and_then(Value::as_array)
            .is_some_and(|ops| ops.is_empty()),
        "must not use unknown placeClip op: {next}"
    );
    assert!(
        args.get("clipId").and_then(Value::as_str).is_some(),
        "{next}"
    );
    assert_eq!(args["placement"]["kind"], json!("add"), "{next}");
    assert_eq!(args["placement"]["trackId"], json!("<replace>"), "{next}");
    assert_eq!(args["placement"]["startTick"], json!(0), "{next}");

    let mut follow_args = next["arguments"].clone();
    replace_placeholder(&mut follow_args, &track_id);
    let followed = call_tool(&mut d, "yeban_edit_notes", follow_args);
    assert_eq!(
        followed["status"], "success",
        "literal follow failed: {followed}"
    );
    let q = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let placements = q["data"]["project"]["tracks"][&track_id]["clips"]
        .as_object()
        .expect("clips");
    assert_eq!(placements.len(), 1, "orphan clip must be placed: {q}");

    // batch duplicateClip x2：两条 orphan 都必须被 nextStep 提及。
    let q = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["clip_pool"], "clipLimit": 1 }),
    );
    let source_clip = q["data"]["project"]["clip_pool"]
        .as_object()
        .and_then(|pool| pool.keys().next())
        .cloned()
        .expect("existing clip");
    let duplicates = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "clipId": source_clip,
            "trackId": track_id,
            "ops": [
                { "kind": "duplicateClip", "name": "copy-one" },
                { "kind": "duplicateClip", "name": "copy-two" }
            ]
        }),
    );
    assert_eq!(
        duplicates["status"], "success",
        "duplicate batch: {duplicates}"
    );
    let orphan_ids: Vec<String> = duplicates["data"]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["code"] == "orphanClipCreated")
        .filter_map(|w| w["clipId"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(orphan_ids.len(), 2, "{duplicates}");
    let next_text = duplicates["data"]["nextStep"].to_string();
    for id in &orphan_ids {
        assert!(
            next_text.contains(id),
            "nextStep must mention orphan {id}: {next_text}"
        );
    }
}

#[test]
fn save_as_conflict_nextstep_keeps_path_placeholder() {
    let dir = scratch_dir("saveas");
    let mut d = new_dispatcher();
    let (active_path, _track_id) = open_created(&mut d, &dir, "active");
    let existing = dir.join("occupied.yeban");
    std::fs::write(&existing, b"occupied target").unwrap();
    let resp = call_tool(
        &mut d,
        "yeban_save_project",
        json!({ "path": existing.display().to_string() }),
    );
    assert_eq!(resp["status"], json!("error"), "{resp}");
    assert_eq!(
        resp["data"]["reason"],
        json!("saveAsTargetExists"),
        "{resp}"
    );
    let next = &resp["data"]["nextStep"];
    assert_eq!(next["arguments"]["path"], json!("<replace>"), "{resp}");
    assert_eq!(next["needsReplacement"], json!(true), "{resp}");
    assert!(
        next["action"]
            .as_str()
            .is_some_and(|a| a.contains("path") && a.contains("另存")),
        "{next}"
    );
    assert_eq!(
        std::fs::read(&existing).unwrap(),
        b"occupied target",
        "existing target must stay intact"
    );

    let fresh = dir.join("fresh.yeban");
    let mut follow_args = next["arguments"].clone();
    replace_placeholder(&mut follow_args, &fresh.display().to_string());
    let followed = call_tool(&mut d, "yeban_save_project", follow_args);
    assert_eq!(
        followed["status"], "success",
        "literal follow failed: {followed}"
    );
    assert_eq!(followed["data"]["path"], json!(fresh.display().to_string()));
    assert!(fresh.exists());
    assert!(active_path.exists());
    assert_eq!(std::fs::read(&existing).unwrap(), b"occupied target");
}

#[test]
fn failed_create_rolls_back_orphan_project_file() {
    let dir = scratch_dir("createorphan");
    let mut d = new_dispatcher();
    let path = dir.join("orphaned.yeban");
    let lock = dir.join("orphaned.yeban.lock");
    // 预置目录型 lock 障碍：写工程成功、拿锁失败。
    std::fs::create_dir(&lock).unwrap();
    let resp = call_tool(
        &mut d,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "Orphan Probe",
            "seed": { "trackCount": 1 }
        }),
    );
    assert_eq!(
        resp["status"],
        json!("error"),
        "lock obstacle must fail: {resp}"
    );
    if path.exists() {
        // 允许替代方案：明确披露孤儿与其恢复路径，且 stateChanged=true。
        assert_eq!(resp["data"]["stateChanged"], json!(true), "{resp}");
        let text = resp["data"].to_string();
        assert!(text.contains(&path.display().to_string()), "{resp}");
        assert!(text.contains("open_project"), "{resp}");
    } else {
        // 首选：原子回滚，不留孤儿有效工程。
        assert!(resp["data"]["orphanProjectPath"].is_null(), "{resp}");
    }
    // 移除障碍后，同一路径应可正常新建（未被孤儿占用）。
    std::fs::remove_dir(&lock).unwrap();
    let retry = call_tool(
        &mut d,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "Orphan Probe",
            "seed": { "trackCount": 1 }
        }),
    );
    assert_eq!(
        retry["status"], "success",
        "retry after obstacle removal: {retry}"
    );
}

#[test]
fn import_beats_nextstep_keeps_string_path_and_asks_fix_contents() {
    let dir = scratch_dir("beats");
    let mut d = new_dispatcher();
    let (_path, _track_id) = open_created(&mut d, &dir, "beats");
    let beats = dir.join("huge_gap.csv");
    std::fs::write(&beats, "0\n100000\n200000\n").unwrap();
    let resp = call_tool(
        &mut d,
        "yeban_import_beats",
        json!({ "path": beats.display().to_string() }),
    );
    assert_eq!(resp["status"], json!("error"), "{resp}");
    assert_eq!(resp["data"]["reason"], json!("beatFileInvalid"), "{resp}");
    let next = &resp["data"]["nextStep"];
    assert_eq!(
        next["arguments"]["path"],
        json!(beats.display().to_string()),
        "path must stay string, not clamped number: {next}"
    );
    assert!(
        next["action"]
            .as_str()
            .is_some_and(|a| a.contains("beat") || a.contains("文件")),
        "{next}"
    );
    // 修文件内容后照 nextStep.arguments 原样重试即可成功。
    std::fs::write(&beats, "0\n0.5\n1\n").unwrap();
    let followed = call_tool(&mut d, "yeban_import_beats", next["arguments"].clone());
    assert_eq!(
        followed["status"], "success",
        "literal follow failed: {followed}"
    );
}

#[test]
fn idempotent_replay_keeps_top_level_data_and_status() {
    let dir = scratch_dir("replay");
    let mut d = new_dispatcher();
    let (path, track_id) = open_created(&mut d, &dir, "replay");
    let q = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["clip_pool"], "clipLimit": 1 }),
    );
    let clip_id = q["data"]["project"]["clip_pool"]
        .as_object()
        .and_then(|pool| pool.keys().next())
        .cloned()
        .expect("clip");
    let proposal = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [{ "kind": "add", "note": { "startTick": 960, "pitch": 67, "durationTicks": 240 } }]
        }),
    );
    assert_eq!(proposal["status"], "success", "{proposal}");
    let proposal_id = proposal["data"]["proposal"]["proposalId"]
        .as_str()
        .unwrap()
        .to_owned();
    call_tool(&mut d, "yeban_save_project", json!({}));
    let args = json!({
        "proposalId": proposal_id,
        "commitMessage": "merge replay probe",
        "idempotencyKey": "replay-key-1"
    });
    let first = call_tool(&mut d, "yeban_merge_proposal", args.clone());
    assert_eq!(first["status"], "success", "first merge: {first}");
    let replay = call_tool(&mut d, "yeban_merge_proposal", args);
    assert_eq!(replay["status"], "success", "replay merge: {replay}");
    assert_eq!(replay["isError"], json!(false), "{replay}");
    assert_eq!(replay["replayed"], json!(true), "{replay}");
    assert_eq!(
        replay["data"], first["data"],
        "replay must mirror full data: {replay}"
    );
    assert!(replay.get("response").is_some(), "{replay}");
    assert!(path.exists());
}

#[test]
fn edit_notes_error_nextstep_keeps_required_fields_and_curve_array() {
    let dir = scratch_dir("nextstep");
    let mut d = new_dispatcher();
    let (_path, track_id) = open_created(&mut d, &dir, "nextstep");
    // 建一个 MIDI clip 供 add 音符。
    let created = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "create": true,
            "clipName": "Notes",
            "ops": [{ "kind": "add", "note": { "startTick": 0, "pitch": 60, "durationTicks": 480 } }]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    let clip_id = created["data"]["resolvedIds"]["clipId"]
        .as_str()
        .or_else(|| created["data"]["proposal"]["opSummary"][0]["clip_id"].as_str())
        .expect("clipId")
        .to_owned();

    // A: durationTicks=0 ⇒ 必填 durationTicks 给合法值（不被删）。
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "startTick": 4320, "pitch": 60, "durationTicks": 0 } }]
        }),
    );
    assert_eq!(resp["status"], json!("error"), "{resp}");
    let next = &resp["data"]["nextStep"];
    let note = &next["arguments"]["ops"][0]["note"];
    assert!(
        note["durationTicks"].as_u64().is_some_and(|d| d >= 1),
        "durationTicks must be legal integer, not removed: {next}"
    );
    let followed = call_tool(&mut d, "yeban_edit_notes", next["arguments"].clone());
    assert_eq!(
        followed["status"], "success",
        "duration follow failed: {followed}"
    );

    // B: startTick=-480 ⇒ nextStep 给合法 startTick，不删。
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "startTick": -480, "pitch": 62, "durationTicks": 480 } }]
        }),
    );
    assert_eq!(resp["status"], json!("error"), "{resp}");
    let next = &resp["data"]["nextStep"];
    let note = &next["arguments"]["ops"][0]["note"];
    assert!(
        note["startTick"].as_u64().is_some(),
        "startTick must be legal integer, not removed: {next}"
    );
    let followed = call_tool(&mut d, "yeban_edit_notes", next["arguments"].clone());
    assert_eq!(
        followed["status"], "success",
        "startTick follow failed: {followed}"
    );

    // C: bend +100000 ⇒ nextStep 钳到 [[0,1200]]，不能腐化成标量 -1200。
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{
                "kind": "add",
                "note": { "startTick": 4320, "pitch": 64, "durationTicks": 480, "pitchBendCurve": [[0, 100000]] }
            }]
        }),
    );
    assert_eq!(resp["status"], json!("error"), "{resp}");
    let next = &resp["data"]["nextStep"];
    let curve = &next["arguments"]["ops"][0]["note"]["pitchBendCurve"];
    assert_eq!(
        curve,
        &json!([[0, 1200]]),
        "bend clamp must stay pair array: {next}"
    );
    let followed = call_tool(&mut d, "yeban_edit_notes", next["arguments"].clone());
    assert_eq!(
        followed["status"], "success",
        "bend follow failed: {followed}"
    );
}
