//! T-FIX-2020309：开档与轨头聚焦必须立即刷卷帘音符，切轨往返一致。

use std::collections::BTreeMap;
use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, OpenProjectRuntime, PortOpenProject};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::container::ProjectArchive;
use yeban_model::ids::EntityId;
use yeban_model::music::MidiNote;
use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, TrackKind, TrackV3};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn fixture_project() -> yeban_model::YebanProjectV1 {
    let mut project = yeban_model::samples::default_project();
    let names = ["Lead", "Harmony", "Bass", "Pad"];
    for (ti, name) in names.iter().enumerate() {
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut notes = BTreeMap::new();
        for i in 0..1024_u64 {
            let id = EntityId::new();
            let pitch = (52 + ((i + ti as u64 * 3) % 16)) as u8; // E3..G4 (52..67)
            notes.insert(id, MidiNote::new(id, i * 60, pitch, 55));
        }
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: format!("{name}Clip"),
                content: ClipContent::Midi { notes },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: (*name).to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 16 * 4 * 960,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        project.routing_graph.nodes.push(track_id);
    }
    project
}

fn archive_of(project: yeban_model::YebanProjectV1) -> ProjectArchive {
    ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: Vec::new(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    }
}

fn note_ids(ui: &yeban_app::ui::MainWindow) -> Vec<String> {
    let model = ui.get_note_ulids();
    (0..model.row_count())
        .filter_map(|i| model.row_data(i).map(|s| s.to_string()))
        .collect()
}

#[test]
fn open_and_track_select_show_roll_notes_immediately() {
    let placeholder = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&placeholder).expect("placeholder view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1510, 764), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("ui");
    let ui = port.ui();
    // 模拟开档提交瞬间底部卷帘尚未完成布局的窄网格宽度（旧实现在此会算出 0px 视口）。
    ui.set_piano_roll_grid_width(1.0);
    let session =
        UndoSession::open("roll-open", "ui-test", placeholder.clone(), 1).expect("session");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_edit_surfaces(ui, &undo);
    let opener = Rc::new(PortOpenProject {
        port: Rc::clone(&undo),
        production: None,
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    });

    let fixture = fixture_project();
    let opened = opener.open_archive(
        ui,
        "mt4x1024.yeban",
        archive_of(fixture),
        None,
        Some(std::path::Path::new("mt4x1024.yeban")),
    );
    assert!(opened.is_ok(), "open failed: {opened:?}");
    port.window().request_redraw();
    let _ = port.window().capture().expect("post open capture");

    let open_ids = note_ids(ui);
    println!(
        "after open: notes={} pitch={} framed={:?} sel_track={:?} grid_w={}",
        open_ids.len(),
        ui.get_roll_pitch_range_label(),
        ui.get_roll_framed_scope().to_string(),
        ui.get_selected_track_id().to_string(),
        ui.get_piano_roll_grid_width(),
    );
    assert!(
        !open_ids.is_empty(),
        "open should show Lead notes immediately without wheel"
    );
    assert_eq!(ui.get_roll_pitch_range_label().to_string(), "E3 – G4");

    // 布局完成后的网格宽度变化必须触发卷帘刷新，而不是停留旧视口。
    ui.set_piano_roll_grid_width(1528.0);
    port.window().request_redraw();
    let _ = port.window().capture().expect("post layout capture");
    let lead_ids = note_ids(ui);
    println!(
        "after grid width settle: notes={} (open {})",
        lead_ids.len(),
        open_ids.len()
    );
    assert!(
        !lead_ids.is_empty(),
        "width change must keep Lead notes visible"
    );
    assert_ne!(
        lead_ids, open_ids,
        "grid width change must refresh visible note window"
    );

    // 再点当前已聚焦的 Lead：仍需刷新而不是提前 return。
    ui.invoke_track_select(0);
    port.window().request_redraw();
    let _ = port.window().capture().expect("same-track capture");
    assert_eq!(
        note_ids(ui),
        lead_ids,
        "same-track focus must keep Lead notes"
    );

    // Lead -> Harmony -> Lead -> Harmony：快路径往返不得残留上一轨音符。
    ui.invoke_track_select(1);
    port.window().request_redraw();
    let _ = port.window().capture().expect("harmony capture");
    let harmony_ids = note_ids(ui);
    println!(
        "after Harmony: notes={} pitch={} framed={:?}",
        harmony_ids.len(),
        ui.get_roll_pitch_range_label(),
        ui.get_roll_framed_scope().to_string(),
    );
    assert!(
        !harmony_ids.is_empty(),
        "Harmony focus should show Harmony notes immediately"
    );
    assert_ne!(
        harmony_ids, lead_ids,
        "Harmony focus must replace Lead note model"
    );

    ui.invoke_track_select(0);
    port.window().request_redraw();
    let _ = port.window().capture().expect("lead capture");
    // 行序非契约：增量行保留（swap-remove/append）会重排，比较集合。
    let mut back_lead = note_ids(ui);
    back_lead.sort();
    let mut lead_sorted = lead_ids.clone();
    lead_sorted.sort();
    assert_eq!(
        back_lead, lead_sorted,
        "back to Lead must restore Lead note model"
    );

    ui.invoke_track_select(1);
    port.window().request_redraw();
    let _ = port.window().capture().expect("harmony again capture");
    let mut back_harmony = note_ids(ui);
    back_harmony.sort();
    let mut harmony_sorted = harmony_ids.clone();
    harmony_sorted.sort();
    assert_eq!(
        back_harmony, harmony_sorted,
        "back to Harmony must restore Harmony note model"
    );
}
