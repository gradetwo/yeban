//! T-FIX-692：打开工程的原生 picker **不得在 `on_open_project` 回调体内运行**。
//!
//! 74f 二进制在 Windows 上实测：菜单/`Ctrl+O` 选完 `.yeban` 后主线程 panic
//! `i-slint-core callbacks.rs:38 "Callback Handler set while called"`。本判据不冒充
//! Windows 实机，只机械复现那条**嵌套回调重入**：让 picker 在返回路径前重设
//! `on_open_project` 的 handler，正是 Slint `Callback::call` 在回调体中看到自己的
//! handler 被替换时会触发的同一条断言。
//!
//! 修前（picker 直接住在回调体里）这条会红；修后（picker 由零延迟 Timer 在
//! `on_open_project` 返回后才问）成功打开、GUI 存活；取消一位不动且无回执噪音；
//! 坏文件走既有 `module-status` 回执显示可读错误，当前工程一位未动。

#![allow(unused)]
#[path = "common/mod.rs"]
mod common;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use common::ScriptedPicker;
use slint::ComponentHandle as _;
use yeban_app::bridge::ViewState;
use yeban_app::file_picker::{FilePicker, PickerRequest};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::render::Tier1Window;

const NOW_MS: u64 = 1_760_000_000_000;

/// 一个会**在 picker 返回前重设 `on_open_project`** 的假 picker。
///
/// 这不是产品行为，是 Slint `Callback Handler set while called` 的最小重入探针：
/// 修前它在外层 `on_open_project` 的 `call` 体里执行，外层返回时该回调的 handler
/// 已不是原值 ⇒ panic；修后 picker 在 Timer 里执行，外层回调早已返回 ⇒ 安全。
struct ReentrantPicker {
    path: PathBuf,
    ui: slint::Weak<MainWindow>,
    calls: Cell<usize>,
}

impl FilePicker for ReentrantPicker {
    fn choose_open(&self, _request: &PickerRequest) -> Option<PathBuf> {
        self.calls.set(self.calls.get() + 1);
        if let Some(ui) = self.ui.upgrade() {
            ui.on_open_project(|| {});
        }
        Some(self.path.clone())
    }

    fn choose_save(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }
}

fn window(initial: &yeban_model::YebanProjectV1) -> (Tier1Window, MainWindow) {
    let tier1 = Tier1Window::install(Size::new(1440, 900)).expect("装 Tier-1 无头平台");
    let view = ViewState::from_project(initial).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 1).expect("生产窗口构造入口");
    (tier1, ui)
}

fn write_project(path: &Path, project: &yeban_model::YebanProjectV1) {
    // `filled_project` 带音频片段 ⇒ 必须走保真归档入口（`save_project_file` 会
    // 响亮拒绝 `RequiresArchive`，这不是本判据要测的东西）。
    let archive = yeban_model::container::ProjectArchive {
        project: project.clone(),
        history_dag: Vec::new(),
        proposals: None,
        assets: yeban_model::samples::filled_project_assets(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    yeban_app::save::save_archive_file(&archive, path).expect("写出一份真工程容器");
}

fn runtime(port: &Rc<UndoPort>) -> Rc<dyn host::OpenProjectRuntime> {
    Rc::new(host::PortOpenProject {
        port: Rc::clone(port),
        production: None,
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    })
}

fn pump_open_request() {
    slint::platform::update_timers_and_animations();
}

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-open-reentrancy-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn open_project_picker_runs_outside_the_slint_callback() {
    let scratch = Scratch::new();
    let initial = yeban_model::samples::default_project();
    let target = yeban_model::samples::filled_project();
    let (path, bad_path) = (
        scratch.dir.join("target.yeban"),
        scratch.dir.join("bad.yeban"),
    );
    write_project(&path, &target);
    std::fs::write(&bad_path, b"not a yeban container").expect("写坏容器");

    let (_tier1, ui) = window(&initial);
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<open-reentrancy>", "yeban-app", initial.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let runtime = runtime(&port);
    let initial_fingerprint = port.fingerprint().expect("初始工程指纹");

    // ① 取消：picker 返回 None ⇒ 一位不动、无回执噪音。
    let cancel_picker = ScriptedPicker::cancelling();
    let cancel_state = host::wire_open_project(
        &ui,
        Rc::clone(&cancel_picker) as Rc<dyn FilePicker>,
        Rc::clone(&runtime),
        false,
        None,
    );
    let status_before = ui.get_module_status().to_string();
    ui.invoke_open_project();
    pump_open_request();
    assert!(!cancel_state.is_in_flight(), "取消不得起工作线程");
    assert_eq!(
        cancel_picker.call_count("open"),
        1,
        "对话框必须真的被问了一次"
    );
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(initial_fingerprint.as_str()),
        "取消后当前工程必须一位不动"
    );
    assert_eq!(
        ui.get_module_status().to_string(),
        status_before,
        "取消不是失败：不得写回执"
    );

    // ② 坏文件：既有回执通道显示可读错误，GUI 存活，当前工程一位不动。
    let bad_picker = ScriptedPicker::answering_open(bad_path);
    let bad_state = host::wire_open_project(
        &ui,
        Rc::clone(&bad_picker) as Rc<dyn FilePicker>,
        Rc::clone(&runtime),
        false,
        None,
    );
    ui.invoke_open_project();
    pump_open_request();
    assert!(
        host::wait_for_pending_open_project(&bad_state),
        "坏文件也必须交回工作线程"
    );
    assert!(
        host::apply_pending_open_project(&ui, &bad_state, &runtime),
        "坏文件的结果必须被排空"
    );
    let failure = ui.get_module_status().to_string();
    assert!(
        failure.contains("open-project") && failure.contains("失败"),
        "坏文件必须走既有 module-status 回执显示可读错误，实际: {failure}"
    );
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(initial_fingerprint.as_str()),
        "失败后当前工程必须一位不动"
    );

    // ③ 重入探针：picker 在返回前重设 `on_open_project`。修前外层回调返回时 panic；
    //    修后 picker 在 Timer 里跑，外层已返回，工程正常换入。
    let picker = Rc::new(ReentrantPicker {
        path: path.clone(),
        ui: ui.as_weak(),
        calls: Cell::new(0),
    });
    let state = host::wire_open_project(
        &ui,
        Rc::clone(&picker) as Rc<dyn FilePicker>,
        Rc::clone(&runtime),
        false,
        None,
    );
    ui.invoke_open_project();
    assert_eq!(
        picker.calls.get(),
        0,
        "修后 on_open_project 必须先返回，picker 才由 Timer 问"
    );
    pump_open_request();
    assert_eq!(picker.calls.get(), 1, "Timer 必须真的问了一次 picker");
    assert!(
        host::wait_for_pending_open_project(&state),
        "重入探针之后工作线程必须交回"
    );
    assert!(
        host::apply_pending_open_project(&ui, &state, &runtime),
        "重入探针之后结果必须被排空"
    );
    assert_ne!(
        port.fingerprint().as_deref(),
        Some(initial_fingerprint.as_str()),
        "选中的工程必须真的换进来"
    );
    assert_eq!(
        port.try_project().expect("端口里必须有工程").tracks.len(),
        target.tracks.len(),
        "换入的必须是对话框选中的那一份工程"
    );
    let receipt = ui.get_module_status().to_string();
    assert!(
        receipt.contains("action=open-project") && receipt.contains("outcome=ok"),
        "成功打开必须写既有回执，实际: {receipt}"
    );
    // GUI 存活：还能读写一个普通属性（进程没有因 panic 退出）。
    ui.set_playhead_ticks(42);
    assert_eq!(ui.get_playhead_ticks(), 42);
}
