//! 分发管线：解析 → 鉴权 → scope 检查 → 工具分发 → `dryRun` 短路 → 幂等去重 [MCP-TOOL-001..010]。

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::dispatch_timing::{DispatchTiming, TimingPersistError, ToolTimingRow, args_summary};
use crate::domain::{self, Domain};
use crate::jsonrpc::{self, ErrorObject, Id, Request, Response};
use crate::locale::{LOCALE_ENV, Locale, Msg};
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

/// 缓存条目落盘产物的内容指纹签名（文件按字节哈希，目录递归按相对路径+字节哈希）。
/// 重放前必须重新计算并与签名比对，避免输出被篡改/替换后仍回放成功回执。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct OutputFingerprint {
    path: PathBuf,
    digest: String,
}

/// 幂等缓存里保存的东西：**不带 `id`** 的响应载荷。
#[derive(Clone, Debug, PartialEq)]
pub struct CachedOutcome {
    /// HTTP 状态码。
    pub http_status: u16,
    /// 成功结果。
    pub result: Option<Value>,
    /// 失败对象。
    pub error: Option<ErrorObject>,
    /// 执行完成后的会话状态修订号。重放时与当前修订号比较，只用于披露
    /// 「首次执行后工程已变化」（`stateChangedSinceFirstExecution`），
    /// 不得用作缓存失效条件（T-FIX-2020680）。
    state_revision: u64,
    /// 执行完成后的活跃工程路径（防止跨工程重放）。
    active_path: Option<PathBuf>,
    /// 领域实参的规范 JSON 指纹（防止同键异参误重放）。
    args_fingerprint: String,
    /// 落盘工具产出的文件路径（重放前逐个核验仍在盘上，被删则失效重算）。
    output_paths: Vec<PathBuf>,
    /// 与 `output_paths` 一一对应的内容指纹；缺失/不匹配即失效重算。
    output_fingerprints: Vec<OutputFingerprint>,
    /// LRU 序号（插入/命中时取 Dispatcher 的单调计数；越小越旧）。
    seq: u64,
    /// 该条目估算占用字节（key + result + error 的序列化长度）。
    bytes: u64,
}

impl CachedOutcome {
    #[allow(clippy::too_many_arguments)]
    fn from_response(
        http_status: u16,
        response: &Response,
        seq: u64,
        key_len: usize,
        state_revision: u64,
        active_path: Option<PathBuf>,
        args_fingerprint: String,
        output_paths: Vec<PathBuf>,
        output_fingerprints: Vec<OutputFingerprint>,
    ) -> Self {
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
        let extra_bytes = args_fingerprint.len() as u64
            + active_path
                .as_ref()
                .map_or(0, |p| p.as_os_str().len() as u64)
            + output_paths
                .iter()
                .map(|p| p.as_os_str().len() as u64)
                .sum::<u64>()
            + output_fingerprints
                .iter()
                .map(|fp| fp.path.as_os_str().len() as u64 + fp.digest.len() as u64)
                .sum::<u64>();
        Self {
            http_status,
            result: response.result.clone(),
            error: response.error.clone(),
            state_revision,
            active_path,
            args_fingerprint,
            output_paths,
            output_fingerprints,
            seq,
            bytes: (key_len as u64)
                .saturating_add(result_bytes)
                .saturating_add(error_bytes)
                .saturating_add(extra_bytes),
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
    /// 磁盘工程指纹缓存：`(canonical_path, file_len, mtime_nanos) -> sha256`，
    /// 避免每次内存编辑幂等写入都全盘读并哈希几十~几百 MB `.yeban`。
    file_fp_cache: Option<((PathBuf, u64, u128), String)>,
    /// 持久化幂等日志内存缓存：`(journal_path, len, mtime_nanos, PersistedJournal)`。
    journal_cache: Option<(PathBuf, u64, u128, PersistedJournal)>,
    /// 无效 `YEBAN_LOCALE` 的拒绝信息（T-FIX-2020447）：`Some` 时
    /// initialize/tools/list/tools/call 响亮拒绝，绝不静默忽略。
    locale_error: Option<String>,
    /// 生效语言来源：`YEBAN_LOCALE` / `default` / `host`（宿主注入）。
    locale_source: &'static str,
    domain: Domain,
}

impl Dispatcher {
    /// 构造（领域会话为空：没有活跃工程）。
    #[must_use]
    pub fn new(expected_token: BearerToken, granted: ScopeSet, mode: RunMode) -> Self {
        let mut domain = Domain::new();
        let (locale_error, locale_source) = match Locale::from_env() {
            Ok(locale) => {
                domain.set_locale(locale);
                let source = if std::env::var_os(LOCALE_ENV).is_some() {
                    LOCALE_ENV
                } else {
                    "default"
                };
                (None, source)
            }
            Err(message) => (Some(message), LOCALE_ENV),
        };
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
            file_fp_cache: None,
            journal_cache: None,
            locale_error,
            locale_source,
            domain,
        }
    }

    /// 生效语言（T-FIX-2020447）。
    #[must_use]
    pub const fn locale(&self) -> Locale {
        self.domain.locale()
    }

    /// 无效 `YEBAN_LOCALE` 的拒绝信息（有效或未设时为 `None`）。
    #[must_use]
    pub fn locale_error(&self) -> Option<&str> {
        self.locale_error.as_deref()
    }

    /// 宿主注入语言（形态 A 内嵌与判据用）：覆盖环境解析结果并清除拒绝态。
    pub fn set_locale(&mut self, locale: Locale) {
        self.domain.set_locale(locale);
        self.locale_error = None;
        self.locale_source = "host";
    }

    /// 按环境变量原始值重新解析语言（`None` = 未设 ⇒ 默认 zh-CN）；
    /// 无效值进入响亮拒绝态。构造与判据共用同一逻辑。
    pub fn apply_locale_env(&mut self, value: Option<&str>) {
        match Locale::from_env_value(value) {
            Ok(locale) => {
                self.domain.set_locale(locale);
                self.locale_error = None;
                self.locale_source = if value.is_some() {
                    LOCALE_ENV
                } else {
                    "default"
                };
            }
            Err(message) => {
                self.locale_error = Some(message);
                self.locale_source = LOCALE_ENV;
            }
        }
    }

    /// 无效 locale 时的响亮拒绝（列支持集合）；有效时 `None`。
    fn locale_rejection(&self) -> Option<ErrorObject> {
        self.locale_error.as_ref().map(|message| {
            ErrorObject::invalid_params(message.clone()).with_data(serde_json::json!({
                "reason": "invalidLocale",
                "envVar": LOCALE_ENV,
                "supportedLocales": Locale::supported_codes(),
            }))
        })
    }

    /// 领域会话状态（只读）。
    #[must_use]
    pub const fn domain(&self) -> &Domain {
        &self.domain
    }

    /// 领域会话状态（可变）：形态 A 的内嵌使用方用它注入已打开的工程 /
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

    /// 幂等缓存里的键（`<工具名>:<工程身份>:<idempotencyKey>`，见 [`scoped_idempotency_key`]），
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
    fn insert_idempotent_persisted(
        &mut self,
        key: String,
        outcome: CachedOutcome,
        digest_before: Option<String>,
    ) {
        // Results larger than the whole persisted journal (e.g. an audition
        // `wavBase64` payload) can never be persisted; skip the snapshot so
        // we do not serialize the journal just to discard it. In-memory
        // replay is unaffected.
        let persist_snapshot = (outcome.bytes <= MAX_PERSISTED_IDEMPOTENCY_BYTES as u64)
            .then(|| outcome.result.clone())
            .flatten();
        let persist_meta = (
            key.clone(),
            outcome.http_status,
            outcome.args_fingerprint.clone(),
            outcome.output_paths.clone(),
            outcome.output_fingerprints.clone(),
        );
        self.insert_idempotent_with_limits(
            key,
            outcome,
            MAX_IDEMPOTENCY_ENTRIES,
            MAX_IDEMPOTENCY_BYTES,
        );
        if let Some(result) = persist_snapshot
            && let Some(active_path) = self.domain.active_path().map(Path::to_path_buf)
            && active_path.is_file()
            && let Some(project_digest_after) = self.domain.project_digest()
        {
            let (pkey, http_status, args_fingerprint, output_paths, output_fingerprints) =
                persist_meta;
            let project_digest_before =
                digest_before.unwrap_or_else(|| project_digest_after.clone());
            let file_fingerprint = self
                .cached_file_fingerprint(&active_path)
                .unwrap_or_default();
            self.persist_idempotency_entry_cached(
                &active_path,
                pkey,
                PersistedOutcome {
                    http_status,
                    result,
                    args_fingerprint,
                    project_digest: project_digest_after.clone(),
                    project_digest_before,
                    project_digest_after,
                    file_fingerprint,
                    output_paths,
                    output_fingerprints,
                    seq: self.idempotency_seq,
                },
            );
        }
    }

    fn cached_file_fingerprint(&mut self, path: &Path) -> Option<String> {
        let meta = std::fs::metadata(path).ok()?;
        let len = meta.len();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Some(((ref cp, clen, cmtime), ref fp)) = self.file_fp_cache
            && *cp == canonical
            && clen == len
            && cmtime == mtime
        {
            return Some(fp.clone());
        }
        let fp = file_content_fingerprint(path)?;
        self.file_fp_cache = Some(((canonical, len, mtime), fp.clone()));
        Some(fp)
    }

    fn load_idempotency_entry_cached(
        &mut self,
        active_path: &Path,
        key: &str,
    ) -> Option<PersistedOutcome> {
        let path = idempotency_journal_path(active_path);
        let meta = std::fs::metadata(&path).ok()?;
        let len = meta.len();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        if let Some((ref cp, clen, cmtime, ref journal)) = self.journal_cache
            && *cp == path
            && clen == len
            && cmtime == mtime
        {
            return journal.entries.get(key).cloned();
        }
        let raw = std::fs::read_to_string(&path).ok()?;
        let journal: PersistedJournal = serde_json::from_str(&raw).ok()?;
        let found = journal.entries.get(key).cloned();
        self.journal_cache = Some((path, len, mtime, journal));
        found
    }

    fn persist_idempotency_entry_cached(
        &mut self,
        active_path: &Path,
        key: String,
        entry: PersistedOutcome,
    ) {
        let path = idempotency_journal_path(active_path);
        let Some(dir) = path.parent() else {
            return;
        };
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let mut journal = if let Ok(meta) = std::fs::metadata(&path) {
            let len = meta.len();
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            if let Some((cp, clen, cmtime, cached)) = self.journal_cache.take()
                && cp == path
                && clen == len
                && cmtime == mtime
            {
                cached
            } else {
                std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|raw| serde_json::from_str(&raw).ok())
                    .unwrap_or_default()
            }
        } else {
            PersistedJournal::default()
        };
        let next_seq = journal
            .entries
            .values()
            .map(|e| e.seq)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
            .max(entry.seq);
        let mut entry = entry;
        entry.seq = next_seq;
        journal.entries.insert(key, entry);

        let serialized = loop {
            while journal.entries.len() > MAX_PERSISTED_IDEMPOTENCY_ENTRIES {
                let Some(oldest) = journal
                    .entries
                    .iter()
                    .min_by_key(|(_, v)| v.seq)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                journal.entries.remove(&oldest);
            }
            let Ok(bytes) = serde_json::to_vec(&journal) else {
                return;
            };
            if bytes.len() <= MAX_PERSISTED_IDEMPOTENCY_BYTES || journal.entries.len() <= 1 {
                break bytes;
            }
            let Some(oldest) = journal
                .entries
                .iter()
                .min_by_key(|(_, v)| v.seq)
                .map(|(k, _)| k.clone())
            else {
                break bytes;
            };
            journal.entries.remove(&oldest);
        };
        if serialized.len() > MAX_PERSISTED_IDEMPOTENCY_BYTES {
            return;
        }
        let tmp = dir.join(format!(
            ".tmp.{}.{}.{}",
            std::process::id(),
            next_seq,
            path.file_name().and_then(|n| n.to_str()).unwrap_or("j")
        ));
        if std::fs::write(&tmp, &serialized).is_ok()
            && std::fs::rename(&tmp, &path).is_ok()
            && let Ok(meta) = std::fs::metadata(&path)
        {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            self.journal_cache = Some((path, meta.len(), mtime, journal));
        }
    }

    /// [`Self::insert_idempotent`] 的可注入上限内核：测试用小上限钉住淘汰边界，
    fn insert_idempotent_with_limits(
        &mut self,
        key: String,
        mut outcome: CachedOutcome,
        max_entries: usize,
        max_bytes: u64,
    ) {
        self.idempotency_seq += 1;
        outcome.seq = self.idempotency_seq;
        if let Some(old) = self.idempotency.remove(&key) {
            self.idempotency_bytes = self.idempotency_bytes.saturating_sub(old.bytes);
        }
        self.idempotency_bytes = self.idempotency_bytes.saturating_add(outcome.bytes);
        self.idempotency.insert(key, outcome);

        while self.idempotency.len() > max_entries || self.idempotency_bytes > max_bytes {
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

    /// MCP `resources/list` response exposing onboarding guide & demo catalog
    /// without altering `TOOL_COUNT`.
    fn resources_list_result() -> Value {
        serde_json::json!({
            "resources": [
                {
                    "uri": "yeban://onboarding",
                    "name": "Yeban First-Run Onboarding Guide",
                    "description": "Quick-start workflow for opening built-in demo or creating projects, inspecting tracks, proposing edits, and persisting temp demo copies.",
                    "mimeType": "text/markdown"
                },
                {
                    "uri": "yeban://demos/catalog",
                    "name": "Yeban Demo Projects Catalog",
                    "description": "Structured catalog of built-in sample projects (demo/filled/empty) and locally cached demo packs in YEBAN_DEMOS_DIR / YEBAN_DEMOS_CACHE.",
                    "mimeType": "application/json"
                }
            ]
        })
    }

    fn resources_read_result(params: Option<&Value>) -> Result<Value, String> {
        let uri = params
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)
            .ok_or_else(|| "missing required `uri` string parameter".to_owned())?;
        match uri {
            "yeban://onboarding" => Ok(serde_json::json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": "text/markdown",
                    "text": "# Yeban DAW Quick Start\n\n1. Open the built-in demo: `yeban_open_project({\"sample\":\"demo\"})` (temporary copy — call `yeban_save_project({\"path\":\"/abs/song.yeban\"})` to persist).\n2. Inspect structure: `yeban_query_project({\"fields\":[\"tracks.mix\",\"clip_pool.usage\"]})` (note: demo tracks 4–6 are empty starter tracks).\n3. Discover valid effect parameters: `yeban_list_instruments({\"includeEffectParams\":true})`.\n4. Edit notes/automation: `yeban_edit_notes` / `yeban_edit_automation` (supports `trackId`/`trackName`/`trackIndex`).\n5. Preview & export: `get_song_overview({})` (fast score-only by default), then `yeban_render_master({\"format\":\"wav\",\"autoLimiter\":true})`.\n"
                }]
            })),
            "yeban://demos/catalog" => {
                let mut local_demos = Vec::new();
                for env_name in ["YEBAN_DEMOS_DIR", "YEBAN_DEMOS_CACHE"] {
                    if let Some(dir) = std::env::var_os(env_name) {
                        let path = std::path::PathBuf::from(dir);
                        if let Ok(entries) = std::fs::read_dir(&path) {
                            for entry in entries.flatten() {
                                let ep = entry.path();
                                if ep.extension().and_then(|e| e.to_str()) == Some("yeban") {
                                    local_demos.push(serde_json::json!({
                                        "sourceEnv": env_name,
                                        "name": ep.file_stem().and_then(|s| s.to_str()).unwrap_or("demo"),
                                        "path": ep.display().to_string(),
                                        "cached": true,
                                    }));
                                }
                            }
                        }
                    }
                }
                let catalog = serde_json::json!({
                    "builtinSamples": [
                        {
                            "sample": "demo",
                            "aliases": ["default"],
                            "title": "Yeban Built-in Demo (6 tracks, 4 sections, 0..9600 ticks)",
                            "populatedTracks": 3,
                            "emptyTracks": 3,
                            "temporaryCopy": true,
                            "openWith": { "tool": "yeban_open_project", "arguments": { "sample": "demo" } }
                        },
                        {
                            "sample": "filled",
                            "title": "Filled Multi-Track Reference Project",
                            "temporaryCopy": true,
                            "openWith": { "tool": "yeban_open_project", "arguments": { "sample": "filled" } }
                        },
                        {
                            "sample": "empty",
                            "title": "Empty Project (Master bus only)",
                            "temporaryCopy": true,
                            "openWith": { "tool": "yeban_open_project", "arguments": { "sample": "empty" } }
                        }
                    ],
                    "localDemoPacks": local_demos,
                    "downloadNote": "Official remote demo packs are managed in the GUI Startup Chooser (Demo Projects tab)."
                });
                Ok(serde_json::json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "application/json",
                        "text": serde_json::to_string_pretty(&catalog).unwrap_or_else(|_| "{}".to_owned()),
                    }]
                }))
            }
            other => Err(format!("unknown resource URI: {other}")),
        }
    }

    /// `[ROAD-M4-002]` MCP 握手响应：协议版本 + 能力 + 服务器自述。
    fn initialize_result(&self, request: &Request) -> Value {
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
            "instructions": self.locale().render(Msg::InitializeInstructions, &[]),
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "subscribe": false, "listChanged": false },
            },
            "serverInfo": {
                "name": "yeban-mcp",
                "version": env!("CARGO_PKG_VERSION"),
                "_meta": {
                    "supportedProtocolVersions": SUPPORTED_PROTOCOL_VERSIONS,
                    "requestedProtocolVersion": requested,
                    "protocolVersionSupported": supported,
                    "locale": self.locale().code(),
                    "localeSource": self.locale_source,
                    "fallback": false,
                    "fallbackLocale": null,
                    "translationMissing": [],
                    "supportedLocales": Locale::supported_codes(),
                    "toolsListDescriptionLanguage": "fixed-as-authored",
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
                if let Err(denial) =
                    authenticate(&self.expected_token, context.credential, context.channel)
                {
                    return denied(&denial);
                }
                if let Some(error) = self.locale_rejection() {
                    return (http_status_for(&error), Err(error));
                }
                match tools::tools_list(request.params.as_ref()) {
                    Ok(result) => (200, Ok(result)),
                    Err(detail) => {
                        let error = ErrorObject::invalid_params(detail.to_string());
                        (http_status_for(&error), Err(error))
                    }
                }
            }
            METHOD_TOOLS_CALL => self.evaluate_tool_call(context, request),
            METHOD_INITIALIZE => {
                if let Err(denial) =
                    authenticate(&self.expected_token, context.credential, context.channel)
                {
                    return denied(&denial);
                }
                if let Some(error) = self.locale_rejection() {
                    return (http_status_for(&error), Err(error));
                }
                (200, Ok(self.initialize_result(request)))
            }
            METHOD_PING => {
                if let Err(denial) =
                    authenticate(&self.expected_token, context.credential, context.channel)
                {
                    return denied(&denial);
                }
                (200, Ok(serde_json::json!({})))
            }
            "resources/list" => {
                if let Err(denial) =
                    authenticate(&self.expected_token, context.credential, context.channel)
                {
                    return denied(&denial);
                }
                (200, Ok(Self::resources_list_result()))
            }
            "resources/read" => {
                if let Err(denial) =
                    authenticate(&self.expected_token, context.credential, context.channel)
                {
                    return denied(&denial);
                }
                match Self::resources_read_result(request.params.as_ref()) {
                    Ok(result) => (200, Ok(result)),
                    Err(detail) => {
                        let error = ErrorObject::invalid_params(detail);
                        (http_status_for(&error), Err(error))
                    }
                }
            }
            METHOD_NOTIFICATIONS_INITIALIZED => {
                if let Err(denial) =
                    authenticate(&self.expected_token, context.credential, context.channel)
                {
                    return denied(&denial);
                }
                (200, Ok(serde_json::json!({})))
            }
            other => {
                if request.is_notification() && other.starts_with(NOTIFICATIONS_PREFIX) {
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
        if let Err(denial) = authenticate(&self.expected_token, context.credential, context.channel)
        {
            return denied(&denial);
        }
        if let Some(error) = self.locale_rejection() {
            return (http_status_for(&error), Err(error));
        }
        let call = match ToolCall::from_params(request.params.as_ref()) {
            Ok(call) => call,
            Err(error) => {
                let error =
                    crate::recovery::tool_call_error(&error, request.params.as_ref(), &self.domain);
                let error = if self.locale_error.is_none() {
                    annotate_error_locale(error, self.locale())
                } else {
                    error
                };
                return (http_status_for(&error), Err(error));
            }
        };
        let started = Instant::now();
        let (status, payload) = self.evaluate_tool_call_inner(context, request, &call);
        if let Some(event) = self.timing.record(
            call.tool.name,
            call.tool.category,
            started.elapsed(),
            args_summary(request.params.as_ref()),
        ) {
            eprintln!("{}", event.loud_line());
        }
        let payload = match payload {
            Ok(value) => Ok(value),
            Err(error) if self.locale_error.is_none() => {
                Err(annotate_error_locale(error, self.locale()))
            }
            Err(error) => Err(error),
        };
        (status, payload)
    }

    /// `tools/call` 管线的第 4–7 步（scope 检查 → dryRun 短路 → 幂等去重 → 执行）。
    fn evaluate_tool_call_inner(
        &mut self,
        context: &AuthContext<'_>,
        request: &Request,
        call: &ToolCall,
    ) -> (u16, Result<Value, ErrorObject>) {
        if let Err(denial) = authorize(&self.expected_token, context, call.tool.scope) {
            return denied(&denial);
        }
        if call.is_dry_run() {
            return match dry_run_result(&self.domain, call) {
                Ok(result) => (
                    200,
                    Ok(wrap_mcp_call_result(
                        crate::recovery::enrich_tool_value(result, call, &self.domain),
                        call.tool.name,
                        self.locale(),
                    )),
                ),
                Err(error) => (
                    http_status_for(&error),
                    Err(crate::recovery::enrich_impl_error(error, call)),
                ),
            };
        }
        let cacheable_tool = !is_effectively_read_only(call, None);
        // Fingerprint is only consulted when an idempotency key is present;
        // skip the canonicalization/validation work for keyless calls.
        let args_fingerprint = if cacheable_tool && call.idempotency_key().is_some() {
            canonical_args_fingerprint(call, &self.domain)
        } else {
            String::new()
        };
        let project_scope = project_idempotency_scope(&self.domain);
        let idempotency_key = cacheable_tool
            .then(|| scoped_idempotency_key(call, &project_scope))
            .flatten();
        if let Some(key) = idempotency_key.clone() {
            // Hydrate from disk-backed sidecar journal on in-memory miss so retries
            // survive dispatcher/process restarts for on-disk projects.
            // T-FIX-2020680 (ISS-MYA8IP1Z-3D7A17)：无条件水合。旧实现要求
            // 当前工程 digest 与首次执行前后一致才水合，任意中间编辑后同键
            // 同参重放便静默重新执行（重复建轨/覆盖新改名）。同键只绑定同一
            // 组实参：同参回缓存、异参走下方冲突，与中间状态无关。
            if !self.idempotency.contains_key(&key)
                && let Some(active_path) = self.domain.active_path().map(Path::to_path_buf)
                && active_path.is_file()
                && let Some(persisted) = self.load_idempotency_entry_cached(&active_path, &key)
            {
                let fake_response = Response::success(request.response_id(), persisted.result);
                let hydrated = CachedOutcome::from_response(
                    persisted.http_status,
                    &fake_response,
                    persisted.seq,
                    key.len(),
                    self.domain.state_revision(),
                    Some(active_path),
                    persisted.args_fingerprint,
                    persisted.output_paths,
                    persisted.output_fingerprints,
                );
                self.insert_idempotent_with_limits(
                    key.clone(),
                    hydrated,
                    MAX_IDEMPOTENCY_ENTRIES,
                    MAX_IDEMPOTENCY_BYTES,
                );
            }
            if let Some(cached) = self.idempotency.get(&key)
                && cached.args_fingerprint != args_fingerprint
            {
                // ISS-MXY0H3ZW / ISS-MXY0H3B1 / ISS-MXY03NJA：同一个
                // idempotencyKey 换了 arguments 时，旧实现把它当 stale 删掉后
                // 静默执行新操作（cleanup confirm:false→true、move_track 二次
                // 移动、export/render 二次写盘）。约定是「同键只绑定同一组实参」：
                // 异参必须响亮冲突，且本次一位不动。
                let raw_key = call.idempotency_key().unwrap_or_default().to_owned();
                let data = serde_json::json!({
                    "reason": "idempotencyKeyConflict",
                    "tool": call.tool.name,
                    "idempotencyKey": raw_key,
                    "firstArgsFingerprint": cached.args_fingerprint.as_str(),
                    "thisArgsFingerprint": args_fingerprint.as_str(),
                    "hint": "同一 idempotencyKey 已用于另一组 arguments，本次未执行任何操作；要执行新操作请换一个新的 idempotencyKey，完全相同的重试才会回放首次结果",
                    "nextStep": {
                        "action": "换新的 idempotencyKey 重新发起这次调用；不要复用旧 key 改参数",
                    },
                });
                let value = serde_json::json!({
                    "status": "error",
                    "error": {
                        "code": "CONFLICT",
                        "message": "idempotencyKey 冲突：同一 key 已绑定不同的 arguments，本次调用未执行（工程未改）；换新 key 再试",
                        "data": data,
                    },
                });
                let enriched = crate::recovery::enrich_tool_value(value, call, &self.domain);
                return (
                    200,
                    Ok(wrap_mcp_call_result(
                        enriched,
                        call.tool.name,
                        self.locale(),
                    )),
                );
            }
            // T-FIX-2021123 (ISS-MYC52QHX-948DAF)：`yeban_save_project`
            // 是状态同步而非一次性副作用——同键同参命中缓存时先核当前
            // 真值（dirty、内存 digest、磁盘字节与产物指纹）。期间有新
            // 编辑或磁盘已被其它保存推进时，旧回执的 `saved:true` 就是
            // 假成功：响亮冲突并披露 dirty 未写，本次零落盘；要保存当前
            // 状态须换新 key 或不带 key。跨进程水合的条目同口径核验，
            // 不得凭持久化日志命中与磁盘不符的旧回执。
            if call.tool.name == "yeban_save_project"
                && let Some(cached) = self.idempotency.get(&key)
                && cached.active_path == self.domain.active_path().map(Path::to_path_buf)
                && let Some(conflict) = save_replay_stale_conflict(
                    cached,
                    &self.domain,
                    call.idempotency_key().unwrap_or_default(),
                )
            {
                let enriched = crate::recovery::enrich_tool_value(conflict, call, &self.domain);
                return (
                    200,
                    Ok(wrap_mcp_call_result(
                        enriched,
                        call.tool.name,
                        self.locale(),
                    )),
                );
            }
            // T-FIX-2020680 (ISS-MYA8IP1Z-3D7A17)：同键同参永远回首次缓存，
            // 与中间状态无关。旧实现要求 `state_revision` 未变，任意中间
            // 编辑（另一条轨 mute、改名、merge/reject）都会让缓存失效并
            // 静默重新执行——重复建轨、覆盖新改名，且回执无 replay 披露。
            // 要执行新操作必须换新 key（异参已在上方响亮冲突）。仍保留的
            // 失效条件只有跨工程（active_path 不同）与产物文件已被删除；
            // `yeban_save_project` 另有上方 T-FIX-2021123 的真值核验。
            let valid_hit = self.idempotency.get(&key).is_some_and(|cached| {
                cached.args_fingerprint == args_fingerprint
                    && cached.active_path == self.domain.active_path().map(Path::to_path_buf)
                    && if cached_render_start_id(cached).is_some() {
                        render_start_replay_output_valid(cached, &self.domain)
                    } else {
                        cached_outputs_valid(cached)
                    }
            });
            if valid_hit {
                let current_state = replay_current_state(&self.domain);
                if let Some(cached) = self.idempotency.get(&key) {
                    self.replayed += 1;
                    let id = request.response_id();
                    let status = cached.http_status;
                    let state_changed = cached.state_revision != self.domain.state_revision();
                    let refreshed = refreshed_render_start_result(cached, &self.domain);
                    let replay = replay_value(
                        cached,
                        refreshed.as_ref(),
                        id,
                        state_changed,
                        call.tool.name == "yeban_save_project",
                        &current_state,
                    );
                    self.touch_idempotent(&key);
                    return (status, Ok(replay));
                }
            } else if let Some(stale) = self.idempotency.remove(&key) {
                self.idempotency_bytes = self.idempotency_bytes.saturating_sub(stale.bytes);
            }
        }
        let digest_before = if idempotency_key.is_some() {
            self.domain.project_digest()
        } else {
            None
        };
        let payload = match domain::execute(&mut self.domain, call) {
            Ok(value) => Ok(wrap_mcp_call_result(
                crate::recovery::enrich_tool_value(value, call, &self.domain),
                call.tool.name,
                self.locale(),
            )),
            Err(error) => Err(crate::recovery::enrich_impl_error(error, call)),
        };
        let status = match &payload {
            Ok(_) => 200,
            Err(error) => http_status_for(error),
        };
        if let Some(key) = idempotency_key
            && !is_error_outcome(&payload)
            && !is_effectively_read_only(call, payload.as_ref().ok())
        {
            let response = match &payload {
                Ok(result) => Response::success(request.response_id(), result.clone()),
                Err(error) => Response::failure(request.response_id(), error.clone()),
            };
            let output_paths = payload
                .as_ref()
                .ok()
                .map(|value| extract_output_paths(call, value))
                .unwrap_or_default();
            let output_fingerprints = fingerprint_output_paths(&output_paths);
            let key_len = key.len();
            let outcome = CachedOutcome::from_response(
                status,
                &response,
                0,
                key_len,
                self.domain.state_revision(),
                self.domain.active_path().map(Path::to_path_buf),
                args_fingerprint,
                output_paths,
                output_fingerprints,
            );
            self.insert_idempotent_persisted(key, outcome, digest_before);
        }
        (status, payload)
    }
}

const MAX_PERSISTED_IDEMPOTENCY_ENTRIES: usize = 64;
const MAX_PERSISTED_IDEMPOTENCY_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct PersistedOutcome {
    http_status: u16,
    result: Value,
    args_fingerprint: String,
    project_digest: String,
    #[serde(default)]
    project_digest_before: String,
    #[serde(default)]
    project_digest_after: String,
    #[serde(default)]
    file_fingerprint: String,
    output_paths: Vec<PathBuf>,
    #[serde(default)]
    output_fingerprints: Vec<OutputFingerprint>,
    seq: u64,
}

fn file_content_fingerprint(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = yeban_model::AssetHasher::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return None,
        }
    }
    Some(hasher.finalize().as_str().to_owned())
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct PersistedJournal {
    entries: BTreeMap<String, PersistedOutcome>,
}

fn idempotency_journal_path(active_path: &Path) -> PathBuf {
    let canonical = active_path
        .canonicalize()
        .unwrap_or_else(|_| active_path.to_path_buf());
    let key = canonical.to_string_lossy();
    let hash = yeban_model::AssetHash::of_bytes(key.as_bytes());
    std::env::temp_dir()
        .join("yeban-mcp-idempotency")
        .join(format!("{}.json", hash.as_str()))
}

fn project_idempotency_scope(domain: &Domain) -> String {
    let Some(project) = domain.active_project() else {
        return "no-active-project".to_owned();
    };
    let path = domain
        .active_path()
        .map(|path| {
            path.canonicalize()
                .unwrap_or_else(|_| path.to_path_buf())
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_default();
    format!("{}@{path}", project.id.to_canonical_string())
}

/// 幂等缓存的**作用域键**：`<工具名>:<当前工程身份>:<idempotencyKey>`。
/// 工程身份取活跃工程 `project.id`，同键在另一工程视为全新键（不冲突、不回放旧工程结果）。
fn scoped_idempotency_key(call: &ToolCall, project_scope: &str) -> Option<String> {
    // 同步 `yeban_render_master` 与异步 `yeban_render_master_start` 是同一渲染
    // 构建的两个入口：共用幂等命名空间，同键同参跨入口重放、同键异参响亮冲突，
    // 避免客户端超时后改用另一入口重试时静默二次渲染/并发写同一路径。
    let tool = match call.tool.name {
        "yeban_render_master" | "yeban_render_master_start" => "yeban_render_master",
        other => other,
    };
    call.idempotency_key()
        .map(|key| format!("{tool}:{project_scope}:{key}"))
}

/// 是否为只读调用（只读工具永不进幂等缓存，避免状态变更后返回陈旧快照）。
fn is_effectively_read_only(call: &ToolCall, result: Option<&Value>) -> bool {
    // T-FIX-2020331: audition is cacheable whether or not `outputPath` is
    // given, so an explicit `idempotencyKey` is honoured (replay / conflict)
    // instead of being silently ignored on the no-outputPath path. Without a
    // key nothing is cached (`scoped_idempotency_key` returns `None`), so
    // plain auditions still render fresh every time.
    if call.tool.name == "yeban_audition_proposal" {
        return false;
    }
    if call.tool.side_effect == crate::tools::SideEffect::ReadOnly {
        return true;
    }
    if let Some(value) = result {
        if value
            .get("data")
            .and_then(|d| d.get("readOnly"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            return true;
        }
        if value
            .get("data")
            .and_then(|d| d.get("mode"))
            .and_then(Value::as_str)
            == Some("read")
        {
            return true;
        }
    }
    false
}

/// 是否为错误结果（失败响应绝不进幂等缓存，防止错误被重放成顶层成功信封）。
fn is_error_outcome(payload: &Result<Value, ErrorObject>) -> bool {
    match payload {
        Err(_) => true,
        Ok(value) => {
            value.get("isError").and_then(Value::as_bool) == Some(true)
                || value.get("status").and_then(Value::as_str) == Some("error")
        }
    }
}

/// 领域实参的规范 JSON 指纹（`serde_json::Map` 在无 `preserve_order` 时键有序）。
///
/// ISS-MYA3O4TR-CC6AE3：仅对 schema/执行已声明等价的形式做规范化，保证
/// retry 重新拼参（如 `trackIds` 顺序/重复、render 区间等价写法）命中同一
/// 幂等缓存，而不是响亮冲突后重渲；未声明等价的工具/实参保持逐字节原样。
fn canonical_args_fingerprint(call: &ToolCall, domain: &Domain) -> String {
    let mut arguments = call.domain_arguments();
    match call.tool.name {
        "yeban_export_stems" => normalize_export_stems_fingerprint_arguments(&mut arguments),
        "yeban_render_master" | "yeban_render_master_start" => {
            if let Some(project) = domain.active_project() {
                normalize_render_fingerprint_arguments(&mut arguments, project);
            }
        }
        _ => {}
    }
    serde_json::to_string(&arguments).unwrap_or_default()
}

/// `yeban_export_stems.trackIds` schema 声明「顺序无关, 重复会被去重」，执行也去重；
/// 指纹按排序去重后的集合计算。仅全部为字符串的非空数组参与规范化（坏参不缓存）。
fn normalize_export_stems_fingerprint_arguments(arguments: &mut Map<String, Value>) {
    let Some(Value::Array(items)) = arguments.get_mut("trackIds") else {
        return;
    };
    if items.is_empty() || !items.iter().all(Value::is_string) {
        return;
    }
    let mut track_ids: Vec<String> = items
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    track_ids.sort_unstable();
    track_ids.dedup();
    *items = track_ids.into_iter().map(Value::String).collect();
}

/// 渲染区间等价形式归一：`startTick:0` 与省略等价；tick 区间与显式
/// `frames`/`durationSeconds` 在没有可区分的语义差时按实际输出帧窗口
/// `[startFrame, endFrame)` 表示（用当前工程 tempo/sampleRate 换算，
/// 复用 `render::validate_with_sample_rate` 的唯一参数解析口径）。
/// 参数解析失败（坏参不会进入幂等缓存）或无法确定区间窗口时保持原样。
fn normalize_render_fingerprint_arguments(
    arguments: &mut Map<String, Value>,
    project: &yeban_model::YebanProjectV1,
) {
    let Ok(request) =
        crate::domain::render::validate_with_sample_rate(arguments, Some(project.sample_rate()))
    else {
        return;
    };
    let tempo = project.tempo();
    let sample_rate = request.sample_rate.hz();
    let frames_at = |tick: u64| {
        tempo
            .frames_at_tick(tick, yeban_model::PPQ, sample_rate)
            .unwrap_or(0)
    };
    let start_frame = request.start_tick.map_or(0, frames_at);
    let end_frame = match (request.end_tick, request.frames) {
        (Some(end_tick), _) => frames_at(end_tick),
        (None, Some(frames)) => frames,
        (None, None) => return,
    };
    for field in ["startTick", "endTick", "frames", "durationSeconds"] {
        arguments.remove(field);
    }
    arguments.insert(
        "canonicalRenderWindowFrames".to_owned(),
        serde_json::json!([start_frame, end_frame]),
    );
}

/// 从成功响应中提取落盘产物路径（重放前核验仍在盘上）。
fn extract_output_paths(call: &ToolCall, value: &Value) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let is_disk_tool = call.tool.side_effect == crate::tools::SideEffect::Disk
        || call.tool.name == "yeban_open_project"
        || call.tool.name == "yeban_save_project"
        || (call.tool.name == "yeban_audition_proposal"
            && call.arguments.contains_key("outputPath"));
    if !is_disk_tool {
        return paths;
    }
    let Some(data) = value.get("data").and_then(Value::as_object) else {
        return paths;
    };
    fn collect_path_like(value: &Value, paths: &mut Vec<PathBuf>) {
        match value {
            Value::Object(map) => {
                for (key, item) in map {
                    let lower = key.to_ascii_lowercase();
                    if (lower.ends_with("path") || lower.ends_with("dir") || lower == "outdir")
                        && let Some(text) = item.as_str()
                        && !text.is_empty()
                    {
                        paths.push(PathBuf::from(text));
                    }
                    collect_path_like(item, paths);
                }
            }
            Value::Array(items) => {
                for item in items {
                    collect_path_like(item, paths);
                }
            }
            _ => {}
        }
    }
    collect_path_like(&Value::Object(data.clone()), &mut paths);
    for key in ["files", "stems"] {
        if let Some(items) = data.get(key).and_then(Value::as_array) {
            for item in items {
                if let Some(p) = item.get("path").and_then(Value::as_str)
                    && !p.is_empty()
                {
                    paths.push(PathBuf::from(p));
                }
            }
        }
    }
    // 异步任务（如 `yeban_render_master_start`）的回执会带目标路径但文件在任务
    // 完成前尚不存在；此时若把该路径登记为已落盘产物，重放前的存在性核验会
    // 判定缓存失效并再次执行，导致同键并发起第二个后台任务写同一路径。
    paths.retain(|path| path.symlink_metadata().is_ok());
    paths.sort();
    paths.dedup();
    paths
}

/// 对落盘产物计算内容指纹：文件按字节哈希，目录递归按相对路径+字节哈希。
fn fingerprint_output_paths(paths: &[PathBuf]) -> Vec<OutputFingerprint> {
    paths
        .iter()
        .filter_map(|path| {
            output_tree_fingerprint(path).map(|digest| OutputFingerprint {
                path: path.clone(),
                digest,
            })
        })
        .collect()
}

fn output_tree_fingerprint(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.is_dir() {
        let mut entries: Vec<(String, String)> = Vec::new();
        collect_directory_fingerprints(path, path, &mut entries)?;
        let encoded = serde_json::to_string(&entries).ok()?;
        let mut hasher = yeban_model::AssetHasher::new();
        hasher.update(encoded.as_bytes());
        Some(format!("dir:{}", hasher.finalize().as_str()))
    } else {
        Some(format!("file:{}", file_content_fingerprint(path)?))
    }
}

fn collect_directory_fingerprints(
    root: &Path,
    dir: &Path,
    entries: &mut Vec<(String, String)>,
) -> Option<()> {
    let mut children: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    children.sort();
    for path in children {
        let relative = path
            .strip_prefix(root)
            .ok()?
            .to_string_lossy()
            .replace('\\', "/");
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if meta.is_dir() {
            entries.push((format!("{relative}/"), String::new()));
            collect_directory_fingerprints(root, &path, entries)?;
        } else {
            entries.push((relative, file_content_fingerprint(&path)?));
        }
    }
    Some(())
}

/// 缓存条目落盘产物与首次执行时逐字节一致且全在盘上（含目录内文件）。
fn cached_outputs_valid(cached: &CachedOutcome) -> bool {
    if cached.output_paths.len() != cached.output_fingerprints.len() {
        return false;
    }
    cached.output_fingerprints.iter().all(|fingerprint| {
        cached.output_paths.contains(&fingerprint.path)
            && output_tree_fingerprint(&fingerprint.path).as_deref()
                == Some(fingerprint.digest.as_str())
    })
}

/// 异步 start 回执的身份标记；同步渲染回执没有该 `statusTool` 字段。
fn cached_render_start_id(cached: &CachedOutcome) -> Option<&str> {
    let data = cached.result.as_ref()?.get("data")?;
    if data.get("statusTool").and_then(Value::as_str) != Some("yeban_render_master_status") {
        return None;
    }
    data.get("renderId").and_then(Value::as_str)
}

/// 异步 start 重放时把 `state`/`phase` 更新为任务当前真实状态，
/// 避免已完成的任务在重放信封里仍被描述为 `rendering`。
fn refreshed_render_start_result(cached: &CachedOutcome, domain: &Domain) -> Option<Value> {
    let render_id = cached_render_start_id(cached)?;
    let task = domain.render_tasks().get(render_id)?;
    let snapshot = crate::domain::render_task::lock(&task).snapshot();
    let mut data = cached.result.as_ref()?.get("data")?.as_object()?.clone();
    data.insert("state".to_owned(), snapshot.get("state")?.clone());
    data.insert("phase".to_owned(), snapshot.get("phase")?.clone());
    let raw = crate::tools::ToolResponse::success(Value::Object(data)).to_value();
    Some(wrap_mcp_call_result(
        raw,
        "yeban_render_master_start",
        domain.locale(),
    ))
}

/// 异步渲染启动回执的幂等重放有效性：任务仍在渲染 ⇒ 合并；已完成 ⇒ 产出文件
/// 必须仍在盘上且内容哈希与完成回执一致；失败/任务缺失 ⇒ 不放行重放。
fn render_start_replay_output_valid(cached: &CachedOutcome, domain: &Domain) -> bool {
    let Some(render_id) = cached_render_start_id(cached) else {
        return false;
    };
    let Some(task) = domain.render_tasks().get(render_id) else {
        return false;
    };
    let snapshot = crate::domain::render_task::lock(&task).snapshot();
    match snapshot.get("state").and_then(Value::as_str) {
        Some("rendering") => true,
        Some("done") => {
            let Some(result) = snapshot.get("result") else {
                return false;
            };
            output_result_file_matches(result)
        }
        _ => false,
    }
}

/// 回执里的 `path` 与 `sha256` 必须同时对上盘上文件（没有 sha256 字段时只要求存在）。
fn output_result_file_matches(result: &Value) -> bool {
    let Some(path) = result.get("path").and_then(Value::as_str) else {
        return false;
    };
    let path = Path::new(path);
    if std::fs::symlink_metadata(path).is_err() {
        return false;
    }
    let Some(expected) = result.get("sha256").and_then(Value::as_str) else {
        return true;
    };
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut hasher = yeban_model::AssetHasher::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => hasher.update(&buffer[..read]),
            Err(_) => return false,
        }
    }
    hasher.finalize().as_str() == expected
}

/// T-FIX-2021123：`yeban_save_project` 同键同参命中缓存时，缓存回执
/// 与当前真值（dirty、内存 digest、磁盘字节、产物指纹）任一不符即
/// 返回响亮冲突值（披露 dirty 未写与新旧读数，本次零落盘）；全部
/// 一致时返回 `None`，由调用方走正常重放。缓存回执缺 digest/bytes
/// 读数（无法核验）同样按不符处理，绝不凭旧回执宣称已保存。
fn save_replay_stale_conflict(
    cached: &CachedOutcome,
    domain: &Domain,
    raw_key: &str,
) -> Option<Value> {
    let data = cached.result.as_ref().and_then(|result| result.get("data"));
    let cached_digest = data
        .and_then(|data| data.get("projectDigest"))
        .and_then(Value::as_str);
    let cached_bytes = data
        .and_then(|data| data.get("bytes"))
        .and_then(Value::as_u64);
    let cached_path = data
        .and_then(|data| data.get("path"))
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| domain.active_path().map(Path::to_path_buf));
    let disk_bytes = cached_path
        .as_deref()
        .and_then(|path| std::fs::metadata(path).ok())
        .map(|meta| meta.len());
    let current_digest = domain.project_digest();
    let dirty = domain.is_dirty();
    let stale = dirty
        || cached_digest.is_none()
        || cached_digest != current_digest.as_deref()
        || cached_bytes.is_none()
        || cached_bytes != disk_bytes
        || !cached_outputs_valid(cached);
    if !stale {
        return None;
    }
    let data = serde_json::json!({
        "reason": "idempotencyKeyConflict",
        "tool": "yeban_save_project",
        "idempotencyKey": raw_key,
        "replayed": true,
        "saved": false,
        "dirty": dirty,
        "path": cached_path.as_deref().map(|path| path.display().to_string()),
        "cachedProjectDigest": cached_digest,
        "currentProjectDigest": current_digest,
        "cachedBytes": cached_bytes,
        "diskBytes": disk_bytes,
        "hint": "同一 idempotencyKey 的首次保存回执已与当前状态不符（期间有未保存编辑，或磁盘已被其它保存推进）；本次未写盘，旧回执的 saved:true 不代表当前状态已保存。要保存当前状态请换一个新的 idempotencyKey 或不带 key 重新调用 yeban_save_project",
        "nextStep": {
            "action": "换新的 idempotencyKey 或不带 key 重新调用 yeban_save_project 保存当前状态；不要把旧回执当作当前已保存的证据",
        },
    });
    Some(serde_json::json!({
        "status": "error",
        "error": {
            "code": "CONFLICT",
            "message": "idempotencyKey 冲突：yeban_save_project 首次保存回执已过期（当前 dirty 或磁盘已推进），本次未写盘；换新 key 或不带 key 保存当前状态",
            "data": data,
        },
    }))
}

/// 幂等重放的返回值：契约 `ReplayedToolResponse` 信封（`replayed` +
/// `response`）之上，顶层原样镜像首次结果的全部字段
/// （`status`/`isError`/`data`/`content`/`structuredContent`）。
/// T-FIX-2020698：旧实现只留 `content`/`structuredContent`，成功重放
/// 顶层 `status`/`data` 全缺（`isError:false` 也被丢），丢首回执的
/// 客户端拿到文本成功却无 `proposalId`/`nextStep`，无法 merge/reject/
/// audition 自己的提案。重放必须与首次同形，只多两个标记字段。
/// T-FIX-2021133：幂等重放时附带的**当前工程状态摘要**（有界标量 +
/// 身份/摘要，不携带整份工程或列表）。undo/redo 改变模型后，旧编辑
/// 回执必须让调用方一眼看到真实状态（如摆放数已恢复），不能只回旧
/// success 的 `removedCount`。
fn replay_current_state(domain: &Domain) -> Value {
    let undo = domain.undo_display();
    let (track_count, placement_count) = domain.active_project().map_or((0, 0), |project| {
        (
            project.tracks.len(),
            project
                .tracks
                .values()
                .map(|track| track.clips.len())
                .sum::<usize>(),
        )
    });
    serde_json::json!({
        "stateRevision": domain.state_revision(),
        "snapshotRevision": domain.state_revision(),
        "historyCommits": domain.commit_count(),
        "dirty": domain.is_dirty(),
        "activePath": domain
            .save_target_path()
            .map_or(Value::Null, |path| Value::from(path.display().to_string())),
        "projectDigest": domain.project_digest(),
        "trackCount": track_count,
        "placementCount": placement_count,
        "undoable": undo.undoable,
        "canUndo": undo.can_undo,
        "canRedo": undo.can_redo,
    })
}

/// T-FIX-2021133：把重放/未生效/当前状态披露写进每个面向客户端的
/// 数据面（顶层、`data`、`structuredContent`），避免只读其中一面的
/// 客户端把缓存的旧 `removedCount`/`created=true` 误读为本次已生效。
/// `receipt_body` 为 true 时（保存回执，或状态已变的老编辑回执）连
/// `data`/`structuredContent` 本体也显式标重放；同状态普通重放保持
/// 首回执 `data`/`content` 逐字节等价（既有回放契约）。
fn mark_replay_surface(
    surface: &mut Map<String, Value>,
    state_changed: bool,
    current_state: &Value,
    receipt_body: bool,
) {
    if !receipt_body {
        return;
    }
    surface.insert("replayed".to_owned(), Value::from(true));
    surface.insert("applied".to_owned(), Value::from(false));
    surface.insert("currentState".to_owned(), current_state.clone());
    if state_changed {
        surface.insert(
            "stateChangedSinceFirstExecution".to_owned(),
            Value::from(true),
        );
    }
}

/// 幂等重放的返回值：契约 `ReplayedToolResponse` 信封（`replayed` +
/// `response`）之上，顶层原样镜像首次结果的全部字段
/// （`status`/`isError`/`data`/`content`/`structuredContent`）。
/// T-FIX-2020698：旧实现只留 `content`/`structuredContent`，成功重放
/// 顶层 `status`/`data` 全缺（`isError:false` 也被丢），丢首回执的
/// 客户端拿到文本成功却无 `proposalId`/`nextStep`，无法 merge/reject/
/// audition 自己的提案。重放必须与首次同形，只多两个标记字段。
/// T-FIX-2021123：保存回执重放时把 `replayed:true` 写进 `data` 与
/// `structuredContent` 并在文本摘要前缀标明——只读回执本体的客户端
/// 不得把缓存回执误读为本次保存。
/// T-FIX-2021133：所有重放统一标 `replayed=true` / `applied=false` 并附
/// `currentState` 摘要；首次执行后工程又被改过（含 undo/redo）时另标
/// `stateChangedSinceFirstExecution=true`，覆盖 `data`/`structuredContent`
/// 与文本摘要，绝不回一份看似普通 success 的旧编辑回执。
fn replay_value(
    cached: &CachedOutcome,
    refreshed_result: Option<&Value>,
    id: Id,
    state_changed: bool,
    mark_receipt_replayed: bool,
    current_state: &Value,
) -> Value {
    let mut replayed = cached.to_response(id);
    if let Some(updated) = refreshed_result {
        replayed.result = Some(updated.clone());
    }
    let mut map = Map::new();
    if let Some(Value::Object(result)) = refreshed_result.or(cached.result.as_ref()) {
        for (key, item) in result {
            map.insert(key.clone(), item.clone());
        }
    }
    let disclose_receipt_body = mark_receipt_replayed || state_changed;
    for field in ["data", "structuredContent"] {
        if let Some(Value::Object(object)) = map.get_mut(field) {
            mark_replay_surface(object, state_changed, current_state, disclose_receipt_body);
        }
    }
    if let Some(Value::Array(items)) = map.get_mut("content")
        && let Some(Value::Object(first)) = items.first_mut()
        && let Some(Value::String(text)) = first.get_mut("text")
    {
        if state_changed {
            let placement_count = current_state
                .get("placementCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            *text = format!(
                "replayed=true; applied=false; stateChangedSinceFirstExecution=true; currentState=placementCount={placement_count}; {text}"
            );
        } else if mark_receipt_replayed {
            *text = format!("replayed=true; {text}");
        }
    }
    mark_replay_surface(&mut map, state_changed, current_state, true);
    map.insert("response".to_owned(), replayed.to_value());
    Value::Object(map)
}

/// 把带内 [`ToolResponse`] 包成 MCP 规范的 `CallToolResult`。
const MAX_SUMMARY_FACTS: usize = 8;

/// 只取标量事实：对象与数组留在顶层 `data`，不进摘要与 `structuredContent`。
fn scalar_fact(value: &Value) -> Option<Value> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Some(value.clone()),
        _ => None,
    }
}

/// Warnings disclosed by a success payload: top-level `warnings`, or the
/// nested `preview.warnings` carried by a dryRun receipt (T-FIX-2020510).
fn response_warnings(data: &Map<String, Value>) -> Option<&Vec<Value>> {
    data.get("warnings")
        .and_then(Value::as_array)
        .filter(|warnings| !warnings.is_empty())
        .or_else(|| {
            data.get("preview")
                .and_then(|preview| preview.get("warnings"))
                .and_then(Value::as_array)
                .filter(|warnings| !warnings.is_empty())
        })
}

/// 从 `data` 派生紧凑键值事实：顶层标量 + `project` 的关键标量，逐字来自 `data`。
fn response_facts(value: &Value) -> Map<String, Value> {
    let mut facts = Map::new();
    if let Some(data) = value.get("data").and_then(Value::as_object) {
        // T-FIX-2020521: a positive lossTotal is a disclosure fact and must
        // survive the summary cap (import receipts otherwise fill all
        // slots with adopted* fields and hide the losses entirely).
        if let Some(loss_total) = data
            .get("lossTotal")
            .and_then(Value::as_u64)
            .filter(|total| *total > 0)
        {
            facts.insert("lossTotal".to_owned(), Value::from(loss_total));
        }
        // ISS-MYAF7961-1F6C85: positive placement-impact counts (destroyed
        // cues / removed / ripple-shifted placements) are disclosure facts
        // and must survive the summary cap.
        for key in [
            "destroyedCueCount",
            "removedPlacementCount",
            "shiftedPlacementCount",
        ] {
            if let Some(count) = data
                .get(key)
                .and_then(Value::as_u64)
                .filter(|count| *count > 0)
            {
                facts.insert(key.to_owned(), Value::from(count));
            }
        }
        // T-FIX-2021332 (ISS-MYCE78EL-E212C0): per-item batch placement
        // results are structured disclosure, not a scalar fact; promote
        // them (bounded at the source) so structuredContent-only clients
        // see placementId/success/cue/overlap identity instead of only
        // aggregate counts and comma-joined warningCodes.
        let results_source = data
            .get("placementResults")
            .filter(|results| results.as_array().is_some_and(|items| !items.is_empty()))
            .map(|results| (data, results))
            .or_else(|| {
                data.get("preview")
                    .and_then(Value::as_object)
                    .and_then(|preview| {
                        preview
                            .get("placementResults")
                            .filter(|results| {
                                results.as_array().is_some_and(|items| !items.is_empty())
                            })
                            .map(|results| (preview, results))
                    })
            });
        if let Some((source, results)) = results_source {
            facts.insert("placementResults".to_owned(), results.clone());
            for key in ["placementResultCount", "placementResultsTruncated"] {
                if let Some(value) = source.get(key) {
                    facts.insert(key.to_owned(), value.clone());
                }
            }
        }
        if let Some(warnings) = response_warnings(data) {
            facts.insert("warningCount".to_owned(), Value::from(warnings.len()));
            let codes: Vec<String> = warnings
                .iter()
                .filter_map(|w| {
                    w.get("code")
                        .or_else(|| w.get("kind"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .take(6)
                .collect();
            if !codes.is_empty() {
                facts.insert("warningCodes".to_owned(), Value::from(codes.join(",")));
            }
        }
        // T-FIX-2020657 (ISS-MYA75F3N-5FA926): a positive pending render
        // count is a disclosure fact (close/save/open receipts); it must
        // survive the summary cap so structuredContent-only clients see
        // that an async render keeps writing after close.
        if let Some(pending) = data.get("pendingRenders").and_then(Value::as_object)
            && let Some(count) = pending
                .get("count")
                .and_then(Value::as_u64)
                .filter(|count| *count > 0)
        {
            facts.insert("pendingRenderCount".to_owned(), Value::from(count));
            let ids: Vec<&str> = pending
                .get("renderIds")
                .and_then(Value::as_array)
                .map(|ids| ids.iter().filter_map(Value::as_str).take(8).collect())
                .unwrap_or_default();
            if !ids.is_empty() {
                facts.insert("pendingRenderIds".to_owned(), Value::from(ids.join(",")));
            }
        }
        // ISS-MYA9HZ44-E4A503: a positive pending-proposal count is a
        // disclosure fact (async render status/done, incl. proposals that
        // appeared after render start); it must survive the summary cap so
        // structuredContent-only clients do not read done as fully merged.
        if let Some(pending) = data.get("pendingProposals").and_then(Value::as_object)
            && let Some(count) = pending
                .get("count")
                .and_then(Value::as_u64)
                .filter(|count| *count > 0)
        {
            facts.insert("pendingProposalCount".to_owned(), Value::from(count));
        }
        if let Some(proposals) = data.get("proposals").and_then(Value::as_array)
            && !proposals.is_empty()
        {
            let ids: Vec<&str> = proposals
                .iter()
                .filter_map(|entry| entry.get("proposalId").and_then(Value::as_str))
                .take(8)
                .collect();
            if !ids.is_empty() {
                facts.insert("proposalIds".to_owned(), Value::from(ids.join(",")));
            }
        }
        // T-FIX-2020710: a positive restoredPendingCount (saved, then
        // merged/rejected unsaved; reopen resurrects) is a disclosure
        // fact and must survive the summary cap with its ids.
        if let Some(restored) = data
            .get("restoredPendingCount")
            .and_then(Value::as_u64)
            .filter(|count| *count > 0)
        {
            facts.insert("restoredPendingCount".to_owned(), Value::from(restored));
            let ids: Vec<&str> = data
                .get("restoredProposalIds")
                .and_then(Value::as_array)
                .map(|ids| ids.iter().filter_map(Value::as_str).take(8).collect())
                .unwrap_or_default();
            if !ids.is_empty() {
                facts.insert("restoredProposalIds".to_owned(), Value::from(ids.join(",")));
            }
        }
        // T-FIX-2020566 (ISS-MY9T57VT-676B4A)：异步 render status 的
        // 关键事实必须优先占位，不得被 8 标量上限挤掉——只读
        // structuredContent 的客户端靠 state 判终态、靠 path/sha256/
        // bytes 交付、靠 reasonCode 区分失败/取消。result/reason 是
        // 嵌套对象，其关键标量在此提升到顶层事实。
        for key in [
            "state",
            "renderId",
            "phase",
            "projectChangedDuringRender",
            "outputFileMatchesReceipt",
        ] {
            if let Some(scalar) = data.get(key).and_then(scalar_fact) {
                facts.insert(key.to_owned(), scalar);
            }
        }
        // T-FIX-2020813: result path/sha256/bytes and reasonCode are
        // prioritized disclosure facts like state/renderId above; the
        // generic 8-scalar cap must not squeeze them out when warnings
        // and pending-proposal facts compete (done receipt with warnings
        // lost path/sha256/bytes in structuredContent).
        if let Some(result) = data.get("result").and_then(Value::as_object) {
            for key in ["path", "sha256", "bytes"] {
                if let Some(scalar) = result.get(key).and_then(scalar_fact) {
                    facts.entry(key.to_owned()).or_insert(scalar);
                }
            }
        }
        if let Some(reason) = data.get("reason").and_then(Value::as_object)
            && let Some(code) = reason.get("code").and_then(scalar_fact)
        {
            facts.entry("reasonCode".to_owned()).or_insert(code);
        }
        for (key, item) in data {
            if facts.len() >= MAX_SUMMARY_FACTS {
                break;
            }
            if key == "projectDigest"
                // Zero/false restored bookkeeping stays in data /
                // structuredContent; it must not eat summary fact slots
                // (a positive count is already a prioritized fact).
                || matches!(
                    key.as_str(),
                    "restoredPendingCount"
                        | "restoredProposalIdsTruncated"
                        | "omittedRestoredProposalIdCount"
                        | "locale"
                        | "fallback"
                        | "fallbackLocale"
                        | "translationMissing"
                )
            {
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
    matches!(
        tool_name,
        "yeban_open_project"
            | "yeban_query_project"
            | "yeban_list_proposals"
            | "yeban_freeze_track"
    )
}

/// 统一 locale/回退披露（T-FIX-2020768 / T-FIX-2020776）：响应可能含未翻译
/// 的中文（非中文 locale）或英文 recovery（中文 locale）时，必须 truthful
/// 标注 fallback/fallbackLocale/translationMissing，不能静默假称 false/[]。
fn contains_cjk(text: &str) -> bool {
    text.chars()
        .any(|ch| matches!(ch as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF))
}

fn contains_kana(text: &str) -> bool {
    text.chars()
        .any(|ch| matches!(ch as u32, 0x3040..=0x30FF | 0x31F0..=0x31FF))
}

/// Simplified-Chinese-only characters that are not used by Japanese kanji:
/// catches Chinese suffixes appended to Japanese prose (T-FIX-2020823).
fn contains_simplified_only(text: &str) -> bool {
    const SIMPLIFIED_ONLY: &str = "这们说时为对开关过还进动发经现实维统处务误须调换样执绝该请让从无见证书据类结构单选项图标轨设备间长错败试验复删创载储导废弃确认询权乐节范围应答态总价变运输连续编辑组线补览读写录网络码减";
    text.chars().any(|ch| SIMPLIFIED_ONLY.contains(ch))
}

fn prose_needs_fallback(text: &str, locale: Locale) -> bool {
    match locale {
        Locale::ZhCn => {
            // 中文 locale 下 server-authored action/expected 不应退化为整句英文；
            // 至少两个英文词且足够长才判为英文 recovery，避免误伤 dryRun 等标识符。
            !contains_cjk(text)
                && text.chars().filter(char::is_ascii_alphabetic).count() >= 8
                && text.split_whitespace().count() >= 2
        }
        Locale::JaJp => {
            // Pure Chinese has no kana; mixed Japanese + Chinese suffix is caught by
            // characters that only exist in simplified Chinese.
            contains_cjk(text) && (!contains_kana(text) || contains_simplified_only(text))
        }
        _ => contains_cjk(text),
    }
}

fn collect_untranslated(value: &Value, locale: Locale, path: &str, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                let next = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                let prose_key = match key.as_str() {
                    "note" | "costNote" => true,
                    "action" => path.ends_with("nextStep"),
                    "reason" => true,
                    "detail" | "hint" | "message" | "expected" => {
                        path.contains("error")
                            || path.contains("warning")
                            || path.contains("warnings[")
                    }
                    _ => false,
                };
                if prose_key
                    && let Some(text) = item.as_str()
                    && prose_needs_fallback(text, locale)
                {
                    out.push(next.clone());
                }
                collect_untranslated(item, locale, &next, out);
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                collect_untranslated(item, locale, &format!("{path}[{index}]"), out);
            }
        }
        _ => {}
    }
}

fn insert_locale_disclosure(
    map: &mut Map<String, Value>,
    locale: Locale,
    fallback: bool,
    fallback_locale: Value,
    missing: &[String],
) {
    map.insert("locale".to_owned(), Value::from(locale.code()));
    map.insert("fallback".to_owned(), Value::Bool(fallback));
    map.insert("fallbackLocale".to_owned(), fallback_locale);
    map.insert(
        "translationMissing".to_owned(),
        Value::Array(missing.iter().cloned().map(Value::from).collect()),
    );
}

fn annotate_data_map(
    map: &mut Map<String, Value>,
    locale: Locale,
    fallback: bool,
    fb: &Value,
    missing: &[String],
) {
    insert_locale_disclosure(map, locale, fallback, fb.clone(), missing);
    // JSON-RPC error 形状里可能还嵌着 ToolResponse 的 error.data，一并披露。
    if let Some(nested) = map
        .get_mut("error")
        .and_then(|error| error.get_mut("data"))
        .and_then(Value::as_object_mut)
    {
        insert_locale_disclosure(nested, locale, fallback, fb.clone(), missing);
    }
}

fn annotate_value_locale(value: &mut Value, locale: Locale) {
    let mut missing = Vec::new();
    collect_untranslated(value, locale, "", &mut missing);
    missing.sort();
    missing.dedup();
    let fallback = !missing.is_empty();
    let fb = if fallback {
        Value::from(if locale == Locale::ZhCn {
            "en-US"
        } else {
            "zh-CN"
        })
    } else {
        Value::Null
    };
    if let Some(data) = value.get_mut("data").and_then(Value::as_object_mut) {
        annotate_data_map(data, locale, fallback, &fb, &missing);
    }
    if let Some(data) = value
        .get_mut("error")
        .and_then(|error| error.get_mut("data"))
        .and_then(Value::as_object_mut)
    {
        annotate_data_map(data, locale, fallback, &fb, &missing);
    }
}

fn annotate_error_locale(mut error: ErrorObject, locale: Locale) -> ErrorObject {
    let mut data = error
        .data
        .take()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let mut probe = data.clone();
    probe.insert("message".to_owned(), Value::from(error.message.clone()));
    let probe = serde_json::json!({ "error": { "data": Value::Object(probe), "message": error.message.clone() } });
    let mut missing = Vec::new();
    collect_untranslated(&probe, locale, "", &mut missing);
    missing.sort();
    missing.dedup();
    let fallback = !missing.is_empty();
    let fb = if fallback {
        Value::from(if locale == Locale::ZhCn {
            "en-US"
        } else {
            "zh-CN"
        })
    } else {
        Value::Null
    };
    annotate_data_map(&mut data, locale, fallback, &fb, &missing);
    error.with_data(Value::Object(data))
}

fn wrap_mcp_call_result(mut value: Value, tool_name: &str, locale: Locale) -> Value {
    const STRUCTURED_CONTENT_CAP_BYTES: usize = 16 * 1024;
    annotate_value_locale(&mut value, locale);
    let is_error = value.get("status").and_then(Value::as_str) == Some("error");
    let facts = if is_error {
        Map::new()
    } else {
        response_facts(&value)
    };
    let omitted_full_data_bytes: Option<usize> = if !is_error && carries_full_data(tool_name) {
        // Avoid duplicating huge `data` payloads (e.g. 20k-note clip_pool / full project)
        // inside `structuredContent`; mirror full `data` only when compact (<= 16 KiB).
        // T-FIX-2020517: the proposals entry array is the payload of
        // `yeban_list_proposals` and is bounded by the open-proposal cap,
        // so it mirrors in full; dropping it past a size cap would leave
        // only counts and no way to learn a pending proposal id.
        // ISS-MY53A5KP-DB037A: when a full-data tool's payload exceeds the cap
        // and only scalar facts remain, disclose the omission instead of
        // silently returning a tiny stub with success status.
        if tool_name != "yeban_list_proposals"
            && let Some(data) = value.get("data").filter(|data| data.is_object())
            && let Ok(bytes) = serde_json::to_vec(data)
            && bytes.len() > STRUCTURED_CONTENT_CAP_BYTES
        {
            Some(bytes.len())
        } else {
            None
        }
    } else {
        None
    };
    let mut summary = envelope_summary(&value, &facts);
    if let Some(bytes) = omitted_full_data_bytes {
        summary.push_str(&format!(
            "; structuredContent omitted (full data in result.data, dataBytes={bytes})"
        ));
    }
    let mut map = Map::new();
    map.insert(
        "content".to_owned(),
        Value::Array(vec![serde_json::json!({ "type": "text", "text": summary })]),
    );
    map.insert("isError".to_owned(), Value::Bool(is_error));
    if is_error
        && let Some(data) = value
            .get("error")
            .and_then(|error| error.get("data"))
            .cloned()
    {
        map.insert("data".to_owned(), data);
    }
    if !is_error {
        let structured = if let Some(bytes) = omitted_full_data_bytes {
            let mut stub = facts.clone();
            stub.insert("structuredContentOmitted".to_owned(), Value::Bool(true));
            stub.insert("fullDataLocation".to_owned(), Value::from("data"));
            stub.insert("dataBytes".to_owned(), Value::from(bytes));
            stub.insert(
                "structuredContentCapBytes".to_owned(),
                Value::from(STRUCTURED_CONTENT_CAP_BYTES),
            );
            Value::Object(stub)
        } else if carries_full_data(tool_name)
            && let Some(data) = value.get("data").filter(|data| data.is_object())
            && (tool_name == "yeban_list_proposals"
                || serde_json::to_vec(data)
                    .is_ok_and(|bytes| bytes.len() <= STRUCTURED_CONTENT_CAP_BYTES))
        {
            data.clone()
        } else {
            Value::Object(facts.clone())
        };
        let mut structured = structured;
        if let Some(object) = structured.as_object_mut() {
            for key in ["locale", "fallback", "fallbackLocale", "translationMissing"] {
                if let Some(value) = value.get("data").and_then(|data| data.get(key)).cloned() {
                    object.insert(key.to_owned(), value);
                }
            }
        }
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
        // T-FIX-2020813: renderId/state lead the summary so the 256-char
        // clip can never drop the render identity when warning facts
        // make the pair list long. Proposal ids lead for the same
        // reason (T-FIX-2020710 restored ids included).
        const LEAD_KEYS: [&str; 4] = ["renderId", "state", "proposalIds", "restoredProposalIds"];
        let mut pairs: Vec<String> = LEAD_KEYS
            .iter()
            .filter_map(|key| {
                facts
                    .get(*key)
                    .map(|item| format!("{key}={}", fact_text(item)))
            })
            .collect();
        pairs.extend(
            facts
                .iter()
                .filter(|(key, _)| {
                    !LEAD_KEYS.contains(&key.as_str()) && key.as_str() != "placementResults"
                })
                .map(|(key, item)| format!("{key}={}", fact_text(item))),
        );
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
            let warn_suffix = value
                .get("data")
                .and_then(Value::as_object)
                .and_then(response_warnings)
                .map(|ws| {
                    let codes: Vec<&str> = ws
                        .iter()
                        .filter_map(|w| w.get("code").and_then(Value::as_str))
                        .take(4)
                        .collect();
                    if codes.is_empty() {
                        format!(" ⚠ warnings({})", ws.len())
                    } else {
                        format!(" ⚠ warnings({}): {}", ws.len(), codes.join(","))
                    }
                })
                .unwrap_or_default();
            let summary = format!("success: {}{warn_suffix}", pairs.join(", "));
            if summary.len() < 256 {
                return summary;
            }
            // Preserve the warning suffix even when clipping long fact lists.
            let budget = 255usize.saturating_sub(warn_suffix.len());
            let mut clipped = String::new();
            for ch in format!("success: {}", pairs.join(", ")).chars() {
                if clipped.len() + ch.len_utf8() > budget {
                    break;
                }
                clipped.push(ch);
            }
            clipped.push_str(&warn_suffix);
            clipped
        }
    }
}

/// `dryRun` 回显实参的体积上限（序列化字符数）。与 `nextStep` / `received`
/// 的回显上限同口径：单值超限时替换为披露摘要（不静默丢弃、不回显整份）。
const MAX_DRY_RUN_ARGUMENT_ECHO_CHARS: usize = 4096;

/// 有界化 `dryRun` 回执里的 `arguments` 实参回显：任何单个参数值超过
/// [`MAX_DRY_RUN_ARGUMENT_ECHO_CHARS`] 时换成 `{truncated, itemCount?, keyCount?, receivedChars}`
/// 摘要并返回被截断的键名（调用方另披露 `argumentsTruncated`）。
fn bounded_dry_run_arguments(call: &ToolCall) -> (Map<String, Value>, Vec<String>) {
    let mut arguments = call.domain_arguments();
    let mut truncated = Vec::new();
    for (key, value) in &mut arguments {
        let serialized_len = value.to_string().len();
        if serialized_len <= MAX_DRY_RUN_ARGUMENT_ECHO_CHARS {
            continue;
        }
        let summary = match value {
            Value::Array(items) => serde_json::json!({
                "truncated": true,
                "itemCount": items.len(),
                "receivedChars": serialized_len,
            }),
            Value::Object(map) => serde_json::json!({
                "truncated": true,
                "keyCount": map.len(),
                "receivedChars": serialized_len,
            }),
            Value::String(text) => serde_json::json!({
                "truncated": true,
                "receivedChars": text.chars().count(),
            }),
            _ => serde_json::json!({
                "truncated": true,
                "receivedChars": serialized_len,
            }),
        };
        *value = summary;
        truncated.push(key.clone());
    }
    (arguments, truncated)
}

/// `dryRun` 的结果：`ToolResponse` 形状（`status: success`），`data` 说明"将要做什么"。
fn dry_run_result(domain: &Domain, call: &ToolCall) -> Result<Value, ErrorObject> {
    let preview = match domain::preview(domain, call) {
        Ok(preview) => preview,
        Err(fault) => return fault.into_result(),
    };
    let (arguments, truncated_arguments) = bounded_dry_run_arguments(call);
    let mut data = Map::new();
    data.insert(DRY_RUN_FLAG.to_owned(), Value::from(true));
    data.insert("tool".to_owned(), Value::from(call.tool.name));
    data.insert("specId".to_owned(), Value::from(call.tool.spec_id));
    let effective_read_only = preview.get("readOnly").and_then(Value::as_bool) == Some(true);
    let preview_is_noop = preview.get("wouldApply").and_then(Value::as_bool) == Some(false)
        || preview.get("wouldSkip").and_then(Value::as_bool) == Some(true)
        || preview.get("alreadyMerged").and_then(Value::as_bool) == Some(true);
    data.insert(
        "sideEffect".to_owned(),
        Value::from(if effective_read_only {
            "none"
        } else {
            call.tool.side_effect.as_str()
        }),
    );
    data.insert(
        "wouldChangeState".to_owned(),
        Value::from(
            !effective_read_only && !preview_is_noop && call.tool.side_effect.is_side_effecting(),
        ),
    );
    data.insert(
        "requiredScope".to_owned(),
        Value::from(call.tool.scope.as_str()),
    );
    data.insert("arguments".to_owned(), Value::Object(arguments));
    if !truncated_arguments.is_empty() {
        data.insert("argumentsTruncated".to_owned(), Value::Bool(true));
        data.insert(
            "argumentsTruncatedKeys".to_owned(),
            Value::Array(truncated_arguments.into_iter().map(Value::from).collect()),
        );
    }
    data.insert("stateUnchanged".to_owned(), Value::from(true));
    // T-FIX-2021318 / ISS-MYCCL21W-C99D58: a batch render preview with any
    // failed item mirrors the real apply (top-level error carrying the
    // per-item results), never status=success with
    // wouldChangeState=true while preview.ok is false.
    // wouldChangeState reflects whether any item would actually write.
    let batch_failure = if preview.get("batch").and_then(Value::as_bool) == Some(true)
        && preview.get("ok").and_then(Value::as_bool) == Some(false)
    {
        let summary = preview.get("batchSummary");
        let succeeded = summary
            .and_then(|summary| summary.get("succeeded"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let failed = summary
            .and_then(|summary| summary.get("failed"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let first = preview
            .get("outputs")
            .and_then(Value::as_array)
            .and_then(|outputs| {
                outputs
                    .iter()
                    .find(|entry| entry.get("success").and_then(Value::as_bool) != Some(true))
            });
        let code = first
            .and_then(|entry| entry.pointer("/error/code"))
            .and_then(Value::as_str)
            .and_then(|code| {
                tools::ErrorCode::ALL
                    .iter()
                    .copied()
                    .find(|candidate| candidate.as_str() == code)
            })
            .unwrap_or(tools::ErrorCode::RenderFailed);
        let first_index = first
            .and_then(|entry| entry.get("index"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let first_message = first
            .and_then(|entry| entry.pointer("/error/message"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        Some((code, succeeded, failed, first_index, first_message))
    } else {
        None
    };
    data.insert("preview".to_owned(), preview);
    if let Some((code, succeeded, failed, first_index, first_message)) = batch_failure {
        data.insert("wouldChangeState".to_owned(), Value::from(succeeded > 0));
        let requested = succeeded + failed;
        return Ok(crate::tools::ToolResponse::Failure {
            code,
            message: format!(
                "批量渲染 dryRun 预览 {requested} 项：{succeeded} 项可落盘，{failed} 项将失败（首个失败第 {first_index} 项：{first_message}）；逐项结果见 data.preview.outputs[]，本次未写任何文件"
            ),
            data: Some(Value::Object(data)),
        }
        .to_value());
    }
    Ok(crate::tools::ToolResponse::success(Value::Object(data)).to_value())
}

/// 给 JSON-RPC 错误补上**与领域错误同形**的统一 error 对象。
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

#[cfg(test)]
mod replay_output_hash_tests {
    use super::output_result_file_matches;
    use serde_json::json;

    #[test]
    fn completed_output_must_match_recorded_sha256() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-replay-output-hash-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("master.wav");
        std::fs::write(&path, b"original-bytes").expect("write");
        let hash = yeban_model::AssetHash::of_bytes(b"original-bytes")
            .as_str()
            .to_owned();
        let result = json!({"path": path.display().to_string(), "sha256": hash});
        assert!(output_result_file_matches(&result), "原文件应通过哈希校验");

        std::fs::write(&path, b"tampered-bytes").expect("overwrite");
        assert!(
            !output_result_file_matches(&result),
            "盘上内容被改写后，同键重放不得假报成功"
        );
        std::fs::remove_file(&path).expect("remove");
        assert!(
            !output_result_file_matches(&result),
            "产出被删后不得假报成功"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod t2020566_tests {
    use super::*;

    #[test]
    fn render_status_facts_survive_summary_cap() {
        // ISS-MY9T57VT-676B4A: structuredContent facts for a done async
        // render must carry state + result path/sha256/bytes.
        let value = serde_json::json!({
            "status": "success",
            "data": {
                "renderId": "r1",
                "state": "done",
                "phase": "done",
                "startedAtMs": 1,
                "updatedAtMs": 2,
                "statusTool": "yeban_render_master_status",
                "resultSlim": true,
                "resultCharsFull": 12345,
                "resultHint": "hint",
                "projectChangedDuringRender": false,
                "outputFileMatchesReceipt": true,
                "result": {"path": "/tmp/a.wav", "sha256": "abc", "bytes": 42}
            }
        });
        let facts = response_facts(&value);
        assert_eq!(facts["state"], serde_json::json!("done"));
        assert_eq!(facts["path"], serde_json::json!("/tmp/a.wav"));
        assert_eq!(facts["sha256"], serde_json::json!("abc"));
        assert_eq!(facts["bytes"], serde_json::json!(42));
        // Failed/cancelled: reasonCode must surface.
        let failed = serde_json::json!({
            "status": "success",
            "data": {
                "renderId": "r2", "state": "cancelled", "phase": "cancelled",
                "startedAtMs": 1, "updatedAtMs": 2,
                "statusTool": "yeban_render_master_status",
                "reason": {"code": "RENDER_CANCELLED", "message": "x"}
            }
        });
        let facts = response_facts(&failed);
        assert_eq!(facts["state"], serde_json::json!("cancelled"));
        assert_eq!(facts["reasonCode"], serde_json::json!("RENDER_CANCELLED"));
    }

    #[test]
    fn pending_render_facts_survive_summary_cap() {
        // T-FIX-2020657 (ISS-MYA75F3N-5FA926): a close receipt with an
        // in-flight async render must surface pendingRenderCount/Ids and
        // the pendingRenders warning kind in structuredContent facts,
        // not be squeezed out by the 8-scalar cap.
        let value = serde_json::json!({
            "status": "success",
            "data": {
                "closed": true,
                "path": "/tmp/proj.yeban",
                "saveFirst": false,
                "saved": false,
                "saveSkipped": false,
                "releasedLock": true,
                "releasedLockFile": "/tmp/proj.yeban.lock",
                "commitCount": 3,
                "historyReleased": true,
                "frozenTrackCount": 0,
                "dirty": false,
                "warnings": [{
                    "kind": "pendingRenders",
                    "count": 1,
                    "renderIds": ["r-pending"],
                    "message": "x"
                }],
                "pendingRenders": {
                    "count": 1,
                    "renderIds": ["r-pending"],
                    "renders": [],
                    "persisted": false,
                    "recoverableAfterRestart": false,
                    "note": "x"
                }
            }
        });
        let facts = response_facts(&value);
        assert_eq!(facts["pendingRenderCount"], serde_json::json!(1));
        assert_eq!(facts["pendingRenderIds"], serde_json::json!("r-pending"));
        assert_eq!(facts["warningCount"], serde_json::json!(1));
        assert_eq!(facts["warningCodes"], serde_json::json!("pendingRenders"));
    }

    #[test]
    fn oversized_query_structured_content_discloses_omission() {
        let mut tracks = serde_json::Map::new();
        for index in 0..16 {
            tracks.insert(
                format!("track-{index:02}"),
                serde_json::json!({
                    "id": format!("track-{index:02}"),
                    "name": "x".repeat(1200),
                    "kind": "Midi",
                }),
            );
        }
        let data = serde_json::json!({"project": {"tracks": tracks}, "snapshotRevision": 7});
        let value = serde_json::json!({"status": "success", "data": data});
        let wrapped = wrap_mcp_call_result(value.clone(), "yeban_query_project", Locale::ZhCn);
        let structured = &wrapped["structuredContent"];
        assert_eq!(structured["structuredContentOmitted"], true, "{wrapped}");
        assert_eq!(structured["fullDataLocation"], "data", "{wrapped}");
        assert_eq!(
            structured["structuredContentCapBytes"],
            16 * 1024,
            "{wrapped}"
        );
        assert!(
            structured["dataBytes"].as_u64().unwrap_or(0) > 16 * 1024,
            "{wrapped}"
        );
        assert!(
            wrapped["content"][0]["text"]
                .as_str()
                .unwrap_or("")
                .contains("structuredContent omitted"),
            "{wrapped}"
        );
        assert_eq!(
            wrapped["data"]["project"], value["data"]["project"],
            "full data must remain available"
        );
        assert_eq!(
            wrapped["data"]["snapshotRevision"], value["data"]["snapshotRevision"],
            "full data must remain available"
        );
        assert_eq!(
            wrapped["data"]["project"]["tracks"]
                .as_object()
                .map(|map| map.len()),
            Some(16),
            "full tracks must remain in result.data: {wrapped}"
        );

        // Under the cap: full data is mirrored normally without omission keys.
        let small = serde_json::json!({
            "status": "success",
            "data": {"project": {"tracks": {"only": {"id": "only"}}}}
        });
        let small_wrapped =
            wrap_mcp_call_result(small.clone(), "yeban_query_project", Locale::ZhCn);
        assert_eq!(
            small_wrapped["structuredContent"]["project"],
            small["data"]["project"]
        );
        assert!(
            small_wrapped["structuredContent"]
                .get("structuredContentOmitted")
                .is_none()
        );
    }
}
