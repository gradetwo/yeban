//! T-FIX-2020554 regression cover for four disclosure issues:
//! - ISS-MY9TR3W9-A28BD2: seed.sampler format guard + preflight disclosure
//! - ISS-MY9SGBOL-325C37: Master placement rejection is covered by
//!   `t20261229_import_audio_master_guard`
//! - ISS-MY9R1JOT-3462D2: slice_audio rejects non-canonical cuts / mode override
//! - ISS-MY9Q5F7P-4B1A5F: assetHash re-import of indexed asset, dryRun notes

use std::path::{Path, PathBuf};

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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020554-{tag}-{}-{}",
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

fn write_tone_wav(path: &Path, frames: u32) {
    let data_len = frames * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&96_000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let sample = if i % 2 == 0 { 8_000i16 } else { -8_000i16 };
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write wav");
}

#[test]
fn seed_sampler_guard_and_preflight_disclosure() {
    let dir = scratch_dir("seed-sampler");
    let invalid = [
        String::new(),
        "   ".to_owned(),
        "bad\u{0001}name.sfz".to_owned(),
        "x".repeat(5000),
        "../../etc/passwd".to_owned(),
    ];
    for (index, sampler) in invalid.iter().enumerate() {
        let path = dir.join(format!("invalid-{index}.yeban"));
        let result = run_result(
            &mut Domain::new(),
            "yeban_open_project",
            json!({
                "path": path.to_string_lossy(),
                "create": true,
                "seed": { "trackCount": 1, "sampler": sampler },
            }),
        );
        assert_eq!(
            result["status"],
            json!("error"),
            "seed.sampler {sampler:?} must be rejected loudly: {result}"
        );
        assert!(!path.exists(), "rejected seed must not write a project");
    }

    let mut domain = Domain::new();
    let path = dir.join("bogus-sampler.yeban");
    let created = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 1, "sampler": "no-such-sampler-xyz.sfz" },
        }),
    );
    assert_eq!(created["preflight"]["ok"], json!(false), "{created}");
    assert_eq!(
        created["seed"]["renderReady"],
        json!(false),
        "seed renderReady must reflect missing sampler preflight: {created}"
    );
    let warnings = created["warnings"].as_array().expect("warnings array");
    assert!(
        warnings.iter().any(|w| w["message"]
            .as_str()
            .is_some_and(|m| m.contains("sfz_missing") || m.contains("采样器"))),
        "missing sampler must be disclosed in top-level warnings: {created}"
    );
    assert!(
        created["missingAudioAssetCount"].as_u64().unwrap_or(0) >= 1,
        "missing sampler must be counted consistently with preflight: {created}"
    );

    run_tool(&mut domain, "yeban_close_project", json!({}));
    let reopened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    assert_eq!(reopened["preflight"]["ok"], json!(false), "{reopened}");
    assert!(
        reopened["warnings"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "reopen must keep the missing sampler warning: {reopened}"
    );
    assert!(
        reopened["missingAudioAssetCount"].as_u64().unwrap_or(0) >= 1,
        "reopen must count the missing sampler: {reopened}"
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn import_audio_hash_reimport_and_dryrun_notes_are_truthful() {
    let dir = scratch_dir("import-hash");
    let project = dir.join("proj.yeban");
    let wav = dir.join("quiet.wav");
    write_tone_wav(&wav, 12_000);
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": project.to_string_lossy(), "create": true }),
    );
    let first = run_tool(
        &mut domain,
        "yeban_import_audio",
        json!({ "path": wav.to_string_lossy(), "name": "orig", "license": "CC0-1.0" }),
    );
    let hash = first["clip"]["asset"]
        .as_str()
        .expect("asset hash")
        .to_owned();

    let by_hash = run_result(
        &mut domain,
        "yeban_import_audio",
        json!({ "assetHash": hash, "name": "byhash", "license": "CC0-1.0" }),
    );
    assert_eq!(
        by_hash["status"],
        json!("success"),
        "re-importing an indexed asset by hash with the same license must succeed: {by_hash}"
    );
    assert_eq!(by_hash["data"]["created"], json!(true), "{by_hash}");
    assert_eq!(
        by_hash["data"]["clip"]["name"],
        json!("byhash"),
        "{by_hash}"
    );

    // dryRun preview must not claim the bytes were registered into the CAS pool.
    let fresh = dir.join("mono.wav");
    write_tone_wav(&fresh, 24_000);
    let preview_call = call(
        "yeban_import_audio",
        json!({ "path": fresh.to_string_lossy(), "name": "dry", "license": "CC0-1.0", "dryRun": true }),
    );
    let preview = domain::preview(&domain, &preview_call).expect("dryRun preview");
    let notes = preview["notes"]
        .as_array()
        .expect("notes array")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !notes.contains("本次真的向会话 CAS 池登记了容器字节"),
        "dryRun notes must not claim bytes were registered: {notes}"
    );
    assert!(
        notes.contains("dryRun") || notes.contains("尚未") || notes.contains("will register"),
        "dryRun notes must say the CAS registration is preview-only: {notes}"
    );
    let fresh_hash = preview["clip"]["asset"].as_str().expect("preview hash");
    let not_in_pool = run_result(
        &mut domain,
        "yeban_import_audio",
        json!({ "assetHash": fresh_hash, "name": "afterdry", "license": "CC0-1.0" }),
    );
    assert_eq!(
        not_in_pool["status"],
        json!("error"),
        "dryRun must neither register bytes nor lie about it: {not_in_pool}"
    );
    assert_eq!(
        not_in_pool["error"]["data"]["reason"],
        json!("assetNotInPool"),
        "{not_in_pool}"
    );

    let real = run_tool(
        &mut domain,
        "yeban_import_audio",
        json!({ "path": fresh.to_string_lossy(), "name": "real", "license": "CC0-1.0" }),
    );
    let real_notes = real["notes"]
        .as_array()
        .expect("notes")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        real_notes.contains("本次真的向会话 CAS 池登记了容器字节"),
        "real import must still disclose actual registration: {real_notes}"
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slice_audio_rejects_noncanonical_cuts_and_mode_override() {
    let dir = scratch_dir("slice-cuts");
    let wav = dir.join("tone.wav");
    write_tone_wav(&wav, 48_000);
    let mut domain = Domain::new();
    let cases = [
        ("unsorted", json!({ "cuts": [0.8, 0.2] })),
        ("duplicate", json!({ "cuts": [0.0, 0.5, 0.5] })),
        ("degenerate", json!({ "cuts": [1e-9] })),
        (
            "mode-override",
            json!({ "cuts": [0.75], "mode": "stripSilence" }),
        ),
        (
            "threshold-ignored",
            json!({ "cuts": [0.75], "thresholdDb": 999.0, "minGapMs": 1_000_000_000.0 }),
        ),
    ];
    for (name, mut args) in cases {
        let out_dir = dir.join(format!("out-{name}"));
        let object = args.as_object_mut().expect("object");
        object.insert("path".to_owned(), Value::from(wav.to_string_lossy()));
        object.insert("outDir".to_owned(), Value::from(out_dir.to_string_lossy()));
        let result = run_result(&mut domain, "slice_audio", args);
        assert_eq!(
            result["status"],
            json!("error"),
            "slice_audio must reject {name} instead of silently normalizing: {result}"
        );
        assert!(
            !out_dir.exists(),
            "{name} rejection must not write slice outputs: {result}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
