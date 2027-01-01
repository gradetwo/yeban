//! Batch regression tests for 2027-01-01 ROI report clusters:
//! - deleteRange MIDI split/trim content shifting (ISS-MYCBB42G-B2AB2B)
//! - genre_recipe commit model + dryRun + companion field rejection
//! - move_track batch no-op disclosure and net-zero rejection
//! - duplicateTrack cue drop disclosure and orphanClipCreated false positive
//! - pending setPlacementCue merge uniqueness conflict (ISS-MYCBZH3U-57709B)
//! - query_project scenes / tempo_map / time_signature_map pagination

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain, view};
use yeban_mcp::tools::ToolCall;
use yeban_model::ids::deterministic_id;
use yeban_model::{EntityId, SceneV3, TimeSignature, YebanProjectV1};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let debug_args = args.clone();
    let value = run_result(domain, name, args);
    assert_eq!(
        value["status"],
        json!("success"),
        "{name} {debug_args} failed: {value}"
    );
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-roi-{tag}-{}-{}",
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

fn open_fixture(domain: &mut Domain, tag: &str, tracks: usize) -> PathBuf {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    run_tool(
        domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "bpm": 120,
            "seed": { "trackCount": tracks }
        }),
    );
    path
}

fn non_master_tracks(domain: &mut Domain) -> Vec<String> {
    let data = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = data["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id");
    let mut ids: Vec<String> = data["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    ids.sort();
    ids
}

fn json_has_code(value: &Value, code: &str) -> bool {
    match value {
        Value::Object(map) => {
            map.get("code").and_then(Value::as_str) == Some(code)
                || map.values().any(|v| json_has_code(v, code))
        }
        Value::Array(items) => items.iter().any(|v| json_has_code(v, code)),
        _ => false,
    }
}

fn clip_notes(data: &Value, clip_id: &str) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let notes = &data["project"]["clip_pool"][clip_id]["content"]["Midi"]["notes"];
    if let Some(notes) = notes.as_object() {
        for note in notes.values() {
            if let (Some(tick), Some(pitch)) = (note["start_tick"].as_u64(), note["pitch"].as_u64())
            {
                out.push((tick, pitch));
            }
        }
    }
    out.sort_unstable();
    out
}

#[test]
fn delete_range_midi_split_and_trim_keep_surviving_note_content() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "delete-range-midi", 2);
    let tracks = non_master_tracks(&mut domain);
    let (track_a, track_b) = (tracks[0].clone(), tracks[1].clone());

    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_a,
            "create": true,
            "clipName": "SplitClip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 240, "velocity": 100 } },
                { "kind": "add", "note": { "pitch": 62, "startTick": 480, "durationTicks": 240, "velocity": 100 } },
                { "kind": "add", "note": { "pitch": 64, "startTick": 960, "durationTicks": 240, "velocity": 100 } },
                { "kind": "add", "note": { "pitch": 65, "startTick": 1440, "durationTicks": 240, "velocity": 100 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    let source_clip = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let queried = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let original_placement = queried["project"]["tracks"][&track_a]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find(|(_, placement)| placement["clip_id"] == source_clip.as_str())
        .map(|(id, _)| id.clone())
        .expect("source placement");

    let deleted = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "deleteRange", "startTick": 480, "endTick": 960, "trackIds": [track_a] }]
        }),
    );
    assert_eq!(deleted["projectUnchanged"], json!(false), "{deleted}");

    let after = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "clip_pool.full"], "limit": 100, "noteLimit": 100 }),
    );
    let placements = after["project"]["tracks"][&track_a]["clips"]
        .as_object()
        .expect("placements");
    let left = &placements[&original_placement];
    assert_eq!(left["start_tick"], json!(0));
    assert_eq!(left["duration_ticks"], json!(480));
    let expected_tail = vec![(0, 64), (480, 65)];
    let right = placements
        .iter()
        .filter(|(id, placement)| {
            *id != &original_placement && placement["start_tick"] == json!(480)
        })
        .map(|(_, placement)| placement)
        .find(|placement| {
            placement["clip_id"]
                .as_str()
                .is_some_and(|clip_id| clip_notes(&after, clip_id) == expected_tail)
        })
        .unwrap_or_else(|| panic!("right split placement missing: {placements:?}"));
    assert_eq!(
        right["duration_ticks"],
        json!(960),
        "placements={placements:?}"
    );
    let right_clip = right["clip_id"].as_str().expect("right clip id");
    assert_ne!(
        right_clip, source_clip,
        "right split must get a shifted clip copy"
    );
    assert_eq!(
        clip_notes(&after, right_clip),
        expected_tail,
        "right split must keep only the surviving tail notes shifted by the removed span"
    );

    // Cross-right trim: placement starts inside the deleted range and extends past it.
    let created_b = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_b,
            "create": true,
            "clipName": "CrossClip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 67, "startTick": 0, "durationTicks": 240, "velocity": 100 } },
                { "kind": "add", "note": { "pitch": 69, "startTick": 480, "durationTicks": 240, "velocity": 100 } },
                { "kind": "add", "note": { "pitch": 71, "startTick": 960, "durationTicks": 240, "velocity": 100 } },
                { "kind": "add", "note": { "pitch": 72, "startTick": 1440, "durationTicks": 240, "velocity": 100 } }
            ],
            "placement": { "kind": "add", "startTick": 1680, "durationTicks": 1920 }
        }),
    );
    let cross_clip = created_b["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "deleteRange", "startTick": 1680, "endTick": 2160, "trackIds": [track_b] }]
        }),
    );
    let after_cross = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "clip_pool.full"], "limit": 100, "noteLimit": 100 }),
    );
    let trimmed = after_cross["project"]["tracks"][&track_b]["clips"]
        .as_object()
        .expect("cross clips")
        .values()
        .find(|placement| {
            placement["duration_ticks"] == json!(1440) && placement["start_tick"] == json!(1680)
        })
        .unwrap_or_else(|| {
            panic!(
                "cross-right placement missing: {}",
                after_cross["project"]["tracks"][&track_b]["clips"]
            )
        });
    let trimmed_clip = trimmed["clip_id"].as_str().expect("trimmed clip id");
    assert_ne!(trimmed_clip, cross_clip);
    assert_eq!(
        clip_notes(&after_cross, trimmed_clip),
        vec![(0, 69), (480, 71), (960, 72)],
        "cross-right MIDI trim must shift surviving content by the removed prefix"
    );
}

#[test]
fn genre_recipe_apply_is_committed_undoable_and_dry_run_is_read_only() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "genre-recipe", 1);
    let tracks = non_master_tracks(&mut domain);
    let track = tracks[0].clone();
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTrackName", "trackId": track, "name": "BeforeRecipe" }]
        }),
    );
    let before = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["bpm", "tracks"], "limit": 100 }),
    );
    let before_commits = before["historyCommits"].as_u64().expect("historyCommits");
    let before_tracks = before["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .len();

    let dry = run_tool(
        &mut domain,
        "yeban_genre_recipe",
        json!({ "action": "apply", "recipeId": "dubstep", "dryRun": true }),
    );
    assert_eq!(dry["applied"], json!(false), "{dry}");
    assert_eq!(dry["dryRun"], json!(true), "{dry}");
    assert_eq!(dry["wouldChangeState"], json!(true), "{dry}");
    let after_dry = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["bpm", "tracks"], "limit": 100 }),
    );
    assert_eq!(
        after_dry["project"]["bpm"], before["project"]["bpm"],
        "dryRun must not mutate bpm"
    );
    assert_eq!(
        after_dry["project"]["tracks"].as_object().unwrap().len(),
        before_tracks
    );
    assert_eq!(after_dry["historyCommits"].as_u64(), Some(before_commits));

    let applied = run_tool(
        &mut domain,
        "yeban_genre_recipe",
        json!({ "action": "apply", "recipeId": "dubstep" }),
    );
    assert_eq!(applied["applied"], json!(true), "{applied}");
    assert_eq!(applied["bpm"], json!(141.5), "{applied}");
    assert_eq!(applied["commitModel"], json!("direct"), "{applied}");
    let after_apply = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["bpm", "tracks"], "limit": 100 }),
    );
    assert_eq!(after_apply["project"]["bpm"], json!(141.5));
    assert_eq!(
        after_apply["project"]["tracks"].as_object().unwrap().len(),
        before_tracks + 1
    );
    assert!(after_apply["historyCommits"].as_u64().unwrap() > before_commits);

    // Undo removes the recipe commit and restores the previous edit state.
    run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    let after_undo = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["bpm", "tracks"], "limit": 100 }),
    );
    assert_eq!(after_undo["project"]["bpm"], before["project"]["bpm"]);
    assert_eq!(
        after_undo["project"]["tracks"].as_object().unwrap().len(),
        before_tracks
    );
    assert_eq!(
        after_undo["project"]["tracks"][&track]["name"],
        json!("BeforeRecipe"),
        "undoing genre recipe must not discard the previous committed rename"
    );

    let bad_list = run_result(
        &mut domain,
        "yeban_genre_recipe",
        json!({ "action": "list", "recipeId": "dubstep" }),
    );
    assert_eq!(bad_list["status"], json!("error"), "{bad_list}");
    assert_eq!(
        bad_list["error"]["data"]["reason"],
        json!("companionParameterNotApplicable"),
        "{bad_list}"
    );
    let bad_apply = run_result(
        &mut domain,
        "yeban_genre_recipe",
        json!({ "action": "apply", "recipeId": "dubstep", "query": "dub" }),
    );
    assert_eq!(bad_apply["status"], json!("error"), "{bad_apply}");
    assert_eq!(
        bad_apply["error"]["data"]["reason"],
        json!("companionParameterNotApplicable"),
        "{bad_apply}"
    );
}

#[test]
fn move_track_batch_warns_on_skipped_noop_and_rejects_net_zero() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "move-batch", 3);
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["track_order", "tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let mut order = non_master_tracks(&mut domain);
    if let Some(arr) = q["project"]["track_order"].as_array()
        && !arr.is_empty()
    {
        order = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
    }
    assert_eq!(order.len(), 3, "order: {order:?}");
    let moved = run_tool(
        &mut domain,
        "yeban_move_track",
        json!({
            "autoMerge": true,
            "moves": [
                { "trackId": order[0], "newIndex": 0 },
                { "trackId": order[1], "newIndex": 2 }
            ]
        }),
    );
    assert!(
        json_has_code(&moved, "alreadyAtTargetIndex"),
        "partial no-op batch must disclose skipped member: {moved}"
    );
    assert_eq!(moved["projectUnchanged"], json!(false), "{moved}");

    let mut fresh = Domain::new();
    let _path2 = open_fixture(&mut fresh, "move-net-zero", 3);
    let q2 = run_tool(
        &mut fresh,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let before_commits = q2["historyCommits"].as_u64().expect("commits");
    let track = non_master_tracks(&mut fresh)[0].clone();
    let net_zero = run_result(
        &mut fresh,
        "yeban_move_track",
        json!({
            "autoMerge": true,
            "moves": [
                { "trackId": track, "newIndex": 1 },
                { "trackId": track, "newIndex": 0 }
            ]
        }),
    );
    assert_eq!(
        net_zero["status"],
        json!("error"),
        "net-zero move batch must reject: {net_zero}"
    );
    let after = run_tool(
        &mut fresh,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    assert_eq!(after["historyCommits"].as_u64(), Some(before_commits));
}

#[test]
fn duplicate_track_discloses_dropped_cue_without_false_orphan_warning() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "dup-track-cue", 1);
    let track = non_master_tracks(&mut domain)[0].clone();
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let placement = q["project"]["tracks"][&track]["clips"]
        .as_object()
        .expect("clips")
        .keys()
        .next()
        .expect("placement")
        .clone();
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setPlacementCue",
                "trackId": track,
                "placementId": placement,
                "number": "Q9",
                "name": "Intro",
                "notes": "standby GO",
                "standby": true
            }]
        }),
    );
    let duplicated = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [{ "kind": "duplicateTrack", "trackId": track }] }),
    );
    assert!(
        json_has_code(&duplicated, "placementCueNotCopied"),
        "dropped placement cue must be disclosed: {duplicated}"
    );
    assert!(
        !json_has_code(&duplicated, "orphanClipCreated"),
        "duplicateTrack placements are inside AddTrack and must not be flagged orphan: {duplicated}"
    );
    let after = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let tracks = after["project"]["tracks"].as_object().expect("tracks");
    assert_eq!(tracks.len(), 3, "master + source + copy");
    let copy = tracks
        .iter()
        .find(|(id, value)| {
            *id != &track
                && value["kind"] == json!("Midi")
                && value["name"] == json!("Track 1 copy")
        })
        .or_else(|| {
            tracks.iter().find(|(id, value)| {
                *id != &track
                    && value["clips"].as_object().is_some_and(|c| !c.is_empty())
                    && id.as_str()
                        != after["project"]["master_bus_track_id"]
                            .as_str()
                            .unwrap_or("")
            })
        })
        .expect("copy track");
    assert!(
        copy.1["clips"].as_object().is_some_and(|c| !c.is_empty()),
        "duplicated track must keep its placements: {copy:?}"
    );
}

#[test]
fn pending_placement_cue_proposal_conflicts_with_new_mainline_cue() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "cue-merge-conflict", 2);
    let tracks = non_master_tracks(&mut domain);
    let (track_a, track_b) = (tracks[0].clone(), tracks[1].clone());
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let place_a = q["project"]["tracks"][&track_a]["clips"]
        .as_object()
        .expect("clips a")
        .keys()
        .next()
        .expect("placement a")
        .clone();
    let place_b = q["project"]["tracks"][&track_b]["clips"]
        .as_object()
        .expect("clips b")
        .keys()
        .next()
        .expect("placement b")
        .clone();
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_a, "placementId": place_a, "number": "X1", "name": "Alpha" }]
        }),
    );
    let proposed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": false,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_b, "placementId": place_b, "number": "N2", "name": "Beta" }]
        }),
    );
    let proposal_id = proposed["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    // Mainline claims N2 on A before the pending proposal is merged.
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_a, "placementId": place_a, "number": "N2", "name": "Alpha2", "overwrite": true }]
        }),
    );
    let merged = run_result(
        &mut domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(
        merged["status"],
        json!("error"),
        "merge must reject duplicate cue number: {merged}"
    );
    assert_eq!(
        merged["error"]["data"]["reason"],
        json!("duplicatePlacementCueNumber"),
        "{merged}"
    );
    let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    let entry = listed["proposals"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|p| p["proposalId"] == proposal_id.as_str())
        })
        .expect("proposal still open");
    assert_eq!(entry["status"], json!("open"), "{entry}");
}

#[test]
fn query_project_paginates_scenes_and_tempo_maps() {
    let mut project = YebanProjectV1::default();
    project.scenes.clear();
    project.tempo_map.clear();
    project.time_signature_map.clear();
    for i in 1..=5000u64 {
        let id = deterministic_id(&format!("roi-scene:{i}"));
        project.scenes.insert(
            id,
            SceneV3 {
                id,
                name: format!("Scene {i}"),
                tempo: None,
                color: None,
                slots: BTreeMap::new(),
            },
        );
        project.tempo_map.insert(i * 4, 100.0 + (i % 50) as f64);
        project
            .time_signature_map
            .insert(i * 4, TimeSignature::default());
    }
    let query = view::parse(
        json!({
            "fields": ["scenes", "tempo_map", "tempo_map_points", "time_signature_map", "time_signature_map_points"],
            "limit": 10,
            "offset": 5
        })
        .as_object()
        .expect("object"),
    )
    .expect("parse query");
    let data = view::data(&project, &query).expect("view data");
    assert_eq!(data["scenesPage"]["total"], json!(5000), "{data}");
    assert_eq!(data["scenesPage"]["returned"], json!(10));
    assert_eq!(data["scenesPage"]["hasMore"], json!(true));
    assert_eq!(data["scenesPage"]["nextOffset"], json!(15));
    assert_eq!(data["project"]["scenes"].as_object().unwrap().len(), 10);
    assert_eq!(data["project"]["tempo_map"].as_object().unwrap().len(), 10);
    assert_eq!(
        data["project"]["tempo_map_points"]
            .as_array()
            .unwrap()
            .len(),
        10
    );
    assert_eq!(data["project"]["tempo_map_points"][0]["tick"], json!(24));
    assert_eq!(data["tempoMapPage"]["total"], json!(5000));
    assert_eq!(data["timeSignatureMapPage"]["total"], json!(5000));
    assert_eq!(
        data["project"]["time_signature_map"]
            .as_object()
            .unwrap()
            .len(),
        10
    );
    assert_eq!(
        data["project"]["time_signature_map_points"]
            .as_array()
            .unwrap()
            .len(),
        10
    );
    assert_eq!(
        data["project"]["time_signature_map_points"][0]["tick"],
        json!(24)
    );

    let last_query = view::parse(
        json!({
            "fields": ["scenes", "tempo_map"],
            "limit": 10,
            "offset": 4995
        })
        .as_object()
        .unwrap(),
    )
    .unwrap();
    let last = view::data(&project, &last_query).expect("last page");
    assert_eq!(last["project"]["scenes"].as_object().unwrap().len(), 5);
    assert_eq!(last["scenesPage"]["hasMore"], json!(false));
    assert_eq!(last["project"]["tempo_map"].as_object().unwrap().len(), 5);
}

/// Same-batch duplicate writes on non-track targets (clip name, placement
/// switches/loop, project-level title/author/key/meter/tempo map) must surface
/// `duplicateOperationTarget`; previously only track/device/setParam targets
/// were covered while the rest silently last-wins.
#[test]
fn duplicate_target_warnings_cover_clip_placement_and_project_targets() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "dup-targets", 2);
    let tracks = non_master_tracks(&mut domain);
    let track = tracks[0].clone();
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "create": true,
            "clipName": "DupTargets",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 240, "velocity": 100 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    let clip = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let queried = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let placement = queried["project"]["tracks"][&track]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find(|(_, p)| p["clip_id"] == clip.as_str())
        .map(|(id, _)| id.clone())
        .expect("placement id");

    let data = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "autoMerge": true,
            "ops": [
                { "kind": "setClipName", "clipId": clip, "name": "One" },
                { "kind": "setClipName", "clipId": clip, "name": "Two" },
                { "kind": "setClipPlacementMuted", "trackId": track, "placementId": placement, "muted": false },
                { "kind": "setClipPlacementMuted", "trackId": track, "placementId": placement, "muted": true },
                { "kind": "setClipPlacementLoop", "trackId": track, "placementId": placement, "loopEnabled": false, "loopStartTick": 0, "loopEndTick": 240 },
                { "kind": "setClipPlacementLoop", "trackId": track, "placementId": placement, "loopEnabled": true, "loopStartTick": 0, "loopEndTick": 240 },
                { "kind": "setTitle", "title": "First" },
                { "kind": "setTitle", "title": "Second" },
                { "kind": "setAuthor", "author": "A" },
                { "kind": "setAuthor", "author": "B" },
                { "kind": "setKeySignature", "keySignature": { "sharpsFlats": 0, "isMinor": false } },
                { "kind": "setKeySignature", "keySignature": { "sharpsFlats": 1, "isMinor": false } },
                { "kind": "setTempoPoint", "tick": 960, "bpm": 120.0 },
                { "kind": "setTempoPoint", "tick": 960, "bpm": 130.0 }
            ]
        }),
    );
    let warnings = data["warnings"].as_array().expect("warnings array");
    let dup: Vec<&Value> = warnings
        .iter()
        .filter(|w| w["code"] == "duplicateOperationTarget")
        .collect();
    let kinds: Vec<&str> = dup.iter().filter_map(|w| w["kind"].as_str()).collect();
    for expected in [
        "setClipName",
        "setClipPlacementMuted",
        "setClipPlacementLoop",
        "setTitle",
        "setAuthor",
        "setKeySignature",
        "setTempoPoint",
    ] {
        assert!(
            kinds.contains(&expected),
            "missing duplicateOperationTarget for {expected}: {dup:?}"
        );
    }
    assert!(
        dup.iter().all(|w| w["semantics"] == "lastWins"),
        "absolute-value duplicates must disclose lastWins: {dup:?}"
    );
}

#[test]
fn duplicate_batch_ids_in_one_op_list_are_rejected_loudly() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "dup-batch-id", 2);
    let tracks = non_master_tracks(&mut domain);
    let track = tracks[0].clone();
    let err = domain::plan(
        &domain,
        &call(
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [
                    { "kind": "setTrackMute", "trackIds": [track, track], "muted": true }
                ]
            }),
        ),
    )
    .expect_err("duplicate ids in one batch must not be silently deduped");
    let text = format!("{err:?}");
    assert!(
        text.contains("duplicateBatchId") || text.contains("含重复 id"),
        "error should name duplicate batch ids: {text}"
    );
}

#[test]
fn export_stems_duplicate_track_ids_dedup_is_disclosed_on_all_surfaces() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "stems-dup-track-ids", 2);
    let tracks = non_master_tracks(&mut domain);
    let (a, b) = (tracks[0].clone(), tracks[1].clone());
    let out_dir = scratch_dir("stems-dup-out");

    let preview = domain::preview(
        &domain,
        &call(
            "yeban_export_stems",
            json!({
                "outDir": out_dir.to_string_lossy(),
                "trackIds": [a, a, b, a],
                "dryRun": true
            }),
        ),
    )
    .expect("dryRun preview");
    assert_eq!(
        preview["request"]["trackIds"],
        json!([a, b]),
        "request echo is the deduped list: {preview}"
    );
    let preview_warning = preview["warnings"]
        .as_array()
        .and_then(|warnings| {
            warnings
                .iter()
                .find(|warning| warning["code"] == "duplicateTrackIdsDeduplicated")
        })
        .unwrap_or_else(|| panic!("dryRun must disclose duplicate trackIds: {preview}"));
    assert_eq!(preview_warning["duplicateTrackIds"], json!([a]));
    assert_eq!(preview_warning["duplicateCount"], json!(1));

    let response = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({
            "outDir": out_dir.to_string_lossy(),
            "trackIds": [a, a, b, a]
        }),
    );
    assert!(
        json_has_code(&response, "duplicateTrackIdsDeduplicated"),
        "real response must disclose duplicate trackIds: {response}"
    );
    assert_eq!(response["request"]["trackIds"], json!([a, b]));
    assert_eq!(
        response["stems"]
            .as_array()
            .map(|rows| rows.iter().filter(|row| row["trackId"] == a).count()),
        Some(1),
        "the duplicated track must be exported once: {response}"
    );

    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(out_dir.join("stems-manifest.json")).expect("read stems manifest"),
    )
    .expect("parse stems manifest");
    assert!(
        json_has_code(&manifest, "duplicateTrackIdsDeduplicated"),
        "manifest must disclose duplicate trackIds: {manifest}"
    );
    assert_eq!(manifest["request"]["trackIds"], json!([a, b]));
}

#[test]
fn export_stems_overwrite_discloses_echo_and_overwritten_files() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "stems-overwrite-disclose", 2);
    let out_dir = scratch_dir("stems-overwrite-out");
    let out_str = out_dir.to_string_lossy().into_owned();

    let first = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": out_str }),
    );
    assert_eq!(first["overwrite"], json!(false));
    assert!(
        first.get("overwrittenFiles").is_none(),
        "clean export must not claim overwrites: {first}"
    );
    assert!(!json_has_code(&first, "existingFilesOverwritten"));

    let preview = domain::preview(
        &domain,
        &call(
            "yeban_export_stems",
            json!({ "outDir": out_str, "overwrite": true, "dryRun": true }),
        ),
    )
    .expect("overwrite preview");
    assert_eq!(preview["overwrite"], json!(true));
    assert!(
        json_has_code(&preview, "existingFilesOverwritten"),
        "dryRun overwrite must disclose overwritten files: {preview}"
    );
    assert!(
        preview["overwrittenFiles"]
            .as_array()
            .is_some_and(|files| files.iter().any(|path| path
                .as_str()
                .is_some_and(|s| s.ends_with("stems-manifest.json")))),
        "preview must list existing manifest: {preview}"
    );

    let reexport = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": out_str, "overwrite": true }),
    );
    assert_eq!(reexport["overwrite"], json!(true));
    assert!(
        json_has_code(&reexport, "existingFilesOverwritten"),
        "overwrite receipt must warn: {reexport}"
    );
    assert!(
        reexport["overwrittenFiles"]
            .as_array()
            .is_some_and(|files| files.len() >= 3),
        "receipt must list overwritten stems + manifest: {reexport}"
    );

    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(out_dir.join("stems-manifest.json")).expect("read manifest"),
    )
    .expect("parse manifest");
    assert_eq!(manifest["overwrite"], json!(true));
    assert!(json_has_code(&manifest, "existingFilesOverwritten"));
    assert!(
        manifest["overwrittenFiles"]
            .as_array()
            .is_some_and(|files| files.len() >= 3),
        "manifest must list overwritten files: {manifest}"
    );
}

#[test]
fn export_stems_overwrite_discloses_stale_stem_files_from_previous_export() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "stems-stale", 2);
    let tracks = non_master_tracks(&mut domain);
    let (a, b) = (tracks[0].clone(), tracks[1].clone());
    let out_dir = scratch_dir("stems-stale-out");
    let out_str = out_dir.to_string_lossy().into_owned();

    let first = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": out_str }),
    );
    let rows = first["stems"].as_array().expect("stems array");
    assert_eq!(rows.len(), 2, "both tracks exported: {first}");
    let b_path = rows
        .iter()
        .find(|row| row["trackId"] == b)
        .and_then(|row| row["path"].as_str())
        .expect("second track stem path")
        .to_owned();
    assert!(std::path::Path::new(&b_path).is_file());

    let preview = domain::preview(
        &domain,
        &call(
            "yeban_export_stems",
            json!({
                "outDir": out_str,
                "trackIds": [a],
                "overwrite": true,
                "dryRun": true
            }),
        ),
    )
    .expect("subset overwrite preview");
    assert!(
        json_has_code(&preview, "staleStemFilesRemain"),
        "preview must disclose stale stems: {preview}"
    );
    assert!(
        preview["staleStemFiles"]
            .as_array()
            .is_some_and(|files| files
                .iter()
                .any(|path| path.as_str() == Some(b_path.as_str()))),
        "preview must list the stale stem file: {preview}"
    );

    let reexport = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": out_str, "trackIds": [a], "overwrite": true }),
    );
    assert!(
        json_has_code(&reexport, "staleStemFilesRemain"),
        "receipt must disclose stale stems: {reexport}"
    );
    assert!(
        reexport["staleStemFiles"]
            .as_array()
            .is_some_and(|files| files
                .iter()
                .any(|path| path.as_str() == Some(b_path.as_str()))),
        "receipt must list the stale stem file: {reexport}"
    );
    let b_name = std::path::Path::new(&b_path)
        .file_name()
        .and_then(|name| name.to_str())
        .expect("stale file name")
        .to_owned();
    assert!(
        !std::path::Path::new(&b_path).is_file(),
        "stale file from previous manifest must be cleaned on overwrite export: {reexport}"
    );
    assert!(
        reexport["staleStemCleanup"]["removed"]
            .as_array()
            .is_some_and(|files| files
                .iter()
                .any(|name| name.as_str() == Some(b_name.as_str()))),
        "receipt must disclose removed stale file: {reexport}"
    );

    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(out_dir.join("stems-manifest.json")).expect("read manifest"),
    )
    .expect("parse manifest");
    assert!(json_has_code(&manifest, "staleStemFilesRemain"));
    assert!(
        manifest["staleStemFiles"]
            .as_array()
            .is_some_and(|files| files
                .iter()
                .any(|path| path.as_str() == Some(b_path.as_str()))),
        "manifest must list the stale stem file: {manifest}"
    );
}

#[test]
fn export_stems_range_discloses_tail_fade_on_preview_response_and_manifest() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "stems-range-tailfade", 2);
    let tracks = non_master_tracks(&mut domain);
    let track = tracks[0].clone();
    let out_dir = scratch_dir("stems-tailfade-out");
    let out_str = out_dir.to_string_lossy().into_owned();
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "create": true,
            "clipName": "RangeClip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": {
                "pitch": 69, "startTick": 0, "durationTicks": 7680, "velocity": 100
            } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 7680 }
        }),
    );

    let args = json!({
        "outDir": out_str,
        "trackIds": [track],
        "startTick": 0,
        "endTick": 1920
    });
    let mut preview_args = args.clone();
    preview_args["dryRun"] = json!(true);
    let preview = domain::preview(&domain, &call("yeban_export_stems", preview_args))
        .expect("range dryRun preview");
    let sample_rate = preview["sampleRate"].as_u64().expect("sampleRate");
    let expected_frames = ((sample_rate as f64 * 0.005).round() as u64).max(1);
    let preview_tail = &preview["renderRange"]["tailFade"];
    assert_eq!(preview_tail["applied"], json!(true), "preview: {preview}");
    assert_eq!(
        preview_tail["frames"],
        json!(expected_frames),
        "preview: {preview}"
    );
    assert_eq!(
        preview_tail["curve"],
        json!("halfCosine"),
        "preview: {preview}"
    );
    assert!(
        (preview_tail["seconds"].as_f64().expect("seconds") - 0.005).abs() < 1e-9,
        "preview: {preview}"
    );

    let response = run_tool(&mut domain, "yeban_export_stems", args);
    let response_tail = &response["renderRange"]["tailFade"];
    assert_eq!(
        response_tail["applied"],
        json!(true),
        "response: {response}"
    );
    assert_eq!(
        response_tail["frames"],
        json!(expected_frames),
        "response: {response}"
    );
    assert_eq!(
        response_tail["seconds"], preview_tail["seconds"],
        "response: {response}"
    );

    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(out_dir.join("stems-manifest.json")).expect("read manifest"),
    )
    .expect("parse manifest");
    let manifest_tail = &manifest["renderRange"]["tailFade"];
    assert_eq!(
        manifest_tail["applied"],
        json!(true),
        "manifest: {manifest}"
    );
    assert_eq!(
        manifest_tail["frames"],
        json!(expected_frames),
        "manifest: {manifest}"
    );
    assert_eq!(
        manifest_tail["curve"],
        json!("halfCosine"),
        "manifest: {manifest}"
    );
}

#[test]
fn tilde_prefixed_output_paths_are_rejected_consistently() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "tilde-output", 1);
    let tag = format!(
        "yeban-tilde-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    );
    let tilde_wav = format!("~/{tag}.wav");
    let tilde_out_dir = format!("~/{tag}");

    let render = run_result(
        &mut domain,
        "yeban_render_master",
        json!({ "format": "wav", "path": tilde_wav }),
    );
    assert_eq!(render["status"], json!("error"), "{render}");
    assert_eq!(
        render.pointer("/error/data/reason"),
        Some(&json!("tildePathNotExpanded")),
        "render_master tilde path: {render}"
    );

    let export = run_result(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": tilde_out_dir }),
    );
    assert_eq!(export["status"], json!("error"), "{export}");
    assert_eq!(
        export.pointer("/error/data/reason"),
        Some(&json!("tildePathNotExpanded")),
        "export_stems tilde outDir: {export}"
    );

    let preview = run_result(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": tilde_out_dir, "dryRun": true }),
    );
    assert_eq!(preview["status"], json!("error"), "{preview}");
    assert_eq!(
        preview.pointer("/error/data/reason"),
        Some(&json!("tildePathNotExpanded")),
        "export_stems preview tilde outDir: {preview}"
    );

    assert!(
        !std::path::Path::new("~")
            .join(format!("{tag}.wav"))
            .exists(),
        "tilde must not be treated as a literal cwd directory"
    );
    assert!(
        !std::path::Path::new("~").join(&tag).exists(),
        "tilde outDir must not be created under cwd"
    );
}

#[test]
fn compare_song_snapshots_rejects_out_of_domain_numbers_and_unknown_fields() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "compare-snapshot-validation", 1);
    let tracks = non_master_tracks(&mut domain);
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": tracks[0],
            "create": true,
            "clipName": "CompareClip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": {
                "pitch": 69, "startTick": 0, "durationTicks": 3840, "velocity": 100
            } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 3840 }
        }),
    );
    let score_only = run_tool(&mut domain, "yeban_get_song_overview", json!({}));
    assert!(
        score_only["bar_series"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "overview must carry bar rows: {score_only}"
    );
    // score-only 总览按契约省略音频派生字段；补齐为完整音频快照形状后再比。
    let mut overview = score_only;
    overview["structural_summary"]["dynamic_range_lu"] = json!(0.0);
    for row in overview["bar_series"].as_array_mut().expect("bar rows") {
        row["lufs_short"] = json!(-20.0);
        row["lufs_momentary_max"] = json!(-18.0);
        row["bands_tilted_db"] = json!([0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    }

    let clean = run_tool(
        &mut domain,
        "yeban_compare_song_snapshots",
        json!({ "snapshot_a": overview, "snapshot_b": overview }),
    );
    assert_eq!(clean["meta_changes"], json!({}), "{clean}");

    let mut overflow = overview.clone();
    overflow["bar_series"][0]["tension"] = json!(1e308);
    let bad = run_result(
        &mut domain,
        "yeban_compare_song_snapshots",
        json!({ "snapshot_a": overview, "snapshot_b": overflow }),
    );
    assert_eq!(bad["status"], json!("error"), "{bad}");
    assert_eq!(
        bad.pointer("/error/data/reason"),
        Some(&json!("invalidSnapshot")),
        "{bad}"
    );
    assert_eq!(
        bad.pointer("/error/data/field"),
        Some(&json!("bar_series[0].tension")),
        "{bad}"
    );

    let mut unknown_top = overview.clone();
    unknown_top["bogusKey"] = json!(1);
    let bad = run_result(
        &mut domain,
        "yeban_compare_song_snapshots",
        json!({ "snapshot_a": overview, "snapshot_b": unknown_top }),
    );
    assert_eq!(bad["status"], json!("error"), "{bad}");
    assert_eq!(
        bad.pointer("/error/data/reason"),
        Some(&json!("invalidSnapshot")),
        "{bad}"
    );

    let mut unknown_nested = overview.clone();
    unknown_nested["song_meta"]["bogusKey"] = json!(1);
    let bad = run_result(
        &mut domain,
        "yeban_compare_song_snapshots",
        json!({ "snapshot_a": overview, "snapshot_b": unknown_nested }),
    );
    assert_eq!(bad["status"], json!("error"), "{bad}");
    assert_eq!(
        bad.pointer("/error/data/reason"),
        Some(&json!("invalidSnapshot")),
        "{bad}"
    );
}

#[test]
fn set_automation_lane_per_op_track_id_addresses_target_track() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "lane-trackid", 2);
    let tracks = non_master_tracks(&mut domain);
    let (a, b) = (tracks[0].clone(), tracks[1].clone());

    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": a,
            "autoMerge": true,
            "ops": [{ "kind": "setAutomationLane", "trackId": b,
                      "lane": { "lane": "TrackVolume", "readEnabled": false } }]
        }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let tracks_obj = query["project"]["tracks"].as_object().expect("tracks");
    assert_eq!(
        tracks_obj[&b]["automation_lanes"]
            .as_array()
            .map(|lanes| lanes.len()),
        Some(1),
        "per-op trackId must target track B: {query}"
    );
    assert_eq!(
        tracks_obj[&a]["automation_lanes"]
            .as_array()
            .map(|lanes| lanes.len()),
        Some(0),
        "envelope track A must stay untouched: {query}"
    );

    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": a,
            "autoMerge": true,
            "ops": [
                { "kind": "setAutomationLane", "trackId": b,
                  "lane": { "lane": "TrackPan", "readEnabled": false } },
                { "kind": "setAutomationLane", "trackId": a,
                  "lane": { "lane": "TrackPan", "readEnabled": false } }
            ]
        }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let tracks_obj = query["project"]["tracks"].as_object().expect("tracks");
    assert_eq!(
        tracks_obj[&a]["automation_lanes"]
            .as_array()
            .map(|lanes| lanes.len()),
        Some(1),
        "same lane on different tracks must not false-conflict: {query}"
    );
    assert_eq!(
        tracks_obj[&b]["automation_lanes"]
            .as_array()
            .map(|lanes| lanes.len()),
        Some(2),
        "same lane on different tracks must both apply: {query}"
    );

    let duplicate = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": a,
            "autoMerge": true,
            "ops": [
                { "kind": "setAutomationLane", "trackId": b,
                  "lane": { "lane": "TrackVolume", "readEnabled": true } },
                { "kind": "setAutomationLane", "trackId": b,
                  "lane": { "lane": "TrackVolume", "readEnabled": false } }
            ]
        }),
    );
    assert_eq!(duplicate["status"], json!("error"), "{duplicate}");
    assert_eq!(
        duplicate.pointer("/error/data/reason"),
        Some(&json!("duplicateLaneTarget")),
        "{duplicate}"
    );

    let unknown = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": a,
            "autoMerge": true,
            "ops": [{ "kind": "setAutomationLane", "bogus": 1,
                      "lane": { "lane": "TrackVolume", "readEnabled": false } }]
        }),
    );
    assert_eq!(unknown["status"], json!("error"), "{unknown}");
    assert_eq!(
        unknown.pointer("/error/data/reason"),
        Some(&json!("unknownSetAutomationLaneField")),
        "{unknown}"
    );
}

#[test]
fn duplicate_clip_duration_requires_placement_and_respects_tick_bounds() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "duplicate-clip-duration", 1);
    let tracks = non_master_tracks(&mut domain);
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": tracks[0],
            "create": true,
            "clipName": "DupSource",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": {
                "pitch": 60, "startTick": 0, "durationTicks": 960, "velocity": 100
            } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 960 }
        }),
    );
    let source_clip = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();

    let alone = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": source_clip,
            "trackId": tracks[0],
            "autoMerge": true,
            "ops": [{ "kind": "duplicateClip", "name": "dur-only", "durationTicks": 480 }]
        }),
    );
    assert_eq!(alone["status"], json!("error"), "{alone}");
    assert_eq!(
        alone.pointer("/error/data/reason"),
        Some(&json!("duplicateClipPlacementPairRequired")),
        "{alone}"
    );

    for bad_duration in [0u64, 1_000_000_000_000u64] {
        let bad = run_result(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "clipId": source_clip,
                "trackId": tracks[0],
                "autoMerge": true,
                "ops": [{
                    "kind": "duplicateClip",
                    "name": format!("dur-{bad_duration}"),
                    "trackId": tracks[0],
                    "startTick": 1920,
                    "durationTicks": bad_duration
                }]
            }),
        );
        assert_eq!(bad["status"], json!("error"), "{bad}");
    }

    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": source_clip,
            "trackId": tracks[0],
            "autoMerge": true,
            "ops": [{
                "kind": "duplicateClip",
                "name": "dur-ok",
                "trackId": tracks[0],
                "startTick": 1920,
                "durationTicks": 480
            }]
        }),
    );
}

#[test]
fn set_param_track_lanes_reject_device_address_fields() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "setparam-stray", 1);
    let tracks = non_master_tracks(&mut domain);
    let before = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    for (field, value) in [
        ("slotIndex", json!(9)),
        ("paramName", json!("gain")),
        ("paramIndex", json!(9)),
    ] {
        let mut op = json!({
            "kind": "setParam",
            "lane": "TrackPan",
            "value": -0.25,
            field: value
        });
        let bad = run_result(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": tracks[0],
                "autoMerge": true,
                "ops": [op.take()]
            }),
        );
        assert_eq!(bad["status"], json!("error"), "{field}: {bad}");
        assert_eq!(
            bad.pointer("/error/data/reason"),
            Some(&json!("deviceAddressNotApplicable")),
            "{field}: {bad}"
        );
    }
    let after = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    assert_eq!(
        before["project"]["tracks"][&tracks[0]], after["project"]["tracks"][&tracks[0]],
        "rejected writes must leave track untouched"
    );
}

#[test]
fn velocity_op_honors_per_op_clip_id_and_rejects_unknown_fields() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "velocity-per-clip", 1);
    let tracks = non_master_tracks(&mut domain);
    let mut clips = Vec::new();
    for (name, pitch, start) in [("VelA", 60, 0), ("VelB", 64, 1920)] {
        let created = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": tracks[0],
                "create": true,
                "clipName": name,
                "autoMerge": true,
                "ops": [{ "kind": "add", "note": {
                    "pitch": pitch, "startTick": 0, "durationTicks": 960, "velocity": 100
                } }],
                "placement": { "kind": "add", "startTick": start, "durationTicks": 960 }
            }),
        );
        clips.push(
            created["clip"]["clipId"]
                .as_str()
                .expect("clipId")
                .to_owned(),
        );
    }
    let full = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "limit": 100, "noteLimit": 100 }),
    );
    let note_id = full["project"]["clip_pool"][&clips[1]]["content"]["Midi"]["notes"]
        .as_object()
        .expect("notes")
        .keys()
        .next()
        .cloned()
        .expect("note id");

    let changed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clips[0],
            "trackId": tracks[0],
            "autoMerge": true,
            "ops": [{ "kind": "velocity", "clipId": clips[1], "noteId": note_id, "velocity": 42 }]
        }),
    );
    assert_eq!(changed["affectedNoteCount"], json!(1), "{changed}");
    let after = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "limit": 100, "noteLimit": 100 }),
    );
    let notes_a = after["project"]["clip_pool"][&clips[0]]["content"]["Midi"]["notes"]
        .as_object()
        .expect("notes A");
    let notes_b = after["project"]["clip_pool"][&clips[1]]["content"]["Midi"]["notes"]
        .as_object()
        .expect("notes B");
    assert!(
        notes_a.values().all(|note| note["velocity"] == json!(100)),
        "{notes_a:?}"
    );
    assert!(
        notes_b.values().any(|note| note["velocity"] == json!(42)),
        "{notes_b:?}"
    );

    let bogus = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clips[0],
            "trackId": tracks[0],
            "autoMerge": true,
            "ops": [{ "kind": "velocity", "noteId": note_id, "velocity": 50, "bogus": 1 }]
        }),
    );
    assert_eq!(bogus["status"], json!("error"), "{bogus}");
    assert_eq!(
        bogus.pointer("/error/data/reason"),
        Some(&json!("unknownVelocityField")),
        "{bogus}"
    );
}

#[test]
fn query_project_clip_after_id_paginates_summary_and_rejects_unknown_cursor() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "clip-after-id", 1);
    let tracks = non_master_tracks(&mut domain);
    let mut clip_ids = Vec::new();
    for index in 0..3 {
        let created = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": tracks[0],
                "create": true,
                "clipName": format!("CursorClip{index}"),
                "autoMerge": true,
                "ops": [{ "kind": "add", "note": {
                    "pitch": 60 + index, "startTick": 0, "durationTicks": 960, "velocity": 100
                } }]
            }),
        );
        clip_ids.push(
            created["clip"]["clipId"]
                .as_str()
                .expect("clipId")
                .to_owned(),
        );
    }
    let before = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.name"], "clipLimit": 100 }),
    );
    let mut all_ids: Vec<String> = before["project"]["clip_pool"]
        .as_object()
        .expect("clip_pool map")
        .keys()
        .cloned()
        .collect();
    all_ids.sort();
    let cursor = all_ids[0].clone();
    let summary = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({
            "fields": ["clip_pool.name"],
            "clipLimit": 10,
            "clipAfterId": cursor
        }),
    );
    let keys: Vec<String> = summary["project"]["clip_pool"]
        .as_object()
        .expect("clip_pool map")
        .keys()
        .cloned()
        .collect();
    let expected: Vec<String> = all_ids[1..].to_vec();
    assert_eq!(keys, expected, "{summary}");
    assert!(summary.get("warnings").is_none(), "{summary}");

    let bogus = deterministic_id("no-such-clip-cursor").to_canonical_string();
    for fields in [json!(["clip_pool.name"]), json!(["clip_pool.full"])] {
        let bad = run_result(
            &mut domain,
            "yeban_query_project",
            json!({ "fields": fields, "clipAfterId": bogus }),
        );
        assert_eq!(bad["status"], json!("error"), "{bad}");
        assert_eq!(
            bad.pointer("/error/data/reason"),
            Some(&json!("clipNotFound")),
            "{bad}"
        );
        assert_eq!(
            bad.pointer("/error/data/field"),
            Some(&json!("clipAfterId")),
            "{bad}"
        );
    }
}

#[test]
fn set_clip_placement_duration_rejects_conflicting_envelope_track_id() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "placement-duration-track", 2);
    let tracks = non_master_tracks(&mut domain);
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": tracks[0],
            "create": true,
            "clipName": "DurClip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": {
                "pitch": 60, "startTick": 0, "durationTicks": 960, "velocity": 100
            } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 960 }
        }),
    );
    let placement_id = created["placementId"]
        .as_str()
        .or_else(|| created["placement"]["placementId"].as_str())
        .map(ToOwned::to_owned);
    let placements = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let placement_id = placement_id.unwrap_or_else(|| {
        placements["project"]["tracks"][&tracks[0]]["clips"]
            .as_object()
            .and_then(|map| map.keys().next())
            .cloned()
            .expect("placement id")
    });

    let bad = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": tracks[1],
            "autoMerge": true,
            "ops": [{
                "kind": "setClipPlacementDuration",
                "trackId": tracks[0],
                "placementId": placement_id,
                "durationTicks": 480
            }]
        }),
    );
    assert_eq!(bad["status"], json!("error"), "{bad}");
    assert_eq!(
        bad.pointer("/error/data/reason"),
        Some(&json!("trackIdConflict")),
        "{bad}"
    );
    assert_eq!(
        bad.pointer("/error/data/field"),
        Some(&json!("ops[0].trackId")),
        "{bad}"
    );

    let ok = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": tracks[0],
            "autoMerge": true,
            "ops": [{
                "kind": "setClipPlacementDuration",
                "trackId": tracks[0],
                "placementId": placement_id,
                "durationTicks": 480
            }]
        }),
    );
    assert!(!ok.is_null(), "{ok}");
}

#[test]
fn song_overview_rejects_unknown_expected_levels_section() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "overview-expected-levels", 1);
    let bad = run_result(
        &mut domain,
        "yeban_get_song_overview",
        json!({ "scoreOnly": true, "expected_levels": { "Chorus": 5 } }),
    );
    let has_chorus = run_result(
        &mut domain,
        "yeban_get_song_overview",
        json!({ "scoreOnly": true, "expected_levels": { "Chorus": 5 } }),
    );
    // fixture 可能自带或没有 Chorus 段落：若没有则必须响亮拒绝未知键。
    if has_chorus["status"] == json!("error") {
        assert_eq!(bad["status"], json!("error"), "{bad}");
        assert_eq!(
            bad.pointer("/error/data/reason"),
            Some(&json!("unknownExpectedLevelSection")),
            "{bad}"
        );
    } else {
        let bogus = run_result(
            &mut domain,
            "yeban_get_song_overview",
            json!({ "scoreOnly": true, "expected_levels": { "BogusSection": 3 } }),
        );
        assert_eq!(bogus["status"], json!("error"), "{bogus}");
        assert_eq!(
            bogus.pointer("/error/data/reason"),
            Some(&json!("unknownExpectedLevelSection")),
            "{bogus}"
        );
    }
    let untitled = run_tool(
        &mut domain,
        "yeban_get_song_overview",
        json!({ "scoreOnly": true, "expected_levels": { "Untitled": 3 } }),
    );
    assert_eq!(untitled["scoreOnly"], json!(true), "{untitled}");
}

#[test]
fn duplicate_clip_empty_midi_without_duration_is_loud() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "duplicate-empty-clip", 1);
    let tracks = non_master_tracks(&mut domain);
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": tracks[0],
            "create": true,
            "clipName": "EmptySource",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": {
                "pitch": 60, "startTick": 0, "durationTicks": 960, "velocity": 100
            } }]
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let full = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "limit": 100, "noteLimit": 100 }),
    );
    let note_id = full["project"]["clip_pool"][&clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("notes")
        .keys()
        .next()
        .cloned()
        .expect("note id");
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "trackId": tracks[0],
            "autoMerge": true,
            "ops": [{ "kind": "delete", "noteId": note_id }]
        }),
    );
    let bad = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "trackId": tracks[0],
            "autoMerge": true,
            "ops": [{
                "kind": "duplicateClip",
                "name": "empty-copy",
                "trackId": tracks[0],
                "startTick": 1920
            }]
        }),
    );
    assert_eq!(bad["status"], json!("error"), "{bad}");
    assert_eq!(
        bad.pointer("/error/data/reason"),
        Some(&json!("durationNotDerivable")),
        "{bad}"
    );
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "trackId": tracks[0],
            "autoMerge": true,
            "ops": [{
                "kind": "duplicateClip",
                "name": "empty-copy-with-dur",
                "trackId": tracks[0],
                "startTick": 1920,
                "durationTicks": 960
            }]
        }),
    );
}

#[test]
fn create_mode_rejection_points_to_followup_call_without_dropping_ops() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "create-nextstep", 1);
    let tracks = non_master_tracks(&mut domain);
    let bad = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": tracks[0],
            "create": true,
            "clipName": "LyricClip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": {
                    "pitch": 60, "startTick": 0, "durationTicks": 960, "velocity": 100
                } },
                { "kind": "setLyrics", "lines": [{ "startTick": 0, "text": "la" }] }
            ]
        }),
    );
    assert_eq!(bad["status"], json!("error"), "{bad}");
    assert_eq!(
        bad.pointer("/error/data/reason"),
        Some(&json!("createRequiresAddOps")),
        "{bad}"
    );
    assert_eq!(
        bad.pointer("/error/data/nextStep/needsReplacement"),
        Some(&json!(true)),
        "{bad}"
    );
    let action = bad
        .pointer("/error/data/nextStep/action")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        action.contains("setLyrics") && action.contains("clipId"),
        "{bad}"
    );
}

#[test]
fn query_compact_notes_disclose_omitted_optional_fields() {
    let mut project = YebanProjectV1::default();
    let clip_id = yeban_model::EntityId::new();
    let mut notes = BTreeMap::new();
    let mut plain = yeban_model::MidiNote {
        start_tick: 0,
        duration_ticks: 480,
        pitch: 60,
        velocity: 90,
        ..yeban_model::MidiNote::default()
    };
    plain.id = yeban_model::EntityId::new();
    notes.insert(plain.id, plain);
    let mut rich = yeban_model::MidiNote {
        start_tick: 480,
        duration_ticks: 480,
        pitch: 62,
        velocity: 88,
        pitch_bend_curve: vec![(0, 0), (240, 1200)],
        syllable: Some("la".to_owned()),
        ..yeban_model::MidiNote::default()
    };
    rich.id = yeban_model::EntityId::new();
    notes.insert(rich.id, rich);
    project.clip_pool.insert(
        clip_id,
        yeban_model::ClipPoolEntry {
            id: clip_id,
            name: "Rich".to_owned(),
            content: yeban_model::ClipContent::Midi { notes },
        },
    );

    let args = json!({
        "fields": ["clip_pool.full"],
        "compact": true,
        "clipLimit": 10,
        "noteLimit": 10
    });
    let query = view::parse(args.as_object().expect("args object")).expect("query parse");
    let data = view::data(&project, &query).expect("query data");
    let page = &data["notesPage"];
    assert_eq!(page["notesWithOmittedFields"], 1, "{page}");
    assert_eq!(page["omittedOptionalFields"]["pitchBendCurve"], 1, "{page}");
    assert_eq!(page["omittedOptionalFields"]["syllable"], 1, "{page}");
    let hint = page["omittedOptionalFieldsHint"]
        .as_str()
        .expect("omission hint");
    assert!(hint.contains("compact:false"), "{hint}");
    let notes = &data["project"]["clip_pool"][clip_id.to_canonical_string()]["content"]["notes"];
    assert_eq!(notes.as_array().map(Vec::len), Some(2));

    // 没有可选字段时 notesPage 不增加披露字段，保持紧凑回执形状稳定。
    let mut plain_project = YebanProjectV1::default();
    let plain_clip_id = yeban_model::EntityId::new();
    let mut plain_notes = BTreeMap::new();
    let mut only_plain = yeban_model::MidiNote {
        start_tick: 0,
        duration_ticks: 240,
        pitch: 60,
        velocity: 80,
        ..yeban_model::MidiNote::default()
    };
    only_plain.id = yeban_model::EntityId::new();
    plain_notes.insert(only_plain.id, only_plain);
    plain_project.clip_pool.insert(
        plain_clip_id,
        yeban_model::ClipPoolEntry {
            id: plain_clip_id,
            name: "Plain".to_owned(),
            content: yeban_model::ClipContent::Midi { notes: plain_notes },
        },
    );
    let plain_query = view::parse(args.as_object().expect("args object")).expect("query parse");
    let plain_data = view::data(&plain_project, &plain_query).expect("query data");
    assert!(
        plain_data["notesPage"]
            .get("omittedOptionalFields")
            .is_none(),
        "{}",
        plain_data["notesPage"]
    );
}

#[test]
fn edit_automation_point_id_without_point_is_loud_noop_rejected() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "automation-point-id-no-point", 1);
    let track_id = non_master_tracks(&mut domain).remove(0);
    let resp = run_result(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "pointId": "01JZZZZZZZZZZZZZZZZZZZZZZ1"
        }),
    );
    assert_eq!(resp["status"], "error", "{resp}");
    let data = &resp["error"]["data"];
    assert_eq!(data["reason"], "pointIdWithoutPoint", "{data}");
    assert_eq!(data["field"], "pointId", "{data}");
    assert!(
        resp["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("pointId")),
        "{resp}"
    );

    // 正常只有 lane/ticks 的只读查询保持成功且明确 readOnly。
    let read = run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "ticks": [0]
        }),
    );
    assert_eq!(read["readOnly"], true, "{read}");
}

#[test]
fn history_prune_is_disclosed_on_generic_commit_receipts() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "history-prune-receipt", 1);
    let track_id = non_master_tracks(&mut domain).remove(0);
    let mut disclosed = None;
    for index in 0..1300u32 {
        let data = run_tool(
            &mut domain,
            "yeban_edit_automation",
            json!({
                "trackId": track_id,
                "lane": "TrackVolume",
                "point": { "tick": u64::from(index), "value": -6.0 }
            }),
        );
        if let Some(warning) = data["warnings"]
            .as_array()
            .and_then(|warnings| warnings.iter().find(|item| item["code"] == "historyPruned"))
            .cloned()
        {
            disclosed = Some((index, warning));
            break;
        }
    }
    let (index, warning) =
        disclosed.expect("pruning the oldest commit must be disclosed on the write receipt");
    assert!(
        index >= 1200,
        "unexpected early prune at {index}: {warning}"
    );
    assert!(
        warning["prunedThisCall"].as_u64().unwrap_or(0) >= 1,
        "{warning}"
    );
    assert!(
        warning["prunedTotal"].as_u64().unwrap_or(0) >= 1,
        "{warning}"
    );
    assert!(
        warning["undoableSteps"].as_u64().unwrap_or(u64::MAX) <= 1024,
        "{warning}"
    );
    assert!(
        warning["message"]
            .as_str()
            .is_some_and(|text| text.contains("历史裁剪")),
        "{warning}"
    );
}

#[test]
fn insert_time_shifts_tempo_and_time_signature_map_points() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "insert-time-map-points", 1);
    let _seed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setTempoPoint", "tick": 1000, "bpm": 140.0 },
                { "kind": "setTempoPoint", "tick": 2000, "bpm": 160.0 },
                { "kind": "setTimeSignaturePoint", "tick": 1000, "timeSignature": "3/4" },
                { "kind": "setTimeSignaturePoint", "tick": 2000, "timeSignature": "6/8" }
            ]
        }),
    );
    let _shifted = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "insertTime", "atTick": 500, "deltaTicks": 480 }]
        }),
    );
    let after = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({
            "fields": ["tempo_map_points", "time_signature_map_points"],
            "limit": 100
        }),
    );
    let tempo_ticks: Vec<u64> = after["project"]["tempo_map_points"]
        .as_array()
        .expect("tempo points")
        .iter()
        .filter_map(|point| point["tick"].as_u64())
        .collect();
    assert_eq!(tempo_ticks, vec![1480, 2480], "{after}");
    let ts_ticks: Vec<u64> = after["project"]["time_signature_map_points"]
        .as_array()
        .expect("time signature points")
        .iter()
        .filter_map(|point| point["tick"].as_u64())
        .collect();
    assert_eq!(ts_ticks, vec![1480, 2480], "{after}");

    // 负向平移撞到未平移的映射点：整批响亮拒绝且状态保持不变。
    let _seed_collision = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setTempoPoint", "tick": 5000, "bpm": 100.0 },
                { "kind": "setTempoPoint", "tick": 6000, "bpm": 110.0 }
            ]
        }),
    );
    let before = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tempo_map_points"], "limit": 100 }),
    );
    let rejected = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "insertTime", "atTick": 5500, "deltaTicks": -1000 }]
        }),
    );
    assert_eq!(rejected["status"], "error", "{rejected}");
    assert_eq!(
        rejected.pointer("/error/data/reason"),
        Some(&json!("rippleTempoMapTickConflict")),
        "{rejected}"
    );
    let unchanged = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tempo_map_points"], "limit": 100 }),
    );
    assert_eq!(
        before["project"]["tempo_map_points"], unchanged["project"]["tempo_map_points"],
        "rejected ripple must not move any map point"
    );
}

#[test]
fn set_scene_tempo_type_error_next_step_does_not_drop_tempo() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "scene-tempo-type", 1);
    let scene_id = deterministic_id("roi-scene-tempo-type").to_canonical_string();
    let _created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setScene",
                "scene": { "sceneId": scene_id, "create": true, "name": "SceneTempo" }
            }]
        }),
    );
    let rejected_args = json!({
        "autoMerge": true,
        "ops": [{
            "kind": "setScene",
            "scene": { "sceneId": scene_id, "tempo": "fast" }
        }]
    });
    let rejected_call = call("yeban_edit_notes", rejected_args.clone());
    let rejected = yeban_mcp::recovery::enrich_tool_value(
        run_result(&mut domain, "yeban_edit_notes", rejected_args),
        &rejected_call,
        &domain,
    );
    assert_eq!(rejected["status"], "error", "{rejected}");
    assert_eq!(
        rejected.pointer("/error/data/reason"),
        Some(&json!("sceneTempoMustBeNumberOrNull")),
        "{rejected}"
    );
    let next = rejected
        .pointer("/error/data/nextStep")
        .expect("nextStep present");
    assert_eq!(next["needsReplacement"], json!(true), "{rejected}");
    let args = next["arguments"].clone();
    assert_eq!(
        args["ops"][0]["scene"]["tempo"],
        json!("<replace>"),
        "nextStep template must keep tempo as a placeholder, not drop it or replay the rejected string: {rejected}"
    );
    assert!(
        next["placeholders"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item == "ops[0].scene.tempo")),
        "placeholder path must be disclosed: {rejected}"
    );
    let replay = run_result(&mut domain, "yeban_edit_notes", args);
    assert_eq!(
        replay["status"],
        json!("error"),
        "replaying nextStep template must not silently succeed tempo-less: {replay}"
    );

    // 同批多个 setScene op 都有 tempo 时，按 opIndex 精确定位被拒的那一条。
    let scene2 = deterministic_id("roi-scene-tempo-type-2").to_canonical_string();
    let _created2 = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setScene",
                "scene": { "sceneId": scene2, "create": true, "name": "SceneTempo2" }
            }]
        }),
    );
    let batch_args = json!({
        "autoMerge": true,
        "ops": [
            { "kind": "setScene", "scene": { "sceneId": scene_id, "tempo": 118.0 } },
            { "kind": "setScene", "scene": { "sceneId": scene2, "tempo": "fast" } }
        ]
    });
    let batch_call = call("yeban_edit_notes", batch_args.clone());
    let batch_rejected = yeban_mcp::recovery::enrich_tool_value(
        run_result(&mut domain, "yeban_edit_notes", batch_args),
        &batch_call,
        &domain,
    );
    assert_eq!(batch_rejected["status"], "error", "{batch_rejected}");
    let batch_next = batch_rejected
        .pointer("/error/data/nextStep")
        .expect("batch nextStep present");
    assert_eq!(
        batch_next["arguments"]["ops"][0]["scene"]["tempo"],
        json!(118.0),
        "valid sibling op tempo must stay untouched: {batch_rejected}"
    );
    assert_eq!(
        batch_next["arguments"]["ops"][1]["scene"]["tempo"],
        json!("<replace>"),
        "rejected opIndex must get the placeholder: {batch_rejected}"
    );
}

fn open_named_tracks_fixture(
    domain: &mut Domain,
    tag: &str,
    track_names: &[&str],
    clip_names: &[&str],
) -> (Vec<EntityId>, Vec<EntityId>) {
    use yeban_model::{
        ClipContent, ClipPoolEntry, RoutingEdge, RoutingGraph, RoutingKind, TrackKind,
    };

    let mut project = yeban_model::samples::demo_project();
    let master = project.master_bus_track_id;
    let template = project
        .tracks
        .values()
        .find(|track| track.id != master && track.kind == TrackKind::Midi)
        .cloned()
        .expect("demo midi track");
    project.tracks.retain(|id, _| *id == master);
    project.clip_pool.clear();
    project.assets.clear();
    project.routing_graph = RoutingGraph {
        nodes: vec![master],
        edges: Default::default(),
    };
    let mut track_ids = Vec::new();
    for (index, name) in track_names.iter().enumerate() {
        let id = deterministic_id(&format!("roi-{tag}-track-{index}"));
        let mut track = template.clone();
        track.id = id;
        track.name = (*name).to_owned();
        track.clips.clear();
        track.devices.clear();
        track.automation_lanes.clear();
        project.tracks.insert(id, track);
        project.routing_graph.nodes.push(id);
        let edge_id = deterministic_id(&format!("roi-{tag}-edge-{index}"));
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: id,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        track_ids.push(id);
    }
    project.routing_graph.sort_nodes();
    let mut clip_ids = Vec::new();
    for (index, name) in clip_names.iter().enumerate() {
        let id = deterministic_id(&format!("roi-{tag}-clip-{index}"));
        project.clip_pool.insert(
            id,
            ClipPoolEntry {
                id,
                name: (*name).to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::new(),
                },
            },
        );
        clip_ids.push(id);
    }
    let path = scratch_dir(tag).join("proj.yeban");
    domain
        .open_in_memory(path, project, false)
        .expect("open fixture");
    (track_ids, clip_ids)
}

fn clip_note_count(domain: &mut Domain, clip_id: &str) -> usize {
    let data = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "limit": 100 }),
    );
    let notes = &data["project"]["clip_pool"][clip_id]["content"]["Midi"]["notes"];
    if let Some(notes) = notes.as_object() {
        return notes.len();
    }
    data["project"]["clip_pool"][clip_id]["content"]["Midi"]["notes"]
        .as_array()
        .map_or(0, Vec::len)
}

#[test]
fn ambiguous_track_and_clip_names_disambiguate_with_explicit_ids_and_next_step_never_loops() {
    let mut domain = Domain::new();
    let (track_ids, _) = open_named_tracks_fixture(
        &mut domain,
        "ambiguous-track-name",
        &["Dup", "Dup", "Other"],
        &[],
    );
    let (dup_a, dup_b, other) = (track_ids[0], track_ids[1], track_ids[2]);
    let dup_a_text = dup_a.to_canonical_string();
    let dup_b_text = dup_b.to_canonical_string();
    let other_text = other.to_canonical_string();

    // 1) Same name + explicit trackId must resolve the chosen duplicate
    // instead of failing ambiguousTrackName (ISS-MY7B8E6V-CF3CF2).
    let write = run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": dup_a_text,
            "trackName": "Dup",
            "lane": "TrackVolume",
            "point": { "tick": 480, "value": -6.0 }
        }),
    );
    assert_eq!(
        write["resolvedIds"]["trackId"],
        json!(dup_a_text),
        "{write}"
    );
    let read_a = run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({ "trackId": dup_a_text, "lane": "TrackVolume" }),
    );
    assert_eq!(read_a["lane"]["pointsTotal"], json!(1), "{read_a}");
    let read_b = run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({ "trackId": dup_b_text, "lane": "TrackVolume" }),
    );
    assert_eq!(
        read_b["lane"]["pointsTotal"],
        json!(0),
        "sibling duplicate untouched: {read_b}"
    );

    // 2) Without disambiguation: loud ambiguous error whose nextStep strips
    // the ambiguous name and points at an id placeholder (not a verbatim replay).
    let ambiguous_args = json!({
        "trackName": "Dup",
        "lane": "TrackVolume",
        "point": { "tick": 480, "value": -6.0 }
    });
    let ambiguous_call = call("yeban_edit_automation", ambiguous_args.clone());
    let rejected = yeban_mcp::recovery::enrich_tool_value(
        run_result(&mut domain, "yeban_edit_automation", ambiguous_args),
        &ambiguous_call,
        &domain,
    );
    assert_eq!(rejected["status"], "error", "{rejected}");
    assert_eq!(
        rejected.pointer("/error/data/reason"),
        Some(&json!("ambiguousTrackName")),
        "{rejected}"
    );
    let candidates = rejected
        .pointer("/error/data/candidates")
        .and_then(Value::as_array)
        .expect("candidates");
    assert_eq!(candidates.len(), 2, "{rejected}");
    let next = rejected
        .pointer("/error/data/nextStep")
        .expect("nextStep present");
    assert_eq!(next["needsReplacement"], json!(true), "{rejected}");
    assert!(
        next["arguments"].get("trackName").is_none(),
        "nextStep must not keep ambiguous trackName: {rejected}"
    );
    assert_eq!(
        next["arguments"]["trackId"],
        json!("<replace>"),
        "{rejected}"
    );
    let replay = run_result(
        &mut domain,
        "yeban_edit_automation",
        next["arguments"].clone(),
    );
    assert_eq!(
        replay["status"],
        json!("error"),
        "replaying placeholder template must not loop/succeed: {replay}"
    );

    // 3) Explicit trackId that is NOT among the same-name candidates reports
    // the conflict instead of ambiguity, and nextStep drops the stale name.
    let conflict_args = json!({
        "trackId": other_text,
        "trackName": "Dup",
        "lane": "TrackVolume",
        "point": { "tick": 960, "value": -3.0 }
    });
    let conflict_call = call("yeban_edit_automation", conflict_args.clone());
    let conflict = yeban_mcp::recovery::enrich_tool_value(
        run_result(&mut domain, "yeban_edit_automation", conflict_args),
        &conflict_call,
        &domain,
    );
    assert_eq!(conflict["status"], "error", "{conflict}");
    assert_eq!(
        conflict.pointer("/error/data/reason"),
        Some(&json!("trackRefConflict")),
        "{conflict}"
    );
    assert_eq!(
        conflict.pointer("/error/data/providedTrackId"),
        Some(&json!(other_text)),
        "{conflict}"
    );
    let conflict_next = conflict
        .pointer("/error/data/nextStep")
        .expect("nextStep present");
    assert!(
        conflict_next["arguments"].get("trackName").is_none(),
        "nextStep must drop conflicting trackName: {conflict}"
    );
    assert_eq!(
        conflict_next["arguments"]["trackId"],
        json!(other_text),
        "{conflict}"
    );

    // 4) Same-name clips: explicit clipId disambiguates, bare clipName reports
    // ambiguity with a non-looping nextStep, mismatched clipId reports conflict.
    let mut domain = Domain::new();
    let (clip_tracks, clip_ids) = open_named_tracks_fixture(
        &mut domain,
        "ambiguous-clip-name",
        &["ClipTrack"],
        &["DupClip", "DupClip", "UniqueClip"],
    );
    let track_text = clip_tracks[0].to_canonical_string();
    let (clip_a, clip_b, clip_c) = (clip_ids[0], clip_ids[1], clip_ids[2]);
    let clip_a_text = clip_a.to_canonical_string();
    let clip_c_text = clip_c.to_canonical_string();
    let add_note = json!({
        "autoMerge": true,
        "trackId": track_text,
        "clipId": clip_a_text,
        "clipName": "DupClip",
        "ops": [{ "kind": "add", "note": {
            "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 100
        } }]
    });
    run_tool(&mut domain, "yeban_edit_notes", add_note);
    assert_eq!(
        clip_note_count(&mut domain, &clip_a_text),
        1,
        "explicit clipId must receive the note"
    );
    assert_eq!(
        clip_note_count(&mut domain, &clip_b.to_canonical_string()),
        0,
        "sibling same-name clip untouched"
    );

    let ambiguous_clip_args = json!({
        "autoMerge": true,
        "trackId": track_text,
        "clipName": "DupClip",
        "ops": [{ "kind": "add", "note": {
            "pitch": 64, "startTick": 480, "durationTicks": 480, "velocity": 90
        } }]
    });
    let ambiguous_clip_call = call("yeban_edit_notes", ambiguous_clip_args.clone());
    let rejected_clip = yeban_mcp::recovery::enrich_tool_value(
        run_result(&mut domain, "yeban_edit_notes", ambiguous_clip_args),
        &ambiguous_clip_call,
        &domain,
    );
    assert_eq!(rejected_clip["status"], "error", "{rejected_clip}");
    assert_eq!(
        rejected_clip.pointer("/error/data/reason"),
        Some(&json!("ambiguousClipName")),
        "{rejected_clip}"
    );
    let clip_next = rejected_clip
        .pointer("/error/data/nextStep")
        .expect("nextStep present");
    assert_eq!(
        clip_next["needsReplacement"],
        json!(true),
        "{rejected_clip}"
    );
    assert!(
        clip_next["arguments"].get("clipName").is_none(),
        "nextStep must not keep ambiguous clipName: {rejected_clip}"
    );
    assert_eq!(
        clip_next["arguments"]["clipId"],
        json!("<replace>"),
        "{rejected_clip}"
    );
    let clip_replay = run_result(
        &mut domain,
        "yeban_edit_notes",
        clip_next["arguments"].clone(),
    );
    assert_eq!(
        clip_replay["status"],
        json!("error"),
        "replaying placeholder template must not loop/succeed: {clip_replay}"
    );

    let conflicting_clip_args = json!({
        "autoMerge": true,
        "trackId": track_text,
        "clipId": clip_c_text,
        "clipName": "DupClip",
        "ops": [{ "kind": "add", "note": {
            "pitch": 67, "startTick": 960, "durationTicks": 480, "velocity": 80
        } }]
    });
    let conflicting_clip_call = call("yeban_edit_notes", conflicting_clip_args.clone());
    let clip_conflict = yeban_mcp::recovery::enrich_tool_value(
        run_result(&mut domain, "yeban_edit_notes", conflicting_clip_args),
        &conflicting_clip_call,
        &domain,
    );
    assert_eq!(clip_conflict["status"], "error", "{clip_conflict}");
    assert_eq!(
        clip_conflict.pointer("/error/data/reason"),
        Some(&json!("clipRefConflict")),
        "{clip_conflict}"
    );
    let clip_conflict_next = clip_conflict
        .pointer("/error/data/nextStep")
        .expect("nextStep present");
    assert!(
        clip_conflict_next["arguments"].get("clipName").is_none(),
        "nextStep must drop conflicting clipName: {clip_conflict}"
    );
    assert_eq!(
        clip_conflict_next["arguments"]["clipId"],
        json!(clip_c_text),
        "{clip_conflict}"
    );
}

#[test]
fn ambiguous_name_candidates_are_capped_with_total_and_truncated_flag() {
    let names: Vec<String> = (0..64).map(|_| "Many".to_owned()).collect();
    let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut domain = Domain::new();
    let _ = open_named_tracks_fixture(&mut domain, "ambiguous-many", &name_refs, &[]);
    let args = json!({ "trackName": "Many", "lane": "TrackVolume" });
    let tool_call = call("yeban_edit_automation", args.clone());
    let rejected = yeban_mcp::recovery::enrich_tool_value(
        run_result(&mut domain, "yeban_edit_automation", args),
        &tool_call,
        &domain,
    );
    assert_eq!(rejected["status"], "error", "{rejected}");
    assert_eq!(
        rejected.pointer("/error/data/reason"),
        Some(&json!("ambiguousTrackName")),
        "{rejected}"
    );
    let candidates = rejected
        .pointer("/error/data/candidates")
        .and_then(Value::as_array)
        .expect("candidates");
    assert_eq!(candidates.len(), 5, "candidates capped: {rejected}");
    assert_eq!(
        rejected.pointer("/error/data/totalCandidates"),
        Some(&json!(64)),
        "{rejected}"
    );
    assert_eq!(
        rejected.pointer("/error/data/truncated"),
        Some(&json!(true)),
        "{rejected}"
    );
    let error_bytes = serde_json::to_vec(&rejected["error"])
        .expect("serialize")
        .len();
    assert!(
        error_bytes < 8 * 1024,
        "capped error stays small, got {error_bytes} bytes"
    );
}

#[test]
fn placement_shortcut_requires_ops_and_applies_move_remove_add_with_empty_ops() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "placement-shortcut-ops", 1);
    let track = non_master_tracks(&mut domain)[0].clone();
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "create": true,
            "clipName": "C",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": {
                "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 100
            } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 960 }
        }),
    );
    let clip = created["clip"]["clipId"].as_str().unwrap().to_owned();
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({"fields": ["tracks"], "limit": 100}),
    );
    let pid = q["project"]["tracks"][&track]["clips"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(_, placement)| placement["clip_id"] == json!(clip))
        .map(|(id, _)| id.clone())
        .expect("created placement");

    // Missing `ops` is rejected loudly, never a silent success.
    let missing = ToolCall::from_params(Some(&json!({
        "name": "yeban_edit_notes",
        "arguments": {
            "trackId": track,
            "clipId": clip,
            "placement": { "kind": "move", "placementId": pid, "startTick": 480 }
        }
    })));
    let error = missing.expect_err("missing ops must be rejected");
    assert!(
        format!("{error:?}").contains("MissingParam { name: \"ops\" }"),
        "{error:?}"
    );

    // ops:[] with placement move creates a proposal that really moves once merged.
    let moved = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "clipId": clip,
            "ops": [],
            "placement": { "kind": "move", "placementId": pid, "startTick": 480 }
        }),
    );
    let proposal_id = moved["proposalId"]
        .as_str()
        .expect("proposal id")
        .to_owned();
    run_tool(
        &mut domain,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id}),
    );
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({"fields": ["tracks"], "limit": 100}),
    );
    assert_eq!(
        q["project"]["tracks"][&track]["clips"][&pid]["start_tick"],
        json!(480),
        "placement move with ops:[] must actually move"
    );

    // ops:[] with placement remove really removes.
    let removed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "clipId": clip,
            "ops": [],
            "autoMerge": true,
            "placement": { "kind": "remove", "placementId": pid }
        }),
    );
    assert!(
        removed["removedCount"].as_u64().is_some_and(|n| n >= 1),
        "{removed}"
    );
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({"fields": ["tracks"], "limit": 100}),
    );
    assert!(
        q["project"]["tracks"][&track]["clips"]
            .as_object()
            .unwrap()
            .get(&pid)
            .is_none(),
        "placement remove with ops:[] must actually remove"
    );

    // ops:[] with placement add really adds a new placement.
    let added = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "clipId": clip,
            "ops": [],
            "autoMerge": true,
            "placement": { "kind": "add", "startTick": 960, "durationTicks": 480 }
        }),
    );
    let new_pid = added["createdPlacementId"]
        .as_str()
        .expect("created placement id")
        .to_owned();
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({"fields": ["tracks"], "limit": 100}),
    );
    assert_eq!(
        q["project"]["tracks"][&track]["clips"][&new_pid]["start_tick"],
        json!(960),
        "placement add with ops:[] must actually add"
    );
}

#[test]
fn placement_resize_same_duration_is_noop_without_history() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "placement-resize-noop", 1);
    let track = non_master_tracks(&mut domain)[0].clone();
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "create": true,
            "clipName": "C",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": {
                "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 100
            } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 960 }
        }),
    );
    let clip = created["clip"]["clipId"].as_str().unwrap().to_owned();
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({"fields": ["tracks"], "limit": 100}),
    );
    let pid = q["project"]["tracks"][&track]["clips"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(_, placement)| placement["clip_id"] == json!(clip))
        .map(|(id, _)| id.clone())
        .expect("created placement");

    let commits = domain.commit_count();
    let proposals = domain.proposal_count();
    let dirty = domain.is_dirty();
    let revision = domain.state_revision();
    for auto_merge in [true, false] {
        let response = run_result(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track,
                "clipId": clip,
                "autoMerge": auto_merge,
                "ops": [],
                "placement": { "kind": "resize", "placementId": pid, "durationTicks": 960 }
            }),
        );
        assert_eq!(response["status"], json!("success"), "{response}");
        let data = &response["data"];
        assert_eq!(data["applied"], json!(false), "{data}");
        assert_eq!(data["unchanged"], json!(true), "{data}");
        assert_eq!(data["projectUnchanged"], json!(true), "{data}");
        assert_eq!(data["created"], json!(false), "{data}");
        assert_eq!(data["noOpCount"], json!(1), "{data}");
        assert_eq!(data["warnings"][0]["code"], json!("noOp"), "{data}");
        assert!(data.get("proposalId").is_none(), "{data}");
    }
    assert_eq!(domain.commit_count(), commits, "no-op must not commit");
    assert_eq!(domain.proposal_count(), proposals, "no-op must not propose");
    assert_eq!(domain.is_dirty(), dirty, "no-op must not flip dirty");
    assert_eq!(
        domain.state_revision(),
        revision,
        "no-op must not bump revision"
    );

    // The ops form shared the same no-op contract.
    let via_ops = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "autoMerge": true,
            "ops": [{ "kind": "setClipPlacementDuration", "trackId": track,
                      "placementId": pid, "durationTicks": 960 }]
        }),
    );
    assert_eq!(via_ops["status"], json!("success"), "{via_ops}");
    assert_eq!(via_ops["data"]["applied"], json!(false), "{via_ops}");
    assert_eq!(via_ops["data"]["noOpCount"], json!(1), "{via_ops}");
    assert_eq!(domain.commit_count(), commits, "ops no-op must not commit");

    // A real resize still commits and updates the placement.
    let resized = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "clipId": clip,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "resize", "placementId": pid, "durationTicks": 720 }
        }),
    );
    assert_eq!(resized["projectUnchanged"], json!(false), "{resized}");
    assert_eq!(resized["resizedPlacementCount"], json!(1), "{resized}");
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({"fields": ["tracks"], "limit": 100}),
    );
    assert_eq!(
        q["project"]["tracks"][&track]["clips"][&pid]["duration_ticks"],
        json!(720),
        "real resize must apply"
    );
    assert!(domain.commit_count() > commits, "real resize must commit");
}

/// Duplicate track metadata writes in one autoMerge batch must apply
/// sequentially (last-wins) and disclose `duplicateOperationTarget`; the
/// single-write fast path previously prechecked every op against the base
/// project and rejected the second write as a misleading CONFLICT
/// (ISS-MY72ORJ1-A176D3). BPM bounds must reject the 1-ULP overflow and
/// store an in-range boundary value exactly, without silent clamping
/// (ISS-MYC32GYD-8AA36F).
#[test]
fn duplicate_track_metadata_batch_applies_and_tempo_bounds_reject_exactly() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "dup-metadata-tempo-bounds", 1);
    let track = non_master_tracks(&mut domain)[0].clone();

    let colored = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setTrackColor", "trackId": track, "color": "#112233" },
                { "kind": "setTrackColor", "trackId": track, "color": "#445566" }
            ]
        }),
    );
    assert_eq!(colored["projectUnchanged"], json!(false), "{colored}");
    assert!(
        colored["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|w| w["code"] == "duplicateOperationTarget" && w["semantics"] == "lastWins"),
        "duplicate setTrackColor must disclose lastWins: {colored}"
    );
    let after_color = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    assert_eq!(
        after_color["project"]["tracks"][&track]["color"],
        json!("#445566"),
        "last write wins"
    );

    // 同一音轨同批两次改名不再走 lastWins：合并/编译共用守卫必须整批
    // 响亮拒绝 `duplicateSetTrackNameTarget`（T-FIX-2021221），不静默覆盖。
    let renamed = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setTrackName", "trackId": track, "name": "First Name" },
                { "kind": "setTrackName", "trackId": track, "name": "Second Name" }
            ]
        }),
    );
    assert_eq!(renamed["status"], json!("error"), "{renamed}");
    assert_eq!(
        renamed["error"]["data"]["reason"],
        json!("duplicateSetTrackNameTarget"),
        "{renamed}"
    );
    let after_name = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    assert_ne!(
        after_name["project"]["tracks"][&track]["name"],
        json!("Second Name"),
        "rejected duplicate rename must not apply last-wins: {after_name}"
    );

    let over_tempo = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTempo", "bpm": 999.0000000000001 }]
        }),
    );
    assert_eq!(over_tempo["status"], json!("error"), "{over_tempo}");
    assert_eq!(
        over_tempo["error"]["data"]["reason"],
        json!("bpmOutOfRange"),
        "{over_tempo}"
    );
    let over_point = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTempoPoint", "tick": 960, "bpm": 999.0000000000001 }]
        }),
    );
    assert_eq!(over_point["status"], json!("error"), "{over_point}");
    assert_eq!(
        over_point["error"]["data"]["reason"],
        json!("bpmOutOfRange"),
        "{over_point}"
    );

    let inside = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setTempo", "bpm": 998.9999999999999 },
                { "kind": "setTempoPoint", "tick": 960, "bpm": 998.9999999999999 }
            ]
        }),
    );
    assert_eq!(inside["projectUnchanged"], json!(false), "{inside}");
    let after_tempo = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["bpm", "tempo_map"], "limit": 100 }),
    );
    assert_eq!(
        after_tempo["project"]["bpm"],
        json!(998.9999999999999),
        "in-range BPM must not be clamped to 999.0"
    );
    assert_eq!(
        after_tempo["project"]["tempo_map"]["960"],
        json!(998.9999999999999),
        "in-range tempo point must not be clamped to 999.0"
    );
}

/// ISS-MY7IVQ3E-D2871B: disjoint lane attribute writes in one batch combine
/// sequentially instead of being rejected as duplicateLaneTarget; overlapping
/// attribute writes stay loudly rejected.
#[test]
fn complementary_automation_lane_writes_apply_together_and_overlap_rejects() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "lane-complementary", 2);
    let track = non_master_tracks(&mut domain)[0].clone();
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "autoMerge": true,
            "ops": [
                { "kind": "setAutomationLane",
                  "lane": { "lane": "TrackVolume", "readEnabled": false } },
                { "kind": "setAutomationLane",
                  "lane": { "lane": "TrackVolume", "writeMode": "Touch" } }
            ]
        }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let lanes = query["project"]["tracks"][&track]["automation_lanes"]
        .as_array()
        .expect("lanes");
    let lane = lanes
        .iter()
        .find(|lane| lane["target"]["TrackVolume"]["track_id"] == json!(track))
        .unwrap_or_else(|| panic!("TrackVolume lane missing: {query}"));
    assert_eq!(lane["read_enabled"], json!(false), "{lane}");
    assert_eq!(lane["write_mode"], json!("Touch"), "{lane}");

    let overlap = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "autoMerge": true,
            "ops": [
                { "kind": "setAutomationLane",
                  "lane": { "lane": "TrackVolume", "readEnabled": true } },
                { "kind": "setAutomationLane",
                  "lane": { "lane": "TrackVolume", "readEnabled": false } }
            ]
        }),
    );
    assert_eq!(overlap["status"], json!("error"), "{overlap}");
    assert_eq!(
        overlap.pointer("/error/data/reason"),
        Some(&json!("duplicateLaneTarget")),
        "{overlap}"
    );
}

/// ISS-MY7IVQ3E-D2871B: mixed removeAutomationPoint + setAutomationLane on
/// the same lane must work in either order (removePoint first included).
#[test]
fn mixed_remove_point_then_set_lane_stays_order_independent() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "lane-mixed-order", 2);
    let track = non_master_tracks(&mut domain)[0].clone();
    run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track,
            "lane": "TrackVolume",
            "points": [
                { "tick": 0, "value": -3.0 },
                { "tick": 480, "value": -1.0 }
            ]
        }),
    );
    let applied = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "autoMerge": true,
            "ops": [
                { "kind": "removeAutomationPoint",
                  "point": { "lane": "TrackVolume", "tick": 0 } },
                { "kind": "setAutomationLane",
                  "lane": { "lane": "TrackVolume", "readEnabled": false } }
            ]
        }),
    );
    assert_eq!(applied["merge"]["merged"], json!(true), "{applied}");
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let lanes = query["project"]["tracks"][&track]["automation_lanes"]
        .as_array()
        .expect("lanes");
    let lane = lanes
        .iter()
        .find(|lane| lane["target"]["TrackVolume"]["track_id"] == json!(track))
        .unwrap_or_else(|| panic!("TrackVolume lane missing: {query}"));
    assert_eq!(lane["read_enabled"], json!(false), "{lane}");
    let points = lane["points"].as_array().expect("points");
    assert_eq!(points.len(), 1, "only tick 0 should be removed: {lane}");
    assert_eq!(points[0]["tick"], json!(480), "{lane}");
}
