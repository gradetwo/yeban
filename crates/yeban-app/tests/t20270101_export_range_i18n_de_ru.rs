//! T-FIX-2020805（ISS-MYANJAGV-DE183B）：GUI 导出范围德/俄语残留中文。
//!
//! 黑盒回归（LivePort GUI）：
//! 1. 俄语初始 measurement/preflight 占位不是中文；打开弹窗后再切语言并点章节按钮，
//!    按钮与范围读数一起换语（不能只换读数、按钮仍中文）；
//! 2. `export-wav-section-button` 段落按钮在 de/ru/en 下按当前语言渲染分秒单位；
//! 3. 非法区间 10s→5s 被响亮拒绝（红）后，四行读数 range-readout / preflight /
//!    measurement / result 与底部 module-receipt-text 全语言化；
//!    改回合法区间实际导出成功（绿）后四行与回执仍按当前语言渲染，不残留中文。
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270101_export_range_i18n_de_ru`

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::Model;
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::cli::Language;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::demo_project_assets;
use yeban_model::{EntityId, SectionV3};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

type Port = LivePort<MainWindow>;

fn has_han(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'
        )
    })
}

/// 除中文/日文外，界面不得出现这些中文源词（也防止「秒」「下一步」等漏译）。
fn has_chinese_source_text(s: &str) -> bool {
    const BANNED: &[&str] = &[
        "导出",
        "失败",
        "区间",
        "范围",
        "必须",
        "拒绝",
        "下一步",
        "秒",
        "预检",
        "实测",
        "结果",
        "音频",
        "动作",
        "章节",
        "区段",
        "全曲",
        "尚无",
        "检查",
        "自定义",
        "不可用",
    ];
    BANNED.iter().any(|needle| s.contains(needle))
}

fn assert_localized(lang: Language, label: &str, value: &str) {
    let leaked = if lang == Language::JaJp {
        has_chinese_source_text(value)
    } else {
        has_han(value) || has_chinese_source_text(value)
    };
    assert!(!leaked, "{lang:?} {label} still contains Chinese: {value}");
}

fn pump_for(d: Duration) {
    let start = Instant::now();
    while start.elapsed() < d {
        std::thread::sleep(Duration::from_millis(5));
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020805-{tag}-{}-{}",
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

fn three_chapter_project() -> yeban_model::YebanProjectV1 {
    let mut project = demo_project();
    project.sections.clear();
    for (name, start, end) in [
        ("Intro", 0u64, 2400u64),
        ("Verse", 2400, 4800),
        ("Chorus", 4800, 7200),
        ("Outro", 7200, 9600),
    ] {
        let id = EntityId::new();
        project.sections.insert(
            id,
            SectionV3 {
                id,
                name: name.to_owned(),
                start_tick: start,
                end_tick: end,
                color: None,
            },
        );
    }
    for track in project.tracks.values_mut() {
        track.devices.clear();
        track.automation_lanes.clear();
    }
    project
}

struct Harness {
    port: Port,
    undo: Rc<UndoPort>,
    _midi: host::MidiInState,
}

fn boot(project: &yeban_model::YebanProjectV1) -> Harness {
    // 后台 WAV worker 的 UI 收尾通过 upgrade_in_event_loop 投递，无头测试须开启事件循环代理。
    yeban_ui_test_port::enable_event_loop_proxy();
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open(
        "t20270101_export_range_i18n_de_ru",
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
    pump_for(Duration::from_millis(50));
    Harness {
        port,
        undo,
        _midi: midi,
    }
}

fn open_dialog(harness: &mut Harness) {
    let ui = harness.port.ui();
    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();
    ui.set_export_wav_path_auto(false);
    ui.set_export_wav_format("wav".into());
    ui.set_export_wav_bit_depth("24".into());
    ui.set_export_wav_channels("2".into());
    ui.set_export_wav_limiter(false);
    let _ = harness
        .port
        .refresh_tree(None)
        .expect("initial export control tree");
    pump_for(Duration::from_millis(40));
}

fn switch_lang(harness: &mut Harness, lang: Language) {
    {
        let ui = harness.port.ui();
        assert!(host::apply_language(ui, lang), "apply_language({lang:?})");
        host::reproject_now(ui, &harness.undo);
    }
    pump_for(Duration::from_millis(60));
    let _ = harness.port.refresh_tree(None).expect("tree");
}

fn node_value(port: &mut Port, id: &str) -> String {
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("missing control `{id}`"));
    node.value.clone().unwrap_or_else(|| node.label.clone())
}

fn section_button_text(harness: &Harness) -> String {
    let model = harness.port.ui().get_export_wav_section_options();
    (0..model.row_count())
        .filter_map(|row| model.row_data(row))
        .map(|value| value.to_string())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn preview_readings(harness: &mut Harness) -> [(&'static str, String); 4] {
    [
        (
            "export-wav-range-readout",
            node_value(&mut harness.port, "export-wav-range-readout"),
        ),
        (
            "export-wav-preflight",
            node_value(&mut harness.port, "export-wav-preflight"),
        ),
        (
            "export-wav-measurement",
            node_value(&mut harness.port, "export-wav-measurement"),
        ),
        (
            "export-wav-result",
            node_value(&mut harness.port, "export-wav-result"),
        ),
    ]
}

fn readings(harness: &mut Harness) -> [(&'static str, String); 5] {
    [
        (
            "export-wav-range-readout",
            node_value(&mut harness.port, "export-wav-range-readout"),
        ),
        (
            "export-wav-preflight",
            node_value(&mut harness.port, "export-wav-preflight"),
        ),
        (
            "export-wav-measurement",
            node_value(&mut harness.port, "export-wav-measurement"),
        ),
        (
            "export-wav-result",
            node_value(&mut harness.port, "export-wav-result"),
        ),
        (
            "module-receipt-text",
            node_value(&mut harness.port, "module-receipt-text"),
        ),
    ]
}

fn wait_for_outcome(harness: &mut Harness, want: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
        let status = harness.port.ui().get_module_status();
        if !host::wav_export_in_flight() && status.contains(want) {
            pump_for(Duration::from_millis(40));
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for module status `{want}`; status={status} in_flight={}",
            host::wav_export_in_flight()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 三个场景共用同一个无头窗口（Slint 每进程只允许安装一次测试平台），顺序执行。
#[test]
fn export_range_i18n_de_ru_en_section_red_green_receipt() {
    let project = three_chapter_project();
    let dir = scratch_dir("red-green");
    let mut harness = boot(&project);
    open_dialog(&mut harness);

    // 1. 打开弹窗后切到俄语：初始占位四行都必须按俄语重渲染，而不是停在中文。
    switch_lang(&mut harness, Language::RuRu);
    let initial = preview_readings(&mut harness);
    for (id, value) in &initial {
        assert_localized(Language::RuRu, id, value);
    }
    let measurement = node_value(&mut harness.port, "export-wav-measurement");
    let preflight = node_value(&mut harness.port, "export-wav-preflight");
    assert!(
        measurement.contains("Измерено") && measurement.contains("экспортировано"),
        "ru initial measurement placeholder must be Russian: {measurement}"
    );
    assert!(
        preflight.contains("Предпроверка"),
        "ru initial preflight placeholder must be Russian: {preflight}"
    );

    // 2. 段落按钮与范围读数在 de/ru/en 下一起按当前语言渲染，按钮残留中文「秒」即失败。
    for lang in [Language::DeDe, Language::RuRu, Language::EnUs] {
        switch_lang(&mut harness, lang);
        {
            let ui = harness.port.ui();
            ui.set_export_wav_section_index(0);
            ui.invoke_select_export_range("section".into());
        }
        pump_for(Duration::from_millis(60));
        let button = section_button_text(&harness);
        let readout = node_value(&mut harness.port, "export-wav-range-readout");
        assert_localized(lang, "section button", &button);
        assert_localized(lang, "section readout", &readout);
        assert!(
            button.contains("1/4 Intro") && button.contains("0.000") && button.contains("1.250"),
            "{lang:?} section button must keep 1/4 Intro + localized seconds; got: {button}"
        );
        match lang {
            Language::DeDe => assert!(
                button.contains("1.250 s)") && readout.contains("Abschnittsbereich"),
                "de section button/readout not localized: button={button}; readout={readout}"
            ),
            Language::RuRu => assert!(
                button.contains("1.250 с)") && !readout.contains("章节"),
                "ru section button/readout not localized: button={button}; readout={readout}"
            ),
            Language::EnUs => assert!(
                button.contains("1.250 s)") && readout.contains("Section"),
                "en section button/readout not localized: button={button}; readout={readout}"
            ),
            other => panic!("unexpected language {other:?}"),
        }
    }

    // 3. 红→绿：非法 10s→5s 必须响亮拒绝，四行读数+回执全语言化；合法短区间实际导出
    //    成功并回读文件大小，四行读数+回执仍按当前语言渲染。
    for lang in [Language::DeDe, Language::RuRu, Language::EnUs] {
        switch_lang(&mut harness, lang);
        let path = dir.join(format!("green-{lang:?}.wav"));
        {
            let ui = harness.port.ui();
            ui.set_export_wav_path(path.to_string_lossy().into_owned().into());
            ui.set_export_wav_path_auto(false);
            ui.set_module_status("".into());
            // 先选中合法自定义区间（产品口径：被拒的选择不改当前模式），
            // 再把 10s → 5s 非法区间改为当前自定义模式并重选，必须响亮拒绝。
            ui.set_export_wav_custom_start("0s".into());
            ui.set_export_wav_custom_end("0.4s".into());
            ui.invoke_select_export_range("custom".into());
            ui.set_export_wav_custom_start("10s".into());
            ui.set_export_wav_custom_end("5s".into());
            ui.invoke_select_export_range("custom".into());
            ui.invoke_export_wav();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            yeban_app::ui_scheduler::pump();
            yeban_ui_test_port::pump_event_loop();
            let status = harness.port.ui().get_module_status();
            if !host::wav_export_in_flight()
                && status.contains("outcome=error")
                && status.contains("range-unavailable")
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{lang:?} illegal range must be rejected loudly; status={status} in_flight={}",
                host::wav_export_in_flight()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        pump_for(Duration::from_millis(40));
        assert!(
            !path.exists(),
            "{lang:?} rejected range must not create output"
        );
        let red = readings(&mut harness);
        for (id, value) in &red {
            assert_localized(lang, id, value);
        }
        assert!(
            red.iter().all(|(_, v)| !v.trim().is_empty()),
            "{lang:?} all four readings + receipt must be non-empty red failure: {red:?}"
        );
        let red_receipt = &red[4].1;
        match lang {
            Language::DeDe => {
                assert!(
                    red_receipt.contains("Audio exportieren"),
                    "de receipt action: {red_receipt}"
                );
                assert!(
                    red_receipt.contains("Nächster Schritt:"),
                    "de receipt next prefix: {red_receipt}"
                );
            }
            Language::RuRu => {
                assert!(
                    red_receipt.contains("Экспорт аудио"),
                    "ru receipt action: {red_receipt}"
                );
                assert!(
                    red_receipt.contains("Следующий шаг:"),
                    "ru receipt next prefix: {red_receipt}"
                );
            }
            Language::EnUs => {
                assert!(
                    red_receipt.contains("Export audio"),
                    "en receipt action: {red_receipt}"
                );
                assert!(
                    red_receipt.contains("Next step:"),
                    "en receipt next prefix: {red_receipt}"
                );
            }
            other => panic!("unexpected language {other:?}"),
        }
        let red_readout = &red[0].1;
        let frame_marker = match lang {
            Language::DeDe => "Start-Frame",
            Language::RuRu => "Начальный кадр",
            Language::EnUs => "Range start frame",
            other => panic!("unexpected language {other:?}"),
        };
        assert!(
            red_readout.contains(frame_marker),
            "{lang:?} readout must disclose inverted frame range: {red_readout}"
        );

        // 绿：改回合法短区间，实际导出成功，四行读数与回执全部跟随当前语言。
        {
            let ui = harness.port.ui();
            ui.set_export_wav_custom_start("0s".into());
            ui.set_export_wav_custom_end("0.4s".into());
            ui.invoke_select_export_range("custom".into());
            ui.set_module_status("".into());
            ui.invoke_export_wav();
        }
        wait_for_outcome(&mut harness, "outcome=ok", Duration::from_secs(20));
        assert!(
            path.is_file(),
            "{lang:?} valid export must produce file at {}",
            path.display()
        );
        let green = readings(&mut harness);
        for (id, value) in &green {
            assert_localized(lang, id, value);
        }
        assert!(
            green[3].1.contains("green-") && !green[4].1.contains("outcome=ok"),
            "{lang:?} green result/receipt must describe success file: result={} receipt={}",
            green[3].1,
            green[4].1
        );
        if let Ok(meta) = std::fs::metadata(&path) {
            assert!(
                meta.len() > 44,
                "{lang:?} exported wav must not be header-only"
            );
        }
        let _ = std::fs::remove_file(&path);
    }

    let _ = &harness.undo;
    let _ = std::fs::remove_dir_all(&dir);
}
