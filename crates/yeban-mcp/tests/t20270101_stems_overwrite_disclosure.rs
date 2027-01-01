//! T-FIX-2021333 (ISS-MYCEFC9P-3C7707): `yeban_export_stems` with
//! `overwrite:true` replaced existing files without echoing `overwrite`
//! in the response or manifest request and without any overwritten
//! disclosure. The receipt and manifest must echo the request value,
//! disclose actually overwritten paths, and never false-report when
//! nothing pre-existed or `overwrite:false` refuses.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use yeban_mcp::domain::stems::{STEMS_MANIFEST_FILE_NAME, export_with_overwrite, validate, write};
use yeban_model::{AssetHash, YebanProjectV1, samples};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "yeban-2021333-{label}-{}-{id}-{}",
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

fn export(
    project: &YebanProjectV1,
    root: &Path,
    out_dir: &Path,
    overwrite: bool,
) -> Result<Value, String> {
    let arguments = json!({
        "outDir": out_dir.display().to_string(),
        "overwrite": overwrite,
    });
    let request = validate(
        yeban_mcp::Locale::default(),
        arguments.as_object().expect("arguments object"),
    )
    .map_err(|fault| format!("{fault:?}"))?;
    assert_eq!(request.overwrite, overwrite);
    assert_eq!(request.to_value()["overwrite"], json!(overwrite));
    let assets: BTreeMap<AssetHash, Vec<u8>> = samples::demo_project_assets().into_iter().collect();
    let batch = export_with_overwrite(project, root, &request, 0, &assets, overwrite)
        .map_err(|fault| format!("{fault:?}"))?;
    write(&batch).map_err(|fault| format!("{fault:?}"))
}

fn manifest(out_dir: &Path) -> Value {
    let text =
        std::fs::read_to_string(out_dir.join(STEMS_MANIFEST_FILE_NAME)).expect("read manifest");
    serde_json::from_str(&text).expect("parse manifest")
}

fn overwritten_paths(value: &Value) -> Vec<String> {
    value["overwrittenPaths"]
        .as_array()
        .map(|paths| {
            paths
                .iter()
                .map(|path| path.as_str().expect("path string").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn has_overwrite_warning(value: &Value) -> bool {
    value["warnings"].as_array().is_some_and(|warnings| {
        warnings
            .iter()
            .any(|w| w["code"] == "existingFilesOverwritten")
    })
}

#[test]
fn overwrite_true_echoes_request_and_discloses_overwritten_paths() {
    let dir = TestDir::new("overwrite-true");
    let root = dir.0.join("root");
    let out_dir = root.join("stems");
    std::fs::create_dir_all(&root).expect("root");
    let project = samples::demo_project();
    let first = export(&project, &root, &out_dir, false).expect("first export");
    let stem_name = first["stems"][0]["fileName"]
        .as_str()
        .expect("fileName")
        .to_owned();
    let stem_path = out_dir.join(&stem_name);
    std::fs::write(&stem_path, b"sentinel-19-bytes!!").expect("sentinel");

    let second = export(&project, &root, &out_dir, true).expect("overwrite export");
    assert!(
        std::fs::read(&stem_path)
            .expect("stem")
            .starts_with(b"RIFF"),
        "sentinel must be replaced by a WAV"
    );
    assert_eq!(second["request"]["overwrite"], json!(true), "{second}");
    let paths = overwritten_paths(&second);
    assert!(
        paths.contains(&stem_path.display().to_string()),
        "response must disclose overwritten stem: {paths:?}"
    );
    assert!(
        paths.contains(&out_dir.join(STEMS_MANIFEST_FILE_NAME).display().to_string()),
        "response must disclose overwritten manifest: {paths:?}"
    );
    assert_eq!(second["overwrittenCount"], json!(paths.len()));
    assert!(has_overwrite_warning(&second), "{second}");

    let manifest = manifest(&out_dir);
    assert_eq!(manifest["request"]["overwrite"], json!(true), "{manifest}");
    assert_eq!(overwritten_paths(&manifest), paths);
    assert_eq!(manifest["overwrittenCount"], json!(paths.len()));
    assert!(has_overwrite_warning(&manifest), "{manifest}");
}

#[test]
fn overwrite_false_rejects_and_leaves_existing_files_intact() {
    let dir = TestDir::new("overwrite-false");
    let root = dir.0.join("root");
    let out_dir = root.join("stems");
    std::fs::create_dir_all(&root).expect("root");
    let project = samples::demo_project();
    let first = export(&project, &root, &out_dir, false).expect("first export");
    assert_eq!(first["request"]["overwrite"], json!(false));
    let stem_name = first["stems"][0]["fileName"]
        .as_str()
        .expect("fileName")
        .to_owned();
    let stem_path = out_dir.join(&stem_name);
    std::fs::write(&stem_path, b"sentinel-19-bytes!!").expect("sentinel");
    let manifest_before =
        std::fs::read(out_dir.join(STEMS_MANIFEST_FILE_NAME)).expect("manifest before");

    let refused = export(&project, &root, &out_dir, false);
    assert!(refused.is_err(), "overwrite:false must refuse: {refused:?}");
    assert_eq!(
        std::fs::read(&stem_path).expect("stem"),
        b"sentinel-19-bytes!!",
        "refused export must not touch the existing stem"
    );
    assert_eq!(
        std::fs::read(out_dir.join(STEMS_MANIFEST_FILE_NAME)).expect("manifest after"),
        manifest_before,
        "refused export must not touch the existing manifest"
    );
}

#[test]
fn overwrite_true_with_no_existing_files_reports_no_overwrite() {
    let dir = TestDir::new("fresh");
    let root = dir.0.join("root");
    let out_dir = root.join("stems");
    std::fs::create_dir_all(&root).expect("root");
    let project = samples::demo_project();

    let response = export(&project, &root, &out_dir, true).expect("fresh overwrite export");
    assert_eq!(response["request"]["overwrite"], json!(true));
    assert!(
        response.get("overwrittenPaths").is_none(),
        "fresh export must not claim overwritten paths: {response}"
    );
    assert!(response.get("overwrittenCount").is_none());
    assert!(!has_overwrite_warning(&response), "{response}");

    let manifest = manifest(&out_dir);
    assert_eq!(manifest["request"]["overwrite"], json!(true));
    assert!(manifest.get("overwrittenPaths").is_none(), "{manifest}");
    assert!(!has_overwrite_warning(&manifest), "{manifest}");
}
