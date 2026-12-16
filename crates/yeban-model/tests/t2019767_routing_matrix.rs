//! 路由边端点种类矩阵下沉模型/加载校验 + 重复边去重
//! （T-FIX-2019767，审计 R1747-2，裁决 5268）。
//!
//! 矩阵口径 = GUI `route_connect_ops`（bridge.rs）：
//! - `SendToAux`：Midi|Audio → AuxReturn
//! - `BusToMaster`：AuxReturn → Master
//! - `TrackToBus`：Midi|Audio → AuxReturn|Master
//! - `Sidechain`：源非总线、目的非 Master（既有两条守卫）
//!
//! 红对照（修前）：矩阵反例与重复边都会静默落盘/加载，本文件即红。

use yeban_model::ids::EntityId;
use yeban_model::ops::Op;
use yeban_model::project::{RoutingEdge, RoutingKind, TrackKind, YebanProjectV1};
use yeban_model::samples::{demo_id, demo_project};

/// demo 工程 + 两条 AuxReturn 轨（T5/T6，其入 Master 边改 BusToMaster）。
fn project_with_aux() -> YebanProjectV1 {
    let mut project = demo_project();
    for aux in [demo_id("T5"), demo_id("T6")] {
        project
            .tracks
            .get_mut(&aux)
            .expect("演示工程必须有 T5/T6")
            .kind = TrackKind::AuxReturn;
        for edge in project.routing_graph.edges.values_mut() {
            if edge.source_node == aux {
                edge.kind = RoutingKind::BusToMaster;
            }
        }
    }
    project
}

fn edge(id: EntityId, source: EntityId, destination: EntityId, kind: RoutingKind) -> RoutingEdge {
    RoutingEdge {
        id,
        source_node: source,
        destination_node: destination,
        kind,
        gain_db: None,
        source_lane: None,
        dest_lane: None,
    }
}

fn connect_rejected(project: &mut YebanProjectV1, edge: RoutingEdge) -> String {
    let edge_id = edge.id;
    let error = Op::ConnectRouting { edge }
        .apply(project)
        .expect_err("违反矩阵的边必须被拒绝，不得静默落盘");
    assert!(
        !project.routing_graph.edges.contains_key(&edge_id),
        "被拒的边不得留在图里"
    );
    error.to_string()
}

#[test]
fn send_to_aux_destination_master_is_rejected() {
    let mut project = project_with_aux();
    let master = project.master_bus_track_id;
    let message = connect_rejected(
        &mut project,
        edge(demo_id("Q1"), demo_id("T1"), master, RoutingKind::SendToAux),
    );
    assert!(
        message.contains(&demo_id("Q1").to_string()),
        "错误必须点名边 id：{message}"
    );
}

#[test]
fn send_to_aux_destination_midi_track_is_rejected() {
    let mut project = project_with_aux();
    connect_rejected(
        &mut project,
        edge(
            demo_id("Q2"),
            demo_id("T1"),
            demo_id("T3"),
            RoutingKind::SendToAux,
        ),
    );
}

#[test]
fn track_to_bus_destination_midi_track_is_rejected() {
    let mut project = project_with_aux();
    connect_rejected(
        &mut project,
        edge(
            demo_id("Q3"),
            demo_id("T1"),
            demo_id("T3"),
            RoutingKind::TrackToBus,
        ),
    );
}

#[test]
fn bus_to_master_destination_non_master_is_rejected() {
    let mut project = project_with_aux();
    connect_rejected(
        &mut project,
        edge(
            demo_id("Q4"),
            demo_id("T6"),
            demo_id("T3"),
            RoutingKind::BusToMaster,
        ),
    );
}

#[test]
fn send_source_is_bus_is_rejected() {
    let mut project = project_with_aux();
    let message = connect_rejected(
        &mut project,
        edge(
            demo_id("Q5"),
            demo_id("T6"),
            demo_id("T5"),
            RoutingKind::SendToAux,
        ),
    );
    assert!(
        message.contains("send source") && message.contains(&demo_id("T6").to_string()),
        "SendSourceIsBus 文案必须保留并点名源：{message}"
    );
}

#[test]
fn legal_matrix_edges_still_connect() {
    let mut project = project_with_aux();
    Op::ConnectRouting {
        edge: edge(
            demo_id("Q6"),
            demo_id("T1"),
            demo_id("T6"),
            RoutingKind::SendToAux,
        ),
    }
    .apply(&mut project)
    .expect("Midi → AuxReturn 发送必须照常能建");
    Op::ConnectRouting {
        edge: edge(
            demo_id("Q7"),
            demo_id("T2"),
            demo_id("T5"),
            RoutingKind::TrackToBus,
        ),
    }
    .apply(&mut project)
    .expect("Audio → AuxReturn 输出必须照常能建");
    project.validate().expect("合法矩阵工程必须通过文档校验");
}

#[test]
fn illegal_edge_in_document_fails_validate() {
    // 手写工程/加载路径：边直接进图，文档 validate 必须响亮拒绝
    // （container 加载调 project.validate()）。
    let mut project = project_with_aux();
    let master = project.master_bus_track_id;
    let bad = edge(demo_id("Q8"), demo_id("T1"), master, RoutingKind::SendToAux);
    project.routing_graph.edges.insert(bad.id, bad);
    let error = project
        .validate()
        .expect_err("含非法边的工程加载必须被拒绝，不得静默丢边");
    assert!(
        error.to_string().contains(&demo_id("Q8").to_string()),
        "错误必须点名非法边：{error}"
    );
}

#[test]
fn duplicate_edge_fails_graph_and_document_validate() {
    let mut project = project_with_aux();
    let existing = project
        .routing_graph
        .edges
        .values()
        .find(|edge| edge.source_node == demo_id("T1"))
        .copied()
        .expect("演示工程 T1 必须有一条入 Master 边");
    let duplicate = RoutingEdge {
        id: demo_id("Q9"),
        ..existing
    };
    project.routing_graph.edges.insert(duplicate.id, duplicate);

    let graph_error = project
        .routing_graph
        .validate()
        .expect_err("同端点同种类重复边必须在图校验被拒绝");
    let message = graph_error.to_string();
    assert!(
        message.contains(&existing.id.to_string()) && message.contains(&duplicate.id.to_string()),
        "错误必须点名两条边 id：{message}"
    );
    project
        .validate()
        .expect_err("含重复边的工程加载必须被拒绝");
}

#[test]
fn duplicate_edge_connect_is_rejected() {
    let mut project = project_with_aux();
    let existing = project
        .routing_graph
        .edges
        .values()
        .find(|edge| edge.source_node == demo_id("T1"))
        .copied()
        .expect("演示工程 T1 必须有一条入 Master 边");
    let message = connect_rejected(
        &mut project,
        RoutingEdge {
            id: demo_id("QA"),
            ..existing
        },
    );
    assert!(
        message.contains(&existing.id.to_string()),
        "错误必须点名已存在的边：{message}"
    );
}

#[test]
fn sidechain_different_lanes_same_endpoints_pass_validate() {
    let mut project = project_with_aux();
    for (id, dest_lane) in [(demo_id("QB"), 36_u8), (demo_id("QC"), 42_u8)] {
        let lane_edge = RoutingEdge {
            dest_lane: Some(dest_lane),
            ..edge(id, demo_id("T1"), demo_id("T2"), RoutingKind::Sidechain)
        };
        project.routing_graph.edges.insert(id, lane_edge);
    }
    project
        .routing_graph
        .validate()
        .expect("Sidechain 不同 lane 同端点是合法边，不得误拒");
    project
        .validate()
        .expect("Sidechain 不同 lane 同端点必须通过文档校验");
}

#[test]
fn phantom_endpoint_connect_is_rejected_loudly() {
    let mut project = project_with_aux();
    let phantom = demo_id("PX");
    project.routing_graph.nodes.push(phantom);
    project.routing_graph.sort_nodes();
    let message = connect_rejected(
        &mut project,
        edge(
            demo_id("QP"),
            demo_id("T1"),
            phantom,
            RoutingKind::TrackToBus,
        ),
    );
    assert!(
        message.contains(&phantom.to_string()) && message.contains("phantom"),
        "错误必须点名幻影端点并说明拒绝原因：{message}"
    );
}

#[test]
fn phantom_endpoint_edge_fails_document_validation() {
    let mut project = project_with_aux();
    let phantom = demo_id("PY");
    project.routing_graph.nodes.push(phantom);
    project.routing_graph.sort_nodes();
    project.routing_graph.edges.insert(
        demo_id("QY"),
        edge(
            demo_id("QY"),
            demo_id("T1"),
            phantom,
            RoutingKind::TrackToBus,
        ),
    );
    let error = project
        .validate()
        .expect_err("幻影端点边必须在加载校验响亮拒绝");
    assert!(
        error.to_string().contains(&phantom.to_string()),
        "加载错误必须点名幻影端点：{error}"
    );
}
