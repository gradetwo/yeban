//! T-FIX-2020435: removing a placement clears its cue in the same
//! transaction (undo restores it), loading a legacy project with an orphan
//! cue discloses and prunes it, cue-sheet export warnings distinguish an
//! orphan cue from an unmerged proposal, and the gain column names its
//! source (track volume, not cue/clip gain).

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain, cue_sheet};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::{ContainerLimits, read_project_container, write_project_container};
use yeban_model::{EntityId, PlacementCue, samples};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir() -> PathBuf {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-cue-orphan-{}-{}-{seq}",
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

fn warning_codes(data: &Value) -> Vec<String> {
    data["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .map(|w| w["code"].as_str().expect("warning code").to_owned())
        .collect()
}

#[test]
fn remove_placement_clears_cue_undo_restores_and_gain_names_track_source() {
    let dir = scratch_dir();
    let path = dir.join("cue-orphan.yeban");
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

    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "Cue Clip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    )["project"]
        .clone();
    let placement_id = project["tracks"][&track_id]["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .find_map(|(pid, placement)| (placement["clip_id"] == json!(clip_id)).then(|| pid.clone()))
        .expect("placement");
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setPlacementCue", "trackId": track_id, "placementId": placement_id, "name": "Opening", "number": "Q1", "notes": "GO", "standby": true }
            ]
        }),
    );
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{ "kind": "setTrackGain", "gainDb": -3.5 }]
        }),
    );

    // Gain column names the track source in csv, text and receipt alike;
    // the old ambiguous gainDb column is gone (renamed, not redefined).
    let csv = run_tool(
        &mut domain,
        "yeban_export_musicxml",
        json!({ "format": "cueSheetCsv" }),
    );
    let csv_text = csv["content"].as_str().expect("csv content");
    assert!(
        csv_text
            .lines()
            .next()
            .expect("header")
            .ends_with(",trackGainDb"),
        "csv header must name track gain source: {csv_text}"
    );
    assert!(
        !csv_text.contains(",gainDb"),
        "old gainDb column must be gone: {csv_text}"
    );
    assert!(
        csv_text.contains(",-3.5"),
        "track volume value exported: {csv_text}"
    );
    assert_eq!(csv["gainSource"], json!("track.volume_db"), "{csv}");
    assert_eq!(csv["gainColumnRenamedFrom"], json!("gainDb"), "{csv}");
    assert_eq!(csv["warningCount"], json!(0), "{csv}");
    assert_eq!(csv["warnings"], json!([]), "{csv}");
    let text = run_tool(
        &mut domain,
        "yeban_export_musicxml",
        json!({ "format": "cueSheetText" }),
    );
    let text_content = text["content"].as_str().expect("text content");
    assert!(
        text_content.contains("trackGain=-3.5dB"),
        "text form must name track gain source: {text_content}"
    );
    assert!(
        !text_content.contains("| gain="),
        "old gain label gone: {text_content}"
    );

    // Remove the placement: its cue is cleared in the same transaction, so
    // save + reopen carries no orphan and export warns about nothing.
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "remove", "placementId": placement_id }
        }),
    );
    let exported = run_tool(
        &mut domain,
        "yeban_export_musicxml",
        json!({ "format": "cueSheetCsv" }),
    );
    assert_eq!(exported["warningCount"], json!(0), "{exported}");
    assert_eq!(exported["warnings"], json!([]), "{exported}");
    let _ = run_tool(&mut domain, "yeban_save_project", json!({}));
    let bytes = std::fs::read(&path).expect("read saved project");
    let archive =
        read_project_container(&bytes, &ContainerLimits::default()).expect("read container");
    assert!(
        archive.project.placement_cues.is_empty(),
        "removed placement cue must not persist: {:?}",
        archive.project.placement_cues
    );

    // Undo restores placement and cue together; redo removes both again.
    let _ = run_tool(&mut domain, "yeban_undo", json!({}));
    let project = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    )["project"]
        .clone();
    let restored = &project["tracks"][&track_id]["clips"][&placement_id];
    assert_eq!(
        restored["number"],
        json!("Q1"),
        "undo restores cue: {project}"
    );
    assert_eq!(restored["name"], json!("Opening"), "{project}");
    let _ = run_tool(&mut domain, "yeban_redo", json!({}));
    let exported = run_tool(
        &mut domain,
        "yeban_export_musicxml",
        json!({ "format": "cueSheetCsv" }),
    );
    assert_eq!(
        exported["warnings"],
        json!([]),
        "redo clears cue again: {exported}"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn orphan_cue_load_disclosure_and_warning_codes_distinguish_causes() {
    // Legacy project carrying an orphan cue (placement long gone).
    let mut project = samples::filled_project();
    let orphan_id = EntityId::new();
    project.placement_cues.insert(
        orphan_id,
        PlacementCue {
            name: "Ghost".to_owned(),
            number: "Q99".to_owned(),
            notes: String::new(),
            standby: false,
        },
    );

    // Export planning over an in-memory orphan warns with its own code,
    // bounded ids and a count consistent with warningCount.
    let artifact = cue_sheet::plan(&project, cue_sheet::CueSheetFormat::Csv);
    let data = artifact.data();
    assert_eq!(data["warningCount"], json!(1), "{data}");
    assert_eq!(warning_codes(&data), vec!["orphanPlacementCue".to_owned()]);
    let warning = &data["warnings"][0];
    assert_eq!(warning["count"], json!(1), "{warning}");
    assert_eq!(
        warning["placementIds"],
        json!([orphan_id.to_canonical_string()]),
        "{warning}"
    );
    assert_eq!(warning["placementIdsTruncated"], json!(false), "{warning}");

    // Loading the legacy file discloses the orphan and prunes it; the next
    // save persists the cleanup (the recovery path), never silent retention.
    let dir = scratch_dir();
    let path = dir.join("legacy-orphan.yeban");
    let assets: std::collections::BTreeMap<_, _> =
        samples::filled_project_assets().into_iter().collect();
    let bytes = write_project_container(&project, &[], &assets).expect("write legacy container");
    std::fs::write(&path, &bytes).expect("write legacy file");
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    let notes = opened["warnings"].as_array().expect("open warnings");
    assert!(
        notes.iter().any(|note| {
            note["message"]
                .as_str()
                .is_some_and(|m| m.contains(&orphan_id.to_canonical_string()))
        }),
        "open must disclose orphan cue id: {opened}"
    );
    let exported = run_tool(
        &mut domain,
        "yeban_export_musicxml",
        json!({ "format": "cueSheetCsv" }),
    );
    assert_eq!(
        exported["warnings"],
        json!([]),
        "orphan pruned on load: {exported}"
    );
    let _ = run_tool(&mut domain, "yeban_save_project", json!({}));
    let saved = std::fs::read(&path).expect("read resaved");
    let archive = read_project_container(&saved, &ContainerLimits::default())
        .expect("read resaved container");
    assert!(
        !archive.project.placement_cues.contains_key(&orphan_id),
        "cleanup persists on save"
    );

    // An unmerged proposal is a different warning code from an orphan cue.
    let clip_id = project
        .clip_pool
        .keys()
        .next()
        .expect("fixture clip")
        .to_canonical_string();
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": false,
            "ops": [{ "kind": "setClipName", "clipId": clip_id, "name": "Renamed In Proposal" }]
        }),
    );
    let exported = run_tool(
        &mut domain,
        "yeban_export_musicxml",
        json!({ "format": "cueSheetCsv" }),
    );
    assert_eq!(exported["warningCount"], json!(1), "{exported}");
    assert_eq!(
        warning_codes(&exported),
        vec!["pendingProposals".to_owned()],
        "{exported}"
    );
    assert_eq!(exported["warnings"][0]["count"], json!(1), "{exported}");

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
