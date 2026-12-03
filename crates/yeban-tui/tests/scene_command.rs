//! T-FIX-1471 重做面：`:scene` 命令（读数 / 移动 / 启动）。
//!
//! 全部为纯文本判据（不跑音频回调）：启动走 `launch_selected_scene` 的真实入口
//! （`EngineHost::queue_scene_launch`），失败路径如实写回执，⛔ 不假装成功。
//! 导航与 `Enter` 启动的既有判据由 `tfix1022_session_signals.rs` 守住，本文件只测命令面。

#![allow(unused)]

use yeban_tui::app::App;

fn demo_session() -> App {
    let mut app = App::with_demo().expect("演示工程");
    app.set_view(yeban_app::input::View::Session);
    app
}

fn run(app: &mut App, line: &str) -> String {
    let before = app.log.len();
    app.execute_command(line);
    app.log[before..].join("\n")
}

#[test]
fn scene_command_reads_and_moves_without_touching_the_track_selection() {
    let mut app = demo_session();
    let count = app.scene_count();
    assert!(count > 0, "演示工程应有场景，否则本判据无意义");
    let name = app.scene_selected_readout().expect("选中场景").name.clone();
    let track = app.selected;

    let readout = run(&mut app, "scene");
    assert!(
        readout.contains(&format!("场景 1/{count}")) && readout.contains(&name),
        "空参只读数且必须点名第几/共几与场景名：{readout}"
    );
    assert_eq!(app.scene_selected, 0, "空参读数不得改状态");

    run(&mut app, "scene next");
    assert_eq!(
        app.scene_selected,
        1.min(count - 1),
        ":scene next 必须下移一行"
    );
    run(&mut app, "scene prev");
    assert_eq!(app.scene_selected, 0, ":scene prev 必须上移一行");
    run(&mut app, "scene prev");
    assert_eq!(app.scene_selected, 0, "上边界必须夹紧在 0");

    assert_eq!(app.selected, track, "场景导航不得改动选中的轨道下标");
}

#[test]
fn scene_command_launch_is_one_based_and_every_rejection_is_loud() {
    let mut app = demo_session();
    let count = app.scene_count();
    assert!(
        count >= 2,
        "演示工程应有至少两个场景，否则「按序号启动」无从判"
    );

    for (line, expect) in [
        ("scene launch 0", "从 1 起"),
        ("scene launch 99", "越界"),
        ("scene launch abc", "不是数字"),
        ("scene launch 1 2", "只收一个序号"),
        ("scene bogus", "不认识的子命令"),
    ] {
        let before = app.scene_selected;
        let log = run(&mut app, line);
        assert!(
            log.contains(expect),
            "`:{line}` 必须响亮拒绝（含「{expect}」）：{log}"
        );
        assert!(
            !log.contains("已开始") && !log.contains("已排队"),
            "拒绝路径不得留下启动回执：{log}"
        );
        assert_eq!(app.scene_selected, before, "拒绝路径不得改动选中行");
    }

    // 合法的 1 起序号：先定位到该行，再走真实启动入口（回执必须点名该场景）。
    let target = app
        .project
        .scenes
        .values()
        .nth(1)
        .expect("第二个场景")
        .name
        .clone();
    let log = run(&mut app, "scene launch 2");
    assert_eq!(
        app.scene_selected, 1,
        ":scene launch 2 必须把选中行定位到第 2 行"
    );
    assert!(
        log.contains(&target),
        "启动回执必须点名场景「{target}」：{log}"
    );
    assert!(
        log.contains("已开始") || log.contains("已排队") || log.contains("没有送到引擎"),
        "启动必须有真实落点回执（送到引擎或响亮说明没送到）：{log}"
    );
}

#[test]
fn scene_command_on_an_empty_project_is_loud_and_starts_nothing() {
    let mut app = demo_session();
    app.project.scenes.clear();
    app.invalidate_scene_readout();
    assert_eq!(app.scene_count(), 0);

    let log = run(&mut app, "scene launch 1");
    assert!(
        log.contains("没有场景行"),
        "空工程的 `:scene` 必须响亮说明没有可选行：{log}"
    );
    assert!(
        !log.contains("已开始") && !log.contains("已排队"),
        "空工程不得留下启动回执：{log}"
    );
}
