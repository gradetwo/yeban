//! **T-FIX-1130** 回归：卷帘顶部小节/拍号标尺可见，卷帘专用 H/V 缩放有可发现控件
//! 且点击后状态真的变化（⛔ 不是只长了一张图）。
//!
//! 单 `#[test]`：Slint 平台每线程只能装一次。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::rc::Rc;

use live::{LiveWiringOptions, build_live_ui_with};
use yeban_ui_test_port::port::Permission;

fn setup() -> (live::LiveUi, yeban_model::YebanProjectV1) {
    let project = yeban_model::samples::filled_project();
    let undo = Rc::new(yeban_app::undo::UndoPort::new(
        yeban_app::undo::UndoSession::open(
            "<roll-ruler-zoom>",
            "yeban-app",
            project.clone(),
            1_760_000_000_000,
        )
        .expect("undo session"),
    ));
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            console_tab: 0,
            undo: Some(undo),
            ..LiveWiringOptions::default()
        },
    )
    .expect("live ui");
    (ui, project)
}

#[test]
fn ruler_is_visible_aligned_and_roll_zoom_changes_state() {
    let (mut ui, project) = setup();
    let tree = ui.tree_snapshot();

    let ruler = tree
        .find_by_id("piano-roll-bar-ruler")
        .expect("控件树必须含卷帘小节标尺 `piano-roll-bar-ruler`");
    assert!(ruler.bounds.is_some(), "标尺必须有真实几何");
    let bounds = ruler.bounds.expect("标尺几何");
    let roll = tree
        .find_by_id("piano-roll")
        .expect("控件树必须含卷帘根")
        .bounds
        .expect("卷帘根几何");
    assert!(
        (bounds.y as f32 - roll.y as f32 - 28.0).abs() < 0.5,
        "标尺必须贴在 28px 工具行之下，实际相对 y={}",
        bounds.y as f32 - roll.y as f32
    );
    assert!(
        (bounds.height as f32 - 18.0).abs() < 0.5,
        "标尺高度必须是 18px，实际 {}",
        bounds.height
    );
    assert!(
        (bounds.x as f32 - roll.x as f32 - 56.0).abs() < 0.5,
        "标尺必须与网格同起于琴键列 56px，实际相对 x={}",
        bounds.x as f32 - roll.x as f32
    );

    let meter = tree
        .find_by_id("piano-roll-meter-label")
        .expect("控件树必须含卷帘拍号读数");
    assert!(
        meter
            .value
            .as_deref()
            .is_some_and(|value| value.contains('/')),
        "拍号读数必须形如 `4/4`，实际 {:?}",
        meter.value
    );

    // 标尺 / 网格 / 音符共用投影的同一份小节刻度：tpp 120 ⇒ 3840 tick 小节 = 32px。
    assert!(yeban_app::host::set_roll_ticks_per_pixel(ui.ui(), 120));
    let view = yeban_app::bridge::ViewState::from_project_with_zoom(&project, 120)
        .expect("120 tick/px 投影");
    let width = slint::ComponentHandle::window(ui.ui()).size().width as f32;
    yeban_app::host::apply_view(ui.ui(), &view, width, 0.0);
    assert!(
        (ui.ui().get_bar_width_px() - 32.0).abs() < 0.5,
        "卷帘小节宽必须与 tpp 投影一致（120 tick/px ⇒ 32px），实际 {}",
        ui.ui().get_bar_width_px()
    );

    for id in [
        "piano-roll-zoom-h-out",
        "piano-roll-zoom-h-in",
        "piano-roll-zoom-v-out",
        "piano-roll-zoom-v-in",
        "piano-roll-zoom-reset",
    ] {
        let node = tree
            .find_by_id(id)
            .unwrap_or_else(|| panic!("控件树必须含缩放入口 `{id}`"));
        assert!(node.bounds.is_some(), "缩放入口必须有几何: {id}");
    }

    // 横向：H+ 真的放大（tpp 变小），H− 回到原值。
    // ⚠ T-FIX-1130 返工适配：尖端把缩小端上限收成"全曲总览"档
    // （`fit_ticks_per_pixel_for_span`），120 已越过该上限；从上限档起步才能
    // 验证真正的往返，而不是把"已到总览档"的静默夹紧当成 H+ 成功。
    let zoom_max = yeban_app::bridge::fit_ticks_per_pixel_for_span(
        view.content_end_tick(),
        slint::ComponentHandle::window(ui.ui()).size().width,
    );
    assert!(
        zoom_max > yeban_app::bridge::MIN_TICKS_PER_PIXEL,
        "夹具必须给缩放留出余量（fit={zoom_max}）"
    );
    assert!(yeban_app::host::set_roll_ticks_per_pixel(ui.ui(), zoom_max));
    let before_h = ui.ui().get_roll_ticks_per_pixel();
    ui.ui().invoke_roll_zoom_step(0, true);
    let after_h = ui.ui().get_roll_ticks_per_pixel();
    assert!(
        after_h < before_h,
        "卷帘 H+ 必须真的放大: {before_h} -> {after_h}"
    );
    ui.ui().invoke_roll_zoom_step(0, false);
    assert_eq!(
        ui.ui().get_roll_ticks_per_pixel(),
        before_h,
        "卷帘 H− 必须回到原缩放"
    );

    // 纵向：V+ 改变卷帘自己的状态（不改编曲的 track-height-percent）。
    let before_track_height = ui.ui().get_track_height_percent();
    ui.ui().invoke_roll_zoom_step(1, true);
    assert!(
        ui.ui().get_roll_y_zoom() > 1.0,
        "卷帘 V+ 必须改变 `roll-y-zoom`"
    );
    assert_eq!(
        ui.ui().get_track_height_percent(),
        before_track_height,
        "卷帘纵向缩放不得改编写曲轨高"
    );
    ui.ui().invoke_roll_zoom_reset();
    assert_eq!(ui.ui().get_roll_y_zoom(), 1.0, "1:1 必须复位纵向缩放");
}
