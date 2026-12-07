//! 自动化点容差内单击不得静默覆盖既有点（T-FIX-1438 / ISS-MX0GK216-F9EEDA）。
//!
//! 修前行为（`bridge::automation_lane_click_ops` 的文档原话）：「若点击位置靠近
//! 既有点（8 像素容差对应 ticks），则原位修改该点的值；否则创建新点」——
//! 容差内单击**静默**覆盖既有点值：用户本想在旁边加个点，却把调好的值覆盖了，
//! 且无任何提示。
//!
//! 本单落点（两条，缺一不可）：其一，**明确新增选径 —— Shift+单击**：
//! 同一 TouchArea 已用 Shift 表「加」（`marquee-additive =
//! event.modifiers.shift`），Ctrl 已占曲线切换（T-FIX-715），故 Shift
//! 是本面唯一空闲且语义一致的新增修饰键；Shift+单击在容差内也**新建**点，
//! 既有点值不动。其二，**普通单击命中既有点的可见提示**：宿主提交改值
//! op 后写状态栏回执 + 浮动 toast「已修改自动化点（tick=…，值 …→…）」，
//! 覆盖不再无提示。（Rust 侧瞬时提示文案按仓库 i18n 口径不翻译，见
//! `tests/i18n_coverage.rs` 文件头；泳道悬停提示是 .slint 可见文案，
//! 走 @tr + 八语 .po。）
//!
//! ⚠ 单 #[test] 建活窗口：Slint 平台每线程只能装一次
//! （`tests/automation_lane_wiring.rs` 同款约束）。源码接线断言不建窗口，
//! 可另立 #[test]。
//!
//! ⚠ 已知缺口（写进回执）：指针注入 API（`UiTestPort::dispatch_pointer_down`）
//! 没有修饰键参数，底层 `window.pointer_down` 也不接修饰键 ⇒ 真实的
//! Shift+单击**无法注入**。因此 Shift 分支本身由源码断言钉住（
//! `tests/curve_cycle_guard.rs` 同款先例），行为面由直接调用新增回调
//! `invoke_automation_lane_add_point` 钉住。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
mod live;

use std::cell::RefCell;
use std::rc::Rc;

use live::{LiveWiringOptions, build_live_ui_with};
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_model::project::{AutomationPoint, AutomationTarget};
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_760_000_000_000;

/// 演示工程里带 tick=1920、值 -8.0 既有点的那条泳道（TrackVolume）。
/// 返回（泳道在投影里的下标，轨道 id，目标）。
fn find_volume_lane(project: &YebanProjectV1) -> (usize, AutomationTarget) {
    let view = ViewState::from_project(project).expect("工程必须能投影");
    for (idx, lane) in view.automation_lanes.iter().enumerate() {
        if let AutomationTarget::TrackVolume { .. } = lane.target {
            let track = project
                .tracks
                .get(&lane.target.track_id())
                .expect("泳道轨道在场");
            if let Some(l) = track.automation_lanes.get(&lane.target)
                && l.points
                    .values()
                    .any(|p| p.tick == 1920 && (p.value - (-8.0)).abs() < 1e-6)
            {
                return (idx, lane.target);
            }
        }
    }
    panic!("夹具前提：必须有一条 TrackVolume 泳道含 tick=1920、值 -8.0 的点");
}

fn lane_points(project: &YebanProjectV1, target: AutomationTarget) -> Vec<AutomationPoint> {
    let track = project
        .tracks
        .get(&target.track_id())
        .expect("泳道轨道在场");
    let lane = track.automation_lanes.get(&target).expect("泳道在场");
    lane.points.values().copied().collect()
}

#[test]
fn shift_click_adds_a_point_and_plain_click_hit_shows_a_notice() {
    let project = demo_project();
    let (lane_idx, target) = find_volume_lane(&project);
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let lane_view = &view.automation_lanes[lane_idx];
    let band_y = lane_view.band_y;
    let band_height = lane_view.band_height;
    let domain_max = lane_view.domain_max;
    let tpp = view.ticks_per_pixel as f32;
    assert!(
        (domain_max - (-8.0)).abs() > 1e-6,
        "夹具前提：泳道纵轴顶值必须不等于既有点 -8.0，否则改值判据量不到变化"
    );
    assert_eq!(
        lane_points(&project, target).len(),
        3,
        "夹具前提：目标泳道初始恰好 3 个点"
    );

    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<automation-lane-add-point>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开撤销会话"),
    ));
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("活界面 + Tier-1 执行面");
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    assert!(window.get_automation_visible(), "默认必须展开自动化泳道");
    let scroll_x = window.get_roll_scroll_x();
    // 回调入参口径（`ui/arrangement.slint`）：x 是时间轴像素（不含 scroll，
    // 宿主内部再加）；y 是行区帧（`band_y - 42 + 泳道内局部 y`）。
    let click = |tick: u64, local_y: f32| -> (f32, f32) {
        (tick as f32 / tpp - scroll_x, band_y - 42.0 + local_y)
    };

    // ① 容差外普通单击：新增行为不变（点数 3→4，新点 tick=6000），无改值提示。
    let (x, y) = click(6000, band_height / 2.0);
    window.invoke_automation_lane_click(x, y);
    let after_outside = port.try_project().expect("工程在场");
    let points = lane_points(&after_outside, target);
    assert_eq!(points.len(), 4, "容差外单击必须新增一个点");
    assert!(
        points.iter().any(|p| p.tick == 6000),
        "新增点的 tick 必须是点击位置 6000"
    );
    assert!(
        !window.get_module_status_text().contains("已修改自动化点"),
        "新增点时不得出现改值提示，状态栏现状：{}",
        window.get_module_status_text()
    );

    // ② 容差内普通单击（tick 2040，距既有点 1920 仅 120 ticks < 容差 240）：
    //    改既有点值（tick 不变 1920，值 -8.0 → 纵轴顶），点数不变，
    //    且状态栏必须出现改值提示。
    let (x, y) = click(2040, 0.0);
    window.invoke_automation_lane_click(x, y);
    let after_modify = port.try_project().expect("工程在场");
    let points = lane_points(&after_modify, target);
    assert_eq!(points.len(), 4, "容差内普通单击不得新增点");
    let edited = points
        .iter()
        .find(|p| p.tick == 1920)
        .expect("既有点 tick=1920 必须还在");
    assert!(
        (edited.value - domain_max).abs() < 1e-6,
        "既有点值必须被改为点击处的纵轴顶值 {domain_max}，实际 {}",
        edited.value
    );
    let status = window.get_module_status_text().to_string();
    assert!(
        status.contains("已修改自动化点") && status.contains("tick=1920"),
        "容差内普通单击命中既有点时状态栏必须出现改值提示，现状：{status}"
    );

    // ③ 容差内经明确新增选径（新增回调 = Shift+单击的落点）：点数 4→5，
    //    既有点值纹丝不动，新点落在点击位置。
    let (x, y) = click(2040, band_height - 1.0);
    window.invoke_automation_lane_add_point(x, y);
    let after_add = port.try_project().expect("工程在场");
    let points = lane_points(&after_add, target);
    assert_eq!(points.len(), 5, "明确新增选径必须新增一个点");
    let kept = points
        .iter()
        .find(|p| p.tick == 1920)
        .expect("既有点 tick=1920 必须还在");
    assert!(
        (kept.value - domain_max).abs() < 1e-6,
        "新增后既有点值必须保持 {domain_max} 不变，实际 {}",
        kept.value
    );
    // T-FIX-2014246：Shift+单击与普通单击同口径 —— 落点先过 snap_tick(960)，
    // 2040 落在 1920 网格线（不是新增前的 2040 原值）。
    assert!(
        points.iter().any(|p| p.tick == 1920),
        "新增点的 tick 必须吸附到 960 网格线 1920"
    );
}

// ---------------------------------------------------------------------------
// 源码接线断言（`tests/curve_cycle_guard.rs` 同款先例）：指针注入 API 没有
// 修饰键参数 ⇒ .slint 里的 Shift 分支无法经真实指针事件覆盖，只能由文本钉住；
// 行为面由上面的活窗口判据覆盖。
// ---------------------------------------------------------------------------

fn read(rel: &str) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("读 {rel} 失败：{e}"))
}

#[test]
fn add_point_wiring_is_declared_forwarded_and_host_wired() {
    let arr = read("ui/arrangement.slint");
    assert!(
        arr.contains("callback automation-lane-add-point(length, length);"),
        "`ui/arrangement.slint` 必须声明新增回调"
    );
    assert!(
        arr.contains("root.automation-lane-add-point("),
        "泳道 TouchArea 的单击分支必须调新增回调"
    );
    assert!(
        arr.contains("event.modifiers.shift"),
        "泳道 TouchArea 的单击分支必须读 Shift 修饰键（新增选径）"
    );
    let app = read("ui/app.slint");
    assert!(
        app.contains("callback automation-lane-add-point(length, length);"),
        "`ui/app.slint` 必须声明新增回调"
    );
    assert!(
        app.contains("automation-lane-add-point(x, y) =>"),
        "`ui/app.slint` 必须把新增回调转发给宿主"
    );
    let host = read("src/host.rs");
    assert!(
        host.contains("pub fn wire_automation_lane_add_point("),
        "宿主必须有新增接线函数"
    );
    assert!(
        host.contains("wire_automation_lane_add_point(ui, port);"),
        "生产接线（`wire_edit_surfaces`）必须接新增回调"
    );
    let live = read("src/live_surface.rs");
    assert!(
        live.contains("host::wire_automation_lane_add_point(&window, undo);"),
        "判据装配必须接新增回调（与 `wire_automation_lane_click` 同款）"
    );
    let bridge = read("src/bridge.rs");
    assert!(
        bridge.contains("pub fn automation_lane_add_point_ops("),
        "bridge 必须有只新增的 ops 构造器"
    );
    assert!(
        arr.contains("单击：修改/新增自动化点"),
        "泳道悬停提示必须写明三条手势（单击 / Shift+单击 / Ctrl+单击）"
    );
}
