//! T-FIX-2020936 / ISS-MYB7RB4I-8A0799：同 tick 两条 placement cue 的标尺标牌
//! 不得互相覆盖：每条占独立行、可辨识，且能分别点击命中各自 cue；不同 tick
//! 的标记仍保持单行既有布局。
//!
//! 真 LivePort 窗口 + 真 Aether 接线（marker-list 来自生产投影）。

use std::cell::RefCell;
use std::rc::Rc;

use slint::LogicalPosition;
use slint::Model as _;
use slint::platform::PointerEventButton;
use yeban_app::bridge::ViewState;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, PlacementCue, PlaybackMarker};
use yeban_ui_test_port::Permission;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::render::{LivePort, write_artifact};

type Port = LivePort<yeban_app::ui::MainWindow>;

struct Fixture {
    port: Port,
    cue_chip_ids: [String; 2],
    cue_jump_ids: [String; 2],
    marker_chip_id: String,
    jumped: Rc<RefCell<Option<String>>>,
}

fn boot_fixture() -> Fixture {
    let mut project = filled_project();
    project.markers.clear();
    project.placement_cues.clear();
    let mut cue_placements = Vec::new();
    for track in project.tracks.values_mut() {
        if let Some((placement_id, placement)) = track.clips.iter_mut().next() {
            placement.start_tick = 240;
            cue_placements.push(*placement_id);
            if cue_placements.len() == 2 {
                break;
            }
        }
    }
    assert_eq!(cue_placements.len(), 2, "fixture must have two placements");
    project.placement_cues.insert(
        cue_placements[0],
        PlacementCue {
            number: "C-01".to_owned(),
            name: "Intro".to_owned(),
            ..Default::default()
        },
    );
    project.placement_cues.insert(
        cue_placements[1],
        PlacementCue {
            number: "C-02".to_owned(),
            name: "Verse".to_owned(),
            ..Default::default()
        },
    );
    let marker_id = EntityId::new();
    project.markers.push(PlaybackMarker {
        id: marker_id,
        tick: 2_880,
        label: "Marker 1".to_owned(),
    });

    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("main window");
    host::set_current_language(yeban_app::cli::Language::ZhCn);
    host::apply_view(port.ui(), &view, 1600.0, 0.0);
    port.ui().set_show_lower_dock(false);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("t2020936", "ui-test", project.clone(), 1).expect("undo"),
    ));
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(&project).expect("live view"),
    ));
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    host::wire_aether_actions(
        port.ui(),
        undo,
        engine,
        live_view,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    let jumped = Rc::new(RefCell::new(None));
    let jumped_for_cb = Rc::clone(&jumped);
    port.ui().on_marker_jump_to(move |id| {
        *jumped_for_cb.borrow_mut() = Some(id.to_string());
    });
    port.ui().invoke_focus_shortcut_layer();
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("initial tree");

    let marker_list = port.ui().get_marker_list();
    let list_ids: Vec<String> = marker_list.iter().map(|item| item.id.to_string()).collect();
    let idx_of = |needle: &str| {
        list_ids
            .iter()
            .position(|id| id.ends_with(needle))
            .unwrap_or_else(|| panic!("marker list missing {needle}: {list_ids:?}"))
    };
    let cue0_alias = cue_placements[0].to_canonical_string();
    let cue1_alias = cue_placements[1].to_canonical_string();
    let marker_alias = marker_id.to_canonical_string();
    let cue0_idx = idx_of(&cue0_alias);
    let cue1_idx = idx_of(&cue1_alias);
    let cue_chip_ids = [
        format!("marker-chip-{cue0_idx}"),
        format!("marker-chip-{cue1_idx}"),
    ];
    let cue_jump_ids = [list_ids[cue0_idx].clone(), list_ids[cue1_idx].clone()];
    let marker_chip_id = format!("marker-chip-{}", idx_of(&marker_alias));
    Fixture {
        port,
        cue_chip_ids,
        cue_jump_ids,
        marker_chip_id,
        jumped,
    }
}

fn node_bounds(f: &mut Fixture, id: &str) -> yeban_ui_test_port::Rect {
    let tree = f.port.refresh_tree(None).expect("tree");
    tree.find_by_id(id)
        .unwrap_or_else(|| panic!("missing accessible node {id}"))
        .bounds
        .unwrap_or_else(|| panic!("node {id} has no bounds"))
}

fn click_node(f: &mut Fixture, id: &str) {
    let b = node_bounds(f, id);
    let pos = LogicalPosition::new(
        b.x as f32 + b.width as f32 / 2.0,
        b.y as f32 + b.height as f32 / 2.0,
    );
    f.port.window().pointer_down(pos, PointerEventButton::Left);
    f.port.window().pointer_up(pos, PointerEventButton::Left);
    f.port.window().request_redraw();
    let _ = f.port.refresh_tree(None).expect("tree after click");
}

#[test]
fn same_tick_cues_occupy_distinct_clickable_rows_and_other_ticks_keep_layout() {
    let mut f = boot_fixture();
    let cue0 = f.cue_chip_ids[0].clone();
    let cue1 = f.cue_chip_ids[1].clone();
    let cue0_jump = f.cue_jump_ids[0].clone();
    let cue1_jump = f.cue_jump_ids[1].clone();
    let marker_id = f.marker_chip_id.clone();
    let b1 = node_bounds(&mut f, &cue0);
    let b2 = node_bounds(&mut f, &cue1);
    let bm = node_bounds(&mut f, &marker_id);

    for (name, b) in [("C-01", b1), ("C-02", b2), ("Marker 1", bm)] {
        assert!(
            b.width > 0 && b.height > 0,
            "{name} must be rendered with non-zero size: {b:?}"
        );
        assert!(
            b.x >= 0 && b.y >= 0 && b.x + b.width as i32 <= 1600 && b.y + b.height as i32 <= 1000,
            "{name} must be fully inside 1600x1000 window: {b:?}"
        );
    }
    assert_eq!(
        b1.x, b2.x,
        "same-tick cue chips share the same tick x: {b1:?} vs {b2:?}"
    );
    assert!(
        b2.y >= b1.y + b1.height as i32 || b1.y >= b2.y + b2.height as i32,
        "same-tick cue chips must not overlap pixel boxes: C-01={b1:?} C-02={b2:?}"
    );
    assert!(
        bm.x > b1.x + 1,
        "different-tick marker stays at its own x: marker={bm:?} cue={b1:?}"
    );
    assert_eq!(
        (bm.y, bm.height),
        (b1.y, b1.height),
        "unique-tick marker keeps the original single-row chip geometry: marker={bm:?} cue={b1:?}"
    );

    f.jumped.borrow_mut().take();
    click_node(&mut f, &cue0);
    assert_eq!(
        f.jumped.borrow().as_deref(),
        Some(cue0_jump.as_str()),
        "clicking C-01 must jump to C-01's marker-list id"
    );
    let b2_after = node_bounds(&mut f, &cue1);
    f.jumped.borrow_mut().take();
    click_node(&mut f, &cue1);
    assert_eq!(
        f.jumped.borrow().as_deref(),
        Some(cue1_jump.as_str()),
        "clicking C-02 must jump to C-02's marker-list id"
    );
    assert_eq!(b2_after.y, b2.y, "clicking C-01 must not move C-02's row");

    let shot = f.port.window().capture().expect("capture cue layout");
    let shot_path = write_artifact("t20270102_tfix_2020936_cue_overlap", &shot)
        .expect("write cue overlap screenshot");
    println!("screenshot={}", shot_path.display());
}
