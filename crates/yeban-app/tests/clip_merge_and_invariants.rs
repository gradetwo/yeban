// @ui-declaration-guard: 本文件含声明面契约判据（菜单入口与单一构造函数的接线声明），行为面由同文件模型/撤销测试覆盖；声明判据以 declares_ 命名。
// T-FIX-2003634：片段合并的 GUI 构造点，以及 split/copy 的三条不变量判据。
//
// 夹具 `filled_project()` 自带一条 MIDI 摆放 [0,3840) 与一条音频摆放 [1920,2880)。
// 合并夹具在首轨尾部追加两条首尾相接的 plain MIDI 摆放，音符分别落在
// 0/480 与 0，用来钉住“时长和 + 绝对 tick 音符多重集”守恒。

use std::collections::BTreeMap;

use yeban_app::host::{clip_split_ops_for, duplicate_clip_placement_ops_for, merge_clip_ops_for};
use yeban_model::ops::Op;
use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig};
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, MidiNote, YebanProjectV1};

fn note_signature(absolute_start: u64, note: &MidiNote) -> (u64, u8, u64, u8, Option<u8>) {
    (
        absolute_start,
        note.pitch,
        note.duration_ticks,
        note.velocity,
        note.channel,
    )
}

fn notes_of(
    project: &YebanProjectV1,
    placement: &ClipPlacement,
) -> Vec<(u64, u8, u64, u8, Option<u8>)> {
    let ClipContent::Midi { notes } = &project.clip_pool[&placement.clip_id].content else {
        panic!("夹具必须是 MIDI");
    };
    notes
        .values()
        .map(|note| note_signature(placement.start_tick + note.start_tick, note))
        .collect()
}

fn plain_placement(
    id: EntityId,
    clip_id: EntityId,
    start_tick: u64,
    duration_ticks: u64,
) -> ClipPlacement {
    ClipPlacement {
        id,
        clip_id,
        start_tick,
        duration_ticks,
        loop_config: LoopConfig::default(),
        muted: false,
        offset_samples: None,
        fade_in_ticks: None,
        fade_out_ticks: None,
        source_start_samples: None,
    }
}

fn add_merge_fixture(project: &mut YebanProjectV1) -> (String, String) {
    let track_id = *project
        .tracks
        .keys()
        .next()
        .expect("filled_project 至少一条轨道");
    let left_clip_id = EntityId::new();
    let right_clip_id = EntityId::new();
    let left_placement_id = EntityId::new();
    let right_placement_id = EntityId::new();

    let mut left_notes = BTreeMap::new();
    for (start, pitch, duration) in [(0_u64, 60_u8, 480_u64), (480, 64, 480)] {
        let note = MidiNote::new(EntityId::new(), start, pitch, duration);
        left_notes.insert(note.id, note);
    }
    let mut right_notes = BTreeMap::new();
    let note = MidiNote::new(EntityId::new(), 0, 67, 240);
    right_notes.insert(note.id, note);
    project.clip_pool.insert(
        left_clip_id,
        ClipPoolEntry {
            id: left_clip_id,
            name: "Merge Left".to_owned(),
            content: ClipContent::Midi { notes: left_notes },
        },
    );
    project.clip_pool.insert(
        right_clip_id,
        ClipPoolEntry {
            id: right_clip_id,
            name: "Merge Right".to_owned(),
            content: ClipContent::Midi { notes: right_notes },
        },
    );
    project.track_mut(&track_id).expect("首轨").clips.insert(
        left_placement_id,
        plain_placement(left_placement_id, left_clip_id, 7680, 960),
    );
    project.track_mut(&track_id).expect("首轨").clips.insert(
        right_placement_id,
        plain_placement(right_placement_id, right_clip_id, 8640, 480),
    );
    (
        left_placement_id.to_string(),
        right_placement_id.to_string(),
    )
}

#[test]
fn merge_clip_ops_for_preserves_duration_and_note_multiset_and_undoes_exactly() {
    let mut project = filled_project();
    let (left, right) = add_merge_fixture(&mut project);
    let before = project.clone();
    let selected = [left.clone(), right.clone()];

    let (ops, new_id) = merge_clip_ops_for(&project, &selected).expect("两条相邻 MIDI 必须可合并");
    assert_eq!(ops.len(), 1, "合并必须是一条原子 op");
    assert!(matches!(ops[0], Op::MergeClipPlacements { .. }));

    let left_placement = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .find(|placement| placement.id.to_string() == left)
        .expect("左摆放");
    let right_placement = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .find(|placement| placement.id.to_string() == right)
        .expect("右摆放");
    let mut old_notes = notes_of(&project, left_placement);
    old_notes.extend(notes_of(&project, right_placement));
    old_notes.sort_unstable();
    let duration_sum = left_placement.duration_ticks + right_placement.duration_ticks;

    for op in &ops {
        op.apply(&mut project).expect("合并必须成立");
    }
    let merged = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .find(|placement| placement.id.to_string() == new_id)
        .expect("合并件必须存在");
    assert_eq!(merged.start_tick, 7680);
    assert_eq!(merged.duration_ticks, duration_sum, "时长和必须守恒");
    assert_eq!(merged.duration_ticks, 1440);
    let mut new_notes = notes_of(&project, merged);
    new_notes.sort_unstable();
    assert_eq!(new_notes, old_notes, "音符多重集必须守恒（按绝对 tick）");

    for op in ops.iter().rev() {
        op.apply_inverse(&mut project).expect("合并撤销");
    }
    assert_eq!(project, before, "合并撤销必须精确还原");
}

#[test]
fn split_preserves_total_duration_and_undoes_exactly() {
    let project = filled_project();
    let before = project.clone();
    let midi = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .find(|placement| {
            matches!(
                project.clip_pool[&placement.clip_id].content,
                ClipContent::Midi { .. }
            )
        })
        .expect("MIDI 摆放");
    let total_before: u64 = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .map(|placement| placement.duration_ticks)
        .sum();

    let (ops, right_id) =
        clip_split_ops_for(&project, &midi.id.to_string(), 2400).expect("MIDI 必须可切分");
    let mut project = project;
    for op in &ops {
        op.apply(&mut project).expect("切分 op");
    }
    let total_after: u64 = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .map(|placement| placement.duration_ticks)
        .sum();
    assert_eq!(total_after, total_before, "split 前后总时长和必须不变");
    let right = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .find(|placement| placement.id.to_string() == right_id)
        .expect("右半");
    assert_eq!(right.start_tick, 2400);

    for op in ops.iter().rev() {
        op.apply_inverse(&mut project).expect("切分撤销");
    }
    assert_eq!(project, before, "split 撤销必须精确还原");
}

#[test]
fn copy_is_independent_and_undoes_exactly() {
    let project = filled_project();
    let before = project.clone();
    let midi_id = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .find(|placement| {
            matches!(
                project.clip_pool[&placement.clip_id].content,
                ClipContent::Midi { .. }
            )
        })
        .expect("MIDI 摆放")
        .id
        .to_string();

    let (ops, new_id) =
        duplicate_clip_placement_ops_for(&project, &midi_id).expect("MIDI 必须可复制");
    let mut project = project;
    for op in &ops {
        op.apply(&mut project).expect("复制 op");
    }
    let original = before
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .find(|placement| placement.id.to_string() == midi_id)
        .expect("原摆放");
    let copy = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .find(|placement| placement.id.to_string() == new_id)
        .expect("副本");
    assert_ne!(copy.clip_id, original.clip_id, "副本必须有独立 clip 条目");

    let original_content = before.clip_pool[&original.clip_id].content.clone();
    let ClipContent::Midi { notes } = &mut project
        .clip_pool
        .get_mut(&copy.clip_id)
        .expect("副本 clip")
        .content
    else {
        panic!("副本必须是 MIDI");
    };
    for note in notes.values_mut() {
        note.pitch = note.pitch.saturating_add(7);
    }
    assert_eq!(
        project.clip_pool[&original.clip_id].content, original_content,
        "改副本不得影响原音符集"
    );

    for op in ops.iter().rev() {
        op.apply_inverse(&mut project).expect("复制撤销");
    }
    assert_eq!(project, before, "copy 撤销必须精确还原");
}

/// 「合并可达」的另一半：菜单项必须真的转发到宿主命令臂，且宿主里只有
/// `merge_clip_ops_for` 一处构造 `Op::MergeClipPlacements`（不许多长第二入口）。
#[test]
fn declares_merge_menu_command_is_wired_to_the_single_constructor() {
    const APP: &str = include_str!("../ui/app.slint");
    const HOST: &str = include_str!("../src/host.rs");
    assert!(
        APP.contains(r#"command-execute("merge-clips")"#),
        "编辑菜单缺少合并入口"
    );
    assert!(APP.contains("合并相邻片段"), "编辑菜单缺少合并文案");
    assert!(
        APP.contains("enabled: root.selected-clip-ulids.length > 1"),
        "合并在少于两条时未禁用"
    );
    assert!(
        HOST.contains(r#""merge-clips" =>"#),
        "宿主缺少 merge-clips 命令臂"
    );
    assert_eq!(
        HOST.matches("Op::MergeClipPlacements {").count(),
        1,
        "Op::MergeClipPlacements 必须只有一个 GUI 构造点"
    );
}
