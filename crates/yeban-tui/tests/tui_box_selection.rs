//! T-FIX-1473 红对照：编曲区/卷帘键盘框选 + 批量操作。
//!
//! 基线只有单对象编辑（`v` 未接、`clip_selection` 不存在），因此这些用例在
//! `495f9102` 上会红：框选后 Delete 只删光标那一个、`L` 只挪一个、复制粘贴只带一份。
//! 修复后必须一次处理框选命中的整组对象，且一次撤销回滚整组。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use yeban_tui::app::{App, ListView};
use yeban_tui::keymap::Pane;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn char_key(ch: char) -> KeyEvent {
    key(KeyCode::Char(ch))
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn focus_grid(app: &mut App) {
    if app.focus != Pane::Grid {
        app.handle_key(key(KeyCode::Tab));
    }
    assert_eq!(app.focus, Pane::Grid);
}

/// 起框：光标在 0 轨 0 小节，`v` 后 `l`（下一小节）+ `j`（下一轨）⇒
/// 命中 0 轨 [0,3840) 的 MIDI 摆放与 1 轨 [1920,2880) 的音频摆放。
fn select_two_clips(app: &mut App) {
    focus_grid(app);
    app.selected = 0;
    app.cursor_bar = 0;
    app.handle_key(char_key('v'));
    app.handle_key(char_key('l'));
    app.handle_key(char_key('j'));
}

#[test]
fn visual_box_selects_both_clips_and_batch_delete_removes_both() {
    let mut app = App::with_demo().expect("demo app");
    select_two_clips(&mut app);
    let track0 = app.track_ids[0];
    let track1 = app.track_ids[1];
    assert_eq!(app.project.tracks[&track0].clips.len(), 1);
    assert_eq!(app.project.tracks[&track1].clips.len(), 1);

    app.handle_key(key(KeyCode::Delete));
    assert!(
        app.project.tracks[&track0].clips.is_empty(),
        "0 轨框选命中后应一起删掉"
    );
    assert!(
        app.project.tracks[&track1].clips.is_empty(),
        "1 轨框选命中后应一起删掉"
    );
}

#[test]
fn visual_box_then_l_moves_the_whole_group_one_bar() {
    let mut app = App::with_demo().expect("demo app");
    select_two_clips(&mut app);
    let track0 = app.track_ids[0];
    let track1 = app.track_ids[1];
    let before0 = app.project.tracks[&track0]
        .clips
        .values()
        .next()
        .unwrap()
        .start_tick;
    let before1 = app.project.tracks[&track1]
        .clips
        .values()
        .next()
        .unwrap()
        .start_tick;
    let bar = app.bar_ticks();

    app.handle_key(char_key('L'));
    let after0 = app.project.tracks[&track0]
        .clips
        .values()
        .next()
        .unwrap()
        .start_tick;
    let after1 = app.project.tracks[&track1]
        .clips
        .values()
        .next()
        .unwrap()
        .start_tick;
    assert_eq!(after0, before0 + bar, "组内第一条应整体右移一小节");
    assert_eq!(after1, before1 + bar, "组内第二条应整体右移一小节");
}

#[test]
fn visual_box_copy_paste_carries_the_whole_group_with_relative_offsets() {
    let mut app = App::with_demo().expect("demo app");
    select_two_clips(&mut app);
    let pool_before = app.project.clip_pool.len();
    app.handle_key(ctrl('c'));
    assert_eq!(app.project.clip_pool.len(), pool_before, "复制不改工程");

    let target_index = app
        .track_ids
        .iter()
        .position(|id| {
            *id != app.project.master_bus_track_id && app.project.tracks[id].clips.is_empty()
        })
        .expect("一条空的接收轨");
    app.selected = target_index;
    app.cursor_bar = 0;
    app.handle_key(ctrl('v'));
    assert_eq!(
        app.project.clip_pool.len(),
        pool_before + 2,
        "框选两份必须粘贴两份新池条目"
    );
    let target = app.track_ids[target_index];
    let mut starts: Vec<u64> = app.project.tracks[&target]
        .clips
        .values()
        .map(|placement| placement.start_tick)
        .collect();
    starts.sort_unstable();
    assert_eq!(
        starts,
        vec![0, 1920],
        "粘贴必须保留组内相对偏移（最早一份落在光标）"
    );
}

#[test]
fn visual_box_then_shift_left_shortens_every_selected_clip() {
    let mut app = App::with_demo().expect("demo app");
    select_two_clips(&mut app);
    let track0 = app.track_ids[0];
    let track1 = app.track_ids[1];
    let before0 = app.project.tracks[&track0]
        .clips
        .values()
        .next()
        .unwrap()
        .duration_ticks;
    let before1 = app.project.tracks[&track1]
        .clips
        .values()
        .next()
        .unwrap()
        .duration_ticks;
    app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::SHIFT));
    let after0 = app.project.tracks[&track0]
        .clips
        .values()
        .next()
        .unwrap()
        .duration_ticks;
    let after1 = app.project.tracks[&track1]
        .clips
        .values()
        .next()
        .unwrap()
        .duration_ticks;
    assert_eq!(
        after0,
        before0 - yeban_app::host::ROLL_SNAP_GRID_TICKS,
        "0 轨片段应缩短一个吸附网格"
    );
    assert_eq!(
        after1,
        before1 - yeban_app::host::ROLL_SNAP_GRID_TICKS,
        "1 轨片段应缩短一个吸附网格"
    );
}

#[test]
fn visual_box_then_ctrl_shift_right_nudges_only_the_audio_clip_by_ms() {
    let mut app = App::with_demo().expect("demo app");
    select_two_clips(&mut app);
    let track0 = app.track_ids[0];
    let track1 = app.track_ids[1];
    let midi_offset = app.project.tracks[&track0]
        .clips
        .values()
        .next()
        .unwrap()
        .offset_samples;
    let audio_offset = app.project.tracks[&track1]
        .clips
        .values()
        .next()
        .unwrap()
        .offset_samples;
    app.handle_key(KeyEvent::new(
        KeyCode::Right,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
    assert_eq!(
        app.project.tracks[&track0]
            .clips
            .values()
            .next()
            .unwrap()
            .offset_samples,
        midi_offset,
        "MIDI 片段不参与毫秒微移"
    );
    assert_ne!(
        app.project.tracks[&track1]
            .clips
            .values()
            .next()
            .unwrap()
            .offset_samples,
        audio_offset,
        "音频片段应按毫秒微移改 offset"
    );
}

#[test]
fn visual_box_selects_notes_in_the_pitch_time_window_then_batch_delete() {
    let mut app = App::with_demo().expect("demo app");
    focus_grid(&mut app);
    let clip_id = app
        .project
        .clip_pool
        .values()
        .find(|entry| {
            matches!(
                entry.content,
                yeban_model::project::ClipContent::Midi { .. }
            )
        })
        .map(|entry| entry.id)
        .expect("演示 MIDI 片段");
    let mut found = None;
    for (index, track_id) in app.track_ids.iter().enumerate() {
        if let Some(placement) = app.project.tracks[track_id]
            .clips
            .values()
            .find(|placement| placement.clip_id == clip_id)
        {
            found = Some((index, placement.start_tick));
            break;
        }
    }
    let (index, start) = found.expect("应有引用该条目的摆放");
    app.selected = index;
    app.cursor_bar = usize::try_from(start / app.bar_ticks()).unwrap_or(0);
    app.handle_key(char_key('n'));
    assert!(matches!(app.list_view, Some(ListView::Notes { .. })));

    // 锚点 = 第一颗音符（tick 0 / 音高 60）；`4l` 把右边界推到 tick 960，
    // `4j` 把音高上界抬到 64 ⇒ 命中 0..1200 tick、音高 60..64 的两颗音符。
    app.handle_key(char_key('v'));
    app.handle_key(char_key('4'));
    app.handle_key(char_key('l'));
    app.handle_key(char_key('4'));
    app.handle_key(char_key('j'));
    let before = app.view_notes().len();
    assert_eq!(before, 6, "演示片段应有 6 颗音符");

    app.handle_key(key(KeyCode::Delete));
    assert_eq!(
        app.view_notes().len(),
        4,
        "框选命中两颗音符后应一次删除两颗"
    );
}
