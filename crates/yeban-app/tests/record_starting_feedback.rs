//! T-FIX-2016001 回归：点击录音后必须同步进入“正在启动录音…”中间态，
//! 不能等设备打开（实测 255.9 ms）后才出现录音态；中间态期间重复点击无效。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, UiRecordOutcome};
use yeban_app::record_device::SilenceFactory;
use yeban_app::record_wav::RecordPlan;
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

#[test]
fn record_click_sets_starting_state_synchronously() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let ui = port.ui();
    let shared = yeban_app::undo::SharedProject::new(project);
    let plan = RecordPlan {
        path: std::env::temp_dir().join("yeban-t2016001-record-starting.wav"),
        ..RecordPlan::production()
    };
    let _recorder = host::wire_record(
        ui,
        Some(shared),
        None,
        plan,
        Rc::new(SilenceFactory),
        Rc::new(UiRecordOutcome),
    );

    let started = Instant::now();
    ui.invoke_toggle_record();
    let elapsed = started.elapsed();
    println!("record-starting 置位耗时: {elapsed:?}");
    assert!(
        ui.get_record_starting(),
        "点击后必须同步进入正在启动录音中间态"
    );
    assert!(!ui.get_is_recording(), "设备打开前不得谎报录音中");
    assert_eq!(ui.get_module_status_text().as_str(), "正在启动录音…");
    assert!(
        elapsed < Duration::from_millis(200),
        "启动反馈必须在 200 ms 内落地，实测 {elapsed:?}"
    );

    // 中间态期间重复点击无效：仍是同一个 starting，不叠加第二次起录。
    ui.invoke_toggle_record();
    assert!(ui.get_record_starting());

    // 下一帧真正起录后中间态必须清除（成功切录音中，或失败响亮报错）。
    yeban_app::ui_scheduler::pump();
    assert!(
        !ui.get_record_starting(),
        "起录落定后中间态必须清除，不能卡在正在启动"
    );
}
