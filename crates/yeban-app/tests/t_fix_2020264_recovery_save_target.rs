//! T-FIX-2020264 回归：kill → 草稿恢复 → Ctrl+S 必须写回原工程路径。
//!
//! 旧实现把恢复会话的保存落点一律置空，恢复后按 Ctrl+S 走原生另存为，
//! 原工程 mtime/size 不变。新口径：`.yeban.autosave` / `.recover` 等可
//! 无歧义还原的恢复路径绑定回原工程；无原路径的恢复文件才置空并响亮提示。
//! Ctrl+S（`on_save_project`）与顶栏 Save 共用同一保存回调与本落点。

use std::path::Path;

use yeban_app::autosave;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::open::{ProjectOpenOptions, open_project_document_file};
use yeban_app::save::save_archive_file;
use yeban_app::scene::DemoScene;
use yeban_model::container::ProjectArchive;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn archive_with_title(title: &str) -> ProjectArchive {
    let mut project = yeban_model::samples::filled_project();
    project.title = title.to_owned();
    ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: yeban_model::samples::filled_project_assets(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    }
}

fn write_project(path: &Path, archive: &ProjectArchive) {
    yeban_app::project_lock::with_session_lock_for(path, |held| match held {
        Some(guard) => yeban_app::save::save_archive_file_with_lock(archive, path, guard),
        None => save_archive_file(archive, path),
    })
    .expect("写出测试工程");
}

#[test]
fn kill_recover_ctrl_s_writes_back_to_original_project_not_save_as() {
    let dir = std::env::temp_dir().join(format!("yeban-tfix2020264-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("临时目录");
    let project_path = dir.join("lesson.yeban");
    let draft_path = autosave::draft_path(&project_path);

    // 杀进程前：原工程是 before-kill，草稿里是未保存的 after-kill。
    write_project(&project_path, &archive_with_title("before-kill"));
    write_project(&draft_path, &archive_with_title("after-kill"));
    assert_eq!(
        open_project_document_file(&project_path, &ProjectOpenOptions::default())
            .expect("读原工程")
            .archive
            .project
            .title,
        "before-kill",
        "kill 后原工程应仍是旧内容"
    );

    // 无原路径的恢复文件（临时 id 不合法，无法还原原路径）：仍走另存并响亮提示。
    let unknown = dir.join("lesson.yeban.tmp-bad");
    assert!(autosave::is_recovery_session_path(&unknown));
    assert_eq!(
        host::save_target_after_open(false, &unknown),
        None,
        "无法还原原工程的恢复文件不得绑定保存落点"
    );

    let view = ViewState::from_project(&yeban_model::samples::filled_project()).expect("投影");
    let scene = DemoScene::from_view(&view);
    let window = LivePort::new(
        Size::new(scene.viewport_width, scene.viewport_height),
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 平台 + 主窗口");
    let ui = window.ui();

    host::apply_opened_project_save_status(ui, Some(&unknown));
    assert_eq!(autosave::current_target(), None, "无原路径不得绑定落点");
    assert!(!ui.get_save_succeeded());
    assert!(
        ui.get_save_status().contains("还没有磁盘落点"),
        "无原路径恢复必须响亮提示另存，实测：{}",
        ui.get_save_status()
    );

    // 恢复会话：打开草稿 → 口径应绑定回原工程，绝不能绑定 .autosave 本身。
    assert_eq!(
        host::save_target_after_open(false, &draft_path),
        Some(project_path.clone()),
        "草稿恢复后的保存落点必须是原工程路径"
    );
    host::apply_opened_project_save_status(ui, Some(&draft_path));
    assert_eq!(
        autosave::current_target(),
        Some(project_path.clone()),
        "恢复后 Ctrl+S 读取的保存目标应指向原工程"
    );
    assert!(!ui.get_save_succeeded(), "恢复内容尚未正式落盘");
    assert!(
        ui.get_window_title().contains("lesson"),
        "恢复后标题应指向原工程 stem，实测：{}",
        ui.get_window_title()
    );

    // 恢复载入草稿内容，模拟用户按 Ctrl+S：写回 current_target（原工程），
    // 成功后走与保存完成相同的草稿清理。
    let restored = open_project_document_file(&draft_path, &ProjectOpenOptions::default())
        .expect("恢复草稿")
        .archive;
    assert_eq!(restored.project.title, "after-kill");
    autosave::remember_recovered_draft(&draft_path);
    let target = autosave::current_target().expect("恢复后必须有原工程落点");
    write_project(&target, &restored);
    autosave::note_saved(&target).expect("清理原工程草稿");
    autosave::discard_recovered_draft().expect("清理已消费恢复草稿");

    assert_eq!(
        open_project_document_file(&project_path, &ProjectOpenOptions::default())
            .expect("重开原工程")
            .archive
            .project
            .title,
        "after-kill",
        "恢复内容必须写回原工程路径"
    );
    assert!(!draft_path.exists(), "保存成功后应清理已消费的恢复草稿");
    assert!(!unknown.exists());
    yeban_app::project_lock::release_session_lock();
    let _ = std::fs::remove_dir_all(&dir);
}
