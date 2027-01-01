//! T-FIX-2021313 (ISS-MYCD1FM4-9AAAFE): one atomic `yeban_edit_notes`
//! batch swapping two placements' cue numbers (#1 <-> #2, final state
//! unique) must succeed like the same-batch cue name swap — number
//! uniqueness is judged on the batch final state, not per-op against the
//! intermediate state. A batch whose final state still duplicates a
//! number rejects atomically with state unchanged.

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

fn scratch_dir() -> PathBuf {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-cue-number-swap-{}-{}-{seq}",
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

fn add_cue_placement(
    domain: &mut Domain,
    track_id: &str,
    name: &str,
    start: u64,
    pitch: u8,
) -> String {
    let created = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": name,
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": pitch, "startTick": 0, "durationTicks": 480, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": start, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let project = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    )["project"]
        .clone();
    project["tracks"][track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find_map(|(pid, placement)| (placement["clip_id"] == json!(clip_id)).then(|| pid.clone()))
        .expect("new placement id")
}

fn setup() -> (Domain, PathBuf, String, String, String, String) {
    let dir = scratch_dir();
    let path = dir.join("cue-number-swap.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 50 }),
    )["project"]
        .clone();
    let master = project["master_bus_track_id"].as_str().expect("master");
    let track_id = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .cloned()
        .expect("track");
    let p1 = add_cue_placement(&mut domain, &track_id, "Cue Clip 1", 5000, 60);
    let p2 = add_cue_placement(&mut domain, &track_id, "Cue Clip 2", 6000, 61);
    let p3 = add_cue_placement(&mut domain, &track_id, "Cue Clip 3", 7000, 62);
    for (placement_id, name, number) in [(&p1, "One", "1"), (&p2, "Two", "2"), (&p3, "Three", "3")]
    {
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": placement_id, "name": name, "number": number }]
            }),
        );
    }
    (domain, dir, track_id, p1, p2, p3)
}

fn cue_number(domain: &Domain, placement_id: &str) -> String {
    domain.active_project().expect("active").placement_cues
        [&placement_id.parse::<yeban_model::EntityId>().unwrap()]
        .number
        .clone()
}

fn renumber_op(track_id: &str, placement_id: &str, number: &str) -> Value {
    json!({
        "kind": "setPlacementCue",
        "trackId": track_id,
        "placementId": placement_id,
        "number": number,
        "overwrite": true
    })
}

#[test]
fn same_batch_cue_number_swap_succeeds_both_orders_and_true_duplicate_rejects() {
    let (mut domain, dir, track_id, p1, p2, p3) = setup();

    // Forward order: P1 #1->#2 while P2 still holds #2, then P2 #2->#1.
    // Final state is unique, so the atomic batch must land whole.
    let swapped = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [renumber_op(&track_id, &p1, "2"), renumber_op(&track_id, &p2, "1")]
        }),
    );
    let overwritten = swapped["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .filter(|warning| warning["code"] == json!("placementCueOverwritten"))
        .count();
    assert_eq!(overwritten, 2, "{swapped}");
    assert_eq!(cue_number(&domain, &p1), "2");
    assert_eq!(cue_number(&domain, &p2), "1");
    assert_eq!(cue_number(&domain, &p3), "3");

    // Reverse op order swaps back.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [renumber_op(&track_id, &p2, "2"), renumber_op(&track_id, &p1, "1")]
        }),
    );
    assert_eq!(cue_number(&domain, &p1), "1");
    assert_eq!(cue_number(&domain, &p2), "2");

    // Three-way rotation in one batch: final state unique.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                renumber_op(&track_id, &p1, "2"),
                renumber_op(&track_id, &p2, "3"),
                renumber_op(&track_id, &p3, "1")
            ]
        }),
    );
    assert_eq!(cue_number(&domain, &p1), "2");
    assert_eq!(cue_number(&domain, &p2), "3");
    assert_eq!(cue_number(&domain, &p3), "1");

    // True duplicate in the final state (P1 and P3 both end at #3 while
    // the current holder P2 moves away) still rejects atomically.
    let baseline = domain.active_project().unwrap().placement_cues.clone();
    let duplicate = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                renumber_op(&track_id, &p1, "3"),
                renumber_op(&track_id, &p3, "3"),
                renumber_op(&track_id, &p2, "1")
            ]
        }),
    );
    assert_eq!(duplicate["status"], json!("error"), "{duplicate}");
    assert_eq!(duplicate["error"]["code"], json!("CONFLICT"), "{duplicate}");
    assert_eq!(
        duplicate["error"]["data"]["reason"],
        json!("duplicatePlacementCueNumber"),
        "{duplicate}"
    );
    assert_eq!(
        duplicate["error"]["data"]["stateChanged"],
        json!(false),
        "{duplicate}"
    );
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);

    // Taking a number whose holder is not renumbered in the batch still
    // rejects (P3 holds #1 and is untouched here).
    let taken = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [renumber_op(&track_id, &p1, "1")]
        }),
    );
    assert_eq!(taken["status"], json!("error"), "{taken}");
    assert_eq!(
        taken["error"]["data"]["reason"],
        json!("duplicatePlacementCueNumber"),
        "{taken}"
    );
    assert_eq!(
        taken["error"]["data"]["conflictingPlacementId"],
        json!(p3),
        "{taken}"
    );
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
