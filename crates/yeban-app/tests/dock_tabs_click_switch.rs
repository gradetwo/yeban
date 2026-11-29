//! T-FIX-1881：`--open` 显式打开工程时不叠首启引导遮罩；下方面板三个页签
//! 逐个**真指针**点击后 `Theme.active-dock-tab` 必须切换。
//!
//! 修前事实：`main.rs` 对 `--open` 也无条件调 `show_onboarding_if_first_launch`。
//! 全新 HOME 下会弹全屏 `OnboardingOverlay`（`D-UI-21` 的模态遮罩，`z:9600`），
//! 遮罩的 `TouchArea` 吞掉下方面板页签的点击；活窗口读数始终停在 `pianoroll`。
//! 本判据同时钉两件事：
//! ① `show_onboarding_for_launch(ui, true)` 返回 false 且 `onboarding_open` 仍为 false；
//! ② 无遮罩时把指针按到 `dock-tab-stacked/devices/mixer` 的包围盒里，
//!    `Theme.active-dock-tab` 必须依次变成 `stacked/devices/mixer`。
//!
//! 对照：若把 `show_onboarding_for_launch` 改回无条件 `show_onboarding_if_first_launch`
//! （或把 `explicit_project` 参数忽略），本文件就会在①先红；即便绕过①，
//! 全屏遮罩下三个 `click` 都会卡在 `pianoroll`，②也红。

use slint::ComponentHandle as _;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1600, 1000);

type Port = LivePort<MainWindow>;

fn live_window(view: &ViewState) -> Port {
    let scene = DemoScene::from_view(view);
    LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(view, &scene)
    })
    .expect("Tier-1 活窗口 + 生产窗口构造入口")
}

fn click(port: &mut Port, id: &str) {
    port.refresh_tree(None)
        .unwrap_or_else(|error| panic!("注入之前必须重抓几何：{error:?}"));
    port.dispatch_pointer_down(id, 2.0, 2.0, PointerButton::Left)
        .unwrap_or_else(|error| panic!("`{id}` 的按下必须落到活窗口：{error:?}"));
    port.dispatch_pointer_up(PointerButton::Left)
        .unwrap_or_else(|error| panic!("指针释放必须落到活窗口：{error:?}"));
    port.window()
        .capture()
        .unwrap_or_else(|error| panic!("点击后必须能渲染一帧：{error:?}"));
}

fn active_dock_tab(port: &Port) -> String {
    port.ui()
        .global::<yeban_app::ui::Theme<'_>>()
        .get_active_dock_tab()
        .to_string()
}

#[test]
fn explicit_open_skips_onboarding_and_each_dock_tab_switches_by_pointer() {
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("夹具必须能投影");
    let mut port = live_window(&view);
    let ui = port.ui();

    // ① 显式打开工程：首启引导不得叠上来。
    assert!(
        !yeban_app::help::show_onboarding_for_launch(ui, true),
        "`--open` 显式打开工程时不得再自动打开首启引导"
    );
    assert!(
        !ui.get_onboarding_open(),
        "引导层必须保持关闭 —— 它是吞掉下层指针的模态遮罩"
    );

    // 下坞默认可视；确保三个页签都在场。
    ui.set_show_lower_dock(true);
    port.window().request_redraw();
    let _ = port.window().capture();

    // ② 三个页签逐个真指针点击，读数必须切换。
    for (id, expected) in [
        ("dock-tab-stacked", "stacked"),
        ("dock-tab-devices", "devices"),
        ("dock-tab-mixer", "mixer"),
    ] {
        click(&mut port, id);
        assert_eq!(
            active_dock_tab(&port),
            expected,
            "点击 `{id}` 后 Theme.active-dock-tab 必须是 `{expected}`"
        );
    }
}
