//! T-FIX-2020754: export_stems disclosure caliber.
//! - dryRun preview must disclose frames/maxFrames/durationSource and
//!   reject over-cap plans exactly like the real export (no false success).
//! - exportEnd truncation/fallback warnings must reach the stems preview,
//!   receipt and manifest (not only render_master).
//! - export_midi/export_musicxml receipts disclose endTick/durationSeconds
//!   under the same tempo-integral definition.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{ExportEndConfig, ExportEndMode};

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
        "yeban-tfix-2020754-{tag}-{}-{}",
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

fn warning_codes(value: &Value) -> Vec<String> {
    value["warnings"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["code"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn stems_dry_run_discloses_frames_cap_and_export_end_truncation() {
    let dir = scratch_dir("truncation");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "sample": "default" }),
    );
    // Truncate the export to 0.1s via project exportEnd: content is longer,
    // so every stems surface must warn instead of silently cutting.
    run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "setProjectConfig": { "exportEnd": { "endMode": "fixedDuration", "endDurationSeconds": 0.1 } } }),
    );

    let preview = domain::preview(
        &domain,
        &call(
            "yeban_export_stems",
            json!({ "outDir": dir.join("dry").display().to_string(), "dryRun": true }),
        ),
    )
    .expect("dryRun preview");
    let frames = preview["frames"].as_u64().expect("preview frames");
    assert!(frames > 0, "preview frames: {preview}");
    assert_eq!(
        preview["maxFrames"].as_u64(),
        Some(172_800_000),
        "preview must disclose the frame cap: {preview}"
    );
    assert_eq!(
        preview["durationSource"].as_str(),
        Some("project.exportEnd.fixedDuration"),
        "preview durationSource: {preview}"
    );
    let seconds = preview["durationSeconds"]
        .as_f64()
        .expect("preview durationSeconds");
    assert!((seconds - 0.1).abs() < 0.01, "preview seconds {seconds}");
    assert!(
        warning_codes(&preview)
            .iter()
            .any(|code| code == "exportEndTruncated"),
        "preview must warn about exportEnd truncation: {preview}"
    );

    let real_dir = dir.join("real");
    let real = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": real_dir.display().to_string() }),
    );
    assert_eq!(
        real["stemsBasis"]["audioFramesPerRender"].as_u64(),
        Some(frames),
        "preview frames must equal the real basis frames: preview={preview} real={real}"
    );
    assert_eq!(
        real["durationSource"].as_str(),
        Some("project.exportEnd.fixedDuration"),
        "receipt durationSource: {real}"
    );
    assert_eq!(
        real["maxFrames"].as_u64(),
        Some(172_800_000),
        "receipt cap: {real}"
    );
    assert!(
        warning_codes(&real)
            .iter()
            .any(|code| code == "exportEndTruncated"),
        "receipt must warn about exportEnd truncation: {real}"
    );

    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(real_dir.join("stems-manifest.json")).expect("manifest"),
    )
    .expect("manifest json");
    assert_eq!(
        manifest["durationSource"].as_str(),
        Some("project.exportEnd.fixedDuration"),
        "manifest durationSource: {manifest}"
    );
    assert!(
        warning_codes(&manifest)
            .iter()
            .any(|code| code == "exportEndTruncated"),
        "manifest must warn about exportEnd truncation: {manifest}"
    );
}

#[test]
fn stems_dry_run_rejects_over_cap_like_real_export() {
    let dir = scratch_dir("over-cap");
    // Legacy persisted project with an over-cap padding (new writes reject at
    // setProjectConfig) must still make dryRun reject loudly and name the source.
    let seed_path = dir.join("legacy.yeban");
    let mut seed_domain = Domain::new();
    run_tool(
        &mut seed_domain,
        "yeban_open_project",
        json!({ "path": seed_path.display().to_string(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let mut legacy = seed_domain.active_project().expect("seed").clone();
    let _ = run_tool(&mut seed_domain, "yeban_close_project", json!({}));
    legacy.set_export_end_config(Some(ExportEndConfig {
        end_mode: ExportEndMode::LastNote,
        end_padding_seconds: Some(4000.0),
        end_duration_seconds: None,
        end_marker_name: None,
    }));
    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(seed_path, legacy, false, BTreeMap::new())
        .expect("open legacy project");
    let dry_dir = dir.join("dry");
    let error = domain::preview(
        &domain,
        &call(
            "yeban_export_stems",
            json!({ "outDir": dry_dir.display().to_string(), "dryRun": true }),
        ),
    )
    .expect_err("over-cap dryRun must reject, not preview false success");
    let text = format!("{error:?}");
    assert!(
        text.contains("maxFrames") && text.contains("projectConfig.exportEnd"),
        "rejection must name the cap and exportEnd source: {text}"
    );
    assert!(!dry_dir.exists(), "dryRun must not create the output dir");
}

#[test]
fn stems_export_end_marker_fallback_warns_in_preview_and_receipt() {
    let dir = scratch_dir("marker-fallback");
    // Seed project (no audio assets) so in-memory reopen is not blocked.
    let seed_path = dir.join("seed.yeban");
    let mut seed_domain = Domain::new();
    run_tool(
        &mut seed_domain,
        "yeban_open_project",
        json!({ "path": seed_path.display().to_string(), "create": true, "title": "seed" }),
    );
    let mut project = seed_domain.active_project().expect("seed").clone();
    let _ = run_tool(&mut seed_domain, "yeban_close_project", json!({}));
    // Simulate an old project whose exportEnd marker no longer exists
    // (write-side validation prevents creating this through the tool).
    project.set_export_end_config(Some(ExportEndConfig {
        end_mode: ExportEndMode::Marker,
        end_padding_seconds: None,
        end_duration_seconds: None,
        end_marker_name: Some("NO_SUCH_MARKER".to_owned()),
    }));
    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(seed_path, project, false, BTreeMap::new())
        .expect("open in memory");

    let preview = domain::preview(
        &domain,
        &call(
            "yeban_export_stems",
            json!({ "outDir": dir.join("dry").display().to_string(), "dryRun": true }),
        ),
    )
    .expect("dryRun preview");
    assert!(
        warning_codes(&preview)
            .iter()
            .any(|code| code == "exportEndMarkerNotFound"),
        "preview must warn about marker fallback: {preview}"
    );

    let real = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": dir.join("real").display().to_string() }),
    );
    assert!(
        warning_codes(&real)
            .iter()
            .any(|code| code == "exportEndMarkerNotFound"),
        "receipt must warn about marker fallback: {real}"
    );
}

#[test]
fn midi_musicxml_receipts_disclose_end_tick_and_duration() {
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "sample": "default" }),
    );

    let midi = run_tool(&mut domain, "yeban_export_midi", json!({}));
    let midi_end = midi["endTick"].as_u64().expect("midi endTick");
    assert!(midi_end > 0, "midi endTick: {midi}");
    let midi_seconds = midi["durationSeconds"]
        .as_f64()
        .expect("midi durationSeconds");
    assert!(midi_seconds > 0.0, "midi durationSeconds: {midi}");

    let xml = run_tool(&mut domain, "yeban_export_musicxml", json!({}));
    let xml_end = xml["endTick"].as_u64().expect("musicxml endTick");
    assert!(xml_end > 0, "musicxml endTick: {xml}");
    let xml_seconds = xml["durationSeconds"]
        .as_f64()
        .expect("musicxml durationSeconds");
    assert!(xml_seconds > 0.0, "musicxml durationSeconds: {xml}");
    assert_eq!(
        midi_end, xml_end,
        "midi/musicxml endTick must share one definition: midi={midi_end} xml={xml_end}"
    );
    assert!(
        (midi_seconds - xml_seconds).abs() < 1e-6,
        "midi/musicxml durationSeconds must agree: {midi_seconds} vs {xml_seconds}"
    );
}
