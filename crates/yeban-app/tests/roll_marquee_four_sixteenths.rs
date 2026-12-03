//! **T-FIX-1130** 回归：卷帘 120 tick/px（约 48px/小节、1/16 格约 3 物理 px）下，
//! 框选视觉覆盖 4 颗相邻 1/16 音符必须 4 颗全中。
//!
//! 钉的根因：框选派发器曾用 `ViewState::from_project`（默认 30 tick/px）重建投影，
//! 而画面按窗口当前的 `roll-ticks-per-pixel` 绘制 ⇒ 一旦缩放不是默认值，命中框与
//! 画面就是两套坐标；视觉上完整覆盖的第 4 颗会掉出选区。
//!
//! 判据只读可观测结果：`selected-note-count`。

use slint::Model;
use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::{ViewState, host_to_painted};
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::ClipContent;
use yeban_model::{EntityId, MidiNote, YebanProjectV1};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const WINDOW: Size = Size::new(1440, 900);
const NOW_MS: u64 = 1_760_000_000_000;
/// 4/4、960 PPQ：一小节 3840 tick；120 tick/px ⇒ 32 逻辑 px/小节（150% DPI ≈ 48 物理 px），
/// 1/16 音符 240 tick ⇒ 2 逻辑 px（≈ 3 物理 px）。
const ROLL_TPP: u64 = 120;

fn four_sixteenth_project() -> YebanProjectV1 {
    let mut project = yeban_model::samples::filled_project();
    let mut midi = None;
    for (clip_id, entry) in &project.clip_pool {
        if matches!(entry.content, ClipContent::Midi { .. }) {
            midi = Some(*clip_id);
            break;
        }
    }
    let clip_id = midi.expect("夹具必须有 MIDI 片段");
    let ClipContent::Midi { notes } = &mut project
        .clip_pool
        .get_mut(&clip_id)
        .expect("片段池条目")
        .content
    else {
        unreachable!();
    };
    notes.clear();
    for step in 0..4_u64 {
        let start = step * 240;
        let id = EntityId::new();
        notes.insert(id, MidiNote::new(id, start, 60, 240));
    }
    project
}

#[test]
fn marquee_covers_all_four_sixteenth_notes_at_roll_zoom() {
    let project = four_sixteenth_project();
    let view_default = ViewState::from_project(&project).expect("默认投影");
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<roll-four-sixteenths>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开撤销会话"),
    ));
    let scene = DemoScene::from_view(&view_default);
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view_default, &scene)
    })
    .expect("Tier-1 平台");
    let ui = live.ui();

    // 与产品缩放路径一致：先写窗口滚动缩放，再用**同一份**投影重画。
    assert!(host::set_roll_ticks_per_pixel(ui, ROLL_TPP));
    let view = ViewState::from_project_with_zoom(&project, ROLL_TPP).expect("120 tick/px 投影");
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    host::apply_view(ui, &view, width, 0.0);

    host::wire_roll_edit(ui, &port);
    host::wire_keys(
        ui,
        Rc::new(RefCell::new(InputContext::new())),
        Some(Rc::clone(&port)),
        None,
        Some(Rc::new(RefCell::new(project.clone()))),
    );

    // 画面里 4 颗音符的**绘制坐标**（与 .slint 消费的投影同一份 120 tick/px）。
    let ui_base = ui.get_roll_base_pitch().clamp(0, 112) as u8;
    let mut visible = view.visible_notes_scoped(0.0, width, None, None);
    view.reproject_note_ys_with_base(&visible.ulids, &mut visible.ys, ui_base);
    assert_eq!(visible.ulids.len(), 4, "夹具必须 4 颗可见音符");
    let mut xs = visible.positions.clone();
    xs.sort_by(f32::total_cmp);
    assert_eq!(
        xs,
        vec![0.0, 2.0, 4.0, 6.0],
        "120 tick/px 下相邻 1/16 必须 2 逻辑 px：{visible:?}"
    );

    // 框选矩形**恰好包住** 4 颗音符的可见矩形（不含额外容差）。
    let min_x = visible.positions.iter().copied().fold(f32::MAX, f32::min);
    let max_x = visible
        .positions
        .iter()
        .zip(&visible.widths)
        .map(|(x, w)| x + w)
        .fold(f32::MIN, f32::max);
    let min_y = visible.ys.iter().copied().fold(f32::MAX, f32::min);
    let max_y = visible.ys.iter().copied().fold(f32::MIN, f32::max) + 10.0;
    let (x1, y1) = host_to_painted(min_x, min_y);
    let (x2, y2) = host_to_painted(max_x, max_y);
    ui.invoke_roll_marquee(x1, y1, x2, y2, false);
    assert_eq!(
        ui.get_selected_note_count(),
        4,
        "视觉覆盖 4 颗 1/16 音符必须选中 4 颗（矩形 {x1},{y1} → {x2},{y2}）"
    );
    assert_eq!(ui.get_selected_ulids().iter().count(), 4);
}
