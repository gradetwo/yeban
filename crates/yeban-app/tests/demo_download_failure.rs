//! 演示工程下载失败的可见性判据：失败必须进 `ViewState`，不得静默留在启动页。
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint::Model;
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, OpenProjectRuntime, PortOpenProject, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::{LivePort, write_artifact};
use yeban_ui_test_port::{Permission, Size};

#[test]
fn failed_demo_download_is_visible() {
    let root = std::env::temp_dir().join(format!("yeban-demo-fail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    // SAFETY: one test in this target, set before wiring/worker.
    unsafe {
        std::env::set_var(yeban_app::demo_download::CACHE_DIR_ENV, &root);
        std::env::set_var("YEBAN_DEMOS_REMOTE_BASE", "http://127.0.0.1:9");
    }
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(
        Size::new(scene.viewport_width, scene.viewport_height),
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("window");
    let ui = port.ui();
    let production = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("loop"),
    ));
    let session = UndoSession::open("demo-fail", "ui-test", project.clone(), 1).expect("session");
    let untitled = Rc::new(PortOpenProject {
        port: Rc::new(UndoPort::new(session)),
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
        yeban_app::templates::TemplateRoots::production().expect("roots"),
        yeban_app::startup_chooser::NewProjectDetails::from_project(&project),
    );
    host::open_startup_chooser(ui);
    ui.invoke_startup_category_selected(2);
    let rows = ui.get_startup_rows();
    let idx = (0..rows.row_count())
        .find(|&i| rows.row_data(i).map(|r| r.label.to_string()).as_deref() == Some("那个午后"))
        .expect("那个午后 row") as i32;
    eprintln!(
        "row idx={idx} state={}",
        ui.get_startup_demo_download_state()
    );
    ui.set_startup_selected_entry(idx);
    ui.invoke_startup_demo_selection_changed(idx);
    ui.invoke_startup_entry_activated(idx);
    eprintln!(
        "confirm open={} idx={}",
        ui.get_startup_demo_confirm_open(),
        ui.get_startup_demo_confirm_index()
    );
    ui.invoke_startup_demo_confirm_download(idx);
    eprintln!(
        "after confirm immediate state={} text={}",
        ui.get_startup_demo_download_state(),
        ui.get_startup_demo_download_progress()
    );
    assert!(
        ui.get_startup_demo_download_state() != 0,
        "immediate bar must show"
    );
    // 失败由 worker 线程送达、再由心跳定时器（50ms）排空：200ms 固定窗口在
    // Windows runner 上不够（线程启动 + ureq 建连的调度抖动），判据只认状态迁移
    // 本身，不认墙钟。带截止轮询，到时仍未落成可重试态即响亮失败。
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if ui.get_startup_demo_download_state() == 3 {
            break;
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "失败未在 10s 内由心跳定时器落成可重试的失败态：末态 state={} progress={}",
                ui.get_startup_demo_download_state(),
                ui.get_startup_demo_download_progress()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
        yeban_app::ui_scheduler::pump();
    }
    eprintln!(
        "after heartbeat state={} progress={} module={} status_text={}",
        ui.get_startup_demo_download_state(),
        ui.get_startup_demo_download_progress(),
        ui.get_module_status(),
        ui.get_module_status_text()
    );
    assert_eq!(
        ui.get_startup_demo_download_state(),
        3,
        "失败必须由心跳定时器落成可重试的失败态"
    );
    assert!(
        ui.get_startup_demo_download_progress()
            .contains("无法连接 demo 服务器"),
        "失败原因必须出现在下载条：{}",
        ui.get_startup_demo_download_progress()
    );
    assert!(
        ui.get_module_status().contains("outcome=error"),
        "失败也必须给结构化回执：{}",
        ui.get_module_status()
    );
    let image = port.window().capture().expect("截取失败态窗口");
    write_artifact("6003-demo-download-failed", &image).expect("写入失败态截图");
}
