//! T-FIX-2021197 (ISS-MYC8Q3UC-E7AB49): setPlacementCue must reject
//! U+2028 LINE SEPARATOR and U+2029 PARAGRAPH SEPARATOR in name, number
//! and notes, like other control characters. They are not
//! `char::is_control`, so they slipped past validation and were emitted
//! raw by cueSheetText, splitting one cue line in Unicode-aware
//! readers. A normal cue still lands and exports unchanged.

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
        "yeban-cue-line-separator-{}-{}",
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
fn set_placement_cue_rejects_unicode_line_and_paragraph_separators() {
    let dir = scratch_dir();
    let path = dir.join("cue-line-separator.yeban");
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

    // U+2028 / U+2029 in any of the three text fields is rejected with
    // the same loud error as other control characters, naming the
    // offending field.
    for (field, value) in [
        ("name", "Act\u{2028}One"),
        ("name", "Act\u{2029}One"),
        ("number", "Q1\u{2028}Q2"),
        ("number", "Q1\u{2029}Q2"),
        ("notes", "standby\u{2028}GO"),
        ("notes", "standby\u{2029}GO"),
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
            "{field} with U+2028/U+2029 must be rejected: {rejected}"
        );
        let rendered = rejected.to_string();
        assert!(
            rendered.contains(&format!("placementCue.{field}")),
            "rejection must name placementCue.{field}: {rejected}"
        );
    }

    // No rejected write landed: a normal cue still sets cleanly (no
    // overwrite conflict from a silently persisted separator cue) and
    // exports on one line with no raw separator anywhere.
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
        !content.contains('\u{2028}') && !content.contains('\u{2029}'),
        "cueSheetText must not contain raw U+2028/U+2029: {content:?}"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
