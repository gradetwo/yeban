//! T-FIX-2019554 F-06 / F-08：用法错误不再倾泻整份帮助；循环展开上限只有一处文案定义。

use yeban_app::cli;
use yeban_model::ModelError;

/// 用法错误里点名的开关，必须能在提示里看到它自己的那几行，且提示整体远短于全文。
#[test]
fn usage_hint_shows_only_the_offending_switch() {
    let full_lines = cli::usage_text().lines().count();
    let hint = cli::usage_hint(&format!("`{}` 需要一个路径取值", "--record-seconds"));
    assert!(
        hint.contains("--record-seconds"),
        "提示必须点名出错的开关，实际: {hint}"
    );
    assert!(
        hint.contains("--help"),
        "提示必须指出 `--help` 有全文: {hint}"
    );
    let hint_lines = hint.lines().count();
    assert!(
        hint_lines < 40 && hint_lines < full_lines / 4,
        "提示不该倾泻全文：hint {hint_lines} 行 vs 全文 {full_lines} 行"
    );
}

/// 错误里没有开关名时，只给 `--help` 指路，不猜段落。
#[test]
fn usage_hint_falls_back_to_help_pointer() {
    let hint = cli::usage_hint(&"缺少工程路径");
    assert_eq!(hint, "用 `yeban-app --help` 查看全部开关。");
}

/// 循环展开超限：用户能读懂中文，且给得出下一步；英文内部术语不再暴露。
#[test]
fn loop_expansion_message_is_user_facing() {
    let message = ModelError::LoopExpansionTooLarge {
        copies: 70_000,
        limit: 65_536,
    }
    .to_string();
    assert!(message.contains("70000"), "要给出实际副本数: {message}");
    assert!(message.contains("65536"), "要给出上限: {message}");
    assert!(
        message.contains("循环") && message.contains("导出"),
        "要说明发生了什么、下一步怎么做: {message}"
    );
    assert!(
        !message.contains("loop expansion materializes"),
        "不许再把英文内部术语抛给用户: {message}"
    );
}
