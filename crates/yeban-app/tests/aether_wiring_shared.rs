//! T-FIX-1021 的活窗口行为判据：无头装配也会落到**同一批真实动作**。
//!
//! 本文件用 `build_live_ui_with` 装出与生产同款的 Tier-1 执行面（`undo: Some`），
//! 然后直接 `invoke_*` 五个代表回调：
//! - 共享层：`transport-toggle-play`（引擎命令）、`edit-tool-selected`（工具档位）；
//! - 动作层：`track-toggle-mute`、`track-volume-changed`（真实 `Op` 提交）；
//! - 特殊路径：`revert-to-last-commit`（`wire_undo` 的 `UndoPort::Undo`）。
//!
//! 断言读的是引擎/工程/撤销端口的真实读数，不是 toast，也不是源码文本。
//! 生产装配 `main.rs` 调的是同一个 `wire_aether_callbacks` +
//! `wire_aether_actions`，因此两边落到同一实现。

#![allow(unused)]

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::rc::Rc;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_700_000_000_000;

fn build() -> (live::LiveUi, Rc<UndoPort>) {
    let project = yeban_model::samples::filled_project();
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<t1021-shared>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let live = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&undo)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    (live, undo)
}

#[test]
fn headless_assembly_reaches_real_transport_track_and_undo_actions() {
    let (mut live, undo) = build();
    live.start_engine().expect("Tier-1 执行面必须能起引擎");
    let ui = live.ui().clone_strong();

    // 共享层：走带按钮 -> EngineHost 真实走带状态（不是 toast 镜面）。
    assert!(!live.engine_transport_running(), "测试引擎起手不应在播放态");
    ui.invoke_transport_toggle_play();
    assert!(
        live.engine_transport_running(),
        "transport-toggle-play 没有改变 EngineHost 的走带状态"
    );
    ui.invoke_transport_toggle_play(); // 收尾，别把测试引擎留在播放态
    assert!(
        !live.engine_transport_running(),
        "第二次 transport-toggle-play 没有把引擎停住"
    );

    // 共享层：工具矩阵 -> active-tool。
    let before_tool = ui.get_active_tool();
    ui.invoke_edit_tool_selected("draw".into());
    assert_ne!(
        ui.get_active_tool(),
        before_tool,
        "edit-tool-selected 没有走真实工具选择回调"
    );

    // 动作层：轨道 MUTE -> 工程 mute 位。
    let before_mutes: Vec<bool> = undo
        .try_project()
        .expect("撤销端口必须有工程")
        .tracks
        .values()
        .map(|track| track.mute)
        .collect();
    ui.invoke_track_toggle_mute(1);
    let after_mutes: Vec<bool> = undo
        .try_project()
        .expect("撤销端口必须有工程")
        .tracks
        .values()
        .map(|track| track.mute)
        .collect();
    assert_ne!(
        before_mutes, after_mutes,
        "track-toggle-mute 没有提交真实 Op::SetTrackMute"
    );

    // 动作层：推子 -> 工程 track volume。
    ui.invoke_track_volume_changed(1, -9.5);
    let volumes: Vec<f32> = undo
        .try_project()
        .expect("撤销端口必须有工程")
        .tracks
        .values()
        .map(|track| track.volume_db)
        .collect();
    assert!(
        volumes.iter().any(|value| (value + 9.5).abs() < 1e-3),
        "track-volume-changed 没有提交真实 Op::SetParam(TrackVolume): {volumes:?}"
    );

    // 特殊路径：回滚按钮 -> `wire_undo` 的唯一真实 `UndoPort::Undo`。
    let before_undo = undo.display().undone;
    ui.invoke_revert_to_last_commit();
    assert_eq!(
        undo.display().undone,
        before_undo + 1,
        "revert-to-last-commit 没有走 wire_undo 的真实撤销"
    );
}
