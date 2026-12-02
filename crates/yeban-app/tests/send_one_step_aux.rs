//! ISS-MX4RFXFK-735470：没有辅助返回轨时，"新建发送"必须**一步**把它建出来。
//!
//! 红对照（修复前）：`host` 的 `on_send_create` 先读 `send_aux_target`，为 `None` 时
//! 只打一行 stderr 就返回（"新建发送被拒绝：没有辅助返回轨（AuxReturn）"）；
//! 用户得先点「＋ 辅助返回」，再点「新建发送」——两跳。
//!
//! 本判据钉住提交侧的 `bridge::send_create_ops`。

use yeban_app::bridge::{
    NewTrackKind, SEND_CREATE_DUPLICATE_REASON, send_aux_target, send_create_ops, track_create_ops,
};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ops::Op;
use yeban_model::{EntityId, RoutingKind, TrackKind, YebanProjectV1, samples};

fn open_port(project: YebanProjectV1) -> UndoPort {
    UndoPort::new(
        UndoSession::open("<send-onestep>", "yeban-app", project, 1_700_000_000_000)
            .expect("撤销会话必须能打开"),
    )
}

fn new_track_id(ops: &[Op]) -> EntityId {
    ops.iter()
        .find_map(|op| match op {
            Op::AddTrack { track, .. } => Some(track.id),
            _ => None,
        })
        .expect("建轨必须带 AddTrack")
}

fn has_send_edge(project: &YebanProjectV1, source: EntityId, dest: EntityId) -> bool {
    project.routing_graph.edges.values().any(|edge| {
        edge.kind == RoutingKind::SendToAux
            && edge.source_node == source
            && edge.destination_node == dest
    })
}

#[test]
fn no_aux_return_is_created_in_the_same_batch_as_the_send() {
    let base = samples::default_project();
    let seed = track_create_ops(&base, NewTrackKind::Midi).expect("默认工程有主总线");
    let source = new_track_id(&seed);
    let port = open_port(base);
    port.commit_ops(1_700_000_000_001, "test: add source track", seed)
        .expect("建源轨");
    let project = port.try_project().expect("活工程");
    assert!(
        send_aux_target(&project).is_none(),
        "起点必须没有辅助返回轨"
    );

    // 投影侧：`send_create_available` 的既有契约**一位不动**（仍 false + 逐字原因），
    // 新增的 `send_create_onestep` 才是"按钮可点"的那一格。
    let view = yeban_app::bridge::ViewState::from_project(&project).expect("投影必须能建");
    assert!(!view.send_create_available, "既有可用性判据不许被翻成 true");
    assert!(
        view.send_create_onestep,
        "没有辅助返回时必须给出一步建轨的可用态"
    );

    let source_track = project.tracks[&source].clone();
    let ops = send_create_ops(&project, &source_track).expect("无辅助返回时必须能一步建出来");
    assert!(
        ops.iter().any(|op| matches!(op, Op::AddTrack { .. })),
        "同一批里必须有一条 AddTrack（辅助返回轨）"
    );
    assert!(
        ops.iter().any(|op| matches!(op, Op::ConnectRouting { .. })),
        "同一批里必须有 SendToAux 的 ConnectRouting"
    );

    port.commit_ops(1_700_000_000_002, "create send (one step)", ops)
        .expect("一次提交必须被接受");
    let after = port.try_project().expect("提交后仍有活工程");
    let aux = send_aux_target(&after).expect("提交后必须已经有 AuxReturn");
    assert_eq!(aux.kind, TrackKind::AuxReturn);
    assert!(
        has_send_edge(&after, source, aux.id),
        "提交后必须有 源→aux 的发送边"
    );
    assert!(
        after.routing_graph.nodes.contains(&aux.id) && after.routing_graph.nodes.contains(&source),
        "两端节点必须都在 routing_graph.nodes 里（ConnectRouting 的前置条件）"
    );
}

#[test]
fn existing_aux_return_only_connects_the_edge() {
    let base = samples::default_project();
    let port = open_port(base);
    let seed = track_create_ops(&port.try_project().expect("活工程"), NewTrackKind::Midi)
        .expect("默认工程有主总线");
    let source = new_track_id(&seed);
    port.commit_ops(1_700_000_000_001, "test: add source track", seed)
        .expect("建源轨");
    let aux_ops = track_create_ops(
        &port.try_project().expect("活工程"),
        NewTrackKind::AuxReturn,
    )
    .expect("默认工程有主总线");
    port.commit_ops(1_700_000_000_002, "test: add aux", aux_ops)
        .expect("建辅助返回");
    let project = port.try_project().expect("活工程");
    let aux_id = send_aux_target(&project).expect("已有辅助返回").id;

    let ops = send_create_ops(&project, &project.tracks[&source].clone())
        .expect("已有辅助返回时必须只连边");
    assert!(
        !ops.iter().any(|op| matches!(op, Op::AddTrack { .. })),
        "已有辅助返回时不许再建轨"
    );
    port.commit_ops(1_700_000_000_003, "create send", ops)
        .expect("连边必须被接受");
    let after = port.try_project().expect("活工程");
    assert!(has_send_edge(&after, source, aux_id));
}

#[test]
fn duplicated_send_is_still_refused_with_the_existing_reason() {
    let base = samples::default_project();
    let port = open_port(base);
    let seed = track_create_ops(&port.try_project().expect("活工程"), NewTrackKind::Midi)
        .expect("默认工程有主总线");
    let source = new_track_id(&seed);
    port.commit_ops(1_700_000_000_001, "test: add source track", seed)
        .expect("建源轨");
    let aux_ops = track_create_ops(
        &port.try_project().expect("活工程"),
        NewTrackKind::AuxReturn,
    )
    .expect("默认工程有主总线");
    port.commit_ops(1_700_000_000_002, "test: add aux", aux_ops)
        .expect("建辅助返回");
    let project = port.try_project().expect("活工程");

    let ops = send_create_ops(&project, &project.tracks[&source].clone()).expect("第一次可连");
    port.commit_ops(1_700_000_000_003, "create send", ops)
        .expect("连边必须被接受");
    let after = port.try_project().expect("活工程");
    let err = send_create_ops(&after, &after.tracks[&source].clone()).expect_err("重复边必须被拒");
    assert_eq!(err, SEND_CREATE_DUPLICATE_REASON);
}
