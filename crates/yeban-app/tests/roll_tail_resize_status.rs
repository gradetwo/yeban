//! T-FIX-2005382：选择工具拖音符尾端 = 改时值（Logic 语义），拖主体 = 移动；
//! 状态栏与选区同步刷新，撤销后不残留失败回执。
//!
//! 红对照：修前 `begin_note_drag` 只看工具门，选择工具整块都是移动（从不看尾端），
//! 本判据的 `legacy_tail_is_move` 复刻这一决策；把它当成新决策时尾端会被判成"移动"，
//! 于是 `tail_drag_resizes_duration_without_moving_start` 必然红。

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::cell::RefCell;
use std::rc::Rc;

use live::{LiveControlPlane, LiveWiringOptions, build_live_ui_with};
use serde_json::json;
use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host::{ProductionLoop, note_tail_hit, roll_ticks_per_pixel, wire_aether_actions};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::ClipContent;
use yeban_model::{EntityId, YebanProjectV1};
use yeban_ui_mcp::live::request_line;
use yeban_ui_mcp::methods::{
    METHOD_DISPATCH_POINTER_DOWN, METHOD_DISPATCH_POINTER_MOVE, METHOD_DISPATCH_POINTER_UP,
    METHOD_NODE,
};
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_700_000_000_000;
const DEFAULT_TPP: u64 = 30;
const TAIL_GRAB_PX: f64 = 6.0;

/// 修前决策：选择工具整块都是移动（尾端热区不存在）。
/// 仅用于红对照，⛔ 不是生产路径。
fn legacy_tail_is_move(_x: f32, _left: f32, _width: f32) -> bool {
    true
}

#[test]
fn tail_hot_zone_classifies_tail_and_body_with_red_control() {
    let (left, width) = (40.0f32, 60.0f32);
    let right = left + width;
    // 尾端 6px 内（含 4px 命中容差）⇒ 改时值。
    assert!(note_tail_hit(right - 2.0, left, width, TAIL_GRAB_PX as f32));
    assert!(note_tail_hit(right + 2.0, left, width, TAIL_GRAB_PX as f32));
    // 主体 ⇒ 移动。
    assert!(!note_tail_hit(
        left + 10.0,
        left,
        width,
        TAIL_GRAB_PX as f32
    ));
    assert!(!note_tail_hit(f32::NAN, left, width, TAIL_GRAB_PX as f32));
    // 红对照：修前会把尾端判成移动 ⇒  Decision 一换，本判据即红。
    assert!(
        legacy_tail_is_move(right - 2.0, left, width),
        "红对照必须复刻修前“尾端也移动”的决策"
    );
}

fn assemble(
    project: YebanProjectV1,
) -> (yeban_app::ui::MainWindow, Rc<UndoPort>, LiveControlPlane) {
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<roll-tail-resize>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let options = LiveWiringOptions {
        permission: Permission::Interactive,
        console_tab: 0,
        undo: Some(Rc::clone(&undo)),
        ..Default::default()
    };
    let live_ui = build_live_ui_with(&project, &options).expect("真实界面 + Tier-1 执行面");
    let window = slint::ComponentHandle::clone_strong(live_ui.ui());
    let production = ProductionLoop::without_engine();
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view));
    wire_aether_actions(
        &window,
        Rc::clone(&undo),
        engine,
        view_cell,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    std::mem::forget(production);
    let plane = live_ui.into_control_plane(Permission::Interactive);
    (window, undo, plane)
}

fn stripped_project() -> YebanProjectV1 {
    let mut project = yeban_model::samples::filled_project();
    let (track_id, _) = first_midi_clip(&project);
    let Some(track) = project.tracks.get_mut(&track_id) else {
        panic!("夹具必须有目标轨");
    };
    track.devices.clear();
    track.sampler = None;
    project
        .routing_graph
        .edges
        .retain(|_, edge| edge.source_node != track_id);
    project
}

fn first_midi_clip(project: &YebanProjectV1) -> (EntityId, EntityId) {
    for (track_id, track) in &project.tracks {
        for placement in track.clips.values() {
            if let Some(entry) = project.clip_pool.get(&placement.clip_id)
                && matches!(entry.content, ClipContent::Midi { .. })
            {
                return (*track_id, placement.clip_id);
            }
        }
    }
    panic!("夹具必须有 MIDI 片段");
}

fn note_timing(project: &YebanProjectV1, note_id: EntityId) -> (u64, u64) {
    for entry in project.clip_pool.values() {
        if let Some(notes) = entry.content.notes()
            && let Some(note) = notes.get(&note_id)
        {
            return (note.start_tick, note.duration_ticks);
        }
    }
    panic!("音符必须在工程里");
}

fn element_bounds(
    plane: &mut LiveControlPlane,
    seq: i64,
    element_id: &str,
) -> (f64, f64, f64, f64) {
    let node = plane.plane().try_line(&request_line(
        seq,
        METHOD_NODE,
        Some(json!({ "elementId": element_id })),
    ));
    assert!(!node.is_error(), "`{element_id}` 必须在控件树里: {node:?}");
    let bounds = node.result.expect("有 result")["node"]["bounds"].clone();
    assert!(!bounds.is_null(), "`{element_id}` 必须有几何");
    (
        bounds["x"].as_f64().expect("x"),
        bounds["y"].as_f64().expect("y"),
        bounds["width"].as_f64().expect("width"),
        bounds["height"].as_f64().expect("height"),
    )
}

fn pointer_down_at(
    plane: &mut LiveControlPlane,
    seq: i64,
    element_id: &str,
    bounds: (f64, f64, f64, f64),
    x_offset: f64,
    y_offset: f64,
) -> (f64, f64) {
    let (x, y, _, _) = bounds;
    let down = plane.plane().try_line(&request_line(
        seq,
        METHOD_DISPATCH_POINTER_DOWN,
        Some(json!({
            "elementId": element_id,
            "xOffset": x_offset,
            "yOffset": y_offset,
            "button": "left"
        })),
    ));
    assert!(!down.is_error(), "按下必须落到真实窗口: {down:?}");
    (x + x_offset, y + y_offset)
}

fn pointer_drag_path(plane: &mut LiveControlPlane, seq: i64, origin: (f64, f64), dx: f64) {
    for (seq, step) in (seq..).zip(1..=8) {
        #[allow(clippy::cast_precision_loss)]
        let fraction = step as f64 / 8.0;
        let moved = plane.plane().try_line(&request_line(
            seq,
            METHOD_DISPATCH_POINTER_MOVE,
            Some(json!({
                "x": origin.0 + dx * fraction,
                "y": origin.1,
            })),
        ));
        assert!(!moved.is_error(), "移动必须落到真实窗口: {moved:?}");
    }
}

fn pointer_up(plane: &mut LiveControlPlane, seq: i64) {
    let up = plane.plane().try_line(&request_line(
        seq,
        METHOD_DISPATCH_POINTER_UP,
        Some(json!({ "button": "left" })),
    ));
    assert!(!up.is_error(), "松手必须落到真实窗口: {up:?}");
}

fn select_first_note(window: &yeban_app::ui::MainWindow, project: &YebanProjectV1) -> EntityId {
    let view = ViewState::from_project(project).expect("工程必须能投影");
    let (track_id, clip_id) = first_midi_clip(project);
    let placement = view
        .clips
        .iter()
        .find(|clip| clip.clip_id == clip_id.to_canonical_string())
        .map(|clip| clip.placement_id.clone())
        .expect("片段必须有摆放");
    window.invoke_clip_select(placement.into());
    window.set_selected_track_id(
        view.tracks
            .iter()
            .find(|track| track.id == track_id.to_canonical_string())
            .expect("目标轨必须在投影里")
            .id
            .clone()
            .into(),
    );
    window.set_active_tool(1); // 选择工具
    let drawn: Vec<String> = window
        .get_note_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect();
    assert!(!drawn.is_empty(), "卷帘必须画出选中片段的音符");
    drawn[0].parse::<EntityId>().expect("合法音符身份")
}

#[test]
fn tail_drag_resizes_duration_without_moving_start_and_status_stays_in_sync() {
    let project = stripped_project();
    let (window, undo, mut plane) = assemble(project.clone());
    assert_eq!(roll_ticks_per_pixel(&window), DEFAULT_TPP, "判据按默认 tpp");
    let note_id = select_first_note(&window, &project);
    // 与 T-FIX-1084 判据同形：音符级选区设好后显式走一次生产投影，状态栏才会刷新。
    window.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(vec![
        slint::SharedString::from(note_id.to_canonical_string()),
    ])));
    window.set_selected_note_count(1);
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let width = slint::ComponentHandle::window(&window).size().width as f32;
    yeban_app::host::apply_view(&window, &view, width, 0.0);
    let id = format!("note-{}-rect", note_id.to_canonical_string());
    let (start_before, duration_before) = note_timing(&undo.try_project().unwrap(), note_id);
    let bounds = element_bounds(&mut plane, 1, &id);
    let status_before = window.get_status_selection().to_string();
    assert!(
        status_before.contains('1'),
        "选中后状态栏应有 1 颗: {status_before}"
    );

    // 尾端 2px 内按下，向右拖 60px（2 个吸附格）。
    let origin = pointer_down_at(&mut plane, 2, &id, bounds, bounds.2 - 2.0, bounds.3 / 2.0);
    pointer_drag_path(&mut plane, 10, origin, 60.0);
    pointer_up(&mut plane, 100);

    let after = undo.try_project().expect("工程存在");
    let (start_after, duration_after) = note_timing(&after, note_id);
    assert_eq!(start_after, start_before, "尾端 resize 不得移动起点");
    assert!(
        duration_after > duration_before,
        "尾端拖动必须改时值: {duration_before} -> {duration_after}（红对照：修前只移动）"
    );
    let status_after = window.get_status_selection().to_string();
    assert!(
        status_after.contains('1'),
        "拖动后状态栏仍须显示 1 颗: {status_after}"
    );

    // 一次撤销整体回滚，且失败回执/选区回执不残留。
    window.set_roll_edit_status("音符拖动被拒：判据注入".into());
    window.invoke_undo_step();
    let restored = undo.try_project().expect("工程存在");
    assert_eq!(
        note_timing(&restored, note_id),
        (start_before, duration_before)
    );
    assert_eq!(
        window.get_roll_edit_status().to_string(),
        "",
        "撤销后不得残留失败回执"
    );
    assert!(window.get_status_selection().to_string().contains('1'));
}
