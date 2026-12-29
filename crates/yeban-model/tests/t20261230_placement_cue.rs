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
