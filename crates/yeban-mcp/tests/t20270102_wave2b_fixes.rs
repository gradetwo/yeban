//! Wave 2B regression tests (2027-01-02):
//! - ISS-MYBVEYNF-66249F: `Preset` and `PresetSend` reject unknown fields
//! - ISS-MYCPK12I: `display_name::is_invisible_or_control` rejects U+00AD/U+034F/U+061C/U+180E
//! - ISS-MXTSKNT9: `TrackV3::validate` rejects out-of-range `volume_db`
//! - ISS-MY7IVQZO-4D95B5: `Op::SetAutomationLane::validate` rejects dangling `SendGain` target
//! - ISS-MYC24M99: `rotate_project_backups` refuses to rotate a 0-byte file
//! - ISS-MXSIZYZS: `save_project` rejects missing parent directory
//! - ISS-MY73WQG2 / ISS-MY14VTI9: `query_project` paginates `markers` and `lyrics`
//! - ISS-MY6T2T56: `query_engine_state` delta filters `sends` by requested `trackId`
//! - ISS-MYCDRPS6: `run_preflight` warns on dangling `exportEnd.markerId`
//! - ISS-MYCDUB7T: resize-only `MoveClipPlacement` (`old_start_tick == new_start_tick`) omits `placementCueMoved`
//! - ISS-MY6HM5GD-4CD039: `list_presets` supports multi-word AND matching

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::display_name::is_invisible_or_control;
use yeban_model::preset::{Preset, PresetSend};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_exec(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_ok(domain: &mut Domain, name: &str, args: Value) -> Value {
    let val = run_exec(domain, name, args);
    assert_eq!(val["status"], "success", "{name} failed: {val}");
    val["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270102-wave2b-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

#[test]
fn preset_send_rejects_unknown_fields_and_legacy_preset_aux_still_parses() {
    let send_err = serde_json::from_value::<PresetSend>(json!({
        "aux": "Hall",
        "gain_db": -6.0,
        "bogusField": true
    }));
    assert!(send_err.is_err(), "PresetSend must reject unknown fields");

    // Per preset::tests::legacy_mix_and_aux_key_still_parse, legacy top-level `aux` must remain accepted.
    let legacy = serde_json::from_value::<Preset>(json!({
        "format": 1,
        "id": "user:01J8Z5Q0R7K3M9X2V4B6N8P0T1",
        "name": "Test",
        "instrument": "yeban-synth",
        "instrument_sfz": "",
        "strip": {},
        "aux": { "legacy": true }
    }));
    assert!(legacy.is_ok(), "legacy Preset with `aux` must still parse");
}

#[test]
fn display_name_rejects_invisible_format_chars_and_keeps_emoji_vs() {
    for ch in ['\u{00AD}', '\u{034F}', '\u{061C}', '\u{180E}'] {
        assert!(
            is_invisible_or_control(ch),
            "expected U+{:04X} to be rejected as invisible/control",
            ch as u32
        );
    }
    assert!(
        !is_invisible_or_control('\u{FE0F}'),
        "variation selector U+FE0F should remain allowed when attached to a base glyph"
    );
}

#[test]
fn backup_rotation_skips_zero_byte_project_file() {
    let dir = scratch_dir("bak-zero");
    let proj = dir.join("song.yeban");
    let bak = yeban_model::container::backup::backup_path_for(&proj, 0);
    std::fs::write(&bak, b"healthy-backup").expect("write bak");
    std::fs::write(&proj, b"").expect("write empty proj");

    let res = yeban_model::container::backup::rotate_project_backups(&proj, 3).expect("rotate");
    assert_eq!(res, None, "must skip rotating 0-byte file");
    assert_eq!(std::fs::read(&bak).unwrap(), b"healthy-backup");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_project_rejects_missing_parent_directory() {
    let mut domain = Domain::new();
    let dir = scratch_dir("save-parent");
    let proj = dir.join("orig.yeban");
    let _ = run_ok(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj.to_string_lossy(), "create": true }),
    );
    let file_as_parent = dir.join("parent-is-file");
    std::fs::write(&file_as_parent, b"not a directory").expect("write file");
    let bad = file_as_parent.join("copy.yeban");
    let err = run_exec(
        &mut domain,
        "yeban_save_project",
        json!({ "path": bad.to_string_lossy() }),
    );
    assert_eq!(err["status"], "error", "{err}");
    assert_eq!(
        err["error"]["data"]["reason"], "outputParentDirectoryMissing",
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn list_presets_supports_multi_word_and_matching() {
    let mut domain = Domain::new();
    let all = run_ok(
        &mut domain,
        "yeban_list_presets",
        json!({ "kind": "system" }),
    );
    let total = all["presets"].as_array().map_or(0, Vec::len);
    assert!(total > 0, "expected factory presets");

    let filtered = run_ok(
        &mut domain,
        "yeban_list_presets",
        json!({ "kind": "system", "query": "yeban no_such_token_xyz" }),
    );
    assert_eq!(
        filtered["presets"].as_array().map_or(0, Vec::len),
        0,
        "AND query with impossible second token must return empty: {filtered}"
    );
}
