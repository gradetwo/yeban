//! T-FIX-1540：TUI 片段右缘时值 / loop / fade 的模型等价操作判据。
//!
//! 审计前提：当前 main 的 GUI 编曲区只有整段拖动与框选，没有 trim/fade/loop
//! 命中区；`cycle-range-band` 是视图带。因此本套件只钉**模型层真实存在**的
//! 三种写操作（duration / loop / fade），并要求一次提交一步撤销、越界响亮拒绝。
//! 左缘裁剪没有原子 op，判据要求它**响亮拒绝且不动模型**。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use yeban_model::ids::EntityId;
use yeban_model::project::ClipContent;
use yeban_tui::app::App;
use yeban_tui::keymap::Pane;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn last_log(app: &App) -> String {
    app.log.last().cloned().unwrap_or_default()
}

/// 把光标落到演示工程三轨那处音频摆放 [5760, 9600)，返回其身份。
fn focus_audio(app: &mut App) -> EntityId {
    let audio_id = app
        .project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Audio { .. }))
        .map(|entry| entry.id)
        .expect("演示工程应有音频池条目");
    let mut target = None;
    for (index, track_id) in app.track_ids.iter().enumerate() {
        let track = &app.project.tracks[track_id];
        if let Some(placement) = track
            .clips
            .values()
            .find(|p| p.clip_id == audio_id && p.start_tick == 5760)
        {
            target = Some((index, placement.id, placement.start_tick));
            break;
        }
    }
    let (index, placement_id, start) = target.expect("演示工程应有 [5760,9600) 音频摆放");
    app.selected = index;
    if app.focus != Pane::Grid {
        app.handle_key(key(KeyCode::Tab));
    }
    app.cursor_bar = usize::try_from(start / app.bar_ticks()).unwrap_or(0);
    placement_id
}

fn placement(app: &App, id: EntityId) -> yeban_model::project::ClipPlacement {
    app.project
        .tracks
        .values()
        .find_map(|track| track.clips.get(&id).cloned())
        .expect("摆放必须仍在工程里")
}

#[test]
fn trim_right_changes_duration_and_one_undo_restores_it() {
    let mut app = App::with_demo().expect("demo app");
    let id = focus_audio(&mut app);
    let before = placement(&app, id).duration_ticks;
    app.execute_command("clipedit trim right 960");
    let after = placement(&app, id);
    assert_eq!(after.duration_ticks, before - 960, "右缘裁剪一档 960 tick");
    assert!(
        last_log(&app).contains("右缘裁剪"),
        "成功应可核：{}",
        last_log(&app)
    );
    app.undo(1);
    assert_eq!(
        placement(&app, id).duration_ticks,
        before,
        "一步撤销还原时值"
    );
}

#[test]
fn trim_past_one_tick_is_refused_loudly_and_leaves_the_model_alone() {
    let mut app = App::with_demo().expect("demo app");
    let id = focus_audio(&mut app);
    let before = placement(&app, id);
    app.execute_command("clipedit trim right 999999");
    assert_eq!(placement(&app, id), before, "越界不得提交半批");
    assert!(
        last_log(&app).contains("至少留 1 tick"),
        "越界必须响亮拒绝：{}",
        last_log(&app)
    );
}

#[test]
fn loop_range_writes_the_model_and_one_undo_restores_it() {
    let mut app = App::with_demo().expect("demo app");
    let id = focus_audio(&mut app);
    let before = placement(&app, id).loop_config;
    app.execute_command("clipedit loop 0 960");
    let after = placement(&app, id).loop_config;
    assert!(after.enabled, "loop 区间必须真的启用");
    assert_eq!((after.start_tick, after.end_tick), (0, 960));
    app.undo(1);
    assert_eq!(
        placement(&app, id).loop_config,
        before,
        "一步撤销还原循环配置"
    );
}

#[test]
fn loop_beyond_the_placement_end_is_refused_loudly() {
    let mut app = App::with_demo().expect("demo app");
    let id = focus_audio(&mut app);
    let before = placement(&app, id).loop_config;
    app.execute_command("clipedit loop 0 5000");
    assert_eq!(placement(&app, id).loop_config, before, "越界不得写模型");
    assert!(
        last_log(&app).contains("超出摆放时值"),
        "越界必须响亮拒绝：{}",
        last_log(&app)
    );
    // 没有合法区间时 `on` 也不能凭空造一个 0..0 的启用态。
    app.execute_command("clipedit loop on");
    assert_eq!(placement(&app, id).loop_config, before);
    assert!(
        last_log(&app).contains("还没有合法循环区间"),
        "on 无区间必须响亮拒绝：{}",
        last_log(&app)
    );
}

#[test]
fn fade_in_writes_the_model_and_one_undo_restores_it() {
    let mut app = App::with_demo().expect("demo app");
    let id = focus_audio(&mut app);
    let before = placement(&app, id);
    app.execute_command("clipedit fade in 240");
    let after = placement(&app, id);
    assert_eq!(after.fade_in_ticks, Some(240));
    assert_eq!(
        after.fade_out_ticks, before.fade_out_ticks,
        "另一侧不得被顺带改掉"
    );
    app.undo(1);
    assert_eq!(placement(&app, id), before, "一步撤销还原淡值");
}

#[test]
fn loop_off_keeps_the_range_and_one_undo_restores_the_enabled_state() {
    let mut app = App::with_demo().expect("demo app");
    let id = focus_audio(&mut app);
    app.execute_command("clipedit loop 0 960");
    let enabled = placement(&app, id).loop_config;
    app.execute_command("clipedit loop off");
    let off = placement(&app, id).loop_config;
    assert!(!off.enabled, "off 必须真的关闭");
    assert_eq!(
        (off.start_tick, off.end_tick),
        (enabled.start_tick, enabled.end_tick),
        "关闭时保留区间"
    );
    app.undo(1);
    assert_eq!(
        placement(&app, id).loop_config,
        enabled,
        "一步撤销还原启用态"
    );
}

#[test]
fn fade_in_and_out_sum_is_refused_loudly() {
    let mut app = App::with_demo().expect("demo app");
    let id = focus_audio(&mut app);
    app.execute_command("clipedit fade in 2000");
    let after_in = placement(&app, id);
    assert_eq!(after_in.fade_in_ticks, Some(2000));
    app.execute_command("clipedit fade out 2000");
    assert_eq!(placement(&app, id), after_in, "in+out > 时值时必须整批拒绝");
    assert!(
        last_log(&app).contains("淡化越界"),
        "和越界必须响亮拒绝：{}",
        last_log(&app)
    );
}

#[test]
fn fade_beyond_the_placement_end_is_refused_loudly() {
    let mut app = App::with_demo().expect("demo app");
    let id = focus_audio(&mut app);
    let before = placement(&app, id);
    app.execute_command("clipedit fade out 5000");
    assert_eq!(placement(&app, id), before, "越界不得写模型");
    assert!(
        last_log(&app).contains("淡化越界"),
        "越界必须响亮拒绝：{}",
        last_log(&app)
    );
}

#[test]
fn fade_on_midi_is_refused_because_it_would_be_a_fake_switch() {
    let mut app = App::with_demo().expect("demo app");
    let midi_id = app
        .project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Midi { .. }))
        .map(|entry| entry.id)
        .expect("演示工程应有 MIDI 池条目");
    let mut target = None;
    for (index, track_id) in app.track_ids.iter().enumerate() {
        let track = &app.project.tracks[track_id];
        if let Some(placement) = track.clips.values().find(|p| p.clip_id == midi_id) {
            target = Some((index, placement.id, placement.start_tick));
            break;
        }
    }
    let (index, placement_id, start) = target.expect("演示工程应有 MIDI 摆放");
    app.selected = index;
    if app.focus != Pane::Grid {
        app.handle_key(key(KeyCode::Tab));
    }
    app.cursor_bar = usize::try_from(start / app.bar_ticks()).unwrap_or(0);
    let before = placement(&app, placement_id);
    app.execute_command("clipedit fade in 240");
    assert_eq!(placement(&app, placement_id), before, "MIDI 淡值不得写模型");
    assert!(
        last_log(&app).contains("MIDI 片段"),
        "必须说明为何拒绝：{}",
        last_log(&app)
    );
}

#[test]
fn trim_left_is_refused_with_the_missing_atomic_op_named() {
    let mut app = App::with_demo().expect("demo app");
    let id = focus_audio(&mut app);
    let before = placement(&app, id);
    app.execute_command("clipedit trim left 240");
    assert_eq!(placement(&app, id), before, "无原子 op 时不得动模型");
    let log = last_log(&app);
    assert!(log.contains("左缘裁剪未落"), "必须响亮说明：{log}");
    assert!(log.contains("原子 op"), "必须点名缺的是什么：{log}");
}

#[test]
fn bulk_fade_is_all_or_nothing() {
    let mut app = App::with_demo().expect("demo app");
    let audio_id = focus_audio(&mut app);
    let midi_placement = app
        .project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .find(|p| {
            app.project
                .clip_pool
                .get(&p.clip_id)
                .is_some_and(|entry| matches!(entry.content, ClipContent::Midi { .. }))
        })
        .map(|p| p.id)
        .expect("演示工程应有 MIDI 摆放");
    let audio_before = placement(&app, audio_id);
    let midi_before = placement(&app, midi_placement);
    app.clip_selection = [audio_id, midi_placement].into_iter().collect();
    app.execute_command("clipedit fade in 240");
    assert_eq!(
        placement(&app, audio_id),
        audio_before,
        "整批拒绝时音频也不得写"
    );
    assert_eq!(placement(&app, midi_placement), midi_before);
    assert!(
        last_log(&app).contains("MIDI 片段"),
        "批量拒绝必须响亮：{}",
        last_log(&app)
    );
}
