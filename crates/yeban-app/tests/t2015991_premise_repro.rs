//! T-FIX-2015991 前提复现：已下载 demo 点“打开”无加载态、缺音源取消后回默认工程。
//!
//! 活尖端 455175ea（任务正文基线 62eee84f5 已漂移；打开/取消路径 62eee84→455175ea 零改动，
//! 见 PREMISE.md §1.5 / §2.5）。无头 Tier-1 软件光栅化 + 真实 MainWindow；
//! 本环境无 GUI 显示，判据均在属性 / 控件树上。
//!
//! 运行（大服务器）：
//! `cargo test -p yeban-app --features ui-test-port --test t2015991_premise_repro`

use slint::{ModelRc, VecModel};
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::startup_chooser::{ChooserRowKind, DemoDownloadState, DemoOpenGate, demo_open_gate};
use yeban_app::ui::{MainWindow, StartupChooserDetailRow, StartupChooserRow};
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::{LivePort, Rect, Rgb8Image, Size};

/// 演示分类（host.rs:18492 `STARTUP_CATEGORY_DEMOS`）。
const STARTUP_CATEGORY_DEMOS: i32 = 2;

/// 一行“已下载” demo（Slint 侧编码：download-state=4，见 `DemoDownloadState::code`）。
fn downloaded_demo_row() -> StartupChooserRow {
    StartupChooserRow {
        kind: ChooserRowKind::Entry.code(),
        label: "演示工程".into(),
        detail: "演示".into(),
        genre: "演示".into(),
        bpm_label: "120 BPM".into(),
        size_label: "1.9 GiB".into(),
        details: String::new().into(),
        detail_rows: ModelRc::new(VecModel::from(vec![StartupChooserDetailRow {
            label: "音源".into(),
            value: "VSCO 2 CE".into(),
        }])),
        details_height: 0.0,
        details_height_compact: 0.0,
        details_enabled: false,
        entry_index: 0,
        enabled: true,
        has_cover: false,
        cover: slint::Image::default(),
        cover_tint: slint::Color::from_rgb_u8(106, 143, 184),
        cover_initial: "演".into(),
        cover_error: String::new().into(),
        backup_available: false,
        download_state: DemoDownloadState::Downloaded.code(),
        download_progress: "已下载".into(),
    }
}

fn build_port() -> LivePort<MainWindow> {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    let size = Size::new(1920, 1080);
    let port = LivePort::new(size, Permission::ReadOnly, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    // 接线 sound-library 对话框回调（含 smart-download 取消，host.rs
    // wire_sound_library_dialog_*）：build_main_window 本身不接线，不接则
    // invoke_smart_download_cancel() 触发未接线回调、无操作，(b) 测无法变绿。
    // 接线本身只挂回调，不触文件系统/不扫音源（扫描只在开对话框时发生）。
    host::wire_sound_library_dialog_with(port.ui(), None);
    port
}

/// 门控钉住上报路径：已下载 + 本地文件在 → 直接打开，不弹下载确认。
#[test]
fn demo_open_gate_downloaded_file_present_opens_directly() {
    assert!(matches!(
        demo_open_gate(Some(&DemoDownloadState::Downloaded), true),
        DemoOpenGate::Open
    ));
    assert!(matches!(
        demo_open_gate(Some(&DemoDownloadState::NotDownloaded), false),
        DemoOpenGate::ConfirmDownload
    ));
    assert!(matches!(demo_open_gate(None, true), DemoOpenGate::Open));
    assert!(matches!(
        demo_open_gate(Some(&DemoDownloadState::Downloaded), false),
        DemoOpenGate::ConfirmDownload
    ));
}

/// (a) 加载标志机制：打开进行中 `startup-open-loading` 为真，且底部进度条节点出现、
/// 其 `accessible-value` 为当前状态文案。钉住现有机制（通过），动作点忙碌态见下一红测。
#[test]
fn demo_open_loading_flag_and_progress_bar_are_wired() {
    let mut port = build_port();
    let ui = port.ui();
    ui.set_startup_chooser_open(true);
    ui.set_startup_category(STARTUP_CATEGORY_DEMOS);
    ui.set_startup_rows(ModelRc::new(VecModel::from(vec![downloaded_demo_row()])));
    ui.set_startup_selected_entry(0);
    // 模拟 begin_startup_open 在点击处理函数内同步做的事。
    ui.set_startup_open_loading(true);
    ui.set_startup_open_status("正在读取工程文件… 0%".into());
    assert!(
        ui.get_startup_open_loading(),
        "打开进行中 startup-open-loading 必须为真"
    );
    let tree = port.refresh_tree(None).expect("重抓控件树");
    let bar = tree
        .find_by_id("startup-open-progress-bar")
        .expect("加载进行中进度条节点必须在控件树里");
    assert_eq!(
        bar.value.as_deref(),
        Some("正在读取工程文件… 0%"),
        "进度条 accessible-value 必须是当前状态文案"
    );
}

/// (a) 红测：打开进行中，动作点（右下“打开”按钮）必须显示忙碌态。
/// 当前实现按钮文案恒为“打开”，与 open-loading 无关 —— 本断言现在失败；
/// 修复（按钮文案跟随 open-loading，如“正在打开…”）后通过。
/// 注意：测试环境语言为 en-US，@tr 渲染英文，故断言中英双语兼容。
#[test]
fn demo_open_confirm_button_shows_busy_state_while_loading() {
    let mut port = build_port();
    let ui = port.ui();
    ui.set_startup_chooser_open(true);
    ui.set_startup_category(STARTUP_CATEGORY_DEMOS);
    ui.set_startup_rows(ModelRc::new(VecModel::from(vec![downloaded_demo_row()])));
    ui.set_startup_selected_entry(0);
    ui.set_startup_open_loading(true);
    ui.set_startup_open_status("正在读取工程文件… 0%".into());
    let tree = port.refresh_tree(None).expect("重抓控件树");
    let button = tree
        .find_by_id("startup-confirm-button")
        .expect("确认按钮节点必须在控件树里");
    assert!(
        button.label.contains("正在打开") || button.label.contains("Opening"),
        "打开进行中确认按钮须显示忙碌态（文案含“正在打开”/“Opening”），当前文案：{}",
        button.label
    );
}

/// (b) 红测：缺音源弹窗取消后必须回到选择器（demo 仍选中），而不是留在默认工程。
/// 复现序列：失败打开遗留弹窗（startup-open-notice 非空，由失败处写）+ 选择器已关 → 点取消。
/// 当前实现取消处理器只关自身对话框，从不重开选择器 —— 本断言现在失败；
/// 修复（取消后重开选择器 + 明确“未打开”）后通过。
#[test]
fn smart_download_cancel_returns_to_chooser_with_not_opened() {
    let port = build_port();
    let ui = port.ui();
    ui.set_startup_chooser_open(true);
    ui.set_startup_category(STARTUP_CATEGORY_DEMOS);
    ui.set_startup_rows(ModelRc::new(VecModel::from(vec![downloaded_demo_row()])));
    ui.set_startup_selected_entry(0);
    // 模拟失败处行为：失败打开遗留缺音源弹窗，选择器已被 fail 闭包关闭。
    ui.set_startup_chooser_open(false);
    ui.set_startup_open_notice("未打开：本次打开失败（缺失音源下载已取消）".into());
    ui.set_smart_download_open(true);
    ui.invoke_smart_download_cancel();
    assert!(
        ui.get_startup_chooser_open(),
        "缺音源弹窗取消后选择器必须重开（留在 demo 卡片），当前仍关闭"
    );
    assert!(
        ui.get_startup_open_notice().contains("未打开"),
        "重开的选择器必须明确“未打开”，当前提示：{}",
        ui.get_startup_open_notice()
    );
    assert_eq!(
        ui.get_startup_selected_entry(),
        0,
        "重开的选择器必须仍选中该 demo"
    );
}

/// (b) 守卫测：notice 为空（成功打开后或会话中途的缺音源弹窗）时取消不得重开选择器。
#[test]
fn smart_download_cancel_without_failed_open_notice_keeps_chooser_closed() {
    let port = build_port();
    let ui = port.ui();
    ui.set_startup_chooser_open(false);
    ui.set_smart_download_open(true);
    assert!(
        ui.get_startup_open_notice().is_empty(),
        "初始 notice 必须为空"
    );
    ui.invoke_smart_download_cancel();
    assert!(
        !ui.get_startup_chooser_open(),
        "无失败遗留时取消不得重开选择器"
    );
}

/// 按控件树几何裁一幅 1:1 图 + 对主矩形做 3x 最近邻放大。
/// 几何取自 `refresh_tree` 的节点 `bounds`（窗口坐标），不再假设对话框贴底。
/// 落盘 `<worktree>/target/ui-test-port/<name>-{1x,3x}.png`。
fn write_rect_1x_3x(image: &Rgb8Image, name: &str, region: Rect, focus: Rect) {
    let (w, h) = (image.size().width, image.size().height);
    let x0 = region.x.max(0) as u32;
    let y0 = region.y.max(0) as u32;
    let x1 = (region.x + region.width as i32).min(w as i32).max(0) as u32;
    let y1 = (region.y + region.height as i32).min(h as i32).max(0) as u32;
    let (rw, rh) = (x1 - x0, y1 - y0);
    let mut one = Rgb8Image::new(Size::new(rw, rh));
    for y in 0..rh {
        for x in 0..rw {
            if let Some(rgb) = image.pixel(x0 + x, y0 + y) {
                one.set_pixel(x, y, rgb);
            }
        }
    }
    let one_path =
        yeban_ui_test_port::write_artifact(&format!("{name}-1x"), &one).expect("写 1:1 裁图");
    println!("1:1 裁图: {}", one_path.display());
    let mut zoom = Rgb8Image::new(Size::new(focus.width * 3, focus.height * 3));
    for y in 0..focus.height {
        for x in 0..focus.width {
            if let Some(rgb) = image.pixel(focus.x.max(0) as u32 + x, focus.y.max(0) as u32 + y) {
                for dy in 0..3u32 {
                    for dx in 0..3u32 {
                        zoom.set_pixel(x * 3 + dx, y * 3 + dy, rgb);
                    }
                }
            }
        }
    }
    let three_path =
        yeban_ui_test_port::write_artifact(&format!("{name}-3x"), &zoom).expect("写 3x 裁图");
    println!("3x 裁图: {}", three_path.display());
}

/// 两矩形并集 + 边距（夹在帧内）。
fn union_padded(a: Rect, b: Rect, pad: i32) -> Rect {
    let x0 = a.x.min(b.x) - pad;
    let y0 = a.y.min(b.y) - pad;
    let x1 = (a.x + a.width as i32).max(b.x + b.width as i32) + pad;
    let y1 = (a.y + a.height as i32).max(b.y + b.height as i32) + pad;
    Rect::new(
        x0.max(0),
        y0.max(0),
        (x1 - x0.max(0)) as u32,
        (y1 - y0.max(0)) as u32,
    )
}

/// s4 视觉证据 (a)：打开进行中——底部进度条 + 确认按钮忙碌态（1:1 与 3x）。
/// 注意：测试环境语言为 en-US，按钮渲染 “Opening…”；zh-CN 下为“正在打开…”（同 @tr）。
#[test]
fn screenshot_demo_open_loading_state() {
    let mut port = build_port();
    let ui = port.ui();
    ui.set_startup_chooser_open(true);
    ui.set_startup_category(STARTUP_CATEGORY_DEMOS);
    ui.set_startup_rows(ModelRc::new(VecModel::from(vec![downloaded_demo_row()])));
    ui.set_startup_selected_entry(0);
    ui.set_startup_open_loading(true);
    ui.set_startup_open_status("正在读取工程文件… 0%".into());
    let tree = port.refresh_tree(None).expect("重抓控件树");
    let button = tree
        .find_by_id("startup-confirm-button")
        .expect("确认按钮节点必须在控件树里");
    let button_rect = button.bounds.expect("确认按钮必须有几何");
    let bar = tree
        .find_by_id("startup-open-progress-bar")
        .expect("进度条节点必须在控件树里");
    let bar_rect = bar.bounds.expect("进度条必须有几何");
    let image = port
        .window()
        .capture()
        .expect("打开进行中主窗口必须能截一帧");
    assert_eq!(
        image.size(),
        Size::new(1920, 1080),
        "截图尺寸必须是 1920x1080"
    );
    let full =
        yeban_ui_test_port::write_artifact("t2015991-demo-open-loading-full-1920x1080", &image)
            .expect("写打开进行中全帧");
    println!("打开进行中全帧: {}", full.display());
    // 1:1 取进度条 + 确认按钮并集，3x 放大确认按钮。
    write_rect_1x_3x(
        &image,
        "t2015991-demo-open-loading",
        union_padded(bar_rect, button_rect, 12),
        button_rect,
    );
}

/// s4 视觉证据 (b)：缺音源弹窗取消后——选择器底部“未打开”提示（1:1 与 3x）。
/// notice 直接置中文串，模拟 zh-CN 失败处所写文本。
#[test]
fn screenshot_startup_open_notice_after_cancel() {
    let mut port = build_port();
    let ui = port.ui();
    ui.set_startup_chooser_open(true);
    ui.set_startup_category(STARTUP_CATEGORY_DEMOS);
    ui.set_startup_rows(ModelRc::new(VecModel::from(vec![downloaded_demo_row()])));
    ui.set_startup_selected_entry(0);
    ui.set_startup_chooser_open(false);
    ui.set_startup_open_notice("未打开：本次打开失败（缺失音源下载已取消）".into());
    ui.set_smart_download_open(true);
    ui.invoke_smart_download_cancel();
    assert!(ui.get_startup_chooser_open(), "截图前选择器必须已重开");
    let tree = port.refresh_tree(None).expect("重抓控件树");
    let notice = tree
        .find_by_id("startup-open-notice")
        .expect("未打开提示节点必须在控件树里");
    let notice_rect = notice.bounds.expect("未打开提示必须有几何");
    let button = tree
        .find_by_id("startup-confirm-button")
        .expect("确认按钮节点必须在控件树里");
    let button_rect = button.bounds.expect("确认按钮必须有几何");
    let image = port.window().capture().expect("取消后选择器必须能截一帧");
    assert_eq!(
        image.size(),
        Size::new(1920, 1080),
        "截图尺寸必须是 1920x1080"
    );
    let full =
        yeban_ui_test_port::write_artifact("t2015991-startup-open-notice-full-1920x1080", &image)
            .expect("写取消后全帧");
    println!("取消后全帧: {}", full.display());
    // 1:1 取提示 + 确认按钮并集，3x 放大提示文本。
    write_rect_1x_3x(
        &image,
        "t2015991-startup-open-notice",
        union_padded(notice_rect, button_rect, 12),
        notice_rect,
    );
}
