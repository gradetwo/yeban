//! [T-FIX-1129] 窗口几何按工作区钳位并**写回修正值**的判据。
//!
//! 与 `window_layout_state.rs` 的分工：那边守面板属性与设置文件的往返；
//! 这里只守"恢复/保存两条路都不许把越界几何原样留下"。用真实主屏工作区
//! （Windows 实机/CI 都可读）+ 临时设置文件，避免碰用户自己的 settings.json。

#![cfg(windows)]

use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::settings::{self, WindowGeometry, WindowLayout};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

fn build_rig(view: &ViewState) -> LivePort<yeban_app::ui::MainWindow> {
    let scene = DemoScene::from_view(view);
    LivePort::new(Size::new(1280, 800), Permission::Interactive, None, || {
        host::build_main_window(view, &scene)
    })
    .expect("LivePort 必须成功装配 MainWindow")
}

/// 判据：恢复一份比工作区高的几何 ⇒ 窗口内尺寸被夹到可用内容区；
/// 钳位值立即写回设置文件；保存路径再把一份越界快照落盘时同样写回夹后值。
#[test]
fn oversized_restore_and_save_write_back_the_clamped_geometry() {
    let area = yeban_app::work_area::client_area_physical().expect("Windows 必须读得到主屏工作区");
    assert!(area.width > 0 && area.height > 0, "工作区不能是零面积");

    let dir = std::env::temp_dir().join(format!("yeban-t1129-window-clamp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let path = dir.join("settings.json");
    // SAFETY: 本测试二进制只有这一条测试，且设置路径每次读写现取；结束时摘除。
    unsafe {
        std::env::set_var(settings::SETTINGS_PATH_ENV, &path);
    }

    // 故意给一份比工作区宽/高、且原点为负的旧几何（模拟 1920×1080
    // 屏幕留下的 1901×1050 在另一块屏/另一 DPI 上恢复）。
    let oversized = WindowGeometry {
        x: -100,
        y: -100,
        width: area.width + 200,
        height: area.height + 50,
        maximized: false,
    };
    let layout = WindowLayout {
        window: Some(oversized),
        ..WindowLayout::default()
    };

    let view = ViewState::demo();
    let port = build_rig(&view);
    let ui = port.ui();
    host::apply_window_layout(ui, &layout);

    let stored = settings::load()
        .layout
        .expect("apply 钳位后必须写回一份布局")
        .window
        .expect("写回的布局必须带窗口几何");
    assert_eq!(stored.width, area.width, "恢复路径须写回夹后的宽");
    assert_eq!(stored.height, area.height, "恢复路径须写回夹后的高");
    assert_eq!((stored.x, stored.y), (0, 0), "负原点须推回工作区原点");
    assert!(stored.height < oversized.height, "写回值不能仍是越界高");

    let snapshot = host::snapshot_window_layout(ui)
        .window
        .expect("快照必须带窗口几何");
    assert!(
        snapshot.width <= area.width && snapshot.height <= area.height,
        "活窗口内尺寸 {}×{} 超出可用内容区 {}×{}",
        snapshot.width,
        snapshot.height,
        area.width,
        area.height
    );
    assert_eq!(snapshot.height, area.height, "活窗口须真的收到夹后高");

    // 保存路径：绕过 apply 直接把窗口内尺寸撑大，再走退出保存，
    // 设置文件里仍必须是夹后值（而不是原始越界值）。
    ui.window()
        .set_size(slint::PhysicalSize::new(area.width, area.height + 50));
    host::save_window_layout(ui);
    let saved = settings::load()
        .layout
        .expect("保存后必须留下布局")
        .window
        .expect("保存的布局必须带窗口几何");
    assert_eq!(saved.width, area.width, "保存路径须写回夹后的宽");
    assert_eq!(saved.height, area.height, "保存路径须写回夹后的高");
    assert!(saved.height < area.height + 50, "保存值不能仍是越界高");

    // SAFETY: 与上面的 set_var 配对摘除，理由同上。
    unsafe {
        std::env::remove_var(settings::SETTINGS_PATH_ENV);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
