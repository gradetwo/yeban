//! T-FIX-1432：鼓机弹窗的「目标」说明必须随重投影刷新为**真实落点**。
//!
//! 场景（issue `ISS-MX0GCMM4-90B958`）：只有 Master 的工程打开鼓机 ⇒ 说明
//! 「目标：新建鼓轨」；选 style0 预听已新建 `Trap Drums`，弹窗却不刷新，仍写
//! 「新建」；再选 style1 时 apply 实际复用那条鼓轨。用户因此无法判断下一次
//! Generate 是新建还是复用。
//!
//! 本判据在真实 Tier-1 活窗口里点 `drum-gen-style-0/1`（真指针按下/释放）：
//! 1. 只有 Master 时说明 = 新建；
//! 2. style0 后说明 = 复用 `Trap Drums`（轨名取自工程，不手抄）；
//! 3. style1 后工程轨道数不变（证明确实复用），说明仍指向同一条；
//! 4. 删掉该轨并重投影后说明回到新建。
//!
//! 文案断言前显式 `host::apply_language(..., ZhCn)` 钉语言前提：宿主拼串按
//! 当前 UI 语言取词，不钉就会跟随系统 locale。

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle;
use yeban_app::bridge::{ViewState, track_delete_ops_on};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{TrackKind, TrackV3};
use yeban_model::{EntityId, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1440, 900);
const NOW_MS: u64 = 1_700_000_000_000;
const NEW_LABEL: &str = "目标：新建鼓轨";
const TRAP_DRUMS: &str = "Trap Drums";

struct Fixture {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
}

impl Fixture {
    fn new_master_only() -> Self {
        let project = master_only_project();
        let undo = Rc::new(UndoPort::new(
            UndoSession::open(
                "<drum-target-refresh>",
                "yeban-app",
                project.clone(),
                NOW_MS,
            )
            .expect("撤销会话必须能打开"),
        ));
        let view = ViewState::from_project(&project).expect("只有 Master 的工程必须能投影");
        let scene = DemoScene::from_view(&view);
        let view = Rc::new(RefCell::new(view));
        let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
            host::build_main_window(&view.borrow(), &scene)
        })
        .expect("Tier-1 平台 + 生产窗口构造入口");
        host::apply_language(port.ui(), yeban_app::cli::Language::ZhCn);
        host::wire_drum_gen_dialog(port.ui(), Some(Rc::clone(&undo)));
        port.ui().invoke_open_drum_gen();
        assert!(port.ui().get_drum_gen_open(), "打开回调必须真的开窗");
        Self { port, undo }
    }

    fn ui(&self) -> &MainWindow {
        self.port.ui()
    }

    fn label(&self) -> String {
        self.ui().get_drum_gen_target_label().to_string()
    }

    fn click_style(&mut self, index: i32) {
        self.port.refresh_tree(None).expect("点击前重抓几何");
        let id = format!("drum-gen-style-{index}");
        let bounds = self
            .port
            .tree()
            .find_by_id(&id)
            .unwrap_or_else(|| panic!("控件树里必须有 {id}"))
            .bounds
            .expect("风格行必须有几何");
        assert!(bounds.width > 0 && bounds.height > 0, "{id} 几何为零");
        self.port
            .dispatch_pointer_down(&id, 4.0, 4.0, PointerButton::Left)
            .expect("风格行必须可按下");
        self.port
            .dispatch_pointer_up(PointerButton::Left)
            .expect("释放必须送达");
    }
}

/// 只有主总线的合法工程（与 `device_clip_creation` 的同名夹具同形）。
fn master_only_project() -> YebanProjectV1 {
    let mut project = YebanProjectV1::default();
    let master_id = EntityId::new();
    project.master_bus_track_id = master_id;
    project.tracks.insert(
        master_id,
        TrackV3 {
            id: master_id,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes = vec![master_id];
    project.validate().expect("只剩主总线的工程必须合法");
    project
}

#[test]
fn target_label_tracks_the_real_drum_landing() {
    let mut fx = Fixture::new_master_only();
    let ui = fx.ui().clone_strong();

    assert_eq!(fx.label(), NEW_LABEL, "只有 Master 时必须说明将新建鼓轨");

    fx.click_style(0);
    assert!(ui.get_drum_gen_open(), "预听必须留窗");

    let project = fx.undo.project();
    let drum = project
        .tracks
        .values()
        .find(|track| track.name == TRAP_DRUMS)
        .cloned()
        .expect("style0 必须真的建出 Trap Drums");
    assert_eq!(drum.kind, TrackKind::Midi, "目标鼓轨必须是 MIDI 轨");
    let reused = format!("目标：复用「{}」", drum.name);
    assert_eq!(fx.label(), reused, "预听建轨后说明必须刷新为真实复用轨名");

    // 再选 style1：真实落点仍是同一条鼓轨（轨道数不变），说明不得退回新建。
    let tracks_before = project.tracks.len();
    fx.click_style(1);
    let after = fx.undo.project();
    assert_eq!(
        after.tracks.len(),
        tracks_before,
        "第二次选风格必须复用既有鼓轨，不得再新建"
    );
    assert_eq!(fx.label(), reused, "复用同一条轨时说明必须保持同一落点");

    // 删掉目标轨并重投影：说明回到新建。
    let target = after
        .tracks
        .get(&drum.id)
        .cloned()
        .expect("删除前目标轨必须还在");
    let ops = track_delete_ops_on(&after, Some(&target)).expect("删展示轨批次必须能构造");
    fx.undo
        .commit_ops(NOW_MS + 1, "delete drum target", ops)
        .expect("删轨批次必须提交成功");
    host::reproject_now(&ui, &fx.undo);
    assert_eq!(fx.label(), NEW_LABEL, "目标轨被删并重投影后必须回到新建");
}
