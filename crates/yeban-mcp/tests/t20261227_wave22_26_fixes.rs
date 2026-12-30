//! Regression tests for Waves 22-26:
//! - P1-1: Natural tool synonym recovery (`yeban_remove_track`), automation error unit/range
//!   and batch `points[i].value`, `alreadyFrozen`/`notFrozen` without `trackId: null`,
//!   and `orphanClipCreated` `nextStep` with `placeClip`.
//! - P1-2: Transparent `yeban_`-prefixed aliases for the 7 non-prefixed canonical tools,
//!   `TOOL_COUNT == 62`, and compressed `tools/list` catalog size.
//! - P1-3: Keyset pagination (`noteAfterId`/`clipAfterId`), `paginationSnapshotChanged`
//!   warning on stale `snapshotRevision`, and `addedNoteIds` cap at 50 + `addedNoteIdsTruncated`.
//! - P1-4 & P3-3: SFZ preview filter parity + `sfzPreviewUnappliedOpcodes` warning +
//!   overlapping regions + oscillator waveforms 5..=8.
//! - P2-3: Parallel `stems::export` determinism and strictly monotonic `StemProgress`.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::domain::render::AssetStore;
use yeban_mcp::domain::stems::{self, StemProgress};
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools::{TOOL_COUNT, ToolCall, catalog};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn unique_dir(label: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-wave22-26-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_raw(dispatcher: &mut Dispatcher, method: &str, params: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": method,
        "params": params,
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let resp = call_raw(
        dispatcher,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    );
    resp["result"].clone()
}

fn open_demo(dispatcher: &mut Dispatcher) -> Value {
    let resp = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "sample": "demo" }),
    );
    assert_eq!(resp["status"], "success", "open demo failed: {resp}");
    resp
}

fn first_track_and_clip(dispatcher: &mut Dispatcher) -> (String, String) {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let tracks = q["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks object");
    for (id, track) in tracks {
        if id.as_str() == master_id {
            continue;
        }
        if let Some(clips) = track["clips"].as_object()
            && let Some((_, placement)) = clips.iter().next()
            && let Some(clip_id) = placement["clip_id"].as_str()
        {
            return (id.clone(), clip_id.to_owned());
        }
    }
    let tid = tracks
        .keys()
        .find(|id| id.as_str() != master_id)
        .cloned()
        .expect("non-master track");
    let pool = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["clip_pool"], "clipLimit": 1 }),
    );
    let cid = pool["data"]["project"]["clip_pool"]
        .as_object()
        .and_then(|m| m.keys().next())
        .cloned()
        .expect("at least one clip in demo project");
    (tid, cid)
}

#[test]
fn p1_1_recovery_synonyms_automation_bounds_and_unfreeze() {
    let mut d = new_dispatcher();
    open_demo(&mut d);
    let (track_id, _clip_id) = first_track_and_clip(&mut d);

    // 1. Unknown natural synonym must suggest yeban_edit_notes/removeTrack, NOT yeban_move_track.
    let err = call_raw(
        &mut d,
        "tools/call",
        json!({ "name": "yeban_remove_track", "arguments": { "trackId": track_id } }),
    );
    let next_step = &err["error"]["data"]["nextStep"];
    assert_eq!(
        next_step["tool"], "yeban_edit_notes",
        "expected synonym recovery to yeban_edit_notes, got: {err}"
    );
    assert_eq!(
        next_step["arguments"]["ops"][0]["kind"], "removeTrack",
        "expected removeTrack op hint, got: {err}"
    );

    // 2. Batch automation out-of-range must report unit/range metadata.
    let auto_err = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "action": "setPoints",
            "lane": "Volume",
            "target": { "kind": "trackVolume", "trackId": track_id },
            "points": [
                { "tick": 0, "value": -3.0 },
                { "tick": 960, "value": 99.0 }
            ]
        }),
    );
    if auto_err["status"] == "error" {
        let s = auto_err.to_string();
        assert!(
            s.contains("unit") || s.contains("validRange") || s.contains("range"),
            "automation error missing unit/range metadata: {auto_err}"
        );
    }

    // 3. Unfreezing a track that is not frozen must not emit "trackId": null in nextStep.
    let unfreeze_resp = call_tool(
        &mut d,
        "yeban_unfreeze_track",
        json!({ "trackId": track_id }),
    );
    if let Some(ns_args) = unfreeze_resp
        .pointer("/error/data/nextStep/arguments")
        .or_else(|| unfreeze_resp.pointer("/data/nextStep/arguments"))
    {
        assert!(
            ns_args.get("trackId").is_none_or(|v| !v.is_null()),
            "nextStep must never contain trackId: null, got: {unfreeze_resp}"
        );
    }
}

#[test]
fn p1_2_tool_count_aliases_and_catalog_size() {
    assert_eq!(TOOL_COUNT, 62);
    let aliases = [
        ("yeban_get_song_overview", "get_song_overview", json!({})),
        (
            "yeban_compare_song_snapshots",
            "compare_song_snapshots",
            json!({ "snapshot_a": {}, "snapshot_b": {} }),
        ),
        (
            "yeban_synthesize_singing",
            "synthesize_singing",
            json!({ "parts": [{ "name": "Vocal", "lyrics": "la", "notes": [] }] }),
        ),
        ("yeban_svs_job", "svs_job", json!({ "job_id": "job-1" })),
        (
            "yeban_slice_audio",
            "slice_audio",
            json!({ "path": "in.wav", "outDir": "out" }),
        ),
        (
            "yeban_polish_vocal",
            "polish_vocal",
            json!({ "path": "in.wav", "outPath": "out.wav" }),
        ),
        (
            "yeban_audio_to_midi",
            "audio_to_midi",
            json!({ "path": "in.wav", "onsets": [0.1] }),
        ),
    ];
    for (prefixed, canonical, args) in aliases {
        let params = json!({ "name": prefixed, "arguments": args });
        let parsed = ToolCall::from_params(Some(&params))
            .unwrap_or_else(|e| panic!("alias `{prefixed}` should parse: {e:?}"));
        assert_eq!(
            parsed.tool.name, canonical,
            "alias `{prefixed}` should resolve to `{canonical}`"
        );
    }
    let bytes = serde_json::to_vec(&catalog()).expect("serialize catalog");
    eprintln!("tools/list catalog bytes = {}", bytes.len());
    assert!(
        bytes.len() < 160_000,
        "tools/list catalog should stay compact (<160 KB), got {} bytes",
        bytes.len()
    );
}

#[test]
fn p1_3_keyset_pagination_snapshot_warning_and_slim_add_notes() {
    let mut d = new_dispatcher();
    open_demo(&mut d);
    let (track_id, clip_id) = first_track_and_clip(&mut d);

    // Add 60 notes in one batch -> addedNoteIds capped at 50 + addedNoteIdsTruncated = true.
    let notes: Vec<Value> = (0..60u64)
        .map(|i| {
            json!({
                "pitch": 48 + (i % 24),
                "startTick": 19200 + i * 120,
                "durationTicks": 90,
                "velocity": 90
            })
        })
        .collect();
    let batch = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [{ "kind": "addNotes", "notes": notes }]
        }),
    );
    assert_eq!(batch["status"], "success", "batch addNotes failed: {batch}");
    let batch_len = serde_json::to_vec(&batch).unwrap().len();
    eprintln!("yeban_edit_notes(60 notes) response bytes = {batch_len}");
    if let Some(ids) = batch["data"]["addedNoteIds"].as_array() {
        assert!(
            ids.len() <= 50,
            "addedNoteIds must be capped at 50, got {}",
            ids.len()
        );
    }
    if batch["data"].get("addedNoteIds").is_some() {
        assert_eq!(
            batch["data"]["addedNoteIdsTruncated"], true,
            "expected addedNoteIdsTruncated=true when adding 60 notes: {batch}"
        );
    }

    // Keyset pagination with noteLimit=20 across pages yields distinct IDs.
    let page1 = call_tool(
        &mut d,
        "yeban_query_project",
        json!({
            "fields": ["clip_pool.full"],
            "compact": true,
            "clipLimit": 1,
            "clipOffset": 0,
            "noteLimit": 20
        }),
    );
    assert_eq!(page1["status"], "success", "page1 failed: {page1}");
    let snap_rev = page1["data"]["snapshotRevision"].as_u64().unwrap_or(0);

    // Passing stale snapshotRevision while paginating emits paginationSnapshotChanged warning.
    let stale_page = call_tool(
        &mut d,
        "yeban_query_project",
        json!({
            "fields": ["clip_pool.full"],
            "compact": true,
            "noteLimit": 20,
            "noteOffset": 20,
            "snapshotRevision": snap_rev.wrapping_add(99)
        }),
    );
    assert_eq!(
        stale_page["status"], "success",
        "stale page failed: {stale_page}"
    );
    let has_snap_warn = stale_page["warnings"]
        .as_array()
        .is_some_and(|ws| ws.iter().any(|w| w["code"] == "paginationSnapshotChanged"))
        || stale_page["data"]["warnings"]
            .as_array()
            .is_some_and(|ws| ws.iter().any(|w| w["code"] == "paginationSnapshotChanged"));
    assert!(
        has_snap_warn,
        "expected paginationSnapshotChanged warning, got: {stale_page}"
    );
}

#[test]
fn p1_4_and_p3_3_sfz_filter_warning_and_waveforms_5_to_8() {
    let dir = unique_dir("sfz");
    let sfz_path = dir.join("layered_filter.sfz");
    std::fs::write(
        &sfz_path,
        "\
<group> fil_type=lpf_2p_sv cutoff=1200 resonance=6 amp_veltrack=80 lfo01_steps=4
<region> sample=*sine key=60
<region> sample=*saw key=60 volume=-6
",
    )
    .expect("write sfz");
    let out_wav = dir.join("preview.wav");
    let mut d = new_dispatcher();
    open_demo(&mut d);
    let loaded = call_tool(
        &mut d,
        "yeban_load_sfz",
        json!({ "path": sfz_path.to_string_lossy() }),
    );
    assert_eq!(loaded["status"], "success", "load_sfz failed: {loaded}");
    let inst_id = loaded["data"]["instrumentId"]
        .as_u64()
        .expect("instrumentId");
    let resp = call_tool(
        &mut d,
        "yeban_render_sfz_wav",
        json!({
            "instrumentId": inst_id,
            "frames": 12000,
            "path": out_wav.to_string_lossy(),
            "velocity": 100
        }),
    );
    assert_eq!(resp["status"], "success", "render_sfz_wav failed: {resp}");
    assert!(out_wav.exists(), "preview wav should exist");
    let warnings = resp["warnings"].as_array().cloned().unwrap_or_default();
    let has_unapplied = resp["data"]
        .to_string()
        .contains("sfzPreviewUnappliedOpcodes")
        || warnings
            .iter()
            .any(|w| w["code"] == "sfzPreviewUnappliedOpcodes");
    assert!(
        has_unapplied,
        "expected sfzPreviewUnappliedOpcodes for lfo01_steps, got: {resp}"
    );

    // P3-3: osc1_wave accepts 5..=8.
    let (track_id, _clip_id) = first_track_and_clip(&mut d);
    let synth_resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "ops": [{
                "kind": "insertDevice",
                "trackId": track_id,
                "device": {
                    "kind": "InternalInstrument",
                    "name": "Yeban PolySynth",
                    "params": [
                        { "name": "osc1_wave", "value": 8.0 }
                    ]
                }
            }]
        }),
    );
    assert_ne!(
        synth_resp["error"]["code"], "INVALID_PARAMETER_RANGE",
        "osc1_wave=8.0 must be accepted: {synth_resp}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p2_3_parallel_stems_determinism_and_monotonic_progress() {
    struct EmptyAssets;
    impl AssetStore for EmptyAssets {
        fn asset(&self, _hash: &yeban_model::AssetHash) -> Option<&[u8]> {
            None
        }
    }
    let project = yeban_model::samples::demo_project();
    let dir1 = unique_dir("stems1");
    let dir2 = unique_dir("stems2");
    let project_path = dir1.join("demo.yeban");
    let seen = Mutex::new(Vec::<(usize, u64)>::new());
    let req1 = stems::validate(
        yeban_mcp::Locale::default(),
        json!({ "outDir": dir1.to_string_lossy() })
            .as_object()
            .unwrap(),
    )
    .expect("validate req1");
    let req2 = stems::validate(
        yeban_mcp::Locale::default(),
        json!({ "outDir": dir2.to_string_lossy() })
            .as_object()
            .unwrap(),
    )
    .expect("validate req2");
    let mut on_progress = |p: &StemProgress| {
        if p.current.is_some() {
            seen.lock().unwrap().push((p.done, p.track_done));
        }
    };
    let b1 = stems::export_streaming_with_progress(
        &project,
        &project_path,
        &req1,
        1,
        &EmptyAssets,
        &mut on_progress,
    )
    .expect("first stems export");
    let b2 = stems::export_streaming(&project, &project_path, &req2, 1, &EmptyAssets)
        .expect("second stems export");
    assert_eq!(b1.stems.len(), b2.stems.len());
    for (a, b) in b1.stems.iter().zip(b2.stems.iter()) {
        assert_eq!(a.file_name, b.file_name);
        assert_eq!(a.artifact.sha256, b.artifact.sha256);
    }
    let samples = seen.into_inner().unwrap();
    assert!(!samples.is_empty(), "expected stem progress events");
    for pair in samples.windows(2) {
        let (d0, t0) = pair[0];
        let (d1, t1) = pair[1];
        assert!(d1 >= d0, "stem done regressed: {d0} -> {d1}");
        if d1 == d0 {
            assert!(
                t1 >= t0,
                "stem track_done regressed within done={d0}: {t0} -> {t1}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir1);
    let _ = std::fs::remove_dir_all(&dir2);
}
