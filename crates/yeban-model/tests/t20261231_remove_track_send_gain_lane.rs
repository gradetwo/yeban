//! ISS-MYA7PGBE-165754: removing an AuxReturn track must cascade-delete
//! the surviving track's SendGain automation lane that targeted the
//! deleted SendToAux edge, in the same transaction, and one undo step
//! must restore track, edge and lane. A payload that omits the lane is
//! rejected loudly instead of silently leaving a dangling lane.

use std::collections::BTreeMap;

use yeban_model::ids::EntityId;
use yeban_model::ops::Op;
use yeban_model::project::{RoutingEdge, RoutingKind, TrackKind, TrackV3};
use yeban_model::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, CurveType,
    YebanProjectV1,
};

fn track(name: &str, kind: TrackKind) -> TrackV3 {
    TrackV3 {
        id: EntityId::new(),
        name: name.to_owned(),
        kind,
        ..TrackV3::default()
    }
}

/// Master + source track with a SendGain lane -> AuxReturn "Verb".
fn project() -> (YebanProjectV1, EntityId, EntityId, EntityId) {
    let mut project = YebanProjectV1::default();
    let master = track("Master", TrackKind::Master);
    project.master_bus_track_id = master.id;
    project.routing_graph.nodes.push(master.id);
    project.insert_track(master).expect("insert master");

    let source = track("Track 1", TrackKind::Midi);
    let source_id = source.id;
    project.routing_graph.nodes.push(source_id);
    project.insert_track(source).expect("insert source");

    let verb = track("Verb", TrackKind::AuxReturn);
    let verb_id = verb.id;
    project.routing_graph.nodes.push(verb_id);
    project.insert_track(verb).expect("insert aux return");

    let edge = RoutingEdge {
        id: EntityId::new(),
        source_node: source_id,
        destination_node: verb_id,
        kind: RoutingKind::SendToAux,
        gain_db: Some(-6.0),
        source_lane: None,
        dest_lane: None,
    };
    let edge_id = edge.id;
    project.routing_graph.edges.insert(edge_id, edge);

    let target = AutomationTarget::SendGain {
        track_id: source_id,
        edge_id,
    };
    let point = AutomationPoint {
        id: EntityId::new(),
        tick: 0,
        value: -12.0,
        curve: CurveType::Linear,
    };
    let lane = AutomationLane {
        target,
        points: BTreeMap::from([(point.id, point)]),
        read_enabled: true,
        write_mode: AutomationWriteMode::Off,
        domain: None,
        bound_device_id: None,
    };
    project
        .tracks
        .get_mut(&source_id)
        .expect("source track")
        .automation_lanes
        .insert(target, lane);
    project.routing_graph.sort_nodes();
    project.validate().expect("fixture project is valid");
    (project, source_id, verb_id, edge_id)
}

fn remove_op(project: &YebanProjectV1, verb_id: EntityId) -> Op {
    let (previous_routing_node, previous_routing_edges) =
        project.routing_removal_snapshot(&verb_id);
    Op::RemoveTrack {
        track_id: verb_id,
        previous_track: project.tracks.get(&verb_id).expect("verb").clone(),
        previous_index: project
            .display_track_ids()
            .iter()
            .position(|id| *id == verb_id),
        previous_routing_node,
        previous_routing_edges,
        previous_child_track_ids: project.child_track_ids(&verb_id),
        previous_cues: project.placement_cues_on_track(&verb_id),
        previous_send_gain_lanes: project.send_gain_lanes_orphaned_by_track_removal(&verb_id),
    }
}

fn lane_target(source_id: EntityId, edge_id: EntityId) -> AutomationTarget {
    AutomationTarget::SendGain {
        track_id: source_id,
        edge_id,
    }
}

#[test]
fn removing_aux_return_cascade_deletes_surviving_send_gain_lane_and_undo_restores() {
    let (mut project, source_id, verb_id, edge_id) = project();
    let op = remove_op(&project, verb_id);
    op.apply(&mut project).expect("remove aux return");
    assert!(!project.tracks.contains_key(&verb_id));
    assert!(!project.routing_graph.edges.contains_key(&edge_id));
    assert!(
        !project
            .tracks
            .get(&source_id)
            .expect("source survives")
            .automation_lanes
            .contains_key(&lane_target(source_id, edge_id)),
        "SendGain lane must be cascade-deleted, not left dangling"
    );
    project.validate().expect("valid after cascade delete");

    op.apply_inverse(&mut project).expect("one undo step");
    assert!(project.tracks.contains_key(&verb_id), "track restored");
    assert!(
        project.routing_graph.edges.contains_key(&edge_id),
        "edge restored"
    );
    let lane = project
        .tracks
        .get(&source_id)
        .expect("source")
        .automation_lanes
        .get(&lane_target(source_id, edge_id))
        .expect("lane restored by undo");
    assert_eq!(lane.points.values().next().expect("point").value, -12.0);
    project.validate().expect("valid after undo");
}

#[test]
fn payload_omitting_orphaned_lane_is_rejected_loudly() {
    let (mut project, _source_id, verb_id, _edge_id) = project();
    let Op::RemoveTrack {
        track_id,
        previous_track,
        previous_index,
        previous_routing_node,
        previous_routing_edges,
        previous_child_track_ids,
        previous_cues,
        ..
    } = remove_op(&project, verb_id)
    else {
        panic!("remove op shape");
    };
    let op = Op::RemoveTrack {
        track_id,
        previous_track,
        previous_index,
        previous_routing_node,
        previous_routing_edges,
        previous_child_track_ids,
        previous_cues,
        previous_send_gain_lanes: Vec::new(),
    };
    assert!(
        op.apply(&mut project).is_err(),
        "payload that omits the orphaned lane must be rejected, not silently dangle"
    );
    assert!(project.tracks.contains_key(&verb_id), "no partial apply");
}

#[test]
fn pre_disconnected_edge_batch_shape_still_cascade_deletes_lane() {
    // Audition-draft replacement disconnects incident edges in the same
    // batch before RemoveTrack; the payload lane (edge already gone)
    // must still be cascade-deleted and restored by undo of the batch
    // inverse order used there (disconnect inverse reconnects the edge).
    let (mut project, source_id, verb_id, edge_id) = project();
    let edge = *project.routing_graph.edges.get(&edge_id).expect("edge");
    let disconnect = Op::DisconnectRouting {
        edge_id,
        previous_edge: edge,
    };
    let mut remove = remove_op(&project, verb_id);
    if let Op::RemoveTrack {
        previous_routing_node,
        previous_routing_edges,
        ..
    } = &mut remove
    {
        *previous_routing_node = false;
        previous_routing_edges.clear();
    }
    disconnect.apply(&mut project).expect("disconnect first");
    remove.apply(&mut project).expect("then remove track");
    assert!(
        !project
            .tracks
            .get(&source_id)
            .expect("source survives")
            .automation_lanes
            .contains_key(&lane_target(source_id, edge_id)),
        "lane must not dangle after pre-disconnected batch"
    );
    project.validate().expect("valid after batch");
}
