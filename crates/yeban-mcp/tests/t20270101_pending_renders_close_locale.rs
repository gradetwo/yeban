//! T-FIX-2021146 (ISS-MYC87UP8-5669BC): pendingRenders notes and close
//! warnings must render in the session locale (all nine), not hardcoded
//! Chinese, so the receipt's `fallback:false` disclosure is truthful.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Locale;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-pending-close-locale-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// Marker that must appear in the pendingRenders note for each locale.
fn pending_marker(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn => "未完成",
        Locale::EnUs => "unfinished",
        Locale::FrFr => "inachevé",
        Locale::EsEs => "sin terminar",
        Locale::PtBr => "inacabado",
        Locale::JaJp => "未完了",
        Locale::KoKr => "미완료",
        Locale::RuRu => "незавершён",
        Locale::DeDe => "unvollständig",
    }
}

/// Marker that must appear in the close discard warning for each locale.
fn discard_marker(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn => "丢弃了",
        Locale::EnUs => "discarded",
        Locale::FrFr => "rejeté",
        Locale::EsEs => "descartó",
        Locale::PtBr => "descartou",
        Locale::JaJp => "破棄しました",
        Locale::KoKr => "버렸습니다",
        Locale::RuRu => "отброшены",
        Locale::DeDe => "verworfen",
    }
}

#[test]
fn pending_renders_and_close_warnings_render_in_session_locale() {
    for locale in Locale::ALL {
        let dir = scratch_dir(locale.code());
        let path = dir.join("proj.yeban");
        let mut domain = Domain::new();
        domain.set_locale(locale);
        let opened = run_tool(
            &mut domain,
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
        );
        let open_note = opened["pendingRenders"]["note"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        assert!(
            open_note.contains(pending_marker(locale)),
            "{locale:?} open pendingRenders note must be localized: {open_note}"
        );

        // Make an unsaved document edit, then closing without saving must
        // warn about the discard, in the session locale.
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({ "ops": [{ "kind": "addTrack", "name": "LocaleProbe", "trackKind": "Midi" }],
                    "autoMerge": true }),
        );
        let closed = run_tool(
            &mut domain,
            "yeban_close_project",
            json!({ "saveFirst": false }),
        );
        let close_note = closed["pendingRenders"]["note"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        assert!(
            close_note.contains(pending_marker(locale)),
            "{locale:?} close pendingRenders note must be localized: {close_note}"
        );
        let warning = closed["warning"].as_str().unwrap_or_default().to_owned();
        assert!(
            warning.contains(discard_marker(locale)),
            "{locale:?} close discard warning must be localized: {warning} ({closed})"
        );
        let pending_note = closed["pendingProposals"]["note"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        assert!(
            pending_note.contains("saveFirst:false"),
            "{locale:?} close pending note present: {pending_note}"
        );
        if locale != Locale::ZhCn {
            assert!(
                !pending_note.contains("未丢弃") && !pending_note.contains("丢弃了"),
                "{locale:?} close pending note must not be Chinese: {pending_note}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
