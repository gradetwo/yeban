//! T-FIX-1925 / ISS-MX21N79F-C3480C：未命名工程按 `Ctrl+S` 必须走「另存为」
//! 并更新标题与状态栏；已命名工程仍直接保存、不弹对话框。
//!
//! 红：修复前 no-target 那一跳用 `保存工程` 标题问对话框，且落盘后标题仍是装配期样本名。
//! 绿：问 `另存为`，落盘后标题取新文件名，状态栏报已保存；已命名工程 `Ctrl+S` 零次弹窗。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::file_picker::FilePicker;
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_model::YebanProjectV1;

#[path = "common/mod.rs"]
mod common;
use common::ScriptedPicker;

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-tfix1925-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("临时目录");
    dir
}

#[test]
fn ctrl_s_on_unnamed_project_asks_save_as_and_named_one_saves_directly() {
    let _tier1 =
        yeban_ui_test_port::render::Tier1Window::install(yeban_ui_test_port::Size::new(1440, 900))
            .expect("Tier-1 无头平台");

    let project: YebanProjectV1 = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = yeban_app::scene::DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 1).expect("生产窗口");
    host::apply_language(&ui, yeban_app::cli::Language::ZhCn);

    let dir = scratch("unnamed");
    let target = dir.join("new-project.yeban");

    // ① 未命名工程：装配期没有目标路径。
    let picker = ScriptedPicker::answering_save(target.clone());
    host::wire_save(
        &ui,
        host::SaveStatus {
            target: None,
            project: Rc::new(RefCell::new(project.clone())),
        },
        None,
        picker.clone(),
        #[cfg(feature = "in-process-mcp")]
        None,
        #[cfg(not(feature = "in-process-mcp"))]
        None,
    );
    let ctx = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(&ui, ctx, None, None, None);

    assert!(ui.invoke_key_action("s".into(), false, true, false, false));
    assert_eq!(picker.call_count("save"), 1, "Ctrl+S 必须问一次对话框");
    let request = picker.last_request("save").expect("另存为请求");
    assert_eq!(
        request.title, "另存为",
        "未命名工程的保存必须走另存为，实际 {}",
        request.title
    );
    eprintln!(
        "DBG calls={} status={:?} title={:?}",
        picker.call_count("save"),
        ui.get_save_status(),
        ui.get_window_title()
    );
    assert!(target.exists(), "另存为必须落盘");
    assert!(
        ui.get_save_succeeded(),
        "落盘后状态栏必须报成功，实际 {:?}",
        ui.get_save_status()
    );
    assert_eq!(
        ui.get_window_title().as_str(),
        "new-project",
        "落盘后标题必须指向新文件，实际 {:?}",
        ui.get_window_title()
    );

    // ② 已命名工程：同样 Ctrl+S，直接保存、一次对话框都不弹。
    let named_picker = ScriptedPicker::answering_save(dir.join("should-not-exist.yeban"));
    host::wire_save(
        &ui,
        host::SaveStatus {
            target: Some(target.clone()),
            project: Rc::new(RefCell::new(project)),
        },
        None,
        named_picker.clone(),
        #[cfg(feature = "in-process-mcp")]
        None,
        #[cfg(not(feature = "in-process-mcp"))]
        None,
    );
    assert!(ui.invoke_key_action("s".into(), false, true, false, false));
    assert_eq!(
        named_picker.call_count("save"),
        0,
        "已命名工程 Ctrl+S 必须直接保存，不弹对话框"
    );
    assert!(
        !dir.join("should-not-exist.yeban").exists(),
        "已命名工程不得写到别处"
    );
}
