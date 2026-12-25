//! Regression tests for Wave 7A: note split/merge, rotating MCP backups, and take-group render parity.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::backup::{DEFAULT_BACKUP_GENERATIONS, list_project_backups};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/wave7a-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

#[test]
fn split_and_merge_notes_roundtrip_and_mcp_save_rotates_backups() {
    let dir = scratch_dir("split-merge-bak");
    let path = dir.join("song.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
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
    let (track_id, track_val) = q["project"]["tracks"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(id, _)| id.as_str() != master)
        .unwrap();
    let track_id = track_id.clone();
    let clip_id = track_val["clips"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()["clip_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Snapshot pre-existing seeded note IDs so we isolate the note added by this test.
    let q0 = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "limit": 100 }),
    );
    let initial_ids: std::collections::BTreeSet<String> =
        q0["project"]["clip_pool"][&clip_id]["content"]["Midi"]["notes"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();

    // Add a note and save multiple times to verify rotating .bak generations on MCP save.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{
                "kind": "addNotes",
                "notes": [{ "pitch": 60, "startTick": 0, "durationTicks": 960, "velocity": 100 }]
            }]
        }),
    );
    let _ = run_tool(&mut domain, "yeban_save_project", json!({}));

    // Query note ID, split at tick 480, save, merge back, save again so each save rotates .bak.
    let q2 = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "limit": 100 }),
    );
    let note_id = q2["project"]["clip_pool"][&clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .unwrap()
        .keys()
        .find(|id| !initial_ids.contains(*id))
        .expect("newly added note must exist")
        .clone();

    let split_resp = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "splitNote", "noteId": note_id, "splitTick": 480 }]
        }),
    );
    assert_eq!(split_resp["autoMerged"], json!(true));
    let _ = run_tool(&mut domain, "yeban_save_project", json!({}));

    let q3 = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "limit": 100 }),
    );
    let split_ids: Vec<String> = q3["project"]["clip_pool"][&clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .unwrap()
        .keys()
        .filter(|id| !initial_ids.contains(*id))
        .cloned()
        .collect();
    assert_eq!(split_ids.len(), 2, "splitNote must produce 2 notes");

    let merge_resp = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "mergeNotes", "noteIds": split_ids }]
        }),
    );
    assert_eq!(merge_resp["autoMerged"], json!(true));
    let _ = run_tool(&mut domain, "yeban_save_project", json!({}));

    let backups = list_project_backups(&path, DEFAULT_BACKUP_GENERATIONS);
    assert!(
        backups.len() >= 2,
        "MCP saves must rotate .bak generations: {backups:?}"
    );

    let q4 = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "limit": 100 }),
    );
    let merged_notes: Vec<&Value> =
        q4["project"]["clip_pool"][&clip_id]["content"]["Midi"]["notes"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(id, _)| !initial_ids.contains(*id))
            .map(|(_, v)| v)
            .collect();
    assert_eq!(merged_notes.len(), 1, "mergeNotes must restore 1 note");
    let merged = merged_notes[0];
    assert_eq!(merged["start_tick"], json!(0));
    assert_eq!(merged["duration_ticks"], json!(960));

    let _ = std::fs::remove_dir_all(&dir);
}
