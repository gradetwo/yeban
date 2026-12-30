//! T-FIX-2020532 / ISS-MY9ZR6TY-BA34A7: diagnostics preflight and bundle
//! must disclose missing audio assets.
//!
//! A project whose clip references an asset hash absent from the session
//! CAS pool used to get a bare `{ok:false}`-style preflight with no
//! missing-asset detail, and the exported diagnostics zip contained no
//! missing hash at all. Preflight now returns the shared
//! `missingAudioAssets` disclosure (count, hash, originalPath, related
//! clips), and the bundle always carries `missing-audio-assets.json`
//! plus whatever logs are available (or a truthful unavailable reason).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
        "yeban-diagnostics-missing-{tag}-{}-{}",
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

/// PCM16 mono WAV at 48 kHz.
fn write_tone_wav(path: &Path) {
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
        let sample: i16 = if i % 2 == 0 { 8_000 } else { -8_000 };
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write wav");
}

#[test]
fn preflight_and_bundle_disclose_missing_audio_assets() {
    let dir = scratch_dir("missing");
    let original = dir.join("original.wav");
    write_tone_wav(&original);

    let project_path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": project_path.to_string_lossy(), "create": true,
                "seed": { "trackCount": 1 } }),
    );
    let query = run_tool(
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
    let imported = run_tool(
        &mut domain,
        "yeban_import_audio",
        json!({ "path": original.to_string_lossy(), "name": "Tone",
                "license": "CC0-1.0", "trackId": track_id, "startTick": 0 }),
    );
    let clip_id = imported["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let asset_hash = imported["clip"]["asset"]
        .as_str()
        .expect("asset hash")
        .to_owned();
    let _ = run_tool(&mut domain, "yeban_save_project", json!({}));
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));

    // Strip the CAS bytes: same project document, empty asset pool.
    let container = std::fs::read(&project_path).expect("read saved container");
    let archive = yeban_model::container::read_project_container(
        &container,
        &yeban_model::container::ContainerLimits::default(),
    )
    .expect("read project container");
    let missing_path = dir.join("missing.yeban");
    let stripped =
        yeban_model::container::write_project_container(&archive.project, &[], &BTreeMap::new())
            .expect("write stripped container");
    std::fs::write(&missing_path, stripped).expect("write missing project");

    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": missing_path.to_string_lossy() }),
    );
    assert_eq!(opened["missingAudioAssetCount"], json!(1), "{opened}");

    // Preflight: not a bare ok:false — full missing detail.
    let pre = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "preflight": true }),
    );
    assert_eq!(pre["ok"], json!(false), "{pre}");
    assert_eq!(pre["missingAudioAssetCount"], json!(1), "{pre}");
    let item = &pre["missingAudioAssets"][0];
    assert_eq!(item["asset"], json!(asset_hash), "{pre}");
    assert_eq!(item["hash"], json!(asset_hash), "{pre}");
    assert!(
        item["originalPath"]
            .as_str()
            .is_some_and(|p| p.contains("original.wav")),
        "originalPath must name the indexed source: {pre}"
    );
    assert_eq!(item["clips"][0]["clipId"], json!(clip_id), "{pre}");
    assert_eq!(item["clips"][0]["trackId"], json!(track_id), "{pre}");
    assert!(
        pre["errors"].as_array().is_some_and(|errors| errors
            .iter()
            .any(|e| e["code"] == json!("missingAsset")
                && e["hash"] == json!(asset_hash)
                && e["clips"][0]["clipId"] == json!(clip_id))),
        "preflight errors must carry the missing hash and clip: {pre}"
    );

    // Bundle: disclosure entry + response fields + logs entry, and the
    // stored (uncompressed) zip bytes contain the missing hash.
    let out_dir = dir.join("diag-out");
    let exported = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "outDir": out_dir.to_string_lossy() }),
    );
    assert_eq!(exported["missingAudioAssetCount"], json!(1), "{exported}");
    assert_eq!(
        exported["missingAudioAssets"][0]["hash"],
        json!(asset_hash),
        "{exported}"
    );
    let entry_names: Vec<&str> = exported["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter_map(|e| e["name"].as_str())
        .collect();
    assert!(
        entry_names.contains(&"missing-audio-assets.json"),
        "bundle must carry the disclosure entry: {entry_names:?}"
    );
    assert!(
        entry_names.iter().any(|n| n.starts_with("logs/")),
        "bundle must carry logs or a logs unavailable entry: {entry_names:?}"
    );
    let zip_path = exported["path"].as_str().expect("zip path");
    let zip_bytes = std::fs::read(zip_path).expect("read diagnostics zip");
    let zip_text = String::from_utf8_lossy(&zip_bytes);
    assert!(
        zip_text.contains(&asset_hash),
        "diagnostics zip must contain the missing asset hash"
    );
    assert!(
        zip_text.contains("original.wav"),
        "diagnostics zip must contain the missing asset originalPath"
    );
    if entry_names.contains(&"logs/unavailable.txt") {
        assert!(
            zip_text.contains("status=unavailable") && zip_text.contains("reason="),
            "logs unavailable entry must state a reason"
        );
        assert!(
            !zip_text.contains("no recent session logs or log files found"),
            "logs unavailable reason must be specific, not the old generic line"
        );
    }

    // No close: closing would try to save and loudly refuse the missing
    // asset, which is correct behavior but not what this test checks.
    drop(domain);
    let _ = std::fs::remove_dir_all(&dir);
}
