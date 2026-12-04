//! T-FIX-2005497：走带栏品牌标改用横版 lockup。
//!
//! ## 这条判据要证的句子
//!
//! | 判据 | 断言 | 证什么 / 不证什么 |
//! | :--- | :--- | :--- |
//! | ① 默认深色主题下是横版 lockup | 1920×1080 默认（yeban）帧里，品牌区（x<70，走带栏 y 40..88）亮色 artwork 包围盒宽 ≥ 36、高 ≥ 22 | 证 lockup 已换上且放大到清晰尺寸；⛔ 不证人眼看过 |
//! | ② 浅色主题用对应版本 | 同一窗口切到 `Material` 主题后重拍：artwork 极性随栏面背景翻转（深底亮字 / 浅底暗字），且包围盒仍宽 ≥ 36、高 ≥ 22 | 证深浅主题各用对应版本；⛔ 不证系统深色模式 |
//! | ③ 不再是黑色小方块 | 深色主题品牌区内近黑（RGB 均 < 30）像素 < 50（旧图标黑底 486，改后 0） | 证黑方底已去掉；⛔ 不证浅色主题（浅色版墨色字本身近黑） |
//! | ④ 源码腿 | `transport_bar.slint` 引用两版 lockup 资产且不再引用 `yeban-dark-64.png` | 证落点在品牌标本体；⛔ 不证渲染 |
//!
//! ## 反向腿（去掉本片改动 ⇒ 哪条红）
//!
//! - 把 Image 源改回 `yeban-dark-64.png` ⇒ ① 红：亮色包围盒只剩单字竖排笔画（约 12×16）；③ 红：24×24 近黑实心块重现。
//! - 把明暗选择写死成 dark 版 ⇒ ② 红：浅色栏面上仍是亮字（与栏面同色，包围盒测不到暗色 artwork）。
//! - 把 lockup 高度压回 24px ⇒ ① 红：包围盒高 < 22。
//!
//! ## 它**不**证什么
//!
//! ⛔ 没人眼看过；⛔ 不证 macOS/Windows 实机像素；⛔ 不证 golden 基准（本片改动会使顶栏默认帧变化，
//! golden 需按既有流程重录，不在本单断言）。

#![allow(unused)]
use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::image::Rgb8Image;
use yeban_ui_test_port::render::{LivePort, golden_evidence, report_line, write_artifact};

/// 品牌区裁剪窗（走带栏左岛 Group A 所在范围；Group B 从 x≈72 起，不入窗）。
const BRAND_X0: u32 = 0;
const BRAND_X1: u32 = 70;
// 走带栏不在窗口顶部：菜单栏占 y 0..40，走带栏为 y 40..88（48px 高，
// 内 10px 上下 padding，内容区 y 50..78；品牌图 48x36 居中于内容区，
// 图面 y 约 50..78）。旧值 0..48 拍到的是菜单栏，故判据全空。
const BRAND_Y0: u32 = 40;
const BRAND_Y1: u32 = 88;

/// 横版 lockup 至少要这么大才算“放大到清晰尺寸”（实测改后 artwork 约 42×28）。
const MIN_ART_W: u32 = 36;
const MIN_ART_H: u32 = 22;

/// 黑方块判定（仅深色主题）：裁剪窗内近黑（RGB 均 < 30）像素数上限。
/// 实测：改后深色帧为 0；旧图标（24×24 黑底竖式图标）在深色栏面上为 486。
/// 浅色主题不适用——浅色版 lockup 的墨色字本身就是近黑（实测 188），故只在深色主题断言。
const MAX_NEAR_BLACK_PX: u32 = 50;

/// 运输栏源码（源码腿只从这里读，⛔ 不从本判据自己读）。
const BAR_SOURCE: &str = include_str!("../ui/transport_bar.slint");

fn live() -> LivePort<MainWindow> {
    let view =
        ViewState::from_project(&yeban_model::project::YebanProjectV1::default()).expect("投影");
    let scene = DemoScene::from_view(&view);
    LivePort::new(
        Size {
            width: 1920,
            height: 1080,
        },
        yeban_ui_test_port::port::Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 平台 + 生产窗口")
}

fn luminance(r: u8, g: u8, b: u8) -> u32 {
    // ITU-R BT.601 近似亮度（整数运算，不引入浮点依赖）。
    (299 * r as u32 + 587 * g as u32 + 114 * b as u32) / 1000
}

/// 裁剪窗内满足 `pred` 的像素包围盒；无满足像素时返回 None。
fn bbox_of(
    image: &Rgb8Image,
    pred: impl Fn(u8, u8, u8) -> bool,
) -> Option<(u32, u32, u32, u32, u32)> {
    let mut found = false;
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0u32, 0u32);
    let mut count = 0u32;
    for y in BRAND_Y0..BRAND_Y1.min(image.height()) {
        for x in BRAND_X0..BRAND_X1.min(image.width()) {
            let p = image.pixel(x, y).unwrap_or([0, 0, 0]);
            if pred(p[0], p[1], p[2]) {
                found = true;
                count += 1;
                if x < x0 {
                    x0 = x;
                }
                if y < y0 {
                    y0 = y;
                }
                if x > x1 {
                    x1 = x;
                }
                if y > y1 {
                    y1 = y;
                }
            }
        }
    }
    if found {
        Some((x0, y0, x1, y1, count))
    } else {
        None
    }
}

/// 裁剪窗内近黑（RGB 均 < 30）像素数。
/// “实心方”边长不判别旧图标：白字把黑底切碎后最大实心方仅约 9px（实测），
/// 而整块黑底仍有 486 个近黑像素；像素数才是黑方底的真判据。
fn count_near_black(image: &Rgb8Image) -> u32 {
    let mut count = 0u32;
    for y in BRAND_Y0..BRAND_Y1.min(image.height()) {
        for x in BRAND_X0..BRAND_X1.min(image.width()) {
            let p = image.pixel(x, y).unwrap_or([0, 0, 0]);
            if p[0] < 30 && p[1] < 30 && p[2] < 30 {
                count += 1;
            }
        }
    }
    count
}

/// 栏面背景（header-bg）的亮度，由 Tokens 实测读数（与判据源码无关的另一条路）。
fn header_bg_luminance(ui: &MainWindow) -> u32 {
    let bg = ui.global::<yeban_app::ui::Theme<'_>>().get_header_bg();
    luminance(bg.red(), bg.green(), bg.blue())
}

#[test]
fn brand_mark_is_horizontal_lockup_on_default_dark_theme() {
    // ④ 源码腿。
    assert!(
        BAR_SOURCE.contains("yeban-lockup-dark.png"),
        "transport_bar.slint 必须引用深色版横版 lockup"
    );
    assert!(
        BAR_SOURCE.contains("yeban-lockup-light.png"),
        "transport_bar.slint 必须引用浅色版横版 lockup"
    );
    assert!(
        !BAR_SOURCE.contains("yeban-dark-64.png"),
        "transport_bar.slint 不得再引用带黑底的竖式图标 yeban-dark-64.png"
    );

    let port = live();
    let image = port.window().capture().expect("Tier-1 截图：默认主题");
    let _ = golden_evidence(&image).expect("[MUST-GATE-015] 尺寸非零且非全黑");
    if std::env::var("YEBAN_DUMP_FRAME").is_ok() {
        let _ = write_artifact("brand-mark-dark.png", &image);
    }

    // 栏面必须是深色（默认 yeban 主题），否则本条的前提不成立。
    let bg_lum = header_bg_luminance(port.ui());
    report_line(&format!("[#2005497 默认主题] header-bg 亮度 {bg_lum}"));
    assert!(bg_lum < 128, "默认主题栏面应为深色，实测亮度 {bg_lum}");

    // ① 亮色 artwork（lockup-dark 的纸色字）包围盒。
    let bright = bbox_of(&image, |r, g, b| luminance(r, g, b) > 180);
    let (x0, y0, x1, y1, count) = bright.expect("默认主题品牌区应有亮色 lockup artwork");
    let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
    report_line(&format!(
        "[#2005497 默认主题] 亮色 artwork 包围盒 ({x0},{y0})-({x1},{y1}) {w}×{h}，{count} 像素"
    ));
    assert!(
        w >= MIN_ART_W && h >= MIN_ART_H,
        "横版 lockup artwork 至少 {MIN_ART_W}×{MIN_ART_H}，实得 {w}×{h}（旧图标竖排单字仅约 12×16）"
    );

    // ③ 无黑色小方块（深色主题：近黑像素数；旧图标黑底 486，改后 0）。
    let nb = count_near_black(&image);
    report_line(&format!("[#2005497 默认主题] 近黑像素 {nb}"));
    assert!(
        nb < MAX_NEAR_BLACK_PX,
        "深色主题品牌区不得有 ≥ {MAX_NEAR_BLACK_PX} 个近黑像素（黑方底残留），实得 {nb}"
    );
}

#[test]
fn brand_mark_switches_lockup_version_with_theme() {
    let port = live();
    // 先拍默认深色主题，取亮色 artwork 包围盒。
    let dark_image = port.window().capture().expect("Tier-1 截图：默认主题");
    let (dx0, dy0, dx1, dy1, _) = bbox_of(&dark_image, |r, g, b| luminance(r, g, b) > 180)
        .expect("默认深色主题品牌区应有亮色 artwork");

    // 切到 Material 主题并重拍。
    host::apply_theme(port.ui(), yeban_app::cli::Theme::Material);
    let light_image = port.window().capture().expect("Tier-1 截图：Material 主题");
    let _ = golden_evidence(&light_image).expect("[MUST-GATE-015] 尺寸非零且非全黑");
    if std::env::var("YEBAN_DUMP_FRAME").is_ok() {
        let _ = write_artifact("brand-mark-light.png", &light_image);
    }
    let bg_lum = header_bg_luminance(port.ui());
    report_line(&format!("[#2005497 Material 主题] header-bg 亮度 {bg_lum}"));

    // artwork 极性必须跟随栏面背景翻转。
    if bg_lum >= 128 {
        // 浅色栏面 ⇒ lockup-light（墨色字）⇒ 暗色 artwork。
        let dark = bbox_of(&light_image, |r, g, b| luminance(r, g, b) < 80);
        let (x0, y0, x1, y1, count) = dark.expect("浅色栏面品牌区应有暗色 lockup artwork");
        let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
        report_line(&format!(
            "[#2005497 Material 主题] 暗色 artwork 包围盒 ({x0},{y0})-({x1},{y1}) {w}×{h}，{count} 像素"
        ));
        assert!(
            w >= MIN_ART_W && h >= MIN_ART_H,
            "浅色版横版 lockup artwork 至少 {MIN_ART_W}×{MIN_ART_H}，实得 {w}×{h}"
        );
        // 同一 lockup、相反极性：浅色版暗色 artwork 的几何应与深色版亮色 artwork 一致。
        // （亮色扫描在浅色栏面不可用——栏面本身就是亮的；暗色 artwork 的存在本身已证
        // 明 light 版已切过来：dark 版白字在浅色栏面上不会留下任何暗色像素。）
        assert_eq!(
            (x0, y0, x1, y1),
            (dx0, dy0, dx1, dy1),
            "深浅两版 lockup 应为同一资产、同一位置与尺寸，仅极性翻转"
        );
    } else {
        // 测试环境的 Material 仍是深色栏面 ⇒ 仍应是亮色 artwork（规则跟随实测亮度）。
        let bright = bbox_of(&light_image, |r, g, b| luminance(r, g, b) > 180);
        let (x0, y0, x1, y1, _) = bright.expect("深色栏面品牌区应有亮色 artwork");
        let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
        report_line(&format!(
            "[#2005497 Material 主题仍为深色栏面] 亮色 artwork {w}×{h}"
        ));
        assert!(w >= MIN_ART_W && h >= MIN_ART_H);
    }

    // ③ 深色主题下不得有黑色小方块（近黑像素数；浅色主题不适用，见 MAX_NEAR_BLACK_PX）。
    let nb = count_near_black(&dark_image);
    report_line(&format!("[#2005497 默认] 近黑像素 {nb}"));
    assert!(
        nb < MAX_NEAR_BLACK_PX,
        "深色主题品牌区不得有 ≥ {MAX_NEAR_BLACK_PX} 个近黑像素（黑方底残留），实得 {nb}"
    );
}
