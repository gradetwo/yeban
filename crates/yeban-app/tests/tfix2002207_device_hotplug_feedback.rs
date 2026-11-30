//! T-FIX-2002207：音频设备热插拔/重建必须在界面可见 —— **接线判据**。
//!
//! 行为判据（状态 → 人话提示映射）住在 `src/host.rs` 的 `device_watch_user_notice`
//! 单测。本文件钉三条接线：
//!
//! 1. main.rs 心跳调用 `watch_device(&ui_tick, …)`（把界面句柄传进去）；
//! 2. `watch_device` 在状态变化臂调 `apply_device_watch_notice`；
//! 3. 该函数写 `audio-device-status` 且弹 floating toast（复用既有通道，⛔ 不新增 a11y-id）。
//!
//! 任一处退回"只 eprintln"⇒ 本判据红。

const MAIN: &str = include_str!("../src/main.rs");
const HOST: &str = include_str!("../src/host.rs");

fn flatten(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn heartbeat_passes_ui_handle_to_watch_device() {
    let main = flatten(MAIN);
    assert!(
        main.contains("watch_device(&ui_tick,"),
        "心跳必须把 ui_tick 传给 watch_device（否则无法写界面）"
    );
}

#[test]
fn watch_device_surfaces_state_changes_to_ui() {
    let host = flatten(HOST);
    // 状态行变化臂 + 重建成功/失败臂都应写界面（至少两处调用）。
    let calls = host
        .matches("apply_device_watch_notice(ui, &self.engine")
        .count();
    assert!(
        calls >= 3,
        "watch_device 的状态变化/重建成功/失败三处都应写界面（实测 {calls} 处）"
    );
}

#[test]
fn notice_writer_updates_status_and_toast_without_new_a11y_id() {
    let host = flatten(HOST);
    assert!(
        host.contains("ui.set_audio_device_status(line.into())"),
        "端点提示必须刷新 audio-device-status 状态行"
    );
    assert!(
        host.contains("ui.set_show_floating_toast(true)"),
        "端点提示必须弹非阻断 floating toast"
    );
    // 复用既有控件（audio-device-status 注册表已登记），本修复不新增 accessible-id。
    assert!(
        !host.contains("audio-device-status-watch"),
        "不得新增未注册的 accessible-id（复用既有 audio-device-status）"
    );
}
