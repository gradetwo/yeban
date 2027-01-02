//! T-FIX-2021324 (ISS-MYCDU6G0-CED353): gesture placement drag
//! (gesturePhase move/end) must disclose `placementOverlap` warnings
//! like ordinary autoMerge placement moves, not commit silently.

use std::path::PathBuf;

use serde_json::{Value, json};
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
        "yeban-gesture-overlap-{tag}-{}-{}",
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

fn track_id(domain: &mut Domain) -> String {
    let project = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    )["project"]
        .clone();
    let master = project["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("content track")
        .clone()
}

fn create_placed_clip(
    domain: &mut Domain,
    track: &str,
    name: &str,
    pitch: u64,
    start_tick: u64,
    duration_ticks: u64,
) -> String {
    let created = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "create": true,
            "clipName": name,
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": pitch, "startTick": 0, "durationTicks": 120, "velocity": 96 } }
            ],
            "placement": { "kind": "add", "startTick": start_tick, "durationTicks": duration_ticks }
        }),
    );
    created["placement"]["placementId"]
        .as_str()
        .expect("placementId")
        .to_owned()
}

fn overlap_warnings(data: &Value) -> Vec<Value> {
    data["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter(|w| w["code"] == "placementOverlap")
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn gesture_move_and_end_disclose_placement_overlap() {
    let dir = scratch_dir("move-end");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true,
                "seed": { "trackCount": 1, "notes": [] } }),
    );
    let track = track_id(&mut domain);
    let first = create_placed_clip(&mut domain, &track, "First", 60, 0, 960);
    let second = create_placed_clip(&mut domain, &track, "Second", 64, 1920, 960);

    // Drag `second` onto `first` (same start) via gesture move.
    let moved = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "gestureId": "gOverlap",
            "gesturePhase": "move",
            "placement": { "kind": "move", "placementIds": [second], "deltaTick": -1920 }
        }),
    );
    let move_warnings = overlap_warnings(&moved);
    assert_eq!(
        move_warnings.len(),
        1,
        "gesture move must disclose placementOverlap: {moved}"
    );
    assert_eq!(move_warnings[0]["sameStart"], json!(true), "{moved}");
    let ids = [
        move_warnings[0]["placementId"].as_str().unwrap_or_default(),
        move_warnings[0]["otherPlacementId"]
            .as_str()
            .unwrap_or_default(),
    ];
    assert!(ids.contains(&first.as_str()), "{moved}");
    assert!(ids.contains(&second.as_str()), "{moved}");

    // End commits; the receipt must keep the overlap disclosure.
    let ended = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "gestureId": "gOverlap",
            "gesturePhase": "end"
        }),
    );
    assert_eq!(ended["gesture"]["committed"], json!(true), "{ended}");
    let end_warnings = overlap_warnings(&ended);
    assert_eq!(
        end_warnings.len(),
        1,
        "gesture end must disclose placementOverlap: {ended}"
    );
    assert_eq!(end_warnings[0]["sameStart"], json!(true), "{ended}");

    // A gesture that does not overlap stays warning-free for overlaps.
    let clean_move = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "gestureId": "gClean",
            "gesturePhase": "move",
            "placement": { "kind": "move", "placementIds": [second], "deltaTick": 3840 }
        }),
    );
    assert!(
        overlap_warnings(&clean_move).is_empty(),
        "non-overlapping gesture move must not warn: {clean_move}"
    );
    let clean_end = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "gestureId": "gClean",
            "gesturePhase": "end"
        }),
    );
    assert!(
        overlap_warnings(&clean_end).is_empty(),
        "non-overlapping gesture end must not warn: {clean_end}"
    );
}
