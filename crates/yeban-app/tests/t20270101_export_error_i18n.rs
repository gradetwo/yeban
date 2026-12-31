//! T-FIX-2020684：GUI 导出错误文案随当前 locale 本地化（ISS-MYAB8W0J-213ECF）。
//!
//! 覆盖导出校验错误（时长 -1、采样率 abc）与非法输出目录 IO 错误的
//! `export-wav-result` / `export-wav-measurement` / `export-wav-preflight`
//! 以及底部 `module-receipt-text`；en/fr 不残留中文，zh 文案保持原样，拒绝真实且不落盘。

use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn has_han(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'
        )
    })
}

fn pump_for(d: Duration) {
    let start = Instant::now();
    while start.elapsed() < d {
        std::thread::sleep(Duration::from_millis(5));
        yeban_app::ui_scheduler::pump();
    }
}

fn scratch_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020684-{tag}-{}-{}",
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

fn node_value(port: &mut LivePort<MainWindow>, id: &str) -> String {
    let tree = port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("missing control `{id}`"));
    node.value.clone().unwrap_or_else(|| node.label.clone())
}

struct Harness {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
    _midi: host::MidiInState,
}

fn boot() -> Harness {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1920, 1080), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session =
        UndoSession::open("t20270101_export_error_i18n", "ui-test", project, 1).expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(yeban_model::samples::filled_project_assets());
    let midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    host::wire_mixer_edit(port.ui(), &undo);
    pump_for(Duration::from_millis(60));
    Harness {
        port,
        undo,
        _midi: midi,
    }
}

fn switch_lang(h: &mut Harness, lang: Language) {
    {
        let ui = h.port.ui();
        assert!(host::apply_language(ui, lang), "apply_language({lang:?})");
        host::reproject_now(ui, &h.undo);
    }
    pump_for(Duration::from_millis(80));
    let _ = h.port.refresh_tree(None).expect("tree");
}

#[derive(Debug, Clone)]
struct ExportErrorText {
    result: String,
    measurement: String,
    preflight: String,
    receipt: String,
}

fn wait_until_error(h: &mut Harness, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
        let status = h.port.ui().get_module_status();
        if !host::wav_export_in_flight() && status.contains("outcome=error") && !status.is_empty() {
            pump_for(Duration::from_millis(30));
            return status.to_string();
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for export error; status={} exporting={}",
                status,
                host::wav_export_in_flight()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn trigger_duration_error(h: &mut Harness, path: &std::path::Path) -> ExportErrorText {
    {
        let ui = h.port.ui();
        ui.set_module_status("".into());
        ui.set_export_wav_path(path.to_string_lossy().into_owned().into());
        ui.set_export_wav_path_auto(false);
        ui.set_export_wav_format("wav".into());
        ui.set_export_wav_sample_rate("auto".into());
        ui.set_export_wav_bit_depth("32f".into());
        ui.set_export_wav_channels("2".into());
        ui.set_export_wav_seconds("-1".into());
        ui.set_export_wav_limiter(false);
        ui.invoke_export_wav();
    }
    wait_until_error(h, Duration::from_secs(5));
    ExportErrorText {
        result: node_value(&mut h.port, "export-wav-result"),
        measurement: node_value(&mut h.port, "export-wav-measurement"),
        preflight: node_value(&mut h.port, "export-wav-preflight"),
        receipt: node_value(&mut h.port, "module-receipt-text"),
    }
}

fn trigger_sample_rate_error(h: &mut Harness, path: &std::path::Path) -> ExportErrorText {
    {
        let ui = h.port.ui();
        ui.set_module_status("".into());
        ui.set_export_wav_path(path.to_string_lossy().into_owned().into());
        ui.set_export_wav_path_auto(false);
        ui.set_export_wav_format("wav".into());
        ui.set_export_wav_sample_rate("abc".into());
        ui.set_export_wav_bit_depth("32f".into());
        ui.set_export_wav_channels("2".into());
        ui.set_export_wav_seconds("".into());
        ui.set_export_wav_limiter(false);
        ui.invoke_export_wav();
    }
    wait_until_error(h, Duration::from_secs(5));
    ExportErrorText {
        result: node_value(&mut h.port, "export-wav-result"),
        measurement: node_value(&mut h.port, "export-wav-measurement"),
        preflight: node_value(&mut h.port, "export-wav-preflight"),
        receipt: node_value(&mut h.port, "module-receipt-text"),
    }
}

fn trigger_io_error(h: &mut Harness, dir: &std::path::Path) -> ExportErrorText {
    let path = dir.join("missing-parent").join("export.wav");
    {
        let ui = h.port.ui();
        ui.set_module_status("".into());
        ui.set_export_wav_path(path.to_string_lossy().into_owned().into());
        ui.set_export_wav_path_auto(false);
        ui.set_export_wav_format("wav".into());
        ui.set_export_wav_sample_rate("auto".into());
        ui.set_export_wav_bit_depth("32f".into());
        ui.set_export_wav_channels("2".into());
        ui.set_export_wav_seconds("1".into());
        ui.set_export_wav_limiter(false);
        ui.invoke_export_wav();
    }
    wait_until_error(h, Duration::from_secs(15));
    assert!(!path.exists(), "failed export must not leave target file");
    ExportErrorText {
        result: node_value(&mut h.port, "export-wav-result"),
        measurement: node_value(&mut h.port, "export-wav-measurement"),
        preflight: node_value(&mut h.port, "export-wav-preflight"),
        receipt: node_value(&mut h.port, "module-receipt-text"),
    }
}

fn has_chinese_source_text(s: &str) -> bool {
    const BANNED: &[&str] = &[
        "导出",
        "失败",
        "时长",
        "采样率",
        "声道",
        "错误",
        "详细",
        "日志",
        "没有",
        "无法",
        "创建",
        "确认",
        "选择",
        "默认",
        "打开",
        "下一步",
        "检查",
        "写出",
        "渲染",
        "拒绝",
        "请",
        "工程",
        "写入",
        "路径",
        "临时",
    ];
    BANNED.iter().any(|needle| s.contains(needle))
}

fn assert_localized(lang: Language, label: &str, text: &ExportErrorText) {
    for (field, value) in [
        ("result", &text.result),
        ("measurement", &text.measurement),
        ("preflight", &text.preflight),
        ("receipt", &text.receipt),
    ] {
        // 日语译文合法使用汉字，不能按 CJK 区间判残留中文；改用简体中文源词检查。
        let leaked = if lang == Language::JaJp {
            has_chinese_source_text(value)
        } else {
            has_han(value)
        };
        assert!(
            !leaked,
            "{lang:?} {label} {field} still contains Chinese: {value}"
        );
    }
}

#[test]
fn gui_export_errors_are_localized_and_zh_unchanged() {
    yeban_ui_test_port::enable_event_loop_proxy();
    let dir = scratch_dir("export-errors");
    let out = dir.join("out.wav");
    let mut h = boot();
    {
        let ui = h.port.ui();
        ui.set_export_wav_open(true);
        ui.invoke_open_export_wav();
    }
    pump_for(Duration::from_millis(200));

    // 中文：原样保持。
    switch_lang(&mut h, Language::ZhCn);
    let zh_duration = trigger_duration_error(&mut h, &out);
    println!("ZH_DURATION {zh_duration:#?}");
    assert!(zh_duration.result.contains("导出失败"), "{zh_duration:?}");
    assert!(
        zh_duration.receipt.contains("导出音频 没做成"),
        "{zh_duration:?}"
    );
    assert!(!out.exists());

    let zh_rate = trigger_sample_rate_error(&mut h, &out);
    println!("ZH_RATE {zh_rate:#?}");
    assert!(zh_rate.result.contains("导出失败"), "{zh_rate:?}");

    let zh_io = trigger_io_error(&mut h, &dir);
    println!("ZH_IO {zh_io:#?}");
    assert!(zh_io.result.contains("导出失败 [IO_ERROR]"), "{zh_io:?}");
    assert!(zh_io.result.contains("写出 WAV 失败"), "{zh_io:?}");
    assert!(zh_io.result.contains("下一步"), "{zh_io:?}");

    for lang in [Language::EnUs, Language::FrFr] {
        switch_lang(&mut h, lang);
        let duration = trigger_duration_error(&mut h, &out);
        println!("{lang:?}_DURATION {duration:#?}");
        assert_localized(lang, "duration", &duration);
        assert!(!out.exists());

        let rate = trigger_sample_rate_error(&mut h, &out);
        println!("{lang:?}_RATE {rate:#?}");
        assert_localized(lang, "sample-rate", &rate);

        let io = trigger_io_error(&mut h, &dir);
        println!("{lang:?}_IO {io:#?}");
        assert_localized(lang, "io", &io);
        assert!(!out.exists());
    }

    for lang in [
        Language::DeDe,
        Language::EsEs,
        Language::PtBr,
        Language::JaJp,
        Language::KoKr,
        Language::RuRu,
    ] {
        switch_lang(&mut h, lang);
        let duration = trigger_duration_error(&mut h, &out);
        assert_localized(lang, "duration", &duration);
        let io = trigger_io_error(&mut h, &dir);
        assert_localized(lang, "io", &io);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
