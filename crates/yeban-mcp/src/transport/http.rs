//! 环回 HTTP/1.1 传输（形态 A）[ARCH-SEC-002, MUST-GATE-009]。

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
#[cfg(feature = "mcp-http")]
pub const CONNECTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// `serve_forever` 同时存在的处理线程上限；超出的连接**直接关闭**，不再分配线程。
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
    #[error(
        "请求体 {declared} 字节超过 {limit} 字节上限 (1 MiB); split the batch into chunks and retry: keep each serialized request under {limit} bytes, e.g. at most 4096 ops per yeban_edit_notes call and each request under ~524288 bytes (fewer ops for large payloads); nothing was applied (no partial apply)"
    )]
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
    pub fn validate_loopback_security(&self) -> Result<(), HttpError> {
        if let Some(value) = self.header("transfer-encoding") {
            return Err(HttpError::TransferEncodingForbidden {
                value: value.to_owned(),
            });
        }
        let host = self.header("host").unwrap_or("");
        if !is_loopback_host(host) {
            return Err(HttpError::InvalidHost {
                host: host.to_owned(),
            });
        }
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
pub fn assert_loopback(address: SocketAddr) -> Result<(), HttpError> {
    if address.ip().is_loopback() {
        Ok(())
    } else {
        Err(HttpError::NotLoopback { address })
    }
}

/// 对端地址也必须来自环回（绑定到环回时的冗余防务）。
pub fn assert_loopback_peer(address: SocketAddr) -> Result<(), HttpError> {
    if address.ip().is_loopback() {
        Ok(())
    } else {
        Err(HttpError::NonLoopbackPeer { address })
    }
}

/// 在累积的头字节中找**第一个**头终止符（[`HEAD_TERMINATOR`] 或 `b"\n\n"`），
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
/// [`HttpServer::set_project_revision_sink`]）：当一次 HTTP MCP 调用推进了
/// 工程施加修订号 **或** 会话状态修订号（含只建 pending 提案、`yeban_save_project`
/// 落盘等不推进工程内容的变更）时触发；参数是当前工程施加修订号。
pub type ProjectRevisionSink = Arc<dyn Fn(u64) + Send + Sync>;

/// 宿主装的**工程修订号观察者**（`ROAD-M4-008` 选项 (a) 第 (b) 项）。
#[derive(Default)]
struct RevisionSink {
    installed: Mutex<Option<ProjectRevisionSink>>,
}

impl RevisionSink {
    /// 通知一次（没有装观察者 ⇒ 什么都不做）。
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
        assert_loopback(server.local_addr()?)?;
        Ok(server)
    }

    /// 实际监听地址。
    pub fn local_addr(&self) -> Result<SocketAddr, HttpError> {
        self.listener
            .local_addr()
            .map_err(|source| HttpError::Io { source })
    }

    /// 当前正在处理中的连接数（不是历史累计；每连接一个请求，连接结束即减回）。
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
    pub fn set_engine_readings(
        &self,
        readings: Option<crate::domain::engine_state::EngineReadings>,
    ) {
        self.lock().domain_mut().set_engine_readings(readings);
    }

    /// **宿主侧会话走带注入口**：把引擎 `TransportReading` 的**实时**两格
    pub fn set_session_transport(&self, is_playing: bool, playhead_ticks: u64) {
        let mut dispatcher = self.lock();
        let session = dispatcher.domain_mut().session_mut();
        session.set_playing(is_playing);
        session.seek_ticks(playhead_ticks);
    }

    /// **宿主侧场景启动口**：声明"这个进程里有引擎，可以把场景启动请求交给我"。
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
    pub fn set_scene_launches_applied(&self, applied: Option<u64>) {
        self.lock().domain_mut().set_scene_launches_applied(applied);
    }

    /// ⭐ **stage 29 宿主侧 PDC 读数注入口**：把 `PerformanceLedger` 里的三格
    pub fn set_pdc_readings(&self, readings: Option<crate::domain::engine_state::PdcReadings>) {
        self.lock().domain_mut().set_pdc_readings(readings);
    }

    /// **宿主侧只读投影口**：把正在服务的那**一个**会话的领域状态交给宿主**读一次**。
    pub fn host_domain<R>(&self, read: impl FnOnce(&crate::domain::Domain) -> R) -> R {
        read(self.lock().domain())
    }

    /// 宿主侧可变投影口：用于资产同步与 `--open` / 最近打开会话切换。
    pub fn host_domain_mut<R>(&self, mutate: impl FnOnce(&mut crate::domain::Domain) -> R) -> R {
        mutate(self.lock().domain_mut())
    }

    /// **非阻塞宿主侧只读投影口**（P0-2 锁竞争缓解）：若 MCP 工具正在持锁执行，
    /// 立即返回 `None` 而不阻塞 UI 线程心跳，下一跳重试。
    pub fn try_host_domain<R>(&self, read: impl FnOnce(&crate::domain::Domain) -> R) -> Option<R> {
        let guard = match self.dispatcher.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        Some(read(guard.domain()))
    }

    /// **宿主侧写入口**（`ROAD-M4-008` 选项 (a) 第二片）：把一次
    pub fn apply_host_action(
        &self,
        action: crate::domain::HostAction,
    ) -> Result<crate::domain::HostOutcome, crate::domain::error::Fault> {
        let mut dispatcher = self.lock();
        crate::domain::apply_host_action(dispatcher.domain_mut(), action)
    }

    /// **宿主侧工具调用口**：宿主（GUI）复用工具面已有的那一次 `tools/call`
    /// （T-FIX-2019680：beat 导入直接走 `yeban_import_beats`，⛔ 不在 GUI 重写判据）。
    ///
    /// 与 [`Self::apply_host_action`] 共用同一把锁 ⇒ 仍是**单一写者**会话；
    /// 返回工具面的 `result`（契约错误的 `status: "error"` 与 `data.hint` 原样带回）。
    /// JSON-RPC 层错误（鉴权/方法名写错）不折叠成业务错误，直接以 `Err` 交给调用方。
    pub fn host_tool_call(
        &self,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let mut dispatcher = self.lock();
        let authorization = format!("Bearer {}", dispatcher.expected_token().expose());
        let line = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        })
        .to_string();
        let outcome = dispatcher.handle_line(
            crate::security::Channel::Http,
            Some(authorization.as_str()),
            &line,
        );
        if let Some(code) = outcome.error_code() {
            return Err(format!(
                "宿主工具调用 `{name}` 在 JSON-RPC 层失败（code {code}）"
            ));
        }
        outcome
            .response
            .and_then(|response| response.result)
            .ok_or_else(|| format!("宿主工具调用 `{name}` 没有 result"))
    }

    /// **宿主侧保存动作**（`ROAD-M4-008` 选项 (a)：单一写者会话）：把**正在服务的
    pub fn host_save_project(
        &self,
        target: &std::path::Path,
        force: bool,
    ) -> Result<crate::domain::HostSaveOutcome, crate::domain::error::Fault> {
        let mut dispatcher = self.lock();
        crate::domain::host_save_project(dispatcher.domain_mut(), target, force)
    }

    /// 取分发器（锁被毒化时仍然取内层 —— 环回开发服务宁可继续回答并如实报错，
    fn lock(&self) -> MutexGuard<'_, Dispatcher> {
        match self.dispatcher.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// **宿主侧的工程修订号观察者安装口**（`ROAD-M4-008` 选项 (a) 第 (b) 项）。
    pub fn set_project_revision_sink(&self, sink: Option<ProjectRevisionSink>) {
        let mut installed = match self.revision_sink.installed.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *installed = sink;
    }

    /// 处理一个已解析的请求。
    fn respond(&self, request: &HttpRequest) -> HttpResponse {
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

        let (outcome, revision_after) = {
            let mut dispatcher = self.lock();
            let revision_before = dispatcher.domain().apply_revision();
            let state_before = dispatcher.domain().state_revision();
            let outcome =
                dispatcher.handle_line(Channel::Http, request.authorization(), &request.body);
            let revision_after = dispatcher.domain().apply_revision();
            let state_after = dispatcher.domain().state_revision();
            debug_assert!(
                revision_after >= revision_before,
                "施加修订号只许单调不降（推进点只有 domain::apply 一处）"
            );
            debug_assert!(
                state_after >= state_before,
                "会话状态修订号只许单调不降（推进点只有 domain::apply 一处）"
            );
            let advanced = revision_after != revision_before || state_after != state_before;
            (outcome, advanced.then_some(revision_after))
        };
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
    pub fn handle_stream(&self, stream: &mut TcpStream) -> Result<(), HttpError> {
        let response = match Self::read_head_request(stream) {
            Ok((mut request, leftover)) => {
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
    pub fn read_head_request(stream: &mut TcpStream) -> Result<(HttpRequest, Vec<u8>), HttpError> {
        let (head_bytes, leftover) = Self::read_head(&mut *stream)?;
        let head = String::from_utf8_lossy(&head_bytes).into_owned();
        parse_head(&head).map(|request| (request, leftover))
    }

    /// 按 `Content-Length` 读体（**先判长度再分配**），供环回 HTTP 服务共用。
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
            if let Some(end) = find_head_terminator(&head) {
                if end > MAX_REQUEST_HEAD_BYTES {
                    return Err(HttpError::HeadTooLarge {
                        limit: MAX_REQUEST_HEAD_BYTES,
                    });
                }
                let leftover = head.split_off(end);
                return Ok((head, leftover));
            }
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
    #[cfg(feature = "mcp-http")]
    pub fn serve_forever(&self) -> Result<(), HttpError> {
        let active_connections = self.active_connections.as_ref();
        std::thread::scope(|scope| -> Result<(), HttpError> {
            loop {
                let (mut stream, peer) = match self.listener.accept() {
                    Ok(accepted) => accepted,
                    Err(source) if source.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(source) => return Err(HttpError::Io { source }),
                };
                if assert_loopback_peer(peer).is_err() {
                    continue;
                }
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
                    if let Err(err) = self.handle_stream(&mut stream) {
                        eprintln!("[yeban-mcp] HTTP connection handling failed: {err}");
                    }
                });
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::{RunMode, ScopeSet};

    fn dispatcher() -> Dispatcher {
        Dispatcher::new(
            BearerToken::generate().token,
            ScopeSet::all(),
            RunMode::Production,
        )
    }

    /// GUI 宿主腿的转发判据（T-FIX-2019680）：`host_tool_call` 把调用原样送到
    /// 同一个 Dispatcher，工具层的业务失败以 `Ok(result)` 回来（`status: "error"`
    /// 与 `error.hint` 都在里面）—— GUI 侧靠它拼一行响亮报错，而不是吞掉。
    #[test]
    fn host_tool_call_forwards_to_the_same_dispatcher_and_returns_the_tool_result() {
        let server = HttpServer::bind_loopback(dispatcher()).expect("loopback bind");
        let result = server
            .host_tool_call(
                "yeban_import_beats",
                serde_json::json!({ "path": "/nonexistent/beats.json" }),
            )
            .expect("empty session still answers at the tool layer");
        assert_eq!(result["status"], "error", "{result}");
        assert!(
            result["error"]["code"].is_string(),
            "tool failures must carry a machine-readable code: {result}"
        );
    }

    /// 未知工具名不得静默成功：要么工具层报错，要么在 JSON-RPC 层失败。
    #[test]
    fn host_tool_call_never_silently_succeeds_for_an_unknown_tool() {
        let server = HttpServer::bind_loopback(dispatcher()).expect("loopback bind");
        let outcome = server.host_tool_call("yeban_no_such_tool", serde_json::json!({}));
        match outcome {
            Ok(result) => assert_eq!(result["status"], "error", "{result}"),
            Err(message) => assert!(!message.is_empty()),
        }
    }
}
