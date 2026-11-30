//! ⭐ T-FIX-1922：1920×1080、底栏展开到 600px 时，左栏 Channel Strip/INSERTS
//! 与轨道列表都必须有可见滚动容器：第 6 条轨道能滚进视口，INSERTS 也能滚进左栏视口。
//!
//! 两条判据都在真实 Tier-1 窗口上驱动指针/滚轮，不读源码字符串。

#![allow(unused)]

use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Rect, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1920, 1080);
const DOCK: f32 = 600.0;

struct Rig {
    port: LivePort<MainWindow>,
}

impl Rig {
    fn new() -> Self {
        let project = yeban_model::samples::demo_project();
        let view = ViewState::from_project(&project).expect("demo must project");
        let scene = DemoScene::from_view(&view);
        let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
            host::build_main_window_with_console_tab(&view, &scene, 0)
        })
        .expect("tier-1 platform and main window");
        port.ui().set_lower_dock_height(DOCK);
        let mut rig = Self { port };
        rig.port.refresh_tree(None).expect("tree after dock resize");
        rig
    }

    fn bounds(&self, id: &str) -> Rect {
        self.port
            .tree()
            .find_by_id(id)
            .unwrap_or_else(|| panic!("{id} must be addressable"))
            .bounds
            .unwrap_or_else(|| panic!("{id} must have geometry"))
    }

    fn has(&self, id: &str) -> bool {
        self.port.tree().find_by_id(id).is_some()
    }

    fn drag_in(&mut self, id: &str, from: (f64, f64), to: (f64, f64)) {
        let bounds = self.bounds(id);
        let ox = f64::from(bounds.x);
        let oy = f64::from(bounds.y);
        self.port
            .dispatch_pointer_down(id, from.0, from.1, PointerButton::Left)
            .expect("press");
        for step in 1..=8 {
            let t = f64::from(step) / 8.0;
            self.port
                .dispatch_pointer_move(
                    ox + from.0 + (to.0 - from.0) * t,
                    oy + from.1 + (to.1 - from.1) * t,
                )
                .expect("drag");
        }
        self.port
            .dispatch_pointer_up(PointerButton::Left)
            .expect("release");
        self.port.refresh_tree(None).expect("refresh");
    }

    fn wheel(&mut self, x: f64, y: f64, delta_y: f64) {
        self.port.dispatch_wheel(x, y, 0.0, delta_y).expect("wheel");
        self.port.refresh_tree(None).expect("refresh");
    }
}

fn inside(inner: Rect, outer: Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

/// 1920×1080 + 底栏 600：第 5 条「打击」先不在视口；可见纵向滚动条拖到底后
/// 第 6 条（index 5）必须完整进入车道视口。
#[test]
fn sixth_track_scrolls_into_view_at_full_hd_with_expanded_dock() {
    let mut rig = Rig::new();
    assert!(
        !rig.has("track-5-header"),
        "前提：600px 底栏下第 6 条轨道必须在视口外（否则判据无意义）"
    );
    assert!(
        rig.has("arr-vscroll-bar"),
        "轨道列表必须暴露可见纵向滚动容器"
    );
    let bar = rig.bounds("arr-vscroll-bar");
    assert!(
        bar.width >= 6 && bar.height > 0,
        "滚动条必须有可见宽度: {bar:?}"
    );
    let thumb = rig.bounds("arr-scroll-thumb");
    let groove = rig.bounds("arr-scroll-groove");
    let usable = f64::from(groove.height) - f64::from(thumb.height);

    rig.drag_in(
        "arr-scroll-groove",
        (f64::from(groove.width) / 2.0, f64::from(thumb.height) / 2.0),
        (
            f64::from(groove.width) / 2.0,
            f64::from(thumb.height) / 2.0 + usable,
        ),
    );

    assert!(
        rig.has("track-5-header"),
        "拖到滚动条底部后第 6 条轨道必须进入控件树"
    );
    let lanes = rig.bounds("arr-lanes-flickable");
    let last = rig.bounds("track-5-header");
    assert!(
        inside(last, lanes),
        "第 6 条轨道 {last:?} 必须完整落在车道视口 {lanes:?}"
    );
    assert!(
        rig.bounds("arr-scroll-thumb").y > thumb.y,
        "拖动后滑块必须下移"
    );
}

/// 同一窗口形态：左栏 INSERTS 初始被底部裁掉；左栏可见滚动条拖到底/滚轮向下后，
/// INSERTS 整块必须落在 `inspector-scroll` 视口内。
#[test]
fn inserts_scroll_into_view_at_full_hd_with_expanded_dock() {
    let mut rig = Rig::new();
    assert!(rig.has("inspector-scroll-bar"), "左栏必须有可见滚动容器");
    let bar = rig.bounds("inspector-scroll-bar");
    assert!(
        bar.width >= 6 && bar.height > 0,
        "左栏滚动条必须有可见宽度: {bar:?}"
    );
    let viewport = rig.bounds("inspector-scroll");
    let inserts = rig.bounds("inspector-inserts");
    assert!(
        inserts.bottom() > viewport.bottom() || inserts.y < viewport.y,
        "前提：INSERTS 初始必须被视口裁切（viewport {viewport:?}, inserts {inserts:?}）"
    );

    let thumb = rig.bounds("inspector-scroll-thumb");
    let groove = rig.bounds("inspector-scroll-groove");
    let usable = f64::from(groove.height) - f64::from(thumb.height);
    rig.drag_in(
        "inspector-scroll-groove",
        (f64::from(groove.width) / 2.0, f64::from(thumb.height) / 2.0),
        (
            f64::from(groove.width) / 2.0,
            f64::from(thumb.height) / 2.0 + usable,
        ),
    );

    let inserts_after = rig.bounds("inspector-inserts");
    let viewport_after = rig.bounds("inspector-scroll");
    assert!(
        inside(inserts_after, viewport_after),
        "滚到底后 INSERTS {inserts_after:?} 必须完整落在左栏视口 {viewport_after:?}"
    );
}

/// 滚轮同样能到：不依赖拖条，指针悬在左栏向下滚即可让 INSERTS 完整可见。
#[test]
fn wheel_over_inspector_reveals_inserts() {
    let mut rig = Rig::new();
    let viewport = rig.bounds("inspector-scroll");
    let inserts = rig.bounds("inspector-inserts");
    assert!(
        inserts.bottom() > viewport.bottom() || inserts.y < viewport.y,
        "前提：INSERTS 初始必须被视口裁切"
    );
    rig.wheel(
        f64::from(viewport.x) + f64::from(viewport.width) / 2.0,
        f64::from(viewport.y) + f64::from(viewport.height) / 2.0,
        -120.0,
    );
    let inserts_after = rig.bounds("inspector-inserts");
    let viewport_after = rig.bounds("inspector-scroll");
    assert!(
        inside(inserts_after, viewport_after),
        "滚轮向下后 INSERTS {inserts_after:?} 必须完整落在左栏视口 {viewport_after:?}"
    );
}
