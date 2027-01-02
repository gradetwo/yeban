//! T-FIX-2021001：`--enable-mcp-http` 草稿恢复后 Ctrl+S 必须成功写回原工程；
//! 原工程被其它进程持锁时仍必须响亮拒绝且不覆盖。
#![cfg(feature = "in-process-mcp")]

mod common;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use common::ScriptedPicker;
use yeban_app::autosave;
use yeban_app::bridge::ViewState;
use yeban_app::file_picker::FilePicker;
use yeban_app::host::{self, OpenProjectAfter, PortOpenProject, SaveStatus};
use yeban_app::mcp_mount::{
    InProcessMcp, ProjectAuthorityHandle, SessionSource, local_project_authority,
};
use yeban_app::open::ProjectOpenOptions;
use yeban_app::open::open_project_document_file;
use yeban_app::save::save_archive_file;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::UndoPort;
use yeban_mcp::domain::store::{self, LockMode};
use yeban_model::container::ProjectArchive;
use yeban_model::{Op, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

static TEST_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn test_guard() -> std::sync::MutexGuard<'static, ()> {
    TEST_GATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn archive_with_title(title: &str) -> ProjectArchive {
    let project = YebanProjectV1 {
        title: title.to_owned(),
        ..YebanProjectV1::default()
    };
    ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: Vec::new(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    }
}

fn write_project(path: &Path, archive: &ProjectArchive) {
    save_archive_file(archive, path).expect("写出测试工程");
}

fn read_title(path: &Path) -> String {
    open_project_document_file(path, &ProjectOpenOptions::default())
        .expect("读回测试工程")
        .archive
        .project
        .title
}

fn wait_until(mut done: impl FnMut() -> bool, timeout_ms: u64) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(timeout_ms) {
        yeban_app::ui_scheduler::pump();
        yeban_ui_test_port::pump_event_loop();
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    yeban_app::ui_scheduler::pump();
    yeban_ui_test_port::pump_event_loop();
    done()
}

fn edit_title(port: &UndoPort, new_title: &str) {
    let old_title = port
        .with_project(|project| project.title.clone())
        .expect("活工程");
    port.commit_ops(
        yeban_model::project::now_unix_ms(),
        "编辑标题",
        vec![Op::SetTitle {
            old_title,
            new_title: new_title.to_owned(),
        }],
    )
    .expect("提交标题编辑");
}

struct Harness {
    window: LivePort<MainWindow>,
    port: Rc<UndoPort>,
    authority: ProjectAuthorityHandle,
    picker: Rc<ScriptedPicker>,
    runtime: PortOpenProject,
    _mount: InProcessMcp,
}

fn make_harness(source: SessionSource, initial: YebanProjectV1) -> Harness {
    yeban_ui_test_port::enable_event_loop_proxy();
    let mount = InProcessMcp::start_for_project(
        true,
        initial.clone(),
        source,
        yeban_model::samples::filled_project_assets(),
    )
    .expect("启动进程内控制面")
    .expect("请求已开启，控制面必须存在");
    let authority = mount.project_authority();
    let port = Rc::new(UndoPort::from_authority(authority.clone()));
    let view = ViewState::from_project(&initial).expect("初始工程投影");
    let scene = DemoScene::from_view(&view);
    let window = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let picker = ScriptedPicker::new();
    let picker_dyn: Rc<dyn FilePicker> = picker.clone();
    let port_after = Rc::clone(&port);
    let authority_after = authority.clone();
    let picker_after = Rc::clone(&picker_dyn);
    let after: OpenProjectAfter = Rc::new(
        move |ui: &MainWindow, path: &Path, _view: &ViewState| -> Result<(), String> {
            let shared = host::shared_project_for_session(
                &port_after,
                port_after
                    .with_project(|p| p.clone())
                    .as_ref()
                    .ok_or("无工程")?,
            );
            host::wire_save_with_engine(
                ui,
                SaveStatus {
                    target: host::save_target_after_open(false, path),
                    project: shared,
                },
                Some(Rc::clone(&port_after)),
                Rc::clone(&picker_after),
                Some(authority_after.clone()),
                None,
            );
            Ok(())
        },
    );
    let runtime = PortOpenProject {
        port: Rc::clone(&port),
        production: None,
        quanta: 0,
        after,
    };
    Harness {
        window,
        port,
        authority,
        picker,
        runtime,
        _mount: mount,
    }
}

fn simulate_heartbeat_save_sync(h: &Harness) -> Option<PathBuf> {
    let auth_path = h.port.authority_active_path();
    host::apply_opened_project_save_status(h.window.ui(), auth_path.as_deref());
    if let Some(path) = auth_path.as_deref() {
        host::retarget_autosave_target(h.window.ui(), path);
    }
    auth_path
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix2021001-{tag}-{}",
        yeban_model::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("临时目录");
    dir
}

fn reset_globals() {
    autosave::clear_recovered_draft_tracking();
    autosave::set_current_target(None);
    yeban_app::project_lock::release_session_lock();
}

#[test]
fn mcp_http_recovered_draft_ctrl_s_succeeds_and_external_lock_still_rejects() {
    // 说明：Slint Tier-1 平台每进程只能安装一次，两个场景合在同一测试里；
    // 外部持锁场景不依赖窗口，直接用本地权威会话验证保存闸门。
    let _gate = test_guard();
    reset_globals();
    let dir = temp_dir("own-lock");
    let project_path = dir.join("lesson.yeban");
    let draft_path = autosave::draft_path(&project_path);
    write_project(&project_path, &archive_with_title("before-kill"));
    write_project(&draft_path, &archive_with_title("after-kill"));
    let original_archive =
        open_project_document_file(&project_path, &ProjectOpenOptions::default())
            .expect("读原工程")
            .archive;

    // 模拟真实启动：--enable-mcp-http + --open 原工程，启动锁握在原路径上。
    let h = make_harness(
        SessionSource::WritableFile(project_path.clone()),
        original_archive.project.clone(),
    );
    let ui = h.window.ui();
    let draft_archive = open_project_document_file(&draft_path, &ProjectOpenOptions::default())
        .expect("读草稿")
        .archive;
    let draft_label = draft_path.display().to_string();
    h.runtime
        .open_archive_runtime(
            ui,
            &draft_label,
            draft_archive,
            draft_path.parent(),
            Some(&draft_path),
        )
        .expect("恢复草稿");
    autosave::remember_recovered_draft(&draft_path);

    let bound = simulate_heartbeat_save_sync(&h);
    println!(
        "after recovery: authority={:?} bound={bound:?} target={:?} status={:?} recovered={:?}",
        h.authority.active_path(),
        autosave::current_target(),
        ui.get_save_status(),
        autosave::current_recovered_draft()
    );
    assert_eq!(
        h.authority.active_path().as_deref(),
        Some(project_path.as_path()),
        "恢复会话的权威落点必须绑定回原工程，绝不留在草稿路径"
    );
    assert_eq!(autosave::current_target(), Some(project_path.clone()));
    assert_eq!(
        autosave::current_recovered_draft(),
        Some(draft_path.clone())
    );
    let status = ui.get_save_status().to_string();
    assert!(
        status.contains("恢复") || status.contains("立即保存"),
        "恢复后状态栏必须提示恢复草稿待保存，实测：{status}"
    );

    edit_title(&h.port, "after-kill-edited");
    ui.invoke_save_project();
    assert!(
        wait_until(
            || read_title(&project_path) == "after-kill-edited" && ui.get_save_succeeded(),
            5000
        ),
        "MCP HTTP 下恢复草稿后 Ctrl+S 必须写回原工程；status={} toast={}",
        ui.get_save_status(),
        ui.get_toast_message()
    );
    assert_eq!(read_title(&project_path), "after-kill-edited");
    assert_eq!(
        h.authority.active_path().as_deref(),
        Some(project_path.as_path())
    );
    assert_eq!(h.picker.call_count("save"), 0, "不得退化为另存为选择");
    assert!(!draft_path.exists(), "保存成功后应清理已消费草稿");
    assert!(
        ui.get_save_succeeded(),
        "保存成功状态必须落成绿色已保存，实测：{}",
        ui.get_save_status()
    );
    drop(h);
    reset_globals();
    let _ = std::fs::remove_dir_all(&dir);

    assert_external_lock_rejected_without_ui();
    assert_unknown_recovery_path_is_untitled_without_ui();
}

fn assert_external_lock_rejected_without_ui() {
    let dir = temp_dir("external-lock");
    let project_path = dir.join("locked.yeban");
    let draft_path = autosave::draft_path(&project_path);
    write_project(&project_path, &archive_with_title("before-kill"));
    write_project(&draft_path, &archive_with_title("after-kill"));
    let restored = open_project_document_file(&draft_path, &ProjectOpenOptions::default())
        .expect("读草稿")
        .archive
        .project;
    let held = store::lock(&project_path, LockMode::ExclusiveWrite).expect("外部提前持锁");

    let authority = local_project_authority(
        &YebanProjectV1::default(),
        &SessionSource::InMemory(PathBuf::from("initial-project")),
        Vec::new(),
        None,
    )
    .expect("本地权威会话");
    let port = Rc::new(UndoPort::from_authority(authority.clone()));
    let draft_label = draft_path.display().to_string();
    port.open_project_session(
        draft_label.as_str(),
        Some(&draft_path),
        restored,
        Vec::new(),
        &[],
        None,
        1,
    )
    .expect("权威会话打开恢复草稿");
    assert_eq!(
        authority.active_path().as_deref(),
        Some(project_path.as_path()),
        "恢复草稿在权威会话里绑定回原工程落点"
    );
    let error = authority
        .save_to(&project_path)
        .expect_err("原工程被外部持锁时必须响亮拒绝保存");
    let rendered = format!("{error:?}");
    println!("external lock error: {rendered}");
    assert!(
        rendered.contains("ProjectLocked")
            || rendered.contains("建议锁")
            || rendered.contains("占用"),
        "拒绝必须点名锁冲突，实测：{rendered}"
    );
    assert_eq!(
        read_title(&project_path),
        "before-kill",
        "被外部持锁时原工程绝不可被覆盖"
    );
    assert!(draft_path.exists(), "保存失败时恢复草稿必须保留");
    drop(held);
    reset_globals();
    let _ = std::fs::remove_dir_all(&dir);
}

fn assert_unknown_recovery_path_is_untitled_without_ui() {
    let dir = temp_dir("unknown-draft");
    let unknown = dir.join("lesson.yeban.tmp-bad");
    write_project(&unknown, &archive_with_title("draft-only"));
    let restored = open_project_document_file(&unknown, &ProjectOpenOptions::default())
        .expect("读草稿")
        .archive
        .project;
    assert!(autosave::is_recovery_session_path(&unknown));
    let authority = local_project_authority(
        &YebanProjectV1::default(),
        &SessionSource::InMemory(PathBuf::from("initial-project")),
        Vec::new(),
        None,
    )
    .expect("本地权威会话");
    let port = Rc::new(UndoPort::from_authority(authority.clone()));
    let label = unknown.display().to_string();
    port.open_project_session(
        label.as_str(),
        Some(&unknown),
        restored,
        Vec::new(),
        &[],
        None,
        1,
    )
    .expect("打开无原路径草稿");
    assert_eq!(
        authority.active_path(),
        None,
        "无法还原原工程的恢复文件必须按未命名副本打开，不得绑定草稿为保存目标"
    );
    let error = authority
        .save_to(&unknown)
        .expect_err("未命名副本不得回写草稿源文件");
    let rendered = format!("{error:?}");
    assert!(
        rendered.contains("untitledCopyRequiresPath") || rendered.contains("另存"),
        "拒绝必须说明需要另存，实测：{rendered}"
    );
    assert_eq!(read_title(&unknown), "draft-only", "草稿源文件不得被覆盖");
    reset_globals();
    let _ = std::fs::remove_dir_all(&dir);
}
