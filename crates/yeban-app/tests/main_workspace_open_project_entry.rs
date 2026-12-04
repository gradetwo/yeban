//! T-FIX-1158：默认主工作区必须有可见、可寻址、可点的「打开工程」入口。
//!
//! 旧入口 `module-open-project-button` 住在 `MixerConsole`，而 `app.slint` 的
//! `ConsoleTabs` 仍是 `if false`；默认主工作区（走带项栏 + 编曲区）只有打开
//! 回调、加载行和启动页入口。本单在活顶栏 `TransportHeaderBar` 加
//! `transport-open-project-button`，点击 / 无障碍默认动作都走 MainWindow 既有的
//! `open-project` 回调（与启动选择器 / 原生菜单同一落点），不新造打开链。
//!
//! 判据：
//! 1. 活窗口默认面控件树里能找到该 ID（隐藏/离屏不进树，找到即证明在场可见）；
//! 2. 它的无障碍默认动作真的触发 `host::wire_open_project` 的 `choose_open`；
//! 3. 源码里指针点击与无障碍默认动作共用 `root.open-project()`（同源）；
//! 4. 窄窗溢出档仍可达，不靠切 Tab / 命令面板 / 原生菜单。

#![allow(unused)]
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::file_picker::{FilePicker, PickerRequest};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::render::Tier1Window;

const NOW_MS: u64 = 1_700_000_000_000;
const OPEN_ID: &str = "transport-open-project-button";

struct SpyPicker {
    calls: RefCell<usize>,
}

impl FilePicker for SpyPicker {
    fn choose_open(&self, _: &PickerRequest) -> Option<PathBuf> {
        *self.calls.borrow_mut() += 1;
        // 故意取消：本判据只证"点击进入既有打开流程"，不依赖成功换工程。
        None
    }
    fn choose_save(&self, _: &PickerRequest) -> Option<PathBuf> {
        None
    }
}

#[test]
fn default_main_workspace_has_a_clickable_open_project_entry() {
    let _tier1 = Tier1Window::install(Size::new(1440, 900)).expect("装 Tier-1 无头平台");
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("生产窗口");

    let picker = Rc::new(SpyPicker {
        calls: RefCell::new(0),
    });
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<主工作区打开工程>", "yeban-app", project, NOW_MS)
            .expect("打开撤销会话"),
    ));
    let after: host::OpenProjectAfter = Rc::new(|_, _, _| Ok(()));
    let runtime = Rc::new(host::PortOpenProject {
        port,
        production: None,
        quanta: 0,
        after,
    });
    let picker_dyn: Rc<dyn FilePicker> = picker.clone();
    let _state = host::wire_open_project(&ui, picker_dyn, runtime, false, None);

    // ① 默认主工作区可见面（不切 Tab）里存在入口。
    let handle = find_by_accessible_id(&ui, OPEN_ID)
        .unwrap_or_else(|| panic!("默认主工作区控件树必须含 `{OPEN_ID}`（修复前没有 ⇒ 红对照）"));

    // ② 无障碍默认动作真的进入既有打开流程（假 picker 的 choose_open 被调用）。
    let before = *picker.calls.borrow();
    handle.invoke_accessible_default_action();
    slint::platform::update_timers_and_animations();
    let after = *picker.calls.borrow();
    assert_eq!(
        after,
        before + 1,
        "入口必须触发 open-project 流程（choose_open {before} -> {after}）"
    );

    // ③ 指针点击与无障碍默认动作同源；按钮不能只接一侧。
    let bar = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/transport_bar.slint"),
    )
    .expect("读 transport_bar.slint");
    let a11y_line = bar
        .lines()
        .find(|line| {
            line.contains("accessible-action-default") && line.contains("root.open-project()")
        })
        .expect("打开工程按钮的无障碍默认动作必须走 root.open-project()");
    let click_line = bar
        .lines()
        .find(|line| line.contains("clicked") && line.contains("root.open-project()"))
        .expect("打开工程按钮的指针点击必须走 root.open-project()");
    assert!(
        a11y_line.contains("root.open-project()") && click_line.contains("root.open-project()"),
        "指针点击与无障碍默认动作必须共用 root.open-project()"
    );

    // ④ 窄窗溢出档仍可达；入口不依赖 Tab / 命令面板 / 原生菜单。
    ui.set_transport_overflow(true);
    assert!(
        find_by_accessible_id(&ui, OPEN_ID).is_some(),
        "窄窗溢出档打开工程入口仍须可达"
    );
}
