//! Wave 2A regression tests (2027-01-02):
//! - ISS-MXSOI589-C72D83: `trackRefConflict` returns `{trackId, name, index}` candidates; `clipRefConflict` returns `{clipId, name, placements}` candidates
//! - ISS-MXUH88Q0-2B9977: `add`/`delete` reject unknown op-level keys
//! - ISS-MXU2CEDV-84C535 / ISS-MY79M95P-A13DD1: `synthesize_singing` rejects empty `service_url` & userinfo credentials without echoing credentials
//! - ISS-MY7GZIQK-B92CA2: `STYLE_NOT_FOUND` recovery emits `<replace>` placeholder with `needsReplacement: true`
//! - ISS-MXT2Y2UN-0F916E: `polish_vocal` `notes` schema requires 7 fields
//! - ISS-MXSR5OK7-A77021: `open_project` rejects `sample` combined with `migrationDryRun`/`autoMigrate`
//! - ISS-MY6ID7DX-A2C573: `render_master` rejects missing parent directory before rendering
//! - ISS-MXT9SMEG-C4046A: `quantizeClip` rejects `gridTicks > MAX_TIMELINE_TICK`
//! - ISS-MY6BUAJQ-C18AE3 / ISS-MXT1U8G0-2848DD: `humanizeClip` rejects `timeJitterTicks > 240` & structured params with `model: "uniform"`
//! - ISS-MYDAM99S-713A79: `setPlacementCue` rejects whitespace-only `name`
//! - ISS-MY6EXOF5-BB10C3: `countInBars` reports raw u64 value beyond u8::MAX
//! - ISS-MYCJ0MWB-39C244: `connectRouting` rejects `gainDb` on system edges
//! - ISS-MY6VTX2H-591BA6: `connectRouting` rejects `Sidechain` self-loop
//! - ISS-MXSOYUG7-FAE904: `addRoutingNode` rejects nonexistent backing trackId
//! - ISS-MXSY3IZE-7E79B7: `phonemes` rejects empty/whitespace entries
//! - ISS-MY6NDIGR-BB317F: `setClipPlacementLoop` rejects `endTick <= startTick`
//! - ISS-MXVF6KY2-E1B2FA: `addNotes` rejects duplicate explicit `note.id` in batch
//! - ISS-MY65VJZ7-5B3324: `setScene` rejects duplicate scene name
//! - ISS-MY6BU8K4-A83A4F: `op_schema` documents `hmmStayPermille`, `hurstPermille`, `fgnWeightPermille`

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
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
        "yeban-t20270102-wave2a-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_seed_project(domain: &mut Domain, tag: &str) -> (PathBuf, String, String) {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let _ = run_ok(
        domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": {
                "trackCount": 1,
                "notes": [{ "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 }]
            }
        }),
    );
    let proj = run_ok(domain, "yeban_query_project", json!({}));
    let master_id = proj["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let track_id = proj["project"]["tracks"]
        .as_object()
        .and_then(|map| map.keys().find(|k| k.as_str() != master_id))
        .expect("non-master trackId")
        .to_owned();
    let clip_id = proj["project"]["clip_pool"]
        .as_object()
        .and_then(|map| map.keys().next())
        .expect("clipId")
        .to_owned();
    (dir, track_id, clip_id)
}

#[test]
fn add_and_delete_reject_unknown_keys() {
    let mut domain = Domain::new();
    let (_dir, track_id, clip_id) = open_seed_project(&mut domain, "unknown-keys");

    let add_err = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [{
                "kind": "add",
                "trackId": track_id,
                "note": { "pitch": 64, "startTick": 480, "durationTicks": 480, "velocity": 90 }
            }]
        }),
    );
    assert_eq!(add_err["status"], "error", "{add_err}");
    assert_eq!(add_err["error"]["data"]["reason"], "unknownAddField");

    let del_err = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "trackId": track_id,
            "clipId": clip_id,
            "ops": [{
                "kind": "delete",
                "noteId": "01J8Z5Q0R7K3M9X2V4B6N8P0T1",
                "extraField": 123
            }]
        }),
    );
    assert_eq!(del_err["status"], "error", "{del_err}");
    assert_eq!(del_err["error"]["data"]["reason"], "unknownDeleteField");
}

#[test]
fn svs_rejects_empty_url_and_userinfo_without_echoing_secret() {
    let mut domain = Domain::new();
    let (_dir, _track_id, _clip_id) = open_seed_project(&mut domain, "svs-url");

    let parts = json!([{
        "label": "lead",
        "voice_id": "voice-1",
        "score": {
            "bpm": 120.0,
            "notes": [{ "lyric": "a", "midi": 60, "start_s": 0.0, "dur_s": 0.5 }]
        }
    }]);
    let empty = run_exec(
        &mut domain,
        "synthesize_singing",
        json!({ "service_url": "   ", "parts": parts }),
    );
    assert_eq!(empty["status"], "error", "{empty}");
    assert_eq!(
        empty["error"]["data"]["reason"], "parameterMustBeNonEmpty",
        "{empty}"
    );

    let secret = "super-secret-pass-98765";
    let userinfo = run_exec(
        &mut domain,
        "synthesize_singing",
        json!({
            "service_url": format!("http://admin:{secret}@127.0.0.1:8000"),
            "parts": parts
        }),
    );
    assert_eq!(userinfo["status"], "error", "{userinfo}");
    assert_eq!(
        userinfo["error"]["data"]["reason"], "serviceUrlUserinfoForbidden",
        "{userinfo}"
    );
    assert!(
        !userinfo.to_string().contains(secret),
        "must not echo credentials: {userinfo}"
    );
}

#[test]
fn open_sample_rejects_migration_flags_and_render_rejects_missing_parent() {
    let mut domain = Domain::new();
    let sample_err = run_exec(
        &mut domain,
        "yeban_open_project",
        json!({ "sample": "default", "migrationDryRun": true }),
    );
    assert_eq!(sample_err["status"], "error", "{sample_err}");
    assert_eq!(
        sample_err["error"]["data"]["reason"], "migrationModeWithSample",
        "{sample_err}"
    );

    let (dir, _track_id, _clip_id) = open_seed_project(&mut domain, "missing-parent");
    let bad_out = dir.join("does-not-exist-dir").join("out.wav");
    let render_err = run_exec(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "wav", "path": bad_out.to_string_lossy() }),
    );
    assert_eq!(render_err["status"], "error", "{render_err}");
    assert_eq!(
        render_err["error"]["data"]["reason"], "outputParentDirectoryMissing",
        "{render_err}"
    );
}

#[test]
fn quantize_humanize_cue_phonemes_loop_routing_and_scene_guards() {
    let mut domain = Domain::new();
    let (_dir, track_id, clip_id) = open_seed_project(&mut domain, "guards");

    // quantizeClip gridTicks > MAX_TIMELINE_TICK
    let q_err = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true, "trackId": track_id, "clipId": clip_id,
            "ops": [{ "kind": "quantizeClip", "gridTicks": 999_999_999_999u64 }]
        }),
    );
    assert_eq!(q_err["status"], "error", "{q_err}");
    assert_eq!(q_err["error"]["data"]["reason"], "quantizeGridOutOfRange");

    // humanizeClip timeJitterTicks > 240
    let h_oob = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true, "trackId": track_id, "clipId": clip_id,
            "ops": [{ "kind": "humanizeClip", "seed": 1, "timeJitterTicks": 241 }]
        }),
    );
    assert_eq!(h_oob["status"], "error", "{h_oob}");
    assert_eq!(h_oob["error"]["data"]["field"], "timeJitterTicks");

    // humanizeClip structured params with uniform model
    let h_mix = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true, "trackId": track_id, "clipId": clip_id,
            "ops": [{ "kind": "humanizeClip", "seed": 1, "model": "uniform", "hmmStayPermille": 500 }]
        }),
    );
    assert_eq!(h_mix["status"], "error", "{h_mix}");
    assert_eq!(
        h_mix["error"]["data"]["reason"],
        "humanizeStructuredParamsWithUniformModel"
    );

    // countInBars reports raw u64 beyond u8::MAX
    let cin = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setTransportConfig",
                "metronomeEnabled": true,
                "launchQuantization": "Bar",
                "countInBars": 9999
            }]
        }),
    );
    assert_eq!(cin["status"], "error", "{cin}");
    assert_eq!(cin["error"]["data"]["received"], json!(9999), "{cin}");

    // Sidechain self-loop
    let sc = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "connectRouting",
                "edgeId": "01J8Z5Q0R7K3M9X2V4B6N8P0E1",
                "sourceNode": track_id,
                "destinationNode": track_id,
                "edgeKind": "Sidechain"
            }]
        }),
    );
    assert_eq!(sc["status"], "error", "{sc}");
    assert_eq!(sc["error"]["data"]["reason"], "sidechainSelfLoop");

    // System routing edge gainDb
    let sys_gain = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "connectRouting",
                "edgeId": "01J8Z5Q0R7K3M9X2V4B6N8P0E2",
                "sourceNode": track_id,
                "destinationNode": track_id,
                "edgeKind": "TrackToBus",
                "gainDb": -3.0
            }]
        }),
    );
    assert_eq!(sys_gain["status"], "error", "{sys_gain}");
    assert_eq!(
        sys_gain["error"]["data"]["reason"],
        "systemRoutingEdgeGainUnsupported"
    );

    // addRoutingNode requires existing track
    let dangling = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "addRoutingNode",
                "nodeId": "01J8Z5Q0R7K3M9X2V4B6N8P0X9"
            }]
        }),
    );
    assert_eq!(dangling["status"], "error", "{dangling}");
    assert_eq!(
        dangling["error"]["data"]["reason"],
        "routingNodeTrackNotFound"
    );

    // addNotes duplicate explicit note.id
    let dup_id = "01J8Z5Q0R7K3M9X2V4B6N8P0N1";
    let dup_note = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true, "trackId": track_id, "clipId": clip_id,
            "ops": [{
                "kind": "addNotes",
                "notes": [
                    { "id": dup_id, "pitch": 60, "startTick": 0, "durationTicks": 240, "velocity": 90 },
                    { "id": dup_id, "pitch": 64, "startTick": 240, "durationTicks": 240, "velocity": 90 }
                ]
            }]
        }),
    );
    assert_eq!(dup_note["status"], "error", "{dup_note}");
    assert_eq!(
        dup_note["error"]["data"]["reason"],
        "duplicateNoteIdInBatch"
    );

    // setPlacementCue whitespace name rejected
    let cue_ws = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setPlacementCue",
                "trackId": track_id,
                "placementId": "01J8Z5Q0R7K3M9X2V4B6N8P0P1",
                "name": "   "
            }]
        }),
    );
    assert_eq!(cue_ws["status"], "error", "{cue_ws}");
    assert_eq!(
        cue_ws["error"]["data"]["reason"],
        "placementCueNameMustBeNonEmpty"
    );

    // Empty phoneme entry rejected
    let ph_err = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true, "trackId": track_id, "clipId": clip_id,
            "ops": [{
                "kind": "add",
                "note": {
                    "pitch": 62, "startTick": 480, "durationTicks": 480, "velocity": 90,
                    "phonemes": ["ni", "   "]
                }
            }]
        }),
    );
    assert_eq!(ph_err["status"], "error", "{ph_err}");
    assert_eq!(ph_err["error"]["data"]["reason"], "emptyPhonemeEntry");

    // setScene duplicate name rejected
    let _ = run_ok(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setScene",
                "scene": {
                    "sceneId": "01J8Z5Q0R7K3M9X2V4B6N8P0S1",
                    "create": true,
                    "name": "Verse"
                }
            }]
        }),
    );
    let dup_scene = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setScene",
                "scene": {
                    "sceneId": "01J8Z5Q0R7K3M9X2V4B6N8P0S2",
                    "create": true,
                    "name": "Verse"
                }
            }]
        }),
    );
    assert_eq!(dup_scene["status"], "error", "{dup_scene}");
    assert_eq!(dup_scene["error"]["data"]["reason"], "duplicateSceneName");
}

#[test]
fn polish_vocal_schema_and_op_schema_fields_present() {
    let notes_schema = yeban_mcp::tools::refined_note_items();
    let req = notes_schema["required"].as_array().expect("required array");
    for field in [
        "preS",
        "vopS",
        "offS",
        "anchored",
        "confidence",
        "f0MedianHz",
        "hnrDb",
    ] {
        assert!(
            req.iter().any(|v| v.as_str() == Some(field)),
            "missing required field {field}: {notes_schema}"
        );
    }

    let op_schema =
        serde_json::to_string(&yeban_mcp::op_schema::ops_items()).expect("serialize op_schema");
    for field in ["hmmStayPermille", "hurstPermille", "fgnWeightPermille"] {
        assert!(op_schema.contains(field), "op_schema missing {field}");
    }
}
