//! T-FIX-1929：UI「导出工程诊断报告包」必须**看得见**，且是否含工程由用户显式选择。
//!
//! 旧行为：固定写 `%TEMP%`、只 `eprintln!`、`ActionOutcome::DisplayOnly`，宿主丢弃结果。
//! 本判据从**真实窗口**点菜单回调，逐条钉住：
//! 1. 导出后浮动提示条可见，文案含完整绝对路径；
//! 2. 默认「不含工程」时包内没有 `project/` 条目；
//! 3. 显式「含工程文档 JSON」时包内 `project/project.json` 真实存在，且字节就是当前工程；
//! 4. 包内项目条目与用户选择一致（不信 flag，读 zip）。
//!
//! LAT-U16：导出改走工作线程 —— `perform` 只克隆快照、派生线程就返回，
//! 终态回执由接收器经事件循环写回窗口；判据先 `wait_for_pending_diagnostics_export`
//! join 工作线程、再泵一次事件循环排空回写闭包，然后读回执与提示条。
//! 其余断言一位不动（路径 / 选择 / zip 内容 / 两处同一串字节）。

// @ui-declaration-guard: 菜单文案的隐私默认值是声明面判据，行为面由同文件真实窗口判据覆盖。
use std::io::Read;
use std::rc::Rc;

use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_ui_test_port::inspect::install_testing_backend_with_event_loop;

const NOW_MS: u64 = 1_760_000_001_929;

fn entry_names(path: &std::path::Path) -> Vec<String> {
    let file = std::fs::File::open(path).expect("诊断包必须能打开");
    let mut archive = zip::ZipArchive::new(file).expect("诊断包必须是 zip");
    (0..archive.len())
        .map(|index| {
            archive
                .by_index(index)
                .expect("zip 条目必须能读")
                .name()
                .expect("zip 条目必须有名字")
                .into_owned()
        })
        .collect()
}

fn read_entry(path: &std::path::Path, name: &str) -> Vec<u8> {
    let file = std::fs::File::open(path).expect("诊断包必须能打开");
    let mut archive = zip::ZipArchive::new(file).expect("诊断包必须是 zip");
    let mut entry = archive.by_name(name).expect("诊断包内必须有所找条目");
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).expect("条目必须能读全");
    bytes
}

/// LAT-U16：等工作线程导出完、再泵一次事件循环让终态回执写进窗口。
/// （`wait_for_pending_diagnostics_export` 的 join 建立 happens-before：回写闭包
/// 在 join 返回前已入队；`run_event_loop` 排空它。）
fn wait_for_diagnostics_export(undo: &UndoPort) {
    assert!(
        undo.wait_for_pending_diagnostics_export(),
        "导出诊断包必须 join 到一个工作线程"
    );
    slint::quit_event_loop().expect("带事件循环后端必须有 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

#[test]
fn menu_export_shows_full_path_and_project_choice_is_real() {
    let project: YebanProjectV1 = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<t1929-visible>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));

    // LAT-U16：导出是异步入口（`wait_for_pending_diagnostics_export` +
    // `run_event_loop` 才能读终局回执）⇒ 必须装带事件循环的测试后端，而不是
    // `LivePort` 的纯 Tier-1 后端（后者 `new_event_loop_proxy()` 为 `None`）。
    // 同款见 `tests/export_midi_ui.rs` / `tests/module_drawer_receipt.rs`。
    install_testing_backend_with_event_loop();
    let ui = host::build_main_window_with_console_tab(&view, &scene, 0).expect("生产窗口");
    ui.show().expect("窗口必须能 show");
    host::wire_undo(&ui, &undo);

    // 1) 默认项：可见提示 + 完整路径 + 不含工程。
    ui.invoke_export_diagnostics();
    wait_for_diagnostics_export(&undo);
    let default_receipt = undo
        .last_diagnostics_export()
        .expect("导出后必须有可见回执");
    assert!(
        default_receipt.ok,
        "默认导出必须成功：{}",
        default_receipt.detail
    );
    let default_path = default_receipt
        .path
        .clone()
        .expect("成功回执必须带完整路径");
    assert!(default_path.is_absolute(), "路径必须是绝对路径");
    assert!(default_path.is_file(), "回执里的路径必须真实可达");
    assert!(
        !default_receipt.project_included,
        "默认必须是隐私口径：包内不含工程"
    );
    assert!(ui.get_show_floating_toast(), "导出后必须有可见提示条");
    let default_message = ui.get_toast_message().to_string();
    assert!(
        default_message.contains(default_path.to_string_lossy().as_ref()),
        "提示条必须含完整路径，实际：{default_message}"
    );
    assert!(
        default_message.contains("不含工程"),
        "默认导出必须明示不含工程，实际：{default_message}"
    );
    // 回执行（界面底部那一条，宽几乎整窗）同样整句可见，不只依赖会 elide 的浮条。
    let receipt_line = ui.get_module_status_text().to_string();
    assert!(
        receipt_line.contains(default_path.to_string_lossy().as_ref()),
        "回执行必须含完整路径，实际：{receipt_line}"
    );
    assert!(ui.get_module_status_succeeded(), "成功导出不能标成失败回执");
    assert_eq!(receipt_line, default_message, "两处可见面必须同一串字节");
    let default_entries = entry_names(&default_path);
    assert!(
        !default_entries
            .iter()
            .any(|name| name.starts_with("project/")),
        "默认包内不得出现 project/ 条目，实际：{default_entries:?}"
    );
    assert!(
        default_entries.iter().any(|name| name == "config.json"),
        "GUI 诊断包必须含 config.json，实际：{default_entries:?}"
    );
    assert!(
        default_entries.iter().any(|name| name.starts_with("logs/")),
        "GUI 诊断包必须含 logs/ 条目（真实日志或 unavailable.txt），实际：{default_entries:?}"
    );
    assert!(
        default_entries
            .iter()
            .any(|name| name.starts_with("crashes/")),
        "GUI 诊断包必须含 crashes/ 条目（真实崩溃标记或 unavailable.txt），实际：{default_entries:?}"
    );

    // 2) 显式「含工程」：同一浮条通道、包内真有工程字节，且与当前工程一致。
    ui.invoke_export_diagnostics_include_project();
    wait_for_diagnostics_export(&undo);
    let project_receipt = undo
        .last_diagnostics_export()
        .expect("含工程导出后必须有可见回执");
    assert!(
        project_receipt.ok,
        "含工程导出必须成功：{}",
        project_receipt.detail
    );
    let project_path = project_receipt
        .path
        .clone()
        .expect("成功回执必须带完整路径");
    assert!(project_path.is_file(), "含工程包的路径必须真实可达");
    assert!(
        project_receipt.project_included,
        "显式含工程时包内必须真的有工程"
    );
    assert!(ui.get_show_floating_toast(), "含工程导出后提示条也必须可见");
    let project_message = ui.get_toast_message().to_string();
    assert!(
        project_message.contains(project_path.to_string_lossy().as_ref()),
        "提示条必须含完整路径，实际：{project_message}"
    );
    assert!(
        project_message.contains("包含工程文档 JSON"),
        "含工程导出必须明示，实际：{project_message}"
    );
    let project_receipt_line = ui.get_module_status_text().to_string();
    assert!(
        project_receipt_line.contains(project_path.to_string_lossy().as_ref()),
        "回执行必须含完整路径，实际：{project_receipt_line}"
    );
    assert!(
        ui.get_module_status_succeeded(),
        "含工程导出必须标成成功回执"
    );
    let project_entries = entry_names(&project_path);
    assert!(
        project_entries
            .iter()
            .any(|name| name == "project/project.json"),
        "含工程包内必须有 project/project.json，实际：{project_entries:?}"
    );
    let bytes = read_entry(&project_path, "project/project.json");
    let written: YebanProjectV1 =
        serde_json::from_slice(&bytes).expect("project/project.json 必须是工程文档");
    assert_eq!(written.id, project.id, "包内工程文档必须就是当前工程");
    assert_eq!(written.title, project.title, "包内工程标题必须一致");

    // 3) 选择与包内条目一致：两次导出的 flag 与 zip 内容同向。
    assert_ne!(
        default_receipt.project_included, project_receipt.project_included,
        "默认为假、显式含工程为真"
    );

    let _ = std::fs::remove_file(&default_path);
    let _ = std::fs::remove_file(&project_path);
}

/// 菜单文案是“默认不含”的唯一入口说明：默认项必须写明不含工程，第二项必须写明含什么。
/// 不只依赖运行时回调存在——用户先看到的是这两行字。
#[test]
fn declares_diagnostics_menu_privacy_default() {
    let source = include_str!("../ui/app.slint");
    assert!(
        source.contains("导出工程诊断报告包（不含工程，默认）"),
        "默认菜单项必须明示不含工程"
    );
    assert!(
        source.contains("导出工程诊断报告包（含工程文档 JSON）"),
        "显式含工程菜单项必须写明含什么"
    );
    let default_at = source
        .find("导出工程诊断报告包（不含工程，默认）")
        .expect("默认项存在");
    let include_at = source
        .find("导出工程诊断报告包（含工程文档 JSON）")
        .expect("含工程项存在");
    assert!(default_at < include_at, "默认项必须排在显式项之前");
}
