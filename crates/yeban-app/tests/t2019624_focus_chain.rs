//! T-FIX-2019624 回归（2019556 F2-F5）：键盘焦点链与焦点可见性。
//!
//! - F2：浏览器搜索框 Tab/Shift+Tab 退出到快捷键层（不再陷阱）；
//!   文本焦点下宿主不认领 Shift+Tab，局部导航不抢画布
//!   SelectConsoleTab(2)。
//! - F3：音频设置 Tab 循环含并行按钮与输入延迟字段，链尾回环不逃逸。
//! - F4：导出格式/声道/范围三组分段各为一个 Tab 站，左右方向键切换。
//! - F5：统一 FocusRing token 挂载由接线脚本钉（像素证据欠 GUI 节点）。
//!
//! 运行（大内存节点；本机内存门禁下不编译 yeban-app 测试目标）：
//! `cargo test -p yeban-app --features ui-test-port --test t2019624_focus_chain`

use slint::{ComponentHandle as _, ModelRc, SharedString, VecModel};
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::port::KeyCode;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1600, 1000);

fn build_port() -> LivePort<MainWindow> {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口")
}

fn redraw(port: &mut LivePort<MainWindow>) {
    port.window().request_redraw();
    let _ = port.window().capture().expect("重绘");
    port.refresh_tree(None).expect("重抓控件树");
}

fn tab(port: &mut LivePort<MainWindow>) {
    port.dispatch_key_press(KeyCode::Tab).expect("注入 Tab");
}

fn shift_tab(port: &mut LivePort<MainWindow>) {
    port.dispatch_key_press(KeyCode::Shift).expect("注入 Shift");
    port.dispatch_key_press(KeyCode::Tab)
        .expect("注入 Shift+Tab");
    port.dispatch_key_release(KeyCode::Shift)
        .expect("释放 Shift");
}

/// F2：搜索框 Tab 与 Shift+Tab 均退出到快捷键层。
#[test]
fn search_tab_and_shift_tab_exit_to_shortcut_layer() {
    let mut port = build_port();
    for shift in [false, true] {
        port.ui().invoke_focus_sidebar_search();
        redraw(&mut port);
        assert!(
            port.ui().get_sidebar_search_focused(),
            "前置：搜索框必须已获焦"
        );
        if shift {
            shift_tab(&mut port);
        } else {
            tab(&mut port);
        }
        assert!(
            !port.ui().get_sidebar_search_focused(),
            "Tab/Shift+Tab 必须退出搜索框（shift={shift}）"
        );
        assert!(
            port.ui().get_shortcut_layer_focused(),
            "退出后焦点必须落快捷键层（shift={shift}）"
        );
    }
}

/// F3：音频设置 Tab 全循环 0..8..0，含并行（6）与延迟字段（7）。
#[test]
fn audio_settings_tab_cycle_includes_parallel_and_latency() {
    let mut port = build_port();
    // 采样率选择器（控件 3）仅在 labels 非空时可见，焦点链才包含它。
    port.ui()
        .set_audio_sample_rate_labels(ModelRc::new(VecModel::from(vec![SharedString::from(
            "48000 Hz",
        )])));
    port.ui().set_audio_settings_open(true);
    port.ui().invoke_focus_audio_settings_dialog();
    redraw(&mut port);
    assert_eq!(port.ui().get_audio_settings_focused_control(), 0);
    for expected in 1..=8 {
        tab(&mut port);
        assert_eq!(
            port.ui().get_audio_settings_focused_control(),
            expected,
            "Tab 必须依次到达控件 {expected}（6=并行，7=输入延迟，8=关闭）"
        );
    }
    tab(&mut port);
    assert_eq!(
        port.ui().get_audio_settings_focused_control(),
        0,
        "链尾 Tab 必须回环到首控件，不得逃逸到主窗口"
    );
    shift_tab(&mut port);
    assert_eq!(
        port.ui().get_audio_settings_focused_control(),
        8,
        "Shift+Tab 必须反向回环到关闭按钮"
    );
}

/// F4：导出分段组为 Tab 站（格式 2 / 声道 6 / 范围 7），方向键切换。
#[test]
fn export_segmented_groups_are_tab_stops_with_arrow_switching() {
    let mut port = build_port();
    let weak = port.ui().as_weak();
    port.ui().on_select_export_channels(move |channels| {
        if let Some(ui) = weak.upgrade() {
            ui.set_export_wav_channels(channels);
        }
    });
    let weak = port.ui().as_weak();
    port.ui().on_select_export_range(move |mode| {
        if let Some(ui) = weak.upgrade() {
            ui.set_export_wav_range_mode(mode);
        }
    });
    port.ui().set_export_wav_cycle_range_available(true);
    port.ui().set_export_wav_open(true);
    port.ui().invoke_focus_export_wav_dialog();
    redraw(&mut port);
    assert_eq!(port.ui().get_export_wav_focused_control(), 0);

    tab(&mut port);
    tab(&mut port);
    assert_eq!(
        port.ui().get_export_wav_focused_control(),
        2,
        "Tab 必须到达格式分段组"
    );
    port.dispatch_key_press(KeyCode::ArrowRight)
        .expect("注入 ArrowRight");
    assert_eq!(
        port.ui().get_export_wav_format().as_str(),
        "bw64",
        "格式组右方向键必须切到下一格式"
    );
    port.dispatch_key_press(KeyCode::ArrowLeft)
        .expect("注入 ArrowLeft");
    assert_eq!(port.ui().get_export_wav_format().as_str(), "wav");

    for expected in 3..=6 {
        tab(&mut port);
        assert_eq!(port.ui().get_export_wav_focused_control(), expected);
    }
    port.dispatch_key_press(KeyCode::ArrowRight)
        .expect("注入 ArrowRight");
    assert_eq!(
        port.ui().get_export_wav_channels().as_str(),
        "1",
        "声道组方向键必须切换单/立体声"
    );

    tab(&mut port);
    assert_eq!(
        port.ui().get_export_wav_focused_control(),
        7,
        "Tab 必须到达范围分段组"
    );
    port.dispatch_key_press(KeyCode::ArrowRight)
        .expect("注入 ArrowRight");
    assert_eq!(
        port.ui().get_export_wav_range_mode().as_str(),
        "cycle",
        "范围组右方向键必须切到循环区间"
    );

    for expected in [8, 9, 10, 11, 12, 13, 16] {
        tab(&mut port);
        assert_eq!(port.ui().get_export_wav_focused_control(), expected);
    }
    tab(&mut port);
    assert_eq!(
        port.ui().get_export_wav_focused_control(),
        0,
        "导出链尾 Tab 必须回环到路径字段"
    );
}
