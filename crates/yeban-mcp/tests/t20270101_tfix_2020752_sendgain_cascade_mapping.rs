//! T-FIX-2020752 regressions for SendGain automation lanes and macro mappings:
//! - ISS-MYAFT6XQ-7076AF: removeTrack of an AuxReturn must cascade-delete the
//!   surviving track's SendGain lane AND macro mappings targeting its edge,
//!   disclose both in warnings, survive save/reopen and undo/redo, and refuse
//!   to silently mutate a frozen source track.
//! - ISS-MYAFCCXR-FAB90C: disconnectRouting does the same cascade; warnings
//!   name the macro mapping too, and redo stays clean.
//! - ISS-MYAFCDPW-84BEF6: a macro mapping whose SendGain track_id is not the
//!   edge source is rejected instead of cascading a lane onto the wrong track.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

const T2: &str = "01J8ZQ000000000000000000T2";
const VERB: &str = "01J8ZQ000000000000000000VB";
const EDGE: &str = "01J8ZQ000000000000000000EG";

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn execute_raw(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = execute_raw(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020752-{tag}-{}-{}",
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

fn query_tracks(domain: &mut Domain) -> Value {
    run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    )
}

fn source_track(domain: &mut Domain, source: &str) -> Value {
    query_tracks(domain)["project"]["tracks"][source].clone()
}

fn setup_project(tag: &str, with_t2: bool) -> (Domain, PathBuf, String) {
    let dir = scratch(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    domain.set_now_ms(0);
    run_tool(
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
        .expect("master id")
        .to_owned();
    let source = q["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("non-master track")
        .clone();
    let mut ops = vec![
        json!({ "kind": "addTrack", "name": "Verb", "trackKind": "AuxReturn", "trackId": VERB }),
        json!({
            "kind": "connectRouting",
            "edgeId": EDGE,
            "sourceNode": source,
            "destinationNode": VERB,
            "edgeKind": "SendToAux",
            "gainDb": -6.0
        }),
    ];
    if with_t2 {
        ops.push(json!({ "kind": "addTrack", "name": "T2", "trackKind": "Midi", "trackId": T2 }));
    }
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({ "trackId": source, "autoMerge": true, "ops": ops }),
    );
    let lane = run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": source,
            "lane": "SendGain",
            "edgeId": EDGE,
            "point": { "tick": 0, "value": -12.0 }
        }),
    );
    assert_eq!(lane["applied"], json!(true), "lane create: {lane}");
    let _preset = run_tool(
        &mut domain,
        "yeban_apply_preset",
        json!({ "presetId": "sys:yeban-synth:warm-analog-pad", "trackId": source, "autoMerge": true }),
    );
    if with_t2 {
        let _preset = run_tool(
            &mut domain,
            "yeban_apply_preset",
            json!({ "presetId": "sys:yeban-synth:warm-analog-pad", "trackId": T2, "autoMerge": true }),
        );
    }
    let _mapped = run_tool(
        &mut domain,
        "yeban_set_macro",
        json!({
            "trackId": source,
            "macroIndex": 0,
            "value": 0.5,
            "autoMerge": true,
            "mappings": [{
                "target": { "SendGain": { "track_id": source, "edge_id": EDGE } },
                "depth": 0.25
            }]
        }),
    );
    (domain, path, source)
}

fn has_lane_warning(data: &Value, reason: &str, edge: &str) -> bool {
    data["warnings"].as_array().is_some_and(|warnings| {
        warnings.iter().any(|warning| {
            warning["code"] == json!("automationLaneAffected")
                && warning["reason"] == json!(reason)
                && warning["edgeId"] == json!(edge)
        })
    })
}

fn has_mapping_warning(data: &Value, reason: &str, edge: &str, source: &str) -> bool {
    data["warnings"].as_array().is_some_and(|warnings| {
        warnings.iter().any(|warning| {
            warning["code"] == json!("macroMappingAffected")
                && warning["reason"] == json!(reason)
                && warning["edgeId"] == json!(edge)
                && warning["trackId"] == json!(source)
                && warning["mappingTarget"]
                    .as_str()
                    .is_some_and(|target| target.contains("SendGain"))
        })
    })
}

fn source_has_edge_lane(track: &Value, edge: &str) -> bool {
    track["automation_lanes"].as_array().is_some_and(|lanes| {
        lanes
            .iter()
            .any(|lane| lane["target"]["SendGain"]["edge_id"] == json!(edge))
    })
}

fn source_has_edge_mapping(track: &Value, edge: &str) -> bool {
    track["macros"].as_array().is_some_and(|macros| {
        macros.iter().any(|macro_parameter| {
            macro_parameter["mappings"]
                .as_array()
                .is_some_and(|mappings| {
                    mappings
                        .iter()
                        .any(|mapping| mapping["target"]["SendGain"]["edge_id"] == json!(edge))
                })
        })
    })
}

fn save_reopen(domain: &mut Domain, path: &Path) -> Domain {
    let _saved = run_tool(domain, "yeban_save_project", json!({}));
    let _ = run_tool(domain, "yeban_close_project", json!({ "saveFirst": false }));
    let mut reopened = Domain::new();
    reopened.set_now_ms(0);
    let _opened = run_tool(
        &mut reopened,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    reopened
}

#[test]
fn remove_track_aux_return_cleans_lane_and_mapping_warns_and_survives_undo_redo_reopen() {
    let (mut domain, path, source) = setup_project("remove", false);
    let before = source_track(&mut domain, &source);
    assert!(source_has_edge_lane(&before, EDGE));
    assert!(source_has_edge_mapping(&before, EDGE));

    let preview = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": source,
            "dryRun": true,
            "ops": [{ "kind": "removeTrack", "trackId": VERB }]
        }),
    );
    assert!(
        has_lane_warning(&preview, "sendEdgeTrackRemoved", EDGE),
        "dryRun must disclose lane cascade: {preview}"
    );
    assert!(
        has_mapping_warning(&preview, "sendEdgeTrackRemoved", EDGE, &source),
        "dryRun must disclose macro mapping cascade: {preview}"
    );

    let applied = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": source,
            "autoMerge": true,
            "ops": [{ "kind": "removeTrack", "trackId": VERB }]
        }),
    );
    assert!(
        has_lane_warning(&applied, "sendEdgeTrackRemoved", EDGE),
        "apply must disclose lane cascade: {applied}"
    );
    assert!(
        has_mapping_warning(&applied, "sendEdgeTrackRemoved", EDGE, &source),
        "apply must disclose macro mapping cascade: {applied}"
    );
    let after = source_track(&mut domain, &source);
    assert!(
        !source_has_edge_lane(&after, EDGE),
        "lane must be removed: {after}"
    );
    assert!(
        !source_has_edge_mapping(&after, EDGE),
        "mapping must be removed: {after}"
    );
    let tracks = query_tracks(&mut domain);
    assert!(
        tracks["project"]["tracks"].get(VERB).is_none(),
        "Verb removed"
    );

    // Undo restores edge + lane + macro mapping together; redo removes them
    // together again without leaving dangling state.
    let _ = run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    let undone = query_tracks(&mut domain);
    assert_eq!(
        undone["project"]["tracks"][&source]["macros"], before["macros"],
        "undo restores macro mappings: {undone}"
    );
    assert_eq!(
        undone["project"]["tracks"][&source]["automation_lanes"], before["automation_lanes"],
        "undo restores lane: {undone}"
    );
    assert!(
        undone["project"]["tracks"].get(VERB).is_some(),
        "undo restores Verb"
    );
    let _ = run_tool(&mut domain, "yeban_redo", json!({ "steps": 1 }));
    let redone = source_track(&mut domain, &source);
    assert!(
        !source_has_edge_lane(&redone, EDGE),
        "redo removes lane: {redone}"
    );
    assert!(
        !source_has_edge_mapping(&redone, EDGE),
        "redo removes mapping: {redone}"
    );

    // Removing while clean must not leave a dangling macro mapping: a macro
    // sweep after the cascade must succeed rather than report entityNotFound.
    let _ = run_tool(
        &mut domain,
        "yeban_set_macro",
        json!({ "trackId": source, "macroIndex": 0, "value": 0.6, "autoMerge": true }),
    );

    let mut reopened = save_reopen(&mut domain, &path);
    let persisted = source_track(&mut reopened, &source);
    assert!(
        !source_has_edge_lane(&persisted, EDGE),
        "persisted lane clean: {persisted}"
    );
    assert!(
        !source_has_edge_mapping(&persisted, EDGE),
        "persisted mapping clean: {persisted}"
    );
    let _ = run_tool(
        &mut reopened,
        "yeban_set_macro",
        json!({ "trackId": source, "macroIndex": 0, "value": 0.7, "autoMerge": true }),
    );
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn frozen_source_refuses_remove_track_cascade_and_keeps_state_then_succeeds_after_unfreeze() {
    let (mut domain, path, source) = setup_project("frozen", false);
    let before = source_track(&mut domain, &source);
    let _frozen = run_tool(
        &mut domain,
        "yeban_freeze_track",
        json!({ "trackId": source, "autoMerge": true }),
    );

    for dry_run in [true, false] {
        let refused = execute_raw(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": source,
                "dryRun": dry_run,
                "autoMerge": !dry_run,
                "ops": [{ "kind": "removeTrack", "trackId": VERB }]
            }),
        );
        assert_ne!(
            refused["status"],
            json!("success"),
            "frozen removeTrack must refuse: {refused}"
        );
        let rendered = refused.to_string();
        assert!(
            rendered.contains("RemoveTrack"),
            "refusal names user op: {rendered}"
        );
        assert!(
            rendered.contains("frozen"),
            "refusal states frozen: {rendered}"
        );
        assert!(
            !rendered.contains("SetMacroMappings"),
            "internal cascade op must not leak into frozen refusal: {rendered}"
        );
    }
    let unchanged = query_tracks(&mut domain);
    assert!(
        unchanged["project"]["tracks"].get(VERB).is_some(),
        "Verb untouched"
    );
    assert_eq!(
        unchanged["project"]["tracks"][&source]["automation_lanes"], before["automation_lanes"],
        "frozen source lane untouched"
    );
    assert_eq!(
        unchanged["project"]["tracks"][&source]["macros"], before["macros"],
        "frozen source macro mappings untouched"
    );

    let _ = run_tool(
        &mut domain,
        "yeban_unfreeze_track",
        json!({ "trackId": source, "autoMerge": true }),
    );
    let removed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": source,
            "autoMerge": true,
            "ops": [{ "kind": "removeTrack", "trackId": VERB }]
        }),
    );
    assert!(
        has_mapping_warning(&removed, "sendEdgeTrackRemoved", EDGE, &source),
        "unfrozen remove discloses mapping cascade: {removed}"
    );
    let _ = run_tool(
        &mut domain,
        "yeban_set_macro",
        json!({ "trackId": source, "macroIndex": 0, "value": 0.6, "autoMerge": true }),
    );
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn disconnect_routing_cleans_lane_and_mapping_warns_and_undo_redo_reopen_stay_clean() {
    let (mut domain, path, source) = setup_project("disconnect", false);
    let before = source_track(&mut domain, &source);
    assert!(source_has_edge_lane(&before, EDGE));
    assert!(source_has_edge_mapping(&before, EDGE));

    let disconnected = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": source,
            "autoMerge": true,
            "ops": [{ "kind": "disconnectRouting", "edgeId": EDGE }]
        }),
    );
    assert!(
        has_lane_warning(&disconnected, "edgeDisconnected", EDGE),
        "disconnect must disclose lane: {disconnected}"
    );
    assert!(
        has_mapping_warning(&disconnected, "edgeDisconnected", EDGE, &source),
        "disconnect must disclose macro mapping: {disconnected}"
    );
    let after = source_track(&mut domain, &source);
    assert!(!source_has_edge_lane(&after, EDGE), "lane removed: {after}");
    assert!(
        !source_has_edge_mapping(&after, EDGE),
        "mapping removed: {after}"
    );

    // Undo restores edge/lane/mapping; redo cleans all three again.
    let _ = run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    let undone = query_tracks(&mut domain);
    assert_eq!(
        undone["project"]["tracks"][&source]["macros"], before["macros"],
        "undo restores mapping: {undone}"
    );
    assert_eq!(
        undone["project"]["tracks"][&source]["automation_lanes"], before["automation_lanes"],
        "undo restores lane: {undone}"
    );
    let _ = run_tool(&mut domain, "yeban_redo", json!({ "steps": 1 }));
    let redone = source_track(&mut domain, &source);
    assert!(
        !source_has_edge_lane(&redone, EDGE),
        "redo remains lane-clean: {redone}"
    );
    assert!(
        !source_has_edge_mapping(&redone, EDGE),
        "redo remains mapping-clean: {redone}"
    );
    let _ = run_tool(
        &mut domain,
        "yeban_set_macro",
        json!({ "trackId": source, "macroIndex": 0, "value": 0.6, "autoMerge": true }),
    );

    let mut reopened = save_reopen(&mut domain, &path);
    let persisted = source_track(&mut reopened, &source);
    assert!(
        !source_has_edge_lane(&persisted, EDGE),
        "persisted lane clean: {persisted}"
    );
    assert!(
        !source_has_edge_mapping(&persisted, EDGE),
        "persisted mapping clean: {persisted}"
    );
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn wrong_track_send_gain_macro_mapping_is_rejected_without_cascading_lane() {
    let (mut domain, path, source) = setup_project("wrong-track", true);
    let before = query_tracks(&mut domain);
    let wrong = execute_raw(
        &mut domain,
        "yeban_set_macro",
        json!({
            "trackId": T2,
            "macroIndex": 0,
            "value": 0.5,
            "autoMerge": true,
            "mappings": [{
                "target": { "SendGain": { "track_id": T2, "edge_id": EDGE } },
                "depth": 0.25
            }]
        }),
    );
    assert_ne!(
        wrong["status"],
        json!("success"),
        "wrong-track mapping must reject: {wrong}"
    );
    let rendered = wrong.to_string();
    assert!(
        rendered.contains("SendGain"),
        "error names SendGain: {rendered}"
    );
    assert!(
        rendered.contains("source_node") || rendered.contains("sourceNode"),
        "error explains edge ownership: {rendered}"
    );
    let after = query_tracks(&mut domain);
    assert_eq!(before, after, "rejected mapping must not mutate project");
    assert!(
        !serde_json::to_string(&after["project"]["tracks"][T2])
            .unwrap()
            .contains(EDGE),
        "no cascade lane may land on T2 for rejected mapping"
    );
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
    let _ = source;
}
