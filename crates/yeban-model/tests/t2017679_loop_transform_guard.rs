//! T-FIX-2017679 (audit 484 N-04): enabling a placement loop on an audio
//! clip that already carries a non-identity transform (stretch / pitch /
//! reverse), or switching `reverse` on for a looping placement, must be
//! rejected loudly at the op layer.
//!
//! Before the fix only the forward order was guarded
//! (`SetClipAudioTransform` on a looping placement); the reverse order
//! produced a document every render path silently skipped
//! (`continue` in engine / app / MCP), so the placement sounded nothing
//! with no explanation.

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

/// Master + one audio track + one identity audio clip placed for 1920 ticks.
fn fixture() -> Fixture {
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
                asset: AssetHash::of_bytes(b"t2017679"),
                gain_db: 0.0,
                stretch_ratio: 1.0,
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
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 1920,
            loop_config: LoopConfig::default(),
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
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

fn loop_op(fx: &Fixture, new_loop_config: LoopConfig) -> Op {
    Op::SetClipPlacementLoop {
        track_id: fx.track_id,
        placement_id: fx.placement_id,
        old_loop_config: fx.project.tracks[&fx.track_id].clips[&fx.placement_id].loop_config,
        new_loop_config,
    }
}

fn repeating_loop() -> LoopConfig {
    LoopConfig {
        enabled: true,
        start_tick: 0,
        end_tick: 960,
    }
}

fn stretch_op(fx: &Fixture, new_stretch_ratio: f32) -> Op {
    Op::SetClipAudioTransform {
        clip_id: fx.clip_id,
        old_stretch_ratio: 1.0,
        old_pitch_shift_cents: 0.0,
        new_stretch_ratio,
        new_pitch_shift_cents: 0.0,
    }
}

fn extras_op(fx: &Fixture, old_reverse: bool, new_reverse: bool, new_pan: f32) -> Op {
    Op::SetClipAudioExtras {
        clip_id: fx.clip_id,
        old_reverse,
        old_pan: 0.0,
        old_send_db: -60.0,
        new_reverse,
        new_pan,
        new_send_db: -60.0,
    }
}

#[test]
fn enabling_loop_after_stretch_is_rejected_loudly() {
    let mut fx = fixture();
    stretch_op(&fx, 1.25)
        .apply(&mut fx.project)
        .expect("stretch without loop is fine");
    let err = loop_op(&fx, repeating_loop())
        .apply(&mut fx.project)
        .expect_err("loop on a stretched clip must be rejected, not silently muted");
    assert!(
        matches!(
            err,
            ModelError::AudioClipTransformOnLoopingPlacement { placement }
                if placement == fx.placement_id
        ),
        "unexpected error: {err:?}"
    );
    assert_eq!(
        fx.project.tracks[&fx.track_id].clips[&fx.placement_id].loop_config,
        LoopConfig::default(),
        "rejected op must not mutate the placement"
    );
    fx.project.validate().expect("document stays valid");
}

#[test]
fn enabling_loop_after_reverse_is_rejected_loudly() {
    let mut fx = fixture();
    extras_op(&fx, false, true, 0.0)
        .apply(&mut fx.project)
        .expect("reverse without loop is fine");
    let err = loop_op(&fx, repeating_loop())
        .apply(&mut fx.project)
        .expect_err("loop on a reversed clip must be rejected, not silently muted");
    assert!(
        matches!(
            err,
            ModelError::AudioClipTransformOnLoopingPlacement { placement }
                if placement == fx.placement_id
        ),
        "unexpected error: {err:?}"
    );
    fx.project.validate().expect("document stays valid");
}

#[test]
fn switching_reverse_on_looping_placement_is_rejected_loudly() {
    let mut fx = fixture();
    loop_op(&fx, repeating_loop())
        .apply(&mut fx.project)
        .expect("loop on an identity clip is fine");
    let err = extras_op(&fx, false, true, 0.0)
        .apply(&mut fx.project)
        .expect_err("reverse on a looping placement must be rejected, not silently muted");
    assert!(
        matches!(
            err,
            ModelError::AudioClipTransformOnLoopingPlacement { placement }
                if placement == fx.placement_id
        ),
        "unexpected error: {err:?}"
    );
    let ClipContent::Audio { reverse, .. } = &fx.project.clip_pool[&fx.clip_id].content else {
        panic!("audio clip");
    };
    assert!(!reverse, "rejected op must not mutate the clip");
    fx.project.validate().expect("document stays valid");
}

#[test]
fn identity_loop_and_pan_only_extras_still_work() {
    let mut fx = fixture();
    loop_op(&fx, repeating_loop())
        .apply(&mut fx.project)
        .expect("loop on an identity clip is fine");
    extras_op(&fx, false, false, 0.5)
        .apply(&mut fx.project)
        .expect("pan-only extras on a looping placement is fine");
    fx.project.validate().expect("document stays valid");
}

#[test]
fn non_repeating_loop_window_after_stretch_still_works() {
    // `end_tick >= duration_ticks` yields no repeat plan, so render paths
    // do not skip it; the guard must key on the repeat plan, not `enabled`.
    let mut fx = fixture();
    stretch_op(&fx, 1.25)
        .apply(&mut fx.project)
        .expect("stretch without loop is fine");
    loop_op(
        &fx,
        LoopConfig {
            enabled: true,
            start_tick: 0,
            end_tick: 1920,
        },
    )
    .apply(&mut fx.project)
    .expect("non-repeating loop window is not skipped by render paths");
    fx.project.validate().expect("document stays valid");
}

#[test]
fn escaping_a_legacy_invalid_state_still_works() {
    // A document that already holds loop + reverse (written before the
    // guard) must keep both escape hatches: disable the loop, or switch
    // reverse back off.
    let mut fx = fixture();
    fx.project
        .tracks
        .get_mut(&fx.track_id)
        .expect("track")
        .clips
        .get_mut(&fx.placement_id)
        .expect("placement")
        .loop_config = repeating_loop();
    let ClipContent::Audio { reverse, .. } = &mut fx
        .project
        .clip_pool
        .get_mut(&fx.clip_id)
        .expect("clip")
        .content
    else {
        panic!("audio clip");
    };
    *reverse = true;

    extras_op(&fx, true, false, 0.0)
        .apply(&mut fx.project)
        .expect("switching reverse off must stay possible");
    fx.project.validate().expect("valid after reverse off");

    let ClipContent::Audio { reverse, .. } = &mut fx
        .project
        .clip_pool
        .get_mut(&fx.clip_id)
        .expect("clip")
        .content
    else {
        panic!("audio clip");
    };
    *reverse = true;
    loop_op(&fx, LoopConfig::default())
        .apply(&mut fx.project)
        .expect("disabling the loop must stay possible");
    fx.project.validate().expect("valid after loop off");
}
