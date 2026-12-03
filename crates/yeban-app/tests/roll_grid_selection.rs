//! T-FIX-579：卷帘网格选择（1/1..1/64 / 附点 / 三连音）与摇摆量化。
//!
//! 判据只钉**换算与展开**，不依赖窗口：网格 tick 的唯一换算
//! [`roll_grid_ticks_for`]，摇摆落点 [`quantize_tick_with_swing`]，以及
//! 片段量化展开 [`quantize_clip_ops_for_with_swing`]。

use yeban_app::bridge::ViewState;
use yeban_app::host::{
    RollGridMode, quantize_clip_ops_for_with_swing, quantize_tick_with_swing, roll_grid_base_ticks,
    roll_grid_step_ticks, roll_grid_ticks_for, roll_snap_ticks_for,
};
use yeban_model::YebanProjectV1;
use yeban_model::clip_ops::quantize_micro_timing;
use yeban_model::ops::Op;
use yeban_model::samples::filled_project;

/// 权威工程里第一个带音符的 MIDI 片段：（摆放 ULID，片段身份）。
fn first_midi_clip(project: &YebanProjectV1) -> (String, yeban_model::EntityId) {
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            if let Some(entry) = project.clip_pool.get(&placement.clip_id)
                && entry.content.notes().is_some_and(|notes| !notes.is_empty())
            {
                return (placement.id.to_canonical_string(), placement.clip_id);
            }
        }
    }
    panic!("filled_project 必须含至少一个带音符的 MIDI 片段");
}

/// 同一像素位移在两种网格下必须落到**不同** tick —— 网格选择真的进了吸附换算。
#[test]
fn the_same_pixel_offset_snaps_to_different_ticks_after_grid_switch() {
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    // 横向 40px × 30 tick/px = 1200 tick。
    let sixteenth = view.snapped_tick_at(
        0.0,
        40.0,
        roll_grid_ticks_for(4, Some(RollGridMode::Straight)),
    );
    let quarter = view.snapped_tick_at(
        0.0,
        40.0,
        roll_grid_ticks_for(2, Some(RollGridMode::Straight)),
    );
    assert_eq!(sixteenth, 1200, "1/16（240 tick）应吸到 1200");
    assert_eq!(quarter, 960, "1/4（960 tick）应吸到 960");
    assert_ne!(
        sixteenth, quarter,
        "网格切换后同一像素位移必须落到不同 tick（否则选择器只是装饰）"
    );
}

/// 1/1..1/64 / 附点 / 三连音的 tick 表（PPQ 960，单一换算）。
#[test]
fn musical_grid_units_map_to_the_exact_ppq_ticks() {
    let straight: Vec<u64> = (0..7)
        .map(|index| roll_grid_ticks_for(index, Some(RollGridMode::Straight)))
        .collect();
    assert_eq!(straight, vec![3840, 1920, 960, 480, 240, 120, 60]);

    assert_eq!(
        roll_grid_ticks_for(4, Some(RollGridMode::Dotted)),
        360,
        "1/16 附点 = 360 tick"
    );
    assert_eq!(
        roll_grid_ticks_for(4, Some(RollGridMode::Triplet)),
        160,
        "1/16 三连音 = 160 tick"
    );
    assert_eq!(
        roll_grid_ticks_for(2, Some(RollGridMode::Dotted)),
        1440,
        "1/4 附点 = 1440 tick"
    );
    assert_eq!(
        roll_grid_ticks_for(2, Some(RollGridMode::Triplet)),
        640,
        "1/4 三连音 = 640 tick"
    );
}

/// 摇摆 0% 与旧 `quantize_tick` 逐位一致；50% 把后一格推后半格。
#[test]
fn swing_zero_is_bit_identical_and_half_swing_delays_the_offbeat() {
    for start in [0_u64, 100, 240, 360, 480, 1_200, 2_401] {
        assert_eq!(
            quantize_tick_with_swing(start, 240, 1000, 0),
            yeban_model::clip_ops::quantize_tick(start, 240, 1000),
            "swing=0 必须与旧量化逐位一致（start={start}）"
        );
    }
    // 240 tick 网格：后一格 240 → 50% 推后 60 tick = 300。
    assert_eq!(quantize_tick_with_swing(240, 240, 1000, 500), 300);
    assert_eq!(quantize_tick_with_swing(250, 240, 1000, 500), 300);
    // 强度 50% ⇒ 只走一半位移。
    assert_eq!(quantize_tick_with_swing(240, 240, 500, 500), 270);
}

/// 片段展开真的用摇摆落点：每颗音符的新起点等于逐音符纯函数结果。
#[test]
fn clip_quantize_expansion_uses_the_swung_grid() {
    let mut project = filled_project();
    let (clip_ulid, clip_id) = first_midi_clip(&project);
    // 构造一颗**后格**音符（240 = 1/16 网格的第 1 个奇数格）⇒ 50% 摇摆必须把它推后。
    {
        let entry = project.clip_pool.get_mut(&clip_id).expect("片段在池里");
        let notes = entry.content.notes_mut().expect("夹具前提：MIDI 片段");
        if let Some(note) = notes.values_mut().next() {
            note.start_tick = 240;
        }
    }
    let notes = project
        .clip_pool
        .get(&clip_id)
        .and_then(|entry| entry.content.notes())
        .expect("夹具前提：MIDI 片段");

    // ⭐ T-FIX-1003：T-FIX-675 之后，强度 100% 的量化同时做两件事：
    //   ① 起点按摇摆网格吸附 ⇒ SetNoteTiming；
    //   ② 微时值按同一强度缩放（100% ⇒ 清零）⇒ SetNoteExpression。
    // 旧期望只数 ①，故尖端多出的那条表达式类 op 被误判为功能回归。
    let mut expected_timing: Vec<(yeban_model::EntityId, u64)> = Vec::new();
    let mut expected_micro: Vec<(yeban_model::EntityId, Option<i16>, Option<i16>)> = Vec::new();
    for (note_id, note) in notes.iter() {
        let snapped = quantize_tick_with_swing(note.start_tick, 240, 1000, 500);
        if snapped != note.start_tick {
            expected_timing.push((*note_id, snapped));
        }
        let scaled = quantize_micro_timing(note.micro_timing_ticks, 1000);
        if scaled != note.micro_timing_ticks {
            expected_micro.push((*note_id, note.micro_timing_ticks, scaled));
        }
    }

    let ops = quantize_clip_ops_for_with_swing(&project, &clip_ulid, 240, 1000, 500, None)
        .expect("量化展开");
    assert_eq!(
        ops.len(),
        expected_timing.len() + expected_micro.len(),
        "起点变化 + 微时值变化两类 op 都必须计入"
    );

    // 两类 op 分别计数、分别断言内容（⛔ 不再假设"量化只产 SetNoteTiming"）。
    let timing_ops: Vec<_> = ops
        .iter()
        .filter(|op| matches!(op, Op::SetNoteTiming { .. }))
        .collect();
    let expression_ops: Vec<_> = ops
        .iter()
        .filter(|op| matches!(op, Op::SetNoteExpression { .. }))
        .collect();
    assert_eq!(timing_ops.len(), expected_timing.len(), "起点类 op 条数");
    assert_eq!(
        expression_ops.len(),
        expected_micro.len(),
        "微时值类 op 条数"
    );

    for (op, (note_id, snapped)) in timing_ops.iter().zip(expected_timing.iter()) {
        let Op::SetNoteTiming {
            note_id: op_note,
            new_start_tick,
            ..
        } = op
        else {
            panic!("起点类必须是 SetNoteTiming");
        };
        assert_eq!(op_note, note_id, "身份按片段键序");
        assert_eq!(new_start_tick, snapped, "摇摆落点必须与纯函数逐位一致");
    }
    for (op, (note_id, old_micro, new_micro)) in expression_ops.iter().zip(expected_micro.iter()) {
        let Op::SetNoteExpression {
            note_id: op_note,
            old_probability,
            old_ratchet,
            old_micro_timing_ticks,
            new_probability,
            new_ratchet,
            new_micro_timing_ticks,
            ..
        } = op
        else {
            panic!("微时值类必须是 SetNoteExpression");
        };
        assert_eq!(op_note, note_id, "身份按片段键序");
        assert_eq!(old_micro_timing_ticks, old_micro, "原值必须是工程现值");
        assert_eq!(new_micro_timing_ticks, new_micro, "新值必须按纯函数缩放");
        assert_eq!(old_probability, new_probability, "量化不得改概率");
        assert_eq!(old_ratchet, new_ratchet, "量化不得改连击");
    }
    assert!(
        ops.iter().any(|op| matches!(op, Op::SetNoteTiming { old_start_tick, new_start_tick, .. } if *new_start_tick > *old_start_tick)),
        "50% 摇摆应至少把一颗后格音符推后"
    );
    assert!(
        expression_ops.iter().any(|op| matches!(
            op,
            Op::SetNoteExpression {
                old_micro_timing_ticks: Some(_),
                new_micro_timing_ticks: None,
                ..
            }
        )),
        "强度 100% 必须清掉工程里的微时值（T-FIX-675）"
    );
}

/// T-FIX-2003530：三级网格各自的量化落点都必须落在线（小节 / 拍 / 细分）。
///
/// 4/4、PPQ 960：1/1 = 3840（小节）、1/4 = 960（拍）、1/16 = 240（细分）。
/// 同一颗 2500 tick 的音符在三级下落到三个不同的网格线，且每个结果都能被
/// 自己的网格整除——这就是"量化后音符起点落在所选网格"。
#[test]
fn quantize_lands_on_bar_beat_and_subdivision_grids() {
    let cases = [(3840_u64, 3840_u64), (960, 2880), (240, 2400)];
    for (grid, expected) in cases {
        let snapped = quantize_tick_with_swing(2_500, grid, 1000, 0);
        assert_eq!(snapped, expected, "网格 {grid} 的最近线");
        assert_eq!(snapped % grid, 0, "量化结果必须落在所选网格上");
    }
    assert_ne!(cases[0].1, cases[1].1);
    assert_ne!(cases[1].1, cases[2].1);
}

/// T-FIX-2003530：缩放只把细分倍率按 2 的幂逐档变化，⛔ 不改变音乐单位。
#[test]
fn roll_grid_zoom_keeps_the_step_a_power_of_two_multiple() {
    let base = roll_grid_base_ticks(960, 960);
    assert_eq!(base, 240, "4/4 的基础细分是 1/16 = 240 tick");
    let steps: Vec<u64> = [15_u64, 30, 45, 60, 120, 240]
        .into_iter()
        .map(|tpp| roll_grid_step_ticks(960, 960, tpp))
        .collect();
    assert_eq!(steps, vec![240, 240, 480, 480, 960, 1920]);
    for step in steps {
        assert_eq!(step % base, 0, "细分步长必须是基础细分的整数倍");
        assert!(
            (step / base).is_power_of_two(),
            "{step} tick / {base} 必须是 2 的幂"
        );
    }
}

/// T-FIX-2003530：吸附开关两态——开 ⇒ 原网格；关 ⇒ 0（既有"不吸附"哨兵）。
#[test]
fn snap_switch_has_an_explicit_off_state() {
    assert_eq!(roll_snap_ticks_for(240, true), 240);
    assert_eq!(roll_snap_ticks_for(240, false), 0);
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    assert_eq!(view.snapped_tick_at(0.0, 39.0, 240), 1200);
    assert_eq!(view.snapped_tick_at(0.0, 39.0, 0), 1170);
}
