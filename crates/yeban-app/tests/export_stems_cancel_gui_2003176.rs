//! T-FIX-2003176：GUI 分轨导出的单飞、取消入口与终局清态。
//!
//! 单判据（事件循环后端每进程只能装一次）。流程：
//! 1. 点 `export-stems` ⇒ 同步读到 `export-stems-exporting=true`、回执 in-progress；
//! 2. 在途再点 `export-stems` ⇒ 被单飞拒绝（`stems-export-in-progress`）；
//! 3. 点 `cancel-stems-export` ⇒ 令牌置位，worker 在检查点收手；
//! 4. join + 排空 ⇒ 终局回执 `outcome=cancelled`（若取消在首条完成前到达，
//!    也可以是已经 `ok`，但前提是取消那一刻确实在途）、`export-stems-exporting=false`、
//!    在途标志清零、manifest 可读且 `partial:true`。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::host::{ModulePaths, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_ui_test_port::inspect::install_testing_backend_with_event_loop;

const NOW_MS: u64 = 1_700_000_000_000;

fn point_profile_at(root: &PathBuf) {
    // SAFETY: 本文件单判据、无并发读者。
    unsafe { std::env::set_var("USERPROFILE", root) };
}

fn drain_event_loop() {
    slint::quit_event_loop().expect("带事件循环的后端必须提供 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

fn receipt_field<'a>(receipt: &'a str, key: &str) -> Option<&'a str> {
    receipt
        .split(':')
        .find_map(|part| part.strip_prefix(&format!("{key}=")))
}

#[test]
fn stems_export_rejects_second_trigger_and_cancel_clears_state() {
    install_testing_backend_with_event_loop();
    let project: YebanProjectV1 = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<2003176-repro>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
    let ui = host::build_main_window_with_console_tab(&view, &scene, 0).expect("生产窗口");
    let _ = host::wire_module_actions_with(
        &ui,
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    host::wire_aether_actions(
        &ui,
        Rc::clone(&undo),
        Rc::clone(&engine),
        Rc::clone(&view_cell),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    ui.show().expect("活窗口必须能 show");

    let root = std::env::temp_dir().join(format!("yeban-2003176-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    point_profile_at(&root);
    let out_dir = host::stems_output_dir();
    std::fs::create_dir_all(&out_dir).expect("建分轨目录");

    ui.invoke_command_execute("export-stems".into());
    assert!(host::stems_export_in_flight(), "首次点击必须同步进入在途态");
    assert!(
        ui.get_export_stems_exporting(),
        "顶栏按钮必须同步切到导出中（STOP）"
    );
    assert!(
        ui.get_module_status().contains("outcome=in-progress"),
        "首次点击回执必须标 in-progress: {}",
        ui.get_module_status()
    );

    // 第二次触发：单飞拒绝，⛔ 不能并发开第二个 worker。
    ui.invoke_command_execute("export-stems".into());
    let rejected = ui.get_module_status().to_string();
    assert!(
        rejected.contains("stems-export-in-progress"),
        "第二次触发必须被单飞拒绝: {rejected}"
    );
    assert!(
        ui.get_export_stems_exporting(),
        "拒绝第二次不得清掉第一批的导出中态"
    );
    assert!(
        host::stems_export_in_flight(),
        "拒绝第二次不得清掉第一批的在途标志"
    );

    // 取消入口：在途时写下中性在途文案，不谎称完成。
    let in_flight_before_cancel = host::stems_export_in_flight();
    ui.invoke_command_execute("cancel-stems-export".into());
    let cancelling = ui.get_module_status_text().to_string();
    println!("[2003176] cancel-request text={cancelling}");
    assert!(
        !cancelling.contains("已取消") && !cancelling.contains("导出已取消"),
        "取消刚受理时只能写「正在取消」: {cancelling}"
    );

    assert!(
        host::wait_for_pending_export(),
        "取消后必须有一个刚结束的分轨 worker 可 join"
    );
    drain_event_loop();
    let receipt = ui.get_module_status().to_string();
    let text = ui.get_module_status_text().to_string();
    println!("[2003176] terminal receipt={receipt} text={text}");
    assert!(!host::stems_export_in_flight(), "终局必须清在途标志");
    assert!(
        !ui.get_export_stems_exporting(),
        "终局必须把顶栏按钮恢复为 STEM"
    );
    if in_flight_before_cancel {
        assert_eq!(
            receipt_field(&receipt, "outcome"),
            Some("cancelled"),
            "在途取消必须落在 outcome=cancelled: {receipt}"
        );
        assert!(
            receipt_field(&receipt, "missing").is_some(),
            "取消回执必须报缺失条数: {receipt}"
        );
    } else {
        assert_eq!(
            receipt_field(&receipt, "outcome"),
            Some("ok"),
            "取消前已结束则只能是 ok: {receipt}"
        );
    }
    let manifest_path = out_dir.join("stems-manifest.json");
    let manifest_text = std::fs::read_to_string(&manifest_path).expect("终局必须写 manifest");
    let manifest: serde_json::Value =
        serde_json::from_str(&manifest_text).expect("manifest 是 JSON");
    assert_eq!(
        manifest["partial"],
        serde_json::json!(in_flight_before_cancel),
        "在途取消的 manifest 必须 partial=true；已完整结束则 false"
    );
    if in_flight_before_cancel {
        assert_eq!(manifest["cancelled"], serde_json::json!(true));
        assert!(
            manifest["missingTracks"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty()),
            "取消 manifest 必须点名缺失轨: {manifest}"
        );
        assert_eq!(
            manifest["resumeFrom"]["action"],
            serde_json::json!("resumeMissingStems")
        );
    }

    // 终局后再点导出：必须重新被受理（在途标志已清）。
    ui.invoke_command_execute("export-stems".into());
    assert!(host::stems_export_in_flight(), "终局后下一次导出必须被受理");
    assert!(
        host::cancel_and_wait_stems_export(),
        "退出兜底必须能取消并 join"
    );
    drain_event_loop();
    assert!(!host::stems_export_in_flight());
    let _ = std::fs::remove_dir_all(&root);
}
