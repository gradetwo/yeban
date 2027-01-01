//! T-FIX-2020280 regression tests:
//! - ISS-MY7V96O1-EAAF94: edit_notes expectedRevision optimistic concurrency guard.
//! - ISS-MY7V9EYB-3AC121: affected/changed/unchanged/clamped note counts.
//! - ISS-MY7V9N8B-705A83: velocity=0 and zero-velocity revival warnings/counts.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_json(dispatcher: &mut Dispatcher, id: &str, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
    .to_string();
    dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response")
        .result
        .expect("result")
}

fn create_project_with_notes(
    dispatcher: &mut Dispatcher,
    velocities: &[u8],
) -> (String, String, Vec<String>) {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-edit-notes-guards-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_json(
        dispatcher,
        "open",
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "Edit Notes Guards" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let queried = call_json(
        dispatcher,
        "q-track",
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = queried["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let track_id = queried["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track");
    let notes: Vec<Value> = velocities
        .iter()
        .enumerate()
        .map(|(i, velocity)| {
            json!({
                "startTick": (i as u64) * 480,
                "pitch": 60 + (i as u8 % 12),
                "durationTicks": 240,
                "velocity": velocity,
            })
        })
        .collect();
    let created = call_json(
        dispatcher,
        "create-clip",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "GuardClip",
            "autoMerge": true,
            "ops": [{ "kind": "addNotes", "notes": notes }]
        }),
    );
    assert_eq!(
        created["status"], "success",
        "create clip failed: {created}"
    );
    let clip_id = created["data"]["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let ids: Vec<String> = created["data"]["addedNotes"]
        .as_array()
        .expect("addedNotes")
        .iter()
        .map(|n| n["noteId"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), velocities.len());
    (track_id, clip_id, ids)
}

fn query_note_velocities(dispatcher: &mut Dispatcher, clip_id: &str) -> Vec<(String, u8)> {
    let q = call_json(
        dispatcher,
        "q-notes",
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "clipId": clip_id }),
    );
    assert_eq!(q["status"], "success", "query notes failed: {q}");
    let notes = q["data"]["project"]["clip_pool"][clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("midi notes object");
    let mut out: Vec<(String, u8)> = notes
        .iter()
        .map(|(id, note)| (id.clone(), note["velocity"].as_u64().unwrap() as u8))
        .collect();
    out.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    out
}

fn snapshot_revision(dispatcher: &mut Dispatcher, id: &str) -> u64 {
    let q = call_json(
        dispatcher,
        id,
        "yeban_query_project",
        json!({ "fields": [] }),
    );
    assert_eq!(q["status"], "success", "query revision failed: {q}");
    q["data"]["snapshotRevision"]
        .as_u64()
        .expect("snapshotRevision")
}

fn warnings_have_code(resp: &Value, code: &str) -> bool {
    resp["data"]["warnings"]
        .as_array()
        .is_some_and(|ws| ws.iter().any(|w| w["code"].as_str() == Some(code)))
}

#[test]
fn edit_notes_expected_revision_rejects_stale_write() {
    let mut d = new_dispatcher();
    let (track_id, clip_id, ids) = create_project_with_notes(&mut d, &[80, 80]);
    let stale_rev = snapshot_revision(&mut d, "rev-stale");

    // Intervening writer changes the first note to 33.
    let intervening = call_json(
        &mut d,
        "victim",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "velocity", "noteId": ids[0], "velocity": 33 }]
        }),
    );
    assert_eq!(intervening["status"], "success", "{intervening}");

    // Stale read scales both notes back to 40 with old revision -> must reject.
    let stale = call_json(
        &mut d,
        "stale-write",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "expectedRevision": stale_rev,
            "ops": [
                { "kind": "velocity", "noteId": ids[0], "velocity": 40 },
                { "kind": "velocity", "noteId": ids[1], "velocity": 40 }
            ]
        }),
    );
    assert_eq!(
        stale["isError"], true,
        "stale write must be rejected: {stale}"
    );
    assert_eq!(stale["error"]["code"], "CONFLICT", "{stale}");
    assert_eq!(
        stale["error"]["data"]["reason"], "revisionMismatch",
        "{stale}"
    );
    assert_eq!(
        stale["error"]["data"]["expectedRevision"], stale_rev,
        "{stale}"
    );
    let actual = stale["error"]["data"]["actualRevision"].as_u64().unwrap();
    assert!(actual > stale_rev, "{stale}");
    assert_eq!(
        stale["error"]["data"]["snapshotRevision"], actual,
        "{stale}"
    );

    let velocities = query_note_velocities(&mut d, &clip_id);
    assert_eq!(
        velocities[0].1, 33,
        "victim edit must remain intact: {stale}"
    );
    assert_eq!(
        velocities[1].1, 80,
        "second note must be untouched: {stale}"
    );

    // Alias snapshotRevision is accepted too, and matching current revision succeeds.
    let current_rev = snapshot_revision(&mut d, "rev-current");
    let fresh = call_json(
        &mut d,
        "fresh-write",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "snapshotRevision": current_rev,
            "ops": [{ "kind": "velocity", "noteId": ids[0], "velocity": 40 }]
        }),
    );
    assert_eq!(
        fresh["status"], "success",
        "fresh revision must pass: {fresh}"
    );
    let velocities = query_note_velocities(&mut d, &clip_id);
    assert_eq!(velocities[0].1, 40, "{fresh}");
}

#[test]
fn edit_notes_counts_changed_unchanged_and_clamped_notes() {
    let mut d = new_dispatcher();
    let (track_id, clip_id, ids) = create_project_with_notes(&mut d, &[80, 80, 80, 80]);

    // Same-value batch: zero actual changes, four unchanged notes.
    let same = call_json(
        &mut d,
        "same",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": ids.iter().map(|id| json!({ "kind": "velocity", "noteId": id, "velocity": 80 })).collect::<Vec<_>>()
        }),
    );
    assert_eq!(same["status"], "success", "{same}");
    assert_eq!(
        same["data"]["affectedNoteCount"], 0,
        "ops are not changes: {same}"
    );
    assert_eq!(same["data"]["changedNoteCount"], 0, "{same}");
    assert_eq!(same["data"]["unchangedNoteCount"], 4, "{same}");
    assert_eq!(same["data"]["clampedNoteCount"], 0, "{same}");

    // Legal boundary 127 assignments: two actually change, two were already 127.
    // 127 is inside the legal domain, so nothing was clamped (T-FIX-2021091).
    let set_high = call_json(
        &mut d,
        "set-high",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [
                { "kind": "velocity", "noteId": ids[0], "velocity": 100 },
                { "kind": "velocity", "noteId": ids[1], "velocity": 110 },
                { "kind": "velocity", "noteId": ids[2], "velocity": 127 },
                { "kind": "velocity", "noteId": ids[3], "velocity": 127 }
            ]
        }),
    );
    assert_eq!(set_high["status"], "success", "{set_high}");
    let clamp = call_json(
        &mut d,
        "clamp",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [
                { "kind": "velocity", "noteId": ids[0], "velocity": 127 },
                { "kind": "velocity", "noteId": ids[1], "velocity": 127 },
                { "kind": "velocity", "noteId": ids[2], "velocity": 127 },
                { "kind": "velocity", "noteId": ids[3], "velocity": 127 }
            ]
        }),
    );
    assert_eq!(clamp["status"], "success", "{clamp}");
    assert_eq!(clamp["data"]["affectedNoteCount"], 2, "{clamp}");
    assert_eq!(clamp["data"]["changedNoteCount"], 2, "{clamp}");
    assert_eq!(clamp["data"]["unchangedNoteCount"], 2, "{clamp}");
    assert_eq!(clamp["data"]["clampedNoteCount"], 0, "{clamp}");
}

#[test]
fn edit_notes_velocity_zero_and_revival_are_reported() {
    let mut d = new_dispatcher();
    let (track_id, clip_id, ids) = create_project_with_notes(&mut d, &[80, 80, 80, 80]);

    let zero = call_json(
        &mut d,
        "zero",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [
                { "kind": "velocity", "noteId": ids[0], "velocity": 0 },
                { "kind": "velocity", "noteId": ids[1], "velocity": 0 }
            ]
        }),
    );
    assert_eq!(zero["status"], "success", "{zero}");
    assert!(
        warnings_have_code(&zero, "zeroVelocityNote"),
        "must warn on velocity=0: {zero}"
    );
    assert_eq!(zero["data"]["zeroVelocityCount"], 2, "{zero}");
    assert_eq!(zero["data"]["zeroVelocityRevivedCount"], 0, "{zero}");
    assert_eq!(zero["data"]["changedNoteCount"], 2, "{zero}");

    let revived = call_json(
        &mut d,
        "revive",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [
                { "kind": "velocity", "noteId": ids[0], "velocity": 1 },
                { "kind": "velocity", "noteId": ids[1], "velocity": 90 }
            ]
        }),
    );
    assert_eq!(revived["status"], "success", "{revived}");
    assert!(
        warnings_have_code(&revived, "zeroVelocityRevived"),
        "must warn on revival: {revived}"
    );
    assert_eq!(revived["data"]["zeroVelocityCount"], 0, "{revived}");
    assert_eq!(revived["data"]["zeroVelocityRevivedCount"], 2, "{revived}");
}

#[test]
fn edit_notes_create_with_zero_velocity_warns_and_counts() {
    let mut d = new_dispatcher();
    let path = std::env::temp_dir().join(format!(
        "yeban-edit-notes-guards-create-zero-{}-{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_json(
        &mut d,
        "open",
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string() }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    let q = call_json(
        &mut d,
        "q",
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"] }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let track_id = q["data"]["project"]["tracks"]
        .as_object()
        .and_then(|t| t.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("track");
    let created = call_json(
        &mut d,
        "create-zero",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "autoMerge": true,
            "ops": [{ "kind": "addNotes", "notes": [
                { "startTick": 0, "pitch": 60, "durationTicks": 240, "velocity": 0 },
                { "startTick": 480, "pitch": 62, "durationTicks": 240, "velocity": 80 }
            ]}]
        }),
    );
    assert_eq!(created["status"], "success", "{created}");
    assert!(
        warnings_have_code(&created, "zeroVelocityNote"),
        "{created}"
    );
    assert_eq!(created["data"]["zeroVelocityCount"], 1, "{created}");
    assert_eq!(created["data"]["changedNoteCount"], 2, "{created}");
    assert_eq!(created["data"]["unchangedNoteCount"], 0, "{created}");
    assert_eq!(created["data"]["clampedNoteCount"], 0, "{created}");
}

#[test]
fn edit_notes_legal_velocity_boundaries_are_not_clamped() {
    // T-FIX-2021091 (ISS-MYC12K6M-322B34): velocity 0 and 127 are legal
    // inputs, not server clamps. Out-of-range input is rejected outright,
    // so a successful receipt must report clampedNoteCount 0, and a
    // same-value no-op batch must not re-fire zeroVelocityNote.
    let mut d = new_dispatcher();
    let (track_id, clip_id, ids) = create_project_with_notes(&mut d, &[126, 2]);

    let bounds = call_json(
        &mut d,
        "bounds",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [
                { "kind": "velocity", "noteId": ids[0], "velocity": 127 },
                { "kind": "velocity", "noteId": ids[1], "velocity": 0 }
            ]
        }),
    );
    assert_eq!(bounds["status"], "success", "{bounds}");
    assert_eq!(bounds["data"]["changedNoteCount"], 2, "{bounds}");
    assert_eq!(bounds["data"]["clampedNoteCount"], 0, "{bounds}");
    assert_eq!(bounds["data"]["zeroVelocityCount"], 1, "{bounds}");
    assert!(warnings_have_code(&bounds, "zeroVelocityNote"), "{bounds}");

    // Same-value rewrite of both boundaries: no change, no clamp, and the
    // zero-velocity warning must not fire again for an untouched note.
    let noop = call_json(
        &mut d,
        "noop-bounds",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [
                { "kind": "velocity", "noteId": ids[0], "velocity": 127 },
                { "kind": "velocity", "noteId": ids[1], "velocity": 0 }
            ]
        }),
    );
    assert_eq!(noop["status"], "success", "{noop}");
    assert_eq!(noop["data"]["changedNoteCount"], 0, "{noop}");
    assert_eq!(noop["data"]["unchangedNoteCount"], 2, "{noop}");
    assert_eq!(noop["data"]["clampedNoteCount"], 0, "{noop}");
    assert_eq!(noop["data"]["zeroVelocityCount"], 0, "{noop}");
    assert!(!warnings_have_code(&noop, "zeroVelocityNote"), "{noop}");

    // addNotes at both legal boundaries is likewise not a clamp; the new
    // zero-velocity note still warns because it is newly created silent.
    let added = call_json(
        &mut d,
        "add-bounds",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "addNotes", "notes": [
                { "startTick": 960, "pitch": 64, "durationTicks": 240, "velocity": 0 },
                { "startTick": 1440, "pitch": 65, "durationTicks": 240, "velocity": 127 }
            ]}]
        }),
    );
    assert_eq!(added["status"], "success", "{added}");
    assert_eq!(added["data"]["clampedNoteCount"], 0, "{added}");
    assert_eq!(added["data"]["zeroVelocityCount"], 1, "{added}");
    assert!(warnings_have_code(&added, "zeroVelocityNote"), "{added}");

    // Out-of-range velocity stays a loud rejection, never a silent clamp.
    let rejected = call_json(
        &mut d,
        "out-of-range",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "velocity", "noteId": ids[0], "velocity": 128 }]
        }),
    );
    assert_eq!(rejected["isError"], true, "{rejected}");
}

#[test]
fn edit_notes_deduplicates_multiple_ops_on_same_note() {
    let mut d = new_dispatcher();
    let (track_id, clip_id, ids) = create_project_with_notes(&mut d, &[80]);
    let res = call_json(
        &mut d,
        "dup",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [
                { "kind": "velocity", "noteId": ids[0], "velocity": 30 },
                { "kind": "velocity", "noteId": ids[0], "velocity": 90 }
            ]
        }),
    );
    assert_eq!(res["status"], "success", "{res}");
    assert_eq!(res["data"]["affectedNoteCount"], 1, "{res}");
    assert_eq!(res["data"]["changedNoteCount"], 1, "{res}");
    assert_eq!(res["data"]["unchangedNoteCount"], 0, "{res}");
    assert_eq!(res["data"]["proposal"]["opCount"], 2, "{res}");
    let velocities = query_note_velocities(&mut d, &clip_id);
    assert_eq!(velocities[0].1, 90, "{res}");
}
