//! T-FIX-2021101（ISS-MYC1BCXL-CF471C）：WAV 导出取消后立即同路径重导，
//! 新导出进入 pending 时实测行不得残留上次取消文案；覆盖确认弹层显示与
//! 取消回空闲时也不得残留旧取消实测文案。
//!
//! 红→绿：真实异步 WAV 导出（demo 工程、120 秒、16-bit 单声道）取消到终态后
//! 立即重导并同步读取 `export-wav-measurement`；旧实现只改预检/结果行，实测行
//! 仍为「未测出（导出已取消，未写入目标文件）」→ 红；修复在新一次导出 pending、
//! 覆盖确认弹出及覆盖取消清空任务结果行 → 绿。

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::ComponentHandle;
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::cli::Language;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::demo_project_assets;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

const CANCEL_MARKER_ZH: &str = "未测出（导出已取消，未写入目标文件）";

struct Harness {
    port: LivePort<MainWindow>,
    _undo: Rc<UndoPort>,
    _midi: host::MidiInState,
}

fn lock_and_enable_proxy() -> std::sync::MutexGuard<'static, ()> {
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    yeban_ui_test_port::enable_event_loop_proxy();
    guard
}

fn pump_for(duration: Duration) {
    let start = Instant::now();
    while start.elapsed() < duration {
        std::thread::sleep(Duration::from_millis(5));
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270102-2021101-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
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
    let session = UndoSession::open("t20270102_tfix_2021101", "ui-test", project, 1).expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(demo_project_assets());
    let midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    pump_for(Duration::from_millis(40));
    Harness {
        port,
        _undo: undo,
        _midi: midi,
    }
}

/// 动态披露行在空文案时可能从无障碍树隐藏：缺节点等价于已清空。
fn node_value(port: &mut LivePort<MainWindow>, id: &str) -> String {
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("control tree");
    tree.find_by_id(id)
        .map(|node| node.value.clone().unwrap_or_else(|| node.label.clone()))
        .unwrap_or_default()
}

fn wait_until(mut check: impl FnMut() -> bool, label: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
        if check() {
            pump_for(Duration::from_millis(30));
            return;
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for {label}; in_flight={}",
                host::wav_export_in_flight()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn configure_export(ui: &MainWindow, target: &Path) {
    ui.set_export_wav_open(true);
    ui.set_export_wav_path(target.to_string_lossy().into_owned().into());
    ui.set_export_wav_path_auto(false);
    ui.set_export_wav_format("wav".into());
    ui.set_export_wav_sample_rate("auto".into());
    ui.set_export_wav_bit_depth("16".into());
    ui.set_export_wav_channels("1".into());
    ui.set_export_wav_limiter(false);
    ui.set_export_wav_seconds("120".into());
    ui.set_export_wav_seconds_auto(false);
    ui.set_module_status("".into());
}

fn cancel_and_wait_terminal(h: &mut Harness, lang_marker: &str) {
    let ui = h.port.ui().as_weak().upgrade().expect("ui");
    ui.invoke_cancel_export_wav();
    wait_until(
        || {
            let ui = h.port.ui();
            !host::wav_export_in_flight()
                && !ui.get_export_wav_exporting()
                && !ui.get_export_wav_cancelling()
                && ui.get_module_status().contains("outcome=cancelled")
        },
        "cancelled terminal",
        Duration::from_secs(30),
    );
    let measurement = node_value(&mut h.port, "export-wav-measurement");
    assert!(
        measurement.contains(lang_marker),
        "cancelled terminal must show the cancelled measurement marker, got: {measurement}"
    );
}

#[test]
fn canceled_export_measurement_is_cleared_on_reexport_and_overwrite_idle() {
    let _guard = lock_and_enable_proxy();
    host::reset_wav_export_in_flight_for_test();
    let mut h = boot();
    let dir = scratch_dir("stale-measurement");
    let target = dir.join("imm1.wav");
    {
        let ui = h.port.ui();
        configure_export(ui, &target);
        ui.invoke_export_wav();
    }
    wait_until(
        || host::wav_export_in_flight() && h.port.ui().get_export_wav_exporting(),
        "first export pending",
        Duration::from_secs(5),
    );
    pump_for(Duration::from_millis(40));
    cancel_and_wait_terminal(&mut h, CANCEL_MARKER_ZH);

    let mut failures: Vec<String> = Vec::new();

    // 1) 取消后立即同路径重导：进入新 pending 时实测行必须立刻清掉旧取消文案。
    {
        let ui = h.port.ui();
        ui.set_module_status("".into());
        ui.invoke_export_wav();
    }
    wait_until(
        || h.port.ui().get_export_wav_exporting() && h.port.ui().get_export_wav_progress() >= 1,
        "re-export progress >= 1%",
        Duration::from_secs(10),
    );
    let pending_progress = h.port.ui().get_export_wav_progress();
    let pending_exporting = h.port.ui().get_export_wav_exporting();
    let pending_preflight = node_value(&mut h.port, "export-wav-preflight");
    let pending_measurement = node_value(&mut h.port, "export-wav-measurement");
    let pending_result = node_value(&mut h.port, "export-wav-result");
    eprintln!(
        "re-export pending: exporting={pending_exporting} progress={pending_progress}% preflight={pending_preflight:?} measurement={pending_measurement:?} result={pending_result:?}"
    );
    if !pending_exporting || !host::wav_export_in_flight() {
        failures.push(format!(
            "re-export must enter pending; exporting={pending_exporting} in_flight={}",
            host::wav_export_in_flight()
        ));
    }
    if !pending_preflight.contains("正在测量") {
        failures.push(format!(
            "re-export pending preflight must show measuring, got: {pending_preflight}"
        ));
    }
    if pending_measurement.contains(CANCEL_MARKER_ZH) {
        failures.push(format!(
            "new export pending must clear stale cancelled measurement, got: {pending_measurement}"
        ));
    }
    if !pending_measurement.trim().is_empty()
        && !pending_measurement.contains("正在测量")
        && !pending_measurement.contains("待测")
    {
        failures.push(format!(
            "new export pending measurement must be clearing/measuring state, got: {pending_measurement}"
        ));
    }
    if !pending_result.trim().is_empty() {
        failures.push(format!(
            "new export pending result must be empty, got: {pending_result}"
        ));
    }

    // 清场：取消第二次导出，回到已知的取消终态，供覆盖确认场景复用。
    cancel_and_wait_terminal(&mut h, CANCEL_MARKER_ZH);

    // 2) 同路径已有目标文件时再次点导出：覆盖确认弹层出现即清旧取消实测；
    //    在弹层点「取消」回到空闲态也不得残留旧取消实测文案。
    std::fs::write(&target, b"existing").expect("seed existing target");
    {
        let ui = h.port.ui();
        ui.set_module_status("".into());
        ui.invoke_export_wav();
    }
    assert!(
        h.port.ui().get_export_wav_overwrite_prompt(),
        "existing target must open overwrite prompt"
    );
    let prompt_measurement = node_value(&mut h.port, "export-wav-measurement");
    let prompt_result = node_value(&mut h.port, "export-wav-result");
    eprintln!("overwrite prompt: measurement={prompt_measurement:?} result={prompt_result:?}");
    if prompt_measurement.contains(CANCEL_MARKER_ZH) {
        failures.push(format!(
            "overwrite prompt must clear stale cancelled measurement, got: {prompt_measurement}"
        ));
    }
    if !prompt_result.trim().is_empty() {
        failures.push(format!(
            "overwrite prompt must clear stale result, got: {prompt_result}"
        ));
    }
    h.port.ui().invoke_cancel_export_wav_overwrite();
    assert!(
        !h.port.ui().get_export_wav_overwrite_prompt(),
        "overwrite cancel must close prompt"
    );
    let idle_measurement = node_value(&mut h.port, "export-wav-measurement");
    let idle_result = node_value(&mut h.port, "export-wav-result");
    let idle_preflight = node_value(&mut h.port, "export-wav-preflight");
    eprintln!(
        "overwrite cancel idle: measurement={idle_measurement:?} result={idle_result:?} preflight={idle_preflight:?}"
    );
    if idle_measurement.contains(CANCEL_MARKER_ZH) {
        failures.push(format!(
            "cancelling overwrite prompt must not retain stale cancelled measurement, got: {idle_measurement}"
        ));
    }
    if !idle_result.trim().is_empty() {
        failures.push(format!(
            "cancelling overwrite prompt must leave result empty, got: {idle_result}"
        ));
    }
    if idle_preflight.contains("目标文件已存在") || idle_preflight.contains("正在测量") {
        failures.push(format!(
            "cancelling overwrite prompt must leave preflight idle, got: {idle_preflight}"
        ));
    }

    host::reset_wav_export_in_flight_for_test();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        failures.is_empty(),
        "T-FIX-2021101 stale export measurement regressions:\n{}",
        failures.join("\n")
    );
}
