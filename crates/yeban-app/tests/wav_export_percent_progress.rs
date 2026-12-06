//! T-FIX-2006354 判据：WAV 导出**百分比进度**——界面数值绑定与结构化回执同步显示，取消后复位。
//!
//! ## 判定量
//!
//! | 臂 | 证的事 |
//! | :--- | :--- |
//! | ① | `invoke_export_wav()` 返回时 `export-wav-progress == 0`，在途回执含 `stage=rendering` + `percent=0` |
//! | ② | ticker 打过至少一轮后：人话行含 `%`，数值绑定仍有效（`>= 0`），对话框 `export-wav-progress` 节点存在且值为 `N%` |
//! | ③ | 取消后 join + 排空事件循环：终局回执 `outcome=cancelled`，`export-wav-progress == -1`（复位为未知），目标文件不存在，在途标志与 UI 导出中态清零 |
//!
//! ## 语言前提
//!
//! 臂 ② 断言中文人话行 ⇒ **先显式 `host::apply_language(ZhCn)`** 钉住 Rust 侧九语闭集的源语言；
//! 百分比本身是数字 + `%`，语言无关。
//!
//! ## 平台约束
//!
//! WAV 终局回写走 `upgrade_in_event_loop` ⇒ 用带事件循环的 testing backend；一个进程只装一次，故只有一个建窗 `#[test]`。
//! 导出时长用 120 秒档，确保取消前 worker 仍在渲染（同 `wav_export_cancel.rs` 的做法）。

use std::rc::Rc;
use std::time::Duration;

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host::{self, ModulePaths, wire_module_actions_with};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::inspect::{
    install_testing_backend_with_event_loop, tree_from_element_root,
};
use yeban_ui_test_port::tree::ControlTree;

const NOW_MS: u64 = 1_700_000_000_000;

/// 把事件循环里已排队的回写闭包跑掉（先压 `Quit`，FIFO ⇒ 回写先跑）。
fn drain_event_loop() {
    slint::quit_event_loop().expect("带事件循环的后端必须提供 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

#[test]
fn wav_export_percent_progress_shows_and_resets_on_cancel() {
    install_testing_backend_with_event_loop();

    let dir = std::env::temp_dir().join(format!(
        "yeban-wav-percent-{}-{}",
        std::process::id(),
        yeban_model::ids::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let target = dir.join("out.wav");

    let project = yeban_model::samples::filled_project();
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<wav-percent>", "yeban-app", project.clone(), NOW_MS)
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

    assert_eq!(
        ui.get_export_wav_progress(),
        -1,
        "导出前百分比必须为 -1（未知）"
    );

    // 打开对话框（百分比节点挂在对话框里），120 秒档确保取消前仍在渲染。
    ui.invoke_open_export_wav();
    assert!(ui.get_export_wav_open(), "导出弹窗必须打开");
    ui.set_export_wav_seconds("120".into());
    ui.invoke_export_wav();

    // ① spawn 时数值绑定即为 0，在途回执含 percent=0。
    assert_eq!(ui.get_export_wav_progress(), 0, "spawn 时百分比必须为 0");
    let in_progress = ui.get_module_status().to_string();
    assert!(
        in_progress.contains("stage=rendering") && in_progress.contains("percent=0"),
        "spawn 前必须写含阶段与初始百分比的在途回执，实得 `{in_progress}`"
    );
    assert!(host::wav_export_in_flight(), "worker 期间在途标志必须为真");

    // ② ticker 打过至少一轮（2 秒）后，人话行带 %，数值绑定仍有效，对话框节点存在。
    // 注意：ticker 的写回走 `upgrade_in_event_loop`，只有排空事件循环才会投递——
    // 光 sleep 不跑循环，人话行仍是 spawn 时的旧行（本判据初版即因此失败）。
    std::thread::sleep(Duration::from_millis(4000));
    assert!(host::wav_export_in_flight(), "断言前导出仍应在途");
    drain_event_loop();
    assert!(host::wav_export_in_flight(), "排空事件循环后导出仍应在途");
    let human = ui.get_module_status_text().to_string();
    assert!(
        human.contains('%'),
        "ticker 打过后人话行必须含百分比，实得 `{human}`"
    );
    assert!(
        ui.get_export_wav_progress() >= 0,
        "导出中百分比必须有效（>= 0）"
    );
    let json = tree_from_element_root(&ui, None)
        .expect("运行时控件树")
        .dump_json();
    let tree = ControlTree::from_json(&json).expect("JSON 回读");
    let node = tree
        .find_by_id("export-wav-progress")
        .unwrap_or_else(|| panic!("导出中对话框必须有百分比节点 `export-wav-progress`"));
    let value = node.value.clone().unwrap_or_default();
    assert!(
        value.chars().any(|c| c.is_ascii_digit()) && value.ends_with('%'),
        "百分比节点的值必须是真实 `N%`，不得显示字面模板 `{{root.progress}}%`，实得 `{value}`"
    );

    // ③ 取消 → 终局复位 -1，取消回执，不落盘。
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
    assert_eq!(
        ui.get_export_wav_progress(),
        -1,
        "终局后百分比必须复位为 -1（未知），不留过期百分比"
    );
    assert!(
        !ui.get_export_wav_measurement().is_empty(),
        "取消必须收敛 measurement，不得留空或停在正在测量"
    );
    assert!(
        ui.get_export_wav_result().contains("取消"),
        "取消必须收敛 result，实得 `{}`",
        ui.get_export_wav_result()
    );
    assert!(
        !ui.get_export_wav_preflight().is_empty(),
        "取消必须收敛 preflight，不得停在正在测量"
    );
    assert!(!ui.get_export_wav_has_output(), "取消后不得启用打开目录");

    let _ = std::fs::remove_dir_all(&dir);
}
