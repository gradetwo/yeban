//! ⭐ **顶栏窄窗分档跟着真实窗口宽走**（Wang 2026-11-17 裁决 F1/F2；落法参考
//! Logic Pro 控制栏：位置与速度恒显、次要读数进溢出区、再窄收辅助入口）。
//!
//! 上一轮的死路（git 历史 95e1c16）：判据接的是 Rust 心跳单向注入的 `window-w`，
//! 实测注入没有到达 `TransportHeaderBar`，紧凑分支全灭。本轮改走与 `compact`
//! 同款的形态：四个布尔在 `MainWindow` 上绑 **Window 自身宽度**（平台给定、
//! 不经布局回授），经属性传进走带栏。本判据只走生产构造入口
//! [`host::build_main_window`]，逐档读回布尔 + 看 ⋯ 溢出钮在控件树里的在场性：
//!
//! | 窗口宽 | overflow | hide-brand | hide-tips | hide-cmd | ⋯ 钮 |
//! | :--- | :--- | :--- | :--- | :--- | :--- |
//! | 1920 | false（< 1880 不成立） | false | false | false | 不在场 |
//! | 1600 | true | false（≥ 1540） | false | false | 在场 |
//! | 1445 | true | false（≥ 1280） | false（≥ 1240） | false（≥ 1200） | 在场 |
//!
//! 同一实例真 resize 扫 1920 → 1600 → 1445 → 1920，两次翻向都测（⛔ 不是
//! 一次性的初值巧合）。⛔ 不证：真 winit 窗口被人类用手拖动（无头 Tier-1 平台；
//! `resize` 与 OS 侧 resize 在 `WindowAdapter` 上是同一条事件）。

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::inspect::tree_from_element_root;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::{LivePort, report_line};
use yeban_ui_test_port::tree::ControlTree;

/// 生产窗口的唯一构造入口（`run_gui` 用的同一条）。
fn build(size: Size) -> LivePort<MainWindow> {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    LivePort::new(size, Permission::ReadOnly, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口")
}

fn runtime_tree(window: &MainWindow) -> ControlTree {
    let json = tree_from_element_root(window, None)
        .expect("运行时控件树")
        .dump_json();
    ControlTree::from_json(&json).expect("JSON 必须能被同一套校验读回")
}

/// T-FIX-2006664：播放标记动作组已移出节拍器按钮，宽档与溢出档都必须有入口。
const MARKER_ACTION_IDS: &[&str] = &[
    "marker-add",
    "marker-jump-prev",
    "marker-jump-next",
    "marker-delete",
    "marker-rename",
    "marker-list-button",
];

fn assert_marker_actions_are_reachable(tree: &ControlTree, label: &str) {
    for id in MARKER_ACTION_IDS {
        assert!(
            tree.contains(id),
            "[T-FIX-2006664 {label}] 标记动作 `{id}` 必须在控件树里（宽档常显、\
             溢出档保留等价入口）"
        );
    }
}

fn node_bounds(tree: &ControlTree, id: &str) -> (i32, i32, u32, u32) {
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("[T-FIX-2006664] 控件树里找不到 `{id}`"));
    let b = node.bounds.expect("运行时节点必须有包围盒");
    (b.x, b.y, b.width, b.height)
}

fn intersects(a: (i32, i32, u32, u32), b: (i32, i32, u32, u32)) -> bool {
    let (ax, ay, aw, ah) = (
        i64::from(a.0),
        i64::from(a.1),
        i64::from(a.2),
        i64::from(a.3),
    );
    let (bx, by, bw, bh) = (
        i64::from(b.0),
        i64::from(b.1),
        i64::from(b.2),
        i64::from(b.3),
    );
    ax < bx + bw && bx < ax + aw && ay < by + bh && by < ay + ah
}

/// T-FIX-2006664 的核心几何判据：标记键不再压住节拍器按钮与音量三键。
fn assert_marker_actions_clear_metronome(tree: &ControlTree, label: &str) {
    let neighbours = [
        "transport-metronome-button",
        "transport-metronome-volume-down",
        "transport-metronome-volume-readout",
        "transport-metronome-volume-up",
    ];
    for marker in MARKER_ACTION_IDS {
        let marker_bounds = node_bounds(tree, marker);
        for neighbour in neighbours {
            if !tree.contains(neighbour) {
                continue; // 溢出档节拍器与其音量按设计离场。
            }
            let neighbour_bounds = node_bounds(tree, neighbour);
            assert!(
                !intersects(marker_bounds, neighbour_bounds),
                "[T-FIX-2006664 {label}] `{marker}` {marker_bounds:?} 不得与 `{neighbour}` \
                 {neighbour_bounds:?} 相交"
            );
        }
    }
}

/// 一次布局后的完整读数：(overflow, hide-brand, hide-tips, hide-cmd, ⋯ 钮在场)。
fn observe(port: &LivePort<MainWindow>, label: &str) -> (bool, bool, bool, bool, bool) {
    port.window().capture().expect("必须能重绘一帧");
    let ui = port.ui();
    let tree = runtime_tree(ui);
    let got = (
        ui.get_transport_overflow(),
        ui.get_transport_hide_brand(),
        ui.get_transport_hide_tips(),
        ui.get_transport_hide_cmd(),
        tree.contains("transport-overflow-button"),
    );
    assert_marker_actions_are_reachable(&tree, label);
    assert_marker_actions_clear_metronome(&tree, label);
    let window = port.window().size();
    report_line(&format!(
        "[F1/F2 {label}] 窗口 {}×{} ⇒ overflow={} hide-brand={} hide-tips={} \
         hide-cmd={} ⋯钮在场={}",
        window.width, window.height, got.0, got.1, got.2, got.3, got.4
    ));
    got
}

fn assert_tier(
    label: &str,
    got: (bool, bool, bool, bool, bool),
    want: (bool, bool, bool, bool, bool),
) {
    assert_eq!(
        got, want,
        "[F1/F2 {label}] 分档读数必须 {want:?}（阈值：overflow < 1880、\
         hide-brand < 1280、hide-tips < 1240、hide-cmd < 1200）"
    );
}

#[test]
fn window_born_at_1920_starts_in_the_wide_tier() {
    // Tier-1 平台每线程只能装一次 ⇒ 一档一个测试函数（与 compact 判据同款）。
    let wide = build(Size::new(1920, 1080));
    assert_tier(
        "出生 1920",
        observe(&wide, "出生 1920"),
        (false, false, false, false, false),
    );
}

#[test]
fn window_born_at_1445_starts_in_the_narrow_tier() {
    let narrow = build(Size::new(1445, 700));
    assert_tier(
        "出生 1445",
        observe(&narrow, "出生 1445"),
        (true, false, false, false, true),
    );
}

#[test]
fn tiers_follow_real_resizes_in_both_directions() {
    let port = build(Size::new(1920, 1080));
    assert_tier(
        "扫档 1920",
        observe(&port, "扫档 1920"),
        (false, false, false, false, false),
    );

    port.window()
        .resize(Size::new(1600, 900))
        .expect("resize 到 1600");
    assert_tier(
        "扫档 1600",
        observe(&port, "扫档 1600"),
        (true, false, false, false, true),
    );

    port.window()
        .resize(Size::new(1445, 700))
        .expect("resize 到 1445");
    assert_tier(
        "扫档 1445",
        observe(&port, "扫档 1445"),
        (true, false, false, false, true),
    );

    port.window()
        .resize(Size::new(1920, 1080))
        .expect("resize 回 1920");
    assert_tier(
        "扫档回 1920",
        observe(&port, "扫档回 1920"),
        (false, false, false, false, false),
    );
}
