// @ui-declaration-guard: 本文件含声明面契约判据（D-UI-34 力度车道顶沿上报接线的源码声明）；声明判据以 declares_ 命名。
//! T-FIX-572（`D-UI-34`）：力度车道顶沿上报接线 + `console-height-readout` 死属性清理。
//!
//! ## 来源与问题
//!
//! `ISS-MWX3K0BU-31BFEB`（zai-dev-002 T-FIX-546 普查类①），管理侧按活尖端修正表述：
//! 两个根属性问题**不同**——
//! - `roll-velocity-lane-top` **不是死属性**：宿主 `velocity_lane_y`（`host.rs`）在读它把
//!   绘制帧 y 反解成力度车道内 y，但 `.slint` 侧无人把活卷帘的车道顶沿上报上来 ⇒ 属性恒
//!   `0px`，力度车道命中换算**系统性偏移**（点力度柱时车道内 y 被多算一整段琴键列/表头高度）。
//!   链路断点：`PianoRoll` 有 `out property velocity-lane-top: velocity-lane.y`，
//!   `console_tabs.slint` 有透传，但 `ConsoleTabs` 在 `app.slint` 处于 `if false` 兼容分支；
//!   **活卷帘**是 `lower_dock.slint` 的 `if root.active-tab == "pianoroll" : PianoRoll`。
//! - `console-height-readout` 确为全树零读零写死属性 ⇒ 删除（控制台高度真实落点是
//!   `console-height-px`，`host.rs` 钳位写 / `states [console-pinned]` 消费）。
//!
//! ## 修法（接线，不是第二份算术）
//!
//! `lower_dock.slint`：命名活卷帘实例 `roll`，组件头 `in-out property <length>
//! velocity-lane-top: root.active-tab == "pianoroll" ? roll.velocity-lane-top : 0px`
//! （与 `piano_roll.slint` 既有 out 属性 / `console_tabs.slint` 既有透传**同一口径**）；
//! `app.slint`：dock 实例 `velocity-lane-top <=> root.roll-velocity-lane-top` 双向绑进
//! MainWindow。宿主⛔ 不手写 `height - 44` 第二份布局算术（`tool_matrix_wiring` 禁用
//! 常量表口径）。
//!
//! ⚠ 两个 Slint 1.18 硬约束（原交付 `sub-zai-dev-002-1a21654a7eb` 的写法两条都撞上，
//! 这是它在当前 main 上贴不上、也从未真正 compile 过的原因）：
//! 1. `if cond : roll := PianoRoll {}` 的 id **不能**从组件作用域读
//!    （`Cannot access id 'roll'`）⇒ 卷帘改用 `visible:` 门控（`visible` 被降为零尺寸
//!    Clip，不占布局）。
//! 2. 在 `if ... : UnifiedLowerDock {}` 实例块里写 `roll-velocity-lane-top: ...`
//!    会被解成"给 dock 设同名属性"（`Unknown property roll-velocity-lane-top`），
//!    而 `dock` 这个 id 又在 `if` 内不可外读 ⇒ 只能用双向绑定
//!    `velocity-lane-top <=> root.roll-velocity-lane-top;`。
//!
//! ## 判据与红对照
//!
//! **结构面**（①—⑤，本文件纯源码断言）：
//!
//! | # | 断言 | 弄红它的改动 |
//! | :--- | :--- | :--- |
//! | ① | `lower_dock.slint` 命名 `roll := PianoRoll` 且组件头 `velocity-lane-top: roll.velocity-lane-top` | 删命名/删 out 属性 ⇒ 红 |
//! | ② | `app.slint` dock 实例命名 `dock := UnifiedLowerDock` 且 `roll-velocity-lane-top: dock.velocity-lane-top` | 断开绑定 ⇒ 红（回到恒 0） |
//! | ③ | `app.slint` 不再有 `console-height-readout` 声明 | 恢复死属性 ⇒ 红 |
//! | ④ | `piano_roll.slint` 的 `out property <length> velocity-lane-top: velocity-lane.y;` 仍在（`bridge.rs` 字面量判据同源） | 改拼写 ⇒ 红 |
//! | ⑤ | 宿主仍只读上报值：`host.rs` 有 `ui.get_roll_velocity_lane_top()`，且 `velocity_lane_y` 函数体内无 `44` 这类帧原点常量 | 宿主自算 ⇒ 红 |
//!
//! **行为面**（⑥，装配真实 UI）：`show-lower-dock` 打开 + `active-dock-tab` 为
//! `"pianoroll"` ⇒ 活卷帘在 ⇒ `get_roll_velocity_lane_top()` **必须 > 0**；切到 `"mixer"`
//! ⇒ `roll` 销毁 ⇒ 值**回落 0**；切回 `"pianoroll"` ⇒ 值恢复。**红对照**：断开 `app.slint`
//! 的 `roll-velocity-lane-top: dock.velocity-lane-top`（恢复恒 0）⇒ ⑥ 三步全部为 0 ⇒ 红。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle as _;
use std::path::{Path, PathBuf};
use yeban_ui_test_port::port::Permission;

fn ui_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("ui")
}

fn read(relative: &str) -> String {
    let path = ui_dir().join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("读 {} 失败：{error}", path.display()))
}

#[test]
fn declares_d_ui_34_dock_names_live_roll_and_reports_lane_top() {
    let source = read("lower_dock.slint");
    assert!(
        source.contains("roll := PianoRoll {"),
        "判据①a：lower_dock 必须命名活卷帘实例 roll（T-FIX-572 / D-UI-34）"
    );
    assert!(
        source.contains("visible: root.active-tab == \"pianoroll\";"),
        "判据①b：卷帘实例必须由 visible 门控（Slint 1.18 不许从组件作用域读 if 子元素 id）"
    );
    assert!(
        source.contains(
            "out property <length> velocity-lane-top: root.active-tab == \"pianoroll\" ? roll.velocity-lane-top : 0px;"
        ),
        "判据①c：lower_dock 必须上报 roll.velocity-lane-top（非 pianoroll 页回落 0px）"
    );
}

#[test]
fn d_ui_34_mainwindow_binds_lane_top_from_dock() {
    let source = read("app.slint");
    assert!(
        source.contains("lane-top-changed(v) => { root.roll-velocity-lane-top = v; }"),
        "判据②：dock 的上报回调必须写进 root.roll-velocity-lane-top —— 断开即回恒 0（T-FIX-572 / D-UI-34）"
    );
}

#[test]
fn d_ui_34_console_height_readout_is_gone() {
    let source = read("app.slint");
    assert!(
        !source.contains("property <length> console-height-readout"),
        "判据③：console-height-readout 死属性声明必须已删除（T-FIX-572 / D-UI-34）"
    );
}

#[test]
fn d_ui_34_piano_roll_out_property_untouched() {
    let source = read("console/piano_roll.slint");
    assert!(
        source.contains("out property <length> velocity-lane-top: velocity-lane.y;"),
        "判据④：piano_roll.slint 的顶沿上报 out 属性必须保持（bridge.rs 字面量判据同源）"
    );
}

#[test]
fn declares_d_ui_34_host_reads_reported_value_only() {
    let host = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"))
        .expect("读 host.rs");
    assert!(
        host.contains("ui.get_roll_velocity_lane_top()"),
        "判据⑤a：宿主命中换算仍读上报值 get_roll_velocity_lane_top()"
    );
    // 宿主⛔ 不许手写第二份布局算术：`velocity_lane_y` 函数体内只许做
    // `painted_y - 上报值` 这一步反解，不得出现 `44`（表头高）这类帧原点常量
    // —— 顶沿只能来自 .slint 上报（tool_matrix_wiring 禁用常量口径）。
    // （⚠ 只断言**函数体**：`host.rs` 的禁令注释本身写着 `height - 44`，
    //   整文件 grep 会误伤它。）
    let fn_start = host
        .find("fn velocity_lane_y")
        .unwrap_or_else(|| panic!("判据⑤：找不到 velocity_lane_y"));
    let body = &host[fn_start..];
    let body_end = body.find("\n}").unwrap_or(body.len());
    let body = &body[..body_end];
    assert!(
        body.contains("painted_y - ui.get_roll_velocity_lane_top()"),
        "判据⑤b：velocity_lane_y 必须用上报值反解"
    );
    assert!(
        !body.contains("44"),
        "判据⑤c：velocity_lane_y 函数体不得出现手写帧原点常量（44）"
    );
}

/// 无头装配下把 Slint 的脏传播/零延迟定时器推一轮，跟其它活窗口判据同口径。
fn settle() {
    slint::platform::update_timers_and_animations();
}

#[test]
fn d_ui_34_lane_top_tracks_live_roll() {
    let project = yeban_model::samples::filled_project();
    let ui = build_live_ui_with(&project, &LiveWiringOptions::default()).expect("真实界面装配");
    let window = ui.ui();
    window.set_show_lower_dock(true);
    // ① 活卷帘在 ⇒ 顶沿必须非 0（卷屉表头 + 琴键列之上的车道顶沿）。
    window.invoke_apply_dock_tab("pianoroll".into());
    settle();
    let on_roll = window.get_roll_velocity_lane_top();
    assert!(
        on_roll > 0.0,
        "行为⑥a：pianoroll tab 下 roll-velocity-lane-top 必须上报真实顶沿（> 0），实际 {on_roll}"
    );
    // ② 切到 mixer ⇒ roll 销毁 ⇒ 绑定默认回落 0（证明值来自活卷帘而非写死常量）。
    window.invoke_apply_dock_tab("mixer".into());
    settle();
    let on_mixer = window.get_roll_velocity_lane_top();
    assert_eq!(
        on_mixer, 0.0,
        "行为⑥b：非卷帘 tab 下顶沿必须回落 0，实际 {on_mixer}"
    );
    // ③ 切回 pianoroll ⇒ 顶沿恢复（同一装配帧内逐位复现）。
    window.invoke_apply_dock_tab("pianoroll".into());
    settle();
    let back = window.get_roll_velocity_lane_top();
    assert_eq!(
        back, on_roll,
        "行为⑥c：切回 pianoroll 后顶沿必须恢复 {on_roll}，实际 {back}"
    );
}
