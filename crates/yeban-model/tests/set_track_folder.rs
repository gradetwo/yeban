//! T-FIX-2005608：Op::SetTrackFolder 写入口与响亮拒绝判据（纯模型、无头）。
use std::str::FromStr;
use yeban_model::ops::Op;

use yeban_model::{EntityId, ModelError, TrackKind, TrackV3, YebanProjectV1};

fn doc_with_two_tracks() -> (YebanProjectV1, EntityId, EntityId) {
    // default_project carries only the master bus, so add two audio tracks.
    let mut doc = yeban_model::samples::default_project();
    let child = EntityId::from_str("01J8ZQ00000000000000000002").expect("fixture ulid");
    let parent = EntityId::from_str("01J8ZQ00000000000000000003").expect("fixture ulid");
    for (id, name) in [(child, "Child"), (parent, "Parent")] {
        doc.tracks.insert(
            id,
            TrackV3 {
                id,
                name: name.to_owned(),
                kind: TrackKind::Audio,
                ..TrackV3::default()
            },
        );
        doc.routing_graph.nodes.push(id);
    }
    (doc, child, parent)
}

#[test]
fn set_track_folder_writes_only_display_parent_and_inverts_exactly() {
    let (mut doc, child, parent) = doc_with_two_tracks();
    let old = doc.track(&child).unwrap().folder_id;
    let op = Op::SetTrackFolder {
        track_id: child,
        old_folder: old,
        new_folder: Some(parent),
    };
    op.precondition(&doc).expect("合法父子必须可施加");
    op.apply(&mut doc).expect("写入必须成功");
    assert_eq!(doc.track(&child).unwrap().folder_id, Some(parent));
    doc.validate().expect("改动后的工程必须仍合法");

    // 逆操作逐位还原，且音频语义字段一位未动。
    let before = doc.track(&child).unwrap().clone();
    let inverse = op
        .structural_inverse()
        .expect("inverse must be constructible");
    inverse.apply(&mut doc).expect("逆操作必须成功");
    assert_eq!(doc.track(&child).unwrap().folder_id, old);
    let after = doc.track(&child).unwrap();
    assert_eq!(after.mute, before.mute);
    assert_eq!(after.solo, before.solo);
    assert_eq!(after.volume_db, before.volume_db);
    assert_eq!(after.clips.len(), before.clips.len());
}

#[test]
fn set_track_folder_rejects_missing_self_and_cyclic_parents() {
    let (doc, child, parent) = doc_with_two_tracks();
    let old = doc.track(&child).unwrap().folder_id;

    let missing = Op::SetTrackFolder {
        track_id: child,
        old_folder: old,
        new_folder: Some(EntityId::new()),
    };
    assert!(
        matches!(
            missing.precondition(&doc),
            Err(ModelError::TrackNotFound { .. })
        ),
        "悬空父级必须响亮拒绝"
    );

    let self_parent = Op::SetTrackFolder {
        track_id: child,
        old_folder: old,
        new_folder: Some(child),
    };
    assert!(
        matches!(
            self_parent.precondition(&doc),
            Err(ModelError::FolderCycle { .. })
        ),
        "自指父级必须响亮拒绝"
    );

    // parent 的父级是 child ⇒ 再把 child 挂到 parent 就成环。
    let mut cyclic = doc.clone();
    cyclic.track_mut(&parent).unwrap().folder_id = Some(child);
    let cycle = Op::SetTrackFolder {
        track_id: child,
        old_folder: old,
        new_folder: Some(parent),
    };
    assert!(
        matches!(
            cycle.precondition(&cyclic),
            Err(ModelError::FolderCycle { .. })
        ),
        "成环必须响亮拒绝"
    );
}

#[test]
fn set_track_folder_stale_payload_is_rejected() {
    let (doc, child, parent) = doc_with_two_tracks();
    let op = Op::SetTrackFolder {
        track_id: child,
        old_folder: Some(EntityId::new()), // 与文档不符
        new_folder: Some(parent),
    };
    assert!(matches!(
        op.precondition(&doc),
        Err(ModelError::OpStateMismatch { .. })
    ));
}
