//! T-FIX-2020774 定向回归：
//! 1) 整轨预制里的跨轨宏引用（TrackVolume/TrackPan/MidiCc/DeviceParam/Master）
//!    另存后应用到第三轨不得被静默改写；目标存在则保留原指向，缺失则点名丢弃并警告。
//! 2) 应用用户库预制后，即使库文件被删除/写坏，保存/dryRun/force/saveAs/close
//!    都必须用会话内嵌快照成功落盘，不得把工程困死。

#![allow(missing_docs)]

use std::sync::{Mutex, MutexGuard, OnceLock};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

static ENV_LOCK: Mutex<()> = Mutex::new(());
static SCRATCH_ROOT: OnceLock<std::path::PathBuf> = OnceLock::new();

fn test_guard() -> (MutexGuard<'static, ()>, std::path::PathBuf) {
    let guard = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = SCRATCH_ROOT.get_or_init(|| {
        let scratch = std::env::temp_dir().join(format!(
            "yeban-t2020774-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&scratch).expect("scratch root");
        let appdata = scratch.join("appdata");
        std::fs::create_dir_all(&appdata).expect("appdata dir");
        // SAFETY: all tests in this binary serialize via ENV_LOCK before
        // reading these process-wide env vars.
        unsafe {
            std::env::set_var("HOME", &scratch);
            std::env::set_var("USERPROFILE", &scratch);
            std::env::set_var("XDG_DATA_HOME", scratch.join("xdg"));
            std::env::set_var("APPDATA", &appdata);
        }
        scratch
    });
    (guard, root.clone())
}

fn case_dir(root: &std::path::Path, tag: &str) -> std::path::PathBuf {
    let dir = root.join(format!(
        "{tag}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).expect("case dir");
    dir
}

fn call_tool(d: &mut Dispatcher, tool: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": tool, "arguments": args },
    })
    .to_string();
    let resp = d
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn open_new(d: &mut Dispatcher, path: &std::path::Path) -> (String, String) {
    let opened = call_tool(
        d,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "T2020774" }),
    );
    assert_eq!(opened["status"], json!("success"), "open: {opened}");
    let query = call_tool(
        d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    assert_eq!(query["status"], json!("success"), "query: {query}");
    let master = query["data"]["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let mut tracks: Vec<String> = query["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks map")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    let track = tracks.into_iter().next().expect("non-master track");
    (track, master)
}

fn track(d: &mut Dispatcher, track_id: &str) -> Value {
    let query = call_tool(
        d,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    assert_eq!(query["status"], json!("success"), "query track: {query}");
    query["data"]["project"]["tracks"][track_id].clone()
}

fn edit(d: &mut Dispatcher, args: Value) -> Value {
    call_tool(d, "yeban_edit_notes", args)
}

#[test]
fn cross_track_macro_mappings_are_preserved_or_dropped_with_warning() {
    let (_guard, root) = test_guard();
    let dir = case_dir(&root, "cross-track");
    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let (source, master) = open_new(&mut d, &dir.join("source.yeban"));
    let second = "01J8ZQ00000000000000000T02";
    let third = "01J8ZQ00000000000000000T03";
    let add_tracks = edit(
        &mut d,
        json!({
            "trackId": source,
            "autoMerge": true,
            "ops": [
                { "kind": "addTrack", "name": "Second", "trackKind": "Midi", "trackId": second },
                { "kind": "addTrack", "name": "Third", "trackKind": "Midi", "trackId": third },
                { "kind": "insertDevice", "trackId": second, "device": {
                    "deviceId": "01J8ZQ00000000000000000D02",
                    "name": "SecondFX", "kind": "InternalEffect",
                    "bypassed": false, "latencySamples": 0,
                    "params": [{ "name": "cutoff_hz", "value": 1200.0 }]
                } }
            ]
        }),
    );
    assert_eq!(
        add_tracks["status"],
        json!("success"),
        "setup tracks: {add_tracks}"
    );
    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": source, "presetId": "sys:yeban-synth:warm-analog-pad", "autoMerge": true }),
    );
    assert_eq!(
        applied["status"],
        json!("success"),
        "apply warm pad: {applied}"
    );
    let set_macro = call_tool(
        &mut d,
        "yeban_set_macro",
        json!({
            "trackId": source,
            "macroIndex": 0,
            "value": 0.5,
            "autoMerge": true,
            "mappings": [
                { "target": { "TrackVolume": { "track_id": second } }, "depth": -3.0 },
                { "target": { "TrackPan": { "track_id": second } }, "depth": 0.2 },
                { "target": { "TrackVolume": { "track_id": master } }, "depth": -2.0 },
                { "target": { "MidiCc": { "track_id": second, "controller": 74, "channel": 0 } }, "depth": 10.0 },
                { "target": { "DeviceParam": { "track_id": second, "slot_index": 0, "param_index": 0 } }, "depth": 0.5 },
                { "target": { "TrackVolume": { "track_id": source } }, "depth": -1.0 }
            ]
        }),
    );
    assert_eq!(
        set_macro["status"],
        json!("success"),
        "set mappings: {set_macro}"
    );
    let saved = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({ "trackId": source, "name": "Cross Track Snapshot", "scope": "track" }),
    );
    assert_eq!(saved["status"], json!("success"), "save preset: {saved}");
    let preset_id = saved["data"]["id"].as_str().expect("preset id").to_owned();
    let preset_path = saved["data"]["path"]
        .as_str()
        .expect("preset path")
        .to_owned();
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(&preset_path).expect("read preset json"))
            .expect("parse preset json");
    let mappings = doc["macros"][0]["mappings"]
        .as_array()
        .expect("saved mappings");
    assert_eq!(mappings.len(), 6, "all six mappings survive save: {doc}");
    assert_eq!(
        mappings[0]["target"]["TrackVolume"]["track_id"],
        json!(second)
    );
    assert_eq!(
        mappings[2]["target"]["TrackVolume"]["track_id"],
        json!(master)
    );
    assert_eq!(
        mappings[4]["target"]["DeviceParam"]["track_id"],
        json!(second),
        "saved preset must keep cross-track DeviceParam pointing at Second: {doc}"
    );
    assert_eq!(
        doc["source_track_id"],
        json!(source),
        "saved preset records source track: {doc}"
    );
    for mapping in mappings {
        assert!(
            !(mapping["target"]
                .as_object()
                .is_some_and(|t| t.contains_key("SendGain"))),
            "unexpected mapping: {mapping}"
        );
    }

    // 同工程应用到第三轨：跨轨目标保留原指向，源轨自映射重绑定到第三轨。
    let reapply = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": third, "presetId": preset_id, "autoMerge": true }),
    );
    assert_eq!(
        reapply["status"],
        json!("success"),
        "reapply same project: {reapply}"
    );
    assert!(
        !reapply
            .to_string()
            .contains("presetDanglingReferencesCleared"),
        "existing cross-track targets must not be dropped: {reapply}"
    );
    let third_mappings = track(&mut d, third)["macros"][0]["mappings"].clone();
    let targets = third_mappings.as_array().expect("third mappings");
    assert_eq!(
        targets.len(),
        6,
        "no mapping dropped when targets exist: {targets:?}"
    );
    assert_eq!(
        targets[0]["target"],
        json!({ "TrackVolume": { "track_id": second } }),
        "cross-track TrackVolume must keep pointing at Second: {targets:?}"
    );
    assert_eq!(
        targets[1]["target"],
        json!({ "TrackPan": { "track_id": second } }),
        "cross-track TrackPan must keep pointing at Second: {targets:?}"
    );
    assert_eq!(
        targets[2]["target"],
        json!({ "TrackVolume": { "track_id": master } }),
        "Master volume target must stay Master: {targets:?}"
    );
    assert_eq!(
        targets[3]["target"],
        json!({ "MidiCc": { "track_id": second, "controller": 74, "channel": 0 } }),
        "cross-track MidiCc must keep pointing at Second: {targets:?}"
    );
    assert_eq!(
        targets[4]["target"],
        json!({ "DeviceParam": { "track_id": second, "slot_index": 0, "param_index": 0 } }),
        "cross-track DeviceParam must keep Second slot/param: {targets:?}"
    );
    assert_eq!(
        targets[5]["target"],
        json!({ "TrackVolume": { "track_id": third } }),
        "self mapping must rebind to applied Third track: {targets:?}"
    );

    // 新工程不存在 Second/Master：跨轨映射点名丢弃并警告，自映射仍重绑定新轨道。
    let _ = call_tool(&mut d, "yeban_close_project", json!({ "saveFirst": false }));
    let (fresh, fresh_master) = open_new(&mut d, &dir.join("fresh.yeban"));
    let fresh_apply = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": fresh, "presetId": preset_id, "autoMerge": true }),
    );
    assert_eq!(
        fresh_apply["status"],
        json!("success"),
        "reapply cross project: {fresh_apply}"
    );
    let fresh_text = fresh_apply.to_string();
    assert!(
        fresh_text.contains("presetDanglingReferencesCleared")
            && fresh_text.contains("cross-track")
            && fresh_text.contains(second),
        "missing cross-track targets must be dropped with named warning: {fresh_apply}"
    );
    let fresh_mappings = track(&mut d, &fresh)["macros"][0]["mappings"].clone();
    let fresh_targets = fresh_mappings.as_array().expect("fresh mappings");
    assert_eq!(
        fresh_targets.len(),
        2,
        "missing Second mappings are dropped; existing Master and portable self remain: {fresh_targets:?}"
    );
    assert_eq!(
        fresh_targets[0]["target"],
        json!({ "TrackVolume": { "track_id": master } }),
        "Master target still exists in fresh project (master {fresh_master}) and must be preserved: {fresh_targets:?}"
    );
    assert_eq!(
        fresh_targets[1]["target"],
        json!({ "TrackVolume": { "track_id": fresh } }),
        "self mapping stays portable to fresh track {fresh_master}: {fresh_targets:?}"
    );
}

#[test]
fn applied_user_preset_survives_library_delete_and_corrupt_save_close() {
    let (_guard, root) = test_guard();
    let dir = case_dir(&root, "snapshot");
    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let (source, _master) = open_new(&mut d, &dir.join("seed.yeban"));
    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": source, "presetId": "sys:yeban-synth:warm-analog-pad", "autoMerge": true }),
    );
    assert_eq!(
        applied["status"],
        json!("success"),
        "seed system preset: {applied}"
    );
    let saved = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({ "trackId": source, "name": "Snapshot Preset", "scope": "track" }),
    );
    assert_eq!(
        saved["status"],
        json!("success"),
        "save user preset: {saved}"
    );
    let preset_id = saved["data"]["id"].as_str().expect("preset id").to_owned();
    let preset_path =
        std::path::PathBuf::from(saved["data"]["path"].as_str().expect("preset path"));
    assert!(preset_path.is_file(), "preset file exists before apply");

    let second = "01J8ZQ00000000000000000T02";
    let add = edit(
        &mut d,
        json!({
            "trackId": source,
            "autoMerge": true,
            "ops": [{ "kind": "addTrack", "name": "Second", "trackKind": "Midi", "trackId": second }]
        }),
    );
    assert_eq!(add["status"], json!("success"), "add second: {add}");
    let apply_user = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": second, "presetId": preset_id, "autoMerge": true }),
    );
    assert_eq!(
        apply_user["status"],
        json!("success"),
        "apply user preset: {apply_user}"
    );
    let initial_save = call_tool(&mut d, "yeban_save_project", json!({}));
    assert_eq!(
        initial_save["status"],
        json!("success"),
        "initial save: {initial_save}"
    );

    // 删库：仍可编辑并保存/预览/强制保存/另存/带保存关闭。
    std::fs::remove_file(&preset_path).expect("delete user library preset file");
    let edit_volume = |d: &mut Dispatcher, value: f64| {
        let response = edit(
            d,
            json!({
                "trackId": second,
                "autoMerge": true,
                "ops": [{ "kind": "setParam", "lane": "TrackVolume", "trackId": second, "value": value }]
            }),
        );
        assert_eq!(
            response["status"],
            json!("success"),
            "set volume {value}: {response}"
        );
    };
    edit_volume(&mut d, -7.0);
    let save_after_delete = call_tool(&mut d, "yeban_save_project", json!({}));
    assert_eq!(
        save_after_delete["status"],
        json!("success"),
        "save after library delete: {save_after_delete}"
    );
    let dry_run = call_tool(&mut d, "yeban_save_project", json!({ "dryRun": true }));
    assert_eq!(
        dry_run["status"],
        json!("success"),
        "dryRun after delete: {dry_run}"
    );

    // 写坏库文件：force 保存仍成功。
    std::fs::create_dir_all(preset_path.parent().expect("preset parent")).expect("parent dir");
    std::fs::write(&preset_path, b"{ not-json").expect("corrupt preset file");
    edit_volume(&mut d, -9.0);
    let force_save = call_tool(&mut d, "yeban_save_project", json!({ "force": true }));
    assert_eq!(
        force_save["status"],
        json!("success"),
        "force save after corrupt library: {force_save}"
    );

    // saveAs 仍成功，且新文件可重开；库仍坏时重开保存也成功。
    let as_path = dir.join("saved-as.yeban");
    let save_as = call_tool(
        &mut d,
        "yeban_save_project",
        json!({ "path": as_path.display().to_string() }),
    );
    assert_eq!(
        save_as["status"],
        json!("success"),
        "saveAs after corrupt library: {save_as}"
    );
    assert!(as_path.is_file(), "saveAs target written");
    edit_volume(&mut d, -11.0);
    let close = call_tool(&mut d, "yeban_close_project", json!({ "saveFirst": true }));
    assert_eq!(
        close["status"],
        json!("success"),
        "close saveFirst after corrupt library: {close}"
    );

    let reopened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "path": as_path.display().to_string() }),
    );
    assert_eq!(
        reopened["status"],
        json!("success"),
        "reopen saved-as project: {reopened}"
    );
    let volume = track(&mut d, second)["volume_db"]
        .as_f64()
        .expect("volume_db");
    assert!(
        (volume - (-11.0)).abs() < 1e-4,
        "reopened volume persisted: {volume}"
    );
    let save_reopened = call_tool(&mut d, "yeban_save_project", json!({}));
    assert!(
        save_reopened["status"] == json!("success")
            || save_reopened["data"]["saved"] == json!(false),
        "save after reopen with still-corrupt library must not fail: {save_reopened}"
    );
}

#[test]
fn opening_legacy_library_only_preset_captures_snapshot_before_library_loss() {
    let (_guard, root) = test_guard();
    let dir = case_dir(&root, "open-capture");
    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let project_path = dir.join("library-only.yeban");
    let (source, _master) = open_new(&mut d, &project_path);
    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": source, "presetId": "sys:yeban-synth:warm-analog-pad", "autoMerge": true }),
    );
    assert_eq!(
        applied["status"],
        json!("success"),
        "seed preset: {applied}"
    );
    let saved = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({ "trackId": source, "name": "Library Only Preset", "scope": "track" }),
    );
    assert_eq!(
        saved["status"],
        json!("success"),
        "save user preset: {saved}"
    );
    let preset_id = saved["data"]["id"].as_str().expect("preset id").to_owned();
    let preset_path =
        std::path::PathBuf::from(saved["data"]["path"].as_str().expect("preset path"));
    let second = "01J8ZQ00000000000000000T02";
    let setup = edit(
        &mut d,
        json!({
            "trackId": source,
            "autoMerge": true,
            "ops": [{ "kind": "addTrack", "name": "Second", "trackKind": "Midi", "trackId": second }]
        }),
    );
    assert_eq!(setup["status"], json!("success"), "add second: {setup}");
    let applied_user = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": second, "presetId": preset_id, "autoMerge": true }),
    );
    assert_eq!(
        applied_user["status"],
        json!("success"),
        "apply user preset: {applied_user}"
    );
    let save_without_embed = call_tool(
        &mut d,
        "yeban_save_project",
        json!({ "includeUserPresets": false }),
    );
    assert_eq!(
        save_without_embed["status"],
        json!("success"),
        "save without embedded presets: {save_without_embed}"
    );
    let close = call_tool(&mut d, "yeban_close_project", json!({ "saveFirst": false }));
    assert_eq!(
        close["status"],
        json!("success"),
        "close before reopen: {close}"
    );

    // 库文件此时仍在：打开旧式（未内嵌）工程后，会话应已捕获引用预制快照。
    let reopened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "path": project_path.display().to_string() }),
    );
    assert_eq!(
        reopened["status"],
        json!("success"),
        "reopen legacy project: {reopened}"
    );
    std::fs::remove_file(&preset_path).expect("delete preset library file after open");
    let edit_volume = edit(
        &mut d,
        json!({
            "trackId": second,
            "autoMerge": true,
            "ops": [{ "kind": "setParam", "lane": "TrackVolume", "trackId": second, "value": -13.0 }]
        }),
    );
    assert_eq!(
        edit_volume["status"],
        json!("success"),
        "edit after library loss: {edit_volume}"
    );
    let save_after_loss = call_tool(&mut d, "yeban_save_project", json!({}));
    assert_eq!(
        save_after_loss["status"],
        json!("success"),
        "save captured snapshot after library loss: {save_after_loss}"
    );
    let close = call_tool(&mut d, "yeban_close_project", json!({ "saveFirst": false }));
    assert_eq!(
        close["status"],
        json!("success"),
        "close after capture save: {close}"
    );
    let reopen_final = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "path": project_path.display().to_string() }),
    );
    assert_eq!(
        reopen_final["status"],
        json!("success"),
        "reopen after embedded capture: {reopen_final}"
    );
    let volume = track(&mut d, second)["volume_db"]
        .as_f64()
        .expect("volume_db");
    assert!(
        (volume - (-13.0)).abs() < 1e-4,
        "captured snapshot persisted volume: {volume}"
    );
}
