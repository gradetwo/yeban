//! T-FIX-2007609 · 审计 251 F-08：`SendToAux` 源轨只能是 MIDI/音频轨。
//!
//! 判据（纯桥函数级，不开活窗口）：
//! ① MIDI/音频轨作源轨可建发送；
//! ② 辅助返回 / 主总线作源轨时可用性为假且原因逐字、提交报错同一逐字原因、工程不变；
//! ③ 目的地非辅助返回仍被拒（既有口径不变）；
//! ④ 重复发送仍被拒（既有口径不变）；
//! ⑤ 改线：存量总线源发送边改线被拒、MIDI 源边改到非辅助返回被拒、
//!    MIDI 源边改到另一条辅助返回可行；
//! ⑥ 路由图新建连接：总线源建发送报源轨原因（不再错报目标原因），
//!    MIDI 源建发送到非辅助返回仍报目标原因。
//!
//! 固定一级口径（手册 ch07）：发送只允许从 MIDI/音频轨送往辅助返回轨，
//! 总线到总线发送不允许。存量总线源边不在本文件：它仍可打开（模型
//! `validate()` 不校验边类型与轨类型的相容性，见 yeban-model 的
//! `legacy_bus_sourced_send_edge_still_loads`），只拦新建边。

use std::collections::BTreeMap;

use yeban_app::bridge::{
    ROUTE_SEND_DEST_REASON, SEND_CREATE_DUPLICATE_REASON, SEND_CREATE_INVALID_AUX_REASON,
    SEND_CREATE_SOURCE_KIND_REASON, route_connect_ops, route_rewire_ops,
    send_create_availability_for, send_create_ops_for,
};
use yeban_model::project::{RoutingEdge, RoutingGraph, RoutingKind, TrackKind, TrackV3};
use yeban_model::{EntityId, Op, YebanProjectV1};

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

/// 五条轨：Lead（Midi）、Audio（Audio）、Aux（AuxReturn）、Aux2（AuxReturn）、
/// Master（Master）；无边。身份用固定序号，断言不依赖 ULID 随机值。
fn base_project() -> (
    YebanProjectV1,
    EntityId,
    EntityId,
    EntityId,
    EntityId,
    EntityId,
) {
    let lead = track_id(1);
    let audio = track_id(2);
    let aux = track_id(3);
    let master = track_id(4);
    let aux2 = track_id(5);
    let tracks: BTreeMap<EntityId, TrackV3> = [
        (
            lead,
            TrackV3 {
                id: lead,
                name: "Lead".to_owned(),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            },
        ),
        (
            audio,
            TrackV3 {
                id: audio,
                name: "Audio".to_owned(),
                kind: TrackKind::Audio,
                ..TrackV3::default()
            },
        ),
        (
            aux,
            TrackV3 {
                id: aux,
                name: "Aux".to_owned(),
                kind: TrackKind::AuxReturn,
                ..TrackV3::default()
            },
        ),
        (
            master,
            TrackV3 {
                id: master,
                name: "Master".to_owned(),
                kind: TrackKind::Master,
                ..TrackV3::default()
            },
        ),
        (
            aux2,
            TrackV3 {
                id: aux2,
                name: "Aux 2".to_owned(),
                kind: TrackKind::AuxReturn,
                ..TrackV3::default()
            },
        ),
    ]
    .into_iter()
    .collect();
    let mut nodes = vec![lead, audio, aux, master, aux2];
    nodes.sort_unstable();
    let project = YebanProjectV1 {
        master_bus_track_id: master,
        tracks,
        routing_graph: RoutingGraph {
            nodes,
            edges: BTreeMap::new(),
        },
        ..Default::default()
    };
    (project, lead, audio, aux, master, aux2)
}

fn edge(serial: u8, source: EntityId, dest: EntityId, kind: RoutingKind) -> RoutingEdge {
    RoutingEdge {
        id: edge_id(serial),
        source_node: source,
        destination_node: dest,
        kind,
        gain_db: None,
        source_lane: None,
        dest_lane: None,
    }
}

/// 判据 ①：MIDI/音频轨作源轨可建发送。
#[test]
fn midi_and_audio_sources_can_create_sends() {
    let (project, lead, audio, aux, _master, _aux2) = base_project();
    for source in [lead, audio] {
        let track = project.tracks.get(&source).expect("源轨在工程里");
        assert_eq!(
            send_create_availability_for(&project, Some(track), ""),
            (true, String::new()),
            "MIDI/音频轨作源轨时新建发送必须可用"
        );
        let ops = send_create_ops_for(&project, track, "").expect("MIDI/音频轨可建发送");
        assert_eq!(ops.len(), 1, "源轨与目的地都已在图里 ⇒ 恰一条建边 Op");
        match &ops[0] {
            Op::ConnectRouting { edge } => {
                assert_eq!(edge.kind, RoutingKind::SendToAux, "建的是发送边");
                assert_eq!(edge.source_node, source, "源是这条轨");
                assert_eq!(edge.destination_node, aux, "目的地是第一条辅助返回轨");
            }
            other => panic!("期望 ConnectRouting，实得 {other:?}"),
        }
    }
}

/// 判据 ②：辅助返回轨作源轨时响亮拒绝（原因逐字、工程不变）。
#[test]
fn aux_return_source_is_rejected_with_verbatim_reason() {
    let (project, _lead, _audio, aux, _master, _aux2) = base_project();
    let track = project.tracks.get(&aux).expect("辅助返回轨在工程里");
    assert_eq!(
        send_create_availability_for(&project, Some(track), ""),
        (false, SEND_CREATE_SOURCE_KIND_REASON.to_owned()),
        "辅助返回轨作源轨时新建发送必须不可用且原因逐字"
    );
    let err = send_create_ops_for(&project, track, "").expect_err("辅助返回轨作源轨必须被拒绝");
    assert_eq!(err, SEND_CREATE_SOURCE_KIND_REASON, "拒绝原因必须逐字");
    assert!(project.routing_graph.edges.is_empty(), "拒绝时工程零改动");
}

/// 判据 ②：主总线作源轨时同样响亮拒绝。
#[test]
fn master_source_is_rejected_with_verbatim_reason() {
    let (project, _lead, _audio, _aux, master, _aux2) = base_project();
    let track = project.tracks.get(&master).expect("主总线在工程里");
    assert_eq!(
        send_create_availability_for(&project, Some(track), ""),
        (false, SEND_CREATE_SOURCE_KIND_REASON.to_owned()),
        "主总线作源轨时新建发送必须不可用且原因逐字"
    );
    let err = send_create_ops_for(&project, track, "").expect_err("主总线作源轨必须被拒绝");
    assert_eq!(err, SEND_CREATE_SOURCE_KIND_REASON, "拒绝原因必须逐字");
}

/// 判据 ③：目的地非辅助返回仍被拒（既有口径不变）。
#[test]
fn non_aux_return_destination_still_rejected() {
    let (project, lead, _audio, _aux, master, _aux2) = base_project();
    let track = project.tracks.get(&lead).expect("源轨在工程里");
    let dest = master.to_canonical_string();
    assert_eq!(
        send_create_availability_for(&project, Some(track), &dest),
        (false, SEND_CREATE_INVALID_AUX_REASON.to_owned()),
        "目的地不是辅助返回轨时原因仍是逐字无效目的地"
    );
    let err =
        send_create_ops_for(&project, track, &dest).expect_err("目的地不是辅助返回轨必须被拒绝");
    assert_eq!(err, SEND_CREATE_INVALID_AUX_REASON, "拒绝原因必须逐字");
}

/// 判据 ④：重复发送仍被拒（既有口径不变）。
#[test]
fn duplicate_send_still_rejected() {
    let (mut project, lead, _audio, aux, _master, _aux2) = base_project();
    project
        .routing_graph
        .edges
        .insert(edge_id(11), edge(11, lead, aux, RoutingKind::SendToAux));
    let track = project.tracks.get(&lead).expect("源轨在工程里");
    assert_eq!(
        send_create_availability_for(&project, Some(track), ""),
        (false, SEND_CREATE_DUPLICATE_REASON.to_owned()),
        "重复发送的原因仍逐字"
    );
    let err = send_create_ops_for(&project, track, "").expect_err("重复发送必须被拒绝");
    assert_eq!(err, SEND_CREATE_DUPLICATE_REASON, "拒绝原因必须逐字");
    assert_eq!(project.routing_graph.edges.len(), 1, "拒绝时工程零改动");
}

/// 判据 ⑤：改线 —— 存量总线源发送边改线被拒；MIDI 源边改到非辅助返回被拒；
/// MIDI 源边改到另一条辅助返回可行。
#[test]
fn rewire_rules_for_send_edges() {
    let (mut project, lead, _audio, aux, master, aux2) = base_project();
    // 存量边：Aux → Aux2（旧版本写出的总线源发送边）；MIDI 边：Lead → Aux。
    project
        .routing_graph
        .edges
        .insert(edge_id(11), edge(11, aux, aux2, RoutingKind::SendToAux));
    project
        .routing_graph
        .edges
        .insert(edge_id(12), edge(12, lead, aux, RoutingKind::SendToAux));
    project.validate().expect("存量总线源边在，工程仍须合法");
    // (a) 存量总线源边改线到另一条辅助返回 ⇒ 仍是总线到总线发送，拒绝。
    let err = route_rewire_ops(
        &project,
        &edge_id(11).to_canonical_string(),
        &aux.to_canonical_string(),
    )
    .expect_err("总线源发送边改线必须被拒绝");
    assert_eq!(
        err, SEND_CREATE_SOURCE_KIND_REASON,
        "拒绝原因必须逐字指源轨"
    );
    // (b) MIDI 源边改到主总线 ⇒ 目的地原因。
    let err = route_rewire_ops(
        &project,
        &edge_id(12).to_canonical_string(),
        &master.to_canonical_string(),
    )
    .expect_err("发送改到非辅助返回必须被拒绝");
    assert_eq!(err, ROUTE_SEND_DEST_REASON, "拒绝原因必须逐字指目标");
    // (c) MIDI 源边改到另一条辅助返回 ⇒ 可行（断开旧边 + 接新边，两跳同批）。
    let ops = route_rewire_ops(
        &project,
        &edge_id(12).to_canonical_string(),
        &aux2.to_canonical_string(),
    )
    .expect("MIDI 源边改到另一条辅助返回必须可行");
    assert_eq!(ops.len(), 2, "改线 = 断开 + 新建，两跳同批");
    assert_eq!(project.routing_graph.edges.len(), 2, "拒绝与放行都不改工程");
}

/// 判据 ⑥：路由图新建连接 —— 总线源建发送报源轨原因；MIDI 源建发送到
/// 非辅助返回仍报目标原因。
#[test]
fn route_connect_send_reports_source_reason_for_bus_sources() {
    let (project, lead, _audio, aux, master, aux2) = base_project();
    // Aux → Aux2 建发送：错在源轨，不再错报目标原因。
    let err = route_connect_ops(
        &project,
        &aux.to_canonical_string(),
        &aux2.to_canonical_string(),
        "send",
    )
    .expect_err("辅助返回轨建发送必须被拒绝");
    assert_eq!(
        err, SEND_CREATE_SOURCE_KIND_REASON,
        "拒绝原因必须逐字指源轨"
    );
    // Master → Aux 建发送：同样报源轨原因。
    let err = route_connect_ops(
        &project,
        &master.to_canonical_string(),
        &aux.to_canonical_string(),
        "send",
    )
    .expect_err("主总线建发送必须被拒绝");
    assert_eq!(
        err, SEND_CREATE_SOURCE_KIND_REASON,
        "拒绝原因必须逐字指源轨"
    );
    // Lead → Master 建发送：源轨合法，错在目标 ⇒ 仍报目标原因。
    let err = route_connect_ops(
        &project,
        &lead.to_canonical_string(),
        &master.to_canonical_string(),
        "send",
    )
    .expect_err("发送到非辅助返回必须被拒绝");
    assert_eq!(err, ROUTE_SEND_DEST_REASON, "拒绝原因必须逐字指目标");
    // Lead → Aux 建发送：可行。
    let ops = route_connect_ops(
        &project,
        &lead.to_canonical_string(),
        &aux.to_canonical_string(),
        "send",
    )
    .expect("MIDI 轨建发送必须可行");
    assert_eq!(ops.len(), 1, "新建连接恰一条 Op");
}
