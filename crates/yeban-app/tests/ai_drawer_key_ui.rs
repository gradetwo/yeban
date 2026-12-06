//! 判据：`Ctrl+Alt+A` 在**活窗口**上真的开合 AI 抽屉（T-FIX-231 返工，T-FIX-2005039 重做 T-FIX-2004621，基线 8125b7a4）。
//!
//! T-FIX-304 已把 `ai-drawer-open` 接回可见抽屉，但本文件原判据仍只查源码字符串
//! （`> ai-drawer-open:` / `set_ai_drawer_open`），"属性翻、界面没有"这类缺口仍可能全绿。
//! 本判据断言**运行时无障碍树**：抽屉/收起钮是否真的进树、离开树。
//!
//! 1. 初始 `ai-drawer-open` 为假、`ai-drawer` 不在树里；
//! 2. `Ctrl+Alt+A` ⇒ 属性为真、`ai-drawer` 与 `ai-drawer-close-button` 进树；
//! 3. 再按一次 ⇒ 属性回假、抽屉离开树；
//! 4. 打开后按 `Esc` ⇒ 被消费并收起（`U-11` 的 `Action::Cancel` 面板收尾链）；
//! 5. 抽屉已收起后再按 `Esc` ⇒ 不被消费、放行给下一层；
//! 6. 点「收起」按钮（无障碍默认动作 = 鼠标点击同一落点）⇒ 收起。
//!
//! ⚠ 单 `#[test]`：Slint 平台每线程只能装一次。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
// 本判据只用到 `live_surface.rs` 的一部分 ⇒ 其余项在本测试目标里是 dead_code，
// 而 `-D warnings` 会判红（与 `record_key_ui.rs` 同一处理）。
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle;
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::port::Permission;

#[test]
fn ctrl_alt_a_opens_and_closes_the_ai_drawer_in_the_live_window() {
    let project = yeban_model::samples::filled_project();
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::ReadOnly,
            ..LiveWiringOptions::default()
        },
    )
    .expect("活界面 + Tier-1 执行面");
    let window = slint::ComponentHandle::clone_strong(ui.ui());

    // ① 初始：属性假，抽屉不在运行时树里。
    assert!(!window.get_ai_drawer_open(), "初始 ai-drawer-open 必须是假");
    assert!(
        find_by_accessible_id(&window, "ai-drawer").is_none(),
        "默认视图里 AI 抽屉不许在运行时树里"
    );

    // ② Ctrl+Alt+A ⇒ 属性翻转 + 抽屉与收起钮进树。
    assert!(
        window.invoke_key_action("a".into(), false, true, true, false),
        "Ctrl+Alt+A 必须被消费"
    );
    assert!(window.get_ai_drawer_open(), "按键后属性必须为真");
    assert!(
        find_by_accessible_id(&window, "ai-drawer").is_some(),
        "按键后 AI 抽屉必须真的出现在运行时树里"
    );
    assert!(
        find_by_accessible_id(&window, "ai-drawer-close-button").is_some(),
        "抽屉里的「收起」按钮必须在树里"
    );

    // ③ 再按一次 ⇒ 收起并从树里消失。
    assert!(window.invoke_key_action("a".into(), false, true, true, false));
    assert!(!window.get_ai_drawer_open(), "第二次按键必须收起");
    assert!(
        find_by_accessible_id(&window, "ai-drawer").is_none(),
        "收起后抽屉必须离开运行时树"
    );

    // ④ Esc：打开后按 Esc 收起（`Action::Cancel` 的面板收尾链，U-11）。
    assert!(window.invoke_key_action("a".into(), false, true, true, false));
    assert!(window.get_ai_drawer_open());
    assert!(
        window.invoke_key_action("\u{001b}".into(), false, false, false, false),
        "抽屉开着时 Esc 必须被消费"
    );
    assert!(!window.get_ai_drawer_open(), "Esc 必须收起抽屉");
    assert!(find_by_accessible_id(&window, "ai-drawer").is_none());

    // ⑤ 抽屉已收起后再按 Esc：没有面板可收，必须放行给下一层（⛔ 误吞）。
    assert!(
        !window.invoke_key_action("\u{001b}".into(), false, false, false, false),
        "抽屉已收起时第二次 Esc 必须放行，不许被 Action::Cancel 误吞"
    );
    assert!(!window.get_ai_drawer_open(), "放行不得反向打开抽屉");
    assert!(find_by_accessible_id(&window, "ai-drawer").is_none());

    // ⑥ 点「收起」按钮（无障碍默认动作与鼠标点击同一落点）。
    assert!(window.invoke_key_action("a".into(), false, true, true, false));
    let close = find_by_accessible_id(&window, "ai-drawer-close-button")
        .expect("「收起」按钮必须可按无障碍 ID 命中");
    close.invoke_accessible_default_action();
    assert!(!window.get_ai_drawer_open(), "点「收起」必须收起抽屉");
    assert!(find_by_accessible_id(&window, "ai-drawer").is_none());
}
