//! T-FIX-2020951 (ISS-MYBB0ENG-379117): while a render/export is in flight,
//! changing export range (section / loop / selected / custom) or duration must
//! not mutate the live dialog/readout. Every attempt is loudly rejected with a
//! localized toast; the queued job's range stays consistent through cancel and
//! completion, and shipped WAV frames match the selected range.

use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::platform::PointerEventButton;
use slint::{LogicalPosition, ModelRc, SharedString, VecModel};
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

/// 同进程内 LivePort 的 EventLoopProxy 是进程级 OnceCell；判据串行并最先启用代理。
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_and_enable_proxy() -> std::sync::MutexGuard<'static, ()> {
    let guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    yeban_ui_test_port::enable_event_loop_proxy();
    guard
}

struct Harness {
    port: LivePort<MainWindow>,
    _undo: Rc<UndoPort>,
    _midi: host::MidiInState,
}

fn pump_for(d: Duration) {
    let start = Instant::now();
    while start.elapsed() < d {
        std::thread::sleep(Duration::from_millis(5));
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
    }
}

fn scratch_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020951-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn boot(project: &yeban_model::YebanProjectV1) -> Harness {
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session =
        UndoSession::open("t20270102_tfix_2020951", "ui-test", project.clone(), 1).expect("undo");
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

fn node_center(port: &mut LivePort<MainWindow>, id: &str) -> LogicalPosition {
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("tree");
    let node = tree
        .iter()
        .find(|node| node.id == id)
        .unwrap_or_else(|| panic!("missing node {id}"));
    let b = node.bounds.unwrap_or_else(|| panic!("no bounds for {id}"));
    LogicalPosition::new(
        b.x as f32 + b.width as f32 / 2.0,
        b.y as f32 + b.height as f32 / 2.0,
    )
}

fn wait_export_done(h: &Harness, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
        let status = h.port.ui().get_module_status();
        if !host::wav_export_in_flight() && status.contains("outcome=") && !status.is_empty() {
            pump_for(Duration::from_millis(40));
            return status.to_string();
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting export; status={} exporting={}",
                status,
                h.port.ui().get_export_wav_exporting()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn sample_ready(h: &Harness, clip_id: &str) {
    let ui = h.port.ui();
    ui.set_cycle_start_ticks(0);
    ui.set_cycle_end_ticks(1920);
    ui.set_selected_clip_ulid(clip_id.into());
    ui.set_selected_clip_ulids(ModelRc::new(VecModel::<SharedString>::from(vec![
        SharedString::from(clip_id),
    ])));
    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();
    pump_for(Duration::from_millis(40));
}

fn snapshot(h: &Harness) -> (String, String, String, String, String, i32) {
    let ui = h.port.ui();
    (
        ui.get_export_wav_range_mode().to_string(),
        ui.get_export_wav_range_readout().to_string(),
        ui.get_export_wav_seconds().to_string(),
        ui.get_export_wav_custom_start().to_string(),
        ui.get_export_wav_custom_end().to_string(),
        ui.get_export_wav_section_index(),
    )
}

#[test]
fn range_duration_and_custom_inputs_are_locked_loudly_while_exporting() {
    let _guard = lock_and_enable_proxy();
    let project = demo_project();
    let clip_id = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .next()
        .expect("demo project has a placed clip")
        .id
        .to_canonical_string();
    let mut h = boot(&project);
    sample_ready(&h, &clip_id);
    let section_pos = node_center(&mut h.port, "export-wav-range-section");
    let ui = h.port.ui();
    // Keep preflight render threads out of the simulated lock loop; reset before
    // the real cancel/completion path below.
    host::arm_wav_export_cancel_for_test();

    for initial in ["section", "cycle", "selection", "custom"] {
        ui.invoke_select_export_range(initial.into());
        pump_for(Duration::from_millis(20));
        assert_eq!(
            ui.get_export_wav_range_mode().as_str(),
            initial,
            "setup {initial}"
        );
        let before = snapshot(&h);
        ui.set_export_wav_exporting(true);
        pump_for(Duration::from_millis(10));

        for target in ["full", "cycle", "selection", "custom", "section"] {
            ui.invoke_select_export_range(target.into());
            assert_eq!(
                snapshot(&h),
                before,
                "range click {initial}->{target} must be rejected"
            );
            let toast = ui.get_toast_message().to_string();
            assert!(
                ui.get_show_floating_toast(),
                "lock rejection must toast: {toast}"
            );
            assert!(toast.contains("范围与时长已锁定"), "zh lock toast: {toast}");
            assert_eq!(ui.get_export_wav_range_mode().as_str(), initial);
        }

        // Real pointer click on the section button during export must also be
        // rejected loudly without touching range/readout.
        ui.set_toast_message("".into());
        ui.set_show_floating_toast(false);
        h.port
            .window()
            .pointer_down(section_pos, PointerEventButton::Left);
        h.port
            .window()
            .pointer_up(section_pos, PointerEventButton::Left);
        pump_for(Duration::from_millis(20));
        assert_eq!(
            snapshot(&h),
            before,
            "pointer click must not mutate range while exporting"
        );
        assert!(ui.get_toast_message().contains("范围与时长已锁定"));

        // Section stepping, duration edit and custom-range edit guards.
        let section_before = ui.get_export_wav_section_index();
        ui.invoke_export_wav_section_step(1);
        assert_eq!(ui.get_export_wav_section_index(), section_before);
        ui.set_export_wav_seconds("123.000".into());
        ui.invoke_export_wav_seconds_edited();
        assert_eq!(
            ui.get_export_wav_seconds().as_str(),
            "123.000",
            "host guard must not reseed seconds"
        );
        assert_eq!(snapshot(&h).0, before.0);
        ui.set_export_wav_custom_start("1s".into());
        ui.invoke_export_wav_custom_range_edited();
        assert_eq!(ui.get_export_wav_range_mode().as_str(), initial);
        assert_eq!(ui.get_export_wav_range_readout().as_str(), before.1);

        // i18n: switch to English while in flight; rejection and toast must be
        // English, range still unchanged.
        ui.set_export_wav_seconds(before.2.as_str().into());
        ui.set_export_wav_custom_start(before.3.as_str().into());
        assert!(host::apply_language(ui, Language::EnUs));
        pump_for(Duration::from_millis(20));
        let before_en = snapshot(&h);
        assert_eq!(before_en.0, initial);
        ui.invoke_select_export_range("section".into());
        let en_toast = ui.get_toast_message().to_string();
        assert!(
            en_toast.contains("export range and duration are locked"),
            "en toast: {en_toast}"
        );
        assert!(
            !en_toast
                .chars()
                .any(|c| matches!(c, '\u{4E00}'..='\u{9FFF}')),
            "en toast has Han: {en_toast}"
        );
        assert_eq!(snapshot(&h), before_en, "lock must hold across i18n switch");
        assert!(before_en.1.contains("range"), "en readout: {}", before_en.1);

        // Unlock after export settles: the same control accepts changes again.
        ui.set_export_wav_exporting(false);
        assert!(host::apply_language(ui, Language::ZhCn));
        pump_for(Duration::from_millis(20));
        let after_release = if initial == "section" {
            "cycle"
        } else {
            "section"
        };
        ui.invoke_select_export_range(after_release.into());
        assert_eq!(ui.get_export_wav_range_mode().as_str(), after_release);
    }
    host::reset_wav_export_in_flight_for_test();
    verify_real_export(&h);
}

fn verify_real_export(h: &Harness) {
    let ui = h.port.ui();
    let dir = scratch_dir("real");
    let cancel_target = dir.join("cancel.wav");
    ui.set_export_wav_path(cancel_target.to_string_lossy().into_owned().into());
    ui.set_export_wav_path_auto(false);
    ui.set_export_wav_format("wav".into());
    ui.set_export_wav_bit_depth("16".into());
    ui.set_export_wav_channels("1".into());
    ui.set_export_wav_limiter(false);
    ui.invoke_select_export_range("custom".into());
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "custom");
    let before_cancel = snapshot(&h);
    ui.set_export_wav_seconds("600".into());
    ui.set_export_wav_seconds_auto(false);
    ui.invoke_export_wav();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ui.get_export_wav_exporting() && Instant::now() < deadline {
        pump_for(Duration::from_millis(10));
    }
    assert!(
        ui.get_export_wav_exporting(),
        "export should enter pending state"
    );
    let before_locked = (snapshot(&h), ui.get_export_wav_seconds().to_string());
    ui.invoke_select_export_range("section".into());
    ui.invoke_select_export_range("cycle".into());
    ui.invoke_select_export_range("selection".into());
    assert_eq!(
        (snapshot(&h), ui.get_export_wav_seconds().to_string()),
        before_locked
    );
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "custom");
    assert_eq!(ui.get_export_wav_range_readout().as_str(), before_cancel.1);
    ui.invoke_cancel_export_wav();
    let status = wait_export_done(&h, Duration::from_secs(30));
    assert!(status.contains("outcome=cancelled"), "status={status}");
    let result = ui.get_export_wav_result().to_string();
    assert!(result.contains("已取消"), "result={result}");
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "custom");
    assert_eq!(ui.get_export_wav_range_readout().as_str(), before_cancel.1);
    assert!(
        !cancel_target.exists(),
        "cancelled export must not leave a WAV"
    );

    // Completion path: cycle range 0..1920 ticks = 1.000s @ 120 BPM.
    ui.invoke_select_export_range("cycle".into());
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "cycle");
    let cycle_readout = ui.get_export_wav_range_readout().to_string();
    assert!(
        cycle_readout.contains("1.000"),
        "cycle readout: {cycle_readout}"
    );
    ui.set_export_wav_seconds_auto(true);
    let done_target = dir.join("cycle.wav");
    ui.set_export_wav_path(done_target.to_string_lossy().into_owned().into());
    ui.set_export_wav_path_auto(false);
    ui.invoke_export_wav();
    let status = wait_export_done(&h, Duration::from_secs(60));
    assert!(status.contains("outcome=ok"), "status={status}");
    assert!(
        status.contains("frames=48000"),
        "expected 48000 frames for 1s cycle: {status}"
    );
    let result = ui.get_export_wav_result().to_string();
    assert!(
        result.contains("循环") && result.contains("1.000"),
        "result: {result}"
    );
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "cycle");
    assert_eq!(ui.get_export_wav_range_readout().as_str(), cycle_readout);
    assert!(done_target.exists(), "completed export must exist");
    let bytes = std::fs::metadata(&done_target).expect("meta").len();
    // 16-bit mono 48 kHz = 96,000 bytes/sec; 1.0s + 44-byte WAV header.
    assert!(bytes >= 96_000 && bytes <= 96_100, "wav bytes={bytes}");
    let _ = std::fs::remove_dir_all(&dir);
}
