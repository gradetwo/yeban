//! T-FIX-2020334: placement-level cue identity round-trips in project JSON,
//! old projects without `placement_cues` still load, and the model Op is
//! reversible and validated.

use yeban_model::{Op, PlacementCue, YebanProjectV1, samples};

#[test]
fn placement_cues_are_backward_compatible_and_op_is_reversible() {
    let mut project = YebanProjectV1::default();
    let before: serde_json::Value = serde_json::to_value(&project).expect("serialize default");
    assert!(before.get("placement_cues").is_none());
    let mut old_json = before.clone();
    old_json
        .as_object_mut()
        .expect("object")
        .remove("placement_cues");
    let old_loaded: YebanProjectV1 = serde_json::from_value(old_json).expect("old project loads");
    assert_eq!(
        old_loaded, project,
        "missing placement_cues defaults to empty map"
    );

    project = samples::filled_project();
    let (track_id, placement_id, clip_id) = project
        .tracks
        .iter()
        .find_map(|(track_id, track)| {
            track
                .clips
                .iter()
                .next()
                .map(|(placement_id, placement)| (*track_id, *placement_id, placement.clip_id))
        })
        .expect("fixture contains a placement");
    let old_clip_name = project.clip_pool[&clip_id].name.clone();
    let cue = PlacementCue {
        name: "Opening".to_owned(),
        number: "Q1".to_owned(),
        notes: "Standby on blackout".to_owned(),
        standby: true,
    };
    let apply = Op::SetClipPlacementCue {
        track_id,
        placement_id,
        old_cue: None,
        new_cue: Some(cue.clone()),
    };
    apply.apply(&mut project).expect("apply cue op");
    assert_eq!(project.placement_cues.get(&placement_id), Some(&cue));
    assert_eq!(
        project.clip_pool[&clip_id].name, old_clip_name,
        "placement cue must not rename shared clip"
    );

    let encoded = serde_json::to_value(&project).expect("serialize cue project");
    let stored = &encoded["placement_cues"][placement_id.to_string()];
    assert_eq!(stored["name"], "Opening");
    assert_eq!(stored["number"], "Q1");
    assert_eq!(stored["notes"], "Standby on blackout");
    assert_eq!(stored["standby"], true);
    let loaded: YebanProjectV1 = serde_json::from_value(encoded).expect("reload cue project");
    assert_eq!(loaded.placement_cues.get(&placement_id), Some(&cue));

    apply.apply_inverse(&mut project).expect("undo cue op");
    assert!(!project.placement_cues.contains_key(&placement_id));
    assert_eq!(project.clip_pool[&clip_id].name, old_clip_name);

    let invalid = PlacementCue {
        name: "bad\0name".to_owned(),
        ..PlacementCue::default()
    };
    assert!(
        invalid.validate().is_err(),
        "control characters must be rejected loudly"
    );
}

/// T-FIX-2020435: deleting a placement (or its track, or merging it away)
/// clears its cue in the same transaction; undo restores placement and cue;
/// a removal payload that omits the live cue is rejected loudly; old op
/// JSON without the cue payload still deserializes.
#[test]
fn removing_placement_or_track_clears_cue_and_undo_restores_it() {
    let mut project = samples::filled_project();
    let (track_id, placement_id) = project
        .tracks
        .iter()
        .find_map(|(track_id, track)| {
            track
                .clips
                .keys()
                .next()
                .map(|placement_id| (*track_id, *placement_id))
        })
        .expect("fixture placement");
    let placement = project.tracks[&track_id].clips[&placement_id];
    let cue = PlacementCue {
        name: "Opening".to_owned(),
        number: "Q1".to_owned(),
        notes: String::new(),
        standby: true,
    };
    project.placement_cues.insert(placement_id, cue.clone());

    // Payload omitting the live cue must not silently drop it on undo.
    let stale = Op::RemoveClipPlacement {
        track_id,
        placement_id,
        previous_placement: placement,
        previous_cue: None,
    };
    assert!(stale.apply(&mut project.clone()).is_err());

    let remove = Op::RemoveClipPlacement {
        track_id,
        placement_id,
        previous_placement: placement,
        previous_cue: Some(cue.clone()),
    };
    remove.apply(&mut project).expect("remove placement");
    assert!(!project.tracks[&track_id].clips.contains_key(&placement_id));
    assert!(
        !project.placement_cues.contains_key(&placement_id),
        "cue cleared with placement"
    );
    remove.apply_inverse(&mut project).expect("undo removal");
    assert!(project.tracks[&track_id].clips.contains_key(&placement_id));
    assert_eq!(project.placement_cues.get(&placement_id), Some(&cue));

    // Removing the whole track clears its placements' cues too.
    let track = project.tracks[&track_id].clone();
    let remove_track = Op::RemoveTrack {
        track_id,
        previous_track: track,
        previous_index: project
            .display_track_ids()
            .iter()
            .position(|id| *id == track_id),
        previous_routing_node: false,
        previous_routing_edges: Vec::new(),
        previous_child_track_ids: project.child_track_ids(&track_id),
        previous_cues: project.placement_cues_on_track(&track_id),
        previous_send_gain_lanes: project.send_gain_lanes_orphaned_by_track_removal(&track_id),
    };
    remove_track.apply(&mut project).expect("remove track");
    assert!(!project.placement_cues.contains_key(&placement_id));
    remove_track
        .apply_inverse(&mut project)
        .expect("undo track removal");
    assert_eq!(project.placement_cues.get(&placement_id), Some(&cue));

    // Old serialized ops (no cue payload fields) still load.
    let old_json = serde_json::json!({
        "RemoveClipPlacement": {
            "track_id": track_id,
            "placement_id": placement_id,
            "previous_placement": placement,
        }
    });
    let loaded: Op = serde_json::from_value(old_json).expect("old op json loads");
    assert!(matches!(
        loaded,
        Op::RemoveClipPlacement {
            previous_cue: None,
            ..
        }
    ));
}
