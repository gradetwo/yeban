//! T-FIX-2005421：WAV 导出覆盖已存在文件须渲染前确认。
//!
//! 三条路径走**同一个**测试函数、同一个窗口、顺序跑（与
//! `tests/wav_export_cancel.rs` 同款骨架：测试后端 +
//! `build_main_window_with_console_tab` + `wire_module_actions_with` +
//! `invoke_export_wav` + `wait_for_pending_export` + 排空事件循环）：
//!
//! 1. 目标已存在 ⇒ 弹覆盖确认层，不渲染、不设在途、不写错误回执；
//! 2. 确认层点「取消」⇒ 不渲染、目标一位不动，`outcome=cancelled` 回执；
//! 3. 再点导出、确认层点「覆盖并导出」⇒ 渲染并原子覆盖，
//!    `outcome=ok` + `overwritten=true`。
//!
//! ⛔ 不拆成三个 `#[test]`：Slint 测试后端绑在初始化线程上，同一文件里
//! 第二个建窗的测试会在另一个线程 panic（"platform was initialized in
//! another thread"）；本仓库的 GUI 判据文件历来一个文件只建一个窗口
//! （`wav_export_cancel.rs` 的第二个测试是纯源码断言，不建窗）。
//!
//! 前提（探针 `probe_2005421_premise.rs`，活尖端 ae66a0d4）：
//! 修复前目标已存在时唯一回应是硬错误回执（`code=CONFLICT`，
//! 「请更换文件名或路径」），738µs 内拒绝（渲染前），没有任何覆盖确认。
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host::{self, ModulePaths, wire_module_actions_with};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};

const NOW_MS: u64 = 1_700_000_000_000;
const SENTINEL: &[u8] = b"SENTINEL-EXISTING-WAV-2005421";

fn drain_event_loop() {
    slint::quit_event_loop().expect("backend must provide proxy");
    slint::run_event_loop().expect("event loop must return");
}

#[test]
fn overwrite_confirm_covers_prompt_cancel_and_replace() {
    yeban_ui_test_port::inspect::install_testing_backend_with_event_loop();
    let dir = std::env::temp_dir().join(format!(
        "yeban-wav-overwrite-5421-{}-{}",
        std::process::id(),
        yeban_model::ids::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("scratch");
    let target = dir.join("out.wav");
    std::fs::write(&target, SENTINEL).expect("write sentinel");

    let project = yeban_model::samples::filled_project();
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<wav-overwrite-5421>", "yeban-app", project.clone(), NOW_MS)
            .expect("open undo session"),
    ));
    let view = ViewState::from_project(&project).expect("projection");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 0).expect("window");
    let mut paths = ModulePaths::from_env();
    paths.export_wav = target.clone();
    let _ = wire_module_actions_with(
        &ui,
        Some(Rc::clone(&undo)),
        paths,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    host::apply_language(&ui, Language::ZhCn);

    // —— 阶段 1：目标已存在 ⇒ 弹确认层，不渲染。——
    // 时长 120 秒：真渲染约需 20 秒，确认层是同步弹出的，<5 秒必到。
    ui.set_export_wav_seconds("120".into());
    let started = std::time::Instant::now();
    ui.invoke_export_wav();
    let elapsed = started.elapsed();
    drain_event_loop();
    assert!(
        ui.get_export_wav_overwrite_prompt(),
        "overwrite prompt must be shown for an existing target"
    );
    assert_eq!(
        ui.get_export_wav_overwrite_target().to_string(),
        target.display().to_string(),
        "prompt must show the resolved target path"
    );
    assert!(
        !host::wav_export_in_flight(),
        "no export worker may be in flight while the prompt is up"
    );
    assert!(
        !ui.get_export_wav_exporting(),
        "exporting flag must stay false while the prompt is up"
    );
    assert!(
        !host::wait_for_pending_export(),
        "no export worker may have been spawned for an existing target"
    );
    let receipt = ui.get_module_status().to_string();
    assert!(
        !receipt.contains("outcome=error"),
        "prompt path must not write an error receipt, got `{receipt}`"
    );
    assert_eq!(
        std::fs::read(&target).expect("read target"),
        SENTINEL,
        "existing file must be untouched"
    );
    assert!(
        elapsed.as_secs() < 5,
        "prompt must appear without rendering, took {elapsed:?}"
    );
    eprintln!("T-FIX-2005421 phase 1 ok: prompt shown, no render, target untouched");

    // —— 阶段 2：点「取消」⇒ 不渲染，目标一位不动。——
    ui.invoke_cancel_export_wav_overwrite();
    drain_event_loop();
    assert!(
        !ui.get_export_wav_overwrite_prompt(),
        "prompt must hide after cancel"
    );
    assert!(
        !host::wav_export_in_flight(),
        "no export worker may be in flight after cancel"
    );
    assert!(
        !host::wait_for_pending_export(),
        "cancel must not have spawned an export worker"
    );
    let receipt = ui.get_module_status().to_string();
    assert!(
        receipt.contains("outcome=cancelled"),
        "cancel must write an outcome=cancelled receipt, got `{receipt}`"
    );
    assert!(
        receipt.contains(&format!("path={}", target.display())),
        "cancel receipt must name the target, got `{receipt}`"
    );
    assert_eq!(
        std::fs::read(&target).expect("read target"),
        SENTINEL,
        "existing file must be untouched"
    );
    eprintln!("T-FIX-2005421 phase 2 ok: cancelled, no render, target untouched");

    // —— 阶段 3：再点导出、点「覆盖并导出」⇒ 渲染并原子覆盖。——
    // 取消后目标仍在（哨兵没动），再导出会再次弹确认层；这次时长改 1 秒，渲染快。
    ui.set_export_wav_seconds("1".into());
    ui.invoke_export_wav();
    assert!(
        ui.get_export_wav_overwrite_prompt(),
        "prompt must be up again before confirming"
    );
    ui.invoke_confirm_export_wav_overwrite();
    assert!(
        host::wait_for_pending_export(),
        "confirm must spawn the export worker"
    );
    drain_event_loop();
    assert!(
        !ui.get_export_wav_overwrite_prompt(),
        "prompt must hide after confirm"
    );
    assert!(
        !host::wav_export_in_flight(),
        "export worker must have finished"
    );
    let receipt = ui.get_module_status().to_string();
    assert!(
        receipt.contains("outcome=ok"),
        "confirm must end with outcome=ok, got `{receipt}`"
    );
    assert!(
        receipt.contains("overwritten=true"),
        "confirm must overwrite the existing file, got `{receipt}`"
    );
    let after = std::fs::read(&target).expect("read target");
    assert_ne!(after, SENTINEL, "existing file must be replaced");
    assert!(
        after.starts_with(b"RIFF"),
        "replacement must be a valid WAV file, got {} bytes",
        after.len()
    );
    eprintln!("T-FIX-2005421 phase 3 ok: confirmed, rendered, overwritten=true");
    let _ = std::fs::remove_dir_all(&dir);
}
