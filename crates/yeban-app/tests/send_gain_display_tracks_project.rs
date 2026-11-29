// @ui-declaration-guard: 本文件含声明面契约判据（读源码核声明/注册），行为判据在同文件活窗口测试中；声明判据以 contract_ 命名。
//! ⭐ T-FIX-998：混音台发送区显示**真实发送电平**，不是硬编码装饰值。
//!
//! 反向腿（改回硬编码 ⇒ 本判据红）：
//!   - 把 `ui/lower_dock.slint` 的 `-12.0dB / -8.5dB / -14.0dB` 装饰值放回去 ⇒ 判据 A 红；
//!   - 把 `host::apply_view` 的 `set_send_gain_labels(ViewState::send_gain_labels())` 换成常量 ⇒ 判据 B 红。

#![allow(unused)]
use slint::Model;
use yeban_app::bridge::{ViewState, send_aux_target, send_strip_track};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_model::ids::EntityId;
use yeban_model::project::{RoutingEdge, RoutingKind, YebanProjectV1};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::inspect::tree_from_element_root;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::tree::ControlTree;

const WINDOW: Size = Size::new(1440, 900);

/// 在展示轨上加一条 `SendToAux` 出边，增益为给定值（夹具，不提交 Op）。
fn project_with_send_gain(gain_db: f32) -> YebanProjectV1 {
    let mut project = filled_project();
    let source = send_strip_track(&project)
        .expect("filled_project 有展示轨")
        .id;
    let destination = send_aux_target(&project)
        .expect("filled_project 有 aux 轨")
        .id;
    let id = EntityId::new();
    project.routing_graph.edges.insert(
        id,
        RoutingEdge {
            id,
            source_node: source,
            destination_node: destination,
            kind: RoutingKind::SendToAux,
            gain_db: Some(gain_db),
            source_lane: None,
            dest_lane: None,
        },
    );
    project
}

/// 一条 Tier-1 活窗口（Tab 1 = 混音台页，发送条在通道条上，走生产构造入口）。
fn live_window(view: &ViewState) -> LivePort<MainWindow> {
    let scene = DemoScene::from_view(view);
    LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(view, &scene, 1)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口")
}

/// 运行时树里所有 `mixer-send-gain-*` 的显示文本。
fn displayed_gain_labels(window: &MainWindow) -> Vec<String> {
    let json = tree_from_element_root(window, None)
        .expect("运行时控件树")
        .dump_json();
    let tree = ControlTree::from_json(&json).expect("JSON 必须能被同一套校验读回");
    tree.iter()
        .filter(|node| node.id.starts_with("mixer-send-gain-"))
        .map(|node| node.label.clone())
        .collect()
}

/// 静态契约：硬编码装饰 dB 必须删干净（行为证据在下一条活窗口判据）。
#[test]
fn contract_lower_dock_source_lists_no_fixed_send_levels() {
    let dock_src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/lower_dock.slint"),
    )
    .expect("读 lower_dock.slint");
    for fake in ["-12.0dB", "-8.5dB", "-14.0dB"] {
        assert!(
            !dock_src.contains(fake),
            "硬编码装饰发送值 {fake} 必须删除（信息污染）"
        );
    }
}

#[test]
fn mixer_send_display_tracks_project_gain() {
    // 显示值来自工程发送边，且随工程值变化。
    let view_a = ViewState::from_project(&project_with_send_gain(-7.25)).expect("投影 A");
    let live_a = live_window(&view_a);
    live_a.ui().set_console_maximized(true);
    let model_a: Vec<String> = live_a
        .ui()
        .get_send_gain_labels()
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert!(
        model_a.iter().any(|label| label.contains("-7.25")),
        "真实发送电平必须进显示数组: {model_a:?}"
    );
    let shown_a = displayed_gain_labels(live_a.ui());
    assert!(
        shown_a.iter().any(|label| label.contains("-7.25")),
        "活窗口必须显示工程里的发送值 -7.25: {shown_a:?}"
    );

    // 同一活窗口重投影 B（Tier-1 平台每进程只初始化一次，⛔ 同一判据里建第二个窗口）。
    let view_b = ViewState::from_project(&project_with_send_gain(3.5)).expect("投影 B");
    host::apply_view(live_a.ui(), &view_b, 1440.0, 0.0);
    let shown_b = displayed_gain_labels(live_a.ui());
    assert!(
        shown_b.iter().any(|label| label.contains("3.5")),
        "工程发送值改为 3.5 ⇒ 活窗口显示必须随之改变: {shown_b:?}"
    );
    assert_ne!(shown_a, shown_b, "显示值必须随工程发送值变化（不是常量）");
}
