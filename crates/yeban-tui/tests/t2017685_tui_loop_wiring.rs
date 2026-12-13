//! T-FIX-2017685：TUI `:loop` 必须真接线到宿主循环计划（审计610 I1）。
//!
//! 修复前 `set_loop` 只翻本地 `loop_enabled` 并宣称与 GUI 同一开关，
//! 从不把 `LoopPlan` 喂给 `EngineHost`，播放永不回卷、也无设区间入口。

use yeban_tui::app::App;

#[test]
fn loop_range_command_wires_plan_and_playhead_wraps() {
    let mut app = App::with_demo().expect("demo app");
    // 设区间（tick）：与 GUI 同源，写工程 transport.cycle_start/end_tick 并开循环。
    app.execute_command("loop 0 1920");
    assert_eq!(app.project.transport.cycle_start_tick, Some(0));
    assert_eq!(app.project.transport.cycle_end_tick, Some(1920));
    assert!(
        app.transport_switch_badges().contains("循环●"),
        "设区间后循环开关应为开：{}",
        app.transport_switch_badges()
    );

    // 播放并定位到区间终点之后：心跳（tick）应把播放头回卷进区间。
    app.execute_command("play");
    assert!(app.is_playing(), "play 后应处于播放态");
    app.seek_to_bar(2);
    assert!(
        app.transport().position_ticks >= 1920,
        "定位后位置应在区间外，实际 {}",
        app.transport().position_ticks
    );
    app.tick();
    let wrapped = app.transport().position_ticks;
    assert!(
        wrapped < 1920,
        "开循环后播放头越过终点必须回卷进 [0,1920)，实际 {wrapped}"
    );
}

#[test]
fn loop_on_without_range_is_loud_not_a_fake_switch() {
    let mut app = App::with_demo().expect("demo app");
    assert_eq!(app.project.transport.cycle_start_tick, None);
    app.execute_command("loop on");
    let last = app.log.last().cloned().unwrap_or_default();
    assert!(
        last.contains("未设循环区间") && last.contains("不会回卷"),
        "无区间开循环必须响亮说明不会回卷，实际日志：{last}"
    );
}

#[test]
fn loop_range_rejects_inverted_span_loudly() {
    let mut app = App::with_demo().expect("demo app");
    app.execute_command("loop 1920 1920");
    assert_eq!(app.project.transport.cycle_start_tick, None);
    let last = app.log.last().cloned().unwrap_or_default();
    assert!(
        last.contains("循环区间无效"),
        "终点不晚于起点必须响亮拒绝，实际日志：{last}"
    );
}
