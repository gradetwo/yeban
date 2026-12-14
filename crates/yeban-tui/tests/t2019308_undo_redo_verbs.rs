//! T-FIX-2019308：`:undo` / `:redo` 命令的完整口径。
//!
//! `:history` 文案宣传 `:undo [N]` / `:redo [N]`，本测试锁住四条行为：
//! 缺省 1 步、显式步数、非法参数（0 / 负数 / 非整数 / 超上限）响亮报用法、
//! 未知动词仍报「未知命令」而不是被吞掉。

use yeban_tui::app::App;

fn last_line(app: &App) -> String {
    app.log.last().cloned().unwrap_or_default()
}

#[test]
fn undo_redo_accept_default_and_explicit_steps() {
    let mut app = App::with_demo().expect("demo app");
    for command in ["undo", "undo 3", "redo", "redo 3"] {
        app.log.clear();
        app.execute_command(command);
        let log = app.log.join("\n");
        assert!(
            !log.contains("未知命令") && !log.contains("用法："),
            "{command} 必须是有效命令，实际日志：{log}"
        );
        assert!(
            log.contains("撤销") || log.contains("重做"),
            "{command} 必须给出撤销/重做回执，实际日志：{log}"
        );
    }
}

#[test]
fn illegal_steps_are_refused_loudly() {
    let mut app = App::with_demo().expect("demo app");
    for command in [
        "undo 0",
        "redo 0",
        "undo -1",
        "undo nope",
        "undo 3 4",
        "redo 1.5",
    ] {
        app.log.clear();
        app.execute_command(command);
        let last = last_line(&app);
        assert!(
            last.contains("用法：") && last.contains("1..=10000") && last.contains("收到"),
            "{command} 的非法步数必须响亮拒绝并给出上限，实际：{last}"
        );
    }
}

#[test]
fn steps_above_the_mcp_limit_are_refused_not_clamped() {
    let mut app = App::with_demo().expect("demo app");
    for command in ["undo 10001", "redo 10001", "undo 18446744073709551616"] {
        app.log.clear();
        app.execute_command(command);
        let log = app.log.join("\n");
        assert!(
            !log.contains("未知命令") && !log.contains("撤销 10001"),
            "{command} 不能偷偷夹取后执行，实际日志：{log}"
        );
        let last = last_line(&app);
        assert!(
            last.contains("用法：") && last.contains("1..=10000") && last.contains("收到"),
            "{command} 必须响亮拒绝，实际：{last}"
        );
    }
    // 正好等于上限仍然接受（只拒绝不夹取）
    app.log.clear();
    app.execute_command("undo 10000");
    let last = last_line(&app);
    assert!(
        !last.contains("用法："),
        "上界 10000 本身必须被接受，实际：{last}"
    );
}

#[test]
fn unknown_verbs_still_report_unknown() {
    let mut app = App::with_demo().expect("demo app");
    for command in ["undoo", "redoo", "undo!"] {
        app.log.clear();
        app.execute_command(command);
        let last = last_line(&app);
        assert!(
            last.contains("未知命令"),
            "{command} 必须落到未知命令分支，实际：{last}"
        );
    }
}
