//! T-FIX-2019247 (verdict 4838 residual): the two op paths that could still
//! produce a non-identity audio transform on a repeating loop window without
//! any error — adding a repeating-loop placement for an already transformed
//! clip, and lengthening a placement until a previously non-repeating loop
//! window starts repeating.
//!
//! Both used to pass op validation, and every render path (engine / app /
//! MCP) then skipped the placement with a bare `continue`: silence with no
//! explanation. They must now be refused loudly with the existing
//! `AudioClipTransformOnLoopingPlacement` error, while identity clips,
//! pan-only edits and non-repeating loop windows stay usable.

use yeban_model::ModelError;
use yeban_model::YebanProjectV1;
use yeban_model::ids::{AssetHash, EntityId};
use yeban_model::ops::Op;
use yeban_model::project::{
    ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig, TrackKind, TrackV3,
};

struct Fixture {
    project: YebanProjectV1,
    track_id: EntityId,
    clip_id: EntityId,
    placement_id: EntityId,
}

fn placement(
    id: EntityId,
    clip_id: EntityId,
    duration_ticks: u64,
    loop_config: LoopConfig,
) -> ClipPlacement {
    ClipPlacement {
        id,
        clip_id,
        start_tick: 0,
        duration_ticks,
        loop_config,
        muted: false,
        solo: false,
        offset_samples: None,
        fade_in_ticks: None,
        fade_out_ticks: None,
        source_start_samples: None,
    }
}

/// Master + one audio track + one audio clip (`stretch_ratio` selectable) and
/// one placement of `duration_ticks` carrying `loop_config`.
fn fixture(stretch_ratio: f32, duration_ticks: u64, loop_config: LoopConfig) -> Fixture {
    let mut project = YebanProjectV1::default();
    let master = TrackV3 {
        id: EntityId::new(),
        name: "Master".to_owned(),
        kind: TrackKind::Master,
        ..TrackV3::default()
    };
    project.master_bus_track_id = master.id;
    project.routing_graph.nodes.push(master.id);
    project.insert_track(master).expect("insert master");

    let clip_id = EntityId::new();
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "Audio".to_owned(),
            content: ClipContent::Audio {
                asset: AssetHash::of_bytes(b"t2019247"),
                gain_db: 0.0,
                stretch_ratio,
                pitch_shift_cents: 0.0,
                reverse: false,
                pan: 0.0,
                send_db: -60.0,
            },
        },
    );

    let placement_id = EntityId::new();
    let mut track = TrackV3 {
        id: EntityId::new(),
        name: "Audio".to_owned(),
        kind: TrackKind::Audio,
        ..TrackV3::default()
    };
    let track_id = track.id;
    track.clips.insert(
        placement_id,
        placement(placement_id, clip_id, duration_ticks, loop_config),
    );
    project.routing_graph.nodes.push(track_id);
    project.insert_track(track).expect("insert audio track");
    project.routing_graph.sort_nodes();
    project.validate().expect("fixture project is valid");
    Fixture {
        project,
        track_id,
        clip_id,
        placement_id,
    }
}

fn repeating_loop() -> LoopConfig {
    LoopConfig {
        enabled: true,
        start_tick: 0,
        end_tick: 960,
    }
}

/// Loop enabled, but its window covers the whole placement: single pass, so
/// the window does not repeat yet.
fn dormant_loop(duration_ticks: u64) -> LoopConfig {
    LoopConfig {
        enabled: true,
        start_tick: 0,
        end_tick: duration_ticks,
    }
}

fn add_placement_op(fx: &Fixture, new: ClipPlacement) -> Op {
    Op::AddClipPlacement {
        track_id: fx.track_id,
        placement: new,
    }
}

fn lengthen_op(fx: &Fixture, old_duration_ticks: u64, new_duration_ticks: u64) -> Op {
    Op::SetClipPlacementDuration {
        track_id: fx.track_id,
        placement_id: fx.placement_id,
        old_duration_ticks,
        new_duration_ticks,
    }
}

fn expect_loop_conflict(err: ModelError, expected: EntityId) {
    assert!(
        matches!(
            err,
            ModelError::AudioClipTransformOnLoopingPlacement { placement } if placement == expected
        ),
        "unexpected error: {err:?}"
    );
}

#[test]
fn adding_repeating_loop_placement_on_transformed_clip_is_rejected_loudly() {
    let mut fx = fixture(1.25, 1920, LoopConfig::default());
    let new_id = EntityId::new();
    let op = add_placement_op(&fx, placement(new_id, fx.clip_id, 1920, repeating_loop()));
    let err = op
        .apply(&mut fx.project)
        .expect_err("a repeating loop placement on a stretched clip must be refused, not muted");
    expect_loop_conflict(err, new_id);
    assert!(
        !fx.project.tracks[&fx.track_id].clips.contains_key(&new_id),
        "rejected op must not insert the placement"
    );
    fx.project.validate().expect("document stays valid");
}

#[test]
fn lengthening_placement_into_repeating_loop_on_transformed_clip_is_rejected_loudly() {
    let mut fx = fixture(1.25, 480, dormant_loop(480));
    assert!(
        fx.project.tracks[&fx.track_id].clips[&fx.placement_id]
            .loop_repeat()
            .is_none(),
        "fixture loop must not repeat yet"
    );
    let err = lengthen_op(&fx, 480, 1920)
        .apply(&mut fx.project)
        .expect_err("lengthening into a repeating loop window must be refused, not muted");
    expect_loop_conflict(err, fx.placement_id);
    let current = fx.project.tracks[&fx.track_id].clips[&fx.placement_id];
    assert_eq!(current.duration_ticks, 480, "rejected op must not resize");
    assert!(current.loop_repeat().is_none(), "loop window still dormant");
    fx.project.validate().expect("document stays valid");
}

#[test]
fn adding_repeating_loop_placement_on_identity_clip_is_allowed() {
    let mut fx = fixture(1.0, 1920, LoopConfig::default());
    let new_id = EntityId::new();
    add_placement_op(&fx, placement(new_id, fx.clip_id, 1920, repeating_loop()))
        .apply(&mut fx.project)
        .expect("identity clip with a repeating loop is legal");
    assert!(
        fx.project.tracks[&fx.track_id].clips[&new_id]
            .loop_repeat()
            .is_some()
    );
    fx.project.validate().expect("document stays valid");
}

#[test]
fn lengthening_dormant_loop_on_identity_clip_is_allowed() {
    let mut fx = fixture(1.0, 480, dormant_loop(480));
    lengthen_op(&fx, 480, 1920)
        .apply(&mut fx.project)
        .expect("identity clip may lengthen into a repeating loop");
    assert!(
        fx.project.tracks[&fx.track_id].clips[&fx.placement_id]
            .loop_repeat()
            .is_some()
    );
    fx.project.validate().expect("document stays valid");
}

#[test]
fn adding_dormant_loop_placement_on_transformed_clip_is_allowed() {
    let mut fx = fixture(1.25, 1920, LoopConfig::default());
    let new_id = EntityId::new();
    add_placement_op(&fx, placement(new_id, fx.clip_id, 480, dormant_loop(480)))
        .apply(&mut fx.project)
        .expect("a non-repeating loop window on a stretched clip is still legal");
    assert!(
        fx.project.tracks[&fx.track_id].clips[&new_id]
            .loop_repeat()
            .is_none()
    );
    fx.project.validate().expect("document stays valid");
}
