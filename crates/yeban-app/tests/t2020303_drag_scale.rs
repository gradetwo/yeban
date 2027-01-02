//! T-FIX-2020303 复现：150% 缩放 + 1000 音符窄音符拖动。
use slint::ComponentHandle as _;
use slint::LogicalPosition;
use slint::Model as _;
use slint::platform::PointerEventButton;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::str::FromStr as _;
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::MidiNote;
use yeban_model::ids::EntityId;
use yeban_model::project::ClipContent;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

fn dense_project() -> yeban_model::YebanProjectV1 {
    let mut project = yeban_model::samples::filled_project();
    for entry in project.clip_pool.values_mut() {
        if let ClipContent::Midi { notes } = &mut entry.content {
            let mut map = BTreeMap::new();
            for i in 0..1000u64 {
                let id = EntityId::new();
                map.insert(
                    id,
                    MidiNote {
                        id,
                        start_tick: i * 61,
                        duration_ticks: 240,
                        pitch: 48 + (i % 25) as u8,
                        velocity: 96,
                        channel: None,
                        probability: None,
                        ratchet: None,
                        micro_timing_ticks: None,
                        slide: None,
                        pitch_bend_curve: Vec::new(),
                        syllable: None,
                        phonemes: Vec::new(),
                        detune_cents: None,
                    },
                );
            }
            *notes = map;
            break;
        }
    }
    project
}

#[test]
fn drag_narrow_note_at_scale_1_5() {
    let project = dense_project();
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new_with_scale(
        Size::new(2400, 1500),
        1.5,
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("port");
    port.ui().set_show_lower_dock(true);
    port.ui().set_lower_dock_height(520.0);
    port.ui().invoke_apply_dock_tab("pianoroll".into());
    let _production = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("prod"),
    ));
    let session = UndoSession::open("t2020303", "ui-test", project.clone(), 1).expect("session");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_roll_edit(port.ui(), &undo);
    port.window().request_redraw();
    let _ = port.window().capture().expect("capture");
    let _ = port.refresh_tree(None).expect("tree");
    let ui = port.ui();
    println!(
        "scale={} notes_drawn={} tpp={}",
        ui.window().scale_factor(),
        ui.get_note_ulids().row_count(),
        ui.get_roll_ticks_per_pixel()
    );
    let grid = port
        .tree()
        .iter()
        .find(|n| n.id == "piano-roll-grid")
        .and_then(|n| n.bounds)
        .expect("grid");
    println!(
        "grid x={} y={} w={} h={}",
        grid.x, grid.y, grid.width, grid.height
    );
    // 找 x 接近 700 逻辑 px 的可见音符
    let mut row = None;
    for i in 0..ui.get_note_ulids().row_count() {
        let left = ui.get_note_positions().row_data(i).unwrap_or_default();
        if (600.0..800.0).contains(&left) {
            row = Some(i);
            break;
        }
    }
    let row = row.expect("note near x=700");
    let left = ui.get_note_positions().row_data(row).unwrap_or_default();
    let width = ui.get_note_widths().row_data(row).unwrap_or_default();
    let top = ui.get_note_ys().row_data(row).unwrap_or_default();
    let ulid = ui
        .get_note_ulids()
        .row_data(row)
        .unwrap_or_default()
        .to_string();
    let id = EntityId::from_str(&ulid).unwrap();
    let state = |undo: &UndoPort| {
        undo.project()
            .clip_pool
            .values()
            .find_map(|e| e.content.notes().and_then(|ns| ns.get(&id)))
            .map(|n| (n.start_tick, n.duration_ticks, n.pitch))
            .unwrap()
    };
    let before = state(&undo);
    let note_x = grid.x as f32 + 12.0 + left - ui.get_roll_scroll_x();
    let note_y = grid.y as f32 + top * ui.get_roll_y_zoom();
    println!(
        "row={row} left={left} width={width} top={top} note=({note_x},{note_y}) before={before:?} scroll={}",
        ui.get_roll_scroll_x()
    );
    // 中心按下，垂直上拖 14 逻辑 px（=21 物理 px）
    let start = (note_x + width / 2.0, note_y + 5.0);
    port.window().pointer_down(
        LogicalPosition::new(start.0, start.1),
        PointerEventButton::Left,
    );
    println!(
        "down: active={} resize={} ulid_match={} origin=({},{}) scroll={} sel={}",
        ui.get_note_drag_active(),
        ui.get_note_drag_resize(),
        ui.get_note_drag_ulid() == ulid,
        ui.get_note_drag_origin_x(),
        ui.get_note_drag_origin_y(),
        ui.get_roll_scroll_x(),
        ui.get_selected_note_count()
    );
    port.window()
        .pointer_move(LogicalPosition::new(start.0, start.1 - 14.0));
    println!(
        "v-mid: preview=({},{})",
        ui.get_note_drag_preview_dx(),
        ui.get_note_drag_preview_dy()
    );
    port.window().pointer_up(
        LogicalPosition::new(start.0, start.1 - 14.0),
        PointerEventButton::Left,
    );
    port.window().request_redraw();
    println!(
        "after vertical: {:?} commits={}",
        state(&undo),
        undo.display().commit_count
    );
    assert_eq!(
        state(&undo).2,
        before.2 + 1,
        "窄音符中心按下垂直拖应移动音高"
    );
    assert_eq!(state(&undo).1, before.1, "垂直拖不得改时值");
    // 水平拖 40 逻辑 px（音符已上移一车道，按新位置重新定位）
    let before2 = state(&undo);
    let mut start = start;
    for i in 0..ui.get_note_ulids().row_count() {
        if ui.get_note_ulids().row_data(i).unwrap_or_default() == ulid {
            let l = ui.get_note_positions().row_data(i).unwrap_or_default();
            let t = ui.get_note_ys().row_data(i).unwrap_or_default();
            start = (
                grid.x as f32 + 12.0 + l - ui.get_roll_scroll_x() + width / 2.0,
                grid.y as f32 + t * ui.get_roll_y_zoom() + 5.0,
            );
            break;
        }
    }
    port.window().pointer_down(
        LogicalPosition::new(start.0, start.1),
        PointerEventButton::Left,
    );
    println!(
        "down2: active={} resize={}",
        ui.get_note_drag_active(),
        ui.get_note_drag_resize()
    );
    port.window()
        .pointer_move(LogicalPosition::new(start.0 + 40.0, start.1));
    println!(
        "h-mid: preview=({},{})",
        ui.get_note_drag_preview_dx(),
        ui.get_note_drag_preview_dy()
    );
    port.window().pointer_up(
        LogicalPosition::new(start.0 + 40.0, start.1),
        PointerEventButton::Left,
    );
    port.window().request_redraw();
    println!(
        "after horizontal: {:?} commits={}",
        state(&undo),
        undo.display().commit_count
    );
    assert_ne!(state(&undo).0, before2.0, "水平拖动应移动起点");
    assert_eq!(state(&undo).1, before2.1, "中心按下水平拖不得改时值");
}
