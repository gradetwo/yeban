//! Regression tests for Waves 18-21 fixes:
//! - P0-4B: `inputChannels` on `tracks.mix` and `cueMonitor` on `yeban_query_engine_state`
//! - P1-8B: `autoLimiter` + `limiterPolicy` on `yeban_render_master` (default explicit-only)
//! - P1-8C: `highGainHeadroomRisk` on `setClipGain`, `yeban_edit_automation`, `yeban_import_audio`,
//!   and `gainStaging` skipping muted placements + counting `devicePositiveBoostDb`
//! - P1-2: hard rejection of ANY unrecognised effect param on built-in `InternalEffect` devices
//!   (incl. distance > 2 like `reverb_mix` / `compressor_ratio`), plus unknown-key checks on aliases
//! - P1-6C: MCP `resources/list` and `resources/read` (`yeban://onboarding`, `yeban://demos/catalog`)
//!   + `emptyTrackCount` / `emptyTrackNames` on `yeban_open_project(sample="demo")`
//! - P3-2: `demo_project()` section spans aligned to `0..9600` (no silent tail beyond music end)

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn unique_dir(label: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-wave18-21-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_raw(dispatcher: &mut Dispatcher, method: &str, params: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": method,
        "params": params,
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response")
        .result
        .expect("result")
}

fn open_demo(dispatcher: &mut Dispatcher) -> Value {
    let resp = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "sample": "demo" }),
    );
    assert_eq!(resp["status"], "success", "open demo failed: {resp}");
    resp
}

fn first_track_id(dispatcher: &mut Dispatcher) -> String {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let tracks = q["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks object");
    tracks
        .iter()
        .find(|(id, t)| id.as_str() != master_id && t["kind"] == "Midi")
        .map(|(id, _)| id.clone())
        .expect("at least one midi track")
}

#[test]
fn demo_sections_align_and_open_reports_empty_tracks() {
    let demo = yeban_model::samples::demo_project();
    let max_clip_end = demo
        .tracks
        .values()
        .flat_map(|t| t.clips.values())
        .map(|pl| pl.start_tick.saturating_add(pl.duration_ticks))
        .max()
        .expect("demo has clips");
    assert_eq!(max_clip_end, 9600);
    let max_sec_end = demo
        .sections
        .values()
        .map(|s| s.end_tick)
        .max()
        .expect("demo has sections");
    assert_eq!(
        max_sec_end, max_clip_end,
        "demo sections must end at clip end with zero silent tail"
    );

    let mut dispatcher = new_dispatcher();
    let opened = open_demo(&mut dispatcher);
    assert_eq!(opened["data"]["emptyTrackCount"], 3);
    assert_eq!(
        opened["data"]["emptyTrackNames"]
            .as_array()
            .expect("emptyTrackNames array")
            .len(),
        3
    );
}

#[test]
fn mcp_resources_expose_onboarding_and_demo_catalog() {
    let mut dispatcher = new_dispatcher();
    let init = call_raw(
        &mut dispatcher,
        "initialize",
        json!({ "protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }),
    );
    assert!(init["result"]["capabilities"]["resources"].is_object());

    let listed = call_raw(&mut dispatcher, "resources/list", json!({}));
    let uris: Vec<&str> = listed["result"]["resources"]
        .as_array()
        .expect("resources array")
        .iter()
        .filter_map(|r| r["uri"].as_str())
        .collect();
    assert!(uris.contains(&"yeban://onboarding"));
    assert!(uris.contains(&"yeban://demos/catalog"));

    let guide = call_raw(
        &mut dispatcher,
        "resources/read",
        json!({ "uri": "yeban://onboarding" }),
    );
    let text = guide["result"]["contents"][0]["text"]
        .as_str()
        .expect("guide text");
    assert!(text.contains("yeban_open_project"));

    let catalog = call_raw(
        &mut dispatcher,
        "resources/read",
        json!({ "uri": "yeban://demos/catalog" }),
    );
    let cat_json: Value = serde_json::from_str(
        catalog["result"]["contents"][0]["text"]
            .as_str()
            .expect("catalog text"),
    )
    .expect("valid catalog json");
    assert_eq!(cat_json["builtinSamples"].as_array().unwrap().len(), 3);
}

#[test]
fn tracks_mix_exposes_input_channels_and_engine_state_exposes_cue_monitor() {
    let mut dispatcher = new_dispatcher();
    open_demo(&mut dispatcher);
    let q = call_tool(
        &mut dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks.mix"] }),
    );
    let tracks = q["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks map");
    let first = tracks.values().next().expect("track");
    assert!(first.as_object().unwrap().contains_key("inputChannels"));

    let state = call_tool(&mut dispatcher, "yeban_query_engine_state", json!({}));
    assert_eq!(state["status"], "success", "engine state failed: {state}");
    assert!(state["data"]["cueMonitor"]["supportedModes"].is_array());
    assert!(state["data"]["gainStaging"]["tracks"].is_array());
    assert!(
        state["data"]["gainStaging"]["tracks"][0]
            .as_object()
            .unwrap()
            .contains_key("devicePositiveBoostDb")
    );
}

#[test]
fn hard_rejects_far_unknown_effect_params_and_alias_extra_fields() {
    let mut dispatcher = new_dispatcher();
    open_demo(&mut dispatcher);
    let tid = first_track_id(&mut dispatcher);

    // Distance > 2 unknown param (`reverb_mix` vs `reverb_wet` dist 3) must now hard-reject!
    let bad = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": tid,
            "ops": [{
                "kind": "insertDevice",
                "device": {
                    "name": "Reverb",
                    "kind": "InternalEffect",
                    "params": [{ "name": "reverb_mix", "value": 0.4 }]
                }
            }]
        }),
    );
    assert_eq!(bad["status"], "error", "expected hard reject: {bad}");
    assert_eq!(bad["error"]["data"]["reason"], "unknownEffectParam");
    assert!(
        bad["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("yeban_list_instruments")
    );

    // Alias op with unknown key must be rejected.
    let bad_alias = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": tid,
            "ops": [{
                "kind": "setTrackVolume",
                "value": -3.0,
                "bogusKey": 123
            }]
        }),
    );
    assert_eq!(
        bad_alias["status"], "error",
        "expected alias reject: {bad_alias}"
    );
    assert_eq!(
        bad_alias["error"]["data"]["reason"],
        "unknownSetTrackVolumeField"
    );
}

#[test]
fn edit_automation_high_gain_emits_headroom_warning() {
    let mut dispatcher = new_dispatcher();
    open_demo(&mut dispatcher);
    let tid = first_track_id(&mut dispatcher);
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_automation",
        json!({
            "trackId": tid,
            "lane": "TrackVolume",
            "points": [{ "tick": 0, "value": 9.5, "curve": "Linear" }],
        }),
    );
    assert_eq!(resp["status"], "success", "edit_automation failed: {resp}");
    let warnings = resp["data"]["warnings"].as_array().expect("warnings array");
    assert!(
        warnings.iter().any(|w| w["code"] == "highGainHeadroomRisk"),
        "expected highGainHeadroomRisk warning: {warnings:?}"
    );
}

#[test]
fn render_master_auto_limiter_flag_and_limiter_policy() {
    let dir = unique_dir("auto-limiter");
    let mut dispatcher = new_dispatcher();
    open_demo(&mut dispatcher);

    // Default policy stays explicit-only (autoLimiter = false).
    let default_path = dir.join("default.wav");
    let default_resp = call_tool(
        &mut dispatcher,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": default_path.display().to_string(),
        }),
    );
    assert_eq!(default_resp["status"], "success", "{default_resp}");
    assert_eq!(default_resp["data"]["request"]["autoLimiter"], false);
    assert_eq!(
        default_resp["data"]["request"]["limiterPolicy"],
        "explicit-only"
    );

    // Opt-in autoLimiter = true reports auto-if-hot.
    let lim_path = dir.join("limited.wav");
    let lim_resp = call_tool(
        &mut dispatcher,
        "yeban_render_master",
        json!({
            "format": "wav",
            "autoLimiter": true,
            "path": lim_path.display().to_string(),
        }),
    );
    assert_eq!(lim_resp["status"], "success", "{lim_resp}");
    assert_eq!(lim_resp["data"]["request"]["autoLimiter"], true);
    assert_eq!(lim_resp["data"]["request"]["limiterPolicy"], "auto-if-hot");

    let _ = std::fs::remove_dir_all(&dir);
}
