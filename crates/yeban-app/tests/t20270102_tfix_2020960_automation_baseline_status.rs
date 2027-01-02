//! T-FIX-2020960（ISS-MYBCDI7A-806EEA）：自动化新增点后删除、或撤销/重做
//! 回到已保存基线时，状态栏必须与 MCP/权威 `is_dirty=false` 同步回到干净态。
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270102_tfix_2020960_automation_baseline_status`

#![cfg(feature = "in-process-mcp")]

use std::path::PathBuf;
use std::rc::Rc;

use yeban_app::automation::nth_lane_domain;
use yeban_app::bridge::{ViewState, automation_lane_add_point_ops, delete_automation_point_ops};
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::mcp_mount::{InProcessMcp, SessionSource};
use yeban_app::save::save_archive_file;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::UndoPort;
use yeban_model::container::ProjectArchive;
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_model::{OpOrigin, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

const TICKS_PER_PIXEL: u64 = 60;
const NEW_POINT_TICK: u64 = 1920;
const NOW_MS: u64 = 1_760_000_000_001;

fn scratch_path() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020960-automation-baseline-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join("automation_baseline.yeban")
}

/// 轨道 0 自动化泳道的 (tick, value)，按 tick 排序。
fn lane_points(project: &YebanProjectV1) -> Vec<(u64, f32)> {
    let (target, _, _) = nth_lane_domain(project, 0).expect("夹具含自动化泳道");
    let lane = project
        .tracks
        .get(&target.track_id())
        .and_then(|track| track.automation_lanes.get(&target))
        .expect("自动化泳道存在");
    let mut points: Vec<(u64, f32)> = lane
        .points
        .values()
        .map(|point| (point.tick, point.value))
        .collect();
    points.sort_by_key(|point| point.0);
    points
}

fn refresh_status(
    ui: &MainWindow,
    undo: &UndoPort,
    authority: &yeban_app::mcp_mount::ProjectAuthorityHandle,
) -> String {
    host::refresh_save_status_after_edit(ui, undo);
    let status = ui.get_save_status().to_string();
    assert_eq!(
        authority.is_dirty(),
        status.contains("有未保存改动"),
        "状态栏与权威判脏必须一致：authority.is_dirty={} status={status}",
        authority.is_dirty()
    );
    status
}

#[test]
fn delete_new_automation_point_and_redo_back_to_saved_baseline_are_clean() {
    yeban_ui_test_port::enable_event_loop_proxy();
    let path = scratch_path();
    let fixture = filled_project();
    save_archive_file(
        &ProjectArchive {
            project: fixture.clone(),
            history_dag: Vec::new(),
            proposals: None,
            assets: filled_project_assets(),
            embedded_presets: Vec::new(),
            load_notes: Vec::new(),
        },
        &path,
    )
    .expect("write fixture project");

    let mount = InProcessMcp::start_for_project(
        true,
        fixture.clone(),
        SessionSource::WritableFile(path.clone()),
        filled_project_assets(),
    )
    .expect("start embedded MCP")
    .expect("MCP requested");
    let authority = mount.project_authority();
    let undo = Rc::new(UndoPort::from_authority(authority.clone()));
    let view = ViewState::from_project(&fixture).expect("view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    let ui = port.ui();
    host::apply_language(ui, Language::ZhCn);
    yeban_app::autosave::set_current_target(Some(path.clone()));
    host::wire_quit_guard(ui, &undo);
    host::wire_undo(ui, &undo);
    host::apply_opened_project_save_status(ui, Some(&path));

    let baseline_points = lane_points(&fixture);
    assert!(!authority.is_dirty(), "baseline starts clean");
    assert!(ui.get_save_status().contains("已打开："));

    // 1) GUI 自动化新增点提交（与 Shift+单击泳道回调同形）。
    let add_ops = automation_lane_add_point_ops(
        &undo.project(),
        0,
        NEW_POINT_TICK as f32 / TICKS_PER_PIXEL as f32,
        50.0,
        0.0,
        TICKS_PER_PIXEL,
        100.0,
        0,
    );
    assert_eq!(add_ops.len(), 1, "新增点应产生一条 SetAutomationPoint");
    undo.commit_ops_with_origin(NOW_MS, OpOrigin::UserUi, "add automation point", add_ops)
        .expect("commit add automation point");
    let dirty_after_add = refresh_status(ui, &undo, &authority);
    assert!(authority.is_dirty(), "add point must be dirty");
    assert!(
        dirty_after_add.contains("有未保存改动"),
        "after add point status must disclose dirty: {dirty_after_add}"
    );
    assert_eq!(
        lane_points(&undo.project()).len(),
        baseline_points.len() + 1
    );

    // 2) GUI 自动化删除刚新增的点提交（与 Alt+单击泳道回调同形）：
    //    工程内容回到已保存基线，MCP dirty=false，状态栏必须同步干净。
    let delete_ops = delete_automation_point_ops(
        &undo.project(),
        0,
        NEW_POINT_TICK as f32 / TICKS_PER_PIXEL as f32,
        0.0,
        TICKS_PER_PIXEL,
    );
    assert_eq!(
        delete_ops.len(),
        1,
        "删除点应产生一条 RemoveAutomationPoint"
    );
    undo.commit_ops_with_origin(
        NOW_MS + 1,
        OpOrigin::UserUi,
        "delete automation point",
        delete_ops,
    )
    .expect("commit delete automation point");
    let clean_after_delete = refresh_status(ui, &undo, &authority);
    assert!(
        !authority.is_dirty(),
        "delete point returns to saved baseline"
    );
    assert_eq!(
        lane_points(&undo.project()),
        baseline_points,
        "lane points must equal saved baseline"
    );
    assert!(
        !clean_after_delete.contains("有未保存改动") && clean_after_delete.contains("已保存"),
        "after delete back to baseline status must be clean: {clean_after_delete}"
    );

    // 3) Ctrl+Z 撤销删除 → 离开基线必须再次判脏。
    ui.invoke_undo_step();
    let dirty_after_undo = ui.get_save_status().to_string();
    assert!(authority.is_dirty(), "undo delete leaves baseline");
    assert!(
        dirty_after_undo.contains("有未保存改动"),
        "after undo delete status must disclose dirty: {dirty_after_undo}"
    );
    assert_eq!(
        lane_points(&undo.project()).len(),
        baseline_points.len() + 1
    );

    // 4) Ctrl+Shift+Z 重做删除 → 回到已保存基线，状态栏必须与 dirty=false 一致。
    ui.invoke_redo_step();
    let clean_after_redo = refresh_status(ui, &undo, &authority);
    assert!(
        !authority.is_dirty(),
        "redo delete returns to saved baseline"
    );
    assert_eq!(
        lane_points(&undo.project()),
        baseline_points,
        "redo delete lane points must equal saved baseline"
    );
    assert!(
        !clean_after_redo.contains("有未保存改动") && clean_after_redo.contains("已保存"),
        "redo back to baseline status must be clean: {clean_after_redo}"
    );
}
