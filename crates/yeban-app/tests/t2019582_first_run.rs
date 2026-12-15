//! T-FIX-2019582 F1 / F8：首启引导补触发与第 6 步「左栏就是检查器」。
//!
//! - F1：`show_onboarding_if_first_launch` 原来只在启动时判一次，那时选择器还开着 ⇒ 必然
//!   返回 false，关掉选择器后无人再触发。现在由 `close_startup_chooser`（唯一关闭路径）
//!   补触发；已完成/不再显示者仍不触发。
//! - F8：第 6 步只说"看左边就是"，但 `toggle-inspector` 只切显隐，左栏可能停在浏览器页签。
//!   现在显隐与页签一起保证。
//!
//! 运行：`cargo test -p yeban-app --features ui-test-port --test t2019582_first_run`

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

const WINDOW: Size = Size::new(1600, 1000);

/// 环境变量与 settings 缓存都是进程级的，三个用例必须串行（否则互相踩）。
static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    GATE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 全新配置：把引导状态文件指到临时路径，避免读到本机真实状态。
fn fresh_state_file(tag: &str) -> std::path::PathBuf {
    let path =
        std::env::temp_dir().join(format!("yeban-t2019582-{tag}-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);
    // settings 才是帮助状态的事实源：每例给独立 settings 文件，
    // 否则「已完成」用例先跑会把 finished 写进共享 settings 污染本例（用例顺序不定）。
    let settings_path = std::env::temp_dir().join(format!(
        "yeban-t2019582-{tag}-settings-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&settings_path);
    // SAFETY: 测试进程内串行使用；环境变量在创建窗口之前设置。
    unsafe {
        std::env::set_var("YEBAN_ONBOARDING_FILE", &path);
        std::env::set_var("YEBAN_SETTINGS_PATH", &settings_path);
    }
    path
}

fn build_port() -> LivePort<MainWindow> {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口")
}

/// F1 绿：首启把选择器关掉之后，引导第 1 步必须自己出现。
#[test]
fn closing_first_run_chooser_triggers_onboarding() {
    let _gate = serial();
    let state = fresh_state_file("first");
    let port = build_port();
    {
        let ui = port.ui();
        host::open_startup_chooser(ui);
        assert!(ui.get_startup_chooser_open(), "选择器应已打开");
        assert!(
            !ui.get_onboarding_open(),
            "选择器还开着时不该同时弹引导（原口径）"
        );
        host::close_startup_chooser(ui);
        assert!(!ui.get_startup_chooser_open(), "选择器应已关闭");
        assert!(
            ui.get_onboarding_open(),
            "首启关掉选择器后必须自动进入引导；状态文件 {:?}",
            state
        );
        assert_eq!(ui.get_onboarding_step_index(), 0, "必须停在第一步");
    }
    let _ = std::fs::remove_file(&state);
}

/// F1 绿（反例）：已经完成/不再显示的配置，关选择器后**不得**再弹。
#[test]
fn finished_first_run_does_not_pop_onboarding() {
    let _gate = serial();
    let state = fresh_state_file("finished");
    // `help_state::load` 以 settings 的 `help` 键为准，所以"第二次启动"要在 settings 里落已完成。
    let settings_path = std::env::temp_dir().join(format!(
        "yeban-t2019582-settings-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&settings_path);
    // SAFETY: 测试进程内串行使用。
    unsafe { std::env::set_var("YEBAN_SETTINGS_PATH", &settings_path) };
    let finished = yeban_app::help_state::HelpState {
        onboarding_finished: true,
        ..Default::default()
    };
    yeban_app::help_state::save(&finished).expect("写入已完成状态");
    let port = build_port();
    {
        let ui = port.ui();
        host::open_startup_chooser(ui);
        host::close_startup_chooser(ui);
        assert!(
            !ui.get_onboarding_open(),
            "已完成的用户二次启动不该再弹引导"
        );
    }
    let _ = std::fs::remove_file(&state);
}

/// F8 绿：应用第 6 步（ensure_inspector）后，左栏必须打开且停在检查器页签。
#[test]
fn inspector_step_really_shows_the_inspector_tab() {
    let _gate = serial();
    let state = fresh_state_file("inspector");
    let port = build_port();
    {
        let ui = port.ui();
        ui.set_show_left_inspector(false);
        ui.set_left_panel_tab("browser".into());
        yeban_app::help::open_onboarding(ui);
        let steps = usize::try_from(ui.get_onboarding_step_count()).unwrap_or(0);
        assert!(steps >= 6, "导览至少要 6 步，实际 {steps}");
        // 检查器那步是倒数第二步（最后一步是「导览结束」）。
        yeban_app::help::apply_onboarding_step(ui, steps - 2);
        assert!(ui.get_show_left_inspector(), "第 6 步必须把左栏打开");
        assert_eq!(
            ui.get_left_panel_tab(),
            "inspector",
            "左栏必须真停在检查器页签，而不是只说'看左边'"
        );
    }
    let _ = std::fs::remove_file(&state);
}
