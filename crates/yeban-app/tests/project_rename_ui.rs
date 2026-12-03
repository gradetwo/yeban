//! T-FIX-2002067（返工 T-FIX-1504 / ISS-MX13VRXZ-C210DF）：
//! GUI 工程重命名入口、工程标题接通、撤销、持久化与「另存为不覆盖工程标题」端到端行为判据。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::render::Tier1Window;

#[path = "common/mod.rs"]
mod common;
use common::ScriptedPicker;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-t2002067-{tag}-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn project_rename_updates_title_undo_persist_and_survives_save_as() {
    let _tier1 = Tier1Window::install(Size::new(1440, 900)).expect("Tier-1 无头平台");
    let scratch = Scratch::new("rename");

    // 0. 静态入口守卫：文件菜单含「重命名工程...」，窗口标题绑定 window-title。
    let app_slint = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    assert!(
        app_slint.contains("MenuItem { title: @tr(\"重命名工程...\"); activated => { root.command-execute(\"file-rename-project\"); } }"),
        "文件菜单必须包含「重命名工程...」入口"
    );
    assert!(
        app_slint.contains("title: root.window-title != \"\" ? root.window-title : @tr(\"夜半\");"),
        "MainWindow.title 必须接通 root.window-title"
    );

    let project: YebanProjectV1 = yeban_model::samples::filled_project();
    let original_title = project.title.clone();
    assert!(!original_title.is_empty(), "样例工程初始标题非空");

    let port = Rc::new(UndoPort::new(
        UndoSession::open("<判据 T-FIX-2002067>", "yeban-app", project.clone(), 1)
            .expect("打开撤销会话"),
    ));
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 0).expect("生产窗口");
    host::apply_view(&ui, &view, 1440.0, 0.0);

    let _midi = host::wire_module_actions_with(
        &ui,
        Some(Rc::clone(&port)),
        ModulePaths::from_env(),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    let save_as_target = scratch.0.join("another-filename.yeban");
    let picker = ScriptedPicker::answering_save(save_as_target.clone());
    host::wire_save(
        &ui,
        host::SaveStatus {
            target: None,
            project: Rc::new(RefCell::new(project)),
        },
        Some(Rc::clone(&port)),
        picker.clone(),
        #[cfg(feature = "in-process-mcp")]
        None,
        #[cfg(not(feature = "in-process-mcp"))]
        None,
    );

    // 1. 打开重命名对话框 ⇒ 草稿预填当前工程标题，无错误。
    ui.invoke_open_rename_project();
    assert!(ui.get_rename_project_open(), "打开后重命名对话框必须可见");
    assert_eq!(
        ui.get_rename_project_draft().as_str(),
        original_title.as_str(),
        "打开时输入框必须预填当前工程标题"
    );
    assert_eq!(ui.get_rename_project_error().as_str(), "");

    // 2. 空白标题（trim 后为空）⇒ 响亮拒绝、弹窗不关、保留旧标题。
    ui.set_rename_project_draft("   \t  ".into());
    ui.invoke_confirm_rename_project();
    assert!(ui.get_rename_project_open(), "空白标题被拒时弹窗不得关闭");
    assert!(
        !ui.get_rename_project_error().is_empty(),
        "空白标题必须给出可见错误提示"
    );
    assert!(
        !ui.get_module_status_succeeded(),
        "空白标题回执成功位必须为 false"
    );
    assert_eq!(
        port.with_project(|p| p.title.clone()).as_deref(),
        Some(original_title.as_str()),
        "空白标题被拒后工程标题不得改变"
    );

    // 3. 取消 / Esc ⇒ 不改工程。
    ui.set_rename_project_draft("未确认草稿".into());
    ui.invoke_close_rename_project();
    assert!(!ui.get_rename_project_open(), "关闭后对话框必须隐藏");
    assert_eq!(
        port.with_project(|p| p.title.clone()).as_deref(),
        Some(original_title.as_str()),
        "取消重命名不得改变工程标题"
    );

    // 4. 改标题为中文「中」并确认 ⇒ 经 Op::SetTitle 提交、可见标题更新、可撤销。
    ui.invoke_open_rename_project();
    ui.set_rename_project_draft("  中  ".into());
    ui.invoke_confirm_rename_project();
    assert!(!ui.get_rename_project_open(), "确认成功后对话框必须关闭");
    assert!(
        ui.get_module_status_succeeded(),
        "确认重命名回执必须成功: {}",
        ui.get_module_status()
    );
    assert_eq!(
        port.with_project(|p| p.title.clone()).as_deref(),
        Some("中"),
        "权威工程 title 必须更新为「中」"
    );
    assert_eq!(
        ui.get_window_title().as_str(),
        "中",
        "可见窗口标题必须同步更新为「中」"
    );

    // 5. 另存为新文件名 `another-filename.yeban` ⇒ 工程标题与可见标题均不被文件名覆盖，且落盘持久化。
    ui.invoke_save_project_as();
    assert_eq!(picker.call_count("save"), 1, "另存为必须弹出一次保存框");
    assert!(save_as_target.exists(), "另存为必须落盘");
    assert_eq!(
        port.with_project(|p| p.title.clone()).as_deref(),
        Some("中"),
        "另存为不得覆盖权威工程标题"
    );
    assert_eq!(
        ui.get_window_title().as_str(),
        "中",
        "已重命名工程另存为后，窗口标题不得被文件名覆盖"
    );
    let reopened = yeban_app::open::open_project_file(&save_as_target).expect("重新打开已保存归档");
    assert_eq!(reopened.title, "中", "保存并重开工程后新标题「中」必须仍在");

    // 6. 撤销 ⇒ 恢复旧标题。
    let undo_outcome = port.perform(yeban_app::undo::UiAction::Undo);
    assert!(
        matches!(undo_outcome, yeban_app::undo::ActionOutcome::Changed { .. }),
        "撤销 Op::SetTitle 必须生效，实际 {undo_outcome:?}"
    );
    let undone_project = port.try_project().expect("读回撤销后工程");
    assert_eq!(
        undone_project.title, original_title,
        "撤销后权威工程标题必须恢复旧标题"
    );
    let undone_view = ViewState::from_project(&undone_project).expect("撤销后投影");
    host::apply_view(&ui, &undone_view, 1440.0, 0.0);
    assert_eq!(
        ui.get_window_title().as_str(),
        original_title.as_str(),
        "撤销并重投影后窗口标题必须恢复旧标题"
    );

    // 7. 权威拒绝提交 ⇒ 给出可见原因，弹窗不关，旧标题不变。
    port.refuse_next_commit_for_test();
    ui.invoke_open_rename_project();
    ui.set_rename_project_draft("被拒绝标题".into());
    ui.invoke_confirm_rename_project();
    assert!(ui.get_rename_project_open(), "权威拒绝时弹窗不得关闭");
    assert!(
        !ui.get_rename_project_error().is_empty(),
        "权威拒绝时必须给出可见原因"
    );
    assert_eq!(
        port.with_project(|p| p.title.clone()).as_deref(),
        Some(original_title.as_str()),
        "权威拒绝后旧标题不得改变"
    );
}
