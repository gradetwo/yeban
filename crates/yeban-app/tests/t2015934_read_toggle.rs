//! T-FIX-2015934：自动化泳道 Read 开关 + playhead sweep 判据。
//!
//! - 前提复现：演示工程 cutoff 泳道默认读关闭，playhead sweep 0/960/3840 下标签恒为
//!   “读关闭（静态 1200.000）”，而读开泳道的标签跟随曲线。
//! - 修复判据：经 toggle_automation_read_ops 打开读开关后，同一泳道的标签在三档 tick 下
//!   跟随曲线（200.000 / 1200.000 / 4000.000）；再关回去则回到静态标签。
//! - 元素判据：每条泳道都在语义元素注册表里有一个可点的读开关 Button（-read-toggle）。

use yeban_app::automation::{labels_at_cursor, project_lanes_at_cursor};
use yeban_app::bridge::{
    DEFAULT_TICKS_PER_PIXEL, ViewState, demo_project, toggle_automation_read_ops,
};
use yeban_app::elements::{ElementKind, ElementRegistry};
use yeban_model::{AutomationTarget, Op};

fn cutoff_lane_labels(project: &yeban_model::YebanProjectV1, tick: u64) -> (bool, String) {
    let lanes =
        project_lanes_at_cursor(project, DEFAULT_TICKS_PER_PIXEL, tick).expect("投影演示工程泳道");
    let lane = lanes
        .iter()
        .find(|lane| lane.target_key == "device-0-0")
        .expect("cutoff 泳道存在");
    (lane.read_enabled, lane.label.clone())
}

#[test]
fn premise_repro_playhead_sweep_labels() {
    let project = demo_project();
    for tick in [0u64, 960, 3840] {
        let lanes = project_lanes_at_cursor(&project, DEFAULT_TICKS_PER_PIXEL, tick)
            .expect("投影演示工程泳道");
        eprintln!("tick={tick} lanes={}", lanes.len());
        for lane in &lanes {
            eprintln!(
                "  lane={} read={} label={:?} value_at_cursor={:?} static={:?}",
                lane.element_id,
                lane.read_enabled,
                lane.label,
                lane.value_at_cursor,
                lane.static_value
            );
        }
        let labels = labels_at_cursor(&project, &lanes, tick);
        eprintln!("  labels_at_cursor={labels:?}");
    }
    // 前提断言：读关闭的 DeviceParam(cutoff) 泳道在三次推进下标签完全不变。
    let lanes0 = project_lanes_at_cursor(&project, DEFAULT_TICKS_PER_PIXEL, 0).unwrap();
    let cutoff0 = lanes0
        .iter()
        .find(|lane| lane.target_key == "device-0-0")
        .expect("cutoff 泳道存在");
    assert!(!cutoff0.read_enabled, "演示工程 cutoff 泳道默认读关闭");
    let label0 = cutoff0.label.clone();
    for tick in [960u64, 3840] {
        let lanes = project_lanes_at_cursor(&project, DEFAULT_TICKS_PER_PIXEL, tick).unwrap();
        let cutoff = lanes
            .iter()
            .find(|lane| lane.target_key == "device-0-0")
            .expect("cutoff 泳道存在");
        assert_eq!(cutoff.label, label0, "tick={tick} 时读关闭泳道标签必须不变");
    }
    assert!(
        label0.contains("读关闭") && label0.contains("1200.000"),
        "读关闭标签须为“读关闭（静态 1200.000…）”形态，实际：{label0:?}"
    );
}

#[test]
fn read_toggle_ops_flip_read_enabled_and_labels_follow_curve() {
    let mut project = demo_project();
    let target = AutomationTarget::DeviceParam {
        track_id: project
            .tracks
            .values()
            .find(|track| track.name == "鼓")
            .expect("演示工程有鼓轨")
            .id,
        slot_index: 0,
        param_index: 0,
    };

    // 读关 -> 读开：恰一条 SetAutomationLane，read_enabled 翻转为 true。
    let ops = toggle_automation_read_ops(&project, &target);
    assert_eq!(ops.len(), 1, "读开关切换必须恰好产生一条 Op");
    assert!(
        matches!(&ops[0], Op::SetAutomationLane { new_lane, .. } if new_lane.read_enabled),
        "读开操作必须是 SetAutomationLane{{read_enabled: true}}，实际：{:?}",
        ops[0]
    );
    for op in &ops {
        op.apply(&mut project).expect("应用读开 Op");
    }
    let lane = project
        .tracks
        .values()
        .find_map(|track| track.automation_lanes.get(&target))
        .expect("cutoff 泳道仍在工程里");
    assert!(lane.read_enabled, "应用 Op 后 cutoff 泳道读开关必须打开");

    // 读开后 playhead sweep：三档标签跟随曲线，不再是静态值。
    let (read0, label0) = cutoff_lane_labels(&project, 0);
    let (read960, label960) = cutoff_lane_labels(&project, 960);
    let (read3840, label3840) = cutoff_lane_labels(&project, 3840);
    assert!(read0 && read960 && read3840, "读开后三档投影都须读开");
    assert!(
        !label0.contains("读关闭"),
        "tick=0 读开后标签不得含读关闭：{label0:?}"
    );
    assert!(
        label0.contains("200.000"),
        "tick=0 标签须取曲线值 200.000：{label0:?}"
    );
    assert!(
        label960.contains("1200.000"),
        "tick=960 标签须取曲线值 1200.000：{label960:?}"
    );
    assert!(
        label3840.contains("4000.000"),
        "tick=3840 标签须取曲线值 4000.000：{label3840:?}"
    );
    assert_ne!(label0, label960, "读开后标签必须随播放头变化");
    assert_ne!(label960, label3840, "读开后标签必须随播放头变化");

    // 读开 -> 读关：翻转回去，标签回到静态形态。
    let ops = toggle_automation_read_ops(&project, &target);
    assert_eq!(ops.len(), 1, "读开关切回必须恰好产生一条 Op");
    assert!(
        matches!(&ops[0], Op::SetAutomationLane { new_lane, .. } if !new_lane.read_enabled),
        "读关操作必须是 SetAutomationLane{{read_enabled: false}}，实际：{:?}",
        ops[0]
    );
    for op in &ops {
        op.apply(&mut project).expect("应用读关 Op");
    }
    let (_, label0) = cutoff_lane_labels(&project, 0);
    assert!(
        label0.contains("读关闭") && label0.contains("1200.000"),
        "读关后标签须回到“读关闭（静态 1200.000…）”，实际：{label0:?}"
    );
}

#[test]
fn read_toggle_registered_in_element_registry() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("投影演示工程");
    let registry = ElementRegistry::from_view(&view);
    for (track_index, target_key) in [(0, "volume"), (0, "device-0-0"), (1, "pan")] {
        let id = format!("track-{track_index}-automation-{target_key}-read-toggle");
        let meta = registry
            .get(&id)
            .unwrap_or_else(|| panic!("注册表缺读开关元素 {id}"));
        assert_eq!(meta.kind, ElementKind::Button, "{id} 必须是 Button");
        assert!(
            meta.label.contains("读开关"),
            "{id} 的标签须含“读开关”，实际：{:?}",
            meta.label
        );
    }
}
