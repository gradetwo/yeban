//! T-FIX-2020299: setTrackName / setClipName / setSection name share the same
//! 200-codepoint upper bound in both the input schema and runtime parser.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;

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

struct Fixture {
    track_id: String,
    clip_id: String,
    section_id: String,
    next_section_id: String,
}

fn setup(dispatcher: &mut Dispatcher) -> Fixture {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-name-limits-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "Name Limits" }),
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
    let track_id = q["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track");
    let created = call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "NamingTarget",
            "autoMerge": true,
            "ops": [{ "kind": "addNotes", "notes": [{ "startTick": 0, "pitch": 60, "durationTicks": 120 }] }]
        }),
    );
    assert_eq!(
        created["status"], "success",
        "create clip failed: {created}"
    );
    let clip_id = created["data"]["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let section_id = EntityId::new().to_canonical_string();
    let next_section_id = EntityId::new().to_canonical_string();
    let section = call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setSection",
                "section": {
                    "sectionId": section_id,
                    "create": true,
                    "name": "Verse",
                    "startTick": 0,
                    "endTick": 1920
                }
            }]
        }),
    );
    assert_eq!(
        section["status"], "success",
        "create section failed: {section}"
    );
    Fixture {
        track_id,
        clip_id,
        section_id,
        next_section_id,
    }
}

fn query_snapshot(dispatcher: &mut Dispatcher, fx: &Fixture) -> Value {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "clip_pool", "sections"] }),
    );
    assert_eq!(q["status"], "success", "query failed: {q}");
    let project = &q["data"]["project"];
    json!({
        "revision": q["data"]["snapshotRevision"],
        "trackName": project["tracks"][&fx.track_id]["name"],
        "clipName": project["clip_pool"][&fx.clip_id]["name"],
        "sectionName": project["sections"][&fx.section_id]["name"],
        "nextSection": project["sections"].get(&fx.next_section_id),
    })
}

fn max_length(branch: &Value, path: &[&str]) -> Option<u64> {
    let mut value = branch;
    for key in path {
        value = value.get(*key)?;
    }
    value.get("maxLength").and_then(Value::as_u64)
}

#[test]
fn rename_schemas_expose_shared_max_length() {
    let mut d = new_dispatcher();
    let listed = call_raw(&mut d, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    let edit = tools
        .iter()
        .find(|t| t["name"] == "yeban_edit_notes")
        .expect("yeban_edit_notes tool");
    let branches = edit["inputSchema"]["properties"]["ops"]["items"]["oneOf"]
        .as_array()
        .expect("ops oneOf branches");
    let branch = |kind: &str| {
        branches
            .iter()
            .find(|b| b["properties"]["kind"]["const"] == kind)
            .unwrap_or_else(|| panic!("{kind} branch missing"))
    };
    assert_eq!(
        max_length(branch("setTrackName"), &["properties", "name"]),
        Some(200),
        "setTrackName schema must expose maxLength=200"
    );
    assert_eq!(
        max_length(branch("setClipName"), &["properties", "name"]),
        Some(200),
        "setClipName schema must expose maxLength=200"
    );
    assert_eq!(
        max_length(
            branch("setSection"),
            &["properties", "section", "properties", "name"]
        ),
        Some(200),
        "setSection section.name schema must expose maxLength=200"
    );
}

#[test]
fn overlong_names_are_loudly_rejected_without_mutation() {
    let mut d = new_dispatcher();
    let fx = setup(&mut d);
    let before = query_snapshot(&mut d, &fx);
    let long = "N".repeat(201);

    for (kind, args) in [
        (
            "setTrackName",
            json!({ "autoMerge": true, "ops": [{ "kind": "setTrackName", "trackId": fx.track_id, "name": long }] }),
        ),
        (
            "setClipName",
            json!({ "autoMerge": true, "ops": [{ "kind": "setClipName", "clipId": fx.clip_id, "name": long }] }),
        ),
        (
            "setSection",
            json!({ "autoMerge": true, "ops": [{ "kind": "setSection", "section": { "sectionId": fx.section_id, "name": long } }] }),
        ),
    ] {
        let resp = call_tool(&mut d, "yeban_edit_notes", args);
        let text = serde_json::to_string(&resp).unwrap();
        assert_eq!(
            resp["status"], "error",
            "{kind} must reject 201-char name loudly: {text}"
        );
        assert!(
            text.contains("nameTooLong") && text.contains("200") && text.contains("201"),
            "{kind} error must name reason/limit/actual length: {text}"
        );
        assert_eq!(
            query_snapshot(&mut d, &fx),
            before,
            "{kind} rejection must leave project unchanged"
        );
    }

    // setSection create:true with an overlong name must also be rejected.
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setSection",
                "section": {
                    "sectionId": fx.next_section_id,
                    "create": true,
                    "name": long,
                    "startTick": 0,
                    "endTick": 960
                }
            }]
        }),
    );
    let text = serde_json::to_string(&resp).unwrap();
    assert_eq!(resp["status"], "error", "create section long name: {text}");
    assert!(text.contains("nameTooLong"), "create section error: {text}");
    assert_eq!(query_snapshot(&mut d, &fx), before);
}

#[test]
fn names_within_limit_keep_unicode_spaces_and_exact_boundary() {
    let mut d = new_dispatcher();
    let fx = setup(&mut d);
    let track_name = format!("{} {}", "轨".repeat(99), "a".repeat(100));
    let clip_name = format!("片段 {}", "C".repeat(197));
    let section_name = format!("段落 {}", "S".repeat(197));
    for name in [&track_name, &clip_name, &section_name] {
        assert_eq!(
            name.chars().count(),
            200,
            "test fixture must be 200 codepoints"
        );
    }
    let renamed = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setTrackName", "trackId": fx.track_id, "name": track_name },
                { "kind": "setClipName", "clipId": fx.clip_id, "name": clip_name },
                { "kind": "setSection", "section": { "sectionId": fx.section_id, "name": section_name } }
            ]
        }),
    );
    assert_eq!(
        renamed["status"], "success",
        "200-char names must pass: {renamed}"
    );
    let after = query_snapshot(&mut d, &fx);
    assert_eq!(after["trackName"], json!(track_name), "{after}");
    assert_eq!(after["clipName"], json!(clip_name), "{after}");
    assert_eq!(after["sectionName"], json!(section_name), "{after}");
}
