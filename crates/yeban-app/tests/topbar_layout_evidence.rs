// @ui-declaration-guard: 本文件含声明面契约判据（顶栏分隔弹簧数的源码声明），行为面由同文件三档宽度截图测试覆盖；声明判据以 declares_ 命名。
//! T-FIX-2003128：顶栏三档宽度的可见证据（软件渲染，headless 可复现）。
//!
//! 本文件先在修复前落盘 PNG（红对照），修复后同一测试继续跑并追加结构判据。
//! 截图落在 `target/ui-test-port/topbar-evidence/`（过程产物；随 submission 的
//! 具名 zip 附上），不做像素级验收 —— 目视检查由执行 agent 看 PNG 完成。

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

fn build(size: Size) -> LivePort<MainWindow> {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    LivePort::new(size, Permission::ReadOnly, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口")
}

fn out_dir() -> std::path::PathBuf {
    let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = base.join("../../target/ui-test-port/topbar-evidence");
    std::fs::create_dir_all(&dir).expect("建证据目录");
    dir
}

fn capture(port: &LivePort<MainWindow>, name: &str) {
    let frame = port.window().capture().expect("必须能重绘一帧");
    let png = yeban_ui_test_port::png::encode_rgb8(&frame);
    let path = out_dir().join(format!("{name}.png"));
    std::fs::write(&path, &png).expect("写 PNG");
    // 顶栏裁图（前 64 行）：便于人工目视逐区检查，不做像素级验收。
    let w = frame.width();
    let top = yeban_ui_test_port::image::Rgb8Image::from_raw(
        Size::new(w, 64),
        frame.pixels()[..usize::try_from(w * 64 * 3).expect("裁图体积")].to_vec(),
    )
    .expect("裁图尺寸自洽");
    let top_path = out_dir().join(format!("{name}-top.png"));
    std::fs::write(&top_path, yeban_ui_test_port::png::encode_rgb8(&top)).expect("写顶栏裁图");
    // 左端 3 倍放大（目视确认 logo 本体是否在最左）。
    let mut zoom = yeban_ui_test_port::image::Rgb8Image::new(Size::new(480, 224));
    for y in 24..80_u32 {
        for x in 0..120_u32 {
            if let Some(rgb) = top.pixel(x, y) {
                for dy in 0..4_u32 {
                    for dx in 0..4_u32 {
                        zoom.set_pixel(x * 4 + dx, (y - 24) * 4 + dy, rgb);
                    }
                }
            }
        }
    }
    let zoom_path = out_dir().join(format!("{name}-left3x.png"));
    std::fs::write(&zoom_path, yeban_ui_test_port::png::encode_rgb8(&zoom)).expect("写左端放大图");
    eprintln!(
        "[topbar-evidence] {} {}x{} -> {} / {}",
        name,
        frame.width(),
        frame.height(),
        path.display(),
        top_path.display()
    );
}

#[test]
fn topbar_wide_1920_captured() {
    capture(&build(Size::new(1920, 1080)), "wide-1920");
}

#[test]
fn topbar_mid_1440_captured() {
    capture(&build(Size::new(1440, 900)), "mid-1440");
}

#[test]
fn topbar_narrow_1100_captured() {
    capture(&build(Size::new(1100, 700)), "narrow-1100");
}

#[test]
fn topbar_mid_1440_physical_captured() {
    let port = build(Size::new(1440, 900));
    host::apply_texture(port.ui(), yeban_app::cli::Texture::Physical);
    port.window().capture().expect("质感切换后必须重绘");
    capture(&port, "mid-1440-physical");
}

/// T-FIX-2003128 结构判据：顶栏三岛用两条弹性 spacer 分隔，中组不再自吞余宽。
/// 修复前 transport_bar.slint 只有中组 `horizontal-stretch: 1`、外框 `spacing: 12px`，
/// 本判据为红；修复后转绿。
#[test]
fn declares_topbar_groups_are_separated_by_two_flexible_spacers() {
    let bar = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/transport_bar.slint"),
    )
    .expect("读 transport_bar.slint");
    let spacer = "Rectangle { horizontal-stretch: 1; min-width: 24px; }";
    assert!(
        bar.matches(spacer).count() >= 2,
        "左/中/右三岛之间必须各有 1 条弹性 spacer（min 24px > 组内 12px）"
    );
    assert_eq!(
        bar.matches("horizontal-stretch: 1").count(),
        2,
        "只有两条 spacer 可以吃余宽；中组不得自己吞噬余宽并悬空居中"
    );
    assert!(
        bar.contains("horizontal-stretch: 0;"),
        "中组必须显式不吞余宽"
    );
    let app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    assert!(
        app.contains("transport-hide-brand: self.width < 1280px"),
        "正常宽度 1440 不得再把品牌标收起"
    );
}
