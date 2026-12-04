//! T-FIX-2002189 / T-FIX-2003037：GUI `load-sfz` 在装载当刻核对样本字节。
//!
//! 夹具是一份**合法 SFZ**，但 `sample=` 指向不存在的 wav。当前口径是
//! T-FIX-2003037 的字节门槛：缺样本 ⇒ `outcome=error:error=sfz-missing-samples`
//! （⛔ 不写 loaded_sfz、⛔ 不谎报成功），同时 `report_notice` 让浮动提示带文件名。
//! T-FIX-2005036 只把这条装载移到后台并确定性排空，不改变上述终态语义。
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
        status.contains("outcome=error"),
        "T-FIX-2003037：缺样本必须响亮失败，不得谎报成功: {status}"
    );
    assert!(
        status.contains("error=sfz-missing-samples"),
        "错误码必须点名缺样本: {status}"
    );
    assert!(
        status.contains("missing_samples=1"),
        "缺样本计数必须进回执: {status}"
    );
    assert!(
        status.contains("missing_sample_files=\"missing-kick.wav\""),
        "回执必须点名缺样本文件: {status}"
    );

    let status_text = ui.get_module_status_text().to_string();
    assert!(
        status_text.contains("缺 1 个文件") && status_text.contains("missing-kick.wav"),
        "回执行人话也必须报缺样本，不能只写\"装载音源 完成\": {status_text}"
    );

    let toast = ui.get_toast_message().to_string();
    assert!(
        toast.contains("1 个采样读不到") && toast.contains("missing-kick.wav"),
        "装载当刻必须有带文件名的可见警告: {toast}"
    );
    assert!(
        toast.contains("装载失败") && !toast.contains("装载成功"),
        "字节门槛失败后，警告不得再写「装载成功」: {toast}"
    );
    assert!(ui.get_show_floating_toast(), "警告必须真的显示");
    assert!(ui.get_toast_is_error(), "缺样本警告必须按错误色显示");
    assert!(
        !ui.get_module_status_succeeded(),
        "字节门槛不过 ⇒ 回执 ok 位必须为 false，⛔ 不把缺样本当成功"
    );

    std::fs::remove_dir_all(&dir).ok();
}
