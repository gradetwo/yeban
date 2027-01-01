//! T-FIX-2020749 定向回归：
//! 1) 另存 track 预制时 SendGain 宏映射不能原样保存项目内 edge_id；应用时按
//!    Aux 名重绑定到目标轨当前 SendToAux 边，目标缺失/旧版裸边引用则清除并警告。
//! 2) 另存 track 预制必须捕获内部乐器与手工设备；应用时设备链重排后宏 slot
//!    要重映射到原目标设备（Reverb），不得静默指到顶替槽位的 Saturation。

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
            "yeban-t2020749-{}-{}",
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

fn open_project(d: &mut Dispatcher, path: &std::path::Path) -> String {
    let opened = call_tool(
        d,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "T2020749" }),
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
        .expect("master id");
    let mut tracks: Vec<String> = query["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks map")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    tracks.into_iter().next().expect("non-master track")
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

fn device_names(t: &Value) -> Vec<String> {
    t["devices"]
        .as_array()
        .expect("devices array")
        .iter()
        .map(|device| device["name"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn send_mapping_edge_id(macro_value: &Value) -> Option<String> {
    macro_value["mappings"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|mapping| {
            mapping["target"]["SendGain"]["edge_id"]
                .as_str()
                .map(str::to_owned)
        })
}

#[test]
fn send_gain_macro_maps_by_aux_across_projects_and_warns_when_missing() {
    let (_guard, root) = test_guard();
    let dir = case_dir(&root, "send-gain");
    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let source_track = open_project(&mut d, &dir.join("source.yeban"));
    let aux_old = "01J8ZQ000000000000000000AX";
    let edge_old = "01J8ZQ000000000000000000EG";
    let aux_ops = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": source_track,
            "autoMerge": true,
            "ops": [
                { "kind": "addTrack", "name": "Hall", "trackKind": "AuxReturn", "trackId": aux_old },
                { "kind": "connectRouting", "edgeId": edge_old, "sourceNode": source_track,
                  "destinationNode": aux_old, "edgeKind": "SendToAux", "gainDb": -9.0 }
            ]
        }),
    );
    assert_eq!(
        aux_ops["status"],
        json!("success"),
        "add aux/send: {aux_ops}"
    );
    // 用纯混音工厂预制起一条带宏的轨（不含内部乐器，隔离 SendGain 场景）。
    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({
            "trackId": source_track,
            "presetId": "sys:internal:vocal-pop-bright",
            "autoMerge": true
        }),
    );
    assert_eq!(
        applied["status"],
        json!("success"),
        "apply mix preset: {applied}"
    );
    let set_macro = call_tool(
        &mut d,
        "yeban_set_macro",
        json!({
            "trackId": source_track,
            "macroIndex": 0,
            "value": 0.5,
            "autoMerge": true,
            "mappings": [{
                "target": { "SendGain": { "track_id": source_track, "edge_id": edge_old } },
                "depth": -6.0
            }]
        }),
    );
    assert_eq!(
        set_macro["status"],
        json!("success"),
        "set SendGain macro: {set_macro}"
    );

    let saved = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({
            "trackId": source_track,
            "name": "SendGain Portability Case",
            "scope": "track"
        }),
    );
    assert_eq!(saved["status"], json!("success"), "save preset: {saved}");
    let preset_id = saved["data"]["id"].as_str().expect("saved id").to_owned();
    let preset_path = saved["data"]["path"]
        .as_str()
        .expect("saved path")
        .to_owned();
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(&preset_path).expect("read preset"))
            .expect("preset json");
    assert!(
        doc["sends"]
            .as_array()
            .is_some_and(|sends| sends.iter().any(|send| send["aux"] == "Hall")),
        "track preset must keep send by aux name: {doc}"
    );
    let saved_edge = send_mapping_edge_id(&doc["macros"][0])
        .expect("saved SendGain mapping must remain present");
    assert_ne!(
        saved_edge, edge_old,
        "saved preset must not leak project-local routing edge id: {doc}"
    );
    assert!(
        !preset_path_contains(&doc, edge_old),
        "project-local edge id must not appear anywhere in serialized preset: {doc}"
    );

    // 新工程：同 Aux 名 Hall，但 SendToAux 边 id 不同；apply 后宏应指向新边。
    let close = call_tool(&mut d, "yeban_close_project", json!({}));
    assert_eq!(close["status"], json!("success"), "close source: {close}");
    let target_track = open_project(&mut d, &dir.join("target.yeban"));
    let aux_new = "01J8ZQ00000000000000000AX2";
    let edge_new = "01J8ZQ00000000000000000EG2";
    let target_aux = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": target_track,
            "autoMerge": true,
            "ops": [
                { "kind": "addTrack", "name": "Hall", "trackKind": "AuxReturn", "trackId": aux_new },
                { "kind": "connectRouting", "edgeId": edge_new, "sourceNode": target_track,
                  "destinationNode": aux_new, "edgeKind": "SendToAux", "gainDb": -3.0 }
            ]
        }),
    );
    assert_eq!(
        target_aux["status"],
        json!("success"),
        "target aux: {target_aux}"
    );
    let reapplied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": target_track, "presetId": preset_id, "autoMerge": true }),
    );
    assert_eq!(
        reapplied["status"],
        json!("success"),
        "cross-project apply must remap SendGain edge instead of routing-edge error: {reapplied}"
    );
    let target_macros = track(&mut d, &target_track)["macros"].clone();
    assert_eq!(
        send_mapping_edge_id(&target_macros[0]).as_deref(),
        Some(edge_new),
        "SendGain mapping must point at target project's new Hall send edge: {target_macros}"
    );

    // 目标工程没有 Hall 发送边：apply 仍成功，但必须清除悬空映射并点名警告。
    let _ = call_tool(&mut d, "yeban_close_project", json!({}));
    let no_send_track = open_project(&mut d, &dir.join("no-send.yeban"));
    let missing = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": no_send_track, "presetId": preset_id, "autoMerge": true }),
    );
    assert_eq!(
        missing["status"],
        json!("success"),
        "missing send edge must degrade to warning, not hard fail: {missing}"
    );
    let missing_text = missing.to_string();
    assert!(
        missing_text.contains("presetDanglingReferencesCleared")
            && missing_text.contains("SendGain"),
        "missing send edge must disclose dropped SendGain mapping: {missing}"
    );
    let cleared_macros = track(&mut d, &no_send_track)["macros"].clone();
    assert!(
        send_mapping_edge_id(&cleared_macros[0]).is_none(),
        "unresolvable SendGain mapping must be removed, not left dangling: {cleared_macros}"
    );

    // 旧版另存文件里仍是裸项目 edge_id：新工程即使有同名 Aux 边也不硬错，
    // 清除旧映射并给出点名警告（迁移兼容）。
    let _ = call_tool(&mut d, "yeban_close_project", json!({}));
    let legacy_track = open_project(&mut d, &dir.join("legacy.yeban"));
    let legacy_aux = "01J8ZQ00000000000000000AX3";
    let legacy_edge = "01J8ZQ00000000000000000EG3";
    let legacy_setup = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": legacy_track,
            "autoMerge": true,
            "ops": [
                { "kind": "addTrack", "name": "Hall", "trackKind": "AuxReturn", "trackId": legacy_aux },
                { "kind": "connectRouting", "edgeId": legacy_edge, "sourceNode": legacy_track,
                  "destinationNode": legacy_aux, "edgeKind": "SendToAux", "gainDb": -3.0 }
            ]
        }),
    );
    assert_eq!(
        legacy_setup["status"],
        json!("success"),
        "legacy aux: {legacy_setup}"
    );
    let mut legacy_doc = doc.clone();
    legacy_doc["macros"][0]["mappings"][0]["target"]["SendGain"]["edge_id"] = json!(edge_old);
    std::fs::write(
        &preset_path,
        serde_json::to_string_pretty(&legacy_doc).expect("serialize legacy preset"),
    )
    .expect("write legacy preset");
    let legacy_apply = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": legacy_track, "presetId": preset_id, "autoMerge": true }),
    );
    assert_eq!(
        legacy_apply["status"],
        json!("success"),
        "legacy raw SendGain edge ref must clear with warning, not hard fail: {legacy_apply}"
    );
    assert!(
        legacy_apply
            .to_string()
            .contains("presetDanglingReferencesCleared"),
        "legacy raw edge ref clear must be disclosed: {legacy_apply}"
    );
    let legacy_macros = track(&mut d, &legacy_track)["macros"].clone();
    assert!(
        send_mapping_edge_id(&legacy_macros[0]).is_none(),
        "legacy raw SendGain mapping must be cleared: {legacy_macros}"
    );
}

fn preset_path_contains(doc: &Value, needle: &str) -> bool {
    doc.to_string().contains(needle)
}

#[test]
fn track_preset_captures_internal_chain_and_rebases_macro_after_manual_device() {
    let (_guard, root) = test_guard();
    let dir = case_dir(&root, "chain");
    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let source_track = open_project(&mut d, &dir.join("source.yeban"));
    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({
            "trackId": source_track,
            "presetId": "sys:yeban-synth:warm-analog-pad",
            "autoMerge": true
        }),
    );
    assert_eq!(
        applied["status"],
        json!("success"),
        "apply warm pad: {applied}"
    );
    let manual = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": source_track,
            "autoMerge": true,
            "ops": [{
                "kind": "insertDevice",
                "trackId": source_track,
                "device": {
                    "deviceId": "01J8ZQ00000000000000000MFX",
                    "name": "ManualFX",
                    "kind": "InternalEffect",
                    "bypassed": false,
                    "latencySamples": 0,
                    "params": []
                }
            }]
        }),
    );
    assert_eq!(
        manual["status"],
        json!("success"),
        "insert ManualFX: {manual}"
    );
    let source = track(&mut d, &source_track);
    assert_eq!(
        device_names(&source),
        vec![
            "Warm Analog Pad",
            "Preset: Channel Strip",
            "Preset: Saturation",
            "Preset: Reverb",
            "ManualFX"
        ],
        "source chain before save: {source}"
    );

    let saved = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({
            "trackId": source_track,
            "name": "Warm Manual Chain Snapshot",
            "scope": "track"
        }),
    );
    assert_eq!(
        saved["status"],
        json!("success"),
        "track save after warm pad + ManualFX must succeed: {saved}"
    );
    let preset_id = saved["data"]["id"].as_str().expect("saved id").to_owned();
    let preset_path = saved["data"]["path"]
        .as_str()
        .expect("saved path")
        .to_owned();
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(&preset_path).expect("read preset"))
            .expect("preset json");
    let saved_devices: Vec<String> = doc["devices"]
        .as_array()
        .expect("devices array")
        .iter()
        .map(|device| device["name"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(
        saved_devices,
        vec!["Warm Analog Pad", "ManualFX"],
        "saved track preset must capture internal instrument + manual chain device: {doc}"
    );
    let space = doc["macros"]
        .as_array()
        .expect("macros")
        .iter()
        .find(|macro_parameter| macro_parameter["name"] == "空间感")
        .expect("空间感 macro");
    assert_eq!(
        space["mappings"][0]["target"]["DeviceParam"]["slot_index"],
        json!(4),
        "saved macro must be rebased to Reverb's canonical slot 4 (Warm, ManualFX, Strip, Sat, Reverb): {doc}"
    );
    let bright = doc["macros"]
        .as_array()
        .expect("macros")
        .iter()
        .find(|macro_parameter| macro_parameter["name"] == "明亮度")
        .expect("明亮度 macro");
    assert_eq!(
        bright["mappings"][0]["target"]["DeviceParam"]["slot_index"],
        json!(0),
        "saved Warm internal-instrument macro must stay slot 0: {doc}"
    );

    // 第二轨从空链应用：设备按规范布局插入，宏 slot 必须跟到 Reverb，
    // 不能仍停在原绝对槽位 3（那会顶到 Saturation）。
    let second_track = "01J8ZQ00000000000000000T02";
    let add_second = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": source_track,
            "autoMerge": true,
            "ops": [{ "kind": "addTrack", "name": "Track 2", "trackKind": "Midi", "trackId": second_track }]
        }),
    );
    assert_eq!(
        add_second["status"],
        json!("success"),
        "add track 2: {add_second}"
    );
    let reapplied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": second_track, "presetId": preset_id, "autoMerge": true }),
    );
    assert_eq!(
        reapplied["status"],
        json!("success"),
        "reapply to track 2: {reapplied}"
    );
    let target = track(&mut d, second_track);
    assert_eq!(
        device_names(&target),
        vec![
            "Warm Analog Pad",
            "ManualFX",
            "Preset: Channel Strip",
            "Preset: Saturation",
            "Preset: Reverb"
        ],
        "target chain after reapply: {target}"
    );
    let target_macros = target["macros"].as_array().expect("target macros");
    let target_space = target_macros
        .iter()
        .find(|macro_parameter| macro_parameter["name"] == "空间感")
        .expect("target 空间感 macro");
    let space_target = &target_space["mappings"][0]["target"]["DeviceParam"];
    assert_eq!(
        space_target["slot_index"],
        json!(4),
        "macro must retarget Reverb slot 4: {target}"
    );
    assert_eq!(
        space_target["track_id"],
        json!(second_track),
        "macro target track_id must rebind: {target}"
    );
    assert_eq!(
        target["devices"][4]["name"],
        json!("Preset: Reverb"),
        "slot 4 must actually be Reverb, not Saturation: {target}"
    );
    let target_bright = target_macros
        .iter()
        .find(|macro_parameter| macro_parameter["name"] == "明亮度")
        .expect("target 明亮度 macro");
    assert_eq!(
        target_bright["mappings"][0]["target"]["DeviceParam"]["slot_index"],
        json!(0),
        "Warm macro stays bound to slot 0: {target}"
    );
}
