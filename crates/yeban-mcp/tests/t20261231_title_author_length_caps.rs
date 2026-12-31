//! T-FIX-2020655 (ISS-MYA75GQU-6FC946): setTitle/setAuthor share the
//! 200-codepoint display-name cap. Overlong values are loudly rejected
//! with nameTooLong naming limit and actual length, never truncated;
//! empty author/title semantics and the exact boundary still pass;
//! project creation title (and seed clip name) use the same guard.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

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
    let resp = call_raw(
        dispatcher,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    );
    resp["result"].clone()
}

fn temp_path(tag: &str) -> String {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir()
        .join(format!(
            "yeban-t2020655-{tag}-{}-{}-{seq}.yeban",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
        .display()
        .to_string()
}

fn setup(dispatcher: &mut Dispatcher) {
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": temp_path("main"), "title": "Cap Test" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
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

#[test]
fn overlong_title_and_author_rejected_without_mutation() {
    let mut d = new_dispatcher();
    setup(&mut d);
    let long = "T".repeat(201);
    for (kind, field) in [("setTitle", "title"), ("setAuthor", "author")] {
        let resp = call_tool(
            &mut d,
            "yeban_edit_notes",
            json!({ "autoMerge": true, "ops": [{ "kind": kind, field: long }] }),
        );
        let text = serde_json::to_string(&resp).unwrap();
        assert_eq!(resp["status"], "error", "{kind} must reject: {text}");
        assert!(
            text.contains("nameTooLong") && text.contains("200") && text.contains("201"),
            "{kind} error must name reason/limit/actual length: {text}"
        );
    }
    let (title, author) = title_author(&mut d);
    assert_eq!(title, "Cap Test", "rejected setTitle must not mutate");
    assert_eq!(author, "", "rejected setAuthor must not mutate");
}

#[test]
fn boundary_and_empty_title_author_still_pass() {
    let mut d = new_dispatcher();
    setup(&mut d);
    let exact = "题".repeat(200);
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [
            { "kind": "setTitle", "title": exact },
            { "kind": "setAuthor", "author": exact },
        ] }),
    );
    assert_eq!(
        resp["status"], "success",
        "200-codepoint values pass: {resp}"
    );
    let (title, author) = title_author(&mut d);
    assert_eq!(title.chars().count(), 200);
    assert_eq!(author.chars().count(), 200);

    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [
            { "kind": "setAuthor", "author": "" },
            { "kind": "setTitle", "title": "" },
        ] }),
    );
    assert_eq!(
        resp["status"], "success",
        "empty values keep semantics: {resp}"
    );
    let (title, author) = title_author(&mut d);
    assert_eq!(title, "");
    assert_eq!(author, "");
}

#[test]
fn creation_title_and_seed_clip_name_capped() {
    let long = "C".repeat(201);

    let mut d = new_dispatcher();
    let resp = call_raw(
        &mut d,
        "tools/call",
        json!({
            "name": "yeban_open_project",
            "arguments": { "create": true, "path": temp_path("title"), "title": long }
        }),
    );
    let text = serde_json::to_string(&resp).unwrap();
    assert!(
        resp["result"]["status"] == "error" || resp.get("error").is_some(),
        "creation title over cap must error: {text}"
    );
    assert!(
        text.contains("200"),
        "error must name the 200 limit: {text}"
    );

    let mut d = new_dispatcher();
    let resp = call_tool(
        &mut d,
        "yeban_open_project",
        json!({
            "create": true,
            "path": temp_path("clip"),
            "title": "Seed Cap",
            "seed": { "clipName": long }
        }),
    );
    let text = serde_json::to_string(&resp).unwrap();
    assert_eq!(resp["status"], "error", "seed clipName over cap: {text}");
    assert!(
        text.contains("nameTooLong") && text.contains("201"),
        "seed clipName error must name reason/actual length: {text}"
    );
}

#[test]
fn schemas_expose_max_length_on_title_and_author() {
    // tools/list compresses deep schema detail; the raw published ops
    // schema is the authoritative surface for per-kind bounds.
    let raw = yeban_mcp::op_schema::ops_items();
    let branches = raw["oneOf"].as_array().expect("ops oneOf branches");
    for (kind, field) in [("setTitle", "title"), ("setAuthor", "author")] {
        let branch = branches
            .iter()
            .find(|b| b["properties"]["kind"]["const"] == kind)
            .unwrap_or_else(|| panic!("{kind} branch missing"));
        assert_eq!(
            branch["properties"][field]["maxLength"].as_u64(),
            Some(200),
            "{kind} {field} schema maxLength"
        );
    }
}
