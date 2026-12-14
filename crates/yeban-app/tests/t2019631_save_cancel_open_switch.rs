//! T-FIX-2019631 (2019608 residual): save cancel surface + open final
//! switch segmentation.
//!
//! Behavioural pins run the real `dispatch_save_cancellable`: a cancel
//! requested before dispatch or during pack/write must land nothing
//! (previous target bytes untouched, no temp residue), and an
//! uncancelled save still saves. Wiring pins cover the Slint cancel
//! entry and the staged open drain (progress paint + cancel recheck
//! before the swap chunk; failure keeps the existing receipt path).

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use yeban_app::save_action::{SaveOutcome, SaveRequest};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-t2019631-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn request(target: PathBuf) -> SaveRequest {
    SaveRequest::with_history_dag_and_assets(
        target,
        yeban_model::samples::filled_project(),
        Vec::new(),
        yeban_model::samples::filled_project_assets(),
    )
}

fn temp_residue(dir: &PathBuf) -> Vec<String> {
    fs::read_dir(dir)
        .expect("read temp dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp-"))
        .collect()
}

#[test]
fn cancel_before_dispatch_writes_nothing() {
    let dir = temp_dir("before");
    let target = dir.join("song.yeban");
    let cancel = AtomicBool::new(true);
    let outcome = yeban_app::save_action::dispatch_save_cancellable(
        &request(target.clone()),
        None,
        None,
        &cancel,
    );
    assert!(
        matches!(outcome, SaveOutcome::Cancelled { .. }),
        "pre-cancelled save must report Cancelled, got {outcome:?}"
    );
    assert!(
        !target.exists(),
        "cancelled save must not create the target"
    );
    assert!(
        temp_residue(&dir).is_empty(),
        "no temp residue after cancel"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cancel_during_pack_preserves_previous_target() {
    let dir = temp_dir("during");
    let target = dir.join("song.yeban");
    fs::write(&target, b"previous-good-bytes").expect("seed previous target");
    let cancel = Arc::new(AtomicBool::new(false));
    let hook_cancel = Arc::clone(&cancel);
    // Pack-done (20%) fires after serialization, before the temp write:
    // cancelling there must stop before rename, keeping the old file.
    let hook = move |percent: u8| {
        if percent >= 20 {
            hook_cancel.store(true, Ordering::SeqCst);
        }
    };
    let outcome = yeban_app::save_action::dispatch_save_cancellable(
        &request(target.clone()),
        None,
        Some(&hook),
        &cancel,
    );
    assert!(
        matches!(outcome, SaveOutcome::Cancelled { .. }),
        "cancel during save must report Cancelled, got {outcome:?}"
    );
    assert_eq!(
        fs::read(&target).expect("previous target still readable"),
        b"previous-good-bytes",
        "cancelled save must not overwrite the previous target"
    );
    assert!(
        temp_residue(&dir).is_empty(),
        "no temp residue after cancel"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn uncancelled_save_still_saves() {
    let dir = temp_dir("plain");
    let target = dir.join("song.yeban");
    let cancel = AtomicBool::new(false);
    let outcome = yeban_app::save_action::dispatch_save_cancellable(
        &request(target.clone()),
        None,
        None,
        &cancel,
    );
    assert!(
        matches!(outcome, SaveOutcome::Saved { .. }),
        "uncancelled save must save, got {outcome:?}"
    );
    assert!(target.exists(), "saved target must exist");
    let _ = fs::remove_dir_all(&dir);
}

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path).unwrap_or_else(|_| panic!("{rel} must be readable"))
}

#[test]
fn save_cancel_surface_is_wired() {
    let io = read("src/host/project_io.rs");
    assert!(
        io.contains("on_cancel_save_project"),
        "host must wire the Slint cancel callback"
    );
    assert!(
        io.contains("dispatch_save_cancellable"),
        "save worker must dispatch through the cancellable entry"
    );
    assert!(
        io.contains("SaveEntrySignal::Cancelled"),
        "cancelled outcome must finish as Cancelled (dirty flag kept, \
         post-save continuation must not proceed)"
    );
    let slint = read("ui/app.slint");
    assert!(
        slint.contains("module-save-cancel") && slint.contains("cancel-save-project"),
        "receipt line must expose the save cancel entry while saving"
    );
    let elements = read("src/elements.rs");
    assert!(
        elements.contains("\"module-save-cancel\""),
        "save cancel entry must be registered in the element census"
    );
}

#[test]
fn open_final_switch_is_staged_with_cancel_recheck() {
    let io = read("src/host/project_io.rs");
    assert!(
        io.contains("fn stage_open_switch"),
        "open drain must stage the final switch instead of swapping inline"
    );
    assert!(
        io.contains("OpenLoadPhase::BuildingView") && io.contains("0.90") && io.contains("0.95"),
        "staged switch must paint BuildingView progress before the swap chunk"
    );
    assert!(
        io.matches("cancel_requested()").count() >= 3,
        "cancel must be rechecked at drain and between switch stages"
    );
    assert!(
        io.contains("module_error_fields(\"open-project\""),
        "switch failure must keep the loud receipt path (project untouched)"
    );
}
