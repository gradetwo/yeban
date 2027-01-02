//! Regression tests for T-FIX-2021105 / ISS-MYC24M99-1971E4:
//! corrupt `.bak` must be disclosed on open and discarded (never promoted) on save,
//! and opening a corrupt backup must point at a readable sibling generation.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::backup::{
    DEFAULT_BACKUP_GENERATIONS, backup_path_for, list_project_backups,
};
use yeban_model::container::{ContainerLimits, read_project_document_header_from_reader};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool_result(domain: &mut Domain, name: &str, args: Value) -> Result<Value, Fault> {
    let plan = domain::plan(domain, &call(name, args))?;
    let resp = domain::apply(domain, plan)?;
    Ok(resp.to_value()["data"].clone())
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    run_tool_result(domain, name, args).expect("tool must succeed")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/t2021105-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn first_track(domain: &mut Domain) -> String {
    let q = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = q["project"]["master_bus_track_id"]
        .as_str()
        .expect("master bus id")
        .to_owned();
    q["project"]["tracks"]
        .as_object()
        .expect("tracks object")
        .keys()
        .find(|id| id.as_str() != master)
        .cloned()
        .expect("non-master track")
}

fn rename_track(domain: &mut Domain, track: &str, name: &str) {
    let res = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTrackName", "trackId": track, "name": name }]
        }),
    );
    assert_eq!(res["appliedOps"], json!(1), "rename: {res}");
}

fn is_readable_container(path: &std::path::Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut file = file;
    read_project_document_header_from_reader(&mut file, &ContainerLimits::default()).is_ok()
}

fn poison_bytes() -> Vec<u8> {
    let mut bytes = b"POISONED-BACKUP".repeat(37);
    bytes.truncate(555);
    bytes
}

fn seed_three_generations(dir: &std::path::Path) -> (PathBuf, String) {
    let path = dir.join("main.yeban");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "title": "P0",
            "seed": { "trackCount": 1 }
        }),
    );
    let track = first_track(&mut domain);
    rename_track(&mut domain, &track, "P1");
    run_tool(&mut domain, "yeban_save_project", json!({}));
    rename_track(&mut domain, &track, "P2");
    run_tool(&mut domain, "yeban_save_project", json!({}));
    run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    assert!(path.is_file());
    assert!(backup_path_for(&path, 0).is_file());
    assert!(backup_path_for(&path, 1).is_file());
    (path, track)
}

#[test]
fn open_discloses_corrupt_bak_and_save_discards_it_without_promotion() {
    let dir = scratch_dir("open-save");
    let (path, track) = seed_three_generations(&dir);
    let bak = backup_path_for(&path, 0);
    let bak1 = backup_path_for(&path, 1);
    let bak1_before = std::fs::read(&bak1).expect("read valid .bak.1");
    assert!(is_readable_container(&bak1));
    let poison = poison_bytes();
    std::fs::write(&bak, &poison).expect("poison .bak");

    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    let open_warnings = opened["warnings"].as_array().expect("open warnings array");
    let corrupt_open = open_warnings
        .iter()
        .find(|w| w["code"] == json!("corruptBackupDetected"))
        .unwrap_or_else(|| panic!("open must disclose corrupt .bak, got: {open_warnings:?}"));
    assert_eq!(
        corrupt_open["path"].as_str().map(PathBuf::from),
        Some(bak.clone())
    );
    assert_eq!(corrupt_open["bytes"], json!(poison.len()));
    assert!(
        corrupt_open["error"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "open warning must carry container error detail: {corrupt_open:?}"
    );

    rename_track(&mut domain, &track, "P3");
    let saved = run_tool(&mut domain, "yeban_save_project", json!({}));
    let save_warnings = saved["warnings"].as_array().expect("save warnings array");
    let discarded = save_warnings
        .iter()
        .find(|w| w["code"] == json!("corruptBackupDiscarded"))
        .unwrap_or_else(|| {
            panic!("save must disclose discarded corrupt backup, got: {save_warnings:?}")
        });
    assert_eq!(
        discarded["path"].as_str().map(PathBuf::from),
        Some(bak.clone())
    );
    assert_eq!(discarded["generation"], json!(0));
    assert_eq!(discarded["bytes"], json!(poison.len()));
    assert_eq!(discarded["action"], json!("discarded"));
    assert_eq!(discarded["discarded"], json!(true));

    assert!(is_readable_container(&path), "new main must be valid");
    assert!(
        is_readable_container(&bak),
        "new .bak must be valid old main"
    );
    assert_ne!(
        std::fs::read(&bak).unwrap(),
        poison,
        "poison must not become .bak"
    );
    assert_eq!(
        std::fs::read(&bak1).unwrap(),
        bak1_before,
        "older valid generation must be preserved"
    );
    assert!(is_readable_container(&bak1));
    assert!(
        !backup_path_for(&path, 2).exists(),
        "no gap-filling invalid generation expected"
    );
    let backups = list_project_backups(&path, DEFAULT_BACKUP_GENERATIONS);
    assert_eq!(backups, vec![bak.clone(), bak1.clone()]);
    for backup in &backups {
        assert_ne!(
            std::fs::read(backup).unwrap(),
            poison,
            "poison must not survive in any generation"
        );
    }
    run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_corrupt_backup_points_to_readable_sibling_generation() {
    let dir = scratch_dir("open-backup");
    let (path, _) = seed_three_generations(&dir);
    let bak = backup_path_for(&path, 0);
    let bak1 = backup_path_for(&path, 1);
    assert!(is_readable_container(&bak1));
    std::fs::write(&bak, poison_bytes()).expect("poison .bak");

    let mut domain = Domain::new();
    let err = run_tool_result(
        &mut domain,
        "yeban_open_project",
        json!({ "path": bak.to_string_lossy() }),
    )
    .expect_err("corrupt backup open must fail");
    let Fault::Domain { data, .. } = err else {
        panic!("expected domain fault, got {err:?}");
    };
    let data = data.expect("fault data");
    let recoverable = data["recoverableBackups"]
        .as_array()
        .unwrap_or_else(|| panic!("missing recoverableBackups: {data:#}"));
    let paths: Vec<PathBuf> = recoverable
        .iter()
        .filter_map(|entry| entry["path"].as_str().map(PathBuf::from))
        .collect();
    assert!(
        paths.contains(&bak1),
        "must point at valid sibling .bak.1, got {paths:?} in {data:#}"
    );
    let available = data["availableBackups"]
        .as_array()
        .expect("availableBackups");
    assert!(
        available
            .iter()
            .all(|entry| entry["path"].as_str().map(PathBuf::from) != Some(bak.clone())),
        "corrupt target itself must not be listed as available backup: {available:?}"
    );
    assert_eq!(data["nextStep"]["tool"], json!("yeban_open_project"));
    assert_eq!(
        data["nextStep"]["arguments"]["path"]
            .as_str()
            .map(PathBuf::from),
        Some(bak1.clone())
    );
    assert!(
        data["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains(&bak1.display().to_string())),
        "hint must name valid sibling: {data:#}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
