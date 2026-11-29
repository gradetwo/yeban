//! 自动保存草稿带 `history.dag`（T-FIX-1485；issue ISS-MX0NNS1M-CFF8FA）。
//!
//! 判据：
//!
//! | # | 判据 | 钉住什么 |
//! | :-- | :--- | :--- |
//! | 1 | [`autosave_archive_carries_decodable_history`] | 有提交历史的会话 ⇒ 草稿 archive 的 `history_dag` 非空、可解码、提交数 ≥ 2 |
//! | 2 | [`recovered_draft_keeps_the_same_undo_depth`] | 从该草稿恢复后 `undoable` 与保存前一致，undo/redo 各一步可用且样本回得去 |
//! | 3 | [`recovery_status_names_absent_history`] | 没有历史的草稿 ⇒ 回执状态行是 `history=absent`（⛔ 不谎报 recovered） |

#![allow(unused)]
use std::path::PathBuf;

use yeban_app::host;
use yeban_app::undo::session_from_archive;
use yeban_app::undo::undo_session::{CommitRequest, UndoSession, wiring_fixture};
use yeban_model::OpOrigin;
use yeban_model::samples::filled_project;

const NOW: u64 = 1_760_000_000_000;

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-autosave-history-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 打开一个带**一条提交历史**的会话（filled_project 的一个音符力度 +1）。
fn session_with_history() -> (UndoSession, yeban_app::undo::undo_session::WiringFixture) {
    let project = filled_project();
    let fixture = wiring_fixture(&project).expect("样本工程里有 MIDI 音符");
    let mut session = UndoSession::open("<fixture>", "yeban-app", project, NOW).expect("打开");
    session
        .commit(CommitRequest {
            now_ms: NOW + 1,
            origin: OpOrigin::UserUi,
            message: "改力度".to_owned(),
            ops: vec![fixture.op()],
        })
        .expect("提交");
    (session, fixture)
}

#[test]
fn autosave_archive_carries_decodable_history() {
    let (session, _fixture) = session_with_history();
    let archive = host::autosave_archive(
        (*session.project()).clone(),
        session.graph(),
        yeban_model::samples::filled_project_assets(),
    );

    assert!(
        !archive.history_dag.is_empty(),
        "草稿必须带 history.dag（此前是 Vec::new()）"
    );
    let graph = yeban_model::decode_history_dag(&archive.history_dag)
        .expect("草稿里的 history.dag 必须可解码")
        .expect("非空图谱");
    assert!(
        graph.commit_count() >= 2,
        "至少 genesis + 一次编辑提交，实际 {}",
        graph.commit_count()
    );
    assert_eq!(host::recovery_history_status(&archive), "history=restored");

    // 落盘往返：草稿文件里的字节同样可解码（真正的"自动保存后"形态）。
    let scratch = Scratch::new();
    let path = scratch.dir.join("draft.yeban");
    yeban_app::save::save_archive_file(&archive, &path).expect("写草稿");
    let bytes = std::fs::read(&path).expect("读草稿");
    let read_back = yeban_model::container::read_project_container(
        &bytes,
        &yeban_model::container::ContainerLimits::default(),
    )
    .expect("读草稿容器");
    let decoded = yeban_model::decode_history_dag(&read_back.history_dag)
        .expect("草稿文件的 history.dag 必须可解码")
        .expect("非空图谱");
    assert_eq!(decoded.commit_count(), graph.commit_count());
}

#[test]
fn recovered_draft_keeps_the_same_undo_depth() {
    let (session, fixture) = session_with_history();
    let before_undoable = session
        .state()
        .undoable(session.graph())
        .expect("可撤销步数");
    assert!(before_undoable >= 1);
    let edited_velocity = session
        .project()
        .clip_pool
        .get(&fixture.clip_id)
        .and_then(|entry| entry.content.notes())
        .and_then(|notes| notes.get(&fixture.note_id))
        .expect("音符")
        .velocity;

    let archive = host::autosave_archive(
        (*session.project()).clone(),
        session.graph(),
        yeban_model::samples::filled_project_assets(),
    );
    let shared = std::rc::Rc::new(std::cell::RefCell::new(archive.project.clone()));
    let mut recovered = session_from_archive("<draft>", shared, &archive.history_dag, NOW + 2)
        .expect("从草稿恢复会话");

    assert_eq!(
        recovered
            .state()
            .undoable(recovered.graph())
            .expect("可撤销"),
        before_undoable,
        "恢复后的可撤销步数必须与保存前一致"
    );
    recovered.undo_steps(1).expect("恢复后必须能撤销一步");
    let undone_velocity = recovered
        .project()
        .clip_pool
        .get(&fixture.clip_id)
        .and_then(|entry| entry.content.notes())
        .and_then(|notes| notes.get(&fixture.note_id))
        .expect("音符")
        .velocity;
    assert_ne!(undone_velocity, edited_velocity, "撤销一步必须回到旧值");
    recovered.redo_steps(1).expect("恢复后必须能重做一步");
    let redone = recovered
        .project()
        .clip_pool
        .get(&fixture.clip_id)
        .and_then(|entry| entry.content.notes())
        .and_then(|notes| notes.get(&fixture.note_id))
        .expect("音符")
        .velocity;
    assert_eq!(redone, edited_velocity);
}

#[test]
fn recovery_status_names_absent_history() {
    let (session, _fixture) = session_with_history();
    let mut archive = host::autosave_archive(
        (*session.project()).clone(),
        session.graph(),
        yeban_model::samples::filled_project_assets(),
    );
    archive.history_dag = Vec::new();
    assert_eq!(
        host::recovery_history_status(&archive),
        "history=absent",
        "没有历史时必须如实说 absent（⛔ 只报 recovered）"
    );
}
