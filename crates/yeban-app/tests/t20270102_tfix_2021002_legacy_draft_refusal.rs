//! T-FIX-2021002 / ISS-MYBNU0TU-5CB0B2（路径 2）：
//! 旧格式无 `proposals.json` 成员的草稿去覆盖仍有 open 提案的原工程时，
//! (a) 恢复按钮响亮拒绝且不替换会话/不写原工程/不删草稿；
//! (b) 即使绕过恢复直接把旧草稿打开进会话，保存入口也响亮拒绝且原工程一字节不改。
//! Run: `cargo test -p yeban-app --features ui-test-port,in-process-mcp --test t20270102_tfix_2021002_legacy_draft_refusal`

#![cfg(feature = "in-process-mcp")]

#[path = "t2021002_support/mod.rs"]
mod support;

use slint::Model as _;
use support::*;
use yeban_app::autosave;
use yeban_app::host;
use yeban_app::open::{
    gui_open_options, open_project_document_file, project_file_pending_proposal_count,
};
use yeban_app::save::save_archive_file;
use yeban_app::save_action::{SaveOutcome, dispatch_save};
use yeban_model::container::ProjectArchive;
use yeban_model::samples::filled_project_assets;

#[test]
fn legacy_draft_without_proposals_refuses_recovery_and_save() {
    let dir = scratch_dir("legacy");
    let original = dir.join("legacy.yeban");
    let (project, segment, ids) = write_fixture(&original, "OriginalTitle", 3);
    assert!(segment.is_some());

    let draft = autosave::draft_path(&original);
    let mut legacy_archive = ProjectArchive {
        project: project.clone(),
        history_dag: Vec::new(),
        proposals: None,
        assets: filled_project_assets(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    legacy_archive.project.title = "LegacyDraftTitle".to_owned();
    save_archive_file(&legacy_archive, &draft).expect("write legacy draft without proposals");
    assert!(
        open_project_document_file(&draft, &gui_open_options())
            .expect("legacy draft readable")
            .archive
            .proposals
            .is_none()
    );

    let h = harness_for(&project, segment);
    host::wire_autosave_and_recovery(h.port.ui(), &h.undo, Some(original.clone()), 0);
    pump_until(std::time::Duration::from_secs(10), || {
        h.port.ui().get_recovery_prompt_open() && h.port.ui().get_recovery_paths().row_count() > 0
    });
    h.port.ui().invoke_recovery_accept(0);
    pump_until(std::time::Duration::from_secs(10), || {
        h.port.ui().get_toast_message().contains("proposals.json")
    });
    let toast = h.port.ui().get_toast_message().to_string();
    assert!(
        toast.contains("proposals.json") && toast.contains('3') && toast.contains("拒绝"),
        "legacy draft recovery must be loudly refused: {toast}"
    );
    assert!(
        h.port.ui().get_recovery_prompt_open(),
        "refused draft must stay listed in the recovery prompt"
    );
    assert!(draft.is_file(), "refused draft must not be deleted");
    assert_eq!(
        h.undo
            .with_project(|project| project.title.clone())
            .expect("session project"),
        "OriginalTitle",
        "refused recovery must not replace the current session"
    );
    assert_eq!(
        project_file_pending_proposal_count(&original).expect("inspect original"),
        3
    );
    assert_saved_proposals(&original, "OriginalTitle", &ids);

    // 绕过恢复按钮直接把旧草稿打开进会话：commit_switch 设守卫，保存仍拒绝。
    let _ = open_draft_into_session(&h, &draft);
    assert!(
        h.undo.recovery_missing_proposals_guard(),
        "legacy draft session must carry save guard"
    );
    match dispatch_save(&save_request_for(&h, &original), None, None) {
        SaveOutcome::Failed { message, .. } => {
            assert!(
                message.contains("proposals.json") && message.contains('3'),
                "save refusal must name missing member and open count: {message}"
            );
        }
        other => panic!("legacy draft save over proposals must be refused: {other:?}"),
    }
    assert_saved_proposals(&original, "OriginalTitle", &ids);

    autosave::set_current_target(None);
    yeban_app::project_lock::release_session_lock();
    let _ = std::fs::remove_dir_all(&dir);
    pump_for(std::time::Duration::from_millis(20));
}
