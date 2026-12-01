//! T-FIX-2003138 红→绿判据：首次打开输出设备失败后，端点看护仍须拿得到
//! “尝试过的配置”，并在下一跳真的发起一次重开（失败则进入退避），而不是
//! 因为 `last_device_config` 仍是 `None` 就永久跳过。
//!
//! 这里刻意用“不存在的点名输出设备”制造一次真实、可重复的开设备失败：
//! - 修前：`open_device` 的 `?` 在记录成功配置前返回，`watch_device` 看到
//!   `last_device_config == None` 直接 return，失败计数保持 0；
//! - 修后：`open_device` 先记录 `last_device_attempt`，`watch_device` 在没有
//!   设备腿且从未成功开过时重开一次，失败计数变 1 且 `next_attempt` 有值。

use std::time::Instant;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::host::ProductionLoop;
use yeban_app::scene::DemoScene;
use yeban_engine::device::EngineConfig;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

#[test]
fn first_open_failure_still_lets_device_watch_retry() {
    let project = yeban_model::samples::filled_project();
    let mut production = ProductionLoop::start(&project, 0).expect("控制驱动引擎应能启动");

    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1024, 768), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("测试必须能装配 MainWindow");

    // 点名一个不存在的设备：`open_device_on` 会明确返回 NamedOutputDeviceUnavailable，
    // 不依赖本机是否有声卡，也不会静默回退到默认设备。
    production.set_audio_output_device(Some("__tfix2003138_missing_output__".to_owned()));
    let opening = production.open_device(EngineConfig::default());
    assert!(
        opening.is_err(),
        "不存在的点名设备必须让 open_device 返回 Err"
    );
    assert_eq!(
        production.device_watch_state().0,
        0,
        "开设备失败本身不应被计成看护失败"
    );

    production.watch_device(port.ui(), Instant::now());
    let (failures, next_attempt) = production.device_watch_state();
    assert_eq!(
        failures, 1,
        "首次失败后看护必须真的尝试重开一次（修前会因 last_device_config=None 直接跳过，保持 0）"
    );
    assert!(
        next_attempt.is_some(),
        "重开失败后必须写入退避截止时间，避免下一跳打满设备枚举"
    );
}
