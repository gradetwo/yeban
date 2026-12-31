//! T-FIX-2020587：i18n GUI 回归测试（ISS-MYA1XYGE-42D2A3 / ISS-MYA1XXB0-FFB8EF /
//! ISS-MYA1XVQK-461A10）。
//!
//! 覆盖三条：
//! 1. 长文案视觉截断：素材池按钮按译文加宽、工具栏和弦开关独占第二行、
//!    导出说明换行、通道条标题加宽且给出全称 tooltip；
//! 2. 导出 pending/完成披露随当前语言本地化，导出途中切换语言不丢进度、
//!    完成后切换语言重渲染、落盘 WAV 为真实 48 kHz / 32f / 2ch；
//! 3. 八语主界面素材池未引用计数 / 行元数据 / 保存状态不再残留中文，
//!    用户资产名与路径保持原样。
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20261231_i18n_gui_disclosure`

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
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Rect, Size};

fn pump_for(d: Duration) {
    let start = Instant::now();
    while start.elapsed() < d {
        std::thread::sleep(Duration::from_millis(5));
        yeban_app::ui_scheduler::pump();
    }
}

fn has_han(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(c,
            '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}')
    })
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-gui-tfix-2020587-{tag}-{}-{}",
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

fn titled_project() -> yeban_model::YebanProjectV1 {
    let mut project = yeban_model::samples::filled_project();
    let mut names: &[&str] = &["OriginalOnly", "Narration"];
    for track in project.tracks.values_mut() {
        if track.kind != yeban_model::TrackKind::Master
            && let Some(name) = names.first()
        {
            track.name = (*name).to_owned();
            names = &names[1..];
        }
    }
    project
}

struct Harness {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
    _midi: host::MidiInState,
}

fn boot(project: &yeban_model::YebanProjectV1) -> Harness {
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1920, 1080), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open(
        "t20261231_i18n_gui_disclosure",
        "ui-test",
        project.clone(),
        1,
    )
    .expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(yeban_model::samples::filled_project_assets());
    let midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    host::wire_mixer_edit(port.ui(), &undo);
    host::wire_import_audio(port.ui(), Rc::clone(&undo), Rc::new(NoPicker));
    host::apply_opened_project_save_status(
        port.ui(),
        Some(Path::new("/tmp/repro_i18n_base.yeban")),
    );
    {
        let ui = port.ui();
        for _ in 0..20 {
            yeban_app::ui_scheduler::pump();
            std::thread::sleep(Duration::from_millis(5));
        }
        ui.set_show_lower_dock(true);
        ui.invoke_apply_dock_tab("mixer".into());
    }
    pump_for(Duration::from_millis(120));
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
    pump_for(Duration::from_millis(120));
    let _ = h.port.refresh_tree(None).expect("tree");
}

fn node_bounds(h: &mut Harness, id: &str) -> Rect {
    let tree = h.port.refresh_tree(None).expect("tree");
    tree.find_by_id(id)
        .and_then(|n| n.bounds)
        .unwrap_or_else(|| panic!("missing control `{id}`"))
}

fn node_value(h: &mut Harness, id: &str) -> String {
    let tree = h.port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("missing control `{id}`"));
    node.value.clone().unwrap_or_else(|| node.label.clone())
}

fn node_label(h: &mut Harness, id: &str) -> String {
    let tree = h.port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("missing control `{id}`"));
    node.label.clone()
}

/// 判据 1：长文案按可用宽度自适应（不再写死 56/66/82px 把关键操作截成
/// 「Import A...」「Clean up u...」「E...」「Origina...」）。
fn phase_long_labels_fit_without_visual_truncation(h: &mut Harness) {
    {
        let ui = h.port.ui();
        ui.set_export_wav_open(true);
        ui.invoke_open_export_wav();
    }
    pump_for(Duration::from_millis(200));

    for (lang, min_import, min_cleanup, min_chord, min_strip) in [
        (Language::EnUs, 70.0, 90.0, 80.0, 100.0),
        (Language::FrFr, 95.0, 95.0, 100.0, 100.0),
        (Language::JaJp, 105.0, 72.0, 60.0, 100.0),
    ] {
        switch_lang(h, lang);
        let import = node_bounds(h, "asset-pool-import-button");
        let cleanup = node_bounds(h, "asset-pool-cleanup-unused-button");
        let chord = node_bounds(h, "arrangement-chord-toggle");
        let strip = node_bounds(h, "track-0-channel-strip");
        let note = node_bounds(h, "export-wav-options-note");
        let result = node_bounds(h, "export-wav-result");

        assert!(
            import.width as f32 >= min_import,
            "{lang:?}: import button width {} < {min_import} (was 56 hard-coded)",
            import.width
        );
        assert!(
            cleanup.width as f32 >= min_cleanup,
            "{lang:?}: cleanup button width {} < {min_cleanup} (was 66 hard-coded)",
            cleanup.width
        );
        assert!(
            cleanup.x >= 0 && cleanup.x + cleanup.width as i32 <= 1236,
            "{lang:?}: cleanup button {cleanup:?} must stay inside the 216px asset pool"
        );
        // 清理按钮独立成行：与未引用读数不再同一 y 带互相挤压。
        let unref = node_bounds(h, "asset-pool-unreferenced");
        assert!(
            cleanup.y >= unref.y + unref.height as i32,
            "{lang:?}: cleanup button {cleanup:?} must sit below unreferenced label {unref:?}"
        );
        assert!(
            chord.width as f32 >= min_chord,
            "{lang:?}: chord toggle width {} < {min_chord}; still squeezed",
            chord.width
        );
        let chord_label = node_label(h, "arrangement-chord-toggle");
        assert_eq!(
            chord_label,
            match lang {
                Language::EnUs => "Expand Chords",
                Language::FrFr => "Développer les accords",
                Language::JaJp => "コードを展開",
                _ => unreachable!(),
            },
            "{lang:?}: chord toggle AX full name must stay intact"
        );
        assert!(
            strip.width as f32 >= min_strip,
            "{lang:?}: channel strip width {} < {min_strip} (was 82px)",
            strip.width
        );
        assert!(
            note.height >= 40 && result.y >= note.y + note.height as i32,
            "{lang:?}: options note must wrap (h={}) and result ({result:?}) must clear it ({note:?})",
            note.height
        );
    }
}

/// 判据 3：八语主界面素材池行元数据 / 未引用计数 / 保存状态本地化，
/// 用户资产名与路径保持原样。
fn phase_main_ui_asset_pool_and_save_status_localized_in_all_languages(h: &mut Harness) {
    switch_lang(h, Language::ZhCn);
    let zh_unref = node_value(h, "asset-pool-unreferenced");
    let zh_row0 = node_label(h, "asset-pool-row-0-row");
    let zh_row1 = node_label(h, "asset-pool-row-1-row");
    let zh_save = node_value(h, "status-bar-save-status");
    assert_eq!(zh_unref, "未引用资产 0 项");
    assert!(zh_row0.contains("音符 4 条"), "zh row0: {zh_row0}");
    assert!(zh_row1.contains("44100 字节"), "zh row1: {zh_row1}");
    assert!(
        zh_save.contains("已打开：/tmp/repro_i18n_base.yeban"),
        "{zh_save}"
    );

    for lang in [
        Language::EnUs,
        Language::FrFr,
        Language::DeDe,
        Language::EsEs,
        Language::PtBr,
        Language::KoKr,
        Language::RuRu,
        Language::JaJp,
    ] {
        switch_lang(h, lang);
        let unref = node_value(h, "asset-pool-unreferenced");
        let row0 = node_label(h, "asset-pool-row-0-row");
        let row1 = node_label(h, "asset-pool-row-1-row");
        let save = node_value(h, "status-bar-save-status");
        // 用户资产名、路径保持原样。
        assert!(
            row0.starts_with("Clip · "),
            "{lang:?} row0 asset name: {row0}"
        );
        assert!(
            row1.starts_with("Kick · "),
            "{lang:?} row1 asset name: {row1}"
        );
        assert!(
            save.contains("/tmp/repro_i18n_base.yeban"),
            "{lang:?} save status must keep path verbatim: {save}"
        );
        if lang == Language::JaJp {
            assert_ne!(
                unref, zh_unref,
                "ja unreferenced label still Chinese: {unref}"
            );
            assert_ne!(row0, zh_row0, "ja row0 still Chinese: {row0}");
            assert_ne!(row1, zh_row1, "ja row1 still Chinese: {row1}");
            assert_ne!(save, zh_save, "ja save status still Chinese: {save}");
            assert!(save.contains("開いています"), "ja save status: {save}");
        } else {
            for (name, text) in [
                ("asset-pool-unreferenced", unref.as_str()),
                ("asset-pool-row-0-row", row0.as_str()),
                ("asset-pool-row-1-row", row1.as_str()),
                ("status-bar-save-status", save.as_str()),
            ] {
                assert!(
                    !has_han(text),
                    "{lang:?} {name} still contains Han/CJK residual: {text}"
                );
            }
        }
    }
}

fn wait_for_valid_wav(path: &Path, expected_min_bytes: u64) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if path.is_file()
            && !yeban_app::host::wav_export_in_flight()
            && let Ok(bytes) = std::fs::read(path)
            && bytes.len() as u64 >= expected_min_bytes
            && bytes.starts_with(b"RIFF")
        {
            return bytes;
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for a valid WAV at {} (in_flight={})",
                path.display(),
                yeban_app::host::wav_export_in_flight()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
    }
}

/// 判据 2：导出 pending/完成披露全随当前语言；中途切语言不丢进度；
/// 完成后切换语言重渲染；落盘 WAV 是真实 48 kHz / 32f / 2ch。
fn phase_export_disclosure_is_localized_and_language_switch_mid_export_keeps_progress(
    h: &mut Harness,
) {
    let dir = scratch_dir("export");
    let path = dir.join("i18n_export.wav");

    // English：打开弹窗后的 pending 披露（预检警告 / 实测 / 范围）不得残留中文。
    switch_lang(h, Language::EnUs);
    {
        let ui = h.port.ui();
        ui.set_export_wav_open(true);
        ui.invoke_open_export_wav();
    }
    pump_for(Duration::from_millis(250));
    let preflight_en = node_value(h, "export-wav-preflight");
    let measurement_en = node_value(h, "export-wav-measurement");
    let readout_en = node_value(h, "export-wav-range-readout");
    assert!(
        preflight_en.contains("Preflight"),
        "en preflight not localized: {preflight_en}"
    );
    assert!(
        !has_han(&preflight_en),
        "en preflight has Han: {preflight_en}"
    );
    assert!(
        measurement_en.contains("Measured"),
        "en measurement: {measurement_en}"
    );
    assert!(
        !has_han(&measurement_en),
        "en measurement has Han: {measurement_en}"
    );
    assert!(
        readout_en.contains("Whole song") && readout_en.contains("s"),
        "en range readout: {readout_en}"
    );
    assert!(
        !has_han(&readout_en),
        "en range readout has Han: {readout_en}"
    );

    // 切到法语：同一事实重渲染为法语，不重测、不丢。
    switch_lang(h, Language::FrFr);
    let preflight_fr = node_value(h, "export-wav-preflight");
    let measurement_fr = node_value(h, "export-wav-measurement");
    let readout_fr = node_value(h, "export-wav-range-readout");
    assert!(
        preflight_fr.contains("Pré-contrôle"),
        "fr preflight: {preflight_fr}"
    );
    assert!(
        !has_han(&preflight_fr),
        "fr preflight has Han: {preflight_fr}"
    );
    assert!(
        measurement_fr.contains("Mesuré"),
        "fr measurement: {measurement_fr}"
    );
    assert!(
        !has_han(&measurement_fr),
        "fr measurement has Han: {measurement_fr}"
    );
    assert!(
        readout_fr.contains("Morceau entier"),
        "fr readout: {readout_fr}"
    );
    assert!(!has_han(&readout_fr), "fr readout has Han: {readout_fr}");

    // 开始真实导出（48 kHz / 32f / 2ch），立刻切到日语——发出后不 pump，保证途中切语。
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    {
        let ui = h.port.ui();
        let _ = std::fs::remove_file(&path);
        ui.set_export_wav_path(path.to_string_lossy().into_owned().into());
        ui.set_export_wav_path_auto(false);
        ui.set_export_wav_format("wav".into());
        ui.set_export_wav_sample_rate("auto".into());
        ui.set_export_wav_bit_depth("32f".into());
        ui.set_export_wav_channels("2".into());
        ui.set_export_wav_limiter(false);
        ui.invoke_export_wav();
        assert!(
            host::apply_language(ui, Language::JaJp),
            "mid-export switch to ja"
        );
    }
    // 导出途中（或已结束）预检行已是日语，不是中文、也不是法/英文。
    let pending_ja = node_value(h, "export-wav-preflight");
    assert!(
        pending_ja.contains("プリフライト") || pending_ja.contains("書き出し"),
        "ja pending preflight after mid-export switch: {pending_ja}"
    );
    assert!(
        !pending_ja.contains("预检") && !pending_ja.contains("Pré-contrôle"),
        "{pending_ja}"
    );

    let bytes = wait_for_valid_wav(&path, 4096);
    pump_for(Duration::from_millis(50));
    let _ = h.port.refresh_tree(None).expect("tree after export");

    // 产物真实：RIFF/WAVE / 48 kHz / 32f / 2ch。
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    let fmt_pos = bytes
        .windows(4)
        .position(|w| w == b"fmt ")
        .expect("fmt chunk");
    let format_tag = u16::from_le_bytes([bytes[fmt_pos + 8], bytes[fmt_pos + 9]]);
    let channels = u16::from_le_bytes([bytes[fmt_pos + 10], bytes[fmt_pos + 11]]);
    let rate = u32::from_le_bytes([
        bytes[fmt_pos + 12],
        bytes[fmt_pos + 13],
        bytes[fmt_pos + 14],
        bytes[fmt_pos + 15],
    ]);
    let bits = u16::from_le_bytes([bytes[fmt_pos + 22], bytes[fmt_pos + 23]]);
    // 32f 按标准写 WAVE_FORMAT_EXTENSIBLE（0xFFFE），有效格式看 SubFormat GUID 前两字节（3 = IEEE float）。
    let effective_format = if format_tag == 0xFFFE {
        u16::from_le_bytes([bytes[fmt_pos + 32], bytes[fmt_pos + 33]])
    } else {
        format_tag
    };
    assert_eq!(
        effective_format, 3,
        "IEEE float WAV expected (tag={format_tag})"
    );
    assert_eq!(channels, 2, "stereo");
    assert_eq!(rate, 48_000, "48 kHz");
    assert_eq!(bits, 32, "32f");
    let data_pos = bytes
        .windows(4)
        .position(|w| w == b"data")
        .expect("data chunk");
    let data_len = u32::from_le_bytes([
        bytes[data_pos + 4],
        bytes[data_pos + 5],
        bytes[data_pos + 6],
        bytes[data_pos + 7],
    ]) as usize;
    assert_eq!(
        bytes.len(),
        data_pos + 8 + data_len,
        "RIFF byte count matches file size"
    );

    // 完成披露为日语且含真实落盘路径 / 结果，不残留中文。
    let result_ja = node_value(h, "export-wav-result");
    let measurement_ja = node_value(h, "export-wav-measurement");
    let readout_ja = node_value(h, "export-wav-range-readout");
    assert!(result_ja.contains("結果："), "ja result: {result_ja}");
    assert!(
        result_ja.contains("i18n_export.wav"),
        "ja result path: {result_ja}"
    );
    assert!(
        measurement_ja.contains("トゥルーピーク"),
        "ja measurement: {measurement_ja}"
    );
    assert!(readout_ja.contains("曲全体"), "ja readout: {readout_ja}");
    for (name, text) in [
        ("export-wav-result", result_ja.as_str()),
        ("export-wav-measurement", measurement_ja.as_str()),
        (
            "export-wav-preflight",
            &node_value(h, "export-wav-preflight"),
        ),
    ] {
        assert!(
            !text.contains("导出") && !text.contains("预检") && !text.contains("实测"),
            "ja {name} still has Chinese: {text}"
        );
    }

    // 完成后切换语言：成功结果与实测读数随语言重渲染，不丢、不失实。
    switch_lang(h, Language::EnUs);
    let result_en = node_value(h, "export-wav-result");
    let measurement_en_after = node_value(h, "export-wav-measurement");
    assert!(
        result_en.contains("Result: "),
        "en result after switch: {result_en}"
    );
    assert!(
        result_en.contains("Range: ") && result_en.contains("Settings: "),
        "{result_en}"
    );
    assert!(
        result_en.contains("i18n_export.wav"),
        "en result path: {result_en}"
    );
    assert!(
        result_en.contains("48000 Hz") && result_en.contains("32 bit"),
        "en result settings: {result_en}"
    );
    assert!(!has_han(&result_en), "en result has Han: {result_en}");
    assert!(
        measurement_en_after.contains("Measured"),
        "en measurement after switch: {measurement_en_after}"
    );
    assert!(
        !has_han(&measurement_en_after),
        "en measurement has Han: {measurement_en_after}"
    );
    assert!(path.is_file(), "exported file must remain on disk");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Slint 1.18 的 Tier-1 平台每进程只能安装一次，因此三条判据共用一次 `boot`
/// （各自独立阶段、按 issue 顺序串行），整条测试任一判据失败都会红。
#[test]
fn i18n_gui_disclosure_covers_all_three_issues() {
    yeban_ui_test_port::enable_event_loop_proxy();
    let project = titled_project();
    let mut h = boot(&project);
    phase_long_labels_fit_without_visual_truncation(&mut h);
    phase_main_ui_asset_pool_and_save_status_localized_in_all_languages(&mut h);
    phase_export_disclosure_is_localized_and_language_switch_mid_export_keeps_progress(&mut h);
}
