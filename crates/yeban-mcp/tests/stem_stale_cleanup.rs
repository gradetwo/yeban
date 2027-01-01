//! T-FIX-2020771：`export_stems overwrite:true` 重导出不得静默残留上次分轨 WAV。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;
use yeban_mcp::domain::stems::{
    STEMS_MANIFEST_FILE_NAME, StemRequest, export_with_overwrite, write,
};
use yeban_model::{AssetHash, YebanProjectV1, samples};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "yeban-2020771-{label}-{}-{id}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).expect("create test dir");
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn request(out_dir: &Path) -> StemRequest {
    StemRequest {
        out_dir: out_dir.to_path_buf(),
        track_ids: None,
        duplicate_track_ids: Vec::new(),
        include_buses: false,
        include_muted: false,
        sample_rate: None,
        start_tick: None,
        end_tick: None,
        section: None,
        overwrite: false,
    }
}

fn export(project: &YebanProjectV1, root: &Path, out_dir: &Path) -> Value {
    let assets: BTreeMap<AssetHash, Vec<u8>> = samples::demo_project_assets().into_iter().collect();
    let batch = export_with_overwrite(project, root, &request(out_dir), 0, &assets, true)
        .expect("overwrite export should succeed");
    write(&batch).expect("write should succeed")
}

fn wav_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read out_dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "wav"))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn warnings(response: &Value) -> Vec<Value> {
    response
        .get("warnings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn warning_reason(response: &Value, code: &str) -> Option<String> {
    warnings(response).into_iter().find_map(|warning| {
        (warning.get("code").and_then(Value::as_str) == Some(code))
            .then(|| {
                warning
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .flatten()
    })
}

fn manifest(out_dir: &Path) -> Value {
    let text =
        std::fs::read_to_string(out_dir.join(STEMS_MANIFEST_FILE_NAME)).expect("read manifest");
    serde_json::from_str(&text).expect("parse manifest")
}

#[test]
fn rename_reexport_removes_stale_wav_and_preserves_unrelated_file() {
    let dir = TestDir::new("rename");
    let root = dir.0.join("root");
    let out_dir = root.join("stems");
    std::fs::create_dir_all(&root).expect("root");
    let mut project = samples::demo_project();
    let first = export(&project, &root, &out_dir);
    let stems = first["stems"].as_array().expect("stems array");
    assert!(
        !stems.is_empty(),
        "demo project should export at least one stem"
    );
    let old_name = stems[0]["fileName"].as_str().expect("fileName").to_owned();
    let track_id = stems[0]["trackId"].as_str().expect("trackId").to_owned();
    std::fs::write(out_dir.join("keep.txt"), b"keep-me").expect("write keep.txt");
    assert!(
        wav_files(&out_dir).contains(&old_name),
        "control export should write {old_name}; files={:?}",
        wav_files(&out_dir)
    );

    let track = project
        .tracks
        .values_mut()
        .find(|track| track.id.to_canonical_string() == track_id)
        .expect("renamed track exists");
    track.name = "Renamed Lead".to_owned();

    let second = export(&project, &root, &out_dir);
    let new_name = second["stems"][0]["fileName"]
        .as_str()
        .expect("new fileName")
        .to_owned();
    assert_ne!(
        new_name, old_name,
        "rename should change the stem file name"
    );
    assert!(
        !out_dir.join(&old_name).exists(),
        "stale stem {old_name} must be removed; files={:?}",
        wav_files(&out_dir)
    );
    assert!(out_dir.join(&new_name).exists(), "new stem should exist");
    assert_eq!(
        std::fs::read(out_dir.join("keep.txt")).expect("read keep.txt"),
        b"keep-me",
        "unrelated keep.txt must be preserved"
    );
    let cleanup = &second["staleStemCleanup"];
    assert_eq!(
        cleanup["removed"],
        serde_json::json!([old_name]),
        "response should disclose removed stale stem"
    );
    assert_eq!(cleanup["residual"], serde_json::json!([]));
    let manifest_value = manifest(&out_dir);
    assert_eq!(
        manifest_value["staleStemCleanup"]["removed"],
        serde_json::json!([old_name]),
        "manifest should disclose removed stale stem"
    );
    assert!(
        manifest_value["stems"]
            .as_array()
            .expect("manifest stems")
            .iter()
            .all(|stem| stem["fileName"].as_str() != Some(old_name.as_str())),
        "manifest must not list removed stale stem"
    );
}

#[test]
fn muting_every_track_to_zero_removes_all_previous_stems() {
    let dir = TestDir::new("mute");
    let root = dir.0.join("root");
    let out_dir = root.join("stems");
    std::fs::create_dir_all(&root).expect("root");
    let mut project = samples::demo_project();
    let first = export(&project, &root, &out_dir);
    let old_names: Vec<String> = first["stems"]
        .as_array()
        .expect("stems")
        .iter()
        .map(|stem| stem["fileName"].as_str().expect("fileName").to_owned())
        .collect();
    assert!(!old_names.is_empty());
    std::fs::write(out_dir.join("keep.txt"), b"keep-me").expect("write keep.txt");
    let master = project.master_bus_track_id;
    for track in project.tracks.values_mut() {
        if track.id != master {
            track.mute = true;
        }
    }

    let second = export(&project, &root, &out_dir);
    assert_eq!(
        second["stemCount"], 0,
        "muted project should export 0 stems"
    );
    assert!(
        wav_files(&out_dir).is_empty(),
        "all old stems must be removed; files={:?}",
        wav_files(&out_dir)
    );
    assert_eq!(
        std::fs::read(out_dir.join("keep.txt")).expect("read keep.txt"),
        b"keep-me",
        "unrelated keep.txt must be preserved"
    );
    let mut removed: Vec<String> = second["staleStemCleanup"]["removed"]
        .as_array()
        .expect("removed array")
        .iter()
        .map(|value| value.as_str().expect("removed name").to_owned())
        .collect();
    removed.sort();
    let mut expected = old_names;
    expected.sort();
    assert_eq!(
        removed, expected,
        "all previous stems should be disclosed as removed"
    );
    let manifest_value = manifest(&out_dir);
    assert_eq!(manifest_value["stemCount"], 0);
    assert_eq!(
        manifest_value["staleStemCleanup"]["removed"]
            .as_array()
            .expect("manifest removed")
            .len(),
        expected.len()
    );
}

#[test]
fn missing_manifest_preserves_unknown_wavs_and_warns_loudly() {
    let dir = TestDir::new("missing-manifest");
    let root = dir.0.join("root");
    let out_dir = root.join("stems");
    std::fs::create_dir_all(&out_dir).expect("out_dir");
    std::fs::write(out_dir.join("0001.Ghost.wav"), b"ghost").expect("ghost wav");
    std::fs::write(out_dir.join("keep.txt"), b"keep-me").expect("keep.txt");
    let project = samples::demo_project();

    let response = export(&project, &root, &out_dir);
    assert!(
        out_dir.join("0001.Ghost.wav").exists(),
        "without a manifest no old WAV may be deleted"
    );
    assert_eq!(
        std::fs::read(out_dir.join("0001.Ghost.wav")).expect("ghost"),
        b"ghost"
    );
    assert_eq!(
        std::fs::read(out_dir.join("keep.txt")).expect("keep"),
        b"keep-me"
    );
    assert_eq!(
        warning_reason(&response, "staleStemCleanupSkipped").as_deref(),
        Some("manifestMissing"),
        "missing manifest must be warned loudly; response={response}"
    );
    let warning = warnings(&response)
        .into_iter()
        .find(|warning| warning["code"] == "staleStemCleanupSkipped")
        .expect("missing manifest warning");
    assert!(
        warning["residualFiles"]
            .as_array()
            .expect("residualFiles")
            .iter()
            .any(|value| value == "0001.Ghost.wav"),
        "warning should list preserved unknown wav: {warning}"
    );
    let manifest_value = manifest(&out_dir);
    assert_eq!(
        manifest_value["staleStemCleanup"]["previousManifest"], "missing",
        "manifest should carry cleanup disclosure"
    );
}

#[test]
fn corrupt_manifest_preserves_old_wavs_and_warns_loudly() {
    let dir = TestDir::new("corrupt-manifest");
    let root = dir.0.join("root");
    let out_dir = root.join("stems");
    std::fs::create_dir_all(&out_dir).expect("out_dir");
    std::fs::write(out_dir.join(STEMS_MANIFEST_FILE_NAME), b"{not valid json")
        .expect("corrupt manifest");
    std::fs::write(out_dir.join("0002.Old.wav"), b"old-wav").expect("old wav");
    std::fs::write(out_dir.join("keep.txt"), b"keep-me").expect("keep.txt");
    let project = samples::demo_project();

    let response = export(&project, &root, &out_dir);
    assert!(
        out_dir.join("0002.Old.wav").exists(),
        "corrupt manifest must not authorize deletion"
    );
    assert_eq!(
        std::fs::read(out_dir.join("0002.Old.wav")).expect("old"),
        b"old-wav"
    );
    assert_eq!(
        std::fs::read(out_dir.join("keep.txt")).expect("keep"),
        b"keep-me"
    );
    assert_eq!(
        warning_reason(&response, "staleStemCleanupSkipped").as_deref(),
        Some("manifestInvalid"),
        "corrupt manifest must be warned loudly; response={response}"
    );
    let manifest_value = manifest(&out_dir);
    assert_eq!(
        manifest_value["staleStemCleanup"]["previousManifest"],
        "invalid"
    );
    assert!(warnings(&manifest_value).iter().any(|warning| {
        warning["code"] == "staleStemCleanupSkipped" && warning["reason"] == "manifestInvalid"
    }));
}

#[test]
fn traversal_file_name_in_manifest_is_rejected_without_deleting_outside_file() {
    let dir = TestDir::new("traversal");
    let root = dir.0.join("root");
    let out_dir = root.join("stems");
    std::fs::create_dir_all(&out_dir).expect("out_dir");
    let outside = root.join("escape.wav");
    std::fs::write(&outside, b"outside").expect("outside wav");
    let tampered = serde_json::json!({
        "format": "yeban-stems-manifest",
        "version": 1,
        "stems": [{"fileName": "../escape.wav"}]
    });
    std::fs::write(
        out_dir.join(STEMS_MANIFEST_FILE_NAME),
        serde_json::to_vec(&tampered).expect("serialize tampered"),
    )
    .expect("tampered manifest");
    let project = samples::demo_project();

    let response = export(&project, &root, &out_dir);
    assert!(
        outside.exists(),
        "path traversal entry must never delete outside outDir"
    );
    assert_eq!(std::fs::read(&outside).expect("outside"), b"outside");
    assert_eq!(
        warning_reason(&response, "staleStemCleanupSkipped").as_deref(),
        Some("manifestInvalid"),
        "unsafe manifest entry must be rejected loudly; response={response}"
    );
    let manifest_value = manifest(&out_dir);
    assert_eq!(
        manifest_value["staleStemCleanup"]["previousManifest"],
        "invalid"
    );
}

#[allow(dead_code)]
fn _keep_type_visible(_: &Value) {}
