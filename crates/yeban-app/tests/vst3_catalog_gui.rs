//! T-FIX-1001：VST3 精选目录的 GUI 入口与失败回执（活窗口判据）。
//!
//! 判据：
//! 1. 打开插件面板后，精选目录的标题/搜索/状态三个语义元素都在控件树里，
//!    且行数组非空（目录快照解析成功）；
//! 2. 搜索把行过滤到唯一命中（sforzando）；
//! 3. 对没有本平台构建的条目点下载 ⇒ 状态行立刻变红并说明未下载任何文件；
//!    对不存在的 id ⇒ 同样响亮，而不是静默。

#![allow(unused)]

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1440, 900);

struct Rig {
    port: LivePort<MainWindow>,
}

impl Rig {
    fn new() -> Self {
        let project = yeban_app::bridge::demo_project();
        let view = ViewState::from_project(&project).expect("夹具工程必须能投影");
        let scene = DemoScene::from_view(&view);
        let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
            host::build_main_window(&view, &scene)
        })
        .expect("Tier-1 平台 + 主窗口");
        host::wire_vst3_catalog(port.ui());
        let mut rig = Self { port };
        rig.port.ui().set_plugin_panel_open(true);
        rig.port.refresh_tree(None).expect("必须能抓控件树");
        rig
    }

    fn ui(&self) -> &MainWindow {
        self.port.ui()
    }

    fn has(&self, id: &str) -> bool {
        self.port.tree().find_by_id(id).is_some()
    }

    fn status(&self) -> (String, bool) {
        (
            self.ui().get_vst3_catalog_status().to_string(),
            self.ui().get_vst3_catalog_status_is_error(),
        )
    }
}

#[test]
fn catalog_section_lists_and_reports_missing_platform_loudly() {
    let mut rig = Rig::new();
    assert!(rig.has("vst3-catalog-title"), "精选目录标题必须在控件树里");
    assert!(rig.has("vst3-catalog-search"), "搜索框必须在控件树里");
    assert!(rig.has("vst3-catalog-status"), "状态行必须在控件树里");

    let all = rig.ui().get_vst3_catalog_ids().row_count();
    assert!(
        all >= 26,
        "内置目录至少 26 条，实测 {all}（解析失败会被状态行报红）"
    );
    let (status, is_error) = rig.status();
    assert!(!is_error, "目录加载不应报错: {status}");

    rig.ui()
        .invoke_vst3_catalog_search_changed("sforzando".into());
    rig.port.refresh_tree(None).expect("搜索后重抓控件树");
    let filtered = rig.ui().get_vst3_catalog_ids().row_count();
    assert_eq!(filtered, 1, "搜索 sforzando 必须只剩一行");

    rig.ui().invoke_vst3_catalog_install("sforzando".into());
    let (status, is_error) = rig.status();
    assert!(is_error, "没有 Linux 构建时必须红: {status}");
    assert!(
        status.contains("没有") && status.contains("linux"),
        "失败回执必须说明平台缺失，实测 {status}"
    );
    assert!(
        status.contains("未下载"),
        "失败回执必须说明没有下载任何文件，实测 {status}"
    );

    rig.ui()
        .invoke_vst3_catalog_install("no-such-plugin".into());
    let (status, is_error) = rig.status();
    assert!(
        is_error && status.contains("no-such-plugin"),
        "未知 id 必须响亮: {status}"
    );
}
