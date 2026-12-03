// T-FIX-1126：空工程首条建轨后，混音台电平提示不得把旧投影的 0 轨说成故障。
//
// 现场：空工程点「+ 添加新轨道」后，界面已有 1 条通道、工程已是 Master + MIDI 1，
// 但心跳手里的旧投影仍是 0 轨；旧逻辑会把「电平投影 0 条」当永久失配写进常驻栏。
// 本判据分三层：
// ① 纯函数 `meter_pause_notice` 三态 + 文案；
// ② 端到端活窗口：旧投影写「接入中」，刷新后撤销；
// ③ 源码接线守卫：心跳的工程编辑前置刷新必须先于 tick（T-FIX-1118 已落地）。
#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle as _;
use slint::Model as _;
use std::rc::Rc;
use yeban_app::host::{METER_SETTLING_NOTICE, MeterNotice, is_meter_notice};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_700_000_000_000;

fn assemble() -> (
    yeban_app::ui::MainWindow,
    Rc<UndoPort>,
    yeban_model::YebanProjectV1,
) {
    let project = yeban_app::host::new_project_archive().project;
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<meter-notice-1126>", "yeban-app", project.clone(), NOW_MS)
            .expect("打开撤销会话"),
    ));
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面")
    .ui()
    .clone_strong();
    (ui, port, project)
}

/// 造一份"含 1 条非主总线轨"的 ViewState（建轨后的权威投影等价物）。
fn fresh_one_track_view() -> yeban_app::bridge::ViewState {
    let mut project = yeban_app::host::new_project_archive().project;
    let ops = yeban_app::bridge::track_create_ops(&project, yeban_app::bridge::NewTrackKind::Midi)
        .expect("建轨 ops");
    for op in ops {
        if let yeban_model::Op::AddTrack { track, .. } = op {
            project.tracks.insert(track.id, track);
        }
    }
    yeban_app::bridge::ViewState::from_project(&project).unwrap()
}

// ---------- ① 纯函数三态 ----------

#[test]
fn consistent_counts_are_silent() {
    assert_eq!(
        yeban_app::host::meter_pause_notice(0, 0),
        MeterNotice::Silent
    );
    assert_eq!(
        yeban_app::host::meter_pause_notice(4, 4),
        MeterNotice::Silent
    );
    assert_eq!(
        yeban_app::host::meter_pause_notice_text(MeterNotice::Silent, 4, 4),
        None
    );
}

#[test]
fn stale_zero_projection_is_settling_not_a_false_zero() {
    assert_eq!(
        yeban_app::host::meter_pause_notice(1, 0),
        MeterNotice::Settling
    );
    let text = yeban_app::host::meter_pause_notice_text(MeterNotice::Settling, 1, 0)
        .expect("接入中必须有文案");
    assert_eq!(text, METER_SETTLING_NOTICE);
    assert!(
        !text.contains("工程 0 条轨道") && !text.contains("暂停"),
        "接入中文案不得说成零轨/暂停: {text}"
    );
}

#[test]
fn genuine_mismatch_stays_loud() {
    assert_eq!(
        yeban_app::host::meter_pause_notice(4, 3),
        MeterNotice::Mismatch
    );
    let text = yeban_app::host::meter_pause_notice_text(MeterNotice::Mismatch, 4, 3)
        .expect("真实不一致必须有文案");
    assert!(
        text.contains("混音台电平暂停"),
        "真实不一致必须响亮: {text}"
    );
    assert!(text.contains("界面 4 条通道"), "必须报真实界面计数: {text}");
    assert!(
        text.contains("电平投影 3 条") && !text.contains("工程 3 条轨道"),
        "保留 T-FIX-921 的投影口径: {text}"
    );
}

// ---------- ② 端到端：建轨后计数与提示 ----------

#[test]
fn first_midi_track_yields_master_plus_midi_and_no_false_zero_notice() {
    let (ui, port, project) = assemble();
    assert_eq!(project.tracks.len(), 1, "空工程应只有主总线");
    let stale_view = yeban_app::bridge::ViewState::from_project(&project).unwrap();
    assert_eq!(stale_view.tracks.len(), 0, "空工程旧投影非主总线轨 0");

    ui.invoke_track_add_requested();

    let after = port.try_project().expect("权威工程在场");
    assert_eq!(after.tracks.len(), 2, "建轨后工程应含 Master + MIDI 1");
    assert_eq!(
        slint::Model::row_count(&ui.get_track_names()),
        1,
        "界面非主总线轨 1 行"
    );

    // 用未刷新的旧投影泵送：不得写成暂停/零轨，必须是接入中暂态。
    let mut meters = yeban_app::meters::MeterRuntime::empty();
    let _ = yeban_app::host::pump_meters(&ui, &mut meters, &stale_view);
    let status = ui.get_module_status().to_string();
    assert!(
        !status.contains("工程 0 条轨道") && !status.contains("暂停"),
        "建轨后提示不得与真实计数矛盾: {status}"
    );
    assert!(
        status.contains("接入中"),
        "旧投影应显示接入中暂态: {status}"
    );
}

#[test]
fn notice_is_revoked_after_view_refresh() {
    let (ui, _port, project) = assemble();
    let stale_view = yeban_app::bridge::ViewState::from_project(&project).unwrap();
    ui.invoke_track_add_requested();

    let mut meters = yeban_app::meters::MeterRuntime::empty();
    let _ = yeban_app::host::pump_meters(&ui, &mut meters, &stale_view);
    assert!(
        is_meter_notice(ui.get_module_status().as_ref()),
        "第一跳应写出电平提示"
    );

    ui.set_track_names(slint::ModelRc::new(slint::VecModel::from(vec![
        slint::SharedString::from("MIDI 1"),
    ])));
    let built = fresh_one_track_view();
    assert_eq!(built.tracks.len(), 1, "刷新后投影应 1 轨");
    let result = yeban_app::host::pump_meters(&ui, &mut meters, &built);
    assert!(
        matches!(result, yeban_app::host::MeterPump::Applied(_)),
        "刷新后应恢复注入"
    );
    let status = ui.get_module_status().to_string();
    assert!(!is_meter_notice(&status), "完成后应撤销电平提示: {status}");
}

// ---------- ③ 源码接线守卫 ----------

fn source(name: &str) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(root.join("src").join(name)).expect("读源文件")
}

#[test]
fn wiring_pre_refresh_precedes_tick() {
    let text = source("main.rs");
    let refresh = text
        .find("host::refresh_view_after_project_change(")
        .expect("工程编辑前置刷新必须在");
    let tick = text
        .find("production.tick(&ui_tick, &view_tick.borrow(), mark, project.as_ref())")
        .expect("tick 调用必须在");
    assert!(refresh < tick, "先刷新(reconcile)必须早于 tick 判定");

    let host = source("host.rs");
    for needle in [
        "pub fn meter_pause_notice(rows: usize, projected: usize) -> MeterNotice",
        "MeterNotice::Settling => Some(METER_SETTLING_NOTICE.to_owned())",
        "report_notice(ui, &notice, kind == MeterNotice::Mismatch)",
        "clear_meter_pause_notice(ui);",
    ] {
        assert!(host.contains(needle), "host.rs 缺少必备接线点: {needle}");
    }
}
