//! T-FIX-2016145 前提复现：卷帘拖拽移动音符后 Ctrl+Z 是否回到移动前位置。
//!
//! 诊断性测试（两场景）：
//! 1. drag_move_then_ctrl_z_returns_note：取 start_tick=3840 的音符（远离播放头），
//!    点其视觉左端内侧 2px 拖拽，应走移动臂；断言拖后位置移动、Ctrl+Z 回原位、重做再应用。
//! 2. resize_drag_single_undo_leaves_visible_change：取 tick=0 首音符，点其尾部区
//!    （视觉左端+14px）拖拽，应走改时值臂；打印每步提交数与两次 Ctrl+Z 后的时值，
//!    确认单次撤销是否留下可见变化（断点定位用）。
//!
//! 坐标系（实测）：回调容器原点在窗口 (8,458)；宿主坐标 = 窗口 - (76,504)；
//! 音符窗口 x = grid.x + 12 + note_positions[row]；播放头命中 x（PianoRoll 局部）
//! = 68 + playhead_ticks/ticks_per_pixel，±6px 内点按被播放头拖拽分支抢占。

use slint::Model as _;
use std::cell::RefCell;
use std::rc::Rc;
use std::str::FromStr as _;

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_model::ids::EntityId;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

fn note_state(project: &YebanProjectV1, id: EntityId) -> Option<(u64, u8)> {
    for entry in project.clip_pool.values() {
        if let Some(notes) = entry.content.notes()
            && let Some(note) = notes.get(&id)
        {
            return Some((note.start_tick, note.pitch));
        }
    }
    None
}

fn note_full(project: &YebanProjectV1, id: EntityId) -> Option<(u64, u64, u8)> {
    for entry in project.clip_pool.values() {
        if let Some(notes) = entry.content.notes()
            && let Some(note) = notes.get(&id)
        {
            return Some((note.start_tick, note.duration_ticks, note.pitch));
        }
    }
    None
}

struct Harness {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
    _production: Rc<RefCell<ProductionLoop>>,
}

fn setup() -> Harness {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    port.ui().set_show_lower_dock(true);
    port.ui().set_lower_dock_height(520.0);
    port.ui().invoke_apply_dock_tab("pianoroll".into());
    let production = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("生产环启动"),
    ));
    let session =
        UndoSession::open("t2016145", "ui-test", project.clone(), 1).expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_roll_edit(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热卷帘绘制");
    let _ = port.refresh_tree(None).expect("抓卷帘控件树");
    Harness {
        port,
        undo,
        _production: production,
    }
}

fn click(port: &LivePort<MainWindow>, x: f32, y: f32) {
    port.window()
        .pointer_down(LogicalPosition::new(x, y), PointerEventButton::Left);
    port.window()
        .pointer_up(LogicalPosition::new(x, y), PointerEventButton::Left);
    port.window().request_redraw();
}

fn ctrl_z(ui: &MainWindow) -> bool {
    ui.invoke_focus_shortcut_layer();
    ui.invoke_focus_shortcut_layer();
    ui.invoke_key_action(
        "\u{1a}".into(),
        false,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    )
}

#[test]
fn drag_move_then_ctrl_z_returns_note() {
    let Harness {
        port,
        undo,
        _production: _,
    } = setup();
    let ui = port.ui();
    let grid = port
        .tree()
        .iter()
        .find(|node| node.id == "piano-roll-grid")
        .and_then(|node| node.bounds)
        .expect("卷帘网格必须有几何");
    // 找 start_tick 最大的可见音符行（远离 tick=0 播放头，且必存在）。
    let mut row: Option<usize> = None;
    let mut best_tick: u64 = 0;
    for i in 0..ui.get_note_ulids().row_count() {
        let ulid = ui
            .get_note_ulids()
            .row_data(i)
            .unwrap_or_default()
            .to_string();
        let Ok(id) = EntityId::from_str(ulid.as_str()) else {
            continue;
        };
        if let Some((tick, _, _)) = note_full(&undo.project(), id) {
            println!("move: row={i} tick={tick}");
            if tick >= best_tick {
                best_tick = tick;
                row = Some(i);
            }
        }
    }
    let row = row.expect("应至少有一颗可见音符");
    let note_left = ui.get_note_positions().row_data(row).unwrap_or_default();
    let note_width = ui.get_note_widths().row_data(row).unwrap_or_default();
    let note_top = ui.get_note_ys().row_data(row).unwrap_or_default();
    let note_x = grid.x as f32 + 12.0 + note_left - ui.get_roll_scroll_x();
    let note_y = grid.y as f32 + note_top * ui.get_roll_y_zoom();
    let note_ulid = ui
        .get_note_ulids()
        .row_data(row)
        .unwrap_or_default()
        .to_string();
    let note_id = EntityId::from_str(note_ulid.as_str()).expect("音符 ULID 可解析");
    // 点在音符视觉左端内侧 2px：宿主偏移 2，远离尾部改时值区 [right-6, right+4]。
    let click_pt = (note_x + 2.0, note_y + 4.0);
    println!(
        "move: grid=({},{}) note=({},{}) w={} row={} ulid={note_ulid} active_tool={}",
        grid.x,
        grid.y,
        note_x,
        note_y,
        note_width,
        row,
        ui.get_active_tool()
    );
    click(&port, click_pt.0, click_pt.1);
    println!(
        "move: selected_after_click={}",
        ui.get_selected_note_count()
    );
    let before = note_state(&undo.project(), note_id).expect("原音符在工程中");
    let before_full = note_full(&undo.project(), note_id).expect("原音符完整状态");
    let c0 = undo.display().commit_count;
    println!(
        "move: before tick={} pitch={} dur={} commits={}",
        before.0, before.1, before_full.1, c0
    );
    let end = (click_pt.0 + 60.0, click_pt.1 + 28.0);
    port.window().pointer_down(
        LogicalPosition::new(click_pt.0, click_pt.1),
        PointerEventButton::Left,
    );
    println!("move: commits_after_down={}", undo.display().commit_count);
    port.window()
        .pointer_move(LogicalPosition::new(end.0, end.1));
    println!(
        "move: mid_drag active={} resize={} origin=({},{}) preview_dx={} preview_dy={} commits={}",
        ui.get_note_drag_active(),
        ui.get_note_drag_resize(),
        ui.get_note_drag_origin_x(),
        ui.get_note_drag_origin_y(),
        ui.get_note_drag_preview_dx(),
        ui.get_note_drag_preview_dy(),
        undo.display().commit_count
    );
    port.window().request_redraw();
    port.window()
        .pointer_up(LogicalPosition::new(end.0, end.1), PointerEventButton::Left);
    port.window().request_redraw();
    let after_drag = note_state(&undo.project(), note_id).expect("拖后音符仍在工程中");
    let after_drag_full = note_full(&undo.project(), note_id).expect("拖后音符完整状态");
    let disp1 = undo.display();
    println!(
        "move: after_drag tick={} pitch={} dur={} commits={} can_undo={} undone={}",
        after_drag.0,
        after_drag.1,
        after_drag_full.1,
        disp1.commit_count,
        disp1.can_undo,
        disp1.undone
    );
    let handled = ctrl_z(ui);
    port.window().request_redraw();
    let after_undo = note_state(&undo.project(), note_id).expect("撤销后音符仍在工程中");
    let disp2 = undo.display();
    println!(
        "move: after_ctrl_z handled={handled} tick={} pitch={} commits={} can_undo={} undone={} can_redo={}",
        after_undo.0,
        after_undo.1,
        disp2.commit_count,
        disp2.can_undo,
        disp2.undone,
        disp2.can_redo
    );
    assert!(
        disp1.commit_count > c0,
        "拖拽松手后应新增提交：{} -> {}",
        c0,
        disp1.commit_count
    );
    assert_ne!(
        (after_drag.0, after_drag.1),
        before,
        "拖拽后音符位置应已移动"
    );
    assert!(handled, "Ctrl+Z 应被快捷键入口受理");
    assert_eq!(
        after_undo, before,
        "Ctrl+Z 后音符应回到移动前位置：{:?} vs {:?}",
        after_undo, before
    );
    let handled_redo = ui.invoke_key_action(
        "\u{1a}".into(),
        true,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    );
    port.window().request_redraw();
    let after_redo = note_state(&undo.project(), note_id).expect("重做后音符仍在工程中");
    println!(
        "move: after_ctrl_shift_z handled={handled_redo} tick={} pitch={}",
        after_redo.0, after_redo.1
    );
    assert!(handled_redo, "Ctrl+Shift+Z 应被受理");
    assert_eq!(
        after_redo, after_drag,
        "重做后音符应回到移动后位置：{:?} vs {:?}",
        after_redo, after_drag
    );
}

#[test]
fn resize_drag_single_undo_leaves_visible_change() {
    let Harness {
        port,
        undo,
        _production: _,
    } = setup();
    let ui = port.ui();
    let grid = port
        .tree()
        .iter()
        .find(|node| node.id == "piano-roll-grid")
        .and_then(|node| node.bounds)
        .expect("卷帘网格必须有几何");
    let row = 0usize;
    let note_left = ui.get_note_positions().row_data(row).unwrap_or_default();
    let note_width = ui.get_note_widths().row_data(row).unwrap_or_default();
    let note_top = ui.get_note_ys().row_data(row).unwrap_or_default();
    let note_x = grid.x as f32 + 12.0 + note_left - ui.get_roll_scroll_x();
    let note_y = grid.y as f32 + note_top * ui.get_roll_y_zoom();
    let note_ulid = ui
        .get_note_ulids()
        .row_data(row)
        .unwrap_or_default()
        .to_string();
    let note_id = EntityId::from_str(note_ulid.as_str()).expect("音符 ULID 可解析");
    // 点在音符视觉左端+14px：宿主偏移 14，落在尾部改时值区 [right-6, right+4]。
    let click_pt = (note_x + 14.0, note_y + 4.0);
    println!(
        "resize: grid=({},{}) note=({},{}) w={} ulid={note_ulid} active_tool={}",
        grid.x,
        grid.y,
        note_x,
        note_y,
        note_width,
        ui.get_active_tool()
    );
    click(&port, click_pt.0, click_pt.1);
    println!(
        "resize: selected_after_click={}",
        ui.get_selected_note_count()
    );
    let before_full = note_full(&undo.project(), note_id).expect("原音符完整状态");
    let c0 = undo.display().commit_count;
    println!(
        "resize: before tick={} dur={} commits={}",
        before_full.0, before_full.1, c0
    );
    let end = (click_pt.0 + 60.0, click_pt.1 + 28.0);
    port.window().pointer_down(
        LogicalPosition::new(click_pt.0, click_pt.1),
        PointerEventButton::Left,
    );
    println!("resize: commits_after_down={}", undo.display().commit_count);
    port.window()
        .pointer_move(LogicalPosition::new(end.0, end.1));
    println!(
        "resize: mid_drag active={} resize={} origin=({},{}) preview_dx={} preview_dy={} commits={}",
        ui.get_note_drag_active(),
        ui.get_note_drag_resize(),
        ui.get_note_drag_origin_x(),
        ui.get_note_drag_origin_y(),
        ui.get_note_drag_preview_dx(),
        ui.get_note_drag_preview_dy(),
        undo.display().commit_count
    );
    port.window().request_redraw();
    port.window()
        .pointer_up(LogicalPosition::new(end.0, end.1), PointerEventButton::Left);
    port.window().request_redraw();
    let after_drag_full = note_full(&undo.project(), note_id).expect("拖后音符完整状态");
    let disp1 = undo.display();
    println!(
        "resize: after_drag tick={} dur={} commits={} can_undo={} undone={}",
        after_drag_full.0, after_drag_full.1, disp1.commit_count, disp1.can_undo, disp1.undone
    );
    let h1 = ctrl_z(ui);
    port.window().request_redraw();
    let after_undo1 = note_full(&undo.project(), note_id).expect("一次撤销后音符仍在工程中");
    let d1 = undo.display();
    println!(
        "resize: after_undo1 handled={h1} tick={} dur={} commits={} undone={} can_redo={}",
        after_undo1.0, after_undo1.1, d1.commit_count, d1.undone, d1.can_redo
    );
    let h2 = ctrl_z(ui);
    port.window().request_redraw();
    let after_undo2 = note_full(&undo.project(), note_id).expect("二次撤销后音符仍在工程中");
    let d2 = undo.display();
    println!(
        "resize: after_undo2 handled={h2} tick={} dur={} commits={} undone={}",
        after_undo2.0, after_undo2.1, d2.commit_count, d2.undone
    );
    // 诊断断言：拖拽确为改时值（时值变、位置不变），提交数确增。
    assert!(disp1.commit_count > c0, "改时值拖拽应新增提交");
    assert_eq!(after_drag_full.0, before_full.0, "改时值不应移动 tick");
    assert_ne!(after_drag_full.1, before_full.1, "改时值应改变时值");
}

/// 回归判据（T-FIX-2016145 主修）：播放头线内的点按必须启动音符拖拽而非 seek。
///
/// 首音符始于 tick=0，其左缘正在播放头线上（playhead-hit-x=68，PianoRoll 局部）。
/// 在距播放头线 2px 处（窗点 x = grid.x + 12 + 2）点按并拖拽：
/// 修复前——播放头分支抢占，selected=0、无音符拖拽、只产生一次 seek 提交；
/// 修复后——启动移动拖拽（resize=false），一次 Ctrl+Z 还原。
#[test]
fn drag_note_on_playhead_line_moves_and_undoes() {
    let Harness {
        port,
        undo,
        _production: _,
    } = setup();
    let ui = port.ui();
    let grid = port
        .tree()
        .iter()
        .find(|node| node.id == "piano-roll-grid")
        .and_then(|node| node.bounds)
        .expect("卷帘网格必须有几何");
    let row = 0usize;
    let note_left = ui.get_note_positions().row_data(row).unwrap_or_default();
    let note_width = ui.get_note_widths().row_data(row).unwrap_or_default();
    let note_top = ui.get_note_ys().row_data(row).unwrap_or_default();
    let note_x = grid.x as f32 + 12.0 + note_left - ui.get_roll_scroll_x();
    let note_y = grid.y as f32 + note_top * ui.get_roll_y_zoom();
    let note_ulid = ui
        .get_note_ulids()
        .row_data(row)
        .unwrap_or_default()
        .to_string();
    let note_id = EntityId::from_str(note_ulid.as_str()).expect("音符 ULID 可解析");
    // 点在音符视觉左端内侧 2px：PianoRoll 局部 x=70，距播放头线（68）仅 2px，
    // 在旧分发中必被播放头分支抢占。
    let click_pt = (note_x + 2.0, note_y + 4.0);
    println!(
        "playhead: grid=({},{}) note=({},{}) w={} ulid={note_ulid} active_tool={}",
        grid.x,
        grid.y,
        note_x,
        note_y,
        note_width,
        ui.get_active_tool()
    );
    click(&port, click_pt.0, click_pt.1);
    println!(
        "playhead: selected_after_click={}",
        ui.get_selected_note_count()
    );
    let before = note_state(&undo.project(), note_id).expect("原音符在工程中");
    let c0 = undo.display().commit_count;
    println!(
        "playhead: before tick={} pitch={} commits={}",
        before.0, before.1, c0
    );
    let end = (click_pt.0 + 60.0, click_pt.1 + 28.0);
    port.window().pointer_down(
        LogicalPosition::new(click_pt.0, click_pt.1),
        PointerEventButton::Left,
    );
    port.window()
        .pointer_move(LogicalPosition::new(end.0, end.1));
    println!(
        "playhead: mid_drag active={} resize={} origin=({},{}) preview_dx={} preview_dy={}",
        ui.get_note_drag_active(),
        ui.get_note_drag_resize(),
        ui.get_note_drag_origin_x(),
        ui.get_note_drag_origin_y(),
        ui.get_note_drag_preview_dx(),
        ui.get_note_drag_preview_dy()
    );
    port.window().request_redraw();
    port.window()
        .pointer_up(LogicalPosition::new(end.0, end.1), PointerEventButton::Left);
    port.window().request_redraw();
    let after_drag = note_state(&undo.project(), note_id).expect("拖后音符仍在工程中");
    let disp1 = undo.display();
    println!(
        "playhead: after_drag tick={} pitch={} commits={} can_undo={} undone={}",
        after_drag.0, after_drag.1, disp1.commit_count, disp1.can_undo, disp1.undone
    );
    assert!(
        disp1.commit_count > c0,
        "播放头线内拖拽应产生提交：{} -> {}",
        c0,
        disp1.commit_count
    );
    assert_ne!(
        after_drag, before,
        "播放头线内拖拽应移动音符，而非 seek 或改时值"
    );
    let handled = ctrl_z(ui);
    port.window().request_redraw();
    let after_undo = note_state(&undo.project(), note_id).expect("撤销后音符仍在工程中");
    println!(
        "playhead: after_ctrl_z handled={handled} tick={} pitch={}",
        after_undo.0, after_undo.1
    );
    assert!(handled, "Ctrl+Z 应被受理");
    assert_eq!(
        after_undo, before,
        "Ctrl+Z 后音符应回到原位：{:?} vs {:?}",
        after_undo, before
    );
}
