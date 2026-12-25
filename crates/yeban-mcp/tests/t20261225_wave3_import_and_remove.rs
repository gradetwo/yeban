//! Regression tests for Wave 3 MCP fixes:
//! - P1-11: `yeban_import_midi` creates a fresh MIDI track instead of hijacking a populated track.
//! - P2-4: `yeban_edit_notes` supports multi-`removeTrack` batches (and still rejects mixed ops / duplicates).

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn plan_reason(domain: &Domain, name: &str, args: Value) -> String {
    let err = domain::plan(domain, &call(name, args)).expect_err("expected plan error");
    match err {
        Fault::Domain { data, .. } => data
            .and_then(|v| v["reason"].as_str().map(str::to_owned))
            .unwrap_or_default(),
        Fault::Impl { error } => error.message,
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/wave3-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

#[test]
fn multi_remove_track_batch_succeeds_and_rejects_mixed_or_duplicates() {
    let dir = scratch_dir("multi-rm");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 2 } }),
    );
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = q["project"]["master_bus_track_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let non_master: Vec<String> = q["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    assert!(non_master.len() >= 2);
    let t0 = non_master[0].clone();
    let t1 = non_master[1].clone();

    let mixed_reason = plan_reason(
        &domain,
        "yeban_edit_notes",
        json!({
            "ops": [
                { "kind": "removeTrack", "trackId": t0 },
                { "kind": "setTrackMute", "trackId": t1, "value": true }
            ]
        }),
    );
    assert_eq!(mixed_reason, "removeTrackTakesNoOtherOps");

    let dup_reason = plan_reason(
        &domain,
        "yeban_edit_notes",
        json!({
            "ops": [
                { "kind": "removeTrack", "trackId": t0 },
                { "kind": "removeTrack", "trackId": t0 }
            ]
        }),
    );
    assert_eq!(dup_reason, "duplicateRemoveTrack");

    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "removeTrack", "trackId": t0 },
                { "kind": "removeTrack", "trackId": t1 }
            ]
        }),
    );
    let after = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let tracks_after = after["project"]["tracks"].as_object().unwrap();
    assert!(!tracks_after.contains_key(&t0));
    assert!(!tracks_after.contains_key(&t1));
    assert!(tracks_after.contains_key(&master));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn import_midi_creates_new_midi_track_when_existing_tracks_are_populated() {
    let dir = scratch_dir("midi-no-hijack");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let before = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let before_count = before["project"]["tracks"].as_object().unwrap().len();

    // Minimal valid SMF format-0 file with one C4 quarter note at tick 0.
    let mut smf = Vec::new();
    smf.extend_from_slice(b"MThd");
    smf.extend_from_slice(&6u32.to_be_bytes());
    smf.extend_from_slice(&0u16.to_be_bytes());
    smf.extend_from_slice(&1u16.to_be_bytes());
    smf.extend_from_slice(&480u16.to_be_bytes());
    let track_data: [u8; 13] = [
        0x00, 0x90, 0x3C, 0x64, // delta=0, NoteOn C4 vel 100
        0x83, 0x60, 0x80, 0x3C, 0x00, // delta=480 (VLQ), NoteOff C4
        0x00, 0xFF, 0x2F, 0x00, // End of Track
    ];
    smf.extend_from_slice(b"MTrk");
    smf.extend_from_slice(&(track_data.len() as u32).to_be_bytes());
    smf.extend_from_slice(&track_data);
    let mid_path = dir.join("melody.mid");
    std::fs::write(&mid_path, &smf).expect("write midi");

    let _ = run_tool(
        &mut domain,
        "yeban_import_midi",
        json!({ "path": mid_path.to_string_lossy() }),
    );
    let after = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let after_count = after["project"]["tracks"].as_object().unwrap().len();
    assert_eq!(
        after_count,
        before_count + 1,
        "expected import_midi to create a new MIDI track instead of hijacking populated track"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
