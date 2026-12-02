//! T-FIX-2004693（返工重做 T-ISS-MWX608NH-3F1C15-MWX6094W-c5da；原交付
//! T-ISS-MWX608NH-gesture-rejection-visible-20261126-r4，pangzi-doubao-001）：
//! 手势按身份寻址的拒绝（过期边、异轨边、无展示轨、重复发送）此前只写 `eprintln!`，
//! 双击启动的用户点完什么都没发生、也读不到原因。本单把这批拒绝改走
//! `host::report_rejected_with_reason`：同一份 [`report_notice`] 出口
//! （提示条 ＋ 模块回执），只是把模型给的原样原因逐字带上；只换**可见性**，
//! 不改可用性判定与投影。
//!
//! ## 要证的句子
//!
//! | 判据 | 断言 |
//! | :--- | :--- |
//! | ① 过期边删除 | 删一条已被删掉的路由边 ⇒ 提示条亮起、含动作与原因、error 样式、零提交 |
//! | ② 非展示轨边删除 | 删一条不是展示轨发送的边 ⇒ 同上 |
//! | ③ 无展示轨建片段 | 工程里没有任何可显示的音轨时点建片段 ⇒ 同上 |
//! | ④ 重复建发送 | 展示轨到 AuxReturn 的发送已存在时再点新建发送 ⇒ 同上 |
//!
//! ## ④ 的改钉（T-FIX-2004158 改形）
//!
//! 原判据 ④ 钉的是"没有 AuxReturn"（`send_create_availability_on` 不可用）。
//! 尖端行为已改形：`send_create_ops` 在没有 AuxReturn 时在同一批 Op 里先建一条
//! （`fix(mixer): create AuxReturn track with new send in one step`），不再拒绝。
//! 现存的 `send_create_ops` Err 出口是重复发送（`SEND_CREATE_DUPLICATE_REASON`），
//! 本判据改钉这一处 —— 同一个意图（新建发送的模型拒绝必须看得见），同一个出口。
//! 判据名随之改钉为 `a_duplicate_send_create_is_visibly_rejected`。
//!
//! ## 反向腿（红对照）
//!
//! 把 `report_rejected_with_reason` 的可见承载改回 `eprintln!`（只留 stderr，
//! 不写提示条）⇒ ①②③④ 全红（提示条不亮）；改回来 ⇒ 全绿。
//! 三条「没有活跃工程」分支与本文件四条判据**同一处改动覆盖**，不各写一套：
//! 它们走的 `report_rejected_with_reason(&ui, …)` 与判据断言的是同一条出口。

#![allow(unused)]
use std::rc::Rc;

use slint::ComponentHandle as _;
use yeban_app::bridge::{self, ViewState};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ids::EntityId;
use yeban_model::project::{RoutingEdge, RoutingKind, TrackKind, YebanProjectV1};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

/// 一次提交用的时间戳（与其余界面判据同一个值，⛔ 不引入时钟依赖）。
const NOW_MS: u64 = 1_760_000_000_000;

/// 一条接了片段按钮与发送条的 Tab 3 活窗口（生产同一个 `wire_*`）。
fn live_window(project: &YebanProjectV1, tag: &str) -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let view = ViewState::from_project(project).expect("投影");
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            format!("<判据 {tag}>"),
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开撤销会话"),
    ));
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    host::wire_clip_create(live.ui(), &port);
    host::wire_send_strip(live.ui(), &port);
    (live, port)
}

fn assert_rejected_with(
    ui: &MainWindow,
    action: &str,
    reason: &str,
    commits_before: usize,
    port: &UndoPort,
) {
    let toast = ui.get_toast_message();
    assert!(
        toast.contains(&format!("{action}没有生效")),
        "拒绝必须落在提示条上，实测 {toast:?}"
    );
    assert!(
        toast.contains(reason),
        "提示条必须逐字带上原因 {reason:?}，实测 {toast:?}"
    );
    assert!(ui.get_toast_is_error(), "拒绝提示必须带错误样式");
    assert!(ui.get_show_floating_toast(), "拒绝提示必须点亮提示条");
    assert_eq!(
        port.display().commit_count,
        commits_before,
        "拒绝必须零提交"
    );
}

/// 判据 ①：删一条**已经不存在**的路由边（过期行）⇒ 可见、带原因、零提交。
#[test]
fn a_stale_send_edge_delete_is_visibly_rejected() {
    let project = filled_project();
    let (live, port) = live_window(&project, "过期发送边");
    let ui = live.ui();
    let before = port.display().commit_count;

    ui.invoke_send_remove(EntityId::new().to_canonical_string().into());

    assert_rejected_with(ui, "删除发送", "那条路由边已经不存在", before, &port);
}

/// 判据 ②：边存在但**不是展示轨的发送边** ⇒ 可见、带原因、零提交。
#[test]
fn a_send_remove_of_a_foreign_edge_is_visibly_rejected() {
    let mut project = filled_project();
    let edge_id = EntityId::new();
    let source = project.master_bus_track_id;
    let destination = source;
    project.routing_graph.edges.insert(
        edge_id,
        RoutingEdge {
            id: edge_id,
            source_node: source,
            destination_node: destination,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    let (live, port) = live_window(&project, "非发送边");
    let ui = live.ui();
    let before = port.display().commit_count;

    ui.invoke_send_remove(edge_id.to_canonical_string().into());

    assert_rejected_with(ui, "删除发送", "不是展示轨的发送边", before, &port);
}

/// 判据 ③：工程里**没有可显示的音轨**（只剩主总线）⇒ 建片段可见、带原因、零提交。
#[test]
fn a_clip_create_without_display_track_is_visibly_rejected() {
    let mut project = filled_project();
    let master = project.master_bus_track_id;
    project.tracks.retain(|id, _| *id == master);
    // 期望原因从**被测同一函数**取，⛔ 不手抄第二份文案。
    let expected = match bridge::clip_create_ops_on(&project, None) {
        Ok(_) => panic!("没有展示轨时不可能构造出建片段 Op"),
        Err(reason) => reason,
    };
    let (live, port) = live_window(&project, "无展示轨");
    let ui = live.ui();
    let before = port.display().commit_count;

    ui.invoke_clip_create();

    assert_rejected_with(ui, "新建片段", expected, before, &port);
}

/// 判据 ④：展示轨到 AuxReturn 的发送**已存在** ⇒ 再点新建发送被拒绝 ⇒
/// 可见、带原因、零提交。
///
/// 原判据钉的是"没有 AuxReturn"；尖端 `send_create_ops` 在无 AuxReturn 时
/// 同批先建轨，不再拒绝（T-FIX-2004158）。改钉现存的重复发送 Err 出口，
/// 期望原因仍从**被测同一份口径**取（`#160`：可用性与投影同一份），⛔ 不手抄文案。
#[test]
fn a_duplicate_send_create_is_visibly_rejected() {
    let mut project = filled_project();
    let track_id = bridge::display_track(&project, None).expect("展示轨").id;
    let aux_id = bridge::send_aux_target(&project).expect("辅助返回轨").id;
    let edge_id = EntityId::new();
    project.routing_graph.edges.insert(
        edge_id,
        RoutingEdge {
            id: edge_id,
            source_node: track_id,
            destination_node: aux_id,
            kind: RoutingKind::SendToAux,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    let track = bridge::display_track(&project, None);
    let (available, reason) = bridge::send_create_availability_on(&project, track);
    assert!(!available, "已有重复发送时新建发送必须不可用");
    let (live, port) = live_window(&project, "重复发送");
    let ui = live.ui();
    let before = port.display().commit_count;

    ui.invoke_send_create();

    assert_rejected_with(ui, "新建发送", &reason, before, &port);
}
