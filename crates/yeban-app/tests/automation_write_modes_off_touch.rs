//! ⭐ T-FIX-531：界面只暴露 Off / Touch 两态；旧工程里的 Write / Latch
//! 不再显示成“写入 / 锁存”两个没有真实行为的第三态，而是按 Touch 显示/录制。

use yeban_app::automation::write_label;
use yeban_app::bridge::{ViewState, cycle_automation_write_mode_ops, record_automation_touch_ops};
use yeban_model::samples::filled_project;
use yeban_model::{AutomationTarget, AutomationWriteMode, Op};

fn lane_target(project: &yeban_model::YebanProjectV1) -> (yeban_model::EntityId, AutomationTarget) {
    project
        .tracks
        .iter()
        .find_map(|(track_id, track)| {
            track
                .automation_lanes
                .iter()
                .find(|(_, lane)| !lane.points.is_empty())
                .map(|(target, _)| (*track_id, *target))
        })
        .expect("filled_project 必须有一条带点的自动化泳道")
}

fn set_mode(
    project: &mut yeban_model::YebanProjectV1,
    target: AutomationTarget,
    mode: AutomationWriteMode,
) {
    project
        .tracks
        .get_mut(&target.track_id())
        .expect("目标轨")
        .automation_lanes
        .get_mut(&target)
        .expect("目标泳道")
        .write_mode = mode;
}

#[test]
fn only_off_and_touch_are_exposed_and_match_recording_behavior() {
    let (track_id, target) = lane_target(&filled_project());
    assert_eq!(track_id, target.track_id());

    for (stored, next, label, record_ops) in [
        (
            AutomationWriteMode::Off,
            AutomationWriteMode::Touch,
            "关",
            0,
        ),
        (
            AutomationWriteMode::Touch,
            AutomationWriteMode::Off,
            "触碰",
            1,
        ),
        // 旧工程可能保存这两个值：界面/行为都必须归一到 Touch。
        (
            AutomationWriteMode::Latch,
            AutomationWriteMode::Off,
            "触碰",
            1,
        ),
        (
            AutomationWriteMode::Write,
            AutomationWriteMode::Off,
            "触碰",
            1,
        ),
    ] {
        let mut project = filled_project();
        set_mode(&mut project, target, stored);

        let cycle = cycle_automation_write_mode_ops(&project, &target);
        let new_mode = cycle
            .iter()
            .find_map(|op| match op {
                Op::SetAutomationLane { new_lane, .. } => Some(new_lane.write_mode),
                _ => None,
            })
            .expect("有带点的泳道时必须发 SetAutomationLane");
        assert_eq!(new_mode, next, "写模式 {stored:?} 的下一态必须是 {next:?}");

        let view = ViewState::from_project(&project).expect("投影");
        let lane = view
            .automation_lanes
            .iter()
            .find(|lane| lane.target == target)
            .expect("视图泳道");
        assert_eq!(lane.write_mode, stored, "视图必须如实保留模型值");
        assert_eq!(write_label(stored), label, "写模式 {stored:?} 的界面短名");
        assert_eq!(lane.write_label, label, "视图标签不得出现第三态");
        assert!(
            !lane.badge.contains("写入") && !lane.badge.contains("锁存"),
            "界面不得显示没有行为的第三态: {}",
            lane.badge
        );

        let recorded = record_automation_touch_ops(&project, &target, 42, 0.5);
        assert_eq!(
            recorded
                .iter()
                .filter(|op| matches!(op, Op::SetAutomationPoint { .. }))
                .count(),
            record_ops,
            "写模式 {stored:?} 的录制点数必须与界面语义一致"
        );
    }
}
