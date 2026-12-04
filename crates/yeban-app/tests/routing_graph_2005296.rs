//! T-FIX-2005296 · 路由图 GUI 可视编辑面。
//!
//! 判据：
//! ① 投影按名列出节点与连线（标签里没有任何身份文本）；
//! ② 改线后引擎路由生效（`RoutingPlan::compile` 的 `routes()` 跟着变）；
//! ③ 非法连线被拒绝且状态行写明原因（重复 / 类型不对走活窗口；成环走 planner
//!    预演 —— 界面的类型规则本来就不让环建出来，模型是最后一道防线）。
//! ④ 红对照：干净基线编不过（见 REPORT；`route_*` / `routing-*` 属性不存在）。

use std::collections::BTreeMap;
use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::{ROUTE_DUPLICATE_REASON, ViewState, route_connect_ops, route_rewire_ops};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_engine::routing::RoutingPlan;
use yeban_engine::snapshot::TrackParams;
use yeban_model::EntityId;
use yeban_model::project::{
    RoutingEdge, RoutingGraph, RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

/// 一次提交用的时间戳（与其余界面判据同一个值，⛔ 不引入时钟依赖）。
const NOW_MS: u64 = 1_760_000_000_000;

fn track_id(serial: u8) -> EntityId {
    format!("{serial:026}")
        .parse()
        .expect("stable fixture track id")
}

fn edge_id(serial: u8) -> EntityId {
    format!("{serial:026}")
        .parse()
        .expect("stable fixture edge id")
}

fn track(serial: u8, name: &str, kind: TrackKind) -> (EntityId, TrackV3) {
    let id = track_id(serial);
    (
        id,
        TrackV3 {
            id,
            name: name.to_owned(),
            kind,
            ..TrackV3::default()
        },
    )
}

fn edge(
    serial: u8,
    source: EntityId,
    dest: EntityId,
    kind: RoutingKind,
    gain_db: Option<f32>,
) -> RoutingEdge {
    RoutingEdge {
        id: edge_id(serial),
        source_node: source,
        destination_node: dest,
        kind,
        gain_db,
        source_lane: None,
        dest_lane: None,
    }
}

/// 四条轨 + 主总线（无边）：两个夹具的公共底座。
fn base_project() -> (YebanProjectV1, EntityId, EntityId, EntityId, EntityId) {
    let (lead, lead_track) = track(1, "Lead", TrackKind::Midi);
    let (bass, bass_track) = track(2, "Bass", TrackKind::Midi);
    let (aux, aux_track) = track(3, "Aux Reverb", TrackKind::AuxReturn);
    let (master, master_track) = track(4, "Master", TrackKind::Master);
    let mut nodes = vec![lead, bass, aux, master];
    nodes.sort_unstable();
    let tracks: BTreeMap<EntityId, TrackV3> = [
        (lead, lead_track),
        (bass, bass_track),
        (aux, aux_track),
        (master, master_track),
    ]
    .into_iter()
    .collect();
    let project = YebanProjectV1 {
        master_bus_track_id: master,
        tracks,
        routing_graph: RoutingGraph {
            nodes,
            edges: BTreeMap::new(),
        },
        ..Default::default()
    };
    (project, lead, bass, aux, master)
}

/// 夹具：Lead → Master（输出）、Bass → Aux Reverb（输出）、Lead → Aux Reverb（发送 −6 dB）。
///
/// 身份用固定序号（与 `send_destination_picker.rs` 的 `add_track` 同口径），
/// 标签断言逐字钉住，不依赖 ULID 的随机值。
fn fixture_project() -> (YebanProjectV1, EntityId, EntityId, EntityId, EntityId) {
    let (mut project, lead, bass, aux, master) = base_project();
    for e in [
        edge(11, lead, master, RoutingKind::TrackToBus, None),
        edge(12, bass, aux, RoutingKind::TrackToBus, None),
        edge(13, lead, aux, RoutingKind::SendToAux, Some(-6.0)),
    ] {
        project.routing_graph.edges.insert(e.id, e);
    }
    project.validate().expect("夹具工程必须合法");
    (project, lead, bass, aux, master)
}

/// 成环判据的夹具：与 `fixture_project` 同样的四条轨，但边是 Lead → Master、
/// Bass → Aux、Aux → Lead（输出）。Aux → Lead 是模型合法、界面不会建的边；
/// 夹具本身无环（`validate()` 通过），从 Lead 再向 Aux 连输出边才会成环。
/// 注意：发送边也搬运音频、参与判环（只有 Sidechain 除外）—— 所以这个夹具里
/// 不能有任何 Lead → Aux 边（连发送都不行），否则夹具本身在 `validate()` 就成环。
fn cycle_base_project() -> (YebanProjectV1, EntityId, EntityId, EntityId, EntityId) {
    let (mut project, lead, bass, aux, master) = base_project();
    for e in [
        edge(11, lead, master, RoutingKind::TrackToBus, None),
        edge(12, bass, aux, RoutingKind::TrackToBus, None),
        edge(14, aux, lead, RoutingKind::TrackToBus, None),
    ] {
        project.routing_graph.edges.insert(e.id, e);
    }
    project.validate().expect("成环前的夹具必须合法");
    (project, lead, bass, aux, master)
}

/// 带撤销端口的路由图活窗口（控制台 Tab 4 = 路由图）：接线走**生产同一个**
/// `host::wire_routing_graph`。
fn graph_window(project: &YebanProjectV1) -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<routing-graph-2005296>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开撤销会话"),
    ));
    let view = ViewState::from_project(project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 4)
    })
    .expect("路由图活窗口");
    host::wire_routing_graph(live.ui(), &port);
    (live, port)
}

fn labels(model: slint::ModelRc<slint::SharedString>) -> Vec<String> {
    model.iter().map(|s| s.to_string()).collect()
}

/// 引擎路由规划（`TrackParams::from_track` 只读投影；`order` 用图谱节点序）。
fn plan(project: &YebanProjectV1) -> RoutingPlan {
    let tracks: BTreeMap<EntityId, TrackParams> = project
        .tracks
        .iter()
        .map(|(id, track)| (*id, TrackParams::from_track(track, 0)))
        .collect();
    let order: Vec<EntityId> = project.routing_graph.nodes.clone();
    RoutingPlan::compile(
        &project.routing_graph,
        project.master_bus_track_id,
        &tracks,
        &order,
    )
}

fn route_dests(plan: &RoutingPlan, node: EntityId) -> Vec<EntityId> {
    plan.routes(&node)
        .iter()
        .map(|target| target.destination())
        .collect()
}

// ===========================================================================
// 判据 ①：投影按名列出节点与连线，标签里没有任何身份文本
// ===========================================================================
#[test]
fn projection_lists_nodes_and_edges_by_name_without_ids() {
    let (project, lead, bass, aux, master) = fixture_project();
    let view = ViewState::from_project(&project).expect("投影");
    assert_eq!(
        view.routing_node_labels(),
        vec![
            "Lead · 音轨",
            "Bass · 音轨",
            "Aux Reverb · 辅助返回",
            "Master · 主总线",
        ]
    );
    assert_eq!(
        view.routing_edge_labels(),
        vec![
            "Lead → Master · 输出 · 单位增益",
            "Bass → Aux Reverb · 输出 · 单位增益",
            "Lead → Aux Reverb · 发送 · -6 dB",
        ]
    );
    // 标签里不含任何身份文本（26 字符 ULID 一个都不许出现）。
    let ids = [
        lead,
        bass,
        aux,
        master,
        edge_id(11),
        edge_id(12),
        edge_id(13),
    ];
    for label in view
        .routing_node_labels()
        .iter()
        .chain(view.routing_edge_labels().iter())
    {
        for id in ids {
            assert!(
                !label.contains(&id.to_canonical_string()),
                "标签 {label:?} 里不许出现身份 {id}"
            );
        }
    }
    // 活窗口读回同一份投影。
    let (live, _port) = graph_window(&project);
    assert_eq!(
        labels(live.ui().get_routing_node_labels()),
        view.routing_node_labels()
    );
    assert_eq!(
        labels(live.ui().get_routing_edge_labels()),
        view.routing_edge_labels()
    );
}

// ===========================================================================
// 判据 ②：改线后引擎路由生效
// ===========================================================================
#[test]
fn rewire_changes_engine_routing() {
    let (project, _lead, bass, aux, master) = fixture_project();
    // 改线前：Bass 出到 Aux Reverb。
    assert_eq!(route_dests(&plan(&project), bass), vec![aux]);
    let (live, port) = graph_window(&project);
    let before = port.project();
    live.ui().invoke_route_rewire(
        edge_id(12).to_canonical_string().into(),
        master.to_canonical_string().into(),
    );
    let after = port.project();
    // 引擎：Bass 现在直出 Master；模型：旧边没了，只剩一条同类型的新边。
    assert_eq!(route_dests(&plan(&after), bass), vec![master]);
    assert!(!after.routing_graph.edges.contains_key(&edge_id(12)));
    let bass_edges: Vec<&RoutingEdge> = after
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.source_node == bass)
        .collect();
    assert_eq!(bass_edges.len(), 1);
    assert_eq!(bass_edges[0].destination_node, master);
    assert_eq!(bass_edges[0].kind, RoutingKind::TrackToBus);
    assert_eq!(bass_edges[0].gain_db, None);
    // 撤销图谱里多了一步：改线是一次可撤销提交，不是一次静默改写。
    assert_ne!(before, after);
    // 界面：新标签出现、旧标签消失、状态行确认。
    let edge_labels = labels(live.ui().get_routing_edge_labels());
    assert!(
        edge_labels
            .iter()
            .any(|label| label == "Bass → Master · 输出 · 单位增益"),
        "改线后应有新标签，实得 {edge_labels:?}"
    );
    assert!(
        !edge_labels
            .iter()
            .any(|label| label.contains("Bass → Aux Reverb")),
        "旧标签应消失，实得 {edge_labels:?}"
    );
    assert_eq!(live.ui().get_routing_status().as_str(), "已改线");
}

// ===========================================================================
// 判据 ③：非法连线被拒绝且状态行写明原因
// ===========================================================================
#[test]
fn illegal_connections_are_rejected_with_reason() {
    let (project, _lead, _bass, aux, master) = fixture_project();
    let (live, port) = graph_window(&project);
    let labels_before = labels(live.ui().get_routing_edge_labels());
    let project_before = port.project();

    // (a) 发送到主输出：类型不对（发送目标必须是辅助返回轨）。
    live.ui()
        .invoke_route_connect(master.to_canonical_string().into(), "send".into());
    assert_eq!(port.project(), project_before, "被拒的提交不许改工程");
    assert_eq!(
        labels(live.ui().get_routing_edge_labels()),
        labels_before,
        "被拒的提交不许改界面"
    );
    assert!(
        live.ui()
            .get_routing_status()
            .as_str()
            .contains("发送目标必须是辅助返回轨"),
        "状态行必须写明原因，实得 {:?}",
        live.ui().get_routing_status()
    );

    // (b) 重复：Lead → Aux Reverb 的发送边已经存在，再建一条同样的。
    live.ui()
        .invoke_route_connect(aux.to_canonical_string().into(), "send".into());
    assert_eq!(port.project(), project_before, "被拒的提交不许改工程");
    assert_eq!(
        labels(live.ui().get_routing_edge_labels()),
        labels_before,
        "被拒的提交不许改界面"
    );
    assert!(
        live.ui()
            .get_routing_status()
            .as_str()
            .contains(ROUTE_DUPLICATE_REASON),
        "状态行必须写明原因，实得 {:?}",
        live.ui().get_routing_status()
    );

    // (c) 改线到同一目标：没有变化也是拒绝（不是一次空提交）。
    live.ui().invoke_route_rewire(
        edge_id(11).to_canonical_string().into(),
        master.to_canonical_string().into(),
    );
    assert_eq!(port.project(), project_before, "被拒的提交不许改工程");
    assert!(
        live.ui()
            .get_routing_status()
            .as_str()
            .contains("目标没有变化"),
        "状态行必须写明原因，实得 {:?}",
        live.ui().get_routing_status()
    );

    // (d) 成环：planner 预演守住（界面类型规则本来就不让环建出来，模型是最后一道防线）。
    // 夹具（`cycle_base_project`）里已有一条模型合法、界面不会建的边 Aux → Lead；
    // 再从 Lead 向 Aux 连输出边 ⇒ Lead → Aux → Lead 成环，必须被拒。
    let (cyclic, c_lead, _c_bass, c_aux, _c_master) = cycle_base_project();
    let err = route_connect_ops(
        &cyclic,
        &c_lead.to_canonical_string(),
        &c_aux.to_canonical_string(),
        "output",
    )
    .expect_err("成环的连接必须被拒绝");
    assert!(
        err.contains("routing cycle"),
        "成环原因必须是模型的环路原文，实得 {err:?}"
    );
    // 同一条边改线成环也一样被拒。
    let err = route_rewire_ops(
        &cyclic,
        &edge_id(11).to_canonical_string(),
        &c_aux.to_canonical_string(),
    )
    .expect_err("改线成环必须被拒绝");
    assert!(
        err.contains("routing cycle"),
        "成环原因必须是模型的环路原文，实得 {err:?}"
    );
}
