//! Regression tests for Wave 9 Tier-A validation & hygiene fixes (2027-01-02).

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::macros::{self, MAX_MACRO_DEPTH};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{AutomationTarget, EntityId, MacroMapping, MacroParameter};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_exec(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270102-wave9-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_seed_project(domain: &mut Domain, tag: &str) -> (PathBuf, String, String, String) {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let opened = run_exec(
        domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": {
                "trackCount": 2,
                "notes": [{ "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 }]
            }
        }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    let project = domain.active_project().expect("active project");
    let master = project.master_bus_track_id;
    let ids: Vec<String> = project
        .tracks
        .keys()
        .copied()
        .filter(|id| *id != master)
        .map(|id| id.to_canonical_string())
        .collect();
    let clip_id = project
        .clip_pool
        .keys()
        .next()
        .expect("clip id")
        .to_canonical_string();
    (dir, master.to_canonical_string(), ids[0].clone(), clip_id)
}

#[test]
fn svs_job_rejects_master_bus_track_upfront_on_dry_run() {
    let mut domain = Domain::new();
    let (dir, master_str, _track, _clip) = open_seed_project(&mut domain, "svs-master");
    let res = run_exec(
        &mut domain,
        "svs_job",
        json!({
            "job_id": "job-1",
            "want": "audio",
            "part": "lead",
            "take": 0,
            "trackId": master_str,
            "license": "CC0-1.0",
            "dryRun": true
        }),
    );
    assert_eq!(res["status"], "error", "{res}");
    assert_eq!(
        res["error"]["data"]["reason"], "masterBusTrackCannotReceiveClips",
        "{res}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn generate_drum_pattern_rejects_audio_track() {
    let mut domain = Domain::new();
    let (dir, _master, midi_str, _clip) = open_seed_project(&mut domain, "drum-audio");
    let audio_id = EntityId::new().to_canonical_string();
    let added = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": midi_str,
            "autoMerge": true,
            "ops": [{
                "kind": "addTrack",
                "trackId": audio_id,
                "name": "Audio Lane",
                "trackKind": "Audio"
            }]
        }),
    );
    assert_eq!(added["status"], "success", "{added}");
    let res = run_exec(
        &mut domain,
        "yeban_generate_drum_pattern",
        json!({
            "style": "boombap",
            "trackId": audio_id,
            "dryRun": true
        }),
    );
    assert_eq!(res["status"], "error", "{res}");
    assert_eq!(
        res["error"]["data"]["reason"], "drumPatternRequiresMidiTrack",
        "{res}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn set_macro_rejects_extreme_depth_and_multihop_cycles() {
    let mut domain = Domain::new();
    let (dir, _master, track_a_str, _clip) = open_seed_project(&mut domain, "macro-cycle");
    let track_a: EntityId = track_a_str.parse().expect("track a");
    let mut project = domain.active_project().expect("active").clone();
    let track_b = project
        .tracks
        .keys()
        .copied()
        .find(|id| *id != project.master_bus_track_id && *id != track_a)
        .expect("track b");
    // Ensure both tracks have at least one macro, and B[0] -> A[0].
    for tid in [track_a, track_b] {
        let t = project.tracks.get_mut(&tid).expect("track");
        if t.macros.is_empty() {
            t.macros.push(MacroParameter {
                name: "M0".to_owned(),
                value: 0.0,
                mappings: Vec::new(),
            });
        }
    }
    project.tracks.get_mut(&track_b).expect("b").macros[0]
        .mappings
        .push(MacroMapping {
            target: AutomationTarget::Macro {
                track_id: track_a,
                macro_index: 0,
            },
            depth: 0.5,
        });

    let huge = macros::plan_set_macro_mappings(
        &project,
        &track_a,
        0,
        vec![MacroMapping {
            target: AutomationTarget::TrackVolume { track_id: track_a },
            depth: MAX_MACRO_DEPTH + 1.0,
        }],
    );
    assert!(huge.is_err(), "depth beyond MAX_MACRO_DEPTH must reject");

    let cycle = macros::plan_set_macro_mappings(
        &project,
        &track_a,
        0,
        vec![MacroMapping {
            target: AutomationTarget::Macro {
                track_id: track_b,
                macro_index: 0,
            },
            depth: 0.5,
        }],
    );
    let err = cycle.expect_err("2-hop cycle A->B->A must reject");
    let err_text = format!("{err:?}");
    assert!(
        err_text.contains("cycle"),
        "expected cycle message, got: {err_text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn edit_automation_rejects_baked_only_conv_ir_write() {
    let mut domain = Domain::new();
    let (dir, _master, track_str, _clip) = open_seed_project(&mut domain, "baked-conv");
    let added = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_str,
            "autoMerge": true,
            "ops": [{
                "kind": "insertDevice",
                "trackId": track_str,
                "device": {
                    "name": "Verb",
                    "kind": "InternalEffect",
                    "bypassed": false,
                    "params": [
                        { "name": "conv_ir_decay_s", "value": 1.5 },
                        { "name": "conv_ir_gain_db", "value": 0.0 }
                    ]
                }
            }]
        }),
    );
    assert_eq!(added["status"], "success", "{added}");

    let rejected = run_exec(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_str,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "paramName": "conv_ir_decay_s",
            "point": { "tick": 0, "value": 2.0 }
        }),
    );
    assert_eq!(rejected["status"], "error", "{rejected}");
    assert_eq!(
        rejected["error"]["data"]["reason"], "bakedOnlyDeviceParam",
        "{rejected}"
    );

    let read_only = run_exec(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_str,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "paramName": "conv_ir_decay_s"
        }),
    );
    assert_eq!(read_only["status"], "success", "{read_only}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn duplicate_write_target_warns_for_move_and_velocity_on_same_note() {
    let mut domain = Domain::new();
    let (dir, _master, track_str, clip_str) = open_seed_project(&mut domain, "dup-move-vel");
    let project = domain.active_project().expect("active");
    let clip_id: EntityId = clip_str.parse().expect("clip id");
    let note_id = project
        .clip_pool
        .get(&clip_id)
        .and_then(|c| c.content.notes())
        .and_then(|n| n.keys().next().copied())
        .expect("note id")
        .to_canonical_string();

    let res = run_exec(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_str,
            "clipId": clip_str,
            "dryRun": true,
            "ops": [
                { "kind": "move", "noteId": note_id, "deltaTick": 120, "deltaPitch": 2 },
                { "kind": "move", "noteId": note_id, "deltaTick": 240, "deltaPitch": 4 },
                { "kind": "velocity", "noteId": note_id, "velocity": 80 },
                { "kind": "velocity", "noteId": note_id, "velocity": 110 }
            ]
        }),
    );
    assert_eq!(res["status"], "success", "{res}");
    let warnings = res["data"]["warnings"].as_array().expect("warnings array");
    let dup_kinds: Vec<&str> = warnings
        .iter()
        .filter(|w| w["code"] == "duplicateOperationTarget")
        .filter_map(|w| w["kind"].as_str())
        .collect();
    assert!(
        dup_kinds.contains(&"move") && dup_kinds.contains(&"velocity"),
        "expected duplicate move & velocity warnings, got: {warnings:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
