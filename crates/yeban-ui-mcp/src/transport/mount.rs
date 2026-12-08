//! **产品形态的挂载**：把 UI 控制面挂成一个"只绑环回 + Bearer 令牌 + 可停可释放"的

use std::net::SocketAddr;
use std::path::PathBuf;

use yeban_mcp::security::{BearerToken, SecurityError, TokenFile};
use yeban_mcp::transport::http::HttpError;

use crate::service::UiService;
use crate::transport::UI_MCP_PATH;
use crate::transport::http::UiHttpServer;

/// 挂载 / 落令牌过程中的失败。
#[derive(Debug, thiserror::Error)]
pub enum MountError {
    /// 绑定 / 回读地址 / 泵一个连接失败（[`UiHttpServer`] 的既有错误）。
    #[error("UI 控制面环回传输失败: {0}")]
    Http(#[from] HttpError),
    /// 令牌无法按 `0600` 落到目标路径（家目录不可用 / 非 Unix / I/O）。
    #[error("会话令牌落盘失败: {0}")]
    Token(#[from] SecurityError),
}

/// 一个**已经绑好、还没开始服务**的 UI 控制面环回挂载。
pub struct UiHttpMount {
    /// 监听 socket（`bind_loopback` 已经回读断言过它是环回，并且切成了非阻塞）。
    server: UiHttpServer,
    /// 绑定后回读到的地址（便于报错时点名，也便于宿主打印端点）。
    address: SocketAddr,
    /// 这个会话期望的令牌（`Debug` 是脱敏的；**不要**把它写进日志）。
    token: BearerToken,
}

/// 手写而不是 `derive`：`UiService` 不是 `Debug`（它内含执行面 trait 对象），
impl std::fmt::Debug for UiHttpMount {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UiHttpMount")
            .field("address", &self.address)
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}

impl UiHttpMount {
    /// 绑定 `127.0.0.1:0`（**只绑环回**、端口由系统分配、绑后回读断言），并把监听
    pub fn bind_loopback(service: UiService) -> Result<Self, MountError> {
        let server = UiHttpServer::bind_loopback(service)?;
        let address = server.local_addr()?;
        let token = server.token();
        server.set_nonblocking(true)?;
        Ok(Self {
            server,
            address,
            token,
        })
    }

    /// 实际监听地址（**环回** + 系统动态分配的端口）。
    #[must_use]
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// 外部调用方要用的端点 URL（`http://127.0.0.1:<port>/ui-mcp`）。
    #[must_use]
    pub fn endpoint(&self) -> String {
        format!("http://{}{UI_MCP_PATH}", self.address)
    }

    /// 期望的会话令牌。**不要**把它写进日志 / 报告行（[`Self::publish_token`] 只报路径）。
    #[must_use]
    pub fn token(&self) -> &BearerToken {
        &self.token
    }

    /// **泵一拍**：非阻塞地服务至多一个待处理连接。
    pub fn pump(&self) -> Result<bool, MountError> {
        Ok(self.server.try_serve_once()?)
    }

    /// **默认落点**的令牌落盘：`~/.yeban/session.token`，权限恰好 `0600`，返回**路径**。
    pub fn publish_token(&self) -> Result<PathBuf, MountError> {
        self.publish_token_at(TokenFile::at_default_path()?)
    }

    /// 把令牌写到**指定** `TokenFile`（判据用它在一个受控目录上验证 `0600` 与"只报路径"）。
    pub fn publish_token_at(&self, file: TokenFile) -> Result<PathBuf, MountError> {
        file.save(&self.token)?;
        Ok(file.path().to_path_buf())
    }

    /// 停机：**消费掉**挂载 ⇒ 监听 socket 被真的关掉（`TcpListener` 的 `Drop`）。
    pub fn stop(self) {}
}
