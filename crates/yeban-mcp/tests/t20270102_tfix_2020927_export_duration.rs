//! T-FIX-2020927 (ISS-MY7ZUZJ1-7210EF): export_midi / export_musicxml receipts
//! must disclose maxTick/endTick/durationSeconds (MusicXML also measures), with
//! tempo/time-signature map integration matching render_master and the same
//! disclosure under a constant-speed empty tempo_map.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{TimeSignature, YebanProjectV1};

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
        "yeban-tfix-2020927-{tag}-{}-{}",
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

/// Seed a one-MIDI-track project, stretch its placement to cover the note
/// range, then reopen it in memory after applying the test's map/meter edits.
fn seed_domain(
    dir: &Path,
    tag: &str,
    duration_ticks: u64,
    mutate: impl FnOnce(&mut YebanProjectV1),
) -> Domain {
    let path = dir.join(format!("{tag}.yeban"));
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
                    "durationTicks": duration_ticks,
                    "velocity": 100
                }]
            }
        }),
    );
    let mut project = domain.active_project().expect("active project").clone();
    run_tool(&mut domain, "yeban_close_project", json!({}));
    for track in project.tracks.values_mut() {
        for placement in track.clips.values_mut() {
            placement.duration_ticks = duration_ticks;
        }
    }
    mutate(&mut project);
    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(path, project, false, BTreeMap::new())
        .expect("open in-memory project");
    domain
}

fn measure_count(xml: &str) -> u64 {
    xml.matches("<measure number=").count() as u64
}

#[test]
fn tempo_map_exports_match_render_and_smf_end_tick() {
    let dir = scratch_dir("tempo-map");
    let end_tick = 11_520_u64;
    let mut domain = seed_domain(&dir, "tempo", end_tick, |project| {
        // 120 BPM for the first 1920 ticks (1.0 s), then 240 BPM for the
        // remaining 9600 ticks (2.5 s) => 3.5 s total.
        project.bpm = 120.0;
        project.tempo_map = BTreeMap::from([(1_920, 240.0)]);
        project.time_signature_map = BTreeMap::from([(
            3_840,
            TimeSignature {
                numerator: 3,
                denominator: 4,
            },
        )]);
    });

    let midi_path = dir.join("export.mid");
    let midi = run_tool(
        &mut domain,
        "yeban_export_midi",
        json!({ "path": midi_path.display().to_string() }),
    );
    let musicxml = run_tool(&mut domain, "yeban_export_musicxml", json!({}));
    let render = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "path": dir.join("master.wav").display().to_string(),
        }),
    );

    let parsed =
        yeban_midi::midi::parse_smf(&std::fs::read(&midi_path).expect("read exported midi"))
            .expect("parse exported SMF");
    assert_eq!(parsed.end_tick, end_tick, "SMF parsed max_tick");

    for (label, receipt) in [("midi", &midi), ("musicxml", &musicxml)] {
        assert_eq!(
            receipt["endTick"].as_u64(),
            Some(end_tick),
            "{label} endTick: {receipt}"
        );
        assert_eq!(
            receipt["maxTick"].as_u64(),
            Some(end_tick),
            "{label} maxTick: {receipt}"
        );
        let seconds = receipt["durationSeconds"]
            .as_f64()
            .unwrap_or_else(|| panic!("{label} durationSeconds missing: {receipt}"));
        assert!(
            (seconds - 3.5).abs() < 1e-6,
            "{label} durationSeconds must integrate tempo_map: {seconds}"
        );
    }

    let render_seconds = render["effectiveDurationSeconds"]
        .as_f64()
        .expect("render effectiveDurationSeconds");
    let render_frames = render["frames"].as_u64().expect("render frames");
    let render_rate = render["sampleRate"].as_u64().expect("render sampleRate");
    assert!(
        (render_seconds - render_frames as f64 / render_rate as f64).abs() < 1e-9,
        "render duration must equal frames/sampleRate: {render}"
    );
    for (label, receipt) in [("midi", &midi), ("musicxml", &musicxml)] {
        let seconds = receipt["durationSeconds"]
            .as_f64()
            .expect("durationSeconds");
        assert!(
            (seconds - render_seconds).abs() < 1e-6,
            "{label} durationSeconds {seconds} must match render {render_seconds}"
        );
    }

    let xml = musicxml["content"].as_str().expect("musicxml content");
    let actual_measures = measure_count(xml);
    assert!(
        actual_measures > 1,
        "fixture must produce multiple measures: {musicxml}"
    );
    assert_eq!(
        musicxml["measures"].as_u64(),
        Some(actual_measures),
        "musicxml measures must equal written <measure> count: {musicxml}"
    );
}

#[test]
fn constant_speed_empty_map_still_discloses_duration_and_ticks() {
    let dir = scratch_dir("constant");
    let end_tick = 3_840_u64;
    let mut domain = seed_domain(&dir, "constant", end_tick, |project| {
        project.bpm = 120.0;
        project.tempo_map.clear();
        project.time_signature_map.clear();
    });

    let midi = run_tool(&mut domain, "yeban_export_midi", json!({}));
    let musicxml = run_tool(&mut domain, "yeban_export_musicxml", json!({}));

    // 3840 ticks = 4 quarter notes at 120 BPM = 2.0 s.
    for (label, receipt) in [("midi", &midi), ("musicxml", &musicxml)] {
        assert_eq!(
            receipt["endTick"].as_u64(),
            Some(end_tick),
            "{label} endTick: {receipt}"
        );
        assert_eq!(
            receipt["maxTick"].as_u64(),
            Some(end_tick),
            "{label} maxTick: {receipt}"
        );
        let seconds = receipt["durationSeconds"]
            .as_f64()
            .unwrap_or_else(|| panic!("{label} durationSeconds missing: {receipt}"));
        assert!(
            (seconds - 2.0).abs() < 1e-6,
            "{label} constant-speed durationSeconds: {seconds}"
        );
    }

    let xml = musicxml["content"].as_str().expect("musicxml content");
    let actual_measures = measure_count(xml);
    assert!(actual_measures > 0, "constant-speed fixture has measures");
    assert_eq!(
        musicxml["measures"].as_u64(),
        Some(actual_measures),
        "constant-speed musicxml measures: {musicxml}"
    );
}
