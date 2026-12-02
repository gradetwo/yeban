//! **印出来的和弦必须真的做文案说的那件事** —— `D-UI-26` 五处产品缺陷的现状判据。
//!
//! 原交付 `sub-wb-win-189-1a20e786bb2` 的补丁在当前 main 上已贴不上；核查后确认
//! 五处缺陷的**行为**均已由上游以不同改法落地（`OpenCommandPalette`、`Shift+Tab`、
//! `Alt+S`、菜单去掉 `(Tab)`、新增轨道行改印真键），因此本单不再重放旧补丁，
//! 而是把现状钉成可回归的判据：任何一处文案或键表被改回"承诺了却按不动"，本文件立刻变红。
//!
//! | # | 印出来的位置 | 现状 | 本文件钉住的那一格 |
//! | :-- | :--- | :--- | :--- |
//! | 1 | 命令面板 `Ctrl+K` | `Action::OpenCommandPalette` 已接线 | `Cmd/Ctrl+K` ⇒ `OpenCommandPalette`；文本框里仍放行 |
//! | 2 | 命令项"新增轨道" | 文案 = 真绑的 `Ctrl+Shift+N` | 文案里的和弦按下去必须解出 `NewTrack`；`Ctrl+T` 仍是切分 |
//! | 3 | 命令项"设备机架" `Shift+Tab` | 第 5 步已接 | `Shift+Tab` ⇒ `SelectConsoleTab { index: 2 }`；裸 `Tab` 的画布限定语义不动 |
//! | 4 | 下层叠放提示 `Alt+S` | 第 4 步已接 | `Alt+S` ⇒ `SelectConsoleTab { index: 3 }` |
//! | 5 | 菜单"显隐 Clip 激发矩阵 (Tab)" | `(Tab)` 已删 | 菜单不再印 `(Tab)`；`Tab` 剩下的承诺带焦点限定语 |
//!
//! ## 不装配 Slint 平台
//!
//! 纯逻辑判据 ＋ 纯源码扫描，⛔ 活窗口、⛔ 像素 ⇒ 可在无声卡 / 无显示器的 CI 上跑。

use yeban_app::input::{Action, Focus, InputContext, LogicalKey, Modifiers, Resolution};

/// 画布焦点的输入上下文（`Tab` 唯一生效的焦点）。
fn canvas() -> InputContext {
    let mut context = InputContext::new();
    context.set_focus(Focus::MainCanvas);
    context
}

/// 文本框焦点的输入上下文（策略表第 2 步整体放行）。
fn text_field() -> InputContext {
    let mut context = InputContext::new();
    context.set_focus(Focus::TextInput);
    context
}

/// 读一份 `ui/*.slint` 源（与判据同目录的 crate 根）。
fn ui_source(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("ui")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("读 ui/{name} 失败：{error}"))
}

/// 从命令面板的一行里取出 `shortcut: "..."` 的字面。
fn shortcut_of(line: &str) -> &str {
    let marker = "shortcut: \"";
    let start = line
        .find(marker)
        .unwrap_or_else(|| panic!("行里没有 shortcut 字段：{line}"))
        + marker.len();
    let rest = &line[start..];
    let end = rest
        .find('"')
        .unwrap_or_else(|| panic!("shortcut 没有闭合引号：{line}"));
    &rest[..end]
}

/// 把界面上的 `Ctrl+Shift+N` 这类写法还原成解析表入口。
fn chord(chord_text: &str) -> (LogicalKey, Modifiers) {
    let mut modifiers = Modifiers::none();
    let mut key = None;
    for part in chord_text.split('+') {
        match part {
            "Ctrl" => modifiers.ctrl = true,
            "Cmd" | "Meta" => modifiers.meta = true,
            "Shift" => modifiers.shift = true,
            "Alt" | "Option" => modifiers.alt = true,
            other => {
                let mut chars = other.chars();
                let first = chars
                    .next()
                    .unwrap_or_else(|| panic!("空键名：{chord_text}"));
                assert!(
                    chars.next().is_none(),
                    "只支持单字符键，收到 `{other}`（整串 {chord_text}）"
                );
                key = Some(LogicalKey::Character(first.to_ascii_lowercase()));
            }
        }
    }
    (
        key.unwrap_or_else(|| panic!("没有按键部分：{chord_text}")),
        modifiers,
    )
}

/// **缺陷 1**：`Ctrl+K` 三个界面位置印着它 ⇒ 它必须真的打开命令面板。
///
/// `Cmd` 与 `Ctrl` 两条腿都验（macOS 上 `Cmd` 映射到 `control`，只验一条会漏半个平台）。
#[test]
fn ctrl_k_opens_the_command_palette_it_prints() {
    for modifiers in [Modifiers::ctrl(), Modifiers::meta()] {
        assert_eq!(
            canvas().resolve_logical(LogicalKey::Character('k'), modifiers),
            Resolution::Action(Action::OpenCommandPalette),
            "界面印着 Ctrl+K 打开命令面板 ⇒ 键表必须解出 OpenCommandPalette"
        );
    }
    assert_eq!(
        text_field().resolve_logical(LogicalKey::Character('k'), Modifiers::ctrl()),
        Resolution::PassThrough,
        "文本框焦点下 Ctrl+K 必须放行（ADR-0068 未决口径）"
    );
}

/// **缺陷 2**：命令面板"新增轨道"那行印的必须是**真绑的那把**。
///
/// 不硬编码某一把和弦：从 `modals.slint` 读出文案，再按文案按键，要求解出 `NewTrack`。
/// ⇒ 改文案不改键、或改键不改文案，都会红。
#[test]
fn the_add_track_row_prints_the_chord_that_actually_adds_a_track() {
    let modals = ui_source("modals.slint");
    let row = modals
        .lines()
        .find(|line| line.contains(r#"id: "action-add-track""#))
        .expect("modals.slint 里必须有 action-add-track 这一行");
    let printed = shortcut_of(row);
    assert_ne!(
        printed, "Ctrl+T",
        "Ctrl+T 是切分（Logic 口径），⛔ 不能印在新增轨道行"
    );
    let (key, modifiers) = chord(printed);
    assert_eq!(
        canvas().resolve_logical(key, modifiers),
        Resolution::Action(Action::NewTrack),
        "新增轨道行印着 `{printed}`，但这一格解不出 NewTrack"
    );
    // 两侧邻居不动：Ctrl+N 是新建工程、Ctrl+T 仍是切分。
    assert_eq!(
        canvas().resolve_logical(LogicalKey::Character('n'), Modifiers::ctrl()),
        Resolution::Action(Action::NewProject),
        "Cmd/Ctrl+N 已被新建空白工程占用 ⇒ 新增轨道不能印 Ctrl+N"
    );
    assert_eq!(
        canvas().resolve_logical(LogicalKey::Character('t'), Modifiers::ctrl()),
        Resolution::Action(Action::SplitAtPlayhead),
        "Ctrl+T 仍是 Logic 口径的切分"
    );
}

/// **缺陷 3**：`Shift+Tab` 必须真的切到"设备机架"那一格。
#[test]
fn shift_tab_selects_the_devices_console_tab() {
    assert_eq!(
        canvas().resolve_logical(LogicalKey::Tab, Modifiers::shift()),
        Resolution::Action(Action::SelectConsoleTab { index: 2 }),
        "面板文案「切换底栏：设备机架 (Devices) [Shift+Tab]」⇒ 必须解出下标 2"
    );
    assert_eq!(
        canvas().resolve_logical(LogicalKey::Tab, Modifiers::none()),
        Resolution::Action(Action::ToggleView),
        "裸 Tab 仍是画布焦点的视图切换"
    );
    let mut other = InputContext::new();
    other.set_focus(Focus::Other);
    assert_eq!(
        other.resolve_logical(LogicalKey::Tab, Modifiers::none()),
        Resolution::PassThrough,
        "非画布焦点（Other）下裸 Tab 仍交给焦点系统"
    );
}

/// **缺陷 4**：`Alt+S` 必须真的切到"设备堆叠"（`app.slint` 的 `console-tab = 3`）。
#[test]
fn alt_s_selects_the_stacked_dock_tab() {
    assert_eq!(
        canvas().resolve_logical(LogicalKey::Character('s'), Modifiers::alt()),
        Resolution::Action(Action::SelectConsoleTab { index: 3 }),
        "提示气泡印着 [Alt+S] ⇒ 必须解出设备堆叠那一格（console-tab = 3）"
    );
    assert_eq!(
        canvas().resolve_logical(LogicalKey::Character('1'), Modifiers::alt()),
        Resolution::Action(Action::ShowView(yeban_app::input::View::Session)),
        "Alt+1 仍是既有视图切换"
    );
}

/// **缺陷 5**：菜单项⛔ 再承诺一个 `Tab` 做不到的动作。
#[test]
fn the_clip_matrix_menu_item_stops_promising_the_tab_key() {
    let app = ui_source("app.slint");
    assert!(
        app.contains(r#"root.command-execute("toggle-clip-matrix")"#),
        "菜单项本身必须还在（它做的事是真的）"
    );
    assert!(
        !app.contains("显隐 Clip 激发矩阵 (Tab)"),
        "菜单文案⛔ 再印 (Tab)：Tab 只在画布焦点切视图，不做 Clip 矩阵开关"
    );
    let transport = ui_source("transport.slint");
    assert!(
        transport.contains("切换 Session / Arrangement (Tab, 仅画布聚焦时)"),
        "带 Tab 的那一处承诺必须写明限定语"
    );
}
