// @ui-declaration-guard: 本文件含声明面契约判据（读源码核声明/注册），行为判据在同文件活窗口测试中；声明判据以 contract_ 命名。
//! GUI 撤销/重做拒绝的**可见反馈**（T-FIX-1486；issue ISS-MX0NNU6W-B0987C）。
//!
//! 判据对象是宿主那一个纯映射 `host::undo_refusal_feedback`（GUI 两个回调都调它）：
//! 拒绝 ⇒ `Some((状态行, 模块回执))`，成功 ⇒ `None`；原因文本与端口的
//! `ActionOutcome::Refused.detail` **逐字相同**（⛔ 不另造文案、不钉语言）。
//!
//! | # | 判据 | 钉住什么 |
//! | :-- | :--- | :--- |
//! | 1 | [`no_history_refusal_is_visible_and_keeps_the_project`] | 无历史时 Undo ⇒ 状态行 = 端口原因、回执含 `outcome=refused`，工程指纹不变 |
//! | 2 | [`no_redo_refusal_is_visible_at_the_head`] | 头部再 Redo ⇒ 同一出口，`action=redo` |
//! | 3 | [`state_mismatch_reason_is_passed_through_verbatim`] | `StateMismatch` 的人话原因原样进状态行（三类拒绝同一出口） |
//! | 4 | [`successful_undo_has_no_refusal_feedback`] | 成功路径 `None`，且 `undoable` 真的变化（不新增第二套撤销逻辑） |

#![allow(unused)]
use yeban_app::host;
use yeban_app::undo::undo_session::wiring_fixture;
use yeban_app::undo::{
    ActionOutcome, UiAction, UndoPort, UndoRefusal, UndoSession, project_fingerprint,
};
use yeban_model::samples::filled_project;

const NOW: u64 = 1_760_000_000_000;

fn port() -> UndoPort {
    UndoPort::new(UndoSession::open("<判据>", "yeban-app", filled_project(), NOW).expect("打开"))
}

fn commit_fixture(port: &UndoPort) {
    let fixture = wiring_fixture(&port.project()).expect("夹具");
    port.commit_ops(NOW + 1, "拒绝反馈判据", vec![fixture.op()])
        .expect("提交");
}

fn fingerprint(port: &UndoPort) -> String {
    project_fingerprint(&port.project()).expect("指纹")
}

#[test]
fn no_history_refusal_is_visible_and_keeps_the_project() {
    let port = port();
    let before = fingerprint(&port);
    let outcome = port.perform(UiAction::Undo);
    let ActionOutcome::Refused { detail } = &outcome else {
        panic!("空历史撤销必须被拒绝，实际 {outcome:?}");
    };
    let (status, receipt) =
        host::undo_refusal_feedback("undo", &outcome).expect("拒绝必须产出可见反馈");
    assert_eq!(status, *detail, "状态行必须逐字等于端口给的原因");
    assert!(receipt.contains("outcome=refused"), "回执: {receipt}");
    assert!(receipt.contains("action=undo"), "回执: {receipt}");
    assert!(
        receipt.contains(detail.as_str()),
        "回执必须带上原因原文: {receipt}"
    );
    assert_eq!(fingerprint(&port), before, "拒绝不得改动工程");
}

#[test]
fn no_redo_refusal_is_visible_at_the_head() {
    let port = port();
    commit_fixture(&port);
    let before = fingerprint(&port);
    let outcome = port.perform(UiAction::Redo);
    assert!(
        matches!(outcome, ActionOutcome::Refused { .. }),
        "在分支头上重做必须被拒绝，实际 {outcome:?}"
    );
    let (status, receipt) =
        host::undo_refusal_feedback("redo", &outcome).expect("拒绝必须产出可见反馈");
    assert!(!status.is_empty(), "状态行不能为空");
    assert!(receipt.contains("action=redo"), "回执: {receipt}");
    assert_eq!(fingerprint(&port), before, "拒绝不得改动工程");
}

#[test]
fn state_mismatch_reason_is_passed_through_verbatim() {
    let detail = UndoRefusal::StateMismatch {
        op: "SetTempo".to_owned(),
        hint: "保存已撤销的工程后重开会这样；请重新保存后再撤销".to_owned(),
    }
    .to_string();
    let outcome = ActionOutcome::Refused {
        detail: detail.clone(),
    };
    let (status, receipt) = host::undo_refusal_feedback("redo", &outcome).expect("必须可见");
    assert_eq!(status, detail, "StateMismatch 原因必须原样透传");
    assert!(receipt.contains(&detail), "回执: {receipt}");
}

#[test]
fn successful_undo_has_no_refusal_feedback() {
    let port = port();
    commit_fixture(&port);
    let before = port.display().undoable;
    let outcome = port.perform(UiAction::Undo);
    assert!(outcome.changed(), "有历史时撤销必须真的改工程");
    assert!(
        host::undo_refusal_feedback("undo", &outcome).is_none(),
        "成功路径不得写拒绝反馈"
    );
    assert_eq!(
        port.display().undoable,
        before.saturating_sub(1),
        "成功撤销后可撤销步数同步减少"
    );
}

/// 判据 5（接线，静态）：GUI 的**两个**入口（时光机按钮与键盘都走
/// `invoke_undo_step` / `invoke_redo_step`）都必须消费 `perform` 的结果。
/// 只修按钮漏键盘、或只加辅助函数不接线，都会在这里红。
#[test]
fn contract_both_gui_entries_consume_the_perform_outcome() {
    let host = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/host.rs"))
        .expect("读 host.rs");
    for action in ["undo", "redo"] {
        let needle = format!("undo_refusal_feedback(\"{action}\"");
        assert!(
            host.contains(&needle),
            "host.rs 的 {action} 入口必须消费 perform 结果（缺 `{needle}`）"
        );
    }
    assert!(
        host.contains("on_undo_step") && host.contains("on_redo_step"),
        "两个 GUI 入口必须仍在宿主里注册"
    );
}
