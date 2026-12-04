//! T-FIX-2005427：步进网格的**宿主接线**判据。
//!
//! 在真实 Tier-1 窗口里走完整路径：生成 loop → 打开步进网格 → 开关一格 → 工程音符数
//! 真的变化 → 撤销恢复。⛔ 不直接调用模型函数来冒充“界面可达”。

use std::cell::RefCell;
use std::rc::Rc;

use slint::Model;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ClipContent;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

const WINDOW: Size = Size::new(1440, 900);
const NOW_MS: u64 = 1_700_000_000_000;

fn total_notes(port: &UndoPort) -> usize {
    let project = port.try_project().expect("活跃工程");
    project
        .clip_pool
        .values()
        .map(|entry| match &entry.content {
            ClipContent::Midi { notes } => notes.len(),
            ClipContent::Audio { .. } => 0,
        })
        .sum()
}

#[test]
fn pattern_grid_toggle_reaches_project_and_undo_restores() {
    let project = filled_project();
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<drum-pattern-ui>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let view = Rc::new(RefCell::new(view));
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view.borrow(), &scene)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口");
    host::wire_drum_gen_dialog(live.ui(), Some(Rc::clone(&undo)));
    host::wire_undo(live.ui(), &undo);
    host::apply_language(live.ui(), yeban_app::cli::Language::ZhCn);

    let ui = live.ui();
    ui.invoke_open_drum_gen();
    ui.set_drum_gen_style_index(0);
    ui.set_drum_gen_loop_index(1);
    ui.set_drum_gen_bars("2".into());
    ui.set_drum_gen_seed("7".into());
    ui.set_drum_gen_fill(false);
    let before = total_notes(&undo);
    ui.invoke_apply_drum_gen();
    assert!(
        total_notes(&undo) > before,
        "生成按钮必须真的往工程里落一条 MIDI 片段"
    );

    ui.invoke_open_drum_pattern();
    assert!(ui.get_drum_pattern_open(), "步进网格必须真的打开");
    let rows = ui.get_drum_pattern_rows();
    assert!(rows.row_count() > 0, "生成 loop 后网格必须有鼓道行");
    let row = rows.row_data(0).expect("第一行");
    let step = row
        .steps
        .iter()
        .position(|on| !on)
        .expect("两小节生成 loop 至少有一个空步");
    let count_before_toggle = total_notes(&undo);
    ui.invoke_drum_pattern_step_toggle(row.gm_key, 0, i32::try_from(step).expect("step"), true);
    assert_eq!(
        total_notes(&undo),
        count_before_toggle + 1,
        "UI 开关一格必须真的写进工程片段"
    );
    assert!(ui.get_drum_pattern_error().is_empty(), "合法编辑不该报错");

    ui.invoke_undo_step();
    assert_eq!(
        total_notes(&undo),
        count_before_toggle,
        "撤销必须删掉刚开的步"
    );
    let rows_after_undo = ui.get_drum_pattern_rows();
    let row_after_undo = rows_after_undo.row_data(0).expect("第一行");
    assert!(
        !row_after_undo.steps.row_data(step).unwrap_or(true),
        "撤销后网格必须刷回该步为关，而不是留着撤销前的旧格子"
    );
}
