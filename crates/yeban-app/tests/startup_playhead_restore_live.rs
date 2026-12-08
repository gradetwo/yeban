//! 回归判据（T-FIX-2012370）：启动路径恢复保存的播放头。
//!
//! `run_gui` 建引擎后会 `stop()`，但此前从不按 `transport.playhead_ticks` seek；
//! 重开应用（走启动路径，而不是应用内换工程）于是停在 0。本判据用
//! [`host::restore_startup_playhead`]（生产 `run_gui` 调用的同一函数）驱动
//! **真实**引擎与活窗口，钉死：
//!
//! - `None` / `0` 不动作（旧工程兼容，界面保持 0）；
//! - `Some(4800)` ⇒ 引擎走带与界面播放头都等于保存值。
//!
//! ⚠ 单文件单 `#[test]`：`slint::platform::set_platform` 是线程局部的，
//! 与 `playhead_save_restore_live.rs` / `open_project_ui.rs` 同款纪律。

#![allow(unused)]

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::{LivePort, Permission, Size};

const WINDOW: Size = Size::new(1440, 900);

#[test]
fn startup_path_restores_saved_playhead() {
    let mut project = yeban_model::samples::default_project();
    project.transport.playhead_ticks = Some(4800);

    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口必须装配成功");
    let window = slint::ComponentHandle::clone_strong(live.ui());

    // 与 `run_gui` 同序：建一代引擎 → 显式 Stop（界面初始态 playing=false）。
    let production = Rc::new(RefCell::new(
        host::ProductionLoop::start(&project, 0).expect("引擎重建"),
    ));
    let engine = production.borrow().engine_handle();
    engine.borrow_mut().stop();
    assert_eq!(engine.borrow().transport().position_ticks, 0);
    assert_eq!(window.get_playhead_ticks(), 0);

    // None / 0：不动作，界面不被 seek 拉走。
    assert!(!host::restore_startup_playhead(
        &window,
        &mut engine.borrow_mut(),
        None
    ));
    assert!(!host::restore_startup_playhead(
        &window,
        &mut engine.borrow_mut(),
        Some(0)
    ));
    assert_eq!(window.get_playhead_ticks(), 0);
    assert_eq!(engine.borrow().transport().position_ticks, 0);

    // 保存位 > 0：引擎与界面都恢复到保存值。
    assert!(host::restore_startup_playhead(
        &window,
        &mut engine.borrow_mut(),
        project.transport.playhead_ticks
    ));
    assert_eq!(
        engine.borrow().transport().position_ticks,
        4800,
        "启动恢复后引擎走带必须等于保存值"
    );
    assert_eq!(
        window.get_playhead_ticks(),
        4800,
        "启动恢复后界面播放头必须等于保存值"
    );
}
