//! T-FIX-1491：TUI 三组 GUI 键不再落到“未在 TUI v1 实现”的回归判据。
//!
//! | 判据 | 钉住的事实 |
//! | :--- | :--- |
//! | `ctrl_n_creates_a_midi_track_not_a_generic_unimplemented_log` | Cmd/Ctrl+N 真的建 MIDI 轨并选中，日志不出现泛化未实现 |
//! | `ctrl_shift_up_moves_the_selected_track_like_the_gui_action` | Cmd/Ctrl+Shift+↑ 真的把选中轨上移一格，走既有 MoveTrack |
//! | `ctrl_up_down_zoom_track_height_instead_of_falling_through` | Cmd/Ctrl+↑/↓ 真的改全局高度乘子，且 40..300 夹紧 |
//! | `readme_matches_the_shortcut_table_for_the_three_gui_entries` | README 三行与 GUI SHORTCUTS 的已实现列一致 |

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use yeban_app::cli::shortcut_rows;
use yeban_app::input::Action;
use yeban_model::project::TrackKind;
use yeban_tui::app::App;

fn app() -> App {
    App::with_demo().expect("demo app")
}

/// TUI 的日志文案是 `app.rs` 源码里的中文硬编码（没有 gettext / 运行时 LANG），
/// 因此本套文案判据的语言前提钉在 `zh-CN` 源码字面量，而不是 `LANG`/`LC_ALL`。
fn assert_chinese_log_literal_premise() {
    let src = include_str!("../src/app.rs");
    assert!(
        src.contains("TUI 无"),
        "语言前提失效：TUI 响亮说明所用的中文文案族已不在源码里"
    );
    // 旧文案 `未在 TUI v1 实现` 已按动作换成具体说明；若它回来，下面的
    // 泛化兜底断言要跟着更新，故在此显式钉住"它确已退场"。
    assert!(
        !src.contains("未在 TUI v1 实现"),
        "泛化兜底文案回归：请同步更新 assert_no_generic_unimplemented"
    );
}

fn assert_no_generic_unimplemented(app: &App) {
    assert_chinese_log_literal_premise();
    let last = app.log.last().cloned().unwrap_or_default();
    assert!(
        !last.contains("TUI 无") && !last.contains("未实现"),
        "GUI 键必须落到 TUI 等价路径，⛔ 不能落回泛化未接兜底：{last}"
    );
}

#[test]
fn ctrl_n_creates_a_midi_track_not_a_generic_unimplemented_log() {
    let mut app = app();
    let before = app.track_ids.len();

    app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));

    assert_eq!(
        app.track_ids.len(),
        before + 1,
        "Cmd/Ctrl+N 必须与 `:track midi` 一样新增一条轨"
    );
    let selected = app.selected_track_id().expect("new track selected");
    let track = app.project.tracks.get(&selected).expect("selected track");
    assert_eq!(track.kind, TrackKind::Midi, "新建的必须是 MIDI 轨");
    assert!(
        app.log.iter().any(|line| line.contains("已新建")),
        "建轨完成必须说人话：{:?}",
        app.log.last()
    );
    assert_no_generic_unimplemented(&app);
}

#[test]
fn ctrl_shift_up_moves_the_selected_track_like_the_gui_action() {
    let mut app = app();
    assert!(app.track_ids.len() >= 3, "夹具至少要有三条显示轨");
    app.selected = 1;
    let moved = app.selected_track_id().expect("selected track");
    let original = app.track_ids.clone();

    app.handle_key(KeyEvent::new(
        KeyCode::Up,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));

    assert_eq!(
        app.track_ids[0], moved,
        "Cmd/Ctrl+Shift+↑ 必须与 `J`/`:move` 一样把选中轨上移一格"
    );
    let mut expected = original.clone();
    expected.swap(0, 1);
    assert_eq!(
        app.track_ids, expected,
        "只有选中轨换位，其他轨的显示顺序不得变化"
    );
    assert_no_generic_unimplemented(&app);

    app.handle_key(KeyEvent::new(
        KeyCode::Down,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
    assert_eq!(
        app.track_ids, original,
        "Cmd/Ctrl+Shift+↓ 必须把选中轨下移回原位"
    );
    assert_no_generic_unimplemented(&app);
}

#[test]
fn ctrl_up_down_zoom_track_height_instead_of_falling_through() {
    let mut app = app();
    assert_eq!(app.height_percent(), 100, "夹具默认高度乘子");

    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL));
    assert_eq!(
        app.height_percent(),
        120,
        "Cmd/Ctrl+↓ 必须与 GUI 一样放大一档（+20%）"
    );
    assert_no_generic_unimplemented(&app);

    app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL));
    assert_eq!(
        app.height_percent(),
        100,
        "Cmd/Ctrl+↑ 必须与 GUI 一样缩小一档（−20%）"
    );
    assert_no_generic_unimplemented(&app);

    app.set_height_percent(300);
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL));
    assert_eq!(app.height_percent(), 300, "放大不得超过 GUI 的 300% 上界");
    app.set_height_percent(40);
    app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL));
    assert_eq!(app.height_percent(), 40, "缩小不得低于 GUI 的 40% 下界");
}

/// README 与 GUI `SHORTCUTS` 的“已实现”列对账：三组键在表里已实现，
/// TUI 表也把它们写成“已接”，⛔ 不允许文档继续把 GUI 键写成“无键”。
#[test]
fn readme_matches_the_shortcut_table_for_the_three_gui_entries() {
    let rows = shortcut_rows();
    for action in [
        Action::NewTrack,
        Action::MoveSelectedTrackBy(-1),
        Action::MoveSelectedTrackBy(1),
        Action::VerticalZoomIn,
        Action::VerticalZoomOut,
    ] {
        let row = rows
            .iter()
            .find(|row| row.action == action)
            .unwrap_or_else(|| panic!("SHORTCUTS 缺 {action:?}"));
        assert!(
            row.implemented,
            "GUI {action:?} 在 SHORTCUTS 里必须标已实现"
        );
    }

    let readme = include_str!("../README.md");
    for expected in [
        "| 新建轨道 | `Ctrl+N`",
        "| 移轨（显示顺序） | `Ctrl+Shift+↑/↓`",
        "| 轨道高度 | `Ctrl+↓/↑`",
    ] {
        let line = readme
            .lines()
            .find(|line| line.starts_with(expected))
            .unwrap_or_else(|| panic!("README 键位表缺：{expected}"));
        assert!(line.contains("已接"), "README 行必须标已接：{line}");
    }
}
