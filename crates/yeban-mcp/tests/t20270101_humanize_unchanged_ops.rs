//! T-FIX-2020803 (ISS-MYAOAWPH-38D298): humanizeClip must not emit
//! unchanged-value ops. A time-only humanize proposal previously carried
//! same-value ModifyNoteVelocity ops, so any orthogonal mainline velocity
//! edit made the proposal unmergeable (false conflict); zero-jitter
//! humanize wrote micro=0 and polluted history instead of reporting no-op.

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

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    track_id: String,
    clip_id: String,
    note_ids: Vec<String>,
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "yeban-humanize-unchanged-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true,
                "seed": { "trackCount": 1 } }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let track_id = query["project"]["tracks"]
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
            "clipName": "Humanize Clip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 60, "startTick": 100, "durationTicks": 480, "velocity": 100 } },
                { "kind": "add", "note": { "pitch": 64, "startTick": 580, "durationTicks": 480, "velocity": 100 } },
                { "kind": "add", "note": { "pitch": 67, "startTick": 1060, "durationTicks": 480, "velocity": 100 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let notes = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "clipId": clip_id }),
    );
    let note_ids: Vec<String> = notes["project"]["clip_pool"][&clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("midi notes object")
        .keys()
        .cloned()
        .collect();
    assert_eq!(note_ids.len(), 3, "seed notes: {notes}");
    Fixture {
        domain,
        dir,
        track_id,
        clip_id,
        note_ids,
    }
}

#[test]
fn time_only_humanize_proposal_merges_after_orthogonal_velocity_edit() {
    let mut fx = fixture("merge");
    let proposal = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id,
            "clipId": fx.clip_id,
            "autoMerge": false,
            "ops": [{ "kind": "humanizeClip", "seed": 1, "timeJitterTicks": 100 }]
        }),
    );
    let proposal_id = proposal["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("proposalId missing: {proposal}"))
        .to_owned();
    let op_kinds = proposal["proposal"]["opKinds"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        !op_kinds.iter().any(|kind| kind == "ModifyNoteVelocity"),
        "time-only humanize must not carry velocity ops: {proposal}"
    );
    // Orthogonal mainline velocity edit.
    let _ = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id,
            "clipId": fx.clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "velocity", "noteId": fx.note_ids[0], "velocity": 33 }]
        }),
    );
    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_ne!(
        merged["conflict"],
        json!(true),
        "time-only humanize must merge after orthogonal velocity edit: {merged}"
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn zero_jitter_humanize_is_disclosed_noop_without_history_growth() {
    let mut fx = fixture("zero");
    let commits = fx.domain.commit_count();
    let data = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id,
            "clipId": fx.clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "humanizeClip", "seed": 1,
                      "timeJitterTicks": 0, "velocityJitter": 0 }]
        }),
    );
    assert_eq!(data["applied"], json!(false), "zero-jitter: {data}");
    assert_eq!(
        fx.domain.commit_count(),
        commits,
        "zero-jitter humanize grew history: {data}"
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}
