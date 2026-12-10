//!! T-FIX-2016187 回归：音色弹出菜单点击外部 / Esc / 打开其他菜单或对话框时必须关闭。
//! 用 LivePort 真发指针/键盘事件，走 Slint 的命中与焦点链，而不是直接调 host 函数。
//! 三条判据在未修复的活尖端须全红（菜单保持打开），修复后须全绿。
//! 打开菜单用根属性置 true（打开路径本就工作，不是本次缺陷）；判据只测关闭路径。

use std::cell::RefCell;
use std::rc::Rc;

use slint::LogicalPosition;
use slint::platform::{Key, PointerEventButton};
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

type Port = LivePort<yeban_app::ui::MainWindow>;

fn click(port: &Port, id: &str) {
    let bounds = port
        .tree()
        .iter()
        .find(|node| node.id == id)
        .and_then(|node| node.bounds)
        .unwrap_or_else(|| panic!("缺少可点击元素 {id}"));
    let pos = LogicalPosition::new(
        (bounds.x as f64 + bounds.width as f64 / 2.0) as f32,
        (bounds.y as f64 + bounds.height as f64 / 2.0) as f32,
    );
    port.window().pointer_down(pos, PointerEventButton::Left);
    port.window().pointer_up(pos, PointerEventButton::Left);
    port.window().request_redraw();
}

fn menu_is_open(port: &Port) -> bool {
    port.ui().get_dock_instrument_menu_open()
}

fn menu_node_present(port: &Port) -> bool {
    port.tree().iter().any(|node| node.id == "timbre-menu")
}

fn boot(project: &yeban_model::YebanProjectV1) -> Port {
    let view = ViewState::from_project(project).expect("工程投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), Rc::clone(&context), None, None, None);
    host::wire_input(port.ui(), Rc::clone(&context));
    port.ui().invoke_focus_shortcut_layer();
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("初始控件树");
    port
}

fn open_menu(port: &mut Port) {
    port.ui().set_dock_instrument_menu_open(true);
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("开菜单后的控件树");
    assert!(menu_is_open(port), "置 true 后菜单打开态必须为真");
    assert!(
        menu_node_present(port),
        "置 true 后控件树里必须出现 timbre-menu 节点（菜单须真实实例化）"
    );
}

#[test]
fn outside_click_closes_timbre_menu() {
    let mut port = boot(&yeban_model::samples::filled_project());
    open_menu(&mut port);
    // 点编曲区轨头：菜单之外，dock 之外。
    click(&port, "track-0-header");
    let _ = port.refresh_tree(None).expect("点外部后的控件树");
    assert!(!menu_is_open(&port), "点编曲区后音色菜单必须关闭");
    assert!(
        !menu_node_present(&port),
        "点编曲区后 timbre-menu 节点必须消失"
    );
}

#[test]
fn escape_closes_timbre_menu() {
    let mut port = boot(&yeban_model::samples::filled_project());
    open_menu(&mut port);
    port.window().key_press(Key::Escape);
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("按 Esc 后的控件树");
    assert!(!menu_is_open(&port), "按 Esc 后音色菜单必须关闭");
    assert!(
        !menu_node_present(&port),
        "按 Esc 后 timbre-menu 节点必须消失"
    );
}

#[test]
fn opening_another_dialog_closes_timbre_menu() {
    let project = demo_project();
    let mut port = boot(&project);
    // 接生产侧命令分发与鼓机对话框（生产侧由 live_surface 接线）。
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("t2016187", "test", project.clone(), 1).expect("undo session"),
    ));
    let engine = Rc::new(RefCell::new(yeban_app::engine_host::EngineHost::new()));
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(&project).expect("live 投影"),
    ));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        live_view,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    host::wire_drum_gen_dialog(port.ui(), Some(Rc::clone(&undo)));
    open_menu(&mut port);
    // 经顶部菜单同款路径打开鼓机生成对话框。
    port.ui().invoke_command_execute("open-drum-gen".into());
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("打开鼓机对话框后的控件树");
    assert!(
        port.ui().get_drum_gen_open(),
        "command-execute(open-drum-gen) 后鼓机对话框必须打开"
    );
    assert!(!menu_is_open(&port), "打开鼓机对话框后音色菜单必须关闭");
    assert!(
        !menu_node_present(&port),
        "打开鼓机对话框后 timbre-menu 节点必须消失"
    );
}
