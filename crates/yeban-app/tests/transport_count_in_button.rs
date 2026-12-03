//! ⭐ **走带栏预备拍按钮的指针入口判据**（T-FIX-2005061，返工重做 T-FIX-2004686 ← T-FIX-557）。
//!
//! ## 前提裁决
//!
//! 原 T-FIX-557 的窗口机制（`count_in_window` + `with_count_in` + 60 Hz 心跳）从未入
//! main，其功能已被后来任务以另一架构重做：多小节 0→1→2→0（T-FIX-754）、可听咔哒
//! （T-FIX-748 的节拍器 override）、可见倒计时（T-FIX-1909）。本判据只钉残余的那一格：
//! 走带栏没有可点击的预备拍按钮。文档曾在两侧自相矛盾（`T-FIX-2004958` 先按"走带栏没有
//! 开关"更正过一次），本票补上按钮后同一提交把文档改成"走带栏有按钮，菜单仍是另一入口"，
//! 两侧重新对齐。
//!
//! 1. 活窗口 ControlTree 里真的有 `transport-count-in-button`，角色 Button；
//! 2. 真指针点它 ⇒ 权威文档 `transport.count_in_bars` 按 0→1→2→0 循环（与菜单/快捷键
//!    同一个 `command-execute("transport-count-in")` 落点），界面镜面 `count-in-bars` 立即跟随；
//! 3. 源码守卫：按钮两条分支都走 `root.cycle-count-in()`，app.slint 把它转发到
//!    `command-execute("transport-count-in")` 并把 `count-in-bars` 下传走带栏，
//!    `elements.rs` 登记该 id 为 Button。
//!
//! ## 有意不钉的
//!
//! - 4/8 档：T-FIX-754 有意把循环钉为 0→1→2→0（`count_in_toggle_cycle.rs`），改 4/8 会撞
//!   后来的产品决定——如管理侧想要，另立任务。
//! - 拍数倒计时文本「预备中 x/y 拍」：尖端改为秒数显示（1909），不回退。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::rc::Rc;

use live::{LiveUi, LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle;
use yeban_app::elements::{ElementKind, ElementRegistry};
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_700_000_000_000;

const BAR: &str = include_str!("../ui/transport_bar.slint");
const APP: &str = include_str!("../ui/app.slint");
const ELEMENTS: &str = include_str!("../src/elements.rs");

/// 装配一台**带权威会话**的活窗口（与 `tests/metronome_button.rs` 同款）。
fn assemble(tag: &str) -> (LiveUi, Rc<UndoPort>, MainWindow) {
    let project = yeban_model::samples::filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(tag, "yeban-app", project.clone(), NOW_MS).expect("打开会话"),
    ));
    let live = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            engine_quanta: 0,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    let window = live.ui().clone_strong();
    (live, port, window)
}

fn live_project(port: &UndoPort) -> yeban_model::YebanProjectV1 {
    port.try_project()
        .expect("端口必须有一份权威工程（没有 ⇒ 前提不成立）")
}

fn bars(port: &UndoPort) -> u8 {
    live_project(port).transport.count_in_bars
}

/// 注入一次 `Cmd/Ctrl+Alt+D`（与 `tests/d_ui_23_count_in_writes_the_document.rs` 同款拼法）。
fn press_count_in(window: &MainWindow) -> bool {
    window.invoke_key_action("d".into(), false, true, true, false)
}

#[test]
fn pointer_click_on_the_count_in_button_cycles_bars() {
    let (mut live, port, window) = assemble("count-in-button-t2005061");

    // 夹具文档预备拍为 2 小节（`yeban_model::samples::filled_project`）。
    assert_eq!(bars(&port), 2, "夹具文档预备拍应为 2 小节");
    assert_eq!(
        window.get_count_in_bars(),
        2,
        "装配镜面应来自文档（2 小节）"
    );

    // 入口前提：ControlTree 必须真的有这颗键。
    let tree = live.tree_snapshot();
    let button = tree
        .find_by_id("transport-count-in-button")
        .unwrap_or_else(|| {
            panic!(
                "新顶栏 ControlTree 必须含 transport-count-in-button；实际 dump: {}",
                tree.dump_json()
            )
        });
    assert_eq!(button.role.as_str(), "button", "树里角色必须是 button");

    // 指针注入顶栏按钮（⛔ 不直接调 Rust 回调），走真命中测试。
    live.click_element("transport-count-in-button", 39.0, 12.0)
        .expect("预备拍按钮必须可按下");
    assert_eq!(bars(&port), 0, "2 小节时点一下必须回到关（0）");
    assert_eq!(window.get_count_in_bars(), 0, "镜面必须立即跟随到 0");

    live.click_element("transport-count-in-button", 39.0, 12.0)
        .expect("预备拍按钮必须可再按下");
    assert_eq!(bars(&port), 1, "关时点一下必须是 1 小节");
    assert_eq!(window.get_count_in_bars(), 1, "镜面必须立即跟随到 1");

    live.click_element("transport-count-in-button", 39.0, 12.0)
        .expect("预备拍按钮必须可第三次按下");
    assert_eq!(bars(&port), 2, "1 小节时点一下必须是 2 小节");
    assert_eq!(window.get_count_in_bars(), 2, "镜面必须立即跟随到 2");

    // 同一落点：快捷键再按一次，必须接着循环（按钮与菜单/快捷键共用
    // `command-execute("transport-count-in")`，⛔ 不是两套 toggle）。
    assert!(press_count_in(&window), "Cmd/Ctrl+Alt+D 必须被消费");
    assert_eq!(bars(&port), 0, "快捷键必须接着循环到关（0）");
    assert_eq!(window.get_count_in_bars(), 0, "镜面必须立即跟随到 0");
}

#[test]
fn count_in_button_wiring_is_single_dispatch() {
    // ① 走带栏：按钮元素存在，两条分支都走 cycle-count-in，文本绑 count-in-bars。
    let start = BAR
        .find("btn_count_in := Rectangle {")
        .expect("transport_bar.slint 必须有 btn_count_in 元素");
    let end = BAR[start..]
        .find("\n                    }\n")
        .map(|i| start + i)
        .expect("btn_count_in 元素闭合");
    let block = &BAR[start..end];
    assert!(
        block.contains("accessible-id: \"transport-count-in-button\""),
        "按钮必须登记语义 id transport-count-in-button: {block}"
    );
    assert!(
        block.contains("root.count-in-bars"),
        "按钮文本必须绑 count-in-bars 镜面: {block}"
    );
    let calls = block.matches("root.cycle-count-in();").count();
    assert!(
        calls >= 2,
        "a11y 与鼠标点击两条分支都必须走 root.cycle-count-in()，实得 {calls} 处"
    );
    assert!(
        BAR.contains("in-out property <int> count-in-bars: 0;"),
        "TransportHeaderBar 必须声明 count-in-bars 属性"
    );
    assert!(
        BAR.contains("callback cycle-count-in();"),
        "TransportHeaderBar 必须声明 cycle-count-in 回调"
    );

    // ② app.slint：档位下传走带栏，回调转发到与菜单/快捷键同一个分派点。
    assert!(
        APP.contains("count-in-bars: root.count-in-bars;"),
        "app.slint 必须把 count-in-bars 下传 TransportHeaderBar"
    );
    assert!(
        APP.contains("cycle-count-in => { root.command-execute(\"transport-count-in\"); }"),
        "app.slint 必须把 cycle-count-in 转发到 command-execute(\"transport-count-in\")"
    );

    // ③ 注册表：该 id 登记为 Button。
    let registry = ElementRegistry::demo();
    let meta = registry
        .get("transport-count-in-button")
        .expect("注册表必须登记 transport-count-in-button");
    assert_eq!(
        meta.kind,
        ElementKind::Button,
        "注册表里这一项必须是 Button"
    );
    assert!(
        ELEMENTS.contains("\"transport-count-in-button\""),
        "elements.rs 源码必须含该 id"
    );
}
