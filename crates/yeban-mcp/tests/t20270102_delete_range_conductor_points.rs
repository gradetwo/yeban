//! T-FIX-2021359 (ISS-MYCGWJX2-395699): `deleteRange` rippled placements
//! and sections but silently left tempo/time-signature points (and the
//! other global timeline entities insertTime ripples: lyrics, markers,
//! chords) at their old absolute ticks with `warnings=[]`.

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

struct Fx {
    domain: Domain,
    dir: PathBuf,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn open_fx(tag: &str, track_count: u64) -> Fx {
    let dir = std::env::temp_dir().join(format!(
        "yeban-delete-range-conductor-{tag}-{}-{}",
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
                "seed": { "trackCount": track_count } }),
    );
    Fx { domain, dir }
}

fn edit(fx: &mut Fx, ops: Value) -> Value {
    run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": ops }),
    )
}

fn project(fx: &mut Fx) -> Value {
    run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["bpm", "time_signature", "tempo_map",
                           "time_signature_map", "lyrics", "sections",
                           "tracks", "master_bus_track_id"],
                "limit": 1000 }),
    )["project"]
        .clone()
}

fn map_ticks(project: &Value, field: &str) -> Vec<u64> {
    let mut ticks: Vec<u64> = project[field]
        .as_object()
        .expect("map object")
        .keys()
        .map(|tick| tick.parse().expect("tick key"))
        .collect();
    ticks.sort_unstable();
    ticks
}

fn lyric_ticks(project: &Value) -> Vec<u64> {
    project["lyrics"]
        .as_array()
        .expect("lyrics array")
        .iter()
        .map(|line| line["start_tick"].as_u64().expect("start_tick"))
        .collect()
}

fn section_ranges(project: &Value) -> Vec<(u64, u64)> {
    let mut ranges: Vec<(u64, u64)> = project["sections"]
        .as_object()
        .expect("sections object")
        .values()
        .map(|section| {
            (
                section["start_tick"].as_u64().expect("start_tick"),
                section["end_tick"].as_u64().expect("end_tick"),
            )
        })
        .collect();
    ranges.sort_unstable();
    ranges
}

fn seed_section(fx: &mut Fx, start: u64, end: u64) {
    let _ = edit(
        fx,
        json!([{
            "kind": "setSection",
            "section": {
                "sectionId": "01MA0000000000000000000011",
                "name": "S", "startTick": start, "endTick": end, "create": true
            }
        }]),
    );
}

#[test]
fn delete_range_before_conductor_points_shifts_them_with_section() {
    let mut fx = open_fx("before", 0);
    let _ = edit(
        &mut fx,
        json!([
            { "kind": "setTempoPoint", "tick": 3840, "bpm": 60.0 },
            { "kind": "setTimeSignaturePoint", "tick": 3840, "timeSignature": "3/4" },
            { "kind": "setLyrics", "lines": [
                { "startTick": 3840, "text": "chorus" },
                { "startTick": 7680, "text": "outro" }
            ] }
        ]),
    );
    seed_section(&mut fx, 3840, 7680);

    // Issue repro: delete [0, 3840); the section shifts to [0, 3840).
    let data = edit(
        &mut fx,
        json!([{ "kind": "deleteRange", "startTick": 0, "endTick": 3840 }]),
    );
    assert_eq!(data["warnings"], json!([]), "{data}");

    let after = project(&mut fx);
    assert_eq!(section_ranges(&after), vec![(0, 3840)], "{after}");
    // Points at the cut boundary belong to the following content: they
    // shift to tick 0, which map points cannot represent, so they are
    // promoted to the project-level bpm / time_signature.
    assert_eq!(map_ticks(&after, "tempo_map"), Vec::<u64>::new(), "{after}");
    assert_eq!(after["bpm"], json!(60.0), "{after}");
    assert_eq!(
        map_ticks(&after, "time_signature_map"),
        Vec::<u64>::new(),
        "{after}"
    );
    assert_eq!(after["time_signature"]["numerator"], json!(3), "{after}");
    assert_eq!(after["time_signature"]["denominator"], json!(4), "{after}");
    assert_eq!(lyric_ticks(&after), vec![0, 3840], "{after}");
}

#[test]
fn delete_range_covering_conductor_points_removes_them() {
    let mut fx = open_fx("covering", 0);
    let _ = edit(
        &mut fx,
        json!([
            { "kind": "setTempoPoint", "tick": 3840, "bpm": 60.0 },
            { "kind": "setTimeSignaturePoint", "tick": 3840, "timeSignature": "3/4" },
            { "kind": "setLyrics", "lines": [
                { "startTick": 3840, "text": "chorus" },
                { "startTick": 7680, "text": "outro" }
            ] }
        ]),
    );
    seed_section(&mut fx, 3840, 7680);

    // Issue repro 2: delete covering [3840, 7680) removes the section;
    // the points inside must go too, the lyric after shifts to the cut.
    let data = edit(
        &mut fx,
        json!([{ "kind": "deleteRange", "startTick": 3840, "endTick": 7680 }]),
    );
    assert_eq!(data["warnings"], json!([]), "{data}");

    let after = project(&mut fx);
    assert_eq!(section_ranges(&after), Vec::<(u64, u64)>::new(), "{after}");
    assert_eq!(map_ticks(&after, "tempo_map"), Vec::<u64>::new(), "{after}");
    assert_eq!(after["bpm"], json!(120.0), "base bpm untouched: {after}");
    assert_eq!(
        map_ticks(&after, "time_signature_map"),
        Vec::<u64>::new(),
        "{after}"
    );
    assert_eq!(lyric_ticks(&after), vec![3840], "{after}");
}

#[test]
fn delete_range_keeps_before_removes_inside_shifts_after() {
    let mut fx = open_fx("mixed", 0);
    let _ = edit(
        &mut fx,
        json!([
            { "kind": "setTempoPoint", "tick": 1920, "bpm": 90.0 },
            { "kind": "setTempoPoint", "tick": 5760, "bpm": 60.0 },
            { "kind": "setTempoPoint", "tick": 9600, "bpm": 150.0 },
            { "kind": "setTimeSignaturePoint", "tick": 5760, "timeSignature": "3/4" },
            { "kind": "setTimeSignaturePoint", "tick": 9600, "timeSignature": "6/8" },
            { "kind": "setLyrics", "lines": [
                { "startTick": 1920, "text": "before" },
                { "startTick": 5760, "text": "inside" },
                { "startTick": 9600, "text": "after" }
            ] }
        ]),
    );
    seed_section(&mut fx, 9600, 13440);

    let data = edit(
        &mut fx,
        json!([{ "kind": "deleteRange", "startTick": 3840, "endTick": 7680 }]),
    );
    assert_eq!(data["warnings"], json!([]), "{data}");

    let after = project(&mut fx);
    assert_eq!(section_ranges(&after), vec![(5760, 9600)], "{after}");
    assert_eq!(map_ticks(&after, "tempo_map"), vec![1920, 5760], "{after}");
    assert_eq!(after["tempo_map"]["5760"], json!(150.0), "{after}");
    assert_eq!(
        map_ticks(&after, "time_signature_map"),
        vec![5760],
        "{after}"
    );
    assert_eq!(lyric_ticks(&after), vec![1920, 5760], "{after}");
}

#[test]
fn delete_range_subset_discloses_conductor_points_not_rippled() {
    let mut fx = open_fx("subset", 2);
    let before = project(&mut fx);
    let master = before["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let mut track_ids: Vec<String> = before["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    track_ids.sort();
    assert_eq!(track_ids.len(), 2, "seed must create two content tracks");
    let _ = edit(
        &mut fx,
        json!([
            { "kind": "setTempoPoint", "tick": 3840, "bpm": 60.0 },
            { "kind": "setTimeSignaturePoint", "tick": 3840, "timeSignature": "3/4" }
        ]),
    );
    seed_section(&mut fx, 3840, 7680);

    // Proper-subset delete: global entities stay, but that must be loud.
    let data = edit(
        &mut fx,
        json!([{
            "kind": "deleteRange", "startTick": 0, "endTick": 4000,
            "trackIds": [track_ids[0]]
        }]),
    );
    let warnings = data["warnings"].as_array().expect("warnings array");
    assert!(
        warnings
            .iter()
            .any(|w| w["code"] == json!("deleteRangeSectionsNotRippled")
                && w["tempoPointCount"] == json!(1)
                && w["timeSignaturePointCount"] == json!(1)),
        "subset deleteRange must disclose conductor points not rippled: {warnings:?}"
    );
    let after = project(&mut fx);
    assert_eq!(map_ticks(&after, "tempo_map"), vec![3840], "{after}");
    assert_eq!(section_ranges(&after), vec![(3840, 7680)], "{after}");
}
