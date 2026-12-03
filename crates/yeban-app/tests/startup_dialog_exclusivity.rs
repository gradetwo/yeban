//! 判据：启动双弹窗互斥 · 导出对话框可见 · 诊断菜单门禁
//! （T-FIX-2004872 重做 T-FIX-1871，base `bdccf1ed`）。
//!
//! 原问题（`ISS-MX1ZK074-81A761`）是三条，本文件逐条钉住：
//!
//! 1. **双连弹窗**：`main.rs` 不带 `--open` 时会先开启动选择器、再调
//!    `help::show_onboarding_if_first_launch`。两条“自动打开”路原先没有互斥，
//!    用户在选择器里点 Cancel，引导立刻盖上来 —— 看起来像 Cancel 没生效。
//!    修法：选择器优先（引导侧看到选择器开着就直接 `false`），选择器侧反向
//!    收起引导，**两个方向**都钉在这里。
//! 2. **Export Audio 点了没反应**：导出对话框其实已在后台打开，只是被引导
//!    遮罩盖住。修法：`on_open_export_wav` 打开前先让引导与选择器让位 ⇒
//!    断言“属性为真且导出面板真的进了运行时树”，不是只看属性。
//! 3. **诊断菜单混入开发工具**：`YEBAN_DEBUG_TOOLS=1` 才可见。
//!    这里钉解析表（纯函数，⛔ 不抢进程环境变量）+ 生产默认关。
//!
//! ⚠ 单 `#[test]`：Slint 平台每线程只能装一次。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
// 本判据只用到 `live_surface.rs` 的一部分 ⇒ 其余项在本测试目标里是 dead_code，
// 而 `-D warnings` 会判红（与 `ai_drawer_key_ui.rs` 同一处理）。
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle;
use yeban_app::help;
use yeban_app::host;
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::port::Permission;

#[test]
fn startup_dialogs_are_mutually_exclusive_and_export_stays_visible() {
    let project = yeban_model::samples::filled_project();
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::ReadOnly,
            ..LiveWiringOptions::default()
        },
    )
    .expect("活界面 + Tier-1 执行面");
    let window = slint::ComponentHandle::clone_strong(ui.ui());

    // ① 起点：四个读数全是关。`debug-tools-visible` 在这里必须是假 ——
    //    判据进程没有设 `YEBAN_DEBUG_TOOLS`，生产装配不许自带调试入口。
    assert!(!window.get_startup_chooser_open(), "起点：选择器必须关着");
    assert!(!window.get_onboarding_open(), "起点：引导必须关着");
    assert!(!window.get_export_wav_open(), "起点：导出对话框必须关着");
    assert!(
        !window.get_debug_tools_visible(),
        "没有 YEBAN_DEBUG_TOOLS 时 debug-tools-visible 必须为假（开发入口不许默认可见）"
    );

    // ② 选择器优先：它开着时引导不自动打开，且函数自己如实返回 `false`
    //    （调用方据此知道“本次没弹”，不会误以为弹过）。
    window.set_startup_chooser_open(true);
    assert!(
        !help::show_onboarding_if_first_launch(&window),
        "选择器开着时 show_onboarding_if_first_launch 必须返回 false"
    );
    assert!(
        !window.get_onboarding_open(),
        "选择器开着时引导不许自动打开：否则 Cancel 后立刻补弹第二个遮罩"
    );

    // ③ 反向互斥：引导开着时手动/自动开选择器，引导必须先让位。
    window.set_startup_chooser_open(false);
    window.set_onboarding_open(true);
    host::open_startup_chooser(&window);
    assert!(window.get_startup_chooser_open(), "开选择器后它必须在");
    assert!(
        !window.get_onboarding_open(),
        "开选择器必须收起引导：两个自动弹窗不许同屏"
    );

    // ④ 最坏情形（人为把两个都置真）下点“导出音频”：导出必须真的可见，
    //    两个启动遮罩都必须让位。断言看的是运行时无障碍树，不是属性。
    window.set_startup_chooser_open(true);
    window.set_onboarding_open(true);
    window.invoke_open_export_wav();
    assert!(
        window.get_export_wav_open(),
        "open-export-wav 之后导出对话框属性必须为真"
    );
    assert!(
        !window.get_onboarding_open(),
        "导出打开前必须收起引导：否则导出在后台、用户只看到导览遮罩（原症状）"
    );
    assert!(
        !window.get_startup_chooser_open(),
        "导出打开前必须收起启动选择器"
    );
    assert!(
        find_by_accessible_id(&window, "export-wav-close-button").is_some(),
        "导出对话框必须真的进运行时树（属性为真但没进树 = 仍然看不见）"
    );
    assert!(
        find_by_accessible_id(&window, "startup-chooser-close-button").is_none(),
        "让位之后选择器必须离开运行时树"
    );

    // ⑤ 诊断菜单门禁的解析表：只有 `1` / `true`（大小写不敏感）才开，
    //    其余一律关（含空串、`0`、`yes`、`True!` 这类“像真值”的写法）。
    for raw in [
        None,
        Some(""),
        Some("0"),
        Some("yes"),
        Some("True!"),
        Some("2"),
    ] {
        assert!(
            !host::debug_tools_flag(raw),
            "debug_tools_flag({raw:?}) 必须是 false（未知值不许开调试入口）"
        );
    }
    for raw in [Some("1"), Some("true"), Some("TRUE"), Some("True")] {
        assert!(
            host::debug_tools_flag(raw),
            "debug_tools_flag({raw:?}) 必须是 true"
        );
    }
}
