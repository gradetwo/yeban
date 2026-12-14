//! T-FIX-2019646 (2019631 residual): the open final-switch synchronous
//! block (projection + session switch + engine reload) is segmented into
//! prepare / commit / finish beats with progress paints and a cancel
//! recheck at the last cancellable point (before commit). Wiring pins:
//! the staged driver must not collapse back into one synchronous
//! `open_archive` call, prepare must not swap the session, abort must
//! restore the selection, and failure must keep the loud receipt path.

use std::fs;
use std::path::PathBuf;

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path).unwrap_or_else(|_| panic!("{rel} must be readable"))
}

fn segment<'a>(io: &'a str, start: &str, end: &str) -> &'a str {
    let from = io.find(start).unwrap_or_else(|| panic!("{start} present"));
    let rest = &io[from..];
    let to = rest.find(end).unwrap_or_else(|| panic!("{end} present"));
    &rest[..to]
}

#[test]
fn switch_is_three_steps_with_commit_point() {
    let io = read("src/host/project_io.rs");
    for step in [
        "fn prepare_archive_switch",
        "fn commit_archive_switch",
        "fn finish_archive_switch",
        "fn abort_archive_switch",
    ] {
        assert!(io.contains(step), "staged step {step} must exist");
    }
    assert!(
        io.contains("提交点"),
        "commit point semantics must be documented (cancel honoured only before commit)"
    );
    // Synchronous callers keep identical behaviour via the default sequence.
    let default_open = segment(&io, "fn open_archive(", "fn prepare_archive_switch");
    assert!(
        default_open.contains("prepare_archive_switch")
            && default_open.contains("commit_archive_switch")
            && default_open.contains("finish_archive_switch"),
        "default open_archive must sequence prepare+commit+finish"
    );
}

#[test]
fn prepare_does_not_swap_session_and_abort_restores_selection() {
    let io = read("src/host/project_io.rs");
    let prepare = segment(&io, "pub fn prepare_switch", "pub fn commit_switch");
    assert!(
        !prepare.contains("open_project_session"),
        "prepare must not swap the session (cancel/failure leaves project untouched)"
    );
    assert!(
        prepare.contains("previous_selected_track_id"),
        "prepare must archive the previous selection for abort/failure restore"
    );
    let abort = segment(
        &io,
        "fn abort_archive_switch",
        "fn install_prewarmed_assets",
    );
    assert!(
        abort.contains("set_selected_track_id(prepared.previous_selected_track_id"),
        "abort must restore the previous selected track"
    );
}

#[test]
fn staged_driver_paints_and_rechecks_cancel_between_beats() {
    let io = read("src/host/project_io.rs");
    let stage = segment(
        &io,
        "pub(super) fn stage_open_switch",
        "pub(super) enum StartupOpenVia",
    );
    for paint in ["0.90", "0.95", "0.97", "0.99"] {
        assert!(stage.contains(paint), "stage must paint progress {paint}");
    }
    assert!(
        stage.matches("cancel_requested()").count() >= 3,
        "cancel rechecked before prepare and at the last cancellable point"
    );
    assert!(
        stage.contains("abort_archive_switch"),
        "cancel after prepare must abort (restore selection, project untouched)"
    );
    assert!(
        !stage.contains(".open_archive("),
        "staged driver must not collapse into one synchronous open_archive call"
    );
    let prepare_at = stage.find("prepare_archive_switch").expect("prepare beat");
    let commit_at = stage.find("commit_archive_switch").expect("commit beat");
    let finish_at = stage.find("finish_archive_switch").expect("finish beat");
    assert!(
        prepare_at < commit_at && commit_at < finish_at,
        "beats run prepare -> commit -> finish"
    );
}

#[test]
fn stage_timing_logged_and_failure_receipt_loud() {
    let io = read("src/host/project_io.rs");
    assert!(
        io.contains("open switch stages prepare_ms="),
        "per-stage durations must be logged for large-project measurement"
    );
    assert!(
        io.contains("module_error_fields(\"open-project\""),
        "switch failure must keep the loud receipt path"
    );
    assert!(
        io.contains("cancelled_open_receipt"),
        "cancel must keep the cancelled receipt (project untouched)"
    );
}
