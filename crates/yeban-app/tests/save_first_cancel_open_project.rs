//! T-FIX-2007619（WIN-088 F1）：换工程前的「先保存」必须分清**取消 / 真失败 / 成功**。
//!
//! 缺陷：`save_first_through_the_existing_entry` 只读 `save_succeeded` 与
//! `save_status`。用户取消保存时两者皆空，于是被写成"保存入口未接线"的红色失败回执
//! （保存入口实际已接线，另存为对话框正常弹出）。
//!
//! 本判据在**生产形态**的 `wire_save` / `wire_open_project(save_first = true, port = None)`
//! 上驱动三条腿：
//! 1. 取消：不换工程、指纹不动、回执是 `outcome=cancelled` 的中性文案，且不含"未接线"；
//! 2. 真失败：不换工程、回执仍是响亮的 `error=save-first`；
//! 3. 成功：旧工程先落盘，新工程真的换进来（行数与指纹都跟着换）。
//!
//! 一个 `#[test]`：`Tier1Window::install` 每线程只能成功一次（与既有活窗口判据同款）。

#![allow(unused)]
#[path = "common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use common::ScriptedPicker;
use yeban_app::bridge::ViewState;
use yeban_app::file_picker::FilePicker;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::LivePort;
use yeban_ui_test_port::Permission;
use yeban_ui_test_port::Size;

const NOW_MS: u64 = 1_760_000_000_000;
const WINDOW: Size = Size::new(1440, 900);

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-save-first-cancel-{}-{}",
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

fn rows(window: &MainWindow) -> usize {
    use slint::Model as _;
    window.get_track_names().iter().count()
}

/// 生产 `filled_project` 去掉音频片段（资产字节不在本机，保存/严格打开会拒绝）。
fn midi_only_fixture() -> yeban_model::YebanProjectV1 {
    let mut project = yeban_model::samples::filled_project();
    let mut audio_clip_ids: Vec<yeban_model::ids::EntityId> = Vec::new();
    project.clip_pool.retain(|id, entry| {
        if matches!(entry.content, yeban_model::ClipContent::Audio { .. }) {
            audio_clip_ids.push(*id);
            false
        } else {
            true
        }
    });
    for track in project.tracks.values_mut() {
        track
            .clips
            .retain(|_, placement| !audio_clip_ids.contains(&placement.clip_id));
    }
    project
}

fn variant(base: &yeban_model::YebanProjectV1, keep: usize) -> yeban_model::YebanProjectV1 {
    let mut project = base.clone();
    let master = project.master_bus_track_id;
    let mut ordinary: Vec<yeban_model::ids::EntityId> = project
        .tracks
        .keys()
        .filter(|id| **id != master)
        .copied()
        .collect();
    for id in ordinary.split_off(keep.min(ordinary.len())) {
        project.tracks.remove(&id);
    }
    project
}

fn expected_rows(project: &yeban_model::YebanProjectV1) -> usize {
    ViewState::from_project(project).expect("投影").tracks.len()
}

fn write_project(project: &yeban_model::YebanProjectV1, path: &Path) {
    yeban_app::save::save_project_file(project, path).expect("夹具工程必须能落盘");
}

fn wire_save(
    window: &MainWindow,
    undo: &Rc<UndoPort>,
    picker: &Rc<ScriptedPicker>,
    target: Option<PathBuf>,
) {
    let project = host::shared_project_for_session(undo, &undo.project());
    host::wire_save(
        window,
        host::SaveStatus { target, project },
        Some(Rc::clone(undo)),
        Rc::clone(picker) as Rc<dyn FilePicker>,
        None,
    );
}

fn open_runtime(undo: &Rc<UndoPort>) -> Rc<dyn host::OpenProjectRuntime> {
    Rc::new(host::PortOpenProject {
        port: Rc::clone(undo),
        production: None,
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    })
}

fn wire_open(
    window: &MainWindow,
    picker: &Rc<ScriptedPicker>,
    runtime: &Rc<dyn host::OpenProjectRuntime>,
) -> host::OpenProjectLoadState {
    host::wire_open_project(
        window,
        Rc::clone(picker) as Rc<dyn FilePicker>,
        Rc::clone(runtime),
        true,
        None,
    )
}

fn pump_open(
    window: &MainWindow,
    state: &host::OpenProjectLoadState,
    runtime: &Rc<dyn host::OpenProjectRuntime>,
) -> usize {
    slint::platform::update_timers_and_animations();
    assert!(
        host::wait_for_pending_open_project(state),
        "打开请求必须交回工作线程（join）"
    );
    assert!(
        host::apply_pending_open_project(window, state, runtime),
        "打开结果必须能回收"
    );
    rows(window)
}

#[test]
fn save_first_distinguishes_cancel_from_failure_and_success() {
    let scratch = Scratch::new();
    let path_a = scratch.join("a.yeban");
    let path_b = scratch.join("b.yeban");
    let bad_target = scratch.join("no-such-dir").join("a.yeban");

    let base = midi_only_fixture();
    let project_a = variant(&base, 3);
    let project_b = variant(&base, 2);
    write_project(&project_a, &path_a);
    write_project(&project_b, &path_b);

    let view = ViewState::from_project(&project_a).expect("投影");
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口必须装配成功");
    let window = live.ui();
    assert_eq!(rows(window), expected_rows(&project_a));

    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<save-first-cancel>",
            "yeban-app",
            project_a.clone(),
            NOW_MS,
        )
        .expect("撤销会话"),
    ));
    let fingerprint_a = undo.fingerprint();

    let runtime = open_runtime(&undo);
    // ---- 腿 1：用户取消保存 ⇒ 中性收尾，不换工程 ----
    let picker_cancel = ScriptedPicker::new();
    picker_cancel.set_open_answer(Some(path_b.clone()));
    picker_cancel.set_save_answer(None);
    wire_save(window, &undo, &picker_cancel, None);
    let state_cancel = wire_open(window, &picker_cancel, &runtime);
    window.invoke_open_project();
    slint::platform::update_timers_and_animations();

    let receipt_cancel = window.get_module_status().to_string();
    let text_cancel = window.get_module_status_text().to_string();
    assert!(
        receipt_cancel.contains("action=open-project")
            && receipt_cancel.contains("outcome=cancelled"),
        "取消必须是中性 cancelled 回执，实测 {receipt_cancel:?}"
    );
    assert!(
        !receipt_cancel.contains("未接线") && !text_cancel.contains("未接线"),
        "取消不得被误报成保存入口未接线；回执 {receipt_cancel:?}，人话 {text_cancel:?}"
    );
    assert_eq!(text_cancel, "已取消（未做改动）", "取消的人话行必须中性");
    assert!(window.get_module_status_succeeded(), "取消不是红色失败档");
    assert_eq!(picker_cancel.call_count("open"), 1, "先问打开对话框");
    assert_eq!(
        picker_cancel.call_count("save"),
        1,
        "保存对话框也被问了一次"
    );
    assert_eq!(rows(window), expected_rows(&project_a), "当前工程行数不动");
    assert_eq!(undo.fingerprint(), fingerprint_a, "当前工程指纹不动");
    assert!(!window.get_open_project_loading(), "取消不得进入加载状态");

    // ---- 腿 2：保存真失败 ⇒ 响亮回执，不换工程 ----
    let picker_fail = ScriptedPicker::new();
    picker_fail.set_open_answer(Some(path_b.clone()));
    wire_save(window, &undo, &picker_fail, Some(bad_target));
    let _state_fail = wire_open(window, &picker_fail, &runtime);
    window.invoke_open_project();
    slint::platform::update_timers_and_animations();

    let receipt_fail = window.get_module_status().to_string();
    assert!(
        receipt_fail.contains("error=save-first"),
        "真失败必须保留响亮 error=save-first，实测 {receipt_fail:?}"
    );
    assert!(
        receipt_fail.contains("保存失败") && !receipt_fail.contains("outcome=cancelled"),
        "真失败不得被吞成取消，实测 {receipt_fail:?}"
    );
    assert!(!window.get_module_status_succeeded(), "失败不得显示成功档");
    assert_eq!(
        rows(window),
        expected_rows(&project_a),
        "失败时当前工程行数不动"
    );
    assert_eq!(undo.fingerprint(), fingerprint_a, "失败时当前工程指纹不动");

    // ---- 腿 3：保存成功 ⇒ 旧工程先落盘，新工程真的换进来 ----
    let picker_ok = ScriptedPicker::new();
    picker_ok.set_open_answer(Some(path_b.clone()));
    picker_ok.set_save_answer(Some(path_a.clone()));
    wire_save(window, &undo, &picker_ok, Some(path_a.clone()));
    let state_ok = wire_open(window, &picker_ok, &runtime);
    window.invoke_open_project();
    let after = pump_open(window, &state_ok, &runtime);

    let receipt_ok = window.get_module_status().to_string();
    assert!(
        receipt_ok.contains("outcome=ok") && receipt_ok.contains("savedFirst=true"),
        "保存并打开成功后回执必须写 savedFirst=true，实测 {receipt_ok:?}"
    );
    assert_eq!(after, expected_rows(&project_b), "新工程的轨道行数必须生效");
    assert_eq!(
        undo.try_project().expect("活工程").tracks.len(),
        project_b.tracks.len(),
        "会话必须真的换成 B"
    );
    assert_ne!(undo.fingerprint(), fingerprint_a, "当前工程指纹必须跟着换");
}
