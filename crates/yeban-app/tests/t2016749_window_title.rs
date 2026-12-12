//! T-FIX-2016749 判据（ISS-MXJ69FC9-2F339B）：另存为 / 打开工程后窗口标题
//! 必须指向当前文件，且下一次全量投影不得把标题刷回工程标题。
//!
//! 旧行为：`apply_save_outcome` 只在首次保存（`was_unnamed`）时改标题，
//! 打开路径只写保存格；投影又无条件把 `view.title` 写回窗口标题，于是
//! save-02/save-03 与打开 save-01 后标题都停在「夜半 Yeban」。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::save_action::SaveOutcome;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

struct Harness {
    port: LivePort<MainWindow>,
    view: ViewState,
    _production: Rc<RefCell<ProductionLoop>>,
}

fn setup() -> Harness {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let production = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("生产环启动"),
    ));
    yeban_app::autosave::set_current_target(None);
    Harness {
        port,
        view,
        _production: production,
    }
}

fn saved(path: &str) -> SaveOutcome {
    SaveOutcome::Saved {
        path: PathBuf::from(path),
        bytes: 1024,
        by_authority: false,
        missing: Vec::new(),
        warning: None,
    }
}

#[test]
fn save_as_and_open_titles_survive_reprojection() {
    let h = setup();
    let ui = h.port.ui();
    assert_eq!(ui.get_window_title().as_str(), h.view.title.as_str());

    // 首次保存 save-01（旧行为本就正确，保持不变）。
    host::apply_save_outcome(ui, &saved("/tmp/yeban-t2016749/save-01.yeban"), true);
    yeban_app::autosave::set_current_target(Some(PathBuf::from(
        "/tmp/yeban-t2016749/save-01.yeban",
    )));
    assert_eq!(ui.get_window_title().as_str(), "save-01");
    host::apply_view(ui, &h.view, 1600.0, 0.0);
    assert_eq!(
        ui.get_window_title().as_str(),
        "save-01",
        "投影不得把标题刷回工程标题"
    );

    // 再另存为 save-02 / save-03：标题立即跟随新文件名。
    for name in ["save-02", "save-03"] {
        let path = format!("/tmp/yeban-t2016749/{name}.yeban");
        host::apply_save_outcome(ui, &saved(&path), true);
        yeban_app::autosave::set_current_target(Some(PathBuf::from(&path)));
        assert_eq!(ui.get_window_title().as_str(), name);
        host::apply_view(ui, &h.view, 1600.0, 0.0);
        assert_eq!(ui.get_window_title().as_str(), name);
    }

    // 打开另一工程：标题与落点一起切换，不误认上一文件。
    host::apply_opened_project_save_status(
        ui,
        Some(std::path::Path::new("/tmp/yeban-t2016749/save-01.yeban")),
    );
    assert_eq!(ui.get_window_title().as_str(), "save-01");
    host::apply_view(ui, &h.view, 1600.0, 0.0);
    assert_eq!(ui.get_window_title().as_str(), "save-01");

    // 新建无落点工程：标题回落工程标题，不残留上一文件名。
    host::apply_opened_project_save_status(ui, None);
    host::apply_view(ui, &h.view, 1600.0, 0.0);
    assert_eq!(ui.get_window_title().as_str(), h.view.title.as_str());
    yeban_app::autosave::set_current_target(None);
}

#[test]
fn explicit_rename_title_wins_until_project_switch() {
    let h = setup();
    let ui = h.port.ui();
    yeban_app::autosave::set_current_target(Some(PathBuf::from(
        "/tmp/yeban-t2016749/save-01.yeban",
    )));
    ui.set_project_title_explicit(true);
    host::apply_view(ui, &h.view, 1600.0, 0.0);
    assert_eq!(
        ui.get_window_title().as_str(),
        h.view.title.as_str(),
        "显式重命名标题不被文件名覆盖"
    );

    // 换工程后显式标记作废，标题指向所开文件。
    host::apply_opened_project_save_status(
        ui,
        Some(std::path::Path::new("/tmp/yeban-t2016749/other.yeban")),
    );
    assert!(!ui.get_project_title_explicit());
    assert_eq!(ui.get_window_title().as_str(), "other");
    host::apply_view(ui, &h.view, 1600.0, 0.0);
    assert_eq!(ui.get_window_title().as_str(), "other");
    yeban_app::autosave::set_current_target(None);
}
