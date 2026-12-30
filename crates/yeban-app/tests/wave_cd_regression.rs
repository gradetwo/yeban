//! Wave C 回归：680 轨 + 垂直/水平滚动与混音台视图不得触发软件渲染器 euclid `i16` 溢出。

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_model::{EntityId, TrackKind, TrackV3};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

#[test]
fn arrangement_and_mixer_render_680_tracks_without_euclid_overflow() {
    let mut project = yeban_model::samples::filled_project();
    let existing = project.tracks.len();
    for i in existing..680 {
        let track = TrackV3 {
            id: EntityId::new(),
            name: format!("Track {i}"),
            kind: TrackKind::Audio,
            ..TrackV3::default()
        };
        project.insert_track(track).expect("insert audio track");
    }
    assert_eq!(project.tracks.len(), 680);

    let view = ViewState::from_project(&project).expect("680-track projection");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1280, 720), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");

    // 编曲视图：顶 / 中 / 底三段滚动绘制，验证 arr_lane_bg 与轨道行无 i16 溢出。
    port.ui().invoke_apply_dock_tab("arrangement".into());
    for scroll_y in [0.0_f32, 12_000.0_f32, 24_000.0_f32, 32_000.0_f32] {
        port.ui().set_arrangement_scroll_y(scroll_y);
        port.window().request_redraw();
        let _ = port
            .window()
            .capture()
            .expect("arrangement render must not panic");
    }

    // 混音台视图：680 条通道条 + 尾部面板总宽 > 70,000px，视口裁剪后无 i16 溢出。
    port.ui().invoke_apply_dock_tab("mixer".into());
    port.window().request_redraw();
    let _ = port
        .window()
        .capture()
        .expect("mixer render must not panic");
}
