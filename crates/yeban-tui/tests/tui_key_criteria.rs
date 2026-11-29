//! T-FIX-805：TUI 键位层的 **handle_key 键级判据**（不是直接调 app.save_to）。
//!
//! 覆盖 keymap.rs 宣称已接、但此前只测下层 API 的键：
//! Ctrl+S、Ctrl+Shift+S、Ctrl+O、R、Ctrl+A，以及未实现动作必须响亮报“未在 TUI v1 实现”。
//! 故意改错键位映射（例如吞掉 Ctrl+S）时，这些判据必须红。

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use yeban_model::ids::EntityId;
use yeban_model::project::{ClipContent, TrackKind};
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

fn ctrl_shift(ch: char) -> KeyEvent {
    KeyEvent::new(
        KeyCode::Char(ch),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )
}

fn temp_path(tag: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!("yeban-tui-t805-{}-{tag}.{ext}", std::process::id()))
}

fn select_audio_track(app: &mut App) {
    let audio = app
        .track_ids
        .iter()
        .copied()
        .find(|id| {
            app.project
                .tracks
                .get(id)
                .is_some_and(|track| track.kind == TrackKind::Audio)
        })
        .expect("demo 至少一条音频轨");
    app.selected = app
        .track_ids
        .iter()
        .position(|id| *id == audio)
        .expect("音频轨在轨道条里");
}

fn focus_clip(app: &mut App, clip_id: EntityId) {
    let mut found = None;
    for (index, track_id) in app.track_ids.iter().enumerate() {
        let track = &app.project.tracks[track_id];
        if let Some(placement) = track.clips.values().find(|p| p.clip_id == clip_id) {
            found = Some((index, placement.start_tick));
            break;
        }
    }
    let (index, start) = found.expect("应有引用该条目的摆放");
    app.selected = index;
    if app.focus != Pane::Grid {
        app.handle_key(key(KeyCode::Tab));
    }
    assert_eq!(app.focus, Pane::Grid);
    app.cursor_bar = usize::try_from(start / app.bar_ticks()).unwrap_or(0);
}

fn open_notes(app: &mut App) -> EntityId {
    let clip_id = app
        .project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Midi { .. }))
        .map(|entry| entry.id)
        .expect("演示工程应有 MIDI 片段");
    focus_clip(app, clip_id);
    app.handle_key(char_key('n'));
    assert!(matches!(app.list_view, Some(ListView::Notes { .. })));
    clip_id
}

/// Ctrl+S 必须经 handle_key 落到唯一保存入口并真的写盘，而不是只测 `save_to`。
#[test]
fn ctrl_s_key_saves_the_current_project() {
    let mut app = App::with_demo().expect("demo app");
    let path = temp_path("ctrl-s", "yeban");
    app.project_path = Some(path.clone());
    app.handle_key(ctrl('s'));
    let meta = std::fs::metadata(&path).expect("Ctrl+S 后文件必须存在");
    assert!(meta.len() > 10_000, "归档过小：{} 字节", meta.len());
    assert!(!app.dirty, "Ctrl+S 成功后应清肮脏位");
    let last = app.log.last().cloned().unwrap_or_default();
    assert!(
        last.contains("已保存") && last.contains(&path.display().to_string()),
        "Ctrl+S 必须给出保存回执：{last}"
    );
    let _ = std::fs::remove_file(&path);
}

/// Ctrl+Shift+S 必须经 handle_key 走到“另存为”提示，且不可静默。
#[test]
fn ctrl_shift_s_key_reports_save_as_entry() {
    let mut app = App::with_demo().expect("demo app");
    app.handle_key(ctrl_shift('s'));
    let last = app.log.last().cloned().unwrap_or_default();
    assert_eq!(
        last, "另存为：用 :w <path>",
        "Ctrl+Shift+S 回执不对：{last}"
    );
}

/// Ctrl+O 必须经 handle_key 走到“打开工程”提示，且不可静默。
#[test]
fn ctrl_o_key_reports_open_entry() {
    let mut app = App::with_demo().expect("demo app");
    let title = app.project.title.clone();
    app.handle_key(ctrl('o'));
    let last = app.log.last().cloned().unwrap_or_default();
    assert_eq!(last, "打开工程：用 :open <path>", "Ctrl+O 回执不对：{last}");
    assert_eq!(app.project.title, title, "Ctrl+O 提示不得改工程");
}

/// R 必须经 handle_key 进入/退出录音态（静音源，不依赖声卡）。
#[test]
fn r_key_enters_and_exits_recording() {
    let mut app = App::with_demo().expect("demo app");
    select_audio_track(&mut app);
    let path = temp_path("recording", "wav");
    app.set_record_seam(
        std::rc::Rc::new(yeban_app::record_device::SilenceFactory),
        path.clone(),
    );
    app.handle_key(char_key('r'));
    assert!(app.is_recording(), "第一次 R 必须进入录音态");
    let started = app.log.last().cloned().unwrap_or_default();
    assert!(
        started.contains("开始录音") && started.contains(&path.display().to_string()),
        "R 起录回执必须点名路径：{started}"
    );
    app.handle_key(char_key('r'));
    assert!(!app.is_recording(), "第二次 R 必须退出录音态");
    let stopped = app.log.last().cloned().unwrap_or_default();
    assert!(stopped.contains("录音"), "R 停录必须有回执：{stopped}");
    let _ = std::fs::remove_file(path);
}

/// Ctrl+A 必须在音符视图内经 handle_key 全选当前片段，而不是直接调 select_all_notes。
#[test]
fn ctrl_a_key_selects_the_whole_note_view() {
    let mut app = App::with_demo().expect("demo app");
    let clip_id = open_notes(&mut app);
    let expected = match &app.project.clip_pool[&clip_id].content {
        ClipContent::Midi { notes } => notes.len(),
        ClipContent::Audio { .. } => 0,
    };
    assert_eq!(expected, 6, "演示 MIDI 片段应有 6 个音符");
    app.handle_key(ctrl('a'));
    assert_eq!(
        app.note_selection.len(),
        expected,
        "Ctrl+A 应全选当前片段 {expected} 个音符"
    );
    let last = app.log.last().cloned().unwrap_or_default();
    assert!(
        last.contains(&format!("已全选当前片段的 {expected} 个音符")),
        "Ctrl+A 必须给出全选回执：{last}"
    );
}

/// Ctrl+D 已在片段网格与音符视图接入；作用域外也必须经 handle_key 响亮报
/// 作用域限制，不得静默吞键。
#[test]
fn ctrl_d_outside_grid_reports_scope_loudly() {
    let mut app = App::with_demo().expect("demo app");
    app.handle_key(ctrl('d'));
    let last = app.log.last().cloned().unwrap_or_default();
    assert!(
        last.contains("复制副本只在片段网格或音符视图内接入"),
        "作用域外的 Ctrl+D 必须响亮报作用域限制：{last}"
    );
}
