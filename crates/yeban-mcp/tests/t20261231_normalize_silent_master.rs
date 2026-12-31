//! T-FIX-2020690 (ISS-MYACNKIX-3D864F): `normalize: true` on a silent
//! master silently no-opped with `warnings: []`, while `targetLufs` on the
//! same master loudly errors. The render still succeeds (silence is a
//! legitimate export), but `warnings` must name the unmet normalize target.
//! The other two faces of the task (interval + tailSeconds disclosure and
//! the tail frame-cap bypass) are already fixed at the base tip and are
//! covered by t20261229_tfix_2020279 / t20261230_render_tail_preroll.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let value = domain::execute(domain, &call).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20261231-normalize-silent-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn warning_with_code<'a>(data: &'a Value, code: &str) -> Option<&'a Value> {
    data["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .find(|warning| warning["code"] == code)
}

#[test]
fn normalize_on_silent_master_warns_instead_of_silent_noop() {
    let dir = scratch_dir("main");
    let path = dir.join("song.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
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
    let project = domain.active_project().expect("active project").clone();
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(path, project, false, BTreeMap::new())
        .expect("open in-memory project");

    // Control: audible master, normalize applies and must not warn.
    let audible = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "normalize": true,
            "frames": 48000,
            "path": dir.join("audible.wav").to_string_lossy(),
        }),
    );
    assert_eq!(audible["normalize"]["requested"], json!(true), "{audible}");
    assert_eq!(audible["normalize"]["applied"], json!(true), "{audible}");
    assert!(
        warning_with_code(&audible, "normalizeSilentMaster").is_none(),
        "audible normalize must not warn normalizeSilentMaster: {}",
        audible["warnings"]
    );

    // Mute the only sounding track, then normalize the silent master.
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let track_id = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("one normal track")
        .clone();
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{ "kind": "setTrackMute", "trackId": track_id, "value": true }],
        }),
    );

    let silent = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "normalize": true,
            "frames": 48000,
            "overwrite": true,
            "path": dir.join("silent.wav").to_string_lossy(),
        }),
    );
    assert_eq!(silent["peak"]["before"].as_f64(), Some(0.0), "{silent}");
    assert_eq!(silent["peak"]["after"].as_f64(), Some(0.0), "{silent}");
    assert_eq!(silent["normalize"]["requested"], json!(true), "{silent}");
    assert_eq!(silent["normalize"]["applied"], json!(false), "{silent}");
    let warning = warning_with_code(&silent, "normalizeSilentMaster").unwrap_or_else(|| {
        panic!(
            "normalize on silent master must warn, not silently no-op: warnings={}",
            silent["warnings"]
        )
    });
    assert_eq!(warning["field"], json!("normalize"), "{warning}");
    assert_eq!(warning["peakBefore"].as_f64(), Some(0.0), "{warning}");
    assert_eq!(warning["peakAfter"].as_f64(), Some(0.0), "{warning}");
    assert!(
        warning["target"]
            .as_f64()
            .is_some_and(|target| target > 0.0),
        "warning must name the unmet target: {warning}"
    );
    assert!(
        warning["hint"]
            .as_str()
            .is_some_and(|hint| !hint.is_empty()),
        "warning must carry a hint: {warning}"
    );

    // Without normalize, a silent render must not gain this warning.
    let plain = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "frames": 48000,
            "overwrite": true,
            "path": dir.join("plain.wav").to_string_lossy(),
        }),
    );
    assert!(
        warning_with_code(&plain, "normalizeSilentMaster").is_none(),
        "silent render without normalize must not warn: {}",
        plain["warnings"]
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
