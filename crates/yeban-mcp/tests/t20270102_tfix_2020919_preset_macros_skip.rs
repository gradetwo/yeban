//! T-FIX-2020919 定向回归：
//! `apply_preset categories=["macros"]` 落空轨（0 设备）时，被跳过的宏映射必须
//! 有结构化警告（macroName/slotIndex/reason），且提案标题不得把它们误归到
//! 「跳过的发送（目标 Aux 不存在）」；正常轨应用不得产生多余宏跳过警告。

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
            "yeban-t2020919-{}-{}",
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
        json!({ "create": true, "path": path.display().to_string(), "title": "T2020919" }),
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

#[test]
fn empty_track_macros_subset_discloses_structured_macro_skips_without_send_mislabel() {
    let (_guard, root) = test_guard();
    let dir = case_dir(&root, "empty-macros");
    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let track_id = open_project(&mut d, &dir.join("empty-macros.yeban"));
    assert_eq!(
        track(&mut d, &track_id)["devices"].as_array().map(Vec::len),
        Some(0),
        "fresh track must have zero devices for this regression"
    );

    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({
            "trackId": track_id,
            "presetId": "sys:internal:vocal-pop-bright",
            "categories": ["macros"],
            "autoMerge": true
        }),
    );
    assert_eq!(
        applied["status"],
        json!("success"),
        "macros-only apply on empty track: {applied}"
    );
    let title = applied["data"]["proposal"]["title"]
        .as_str()
        .expect("proposal title");
    assert!(
        !title.contains("跳过的发送") && !title.contains("目标 Aux 不存在"),
        "empty-track macro skips must not be filed under the sends/Aux title: {title}"
    );
    assert!(
        title.contains("跳过的宏映射"),
        "title should disclose skipped macro mappings accurately: {title}"
    );

    let warnings = applied["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut skipped: Vec<(String, u64, String)> = warnings
        .iter()
        .filter(|warning| warning["code"] == json!("presetDanglingReferencesCleared"))
        .filter(|warning| warning.get("macroName").is_some())
        .map(|warning| {
            (
                warning["macroName"]
                    .as_str()
                    .expect("macroName string")
                    .to_owned(),
                warning["slotIndex"].as_u64().expect("slotIndex number"),
                warning["reason"]
                    .as_str()
                    .expect("reason string")
                    .to_owned(),
            )
        })
        .collect();
    skipped.sort();
    let mut expected = vec![
        ("人声空气".to_owned(), 0, "presetDeviceAbsent".to_owned()),
        ("混响空间".to_owned(), 2, "presetDeviceAbsent".to_owned()),
        ("激励暖度".to_owned(), 1, "presetDeviceAbsent".to_owned()),
    ];
    expected.sort();
    assert_eq!(
        skipped, expected,
        "every skipped macro mapping must carry macro name, slot_index and reason: {warnings:?}"
    );
    for warning in warnings
        .iter()
        .filter(|warning| warning.get("macroName").is_some())
    {
        assert_eq!(
            warning["presetId"],
            json!("sys:internal:vocal-pop-bright"),
            "structured skip warning must name the preset: {warning}"
        );
        assert!(
            warning["message"]
                .as_str()
                .is_some_and(|message| message.contains("macro")),
            "structured skip warning must keep a readable message: {warning}"
        );
    }

    let macros = track(&mut d, &track_id)["macros"].clone();
    assert!(
        macros.as_array().is_some_and(|items| items.len() == 3
            && items.iter().all(|item| {
                item["mappings"]
                    .as_array()
                    .is_some_and(|mappings| mappings.is_empty())
            })),
        "empty-track macros-only apply keeps macro shells with empty mappings: {macros}"
    );
}

#[test]
fn normal_track_full_preset_apply_has_no_spurious_macro_skip_warning() {
    let (_guard, root) = test_guard();
    let dir = case_dir(&root, "normal-apply");
    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let track_id = open_project(&mut d, &dir.join("normal-apply.yeban"));
    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({
            "trackId": track_id,
            "presetId": "sys:internal:vocal-pop-bright",
            "autoMerge": true
        }),
    );
    assert_eq!(
        applied["status"],
        json!("success"),
        "normal full apply on fresh track: {applied}"
    );
    let title = applied["data"]["proposal"]["title"]
        .as_str()
        .expect("proposal title");
    assert!(
        !title.contains("跳过的发送") && !title.contains("跳过的宏映射"),
        "normal apply must not claim skipped sends or macros: {title}"
    );
    let warnings = applied["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        warnings.iter().all(|warning| {
            warning.get("macroName").is_none()
                && warning.get("reason").and_then(Value::as_str) != Some("presetDeviceAbsent")
        }),
        "normal full apply must not emit macro skip warnings: {warnings:?}"
    );
    let macros = track(&mut d, &track_id)["macros"].clone();
    assert!(
        macros.as_array().is_some_and(|items| items.len() == 3
            && items.iter().all(|item| item["mappings"]
                .as_array()
                .is_some_and(|mappings| !mappings.is_empty()))),
        "normal full apply binds all macro mappings: {macros}"
    );

    let reapplied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({
            "trackId": track_id,
            "presetId": "sys:internal:vocal-pop-bright",
            "categories": ["macros"],
            "autoMerge": true
        }),
    );
    assert_eq!(
        reapplied["status"],
        json!("success"),
        "macros-only apply on populated track: {reapplied}"
    );
    let title = reapplied["data"]["proposal"]["title"]
        .as_str()
        .expect("proposal title");
    assert!(
        !title.contains("跳过的发送") && !title.contains("跳过的宏映射"),
        "macros-only apply with existing chain must not claim skips: {title}"
    );
    let warnings = reapplied["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        warnings.iter().all(|warning| {
            warning.get("macroName").is_none()
                && warning.get("reason").and_then(Value::as_str) != Some("presetDeviceAbsent")
        }),
        "macros-only apply with existing chain must not emit macro skip warnings: {warnings:?}"
    );
}
