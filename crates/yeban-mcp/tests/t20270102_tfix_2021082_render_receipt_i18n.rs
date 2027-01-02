//! T-FIX-2021082: `yeban_render_master_start` / cancel receipts and pending
//! proposal disclosure must stay in one locale across all nine languages:
//! `note`, `contributions.costNote`, pending warning + `nextStep.action`,
//! cancel `note` / snapshot reason / correctiveHint, and dryRun previews.

use std::collections::BTreeMap;
use std::path::PathBuf;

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

fn scratch_path(tag: &str, locale: Locale, extension: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!(
        "yeban-t2021082-{tag}-{}-{nanos}-{}.{extension}",
        locale.alias(),
        std::process::id()
    ))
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

fn assert_fully_localized(value: &Value, locale: Locale, context: &str) {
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
        assert_eq!(
            data["fallback"],
            json!(false),
            "{context}: untranslated prose disclosed: {data}"
        );
        assert_eq!(
            data["fallbackLocale"],
            Value::Null,
            "{context}: fallback=false requires null fallbackLocale: {data}"
        );
        assert_eq!(
            data["translationMissing"],
            json!([]),
            "{context}: fallback=false cannot have translationMissing: {data}"
        );
    }
}

fn record(map: &mut BTreeMap<&'static str, Vec<String>>, field: &'static str, text: &str) {
    map.entry(field).or_default().push(text.to_owned());
}

fn assert_all_nine_distinct(map: &BTreeMap<&'static str, Vec<String>>) {
    for (field, texts) in map {
        assert_eq!(
            texts.len(),
            Locale::ALL.len(),
            "{field}: expected 9 locales"
        );
        let unique: std::collections::BTreeSet<&String> = texts.iter().collect();
        assert_eq!(
            unique.len(),
            Locale::ALL.len(),
            "{field}: nine locales must not share the same text: {texts:?}"
        );
    }
}

/// Open a fresh project, add one saved main-branch clip and one pending
/// (unmerged) proposal, mirroring the issue fixture.
fn open_with_pending(dispatcher: &mut Dispatcher, locale: Locale, tag: &str) -> PathBuf {
    let path = scratch_path(tag, locale, "yeban");
    let opened = call(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 2, "notes": [] }
        }),
    );
    assert_eq!(
        opened["result"]["status"],
        "success",
        "{}: open failed: {opened}",
        locale.code()
    );
    let queried = call(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let project = &queried["result"]["data"]["project"];
    let master = project["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let tracks: Vec<String> = project["tracks"]
        .as_object()
        .expect("tracks object")
        .keys()
        .filter(|id| **id != master)
        .cloned()
        .collect();
    assert!(tracks.len() >= 2, "seed must yield two content tracks");
    let saved = call(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": tracks[0],
            "create": true,
            "clipName": "R4055 Unsaved",
            "autoMerge": true,
            "ops": [{
                "kind": "add",
                "note": { "pitch": 64, "startTick": 0, "durationTicks": 120, "velocity": 96 }
            }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    assert_eq!(
        saved["result"]["status"],
        "success",
        "{}: saved edit failed: {saved}",
        locale.code()
    );
    let pending = call(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": tracks[1],
            "create": true,
            "clipName": "R4055 Pending",
            "autoMerge": false,
            "ops": [{
                "kind": "add",
                "note": { "pitch": 60, "startTick": 0, "durationTicks": 120, "velocity": 96 }
            }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    assert_eq!(
        pending["result"]["status"],
        "success",
        "{}: pending edit failed: {pending}",
        locale.code()
    );
    path
}

fn assert_start_receipt(
    receipt: &Value,
    locale: Locale,
    enabled: bool,
    context: &str,
    seen: &mut BTreeMap<&'static str, Vec<String>>,
) {
    let code = locale.code();
    assert_eq!(
        receipt["result"]["status"], "success",
        "{context}: start failed: {receipt}"
    );
    let data = &receipt["result"]["data"];
    let note = data["note"]
        .as_str()
        .unwrap_or_else(|| panic!("{context}: start note missing: {receipt}"));
    assert_language(note, locale, &format!("{context}/start note"));
    record(
        seen,
        if enabled {
            "start-note-enabled"
        } else {
            "start-note-disabled"
        },
        note,
    );
    let cost_note = data["contributions"]["costNote"]
        .as_str()
        .unwrap_or_else(|| panic!("{context}: costNote missing: {receipt}"));
    assert_language(cost_note, locale, &format!("{context}/costNote"));
    record(
        seen,
        if enabled {
            "cost-note-enabled"
        } else {
            "cost-note-disabled"
        },
        cost_note,
    );
    assert_eq!(
        data["pendingProposals"]["count"],
        json!(1),
        "{context}: pending proposal count: {receipt}"
    );
    let warnings = data["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("{context}: warnings missing: {receipt}"));
    let pending_warning = warnings
        .iter()
        .find(|w| w["kind"] == json!("pendingProposals"))
        .unwrap_or_else(|| panic!("{context}: pending warning missing: {receipt}"));
    let pending_message = pending_warning["message"]
        .as_str()
        .unwrap_or_else(|| panic!("{context}: pending warning message missing: {receipt}"));
    assert_language(
        pending_message,
        locale,
        &format!("{context}/pending warning"),
    );
    let action = data["nextStep"]["action"]
        .as_str()
        .unwrap_or_else(|| panic!("{context}: nextStep.action missing: {receipt}"));
    assert_language(action, locale, &format!("{context}/nextStep.action"));
    assert_eq!(
        action, pending_message,
        "{context}: nextStep.action must match localized warning"
    );
    if !enabled {
        record(seen, "pending-warning", pending_message);
        record(seen, "pending-next-action", action);
    }
    assert_eq!(
        data["nextStep"]["tool"],
        json!("yeban_merge_proposal"),
        "{context}: nextStep tool: {receipt}"
    );
    assert_fully_localized(&receipt["result"], locale, context);
    if locale == Locale::ZhCn {
        let summary = receipt["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            !summary.contains("The render runs in the background"),
            "{code}: summary leaked English note: {summary}"
        );
    }
}

#[test]
fn render_start_pending_and_cancel_receipts_are_localized_all_nine() {
    let mut seen: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    for locale in Locale::ALL {
        let code = locale.code();
        let mut dispatcher = new_dispatcher(locale);
        let _project = open_with_pending(&mut dispatcher, locale, "start");

        let wav = scratch_path("render", locale, "wav");
        let started = call(
            &mut dispatcher,
            "yeban_render_master_start",
            json!({
                "format": "wav",
                "path": wav.to_string_lossy(),
                "durationSeconds": 30.0,
                "overwrite": true
            }),
        );
        assert_start_receipt(&started, locale, false, &format!("{code}/start"), &mut seen);
        let render_id = started["result"]["data"]["renderId"]
            .as_str()
            .expect("renderId")
            .to_owned();

        let cancelled = call(
            &mut dispatcher,
            "yeban_render_master_cancel",
            json!({ "renderId": render_id }),
        );
        assert_eq!(
            cancelled["result"]["status"], "success",
            "{code}: cancel failed: {cancelled}"
        );
        let data = &cancelled["result"]["data"];
        assert_eq!(data["cancelled"], json!(true), "{code}: cancel flag");
        assert_eq!(data["fileWritten"], json!(false), "{code}: cancel file");
        let was_queued = data["wasQueued"].as_bool().expect("wasQueued");
        let note = data["note"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: cancel note missing: {cancelled}"));
        assert_language(note, locale, &format!("{code}/cancel note"));
        record(&mut seen, "cancel-note", note);
        let snapshot = &data["cancelledSnapshot"];
        let reason_msg = snapshot["reason"]["message"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: cancel reason missing: {cancelled}"));
        assert_language(reason_msg, locale, &format!("{code}/cancel reason"));
        record(&mut seen, "cancel-reason", reason_msg);
        let hint = snapshot["reason"]["correctiveHint"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: cancel hint missing: {cancelled}"));
        assert_language(hint, locale, &format!("{code}/cancel hint"));
        record(&mut seen, "cancel-hint", hint);
        assert_eq!(
            snapshot["reason"]["code"],
            json!("RENDER_CANCELLED"),
            "{code}: cancel reason code"
        );
        assert_eq!(
            snapshot["reason"]["data"]["wasQueued"],
            json!(was_queued),
            "{code}: cancel snapshot flag"
        );
        let snapshot_cost = snapshot["contributions"]["costNote"]
            .as_str()
            .expect("snapshot costNote");
        assert_language(snapshot_cost, locale, &format!("{code}/snapshot costNote"));
        record(&mut seen, "snapshot-cost-note", snapshot_cost);
        assert_fully_localized(&cancelled["result"], locale, &format!("{code}/cancel"));
        let _ = std::fs::remove_file(&wav);

        // contributions=true uses the enabled cost note on the same real start path.
        let wav_enabled = scratch_path("render-enabled", locale, "wav");
        let enabled_started = call(
            &mut dispatcher,
            "yeban_render_master_start",
            json!({
                "format": "wav",
                "path": wav_enabled.to_string_lossy(),
                "durationSeconds": 0.05,
                "contributions": true,
                "overwrite": true
            }),
        );
        assert_start_receipt(
            &enabled_started,
            locale,
            true,
            &format!("{code}/start-enabled"),
            &mut seen,
        );
        if let Some(id) = enabled_started["result"]["data"]["renderId"].as_str() {
            let _ = call(
                &mut dispatcher,
                "yeban_render_master_cancel",
                json!({ "renderId": id }),
            );
        }
        let _ = std::fs::remove_file(&wav_enabled);
    }
    assert_all_nine_distinct(&seen);
}

#[test]
fn render_start_and_cancel_dryrun_previews_are_localized_all_nine() {
    let mut seen: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    for locale in Locale::ALL {
        let code = locale.code();
        let mut dispatcher = new_dispatcher(locale);
        let _project = open_with_pending(&mut dispatcher, locale, "dryrun");
        for enabled in [false, true] {
            let wav = scratch_path("preview", locale, "wav");
            let previewed = call(
                &mut dispatcher,
                "yeban_render_master_start",
                json!({
                    "format": "wav",
                    "path": wav.to_string_lossy(),
                    "dryRun": true,
                    "contributions": enabled
                }),
            );
            assert_eq!(
                previewed["result"]["status"], "success",
                "{code}: dryRun start failed: {previewed}"
            );
            let preview = &previewed["result"]["data"]["preview"];
            let note = preview["note"]
                .as_str()
                .unwrap_or_else(|| panic!("{code}: preview note missing: {previewed}"));
            assert_language(note, locale, &format!("{code}/dryRun start note"));
            if !enabled {
                record(&mut seen, "dryrun-start-note", note);
            }
            let cost_note = preview["contributions"]["costNote"]
                .as_str()
                .unwrap_or_else(|| panic!("{code}: preview costNote missing: {previewed}"));
            assert_language(cost_note, locale, &format!("{code}/dryRun costNote"));
            record(
                &mut seen,
                if enabled {
                    "dryrun-cost-enabled"
                } else {
                    "dryrun-cost-disabled"
                },
                cost_note,
            );
            assert_fully_localized(
                &previewed["result"],
                locale,
                &format!("{code}/dryRun start"),
            );
        }

        let live_wav = scratch_path("dryrun-cancel", locale, "wav");
        let live = call(
            &mut dispatcher,
            "yeban_render_master_start",
            json!({
                "format": "wav",
                "path": live_wav.to_string_lossy(),
                "durationSeconds": 30.0,
                "overwrite": true
            }),
        );
        assert_eq!(
            live["result"]["status"], "success",
            "{code}: live start for cancel dryRun failed: {live}"
        );
        let live_id = live["result"]["data"]["renderId"]
            .as_str()
            .expect("live renderId")
            .to_owned();
        let previewed_cancel = call(
            &mut dispatcher,
            "yeban_render_master_cancel",
            json!({ "renderId": live_id, "dryRun": true }),
        );
        assert_eq!(
            previewed_cancel["result"]["status"], "success",
            "{code}: dryRun cancel failed: {previewed_cancel}"
        );
        let cancel_note = previewed_cancel["result"]["data"]["preview"]["note"]
            .as_str()
            .unwrap_or_else(|| panic!("{code}: dryRun cancel note missing: {previewed_cancel}"));
        assert_language(cancel_note, locale, &format!("{code}/dryRun cancel note"));
        record(&mut seen, "dryrun-cancel-note", cancel_note);
        assert_fully_localized(
            &previewed_cancel["result"],
            locale,
            &format!("{code}/dryRun cancel"),
        );
        let _ = call(
            &mut dispatcher,
            "yeban_render_master_cancel",
            json!({ "renderId": live_id }),
        );
        let _ = std::fs::remove_file(&live_wav);
    }
    assert_all_nine_distinct(&seen);
}
