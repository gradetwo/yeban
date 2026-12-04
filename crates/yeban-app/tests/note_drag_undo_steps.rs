//! 卷帘拖动的撤销记录必须与手势一一对应（T-FIX-1087，ISS-MX04XAFB-DACF1A）。
//!
//! ## 本文件要证的句子
//!
//! `on_note_drag_release` 依次调用 sweep / note / velocity 三臂，每条臂都号称
//! “无变化不提交”，但实测：5px 微拖（坐标不变）仍让 commit/undoable 增加；
//! 一次斜拖产生两条撤销记录，第二条无可见变化。本文件用**真实指针序列**
//! （LiveControlPlane 注入，与 clip_drag.rs 同款）复现并钉住：
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ① 微拖（纯纵向 5px，未越吸附格、未越音高泳道） | commit_count / undoable / projectDigest（`UndoPort::fingerprint`）全部 Δ0 |
//! | ② 一次斜拖（+40px / −14px = +1200 tick / +1 pitch） | 恰好 **一步**撤销（commit_count +1），且这一步同时恢复 tick 与 pitch |
//! | ③ ② 之后只按一次撤销 | 音符回到原 tick 与原 pitch，undoable 回到拖动前 |
//! | ④ 顶边按下、纵向 5px 越过泳道（音符确实上移一格） | 恰好 **一步**撤销（只有移动，没有试听安装） |
//! | ④′ 底边按下、纵向 5px 越过泳道（音符确实下移一格） | 恰好 **一步**撤销（④ 的对称方向） |
//! | ⑤ 顶边按下、纵向 5px 越泳道后回到原位（音符坐标不变） | 三项读数全部 Δ0（试听安装不得在预览里提交） |
//! | ⑥ 中心按下、斜向 5px（+240 tick，未越泳道） | 恰好 **一步**撤销 |
//!
//! 每条判据在**两份夹具**上各跑一次（③ 只在去乐器夹具上跑一次 —— 它验证的是
//! ②a 那一步撤销的恢复语义）：`filled_project`（目标轨有合成器 + 路由，
//! 试听安装臂不触发）与“去乐器夹具”（同一份工程、目标轨去掉乐器与出边路由，
//! 拖动预览里的试听安装臂被武装）。两份夹具的验收口径相同。
//!
//! ## 平台约束
//!
//! `slint::platform::set_platform` 是线程局部的且每线程只能装配一次 ⇒ 每个 `#[test]`
//! 在自己的线程里各装配一次（与 `tests/clip_drag.rs` 同款）。
//!
//! ## 本机不编译重依赖（`AGENTS.md` §5）
//!
//! Slint 是重依赖 ⇒ 本文件在本机**不编译**；编译与无头比对交 CI。

#[path = "../src/live_surface.rs"]
// 本判据只用到 `live_surface.rs` 的一部分 ⇒ 其余项在本测试目标里是 dead_code，
// `-D warnings` 会判红（与 `tests/clip_drag.rs` 同款）。
#[allow(dead_code)]
mod live;

use std::cell::RefCell;
use std::rc::Rc;

use live::{LiveControlPlane, LiveWiringOptions, build_live_ui_with};
use serde_json::json;
use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host::{
    ProductionLoop, ROLL_SNAP_GRID_TICKS, roll_ticks_per_pixel, wire_aether_actions,
};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::ClipContent;
use yeban_model::{EntityId, YebanProjectV1};
use yeban_ui_mcp::live::request_line;
use yeban_ui_mcp::methods::{
    METHOD_DISPATCH_POINTER_DOWN, METHOD_DISPATCH_POINTER_MOVE, METHOD_DISPATCH_POINTER_UP,
    METHOD_NODE,
};
use yeban_ui_test_port::port::Permission;

/// 提交时间戳（固定值 ⇒ 判据确定性）。
const NOW_MS: u64 = 1_700_000_000_000;

/// 微拖的总位移（逻辑像素）：纵向 5px —— 越过 `.slint` 的 4px 拖拽阈值
/// （松手会走 `note-drag-release`），但未越 14px 音高泳道 ⇒ 吸附后的
/// 位移恒为 (0, 0)。
const MICRO_DY_PX: f64 = 5.0;

/// 斜拖的总位移（逻辑像素）：+40px × 默认 30 tick/px = 1200 tick（5 个吸附格），
/// −14px = 恰好上一条音高泳道（+1 pitch）。
const DIAGONAL_DX_PX: f64 = 40.0;
const DIAGONAL_DY_PX: f64 = -14.0;

/// 拖动分几步注入（每步的位移都小于 4px 阈值 ⇒ 只有最后一步越阈值，与真实手势同形）。
const DRAG_STEPS: usize = 5;

/// 默认横向缩放（`bridge::DEFAULT_TICKS_PER_PIXEL`）—— 判据按它算期望值。
const DEFAULT_TPP: u64 = 30;

/// 斜拖的期望位移：40px × 30 = 1200 tick；−14px = +1 pitch。
const EXPECTED_DELTA_TICKS: i64 = 1200;
const EXPECTED_DELTA_PITCH: i8 = 1;

/// 装配：真窗口 ＋ 撤销端口 ＋ **与产品同一条** `wire_roll_edit`（`build_live_ui_with`
/// 在给了 undo 时接线）＋ 产品同一条 `wire_aether_actions`（试听回调的引擎版，
/// `main.rs` 同款 —— 拖动预览里的试听安装臂只在这条接线下存在）。
fn assemble(
    project: YebanProjectV1,
) -> (yeban_app::ui::MainWindow, Rc<UndoPort>, LiveControlPlane) {
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<note-drag-undo>", "yeban-app", project.clone(), NOW_MS)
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
    // `ProductionLoop` 掉出作用域会带走它的引擎句柄克隆 —— 但 `engine_handle` 的
    // Rc 仍被 `wire_aether_actions` 的回调持有；为避免歧义，这里显式忘记它。
    std::mem::forget(production);
    let plane = live_ui.into_control_plane(Permission::Interactive);
    (window, undo, plane)
}

/// 去乐器夹具：`filled_project` 的目标轨去掉乐器与出边路由 —— 拖动预览里
/// `resolve_and_prepare_audition_target` 的“自动装乐器”臂被武装，
/// 但音符、片段、摆放一位不动。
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

/// 第一个 MIDI 片段的（轨身份，片段身份）。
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

/// 某音符在权威工程里的 (start_tick, pitch)。
fn note_coords(project: &YebanProjectV1, note_id: EntityId) -> (u64, u8) {
    for entry in project.clip_pool.values() {
        if let Some(notes) = entry.content.notes()
            && let Some(note) = notes.get(&note_id)
        {
            return (note.start_tick, note.pitch);
        }
    }
    panic!("音符必须在工程里");
}

/// 取某个**语义 ID** 在运行时控件树里的包围盒（每次都重读 —— 端口里那份会过期）。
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
    assert!(
        !node.is_error(),
        "`{element_id}` 必须在运行时控件树里（[UI-TEST-001] 语义 ID 寻址）: {node:?}"
    );
    let bounds = node.result.expect("有 result")["node"]["bounds"].clone();
    assert!(!bounds.is_null(), "`{element_id}` 必须有几何包围盒");
    (
        bounds["x"].as_f64().expect("x"),
        bounds["y"].as_f64().expect("y"),
        bounds["width"].as_f64().expect("width"),
        bounds["height"].as_f64().expect("height"),
    )
}

/// 按语义 ID 在包围盒内指定点按下；返回拖动面的绝对窗口原点（后续 `move` 用绝对坐标）。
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

/// 按下点：包围盒中心 / 顶边 / 底边（顶边、底边用于“5px 就越过音高泳道”的微拖）。
#[derive(Clone, Copy)]
enum PressPoint {
    Center,
    TopEdge,
    BottomEdge,
}

impl PressPoint {
    fn offsets(self, bounds: (f64, f64, f64, f64)) -> (f64, f64) {
        let (_, _, width, height) = bounds;
        match self {
            Self::Center => (width / 2.0, height / 2.0),
            Self::TopEdge => (width / 2.0, 1.0),
            Self::BottomEdge => (width / 2.0, height - 1.0),
        }
    }
}

/// 从按下点按路标依次拖动（每个路标分 `DRAG_STEPS` 步注入，**绝对窗口坐标**）。
fn pointer_drag_path(
    plane: &mut LiveControlPlane,
    seq: i64,
    origin: (f64, f64),
    path: &[(f64, f64)],
) {
    let mut seq = seq;
    let mut current = (0.0, 0.0);
    for &(dx, dy) in path {
        for step in 1..=DRAG_STEPS {
            #[allow(clippy::cast_precision_loss)]
            let fraction = step as f64 / DRAG_STEPS as f64;
            let moved = plane.plane().try_line(&request_line(
                seq,
                METHOD_DISPATCH_POINTER_MOVE,
                Some(json!({
                    "x": origin.0 + current.0 + (dx - current.0) * fraction,
                    "y": origin.1 + current.1 + (dy - current.1) * fraction,
                })),
            ));
            assert!(!moved.is_error(), "移动必须落到真实窗口: {moved:?}");
            seq += 1;
        }
        current = (dx, dy);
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

/// 一次拖动手势前后的三项读数（`commit_count` / `undoable` / `projectDigest`）。
struct UndoSnapshot {
    commits: usize,
    undoable: usize,
    fingerprint: Option<String>,
}

fn snapshot(undo: &UndoPort) -> UndoSnapshot {
    let display = undo.display();
    UndoSnapshot {
        commits: display.commit_count,
        undoable: display.undoable,
        fingerprint: undo.fingerprint(),
    }
}

/// 图谱里按深度排序的提交消息（探针读数：哪条臂写了哪一步）。
fn commit_messages(undo: &UndoPort) -> Vec<String> {
    let graph = undo.graph();
    let mut labeled: Vec<(u64, String)> = graph
        .commits
        .values()
        .map(|commit| {
            (
                graph.depths.get(&commit.id).copied().unwrap_or(0),
                commit.message.clone(),
            )
        })
        .collect();
    labeled.sort();
    labeled.into_iter().map(|(_, message)| message).collect()
}

/// 选中第一个 MIDI 片段、把选择工具切到指针（1），返回拖动的音符身份。
/// 调用方保证：卷帘已画出该片段的音符（`note-ulids` 非空）。
fn select_first_note(
    window: &yeban_app::ui::MainWindow,
    project: &YebanProjectV1,
) -> (EntityId, (u64, u8)) {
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
    window.set_active_tool(1);
    let drawn: Vec<String> = window
        .get_note_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect();
    assert!(!drawn.is_empty(), "卷帘必须画出选中片段的音符");
    let note_id = drawn[0]
        .parse::<EntityId>()
        .expect("音符身份必须是合法 EntityId");
    (note_id, note_coords(project, note_id))
}

/// 一次真实指针拖动的结果（快照对 + 新增提交消息 + 音符坐标对）。
type DragOutcome = (
    UndoSnapshot,
    UndoSnapshot,
    Vec<String>,
    (u64, u8),
    (u64, u8),
);

/// 一次真实指针拖动：按下第一个音符（`press` 点）→ 按路标拖动 → 松手。
fn drag_once(project: YebanProjectV1, press: PressPoint, path: &[(f64, f64)]) -> DragOutcome {
    // 前置口径：默认缩放 30 tick/px、吸附格 240 —— 判据按它算期望位移，
    // 缺省值变了就大声失败而不是悄悄测错东西。
    let (window, undo, mut plane) = assemble(project.clone());
    assert_eq!(
        roll_ticks_per_pixel(&window),
        DEFAULT_TPP,
        "判据按默认缩放 30 tick/px 算期望位移"
    );
    assert_eq!(
        window.get_roll_grid_ticks(),
        i32::try_from(ROLL_SNAP_GRID_TICKS).expect("吸附格在 i32 内"),
        "判据按吸附格 240 算期望位移"
    );
    let (note_id, before_coords) = select_first_note(&window, &project);
    let before = snapshot(&undo);
    let messages_before = commit_messages(&undo);
    let bounds = element_bounds(
        &mut plane,
        1,
        &format!("note-{}-rect", note_id.to_canonical_string()),
    );
    let (x_offset, y_offset) = press.offsets(bounds);
    let origin = pointer_down_at(
        &mut plane,
        2,
        &format!("note-{}-rect", note_id.to_canonical_string()),
        bounds,
        x_offset,
        y_offset,
    );
    pointer_drag_path(&mut plane, 10, origin, path);
    pointer_up(&mut plane, 100);
    let after = snapshot(&undo);
    let messages = commit_messages(&undo);
    let new_messages: Vec<String> = messages[messages_before.len()..].to_vec();
    let after_project = undo.try_project().expect("工程存在");
    let after_coords = note_coords(&after_project, note_id);
    eprintln!(
        "[drag-probe] path={path:?} note {before_coords:?} -> {after_coords:?} \
         commits {} -> {} undoable {} -> {} fingerprint changed={} new={new_messages:?}",
        before.commits,
        after.commits,
        before.undoable,
        after.undoable,
        before.fingerprint != after.fingerprint,
    );
    (before, after, new_messages, before_coords, after_coords)
}

#[test]
fn micro_drag_with_no_visible_change_writes_no_undo_step() {
    // ①a 去乐器夹具：纯纵向 5px —— 未越吸附格、未越音高泳道 ⇒ 三项读数全部 Δ0。
    let (before, after, new_messages, _, _) = drag_once(
        stripped_project(),
        PressPoint::Center,
        &[(0.0, MICRO_DY_PX)],
    );
    assert_eq!(
        (after.commits, after.undoable),
        (before.commits, before.undoable),
        "无可见变化的微拖不得写撤销记录，新增提交：{new_messages:?}"
    );
    assert_eq!(
        after.fingerprint, before.fingerprint,
        "无可见变化的微拖不得改工程指纹"
    );
}

#[test]
fn micro_drag_with_no_visible_change_writes_no_undo_step_on_equipped_track() {
    // ①b 对照：目标轨有乐器 + 路由时同样 Δ0。
    let (before, after, new_messages, _, _) = drag_once(
        yeban_model::samples::filled_project(),
        PressPoint::Center,
        &[(0.0, MICRO_DY_PX)],
    );
    assert_eq!(
        (after.commits, after.undoable),
        (before.commits, before.undoable),
        "无可见变化的微拖不得写撤销记录，新增提交：{new_messages:?}"
    );
    assert_eq!(
        after.fingerprint, before.fingerprint,
        "无可见变化的微拖不得改工程指纹"
    );
}

#[test]
fn diagonal_drag_is_exactly_one_undo_step() {
    // ②a 去乐器夹具：一次斜拖恰好一步撤销（+1200 tick / +1 pitch 同批）。
    let (before, after, new_messages, before_coords, after_coords) = drag_once(
        stripped_project(),
        PressPoint::Center,
        &[(DIAGONAL_DX_PX, DIAGONAL_DY_PX)],
    );
    assert_eq!(
        after.commits,
        before.commits + 1,
        "一次斜拖必须恰好一步撤销，新增提交：{new_messages:?}"
    );
    assert_eq!(
        after.undoable,
        before.undoable + 1,
        "一次斜拖必须恰好一步可撤销，新增提交：{new_messages:?}"
    );
    assert_ne!(
        after.fingerprint, before.fingerprint,
        "斜拖必须真的改动工程"
    );
    assert_eq!(
        after_coords,
        (
            before_coords.0.saturating_add(EXPECTED_DELTA_TICKS as u64),
            before_coords.1.saturating_add(EXPECTED_DELTA_PITCH as u8),
        ),
        "斜拖必须把音符移 +1200 tick / +1 pitch"
    );
}

#[test]
fn diagonal_drag_is_exactly_one_undo_step_on_equipped_track() {
    // ②b 对照：目标轨有乐器 + 路由时同样恰好一步。
    let (before, after, new_messages, before_coords, after_coords) = drag_once(
        yeban_model::samples::filled_project(),
        PressPoint::Center,
        &[(DIAGONAL_DX_PX, DIAGONAL_DY_PX)],
    );
    assert_eq!(
        after.commits,
        before.commits + 1,
        "一次斜拖必须恰好一步撤销，新增提交：{new_messages:?}"
    );
    assert_eq!(
        after.undoable,
        before.undoable + 1,
        "一次斜拖必须恰好一步可撤销，新增提交：{new_messages:?}"
    );
    assert_eq!(
        after_coords,
        (
            before_coords.0.saturating_add(EXPECTED_DELTA_TICKS as u64),
            before_coords.1.saturating_add(EXPECTED_DELTA_PITCH as u8),
        ),
        "斜拖必须把音符移 +1200 tick / +1 pitch"
    );
}

#[test]
fn diagonal_drag_single_undo_restores_tick_and_pitch() {
    // ③ 去乐器夹具：斜拖之后只按一次撤销 ⇒ 音符回到原 tick 与原 pitch。
    let project = stripped_project();
    let (window, undo, mut plane) = assemble(project.clone());
    let (note_id, before_coords) = select_first_note(&window, &project);
    let before = snapshot(&undo);
    let bounds = element_bounds(
        &mut plane,
        1,
        &format!("note-{}-rect", note_id.to_canonical_string()),
    );
    let (x_offset, y_offset) = PressPoint::Center.offsets(bounds);
    let origin = pointer_down_at(
        &mut plane,
        2,
        &format!("note-{}-rect", note_id.to_canonical_string()),
        bounds,
        x_offset,
        y_offset,
    );
    pointer_drag_path(&mut plane, 10, origin, &[(DIAGONAL_DX_PX, DIAGONAL_DY_PX)]);
    pointer_up(&mut plane, 100);
    let mid = snapshot(&undo);
    assert_eq!(
        mid.commits,
        before.commits + 1,
        "前置：斜拖必须恰好一步撤销"
    );
    window.invoke_undo_step();
    let after_undo = undo.try_project().expect("工程存在");
    assert_eq!(
        note_coords(&after_undo, note_id),
        before_coords,
        "一次撤销必须同时恢复 tick 与 pitch"
    );
    let after = snapshot(&undo);
    assert_eq!(
        after.undoable, before.undoable,
        "一次撤销之后可撤销步数回到拖动前"
    );
    assert_eq!(
        after.fingerprint, before.fingerprint,
        "一次撤销之后工程指纹回到拖动前"
    );
}

#[test]
fn lane_crossing_micro_drag_is_exactly_one_undo_step() {
    // ④ 去乐器夹具：顶边按下、纵向 5px 上移 —— 越过音高泳道、音符确实上移一格，
    // 但撤销记录必须恰好一步（只有移动；预览里的试听安装不得另起一步）。
    let (before, after, new_messages, before_coords, after_coords) = drag_once(
        stripped_project(),
        PressPoint::TopEdge,
        &[(0.0, -MICRO_DY_PX)],
    );
    assert_eq!(
        after.commits,
        before.commits + 1,
        "越泳道的 5px 微拖必须恰好一步撤销，新增提交：{new_messages:?}"
    );
    assert_eq!(
        after.undoable,
        before.undoable + 1,
        "越泳道的 5px 微拖必须恰好一步可撤销，新增提交：{new_messages:?}"
    );
    assert_eq!(
        after_coords,
        (
            before_coords.0,
            before_coords.1.saturating_add(EXPECTED_DELTA_PITCH as u8),
        ),
        "越泳道的 5px 微拖必须把音符上移恰好一格"
    );
}

#[test]
fn lane_crossing_micro_drag_down_is_exactly_one_undo_step() {
    // ④′ 去乐器夹具（④ 的对称方向）：底边按下、纵向 5px 下移 —— 越过音高泳道、
    // 音符确实下移一格，但撤销记录必须恰好一步（只有移动；预览里的试听安装
    // 不得另起一步）。
    let (before, after, new_messages, before_coords, after_coords) = drag_once(
        stripped_project(),
        PressPoint::BottomEdge,
        &[(0.0, MICRO_DY_PX)],
    );
    assert_eq!(
        after.commits,
        before.commits + 1,
        "越泳道的 5px 微拖必须恰好一步撤销，新增提交：{new_messages:?}"
    );
    assert_eq!(
        after.undoable,
        before.undoable + 1,
        "越泳道的 5px 微拖必须恰好一步可撤销，新增提交：{new_messages:?}"
    );
    assert_eq!(
        after_coords,
        (
            before_coords.0,
            before_coords.1.saturating_sub(EXPECTED_DELTA_PITCH as u8),
        ),
        "越泳道的 5px 微拖必须把音符下移恰好一格"
    );
}

#[test]
fn wiggle_micro_drag_with_no_visible_change_writes_no_undo_step() {
    // ⑤ 去乐器夹具：顶边按下、纵向 5px 越泳道后回到原位 —— 预览里音高变过两次
    // （试听被触发），但松手时音符坐标一位不变 ⇒ 三项读数全部 Δ0。
    // 这正是任务单“5px 微拖、坐标不变、却多一条撤销记录”的形态：真实指针不是
    // 理想直线，贴着泳道边按下去抖一下就会越线又回来。
    let (before, after, new_messages, before_coords, after_coords) = drag_once(
        stripped_project(),
        PressPoint::TopEdge,
        &[(0.0, -MICRO_DY_PX), (0.0, 0.0)],
    );
    assert_eq!(
        after_coords, before_coords,
        "来回微拖之后音符坐标必须一位不变"
    );
    assert_eq!(
        (after.commits, after.undoable),
        (before.commits, before.undoable),
        "无可见变化的来回微拖不得写撤销记录，新增提交：{new_messages:?}"
    );
    assert_eq!(
        after.fingerprint, before.fingerprint,
        "无可见变化的来回微拖不得改工程指纹"
    );
}

#[test]
fn diagonal_micro_drag_is_exactly_one_undo_step() {
    // ⑥ 去乐器夹具：中心按下、斜向 5px —— 横向 +150 tick（吸附后 +240 tick，
    // 音符时值 960 ⇒ 中心原始偏移 +480，吸附后 +720），纵向未越泳道 ⇒
    // 恰好一步撤销（只有移动）。
    let (before, after, new_messages, before_coords, after_coords) = drag_once(
        stripped_project(),
        PressPoint::Center,
        &[(MICRO_DY_PX, MICRO_DY_PX)],
    );
    assert_eq!(
        after.commits,
        before.commits + 1,
        "斜向 5px 微拖必须恰好一步撤销，新增提交：{new_messages:?}"
    );
    assert_eq!(
        after.undoable,
        before.undoable + 1,
        "斜向 5px 微拖必须恰好一步可撤销，新增提交：{new_messages:?}"
    );
    assert_eq!(
        after_coords,
        (before_coords.0 + 240, before_coords.1),
        "斜向 5px 微拖必须把音符右移恰好一个吸附格"
    );
}
