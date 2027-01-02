//! T-FIX-2021059 regression: `exportEnd.endPaddingSeconds` must apply in
//! all three end modes. `fixedDuration` 1.0s + 2.0s padding previously
//! still produced 48000 frames with no warning, and +100000s padding
//! bypassed the frame cap, while `lastNote`/`marker` applied padding
//! and rejected over-cap plans. Effective frames/duration must be
//! disclosed on the stems preview, receipt and manifest.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{EntityId, SectionV3, YebanProjectV1};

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
    assert_eq!(value["status"].as_str(), Some("success"), "{name}: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2021059-{tag}-{}-{}",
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

/// Seed: one track, one note of 3840 ticks (2s at 120bpm/960PPQ = 96000
/// frames at 48kHz), plus section E1 ending at 7680 ticks (4s = 192000
/// frames) for marker mode.
fn seed_domain(dir: &Path) -> Domain {
    let path = dir.join("seed.yeban");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "seed": {
                "trackCount": 1,
                "notes": [{
                    "pitch": 69,
                    "startTick": 0,
                    "durationTicks": 3840,
                    "velocity": 100
                }]
            }
        }),
    );
    let mut project: YebanProjectV1 = domain.active_project().expect("active project").clone();
    run_tool(&mut domain, "yeban_close_project", json!({}));
    let section_id = EntityId::new();
    project.sections.insert(
        section_id,
        SectionV3 {
            id: section_id,
            name: "E1".to_owned(),
            start_tick: 3840,
            end_tick: 7680,
            color: None,
        },
    );
    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(path, project, false, BTreeMap::new())
        .expect("open in-memory project");
    domain
}

fn set_export_end(domain: &mut Domain, export_end: Value) {
    run_tool(
        domain,
        "yeban_export_diagnostics",
        json!({ "setProjectConfig": { "exportEnd": export_end } }),
    );
}

fn preview(domain: &Domain, dir: &Path) -> Result<Value, String> {
    domain::preview(
        domain,
        &call(
            "yeban_export_stems",
            json!({ "outDir": dir.display().to_string(), "dryRun": true }),
        ),
    )
    .map_err(|error| format!("{error:?}"))
}

fn assert_preview(domain: &Domain, dir: &Path, frames: u64, seconds: f64, source: &str) {
    let preview = preview(domain, dir).expect("stems dryRun preview");
    assert_eq!(
        preview["frames"].as_u64(),
        Some(frames),
        "preview frames: {preview}"
    );
    let disclosed = preview["durationSeconds"]
        .as_f64()
        .expect("preview durationSeconds");
    assert!(
        (disclosed - seconds).abs() < 1e-9,
        "preview durationSeconds {disclosed} != {seconds}: {preview}"
    );
    assert_eq!(
        preview["durationSource"].as_str(),
        Some(source),
        "preview durationSource: {preview}"
    );
}

#[test]
fn export_end_padding_applies_in_all_modes_and_over_cap_rejects() {
    let dir = scratch_dir("padding");
    let mut domain = seed_domain(&dir);
    let active: &YebanProjectV1 = domain.active_project().expect("active project");
    assert_eq!(active.sections.len(), 1, "seed section E1 must load");

    // fixedDuration: 1.0s + 2.0s padding = 3.0s = 144000 frames.
    set_export_end(
        &mut domain,
        json!({
            "endMode": "fixedDuration",
            "endDurationSeconds": 1.0,
            "endPaddingSeconds": 2.0
        }),
    );
    assert_preview(
        &domain,
        &dir.join("dry-fixed"),
        144_000,
        3.0,
        "project.exportEnd.fixedDuration",
    );

    // The real export receipt and manifest disclose the same effective
    // duration (frames + durationSeconds + durationSource).
    let real_dir = dir.join("real");
    let real = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": real_dir.display().to_string() }),
    );
    assert_eq!(real["frames"].as_u64(), Some(144_000), "receipt: {real}");
    assert_eq!(
        real["durationSeconds"].as_f64(),
        Some(3.0),
        "receipt durationSeconds: {real}"
    );
    assert_eq!(
        real["durationSource"].as_str(),
        Some("project.exportEnd.fixedDuration"),
        "receipt durationSource: {real}"
    );
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(real_dir.join("stems-manifest.json")).expect("manifest"),
    )
    .expect("manifest json");
    assert_eq!(
        manifest["frames"].as_u64(),
        Some(144_000),
        "manifest: {manifest}"
    );
    assert_eq!(
        manifest["durationSeconds"].as_f64(),
        Some(3.0),
        "manifest durationSeconds: {manifest}"
    );
    assert_eq!(
        manifest["durationSource"].as_str(),
        Some("project.exportEnd.fixedDuration"),
        "manifest durationSource: {manifest}"
    );

    // lastNote: content ends at 2.0s, +2.0s padding = 4.0s = 192000.
    set_export_end(
        &mut domain,
        json!({ "endMode": "lastNote", "endPaddingSeconds": 2.0 }),
    );
    assert_preview(
        &domain,
        &dir.join("dry-last"),
        192_000,
        4.0,
        "project.exportEnd.lastNote",
    );

    // marker: section E1 ends at 4.0s, +2.0s padding = 6.0s = 288000.
    set_export_end(
        &mut domain,
        json!({
            "endMode": "marker",
            "endMarkerName": "E1",
            "endPaddingSeconds": 2.0
        }),
    );
    assert_preview(
        &domain,
        &dir.join("dry-marker"),
        288_000,
        6.0,
        "project.exportEnd.marker",
    );

    // Over-cap padding now rejects at setter time in every mode, including
    // fixedDuration whose duration+padding sum exceeds the cap.
    for export_end in [
        json!({
            "endMode": "fixedDuration",
            "endDurationSeconds": 1.0,
            "endPaddingSeconds": 100000.0
        }),
        json!({
            "endMode": "fixedDuration",
            "endDurationSeconds": 3599.0,
            "endPaddingSeconds": 2.0
        }),
        json!({ "endMode": "lastNote", "endPaddingSeconds": 100000.0 }),
        json!({
            "endMode": "marker",
            "endMarkerName": "E1",
            "endPaddingSeconds": 100000.0
        }),
    ] {
        let call = call(
            "yeban_export_diagnostics",
            json!({ "setProjectConfig": { "exportEnd": export_end } }),
        );
        let error = domain::plan(&domain, &call)
            .and_then(|plan| domain::apply(&mut domain, plan))
            .expect_err("over-cap padding must reject at setter, not persist");
        let text = format!("{error:?}");
        assert!(
            text.contains("maxFrames") && text.contains("stateChanged"),
            "rejection must name the cap and stateChanged:false: {text}"
        );
    }
    // Previous valid marker config survives every refused write.
    let active = domain.active_project().expect("active project");
    let cfg = active
        .export_end_config()
        .expect("exportEnd stays configured");
    assert_eq!(cfg.end_mode, yeban_model::ExportEndMode::Marker);
    assert_eq!(cfg.end_padding_seconds, Some(2.0));
    let _ = std::fs::remove_dir_all(&dir);
}
