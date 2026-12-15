//! T-FIX-2019708（2019582 残留 F3）：首启选择器演示主入口与模板警告降级。
//!
//! - 演示导航是新用户主入口：常驻 accent 底/边 + 「先听演示」副题，
//!   无障碍标签含副题（zh/en 双语判据）。
//! - 模板扫描状态/警告不在首屏出现：`startup-scan-status` 只在模板分类
//!   （category >= 3）内显示；警告本体仍在模板列表上方横幅可见，不静默丢弃。
//!
//! 运行（大内存节点；本机内存门禁下不编译 yeban-app 测试目标）：
//! `cargo test -p yeban-app --features ui-test-port --test t2019708_startup_demo_entry`

use slint::{ComponentHandle as _, ModelRc, VecModel};
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::i18n::tr_in;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1600, 1000);
const SCAN_WARNING: &str = "模板扫描完成：3 条，1 处警告（原因见「工程模板 / 我的模板」列表上方）";

fn build_port() -> LivePort<MainWindow> {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let ui = port.ui();
    let weak = ui.as_weak();
    ui.on_startup_category_selected(move |category| {
        if let Some(ui) = weak.upgrade() {
            ui.set_startup_category(category);
            ui.set_startup_selected_entry(-1);
        }
    });
    ui.on_startup_demo_selection_changed(|_| {});
    port
}

fn refresh(port: &mut LivePort<MainWindow>) {
    port.window().request_redraw();
    let _ = port.window().capture().expect("重绘选择器");
    port.refresh_tree(None).expect("重抓控件树");
}

/// zh/en 双语：新副题 msgid 两语都有译文且互不相同（不是回退源串）。
#[test]
fn demo_entry_subtitle_is_translated_zh_and_en() {
    assert_eq!(tr_in(Language::ZhCn, "先听演示"), "先听演示");
    assert_eq!(tr_in(Language::EnUs, "先听演示"), "Listen to a demo first");
}

/// 主入口 + 警告降级：首屏（新建/演示分类）无模板扫描状态条，
/// 模板分类内状态条与列表上方警告横幅都在；演示导航标签含「先听演示」。
#[test]
fn template_scan_warning_stays_inside_template_categories() {
    let mut port = build_port();
    {
        let ui = port.ui();
        host::open_startup_chooser(ui);
        ui.set_startup_scan_status(SCAN_WARNING.into());
        ui.set_startup_scan_warning(true);
        ui.set_startup_warnings(ModelRc::new(VecModel::from(vec![
            slint::SharedString::from("模板 x 解析失败"),
        ])));
        ui.set_startup_category(0);
    }
    refresh(&mut port);
    let nav = port
        .tree()
        .find_by_id("startup-nav-demos")
        .expect("演示导航必须在控件树里");
    assert!(
        nav.label.contains("先听演示") || nav.label.contains("Listen to a demo first"),
        "演示主入口标签必须含副题，实际 {:?}",
        nav.label
    );
    assert!(
        port.tree().find_by_id("startup-scan-status").is_none(),
        "首屏（新建分类）不得出现模板扫描警告状态条"
    );

    port.ui().set_startup_category(2);
    refresh(&mut port);
    assert!(
        port.tree().find_by_id("startup-scan-status").is_none(),
        "演示分类不得出现模板扫描警告状态条"
    );

    port.ui().set_startup_category(3);
    refresh(&mut port);
    assert!(
        port.tree().find_by_id("startup-scan-status").is_some(),
        "模板分类内必须仍能看到扫描状态（不静默丢警告）"
    );
    assert!(
        port.tree().find_by_id("startup-chooser-warnings").is_some(),
        "模板列表上方警告横幅必须仍可见"
    );
}
