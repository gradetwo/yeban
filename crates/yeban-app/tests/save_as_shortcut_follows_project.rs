//! ISS-MX4RG7WX-B9A8B2：`Ctrl/Cmd+Shift+S` 必须打开另存为，默认名取工程标题，
//! 覆盖既有文件必须先确认；与 `Ctrl+S` 共用同一条保存链。
//!
//! 红（修前）：`host::wire_save` 的另存为请求写死 `"project.yeban"`，且选中的路径
//! 已存在时直接覆盖；本判据的第一段因建议名不符变红，第二段因 `confirm_overwrite`
//! 一次都没被问变红。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Mutex;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_model::YebanProjectV1;

#[path = "common/mod.rs"]
mod common;
use common::ScriptedPicker;

/// 进程级 Slint testing backend 只能串行安装。
static WINDOW_LOCK: Mutex<()> = Mutex::new(());

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-tfix2004155-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("临时目录");
    dir
}

fn build_window(
    project: &YebanProjectV1,
) -> (yeban_app::ui::MainWindow, Rc<RefCell<InputContext>>) {
    let view = ViewState::from_project(project).expect("投影");
    let scene = yeban_app::scene::DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 1).expect("生产窗口");
    host::apply_language(&ui, yeban_app::cli::Language::ZhCn);
    let ctx = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(&ui, Rc::clone(&ctx), None, None, None);
    (ui, ctx)
}

#[test]
fn ctrl_shift_s_opens_save_as_with_the_project_title_as_default_name() {
    let _lock = WINDOW_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _tier1 =
        yeban_ui_test_port::render::Tier1Window::install(yeban_ui_test_port::Size::new(1440, 900))
            .expect("Tier-1 无头平台");

    let project: YebanProjectV1 = yeban_model::samples::filled_project();
    let (ui, _ctx) = build_window(&project);

    let dir = scratch("shortcut");
    let old_target = dir.join("old.yeban");
    let new_target = dir.join("new.yeban");
    let picker = ScriptedPicker::answering_save(new_target.clone());
    host::wire_save(
        &ui,
        host::SaveStatus {
            target: Some(old_target.clone()),
            project: Rc::new(RefCell::new(project.clone())),
        },
        None,
        picker.clone(),
        #[cfg(feature = "in-process-mcp")]
        None,
        #[cfg(not(feature = "in-process-mcp"))]
        None,
    );

    // 大写 `S` 正是 Slint 在 Shift 按下时给 `KeyEvent.text` 的形态；宿主必须自己
    // 小写化后仍命中 `SaveProjectAs`（⛔ 不依赖界面层另发一条键）。
    assert!(
        ui.invoke_key_action("S".into(), true, true, false, false),
        "Ctrl+Shift+S 必须被宿主消费"
    );
    assert_eq!(picker.call_count("save"), 1, "另存为必须问一次对话框");
    let request = picker.last_request("save").expect("另存为请求");
    assert_eq!(request.title, "另存为");
    assert_eq!(
        request.file_name.as_deref(),
        Some("Yeban Model Core Sample.yeban"),
        "默认文件名必须取工程标题，⛔ 不是固定 project.yeban"
    );
    assert_eq!(
        request.directory.as_ref(),
        Some(&dir),
        "另存为应从当前工程所在目录开始"
    );
    assert!(!old_target.exists(), "夹具：旧目标不该先存在");
    assert!(new_target.exists(), "另存为必须真的落盘到新路径");
}

#[test]
fn save_as_refuses_to_overwrite_an_existing_file_until_confirmed() {
    let _lock = WINDOW_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _tier1 =
        yeban_ui_test_port::render::Tier1Window::install(yeban_ui_test_port::Size::new(1440, 900))
            .expect("Tier-1 无头平台");

    let project: YebanProjectV1 = yeban_model::samples::filled_project();
    let (ui, _ctx) = build_window(&project);

    let dir = scratch("overwrite");
    let current = dir.join("current.yeban");
    std::fs::write(&current, b"old project bytes").expect("夹具写当前文件");
    let picked = dir.join("existing.yeban");
    std::fs::write(&picked, b"must not be overwritten").expect("夹具写既有文件");

    // ① 覆盖确认回答"取消"：一位不动。
    let picker = ScriptedPicker::answering_save(picked.clone());
    host::wire_save(
        &ui,
        host::SaveStatus {
            target: Some(current.clone()),
            project: Rc::new(RefCell::new(project)),
        },
        None,
        picker.clone(),
        #[cfg(feature = "in-process-mcp")]
        None,
        #[cfg(not(feature = "in-process-mcp"))]
        None,
    );
    assert!(ui.invoke_key_action("S".into(), true, true, false, false));
    assert_eq!(picker.call_count("save"), 1, "另存为必问一次");
    assert_eq!(
        picker.overwrite_call_count(),
        1,
        "选中既有文件必须先问覆盖确认"
    );
    assert_eq!(
        std::fs::read(&picked).expect("读既有文件"),
        b"must not be overwritten".to_vec(),
        "取消覆盖 ⇒ 既有文件一个字节都不能变"
    );
    assert_eq!(
        ui.get_save_status().as_str(),
        "",
        "取消覆盖不是失败，不写回执"
    );

    // ② 覆盖确认回答"确定"：才允许走同一条保存链写下去。
    picker.set_overwrite_answer(true);
    assert!(ui.invoke_key_action("S".into(), true, true, false, false));
    assert_eq!(picker.overwrite_call_count(), 2, "第二次仍要显式问一次");
    assert!(ui.get_save_succeeded(), "确认后必须保存成功");
    let written = std::fs::read(&picked).expect("读覆盖后的文件");
    assert!(
        written.len() > b"must not be overwritten".len(),
        "确认覆盖后必须真的写入工程归档"
    );
    assert_eq!(
        std::fs::read(&current).expect("读当前文件"),
        b"old project bytes".to_vec(),
        "另存为不得改写原工程"
    );
}
