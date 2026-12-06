//! T-FIX-2005986：GUI「工程信息」面写入 `author` / `metadata.description` /
//! `metadata.tags`，一次提交可撤销，并随工程存盘、重开读回。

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
            "yeban-t2005986-{tag}-{}-{}",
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
fn project_info_writes_author_description_tags_undo_persist_and_reopen() {
    let _tier1 = Tier1Window::install(Size::new(1440, 900)).expect("Tier-1 无头平台");
    let scratch = Scratch::new("info");

    // 0. 静态入口守卫：文件菜单含「工程信息...」；对话框带三个字段的稳定 accessible-id。
    let app_slint = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    assert!(
        app_slint.contains("MenuItem { title: @tr(\"工程信息...\"); activated => { root.command-execute(\"file-project-info\"); } }"),
        "文件菜单必须包含「工程信息...」入口"
    );
    let dialog_slint = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("ui/dialogs/project_info_dialog.slint"),
    )
    .expect("读 project_info_dialog.slint");
    for id in [
        "project-info-author-input",
        "project-info-description-input",
        "project-info-tags-input",
    ] {
        assert!(
            dialog_slint.contains(&format!("accessible-id: \"{id}\";")),
            "工程信息对话框必须登记 {id}"
        );
    }

    let mut project: YebanProjectV1 = yeban_model::samples::filled_project();
    project.author = "旧作者".to_owned();
    project.metadata.description = "旧描述".to_owned();
    project.metadata.tags = vec!["old".to_owned(), "带,逗号".to_owned()];

    let port = Rc::new(UndoPort::new(
        UndoSession::open("<判据 T-FIX-2005986>", "yeban-app", project.clone(), 1)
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
    let target = scratch.0.join("project-info.yeban");
    let picker = ScriptedPicker::answering_save(target.clone());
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

    // 1. 打开 ⇒ 三个字段都从权威工程预填；标签按「每行一个」编码。
    ui.invoke_open_project_info();
    assert!(ui.get_project_info_open(), "打开后工程信息对话框必须可见");
    assert_eq!(ui.get_project_info_author().as_str(), "旧作者");
    assert_eq!(ui.get_project_info_description().as_str(), "旧描述");
    assert_eq!(
        ui.get_project_info_tags().as_str(),
        "old\n带,逗号",
        "标签必须以换行编码，行内逗号原样保留"
    );
    assert_eq!(ui.get_project_info_error().as_str(), "");

    // 2. 取消 ⇒ 不改工程。
    ui.set_project_info_author("未确认作者".into());
    ui.invoke_close_project_info();
    assert!(!ui.get_project_info_open());
    assert_eq!(
        port.with_project(|p| p.author.clone()).as_deref(),
        Some("旧作者"),
        "取消不得改变作者"
    );

    // 3. 改三个字段并确认 ⇒ 单次 Batch 提交，值与编码都按约定归一化。
    ui.invoke_open_project_info();
    ui.set_project_info_author("  Bigboy  ".into());
    ui.set_project_info_description("  第一行\n第二行  ".into());
    ui.set_project_info_tags("  ambient  \n\n  demo  \n带,逗号  \n".into());
    ui.invoke_confirm_project_info();
    assert!(!ui.get_project_info_open(), "确认成功后对话框必须关闭");
    assert!(
        ui.get_module_status_succeeded(),
        "确认工程信息回执必须成功: {}",
        ui.get_module_status()
    );
    assert_eq!(
        port.with_project(|p| p.author.clone()).as_deref(),
        Some("Bigboy")
    );
    assert_eq!(
        port.with_project(|p| p.metadata.description.clone())
            .as_deref(),
        Some("第一行\n第二行")
    );
    assert_eq!(
        port.with_project(|p| p.metadata.tags.clone()),
        Some(vec![
            "ambient".to_owned(),
            "demo".to_owned(),
            "带,逗号".to_owned()
        ])
    );

    // 4. 另存并重开 ⇒ 三个注记都在归档里。
    ui.invoke_save_project_as();
    assert_eq!(picker.call_count("save"), 1, "另存为必须弹出一次保存框");
    assert!(target.exists(), "另存为必须落盘");
    let reopened = yeban_app::open::open_project_file(&target).expect("重新打开已保存归档");
    assert_eq!(reopened.author, "Bigboy", "重开后作者必须仍在");
    assert_eq!(
        reopened.metadata.description, "第一行\n第二行",
        "重开后描述必须仍在"
    );
    assert_eq!(
        reopened.metadata.tags,
        vec![
            "ambient".to_owned(),
            "demo".to_owned(),
            "带,逗号".to_owned()
        ],
        "重开后标签必须仍在"
    );

    // 5. 一次撤销 ⇒ 三个字段一起回退（证明打包成单个 Batch）。
    let undo_outcome = port.perform(yeban_app::undo::UiAction::Undo);
    assert!(
        matches!(undo_outcome, yeban_app::undo::ActionOutcome::Changed { .. }),
        "撤销工程信息 Batch 必须生效，实际 {undo_outcome:?}"
    );
    let undone = port.try_project().expect("读回撤销后工程");
    assert_eq!(undone.author, "旧作者");
    assert_eq!(undone.metadata.description, "旧描述");
    assert_eq!(undone.metadata.tags, vec!["old", "带,逗号"]);

    // 6. 权威拒绝 ⇒ 弹窗不关、给出可见原因、工程不变。
    port.refuse_next_commit_for_test();
    ui.invoke_open_project_info();
    ui.set_project_info_author("被拒绝作者".into());
    ui.invoke_confirm_project_info();
    assert!(ui.get_project_info_open(), "权威拒绝时弹窗不得关闭");
    assert!(
        !ui.get_project_info_error().is_empty(),
        "权威拒绝时必须给出可见原因"
    );
    assert_eq!(
        port.with_project(|p| p.author.clone()).as_deref(),
        Some("旧作者"),
        "权威拒绝后作者不得改变"
    );
}
