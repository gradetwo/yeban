//! 环回 HTTP/1.1 传输（形态 A）[ARCH-SEC-002, MUST-GATE-009]。
//!
//! ## 契约（每一条都有判据）
//!
//! | 约束 | 落点 |
//! | :--- | :--- |
//! | 只绑 `127.0.0.1` | [`HttpServer::bind_loopback`] + [`assert_loopback`] |
//! | 端口 `0`（系统动态分配） | [`DYNAMIC_PORT`]，绑定后从 `local_addr()` **回读**并断言是环回 |
//! | 只接受 `POST` | [`SUPPORTED_METHOD`]，其它方法 `405` + `Allow: POST` |
//! | 必须带 `Content-Length` | 缺失 ⇒ `411` |
//! | 拒绝超长请求 | 头 > [`MAX_REQUEST_HEAD_BYTES`] ⇒ `431`；体 > [`MAX_REQUEST_BODY_BYTES`] ⇒ `413`（**先判长度再分配**） |
//! | 必须带 `Authorization: Bearer <TOKEN>` | 缺失 / 形状非法 / 不匹配 ⇒ `401` + `WWW-Authenticate`，**绝不回退放开** |
//! | Host 必须环回 | [`HttpRequest::validate_loopback_security`]，非 `127.0.0.1`/`localhost`/`[::1]` ⇒ `403`（防 DNS Rebinding） |
//! | Origin 必须环回 | 同上，存在且非环回 ⇒ `403`（防 CSRF） |
//! | 拒绝 `Transfer-Encoding` | 同上，出现即 ⇒ `400`（含 TE+CL 并存，防请求走私） |
//! | 生产模式硬禁 `ui:inject` | [`crate::security::authorize`]（判定不在传输层） |
//!
//! ## 为什么手写而不是 `tiny_http`
//!
//! 需求只有一件事：把一行 JSON 从环回 socket 搬进 [`Dispatcher`] 再把响应搬回去。
//! 引入一个 web 框架换来的是：**多一个依赖、多一份版本漂移面、多一处我们无法
//! 逐行审计的安全边界**（红线 2 的依赖许可、ADR-0001 D20/D21 的依赖政策）。
//! 手写的代价是本文件 ~300 行，且每一行都能被单元判据直接打到。
//!
//! ## 边界（**明确没做**，不是"忘了"）
//!
//! - 不支持 `Transfer-Encoding` / `chunked`（带这个头一律按"没有 body"处理 ⇒ `411`）；
//! - 不支持 HTTP/2、TLS、keep-alive（每个连接一个请求，响应带 `Connection: close`）；
//! - 不支持请求流水线（不读第二个请求）；
//! - 不做慢速攻击防护（环回 + 单用户开发场景；**不要**把它绑到非环回地址上）。

use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::dispatch::Dispatcher;
use crate::security::{BearerToken, Channel};

/// IPv4 环回地址。
pub const LOOPBACK_IPV4: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// IPv6 环回地址。
pub const LOOPBACK_IPV6: Ipv6Addr = Ipv6Addr::LOCALHOST;

/// 动态端口（交给系统分配）[ARCH-SEC-002]。
pub const DYNAMIC_PORT: u16 = 0;

/// 请求头上限（16 KiB）。
pub const MAX_REQUEST_HEAD_BYTES: usize = 16 * 1024;

/// 请求体上限（1 MiB）。超限一律 `413`，且在**分配之前**就判掉。
pub const MAX_REQUEST_BODY_BYTES: usize = 1024 * 1024;

/// 单条连接上读 / 写各自允许阻塞的最长时间。
///
/// `serve_forever` 是**每连接一条线程**：没有这个超时，一个连上却不发完整请求头的
/// 本地客户端就能把那一条线程永久占住。环回绑定把可达面压到本机，但不改变这条
/// 退化路径。30 秒远大于本机一次 JSON-RPC 往返，也远小于"永久"。
#[cfg(feature = "mcp-http")]
pub const CONNECTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// `serve_forever` 同时存在的处理线程上限；超出的连接**直接关闭**，不再分配线程。
///
/// 线程数有界 ⇒ 栈内存有界。本控制面是单用户环回服务，64 条并发远大于真实需求。
#[cfg(feature = "mcp-http")]
pub const MAX_CONCURRENT_CONNECTIONS: usize = 64;

/// 唯一接受的 HTTP 方法。
pub const SUPPORTED_METHOD: &str = "POST";

/// MCP 端点路径。
pub const MCP_PATH: &str = "/mcp";

/// 响应内容类型。
pub const CONTENT_TYPE_JSON: &str = "application/json; charset=utf-8";

/// `401` 上的 Bearer 挑战（RFC 6750）。
pub const BEARER_CHALLENGE: &str = "Bearer realm=\"yeban-mcp\"";

/// 头 / 体分隔符。
const HEAD_TERMINATOR: &[u8] = b"\r\n\r\n";

/// HTTP 传输的错误。
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    /// 试图绑定非环回地址。
    #[error("拒绝绑定非环回地址 `{address}`: 只允许 {LOOPBACK_IPV4} / {LOOPBACK_IPV6}")]
    NotLoopback {
        /// 被拒绝的地址。
        address: SocketAddr,
    },
    /// 非环回的对端连进来了（绑定到环回时不可能发生；防御性检查）。
    #[error("拒绝非环回对端 `{address}`")]
    NonLoopbackPeer {
        /// 对端地址。
        address: SocketAddr,
    },
    /// 绑定失败。
    #[error("绑定 `{address}` 失败: {source}")]
    Bind {
        /// 目标地址。
        address: SocketAddr,
        /// 底层错误。
        source: std::io::Error,
    },
    /// socket I/O 失败。
    #[error("socket I/O 失败: {source}")]
    Io {
        /// 底层错误。
        source: std::io::Error,
    },
    /// 请求行 / 头 / 分隔符不合法。
    #[error("非法 HTTP 请求: {detail}")]
    MalformedRequest {
        /// 人话说明。
        detail: String,
    },
    /// 不支持的 HTTP 版本。
    #[error("不支持的 HTTP 版本 `{version}`: 只接受 HTTP/1.0 与 HTTP/1.1")]
    BadVersion {
        /// 实际版本串。
        version: String,
    },
    /// 头太大。
    #[error("请求头超过 {limit} 字节上限")]
    HeadTooLarge {
        /// 上限。
        limit: usize,
    },
    /// 体太大。
    #[error("请求体 {declared} 字节超过 {limit} 字节上限")]
    BodyTooLarge {
        /// 声明的长度。
        declared: usize,
        /// 上限。
        limit: usize,
    },
    /// 缺少 `Content-Length`。
    #[error("POST 必须带 `Content-Length` 头")]
    MissingContentLength,
    /// `Host` 不是环回地址（DNS Rebinding 防护）。
    #[error("拒绝非环回 `Host`: `{host}`（只允许 127.0.0.1 / localhost / [::1]，可带端口）")]
    InvalidHost {
        /// 被拒绝的 Host 头原始值。
        host: String,
    },
    /// `Origin` 存在但不是环回（CSRF 防护）。
    #[error("拒绝跨站 `Origin`: `{origin}`（只允许环回源）")]
    CrossOrigin {
        /// 被拒绝的 Origin 头原始值。
        origin: String,
    },
    /// 请求带 `Transfer-Encoding`（请求走私防护）。
    #[error("拒绝 `Transfer-Encoding: {value}`（本服务只接受 Content-Length）")]
    TransferEncodingForbidden {
        /// 被拒绝的 Transfer-Encoding 头原始值。
        value: String,
    },
}

impl HttpError {
    /// 机器可读的种类名（进错误响应的 `error.kind`）。
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::NotLoopback { .. } => "not-loopback",
            Self::NonLoopbackPeer { .. } => "non-loopback-peer",
            Self::Bind { .. } => "bind-failed",
            Self::Io { .. } => "io-error",
            Self::MalformedRequest { .. } => "malformed-request",
            Self::BadVersion { .. } => "bad-version",
            Self::HeadTooLarge { .. } => "head-too-large",
            Self::BodyTooLarge { .. } => "body-too-large",
            Self::MissingContentLength => "missing-content-length",
            Self::InvalidHost { .. } => "invalid-host",
            Self::CrossOrigin { .. } => "cross-origin",
            Self::TransferEncodingForbidden { .. } => "transfer-encoding-forbidden",
        }
    }

    /// HTTP 状态码。
    #[must_use]
    pub const fn http_status(&self) -> u16 {
        match self {
            Self::NonLoopbackPeer { .. } => 403,
            Self::MalformedRequest { .. } => 400,
            Self::BadVersion { .. } => 505,
            Self::HeadTooLarge { .. } => 431,
            Self::BodyTooLarge { .. } => 413,
            Self::MissingContentLength => 411,
            Self::InvalidHost { .. } | Self::CrossOrigin { .. } => 403,
            Self::TransferEncodingForbidden { .. } => 400,
            Self::NotLoopback { .. } | Self::Bind { .. } | Self::Io { .. } => 500,
        }
    }

    /// 将协议层错误转换为结构化 JSON 错误响应（供 `yeban-mcp` 与 `yeban-ui-mcp` 共用）。
    #[must_use]
    pub fn outcome(&self) -> HttpResponse {
        HttpResponse::json(
            self.http_status(),
            error_body(self.kind(), &self.to_string()),
        )
    }
}

/// 一个已解析的 HTTP 请求。
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct HttpRequest {
    /// 方法（原样保留大小写，比较时区分）。
    pub method: String,
    /// 请求目标（含可能的查询串）。
    pub target: String,
    /// 版本串（`HTTP/1.1`）。
    pub version: String,
    /// 头（键已规范化为小写）。
    pub headers: BTreeMap<String, String>,
    /// 体（按 UTF-8 有损解码）。
    pub body: String,
}

impl HttpRequest {
    /// 按名取头（大小写不敏感）。
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// `Authorization` 头的原始值。
    #[must_use]
    pub fn authorization(&self) -> Option<&str> {
        self.header("authorization")
    }

    /// 解析 `Content-Length`。
    ///
    /// - `Ok(None)`：没有这个头；
    /// - `Ok(Some(len))`：合法长度；
    /// - `Err(..)`：有这个头但不是合法无符号十进制。
    ///
    /// # Errors
    ///
    /// `Content-Length` 不是十进制整数。
    pub fn parse_content_length(&self) -> Result<Option<usize>, HttpError> {
        match self.header("content-length") {
            None => Ok(None),
            Some(raw) => {
                raw.trim()
                    .parse::<usize>()
                    .map(Some)
                    .map_err(|_| HttpError::MalformedRequest {
                        detail: format!("`Content-Length` 不是十进制整数: `{raw}`"),
                    })
            }
        }
    }

    /// 端点路径（去掉查询串）。
    #[must_use]
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or(&self.target)
    }

    /// 环回 HTTP 安全校验：Host 环回 / Origin 拒绝 / Transfer-Encoding 拒绝。
    ///
    /// 必须在**鉴权之前、解析早期**调用（两个传输的 `respond` 入口）。
    /// - `Host`：允许 `127.0.0.1` / `localhost` / `[::1]`，可带 `:port`；缺失也拒绝（HTTP/1.1 必须有）。
    /// - `Origin`：存在则必须是环回源（scheme + host 为上述之一，可带端口），否则拒绝；不存在放行。
    /// - `Transfer-Encoding`：只要出现一律拒绝（本服务只按 `Content-Length` 收体，防走私）。
    ///
    /// # Errors
    ///
    /// Host 非环回 / Origin 跨站 / 带 Transfer-Encoding 时返回对应错误。
    pub fn validate_loopback_security(&self) -> Result<(), HttpError> {
        // Transfer-Encoding 一律拒绝（请求走私防护，含 TE+CL 并存）。
        if let Some(value) = self.header("transfer-encoding") {
            return Err(HttpError::TransferEncodingForbidden {
                value: value.to_owned(),
            });
        }
        // Host 必须是环回；缺失也拒（HTTP/1.1 强制带 Host）。
        let host = self.header("host").unwrap_or("");
        if !is_loopback_host(host) {
            return Err(HttpError::InvalidHost {
                host: host.to_owned(),
            });
        }
        // Origin 存在则必须环回；缺失放行（非浏览器客户端可以没有 Origin）。
        if let Some(origin) = self.header("origin")
            && !is_loopback_origin(origin)
        {
            return Err(HttpError::CrossOrigin {
                origin: origin.to_owned(),
            });
        }
        Ok(())
    }
}

/// 只允许出现一次的安全敏感头（小写）。
///
/// `Content-Length` 之外的重复头若保留覆盖语义，会让安全检查与目标解析
/// 看到不同的值：例如两个 `Host` 前者非法、后者合法时，校验只看到后者。
fn is_singleton_security_header(name: &str) -> bool {
    matches!(
        name,
        "host" | "origin" | "authorization" | "transfer-encoding" | "content-length"
    )
}

fn valid_loopback_port(port: &str) -> bool {
    if port.is_empty() {
        return false;
    }
    for b in port.bytes() {
        if !b.is_ascii_digit() {
            return false;
        }
    }
    port.parse::<u16>().is_ok()
}

/// Host 头是否为环回：`127.0.0.1` / `localhost` / `[::1]`，可带 `:port`（禁止 `@` / 空白 / 越界端口）。
fn is_loopback_host(host: &str) -> bool {
    let h = host.trim();
    if h.is_empty()
        || h.contains('@')
        || h.contains('/')
        || h.bytes().any(|b| b.is_ascii_whitespace())
    {
        return false;
    }
    let hostpart = if let Some(rest) = h.strip_prefix('[') {
        let Some((inner, after)) = rest.split_once(']') else {
            return false;
        };
        if !after.is_empty() {
            let Some(port) = after.strip_prefix(':') else {
                return false;
            };
            if !valid_loopback_port(port) {
                return false;
            }
        }
        return inner == "::1";
    } else {
        match h.split_once(':') {
            Some((name, port)) => {
                if !valid_loopback_port(port) {
                    return false;
                }
                name
            }
            None => h,
        }
    };
    matches!(
        hostpart.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost"
    )
}

/// Origin 头是否为环回源：`http(s)://host[:port][/]`，host 严格为环回。
fn is_loopback_origin(origin: &str) -> bool {
    let o = origin.trim();
    let Some((scheme, rest)) = o.split_once("://") else {
        return false;
    };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return false;
    }
    if rest.contains('?') || rest.contains('#') {
        return false;
    }
    let authority = match rest.split_once('/') {
        Some((auth, "")) => auth,
        Some(_) => return false,
        None => rest,
    };
    is_loopback_host(authority)
}

/// 一个待写出的 HTTP 响应。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    /// 状态码。
    pub status: u16,
    /// 内容类型。
    pub content_type: &'static str,
    /// 附加头。
    pub headers: Vec<(&'static str, String)>,
    /// 体。
    pub body: String,
}

impl HttpResponse {
    /// JSON 响应。
    #[must_use]
    pub fn json(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: CONTENT_TYPE_JSON,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    /// 纯文本响应（只用于本地诊断）。
    #[must_use]
    pub fn text(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "text/plain; charset=utf-8",
            headers: Vec::new(),
            body: body.into(),
        }
    }

    /// 追加一个头。
    #[must_use]
    pub fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    /// 状态原因短语。
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        status_reason(self.status)
    }

    /// 完整报文字节（含状态行、头、空行、体）。
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.status,
            self.reason(),
            self.content_type,
            self.body.len()
        );
        for (name, value) in &self.headers {
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(self.body.as_bytes());
        bytes
    }
}

/// 状态码 → 原因短语。
#[must_use]
pub const fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Content Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        505 => "HTTP Version Not Supported",
        _ => "Unknown",
    }
}

/// **红线判定**：地址必须是 IPv4 / IPv6 环回 [ARCH-SEC-002, AGENTS.md §2 红线 5]。
///
/// 这是纯函数，判据可以直接喂一个非环回地址进来把它打红 ——
/// `Ipv4Addr::UNSPECIFIED` 就是那个"绝不允许"的地址。
///
/// # Errors
///
/// 地址不是环回。
pub fn assert_loopback(address: SocketAddr) -> Result<(), HttpError> {
    if address.ip().is_loopback() {
        Ok(())
    } else {
        Err(HttpError::NotLoopback { address })
    }
}

/// 对端地址也必须来自环回（绑定到环回时的冗余防务）。
///
/// # Errors
///
/// 对端不是环回。
pub fn assert_loopback_peer(address: SocketAddr) -> Result<(), HttpError> {
    if address.ip().is_loopback() {
        Ok(())
    } else {
        Err(HttpError::NonLoopbackPeer { address })
    }
}

/// 在累积的头字节中找**第一个**头终止符（[`HEAD_TERMINATOR`] 或 `b"\n\n"`），
/// 返回终止符末尾（不含）的位置。
///
/// 与逐字节 `head.ends_with(…)` 判据等价：逐字节版在终止符的最后一个字节到达时停下，
/// 也就是流中第一个完整终止符的末尾；两种终止符不会互相嵌套（`\r\n\r\n` 里没有相邻的 `\n\n`），
/// 因此按位置取最早出现者即等价。
fn find_head_terminator(head: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 1 < head.len() {
        if head[i] == b'\n' && head[i + 1] == b'\n' {
            return Some(i + 2);
        }
        if i + HEAD_TERMINATOR.len() <= head.len()
            && &head[i..i + HEAD_TERMINATOR.len()] == HEAD_TERMINATOR
        {
            return Some(i + HEAD_TERMINATOR.len());
        }
        i += 1;
    }
    None
}

/// 解析请求头（`head` 是分隔符之前的部分，允许 CRLF 或 LF 行尾）。
///
/// # Errors
///
/// 请求行 / 头行不合法、版本不受支持、重复的 `Content-Length`。
pub fn parse_head(head: &str) -> Result<HttpRequest, HttpError> {
    let normalized = head.replace("\r\n", "\n");
    let mut lines = normalized.split('\n');
    let request_line = lines.next().unwrap_or_default().trim();
    if request_line.is_empty() {
        return Err(HttpError::MalformedRequest {
            detail: "缺少请求行".to_owned(),
        });
    }
    let parts: Vec<&str> = request_line.split(' ').filter(|p| !p.is_empty()).collect();
    let [method, target, version] = parts.as_slice() else {
        return Err(HttpError::MalformedRequest {
            detail: format!("请求行必须是 `METHOD SP target SP HTTP/x.y`: `{request_line}`"),
        });
    };
    if !(version.starts_with("HTTP/1.0") || version.starts_with("HTTP/1.1")) {
        return Err(HttpError::BadVersion {
            version: (*version).to_owned(),
        });
    }

    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(HttpError::MalformedRequest {
                detail: format!("非法头行 (缺少 `:`): `{line}`"),
            });
        };
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() {
            return Err(HttpError::MalformedRequest {
                detail: format!("非法头行 (头名为空): `{line}`"),
            });
        }
        // 安全敏感头必须唯一：`headers.insert` 的覆盖语义会让后值静默盖掉前值，
        // 而安全判定（Host/Origin/Authorization/TE/CL）只看到最后一对。
        // 大小写已在上面归一，故这里的比较与头出现顺序无关。
        if headers.contains_key(&name) && is_singleton_security_header(&name) {
            let detail = if name == "content-length" {
                "重复的 `Content-Length` 头".to_owned()
            } else {
                format!("重复的安全敏感头 `{name}`")
            };
            return Err(HttpError::MalformedRequest { detail });
        }
        headers.insert(name, value.trim().to_owned());
    }

    Ok(HttpRequest {
        method: (*method).to_owned(),
        target: (*target).to_owned(),
        version: (*version).to_owned(),
        headers,
        body: String::new(),
    })
}

/// 把一个完整报文字节切成 `(head, body)`。
#[must_use]
pub fn split_message(raw: &[u8]) -> (String, String) {
    if let Some(index) = raw.windows(4).position(|window| window == HEAD_TERMINATOR) {
        let head = String::from_utf8_lossy(&raw[..index]).into_owned();
        let body = String::from_utf8_lossy(&raw[index + 4..]).into_owned();
        return (head, body);
    }
    if let Some(index) = raw.windows(2).position(|window| window == b"\n\n") {
        let head = String::from_utf8_lossy(&raw[..index]).into_owned();
        let body = String::from_utf8_lossy(&raw[index + 2..]).into_owned();
        return (head, body);
    }
    (String::from_utf8_lossy(raw).into_owned(), String::new())
}

/// `405 Method Not Allowed`（带 `Allow: POST`）。
fn method_not_allowed(method: &str) -> HttpResponse {
    HttpResponse::json(
        405,
        error_body(
            "method-not-allowed",
            &format!("只接受 `{SUPPORTED_METHOD}`, 收到 `{method}`"),
        ),
    )
    .with_header("Allow", SUPPORTED_METHOD)
}

/// `404 Not Found`。
fn unknown_path(target: &str) -> HttpResponse {
    HttpResponse::json(
        404,
        error_body(
            "unknown-path",
            &format!("未知端点 `{target}` (只服务 `{MCP_PATH}`)"),
        ),
    )
}

/// 错误响应的 JSON 体。
fn error_body(kind: &str, detail: &str) -> String {
    serde_json::json!({"error": {"kind": kind, "detail": detail}}).to_string()
}

/// **宿主装的工程修订号观察者**的类型别名（见
/// [`HttpServer::set_project_revision_sink`]）。
///
/// 参数是"这一次请求施加完之后"的 [`crate::domain::Domain::apply_revision`]。
/// 它**只能**收下一个 `u64`：没有 `&Domain`、没有 `Dispatcher`、没有任何工具入口
/// ⇒ 结构上不可能成为第二个写者。
pub type ProjectRevisionSink = Arc<dyn Fn(u64) + Send + Sync>;

/// 宿主装的**工程修订号观察者**（`ROAD-M4-008` 选项 (a) 第 (b) 项）。
///
/// 它只被**通知**：类型是 `Fn(u64)`，参数是一个修订号，**拿不到** `&Domain`、
/// `&mut Domain`、`Dispatcher` 或任何工具调用入口。因此它**结构上不可能**成为
/// 第二个写者 —— 唯一可变权威仍然是那一个 `Domain`（推进只发生在
/// [`crate::domain::apply`]）。
///
/// 为什么这个口子住在传输层：会话侧的写（`tools/call`）与宿主侧的写
/// （[`HttpServer::apply_host_action`]）都在这里收口，而"一次请求真的改过工程"
/// 只有在**请求处理完之后**才可读。放在 `respond` 里、**在释放分发器锁之后、
/// 在响应字节写出之前**通知，于是通知的时序对客户端是确定的：
/// 调用方收到响应时，通知**一定**已经发生（判据因此不需要 sleep/轮询）。
#[derive(Default)]
struct RevisionSink {
    installed: Mutex<Option<ProjectRevisionSink>>,
}

impl RevisionSink {
    /// 通知一次（没有装观察者 ⇒ 什么都不做）。
    ///
    /// 刻意**不在持有分发器锁时**调用（调用方负责先释放）：
    /// 观察者要做的事是"把重投影 marshal 到 UI 线程"，它**不许**回头读会话。
    fn notify(&self, revision: u64) {
        let sink = match self.installed.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        if let Some(sink) = sink {
            sink(revision);
        }
    }
}

impl fmt::Debug for RevisionSink {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let installed = self.installed.lock().is_ok_and(|guard| guard.is_some());
        // 刻意不打印闭包本身（`dyn Fn` 没有 Debug，而且里面可能持有宿主对象）。
        formatter
            .debug_struct("RevisionSink")
            .field("installed", &installed)
            .finish()
    }
}

/// 环回 HTTP 服务。
#[derive(Debug)]
pub struct HttpServer {
    listener: TcpListener,
    dispatcher: Mutex<Dispatcher>,
    revision_sink: RevisionSink,
    /// 正在处理中的连接数（access/close 时增减，供宿主如实显示"当前请求"）。
    active_connections: Arc<AtomicUsize>,
}

/// 一条连接处理期间的计数守卫：无论正常返回还是 panic，Drop 都会减回去。
struct ActiveConnection<'a>(&'a AtomicUsize);

impl Drop for ActiveConnection<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl HttpServer {
    /// 绑定 `127.0.0.1:0`，并**回读 `local_addr()` 断言是环回**。
    ///
    /// 端口 `0` 让系统动态分配，避免与本机其它服务抢固定端口。
    ///
    /// # Errors
    ///
    /// 绑定失败，或（不可能发生的）回读地址不是环回。
    pub fn bind_loopback(dispatcher: Dispatcher) -> Result<Self, HttpError> {
        let address = SocketAddr::new(IpAddr::V4(LOOPBACK_IPV4), DYNAMIC_PORT);
        let listener =
            TcpListener::bind(address).map_err(|source| HttpError::Bind { address, source })?;
        let server = Self {
            listener,
            dispatcher: Mutex::new(dispatcher),
            revision_sink: RevisionSink::default(),
            active_connections: Arc::new(AtomicUsize::new(0)),
        };
        // 绑定后立刻回读: "我请求的是环回"与"我真的绑在环回上"是两件事。
        assert_loopback(server.local_addr()?)?;
        Ok(server)
    }

    /// 实际监听地址。
    ///
    /// # Errors
    ///
    /// 取不到本地地址。
    pub fn local_addr(&self) -> Result<SocketAddr, HttpError> {
        self.listener
            .local_addr()
            .map_err(|source| HttpError::Io { source })
    }

    /// 当前正在处理中的连接数（不是历史累计；每连接一个请求，连接结束即减回）。
    ///
    /// 宿主用它把"MCP 此刻有没有客户端在请求"如实画到界面上；它不是能力面，
    /// 也不改变连接上限或鉴权。
    #[must_use]
    pub fn active_connections(&self) -> usize {
        self.active_connections.load(Ordering::Acquire)
    }

    /// 期望的 Bearer Token。
    #[must_use]
    pub fn token(&self) -> BearerToken {
        self.lock().expected_token().clone()
    }

    /// **宿主侧读数注入口**：把引擎读数镜像交给这个服务正在用的那**一个**会话。
    ///
    /// 为什么这个方法住在传输层而不是让调用方自己拿分发器：分发器在 `Mutex` 里，
    /// 而服务一旦开始 `serve_once`，分发器就不可能被外部可变借用了。宿主需要的是
    /// "挂载之后仍然能注入"（引擎是后来才重建的），因此这里给一个**只做这一件事**的
    /// 方法 —— 它不暴露 `Dispatcher`，调用方拿不到任何别的东西。
    ///
    /// 幂等：内容与当前相同时修订号不推进（判据见 `domain::engine_state` 的游标口径）。
    pub fn set_engine_readings(
        &self,
        readings: Option<crate::domain::engine_state::EngineReadings>,
    ) {
        self.lock().domain_mut().set_engine_readings(readings);
    }

    /// **宿主侧会话走带注入口**：把引擎 `TransportReading` 的**实时**两格
    /// （`isPlaying` / `playheadTicks`）交给正在服务的那**一个**会话。
    ///
    /// 为什么与 [`Self::set_engine_readings`] 分开：那个镜像装的是**设备/响度**
    /// 事实，走带位置与播放状态**不在**镜子里（`MODEL-ISO-001` 第 2 层）。此前宿主
    /// 只注入镜像、不注入会话态，`yeban_query_engine_state` 的 `session` 段就永远停在
    /// 打开工程时的 `stopped / 0`（现场 `T-FIX-2008704`：UI 走到 `003.03.641`，MCP 仍
    /// 报 `playheadTicks=0`）。本方法把**同一个** `SessionRuntimeState` 的两格改成实时读数，
    /// 不改工程文档、不推进 `apply_revision`、不暴露 `Dispatcher`。
    ///
    /// ⚠ 语义边界：模型/UI 没有独立的 `paused` 档——暂停 = `isPlaying=false` 且
    /// **播放头保留**（[`yeban_model::SessionRuntimeState::stop`] 的既有语义），
    /// 因此 `transportState` 仍只有 `playing` / `stopped` 两值，不编造 `paused`。
    /// 录音档在模型里仍是预留、不可达。
    pub fn set_session_transport(&self, is_playing: bool, playhead_ticks: u64) {
        let mut dispatcher = self.lock();
        let session = dispatcher.domain_mut().session_mut();
        session.set_playing(is_playing);
        session.seek_ticks(playhead_ticks);
    }

    /// **宿主侧场景启动口**：声明"这个进程里有引擎，可以把场景启动请求交给我"。
    ///
    /// 与 [`Self::set_engine_readings`] 同一个理由：分发器在 `Mutex` 里，宿主只能在
    /// 挂载之后（引擎真正起来之后）通过这个口子把 `Domain` 的
    /// `scene_launch_host_attached` 置位。它**不**暴露 `Dispatcher`、**不**改工程文档，
    /// 也不是第二条 JSON-RPC 通道。
    pub fn attach_scene_launch_host(&self) {
        self.lock().domain_mut().attach_scene_launch_host();
    }

    /// 断开场景启动口（幂等；同时清掉尚未取走的请求）。
    pub fn detach_scene_launch_host(&self) {
        self.lock().domain_mut().detach_scene_launch_host();
    }

    /// 宿主取走全部待启动请求（取走即清空；顺序 = 入队顺序）。
    #[must_use]
    pub fn take_scene_launch_requests(
        &self,
    ) -> Vec<crate::domain::scene_launch::SceneLaunchRequest> {
        self.lock().domain_mut().take_scene_launch_requests()
    }

    /// **宿主侧场景启动读数注入口**：把 `EngineStats::scene_launches_applied` 交给
    /// 正在服务的那一个会话（`None` = 这一代引擎拿不到该读数）。
    pub fn set_scene_launches_applied(&self, applied: Option<u64>) {
        self.lock().domain_mut().set_scene_launches_applied(applied);
    }

    /// ⭐ **stage 29 宿主侧 PDC 读数注入口**：把 `PerformanceLedger` 里的三格
    /// （节点式峰值 / 吃到补偿的节点数 / 逐边峰值）交给正在服务的那一个会话
    /// （`None` = 这一代引擎/宿主拿不到）。
    ///
    /// 与 [`Self::set_scene_launches_applied`] 同一个理由与同一条纪律：分发器在
    /// `Mutex` 里，宿主只能在挂载之后通过这个口子写入；它是**标量读数**，
    /// ⛔ 不推进 `readings_revision`、⛔ 不改工程文档、⛔ 不是第二条 JSON-RPC 通道。
    pub fn set_pdc_readings(&self, readings: Option<crate::domain::engine_state::PdcReadings>) {
        self.lock().domain_mut().set_pdc_readings(readings);
    }

    /// **宿主侧只读投影口**：把正在服务的那**一个**会话的领域状态交给宿主**读一次**。
    ///
    /// 为什么住在传输层：与 [`Self::set_engine_readings`] 同一个理由 —— 分发器在
    /// `Mutex` 里，服务一旦开始 `serve_once` 就不可能被外部可变借用；而形态 A 的
    /// `yeban-app` 需要把**同一个**会话的工程投影到界面上（`ROAD-M4-008` 选项 (a)：
    /// 控制面会话是唯一可变权威，界面是它的投影）。
    ///
    /// ## 它只借出 `&Domain`（这一条是承重的）
    ///
    /// 把"这一侧只能读"做成**签名事实**：调用方拿不到 `&mut`，因此这个口子**不可能**
    /// 成为第二个写者 —— 它不是 `Dispatcher` 的可达面（JSON-RPC 走的是
    /// `handle_text` → `respond` 那条私有链），也没有第二个令牌、第二条通道、
    /// 第二个端口。想改工程，唯一的入口仍然是 `tools/call`（走
    /// [`Dispatcher::handle`] 的鉴权 / 作用域 / `dryRun` 全套）。
    pub fn host_domain<R>(&self, read: impl FnOnce(&crate::domain::Domain) -> R) -> R {
        read(self.lock().domain())
    }

    /// **宿主侧写入口**（`ROAD-M4-008` 选项 (a) 第二片）：把一次
    /// [`HostAction`](crate::domain::HostAction) 施加到正在服务的那**一个**会话上。
    ///
    /// ## 为什么它不破坏"唯一可变权威"
    ///
    /// - **同一个** `Mutex<Dispatcher>`、**同一个** [`crate::domain::Domain`]：本方法没有
    ///   第二个分发器、第二个 `Domain`、第二个端口、第二个令牌；
    /// - 施加只经过 [`crate::domain::apply_host_action`]，而它把动作包成 `Plan::Host`
    ///   交给 [`crate::domain::apply`] —— `apply_revision` 与 `sync_session` 仍然只在
    ///   `apply` 那一处发生。因此"谁改了工程"这个问题的答案依旧是**一个**：这个会话。
    /// - 它**不**扩大对外能力面：JSON-RPC 仍走 [`Self::handle_text`] → `Dispatcher::handle`，
    ///   那条路上的鉴权 / 作用域 / `dryRun` 一位没松；本方法只对**已经持有
    ///   `Arc<HttpServer>` 的宿主进程**可见（形态 A 的 `yeban-app`）。
    ///
    /// 与 [`Self::host_domain`] 的分工：那个只借出 `&Domain`（投影读），
    /// 这个只交出一个**已被限定**的动作施加口（写）。
    ///
    /// # Errors
    ///
    /// 见 [`crate::domain::apply_host_action`]（没有活跃工程 / 没有可撤销的历史 /
    /// op 施加失败 / 空批提交）。
    pub fn apply_host_action(
        &self,
        action: crate::domain::HostAction,
    ) -> Result<crate::domain::HostOutcome, crate::domain::error::Fault> {
        let mut dispatcher = self.lock();
        crate::domain::apply_host_action(dispatcher.domain_mut(), action)
    }

    /// **宿主侧保存动作**（`ROAD-M4-008` 选项 (a)：单一写者会话）：把**正在服务的
    /// 那一个**会话的工程文档写到 `target`。
    ///
    /// ## 为什么它是"单一写者"的那一半
    ///
    /// 形态 A 的 `yeban-app` 挂载控制面之后，工程文档的**磁盘写者**必须是这**一个**
    /// 会话：GUI 的 `ui/force_save` / `--save-as` 不再自己去写文件，而是把目标路径交给
    /// 本方法；字节由会话自己产出（[`crate::domain::save_material`]），落盘走**同一个**
    /// [`crate::domain::store::write_project_atomic`]。于是"谁写了这份文档"的答案仍然
    /// 是**一个**：这个会话。
    ///
    /// ## 它为什么不是第二条写通道
    ///
    /// - **同一个** `Mutex<Dispatcher>`、**同一个** [`crate::domain::Domain`]：没有
    ///   第二个分发器、第二个会话、第二个端口、第二个令牌；
    /// - **不经过** `Plan` / `apply`：保存不改工程内容，因此
    ///   [`crate::domain::Domain::apply_revision`] 在它之后**不推进**（推进点仍然只有
    ///   `domain::apply` 一处）；
    /// - **不扩大对外能力面**：JSON-RPC 仍走 [`Self::handle_text`] → `Dispatcher::handle`
    ///   （鉴权 / 作用域 / `dryRun` 一位没松）；本方法只对已经持有 `Arc<HttpServer>` 的
    ///   宿主进程（形态 A 的 `yeban-app`）可见；
    /// - **只对写会话开放**：只读会话（`Domain::is_read_only`）在这里被拒 —— 与
    ///   `yeban_save_project` 是**同一个** `read_only` 门，不是绕过它的后门。
    ///
    /// # Errors
    ///
    /// 见 [`crate::domain::host_save_project`]（没有活跃工程 / 只读会话 / 容器写出被拒 /
    /// 落盘 I/O 失败）。
    pub fn host_save_project(
        &self,
        target: &std::path::Path,
        force: bool,
    ) -> Result<crate::domain::HostSaveOutcome, crate::domain::error::Fault> {
        let mut dispatcher = self.lock();
        crate::domain::host_save_project(dispatcher.domain_mut(), target, force)
    }

    /// 取分发器（锁被毒化时仍然取内层 —— 环回开发服务宁可继续回答并如实报错，
    /// 也不要在 handler 里 panic）。
    fn lock(&self) -> MutexGuard<'_, Dispatcher> {
        match self.dispatcher.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// **宿主侧的工程修订号观察者安装口**（`ROAD-M4-008` 选项 (a) 第 (b) 项）。
    ///
    /// 宿主（形态 A 的 `yeban-app`）用它把"会话侧改了工程"这件事**事件驱动地**
    /// 送到 UI 线程：装一个 `Fn(u64)`，它只在**一次请求真的推进了**
    /// [`crate::domain::Domain::apply_revision`] 之后被调用一次，参数是新修订号。
    ///
    /// ## 它为什么不是第二条写通道
    ///
    /// - 观察者拿到的是 `u64`，**不是** `&Domain` / `&mut Domain` / `Dispatcher`：
    ///   除了"改过工程了，这是新号"之外它什么也做不了；
    /// - 安装它**不**改任何鉴权 / 作用域 / `dryRun` 语义，也不新增端口、令牌或线程；
    /// - 推进修订号的仍然只有 [`crate::domain::apply`] 一处。
    ///
    /// 传 `None` 即卸载（幂等）。
    pub fn set_project_revision_sink(&self, sink: Option<ProjectRevisionSink>) {
        let mut installed = match self.revision_sink.installed.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *installed = sink;
    }

    /// 处理一个已解析的请求。
    fn respond(&self, request: &HttpRequest) -> HttpResponse {
        // 环回安全校验在鉴权之前、解析早期；拒绝留可观测错误（403/400 + error.kind）。
        if let Err(error) = request.validate_loopback_security() {
            return error.outcome();
        }
        if request.method != SUPPORTED_METHOD {
            return method_not_allowed(&request.method);
        }
        if !matches!(request.path(), MCP_PATH | "/") {
            return unknown_path(&request.target);
        }
        let declared = match request.parse_content_length() {
            Ok(Some(length)) => length,
            Ok(None) => return HttpError::MissingContentLength.outcome(),
            Err(error) => return error.outcome(),
        };
        if declared > MAX_REQUEST_BODY_BYTES || request.body.len() > MAX_REQUEST_BODY_BYTES {
            return HttpError::BodyTooLarge {
                declared: declared.max(request.body.len()),
                limit: MAX_REQUEST_BODY_BYTES,
            }
            .outcome();
        }

        // 修订号在**同一把锁**里前后各读一次：锁内不可能有第二个施加者，
        // 因此"这一次请求改过工程"是一个精确的读数，而不是两次独立采样的猜测。
        let (outcome, revision_after) = {
            let mut dispatcher = self.lock();
            let revision_before = dispatcher.domain().apply_revision();
            let outcome =
                dispatcher.handle_line(Channel::Http, request.authorization(), &request.body);
            let revision_after = dispatcher.domain().apply_revision();
            debug_assert!(
                revision_after >= revision_before,
                "施加修订号只许单调不降（推进点只有 domain::apply 一处）"
            );
            let advanced = revision_after != revision_before;
            (outcome, advanced.then_some(revision_after))
        };
        // 通知**在释放分发器锁之后、在响应字节写出之前**：
        // 于是"客户端收到响应"蕴含"宿主已经被通知过" —— 判据不需要 sleep/轮询。
        if let Some(revision) = revision_after {
            self.revision_sink.notify(revision);
        }
        let body = outcome
            .response
            .map_or_else(String::new, |response| response.to_json());
        let mut response = HttpResponse::json(outcome.http_status, body);
        if outcome.http_status == 401 {
            response = response.with_header("WWW-Authenticate", BEARER_CHALLENGE);
        }
        response
    }

    /// 处理一段完整报文文本（单元判据与嵌入式用法）。
    #[must_use]
    pub fn handle_text(&self, raw: &str) -> HttpResponse {
        let (head, body) = split_message(raw.as_bytes());
        match parse_head(&head) {
            Ok(mut request) => {
                request.body = body;
                self.respond(&request)
            }
            Err(error) => error.outcome(),
        }
    }

    /// 从一个已连接的 socket 上读完一个请求并回答。
    ///
    /// # Errors
    ///
    /// socket I/O 失败（协议层错误会被翻译成错误响应，不在此返回）。
    pub fn handle_stream(&self, stream: &mut TcpStream) -> Result<(), HttpError> {
        let response = match Self::read_head_request(stream) {
            // 方法与端点先判: 否则一个不带 `Content-Length` 的 `GET` 会先撞上 411,
            // 让人以为"服务器要求 body"而不是"服务器不接受这个方法"。
            Ok((mut request, leftover)) => {
                // 安全校验必须先于方法/路径判断：非法 Host/Origin 打到不存在的
                // 路径时要回答 403，而不是先泄露“这个路径不存在”的 404。
                if let Err(error) = request.validate_loopback_security() {
                    error.outcome()
                } else if request.method != SUPPORTED_METHOD {
                    method_not_allowed(&request.method)
                } else if !matches!(request.path(), MCP_PATH | "/") {
                    unknown_path(&request.target)
                } else {
                    match Self::read_body(stream, &mut request, leftover) {
                        Ok(()) => self.respond(&request),
                        Err(error) => error.outcome(),
                    }
                }
            }
            Err(error) => error.outcome(),
        };
        stream
            .write_all(&response.to_bytes())
            .and_then(|()| stream.flush())
            .map_err(|source| HttpError::Io { source })
    }

    /// 只读头并解析出请求行 / 头（体留空），供环回 HTTP 服务共用。
    ///
    /// 一并返回读头时多读到的体字节（见 [`Self::read_head`]）：调用方必须先消费它们再读 socket。
    ///
    /// # Errors
    ///
    /// socket I/O 失败、请求头超限或请求行格式非法。
    pub fn read_head_request(stream: &mut TcpStream) -> Result<(HttpRequest, Vec<u8>), HttpError> {
        let (head_bytes, leftover) = Self::read_head(&mut *stream)?;
        let head = String::from_utf8_lossy(&head_bytes).into_owned();
        parse_head(&head).map(|request| (request, leftover))
    }

    /// 按 `Content-Length` 读体（**先判长度再分配**），供环回 HTTP 服务共用。
    ///
    /// `leftover` 是读头时同一批读到的体字节：先消费它们，不足的部分再从 socket 补。
    ///
    /// # Errors
    ///
    /// 缺少/非法 `Content-Length`、体超限或 socket I/O 失败。
    pub fn read_body(
        stream: &mut TcpStream,
        request: &mut HttpRequest,
        leftover: Vec<u8>,
    ) -> Result<(), HttpError> {
        let length = request
            .parse_content_length()?
            .ok_or(HttpError::MissingContentLength)?;
        if length > MAX_REQUEST_BODY_BYTES {
            return Err(HttpError::BodyTooLarge {
                declared: length,
                limit: MAX_REQUEST_BODY_BYTES,
            });
        }
        if length > 0 {
            let mut body = vec![0_u8; length];
            let from_leftover = leftover.len().min(length);
            body[..from_leftover].copy_from_slice(&leftover[..from_leftover]);
            if from_leftover < length {
                stream
                    .read_exact(&mut body[from_leftover..])
                    .map_err(|source| HttpError::Io { source })?;
            }
            request.body = String::from_utf8_lossy(&body).into_owned();
        }
        Ok(())
    }

    /// 批量读到头 / 体分隔符（上限 [`MAX_REQUEST_HEAD_BYTES`]）。
    ///
    /// 每次 `read` 取 4 KiB 以减少 syscall 次数；返回 `(head, leftover)`：
    /// `head` 恰好截止于第一个头终止符末尾，`leftover` 是同一批读到的、
    /// 终止符之后的字节（体），调用方必须先消费它，否则流水线写入的体会被吞掉。
    /// 判据在累积 buffer 上检查，跨 read 边界的 [`HEAD_TERMINATOR`] 仍能识别，
    /// 与逐字节版逐字节等价（见 [`find_head_terminator`]）。
    ///
    /// ⚠ 只要求 `Read`（⛔ 不要 `TcpStream`）：`read` 的**分片边界**是这条路径上
    /// 唯一无法在集成测试里稳定复现的输入 ⇒ 判据用一个**桩 reader** 精确回放
    /// 分片（见 `long_head_with_body_in_the_same_read_is_not_rejected_by_a_fake_reader`）。
    fn read_head<R: std::io::Read + ?Sized>(
        stream: &mut R,
    ) -> Result<(Vec<u8>, Vec<u8>), HttpError> {
        let mut head: Vec<u8> = Vec::with_capacity(256);
        let mut buf = [0_u8; 4096];
        loop {
            let n = stream
                .read(&mut buf)
                .map_err(|source| HttpError::Io { source })?;
            if n == 0 {
                break;
            }
            head.extend_from_slice(&buf[..n]);
            // ⚠ **先找终止符、再判上限**（与旧的逐字节版同序）：上限只管**头**。
            // 一次读是 4 KiB，同一批里可能已经带上**体**的前缀 ⇒ 若先按
            // `head.len()` 判上限，一个合法的长头会被 431 误拒（实测注入：头 13000
            // 字节 + 体 5000 字节、读在最后一批把两者连续读回 ⇒ 旧版 200、先判上限的版本 431）。
            if let Some(end) = find_head_terminator(&head) {
                if end > MAX_REQUEST_HEAD_BYTES {
                    return Err(HttpError::HeadTooLarge {
                        limit: MAX_REQUEST_HEAD_BYTES,
                    });
                }
                let leftover = head.split_off(end);
                return Ok((head, leftover));
            }
            // 还没见到终止符 ⇒ 累积的每一个字节都是头字节，超出上限与旧的逐字节版同判。
            if head.len() > MAX_REQUEST_HEAD_BYTES {
                return Err(HttpError::HeadTooLarge {
                    limit: MAX_REQUEST_HEAD_BYTES,
                });
            }
        }
        if head.is_empty() {
            return Err(HttpError::MalformedRequest {
                detail: "连接在收到任何字节之前就关闭了".to_owned(),
            });
        }
        Ok((head, Vec::new()))
    }

    /// 接受**一个**连接并处理它（判据与嵌入式用法；循环见 [`HttpServer::serve_forever`]）。
    ///
    /// # Errors
    ///
    /// accept 失败，或该连接的处理返回 I/O 错误。
    pub fn serve_once(&self) -> Result<(), HttpError> {
        let (mut stream, peer) = self
            .listener
            .accept()
            .map_err(|source| HttpError::Io { source })?;
        assert_loopback_peer(peer)?;
        self.active_connections.fetch_add(1, Ordering::AcqRel);
        let _active = ActiveConnection(&self.active_connections);
        self.handle_stream(&mut stream)
    }

    /// 永久服务（**只在 `mcp-http` feature 下存在**）。
    ///
    /// 每个连接一条线程（`std::thread::scope`，不需要 `Arc`）。线程数有界
    /// （[`MAX_CONCURRENT_CONNECTIONS`]），每条连接的读 / 写各有
    /// [`CONNECTION_TIMEOUT`] 超时；超出上限或设置超时失败的连接直接关闭。
    /// 这两条一起把"本地进程/页面开一堆只连不发的 socket"从**无界线程增长**
    /// 压成"固定上限 + 固定超时"。
    ///
    /// # Errors
    ///
    /// accept 失败（`Interrupted` 除外 —— 信号打断会重试）。
    #[cfg(feature = "mcp-http")]
    pub fn serve_forever(&self) -> Result<(), HttpError> {
        let active_connections = self.active_connections.as_ref();
        std::thread::scope(|scope| -> Result<(), HttpError> {
            loop {
                let (mut stream, peer) = match self.listener.accept() {
                    Ok(accepted) => accepted,
                    // 信号打断不是故障: 重试 accept, ⛔ 不把整个服务带走。
                    Err(source) if source.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(source) => return Err(HttpError::Io { source }),
                };
                if assert_loopback_peer(peer).is_err() {
                    continue;
                }
                // 阻塞语义是 `handle_stream` 的读法前提（BSD/macOS 上 accepted socket
                // 可能继承监听 socket 的标志）；超时保证线程最迟 30 秒后回收。
                if stream.set_nonblocking(false).is_err()
                    || stream.set_read_timeout(Some(CONNECTION_TIMEOUT)).is_err()
                    || stream.set_write_timeout(Some(CONNECTION_TIMEOUT)).is_err()
                {
                    continue;
                }
                if active_connections.fetch_add(1, Ordering::AcqRel) >= MAX_CONCURRENT_CONNECTIONS {
                    active_connections.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                scope.spawn(move || {
                    let _active = ActiveConnection(active_connections);
                    // 客户端提前断开是常态, 不是错误。
                    let _ = self.handle_stream(&mut stream);
                });
            }
        })
    }
}
