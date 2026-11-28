//! T-FIX-916：宏面板（`ui/dialogs/macro_panel.slint`）的两种关闭路径都是**真动作**。
//!
//! 报告的缺陷（ISS-MWYOU13D-FF8A0B / dou-win-134）：选中 MIDI 轨打开右侧
//! 「宏 (0) · 轨 MIDI1 · 设备链」面板后，× 与 Esc 都关不掉，面板持续遮挡排列区。
//!
//! ## 两条收尾路径（缺一不可，且必须走生产入口）
//!
//! | 判据 | 入口 | 断言 |
//! | :--- | :--- | :--- |
//! | ① × 真实指针 | 控件树 `macro-panel-close-button` 几何中心 pointer down/up | `macro-panel-open` 翻 false |
//! | ② × 无障碍默认动作 | `find_by_accessible_id(...).invoke_accessible_default_action()` | 同上（与鼠标同一落点） |
//! | ③ Esc（键盘路径） | `invoke_key_action` → `host::wire_keys` → `Action::Cancel` | 消费 + 面板翻 false |
//! | ④ Esc 一次只关面板 | 同 ③ | 工程逐位不变、`commit_count` 不变、其它面板标志不被顺带清 |
//!
//! ⚠ ③ 走的是 `invoke_key_action`（`wire_keys` 的生产实现，`Action::Cancel` 链），
//! 不是 `.slint` 源码字符串 contains。④ 的"不改工程/不进撤销栈"用 `UndoPort`
//! 权威读数断言，不靠注释。
//!
//! ## 负向对照
//!
//! 把 `host.rs` 的 `Action::Cancel` 里 `if ui.get_macro_panel_open() { ... }` 臂删掉 ⇒
//! ③④ 当场红（`consumed=false`、`macro-panel-open` 仍 true）；把 `app.slint` 里
//! `macro_panel.slint` 的 `close` 回调断开 ⇒ ①② 红。两条都已实测，见回执。
//!
//! ## 平台约束
//!
//! `slint::platform::set_platform` 是线程局部的、每线程一次 ⇒ 每个 `#[test]` 各自装配
//! 一个活窗口（与 `clip_drag_group_preview.rs` 同款，已验证多测试可并行）。

#![allow(unused)]
#[allow(dead_code)]
#[path = "../src/live_surface.rs"]
mod live;

use live::{LiveControlPlane, build_live_ui};
use serde_json::json;
use slint::ComponentHandle;
use std::rc::Rc;
use yeban_app::host;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_mcp::live::request_line;
use yeban_ui_mcp::methods::{
    METHOD_DISPATCH_POINTER_DOWN, METHOD_DISPATCH_POINTER_UP, METHOD_NODE,
};
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_700_000_000_000;
const ESC: &str = "\u{1b}";

struct Rig {
    window: yeban_app::ui::MainWindow,
    undo: Rc<UndoPort>,
    plane: LiveControlPlane,
}

fn rig() -> Rig {
    let project = yeban_model::samples::filled_project();
    let ui = build_live_ui(&project, Permission::Interactive).expect("活窗口 + Tier-1 执行面");
    let window = ComponentHandle::clone_strong(ui.ui());
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<macro-close>", "yeban-app", project, NOW_MS).expect("撤销会话"),
    ));
    let plane = ui.into_control_plane(Permission::Interactive);
    Rig {
        window,
        undo,
        plane,
    }
}

fn open(r: &Rig) {
    r.window.set_macro_panel_open(true);
    assert!(r.window.get_macro_panel_open(), "前置：宏面板必须已打开");
}

fn close_button_bounds(plane: &mut LiveControlPlane, seq: i64) -> (f64, f64, f64, f64) {
    let n = plane.plane().try_line(&request_line(
        seq,
        METHOD_NODE,
        Some(json!({ "elementId": "macro-panel-close-button" })),
    ));
    assert!(!n.is_error(), "× 按钮必须在运行时控件树里: {n:?}");
    let b = n.result.expect("result")["node"]["bounds"].clone();
    (
        b["x"].as_f64().expect("x"),
        b["y"].as_f64().expect("y"),
        b["width"].as_f64().expect("w"),
        b["height"].as_f64().expect("h"),
    )
}

/// ① 真实指针点 × 的几何中心（不是直接 invoke close）——证明命中路径通。
#[test]
fn a_real_pointer_click_on_the_x_button_closes_the_macro_panel() {
    let mut r = rig();
    open(&r);
    // 几何必须真实存在：报告怀疑是遮挡/坐标导致点不中，这里钉住可命中的包围盒。
    let (x, y, w, h) = close_button_bounds(&mut r.plane, 1);
    assert!(
        w > 0.0 && h > 0.0,
        "× 按钮包围盒必须非零: ({x},{y},{w},{h})"
    );
    let ox = w / 2.0;
    let oy = h / 2.0;
    let down = r.plane.plane().try_line(&request_line(
        2,
        METHOD_DISPATCH_POINTER_DOWN,
        Some(json!({
            "elementId": "macro-panel-close-button",
            "xOffset": ox, "yOffset": oy, "button": "left"
        })),
    ));
    assert!(!down.is_error(), "× 按下必须落到真实窗口: {down:?}");
    let up = r.plane.plane().try_line(&request_line(
        3,
        METHOD_DISPATCH_POINTER_UP,
        Some(json!({ "button": "left" })),
    ));
    assert!(!up.is_error(), "× 松手必须落到真实窗口: {up:?}");
    assert!(
        !r.window.get_macro_panel_open(),
        "真实指针点 × 必须关掉宏面板"
    );
}

/// ② 屏读器默认动作与鼠标点 × 是同一落点。
#[test]
fn the_accessible_default_action_on_x_also_closes_the_macro_panel() {
    let r = rig();
    open(&r);
    find_by_accessible_id(&r.window, "macro-panel-close-button")
        .expect("× 按钮必须在运行时无障碍树里")
        .invoke_accessible_default_action();
    assert!(
        !r.window.get_macro_panel_open(),
        "× 的无障碍默认动作必须关掉宏面板（与指针同一落点）"
    );
}

/// ③+④ Esc（生产 wire_keys 路径）：消费 + 关闭 + 一次只关面板（工程/撤销栈不动）。
#[test]
fn escape_closes_only_the_macro_panel_without_touching_project_or_undo() {
    let r = rig();
    open(&r);
    let project_before = r.undo.project();
    let commits_before = r.undo.display().commit_count;
    // 另开一个无关面板标志：断言它不被这次 Esc 顺带清掉（"一次只关最上层"）。
    r.window.set_show_cmd_palette(true);
    assert!(r.window.get_show_cmd_palette(), "前置：命令面板标志已置位");

    let consumed = r
        .window
        .invoke_key_action(ESC.into(), false, false, false, false);
    assert!(consumed, "宏面板开着时 Esc 必须被消费（面板收尾不冒泡）");
    assert!(
        !r.window.get_macro_panel_open(),
        "Esc 必须关掉宏面板（Action::Cancel 面板臂）"
    );
    // 一次 Esc 只关最上层：命令面板标志不被这次关闭顺带清掉。
    assert!(
        r.window.get_show_cmd_palette(),
        "一次 Esc 只关宏面板，不得顺带清掉命令面板"
    );
    // 纯视图态：工程逐位不变、不进撤销栈。
    assert_eq!(r.undo.project(), project_before, "关宏面板不得改工程");
    assert_eq!(
        r.undo.display().commit_count,
        commits_before,
        "关宏面板不得进撤销栈"
    );
    // 关掉之后如实放行（与接线前逐位相同）。
    assert!(
        !r.window
            .invoke_key_action(ESC.into(), false, false, false, false),
        "没有面板可收尾时 Esc 如实放行"
    );
}

/// ⑤ 平台按键路径（`WindowEvent::KeyPressed` → `.slint` 的 `key-handler`）。
///
/// Windows 实机（ISS-MWYOU13D-FF8A0B）按的是**真键盘** ⇒ 走 `key-handler` 的
/// `Key.Escape` 分支（app.slint），不是 `invoke_key_action`。这里用 `LivePort.window().key_press`
/// 注入真平台事件，钉住 app.slint 那一臂（与 ③ 的 host.rs 臂并列，缺一不可）。
#[test]
fn a_real_platform_escape_key_closes_the_macro_panel() {
    use yeban_app::bridge::ViewState;
    use yeban_app::scene::DemoScene;
    use yeban_ui_test_port::UiTestPort as _;
    use yeban_ui_test_port::render::LivePort;

    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(
        yeban_ui_test_port::Size::new(1280, 800),
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("真键盘活窗口");
    let ui = port.ui();
    ui.set_macro_panel_open(true);
    assert!(ui.get_macro_panel_open(), "前置：宏面板已开");

    // 真平台 Esc 事件（不是 invoke_key_action）⇒ 走 app.slint 的 key-handler Escape 分支。
    port.window().key_press(slint::platform::Key::Escape);
    assert!(
        !ui.get_macro_panel_open(),
        "真键盘 Esc 必须关掉宏面板（app.slint key-handler 臂）"
    );
}
