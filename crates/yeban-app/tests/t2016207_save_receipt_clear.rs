//! T-FIX-2016207 判据（ISS-MXGSCQU2-FA2F24）：保存完成后模块回执行不得停留在
//! 「正在后台保存工程…」。
//!
//! 为什么只测收尾点而不跑整条保存：保存完成走 `upgrade_in_event_loop`，而 Tier-1
//! 软件平台**没有事件循环**（实测打印「The Slint platform does not provide an event loop」），
//! 完成事件在无头侧永远送不到；能判的只有收尾函数本身。保存开始那条回执由
//! `announce_save_in_progress` 写入（与 `on_save_project` 用的是同一个函数）。
//!
//! 三条判据：
//! 1. `save_success_replaces_in_progress_receipt`：成功收尾 ⇒ 回执行变成
//!    「保存工程 完成：已写出 N 字节 → 路径」，不再含「正在后台保存」。
//! 2. `save_failure_replaces_in_progress_receipt`：失败收尾 ⇒ 「保存工程 失败：…」，
//!    `module-status-succeeded=false`。
//! 3. `newer_receipt_during_save_is_not_clobbered`：保存期间别的流程写了更新的回执 ⇒
//!    收尾不得覆盖那条新回执（状态栏仍要更新）。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::save_action::{SaveFailureKind, SaveOutcome, SaveStage};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

struct Harness {
    port: LivePort<MainWindow>,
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
    Harness {
        port,
        _production: production,
    }
}

fn saved_outcome() -> SaveOutcome {
    SaveOutcome::Saved {
        path: PathBuf::from("/tmp/yeban-t2016207/kit.yeban"),
        bytes: 106_996,
        by_authority: false,
        missing: Vec::new(),
        warning: None,
    }
}

fn failed_outcome() -> SaveOutcome {
    SaveOutcome::Failed {
        stage: SaveStage::Local,
        kind: SaveFailureKind::Other,
        message: "磁盘只读（ro mount）".to_owned(),
    }
}

const IN_PROGRESS: &str = "正在后台保存工程：/tmp/yeban-t2016207/kit.yeban…";

#[test]
fn save_success_replaces_in_progress_receipt() {
    let h = setup();
    let ui = h.port.ui();
    host::announce_save_in_progress(ui, IN_PROGRESS);
    assert_eq!(ui.get_module_status_text().as_str(), IN_PROGRESS);

    host::apply_save_outcome(ui, &saved_outcome(), false);
    let receipt = ui.get_module_status_text().to_string();
    println!(
        "success: receipt={receipt} save_status={} succeeded={} progress={}",
        ui.get_save_status(),
        ui.get_module_status_succeeded(),
        ui.get_module_status_progress()
    );
    assert!(
        !receipt.contains("正在后台保存"),
        "保存完成后回执行不得停留在「正在后台保存」，实测 {receipt}"
    );
    assert!(
        receipt.starts_with("保存工程 完成"),
        "回执行要说明结果，实测 {receipt}"
    );
    assert!(
        receipt.contains("106996 字节"),
        "回执行要带字节数，实测 {receipt}"
    );
    assert!(ui.get_module_status_succeeded(), "成功回执不得标记为失败");
    assert_eq!(ui.get_module_status_progress(), -1, "完成必须隐藏进度条");
}

#[test]
fn save_failure_replaces_in_progress_receipt() {
    let h = setup();
    let ui = h.port.ui();
    host::announce_save_in_progress(ui, IN_PROGRESS);

    host::apply_save_outcome(ui, &failed_outcome(), false);
    let receipt = ui.get_module_status_text().to_string();
    println!(
        "failure: receipt={receipt} save_status={} succeeded={}",
        ui.get_save_status(),
        ui.get_module_status_succeeded()
    );
    assert!(
        !receipt.contains("正在后台保存"),
        "保存失败后回执行也不得停留在「正在后台保存」，实测 {receipt}"
    );
    assert!(
        receipt.starts_with("保存工程 失败"),
        "失败回执行要说明失败，实测 {receipt}"
    );
    assert!(
        receipt.contains("磁盘只读"),
        "失败回执行要点名原因，实测 {receipt}"
    );
    assert!(!ui.get_module_status_succeeded(), "失败回执必须标记为失败");
}

#[test]
fn newer_receipt_during_save_is_not_clobbered() {
    let h = setup();
    let ui = h.port.ui();
    host::announce_save_in_progress(ui, IN_PROGRESS);
    // 保存期间别的流程写了更新的回执（这里用 SFZ 载入完成代表）。
    let newer = "SFZ 载入 完成：鼓组 12 个音区";
    ui.set_module_status_text(newer.into());
    ui.set_module_status_succeeded(true);

    host::apply_save_outcome(ui, &saved_outcome(), false);
    let receipt = ui.get_module_status_text().to_string();
    println!(
        "race: receipt={receipt} save_status={} progress={}",
        ui.get_save_status(),
        ui.get_module_status_progress()
    );
    assert_eq!(receipt, newer, "保存完成不得覆盖保存期间写下的新回执");
    assert!(
        ui.get_save_status().contains("已保存"),
        "状态栏保存格仍必须更新，实测 {}",
        ui.get_save_status()
    );
    assert_eq!(ui.get_module_status_progress(), -1, "进度条仍要清掉");
}
