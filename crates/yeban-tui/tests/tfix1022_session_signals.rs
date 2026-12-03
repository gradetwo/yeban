//! T-FIX-1022：Session 导航 / 场景启动 / 当前场景显示 / 空矩阵 / 拆分后命令回归。
//!
//! 全部为纯文本判据（不跑音频回调）；场景启动走 `EngineHost::queue_scene_launch`
//! 的真实入口，失败路径如实记录，不假装有引擎。

#![allow(unused)]

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use yeban_tui::app::App;
use yeban_tui::ui;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn last_log(app: &App) -> String {
    app.log.last().cloned().unwrap_or_default()
}

fn demo_scenes() -> App {
    let mut app = App::with_demo().expect("演示工程");
    app.set_view(yeban_app::input::View::Session);
    app
}

#[test]
fn session_jk_moves_scene_selection_and_clamps() {
    let mut app = demo_scenes();
    let count = app.scene_count();
    assert!(count > 0, "演示工程应有场景，否则本判据无意义");
    assert_eq!(app.scene_selected, 0);

    app.handle_key(key(KeyCode::Char('j')));
    assert_eq!(
        app.scene_selected,
        1.min(count - 1),
        "j 必须移动到下一个场景"
    );
    app.handle_key(key(KeyCode::Char('k')));
    assert_eq!(app.scene_selected, 0, "k 必须移回上一个场景");
    // 上边界夹紧：k 不再减小、j 到底不越界。
    app.handle_key(key(KeyCode::Char('k')));
    assert_eq!(app.scene_selected, 0);
    for _ in 0..count + 3 {
        app.handle_key(key(KeyCode::Char('j')));
    }
    assert_eq!(app.scene_selected, count - 1, "j 必须夹紧到最后一场景");

    // 方向键（共享动作 SelectTrackBy）在 Session 视图里等价。
    let up = KeyEvent::new(KeyCode::Up, KeyModifiers::ALT);
    let down = KeyEvent::new(KeyCode::Down, KeyModifiers::ALT);
    app.handle_key(up);
    assert_eq!(app.scene_selected, count - 2, "Alt+↑ 必须等价 k");
    app.handle_key(down);
    assert_eq!(app.scene_selected, count - 1, "Alt+↓ 必须等价 j");

    // 选轨下标不得被场景导航改动（既有命令行为不变）。
    let track = app.selected;
    app.handle_key(key(KeyCode::Char('j')));
    assert_eq!(app.selected, track);
}

#[test]
fn session_enter_launches_selected_scene_and_reports_loudly() {
    let mut app = demo_scenes();
    let name = app.scene_selected_readout().expect("选中场景").name.clone();
    let before = app.log.len();
    app.handle_key(key(KeyCode::Enter));
    let lines = app.log[before..].join("\n");
    assert!(
        lines.contains("已开始") || lines.contains("已排队"),
        "Enter 必须给出真实启动回执：{lines}"
    );
    assert!(lines.contains(&name), "回执必须点名场景：{lines}");
    let readout = app
        .current_scene()
        .or_else(|| app.queued_scene())
        .expect("投递成功后必须留下当前/排队读数");
    assert_eq!(readout.name, name);
}

#[test]
fn session_empty_matrix_reports_loudly_and_navigation_stays_zero() {
    let mut app = App::with_demo().expect("演示工程");
    app.project.scenes.clear();
    app.set_view(yeban_app::input::View::Session);
    app.scene_selected = 5;
    app.invalidate_scene_readout();
    assert_eq!(app.scene_selected, 0, "空矩阵必须夹紧下标");

    app.handle_key(key(KeyCode::Char('j')));
    assert_eq!(app.scene_selected, 0, "空矩阵里 j 不得越界");
    let before = app.log.len();
    app.handle_key(key(KeyCode::Enter));
    let lines = app.log[before..].join("\n");
    assert!(
        lines.contains("场景下标非法"),
        "空矩阵启动必须响亮失败：{lines}"
    );

    let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("测试终端");
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("绘制");
    let view = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    let compact: String = view.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(compact.contains("没有场景"), "空矩阵须有可见说明");
}

#[test]
fn session_current_scene_marker_is_rendered_from_real_readout() {
    let mut app = demo_scenes();
    app.handle_key(key(KeyCode::Enter));
    let name = app
        .current_scene()
        .or_else(|| app.queued_scene())
        .expect("启动读数")
        .name
        .clone();
    let mut terminal = Terminal::new(TestBackend::new(160, 40)).expect("测试终端");
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("绘制");
    let view = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(view.contains(&name), "矩阵须显示真实场景名：{name}");
    let compact: String = view.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        compact.contains("当前") || compact.contains("排队"),
        "矩阵须区分当前/排队场景"
    );
    // 真实轨道状态参与格子生成：静音轨显示 M（模型真值）。
    let mute_id = app.project.tracks.keys().next().copied().expect("至少一轨");
    app.project.tracks.get_mut(&mute_id).expect("轨").mute = true;
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("重绘");
    let view = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(view.contains('M'), "静音轨必须由真实状态生成 M 格");
}

#[test]
fn split_preserves_existing_commands_and_view_switch() {
    let mut app = App::with_demo().expect("演示工程");
    app.execute_command("view session");
    assert_eq!(app.view(), yeban_app::input::View::Session);
    app.execute_command("view arrangement");
    assert_eq!(app.view(), yeban_app::input::View::Arrangement);
    app.execute_command("loop on");
    assert!(app.project_info().loop_enabled, "拆分后 :loop 行为不变");
    assert!(app.vi_count().is_none(), "拆分后 Vi 状态不变");
    assert!(!last_log(&app).is_empty());
}
