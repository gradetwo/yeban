//! T-FIX-2003220：**UI 键文案 ↔ 真实绑定**的静态对账判据。
//!
//! ## 为什么要有这一条
//!
//! 命令面板（`ui/modals.slint` 的 `commands` 表）和菜单（`ui/app.slint` 的
//! `MenuItem { title: "... (X)" }`）是**面向用户承诺键位**的两处文案。它们与
//! `input.rs` 的解析表之间**没有任何自动对账**，于是文案可以随便写一个按不出来
//! 的键 —— 而且这种谎**不报错、不崩溃**，只是按下去什么都不发生：
//!
//! | 修前 | 文案承诺 | 实际 |
//! | :-- | :-- | :-- |
//! | `persona-default` … `persona-cubase` | 裸 `1`/`2`/`3`/`4` 切工作区 | 裸数字是 `SelectTool`（第 6 步 `Character('1'..='5')`）；persona 切换**没有键盘入口** |
//! | `tab-devices` | `Shift+Tab` | `from_text("\u{19}")` 返回 `None` ⇒ 宿主判成"不是可绑定按键"，第 5 步的 `Key::Tab if shift` 臂不可达 |
//! | 菜单「显示 / 隐藏自动化泳道」 | 裸 `A` | 裸 `a` 一格都没有；真实键是 `Cmd/Ctrl+Shift+A` |
//!
//! 本文件的判据把这三类谎**逐条钉死**：UI 里出现的每一个键声明都必须能在
//! 解析器里解析成**该条目应有的那个动作**，或者明确登记为"界面层执行"并给出
//! `app.slint` 里的分支证据。文案写错键 ⇒ 这里红。
//!
//! ## 只读文本，零 Slint 编译
//!
//! 与 `ui_keyboard_menu_consistency.rs` / `ui_display_honesty.rs` 同款：只读
//! `.slint` 文本 + 调 `input` 的纯函数，⛔ 不起窗口、⛔ 不编译 Slint。

#![allow(unused)]

use yeban_app::input::{Action, Focus, InputContext, LogicalKey, Modifiers, Resolution};

const APP: &str = include_str!("../ui/app.slint");
const PALETTE: &str = include_str!("../ui/modals.slint");

// ---------------------------------------------------------------------------
// 解析：从 .slint 文本里取出"键声明"
// ---------------------------------------------------------------------------

/// 滤掉整行注释。注释里解释"为什么改"必然提到旧键位字符串（`(A)` 之类），
/// 不滤掉的话判据会被自己的注释喂饱。
fn code_lines(source: &str) -> Vec<&str> {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect()
}

/// 取 `open` 之后、下一个 `close` 之前的片段。
fn between<'a>(line: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = line.find(open)? + open.len();
    let rest = &line[start..];
    let end = rest.find(close)?;
    Some(&rest[..end])
}

/// 命令面板的一行：`(id, shortcut, title)`。
fn palette_rows(source: &str) -> Vec<(String, String, String)> {
    code_lines(source)
        .into_iter()
        .filter(|line| line.contains("id: \"") && line.contains("shortcut:"))
        .filter_map(|line| {
            let id = between(line, "id: \"", "\"")?.to_owned();
            // T-FIX-2004997 起 `shortcut` 可能是 `Tokens.is-macos ? "Cmd+…" : "Ctrl+…"`；
            // 静态判据取**第一支**（Cmd），由 `resolve_claim` 按 Slint 语义折回 control。
            let shortcut = between(line, "shortcut: \"", "\"")
                .map(str::to_owned)
                .or_else(|| {
                    let i = line.find("shortcut: ")? + "shortcut: ".len();
                    let rest = &line[i..];
                    let q = rest.find('"')?;
                    let inner = &rest[q + 1..];
                    let end = inner.find('"')?;
                    Some(inner[..end].to_owned())
                })
                .unwrap_or_default();
            let title = first_tr_literal(line)
                .or_else(|| between(line, "title: \"", "\"").map(str::to_owned))
                .unwrap_or_default();
            Some((id, shortcut, title))
        })
        .collect()
}

/// 菜单的一行：`(命令 id, 标题, 括号里的键声明)`。
///
/// 只收**真的会派发命令**的 `MenuItem`：菜单里还有纯分隔符与禁用项，它们没有键声明。
fn menu_rows(source: &str) -> Vec<(String, String, String)> {
    code_lines(source)
        .into_iter()
        .filter(|line| line.contains("MenuItem") && line.contains("command-execute(\""))
        .flat_map(|line| {
            let cmd = match between(line, "command-execute(\"", "\"") {
                Some(cmd) => cmd.to_owned(),
                None => return Vec::new(),
            };
            // T-FIX-2004997：标题可能是 `Tokens.is-macos ? @tr("…Cmd…") : @tr("…Ctrl…")`。
            // 两个分支都收成一行，逐支验证键声明；⛔ 只验一支会让另一支的谎漏过去。
            let literals = tr_literals(line);
            let mut rows = Vec::new();
            for title in literals {
                // 括号组必须在**标题末尾**：`(Ctrl+S)` 是键声明，而标题中间的括号
                //（例如"导出工程诊断报告包（不含工程，默认）"）不是。
                let Some(key) = trailing_paren(&title).map(str::to_owned) else {
                    continue;
                };
                rows.push((cmd.clone(), title, key));
            }
            rows
        })
        .collect()
}

/// 一行里的第一个 `@tr("…")` 字面量（兼容平台三元的第一支）。
fn first_tr_literal(line: &str) -> Option<String> {
    tr_literals(line).into_iter().next()
}

/// 一行里的全部 `@tr("…")` 字面量（平台三元两支都要收）。
fn tr_literals(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = line[from..].find("@tr(\"") {
        let start = from + i + "@tr(\"".len();
        let Some(end) = line[start..].find("\")") else {
            break;
        };
        out.push(line[start..start + end].to_owned());
        from = start + end + 2;
    }
    out
}

/// 标题末尾的括号内容（`"… (Ctrl+S)"` → `"Ctrl+S"`）。
fn trailing_paren(title: &str) -> Option<&str> {
    let trimmed = title.trim_end();
    if !trimmed.ends_with(')') {
        return None;
    }
    let open = trimmed.rfind('(')?;
    Some(&trimmed[open + 1..trimmed.len() - 1])
}

/// 这个括号内容是**键声明**还是**英文注释**？
///
/// 两类在文本上长得一样，必须分开 —— 否则 `(Control Room)`、`(Stacked)` 会被
/// 当成键去解析，判据自己先红。判定规则（三条任一即算键声明）：
///
/// 1. 只含一个字符（`X`、`P`、`I`、`A`、`C`、`H`、`T`）；
/// 2. 含 `+`（`Ctrl+Shift+A`、`Shift+Tab`）或含修饰字形（`⇧⌘B`）；
/// 3. 是已知键名（`Space` / `Tab` / `Enter` / `Esc` / `Backspace` / `Delete` / `F1`..`F10`）。
fn is_key_claim(text: &str) -> bool {
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return false;
    }
    if !text.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(c, '+' | '⇧' | '⌘' | '⌥' | '⌃' | '[' | ']' | '=' | '-')
    }) {
        return false;
    }
    if text.chars().count() == 1 {
        return true;
    }
    if text.contains('+') || text.chars().any(|c| matches!(c, '⇧' | '⌘' | '⌥' | '⌃')) {
        return true;
    }
    matches!(
        text,
        "Space" | "Tab" | "Enter" | "Esc" | "Escape" | "Backspace" | "Delete" | "Del"
    ) || is_function_key(text)
}

fn is_function_key(text: &str) -> bool {
    matches!(
        text,
        "F1" | "F2" | "F3" | "F4" | "F5" | "F6" | "F7" | "F8" | "F9" | "F10"
    )
}

// ---------------------------------------------------------------------------
// 键声明 → (逻辑键, 修饰位)：只走**产品里那一条**解析链
// ---------------------------------------------------------------------------

/// 把**界面上写给人看的键名**折成 `(LogicalKey, Modifiers)`。
///
/// ⚠ 这里刻意复用 [`LogicalKey::from_text`]（而不是自己 match 一个键表）：
/// 那是产品里 `Slint event.text → 逻辑键` 的**唯一**解析点。判据若自带一张表，
/// 就只是"我的表对我的表"，测不出真实链路上的断点（T-FIX-2003220 的 `Shift+Tab`
/// 断的正是这一处）。
fn resolve_claim(view: &str) -> Option<(LogicalKey, Modifiers)> {
    let mut mods = Modifiers::none();
    let mut tokens: Vec<String> = Vec::new();

    if view.contains('+') {
        tokens = view.split('+').map(str::to_owned).collect();
    } else {
        // 无 `+` 的写法：修饰键是字形（`⇧⌘B`），其余部分是一个整体（`Space`/`F3`/`X`）。
        let mut base = String::new();
        for ch in view.chars() {
            if matches!(ch, '⇧' | '⌘' | '⌥' | '⌃') {
                tokens.push(ch.to_string());
            } else {
                base.push(ch);
            }
        }
        if !base.is_empty() {
            tokens.push(base);
        }
    }

    let base = tokens.pop()?;
    for token in tokens {
        match token.as_str() {
            "Ctrl" | "Control" | "⌃" => mods.ctrl = true,
            // Slint 的 `modifiers.control` 在 macOS 上就是 Command；平台三元里的
            // `Cmd+…` 提示必须按同一条语义折回 control，才能在静态解析器里核对落点。
            "Cmd" | "Command" | "⌘" => mods.ctrl = true,
            "Shift" | "⇧" => mods.shift = true,
            "Alt" | "Option" | "⌥" => mods.alt = true,
            _ => return None,
        }
    }

    let logical = match base.as_str() {
        "Space" => LogicalKey::from_text(" "),
        "Tab" => LogicalKey::from_text("\t"),
        "Enter" | "Return" => LogicalKey::from_text("\n"),
        "Esc" | "Escape" => LogicalKey::from_text("\u{1b}"),
        "Backspace" => LogicalKey::from_text("\u{8}"),
        "Delete" | "Del" => LogicalKey::from_text("\u{7f}"),
        "F1" => LogicalKey::from_text("\u{f704}"),
        "F2" => LogicalKey::from_text("\u{f705}"),
        "F3" => LogicalKey::from_text("\u{f706}"),
        "F4" => LogicalKey::from_text("\u{f707}"),
        "F5" => LogicalKey::from_text("\u{f708}"),
        "F6" => LogicalKey::from_text("\u{f709}"),
        "F7" => LogicalKey::from_text("\u{f70a}"),
        "F8" => LogicalKey::from_text("\u{f70b}"),
        "F9" => LogicalKey::from_text("\u{f70c}"),
        "F10" => LogicalKey::from_text("\u{f70d}"),
        single if single.chars().count() == 1 => {
            LogicalKey::from_text(&single.to_ascii_lowercase())
        }
        _ => None,
    }?;

    Some((logical, mods))
}

fn canvas() -> InputContext {
    let mut ctx = InputContext::new();
    ctx.set_focus(Focus::MainCanvas);
    ctx
}

fn action_of(view: &str) -> Option<Action> {
    let (logical, mods) = resolve_claim(view)?;
    match canvas().resolve_logical(logical, mods) {
        Resolution::Action(action) => Some(action),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// 意图表：每个 UI 条目**应该**做什么
// ---------------------------------------------------------------------------

/// 一条 UI 键声明的期望落点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Intent {
    /// 真有键，且必须解析出这个动作。
    Action(Action),
    /// 键由**界面层** `app.slint` 的 `key-handler` 执行，解析器不管这个键；
    /// 括号里是必须在 `app.slint` 里找得到的**分支证据**（防止这条豁免变成
    /// 一句空口白话：证据删了，判据就红）。
    UiLayer(&'static str),
    /// 该命令**没有**快捷键 —— `shortcut` 必须是空串，⛔ 不许写一个按不出来的键。
    NoShortcut,
}

fn palette_intent(id: &str) -> Option<Intent> {
    Some(match id {
        // persona 切换只有点击入口（面板行 / 走带栏四个按钮），没有键盘绑定。
        "persona-default" | "persona-ableton" | "persona-logic" | "persona-cubase" => {
            Intent::NoShortcut
        }
        "toggle-hotspots" => Intent::UiLayer("event.text == \"h\""),
        "toggle-tooltips" => Intent::UiLayer("event.text == \"t\""),
        "tab-stacked" => Intent::Action(Action::SelectConsoleTab { index: 3 }),
        "tab-devices" => Intent::Action(Action::SelectConsoleTab { index: 2 }),
        "tab-mixer" => Intent::Action(Action::ToggleMixer),
        "tab-pianoroll" => Intent::Action(Action::ToggleEditor),
        "action-add-track" => Intent::NoShortcut,
        "file-new" => Intent::Action(Action::NewProject),
        "track-add-midi" => Intent::Action(Action::NewTrack),
        _ => return None,
    })
}

fn menu_intent(cmd: &str) -> Option<Intent> {
    Some(match cmd {
        "file-new" => Intent::Action(Action::NewProject),
        "file-save" => Intent::Action(Action::SaveProject),
        "file-save-as" => Intent::Action(Action::SaveProjectAs),
        "undo-step" => Intent::Action(Action::Undo),
        "redo-step" => Intent::Action(Action::Redo),
        "track-add-midi" => Intent::Action(Action::NewTrack),
        "transport-play" => Intent::Action(Action::PlayPause),
        "transport-loop" => Intent::Action(Action::ToggleCycle),
        "tab-mixer" => Intent::Action(Action::ToggleMixer),
        "tab-pianoroll" => Intent::Action(Action::ToggleEditor),
        "tab-stacked" => Intent::Action(Action::SelectConsoleTab { index: 3 }),
        "tab-devices" => Intent::Action(Action::SelectConsoleTab { index: 2 }),
        "toggle-browser" => Intent::Action(Action::ToggleBrowser),
        "toggle-automation" => Intent::Action(Action::ToggleAutomation),
        "toggle-inspector" => Intent::UiLayer("event.text == \"i\""),
        "toggle-tooltips" => Intent::UiLayer("event.text == \"t\""),
        "toggle-hotspots" => Intent::UiLayer("event.text == \"h\""),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// 判据
// ---------------------------------------------------------------------------

/// **判据 ①**：分类器自己先得对 —— 英文注释不许被当成键声明。
///
/// 这条是"判据的判据"：`(Control Room)` / `(Stacked)` 是英文注释，`(A)` 是键。
/// 分类器若把前者当键，判据会拿一堆解析不出来的字符串去报红，红得毫无意义；
/// 若把后者当注释，本单要防的谎就整条漏过去了。
#[test]
fn the_classifier_tells_a_key_claim_from_an_english_gloss() {
    for glide in ["Control Room", "Stacked", "不含工程，默认"] {
        assert!(
            !is_key_claim(glide),
            "`({glide})` 是英文/中文注释，⛔ 不该被当成键声明"
        );
    }
    for key in [
        "A",
        "P",
        "X",
        "I",
        "C",
        "H",
        "T",
        "Space",
        "F3",
        "Ctrl+S",
        "Ctrl+Shift+S",
        "Ctrl+Shift+A",
        "Shift+Tab",
        "⇧⌘B",
    ] {
        assert!(is_key_claim(key), "`({key})` 是键声明，分类器必须认出来");
    }
}

/// **判据 ②**：命令面板的**每一条**都必须在意图表里登记。
///
/// 防的是"加一条新命令顺手编一个键"：没登记就红，逼人先想清楚这条命令到底
/// 有没有键、键落到哪。
#[test]
fn every_palette_command_declares_an_intent() {
    let rows = palette_rows(PALETTE);
    assert!(
        rows.len() >= 11,
        "命令面板应至少有 11 条（实测 {} 条）—— 变少说明解析器漏读了条目",
        rows.len()
    );
    for (id, shortcut, title) in &rows {
        assert!(
            palette_intent(id).is_some(),
            "命令面板条目 `{id}`（{title}）没有登记意图 —— 新增命令必须先在 \
             `palette_intent` 里说清它的键落到哪（有键 / 界面层执行 / 没有键）"
        );
        let _ = shortcut;
    }
}

/// **判据 ③**：命令面板的键声明必须真的解析成**该条目应有的动作**。
///
/// 这就是"文案写错键时失败"那一条：把 `tab-devices` 的 `Shift+Tab` 换成 `1`、
/// 或把 persona 的数字写回去，这里立刻红。
#[test]
fn palette_shortcuts_resolve_to_the_action_the_row_promises() {
    for (id, shortcut, title) in palette_rows(PALETTE) {
        let intent = palette_intent(&id).expect("判据 ② 已保证登记");
        match intent {
            Intent::NoShortcut => assert!(
                shortcut.is_empty(),
                "`{id}`（{title}）没有键盘入口，`shortcut` 必须是空串，\
                 实际写着 `{shortcut}` —— 这是在向用户承诺一个按不出来的键"
            ),
            Intent::UiLayer(evidence) => {
                assert!(
                    !shortcut.is_empty(),
                    "`{id}` 登记为界面层执行，就必须写出键名（现在是空串）"
                );
                assert!(
                    resolve_claim(&shortcut).is_some(),
                    "`{id}` 的 `{shortcut}` 连键名都解析不出来"
                );
                assert!(
                    APP.contains(evidence),
                    "`{id}` 声称键由界面层执行，但 `app.slint` 里找不到分支证据 \
                     `{evidence}` —— 证据没了，这条豁免就是空口白话"
                );
            }
            Intent::Action(expected) => {
                let got = action_of(&shortcut);
                assert_eq!(
                    got,
                    Some(expected),
                    "`{id}`（{title}）写着 `{shortcut}`，但这条键在解析器里落到 \
                     {got:?}，而该命令应当是 {expected:?}"
                );
            }
        }
    }
}

/// **判据 ④**：菜单里每一个键声明都必须解析成**该命令**的动作。
///
/// 修前的三处谎之一就在这里：`显示 / 隐藏自动化泳道 (A)` 的裸 `a` 什么都不做，
/// 而 `toggle-automation` 的真实键是 `Cmd/Ctrl+Shift+A`。
#[test]
fn menu_key_claims_resolve_to_the_command_they_annotate() {
    let rows = menu_rows(APP);
    assert!(
        rows.len() >= 10,
        "菜单里带键声明的条目应至少有 10 条（实测 {} 条）—— 变少说明解析器漏读",
        rows.len()
    );
    for (cmd, title, claim) in rows {
        if !is_key_claim(&claim) {
            continue; // 英文注释，不是键声明
        }
        let intent = menu_intent(&cmd).unwrap_or_else(|| {
            panic!(
                "菜单条目「{title}」声明了键 `({claim})`，但命令 `{cmd}` 没有登记意图 —— \
                 新增菜单键必须在 `menu_intent` 里说清它落到哪个动作"
            )
        });
        match intent {
            Intent::NoShortcut => panic!(
                "菜单条目「{title}」声明了键 `({claim})`，但命令 `{cmd}` 被登记为「没有快捷键」"
            ),
            Intent::UiLayer(evidence) => {
                assert!(
                    APP.contains(evidence),
                    "「{title}」声称 `({claim})` 由界面层执行，但 `app.slint` 里找不到分支证据 \
                     `{evidence}`"
                );
            }
            Intent::Action(expected) => {
                let got = action_of(&claim);
                assert_eq!(
                    got,
                    Some(expected),
                    "菜单条目「{title}」写着 `({claim})`，但这条键在解析器里落到 {got:?}，\
                     而该命令应当是 {expected:?}"
                );
            }
        }
    }
}

/// **判据 ⑤**（本单的核心一条）：`Shift+Tab` 的**真实文本**必须能走到「设备机架」。
///
/// 面板与菜单承诺的是 `Shift+Tab`，但 Slint 对 Shift+Tab 送的 `event.text` 是
/// **Backtab**（`'\u{0019}'`，见 `i-slint-common-1.18.1/key_codes.rs:36`；`app.slint`
/// 的 `tab-back` 判的就是它）。修前 `from_text('\u{19}')` 返回 `None`，宿主直接
/// 判成"不是可绑定按键"⇒ 第 5 步那条 `Key::Tab if shift` 臂永远打不到。
///
/// 所以这条判据**不从 `Shift+Tab` 这个名字出发**，而是从平台真正送来的那个字符
/// 出发 —— 名字对自己对得上不算数。
#[test]
fn the_shift_tab_claims_are_reachable_from_the_backtab_text() {
    // ① 平台文本 → 逻辑键：Backtab 必须被认成 Tab。
    let backtab = LogicalKey::from_text("\u{19}");
    assert_eq!(
        backtab,
        LogicalKey::from_text("\t"),
        "Backtab（`\\u{{0019}}`）必须和 Tab 折到同一个逻辑键，否则 Shift+Tab 断在入口"
    );
    // ② 逻辑键 + Shift 位 → 设备机架页签。
    let resolved = canvas().resolve_logical(backtab.expect("Backtab 可绑定"), Modifiers::shift());
    assert_eq!(
        resolved,
        Resolution::Action(Action::SelectConsoleTab { index: 2 }),
        "Backtab + Shift 必须落到「设备机架」（`SelectConsoleTab{{2}}`）"
    );
    // ③ 面板与菜单确实在承诺这个键（双向锚：承诺没了，这条判据也该被人重看）。
    assert!(
        palette_rows(PALETTE)
            .iter()
            .any(|(id, shortcut, _)| id == "tab-devices" && shortcut == "Shift+Tab"),
        "命令面板 `tab-devices` 应继续承诺 `Shift+Tab`"
    );
}

/// **判据 ⑥**：`persona` 四条一律不许带数字键位文案。
///
/// 单独再钉一遍（判据 ③ 已经从动作侧覆盖）：因为这四条的谎最容易被"顺手补个
/// 数字"复活 —— persona 切换是 `Theme.persona` + 四个面板可见位的组合，
/// 而裸数字在解析器里是 `SelectTool`，两者不是一回事。
#[test]
fn persona_rows_never_claim_a_bare_digit() {
    let rows = palette_rows(PALETTE);
    let persona: Vec<_> = rows
        .iter()
        .filter(|(id, ..)| id.starts_with("persona-"))
        .collect();
    assert_eq!(
        persona.len(),
        4,
        "persona 应恰好四条（实测 {} 条）",
        persona.len()
    );
    for (id, shortcut, title) in persona {
        assert!(
            !shortcut.chars().any(|c| c.is_ascii_digit()),
            "`{id}`（{title}）又写回了数字 `{shortcut}` —— 裸数字是选择工具，不是切工作区"
        );
        assert!(
            shortcut.is_empty(),
            "`{id}` 当前没有任何键盘入口，`shortcut` 应为空串（现在是 `{shortcut}`）"
        );
    }
}
