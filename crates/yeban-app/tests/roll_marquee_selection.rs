//! T-FIX-2016006 回归：卷帘空白拖拽必须立即起框、松开只选当前绘制音符，
//! Shift 加选、Ctrl 减选；指针按下不得再整份重建 ViewState 阻塞手势。

use slint::Model as _;
use std::cell::RefCell;
use std::rc::Rc;
use std::str::FromStr as _;
use std::time::{Duration, Instant};

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::music::MidiNote;
use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig};
use yeban_ui_test_port::render::{LivePort, write_artifact};
use yeban_ui_test_port::{Permission, Size, UiTestPort};

#[test]
fn blank_drag_marquee_selects_only_drawn_notes() {
    let mut project = yeban_model::samples::filled_project();
    // 在未选中的 Bass 轨放一条长 MIDI 幽灵音符：旧 hit-test 会扫全工程并抓到它，
    // 从而在空白处开始“拖音符”而不起框；新路径只看已绘制模型，必须忽略。
    let ghost_clip = yeban_model::ids::EntityId::from_str("01J8ZQ00000000000000000999").unwrap();
    let ghost_note = yeban_model::ids::EntityId::from_str("01J8ZQ00000000000000000998").unwrap();
    let mut notes = std::collections::BTreeMap::new();
    notes.insert(
        ghost_note,
        MidiNote {
            id: ghost_note,
            start_tick: 0,
            duration_ticks: 20_000,
            pitch: 60,
            velocity: 100,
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
    project.clip_pool.insert(
        ghost_clip,
        ClipPoolEntry {
            id: ghost_clip,
            name: "Ghost".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    let placement = yeban_model::ids::EntityId::from_str("01J8ZQ00000000000000000997").unwrap();
    if let Some(bass) = project
        .tracks
        .values_mut()
        .find(|track| track.name == "Bass")
    {
        bass.clips.insert(
            placement,
            ClipPlacement {
                id: placement,
                clip_id: ghost_clip,
                start_tick: 0,
                duration_ticks: 20_000,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
    }
    let view = ViewState::from_project(&project).expect("filled_project 投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    port.ui().set_show_lower_dock(true);
    port.ui().set_lower_dock_height(520.0);
    port.ui().invoke_apply_dock_tab("pianoroll".into());
    let _production = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("生产环启动"),
    ));
    let session =
        UndoSession::open("roll-marquee", "ui-test", project.clone(), 1).expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_roll_edit(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热卷帘绘制");
    let _ = port.refresh_tree(None).expect("抓卷帘控件树");
    let grid = port
        .tree()
        .iter()
        .find(|node| node.id == "piano-roll-grid")
        .and_then(|node| node.bounds)
        .expect("卷帘网格必须有几何");
    let ui = port.ui();
    let note_x = grid.x as f32 + 24.0 + ui.get_note_positions().row_data(0).unwrap_or_default();
    let note_y =
        grid.y as f32 + ui.get_note_ys().row_data(0).unwrap_or_default() * ui.get_roll_y_zoom();
    let origin = (f64::from(note_x) + 140.0, f64::from(note_y));
    let end = (f64::from(note_x) - 44.0, f64::from(note_y) - 120.0);
    let ui = port.ui();

    let started = Instant::now();
    port.window().pointer_down(
        LogicalPosition::new(origin.0 as f32, origin.1 as f32),
        PointerEventButton::Left,
    );
    port.window()
        .pointer_move(LogicalPosition::new(end.0 as f32, end.1 as f32));
    let input_elapsed = started.elapsed();
    port.window().request_redraw();
    let moving = port.window().capture().expect("拖拽中窗口");
    write_artifact("6006-marquee-moving", &moving).expect("写拖拽中证据");
    port.window().pointer_up(
        LogicalPosition::new(end.0 as f32, end.1 as f32),
        PointerEventButton::Left,
    );

    let selected = ui.get_selected_note_count();
    port.window().request_redraw();
    let after = port.window().capture().expect("松开后窗口");
    write_artifact("6006-marquee-after", &after).expect("写松开后证据");
    println!("blank-drag input={input_elapsed:?} selected={selected}");
    assert!(
        input_elapsed < Duration::from_millis(200),
        "空白拖拽输入必须在 200 ms 内完成，实测 {input_elapsed:?}"
    );
    assert!(selected >= 2, "框住至少两颗音符后应选中，实测 {selected}");

    // 同一矩形按住 Ctrl 再框：只移除框内，其它保留。
    port.window().key_press(slint::platform::Key::Control);
    port.window().pointer_down(
        LogicalPosition::new(origin.0 as f32, origin.1 as f32),
        PointerEventButton::Left,
    );
    port.window()
        .pointer_move(LogicalPosition::new(end.0 as f32, end.1 as f32));
    port.window().pointer_up(
        LogicalPosition::new(end.0 as f32, end.1 as f32),
        PointerEventButton::Left,
    );
    port.window().key_release(slint::platform::Key::Control);
    assert_eq!(
        ui.get_selected_note_count(),
        0,
        "Ctrl 框选必须对框内音符做减法"
    );

    // 同一矩形按住 Shift 再框：从空选区累加。
    port.window().key_press(slint::platform::Key::Shift);
    port.window().pointer_down(
        LogicalPosition::new(origin.0 as f32, origin.1 as f32),
        PointerEventButton::Left,
    );
    port.window()
        .pointer_move(LogicalPosition::new(end.0 as f32, end.1 as f32));
    port.window().pointer_up(
        LogicalPosition::new(end.0 as f32, end.1 as f32),
        PointerEventButton::Left,
    );
    port.window().key_release(slint::platform::Key::Shift);
    assert!(
        ui.get_selected_note_count() >= selected,
        "Shift 框选必须在原选区上累加，实测 {}",
        ui.get_selected_note_count()
    );
    // 框选后 Delete 只删框内，未框住的已绘制音符必须保留。
    let selected_to_delete = ui.get_selected_note_count();
    let before_delete = ui.get_note_ulids().row_count();
    ui.invoke_focus_shortcut_layer();
    ui.invoke_focus_shortcut_layer();
    assert!(ui.invoke_key_action("\u{7f}".into(), false, false, false, false));
    port.window().request_redraw();
    let after_delete = ui.get_note_ulids().row_count();
    port.window().request_redraw();
    let deleted = port.window().capture().expect("删除后窗口");
    write_artifact("6006-marquee-deleted", &deleted).expect("写删除后证据");
    println!("delete {before_delete} -> {after_delete} selected={selected_to_delete}");
    assert_eq!(
        after_delete,
        before_delete - selected_to_delete as usize,
        "Delete 只应删框选音符"
    );
}
