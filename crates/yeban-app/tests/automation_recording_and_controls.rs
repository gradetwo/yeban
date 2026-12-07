//! `[ARCH-RT-001 / MODEL-AST-004]` 自动化写模式、点绘制与录制 (G-A1, G-A2)。
//!
//! 2026-11-26 T-FIX-532：本文件此前的三条测试只断言 `ui/app.slint` 含
//! `> playing:` 与 `src/host.rs` 含 `apply_transport` —— 与自动化毫无关系
//! （假绿）。现恢复为**行为**判据：每条都调用生产的纯函数，把返回的 `Op`
//! 应用到规范样本，再从文档里读回结果。
//!
//! 判据：
//! 1. 写模式循环 Off ⇄ Touch（旧工程的 Latch / Write 一并折回 Off；每一步读回 lane.write_mode）；
//! 2. 泳道点击把目标 / tick / value 落到 `Op::SetAutomationPoint` 并读回；
//! 3. 录制单点与多点：write_mode = Off 时零 op；录制点数与 tick 序列逐项读回。

use yeban_app::automation::AutomationAxis;
use yeban_app::bridge::{
    ViewState, automation_lane_click_ops, cycle_automation_write_mode_ops,
    record_automation_points_ops, record_automation_touch_ops,
};
use yeban_model::project::{AutomationTarget, YebanProjectV1};
use yeban_model::samples::filled_project;
use yeban_model::{AutomationWriteMode, Op};

/// 规范样本里那条带音量自动化泳道的轨（lead 的 TrackVolume）。
fn lead_volume(project: &YebanProjectV1) -> AutomationTarget {
    project
        .tracks
        .values()
        .find(|track| {
            track
                .automation_lanes
                .keys()
                .any(|target| matches!(target, AutomationTarget::TrackVolume { .. }))
        })
        .map(|track| AutomationTarget::TrackVolume { track_id: track.id })
        .expect("规范样本必须有一条音量自动化泳道")
}

/// 把一批生产 op 应用到文档（每一步都过模型前置条件与不变量）。
fn apply(project: &mut YebanProjectV1, ops: &[Op]) {
    for op in ops {
        op.apply(project)
            .unwrap_or_else(|error| panic!("生产 op 必须能在规范样本上应用: {error}"));
    }
}

/// 判据 1：写模式循环，逐档从文档读回。
#[test]
fn automation_write_mode_cycling() {
    let mut project = filled_project();
    let target = lead_volume(&project);
    // 当前生产实现只遍历 Off ⇄ Touch（旧工程的 Latch / Write 读作 Touch，
    // 再点一次关掉）。序列从规范样本的现读模式起算，逐档核对。
    let first = project
        .track(&target.track_id())
        .ok()
        .and_then(|track| track.automation_lanes.get(&target))
        .map(|lane| lane.write_mode)
        .unwrap_or(AutomationWriteMode::Off);
    let flip = if first == AutomationWriteMode::Off {
        AutomationWriteMode::Touch
    } else {
        AutomationWriteMode::Off
    };
    let expected = [flip, first, flip, first];
    for want in expected {
        let ops = cycle_automation_write_mode_ops(&project, &target);
        assert_eq!(ops.len(), 1, "一次循环必须恰好一条 op");
        apply(&mut project, &ops);
        let lane = project
            .track(&target.track_id())
            .expect("轨必须仍在")
            .automation_lanes
            .get(&target)
            .expect("泳道必须仍在");
        assert_eq!(
            lane.write_mode, want,
            "写模式必须在 Off 与 Touch 之间翻转（第一步 {first:?} → {flip:?}）"
        );
    }
}

/// 判据 2：点击写点 —— 目标、tick、value 三样都从文档读回。
#[test]
fn automation_lane_click_and_point_editing() {
    let mut project = filled_project();
    let target = lead_volume(&project);
    let view = ViewState::from_project(&project).expect("规范样本必须能投影");
    let lane_index = view
        .automation_lanes
        .iter()
        .position(|lane| lane.target == target)
        .expect("投影里必须有这条泳道");
    let lane_view = &view.automation_lanes[lane_index];

    // px_to_tick = px × ticks_per_pixel ⇒ 10px × 30 = tick 300；与既有点 0 的
    // 距离 300 > 8px 容差（240 tick）⇒ 新建而不是改旧点。
    let (ticks_per_pixel, click_x, height_px) = (30_u64, 10.0_f32, 120.0_f32);
    let click_y = height_px / 2.0;
    let axis = AutomationAxis::new(lane_view.domain_min, lane_view.domain_max, height_px);
    let expected_value = axis.value_at_y(click_y);

    let ops = automation_lane_click_ops(
        &project,
        lane_index,
        click_x,
        click_y,
        0.0,
        ticks_per_pixel,
        height_px,
        0,
    );
    assert_eq!(ops.len(), 1, "一次点击必须恰好一条 SetAutomationPoint");
    match &ops[0] {
        Op::SetAutomationPoint {
            target: op_target,
            old_point,
            new_point,
            ..
        } => {
            assert_eq!(*op_target, target, "点必须落在点击的那条泳道上");
            assert!(old_point.is_none(), "远离既有点 ⇒ 新建点");
            assert_eq!(
                new_point.tick, 300,
                "tick 必须由像素按 30 tick/px 反算（10px ⇒ 300）"
            );
        }
        other => panic!("期望 SetAutomationPoint，得到 {other:?}"),
    }
    apply(&mut project, &ops);

    let lane = project
        .track(&target.track_id())
        .expect("轨必须仍在")
        .automation_lanes
        .get(&target)
        .expect("泳道必须仍在");
    let point = lane
        .points
        .values()
        .find(|point| point.tick == 300)
        .expect("点击后文档里必须有一条 tick=300 的点");
    assert!(
        (point.value - expected_value).abs() < 1e-4,
        "读回值 {} 必须等于点击 y 在轴上的取值 {expected_value}",
        point.value
    );
}

/// 判据 3：录制 —— Off 时零 op；单点与多点的条数与 tick 序列逐项读回。
#[test]
fn automation_recording_generation() {
    let mut project = filled_project();
    let target = lead_volume(&project);

    // 单点（Touch 模式）：恰好一条 op，读回 tick / value。
    let ops = record_automation_touch_ops(&project, &target, 120, -12.0);
    assert_eq!(ops.len(), 1, "Touch 模式下一次录制必须写一个点");
    apply(&mut project, &ops);
    let lane = project
        .track(&target.track_id())
        .expect("轨必须仍在")
        .automation_lanes
        .get(&target)
        .expect("泳道必须仍在");
    let recorded = lane
        .points
        .values()
        .find(|point| point.tick == 120)
        .expect("录制必须落进文档");
    assert_eq!(recorded.value, -12.0, "读回值必须等于录制值");

    // 写模式 Off ⇒ 录制一枪不放。
    project
        .tracks
        .get_mut(&target.track_id())
        .expect("轨必须仍在")
        .automation_lanes
        .get_mut(&target)
        .expect("泳道必须仍在")
        .write_mode = AutomationWriteMode::Off;
    assert!(
        record_automation_touch_ops(&project, &target, 240, -6.0).is_empty(),
        "write_mode = Off 时录制不得写任何 op"
    );
    project
        .tracks
        .get_mut(&target.track_id())
        .expect("轨必须仍在")
        .automation_lanes
        .get_mut(&target)
        .expect("泳道必须仍在")
        .write_mode = AutomationWriteMode::Touch;

    // 多点：条数 = 点数，tick 序列逐项读回。
    let points = [(480_u64, -3.0_f32), (960, 0.5), (1440, -24.0)];
    let ops = record_automation_points_ops(&project, &target, &points);
    assert_eq!(ops.len(), points.len(), "多点录制的 op 数必须等于点数");
    apply(&mut project, &ops);
    let lane = project
        .track(&target.track_id())
        .expect("轨必须仍在")
        .automation_lanes
        .get(&target)
        .expect("泳道必须仍在");
    let mut recorded_ticks: Vec<u64> = lane
        .points
        .values()
        .filter(|point| points.iter().any(|(tick, _)| *tick == point.tick))
        .map(|point| point.tick)
        .collect();
    recorded_ticks.sort_unstable();
    let expected_ticks: Vec<u64> = {
        let mut ticks = points.iter().map(|(tick, _)| *tick).collect::<Vec<_>>();
        ticks.sort_unstable();
        ticks
    };
    assert_eq!(recorded_ticks, expected_ticks, "tick 序列必须逐项读回");
    for (tick, value) in points {
        let point = lane
            .points
            .values()
            .find(|point| point.tick == tick)
            .expect("每个录制点都必须落进文档");
        assert_eq!(point.value, value, "tick {tick} 的值必须逐位读回");
    }

    // 空输入 ⇒ 零 op（不是"提交一条空 batch"）。
    assert!(
        record_automation_points_ops(&project, &target, &[]).is_empty(),
        "空点集不得产生 op"
    );
}
