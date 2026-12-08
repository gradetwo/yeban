//! 分发管线：解析 → 鉴权 → scope 检查 → 工具分发 → `dryRun` 短路 → 幂等去重 [MCP-TOOL-001..010]。
//!
//! ## 管线（顺序本身是判据）
//!
//! ```text
//! 1. method 解析            tools/list | tools/call | initialize | ping | notifications/initialized（空操作接受）| 其它 notifications/*（通知时忽略）| 其它(-32601)
//! 2. token 鉴权             缺 token / 错 token / 形状非法 → 401 (硬拒, 不回退放开)
//! 3. 工具解析               name 不在契约枚举 → -32004
//! 4. scope 检查 + 生产硬禁   ui:inject 在生产模式 → 403 (且**不依赖** token 是否正确)
//! 5. dryRun 短路            走 domain::plan(&Domain) —— 只读, 不改状态、不记幂等
//! 6. 幂等去重               相同 idempotencyKey → 复用首次结果 (换当前 id 回显)
//! 7. 工具执行               domain::execute(&mut Domain) —— 真实现
//! ```
//!
//! 第 2 步在第 3 步之前是**刻意的**：未鉴权的调用方不该能通过错误码差异
//! （`-32004` vs `-32001`）探测出本机注册了哪些工具。
//!
//! ## 领域状态住在 [`Dispatcher`] 里
//!
//! [`Dispatcher`] 持有一个 [`crate::domain::Domain`]（活跃工程 + 提交图谱 + 提案记录）。
//! 形态 A 的内嵌使用方通过 [`Dispatcher::domain_mut`] 注入已经打开的工程
//! （[`crate::domain::Domain::open_in_memory`]），形态 B 的二进制走 `yeban_open_project`。
//!
//! ## 两种失败，两条出口
//!
//! `schemas/mcp-tools.schema.json` 的 `ToolResponse.error.code` 是一个**闭合**
//! enum（ADR-0001 D25 之后是联集 20 值），**领域失败**才走 `ToolResponse`。
//! **实现级**状况（如渲染器尚未接线）走 JSON-RPC 错误对象 `-32005`，
//! 绝不伪造一个契约里不存在的 `ToolResponse.error.code`
//! （见 [`crate::domain::error::Fault`] 与 `docs/ledger/mcp-core-notes.md` §2 M10）。
//!
//! ## 幂等去重
//!
//! 键是 `arguments.idempotencyKey`（空字符串按"未提供"处理 —— 契约没有给它
//! `minLength`，把一个空串当成"必须去重"会让所有老客户端莫名其妙命中同一条缓存）。
//! 缓存是 `BTreeMap`（红线 4 的确定性精神），因此缓存快照的顺序逐字节稳定。
//! 幂等缓存存的是**首次执行的完整结果**，因此"同 key 不重复施加"是结构性的：
//! 第 6 步在第 7 步之前，命中缓存就永远走不到 `domain::execute`。
//! 命中时返回的是 `ReplayedToolResponse` 信封（契约
//! `definitions.ReplayedToolResponse`，见 [`replay_value`]）：`replayed: true` +
//! 用当前 `id` 重新组装的那次响应。副作用、`commitCount`、`projectDigest`
//! 都停在首次的值上（缓存里就是首次的载荷，重放不改任何状态）。
//!
//! ## 有界 LRU（T-FIX-25 / #24.4）
//!
//! 缓存条目数与占用字节都有上限（[`MAX_IDEMPOTENCY_ENTRIES`] /
//! [`MAX_IDEMPOTENCY_BYTES`]）。超限时淘汰**最久未用**的条目（按 `seq` 判，命中即
//! touch），直到两条约束都满足。这是**既定口径**的保留策略：淘汰只在容量压力
//! 下发生，且回执/注释留痕，不算静默丢弃 —— 被淘汰的 key 下次会重新执行（幂等
//! 语义由调用方再次携带同一 key 保证）。主存储仍是 `BTreeMap`，快照字典序不变。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::dispatch_timing::{DispatchTiming, TimingPersistError, ToolTimingRow, args_summary};
use crate::domain::{self, Domain};
use crate::jsonrpc::{self, ErrorObject, Id, Request, Response};
use crate::security::{
    AuthContext, BearerToken, Channel, Denial, RunMode, ScopeSet, authenticate, authorize,
};
use crate::tools::{self, ToolCall};

/// MCP 方法名：列出工具。
pub const METHOD_TOOLS_LIST: &str = "tools/list";

/// MCP 方法名：调用工具。
pub const METHOD_TOOLS_CALL: &str = "tools/call";
/// MCP 握手方法名（`[ROAD-M4-002]`）。协议要求客户端的第一条请求就是它。
pub const METHOD_INITIALIZE: &str = "initialize";
/// MCP 探活方法名。协议要求收到 `ping` 的实现必须回响应（空 result），健康检查依赖它。
pub const METHOD_PING: &str = "ping";
/// MCP 握手完成通知（`initialize` 之后客户端必发）。按协议 2024-11-05 作空操作接受。
pub const METHOD_NOTIFICATIONS_INITIALIZED: &str = "notifications/initialized";

/// MCP 通知方法名前缀。按协议，通知不回响应；未知通知方法忽略，不产生错误状态。
pub const NOTIFICATIONS_PREFIX: &str = "notifications/";

/// 客户端未给 `params.protocolVersion` 时本仓声明的协议版本。
pub const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";

/// 本仓**实际支持**的 MCP 协议版本，按日期升序排列，最后一项是最高版本。
///
/// 只登记已经核过要求的版本；`2025-06-18` 等更新版本在未逐项验证前不得加入，
/// 避免 `initialize` 向客户端宣称支持一个本服务端并未实现的协议。
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[DEFAULT_PROTOCOL_VERSION];

/// 支持列表按日期升序排列，因此最后一项就是协商回退时使用的最高版本。
fn highest_supported_protocol_version() -> &'static str {
    SUPPORTED_PROTOCOL_VERSIONS
        .last()
        .copied()
        .unwrap_or(DEFAULT_PROTOCOL_VERSION)
}

/// `dryRun` 结果里标记"这是模拟"的字段名。
pub const DRY_RUN_FLAG: &str = "dryRun";

/// 幂等缓存最大条目数（T-FIX-25 / #24.4）：超过即淘汰最久未用条目。
pub const MAX_IDEMPOTENCY_ENTRIES: usize = 1024;

/// 幂等缓存最大占用字节（T-FIX-25 / #24.4）：超过即淘汰最久未用条目。
///
/// 字节数按 `key.len() + result 序列化长度 + error 序列化长度` 估算（保守口径）。
pub const MAX_IDEMPOTENCY_BYTES: u64 = 32 * 1024 * 1024;

/// 一次分发的产物。
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    /// HTTP 形态的状态码（stdio 形态忽略它）。集中在一处，避免两套口径。
    pub http_status: u16,
    /// JSON-RPC 响应；`None` 表示这是 notification（规范要求不回复）。
    pub response: Option<Response>,
}

impl Outcome {
    /// 只有状态码、没有响应（notification）。
    #[must_use]
    pub const fn silent(http_status: u16) -> Self {
        Self {
            http_status,
            response: None,
        }
    }

    /// 错误码（成功或 notification 时为 `None`）。
    #[must_use]
    pub fn error_code(&self) -> Option<i64> {
        self.response
            .as_ref()
            .and_then(Response::error_object)
            .map(|error| error.code)
    }
}

/// 幂等缓存里保存的东西：**不带 `id`** 的响应载荷。
///
/// 重放时必须用**当前**请求的 `id` 重新组装响应 —— 规范要求 `id` 回显，
/// 直接把首次的响应原样吐回去会回显一个陈旧的 `id`。
#[derive(Clone, Debug, PartialEq)]
pub struct CachedOutcome {
    /// HTTP 状态码。
    pub http_status: u16,
    /// 成功结果。
    pub result: Option<Value>,
    /// 失败对象。
    pub error: Option<ErrorObject>,
    /// LRU 序号（插入/命中时取 Dispatcher 的单调计数；越小越旧）。
    seq: u64,
    /// 该条目估算占用字节（key + result + error 的序列化长度）。
    bytes: u64,
}

impl CachedOutcome {
    fn from_response(http_status: u16, response: &Response, seq: u64, key_len: usize) -> Self {
        // 字节估算是保守口径：序列化长度 + key 长度。失败时（理论上不会发生）
        // 退回 0，不影响正确性，只影响 LRU 的容量判断精度。
        let result_bytes = response
            .result
            .as_ref()
            .and_then(|value| serde_json::to_string(value).ok())
            .map_or(0, |text| text.len() as u64);
        let error_bytes = response
            .error
            .as_ref()
            .and_then(|error| serde_json::to_string(error).ok())
            .map_or(0, |text| text.len() as u64);
        Self {
            http_status,
            result: response.result.clone(),
            error: response.error.clone(),
            seq,
            bytes: (key_len as u64)
                .saturating_add(result_bytes)
                .saturating_add(error_bytes),
        }
    }

    fn to_response(&self, id: Id) -> Response {
        Response {
            id,
            result: self.result.clone(),
            error: self.error.clone(),
        }
    }
}

/// 分发器：持有期望的 Bearer Token、授予的作用域、运行模式、**领域会话状态**
/// 与幂等缓存。
///
/// **刻意不实现 `Clone`**：领域会话（活跃工程 + 提交图谱 + 提案记录 + `.yeban.lock`
/// RAII 守卫）一旦被克隆就是两个会各自释放锁、各自累积幂等缓存的"会话"，
/// 那不是复制，那是分叉。需要一个干净的会话就 `Dispatcher::new`。
#[derive(Debug)]
pub struct Dispatcher {
    expected_token: BearerToken,
    granted: ScopeSet,
    mode: RunMode,
    idempotency: BTreeMap<String, CachedOutcome>,
    /// 幂等缓存单调序号（每次插入/命中 +1，作 LRU 时间轴）。
    idempotency_seq: u64,
    /// 幂等缓存当前估算占用字节（与条目数一起受上限约束）。
    idempotency_bytes: u64,
    /// 因容量上限被 LRU 淘汰的条目数（可观测，回执/诊断用）。
    idempotency_evicted: u64,
    handled: u64,
    replayed: u64,
    /// 逐工具分发计时总账（T-FIX-2006632：只记耗时，不改行为）。
    timing: DispatchTiming,
    /// 进入 [`Self::handle`] 的请求数（`handle_line` 的鉴权/解析失败不计入）。
    dispatch_calls: u64,
    /// 进入 [`Self::handle`] 的请求累计分发耗时。
    dispatch_total: Duration,
    /// 进入 [`Self::handle`] 的请求最大单次分发耗时。
    dispatch_max: Duration,
    domain: Domain,
}

impl Dispatcher {
    /// 构造（领域会话为空：没有活跃工程）。
    #[must_use]
    pub fn new(expected_token: BearerToken, granted: ScopeSet, mode: RunMode) -> Self {
        Self {
            expected_token,
            granted,
            mode,
            idempotency: BTreeMap::new(),
            idempotency_seq: 0,
            idempotency_bytes: 0,
            idempotency_evicted: 0,
            handled: 0,
            replayed: 0,
            timing: DispatchTiming::new(),
            dispatch_calls: 0,
            dispatch_total: Duration::ZERO,
            dispatch_max: Duration::ZERO,
            domain: Domain::new(),
        }
    }

    /// 领域会话状态（只读）。
    #[must_use]
    pub const fn domain(&self) -> &Domain {
        &self.domain
    }

    /// 领域会话状态（可变）：形态 A 的内嵌使用方用它注入已打开的工程 /
    /// 注入时钟（`Domain::open_in_memory`、`Domain::set_now_ms`）。
    pub const fn domain_mut(&mut self) -> &mut Domain {
        &mut self.domain
    }

    /// 期望的令牌。
    #[must_use]
    pub fn expected_token(&self) -> &BearerToken {
        &self.expected_token
    }

    /// 授予的作用域。
    #[must_use]
    pub fn granted(&self) -> &ScopeSet {
        &self.granted
    }

    /// 运行模式。
    #[must_use]
    pub const fn mode(&self) -> RunMode {
        self.mode
    }

    /// 已处理的请求数。
    #[must_use]
    pub const fn handled(&self) -> u64 {
        self.handled
    }

    /// 命中幂等缓存的次数。
    #[must_use]
    pub const fn replayed(&self) -> u64 {
        self.replayed
    }

    /// 逐工具分发计时总账（只读）。
    #[must_use]
    pub const fn timing(&self) -> &DispatchTiming {
        &self.timing
    }

    /// 全部台账行（按工具名字典序）。
    #[must_use]
    pub fn timing_snapshot(&self) -> Vec<ToolTimingRow> {
        self.timing.snapshot()
    }

    /// 进入 [`Self::handle`] 的请求数。
    #[must_use]
    pub const fn dispatch_calls(&self) -> u64 {
        self.dispatch_calls
    }

    /// 进入 [`Self::handle`] 的请求累计分发耗时。
    #[must_use]
    pub const fn dispatch_total(&self) -> Duration {
        self.dispatch_total
    }

    /// 进入 [`Self::handle`] 的请求最大单次分发耗时。
    #[must_use]
    pub const fn dispatch_max(&self) -> Duration {
        self.dispatch_max
    }

    /// 把计时统计随会话落盘到 `~/.yeban/dispatch-timing.json`。
    ///
    /// 无样本时不写盘，返回 `Ok(None)`；写盘成功返回 `Ok(Some(path))`。
    /// 落盘失败返回错误（调用方须响亮处理，不得静默丢弃统计）。
    ///
    /// # Errors
    ///
    /// 会话目录解析不到，或序列化/写盘失败。
    pub fn persist_timing_stats(&self) -> Result<Option<PathBuf>, TimingPersistError> {
        if self.timing.total_calls() == 0 {
            return Ok(None);
        }
        let Some(path) = crate::dispatch_timing::default_stats_path() else {
            return Err(TimingPersistError::Format(
                "无法解析会话目录，计时统计未落盘".to_owned(),
            ));
        };
        self.timing.save(&path)?;
        Ok(Some(path))
    }

    /// 幂等缓存里的键（`<工具名>:<idempotencyKey>`，见 [`scoped_idempotency_key`]），
    /// **字典序**（`BTreeMap` 的确定性）。
    #[must_use]
    pub fn idempotency_keys(&self) -> Vec<&str> {
        self.idempotency.keys().map(String::as_str).collect()
    }

    /// 幂等缓存条数。
    #[must_use]
    pub fn idempotency_len(&self) -> usize {
        self.idempotency.len()
    }

    /// 幂等缓存当前估算占用字节（T-FIX-25 / #24.4）。
    #[must_use]
    pub const fn idempotency_bytes(&self) -> u64 {
        self.idempotency_bytes
    }

    /// 因容量上限被 LRU 淘汰的条目数（T-FIX-25 / #24.4，可观测）。
    #[must_use]
    pub const fn idempotency_evicted(&self) -> u64 {
        self.idempotency_evicted
    }

    /// 插入一条幂等结果，并在必要时按 LRU 淘汰到两条上限内（T-FIX-25）。
    ///
    /// 淘汰按 `seq` 升序（最久未用先走），直到**条目数 ≤
    /// [`MAX_IDEMPOTENCY_ENTRIES`] 且字节数 ≤ [`MAX_IDEMPOTENCY_BYTES`]** 都满足。
    /// 淘汰是既定口径、留痕在 [`Self::idempotency_evicted`]，不算静默丢弃。
    fn insert_idempotent(&mut self, key: String, outcome: CachedOutcome) {
        self.insert_idempotent_with_limits(
            key,
            outcome,
            MAX_IDEMPOTENCY_ENTRIES,
            MAX_IDEMPOTENCY_BYTES,
        );
    }

    /// [`Self::insert_idempotent`] 的可注入上限内核：测试用小上限钉住淘汰边界，
    /// 不必造 1024 条 / 32 MiB 的真实载荷。
    fn insert_idempotent_with_limits(
        &mut self,
        key: String,
        mut outcome: CachedOutcome,
        max_entries: usize,
        max_bytes: u64,
    ) {
        // 插入统一分配新 seq（与命中的 touch 共用一条单调时间轴）。
        self.idempotency_seq += 1;
        outcome.seq = self.idempotency_seq;
        // 同 key 覆盖：先扣掉旧条目的字节，避免重复计数。
        if let Some(old) = self.idempotency.remove(&key) {
            self.idempotency_bytes = self.idempotency_bytes.saturating_sub(old.bytes);
        }
        self.idempotency_bytes = self.idempotency_bytes.saturating_add(outcome.bytes);
        self.idempotency.insert(key, outcome);

        while self.idempotency.len() > max_entries || self.idempotency_bytes > max_bytes {
            // 找 seq 最小（最久未用）的条目。空缓存时不可能进到这里。
            let Some(oldest_key) = self
                .idempotency
                .iter()
                .min_by_key(|(_, value)| value.seq)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(evicted) = self.idempotency.remove(&oldest_key) {
                self.idempotency_bytes = self.idempotency_bytes.saturating_sub(evicted.bytes);
                self.idempotency_evicted += 1;
            }
        }
    }

    /// 命中一条幂等结果时 touch 它的 LRU 序号（命中 = 最近使用）。
    fn touch_idempotent(&mut self, key: &str) {
        if let Some(cached) = self.idempotency.get_mut(key) {
            self.idempotency_seq += 1;
            cached.seq = self.idempotency_seq;
        }
    }

    /// 处理一个已解析的请求。
    pub fn handle(
        &mut self,
        channel: Channel,
        authorization: Option<&str>,
        request: &Request,
    ) -> Outcome {
        // T-FIX-2006632：dispatch 调用路径统一计时（请求进入分发到响应组装为止；
        // 传输层把响应行写出到 stdio/HTTP 的时间在库外，不计入）。
        let started = Instant::now();
        let outcome = self.handle_inner(channel, authorization, request);
        self.note_dispatch_elapsed(started.elapsed());
        outcome
    }

    /// [`Self::handle`] 的管线本体（计时包装在外层）。
    fn handle_inner(
        &mut self,
        channel: Channel,
        authorization: Option<&str>,
        request: &Request,
    ) -> Outcome {
        self.handled += 1;
        let context =
            AuthContext::from_headers(channel, authorization, self.granted.clone(), self.mode);
        let (http_status, payload) = self.evaluate(&context, request);
        if request.is_notification() {
            return Outcome::silent(http_status);
        }
        let id = request.response_id();
        let response = match payload {
            Ok(result) => Response::success(id, result),
            Err(error) => Response::failure(id, unify_protocol_error(error)),
        };
        Outcome {
            http_status,
            response: Some(response),
        }
    }

    /// 记一次分发耗时（整体计数，不按工具拆分；逐工具样本见 [`Self::timing`]）。
    fn note_dispatch_elapsed(&mut self, elapsed: Duration) {
        self.dispatch_calls += 1;
        self.dispatch_total += elapsed;
        self.dispatch_max = self.dispatch_max.max(elapsed);
    }

    /// 处理一行 JSON 文本（stdio 与 HTTP body 共用的入口）。
    ///
    /// ## 鉴权**先于**解析
    ///
    /// 本入口在解析 JSON **之前**先过 token 闸门：未鉴权的调用方不是 JSON-RPC 对端，
    /// 因此它拿到的 401 里 `id` 一定是 `null`（无从回显），而且**请求体一个字节都不会
    /// 被解释**。带合法 token 但 JSON 非法时才回到正常的解析错误（400 / `-32700`）。
    ///
    /// [`Dispatcher::handle`] 拿到的是**已解析**的请求，所以那里的鉴权失败仍然能回显 `id`。
    pub fn handle_line(
        &mut self,
        channel: Channel,
        authorization: Option<&str>,
        line: &str,
    ) -> Outcome {
        self.handled += 1;
        let context =
            AuthContext::from_headers(channel, authorization, self.granted.clone(), self.mode);
        if let Err(denial) = authenticate(&self.expected_token, context.credential, context.channel)
        {
            let (status, payload) = denied(&denial);
            let response = match payload {
                Ok(result) => Response::success(Id::Null, result),
                Err(error) => Response::failure(Id::Null, error),
            };
            return Outcome {
                http_status: status,
                response: Some(response),
            };
        }
        match Request::parse(line) {
            Ok(request) => {
                self.handled -= 1;
                self.handle(channel, authorization, &request)
            }
            Err(error) => Outcome {
                http_status: http_status_for(&error),
                response: Some(Response::failure(Id::Null, error)),
            },
        }
    }

    /// `[ROAD-M4-002]` MCP 握手响应：协议版本 + 能力 + 服务器自述。
    ///
    /// 版本策略：只接受 [`SUPPORTED_PROTOCOL_VERSIONS`] 内的客户端值；缺失时用
    /// [`DEFAULT_PROTOCOL_VERSION`]，未知值回退到本仓支持的最高版本。协商结果
    /// 连同请求值、支持列表写进 `serverInfo._meta`（规范字段只留 name/version），
    /// 使客户端与日志都能查到“为什么不是它请求的那个版本”。**不**在这里编造本仓
    /// 没有的能力或声明未验证的协议版本。
    fn initialize_result(request: &Request) -> Value {
        let requested = request
            .params
            .as_ref()
            .and_then(|p| p.get("protocolVersion"))
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_PROTOCOL_VERSION);
        let supported = SUPPORTED_PROTOCOL_VERSIONS.contains(&requested);
        let negotiated = if supported {
            requested
        } else {
            highest_supported_protocol_version()
        };
        if !supported {
            eprintln!(
                "[yeban-mcp] initialize: 客户端协议版本 {requested:?} 不受支持；已回退到 {negotiated:?}（支持列表: {SUPPORTED_PROTOCOL_VERSIONS:?}）"
            );
        }
        serde_json::json!({
            "protocolVersion": negotiated,
            "capabilities": { "tools": { "listChanged": false } },
            // 规范字段只放 `name` / `version`；协商读数（支持列表、请求值、
            // 是否受支持）收进 `_meta`。这样 `serverInfo` 不会被自造键污染，
            // 同时客户端仍能从 `_meta` 与顶层规范 `protocolVersion` 查到协商口径。
            "serverInfo": {
                "name": "yeban-mcp",
                "version": env!("CARGO_PKG_VERSION"),
                "_meta": {
                    "supportedProtocolVersions": SUPPORTED_PROTOCOL_VERSIONS,
                    "requestedProtocolVersion": requested,
                    "protocolVersionSupported": supported,
                },
            },
        })
    }

    /// 管线本体。
    fn evaluate(
        &mut self,
        context: &AuthContext<'_>,
        request: &Request,
    ) -> (u16, Result<Value, ErrorObject>) {
        match request.method.as_str() {
            METHOD_TOOLS_LIST => {
                // 只要求鉴权: 工具清单本身不携带领域状态。
                if let Err(denial) =
                    authenticate(&self.expected_token, context.credential, context.channel)
                {
                    return denied(&denial);
                }
                // T-FIX-1738：缺省全集；显式 cursor/pageSize 才分页，另支持按名拉取；非法参数走 -32602。
                match tools::tools_list(request.params.as_ref()) {
                    Ok(result) => (200, Ok(result)),
                    Err(detail) => {
                        let error = ErrorObject::invalid_params(detail);
                        (http_status_for(&error), Err(error))
                    }
                }
            }
            METHOD_TOOLS_CALL => self.evaluate_tool_call(context, request),
            METHOD_INITIALIZE => {
                // 与 tools/list 同一档: 握手不携带领域状态, 但仍要求鉴权。
                if let Err(denial) =
                    authenticate(&self.expected_token, context.credential, context.channel)
                {
                    return denied(&denial);
                }
                (200, Ok(Self::initialize_result(request)))
            }
            METHOD_PING => {
                // 与握手/清单同档: 探活不携带领域状态, 但仍要求鉴权（本仓一律鉴权的表面积不变）。
                if let Err(denial) =
                    authenticate(&self.expected_token, context.credential, context.channel)
                {
                    return denied(&denial);
                }
                (200, Ok(serde_json::json!({})))
            }
            METHOD_NOTIFICATIONS_INITIALIZED => {
                // T-FIX-2003911：与握手/探活同一档 —— 握手完成通知不携带领域状态，
                // 但仍要求鉴权（本仓一律鉴权的表面积不变）。空操作接受，不回错误；
                // 是 notification 时 [`Dispatcher::handle`] 仍不写响应行。
                if let Err(denial) =
                    authenticate(&self.expected_token, context.credential, context.channel)
                {
                    return denied(&denial);
                }
                (200, Ok(serde_json::json!({})))
            }
            other => {
                if request.is_notification() && other.starts_with(NOTIFICATIONS_PREFIX) {
                    // T-FIX-2003911：其它 notifications/* 按协议忽略 —— 通知本来就
                    // 没有响应，未知通知方法也不得产生错误状态。只覆盖 notifications/
                    // 前缀，且只对真正的 notification（无 id）忽略：带 id 的同名请求
                    // 仍走 method_not_found；其它未知方法也仍走 method_not_found
                    // （不得静默吞掉应响亮的错误）。
                    (200, Ok(serde_json::json!({})))
                } else {
                    let error = ErrorObject::method_not_found(other);
                    (http_status_for(&error), Err(error))
                }
            }
        }
    }

    /// `tools/call` 的完整管线。
    fn evaluate_tool_call(
        &mut self,
        context: &AuthContext<'_>,
        request: &Request,
    ) -> (u16, Result<Value, ErrorObject>) {
        // 2. 鉴权 (在解析工具名之前, 免得错误码差异泄漏工具集)。
        if let Err(denial) = authenticate(&self.expected_token, context.credential, context.channel)
        {
            return denied(&denial);
        }
        // 3. 工具解析 + 参数校验。
        let call = match ToolCall::from_params(request.params.as_ref()) {
            Ok(call) => call,
            Err(error) => {
                let error =
                    crate::recovery::tool_call_error(&error, request.params.as_ref(), &self.domain);
                return (http_status_for(&error), Err(error));
            }
        };
        // T-FIX-2006632：工具可归属的分发路径统一计时（scope 检查 → 执行 →
        // 响应组装）；鉴权/解析失败无工具可归属，计入整体分发计数，不进逐工具样本。
        let started = Instant::now();
        let outcome = self.evaluate_tool_call_inner(context, request, &call);
        if let Some(event) = self.timing.record(
            call.tool.name,
            call.tool.category,
            started.elapsed(),
            args_summary(request.params.as_ref()),
        ) {
            eprintln!("{}", event.loud_line());
        }
        outcome
    }

    /// `tools/call` 管线的第 4–7 步（scope 检查 → dryRun 短路 → 幂等去重 → 执行）。
    fn evaluate_tool_call_inner(
        &mut self,
        context: &AuthContext<'_>,
        request: &Request,
        call: &ToolCall,
    ) -> (u16, Result<Value, ErrorObject>) {
        // 4. scope 检查 (authorize 会先做 ui:inject 的生产硬禁)。
        if let Err(denial) = authorize(&self.expected_token, context, call.tool.scope) {
            return denied(&denial);
        }
        // 5. dryRun 短路: 只读规划, 不执行、不记幂等。
        //
        // `domain::preview` 拿到的是 `&Domain`（共享引用）—— "dryRun 不改状态"
        // 因此是借用检查器保证的, 不靠自觉。运行期判据在 `tests/tools_e2e.rs`。
        if call.is_dry_run() {
            return match dry_run_result(&self.domain, call) {
                Ok(result) => (
                    200,
                    Ok(wrap_mcp_call_result(
                        crate::recovery::enrich_tool_value(result, call, &self.domain),
                        call.tool.name,
                    )),
                ),
                Err(error) => (
                    http_status_for(&error),
                    Err(crate::recovery::enrich_impl_error(error, call)),
                ),
            };
        }
        // 6. 幂等去重: 命中缓存 ⇒ 永远走不到第 7 步 (因此不会重复施加副作用)。
        //    键**带工具名**（[`scoped_idempotency_key`]）：只按调用方给的 key 去重，
        //    会让两个不同工具用同一个 key 时互相命中 —— 第二个工具**不执行**却收到
        //    第一个工具的结果。
        if let Some(key) = scoped_idempotency_key(call)
            && let Some(cached) = self.idempotency.get(&key)
        {
            self.replayed += 1;
            let id = request.response_id();
            let status = cached.http_status;
            // LRU: 命中即最近使用，刷新序号（touch 在取走值之后，避免双重借用）。
            let replay = replay_value(cached, id);
            self.touch_idempotent(&key);
            return (status, Ok(replay));
        }
        // 7. 执行: 真的做事 (打开/保存/查询/提案/合并/渲染参数校验)。
        // ⭐ MCP 规范的 `CallToolResult` 包裹（[`wrap_mcp_call_result`]）必须
        // 在**这里**做，而不是在管线出口：幂等缓存存的是本步的产物，重放时
        // 原样嵌回 `response.result` 并被判据要求与首次**逐字节相同**——
        // 出口处再包会让首次（已包）与重放内层（未包）对不上。
        let payload = match domain::execute(&mut self.domain, call) {
            Ok(value) => Ok(wrap_mcp_call_result(
                crate::recovery::enrich_tool_value(value, call, &self.domain),
                call.tool.name,
            )),
            Err(error) => Err(crate::recovery::enrich_impl_error(error, call)),
        };
        let status = match &payload {
            Ok(_) => 200,
            Err(error) => http_status_for(error),
        };
        if let Some(key) = scoped_idempotency_key(call) {
            let response = match &payload {
                Ok(result) => Response::success(request.response_id(), result.clone()),
                Err(error) => Response::failure(request.response_id(), error.clone()),
            };
            let key_len = key.len();
            let outcome = CachedOutcome::from_response(status, &response, 0, key_len);
            // 有界 LRU：超限时淘汰最久未用的条目（既定口径，留痕在 evicted 计数）。
            // seq 由 insert 统一分配（保证插入/命中共用同一单调时间轴）。
            self.insert_idempotent(key, outcome);
        }
        (status, payload)
    }
}

/// 幂等缓存的**作用域键**：`<工具名>:<idempotencyKey>`。
///
/// ⚠ 必须带工具名（2026-10-29 实测缺陷）：缓存若只按调用方给的 key 存，**两个不同工具**
/// 用同一个 key 会互相命中 ⇒ 第二个工具根本走不到 `domain::execute`（副作用不发生），
/// 却收到第一个工具的结果。工具名来自 28 个固定注册名，因此 `:` 分隔无歧义。
fn scoped_idempotency_key(call: &ToolCall) -> Option<String> {
    call.idempotency_key()
        .map(|key| format!("{}:{key}", call.tool.name))
}

/// 幂等重放的返回值：把缓存载荷包成"这就是重放"的形状。
///
/// 结果主体逐字节相同（判据会断言），只在外面加一层 `replayed` 信封，
/// 让调用方**看得见**自己拿到的是缓存而不是一次新的执行。
///
/// 信封是**契约的一部分**：`schemas/mcp-tools.schema.json` 的
/// `definitions.ReplayedToolResponse`（根 `oneOf` 的第三个分支），因此会校验 schema
/// 的客户端不会拒收它。`response` 装的是**完整 JSON-RPC 响应**（`jsonrpc` / `id` /
/// `result` 或 `error`），用**当前** `id` 重新组装；那个 `result` 才是首次执行产出的
/// `ToolResponse`。真实管线样本 = `mcp-tools.response.replayed.json`。
fn replay_value(cached: &CachedOutcome, id: Id) -> Value {
    let replayed = cached.to_response(id);
    let mut map = Map::new();
    map.insert("replayed".to_owned(), Value::from(true));
    map.insert("response".to_owned(), replayed.to_value());
    Value::Object(map)
}

/// 把带内 [`ToolResponse`] 包成 MCP 规范的 `CallToolResult`。
///
/// ## 为什么必须包
///
/// MCP 对 `tools/call` 的返回值定义是
/// `{ content: ContentBlock[], isError?: bool, structuredContent?: object }`，
/// 其中 `content` **必填**。本仓历史上的 result 是 `{status, data}`——
/// 自带客户端够用，但标准 MCP 客户端（Claude Desktop / Cursor / MCP Inspector）
/// 按 `content` 渲染：拿不到就显示空结果，也识别不出 `status:"error"` 的带内失败。
///
/// ## 形状：`content` 摘要；`structuredContent` 按工具体裁给全量或紧凑
///
/// 线上形状是「`CallToolResult` ∪ `ToolResponse`」：标准 MCP 客户端读
/// `content` / `structuredContent`，老调用方读 `status` / `data`。
///
/// * `content[0].text` 是**一行关键值摘要**（状态＋`key=value`，错误时带错误码），
///   不是载荷全文；全文仍只在顶层 `data` 出现一次，避免 `[BASELINE-006]` 的
///   4 KiB 往返预算被撑爆（`tests/payload_budget.rs` 钉住字节数）。
/// * **探索型工具**（`yeban_open_project` / `yeban_query_project`）的
///   `structuredContent` 逐字等于完整 `data`：标准客户端必须能直接读到
///   `path` / `projectDigest` / `project` 与 `entities` / `page`，而不是只看到
///   标量摘要（T-FIX-1916 / ISS-MX21K2H0-4E78AB）。
/// * 其余工具的 `structuredContent` 仍是 `data` 的**紧凑标量投影**：键与值逐字
///   来自 `data`（含 `project` / `render` 的关键标量），不含嵌套对象与大数组，
///   不复制整份载荷（T-FIX-1098 / ISS-MX05G3M8-F389B2）。
/// * 顶层 `status` / `data` / `error` 原样保留，向后兼容不变。
///
/// ## 为什么**保留**原来的顶层字段（而不是换掉形状）
///
/// 1. 本仓 HTTP 客户端与既有判据读 `result.status` / `result.data`；
///    两套形状表达的是同一件事，没必要二选一。
/// 2. `ToolResponse` 的 JSON Schema 未设 `additionalProperties:false`，
///    多出的 `content` / `isError` 不破坏既有校验。
///
/// 摘要 / `structuredContent` 最多展示的事实条数（预算与可读性的折中）。
const MAX_SUMMARY_FACTS: usize = 8;

/// 只取标量事实：对象与数组留在顶层 `data`，不进摘要与 `structuredContent`。
fn scalar_fact(value: &Value) -> Option<Value> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Some(value.clone()),
        _ => None,
    }
}

/// 从 `data` 派生紧凑键值事实：顶层标量 + `project` 的关键标量，逐字来自 `data`。
fn response_facts(value: &Value) -> Map<String, Value> {
    let mut facts = Map::new();
    if let Some(data) = value.get("data").and_then(Value::as_object) {
        for (key, item) in data {
            if facts.len() >= MAX_SUMMARY_FACTS {
                break;
            }
            // projectDigest 是 64 位十六进制摘要：摘要/structuredContent 里重复它
            // 只烧字节，完整值仍在 data.projectDigest（BASELINE-006 预算）。
            if key == "projectDigest" {
                continue;
            }
            if let Some(scalar) = scalar_fact(item) {
                facts.insert(key.clone(), scalar);
            }
        }
        if let Some(project) = data.get("project").and_then(Value::as_object) {
            for key in [
                "bpm",
                "clipCount",
                "trackCount",
                "noteCount",
                "sectionCount",
                "title",
            ] {
                if facts.len() >= MAX_SUMMARY_FACTS {
                    break;
                }
                if let Some(scalar) = project.get(key).and_then(scalar_fact) {
                    facts.entry(key.to_owned()).or_insert(scalar);
                }
            }
        }
    }
    facts
}

fn fact_text(value: &Value) -> String {
    match value {
        Value::String(text) => {
            let short: String = text.chars().take(48).collect();
            if short.chars().count() < text.chars().count() {
                format!("{short}…")
            } else {
                short
            }
        }
        _ => value.to_string(),
    }
}

fn carries_full_data(tool_name: &str) -> bool {
    matches!(tool_name, "yeban_open_project" | "yeban_query_project")
}

fn wrap_mcp_call_result(value: Value, tool_name: &str) -> Value {
    let is_error = value.get("status").and_then(Value::as_str) == Some("error");
    let facts = if is_error {
        Map::new()
    } else {
        response_facts(&value)
    };
    let summary = envelope_summary(&value, &facts);
    let mut map = Map::new();
    map.insert(
        "content".to_owned(),
        Value::Array(vec![serde_json::json!({ "type": "text", "text": summary })]),
    );
    map.insert("isError".to_owned(), Value::Bool(is_error));
    if is_error {
        // 失败回执的 `data` 同样顶置：老调用方读 `status` / `data`，成功分支
        // 的读数在顶层 `data`；失败时读数只放在 `error.data` 里，同一份读数
        // 就读不到（T-FIX-1150 缺口：渲染失败回执的 pending 读数只能从
        // `error.data` 读，而判据与老调用方都读顶层 `data`）。`error.data`
        // 本身不动，只是多一份同一对象的顶层镜像。
        if let Some(data) = value
            .get("error")
            .and_then(|error| error.get("data"))
            .cloned()
        {
            map.insert("data".to_owned(), data);
        }
    }
    if !is_error {
        // T-FIX-1916：探索型工具的标准字段必须是完整 data；其余工具保持紧凑投影。
        let structured = if carries_full_data(tool_name) {
            value
                .get("data")
                .filter(|data| data.is_object())
                .cloned()
                .unwrap_or_else(|| Value::Object(facts.clone()))
        } else {
            Value::Object(facts.clone())
        };
        map.insert("structuredContent".to_owned(), structured);
    }
    if let Some(object) = value.as_object() {
        for (key, item) in object {
            map.entry(key.clone()).or_insert_with(|| item.clone());
        }
    }
    Value::Object(map)
}

/// `CallToolResult` 的 `content` 文本：一行关键值摘要，绝不是载荷全文。
///
/// 成功时把 [`response_facts`] 派生的事实写成 `key=value`，让只读 `content`
/// 的标准 MCP 客户端也能看到 bpm / clipCount / duration / peak 等真实值；
/// 失败时仍只报错误码。完整载荷保留在顶层 `data`，摘要受 256 B 钳位。
fn envelope_summary(value: &Value, facts: &Map<String, Value>) -> String {
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("success");
    if status == "error" {
        let code = value
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if code.is_empty() {
            "error".to_owned()
        } else {
            format!("error: {code}")
        }
    } else {
        let mut pairs: Vec<String> = facts
            .iter()
            .map(|(key, item)| format!("{key}={}", fact_text(item)))
            .collect();
        // T-FIX-864：钳位不能只躺在 data 的一个布尔键里 —— 只读 content 的
        // 标准客户端也要一眼看见请求被改小了。
        if value
            .get("data")
            .and_then(|data| data.get("clamped"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            let requested = value
                .get("data")
                .and_then(|data| data.get("requestedSteps"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let actual = value
                .get("data")
                .and_then(|data| data.get("steps"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            pairs.push(format!("clamped={requested}->{actual}"));
        }
        if pairs.is_empty() {
            "success".to_owned()
        } else {
            let summary = format!("success: {}", pairs.join(", "));
            if summary.len() < 256 {
                return summary;
            }
            let mut clipped = String::new();
            for ch in summary.chars() {
                if clipped.len() + ch.len_utf8() >= 256 {
                    break;
                }
                clipped.push(ch);
            }
            clipped
        }
    }
}

/// `dryRun` 的结果：`ToolResponse` 形状（`status: success`），`data` 说明"将要做什么"。
///
/// 信封里的 `dryRun` / `tool` / `specId` / `sideEffect` / `wouldChangeState` /
/// `requiredScope` / `arguments` 全部从**注册表**派生（唯一事实源 = [`crate::tools::TOOLS`]）；
/// 真正的差异预览来自 [`crate::domain::preview`]（只读计算，改不了状态）。
///
/// 领域合法性不通过时返回**带内的** `ToolResponse{status:"error"}` ——
/// "只做参数与领域合法性校验"是 `dryRun` 的规范定义
/// （[`crate::tools::COMMON_PARAMS`] 里 `dryRun` 的 `doc`），
/// 因此"没有活跃工程"这类领域失败必须如实报出来，而不是伪造一个成功预览。
///
/// # Errors
///
/// 只有实现级状况（`Fault::Impl`）才返回 `Err`。
fn dry_run_result(domain: &Domain, call: &ToolCall) -> Result<Value, ErrorObject> {
    let preview = match domain::preview(domain, call) {
        Ok(preview) => preview,
        Err(fault) => return fault.into_result(),
    };
    let mut data = Map::new();
    data.insert(DRY_RUN_FLAG.to_owned(), Value::from(true));
    data.insert("tool".to_owned(), Value::from(call.tool.name));
    data.insert("specId".to_owned(), Value::from(call.tool.spec_id));
    data.insert(
        "sideEffect".to_owned(),
        Value::from(call.tool.side_effect.as_str()),
    );
    data.insert(
        "wouldChangeState".to_owned(),
        Value::from(call.tool.side_effect.is_side_effecting()),
    );
    data.insert(
        "requiredScope".to_owned(),
        Value::from(call.tool.scope.as_str()),
    );
    data.insert(
        "arguments".to_owned(),
        Value::Object(call.domain_arguments()),
    );
    data.insert("stateUnchanged".to_owned(), Value::from(true));
    data.insert("preview".to_owned(), preview);
    Ok(crate::tools::ToolResponse::success(Value::Object(data)).to_value())
}

/// 给 JSON-RPC 错误补上**与领域错误同形**的统一 error 对象。
///
/// 领域失败走带内 `result.isError` + `result.error{code,message,data}`；
/// 参数错误 / 方法错误走 JSON-RPC `error{code,message,data}`。两种形状原本
/// 需要客户端写两套解析。这里在 JSON-RPC 错误的 `data` 里再放一个
/// `error{code,message,data}` 对象（`code` 用字符串，与领域 `ErrorCode`
/// 同一命名口径；`data` 保留原有恢复字段，客户端可直接读 `nextStep`）。
/// 客户端统一入口：先读 `result.error`，没有再读 `error.data.error`。
fn unify_protocol_error(mut error: ErrorObject) -> ErrorObject {
    let code = match error.code {
        jsonrpc::INVALID_PARAMS => "INVALID_PARAMETER_RANGE",
        jsonrpc::METHOD_NOT_FOUND => "METHOD_NOT_FOUND",
        _ => "JSON_RPC_ERROR",
    };
    let canonical = serde_json::json!({
        "code": code,
        "message": error.message,
        "data": error.data.clone(),
    });
    match error.data.as_mut() {
        Some(Value::Object(map)) => {
            map.insert("error".to_owned(), canonical);
        }
        _ => {
            error.data = Some(serde_json::json!({"error": canonical}));
        }
    }
    error
}

/// 把拒绝理由变成"状态码 + JSON-RPC 错误对象"。
fn denied(denial: &Denial) -> (u16, Result<Value, ErrorObject>) {
    let error = ErrorObject::new(denial.rpc_code(), denial.message()).with_data(denial.data());
    (denial.http_status(), Err(error))
}

/// JSON-RPC 错误码 → HTTP 状态码。
///
/// | 错误码 | HTTP | 理由 |
/// | :--- | ---: | :--- |
/// | `-32700` `-32600` `-32602` `-32004` | 400 | 请求本身不合法 |
/// | `-32601` | 404 | 方法不存在 |
/// | `-32001` | 401 | 未鉴权 |
/// | `-32003` | 403 | 已鉴权但未授权 |
/// | `-32005` | 501 | 工具存在但尚未实现（**不假装成功**） |
/// | 其它 | 500 | 兜底 |
#[must_use]
pub fn http_status_for(error: &ErrorObject) -> u16 {
    match error.code {
        jsonrpc::PARSE_ERROR
        | jsonrpc::INVALID_REQUEST
        | jsonrpc::INVALID_PARAMS
        | jsonrpc::TOOL_NOT_FOUND => 400,
        jsonrpc::METHOD_NOT_FOUND => 404,
        jsonrpc::UNAUTHORIZED => 401,
        jsonrpc::FORBIDDEN => 403,
        jsonrpc::NOT_IMPLEMENTED => 501,
        _ => 500,
    }
}
