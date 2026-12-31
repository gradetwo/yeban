//! T-FIX-2020364 端到端回归：从模板/演示新建的未命名副本绝不能把来源文件绑定为
//! 保存落点；命名工程 Ctrl+S 仍直写原文件。
//!
//! 旧实现：`commit_switch` 把模板路径当 `open_project_session` 的 label，控制面
//! Authority 的 `active_path` 指向模板；心跳把它同步成保存落点/autosave，Ctrl+S
//! 直接覆写用户模板。本判据走真实 InProcessMcp + Authority UndoPort + PortOpenProject + LivePort 窗口 + `wire_save`，
//! 覆盖：模板为空落点（拒绝无落点保存、另存到新路径不回写模板）、演示同口径、命名工程直写原文件。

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
use yeban_app::mcp_mount::{InProcessMcp, ProjectAuthorityHandle, SessionSource};
use yeban_app::open::{ProjectOpenOptions, open_project_document_file};
use yeban_app::save::save_archive_file;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::UndoPort;
use yeban_model::container::ProjectArchive;
use yeban_model::{Op, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

/// 同一进程内的保存 worker 与 autosave 槽是全局的；判据串行跑，避免互相抢
/// `SAVE_IN_FLIGHT`/线程局部落点。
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
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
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

fn make_harness(untitled: bool) -> Harness {
    let initial_project = yeban_model::samples::filled_project();
    let mount = InProcessMcp::start_for_project(
        true,
        initial_project.clone(),
        SessionSource::InMemory(PathBuf::from("initial-project")),
        yeban_model::samples::filled_project_assets(),
    )
    .expect("启动进程内控制面")
    .expect("请求已开启，控制面必须存在");
    let authority = mount.project_authority();
    let port = Rc::new(UndoPort::from_authority(authority.clone()));
    let view = ViewState::from_project(&initial_project).expect("初始工程投影");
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
                    target: host::save_target_after_open(untitled, path),
                    project: shared.clone(),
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

fn same_file_path(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(ca), Ok(cb)) if ca == cb
        )
}

#[test]
fn template_copy_never_overwrites_user_template_and_save_as_writes_new_file() {
    let _gate = test_guard();
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix2020364-template-{}",
        yeban_model::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("临时目录");
    let template = dir.join("user-template.yeban");
    write_project(&template, &archive_with_title("template-original"));
    let template_bytes = std::fs::read(&template).expect("模板字节");

    let h = make_harness(true);
    let ui = h.window.ui();
    let archive = open_project_document_file(&template, &ProjectOpenOptions::default())
        .expect("读模板")
        .archive;
    let label = template.display().to_string();
    h.runtime
        .open_archive_runtime(ui, &label, archive, template.parent(), None)
        .expect("模板以未命名副本打开");

    let bound = simulate_heartbeat_save_sync(&h);
    let autosave_after_open = autosave::current_target();

    edit_title(&h.port, "edited-from-template");

    // 先测无落点保存：picker 取消 / 无对话框 ⇒ 不得写模板，必须响亮反馈未保存。
    ui.invoke_save_project();
    let _ = wait_until(
        || {
            std::fs::read(&template).map_or(true, |bytes| bytes != template_bytes)
                || ui.get_save_status().contains("保存已取消")
        },
        2_000,
    );
    let template_after_save = std::fs::read(&template).expect("模板字节");
    assert_eq!(
        template_after_save, template_bytes,
        "Ctrl+S 无落点保存不得覆写用户模板（activePath={bound:?}, autosave={autosave_after_open:?}）"
    );
    assert_ne!(
        bound.as_deref(),
        Some(template.as_path()),
        "模板路径不得成为控制面保存落点"
    );
    assert_eq!(
        autosave_after_open, None,
        "模板副本不得把模板登记为 autosave 落点"
    );
    assert!(
        ui.get_save_status().contains("保存已取消"),
        "无落点保存必须响亮提示未保存，实测：{}",
        ui.get_save_status()
    );
    assert_eq!(
        h.picker.call_count("save"),
        1,
        "无落点保存必须先问另存选择器"
    );

    // 首次保存走另存选择器：写新文件，模板字节不变。
    let copy = dir.join("saved-copy.yeban");
    h.picker.set_save_answer(Some(copy.clone()));
    ui.invoke_save_project();
    assert!(
        wait_until(
            || copy.exists()
                && h.authority
                    .active_path()
                    .as_deref()
                    .is_some_and(|active| same_file_path(active, &copy)),
            5_000,
        ),
        "首次保存应走另存选择器写新文件；status={} authority={:?} calls={}",
        ui.get_save_status(),
        h.authority.active_path(),
        h.picker.call_count("save")
    );
    assert_eq!(
        h.picker.call_count("save"),
        2,
        "第二次保存必须再次询问另存选择器"
    );
    assert_eq!(
        std::fs::read(&template).expect("模板字节"),
        template_bytes,
        "另存后模板字节必须保持不变"
    );
    assert_eq!(
        read_title(&copy),
        "edited-from-template",
        "新文件应包含编辑内容"
    );
    assert_eq!(
        read_title(&template),
        "template-original",
        "模板内容不得变化"
    );

    // 直接经控制面保存到模板路径也必须响亮拒绝。
    let err = h
        .authority
        .save_to(&template)
        .expect_err("模板来源路径必须拒绝覆盖");
    assert!(
        format!("{err:?}").contains("拒绝覆盖"),
        "拒绝原因必须响亮，实测：{err:?}"
    );
    assert_eq!(std::fs::read(&template).expect("模板字节"), template_bytes);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn demo_copy_has_no_save_target_and_refuses_overwriting_demo() {
    let _gate = test_guard();
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix2020364-demo-{}",
        yeban_model::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("临时目录");
    let demo = dir.join("builtin-demo.yeban");
    write_project(&demo, &archive_with_title("demo-original"));
    let demo_bytes = std::fs::read(&demo).expect("demo 字节");

    let h = make_harness(true);
    let ui = h.window.ui();
    let archive = open_project_document_file(&demo, &ProjectOpenOptions::default())
        .expect("读 demo")
        .archive;
    h.runtime
        .open_archive_runtime(
            ui,
            &format!("file:{}", demo.display()),
            archive,
            demo.parent(),
            None,
        )
        .expect("demo 以未命名副本打开");
    let bound = simulate_heartbeat_save_sync(&h);
    assert_eq!(bound, None, "演示副本不得绑定保存落点");
    assert_eq!(autosave::current_target(), None, "演示不得绑定 autosave");
    let err = h
        .authority
        .save_to(&demo)
        .expect_err("演示来源路径必须拒绝覆盖");
    assert!(format!("{err:?}").contains("拒绝覆盖"), "实测：{err:?}");
    assert_eq!(std::fs::read(&demo).expect("demo 字节"), demo_bytes);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn named_project_ctrl_s_still_writes_back_to_original_file() {
    let _gate = test_guard();
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix2020364-named-{}",
        yeban_model::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("临时目录");
    let named = dir.join("named-song.yeban");
    write_project(&named, &archive_with_title("named-original"));

    let h = make_harness(false);
    let ui = h.window.ui();
    let archive = open_project_document_file(&named, &ProjectOpenOptions::default())
        .expect("读命名工程")
        .archive;
    h.runtime
        .open_archive_runtime(
            ui,
            &named.display().to_string(),
            archive,
            named.parent(),
            Some(&named),
        )
        .expect("命名工程打开");
    let bound = simulate_heartbeat_save_sync(&h);
    assert_eq!(
        bound.as_deref(),
        Some(named.as_path()),
        "命名工程落点应为原文件"
    );
    assert_eq!(
        autosave::current_target(),
        Some(named.clone()),
        "autosave 应跟原文件"
    );

    edit_title(&h.port, "named-edited");
    ui.invoke_save_project();
    assert!(
        wait_until(|| read_title(&named) == "named-edited", 5_000),
        "命名工程 Ctrl+S 必须直写原文件；status={}",
        ui.get_save_status()
    );
    assert!(
        h.authority
            .active_path()
            .as_deref()
            .is_some_and(|active| same_file_path(active, &named)),
        "命名工程保存后落点仍是原文件：got={:?} expected={}",
        h.authority.active_path(),
        named.display()
    );
    let _ = std::fs::remove_dir_all(&dir);
}
