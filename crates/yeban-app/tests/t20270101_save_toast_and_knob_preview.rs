//! T-FIX-2020683 回归：保存 pending toast 收尾 + 设备旋钮滚轮/拖动回读。
//!
//! - 保存收尾判据：可见的进行中提示换结果、待补显的进行中提示清掉、
//!   别的流程提示不动（纯函数，toast.rs 内另有单元测试）。
//! - Knob 源码钉：水平+垂直拖、滚轮、拖动本地显示、preview 回调。
//! - 设备旋钮接线钉：lower_dock/app 转发 device-param-preview，
//!   host 只回读模型不提交。

use yeban_app::toast::{PendingOutcomeToast, pending_outcome_toast};

fn read(rel: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn save_outcome_toast_decision() {
    let own = "正在后台保存工程：a…";
    assert_eq!(
        pending_outcome_toast(own, "", &[own]),
        PendingOutcomeToast::ReplaceVisible
    );
    assert_eq!(
        pending_outcome_toast("磁盘已满", own, &[own]),
        PendingOutcomeToast::ClearPending,
        "保存已结束，待补显的进行中提示不得回放"
    );
    assert_eq!(
        pending_outcome_toast("导入完成", "别的提示", &[own]),
        PendingOutcomeToast::Leave
    );
}

#[test]
fn knob_supports_horizontal_drag_wheel_and_preview() {
    let knob = read("ui/controls/knob.slint");
    assert!(knob.contains("callback preview(float);"), "preview 回调");
    assert!(
        knob.contains("self.mouse-x - root.drag-start-x"),
        "水平拖动须调参"
    );
    assert!(
        knob.contains("root.drag-start-y - self.mouse-y"),
        "垂直拖动保留"
    );
    assert!(knob.contains("scroll-event(event)"), "滚轮调参");
    assert!(
        knob.contains("root.dragging ? root.drag-value : root.value"),
        "拖动中本地显示不被模型绑定打回"
    );
    assert!(knob.contains("root.preview(root.drag-value);"));
}

#[test]
fn device_knobs_forward_preview_to_host_readback() {
    let dock = read("ui/lower_dock.slint");
    assert!(
        dock.matches("root.device-param-preview(").count() >= 6,
        "主/第二/extra/编辑行旋钮都须转发 preview，实际 {}",
        dock.matches("root.device-param-preview(").count()
    );
    let app = read("ui/app.slint");
    assert!(app.contains("callback device-param-preview(string, string, float);"));
    assert!(app.contains("root.device-param-preview(device, param, value);"));
    let host = read("src/host/aether_help.rs");
    assert!(host.contains("on_device_param_preview"));
    assert!(host.contains("apply_device_param_preview"));
    let io = read("src/host/project_io.rs");
    assert!(
        io.contains("SaveOutcomeToast::ReplaceVisible"),
        "保存收尾须换掉可见 pending toast"
    );
    assert!(io.contains("SaveOutcomeToast::ClearPending"));
}
