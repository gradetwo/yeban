//! T-FIX-2006666：BPM 非法输入的**可见**反馈。
//!
//! 修前非数字与越界两条分支只写 stderr；回车后编辑框无条件关闭，用户看不到
//! 拒绝原因。本判据从真实主窗口回调 `bpm-commit` 进入，逐项检查：
//!
//! * `abc` ⇒ toast 点名“不是数字”，并给出 20..999 与保留的权威值；
//! * `19` / `1000` ⇒ toast 点名“超出合法区间 20 至 999”；
//! * 两类都不得改工程、不得产生撤销步；
//! * 九种界面语言都能产出非空提示（走宿主侧九语闭集表）。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
mod live;

use std::rc::Rc;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle as _;
use yeban_app::cli::Language;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_760_000_000_000;
const FIXTURE_BPM: f64 = 128.0;

fn assemble() -> (yeban_app::ui::MainWindow, Rc<UndoPort>) {
    let project = filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open("bpm-invalid-feedback", "yeban-app", project.clone(), NOW_MS)
            .expect("打开会话"),
    ));
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    yeban_app::host::wire_bpm_commit(ui.ui(), &port);
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    (window, port)
}

#[test]
fn invalid_bpm_inputs_show_reason_and_keep_the_project_value() {
    let (window, port) = assemble();

    window.invoke_bpm_commit("abc".into());
    assert_eq!(port.project().bpm, FIXTURE_BPM, "非数字不得改工程");
    assert_eq!(port.display().undoable, 0, "非数字不得产生撤销步");
    let not_a_number = window.get_toast_message().to_string();
    assert!(
        not_a_number.contains("不是数字")
            && not_a_number.contains("20")
            && not_a_number.contains("999")
            && not_a_number.contains("128.00"),
        "非数字提示必须点名原因、合法区间与保留值: {not_a_number}"
    );
    assert!(window.get_show_floating_toast(), "提示必须可见");
    assert!(window.get_toast_is_error(), "拒绝必须是错误级提示");

    for input in ["19", "1000"] {
        window.invoke_bpm_commit(input.into());
        assert_eq!(port.project().bpm, FIXTURE_BPM, "越界 {input} 不得改工程");
        assert_eq!(port.display().undoable, 0, "越界 {input} 不得产生撤销步");
        let out_of_range = window.get_toast_message().to_string();
        assert!(
            out_of_range.contains(input)
                && out_of_range.contains("超出合法区间")
                && out_of_range.contains("20")
                && out_of_range.contains("999")
                && out_of_range.contains("128.00"),
            "越界提示必须点名输入、合法区间与保留值: {out_of_range}"
        );
    }

    let mut messages = std::collections::BTreeSet::new();
    for lang in Language::ALL {
        yeban_app::host::apply_language(&window, lang);
        window.invoke_bpm_commit("19".into());
        let message = window.get_toast_message().to_string();
        assert!(
            !message.is_empty() && message.contains("20") && message.contains("999"),
            "{lang:?} 的越界提示必须非空且带合法区间: {message:?}"
        );
        messages.insert(message);
    }
    assert_eq!(messages.len(), Language::ALL.len(), "九语提示必须逐语不同");
}
