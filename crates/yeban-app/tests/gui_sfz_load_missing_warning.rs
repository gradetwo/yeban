//! T-FIX-2002189：GUI `load-sfz` 在装载当刻就要把缺样本变成可见警告。
//!
//! 夹具是一份**合法 SFZ**，但 `sample=` 指向不存在的 wav。修复前
//! `load-sfz` 只解析/校验并回 `outcome=ok`，用户看不到缺样本；修复后
//! `build_region_samples` 在装载臂里解码，回执写 `samples_missing=1`，
//! 并且 `report_notice` 让浮动提示带文件名。
//!
//! 本文件只放一个 `#[test]`：`slint::platform::set_platform` 是线程局部的
//! （同 `tests/sfz_missing_opens_library.rs`）。

use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

#[test]
fn gui_load_sfz_reports_missing_sample_at_load_time() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2002189-missing-sample-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let sfz = dir.join("missing-sample.sfz");
    std::fs::write(
        &sfz,
        "<region> sample=missing-kick.wav lokey=0 hikey=127 pitch_keycenter=60\n",
    )
    .expect("写夹具 SFZ");

    let project = yeban_app::bridge::demo_project();
    let view = yeban_app::bridge::ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(Size::new(1200, 700), Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 0)
    })
    .expect("Tier-1 平台");
    let ui = live.ui();

    host::wire_module_actions_with(
        ui,
        None,
        ModulePaths {
            load_sfz: sfz.clone(),
            ..ModulePaths::default()
        },
        std::rc::Rc::new(yeban_app::file_picker::NoPicker),
    );
    ui.invoke_load_sfz();
    assert!(
        ui.get_module_status().as_str().contains("outcome=pending"),
        "load-sfz 回调必须立即返回并显示加载中，不得阻塞 UI 线程"
    );
    assert!(
        host::wait_for_pending_load_sfz(),
        "应存在可确定性等待的后台 load-sfz 工作线程"
    );
    assert!(
        host::drain_pending_load_sfz(ui),
        "后台 load-sfz 结果必须可确定性排空到 UI 线程"
    );

    let status = ui.get_module_status().to_string();
    assert!(
        status.contains("outcome=ok"),
        "装载本身仍是成功；缺样本是成功回执上的警告: {status}"
    );
    assert!(
        status.contains("samples_checked=yes"),
        "装载当刻必须真的核对样本: {status}"
    );
    assert!(
        status.contains("samples_missing=1"),
        "缺样本计数必须进回执: {status}"
    );
    assert!(
        status.contains("samples_missing_first=\"missing-kick.wav\""),
        "回执必须点名缺样本文件: {status}"
    );
    assert!(
        status.contains("samples_fallback=440hz-sine"),
        "回退正弦必须如实进回执: {status}"
    );

    let status_text = ui.get_module_status_text().to_string();
    assert!(
        status_text.contains("缺 1 个样本") && status_text.contains("missing-kick.wav"),
        "回执行人话也必须报缺样本，不能只写\"装载音源 完成\": {status_text}"
    );

    let toast = ui.get_toast_message().to_string();
    assert!(
        toast.contains("1 个采样读不到") && toast.contains("missing-kick.wav"),
        "装载当刻必须有带文件名的可见警告: {toast}"
    );
    assert!(ui.get_show_floating_toast(), "警告必须真的显示");
    assert!(ui.get_toast_is_error(), "缺样本警告必须按错误色显示");
    assert!(
        ui.get_module_status_succeeded(),
        "装载本身成功 ⇒ 回执 ok 位仍为 true；缺样本另用警告表达"
    );

    std::fs::remove_dir_all(&dir).ok();
}
