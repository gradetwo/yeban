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

use std::io::Write as _;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Mutex, MutexGuard};

use yeban_mcp::security::{BearerToken, Channel};
use yeban_mcp::transport::http::{
    BEARER_CHALLENGE, DYNAMIC_PORT, HttpError, HttpRequest, HttpResponse, HttpServer,
    LOOPBACK_IPV4, MAX_REQUEST_BODY_BYTES, SUPPORTED_METHOD, assert_loopback, assert_loopback_peer,
    parse_head, split_message,
};

use crate::service::UiService;
use crate::transport::UI_MCP_PATH;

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
        let response = match HttpServer::read_head_request(stream) {
            // 方法与端点先判: 否则一个不带 `Content-Length` 的 `GET` 会先撞上 411,
            // 让人以为"服务器要求 body"而不是"服务器不接受这个方法"。
            Ok((mut request, leftover)) => {
                // 安全校验必须先于方法/路径判断：非法 Host/Origin 打到不存在的
                // 路径时要回答 403，而不是先泄露“这个路径不存在”的 404。
                if let Err(error) = request.validate_loopback_security() {
                    error.outcome()
                } else if request.method != SUPPORTED_METHOD {
                    method_not_allowed(&request.method)
                } else if !matches!(request.path(), UI_MCP_PATH | "/") {
                    unknown_path(&request.target)
                } else {
                    match HttpServer::read_body(stream, &mut request, leftover) {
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

fn outcome_of(error: &HttpError) -> HttpResponse {
    error.outcome()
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

/// 把已 accept 的连接切回阻塞，并给读、写各一个 [`CONNECTION_TIMEOUT`]。
fn prepare_connection(stream: &TcpStream) -> std::io::Result<()> {
    stream
        .set_nonblocking(false)
        .and_then(|()| stream.set_read_timeout(Some(CONNECTION_TIMEOUT)))
        .and_then(|()| stream.set_write_timeout(Some(CONNECTION_TIMEOUT)))
}
