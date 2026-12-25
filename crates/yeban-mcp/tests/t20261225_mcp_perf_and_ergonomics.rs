//! Regression & performance tests for Wave 1 Commit 2 (2026-12-25):
//! - P1-3: `tools/list` catalog size < 200 KB; `clip_pool.full` pagination & compact mode;
//! - P1-4: `yeban_edit_automation` `points[]` batching (100 points on 10k-note project);
//! - P2-5: `insertDevice` defaults for omitted `bypassed`/`params`, `setTrackVolume` hint;
//! - P2-6: adaptive `pollAfterMs` on `yeban_render_master_start`;
//! - P2-13: `yeban_audition_proposal(outputPath)` writes WAV and returns < 10 KB receipt.

use std::path::PathBuf;
use std::time::Instant;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::{self, ToolCall};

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
        .join("../../target/perf-ergo-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

#[test]
fn tools_list_catalog_stays_under_200kb() {
    let bytes = serde_json::to_vec(&tools::catalog()).expect("serialize catalog");
    eprintln!("tools/list catalog bytes = {}", bytes.len());
    assert!(
        bytes.len() < 200_000,
        "tools/list catalog should be < 200 KB, got {} bytes",
        bytes.len()
    );
}

#[test]
fn edit_automation_batch_points_on_10k_notes_is_fast_and_atomic() {
    let dir = scratch_dir("auto-batch-10k");
    let path = dir.join("big.yeban");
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

    let notes: Vec<Value> = (0..10_000)
        .map(|i| {
            json!({
                "startTick": i * 120,
                "durationTicks": 100,
                "pitch": 48 + (i % 24),
                "velocity": 90
            })
        })
        .collect();
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "addNotes", "notes": notes }]
        }),
    );

    let points: Vec<Value> = (0..100)
        .map(|i| {
            json!({
                "tick": i * 480,
                "value": -18.0 + (i as f64) * 0.12,
                "curve": "Linear"
            })
        })
        .collect();

    let before_commits = domain.commit_count();
    let started = Instant::now();
    let res = run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "target": "TrackVolume",
            "points": points
        }),
    );
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    eprintln!("100-point edit_automation on 10k-note project = {elapsed_ms:.1} ms");
    assert_eq!(res["writtenCount"], json!(100));
    assert_eq!(domain.commit_count(), before_commits + 1);
    assert!(
        elapsed_ms < 200.0,
        "expected 100-point batch on 10k-note project < 200 ms, got {elapsed_ms:.1} ms"
    );

    let compact_q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({
            "fields": ["clip_pool.full"],
            "clipId": clip_id,
            "noteLimit": 50,
            "noteOffset": 10,
            "compact": true
        }),
    );
    assert_eq!(compact_q["notesPage"]["returned"], json!(50));
    assert_eq!(compact_q["notesPage"]["hasMore"], json!(true));
    assert_eq!(compact_q["notesPage"]["compact"], json!(true));

    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn insert_device_defaults_and_audition_output_path() {
    let dir = scratch_dir("insert-audition");
    let path = dir.join("proj.yeban");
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
    let track_id = q["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .find(|id| *id != &master)
        .cloned()
        .unwrap();

    // Omitting `bypassed` and `params` should succeed with defaults.
    let prop = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "ops": [{
                "kind": "insertDevice",
                "device": { "name": "EQ", "kind": "InternalEffect" }
            }]
        }),
    );
    let proposal_id = prop["proposalId"].as_str().unwrap().to_owned();

    // Audition to disk returns compact receipt (< 10 KB) with no wavBase64.
    let audition_wav = dir.join("audition.wav");
    let aud = run_tool(
        &mut domain,
        "yeban_audition_proposal",
        json!({
            "proposalId": proposal_id,
            "seconds": 1.0,
            "outputPath": audition_wav.to_string_lossy()
        }),
    );
    assert_eq!(aud["wroteFile"], json!(true));
    assert!(aud.get("wavBase64").is_none());
    assert!(audition_wav.is_file());
    let receipt_bytes = serde_json::to_vec(&aud).unwrap().len();
    assert!(
        receipt_bytes < 10_000,
        "expected audition outputPath receipt < 10 KB, got {receipt_bytes} bytes"
    );

    // Unknown kind `setTrackVolume` points directly at setParam + TrackVolume.
    let err = domain::plan(
        &domain,
        &call(
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "ops": [{ "kind": "setTrackVolume", "value": -6.0 }]
            }),
        ),
    )
    .expect_err("setTrackVolume should guide caller to setParam");
    assert!(
        format!("{err:?}").contains("TrackVolume"),
        "expected TrackVolume hint, got {err:?}"
    );

    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}
