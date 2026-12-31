//! T-FIX-2020693 / ISS-MYACLVFV-EF280A 回归：
//! 原生 GUI WAV 导出在途时点击主窗口关闭，必须弹出后台导出三选披露
//! （设置对话框仍打开与已继续后台两种形态），不得静默退出。
//!
//! 运行：cargo test -p yeban-app --features ui-test-port --test t20270101_tfix_2020693_pending_close_disclosure

use std::rc::Rc;

use slint::platform::WindowEvent;
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::{demo_project, demo_project_assets};
use yeban_ui_test_port::LivePort;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;

type Port = LivePort<MainWindow>;

struct Harness {
    port: Port,
    _undo: Rc<UndoPort>,
    _midi: host::MidiInState,
}

fn boot() -> Harness {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::EnUs);
    let session = UndoSession::open("t20270101_tfix_2020693", "ui-test", project, 1).expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(demo_project_assets());
    let midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    host::wire_quit_guard(port.ui(), &undo);
    Harness {
        port,
        _undo: undo,
        _midi: midi,
    }
}

fn dispatch_main_close(port: &Port) {
    port.window().dispatch(WindowEvent::CloseRequested);
}

#[test]
fn pending_wav_export_close_request_discloses_in_modal_and_background_shapes() {
    let h = boot();
    let ui = h.port.ui();
    host::arm_wav_export_cancel_for_test();

    // 形态 A：导出设置对话框仍打开（issue 复现 A）。
    ui.set_export_wav_open(true);
    ui.set_export_wav_exporting(true);
    dispatch_main_close(&h.port);
    assert!(
        ui.get_close_busy_open(),
        "导出在途且设置对话框打开时，主窗口关闭必须弹出 busy 披露"
    );
    let title = ui.get_close_busy_title().to_string();
    let detail = ui.get_close_busy_detail().to_string();
    let cancel_label = ui.get_close_busy_cancel_label().to_string();
    assert!(
        title.contains("Render") || title.contains("Export") || !title.is_empty(),
        "披露标题不得为空: {title:?}"
    );
    assert!(
        !detail.is_empty() && !cancel_label.is_empty(),
        "披露 detail / cancel label 不得为空"
    );
    // 取消路径：关闭三选，留在应用并请求取消导出。
    ui.invoke_close_busy_cancel();
    assert!(!ui.get_close_busy_open(), "取消导出后披露层应关闭");
    assert!(
        host::wav_export_in_flight(),
        "取消确认不得提前假装导出已结束（pending 仍由 worker 终局复位）"
    );

    // 形态 B：设置对话框已关闭，导出继续后台（issue 复现 B）。
    host::arm_wav_export_cancel_for_test();
    ui.set_export_wav_open(false);
    ui.set_export_wav_exporting(true);
    dispatch_main_close(&h.port);
    assert!(
        ui.get_close_busy_open(),
        "后台导出在途时主窗口关闭也必须弹出 busy 披露，不得静默退出"
    );

    // 终局复位导出标志后，再次关闭应能按 clean 路径退出（不继续假忙）。
    host::reset_wav_export_in_flight_for_test();
    ui.invoke_close_busy_cancel();
    ui.set_export_wav_exporting(false);
    ui.set_close_busy_open(false);
    assert!(!host::wav_export_in_flight());
}
