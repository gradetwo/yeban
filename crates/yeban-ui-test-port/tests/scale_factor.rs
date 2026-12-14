//! T-FIX-2019473：Tier1Window / LivePort 的 `scale_factor` 入口。
//!
//! 手册断点（1440 / 1880 / 2200 等）都是**逻辑 px**：同一块 1920 物理宽的
//! 屏幕在 150% 系统缩放下只有 1280 逻辑宽，断点状态随之不同。旧路径把
//! 物理尺寸 1:1 当逻辑尺寸渲染，截图永远停在 100% 缩放的断点状态，
//! 高 DPI 口径不可复现。本判据钉住：物理帧不变、逻辑尺寸 = 物理 / 缩放比，
//! 且缩放真的送达 Slint 窗口（`window().scale_factor()`）。

use slint::ComponentHandle as _;
use yeban_ui_test_port::render::{DEFAULT_SCALE_FACTOR, LivePort, logical_size_for};
use yeban_ui_test_port::{Permission, Size};

#[allow(clippy::all, rust_2018_idioms)]
mod fixture {
    #![allow(clippy::all, rust_2018_idioms)]

    slint::include_modules!();
}

/// app.slint 的品牌区断点（逻辑 px）：`transport-hide-brand: width < 1440px`。
const BRAND_BREAKPOINT_LOGICAL_PX: f32 = 1440.0;

#[test]
fn scale_factor_maps_physical_frame_to_logical_breakpoint_state() {
    // 纯换算单定义：默认 1.0 显式标注，1920 物理宽即 1920 逻辑宽，
    // 不触发 1440 断点；旧 1:1 路径在任何缩放下都停在这一状态。
    assert_eq!(DEFAULT_SCALE_FACTOR, 1.0);
    let (logical_w, logical_h) = logical_size_for(Size::new(1920, 1080), DEFAULT_SCALE_FACTOR);
    assert_eq!((logical_w, logical_h), (1920.0, 1080.0));
    assert!(logical_w >= BRAND_BREAKPOINT_LOGICAL_PX);

    // 150% 系统缩放：同一物理帧对应 1280×720 逻辑尺寸，越过 1440 断点。
    let port = LivePort::new_with_scale(
        Size::new(1920, 1080),
        1.5,
        Permission::Interactive,
        None,
        fixture::RootedFixture::new,
    )
    .expect("Tier-1 活窗口与控件树");

    assert_eq!(port.window().scale_factor(), 1.5);
    assert_eq!(port.window().size(), Size::new(1920, 1080));
    assert_eq!(port.window().logical_size(), (1280.0, 720.0));
    assert!(
        port.window().logical_size().0 < BRAND_BREAKPOINT_LOGICAL_PX,
        "150% 缩放下 1920 物理宽必须落到 1440 逻辑断点以内"
    );
    // 缩放必须真的送达 Slint 窗口，而不是只记在端口侧。
    assert_eq!(port.ui().window().scale_factor(), 1.5);

    // 捕获的物理帧尺寸不随缩放改变：缩放只改逻辑布局口径。
    let image = port.window().capture().expect("软件光栅化捕获");
    assert_eq!(image.size(), Size::new(1920, 1080));
}
