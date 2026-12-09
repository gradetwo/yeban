//! T-FIX-2015998 回归：默认窗口高度下新建 Audio 轨后必须把轨头完整滚进视口，
//! 让 M/S/R 不再被底部 dock 截断。

use slint::Model as _;
use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::{LivePort, write_artifact};
use yeban_ui_test_port::{Permission, Size, UiTestPort};

#[test]
fn new_audio_track_is_scrolled_fully_into_view() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("default_project 投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1176, 710), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    port.ui().set_show_lower_dock(true);
    port.ui().set_lower_dock_height(520.0);
    port.ui().invoke_apply_dock_tab("arrangement".into());
    let _production = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("生产环启动"),
    ));
    let session =
        UndoSession::open("track-reveal", "ui-test", project.clone(), 1).expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_track_strip(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    let ui = port.ui();

    port.window().request_redraw();
    let before_image = port.window().capture().expect("预热编曲布局");
    write_artifact("5998-before-add", &before_image).expect("写新建前证据");
    let before_scroll = ui.get_arrangement_scroll_y();
    let before_tracks = ui.get_track_ys().row_count();
    ui.invoke_track_create_audio();
    let view_after = undo
        .with_project(ViewState::from_project)
        .and_then(|result| result.ok())
        .expect("新建轨后的投影");
    host::apply_view(ui, &view_after, 1176.0, 0.0);
    let after_tracks = ui.get_track_ys().row_count();
    assert_eq!(
        after_tracks,
        before_tracks + 1,
        "新建音频轨后轨道模型必须多一行"
    );
    let after_scroll = ui.get_arrangement_scroll_y();
    assert!(
        after_scroll > before_scroll,
        "新建轨后必须自动向下滚到新轨，实测 {before_scroll} -> {after_scroll}"
    );

    port.window().request_redraw();
    let after_image = port.window().capture().expect("编曲窗口绘制");
    write_artifact("5998-after-add", &after_image).expect("写新建后证据");
    let selected_id = port.ui().get_selected_track_id().to_string();
    let row = (0..port.ui().get_track_ids().row_count())
        .find(|&row| {
            port.ui()
                .get_track_ids()
                .row_data(row)
                .is_some_and(|id| id.as_str() == selected_id)
        })
        .expect("新轨必须在轨道模型里");
    let _ = port.refresh_tree(None).expect("抓编曲控件树");
    let header_id = format!("track-{row}-header");
    let header = port
        .tree()
        .iter()
        .find(|node| node.id == header_id)
        .and_then(|node| node.bounds)
        .expect("Audio 1 轨头必须有几何");
    let lanes = port
        .tree()
        .iter()
        .find(|node| node.id == "arr-lanes-flickable")
        .and_then(|node| node.bounds)
        .expect("编曲轨道视口必须有几何");
    assert!(
        f64::from(header.y) >= f64::from(lanes.y)
            && f64::from(header.y) + f64::from(header.height)
                <= f64::from(lanes.y) + f64::from(lanes.height),
        "Audio 1 轨头必须完整落在视口内：header={header:?} lanes={lanes:?}"
    );
}
