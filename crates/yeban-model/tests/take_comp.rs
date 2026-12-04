//! 多 take / comping 的模型侧判据（T-FIX-637）。
//!
//! 钉住四件事：
//!
//! | # | 判据 | 钉住什么 |
//! | :-- | :--- | :--- |
//! | 1 | [`switching_the_active_take_changes_the_rendered_clip`] | 工程 op 切激活 take ⇒ 投影分段换片段，且摆放自己的 clip_id 同步 |
//! | 2 | [`comp_regions_split_the_placement_and_override_the_take`] | comp 区间内改播指定 take、区间外回激活 take，相邻同片段合并 |
//! | 3 | [`legacy_project_without_take_groups_loads_and_renders_unchanged`] | 无 take 组的旧工程（JSON 里没有该键）装载成功、投影只有原摆放那一整段 |
//! | 4 | [`invalid_take_groups_are_rejected_loudly`] | 空组 / 越界下标 / 区间越界 / 区间重叠 / 与循环共存 ⇒ 各自的具体错误 |
//! | 5 | [`undo_restores_the_previous_group_and_clip_id`] | 结构逆把组与 clip_id 一起复原 |
//! | 6 | [`removing_a_placement_with_a_take_group_is_rejected`] | 带组删除响亮拒绝（不让组悬空） |

use std::str::FromStr;

use yeban_model::{
    AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, CompRegion, EntityId, LoopConfig,
    ModelError, Op, TakeGroup, TrackKind, TrackV3, YebanProjectV1,
};

fn id(index: u128) -> EntityId {
    EntityId::from_str(&format!("01J8ZQ{index:020}")).expect("canonical fixture ulid")
}

const DURATION_TICKS: u64 = 3_840;

struct Fixture {
    track: EntityId,
    take_a: EntityId,
    take_b: EntityId,
    placement: EntityId,
}

fn audio_clip(clip: EntityId, name: &str, byte: u8) -> ClipPoolEntry {
    ClipPoolEntry {
        id: clip,
        name: name.to_owned(),
        content: ClipContent::Audio {
            asset: AssetHash::of_bytes(&[byte; 16]),
            gain_db: 0.0,
            stretch_ratio: 1.0,
            pitch_shift_cents: 0.0,
        },
    }
}

/// 一份合法文档：主总线 + 一条音频轨 + 两条候选 take + 一条待 comp 的摆放。
fn fixture() -> (YebanProjectV1, Fixture) {
    let master = id(1);
    let track = id(2);
    let take_a = id(10);
    let take_b = id(11);
    let placement = id(50);

    let mut doc = YebanProjectV1 {
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    doc.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    doc.tracks.insert(
        track,
        TrackV3 {
            id: track,
            name: "Vox".to_owned(),
            kind: TrackKind::Audio,
            ..TrackV3::default()
        },
    );
    doc.clip_pool
        .insert(take_a, audio_clip(take_a, "Take 1", 1));
    doc.clip_pool
        .insert(take_b, audio_clip(take_b, "Take 2", 2));
    Op::AddClipPlacement {
        track_id: track,
        placement: ClipPlacement {
            id: placement,
            clip_id: take_a,
            start_tick: 0,
            duration_ticks: DURATION_TICKS,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    }
    .apply(&mut doc)
    .expect("fixture placement");
    for node in [master, track] {
        Op::AddRoutingNode { node }
            .apply(&mut doc)
            .expect("routing node");
    }

    (
        doc,
        Fixture {
            track,
            take_a,
            take_b,
            placement,
        },
    )
}

fn group(f: &Fixture, active: u32, comp: Vec<CompRegion>) -> TakeGroup {
    TakeGroup {
        id: f.placement,
        takes: vec![f.take_a, f.take_b],
        active_take: active,
        comp_regions: comp,
    }
}

fn set_group(
    doc: &mut YebanProjectV1,
    f: &Fixture,
    old: Option<TakeGroup>,
    new: Option<TakeGroup>,
) {
    let old_clip_id = doc.tracks[&f.track].clips[&f.placement].clip_id;
    let new_clip_id = new
        .as_ref()
        .and_then(TakeGroup::active_clip)
        .unwrap_or(old_clip_id);
    take_op(f, old_clip_id, new_clip_id, old, new)
        .apply(doc)
        .expect("SetClipTakes applies");
}

fn take_op(
    f: &Fixture,
    old_clip_id: EntityId,
    new_clip_id: EntityId,
    old_group: Option<TakeGroup>,
    new_group: Option<TakeGroup>,
) -> Op {
    Op::SetClipTakes {
        track_id: f.track,
        placement_id: f.placement,
        old_clip_id,
        new_clip_id,
        old_group,
        new_group,
    }
}

fn segments(doc: &YebanProjectV1, f: &Fixture) -> Vec<(EntityId, u64, u64)> {
    let placement = doc.tracks[&f.track].clips[&f.placement];
    doc.rendered_placement_segments(&placement)
        .into_iter()
        .map(|segment| (segment.clip_id, segment.start_tick, segment.end_tick))
        .collect()
}

#[test]
fn switching_the_active_take_changes_the_rendered_clip() {
    let (mut doc, f) = fixture();
    set_group(&mut doc, &f, None, Some(group(&f, 0, Vec::new())));
    assert_eq!(
        segments(&doc, &f),
        vec![(f.take_a, 0, DURATION_TICKS)],
        "active take 0 渲染整段 take A"
    );

    let previous = doc.take_groups[&f.placement].clone();
    set_group(&mut doc, &f, Some(previous), Some(group(&f, 1, Vec::new())));
    assert_eq!(
        segments(&doc, &f),
        vec![(f.take_b, 0, DURATION_TICKS)],
        "切到 take 1 后投影换成 take B"
    );
    assert_eq!(
        doc.tracks[&f.track].clips[&f.placement].clip_id, f.take_b,
        "op 同步摆放自己的 clip_id"
    );
    doc.validate().expect("switched document stays valid");
}

#[test]
fn comp_regions_split_the_placement_and_override_the_take() {
    let (mut doc, f) = fixture();
    let comp = vec![CompRegion {
        start_tick: 960,
        end_tick: 1_920,
        take: 1,
    }];
    set_group(&mut doc, &f, None, Some(group(&f, 0, comp)));
    assert_eq!(
        segments(&doc, &f),
        vec![
            (f.take_a, 0, 960),
            (f.take_b, 960, 1_920),
            (f.take_a, 1_920, DURATION_TICKS),
        ],
        "comp 区间内播 take B、区间外回 take A"
    );

    // 相邻同片段必须合并：区间 [960,1920) 指回 take A ⇒ 整段只剩一段 take A。
    let comp_same = vec![CompRegion {
        start_tick: 960,
        end_tick: 1_920,
        take: 0,
    }];
    let previous = doc.take_groups[&f.placement].clone();
    set_group(&mut doc, &f, Some(previous), Some(group(&f, 0, comp_same)));
    assert_eq!(
        segments(&doc, &f),
        vec![(f.take_a, 0, DURATION_TICKS)],
        "同片段相邻区间合并成一段"
    );
}

#[test]
fn legacy_project_without_take_groups_loads_and_renders_unchanged() {
    let (doc, f) = fixture();
    let json = serde_json::to_string(&doc).expect("serialize");
    assert!(
        !json.contains("take_groups"),
        "空表不写出：旧工程 / 无组工程逐字节不变"
    );
    let loaded: YebanProjectV1 = serde_json::from_str(&json).expect("legacy load");
    assert!(loaded.take_groups.is_empty());
    assert_eq!(
        segments(&loaded, &f),
        vec![(f.take_a, 0, DURATION_TICKS)],
        "没有组 ⇒ 投影就是摆放本身那一整段"
    );
    loaded.validate().expect("legacy document stays valid");
}

#[test]
fn invalid_take_groups_are_rejected_loudly() {
    let (mut doc, f) = fixture();

    // 空组
    let mut empty = group(&f, 0, Vec::new());
    empty.takes.clear();
    assert_eq!(
        Op::SetClipTakes {
            track_id: f.track,
            placement_id: f.placement,
            old_clip_id: f.take_a,
            new_clip_id: f.take_a,
            old_group: None,
            new_group: Some(empty.clone()),
        }
        .apply(&mut doc),
        Err(ModelError::TakeGroupEmpty {
            placement: f.placement
        })
    );

    // 激活下标越界
    let mut bad_active = group(&f, 5, Vec::new());
    bad_active.active_take = 5;
    assert_eq!(
        Op::SetClipTakes {
            track_id: f.track,
            placement_id: f.placement,
            old_clip_id: f.take_a,
            new_clip_id: f.take_a,
            old_group: None,
            new_group: Some(bad_active),
        }
        .apply(&mut doc),
        Err(ModelError::TakeIndexOutOfRange {
            placement: f.placement,
            take: 5,
            count: 2
        })
    );

    // comp 区间越界（超过摆放时值）
    let out_of_range = group(
        &f,
        0,
        vec![CompRegion {
            start_tick: 0,
            end_tick: DURATION_TICKS + 1,
            take: 0,
        }],
    );
    assert_eq!(
        Op::SetClipTakes {
            track_id: f.track,
            placement_id: f.placement,
            old_clip_id: f.take_a,
            new_clip_id: f.take_a,
            old_group: None,
            new_group: Some(out_of_range),
        }
        .apply(&mut doc),
        Err(ModelError::CompRegionOutOfRange {
            placement: f.placement,
            start_tick: 0,
            end_tick: DURATION_TICKS + 1,
            duration_ticks: DURATION_TICKS
        })
    );

    // comp 区间重叠
    let overlapping = group(
        &f,
        0,
        vec![
            CompRegion {
                start_tick: 0,
                end_tick: 1_920,
                take: 0,
            },
            CompRegion {
                start_tick: 960,
                end_tick: 2_880,
                take: 1,
            },
        ],
    );
    assert_eq!(
        Op::SetClipTakes {
            track_id: f.track,
            placement_id: f.placement,
            old_clip_id: f.take_a,
            new_clip_id: f.take_a,
            old_group: None,
            new_group: Some(overlapping),
        }
        .apply(&mut doc),
        Err(ModelError::CompRegionOverlap {
            placement: f.placement,
            start_tick: 960
        })
    );

    // 带组 + 循环：先开循环再挂组，装载校验必须拒收
    let mut looping = doc.tracks[&f.track].clips[&f.placement];
    looping.loop_config = LoopConfig {
        enabled: true,
        start_tick: 0,
        end_tick: 960,
    };
    doc.tracks
        .get_mut(&f.track)
        .expect("track")
        .clips
        .insert(f.placement, looping);
    doc.take_groups
        .insert(f.placement, group(&f, 0, Vec::new()));
    assert_eq!(
        doc.validate(),
        Err(ModelError::TakeGroupOnLoopingPlacement {
            placement: f.placement
        })
    );
}

#[test]
fn undo_restores_the_previous_group_and_clip_id() {
    let (mut doc, f) = fixture();
    let first = group(&f, 0, Vec::new());
    let second = group(&f, 1, Vec::new());
    let op = take_op(&f, f.take_a, f.take_a, None, Some(first.clone()));
    op.apply(&mut doc).expect("create group");
    let switch = take_op(&f, f.take_a, f.take_b, Some(first.clone()), Some(second));
    switch.apply(&mut doc).expect("switch take");
    assert_eq!(doc.tracks[&f.track].clips[&f.placement].clip_id, f.take_b);

    switch.apply_inverse(&mut doc).expect("undo switch");
    assert_eq!(doc.take_groups[&f.placement], first);
    assert_eq!(
        doc.tracks[&f.track].clips[&f.placement].clip_id, f.take_a,
        "撤销切换 take 同时复原摆放 clip_id"
    );

    op.apply_inverse(&mut doc).expect("undo creation");
    assert!(doc.take_groups.is_empty(), "撤销建组 ⇒ 表项消失");
    doc.validate().expect("document valid after undo");
}

#[test]
fn removing_a_placement_with_a_take_group_is_rejected() {
    let (mut doc, f) = fixture();
    set_group(&mut doc, &f, None, Some(group(&f, 0, Vec::new())));
    let placement = doc.tracks[&f.track].clips[&f.placement];
    assert_eq!(
        Op::RemoveClipPlacement {
            track_id: f.track,
            placement_id: f.placement,
            previous_placement: placement,
        }
        .apply(&mut doc),
        Err(ModelError::TakeGroupBlocksRemoval {
            placement: f.placement
        })
    );
    assert!(
        doc.tracks[&f.track].clips.contains_key(&f.placement),
        "拒绝后摆放仍在"
    );
}
