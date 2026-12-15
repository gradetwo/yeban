//! MCP 分发计时（T-FIX-2006632，延迟治理第一期）：统一计时、逐工具分位统计、

use std::collections::{BTreeMap, VecDeque};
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
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)?;
        Ok(())
    }

    /// 从 `path` 读回：格式不对、类别未知、或落盘聚合值与样本重算不一致时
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
#[derive(Debug, thiserror::Error)]
pub enum TimingPersistError {
    /// 读/写盘失败。
    #[error("台账落盘 I/O 失败: {0}")]
    Io(#[from] std::io::Error),
    /// JSON 序列化/解析失败。
    #[error("台账 JSON 失败: {0}")]
    Json(#[from] serde_json::Error),
    /// 台账格式版本、工具类别未知，或落盘路径无法解析。
    #[error("台账格式错误: {0}")]
    Format(String),
    /// 落盘聚合值与样本重算不一致（台账被篡改或写坏）。
    #[error("台账聚合值不一致: {0}")]
    Mismatch(String),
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
    use std::error::Error as _;

    use super::TimingPersistError;

    #[test]
    fn timing_persist_error_text_and_source_are_pinned() {
        let io = TimingPersistError::from(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied",
        ));
        assert_eq!(io.to_string(), "台账落盘 I/O 失败: denied");
        assert!(io.source().is_some());
        let json =
            TimingPersistError::from(serde_json::from_str::<serde_json::Value>("{").unwrap_err());
        assert!(json.to_string().starts_with("台账 JSON 失败: "));
        assert!(json.source().is_some());
        let format = TimingPersistError::Format("bad".to_owned());
        assert_eq!(format.to_string(), "台账格式错误: bad");
        assert!(format.source().is_none());
        let mismatch = TimingPersistError::Mismatch("sum".to_owned());
        assert_eq!(mismatch.to_string(), "台账聚合值不一致: sum");
        assert!(mismatch.source().is_none());
    }
}
