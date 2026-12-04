// @ui-declaration-guard: 本文件含声明面契约判据（面板源码无硬编码连接结论的声明），行为面由同文件活窗口测试覆盖；声明判据以 declares_ 命名。
//! 判据：MCP 状态面板在真实窗口里可见，且四格读数**跟着宿主写入的真实状态变**。
//!
//! 这是 `T-FIX-2005132` 的界面落地判据。它故意不检查某个固定中文串：
//! `@tr` 会按当前 locale 输出（CI 可能是 en-US），断言固定中文等于把翻译层
//! 变成红。这里检查的是**行为**：
//!
//! 1. 默认态（宿主还没写）面板关着 ⇒ 控件树里没有 `mcp-status-panel`；
//! 2. 打开后四个语义节点都在窗口几何内；
//! 3. 宿主写"未挂载" ⇒ 连接格文本 A；写"已连接 + 可写 + 端点 + 2 个在途"
//!    ⇒ 连接/模式/监听/活动四格**都变**，且不再是 A（证明不是写死的字面量）；
//! 4. 关掉 ⇒ 面板离场。
//!
//! 真实挂载 → 宿主写入的那条端到端链在 `tests/mcp_status_panel_live.rs`
//! （`in-process-mcp` feature）里证；本文件证界面本身。

#![allow(unused)]

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Size, UiTestPort as _};

fn live() -> LivePort<MainWindow> {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    LivePort::new(Size::new(1920, 1080), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口")
}

fn value(port: &LivePort<MainWindow>, id: &str) -> String {
    port.tree()
        .find_by_id(id)
        .and_then(|node| node.value.clone())
        .unwrap_or_else(|| panic!("`{id}` 必须带 accessible-value"))
}

#[test]
fn panel_is_absent_by_default_and_shows_host_state_when_opened() {
    let mut port = live();

    // 默认：面板关、宿主默认属性是未挂载。
    assert!(!port.ui().get_mcp_panel_open(), "面板默认必须关着");
    assert!(!port.ui().get_mcp_connected(), "宿主默认必须是未连接");
    port.refresh_tree(None).expect("默认控件树");
    assert!(
        find_by_accessible_id(port.ui(), "mcp-status-panel").is_none(),
        "默认帧里不得有 MCP 面板（默认外观不变）"
    );

    // 未挂载态写进界面并打开。
    host::publish_mcp_status(port.ui(), &host::McpStatusView::default());
    port.ui().set_mcp_panel_open(true);
    port.refresh_tree(None).expect("打开后的控件树");

    let panel = find_by_accessible_id(port.ui(), "mcp-status-panel")
        .expect("打开 mcp-panel-open 后运行时树必须含 mcp-status-panel");
    let bounds = port
        .tree()
        .find_by_id("mcp-status-panel")
        .and_then(|node| node.bounds)
        .expect("面板必须有几何");
    assert!(
        bounds.x >= 0
            && bounds.y >= 0
            && (bounds.x as u32) + bounds.width <= 1920
            && (bounds.y as u32) + bounds.height <= 1080,
        "面板必须完整落在 1920×1080 窗口内，实际 {bounds:?}"
    );
    for id in [
        "mcp-status-connection-value",
        "mcp-status-mode-value",
        "mcp-status-listen-value",
        "mcp-status-activity-value",
    ] {
        assert!(
            find_by_accessible_id(port.ui(), id).is_some(),
            "面板四格必须有语义节点 `{id}`"
        );
    }

    let disconnected = value(&port, "mcp-status-connection-value");
    assert!(!disconnected.is_empty(), "未连接格不得为空");
    assert!(
        !value(&port, "mcp-status-listen-value").contains("127.0.0.1"),
        "未挂载时监听格不应出现一个编出来的环回端点"
    );

    // 真实挂载形状写入：连接/模式/监听/活动全部变化。
    let status = host::McpStatusView {
        connected: true,
        writable: true,
        endpoint: "http://127.0.0.1:45123/mcp".to_owned(),
        active_requests: 2,
    };
    host::publish_mcp_status(port.ui(), &status);
    port.refresh_tree(None).expect("已连接态控件树");

    assert!(port.ui().get_mcp_connected(), "宿主状态必须落到属性");
    assert!(port.ui().get_mcp_writable());
    assert_eq!(port.ui().get_mcp_endpoint(), "http://127.0.0.1:45123/mcp");
    assert_eq!(port.ui().get_mcp_active_requests(), 2);
    assert_eq!(
        port.tree()
            .find_by_id("mcp-status-panel")
            .map(|node| node.role.as_str().to_owned())
            .as_deref(),
        Some("region")
    );

    let connected = value(&port, "mcp-status-connection-value");
    assert_ne!(
        connected, disconnected,
        "连接格必须随宿主状态变化（不是写死的字面量）"
    );
    assert!(
        value(&port, "mcp-status-mode-value").contains("HTTP"),
        "模式格必须显示形态 A 的进程内 HTTP"
    );
    assert!(
        value(&port, "mcp-status-listen-value").contains("127.0.0.1:45123"),
        "监听格必须显示真实端点"
    );
    let active = value(&port, "mcp-status-activity-value");
    assert_ne!(
        active,
        value(&port, "mcp-status-mode-value"),
        "活动格必须独立于模式格"
    );

    // 活动数单独变化（心跳路径）。
    host::publish_mcp_activity(port.ui(), 0);
    port.refresh_tree(None).expect("活动数归零控件树");
    assert_ne!(
        value(&port, "mcp-status-activity-value"),
        active,
        "心跳写入 0 后活动格必须变化"
    );

    // 关掉 ⇒ 节点离场。
    port.ui().set_mcp_panel_open(false);
    port.refresh_tree(None).expect("关闭后的控件树");
    assert!(
        find_by_accessible_id(port.ui(), "mcp-status-panel").is_none(),
        "关闭后 MCP 面板必须离场"
    );
}

#[test]
#[ignore = "manual/evidence-only: 需要人眼看截图；数据结构证据由上面两条判据覆盖"]
fn mcp_status_panel_renders_a_non_black_evidence_frame() {
    let mut port = live();
    let status = host::McpStatusView {
        connected: true,
        writable: true,
        endpoint: "http://127.0.0.1:45123/mcp".to_owned(),
        active_requests: 1,
    };
    host::publish_mcp_status(port.ui(), &status);
    port.ui().set_mcp_panel_open(true);
    port.refresh_tree(None).expect("证据帧控件树");
    let image = port.window().capture().expect("抓一帧");
    let path = yeban_ui_test_port::render::write_artifact("mcp-status-panel-1920", &image)
        .expect("写 PNG");
    println!("MCP 状态面板证据帧: {}", path.display());
}

#[test]
fn declares_panel_source_has_no_hardcoded_connection_verdict() {
    // 声明级守卫：状态文案必须来自 `root.connected`，⛔ 不允许两个分支都写死成
    // 同一句"已连接"（那会在没有挂载时撒谎）。
    let panel = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/dialogs/mcp_status_panel.slint"),
    )
    .expect("读 mcp_status_panel.slint");
    assert!(
        panel.contains("root.connected ? @tr(\"已连接\") : @tr(\"未连接\")"),
        "连接格必须是 connected 的两个分支"
    );
    assert!(
        panel.contains(
            "root.connected\n        ? @tr(\"形态 A · 进程内 HTTP · {}\", root.authority-label)"
        ),
        "模式格必须由 connected + 真实 authority 拼出"
    );
    assert!(
        panel.contains("root.connected\n        ? @tr(\"监听中 · {}\", root.endpoint)"),
        "监听格必须使用真实 endpoint"
    );
    assert!(
        !panel.contains("connected: true;"),
        "面板不得自己把 connected 默认成 true"
    );

    let app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    for binding in [
        "connected: root.mcp-connected;",
        "writable: root.mcp-writable;",
        "endpoint: root.mcp-endpoint;",
        "active-requests: root.mcp-active-requests;",
    ] {
        assert!(
            app.contains(binding),
            "app.slint 必须把 `{binding}` 透传给面板"
        );
    }
}
