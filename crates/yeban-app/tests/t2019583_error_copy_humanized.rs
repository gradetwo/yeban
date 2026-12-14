//! T-FIX-2019583: English UI carries no whole-sentence Chinese residue on
//! the named surfaces, and error copy tells a new user the next step.
//!
//! Language is pinned per assertion (zh/en): the open-failure templates are
//! exercised through `describe_open_error_in` / `open_failure_message_in`
//! with an explicit `Language`, and catalog strings through `tr_in` /
//! `trf_in`, so no global language state is touched. Wiring that cannot run
//! headless (toast construction, Slint label width) is pinned by source
//! text in the style of the neighbouring criteria; CI/main runs the suite.

use std::fs;
use std::path::{Path, PathBuf};

use yeban_app::cli::Language;
use yeban_app::i18n::{tr_in, trf_in};
use yeban_app::open::{OpenError, describe_open_error_in, open_failure_message_in};
use yeban_model::container::ContainerError;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn has_cjk(text: &str) -> bool {
    text.chars()
        .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
}

#[test]
fn nonexistent_file_open_error_is_plain_with_next_step_zh_en() {
    let error = OpenError::Io {
        path: PathBuf::from("/no/such/project.yeban"),
        source: std::io::Error::from(std::io::ErrorKind::NotFound),
    };
    let zh = describe_open_error_in(&error, Language::ZhCn);
    assert!(zh.contains("找不到这个文件"), "{zh}");
    assert!(zh.contains("文件」菜单"), "{zh}");
    let en = describe_open_error_in(&error, Language::EnUs);
    assert!(en.contains("could not be found"), "{en}");
    assert!(en.contains("File menu"), "{en}");
    assert!(!has_cjk(&en), "{en}");
    // The wrapper still states the current project is untouched.
    let wrapped =
        open_failure_message_in(Path::new("/no/such/project.yeban"), &error, Language::EnUs);
    assert!(wrapped.contains("not changed at all"), "{wrapped}");
}

#[test]
fn non_container_open_error_hides_parse_detail_zh_en() {
    let error = OpenError::NotAYebanContainer {
        path: PathBuf::from("/tmp/project.json"),
        container: ContainerError::EmptyEntryName,
    };
    let zh = describe_open_error_in(&error, Language::ZhCn);
    assert!(zh.contains("不是 Yeban 工程文件"), "{zh}");
    assert!(zh.contains("文件」菜单"), "{zh}");
    assert!(!zh.contains("容器裁决"), "{zh}");
    let en = describe_open_error_in(&error, Language::EnUs);
    assert!(en.contains("not a Yeban project file"), "{en}");
    assert!(en.contains("File menu"), "{en}");
    assert!(!has_cjk(&en), "{en}");
    assert!(!en.contains("entry name is empty"), "{en}");
}

#[test]
fn damaged_container_open_error_is_plain_zh_en() {
    let error = OpenError::Container(ContainerError::EmptyEntryName);
    let zh = describe_open_error_in(&error, Language::ZhCn);
    assert!(zh.contains("损坏或不完整"), "{zh}");
    assert!(zh.contains("备份"), "{zh}");
    let en = describe_open_error_in(&error, Language::EnUs);
    assert!(en.contains("damaged or incomplete"), "{en}");
    assert!(!has_cjk(&en), "{en}");
    assert!(!en.contains("entry name is empty"), "{en}");
}

#[test]
fn help_text_matches_gui_open_failure_behaviour() {
    let usage = yeban_app::cli::usage_text();
    assert!(!usage.contains("打不开就报错退出"), "{usage}");
    assert!(usage.contains("红色横幅"), "{usage}");
    assert!(usage.contains("当前工程一位不动"), "{usage}");
}

#[test]
fn named_status_strings_are_localized_zh_en() {
    // Template scan + autosave pause (first-run dialog / bottom bar).
    let zh = trf_in(
        Language::ZhCn,
        "模板扫描完成：{} 条，{} 处警告（原因见「工程模板 / 我的模板」列表上方）",
        &["3".to_owned(), "1".to_owned()],
    );
    assert!(zh.contains("模板扫描完成：3 条"), "{zh}");
    let en = trf_in(
        Language::EnUs,
        "模板扫描完成：{} 条，{} 处警告（原因见「工程模板 / 我的模板」列表上方）",
        &["3".to_owned(), "1".to_owned()],
    );
    assert!(en.contains("Template scan complete: 3 entries"), "{en}");
    assert!(!has_cjk(&en), "{en}");
    let en_pause = format!(
        "{}{}",
        tr_in(Language::EnUs, "自动保存已暂停："),
        tr_in(
            Language::EnUs,
            "当前会话还没有磁盘落点，按「保存」或「另存为」后自动开始"
        )
    );
    assert!(en_pause.starts_with("Autosave paused: "), "{en_pause}");
    assert!(!has_cjk(&en_pause), "{en_pause}");
    // Audio-settings failures: user sentence, no backend-error verbatim.
    for msgid in [
        "播放测试音失败：打不开当前输出设备。请检查设备连接，或在音频设置里换一台输出设备后重试；详细原因已写入日志。",
        "切换采样率失败：当前设备不支持这个采样率，已回退到原采样率。详细原因已写入日志。",
        "切换缓冲大小失败：当前设备不支持这个档位，已回退到原档位。详细原因已写入日志。",
        "确认工程文件没有被其他程序占用",
    ] {
        let en = tr_in(Language::EnUs, msgid);
        assert_ne!(en, msgid, "untranslated: {msgid}");
        assert!(!has_cjk(&en), "{en}");
    }
}

#[test]
fn new_msgids_exist_once_in_each_catalog() {
    const LANGS: [&str; 8] = [
        "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
    ];
    const MSGIDS: [&str; 13] = [
        "模板扫描完成：{} 条，{} 处警告（原因见「工程模板 / 我的模板」列表上方）",
        "模板扫描完成：{} 条",
        "自动保存已暂停：",
        "当前会话是从草稿恢复的，还没有磁盘落点，请先「保存」或「另存为」",
        "当前会话还没有磁盘落点，按「保存」或「另存为」后自动开始",
        "检测到待恢复草稿 {}：恢复或丢弃之前本跳不写草稿，候选原样保留",
        "自动保存草稿失败: {}",
        "播放测试音失败：打不开当前输出设备。请检查设备连接，或在音频设置里换一台输出设备后重试；详细原因已写入日志。",
        "切换采样率失败：当前设备不支持这个采样率，已回退到原采样率。详细原因已写入日志。",
        "测试音播放中 · {} · 1 kHz / −12 dBFS / 约 1 秒",
        "正在启动测试音…",
        "切换缓冲大小失败：当前设备不支持这个档位，已回退到原档位。详细原因已写入日志。",
        "确认工程文件没有被其他程序占用",
    ];
    for lang in LANGS {
        let catalog = read(&format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        for msgid in MSGIDS {
            let needle = format!("msgid \"{msgid}\"");
            assert_eq!(
                catalog.matches(&needle).count(),
                1,
                "{lang} must carry exactly one entry for {msgid}"
            );
        }
        for orphan in [
            "获取排他写建议锁",
            "切换采样率失败：{}；已回退到原采样率",
            "切换缓冲大小失败：{}；已回退到原档位",
        ] {
            assert!(
                !catalog.contains(&format!("msgid \"{orphan}\"")),
                "{lang} still carries orphaned msgid {orphan}"
            );
        }
    }
}

#[test]
fn wiring_keeps_raw_errors_out_of_user_sentences() {
    let tracks = read("src/host/tracks_mixer.rs");
    assert!(tracks.contains("test tone playback failed: {error}"));
    assert!(!tracks.contains("播放测试音失败：{error}"));
    assert!(tracks.contains("sample rate switch failed: {error}"));
    assert!(!tracks.contains("切换采样率失败：{}；已回退到原采样率"));
    let device = read("src/device_switch_text.rs");
    assert!(device.contains("buffer size switch failed: {error}"));
    assert!(!device.contains("切换缓冲大小失败：{}；已回退到原档位"));
    let save = read("src/save.rs");
    assert!(save.contains("acquire exclusive write lock failed"));
    assert!(!save.contains("获取排他写建议锁"));
    let project_io = read("src/host/project_io.rs");
    assert!(project_io.contains("模板扫描完成：{} 条，{} 处警告"));
    assert!(!project_io.contains("模板扫描完成：{entries} 条"));
}

#[test]
fn launch_quantization_label_widens_with_translation() {
    let transport = read("ui/transport_bar.slint");
    assert!(
        transport.contains("width: Math.max(74px, quantization_label.preferred-width + 12px)"),
        "launch quantization label must widen with its translation"
    );
    assert!(transport.contains("quantization_label := Text"));
}
