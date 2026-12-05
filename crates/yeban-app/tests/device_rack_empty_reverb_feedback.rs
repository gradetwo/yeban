//! ⭐ T-FIX-2005412：设备机架空态 `+ Reverb` 点击必须「加了设备 + 有可见回执」，
//! 失败必须「响亮提示」（⛔ 不再只写 stderr）。
//!
//! 实机 T-WIN-VAL-20261204-116：贝斯轨无设备时点 `+ Reverb`，看着像没反应。
//! 根因不是回调没接（生产 `wire_aether_actions` 已接 `command-execute` →
//! `invoke_device_insert_reverb` → `insert_builtin_device`），而是**成功零回执**：
//! 工程真的加了 Reverb，但顶栏/菜单点击的用户不在机架 Tab，看不到任何变化。
//! 同时「没有活跃工程」那条守卫只写 eprintln ⇒ 桌面用户也看不到。
//!
//! | # | 断言 | 证什么 |
//! | :-- | :-- | :-- |
//! | ① | 空设备链的工程经 `command-execute("insert-reverb")`（顶栏/新壳按钮的真实路径）⇒ 工程 +1 Reverb + 浮动提示含「已装 Reverb」，信息级 | 空态点击添加路径 + 成功可见反馈 |
//! | ② | 空工程（只有主总线、无展示轨）点同一入口 ⇒ 工程 Δ0 + 提示含逐字原因、错误级、真的显示 | 失败响亮提示路径 |
#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::rc::Rc;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle as _;
use yeban_app::bridge::DEVICE_INSERT_NO_TRACK_REASON;
use yeban_app::host;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::YebanProjectV1;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_760_000_000_000;

fn assemble(project: &YebanProjectV1) -> (yeban_app::ui::MainWindow, Rc<UndoPort>) {
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<T-FIX-2005412>", "yeban-app", project.clone(), NOW_MS)
            .expect("打开撤销会话"),
    ));
    let live = build_live_ui_with(
        project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实窗口 + 生产接线（含 wire_aether_actions）");
    (live.ui().clone_strong(), port)
}

fn display_id(project: &YebanProjectV1) -> yeban_model::ids::EntityId {
    project
        .tracks
        .iter()
        .find(|(id, _)| **id != project.master_bus_track_id)
        .map(|(id, _)| *id)
        .expect("filled_project 必须有非主总线轨")
}

fn reverb_count(project: &YebanProjectV1) -> usize {
    project
        .tracks
        .values()
        .flat_map(|track| track.devices.iter())
        .filter(|device| device.name == "Reverb")
        .count()
}

#[test]
fn empty_rack_click_adds_reverb_and_shows_visible_feedback() {
    let mut project = filled_project();
    let did = display_id(&project);
    project
        .tracks
        .get_mut(&did)
        .expect("展示轨")
        .devices
        .clear();
    assert_eq!(reverb_count(&project), 0);

    let (ui, port) = assemble(&project);
    // 顶栏 `dock-insert-reverb-button` 的真实路径：
    // execute-action("insert-reverb") → command-execute → invoke_device_insert_reverb。
    ui.invoke_command_execute("insert-reverb".into());

    assert_eq!(
        reverb_count(&port.project()),
        1,
        "空态点击必须真的加一台 Reverb 到展示轨"
    );
    let toast = ui.get_toast_message().to_string();
    assert!(
        toast.contains("Reverb"),
        "提示必须点名效果器，实测 {toast:?}"
    );
    assert!(toast.contains("已装"), "提示必须说清已装，实测 {toast:?}");
    assert!(ui.get_show_floating_toast(), "成功回执必须真的显示");
    assert!(!ui.get_toast_is_error(), "成功回执是信息级");
}

#[test]
fn no_display_track_failure_is_loud_not_silent() {
    let project = host::new_project_archive().project;
    let before = reverb_count(&project);
    let (ui, port) = assemble(&project);

    ui.invoke_device_insert_reverb();

    assert_eq!(
        reverb_count(&port.project()),
        before,
        "没有展示轨时工程必须 Δ0"
    );
    let toast = ui.get_toast_message().to_string();
    assert!(
        toast.contains(DEVICE_INSERT_NO_TRACK_REASON),
        "失败提示必须含逐字原因，实测 {toast:?}"
    );
    assert!(ui.get_toast_is_error(), "失败提示必须标成错误");
    assert!(ui.get_show_floating_toast(), "失败提示必须真的显示");
}
