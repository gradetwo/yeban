//! Regression tests (T-83, ISS-MY7UGZFW-0CA0A7): a `setLyrics` proposal in
//! `lrcText` (wall-clock) form must keep its absolute times when the mainline
//! tempo changes between propose and merge. Previously the proposal froze
//! ticks converted at propose-time tempo, so merging after `setTempo 60`
//! landed 1s/2s lyrics at 2s/4s (ticks 1920/3840) with conflict=false and
//! no warning. The tick-based `lines` form must stay tick-frozen.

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

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    path: PathBuf,
    track_id: String,
    clip_id: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t83-lrc-retime-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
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
    let track_id = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("seed track")
        .clone();
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "LeadClip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 69, "startTick": 0, "durationTicks": 480, "velocity": 100 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    Fixture {
        domain,
        dir,
        path,
        track_id,
        clip_id,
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

    fn merge(&mut self, proposal_id: &str) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_merge_proposal",
            json!({ "proposalId": proposal_id }),
        )
    }

    fn lyric_ticks(&mut self) -> Vec<u64> {
        let query = run_tool(
            &mut self.domain,
            "yeban_query_project",
            json!({ "fields": ["lyrics"], "limit": 100 }),
        );
        query["project"]["lyrics"]
            .as_array()
            .unwrap_or_else(|| panic!("lyrics missing: {query}"))
            .iter()
            .map(|line| line["start_tick"].as_u64().expect("start_tick"))
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn retime_warnings(merged: &Value) -> Vec<Value> {
    merged["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w["code"] == json!("proposalLyricsRetimed"))
        .collect()
}

/// Propose at 120 BPM (1s = 1920 ticks), mainline drops to 60, merge must
/// land at 960/1920 ticks (still 1s/2s), disclosed via a warning.
#[test]
fn lrc_proposal_keeps_absolute_time_after_tempo_halves() {
    let mut fx = fixture("halve");
    let proposal_id = fx.propose(json!([
        { "kind": "setLyrics", "lrcText": "[00:01.00]one\n[00:02.00]two" }
    ]));
    fx.mainline(json!([{ "kind": "setTempo", "bpm": 60.0 }]));
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert_eq!(
        fx.lyric_ticks(),
        vec![960, 1920],
        "1s/2s lyrics must stay 1s/2s at 60 BPM, merged={merged}"
    );
    assert_eq!(
        retime_warnings(&merged).len(),
        1,
        "retiming must be disclosed: {merged}"
    );
}

/// Propose at 60 BPM, mainline jumps to 240, merge must land at
/// 3840/7680 ticks (still 1s/2s), not the frozen 960/1920 (0.25s/0.5s).
#[test]
fn lrc_proposal_keeps_absolute_time_after_tempo_quadruples() {
    let mut fx = fixture("quad");
    fx.mainline(json!([{ "kind": "setTempo", "bpm": 60.0 }]));
    let proposal_id = fx.propose(json!([
        { "kind": "setLyrics", "lrcText": "[00:01.00]one\n[00:02.00]two" }
    ]));
    fx.mainline(json!([{ "kind": "setTempo", "bpm": 240.0 }]));
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert_eq!(fx.lyric_ticks(), vec![3840, 7680], "merged={merged}");
    assert_eq!(retime_warnings(&merged).len(), 1, "{merged}");
}

/// The tick-based `lines` form is musical-position intent: a mainline tempo
/// change must NOT retime it, and no retime warning may fire.
#[test]
fn lines_proposal_stays_tick_frozen_after_tempo_change() {
    let mut fx = fixture("lines");
    let proposal_id = fx.propose(json!([
        { "kind": "setLyrics", "lines": [
            { "startTick": 1920, "text": "one" },
            { "startTick": 3840, "text": "two" }
        ] }
    ]));
    fx.mainline(json!([{ "kind": "setTempo", "bpm": 60.0 }]));
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert_eq!(fx.lyric_ticks(), vec![1920, 3840], "merged={merged}");
    assert!(retime_warnings(&merged).is_empty(), "{merged}");
}

/// No tempo change (orthogonal mainline move only): lrc ticks land as
/// proposed and no spurious retime warning fires.
#[test]
fn lrc_proposal_without_tempo_change_has_no_retime_warning() {
    let mut fx = fixture("steady");
    let proposal_id = fx.propose(json!([
        { "kind": "setLyrics", "lrcText": "[00:01.00]one\n[00:02.00]two" }
    ]));
    // Orthogonal mainline edit moves the base without touching tempo.
    fx.mainline(json!([{ "kind": "setClipName", "clipId": fx.clip_id, "name": "Renamed" }]));
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert_eq!(fx.lyric_ticks(), vec![1920, 3840], "merged={merged}");
    assert!(retime_warnings(&merged).is_empty(), "{merged}");
}

/// Stored ops from before T-83 have no `lrc_text` field: they must still
/// deserialize (as tick-form), and the new field must round-trip.
#[test]
fn set_lyrics_op_serde_is_backward_compatible() {
    let legacy = json!({
        "SetLyrics": {
            "old_lines": [],
            "new_lines": [{ "start_tick": 1920, "text": "one" }]
        }
    });
    let op: yeban_model::Op = serde_json::from_value(legacy).expect("legacy op");
    match &op {
        yeban_model::Op::SetLyrics { lrc_text, .. } => assert_eq!(*lrc_text, None),
        other => panic!("unexpected op: {other:?}"),
    }
    // Tick-form ops serialize without the new field (byte-stable legacy shape).
    let value = serde_json::to_value(&op).expect("serialize legacy");
    assert!(value["SetLyrics"].get("lrc_text").is_none(), "{value}");

    let with_lrc = yeban_model::Op::SetLyrics {
        old_lines: Vec::new(),
        new_lines: vec![yeban_model::lyrics::LyricLine {
            start_tick: 1920,
            text: "one".to_owned(),
        }],
        lrc_text: Some("[00:01.00]one".to_owned()),
    };
    let round_trip: yeban_model::Op =
        serde_json::from_value(serde_json::to_value(&with_lrc).expect("serialize"))
            .expect("deserialize");
    assert_eq!(round_trip, with_lrc);
}

/// The LRC source must survive save/reopen (`proposals.json`): propose at
/// 120, save, reopen, mainline drops to 60, merge still lands at 1s/2s.
#[test]
fn lrc_proposal_retimes_after_save_and_reopen() {
    let mut fx = fixture("reopen");
    let proposal_id = fx.propose(json!([
        { "kind": "setLyrics", "lrcText": "[00:01.00]one\n[00:02.00]two" }
    ]));
    let saved = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    assert_eq!(saved["saved"], json!(true), "{saved}");
    let (path, dir, track_id, clip_id) = (
        fx.path.clone(),
        fx.dir.clone(),
        fx.track_id.clone(),
        fx.clip_id.clone(),
    );
    fx.dir = dir.join("already-moved");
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
            "ops": [{ "kind": "setTempo", "bpm": 60.0 }],
        }),
    );
    let merged = run_tool(
        &mut reopened,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert_eq!(retime_warnings(&merged).len(), 1, "{merged}");
    let query = run_tool(
        &mut reopened,
        "yeban_query_project",
        json!({ "fields": ["lyrics"], "limit": 100 }),
    );
    let ticks: Vec<u64> = query["project"]["lyrics"]
        .as_array()
        .expect("lyrics")
        .iter()
        .map(|line| line["start_tick"].as_u64().expect("start_tick"))
        .collect();
    assert_eq!(ticks, vec![960, 1920], "{query}");
    let _ = std::fs::remove_dir_all(&dir);
}
