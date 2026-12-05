//! T-FIX-2005608：folder_id 投影判据（无头 ViewState，不碰 Slint）。
use yeban_app::bridge::ViewState;
use yeban_model::ops::Op;
use yeban_model::{EntityId, YebanProjectV1};

fn two_tracks() -> (YebanProjectV1, EntityId, EntityId) {
    let doc = yeban_model::samples::default_project();
    let ids: Vec<EntityId> = doc
        .tracks
        .keys()
        .copied()
        .filter(|id| *id != doc.master_bus_track_id)
        .collect();
    assert!(ids.len() >= 2);
    (doc, ids[0], ids[1])
}

#[test]
fn view_projects_folder_depth_and_collapse_state() {
    let (mut doc, child, parent) = two_tracks();
    let old = doc.track(&child).unwrap().folder_id;
    Op::SetTrackFolder {
        track_id: child,
        old_folder: old,
        new_folder: Some(parent),
    }
    .apply(&mut doc)
    .expect("父子写入必须成功");

    let mut view = ViewState::from_project(&doc).expect("工程必须能投影");
    let depths = view.track_folder_depths();
    assert_eq!(depths.len(), view.tracks.len(), "深度必须与轨道同序同长");
    let child_id = child.to_canonical_string();
    let index = view
        .tracks
        .iter()
        .position(|track| track.id == child_id)
        .expect("子轨必须在投影里");
    assert!(depths[index] > 0, "挂到父级后的深度必须 > 0");
    assert_eq!(
        view.track_collapsed(),
        vec![false; view.tracks.len()],
        "折叠态初值必须全 false"
    );

    view.set_track_collapsed(index, true);
    assert!(view.track_collapsed()[index], "视图态写入必须只改这一轨");
    assert_eq!(view.track_folder_depths(), depths, "折叠态不得改深度投影");
}

#[test]
fn parent_depth_is_zero_and_folder_id_is_projected() {
    let (mut doc, child, parent) = two_tracks();
    let old = doc.track(&child).unwrap().folder_id;
    Op::SetTrackFolder {
        track_id: child,
        old_folder: old,
        new_folder: Some(parent),
    }
    .apply(&mut doc)
    .unwrap();
    let view = ViewState::from_project(&doc).unwrap();
    let child = view
        .tracks
        .iter()
        .find(|track| track.id == child.to_canonical_string())
        .unwrap();
    let parent_id = parent.to_canonical_string();
    assert_eq!(child.folder_id.as_deref(), Some(parent_id.as_str()));
    let parent_view = view
        .tracks
        .iter()
        .find(|track| track.id == parent.to_canonical_string())
        .unwrap();
    assert_eq!(parent_view.folder_depth, 0, "父级自身仍可处于根层");
}
