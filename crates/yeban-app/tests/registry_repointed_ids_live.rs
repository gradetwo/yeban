//! T-FIX-130：总览面板重新接回活树后，A/B 三键与面板 id 必须可寻址；
//! `module_actions.slint` 仍是死文件，10 条 module-* 不得回到树里。
//!
//! T-FIX-402 曾把面板判成死文件：A/B 三键重指向 `app.slint` 的替身条，其余
//! 16 个面板 id 判为已删。T-FIX-130 把 `workspace/song_overview_panel.slint`
//! 重新 import + 实例化，替身条已删除 ⇒ A/B 三键和面板本体回到面板文件。
//! 本片只钉活窗口那一侧；注册表那一侧由 `elements.rs` 的
//! `remounted_song_overview_owns_its_registry_and_module_actions_stays_dead` 钉。
//!
//! 平台约束：`slint::platform::set_platform` 线程局部、每线程一次 ⇒ 每个 `#[test]`
//! 只建一个 `LivePort`（与 `tests/song_overview_threshold.rs` 同款）。

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::render::{LivePort, report_line};
use yeban_ui_test_port::{Permission, Size, UiTestPort as _};

/// 生产窗口的唯一构造入口（`run_gui` 用的同一条；与
/// `tests/song_overview_threshold.rs` 同款）。
fn build(size: Size) -> LivePort<MainWindow> {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    LivePort::new(size, Permission::ReadOnly, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口")
}

/// 抓一帧再重读树：379 的教训 —— `set_console_tab` 换档后树要等一帧才同步；
/// A/B 条的 `if !root.console-maximized` 同理，先渲染再断言。
fn fresh_tree(port: &mut LivePort<MainWindow>) {
    port.window().capture().expect("必须能重绘一帧");
    port.refresh_tree(None).expect("必须能重抓树");
}

/// 3 个重指向 id 必须在树里；26 个已删 id 必须不在树里。
const AB_PANEL: [(&str, &str); 3] = [
    ("song-overview-capture-a-button", "存 A"),
    ("song-overview-capture-b-button", "存 B"),
    ("song-overview-compare-button", "对比 A→B"),
];

/// `module_actions.slint` 的 10 条死 id（T-FIX-402 删除，T-FIX-130 不复活）。
const DELETED_MODULE_IDS: [&str; 10] = [
    "module-export-wav-button",
    "module-import-midi-button",
    "module-load-sfz-button",
    "module-record-wav-button",
    "module-midi-in-button",
    "module-actions-title",
    "module-midi-in-status",
    "module-last-status",
    "module-clipping-warning",
    "module-import-losses",
];

fn assert_tree_shape(port: &mut LivePort<MainWindow>, label: &str) {
    assert!(
        !port.ui().get_console_maximized(),
        "[{label}] 新窗口 console-maximized 必须默认 false（否则总览面板不进树）"
    );
    fresh_tree(port);
    let tree = port.tree();
    // 面板根节点两种宽度都应可寻址；小窗口折叠只隐藏子件，不隐藏面板根。
    assert!(
        tree.contains("song-overview-panel"),
        "[{label}] 总览面板根 `song-overview-panel` 必须在活窗口树里"
    );
    // 1440 默认折叠 ⇒ A/B 子件不在树；1920 展开 ⇒ A/B 在树且标签按当前区域翻译。
    if !port.ui().get_song_overview_collapsed() {
        for (id, expected_label) in AB_PANEL {
            let node = tree
                .find_by_id(id)
                .unwrap_or_else(|| panic!("[{label}] 展开态 `{id}` 必须在活窗口树里"));
            assert_eq!(
                node.label,
                expected_label_for_current_locale(expected_label),
                "[{label}] `{id}` 的活树标签必须是注册表原文在当前区域的译文"
            );
            report_line(&format!(
                "[T-FIX-130 {label}] `{id}` 在树里 label={:?}",
                node.label
            ));
        }
    }
    for id in DELETED_MODULE_IDS {
        assert!(
            !tree.contains(id),
            "[{label}] 已删的 `{id}` 不许再出现在活窗口树里"
        );
    }
    report_line(&format!(
        "[T-FIX-130 {label}] 面板根在树、module-actions 死 id 不在树"
    ));
}

#[test]
fn remounted_panel_is_addressable_at_1440x900() {
    let mut port = build(Size::new(1440, 900));
    assert_tree_shape(&mut port, "1440x900");
}

#[test]
fn remounted_panel_is_addressable_at_1920x1080() {
    let mut port = build(Size::new(1920, 1080));
    assert_tree_shape(&mut port, "1920x1080");
}

/// 注册表标签（`@tr` 的中文原文）在当前区域应有的样子。
///
/// 与 `tests/console_maximize.rs` 的同名 helper 同款口径：窗口的 `@tr` 绑定由
/// Slint 首帧按系统 locale 自动选词；`yeban_app::settings::detect_system_language`
/// 是那次自动选择的 Rust 侧同义复述，故它算出的语言就是窗口实际用的语言。
/// 源语言 zh-CN 没有词表目录，期望值就是原文；其余八语从
/// `translations/<lang>/LC_MESSAGES/yeban-app.po` 取 msgstr（解析口径与
/// `tests/i18n_coverage.rs` 的 `parse_po` 同款）。
fn expected_label_for_current_locale(registry_label: &str) -> String {
    let lang = yeban_app::settings::detect_system_language();
    if lang == yeban_app::cli::Language::ZhCn {
        return registry_label.to_string();
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "translations/{}/LC_MESSAGES/yeban-app.po",
        lang.name()
    ));
    let po = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("读 {} 失败: {e}", path.display()));
    po_translation(&po, registry_label).unwrap_or_else(|| {
        panic!(
            "词表 {} 里找不到 msgid {registry_label:?} 的译文",
            path.display()
        )
    })
}

/// 从 .po 文本里取一条 msgid 的 msgstr（`msgid "..."` / `msgstr "..."` 加
/// `"..."` 续行；行首 `#` 注释与空行断开续行——与 `i18n_coverage.rs` 同款）。
fn po_translation(po: &str, wanted: &str) -> Option<String> {
    let mut current_id: Option<String> = None;
    let mut current_str: Option<String> = None;
    let mut mode: Option<&str> = None;
    for raw_line in po.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("msgid ") {
            if current_id.as_deref() == Some(wanted) {
                return current_str;
            }
            current_id = Some(po_string_value(rest));
            current_str = None;
            mode = Some("id");
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            current_str = Some(po_string_value(rest));
            mode = Some("str");
        } else if line.starts_with('"') {
            let value = po_string_value(line);
            match mode {
                Some("id") => {
                    if let Some(id) = &mut current_id {
                        id.push_str(&value);
                    }
                }
                Some("str") => {
                    if let Some(s) = &mut current_str {
                        s.push_str(&value);
                    }
                }
                _ => {}
            }
        } else if line.is_empty() || line.starts_with('#') {
            mode = None;
        }
    }
    if current_id.as_deref() == Some(wanted) {
        return current_str;
    }
    None
}

/// 取一行 PO 字符串字面量（`"..."`）的解析值（与 `i18n_coverage.rs` 同款）。
fn po_string_value(text: &str) -> String {
    let text = text.trim();
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        po_unescape(&text[1..text.len() - 1])
    } else {
        String::new()
    }
}

/// 还原 PO 转义序列（与 `i18n_coverage.rs` 的 `unescape` 同款）。
fn po_unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}
