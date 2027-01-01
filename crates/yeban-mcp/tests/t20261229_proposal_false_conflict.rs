//! Regression tests (T-FIX-2020273): proposal merge must not false-conflict on
//! orthogonal mainline edits or on target state already achieved by mainline,
//! `baseCommitMoved` must track undo/redo cursor moves, a saved pending
//! proposal must merge after reopen, and a true conflict must not guide the
//! caller to replay the same merge verbatim.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

/// Full tool value (`status`/`data` or `status`/`error`), never panics on domain errors.
fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-proposal-false-conflict-{tag}-{}-{}",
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

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    path: PathBuf,
    track_id: String,
    other_track_id: String,
    clip_id: String,
    placement_id: String,
    note_id: String,
}

/// Seeded project: two tracks; lead track gets a clip with two notes placed at 0.
fn fixture(tag: &str) -> Fixture {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 2 } }),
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
    let mut tracks: Vec<String> = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    assert_eq!(tracks.len(), 2, "seed must create two tracks: {query}");
    let (track_id, other_track_id) = (tracks[0].clone(), tracks[1].clone());
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "LeadClip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 69, "startTick": 0, "durationTicks": 480, "velocity": 100 } },
                { "kind": "add", "note": { "pitch": 72, "startTick": 480, "durationTicks": 480, "velocity": 80 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let note_id = created["addedNotes"][0]["noteId"]
        .as_str()
        .expect("noteId")
        .to_owned();
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let placement_id = query["project"]["tracks"][&track_id]["clips"]
        .as_object()
        .expect("placements")
        .keys()
        .next()
        .expect("placement")
        .clone();
    Fixture {
        domain,
        dir,
        path,
        track_id,
        other_track_id,
        clip_id,
        placement_id,
        note_id,
    }
}

impl Fixture {
    fn edit(&mut self, auto_merge: bool, ops: Value) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id,
                "clipId": self.clip_id,
                "autoMerge": auto_merge,
                "ops": ops,
            }),
        )
    }

    fn propose(&mut self, ops: Value) -> String {
        let data = self.edit(false, ops);
        data["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("proposalId missing: {data}"))
            .to_owned()
    }

    fn mainline(&mut self, ops: Value) {
        let _ = self.edit(true, ops);
    }

    fn listed(&mut self, proposal_id: &str) -> Value {
        let listed = run_tool(&mut self.domain, "yeban_list_proposals", json!({}));
        listed["proposals"]
            .as_array()
            .expect("proposals")
            .iter()
            .find(|entry| entry["proposalId"].as_str() == Some(proposal_id))
            .unwrap_or_else(|| panic!("proposal {proposal_id} not listed: {listed}"))
            .clone()
    }

    fn merge(&mut self, proposal_id: &str) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_merge_proposal",
            json!({ "proposalId": proposal_id }),
        )
    }

    fn query(&mut self, fields: Value) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_query_project",
            json!({ "fields": fields, "limit": 100 }),
        )["project"]
            .clone()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// ISS-MY7P1QGG-DAC4D4: lane-attribute proposal + orthogonal point write.
#[test]
fn automation_lane_attribute_proposal_survives_point_write() {
    let mut fx = fixture("lane-attr");
    // Existing lane with one point.
    let _ = run_tool(
        &mut fx.domain,
        "yeban_edit_automation",
        json!({ "trackId": fx.track_id, "lane": "TrackVolume",
                "points": [{ "tick": 0, "value": -12.0 }] }),
    );
    let proposal_id = fx.propose(json!([
        { "kind": "setAutomationLane", "lane": { "lane": "TrackVolume", "readEnabled": false } }
    ]));
    // Mainline writes an orthogonal point on the same lane.
    let _ = run_tool(
        &mut fx.domain,
        "yeban_edit_automation",
        json!({ "trackId": fx.track_id, "lane": "TrackVolume",
                "points": [{ "tick": 960, "value": -6.0 }] }),
    );
    let entry = fx.listed(&proposal_id);
    assert_eq!(entry["conflict"], json!(false), "false conflict: {entry}");
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
}

/// ISS-MY7QO0L9-E336B9: removeDevice proposal + device rename; disconnectRouting + gain.
#[test]
fn remove_device_and_disconnect_survive_field_edits() {
    let mut fx = fixture("remove-device");
    let device_id = "01J8ZQ000000000000000000DV";
    fx.mainline(json!([
        { "kind": "insertDevice", "trackId": fx.track_id,
          "device": { "deviceId": device_id, "name": "Gain", "kind": "InternalEffect",
                      "bypassed": false, "latencySamples": 0, "params": [] } }
    ]));
    let proposal_id = fx.propose(json!([
        { "kind": "removeDevice", "trackId": fx.track_id, "deviceId": device_id }
    ]));
    fx.mainline(json!([
        { "kind": "setDeviceName", "trackId": fx.track_id, "deviceId": device_id, "name": "Renamed" }
    ]));
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(false));
    assert_eq!(fx.merge(&proposal_id)["merged"], json!(true));

    // Disconnect a SendToAux edge; mainline changes its gain meanwhile.
    let edge_id = "01J8ZQ000000000000000000EG";
    let aux_id = "01J8ZQ000000000000000000AX";
    fx.mainline(json!([
        { "kind": "addTrack", "name": "Aux", "trackKind": "AuxReturn", "trackId": aux_id },
        { "kind": "connectRouting", "edgeId": edge_id, "sourceNode": fx.track_id,
          "destinationNode": aux_id, "edgeKind": "SendToAux" }
    ]));
    let proposal_id = fx.propose(json!([{ "kind": "disconnectRouting", "edgeId": edge_id }]));
    fx.mainline(json!([{ "kind": "setRoutingGain", "edgeId": edge_id, "value": -20.0 }]));
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(false));
    assert_eq!(fx.merge(&proposal_id)["merged"], json!(true));
}

/// ISS-MY7R7W4F-20CB6B + ISS-MY7W31H9-62E460: target already achieved by mainline.
#[test]
fn already_achieved_target_merges_idempotently() {
    let mut fx = fixture("already-achieved");
    // rename
    let proposal_id = fx.propose(json!([
        { "kind": "setClipName", "clipId": fx.clip_id, "name": "SameName" }
    ]));
    fx.mainline(json!([
        { "kind": "setClipName", "clipId": fx.clip_id, "name": "SameName" }
    ]));
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(false));
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert!(
        merged["warnings"]
            .as_array()
            .is_some_and(|w| w.iter().any(|x| x["code"] == "proposalAlreadyApplied")),
        "already-applied must be disclosed: {merged}"
    );
    // Undoing the merge must not revert the mainline rename.
    let _ = run_tool(&mut fx.domain, "yeban_undo", json!({}));
    let pool = fx.query(json!(["clip_pool"]));
    assert_eq!(pool["clip_pool"][&fx.clip_id]["name"], json!("SameName"));
    let _ = run_tool(&mut fx.domain, "yeban_redo", json!({}));

    // placement duration
    let proposal_id = fx.propose(json!([
        { "kind": "setClipPlacementDuration", "trackId": fx.track_id,
          "placementId": fx.placement_id, "durationTicks": 960 }
    ]));
    fx.mainline(json!([
        { "kind": "setClipPlacementDuration", "trackId": fx.track_id,
          "placementId": fx.placement_id, "durationTicks": 960 }
    ]));
    assert_eq!(fx.merge(&proposal_id)["merged"], json!(true));

    // placement muted
    let proposal_id = fx.propose(json!([
        { "kind": "setClipPlacementMuted", "trackId": fx.track_id,
          "placementIds": [fx.placement_id], "muted": true }
    ]));
    fx.mainline(json!([
        { "kind": "setClipPlacementMuted", "trackId": fx.track_id,
          "placementIds": [fx.placement_id], "muted": true }
    ]));
    assert_eq!(fx.merge(&proposal_id)["merged"], json!(true));

    // transpose +12 achieved by mainline transpose +12
    let proposal_id = fx.propose(json!([{ "kind": "transposeClip", "deltaPitch": 12 }]));
    fx.mainline(json!([{ "kind": "transposeClip", "deltaPitch": 12 }]));
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(false));
    assert_eq!(fx.merge(&proposal_id)["merged"], json!(true));

    // tempo achieved by mainline (same-speed import shape)
    let proposal_id = fx.propose(json!([{ "kind": "setTempo", "bpm": 90.0 }]));
    fx.mainline(json!([{ "kind": "setTempo", "bpm": 90.0 }]));
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(false));
    assert_eq!(fx.merge(&proposal_id)["merged"], json!(true));
    assert_eq!(fx.query(json!(["bpm"]))["bpm"], json!(90.0));
}

/// ISS-MY7RTSPH-4A4299: transport orthogonal fields + omitted metronomeVolume.
#[test]
fn transport_orthogonal_fields_merge() {
    let mut fx = fixture("transport");
    let proposal_id = fx.propose(json!([
        { "kind": "setTransportConfig", "metronomeEnabled": true, "countInBars": 0,
          "launchQuantization": "Bar" }
    ]));
    fx.mainline(json!([
        { "kind": "setTransportConfig", "metronomeEnabled": false, "countInBars": 2,
          "launchQuantization": "Bar" }
    ]));
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(false));
    assert_eq!(fx.merge(&proposal_id)["merged"], json!(true));
    let transport = fx.query(json!(["transport"]))["transport"].clone();
    assert_eq!(transport["metronome_enabled"], json!(true), "{transport}");
    assert_eq!(transport["count_in_bars"], json!(2), "{transport}");

    // Omitted metronomeVolume = keep current: mainline volume change is orthogonal.
    fx.mainline(json!([
        { "kind": "setTransportConfig", "metronomeEnabled": true, "countInBars": 2,
          "launchQuantization": "Bar", "metronomeVolume": 80 }
    ]));
    let proposal_id = fx.propose(json!([
        { "kind": "setTransportConfig", "metronomeEnabled": false, "countInBars": 2,
          "launchQuantization": "Bar" }
    ]));
    fx.mainline(json!([
        { "kind": "setTransportConfig", "metronomeEnabled": true, "countInBars": 2,
          "launchQuantization": "Bar", "metronomeVolume": 33 }
    ]));
    assert_eq!(fx.merge(&proposal_id)["merged"], json!(true));
    let transport = fx.query(json!(["transport"]))["transport"].clone();
    assert_eq!(transport["metronome_enabled"], json!(false), "{transport}");
    assert_eq!(transport["metronome_volume"], json!(33), "{transport}");
}

/// ISS-MY7SGQL0-3D7662: removeTrack proposal + rename / insertDevice on target.
#[test]
fn remove_track_survives_target_edits_with_warning() {
    let mut fx = fixture("remove-track");
    // removeTrack 自带目标音轨，不能再带指向另一轨的顶层 trackId（否则被
    // 信封/op 不一致校验拒绝）。
    let proposed = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": false,
            "ops": [{ "kind": "removeTrack", "trackId": fx.other_track_id }]
        }),
    );
    let proposal_id = proposed["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("proposalId missing: {proposed}"))
        .to_owned();
    let _ = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTrackName", "trackId": fx.other_track_id, "name": "Renamed" }]
        }),
    );
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(false));
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert!(
        merged["warnings"]
            .as_array()
            .is_some_and(|w| w.iter().any(|x| x["code"] == "proposalRemoveTargetChanged")),
        "changed remove target must be disclosed: {merged}"
    );
    let tracks = fx.query(json!(["tracks"]));
    assert!(
        tracks["tracks"].get(&fx.other_track_id).is_none(),
        "{tracks}"
    );
}

/// ISS-MY7STQ41-F87749: section/scene orthogonal field edits + remove vs color.
#[test]
fn section_and_scene_orthogonal_fields_merge() {
    let mut fx = fixture("section-scene");
    let section_id = "01MAZZZZZZZZZZZZZZZZZZZZZZ";
    fx.mainline(json!([
        { "kind": "setSection", "section": { "sectionId": section_id, "startTick": 0,
          "endTick": 1920, "name": "Verse", "color": "#FF0000", "create": true } }
    ]));
    let proposal_id = fx.propose(json!([
        { "kind": "setSection", "section": { "sectionId": section_id, "name": "Chorus" } }
    ]));
    fx.mainline(json!([
        { "kind": "setSection", "section": { "sectionId": section_id, "color": "#00FF00" } }
    ]));
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(false));
    assert_eq!(fx.merge(&proposal_id)["merged"], json!(true));
    let sections = fx.query(json!(["sections"]));
    assert_eq!(sections["sections"][section_id]["name"], json!("Chorus"));
    assert_eq!(sections["sections"][section_id]["color"], json!("#00FF00"));

    // removeSection vs color edit
    let proposal_id = fx.propose(json!([
        { "kind": "removeSection", "sectionId": section_id }
    ]));
    fx.mainline(json!([
        { "kind": "setSection", "section": { "sectionId": section_id, "color": "#0000FF" } }
    ]));
    assert_eq!(fx.merge(&proposal_id)["merged"], json!(true));
    assert!(
        fx.query(json!(["sections"]))["sections"]
            .get(section_id)
            .is_none()
    );

    // scene rename vs tempo
    let scene_id = "01MBZZZZZZZZZZZZZZZZZZZZZZ";
    fx.mainline(json!([
        { "kind": "setScene", "scene": { "sceneId": scene_id, "name": "SceneA",
          "tempo": 90.0, "create": true } }
    ]));
    let proposal_id = fx.propose(json!([
        { "kind": "setScene", "scene": { "sceneId": scene_id, "name": "SceneB" } }
    ]));
    fx.mainline(json!([
        { "kind": "setScene", "scene": { "sceneId": scene_id, "tempo": 100.0 } }
    ]));
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(false));
    assert_eq!(fx.merge(&proposal_id)["merged"], json!(true));
    let scenes = fx.query(json!(["scenes"]));
    assert_eq!(scenes["scenes"][scene_id]["name"], json!("SceneB"));
    assert_eq!(scenes["scenes"][scene_id]["tempo"], json!(100.0));
}

/// ISS-MY7V2GMJ-0966A3: invertClip proposal + orthogonal velocity edit keeps velocity.
#[test]
fn invert_clip_survives_velocity_edit() {
    let mut fx = fixture("invert");
    let proposal_id = fx.propose(json!([{ "kind": "invertClip" }]));
    fx.mainline(json!([
        { "kind": "velocity", "noteId": fx.note_id, "velocity": 33 }
    ]));
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(false));
    assert_eq!(fx.merge(&proposal_id)["merged"], json!(true));
    let pool = fx.query(json!(["clip_pool.full"]));
    let notes = pool["clip_pool"][&fx.clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .unwrap_or_else(|| panic!("notes missing: {pool}"));
    let note = notes
        .values()
        .find(|note| note["id"].as_str() == Some(fx.note_id.as_str()))
        .unwrap_or_else(|| panic!("note missing: {pool}"));
    assert_eq!(
        note["velocity"],
        json!(33),
        "mainline velocity kept: {note}"
    );
    // Axis = midpoint of 69..72 => 69 mirrors to 72 (2*70.5-69=72) or 71 with
    // integer axis; either way pitch must have moved off 69.
    assert_ne!(note["pitch"], json!(69), "pitch inverted: {note}");
}

/// ISS-MY86IEG4-D75BAD: single pending proposal saved + reopened must merge;
/// baseCommitMoved must be false when nothing moved (ISS-MY7O052D reopen half).
#[test]
fn saved_pending_proposal_merges_after_reopen() {
    let mut fx = fixture("reopen-merge");
    let section_id = "01MAZZZZZZZZZZZZZZZZZZZZZZ";
    let proposal_id = fx.propose(json!([
        { "kind": "setSection", "section": { "sectionId": section_id, "startTick": 1920,
          "endTick": 3840, "name": "AD-1", "create": true } }
    ]));
    let saved = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    assert_eq!(saved["saved"], json!(true), "{saved}");
    let path = fx.path.clone();
    let dir = fx.dir.clone();
    fx.dir = dir.join("already-moved");
    drop(fx);

    let mut reopened = Domain::new();
    let _ = run_tool(
        &mut reopened,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    let listed = run_tool(&mut reopened, "yeban_list_proposals", json!({}));
    assert_eq!(listed["openCount"], json!(1), "{listed}");
    let entry = &listed["proposals"][0];
    assert_eq!(entry["conflict"], json!(false), "{entry}");
    assert_eq!(entry["baseCommitMoved"], json!(false), "{entry}");
    let merged = run_tool(
        &mut reopened,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert_eq!(merged["baseCommitMoved"], json!(false), "{merged}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// ISS-MY7O052D-DB6B57: undo/redo cursor moves must flip baseCommitMoved.
#[test]
fn base_commit_moved_tracks_undo_redo_cursor() {
    let mut fx = fixture("base-moved");
    // A: direct edit -> undo -> propose -> redo (mainline state moved past base).
    fx.mainline(json!([{ "kind": "transposeClip", "deltaPitch": 2 }]));
    let _ = run_tool(&mut fx.domain, "yeban_undo", json!({}));
    let proposal_id = fx.propose(json!([{ "kind": "transposeClip", "deltaPitch": 12 }]));
    assert_eq!(fx.listed(&proposal_id)["baseCommitMoved"], json!(false));
    let _ = run_tool(&mut fx.domain, "yeban_redo", json!({}));
    let entry = fx.listed(&proposal_id);
    assert_eq!(
        entry["baseCommitMoved"],
        json!(true),
        "redo moved base: {entry}"
    );
    assert_eq!(entry["conflict"], json!(true), "{entry}");
    let rejected = run_result(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(rejected["status"], json!("error"), "{rejected}");
    assert_eq!(
        rejected["error"]["data"]["baseCommitMoved"],
        json!(true),
        "{rejected}"
    );

    // B: propose -> undo past base.
    let mut fx = fixture("base-moved-b");
    let proposal_id = fx.propose(json!([{ "kind": "transposeClip", "deltaPitch": 12 }]));
    assert_eq!(fx.listed(&proposal_id)["baseCommitMoved"], json!(false));
    let _ = run_tool(&mut fx.domain, "yeban_undo", json!({}));
    let entry = fx.listed(&proposal_id);
    assert_eq!(
        entry["baseCommitMoved"],
        json!(true),
        "undo moved base: {entry}"
    );
}

/// True conflict stays loud and nextStep must not replay the same merge.
#[test]
fn true_conflict_next_step_guides_reject_and_repropose() {
    let mut fx = fixture("true-conflict");
    let proposal_id = fx.propose(json!([
        { "kind": "setClipName", "clipId": fx.clip_id, "name": "ProposalName" }
    ]));
    fx.mainline(json!([
        { "kind": "setClipName", "clipId": fx.clip_id, "name": "MainlineName" }
    ]));
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(true));
    let rejected = run_result(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(rejected["status"], json!("error"), "{rejected}");
    let data = &rejected["error"]["data"];
    assert_eq!(data["reason"], json!("proposalConflict"), "{rejected}");
    let next = &data["nextStep"];
    assert_ne!(
        next["tool"],
        json!("yeban_merge_proposal"),
        "nextStep must not replay merge: {rejected}"
    );
    assert!(
        next["action"]
            .as_str()
            .is_some_and(|action| action.contains("reject")),
        "nextStep must guide reject+repropose: {rejected}"
    );
}

/// ISS-MY6TGA8M-FE8425: a stale `setRoutingGain` proposal must not silently
/// land its gain on a different edge when mainline reconnects the same
/// `edgeId` to another destination (with the same old gain, so the model
/// precondition alone would pass).
#[test]
fn stale_routing_gain_proposal_conflicts_when_edge_is_retargeted() {
    let mut fx = fixture("routing-retarget");
    let edge_id = "01J8ZQ000000000000000000E1";
    let aux_a = "01J8ZQ000000000000000000A1";
    let aux_b = "01J8ZQ000000000000000000A2";
    fx.mainline(json!([
        { "kind": "addTrack", "name": "AuxA", "trackKind": "AuxReturn", "trackId": aux_a },
        { "kind": "addTrack", "name": "AuxB", "trackKind": "AuxReturn", "trackId": aux_b },
        { "kind": "connectRouting", "edgeId": edge_id, "sourceNode": fx.track_id,
          "destinationNode": aux_a, "edgeKind": "SendToAux", "gainDb": -6.0 }
    ]));
    let proposal_id = fx.propose(json!([
        { "kind": "setRoutingGain", "edgeId": edge_id, "value": -20.0 }
    ]));
    fx.mainline(json!([
        { "kind": "disconnectRouting", "edgeId": edge_id },
        { "kind": "connectRouting", "edgeId": edge_id, "sourceNode": fx.track_id,
          "destinationNode": aux_b, "edgeKind": "SendToAux", "gainDb": -6.0 }
    ]));
    let entry = fx.listed(&proposal_id);
    assert_eq!(
        entry["conflict"],
        json!(true),
        "must be flagged conflicting: {entry}"
    );
    let refused = run_result(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(refused["status"], json!("error"), "{refused}");
    assert_eq!(refused["error"]["code"], json!("CONFLICT"), "{refused}");
    assert_eq!(
        refused["error"]["data"]["reason"],
        json!("proposalRoutingEdgeRetargeted"),
        "{refused}"
    );
    let project = fx.query(json!(["routing_graph"]));
    let edge = project["routing_graph"]["edges"]
        .as_array()
        .expect("edges")
        .iter()
        .find(|edge| edge["id"] == json!(edge_id))
        .expect("edge");
    assert_eq!(edge["destination_node"], json!(aux_b), "{edge}");
    assert_eq!(
        edge.get("gain_db").cloned().unwrap_or(Value::Null),
        json!(-6.0),
        "{edge}"
    );
}

/// ISS-MY7LCO2C-61F3AD: a proposal that expanded a clip-level transform over
/// the notes existing at proposal time must warn when mainline adds new notes
/// that therefore do not follow the transform.
#[test]
fn clip_transform_proposal_warns_when_mainline_adds_notes() {
    // quantizeClip: only the off-grid note (480 -> 360) emits an op; adding a
    // mainline note at 700 after the proposal must still be disclosed as
    // skipped even though the untouched base note at 0 is not in the ops.
    let mut fx = fixture("clip-transform-quantize");
    let proposal_id = fx.propose(json!([{ "kind": "quantizeClip", "gridTicks": 360 }]));
    fx.mainline(json!([{
        "kind": "add",
        "note": { "pitch": 60, "startTick": 700, "durationTicks": 120, "velocity": 90 }
    }]));
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    let warning = merged["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .find(|w| w["code"] == "proposalClipTransformSkippedNewNotes")
        .unwrap_or_else(|| panic!("missing skipped-new-notes warning: {merged}"));
    assert_eq!(warning["clipId"], json!(fx.clip_id), "{warning}");
    assert_eq!(warning["skippedNoteCount"], json!(1), "{warning}");
    let project = fx.query(json!(["clip_pool.full"]));
    let clip_notes = project["clip_pool"][&fx.clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("notes");
    let new_note_id = clip_notes
        .iter()
        .find(|(_, note)| note["start_tick"] == json!(700))
        .map(|(id, _)| id.clone())
        .expect("mainline-added note");
    assert_eq!(
        warning["skippedNoteIdsSample"],
        json!([new_note_id]),
        "{warning}"
    );
    assert!(
        clip_notes
            .values()
            .any(|note| note["start_tick"] == json!(360)),
        "base off-grid note must be quantized: {clip_notes:?}"
    );
    assert_eq!(
        clip_notes[&new_note_id]["start_tick"],
        json!(700),
        "new note is untouched: {clip_notes:?}"
    );
}

/// ISS-MY7LCO2C-61F3AD: selection-scoped transpose expands to per-note ops;
/// mainline-added notes outside that snapshot must be disclosed as skipped.
#[test]
fn selection_transpose_proposal_warns_for_new_notes() {
    let mut fx = fixture("clip-transform-selection");
    let project = fx.query(json!(["clip_pool.full"]));
    let selection: Vec<Value> = project["clip_pool"][&fx.clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("notes")
        .keys()
        .cloned()
        .map(Value::String)
        .collect();
    let proposal_id = fx.propose(json!([{
        "kind": "transposeClip", "deltaPitch": 12, "noteIds": selection
    }]));
    fx.mainline(json!([{
        "kind": "add",
        "note": { "pitch": 60, "startTick": 960, "durationTicks": 120, "velocity": 90 }
    }]));
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert!(
        merged["warnings"].as_array().is_some_and(|warnings| {
            warnings.iter().any(|warning| {
                warning["code"] == "proposalClipTransformSkippedNewNotes"
                    && warning["clipId"] == json!(fx.clip_id)
                    && warning["skippedNoteCount"] == json!(1)
            })
        }),
        "skipped new note must be disclosed: {merged}"
    );
    let project = fx.query(json!(["clip_pool.full"]));
    let clip_notes = project["clip_pool"][&fx.clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("notes");
    assert_eq!(
        clip_notes[&fx.note_id]["pitch"],
        json!(81),
        "selected base note is transposed: {clip_notes:?}"
    );
    let new_note = clip_notes
        .values()
        .find(|note| note["start_tick"] == json!(960))
        .expect("mainline-added note");
    assert_eq!(
        new_note["pitch"],
        json!(60),
        "new note does not follow the transform: {new_note}"
    );
}

/// Compact `ShiftClipNotes` reads all current notes at apply time, so new
/// mainline notes follow the shift and no skipped-note warning is needed.
#[test]
fn compact_transpose_proposal_has_no_skipped_warning() {
    let mut fx = fixture("clip-transform-compact");
    let proposal_id = fx.propose(json!([{ "kind": "transposeClip", "deltaPitch": 12 }]));
    fx.mainline(json!([{
        "kind": "add",
        "note": { "pitch": 80, "startTick": 960, "durationTicks": 120, "velocity": 90 }
    }]));
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert!(
        !merged["warnings"].as_array().is_some_and(|warnings| {
            warnings
                .iter()
                .any(|warning| warning["code"] == "proposalClipTransformSkippedNewNotes")
        }),
        "compact shift covers new notes, no skip warning: {merged}"
    );
    let project = fx.query(json!(["clip_pool.full"]));
    let clip_notes = project["clip_pool"][&fx.clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("notes");
    let new_note = clip_notes
        .values()
        .find(|note| note["start_tick"] == json!(960))
        .expect("mainline-added note");
    assert_eq!(
        new_note["pitch"],
        json!(92),
        "new note follows compact transpose: {new_note}"
    );
}

/// Control: no mainline-added notes => no skipped-note warning.
#[test]
fn clip_transform_proposal_without_new_notes_has_no_warning() {
    let mut fx = fixture("clip-transform-no-new");
    let proposal_id = fx.propose(json!([{ "kind": "quantizeClip", "gridTicks": 360 }]));
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert!(
        !merged["warnings"].as_array().is_some_and(|warnings| {
            warnings
                .iter()
                .any(|warning| warning["code"] == "proposalClipTransformSkippedNewNotes")
        }),
        "no new notes, no skipped warning: {merged}"
    );
}

/// The recorded transform-clip snapshot survives save/reopen.
#[test]
fn clip_transform_warning_survives_save_reopen() {
    let mut fx = fixture("clip-transform-reopen");
    let track_id = fx.track_id.clone();
    let clip_id = fx.clip_id.clone();
    let proposal_id = fx.propose(json!([{ "kind": "quantizeClip", "gridTicks": 360 }]));
    let saved = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    assert_eq!(saved["saved"], json!(true), "{saved}");
    let path = fx.path.clone();
    let dir = fx.dir.clone();
    fx.dir = dir.join("reopened");
    drop(fx);

    let mut reopened = Domain::new();
    let _ = run_tool(
        &mut reopened,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    let _ = run_tool(
        &mut reopened,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{
                "kind": "add",
                "note": { "pitch": 60, "startTick": 700, "durationTicks": 120, "velocity": 90 }
            }]
        }),
    );
    let merged = run_tool(
        &mut reopened,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert!(
        merged["warnings"].as_array().is_some_and(|warnings| {
            warnings.iter().any(|warning| {
                warning["code"] == "proposalClipTransformSkippedNewNotes"
                    && warning["clipId"] == json!(clip_id)
                    && warning["skippedNoteCount"] == json!(1)
            })
        }),
        "restored proposal must still disclose skipped new note: {merged}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
