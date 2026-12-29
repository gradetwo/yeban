//! T-FIX-2020296: MASTER 2-BUS "Analytic Scope" must not be a dead static label.
//! It opens a real master-output analysis panel backed by the engine metering
//! channel, updates live values, and shows explicit no-signal/stale states.

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort};

fn setup(width: u32, height: u32) -> LivePort<MainWindow> {
    let project = yeban_model::samples::demo_project();
    let view = ViewState::from_project(&project).expect("demo_project projection");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(
        Size::new(width, height),
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 platform + main window");
    port.ui().invoke_apply_dock_tab("mixer".into());
    port.ui().set_console_maximized(true);
    port.window().request_redraw();
    port
}

fn click_id(port: &mut LivePort<MainWindow>, id: &str) {
    let tree = port.refresh_tree(None).expect("control tree");
    let node = tree
        .iter()
        .find(|node| node.id == id)
        .unwrap_or_else(|| panic!("{id} missing in control tree"));
    let bounds = node.bounds.unwrap_or_else(|| panic!("{id} missing bounds"));
    let x = f64::from(bounds.x) + f64::from(bounds.width) / 2.0;
    let y = f64::from(bounds.y) + f64::from(bounds.height) / 2.0;
    port.dispatch_pointer_down(
        id,
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
        PointerButton::Left,
    )
    .unwrap_or_else(|e| panic!("pointer down on {id}: {e:?}"));
    port.window().pointer_up(
        slint::LogicalPosition::new(x as f32, y as f32),
        slint::platform::PointerEventButton::Left,
    );
    port.window().request_redraw();
}

fn text_value(tree: &yeban_ui_test_port::tree::ControlTree, id: &str) -> String {
    let node = tree.iter().find(|node| node.id == id).unwrap_or_else(|| {
        let ids: Vec<&str> = tree
            .iter()
            .map(|n| n.id.as_str())
            .filter(|s| s.contains("scope"))
            .collect();
        panic!("{id} missing; scope ids={ids:?}");
    });
    node.value.clone().unwrap_or_default()
}

#[test]
fn analytic_scope_opens_real_master_analysis_panel_and_updates() {
    let mut port = setup(1600, 1000);
    let tree = port.refresh_tree(None).expect("control tree");
    assert!(
        tree.iter().all(|n| n.id != "mixer-analytic-scope-panel"),
        "panel must start closed"
    );
    let button = tree
        .iter()
        .find(|n| n.id == "mixer-analytic-scope-button")
        .expect("Analytic Scope button must exist in maximized mixer");
    assert_eq!(button.role.as_str(), "button");
    assert!(
        button.label.contains("打开主输出实时分析面板")
            || button
                .label
                .contains("Open master output live analysis panel"),
        "button label={:?}",
        button.label
    );
    assert!(button.checked == Some(false), "button must start unchecked");

    let png_closed = port.capture_png().expect("closed screenshot");
    click_id(&mut port, "mixer-analytic-scope-button");
    let png_open = port.capture_png().expect("open screenshot");
    assert_ne!(
        png_closed, png_open,
        "clicking Analytic Scope must visibly change UI"
    );

    let tree = port.refresh_tree(None).expect("control tree with panel");
    let panel = tree
        .iter()
        .find(|n| n.id == "mixer-analytic-scope-panel")
        .expect("panel must open");
    let panel_bounds = panel.bounds.expect("panel bounds");
    assert!(panel_bounds.width > 0 && panel_bounds.height > 0);
    assert_eq!(
        tree.iter()
            .find(|n| n.id == "mixer-analytic-scope-button")
            .and_then(|n| n.checked),
        Some(true),
        "button must report checked while panel is open"
    );

    // Initial idle: explicit no-signal state, never a blank/fake panel.
    let status = text_value(tree, "mixer-analytic-scope-status");
    assert!(
        (status.contains("无信号") || status.contains("No signal")),
        "idle status={status:?}"
    );
    assert_eq!(text_value(tree, "mixer-analytic-scope-peak"), "-120.0 dBFS");

    // Feed the same live values the engine metering channel publishes.
    {
        let ui = port.ui();
        ui.set_master_meter_peak("-6.0".into());
        ui.set_master_meter_rms("-12.3".into());
        ui.set_master_meter_lufs("-14.2".into());
        ui.set_lufs_integrated("-15.1 LUFS".into());
        ui.set_lufs_short("-13.8 LUFS".into());
        ui.set_lufs_peak("-5.8 dBTP".into());
        ui.set_master_meter_l(0.55);
        ui.set_master_meter_r(0.45);
        ui.set_master_meter_level(0.42);
        ui.set_meter_stale(false);
    }
    port.window().request_redraw();
    let tree = port
        .refresh_tree(None)
        .expect("control tree with live signal");
    let status = text_value(tree, "mixer-analytic-scope-status");
    assert!(
        (status.contains("实时分析中") || status.contains("Analyzing live")),
        "live status={status:?}"
    );
    assert_eq!(text_value(tree, "mixer-analytic-scope-peak"), "-6.0 dBFS");
    assert_eq!(text_value(tree, "mixer-analytic-scope-rms"), "-12.3 dBFS");
    assert_eq!(text_value(tree, "mixer-analytic-scope-lufs"), "-14.2 LUFS");
    assert_eq!(
        text_value(tree, "mixer-analytic-scope-integrated"),
        "-15.1 LUFS"
    );
    assert_eq!(text_value(tree, "mixer-analytic-scope-short"), "-13.8 LUFS");
    assert_eq!(
        text_value(tree, "mixer-analytic-scope-truepeak"),
        "-5.8 dBTP"
    );
    assert_eq!(text_value(tree, "mixer-analytic-scope-lr"), "55% / 45%");

    for id in [
        "mixer-analytic-scope-status",
        "mixer-analytic-scope-peak",
        "mixer-analytic-scope-rms",
        "mixer-analytic-scope-lufs",
        "mixer-analytic-scope-integrated",
        "mixer-analytic-scope-short",
        "mixer-analytic-scope-truepeak",
        "mixer-analytic-scope-lr",
    ] {
        let b = tree
            .iter()
            .find(|n| n.id == id)
            .and_then(|n| n.bounds)
            .unwrap_or_else(|| panic!("{id} bounds missing"));
        assert!(
            i64::from(b.x) >= i64::from(panel_bounds.x)
                && i64::from(b.y) >= i64::from(panel_bounds.y)
                && i64::from(b.x) + i64::from(b.width)
                    <= i64::from(panel_bounds.x) + i64::from(panel_bounds.width)
                && i64::from(b.y) + i64::from(b.height)
                    <= i64::from(panel_bounds.y) + i64::from(panel_bounds.height),
            "{id} clipped: {b:?} outside {panel_bounds:?}"
        );
    }

    let png = port.capture_png().expect("open panel screenshot");
    std::fs::write(
        std::env::temp_dir().join(format!(
            "yeban_t20261229_analytic_scope_{}.png",
            std::process::id()
        )),
        png,
    )
    .expect("write screenshot");

    // Stale channel has its own visible reason.
    port.ui().set_meter_stale(true);
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("stale tree");
    let stale_status = text_value(tree, "mixer-analytic-scope-status");
    assert!(
        (stale_status.contains("无信号") || stale_status.contains("No signal")),
        "stale status={stale_status:?}"
    );
    assert!(
        (stale_status.contains("暂不可用") || stale_status.contains("unavailable")),
        "stale status={stale_status:?}"
    );

    // Back to silence (non-stale): explicit waiting state.
    port.ui().set_meter_stale(false);
    port.ui().set_master_meter_level(0.0);
    port.ui().set_master_meter_peak("-120.0".into());
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("silent tree");
    let silent_status = text_value(tree, "mixer-analytic-scope-status");
    assert!(
        (silent_status.contains("等待主输出音频")
            || silent_status.contains("waiting for master audio")),
        "silent status={silent_status:?}"
    );

    click_id(&mut port, "mixer-analytic-scope-close");
    let tree = port.refresh_tree(None).expect("closed tree");
    assert!(
        tree.iter().all(|n| n.id != "mixer-analytic-scope-panel"),
        "close button must dismiss panel"
    );
    assert_eq!(
        tree.iter()
            .find(|n| n.id == "mixer-analytic-scope-button")
            .and_then(|n| n.checked),
        Some(false),
        "button must report unchecked after close"
    );
}

#[test]
fn analytic_scope_panel_fits_at_minimum_window_150_percent() {
    let mut port = setup(1200, 700);
    click_id(&mut port, "mixer-analytic-scope-button");
    let tree = port.refresh_tree(None).expect("control tree at min window");
    let panel_bounds = tree
        .iter()
        .find(|n| n.id == "mixer-analytic-scope-panel")
        .and_then(|n| n.bounds)
        .expect("panel bounds at 1200x700");
    assert!(
        panel_bounds.x >= 0
            && panel_bounds.y >= 0
            && i64::from(panel_bounds.x) + i64::from(panel_bounds.width) <= 1200
            && i64::from(panel_bounds.y) + i64::from(panel_bounds.height) <= 700,
        "panel outside 1200x700: {panel_bounds:?}"
    );
    for id in [
        "mixer-analytic-scope-status",
        "mixer-analytic-scope-peak",
        "mixer-analytic-scope-rms",
        "mixer-analytic-scope-lufs",
        "mixer-analytic-scope-integrated",
        "mixer-analytic-scope-short",
        "mixer-analytic-scope-truepeak",
        "mixer-analytic-scope-lr",
        "mixer-analytic-scope-close",
    ] {
        let b = tree
            .iter()
            .find(|n| n.id == id)
            .and_then(|n| n.bounds)
            .unwrap_or_else(|| panic!("{id} bounds missing at 1200x700"));
        assert!(
            i64::from(b.x) >= i64::from(panel_bounds.x)
                && i64::from(b.y) >= i64::from(panel_bounds.y)
                && i64::from(b.x) + i64::from(b.width)
                    <= i64::from(panel_bounds.x) + i64::from(panel_bounds.width)
                && i64::from(b.y) + i64::from(b.height)
                    <= i64::from(panel_bounds.y) + i64::from(panel_bounds.height),
            "{id} clipped at 1200x700: {b:?} outside {panel_bounds:?}"
        );
    }
    let png = port.capture_png().expect("150% screenshot");
    std::fs::write(
        std::env::temp_dir().join(format!(
            "yeban_t20261229_analytic_scope_1200x700_{}.png",
            std::process::id()
        )),
        png,
    )
    .expect("write 150% screenshot");
}
