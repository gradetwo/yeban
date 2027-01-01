//! T-FIX-2020820 / ISS-MYAQFXBG-D832B6:
//! `yeban_propose_section` must measure `bars` with the time signature
//! prevailing at the section start (`time_signature_map` point <= start tick),
//! not always the global signature.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(resp).expect("serialize response");
    value["result"].clone()
}

fn open_scratch_project(dispatcher: &mut Dispatcher, tag: &str) -> std::path::PathBuf {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban_2020820_{tag}_{}_{}_{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 0 }
        }),
    );
    assert_eq!(opened["status"], "success", "create scratch: {opened}");
    path
}

fn ok(dispatcher: &mut Dispatcher, tool: &str, args: Value) -> Value {
    let result = call_tool(dispatcher, tool, args);
    assert_eq!(result["status"], "success", "{tool} failed: {result}");
    result["data"].clone()
}

fn apply_ops(dispatcher: &mut Dispatcher, ops: Value) -> Value {
    ok(
        dispatcher,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": ops }),
    )
}

fn propose_and_assert(tag: &str, setup_ops: Value, expected_end: u64) {
    let mut d = new_dispatcher();
    let path = open_scratch_project(&mut d, tag);
    // Pre-existing section occupies one global 4/4 bar => [0, 3840); Chorus starts at 3840.
    let intro_id = yeban_model::EntityId::new().to_canonical_string();
    let _ = apply_ops(
        &mut d,
        json!([{
            "kind": "setSection",
            "section": {
                "sectionId": intro_id,
                "create": true,
                "name": "Intro",
                "startTick": 0,
                "endTick": 3840
            }
        }]),
    );
    apply_ops(&mut d, setup_ops);
    let _ = ok(
        &mut d,
        "yeban_propose_section",
        json!({
            "sectionName": "Chorus",
            "stylePreset": "pop",
            "bars": 2,
            "materialSource": "theory",
            "autoMerge": true
        }),
    );
    let project = ok(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "sections"] }),
    )["project"]
        .clone();
    let sections = project["sections"].as_object().expect("sections object");
    let chorus = sections
        .values()
        .find(|s| s["name"] == json!("Chorus"))
        .unwrap_or_else(|| panic!("Chorus section missing: {project}"));
    assert_eq!(chorus["start_tick"], json!(3840), "{chorus}");
    assert_eq!(
        chorus["end_tick"],
        json!(expected_end),
        "{tag}: section length must follow prevailing TS at start; {chorus}"
    );
    // Generated placements for Chorus must use the same effective bar length.
    let duration = expected_end - 3840;
    let mut found = 0usize;
    for track in project["tracks"].as_object().expect("tracks").values() {
        for placement in track["clips"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(_, p)| p)
        {
            if placement["start_tick"] == json!(3840) {
                assert_eq!(placement["duration_ticks"], json!(duration), "{placement}");
                found += 1;
            }
        }
    }
    assert!(found > 0, "Chorus placements missing at 3840: {project}");
    let _ = call_tool(&mut d, "yeban_close_project", json!({}));
    let _ = std::fs::remove_file(path);
}

#[test]
fn time_signature_point_before_start_sets_bar_length() {
    // Issue repro: global 4/4 + point 3/4@1920, section starts 3840 => 2 bars 3/4 = 5760 ticks.
    propose_and_assert(
        "before",
        json!([{ "kind": "setTimeSignaturePoint", "tick": 1920, "timeSignature": "3/4" }]),
        9600,
    );
}

#[test]
fn time_signature_point_exactly_at_start_sets_bar_length() {
    propose_and_assert(
        "at-start",
        json!([{ "kind": "setTimeSignaturePoint", "tick": 3840, "timeSignature": "3/4" }]),
        9600,
    );
}

#[test]
fn global_signature_control_without_map_point() {
    propose_and_assert(
        "global",
        json!([{ "kind": "setTimeSignature", "timeSignature": "3/4" }]),
        9600,
    );
}

#[test]
fn map_point_4_4_overrides_global_3_4_at_start() {
    propose_and_assert(
        "override",
        json!([
            { "kind": "setTimeSignature", "timeSignature": "3/4" },
            { "kind": "setTimeSignaturePoint", "tick": 3840, "timeSignature": "4/4" }
        ]),
        11520,
    );
}

#[test]
fn later_map_point_inside_section_does_not_change_start_length() {
    // Point 3/4@7680 is after start 3840: prevailing at start remains global 4/4.
    propose_and_assert(
        "later",
        json!([{ "kind": "setTimeSignaturePoint", "tick": 7680, "timeSignature": "3/4" }]),
        11520,
    );
}
