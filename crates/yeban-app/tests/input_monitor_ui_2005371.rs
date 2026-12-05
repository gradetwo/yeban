//! T-FIX-2005371（输入监听 A）：app/UI 面的开关状态、常驻电平、设备失败提示、
//! 无引擎总线原因与 Arm 可见回执。
//!
//! 只钉 UI 面；引擎是否真的把输入送进监听由 T-FIX-2005372 负责。因此这里⛔ 不断言
//! “能听到”，只断言界面不把“开关开”冒充成“已接通”。

use std::rc::Rc;

use slint::ComponentHandle;
use yeban_app::engine_host::EngineHost;
use yeban_app::host::{input_monitor_view_text, refresh_input_monitor_view, wire_input_monitor};
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::{Op, TrackKind, samples::filled_project};

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_700_000_000_000;

fn window_and_port(name: &str) -> (MainWindow, Rc<UndoPort>) {
    let project = filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(name, "yeban-app", project.clone(), NOW_MS).expect("打开会话"),
    ));
    let live = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            engine_quanta: 0,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    (live.ui().clone_strong(), port)
}

fn audio_track_id(port: &UndoPort) -> yeban_model::EntityId {
    port.try_project()
        .expect("权威工程")
        .tracks
        .values()
        .find(|track| track.kind == TrackKind::Audio)
        .expect("filled_project 必须有一条音频轨")
        .id
}

#[test]
fn state_machine_names_the_no_engine_reason_and_never_claims_audible() {
    // 纯状态映射：无引擎总线 + 已武装，也必须明说“未接”，⛔ 不是“监听已工作”。
    let (status, reason, retry) = input_monitor_view_text(true, None, false, false, true);
    assert!(status.contains("引擎总线未接"), "status={status}");
    assert!(reason.contains("监听不会出声"), "reason={reason}");
    assert!(!retry, "无引擎不是设备失败，不给重试入口");

    // 有引擎总线但未 Arm：说等待 Arm，不冒充出声。
    let (status, reason, _) = input_monitor_view_text(true, None, false, true, false);
    assert!(status.contains("等待音频轨 Arm"), "status={status}");
    assert!(reason.contains("不会把输入送到监听"), "reason={reason}");

    // 设备失败优先给人话 + 恢复入口。
    let (status, reason, retry) =
        input_monitor_view_text(true, Some("输入设备打不开：device busy"), false, true, true);
    assert!(status.contains("输入设备不可用"), "status={status}");
    assert!(reason.contains("device busy"), "reason={reason}");
    assert!(retry, "设备失败必须给恢复入口");
}

#[test]
fn toggle_writes_engine_controls_and_has_a_visible_receipt() {
    let (ui, port) = window_and_port("input-monitor-toggle");
    let engine = Rc::new(std::cell::RefCell::new(EngineHost::new()));
    wire_input_monitor(&ui, &port, Some(Rc::clone(&engine)));
    assert!(!ui.get_input_monitor_enabled());
    assert_eq!(ui.get_input_monitor_status().as_str(), "监听关");

    ui.invoke_input_monitor_toggle();
    // 开关意图与引擎原子开关同拍；即使本机没有输入设备，也不能静默失效。
    assert!(ui.get_input_monitor_enabled());
    assert!(engine.borrow().input_monitor_controls().enabled());
    assert!(
        ui.get_toast_message().contains("输入监听"),
        "开关必须有可见回执，实际：{}",
        ui.get_toast_message()
    );
    // 没有设备时给人话原因；有设备时至少明说“引擎总线未接”。
    let status = ui.get_input_monitor_status().to_string();
    let reason = ui.get_input_monitor_reason().to_string();
    assert!(
        status.contains("输入设备") || status.contains("引擎总线未接"),
        "status={status}"
    );
    assert!(!reason.is_empty(), "开监听后状态原因不能为空");

    ui.invoke_input_monitor_toggle();
    assert!(!ui.get_input_monitor_enabled());
    assert!(!engine.borrow().input_monitor_controls().enabled());
    assert!(
        ui.get_toast_message().contains("已关闭"),
        "关监听也必须有可见回执，实际：{}",
        ui.get_toast_message()
    );
    assert_eq!(ui.get_input_monitor_level_text().as_str(), "—");
}

#[test]
fn device_lost_is_diagnosable_and_retry_clears_it() {
    let (ui, port) = window_and_port("input-monitor-lost");
    let engine = Rc::new(std::cell::RefCell::new(EngineHost::new()));
    wire_input_monitor(&ui, &port, Some(Rc::clone(&engine)));
    ui.invoke_input_monitor_toggle();

    engine.borrow().set_input_monitor_device_lost(true);
    refresh_input_monitor_view(&ui, Some(&engine));
    assert_eq!(ui.get_input_monitor_status().as_str(), "输入设备丢失");
    assert!(ui.get_input_monitor_retry_visible());
    assert!(
        ui.get_input_monitor_reason().contains("检查连接"),
        "失败提示必须是可操作的人话，实际：{}",
        ui.get_input_monitor_reason()
    );

    ui.invoke_input_monitor_retry();
    assert!(!engine.borrow().input_monitor_controls().device_lost());
    assert!(
        ui.get_toast_message().contains("重新探测") || ui.get_toast_message().contains("仍未接通"),
        "重试必须有可见回执，实际：{}",
        ui.get_toast_message()
    );
}

#[test]
fn arm_is_aggregated_into_engine_and_the_monitor_bar() {
    let (ui, port) = window_and_port("input-monitor-arm");
    let engine = Rc::new(std::cell::RefCell::new(EngineHost::new()));
    wire_input_monitor(&ui, &port, Some(Rc::clone(&engine)));
    let track_id = audio_track_id(&port);

    port.commit_ops(
        NOW_MS,
        "录音准备",
        vec![Op::SetTrackArmed {
            track_id,
            old_armed: false,
            new_armed: true,
        }],
    )
    .expect("Arm 提交");
    refresh_input_monitor_view(&ui, Some(&engine));
    assert!(ui.get_input_monitor_armed(), "界面必须读到已 Arm");
    assert!(
        engine.borrow().input_monitor_controls().armed(),
        "引擎 armed 必须同源"
    );

    port.commit_ops(
        NOW_MS,
        "取消录音准备",
        vec![Op::SetTrackArmed {
            track_id,
            old_armed: true,
            new_armed: false,
        }],
    )
    .expect("撤销 Arm");
    refresh_input_monitor_view(&ui, Some(&engine));
    assert!(!ui.get_input_monitor_armed());
    assert!(!engine.borrow().input_monitor_controls().armed());
}
