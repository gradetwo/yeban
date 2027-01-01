//! Regression: `yeban_edit_notes` `ops[].kind = "deleteRange"` performs an
//! atomic multi-track ripple delete: splits crossing placements, removes
//! in-range placements, shifts later placements/sections/automation to close
//! the gap, commits as one history step, and rejects invalid ranges / unknown
//! tracks loudly without partial mutation.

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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-delete-range-{tag}-{}-{}",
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

fn ulid(n: u64) -> String {
    format!("01MA{n:022}")
}

fn query_project(domain: &mut Domain, fields: &[&str]) -> Value {
    run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": fields, "limit": 100 }),
    )["project"]
        .clone()
}

fn placements(track: &Value) -> Vec<(u64, u64, String, String)> {
    let mut out: Vec<(u64, u64, String, String)> = track["clips"]
        .as_object()
        .expect("clips object")
        .iter()
        .map(|(id, p)| {
            (
                p["start_tick"].as_u64().expect("start_tick"),
                p["duration_ticks"].as_u64().expect("duration_ticks"),
                id.clone(),
                p["clip_id"].as_str().expect("clip_id").to_owned(),
            )
        })
        .collect();
    out.sort();
    out
}

fn delete_range(domain: &mut Domain, args: Value) -> Value {
    let mut call_args = json!({
        "autoMerge": true,
        "ops": [{ "kind": "deleteRange", "startTick": args["startTick"], "endTick": args["endTick"] }]
    });
    if let Some(track_ids) = args.get("trackIds") {
        call_args["ops"][0]["trackIds"] = track_ids.clone();
    }
    run_result(domain, "yeban_edit_notes", call_args)
}

#[test]
fn delete_range_multitrack_ripple_split_sections_automation_single_commit() {
    let dir = scratch_dir("ripple");
    let path = dir.join("delete-range.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 2 } }),
    );
    let project = query_project(&mut domain, &["tracks", "master_bus_track_id"]);
    let master = project["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let mut track_ids: Vec<String> = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    track_ids.sort();
    assert_eq!(track_ids.len(), 2, "seed must create two non-master tracks");
    let (track_a, track_b) = (track_ids[0].clone(), track_ids[1].clone());
    let clip_a = project["tracks"][&track_a]["clips"]
        .as_object()
        .expect("track A clips")
        .values()
        .next()
        .expect("track A seed placement")["clip_id"]
        .as_str()
        .expect("clip A")
        .to_owned();
    let clip_b = project["tracks"][&track_b]["clips"]
        .as_object()
        .expect("track B clips")
        .values()
        .next()
        .expect("track B seed placement")["clip_id"]
        .as_str()
        .expect("clip B")
        .to_owned();

    // Clear the seed placements so the exact geometry below is controlled.
    for (track_id, clip_id) in [(&track_a, &clip_a), (&track_b, &clip_b)] {
        let existing: Vec<String> = project["tracks"][track_id]["clips"]
            .as_object()
            .expect("clips")
            .keys()
            .cloned()
            .collect();
        for placement_id in existing {
            run_tool(
                &mut domain,
                "yeban_edit_notes",
                json!({
                    "trackId": track_id,
                    "clipId": clip_id,
                    "autoMerge": true,
                    "ops": [],
                    "placement": { "kind": "remove", "placementId": placement_id }
                }),
            );
        }
    }
    let add_placement = |domain: &mut Domain,
                         track_id: &str,
                         clip_id: &str,
                         placement_id: &str,
                         start: u64,
                         duration: u64| {
        run_tool(
            domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": {
                    "kind": "add",
                    "placementId": placement_id,
                    "startTick": start,
                    "durationTicks": duration
                }
            }),
        );
    };
    // Delete interval will be [960, 2880), delta = 1920 ticks.
    // Track A: before (0..480), cross-both (480..3360), after (3840..4800).
    add_placement(&mut domain, &track_a, &clip_a, &ulid(1), 0, 480);
    add_placement(&mut domain, &track_a, &clip_a, &ulid(2), 480, 2880);
    add_placement(&mut domain, &track_a, &clip_a, &ulid(3), 3840, 960);
    // Track B: inside (1200..1800), cross-right (2400..3840), after (4800..5760).
    add_placement(&mut domain, &track_b, &clip_b, &ulid(4), 1200, 600);
    add_placement(&mut domain, &track_b, &clip_b, &ulid(5), 2400, 1440);
    add_placement(&mut domain, &track_b, &clip_b, &ulid(6), 4800, 960);

    // Sections: before [0,480), inside [960,2880), after [2880,4800).
    for (id, name, start, end) in [
        (ulid(11), "Before", 0u64, 480u64),
        (ulid(12), "Inside", 960, 2880),
        (ulid(13), "After", 2880, 4800),
    ] {
        run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{
                    "kind": "setSection",
                    "section": {
                        "sectionId": id, "name": name, "startTick": start,
                        "endTick": end, "create": true
                    }
                }]
            }),
        );
    }

    // Automation on track A: 480 (before) kept, 1200 (inside) removed, 3840 (after) -> 1920.
    run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_a,
            "lane": "TrackVolume",
            "points": [
                { "tick": 480, "value": -12.0, "curve": "Linear" },
                { "tick": 1200, "value": -18.0, "curve": "Linear" },
                { "tick": 3840, "value": -24.0, "curve": "Linear" }
            ]
        }),
    );

    // Rejections must be loud, guided, and leave the project untouched.
    let before_errors = query_project(&mut domain, &["tracks", "sections", "clip_pool"]);
    let commits_before_errors = domain.commit_count();

    let bad_track = delete_range(
        &mut domain,
        json!({ "startTick": 960, "endTick": 2880, "trackIds": [ulid(999)] }),
    );
    assert_eq!(bad_track["status"], json!("error"), "{bad_track}");
    assert_eq!(
        bad_track["error"]["code"],
        json!("ENTITY_NOT_FOUND"),
        "{bad_track}"
    );
    assert_eq!(
        bad_track["error"]["data"]["reason"],
        json!("unknownTrackId"),
        "{bad_track}"
    );
    assert!(
        bad_track["error"]["data"]["knownTrackIds"]
            .as_array()
            .is_some_and(|v| v.len() == 3),
        "{bad_track}"
    );
    assert!(
        bad_track["error"]["data"]["hint"]
            .as_str()
            .is_some_and(|s| s.contains("yeban_query_project")),
        "{bad_track}"
    );

    let empty = delete_range(&mut domain, json!({ "startTick": 960, "endTick": 960 }));
    assert_eq!(empty["status"], json!("error"), "{empty}");
    assert_eq!(
        empty["error"]["code"],
        json!("INVALID_PARAMETER_RANGE"),
        "{empty}"
    );
    assert_eq!(
        empty["error"]["data"]["reason"],
        json!("emptyDeleteRange"),
        "{empty}"
    );
    assert!(
        empty["error"]["data"]["hint"]
            .as_str()
            .is_some_and(|s| s.contains("大于 startTick")),
        "{empty}"
    );

    let inverted = delete_range(&mut domain, json!({ "startTick": 2880, "endTick": 960 }));
    assert_eq!(inverted["status"], json!("error"), "{inverted}");
    assert_eq!(
        inverted["error"]["data"]["reason"],
        json!("invertedDeleteRange"),
        "{inverted}"
    );

    let out_of_range = delete_range(
        &mut domain,
        json!({ "startTick": 0, "endTick": 100_000_001u64 }),
    );
    assert_eq!(out_of_range["status"], json!("error"), "{out_of_range}");
    assert_eq!(
        out_of_range["error"]["data"]["reason"],
        json!("deleteRangeTickOutOfRange"),
        "{out_of_range}"
    );
    assert_eq!(
        out_of_range["error"]["data"]["max"],
        json!(100_000_000u64),
        "{out_of_range}"
    );
    assert!(
        out_of_range["error"]["data"]["hint"]
            .as_str()
            .is_some_and(|s| s.contains("0..=100000000")),
        "{out_of_range}"
    );

    let empty_tracks = delete_range(
        &mut domain,
        json!({ "startTick": 960, "endTick": 2880, "trackIds": [] }),
    );
    assert_eq!(empty_tracks["status"], json!("error"), "{empty_tracks}");
    assert_eq!(
        empty_tracks["error"]["data"]["reason"],
        json!("emptyTrackIds"),
        "{empty_tracks}"
    );

    let duplicate_tracks = delete_range(
        &mut domain,
        json!({ "startTick": 960, "endTick": 2880, "trackIds": [track_a, track_a] }),
    );
    assert_eq!(
        duplicate_tracks["status"],
        json!("error"),
        "{duplicate_tracks}"
    );
    assert_eq!(
        duplicate_tracks["error"]["data"]["reason"],
        json!("duplicateTrackId"),
        "{duplicate_tracks}"
    );

    // Mixed with another op must reject atomically as well.
    let mixed = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "deleteRange", "startTick": 960, "endTick": 2880 },
                { "kind": "setTrackMute", "trackId": track_a, "value": true }
            ]
        }),
    );
    assert_eq!(mixed["status"], json!("error"), "{mixed}");
    assert_eq!(
        mixed["error"]["data"]["reason"],
        json!("deleteRangeRequiresSoloOp"),
        "{mixed}"
    );

    assert_eq!(
        domain.commit_count(),
        commits_before_errors,
        "rejections must not commit"
    );
    assert_eq!(
        query_project(&mut domain, &["tracks", "sections", "clip_pool"]),
        before_errors,
        "rejections must not mutate the project"
    );

    // Apply the real deleteRange (trackIds omitted = all tracks), one commit.
    let commits_before = domain.commit_count();
    let deleted = delete_range(&mut domain, json!({ "startTick": 960, "endTick": 2880 }));
    assert_eq!(deleted["status"], json!("success"), "{deleted}");
    assert_eq!(
        domain.commit_count(),
        commits_before + 2,
        "deleteRange must be one proposal + one merge commit (one undo step)"
    );

    let after = query_project(&mut domain, &["tracks", "sections", "clip_pool"]);
    let track_a_after = &after["tracks"][&track_a];
    let track_b_after = &after["tracks"][&track_b];

    // Track A: before unchanged; cross-both split into left [480,960) + right [960,1440); after shifted [1920,2880).
    let a = placements(track_a_after);
    assert_eq!(a.len(), 4, "track A placements: {a:?}");
    assert_eq!(
        (a[0].0, a[0].1),
        (0, 480),
        "before placement unchanged: {a:?}"
    );
    assert_eq!(
        (a[1].0, a[1].1, a[1].2.as_str()),
        (480, 480, ulid(2).as_str()),
        "cross-both left keeps id: {a:?}"
    );
    assert_eq!(
        (a[2].0, a[2].1),
        (960, 480),
        "cross-both right starts at gap start: {a:?}"
    );
    assert_ne!(
        a[2].3, clip_a,
        "right split must use a shifted clip copy so it does not replay the left half: {a:?}"
    );
    assert_ne!(
        a[2].2, a[1].2,
        "right split gets a fresh placement id: {a:?}"
    );
    assert_eq!(
        (a[3].0, a[3].1, a[3].2.as_str()),
        (1920, 960, ulid(3).as_str()),
        "after placement shifted by delta: {a:?}"
    );

    // Track B: inside removed; cross-right [2400,3840)->[960,1920); after [4800,5760)->[2880,3840).
    let b = placements(track_b_after);
    assert_eq!(b.len(), 2, "track B placements: {b:?}");
    assert_eq!(
        (b[0].0, b[0].1, b[0].2.as_str()),
        (960, 960, ulid(5).as_str()),
        "cross-right moved/duration trimmed: {b:?}"
    );
    assert_eq!(
        (b[1].0, b[1].1, b[1].2.as_str()),
        (2880, 960, ulid(6).as_str()),
        "track B after shifted: {b:?}"
    );
    // Sections: inside removed; before unchanged; after shifted [2880,4800)->[960,2880).
    let sections = after["sections"].as_object().expect("sections");
    assert!(
        !sections.contains_key(&ulid(12)),
        "inside section removed: {sections:?}"
    );
    assert_eq!(sections[&ulid(11)]["start_tick"], json!(0u64));
    assert_eq!(sections[&ulid(11)]["end_tick"], json!(480u64));
    assert_eq!(
        sections[&ulid(13)]["start_tick"],
        json!(960u64),
        "after section shifted: {sections:?}"
    );
    assert_eq!(
        sections[&ulid(13)]["end_tick"],
        json!(2880u64),
        "after section end shifted: {sections:?}"
    );

    // Automation on track A: 1200 removed, later point 3840 -> 1920.
    let lanes = track_a_after["automation_lanes"]
        .as_array()
        .expect("automation_lanes array");
    assert_eq!(
        lanes.len(),
        1,
        "track A should have one automation lane: {lanes:?}"
    );
    let lane = &lanes[0];
    let mut ticks: Vec<u64> = lane["points"]
        .as_array()
        .unwrap_or_else(|| panic!("unexpected points shape in lane: {lane}"))
        .iter()
        .map(|point| point["tick"].as_u64().expect("point tick"))
        .collect();
    ticks.sort_unstable();
    assert_eq!(ticks, vec![480, 1920], "automation points shifted: {lane}");

    // One undo reverts the entire multi-track deleteRange atomically.
    let undone = run_tool(&mut domain, "yeban_undo", json!({}));
    assert_ne!(undone["undone"], json!(false), "{undone}");
    assert_eq!(
        query_project(&mut domain, &["tracks", "sections", "clip_pool"]),
        before_errors,
        "one undo must restore placements, sections and automation after deleteRange"
    );

    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}
