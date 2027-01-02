//! T-FIX-2021015：运行时切换语言后底栏常驻回执与保存状态即时重投影。
//!
//! 回归 ISS-MYBM37WN-5B4D08：切 de-DE 后 `module-receipt-text` 仍停在中文
//! 「自动保存已暂停…」，新建空白工程的 `status-bar-save-status` 也未刷新；
//! 切回 zh-CN 必须同步恢复。这里走真实 Slint 控件属性，不测内部字符串函数。

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host::{self, ModulePaths};
use yeban_app::i18n::tr_in;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn pump_for(d: Duration) {
    let start = std::time::Instant::now();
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

fn node_value(port: &mut LivePort<MainWindow>, id: &str) -> String {
    let tree = port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("missing control `{id}`"));
    node.value.clone().unwrap_or_else(|| node.label.clone())
}

#[test]
fn runtime_language_switch_reprojects_bottom_receipt_and_save_status() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1920, 1080), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);

    let session = UndoSession::open(
        "t20270102_tfix_2021015_runtime_language_bottom_status",
        "ui-test",
        project.clone(),
        1,
    )
    .expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    let _midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(yeban_app::file_picker::NoPicker),
    );

    // 1) 触发常驻自动保存暂停提示（无磁盘落点：新建空白工程/未保存会话的真实状态）。
    yeban_app::autosave::set_current_target(None);
    let last_written = Rc::new(RefCell::new(None));
    let last_generation = Rc::new(Cell::new(0));
    assert_eq!(
        host::autosave_draft_tick(port.ui(), &undo, &last_written, &last_generation),
        host::DraftTick::SkippedNoTarget
    );
    // 2) 新建空白工程/无落点保存状态：未保存到磁盘。
    host::apply_opened_project_save_status(port.ui(), None::<&Path>);
    pump_for(Duration::from_millis(80));
    let _ = port.refresh_tree(None).expect("tree");

    let zh_paused = format!(
        "{}{}",
        tr_in(Language::ZhCn, "自动保存已暂停："),
        tr_in(
            Language::ZhCn,
            "当前会话还没有磁盘落点，按「保存」或「另存为」后自动开始"
        )
    );
    let zh_save = tr_in(Language::ZhCn, "未保存（当前工程尚未保存到磁盘）");
    assert_eq!(port.ui().get_module_status_text().as_str(), zh_paused);
    assert_eq!(port.ui().get_save_status().as_str(), zh_save);
    assert_eq!(node_value(&mut port, "module-receipt-text"), zh_paused);
    assert_eq!(node_value(&mut port, "status-bar-save-status"), zh_save);

    // 3) 运行时切 de-DE：底栏回执与保存格立即德文、不残留中文；切回 zh-CN 恢复。
    assert!(host::apply_language(port.ui(), Language::DeDe));
    pump_for(Duration::from_millis(80));
    let _ = port.refresh_tree(None).expect("tree");
    let de_paused = format!(
        "{}{}",
        tr_in(Language::DeDe, "自动保存已暂停："),
        tr_in(
            Language::DeDe,
            "当前会话还没有磁盘落点，按「保存」或「另存为」后自动开始"
        )
    );
    let de_save = tr_in(Language::DeDe, "未保存（当前工程尚未保存到磁盘）");
    assert_ne!(
        de_paused, zh_paused,
        "de translation missing for paused notice"
    );
    assert_ne!(de_save, zh_save, "de translation missing for save status");
    assert_eq!(port.ui().get_module_status_text().as_str(), de_paused);
    assert_eq!(port.ui().get_save_status().as_str(), de_save);
    let visible_receipt = node_value(&mut port, "module-receipt-text");
    let visible_save = node_value(&mut port, "status-bar-save-status");
    assert_eq!(visible_receipt, de_paused);
    assert_eq!(visible_save, de_save);
    assert!(
        !has_han(&visible_receipt),
        "de receipt has Han: {visible_receipt}"
    );
    assert!(
        !has_han(&visible_save),
        "de save status has Han: {visible_save}"
    );

    assert!(host::apply_language(port.ui(), Language::ZhCn));
    pump_for(Duration::from_millis(80));
    let _ = port.refresh_tree(None).expect("tree");
    assert_eq!(port.ui().get_module_status_text().as_str(), zh_paused);
    assert_eq!(port.ui().get_save_status().as_str(), zh_save);
    assert_eq!(node_value(&mut port, "module-receipt-text"), zh_paused);
    assert_eq!(node_value(&mut port, "status-bar-save-status"), zh_save);
}
