//! T-FIX-2021349：非中文界面 Help→Lessons 抽屉的课程标题/简介/状态
//! 必须随界面语言显示，不得静默保持中文源串（en/de/ja 实机复现，
//! 其余五语同一呈现路径一并钉住）。

use yeban_app::cli::Language;
use yeban_app::help::lesson_status_text_in;
use yeban_app::i18n::tr_in;
use yeban_app::lessons;

fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

#[test]
fn lesson_titles_and_summaries_are_translated_in_every_non_chinese_language() {
    let catalog = lessons::catalog();
    assert_eq!(catalog.len(), 7, "内置课程表应为 7 节");
    for lang in Language::ALL {
        for lesson in &catalog {
            let title = tr_in(lang, &lesson.title);
            let summary = tr_in(lang, &lesson.summary);
            if lang == Language::ZhCn {
                assert_eq!(title, lesson.title);
                assert_eq!(summary, lesson.summary);
                continue;
            }
            assert_ne!(title, lesson.title, "{lang:?} 标题未译：{}", lesson.id);
            assert_ne!(summary, lesson.summary, "{lang:?} 简介未译：{}", lesson.id);
            assert!(!title.trim().is_empty() && !summary.trim().is_empty());
            // 拉丁/西里尔文字语言的译文不得残留汉字；ja/ko 合法含汉字/汉字词，
            // 只以「不等于中文源串」判译出。
            if !matches!(lang, Language::JaJp | Language::KoKr) {
                assert!(!contains_cjk(&title), "{lang:?} 标题残留中文：{title}");
                assert!(!contains_cjk(&summary), "{lang:?} 简介残留中文：{summary}");
            }
        }
    }
}

#[test]
fn lesson_status_is_translated_in_every_non_chinese_language() {
    // 四种状态：已完成 / 进行中第 2 步 / 已过 1 步 / 未开始。
    let cases = [
        (true, 4, None, "已完成"),
        (false, 1, Some(2), "进行中 · 第 2 步"),
        (false, 1, None, "已过 1 步"),
        (false, 0, None, "未开始"),
    ];
    for lang in Language::ALL {
        for (finished, steps_done, active_step, zh) in cases {
            let text = lesson_status_text_in(lang, finished, steps_done, active_step);
            if lang == Language::ZhCn {
                assert_eq!(text, zh);
            } else {
                assert_ne!(text, zh, "{lang:?} 状态未译：{zh}");
                assert!(!text.trim().is_empty());
            }
        }
    }
    // issue 实机三语的未开始状态逐字钉住。
    assert_eq!(
        lesson_status_text_in(Language::EnUs, false, 0, None),
        "Not started"
    );
    assert_eq!(
        lesson_status_text_in(Language::DeDe, false, 0, None),
        "Nicht begonnen"
    );
    assert_eq!(
        lesson_status_text_in(Language::JaJp, false, 0, None),
        "まだ開始していません"
    );
}
