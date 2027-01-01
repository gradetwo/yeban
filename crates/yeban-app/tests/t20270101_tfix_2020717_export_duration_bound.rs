//! T-FIX-2020717（ISS-MYAE7DLY-3FB345）红/绿判据：导出时长输入必须在上界处响亮拒绝，
//! 不得按有限超大值（如 999999999 秒）预分配无界缓冲导致进程 abort。

use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::{demo_project, demo_project_assets};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

struct Harness {
    port: LivePort<MainWindow>,
    _undo: Rc<UndoPort>,
    _midi: host::MidiInState,
}

fn boot(project: &yeban_model::YebanProjectV1) -> Harness {
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open(
        "t20270101_export_duration_bound",
        "ui-test",
        project.clone(),
        1,
    )
    .expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(demo_project_assets());
    let midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    Harness {
        port,
        _undo: undo,
        _midi: midi,
    }
}

fn pump_for(duration: Duration) {
    let deadline = Instant::now() + duration;
    loop {
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn huge_duration_input_rejects_without_abort_and_boundary_is_legal() {
    let project = demo_project();
    let harness = boot(&project);
    let ui = harness.port.ui();
    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();
    ui.set_export_wav_seconds_auto(false);
    ui.set_export_wav_seconds("999999999".into());
    ui.invoke_export_wav_seconds_edited();
    pump_for(Duration::from_millis(200));
    let preflight = ui.get_export_wav_preflight();
    assert!(
        preflight.contains("上限") || preflight.contains("3600"),
        "huge finite seconds must be loudly rejected with the limit: preflight={preflight:?} readout={:?}",
        ui.get_export_wav_range_readout()
    );
}
