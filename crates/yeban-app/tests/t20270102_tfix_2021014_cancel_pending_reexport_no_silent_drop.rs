//! T-FIX-2021014（ISS-MYBMJ4NT-0446A1）：WAV 导出取消受理后的收尾窗口内
//! 再次点击同路径导出，不得被静默吞掉：必须在对话框预检行、模块状态与
//! toast 同步给出「已排队，正在取消导出…」披露，并保持旧 worker 在途态；
//! 旧 worker 终局后由终局回调按排队标志自动重开导出。
//!
//! 红→绿：取消已受理（cancelling=true + 测试钩子注入在途 worker）后以
//! 真实指针点击导出按钮。旧实现只写后台 toast（被模态对话框遮住）且不更新
//! 对话框预检行 → 断言「排队/正在取消/请稍候」失败；新实现同步更新预检行
//! 与状态 → 通过。
//!
//! 运行：cargo test -p yeban-app --features ui-test-port --test t20270102_tfix_2021014_cancel_pending_reexport_no_silent_drop

use std::rc::Rc;

use slint::platform::PointerEventButton;
use slint::{ComponentHandle, LogicalPosition};
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::cli::Language;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::demo_project_assets;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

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
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open("t20270102_tfix_2021014", "ui-test", project, 1).expect("undo");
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

fn node_center(port: &mut Port, id: &str) -> Option<(f32, f32)> {
    port.window().request_redraw();
    port.refresh_tree(None)
        .expect("control tree")
        .iter()
        .find(|node| node.id == id)
        .and_then(|node| node.bounds)
        .map(|b| {
            (
                b.x as f32 + b.width as f32 / 2.0,
                b.y as f32 + b.height as f32 / 2.0,
            )
        })
}

fn click(port: &mut Port, x: f32, y: f32) {
    let pos = LogicalPosition::new(x, y);
    port.window().pointer_down(pos, PointerEventButton::Left);
    port.window().pointer_up(pos, PointerEventButton::Left);
}

#[test]
fn cancel_tail_export_click_is_queued_and_visibly_disclosed_not_swallowed() {
    let mut h = boot();
    let ui_weak = h.port.ui().as_weak();
    let ui = ui_weak.upgrade().expect("ui handle");
    ui.set_export_wav_open(true);
    ui.set_export_wav_exporting(true);
    ui.set_export_wav_progress(0);
    let target = std::env::temp_dir().join(format!("yeban-t2021014-{}.wav", std::process::id()));
    ui.set_export_wav_path(target.to_string_lossy().into_owned().into());
    ui.set_export_wav_path_auto(false);
    ui.set_export_wav_seconds("1".into());
    host::arm_wav_export_cancel_for_test();

    let (cancel_x, cancel_y) =
        node_center(&mut h.port, "export-wav-cancel-button").expect("取消按钮可见可点");
    click(&mut h.port, cancel_x, cancel_y);
    assert!(ui.get_export_wav_cancelling(), "点击取消后必须进入收尾态");
    let cancelling_preflight = ui.get_export_wav_preflight();
    assert!(
        cancelling_preflight.contains("正在取消"),
        "取消受理后预检行应显示正在取消，实际：{cancelling_preflight}"
    );

    // 收尾窗口内立即再次点击同路径导出（对应 nightly g71a9fab 约 70ms 重击）。
    let (run_x, run_y) =
        node_center(&mut h.port, "export-wav-run-button").expect("导出按钮可见可点");
    click(&mut h.port, run_x, run_y);

    let preflight = ui.get_export_wav_preflight();
    assert!(
        preflight.contains("排队")
            && preflight.contains("正在取消")
            && preflight.contains("请稍候"),
        "取消收尾期再次点击导出必须在对话框内可见披露排队，实际预检行：{preflight}"
    );
    let status = ui.get_module_status_text();
    assert!(
        status.contains("排队"),
        "模块状态必须同步披露排队重导出，实际：{status}"
    );
    let toast = ui.get_toast_message();
    assert!(
        toast.contains("排队"),
        "toast 也必须同步披露排队重导出，实际：{toast}"
    );

    // 旧 worker 仍在收手：不得假终局/假启动新导出，也不得吞掉点击后的状态。
    assert!(
        ui.get_export_wav_exporting() && ui.get_export_wav_cancelling(),
        "排队期间旧导出仍处于取消收尾态（exporting/cancelling 保持 true）"
    );
    assert_eq!(ui.get_export_wav_progress(), 0, "旧进度不得被提前复位");
    assert!(
        host::wav_export_in_flight(),
        "在途标志保持 true 直到终局回调"
    );
    assert!(
        host::cancel_wav_export(),
        "旧 worker 取消令牌必须仍可读且幂等"
    );

    // 清场：模拟 worker 终局复位（同 scheduled 回调顺序），避免污染同进程其他判据。
    host::reset_wav_export_in_flight_for_test();
    ui.set_export_wav_cancelling(false);
    ui.set_export_wav_exporting(false);
    ui.set_export_wav_progress(-1);
}
