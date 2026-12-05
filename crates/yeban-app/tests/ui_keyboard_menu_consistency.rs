//! 键盘 / 菜单 / 键位表一致性的源码层看守（控件逐一体检 @ `3ff6914`）。
//!
//! 那份报告 §2 的核心发现是"测试打 `input.rs` 的解析表，真实窗口里
//! Slint 的 `key-handler` 会在解析之后再插一脚"：F7/F8 一律打开最大化
//! 钢琴卷帘、`[D]`/`[F4]` 提示承诺了不存在的绑定、`--print-shortcuts`
//! 漏掉一半实际生效的单键、菜单缺「另存为」且命名不统一。
//!
//! 本文件把这些修复**钉在源码层**（与 `ui_display_honesty` 同款：只读
//! `.slint` / `.rs` 文本，⛔ 不编译 Slint）。任一处被静默改回去对应判据
//! 立即变红。`cli_contract` 的一批占位判据依赖 `app.slint` /
//! `host.rs` 里的两条契约声明，判据 ⑧ 顺手钉住别被删。

#![allow(unused)]

const APP: &str = include_str!("../ui/app.slint");
const HOST: &str = include_str!("../src/host.rs");
const CLI: &str = include_str!("../src/cli.rs");
const INPUT: &str = include_str!("../src/input.rs");
const HELP: &str = include_str!("../src/help.rs");
const LOWER_DOCK: &str = include_str!("../ui/lower_dock.slint");
const TRANSPORT_BAR: &str = include_str!("../ui/transport_bar.slint");

/// 滤掉整行注释后剩下的源码行（注释里解释"为什么改"必然提到旧标识符）。
fn code_lines(source: &str) -> String {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// **判据 ①**：F3/F7/F8/F9 按文档直达四个控制台页签（控件体检 §2.2）。
#[test]
fn f7_f8_f9_open_the_three_documented_console_tabs() {
    let s = code_lines(APP);
    assert!(
        !s.contains("if (event.text == Key.F7 || event.text == Key.F8)"),
        "F7/F8 不应再被合并成「一律打开最大化钢琴卷帘」的一个分支"
    );
    assert!(s.contains("if (event.text == Key.F7)"));
    assert!(s.contains("if (event.text == Key.F8)"));
    assert!(s.contains("if (event.text == Key.F9)"));
    assert!(s.contains("apply-dock-tab(\"pianoroll\")"));
    assert!(s.contains("apply-dock-tab(\"mixer\")"));
    assert!(s.contains("apply-dock-tab(\"devices\")"));
    // T-FIX-377：F3 也是页签直达（第四格「设备堆叠」），不再是混音控制台最大化。
    assert!(s.contains("if (event.text == Key.F3)"));
    assert!(s.contains("apply-dock-tab(\"stacked\")"));
    let f3_start = s.find("if (event.text == Key.F3)").expect("F3 臂必须存在");
    let f3_end = s[f3_start..]
        .find("if (event.text == Key.F7)")
        .map(|offset| f3_start + offset)
        .expect("F3 臂之后必须有 F7 臂");
    let f3_arm = &s[f3_start..f3_end];
    assert!(
        f3_arm.contains("apply-dock-tab(\"stacked\")"),
        "F3 臂必须直达「设备堆叠」页签"
    );
    assert!(
        !f3_arm.contains("console-maximize-toggle"),
        "F3 臂不得再碰控制台最大化（那是旧臂的行为；最大化走 Ctrl+Alt+M 与最大化按钮）"
    );
}

/// **判据 ②**：页签 tooltip 承诺的 `[D]` / `[F4]` 真的有绑定（控件体检 §2.3）。
#[test]
fn d_and_f4_tooltips_have_real_bindings() {
    let app = code_lines(APP);
    assert!(app.contains("Key.F4"), "F4 必须绑定监听控制室");
    assert!(
        app.contains("event.text == \"d\" || event.text == \"D\""),
        "裸 d 必须绑定设备机架页签"
    );
    assert!(LOWER_DOCK.contains("[D]"), "[D] 提示仍在（绑定已兑现）");
    assert!(
        TRANSPORT_BAR.contains("[F4]"),
        "[F4] 提示仍在（绑定已兑现）"
    );
}

/// **判据 ③**：「另存为」从菜单到宿主都有落点（控件体检 §3 / §7）。
#[test]
fn save_as_is_wired_from_menu_to_host() {
    assert!(code_lines(APP).contains("root.command-execute(\"file-save-as\")"));
    assert!(
        code_lines(HOST).contains("\"file-save-as\" => ui.invoke_save_project_as(),"),
        "dispatch_aether_command 必须有 file-save-as 落点，否则菜单是死项"
    );
}

/// **判据 ④**：菜单文案用跨平台 `Cmd/Ctrl+` 规范写法，不再写死单平台
/// `Ctrl+` / `⇧⌘`（Issue `ISS-MX3D09KO-D138B5`）。
#[test]
fn menu_labels_use_cross_platform_prefix() {
    let app = code_lines(APP);
    for line in app.lines().filter(|l| l.contains("MenuItem")) {
        let platform_fold =
            line.contains("Tokens.is-macos") && line.contains("Cmd+") && line.contains("Ctrl+");
        assert!(
            (!line.contains("(Ctrl+") || platform_fold) && !line.contains("⇧⌘"),
            "菜单项仍写死单平台快捷键（既不是 `Cmd/Ctrl+`，也不是 Cmd/Ctrl 平台折叠）：{line}"
        );
    }
    assert!(
        app.contains("保存工程 (Cmd/Ctrl+S)"),
        "菜单必须保留跨平台规范写法 `Cmd/Ctrl+`"
    );
}

/// **判据 ④b**：走带菜单的「节拍器开关」显示已实现的 `Cmd/Ctrl+Alt+N` 提示。
///
/// 同位「预备拍开关」早已带提示；策略表、解析器、帮助速查三处也都已有
/// `Cmd/Ctrl+Alt+N`。菜单文案使用跨平台 `Cmd/Ctrl+` 规范写法（与判据 ④ 同口径），
/// 不再回退成无提示的裸标题。
#[test]
fn metronome_menu_shows_its_ctrl_alt_n_hint() {
    let app = code_lines(APP);
    let line = app
        .lines()
        .find(|line| line.contains("节拍器开关"))
        .expect("走带菜单必须有「节拍器开关」");
    assert!(
        line.contains("@tr(\"节拍器开关 (Cmd/Ctrl+Alt+N)\")"),
        "节拍器菜单项必须显示 Cmd/Ctrl+Alt+N：{line}"
    );
    assert!(
        CLI.contains("Cmd/Ctrl+Alt+N → 节拍器开关"),
        "策略表必须仍登记 Cmd/Ctrl+Alt+N"
    );
    assert!(
        INPUT.contains(
            "(Key::Character('n'), false, true) => Resolution::Action(Action::ToggleMetronome)"
        ),
        "解析器必须仍把 Cmd/Ctrl+Alt+N 解析成 ToggleMetronome"
    );
    assert!(
        HELP.contains("crate::cli::shortcut_rows()"),
        "帮助速查必须仍从策略表现算，不能另手抄一份键位表"
    );
}

/// **判据 ⑤**：`--print-shortcuts` 如实列出界面直达键（控件体检 §2.4）。
#[test]
fn printed_shortcuts_list_the_ui_direct_keys() {
    // ⭐ T-FIX-2003219：`--print-shortcuts` 的界面直达键段不再是 `cli.rs` 里的手写
    // 字符串 —— 它现在由 `UI_SHORTCUTS` 逐行渲染；这里改成对**渲染产物**
    // `shortcut_lines()` 断言（与 `onboarding_help` 同款：行数对账，不靠源码文本）。
    // 判据 ⑤ 同样在 `tests/ui_unfixed_list_regression.rs` 里覆盖了
    // "主表与界面直达键段不重复"，两处判据互相独立。
    use yeban_app::cli::shortcut_lines;
    let lines = shortcut_lines();
    // 「界面直达键」段存在、且六格全在。
    assert!(
        lines.iter().any(|l| l.contains("界面直达键")),
        "--print-shortcuts 必须仍有「界面直达键」段"
    );
    for key in ["I", "H", "Q", "T", "D", "F4"] {
        assert!(
            lines
                .iter()
                .any(|l| l.contains(&format!("{key} →")) || l.contains(&format!("{key}  "))),
            "--print-shortcuts 的界面直达键段漏了 {key}"
        );
    }
    // F3 / F7 / F8 / F9 / Escape 是解析表已登记的键 —— 它们**不在**界面直达键段。
    // （⭐ ADR-0074 R1 之后，X/E/P/C/Tab/Ctrl+T/Ctrl+Alt+M 同理，由解析表唯一执行。）
    for key in ["F3", "F7 / F8 / F9", "Escape"] {
        assert!(
            !lines.iter().any(|l| l.contains(&format!("#   {key}"))),
            "解析表已登记的 {key} 不应再在「界面直达键」段单列"
        );
    }
    // T-FIX-377：F3 那一行不再是旧臂的「混音控制台最大化 / 还原」。
    assert!(
        !lines.iter().any(|l| l.contains("混音控制台最大化")),
        "--print-shortcuts 不应再把 F3 说成混音控制台最大化"
    );
}

/// **判据 ⑥**：同一块面板命名统一（报告 §5.12）。
#[test]
fn device_rack_menu_naming_is_consistent() {
    let s = code_lines(APP);
    assert!(!s.contains("DSP 效果器机架"));
    assert!(!s.contains("打开底部 设备机架 (DSP)"));
    // T-FIX-2005498 A-07：视图菜单「设备机架」补了 (D / F9) 键位提示，标题随之改名；
    // 命名统一的本意（不用「DSP 效果器机架」）不变。
    assert!(s.contains("title: @tr(\"设备机架 (D / F9)\")")); // i18n 后源码表示为 @tr 形式（line/ui-i18n）
}

/// **判据 ⑦**：`on_trigger_shortcut` 不再与界面分支重复处理功能键。
#[test]
fn trigger_shortcut_no_longer_duplicates_function_key_handling() {
    let h = code_lines(HOST);
    assert!(
        !h.contains("text == \"F3\" || text == \"F7\" || text == \"F8\""),
        "F3/F7/F8 的重复 maximize-toggle 会让界面分支两次取反相互抵消"
    );
}

/// **判据 ⑧**：新 UI 契约面声明仍在（`cli_contract` 的占位判据依赖）。
#[test]
fn aether_contract_declarations_are_preserved() {
    assert!(APP.contains("callback accept-ai-proposal("));
    assert!(HOST.contains("on_accept_ai_proposal"));
}

/// T-FIX-2003161：自动化泳道菜单与 `Action::ToggleAutomation` 文档必须对齐真实绑定。
#[test]
fn automation_lane_menu_and_action_doc_match_the_real_binding() {
    assert!(
        APP.contains("Tokens.is-macos ? @tr(\"显示 / 隐藏自动化泳道 (Cmd+Shift+A)\") : @tr(\"显示 / 隐藏自动化泳道 (Ctrl+Shift+A)\")"),
        "自动化泳道菜单必须按平台显示真实快捷键"
    );
    assert!(
        !APP.contains("显示 / 隐藏自动化泳道 (A)"),
        "菜单不得再承诺不存在的裸 A"
    );
    assert!(
        INPUT.contains(
            "(Key::Character('a'), true, false) => Resolution::Action(Action::ToggleAutomation)"
        ),
        "真实绑定必须是 command+A"
    );
    assert!(
        INPUT.contains("/// `Cmd/Ctrl+Shift+A`: 展开/收起自动化泳道显示"),
        "Action 文档必须写真实快捷键"
    );
    assert!(
        !INPUT.contains("/// `A`: 展开/收起自动化泳道显示"),
        "Action 文档不得再写裸 A"
    );
}
