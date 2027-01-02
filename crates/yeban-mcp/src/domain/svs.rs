//! `synthesize_singing` / `svs_job` —— 伶人 SVS 服务的 MCP 客户端工具。

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value};
use yeban_model::PPQ;

use super::error::Fault;
use super::store;
use crate::tools::ToolCall;

/// 本地缺省服务地址（规格：本地缺省 `http://127.0.0.1:8000`）。
pub const DEFAULT_SERVICE_URL: &str = "http://127.0.0.1:8000";

/// 服务地址的环境变量名。
pub const ENV_SERVICE_URL: &str = "YEBAN_SVS_URL";

/// API key 的环境变量名（唯一来源；⛔ 不是工具参数）。
pub const ENV_API_KEY: &str = "YEBAN_SVS_API_KEY";

/// 显式豁免非环回明文 `http://` SVS 服务的环境变量（设为 `1` 或 `true` 才放行，否则默认拒绝）。
pub const ENV_ALLOW_INSECURE_HTTP: &str = "YEBAN_SVS_ALLOW_INSECURE_HTTP";

fn allow_insecure_http_env() -> bool {
    std::env::var(ENV_ALLOW_INSECURE_HTTP).is_ok_and(|v| {
        let trimmed = v.trim();
        trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
    })
}

/// 实测偏差超过该阈值（毫秒）时进 `deviationWarnings`（SoulX 与 VR 同阈值）。
pub const DEVIATION_WARN_MS: f64 = 100.0;

/// 取回 wav 的本地暂存目录名（`std::env::temp_dir()` 之下）。
pub const CACHE_DIR_NAME: &str = "yeban-svs";

/// JSON 请求的读写超时（与 `svs_client.py` 的 120 秒同口径）。
const JSON_TIMEOUT: Duration = Duration::from_secs(120);

/// 音频字节的读写超时（与 `svs_client.py` 的 300 秒同口径）。
const AUDIO_TIMEOUT: Duration = Duration::from_secs(300);

/// 连接超时。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// JSON 端点的响应体字节上限（提交回执 / 状态 / 回执都是小 JSON，
const MAX_JSON_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

/// 音频端点的响应体字节上限（一遍 wav）。按 96 kHz / 32-bit float /
const MAX_AUDIO_RESPONSE_BYTES: u64 = 512 * 1024 * 1024;

/// 解析后的服务配置（地址 + 可选 API key）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SvsConfig {
    /// 去掉末尾 `/` 的 base URL（`http(s)://host[:port][/prefix]`）。
    pub base_url: String,
    /// `YEBAN_SVS_API_KEY`（空串按未提供处理）。
    pub api_key: Option<String>,
    /// 配置级告警（当前只有"非环回 http 明文传输"一条）；调用方必须原样上报。
    pub warnings: Vec<Value>,
}

/// 非环回 `http` 的响亮告警（纯函数，便于独立钉住）；`https` 与环回均不告警。
fn insecure_http_warning(scheme: &str, base_url: &str, host: &str) -> Option<Value> {
    if scheme != "http" || is_loopback_host(host) {
        return None;
    }
    Some(serde_json::json!({
        "field": "service_url",
        "reason": "insecureHttpService",
        "severity": "warning",
        "message": format!(
            "SVS 服务 {base_url} 是非环回 http：API key 与乐谱将明文传输；\
             请改用 https（tree-in ureq+rustls 已支持），不要把明文当安全调用"
        ),
    }))
}

/// 解析服务配置：实参 > 环境变量 > 缺省。
pub fn resolve_config(service_url_arg: Option<&str>) -> Result<SvsConfig, Fault> {
    let env_url = std::env::var(ENV_SERVICE_URL).ok();
    let env_key = std::env::var(ENV_API_KEY).ok();
    resolve_config_with_env(
        service_url_arg,
        env_url.as_deref(),
        env_key.as_deref(),
        allow_insecure_http_env(),
    )
}

fn resolve_config_with_env(
    service_url_arg: Option<&str>,
    env_service_url: Option<&str>,
    env_api_key: Option<&str>,
    allow_insecure_http: bool,
) -> Result<SvsConfig, Fault> {
    let (raw, from_tool_arg) = match service_url_arg {
        // ISS-MXU2CEDV-84C535: explicit empty service_url must fail loudly rather than hitting default 127.0.0.1:8000.
        Some(url) if url.trim().is_empty() => {
            return Err(fault_json!(
                invalid_param,
                "`service_url` 不得为空字符串；省略该参数以使用默认值或环境变量配置",
                "field": "service_url",
                "reason": "parameterMustBeNonEmpty",
            ));
        }
        Some(url) => (url.to_owned(), true),
        None => match env_service_url {
            Some(url) if !url.is_empty() => (url.to_owned(), false),
            _ => (DEFAULT_SERVICE_URL.to_owned(), false),
        },
    };
    let base_url = raw.trim_end_matches('/').to_owned();
    let (scheme, rest) = base_url.split_once("://").ok_or_else(|| {
        fault_json!(invalid_param, "`service_url` 必须是 http(s) 地址".to_owned(), "field": "service_url", "reason": "serviceUrlNotHttp")
    })?;
    if scheme != "http" && scheme != "https" {
        return Err(
            fault_json!(invalid_param, format!("`service_url` 只支持 http/https 协议，收到 `{scheme}`"), "field": "service_url", "reason": "serviceUrlNotHttp"),
        );
    }
    // ISS-MY79M95P-A13DD1: reject URL userinfo credentials loudly and never echo raw credentials.
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if authority.contains('@') {
        return Err(fault_json!(
            invalid_param,
            "`service_url` 不允许包含 userinfo 凭据（user:pass@）；请通过环境变量配置 API key",
            "field": "service_url",
            "reason": "serviceUrlUserinfoForbidden",
        ));
    }
    let target = parse_http_target(&base_url)?;
    if from_tool_arg && !is_loopback_host(&target.host) {
        return Err(fault_json!(invalid_param, format!(
                    "工具实参 `service_url` 只允许环回地址（localhost / 127.0.0.0/8 / ::1），\
                     收到: {base_url}；远端 SVS 地址请由操作者在服务端环境变量 \
                     {ENV_SERVICE_URL} 中配置——API key 只发往配置里指定的服务源，\
                     ⛔ 不随调用方给的地址外发"
                ), "field": "service_url", "reason": "serviceUrlNotLoopback"));
    }
    let mut warnings = Vec::new();
    if let Some(warning) = insecure_http_warning(scheme, &base_url, &target.host) {
        if !allow_insecure_http {
            return Err(fault_json!(
                invalid_param,
                format!(
                    "拒绝向非环回明文 http 地址 {base_url} 发送 SVS 请求（API key 与乐谱会明文外发）；\
                     请改用 https，或仅在受信任内网显式设置 {ENV_ALLOW_INSECURE_HTTP}=1 豁免"
                ),
                "field": "service_url",
                "reason": "insecureHttpService"
            ));
        }
        warnings.push(warning);
    }
    let api_key = env_api_key.filter(|key| !key.is_empty()).map(str::to_owned);
    Ok(SvsConfig {
        base_url,
        api_key,
        warnings,
    })
}

/// host 是否环回（`localhost` / 127.0.0.0/8 / `::1`）。
fn is_loopback_host(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host);
    if bare.eq_ignore_ascii_case("localhost") || bare.eq_ignore_ascii_case("localhost.") {
        return true;
    }
    bare.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn write_svs_temp_file(cache_path: &Path, wav: &[u8]) -> Result<(), Fault> {
    store::guard_file_output(cache_path, None, "wav")?;
    if let Some(parent) = cache_path.parent() {
        if let Ok(meta) = std::fs::symlink_metadata(parent)
            && meta.file_type().is_symlink()
        {
            return Err(Fault::io_msg(format!(
                "拒绝向符号链接 SVS 暂存目录写入: {}",
                parent.display()
            )));
        }
        std::fs::create_dir_all(parent)
            .map_err(|error| super::error::from_io("创建 SVS 暂存目录", &error))?;
    }
    if let Ok(meta) = std::fs::symlink_metadata(cache_path)
        && meta.file_type().is_symlink()
    {
        return Err(Fault::io_msg(format!(
            "拒绝覆盖符号链接 SVS 暂存文件: {}",
            cache_path.display()
        )));
    }
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file_name = cache_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("svs.wav");
    let tmp_path =
        cache_path.with_file_name(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(wav)?;
        file.sync_all()?;
        std::fs::rename(&tmp_path, cache_path)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    write_result.map_err(|error| super::error::from_io("写 SVS 暂存 wav", &error))
}

/// `http://host[:port][/prefix]` 的解析结果。
#[derive(Clone, Debug, PartialEq, Eq)]
struct HttpTarget {
    /// 是否 https（https 走 ureq+rustls，http 走 std::net）。
    https: bool,
    /// `host` 或 `[ipv6]`（含括号，供 `TcpStream::connect` 直接用）。
    host: String,
    port: u16,
    /// 路径前缀（不含末尾 `/`；无前缀为空串）。
    prefix: String,
    /// `Host` 请求头值（`host` 或 `host:port`）。
    host_header: String,
}

/// 解析 `http(s)` 地址（`resolve_config` 已保证 scheme 为 `http` 或 `https`）。
fn parse_http_target(base_url: &str) -> Result<HttpTarget, Fault> {
    if base_url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(
            fault_json!(invalid_param, format!("`service_url` 含控制字符或空白: {base_url:?}"), "field": "service_url", "reason": "serviceUrlControlChars"),
        );
    }
    let (scheme, rest) = base_url.split_once("://").unwrap_or(("http", base_url));
    let https = scheme == "https";
    let default_port = if https { 443 } else { 80 };
    let (authority, prefix) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, String::new()),
    };
    if authority.is_empty() {
        return Err(
            fault_json!(invalid_param, format!("`service_url` 没有 host: {base_url}"), "field": "service_url", "reason": "serviceUrlNoHost"),
        );
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        match bracketed.split_once("]:") {
            Some((inner, port_text)) => (format!("[{inner}]"), parse_port(port_text, base_url)?),
            None => (authority.to_owned(), default_port),
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port_text)) => {
                if port_text.is_empty() || !port_text.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(
                        fault_json!(invalid_param, format!("`service_url` 的端口非法: {base_url}"), "field": "service_url", "reason": "serviceUrlBadPort"),
                    );
                }
                (host.to_owned(), parse_port(port_text, base_url)?)
            }
            None => (authority.to_owned(), default_port),
        }
    };
    let host_header = if port == default_port {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    Ok(HttpTarget {
        https,
        host,
        port,
        prefix: prefix.trim_end_matches('/').to_owned(),
        host_header,
    })
}

/// 解析端口文本（1..=65535）。
fn parse_port(text: &str, base_url: &str) -> Result<u16, Fault> {
    text.parse::<u16>()
        .ok()
        .filter(|port| *port > 0)
        .ok_or_else(|| {
            fault_json!(invalid_param, format!("`service_url` 的端口非法: {base_url}"), "field": "service_url", "reason": "serviceUrlBadPort")
        })
}

/// 百分号编码（查询参数值；保留 `A-Z a-z 0-9 . _ ~ -`）。
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'-') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// 文件名净化（暂存路径用；`part` 是用户侧 label，可能含 `/` 等字符）。
fn sanitize_file_component(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

/// 取回 wav 的稳定暂存路径（见 [`CACHE_DIR_NAME`] 的幂等说明）。
///
/// 在净化后的 ASCII 前缀之外追加原始 `part` UTF-8 字节的 16 位 SHA-256 摘要，
/// 消除 `"a b"`/`"a=b"` 或等长中文标签之间的 sanitize 碰撞（`ISS-MXWHPHCA-177A87`）。
#[must_use]
pub fn wav_cache_path(job_id: &str, part: &str, take: u64) -> PathBuf {
    let mut prefix = sanitize_file_component(part);
    if prefix.len() > 48 {
        prefix.truncate(48);
    }
    let digest = yeban_model::AssetHash::of_bytes(part.as_bytes());
    let hash16 = &digest.as_str()[..16.min(digest.as_str().len())];
    std::env::temp_dir()
        .join(CACHE_DIR_NAME)
        .join(format!("{job_id}_{prefix}_{hash16}_take{take}.wav"))
}

/// 最小 HTTP/1.1 客户端（`std::net`；`Connection: close` + 读到 EOF）。
pub struct SvsClient {
    base_url: String,
    target: HttpTarget,
    api_key: Option<String>,
}

impl SvsClient {
    /// 由已解析配置建客户端。
    pub fn new(config: &SvsConfig) -> Result<Self, Fault> {
        Ok(Self {
            base_url: config.base_url.clone(),
            target: parse_http_target(&config.base_url)?,
            api_key: config.api_key.clone(),
        })
    }

    /// 供响应回显的服务地址（不含任何凭据）。
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// `POST /v1/synthesize`：提交 parts，返回服务端原样回执。
    pub fn synthesize(&self, parts: &Value) -> Result<Value, Fault> {
        let body = serde_json::to_vec(&serde_json::json!({ "parts": parts })).map_err(|error| {
            fault_json!(io_error, format!("提交载荷序列化失败: {error}"), "reason": "svsRequestEncodeFailed")
        })?;
        let response = self.request(
            "POST",
            "/v1/synthesize",
            Some(&body),
            JSON_TIMEOUT,
            MAX_JSON_RESPONSE_BYTES,
        )?;
        self.expect_json(response, "提交歌声合成任务")
    }

    /// `GET /v1/jobs/{id}`：返回服务端状态全文。
    pub fn job_status(&self, job_id: &str) -> Result<Value, Fault> {
        let response = self.request(
            "GET",
            &format!("/v1/jobs/{job_id}"),
            None,
            JSON_TIMEOUT,
            MAX_JSON_RESPONSE_BYTES,
        )?;
        if response.status == 404 {
            return Err(
                fault_json!(entity_not_found, format!("SVS 服务上没有任务 {job_id}"), "reason": "svsJobNotFound", "job_id": job_id),
            );
        }
        self.expect_json(response, "查询 SVS 任务状态")
    }

    /// `GET /v1/jobs/{id}/receipt`：返回回执全文。
    pub fn job_receipt(&self, job_id: &str) -> Result<Value, Fault> {
        let response = self.request(
            "GET",
            &format!("/v1/jobs/{job_id}/receipt"),
            None,
            JSON_TIMEOUT,
            MAX_JSON_RESPONSE_BYTES,
        )?;
        if response.status == 404 {
            return Err(
                fault_json!(entity_not_found, format!("SVS 服务上没有任务 {job_id}"), "reason": "svsJobNotFound", "job_id": job_id),
            );
        }
        if response.status == 409 {
            return Err(
                fault_json!(io_error, format!("任务 {job_id} 尚未完成，回执未写出（先用 want=status 轮询）"), "reason": "receiptNotReady",
                    "job_id": job_id,
                    "detail": excerpt(&response.body),),
            );
        }
        self.expect_json(response, "取 SVS 任务回执")
    }

    /// `GET /v1/jobs/{id}/audio?part=&take=`：返回 wav 字节。
    pub fn job_audio(&self, job_id: &str, part: &str, take: u64) -> Result<Vec<u8>, Fault> {
        let path = format!(
            "/v1/jobs/{job_id}/audio?part={}&take={take}",
            percent_encode(part)
        );
        let response = self.request("GET", &path, None, AUDIO_TIMEOUT, MAX_AUDIO_RESPONSE_BYTES)?;
        if response.status == 404 {
            return Err(
                fault_json!(io_error, format!("任务 {job_id} 的音频缺失（part={part} take={take}）"), "reason": "svsAudioNotFound",
                    "job_id": job_id,
                    "part": part,
                    "take": take,),
            );
        }
        if !(200..300).contains(&response.status) {
            return Err(http_fault(&response, "取 SVS 音频"));
        }
        Ok(response.body)
    }

    /// 一次原始请求（方法 + 路径 + 可选 JSON 体 + 超时 + 响应字节上限）。
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        timeout: Duration,
        max_response_bytes: u64,
    ) -> Result<HttpResponse, Fault> {
        if self.target.https {
            return self.request_https(method, path, body, timeout, max_response_bytes);
        }
        let full_path = format!("{}{path}", self.target.prefix);
        let addr = format!("{}:{}", self.target.host, self.target.port);
        let host_is_localhost = self.target.host.eq_ignore_ascii_case("localhost")
            || self.target.host.eq_ignore_ascii_case("localhost.");
        let resolved: Vec<std::net::SocketAddr> = if host_is_localhost {
            // ISS-MXWHPI69-97AC04：localhost 必须显式覆盖 IPv4 环回；某些解析器
            // 只返回 ::1，纯 IPv4 本地服务会得到 connection refused。
            let mut candidates = Vec::new();
            for candidate in [
                format!("127.0.0.1:{}", self.target.port),
                format!("[::1]:{}", self.target.port),
            ] {
                if let Ok(addrs) = candidate.to_socket_addrs() {
                    candidates.extend(addrs);
                }
            }
            candidates
        } else {
            addr.to_socket_addrs()
                .map_err(|error| io_fault("解析服务地址", &error))?
                .collect()
        };
        if resolved.is_empty() {
            return Err(
                fault_json!(io_error, format!("SVS 服务地址解析不到任何地址: {addr}"), "reason": "serviceUnreachable"),
            );
        }
        let mut last_error = None;
        let mut connected = None;
        for socket_addr in resolved {
            match TcpStream::connect_timeout(&socket_addr, CONNECT_TIMEOUT) {
                Ok(stream) => {
                    connected = Some(stream);
                    break;
                }
                Err(error) => last_error = Some(error),
            }
        }
        let mut stream = connected.ok_or_else(|| {
            io_fault(
                "连接 SVS 服务",
                last_error
                    .as_ref()
                    .expect("resolved is non-empty so at least one attempt ran"),
            )
        })?;
        stream
            .set_read_timeout(Some(timeout))
            .and_then(|()| stream.set_write_timeout(Some(timeout)))
            .map_err(|error| io_fault("设置 SVS 连接超时", &error))?;
        let mut request = format!(
            "{method} {full_path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            self.target.host_header
        );
        if let Some(key) = &self.api_key {
            request.push_str(&format!("Authorization: Bearer {key}\r\n"));
        }
        if let Some(body) = body {
            request.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            ));
        } else {
            request.push_str("\r\n");
        }
        stream
            .write_all(request.as_bytes())
            .and_then(|()| body.map_or(Ok(()), |body| stream.write_all(body)))
            .map_err(|error| io_fault("发送 SVS 请求", &error))?;
        let raw = read_capped(&mut stream, max_response_bytes)?;
        parse_response(&raw)
    }

    /// https 请求：复用树内 `ureq`+`rustls`（与音源目录同一个 TLS 依赖）。
    fn request_https(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        timeout: Duration,
        max_response_bytes: u64,
    ) -> Result<HttpResponse, Fault> {
        let scheme = if self.target.https { "https" } else { "http" };
        let url = format!(
            "{scheme}://{}:{}{}{path}",
            self.target.host, self.target.port, self.target.prefix
        );
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_per_read(Some(timeout))
            .timeout_global(Some(timeout))
            .max_redirects(0)
            .build()
            .into();
        let authorization = self.api_key.as_ref().map(|key| format!("Bearer {key}"));
        let mut response = match (method, body) {
            ("POST", Some(body)) => {
                let mut request = agent.post(&url).header("Content-Type", "application/json");
                if let Some(value) = &authorization {
                    request = request.header("Authorization", value);
                }
                request.send(body)
            }
            ("POST", None) => {
                let mut request = agent.post(&url);
                if let Some(value) = &authorization {
                    request = request.header("Authorization", value);
                }
                request.send(&b""[..])
            }
            ("GET", None) => {
                let mut request = agent.get(&url);
                if let Some(value) = &authorization {
                    request = request.header("Authorization", value);
                }
                request.call()
            }
            (other, _) => {
                return Err(fault_json!(invalid_param, format!("SVS https 不支持的方法/载荷组合: {other}"), "reason": "svsUnsupportedMethod"));
            }
        }
        .map_err(|error| {
            fault_json!(io_error, format!("SVS https 请求失败：{error}"), "reason": "serviceHttpsError")
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(max_response_bytes)
            .read_to_vec()
            .map_err(|error| {
                if error.to_string().to_lowercase().contains("limit") {
                    fault_json!(io_error, format!("SVS 服务响应超过 {max_response_bytes} 字节上限，已拒绝读取"), "reason": "serviceResponseTooLarge")
                } else {
                    fault_json!(io_error, format!("读取 SVS https 响应失败：{error}"), "reason": "serviceHttpsError")
                }
            })?;
        Ok(HttpResponse {
            status,
            body: bytes,
        })
    }

    /// 2xx 响应体解析为 JSON；非 2xx ⇒ `serviceHttp`，坏 JSON ⇒ `serviceBadJson`。
    fn expect_json(&self, response: HttpResponse, context: &str) -> Result<Value, Fault> {
        if !(200..300).contains(&response.status) {
            return Err(http_fault(&response, context));
        }
        serde_json::from_slice(&response.body).map_err(|error| {
            fault_json!(io_error, format!("{context}：服务端返回的不是合法 JSON: {error}"), "reason": "serviceBadJson")
        })
    }
}

/// 原始 HTTP 响应（状态码 + 解码后的体）。
struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

/// 限流读完一条流：最多读 `max_bytes + 1` 字节，实际超过 `max_bytes`
fn read_capped<R: Read>(reader: R, max_bytes: u64) -> Result<Vec<u8>, Fault> {
    let mut raw = Vec::new();
    reader
        .take(max_bytes + 1)
        .read_to_end(&mut raw)
        .map_err(|error| io_fault("读取 SVS 响应", &error))?;
    if raw.len() as u64 > max_bytes {
        return Err(fault_json!(io_error, format!(
                "SVS 服务响应超过 {max_bytes} 字节上限，已拒绝读取\
                 （上限是防无界响应用尽内存的护栏，不是服务契约）"
            ), "reason": "serviceResponseTooLarge"));
    }
    Ok(raw)
}

/// 解析原始响应字节：状态行 + 头 + 体（分块解码 / 长度截断）。
fn parse_response(raw: &[u8]) -> Result<HttpResponse, Fault> {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| {
            fault_json!(io_error, "SVS 服务返回的响应没有完整的头", "reason": "serviceBadResponse")
        })?;
    let (head, body) = (&raw[..split], &raw[split + 4..]);
    let head_text = String::from_utf8_lossy(head);
    let mut lines = head_text.lines();
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| {
            fault_json!(io_error, format!("SVS 服务返回的状态行无法解析: {status_line}"), "reason": "serviceBadResponse")
        })?;
    let mut chunked = false;
    let mut content_length: Option<usize> = None;
    for line in lines {
        let (name, value) = match line.split_once(':') {
            Some((name, value)) => (name.trim().to_ascii_lowercase(), value.trim()),
            None => continue,
        };
        if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        }
        if name == "content-length" {
            content_length = value.parse().ok();
        }
    }
    let body = if chunked {
        decode_chunked(body)?
    } else if let Some(length) = content_length {
        body[..body.len().min(length)].to_vec()
    } else {
        body.to_vec()
    };
    Ok(HttpResponse { status, body })
}

/// 分块传输解码（忽略块扩展与 trailer）。
fn decode_chunked(mut body: &[u8]) -> Result<Vec<u8>, Fault> {
    let mut out = Vec::new();
    loop {
        let line_end = body
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| {
                fault_json!(io_error, "SVS 服务返回的分块体截断（无块大小行）", "reason": "serviceBadResponse")
            })?;
        let size_text = String::from_utf8_lossy(&body[..line_end]);
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| {
            fault_json!(io_error, format!("SVS 服务返回的分块大小无法解析: {size_text}"), "reason": "serviceBadResponse")
        })?;
        body = &body[line_end + 2..];
        if size == 0 {
            break;
        }
        if body.len() < size {
            return Err(
                fault_json!(io_error, "SVS 服务返回的分块体截断（块数据不足）", "reason": "serviceBadResponse"),
            );
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size..];
        body = body.strip_prefix(b"\r\n").ok_or_else(|| {
            fault_json!(io_error, "SVS 服务返回的分块体截断（块后无换行）", "reason": "serviceBadResponse")
        })?;
    }
    Ok(out)
}

/// `std::io::Error` ⇒ `IO_ERROR`（`reason: "serviceUnreachable"` 族；⛔ 不带凭据）。
fn io_fault(context: &str, error: &std::io::Error) -> Fault {
    use std::io::ErrorKind::{ConnectionRefused, NotFound, TimedOut};
    let reason = match error.kind() {
        TimedOut => "serviceTimeout",
        ConnectionRefused | NotFound => "serviceUnreachable",
        _ => "serviceIoError",
    };
    fault_json!(io_error, format!("{context}失败：{error}"), "reason": reason)
}

/// 非 2xx 响应 ⇒ `IO_ERROR`（状态码 + 体前 500 字节摘要，与 `svs_client.py` 同口径）。
fn http_fault(response: &HttpResponse, context: &str) -> Fault {
    fault_json!(io_error, format!(
            "{context}：服务返回 HTTP {}：{}",
            response.status,
            excerpt(&response.body)
        ), "reason": "serviceHttp",
            "httpStatus": response.status,)
}

/// 体摘要（前 500 字节，`String::from_utf8_lossy`；⛔ 响应体里没有凭据可带）。
fn excerpt(body: &[u8]) -> String {
    String::from_utf8_lossy(&body[..body.len().min(500)]).into_owned()
}

use std::str::FromStr as _;

use yeban_model::EntityId;

use super::ids::deterministic_id;
use super::import_audio;
use super::{Domain, Plan};
use crate::tools::ToolResponse;

/// `svs_job` 的 `want` 取值（缺省 `status`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvsWant {
    /// 查状态（`GET /v1/jobs/{id}`）。
    Status,
    /// 取一遍 wav（`GET /v1/jobs/{id}/audio?part=&take=`）。
    Audio,
    /// 取回执全文（`GET /v1/jobs/{id}/receipt`）。
    Receipt,
}

/// `svs_job` 的已解析实参（`ToolCall` 只校验了浅层类型；语义规则在这里）。
pub struct SvsJobArgs {
    /// 任务 id（字母 / 数字 / `_` / `-`，1..=128 字符）。
    pub job_id: String,
    /// 要做什么（缺省 `status`）。
    pub want: SvsWant,
    /// part label（`want=audio` 时必填）。
    pub part: Option<String>,
    /// 遍号（`want=audio` 时必填，0 起）。
    pub take: Option<u64>,
    /// 落轨目标音轨（给了才落轨；不给只取回）。
    pub track_id: Option<EntityId>,
    /// 落轨时乐谱起点 tick（缺省 0；只在给了 `trackId` 时有效）。
    pub start_tick: Option<u64>,
    /// 落轨时资产许可标识（落轨时必填，须在白名单内）。
    pub license: Option<String>,
    /// 落轨时片段增益（dB；只在给了 `trackId` 时有效）。
    pub gain_db: Option<f64>,
    /// 服务地址覆盖（缺省走配置解析：环境变量 > 缺省地址）。
    pub service_url: Option<String>,
}

/// 参数错误（`INVALID_PARAMETER_RANGE` + `field` + `reason`，绝不静默丢弃）。
fn param_fault(field: &str, reason: &str, message: String) -> Fault {
    fault_json!(invalid_param, message, "field": field, "reason": reason)
}

/// 取必填字符串（缺键 / 非字符串 / 空串 ⇒ 参数错误）。
fn req_string(args: &Map<String, Value>, field: &str) -> Result<String, Fault> {
    match args.get(field) {
        Some(Value::String(text)) if !text.is_empty() => Ok(text.clone()),
        Some(Value::String(_)) => Err(param_fault(
            field,
            "valueMustBeNonEmptyString",
            format!("`{field}` 必须是非空字符串"),
        )),
        Some(_) => Err(param_fault(
            field,
            "valueMustBeString",
            format!("`{field}` 必须是字符串"),
        )),
        None => Err(param_fault(
            field,
            "missingField",
            format!("`{field}` 必填"),
        )),
    }
}

/// 取可选字符串（`null` 按未提供处理；非字符串 ⇒ 参数错误）。
fn opt_string(args: &Map<String, Value>, field: &str) -> Result<Option<String>, Fault> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(param_fault(
            field,
            "valueMustBeString",
            format!("`{field}` 必须是字符串"),
        )),
    }
}

/// 取可选非负整数（`ToolCall` 的 `integer` 接受负数 ⇒ 这里再拦一道）。
fn opt_non_negative_u64(args: &Map<String, Value>, field: &str) -> Result<Option<u64>, Fault> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_u64() {
            Some(number) => Ok(Some(number)),
            None => Err(param_fault(
                field,
                "valueMustBeNonNegativeInteger",
                format!("`{field}` 必须是非负整数"),
            )),
        },
    }
}

/// 取可选有限数字。
fn opt_finite_f64(args: &Map<String, Value>, field: &str) -> Result<Option<f64>, Fault> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_f64() {
            Some(number) if number.is_finite() => Ok(Some(number)),
            _ => Err(param_fault(
                field,
                "valueMustBeFiniteNumber",
                format!("`{field}` 必须是有限数字"),
            )),
        },
    }
}

/// 解析 `svs_job` 实参（含跨键规则：`want` 与摆放实参的搭配）。
pub fn parse_svs_job_args(call: &ToolCall) -> Result<SvsJobArgs, Fault> {
    let args = &call.arguments;
    let job_id = req_string(args, "job_id")?;
    if job_id.len() > 128
        || !job_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(param_fault(
            "job_id",
            "jobIdInvalid",
            "`job_id` 只接受 1..=128 个字母 / 数字 / `_` / `-`（服务端生成的 \
             16 位十六进制在此集合内；收窄是为防止它进 URL 路径与暂存文件名时越界）"
                .to_owned(),
        ));
    }
    let want = match args.get("want") {
        None | Some(Value::Null) => SvsWant::Status,
        Some(Value::String(text)) => match text.as_str() {
            "status" => SvsWant::Status,
            "audio" => SvsWant::Audio,
            "receipt" => SvsWant::Receipt,
            _ => {
                return Err(param_fault(
                    "want",
                    "wantInvalid",
                    "`want` 只认 status / audio / receipt".to_owned(),
                ));
            }
        },
        Some(_) => {
            return Err(param_fault(
                "want",
                "valueMustBeString",
                "`want` 必须是字符串".to_owned(),
            ));
        }
    };
    let part = opt_string(args, "part")?.filter(|text| !text.is_empty());
    if want != SvsWant::Audio && part.is_some() {
        return Err(param_fault(
            "part",
            "audioOnlyParameter",
            "`part` 只在 want=audio 时有效".to_owned(),
        ));
    }
    let take = opt_non_negative_u64(args, "take")?;
    if want != SvsWant::Audio && take.is_some() {
        return Err(param_fault(
            "take",
            "audioOnlyParameter",
            "`take` 只在 want=audio 时有效".to_owned(),
        ));
    }
    if want == SvsWant::Audio {
        if part.is_none() {
            return Err(param_fault(
                "part",
                "missingField",
                "want=audio 时 `part` 必填（服务端允许多遍歧义回落，但本工具⛔ \
                 不替调用方猜是哪一遍）"
                    .to_owned(),
            ));
        }
        if take.is_none() {
            return Err(param_fault(
                "take",
                "missingField",
                "want=audio 时 `take` 必填".to_owned(),
            ));
        }
    }
    let track_id = match opt_string(args, "trackId")? {
        None => None,
        Some(text) => Some(EntityId::from_str(&text).map_err(|error| {
            param_fault(
                "trackId",
                "valueMustBeUlid",
                format!("`trackId` 必须是 26 字符 ULID 字符串: {error}"),
            )
        })?),
    };
    let start_tick = opt_non_negative_u64(args, "startTick")?;
    let license = opt_string(args, "license")?.filter(|text| !text.is_empty());
    let gain_db = opt_finite_f64(args, "gainDb")?;
    if let Some(gain) = gain_db
        && !(yeban_model::project::CLIP_GAIN_MIN_DB as f64
            ..=yeban_model::project::CLIP_GAIN_MAX_DB as f64)
            .contains(&gain)
    {
        return Err(param_fault(
            "gainDb",
            "gainOutOfRange",
            format!(
                "`gainDb` 超出合法范围 {}..={} dB，实际收到 {gain}",
                yeban_model::project::CLIP_GAIN_MIN_DB,
                yeban_model::project::CLIP_GAIN_MAX_DB
            ),
        ));
    }
    if track_id.is_none() {
        for (field, present) in [
            ("startTick", start_tick.is_some()),
            ("license", license.is_some()),
            ("gainDb", gain_db.is_some()),
        ] {
            if present {
                return Err(param_fault(
                    field,
                    "placementWithoutTrack",
                    format!("给了 `{field}` 却没有给 `trackId` —— 没有目标音轨就无处摆放"),
                ));
            }
        }
    }
    if track_id.is_some() && license.is_none() {
        return Err(param_fault(
            "license",
            "licenseRequired",
            "落轨时 `license` 必填（资产许可标识，须在 \
             assets/samples/manifest.json 白名单内；本工具不发明默认值）"
                .to_owned(),
        ));
    }
    Ok(SvsJobArgs {
        job_id,
        want,
        part,
        take,
        track_id,
        start_tick,
        license,
        gain_db,
        service_url: opt_string(args, "service_url")?,
    })
}

/// 校验 `synthesize_singing` 的 `parts`（深层形状；`ToolCall` 只验了 `array`）。
pub fn validate_parts(parts: &Value) -> Result<(usize, usize), Fault> {
    let items = parts
        .as_array()
        .ok_or_else(|| param_fault("parts", "valueMustBeArray", "`parts` 必须是数组".to_owned()))?;
    if items.is_empty() {
        return Err(param_fault(
            "parts",
            "partsEmpty",
            "`parts` 至少要有一项".to_owned(),
        ));
    }
    let mut takes_total = 0usize;
    for (index, item) in items.iter().enumerate() {
        takes_total += validate_part(item, index)?;
    }
    Ok((items.len(), takes_total))
}

/// 校验一个 part 对象，返回它的遍数（`takes` 缺省 1）。
fn validate_part(item: &Value, index: usize) -> Result<usize, Fault> {
    let part = item.as_object().ok_or_else(|| {
        param_fault(
            "parts",
            "partMustBeObject",
            format!("`parts[{index}]` 必须是对象"),
        )
    })?;
    for key in part.keys() {
        if !matches!(
            key.as_str(),
            "label" | "score" | "voice_id" | "model" | "variant" | "takes" | "seeds" | "options"
        ) {
            return Err(param_fault(
                "parts",
                "unknownPartField",
                format!("`parts[{index}]` 有未知键 `{key}`（⛔ 不静默丢弃）"),
            ));
        }
    }
    let label = part
        .get("label")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| {
            param_fault(
                "parts",
                "partLabelRequired",
                format!("`parts[{index}].label` 必须是非空字符串"),
            )
        })?;
    let _ = label;
    part.get("voice_id")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| {
            param_fault(
                "parts",
                "partVoiceRequired",
                format!("`parts[{index}].voice_id` 必须是非空字符串"),
            )
        })?;
    if let Some(model) = part.get("model")
        && !matches!(model, Value::String(text) if !text.is_empty())
    {
        return Err(param_fault(
            "parts",
            "partModelInvalid",
            format!("`parts[{index}].model` 必须是非空字符串"),
        ));
    }
    if let Some(variant) = part.get("variant")
        && !matches!(variant, Value::Null | Value::String(_))
    {
        return Err(param_fault(
            "parts",
            "partVariantInvalid",
            format!("`parts[{index}].variant` 必须是字符串或 null"),
        ));
    }
    let takes = match part.get("takes") {
        None | Some(Value::Null) => 1usize,
        Some(value) => {
            let number = value.as_u64().ok_or_else(|| {
                param_fault(
                    "parts",
                    "partTakesInvalid",
                    format!("`parts[{index}].takes` 必须是 1..=8 的整数"),
                )
            })?;
            if !(1..=8).contains(&number) {
                return Err(param_fault(
                    "parts",
                    "partTakesInvalid",
                    format!("`parts[{index}].takes` 必须是 1..=8 的整数，实际 {number}"),
                ));
            }
            usize::try_from(number).unwrap_or(8)
        }
    };
    if let Some(seeds) = part.get("seeds") {
        let seeds = seeds.as_array().ok_or_else(|| {
            param_fault(
                "parts",
                "partSeedsInvalid",
                format!("`parts[{index}].seeds` 必须是整数数组"),
            )
        })?;
        for seed in seeds {
            if seed.as_i64().is_none() && seed.as_u64().is_none() {
                return Err(param_fault(
                    "parts",
                    "partSeedsInvalid",
                    format!("`parts[{index}].seeds` 里有非整数"),
                ));
            }
        }
    }
    if let Some(options) = part.get("options")
        && !options.is_object()
    {
        return Err(param_fault(
            "parts",
            "partOptionsInvalid",
            format!("`parts[{index}].options` 必须是对象"),
        ));
    }
    let score = part.get("score").ok_or_else(|| {
        param_fault(
            "parts",
            "partScoreRequired",
            format!("`parts[{index}].score` 必填"),
        )
    })?;
    validate_score(score, index)?;
    Ok(takes)
}

/// 校验一个 score 对象（`{bpm, language?, notes}`）。
fn validate_score(score: &Value, part_index: usize) -> Result<(), Fault> {
    let score = score.as_object().ok_or_else(|| {
        param_fault(
            "parts",
            "scoreMustBeObject",
            format!("`parts[{part_index}].score` 必须是对象"),
        )
    })?;
    for key in score.keys() {
        if !matches!(key.as_str(), "bpm" | "language" | "notes") {
            return Err(param_fault(
                "parts",
                "unknownScoreField",
                format!("`parts[{part_index}].score` 有未知键 `{key}`"),
            ));
        }
    }
    let bpm = score.get("bpm").and_then(Value::as_f64).ok_or_else(|| {
        param_fault(
            "parts",
            "scoreBpmRequired",
            format!("`parts[{part_index}].score.bpm` 必须是数字"),
        )
    })?;
    if !bpm.is_finite() || bpm <= 0.0 {
        return Err(param_fault(
            "parts",
            "scoreBpmInvalid",
            format!("`parts[{part_index}].score.bpm` 必须 > 0，实际 {bpm}"),
        ));
    }
    if let Some(language) = score.get("language")
        && !language.is_string()
    {
        return Err(param_fault(
            "parts",
            "scoreLanguageInvalid",
            format!("`parts[{part_index}].score.language` 必须是字符串"),
        ));
    }
    let notes = score
        .get("notes")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            param_fault(
                "parts",
                "scoreNotesRequired",
                format!("`parts[{part_index}].score.notes` 必须是数组"),
            )
        })?;
    for (note_index, note) in notes.iter().enumerate() {
        validate_note(note, part_index, note_index)?;
    }
    Ok(())
}

/// 校验一个音符（`{lyric, midi, start_s, dur_s, tie?, phoneme?}`）。
fn validate_note(note: &Value, part_index: usize, note_index: usize) -> Result<(), Fault> {
    let note = note.as_object().ok_or_else(|| {
        param_fault(
            "parts",
            "noteMustBeObject",
            format!("`parts[{part_index}].score.notes[{note_index}]` 必须是对象"),
        )
    })?;
    for key in note.keys() {
        if !matches!(
            key.as_str(),
            "lyric" | "midi" | "start_s" | "dur_s" | "tie" | "phoneme"
        ) {
            return Err(param_fault(
                "parts",
                "unknownNoteField",
                format!("`parts[{part_index}].score.notes[{note_index}]` 有未知键 `{key}`"),
            ));
        }
    }
    if !matches!(note.get("lyric"), Some(Value::String(_))) {
        return Err(param_fault(
            "parts",
            "noteLyricRequired",
            format!(
                "`parts[{part_index}].score.notes[{note_index}].lyric` 必须是字符串（'' 或 '<SP>' = 休止）"
            ),
        ));
    }
    let midi = note.get("midi").ok_or_else(|| {
        param_fault(
            "parts",
            "noteMidiRequired",
            format!("`parts[{part_index}].score.notes[{note_index}].midi` 必填"),
        )
    })?;
    if midi.as_i64().is_none() && midi.as_u64().is_none() {
        return Err(param_fault(
            "parts",
            "noteMidiInvalid",
            format!(
                "`parts[{part_index}].score.notes[{note_index}].midi` 必须是整数（<=0 = 休止）"
            ),
        ));
    }
    let start_s = note.get("start_s").and_then(Value::as_f64).ok_or_else(|| {
        param_fault(
            "parts",
            "noteStartRequired",
            format!("`parts[{part_index}].score.notes[{note_index}].start_s` 必须是数字"),
        )
    })?;
    if !start_s.is_finite() || start_s < 0.0 {
        return Err(param_fault(
            "parts",
            "noteStartInvalid",
            format!("`parts[{part_index}].score.notes[{note_index}].start_s` 必须 >= 0"),
        ));
    }
    let dur_s = note.get("dur_s").and_then(Value::as_f64).ok_or_else(|| {
        param_fault(
            "parts",
            "noteDurRequired",
            format!("`parts[{part_index}].score.notes[{note_index}].dur_s` 必须是数字"),
        )
    })?;
    if !dur_s.is_finite() || dur_s <= 0.0 {
        return Err(param_fault(
            "parts",
            "noteDurInvalid",
            format!("`parts[{part_index}].score.notes[{note_index}].dur_s` 必须 > 0"),
        ));
    }
    if let Some(tie) = note.get("tie")
        && !tie.is_boolean()
    {
        return Err(param_fault(
            "parts",
            "noteTieInvalid",
            format!("`parts[{part_index}].score.notes[{note_index}].tie` 必须是布尔值"),
        ));
    }
    if let Some(phoneme) = note.get("phoneme")
        && !matches!(phoneme, Value::Null | Value::String(_))
    {
        return Err(param_fault(
            "parts",
            "notePhonemeInvalid",
            format!("`parts[{part_index}].score.notes[{note_index}].phoneme` 必须是字符串或 null"),
        ));
    }
    Ok(())
}

/// 放置语义的计算结果。
#[derive(Clone, Debug, PartialEq)]
pub struct PlacementOutcome {
    /// 片段起点 tick（已按模型语义算好，可直接交给 `import_audio` 的 `startTick`）。
    pub start_tick: u64,
    /// 锚点：`"score"`（乐谱时钟）或 `"measured"`（实测首音节）。
    pub anchor: &'static str,
    /// 首音节实际落点 tick（仅 `measured` 锚点有值；`score` 锚点为 `None`）。
    pub first_syllable_lands_at_tick: Option<u64>,
    /// 放置说明（进响应的 `placementNotes`）。
    pub notes: Vec<String>,
    /// 超阈值偏差条目（进响应的 `deviationWarnings`；休止 SP 已排除）。
    pub deviation_warnings: Vec<Value>,
}

/// 休止判定：回执对齐条目的 `lyric` 为 `""` 或 `"<SP>"` ⇒ 无真实歌唱起点。
fn is_rest_entry(entry: &Value) -> bool {
    matches!(
        entry.get("lyric").and_then(Value::as_str),
        Some("") | Some("<SP>") | None
    )
}

/// 秒 ⇒ tick（`round(seconds * bpm * PPQ / 60)`；非法输入 ⇒ `None`）。
fn seconds_to_ticks(seconds: f64, bpm: f64) -> Option<u64> {
    if !seconds.is_finite() || seconds < 0.0 || !bpm.is_finite() || bpm <= 0.0 {
        return None;
    }
    let ticks = (seconds * bpm * PPQ as f64 / 60.0).round();
    if !ticks.is_finite() || ticks < 0.0 || ticks > u64::MAX as f64 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(ticks as u64)
}

/// 由回执对齐数组算放置起点。
pub fn plan_placement(
    model: &str,
    start_tick: u64,
    bpm: f64,
    alignment: &[Value],
) -> PlacementOutcome {
    let mut notes = Vec::new();
    let mut deviation_warnings = Vec::new();
    let mut sp_skipped = 0usize;
    let mut alignment_error: Option<String> = None;
    for entry in alignment {
        if let Some(error) = entry.get("error").and_then(Value::as_str) {
            alignment_error = Some(error.to_owned());
            continue;
        }
        if is_rest_entry(entry) {
            sp_skipped += 1;
            continue;
        }
        if let Some(deviation) = entry.get("deviation_ms").and_then(Value::as_f64)
            && deviation.is_finite()
            && deviation.abs() > DEVIATION_WARN_MS
        {
            deviation_warnings.push(serde_json::json!({
                "lyric": entry.get("lyric").cloned().unwrap_or(Value::Null),
                "scoreOnsetS": entry.get("score_onset_s").cloned().unwrap_or(Value::Null),
                "measuredOnsetS": entry.get("measured_onset_s").cloned().unwrap_or(Value::Null),
                "deviationMs": deviation,
            }));
        }
    }
    if sp_skipped > 0 {
        notes.push(format!(
            "对齐数组里 {sp_skipped} 条休止（SP）无真实歌唱起点，放置与偏差警告里已忽略"
        ));
    }
    if model == "vocalrender" {
        let first_measured = alignment.iter().find_map(|entry| {
            if entry.get("error").is_some() || is_rest_entry(entry) {
                return None;
            }
            entry.get("measured_onset_s").and_then(Value::as_f64)
        });
        match first_measured.and_then(|seconds| seconds_to_ticks(seconds, bpm)) {
            Some(shift) => {
                let clamped = shift > start_tick;
                let placed_start = start_tick.saturating_sub(shift);
                let lands = if clamped { shift } else { start_tick };
                notes.push(
                    "VocalRender 按实测首音节贴轨：首音节落在 startTick，\
                     其余音节按实测相对位置落位"
                        .to_owned(),
                );
                if clamped {
                    notes.push(format!(
                        "首音节实测起点超出 startTick，片段起点钳制到 0，\
                         首音节实际落在第 {lands} tick（比请求的 startTick 晚 {} tick）",
                        lands - start_tick
                    ));
                }
                return PlacementOutcome {
                    start_tick: placed_start,
                    anchor: "measured",
                    first_syllable_lands_at_tick: Some(lands),
                    notes,
                    deviation_warnings,
                };
            }
            None => {
                if let Some(error) = &alignment_error {
                    notes.push(format!("对齐失败（服务端：{error}），无可用实测起点"));
                } else {
                    notes.push("无可用实测起点（首个非休止音节没有 measured_onset_s）".to_owned());
                }
                notes.push("回落到乐谱时钟贴轨（与 SoulX 同口径）".to_owned());
            }
        }
    } else {
        notes.push(
            "SoulX 按乐谱时钟贴轨：回执实测起点只作校验，偏差超过 100 ms 的条目见 deviationWarnings，⛔ 不自动移位"
                .to_owned(),
        );
    }
    PlacementOutcome {
        start_tick,
        anchor: "score",
        first_syllable_lands_at_tick: None,
        notes,
        deviation_warnings,
    }
}

/// 任务失败的响亮错误（服务端 `error` 原文照带；门耗尽同属这一条）。
fn job_failed_fault(job_id: &str, error: &Value) -> Fault {
    let text = error.as_str().unwrap_or("任务失败（服务端未给原因）");
    fault_json!(io_error, format!("SVS 任务 {job_id} 已失败：{text}"), "reason": "svsJobFailed",
            "job_id": job_id,
            "error": error,)
}

/// 状态摘要（snake_case ⇒ camelCase；缺键 ⇒ `serviceBadJson`，⛔ 不编缺省）。
fn status_summary(status: &Value, expected_job_id: &str) -> Result<Value, Fault> {
    let bad = || {
        fault_json!(io_error, "服务端任务状态缺字段（job_id / status / parts_total / takes_total / parts_completed / takes_completed）"
                .to_owned(), "reason": "serviceBadJson")
    };
    let job_id = status
        .get("job_id")
        .and_then(Value::as_str)
        .ok_or_else(bad)?;
    // ISS-MXU2CC1A-AE45C6: validate server-returned job_id charset and match requested job_id.
    if job_id.is_empty()
        || job_id.len() > 128
        || !job_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(fault_json!(
            io_error,
            format!("服务端返回了非法 job_id: {job_id}"),
            "reason": "serviceJobIdInvalid",
            "received": job_id,
        ));
    }
    if job_id != expected_job_id {
        return Err(fault_json!(
            io_error,
            format!("服务端返回的 job_id ({job_id}) 与请求 ({expected_job_id}) 不一致"),
            "reason": "serviceJobIdMismatch",
            "requestedJobId": expected_job_id,
            "receivedJobId": job_id,
        ));
    }
    let state = status
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(bad)?;
    let parts_total = status
        .get("parts_total")
        .and_then(Value::as_u64)
        .ok_or_else(bad)?;
    let takes_total = status
        .get("takes_total")
        .and_then(Value::as_u64)
        .ok_or_else(bad)?;
    let parts_completed = status
        .get("parts_completed")
        .and_then(Value::as_u64)
        .ok_or_else(bad)?;
    let takes_completed = status
        .get("takes_completed")
        .and_then(Value::as_u64)
        .ok_or_else(bad)?;
    Ok(serde_json::json!({
        "jobId": job_id,
        "status": state,
        "partsTotal": parts_total,
        "takesTotal": takes_total,
        "partsCompleted": parts_completed,
        "takesCompleted": takes_completed,
        "error": status.get("error").cloned().unwrap_or(Value::Null),
    }))
}

/// 从状态全文里读任务状态字符串（缺失 ⇒ `serviceBadJson`）。
fn status_state(status: &Value) -> Result<&str, Fault> {
    status.get("status").and_then(Value::as_str).ok_or_else(|| {
        fault_json!(io_error, "服务端任务状态缺 `status` 字段".to_owned(), "reason": "serviceBadJson")
    })
}

/// 配置级告警（非环回 http 明文传输）原样进工具回执，⛔ 不静默吞掉。
fn service_warnings(config: &SvsConfig) -> Value {
    Value::Array(config.warnings.clone())
}

/// `synthesize_singing` 的 plan：提交（`dryRun` 只校验不提交）。
pub fn plan_synthesize(_domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let parts = call.arguments.get("parts").cloned().unwrap_or(Value::Null);
    let (parts_total, takes_total) = validate_parts(&parts)?;
    let service_url = call.arguments.get("service_url").and_then(Value::as_str);
    let config = resolve_config(service_url)?;
    if call.is_dry_run() {
        return Ok(Plan::SvsSubmit {
            data: serde_json::json!({
                "wouldSubmit": true,
                "serviceUrl": config.base_url,
                "serviceWarnings": service_warnings(&config),
                "partsTotal": parts_total,
                "takesTotal": takes_total,
                "note": "dryRun：只校验参数，未向服务提交",
            }),
        });
    }
    let client = SvsClient::new(&config)?;
    let submitted = client.synthesize(&parts)?;
    let bad = || fault_json!(io_error, "服务端提交回执缺字段（job_id / status / parts_total / takes_total）".to_owned(), "reason": "serviceBadJson");
    let job_id = submitted
        .get("job_id")
        .and_then(Value::as_str)
        .ok_or_else(bad)?;
    let state = submitted
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(bad)?;
    let server_parts = submitted
        .get("parts_total")
        .and_then(Value::as_u64)
        .ok_or_else(bad)?;
    let server_takes = submitted
        .get("takes_total")
        .and_then(Value::as_u64)
        .ok_or_else(bad)?;
    Ok(Plan::SvsSubmit {
        data: serde_json::json!({
            "jobId": job_id,
            "status": state,
            "partsTotal": server_parts,
            "takesTotal": server_takes,
            "serviceUrl": client.base_url(),
            "serviceWarnings": service_warnings(&config),
            "note": "提交成功只是任务已入队；用 svs_job 轮询完成情况",
        }),
    })
}

/// `svs_job` 的 plan：按 `want` 分流（状态 / 回执 / 音频）。
pub fn plan_svs_job(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let args = parse_svs_job_args(call)?;
    // ISS-MXT7NLPU-DB5B40: validate target track upfront before any network I/O
    // or temp file write (including on dryRun).
    if args.want == SvsWant::Audio
        && let Some(track_id) = args.track_id
    {
        let project = super::require_active(domain)?;
        let track = project
            .track(&track_id)
            .map_err(|error| super::error::from_model("track lookup", &error))?;
        super::notes::reject_non_content_placement_target(project, track_id, track)?;
    }
    let config = resolve_config(args.service_url.as_deref())?;
    // ISS-MXSLAGJ0-2B1129: never perform network I/O on dryRun.
    if call.is_dry_run() {
        return Ok(Plan::SvsJob {
            data: serde_json::json!({
                "jobId": args.job_id,
                "want": match args.want {
                    SvsWant::Status => "status",
                    SvsWant::Receipt => "receipt",
                    SvsWant::Audio => "audio",
                },
                "serviceUrl": config.base_url,
                "serviceWarnings": service_warnings(&config),
                "dryRun": true,
            }),
        });
    }
    let client = SvsClient::new(&config)?;
    let mut plan = match args.want {
        SvsWant::Status => {
            let status = client.job_status(&args.job_id)?;
            Plan::SvsJob {
                data: status_summary(&status, &args.job_id)?,
            }
        }
        SvsWant::Receipt => {
            let receipt = client.job_receipt(&args.job_id)?;
            let job_id = receipt
                .get("job_id")
                .and_then(Value::as_str)
                .unwrap_or(&args.job_id);
            Plan::SvsJob {
                data: serde_json::json!({
                    "jobId": job_id,
                    "receipt": receipt,
                }),
            }
        }
        SvsWant::Audio => plan_svs_audio(domain, call, &args, &client)?,
    };
    if !config.warnings.is_empty() {
        let warnings = service_warnings(&config);
        match &mut plan {
            Plan::SvsJob { data } | Plan::SvsSubmit { data } => {
                data["serviceWarnings"] = warnings;
            }
            Plan::SvsAudio { report, .. } => {
                report["serviceWarnings"] = warnings;
            }
            _ => {}
        }
    }
    Ok(plan)
}

/// `svs_job` `want=audio` 的 plan（取音频；`trackId` 给定时落轨）。
fn plan_svs_audio(
    domain: &Domain,
    call: &ToolCall,
    args: &SvsJobArgs,
    client: &SvsClient,
) -> Result<Plan, Fault> {
    let part = args.part.clone().unwrap_or_default();
    let take = args.take.unwrap_or(0);
    if let Some(track_id) = args.track_id {
        let project = super::require_active(domain)?;
        let track = project
            .track(&track_id)
            .map_err(|error| super::error::from_model("track lookup", &error))?;
        super::notes::reject_non_content_placement_target(project, track_id, track)?;
    }
    let status = client.job_status(&args.job_id)?;
    let state = status_state(&status)?;
    if state == "failed" {
        return Err(job_failed_fault(
            &args.job_id,
            status.get("error").unwrap_or(&Value::Null),
        ));
    }
    if state != "completed" {
        return Err(fault_json!(io_error, format!(
                "任务 {} 尚未完成（当前 {state}），音频未生成；先用 want=status 轮询",
                args.job_id
            ), "reason": "jobNotCompleted",
                "job_id": args.job_id,
                "status": state,));
    }
    let receipt = client.job_receipt(&args.job_id)?;
    let (model, take_entry) = receipt_take(&receipt, &args.job_id, &part, take)?;
    let alignment: Vec<Value> = take_entry
        .get("alignment")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| {
            fault_json!(io_error, format!(
                    "任务 {} 的回执里 part={part} take={take} 没有 alignment 数组",
                    args.job_id
                ), "reason": "serviceBadJson")
        })?;
    let duration_s = take_entry.get("duration_s").cloned().unwrap_or(Value::Null);
    let cache_path = wav_cache_path(&args.job_id, &part, take);
    let cache_display = cache_path.display().to_string();
    if call.is_dry_run() {
        if args.track_id.is_some() {
            let project = super::require_active(domain)?;
            let outcome = plan_placement(
                &model,
                args.start_tick.unwrap_or(0),
                project.bpm,
                &alignment,
            );
            return Ok(Plan::SvsAudio {
                import: None,
                report: placement_report(args, &model, &outcome, &cache_display, duration_s, true),
            });
        }
        return Ok(Plan::SvsAudio {
            import: None,
            report: serde_json::json!({
                "wouldFetch": true,
                "jobId": args.job_id,
                "part": part,
                "take": take,
                "model": model,
                "wavPath": cache_display,
                "durationS": duration_s,
                "placed": false,
                "note": "dryRun：未取 wav、未写暂存文件；真调用会把 wav 写到 wavPath（未给 trackId，不落轨）",
            }),
        });
    }
    let wav = client.job_audio(&args.job_id, &part, take)?;
    let wav_bytes = wav.len();
    if let Some(track_id) = args.track_id {
        let project = super::require_active(domain)?;
        let outcome = plan_placement(
            &model,
            args.start_tick.unwrap_or(0),
            project.bpm,
            &alignment,
        );
        let mut import_args = Map::new();
        import_args.insert(
            "name".to_owned(),
            Value::from(format!("svs {part} take {take}")),
        );
        import_args.insert("path".to_owned(), Value::from(cache_display.clone()));
        import_args.insert(
            "license".to_owned(),
            Value::from(args.license.clone().unwrap_or_default()),
        );
        if let Some(gain_db) = args.gain_db {
            import_args.insert("gainDb".to_owned(), Value::from(gain_db));
        }
        import_args.insert(
            "trackId".to_owned(),
            Value::from(track_id.to_canonical_string()),
        );
        import_args.insert("startTick".to_owned(), Value::from(outcome.start_tick));
        import_args.insert(
            "clipId".to_owned(),
            Value::from(
                deterministic_id(&format!("svs:{}:{part}:{take}", args.job_id))
                    .to_canonical_string(),
            ),
        );
        write_svs_temp_file(&cache_path, &wav)?;
        let import = import_audio::plan(project, domain, &import_args, domain.locale())?;
        let mut report =
            placement_report(args, &model, &outcome, &cache_display, duration_s, false);
        if let Some(object) = report.as_object_mut() {
            object.insert("wavBytes".to_owned(), Value::from(wav_bytes));
        }
        return Ok(Plan::SvsAudio {
            import: Some(Box::new(import)),
            report,
        });
    }
    write_svs_temp_file(&cache_path, &wav)?;
    Ok(Plan::SvsAudio {
        import: None,
        report: serde_json::json!({
            "jobId": args.job_id,
            "part": part,
            "take": take,
            "model": model,
            "wavPath": cache_display,
            "wavBytes": wav_bytes,
            "durationS": duration_s,
            "placed": false,
            "note": "未给 trackId，未落轨；wav 已写本地暂存路径（稳定路径，重复取同一遍覆盖同一文件）",
        }),
    })
}

/// 摆放报告（`SvsAudio` 的 report；落轨时再与 `import_audio` 的响应合并）。
fn placement_report(
    args: &SvsJobArgs,
    model: &str,
    outcome: &PlacementOutcome,
    wav_path: &str,
    duration_s: Value,
    dry_run: bool,
) -> Value {
    let mut report = serde_json::json!({
        "jobId": args.job_id,
        "part": args.part.clone().unwrap_or_default(),
        "take": args.take.unwrap_or(0),
        "model": model,
        "placementModel": outcome.anchor,
        "placementStartTick": outcome.start_tick,
        "placementNotes": outcome.notes,
        "deviationWarnings": outcome.deviation_warnings,
        "wavPath": wav_path,
        "durationS": duration_s,
        "placed": true,
    });
    if let Some(lands) = outcome.first_syllable_lands_at_tick {
        report["firstSyllableLandsAtTick"] = Value::from(lands);
    }
    if dry_run {
        report["wouldPlace"] = Value::from(true);
        report["note"] = Value::from("dryRun：只算摆放预览，未取 wav、未写暂存、未改工程");
    }
    report
}

/// 回执里定位某 part 某遍（缺失 ⇒ `ENTITY_NOT_FOUND`，附可用 part 清单）。
fn receipt_take<'a>(
    receipt: &'a Value,
    job_id: &str,
    part: &str,
    take: u64,
) -> Result<(String, &'a Value), Fault> {
    let parts = receipt
        .get("parts")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            fault_json!(io_error, format!("任务 {job_id} 的回执没有 parts 对象"), "reason": "serviceBadJson")
        })?;
    let entry = parts.get(part).ok_or_else(|| {
        fault_json!(entity_not_found, format!("任务 {job_id} 的回执里没有 part {part}"), "reason": "svsPartNotInReceipt",
                "job_id": job_id,
                "part": part,
                "availableParts": parts.keys().cloned().collect::<Vec<_>>(),)
    })?;
    let model = entry
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("soulx")
        .to_owned();
    let takes = entry
        .get("takes")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            fault_json!(io_error, format!("任务 {job_id} 的回执里 part={part} 没有 takes 数组",), "reason": "serviceBadJson")
        })?;
    let found = takes
        .iter()
        .find(|entry| entry.get("take").and_then(Value::as_u64) == Some(take));
    match found {
        Some(entry) => Ok((model, entry)),
        None => Err(
            fault_json!(entity_not_found, format!("任务 {job_id} 的回执里 part={part} 没有 take={take}"), "reason": "svsTakeNotInReceipt",
                "job_id": job_id,
                "part": part,
                "take": take,),
        ),
    }
}

/// `SvsAudio` 的 apply：有导入计划 ⇒ 走 `import_audio::apply` 再合并报告；
pub fn apply_svs_audio(
    domain: &mut Domain,
    import: Option<Box<import_audio::AudioImport>>,
    report: Value,
) -> Result<ToolResponse, Fault> {
    match import {
        None => Ok(ToolResponse::success(report)),
        Some(import) => {
            let response = import_audio::apply(domain, &import)?;
            match response {
                ToolResponse::Success { data } => {
                    let mut data = data;
                    if let (Some(map), Value::Object(extra)) = (data.as_object_mut(), report) {
                        map.extend(extra);
                    }
                    Ok(ToolResponse::success(data))
                }
                failure => Ok(failure),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_loopback_http_is_rejected_by_default() {
        let err = resolve_config_with_env(
            None,
            Some("http://svs.example.com:8000"),
            Some("secret"),
            false,
        )
        .expect_err("非环回明文 http 必须默认拒绝");
        let dbg = format!("{err:?}");
        assert!(
            dbg.contains("insecureHttpService"),
            "期望包含 insecureHttpService，实际：{dbg}"
        );
    }

    #[test]
    fn non_loopback_http_requires_explicit_opt_in_and_still_warns() {
        let cfg = resolve_config_with_env(
            None,
            Some("http://svs.example.com:8000"),
            Some("secret"),
            true,
        )
        .expect("显式豁免后允许非环回 http");
        assert_eq!(cfg.warnings.len(), 1);
        assert_eq!(
            cfg.warnings[0].get("reason").and_then(Value::as_str),
            Some("insecureHttpService")
        );
    }

    #[test]
    fn loopback_http_and_remote_https_are_allowed_without_warning() {
        let local =
            resolve_config_with_env(None, Some("http://127.0.0.1:8000"), Some("secret"), false)
                .expect("环回 http 允许");
        assert!(local.warnings.is_empty());

        let remote =
            resolve_config_with_env(None, Some("https://svs.example.com"), Some("secret"), false)
                .expect("远端 https 允许");
        assert!(remote.warnings.is_empty());
    }
}
