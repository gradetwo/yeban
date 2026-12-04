//! T-FIX-566：后台打开工程的加载行必须在**活帧**里可见、可取消。
//!
//! 背景：T-FIX-428 把打开工程的读盘 / 解码 / 核对搬到后台线程后，
//! `MainWindow` 的 `open-project-loading` / `open-project-status` /
//! `cancel-open-project` 全链路存在且可测（`tests/open_project_background_load.rs`
//! 三条判据），但呈现层缺失：加载行只住在 `mixer_console.slint` 里，而那棵
//! 控制台树只在 `app.slint` 的 `if false` 分支里实例化 ⇒ 用户打开大工程时
//! 界面没有任何位置显示加载进度，也没有任何可点的取消按钮。本单把加载行搬进
//! 活帧 —— 下坞（`UnifiedLowerDock`，`app.slint` 里 `if (root.show-lower-dock
//! || root.console-maximized)` 实例化）标签栏正下方，不分 Tab 常驻。
//!
//! 本片钉的是**活窗口**那一侧（宿主接线那一侧由 428 的判据钉）：
//! ① 加载中行在活树里、文案随 `open-project-status` 走、平时不在树里；
//! ② 行里的取消按钮可点，且按下去置宿主取消标志（`cancel_requested()`）。
//!
//! ## 反向腿（怎么变红）
//!
//! * 把行从下坞里拿掉（或改回 `if false`）⇒ ① 红（树里找不到行）；
//! * 把行的 `accessible-value` 改绑到常量 ⇒ ① 红（第二段文案对不上）；
//! * 把取消按钮的 `accessible-action-default` / `TouchArea.clicked` 从
//!   `root.cancel-open-project()` 上拿掉 ⇒ ② 红（标志还是 false）。
//!
//! 平台约束：`slint::platform::set_platform` 线程局部、每线程一次 ⇒ 每个
//! `#[test]` 只建一个窗口（与 `tests/registry_repointed_ids_live.rs` 同款）。

#![allow(unused)]
#[path = "common/mod.rs"]
mod common;

use std::rc::Rc;

use common::ScriptedPicker;
use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::render::{LivePort, report_line};
use yeban_ui_test_port::{Permission, Size, UiTestPort as _};

/// 生产窗口的唯一构造入口（`run_gui` 用的同一条；与
/// `tests/registry_repointed_ids_live.rs` 同款）。
fn build(size: Size) -> LivePort<MainWindow> {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    LivePort::new(size, Permission::ReadOnly, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口")
}

/// 抓一帧再重读树：379 的教训 —— 属性改了之后树要等一帧才同步。
fn fresh_tree(port: &mut LivePort<MainWindow>) {
    port.window().capture().expect("必须能重绘一帧");
    port.refresh_tree(None).expect("必须能重抓树");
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

/// ① 加载中行在活树里、文案随 `open-project-status` 走；平时不在树里。
#[test]
fn loading_row_is_visible_in_the_live_frame_and_follows_status() {
    let mut port = build(Size::new(1440, 900));
    // 强引用一份窗口句柄：`port.ui()` 的借用不能横跨 `fresh_tree(&mut port)`。
    let ui = slint::ComponentHandle::clone_strong(port.ui());
    // 平时（不在加载）：行与取消按钮都不进树 ⇒ 默认帧逐像素不变的那一面。
    fresh_tree(&mut port);
    assert!(
        !port.tree().contains("open-project-loading-row"),
        "不在加载时行不许在活树里（平时 `if` 不进树）"
    );
    assert!(
        !port.tree().contains("cancel-open-project-button"),
        "不在加载时取消按钮不许在活树里"
    );

    // 亮起加载：行进树，标签是注册表原文在当前区域的译文，值就是进度文案。
    ui.set_open_project_loading(true);
    ui.set_open_project_status("正在读取工程文件… 0%".into());
    fresh_tree(&mut port);
    let row = port
        .tree()
        .find_by_id("open-project-loading-row")
        .unwrap_or_else(|| panic!("加载中行必须在活树里"));
    assert_eq!(
        row.label,
        expected_label_for_current_locale("正在打开工程"),
        "行的活树标签必须是注册表原文在当前区域的译文"
    );
    assert_eq!(
        row.value.as_deref(),
        Some("正在读取工程文件… 0%"),
        "行的 accessible-value 必须是此刻的进度文案"
    );
    let bounds = row.bounds.expect("行必须有几何包围盒");
    assert!(
        (26..=30).contains(&bounds.height),
        "行高必须是 28px（下坞标签栏下那一行）；实测 h={}",
        bounds.height
    );
    let cancel = port
        .tree()
        .find_by_id("cancel-open-project-button")
        .unwrap_or_else(|| panic!("加载中取消按钮必须在活树里"));
    assert_eq!(
        cancel.label,
        expected_label_for_current_locale("取消打开工程（当前工程一位不动）"),
        "取消按钮的活树标签必须是注册表原文在当前区域的译文"
    );
    report_line("[T-FIX-566] 加载行在活树里，文案=正在读取工程文件… 0%，行高 28px");

    // 文案跟着走：换一段状态，行的值必须跟着换（⛔ 不是写死的字面量）。
    ui.set_open_project_status("正在解码工程容器… 55%".into());
    fresh_tree(&mut port);
    let row = port
        .tree()
        .find_by_id("open-project-loading-row")
        .unwrap_or_else(|| panic!("换文案后行必须还在活树里"));
    assert_eq!(
        row.value.as_deref(),
        Some("正在解码工程容器… 55%"),
        "行的 accessible-value 必须跟着 open-project-status 走"
    );
    report_line("[T-FIX-566] 文案跟到 正在解码工程容器… 55%");

    // 收掉加载：行与按钮都出树。
    ui.set_open_project_loading(false);
    fresh_tree(&mut port);
    assert!(
        !port.tree().contains("open-project-loading-row"),
        "收掉加载后行必须出树"
    );
    assert!(
        !port.tree().contains("cancel-open-project-button"),
        "收掉加载后取消按钮必须出树"
    );
}

/// ② 行里的取消按钮可点，且按下去置宿主取消标志。
///
/// 只接取消那一条回调（`wire_open_project` 的 ③ 号臂）：不触发真的加载 ——
// 标志位本身就是按钮的落点，428 的判据已钉\"置标志 ⇒ 排空出 cancelled\"那一段。
#[test]
fn cancel_button_in_the_live_frame_sets_the_host_cancel_flag() {
    let mut port = build(Size::new(1440, 900));
    // 强引用一份窗口句柄：`port.ui()` 的借用不能横跨 `fresh_tree(&mut port)`。
    let ui = slint::ComponentHandle::clone_strong(port.ui());
    // 与 `tests/open_project_background_load.rs::wire` 同款接线（picker 不会被
    // 调到 —— 本判据不触发打开，只按取消）。
    let initial = yeban_model::samples::default_project();
    let undo_port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<open-project-loading-row-cancel>",
            "yeban-app",
            initial,
            1_760_000_000_000,
        )
        .expect("撤销会话必须能打开"),
    ));
    let picker =
        ScriptedPicker::answering_open(std::path::PathBuf::from("/nonexistent/nope.yeban"));
    let picker: Rc<dyn yeban_app::file_picker::FilePicker> = picker;
    let runtime: Rc<dyn host::OpenProjectRuntime> = Rc::new(host::PortOpenProject {
        port: Rc::clone(&undo_port),
        production: None,
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    });
    let state = host::wire_open_project(&ui, picker, Rc::clone(&runtime), false, None);

    // 行亮起后按取消：与鼠标点击逐字同一段落点（无障碍默认动作）。
    ui.set_open_project_loading(true);
    ui.set_open_project_status("正在读取工程文件… 0%".into());
    fresh_tree(&mut port);
    let handle = find_by_accessible_id(&ui, "cancel-open-project-button")
        .unwrap_or_else(|| panic!("活树里必须有取消按钮"));
    handle.invoke_accessible_default_action();
    assert!(
        state.cancel_requested(),
        "按了活帧里的取消按钮，宿主取消标志必须置上"
    );
    assert_eq!(
        ui.get_open_project_status().to_string(),
        "正在取消…",
        "按取消后状态行必须同步写一句\"正在取消…\"（取消回调的同步写）"
    );
    report_line("[T-FIX-566] 活帧取消按钮按下 ⇒ cancel_requested=true，状态=正在取消…");
}
