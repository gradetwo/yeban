//! T-FIX-2020381 / ISS-MY80JLMH-323FA2: a collapsed folder with hundreds of
//! hidden children must not wheel-scroll its single visible row out of the
//! viewport. Scroll offset is clamped to [0, content-height - viewport-height]
//! in one place, so wheel events on the blank area cannot bypass it.

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_model::YebanProjectV1;
use yeban_model::ids::EntityId;
use yeban_model::project::{TrackKind, TrackV3};
use yeban_ui_test_port::render::{LivePort, write_artifact};
use yeban_ui_test_port::{Permission, Size, UiTestPort};

fn collapsed_folder_project(children: usize, collapsed: bool) -> YebanProjectV1 {
    let mut project = YebanProjectV1::default();
    let mut master = TrackV3 {
        name: "Master".to_owned(),
        kind: TrackKind::Master,
        ..TrackV3::default()
    };
    master.id = EntityId::new();
    project.master_bus_track_id = master.id;
    project.insert_track(master).expect("insert master");
    project
        .routing_graph
        .nodes
        .push(project.master_bus_track_id);

    let mut folder = TrackV3 {
        name: "Folder".to_owned(),
        kind: TrackKind::Midi,
        folder_collapsed: Some(collapsed),
        ..TrackV3::default()
    };
    folder.id = EntityId::new();
    let folder_id = folder.id;
    project.insert_track(folder).expect("insert folder");
    project.routing_graph.nodes.push(folder_id);
    let mut track_order = Vec::with_capacity(children + 1);
    track_order.push(folder_id);

    for index in 1..=children {
        let mut child = TrackV3 {
            name: format!("Leaf {index}"),
            kind: TrackKind::Midi,
            folder_id: Some(folder_id),
            ..TrackV3::default()
        };
        child.id = EntityId::new();
        let child_id = child.id;
        project.insert_track(child).expect("insert leaf track");
        project.routing_graph.nodes.push(child_id);
        track_order.push(child_id);
    }
    project.track_order = track_order;
    project.routing_graph.sort_nodes();
    project.validate().expect("fixture project is valid");
    project
}

fn mount(project: &YebanProjectV1) -> LivePort<MainWindow> {
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 920), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("build main window");
    port.ui().invoke_apply_dock_tab("arrangement".into());
    port.ui().set_show_lower_dock(false);
    host::apply_view(port.ui(), &view, 1600.0, 0.0);
    port.window().request_redraw();
    port
}

fn flush(port: &mut LivePort<MainWindow>) {
    let _ = port.dispatch_pointer_move(0.0, 0.0);
    port.window().request_redraw();
}

fn lane_bounds(port: &mut LivePort<MainWindow>) -> (f64, f64, f64, f64) {
    let _ = port.refresh_tree(None).expect("refresh control tree");
    let node = port
        .tree()
        .iter()
        .find(|node| node.id == "arr-lanes-flickable")
        .and_then(|node| node.bounds)
        .expect("arrangement lane viewport bounds");
    (
        f64::from(node.x),
        f64::from(node.y),
        f64::from(node.width),
        f64::from(node.height),
    )
}

#[test]
fn collapsed_folder_single_row_cannot_wheel_into_blank_viewport() {
    let project = collapsed_folder_project(550, true);
    let mut port = mount(&project);
    assert_eq!(
        port.ui().get_track_ys().row_count(),
        551,
        "host publishes one zero-height row per hidden leaf"
    );
    assert_eq!(port.ui().get_track_heights().row_data(0), Some(54.0));
    assert_eq!(port.ui().get_track_heights().row_data(1), Some(0.0));
    assert_eq!(
        port.ui().get_arrangement_scroll_y(),
        0.0,
        "initial scroll at top"
    );

    let (lx, ly, lw, lh) = lane_bounds(&mut port);
    let x = lx + lw * 0.25;
    let y = (ly + 300.0).min(ly + lh - 30.0);
    for _ in 0..3 {
        let _ = port.dispatch_wheel(x, y, 0.0, -120.0);
    }
    flush(&mut port);
    let shot = port
        .window()
        .capture()
        .expect("capture collapsed lane after wheel");
    write_artifact("t20381-collapsed-folder-after-wheel", &shot).expect("write screenshot");

    let after = port.ui().get_arrangement_scroll_y();
    assert_eq!(
        after, 0.0,
        "one visible row must not scroll: scroll-y={after}"
    );
    let _ = port.refresh_tree(None).expect("refresh after wheel");
    let header = port
        .tree()
        .iter()
        .find(|node| node.id == "track-0-header")
        .and_then(|node| node.bounds)
        .expect("collapsed folder row header visible");
    assert!(
        f64::from(header.y) >= ly
            && f64::from(header.y) + f64::from(header.height) <= ly + lh + 1.0,
        "Folder row must remain inside viewport: header={header:?} lanes={lx},{ly},{lw},{lh}"
    );
}

#[test]
fn expanded_550_rows_scroll_to_bottom_without_overscroll() {
    let project = collapsed_folder_project(550, false);
    let mut port = mount(&project);
    assert_eq!(
        port.ui().get_track_ys().row_count(),
        551,
        "folder + 550 leaf rows"
    );

    let (lx, ly, lw, lh) = lane_bounds(&mut port);
    let x = lx + lw * 0.25;
    let y = (ly + 300.0).min(ly + lh - 30.0);
    for _ in 0..300 {
        let _ = port.dispatch_wheel(x, y, 0.0, -120.0);
    }
    flush(&mut port);
    let scrolled = port.ui().get_arrangement_scroll_y();
    let content = port.ui().get_arrangement_sheet_height() + 88.0;
    let max_scroll = (content - lh as f32).max(0.0);
    assert!(
        scrolled > 0.0 && scrolled <= max_scroll + 1.0,
        "wheel must stay within [0, content-height - viewport]: scroll={scrolled} max={max_scroll} content={content} vh={lh}"
    );
    assert!(
        (scrolled - max_scroll).abs() <= 1.5,
        "wheel must reach bottom exactly: scroll={scrolled} max={max_scroll}"
    );

    // Host writes (reveal/follow) must also be clamped to the same range.
    port.ui().set_arrangement_scroll_y(1.0e9);
    flush(&mut port);
    let huge = port.ui().get_arrangement_scroll_y();
    assert!(
        (huge - max_scroll).abs() <= 1.5,
        "oversized host scroll write must clamp to bottom: scroll={huge} max={max_scroll}"
    );
    let shot = port.window().capture().expect("capture expanded bottom");
    write_artifact("t20381-expanded-after-huge-scroll-write", &shot)
        .expect("write expanded overscroll screenshot");

    port.ui().set_arrangement_scroll_y(-100.0);
    flush(&mut port);
    assert_eq!(
        port.ui().get_arrangement_scroll_y(),
        0.0,
        "negative scroll write clamps to top"
    );

    // Scroll back to top and verify content-y/scroll-y are synchronized at 0.
    port.ui().set_arrangement_scroll_y(0.0);
    flush(&mut port);
    assert_eq!(port.ui().get_arrangement_scroll_y(), 0.0);
    let _ = port.refresh_tree(None).expect("refresh top tree");
    let header = port
        .tree()
        .iter()
        .find(|node| node.id == "track-0-header")
        .and_then(|node| node.bounds)
        .expect("top row visible after scrolling back");
    assert!(
        f64::from(header.y) >= ly,
        "top row returns to viewport: {header:?}"
    );
}
