//! T-FIX-2007613：采样率选择器运行时文案的本地化定向判据（审计 259 O-01）。
//!
//! 三处运行时文案（首项「跟随工程（N Hz）」、不一致提示、「不支持切换」两句）
//! 现在走 `crate::trf!` / `crate::tr!` 词表；本判据用 `*_in(..., lang)` 变体固定语言，
//! 覆盖中文与英文四条路径，并确认英文不是中文源串、中文源串保持可查。

use yeban_app::cli::Language;
use yeban_app::host;

#[test]
fn zh_source_texts_stay_queryable_in_chinese() {
    assert_eq!(
        host::audio_sample_rate_labels_in(&[44_100, 48_000], 48_000, Language::ZhCn),
        ["跟随工程（48000 Hz）", "44100 Hz", "48000 Hz"]
    );
    assert_eq!(
        host::audio_sample_rate_notice_in(Some(48_000), Some(44_100), Language::ZhCn),
        "采样率不一致：工程 48000 Hz，设备 44100 Hz，正在实时转换"
    );
    assert_eq!(
        host::audio_sample_rate_unsupported_text_in(false, 0, Language::ZhCn),
        "无输出设备，无法切换采样率"
    );
    assert_eq!(
        host::audio_sample_rate_unsupported_text_in(true, 1, Language::ZhCn),
        "此设备不支持切换采样率"
    );
}

#[test]
fn english_ui_gets_english_runtime_texts() {
    assert_eq!(
        host::audio_sample_rate_labels_in(&[44_100, 48_000], 48_000, Language::EnUs),
        ["Follow project (48000 Hz)", "44100 Hz", "48000 Hz"]
    );
    assert_eq!(
        host::audio_sample_rate_notice_in(Some(48_000), Some(44_100), Language::EnUs),
        "Sample-rate mismatch: project 48000 Hz, device 44100 Hz; converting in real time"
    );
    assert_eq!(
        host::audio_sample_rate_unsupported_text_in(false, 0, Language::EnUs),
        "No output device; the sample rate cannot be switched"
    );
    assert_eq!(
        host::audio_sample_rate_unsupported_text_in(true, 1, Language::EnUs),
        "This device does not support switching the sample rate"
    );
}

#[test]
fn english_texts_are_not_the_chinese_source_and_empty_states_stay_empty() {
    for lang in [Language::EnUs, Language::DeDe, Language::JaJp] {
        let labels = host::audio_sample_rate_labels_in(&[48_000], 48_000, lang);
        assert!(
            !labels[0].contains("跟随工程"),
            "{lang:?} 首项不应还是中文源串: {:?}",
            labels[0]
        );
        let notice = host::audio_sample_rate_notice_in(Some(48_000), Some(44_100), lang);
        assert!(
            !notice.contains("采样率不一致"),
            "{lang:?} 提示未本地化: {notice}"
        );
    }
    // 一致 / 任一侧缺失仍是空串（不因为词表而冒出一条提示）。
    assert_eq!(
        host::audio_sample_rate_notice_in(Some(48_000), Some(48_000), Language::EnUs),
        ""
    );
    assert_eq!(
        host::audio_sample_rate_notice_in(None, Some(44_100), Language::EnUs),
        ""
    );
    // ≥2 个标准率时不显示“不支持切换”文案（选择器接管）。
    assert_eq!(
        host::audio_sample_rate_unsupported_text_in(true, 2, Language::EnUs),
        ""
    );
}

#[test]
fn default_language_path_matches_the_chinese_source() {
    // 测试进程默认语言是中文；线上入口（无 `_in`）必须与中文源串一致。
    assert_eq!(host::current_language(), Language::ZhCn);
    assert_eq!(
        host::audio_sample_rate_labels(&[48_000], 48_000)[0],
        "跟随工程（48000 Hz）"
    );
    assert_eq!(
        host::audio_sample_rate_notice(Some(48_000), Some(44_100)),
        "采样率不一致：工程 48000 Hz，设备 44100 Hz，正在实时转换"
    );
}
