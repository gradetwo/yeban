//! T-FIX-1914：走带"停止 (回到起始点)"键在播放中必须**停住并回零**。
//!
//! 修前 `transport_bar.slint` 的两条分支（a11y default 与 TouchArea.clicked）
//! 在播放中只调 `toggle-play()`（暂停），录音中只调 `toggle-rec()`，
//! 而标签/tooltip 明写"回到起始点"；宿主 `on_stop` 才是 Stop + SeekTicks(0)。
//!
//! 判据两段：
//! ① 源码守卫：停止键两条分支都走 `root.stop()`，app.slint 有对应转发；
//! ② 活窗口：起播 → 推量子使播放头离开 0 → 真指针点 `transport-stop-button`
//!    ⇒ 引擎读数 Stopped 且 position_ticks == 0，界面时间码回 `001.01.000`。
//!
//! 语言前提：`accessible-label` 与 tooltip 的中文文案在源码中钉住，本判据不翻译。

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle;

use yeban_app::bridge::ViewState;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{PointerButton, Rect, Size, UiTestPort as _};

const BAR: &str = include_str!("../ui/transport_bar.slint");
const APP: &str = include_str!("../ui/app.slint");

/// 控件树里取元素包围盒（与 `tests/console_maximize.rs` 同款）。
fn bounds_of(port: &mut LivePort<MainWindow>, id: &str) -> Rect {
    let tree = port.refresh_tree(None).expect("必须能重抓控件树");
    tree.find_by_id(id)
        .unwrap_or_else(|| panic!("运行时控件树里找不到 `{id}`"))
        .bounds
        .unwrap_or_else(|| panic!("`{id}` 必须有几何包围盒"))
}

#[test]
fn stop_button_wiring_uses_the_host_stop_callback() {
    assert!(
        BAR.contains("callback stop();"),
        "TransportHeaderBar 必须声明 stop 回调"
    );
    let stop_start = BAR.find("btn_stop := Rectangle {").expect("停止键元素");
    let stop_end = BAR[stop_start..]
        .find("\n                    }")
        .map(|i| stop_start + i)
        .expect("停止键元素闭合");
    let block = &BAR[stop_start..stop_end];
    assert!(
        block.contains("root.stop();"),
        "停止键 a11y/点击必须走 root.stop(): {block}"
    );
    let calls = block.matches("root.stop();").count();
    assert!(
        calls >= 2,
        "a11y 与鼠标点击两条分支都必须走 root.stop()，实得 {calls} 处"
    );
    assert!(
        !block.contains("root.toggle-play();") && !block.contains("root.toggle-rec();"),
        "停止键不许再只暂停 / 只停录音: {block}"
    );
    assert!(
        APP.contains("stop() => { root.stop(); }"),
        "app.slint 必须把 TransportHeaderBar.stop 转发到 MainWindow.stop"
    );
}

#[test]
fn playing_then_stop_button_rewinds_to_001_01_000() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    engine
        .borrow_mut()
        .reload(&project, 0)
        .expect("引擎必须能建起来");
    engine.borrow_mut().play();

    let mut port = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        let ui = host::build_main_window(&view, &scene).expect("主窗口");
        host::wire_transport(&ui, Rc::clone(&engine), None, None);
        Ok(ui)
    })
    .expect("Tier-1 活窗口");

    // 推量子让播放头真正离开 0（否则"回零"无从证明）。
    {
        let mut block = vec![0.0f32; DEFAULT_BLOCK_FRAMES * 2];
        let mut engine = engine.borrow_mut();
        let runtime = engine
            .runtime_for_criteria()
            .expect("控制驱动档：运行时归宿主所有");
        for _ in 0..64 {
            runtime.process_quantum(&mut block, 2);
        }
    }
    let before = engine.borrow().transport();
    assert!(
        before.position_ticks > 0,
        "前置：推量子后播放头必须离开 0，实得 {}",
        before.position_ticks
    );
    let ui = port.ui().clone_strong();
    // 宿主心跳的走带投影（与生产 60Hz 同一落点）把引擎位置写进界面时间码。
    host::apply_transport(&ui, before);
    assert_ne!(
        ui.get_timecode().as_str(),
        "001.01.000",
        "前置：界面时间码必须已不在起点"
    );

    // 真指针点停止键（down + up），走的是控件树命中测试。
    let bounds = bounds_of(&mut port, "transport-stop-button");
    port.dispatch_pointer_down(
        "transport-stop-button",
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
        PointerButton::Left,
    )
    .expect("点下必须送达");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("松开必须送达");

    let after = engine.borrow().transport();
    assert_eq!(
        after.position_ticks, 0,
        "播放中点停止必须回起点（Stop + SeekTicks(0)），实得 {}",
        after.position_ticks
    );
    assert_eq!(
        ui.get_timecode().as_str(),
        "001.01.000",
        "停止后界面时间码必须是 001.01.000"
    );
}
