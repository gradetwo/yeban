//! T-FIX-2019601 回归（2019547 F6）：「选择工程」面板点页签后 Esc 失效。
//!
//! - 前提：Esc 只由 startup-trap FocusScope 处理，键盘焦点不在面板子树内
//!   （点 TouchArea 页签不送焦、分类切换销毁旧子树）时 Esc 无人接收。
//! - 修复：页签点击后焦点落到该页签控件，列表行选中后焦点落到确认按钮
//!   （复用既有 focus-control 唯一落点）；搜索框获焦时 Esc 冒泡到 trap。
//! - 判据：真实 MainWindow + LivePort 指针/按键派发，逐页签、列表选中、
//!   搜索框获焦三态按 Esc 均取消；Tab/方向键陷阱循环不回退。
//!
//! 运行（大内存节点；本机内存门禁下不编译 yeban-app 测试目标）：
//! `cargo test -p yeban-app --features ui-test-port --test t2019601_startup_chooser_escape`

use std::cell::Cell;
use std::rc::Rc;

use slint::{ComponentHandle as _, ModelRc, VecModel};
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::{MainWindow, StartupChooserRow};
use yeban_ui_test_port::port::KeyCode;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1600, 1000);

fn recent_row() -> StartupChooserRow {
    StartupChooserRow {
        kind: 2,
        label: "夜半 工程".into(),
        detail: "测试 目录".into(),
        genre: String::new().into(),
        bpm_label: String::new().into(),
        size_label: String::new().into(),
        details: String::new().into(),
        detail_rows: ModelRc::new(VecModel::from(Vec::new())),
        details_height: 0.0,
        details_height_compact: 0.0,
        details_enabled: false,
        entry_index: 0,
        enabled: true,
        has_cover: false,
        cover: slint::Image::default(),
        cover_tint: slint::Color::from_rgb_u8(0, 0, 0),
        cover_initial: String::new().into(),
        cover_error: String::new().into(),
        backup_available: false,
        download_state: 0,
        download_progress: String::new().into(),
    }
}

/// 活窗口 + 最小选择器接线（分类切换落属性、取消关面板并计数）。
fn build_port(cancels: Rc<Cell<i32>>) -> LivePort<MainWindow> {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let ui = port.ui();
    let weak = ui.as_weak();
    ui.on_startup_category_selected(move |category| {
        if let Some(ui) = weak.upgrade() {
            ui.set_startup_category(category);
            ui.set_startup_selected_entry(-1);
        }
    });
    let weak = ui.as_weak();
    ui.on_startup_cancel(move || {
        cancels.set(cancels.get() + 1);
        if let Some(ui) = weak.upgrade() {
            ui.set_startup_chooser_open(false);
        }
    });
    ui.on_startup_demo_selection_changed(|_| {});
    ui.set_startup_rows(ModelRc::new(VecModel::from(vec![recent_row()])));
    port
}

fn open_chooser(port: &mut LivePort<MainWindow>) {
    {
        let ui = port.ui();
        ui.set_startup_category(0);
        ui.set_startup_selected_entry(-1);
        host::open_startup_chooser(ui);
    }
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热选择器绘制");
    port.refresh_tree(None).expect("重抓控件树");
    let ui = port.ui();
    assert!(ui.get_startup_chooser_open(), "选择器必须已打开");
    assert_eq!(
        ui.get_startup_focused_control(),
        0,
        "打开后焦点必须在确认按钮"
    );
}

fn click(port: &mut LivePort<MainWindow>, element_id: &str) {
    let bounds = port
        .tree()
        .find_by_id(element_id)
        .and_then(|node| node.bounds)
        .unwrap_or_else(|| panic!("{element_id} 必须在控件树里"));
    port.dispatch_pointer_down(
        element_id,
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
        PointerButton::Left,
    )
    .unwrap_or_else(|_| panic!("按下 {element_id}"));
    port.dispatch_pointer_up(PointerButton::Left)
        .unwrap_or_else(|_| panic!("松开 {element_id}"));
    port.window().request_redraw();
    let _ = port.window().capture().expect("点击后重绘");
    port.refresh_tree(None).expect("点击后重抓控件树");
}

fn press_escape_and_assert_closed(
    port: &mut LivePort<MainWindow>,
    cancels: &Rc<Cell<i32>>,
    state: &str,
) {
    let before = cancels.get();
    port.dispatch_key_press(KeyCode::Escape)
        .expect("注入 Escape");
    assert_eq!(cancels.get(), before + 1, "{state} 按 Esc 必须取消面板");
    assert!(
        !port.ui().get_startup_chooser_open(),
        "{state} 按 Esc 后面板必须关闭"
    );
}

/// 修复腿：逐页签点击后焦点落到该页签，Esc 取消（演示/最近/模板全覆盖）。
#[test]
fn escape_cancels_after_each_tab_click() {
    let cancels = Rc::new(Cell::new(0));
    let mut port = build_port(Rc::clone(&cancels));
    for (element_id, category, control) in [
        ("startup-nav-recent", 1, 2),
        ("startup-nav-demos", 2, 3),
        ("startup-nav-factory", 3, 4),
        ("startup-nav-user", 4, 5),
        ("startup-nav-new", 0, 1),
    ] {
        open_chooser(&mut port);
        click(&mut port, element_id);
        assert_eq!(
            port.ui().get_startup_category(),
            category,
            "点 {element_id} 必须切到分类 {category}"
        );
        assert_eq!(
            port.ui().get_startup_focused_control(),
            control,
            "点 {element_id} 后键盘焦点必须落在该页签控件，否则 Esc 无人接收"
        );
        press_escape_and_assert_closed(&mut port, &cancels, element_id);
    }
}

/// 修复腿：列表行选中后焦点落到确认按钮，Esc 取消。
#[test]
fn escape_cancels_after_list_row_selected() {
    let cancels = Rc::new(Cell::new(0));
    let mut port = build_port(Rc::clone(&cancels));
    open_chooser(&mut port);
    click(&mut port, "startup-nav-recent");
    click(&mut port, "startup-row-0");
    assert_eq!(
        port.ui().get_startup_selected_entry(),
        0,
        "点列表行必须选中该条目"
    );
    assert_eq!(
        port.ui().get_startup_focused_control(),
        0,
        "选中列表行后键盘焦点必须落在确认按钮，否则 Esc 无人接收"
    );
    press_escape_and_assert_closed(&mut port, &cancels, "列表选中");
}

/// 守卫腿：搜索框获焦时 Esc 冒泡到 trap 取消（修复前亦应绿）。
#[test]
fn escape_cancels_while_search_focused() {
    let cancels = Rc::new(Cell::new(0));
    let mut port = build_port(Rc::clone(&cancels));
    open_chooser(&mut port);
    click(&mut port, "startup-nav-recent");
    click(&mut port, "startup-chooser-search-field");
    press_escape_and_assert_closed(&mut port, &cancels, "搜索框获焦");
}

/// 守卫腿：Tab/方向键陷阱循环不回退（确认 → 新建页签 → 最近页签）。
#[test]
fn tab_and_arrow_trap_cycle_unchanged() {
    let cancels = Rc::new(Cell::new(0));
    let mut port = build_port(Rc::clone(&cancels));
    open_chooser(&mut port);
    port.dispatch_key_press(KeyCode::Tab).expect("注入 Tab");
    assert_eq!(
        port.ui().get_startup_focused_control(),
        1,
        "Tab 必须从确认按钮进到新建页签"
    );
    port.dispatch_key_press(KeyCode::ArrowDown)
        .expect("注入 ArrowDown");
    assert_eq!(
        port.ui().get_startup_focused_control(),
        2,
        "方向键必须沿陷阱环前进到最近页签"
    );
    press_escape_and_assert_closed(&mut port, &cancels, "陷阱环内");
}
