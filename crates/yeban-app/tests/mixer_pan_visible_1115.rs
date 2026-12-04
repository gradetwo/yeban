//! T-FIX-1115：实时混音台通道条的声相读数必须带 **PAN** 字样、可被控件树读到，
//! 并且它在可见通道条内；拖动后读数跟着变。
//!
//! 红对照（修复前）：`lower_dock.slint` 的声相按钮只写 `trk.pan`（`C` / `L50`），
//! 在 `M` / `S` 旁边看起来像第三个状态灯，且没有 `track-N-pan` 的 accessible-id；
//! 因此本文件第一条断言在基线必然报 `track-0-pan` 不在活树。

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::{Permission, PointerButton, UiTestPort as _};
use yeban_ui_test_port::render::LivePort;

const WINDOW: Size = Size::new(1440, 900);

#[test]
fn mixer_pan_is_labelled_visible_inside_the_strip_and_draggable() {
    let mut project = filled_project();
    // filled_project 的首轨声相为 -0.25；本判据量的是居中读数，先显式居中。
    for track in project.tracks.values_mut() {
        track.pan = 0.0;
    }
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 1)
    })
    .expect("Tier-1 平台 + 混音台窗口");
    // 声相拖动走生产接线（wire_mixer_edit 需要撤销端口）；只 build 不接线时
    // grab/drag/release 回调无人注册，拖动必然无反应。
    let undo = std::rc::Rc::new(yeban_app::undo::UndoPort::new(
        yeban_app::undo::UndoSession::open(
            "<mixer-pan-1115>",
            "yeban-app",
            project.clone(),
            1_700_000_000_000,
        )
        .expect("撤销会话必须能打开"),
    ));
    host::wire_mixer_edit(port.ui(), &undo);

    // `build_main_window_with_console_tab` 只写 `console-tab`；`Theme.active-dock-tab`
    // 在更新 pass 里才同步。先渲染一帧，再抓活树。
    port.window().capture().expect("渲染一帧");
    port.refresh_tree(None).expect("抓混音台控件树");

    let (strip, pan, initial_value) = {
        let tree = port.tree();
        let strip = tree
            .find_by_id("track-0-channel-strip")
            .expect("通道条必须有可读语义身份")
            .bounds
            .expect("通道条必须有几何");
        let pan = tree
            .find_by_id("track-0-pan")
            .expect("声相控件必须在活树里，而不是只存在于另一个不渲染的组件")
            .clone();
        let bounds = pan.bounds.expect("声相控件必须有几何");
        assert_eq!(pan.role.as_str(), "slider", "声相必须是 slider 语义");
        assert!(
            pan.label.contains("PAN"),
            "声相语义标签必须带 PAN：{}",
            pan.label
        );
        // T-FIX-2005439：accessible-value 与 -100..100 量程同单位（0 = 居中），
        // 可见读数仍是 `PAN C`；读写单位不再混用文本与数值。
        assert_eq!(
            pan.value.as_deref(),
            Some("0"),
            "居中时 accessible-value 必须是数值百分比 0"
        );
        assert!(bounds.width >= 36, "声相按钮宽度必须保留 36px");
        assert!(bounds.height >= 16, "声相按钮高度必须保留 16px");
        assert!(
            bounds.x >= strip.x
                && bounds.y >= strip.y
                && bounds.x + bounds.width as i32 <= strip.x + strip.width as i32
                && bounds.y + bounds.height as i32 <= strip.y + strip.height as i32,
            "声相按钮必须落在可见通道条内: pan={bounds:?} strip={strip:?}"
        );
        (strip, bounds, pan.value)
    };
    assert!(initial_value.is_some());

    // 可操作：从按钮左缘按下，向右拖满 36px（host 的 `MIXER_PAN_TRAVEL_PX` = 36px），
    // 松手后应提交成右声相；读数必须变成 PAN R100。
    let start_x = f64::from(pan.x) + 2.0;
    let start_y = f64::from(pan.y) + f64::from(pan.height) / 2.0;
    port.dispatch_pointer_down(
        "track-0-pan",
        2.0,
        f64::from(pan.height) / 2.0,
        PointerButton::Left,
    )
    .expect("按下声相按钮");
    port.dispatch_pointer_move(start_x + 36.0, start_y)
        .expect("向右拖满 36px");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("松手提交声相");
    port.refresh_tree(None).expect("拖动后重抓控件树");

    let after = port
        .tree()
        .find_by_id("track-0-pan")
        .expect("拖动后声相控件仍在活树")
        .value
        .clone();
    assert_eq!(
        after.as_deref(),
        Some("100"),
        "拖满 36px 后 accessible-value 必须是数值百分比 100"
    );

    // 通道条仍是原来的 82px 可见条，声相按钮没有被布局挤出。
    let strip_after = port
        .tree()
        .find_by_id("track-0-channel-strip")
        .and_then(|node| node.bounds)
        .expect("通道条几何");
    assert_eq!(strip_after.width, strip.width, "修复不得改变通道条宽度");
}

/// T-FIX-2005324 的同族判据（本切片新增）：活声相控件必须是一台**可写**滑块 ——
/// UIA `SetValue` 的百分比（`-100..=100`，与 `accessible-value-minimum/maximum`
/// 同一量程）必须换算成归一化声相并落到权威工程，且只提交**一步**撤销。
#[test]
fn mixer_pan_accepts_an_accessible_set_value_and_commits_once() {
    use yeban_ui_test_port::inspect::{find_by_accessible_id, role_name};

    let mut project = filled_project();
    for track in project.tracks.values_mut() {
        track.pan = 0.0;
    }
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 1)
    })
    .expect("Tier-1 平台 + 混音台窗口");
    let undo = std::rc::Rc::new(yeban_app::undo::UndoPort::new(
        yeban_app::undo::UndoSession::open(
            "<mixer-pan-5193>",
            "yeban-app",
            project.clone(),
            1_700_000_000_000,
        )
        .expect("撤销会话必须能打开"),
    ));
    host::wire_mixer_edit(port.ui(), &undo);
    port.window().capture().expect("渲染一帧");
    port.refresh_tree(None).expect("抓混音台控件树");

    let handle =
        find_by_accessible_id(port.ui(), "track-0-pan").expect("活声相控件必须进入运行时控件树");
    assert_eq!(
        role_name(handle.accessible_role().expect("声相必须声明无障碍角色")),
        "slider",
        "声相的无障碍角色必须是 slider"
    );

    handle.set_accessible_value("50");
    port.refresh_tree(None).expect("写值后重抓控件树");

    let project = undo.try_project().expect("撤销端口必须持有权威工程");
    let track_id = view.track_ids()[0].clone();
    let id = track_id.parse().expect("轨道 id 必须是实体 id");
    let pan = project
        .tracks
        .get(&id)
        .map(|track| track.pan)
        .expect("第 0 轨必须在工程里");
    assert!(
        (pan - 0.5).abs() < 1e-6,
        "UIA SetValue `50` 必须落到工程 pan=+0.5，实得 {pan}"
    );
    assert_eq!(
        undo.display().undoable,
        1,
        "一次 UIA 写值必须只提交一步撤销"
    );

    let after = port
        .tree()
        .find_by_id("track-0-pan")
        .expect("写值后声相控件仍在活树")
        .value
        .clone();
    assert_eq!(
        after.as_deref(),
        Some("50"),
        "写值后 accessible-value 必须是数值百分比 50，实得 {after:?}"
    );
}
