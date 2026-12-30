//! Regression tests (ISS-MYACNM8Z-6A6366): pending proposal `opSummary`
//! entries for placement/track mute, section, scene and lyrics must carry
//! their targets and values, not bare op names, so a reviewer can tell
//! mute-all from unmute-all and see the section/scene/lyrics change before
//! merging.

use std::path::PathBuf;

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
        "yeban-pending-opsummary-{tag}-{}-{}",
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
    tracks: Vec<String>,
    placements: Vec<String>,
}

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
    let mut pairs: Vec<(String, String)> = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .iter()
        .filter(|(id, _)| id.as_str() != master)
        .map(|(id, val)| {
            let placement = val["clips"]
                .as_object()
                .expect("clips")
                .keys()
                .next()
                .cloned()
                .expect("seeded placement");
            (id.clone(), placement)
        })
        .collect();
    pairs.sort();
    assert_eq!(pairs.len(), 2, "seeded tracks: {query}");
    let (tracks, placements) = pairs.into_iter().unzip();
    Fixture {
        domain,
        dir,
        tracks,
        placements,
    }
}

impl Fixture {
    fn edit(&mut self, auto_merge: bool, ops: Value) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({ "trackId": self.tracks[0], "autoMerge": auto_merge, "ops": ops }),
        )
    }

    fn pending_summary(&mut self, proposal_id: &str) -> Vec<Value> {
        let listed = run_tool(&mut self.domain, "yeban_list_proposals", json!({}));
        let entry = listed["proposals"]
            .as_array()
            .expect("proposals")
            .iter()
            .find(|entry| entry["proposalId"].as_str() == Some(proposal_id))
            .unwrap_or_else(|| panic!("proposal not listed: {listed}"))
            .clone();
        entry["opSummary"].as_array().expect("opSummary").clone()
    }
}

#[test]
fn pending_opsummary_carries_mute_section_scene_lyrics_targets_and_values() {
    let mut fx = fixture("batch");
    let section_id = "01MAZZZZZZZZZZZZZZZZZZZZZZ";
    let scene_id = "01MBZZZZZZZZZZZZZZZZZZZZZZ";
    // Existing section so the pending op is a rename + move.
    let _ = fx.edit(
        true,
        json!([{ "kind": "setSection", "section": { "sectionId": section_id,
                 "startTick": 0, "endTick": 1920, "name": "Verse", "create": true } }]),
    );

    let long_line = "x".repeat(100);
    let proposed = fx.edit(
        false,
        json!([
            { "kind": "setClipPlacementMuted", "trackId": fx.tracks[0],
              "placementIds": [fx.placements[0]], "muted": true },
            { "kind": "setClipPlacementMuted", "trackId": fx.tracks[1],
              "placementIds": [fx.placements[1]], "muted": true },
            { "kind": "setTrackMute", "trackIds": fx.tracks, "value": true },
            { "kind": "setSection", "section": { "sectionId": section_id,
              "name": "Chorus", "startTick": 1920, "endTick": 3840 } },
            { "kind": "setScene", "scene": { "sceneId": scene_id,
              "name": "Drop", "tempo": 128.0, "create": true } },
            { "kind": "setLyrics", "lines": [
                { "startTick": 0, "text": "hello" },
                { "startTick": 1920, "text": long_line }
            ] }
        ]),
    );
    let proposal_id = proposed["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("proposalId missing: {proposed}"))
        .to_owned();
    let summary = fx.pending_summary(&proposal_id);
    assert_eq!(summary.len(), 7, "{summary:?}");

    for index in 0..2 {
        let item = &summary[index];
        assert_eq!(item["op"], json!("SetClipPlacementMuted"), "{item}");
        assert_eq!(item["track_id"], json!(fx.tracks[index]), "{item}");
        assert_eq!(item["placement_id"], json!(fx.placements[index]), "{item}");
        assert_eq!(item["oldMuted"], json!(false), "{item}");
        assert_eq!(item["newMuted"], json!(true), "{item}");
    }
    for index in 0..2 {
        let item = &summary[2 + index];
        assert_eq!(item["op"], json!("SetTrackMute"), "{item}");
        assert_eq!(item["track_id"], json!(fx.tracks[index]), "{item}");
        assert_eq!(item["oldMute"], json!(false), "{item}");
        assert_eq!(item["newMute"], json!(true), "{item}");
    }

    let section = &summary[4];
    assert_eq!(section["op"], json!("SetSection"), "{section}");
    assert_eq!(section["section_id"], json!(section_id), "{section}");
    assert_eq!(section["created"], json!(false), "{section}");
    assert_eq!(section["name"], json!("Chorus"), "{section}");
    assert_eq!(section["oldName"], json!("Verse"), "{section}");
    assert_eq!(section["startTick"], json!(1920), "{section}");
    assert_eq!(section["endTick"], json!(3840), "{section}");
    assert_eq!(section["oldStartTick"], json!(0), "{section}");
    assert_eq!(section["oldEndTick"], json!(1920), "{section}");

    let scene = &summary[5];
    assert_eq!(scene["op"], json!("SetScene"), "{scene}");
    assert_eq!(scene["scene_id"], json!(scene_id), "{scene}");
    assert_eq!(scene["created"], json!(true), "{scene}");
    assert_eq!(scene["name"], json!("Drop"), "{scene}");
    assert_eq!(scene["tempo"], json!(128.0), "{scene}");

    let lyrics = &summary[6];
    assert_eq!(lyrics["op"], json!("SetLyrics"), "{lyrics}");
    assert_eq!(lyrics["lineCount"], json!(2), "{lyrics}");
    assert_eq!(lyrics["oldLineCount"], json!(0), "{lyrics}");
    let lines = lyrics["lines"].as_array().expect("lyric lines");
    assert_eq!(lines.len(), 2, "{lyrics}");
    assert_eq!(lines[0]["startTick"], json!(0), "{lyrics}");
    assert_eq!(lines[0]["text"], json!("hello"), "{lyrics}");
    assert_eq!(lines[1]["startTick"], json!(1920), "{lyrics}");
    assert_eq!(
        lines[1]["text"].as_str().expect("text").chars().count(),
        80,
        "long lyric text must be bounded: {lyrics}"
    );
    assert_eq!(lines[1]["textTruncated"], json!(true), "{lyrics}");

    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn pending_opsummary_distinguishes_unmute_and_bounds_lyric_lines() {
    let mut fx = fixture("unmute");
    let scene_id = "01MBZZZZZZZZZZZZZZZZZZZZZZ";
    // Mainline: mute both tracks and create a scene with a tempo.
    let _ = fx.edit(
        true,
        json!([
            { "kind": "setTrackMute", "trackIds": fx.tracks, "value": true },
            { "kind": "setScene", "scene": { "sceneId": scene_id,
              "name": "Intro", "tempo": 90.0, "create": true } }
        ]),
    );

    let lines: Vec<Value> = (0..10)
        .map(|i| json!({ "startTick": i * 960, "text": format!("line {i}") }))
        .collect();
    let proposed = fx.edit(
        false,
        json!([
            { "kind": "setTrackMute", "trackIds": fx.tracks, "value": false },
            { "kind": "setScene", "scene": { "sceneId": scene_id,
              "name": "Outro", "tempo": 100.0 } },
            { "kind": "setLyrics", "lines": lines }
        ]),
    );
    let proposal_id = proposed["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("proposalId missing: {proposed}"))
        .to_owned();
    let summary = fx.pending_summary(&proposal_id);
    assert_eq!(summary.len(), 4, "{summary:?}");

    for index in 0..2 {
        let item = &summary[index];
        assert_eq!(item["op"], json!("SetTrackMute"), "{item}");
        assert_eq!(item["track_id"], json!(fx.tracks[index]), "{item}");
        assert_eq!(item["oldMute"], json!(true), "{item}");
        assert_eq!(item["newMute"], json!(false), "{item}");
    }

    let scene = &summary[2];
    assert_eq!(scene["op"], json!("SetScene"), "{scene}");
    assert_eq!(scene["scene_id"], json!(scene_id), "{scene}");
    assert_eq!(scene["created"], json!(false), "{scene}");
    assert_eq!(scene["name"], json!("Outro"), "{scene}");
    assert_eq!(scene["oldName"], json!("Intro"), "{scene}");
    assert_eq!(scene["tempo"], json!(100.0), "{scene}");
    assert_eq!(scene["oldTempo"], json!(90.0), "{scene}");

    let lyrics = &summary[3];
    assert_eq!(lyrics["op"], json!("SetLyrics"), "{lyrics}");
    assert_eq!(lyrics["lineCount"], json!(10), "{lyrics}");
    assert_eq!(lyrics["linesTruncated"], json!(true), "{lyrics}");
    let shown = lyrics["lines"].as_array().expect("lyric lines");
    assert_eq!(shown.len(), 8, "{lyrics}");
    assert_eq!(shown[0]["text"], json!("line 0"), "{lyrics}");
    assert_eq!(shown[7]["startTick"], json!(7 * 960), "{lyrics}");

    let _ = std::fs::remove_dir_all(&fx.dir);
}
