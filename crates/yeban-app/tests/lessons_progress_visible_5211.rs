//! T-FIX-2005211 / T-FIX-2005993：课程进度随真实工程编辑与卷帘落笔即时刷新；小窗口下操作按钮不被裁切。

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;

use yeban_app::bridge::ViewState;
use yeban_app::help;
use yeban_app::host;
use yeban_app::lessons;
use yeban_app::scene::DemoScene;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::{Permission, UiTestPort as _};
use yeban_ui_test_port::render::LivePort;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct StatePathEnv {
    previous_settings: Option<std::ffi::OsString>,
    previous_help: Option<std::ffi::OsString>,
}

impl StatePathEnv {
    fn set(settings_path: &Path, help_path: &Path) -> Self {
        let previous_settings = std::env::var_os(yeban_app::settings::SETTINGS_PATH_ENV);
        let previous_help = std::env::var_os(yeban_app::help_state::HELP_STATE_PATH_ENV);
        // SAFETY: caller holds ENV_LOCK; no other thread in this test binary reads these.
        unsafe {
            std::env::set_var(yeban_app::settings::SETTINGS_PATH_ENV, settings_path);
            std::env::set_var(yeban_app::help_state::HELP_STATE_PATH_ENV, help_path);
        }
        Self {
            previous_settings,
            previous_help,
        }
    }
}

impl Drop for StatePathEnv {
    fn drop(&mut self) {
        // SAFETY: the guard drops before ENV_LOCK is released.
        unsafe {
            match &self.previous_settings {
                Some(value) => std::env::set_var(yeban_app::settings::SETTINGS_PATH_ENV, value),
                None => std::env::remove_var(yeban_app::settings::SETTINGS_PATH_ENV),
            }
            match &self.previous_help {
                Some(value) => std::env::set_var(yeban_app::help_state::HELP_STATE_PATH_ENV, value),
                None => std::env::remove_var(yeban_app::help_state::HELP_STATE_PATH_ENV),
            }
        }
    }
}

fn temp_paths(tag: &str) -> (PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!("yeban-lesson-5211-{tag}-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&base);
    (base.join("settings.json"), base.join("help-state.json"))
}

fn build_ui(
    project: &yeban_model::project::YebanProjectV1,
    size: Size,
) -> LivePort<yeban_app::ui::MainWindow> {
    let view = ViewState::from_project(project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 1)
    })
    .expect("Tier-1 课程窗口")
}

fn undo_for(project: &yeban_model::project::YebanProjectV1) -> yeban_app::undo::UndoPort {
    yeban_app::undo::UndoPort::new(
        yeban_app::undo::UndoSession::open(
            "<lesson-5211>",
            "yeban-app",
            project.clone(),
            1_700_000_000_000,
        )
        .expect("撤销会话必须能打开"),
    )
}

/// 修复前：`apply_active_lesson` 只在打开面板 / 点检查时调用；工程提交后
/// 「实测进度」一直停在 0。这里直接提交一条真实建轨操作，再按生产漏斗刷新。
#[test]
fn lesson_progress_follows_a_real_project_edit() {
    let _guard = ENV_LOCK.lock().expect("env 锁");
    let (settings_path, help_path) = temp_paths("progress");
    let _env = StatePathEnv::set(&settings_path, &help_path);

    let project = filled_project();
    let undo = Rc::new(undo_for(&project));
    let mut port = build_ui(&project, Size::new(1440, 900));
    port.window().capture().expect("渲染一帧");
    port.refresh_tree(None).expect("抓课程控件树");

    let lesson_id = lessons::catalog()[0].id.clone();
    help::open_lessons(port.ui(), &undo);
    help::start_lesson(port.ui(), &undo, &lesson_id);
    port.refresh_tree(None).expect("开课后重抓控件树");

    let before = port.ui().get_lesson_step_progress().to_string();
    assert!(
        before.contains("0 条"),
        "开课基线应先显示 0 条新轨，实得 {before:?}"
    );

    host::wire_track_strip(port.ui(), &undo);
    // 走真实建轨回调：提交 + 统一重投影都在这条生产路径里。
    port.ui().invoke_track_create_midi();
    port.refresh_tree(None).expect("提交后重抓控件树");

    let after = port.ui().get_lesson_step_progress().to_string();
    assert!(
        after.contains("1 条"),
        "落笔/建轨后进度必须即时变成 1 条，实得 {after:?}"
    );
    assert_ne!(before, after, "进度读数必须随工程编辑变化");
}

/// 修复前：上课视图是普通 `VerticalLayout`，正文把按钮推到抽屉底边外。
/// 小窗口（900×360）下检查与返回按钮都必须完整落在抽屉矩形内。
#[test]
fn lesson_action_buttons_stay_inside_the_drawer_at_small_size() {
    let _guard = ENV_LOCK.lock().expect("env 锁");
    let (settings_path, help_path) = temp_paths("small");
    let _env = StatePathEnv::set(&settings_path, &help_path);

    let project = filled_project();
    let undo = Rc::new(undo_for(&project));
    let mut port = build_ui(&project, Size::new(900, 360));
    port.window().capture().expect("渲染一帧");

    let lesson_id = lessons::catalog()[0].id.clone();
    help::open_lessons(port.ui(), &undo);
    help::start_lesson(port.ui(), &undo, &lesson_id);
    port.refresh_tree(None).expect("抓小窗口控件树");

    let drawer = port
        .tree()
        .find_by_id("lessons-drawer")
        .and_then(|node| node.bounds)
        .expect("课程抽屉必须有几何");
    for id in ["lesson-check-step-button", "lesson-exit-button"] {
        let button = port
            .tree()
            .find_by_id(id)
            .and_then(|node| node.bounds)
            .unwrap_or_else(|| panic!("{id} 必须在活树里有几何"));
        let button_top = button.y as f32;
        let button_bottom = button_top + button.height as f32;
        let drawer_top = drawer.y as f32;
        let drawer_bottom = drawer_top + drawer.height as f32;
        assert!(
            button_top >= drawer_top - 0.5,
            "{id} 顶边 {button_top} 不得越过抽屉顶边 {drawer_top}"
        );
        assert!(
            button_bottom <= drawer_bottom + 0.5,
            "{id} 底边 {button_bottom} 必须完整落在抽屉底边 {drawer_bottom} 内"
        );
    }
}

/// 落笔走的是 `install_roll_click` -> `reproject_roll`，**不经过** `refresh_undo_window`。
/// 在活窗口中走完前两步进入「写出前四个音」，在卷帘落下一个音符，验证 `reproject_roll`
/// 立即把课程进度从 0/4 刷新为 1/4。
#[test]
fn lesson_progress_follows_piano_roll_note_edit() {
    let _guard = ENV_LOCK.lock().expect("env 锁");
    let (settings_path, help_path) = temp_paths("roll-note");
    let _env = StatePathEnv::set(&settings_path, &help_path);

    let project = filled_project();
    let undo = Rc::new(undo_for(&project));
    let port = build_ui(&project, Size::new(1440, 900));
    port.window().capture().expect("渲染一帧");

    let lesson_id = lessons::catalog()[0].id.clone();
    help::open_lessons(port.ui(), &undo);
    help::start_lesson(port.ui(), &undo, &lesson_id);

    // 第 1 步：新建 MIDI 轨，并推进到第 2 步。
    host::wire_track_strip(port.ui(), &undo);
    port.ui().invoke_track_create_midi();
    help::check_current_step(port.ui(), &undo);

    // 第 2 步：在新轨上建一个 MIDI 片段，并推进到第 3 步（first-notes：写出前四个音）。
    host::wire_clip_create(port.ui(), &undo);
    port.ui().invoke_clip_create();
    help::check_current_step(port.ui(), &undo);

    let before = port.ui().get_lesson_step_progress().to_string();
    assert!(
        before.contains("0/4"),
        "进入落笔步骤后基线进度应为 0/4，实得 {before:?}"
    );

    // 第 3 步：经真实卷帘双击落笔（走 `install_roll_click` -> `reproject_roll`，不经 `refresh_undo_window`）。
    host::wire_roll_edit(port.ui(), &undo);
    port.ui().invoke_double_clicked(200.0, 200.0);

    let after = port.ui().get_lesson_step_progress().to_string();
    assert!(
        after.contains("1/4"),
        "卷帘落笔后 `reproject_roll` 必须立即把课程进度刷新到 1/4，实得 {after:?}"
    );
    assert_ne!(before, after, "卷帘落笔后课程进度读数必须变化");
}
