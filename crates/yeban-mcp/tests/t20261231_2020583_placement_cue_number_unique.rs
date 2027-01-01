//! T-FIX-2020583 (ISS-MYA1MNG5-A8D496): placement cue numbers are unique
//! within a project — writes reject collisions atomically, legacy projects
//! with duplicate numbers load with bounded disclosure and untouched data,
//! and cue-sheet exports warn with a distinct code from orphan cues.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::{ContainerLimits, read_project_container, write_project_container};
use yeban_model::{PlacementCue, samples};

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
        "yeban-cue-unique-{}-{}-{seq}",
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

fn two_cue_placements() -> (Domain, PathBuf, String, String, String) {
    let dir = scratch_dir();
    let path = dir.join("cue-unique.yeban");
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
    (domain, dir, track_id, p1, p2)
}

fn assert_cue_conflict(result: &Value, target: &str, conflicting: &str) {
    assert_eq!(result["status"], json!("error"), "{result}");
    assert_eq!(result["error"]["code"], json!("CONFLICT"), "{result}");
    let data = &result["error"]["data"];
    assert_eq!(
        data["reason"],
        json!("duplicatePlacementCueNumber"),
        "{result}"
    );
    assert_eq!(data["placementId"], json!(target), "{result}");
    assert_eq!(
        data["conflictingPlacementId"],
        json!(conflicting),
        "{result}"
    );
    assert!(data["existingNumber"].is_string(), "{result}");
    assert!(data["existingName"].is_string(), "{result}");
    assert!(data["nextStep"].is_string(), "{result}");
}

#[test]
fn duplicate_cue_number_writes_reject_atomically_and_empty_numbers_coexist() {
    let (mut domain, dir, track_id, p1, p2) = two_cue_placements();
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "Opening", "number": "A1" }]
        }),
    );
    let baseline = domain
        .active_project()
        .expect("active")
        .placement_cues
        .clone();
    assert_eq!(
        baseline[&p1.parse::<yeban_model::EntityId>().unwrap()].number,
        "A1"
    );

    // Cross-placement collision: error names both placements, existing
    // number/name and nextStep; project state is untouched.
    let err = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "Second", "number": "A1" }]
        }),
    );
    assert_cue_conflict(&err, &p2, &p1);
    assert_eq!(
        domain.active_project().unwrap().placement_cues,
        baseline,
        "rejected write must not change whole-batch project state"
    );

    // trim + ASCII case-insensitive collision.
    let variant = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "number": " a1 " }]
        }),
    );
    assert_cue_conflict(&variant, &p2, &p1);
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);

    // Two ops in one batch collide with each other; the whole batch is
    // rejected atomically (p1's would-be B1 never lands).
    let same_batch = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "number": "B1", "overwrite": true },
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "number": " b1 ", "overwrite": true }
            ]
        }),
    );
    assert_eq!(same_batch["status"], json!("error"), "{same_batch}");
    assert_eq!(
        same_batch["error"]["code"],
        json!("CONFLICT"),
        "{same_batch}"
    );
    assert_eq!(
        same_batch["error"]["data"]["reason"],
        json!("duplicatePlacementCueNumber"),
        "{same_batch}"
    );
    assert_eq!(domain.active_project().unwrap().placement_cues, baseline);

    // Partial update merging into a duplicate number is rejected too.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "Second", "number": "B2" }]
        }),
    );
    let before_partial = domain.active_project().unwrap().placement_cues.clone();
    let partial = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "number": " A1 " }]
        }),
    );
    assert_cue_conflict(&partial, &p2, &p1);
    assert_eq!(
        domain.active_project().unwrap().placement_cues,
        before_partial
    );

    // Rewriting the same placement's own value requires explicit overwrite:true.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "Opening Renamed", "number": "A1", "overwrite": true }]
        }),
    );
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "number": " a1 ", "overwrite": true }]
        }),
    );
    let cue = &domain.active_project().unwrap().placement_cues
        [&p1.parse::<yeban_model::EntityId>().unwrap()];
    assert_eq!(cue.number, " a1 ", "stored value must not be rewritten");

    // Same display name with distinct numbers now rejects too
    // (T-FIX-2020999: cue names are unique like cue numbers).
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "Same Name", "number": "C1", "overwrite": true }]
        }),
    );
    let same_name = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "Same Name", "number": "C2", "overwrite": true }]
        }),
    );
    assert_eq!(same_name["status"], json!("error"), "{same_name}");
    assert_eq!(
        same_name["error"]["data"]["reason"],
        json!("duplicatePlacementCueName"),
        "{same_name}"
    );
    assert_eq!(
        same_name["error"]["data"]["conflictingPlacementId"],
        json!(p1),
        "{same_name}"
    );

    // Empty numbers (cleared via null) do not participate in uniqueness.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "number": null, "overwrite": true }]
        }),
    );
    let clear_p2 = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "number": null, "overwrite": true }]
        }),
    );
    assert!(
        clear_p2["warnings"].as_array().is_some_and(|w| w
            .iter()
            .all(|x| x["code"] == json!("placementCueOverwritten"))),
        "{clear_p2}"
    );
    let cues = &domain.active_project().unwrap().placement_cues;
    assert_eq!(
        cues[&p1.parse::<yeban_model::EntityId>().unwrap()].number,
        ""
    );
    assert_eq!(
        cues[&p2.parse::<yeban_model::EntityId>().unwrap()].number,
        ""
    );

    // Two placements with the same name and empty number still reject:
    // name uniqueness does not depend on the number.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p1, "name": "Untitled", "overwrite": true }]
        }),
    );
    let empty_ok = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": track_id, "placementId": p2, "name": "Untitled", "overwrite": true }]
        }),
    );
    assert_eq!(empty_ok["status"], json!("error"), "{empty_ok}");
    assert_eq!(
        empty_ok["error"]["data"]["reason"],
        json!("duplicatePlacementCueName"),
        "{empty_ok}"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn duplicate_cue_numbers_load_and_cue_sheet_disclose_with_bounded_samples() {
    let mut project = samples::filled_project();
    let mut placements: Vec<(yeban_model::EntityId, String)> = Vec::new();
    for (track_id, track) in &project.tracks {
        for placement_id in track.clips.keys() {
            placements.push((*placement_id, track_id.to_string()));
            if placements.len() == 2 {
                break;
            }
        }
        if placements.len() == 2 {
            break;
        }
    }
    assert_eq!(placements.len(), 2, "fixture needs two live placements");
    let (p1, _) = placements[0];
    let (p2, _) = placements[1];
    let cue_a = PlacementCue {
        name: "Opening".to_owned(),
        number: "A1".to_owned(),
        notes: String::new(),
        standby: false,
    };
    let cue_b = PlacementCue {
        name: "Second".to_owned(),
        number: " a1 ".to_owned(),
        notes: String::new(),
        standby: false,
    };
    project.placement_cues.insert(p1, cue_a.clone());
    project.placement_cues.insert(p2, cue_b.clone());

    let dir = scratch_dir();
    let path = dir.join("legacy-duplicate-cue.yeban");
    let assets: BTreeMap<_, _> = samples::filled_project_assets().into_iter().collect();
    let bytes = write_project_container(&project, &[], &assets).expect("write legacy container");
    std::fs::write(&path, &bytes).expect("write legacy project");

    // Loading does not reject and keeps both cues byte-for-byte; bounded
    // load note discloses the duplicate number group and placement ids.
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    let open_warnings = opened["warnings"].as_array().expect("open warnings");
    let p1_text = p1.to_canonical_string();
    let p2_text = p2.to_canonical_string();
    let disclosure = open_warnings.iter().find(|warning| {
        warning["message"].as_str().is_some_and(|message| {
            message.contains("重复 placement cue 编号")
                && message.contains("a1")
                && message.contains(&p1_text)
                && message.contains(&p2_text)
        })
    });
    assert!(
        disclosure.is_some(),
        "open must disclose duplicate cue number and ids: {opened}"
    );
    let active = domain.active_project().expect("active project");
    assert_eq!(
        active.placement_cues.get(&p1),
        Some(&cue_a),
        "stored data untouched"
    );
    assert_eq!(
        active.placement_cues.get(&p2),
        Some(&cue_b),
        "stored data untouched"
    );

    // cueSheetText / Csv still list both rows and warn with a code distinct
    // from orphanPlacementCue, carrying the number and bounded placementIds.
    for format in ["cueSheetText", "cueSheetCsv"] {
        let exported = run_tool(
            &mut domain,
            "yeban_export_musicxml",
            json!({ "format": format }),
        );
        let warnings = exported["warnings"].as_array().expect("warnings");
        let duplicate = warnings
            .iter()
            .find(|warning| warning["code"] == json!("duplicatePlacementCueNumber"))
            .unwrap_or_else(|| panic!("{format} missing duplicate warning: {exported}"));
        assert_eq!(duplicate["count"], json!(1), "{exported}");
        assert_eq!(duplicate["cueCount"], json!(2), "{exported}");
        assert_eq!(duplicate["number"], json!("a1"), "{exported}");
        assert_eq!(duplicate["numbers"], json!(["a1"]), "{exported}");
        assert_eq!(
            duplicate["placementIds"],
            json!([p1_text, p2_text]),
            "{exported}"
        );
        let numbers = duplicate["duplicateNumbers"].as_array().expect("samples");
        assert_eq!(numbers.len(), 1, "{exported}");
        assert_eq!(numbers[0]["number"], json!("a1"), "{exported}");
        assert_eq!(
            numbers[0]["placementIds"],
            json!([p1_text, p2_text]),
            "{exported}"
        );
        assert_eq!(
            numbers[0]["placementIdsTruncated"],
            json!(false),
            "{exported}"
        );
        assert!(
            !warnings
                .iter()
                .any(|warning| warning["code"] == json!("orphanPlacementCue")),
            "duplicate warning must be distinct from orphan: {exported}"
        );
    }

    // Legacy duplicate cues survive unrelated edit + undo/redo: uniqueness
    // validation lives only in the new-write entry, not op replay.
    let track_id = project
        .tracks
        .iter()
        .find_map(|(track_id, track)| (!track.clips.is_empty()).then_some(*track_id))
        .expect("track with placement");
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id.to_string(),
            "autoMerge": true,
            "ops": [{ "kind": "setTrackGain", "gainDb": -2.0 }]
        }),
    );
    let _ = run_tool(&mut domain, "yeban_undo", json!({}));
    let _ = run_tool(&mut domain, "yeban_redo", json!({}));
    let active = domain.active_project().expect("active project");
    assert_eq!(active.placement_cues.get(&p1), Some(&cue_a));
    assert_eq!(active.placement_cues.get(&p2), Some(&cue_b));

    let _ = run_tool(&mut domain, "yeban_save_project", json!({}));
    let saved = std::fs::read(&path).expect("read resaved");
    let archive =
        read_project_container(&saved, &ContainerLimits::default()).expect("read resaved");
    assert_eq!(archive.project.placement_cues.get(&p1), Some(&cue_a));
    assert_eq!(archive.project.placement_cues.get(&p2), Some(&cue_b));
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn duplicate_cue_number_sample_bounds_cap_at_eight() {
    let mut project = samples::filled_project();
    let (track_id, template) = project
        .tracks
        .iter()
        .find_map(|(track_id, track)| {
            track
                .clips
                .values()
                .next()
                .map(|placement| (*track_id, *placement))
        })
        .expect("fixture placement");
    let mut placement_ids = vec![template.id];
    for _ in 1..10 {
        let placement_id = yeban_model::EntityId::new();
        let mut placement = template;
        placement.id = placement_id;
        project
            .tracks
            .get_mut(&track_id)
            .expect("track")
            .clips
            .insert(placement_id, placement);
        placement_ids.push(placement_id);
    }
    for (index, placement_id) in placement_ids.iter().enumerate() {
        project.placement_cues.insert(
            *placement_id,
            PlacementCue {
                name: format!("Cue {index}"),
                number: if index % 2 == 0 {
                    "D1".to_owned()
                } else {
                    " d1 ".to_owned()
                },
                notes: String::new(),
                standby: false,
            },
        );
    }
    let artifact = domain::cue_sheet::plan(&project, domain::cue_sheet::CueSheetFormat::Csv);
    let data = artifact.data();
    let warning = data["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .find(|warning| warning["code"] == json!("duplicatePlacementCueNumber"))
        .expect("duplicate warning");
    assert_eq!(warning["count"], json!(1), "{data}");
    assert_eq!(warning["cueCount"], json!(10), "{data}");
    let sample = &warning["duplicateNumbers"][0];
    assert_eq!(sample["number"], json!("d1"), "{data}");
    assert_eq!(sample["placementIdCount"], json!(10), "{data}");
    let ids = sample["placementIds"].as_array().expect("ids sample");
    assert_eq!(ids.len(), 8, "bounded sample must cap at 8: {data}");
    assert_eq!(sample["placementIdsTruncated"], json!(true), "{data}");
    assert_eq!(sample["omittedPlacementIdCount"], json!(2), "{data}");
}
