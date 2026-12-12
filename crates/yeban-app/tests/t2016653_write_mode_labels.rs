//! T-FIX-2016653：写模式短名 Touch / Latch / Write 各取独立九语短名；状态栏提示走当前语言。
//!
//! 判据只用公开纯函数（`write_label_in` / `tr_in`），不碰全局态。

use yeban_app::automation::write_label_in;
use yeban_app::cli::Language;
use yeban_app::i18n::tr_in;
use yeban_model::AutomationWriteMode;

const MODES: [AutomationWriteMode; 4] = [
    AutomationWriteMode::Off,
    AutomationWriteMode::Touch,
    AutomationWriteMode::Latch,
    AutomationWriteMode::Write,
];

/// 状态栏提示的源串（`{}` 占位 4 个，见 `host/tracks_mixer.rs`）。
const STATUS_MSGID: &str = "自动化写入模式：{} → {}（{} · {}）";

#[test]
fn write_labels_are_distinct_per_mode_in_every_language() {
    for lang in Language::ALL {
        let mut seen: Vec<(&str, AutomationWriteMode)> = Vec::new();
        for mode in MODES {
            let label = write_label_in(mode, lang);
            assert!(!label.is_empty(), "{lang:?} {mode:?} 短名为空");
            if let Some((_, other_mode)) = seen.iter().find(|(l, _)| *l == label) {
                panic!(
                    "{lang:?}: {mode:?} 与 {other_mode:?} 共用短名 {label:?}（必须各取独立短名）"
                );
            }
            seen.push((label, mode));
        }
    }
}

#[test]
fn write_labels_follow_the_per_language_tables() {
    // 源语言（中文）四项；其余语言抽查 en/de/ru 的锁存与写入，钉住表序不被错位。
    assert_eq!(
        write_label_in(AutomationWriteMode::Off, Language::ZhCn),
        "关"
    );
    assert_eq!(
        write_label_in(AutomationWriteMode::Touch, Language::ZhCn),
        "触碰"
    );
    assert_eq!(
        write_label_in(AutomationWriteMode::Latch, Language::ZhCn),
        "锁存"
    );
    assert_eq!(
        write_label_in(AutomationWriteMode::Write, Language::ZhCn),
        "写入"
    );
    assert_eq!(
        write_label_in(AutomationWriteMode::Latch, Language::EnUs),
        "Latch"
    );
    assert_eq!(
        write_label_in(AutomationWriteMode::Write, Language::EnUs),
        "Write"
    );
    assert_eq!(
        write_label_in(AutomationWriteMode::Latch, Language::DeDe),
        "Latch"
    );
    assert_eq!(
        write_label_in(AutomationWriteMode::Write, Language::DeDe),
        "Schreiben"
    );
    assert_eq!(
        write_label_in(AutomationWriteMode::Latch, Language::RuRu),
        "Защёлка"
    );
    assert_eq!(
        write_label_in(AutomationWriteMode::Write, Language::RuRu),
        "Запись"
    );
}

#[test]
fn status_line_template_is_translated_in_every_target_language() {
    // 每语钉一条本语特有片段：模板必须真的换了语言，而不是回退中文源串。
    // ja/ko 允许汉字/谚文，故不用「无 CJK」这种粗判。
    const WANT: [(Language, &str); 9] = [
        (Language::ZhCn, "自动化写入模式"),
        (Language::EnUs, "Automation write mode"),
        (Language::FrFr, "Mode d’écriture"),
        (Language::EsEs, "Modo de escritura"),
        (Language::PtBr, "Modo de escrita"),
        (Language::JaJp, "書き込みモード"),
        (Language::KoKr, "쓰기 모드"),
        (Language::RuRu, "Режим записи"),
        (Language::DeDe, "Schreibmodus"),
    ];
    for (lang, needle) in WANT {
        let template = tr_in(lang, STATUS_MSGID);
        assert!(
            template.contains(needle),
            "{lang:?} 的模板缺本语片段 {needle:?}：{template:?}"
        );
        if lang == Language::ZhCn {
            assert_eq!(template, STATUS_MSGID);
        } else {
            assert_ne!(template, STATUS_MSGID, "{lang:?} 的状态栏提示仍是中文源串");
        }
        assert_eq!(
            template.matches("{}").count(),
            4,
            "{lang:?} 的模板必须保留 4 个占位：{template:?}"
        );
    }
}

#[test]
fn status_line_never_mixes_chinese_mode_names() {
    // 旧实现把旧模式名取中文 `write_label()`；现在两侧都取当前语言。
    for lang in Language::ALL {
        for mode in MODES {
            let label = write_label_in(mode, lang);
            if lang != Language::ZhCn {
                assert!(
                    !label
                        .chars()
                        .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                    "{lang:?} {mode:?} 的短名含中文：{label:?}"
                );
            }
        }
    }
}
