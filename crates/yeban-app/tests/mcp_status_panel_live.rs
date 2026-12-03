//! 判据（`in-process-mcp` feature）：MCP 状态面板的四个读数确实来自**真挂载**
//! 与**真传输层**，不是宿主自编。
//!
//! 红对照（同一份测试放回修改前）：
//! - `InProcessMcp::active_requests` / `activity_handle` 不存在 ⇒ 编译红；
//! - `host::publish_mcp_status` 不存在 ⇒ 编译红；
//! - 把 `connected: true` 写死 ⇒ 本文件第 ② 条（未挂载 → 断开）红。
#![cfg(feature = "in-process-mcp")]
#![allow(unused)]

use std::net::TcpStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::mcp_mount::{InProcessMcp, SessionSource};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_model::samples::filled_project;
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

fn status_of(mount: &InProcessMcp) -> host::McpStatusView {
    host::McpStatusView {
        connected: true,
        writable: mount.project_authority().is_writable(),
        endpoint: mount.endpoint(),
        active_requests: mount.active_requests(),
    }
}

#[test]
fn panel_reads_real_mount_permissions_endpoint_and_active_requests() {
    let mut port = live();

    // ① 未挂载：宿主写默认形状 ⇒ 面板属性必须断开。
    host::publish_mcp_status(port.ui(), &host::McpStatusView::default());
    assert!(!port.ui().get_mcp_connected());
    assert!(!port.ui().get_mcp_writable());
    assert_eq!(port.ui().get_mcp_endpoint(), "");
    assert_eq!(port.ui().get_mcp_active_requests(), 0);

    // ② 真挂载：read-only 的 InMemory 会话 + 系统分配的环回端点。
    let mount = InProcessMcp::start_for_project(
        true,
        filled_project(),
        SessionSource::InMemory(PathBuf::from("sample.yeban")),
        std::iter::empty(),
    )
    .expect("挂载请求必须成功")
    .expect("requested=true 必须真的挂上");
    assert!(mount.address().ip().is_loopback(), "面板端点必须是环回");

    let status = status_of(&mount);
    assert!(status.connected);
    assert!(
        !status.writable,
        "InMemory 会话是只读权限，面板不得显示单写者"
    );
    assert_eq!(status.endpoint, mount.endpoint());
    host::publish_mcp_status(port.ui(), &status);
    assert!(port.ui().get_mcp_connected());
    assert!(!port.ui().get_mcp_writable());
    assert_eq!(port.ui().get_mcp_endpoint(), mount.endpoint());
    assert_eq!(port.ui().get_mcp_active_requests(), 0);

    // ③ 真连接：TCP 连上并**不立刻发请求**（服务端的连接计数在 accept 后、
    // handle_stream 读请求前 +1）⇒ 在途数必须从 0 变 1；断开后回到 0。
    let stream = TcpStream::connect(mount.address()).expect("连接真实监听口");
    let deadline = Instant::now() + Duration::from_secs(2);
    while mount.active_requests() == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let active = mount.active_requests();
    assert_eq!(
        active, 1,
        "真连接在途数必须为 1；实际 {active}（宿主不得显示假 0）"
    );
    host::publish_mcp_status(port.ui(), &status_of(&mount));
    assert_eq!(port.ui().get_mcp_active_requests(), 1);

    drop(stream);
    let deadline = Instant::now() + Duration::from_secs(2);
    while mount.active_requests() != 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    host::publish_mcp_activity(port.ui(), mount.active_requests());
    assert_eq!(mount.active_requests(), 0, "断开后连接数必须归零");
    assert_eq!(port.ui().get_mcp_active_requests(), 0);

    // ④ 挂载释放 ⇒ 再次写默认形状，面板必须如实断开（不是停在最后一帧）。
    drop(mount);
    host::publish_mcp_status(port.ui(), &host::McpStatusView::default());
    assert!(!port.ui().get_mcp_connected());
    assert_eq!(port.ui().get_mcp_active_requests(), 0);
}
