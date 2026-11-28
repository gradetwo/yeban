//! 环回 HTTP/1.1 传输（联网形态）[ARCH-UI-004, ARCH-SEC-002, MUST-GATE-009]。
//!
//! ## 契约（每一条都有判据）
//!
//! | 约束 | 落点 |
//! | :--- | :--- |
//! | 只绑 `127.0.0.1` | [`UiHttpServer::bind_loopback`] + 复用 `yeban_mcp` 的 `assert_loopback` |
//! | 端口 `0`（系统动态分配） | `SocketAddr::new(LOOPBACK_IPV4, 0)`，绑定后**回读** `local_addr()` 再断言 |
//! | 只接受 `POST` | 复用 `SUPPORTED_METHOD`；其它方法 `405` + `Allow: POST` |
//! | 必须带 `Content-Length` | 缺失 ⇒ `411` |
//! | 拒绝超长请求 | 头 > `MAX_REQUEST_HEAD_BYTES` ⇒ `431`；体 > `MAX_REQUEST_BODY_BYTES` ⇒ `413`（**先判长度再分配**） |
//! | 必须带 `Authorization: Bearer <TOKEN>` | 缺失 / 形状非法 / 不匹配 ⇒ `401` + `WWW-Authenticate`，**绝不回退放开** |
//! | 生产模式硬禁 `ui:inject` | [`crate::service::UiService`]（判定不在传输层） |
//!
//! ## 与 `yeban-mcp` 的关系（**复用清单**）
//!
//! 报文层全部复用（见 [`crate::transport`] 的模块文档）：`assert_loopback` /
//! `assert_loopback_peer` / `parse_head` / `split_message` / `HttpRequest` / `HttpResponse` /
//! `HttpError` / 限额常量。本文件只有"驱动"：accept、从 `TcpStream` 读头/读体、
//! 把响应写回去。之所以不能直接复用 `yeban_mcp::transport::http::HttpServer`：
//! 它把 `Mutex<yeban_mcp::dispatch::Dispatcher>` 钉在结构体里，而本线的分发器是
//! [`crate::service::UiService`]。**唯一**因此必须自己写的一小块是
//! [`outcome_of`]（那边的 `HttpError::outcome()` 是私有方法，四行）。
//!
//! ## 边界（**明确没做**，不是"忘了"）
//!
//! 不支持 `Transfer-Encoding` / `chunked`、HTTP/2、TLS、keep-alive（每连接一请求，
//! 响应带 `Connection: close`）、请求流水线、慢速攻击防护。这些都是 `yeban-mcp` 的
//! `http.rs` 文件头明确列出的同款边界 —— 环回 + 单用户开发场景，
//! **不要**把它绑到非环回地址上。

use std::io::{Read as _, Write as _};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Mutex, MutexGuard};

use yeban_mcp::security::{BearerToken, Channel};
use yeban_mcp::transport::http::{
    BEARER_CHALLENGE, DYNAMIC_PORT, HttpError, HttpRequest, HttpResponse, LOOPBACK_IPV4,
    MAX_REQUEST_BODY_BYTES, MAX_REQUEST_HEAD_BYTES, SUPPORTED_METHOD, assert_loopback,
    assert_loopback_peer, parse_head, split_message,
};

use crate::service::UiService;
use crate::transport::UI_MCP_PATH;

/// 头 / 体分隔符。
const HEAD_TERMINATOR: &[u8] = b"\r\n\r\n";

/// 泵形态（[`UiHttpServer::try_serve_once`]）下**单个连接**的读/写超时。
///
/// 2 秒是个折中：正常的一次 `POST`（环回、body ≤ 1 MiB）在毫秒级完成，而一个
/// 连上就不说话的客户端最多让宿主线程卡 2 秒 —— 那条线程是**界面线程**，
/// 所以这个上限必须有（见 `try_serve_once` 的文档）。
const CONNECTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// 环回 HTTP 服务。
pub struct UiHttpServer {
    listener: TcpListener,
    service: Mutex<UiService>,
}

impl UiHttpServer {
    /// 绑定 `127.0.0.1:0`，并**回读 `local_addr()` 断言是环回**。
    ///
    /// # Errors
    ///
    /// 绑定失败，或（不可能发生的）回读地址不是环回。
    pub fn bind_loopback(service: UiService) -> Result<Self, HttpError> {
        let address = SocketAddr::new(IpAddr::V4(LOOPBACK_IPV4), DYNAMIC_PORT);
        let listener =
            TcpListener::bind(address).map_err(|source| HttpError::Bind { address, source })?;
        let server = Self {
            listener,
            service: Mutex::new(service),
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

    /// 期望的 Bearer Token（只用于启动日志与判据）。
    #[must_use]
    pub fn token(&self) -> BearerToken {
        self.lock().expected_token().clone()
    }

    /// 取服务（锁被毒化时仍然取内层 —— 环回开发服务宁可继续回答并如实报错，
    /// 也不要在 handler 里 panic）。
    fn lock(&self) -> MutexGuard<'_, UiService> {
        match self.service.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// 处理一个已解析的请求。
    fn respond(&self, request: &HttpRequest) -> HttpResponse {
        // 环回安全校验在鉴权之前、解析早期；与 yeban-mcp 共用同一实现（403/400 + error.kind）。
        if let Err(error) = request.validate_loopback_security() {
            return outcome_of(&error);
        }
        if request.method != SUPPORTED_METHOD {
            return method_not_allowed(&request.method);
        }
        if !matches!(request.path(), UI_MCP_PATH | "/") {
            return unknown_path(&request.target);
        }
        let declared = match request.parse_content_length() {
            Ok(Some(length)) => length,
            Ok(None) => return outcome_of(&HttpError::MissingContentLength),
            Err(error) => return outcome_of(&error),
        };
        if declared > MAX_REQUEST_BODY_BYTES || request.body.len() > MAX_REQUEST_BODY_BYTES {
            return outcome_of(&HttpError::BodyTooLarge {
                declared: declared.max(request.body.len()),
                limit: MAX_REQUEST_BODY_BYTES,
            });
        }

        let outcome =
            self.lock()
                .handle_line(Channel::Http, request.authorization(), &request.body);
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
            Err(error) => outcome_of(&error),
        }
    }

    /// 从一个已连接的 socket 上读完一个请求并回答。
    ///
    /// # Errors
    ///
    /// socket I/O 失败（协议层错误会被翻译成错误响应，不在此返回）。
    pub fn handle_stream(&self, stream: &mut TcpStream) -> Result<(), HttpError> {
        let response = match read_head_request(stream) {
            // 方法与端点先判: 否则一个不带 `Content-Length` 的 `GET` 会先撞上 411,
            // 让人以为"服务器要求 body"而不是"服务器不接受这个方法"。
            Ok((mut request, leftover)) => {
                // 安全校验必须先于方法/路径判断：非法 Host/Origin 打到不存在的
                // 路径时要回答 403，而不是先泄露“这个路径不存在”的 404。
                if let Err(error) = request.validate_loopback_security() {
                    outcome_of(&error)
                } else if request.method != SUPPORTED_METHOD {
                    method_not_allowed(&request.method)
                } else if !matches!(request.path(), UI_MCP_PATH | "/") {
                    unknown_path(&request.target)
                } else {
                    match read_body(stream, &mut request, leftover) {
                        Ok(()) => self.respond(&request),
                        Err(error) => outcome_of(&error),
                    }
                }
            }
            Err(error) => outcome_of(&error),
        };
        stream
            .write_all(&response.to_bytes())
            .and_then(|()| stream.flush())
            .map_err(|source| HttpError::Io { source })
    }

    /// 接受**一个**连接并处理它（判据与嵌入式用法）。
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
        self.handle_stream(&mut stream)
    }

    /// 把监听 socket 切成非阻塞（给"在**别人的循环**里泵"的产品宿主用）。
    ///
    /// ## 为什么需要它（这一条不是可选优化）
    ///
    /// 真实的执行面 `yeban_ui_test_port::render::LivePort<MainWindow>` 持有 Slint 组件
    /// （`Rc` 语义 ⇒ **`!Send`**），因此服务**只能**跑在持有窗口的那条线程上。那条线程
    /// 还要干别的事（Slint 事件循环 / 空闲循环），所以 `accept` 不能阻塞 —— 阻塞的
    /// `accept` 会把宿主线程连同界面一起冻住。产品形态因此是"宿主拍一拍，服务答一个"
    /// （[`Self::try_serve_once`]，由 `crate::transport::mount::UiHttpMount` 驱动）。
    ///
    /// # Errors
    ///
    /// `TcpListener::set_nonblocking` 失败。
    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), HttpError> {
        self.listener
            .set_nonblocking(nonblocking)
            .map_err(|source| HttpError::Io { source })
    }

    /// **非阻塞地**服务**至多一个**待处理连接（[`Self::serve_once`] 的"泵"形态）。
    ///
    /// | 返回值 | 含义 |
    /// | :--- | :--- |
    /// | `Ok(true)` | 真的接受并回答了一个连接（队列里可能还有） |
    /// | `Ok(false)` | **此刻没有**待处理连接（`WouldBlock`）—— 调用方可以回去干别的事 |
    ///
    /// 前提：监听 socket 已经是非阻塞的（[`Self::set_nonblocking`]）。
    /// `UiHttpMount::bind_loopback` 在绑定时就替宿主做好了这件事；单独用本方法时要自己开。
    ///
    /// ## 连接上的两个超时（为什么必须有）
    ///
    /// 被接受的 stream 在 macOS/BSD 上会**继承**监听 socket 的非阻塞标志，而
    /// [`Self::handle_stream`] 的读法（[`read_head`] 批量读到 `\r\n\r\n`）要求阻塞语义
    /// —— 于是这里显式把它切回阻塞，并给**读/写**各一个 [`CONNECTION_TIMEOUT`]。
    /// 没有超时的话，一个连上却不发请求的客户端会把宿主线程（也就是界面）永远卡住：
    /// 这是"泵"与"阻塞 accept"之间真正的差别，也是本方法相对 [`Self::serve_once`] 唯一
    /// 额外付出的代价（后者由**独立的工作线程**承担这个风险，见 `yeban-app` 的形态 A）。
    ///
    /// # Errors
    ///
    /// accept 失败；或该连接的 socket 选项 / 读写失败。
    /// 协议层错误（非法请求行 / 头太大 / 缺 `Content-Length` …）**不**在此返回 ——
    /// 它们被翻译成错误响应（与 [`Self::handle_stream`] 同款）。
    pub fn try_serve_once(&self) -> Result<bool, HttpError> {
        let (mut stream, peer) = match self.listener.accept() {
            Ok(accepted) => accepted,
            Err(source) if source.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
            Err(source) => return Err(HttpError::Io { source }),
        };
        assert_loopback_peer(peer)?;
        prepare_connection(&stream).map_err(|source| HttpError::Io { source })?;
        self.handle_stream(&mut stream)?;
        Ok(true)
    }

    /// 永久服务（**只在 `ui-mcp-http` feature 下存在**）。
    ///
    /// ## 为什么是**单线程串行**，而不是每连接一线程
    ///
    /// `yeban-mcp` 的同名方法用 `std::thread::scope` 每连接开一条线程。本线**刻意不这么做**：
    /// 执行面的真实实现（`yeban_ui_test_port::render::LivePort`）持有 Slint 组件与
    /// `Rc<MinimalSoftwareWindow>`，它**不是 `Send`**（Slint 的组件句柄基于 `Rc`）。
    /// 要求 `Send` 会直接把真实接线排除掉，那比"串行 accept"糟得多。
    ///
    /// 代价与边界（写清楚，不含糊）：同一时刻只服务一个请求；一个**卡住**的连接会阻塞
    /// 后续连接。环回 + 单用户开发场景可以接受；这也意味着**不要**把它暴露到环回之外。
    ///
    /// # Errors
    ///
    /// accept 失败。
    #[cfg(feature = "ui-mcp-http")]
    pub fn serve_forever(&self) -> Result<(), HttpError> {
        loop {
            let (mut stream, peer) = self
                .listener
                .accept()
                .map_err(|source| HttpError::Io { source })?;
            if assert_loopback_peer(peer).is_err() {
                continue;
            }
            // 与 [`Self::try_serve_once`] 同一套连接边界：切回阻塞，并给**读/写**
            // 各一个 [`CONNECTION_TIMEOUT`]。本方法是单线程串行 accept，没有超时的话
            // 一个"只连不说"的客户端就能把整个服务永久卡死（T-FIX-38）。
            if let Err(source) = prepare_connection(&stream) {
                // 单条连接连 socket 选项都设不上 ⇒ 响亮断开，不拖垮服务。
                eprintln!("yeban-ui-mcp: 设置连接超时失败，已断开该连接: {source}");
                continue;
            }
            // 单连接失败（含读写超时）不影响服务其它连接；但必须**响亮**：
            // 静默吞掉会让"服务还在但每请求都超时"变成不可诊断的哑状态。
            if let Err(error) = self.handle_stream(&mut stream) {
                eprintln!("yeban-ui-mcp: 连接处理失败，已断开: {error}");
            }
        }
    }
}

/// 协议层错误 → 响应。
///
/// `yeban_mcp::transport::http::HttpError::outcome()` 是**私有**的，所以这四行必须自己写；
/// 状态码与错误种类仍然来自那边的公开访问器（`http_status()` / `kind()`），
/// 因此两条 MCP 的错误码形状不会漂移。
fn outcome_of(error: &HttpError) -> HttpResponse {
    HttpResponse::json(
        error.http_status(),
        error_body(error.kind(), &error.to_string()),
    )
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
            &format!("未知端点 `{target}` (只服务 `{UI_MCP_PATH}`)"),
        ),
    )
}

/// 错误响应的 JSON 体。
fn error_body(kind: &str, detail: &str) -> String {
    serde_json::json!({"error": {"kind": kind, "detail": detail}}).to_string()
}

/// 只读头并解析出请求行 / 头（体留空）。
///
/// 一并返回读头时多读到的体字节（见 [`read_head`]）：调用方必须先消费它们再读 socket。
/// 把已 accept 的连接切回阻塞，并给读、写各一个 [`CONNECTION_TIMEOUT`]。
///
/// 监听 socket 是非阻塞的（`accept` 要靠它轮询），连接会继承这个标志 ——
/// 不切回阻塞，第一次 `read` 就立刻 `WouldBlock`。而**不给超时**的代价更大：
/// 一个"只连不说"的客户端能把单线程的 [`UiHttpServer::serve_forever`] 永久卡死
/// （T-FIX-38）。两条路径（[`UiHttpServer::try_serve_once`] 与本函数）共用同一套边界。
fn prepare_connection(stream: &TcpStream) -> std::io::Result<()> {
    stream
        .set_nonblocking(false)
        .and_then(|()| stream.set_read_timeout(Some(CONNECTION_TIMEOUT)))
        .and_then(|()| stream.set_write_timeout(Some(CONNECTION_TIMEOUT)))
}

fn read_head_request(stream: &mut TcpStream) -> Result<(HttpRequest, Vec<u8>), HttpError> {
    let (head_bytes, leftover) = read_head(stream)?;
    let head = String::from_utf8_lossy(&head_bytes).into_owned();
    parse_head(&head).map(|request| (request, leftover))
}

/// 按 `Content-Length` 读体（**先判长度再分配**）。
///
/// `leftover` 是读头时同一批读到的体字节：先消费它们，不足的部分再从 socket 补。
fn read_body(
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

/// 批量读到头 / 体分隔符（上限 [`MAX_REQUEST_HEAD_BYTES`]）。
///
/// 每次 `read` 取 4 KiB 以减少 syscall 次数；返回 `(head, leftover)`：
/// `head` 恰好截止于第一个头终止符末尾，`leftover` 是同一批读到的、
/// 终止符之后的字节（体），调用方必须先消费它，否则流水线写入的体会被吞掉。
/// 判据在累积 buffer 上检查，跨 read 边界的 [`HEAD_TERMINATOR`] 仍能识别，
/// 与逐字节版逐字节等价（见 [`find_head_terminator`]）。
fn read_head(stream: &mut TcpStream) -> Result<(Vec<u8>, Vec<u8>), HttpError> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::ELEMENT_NOT_FOUND;
    use crate::testing::{FakeSurface, fixture_tree, shared};
    use yeban_mcp::security::{RunMode, ScopeSet};
    use yeban_ui_test_port::port::Permission;

    fn server() -> UiHttpServer {
        server_with(
            Permission::Administrative,
            ScopeSet::all(),
            RunMode::Production,
        )
    }

    fn server_with(permission: Permission, granted: ScopeSet, mode: RunMode) -> UiHttpServer {
        let state = shared(permission);
        let service = UiService::new(
            BearerToken::generate().token,
            granted,
            mode,
            Box::new(FakeSurface {
                state,
                tree: fixture_tree(),
            }),
        );
        UiHttpServer::bind_loopback(service).expect("绑环回")
    }

    fn bearer(server: &UiHttpServer) -> String {
        format!("Bearer {}", server.token().expose())
    }

    fn request(authorization: Option<&str>, body: &str) -> String {
        let mut head = format!(
            "POST {UI_MCP_PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n",
            body.len()
        );
        if let Some(value) = authorization {
            head.push_str(&format!("Authorization: {value}\r\n"));
        }
        head.push_str("\r\n");
        head.push_str(body);
        head
    }

    fn parse(response: &HttpResponse) -> serde_json::Value {
        serde_json::from_str(&response.body).expect("响应体必须是 JSON")
    }

    /// 判据: 只绑环回 + 动态端口（绑定后**回读**地址再断言）。
    #[test]
    fn bind_is_loopback_only_and_uses_a_dynamic_port() {
        let server = server();
        let address = server.local_addr().expect("回读地址");
        assert!(address.ip().is_loopback(), "必须绑在环回上: {address}");
        assert_ne!(address.port(), 0, "端口 0 是**请求**, 系统分配后必须非 0");

        // 绝不允许的地址：用 `Ipv4Addr::UNSPECIFIED` 构造，**不写那个字面量**
        // （守卫 G04 是文本守卫，本判据不依赖它；见 mcp-core notes §3.3）。
        for bad in [
            SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), 1234),
            SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED), 1234),
        ] {
            assert!(
                assert_loopback(bad).is_err(),
                "非环回地址必须被 assert_loopback 拒绝: {bad}"
            );
        }
        assert!(assert_loopback(SocketAddr::new(IpAddr::V4(LOOPBACK_IPV4), 1)).is_ok());
    }

    /// 判据: 缺 / 错 / 形状非法的凭据一律 401 + `WWW-Authenticate`，**不回退放开**。
    #[test]
    fn missing_and_wrong_tokens_are_rejected_with_401() {
        let server = server();
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"ui/methods"}"#;

        for (label, header) in [
            ("缺凭据", None),
            (
                "错凭据",
                Some("Bearer 0000000000000000000000000000000000000000000000000000000000000000"),
            ),
            ("形状非法", Some("Basic dXNlcjpwYXNz")),
        ] {
            let response = server.handle_text(&request(header, body));
            assert_eq!(response.status, 401, "{label}");
            assert!(
                response
                    .headers
                    .iter()
                    .any(|(name, value)| *name == "WWW-Authenticate" && value.contains("Bearer")),
                "{label} 必须带 Bearer 挑战"
            );
            let json = parse(&response);
            assert_eq!(json["error"]["code"], yeban_mcp::jsonrpc::UNAUTHORIZED);
            assert_eq!(json["id"], serde_json::Value::Null);
        }
    }

    /// 判据: 对 token 才 200，且 `id` **原样回显**。
    #[test]
    fn valid_token_gets_200_and_echoes_the_id() {
        let server = server();
        let header = bearer(&server);
        let response = server.handle_text(&request(
            Some(&header),
            r#"{"jsonrpc":"2.0","id":"live","method":"ui/tree"}"#,
        ));
        assert_eq!(response.status, 200);
        let json = parse(&response);
        assert_eq!(json["id"], "live");
        assert_eq!(json["result"]["tree"]["count"], 3);
    }

    /// 判据: 生产模式下，**即便 token 合法**，事件注入也在这条链路上被硬拒。
    ///
    /// 这是判据 ③ 的 HTTP 侧端到端版本 —— 它证明硬禁不在传输层被绕过。
    #[test]
    fn ui_inject_is_still_hard_denied_in_production_over_http() {
        let server = server();
        let header = bearer(&server);
        let response = server.handle_text(&request(
            Some(&header),
            r#"{"jsonrpc":"2.0","id":5,"method":"ui/dispatch_key_press","params":{"keyCode":"Tab"}}"#,
        ));
        assert_eq!(response.status, 403);
        let json = parse(&response);
        assert_eq!(json["error"]["data"]["kind"], "forbidden-in-production");
        assert_eq!(json["error"]["data"]["scope"], "ui:inject");

        // 测试模式下同一条请求才放行（且执行面真的被调用）。
        let server = server_with(Permission::Interactive, ScopeSet::all(), RunMode::Test);
        let header = bearer(&server);
        let response = server.handle_text(&request(
            Some(&header),
            r#"{"jsonrpc":"2.0","id":5,"method":"ui/dispatch_key_press","params":{"keyCode":"Tab"}}"#,
        ));
        assert_eq!(response.status, 200);
        assert_eq!(parse(&response)["result"]["keyCode"], "Tab");
    }

    /// 判据: 传输层的协议错误各有明确状态码，且**方法先于 Content-Length** 判。
    #[test]
    fn protocol_errors_have_explicit_statuses() {
        let server = server();
        let header = bearer(&server);

        // 方法不对 ⇒ 405 + Allow（即使没有 Content-Length）。
        let get = format!("GET {UI_MCP_PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let response = server.handle_text(&get);
        assert_eq!(response.status, 405);
        assert!(
            response
                .headers
                .iter()
                .any(|(name, value)| *name == "Allow" && value == SUPPORTED_METHOD)
        );

        // 端点不对 ⇒ 404。
        let wrong_path = request(Some(&header), "{}").replace(UI_MCP_PATH, "/nope");
        assert_eq!(server.handle_text(&wrong_path).status, 404);

        // 没有 Content-Length ⇒ 411。
        let no_length = format!("POST {UI_MCP_PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert_eq!(server.handle_text(&no_length).status, 411);

        // 体超上限 ⇒ 413（**先判长度再分配**）。
        let oversized = format!(
            "POST {UI_MCP_PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {header}\r\nContent-Length: {}\r\n\r\n",
            MAX_REQUEST_BODY_BYTES + 1
        );
        assert_eq!(server.handle_text(&oversized).status, 413);

        // 请求行/版本不合法 ⇒ 400 / 505（复用 `yeban-mcp` 的报文层）。
        assert_eq!(server.handle_text("garbage\r\n\r\n").status, 400);
        let bad_version = format!("POST {UI_MCP_PATH} HTTP/2.0\r\nHost: 127.0.0.1\r\n\r\n");
        assert_eq!(server.handle_text(&bad_version).status, 505);
    }

    /// 判据: 找不到的语义 ID 在 HTTP 上映射到 400（`-32006` 的映射有判据）。
    #[test]
    fn element_not_found_maps_to_400() {
        let server = server();
        let header = bearer(&server);
        let response = server.handle_text(&request(
            Some(&header),
            r#"{"jsonrpc":"2.0","id":2,"method":"ui/node","params":{"elementId":"track-9-fader"}}"#,
        ));
        assert_eq!(response.status, 400);
        let json = parse(&response);
        assert_eq!(json["error"]["code"], ELEMENT_NOT_FOUND);
        assert_eq!(
            crate::service::http_status_for(&yeban_mcp::jsonrpc::ErrorObject::new(
                ELEMENT_NOT_FOUND,
                "x"
            )),
            400
        );
    }

    /// 判据: 真环回 socket 上的端到端（`serve_once` + `std::net::TcpStream`）。
    ///
    /// 端到端**不需要**第二个线程：`connect` 会把请求排进 listen backlog，
    /// 随后同一线程里 `serve_once` 处理它，再去读响应。这也顺带证明"执行面不必是 `Send`"
    /// —— 真实 Slint 窗口正是不 `Send` 的（见 [`UiHttpServer::serve_forever`] 的说明）。
    #[test]
    fn end_to_end_over_a_real_loopback_socket() {
        let server = server();
        let address = server.local_addr().expect("地址");
        let header = bearer(&server);
        let body = r#"{"jsonrpc":"2.0","id":42,"method":"ui/dynamic_regions"}"#;
        let raw = request(Some(&header), body);

        let mut stream = TcpStream::connect(address).expect("连环回");
        stream
            .write_all(raw.as_bytes())
            .and_then(|()| stream.flush())
            .expect("写请求");
        server.serve_once().expect("服务一个连接");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("读响应");
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        let json: serde_json::Value =
            serde_json::from_str(response.split_once("\r\n\r\n").expect("有头体分隔").1)
                .expect("响应体是 JSON");
        assert_eq!(json["id"], 42);
        assert_eq!(json["result"]["count"], 2);
    }

    // ---- P1-8 环回安全校验回归测试（复用 yeban-mcp 实现）----

    #[test]
    fn loopback_security_rejects_non_loopback_host() {
        let server = server();
        let raw = format!(
            "POST {UI_MCP_PATH} HTTP/1.1\r\nHost: evil.example.com\r\nContent-Length: 2\r\n\r\n{{}}"
        );
        let resp = server.handle_text(&raw);
        assert_eq!(resp.status, 403, "非环回 Host 必须 403: {:?}", resp.body);
        assert!(
            resp.body.contains("invalid-host"),
            "错误 kind: {}",
            resp.body
        );
    }

    #[test]
    fn loopback_security_rejects_cross_origin() {
        let server = server();
        let raw = format!(
            "POST {UI_MCP_PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\nContent-Length: 2\r\n\r\n{{}}"
        );
        let resp = server.handle_text(&raw);
        assert_eq!(resp.status, 403, "跨站 Origin 必须 403: {:?}", resp.body);
        assert!(
            resp.body.contains("cross-origin"),
            "错误 kind: {}",
            resp.body
        );
    }

    #[test]
    fn loopback_security_rejects_transfer_encoding_with_content_length() {
        let server = server();
        let raw = format!(
            "POST {UI_MCP_PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n{{}}"
        );
        let resp = server.handle_text(&raw);
        assert_eq!(resp.status, 400, "TE+CL 必须 400: {:?}", resp.body);
        assert!(
            resp.body.contains("transfer-encoding-forbidden"),
            "错误 kind: {}",
            resp.body
        );
    }

    #[test]
    fn loopback_security_allows_normal_loopback_request() {
        let server = server();
        let header = bearer(&server);
        // 正常环回请求（带 Host、合法 Origin）不应因安全校验被拒。
        let body = r#"{"jsonrpc":"2.0","id":"live","method":"ui/tree"}"#;
        let raw = format!(
            "POST {UI_MCP_PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: http://localhost:3000\r\nAuthorization: {header}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let resp = server.handle_text(&raw);
        assert_ne!(resp.status, 403, "正常环回不应被 403: {:?}", resp.body);
        assert!(
            !resp.body.contains("invalid-host")
                && !resp.body.contains("cross-origin")
                && !resp.body.contains("transfer-encoding-forbidden"),
            "正常环回不应触发安全校验拒绝: {:?}",
            resp.body
        );
    }

    /// 安全校验必须先于路由：非法 Host 打到不存在的路径必须 403，不能 404。
    #[test]
    fn stream_checks_security_before_unknown_path() {
        let server = server();
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("绑定环回");
        let address = listener.local_addr().expect("地址");
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let mut client = TcpStream::connect(address).expect("连接环回");
                client
                    .write_all(
                        b"POST /definitely-not-ui-mcp HTTP/1.1\r\nHost: evil.example\r\nContent-Length: 0\r\n\r\n",
                    )
                    .expect("写请求");
                client.shutdown(std::net::Shutdown::Write).expect("半关");
                let mut text = String::new();
                client.read_to_string(&mut text).expect("读响应");
                assert!(
                    text.starts_with("HTTP/1.1 403 Forbidden\r\n"),
                    "非法 Host 打未知路径必须 403，不能先泄露 404: {text}"
                );
                assert!(!text.contains("unknown-path"), "不得落入 404: {text}");
            });
            let (mut stream, _peer) = listener.accept().expect("accept");
            prepare_connection(&stream).expect("设置超时");
            server.handle_stream(&mut stream).expect("处理连接");
        });
    }

    /// 回归（T-FIX-38）：accept 出来的连接必须带读/写超时。
    /// 少了这一步，`serve_forever` 的单线程 accept 循环可被一条空闲连接永久卡死。
    #[test]
    fn accepted_connection_gets_read_and_write_timeouts() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("绑定环回");
        let address = listener.local_addr().expect("本地地址");
        let _client = TcpStream::connect(address).expect("连环回");
        let (server_stream, _peer) = listener.accept().expect("accept");
        prepare_connection(&server_stream).expect("设置超时");
        assert_eq!(
            server_stream.read_timeout().expect("读超时可查询"),
            Some(CONNECTION_TIMEOUT)
        );
        assert_eq!(
            server_stream.write_timeout().expect("写超时可查询"),
            Some(CONNECTION_TIMEOUT)
        );
    }

    /// 回归（T-FIX-38）：只连不发的连接要**在超时后返回**，不是无限挂住。
    ///
    /// 超时被翻译成一条 5xx 响应（协议层错误不 panic、不静默），所以
    /// `handle_stream` 的返回值可以是 `Ok`；关键是**耗时**卡在超时附近。
    #[test]
    fn idle_connection_is_dropped_instead_of_hanging_forever() {
        let server = server();
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("绑定环回");
        let address = listener.local_addr().expect("本地地址");
        let client = TcpStream::connect(address).expect("连环回");
        let (mut stream, _peer) = listener.accept().expect("accept");
        prepare_connection(&stream).expect("设置超时");

        let started = std::time::Instant::now();
        let outcome = server.handle_stream(&mut stream);
        let elapsed = started.elapsed();
        assert!(
            elapsed >= CONNECTION_TIMEOUT,
            "应等满超时才断开，而不是立刻返回: {elapsed:?}"
        );
        assert!(
            elapsed < CONNECTION_TIMEOUT * 3,
            "不能在读上无限挂住: {elapsed:?}（outcome={outcome:?}）"
        );
        // 连接必须被服务端断掉：客户端读到 5xx 响应、EOF 或错误，都算"没被吊着"。
        client
            .set_read_timeout(Some(CONNECTION_TIMEOUT))
            .expect("客户端读超时");
        let mut probe = [0_u8; 64];
        let mut client_ref = &client;
        match client_ref.read(&mut probe) {
            Ok(0) | Err(_) => {}
            Ok(n) => {
                let text = String::from_utf8_lossy(&probe[..n]);
                assert!(
                    text.starts_with("HTTP/1.1 5") || text.starts_with("HTTP/1.1 4"),
                    "超时应以错误响应收场，实际: {text:?}"
                );
            }
        }
    }
}
