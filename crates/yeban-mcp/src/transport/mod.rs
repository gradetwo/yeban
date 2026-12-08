//! 两种传输形态：stdio（形态 B）与环回 HTTP（形态 A）[ARCH-SEC-002, MUST-GATE-009]。

pub mod stdio;

#[cfg(any(feature = "mcp-http", test))]
pub mod http;

/// 运行期开启 HTTP 传输的显式开关。
pub const ENABLE_HTTP_FLAG: &str = "--enable-mcp-http";

/// 编译期开启 HTTP 传输的 cargo feature 名。
pub const HTTP_FEATURE_NAME: &str = "mcp-http";

/// `true` 表示当前构建把 HTTP 传输编译进来了。
#[must_use]
pub const fn http_feature_compiled() -> bool {
    cfg!(feature = "mcp-http")
}

/// HTTP 传输的启动决策。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpStartup {
    /// 不启动（**默认**）。
    Disabled,
    /// 启动。
    Enabled,
}

/// 启动决策失败。
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    /// 运行期要求开 HTTP，但这个二进制没有把 `mcp-http` 编译进来。
    #[error("本次构建未编译 `mcp-http` feature: 请用 `--features mcp-http` 重新构建")]
    HttpFeatureNotCompiled,
}

/// **纯函数**：由"运行期是否显式给了开关"推出启动决策。
pub fn plan_http_startup(explicitly_enabled: bool) -> Result<HttpStartup, TransportError> {
    if !explicitly_enabled {
        return Ok(HttpStartup::Disabled);
    }
    if http_feature_compiled() {
        Ok(HttpStartup::Enabled)
    } else {
        Err(TransportError::HttpFeatureNotCompiled)
    }
}
