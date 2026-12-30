//! T-FIX-2020700: cleanup_unused_assets must not delete redo-history
//! assets (ISS-MYABIYN8-A876E1), and its readout selector / dry-run
//! preview must agree with the tool description (ISS-MYABIZF2-F25B8C).

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-cleanup-persist-redo-{tag}-{}-{}",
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

fn write_tone_wav(path: &std::path::Path) {
    let frames = 12_000u32;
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
fn cleanup_does_not_delete_redo_history_asset() {
    let dir = scratch_dir("redo");
    let path = dir.join("proj.yeban");
    let wav = dir.join("tone.wav");
    write_tone_wav(&wav);
    let mut domain = Domain::new();
    run(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true,
                "seed": { "trackCount": 1 } }),
    );
    let query = run(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let track_id = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master_id)
        .expect("one normal track")
        .clone();
    run(
        &mut domain,
        "yeban_import_audio",
        json!({ "path": wav.to_string_lossy(), "name": "a",
                "license": "CC0-1.0", "trackId": track_id, "startTick": 7680 }),
    );
    run(&mut domain, "yeban_save_project", json!({}));
    let undone = run(&mut domain, "yeban_undo", json!({}));
    assert_eq!(undone["undone"], json!(true), "{undone}");

    // The redo stack still references the imported asset: cleanup must
    // neither list nor delete it.
    let listed = run(&mut domain, "yeban_cleanup_unused_assets", json!({}));
    assert_eq!(listed["count"], json!(0), "redo asset listed: {listed}");
    let cleaned = run(
        &mut domain,
        "yeban_cleanup_unused_assets",
        json!({ "confirm": true }),
    );
    assert_eq!(cleaned["applied"], json!(false), "{cleaned}");
    run(&mut domain, "yeban_save_project", json!({}));
    run(&mut domain, "yeban_close_project", json!({}));

    // Reopen, redo, and render: the clip and its bytes must both survive.
    let mut domain = Domain::new();
    run(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    let redone = run(&mut domain, "yeban_redo", json!({}));
    assert_eq!(redone["redone"], json!(true), "{redone}");
    let out = dir.join("master.wav");
    let rendered = run(
        &mut domain,
        "yeban_render_master",
        json!({ "path": out.to_string_lossy(), "format": "wav",
                "startTick": 7680, "endTick": 11520, "overwrite": true }),
    );
    assert!(out.exists(), "render wrote no file: {rendered}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn query_selector_and_empty_preview_agree_with_cleanup() {
    let dir = scratch_dir("selector");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    run(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true,
                "seed": { "trackCount": 1 } }),
    );
    let query = run(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["unreferencedAssets"] }),
    );
    assert_eq!(query["unreferencedAssets"]["count"], json!(0), "{query}");

    // List-only and empty-pool confirm previews change nothing.
    for args in [json!({}), json!({ "confirm": true })] {
        let preview = domain::preview(&domain, &call("yeban_cleanup_unused_assets", args.clone()))
            .expect("preview");
        assert_eq!(
            preview["wouldApply"],
            json!(false),
            "preview for {args}: {preview}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
