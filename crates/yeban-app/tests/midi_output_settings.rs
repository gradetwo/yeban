//! **物理 MIDI 输出设置的最小 GUI 出口** —— 端到端判据
//! （`cargo test -p yeban-app --test midi_output_settings` 会跑它；
//! `--no-default-features` 腿另跑一次，见判据 ②）。
//!
//! ## 本文件要证的句子
//!
//! `crates/yeban-app/ui/dialogs/midi_output_settings_dialog.slint` 的对话框
//! **不是画上去的控件**：打开它真的枚举端口、点选真的打开输出会话、停用真的
//! 断开并清掉持久化；特性关着时它**响亮地说未启用**而不是静默消失。
//!
//! ## 判据
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ①（可寻址） | 对话框 + 状态行 + 刷新 / 停用 / 关闭共 5 个语义 ID 都在登记里，
//!   也在活窗口的运行时控件树里；打开对话框 ⇒ `midi-output-settings-open` 为真 |
//! | ②（**两腿**，与 `ui_module_actions.rs` 判据④同款） | `midi-output` 档 ⇒ 注入的假端口进列表、
//!   点选 ⇒ 状态行报 `MIDI 输出已连接：…`、会话持有端口名、持久化回调收到 `Some(名)`；
//!   `--no-default-features` 档 ⇒ 状态行点名 `feature-disabled` 且措辞里带
//!   `midi-output` 与 `--features midi-output`，`midi-output-available` 为假 |
//! | ③（停用是真的断开） | 点停用 ⇒ 状态行回到 `MIDI 输出已停用`、会话释放
//!   （`active_port()` 为 `None`）、持久化回调收到 `None` |
//!
//! ## 这条判据怎么变红
//!
//! - `.slint` 改了 / 删了任何一个 `accessible-id`，或 `elements.rs` 没跟上 ⇒ 判据 ① 红
//!   （`elements.rs` 的 `slint_accessible_ids_and_registry_cover_each_other` 会在
//!   **纯 Rust** 侧先红一次，两侧独立）；
//! - `midi_output::wire_with` 不装回调 / 装错 arm ⇒ 对话框打不开或点选无反应 ⇒ 判据 ② 红；
//! - 停用不断开会话 / 不清持久化 ⇒ 判据 ③ 红；
//! - 特性关着时状态行不点名 `feature-disabled` ⇒ 判据 ② 的默认腿红。
//!
//! ## 平台约束：本文件只有一个 `#[test]`，而且**只装一次** Tier-1 平台
//!
//! `slint::platform::set_platform` 是**线程局部**的，而 `Tier1Window::install`
//! 每线程只能成功一次（第二次 `AlreadySet`）。同款用法见
//! `src/midi_settings.rs` 的单测。

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle as _;
use yeban_app::bridge::ViewState;
use yeban_app::elements::ElementRegistry;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::render::Tier1Window;
use yeban_ui_test_port::{Size, find_by_accessible_id};

/// 判据 ① + ②（`midi-output` 档）+ ③：注入假端口，端到端走一遍打开 → 点选 → 停用。
#[cfg(feature = "midi-output")]
fn run_enabled_leg(ui: &yeban_app::ui::MainWindow, view: &ViewState) {
    use yeban_app::midi_output::enabled::{Ports, wire_with};
    use yeban_midi_io::output::{LoopbackSink, MidiOutputSession};

    let persisted: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let saved = Rc::clone(&persisted);
    let state = wire_with(
        ui,
        Ports::injected(
            Box::new(|| Ok(vec!["Fake Out 1".to_owned(), "Fake Out 2".to_owned()])),
            Box::new(|name| {
                Ok(MidiOutputSession::with_sink(
                    name.to_owned(),
                    0,
                    Box::new(LoopbackSink::new()),
                ))
            }),
        ),
        Box::new(move |port| {
            *saved.borrow_mut() = port.map(str::to_owned);
            Ok(())
        }),
    );

    // 判据 ①：对话框打开，5 个语义 ID 在登记里、也在运行时树里。
    ui.invoke_open_midi_output_settings();
    assert!(ui.get_midi_output_settings_open(), "对话框必须打开");
    assert!(ui.get_midi_output_available(), "midi-output 档必须可用");
    let registry = ElementRegistry::from_view(view);
    for id in [
        "midi-output-settings-dialog",
        "midi-output-settings-status",
        "midi-output-refresh",
        "midi-output-disable",
        "midi-output-settings-close",
    ] {
        assert!(registry.get(id).is_some(), "register {id}");
        assert!(find_by_accessible_id(ui, id).is_some(), "render {id}");
    }
    // 判据 ②：假端口进了列表（行模板实例化），点选第一行 ⇒ 已连接。
    let labels: Vec<String> = {
        use slint::Model as _;
        ui.get_midi_output_port_labels()
            .iter()
            .map(|name| name.to_string())
            .collect()
    };
    assert_eq!(
        labels,
        ["Fake Out 1".to_owned(), "Fake Out 2".to_owned()],
        "注入的假端口必须进列表"
    );
    find_by_accessible_id(ui, "midi-output-port-0")
        .expect("device row")
        .invoke_accessible_default_action();
    assert_eq!(
        ui.get_midi_output_settings_status().as_str(),
        "MIDI 输出已连接：Fake Out 1",
        "点选必须报已连接"
    );
    assert_eq!(
        ui.get_midi_output_active_port().as_str(),
        "Fake Out 1",
        "已连端口名必须写回界面"
    );
    assert_eq!(
        state.borrow().active_port(),
        Some("Fake Out 1"),
        "会话必须持有该端口"
    );
    assert_eq!(
        persisted.borrow().as_deref(),
        Some("Fake Out 1"),
        "点选必须持久化端口名"
    );

    // 判据 ③：停用 ⇒ 状态回到已停用、会话释放、持久化清掉。
    ui.invoke_disable_midi_output();
    assert_eq!(
        ui.get_midi_output_settings_status().as_str(),
        "MIDI 输出已停用",
        "停用必须报已停用"
    );
    assert_eq!(
        ui.get_midi_output_active_port().as_str(),
        "",
        "停用必须清空界面端口名"
    );
    assert_eq!(state.borrow().active_port(), None, "停用必须释放会话");
    assert!(persisted.borrow().is_none(), "停用必须清掉持久化");
    ui.invoke_close_midi_output_settings();
    assert!(!ui.get_midi_output_settings_open(), "对话框必须能关闭");
}

/// 判据 ① + ②（`--no-default-features` 档）：特性关着 ⇒ 响亮的未启用态。
#[cfg(not(feature = "midi-output"))]
fn run_disabled_leg(ui: &yeban_app::ui::MainWindow, view: &ViewState) {
    ui.invoke_open_midi_output_settings();
    assert!(ui.get_midi_output_settings_open(), "对话框必须能打开");
    assert!(
        !ui.get_midi_output_available(),
        "特性关着时 midi-output-available 必须为假"
    );
    let registry = ElementRegistry::from_view(view);
    for id in [
        "midi-output-settings-dialog",
        "midi-output-settings-status",
        "midi-output-settings-close",
    ] {
        assert!(registry.get(id).is_some(), "register {id}");
        assert!(find_by_accessible_id(ui, id).is_some(), "render {id}");
    }
    let status = ui.get_midi_output_settings_status().to_string();
    assert!(
        status.contains("feature-disabled")
            && status.contains("midi-output")
            && status.contains("--features midi-output"),
        "默认档必须点名 feature + 怎么开: {status}"
    );
    ui.invoke_close_midi_output_settings();
    assert!(!ui.get_midi_output_settings_open(), "对话框必须能关闭");
}

#[test]
fn midi_output_settings_dialog_opens_and_reports_state() {
    let _renderer = Tier1Window::install(Size::new(1440, 900)).expect("software window");
    let view = ViewState::from_project(&yeban_model::samples::filled_project())
        .expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("main window");
    ui.show().expect("show window");

    #[cfg(feature = "midi-output")]
    {
        run_enabled_leg(&ui, &view);
    }
    #[cfg(not(feature = "midi-output"))]
    {
        yeban_app::midi_output::wire(&ui);
        run_disabled_leg(&ui, &view);
    }
}
