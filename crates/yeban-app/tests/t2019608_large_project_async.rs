//! T-FIX-2019608 (2019548 P1+P6): large-project save/open must not block
//! the UI thread, and open progress/cancel must stay live to the drain.
//!
//! Save serialization and open load/prewarm already ran on workers; this
//! pins the residual gaps: the save handler must not clone the fallback
//! project or hash the fingerprint on the UI thread when the authority
//! session supplies the project, prewarm must heartbeat progress, and a
//! cancel requested before the drain must not swap the project.

use std::fs;
use std::path::PathBuf;

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    fs::read_to_string(manifest().join(rel)).unwrap_or_else(|_| panic!("{rel} must be readable"))
}

#[test]
fn save_prep_stays_off_the_ui_thread() {
    let src = read("src/host/project_io.rs");
    assert!(
        !src.contains("let fingerprint = live_port.as_ref().and_then(|live| live.fingerprint());"),
        "fingerprint hashing must not run in the save click handler"
    );
    assert!(
        src.contains("let fingerprint = crate::undo::project_fingerprint(&worker_project)"),
        "fingerprint must be computed in the save worker"
    );
    assert!(
        src.contains(".map(|fp| crate::undo::document_fingerprint(&fp, proposals.as_deref()));"),
        "save-point fingerprint must fold pending proposals like the live document"
    );
    assert!(
        src.contains(".then(|| port.project.snapshot())"),
        "fallback snapshot must be conditional on the local save path"
    );
}

#[test]
fn open_prewarm_heartbeats_progress() {
    let src = read("src/host/project_io.rs");
    assert!(
        src.contains("crate::open::OpenLoadPhase::BuildingView"),
        "prewarm must advance the visible phase instead of stalling at audit"
    );
    assert!(
        src.contains("std::time::Duration::from_millis(100)"),
        "prewarm progress heartbeat must tick at the 100 ms long-op cadence"
    );
}

#[test]
fn cancel_before_drain_never_swaps_the_project() {
    let src = read("src/host/project_io.rs");
    assert!(
        src.contains("OpenProjectLoadOutcome::Loaded(_) if state.cancel_requested()"),
        "drain must honour a cancel requested during load/prewarm"
    );
}
