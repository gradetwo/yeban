//! Regression tests (T-FIX-2020447): MCP locale selection surface.
//! `YEBAN_LOCALE` env var, nine locales aligned with the app, effective
//! locale echoed in initialize, invalid locale loudly rejected listing
//! the supported set, move_track three-form and empty-array errors
//! unified per locale, tools/list description language fixed as authored.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::Locale;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn rpc(dispatcher: &mut Dispatcher, method: &str, params: Value) -> Value {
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

fn call_tool(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    rpc(
        dispatcher,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    )["result"]
        .clone()
}

fn dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    // Isolate from any YEBAN_LOCALE in the test environment.
    dispatcher.apply_locale_env(None);
    dispatcher
}

fn initialize(dispatcher: &mut Dispatcher) -> Value {
    rpc(
        dispatcher,
        "initialize",
        json!({ "protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": { "name": "t", "version": "0" } }),
    )
}

#[test]
fn initialize_echoes_default_locale_and_supported_set() {
    let mut d = dispatcher();
    let resp = initialize(&mut d);
    let meta = &resp["result"]["serverInfo"]["_meta"];
    assert_eq!(meta["locale"], json!("zh-CN"), "{resp}");
    assert_eq!(meta["localeSource"], json!("default"), "{resp}");
    assert_eq!(
        meta["supportedLocales"],
        json!([
            "zh-CN", "en-US", "fr-FR", "es-ES", "pt-BR", "ja-JP", "ko-KR", "ru-RU", "de-DE"
        ]),
        "{resp}"
    );
    assert_eq!(
        meta["toolsListDescriptionLanguage"],
        json!("fixed-as-authored"),
        "{resp}"
    );
    let instructions = resp["result"]["instructions"]
        .as_str()
        .expect("instructions");
    assert!(
        instructions.contains("先调 yeban_open_project"),
        "{instructions}"
    );
}

#[test]
fn initialize_echoes_env_locale_with_localized_instructions() {
    let mut d = dispatcher();
    d.apply_locale_env(Some("en"));
    assert_eq!(d.locale(), Locale::EnUs);
    let resp = initialize(&mut d);
    let meta = &resp["result"]["serverInfo"]["_meta"];
    assert_eq!(meta["locale"], json!("en-US"), "{resp}");
    assert_eq!(meta["localeSource"], json!("YEBAN_LOCALE"), "{resp}");
    let instructions = resp["result"]["instructions"]
        .as_str()
        .expect("instructions");
    assert!(
        instructions.contains("First call yeban_open_project"),
        "{instructions}"
    );
}

#[test]
fn invalid_locale_is_loudly_rejected_listing_supported_set() {
    let mut d = dispatcher();
    d.apply_locale_env(Some("xx-YY"));
    assert!(d.locale_error().is_some());
    let resp = initialize(&mut d);
    let text = resp.to_string();
    assert!(resp["error"].is_object(), "{resp}");
    for code in Locale::supported_codes() {
        assert!(text.contains(code), "rejection lists {code}: {text}");
    }
    // tools/call is gated too, not silently served in the default locale.
    let resp = rpc(
        &mut d,
        "tools/call",
        json!({ "name": "yeban_query_project", "arguments": {} }),
    );
    assert!(resp["error"].is_object(), "{resp}");
    assert!(resp.to_string().contains("invalidLocale"), "{resp}");
    // Fixing the value recovers the session.
    d.apply_locale_env(None);
    assert!(d.locale_error().is_none());
    let resp = initialize(&mut d);
    assert_eq!(
        resp["result"]["serverInfo"]["_meta"]["locale"],
        json!("zh-CN"),
        "{resp}"
    );
}

#[test]
fn move_track_and_empty_array_errors_follow_locale() {
    let mut d = dispatcher();
    let path = std::env::temp_dir().join(format!(
        "yeban-mcp-locale-{}-{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let opened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 2 } }),
    );
    assert_eq!(opened["status"], json!("success"), "{opened}");

    // Default zh-CN: batch form and empty-array class are Chinese.
    let resp = call_tool(&mut d, "yeban_move_track", json!({ "moves": [] }));
    assert!(resp.to_string().contains("`moves` 不能为空数组"), "{resp}");
    let resp = call_tool(
        &mut d,
        "yeban_export_stems",
        json!({ "outDir": "/tmp/yeban-locale-stems", "trackIds": [] }),
    );
    assert!(
        resp.to_string().contains("`trackIds` 不能为空数组"),
        "{resp}"
    );
    let resp = call_tool(
        &mut d,
        "yeban_move_track",
        json!({ "moves": [{ "trackIndex": 0, "newIndex": 1 }], "trackOrder": [] }),
    );
    assert!(resp.to_string().contains("互斥"), "{resp}");

    // en-US: the same samples are English, including the single-tool
    // empty-array class that used to mix Chinese and English.
    d.set_locale(Locale::EnUs);
    let resp = call_tool(&mut d, "yeban_move_track", json!({ "moves": [] }));
    assert!(
        resp.to_string()
            .contains("`moves` must not be an empty array"),
        "{resp}"
    );
    let resp = call_tool(
        &mut d,
        "yeban_export_stems",
        json!({ "outDir": "/tmp/yeban-locale-stems", "trackIds": [] }),
    );
    assert!(
        resp.to_string()
            .contains("`trackIds` must not be an empty array"),
        "{resp}"
    );
    let resp = call_tool(
        &mut d,
        "yeban_move_track",
        json!({ "trackOrder": ["only-one"] }),
    );
    assert!(resp.to_string().contains("must contain exactly"), "{resp}");

    // A non-en/zh locale from the nine is served, not rejected.
    d.set_locale(Locale::FrFr);
    let resp = call_tool(&mut d, "yeban_move_track", json!({ "moves": [] }));
    assert!(
        resp.to_string()
            .contains("`moves` ne doit pas être un tableau vide"),
        "{resp}"
    );

    let _ = std::fs::remove_file(&path);
}

#[test]
fn remaining_empty_array_errors_follow_locale() {
    // ISS-MY9ZQ5B1-D2583A remaining empty-array class: edit_notes ops and
    // ops batch ids, edit_automation points, apply_preset categories,
    // audio_to_midi onsets, placement move placementIds.
    let mut d = dispatcher();
    let path = std::env::temp_dir().join(format!(
        "yeban-mcp-locale-empty-{}-{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let opened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 2 } }),
    );
    assert_eq!(opened["status"], json!("success"), "{opened}");
    let queried = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 1000 }),
    );
    let project = &queried["data"]["project"];
    let master = project["master_bus_track_id"]
        .as_str()
        .expect("master bus id")
        .to_owned();
    let lead = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| **id != master)
        .expect("non-master track")
        .clone();

    // Default zh-CN: the sites that used to answer in English are Chinese.
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({ "ops": [{ "kind": "setClipPlacementMuted", "placementIds": [], "value": true }] }),
    );
    assert!(
        resp.to_string().contains("`ops[0].placementIds` 不能为空"),
        "{resp}"
    );
    let resp = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": lead, "lane": "TrackVolume", "points": [] }),
    );
    assert!(
        resp.to_string()
            .contains("`points` 长度 0 必须在 1..=10000"),
        "{resp}"
    );

    // en-US: the sites that used to answer in Chinese are English.
    d.set_locale(Locale::EnUs);
    let resp = call_tool(&mut d, "yeban_edit_notes", json!({ "ops": [] }));
    assert!(
        resp.to_string()
            .contains("`ops` must not be an empty array"),
        "{resp}"
    );
    let resp = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": lead, "presetId": "sys:yeban-synth:hollow-lead",
                "categories": [] }),
    );
    assert!(
        resp.to_string()
            .contains("`categories` must not be an empty array"),
        "{resp}"
    );
    let resp = call_tool(
        &mut d,
        "audio_to_midi",
        json!({ "path": "/tmp/yeban-locale-no-such.wav", "onsets": [] }),
    );
    assert!(
        resp.to_string()
            .contains("`onsets` must not be an empty array"),
        "{resp}"
    );
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({ "trackId": lead, "ops": [],
                "placement": { "kind": "move", "placementIds": [], "deltaTick": 480 } }),
    );
    assert!(
        resp.to_string()
            .contains("`placement.placementIds` must not be an empty array"),
        "{resp}"
    );

    // fr-FR spot check on the ops batch site.
    d.set_locale(Locale::FrFr);
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({ "ops": [{ "kind": "setClipPlacementMuted", "placementIds": [], "value": true }] }),
    );
    assert!(
        resp.to_string()
            .contains("`ops[0].placementIds` ne doit pas être vide"),
        "{resp}"
    );

    let _ = std::fs::remove_file(&path);
}
