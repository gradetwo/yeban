//! T-FIX-2003530：钢琴卷帘吸附开关的两态 UI 判据。
//!
//! 纯函数判据在 `roll_grid_selection.rs`；这里钉"菜单/弹层共用回调"真的把
//! 窗口属性翻过去，并且编辑路径读到的吸附网格随之在 `240` / `0` 之间切换。

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::render::Tier1Window;

#[test]
fn the_snap_toggle_switches_the_edit_grid_between_on_and_off() {
    let _tier1 = Tier1Window::install(Size::new(1440, 900)).expect("装 Tier-1 无头平台");
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 1).expect("构造窗口");
    host::wire_roll_grid(&ui);
    ui.set_roll_grid_note(4);
    ui.set_roll_grid_mode(0);

    // 同一条 tick 轴上给出小节 / 拍 / 2 的幂细分三档；
    // 17px×30tpp = 510 tick ⇒ 第一条细分线取 480（step=240 的整数倍）。
    host::apply_scroll_view(&ui, &view, 1920.0, 17.0);
    assert_eq!(ui.get_roll_grid_step_ticks(), 240);
    assert_eq!(ui.get_roll_grid_first_tick(), 480);
    assert_eq!(ui.get_roll_grid_bar_ticks(), 3840);
    assert_eq!(ui.get_roll_grid_beat_ticks(), 960);

    // 缩放一档（60tpp）：细分升到 480 tick，线距仍是 8px。
    let mut zoomed = view;
    zoomed.ticks_per_pixel = 60;
    host::apply_scroll_view(&ui, &zoomed, 1920.0, 0.0);
    assert_eq!(ui.get_roll_grid_step_ticks(), 480);

    assert!(ui.get_roll_snap_enabled(), "缺省必须吸附");
    assert_eq!(host::roll_snap_ticks_from_ui(&ui), 240, "1/16 网格");

    ui.invoke_roll_snap_toggle();
    assert!(!ui.get_roll_snap_enabled(), "回调必须翻转开关");
    assert_eq!(host::roll_snap_ticks_from_ui(&ui), 0, "关 ⇒ 不吸附哨兵");
    assert_eq!(host::roll_grid_ticks_from_ui(&ui), 240, "量化仍读原网格");
    assert_eq!(ui.get_roll_edit_status(), "", "旧拒绝原因必须清掉");
    assert_eq!(ui.get_roll_grid_ticks(), 240, "量化网格读数不随开关丢");

    ui.invoke_roll_snap_toggle();
    assert!(ui.get_roll_snap_enabled(), "再按一次必须回到开");
    assert_eq!(host::roll_snap_ticks_from_ui(&ui), 240);
}
