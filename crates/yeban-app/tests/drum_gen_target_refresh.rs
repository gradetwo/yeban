//! T-FIX-2004991：鼓机弹窗的「目标」说明必须写清“默认新建哪条鼓轨 + 从第几
//! 小节起 + 保留工程 BPM”，不能写成复用当前旋律轨。
//!
//! 本判据在真实 Tier-1 活窗口里点 `drum-gen-style-0/1`（真指针按下/释放）：
//! 1. 初始说明 = 新建「Trap Drums」，第 1 小节起，保留工程 BPM；
//! 2. 两次选不同风格都新建一条对应的 `<风格> Drums` 轨，轨道数每次 +1；
//! 3. 说明随风格切换而更新为下一条将新建的轨名。
//!
//! 文案断言前显式 `host::apply_language(..., ZhCn)` 钉语言前提：宿主拼串按
//! 当前 UI 语言取词，不钉就会跟随系统 locale。

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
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

fn target_label_for(preset_name: &str) -> String {
    format!("目标：新建鼓轨「{preset_name} Drums」 · 第 1 小节起 · 保留工程 BPM")
}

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
fn target_label_always_names_the_new_drum_track() {
    let mut fx = Fixture::new_master_only();
    let ui = fx.ui().clone_strong();
    let styles = yeban_theory::factory_drum_styles().expect("factory drum styles");

    assert_eq!(
        fx.label(),
        target_label_for(styles[0].name.as_str()),
        "打开弹窗时就必须说明下一条将新建的鼓轨名、起始小节与保留工程 BPM"
    );

    // style0 预听：真实落点是一条新轨（Master 之外），不是当前选中旋律轨。
    let tracks_before = fx.undo.project().tracks.len();
    fx.click_style(0);
    assert!(ui.get_drum_gen_open(), "预听必须留窗");
    let project = fx.undo.project();
    assert_eq!(
        project.tracks.len(),
        tracks_before + 2,
        "选风格必须新建鼓轨 + 鼓总线，不得复用当前轨"
    );
    let drums: Vec<&TrackV3> = project
        .tracks
        .values()
        .filter(|track| track.kind == TrackKind::Midi)
        .collect();
    assert_eq!(drums.len(), 1, "新工程必须恰好新建一条 MIDI 鼓轨");
    let style0_name = format!("{} Drums", styles[0].name);
    assert_eq!(drums[0].name, style0_name, "轨名必须用真实预置名");
    assert_eq!(
        fx.label(),
        target_label_for(styles[0].name.as_str()),
        "说明必须与刚建出的轨名一致"
    );

    // 再选 style1：59dd3e0e2 已让预听草稿整批替换，说明刷新为新轨名。
    let previous_drum_id = drums[0].id;
    let tracks_before = project.tracks.len();
    fx.click_style(1);
    let after = fx.undo.project();
    assert_eq!(
        after.tracks.len(),
        tracks_before,
        "第二次预听要替换鼓轨与总线，草稿轨数保持不变"
    );
    assert!(
        !after.tracks.contains_key(&previous_drum_id),
        "旧草稿轨须移除"
    );
    let style1_name = format!("{} Drums", styles[1].name);
    assert!(
        after.tracks.values().any(|track| track.name == style1_name),
        "style1 必须建出 `{style1_name}`"
    );
    assert_eq!(
        fx.label(),
        target_label_for(styles[1].name.as_str()),
        "说明必须指向下一次将新建的轨名"
    );
}
