//! T-FIX-2016290 判据：`--open` 先建窗、后经 `begin_startup_open` 异步装载，
//! 进度按真实阶段（读盘/解码/核对/建视图）单调推进，失败响亮呈现；
//! 固定 0.08/0.9 + 700 ms 定时隐藏的假进度已删除。
//!
//! 运行（≥8 GB 节点）：
//! `cargo test -p yeban-app --features ui-test-port --test t2016290_open_async_progress`

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, OpenProjectRuntime, PortOpenProject, ProductionLoop, StartupOpenLoad};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

/// 占位样本先建窗（与 `run_gui --open` 同序），再接启动异步打开管线。
fn build_window_and_load() -> (LivePort<MainWindow>, StartupOpenLoad) {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let production = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("生产环必须能启动"),
    ));
    let session =
        UndoSession::open("t2016290", "ui-test", project.clone(), 1).expect("测试工程必须能开会话");
    let untitled = Rc::new(PortOpenProject {
        port: Rc::new(UndoPort::new(session)),
        production: Some(production),
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    });
    let titled: Rc<dyn OpenProjectRuntime> = untitled.clone();
    let load = host::wire_startup_open_load(port.ui(), titled, untitled);
    (port, load)
}

fn temp_project_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("yeban-t2016290-{tag}-{}.yeban", std::process::id()))
}

/// 建窗先于装载完成 + 进度单调 + 成功清遮罩：`begin_file` 同步置加载态后立即
/// 返回（装载在工作线程），轮询到的阶段分数只增不减，落盘后遮罩关闭。
#[test]
fn open_begins_after_window_built_and_progress_is_monotonic() {
    let (port, load) = build_window_and_load();
    let ui = port.ui();
    let path = temp_project_path("ok");
    let _ = std::fs::remove_file(&path);
    host::create_new_project_file(&path).expect("造一份真工程文件");

    assert!(load.begin_file(ui, path.clone()), "首开必须被接受");
    assert!(
        ui.get_open_project_loading() && ui.get_startup_open_loading(),
        "begin 同步置加载态（主遮罩 + startup 双写），窗口已在装载完成前建成"
    );

    let mut last = 0.0f32;
    while load.is_in_flight() {
        let fraction = load.progress().fraction;
        assert!(
            fraction >= last,
            "进度阶段分数必须单调推进：{last} -> {fraction}"
        );
        last = fraction;
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(load.wait(), "工作线程必须结束");
    assert!(load.apply(ui), "排空必须落一次结果");
    assert!(
        !ui.get_open_project_loading() && !ui.get_startup_open_loading(),
        "成功后遮罩必须关闭"
    );
    assert!(
        ui.get_module_status_succeeded(),
        "成功回执必须响亮呈现，module-status={}",
        ui.get_module_status()
    );
    let _ = std::fs::remove_file(&path);
}

/// 失败响亮：坏文件异步装载失败后遮罩关闭、回执为失败且带原因，占位工程不动。
#[test]
fn open_failure_is_loud_and_clears_overlay() {
    let (port, load) = build_window_and_load();
    let ui = port.ui();
    let path = temp_project_path("bad");
    std::fs::write(&path, b"not a yeban container").expect("写坏文件");

    assert!(load.begin_file(ui, path.clone()), "首开必须被接受");
    assert!(ui.get_open_project_loading(), "装载中主遮罩必须可见");
    assert!(load.wait(), "工作线程必须结束");
    assert!(load.apply(ui), "排空必须落一次结果");
    assert!(
        !ui.get_open_project_loading() && !ui.get_startup_open_loading(),
        "失败后遮罩必须关闭（不靠定时器）"
    );
    assert!(
        !ui.get_module_status_succeeded() && !ui.get_module_status().is_empty(),
        "失败必须响亮回执，module-status={}",
        ui.get_module_status()
    );
    let _ = std::fs::remove_file(&path);
}

/// 假进度删除钉：`main.rs` 不得再有固定 0.08/0.9 进度与 700 ms 定时隐藏，
/// 且 `--open` 占位建窗后走 `wire_startup_open_load` + `begin_file`。
#[test]
fn main_rs_has_no_fake_open_progress() {
    let main_rs = include_str!("../src/main.rs");
    assert!(
        !main_rs.contains("set_open_project_progress(0.08)")
            && !main_rs.contains("set_open_project_progress(0.9)"),
        "固定假进度 0.08/0.9 必须删除"
    );
    assert!(
        !main_rs.contains("from_millis(700)"),
        "700 ms 定时隐藏假进度必须删除"
    );
    assert!(
        main_rs.contains("wire_startup_open_load") && main_rs.contains("begin_file"),
        "--open 必须复用启动异步打开管线"
    );
}
