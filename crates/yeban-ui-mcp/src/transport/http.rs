//! 环回 HTTP/1.1 传输（联网形态）[ARCH-UI-004, ARCH-SEC-002, MUST-GATE-009]。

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
const CONNECTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// 环回 HTTP 服务。
pub struct UiHttpServer {
    listener: TcpListener,
    service: Mutex<UiService>,
}

impl UiHttpServer {
    /// 绑定 `127.0.0.1:0`，并**回读 `local_addr()` 断言是环回**。
    pub fn bind_loopback(service: UiService) -> Result<Self, HttpError> {
        let address = SocketAddr::new(IpAddr::V4(LOOPBACK_IPV4), DYNAMIC_PORT);
        let listener =
            TcpListener::bind(address).map_err(|source| HttpError::Bind { address, source })?;
        let server = Self {
            listener,
            service: Mutex::new(service),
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

    /// 期望的 Bearer Token（只用于启动日志与判据）。
    #[must_use]
    pub fn token(&self) -> BearerToken {
        self.lock().expected_token().clone()
    }

    /// 取服务（锁被毒化时仍然取内层 —— 环回开发服务宁可继续回答并如实报错，
    fn lock(&self) -> MutexGuard<'_, UiService> {
        match self.service.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// 处理一个已解析的请求。
    fn respond(&self, request: &HttpRequest) -> HttpResponse {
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
    pub fn handle_stream(&self, stream: &mut TcpStream) -> Result<(), HttpError> {
        let response = match HttpServer::read_head_request(stream) {
            Ok((mut request, leftover)) => {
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
    pub fn serve_once(&self) -> Result<(), HttpError> {
        let (mut stream, peer) = self
            .listener
            .accept()
            .map_err(|source| HttpError::Io { source })?;
        assert_loopback_peer(peer)?;
        self.handle_stream(&mut stream)
    }

    /// 把监听 socket 切成非阻塞（给"在**别人的循环**里泵"的产品宿主用）。
    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), HttpError> {
        self.listener
            .set_nonblocking(nonblocking)
            .map_err(|source| HttpError::Io { source })
    }

    /// **非阻塞地**服务**至多一个**待处理连接（[`Self::serve_once`] 的"泵"形态）。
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
            if let Err(source) = prepare_connection(&stream) {
                eprintln!("yeban-ui-mcp: 设置连接超时失败，已断开该连接: {source}");
                continue;
            }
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
