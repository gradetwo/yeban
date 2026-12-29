//! Regression tests (T-FIX-2020313): MCP note dragging must coalesce.
//!
//! Before: `transposeClip` expanded to N `MoveNote` ops stored twice per
//! step (proposal + merge commit); a 16384-note clip dragged 60 steps
//! grew history by 120 commits and made the archive unsavable
//! (history.dag 539MB > 256MiB entry gate). Now whole-clip shift is one
//! compact `ShiftClipNotes` op and `gestureId`/`gesturePhase` coalesces
//! a whole drag into one proposal + one merge commit.

use std::path::PathBuf;
use std::str::FromStr as _;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::EntityId;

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

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    track_id: String,
    clip_id: String,
    note_ids: Vec<String>,
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "yeban-gesture-drag-{tag}-{}-{}",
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
            "clipName": "DragClip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 100 } },
                { "kind": "add", "note": { "pitch": 64, "startTick": 480, "durationTicks": 480, "velocity": 90 } },
                { "kind": "add", "note": { "pitch": 67, "startTick": 960, "durationTicks": 480, "velocity": 80 } },
                { "kind": "add", "note": { "pitch": 72, "startTick": 1440, "durationTicks": 480, "velocity": 70 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let note_ids = created["addedNotes"]
        .as_array()
        .expect("addedNotes")
        .iter()
        .map(|note| note["noteId"].as_str().expect("noteId").to_owned())
        .collect();
    Fixture {
        domain,
        dir,
        track_id,
        clip_id,
        note_ids,
    }
}

impl Fixture {
    /// (start_tick, pitch) per note, sorted by start.
    fn notes(&self) -> Vec<(u64, u8)> {
        let clip_id = EntityId::from_str(&self.clip_id).expect("clip id");
        let project = self.domain.active_project().expect("active project");
        let notes = project
            .clip_pool
            .get(&clip_id)
            .and_then(|clip| clip.content.notes())
            .expect("midi clip");
        let mut out: Vec<(u64, u8)> = notes
            .values()
            .map(|note| (note.start_tick, note.pitch))
            .collect();
        out.sort();
        out
    }

    fn edit(&mut self, extra: Value, ops: Value) -> Value {
        let mut args = json!({
            "trackId": self.track_id,
            "clipId": self.clip_id,
            "autoMerge": true,
            "ops": ops,
        });
        if let (Some(dst), Some(src)) = (args.as_object_mut(), extra.as_object()) {
            for (key, value) in src {
                dst.insert(key.clone(), value.clone());
            }
        }
        run_tool(&mut self.domain, "yeban_edit_notes", args)
    }

    fn gesture(&mut self, id: &str, phase: &str, ops: Value) -> Value {
        self.edit(json!({ "gestureId": id, "gesturePhase": phase }), ops)
    }

    fn all_proposal_op_kinds(&self) -> Vec<Vec<&'static str>> {
        self.domain
            .proposal_ids()
            .iter()
            .map(|id| {
                self.domain
                    .proposal(id)
                    .expect("proposal")
                    .ops
                    .iter()
                    .map(|stamped| stamped.op.name())
                    .collect()
            })
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn transpose_clip_compiles_to_one_compact_op() {
    let mut fx = fixture("transpose");
    let before = fx.domain.commit_count();
    fx.edit(
        json!({}),
        json!([{ "kind": "transposeClip", "deltaPitch": 2 }]),
    );
    assert_eq!(fx.domain.commit_count(), before + 2);
    assert_eq!(fx.notes(), vec![(0, 62), (480, 66), (960, 69), (1440, 74)]);
    assert!(
        fx.all_proposal_op_kinds()
            .iter()
            .any(|kinds| kinds == &vec!["ShiftClipNotes"]),
        "whole-clip transpose must be one ShiftClipNotes op: {:?}",
        fx.all_proposal_op_kinds()
    );
    // One undo reverts the whole transpose.
    run_tool(&mut fx.domain, "yeban_undo", json!({}));
    assert_eq!(fx.notes(), vec![(0, 60), (480, 64), (960, 67), (1440, 72)]);
}

#[test]
fn shift_clip_moves_time_and_pitch_in_one_op() {
    let mut fx = fixture("shift");
    fx.edit(
        json!({}),
        json!([{ "kind": "shiftClip", "deltaTick": 240, "deltaPitch": -1 }]),
    );
    assert_eq!(
        fx.notes(),
        vec![(240, 59), (720, 63), (1200, 66), (1680, 71)]
    );
    assert!(
        fx.all_proposal_op_kinds()
            .iter()
            .any(|kinds| kinds == &vec!["ShiftClipNotes"])
    );
    // Selection shift still expands per note.
    fx.edit(
        json!({}),
        json!([{
            "kind": "shiftClip", "deltaTick": 10,
            "noteIds": [fx.note_ids[0], fx.note_ids[1]]
        }]),
    );
    assert!(
        fx.all_proposal_op_kinds()
            .iter()
            .any(|kinds| kinds == &vec!["MoveNote", "MoveNote"]),
        "selection shift expands: {:?}",
        fx.all_proposal_op_kinds()
    );
}

#[test]
fn gesture_drag_coalesces_into_one_commit_pair() {
    let mut fx = fixture("gesture");
    let before = fx.domain.commit_count();
    for step in 0..10 {
        let data = fx.gesture(
            "drag-1",
            "move",
            json!([{ "kind": "shiftClip", "deltaTick": 48, "deltaPitch": 0 }]),
        );
        assert_eq!(data["gesture"]["steps"], json!(step + 1));
        assert_eq!(data["gesture"]["committed"], json!(false));
        assert_eq!(
            fx.domain.commit_count(),
            before,
            "move steps must not write history"
        );
    }
    // Preview is visible before end.
    assert_eq!(fx.notes()[0], (480, 60));
    let data = fx.gesture("drag-1", "end", json!([]));
    assert_eq!(data["gesture"]["committed"], json!(true));
    assert_eq!(data["gesture"]["composedOps"], json!(1));
    assert_eq!(
        fx.domain.commit_count(),
        before + 2,
        "whole drag = one proposal + one merge commit"
    );
    assert_eq!(fx.notes()[0], (480, 60));
    // One undo reverts the entire drag; redo reapplies it.
    run_tool(&mut fx.domain, "yeban_undo", json!({}));
    assert_eq!(fx.notes()[0], (0, 60));
    run_tool(&mut fx.domain, "yeban_redo", json!({}));
    assert_eq!(fx.notes()[0], (480, 60));
}

#[test]
fn gesture_cancel_and_zero_net_write_no_history() {
    let mut fx = fixture("cancel");
    let before = fx.domain.commit_count();
    for _ in 0..3 {
        fx.gesture(
            "drag-x",
            "move",
            json!([{ "kind": "transposeClip", "deltaPitch": 1 }]),
        );
    }
    assert_eq!(fx.notes()[0], (0, 63));
    let data = fx.gesture("drag-x", "cancel", json!([]));
    assert_eq!(data["gesture"]["committed"], json!(false));
    assert_eq!(fx.notes()[0], (0, 60));
    assert_eq!(fx.domain.commit_count(), before);

    // Drag out and back to the start: end writes nothing.
    fx.gesture(
        "drag-y",
        "move",
        json!([{ "kind": "transposeClip", "deltaPitch": 1 }]),
    );
    fx.gesture(
        "drag-y",
        "move",
        json!([{ "kind": "transposeClip", "deltaPitch": -1 }]),
    );
    let data = fx.gesture("drag-y", "end", json!([]));
    assert_eq!(data["gesture"]["committed"], json!(false));
    assert_eq!(fx.domain.commit_count(), before);
    assert_eq!(fx.notes()[0], (0, 60));
}

#[test]
fn gesture_guards_reject_interleaved_writes() {
    let mut fx = fixture("guard");
    fx.gesture(
        "drag-g",
        "move",
        json!([{ "kind": "shiftClip", "deltaTick": 24 }]),
    );
    // Non-gesture edit during gesture: loud reject.
    let value = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id, "clipId": fx.clip_id, "autoMerge": true,
            "ops": [{ "kind": "transposeClip", "deltaPitch": 1 }]
        }),
    );
    assert_ne!(value["status"], json!("success"), "{value}");
    assert!(value.to_string().contains("gestureInProgress"), "{value}");
    // Save during gesture: loud reject (preview must not persist).
    let value = run_result(&mut fx.domain, "yeban_save_project", json!({}));
    assert_ne!(value["status"], json!("success"), "{value}");
    assert!(value.to_string().contains("gestureInProgress"), "{value}");
    // Mismatched gesture id: loud reject, original still ends fine.
    let value = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id, "clipId": fx.clip_id, "autoMerge": true,
            "gestureId": "other", "gesturePhase": "move",
            "ops": [{ "kind": "shiftClip", "deltaTick": 24 }]
        }),
    );
    assert_ne!(value["status"], json!("success"), "{value}");
    // Read-only query still works and sees the preview.
    let _ = run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 10 }),
    );
    let data = fx.gesture("drag-g", "end", json!([]));
    assert_eq!(data["gesture"]["committed"], json!(true));
    assert_eq!(fx.notes()[0], (24, 60));
}

#[test]
fn gesture_requires_auto_merge_and_both_args() {
    let mut fx = fixture("args");
    let value = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id, "clipId": fx.clip_id,
            "gestureId": "d", "gesturePhase": "move",
            "ops": [{ "kind": "shiftClip", "deltaTick": 1 }]
        }),
    );
    assert_ne!(value["status"], json!("success"), "{value}");
    assert!(
        value.to_string().contains("gestureRequiresAutoMerge"),
        "{value}"
    );
    let value = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id, "clipId": fx.clip_id, "autoMerge": true,
            "gesturePhase": "move",
            "ops": [{ "kind": "shiftClip", "deltaTick": 1 }]
        }),
    );
    assert_ne!(value["status"], json!("success"), "{value}");
    assert!(
        value.to_string().contains("gestureArgsIncomplete"),
        "{value}"
    );
}
