//! T-FIX-1977：录音入口诚实化判据。
//!
//! 红对照（实测）：
//! ① 把菜单标题改回「实时录音至 WAV...」⇒ `declares_entry_never_claims_real_time_recording` 红；
//! ② 把完成人话改回「录音（测试音）」/去掉「非麦克风」⇒ `declares_completion_names_test_tone_and_non_mic` 红；
//! ③ 任一词表漏掉三条新 msgid ⇒ `contract_all_eight_locales_carry_the_honest_copy` 红。

// @ui-declaration-guard: 入口文案诚实化是声明面判据（菜单/标签/词表原文），无运行时行为可观测。
use std::path::Path;

const APP: &str = include_str!("../ui/app.slint");
const MODULE_ACTIONS: &str = include_str!("../ui/module_actions.slint");
const HOST: &str = include_str!("../src/host.rs");

#[test]
fn declares_entry_never_claims_real_time_recording() {
    assert!(
        !APP.contains("实时录音至 WAV"),
        "入口不得再以「实时录音」名义出现；音源是内存正弦，不是声卡"
    );
    assert!(
        APP.contains("生成测试音 WAV..."),
        "菜单必须直接说明这是测试音 WAV"
    );
    assert!(
        MODULE_ACTIONS.contains("生成测试音 WAV（440Hz 内存正弦，不使用麦克风）"),
        "模块入口的 accessible-label 必须写明音源与非麦克风"
    );
    assert!(
        MODULE_ACTIONS.contains("text: @tr(\"生成测试音 WAV\")"),
        "模块按钮的可见文案必须是「生成测试音 WAV」，⛔ 不再冒充录音"
    );
}

#[test]
fn declares_completion_names_test_tone_and_non_mic() {
    assert!(
        HOST.contains("\"record-wav\" => \"生成测试音 WAV（非麦克风）\""),
        "完成回执的人话必须同时点名「测试音」与「非麦克风」"
    );
    assert!(
        !HOST.contains("\"record-wav\" => \"录音（测试音）\""),
        "旧的「录音（测试音）」完成人话不得保留"
    );
}

#[test]
fn contract_all_eight_locales_carry_the_honest_copy() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for locale in [
        "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
    ] {
        let po = std::fs::read_to_string(
            root.join(format!("translations/{locale}/LC_MESSAGES/yeban-app.po")),
        )
        .unwrap_or_else(|e| panic!("读 {locale} 词表失败: {e}"));
        for msgid in [
            "生成测试音 WAV...",
            "生成测试音 WAV（440Hz 内存正弦，不使用麦克风）",
            "生成测试音 WAV",
        ] {
            assert!(
                po.contains(&format!("msgid \"{msgid}\"")),
                "{locale} 缺少 msgid「{msgid}」"
            );
        }
        assert!(
            !po.contains("msgid \"实时录音至 WAV...\""),
            "{locale} 仍保留旧的「实时录音」msgid"
        );
        assert!(
            !po.contains("msgid \"录音（测试音）\""),
            "{locale} 仍保留旧的「录音（测试音）」msgid"
        );
    }
}
