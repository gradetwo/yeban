//! T-FIX-2020717（ISS-MYAE7DLY-3FB345）红/绿判据：
//! 导出/离线渲染入口必须复用同一个帧数上限闸门；有限超大值（999999999 秒）
//! 必须在任何 PCM 缓冲分配前响亮拒绝，不得走到 `vec![0.0; frames * channels]`
//! 导致进程 abort。GUI 输入路径由既有预检覆盖，本文件同时钉住直接导出/预检入口。

use std::time::{Duration, Instant};

use yeban_app::cli::Language;
use yeban_app::export_wav::{self, WavExportOptions};
use yeban_app::render_core;
use yeban_model::samples::demo_project;

#[test]
fn direct_preflight_export_and_render_reject_huge_duration_before_allocation() {
    yeban_app::host::set_current_language(Language::ZhCn);
    let project = demo_project();
    let options = WavExportOptions::resolve(&project, None, None, Some(999_999_999.0_f32), None);
    let empty_assets: Vec<(yeban_model::AssetHash, Vec<u8>)> = Vec::new();

    let preflight =
        export_wav::preflight_export_metrics(&project, options, None, &empty_assets, None, 0, None)
            .expect_err("preflight with 999999999 seconds must reject before allocation");
    let preflight_text = preflight.to_string();
    assert!(
        preflight_text.contains("上限") && preflight_text.contains("3600"),
        "preflight rejection must name the frame/time limit: {preflight_text:?}"
    );

    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020717-huge-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("huge.wav");
    let export = export_wav::export_wav_with_sfz_file(&project, &path, options, None)
        .expect_err("export with 999999999 seconds must reject before allocation");
    let export_text = export.to_string();
    assert!(
        export_text.contains("上限") && export_text.contains("3600"),
        "export rejection must name the frame/time limit: {export_text:?}"
    );
    assert!(
        !path.exists(),
        "rejected export must not create a target file"
    );
    let _ = std::fs::remove_dir_all(&dir);

    let render = render_core::render_project_f32(&project, options, None);
    let render_err = match render {
        Ok(_) => panic!("direct render with 999999999 seconds must reject"),
        Err(error) => error.to_string(),
    };
    assert!(
        render_err.contains("上限") && render_err.contains("3600"),
        "direct render rejection must name the frame/time limit: {render_err:?}"
    );
}

#[test]
fn frame_cap_boundary_and_over_limit_are_strictly_one_frame_apart() {
    let max = yeban_app::export_wav::MAX_EXPORT_FRAMES;
    assert_eq!(max, 172_800_000);
    assert!(export_wav::validate_export_frames(max).is_ok());
    assert!(export_wav::validate_export_frames(max + 1).is_err());
}

#[test]
fn gui_large_duration_inputs_reject_loudly_without_abort() {
    use std::rc::Rc;

    use yeban_app::bridge::ViewState;
    use yeban_app::cli::Language;
    use yeban_app::file_picker::NoPicker;
    use yeban_app::host::{self, ModulePaths};
    use yeban_app::scene::DemoScene;
    use yeban_app::undo::{UndoPort, UndoSession};
    use yeban_model::samples::demo_project_assets;
    use yeban_ui_test_port::render::LivePort;
    use yeban_ui_test_port::{Permission, Size};

    let project = demo_project();
    let view = ViewState::from_project(&project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    let ui = port.ui();
    host::apply_language(ui, Language::ZhCn);
    let session = UndoSession::open(
        "t20270101_tfix_2020717_unbounded_export_guard",
        "ui-test",
        project.clone(),
        1,
    )
    .expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(demo_project_assets());
    let _midi = host::wire_module_actions_with(
        ui,
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();
    ui.set_export_wav_seconds_auto(false);

    for value in ["999999999", "3601"] {
        ui.set_export_wav_seconds(value.into());
        ui.invoke_export_wav_seconds_edited();
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            yeban_app::ui_scheduler::pump();
            yeban_ui_test_port::pump_event_loop();
            let preflight = ui.get_export_wav_preflight();
            if preflight.contains("上限") && preflight.contains("3600") {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "duration {value} must be loudly rejected with upper limit, preflight={preflight:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn recording_test_tone_reuses_the_same_frame_cap_before_looping() {
    yeban_app::host::set_current_language(Language::ZhCn);
    let options = yeban_app::record_wav::RecordOptions {
        seconds: 999_999_999.0,
        ..Default::default()
    };
    let path = std::env::temp_dir().join(format!(
        "yeban-tfix-2020717-record-{}.wav",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let error = yeban_app::record_wav::record_test_tone(&path, &options)
        .expect_err("huge recording seconds must reject before pushing frames");
    let text = error.to_string();
    assert!(
        text.contains("上限") && text.contains("3600"),
        "record rejection must name the limit: {text:?}"
    );
    assert!(!path.exists(), "rejected recording must not write a file");
}
