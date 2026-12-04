//! T-FIX-2004953 · ARCH-OPS-001 / UI-TEST-001. The live device rack must send
//! to the displayed return, with one reversible edit per successful creation.

use slint::platform::PointerEventButton;
use slint::{LogicalPosition, platform::Key};
use std::rc::Rc;
use yeban_app::bridge::{
    SEND_CREATE_DUPLICATE_REASON, SEND_CREATE_INVALID_AUX_REASON, SEND_CREATE_NO_AUX_REASON,
    ViewState,
};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::{
    EntityId, Op, RoutingKind, TrackKind, YebanProjectV1,
    project::{RoutingEdge, TrackV3},
    samples,
};
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Size, UiTestPort as _};

const NOW_MS: u64 = 1_760_000_000_000;
const PICKER: &str = "send-destination-picker";
const CREATE: &str = "send-create-button";

fn add_track(project: &mut YebanProjectV1, serial: u8, name: &str, kind: TrackKind) -> EntityId {
    let id = format!("{serial:026}")
        .parse()
        .expect("stable fixture track id");
    project.tracks.insert(
        id,
        TrackV3 {
            id,
            name: name.to_owned(),
            kind,
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes.push(id);
    project.routing_graph.nodes.sort_unstable();
    id
}

fn rack(project: &YebanProjectV1) -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<send-destination>", "yeban-app", project.clone(), NOW_MS)
            .expect("an active project"),
    ));
    let view = ViewState::from_project(project).expect("initial projection");
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 2)
    })
    .expect("live rack at 1440×900");
    host::apply_language(live.ui(), yeban_app::cli::Language::ZhCn);
    host::wire_send_strip(live.ui(), &port);
    (live, port)
}

fn click(live: &mut LivePort<MainWindow>, id: &str) {
    live.window().capture().expect("lay out the live rack");
    let bounds = live
        .refresh_tree(None)
        .expect("inspect the rack")
        .find_by_id(id)
        .unwrap_or_else(|| panic!("missing control {id}"))
        .bounds
        .expect("control has on-screen bounds");
    let center = LogicalPosition::new(
        bounds.x as f32 + bounds.width as f32 / 2.0,
        bounds.y as f32 + bounds.height as f32 / 2.0,
    );
    live.window().pointer_move(center);
    live.window().pointer_down(center, PointerEventButton::Left);
    live.window().pointer_up(center, PointerEventButton::Left);
}

fn destinations(port: &UndoPort, source: EntityId) -> Vec<EntityId> {
    let mut ids: Vec<_> = port
        .project()
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.kind == RoutingKind::SendToAux && edge.source_node == source)
        .map(|edge| edge.destination_node)
        .collect();
    ids.sort_unstable();
    ids
}

fn assert_picker(live: &mut LivePort<MainWindow>, expected: &str, frame: &str) {
    let image = live.window().capture().expect("render the live rack");
    let tree = live.refresh_tree(None).expect("inspect the live rack");
    let picker = tree
        .find_by_id(PICKER)
        .expect("live send destination picker");
    assert_eq!(picker.label, format!("发送目的地: {expected}"));
    let picker = picker.bounds.expect("picker has a layout");
    let create = tree
        .find_by_id(CREATE)
        .expect("new send button")
        .bounds
        .expect("button has a layout");
    let strip = tree
        .find_by_id("send-strip")
        .expect("send panel")
        .bounds
        .expect("panel has a layout");
    assert!(picker.width > 0 && picker.height > 0);
    assert_eq!(picker.y, create.y);
    assert!(
        picker.x >= create.x + create.width as i32,
        "controls overlap"
    );
    assert!(picker.x + picker.width as i32 <= strip.x + strip.width as i32);
    assert!(picker.y + picker.height as i32 <= strip.y + strip.height as i32);
    if let Some(dir) = std::env::var_os("YEBAN_SEND_PICKER_EVIDENCE") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::write(dir.join(format!("{frame}.json")), tree.dump_json())
            .expect("save control tree");
        let png = yeban_ui_test_port::png::encode_rgb8_limited(&image, 8 * 1024 * 1024)
            .expect("encode screenshot");
        std::fs::write(dir.join(format!("{frame}.png")), png).expect("save screenshot");
    }
}

#[test]
fn live_picker_builds_the_selected_send_and_checks_duplicates_per_destination() {
    let mut project = samples::default_project();
    let source = add_track(&mut project, 1, "Source", TrackKind::Audio);
    let room = add_track(&mut project, 2, "Room", TrackKind::AuxReturn);
    let hall = add_track(&mut project, 3, "Hall", TrackKind::AuxReturn);
    let (mut live, port) = rack(&project);
    let initial_commits = port.display().commit_count;
    assert_picker(&mut live, "Room", "send-room-default");

    click(&mut live, PICKER);
    assert_picker(&mut live, "Hall", "send-hall-selected");
    assert_eq!(port.display().commit_count, initial_commits);
    live.window().key_press(Key::Return);
    live.window().key_release(Key::Return);
    assert_picker(&mut live, "Room", "send-room-keyboard");
    yeban_ui_test_port::inspect::find_by_accessible_id(live.ui(), PICKER)
        .expect("picker supports accessible activation")
        .invoke_accessible_default_action();
    assert_picker(&mut live, "Hall", "send-hall-accessibility");

    click(&mut live, CREATE);
    assert_eq!(destinations(&port, source), [hall]);
    assert_eq!(port.display().commit_count, initial_commits + 1);
    assert!(!live.ui().get_send_create_available());
    assert_eq!(
        live.ui().get_send_create_reason(),
        SEND_CREATE_DUPLICATE_REASON
    );
    live.ui().invoke_send_create();
    assert!(
        live.ui()
            .get_toast_message()
            .contains(SEND_CREATE_DUPLICATE_REASON)
    );
    assert_eq!(port.display().commit_count, initial_commits + 1);

    click(&mut live, PICKER);
    assert!(live.ui().get_send_create_available());
    click(&mut live, CREATE);
    assert_eq!(destinations(&port, source), [room, hall]);
    assert_eq!(port.display().commit_count, initial_commits + 2);
}

#[test]
fn removal_of_the_selected_return_refuses_instead_of_redirecting_the_send() {
    let mut project = samples::default_project();
    let source = add_track(&mut project, 1, "Source", TrackKind::Audio);
    let room = add_track(&mut project, 2, "Room", TrackKind::AuxReturn);
    let hall = add_track(&mut project, 3, "Hall", TrackKind::AuxReturn);
    let (mut live, port) = rack(&project);
    click(&mut live, PICKER);
    port.commit_ops(
        NOW_MS + 1,
        "remove selected return",
        vec![Op::RemoveTrack {
            track_id: hall,
            previous_track: project.tracks[&hall].clone(),
            previous_index: None,
            previous_routing_node: false,
            previous_routing_edges: Vec::new(),
        }],
    )
    .expect("remove the selected return before the live picker reprojects");

    let before = port.display().commit_count;
    live.ui().invoke_send_create();
    assert_eq!(port.display().commit_count, before);
    assert!(destinations(&port, source).is_empty());
    assert!(
        live.ui()
            .get_toast_message()
            .contains(SEND_CREATE_INVALID_AUX_REASON)
    );

    click(&mut live, PICKER);
    assert!(live.ui().get_send_create_available());
    click(&mut live, CREATE);
    assert_eq!(destinations(&port, source), [room]);
}

#[test]
fn no_return_keeps_atomic_creation_and_explicit_unknown_ids_are_rejected() {
    let mut project = samples::default_project();
    let source = add_track(&mut project, 1, "Source", TrackKind::Audio);
    let (mut live, port) = rack(&project);
    assert_eq!(
        live.ui().get_send_create_reason(),
        SEND_CREATE_NO_AUX_REASON
    );
    assert!(live.ui().get_send_create_onestep());
    let before = port.display().commit_count;
    live.ui().set_send_aux_selected_id("not-a-track-id".into());
    live.ui().invoke_send_create();
    assert!(
        live.ui()
            .get_toast_message()
            .contains(SEND_CREATE_INVALID_AUX_REASON)
    );
    assert_eq!(port.display().commit_count, before);
    assert!(destinations(&port, source).is_empty());

    click(&mut live, CREATE);
    assert_eq!(port.display().commit_count, before + 1);
    let after = port.project();
    let only_return = after
        .tracks
        .values()
        .find(|track| track.kind == TrackKind::AuxReturn)
        .expect("one-step creation adds a return");
    assert_eq!(destinations(&port, source), [only_return.id]);
}

#[test]
fn single_return_keeps_the_default_destination() {
    let mut project = samples::default_project();
    let source = add_track(&mut project, 1, "Source", TrackKind::Audio);
    let room = add_track(&mut project, 2, "Room", TrackKind::AuxReturn);
    let (mut live, port) = rack(&project);
    click(&mut live, CREATE);
    assert_eq!(destinations(&port, source), [room]);
}

#[test]
fn candidates_follow_identity_with_duplicate_names_and_ignore_non_aux_tracks() {
    let mut project = samples::default_project();
    let source = add_track(&mut project, 1, "Return", TrackKind::Audio);
    let a = add_track(&mut project, 3, "Return", TrackKind::AuxReturn);
    let b = add_track(&mut project, 2, "Return", TrackKind::AuxReturn);

    let expected = [b, a].map(|id| (id, "Return".to_owned()));
    assert_eq!(yeban_app::bridge::send_aux_candidates(&project), expected);
    let source = &project.tracks[&source];
    let second = a.to_canonical_string();
    let plan = yeban_app::bridge::send_create_ops_for(&project, source, &second)
        .expect("return identity selects the second same-name track");
    assert!(plan.iter().any(|op| matches!(
        op,
        Op::ConnectRouting { edge } if edge.source_node == source.id
            && edge.destination_node == a && edge.kind == RoutingKind::SendToAux
    )));
    assert_eq!(
        yeban_app::bridge::send_create_ops_for(&project, source, &source.id.to_canonical_string())
            .expect_err("non-AUX track must be refused"),
        SEND_CREATE_INVALID_AUX_REASON
    );
}

#[test]
fn all_returns_can_be_reached_when_existing_sends_fill_the_rack() {
    let mut project = samples::default_project();
    let source = add_track(&mut project, 1, "Source", TrackKind::Audio);
    for serial in 2..=7 {
        let destination = add_track(
            &mut project,
            serial,
            &format!("Return {serial}"),
            TrackKind::AuxReturn,
        );
        let id = EntityId::new();
        project.routing_graph.edges.insert(
            id,
            RoutingEdge {
                id,
                source_node: source,
                destination_node: destination,
                kind: RoutingKind::SendToAux,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    let last = add_track(&mut project, 8, "Last return", TrackKind::AuxReturn);
    let (mut live, port) = rack(&project);

    live.window().capture().expect("lay out the send panel");
    let strip = live
        .refresh_tree(None)
        .expect("inspect the rack")
        .find_by_id("send-strip")
        .expect("send panel")
        .bounds
        .expect("send panel bounds");
    live.dispatch_wheel(
        f64::from(strip.x) + 24.0,
        f64::from(strip.y) + 90.0,
        0.0,
        -480.0,
    )
    .expect("scroll within the send panel");

    for _ in 2..=7 {
        assert!(!live.ui().get_send_create_available());
        click(&mut live, PICKER);
    }
    assert_picker(&mut live, "Last return", "send-last-after-scroll");
    assert!(live.ui().get_send_create_available());
    let before = port.display().commit_count;
    click(&mut live, CREATE);
    assert_eq!(port.display().commit_count, before + 1);
    assert!(destinations(&port, source).contains(&last));
}
