//! T-FIX-2019937（审计 R1811-2 F1）：自动化泳道标签跟随播放头判据。
//!
//! ARCH §1.4 引用的同名判据文件此前不存在。标签求值是纯函数
//! `automation::labels_at_cursor`（走带每跳以引擎 `position_ticks` 调用，
//! 见 `ProductionLoop::automation_cursor`）：读开泳道的标签随求值 tick
//! 跟随曲线，读关泳道恒为静态值，不随播放头变化。

use yeban_app::automation::{labels_at_cursor, project_lanes_at_cursor};
use yeban_app::bridge::{DEFAULT_TICKS_PER_PIXEL, demo_project, toggle_automation_read_ops};
use yeban_model::AutomationTarget;

fn cutoff_label(project: &yeban_model::YebanProjectV1, tick: u64) -> String {
    let lanes =
        project_lanes_at_cursor(project, DEFAULT_TICKS_PER_PIXEL, tick).expect("投影演示工程泳道");
    let index = lanes
        .iter()
        .position(|lane| lane.target_key == "device-0-0")
        .expect("cutoff 泳道存在");
    labels_at_cursor(project, &lanes, tick)[index].clone()
}

#[test]
fn labels_follow_the_playhead_tick_when_read_is_on() {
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
    // 演示工程 cutoff 泳道默认读关：标签不随播放头 tick 变化。
    let closed_0 = cutoff_label(&project, 0);
    assert_eq!(cutoff_label(&project, 3840), closed_0);
    assert!(closed_0.contains("读关闭"), "读关标签形态：{closed_0:?}");

    for op in toggle_automation_read_ops(&project, &target) {
        op.apply(&mut project).expect("应用读开 Op");
    }
    // 读开后标签按求值 tick 跟随曲线（定位后跟到引擎实际读数）。
    let label_0 = cutoff_label(&project, 0);
    let label_960 = cutoff_label(&project, 960);
    let label_3840 = cutoff_label(&project, 3840);
    assert!(label_0.contains("200.000"), "tick=0：{label_0:?}");
    assert!(label_960.contains("1200.000"), "tick=960：{label_960:?}");
    assert!(label_3840.contains("4000.000"), "tick=3840：{label_3840:?}");
    assert_ne!(label_0, label_960);
    assert_ne!(label_960, label_3840);
    // 同一 tick 重算结果确定（纯函数，无陈旧值）。
    assert_eq!(cutoff_label(&project, 960), label_960);
}
