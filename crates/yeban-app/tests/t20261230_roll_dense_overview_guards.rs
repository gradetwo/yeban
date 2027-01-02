//! T-FIX-2020390：10k 音符全曲总览下框选/批量移动/撤销的密集位图层守卫。
//!
//! 红对照（修改前，pangzi2 debug）：框选回调约 4.1s、释放提交约 7.3s、
//! Ctrl+Z 约 7.0s，每次操作对数千 repeater 子项做同步模型通知/重排。
//! 修复后密集总览只维护一张音符位图 + 一张力度位图，拖动预览仅移动一个
//! 幽灵矩形；逻辑模型（行数/选区/位置/撤销）完全不变。
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ids::EntityId;
use yeban_model::project::ClipContent;
use yeban_model::{MidiNote, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn dense_project_10k() -> YebanProjectV1 {
    let mut project = yeban_model::samples::filled_project();
    for entry in project.clip_pool.values_mut() {
        if let ClipContent::Midi { notes } = &mut entry.content {
            let mut map = BTreeMap::new();
            for i in 0..10_000u64 {
                let id = EntityId::new();
                let bar = i / 250;
                let slot = i % 250;
                let step = slot % 16;
                let pitch = 48 + ((slot / 16) % 16) as u8;
                map.insert(
                    id,
                    MidiNote {
                        id,
                        start_tick: bar * 3840 + step * 240,
                        duration_ticks: 240,
                        pitch,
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

fn note_positions(ui: &MainWindow) -> BTreeMap<String, (f32, f32, f32)> {
    let ulids = ui.get_note_ulids();
    let pos = ui.get_note_positions();
    let ys = ui.get_note_ys();
    let widths = ui.get_note_widths();
    let pan = ui.get_note_pan_offset();
    let mut out = BTreeMap::new();
    for i in 0..ulids.row_count() {
        out.insert(
            ulids.row_data(i).unwrap().to_string(),
            (
                pos.row_data(i).unwrap_or_default() + pan,
                ys.row_data(i).unwrap_or_default(),
                widths.row_data(i).unwrap_or_default(),
            ),
        );
    }
    out
}

fn raw_note_positions(ui: &MainWindow) -> BTreeMap<String, (f32, f32, f32)> {
    let ulids = ui.get_note_ulids();
    let pos = ui.get_note_positions();
    let ys = ui.get_note_ys();
    let widths = ui.get_note_widths();
    let mut out = BTreeMap::new();
    for i in 0..ulids.row_count() {
        out.insert(
            ulids.row_data(i).unwrap().to_string(),
            (
                pos.row_data(i).unwrap_or_default(),
                ys.row_data(i).unwrap_or_default(),
                widths.row_data(i).unwrap_or_default(),
            ),
        );
    }
    out
}

fn maybe_dump_shot(dir: &str, name: &str, image: &yeban_ui_test_port::image::Rgb8Image) {
    let path = std::path::Path::new(dir).join(format!("{name}.ppm"));
    let mut out = format!("P6\n{} {}\n255\n", image.width(), image.height()).into_bytes();
    out.extend_from_slice(image.pixels());
    std::fs::write(path, out).expect("write screenshot ppm");
}

#[test]
fn dense_overview_selection_drag_undo_uses_bitmap_and_overlay() {
    let project = dense_project_10k();
    let tpp = 120u32;
    let view = ViewState::from_project_with_zoom(&project, u64::from(tpp)).expect("view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("port");
    let ui = port.ui();
    ui.set_show_lower_dock(true);
    ui.set_lower_dock_height(520.0);
    ui.invoke_apply_dock_tab("pianoroll".into());
    ui.set_roll_ticks_per_pixel(tpp as i32);
    let prod = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("prod"),
    ));
    let _ = &prod;
    let session = UndoSession::open("roll-dense", "ui-test", project.clone(), 1).expect("session");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_roll_edit(ui, &undo);
    host::wire_undo(ui, &undo);
    let view = ViewState::from_project_with_zoom(&undo.project(), u64::from(tpp)).expect("view2");
    host::apply_scroll_view(ui, &view, 1600.0, 0.0);
    port.window().request_redraw();
    let warm_image = port.window().capture().expect("warm");
    if let Ok(dir) = std::env::var("YEBAN_DENSE_SHOT_DIR") {
        maybe_dump_shot(&dir, "dense_initial", &warm_image);
    }
    assert_eq!(ui.get_note_ulids().row_count(), 10_000);
    assert!(
        ui.get_roll_dense_bitmap(),
        "10k overview must use dense bitmap layer"
    );
    host::reset_roll_dense_bitmap_stats();

    // 总览框选约 1941 音（8 小节 × 2px 步进）。
    let grid_w = ui.get_piano_roll_grid_width();
    let grid_h = ui.get_piano_roll_grid_height();
    assert!(
        grid_w >= 1000.0 && grid_h >= 100.0,
        "layout ready: {grid_w}x{grid_h}"
    );
    let before = note_positions(ui);
    let start = Instant::now();
    ui.invoke_roll_marquee(56.0 + 5.0, 20.0, 56.0 + 253.0, 20.0 + grid_h, false, false);
    let marquee_action = start.elapsed();
    let selected = ui.get_selected_note_count();
    assert!(
        (1800..=2100).contains(&selected),
        "expected ~1941 selected notes, got {selected}"
    );
    // 一次框选只重建一次位图，而不是给 ~1941 个音符子项逐个发 UI 通知。
    assert_eq!(host::roll_dense_bitmap_builds(), 1);
    assert_eq!(host::roll_dense_bitmap_rows_total(), 10_000);
    let start = Instant::now();
    let marquee_image = port.window().capture().expect("marquee frame");
    let marquee_frame = start.elapsed();
    if let Ok(dir) = std::env::var("YEBAN_DENSE_SHOT_DIR") {
        maybe_dump_shot(&dir, "dense_marquee", &marquee_image);
    }

    // 抓取一个已选音符并做批量拖动：预览阶段不得重建位图，只显示幽灵矩形。
    let drawn = ui.get_note_ulids();
    let pos_model = ui.get_note_positions();
    let ys_model = ui.get_note_ys();
    let sel_model = ui.get_selected_ulids();
    let sel_ids: std::collections::BTreeSet<String> =
        sel_model.iter().map(|s| s.to_string()).collect();
    let mut pick = None;
    let pan = ui.get_note_pan_offset();
    for i in 0..drawn.row_count() {
        let id = drawn.row_data(i).unwrap().to_string();
        if sel_ids.contains(&id) {
            let host_x = pos_model.row_data(i).unwrap_or_default() + pan + 0.1;
            let host_y = ys_model.row_data(i).unwrap_or_default() + 5.0;
            pick = Some(yeban_app::bridge::host_to_painted(host_x, host_y));
            break;
        }
    }
    let (x, y) = pick.expect("picked selected note");
    assert!(ui.invoke_note_drag_grab(x, y, grid_h + 20.0));
    let start = Instant::now();
    ui.invoke_note_drag_move(x + 40.0, y + 20.0);
    let preview_action = start.elapsed();
    assert!(
        ui.get_roll_dense_ghost_visible(),
        "drag preview uses lightweight ghost rect"
    );
    assert_eq!(
        host::roll_dense_bitmap_builds(),
        1,
        "preview must not rebuild note bitmap"
    );
    let start = Instant::now();
    let preview_image = port.window().capture().expect("preview frame");
    let preview_frame = start.elapsed();
    if let Ok(dir) = std::env::var("YEBAN_DENSE_SHOT_DIR") {
        maybe_dump_shot(&dir, "dense_preview", &preview_image);
    }

    let start = Instant::now();
    ui.invoke_note_drag_release(x + 40.0, y + 20.0);
    let release_action = start.elapsed();
    assert!(!ui.get_roll_dense_ghost_visible());
    assert_eq!(
        host::roll_dense_bitmap_builds(),
        2,
        "release commits once -> one bitmap rebuild"
    );
    assert_eq!(host::roll_dense_bitmap_rows_total(), 20_000);
    let start = Instant::now();
    let release_image = port.window().capture().expect("release frame");
    let release_frame = start.elapsed();
    if let Ok(dir) = std::env::var("YEBAN_DENSE_SHOT_DIR") {
        maybe_dump_shot(&dir, "dense_release", &release_image);
    }

    // 逻辑模型仍完整：只移动选中音符，未选音符位置不动。
    let after_move = note_positions(ui);
    let mut changed_selected = 0usize;
    let mut changed_other = 0usize;
    for (id, before_xy) in &before {
        let after_xy = after_move.get(id).expect("note id preserved");
        let changed =
            (before_xy.0 - after_xy.0).abs() > 0.01 || (before_xy.1 - after_xy.1).abs() > 0.01;
        if changed {
            if sel_ids.contains(id) {
                changed_selected += 1;
            } else {
                changed_other += 1;
            }
        }
    }
    assert!(
        changed_selected >= (selected as usize) * 9 / 10,
        "bulk drag must move selected notes ({changed_selected}/{selected})"
    );
    assert_eq!(changed_other, 0, "unselected notes must not move");

    // Ctrl+Z：同样一次位图重建，并恢复所有位置。
    let start = Instant::now();
    ui.invoke_undo_step();
    let undo_action = start.elapsed();
    assert_eq!(
        host::roll_dense_bitmap_builds(),
        3,
        "undo refreshes bitmap exactly once"
    );
    assert_eq!(host::roll_dense_bitmap_rows_total(), 30_000);
    let start = Instant::now();
    let _ = port.window().capture().expect("undo frame");
    let undo_frame = start.elapsed();
    let after_undo = note_positions(ui);
    assert_eq!(after_undo.len(), before.len());
    for (id, before_xy) in &before {
        let undo_xy = after_undo.get(id).expect("note id after undo");
        assert!(
            (before_xy.0 - undo_xy.0).abs() < 0.01 && (before_xy.1 - undo_xy.1).abs() < 0.01,
            "undo restores note {id}: {before_xy:?} vs {undo_xy:?}"
        );
    }

    // T-FIX-2020310 × dense 合并守卫：同一 overscan 桶内纯平移只更新
    // note-pan-offset 与位图 x 偏移，不得重写 positions 或重建密集位图。
    let builds_before_pan = host::roll_dense_bitmap_builds();
    let pos_before_pan = raw_note_positions(ui);
    let offset_before_pan = ui.get_note_pan_offset();
    host::apply_scroll_view(ui, &view, 1600.0, 8.0);
    assert_eq!(
        host::roll_dense_bitmap_builds(),
        builds_before_pan,
        "pure pan within overscan bucket must not rebuild dense bitmap"
    );
    assert_eq!(
        raw_note_positions(ui),
        pos_before_pan,
        "pure pan must not rewrite note positions model"
    );
    assert!(
        (ui.get_note_pan_offset() - (offset_before_pan - 8.0)).abs() < 0.01,
        "pure pan must update pan offset without row rewrites"
    );

    let fmt = |d: Duration| d.as_secs_f64() * 1000.0;
    eprintln!(
        "roll_dense_10k selected={selected} rows={} bitmap_builds={} marquee_action_ms={:.1} marquee_frame_ms={:.1} preview_action_ms={:.3} preview_frame_ms={:.1} release_action_ms={:.1} release_frame_ms={:.1} undo_action_ms={:.1} undo_frame_ms={:.1}",
        ui.get_note_ulids().row_count(),
        host::roll_dense_bitmap_builds(),
        fmt(marquee_action),
        fmt(marquee_frame),
        fmt(preview_action),
        fmt(preview_frame),
        fmt(release_action),
        fmt(release_frame),
        fmt(undo_action),
        fmt(undo_frame),
    );
    // 墙钟留足余量（debug 下本机约 0.1-0.6s；修改前 4-7s），核心判据是上面的重建计数。
    assert!(
        marquee_action < Duration::from_millis(3000),
        "marquee action too slow"
    );
    assert!(
        preview_action < Duration::from_millis(500),
        "preview should be overlay-only"
    );
    assert!(
        release_action < Duration::from_millis(3000),
        "release action too slow"
    );
    assert!(
        undo_action < Duration::from_millis(3000),
        "undo action too slow"
    );
    assert!(
        marquee_frame < Duration::from_millis(1500),
        "marquee frame budget exceeded"
    );
    assert!(
        release_frame < Duration::from_millis(1500),
        "release frame budget exceeded"
    );
    assert!(
        undo_frame < Duration::from_millis(1500),
        "undo frame budget exceeded"
    );
}
