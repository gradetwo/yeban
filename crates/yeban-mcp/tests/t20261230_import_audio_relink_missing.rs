//! T-FIX-2020527 / ISS-MY9ZR5WL-D8C825: MCP missing-asset relink.
//!
//! A project whose clip references an asset hash absent from the session
//! CAS pool must be repairable in place: `yeban_import_audio` with
//! `relinkMissingAssetHash` + `path` verifies the file hash, registers the
//! bytes under the existing hash and updates the asset index, without
//! creating a duplicate clip, so missing goes to zero and save succeeds.
//! A wrong file is loudly rejected with `stateChanged: false` and no new
//! material. A plain pool-only import of the same-hash file relinks
//! implicitly instead of silently adding a duplicate clip, and importing
//! unrelated material while assets are missing discloses the remaining
//! missing set instead of silently accepting.

use std::collections::BTreeMap;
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
        "yeban-import-audio-relink-{tag}-{}-{}",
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

/// PCM16 mono WAV at 48 kHz; `amplitude`/`frames` make distinct hashes.
fn write_tone_wav(path: &Path, amplitude: i16, frames: u32) {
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
        let sample = if i % 2 == 0 { amplitude } else { -amplitude };
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write wav");
}

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    /// Same bytes as the missing asset, at a moved location.
    moved: PathBuf,
    /// Different audio (wrong file for relink).
    wrong: PathBuf,
    clip_id: String,
    asset_hash: String,
    clip_pool_len: usize,
}

/// Build a project with one placed audio clip, then reopen a copy of its
/// container with the asset bytes stripped, so the clip's hash is missing.
fn fixture(tag: &str) -> Fixture {
    let dir = scratch_dir(tag);
    let original = dir.join("original.wav");
    write_tone_wav(&original, 8_000, 12_000);
    let moved = dir.join("moved").join("tone-renamed.wav");
    std::fs::create_dir_all(moved.parent().expect("moved parent")).expect("mkdir moved");
    std::fs::copy(&original, &moved).expect("copy wav to moved location");
    let wrong = dir.join("wrong.wav");
    write_tone_wav(&wrong, 4_000, 9_000);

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
    assert_eq!(archive.assets.len(), 1, "fixture holds exactly one asset");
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
    assert_eq!(
        opened["missingAudioAssetCount"],
        json!(1),
        "fixture must open with one missing asset: {opened}"
    );
    assert_eq!(
        opened["missingAudioAssets"][0]["asset"],
        json!(asset_hash),
        "{opened}"
    );
    let clip_pool_len = domain
        .active_project()
        .expect("active project")
        .clip_pool
        .len();
    Fixture {
        domain,
        dir,
        moved,
        wrong,
        clip_id,
        asset_hash,
        clip_pool_len,
    }
}

impl Fixture {
    fn clip_pool_len(&self) -> usize {
        self.domain
            .active_project()
            .expect("active project")
            .clip_pool
            .len()
    }

    fn save(&mut self) -> Value {
        run_result(&mut self.domain, "yeban_save_project", json!({}))
    }
}

fn warning_codes(data: &Value) -> Vec<String> {
    data["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter_map(|warning| warning["code"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn explicit_relink_correct_file_restores_missing_in_place() {
    let mut fx = fixture("explicit-ok");

    // Missing asset blocks save before relink.
    let blocked = fx.save();
    assert_eq!(blocked["status"], json!("error"), "{blocked}");
    assert_eq!(
        blocked["error"]["data"]["reason"],
        json!("missingAudioAsset"),
        "{blocked}"
    );

    // Relink needs only the missing hash and the new file path.
    let result = run_result(
        &mut fx.domain,
        "yeban_import_audio",
        json!({ "relinkMissingAssetHash": fx.asset_hash,
                "path": fx.moved.to_string_lossy() }),
    );
    assert_eq!(result["status"], json!("success"), "{result}");
    let data = &result["data"];
    assert_eq!(data["applied"], json!(true), "{result}");
    assert_eq!(data["created"], json!(false), "no new clip: {result}");
    assert_eq!(data["clip"]["clipId"], json!(fx.clip_id), "{result}");
    assert_eq!(data["relink"]["mode"], json!("explicit"), "{result}");
    assert_eq!(
        data["relink"]["missingAssetHash"],
        json!(fx.asset_hash),
        "{result}"
    );
    assert_eq!(
        data["relink"]["missingBefore"],
        json!([fx.asset_hash]),
        "{result}"
    );
    assert_eq!(data["relink"]["missingAfter"], json!([]), "{result}");
    assert_eq!(data["relink"]["missingCountAfter"], json!(0), "{result}");
    assert_eq!(data["missingAudioAssetCount"], json!(0), "{result}");
    assert!(
        warning_codes(data).contains(&"missingAssetRelinked".to_owned()),
        "relink must be disclosed, not silent: {result}"
    );
    assert_eq!(fx.clip_pool_len(), fx.clip_pool_len, "no duplicate clip");

    // The asset index now points at the moved file; license is preserved.
    let project = fx.domain.active_project().expect("active project");
    let hash = yeban_model::AssetHash::parse(&fx.asset_hash).expect("hash parses");
    let index = project.assets.get(&hash).expect("asset index entry");
    assert_eq!(index.original_path, fx.moved.to_string_lossy());
    assert_eq!(index.license, "CC0-1.0");

    // Missing is zero, so the project saves again.
    let saved = fx.save();
    assert_eq!(saved["status"], json!("success"), "{saved}");

    // Repeating the same relink is an idempotent no-op, not an error.
    let again = run_result(
        &mut fx.domain,
        "yeban_import_audio",
        json!({ "relinkMissingAssetHash": fx.asset_hash,
                "path": fx.moved.to_string_lossy() }),
    );
    assert_eq!(again["status"], json!("success"), "{again}");
    assert_eq!(again["data"]["created"], json!(false), "{again}");
    assert_eq!(
        again["data"]["relink"]["missingAfter"],
        json!([]),
        "{again}"
    );
    assert_eq!(fx.clip_pool_len(), fx.clip_pool_len);
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn explicit_relink_wrong_file_is_loudly_rejected_without_state_change() {
    let mut fx = fixture("explicit-wrong");
    let commits = fx.domain.commit_count();
    let assets = fx.domain.asset_count();

    let result = run_result(
        &mut fx.domain,
        "yeban_import_audio",
        json!({ "relinkMissingAssetHash": fx.asset_hash,
                "path": fx.wrong.to_string_lossy() }),
    );
    assert_eq!(result["status"], json!("error"), "{result}");
    let data = &result["error"]["data"];
    assert_eq!(data["reason"], json!("relinkHashMismatch"), "{result}");
    assert_eq!(data["stateChanged"], json!(false), "{result}");
    assert_eq!(data["missingAssetHash"], json!(fx.asset_hash), "{result}");
    let actual = data["actualHash"].as_str().unwrap_or_default();
    assert_eq!(actual.len(), 64, "actual hash disclosed: {result}");
    assert_ne!(actual, fx.asset_hash, "{result}");
    let hint = data["hint"].as_str().unwrap_or_default();
    assert!(
        hint.contains("relinkMissingAssetHash"),
        "hint must guide the correction: {result}"
    );

    // Atomic: no clip, no asset bytes, no history growth; still missing.
    assert_eq!(fx.clip_pool_len(), fx.clip_pool_len);
    assert_eq!(fx.domain.commit_count(), commits);
    assert_eq!(fx.domain.asset_count(), assets);
    let blocked = fx.save();
    assert_eq!(blocked["status"], json!("error"), "{blocked}");
    assert_eq!(
        blocked["error"]["data"]["reason"],
        json!("missingAudioAsset"),
        "{blocked}"
    );

    // Importing the wrong file as ordinary new material still works (no
    // regression), but the remaining missing asset is disclosed loudly
    // instead of the old silent acceptance.
    let imported = run_result(
        &mut fx.domain,
        "yeban_import_audio",
        json!({ "path": fx.wrong.to_string_lossy(), "name": "Other",
                "license": "CC0-1.0" }),
    );
    assert_eq!(imported["status"], json!("success"), "{imported}");
    assert_eq!(imported["data"]["created"], json!(true), "{imported}");
    assert!(
        warning_codes(&imported["data"]).contains(&"missingAssetsRemain".to_owned()),
        "remaining missing must be disclosed: {imported}"
    );
    assert_eq!(
        imported["data"]["missingAudioAssets"][0]["asset"],
        json!(fx.asset_hash),
        "{imported}"
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn same_hash_pool_only_import_relinks_instead_of_duplicating_clip() {
    let mut fx = fixture("implicit");
    let commits = fx.domain.commit_count();

    // Ordinary import shape, same bytes as the missing asset, new name:
    // must relink the existing clip, not silently add a duplicate.
    let result = run_result(
        &mut fx.domain,
        "yeban_import_audio",
        json!({ "path": fx.moved.to_string_lossy(), "name": "ToneCopy",
                "license": "CC0-1.0" }),
    );
    assert_eq!(result["status"], json!("success"), "{result}");
    let data = &result["data"];
    assert_eq!(data["created"], json!(false), "no duplicate clip: {result}");
    assert_eq!(data["clip"]["clipId"], json!(fx.clip_id), "{result}");
    assert_eq!(
        data["relink"]["mode"],
        json!("implicitSameHash"),
        "{result}"
    );
    assert_eq!(data["relink"]["missingAfter"], json!([]), "{result}");
    assert_eq!(data["missingAudioAssetCount"], json!(0), "{result}");
    assert!(
        warning_codes(data).contains(&"missingAssetRelinked".to_owned()),
        "implicit relink must be disclosed: {result}"
    );
    assert_eq!(fx.clip_pool_len(), fx.clip_pool_len, "no duplicate clip");
    assert!(
        fx.domain.commit_count() <= commits + 1,
        "at most the asset-index update commits"
    );

    let saved = fx.save();
    assert_eq!(saved["status"], json!("success"), "{saved}");
    let _ = std::fs::remove_dir_all(&fx.dir);
}
