//! T-FIX-2021036 / ISS-MYBSB9M8-C31347：GUI 导出含部分缺样本 SFZ 工程时，
//! 预检 / 结果 / 成功 toast 必须披露缺样本（缺件数与文件名），全样本对照不得误报。
//!
//! 覆盖：
//! 1. 全样本 SFZ（present_tone.wav + missing_b.wav 均存在）：预检、结果、toast 不出现缺样本警告；
//! 2. 删除 missing_b.wav 后重跑预检并导出：预检、结果、toast 与底栏告警都披露缺样本与文件名；
//! 3. 导出产物仍实际落盘（非静默拒绝/假成功），回执带 sfz_missing 字段。
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270102_tfix_2021036_export_missing_sfz_disclosure`

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::SamplerBinding;
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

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
        "yeban-tfix-2021036-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn write_wav_bytes(path: &Path) {
    let (_hash, bytes) = filled_project_assets()
        .into_iter()
        .next()
        .expect("filled_project_assets 必须有一件 kick 采样");
    std::fs::write(path, bytes).expect("write wav fixture");
}

fn project_with_sfz(sfz_path: &Path) -> yeban_model::YebanProjectV1 {
    let mut project = filled_project();
    let master = project.master_bus_track_id;
    let target = project
        .tracks
        .values_mut()
        .find(|track| track.id != master && !track.clips.is_empty())
        .expect("filled_project 必须有带 clip 的非主总线轨");
    target.devices.clear();
    target.automation_lanes.clear();
    target.sampler = Some(SamplerBinding {
        path: sfz_path.display().to_string(),
        note_octave_override: None,
    });
    project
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
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_preflight_measured(
    ui: &MainWindow,
    range_marker: &str,
    want_warning: bool,
    timeout: Duration,
) -> (String, String) {
    let mut seen_preflight = String::new();
    let mut seen_measurement = String::new();
    wait_until(
        || {
            seen_preflight = ui.get_export_wav_preflight().to_string();
            seen_measurement = ui.get_export_wav_measurement().to_string();
            let measured = seen_preflight.contains(range_marker)
                && seen_preflight.contains("真峰值")
                && seen_measurement.contains("预检实测")
                && !seen_measurement.contains("测量");
            measured
                && (!want_warning || seen_preflight.contains("缺样本"))
                && (want_warning || !seen_preflight.contains("缺样本"))
        },
        if want_warning {
            "preflight with missing-SFZ warning"
        } else {
            "clean preflight"
        },
        timeout,
    );
    (
        ui.get_export_wav_preflight().to_string(),
        ui.get_export_wav_measurement().to_string(),
    )
}

fn wait_success(ui: &MainWindow, timeout: Duration) {
    wait_until(
        || {
            let status = ui.get_module_status();
            !host::wav_export_in_flight() && status.contains("outcome=ok")
        },
        "export outcome=ok",
        timeout,
    );
}

#[test]
fn export_preflight_result_and_toast_disclose_partially_missing_sfz_samples() {
    let dir = scratch_dir("partial-missing");
    let present = dir.join("present_tone.wav");
    let missing = dir.join("missing_b.wav");
    write_wav_bytes(&present);
    write_wav_bytes(&missing);
    let sfz = dir.join("partial_missing.sfz");
    std::fs::write(
        &sfz,
        "<region> sample=present_tone.wav lokey=60 hikey=60 pitch_keycenter=60\n\
         <region> sample=missing_b.wav lokey=62 hikey=62 pitch_keycenter=62\n",
    )
    .expect("write sfz");
    let project = project_with_sfz(&sfz);

    yeban_ui_test_port::enable_event_loop_proxy();
    let view = ViewState::from_project(&project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    let ui = port.ui();
    host::apply_language(ui, Language::ZhCn);
    let session = UndoSession::open(
        "t20270102_tfix_2021036_export_missing_sfz_disclosure",
        "ui-test",
        project.clone(),
        1,
    )
    .expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(filled_project_assets());
    let _midi = host::wire_module_actions_with(
        ui,
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    pump_for(Duration::from_millis(50));

    // 打开导出弹窗，路径改为临时目录；先跑全样本对照（两个 WAV 都在）。
    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();
    ui.set_export_wav_path_auto(false);
    ui.set_export_wav_format("wav".into());
    ui.set_export_wav_bit_depth("24".into());
    ui.set_export_wav_channels("2".into());
    ui.set_export_wav_limiter(false);

    let full_out = dir.join("full_valid.wav");
    ui.set_export_wav_path(full_out.display().to_string().into());
    ui.set_export_wav_custom_start("0s".into());
    ui.set_export_wav_custom_end("0.8s".into());
    ui.invoke_select_export_range("custom".into());
    let (preflight_full, _) = wait_preflight_measured(ui, "0.800", false, Duration::from_secs(30));
    assert!(
        !preflight_full.contains("缺样本") && !preflight_full.contains("missing_b.wav"),
        "完整样本工程预检不得误报缺样本: {preflight_full}"
    );
    ui.set_module_status("".into());
    ui.set_toast_message("".into());
    ui.invoke_export_wav();
    wait_success(ui, Duration::from_secs(30));
    assert!(full_out.is_file(), "完整样本导出必须落盘");
    let result_full = ui.get_export_wav_result().to_string();
    let toast_full = ui.get_toast_message().to_string();
    let clipping_full = ui.get_module_clipping_warning().to_string();
    for (label, text) in [
        ("result", &result_full),
        ("toast", &toast_full),
        ("clipping_warning", &clipping_full),
    ] {
        assert!(
            !text.contains("缺样本") && !text.contains("missing_b.wav"),
            "完整样本工程 {label} 不得误报缺样本: {text}"
        );
    }

    // 删除 missing_b.wav 后换一个导出区间强制重渲染（缓存键随帧范围变化），
    // 复现部分缺样本：预检 / 结果 / toast 都必须响亮披露。
    std::fs::remove_file(&missing).expect("remove missing_b.wav");
    let partial_out = dir.join("flow_partial.wav");
    ui.set_export_wav_path(partial_out.display().to_string().into());
    ui.set_export_wav_custom_start("0s".into());
    ui.set_export_wav_custom_end("0.4s".into());
    ui.invoke_select_export_range("custom".into());
    let (preflight_partial, measurement_partial) =
        wait_preflight_measured(ui, "0.400", true, Duration::from_secs(30));
    assert!(
        preflight_partial.contains("缺样本")
            && preflight_partial.contains("1 个样本缺失/不可读")
            && preflight_partial.contains("missing_b.wav"),
        "部分缺样本预检必须披露缺样本件数与文件名: {preflight_partial}"
    );
    assert!(
        measurement_partial.contains("预检实测"),
        "缺样本预检仍应给出实测响度: {measurement_partial}"
    );
    ui.set_module_status("".into());
    ui.set_toast_message("".into());
    ui.invoke_export_wav();
    wait_success(ui, Duration::from_secs(30));
    assert!(partial_out.is_file(), "部分缺样本导出仍应落盘而不是假失败");
    assert!(
        std::fs::metadata(&partial_out)
            .map(|m| m.len())
            .unwrap_or(0)
            > 44,
        "部分缺样本导出 WAV 不能只有文件头"
    );
    let result_partial = ui.get_export_wav_result().to_string();
    let toast_partial = ui.get_toast_message().to_string();
    let clipping_partial = ui.get_module_clipping_warning().to_string();
    let receipt_partial = ui.get_module_status().to_string();
    for (label, text) in [
        ("result", &result_partial),
        ("toast", &toast_partial),
        ("clipping_warning", &clipping_partial),
    ] {
        assert!(
            text.contains("缺样本")
                && text.contains("1 个样本缺失/不可读")
                && text.contains("missing_b.wav"),
            "部分缺样本导出 {label} 必须披露缺样本件数与文件名: {text}"
        );
    }
    assert!(
        receipt_partial.contains("sfz_missing=") && receipt_partial.contains("missing_b.wav"),
        "部分缺样本导出回执必须带缺样本字段: {receipt_partial}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
