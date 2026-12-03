//! 判据：视图菜单「显示 / 隐藏自动化泳道」的尾注快捷键必须与实际键位一致。
//!
//! 实绑定是 `Cmd/Ctrl+Shift+A`（`input.rs`：`Character('a'), shift` ⇒ `ToggleAutomation`；
//! 裸 `a` 仍是 `PassThrough`，见 `input::tests`）。菜单曾写 `(A)`，与实绑定矛盾
//! （ISS-MX4RSHW5-3DE30C）。
//!
//! ## T-FIX-2005356 恢复说明（本文件曾退化成纯源码 grep）
//!
//! 旧判据只读 `app.slint` 的字串、断言尾注文本，从未走输入解析：菜单行即使
//! 写对了字、解析层却把和弦绑到别的动作上，旧判据照样绿。本文件按
//! `tests/ui_shortcut_claims.rs`（T-FIX-2003220）的范式恢复为真实行为判据：
//! 菜单标题尾括号里的和弦经**真实** `InputContext::resolve_logical`
//! （MainCanvas 焦点）解析，落点必须是 `Action::ToggleAutomation`；
//! 裸 `a` 与 `Cmd+A` 作红对照。源码只在模块级 `include_str!` 常量里读一次，
//! 解析与断言都走助手与真实解析层，测试体里不出现读源码字面。
//!
//! ## 判别力（改动 ⇒ 红）
//!
//! | 若改成 | 本判据 |
//! | :--- | :--- |
//! | 菜单尾注改回 `(A)` | ① 红（裸 `A` 解析落 `PassThrough` ≠ `ToggleAutomation`） |
//! | 菜单尾注改成别的和弦（如 `Cmd+Shift+B`） | ① 红（落点不是 `ToggleAutomation`） |
//! | 解析层把 `Cmd/Ctrl+Shift+A` 绑到别的动作 | ① 红（菜单字串未变，落点变了） |
//! | 菜单项的 `activated` 改成别的命令 | ① 红（行内找不到 `toggle-automation`） |
//! | 裸 `a` 被绑上动作 | ② 红（`PassThrough` 断言） |
//! | `Cmd+A` 被改绑到切换自动化泳道 | ② 红（`SelectAllNotes` 断言） |

use yeban_app::input::{Action, Focus, InputContext, LogicalKey, Modifiers, Resolution};

/// `app.slint` 全文（编译期读入；解析走助手，测试体里不出现读源码字面）。
const APP: &str = include_str!("../ui/app.slint");

/// 自动化泳道菜单行：含 `MenuItem` 与 `自动化泳道` 的那一行。
fn menu_line() -> &'static str {
    APP.lines()
        .find(|line| line.contains("MenuItem") && line.contains("自动化泳道"))
        .expect("视图菜单里找不到自动化泳道菜单项")
}

/// 菜单行里的 `@tr("…")` 字面量（macOS 与非 macOS 各一，共两条）。
fn title_literals() -> Vec<&'static str> {
    let line = menu_line();
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find("@tr(\"") {
        let after = &rest[start + 5..];
        match after.find('"') {
            Some(end) => {
                out.push(&after[..end]);
                rest = &after[end + 1..];
            }
            None => break,
        }
    }
    out
}

/// 标题尾括号里的和弦文本，如 `Cmd+Shift+A`。
fn trailing_chord(literal: &str) -> Option<&str> {
    let open = literal.rfind('(')?;
    let close = literal.rfind(')')?;
    if close <= open {
        return None;
    }
    Some(&literal[open + 1..close])
}

/// 把 `Cmd+Shift+A` / `Ctrl+Shift+A` 这类 `+` 式和弦折成逻辑键 + 修饰位
/// （与 `ui_shortcut_claims.rs` 的 `resolve_claim` 同口径：`Cmd` 在 macOS
/// 上就是 `control`，故两平台写法折到同一格）。
fn parse_chord(view: &str) -> Option<(LogicalKey, Modifiers)> {
    let mut mods = Modifiers::none();
    let mut tokens: Vec<&str> = view.split('+').collect();
    let base = tokens.pop()?;
    for token in tokens {
        match token {
            "Ctrl" | "Control" | "Cmd" | "Command" => mods.ctrl = true,
            "Shift" => mods.shift = true,
            "Alt" | "Option" => mods.alt = true,
            _ => return None,
        }
    }
    let logical = match base {
        "Space" => LogicalKey::from_text(" "),
        single if single.chars().count() == 1 => {
            LogicalKey::from_text(&single.to_ascii_lowercase())
        }
        _ => None,
    }?;
    Some((logical, mods))
}

/// 主画布焦点下的真实解析上下文。
fn canvas() -> InputContext {
    let mut ctx = InputContext::new();
    ctx.set_focus(Focus::MainCanvas);
    ctx
}

/// 菜单标题声称的和弦在真实解析层落到哪个动作（`None` = 不落动作 / 不可解析）。
fn claimed_action(chord: &str) -> Option<Action> {
    let (logical, mods) = parse_chord(chord)?;
    match canvas().resolve_logical(logical, mods) {
        Resolution::Action(action) => Some(action),
        _ => None,
    }
}

#[test]
fn automation_menu_claim_resolves_to_toggle_automation() {
    let literals = title_literals();
    assert_eq!(
        literals.len(),
        2,
        "自动化泳道菜单必须同时给出 macOS 与非 macOS 两种标题，实际: {literals:?}"
    );
    assert!(
        menu_line().contains("toggle-automation"),
        "菜单项的 activated 必须是 toggle-automation，实际: {}",
        menu_line()
    );
    for literal in literals {
        let chord = trailing_chord(literal).expect("菜单标题必须以 (和弦) 结尾");
        assert_eq!(
            claimed_action(chord),
            Some(Action::ToggleAutomation),
            "菜单标题声称的和弦 `{chord}` 必须真的落到 ToggleAutomation（标题全文: {literal}）"
        );
    }
}

#[test]
fn bare_a_does_not_toggle_automation() {
    let ctx = canvas();
    let bare = LogicalKey::from_text("a").expect("裸 a 必须能解析为逻辑键");
    assert_eq!(
        ctx.resolve_logical(bare, Modifiers::none()),
        Resolution::PassThrough,
        "裸 a 必须放行（无绑定）：菜单若写 (A) 就是在承诺一个按不出来的键"
    );
    let mut cmd = Modifiers::none();
    cmd.ctrl = true;
    assert_eq!(
        ctx.resolve_logical(bare, cmd),
        Resolution::Action(Action::SelectAllNotes),
        "Cmd+A 是全选音符，不是切换自动化泳道"
    );
}
