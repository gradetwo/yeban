//! T-FIX-2021207 (ISS-MYC9JV9U-5D7255): `yeban_export_stems` dryRun preview
//! must mirror the real receipt/manifest `skippedTracks[]` vocabulary:
//! camelCase `reason` (`mutedTrack` / `masterBusTrack`) plus a `hint`,
//! never PascalCase (`MutedTrack` / `MasterBusTrack`) without a hint.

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
        "yeban-tfix-2021207-{tag}-{}-{}",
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

fn skipped_row<'a>(skipped: &'a Value, track_id: &str) -> &'a Value {
    skipped
        .as_array()
        .expect("skippedTracks array")
        .iter()
        .find(|row| row["trackId"] == json!(track_id))
        .unwrap_or_else(|| panic!("track {track_id} must be in skippedTracks: {skipped}"))
}

#[test]
fn stems_dry_run_skipped_vocabulary_mirrors_real_receipt_and_manifest() {
    let dir = scratch_dir("vocabulary");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": dir.join("project.yeban").display().to_string(),
            "create": true,
            "title": "SkipVocabulary",
            "seed": { "trackCount": 2 },
        }),
    );
    let project = domain.active_project().expect("active").clone();
    let master_id = project.master_bus_track_id.to_canonical_string();
    let muted_id = project
        .tracks
        .keys()
        .find(|id| **id != project.master_bus_track_id)
        .map(|id| id.to_canonical_string())
        .expect("seed has a non-master track");
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [{ "kind": "setTrackMute", "trackId": muted_id, "value": true }],
            "autoMerge": true,
        }),
    );

    let preview = domain::preview(
        &domain,
        &call(
            "yeban_export_stems",
            json!({ "outDir": dir.join("dry").display().to_string(), "dryRun": true }),
        ),
    )
    .expect("dryRun preview");
    let real_dir = dir.join("real");
    let real = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": real_dir.display().to_string() }),
    );
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(real_dir.join("stems-manifest.json")).expect("manifest file"),
    )
    .expect("manifest json");

    // One vocabulary across all three surfaces, row for row.
    assert_eq!(
        preview["skippedTracks"], real["skippedTracks"],
        "dryRun skippedTracks must equal the real receipt: preview={preview} real={real}"
    );
    assert_eq!(
        real["skippedTracks"], manifest["skippedTracks"],
        "real receipt skippedTracks must equal the manifest: real={real} manifest={manifest}"
    );

    for (surface, skipped) in [
        ("dryRun", &preview["skippedTracks"]),
        ("real", &real["skippedTracks"]),
        ("manifest", &manifest["skippedTracks"]),
    ] {
        let muted = skipped_row(skipped, &muted_id);
        assert_eq!(
            muted["reason"],
            json!("mutedTrack"),
            "{surface} muted reason must be camelCase: {muted}"
        );
        assert_eq!(
            muted["hint"],
            json!("track is muted; pass includeMuted: true to export muted stems"),
            "{surface} muted row must carry the includeMuted hint: {muted}"
        );
        let master = skipped_row(skipped, &master_id);
        assert_eq!(
            master["reason"],
            json!("masterBusTrack"),
            "{surface} master reason must be camelCase: {master}"
        );
        let hint = master["hint"].as_str().unwrap_or_default();
        assert!(
            hint.contains("master"),
            "{surface} master row must carry a hint naming the master bus: {master}"
        );
    }
}
