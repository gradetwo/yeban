//! T-FIX-2019299 F2：AltGr（宿主合成为 `Ctrl+Alt`）不得被当成应用快捷键。
//!
//! Windows 与多数欧洲布局用 `AltGr` 输入第三层字符，宿主把它合成为 `Ctrl+Alt`。
//! 文本焦点下此前 `Ctrl+Alt+S` / `Ctrl+Alt+2` / `Ctrl+Alt+方向键` 会落到全局键
//! 判定里（`Ctrl+Alt+M/A/N/D` 更会直接命中 Ctrl 表的 Alt 变体去开控制台全屏、
//! AI 抽屉、节拍器、预备拍）—— 字符打不出来，界面还乱跳。
//!
//! 收紧口径：`Ctrl+Alt` 组合在**文本焦点**整组放行给文本输入（宿主分不出 AltGr
//! 与本应用的 `Ctrl+Alt`，只有确实会丢字符的文本焦点收紧）；画布焦点没有文本
//! 输入，仍按全局键解析，既有 `Ctrl+Alt+M` 等绑定不回退。

use yeban_app::input::{Action, Focus, InputContext, LogicalKey, Modifiers, Resolution, View};

fn altgr() -> Modifiers {
    // AltGr 由宿主合成为 Ctrl+Alt（与平台命令键无关；macOS 无 AltGr，
    // Ctrl+Alt 在文本焦点同样整组放行，不得命中命令表）。
    Modifiers {
        ctrl: true,
        alt: true,
        ..Modifiers::none()
    }
}

fn alt() -> Modifiers {
    Modifiers {
        alt: true,
        ..Modifiers::none()
    }
}

fn text_focus() -> InputContext {
    let mut ctx = InputContext::new();
    ctx.set_focus(Focus::TextInput);
    ctx
}

/// 欧洲布局里 `AltGr+<字母>` 是要打的字符（如 `@  €  []  {}` 之类），
/// 一个都不能被宿主当成 `Alt` 快捷键抢走。
#[test]
fn altgr_letters_reach_the_text_field() {
    let ctx = text_focus();
    for ch in ['s', 'm', 'a', 'n', 'd'] {
        assert_eq!(
            ctx.resolve_logical(LogicalKey::Character(ch), altgr()),
            Resolution::PassThrough,
            "AltGr+{ch} 在文本框里必须整键放行（此前 m/a/n/d 命中 Ctrl 表的 Alt 变体、s 落 Alt 分支）"
        );
    }
}

#[test]
fn altgr_digits_reach_the_text_field() {
    let ctx = text_focus();
    for ch in ['1', '2'] {
        assert_eq!(
            ctx.resolve_logical(LogicalKey::Character(ch), altgr()),
            Resolution::PassThrough,
            "AltGr+{ch}（欧洲布局的第二/三层字符）不得切视图"
        );
    }
}

#[test]
fn altgr_arrows_do_not_move_the_selection() {
    let ctx = text_focus();
    for key in [
        LogicalKey::LeftArrow,
        LogicalKey::RightArrow,
        LogicalKey::UpArrow,
        LogicalKey::DownArrow,
    ] {
        assert_eq!(
            ctx.resolve_logical(key, altgr()),
            Resolution::PassThrough,
            "AltGr+方向键不得挪选区/换轨"
        );
    }
}

/// 对照组：**裸 `Alt`** 在画布仍是全局快捷键（收紧只针对 `Ctrl+Alt` 组合）；
/// 文本焦点下全局命令一律被输入法吞掉（T-FIX-2019625）。
#[test]
fn plain_alt_shortcuts_still_fire() {
    let text = text_focus();
    assert_eq!(
        text.resolve_logical(LogicalKey::Character('s'), alt()),
        Resolution::ConsumedByIme
    );
    let ctx = InputContext::new();
    assert_eq!(
        ctx.resolve_logical(LogicalKey::Character('s'), alt()),
        Resolution::Action(Action::SelectConsoleTab { index: 3 })
    );
    assert_eq!(
        ctx.resolve_logical(LogicalKey::Character('2'), alt()),
        Resolution::Action(Action::ShowView(View::Arrangement))
    );
}

/// 画布焦点：`Ctrl` 表排在纯 `Alt` 分支之前，`Ctrl+Alt+2` 从来不是应用快捷键
/// （无该组合即透传），既不会被误当成裸 `Alt+2` 切视图，也不吞键。
#[test]
fn canvas_focus_never_falls_back_to_alt_shortcuts() {
    let ctx = InputContext::new();
    assert_eq!(
        ctx.resolve_logical(LogicalKey::Character('2'), Modifiers::command_alt()),
        Resolution::PassThrough
    );
}

/// 既有绑定不回退：`Ctrl+Alt+M` / `Ctrl+Alt+A` 是 Ctrl 表里**显式登记**的组合，
/// 画布焦点下必须照常触发。
#[test]
fn canvas_focus_keeps_registered_ctrl_alt_bindings() {
    let ctx = InputContext::new();
    assert_eq!(
        ctx.resolve_logical(LogicalKey::Character('m'), Modifiers::command_alt()),
        Resolution::Action(Action::ToggleConsoleMaximize)
    );
    assert_eq!(
        ctx.resolve_logical(LogicalKey::Character('a'), Modifiers::command_alt()),
        Resolution::Action(Action::ToggleAiDrawer)
    );
}
