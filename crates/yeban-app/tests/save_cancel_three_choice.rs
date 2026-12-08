//! T-FIX-2014364：脏三选「保存并打开 / 保存并新建 / 保存并退出」的取消路径
//! 不得把空状态拼进「下一步」文案。
//!
//! 缺陷：三处手写分支（`on_open_project_save_and_continue`、
//! `on_new_project_save_and_continue`、`on_quit_save_and_exit`）都只读
//! `save_succeeded` 与 `save_status`。用户取消保存时两者皆空（保存回调只登记
//! `SaveEntrySignal::Cancelled`，不写状态格），于是 `else` 臂把空字符串拼成
//! `" · 下一步：先关掉占用工程文件的程序再试，或选「…」"`。
//!
//! 本判据在**生产形态**的 `wire_save` + 三选装配上驱动三条腿（一个活窗口、
//! 一个线程，`Tier1Window::install` 每线程只能成功一次，与既有活窗口判据同款）：
//! 1. 打开：脏 → 三选开 → 保存并打开 → 另存为对话框取消 ⇒ 留在框里，状态格是
//!    中性取消文案，不含 `" · 下一步"`，指纹不动，不弹打开对话框；
//! 2. 新建：同上，保存并新建取消 ⇒ 留在框里，中性取消文案；
//! 3. 退出：退出保护三选开 → 保存并退出 → 另存为对话框取消 ⇒ 留在框里，中性
//!    取消文案，不退出。
//!
//! 取消文案与 T-FIX-2007619 的取消分支同一口径：
//! "用户取消了先保存（当前工程一位没动，也未打开新工程 / 也未新建工程 / 也未退出）"。

#![allow(unused)]
#[path = "common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use common::ScriptedPicker;
use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::dirty_guard::{self, SavedHead};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession, undo_session};
use yeban_model::Op;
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
            "yeban-save-cancel-three-choice-{}-{}",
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

fn commit_velocity(port: &UndoPort, seq: u64) {
    let fixture = undo_session::wiring_fixture(&port.project()).expect("夹具");
    let current = port
        .project()
        .clip_pool
        .get(&fixture.clip_id)
        .and_then(|entry| entry.content.notes())
        .and_then(|notes| notes.get(&fixture.note_id))
        .expect("音符")
        .velocity;
    let new_vel = if current >= 127 { 1 } else { current + 1 };
    let op = Op::ModifyNoteVelocity {
        track_id: fixture.track_id,
        clip_id: fixture.clip_id,
        note_id: fixture.note_id,
        old_vel: current,
        new_vel,
    };
    port.commit_ops(NOW_MS + seq, "判据夹具", vec![op])
        .expect("提交");
}

fn is_dirty_now(port: &UndoPort) -> bool {
    dirty_guard::set_current_fingerprint(port.fingerprint());
    dirty_guard::current_is_dirty(port.display().head)
}

/// 生产 `filled_project` 去掉音频片段（资产字节不在本机，保存会拒绝）。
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

/// 只保留主总线 + 前 `keep` 条普通轨，做出可区分的工程变体。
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

/// 未命名工程（`target: None`）⇒ 保存走另存为对话框；`ScriptedPicker` 的
/// `save` 答案为 `None` 即用户在对话框里按了取消。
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
        Rc::clone(picker) as Rc<dyn yeban_app::file_picker::FilePicker>,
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
    picker: Rc<ScriptedPicker>,
    runtime: &Rc<dyn host::OpenProjectRuntime>,
    port: &Rc<UndoPort>,
) -> host::OpenProjectLoadState {
    host::wire_open_project(
        window,
        picker as Rc<dyn yeban_app::file_picker::FilePicker>,
        Rc::clone(runtime),
        true,
        Some(port),
    )
}

fn saved_mark(port: &UndoPort) {
    let saved = Rc::new(SavedHead::new());
    saved.mark_saved(port.display().head);
    saved.mark_saved_fingerprint(port.fingerprint());
    dirty_guard::install(Rc::clone(&saved));
    dirty_guard::set_current_fingerprint(port.fingerprint());
}

/// 取消后的状态格必须是中性取消文案，⛔ 不得出现空状态拼成的 `" · 下一步"`。
fn assert_neutral_cancel(window: &MainWindow, expected: &str) {
    let status = window.get_save_status().to_string();
    assert!(
        !status.contains(" · 下一步"),
        "取消不得把空状态拼进「下一步」文案，实测 {status:?}"
    );
    assert!(
        !status.starts_with(" · "),
        "取消后的状态格不得以空状态开头，实测 {status:?}"
    );
    assert_eq!(
        status, expected,
        "取消文案必须与 2007619 的取消分支同一口径"
    );
    assert!(
        !window.get_save_succeeded(),
        "取消不是保存成功，save_succeeded 必须保持 false"
    );
}

#[test]
fn save_cancel_in_three_choice_dialogs_stays_neutral() {
    let scratch = Scratch::new();
    let path_a = scratch.join("a.yeban");

    let base = midi_only_fixture();
    let project_a = variant(&base, 3);
    write_project(&project_a, &path_a);

    let view = ViewState::from_project(&project_a).expect("投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<save-cancel-three-choice>",
            "yeban-app",
            project_a.clone(),
            NOW_MS,
        )
        .expect("撤销会话"),
    ));
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口必须装配成功");
    let window = slint::ComponentHandle::clone_strong(live.ui());
    assert_eq!(rows(&window), expected_rows(&project_a));

    let runtime = open_runtime(&undo);
    saved_mark(&undo);
    assert!(!is_dirty_now(&undo));

    // ---- 腿 1：打开 —— 保存并打开，取消 ⇒ 留在框里，中性文案 ----
    commit_velocity(&undo, 1);
    host::refresh_save_status_after_edit(&window, &undo);
    assert!(is_dirty_now(&undo));
    let dirty_fp = undo.fingerprint();
    let picker_cancel = ScriptedPicker::new();
    picker_cancel.set_save_answer(None);
    wire_save(&window, &undo, &picker_cancel, None);
    let _state_cancel = wire_open(&window, Rc::clone(&picker_cancel), &runtime, &undo);
    window.invoke_open_project();
    assert!(window.get_open_project_confirm_open(), "脏时打开必须弹三选");
    assert_eq!(
        picker_cancel.call_count("open"),
        0,
        "三选开着时不得提前弹文件对话框"
    );
    window.invoke_open_project_save_and_continue();
    slint::platform::update_timers_and_animations();
    assert!(
        window.get_open_project_confirm_open(),
        "取消保存必须留在三选框里（不打开新工程）"
    );
    assert_eq!(picker_cancel.call_count("open"), 0, "取消保存不得开始打开");
    assert_eq!(
        picker_cancel.call_count("save"),
        1,
        "保存对话框必须被问了一次"
    );
    assert_neutral_cancel(
        &window,
        "用户取消了先保存（当前工程一位没动，也未打开新工程）",
    );
    assert_eq!(undo.fingerprint(), dirty_fp, "取消后工程指纹一位不动");
    assert_eq!(rows(&window), expected_rows(&project_a), "取消后行数不动");
    window.invoke_open_project_cancel();
    assert!(!window.get_open_project_confirm_open());

    // ---- 腿 2：新建 —— 保存并新建，取消 ⇒ 留在框里，中性文案 ----
    commit_velocity(&undo, 2);
    host::refresh_save_status_after_edit(&window, &undo);
    assert!(is_dirty_now(&undo));
    let dirty_fp = undo.fingerprint();
    let picker_cancel_new = ScriptedPicker::new();
    picker_cancel_new.set_save_answer(None);
    wire_save(&window, &undo, &picker_cancel_new, None);
    host::wire_new_project(
        &window,
        Rc::clone(&picker_cancel_new) as Rc<dyn yeban_app::file_picker::FilePicker>,
        Rc::clone(&runtime),
        Some(&undo),
    );
    window.invoke_new_project();
    assert!(window.get_new_project_confirm_open(), "脏时新建必须弹三选");
    window.invoke_new_project_save_and_continue();
    slint::platform::update_timers_and_animations();
    assert!(
        window.get_new_project_confirm_open(),
        "取消保存必须留在三选框里（不新建工程）"
    );
    assert_eq!(
        picker_cancel_new.call_count("save"),
        1,
        "保存对话框必须被问了一次"
    );
    assert_neutral_cancel(
        &window,
        "用户取消了先保存（当前工程一位没动，也未新建工程）",
    );
    assert_eq!(undo.fingerprint(), dirty_fp, "取消后工程指纹一位不动");
    assert_eq!(rows(&window), expected_rows(&project_a), "取消后行数不动");
    window.invoke_new_project_cancel();
    assert!(!window.get_new_project_confirm_open());

    // ---- 腿 3：退出 —— 保存并退出，取消 ⇒ 留在框里，中性文案，不退出 ----
    commit_velocity(&undo, 3);
    host::refresh_save_status_after_edit(&window, &undo);
    let dirty_fp = undo.fingerprint();
    let picker_cancel_quit = ScriptedPicker::new();
    picker_cancel_quit.set_save_answer(None);
    wire_save(&window, &undo, &picker_cancel_quit, None);
    host::wire_quit_guard(&window, &undo);
    window.set_quit_confirm_open(true);
    window.invoke_quit_save_and_exit();
    slint::platform::update_timers_and_animations();
    assert!(
        window.get_quit_confirm_open(),
        "取消保存必须留在退出三选框里（不退出）"
    );
    assert_eq!(
        picker_cancel_quit.call_count("save"),
        1,
        "保存对话框必须被问了一次"
    );
    assert_neutral_cancel(&window, "用户取消了先保存（当前工程一位没动，也未退出）");
    assert_eq!(undo.fingerprint(), dirty_fp, "取消后工程指纹一位不动");
    assert!(window.as_weak().upgrade().is_some(), "取消后窗口必须还活着");
    window.invoke_quit_cancel();
    assert!(!window.get_quit_confirm_open());
}
