//! T-FIX-1163 判据：**WAV 导出在 worker 渲染期间有可见在途状态**，
//! 终局回执覆盖在途状态；导出期间重复点击响亮拒绝而非静默丢弃。
//!
//! ## 前提（ISS-MX0BUWM5-B3352C）
//!
//! 真人走查：导出 WAV 时 worker 渲染约 25–30 秒，界面零反馈。修前
//! `on_export_wav` 校验后直接 `std::thread::spawn`，worker 完成前 UI 线程
//! 不写任何在途状态；分轨导出已有 `report_stems_progress()` 写常驻进度行。
//! MIDI 导出经核查是**同步**调用（`export_project_to_file` 在 UI 线程），
//! 不属于长操作，本单不改它（见回执 §4）。
//!
//! ## 判定量
//!
//! | 臂 | 证的事 |
//! | :--- | :--- |
//! | ① | `invoke_export_wav()` 返回时 `module-status` 已是 `outcome=in-progress` + `stage=rendering` + `path=目标`，人话行含「正在导出 WAV」与目标，且 `module-receipt-line` 可见节点读到同一串 |
//! | ② | 紧接着再点一次：写 `error=export-in-progress` 回执 + 错误级提示条，⛔ 不静默丢弃；在途标志仍为真 |
//! | ③ | join worker + 排空事件循环后：终局 `outcome=ok` 覆盖在途回执、文件真落盘、在途标志清零 |
//! | ④ | 终局后再点一次能重新进入在途（证明标志确实被清，而不是永久钉死） |
//! | ⑤ | 源码守卫：在途写点出现在 spawn 之前、重复点击有 `compare_exchange` 与错误码 |
//!
//! ## 语言前提
//!
//! 臂 ① 断言中文人话行 ⇒ **先显式 `host::apply_language(ZhCn)`** 钉住
//! Rust 侧九语闭集的源语言；其余臂只读结构化回执 / 布尔属性 / 文件，语言无关。
//!
//! ## 平台约束
//!
//! WAV 终局回写走 `upgrade_in_event_loop` ⇒ 用带事件循环的 testing backend
//! （Tier-1 软件平台无 proxy）；一个进程只装一次，故只有一个建窗 `#[test]`。

#![allow(unused)]

use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host::{self, ModulePaths, wire_module_actions_with};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::inspect::{
    install_testing_backend_with_event_loop, tree_from_element_root,
};
use yeban_ui_test_port::tree::ControlTree;

const HOST: &str = include_str!("../src/host.rs");
const NOW_MS: u64 = 1_700_000_000_000;

/// 把事件循环里已排队的回写闭包跑掉（先压 `Quit`，FIFO ⇒ 回写先跑）。
fn drain_event_loop() {
    slint::quit_event_loop().expect("带事件循环的后端必须提供 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

#[test]
fn wav_export_reports_progress_then_final_receipt_and_rejects_repeat_clicks() {
    install_testing_backend_with_event_loop();

    let dir = std::env::temp_dir().join(format!(
        "yeban-wav-in-progress-{}-{}",
        std::process::id(),
        yeban_model::ids::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let target = dir.join("out.wav");

    let project = yeban_model::samples::filled_project();
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<wav-in-progress>", "yeban-app", project.clone(), NOW_MS)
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

    assert_eq!(ui.get_module_status().as_str(), "", "导出前回执为空");
    assert!(!host::wav_export_in_flight(), "导出前不在途");

    // ① spawn 前已写在途状态（结构化 + 可见人话 + 控件树节点）。
    ui.invoke_export_wav();
    let in_progress = ui.get_module_status().to_string();
    assert!(
        in_progress.contains("action=export-wav")
            && in_progress.contains("outcome=in-progress")
            && in_progress.contains("stage=rendering")
            && in_progress.contains(&format!("path={}", target.display())),
        "spawn 前必须写含阶段与目标的在途回执，实得 `{in_progress}`"
    );
    let human = ui.get_module_status_text().to_string();
    assert!(
        human.contains("正在导出 WAV") && human.contains(&target.display().to_string()),
        "zh-CN 人话行必须含「正在导出 WAV」与目标路径（语言前提已钉），实得 `{human}`"
    );
    assert!(host::wav_export_in_flight(), "worker 期间在途标志必须为真");
    let json = tree_from_element_root(&ui, None)
        .expect("运行时控件树")
        .dump_json();
    let tree = ControlTree::from_json(&json).expect("JSON 回读");
    let node = tree
        .find_by_id("module-receipt-line")
        .unwrap_or_else(|| panic!("默认面必须有可见回执行 `module-receipt-line`"));
    assert_eq!(
        node.label, human,
        "可见回执行的无障碍标签必须读的就是这条在途人话行"
    );

    // ② 导出期间重复点击 ⇒ 响亮拒绝 + 错误级提示条，不静默。
    ui.invoke_export_wav();
    let rejected = ui.get_module_status().to_string();
    assert!(
        rejected.contains("error=export-in-progress"),
        "重复点击必须写显式在途拒绝码，实得 `{rejected}`"
    );
    assert!(
        ui.get_toast_is_error() && !ui.get_toast_message().is_empty(),
        "重复点击必须在可见提示条上响亮拒绝"
    );
    assert!(host::wav_export_in_flight(), "拒绝不得把在途标志清掉");

    // ③ 终局回执覆盖在途状态。
    assert!(
        host::wait_for_pending_export(),
        "必须有一个刚结束的导出工作线程可 join"
    );
    drain_event_loop();
    let final_receipt = ui.get_module_status().to_string();
    assert!(
        final_receipt.contains("outcome=ok") && !final_receipt.contains("outcome=in-progress"),
        "终局回执必须覆盖在途状态，实得 `{final_receipt}`"
    );
    assert!(
        std::fs::metadata(&target).is_ok_and(|m| m.len() > 0),
        "WAV 必须真落盘"
    );
    assert!(!host::wav_export_in_flight(), "终局后在途标志必须清零");

    // ④ 终局后可以重新进入在途（不是被永久钉死）。
    ui.invoke_export_wav();
    let second = ui.get_module_status().to_string();
    assert!(
        second.contains("outcome=in-progress") && !second.contains("error=export-in-progress"),
        "终局后再次导出必须正常开始，实得 `{second}`"
    );
    assert!(host::wait_for_pending_export(), "第二次 worker 必须可 join");
    drain_event_loop();

    let _ = std::fs::remove_dir_all(&dir);
}

/// ⑤ 源码守卫（纯文本，不建窗）：在途写点在 spawn 之前，重复点击有稳定错误码。
#[test]
fn in_progress_write_precedes_spawn_and_repeat_click_is_coded() {
    let progress_at = HOST
        .find("report_wav_progress(&ui, &target);")
        .expect("on_export_wav 必须调用 report_wav_progress");
    let spawn_at = HOST
        .find("let worker = std::thread::spawn(move || {")
        .expect("on_export_wav 必须仍有 worker");
    assert!(
        progress_at < spawn_at,
        "在途状态必须在 spawn 之前写入（否则 25–30 秒里仍是零反馈）"
    );
    assert!(
        HOST.contains(".compare_exchange("),
        "重复点击必须由原子比较交换接管"
    );
    assert!(
        HOST.contains("\"export-in-progress\""),
        "重复点击必须有稳定错误码 export-in-progress"
    );
    assert!(
        HOST.contains("WAV_EXPORT_IN_FLIGHT.store(false"),
        "终局必须清在途标志"
    );
}
