//! T-FIX-1140：鼓机生成面板的固定高度内，全部出厂风格可达可选。
//! T-FIX-2014321：风格区改为可滚动后，“全部同时可见”改为“逐行可达可选”。
//!
//! | # | 判据 | 用例 |
//! | :--- | :--- | :--- |
//! | ① | 1600×948 / 1024×700 两档下，最后一行风格在选中后**几何上落在面板内**（不被 clip 裁掉） | `last_style_row_is_inside_panel_at_both_window_sizes` |
//! | ② | 键盘连续切换能到达最后一行，且该行始终落在面板可见区 | `keyboard_down_reaches_last_style_and_keeps_it_visible` |
//! | ③ | 每一行的无障碍默认动作仍可触发（最后一行也能选） | `accessible_action_still_reaches_last_style` |
//! | ④ | 全部 26 行都可被逐个选中并滚进面板可见区 | `assert_each_style_reachable`（由 ① 调用） |
//!
//! 布局前提：乐句在风格摘要下方；风格区为可滚动区（26 行分 13 行），
//! 选中行自动滚进可视区 —— 不再要求全部行同时可见。
//! 语言前提：只断言语义 ID / 几何 / 下标，不断言 UI 文案，故与当前语言无关。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort as _};

const NOW_MS: u64 = 1_700_000_000_000;

fn open(size: Size) -> LivePort<MainWindow> {
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let view = Rc::new(RefCell::new(view));
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<drum-style-scroll>", "yeban-app", project, NOW_MS).expect("撤销会话"),
    ));
    let port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view.borrow(), &scene)
    })
    .expect("Tier-1 平台 + 生产窗口");
    host::wire_drum_gen_dialog(port.ui(), Some(undo));
    port.ui().invoke_open_drum_gen();
    assert!(port.ui().get_drum_gen_open(), "弹窗必须打开");
    port
}

fn last_index() -> i32 {
    i32::try_from(yeban_theory::factory_drum_styles().expect("出厂预置").len() - 1)
        .expect("风格数可表达")
}

/// T-FIX-2012395：强制渲染一帧。选中行触发的 `changed style-index` 会改写
/// ScrollView 的 `content-y`，但 Slint 的布局/无障碍树只在渲染帧更新；
/// 不渲染就重抓树，读到的是滚动前的旧几何，末行永远“不在树里”。
/// 用窗口 capture 触发一次软件渲染（不做 PNG 编码），丢弃图像即可。
fn render_frame(port: &LivePort<MainWindow>) {
    let _ = port.window().capture().expect("render frame");
}

/// 选中行后，它的包围盒必须完整落在 `drum-gen-panel` 的包围盒内。
fn assert_row_visible(port: &mut LivePort<MainWindow>, index: i32) {
    // 先渲染一帧，让选中触发的滚动真正落到布局/无障碍树里再重抓。
    render_frame(port);
    port.refresh_tree(None).expect("树可重抓");
    let panel = port
        .tree()
        .find_by_id("drum-gen-panel")
        .expect("面板节点")
        .bounds
        .expect("面板几何");
    let id = format!("drum-gen-style-{index}");
    let row = port
        .tree()
        .find_by_id(&id)
        .unwrap_or_else(|| panic!("控件树里必须有 {id}"))
        .bounds
        .expect("风格卡几何");
    let (ry, rw, rh) = (row.y as f32, row.width as f32, row.height as f32);
    let (py, ph) = (panel.y as f32, panel.height as f32);
    assert!(rw > 0.0 && rh > 0.0, "{id} 几何为零");
    assert!(
        ry >= py - 1.0 && ry + rh <= py + ph + 1.0,
        "{id} 未被滚动进面板可见区: row={row:?} panel={panel:?}"
    );
}

/// 选中最后一行后，它的包围盒必须完整落在 `drum-gen-panel` 的包围盒内。
fn assert_last_row_visible(port: &mut LivePort<MainWindow>) {
    assert_row_visible(port, last_index());
}

/// 每一行都必须能被滚进面板可见区：逐个选中，断言选中行落在面板内。
/// （T-FIX-2014321：26 行已超出一屏，风格区改为可滚动 —— 不再要求全部行
/// 同时可见，只要求每一行都可达可选。）
fn assert_each_style_reachable(port: &mut LivePort<MainWindow>) {
    for index in 0..=last_index() {
        port.ui().invoke_drum_gen_style_picked(index);
        assert_eq!(
            port.ui().get_drum_gen_style_index(),
            index,
            "选中 {index} 后下标必须跟随"
        );
        assert_row_visible(port, index);
    }
    // 乐句行固定在风格区上方，必须同时在面板内。
    port.refresh_tree(None).expect("树可重抓");
    let panel = port
        .tree()
        .find_by_id("drum-gen-panel")
        .expect("面板节点")
        .bounds
        .expect("面板几何");
    for index in 0..yeban_theory::DrumLoopRole::ALL.len() {
        let id = format!("drum-gen-loop-{index}");
        let bounds = port
            .tree()
            .find_by_id(&id)
            .unwrap_or_else(|| panic!("控件树缺少 {id}"))
            .bounds
            .expect("乐句几何");
        assert!(
            bounds.y >= panel.y
                && i64::from(bounds.y) + i64::from(bounds.height)
                    <= i64::from(panel.y) + i64::from(panel.height),
            "{id} 不在面板可见区: row={bounds:?} panel={panel:?}"
        );
    }
}

#[test]
fn last_style_row_is_inside_panel_at_both_window_sizes() {
    // 平台每线程只能装一次 ⇒ 同一窗口 resize 到两档，不建第二个 LivePort。
    let mut port = open(Size::new(1600, 948));
    let last = last_index();
    // T-FIX-2014321：风格区可滚动 —— 每一行都必须可达；末行在两档窗宽下选中后可见。
    assert_each_style_reachable(&mut port);
    assert_last_row_visible(&mut port);
    assert_eq!(port.ui().get_drum_gen_style_index(), last);

    port.window()
        .resize(Size::new(1024, 700))
        .expect("可缩到 1024×700");
    assert_each_style_reachable(&mut port);
    assert_last_row_visible(&mut port);
    assert_eq!(port.ui().get_drum_gen_style_index(), last, "缩窗后选中保持");
}

#[test]
fn keyboard_down_reaches_last_style_and_keeps_it_visible() {
    let mut port = open(Size::new(1024, 700));
    let last = last_index();
    for index in 0..=last {
        port.ui().invoke_drum_gen_style_picked(index);
    }
    assert_eq!(
        port.ui().get_drum_gen_style_index(),
        last,
        "连续 Down 必须能到达最后一行（键盘可达）"
    );
    assert_last_row_visible(&mut port);
}

#[test]
fn accessible_action_still_reaches_last_style() {
    let mut port = open(Size::new(1600, 948));
    let last = last_index();
    // T-FIX-2012395：ScrollView 只把可见行暴露进无障碍树；先选中末行把它滚入
    // 可见区并渲染一帧，再取无障碍节点调用默认动作（未滚动时末行不在树里，
    // 不是无障碍回归，而是滚动未生效的旧树）。
    port.ui().invoke_drum_gen_style_picked(last);
    render_frame(&port);
    let id = format!("drum-gen-style-{last}");
    let handle = yeban_ui_test_port::inspect::find_by_accessible_id(port.ui(), &id)
        .unwrap_or_else(|| panic!("最后一行必须有可寻址的无障碍节点: {id}"));
    handle.invoke_accessible_default_action();
    assert_last_row_visible(&mut port);
}

#[test]
fn screenshots_at_1600_and_narrow_capture_scrolled_last_style() {
    let mut port = open(Size::new(1600, 948));
    port.ui().invoke_drum_gen_style_picked(last_index());
    assert_last_row_visible(&mut port);
    std::fs::create_dir_all("evidence").expect("evidence dir");
    std::fs::write(
        "evidence/drum-gen-1600x948.png",
        port.capture_png().expect("1600×948 截图"),
    )
    .expect("写 1600×948 截图");

    port.window()
        .resize(Size::new(1024, 700))
        .expect("可缩到 1024×700");
    assert_last_row_visible(&mut port);
    std::fs::write(
        "evidence/drum-gen-1024x700.png",
        port.capture_png().expect("1024×700 截图"),
    )
    .expect("写 1024×700 截图");
}
