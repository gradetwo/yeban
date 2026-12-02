//! T-FIX-2004182：演示页「合并一键试听与下载入口」判据。
//!
//! Wang 2026-12-01 裁决：一键试听与右侧下载并列多余，只保留下载条右侧
//! 这一个入口。本判据钉四件事：
//!
//! ① 双击三岔门（`startup_chooser::demo_open_gate`，纯函数）：未下载 / 失败 /
//!    「标着已下载但文件不在」⇒ 先问再下；正在下载 ⇒ 只报状态；已下载就位 /
//!    本地文件型 demo（无下载态）⇒ 直接打开。
//! ② 演示页控件面：一键试听按钮**不存在**（不是隐藏，是撤掉）；下载按钮只在
//!    未下载(1) / 失败(3) 出现，已下载(4) 与本地文件型 demo(0) 都不出现；
//!    下载中(2) 只出取消。
//! ③ 双击确认面板：宿主置真时面板与「下载并打开」「取消」两钮在场；关着时缺席。
//! ④ 已下载态与本地 demo 态的按钮位置：下载条仍在（信息三格），右侧不再有下载钮。
//!
//! 视觉验收（1:1 / 3x 截图）由 `evidence/` 下的两张图承担，见 REPORT。

#![allow(unused)]
#[path = "common/mod.rs"]
mod common;

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::startup_chooser::{DemoDownloadState, DemoOpenGate, demo_open_gate};
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::inspect::tree_from_element_root;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::tree::ControlTree;

fn runtime_tree(window: &MainWindow) -> ControlTree {
    let json = tree_from_element_root(window, None)
        .expect("运行时控件树")
        .dump_json();
    ControlTree::from_json(&json).expect("JSON 必须能被同一套校验读回")
}

#[test]
fn double_click_gate_sends_undownloaded_to_confirm_and_downloaded_to_open() {
    let not_downloaded = DemoDownloadState::NotDownloaded;
    let downloading = DemoDownloadState::Downloading {
        received: 1024,
        total: None,
    };
    let failed = DemoDownloadState::Failed("连接被重置".to_owned());
    let downloaded = DemoDownloadState::Downloaded;

    assert_eq!(
        demo_open_gate(Some(&not_downloaded), false),
        DemoOpenGate::ConfirmDownload,
        "未下载官方 demo 双击必须先问再下"
    );
    assert_eq!(
        demo_open_gate(Some(&failed), false),
        DemoOpenGate::ConfirmDownload,
        "失败态双击 = 重新走确认下载，⛔ 不直接打开"
    );
    assert_eq!(
        demo_open_gate(Some(&downloading), false),
        DemoOpenGate::Downloading,
        "下载中双击只报状态，⛔ 不重复起下载"
    );
    assert_eq!(
        demo_open_gate(Some(&downloaded), true),
        DemoOpenGate::Open,
        "已下载就位双击直接打开，⛔ 不再弹确认"
    );
    assert_eq!(
        demo_open_gate(Some(&downloaded), false),
        DemoOpenGate::ConfirmDownload,
        "标着已下载但文件不在 = 残态，双击回到确认下载"
    );
    assert_eq!(
        demo_open_gate(None, true),
        DemoOpenGate::Open,
        "本地文件型 demo 没有下载概念，双击直接打开"
    );
}

#[test]
fn demo_page_has_no_quick_play_and_download_button_only_when_unfetched() {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    let mut live = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();

    ui.set_startup_chooser_open(true);
    ui.set_startup_category(2);
    ui.set_startup_selected_entry(0);
    ui.set_startup_demo_download_title("示例演示".into());

    let tree = |ui: &MainWindow| {
        let _ = live.window().capture();
        runtime_tree(ui)
    };

    // 一键试听按钮在本单里被撤掉：任何下载态都不许出现。
    ui.set_startup_demo_download_state(1);
    let t = tree(ui);
    assert!(
        !t.contains("startup-demo-quick-play-button"),
        "演示页不得再有一键试听按钮（Wang 2026-12-01 裁决）"
    );
    assert!(
        t.contains("startup-demo-download-button"),
        "未下载官方 demo 必须保留下载条右侧下载入口"
    );
    assert!(
        !t.contains("startup-demo-cancel-download-button"),
        "未下载时不该有取消"
    );

    // 失败态：下载按钮变成重试，仍在右侧同一位置。
    ui.set_startup_demo_download_state(3);
    let t = tree(ui);
    assert!(
        t.contains("startup-demo-download-button"),
        "失败态必须可重试"
    );

    // 下载中：只剩取消。
    ui.set_startup_demo_download_state(2);
    ui.set_startup_demo_download_progress("40%（1.2 MB / 3.0 MB）".into());
    let t = tree(ui);
    assert!(
        t.contains("startup-demo-cancel-download-button"),
        "下载中必须有取消入口"
    );
    assert!(
        !t.contains("startup-demo-download-button"),
        "下载中不得再出现下载/重试按钮"
    );

    // 已下载：没有下载按钮，双击直接打开（门已在①钉住），下载条信息仍在。
    ui.set_startup_demo_download_state(4);
    let t = tree(ui);
    assert!(
        !t.contains("startup-demo-download-button"),
        "已下载不得出现下载按钮"
    );
    assert!(t.contains("startup-demo-download-bar"), "下载条信息位保留");

    // 本地文件型 demo（无下载态 = 0）：无下载按钮。
    ui.set_startup_demo_download_state(0);
    let t = tree(ui);
    assert!(
        !t.contains("startup-demo-download-button"),
        "本地文件型 demo 无下载概念，不得显示下载按钮"
    );
}

#[test]
fn double_click_confirm_panel_shows_both_actions() {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    let mut live = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();
    ui.set_startup_chooser_open(true);
    ui.set_startup_category(2);
    ui.set_startup_selected_entry(0);
    ui.set_startup_demo_download_title("示例演示".into());
    ui.set_startup_demo_download_state(1);

    let _ = live.window().capture();
    let t = runtime_tree(ui);
    assert!(
        !t.contains("startup-demo-confirm-panel"),
        "默认不该有确认面板"
    );

    ui.set_startup_demo_confirm_index(0);
    ui.set_startup_demo_confirm_open(true);
    let _ = live.window().capture();
    let t = runtime_tree(ui);
    assert!(
        t.contains("startup-demo-confirm-panel"),
        "双击未下载封面必须先问再下"
    );
    assert!(
        t.contains("startup-demo-confirm-download-button"),
        "确认面板要有「下载并打开」"
    );
    assert!(
        t.contains("startup-demo-confirm-cancel-button"),
        "确认面板要有「取消」"
    );
}

/// 视觉取证：演示页底部区域 1:1 整帧 + 3x 裁片。
/// 两帧：未下载（下载条右侧有「下载」）与已下载（同一位置无按钮）。
/// 跑一次即在 `$YEBAN_EVIDENCE_DIR` 落盘；未设则跳过（⛔ 不写仓库）。
#[test]
fn demo_page_bottom_region_evidence_frames() {
    use yeban_app::ui::StartupChooserRow;
    use yeban_ui_test_port::image::Rect;
    use yeban_ui_test_port::png::encode_rgb8;

    let Ok(dir) = std::env::var("YEBAN_EVIDENCE_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);

    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    let mut live = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();

    let row = |label: &str, state: i32, progress: &str| StartupChooserRow {
        kind: 2,
        label: label.into(),
        detail: String::new().into(),
        genre: String::new().into(),
        bpm_label: String::new().into(),
        size_label: if state == 4 {
            "38.3 MB".into()
        } else {
            String::new().into()
        },
        details: String::new().into(),
        detail_rows: Default::default(),
        details_height: 0.0,
        details_height_compact: 0.0,
        details_enabled: state == 4,
        entry_index: 0,
        enabled: true,
        has_cover: false,
        cover: slint::Image::default(),
        cover_tint: slint::Color::from_rgb_u8(40, 44, 52),
        cover_initial: label.chars().next().unwrap_or('曲').to_string().into(),
        cover_error: String::new().into(),
        download_state: state,
        download_progress: progress.into(),
    };

    ui.set_startup_chooser_open(true);
    ui.set_startup_category(2);
    ui.set_startup_demo_download_title("雨声太吵".into());

    // 未下载：右侧「下载」在位。
    let rows_not = std::rc::Rc::new(slint::VecModel::from(vec![
        row("雨声太吵", 1, ""),
        row("下一个路口", 4, ""),
        row("那个午后", 4, ""),
    ]));
    ui.set_startup_rows(rows_not.clone().into());
    ui.set_startup_selected_entry(0);
    ui.set_startup_demo_download_state(1);
    ui.set_startup_demo_download_progress(String::new().into());
    live.window().request_redraw();
    let frame = live.window().capture().expect("抓帧");
    std::fs::write(
        dir.join("demo-bottom-undownloaded-1x.png"),
        encode_rgb8(&frame),
    )
    .expect("写 1x");
    let t = runtime_tree(ui);
    let btn = t
        .find_by_id("startup-demo-download-button")
        .expect("未下载态下载按钮必须在树里");
    let btn_bounds = btn.bounds.expect("按钮必须有几何");
    let crop = crop_scaled_3x(
        &frame,
        Rect {
            x: 0,
            y: 640,
            width: 1600,
            height: 200,
        },
    );
    std::fs::write(
        dir.join("demo-bottom-undownloaded-3x.png"),
        encode_rgb8(&crop),
    )
    .expect("写 3x");

    // 已下载：同一位置没有下载按钮（下载条信息仍在）。
    let rows_done = std::rc::Rc::new(slint::VecModel::from(vec![
        row("雨声太吵", 4, ""),
        row("下一个路口", 4, ""),
        row("那个午后", 4, ""),
    ]));
    ui.set_startup_rows(rows_done.into());
    ui.set_startup_demo_download_state(4);
    live.window().request_redraw();
    let frame2 = live.window().capture().expect("抓帧");
    std::fs::write(
        dir.join("demo-bottom-downloaded-1x.png"),
        encode_rgb8(&frame2),
    )
    .expect("写 1x");
    let t2 = runtime_tree(ui);
    assert!(
        t2.find_by_id("startup-demo-download-button").is_none(),
        "已下载态不得出现下载按钮"
    );
    let crop2 = crop_scaled_3x(
        &frame2,
        Rect {
            x: 0,
            y: 640,
            width: 1600,
            height: 200,
        },
    );
    std::fs::write(
        dir.join("demo-bottom-downloaded-3x.png"),
        encode_rgb8(&crop2),
    )
    .expect("写 3x");

    // 确认面板：双击未下载封面的那一帧（面板 + 两个动作）。
    ui.set_startup_demo_download_state(1);
    ui.set_startup_demo_confirm_index(0);
    ui.set_startup_demo_confirm_open(true);
    live.window().request_redraw();
    let frame3 = live.window().capture().expect("抓帧");
    std::fs::write(dir.join("demo-confirm-1x.png"), encode_rgb8(&frame3)).expect("写 1x");
    let crop3 = crop_scaled_3x(
        &frame3,
        Rect {
            x: 520,
            y: 280,
            width: 560,
            height: 240,
        },
    );
    std::fs::write(dir.join("demo-confirm-3x.png"), encode_rgb8(&crop3)).expect("写 3x");

    std::fs::write(
        dir.join("button-bounds.txt"),
        format!(
            "undownloaded download-button bounds: x={} y={} w={} h={}\n",
            btn_bounds.x, btn_bounds.y, btn_bounds.width, btn_bounds.height
        ),
    )
    .expect("写几何读数");
}

/// `crop_scaled_3x` 与既有取证判据同款（最近邻 3 倍）。
fn crop_scaled_3x(
    frame: &yeban_ui_test_port::image::Rgb8Image,
    rect: yeban_ui_test_port::image::Rect,
) -> yeban_ui_test_port::image::Rgb8Image {
    use yeban_ui_test_port::image::Rgb8Image;
    let rect = rect
        .intersect(frame.size())
        .expect("裁图区域必须与整帧相交");
    let mut out = Rgb8Image::new(Size::new(rect.width * 3, rect.height * 3));
    for oy in 0..rect.height * 3 {
        for ox in 0..rect.width * 3 {
            let rgb = frame
                .pixel(rect.x as u32 + ox / 3, rect.y as u32 + oy / 3)
                .expect("源像素必须在帧内");
            out.set_pixel(ox, oy, rgb);
        }
    }
    out
}

#[test]
fn download_only_opens_the_entry_that_was_intended_and_only_on_success() {
    use yeban_app::startup_chooser::download_settles_open;
    assert!(
        download_settles_open(Some(3), 3, true),
        "本次下载成功 ⇒ 自动打开该条目"
    );
    assert!(
        !download_settles_open(Some(3), 3, false),
        "失败/取消 ⇒ 不打开"
    );
    assert!(
        !download_settles_open(Some(2), 3, true),
        "别的条目完成 ⇒ 不误开当前条"
    );
    assert!(
        !download_settles_open(None, 3, true),
        "没登记意图（非本入口发起）⇒ 不打开"
    );
}
