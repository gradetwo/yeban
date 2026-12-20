//! T-FIX-2019628 F6：导出对话框「高级」分组折叠 —— 判据与视觉证据。
//!
//! 前提（`T-FIX-2019584` 残留）：`export_wav_dialog.slint` 是 604px 上限的密集面板
//! （T-FIX-2019951：展开态下方整组下移 44px 后 cap 560 -> 604），
//! ADM 数据目录 / 测量行常驻可见，普通导出用不到却占着两条带文字的行。
//!
//! 本单口径：能力不删减、入口常驻 —— 新增 `export-wav-advanced-toggle` 切换条，
//! 默认收起（`advanced-open: false`），收起时 ADM 行让位 20px、测量行让位 24px；
//! 选 BW64 时自动展开（ADM 数据目录是必填项）。
//!
//! 运行：`cargo test -p yeban-app --features ui-test-port --test t2019628_export_dialog_fold`

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::{LivePort, Rect, Rgb8Image, Size};

fn build_port() -> LivePort<MainWindow> {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    let size = Size::new(1920, 1080);
    LivePort::new(size, Permission::ReadOnly, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口")
}

/// 把控件包围盒外扩 `pad` 像素裁一块（越界自动收敛到帧内）。
fn crop_around(image: &Rgb8Image, rect: Rect, pad: i32) -> Rgb8Image {
    let x0 = (rect.x - pad).max(0);
    let y0 = (rect.y - pad).max(0);
    let x1 = (rect.x + rect.width as i32 + pad).min(image.size().width as i32);
    let y1 = (rect.y + rect.height as i32 + pad).min(image.size().height as i32);
    let rect = Rect::new(x0, y0, (x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32);
    let mut out = Rgb8Image::new(Size::new(rect.width, rect.height));
    for y in 0..rect.height {
        for x in 0..rect.width {
            let rgb = image
                .pixel(rect.x as u32 + x, rect.y as u32 + y)
                .expect("源像素在帧内");
            out.set_pixel(x, y, rgb);
        }
    }
    out
}

/// 3× 最近邻放大（核文字是否被裁、控件是否可达）。
fn zoom3x(image: &Rgb8Image) -> Rgb8Image {
    let size = image.size();
    let mut out = Rgb8Image::new(Size::new(size.width * 3, size.height * 3));
    for y in 0..size.height {
        for x in 0..size.width {
            let rgb = image.pixel(x, y).expect("源像素");
            for dy in 0..3 {
                for dx in 0..3 {
                    out.set_pixel(x * 3 + dx, y * 3 + dy, rgb);
                }
            }
        }
    }
    out
}

/// T-FIX-2019951：两态几何不重叠 —— 声道按钮行必须在采样率输入下方留出
/// 声道标签带（标签 16px + 上下间隙），结果行不得压进底部操作栏。
/// 修前展开态：采样率输入底边与声道按钮顶边仅差 8px（标签压进输入框）⇒ 红。
fn assert_export_rows_do_not_overlap(tree: &yeban_ui_test_port::ControlTree, state: &str) {
    let bounds = |id: &str| {
        tree.find_by_id(id)
            .and_then(|node| node.bounds)
            .unwrap_or_else(|| panic!("{state}：{id} 必须有几何"))
    };
    let sample = bounds("export-wav-sample-rate-input");
    let mono = bounds("export-wav-channels-mono");
    let gap = mono.y - (sample.y + sample.height as i32);
    assert!(
        gap >= 40,
        "{state}：声道行与采样率输入之间须留声道标签带（>=40px），实际 {gap}px"
    );
    let result = bounds("export-wav-result");
    let run = bounds("export-wav-run-button");
    assert!(
        result.y + result.height as i32 <= run.y,
        "{state}：结果行底边 {} 不得压进底部操作栏顶边 {}",
        result.y + result.height as i32,
        run.y
    );
}

/// 判据：切换条常驻可见且默认收起；点一下展开，ADM 目录输入与测量行出现。
#[test]
fn advanced_group_is_collapsed_by_default_and_toggles_open() {
    let mut port = build_port();
    let ui = port.ui();
    ui.set_export_wav_open(true);
    let tree = port.refresh_tree(None).expect("抓控件树（收起态）");

    let toggle = tree
        .find_by_id("export-wav-advanced-toggle")
        .expect("高级切换条必须常驻在控件树里（能力/入口不得被隐藏）");
    let toggle_rect = toggle.bounds.expect("切换条必须有几何");
    assert!(
        matches!(toggle.checked, Some(false)),
        "默认必须是收起态（advanced-open: false），实际 {:?}",
        toggle.checked
    );

    assert_export_rows_do_not_overlap(tree, "收起态");

    let adm_collapsed = tree
        .find_by_id("export-wav-adm-dir-input")
        .and_then(|node| node.bounds);
    assert!(
        adm_collapsed.is_none(),
        "收起态下 ADM 数据目录输入不得占位（bounds 应为 None），实际 {adm_collapsed:?}"
    );

    // 点击切换条中心（pointer_down + pointer_up 同点）。
    let center = LogicalPosition::new(
        f32::from(u16::try_from(toggle_rect.x + toggle_rect.width as i32 / 2).expect("x")),
        f32::from(u16::try_from(toggle_rect.y + toggle_rect.height as i32 / 2).expect("y")),
    );
    port.window().pointer_down(center, PointerEventButton::Left);
    port.window().pointer_up(center, PointerEventButton::Left);

    let tree = port.refresh_tree(None).expect("抓控件树（展开态）");
    let toggle = tree
        .find_by_id("export-wav-advanced-toggle")
        .expect("切换条仍在");
    assert!(
        matches!(toggle.checked, Some(true)),
        "点击后应展开（advanced-open: true），实际 {:?}",
        toggle.checked
    );
    let adm_rect = tree
        .find_by_id("export-wav-adm-dir-input")
        .and_then(|node| node.bounds)
        .expect("展开态下 ADM 数据目录输入必须可到达");
    assert!(
        adm_rect.y >= toggle_rect.y,
        "ADM 输入应在切换条下方（y={} vs 切换条 y={}）",
        adm_rect.y,
        toggle_rect.y
    );
    assert_export_rows_do_not_overlap(tree, "展开态");
}

/// 视觉证据：收起 / 展开各一帧全屏 + 面板 1:1 + 切换条 3×。
#[test]
fn screenshot_export_dialog_fold_states() {
    let mut port = build_port();
    let ui = port.ui();
    ui.set_export_wav_open(true);
    let tree = port.refresh_tree(None).expect("抓控件树（收起态）");
    let toggle_rect = tree
        .find_by_id("export-wav-advanced-toggle")
        .and_then(|node| node.bounds)
        .expect("切换条几何");

    let collapsed = port.window().capture().expect("收起态截一帧");
    assert_eq!(collapsed.size(), Size::new(1920, 1080), "全帧 1920x1080");
    let full =
        yeban_ui_test_port::write_artifact("t2019628-export-fold-collapsed-full", &collapsed)
            .expect("写收起态全帧");
    println!("收起态全帧: {}", full.display());
    let crop = crop_around(&collapsed, toggle_rect, 24);
    let one = yeban_ui_test_port::write_artifact("t2019628-export-fold-collapsed-toggle-1x", &crop)
        .expect("写收起态切换条 1:1");
    println!("收起态切换条 1:1: {}", one.display());
    let zoom = zoom3x(&crop);
    let three =
        yeban_ui_test_port::write_artifact("t2019628-export-fold-collapsed-toggle-3x", &zoom)
            .expect("写收起态切换条 3x");
    println!("收起态切换条 3x: {}", three.display());

    // 展开后同位置再截一组，便于逐像素看 ADM 行是否挤掉别的控件。
    let center = LogicalPosition::new(
        f32::from(u16::try_from(toggle_rect.x + toggle_rect.width as i32 / 2).expect("x")),
        f32::from(u16::try_from(toggle_rect.y + toggle_rect.height as i32 / 2).expect("y")),
    );
    port.window().pointer_down(center, PointerEventButton::Left);
    port.window().pointer_up(center, PointerEventButton::Left);
    let expanded = port.window().capture().expect("展开态截一帧");
    let full = yeban_ui_test_port::write_artifact("t2019628-export-fold-expanded-full", &expanded)
        .expect("写展开态全帧");
    println!("展开态全帧: {}", full.display());
    let tree = port.refresh_tree(None).expect("抓控件树（展开态）");
    let adm_rect = tree
        .find_by_id("export-wav-adm-dir-input")
        .and_then(|node| node.bounds)
        .expect("展开态 ADM 输入几何");
    let crop = crop_around(&expanded, adm_rect, 28);
    let one = yeban_ui_test_port::write_artifact("t2019628-export-fold-expanded-adm-1x", &crop)
        .expect("写展开态 ADM 行 1:1");
    println!("展开态 ADM 行 1:1: {}", one.display());
    let zoom = zoom3x(&crop);
    let three = yeban_ui_test_port::write_artifact("t2019628-export-fold-expanded-adm-3x", &zoom)
        .expect("写展开态 ADM 行 3x");
    println!("展开态 ADM 行 3x: {}", three.display());
}

/// #9: At 1511x764 physical / 1007x509 logical (150% DPI), the export dialog's
/// pinned header and bottom action bar must stay strictly inside the panel and
/// viewport in both collapsed and expanded states.
#[test]
fn export_dialog_action_bar_stays_inside_small_window() {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    let size = Size::new(1007, 509);
    let mut port = LivePort::new(size, Permission::ReadOnly, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("small-window LivePort");
    let ui = port.ui();
    ui.set_export_wav_open(true);

    for state in ["collapsed", "expanded"] {
        let tree = port.refresh_tree(None).expect("control tree");
        let panel = tree
            .find_by_id("export-wav-panel")
            .and_then(|n| n.bounds)
            .expect("panel bounds");
        let close = tree
            .find_by_id("export-wav-close-button")
            .and_then(|n| n.bounds)
            .expect("close button bounds");
        let run = tree
            .find_by_id("export-wav-run-button")
            .and_then(|n| n.bounds)
            .expect("run button bounds");
        let toggle = tree
            .find_by_id("export-wav-advanced-toggle")
            .and_then(|n| n.bounds)
            .expect("toggle bounds");

        assert!(
            panel.y >= 0 && panel.y + panel.height as i32 <= 509,
            "{state}: panel {panel:?} must fit within 0..=509"
        );
        assert!(
            close.y >= panel.y && close.y + close.height as i32 <= panel.y + panel.height as i32,
            "{state}: close button {close:?} must fit inside panel {panel:?}"
        );
        assert!(
            run.y >= panel.y && run.y + run.height as i32 <= panel.y + panel.height as i32,
            "{state}: run button {run:?} must fit inside panel {panel:?}"
        );
        assert!(
            run.y + run.height as i32 <= 509,
            "{state}: run button {run:?} must fit inside viewport height 509"
        );
        assert!(
            run.y >= toggle.y + toggle.height as i32,
            "{state}: run button {run:?} must not overlap header toggle {toggle:?}"
        );

        if state == "collapsed" {
            let center = LogicalPosition::new(
                f32::from(u16::try_from(toggle.x + toggle.width as i32 / 2).expect("x")),
                f32::from(u16::try_from(toggle.y + toggle.height as i32 / 2).expect("y")),
            );
            port.window().pointer_down(center, PointerEventButton::Left);
            port.window().pointer_up(center, PointerEventButton::Left);
        }
    }
}
