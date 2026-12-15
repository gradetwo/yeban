//! [MUST-GATE-010, ROAD-M1-006] 状态树逆向守恒（10,000 步 `proptest`）。
//!
//! 判据在 `1453fc952` 的测试剪枝中被删除，本文件按原语义重建：
//! 随机生成 `sequence_steps()` 步**保证可应用**的领域操作并逐步 `apply`，
//! 再按逆序逐步 `invert + apply`，断言文档与初始状态**严格相等**。
//!
//! 步数口径：`YEBAN_PROPTEST_CASES` > `CI`（10,000） > 本机默认（256）。
//! 复跑：`cargo test -p yeban-model --test must_gate_010_reverse_undo`

use std::collections::BTreeMap;

use proptest::prelude::*;
use yeban_model::YebanProjectV1;
use yeban_model::ids::EntityId;
use yeban_model::music::MidiNote;
use yeban_model::ops::Op;
use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, TrackKind, TrackV3};

/// 本机默认步数。
const LOCAL_SEQUENCE_STEPS: usize = 256;

/// CI 步数：`MUST-GATE-010` 要求 10,000 步。
const CI_SEQUENCE_STEPS: usize = 10_000;

/// 操作序列长度：`YEBAN_PROPTEST_CASES` > `CI` > 本机默认。
fn sequence_steps() -> usize {
    if let Ok(raw) = std::env::var("YEBAN_PROPTEST_CASES")
        && let Ok(parsed) = raw.parse::<usize>()
        && parsed > 0
    {
        return parsed;
    }
    if std::env::var_os("CI").is_some() {
        CI_SEQUENCE_STEPS
    } else {
        LOCAL_SEQUENCE_STEPS
    }
}

/// 夹具：master + 一条 MIDI 轨 + 一个空 MIDI 片段及其摆放。
struct Fixture {
    track: EntityId,
    clip: EntityId,
}

fn track(name: &str, kind: TrackKind) -> TrackV3 {
    TrackV3 {
        id: EntityId::new(),
        name: name.to_owned(),
        kind,
        ..TrackV3::default()
    }
}

fn fixture_document() -> (YebanProjectV1, Fixture) {
    let mut project = YebanProjectV1::default();
    let master = track("Master", TrackKind::Master);
    project.master_bus_track_id = master.id;
    project.routing_graph.nodes.push(master.id);
    project.insert_track(master).expect("插入 master");
    let track = track("Lead", TrackKind::Midi);
    let track_id = track.id;
    project.routing_graph.nodes.push(track_id);
    project.insert_track(track).expect("插入 Lead 轨");
    project.routing_graph.sort_nodes();

    let clip = ClipPoolEntry {
        id: EntityId::new(),
        name: "Clip".to_owned(),
        content: ClipContent::Midi {
            notes: BTreeMap::new(),
        },
    };
    let clip_id = clip.id;
    let placement = ClipPlacement {
        id: EntityId::new(),
        clip_id,
        start_tick: 0,
        ..ClipPlacement::default()
    };
    for op in [
        Op::AddClip { clip },
        Op::AddClipPlacement {
            track_id,
            placement,
        },
    ] {
        op.apply(&mut project).expect("夹具操作必须可应用");
    }
    project.validate().expect("夹具工程必须合法");
    (
        project,
        Fixture {
            track: track_id,
            clip: clip_id,
        },
    )
}

/// 确定性 PRNG（splitmix64）：只用于生成操作，不参与守恒判定。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        if bound == 0 { 0 } else { self.next() % bound }
    }
}

/// 音符起点上限：留在片段可视范围内，保证 `AddNote` 一定可应用。
const NOTE_SPAN_TICKS: u64 = 3840;

fn new_note(rng: &mut Rng) -> MidiNote {
    MidiNote {
        id: EntityId::new(),
        start_tick: rng.below(NOTE_SPAN_TICKS),
        duration_ticks: 60 + rng.below(240),
        pitch: 48 + (rng.below(24) as u8),
        velocity: 40 + (rng.below(80) as u8),
        ..MidiNote::default()
    }
}

/// 生成一条**保证可应用**的操作：只在不破坏片段结构的前提下增删改音符与片段名。
fn generate_op(rng: &mut Rng, doc: &YebanProjectV1, fixture: &Fixture) -> Op {
    let notes: Vec<EntityId> = match doc.clip_pool.get(&fixture.clip).map(|clip| &clip.content) {
        Some(ClipContent::Midi { notes }) => notes.keys().copied().collect(),
        _ => Vec::new(),
    };
    let choice = rng.below(5);
    match choice {
        0 | 1 => Op::AddNote {
            track_id: fixture.track,
            clip_id: fixture.clip,
            note: new_note(rng),
        },
        2 if !notes.is_empty() => {
            let note_id = notes[rng.below(notes.len() as u64) as usize];
            let previous = doc.note(&fixture.clip, &note_id).expect("音符存在").clone();
            Op::ModifyNoteVelocity {
                track_id: fixture.track,
                clip_id: fixture.clip,
                note_id,
                old_vel: previous.velocity,
                new_vel: 1 + (rng.below(127) as u8),
            }
        }
        3 if !notes.is_empty() => {
            let note_id = notes[rng.below(notes.len() as u64) as usize];
            let previous = doc.note(&fixture.clip, &note_id).expect("音符存在").clone();
            Op::DeleteNote {
                track_id: fixture.track,
                clip_id: fixture.clip,
                note_id,
                previous_note: previous,
            }
        }
        _ => {
            let old_name = doc
                .clip_pool
                .get(&fixture.clip)
                .map(|clip| clip.name.clone())
                .unwrap_or_default();
            Op::SetClipName {
                clip_id: fixture.clip,
                old_name,
                new_name: format!("Clip {}", rng.below(97)),
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 32,
        max_shrink_iters: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// [MUST-GATE-010, ROAD-M1-006] 状态树逆向幂等性。
    #[test]
    fn state_tree_is_conserved_under_reverse_undo(seed in any::<u64>()) {
        let steps = sequence_steps();
        let (initial, fixture) = fixture_document();
        let mut doc = initial.clone();
        let mut rng = Rng(seed);
        let mut applied: Vec<Op> = Vec::with_capacity(steps);

        for step in 0..steps {
            let op = generate_op(&mut rng, &doc, &fixture);
            op.apply(&mut doc).unwrap_or_else(|error| {
                panic!("第 {step} 步生成的 {} 必须可应用: {error}", op.name())
            });
            if step % 64 == 0 {
                doc.validate().unwrap_or_else(|error| {
                    panic!("第 {step} 步 ({}) 之后文档必须合法: {error}", op.name())
                });
            }
            applied.push(op);
        }
        prop_assert_eq!(applied.len(), steps);

        for (index, op) in applied.iter().rev().enumerate() {
            let inverse = op.invert(&doc).unwrap_or_else(|error| {
                panic!("撤销第 {index} 步 ({}) 时求逆失败: {error}", op.name())
            });
            inverse.apply(&mut doc).unwrap_or_else(|error| {
                panic!("撤销第 {index} 步 ({}) 时逆操作失败: {error}", op.name())
            });
        }
        doc.validate().expect("撤销到底后文档必须仍然合法");
        prop_assert_eq!(&doc, &initial);
    }
}
