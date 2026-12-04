//! T-FIX-2005566（WIN-185 D-185-02 的跨工程半边）：换工程必须清会话态。
//!
//! 循环区间、主选中片段与右侧检查器区域卡都不随工程保存。修前打开 B 时
//! `open_archive_runtime` 只换投影与会话，不碰这三类属性 ⇒ A 设的循环带继续画在
//! B 上、B 的检查器仍显示 A 的片段标题。本判据在一个活窗口里先人为写满 A 的会话态，
//! 再打开 B，断言三类属性全部回到 `app.slint` 的出厂空态。
//!
//! `slint::platform::set_platform` 是线程局部的，Tier-1 每线程只能装一次 ⇒ 本二进制
//! 只放一个 GUI `#[test]`。

use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_model::container::ProjectArchive;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::render::Tier1Window;

const NOW_MS: u64 = 1_700_000_000_000;

fn archive(project: YebanProjectV1) -> ProjectArchive {
    ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: Vec::new(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    }
}

#[test]
fn a_project_switch_clears_loop_range_selected_clip_and_region_card() {
    let tier1 = Tier1Window::install(Size::new(1440, 900)).expect("Tier-1 平台");
    let a = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&a).expect("投影 A");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 1).expect("窗口");
    tier1.resize(Size::new(1440, 900)).expect("resize");

    let port = Rc::new(UndoPort::new(
        UndoSession::open("<2005566-a>", "yeban-app", a, NOW_MS).expect("会话 A"),
    ));
    let opener = host::PortOpenProject {
        port: Rc::clone(&port),
        production: None,
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    };

    // A 上人为造出“用户确实设过”的会话态：循环带 1920..3840、选中一个旧片段、
    // 检查器里有标题/明细/计数。这些都不在工程里，唯一正确的跨工程处置是清空。
    ui.set_cycle_enabled(true);
    ui.set_cycle_start_ticks(1920);
    ui.set_cycle_end_ticks(3840);
    ui.set_cycle_range_readout("1920 - 3840".into());
    ui.set_selected_clip_ulid("01J8ZQ000000000000000000A0".into());
    ui.set_selected_note_count(7);
    ui.set_has_region(true);
    ui.set_region_title("A 的旧片段".into());
    ui.set_region_detail("A 的旧明细".into());
    ui.set_region_count(7);

    opener
        .open_archive_runtime(
            &ui,
            "<2005566-b>",
            archive(yeban_model::samples::filled_project()),
            None,
            None,
        )
        .expect("运行中换工程 B");

    // ① 循环区间回到出厂态（关、0..0、“—”）。
    assert!(!ui.get_cycle_enabled(), "换工程后循环开关必须关");
    assert_eq!(ui.get_cycle_start_ticks(), 0, "循环起点必须清零");
    assert_eq!(ui.get_cycle_end_ticks(), 0, "循环终点必须清零");
    assert_eq!(
        ui.get_cycle_range_readout().as_str(),
        "—",
        "循环读数必须回到未设置态"
    );

    // ② 选中片段 / 音符身份必须消失，旧身份不能继续被 B 的检查器当活对象。
    assert!(
        ui.get_selected_clip_ulid().is_empty(),
        "换工程后主选中片段必须清空"
    );
    assert_eq!(ui.get_selected_note_count(), 0, "选中音符计数必须归零");
    assert_eq!(
        ui.get_selected_clip_ulids().row_count(),
        0,
        "多选片段列表必须清空"
    );

    // ③ 检查器区域卡回到“未选中片段”的空态。
    assert!(!ui.get_has_region(), "换工程后检查器不得声称有选中片段");
    assert!(
        ui.get_region_title().is_empty(),
        "旧片段标题必须消失: {:?}",
        ui.get_region_title()
    );
    assert!(
        ui.get_region_detail().is_empty(),
        "旧片段明细必须消失: {:?}",
        ui.get_region_detail()
    );
    assert_eq!(ui.get_region_count(), 0, "旧片段计数必须归零");
}
