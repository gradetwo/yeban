//! T-FIX-2021078 (ISS-MYBYPA1Q-F15221): MusicXML export cannot carry
//! placement cues, so it must disclose the loss via the shared unsupported
//! account (`placement-cues-not-exported` + count) and `cuesOmitted`; cue-less
//! projects must stay warning-free.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

const CUE_LOSS_KEY: &str = "placement-cues-not-exported";

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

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
        "yeban-tfix-2021078-{tag}-{}-{}",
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

fn new_project(tag: &str) -> (Domain, PathBuf, String) {
    let dir = scratch_dir(tag);
    let mut domain = Domain::new();
    let created = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": dir.join("proj.yeban").to_string_lossy(),
            "create": true,
            "bpm": 120,
            "seed": { "trackCount": 1 }
        }),
    );
    let queried = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = queried["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id");
    let track_id = queried["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .cloned()
        .or_else(|| {
            created["tracks"].as_array().and_then(|tracks| {
                tracks
                    .iter()
                    .find_map(|track| track["trackId"].as_str().map(str::to_owned))
            })
        })
        .expect("non-master track id");
    (domain, dir, track_id)
}

fn add_placement(domain: &mut Domain, track_id: &str, start_tick: u64, pitch: u8) -> String {
    let created = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": format!("Clip {pitch}"),
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": pitch, "startTick": 0, "durationTicks": 480, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": start_tick, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let project = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    )["project"]
        .clone();
    project["tracks"][track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find_map(|(pid, placement)| (placement["clip_id"] == json!(clip_id)).then(|| pid.clone()))
        .expect("placement id")
}

fn set_cue(
    domain: &mut Domain,
    track_id: &str,
    placement_id: &str,
    number: &str,
    name: &str,
    notes: &str,
    standby: bool,
) {
    let _ = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setPlacementCue",
                "trackId": track_id,
                "placementId": placement_id,
                "number": number,
                "name": name,
                "notes": notes,
                "standby": standby
            }]
        }),
    );
}

fn assert_cue_loss(data: &Value, expected: u64) {
    let unsupported = data["unsupported"]
        .as_array()
        .unwrap_or_else(|| panic!("unsupported array missing: {data}"));
    assert!(
        unsupported.iter().any(|v| v == CUE_LOSS_KEY),
        "MusicXML must disclose {CUE_LOSS_KEY}: {data}"
    );
    assert_eq!(
        data["unsupportedCounts"][CUE_LOSS_KEY], expected,
        "unsupportedCounts must count omitted cues: {data}"
    );
    assert_eq!(
        data["cuesOmitted"], expected,
        "cuesOmitted must equal omitted placement cue count: {data}"
    );
}

fn assert_no_cue_loss(data: &Value) {
    let unsupported = data["unsupported"]
        .as_array()
        .unwrap_or_else(|| panic!("unsupported array missing: {data}"));
    assert!(
        !unsupported.iter().any(|v| v == CUE_LOSS_KEY),
        "cue-less project must not report {CUE_LOSS_KEY}: {data}"
    );
    assert!(
        data["unsupportedCounts"].get(CUE_LOSS_KEY).is_none(),
        "cue-less unsupportedCounts must omit {CUE_LOSS_KEY}: {data}"
    );
    assert_eq!(
        data["cuesOmitted"], 0,
        "cue-less project cuesOmitted must be 0: {data}"
    );
}

#[test]
fn musicxml_discloses_omitted_placement_cues_without_false_positive() {
    let (mut domain, dir, track_id) = new_project("cue-disclosure");
    let placement_id = add_placement(&mut domain, &track_id, 0, 60);

    let no_cue = run_tool(&mut domain, "yeban_export_musicxml", json!({}));
    assert_no_cue_loss(&no_cue);
    assert!(
        !no_cue["content"]
            .as_str()
            .unwrap_or_default()
            .contains("Intro"),
        "no-cue export must not invent cue text: {no_cue}"
    );

    set_cue(
        &mut domain,
        &track_id,
        &placement_id,
        "1",
        "Intro",
        "Cue notes for opening",
        true,
    );

    let inline = run_tool(&mut domain, "yeban_export_musicxml", json!({}));
    assert_cue_loss(&inline, 1);
    let xml = inline["content"].as_str().expect("MusicXML content");
    assert!(
        !xml.contains("Intro"),
        "MusicXML cannot carry cue name: {inline}"
    );
    assert!(
        !xml.contains("Cue notes for opening"),
        "MusicXML cannot carry cue notes: {inline}"
    );

    let cue_sheet = run_tool(
        &mut domain,
        "yeban_export_musicxml",
        json!({ "format": "cueSheetText" }),
    );
    let sheet_text = cue_sheet["content"].as_str().expect("cue sheet text");
    assert!(
        sheet_text.contains("#1 | Intro") && sheet_text.contains("standby=true"),
        "cue sheet control must still carry the cue: {cue_sheet}"
    );
    assert!(
        sheet_text.contains("Cue notes for opening"),
        "cue sheet control must carry cue notes: {cue_sheet}"
    );

    let landed = run_tool(
        &mut domain,
        "yeban_export_musicxml",
        json!({
            "path": dir.join("out.musicxml").to_string_lossy()
        }),
    );
    assert_eq!(landed["landed"], json!(true), "{landed}");
    assert_cue_loss(&landed, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn musicxml_cue_omitted_count_tracks_multiple_placement_cues() {
    let (mut domain, dir, track_id) = new_project("cue-count");
    let p1 = add_placement(&mut domain, &track_id, 0, 60);
    let p2 = add_placement(&mut domain, &track_id, 1920, 64);
    set_cue(&mut domain, &track_id, &p1, "1", "Intro", "open", true);
    set_cue(&mut domain, &track_id, &p2, "2", "Outro", "close", false);

    let exported = run_tool(&mut domain, "yeban_export_musicxml", json!({}));
    assert_cue_loss(&exported, 2);
    let xml = exported["content"].as_str().expect("MusicXML content");
    assert!(
        !xml.contains("Intro") && !xml.contains("Outro"),
        "{exported}"
    );

    let cleared = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "number": null, "name": null, "notes": null, "standby": false, "overwrite": true },
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "number": null, "name": null, "notes": null, "standby": false, "overwrite": true }
            ]
        }),
    );
    assert_eq!(cleared["merge"]["appliedOps"], json!(2), "{cleared}");
    let after = run_tool(&mut domain, "yeban_export_musicxml", json!({}));
    assert_no_cue_loss(&after);
    let _ = std::fs::remove_dir_all(&dir);
}
