//! T-FIX-2005353 / T-WIN-VAL-20261204-88：钢琴卷帘点击选中必须**立即**同步
//! `note-selected`（2px 边框与 UIA `SelectionItemPattern.IsSelected` 都读它），
//! 不能等到下一次重投影才恢复。
//!
//! 复现根因：`apply_view` 在"没有片段作用域、但有选中轨"时只注入**选中轨**的
//! 音符（`note-ulids` 长度 = 该轨可见音符数），而点击路径另算
//! `visible_notes_scoped(..., None)`（= 全工程同窗口音符）。两条路径的索引集
//! 不一致时，`note-selected` 与 `note-ulids` 错位：状态栏已选中，屏幕上却
//! 没有一颗命中索引 ⇒ 选中边框和 UIA 选中态都消失，直到重投影才对齐。
//!
//! 判据用真实 Tier-1 活窗口 + 生产 `wire_roll_edit` + `MainWindow::invoke_clicked`，
//! 断言点击后**同一索引**上 `note-ulids[i]` 与 `note-selected[i]` 一致、长度相等，
//! 且只选中被点的那一颗。⛔ 不是源码文本守卫。

use std::collections::BTreeMap;
use std::rc::Rc;

use slint::Model;
use yeban_app::bridge::{ViewState, host_to_painted};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{
    ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig, RoutingEdge, RoutingKind, TrackKind,
    TrackV3, YebanProjectV1,
};
use yeban_model::{EntityId, MidiNote};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const WINDOW: Size = Size::new(1440, 900);
const NOW_MS: u64 = 1_760_000_000_000;
/// 与 `host::NOTE_HEIGHT_PX` 同值（该常量私有；命中矩形由桥接层公开常量钉住）。
const NOTE_HEIGHT: f32 = 10.0;

/// 两颗音符的第二条 MIDI 轨：与 Lead 同窗口可见，但属于另一条轨。
///
/// 选中第二条轨后 `apply_view` 只注入这 2 颗；点击路径若按"全工程可见"
/// 重算就会得到 4 个标志，正好复现错位。
fn project_with_second_midi_track() -> (YebanProjectV1, EntityId, EntityId) {
    let mut project = yeban_model::samples::filled_project();
    let master = project.master_bus_track_id;
    let second_id = EntityId::new();
    let clip_id = EntityId::new();
    let placement_id = EntityId::new();
    let note_a = EntityId::new();
    let note_b = EntityId::new();

    let mut notes = BTreeMap::new();
    for (id, tick, pitch) in [(note_a, 0_u64, 62_u8), (note_b, 960, 65)] {
        notes.insert(id, MidiNote::new(id, tick, pitch, 480));
    }
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "Second MIDI clip".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );

    let mut second = TrackV3 {
        id: second_id,
        name: "Second MIDI".to_owned(),
        kind: TrackKind::Midi,
        ..TrackV3::default()
    };
    second.clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 3840,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    project.tracks.insert(second_id, second);

    let edge_id = EntityId::new();
    project.routing_graph.edges.insert(
        edge_id,
        RoutingEdge {
            id: edge_id,
            source_node: second_id,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project.routing_graph.nodes.push(second_id);
    project.routing_graph.nodes.sort();

    (project, second_id, note_a)
}

fn strings(model: slint::ModelRc<slint::SharedString>) -> Vec<String> {
    model.iter().map(|id| id.to_string()).collect()
}

fn flags(model: slint::ModelRc<bool>) -> Vec<bool> {
    model.iter().collect()
}

#[test]
fn clicking_a_note_syncs_note_selected_with_the_drawn_note_ulids_immediately() {
    let (project, second_id, clicked_id) = project_with_second_midi_track();
    let mut view = ViewState::from_project(&project).expect("投影");
    // 界面上选中第二条 MIDI 轨：`apply_view` 只注入这轨的 2 颗音符。
    view.selected_track = Some(second_id.to_canonical_string());

    let port = Rc::new(UndoPort::new(
        UndoSession::open("<T-FIX-2005353>", "yeban-app", project.clone(), NOW_MS)
            .expect("打开撤销会话"),
    ));
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口");
    let ui: &MainWindow = live.ui();
    host::wire_roll_edit(ui, &port);
    host::apply_view(ui, &view, WINDOW.width as f32, 0.0);

    let ulids_before = strings(ui.get_note_ulids());
    let selected_before = flags(ui.get_note_selected());
    assert_eq!(
        ulids_before.len(),
        2,
        "夹具前提：选中第二轨后卷帘只注入 2 颗音符，实际 {ulids_before:?}"
    );
    assert_eq!(
        selected_before.len(),
        ulids_before.len(),
        "重投影后标志与音符数组必须同索引集"
    );

    let index = ulids_before
        .iter()
        .position(|id| id == &clicked_id.to_string())
        .expect("被点的音符必须在注入面里");
    let positions: Vec<f32> = ui.get_note_positions().iter().collect();
    let widths: Vec<f32> = ui.get_note_widths().iter().collect();
    let ys: Vec<f32> = ui.get_note_ys().iter().collect();
    let (cx, cy) = host_to_painted(
        positions[index] + widths[index].min(20.0) / 2.0,
        ys[index] + NOTE_HEIGHT / 2.0,
    );
    ui.invoke_clicked(cx, cy, false);

    let selected_ids = strings(ui.get_selected_ulids());
    assert_eq!(
        selected_ids,
        vec![clicked_id.to_string()],
        "裸点击必须只选中被点的那一颗"
    );
    assert_eq!(ui.get_selected_note_count(), 1);

    let ulids_after = strings(ui.get_note_ulids());
    let selected_after = flags(ui.get_note_selected());
    assert_eq!(
        selected_after.len(),
        ulids_after.len(),
        "点击路径写回的 note-selected 必须与界面实际注入的 note-ulids 同索引集；\
         ulids={ulids_after:?} flags={selected_after:?}"
    );
    assert_eq!(
        selected_after,
        ulids_after
            .iter()
            .map(|id| id == &clicked_id.to_string())
            .collect::<Vec<_>>(),
        "点击后必须且只能在被点音符的同一索引上为 true（边框/UIA 读这一位）"
    );

    // 视觉/UIA 的唯一绑定：2px 边框与 accessible-item-selected 都读 note-selected。
    let roll_slint = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/console/piano_roll.slint"),
    )
    .expect("读 piano_roll.slint");
    assert!(
        roll_slint.contains("border-width: root.note-selected[note_index] ? 2px : 0px;")
            && roll_slint.contains("accessible-item-selected: root.note-selected[note_index];"),
        "边框与 UIA 选中态必须继续读同一份 note-selected"
    );

    // 状态栏同一次点击后也必须已显示这颗音符（不是旧选区）。
    let status = ui.get_status_selection().to_string();
    assert!(
        status.contains('1'),
        "状态栏必须在点击后立即显示 1 颗选中，实际 {status:?}"
    );
}
