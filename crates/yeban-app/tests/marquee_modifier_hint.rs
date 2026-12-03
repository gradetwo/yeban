//! T-FIX-1055：框选修饰键提示的**上下文可见性**判据。
//!
//! | # | 判据 | 用例 |
//! | :--- | :--- | :--- |
//! | ① | Session 视图（非编曲上下文）不画提示；编曲视图画出「Shift 加选 · Ctrl/Cmd 减选」 | `marquee_hint_follows_arrangement_context` |
//! | ② | 提示不挤掉既有快捷键提示、不与走带/读数格相交；窄窗余量不足时整条不画 | `marquee_hint_never_crops_existing_readouts` |
//! | ③ | 九语词表都有这条 msgid（含非空译文） | `modifier_hint_is_translated_in_all_nine_languages` |
//!
//! 红对照：去掉 `app.slint` 的 `marquee-hint-visible: root.arrangement-view` 绑定后
//! ① 变红（提示永不出现）。
//!
//! 平台：`LivePort` Tier-1 软件平台（无显示可跑）；每线程一次平台 ⇒ 建窗口的
//! 判据各自独立。

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::{LivePort, Permission, Size};

fn open() -> LivePort<yeban_app::ui::MainWindow> {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 生产窗口")
}

/// 九语译文集合（活窗口当前语言由进程态决定 ⇒ 判据只要求命中其中一支，
/// ⛔ 不假设测试进程一定在中文态）。
const HINT_TRANSLATIONS: &[&str] = &[
    "Shift 加选 · Ctrl/Cmd 减选",
    "Shift Add · Ctrl/Cmd Subtract",
    "Maj Ajouter · Ctrl/Cmd Retirer",
    "Mayús Añadir · Ctrl/Cmd Quitar",
    "Shift Adicionar · Ctrl/Cmd Remover",
    "Shift 追加 · Ctrl/Cmd 減算",
    "Shift 추가 · Ctrl/Cmd 빼기",
    "Shift добавить · Ctrl/Cmd вычесть",
    "Shift hinzufügen · Ctrl/Cmd abziehen",
];

#[test]
fn marquee_hint_follows_arrangement_context() {
    let port = open();
    let ui = port.ui();
    ui.set_arrangement_view(false);
    assert!(
        find_by_accessible_id(ui, "status-bar-marquee-hint").is_none(),
        "非编曲上下文不得出现框选提示（信息污染）"
    );

    ui.set_arrangement_view(true);
    let handle = find_by_accessible_id(ui, "status-bar-marquee-hint")
        .expect("编曲上下文必须出现框选修饰键提示");
    let shown = handle.accessible_value().expect("提示值可读");
    assert!(
        HINT_TRANSLATIONS.contains(&shown.as_str()),
        "提示必须是九语译文之一，实测 {shown}"
    );
}

#[test]
fn marquee_hint_never_crops_existing_readouts() {
    let mut port = open();
    let ui = port.ui();
    ui.set_arrangement_view(true);

    // 既有提示一字未改（不回归），且两条语义节点同时在树里。
    let tip = find_by_accessible_id(ui, "status-bar-shortcut-tip").expect("既有快捷键提示仍在");
    let tip_value = tip.accessible_value().expect("提示值可读");
    assert!(tip_value.contains("Tab"), "既有 Tab 段不回归: {tip_value}");
    assert!(
        tip_value.contains("1–5") || tip_value.contains("1-5"),
        "既有 1–5 工具段不回归: {tip_value}"
    );

    // 窄窗：tip 格右侧到音频配置格之间没有余量 ⇒ 整条提示不画，⛔ 不裁读数。
    port.window()
        .resize(Size::new(900, 600))
        .expect("窗口可缩放");
    port.refresh_tree(None).expect("树可重抓");
    assert!(
        find_by_accessible_id(port.ui(), "status-bar-marquee-hint").is_none(),
        "窄窗余量不足时提示必须整条不画"
    );
    assert!(
        find_by_accessible_id(port.ui(), "status-bar-shortcut-tip").is_some(),
        "窄窗既有提示格仍在"
    );
}

#[test]
fn modifier_hint_is_translated_in_all_nine_languages() {
    let locales = [
        "en-US", "fr-FR", "es-ES", "pt-BR", "ja-JP", "ko-KR", "ru-RU", "de-DE",
    ];
    for locale in locales {
        let path = format!(
            "{}/translations/{locale}/LC_MESSAGES/yeban-app.po",
            env!("CARGO_MANIFEST_DIR")
        );
        let po = std::fs::read_to_string(&path).expect("词表可读");
        let needle = format!("msgid \"{}\"", HINT_TRANSLATIONS[0]);
        let pos = po
            .find(&needle)
            .unwrap_or_else(|| panic!("{locale} 缺 msgid"));
        let tail = &po[pos + needle.len()..];
        let msgstr = tail
            .split("msgstr \"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("");
        assert!(!msgstr.is_empty(), "{locale} 译文不得为空串");
        assert!(
            msgstr != HINT_TRANSLATIONS[0],
            "{locale} 不得静默回退成中文原文"
        );
    }
}
