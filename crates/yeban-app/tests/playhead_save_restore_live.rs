//! 探针（T-FIX-2006185）：保存—重开播放头恢复（活窗口 + 真实引擎）。
//!
//! ① 打开带 `transport.playhead_ticks = Some(4800)` 的工程 ⇒ 界面与引擎走带都恢复到 4800；
//! ② 走带移到 9600 后按保存 ⇒ 落盘文件的 `transport.playhead_ticks` 是 9600；
//! ③ 打开无该键的旧工程 ⇒ 打开成功、播放头为 0、响亮不报错。
//!
//! 用**真实**的换工程实现（`PortOpenProject` + 控制驱动的 `ProductionLoop`），
//! 与 `new_project_swap_live.rs` 同款纪律。
//!
//! ⚠ 本文件只有一个 `#[test]`：`slint::platform::set_platform` 是线程局部的，
//! 与 `tests/open_project_ui.rs` 同款纪律。

#![allow(unused)]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::container::{ContainerLimits, read_project_container};
use yeban_ui_test_port::{LivePort, Permission, Size};

/// 撤销会话的"现在"（与 `open_project_ui.rs` 的常量同款）。
const NOW_MS: u64 = 1_760_000_000_000;

/// 窗口尺寸（与 `open_project_ui.rs` 同款）。
const WINDOW: Size = Size::new(1440, 900);

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-playhead-save-restore-live-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 一份**真的**落盘的工程容器（与 `open_project_save_status.rs` 同款写法：
/// filled_project 自带音频片段，纯工程入口按契约报 RequiresArchive，
/// 必须走归档入口并带上它引用的真实字节，夹具才自洽）。
fn write_container(dir: &Path, name: &str, project: &yeban_model::YebanProjectV1) -> PathBuf {
    let path = dir.join(name);
    yeban_app::save::save_archive_file(
        &yeban_model::container::ProjectArchive {
            project: project.clone(),
            history_dag: Vec::new(),
            proposals: None,
            assets: yeban_model::samples::filled_project_assets(),
            embedded_presets: Vec::new(),
            load_notes: Vec::new(),
        },
        &path,
    )
    .expect("写出一份真容器");
    assert!(path.exists(), "夹具：必须真的写出一份容器");
    path
}

/// 从落盘容器里读回工程的保存位。
fn read_playhead(path: &Path) -> Option<u64> {
    let bytes = std::fs::read(path).expect("读回落盘文件");
    let archive =
        read_project_container(&bytes, &ContainerLimits::default()).expect("落盘容器必须读得回");
    archive.project.transport.playhead_ticks
}

#[test]
fn save_reopen_restores_playhead_and_old_projects_default_to_zero() {
    let scratch = Scratch::new();
    // 工程 A：带保存位 4800；工程 B：旧工程（无该键）。
    let mut project_a = yeban_model::samples::filled_project();
    project_a.transport.playhead_ticks = Some(4800);
    let path_a = write_container(&scratch.dir, "a.yeban", &project_a);
    assert_eq!(
        read_playhead(&path_a),
        Some(4800),
        "夹具：A 落盘必须带保存位"
    );
    let project_b = yeban_model::samples::filled_project();
    assert_eq!(project_b.transport.playhead_ticks, None);
    let path_b = write_container(&scratch.dir, "b.yeban", &project_b);
    assert_eq!(read_playhead(&path_b), None, "夹具：B 落盘必须无保存位");

    // 起点：默认工程（无保存位），活窗口 + 真实引擎（控制驱动，不开声卡）。
    let start = yeban_model::samples::default_project();
    let view = ViewState::from_project(&start).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<playhead-save-restore-live>",
            "yeban-app",
            start.clone(),
            NOW_MS,
        )
        .expect("撤销会话必须能打开"),
    ));
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口必须装配成功");
    let window = slint::ComponentHandle::clone_strong(live.ui());
    let production = Rc::new(RefCell::new(
        host::ProductionLoop::start(&start, 0).expect("引擎重建"),
    ));
    let engine_handle = production.borrow().engine_handle();
    // `after` = 空装配：本判据只测换工程 + 保存落点，不测重接。
    let after: host::OpenProjectAfter = Rc::new(|_, _, _| Ok(()));
    let runtime: Rc<dyn host::OpenProjectRuntime> = Rc::new(host::PortOpenProject {
        port: Rc::clone(&undo),
        production: Some(Rc::clone(&production)),
        quanta: 0,
        after,
    });

    // ---- ① 打开 A ⇒ 播放头恢复到 4800（界面 + 引擎双读数） ----
    runtime
        .open_runtime(&window, &path_a)
        .expect("打开 A 必须成功");
    assert_eq!(
        window.get_playhead_ticks(),
        4800,
        "打开后界面播放头必须是保存的 4800"
    );
    assert_eq!(
        engine_handle.borrow().transport().position_ticks,
        4800,
        "打开后引擎走带必须是保存的 4800"
    );

    // ---- ② 走带移到 9600，按保存 ⇒ 落盘文件保存位是 9600 ----
    let reading = engine_handle.borrow_mut().seek(9600);
    host::apply_transport(&window, reading);
    assert_eq!(
        window.get_playhead_ticks(),
        9600,
        "seek 后界面播放头必须是 9600"
    );
    let current = undo.try_project().expect("换工程后端口里必须有活工程");
    let shared = host::shared_project_for_session(&undo, &current);
    host::wire_save_with_engine(
        &window,
        host::SaveStatus {
            target: Some(path_a.clone()),
            project: Rc::clone(&shared),
        },
        Some(Rc::clone(&undo)),
        Rc::new(yeban_app::file_picker::NoPicker),
        None,
        Some(Rc::clone(&engine_handle)),
    );
    window.invoke_save_project();
    assert_eq!(
        read_playhead(&path_a),
        Some(9600),
        "保存后落盘文件的保存位必须是 9600"
    );

    // ---- ③ 打开旧工程 B ⇒ 打开成功、播放头为 0、响亮不报错 ----
    runtime
        .open_runtime(&window, &path_b)
        .expect("打开旧工程 B 必须成功（缺键不得报错）");
    assert_eq!(
        window.get_playhead_ticks(),
        0,
        "打开旧工程后界面播放头必须是 0"
    );
    assert_eq!(
        engine_handle.borrow().transport().position_ticks,
        0,
        "打开旧工程后引擎走带必须是 0"
    );
}
