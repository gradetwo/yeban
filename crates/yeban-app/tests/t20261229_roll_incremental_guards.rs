//! T-FIX-2020304: single-note edit keeps roll note model rows stable (by noteId),
//! so add/delete/move expose only changed rows instead of rebuilding 1000 notes.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ids::EntityId;
use yeban_model::ops::Op;
use yeban_model::project::ClipContent;
use yeban_model::{MidiNote, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn dense_project() -> YebanProjectV1 {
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
                        start_tick: i * 60,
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

struct H {
    port: LivePort<yeban_app::ui::MainWindow>,
    undo: Rc<UndoPort>,
    _prod: Rc<RefCell<ProductionLoop>>,
}

fn setup() -> H {
    let project = dense_project();
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("port");
    port.ui().set_show_lower_dock(true);
    port.ui().set_lower_dock_height(520.0);
    port.ui().invoke_apply_dock_tab("pianoroll".into());
    let prod = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("prod"),
    ));
    let session = UndoSession::open("roll-guards", "ui-test", project.clone(), 1).expect("session");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_roll_edit(port.ui(), &undo);
    port.window().request_redraw();
    let _ = port.window().capture().expect("warm");
    let _ = port.refresh_tree(None).expect("tree");
    H {
        port,
        undo,
        _prod: prod,
    }
}

fn snapshot(ui: &yeban_app::ui::MainWindow) -> (Vec<String>, Vec<f32>, Vec<String>) {
    let ids = ui.get_note_ulids().iter().map(|s| s.to_string()).collect();
    let pos = ui.get_note_positions().iter().collect();
    let labels = ui.get_note_labels().iter().map(|s| s.to_string()).collect();
    (ids, pos, labels)
}

fn apply(port: &LivePort<yeban_app::ui::MainWindow>, undo: &UndoPort) {
    let tpp = port.ui().get_roll_ticks_per_pixel().max(1) as u64;
    let view = ViewState::from_project_with_zoom(&undo.project(), tpp).expect("view");
    host::apply_scroll_view(port.ui(), &view, 1600.0, port.ui().get_roll_scroll_x());
}

#[test]
fn single_note_add_delete_move_keep_row_indices_stable() {
    let H {
        port,
        undo,
        _prod: _,
    } = setup();
    let ui = port.ui();
    apply(&port, &undo);
    let (ids0, pos0, _labels0) = snapshot(ui);
    assert!(
        ids0.len() > 100,
        "dense roll must draw many notes, got {}",
        ids0.len()
    );
    let (track_id, clip_id, placement_start, clip_id_note) = {
        let p = undo.project();
        let mut found = None;
        for (track_id, track) in &p.tracks {
            for placement in track.clips.values() {
                if let Some(entry) = p.clip_pool.get(&placement.clip_id)
                    && entry.content.notes().is_some_and(|n| !n.is_empty())
                {
                    found = Some((
                        *track_id,
                        placement.clip_id,
                        placement.start_tick,
                        placement.clip_id,
                    ));
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        found.expect("midi clip")
    };
    let _ = clip_id_note;
    // 1) move existing middle row: same row index, only that row's payload changes.
    let mid = ids0.len() / 2;
    let mid_id = ids0[mid].clone();
    let op = host::move_note_op_for(&undo.project(), &mid_id, 60, 1).expect("move op");
    let t = Instant::now();
    undo.commit_ops(yeban_model::project::now_unix_ms(), "probe move", vec![op])
        .expect("commit");
    let commit_us = t.elapsed().as_micros();
    apply(&port, &undo);
    let (ids1, pos1, labels1) = snapshot(ui);
    assert_eq!(ids1, ids0, "move must keep note order/indices");
    assert_eq!(pos0.len(), pos1.len());
    let changed_pos: Vec<usize> = pos0
        .iter()
        .zip(pos1.iter())
        .enumerate()
        .filter(|(_, (a, b))| **a != **b)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        changed_pos,
        vec![mid],
        "move must only alter moved row position"
    );

    // 2) add new note: existing rows keep exact indices/positions/labels; new row appended.
    let new_id = EntityId::new();
    let new_note = MidiNote {
        id: new_id,
        start_tick: placement_start + 30_000,
        duration_ticks: 240,
        pitch: 60,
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
    };
    let add = Op::AddNote {
        track_id,
        clip_id,
        note: new_note,
    };
    let t = Instant::now();
    undo.commit_ops(yeban_model::project::now_unix_ms(), "probe add", vec![add])
        .expect("add commit");
    let add_us = t.elapsed().as_micros();
    apply(&port, &undo);
    let (ids2, pos2, labels2) = snapshot(ui);
    assert_eq!(ids2.len(), ids0.len() + 1);
    assert_eq!(
        &ids2[..ids1.len()],
        &ids1[..],
        "add must not shift existing rows"
    );
    assert_eq!(
        &pos2[..pos1.len()],
        &pos1[..],
        "add must not dirty existing row positions"
    );
    for (i, (a, b)) in labels2[..labels1.len()]
        .iter()
        .zip(labels1.iter())
        .enumerate()
    {
        assert_eq!(
            a, b,
            "add must not rebuild existing row label at row {i} id={}",
            ids1[i]
        );
    }
    assert_eq!(
        ids2.last().map(String::as_str),
        Some(new_id.to_string().as_str()),
        "new note appended at tail"
    );

    // 3) delete a middle note: rows before hole unchanged; last row swap-fills hole; count -1.
    let del_row = 10.min(ids2.len() / 3);
    let del_id = ids2[del_row].clone();
    let previous = {
        let p = undo.project();
        let nid = del_id.parse::<EntityId>().expect("ulid");
        p.clip_pool
            .values()
            .find_map(|e| e.content.notes().and_then(|ns| ns.get(&nid)).cloned())
            .expect("note")
    };
    let del = Op::DeleteNote {
        track_id,
        clip_id,
        note_id: previous.id,
        previous_note: previous,
    };
    let t = Instant::now();
    undo.commit_ops(
        yeban_model::project::now_unix_ms(),
        "probe delete",
        vec![del],
    )
    .expect("del commit");
    let del_us = t.elapsed().as_micros();
    apply(&port, &undo);
    let (ids3, _pos3, labels3) = snapshot(ui);
    assert_eq!(ids3.len(), ids2.len() - 1);
    assert!(!ids3.contains(&del_id), "deleted note gone");
    for i in 0..del_row {
        assert_eq!(ids3[i], ids2[i], "delete must not shift rows before hole");
        assert_eq!(
            labels3[i], labels2[i],
            "delete must not rebuild labels before hole"
        );
    }
    let last_old = ids2.last().expect("last");
    assert_eq!(
        ids3[del_row], *last_old,
        "delete swap-fills hole with previous tail row"
    );
    // remaining rows between hole+1 and new end unchanged relative order
    for i in del_row + 1..ids3.len() {
        assert_eq!(ids3[i], ids2[i], "delete must not shift middle rows");
    }
    println!(
        "commit_us move={commit_us} add={add_us} delete={del_us} rows={}->{}",
        ids0.len(),
        ids3.len()
    );
}
