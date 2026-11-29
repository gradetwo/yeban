use slint::Model as _;
use std::rc::Rc;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::YebanProjectV1;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const WINDOW: Size = Size::new(1440, 900);
const NOW_MS: u64 = 1_760_000_000_000;

fn display_id(project: &YebanProjectV1) -> yeban_model::ids::EntityId {
    project
        .tracks
        .values()
        .find(|t| t.id != project.master_bus_track_id)
        .expect("display")
        .id
}

#[test]
fn inserting_two_devices_keeps_every_rack_card_and_refreshes_the_heartbeat_view() {
    let project = filled_project();
    let did = display_id(&project);
    let initial_project = project.clone();
    let view = ViewState::from_project(&project).expect("view");
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<rack T-FIX-1118>", "yeban-app", project, NOW_MS).expect("undo"),
    ));
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 2)
    })
    .expect("live");
    host::wire_device_rack(live.ui(), &port);
    let ui = live.ui();
    println!(
        "initial ui={} project={}",
        ui.get_device_names().row_count(),
        port.project().tracks[&did].devices.len()
    );
    ui.invoke_device_insert_reverb();
    println!(
        "after rev ui={:?} project={}",
        ui.get_device_names()
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
        port.project().tracks[&did].devices.len()
    );
    ui.invoke_device_insert_eq();
    println!(
        "after eq ui={:?} project={:?}",
        ui.get_device_names()
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
        port.project().tracks[&did]
            .devices
            .iter()
            .map(|d| d.name.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        ui.get_device_names().row_count(),
        3,
        "PolySynth + Reverb + EQ must be three cards"
    );
    // 生产心跳手里的 `view` 是装配期/上一次换工程时的副本；插入设备不会改轨道数，
    // 旧的自愈条件（只查电平长度）不会重建它。若播放跟随滚动拿这份旧投影整帧回写，
    // 两张卡就会被覆盖成 0。修复：工程有编辑时先刷新心跳视图。
    let mut heartbeat_view = ViewState::from_project(&initial_project).expect("stale view");
    assert_eq!(
        heartbeat_view.device_names(),
        vec!["Yeban PolySynth".to_owned()],
        "旧心跳副本应停在 PolySynth 一台"
    );
    let project_now = port.project();
    assert!(
        host::refresh_view_after_project_change(ui, &project_now, &mut heartbeat_view),
        "工程变化后心跳视图必须刷新"
    );
    assert_eq!(
        heartbeat_view.device_names(),
        vec![
            "Yeban PolySynth".to_owned(),
            "Reverb".to_owned(),
            "EQ".to_owned()
        ],
        "刷新后的心跳视图必须与工程 devices 一致"
    );
    host::apply_view(ui, &heartbeat_view, 1440.0, 0.0);
    assert_eq!(
        ui.get_device_names().row_count(),
        project_now.tracks[&did].devices.len(),
        "机架卡数必须与工程 devices 一致"
    );
    const MAIN: &str = include_str!("../src/main.rs");
    assert!(
        MAIN.contains("refresh_view_after_project_change"),
        "生产心跳必须在工程有编辑时调用刷新，否则旧投影仍会覆盖机架"
    );
}
