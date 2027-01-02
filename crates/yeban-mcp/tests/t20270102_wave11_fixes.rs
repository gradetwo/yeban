//! Regression tests for Wave 11 sandbox, overview HTML honesty, presets, and export guards (2027-01-02).

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::store::ENV_EXPORT_ROOT;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_exec(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270102-wave11-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_seed_project(domain: &mut Domain, tag: &str) -> (PathBuf, PathBuf, String) {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let opened = run_exec(
        domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": {
                "trackCount": 1,
                "notes": [
                    { "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 },
                    { "pitch": 64, "startTick": 960, "durationTicks": 480, "velocity": 96 },
                    { "pitch": 67, "startTick": 1920, "durationTicks": 480, "velocity": 96 },
                    { "pitch": 72, "startTick": 2880, "durationTicks": 480, "velocity": 96 }
                ]
            }
        }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    let project = domain.active_project().expect("active");
    let master = project.master_bus_track_id;
    let track_id = project
        .tracks
        .keys()
        .copied()
        .find(|id| *id != master)
        .expect("track id")
        .to_canonical_string();
    (dir, path, track_id)
}

#[test]
fn empty_export_root_env_rejects_loudly() {
    let mut domain = Domain::new();
    let (dir, _path, _track) = open_seed_project(&mut domain, "empty-env");
    let target = dir.join("score.musicxml");
    let prev = std::env::var_os(ENV_EXPORT_ROOT);

    // SAFETY: unit test binary isolates this env mutation within a single test function.
    unsafe {
        std::env::set_var(ENV_EXPORT_ROOT, "");
    }
    let res = run_exec(
        &mut domain,
        "yeban_export_musicxml",
        json!({
            "path": target.to_string_lossy(),
            "dryRun": true
        }),
    );
    // SAFETY: restore immediately before asserting.
    unsafe {
        match &prev {
            Some(v) => std::env::set_var(ENV_EXPORT_ROOT, v),
            None => std::env::remove_var(ENV_EXPORT_ROOT),
        }
    }
    assert_eq!(res["status"], "error", "{res}");
    assert_eq!(
        res["error"]["data"]["reason"], "emptyExportRootEnv",
        "{res}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn song_overview_html_discloses_beat_resolution_collapse() {
    let mut domain = Domain::new();
    let (dir, _path, _track) = open_seed_project(&mut domain, "overview-html");

    let beat = run_exec(
        &mut domain,
        "get_song_overview",
        json!({ "format": "html", "resolution": "beat" }),
    );
    assert_eq!(beat["status"], "success", "{beat}");
    let beat_html = beat["data"].as_str().expect("beat html");
    assert!(
        beat_html.contains("resolution-note") && beat_html.contains("beat-level"),
        "beat-resolution HTML must disclose bar-level chart aggregation"
    );

    let bar = run_exec(
        &mut domain,
        "get_song_overview",
        json!({ "format": "html", "resolution": "bar" }),
    );
    assert_eq!(bar["status"], "success", "{bar}");
    let bar_html = bar["data"].as_str().expect("bar html");
    assert!(
        !bar_html.contains("resolution-note"),
        "bar-resolution HTML must not show beat collapse note"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_musicxml_dry_run_rejects_missing_parent_dir_and_query_fields_order_independent() {
    let mut domain = Domain::new();
    let (dir, _path, track_str) = open_seed_project(&mut domain, "mxml-and-fields");

    let missing_parent = dir.join("no-such-dir").join("score.musicxml");
    let export_err = run_exec(
        &mut domain,
        "yeban_export_musicxml",
        json!({
            "path": missing_parent.to_string_lossy(),
            "dryRun": true
        }),
    );
    assert_eq!(export_err["status"], "error", "{export_err}");

    let empty_cats = run_exec(
        &mut domain,
        "yeban_apply_preset",
        json!({
            "presetId": "piano",
            "trackId": track_str,
            "categories": []
        }),
    );
    assert_eq!(empty_cats["status"], "error", "{empty_cats}");

    let q1 = run_exec(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks.mix", "clip_pool.usage"] }),
    );
    let q2 = run_exec(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.usage", "tracks.mix"] }),
    );
    assert_eq!(q1["status"], "success", "{q1}");
    assert_eq!(q1, q2, "query_project fields must be order-independent");

    let _ = std::fs::remove_dir_all(&dir);
}
