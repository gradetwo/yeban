//! **连续撤销到空态** —— `UndoPort::display().undoable` 与
//! `UndoPort::perform(UiAction::Undo)` 的逐步状态一致性判据。
//!
//! 本文件钉住 T-FIX-2005385 / T-WIN-VAL-20261204-92 要求的那句话：
//!
//! > 连续撤销到可撤销 N 步后，撤销按钮与快捷键必须能继续撤到空态；
//! > `display.undoable` 必须与下一次 `perform(Undo)` 的实际可用状态一致。
//!
//! ## 为什么同时覆盖 `Local` 与 `Authority`
//!
//! 生产装配有两条后端：未挂控制面时是 GUI 自己的 `UndoSession`（`Local`），
//! 挂上控制面时端口只持 `ProjectAuthorityHandle`（`Authority`）。两者的撤销
//! 游标都由 `yeban-mcp::undo_session::UndoCursor` 驱动，但读显示态的调用链不同
//! （`session.display()` vs 控制面 `undo_display()`）；只测一条路会漏掉另一条的
//! 装配/缓存失配。
//!
//! ## 判据不是"改测试期望蒙过去"
//!
//! 每一步都同时断言：
//! - `display.undoable` 的**精确递减**（N, N-1, …, 0）；
//! - `display.undone` 的**精确递增**；
//! - `display.can_undo` 与 `undoable > 0` 同真值；
//! - `perform` 返回 `Changed { steps: 1 }` 且工程真的回退一版（BPM 逐值回退）；
//! - 空态时下一次 `perform(Undo)` 返回 `NoHistory`，且游标/工程都不再变化。
//!
//! 这些断言把"按钮显示还有 N 步"与"按下真的能撤"绑在同一组读数上；只改
//! `undoable` 的显示值、或只让 `perform` 返回成功而工程不动，都会变红。

use yeban_app::undo::{ActionOutcome, UiAction, UndoPort, UndoSession};
use yeban_model::Op;
use yeban_model::samples::filled_project;

const NOW: u64 = 1_760_000_000_000;
const STEPS: usize = 8;

/// 连续提交 8 条 `SetTempo`（每条恰好一条 `Op::Batch` = 一步撤销），
/// 返回提交前的 BPM 作为"空态"基准。
fn commit_eight_tempo_steps(port: &UndoPort) -> f64 {
    let original_bpm = port.project().bpm;
    for index in 1..=STEPS {
        let old_bpm = port.project().bpm;
        let new_bpm = old_bpm + 1.0;
        port.commit_ops(
            NOW + u64::try_from(index).expect("小整数"),
            "T-FIX-2005385 连续撤销判据",
            vec![Op::SetTempo { old_bpm, new_bpm }],
        )
        .expect("每次提交都必须成功");
        assert_eq!(
            port.display().undoable,
            index,
            "提交后 undoable 必须等于已有步数"
        );
    }
    original_bpm
}

/// 逐步撤到空态，并在每一步核对显示态、动作结果与工程内容。
fn undo_every_step_to_empty(port: &UndoPort, original_bpm: f64) {
    for step in 0..STEPS {
        let remaining = STEPS - step;
        let before = port.display();
        assert_eq!(
            before.undoable, remaining,
            "第 {step} 次撤销前 undoable 必须是剩余步数"
        );
        assert_eq!(
            before.undone, step,
            "第 {step} 次撤销前 undone 必须等于已撤步数"
        );
        assert!(before.can_undo, "还有 {remaining} 步时 can_undo 必须为真");

        let expected_bpm = port.project().bpm - 1.0;
        let outcome = port.perform(UiAction::Undo);
        assert_eq!(
            outcome,
            ActionOutcome::Changed {
                steps: 1,
                undone_total: step + 1,
                op_kinds: vec!["Batch".to_owned()],
            },
            "第 {step} 次撤销必须真的回退一条 Batch"
        );

        let after = port.display();
        assert_eq!(
            after.undoable,
            remaining - 1,
            "撤销成功后 undoable 必须同步减一"
        );
        assert_eq!(after.undone, step + 1, "撤销成功后 undone 必须同步加一");
        assert_eq!(
            after.can_undo,
            remaining - 1 > 0,
            "can_undo 必须由同一个 undoable 派生"
        );
        assert_eq!(
            port.project().bpm,
            expected_bpm,
            "第 {step} 次撤销必须把工程 BPM 真的回退一档"
        );
    }

    let empty = port.display();
    assert_eq!(empty.undoable, 0, "撤到空态后 undoable 必须为 0");
    assert_eq!(empty.undone, STEPS, "撤到空态后 undone 必须等于总步数");
    assert!(!empty.can_undo, "空态必须显示不可再撤");
    assert_eq!(port.project().bpm, original_bpm, "空态工程必须回到提交前");
    assert!(
        matches!(port.perform(UiAction::Undo), ActionOutcome::Refused { .. }),
        "空态再按撤销必须被拒绝，不能静默成功"
    );
    assert_eq!(port.display().undoable, 0, "拒绝后显示态不得回涨");
    assert_eq!(port.project().bpm, original_bpm, "拒绝后工程不得变化");
}

#[test]
fn local_eight_undo_steps_walk_the_display_to_empty() {
    let project = filled_project();
    let port = UndoPort::new(
        UndoSession::open("<T-FIX-2005385 local>", "yeban-app", project, NOW)
            .expect("打开本地撤销会话"),
    );
    let original_bpm = commit_eight_tempo_steps(&port);
    undo_every_step_to_empty(&port, original_bpm);
}

#[cfg(feature = "in-process-mcp")]
#[test]
fn authority_eight_undo_steps_walk_the_display_to_empty() {
    use std::path::PathBuf;

    use yeban_app::mcp_mount::{InProcessMcp, SessionSource};

    let mount = InProcessMcp::start_for_project(
        true,
        filled_project(),
        SessionSource::InMemory(PathBuf::from("<T-FIX-2005385 authority>")),
        Vec::new(),
    )
    .expect("挂载控制面")
    .expect("请求必须被接受");
    let port = UndoPort::from_authority(mount.project_authority());
    let original_bpm = commit_eight_tempo_steps(&port);
    undo_every_step_to_empty(&port, original_bpm);
}

#[test]
fn undo_many_then_single_undo_reaches_empty() {
    let project = filled_project();
    let port = UndoPort::new(
        UndoSession::open("<T-FIX-2005385 undo-many>", "yeban-app", project, NOW)
            .expect("打开本地撤销会话"),
    );
    let original_bpm = commit_eight_tempo_steps(&port);

    // 时光机点版本节点走 `UndoMany`；一次撤 7 步后必须剩 1 步，再由单步撤到空。
    let outcome = port.perform(UiAction::UndoMany(7));
    assert_eq!(
        outcome,
        ActionOutcome::Changed {
            steps: 7,
            undone_total: 7,
            op_kinds: vec!["Batch".to_owned(); 7],
        },
        "UndoMany(7) 必须一次撤 7 条 Batch"
    );
    assert_eq!(port.display().undoable, 1, "撤 7 步后必须剩 1 步");
    assert_eq!(port.display().undone, 7);
    assert!(port.display().can_undo);

    let outcome = port.perform(UiAction::Undo);
    assert_eq!(
        outcome,
        ActionOutcome::Changed {
            steps: 1,
            undone_total: 8,
            op_kinds: vec!["Batch".to_owned()],
        },
        "最后一步必须能单步撤"
    );
    assert_eq!(port.display().undoable, 0);
    assert!(!port.display().can_undo);
    assert_eq!(port.project().bpm, original_bpm);
}

#[test]
fn redo_after_a_long_undo_run_still_reaches_empty_again() {
    let project = filled_project();
    let port = UndoPort::new(
        UndoSession::open("<T-FIX-2005385 redo-cycle>", "yeban-app", project, NOW)
            .expect("打开本地撤销会话"),
    );
    let original_bpm = commit_eight_tempo_steps(&port);

    for step in 0..7 {
        assert!(
            port.perform(UiAction::Undo).changed(),
            "第 {step} 次撤销必须成功"
        );
    }
    assert_eq!(port.display().undoable, 1);
    for step in 0..7 {
        assert!(
            port.perform(UiAction::Redo).changed(),
            "第 {step} 次重做必须成功"
        );
    }
    assert_eq!(port.display().undoable, 8, "重做 7 步后必须回到 8 步可撤");
    assert_eq!(port.display().undone, 0);

    undo_every_step_to_empty(&port, original_bpm);
}
