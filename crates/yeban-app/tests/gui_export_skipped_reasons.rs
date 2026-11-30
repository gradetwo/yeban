//! ⭐ T-FIX-1883：GUI 导出回执与可见提示必须给出“跳过 N 条音频片段及原因”，
//! 不能只报一个 `audio_clips_skipped=N` 计数。
//!
//! 夹具是**缺资产池的演示工程**：909 鼓组两条摆放都会被如实跳过。单独一个
//! integration test 文件，避免与 `gui_export_asset_pool.rs` 的真窗口判据争用
//! 只可初始化一次的事件循环。

use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ModulePaths, wire_module_actions_with};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::inspect::install_testing_backend_with_event_loop;

/// 从结构化回执里取一个顶层字段的值（引号感知，冒号只认顶层）。
fn field_of(receipt: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let mut in_quotes = false;
    for (index, byte) in receipt.bytes().enumerate() {
        match byte {
            b'"' => in_quotes = !in_quotes,
            b':' if !in_quotes => {
                let start = index + 1;
                if receipt[start..].starts_with(&needle) {
                    let value_start = start + needle.len();
                    let rest = &receipt[value_start..];
                    let end = rest.find(':').unwrap_or(rest.len());
                    return Some(rest[..end].to_owned());
                }
            }
            _ => {}
        }
    }
    None
}

#[test]
fn gui_export_receipt_names_the_skipped_clip_count_and_reasons() {
    install_testing_backend_with_event_loop();

    let project = yeban_model::samples::demo_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open("gui skipped", "yeban-app", project.clone(), 1).expect("打开撤销会话"),
    ));
    // 刻意不 replace_assets：资产池为空 ⇒ 两条 909 摆放都必须响亮跳过。

    let dir = std::env::temp_dir().join(format!(
        "yeban-t1883-skip-{}-{}",
        std::process::id(),
        yeban_model::EntityId::new()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let target = dir.join("skipped.wav");

    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 0).expect("生产窗口");
    let mut paths = ModulePaths::from_env();
    paths.export_wav = target.clone();
    let _midi = wire_module_actions_with(
        &ui,
        Some(Rc::clone(&port)),
        paths,
        Rc::new(yeban_app::file_picker::NoPicker),
    );

    ui.invoke_export_wav();
    assert!(
        host::wait_for_pending_export(),
        "必须有一个刚结束的导出工作线程可 join"
    );
    slint::quit_event_loop().expect("带事件循环的后端必须提供 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");

    let receipt = ui.get_module_status().to_string();
    assert!(ui.get_module_status_succeeded(), "导出必须成功: {receipt}");
    assert_eq!(
        field_of(&receipt, "audio_clips_skipped").as_deref(),
        Some("2"),
        "默认演示工程的两条 909 摆放都必须计入跳过: {receipt}"
    );
    assert!(
        receipt.contains("audio_clips_skipped_reasons=\""),
        "回执必须带跳过原因字段: {receipt}"
    );
    let visible = ui.get_module_clipping_warning().to_string();
    assert!(
        visible.contains("导出缺少音频素材：跳过 2 条音频片段；原因:"),
        "可见提示必须给条数＋原因: {visible}"
    );

    std::fs::remove_dir_all(&dir).ok();
}
