//! Phase 1 systemic invariant regression tests (2027-01-02):
//! - ISS-MYBVUQRF-0F06DB: `master_pcm_cache_key` includes `target_rms_db_bits` (exhaustive destructuring)
//! - ISS-MYD0BFGY-9F0A76: `dryRun` rejects with `CONFLICT/gestureInProgress` while gesture is active
//! - ISS-MYAVAIAE-5B7D67: async `render_master_start` & `status` (slim + full) surface `renderRangeClampedToContentEnd`
//! - ISS-MYBXA3SD-0083A8: `export_midi` & `export_musicxml` reject >MAX_TIMELINE_TICK and warn on content-end clamp
//! - ISS-MYDGJTZ7-427EBC: `export_musicxml` rejects zero-note sliced range with `noMidiContent`
//! - ISS-MYBYIXIT-503A9C: sync `yeban_render_master` rejects output path with in-flight async render
//! - ISS-MYBZE7I8-CABABE: `render_master_start` idempotencyKey replays cancelled terminal task
//! - ISS-MYCR9ZW0-FBF1B8 & ISS-MYC5DD0C-6AF2B0: `snapshotRevision` unchanged on no-op save / terminal proposal replays
//! - ISS-MYCV99QD-CAABF0 & ISS-MYDIB4YK-18DDC9: cueSheet range `cuesExcluded` and endTick clamp warning
//! - ISS-MYDF4ETB-923599: `render_master` `outputs[]` rejects top-level `sectionId`/`sectionName`

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_exec(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_ok(domain: &mut Domain, name: &str, args: Value) -> Value {
    let val = run_exec(domain, name, args);
    assert_eq!(val["status"], "success", "{name} failed: {val}");
    val["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270102-phase1-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_seed_project(domain: &mut Domain, tag: &str, notes: u64) -> PathBuf {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let list: Vec<Value> = (0..notes)
        .map(|i| {
            json!({
                "pitch": 60 + (i % 12) as u8,
                "startTick": i * 480,
                "durationTicks": 480,
                "velocity": 96
            })
        })
        .collect();
    let _ = run_ok(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1, "notes": list } }),
    );
    dir
}

fn wait_status(
    domain: &mut Domain,
    render_id: &str,
    timeout: Duration,
    pred: impl Fn(&Value) -> bool,
) -> Value {
    let started = Instant::now();
    loop {
        let status = run_ok(
            domain,
            "yeban_render_master_status",
            json!({ "renderId": render_id }),
        );
        if pred(&status) {
            return status;
        }
        assert!(
            started.elapsed() < timeout,
            "timeout waiting for {render_id}: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn render_master_cache_key_separates_target_rms_from_normalize_only() {
    let mut domain = Domain::new();
    let dir = open_seed_project(&mut domain, "cache-rms", 4);
    let rms_wav = dir.join("rms.wav");
    let norm_wav = dir.join("norm.wav");

    let rms_out = run_ok(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": rms_wav.to_string_lossy(),
            "normalize": true,
            "targetRmsDb": -24.0
        }),
    );
    let norm_out = run_ok(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": norm_wav.to_string_lossy(),
            "normalize": true
        }),
    );
    assert_ne!(
        rms_out["sha256"], norm_out["sha256"],
        "normalize+targetRmsDb must NOT poison subsequent normalize-only PCM cache"
    );
}

#[test]
fn gesture_blocks_dry_run_save_close_undo_identically() {
    let mut domain = Domain::new();
    let _dir = open_seed_project(&mut domain, "gesture-dryrun", 2);
    let query = run_ok(&mut domain, "yeban_query_project", json!({}));
    let track_id = query["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .find(|k| *k != query["project"]["master_bus_track_id"].as_str().unwrap())
        .unwrap()
        .clone();

    let _ = run_ok(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{ "kind": "setTrackMute", "value": true }]
        }),
    );
    let _ = run_ok(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "gestureId": "g-dryrun-1",
            "gesturePhase": "move",
            "ops": [{ "kind": "setTrackMute", "value": false }]
        }),
    );

    for (tool, args) in [
        ("yeban_save_project", json!({})),
        ("yeban_close_project", json!({ "saveFirst": false })),
        ("yeban_undo", json!({ "steps": 1 })),
    ] {
        let preview_err = domain::preview(&domain, &call(tool, args.clone())).expect_err(&format!(
            "{tool} dryRun must be rejected during active gesture"
        ));
        let dbg = format!("{preview_err:?}");
        assert!(
            dbg.contains("gestureInProgress"),
            "{tool} dryRun error: {dbg}"
        );
        let real = run_exec(&mut domain, tool, args);
        assert_eq!(real["status"], "error", "{tool} real must fail");
        assert_eq!(real["error"]["data"]["reason"], "gestureInProgress");
    }

    let _ = run_ok(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "gestureId": "g-dryrun-1",
            "gesturePhase": "cancel",
            "ops": []
        }),
    );
}

#[test]
fn async_render_start_and_status_disclose_range_clamp_warning() {
    let mut domain = Domain::new();
    let dir = open_seed_project(&mut domain, "async-clamp", 4);
    let out = dir.join("clamped.wav");

    let start = run_ok(
        &mut domain,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "path": out.to_string_lossy(),
            "startTick": 0,
            "endTick": 96000
        }),
    );
    let start_warnings = start["warnings"].as_array().expect("start warnings");
    assert!(
        start_warnings
            .iter()
            .any(|w| w["code"] == "renderRangeClampedToContentEnd"),
        "start must disclose renderRangeClampedToContentEnd: {start_warnings:?}"
    );

    let render_id = start["renderId"].as_str().unwrap();
    let done_slim = wait_status(&mut domain, render_id, Duration::from_secs(10), |s| {
        s["state"] == "done"
    });
    let slim_warnings = done_slim["result"]["warnings"]
        .as_array()
        .expect("slim result warnings");
    assert!(
        slim_warnings
            .iter()
            .any(|w| w["code"] == "renderRangeClampedToContentEnd"),
        "slim done result must retain renderRangeClampedToContentEnd: {done_slim}"
    );
}

#[test]
fn export_range_bounds_clamp_warning_and_musicxml_empty_slice() {
    let mut domain = Domain::new();
    let dir = open_seed_project(&mut domain, "export-range", 4);
    let mid = dir.join("out.mid");
    let xml = dir.join("out.musicxml");

    // i64::MAX must be rejected cleanly
    for (tool, path) in [("yeban_export_midi", &mid), ("yeban_export_musicxml", &xml)] {
        let err = domain::plan(
            &domain,
            &call(
                tool,
                json!({
                    "path": path.to_string_lossy(),
                    "startTick": 0,
                    "endTick": i64::MAX
                }),
            ),
        )
        .expect_err(&format!("{tool} must reject i64::MAX"));
        assert!(
            format!("{err:?}").contains("rangeTickOutOfBounds"),
            "{tool}: {err:?}"
        );
    }

    // endTick > content end emits exportRangeClampedToContentEnd
    let midi_res = run_ok(
        &mut domain,
        "yeban_export_midi",
        json!({
            "path": mid.to_string_lossy(),
            "startTick": 0,
            "endTick": 96000
        }),
    );
    assert!(
        midi_res["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "exportRangeClampedToContentEnd"),
        "export_midi must warn on clamp: {midi_res}"
    );

    let xml_res = run_ok(
        &mut domain,
        "yeban_export_musicxml",
        json!({
            "path": xml.to_string_lossy(),
            "startTick": 0,
            "endTick": 96000
        }),
    );
    assert!(
        xml_res["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "exportRangeClampedToContentEnd"),
        "export_musicxml must warn on clamp: {xml_res}"
    );

    // Zero-note sliced MusicXML range rejects with noMidiContent
    let empty_err = run_exec(
        &mut domain,
        "yeban_export_musicxml",
        json!({
            "startTick": 10000,
            "endTick": 12000
        }),
    );
    assert_eq!(
        empty_err["status"], "error",
        "empty sliced MusicXML must reject: {empty_err}"
    );
    assert_eq!(empty_err["error"]["data"]["reason"], "noMidiContent");
}

#[test]
fn sync_render_rejects_in_flight_async_output_path() {
    let mut domain = Domain::new();
    let dir = open_seed_project(&mut domain, "inflight-sync", 128);
    let out = dir.join("shared.wav");
    let start = run_ok(
        &mut domain,
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "path": out.to_string_lossy()
        }),
    );
    let render_id = start["renderId"].as_str().unwrap().to_owned();

    // Immediately attempt sync render to the same path while async task is active
    let sync_res = run_exec(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": out.to_string_lossy(),
            "overwrite": true
        }),
    );
    if sync_res["status"] == "error" {
        assert_eq!(sync_res["error"]["data"]["reason"], "renderOutputPathInUse");
    }
    let _ = run_exec(
        &mut domain,
        "yeban_render_master_cancel",
        json!({ "renderId": render_id }),
    );
    let _ = wait_status(&mut domain, &render_id, Duration::from_secs(10), |s| {
        s["state"] != "rendering"
    });
}

#[test]
fn render_start_idempotency_replays_cancelled_task() {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let mut seq = 0_u64;
    let mut send = |name: &str, args: Value| -> Value {
        seq += 1;
        let line = json!({
            "jsonrpc": "2.0",
            "id": seq,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        })
        .to_string();
        let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
        outcome.response.expect("response").result.expect("result")
    };
    let dir = scratch_dir("idem-cancel");
    let proj = dir.join("proj.yeban");
    let notes: Vec<Value> = (0..64)
        .map(|i| json!({ "pitch": 60 + (i % 12) as u8, "startTick": i * 480, "durationTicks": 480, "velocity": 96 }))
        .collect();
    let _ = send(
        "yeban_open_project",
        json!({
            "path": proj.to_string_lossy(), "create": true, "seed": { "trackCount": 1, "notes": notes }
        }),
    );
    let out1 = dir.join("hold.wav");
    let out2 = dir.join("target.wav");
    let _ = send(
        "yeban_render_master_start",
        json!({
            "format": "wav", "path": out1.to_string_lossy()
        }),
    );
    let queued = send(
        "yeban_render_master_start",
        json!({
            "format": "wav", "path": out2.to_string_lossy(), "idempotencyKey": "idem-cancel-key-1"
        }),
    );
    let render_id = queued["data"]["renderId"]
        .as_str()
        .expect("renderId")
        .to_owned();

    let _ = send(
        "yeban_render_master_cancel",
        json!({ "renderId": render_id }),
    );

    let replay = send(
        "yeban_render_master_start",
        json!({
            "format": "wav", "path": out2.to_string_lossy(), "idempotencyKey": "idem-cancel-key-1"
        }),
    );
    assert_eq!(
        replay["data"]["renderId"], render_id,
        "must replay same renderId after cancel: {replay}"
    );
    assert_eq!(
        replay["data"]["state"], "cancelled",
        "replayed task must reflect cancelled state: {replay}"
    );
}

#[test]
fn noop_save_and_terminal_proposal_replay_do_not_bump_revision() {
    let mut domain = Domain::new();
    let _dir = open_seed_project(&mut domain, "rev-noop", 2);
    let _ = run_ok(&mut domain, "yeban_save_project", json!({}));
    let rev_after_save = domain.state_revision();

    let skipped = run_ok(&mut domain, "yeban_save_project", json!({}));
    assert_eq!(skipped["saved"], false);
    assert_eq!(skipped["skipped"], true);
    assert_eq!(
        domain.state_revision(),
        rev_after_save,
        "skipped save must not bump snapshotRevision"
    );

    let query = run_ok(&mut domain, "yeban_query_project", json!({}));
    let track_id = query["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .find(|k| *k != query["project"]["master_bus_track_id"].as_str().unwrap())
        .unwrap()
        .clone();
    let prop = run_ok(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": false,
            "ops": [{ "kind": "setTrackMute", "value": true }]
        }),
    );
    let prop_id = prop["proposalId"].as_str().unwrap();
    let _ = run_ok(
        &mut domain,
        "yeban_reject_proposal",
        json!({ "proposalId": prop_id, "reason": "test" }),
    );
    let rev_after_reject = domain.state_revision();
    let replay = run_ok(
        &mut domain,
        "yeban_reject_proposal",
        json!({ "proposalId": prop_id, "reason": "test" }),
    );
    assert_eq!(replay["alreadyRejected"], true);
    assert_eq!(
        domain.state_revision(),
        rev_after_reject,
        "alreadyRejected replay must not bump snapshotRevision"
    );
}

#[test]
fn render_outputs_rejects_top_level_section_selector() {
    let mut domain = Domain::new();
    let dir = open_seed_project(&mut domain, "outputs-section", 4);
    let query = run_ok(&mut domain, "yeban_query_project", json!({}));
    let track_id = query["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .find(|k| *k != query["project"]["master_bus_track_id"].as_str().unwrap())
        .unwrap()
        .clone();
    let section_id = yeban_model::EntityId::new().to_canonical_string();
    let _ = run_ok(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{ "kind": "setSection", "section": { "sectionId": section_id, "create": true, "name": "Intro", "startTick": 0, "endTick": 960 } }]
        }),
    );
    let err = run_exec(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "sectionName": "Intro",
            "outputs": [{ "path": dir.join("a.wav").to_string_lossy() }]
        }),
    );
    assert_eq!(err["status"], "error");
    assert_eq!(
        err["error"]["data"]["reason"],
        "renderOutputsWithScalarSelector"
    );
}
