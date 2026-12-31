//! T-FIX-2017657 (audit 465 M-1): deleting a folder parent track must not
//! leave children with a dangling `folder_id`.
//!
//! Semantics: children inherit the deleted track's own parent (grandparent);
//! with no grandparent they become root tracks. The child list travels in the
//! `RemoveTrack` payload so one undo step restores parent and children.

use yeban_model::YebanProjectV1;
use yeban_model::ids::EntityId;
use yeban_model::ops::Op;
use yeban_model::project::{TrackKind, TrackV3};

fn track(name: &str, kind: TrackKind, folder_id: Option<EntityId>) -> TrackV3 {
    TrackV3 {
        id: EntityId::new(),
        name: name.to_owned(),
        kind,
        folder_id,
        ..TrackV3::default()
    }
}

/// Master + grandparent folder + parent folder + two children.
fn project() -> (YebanProjectV1, EntityId, EntityId, Vec<EntityId>) {
    let mut project = YebanProjectV1::default();
    let master = track("Master", TrackKind::Master, None);
    project.master_bus_track_id = master.id;
    project.routing_graph.nodes.push(master.id);
    project.insert_track(master).expect("insert master");
    let grandparent = track("Grandparent", TrackKind::Midi, None);
    let grandparent_id = grandparent.id;
    project.routing_graph.nodes.push(grandparent_id);
    project
        .insert_track(grandparent)
        .expect("insert grandparent");
    let parent = track("Parent", TrackKind::Midi, Some(grandparent_id));
    let parent_id = parent.id;
    project.routing_graph.nodes.push(parent_id);
    project.insert_track(parent).expect("insert parent");
    let mut child_ids = Vec::new();
    for name in ["Child A", "Child B"] {
        let child = track(name, TrackKind::Midi, Some(parent_id));
        child_ids.push(child.id);
        project.routing_graph.nodes.push(child.id);
        project.insert_track(child).expect("insert child");
    }
    child_ids.sort();
    project.routing_graph.sort_nodes();
    project.validate().expect("fixture project is valid");
    (project, grandparent_id, parent_id, child_ids)
}

fn remove_op(project: &YebanProjectV1, parent_id: EntityId, children: Vec<EntityId>) -> Op {
    Op::RemoveTrack {
        track_id: parent_id,
        previous_track: project.tracks.get(&parent_id).expect("parent").clone(),
        previous_index: project
            .display_track_ids()
            .iter()
            .position(|id| *id == parent_id),
        previous_routing_node: false,
        previous_routing_edges: Vec::new(),
        previous_child_track_ids: children,
        previous_cues: project.placement_cues_on_track(&parent_id),
        previous_send_gain_lanes: project.send_gain_lanes_orphaned_by_track_removal(&parent_id),
    }
}

#[test]
fn deleting_folder_parent_reparents_children_to_grandparent_and_undo_restores() {
    let (mut project, grandparent_id, parent_id, child_ids) = project();
    let op = remove_op(&project, parent_id, child_ids.clone());
    op.apply(&mut project).expect("delete parent");
    assert!(!project.tracks.contains_key(&parent_id));
    for child_id in &child_ids {
        assert_eq!(
            project.tracks.get(child_id).expect("child").folder_id,
            Some(grandparent_id),
            "child must inherit the grandparent, not dangle"
        );
    }
    project.validate().expect("no dangling folder_id");

    op.apply_inverse(&mut project).expect("one undo step");
    assert!(project.tracks.contains_key(&parent_id), "parent restored");
    for child_id in &child_ids {
        assert_eq!(
            project.tracks.get(child_id).expect("child").folder_id,
            Some(parent_id),
            "undo restores the original parent"
        );
    }
    project.validate().expect("valid after undo");
}

#[test]
fn deleting_root_folder_parent_promotes_children_to_root() {
    let (mut project, grandparent_id, parent_id, _child_ids) = project();
    let op = remove_op(&project, grandparent_id, vec![parent_id]);
    op.apply(&mut project).expect("delete root folder");
    assert_eq!(
        project.tracks.get(&parent_id).expect("parent").folder_id,
        None,
        "child of a root folder becomes a root track"
    );
    project.validate().expect("no dangling folder_id");
    op.apply_inverse(&mut project).expect("undo");
    assert_eq!(
        project.tracks.get(&parent_id).expect("parent").folder_id,
        Some(grandparent_id)
    );
    project.validate().expect("valid after undo");
}

#[test]
fn stale_child_payload_is_rejected_loudly() {
    let (mut project, _grandparent_id, parent_id, _child_ids) = project();
    let op = remove_op(&project, parent_id, Vec::new());
    assert!(
        op.apply(&mut project).is_err(),
        "payload that omits live children must be rejected, not silently dangle"
    );
    assert!(
        project.tracks.contains_key(&parent_id),
        "rejection changes nothing"
    );
    project.validate().expect("still valid");
}
