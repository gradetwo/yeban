//! T-FIX-2020689：GUI WAV 导出点击 Cancel 后，UI 必须在 ≤50ms 内给出可见确认
//! （Cancel 按钮即时隐藏 + 预检行“正在取消导出…”），不得等渲染/写盘 worker 收手
//! 才通过 exporting=false 让按钮消失；同时 exporting/pending 不得提前复位。
//!
//! 判据用真实 Slint UI 回调 + 真实指针点击；worker 在途态用测试钩子注入
//! （不启动渲染线程、不读盘），这样确认时延只取决于 UI 线程，旧实现因按钮
//! 仍绑定 `root.exporting` 会保持可见 → 红，新实现 cancelling=true 立即可见消失 → 绿。
//!
//! 运行：cargo test -p yeban-app --features ui-test-port --test t20270101_tfix_2020689_cancel_confirm_latency

use std::rc::Rc;
use std::time::{Duration, Instant};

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

const CONFIRM_BUDGET: Duration = Duration::from_millis(50);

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
    let session = UndoSession::open("t20270101_tfix_2020689", "ui-test", project, 1).expect("undo");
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

fn cancel_button_bounds(port: &mut Port) -> Option<(f32, f32, f32, f32)> {
    port.window().request_redraw();
    port.refresh_tree(None)
        .expect("control tree")
        .iter()
        .find(|node| node.id == "export-wav-cancel-button")
        .and_then(|node| node.bounds)
        .map(|b| (b.x as f32, b.y as f32, b.width as f32, b.height as f32))
}

#[test]
fn cancel_visible_confirmation_within_50ms_and_pending_stays_until_terminal() {
    let mut h = boot();
    let ui_weak = h.port.ui().as_weak();
    let ui = ui_weak.upgrade().expect("ui handle");
    ui.set_export_wav_open(true);
    ui.set_export_wav_exporting(true);
    ui.set_export_wav_progress(0);
    host::arm_wav_export_cancel_for_test();
    let shot_dir = std::env::var_os("T2020689_SHOT_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &shot_dir {
        std::fs::create_dir_all(dir).expect("create screenshot dir");
        if let Ok(png) = h.port.capture_png() {
            std::fs::write(dir.join("cancel_before.png"), png).expect("write before png");
        }
    }

    let bounds = cancel_button_bounds(&mut h.port)
        .expect("导出中 Cancel 按钮必须可见可点（T-FIX-2016747：令牌已装入）");
    let x = bounds.0 + bounds.2 / 2.0;
    let y = bounds.1 + bounds.3 / 2.0;

    let started = Instant::now();
    let pos = LogicalPosition::new(x, y);
    h.port.window().pointer_down(pos, PointerEventButton::Left);
    h.port.window().pointer_up(pos, PointerEventButton::Left);
    let callback_latency = started.elapsed();

    // 1) 同一 UI 回调同步置确认态：按钮隐藏 + 预检行立即显示“正在取消…”。
    assert!(
        ui.get_export_wav_cancelling(),
        "点击 Cancel 后 UI 必须立即进入 cancelling 确认态"
    );
    assert_eq!(
        cancel_button_bounds(&mut h.port),
        None,
        "点击 Cancel 后按钮必须立即隐藏（旧路径等 exporting=false 才隐藏 → 红）"
    );
    let preflight = ui.get_export_wav_preflight();
    assert!(
        preflight.contains("正在取消"),
        "预检行必须立即给出可见的取消确认文案，实际：{preflight}"
    );
    assert!(
        callback_latency <= CONFIRM_BUDGET,
        "Cancel 点击→可见确认时延 {:?} 超过 {:?}",
        callback_latency,
        CONFIRM_BUDGET
    );

    if let Some(dir) = &shot_dir
        && let Ok(png) = h.port.capture_png()
    {
        std::fs::write(dir.join("cancel_after.png"), png).expect("write after png");
    }

    // 2) pending 不提前复位：worker 终局前 exporting/progress 保持，禁止假成功再开一次导出。
    assert!(
        ui.get_export_wav_exporting(),
        "worker 未收手前 exporting/pending 必须保持 true"
    );
    assert_eq!(
        ui.get_export_wav_progress(),
        0,
        "worker 未收手前进度值不得被复位"
    );
    assert!(host::cancel_wav_export(), "在途取消令牌必须仍可读且幂等");

    // 清场：模拟 worker 终局复位（同 scheduled 回调顺序），避免污染同进程其他判据。
    host::reset_wav_export_in_flight_for_test();
    ui.set_export_wav_cancelling(false);
    ui.set_export_wav_exporting(false);
    ui.set_export_wav_progress(-1);
}
