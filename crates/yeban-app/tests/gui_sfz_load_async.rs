//! T-FIX-2004540：GUI `load-sfz` 后台化与确定性排空验收判据。
//!
//! 验证：
//! 1. `invoke_load_sfz()` 立即返回（不在 UI 线程同步阻塞），同步可见 `outcome=pending`
//!    与人话「装载音源 加载中…」且 `load_sfz_in_flight() == true`；
//! 2. 在途期间重入调用 `invoke_load_sfz()` 被结构化拒绝（`code=busy`），不开第二个线程；
//! 3. `wait_for_pending_load_sfz()` + `drain_pending_load_sfz(ui)` 确定性排空后：
//!    `load_sfz_in_flight() == false`，回执与缺样本可见警告与既有口径完全一致；
//! 4. 错误路径（非法 SFZ 文本）排空后回 `outcome=error` 且 `module_status_succeeded == false`。

use std::time::Instant;

use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

#[test]
fn gui_load_sfz_runs_in_background_and_drains_deterministically() {
    let dir = std::env::temp_dir().join(format!("yeban-t2004540-async-sfz-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");

    // 1. 合法 SFZ（带 1 个缺失样本，用来同时核对缺样本回执与可见警告口径）。
    let sfz_missing = dir.join("missing.sfz");
    std::fs::write(
        &sfz_missing,
        "<region> sample=missing-snare.wav lokey=0 hikey=127 pitch_keycenter=60\n",
    )
    .expect("写缺样本夹具 SFZ");

    let project = yeban_app::bridge::demo_project();
    let view = yeban_app::bridge::ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(Size::new(1200, 700), Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 0)
    })
    .expect("Tier-1 平台");
    let ui = live.ui();

    let paths = std::rc::Rc::new(std::cell::RefCell::new(ModulePaths {
        load_sfz: sfz_missing.clone(),
        ..ModulePaths::default()
    }));
    host::wire_module_actions_with_shared(
        ui,
        None,
        std::rc::Rc::clone(&paths),
        None,
        std::rc::Rc::new(yeban_app::file_picker::NoPicker),
    );

    // 回调必须立即返回，且同步呈现加载中状态。
    let t0 = Instant::now();
    ui.invoke_load_sfz();
    let elapsed = t0.elapsed();
    assert!(
        elapsed.as_millis() < 200,
        "load-sfz 回调必须在 UI 线程立即返回，实际耗时 {elapsed:?}"
    );
    assert!(
        host::load_sfz_in_flight(),
        "回调返回后后台装载必须处于在途态"
    );
    assert_ne!(
        host::sfz_load_state(),
        host::SfzLoadState::Idle,
        "回调返回后装载状态机必须不在 Idle（Loading 或 Ready）"
    );
    let pending_status = ui.get_module_status().to_string();
    assert!(
        pending_status.contains("outcome=pending"),
        "回调返回当下必须写 outcome=pending: {pending_status}"
    );
    let pending_text = ui.get_module_status_text().to_string();
    assert!(
        pending_text.contains("加载中"),
        "加载中期间人话状态必须可见: {pending_text}"
    );

    // 在途期间重复触发必须被拒绝，不开第二个线程。
    ui.invoke_load_sfz();
    let busy_status = ui.get_module_status().to_string();
    assert!(
        busy_status.contains("error=busy"),
        "在途期间重入必须结构化拒绝 (error=busy): {busy_status}"
    );

    // 确定性等待后台线程完成并排空到 UI 线程。
    assert!(
        host::wait_for_pending_load_sfz(),
        "应能确定性 join 后台 load-sfz 工作线程"
    );
    // T-FIX-2003037 样本字节门槛：缺样本不进成功臂，终态为 Ready(Error)。
    assert_eq!(
        host::sfz_load_state(),
        host::SfzLoadState::Ready {
            outcome: host::SfzLoadOutcome::Error
        },
        "缺样本时后台线程完成后状态机必须是 Ready(Error)，结果待排空"
    );
    assert!(
        host::drain_pending_load_sfz(ui),
        "排空应消费到一条完成的后台结果"
    );
    assert!(!host::load_sfz_in_flight(), "排空后在途标志必须归零");
    assert_eq!(
        host::sfz_load_state(),
        host::SfzLoadState::Idle,
        "排空后状态机必须回 Idle"
    );

    // 校验终态回执与缺样本可见警告与现口径一致（2003037：缺样本落错误回执）。
    let final_status = ui.get_module_status().to_string();
    assert!(
        final_status.contains("outcome=error")
            && final_status.contains("missing_samples=1")
            && final_status.contains("missing-snare.wav"),
        "排空后回执口径必须与现口径一致: {final_status}"
    );
    assert!(!ui.get_module_status_succeeded());
    let toast = ui.get_toast_message().to_string();
    assert!(
        toast.contains("missing-snare.wav")
            && ui.get_show_floating_toast()
            && ui.get_toast_is_error(),
        "缺样本可见警告必须落地: {toast}"
    );

    // 2. 错误路径：非法 UTF-8 字节 SFZ，排空后应落 outcome=error 且释放忙态。
    let sfz_bad = dir.join("invalid.sfz");
    std::fs::write(&sfz_bad, [0xff_u8, 0xfe, 0x00, 0x80]).expect("写损坏 SFZ");
    paths.borrow_mut().load_sfz = sfz_bad;

    ui.invoke_load_sfz();
    assert!(ui.get_module_status().as_str().contains("outcome=pending"));
    assert!(host::wait_for_pending_load_sfz());
    assert_eq!(
        host::sfz_load_state(),
        host::SfzLoadState::Ready {
            outcome: host::SfzLoadOutcome::Error
        },
        "失败路径后台线程完成后状态机必须是 Ready(Error)"
    );
    assert!(host::drain_pending_load_sfz(ui));
    assert!(!host::load_sfz_in_flight());
    assert_eq!(
        host::sfz_load_state(),
        host::SfzLoadState::Idle,
        "失败路径排空后状态机必须回 Idle"
    );
    let err_status = ui.get_module_status().to_string();
    assert!(
        err_status.contains("outcome=error"),
        "失败路径排空后必须写 outcome=error: {err_status}"
    );
    assert!(!ui.get_module_status_succeeded());

    let _ = std::fs::remove_dir_all(&dir);
}
