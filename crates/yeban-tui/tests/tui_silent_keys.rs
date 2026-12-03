//! T-FIX-1490：TUI 静默吞键的回归判据。
//!
//! 修复前红、修复后绿：F3 必须落到“TUI 无控制台标签页…用 Tab 切焦点”的具名
//! 回执（旧文案“未在 TUI v1 实现”已按动作换成具体说明）；裸 1–5 不能静默抢成
//! 工具键，必须保留 Vi 计数前缀并留下“计数前缀”日志；NORMAL 模式未绑定字符
//! （以 `q` 为样本）必须写明忽略原因。
//!
//! 语言前提：本判据钉 **zh-CN** 底栏文案（TUI 的 `log_line` 与 README 均为中文，
//! 没有语言开关）；若将来引入 i18n，须先把断言改为按语言上下文取词。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use yeban_tui::app::{App, ListView};
use yeban_tui::keymap::Pane;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn app_with_demo() -> App {
    App::with_demo().expect("demo app")
}

#[test]
fn f3_reports_unimplemented_console_tab() {
    let mut app = app_with_demo();
    app.handle_key(key(KeyCode::F(3)));
    assert!(
        app.log.iter().any(|line| {
            line.contains("TUI 无控制台标签页") && line.contains("第 3 页") && line.contains("Tab")
        }),
        "F3 必须响亮回报 GUI 控制台标签未接并给出 Tab 替代路径；实际 log={:?}",
        app.log
    );
}

#[test]
fn bare_tool_digits_report_vi_count_conflict_and_keep_counting() {
    let mut app = app_with_demo();
    app.handle_key(key(KeyCode::Char('1')));
    assert!(
        app.log
            .iter()
            .any(|line| line.contains("数字 1") && line.contains("Vi 计数前缀")),
        "裸 1 不能静默切工具；必须留下计数前缀回执；实际 log={:?}",
        app.log
    );

    // 同一个 1 仍然是计数前缀：1j 下移一轨。
    app.handle_key(key(KeyCode::Char('j')));
    assert_eq!(app.selected, 1, "1 不能被工具语义抢走 Vi 计数");

    // 多位计数不回归：12j 下移 12 轨（演示工程 6 条内容轨 + 主总线，夹到末轨 6）。
    let mut app = app_with_demo();
    app.handle_key(key(KeyCode::Char('1')));
    app.handle_key(key(KeyCode::Char('2')));
    app.handle_key(key(KeyCode::Char('j')));
    assert_eq!(app.selected, 6, "12j 应保留多位 Vi 计数并夹到末轨");
}

#[test]
fn unbound_q_reports_reason_and_does_not_quit() {
    let mut app = app_with_demo();
    app.handle_key(key(KeyCode::Char('q')));
    assert!(!app.quit, "NORMAL 模式裸 q 不应直接退出");
    assert!(
        app.log.iter().any(|line| line.contains("键 q")
            && line.contains("未绑定")
            && line.contains("已忽略")),
        "NORMAL 模式未绑定键 q 必须写明忽略原因；实际 log={:?}",
        app.log
    );
}

#[test]
fn browser_shortcut_toggles_the_existing_browser() {
    let mut app = app_with_demo();
    let shortcut = KeyEvent::new(
        KeyCode::Char('B'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    );
    app.handle_key(shortcut);
    assert!(matches!(app.list_view, Some(ListView::Browser { .. })));
    assert!(
        !app.browser_rows().is_empty(),
        "打开后必须有真实的浏览器内容"
    );
    app.handle_key(shortcut);
    assert!(app.list_view.is_none(), "再次按下必须关闭浏览器");
}

#[test]
fn inspector_and_sidebar_shortcuts_move_focus() {
    let mut app = app_with_demo();
    app.handle_key(KeyEvent::new(
        KeyCode::Char('m'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    ));
    assert_eq!(app.focus, Pane::Inspector);
    app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
    assert_eq!(app.focus, Pane::Tracks);
}
