//! **T-FIX-2013968（审计 421 S4）**：钢琴卷帘小节 / 拍号标尺可点击、可拖动定位。
//!
//! 修前：`piano-roll-bar-ruler` 只有矩形、刻度与小节号，没有 TouchArea，也没有
//! `roll-seek` 调用 ⇒ 点在标尺上引擎位置一位不动；只有下方网格能拖走带。
//!
//! 判据走产品指针链：真实指针事件 → Slint 命中测试 → 标尺 TouchArea →
//! `roll-seek` → `host::wire_ruler_seek` → `EngineHost::seek`。⛔ 不直接调回调。
//!
//! Slint 平台每进程只能初始化一次 ⇒ 单 `#[test]`，点击与拖动共用一个窗口。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::engine_host::EngineHost;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_engine::ring::TransportCommand;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1440, 900);
const RULER: &str = "piano-roll-bar-ruler";
/// 标尺 18px 高的纵向中点。
const RULER_MID_Y: f64 = 9.0;
/// `Tokens.space-5`：小节刻度在标尺内的左起偏移（与网格同一条换算）。
const RULER_LEFT_PAD: f64 = 12.0;
const BAR_TICKS: f64 = 3840.0;

struct Rig {
    _production: ProductionLoop,
    engine: Rc<RefCell<EngineHost>>,
    port: LivePort<MainWindow>,
}

impl Rig {
    fn new() -> Self {
        let project = demo_project();
        let production =
            ProductionLoop::start_with_audio_source(&project, 0, None).expect("产品装配建引擎");
        let engine = production.engine_handle();
        engine.borrow_mut().stop();
        // 120 tick/px（4/4 ⇒ 32px 小节）留出缩放余量；标尺与网格共用这一份投影。
        let view = ViewState::from_project_with_zoom(&project, 120).expect("演示工程必须能投影");
        let scene = DemoScene::from_view(&view);
        let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
            host::build_main_window(&view, &scene)
        })
        .expect("Tier-1 平台 + 主窗口");
        // 与产品装配同一条投影入口：标尺/网格的 tick↔px 读数来自 `ViewState`，
        // 不先 `apply_view` ⇒ `roll_ticks_per_pixel` 仍是 0，seek 会被如实拒绝。
        let width = slint::ComponentHandle::window(port.ui()).size().width as f32;
        host::apply_view(port.ui(), &view, width, 0.0);
        port.ui().set_show_lower_dock(true);
        port.ui().set_console_tab(0);
        let live_view = Rc::new(RefCell::new(view));
        // 与产品装配同一条缩放回调接线（右侧 H−/H+ 走 `wire_zoom_controls`）。
        let undo = Rc::new(UndoPort::new(
            UndoSession::open(
                "<roll-ruler-seek>",
                "yeban-app",
                project.clone(),
                1_760_000_000_000,
            )
            .expect("undo session"),
        ));
        host::wire_zoom_controls(port.ui(), &undo);
        host::wire_transport(port.ui(), Rc::clone(&engine), None, None);
        host::wire_ruler_seek(port.ui(), Rc::clone(&engine), Rc::clone(&live_view));
        host::apply_transport(port.ui(), engine.borrow().transport());
        let mut rig = Self {
            _production: production,
            engine,
            port,
        };
        rig.port.refresh_tree(None).expect("必须能抓控件树");
        let ruler = rig
            .port
            .tree()
            .find_by_id(RULER)
            .unwrap_or_else(|| panic!("控件树必须含 {RULER}"));
        assert!(ruler.bounds.is_some(), "标尺必须有真实几何");
        rig
    }

    fn ui(&self) -> &MainWindow {
        self.port.ui()
    }

    fn pos(&self) -> u64 {
        self.engine.borrow().transport().position_ticks
    }

    fn bar_px(&self) -> f64 {
        BAR_TICKS / f64::from(self.ui().get_roll_ticks_per_pixel())
    }

    fn bar_line_x(&self, index: f64) -> f64 {
        RULER_LEFT_PAD + index * self.bar_px() - f64::from(self.ui().get_roll_scroll_x())
    }

    fn click(&mut self, local_x: f64) {
        self.port
            .dispatch_pointer_down(RULER, local_x, RULER_MID_Y, PointerButton::Left)
            .expect("Interactive 权限下标尺必须可按下");
        self.port
            .dispatch_pointer_up(PointerButton::Left)
            .expect("释放必须送达");
    }

    fn drag(&mut self, from_x: f64, to_x: f64) {
        // 点击之后布局可能重排（标尺/网格的滚动槽），手动 move 前重抓几何。
        self.port.refresh_tree(None).expect("拖动前重抓控件树");
        let bounds = self
            .port
            .tree()
            .find_by_id(RULER)
            .expect("标尺必须在树里")
            .bounds
            .expect("标尺必须有几何");
        self.port
            .dispatch_pointer_down(RULER, from_x, RULER_MID_Y, PointerButton::Left)
            .expect("按下必须送达");
        self.port
            .dispatch_pointer_move(
                f64::from(bounds.x) + to_x,
                f64::from(bounds.y) + RULER_MID_Y,
            )
            .expect("拖动必须送达");
        self.port
            .dispatch_pointer_up(PointerButton::Left)
            .expect("释放必须送达");
    }

    fn last_command(&self) -> Option<TransportCommand> {
        self.engine
            .borrow()
            .transport_journal()
            .last()
            .map(|record| record.command)
    }
}

#[test]
fn ruler_click_and_drag_seek_the_engine_through_the_product_path() {
    let mut rig = Rig::new();

    // ① 点击第 2 小节线 ⇒ 到 3840。
    let second = rig.bar_line_x(1.0);
    assert!(second > 0.0, "第 2 小节线必须在标尺内");
    rig.click(second);
    assert_eq!(rig.pos(), 3840, "点击第 2 小节线必须让引擎到 3840");
    assert_eq!(
        rig.ui().get_timecode().as_str(),
        "002.01.000",
        "时间码必须由引擎位置重投影"
    );
    assert_eq!(
        rig.last_command(),
        Some(TransportCommand::SeekTicks(3840)),
        "必须走既有 SeekTicks 动作，⛔ 不是界面自己挪光标"
    );

    // ② 按住从第 1 小节线拖到第 4 小节线 ⇒ 到 11520，且每一步都上报。
    let journal_before = rig.engine.borrow().transport_journal().len();
    rig.drag(rig.bar_line_x(0.0), rig.bar_line_x(3.0));
    assert_eq!(rig.pos(), 11520, "拖动终点必须落在第 4 小节");
    assert_eq!(
        rig.ui().get_timecode().as_str(),
        "004.01.000",
        "拖动后的时间码必须同源"
    );
    assert!(
        rig.engine.borrow().transport_journal().len() >= journal_before + 2,
        "down 与 move 都必须上报定位（连续拖动，非仅松手一次）"
    );

    // ③ 标尺右侧缩放条仍可点击（TouchArea 声明在缩放控件之前，不吞它们的命中）。
    let h_in = rig
        .port
        .tree()
        .find_by_id("piano-roll-zoom-h-out")
        .expect("横向放大入口必须在树里")
        .bounds
        .expect("横向放大入口必须有几何");
    let before_tpp = rig.ui().get_roll_ticks_per_pixel();
    rig.port
        .dispatch_pointer_down(
            "piano-roll-zoom-h-out",
            f64::from(h_in.width) / 2.0,
            f64::from(h_in.height) / 2.0,
            PointerButton::Left,
        )
        .expect("缩放条必须仍可按下");
    rig.port
        .dispatch_pointer_up(PointerButton::Left)
        .expect("释放必须送达");
    assert_ne!(
        rig.ui().get_roll_ticks_per_pixel(),
        before_tpp,
        "标尺 TouchArea 不得吞掉右侧 H− 的点击"
    );
}
