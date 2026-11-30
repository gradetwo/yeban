//! T-FIX-1915：工作区模式切换四入口在宽窗完整可见、窄窗收进 ⋯ 溢出层。
//!
//! 红对照：修前 1280×720 下四枚 persona 按钮 x=1377..1495，完全在窗口外；
//! 宽窗（1920）虽有几何但窄档没有溢出层入口。修法：Group H 随
//! `transport-overflow` 离场，溢出层新增四行共用 `root.select-persona` 落点。
//!
//! 判据：1920×1080 四枚按钮在窗口内且溢出钮不在场；1280×720 四枚按钮离场，
//! 溢出钮在场且可打开，层内四行均可被无障碍默认动作触发（五入口可达）。

#![allow(unused)]
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Size, UiTestPort as _};

const PERSONA_BUTTONS: [&str; 4] = [
    "transport-persona-default-button",
    "transport-persona-live-button",
    "transport-persona-arrange-button",
    "transport-persona-mix-button",
];
const PERSONA_ROWS: [&str; 4] = [
    "transport-overflow-persona-default-row",
    "transport-overflow-persona-live-row",
    "transport-overflow-persona-arrange-row",
    "transport-overflow-persona-mix-row",
];

#[test]
fn persona_entries_are_in_window_or_reachable_in_overflow() {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1920, 1080), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口");

    // ---- ① 宽档：四入口完整在窗口内，溢出钮不在场 ----
    port.refresh_tree(None).expect("控件树");
    for id in PERSONA_BUTTONS {
        let bounds = port
            .tree()
            .find_by_id(id)
            .and_then(|node| node.bounds)
            .unwrap_or_else(|| panic!("1920 宽档必须含 `{id}`"));
        assert!(
            bounds.x >= 0 && (bounds.x as u32) + bounds.width <= 1920,
            "1920 宽档 `{id}` 必须在窗口内，实际 {bounds:?}"
        );
        assert!(
            find_by_accessible_id(port.ui(), id).is_some(),
            "`{id}` 必须能被无障碍默认动作触达"
        );
    }
    assert!(
        find_by_accessible_id(port.ui(), "transport-overflow-button").is_none(),
        "宽档溢出钮不在场"
    );

    // ---- ② 窄档：四按钮离场，溢出钮在场并可打开四行 ----
    port.window()
        .resize(Size::new(1280, 720))
        .expect("resize 到 1280");
    port.refresh_tree(None).expect("窄档控件树");
    for id in PERSONA_BUTTONS {
        assert!(
            port.tree().find_by_id(id).is_none(),
            "1280 窄档 `{id}` 应离场（修前整组在窗口外）"
        );
    }
    for id in PERSONA_ROWS {
        assert!(
            find_by_accessible_id(port.ui(), id).is_none(),
            "溢出层未打开时 `{id}` 不应在场"
        );
    }
    let overflow = find_by_accessible_id(port.ui(), "transport-overflow-button")
        .expect("1280 窄档 ⋯ 溢出钮必须在场");
    let overflow_bounds = port
        .tree()
        .find_by_id("transport-overflow-button")
        .and_then(|node| node.bounds)
        .expect("溢出钮几何");
    assert!(
        overflow_bounds.x >= 0 && (overflow_bounds.x as u32) + overflow_bounds.width <= 1280,
        "溢出钮必须在窗口内，实际 {overflow_bounds:?}"
    );
    overflow.invoke_accessible_default_action();
    port.refresh_tree(None).expect("溢出层控件树");
    for id in PERSONA_ROWS {
        let row =
            find_by_accessible_id(port.ui(), id).unwrap_or_else(|| panic!("溢出层必须含 `{id}`"));
        row.invoke_accessible_default_action();
        // 行动作会关层；下一轮重新打开再验下一行。
        port.refresh_tree(None).expect("关层后控件树");
        let overflow =
            find_by_accessible_id(port.ui(), "transport-overflow-button").expect("溢出钮常驻");
        overflow.invoke_accessible_default_action();
        port.refresh_tree(None).expect("再次打开溢出层");
    }
}
