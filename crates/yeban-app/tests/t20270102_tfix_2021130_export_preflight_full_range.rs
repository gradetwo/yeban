//! T-FIX-2021130 (ISS-MYC630XE-4DB76D): first open of the export dialog must
//! disclose the measured full-song span in the preflight line, matching the
//! range readout instead of showing the zero-length placeholder `0.000–0`.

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

fn boot(project: &yeban_model::YebanProjectV1) -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open(
        "t20270102_tfix_2021130_export_preflight_full_range",
        "ui-test",
        project.clone(),
        1,
    )
    .expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(demo_project_assets());
    let _midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    (port, undo)
}

fn wait_for_preflight(ui: &MainWindow, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
        let preflight = ui.get_export_wav_preflight().to_string();
        let measurement = ui.get_export_wav_measurement().to_string();
        if preflight.contains("预检 · 全曲") && measurement.contains("预检实测") {
            return preflight;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for measured preflight: {preflight:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn first_open_full_range_preflight_discloses_measured_span_not_zero() {
    yeban_ui_test_port::enable_event_loop_proxy();
    let project = demo_project();
    let end_seconds = yeban_app::export_wav::project_audible_end_seconds(&project)
        .expect("demo project has audible content");
    assert_eq!(end_seconds, 5.0, "demo fixture pins the 5-second span");
    let (port, _undo) = boot(&project);
    let ui = port.ui();

    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();
    let preflight = wait_for_preflight(ui, Duration::from_secs(30));
    let readout = ui.get_export_wav_range_readout().to_string();
    let expected_span = format!("全曲 0.000–{end_seconds:.3} 秒（{end_seconds:.3} 秒）");

    assert!(
        readout.starts_with(&expected_span),
        "first-open range readout must show the full span: {readout:?}"
    );
    assert!(
        preflight.contains(&expected_span),
        "first-open preflight must disclose the measured full span: {preflight:?}"
    );
    assert!(
        !preflight.contains("0.000–0 秒（0.000 秒）"),
        "first-open preflight must not show the zero-length placeholder: {preflight:?}"
    );
}
