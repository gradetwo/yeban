//! T-FIX-2003633：自动化写入模式必须有活的 GUI 入口，而不是只存在于 bridge 测试里。
//!
//! 修前 `cycle_automation_write_mode_ops` 全仓只有定义与测试引用，任何 `.slint`
//! 都没有写模式控件；手册 ch06 却让用户“选写入模式”。本单在每条自动化泳道的标签层
//! 加一个 `track-{i}-automation-{key}-write-mode` 按钮：
//! - 状态直接显示 `关` / `触碰`；
//! - 点击与无障碍默认动作都落到宿主的 `wire_automation_lane_cycle_write_mode`；
//! - 宿主只调既有的 `cycle_automation_write_mode_ops`，⛔ 不另写模型写路径；提交可撤销。

use slint::Model as _;
use std::rc::Rc;

use yeban_app::automation::{write_label, write_mode_element_id};
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::AutomationWriteMode;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::render::Tier1Window;

const NOW_MS: u64 = 1_700_000_000_000;

fn port_with(project: &yeban_model::YebanProjectV1) -> Rc<UndoPort> {
    Rc::new(UndoPort::new(
        UndoSession::open("<自动化写模式>", "yeban-app", project.clone(), NOW_MS)
            .expect("打开撤销会话"),
    ))
}

#[test]
fn automation_lane_write_mode_button_cycles_off_and_touch_in_a_live_window() {
    let _tier1 = Tier1Window::install(Size::new(1440, 900)).expect("装 Tier-1 无头平台");
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("投影");

    // 选一条有采样点的泳道：它在 `Touch -> Off` 时不会被当作隐式泳道回收。
    let lane = view
        .automation_lanes
        .iter()
        .find(|lane| !lane.points.is_empty())
        .expect("filled_project 必须有一条带点的自动化泳道")
        .clone();
    let initial_mode = lane.write_mode;
    let first_expected = match initial_mode {
        AutomationWriteMode::Off => AutomationWriteMode::Touch,
        _ => AutomationWriteMode::Off,
    };
    let second_expected = match first_expected {
        AutomationWriteMode::Off => AutomationWriteMode::Touch,
        _ => AutomationWriteMode::Off,
    };
    let write_id = write_mode_element_id(lane.track_index, &lane.target_key);
    let lane_index = lane.index;
    let target = lane.target;

    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 0).expect("构造活窗口");
    let port = port_with(&project);
    host::wire_edit_surfaces(&ui, &port);

    // ① 活树可达：测试端口按可见性裁剪 ⇒ 能找到即证明按钮在场且可见。
    let handle = find_by_accessible_id(&ui, &write_id)
        .unwrap_or_else(|| panic!("活控件树必须含 `{write_id}`（修复前没有 ⇒ 红对照）"));

    // ② 无障碍默认动作 ⇒ 既有 cycle ops 写进工程。
    handle.invoke_accessible_default_action();
    let after_on = port.project();
    assert_eq!(
        after_on
            .tracks
            .get(&target.track_id())
            .expect("目标轨")
            .automation_lanes
            .get(&target)
            .expect("目标泳道")
            .write_mode,
        first_expected,
        "按钮必须按两态循环切到 {first_expected:?}"
    );
    assert_eq!(
        &ui.get_automation_lane_write_labels()
            .row_data(lane_index)
            .expect("状态行")
            .to_string(),
        write_label(first_expected),
        "按钮状态文字必须跟到 {first_expected:?}"
    );

    // ③ 再按一次 ⇒ 另一态；同一入口可逆。
    let handle = find_by_accessible_id(&ui, &write_id).expect("重投影后按钮仍在场");
    handle.invoke_accessible_default_action();
    let after_off = port.project();
    assert_eq!(
        after_off
            .tracks
            .get(&target.track_id())
            .expect("目标轨")
            .automation_lanes
            .get(&target)
            .expect("目标泳道")
            .write_mode,
        second_expected,
        "第二次点击必须回到 {second_expected:?}"
    );
    assert_eq!(
        &ui.get_automation_lane_write_labels()
            .row_data(lane_index)
            .expect("状态行")
            .to_string(),
        write_label(second_expected),
        "按钮状态文字必须跟到 {second_expected:?}"
    );

    // ④ 指针点击与无障碍默认动作共用同一个 root 回调（源码两侧逐字同一落点）。
    let arrangement = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/arrangement.slint"),
    )
    .expect("读 arrangement.slint");
    assert!(
        arrangement.contains(
            "accessible-action-default => { root.automation-lane-cycle-write-mode(lane_index); }"
        ),
        "无障碍默认动作必须走写模式回调"
    );
    assert!(
        arrangement.contains("clicked => { root.automation-lane-cycle-write-mode(lane_index); }"),
        "指针点击必须走同一个写模式回调"
    );
}
