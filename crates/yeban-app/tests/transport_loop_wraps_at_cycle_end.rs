//! ⭐ **循环播放真的回卷**（T-FIX-2005315；缺陷单 T-WIN-VAL-20261203-19）。
//!
//! ## 修前的形状（实机读数）
//!
//! 走带 `C` 与「按选区设循环」只翻界面属性（`cycle-enabled` / `is-looping` /
//! `cycle-start/end-ticks`），**没有一条命令到引擎**：`ToggleCycle` 的整个臂只写两个
//! 布尔，`apply_loop_range_from_selection` 只写三个属性。播放到工程末尾时
//! `ProductionLoop::tick` 的 T-FIX-1122 到结尾自动停照旧触发 ⇒ 界面显示"循环已启用"、
//! 播放却停在尾部、位置不回起点。
//!
//! ## 修后的断言（本文件的判据）
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ① | 开循环 + 有效区间 ⇒ 宿主 `loop_plan()` 与界面**同值**（界面属性 ⇒ 宿主事实源这条搬运真的存在，⛔ 不是只读界面自证） |
//! | ② | 播放越过 `end_tick` ⇒ `position_ticks` 落回 `[start, end)` 且 `state` 仍 `Playing`（⛔ 不是只改界面属性） |
//! | ③ | 再推一段仍在区间内（"卷一次就完"不算修好） |
//! | ④ | 关掉循环 ⇒ 位置照旧越过 `end_tick`（旧的停止行为不变，⛔ 不偷偷卷） |
//! | ⑤ | 区间非法（`end == start`）⇒ 计划不生效、位置照旧越过（⛔ 不拿假区间卷） |
//!
//! ## 边界（如实登记，⛔ 不假装）
//!
//! 1. **回卷粒度 = 一跳 + 一个量子**：判定在 60 Hz 心跳里（与 `T-FIX-1122` 到结尾自动停
//!    同一处），命令在下一个量子边界生效 ⇒ 越界最多 ~16 ms（≈ 13 tick @120 BPM）后才卷回。
//!    ⛔ 本文件不主张"样本级无缝"；无缝循环要引擎内闭环（另一条裁决）。
//! 2. **不证"听得到"**：②③ 读的是引擎走带读数；音频侧 `Seeked` 对齐由
//!    `engine_host` 既有判据负责。
//! 3. **无头面不写播放头镜面**：`apply_transport` 只在生产 `ProductionLoop::tick` 与
//!    装载/换代的停住那一步调用（本文件的 `heartbeat()` 只跑 `EngineTick`）⇒ 本判据
//!    ⛔ 不断言 `playhead-ticks`，界面跟随由生产 tick 的同一读数保证。
//! 3. **不按真实 16 ms 定时器**：无头窗口没有事件循环（`run_event_loop` 实测报
//!    "does not provide an event loop"）⇒ 判据手工跑"生产心跳的同一跳"（与
//!    `tests/d_ui_30_serve_transport_is_wired.rs` 的 `heartbeat()` 同款）。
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

/// 循环区间（tick）：够短，几十个量子就能跨一个来回。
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

/// 注入一次裸 `C`（`text, shift, control, alt, meta` 与 key-action 逐位对齐）。
fn press_cycle(ui: &MainWindow) -> bool {
    ui.invoke_key_action("c".into(), false, false, false, false)
}

/// 把界面区间写好，再用 `C` 打开循环（与「按选区设循环」同一落点：先写区间、再开开关）。
fn arm_loop(ui: &MainWindow) {
    ui.set_cycle_start_ticks(LOOP_START);
    ui.set_cycle_end_ticks(LOOP_END);
    assert!(press_cycle(ui), "C 必须被消费（循环开关有绑定）");
    assert!(ui.get_cycle_enabled(), "C 之后 cycle-enabled 必须为真");
    assert!(ui.get_is_looping(), "C 之后 is-looping 必须为真");
}

#[test]
fn loop_plan_reaches_the_host_and_the_playhead_wraps() {
    let (mut live, port, window) = assemble("loop-wrap-t2005315");

    // 起点：装载即停住、位置 0、计划未开。
    assert!(!live.engine_transport_running(), "装载必须停住");
    assert_eq!(live.engine_transport_position_ticks(), 0, "装载位置 0");

    arm_loop(&window);
    heartbeat(&mut live, &port);

    // ① 界面属性真的走到了宿主（不是只读界面自证）。
    let plan = live.engine_loop_plan();
    assert!(plan.enabled, "① cycle-enabled 必须进宿主计划");
    assert_eq!(plan.start_tick, 1_000, "① 起点 tick");
    assert_eq!(plan.end_tick, 2_000, "① 终点 tick");
    assert!(plan.is_active(), "① 区间有效 ⇒ 计划必须可卷");

    // ② 起播并把播放头推到终点前（330 个量子 ≈ 1805 tick；本夹具一个量子约 5.5 tick）。
    window.invoke_toggle_play();
    heartbeat(&mut live, &port);
    live.drive_audio(330);
    let before = live.engine_transport_position_ticks();
    assert!(
        (1_700..2_000).contains(&before),
        "起播后必须先落在终点前（实得 {before}）"
    );

    // 推过终点：判定在心跳里、命令在下一个量子生效 ⇒ 一个来回即可卷回；
    // 留 45 轮（每轮 ≈5.5 tick）足够从 1800 跨过 2000 并落到区间内。
    let mut wrapped = 0;
    let mut previous = before;
    for _round in 0..45 {
        live.drive_audio(1);
        heartbeat(&mut live, &port);
        let now = live.engine_transport_position_ticks();
        if (1_000..2_000).contains(&now) && now < previous {
            wrapped = now;
            break;
        }
        previous = now;
    }
    assert!(
        (1_000..2_000).contains(&wrapped),
        "② 播放头越过 2000 后必须回卷到 [1000, 2000)，实得 {wrapped}"
    );
    assert!(
        live.engine_transport_running(),
        "② 回卷不是停止：播放必须继续"
    );

    // ③ 再走一段仍在区间内。
    for _round in 0..4 {
        live.drive_audio(1);
        heartbeat(&mut live, &port);
        let now = live.engine_transport_position_ticks();
        assert!(now < 2_000, "③ 循环开着时位置不许跑出终点，实得 {now}");
    }

    // ④ 关掉循环 ⇒ 位置照旧越过终点（旧行为不变）。
    assert!(press_cycle(&window), "C 必须能关掉循环");
    heartbeat(&mut live, &port);
    assert!(!live.engine_loop_plan().enabled, "④ 关循环必须同步到宿主");
    // 从卷回后的 ~1000 tick 再走 180 个量子（≈990 tick）⇒ 必然越过 2000。
    live.drive_audio(180);
    let now = live.engine_transport_position_ticks();
    assert!(
        now >= 2_000,
        "④ 循环关着 ⇒ 位置必须越过 2000（旧停止行为不变），实得 {now}"
    );
    assert!(live.engine_transport_running(), "④ 关循环不等于停播");
}

#[test]
fn a_degenerate_range_never_wraps() {
    let (mut live, port, window) = assemble("loop-degenerate-t2005315");

    // ⑤ 零长区间：界面允许写（它不是编辑器），但宿主必须判无效、不卷。
    window.set_cycle_start_ticks(1_500);
    window.set_cycle_end_ticks(1_500);
    assert!(press_cycle(&window), "C 必须被消费");
    heartbeat(&mut live, &port);
    let plan = live.engine_loop_plan();
    assert!(plan.enabled, "⑤ 开关本身仍要如实进计划");
    assert!(
        !plan.is_active(),
        "⑤ end == start 必须被判无效（⛔ 不拿假区间卷）"
    );

    window.invoke_toggle_play();
    heartbeat(&mut live, &port);
    live.drive_audio(320);
    heartbeat(&mut live, &port);
    let now = live.engine_transport_position_ticks();
    assert!(
        now >= 1_500,
        "⑤ 区间无效 ⇒ 位置必须越过 1500（不卷），实得 {now}"
    );
    assert!(live.engine_transport_running(), "⑤ 仍在播放");
}
