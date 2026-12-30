//! T-FIX-2020594: (1) ISS-MYA0TSS5-FC55E8 `yeban_export_stems` dryRun preview
//! must be the real plan (empty tracks skipped, same count/paths/numbering),
//! and a muted skip keeps its filename index slot as `stemIndexRuleNote`
//! promises. (2) ISS-MYA1CBTD-64D32B split-mode import receipt: createdTracks
//! names are the actual track names, and the track-name loss counts only
//! names that truly landed nowhere.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args))
        .unwrap_or_else(|error| panic!("{name} plan failed: {error:?}"));
    let resp = domain::apply(domain, plan)
        .unwrap_or_else(|error| panic!("{name} apply failed: {error:?}"));
    let value = resp.to_value();
    assert_eq!(value["status"], json!("success"), "{name}: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020594-{tag}-{}-{}",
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

fn file_names(stems: &Value) -> Vec<String> {
    stems
        .as_array()
        .expect("stems array")
        .iter()
        .map(|row| {
            let path = row["path"].as_str().expect("stem path");
            path.rsplit(['/', '\\'])
                .next()
                .expect("file name")
                .to_owned()
        })
        .collect()
}

fn skipped_reasons(skipped: &Value) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = skipped
        .as_array()
        .expect("skippedTracks array")
        .iter()
        .map(|row| {
            (
                row["name"].as_str().expect("skipped name").to_owned(),
                row["reason"].as_str().expect("skipped reason").to_owned(),
            )
        })
        .collect();
    rows.sort();
    rows
}

#[test]
fn stems_dry_run_preview_is_the_real_plan() {
    let dir = scratch_dir("dryrun");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "sample": "default" }),
    );

    let dry_dir = dir.join("dry");
    let preview = domain::preview(
        &domain,
        &call(
            "yeban_export_stems",
            json!({ "outDir": dry_dir.display().to_string(), "dryRun": true }),
        ),
    )
    .expect("dryRun preview");
    let real_dir = dir.join("real");
    let real = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": real_dir.display().to_string() }),
    );

    assert_eq!(
        preview["stemCount"], real["stemCount"],
        "dryRun stemCount must equal the real export: preview={preview} real={real}"
    );
    assert_eq!(
        file_names(&preview["stems"]),
        file_names(&real["stems"]),
        "dryRun paths must be exactly the files the real export writes"
    );
    assert_eq!(
        skipped_reasons(&preview["skippedTracks"]),
        skipped_reasons(&real["skippedTracks"]),
        "dryRun skippedTracks must match the real export (empty tracks included)"
    );
    assert!(
        skipped_reasons(&real["skippedTracks"])
            .iter()
            .any(|(_, reason)| reason == "emptyTrack"),
        "fixture must actually contain empty tracks: {real}"
    );
}

#[test]
fn stems_dry_run_explicit_empty_track_promises_no_stem() {
    let dir = scratch_dir("explicit-empty");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "sample": "default" }),
    );
    let project = domain.active_project().expect("active").clone();
    let empty_id = project
        .tracks
        .iter()
        .find(|(id, track)| **id != project.master_bus_track_id && track.clips.is_empty())
        .map(|(id, _)| id.to_canonical_string())
        .expect("sample has an empty track");

    let preview = domain::preview(
        &domain,
        &call(
            "yeban_export_stems",
            json!({
                "outDir": dir.join("dry").display().to_string(),
                "dryRun": true,
                "trackIds": [empty_id],
            }),
        ),
    )
    .expect("dryRun preview");
    assert_eq!(
        preview["stemCount"],
        json!(0),
        "explicit empty track must not promise a stem: {preview}"
    );
    assert!(
        skipped_reasons(&preview["skippedTracks"])
            .iter()
            .any(|(_, reason)| reason == "emptyTrack"),
        "preview must disclose the emptyTrack skip: {preview}"
    );
}

#[test]
fn stems_muted_skip_keeps_its_index_slot() {
    let dir = scratch_dir("muted-slot");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "sample": "default" }),
    );
    let baseline = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": dir.join("base").display().to_string() }),
    );
    let first = &baseline["stems"][0];
    let first_id = first["trackId"].as_str().expect("first trackId").to_owned();
    let first_name = file_names(&baseline["stems"])[0].clone();
    assert!(
        first_name.starts_with("0001."),
        "first stem is index 1: {first_name}"
    );

    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [{ "kind": "setTrackMute", "trackId": first_id, "value": true }],
            "autoMerge": true,
        }),
    );
    let muted = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": dir.join("muted").display().to_string() }),
    );
    let names = file_names(&muted["stems"]);
    assert!(
        !names.is_empty() && names.iter().all(|name| !name.starts_with("0001.")),
        "muted first track keeps slot 0001 empty (no renumbering): {names:?}"
    );
    assert_eq!(
        names,
        file_names(&baseline["stems"])[1..].to_vec(),
        "remaining stems keep their baseline file names"
    );
}

fn split_import_receipt(tag: &str, export_tool: &str, import_tool: &str, file_name: &str) -> Value {
    let dir = scratch_dir(tag);
    let source_path = dir.join("source.yeban");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": source_path.display().to_string(),
            "create": true,
            "title": "RT",
            "bpm": 97,
            "seed": { "trackCount": 2 },
        }),
    );
    let exported = dir.join(file_name);
    run_tool(
        &mut domain,
        export_tool,
        json!({ "path": exported.display().to_string() }),
    );
    run_tool(&mut domain, "yeban_close_project", json!({}));

    let target_path = dir.join("target.yeban");
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": target_path.display().to_string(),
            "create": true,
            "seed": { "trackCount": 1 },
        }),
    );
    let receipt = run_tool(
        &mut domain,
        import_tool,
        json!({ "path": exported.display().to_string() }),
    );
    let project = domain.active_project().expect("active").clone();
    for created in receipt["createdTracks"].as_array().expect("createdTracks") {
        let track_id = created["trackId"].as_str().expect("created trackId");
        let actual = project
            .tracks
            .iter()
            .find(|(id, _)| id.to_canonical_string() == track_id)
            .map(|(_, track)| track.name.clone())
            .unwrap_or_else(|| panic!("created track {track_id} must exist"));
        assert_eq!(
            created["name"].as_str(),
            Some(actual.as_str()),
            "createdTracks name must be the actual track name: {receipt}"
        );
    }
    receipt
}

#[test]
fn import_split_receipt_names_and_track_name_loss_are_truthful() {
    for (tag, export_tool, import_tool, file_name) in [
        ("midi", "yeban_export_midi", "yeban_import_midi", "a.mid"),
        (
            "musicxml",
            "yeban_export_musicxml",
            "yeban_import_musicxml",
            "a.musicxml",
        ),
    ] {
        let receipt = split_import_receipt(tag, export_tool, import_tool, file_name);
        let created = receipt["createdTracks"].as_array().expect("createdTracks");
        assert!(
            !created.is_empty(),
            "{tag}: split import must report created tracks: {receipt}"
        );
        let track_name_loss = &receipt["losses"]["aux_events"]["track-name"];
        assert_eq!(
            track_name_loss["dropped"],
            json!(0),
            "{tag}: every source track name landed (split tracks + title), \
             none may be counted dropped: {receipt}"
        );
        let reason = receipt["losses"]["aux_reasons"]["track-name"].as_str();
        assert!(
            reason.is_none(),
            "{tag}: no track-name loss reason may claim created names were dropped: {receipt}"
        );
    }
}
