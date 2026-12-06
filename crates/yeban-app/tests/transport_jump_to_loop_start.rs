//! ⭐ **跳转到循环起点**（T-FIX-2005107；缺陷单 T-WIN-VAL-20261202-19）。
//!
//! ## 修前的形状
//!
//! 循环区间事实源存在（`cycle-start/end-ticks`、`LoopPlan`、「按选区设循环」），
//! 但**没有任何**把播放头定位到循环起点的入口：走带菜单无此项、走带栏无此按钮、
//! 无快捷键、无 MCP 工具、无 TUI 按键。用户只能手动拖标尺去找循环起点。
//!
//! ## 修后的断言（本文件的判据）
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ① | 区间有效时，走带菜单命令 `transport-jump-to-loop-start` 把播放头定位到 `cycle-start-ticks`（⛔ 不是只改界面属性） |
//! | ② | 跳转不改播放状态：播着跳 ⇒ 仍在播；停着跳 ⇒ 仍停着 |
//! | ③ | 区间无效（`end == start`）⇒ 播放头不动（⛔ 不静默吞掉、⛔ 不跳到 0） |
//! | ④ | 直接回调 `jump-to-loop-start` 与命令分发 `transport-jump-to-loop-start` 在活窗口上都能把引擎播放头移到循环起点 |
//!
//! ## 边界（如实登记，⛔ 不假装）
//!
//! 1. 跳转只认区间合法性（`loop_range_is_valid`），不认循环开关：区间已设但循环
//!    未开时也能跳 —— 「起点」是个位置，不是播放模式。
//! 2. 本文件不断言 toast 文案：断言读的是引擎走带读数（与 `aether_wiring_shared.rs`
//!    同款口径）；无效区间的响亮提示由 `report_notice` 落点保证。
//! 3. Stop 归零不在本文件：GUI 停止按钮的「停住并回起点」已由
//!    `tests/d_ui_30_serve_transport_is_wired.rs` 判据 ②钉住（8/0，见 PREMISE.md）；
//!    Space 第一次停住位置保留是设计（T-FIX-1122 / T-FIX-2004162 / #227），不动。
//! 4. 跳转落点粒度 = 一个量子：播着跳时，命令在下一个量子边界生效，读数可能
//!    比起点多不到两个量子（本夹具一个量子 ≈ 5.5 tick，实测 1005）；停着跳读数
//!    精确等于起点。⛔ 本文件不主张「样本级精确落点」。
//!
//! ## 平台约束
//!
//! `slint::platform::set_platform` 是线程局部且每线程只能装配一次；每例一新线程由
//! libtest 负责 ⇒ 本文件可以有多个 `#[test]`。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::rc::Rc;

use live::{LiveUi, LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle;
use yeban_app::engine_host::EditMark;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_700_000_000_000;

/// 循环区间（tick）：起点 1000，终点 2000。
const LOOP_START: i32 = 1_000;
const LOOP_END: i32 = 2_000;

/// 装配一台带权威会话的活窗口，并起一代引擎（装载即停住）。
fn assemble(tag: &str) -> (LiveUi, Rc<UndoPort>, MainWindow) {
    let project = yeban_model::samples::filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(tag, "yeban-app", project.clone(), NOW_MS).expect("打开会话"),
    ));
    let mut live = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            engine_quanta: 0,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    live.start_engine().expect("起一代引擎");
    let window = live.ui().clone_strong();
    (live, port, window)
}

fn live_project(port: &UndoPort) -> yeban_model::YebanProjectV1 {
    port.try_project().expect("端口必须有一份权威工程")
}

/// 生产 60Hz 心跳的一跳（`main.rs` 调用序列的逐字复制）。
fn heartbeat(live: &mut LiveUi, port: &UndoPort) -> live::EngineTick {
    let mark = EditMark::from_display(&port.display());
    let project = live_project(port);
    live.engine_heartbeat(mark, Some(&project))
}

/// 注入一次裸 `Space`（与 `tests/d_ui_30_serve_transport_is_wired.rs` 的 `press_space` 同款）。
fn press_space(ui: &MainWindow) -> bool {
    ui.invoke_key_action(" ".into(), false, false, false, false)
}

/// 走带菜单「跳转到循环起点」的落点。
fn jump_to_loop_start(ui: &MainWindow) {
    ui.invoke_command_execute("transport-jump-to-loop-start".into());
}

/// 把播放头推到 `target` 之后（每轮 1 个量子 ≈ 5.5 tick；上限 400 轮）。
///
/// 播着跳的判据用 `LOOP_START + 500` 作目标：跳前位置必须落在跳转落点窗口
/// `[LOOP_START, LOOP_START + 32)` 之外，否则「没跳」也会误绿（红对照实测）。
fn drive_past_loop_start(live: &mut LiveUi, port: &UndoPort, target: u64) -> u64 {
    let mut before = live.engine_transport_position_ticks();
    for _ in 0..400 {
        if before > target {
            break;
        }
        live.drive_audio(1);
        heartbeat(live, port);
        before = live.engine_transport_position_ticks();
    }
    assert!(
        before > target,
        "起播后播放头必须先越过 {target}（实得 {before}）"
    );
    before
}

/// ① 播着跳 ⇒ 落到循环起点、仍在播。
#[test]
fn jump_to_loop_start_moves_the_playhead_to_cycle_start_while_playing() {
    let (mut live, port, window) = assemble("jump-loop-start-playing-t2005107");
    assert!(!live.engine_transport_running(), "装载必须停住");
    assert_eq!(live.engine_transport_position_ticks(), 0, "装载位置 0");

    window.set_cycle_start_ticks(LOOP_START);
    window.set_cycle_end_ticks(LOOP_END);

    window.invoke_toggle_play();
    heartbeat(&mut live, &port);
    drive_past_loop_start(&mut live, &port, LOOP_START as u64 + 500);

    jump_to_loop_start(&window);
    // 播着跳的落点粒度 = 一个量子（与 `transport_loop_wraps_at_cycle_end.rs`
    // 的回卷粒度同款）：命令在下一个量子边界生效 ⇒ 读数可能比起点多不到
    // 两个量子（本夹具一个量子 ≈ 5.5 tick，实测 1005）。
    let landed = live.engine_transport_position_ticks();
    assert!(
        (LOOP_START as u64..LOOP_START as u64 + 32).contains(&landed),
        "① 跳转必须落到循环起点（一个量子粒度内，实得 {landed}）"
    );
    assert!(
        live.engine_transport_running(),
        "② 跳转不改播放状态：播着跳 ⇒ 仍在播"
    );

    // 从起点继续播 ⇒ 位置继续往前、仍在播（不是跳完就停）。
    live.drive_audio(10);
    heartbeat(&mut live, &port);
    let after = live.engine_transport_position_ticks();
    assert!(
        (LOOP_START as u64..LOOP_END as u64).contains(&after),
        "播着跳之后必须从循环起点继续往前（实得 {after}）"
    );
    assert!(live.engine_transport_running(), "播着跳之后必须仍在播");
}

/// ①' 停着跳 ⇒ 落到循环起点、仍停着。
#[test]
fn jump_to_loop_start_moves_the_playhead_to_cycle_start_while_stopped() {
    let (mut live, port, window) = assemble("jump-loop-start-stopped-t2005107");
    window.set_cycle_start_ticks(LOOP_START);
    window.set_cycle_end_ticks(LOOP_END);

    // 起播推过起点，再按 Space 停住（位置保留）。
    window.invoke_toggle_play();
    heartbeat(&mut live, &port);
    drive_past_loop_start(&mut live, &port, LOOP_START as u64);
    assert!(press_space(&window), "Space 必须被消费");
    heartbeat(&mut live, &port);
    assert!(!live.engine_transport_running(), "Space 后必须停住");
    let before = live.engine_transport_position_ticks();
    assert!(
        before > LOOP_START as u64,
        "停住后播放头必须仍在循环起点之后（实得 {before}）"
    );

    jump_to_loop_start(&window);
    assert_eq!(
        live.engine_transport_position_ticks(),
        LOOP_START as u64,
        "①' 跳转必须落到循环起点"
    );
    assert!(
        !live.engine_transport_running(),
        "② 跳转不改播放状态：停着跳 ⇒ 仍停着"
    );
}

/// ③ 区间无效（`end == start`）⇒ 播放头不动。
#[test]
fn jump_to_loop_start_without_a_valid_range_leaves_the_playhead() {
    let (mut live, port, window) = assemble("jump-loop-start-invalid-t2005107");
    window.set_cycle_start_ticks(LOOP_END);
    window.set_cycle_end_ticks(LOOP_END);

    window.invoke_toggle_play();
    heartbeat(&mut live, &port);
    drive_past_loop_start(&mut live, &port, LOOP_START as u64);
    assert!(press_space(&window), "Space 必须被消费");
    heartbeat(&mut live, &port);
    let before = live.engine_transport_position_ticks();
    assert!(before > 0, "停住前播放头必须离开 0（实得 {before}）");

    jump_to_loop_start(&window);
    assert_eq!(
        live.engine_transport_position_ticks(),
        before,
        "③ 区间无效 ⇒ 播放头必须不动（⛔ 不跳到 0）"
    );
}

/// ④ 直接回调与命令分发两条入口在活窗口上都能把引擎播放头定位到循环起点。
#[test]
fn jump_to_loop_start_callback_and_command_both_move_playhead() {
    let (mut live, port, window) = assemble("jump-loop-start-both-entries-t2005993");
    window.set_cycle_start_ticks(LOOP_START);
    window.set_cycle_end_ticks(LOOP_END);

    // 路径 A：直接触发 MainWindow 回调 `jump-to-loop-start`（验证 `on_jump_to_loop_start` 接线）。
    window.invoke_toggle_play();
    heartbeat(&mut live, &port);
    drive_past_loop_start(&mut live, &port, LOOP_START as u64);
    assert!(press_space(&window), "Space 必须被消费");
    heartbeat(&mut live, &port);
    assert!(
        live.engine_transport_position_ticks() > LOOP_START as u64,
        "直接回调前播放头必须离开循环起点"
    );

    window.invoke_jump_to_loop_start();
    assert_eq!(
        live.engine_transport_position_ticks(),
        LOOP_START as u64,
        "直接回调 `jump-to-loop-start` 必须把引擎播放头定位到循环起点"
    );

    // 路径 B：改循环起点为 500，再经走带菜单命令分发 `transport-jump-to-loop-start`（验证命令表接线）。
    let second_loop_start = LOOP_START / 2;
    window.set_cycle_start_ticks(second_loop_start);
    window.set_cycle_end_ticks(LOOP_END);
    heartbeat(&mut live, &port);

    jump_to_loop_start(&window);
    assert_eq!(
        live.engine_transport_position_ticks(),
        second_loop_start as u64,
        "命令 `transport-jump-to-loop-start` 必须把引擎播放头定位到新的循环起点"
    );
}
