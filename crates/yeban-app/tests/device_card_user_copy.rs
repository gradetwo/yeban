//! T-FIX-1123：设备卡文案面向用户（诊断串不再直接占主面）。
//!
//! | # | 判据 | 用例 |
//! | :--- | :--- | :--- |
//! | ① | 设备卡主面不再直接画开发向诊断串；文案走 `@tr` | `device_card_uses_user_facing_copy` |
//! | ② | 设备卡用到的 msgid 在八份目标语言词表里都有非空且非中文原文的译文 | `device_card_copy_is_translated_in_all_target_locales` |
//!
//! 声明守卫（不是行为判据）：本机 headless 且这些 `Text` 没有语义 id，
//! 像素级可读性无法机械判据化；⛔ 不冒充截图验收。
//! 红对照：把旧的诊断字面量塞回 `.slint` 后 ① 变红。
//!
//! 当前 main 已先落 `已旁通` / `已启用` 两条翻译，本判据沿用该现状，
//! 不再重复造 `生效中` 同义 msgid；其余五条主面文案是 T-FIX-1123 的落点。

const DOCK: &str = include_str!("../ui/lower_dock.slint");

const NEW_MSGIDS: &[&str] = &["未提供频响数据", "已旁通", "已启用", "第 {} 件", "切换"];

// T-FIX-2005327：设备卡删掉 `POS / LOW / 截止 4800Hz` 三格静态假读数后，
// 旧判据里的 `位置 {}%` / `低频 {}` / `截止 {} Hz` 三个 msgid 已不存在。
// 参数读数本身来自投影（值 + 契约单位），不是 UI 编的文案。

const OLD_DIAGNOSTICS: &[&str] = &[
    "曲线示意 · 未连接参数",
    "示意曲线（尚未接入实测）",
    "\"BYPASSED\"",
    "\"ACTIVE\"",
    "\"POS: \"",
    "\"LOW: \"",
    "+ \"Hz\"",
];

#[test]
fn device_card_uses_user_facing_copy() {
    for msgid in NEW_MSGIDS {
        let needle = format!("@tr(\"{msgid}\"");
        assert!(DOCK.contains(&needle), "设备卡必须用 @tr 新文案: {needle}");
    }
    for old in OLD_DIAGNOSTICS {
        assert!(!DOCK.contains(old), "设备卡不得再直接画诊断串: {old}");
    }
}

#[test]
fn device_card_copy_is_translated_in_all_target_locales() {
    let locales = [
        "en-US", "fr-FR", "es-ES", "pt-BR", "ja-JP", "ko-KR", "ru-RU", "de-DE",
    ];
    for locale in locales {
        let path = format!(
            "{}/translations/{locale}/LC_MESSAGES/yeban-app.po",
            env!("CARGO_MANIFEST_DIR")
        );
        let po = std::fs::read_to_string(&path).expect("词表可读");
        for msgid in NEW_MSGIDS {
            let needle = format!("msgid \"{msgid}\"");
            let pos = po
                .find(&needle)
                .unwrap_or_else(|| panic!("{locale} 缺 msgid: {msgid}"));
            let msgstr = po[pos + needle.len()..]
                .split("msgstr \"")
                .nth(1)
                .and_then(|s| s.split('"').next())
                .unwrap_or("");
            assert!(!msgstr.is_empty(), "{locale}/{msgid} 译文不得为空串");
            assert!(msgstr != *msgid, "{locale}/{msgid} 不得静默回退成中文原文");
        }
    }
}
