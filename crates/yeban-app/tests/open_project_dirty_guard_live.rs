//! 判据（T-FIX-2005212）：打开工程前的脏三选与保存状态翻转。
//!
//! 一个活窗口、一个线程（`Tier1Window::install` 每线程只能成功一次），按顺序：
//!
//! 1. **干净**：直接打开，不弹三选、不先保存；
//! 2. **取消**：脏 → 打开 ⇒ 三选开；取消 ⇒ 不弹文件对话框、不写盘、指纹不动；
//! 3. **放弃并打开**：脏 → 打开 ⇒ 三选开；放弃 ⇒ 换工程，但旧工程文件字节不变；
//! 4. **保存并打开**：脏 → 打开 ⇒ 三选开；保存 ⇒ 旧工程先落盘，再换工程；
//! 5. **保存失败**：目标不可写 ⇒ 留在框里、不打开、工程一位不动；
//! 6. **保存状态**：提交改动后是「有未保存改动」，保存成功后是「已保存」。

#![allow(unused)]
#[path = "common/mod.rs"]
mod common;

use std::path::PathBuf;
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
            "yeban-open-project-guard-live-{}-{}",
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

fn pump_open(
    ui: &MainWindow,
    state: &host::OpenProjectLoadState,
    runtime: &Rc<dyn host::OpenProjectRuntime>,
) -> usize {
    slint::platform::update_timers_and_animations();
    assert!(
        host::wait_for_pending_open_project(state),
        "打开请求必须交回工作线程（join）"
    );
    assert!(
        host::apply_pending_open_project(ui, state, runtime),
        "打开结果必须能回收"
    );
    rows(ui)
}

fn wire(
    ui: &MainWindow,
    picker: Rc<common::ScriptedPicker>,
    runtime: &Rc<dyn host::OpenProjectRuntime>,
    port: &Rc<UndoPort>,
) -> host::OpenProjectLoadState {
    host::wire_open_project(
        ui,
        picker as Rc<dyn yeban_app::file_picker::FilePicker>,
        Rc::clone(runtime),
        true,
        Some(port),
    )
}

#[test]
fn dirty_open_project_offers_save_discard_cancel_and_save_status_flips() {
    let scratch = Scratch::new();
    let path_a = scratch.join("a.yeban");
    let path_b = scratch.join("b.yeban");
    let path_c = scratch.join("c.yeban");
    let path_d = scratch.join("d.yeban");
    let path_e = scratch.join("no-such-dir").join("e.yeban");

    let base = midi_only_fixture();
    let project_a = variant(&base, 3);
    let project_b = variant(&base, 2);
    let project_c = variant(&base, 1);
    let project_d = variant(&base, 3);
    for (project, path) in [
        (&project_a, &path_a),
        (&project_b, &path_b),
        (&project_c, &path_c),
        (&project_d, &path_d),
    ] {
        yeban_app::save::save_project_file(project, path).expect("夹具工程必须能落盘");
    }

    let view = ViewState::from_project(&project_a).expect("投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<open-project-guard-live>",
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

    // `after` 的最小生产等价：换工程后重接保存入口（端口 / 保存格由
    // `PortOpenProject` 自己换；这里只补生产 `main.rs` 里那一跳）。
    let undo_after = Rc::clone(&undo);
    let save_picker_after: Rc<dyn yeban_app::file_picker::FilePicker> =
        Rc::new(yeban_app::file_picker::NativeFilePicker);
    let after: host::OpenProjectAfter = Rc::new(move |ui, path, _new_view| {
        let Some(new_project) = undo_after.try_project() else {
            return Err("打开后端口里没有工程（当前工程一位没动）".to_owned());
        };
        let shared = host::shared_project_for_session(&undo_after, &new_project);
        host::wire_save(
            ui,
            host::SaveStatus {
                target: Some(path.to_path_buf()),
                project: shared,
            },
            Some(Rc::clone(&undo_after)),
            Rc::clone(&save_picker_after),
            None,
        );
        Ok(())
    });
    let runtime: Rc<dyn host::OpenProjectRuntime> = Rc::new(host::PortOpenProject {
        port: Rc::clone(&undo),
        production: None,
        quanta: 0,
        after,
    });
    saved_mark(&undo);
    assert!(!is_dirty_now(&undo));

    // ---- 腿 1：干净 ⇒ 不弹三选，直接打开 ----
    let picker_clean = ScriptedPicker::answering_open(path_b.clone());
    let state_clean = wire(&window, Rc::clone(&picker_clean), &runtime, &undo);
    window.invoke_open_project();
    slint::platform::update_timers_and_animations();
    assert!(
        !window.get_open_project_confirm_open(),
        "干净工程不得弹三选"
    );
    assert_eq!(
        picker_clean.call_count("open"),
        1,
        "干净工程应直接问文件对话框"
    );
    assert_eq!(
        pump_open(&window, &state_clean, &runtime),
        expected_rows(&project_b)
    );
    assert_eq!(
        undo.try_project().expect("活工程").tracks.len(),
        project_b.tracks.len()
    );

    // ---- 腿 2：取消 ----
    commit_velocity(&undo, 1);
    host::refresh_save_status_after_edit(&window, &undo);
    assert!(is_dirty_now(&undo));
    assert!(
        window.get_save_status().contains("有未保存改动"),
        "提交改动后保存格必须翻成有未保存改动，实测 {:?}",
        window.get_save_status()
    );
    let bytes_b_before = std::fs::read(&path_b).expect("B 必须在");
    let dirty_fp = undo.fingerprint();
    let picker_cancel = ScriptedPicker::answering_open(path_c.clone());
    let state_cancel = wire(&window, Rc::clone(&picker_cancel), &runtime, &undo);
    window.invoke_open_project();
    assert!(window.get_open_project_confirm_open(), "脏时打开必须弹三选");
    assert_eq!(
        picker_cancel.call_count("open"),
        0,
        "三选开着时不得提前弹文件对话框"
    );
    window.invoke_open_project_cancel();
    assert!(
        !window.get_open_project_confirm_open(),
        "取消后三选必须关掉"
    );
    assert_eq!(picker_cancel.call_count("open"), 0, "取消不得弹文件对话框");
    assert_eq!(undo.fingerprint(), dirty_fp, "取消后工程指纹一位不动");
    assert_eq!(
        std::fs::read(&path_b).unwrap(),
        bytes_b_before,
        "取消不得写旧工程"
    );

    // ---- 腿 3：放弃并打开 ----
    window.invoke_open_project();
    assert!(window.get_open_project_confirm_open());
    window.invoke_open_project_discard_and_continue();
    slint::platform::update_timers_and_animations();
    assert!(
        !window.get_open_project_confirm_open(),
        "放弃后三选必须关掉"
    );
    assert_eq!(picker_cancel.call_count("open"), 1);
    assert_eq!(
        pump_open(&window, &state_cancel, &runtime),
        expected_rows(&project_c),
        "放弃后必须换到 C"
    );
    assert_eq!(
        std::fs::read(&path_b).unwrap(),
        bytes_b_before,
        "放弃并打开不得把 B 写回磁盘"
    );

    // ---- 腿 4：保存并打开 ----
    commit_velocity(&undo, 2);
    host::refresh_save_status_after_edit(&window, &undo);
    let bytes_c_before = std::fs::read(&path_c).expect("C 必须在");
    let picker_save = ScriptedPicker::answering_open(path_d.clone());
    let state_save = wire(&window, Rc::clone(&picker_save), &runtime, &undo);
    window.invoke_open_project();
    assert!(window.get_open_project_confirm_open());
    window.invoke_open_project_save_and_continue();
    slint::platform::update_timers_and_animations();
    assert!(
        !window.get_open_project_confirm_open(),
        "保存成功后三选必须关掉"
    );
    assert_eq!(picker_save.call_count("open"), 1);
    assert_ne!(
        std::fs::read(&path_c).unwrap(),
        bytes_c_before,
        "保存并打开必须先把 C 的改动写回磁盘"
    );
    assert!(
        window.get_save_status().contains("已保存") || window.get_save_status().contains("已打开"),
        "保存成功后保存格必须是已保存态，实测 {:?}",
        window.get_save_status()
    );
    assert_eq!(
        pump_open(&window, &state_save, &runtime),
        expected_rows(&project_d),
        "保存后必须换到 D"
    );

    // ---- 腿 5：保存失败 ⇒ 不换工程 ----
    commit_velocity(&undo, 3);
    host::refresh_save_status_after_edit(&window, &undo);
    let dirty_fp = undo.fingerprint();
    let rows_d = rows(&window);
    // 把保存目标改到不可写路径（`on_save-project` setter 覆盖，生产同款重接）。
    host::wire_save(
        &window,
        host::SaveStatus {
            target: Some(path_e.clone()),
            project: host::shared_project_for_session(&undo, &undo.project()),
        },
        Some(Rc::clone(&undo)),
        Rc::new(yeban_app::file_picker::NativeFilePicker),
        None,
    );
    let picker_fail = ScriptedPicker::answering_open(path_e.clone());
    let _state_fail = wire(&window, Rc::clone(&picker_fail), &runtime, &undo);
    window.invoke_open_project();
    assert!(window.get_open_project_confirm_open());
    window.invoke_open_project_save_and_continue();
    assert!(
        window.get_open_project_confirm_open(),
        "保存失败必须留在三选框里"
    );
    assert_eq!(picker_fail.call_count("open"), 0, "保存失败不得开始打开");
    assert_eq!(undo.fingerprint(), dirty_fp, "保存失败不得换工程");
    assert_eq!(rows(&window), rows_d, "保存失败界面轨道行数一位不动");
    assert!(!window.get_save_succeeded(), "保存失败必须如实报失败");
    window.invoke_open_project_cancel();
    assert!(!window.get_open_project_confirm_open());
}

fn saved_mark(port: &UndoPort) {
    let saved = Rc::new(SavedHead::new());
    saved.mark_saved(port.display().head);
    saved.mark_saved_fingerprint(port.fingerprint());
    dirty_guard::install(Rc::clone(&saved));
    dirty_guard::set_current_fingerprint(port.fingerprint());
}
