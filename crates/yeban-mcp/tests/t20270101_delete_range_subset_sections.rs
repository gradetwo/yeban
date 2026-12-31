//! Regression (ISS-MYADPHWG-FF89EE): `deleteRange` with a proper-subset
//! `trackIds` ripples only the selected tracks. Sections are global timeline
//! objects and must not move when unselected tracks stay in place (that
//! drifted section boundaries away from unselected placements); the subset
//! case discloses `deleteRangeSectionsNotRippled`. A range hitting nothing
//! on the selected tracks rejects loudly (`deleteRangeNoEffect`) instead of
//! silently rewriting sections / committing a no-op. Naming every track
//! (including master) keeps the global ripple, sections included.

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
        "yeban-delete-range-subset-{tag}-{}-{}",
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

fn placement_starts(track: &Value) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = track["clips"]
        .as_object()
        .expect("clips object")
        .values()
        .map(|p| {
            (
                p["start_tick"].as_u64().expect("start_tick"),
                p["duration_ticks"].as_u64().expect("duration_ticks"),
            )
        })
        .collect();
    out.sort();
    out
}

fn section_ranges(project: &Value) -> Vec<(String, u64, u64)> {
    let mut out: Vec<(String, u64, u64)> = project["sections"]
        .as_object()
        .expect("sections")
        .iter()
        .map(|(id, s)| {
            (
                id.clone(),
                s["start_tick"].as_u64().expect("section start"),
                s["end_tick"].as_u64().expect("section end"),
            )
        })
        .collect();
    out.sort();
    out
}

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    master: String,
    track_a: String,
    track_b: String,
}

/// Two content tracks + master. Delete interval used below: [0, 4000).
/// Track A: inside [1200,1800), after [4800,5760).
/// Track B: after [5760,9600) (the unselected track in the subset case).
/// Sections: Intro [0,2400), Verse [2400,4800), Chorus [4800,7200),
/// Outro [7200,9600).
fn fixture(tag: &str) -> Fixture {
    let dir = scratch_dir(tag);
    let path = dir.join("delete-range-subset.yeban");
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
    let clip_of = |project: &Value, track_id: &str| {
        project["tracks"][track_id]["clips"]
            .as_object()
            .expect("clips")
            .values()
            .next()
            .expect("seed placement")["clip_id"]
            .as_str()
            .expect("clip id")
            .to_owned()
    };
    let clip_a = clip_of(&project, &track_a);
    let clip_b = clip_of(&project, &track_b);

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
    add_placement(&mut domain, &track_a, &clip_a, &ulid(1), 1200, 600);
    add_placement(&mut domain, &track_a, &clip_a, &ulid(2), 4800, 960);
    add_placement(&mut domain, &track_b, &clip_b, &ulid(3), 5760, 3840);
    for (id, name, start, end) in [
        (ulid(11), "Intro", 0u64, 2400u64),
        (ulid(12), "Verse", 2400, 4800),
        (ulid(13), "Chorus", 4800, 7200),
        (ulid(14), "Outro", 7200, 9600),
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
    Fixture {
        domain,
        dir,
        master,
        track_a,
        track_b,
    }
}

fn delete_range(domain: &mut Domain, track_ids: Option<Value>) -> Value {
    let mut op = json!({ "kind": "deleteRange", "startTick": 0, "endTick": 4000 });
    if let Some(ids) = track_ids {
        op["trackIds"] = ids;
    }
    run_result(
        domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [op] }),
    )
}

#[test]
fn subset_delete_range_keeps_sections_and_unselected_track_in_place() {
    let mut fx = fixture("subset");
    let before = query_project(&mut fx.domain, &["tracks", "sections"]);
    let sections_before = section_ranges(&before);
    assert_eq!(sections_before.len(), 4);

    let deleted = delete_range(&mut fx.domain, Some(json!([fx.track_a])));
    assert_eq!(deleted["status"], json!("success"), "{deleted}");
    let warnings = deleted["data"]["warnings"]
        .as_array()
        .expect("warnings array");
    assert!(
        warnings
            .iter()
            .any(|w| w["code"] == json!("deleteRangeSectionsNotRippled")),
        "subset deleteRange must disclose sections not rippled: {warnings:?}"
    );

    let after = query_project(&mut fx.domain, &["tracks", "sections"]);
    // Selected track rippled: inside removed, after 4800 -> 800.
    assert_eq!(
        placement_starts(&after["tracks"][&fx.track_a]),
        vec![(800, 960)],
        "selected track must close the gap"
    );
    // Unselected track and every section stay exactly in place.
    assert_eq!(
        placement_starts(&after["tracks"][&fx.track_b]),
        vec![(5760, 3840)],
        "unselected track placement must not move"
    );
    assert_eq!(
        section_ranges(&after),
        sections_before,
        "sections must not ripple under a trackIds subset"
    );

    let _ = run_tool(
        &mut fx.domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn empty_track_subset_delete_range_rejects_without_rewriting_sections() {
    let mut fx = fixture("empty");
    // Master track carries no placements/automation in this fixture: the
    // range hits nothing on the selected subset.
    let before = query_project(&mut fx.domain, &["tracks", "sections"]);
    let commits_before = fx.domain.commit_count();

    let rejected = delete_range(&mut fx.domain, Some(json!([fx.master])));
    assert_eq!(rejected["status"], json!("error"), "{rejected}");
    assert_eq!(
        rejected["error"]["data"]["reason"],
        json!("deleteRangeNoEffect"),
        "{rejected}"
    );
    assert_eq!(
        fx.domain.commit_count(),
        commits_before,
        "zero-effect deleteRange must not commit"
    );
    assert_eq!(
        query_project(&mut fx.domain, &["tracks", "sections"]),
        before,
        "zero-effect deleteRange must not rewrite sections or tracks"
    );

    let _ = run_tool(
        &mut fx.domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn naming_every_track_keeps_global_section_ripple() {
    let mut fx = fixture("all");
    let all = json!([fx.master, fx.track_a, fx.track_b]);
    let deleted = delete_range(&mut fx.domain, Some(all));
    assert_eq!(deleted["status"], json!("success"), "{deleted}");
    let warnings = deleted["data"]["warnings"]
        .as_array()
        .expect("warnings array");
    assert!(
        !warnings
            .iter()
            .any(|w| w["code"] == json!("deleteRangeSectionsNotRippled")),
        "global ripple must not warn sections-not-rippled: {warnings:?}"
    );

    let after = query_project(&mut fx.domain, &["tracks", "sections"]);
    // Global ripple by 4000: Intro removed, Verse [0,800), Chorus
    // [800,3200), Outro [3200,5600); track B 5760 -> 1760.
    assert_eq!(
        section_ranges(&after),
        vec![
            (ulid(12), 0, 800),
            (ulid(13), 800, 3200),
            (ulid(14), 3200, 5600),
        ],
        "naming every track must ripple sections globally"
    );
    assert_eq!(
        placement_starts(&after["tracks"][&fx.track_b]),
        vec![(1760, 3840)],
        "global ripple shifts every track"
    );

    let _ = run_tool(
        &mut fx.domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}
