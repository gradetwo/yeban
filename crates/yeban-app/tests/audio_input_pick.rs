//! T-FIX-2015996 回归：输入设备被点选后，受控字段必须立即落到新下标；
//! 不能只写 settings.json 而让面板保持旧设备直到关面板重开。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

#[test]
fn audio_input_pick_updates_field_immediately_without_device_enumeration() {
    let settings_path = std::env::temp_dir().join(format!(
        "yeban-audio-input-pick-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&settings_path);
    // SAFETY: 本测试目标只有这一条测试，且在启动 ProductionLoop / 输入线程前设置。
    unsafe {
        std::env::set_var(yeban_app::settings::SETTINGS_PATH_ENV, &settings_path);
    }

    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let ui = port.ui();

    let production = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("生产环必须能启动"),
    ));
    let session =
        UndoSession::open("audio-input-pick", "ui-test", project, 1).expect("测试工程必须能开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_audio_settings(ui, production, undo);

    // 初始模型只有系统默认（index 0），此处把 UI 字段人为置到 1，
    // 点选 0 后字段必须由宿主立即回写；修复前它会停在 1。
    ui.set_audio_input_device_index(1);
    ui.invoke_audio_input_picked(0);
    assert_eq!(
        ui.get_audio_input_device_index(),
        0,
        "输入设备点选后 UI 字段必须同步到被点下标，不能等重开面板"
    );

    let _ = std::fs::remove_file(&settings_path);
}
