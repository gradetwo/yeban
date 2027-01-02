//! T-FIX-2020920 定向回归：用户预制库内容漂移/撤销覆盖后重开必须响亮披露；
//! apply 必须给出实际来源（userLibrary/embedded + capturedFromLibrary/libraryDrift），
//! 并在「打开时捕获库版 → 同 preset_id 两轨参数分叉」时给出明确分叉风险；
//! 库未漂移时不得误报漂移或分叉警告。

#![allow(missing_docs)]

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

static ENV_LOCK: Mutex<()> = Mutex::new(());
static SCRATCH_ROOT: OnceLock<PathBuf> = OnceLock::new();

fn test_guard() -> (MutexGuard<'static, ()>, PathBuf) {
    let guard = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = SCRATCH_ROOT.get_or_init(|| {
        let scratch = std::env::temp_dir().join(format!(
            "yeban-t2020920-{}-{}",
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

fn case_dir(root: &Path, tag: &str) -> PathBuf {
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

fn open_new(d: &mut Dispatcher, path: &Path) -> String {
    let opened = call_tool(
        d,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "T2020920" }),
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

fn add_track(d: &mut Dispatcher, track_id: &str, name: &str) -> Value {
    call_tool(
        d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "addTrack", "name": name, "trackKind": "Midi", "trackId": track_id }]
        }),
    )
}

fn rewrite_preset_file(path: &Path, cutoff_hz: f64, depth: f64) {
    let mut doc: Value = serde_json::from_slice(
        &std::fs::read(path)
            .unwrap_or_else(|error| panic!("read preset {}: {error}", path.display())),
    )
    .expect("preset json");
    doc["strip"]["filter"]["cutoff_hz"] = json!(cutoff_hz);
    let macros = doc["macros"].as_array_mut().expect("macros array");
    let reverb_macro = macros
        .iter_mut()
        .find(|item| item["name"] == json!("混响空间"))
        .expect("reverb macro");
    reverb_macro["mappings"][0]["depth"] = json!(depth);
    std::fs::write(path, serde_json::to_vec_pretty(&doc).expect("serialize"))
        .unwrap_or_else(|error| panic!("write preset {}: {error}", path.display()));
}

fn macro_depth(track_value: &Value) -> f64 {
    track_value["macros"]
        .as_array()
        .expect("macros array")
        .iter()
        .find(|item| item["name"] == json!("混响空间"))
        .expect("reverb macro")
        .get("mappings")
        .and_then(Value::as_array)
        .and_then(|mappings| mappings.first())
        .and_then(|mapping| mapping["depth"].as_f64())
        .expect("macro mapping depth")
}

fn assert_macro_depth(track_value: &Value, expected: f64, context: &str) {
    let actual = macro_depth(track_value);
    assert!(
        (actual - expected).abs() < 1e-4,
        "{context}: expected macro depth {expected}, got {actual}"
    );
}

fn warnings_of(response: &Value) -> Vec<Value> {
    response["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn warning_with_code<'a>(warnings: &'a [Value], code: &str) -> Option<&'a Value> {
    warnings
        .iter()
        .find(|warning| warning["code"] == json!(code))
}

/// 建一份引用用户预制的工程：库版先写成旧参数（cutoff 1650 / depth 0.28）并应用到 track A；
/// 返回 (preset_id, library_path, track_b_id, macro_depth_on_a_before_save)。
fn seed_project_with_user_preset(
    d: &mut Dispatcher,
    dir: &Path,
    tag: &str,
    include_user_presets: bool,
) -> (String, PathBuf, String, PathBuf) {
    let project_path = dir.join(format!("{tag}.yeban"));
    let track_a = open_new(d, &project_path);
    let seed = call_tool(
        d,
        "yeban_apply_preset",
        json!({ "trackId": track_a, "presetId": "sys:internal:vocal-pop-bright", "autoMerge": true }),
    );
    assert_eq!(
        seed["status"],
        json!("success"),
        "seed factory preset: {seed}"
    );
    let saved = call_tool(
        d,
        "yeban_save_preset",
        json!({ "trackId": track_a, "name": format!("Drift Preset {tag}"), "scope": "track" }),
    );
    assert_eq!(
        saved["status"],
        json!("success"),
        "save user preset: {saved}"
    );
    let preset_id = saved["data"]["id"].as_str().expect("preset id").to_owned();
    let preset_path = PathBuf::from(saved["data"]["path"].as_str().expect("preset path"));
    rewrite_preset_file(&preset_path, 1650.0, 0.28);

    // Apply old library version to track A. The direct library read registers the
    // old snapshot in-session and must disclose source=userLibrary.
    let applied_a = call_tool(
        d,
        "yeban_apply_preset",
        json!({ "trackId": track_a, "presetId": preset_id.clone(), "autoMerge": true }),
    );
    assert_eq!(
        applied_a["status"],
        json!("success"),
        "apply old user preset: {applied_a}"
    );
    assert_eq!(
        applied_a["data"]["presetSource"]["source"],
        json!("userLibrary"),
        "first apply from user library must disclose source: {applied_a}"
    );
    assert_eq!(
        applied_a["data"]["presetSource"]["embedded"],
        json!(false),
        "first apply from user library is not embedded: {applied_a}"
    );
    assert_macro_depth(&track(d, &track_a), 0.28, "seed track A");

    let track_b = "01J8ZQ00000000000000000R02";
    let added = add_track(d, track_b, "Second");
    assert_eq!(
        added["status"],
        json!("success"),
        "add second track: {added}"
    );
    let saved_project = call_tool(
        d,
        "yeban_save_project",
        json!({ "includeUserPresets": include_user_presets }),
    );
    assert_eq!(
        saved_project["status"],
        json!("success"),
        "save project: {saved_project}"
    );
    let closed = call_tool(d, "yeban_close_project", json!({ "saveFirst": false }));
    assert_eq!(closed["status"], json!("success"), "close: {closed}");
    (preset_id, preset_path, track_b.to_owned(), project_path)
}

fn reopen(d: &mut Dispatcher, project_path: &Path) -> Value {
    let opened = call_tool(
        d,
        "yeban_open_project",
        json!({ "path": project_path.display().to_string() }),
    );
    assert_eq!(opened["status"], json!("success"), "reopen: {opened}");
    opened
}

#[test]
fn modified_library_reopen_warns_drift_and_apply_reports_embedded_source() {
    let (_guard, root) = test_guard();
    let dir = case_dir(&root, "embedded-drift");
    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let (preset_id, preset_path, track_b, project_path) =
        seed_project_with_user_preset(&mut d, &dir, "embedded", true);
    // Overwrite library with new parameters while project file still holds embedded old snapshot.
    rewrite_preset_file(&preset_path, 999.0, 0.77);
    let track_a = {
        let opened = reopen(&mut d, &project_path);
        let warnings = warnings_of(&opened);
        let drift = warning_with_code(&warnings, "userPresetDrift")
            .unwrap_or_else(|| panic!("reopen must disclose embedded-vs-library drift: {opened}"));
        assert_eq!(drift["presetId"], json!(preset_id));
        assert_eq!(drift["source"], json!("embedded"));
        assert_eq!(drift["libraryDrift"], json!(true));
        assert_eq!(
            drift["libraryPath"],
            json!(preset_path.display().to_string())
        );
        let referenced = drift["referencedTrackIds"]
            .as_array()
            .expect("referencedTrackIds array");
        assert!(
            referenced.iter().any(|id| id.as_str().is_some()),
            "drift warning must list referencing tracks: {drift}"
        );
        let query = call_tool(
            &mut d,
            "yeban_query_project",
            json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
        );
        let master = query["data"]["project"]["master_bus_track_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut tracks: Vec<String> = query["data"]["project"]["tracks"]
            .as_object()
            .unwrap()
            .keys()
            .filter(|id| **id != master && id.as_str() != track_b)
            .cloned()
            .collect();
        tracks.sort();
        tracks.remove(0)
    };

    let applied_b = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": track_b, "presetId": preset_id.clone(), "autoMerge": true }),
    );
    assert_eq!(
        applied_b["status"],
        json!("success"),
        "apply on second track: {applied_b}"
    );
    let source = &applied_b["data"]["presetSource"];
    assert_eq!(source["presetId"], json!(preset_id));
    assert_eq!(source["source"], json!("embedded"));
    assert_eq!(source["embedded"], json!(true));
    assert_eq!(source["capturedFromLibrary"], json!(false));
    assert_eq!(source["libraryDrift"], json!(true));
    let warnings = warnings_of(&applied_b);
    let drift = warning_with_code(&warnings, "userPresetDrift")
        .unwrap_or_else(|| panic!("apply from drifted embedded snapshot must warn: {applied_b}"));
    assert_eq!(drift["presetId"], json!(preset_id));
    assert_eq!(drift["source"], json!("embedded"));
    assert_eq!(drift["libraryDrift"], json!(true));
    assert_macro_depth(
        &track(&mut d, &track_a),
        0.28,
        "existing track keeps old embedded parameters",
    );
    assert_macro_depth(
        &track(&mut d, &track_b),
        0.28,
        "second track applies embedded snapshot, not drifted library file",
    );
}

#[test]
fn legacy_no_embed_reopen_capture_warns_and_apply_discloses_divergence() {
    let (_guard, root) = test_guard();
    let dir = case_dir(&root, "legacy-capture");
    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let (preset_id, preset_path, track_b, project_path) =
        seed_project_with_user_preset(&mut d, &dir, "legacy", false);

    // Overwrite library before reopening a project saved without embedded snapshots.
    rewrite_preset_file(&preset_path, 999.0, 0.77);
    let opened = reopen(&mut d, &project_path);
    let warnings = warnings_of(&opened);
    let captured = warning_with_code(&warnings, "userPresetCapturedFromLibrary")
        .unwrap_or_else(|| panic!("reopen capture from library must be disclosed: {opened}"));
    assert_eq!(captured["presetId"], json!(preset_id));
    assert_eq!(captured["source"], json!("userLibrary"));
    assert_eq!(
        captured["libraryPath"],
        json!(preset_path.display().to_string())
    );

    let query = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let track_a = query["data"]["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .find(|id| **id != master && id.as_str() != track_b)
        .cloned()
        .expect("track a");

    let applied_b = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": track_b, "presetId": preset_id.clone(), "autoMerge": true }),
    );
    assert_eq!(
        applied_b["status"],
        json!("success"),
        "apply on second track: {applied_b}"
    );
    let source = &applied_b["data"]["presetSource"];
    assert_eq!(source["presetId"], json!(preset_id));
    assert_eq!(source["source"], json!("embedded"));
    assert_eq!(source["embedded"], json!(true));
    assert_eq!(source["capturedFromLibrary"], json!(true));
    assert_eq!(source["libraryDrift"], json!(false));
    let warnings = warnings_of(&applied_b);
    let risk = warning_with_code(&warnings, "userPresetDivergenceRisk").unwrap_or_else(|| {
        panic!(
            "apply captured library version over existing track must warn divergence: {applied_b}"
        )
    });
    assert_eq!(risk["presetId"], json!(preset_id));
    assert_eq!(risk["capturedFromLibrary"], json!(true));
    assert_eq!(risk["source"], json!("embedded"));
    let existing = risk["existingTrackIds"]
        .as_array()
        .expect("existingTrackIds array");
    assert!(
        existing.iter().any(|id| id == &json!(track_a)),
        "divergence warning must list existing track {track_a}: {risk}"
    );

    assert_macro_depth(&track(&mut d, &track_a), 0.28, "legacy track A keeps old");
    assert_macro_depth(
        &track(&mut d, &track_b),
        0.77,
        "legacy track B gets library new",
    );
}

#[test]
fn unchanged_library_has_no_drift_warning() {
    let (_guard, root) = test_guard();
    let dir = case_dir(&root, "no-drift");
    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let (preset_id, preset_path, track_b, project_path) =
        seed_project_with_user_preset(&mut d, &dir, "clean", true);
    // No library change: reopen must stay quiet about drift.
    let opened = reopen(&mut d, &project_path);
    let warnings = warnings_of(&opened);
    for code in [
        "userPresetDrift",
        "userPresetCapturedFromLibrary",
        "userPresetDivergenceRisk",
    ] {
        assert!(
            warning_with_code(&warnings, code).is_none(),
            "unchanged library must not emit {code}: {warnings:?}"
        );
    }
    let applied_b = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": track_b, "presetId": preset_id.clone(), "autoMerge": true }),
    );
    assert_eq!(
        applied_b["status"],
        json!("success"),
        "apply on second track: {applied_b}"
    );
    let source = &applied_b["data"]["presetSource"];
    assert_eq!(source["presetId"], json!(preset_id));
    assert_eq!(source["source"], json!("embedded"));
    assert_eq!(source["embedded"], json!(true));
    assert_eq!(source["capturedFromLibrary"], json!(false));
    assert_eq!(source["libraryDrift"], json!(false));
    assert_eq!(
        source["libraryPath"],
        json!(preset_path.display().to_string())
    );
    let warnings = warnings_of(&applied_b);
    for code in [
        "userPresetDrift",
        "userPresetCapturedFromLibrary",
        "userPresetDivergenceRisk",
    ] {
        assert!(
            warning_with_code(&warnings, code).is_none(),
            "unchanged library apply must not emit {code}: {warnings:?}"
        );
    }
    assert_macro_depth(
        &track(&mut d, &track_b),
        0.28,
        "clean track B keeps embedded",
    );
}

#[test]
fn legacy_unchanged_library_capture_is_quiet() {
    let (_guard, root) = test_guard();
    let dir = case_dir(&root, "legacy-clean");
    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let (preset_id, _preset_path, _track_b, project_path) =
        seed_project_with_user_preset(&mut d, &dir, "legacy-clean", false);
    let opened = reopen(&mut d, &project_path);
    let warnings = warnings_of(&opened);
    for code in [
        "userPresetDrift",
        "userPresetCapturedFromLibrary",
        "userPresetDivergenceRisk",
    ] {
        assert!(
            warning_with_code(&warnings, code).is_none(),
            "legacy project with unchanged library must not emit {code} for {preset_id}: {warnings:?}"
        );
    }
}
