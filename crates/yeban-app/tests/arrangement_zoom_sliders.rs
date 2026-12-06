//! T-FIX-2007944：活编曲视图的横向 / 纵向缩放滑块。
//!
//! 只跑活窗口构造路径，不读源码字符串：
//! - 两个滑块必须出现在控件树里，带 slider 角色、可访问 ID 与标签；
//! - `invoke_zoom_*_slider` 必须真的走宿主唯一写点，改变缩放并回写 fraction；
//! - 越界 fraction（<0 / >1）必须钳位到端点，不静默丢掉。

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use std::rc::Rc;
use yeban_ui_test_port::port::Permission;

fn setup() -> live::LiveUi {
    let project = yeban_model::samples::filled_project();
    let undo = Rc::new(yeban_app::undo::UndoPort::new(
        yeban_app::undo::UndoSession::open(
            "<zoom-sliders>",
            "yeban-app",
            project.clone(),
            1_700_000_000_000,
        )
        .expect("undo session"),
    ));
    build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(undo),
            ..LiveWiringOptions::default()
        },
    )
    .expect("live ui")
}

#[test]
fn zoom_sliders_are_addressable_and_drive_the_host_writers() {
    let ui = setup();
    let tree = ui.tree_snapshot();
    for (id, label) in [
        ("arrangement-zoom-h-slider", "Zoom"),
        ("arrangement-zoom-v-slider", "Zoom"),
    ] {
        let node = tree
            .find_by_id(id)
            .unwrap_or_else(|| panic!("控件树必须含缩放滑块 `{id}`"));
        assert!(
            node.label.contains(label),
            "滑块标签不对: {id} / {}",
            node.label
        );
        assert!(node.bounds.is_some(), "滑块必须有几何: {id}");
    }

    // H：fraction 0.0 / 1.0 必须落在可读的两端；越界钳到端点。
    ui.ui().invoke_zoom_h_slider(0.0);
    let h_min = ui.ui().get_roll_ticks_per_pixel();
    ui.ui().invoke_zoom_h_slider(1.0);
    let h_max = ui.ui().get_roll_ticks_per_pixel();
    assert!(
        h_max > h_min,
        "H 滑块 0→1 必须放大时间轴: {h_min} -> {h_max}"
    );
    ui.ui().invoke_zoom_h_slider(1.5);
    assert_eq!(
        ui.ui().get_roll_ticks_per_pixel(),
        h_max,
        "H >1 必须钳到端点"
    );
    ui.ui().invoke_zoom_h_slider(-0.5);
    assert_eq!(
        ui.ui().get_roll_ticks_per_pixel(),
        h_min,
        "H <0 必须钳到端点"
    );
    assert!(
        (ui.ui().get_zoom_h_fraction() - 0.0).abs() < 0.02,
        "H 滑块位置必须回写 fraction: {}",
        ui.ui().get_zoom_h_fraction()
    );

    // V：40%..300% 线性；越界同样钳位，位置回写 fraction。
    ui.ui().invoke_zoom_v_slider(0.0);
    assert_eq!(ui.ui().get_track_height_percent(), 40);
    ui.ui().invoke_zoom_v_slider(1.0);
    assert_eq!(ui.ui().get_track_height_percent(), 300);
    ui.ui().invoke_zoom_v_slider(1.5);
    assert_eq!(ui.ui().get_track_height_percent(), 300, "V >1 必须钳到端点");
    ui.ui().invoke_zoom_v_slider(-0.5);
    assert_eq!(ui.ui().get_track_height_percent(), 40, "V <0 必须钳到端点");
    assert!(
        (ui.ui().get_zoom_v_fraction() - 0.0).abs() < 0.02,
        "V 滑块位置必须回写 fraction: {}",
        ui.ui().get_zoom_v_fraction()
    );
}
