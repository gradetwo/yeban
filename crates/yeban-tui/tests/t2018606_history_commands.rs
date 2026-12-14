//! T-FIX-2018606：`:history` 回执指向的 `:undo` / `:redo` 必须可达，
//! 且 `:help` 必须列出 `:history`。
//!
//! 修复前 `report_history_summary` 打印 `:undo N / :redo N`，但
//! `execute_command` 没有这两个分支，实际会落到“未知命令”。

use yeban_tui::app::App;

#[test]
fn history_receipt_commands_are_reachable_and_help_lists_history() {
    let mut app = App::with_demo().expect("demo app");

    app.execute_command("history");
    let receipt = app.log.last().cloned().unwrap_or_default();
    assert!(
        receipt.contains(":undo [N]") && receipt.contains(":redo [N]"),
        "history 回执必须指向可执行的 :undo/:redo，实际：{receipt}"
    );

    for command in ["undo", "undo 1", "redo", "redo 2"] {
        app.log.clear();
        app.execute_command(command);
        assert!(
            !app.log.iter().any(|line| line.contains("未知命令")),
            "{command} 不得落到未知命令分支，实际日志：{:?}",
            app.log
        );
        assert!(
            app.log
                .iter()
                .any(|line| line.contains("撤销") || line.contains("重做")),
            "{command} 必须给出撤销/重做回执，实际日志：{:?}",
            app.log
        );
    }

    for command in ["undo 0", "redo 0", "undo nope", "redo 2 3"] {
        app.log.clear();
        app.execute_command(command);
        let last = app.log.last().cloned().unwrap_or_default();
        assert!(
            last.contains("用法：") && last.contains("1..=10000") && last.contains("收到"),
            "{command} 的非法步数必须响亮拒绝，实际：{last}"
        );
    }

    app.log.clear();
    app.execute_command("help");
    assert!(
        app.log.iter().any(|line| line.contains(":history")),
        ":help 必须列出 :history，实际日志：{:?}",
        app.log
    );
}
