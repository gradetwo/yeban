//! T-FIX-2019795 判据：时间线横向缩放滑块五项。
//!
//! - F1 百分比语义：100% = 最大放大（tpp=1），放大数字变大，不再反直觉。
//! - F2 死区：值域映射到 [适配档, 最大放大]，0% = 适配档，全程无死区。
//! - F3 极值反馈对称：放大到顶与缩小到适配档都响亮提示。
//! - F4 滑块缩放锚定播放头：缩放前后播放头屏幕位置不变。
//! - F5 无障碍 set_value/键盘接线在 arrangement.slint（声明面，本文件以
//!   滑块回调同路径行为覆盖 set_value 落点：百分比 ⇒ 同一 zoom-h-slider）。
//!
//! 红对照：把 `zoom_h_fraction` 改回旧口径 `ln(tpp)/ln(960)` 时
//! `percent_is_max_at_max_zoom_in` / `fit档_is_zero_percent_no_dead_zone` 失败；
//! 滑块 handler 改回保持像素偏移时 `slider_zoom_keeps_playhead_on_screen` 失败；
//! 删放大到顶提示时 `zoom_in_at_top_is_loud` 失败。
//!
//! 运行（≥8 GB 节点）：
//! `cargo test -p yeban-app --features ui-test-port --test t2019795_zoom_h_slider`

use std::rc::Rc;

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

/// 短工程适配档示例：旧口径下约 54% 的位置（ln(41)/ln(960) ≈ 0.54）。
const FIT_TPP: u64 = 41;

#[test]
fn percent_is_max_at_max_zoom_in() {
    // F1：最大放大 = 100%，放大（tpp 变小）百分比单调变大。
    assert_eq!(host::zoom_h_fraction(1, FIT_TPP), 1.0);
    let wide = host::zoom_h_fraction(30, FIT_TPP);
    let close = host::zoom_h_fraction(10, FIT_TPP);
    assert!(close > wide, "放大后百分比必须变大：{wide} -> {close}");
    assert!((0.0..1.0).contains(&wide));
}

#[test]
fn fit_is_zero_percent_no_dead_zone() {
    // F2：适配档 = 0%，滑块全程映射到不同缩放（无被夹紧的死区段）。
    assert_eq!(host::zoom_h_fraction(FIT_TPP, FIT_TPP), 0.0);
    assert_eq!(host::zoom_h_ticks_per_pixel(0.0, FIT_TPP), FIT_TPP);
    assert_eq!(host::zoom_h_ticks_per_pixel(1.0, FIT_TPP), 1);
    let quarter = host::zoom_h_ticks_per_pixel(0.25, FIT_TPP);
    let half = host::zoom_h_ticks_per_pixel(0.5, FIT_TPP);
    let three_quarter = host::zoom_h_ticks_per_pixel(0.75, FIT_TPP);
    assert!(
        FIT_TPP > quarter && quarter > half && half > three_quarter && three_quarter > 1,
        "滑块四分位必须单调映射：{FIT_TPP} {quarter} {half} {three_quarter} 1"
    );
    // 互逆：任意 fraction 落点再读回百分比一致（舍入容差内）。
    for fraction in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
        let tpp = host::zoom_h_ticks_per_pixel(fraction, FIT_TPP);
        let back = host::zoom_h_fraction(tpp, FIT_TPP);
        assert!(
            (back - fraction).abs() < 0.05,
            "互逆漂移过大：{fraction} -> tpp {tpp} -> {back}"
        );
    }
}

#[test]
fn playhead_anchor_keeps_screen_position() {
    // F4 纯函数面：播放头 tick 9600，旧 tpp=30、scroll=100 ⇒ 屏幕 x=220；
    // 新 tpp=10 后 scroll 必须为 960-220=740，播放头不动。
    let scroll = host::zoom_scroll_anchored_at_playhead(9_600, 100.0, 30, 10, 1_600.0);
    assert_eq!(scroll, 740.0);
}

fn fixture(session_name: &str) -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("演示工程投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let session =
        UndoSession::open(session_name, "ui-test", project.clone(), 1).expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_zoom_controls(port.ui(), &undo);
    (port, undo)
}

#[test]
fn zoom_in_at_top_is_loud() {
    // F3：放大到顶不再静默，与缩小到适配档对称提示。
    let (port, _undo) = fixture("t2019795-zoom-in-top");
    let ui = port.ui();
    ui.set_roll_ticks_per_pixel(1);
    ui.invoke_zoom_h_step(true);
    assert!(
        ui.get_module_status().contains("最大"),
        "放大到顶必须响亮提示，module-status={}",
        ui.get_module_status()
    );
    assert_eq!(ui.get_zoom_h_fraction(), 1.0, "最大放大拇指/百分比为 100%");
}

#[test]
fn zoom_out_at_fit_is_loud() {
    let (port, _undo) = fixture("t2019795-zoom-out-fit");
    let ui = port.ui();
    ui.set_roll_ticks_per_pixel(960);
    ui.invoke_zoom_h_step(false);
    ui.invoke_zoom_h_step(false);
    assert!(
        ui.get_module_status().contains("全曲总览"),
        "缩小到适配档必须响亮提示，module-status={}",
        ui.get_module_status()
    );
    assert_eq!(ui.get_zoom_h_fraction(), 0.0, "适配档拇指/百分比为 0%");
}

#[test]
fn slider_zoom_keeps_playhead_on_screen() {
    // F4 行为面：滑块拖到 100%（tpp=1），播放头屏幕位置保持不变。
    let (port, _undo) = fixture("t2019795-slider-anchor");
    let ui = port.ui();
    ui.set_roll_ticks_per_pixel(30);
    ui.set_roll_scroll_x(100.0);
    ui.set_playhead_ticks(9_600);
    // 旧屏幕位置：9600/30 - 100 = 220px。
    ui.invoke_zoom_h_slider(1.0);
    assert_eq!(ui.get_roll_ticks_per_pixel(), 1, "滑块 100% = 最大放大");
    assert_eq!(ui.get_zoom_h_fraction(), 1.0);
    let screen_x = 9_600.0 / ui.get_roll_ticks_per_pixel() as f32 - ui.get_roll_scroll_x();
    assert!(
        (screen_x - 220.0).abs() < 0.5,
        "播放头屏幕位置必须保持 220px，实得 {screen_x}（scroll={}）",
        ui.get_roll_scroll_x()
    );
}
