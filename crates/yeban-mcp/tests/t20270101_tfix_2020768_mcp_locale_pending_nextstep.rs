//! T-FIX-2020768: MCP locale selection must cover pending/nextStep/error
//! disclosures and every tool response must expose locale/fallback/
//! translationMissing disclosure fields.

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

fn assert_locale_disclosure(data: &Value, locale: Locale, context: &str) {
    assert_eq!(
        data["locale"],
        json!(locale.code()),
        "{context}: locale disclosure: {data}"
    );
    assert_eq!(
        data["fallback"],
        json!(false),
        "{context}: fallback disclosure: {data}"
    );
    assert_eq!(
        data["fallbackLocale"],
        Value::Null,
        "{context}: fallbackLocale disclosure: {data}"
    );
    assert_eq!(
        data["translationMissing"],
        json!([]),
        "{context}: translationMissing disclosure: {data}"
    );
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

fn pending_keyword(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn => "未合并",
        Locale::EnUs => "unmerged",
        Locale::FrFr => "non fusionn",
        Locale::EsEs => "sin fusionar",
        Locale::PtBr => "não mesclad",
        Locale::JaJp => "未マージ",
        Locale::KoKr => "미병합",
        Locale::RuRu => "Неслит",
        Locale::DeDe => "nicht zusammengef",
    }
}

fn proposal_keyword(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn => "提案",
        Locale::EnUs => "proposal",
        Locale::FrFr => "proposition",
        Locale::EsEs => "propuesta",
        Locale::PtBr => "proposta",
        Locale::JaJp => "提案",
        Locale::KoKr => "제안",
        Locale::RuRu => "предложен",
        Locale::DeDe => "Vorschläge",
    }
}

fn moves_hint_keyword(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn => "非空",
        Locale::EnUs => "non-empty",
        Locale::FrFr => "non vide",
        Locale::EsEs => "no vacío",
        Locale::PtBr => "não vazio",
        Locale::JaJp => "非空",
        Locale::KoKr => "비어 있지 않은",
        Locale::RuRu => "непустым",
        Locale::DeDe => "nicht leeres",
    }
}

#[test]
fn selected_locale_drives_pending_nextstep_error_hint_and_disclosure_fields() {
    for locale in Locale::ALL {
        let mut dispatcher = Dispatcher::new(
            BearerToken::generate().token,
            ScopeSet::all(),
            RunMode::Production,
        );
        dispatcher.set_locale(locale);
        let code = locale.alias();

        // initialize exposes locale + fallback/translation disclosure alongside
        // the fixed-as-authored tools/list description language.
        let initialized = rpc(
            &mut dispatcher,
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "t20270101", "version": "1" }
            }),
        );
        let meta = &initialized["result"]["serverInfo"]["_meta"];
        assert_eq!(meta["locale"], json!(locale.code()), "{code}: init locale");
        assert_eq!(meta["fallback"], json!(false), "{code}: init fallback");
        assert_eq!(
            meta["fallbackLocale"],
            Value::Null,
            "{code}: init fallbackLocale"
        );
        assert_eq!(
            meta["translationMissing"],
            json!([]),
            "{code}: init missing"
        );
        assert_eq!(
            meta["toolsListDescriptionLanguage"],
            json!("fixed-as-authored"),
            "{code}: fixed-as-authored tools list disclosure"
        );

        let path = std::env::temp_dir().join(format!(
            "yeban-locale-2020768-{code}-{}-{}.yeban",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let opened = call(
            &mut dispatcher,
            "yeban_open_project",
            json!({
                "path": path.to_string_lossy(),
                "create": true,
                "seed": { "trackCount": 1, "notes": [] }
            }),
        );
        assert_eq!(
            opened["result"]["status"], "success",
            "{code}: open: {opened}"
        );
        assert_locale_disclosure(&opened["result"]["data"], locale, &format!("{code}/open"));

        let queried = call(
            &mut dispatcher,
            "yeban_query_project",
            json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
        );
        let project = &queried["result"]["data"]["project"];
        let master = project["master_bus_track_id"].as_str().expect("master id");
        let track = project["tracks"]
            .as_object()
            .expect("tracks object")
            .keys()
            .find(|id| id.as_str() != master)
            .expect("content track")
            .clone();
        let created = call(
            &mut dispatcher,
            "yeban_edit_notes",
            json!({
                "trackId": track,
                "create": true,
                "clipName": "Cue",
                "autoMerge": true,
                "ops": [{
                    "kind": "add",
                    "note": { "pitch": 60, "startTick": 0, "durationTicks": 120, "velocity": 96 }
                }],
                "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
            }),
        );
        assert_eq!(
            created["result"]["status"], "success",
            "{code}: create clip: {created}"
        );

        let proposed = call(
            &mut dispatcher,
            "yeban_propose_section",
            json!({
                "sectionName": "Verse",
                "stylePreset": "pop",
                "bars": 1,
                "autoMerge": false
            }),
        );
        let proposal_data = &proposed["result"]["data"];
        assert_eq!(
            proposed["result"]["status"], "success",
            "{code}: propose: {proposed}"
        );
        assert_locale_disclosure(proposal_data, locale, &format!("{code}/propose"));
        let pending_note = proposal_data["pendingProposals"]["note"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: missing pendingProposals.note: {proposed}"));
        assert_language_of(pending_note, locale, &format!("{code}/pending"));
        assert!(
            pending_note.contains(pending_keyword(locale)),
            "{code}: pendingProposals.note must use selected locale wording: {pending_note}"
        );
        let merge_action = proposal_data["nextStep"]["action"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: missing nextStep.action: {proposed}"));
        assert_language_of(merge_action, locale, &format!("{code}/nextStep"));
        assert!(
            merge_action.contains(proposal_keyword(locale)),
            "{code}: propose nextStep.action must use selected locale wording: {merge_action}"
        );

        let listed = call(&mut dispatcher, "yeban_list_proposals", json!({}));
        let list_data = &listed["result"]["data"];
        assert_eq!(
            listed["result"]["status"], "success",
            "{code}: list: {listed}"
        );
        assert_locale_disclosure(list_data, locale, &format!("{code}/list"));
        let list_note = list_data["note"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: missing list note: {listed}"));
        assert_language_of(list_note, locale, &format!("{code}/listNote"));
        assert!(
            list_note.contains(proposal_keyword(locale))
                && list_note.contains("yeban_merge_proposal"),
            "{code}: list_proposals.note must use selected locale wording and merge tool: {list_note}"
        );

        let moved = call(&mut dispatcher, "yeban_move_track", json!({ "moves": [] }));
        let result = &moved["result"];
        assert_eq!(
            result["status"], "error",
            "{code}: move empty must fail: {moved}"
        );
        let data = &result["data"];
        let error_data = &result["error"]["data"];
        assert_locale_disclosure(data, locale, &format!("{code}/move-error-data"));
        assert_locale_disclosure(error_data, locale, &format!("{code}/move-error-nested"));
        let detail = data["detail"].as_str().unwrap_or_default();
        let hint = data["hint"].as_str().unwrap_or_default();
        let error_next_action = data["nextStep"]["action"].as_str().unwrap_or_default();
        assert_language_of(detail, locale, &format!("{code}/errorDetail"));
        assert_language_of(hint, locale, &format!("{code}/errorHint"));
        assert_language_of(error_next_action, locale, &format!("{code}/errorNextStep"));
        assert!(
            hint.contains(moves_hint_keyword(locale)),
            "{code}: move error hint must use selected locale wording: {hint}"
        );
        assert_eq!(
            error_data["hint"], data["hint"],
            "{code}: nested error.data hint must match top-level data"
        );

        let _ = call(&mut dispatcher, "yeban_close_project", json!({}));
        let _ = std::fs::remove_file(&path);
    }
}
