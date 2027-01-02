//! T-FIX-2020823: MCP locale must localize pending export/render warnings,
//! range/section errors, no-op/save/proposal receipts, and placeholder recovery
//! across all nine locales; residual Chinese must truthfully disclose fallback
//! (including ja-JP, which previously claimed fallback:false).

use std::path::{Path, PathBuf};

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

fn assert_language(text: &str, locale: Locale, field: &str) {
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

fn collect_disclosures(value: &Value, out: &mut Vec<Value>) {
    match value {
        Value::Object(map) => {
            if map.contains_key("locale")
                && map.contains_key("fallback")
                && map.contains_key("translationMissing")
            {
                out.push(Value::Object(map.clone()));
            }
            for item in map.values() {
                collect_disclosures(item, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_disclosures(item, out);
            }
        }
        _ => {}
    }
}

fn assert_truthful_disclosures(value: &Value, locale: Locale, context: &str) {
    let mut disclosures = Vec::new();
    collect_disclosures(value, &mut disclosures);
    assert!(
        !disclosures.is_empty(),
        "{context}: response must carry locale disclosure: {value}"
    );
    for data in disclosures {
        assert_eq!(
            data["locale"],
            json!(locale.code()),
            "{context}: wrong locale disclosure: {data}"
        );
        let fallback = data["fallback"].as_bool().unwrap_or(false);
        let missing = data["translationMissing"]
            .as_array()
            .unwrap_or_else(|| panic!("{context}: translationMissing must be array: {data}"));
        if fallback {
            assert!(
                !missing.is_empty(),
                "{context}: fallback=true needs closing missing fields: {data}"
            );
            assert!(
                data["fallbackLocale"].is_string(),
                "{context}: fallbackLocale must name source language: {data}"
            );
        } else {
            assert!(
                missing.is_empty(),
                "{context}: fallback=false cannot have translationMissing: {data}"
            );
            assert!(
                data["fallbackLocale"].is_null(),
                "{context}: fallback=false requires null fallbackLocale: {data}"
            );
        }
    }
}

fn assert_fully_localized(value: &Value, locale: Locale, context: &str) {
    assert_truthful_disclosures(value, locale, context);
    let mut disclosures = Vec::new();
    collect_disclosures(value, &mut disclosures);
    for data in disclosures {
        assert_eq!(
            data["fallback"],
            json!(false),
            "{context}: expected fully localized response, got: {data}"
        );
    }
}

fn find_pending_warning_message(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            let is_pending = map.get("kind").and_then(Value::as_str) == Some("pendingProposals")
                || map.get("code").and_then(Value::as_str) == Some("pendingProposals");
            if is_pending && let Some(message) = map.get("message").and_then(Value::as_str) {
                return Some(message.to_owned());
            }
            for item in map.values() {
                if let Some(found) = find_pending_warning_message(item) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(find_pending_warning_message),
        _ => None,
    }
}

fn find_warning_with_code<'a>(value: &'a Value, code: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => {
            if map.get("code").and_then(Value::as_str) == Some(code) {
                return Some(value);
            }
            map.values()
                .find_map(|item| find_warning_with_code(item, code))
        }
        Value::Array(items) => items
            .iter()
            .find_map(|item| find_warning_with_code(item, code)),
        _ => None,
    }
}

fn scratch_path(tag: &str, locale: Locale, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban-t2020823-{tag}-{}-{}-{}.{}",
        locale.alias(),
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(),
        ext
    ))
}

fn open_seeded(dispatcher: &mut Dispatcher, path: &Path, locale: Locale) {
    let opened = call(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": {
                "trackCount": 1,
                "notes": [{ "pitch": 60, "startTick": 0, "durationTicks": 480 }]
            }
        }),
    );
    assert_eq!(
        opened["result"]["status"],
        "success",
        "{}: open failed: {opened}",
        locale.code()
    );
}

#[test]
fn localized_pending_warnings_errors_receipts_and_truthful_ja_fallback() {
    for locale in Locale::ALL {
        let code = locale.code();
        let mut dispatcher = new_dispatcher(locale);
        let project = scratch_path("proj", locale, "yeban");
        open_seeded(&mut dispatcher, &project, locale);

        // save_project skip receipt reason is localized and fallback:false.
        let first_save = call(&mut dispatcher, "yeban_save_project", json!({}));
        let saved = if first_save["result"]["data"]["skipped"] == json!(true) {
            first_save
        } else {
            call(&mut dispatcher, "yeban_save_project", json!({}))
        };
        assert_eq!(
            saved["result"]["status"], "success",
            "{code}: save failed: {saved}"
        );
        assert_fully_localized(&saved["result"], locale, &format!("{code}/save_skip"));
        let reason = saved["result"]["data"]["reason"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: save skip reason missing: {saved}"));
        assert_language(reason, locale, &format!("{code}/save_skip reason"));

        // noOp warnings (all skipped + partial) are localized.
        let set100 = call(
            &mut dispatcher,
            "yeban_edit_notes",
            json!({ "autoMerge": true, "ops": [{ "kind": "setTempo", "bpm": 100 }] }),
        );
        assert_eq!(
            set100["result"]["status"], "success",
            "{code}: set100: {set100}"
        );
        let all_noop = call(
            &mut dispatcher,
            "yeban_edit_notes",
            json!({ "autoMerge": true, "ops": [{ "kind": "setTempo", "bpm": 100 }] }),
        );
        assert_eq!(
            all_noop["result"]["status"], "success",
            "{code}: all_noop: {all_noop}"
        );
        assert_fully_localized(&all_noop["result"], locale, &format!("{code}/all_noop"));
        let noop_msg = all_noop["result"]["data"]["warnings"]
            .as_array()
            .and_then(|items| items.iter().find(|w| w["code"] == "noOp"))
            .and_then(|w| w["message"].as_str())
            .unwrap_or_else(|| panic!("{code}: noOp warning missing: {all_noop}"));
        assert_language(noop_msg, locale, &format!("{code}/all_noop message"));

        let partial = call(
            &mut dispatcher,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [
                    { "kind": "setTempo", "bpm": 100 },
                    { "kind": "setTimeSignature", "timeSignature": "3/4" }
                ]
            }),
        );
        assert_eq!(
            partial["result"]["status"], "success",
            "{code}: partial noop: {partial}"
        );
        assert_truthful_disclosures(&partial["result"], locale, &format!("{code}/partial_noop"));
        let partial_warning = find_warning_with_code(&partial["result"], "noOp")
            .unwrap_or_else(|| panic!("{code}: partial noOp warning missing: {partial}"));
        let partial_msg = partial_warning["message"]
            .as_str()
            .expect("partial noOp message");
        assert_language(partial_msg, locale, &format!("{code}/partial_noop message"));

        // Create one open pending proposal for pending disclosures.
        let proposed = call(
            &mut dispatcher,
            "yeban_edit_notes",
            json!({ "autoMerge": false, "ops": [{ "kind": "setTempo", "bpm": 110 }] }),
        );
        assert_eq!(
            proposed["result"]["status"], "success",
            "{code}: propose failed: {proposed}"
        );
        let proposal_id = proposed["result"]["data"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();

        let listed = call(&mut dispatcher, "yeban_list_proposals", json!({}));
        assert_fully_localized(&listed["result"], locale, &format!("{code}/list_proposals"));
        let list_note = listed["result"]["data"]["note"]
            .as_str()
            .expect("list note");
        assert_language(list_note, locale, &format!("{code}/list_proposals note"));

        // Export pending warning (MusicXML/cue share the same attachment).
        let exported = call(
            &mut dispatcher,
            "yeban_export_musicxml",
            json!({ "format": "cueSheetText" }),
        );
        let export_msg = find_pending_warning_message(&exported["result"])
            .unwrap_or_else(|| panic!("{code}: export pending warning missing: {exported}"));
        assert_language(
            &export_msg,
            locale,
            &format!("{code}/export pending message"),
        );
        assert_fully_localized(
            &exported["result"],
            locale,
            &format!("{code}/export pending"),
        );

        // Sync render pending warning + async status pending warning.
        let wav = scratch_path("render", locale, "wav");
        let rendered = call(
            &mut dispatcher,
            "yeban_render_master",
            json!({ "format": "wav", "path": wav.to_string_lossy() }),
        );
        assert_eq!(
            rendered["result"]["status"], "success",
            "{code}: render failed: {rendered}"
        );
        let render_msg = find_pending_warning_message(&rendered["result"])
            .unwrap_or_else(|| panic!("{code}: render pending warning missing: {rendered}"));
        assert_language(
            &render_msg,
            locale,
            &format!("{code}/render pending message"),
        );
        let wav_async = scratch_path("render-async", locale, "wav");
        let started = call(
            &mut dispatcher,
            "yeban_render_master_start",
            json!({ "format": "wav", "path": wav_async.to_string_lossy() }),
        );
        assert_eq!(
            started["result"]["status"], "success",
            "{code}: async render start failed: {started}"
        );
        let render_id = started["result"]["data"]["renderId"]
            .as_str()
            .expect("renderId")
            .to_owned();
        let status = call(
            &mut dispatcher,
            "yeban_render_master_status",
            json!({ "renderId": render_id }),
        );
        let status_msg = find_pending_warning_message(&status["result"])
            .unwrap_or_else(|| panic!("{code}: status pending warning missing: {status}"));
        assert_language(
            &status_msg,
            locale,
            &format!("{code}/status pending message"),
        );
        let _ = call(
            &mut dispatcher,
            "yeban_render_master_cancel",
            json!({ "renderId": render_id }),
        );

        // Empty/reversed range detail + nextStep.action are localized, no mixed fallback.
        let bad_range = call(
            &mut dispatcher,
            "yeban_render_master",
            json!({ "format": "wav", "startTick": 3840, "endTick": 3840 }),
        );
        let err_data = &bad_range["result"]["error"]["data"];
        let detail = err_data["detail"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: range detail missing: {bad_range}"));
        assert_language(detail, locale, &format!("{code}/range detail"));
        let action = err_data["nextStep"]["action"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: range nextStep.action missing: {bad_range}"));
        assert_language(action, locale, &format!("{code}/range nextStep.action"));
        assert_fully_localized(
            &bad_range["result"]["error"],
            locale,
            &format!("{code}/range error"),
        );

        // Invalid sectionName detail + placeholder suffix are localized, no mixed language.
        let bad_section = call(
            &mut dispatcher,
            "yeban_propose_section",
            json!({ "sectionName": "   ", "stylePreset": "pop", "bars": 1 }),
        );
        let section_data = &bad_section["result"]["error"]["data"];
        let section_detail = section_data["detail"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: section detail missing: {bad_section}"));
        assert_language(section_detail, locale, &format!("{code}/section detail"));
        let section_action = section_data["nextStep"]["action"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: section action missing: {bad_section}"));
        assert_language(section_action, locale, &format!("{code}/section action"));
        if locale != Locale::ZhCn {
            assert!(
                !section_action.contains("必须替换成真实值后才能调用")
                    && !section_action.contains("arguments 里的占位符"),
                "{code}: placeholder suffix leaked Chinese: {section_action}"
            );
        }
        if locale == Locale::ZhCn {
            assert_truthful_disclosures(
                &bad_section["result"]["error"],
                locale,
                &format!("{code}/section error"),
            );
        } else {
            assert_fully_localized(
                &bad_section["result"]["error"],
                locale,
                &format!("{code}/section error"),
            );
        }

        // Proposal-not-found detail + action are localized.
        let missing_proposal = call(
            &mut dispatcher,
            "yeban_merge_proposal",
            json!({ "proposalId": "01J8Z5Q0R7K3M9X2V4B6N8P0ZZ" }),
        );
        let prop_data = &missing_proposal["result"]["error"]["data"];
        let prop_detail = prop_data["detail"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: proposal detail missing: {missing_proposal}"));
        assert_language(prop_detail, locale, &format!("{code}/proposal detail"));
        let prop_action = prop_data["nextStep"]["action"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: proposal action missing: {missing_proposal}"));
        assert_language(prop_action, locale, &format!("{code}/proposal action"));
        assert_fully_localized(
            &missing_proposal["result"]["error"],
            locale,
            &format!("{code}/proposal error"),
        );

        // Missing project file remains residual Chinese fallback, truthfully disclosed
        // (ja-JP was the original false-negative case).
        let no_file = scratch_path("no-such", locale, "yeban");
        let missing_file = call(
            &mut dispatcher,
            "yeban_open_project",
            json!({ "path": no_file.to_string_lossy(), "create": false }),
        );
        assert_truthful_disclosures(
            &missing_file["result"]["error"],
            locale,
            &format!("{code}/missing_file"),
        );
        if locale == Locale::JaJp {
            let data = &missing_file["result"]["error"]["data"];
            assert_eq!(
                data["fallback"],
                json!(true),
                "ja missing file must disclose fallback: {missing_file}"
            );
            assert_eq!(data["fallbackLocale"], json!("zh-CN"));
            let missing = data["translationMissing"]
                .as_array()
                .expect("missing array");
            assert!(
                missing
                    .iter()
                    .any(|item| item.as_str().is_some_and(|s| s == "detail"
                        || s.ends_with(".detail")
                        || s.contains("detail"))),
                "ja missing file must name untranslated detail: {missing:?}"
            );
            assert!(
                missing
                    .iter()
                    .any(|item| item.as_str().is_some_and(|s| s.is_empty())
                        || item
                            .as_str()
                            .is_some_and(|s| s.contains("message") || s.contains("nextStep"))),
                "ja missing file must name untranslated message/action: {missing:?}"
            );
        }

        // Keep the pending proposal id referenced so deletion doesn't warn unused var.
        assert!(!proposal_id.is_empty());

        let _ = std::fs::remove_file(&project);
        let _ = std::fs::remove_file(&wav);
        let _ = std::fs::remove_file(&wav_async);
    }
}
