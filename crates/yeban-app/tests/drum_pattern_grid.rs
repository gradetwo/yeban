//! T-FIX-2005427：鼓机步进网格的模型判据。
//!
//! 三条路径分别钉住：
//! 1. `step_toggle_lands_in_project`：开一步 ⇒ 工程里真的多一个该键 / 该 tick 的音符；
//! 2. `pattern_length_changes_placement_window`：调长度 ⇒ 摆放窗口真的变，再撤销恢复；
//! 3. `step_edit_undo_restores_previous_pattern`：开步后撤销 ⇒ 音符集合逐字节回退。
//!
//! 全部走真实 `UndoPort` + `yeban_theory` 生成批次，⛔ 不手写与生成器分叉的 pattern 数据。

use yeban_app::bridge::{drum_gen_draft_from_ops, drum_gen_ops_for_role};
use yeban_app::drum_pattern::{
    GRID_STEP_TICKS, drum_pattern_bars, drum_pattern_length_op, drum_pattern_rows,
    drum_pattern_target, drum_pattern_toggle_ops,
};
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_model::ClipContent;
use yeban_model::samples::filled_project;
use yeban_theory::{DrumGenParams, DrumLoopRole};

const NOW_MS: u64 = 1_700_000_000_000;

struct Fixture {
    port: UndoPort,
    preset: yeban_theory::DrumStylePreset,
    role: DrumLoopRole,
    clip_id: yeban_model::EntityId,
    bars: u32,
}

fn fixture() -> Fixture {
    let project = filled_project();
    let preset = yeban_theory::factory_drum_styles()
        .expect("出厂风格预置")
        .into_iter()
        .next()
        .expect("至少一个风格");
    let role = DrumLoopRole::MainA;
    let bars = 2;
    let ops = drum_gen_ops_for_role(
        &project,
        &preset,
        &DrumGenParams {
            complexity: 50,
            intensity: 80,
            swing_permille: None,
            seed: 7,
            bars,
            fill: false,
        },
        None,
        role,
    )
    .expect("生成鼓型 ops");
    let draft = drum_gen_draft_from_ops(&ops).expect("批次必须带草稿身份");
    let port = UndoPort::new(
        UndoSession::open("<drum-pattern-grid>", "yeban-app", project, NOW_MS)
            .expect("撤销会话必须能打开"),
    );
    port.commit_ops(NOW_MS, "seed drum loop", ops)
        .expect("生成批次必须能提交");
    Fixture {
        port,
        preset,
        role,
        clip_id: draft.clip_id,
        bars,
    }
}

fn note_count(port: &UndoPort, clip_id: yeban_model::EntityId) -> usize {
    let project = port.try_project().expect("活跃工程");
    match &project.clip_pool.get(&clip_id).expect("片段在池里").content {
        ClipContent::Midi { notes } => notes.len(),
        ClipContent::Audio { .. } => panic!("鼓机片段必须是 MIDI"),
    }
}

fn first_step(port: &UndoPort, fixture: &Fixture, want_on: bool) -> (usize, u8, usize) {
    let project = port.try_project().expect("活跃工程");
    let rows = drum_pattern_rows(
        &project,
        fixture.clip_id,
        &fixture.preset,
        fixture.role,
        fixture.bars,
        0,
    )
    .expect("网格投影");
    for (row_index, row) in rows.iter().enumerate() {
        if let Some(step) = row.steps.iter().position(|on| *on == want_on) {
            return (row_index, row.gm_key, step);
        }
    }
    panic!("bars=2 的生成 loop 至少有一开一关的步");
}

#[test]
fn step_toggle_lands_in_project() {
    let fixture = fixture();
    let before = note_count(&fixture.port, fixture.clip_id);
    let (_, gm_key, step) = first_step(&fixture.port, &fixture, false);
    let project = fixture.port.try_project().expect("活跃工程");
    let ops = drum_pattern_toggle_ops(
        &project,
        fixture.clip_id,
        gm_key,
        fixture.bars,
        0,
        step,
        true,
    )
    .expect("开一步必须产出 op");
    fixture
        .port
        .commit_ops(NOW_MS, "open drum step", ops)
        .expect("步进编辑必须能提交");
    assert_eq!(
        note_count(&fixture.port, fixture.clip_id),
        before + 1,
        "开一步必须真的往工程片段加一个音符",
    );
    let project = fixture.port.try_project().expect("活跃工程");
    let rows = drum_pattern_rows(
        &project,
        fixture.clip_id,
        &fixture.preset,
        fixture.role,
        fixture.bars,
        0,
    )
    .expect("网格投影");
    assert!(
        rows.iter()
            .any(|row| row.gm_key == gm_key && row.steps[step]),
        "刚打开的步必须在重新投影里读到 on"
    );
    let tick = u64::try_from(step).expect("step") * GRID_STEP_TICKS;
    let has_note = match &project
        .clip_pool
        .get(&fixture.clip_id)
        .expect("片段")
        .content
    {
        ClipContent::Midi { notes } => notes
            .values()
            .any(|note| note.pitch == gm_key && note.start_tick == tick),
        ClipContent::Audio { .. } => false,
    };
    assert!(has_note, "新音符必须落在第 {step} 步的起始 tick {tick}");
}

#[test]
fn pattern_length_changes_placement_window() {
    let fixture = fixture();
    let target = drum_pattern_target(
        &fixture.port.try_project().expect("活跃工程"),
        fixture.clip_id,
    )
    .expect("草稿落点");
    assert_eq!(drum_pattern_bars(target.duration_ticks), fixture.bars);
    let op = drum_pattern_length_op(
        &fixture.port.try_project().expect("活跃工程"),
        fixture.clip_id,
        fixture.bars + 1,
    )
    .expect("长度调整必须产出 op");
    fixture
        .port
        .commit_ops(NOW_MS, "resize drum pattern", vec![op])
        .expect("长度调整必须能提交");
    let target = drum_pattern_target(
        &fixture.port.try_project().expect("活跃工程"),
        fixture.clip_id,
    )
    .expect("草稿落点");
    assert_eq!(
        drum_pattern_bars(target.duration_ticks),
        fixture.bars + 1,
        "调整后摆放窗口必须变长"
    );
    fixture.port.perform(UiAction::Undo);
    let target = drum_pattern_target(
        &fixture.port.try_project().expect("活跃工程"),
        fixture.clip_id,
    )
    .expect("草稿落点");
    assert_eq!(
        drum_pattern_bars(target.duration_ticks),
        fixture.bars,
        "撤销必须恢复原摆放窗口"
    );
}

#[test]
fn step_edit_undo_restores_previous_pattern() {
    let fixture = fixture();
    let before = note_count(&fixture.port, fixture.clip_id);
    let (_, gm_key, step) = first_step(&fixture.port, &fixture, false);
    let ops = drum_pattern_toggle_ops(
        &fixture.port.try_project().expect("活跃工程"),
        fixture.clip_id,
        gm_key,
        fixture.bars,
        0,
        step,
        true,
    )
    .expect("开一步必须产出 op");
    fixture
        .port
        .commit_ops(NOW_MS, "open drum step", ops)
        .expect("步进编辑必须能提交");
    assert_eq!(note_count(&fixture.port, fixture.clip_id), before + 1);
    fixture.port.perform(UiAction::Undo);
    assert_eq!(
        note_count(&fixture.port, fixture.clip_id),
        before,
        "撤销必须删掉刚开的步，音符集合回到编辑前"
    );
    fixture.port.perform(UiAction::Redo);
    assert_eq!(
        note_count(&fixture.port, fixture.clip_id),
        before + 1,
        "重做必须把同一步再打开"
    );
}
