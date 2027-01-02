//! T-FIX-2021002 / ISS-MYBNU0TU-5CB0B2（路径 3）：
//! 无提案工程的 autosave / 恢复 / 保存不回归（不产 proposals.json、不触发拒绝守卫）。
//! Run: `cargo test -p yeban-app --features ui-test-port,in-process-mcp --test t20270102_tfix_2021002_plain_project_no_regression`

#![cfg(feature = "in-process-mcp")]

#[path = "t2021002_support/mod.rs"]
mod support;

use support::*;
use yeban_app::autosave;
use yeban_app::open::{gui_open_options, open_project_document_file};
use yeban_app::save_action::{SaveOutcome, dispatch_save};

#[test]
fn plain_project_autosave_restore_save_does_not_regress() {
    let dir = scratch_dir("plain");
    let original = dir.join("plain.yeban");
    let (project, segment, _ids) = write_fixture(&original, "PlainTitle", 0);
    assert!(segment.is_none());

    let h = harness_for(&project, None);
    edit_title(&h.undo, "PlainTitle", "PlainEdited");
    autosave::set_current_target(Some(original.clone()));
    let draft = autosave_once(&h);
    let draft_archive = open_project_document_file(&draft, &gui_open_options())
        .expect("plain draft readable")
        .archive;
    assert!(
        draft_archive.proposals.is_none(),
        "no-proposal draft must not carry proposals.json"
    );
    let _ = open_draft_into_session(&h, &draft);
    let outcome = dispatch_save(&save_request_for(&h, &original), None, None);
    assert!(
        matches!(outcome, SaveOutcome::Saved { .. }),
        "no-proposal restore/save must not regress: {outcome:?}"
    );
    let saved = open_project_document_file(&original, &gui_open_options())
        .expect("reopen plain saved")
        .archive;
    assert_eq!(saved.project.title, "PlainEdited");
    assert!(saved.proposals.is_none());
    assert!(
        !h.undo.recovery_missing_proposals_guard(),
        "plain project successful save must clear the one-shot guard"
    );

    autosave::set_current_target(None);
    yeban_app::project_lock::release_session_lock();
    let _ = std::fs::remove_dir_all(&dir);
    pump_for(std::time::Duration::from_millis(20));
}
