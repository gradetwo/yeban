//! T-FIX-2021216 (ISS-MYC9Q4P1-A35DDF): setTitle/setAuthor must judge
//! the 200-codepoint cap on the raw input, not after NFC normalization.
//! Raw 202/400/600-codepoint inputs that NFC would shrink to <=200 are
//! loudly rejected with the raw count in the error (601 reports 601,
//! not the normalized 201), atomically without mutation, matching the
//! open_project create path. Normalization within the cap is retained
//! but disclosed via a titleAuthorNfcNormalized warning, and the stored
//! NFC form survives save/reopen.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let resp = serde_json::to_value(resp).expect("serialize response");
    resp["result"].clone()
}

fn temp_path(tag: &str) -> String {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir()
        .join(format!(
            "yeban-t2021216-{tag}-{}-{}-{seq}.yeban",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
        .display()
        .to_string()
}

fn setup(dispatcher: &mut Dispatcher) -> String {
    let path = temp_path("main");
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path, "title": "Raw Cap" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    path
}

fn title_author(dispatcher: &mut Dispatcher) -> (String, String) {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["title", "author"] }),
    );
    assert_eq!(q["status"], "success", "query failed: {q}");
    (
        q["data"]["project"]["title"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        q["data"]["project"]["author"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    )
}

fn find_actual_length(value: &Value) -> Option<u64> {
    match value {
        Value::Object(map) => map
            .get("actualLength")
            .and_then(Value::as_u64)
            .or_else(|| map.values().find_map(find_actual_length)),
        Value::Array(items) => items.iter().find_map(find_actual_length),
        _ => None,
    }
}

#[test]
fn raw_overlong_title_author_rejected_with_raw_count() {
    let mut d = new_dispatcher();
    setup(&mut d);
    // Raw codepoints / NFC-shrunk codepoints: 202->101, 400->200,
    // 600->200 (Hangul jamo triples), 601->201.
    let cases: Vec<(String, u64)> = vec![
        ("e\u{301}".repeat(101), 202),
        ("e\u{301}".repeat(200), 400),
        ("\u{1100}\u{1161}\u{11a8}".repeat(200), 600),
        (format!("{}x", "\u{1100}\u{1161}\u{11a8}".repeat(200)), 601),
    ];
    for (value, raw) in &cases {
        assert_eq!(value.chars().count() as u64, *raw, "fixture raw count");
        for (kind, field) in [("setTitle", "title"), ("setAuthor", "author")] {
            let resp = call_tool(
                &mut d,
                "yeban_edit_notes",
                json!({ "autoMerge": true, "ops": [{ "kind": kind, field: value }] }),
            );
            assert_eq!(
                resp["status"], "error",
                "{kind} raw {raw} must reject, not shrink-accept: {resp}"
            );
            let text = serde_json::to_string(&resp).unwrap();
            assert!(
                text.contains("nameTooLong"),
                "{kind} raw {raw} error must name nameTooLong: {text}"
            );
            assert_eq!(
                find_actual_length(&resp),
                Some(*raw),
                "{kind} error must report raw count {raw}: {text}"
            );
        }
    }
    let (title, author) = title_author(&mut d);
    assert_eq!(title, "Raw Cap", "rejected setTitle must not mutate");
    assert_eq!(author, "", "rejected setAuthor must not mutate");

    // The create path judges the same raw input the same way.
    let mut d2 = new_dispatcher();
    let resp = call_tool(
        &mut d2,
        "yeban_open_project",
        json!({
            "create": true,
            "path": temp_path("create"),
            "title": "e\u{301}".repeat(200),
        }),
    );
    // The registry length gate rejects at RPC level (result is null);
    // either way it must not succeed.
    assert_ne!(
        resp["status"], "success",
        "create title raw 400 must reject like setTitle: {resp}"
    );
}

#[test]
fn nfc_within_cap_disclosed_and_survives_save_reopen() {
    let mut d = new_dispatcher();
    let path = setup(&mut d);
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [
            { "kind": "setTitle", "title": "Cafe\u{301}" },
            { "kind": "setAuthor", "author": "\u{1100}\u{1161}\u{11a8}" },
        ] }),
    );
    assert_eq!(resp["status"], "success", "within-cap NFD passes: {resp}");
    let warnings = resp["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let nfc: Vec<&Value> = warnings
        .iter()
        .filter(|w| w["code"] == "titleAuthorNfcNormalized")
        .collect();
    assert_eq!(nfc.len(), 2, "both rewrites disclosed in warnings: {resp}");
    assert!(
        nfc.iter().any(|w| w["field"] == "title"
            && w["rawCodepoints"] == 5
            && w["storedCodepoints"] == 4),
        "title warning names raw/stored counts: {nfc:?}"
    );
    assert!(
        nfc.iter().any(|w| w["field"] == "author"
            && w["rawCodepoints"] == 3
            && w["storedCodepoints"] == 1),
        "author warning names raw/stored counts: {nfc:?}"
    );
    let (title, author) = title_author(&mut d);
    assert_eq!(title, "Caf\u{e9}", "stored title is NFC form");
    assert_eq!(author, "\u{ac01}", "stored author is NFC form");

    let saved = call_tool(&mut d, "yeban_save_project", json!({ "force": true }));
    assert_eq!(saved["status"], "success", "save failed: {saved}");
    let closed = call_tool(&mut d, "yeban_close_project", json!({ "saveFirst": false }));
    assert_eq!(closed["status"], "success", "close failed: {closed}");
    let reopened = call_tool(&mut d, "yeban_open_project", json!({ "path": path }));
    assert_eq!(reopened["status"], "success", "reopen failed: {reopened}");
    let (title, author) = title_author(&mut d);
    assert_eq!(title, "Caf\u{e9}", "NFC title survives save/reopen");
    assert_eq!(author, "\u{ac01}", "NFC author survives save/reopen");
}
