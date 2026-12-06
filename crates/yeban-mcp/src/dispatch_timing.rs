//! MCP 分发计时（T-FIX-2006632，延迟治理第一期）：统一计时、逐工具分位统计、
//! 超预算响亮日志、随会话落盘。
//!
//! # 只加测量，不改行为
//!
//! 本模块只记录耗时，不改变任何工具的请求、响应与错误语义：
//! 计时发生在分发路径内（[`crate::dispatch::Dispatcher`]），
//! 超预算时只往 stderr 写一行响亮日志，不动响应本体。
//!
//! # 计时口径
//!
//! - 每工具一条样本序列：一次 `tools/call`（含 `dryRun` 短路与幂等重放，
//!   它们同样是真实的分发工作）记一个样本；样本是调用在分发层的耗时
//!   （scope 检查 → 执行 → 响应组装），不含传输层把响应行写出到
//!   stdio/HTTP 的时间（那段在库外，量不到也不归本模块管）。
//! - 分位用 **nearest-rank** 法：排序后取第 `ceil(p/100 * n)` 个最小值
//!   （1-based）；样本数不足时分位就是已有样本的分位，不插值、不外推。
//! - 每工具最多保留 [`MAX_SAMPLES_PER_TOOL`] 个样本，超限按 FIFO 淘汰最旧样本
//!   （有界内存；台账只承诺“最近窗口”，不承诺全量历史）。
//!
//! # 台账格式（与 UI 延迟台账共用同一格式）
//!
//! UI 侧的机器可读台账行已有先例：`yeban-engine/src/latency.rs` 的
//! `BENCH baseline=005 label=… verdict=…` 行、
//! `yeban-app/src/test_port_adapter.rs` 的
//! `BASELINE-003 … p50=…ms p99=…ms max=…ms` 行。
//! MCP 台账行沿用同一字段风格（见 [`ledger_line`]）：
//!
//! ```text
//! MCP-DISPATCH tool=<工具名> category=<类别> n=<样本数>
//!   p50=<毫秒> p95=<毫秒> p99=<毫秒> max=<毫秒>
//!   budget_p95_ms=<预算> budget_p99_ms=<预算|none> verdict=<within|over>
//! ```
//!
//! 毫秒一律 3 位小数；`verdict=within` 当且仅当 `p95 ≤ budget_p95`
//! 且（有 p99 预算时）`p99 ≤ budget_p99`。
//!
//! # 预算（任务单口径）
//!
//! | 类别 | p95 预算 | p99 预算 |
//! | :--- | ---: | ---: |
//! | 查询类 `query` | 100 ms | 250 ms |
//! | 编辑类 `edit` | 250 ms | 500 ms |
//! | 长任务类 `long_task`（启动调用） | 100 ms | 无（记 `none`） |
//!
//! 单次调用耗时 **> 该类 p95 预算**即为超预算调用：
//! [`DispatchTiming::record`] 返回 [`OverBudgetEvent`]，
//! 调用方须把它响亮写出（[`OverBudgetEvent::loud_line`]，
//! 带工具名、耗时与参数规模摘要）。
//!
//! # 落盘
//!
//! 统计随会话落盘到 `~/.yeban/dispatch-timing.json`
//! （与 `session.token` 同目录，见 [`default_stats_path`]），
//! 格式见 [`TIMING_FORMAT`]；样本以纳秒整数存，读回后重算聚合值并与
//! 落盘值逐项比对，不一致即响亮报错（[`TimingPersistError::Mismatch`]），
//! 绝不静默采信被篡改的台账。

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::security::TokenFile;

/// 台账格式版本（落盘 JSON 的 `format` 字段）。
pub const TIMING_FORMAT: &str = "mcp-dispatch-timing/v1";

/// 会话落盘文件名（与 `~/.yeban/session.token` 同目录）。
pub const TIMING_STATS_FILE_NAME: &str = "dispatch-timing.json";

/// 每工具保留的最大样本数（FIFO 淘汰最旧样本；有界内存）。
pub const MAX_SAMPLES_PER_TOOL: usize = 1024;

/// 工具延迟类别：逐工具登记（见 [`crate::tools::ToolSpec::category`]）。
///
/// 分类按**分发延迟的性状**，不按副作用等级：
/// 查询类是纯只读与状态轮询；编辑类是改状态、同步落盘、同步导出/渲染；
/// 长任务类是异步启动调用（调用即返，长活在后台）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolCategory {
    /// 查询类：纯只读工具与状态轮询。
    Query,
    /// 编辑类：改工程/会话态、同步落盘、同步导出/渲染。
    Edit,
    /// 长任务类：异步启动调用，调用即返。
    LongTask,
}

impl ToolCategory {
    /// 类别名（台账 `category=` 字段与落盘 JSON 共用）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Edit => "edit",
            Self::LongTask => "long_task",
        }
    }

    /// 按类别名解析；未知名字返回 `None`（不静默归类）。
    #[must_use]
    pub fn from_name(value: &str) -> Option<Self> {
        match value {
            "query" => Some(Self::Query),
            "edit" => Some(Self::Edit),
            "long_task" => Some(Self::LongTask),
            _ => None,
        }
    }

    /// p95 预算（毫秒）。
    #[must_use]
    pub const fn budget_p95_ms(self) -> u64 {
        match self {
            Self::Query => 100,
            Self::Edit => 250,
            Self::LongTask => 100,
        }
    }

    /// p99 预算（毫秒）；长任务类无 p99 预算，返回 `None`。
    #[must_use]
    pub const fn budget_p99_ms(self) -> Option<u64> {
        match self {
            Self::Query => Some(250),
            Self::Edit => Some(500),
            Self::LongTask => None,
        }
    }
}

/// 纳秒转毫秒（台账与 JSON 一律用毫秒浮点表示聚合值）。
const fn nanos_to_ms(nanos: u64) -> f64 {
    nanos as f64 / 1_000_000.0
}

/// 单工具的耗时样本（纳秒整数存，毫秒浮点出；分位用 nearest-rank 法）。
#[derive(Clone, Debug, Default)]
pub struct ToolTimingStats {
    /// 插入序样本（纳秒）；超限时队首（最旧）先出。
    samples_ns: VecDeque<u64>,
}

impl ToolTimingStats {
    /// 空样本集。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 记一个样本；超 [`MAX_SAMPLES_PER_TOOL`] 时淘汰最旧样本。
    pub fn record(&mut self, elapsed: Duration) {
        if self.samples_ns.len() >= MAX_SAMPLES_PER_TOOL {
            self.samples_ns.pop_front();
        }
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        self.samples_ns.push_back(nanos);
    }

    /// 样本数。
    #[must_use]
    pub fn count(&self) -> usize {
        self.samples_ns.len()
    }

    /// 样本快照（纳秒，插入序）。
    #[must_use]
    pub fn samples_ns(&self) -> Vec<u64> {
        self.samples_ns.iter().copied().collect()
    }

    /// 排序后的样本（纳秒升序）。
    fn sorted_ns(&self) -> Vec<u64> {
        let mut sorted = self.samples_ns();
        sorted.sort_unstable();
        sorted
    }

    /// nearest-rank 分位（毫秒）：排序后取第 `ceil(p/100 * n)` 个最小值。
    ///
    /// `p` 须在 `(0, 100]` 内；样本为空或 `p` 越界返回 `None`。
    #[must_use]
    pub fn percentile_ms(&self, percentile: f64) -> Option<f64> {
        if !(0.0 < percentile && percentile <= 100.0) || self.samples_ns.is_empty() {
            return None;
        }
        let sorted = self.sorted_ns();
        let n = sorted.len() as f64;
        let rank = (percentile / 100.0 * n).ceil() as usize;
        let index = rank.saturating_sub(1).min(sorted.len() - 1);
        Some(nanos_to_ms(sorted[index]))
    }

    /// p50（毫秒）。
    #[must_use]
    pub fn p50_ms(&self) -> Option<f64> {
        self.percentile_ms(50.0)
    }

    /// p95（毫秒）。
    #[must_use]
    pub fn p95_ms(&self) -> Option<f64> {
        self.percentile_ms(95.0)
    }

    /// p99（毫秒）。
    #[must_use]
    pub fn p99_ms(&self) -> Option<f64> {
        self.percentile_ms(99.0)
    }

    /// 最大值（毫秒）。
    #[must_use]
    pub fn max_ms(&self) -> Option<f64> {
        self.samples_ns.iter().max().copied().map(nanos_to_ms)
    }
}

/// 一行台账：单工具的聚合统计（与 UI 延迟台账共用同一字段风格）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolTimingRow {
    /// 工具名。
    pub tool: String,
    /// 类别名（`query` / `edit` / `long_task`）。
    pub category: String,
    /// 样本数。
    pub n: usize,
    /// p50（毫秒）。
    pub p50_ms: f64,
    /// p95（毫秒）。
    pub p95_ms: f64,
    /// p99（毫秒）。
    pub p99_ms: f64,
    /// 最大值（毫秒）。
    pub max_ms: f64,
    /// p95 预算（毫秒）。
    pub budget_p95_ms: u64,
    /// p99 预算（毫秒）；长任务类为 `None`。
    pub budget_p99_ms: Option<u64>,
    /// `within`（p95/p99 均在预算内）或 `over`。
    pub verdict: String,
}

impl ToolTimingRow {
    /// 从样本集聚合一行台账；样本为空返回 `None`。
    #[must_use]
    pub fn from_stats(tool: &str, category: ToolCategory, stats: &ToolTimingStats) -> Option<Self> {
        let p50_ms = stats.p50_ms()?;
        let p95_ms = stats.p95_ms()?;
        let p99_ms = stats.p99_ms()?;
        let max_ms = stats.max_ms()?;
        let budget_p99_ms = category.budget_p99_ms();
        let within = p95_ms <= category.budget_p95_ms() as f64
            && budget_p99_ms.is_none_or(|budget| p99_ms <= budget as f64);
        Some(Self {
            tool: tool.to_owned(),
            category: category.as_str().to_owned(),
            n: stats.count(),
            p50_ms,
            p95_ms,
            p99_ms,
            max_ms,
            budget_p95_ms: category.budget_p95_ms(),
            budget_p99_ms,
            verdict: if within {
                "within".to_owned()
            } else {
                "over".to_owned()
            },
        })
    }
}

/// 超预算调用事件：单次调用耗时超过该类 p95 预算。
#[derive(Clone, Debug, PartialEq)]
pub struct OverBudgetEvent {
    /// 工具名。
    pub tool: String,
    /// 工具类别。
    pub category: ToolCategory,
    /// 本次调用耗时。
    pub elapsed: Duration,
    /// 参数规模摘要（见 [`args_summary`]）。
    pub args_summary: String,
    /// 该类 p95 预算（毫秒）。
    pub budget_p95_ms: u64,
}

impl OverBudgetEvent {
    /// 响亮日志行：带工具名、耗时与参数规模摘要（工具响应本体不动）。
    #[must_use]
    pub fn loud_line(&self) -> String {
        format!(
            "[yeban-mcp] OVER-BUDGET dispatch tool={} category={} elapsed_ms={:.3} budget_p95_ms={} {}",
            self.tool,
            self.category.as_str(),
            self.elapsed.as_secs_f64() * 1000.0,
            self.budget_p95_ms,
            self.args_summary,
        )
    }
}

/// 逐工具分发计时总账（[`crate::dispatch::Dispatcher`] 持有）。
#[derive(Debug, Default)]
pub struct DispatchTiming {
    /// 工具名 →（类别，样本集），字典序（台账行顺序逐字节稳定）。
    stats: BTreeMap<String, (ToolCategory, ToolTimingStats)>,
    /// 已记录的调用总数。
    total_calls: u64,
    /// 超预算调用次数。
    over_budget_events: u64,
    /// 同一工具先后登记了不同类别的次数（注册表漂移的响亮计数，不静默覆盖）。
    category_mismatches: u64,
}

impl DispatchTiming {
    /// 空总账。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 记一次工具调用；超预算时返回事件（调用方须响亮写出），否则返回 `None`。
    ///
    /// 同一工具先后登记不同类别时保留首次登记的类别并计
    /// [`Self::category_mismatches`]（调用方应传注册表类别，正常路径不会触发）。
    pub fn record(
        &mut self,
        tool: &str,
        category: ToolCategory,
        elapsed: Duration,
        args_summary: String,
    ) -> Option<OverBudgetEvent> {
        let entry = self
            .stats
            .entry(tool.to_owned())
            .or_insert_with(|| (category, ToolTimingStats::new()));
        if entry.0 != category {
            self.category_mismatches += 1;
        }
        entry.1.record(elapsed);
        self.total_calls += 1;
        if elapsed > Duration::from_millis(category.budget_p95_ms()) {
            self.over_budget_events += 1;
            Some(OverBudgetEvent {
                tool: tool.to_owned(),
                category,
                elapsed,
                args_summary,
                budget_p95_ms: category.budget_p95_ms(),
            })
        } else {
            None
        }
    }

    /// 已记录的调用总数。
    #[must_use]
    pub fn total_calls(&self) -> u64 {
        self.total_calls
    }

    /// 超预算调用次数。
    #[must_use]
    pub fn over_budget_events(&self) -> u64 {
        self.over_budget_events
    }

    /// 同一工具类别登记不一致的次数（正常路径为 0）。
    #[must_use]
    pub fn category_mismatches(&self) -> u64 {
        self.category_mismatches
    }

    /// 单工具台账行；无样本返回 `None`。
    #[must_use]
    pub fn tool_row(&self, tool: &str) -> Option<ToolTimingRow> {
        let (category, stats) = self.stats.get(tool)?;
        ToolTimingRow::from_stats(tool, *category, stats)
    }

    /// 全部台账行（按工具名字典序）。
    #[must_use]
    pub fn snapshot(&self) -> Vec<ToolTimingRow> {
        self.stats
            .iter()
            .filter_map(|(tool, (category, stats))| {
                ToolTimingRow::from_stats(tool, *category, stats)
            })
            .collect()
    }

    /// 落盘到 `path`（JSON，见模块文档）；失败返回错误，不静默吞掉。
    ///
    /// 父目录不存在时先创建（会话目录在 stdio 形态下可能尚未存在）。
    ///
    /// # Errors
    ///
    /// 序列化、建目录或写盘失败。
    pub fn save(&self, path: &Path) -> Result<(), TimingPersistError> {
        let tools = self
            .stats
            .iter()
            .filter_map(|(tool, (category, stats))| {
                let row = ToolTimingRow::from_stats(tool, *category, stats)?;
                Some(PersistedTool {
                    row,
                    samples_ns: stats.samples_ns(),
                })
            })
            .collect();
        let doc = PersistedDoc {
            format: TIMING_FORMAT.to_owned(),
            saved_at_unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(u64::MAX, |duration| {
                    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
                }),
            tools,
        };
        let text = serde_json::to_string_pretty(&doc)?;
        // 会话目录（如 `~/.yeban/`）在 stdio 形态下可能尚未存在
        // （stdio 不写 session.token）：先建目录再写盘，缺目录不得静默丢统计。
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)?;
        Ok(())
    }

    /// 从 `path` 读回：格式不对、类别未知、或落盘聚合值与样本重算不一致时
    /// 均返回错误，不静默采信。
    ///
    /// # Errors
    ///
    /// 读盘、解析、格式校验或聚合一致性校验失败。
    pub fn load(path: &Path) -> Result<Self, TimingPersistError> {
        let text = fs::read_to_string(path)?;
        let doc: PersistedDoc = serde_json::from_str(&text)?;
        if doc.format != TIMING_FORMAT {
            return Err(TimingPersistError::Format(format!(
                "未知台账格式 {:?}（期望 {TIMING_FORMAT}）",
                doc.format
            )));
        }
        let mut timing = Self::new();
        for persisted in doc.tools {
            let Some(category) = ToolCategory::from_name(&persisted.row.category) else {
                return Err(TimingPersistError::Format(format!(
                    "未知工具类别 {:?}",
                    persisted.row.category
                )));
            };
            let mut stats = ToolTimingStats::new();
            for sample_ns in persisted.samples_ns {
                stats.record(Duration::from_nanos(sample_ns));
            }
            let recomputed = ToolTimingRow::from_stats(&persisted.row.tool, category, &stats)
                .ok_or_else(|| {
                    TimingPersistError::Mismatch(format!(
                        "工具 {} 落盘样本为空，无法重算聚合值",
                        persisted.row.tool
                    ))
                })?;
            if recomputed != persisted.row {
                return Err(TimingPersistError::Mismatch(format!(
                    "工具 {} 落盘聚合值与样本重算不一致（落盘 {:?}，重算 {:?}）",
                    persisted.row.tool, persisted.row, recomputed
                )));
            }
            timing.total_calls += stats.count() as u64;
            timing.over_budget_events += stats
                .samples_ns()
                .iter()
                .filter(|&&nanos| {
                    Duration::from_nanos(nanos) > Duration::from_millis(category.budget_p95_ms())
                })
                .count() as u64;
            timing
                .stats
                .insert(persisted.row.tool.clone(), (category, stats));
        }
        Ok(timing)
    }
}

/// 落盘失败的错误（I/O、JSON、格式、聚合不一致四类，全部响亮）。
#[derive(Debug)]
pub enum TimingPersistError {
    /// 读/写盘失败。
    Io(std::io::Error),
    /// JSON 序列化/解析失败。
    Json(serde_json::Error),
    /// 台账格式版本、工具类别未知，或落盘路径无法解析。
    Format(String),
    /// 落盘聚合值与样本重算不一致（台账被篡改或写坏）。
    Mismatch(String),
}

impl fmt::Display for TimingPersistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "台账落盘 I/O 失败: {error}"),
            Self::Json(error) => write!(f, "台账 JSON 失败: {error}"),
            Self::Format(detail) => write!(f, "台账格式错误: {detail}"),
            Self::Mismatch(detail) => write!(f, "台账聚合值不一致: {detail}"),
        }
    }
}

impl std::error::Error for TimingPersistError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            Self::Format(_) | Self::Mismatch(_) => None,
        }
    }
}

impl From<std::io::Error> for TimingPersistError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for TimingPersistError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

/// 落盘文件的一行（台账行 + 原始样本；聚合值读回时重算校验）。
#[derive(Serialize, Deserialize)]
struct PersistedTool {
    #[serde(flatten)]
    row: ToolTimingRow,
    samples_ns: Vec<u64>,
}

/// 落盘文件全文。
#[derive(Serialize, Deserialize)]
struct PersistedDoc {
    format: String,
    saved_at_unix_ms: u64,
    tools: Vec<PersistedTool>,
}

/// 默认落盘路径：`~/.yeban/dispatch-timing.json`（与 `session.token` 同目录）。
///
/// 家目录解析不到时返回 `None`（调用方须响亮处理，不得静默丢弃统计）。
#[must_use]
pub fn default_stats_path() -> Option<PathBuf> {
    TokenFile::default_path()
        .ok()
        .map(|path| path.with_file_name(TIMING_STATS_FILE_NAME))
}

/// 一行台账（机器可读，与 UI 延迟台账共用同一字段风格）。
#[must_use]
pub fn ledger_line(row: &ToolTimingRow) -> String {
    format!(
        "MCP-DISPATCH tool={} category={} n={} p50={:.3}ms p95={:.3}ms p99={:.3}ms max={:.3}ms budget_p95_ms={} budget_p99_ms={} verdict={}",
        row.tool,
        row.category,
        row.n,
        row.p50_ms,
        row.p95_ms,
        row.p99_ms,
        row.max_ms,
        row.budget_p95_ms,
        row.budget_p99_ms
            .map_or_else(|| "none".to_owned(), |budget| budget.to_string()),
        row.verdict,
    )
}

/// 参数规模摘要：`args_keys=<参数个数> args_bytes~=<估算字节数>`。
///
/// 字节数是粗估（字符串按字节长、数字/布尔按 8 字节、容器加结构开销），
/// 只用于超预算日志里判断“参数规模是否可疑”，不作精确口径。
/// 无 `arguments` 对象时返回零值，不报错。
#[must_use]
pub fn args_summary(params: Option<&Value>) -> String {
    let Some(arguments) = params.and_then(|value| value.get("arguments")) else {
        return "args_keys=0 args_bytes~=0".to_owned();
    };
    let Some(map) = arguments.as_object() else {
        return "args_keys=0 args_bytes~=0".to_owned();
    };
    format!(
        "args_keys={} args_bytes~={}",
        map.len(),
        estimate_value_bytes(arguments),
    )
}

/// 递归估算一个 JSON 值的字节规模（粗估，见 [`args_summary`]）。
fn estimate_value_bytes(value: &Value) -> u64 {
    match value {
        Value::Null => 0,
        Value::Bool(_) | Value::Number(_) => 8,
        Value::String(text) => text.len() as u64,
        Value::Array(items) => items
            .iter()
            .map(estimate_value_bytes)
            .sum::<u64>()
            .saturating_add(2),
        Value::Object(map) => map
            .iter()
            .map(|(key, item)| key.len() as u64 + estimate_value_bytes(item))
            .sum::<u64>()
            .saturating_add(2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn percentile_known_samples() {
        let mut stats = ToolTimingStats::new();
        for i in 1..=100u64 {
            stats.record(ms(i));
        }
        assert_eq!(stats.count(), 100);
        assert_eq!(stats.p50_ms(), Some(50.0));
        assert_eq!(stats.p95_ms(), Some(95.0));
        assert_eq!(stats.p99_ms(), Some(99.0));
        assert_eq!(stats.max_ms(), Some(100.0));
    }

    #[test]
    fn percentile_empty_and_single() {
        let stats = ToolTimingStats::new();
        assert_eq!(stats.count(), 0);
        assert_eq!(stats.p50_ms(), None);
        assert_eq!(stats.p99_ms(), None);
        assert_eq!(stats.max_ms(), None);
        let mut one = ToolTimingStats::new();
        one.record(ms(7));
        assert_eq!(one.p50_ms(), Some(7.0));
        assert_eq!(one.p95_ms(), Some(7.0));
        assert_eq!(one.p99_ms(), Some(7.0));
        assert_eq!(one.max_ms(), Some(7.0));
    }

    #[test]
    fn samples_are_bounded_fifo() {
        let mut stats = ToolTimingStats::new();
        for i in 0..(MAX_SAMPLES_PER_TOOL as u64 + 5) {
            stats.record(ms(i));
        }
        assert_eq!(stats.count(), MAX_SAMPLES_PER_TOOL);
        assert_eq!(stats.samples_ns().first().copied(), Some(5_000_000));
    }

    #[test]
    fn budgets_match_task() {
        assert_eq!(ToolCategory::Query.budget_p95_ms(), 100);
        assert_eq!(ToolCategory::Query.budget_p99_ms(), Some(250));
        assert_eq!(ToolCategory::Edit.budget_p95_ms(), 250);
        assert_eq!(ToolCategory::Edit.budget_p99_ms(), Some(500));
        assert_eq!(ToolCategory::LongTask.budget_p95_ms(), 100);
        assert_eq!(ToolCategory::LongTask.budget_p99_ms(), None);
    }

    #[test]
    fn category_names_roundtrip() {
        for (cat, name) in [
            (ToolCategory::Query, "query"),
            (ToolCategory::Edit, "edit"),
            (ToolCategory::LongTask, "long_task"),
        ] {
            assert_eq!(cat.as_str(), name);
            assert_eq!(ToolCategory::from_name(name), Some(cat));
        }
        assert_eq!(ToolCategory::from_name("nope"), None);
    }

    #[test]
    fn over_budget_event_carries_tool_and_elapsed() {
        let mut timing = DispatchTiming::new();
        let event = timing.record(
            "yeban_query_project",
            ToolCategory::Query,
            ms(600),
            "args_keys=1 args_bytes~=10".to_owned(),
        );
        assert!(event.is_some(), "600ms 查询调用必须超预算");
        let line = event.unwrap().loud_line();
        assert!(
            line.contains("yeban_query_project"),
            "响亮日志须带工具名: {line}"
        );
        assert!(line.contains("600.000"), "响亮日志须带耗时: {line}");
        assert_eq!(timing.over_budget_events(), 1);
        assert!(
            timing
                .record(
                    "yeban_query_project",
                    ToolCategory::Query,
                    ms(50),
                    String::new()
                )
                .is_none(),
            "50ms 查询调用不得超预算"
        );
        assert_eq!(timing.over_budget_events(), 1);
    }

    #[test]
    fn edit_over_budget_threshold_is_strict() {
        let mut timing = DispatchTiming::new();
        assert!(
            timing
                .record(
                    "yeban_edit_notes",
                    ToolCategory::Edit,
                    ms(251),
                    String::new()
                )
                .is_some(),
            "251ms 编辑调用必须超预算（预算 250ms）"
        );
        assert!(
            timing
                .record(
                    "yeban_edit_notes",
                    ToolCategory::Edit,
                    ms(250),
                    String::new()
                )
                .is_none(),
            "恰等于预算的调用不算超预算"
        );
    }

    #[test]
    fn verdict_over_when_p95_exceeds_budget() {
        let mut timing = DispatchTiming::new();
        for _ in 0..10 {
            timing.record(
                "yeban_query_project",
                ToolCategory::Query,
                ms(200),
                String::new(),
            );
        }
        let row = timing.tool_row("yeban_query_project").expect("row");
        assert_eq!(row.verdict, "over");
        assert_eq!(row.p95_ms, 200.0);
    }

    #[test]
    fn ledger_line_uses_shared_format() {
        let mut timing = DispatchTiming::new();
        for i in 1..=100u64 {
            timing.record(
                "yeban_query_project",
                ToolCategory::Query,
                ms(i),
                String::new(),
            );
        }
        let row = timing.tool_row("yeban_query_project").expect("row");
        let line = ledger_line(&row);
        assert!(
            line.starts_with("MCP-DISPATCH "),
            "台账行须以 MCP-DISPATCH 开头: {line}"
        );
        assert!(line.contains("tool=yeban_query_project"), "{line}");
        assert!(line.contains("category=query"), "{line}");
        assert!(line.contains("p50=50.000ms"), "{line}");
        assert!(line.contains("p95=95.000ms"), "{line}");
        assert!(line.contains("p99=99.000ms"), "{line}");
        assert!(line.contains("max=100.000ms"), "{line}");
        assert!(line.contains("budget_p95_ms=100"), "{line}");
        assert!(line.contains("budget_p99_ms=250"), "{line}");
        assert!(line.contains("verdict=within"), "{line}");
    }

    #[test]
    fn args_summary_counts_keys_and_estimates_bytes() {
        let params = serde_json::json!({
            "name": "yeban_query_project",
            "arguments": {"trackId": "abc", "n": 3},
        });
        let summary = args_summary(Some(&params));
        assert!(summary.contains("args_keys=2"), "{summary}");
        assert!(summary.contains("args_bytes~="), "{summary}");
        assert_eq!(args_summary(None), "args_keys=0 args_bytes~=0");
        let no_args = serde_json::json!({"name": "yeban_query_project"});
        assert_eq!(args_summary(Some(&no_args)), "args_keys=0 args_bytes~=0");
    }

    #[test]
    fn persist_load_roundtrip_keeps_values() {
        let mut timing = DispatchTiming::new();
        for i in 1..=100u64 {
            timing.record(
                "yeban_query_project",
                ToolCategory::Query,
                ms(i),
                String::new(),
            );
        }
        timing.record(
            "yeban_edit_notes",
            ToolCategory::Edit,
            ms(300),
            String::new(),
        );
        let path = std::env::temp_dir().join(format!(
            "yeban-dispatch-timing-test-{}.json",
            std::process::id()
        ));
        timing.save(&path).expect("save");
        let loaded = DispatchTiming::load(&path).expect("load");
        assert_eq!(loaded.snapshot(), timing.snapshot());
        assert_eq!(loaded.total_calls(), timing.total_calls());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn load_rejects_tampered_aggregates() {
        let mut timing = DispatchTiming::new();
        for i in 1..=10u64 {
            timing.record(
                "yeban_query_project",
                ToolCategory::Query,
                ms(i),
                String::new(),
            );
        }
        let path = std::env::temp_dir().join(format!(
            "yeban-dispatch-timing-tamper-{}.json",
            std::process::id()
        ));
        timing.save(&path).expect("save");
        let text = std::fs::read_to_string(&path).expect("read back");
        let mut doc: serde_json::Value = serde_json::from_str(&text).expect("parse");
        doc["tools"][0]["p95_ms"] = serde_json::json!(1.0);
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&doc).expect("serialize"),
        )
        .expect("rewrite");
        assert!(
            DispatchTiming::load(&path).is_err(),
            "落盘聚合值被篡改后读回必须响亮失败，不得静默采信"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn save_creates_missing_parent_dir() {
        let mut timing = DispatchTiming::new();
        timing.record(
            "yeban_query_project",
            ToolCategory::Query,
            ms(5),
            String::new(),
        );
        let dir = std::env::temp_dir().join(format!(
            "yeban-dispatch-timing-nested-{}",
            std::process::id()
        ));
        let path = dir.join("sub").join("dispatch-timing.json");
        timing.save(&path).expect("save 必须先建父目录再写盘");
        let loaded = DispatchTiming::load(&path).expect("load");
        assert_eq!(loaded.snapshot(), timing.snapshot());
        std::fs::remove_dir_all(&dir).ok();
    }
}
