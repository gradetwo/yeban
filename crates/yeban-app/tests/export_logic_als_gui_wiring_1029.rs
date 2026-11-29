//! T-FIX-1029：Logic / ALS 导出 GUI 入口与 durability 接线的活窗口判据。
//!
//! 判据分三层：
//! 1. 菜单层：两个 `MenuItem` 真的把 `command-execute("export-als"/"export-logic")`
//!    发给宿主（⛔ 不是只写文案的死菜单）；
//! 2. 门控层（默认 feature 关）：入口仍可达，点击必须得到点名
//!    `experimental-als-export` / `experimental-logic-export` 的失败回执与错误 toast，
//!    ⛔ 不静默消失、不静默成功；
//! 3. 可执行层（对应 feature 开）：真跑既有导出接口，文件/目录真落盘，回执与 toast
//!    带实际路径；目标不可写时失败回执可见。
//!
//! 纯函数（回执字段 / 提示条）的 durability 行为由 `src/host.rs` 的同名单测覆盖；
//! 本文件只钉调用点与端到端结果。

use std::cell::RefCell;
#[cfg(any(
    feature = "experimental-als-export",
    feature = "experimental-logic-export"
))]
use std::path::PathBuf;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::file_picker::NoPicker;
use yeban_app::host;
use yeban_app::host::{ModulePaths, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const NOW_MS: u64 = 1_700_000_000_000;
const APP: &str = include_str!("../ui/app.slint");

#[cfg(any(
    feature = "experimental-als-export",
    feature = "experimental-logic-export"
))]
fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-1029-{tag}-{}-{}",
        std::process::id(),
        yeban_model::ids::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

/// 按生产同序装一只活窗口：模块入口先接，`wire_aether_actions` 最后覆盖命令分派。
fn build_live(paths: ModulePaths) -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let project: YebanProjectV1 = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<1029-gui>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();
    let _ = host::wire_module_actions_with(ui, Some(Rc::clone(&undo)), paths, Rc::new(NoPicker));
    host::wire_aether_actions(
        ui,
        Rc::clone(&undo),
        Rc::clone(&engine),
        Rc::clone(&view_cell),
    );
    (live, undo)
}

/// 两个菜单项必须与 WAV/MIDI 同层，并且命令 ID 真的分派给宿主。
#[test]
fn file_menu_has_reachable_als_and_logic_commands() {
    for (title, command) in [
        ("导出 Ableton Live Set (.als)...", "export-als"),
        ("导出 Logic Pro 工程 (.logicx)...", "export-logic"),
    ] {
        let needle = format!(
            "MenuItem {{ title: @tr(\"{title}\"); activated => {{ root.command-execute(\"{command}\"); }} }}"
        );
        assert!(APP.contains(&needle), "菜单缺少可达项: {needle}");
    }
    assert!(
        APP.contains("callback export-als();") && APP.contains("callback export-logic();"),
        "两个 UI 回调必须存在（否则 MenuItem 的命令没有落点）"
    );
    // 与既有 MIDI / stems / WAV 导出项同在「文件」菜单块（同层可发现）。
    let file_menu = APP
        .split_once("title: @tr(\"文件\");")
        .and_then(|(_, rest)| rest.split_once("title: @tr(\"编辑\");"))
        .map(|(file, _)| file)
        .expect("必须能截出文件菜单块");
    assert!(file_menu.contains("command-execute(\"export-midi\")"));
    assert!(file_menu.contains("command-execute(\"export-als\")"));
    assert!(file_menu.contains("command-execute(\"export-logic\")"));
}

/// 默认构建：两路入口都**可见可达**，点击必须点名 feature 并给出错误 toast。
#[cfg(not(feature = "experimental-als-export"))]
#[test]
fn default_build_als_entry_names_the_uncompiled_feature() {
    let (live, _undo) = build_live(ModulePaths::default());
    let ui = live.ui();
    ui.invoke_command_execute("export-als".into());
    let receipt = ui.get_module_status().to_string();
    let text = ui.get_module_status_text().to_string();
    assert!(
        !ui.get_module_status_succeeded(),
        "未编译时必须失败: {receipt}"
    );
    assert!(receipt.contains("action=export-als"), "{receipt}");
    assert!(receipt.contains("error=feature-not-compiled"), "{receipt}");
    assert!(
        receipt.contains("experimental-als-export"),
        "必须点名 feature: {receipt}"
    );
    assert!(
        text.contains("experimental-als-export"),
        "人话行必须点名 feature: {text}"
    );
    assert!(ui.get_toast_is_error(), "门控失败必须是错误 toast");
    assert!(ui.get_show_floating_toast(), "门控失败必须真的弹出 toast");
}

#[cfg(not(feature = "experimental-logic-export"))]
#[test]
fn default_build_logic_entry_names_the_uncompiled_feature() {
    let (live, _undo) = build_live(ModulePaths::default());
    let ui = live.ui();
    ui.invoke_command_execute("export-logic".into());
    let receipt = ui.get_module_status().to_string();
    let text = ui.get_module_status_text().to_string();
    assert!(
        !ui.get_module_status_succeeded(),
        "未编译时必须失败: {receipt}"
    );
    assert!(receipt.contains("action=export-logic"), "{receipt}");
    assert!(receipt.contains("error=feature-not-compiled"), "{receipt}");
    assert!(
        receipt.contains("experimental-logic-export"),
        "必须点名 feature: {receipt}"
    );
    assert!(
        text.contains("experimental-logic-export"),
        "人话行必须点名 feature: {text}"
    );
    assert!(ui.get_toast_is_error(), "门控失败必须是错误 toast");
    assert!(ui.get_show_floating_toast(), "门控失败必须真的弹出 toast");
}

/// feature 开：ALS 成功臂真的调用 `export_als::export_project_to_file` 并落盘；
/// 目标父目录不存在时失败回执可见（⛔ 不伪报成功）。
#[cfg(feature = "experimental-als-export")]
#[test]
fn als_feature_build_exports_and_reports_actual_path_and_failure() {
    let scratch = scratch_dir("als");
    let target = scratch.join("Song.als");
    let (live, undo) = build_live(ModulePaths {
        export_als: target.clone(),
        ..ModulePaths::default()
    });
    let ui = live.ui();
    ui.invoke_command_execute("export-als".into());
    let receipt = ui.get_module_status().to_string();
    let text = ui.get_module_status_text().to_string();
    assert!(
        ui.get_module_status_succeeded(),
        "feature 开时必须导出成功: {receipt}"
    );
    assert!(receipt.contains("action=export-als"), "{receipt}");
    assert!(
        receipt.contains(&format!("path={}", target.display())),
        "{receipt}"
    );
    assert!(receipt.contains("bytes="), "{receipt}");
    assert!(target.is_file(), "ALS 必须真的落盘: {target:?}");
    assert!(std::fs::metadata(&target).expect("文件在").len() > 0);
    assert!(text.starts_with("导出 Ableton Live Set 完成"), "{text}");
    assert!(
        ui.get_toast_message()
            .contains("导出 Ableton Live Set 完成"),
        "成功 toast 必须可见: {:?}",
        ui.get_toast_message()
    );

    // 失败臂：父目录不存在 ⇒ 导出失败，回执带真实原因与目标路径。
    let bad = scratch.join("missing-dir").join("Song.als");
    let _ = host::wire_module_actions_with(
        ui,
        Some(Rc::clone(&undo)),
        ModulePaths {
            export_als: bad.clone(),
            ..ModulePaths::default()
        },
        Rc::new(NoPicker),
    );
    ui.invoke_command_execute("export-als".into());
    let failed = ui.get_module_status().to_string();
    let failed_text = ui.get_module_status_text().to_string();
    assert!(
        !ui.get_module_status_succeeded(),
        "父目录不存在必须失败: {failed}"
    );
    assert!(failed.contains("outcome=error"), "{failed}");
    assert!(
        failed.contains(&bad.display().to_string()),
        "回执必须带失败路径: {failed}"
    );
    assert!(
        failed_text.contains("没做成"),
        "人话行必须说失败: {failed_text}"
    );
}

/// feature 开：Logic 成功臂真的调用 `export_project_to_bundle`，缺 `.logicx`
/// 后缀时回执打印**补全后的实际目录**；目标被普通文件挡住时失败回执可见。
#[cfg(feature = "experimental-logic-export")]
#[test]
fn logic_feature_build_exports_suffixed_bundle_and_reports_blocked_target() {
    let scratch = scratch_dir("logic");
    let target = scratch.join("Song"); // 故意不带 .logicx
    let actual = scratch.join("Song.logicx");
    let (live, undo) = build_live(ModulePaths {
        export_logic: target.clone(),
        ..ModulePaths::default()
    });
    let ui = live.ui();
    ui.invoke_command_execute("export-logic".into());
    let receipt = ui.get_module_status().to_string();
    let text = ui.get_module_status_text().to_string();
    assert!(
        ui.get_module_status_succeeded(),
        "feature 开时必须导出成功: {receipt}"
    );
    assert!(receipt.contains("action=export-logic"), "{receipt}");
    assert!(
        receipt.contains(&format!("path={}", actual.display())),
        "回执必须打印补过 .logicx 的实际目录: {receipt}"
    );
    assert!(receipt.contains("files="), "{receipt}");
    assert!(actual.is_dir(), "bundle 实际目录必须在: {actual:?}");
    assert!(
        !target.exists(),
        "未补后缀的 Song 不得被写成另一种产物: {target:?}"
    );
    assert!(text.starts_with("导出 Logic Pro 工程 完成"), "{text}");
    assert!(
        ui.get_toast_message()
            .to_string()
            .contains("导出 Logic Pro 工程 完成"),
        "成功 toast 必须可见: {:?}",
        ui.get_toast_message()
    );

    // 失败臂：目标父路径是普通文件 ⇒ 建 bundle 目录失败。
    let blocker = scratch.join("blocked");
    std::fs::write(&blocker, b"not-a-dir").expect("建阻挡文件");
    let bad = blocker.join("Song");
    let _ = host::wire_module_actions_with(
        ui,
        Some(Rc::clone(&undo)),
        ModulePaths {
            export_logic: bad.clone(),
            ..ModulePaths::default()
        },
        Rc::new(NoPicker),
    );
    ui.invoke_command_execute("export-logic".into());
    let failed = ui.get_module_status().to_string();
    let failed_text = ui.get_module_status_text().to_string();
    assert!(
        !ui.get_module_status_succeeded(),
        "目标被普通文件挡住必须失败: {failed}"
    );
    assert!(failed.contains("outcome=error"), "{failed}");
    assert!(
        failed.contains("blocked") || failed.contains("Song.logicx"),
        "失败回执必须点名目标路径: {failed}"
    );
    assert!(
        failed_text.contains("没做成"),
        "人话行必须说失败: {failed_text}"
    );
}
