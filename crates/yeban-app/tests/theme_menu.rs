//! T-FIX-2003158：主题必须能从系统菜单「设置 → 主题」在运行期切换并写回设置。
use slint::ComponentHandle as _;

use yeban_app::bridge::ViewState;
use yeban_app::cli::Theme;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::{ThemeState, YebanTheme};
use yeban_model::samples::filled_project;

const APP: &str = include_str!("../ui/app.slint");
const SETTINGS: &str = include_str!("../src/settings.rs");
const HOST: &str = include_str!("../src/host.rs");
const MAIN: &str = include_str!("../src/main.rs");

#[test]
fn settings_menu_exposes_all_eight_themes_and_theme_callback() {
    assert!(APP.contains("callback select-theme(string);"));
    assert!(APP.contains("title: @tr(\"主题\")"));
    for name in Theme::ALL {
        let needle = format!("root.select-theme(\"{}\");", name.name());
        assert!(APP.contains(&needle), "主题菜单缺少 {needle}");
    }
    for needle in [
        "ThemeState.theme == YebanTheme.yeban",
        "ThemeState.theme == YebanTheme.brand",
        "ThemeState.theme == YebanTheme.inkmoor",
        "ThemeState.theme == YebanTheme.plume",
        "ThemeState.theme == YebanTheme.material",
        "ThemeState.theme == YebanTheme.fluent",
        "ThemeState.theme == YebanTheme.cupertino",
        "ThemeState.theme == YebanTheme.native",
    ] {
        assert!(APP.contains(needle), "主题菜单缺当前态 {needle}");
    }
    assert!(HOST.contains("ui.on_select_theme("), "宿主未接主题回调");
    assert!(HOST.contains("apply_theme_and_save"), "缺少应用+写回落点");
    assert!(SETTINGS.contains("resolve_startup_theme"), "缺少启动优先级");
    assert!(
        SETTINGS.contains("pub theme: Option<Theme>"),
        "设置缺 theme 字段"
    );
    assert!(
        MAIN.contains("theme_given.then_some(options.theme)")
            && MAIN.contains("resolve_startup_theme"),
        "启动必须按 CLI > 已存 > 默认选主题"
    );
}

#[test]
fn selecting_a_theme_applies_immediately_and_persists_it() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-2003158-theme-{}-{}",
        std::process::id(),
        yeban_model::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    // SAFETY: 本判据独占本测试进程，路径唯一，不与其他测试并行写环境。
    unsafe {
        std::env::set_var(
            yeban_app::settings::SETTINGS_PATH_ENV,
            dir.join("settings.json"),
        );
    }

    let project = filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let live = yeban_ui_test_port::render::LivePort::new(
        yeban_ui_test_port::Size::new(1440, 900),
        yeban_ui_test_port::port::Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 活窗口");
    let ui = live.ui();

    ui.invoke_select_theme("inkmoor".into());
    assert_eq!(
        ui.global::<ThemeState<'_>>().get_theme(),
        YebanTheme::Inkmoor,
        "菜单选择必须立即改变 ThemeState"
    );
    assert_eq!(
        yeban_app::settings::load().theme,
        Some(Theme::InkMoor),
        "菜单选择必须写回设置"
    );

    ui.invoke_select_theme("no-such-theme".into());
    assert!(
        ui.get_module_status_text().contains("未知主题"),
        "非法主题必须响亮拒绝: {:?}",
        ui.get_module_status_text()
    );

    let _ = std::fs::remove_dir_all(dir);
}
