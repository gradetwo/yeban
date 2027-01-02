//! T-FIX-2021550 (ISS-MYDYWGUD-1E164C): an explicitly given top-level
//! `trackId` that does not exist must reject loudly (TRACK_NOT_FOUND)
//! with zero state change, even when every op addresses its own track
//! (duplicateClip placement form) or is self-addressed. Previously the
//! envelope id was only ULID-parsed, never existence-checked, so
//! duplicateClip with a bogus envelope trackId succeeded and mutated
//! the op target track. Same-disease siblings (setParam / setTrackMute
//! with own trackId, setTempo) share the one envelope check. A valid
//! envelope track different from the duplicateClip placement target
//! stays legal (copy from A, place on B), and a top-level id naming a
//! track created by an addTrack op in the same batch stays legal.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

const BOGUS: &str = "01ARZ3NDEKTSV4RRFFQ69G5FZZ";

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

fn scratch_dir() -> PathBuf {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-envelope-track-{}-{}-{seq}",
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

/// Project with two seeded tracks and one placed clip on track A.
/// Returns (domain, dir, track_a, track_b, clip_id).
fn setup() -> (Domain, PathBuf, String, String, String) {
    let dir = scratch_dir();
    let path = dir.join("envelope-track.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 2 } }),
    );
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 50 }),
    )["project"]
        .clone();
    let master = project["master_bus_track_id"].as_str().expect("master");
    let mut tracks: Vec<String> = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    assert_eq!(tracks.len(), 2, "{project}");
    let (track_a, track_b) = (tracks[0].clone(), tracks[1].clone());
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_a,
            "create": true,
            "clipName": "Source Clip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    (domain, dir, track_a, track_b, clip_id)
}

/// (placement count on track, clip pool size, history commits)
fn snapshot(domain: &mut Domain, track_id: &str) -> (usize, usize, Value) {
    let data = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "clip_pool"], "limit": 50 }),
    );
    let placements = data["project"]["tracks"][track_id]["clips"]
        .as_object()
        .expect("clips")
        .len();
    let pool = data["project"]["clip_pool"]
        .as_object()
        .expect("clip_pool")
        .len();
    (placements, pool, data["historyCommits"].clone())
}

fn assert_bogus_envelope_reject(result: &Value) {
    assert_eq!(result["status"], json!("error"), "{result}");
    assert_eq!(
        result["error"]["code"],
        json!("TRACK_NOT_FOUND"),
        "{result}"
    );
    assert_eq!(
        result["error"]["data"]["reason"],
        json!("trackNotFound"),
        "{result}"
    );
    assert_eq!(
        result["error"]["data"]["field"],
        json!("trackId"),
        "{result}"
    );
    assert_eq!(
        result["error"]["data"]["received"],
        json!(BOGUS),
        "{result}"
    );
}

#[test]
fn duplicate_clip_bogus_envelope_track_rejects_without_state_change() {
    let (mut domain, dir, track_a, track_b, clip_id) = setup();
    let before = snapshot(&mut domain, &track_b);
    // Direct (autoMerge) and pending forms both reject at plan time.
    for auto_merge in [true, false] {
        let result = run_result(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": BOGUS,
                "clipId": clip_id,
                "autoMerge": auto_merge,
                "ops": [{
                    "kind": "duplicateClip",
                    "trackId": track_b,
                    "startTick": 9600
                }]
            }),
        );
        assert_bogus_envelope_reject(&result);
        assert_eq!(
            snapshot(&mut domain, &track_b),
            before,
            "bogus envelope trackId must not mutate the op target track"
        );
    }
    // Valid envelope track A + placement target B stays legal.
    let ok = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_a,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{
                "kind": "duplicateClip",
                "trackId": track_b,
                "startTick": 9600
            }]
        }),
    );
    assert_eq!(ok["warnings"], json!([]), "{ok}");
    let (placements, pool, _) = snapshot(&mut domain, &track_b);
    assert_eq!(placements, before.0 + 1);
    assert_eq!(pool, before.1 + 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sibling_ops_bogus_envelope_track_reject_without_state_change() {
    let (mut domain, dir, track_a, _track_b, _clip_id) = setup();
    let before = snapshot(&mut domain, &track_a);
    let cases = [
        json!([{ "kind": "setParam", "trackId": track_a, "lane": "TrackVolume", "value": -31.0 }]),
        json!([{ "kind": "setTrackMute", "trackId": track_a, "value": true }]),
        json!([{ "kind": "setTempo", "bpm": 90.0 }]),
        json!([{ "kind": "setTrackName", "trackId": track_a, "name": "Renamed" }]),
    ];
    for ops in cases {
        let result = run_result(
            &mut domain,
            "yeban_edit_notes",
            json!({ "trackId": BOGUS, "autoMerge": true, "ops": ops }),
        );
        assert_bogus_envelope_reject(&result);
        assert_eq!(snapshot(&mut domain, &track_a), before);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn envelope_track_created_by_same_batch_add_track_stays_legal() {
    let (mut domain, dir, _track_a, _track_b, _clip_id) = setup();
    let new_track = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let ok = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": new_track,
            "autoMerge": true,
            "ops": [{ "kind": "addTrack", "trackId": new_track, "name": "Voice", "trackKind": "Midi" }]
        }),
    );
    assert!(!ok.is_null(), "{ok}");
    let _ = std::fs::remove_dir_all(&dir);
}
