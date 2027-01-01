//! T-FIX-2020962 (ISS-MYBD48E9-A5D390): setPlacementCue must reject
//! newline and other control characters in the single-line name and
//! number fields, and reject non-multiline control characters in notes,
//! so cueSheetText keeps one cue on one line. Multiline notes stay
//! legal and export escaped; a normal cue exports unchanged.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-cue-newline-{}-{}",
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

#[test]
fn set_placement_cue_rejects_newline_and_control_characters() {
    let dir = scratch_dir();
    let path = dir.join("cue-newline.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 50 }),
    )["project"]
        .clone();
    let master = project["master_bus_track_id"].as_str().expect("master");
    let track_id = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .cloned()
        .expect("track");
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "Cue Clip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": 5000, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    )["project"]
        .clone();
    let placement_id = project["tracks"][&track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find_map(|(pid, placement)| (placement["clip_id"] == json!(clip_id)).then(|| pid.clone()))
        .expect("placement id");

    // Newline in the single-line number and name fields is rejected, as
    // is any other control character in any of the three text fields.
    for (field, value) in [
        ("number", "Q1\nQ2"),
        ("number", "Q1\u{0001}"),
        ("name", "Act\nOne"),
        ("name", "Act\u{0001}One"),
        ("notes", "standby\u{0001}GO"),
    ] {
        let rejected = run_result(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": placement_id, field: value }]
            }),
        );
        assert_eq!(
            rejected["status"],
            json!("error"),
            "{field} with control character must be rejected: {rejected}"
        );
    }

    // A normal cue with multiline notes still lands and exports on one
    // intact line with the notes newline escaped.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setPlacementCue", "trackId": track_id,
                "placementId": placement_id,
                "name": "Opening",
                "number": "Q1",
                "notes": "standby\nGO",
                "standby": true
            }]
        }),
    );
    let exported = run_tool(
        &mut domain,
        "yeban_export_musicxml",
        json!({ "format": "cueSheetText" }),
    );
    let content = exported["content"].as_str().expect("content");
    assert!(
        content.contains("#Q1 | Opening |"),
        "normal cue line unchanged: {content}"
    );
    assert!(
        content.contains("notes=standby\\nGO"),
        "multiline notes export escaped on the cue line: {content}"
    );
    let cue_lines: Vec<&str> = content
        .lines()
        .filter(|line| line.contains("#Q1"))
        .collect();
    assert_eq!(cue_lines.len(), 1, "one cue, one line: {content}");

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
