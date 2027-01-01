//! T-FIX-2020776: pending/merge disclosure l10n across nine locales, zh-CN
//! recovery expected/action language, and truthful per-response fallback
//! disclosure when residual untranslated prose remains.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::Locale;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn rpc(dispatcher: &mut Dispatcher, method: &str, params: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": method,
        "params": params
    })
    .to_string();
    let response = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(response).expect("serialize response")
}

fn call(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    rpc(
        dispatcher,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    )
}

fn new_dispatcher(locale: Locale) -> Dispatcher {
    let mut dispatcher = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    dispatcher.set_locale(locale);
    dispatcher
}

fn has_cjk(text: &str) -> bool {
    text.chars()
        .any(|ch| ('\u{4E00}'..='\u{9FFF}').contains(&ch))
}

fn has_kana(text: &str) -> bool {
    text.chars()
        .any(|ch| ('\u{3040}'..='\u{30FF}').contains(&ch))
}

fn assert_language_of(text: &str, locale: Locale, field: &str) {
    assert!(!text.trim().is_empty(), "{field} must not be empty");
    match locale {
        Locale::ZhCn => assert!(has_cjk(text), "{field} must be Chinese: {text}"),
        Locale::JaJp => assert!(has_kana(text), "{field} must be Japanese: {text}"),
        other => assert!(
            !has_cjk(text),
            "{field} must be localized for {} but still contains CJK: {text}",
            other.code()
        ),
    }
}

fn assert_truthful_disclosure(data: &Value, locale: Locale, context: &str) {
    assert_eq!(
        data["locale"],
        json!(locale.code()),
        "{context}: locale disclosure missing/wrong: {data}"
    );
    let fallback = data["fallback"].as_bool().unwrap_or(false);
    let missing = data["translationMissing"]
        .as_array()
        .unwrap_or_else(|| panic!("{context}: translationMissing must be array: {data}"));
    if fallback {
        assert!(
            !missing.is_empty(),
            "{context}: fallback=true needs missing fields"
        );
        assert!(
            data["fallbackLocale"].is_string(),
            "{context}: fallbackLocale must name source language"
        );
    } else {
        assert!(
            missing.is_empty(),
            "{context}: fallback=false with missing fields"
        );
        assert!(
            data["fallbackLocale"].is_null(),
            "{context}: fallback=false must have null fallbackLocale"
        );
    }
}

fn unique_path(tag: &str, locale: Locale) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "yeban-tfix-2020776-{tag}-{}-{}-{}.yeban",
        locale.alias(),
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ))
}

fn open_temp(dispatcher: &mut Dispatcher, tag: &str, locale: Locale) -> std::path::PathBuf {
    let path = unique_path(tag, locale);
    let opened = call(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 1, "notes": [] }
        }),
    );
    assert_eq!(
        opened["result"]["status"],
        "success",
        "{}: open failed: {opened}",
        locale.code()
    );
    path
}

#[test]
fn pending_propose_list_save_close_reopen_and_sibling_hint_are_localized_all_nine() {
    for locale in Locale::ALL {
        let code = locale.alias();
        let mut dispatcher = new_dispatcher(locale);
        let path = open_temp(&mut dispatcher, "pending", locale);

        let opened = call(
            &mut dispatcher,
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "create": false }),
        );
        let open_note = opened["result"]["data"]["pendingProposals"]["note"]
            .as_str()
            .expect("open note")
            .to_owned();
        assert_language_of(&open_note, locale, &format!("{code}/open pending note"));

        let proposed = call(
            &mut dispatcher,
            "yeban_edit_notes",
            json!({
                "autoMerge": false,
                "ops": [{ "kind": "setTempo", "bpm": 90 }]
            }),
        );
        let propose_data = &proposed["result"]["data"];
        assert_truthful_disclosure(propose_data, locale, &format!("{code}/propose"));
        assert_language_of(
            propose_data["nextStep"]["action"]
                .as_str()
                .expect("propose nextStep.action"),
            locale,
            &format!("{code}/propose nextStep.action"),
        );
        let pending_note = propose_data["pendingProposals"]["note"]
            .as_str()
            .expect("propose pending note")
            .to_owned();
        assert_language_of(
            &pending_note,
            locale,
            &format!("{code}/propose pending note"),
        );
        let proposal_id = propose_data["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();

        let listed = call(&mut dispatcher, "yeban_list_proposals", json!({}));
        assert_truthful_disclosure(
            &listed["result"]["data"],
            locale,
            &format!("{code}/list_proposals"),
        );
        assert_language_of(
            listed["result"]["data"]["note"]
                .as_str()
                .expect("list note"),
            locale,
            &format!("{code}/list_proposals note"),
        );

        let saved = call(&mut dispatcher, "yeban_save_project", json!({}));
        assert_language_of(
            saved["result"]["data"]["pendingProposals"]["note"]
                .as_str()
                .expect("save pending note"),
            locale,
            &format!("{code}/save pending note"),
        );

        // mainline edit conflicts with the open pending tempo proposal and must
        // emit the localized siblingProposalConflict hint.
        let mainline = call(
            &mut dispatcher,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{ "kind": "setTempo", "bpm": 140 }]
            }),
        );
        let warnings = mainline["result"]["data"]["warnings"]
            .as_array()
            .expect("mainline warnings");
        let sibling_hint = warnings
            .iter()
            .find(|w| w["code"] == "siblingProposalConflict")
            .and_then(|w| w["hint"].as_str())
            .expect("siblingProposalConflict hint");
        assert_language_of(
            sibling_hint,
            locale,
            &format!("{code}/siblingProposalConflict hint"),
        );

        let merged = call(
            &mut dispatcher,
            "yeban_merge_proposal",
            json!({ "proposalId": proposal_id }),
        );
        let merge_next = merged["result"]["data"]["nextStep"]["action"]
            .as_str()
            .or_else(|| merged["result"]["error"]["data"]["nextStep"]["action"].as_str())
            .expect("merge conflict nextStep action");
        assert_language_of(
            merge_next,
            locale,
            &format!("{code}/merge conflict nextStep.action"),
        );

        // Close with saved pending then reopen: notes are localized too.
        let closed = call(
            &mut dispatcher,
            "yeban_close_project",
            json!({ "saveFirst": true }),
        );
        let close_pending = &closed["result"]["data"]["pendingProposals"];
        if let Some(note) = close_pending["note"].as_str() {
            assert_language_of(note, locale, &format!("{code}/close pending note"));
        }
        let reopened = call(
            &mut dispatcher,
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "create": false }),
        );
        assert_eq!(
            reopened["result"]["status"], "success",
            "{code}: reopen failed: {reopened}"
        );
        let reopen_note = reopened["result"]["data"]["pendingProposals"]["note"]
            .as_str()
            .expect("reopen pending note");
        assert_language_of(reopen_note, locale, &format!("{code}/reopen pending note"));

        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn move_and_export_empty_errors_localize_detail_expected_and_action_all_nine() {
    for locale in Locale::ALL {
        let code = locale.alias();
        let mut dispatcher = new_dispatcher(locale);
        let _path = open_temp(&mut dispatcher, "move-export", locale);

        let moved = call(&mut dispatcher, "yeban_move_track", json!({ "moves": [] }));
        let data = &moved["result"]["data"];
        assert_truthful_disclosure(data, locale, &format!("{code}/move_empty"));
        assert_eq!(
            data["fallback"],
            json!(false),
            "{code}: move_empty fully localized"
        );
        for field in ["detail", "expected"] {
            assert_language_of(
                data[field].as_str().expect(field),
                locale,
                &format!("{code}/move_empty {field}"),
            );
        }
        assert_language_of(
            data["nextStep"]["action"]
                .as_str()
                .expect("move_empty action"),
            locale,
            &format!("{code}/move_empty nextStep.action"),
        );

        let dir = unique_path("export-dir", locale).with_extension("stems");
        let exported = call(
            &mut dispatcher,
            "yeban_export_stems",
            json!({ "outDir": dir.to_string_lossy(), "trackIds": [] }),
        );
        let data = &exported["result"]["data"];
        assert_truthful_disclosure(data, locale, &format!("{code}/export_empty"));
        assert_eq!(
            data["fallback"],
            json!(false),
            "{code}: export_empty fully localized"
        );
        for field in ["detail", "expected"] {
            assert_language_of(
                data[field].as_str().expect(field),
                locale,
                &format!("{code}/export_empty {field}"),
            );
        }
        assert_language_of(
            data["nextStep"]["action"]
                .as_str()
                .expect("export_empty action"),
            locale,
            &format!("{code}/export_empty nextStep.action"),
        );
    }
}

#[test]
fn residual_untranslated_errors_disclose_fallback_truthfully_including_parse_errors() {
    // en-US: residual Chinese prose must not be hidden behind fallback:false.
    let mut dispatcher = new_dispatcher(Locale::EnUs);
    let _path = open_temp(&mut dispatcher, "fallback-en", Locale::EnUs);

    let unknown = call(
        &mut dispatcher,
        "yeban_query_project",
        json!({ "bogusParam": 1 }),
    );
    let err_data = &unknown["error"]["data"];
    assert_eq!(
        err_data["locale"],
        json!("en-US"),
        "parse error must carry locale: {unknown}"
    );
    assert_eq!(
        err_data["fallback"],
        json!(true),
        "parse error Chinese detail must disclose fallback: {unknown}"
    );
    assert_eq!(err_data["fallbackLocale"], json!("zh-CN"));
    let missing = err_data["translationMissing"]
        .as_array()
        .expect("missing array");
    assert!(
        missing.iter().any(|m| m
            .as_str()
            .is_some_and(|s| s == "detail" || s.ends_with(".detail") || s == "message")),
        "parse error missing fields should name detail/message: {missing:?}"
    );
    assert_eq!(
        err_data["error"]["data"]["fallback"],
        json!(true),
        "nested error.data must carry the same truthful disclosure"
    );

    let missing_project = call(
        &mut dispatcher,
        "yeban_open_project",
        json!({ "path": std::env::temp_dir().join("yeban-no-such-2020776.yeban").to_string_lossy(), "create": false }),
    );
    let data = missing_project["error"]["data"]
        .as_object()
        .map(|_| &missing_project["error"]["data"])
        .unwrap_or(&missing_project["result"]["data"]);
    assert_eq!(data["locale"], json!("en-US"));
    assert_eq!(data["fallback"], json!(true));
    assert_eq!(data["fallbackLocale"], json!("zh-CN"));
    assert!(
        !data["translationMissing"]
            .as_array()
            .expect("missing")
            .is_empty()
    );

    let render = call(
        &mut dispatcher,
        "yeban_render_master",
        json!({ "format": "wav", "durationSeconds": -1 }),
    );
    let data = &render["result"]["data"];
    assert_truthful_disclosure(data, Locale::EnUs, "render durationSeconds:-1");
    assert_eq!(
        data["fallback"],
        json!(true),
        "Chinese duration prose must disclose fallback"
    );
    assert!(
        data["translationMissing"]
            .as_array()
            .expect("missing")
            .iter()
            .any(|m| m.as_str().is_some_and(|s| s.ends_with("detail"))),
        "duration error should point at untranslated detail: {data}"
    );

    let ops_empty = call(&mut dispatcher, "yeban_edit_notes", json!({ "ops": [] }));
    let data = &ops_empty["result"]["data"];
    assert_truthful_disclosure(data, Locale::EnUs, "edit_notes ops:[]");
    assert_eq!(data["fallback"], json!(false));
    assert_language_of(
        data["nextStep"]["action"]
            .as_str()
            .expect("edit empty action"),
        Locale::EnUs,
        "en-US edit_notes ops:[] nextStep.action",
    );

    // zh-CN: required-field recovery action must not leak English.
    let mut zh = new_dispatcher(Locale::ZhCn);
    let ops_empty = call(&mut zh, "yeban_edit_notes", json!({ "ops": [] }));
    let data = &ops_empty["result"]["data"];
    assert_truthful_disclosure(data, Locale::ZhCn, "zh edit_notes ops:[]");
    assert_eq!(
        data["fallback"],
        json!(false),
        "zh edit_notes recovery fully localized"
    );
    let action = data["nextStep"]["action"]
        .as_str()
        .expect("zh edit empty action");
    assert!(
        has_cjk(action),
        "zh-CN edit_notes required-field action must be Chinese: {action}"
    );
    assert!(
        !action.contains("Replaced invalid required"),
        "no English recovery action: {action}"
    );
}
