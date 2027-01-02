//! T-FIX-2020961（ISS-MYBCDAY7-EA5B50）：自动化泳道空白/曲线段左键拖动松手后
//! 主线程挂死。根因是框选回调在权威会话的 `with_project` 闭包内（已持有
//! `Mutex<Dispatcher>`）又经缓存视图解析调用 `revision_key()` 试图重入同一把
//! 非重入锁，永久死锁；修饰键点选 toggle 走同一条嵌套路径，同样挂死。
//!
//! 本判据用与真实 GUI 相同的权威后端（`local_project_authority` +
//! `UndoPort::from_authority`，本地 `UndoPort` 后端无锁、测不出此死锁），
//! 直接触发框选与 toggle 回调：修复前回调永不返回（测试超时），修复后
//! 必须正常返回并落下选区。

#![cfg(feature = "in-process-mcp")]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::mcp_mount::{SessionSource, local_project_authority};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::UndoPort;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

struct Harness {
    port: LivePort<MainWindow>,
    clip_ulid: String,
}

fn setup() -> Harness {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("演示工程投影");
    let clip_ulid = view
        .clips
        .first()
        .map(|clip| clip.placement_id.clone())
        .expect("演示工程有片段");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    host::apply_view(port.ui(), &view, 1600.0, 0.0);
    port.ui().set_show_lower_dock(false);
    let authority = local_project_authority(
        &project,
        &SessionSource::InMemory(PathBuf::from("sample:tfix-2020961")),
        [],
        None,
    )
    .expect("本地权威会话");
    let undo = Rc::new(UndoPort::from_authority(authority));
    let live_view = Rc::new(RefCell::new(view));
    host::wire_clip_scope(port.ui(), live_view, Some(undo));
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热编曲绘制");
    Harness { port, clip_ulid }
}

#[test]
fn marquee_select_under_authority_returns_and_selects() {
    let h = setup();
    // 自动化泳道空白拖动的松手正是这条回调（大矩形覆盖全部片段）。
    h.port
        .ui()
        .invoke_clip_marquee_select(0.0, 0.0, 100_000.0, 100_000.0, false, false);
    let selected: Vec<String> = h
        .port
        .ui()
        .get_selected_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect();
    assert!(
        selected.contains(&h.clip_ulid),
        "框选后选区应包含被框片段，实际 {selected:?}"
    );
}

#[test]
fn clip_select_toggle_under_authority_returns_and_toggles() {
    let h = setup();
    h.port
        .ui()
        .invoke_clip_select_toggle(h.clip_ulid.clone().into());
    let selected: Vec<String> = h
        .port
        .ui()
        .get_selected_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect();
    assert_eq!(
        selected,
        vec![h.clip_ulid.clone()],
        "toggle 后选区应恰为被点片段"
    );
}
