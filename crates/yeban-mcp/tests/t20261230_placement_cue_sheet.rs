//! T-FIX-2020334: placement-level cue identity (name/number/notes/standby)
//! stays independent from the shared clip and other placements, persists in
//! the project, and exports a three-act / 24-cue cue sheet through MCP.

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
    let dir = std::env::temp_dir().join(format!(
        "yeban-cue-sheet-{}-{}",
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

fn query_tracks(domain: &mut Domain) -> Value {
    run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id", "clip_pool"], "limit": 200 }),
    )["project"]
        .clone()
}

fn placements_of_clip(project: &Value, clip_id: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let tracks = project["tracks"].as_object().expect("tracks");
    for (track_id, track) in tracks {
        let Some(clips) = track["clips"].as_object() else {
            continue;
        };
        for (placement_id, placement) in clips {
            if placement["clip_id"] == json!(clip_id) {
                out.push((track_id.clone(), placement_id.clone()));
            }
        }
    }
    out
}

#[test]
fn placement_cue_identity_is_independent_persistent_and_exportable() {
    let dir = scratch_dir();
    let path = dir.join("stage-three-acts.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let project = query_tracks(&mut domain);
    let master = project["master_bus_track_id"].as_str().expect("master");
    let track_id = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .cloned()
        .expect("stage track");

    // Drop the sample seed's Motif placement so this fixture has exactly 24 cues.
    if let Some((seed_clip_id, _)) = project["clip_pool"]
        .as_object()
        .expect("clip_pool")
        .iter()
        .find(|(_, entry)| entry["name"] == json!("Motif"))
    {
        let seed_placement = project["tracks"][&track_id]["clips"]
            .as_object()
            .expect("seed clips")
            .iter()
            .find_map(|(pid, placement)| {
                (placement["clip_id"] == json!(seed_clip_id)).then(|| pid.clone())
            });
        if let Some(seed_placement) = seed_placement {
            let _ = run_tool(
                &mut domain,
                "yeban_edit_notes",
                json!({
                    "clipId": seed_clip_id,
                    "autoMerge": true,
                    "ops": [],
                    "placement": { "kind": "remove", "placementId": seed_placement }
                }),
            );
        }
    }

    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "Opening Loop",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();

    // Three acts spanning 24 cues (8 cues / act, one every 960 ticks).
    for (name, start, end) in [
        ("Act I", 0u64, 7680u64),
        ("Act II", 7680, 15360),
        ("Act III", 15360, 23040),
    ] {
        let section_id = yeban_model::EntityId::new().to_canonical_string();
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{
                    "kind": "setSection",
                    "section": {
                        "sectionId": section_id,
                        "create": true,
                        "name": name,
                        "startTick": start,
                        "endTick": end
                    }
                }]
            }),
        );
    }

    for index in 1..24u64 {
        let tick = index * 960;
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "add", "startTick": tick, "durationTicks": 480 }
            }),
        );
    }

    let project = query_tracks(&mut domain);
    let mut placements = placements_of_clip(&project, &clip_id);
    assert_eq!(placements.len(), 24, "shared clip must have 24 placements");
    placements.sort_by_key(|(track_id, placement_id)| {
        project["tracks"][track_id]["clips"][placement_id]["start_tick"]
            .as_u64()
            .expect("placement start_tick")
    });
    // Give every placement its own cue identity (trackId is required by
    // the op schema; no top-level trackId/clipId needed).
    for (index, (track_id, placement_id)) in placements.iter().enumerate() {
        let n = index + 1;
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{
                    "kind": "setPlacementCue", "trackId": track_id,
                    "placementId": placement_id,
                    "name": format!("Cue {n}"),
                    "number": format!("Q{n}"),
                    "notes": format!("GO on cue {n}"),
                    "standby": n.is_multiple_of(4)
                }]
            }),
        );
    }

    let project = query_tracks(&mut domain);
    let placements = placements_of_clip(&project, &clip_id);
    let mut numbers = Vec::new();
    let mut names = Vec::new();
    for (_, placement_id) in &placements {
        let all_tracks = project["tracks"].as_object().expect("tracks");
        let placement = all_tracks
            .values()
            .find_map(|track| {
                track["clips"]
                    .get(placement_id)
                    .filter(|p| p.get("number").is_some())
            })
            .expect("cue placement");
        numbers.push(placement["number"].as_str().expect("number").to_owned());
        let name = placement["name"].as_str().expect("name").to_owned();
        let n: u64 = placement["number"]
            .as_str()
            .unwrap()
            .trim_start_matches('Q')
            .parse()
            .unwrap();
        assert_eq!(name, format!("Cue {n}"));
        names.push(name);
        assert_eq!(placement["notes"], json!(format!("GO on cue {n}")));
        assert_eq!(
            placement["standby"].as_bool().expect("standby"),
            n.is_multiple_of(4)
        );
    }
    numbers.sort_by_key(|v| v.trim_start_matches('Q').parse::<u64>().unwrap());
    names.sort_by_key(|v| v.trim_start_matches("Cue ").parse::<u64>().unwrap());
    let expected_numbers: Vec<String> = (1..=24).map(|n| format!("Q{n}")).collect();
    let expected_names: Vec<String> = (1..=24).map(|n| format!("Cue {n}")).collect();
    assert_eq!(numbers, expected_numbers);
    assert_eq!(names, expected_names);

    // Shared clip name/index unchanged and not duplicated by cue writes.
    let clip_pool = project["clip_pool"].as_object().expect("clip_pool");
    assert_eq!(
        clip_pool
            .values()
            .filter(|entry| entry["name"] == json!("Opening Loop"))
            .count(),
        1,
        "shared clip must not be duplicated: {project}"
    );
    assert_eq!(clip_pool[&clip_id]["name"], json!("Opening Loop"));
    for (_, placement_id) in &placements {
        let placement = project["tracks"]
            .as_object()
            .expect("tracks")
            .values()
            .find_map(|track| track["clips"].get(placement_id))
            .expect("placement");
        assert_eq!(placement["clip_id"], json!(clip_id));
    }

    // Persist -> close -> reopen proves placement_cues travel in the .yeban file.
    let _ = run_tool(&mut domain, "yeban_save_project", json!({}));
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    let reloaded = query_tracks(&mut domain);
    let reloaded_placements = placements_of_clip(&reloaded, &clip_id);
    let mut reloaded_numbers = Vec::new();
    for (_, placement_id) in &reloaded_placements {
        let placement = reloaded["tracks"]
            .as_object()
            .expect("tracks")
            .values()
            .find_map(|track| track["clips"].get(placement_id))
            .expect("reloaded placement");
        reloaded_numbers.push(placement["number"].as_str().expect("number").to_owned());
        assert!(
            placement["name"]
                .as_str()
                .is_some_and(|v| v.starts_with("Cue "))
        );
    }
    reloaded_numbers.sort_by_key(|v| v.trim_start_matches('Q').parse::<u64>().unwrap());
    assert_eq!(reloaded_numbers, expected_numbers);

    // CSV cue-sheet export via MCP (text file path + bytes disclosed).
    let csv_path = dir.join("stage-cues.csv");
    let exported = run_tool(
        &mut domain,
        "yeban_export_musicxml",
        json!({
            "format": "cueSheetCsv",
            "path": csv_path.to_string_lossy(),
        }),
    );
    assert_eq!(exported["format"], json!("csv"));
    assert_eq!(exported["sections"], json!(3));
    assert_eq!(exported["cues"], json!(24));
    assert_eq!(exported["path"], json!(csv_path.to_string_lossy()));
    let csv_text = std::fs::read_to_string(&csv_path).expect("read cue csv");
    assert_eq!(exported["bytes"], json!(csv_text.len()));
    let mut csv_lines = csv_text.lines();
    assert!(
        csv_lines
            .next()
            .expect("csv header")
            .starts_with("kind,section,sectionStartTick")
    );
    let body: Vec<&str> = csv_lines.collect();
    assert_eq!(body.len(), 27, "3 section rows + 24 cue rows: {csv_text}");
    for act in ["Act I", "Act II", "Act III"] {
        assert!(csv_text.contains(act), "missing section {act}: {csv_text}");
    }
    for n in 1..=24 {
        assert!(
            csv_text.contains(&format!("Q{n},")),
            "missing cue Q{n}: {csv_text}"
        );
        assert!(
            csv_text.contains(&format!("Cue {n},")),
            "missing cue name {n}: {csv_text}"
        );
    }
    assert!(
        csv_text.contains("Opening Loop"),
        "missing clip name: {csv_text}"
    );
    assert!(
        csv_text.contains(",960,") && csv_text.contains(",0.500,"),
        "missing start/fade/gain columns: {csv_text}"
    );

    // Text form is also reachable inline and includes the same labels.
    let text_export = run_tool(
        &mut domain,
        "yeban_export_musicxml",
        json!({ "format": "cueSheetText" }),
    );
    let text = text_export["content"].as_str().expect("cue text");
    assert!(text.contains("Act III") && text.contains("Q24") && text.contains("Cue 24"));
    assert_eq!(text_export["inline"], json!(true));

    // Wrong extension and unknown format are loud failures, never silent.
    let wrong_ext = run_result(
        &mut domain,
        "yeban_export_musicxml",
        json!({ "format": "cueSheetCsv", "path": dir.join("cues.txt").to_string_lossy() }),
    );
    assert_eq!(wrong_ext["status"], json!("error"), "{wrong_ext}");
    assert_eq!(
        wrong_ext["error"]["data"]["reason"],
        json!("exportExtensionMismatch")
    );
    let unknown_format = run_result(
        &mut domain,
        "yeban_export_musicxml",
        json!({ "format": "not-a-format" }),
    );
    assert_eq!(unknown_format["status"], json!("error"), "{unknown_format}");
    assert_eq!(
        unknown_format["error"]["data"]["reason"],
        json!("unsupportedExportFormat")
    );

    // Invalid cue (control char) is loudly rejected by model validation.
    let (first_track, first_placement) = placements.first().expect("first placement");
    let bad = run_result(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setPlacementCue", "trackId": first_track, "placementId": first_placement, "name": "bad\u{0000}name" }]
        }),
    );
    assert_eq!(bad["status"], json!("error"), "{bad}");

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
