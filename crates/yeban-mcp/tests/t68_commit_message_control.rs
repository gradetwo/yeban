//! Regression tests (T-68, ISS-MY7MVO47-6BBF34): commit-message-like
//! parameters must reject C0 control / zero-width / bidi invisible
//! characters loudly instead of persisting them into commit history
//! (terminal/log injection). Covers `commitMessage`
//! (yeban_merge_proposal), every `mergeCommitMessage` entry surface
//! (propose autoMerge, gesture end, phase-align), and reject `reason`.
//! Empty/whitespace behaviour is unchanged; normal unicode passes.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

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

/// Find `key` anywhere in a nested JSON value (fault payloads nest).
fn find_key<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map
            .get(key)
            .or_else(|| map.values().find_map(|child| find_key(child, key))),
        Value::Array(items) => items.iter().find_map(|child| find_key(child, key)),
        _ => None,
    }
}

fn assert_control_rejected(value: &Value, field: &str) {
    assert_ne!(value["status"], json!("success"), "must reject: {value}");
    assert_eq!(
        find_key(value, "reason"),
        Some(&json!("parameterMustBeNonEmpty")),
        "reason must mirror the name guard: {value}"
    );
    assert_eq!(
        find_key(value, "field"),
        Some(&json!(field)),
        "field must name the actual parameter: {value}"
    );
}

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    track_id: String,
    other_track_id: String,
    clip_id: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t68-{tag}-{}-{}",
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
    let mut track_ids: Vec<String> = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    track_ids.sort();
    let track_id = track_ids[0].clone();
    let other_track_id = track_ids[1].clone();
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "T68Clip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 100 } }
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
        track_id,
        other_track_id,
        clip_id,
    }
}

impl Fixture {
    /// Create an open proposal (transpose +1) and return its id.
    fn open_proposal(&mut self) -> String {
        let data = run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id,
                "clipId": self.clip_id,
                "autoMerge": false,
                "ops": [{ "kind": "transposeClip", "deltaPitch": 1 }]
            }),
        );
        data["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const BAD_MESSAGES: [&str; 8] = [
    "bad\u{0}nul",
    "bad\u{1b}[31mred",
    "line one\nline two",
    "tab\there",
    "carriage\rreturn",
    "zero\u{200b}width",
    "bel\u{7}bell",
    "bidi\u{202e}override",
];

#[test]
fn merge_commit_message_rejects_control_chars() {
    let mut fx = fixture("merge");
    let proposal_id = fx.open_proposal();
    for bad in BAD_MESSAGES {
        let value = run_result(
            &mut fx.domain,
            "yeban_merge_proposal",
            json!({ "proposalId": proposal_id, "commitMessage": bad }),
        );
        assert_control_rejected(&value, "commitMessage");
    }
    // Empty/whitespace behaviour unchanged.
    let value = run_result(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "   " }),
    );
    assert_control_rejected(&value, "commitMessage");
    // Proposal stayed open through every rejection; a normal
    // CJK + emoji message still merges.
    let _ = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id, "commitMessage": "合并副歌 🎵 transpose +1" }),
    );
}

#[test]
fn reject_reason_rejects_control_chars() {
    let mut fx = fixture("reject");
    let proposal_id = fx.open_proposal();
    for bad in BAD_MESSAGES {
        let value = run_result(
            &mut fx.domain,
            "yeban_reject_proposal",
            json!({ "proposalId": proposal_id, "reason": bad }),
        );
        assert_control_rejected(&value, "reason");
    }
    let _ = run_tool(
        &mut fx.domain,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "不需要这次移调" }),
    );
}

#[test]
fn auto_merge_commit_message_rejects_control_chars() {
    let mut fx = fixture("automerge");
    let before = fx.domain.commit_count();
    for bad in BAD_MESSAGES {
        let value = run_result(
            &mut fx.domain,
            "yeban_edit_notes",
            json!({
                "trackId": fx.track_id,
                "clipId": fx.clip_id,
                "autoMerge": true,
                "mergeCommitMessage": bad,
                "ops": [{ "kind": "transposeClip", "deltaPitch": 1 }]
            }),
        );
        assert_control_rejected(&value, "mergeCommitMessage");
    }
    assert_eq!(
        fx.domain.commit_count(),
        before,
        "rejected autoMerge must not write history"
    );
    let _ = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id,
            "clipId": fx.clip_id,
            "autoMerge": true,
            "mergeCommitMessage": "自动合并 🎹",
            "ops": [{ "kind": "transposeClip", "deltaPitch": 1 }]
        }),
    );
}

#[test]
fn gesture_end_merge_commit_message_rejects_control_chars_before_mutation() {
    let mut fx = fixture("gesture");
    let _ = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id,
            "clipId": fx.clip_id,
            "autoMerge": true,
            "gestureId": "drag-t68",
            "gesturePhase": "move",
            "ops": [{ "kind": "shiftClip", "deltaTick": 24 }]
        }),
    );
    let before = fx.domain.commit_count();
    let value = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id,
            "clipId": fx.clip_id,
            "autoMerge": true,
            "gestureId": "drag-t68",
            "gesturePhase": "end",
            "mergeCommitMessage": "drag\u{1b}[2Jdone",
            "ops": []
        }),
    );
    assert_control_rejected(&value, "mergeCommitMessage");
    assert_eq!(
        fx.domain.commit_count(),
        before,
        "rejected gesture end must not write history"
    );
    // Gesture buffer survived the rejection: ending cleanly commits.
    let data = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id,
            "clipId": fx.clip_id,
            "autoMerge": true,
            "gestureId": "drag-t68",
            "gesturePhase": "end",
            "mergeCommitMessage": "拖拽完成",
            "ops": []
        }),
    );
    assert_eq!(data["gesture"]["committed"], json!(true), "{data}");
}

#[test]
fn phase_align_merge_commit_message_rejects_control_chars() {
    let mut fx = fixture("phase-align");
    let value = run_result(
        &mut fx.domain,
        "yeban_auto_align_tracks",
        json!({
            "referenceTrackId": fx.track_id,
            "targetTrackId": fx.other_track_id,
            "apply": false,
            "autoMerge": true,
            "mergeCommitMessage": "align\u{0}bad"
        }),
    );
    assert_control_rejected(&value, "mergeCommitMessage");
}

#[test]
fn freeze_move_and_fast_edit_merge_commit_message_reject_c0_bidi() {
    const BAD: &str = "x\u{7}\u{202e}y";

    let mut freeze = fixture("freeze-guard");
    let before = freeze.domain.commit_count();
    let value = run_result(
        &mut freeze.domain,
        "yeban_freeze_track",
        json!({
            "trackId": freeze.track_id,
            "autoMerge": true,
            "mergeCommitMessage": BAD
        }),
    );
    assert_control_rejected(&value, "mergeCommitMessage");
    assert_eq!(freeze.domain.commit_count(), before);

    let mut mv = fixture("move-guard");
    let before = mv.domain.commit_count();
    let value = run_result(
        &mut mv.domain,
        "yeban_move_track",
        json!({
            "trackId": mv.track_id,
            "newIndex": 1,
            "autoMerge": true,
            "mergeCommitMessage": BAD
        }),
    );
    assert_control_rejected(&value, "mergeCommitMessage");
    assert_eq!(mv.domain.commit_count(), before);

    let mut fast = fixture("fast-edit-guard");
    let before = fast.domain.commit_count();
    let value = run_result(
        &mut fast.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fast.track_id,
            "clipId": fast.clip_id,
            "autoMerge": true,
            "mergeCommitMessage": BAD,
            "ops": [],
            "placement": { "kind": "add", "startTick": 1920, "durationTicks": 480 }
        }),
    );
    assert_control_rejected(&value, "mergeCommitMessage");
    assert_eq!(
        fast.domain.commit_count(),
        before,
        "rejected fast autoMerge must not write history"
    );
}
