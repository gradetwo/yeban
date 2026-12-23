//! 回归判据：Transport → Locate to Bar...（`transport-locate`）进入时间码编辑后，
//! 键入 `060.01.000` 回车必须把走带定位到第 60 小节（(60-1)*3840 tick）。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::SharedProject;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{KeyCode, Permission, PointerButton, Size, UiTestPort};

#[test]
fn locate_to_bar_enter_commits_timecode_seek() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("工程投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    let shared = SharedProject::new(project.clone());
    host::wire_timecode_commit(port.ui(), Rc::clone(&engine), Some(shared));

    // 走菜单命令同一条路：transport-locate 进入时间码编辑。
    port.ui().invoke_enter_transport_locate();
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("控件树");
    let node = tree
        .find_by_id("transport-timecode-field")
        .expect("进入编辑后 transport-timecode-field 必须出现在控件树中");
    let bounds = node.bounds.expect("输入框必须有几何");
    let (cx, cy) = (
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
    );
    port.dispatch_pointer_down("transport-timecode-field", cx, cy, PointerButton::Left)
        .expect("按下输入框");
    port.dispatch_pointer_up(PointerButton::Left).expect("抬起");

    for ch in "060.01.000".chars() {
        port.dispatch_key_press(KeyCode::Character(ch))
            .expect("键入字符");
    }
    port.dispatch_key_press(KeyCode::Return).expect("回车提交");
    port.window().request_redraw();
    let after = port.refresh_tree(None).expect("提交后控件树");

    // 无头 EngineHost 没有引擎事件环，无法读取定位后的走带位置；这里钉住
    // 界面提交路径：回车必须被输入框接受并结束编辑，且草稿不得因拼接旧值
    // 被判为「时间码无效」（回归前草稿是 001.01.060.01.000000）。
    assert!(
        after.find_by_id("transport-timecode-field").is_none(),
        "回车后必须结束时间码编辑（输入框退出可见）"
    );
    let status = port.ui().get_module_status_text().to_string();
    assert!(
        !status.contains("时间码无效"),
        "060.01.000 不得因拼接旧读数而被判无效: {status}"
    );
}
