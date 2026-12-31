//! T-FIX-2020565: duplicate-name and unknown-field silent-swallow guards.
//!
//! - ISS-MY9ZPV3F-202752: second same-name `propose_section` must disclose
//!   `sameNameSection` (not only `sameNameClipExists`).
//! - ISS-MY9WZ6LI-4E1FD4: placement cue whitespace-only / tab names rejected;
//!   over-length cue text reports the real length limit.
//! - ISS-MY9RTNQ3-8A009F: create title with C0 controls rejected (already
//!   fixed before this task; kept as a regression guard).
//! - ISS-MY9POF9V-649677: `set_macro` mappings nested unknown keys rejected.
//! - ISS-MY9OUTB3-1BBE23: `query_project` snapshotRevision mismatch disclosed
//!   even without pagination.
//! - ISS-MY9OURRF-404C7D: `export_diagnostics` setProjectConfig unknown keys
//!   rejected instead of silently dirtying the project.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::PlacementCue;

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

fn open_default(dispatcher: &mut Dispatcher) {
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "sample": "default" }),
    );
    assert_eq!(opened["status"], "success", "open default: {opened}");
}

fn warning_codes(result: &Value) -> Vec<String> {
    let mut codes = Vec::new();
    fn collect(value: &Value, codes: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if let Some(code) = map.get("code").and_then(Value::as_str) {
                    codes.push(code.to_owned());
                }
                for child in map.values() {
                    collect(child, codes);
                }
            }
            Value::Array(items) => {
                for item in items {
                    collect(item, codes);
                }
            }
            _ => {}
        }
    }
    collect(result, &mut codes);
    codes
}

#[test]
fn second_same_name_section_discloses_same_name_section() {
    let mut d = new_dispatcher();
    open_default(&mut d);
    let args = json!({
        "materialSource": "theory",
        "sectionName": "DupSec",
        "bars": 2,
        "stylePreset": "ballad",
        "scale": "C major",
        "progression": "I-V",
        "autoMerge": true,
    });
    let first = call_tool(&mut d, "yeban_propose_section", args.clone());
    assert_eq!(first["status"], "success", "first propose: {first}");
    let second = call_tool(&mut d, "yeban_propose_section", args);
    assert_eq!(second["status"], "success", "second propose: {second}");
    let codes = warning_codes(&second);
    assert!(
        codes.iter().any(|code| code == "sameNameSection"),
        "second same-name section must disclose sameNameSection, codes={codes:?}: {second}"
    );
}

#[test]
fn placement_cue_whitespace_tab_and_length_are_loud() {
    let whitespace = PlacementCue {
        name: "   ".to_owned(),
        number: "  ".to_owned(),
        notes: "   ".to_owned(),
        standby: false,
    };
    assert!(
        whitespace.validate().is_err(),
        "whitespace-only cue fields must be rejected"
    );
    let tabbed = PlacementCue {
        name: "a\tb".to_owned(),
        ..PlacementCue::default()
    };
    assert!(
        tabbed.validate().is_err(),
        "tab in cue name must be rejected as a control character"
    );
    let too_long = PlacementCue {
        name: "x".repeat(201),
        ..PlacementCue::default()
    };
    let error = too_long.validate().expect_err("201-char cue name");
    let message = error.to_string();
    assert!(
        message.contains("201") && message.contains("200"),
        "length error must name actual and maximum length: {message}"
    );
    let notes_too_long = PlacementCue {
        notes: "x".repeat(2001),
        ..PlacementCue::default()
    };
    let message = notes_too_long
        .validate()
        .expect_err("2001-char cue notes")
        .to_string();
    assert!(
        message.contains("2001") && message.contains("2000"),
        "notes length error must name actual and maximum length: {message}"
    );
    // Empty string stays the clear-field form; multiline notes stay legal.
    assert!(PlacementCue::default().validate().is_ok());
    let multiline = PlacementCue {
        notes: "line one\nline two".to_owned(),
        ..PlacementCue::default()
    };
    assert!(multiline.validate().is_ok(), "multiline cue notes");
}

#[test]
fn create_title_with_c0_controls_is_rejected() {
    let mut d = new_dispatcher();
    let dir = std::env::temp_dir().join(format!(
        "yeban_2020565_title_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path = dir.join("poison.yeban");
    let result = call_tool(
        &mut d,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "title": "A\u{0001}B\u{0007}C",
        }),
    );
    assert_ne!(
        result["status"], "success",
        "C0 title must be rejected: {result}"
    );
    assert!(
        result.to_string().contains("title"),
        "rejection must name title: {result}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn set_macro_mappings_nested_unknown_keys_are_rejected() {
    let mut d = new_dispatcher();
    open_default(&mut d);
    let query = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    );
    assert_eq!(query["status"], "success", "query tracks: {query}");
    let track_id = query["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks object")
        .keys()
        .find(|id| id.ends_with("T4"))
        .expect("lead track")
        .clone();
    // Real macro fixture from the issue: preset gives the track macros, so
    // a bogus-key rejection cannot be a missing-macro side effect.
    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({
            "presetId": "sys:yeban-synth:warm-analog-pad",
            "trackId": track_id,
            "autoMerge": true,
        }),
    );
    assert_eq!(applied["status"], "success", "apply preset: {applied}");
    let valid = call_tool(
        &mut d,
        "yeban_set_macro",
        json!({
            "trackId": track_id,
            "macroIndex": 0,
            "value": 0.5,
            "autoMerge": true,
            "mappings": [{
                "target": { "DeviceParam": { "param_index": 2, "slot_index": 3, "track_id": track_id } },
                "depth": 0.5,
            }],
        }),
    );
    assert_eq!(
        valid["status"], "success",
        "valid mappings control: {valid}"
    );
    for mappings in [
        json!([{
            "target": { "DeviceParam": { "param_index": 2, "slot_index": 3, "track_id": track_id, "bogusInner": 9 } },
            "depth": 0.5,
            "bogusKey": 123,
        }]),
        json!([{
            "target": { "TrackVolume": { "track_id": track_id } },
            "depth": 0.5,
            "bogusKey": 123,
        }]),
        json!([{
            "target": { "DeviceParam": { "param_index": 2, "slot_index": 3, "track_id": track_id, "bogusInner": 9 } },
            "depth": 0.5,
        }]),
    ] {
        let result = call_tool(
            &mut d,
            "yeban_set_macro",
            json!({
                "trackId": track_id,
                "macroIndex": 0,
                "value": 0.5,
                "autoMerge": true,
                "mappings": mappings,
            }),
        );
        assert_ne!(
            result["status"], "success",
            "nested unknown mapping keys must reject: {result}"
        );
        let rendered = result.to_string();
        assert!(
            rendered.contains("bogusKey") || rendered.contains("bogusInner"),
            "rejection must name the unknown key: {result}"
        );
    }
}

#[test]
fn query_snapshot_revision_mismatch_is_disclosed_without_pagination() {
    let mut d = new_dispatcher();
    open_default(&mut d);
    let result = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["bpm"], "snapshotRevision": 999_999 }),
    );
    assert_eq!(result["status"], "success", "query: {result}");
    let codes = warning_codes(&result);
    assert!(
        codes.iter().any(|code| code == "snapshotRevisionMismatch"),
        "mismatch must disclose snapshotRevisionMismatch, codes={codes:?}: {result}"
    );
    let rendered = result.to_string();
    assert!(
        rendered.contains("999999") && rendered.contains("expectedRevision"),
        "warning must carry expected and actual revisions: {result}"
    );
}

#[test]
fn set_project_config_unknown_keys_are_rejected_not_dirtying() {
    let mut d = new_dispatcher();
    open_default(&mut d);
    for patch in [
        json!({ "bogusKey": 123 }),
        json!({ "bogusKey": 1, "masterInputTrimDb": 3 }),
        json!({ "masterInputTrimDB": 3 }),
        json!({ "exportEnd": { "endMode": "lastNote", "bogusKey": 1 } }),
    ] {
        let result = call_tool(
            &mut d,
            "yeban_export_diagnostics",
            json!({ "setProjectConfig": patch }),
        );
        assert_ne!(
            result["status"], "success",
            "unknown setProjectConfig keys must reject: {result}"
        );
        assert!(
            result.to_string().contains("bogusKey")
                || result.to_string().contains("masterInputTrimDB"),
            "rejection must name the unknown key: {result}"
        );
    }
    let query = call_tool(&mut d, "yeban_query_project", json!({ "fields": ["bpm"] }));
    assert_eq!(query["status"], "success", "query after rejects: {query}");
    assert_eq!(
        query["data"]["dirty"], false,
        "rejected config patches must not dirty the project: {query}"
    );
}
