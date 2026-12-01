//! T-FIX-1538 红对照 / 绿判据：TUI 加选（Shift+V）与切换选（Ctrl+Shift+V）。
//!
//! 旧基线只有裸 `v` 的覆盖式框选（`refresh_visual_selection` 直接赋值），
//! 这些用例在旧逻辑上会红：Shift+V / Ctrl+Shift+V 无键义、旧选被覆盖、
//! 空命中清空旧选、批量删除作用于被覆盖后的集合。
//!
//! 键位与时值/音量键的冲突边界见 `RECEIPT`：
//! `Shift+←/→`（时值）、`Ctrl+Alt+↑/↓`（音量）均不落本单 V 系组合；
//! `Ctrl+V` 仍是 GUI `PasteClipboard`，绝不占用。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use yeban_app::bridge::SelectionCombineMode;
use yeban_tui::app::App;
use yeban_tui::keymap::Pane;

fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, mods)
}

fn focus_grid(app: &mut App) {
    if app.focus != Pane::Grid {
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    }
    assert_eq!(app.focus, Pane::Grid);
}

/// 在指定轨行/小节起一个框：先聚焦网格、定锚点，再送对应 V 键。
fn start_box(app: &mut App, row: usize, bar: usize, ch: char, mods: KeyModifiers) {
    focus_grid(app);
    app.selected = row;
    app.cursor_bar = bar;
    app.handle_key(key(KeyCode::Char(ch), mods));
}

/// 用裸 `v` 收框（任何 V 键在框选中都只收框）。
fn commit_box(app: &mut App) {
    app.handle_key(key(KeyCode::Char('v'), KeyModifiers::NONE));
    assert_eq!(app.visual_combine_mode(), None);
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

/// 某显示轨行上现存摆放的身份集（规范 ULID 文本）。
fn row_clip_ids(app: &App, row: usize) -> Vec<String> {
    let track_id = app.track_ids[row];
    app.project.tracks[&track_id]
        .clips
        .values()
        .map(|p| p.id.to_canonical_string())
        .collect()
}

/// 找一条没有摆放的显示轨行（master 除外）。
fn empty_row(app: &App) -> usize {
    app.track_ids
        .iter()
        .enumerate()
        .find(|(_, id)| {
            **id != app.project.master_bus_track_id && app.project.tracks[id].clips.is_empty()
        })
        .map(|(index, _)| index)
        .expect("演示工程应有一条空轨")
}

#[test]
fn shift_v_unions_new_hits_without_dropping_old_selection() {
    let mut app = App::with_demo().expect("demo app");
    // 覆盖式起框：0 轨 [0,3840) 的 MIDI 摆放。
    start_box(&mut app, 0, 0, 'v', KeyModifiers::NONE);
    assert_eq!(
        app.visual_combine_mode(),
        Some(SelectionCombineMode::Replace)
    );
    let old = sorted(app.selected_clip_ids());
    assert_eq!(old, sorted(row_clip_ids(&app, 0)));
    commit_box(&mut app);

    // 1 轨（旧选之外）Shift+V：命中 1 轨摆放，旧选必须保留。
    start_box(&mut app, 1, 0, 'V', KeyModifiers::SHIFT);
    assert_eq!(app.visual_combine_mode(), Some(SelectionCombineMode::Union));
    let mut expected = row_clip_ids(&app, 0);
    expected.extend(row_clip_ids(&app, 1));
    assert_eq!(sorted(app.selected_clip_ids()), sorted(expected));
}

#[test]
fn ctrl_shift_v_subtracts_only_the_hits_from_old_selection() {
    let mut app = App::with_demo().expect("demo app");
    // 先并出 0 + 1 轨两件。
    start_box(&mut app, 0, 0, 'v', KeyModifiers::NONE);
    commit_box(&mut app);
    start_box(&mut app, 1, 0, 'V', KeyModifiers::SHIFT);
    commit_box(&mut app);
    let mut both = row_clip_ids(&app, 0);
    both.extend(row_clip_ids(&app, 1));
    assert_eq!(sorted(app.selected_clip_ids()), sorted(both));

    // Ctrl+Shift+V 在 0 轨：只减去命中，1 轨旧选保留。
    start_box(
        &mut app,
        0,
        0,
        'V',
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    );
    assert_eq!(
        app.visual_combine_mode(),
        Some(SelectionCombineMode::Subtract)
    );
    assert_eq!(
        sorted(app.selected_clip_ids()),
        sorted(row_clip_ids(&app, 1))
    );
}

#[test]
fn empty_hit_preserves_old_selection_except_replace_clears() {
    let mut app = App::with_demo().expect("demo app");
    let blank = empty_row(&app);

    start_box(&mut app, 0, 0, 'v', KeyModifiers::NONE);
    let old = sorted(app.selected_clip_ids());
    commit_box(&mut app);

    // 空轨 union：空命中不动旧选。
    start_box(&mut app, blank, 0, 'V', KeyModifiers::SHIFT);
    assert_eq!(sorted(app.selected_clip_ids()), old);
    commit_box(&mut app);

    // 空轨 subtract：空命中不动旧选。
    start_box(
        &mut app,
        blank,
        0,
        'V',
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    );
    assert_eq!(sorted(app.selected_clip_ids()), old);
    commit_box(&mut app);

    // 空轨 replace：空命中清空旧选（锚点下无片段，回落也没有 ⇒ 空）。
    start_box(&mut app, blank, 0, 'v', KeyModifiers::NONE);
    assert!(app.selected_clip_ids().is_empty());
}

#[test]
fn batch_delete_acts_on_union_and_one_undo_restores_the_whole_group() {
    let mut app = App::with_demo().expect("demo app");
    let track0 = app.track_ids[0];
    let track1 = app.track_ids[1];

    start_box(&mut app, 0, 0, 'v', KeyModifiers::NONE);
    commit_box(&mut app);
    start_box(&mut app, 1, 0, 'V', KeyModifiers::SHIFT);
    commit_box(&mut app);

    app.handle_key(key(KeyCode::Delete, KeyModifiers::NONE));
    assert!(app.project.tracks[&track0].clips.is_empty());
    assert!(app.project.tracks[&track1].clips.is_empty());

    app.handle_key(key(KeyCode::Char('z'), KeyModifiers::CONTROL));
    assert_eq!(
        app.project.tracks[&track0].clips.len(),
        1,
        "一步撤销整组恢复"
    );
    assert_eq!(
        app.project.tracks[&track1].clips.len(),
        1,
        "一步撤销整组恢复"
    );
}

#[test]
fn batch_delete_after_subtract_spares_the_removed_clip_and_one_undo_restores() {
    let mut app = App::with_demo().expect("demo app");
    let track0 = app.track_ids[0];
    let track1 = app.track_ids[1];

    start_box(&mut app, 0, 0, 'v', KeyModifiers::NONE);
    commit_box(&mut app);
    start_box(&mut app, 1, 0, 'V', KeyModifiers::SHIFT);
    commit_box(&mut app);
    // 从并集里减去 0 轨 ⇒ 只剩 1 轨在选集里。
    start_box(
        &mut app,
        0,
        0,
        'V',
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    );
    commit_box(&mut app);

    app.handle_key(key(KeyCode::Delete, KeyModifiers::NONE));
    assert_eq!(
        app.project.tracks[&track0].clips.len(),
        1,
        "已被减去的 0 轨不应被删"
    );
    assert!(
        app.project.tracks[&track1].clips.is_empty(),
        "差集里剩下的 1 轨应被删"
    );

    app.handle_key(key(KeyCode::Char('z'), KeyModifiers::CONTROL));
    assert_eq!(
        app.project.tracks[&track1].clips.len(),
        1,
        "一步撤销恢复差集命中"
    );
}

#[test]
fn ctrl_v_and_alt_v_are_not_captured_as_box_modes() {
    let mut app = App::with_demo().expect("demo app");
    focus_grid(&mut app);

    // Ctrl+V 仍是 GUI 粘贴，不能被加选键抢走。
    app.handle_key(key(KeyCode::Char('v'), KeyModifiers::CONTROL));
    assert_eq!(app.visual_combine_mode(), None, "Ctrl+V 不得起框");
    // Alt+V 不认。
    app.handle_key(key(KeyCode::Char('v'), KeyModifiers::ALT));
    assert_eq!(app.visual_combine_mode(), None, "Alt+V 不得起框");

    // 部分终端 Shift+V 送小写 'v' + SHIFT，也要识别为加选。
    start_box(&mut app, 1, 0, 'v', KeyModifiers::SHIFT);
    assert_eq!(app.visual_combine_mode(), Some(SelectionCombineMode::Union));
}
