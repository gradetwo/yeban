//! T-FIX-2003175：WAV 导出**可取消**，且取消后目标文件不出现/不被改动。
//!
//! 判据：在途时 `export-wav-exporting` 为真；`invoke_cancel_export_wav` 置取消令牌；
//! join + 排空后回执是 `outcome=cancelled`（不是 `error`），目标文件不存在，
//! `WAV_EXPORT_IN_FLIGHT` 与 UI 的导出中态都清零。
//! 源码臂：对话框有独立 `cancel` 回调与确认层；关闭/Esc 走 `request-close` 而非裸 `close`；
//! 宿主三处退出路径都调 `cancel_and_wait_wav_export`。

use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host::{self, ModulePaths, wire_module_actions_with};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::inspect::install_testing_backend_with_event_loop;

const HOST: &str = include_str!("../src/host.rs");
const DIALOG: &str = include_str!("../ui/dialogs/export_wav_dialog.slint");
const NOW_MS: u64 = 1_700_000_000_000;

fn drain_event_loop() {
    slint::quit_event_loop().expect("带事件循环的后端必须提供 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

#[test]
fn cancelling_wav_export_stops_the_worker_without_writing_the_target() {
    install_testing_backend_with_event_loop();

    let dir = std::env::temp_dir().join(format!(
        "yeban-wav-cancel-{}-{}",
        std::process::id(),
        yeban_model::ids::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let target = dir.join("out.wav");

    let project = yeban_model::samples::filled_project();
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<wav-cancel>", "yeban-app", project.clone(), NOW_MS)
            .expect("打开撤销会话"),
    ));
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 0).expect("生产窗口");
    let mut paths = ModulePaths::from_env();
    paths.export_wav = target.clone();
    let _ = wire_module_actions_with(
        &ui,
        Some(Rc::clone(&undo)),
        paths,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    host::apply_language(&ui, Language::ZhCn);

    // 120 秒确保 worker 在取消前仍在渲染；取消只应让它提前收手。
    ui.set_export_wav_seconds("120".into());
    ui.invoke_export_wav();
    assert!(host::wav_export_in_flight(), "导出必须已在途");
    assert!(ui.get_export_wav_exporting(), "UI 的导出中态必须为真");

    assert!(host::cancel_wav_export(), "必须找到在途取消令牌");
    ui.invoke_cancel_export_wav();
    assert!(host::wait_for_pending_export(), "取消后必须能 join worker");
    drain_event_loop();

    let receipt = ui.get_module_status().to_string();
    assert!(
        receipt.contains("outcome=cancelled"),
        "取消必须是终局回执 outcome=cancelled，实得 `{receipt}`"
    );
    assert!(
        !receipt.contains("outcome=error"),
        "取消不是失败，不得写成 error：`{receipt}`"
    );
    assert!(!target.exists(), "取消后不得出现目标文件");
    assert!(!host::wav_export_in_flight(), "终局后在途标志必须清零");
    assert!(!ui.get_export_wav_exporting(), "终局后 UI 导出中态必须清零");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dialog_and_exit_paths_are_wired_to_cancel_not_bare_close() {
    assert!(
        DIALOG.contains("callback cancel();"),
        "对话框必须声明独立 cancel 回调"
    );
    assert!(
        DIALOG.contains("public function request-close()"),
        "关闭/Esc 必须有唯一分流点"
    );
    assert!(
        DIALOG.contains("root.cancel();\n                        root.close-prompt = false;\n                        root.close();"),
        "确认层「取消导出并关闭」必须 cancel + close"
    );
    assert!(
        DIALOG.contains("root.request-close();"),
        "Esc/✕/关闭格必须走 request-close"
    );
    assert!(
        !DIALOG.contains("clicked => { root.close(); }"),
        "✕ 的 TouchArea 不得再裸 close（否则会重新表现为取消）"
    );
    let exits = HOST.matches("cancel_and_wait_wav_export();").count();
    assert!(
        exits >= 3,
        "app-quit、quit_now、窗口关闭三条退出路径都必须取消并等待，实得 {exits}"
    );
    assert!(HOST.contains("WAV_EXPORT_CANCEL"), "宿主必须持有取消令牌");
}
