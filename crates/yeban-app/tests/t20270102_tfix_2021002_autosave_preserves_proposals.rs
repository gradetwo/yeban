//! T-FIX-2021002 / ISS-MYBNU0TU-5CB0B2（路径 1）：
//! 3 条 open 提案经 `autosave → 恢复 → 保存` 全程保留。
//! Run: `cargo test -p yeban-app --features ui-test-port,in-process-mcp --test t20270102_tfix_2021002_autosave_preserves_proposals`

#![cfg(feature = "in-process-mcp")]

#[path = "t2021002_support/mod.rs"]
mod support;

use support::*;
use yeban_app::autosave;
use yeban_app::open::{gui_open_options, open_project_document_file, pending_proposal_count};
use yeban_app::save_action::{SaveOutcome, dispatch_save};

#[test]
fn autosave_restore_save_preserves_three_open_proposals() {
    let dir = scratch_dir("preserve");
    let original = dir.join("lesson.yeban");
    let (project, segment, ids) = write_fixture(&original, "OriginalTitle", 3);
    assert!(segment.is_some());

    let h = harness_for(&project, segment);
    edit_title(&h.undo, "OriginalTitle", "AutosavedTitle");
    autosave::set_current_target(Some(original.clone()));
    let draft = autosave_once(&h);
    let draft_archive = open_project_document_file(&draft, &gui_open_options())
        .expect("open autosave draft independently")
        .archive;
    assert_eq!(
        pending_proposal_count(draft_archive.proposals.as_deref()),
        3,
        "autosave draft must carry proposals.json with all 3 open proposals"
    );

    let _ = open_draft_into_session(&h, &draft);
    assert_eq!(
        pending_proposal_count(h.undo.proposals().as_deref()),
        3,
        "restored session must expose all 3 open proposals"
    );
    assert!(!h.undo.recovery_missing_proposals_guard());
    let outcome = dispatch_save(&save_request_for(&h, &original), None, None);
    assert!(
        matches!(outcome, SaveOutcome::Saved { .. }),
        "restored session save must succeed: {outcome:?}"
    );
    assert_saved_proposals(&original, "AutosavedTitle", &ids);

    autosave::set_current_target(None);
    yeban_app::project_lock::release_session_lock();
    let _ = std::fs::remove_dir_all(&dir);
    pump_for(std::time::Duration::from_millis(20));
}
