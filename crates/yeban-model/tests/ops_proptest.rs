//! `yeban-model` 属性测试（P1-4）：验证任意操作序列的 apply/undo 幂等性、
//! JSON 往返一致性与批量/逐步提交等价性。

use proptest::prelude::*;
use yeban_model::{
    CommitDraft, CommitGraph, EntityId, MidiNote, Op, OpOrigin, StampedOp, YebanProjectV1,
    samples::filled_project,
};

#[derive(Clone, Debug)]
enum MutationStep {
    SetTempo(f64),
    SetRngSeed(u64),
    ToggleMute,
    ToggleSolo,
    AddAndModifyNote {
        start_tick: u64,
        duration_ticks: u64,
        pitch: u8,
        vel1: u8,
        vel2: u8,
    },
}

fn mutation_step_strategy() -> impl Strategy<Value = MutationStep> {
    prop_oneof![
        (400u32..=2400u32).prop_map(|v| MutationStep::SetTempo(f64::from(v) / 10.0)),
        any::<u64>().prop_map(MutationStep::SetRngSeed),
        Just(MutationStep::ToggleMute),
        Just(MutationStep::ToggleSolo),
        (
            0u64..15_360u64,
            60u64..1_920u64,
            24u8..=96u8,
            1u8..=127u8,
            1u8..=127u8,
        )
            .prop_map(|(start_tick, duration_ticks, pitch, vel1, vel2)| {
                MutationStep::AddAndModifyNote {
                    start_tick,
                    duration_ticks,
                    pitch,
                    vel1,
                    vel2,
                }
            }),
    ]
}

fn materialize_ops(base: &YebanProjectV1, steps: &[MutationStep]) -> Vec<Op> {
    let mut doc = base.clone();
    let (track_id, clip_id) = doc
        .tracks
        .iter()
        .find_map(|(tid, track)| {
            track
                .clips
                .values()
                .next()
                .map(|placement| (*tid, placement.clip_id))
        })
        .expect("filled_project must contain at least one track with a clip placement");

    let mut ops = Vec::new();
    for step in steps {
        match *step {
            MutationStep::SetTempo(new_bpm) => {
                let op = Op::SetTempo {
                    old_bpm: doc.bpm,
                    new_bpm,
                };
                op.apply(&mut doc).expect("SetTempo must succeed");
                ops.push(op);
            }
            MutationStep::SetRngSeed(new_seed) => {
                let op = Op::SetRngSeed {
                    old_seed: doc.rng_seed,
                    new_seed,
                };
                op.apply(&mut doc).expect("SetRngSeed must succeed");
                ops.push(op);
            }
            MutationStep::ToggleMute => {
                let old_mute = doc.tracks[&track_id].mute;
                let op = Op::SetTrackMute {
                    track_id,
                    old_mute,
                    new_mute: !old_mute,
                };
                op.apply(&mut doc).expect("SetTrackMute must succeed");
                ops.push(op);
            }
            MutationStep::ToggleSolo => {
                let old_solo = doc.tracks[&track_id].solo;
                let op = Op::SetTrackSolo {
                    track_id,
                    old_solo,
                    new_solo: !old_solo,
                };
                op.apply(&mut doc).expect("SetTrackSolo must succeed");
                ops.push(op);
            }
            MutationStep::AddAndModifyNote {
                start_tick,
                duration_ticks,
                pitch,
                vel1,
                vel2,
            } => {
                let note_id = EntityId::new();
                let mut note = MidiNote::new(note_id, start_tick, pitch, duration_ticks);
                note.velocity = vel1;
                let add = Op::AddNote {
                    track_id,
                    clip_id,
                    note,
                };
                add.apply(&mut doc).expect("AddNote must succeed");
                ops.push(add);

                let vel = Op::ModifyNoteVelocity {
                    track_id,
                    clip_id,
                    note_id,
                    old_vel: vel1,
                    new_vel: vel2,
                };
                vel.apply(&mut doc)
                    .expect("ModifyNoteVelocity must succeed");
                ops.push(vel);
            }
        }
    }
    ops
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn apply_undo_roundtrip_and_json_determinism(
        steps in prop::collection::vec(mutation_step_strategy(), 1..=12)
    ) {
        let original = filled_project();
        let original_json = serde_json::to_string(&original).expect("serialize original");
        let ops = materialize_ops(&original, &steps);

        // 1. Forward apply + JSON round-trip on mutated document.
        let mut doc = original.clone();
        for op in &ops {
            op.apply(&mut doc).expect("forward apply");
        }
        let mutated_json = serde_json::to_string(&doc).expect("serialize mutated");
        let roundtripped: YebanProjectV1 =
            serde_json::from_str(&mutated_json).expect("deserialize mutated");
        prop_assert_eq!(&roundtripped, &doc);

        // 2. Inverse apply restores exact original state.
        for op in ops.iter().rev() {
            op.apply_inverse(&mut doc).expect("inverse apply");
        }
        prop_assert_eq!(&doc, &original);
        let restored_json = serde_json::to_string(&doc).expect("serialize restored");
        prop_assert_eq!(restored_json, original_json);
    }

    #[test]
    fn commit_graph_batch_vs_sequential_undo_equivalence(
        steps in prop::collection::vec(mutation_step_strategy(), 1..=8)
    ) {
        let original = filled_project();
        let ops = materialize_ops(&original, &steps);
        let total_ops = ops.len();

        // Path A: single batched commit.
        let mut doc_batch = original.clone();
        let mut graph_batch = CommitGraph::new();
        let stamped_batch: Vec<StampedOp> = ops
            .iter()
            .enumerate()
            .map(|(i, op)| StampedOp::new(OpOrigin::UserUi, 1_700_000_000_000 + i as u64, op.clone()))
            .collect();
        for op in &ops {
            op.apply(&mut doc_batch).expect("batch apply");
        }
        let head_batch = graph_batch
            .genesis(CommitDraft::new(EntityId::new(), "main", "proptest", "batch").with_ops(stamped_batch))
            .expect("genesis batch");

        // Path B: one commit per op.
        let mut doc_seq = original.clone();
        let mut graph_seq = CommitGraph::new();
        let mut head_seq = None;
        for (i, op) in ops.iter().enumerate() {
            op.apply(&mut doc_seq).expect("seq apply");
            let draft = CommitDraft::new(EntityId::new(), "main", "proptest", format!("step-{i}"))
                .with_ops(vec![StampedOp::new(
                    OpOrigin::UserUi,
                    1_700_000_000_000 + i as u64,
                    op.clone(),
                )]);
            let id = if i == 0 {
                graph_seq.genesis(draft).expect("genesis step")
            } else {
                graph_seq.append(draft).expect("append step")
            };
            head_seq = Some(id);
        }
        let head_seq = head_seq.expect("at least one commit");

        prop_assert_eq!(&doc_batch, &doc_seq);

        // Undo all ops on both graphs and verify exact restoration.
        let undone_batch = graph_batch
            .undo(&mut doc_batch, &head_batch, total_ops)
            .expect("undo batch");
        let undone_seq = graph_seq
            .undo(&mut doc_seq, &head_seq, total_ops)
            .expect("undo seq");

        prop_assert_eq!(undone_batch, total_ops);
        prop_assert_eq!(undone_seq, total_ops);
        prop_assert_eq!(&doc_batch, &original);
        prop_assert_eq!(&doc_seq, &original);
    }
}
