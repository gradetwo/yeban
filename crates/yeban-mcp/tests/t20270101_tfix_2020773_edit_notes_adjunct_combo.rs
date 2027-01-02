//! T-FIX-2020773: `yeban_edit_notes` placement adjunct combinations.
//!
//! - ISS-MYAHH0FK-7FA570: placement `move` + document-level op
//!   (`setLyrics`/`setSection`/`setTempo`/`setTitle`) must resolve the
//!   placement target from the top-level `trackId`/`placementId` instead of
//!   falling into the self-addressed zero-track shortcut.
//! - ISS-MYAHGZNA-2A0B0E: `sourceStart` adjunct + another op on the same
//!   placement (`loop`/`fade`/`offset`/`muted`) must apply both halves
//!   atomically instead of poisoning the internal remove+add with a stale
//!   `RemoveClipPlacement` payload.

use std::path::{Path, PathBuf};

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
        "yeban-tfix-2020773-{tag}-{}-{}",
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

fn open_project(dir: &Path) -> Domain {
    let mut domain = Domain::new();
    let path = dir.join("project.yeban");
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 1, "notes": [] }
        }),
    );
    assert_eq!(opened["created"], json!(true), "{opened}");
    domain
}

fn query_project(domain: &mut Domain, fields: &[&str], limit: u64) -> Value {
    run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": fields, "limit": limit }),
    )["project"]
        .clone()
}

fn first_content_track(domain: &mut Domain) -> String {
    let project = query_project(domain, &["tracks", "master_bus_track_id"], 200);
    let master = project["master_bus_track_id"].as_str().unwrap_or_default();
    project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .cloned()
        .expect("content track")
}

fn create_midi_clip(domain: &mut Domain, track_id: &str) -> (String, String) {
    let created = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "Adjunct Clip",
            "autoMerge": true,
            "ops": [{
                "kind": "addNotes",
                "notes": [{
                    "startTick": 0,
                    "pitch": 60,
                    "durationTicks": 240,
                    "velocity": 96
                }]
            }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let placement_id = created["placement"]["placementId"]
        .as_str()
        .expect("placementId")
        .to_owned();
    (clip_id, placement_id)
}

fn write_pcm16_mono_wav(path: &Path, sample_rate: u32, frames: u32) {
    let data_len = frames * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.resize(44 + data_len as usize, 0);
    std::fs::write(path, bytes).expect("write wav");
}

fn import_audio_placement(
    domain: &mut Domain,
    dir: &Path,
    track_id: &str,
    start_tick: u64,
) -> (String, String) {
    let wav = dir.join("tone.wav");
    if !wav.exists() {
        write_pcm16_mono_wav(&wav, 48_000, 24_000);
    }
    let imported = run_tool(
        domain,
        "yeban_import_audio",
        json!({
            "path": wav.to_string_lossy(),
            "name": "Tone",
            "license": "CC0-1.0",
            "trackId": track_id,
            "startTick": start_tick,
            "durationTicks": 480
        }),
    );
    let clip_id = imported["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let placement_id = imported["placement"]["placementId"]
        .as_str()
        .expect("placementId")
        .to_owned();
    (clip_id, placement_id)
}

fn placement<'a>(project: &'a Value, track_id: &str, placement_id: &str) -> &'a Value {
    let value = &project["tracks"][track_id]["clips"][placement_id];
    assert!(
        !value.is_null(),
        "placement {placement_id} missing: {project}"
    );
    value
}

#[test]
fn placement_move_with_document_level_ops_resolves_track_and_applies_atomically() {
    let dir = scratch_dir("doc-ops");
    let mut domain = open_project(&dir);
    let track_id = first_content_track(&mut domain);
    let (clip_id, placement_id) = create_midi_clip(&mut domain, &track_id);

    // Standalone paths keep working: empty-ops move and a document op alone.
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "move", "placementId": placement_id, "startTick": 480 }
        }),
    );
    let project = query_project(&mut domain, &["tracks", "title"], 500);
    assert_eq!(
        placement(&project, &track_id, &placement_id)["start_tick"],
        json!(480)
    );
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTitle", "title": "Standalone Title" }]
        }),
    );
    let project = query_project(&mut domain, &["title"], 500);
    assert_eq!(project["title"], json!("Standalone Title"));

    // `setTempo` + move: placement target resolved by placementId, no top-level ids.
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "setTempo", "bpm": 111.0 }],
            "placement": { "kind": "move", "placementId": placement_id, "startTick": 960 }
        }),
    );
    let project = query_project(&mut domain, &["tracks", "bpm"], 500);
    assert_eq!(project["bpm"], json!(111.0), "{project}");
    assert_eq!(
        placement(&project, &track_id, &placement_id)["start_tick"],
        json!(960)
    );

    // `setTitle` + move with explicit top-level trackId.
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "setTitle", "title": "Adjunct Title" }],
            "placement": { "kind": "move", "placementId": placement_id, "startTick": 1440 }
        }),
    );
    let project = query_project(&mut domain, &["tracks", "title"], 500);
    assert_eq!(project["title"], json!("Adjunct Title"));
    assert_eq!(
        placement(&project, &track_id, &placement_id)["start_tick"],
        json!(1440)
    );

    // `setLyrics` + move with explicit top-level clipId.
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "setLyrics", "lrcText": "[00:01.00]one" }],
            "placement": { "kind": "move", "placementId": placement_id, "startTick": 1920 }
        }),
    );
    let project = query_project(&mut domain, &["tracks", "lyrics"], 500);
    assert!(
        !project["lyrics"]
            .as_array()
            .expect("lyrics array")
            .is_empty()
    );
    assert_eq!(
        placement(&project, &track_id, &placement_id)["start_tick"],
        json!(1920)
    );

    // `setSection` + move.
    let section_id = yeban_model::EntityId::new().to_canonical_string();
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{
                "kind": "setSection",
                "section": {
                    "sectionId": section_id,
                    "create": true,
                    "name": "Adjunct Section",
                    "startTick": 0,
                    "endTick": 960
                }
            }],
            "placement": { "kind": "move", "placementId": placement_id, "startTick": 2400 }
        }),
    );
    let project = query_project(&mut domain, &["tracks", "sections"], 500);
    assert_eq!(
        project["sections"][&section_id]["name"],
        json!("Adjunct Section"),
        "{project}"
    );
    assert_eq!(
        placement(&project, &track_id, &placement_id)["start_tick"],
        json!(2400)
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn source_start_with_same_placement_ops_applies_and_undoes_atomically() {
    let dir = scratch_dir("source-start");
    let mut domain = open_project(&dir);
    let track_id = first_content_track(&mut domain);
    let (clip_id, placement_id) = import_audio_placement(&mut domain, &dir, &track_id, 0);

    // Standalone sourceStart works.
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "sourceStart", "placementId": placement_id, "sourceStartSamples": 60 }
        }),
    );
    let project = query_project(&mut domain, &["tracks"], 500);
    assert_eq!(
        placement(&project, &track_id, &placement_id)["source_start_samples"],
        json!(60)
    );
    run_tool(&mut domain, "yeban_undo", json!({}));
    let project = query_project(&mut domain, &["tracks"], 500);
    assert!(placement(&project, &track_id, &placement_id)["source_start_samples"].is_null());

    // Each same-placement op standalone works (baseline guard).
    let standalone_ops = [
        json!({ "kind": "setClipPlacementLoop", "trackId": track_id, "placementId": placement_id, "loopEnabled": true, "loopStartTick": 0, "loopEndTick": 240 }),
        json!({ "kind": "setClipPlacementFade", "trackId": track_id, "placementId": placement_id, "fadeInTicks": 48, "fadeOutTicks": 48 }),
        json!({ "kind": "setClipPlacementOffset", "trackId": track_id, "placementId": placement_id, "offsetSamples": 240 }),
        json!({ "kind": "setClipPlacementMuted", "trackId": track_id, "placementId": placement_id, "muted": true }),
    ];
    for op in &standalone_ops {
        run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({ "trackId": track_id, "clipId": clip_id, "autoMerge": true, "ops": [op.clone()] }),
        );
        run_tool(&mut domain, "yeban_undo", json!({}));
    }
    let project = query_project(&mut domain, &["tracks"], 500);
    let before = placement(&project, &track_id, &placement_id);
    assert!(before["source_start_samples"].is_null(), "{before}");
    assert_eq!(before["loop_config"]["enabled"], json!(false), "{before}");
    assert!(before["fade_in_ticks"].is_null(), "{before}");
    assert!(before["offset_samples"].is_null(), "{before}");
    assert_eq!(before["muted"], json!(false), "{before}");

    // Combined calls: sourceStart + each op on the same placement, with one-step undo/redo.
    let cases = [
        (
            120u64,
            json!({ "kind": "setClipPlacementLoop", "trackId": track_id, "placementId": placement_id, "loopEnabled": true, "loopStartTick": 0, "loopEndTick": 240 }),
            "loop",
        ),
        (
            240u64,
            json!({ "kind": "setClipPlacementFade", "trackId": track_id, "placementId": placement_id, "fadeInTicks": 48, "fadeOutTicks": 48 }),
            "fade",
        ),
        (
            360u64,
            json!({ "kind": "setClipPlacementOffset", "trackId": track_id, "placementId": placement_id, "offsetSamples": 240 }),
            "offset",
        ),
        (
            480u64,
            json!({ "kind": "setClipPlacementMuted", "trackId": track_id, "placementId": placement_id, "muted": true }),
            "muted",
        ),
    ];
    for (source_start, op, label) in &cases {
        let previous_source = query_project(&mut domain, &["tracks"], 500);
        let prev_start =
            placement(&previous_source, &track_id, &placement_id)["source_start_samples"].clone();
        let prev_op_snapshot = placement(&previous_source, &track_id, &placement_id)[match *label {
            "loop" => "loop_config",
            "fade" => "fade_in_ticks",
            "offset" => "offset_samples",
            "muted" => "muted",
            _ => unreachable!(),
        }]
        .clone();

        run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [op.clone()],
                "placement": {
                    "kind": "sourceStart",
                    "placementId": placement_id,
                    "sourceStartSamples": source_start
                }
            }),
        );
        let project = query_project(&mut domain, &["tracks"], 500);
        let applied = placement(&project, &track_id, &placement_id);
        assert_eq!(
            applied["source_start_samples"],
            json!(source_start),
            "{label}: {applied}"
        );
        match *label {
            "loop" => {
                assert_eq!(applied["loop_config"]["enabled"], json!(true), "{applied}");
                assert_eq!(applied["loop_config"]["end_tick"], json!(240), "{applied}");
            }
            "fade" => {
                assert_eq!(applied["fade_in_ticks"], json!(48), "{applied}");
                assert_eq!(applied["fade_out_ticks"], json!(48), "{applied}");
            }
            "offset" => assert_eq!(applied["offset_samples"], json!(240), "{applied}"),
            "muted" => assert_eq!(applied["muted"], json!(true), "{applied}"),
            _ => unreachable!(),
        }

        // One undo reverts both halves; one redo restores both.
        run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
        let project = query_project(&mut domain, &["tracks"], 500);
        let undone = placement(&project, &track_id, &placement_id);
        assert_eq!(
            undone["source_start_samples"], prev_start,
            "{label}: {undone}"
        );
        let undone_op = undone[match *label {
            "loop" => "loop_config",
            "fade" => "fade_in_ticks",
            "offset" => "offset_samples",
            "muted" => "muted",
            _ => unreachable!(),
        }]
        .clone();
        assert_eq!(undone_op, prev_op_snapshot, "{label}: {undone}");

        run_tool(&mut domain, "yeban_redo", json!({ "steps": 1 }));
        let project = query_project(&mut domain, &["tracks"], 500);
        let redone = placement(&project, &track_id, &placement_id);
        assert_eq!(
            redone["source_start_samples"],
            json!(source_start),
            "{label}: {redone}"
        );
    }

    let project = query_project(&mut domain, &["tracks"], 500);
    let final_state = placement(&project, &track_id, &placement_id);
    assert_eq!(
        final_state["source_start_samples"],
        json!(480),
        "{final_state}"
    );
    assert_eq!(
        final_state["loop_config"]["enabled"],
        json!(true),
        "{final_state}"
    );
    assert_eq!(final_state["fade_in_ticks"], json!(48), "{final_state}");
    assert_eq!(final_state["offset_samples"], json!(240), "{final_state}");
    assert_eq!(final_state["muted"], json!(true), "{final_state}");

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn source_start_neighboring_combinations_and_move_resize_with_loop_stay_green() {
    let dir = scratch_dir("neighbors");
    let mut domain = open_project(&dir);
    let track_id = first_content_track(&mut domain);
    let (clip_one, place_one) = import_audio_placement(&mut domain, &dir, &track_id, 0);
    let (_clip_two, place_two) = import_audio_placement(&mut domain, &dir, &track_id, 960);

    // sourceStart + clip rename (self-addressed clip op) on the same clip.
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_one,
            "autoMerge": true,
            "ops": [{ "kind": "setClipName", "clipId": clip_one, "name": "Renamed Tone" }],
            "placement": { "kind": "sourceStart", "placementId": place_one, "sourceStartSamples": 120 }
        }),
    );
    let project = query_project(&mut domain, &["tracks", "clip_pool"], 500);
    assert_eq!(
        placement(&project, &track_id, &place_one)["source_start_samples"],
        json!(120)
    );
    assert_eq!(
        project["clip_pool"][&clip_one]["name"],
        json!("Renamed Tone")
    );

    // sourceStart on placement one + loop op on another placement in the same call.
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_one,
            "autoMerge": true,
            "ops": [{
                "kind": "setClipPlacementLoop",
                "trackId": track_id,
                "placementId": place_two,
                "loopEnabled": true,
                "loopStartTick": 0,
                "loopEndTick": 200
            }],
            "placement": { "kind": "sourceStart", "placementId": place_one, "sourceStartSamples": 240 }
        }),
    );
    let project = query_project(&mut domain, &["tracks"], 500);
    assert_eq!(
        placement(&project, &track_id, &place_one)["source_start_samples"],
        json!(240)
    );
    assert_eq!(
        placement(&project, &track_id, &place_two)["loop_config"]["enabled"],
        json!(true)
    );

    // move adjunct + loop on the same placement.
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_one,
            "autoMerge": true,
            "ops": [{
                "kind": "setClipPlacementLoop",
                "trackId": track_id,
                "placementId": place_one,
                "loopEnabled": true,
                "loopStartTick": 0,
                "loopEndTick": 240
            }],
            "placement": { "kind": "move", "placementId": place_one, "startTick": 480 }
        }),
    );
    let project = query_project(&mut domain, &["tracks"], 500);
    assert_eq!(
        placement(&project, &track_id, &place_one)["start_tick"],
        json!(480)
    );
    assert_eq!(
        placement(&project, &track_id, &place_one)["loop_config"]["enabled"],
        json!(true)
    );

    // resize adjunct + loop on the same placement.
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_one,
            "autoMerge": true,
            "ops": [{
                "kind": "setClipPlacementLoop",
                "trackId": track_id,
                "placementId": place_one,
                "loopEnabled": true,
                "loopStartTick": 0,
                "loopEndTick": 300
            }],
            "placement": { "kind": "resize", "placementId": place_one, "durationTicks": 600 }
        }),
    );
    let project = query_project(&mut domain, &["tracks"], 500);
    assert_eq!(
        placement(&project, &track_id, &place_one)["duration_ticks"],
        json!(600)
    );
    assert_eq!(
        placement(&project, &track_id, &place_one)["loop_config"]["end_tick"],
        json!(300)
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
/// ISS-MYAR0YOB-7BA492 (T-FIX-2020816): a pending `sourceStart` proposal
/// must stay orthogonal to later mainline placement edits (move / resize /
/// offset / fade / muted): list_proposals reports no conflict, audition and
/// merge both succeed preserving both sides, and undo/redo of the merge only
/// rolls back the source-start field without clobbering mainline edits.
#[test]
fn source_start_proposal_merges_after_orthogonal_mainline_placement_edits() {
    for case in ["move", "resize", "offset", "fade", "muted"] {
        let dir = scratch_dir(&format!("source-start-orthogonal-{case}"));
        let mut domain = open_project(&dir);
        let track_id = first_content_track(&mut domain);
        let (clip_id, placement_id) = import_audio_placement(&mut domain, &dir, &track_id, 0);

        let proposed = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": false,
                "ops": [],
                "placement": {
                    "kind": "sourceStart",
                    "placementId": placement_id,
                    "sourceStartSamples": 120
                }
            }),
        );
        let proposal_id = proposed["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("{case}: proposalId missing: {proposed}"))
            .to_owned();

        let mainline_args = match case {
            "move" => json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "move", "placementId": placement_id, "startTick": 480 }
            }),
            "resize" => json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "resize", "placementId": placement_id, "durationTicks": 600 }
            }),
            "offset" => json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [{
                    "kind": "setClipPlacementOffset",
                    "trackId": track_id,
                    "placementId": placement_id,
                    "offsetSamples": 100
                }]
            }),
            "fade" => json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [{
                    "kind": "setClipPlacementFade",
                    "trackId": track_id,
                    "placementId": placement_id,
                    "fadeInTicks": 48,
                    "fadeOutTicks": 48
                }]
            }),
            "muted" => json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [{
                    "kind": "setClipPlacementMuted",
                    "trackId": track_id,
                    "placementId": placement_id,
                    "muted": true
                }]
            }),
            _ => unreachable!(),
        };
        run_tool(&mut domain, "yeban_edit_notes", mainline_args);

        let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
        let entry = listed["proposals"]
            .as_array()
            .expect("proposals array")
            .iter()
            .find(|entry| entry["proposalId"].as_str() == Some(proposal_id.as_str()))
            .unwrap_or_else(|| panic!("{case}: proposal missing: {listed}"));
        assert_eq!(
            entry["conflict"],
            json!(false),
            "{case}: orthogonal mainline edit must not conflict: {entry}"
        );

        if case == "move" {
            let audition = run_tool(
                &mut domain,
                "yeban_audition_proposal",
                json!({ "proposalId": proposal_id, "seconds": 0.1 }),
            );
            assert_eq!(audition["status"], Value::Null, "{audition}");
        }

        let merged = run_tool(
            &mut domain,
            "yeban_merge_proposal",
            json!({ "proposalId": proposal_id }),
        );
        assert_eq!(
            merged["merged"],
            json!(true),
            "{case}: merge must succeed: {merged}"
        );

        let assert_combined = |domain: &mut Domain, expect_source_start: Value| {
            let project = query_project(domain, &["tracks"], 500);
            let placement = placement(&project, &track_id, &placement_id);
            assert_eq!(
                placement["source_start_samples"], expect_source_start,
                "{case}: source start mismatch: {placement}"
            );
            match case {
                "move" => assert_eq!(placement["start_tick"], json!(480), "{placement}"),
                "resize" => assert_eq!(placement["duration_ticks"], json!(600), "{placement}"),
                "offset" => assert_eq!(placement["offset_samples"], json!(100), "{placement}"),
                "fade" => {
                    assert_eq!(placement["fade_in_ticks"], json!(48), "{placement}");
                    assert_eq!(placement["fade_out_ticks"], json!(48), "{placement}");
                }
                "muted" => assert_eq!(placement["muted"], json!(true), "{placement}"),
                _ => unreachable!(),
            }
        };
        assert_combined(&mut domain, json!(120));

        run_tool(&mut domain, "yeban_undo", json!({}));
        assert_combined(&mut domain, Value::Null);
        run_tool(&mut domain, "yeban_redo", json!({}));
        assert_combined(&mut domain, json!(120));

        let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
