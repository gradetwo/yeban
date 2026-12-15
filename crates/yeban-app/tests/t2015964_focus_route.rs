//!! T-FIX-2015964 回归：浏览器搜索框聚焦后，同键/Esc 仍能关闭；
//! 点击轨道头必须把键盘焦点交还快捷键层。
//! 用 LivePort 真发指针/键盘事件，走 Slint 的焦点链，而不是直接调 host 函数。

use std::cell::RefCell;
use std::rc::Rc;

use slint::LogicalPosition;
use slint::platform::{Key, PointerEventButton};
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

fn chord(port: &LivePort<yeban_app::ui::MainWindow>, ch: char) {
    // 命令键平台二选一：macOS 为 Cmd，其余为 Ctrl。
    let command = if cfg!(target_os = "macos") {
        Key::Meta
    } else {
        Key::Control
    };
    port.window().key_press(command);
    port.window().key_press(Key::Shift);
    port.window().type_char(ch);
    port.window().key_release(Key::Shift);
    port.window().key_release(command);
    port.window().request_redraw();
}

fn click(port: &LivePort<yeban_app::ui::MainWindow>, id: &str) {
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

#[test]
fn browser_search_does_not_trap_toggle_escape_or_canvas_focus() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), Rc::clone(&context), None, None, None);
    host::wire_input(port.ui(), Rc::clone(&context));
    port.ui().set_show_left_inspector(false);
    port.ui().invoke_focus_shortcut_layer();
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("初始控件树");

    // 同键打开。
    chord(&port, 'b');
    assert!(
        port.ui().get_show_left_inspector(),
        "Ctrl+Shift+B 必须打开左栏"
    );
    assert_eq!(port.ui().get_left_panel_tab().as_str(), "browser");
    let _ = port.refresh_tree(None).expect("打开后的控件树");

    // 点搜索框：焦点进入文本域，宿主键盘层让位。
    click(&port, "browser-search-input");
    assert!(
        port.ui().get_sidebar_search_focused(),
        "点击后搜索框必须真的拿到焦点"
    );
    port.window().type_char('9');
    port.window().type_char('0');
    port.window().type_char('9');
    port.window().request_redraw();
    assert_eq!(
        port.ui().get_sidebar_search().as_str(),
        "909",
        "搜索框仍必须能正常输入"
    );

    // 搜索框聚焦时按同键：全局命令被吞掉（T-FIX-2019625 F6 策略表口径），
    // 浏览器保持打开、既不执行也不把 b 写进搜索词。关闭走 Esc。
    chord(&port, 'b');
    assert!(
        port.ui().get_show_left_inspector(),
        "搜索框聚焦时 Ctrl+Shift+B 必须被 ConsumedByIme 吞掉，不得关闭浏览器"
    );
    assert_eq!(
        port.ui().get_sidebar_search().as_str(),
        "909",
        "被吞掉的全局命令不得污染搜索词"
    );

    // 再点搜索、按 Esc：关闭并还焦点。
    click(&port, "browser-search-input");
    assert!(port.ui().get_show_left_inspector());
    let _ = port.refresh_tree(None).expect("二次打开的控件树");
    click(&port, "browser-search-input");
    assert!(port.ui().get_sidebar_search_focused());
    port.window().key_press(Key::Escape);
    port.window().request_redraw();
    assert!(
        !port.ui().get_show_left_inspector(),
        "搜索框聚焦时 Esc 必须关闭浏览器"
    );

    // 再开、点轨道头：键盘焦点回画布，随后的 Esc 仍能关。
    chord(&port, 'b');
    assert!(port.ui().get_show_left_inspector());
    let _ = port.refresh_tree(None).expect("三次打开的控件树");
    click(&port, "browser-search-input");
    assert!(port.ui().get_sidebar_search_focused());
    let _ = port.refresh_tree(None).expect("轨道头控件树");
    click(&port, "track-0-header");
    assert!(
        port.ui().get_shortcut_layer_focused(),
        "点轨道头后快捷键层必须重新获得焦点"
    );
    port.window().key_press(Key::Escape);
    port.window().request_redraw();
    assert!(
        !port.ui().get_show_left_inspector(),
        "点轨道头恢复焦点后 Esc 仍必须关闭浏览器"
    );
}
