//! T-FIX-1488：片段包头 / 片段体双击 → 钢琴卷帘。
//!
//! 管理侧抽核基线 `8a23a64b` 上，包头双击落到 `clip-{ulid}-header` 的
//! `accessible-action-default`（只做 `clip-select`），`clip-{ulid}-body` 的
//! `TouchArea.double-clicked` 才到达 `clip-double-click`；因此包头切页失败、
//! 片段体成功。当前 `main` 的 `dac2f26f1`（T-FIX-982）给 `clip-touch` 补了
//! 显式 `x/y: 0` 后，包头坐标已由拖动面接收，双击链两处都通。
//!
//! 本判据把“设备机架页签 → 双击包头/片段体 → console-tab=0 + 卷帘音符网格”
//! 钉在同一个活窗口；另守单击只选中不切页、拖动仍移动片段。红对照：在
//! 管理侧 8a23 基线上直接跑本文件，包头/片段体双击均红（tab 仍 2）；在
//! 当前 main（含 dac2f26f1）上四条全绿。
//! 纯文本/UI 测试，不依赖真实文件对话框或音频设备。

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle as _;
use slint::Model as _;
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::{MainWindow, Theme};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1440, 900);
const NOW_MS: u64 = 1_700_000_000_000;

fn setup(tab: i32) -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("projection");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, tab)
    })
    .expect("live window");
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<clip-double-click>", "yeban-app", project, NOW_MS).expect("undo"),
    ));
    let live_view = Rc::new(RefCell::new(view));
    host::wire_clip_scope(port.ui(), live_view, Some(Rc::clone(&undo)));
    host::wire_clip_drag(port.ui(), &undo);
    let _ = port.capture_png().expect("first frame");
    port.refresh_tree(None).expect("tree");
    (port, undo)
}

fn rect(port: &LivePort<MainWindow>, id: &str) -> (f64, f64, f64, f64) {
    let node = port
        .tree()
        .find_by_id(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    let b = node.bounds.expect("bounds");
    (
        f64::from(b.x),
        f64::from(b.y),
        f64::from(b.width),
        f64::from(b.height),
    )
}

fn click_at(port: &mut LivePort<MainWindow>, id: &str, dx: f64, dy: f64) {
    port.dispatch_pointer_down(id, dx, dy, PointerButton::Left)
        .expect("down");
    port.dispatch_pointer_up(PointerButton::Left).expect("up");
}

fn double_click(port: &mut LivePort<MainWindow>, id: &str, dx: f64, dy: f64) {
    for _ in 0..2 {
        click_at(port, id, dx, dy);
    }
}

fn tab_and_dock(port: &LivePort<MainWindow>) -> (i32, String) {
    (
        port.ui().get_console_tab(),
        port.ui()
            .global::<Theme<'_>>()
            .get_active_dock_tab()
            .to_string(),
    )
}

fn assert_piano_roll(port: &LivePort<MainWindow>, ulid: &str, arm: &str) {
    let (tab, dock) = tab_and_dock(port);
    eprintln!("[clip-double-click] {arm}: tab={tab} dock={dock}");
    assert_eq!(tab, 0, "{arm}: console-tab 必须切到 0（钢琴卷帘）");
    assert_eq!(dock, "pianoroll", "{arm}: 底部可见页签必须是 pianoroll");
    assert!(port.ui().get_show_lower_dock(), "{arm}: 下坞必须显示");
    assert_eq!(
        port.ui().get_selected_clip_ulid().as_str(),
        ulid,
        "{arm}: 必须选中该片段"
    );
    assert!(
        find_by_accessible_id(port.ui(), "piano-roll-grid").is_some(),
        "{arm}: 钢琴卷帘网格必须可见"
    );
    assert!(
        port.ui().get_note_ulids().row_count() > 0,
        "{arm}: 该片段音符必须已装载"
    );
}

#[test]
fn header_double_click_from_devices_opens_piano_roll() {
    let (mut port, _undo) = setup(2);
    let ulid = port
        .ui()
        .get_clip_ulids()
        .row_data(0)
        .expect("clip")
        .to_string();
    let header = format!("clip-{ulid}-header");
    let (_, _, w, h) = rect(&port, &header);
    eprintln!(
        "[clip-double-click] header {header} bounds=({w:.1},{h:.1}) start=({},{})",
        tab_and_dock(&port).0,
        tab_and_dock(&port).1
    );
    double_click(&mut port, &header, w / 2.0, 12.0);
    let _ = port.capture_png();
    port.refresh_tree(None).expect("tree");
    assert_piano_roll(&port, &ulid, "header");
}

#[test]
fn body_double_click_from_devices_opens_piano_roll() {
    let (mut port, _undo) = setup(2);
    let ulid = port
        .ui()
        .get_clip_ulids()
        .row_data(0)
        .expect("clip")
        .to_string();
    let body = format!("clip-{ulid}-body");
    let (_, _, w, h) = rect(&port, &body);
    double_click(&mut port, &body, w / 2.0, h - 8.0);
    let _ = port.capture_png();
    port.refresh_tree(None).expect("tree");
    assert_piano_roll(&port, &ulid, "body");
}

#[test]
fn single_click_header_selects_without_switching_tab() {
    let (mut port, _undo) = setup(2);
    let ulid = port
        .ui()
        .get_clip_ulids()
        .row_data(0)
        .expect("clip")
        .to_string();
    let header = format!("clip-{ulid}-header");
    let (_, _, w, h) = rect(&port, &header);
    click_at(&mut port, &header, w.min(12.0), h.min(12.0));
    let _ = port.capture_png();
    port.refresh_tree(None).expect("tree");
    let (tab, dock) = tab_and_dock(&port);
    eprintln!(
        "[clip-double-click] single header: tab={tab} dock={dock} selected={}",
        port.ui().get_selected_clip_ulid()
    );
    assert_eq!(port.ui().get_selected_clip_ulid().as_str(), ulid.as_str());
    assert_eq!(tab, 2, "单击只能选中，不能切走设备机架页");
    assert_eq!(dock, "devices", "单击后底栏仍是设备机架");
}

#[test]
fn drag_from_body_still_moves_clip_and_keeps_devices_tab() {
    let (mut port, undo) = setup(2);
    let ulid = port
        .ui()
        .get_clip_ulids()
        .row_data(0)
        .expect("clip")
        .to_string();
    let body = format!("clip-{ulid}-body");
    let (x, y, _w, h) = rect(&port, &body);
    let before = clip_start_tick(&undo.try_project().expect("project before"), &ulid);
    port.dispatch_pointer_down(&body, 20.0, h.min(20.0), PointerButton::Left)
        .expect("down");
    for step in 1..=4 {
        port.dispatch_pointer_move(x + 20.0 + f64::from(step) * 10.0, y + h.min(20.0))
            .expect("move");
    }
    port.dispatch_pointer_up(PointerButton::Left).expect("up");
    let _ = port.capture_png();
    let after = clip_start_tick(&undo.try_project().expect("project after"), &ulid);
    let (tab, dock) = tab_and_dock(&port);
    eprintln!("[clip-double-click] drag: start {before:?} -> {after:?} tab={tab} dock={dock}");
    assert_ne!(before, after, "拖动必须移动片段起点");
    assert_eq!(tab, 2, "拖动不得切页");
    assert_eq!(dock, "devices", "拖动后仍停设备机架");
}

fn clip_start_tick(project: &yeban_model::YebanProjectV1, ulid: &str) -> Option<u64> {
    let id = ulid.parse::<yeban_model::EntityId>().ok()?;
    project
        .tracks
        .values()
        .find_map(|track| track.clips.get(&id).map(|placement| placement.start_tick))
}
