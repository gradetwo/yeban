//! T-FIX-2015999 回归：点击「创建新工程」后，进度/禁用状态必须同步落地，
//! 不能把 1 秒级建工程工作放在状态更新之前导致界面像“没点上”。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, OpenProjectRuntime, PortOpenProject, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

#[test]
fn create_new_project_sets_progress_state_before_heavy_work() {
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
    let session = UndoSession::open("startup-create", "ui-test", project.clone(), 1)
        .expect("测试工程必须能开会话");
    let undo = Rc::new(UndoPort::new(session));
    let untitled = Rc::new(PortOpenProject {
        port: undo,
        production: Some(production),
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    });
    let titled: Rc<dyn OpenProjectRuntime> = untitled.clone();
    host::wire_startup_chooser(
        ui,
        Rc::new(yeban_app::file_picker::NativeFilePicker),
        titled,
        untitled,
        yeban_app::templates::TemplateRoots::production().expect("测试模板根"),
        yeban_app::startup_chooser::NewProjectDetails::from_project(&project),
    );
    host::open_startup_chooser(ui);

    let started = Instant::now();
    ui.invoke_startup_new_project();
    let elapsed = started.elapsed();
    println!("startup-creating 置位耗时: {elapsed:?}");
    assert!(
        ui.get_startup_creating(),
        "点击后必须同步进入创建中状态；不能等重活做完才显示"
    );
    assert!(
        elapsed < Duration::from_millis(200),
        "创建中状态必须在 200 ms 内落地，实测 {elapsed:?}"
    );
}
