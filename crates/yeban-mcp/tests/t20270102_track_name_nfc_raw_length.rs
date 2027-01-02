//! T-FIX-2021201 (ISS-MYC9HUX5-FC4A5A): track names must judge the
//! 200-codepoint cap on the raw input, not after NFC normalization.
//! Raw inputs over 200 codepoints that NFC would shrink to <=200 were
//! silently accepted (setTrackName / addTrack normalized first, then
//! length-checked), and the nameTooLong error reported the shrunk
//! count as actualLength instead of the raw count. Same raw-length
//! rule as setTitle/setAuthor (T-FIX-2021216); the shared display-name
//! guard covers clip names too. Normalization within the cap is
//! retained: the stored name is the NFC form.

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

fn setup(dispatcher: &mut Dispatcher) -> String {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-t2021201-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "NFC Raw Cap" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    q["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track")
}

fn track_name(dispatcher: &mut Dispatcher, track_id: &str) -> String {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    assert_eq!(q["status"], "success", "query failed: {q}");
    q["data"]["project"]["tracks"][track_id]["name"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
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
fn raw_overlong_track_name_rejected_with_raw_count() {
    let mut d = new_dispatcher();
    let track_id = setup(&mut d);
    let before = track_name(&mut d, &track_id);
    // Raw codepoints / NFC-shrunk codepoints: 202->101, 400->200,
    // 601->201 (Hangul jamo triples).
    let cases: Vec<(String, u64)> = vec![
        ("e\u{301}".repeat(101), 202),
        ("e\u{301}".repeat(200), 400),
        (format!("{}x", "\u{1100}\u{1161}\u{11a8}".repeat(200)), 601),
    ];
    for (value, raw) in &cases {
        assert_eq!(value.chars().count() as u64, *raw, "fixture raw count");
        let resp = call_tool(
            &mut d,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{ "kind": "setTrackName", "trackId": track_id, "name": value }]
            }),
        );
        assert_eq!(
            resp["status"], "error",
            "setTrackName raw {raw} must reject, not shrink-accept: {resp}"
        );
        let text = serde_json::to_string(&resp).unwrap();
        assert!(
            text.contains("nameTooLong"),
            "setTrackName raw {raw} error must name nameTooLong: {text}"
        );
        assert_eq!(
            find_actual_length(&resp),
            Some(*raw),
            "actualLength must be the raw count {raw}: {resp}"
        );
        assert_eq!(
            track_name(&mut d, &track_id),
            before,
            "rejected rename must not mutate the track name"
        );
    }
    // addTrack creation shares the guard: raw 202 must not shrink-accept.
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "addTrack", "name": "e\u{301}".repeat(101), "trackKind": "Midi" }]
        }),
    );
    assert_eq!(
        resp["status"], "error",
        "addTrack raw 202 must reject, not shrink-accept: {resp}"
    );
    assert_eq!(
        find_actual_length(&resp),
        Some(202),
        "addTrack actualLength must be raw 202: {resp}"
    );
    // Within the cap, NFC normalization is retained: raw 200 -> stored 100.
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTrackName", "trackId": track_id, "name": "e\u{301}".repeat(100) }]
        }),
    );
    assert_eq!(
        resp["status"], "success",
        "raw 200 within cap must accept: {resp}"
    );
    assert_eq!(
        track_name(&mut d, &track_id),
        "\u{e9}".repeat(100),
        "stored track name is the NFC form"
    );
}
