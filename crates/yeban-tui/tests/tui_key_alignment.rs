//! T-FIX-1470：TUI 键位对齐核查的判据。
//!
//! 覆盖本单补线与当前 main 已落地的关键落点：节拍器/预备拍、新建轨、F2 轨改名、
//! 移轨、片段静音/原位复制/毫秒微移、垂直缩放，以及无 TUI 对应物时**响亮说明**
//! 而非静默吞键。
//! 每条都断言「改 → 撤销回原状」或「拒绝时日志给原因」。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use yeban_model::project::ClipContent;
use yeban_tui::app::App;
use yeban_tui::keymap::{Mode, Pane};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn key_with(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn ctrl_alt(ch: char) -> KeyEvent {
    key_with(KeyCode::Char(ch), KeyModifiers::CONTROL | KeyModifiers::ALT)
}

fn ctrl_shift(code: KeyCode) -> KeyEvent {
    key_with(code, KeyModifiers::CONTROL | KeyModifiers::SHIFT)
}

/// 选中放有指定池条目的轨、把焦点切到片段网格、光标移到摆放起点小节。
fn focus_clip(
    app: &mut App,
    clip_id: yeban_model::ids::EntityId,
) -> (usize, yeban_model::ids::EntityId) {
    let mut found = None;
    for (index, track_id) in app.track_ids.iter().enumerate() {
        let track = &app.project.tracks[track_id];
        if let Some(placement) = track.clips.values().find(|p| p.clip_id == clip_id) {
            found = Some((index, placement.id, placement.start_tick));
            break;
        }
    }
    let (index, placement_id, start) = found.expect("应有引用该条目的摆放");
    app.selected = index;
    if app.focus != Pane::Grid {
        app.handle_key(key(KeyCode::Tab));
    }
    assert_eq!(app.focus, Pane::Grid);
    app.cursor_bar = usize::try_from(start / app.bar_ticks()).unwrap_or(0);
    (index, placement_id)
}

fn midi_clip_id(app: &App) -> yeban_model::ids::EntityId {
    app.project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Midi { .. }))
        .map(|entry| entry.id)
        .expect("演示工程应有 MIDI 条目")
}

fn audio_clip_id(app: &App) -> yeban_model::ids::EntityId {
    app.project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Audio { .. }))
        .map(|entry| entry.id)
        .expect("演示工程应有音频条目")
}

#[test]
fn metronome_and_count_in_follow_the_document_ops() {
    let mut app = App::with_demo().expect("demo app");
    let before = app.project.transport;
    assert!(!before.metronome_enabled, "演示工程默认节拍器关");
    app.handle_key(ctrl_alt('n'));
    assert!(
        app.project.transport.metronome_enabled,
        "Ctrl+Alt+N 应开节拍器"
    );
    app.handle_key(ctrl_alt('n'));
    assert!(!app.project.transport.metronome_enabled, "再按应关");
    app.undo(2);
    assert_eq!(
        app.project.transport.metronome_enabled,
        before.metronome_enabled
    );

    let c0 = app.project.transport.count_in_bars;
    app.handle_key(ctrl_alt('d'));
    let c1 = app.project.transport.count_in_bars;
    assert_eq!(c1, yeban_app::host::next_count_in_bars(c0));
    app.handle_key(ctrl_alt('d'));
    assert_eq!(
        app.project.transport.count_in_bars,
        yeban_app::host::next_count_in_bars(c1)
    );
    app.undo(2);
    assert_eq!(app.project.transport.count_in_bars, c0, "撤销两步回原档");
}

#[test]
fn new_track_f2_rename_and_move_track_have_tui_landings() {
    let mut app = App::with_demo().expect("demo app");
    let before = app.track_ids.len();
    let before_ids = app.track_ids.clone();
    // GUI 键位：Ctrl+N = 新建工程，Ctrl+Shift+N = 新建轨（TUI 跟随 GUI）。
    app.handle_key(key_with(
        KeyCode::Char('n'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
    assert_eq!(app.track_ids.len(), before + 1, "Ctrl+Shift+N 应新建一条轨");
    let new_ids: Vec<_> = app
        .track_ids
        .iter()
        .filter(|id| !before_ids.contains(id))
        .copied()
        .collect();
    assert_eq!(new_ids.len(), 1, "应恰好新增一条轨");
    assert_eq!(
        app.selected_track_id(),
        Some(new_ids[0]),
        "新轨应被选中（不假设它一定在显示顺序末位）"
    );

    // F2 改的是选中**轨**，不是片段网格里的裸 `i` 片段名。
    app.focus = Pane::Grid;
    app.selected = 0;
    app.handle_key(key(KeyCode::F(2)));
    assert_eq!(app.mode, Mode::Insert, "F2 应进入改名态");
    assert_eq!(
        app.rename.as_deref(),
        Some(app.project.tracks[&app.track_ids[0]].name.as_str()),
        "F2 目标应是选中轨，而不是光标处片段"
    );
    app.handle_key(key(KeyCode::Esc));

    let order_before = app.project.display_track_ids();
    app.handle_key(ctrl_shift(KeyCode::Down));
    assert_ne!(
        app.project.display_track_ids(),
        order_before,
        "Ctrl+Shift+↓ 应下移选中轨"
    );
    app.undo(1);
    assert_eq!(
        app.project.display_track_ids(),
        order_before,
        "撤销移轨回原顺序"
    );

    app.undo(1);
    assert_eq!(app.track_ids.len(), before, "撤销新建轨");
}

#[test]
fn ctrl_n_starts_a_blank_project() {
    let mut app = App::with_demo().expect("demo app");
    let before_project_id = app.project.id;
    let before_ids = app.track_ids.clone();
    assert!(!before_ids.is_empty(), "演示工程应有轨");
    app.handle_key(key_with(KeyCode::Char('n'), KeyModifiers::CONTROL));
    // Ctrl+N = 新建空白工程（T-FIX-1482 / T-FIX-2002043），不是建轨：
    // 整个会话被空白工程替换，演示工程的轨一条也不剩。
    assert_ne!(app.project.id, before_project_id, "Ctrl+N 应替换为新建工程");
    assert!(
        app.track_ids.iter().all(|id| !before_ids.contains(id)),
        "新建空白工程后演示工程的轨应一条不剩，实得 {:?}（原 {:?}）",
        app.track_ids,
        before_ids
    );
    assert!(!app.dirty, "新建空白工程后应为干净会话");
    assert!(app.project_path.is_none(), "空白工程尚未落盘");
    assert!(
        app.log.iter().any(|line| line.contains("已新建空白工程")),
        "应记新建回执，实得 {:?}",
        app.log
    );
}

#[test]
fn clip_mute_duplicate_and_ms_nudge_use_shared_op_constructors() {
    let mut app = App::with_demo().expect("demo app");
    let midi = midi_clip_id(&app);
    let (index, placement_id) = focus_clip(&mut app, midi);
    let old_muted = app.project.tracks[&app.track_ids[index]].clips[&placement_id].muted;
    let pool_before = app.project.clip_pool.len();
    let clips_before = app.project.tracks[&app.track_ids[index]].clips.len();

    app.handle_key(key_with(KeyCode::Char('m'), KeyModifiers::CONTROL));
    assert_ne!(
        app.project.tracks[&app.track_ids[index]].clips[&placement_id].muted, old_muted,
        "Ctrl+M 应切换片段静音"
    );
    app.handle_key(key_with(KeyCode::Char('m'), KeyModifiers::CONTROL));
    assert_eq!(
        app.project.tracks[&app.track_ids[index]].clips[&placement_id].muted, old_muted,
        "再按回原值"
    );

    app.handle_key(key_with(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert_eq!(
        app.project.clip_pool.len(),
        pool_before + 1,
        "Ctrl+D 应复制池条目"
    );
    assert_eq!(
        app.project.tracks[&app.track_ids[index]].clips.len(),
        clips_before + 1,
        "Ctrl+D 应新增摆放"
    );
    app.undo(1);
    assert_eq!(app.project.clip_pool.len(), pool_before, "撤销复制回池规模");
    assert_eq!(
        app.project.tracks[&app.track_ids[index]].clips.len(),
        clips_before,
        "撤销复制回摆放数"
    );

    // GUI `Shift+←/→` 在片段网格（无音符选区）改剪辑时长，不走音符那条。
    let (clip_index, clip_placement) = focus_clip(&mut app, midi);
    let old_duration =
        app.project.tracks[&app.track_ids[clip_index]].clips[&clip_placement].duration_ticks;
    app.handle_key(key_with(KeyCode::Right, KeyModifiers::SHIFT));
    assert_eq!(
        app.project.tracks[&app.track_ids[clip_index]].clips[&clip_placement].duration_ticks,
        old_duration + 240,
        "Shift+→ 应延长一个吸附网格"
    );
    app.undo(1);
    assert_eq!(
        app.project.tracks[&app.track_ids[clip_index]].clips[&clip_placement].duration_ticks,
        old_duration,
        "撤销剪辑时长"
    );

    // 毫秒微移：换到音频摆放（MIDI 应拒绝并说明）。
    let audio = audio_clip_id(&app);
    let (audio_index, audio_placement) = focus_clip(&mut app, audio);
    let old_offset = app.project.tracks[&app.track_ids[audio_index]].clips[&audio_placement]
        .offset_samples
        .unwrap_or(0);
    app.handle_key(ctrl_shift(KeyCode::Right));
    let new_offset = app.project.tracks[&app.track_ids[audio_index]].clips[&audio_placement]
        .offset_samples
        .unwrap_or(0);
    assert_eq!(new_offset, old_offset + 48, "48 kHz 下 +1 ms = +48 采样");
    app.undo(1);
    assert_eq!(
        app.project.tracks[&app.track_ids[audio_index]].clips[&audio_placement]
            .offset_samples
            .unwrap_or(0),
        old_offset,
        "撤销毫秒微移"
    );

    // MIDI 片段不接受毫秒微移：必须响亮给原因，且工程不动。
    let (midi_index, midi_placement) = focus_clip(&mut app, midi);
    let midi_before =
        app.project.tracks[&app.track_ids[midi_index]].clips[&midi_placement].offset_samples;
    app.handle_key(ctrl_shift(KeyCode::Right));
    assert_eq!(
        app.project.tracks[&app.track_ids[midi_index]].clips[&midi_placement].offset_samples,
        midi_before,
        "MIDI 片段⛔ 不应被毫秒微移"
    );
    assert!(
        app.log
            .last()
            .is_some_and(|line| line.contains("只作用于音频片段")),
        "拒绝应写明原因：{:?}",
        app.log.last()
    );
}

#[test]
fn vertical_zoom_and_context_menu_are_not_silent() {
    let mut app = App::with_demo().expect("demo app");
    let percent_before = app.height_percent();
    app.handle_key(key_with(KeyCode::Up, KeyModifiers::CONTROL));
    assert_ne!(
        app.height_percent(),
        percent_before,
        "Ctrl+↑ 应改全局高度乘子"
    );
    app.handle_key(key_with(KeyCode::Down, KeyModifiers::CONTROL));
    assert_eq!(app.height_percent(), percent_before, "Ctrl+↓ 应把乘子调回");

    app.focus = Pane::Tracks;
    app.handle_key(key_with(KeyCode::F(10), KeyModifiers::SHIFT));
    assert!(
        app.log
            .last()
            .is_some_and(|line| line.contains("TUI 无轨道右键菜单")),
        "Shift+F10 必须说明 TUI 没有右键菜单：{:?}",
        app.log.last()
    );
}
