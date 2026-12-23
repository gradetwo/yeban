//! 回归判据：编曲区走带光标本身可按下并拖动定位（不仅是标尺/标头）。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort};

#[test]
fn arrangement_playhead_drag_seeks_timeline() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("工程投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");

    let seeks: Rc<RefCell<Vec<f32>>> = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&seeks);
    port.ui().on_ruler_seek(move |x| {
        seen.borrow_mut().push(f32::from(x));
    });
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("控件树");
    let node = tree
        .find_by_id("arrangement-playhead")
        .expect("编曲区必须有走带光标 accessible-id");
    let bounds = node.bounds.expect("走带光标必须有几何");
    let cy = f64::from(bounds.height) / 2.0;
    let cx = (f64::from(bounds.width) / 2.0).max(1.0);

    port.dispatch_pointer_down("arrangement-playhead", cx, cy, PointerButton::Left)
        .expect("按在走带光标上");
    port.dispatch_pointer_move(300.0, 200.0).expect("拖动");
    port.dispatch_pointer_up(PointerButton::Left).expect("抬起");

    assert!(
        !seeks.borrow().is_empty(),
        "按住编曲区走带光标拖动必须发出 ruler-seek（回归：光标 TouchArea 命中失败）"
    );
}
