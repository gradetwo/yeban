//! 外部 beat 时间戳文件 → 可确认、可撤销的**速度图提案**（P0：不跑推理，只读入 beat 文件）。
//!
//! ## 需求规范 ID
//!
//! - `[MODEL-AST-002]`：960 PPQ 整数时钟；每个 beat 是一拍（一个 PPQ）。
//! - `[MODEL-AST-003]`：`BTreeMap` 确定性轮廓（速度点按 tick 升序）。
//! - `[ARCH-OPS-001]`：一切编辑走 `Op`；本模块只产出操作，不绕过 `Op`。
//!
//! ## 为什么提案是只读的
//!
//! [`plan_csv`] / [`plan_beats_json`] / [`plan_file`] 只读工程与文件字节，返回
//! [`BeatImportProposal`]。提案里的 [`BeatImportProposal::ops`] 在确认之前
//! ⛔ 不会作用到工程上；确认由调用方把整批 ops 交给**一次** `commit_ops`
//! （见 [`BeatImportProposal::confirm`]），因此一次撤销即可整体回滚。
//!
//! ## 速度映射口径
//!
//! 文件给出的是 beat 的**时刻**（秒）。第 `i` 拍落在 tick `i * PPQ`（一拍 = 一个
//! PPQ；首拍时刻是偏移，速度图无法表达 tick 0 之前的时间，故只取相邻间隔）。
//! 第 `i` 拍到第 `i+1` 拍之间的速度 = `60 / (t[i+1] - t[i])`。
//!
//! - 所有间隔相同 ⇒ 单一速度：只发 `Op::SetTempo` 写 `project.bpm`，⛔ 不写
//!   `tempo_map`（与 MIDI 导入的单值口径一致）。
//! - 有变速 ⇒ 首段速度写 `project.bpm`（tick 0 的基准），其后每段按拍位发
//!   `Op::SetTempoPoint`。
//!
//! 坏文件（空 / 解析失败）、空 beat 列表、非单调时间戳、越界速度一律返回
//! [`BeatImportError`]，⛔ 不返回一份"部分导入"的提案。

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use serde_json::Value;

use crate::ids::PPQ;
use crate::project::{MAX_BPM, MIN_BPM, YebanProjectV1};
use crate::{ModelError, Op};

/// 单一速度与速度相对容差：间隔来自秒级时间戳，允许 1e-6 的相对抖动。
const UNIFORM_REL_EPS: f64 = 1e-6;

/// 由秒级浮点间隔算 BPM 时的定点化精度（微 BPM）。
///
/// `60.0 / 0.4` 在 IEEE-754 下是 `150.00000000000003`；若不定点化，写进
/// `tempo_map` 的点就与"60/Δt"的期望值不逐点相等。落到 1e-6 BPM 后，
/// 对 960 PPQ 的 tick 误差远小于 1 tick。
const BPM_SCALE: f64 = 1_000_000.0;

/// 支持的 beat 文件格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeatFileFormat {
    /// 固定 beat 时间戳 CSV（每行一个时间戳；多列需表头指明时间列）。
    Csv,
    /// Beat This! 一类工具产出的 `beats.json`。
    BeatsJson,
}

impl fmt::Display for BeatFileFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Csv => f.write_str("csv"),
            Self::BeatsJson => f.write_str("beats.json"),
        }
    }
}

/// 导入规划的响亮错误（任何错误都意味着工程未被修改）。
#[derive(Clone, Debug, PartialEq)]
pub enum BeatImportError {
    /// 文件不存在或读不出来。
    Io {
        /// 源文件显示名。
        source: String,
        /// 底层 IO 原因。
        detail: String,
    },
    /// 内容为空（没有一条 beat）。
    Empty {
        /// 源文件显示名。
        source: String,
    },
    /// 文件语法/结构不对。
    Parse {
        /// 源文件显示名。
        source: String,
        /// 带行号/字段名的解析失败原因。
        detail: String,
    },
    /// 只有 0 或 1 个 beat，推不出任何速度。
    TooFewBeats {
        /// 实际读到的时间戳条数。
        count: usize,
    },
    /// beat 时间戳非有限或为负。
    InvalidTimestamp {
        /// 时间戳下标（从 0 起）。
        index: usize,
        /// 非法值。
        value: f64,
    },
    /// 时间戳非严格递增（相等也算）。
    NonMonotonic {
        /// 当前时间戳下标（从 0 起）。
        index: usize,
        /// 前一个时间戳。
        previous: f64,
        /// 当前时间戳。
        current: f64,
    },
    /// 由间隔推出的速度落在 `MIN_BPM..=MAX_BPM` 之外。
    BpmOutOfRange {
        /// 段落下标（从 0 起）。
        index: usize,
        /// 推出的速度值。
        bpm: f64,
    },
    /// 确认时底层提交通道拒绝。
    CommitRejected {
        /// 底层拒绝原因原文。
        detail: String,
    },
}

impl fmt::Display for BeatImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { source, detail } => {
                write!(f, "beat 文件读取失败 `{source}`: {detail}")
            }
            Self::Empty { source } => write!(f, "beat 文件 `{source}` 为空：没有任何 beat 时间戳"),
            Self::Parse { source, detail } => {
                write!(f, "beat 文件 `{source}` 解析失败: {detail}")
            }
            Self::TooFewBeats { count } => {
                write!(
                    f,
                    "beat 文件只有 {count} 个时间戳，至少需要 2 个才能推出速度"
                )
            }
            Self::InvalidTimestamp { index, value } => {
                write!(f, "第 {index} 个 beat 时间戳 `{value}` 非有限或为负")
            }
            Self::NonMonotonic {
                index,
                previous,
                current,
            } => write!(
                f,
                "第 {index} 个 beat 时间戳非单调：前一个 {previous}，当前 {current}（必须严格递增）"
            ),
            Self::BpmOutOfRange { index, bpm } => write!(
                f,
                "第 {index} 段推出的速度 {bpm} BPM 越界（允许 {MIN_BPM}..={MAX_BPM}）"
            ),
            Self::CommitRejected { detail } => write!(f, "速度图提案提交被拒绝: {detail}"),
        }
    }
}

impl std::error::Error for BeatImportError {}

/// 一份**未确认**的 beat → 速度图提案。
///
/// 字段全部是只读视图；唯一的写路径是 [`Self::confirm`]（把 `ops` 交给一次
/// `commit_ops`）或测试/非历史场景下的 [`Self::apply`]。
#[derive(Clone, Debug, PartialEq)]
pub struct BeatImportProposal {
    /// 源文件显示名（路径或调用方给的标签）。
    pub source: String,
    /// 识别到的格式。
    pub format: BeatFileFormat,
    /// beat 时间戳条数。
    pub beat_count: usize,
    /// 单一速度时写 `project.bpm` 的值；变速时为 `None`。
    pub uniform_bpm: Option<f64>,
    /// 预览用的速度点（tick → BPM）；单一速度时为空。
    pub tempo_points: BTreeMap<u64, f64>,
    /// 待确认的整批操作（一次提交、一次撤销）。
    pub ops: Vec<Op>,
}

impl BeatImportProposal {
    /// 规划一份 CSV 导入提案。⛔ 不修改 `project`。
    ///
    /// CSV 口径：每行一个 beat 时间戳（秒），跳过空行与 `#` 注释行。
    /// 单列时该列就是时间戳；多列必须有表头，时间列名含 `time` /
    /// `timestamp` / `beatTime`（忽略大小写），或有且仅有两列时取第二列。
    pub fn plan_csv(
        project: &YebanProjectV1,
        bytes: &[u8],
        source: impl Into<String>,
    ) -> Result<Self, BeatImportError> {
        let source = source.into();
        let text = std::str::from_utf8(bytes).map_err(|err| BeatImportError::Parse {
            source: source.clone(),
            detail: format!("不是 UTF-8 文本: {err}"),
        })?;
        let times = parse_csv_timestamps(text, &source)?;
        Self::from_timestamps(project, times, BeatFileFormat::Csv, source)
    }

    /// 规划一份 `beats.json` 导入提案。⛔ 不修改 `project`。
    ///
    /// 接受 `{"beats": ...}` 或顶层数组。`beats` 元素可以是数字（秒）、
    /// `[time, index, confidence]`（Beat This! 形态）或带 `time` / `timestamp`
    /// 字段的对象。其它字段（如 `downbeats`）忽略。
    pub fn plan_beats_json(
        project: &YebanProjectV1,
        bytes: &[u8],
        source: impl Into<String>,
    ) -> Result<Self, BeatImportError> {
        let source = source.into();
        let value: Value = serde_json::from_slice(bytes).map_err(|err| BeatImportError::Parse {
            source: source.clone(),
            detail: format!("不是合法 JSON: {err}"),
        })?;
        let beats = match &value {
            Value::Object(map) => map.get("beats").ok_or_else(|| BeatImportError::Parse {
                source: source.clone(),
                detail: "缺少 `beats` 字段".to_owned(),
            })?,
            Value::Array(_) => &value,
            _ => {
                return Err(BeatImportError::Parse {
                    source,
                    detail: "顶层必须是对象（含 `beats`）或数组".to_owned(),
                });
            }
        };
        let array = beats.as_array().ok_or_else(|| BeatImportError::Parse {
            source: source.clone(),
            detail: "`beats` 必须是数组".to_owned(),
        })?;
        let mut times = Vec::with_capacity(array.len());
        for (index, entry) in array.iter().enumerate() {
            let time = match entry {
                Value::Number(number) => number.as_f64(),
                Value::Array(parts) => parts.first().and_then(Value::as_f64),
                Value::Object(map) => map
                    .get("time")
                    .or_else(|| map.get("timestamp"))
                    .and_then(Value::as_f64),
                _ => None,
            }
            .ok_or_else(|| BeatImportError::Parse {
                source: source.clone(),
                detail: format!(
                    "第 {index} 个 beat 既不是秒数、也不是 [time, ...] 或带 time 的对象"
                ),
            })?;
            times.push(time);
        }
        Self::from_timestamps(project, times, BeatFileFormat::BeatsJson, source)
    }

    /// 按扩展名识别格式并读盘规划（`.csv` / `.json`，大小写不敏感）。
    pub fn plan_file(project: &YebanProjectV1, path: &Path) -> Result<Self, BeatImportError> {
        let source = path.display().to_string();
        let bytes = std::fs::read(path).map_err(|err| BeatImportError::Io {
            source: source.clone(),
            detail: err.to_string(),
        })?;
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match extension.as_str() {
            "csv" => Self::plan_csv(project, &bytes, source),
            "json" => Self::plan_beats_json(project, &bytes, source),
            _ => Err(BeatImportError::Parse {
                source,
                detail: format!("无法识别的扩展名 `.{extension}`（只支持 .csv / .json）"),
            }),
        }
    }

    /// 提案的操作条数。
    #[must_use]
    pub fn op_count(&self) -> usize {
        self.ops.len()
    }

    /// 确认提案：把整批 ops 交给**恰好一次**提交。
    ///
    /// `commit` 的签名与 `yeban_app::undo::UndoPort::commit_ops` 一致
    /// `(now_ms, message, ops)`；调用方把 `UndoRefusal` 转成字符串即可。
    /// 空批次（工程已经是目标速度）不提交，直接返回成功。
    pub fn confirm<C>(&self, now_ms: u64, commit: C) -> Result<(), BeatImportError>
    where
        C: FnOnce(u64, &str, Vec<Op>) -> Result<(), String>,
    {
        if self.ops.is_empty() {
            return Ok(());
        }
        commit(now_ms, "导入 beat 速度图", self.ops.clone())
            .map_err(|detail| BeatImportError::CommitRejected { detail })
    }

    /// 直接把提案作用到工程（仅供测试 / 无撤销历史的调用方）。
    ///
    /// 产品路径请用 [`Self::confirm`]，让提交进入撤销历史。
    pub fn apply(&self, doc: &mut YebanProjectV1) -> Result<(), ModelError> {
        for op in &self.ops {
            op.apply(doc)?;
        }
        Ok(())
    }

    /// 从已校验的时间戳构造提案（唯一的规划落点）。
    fn from_timestamps(
        project: &YebanProjectV1,
        times: Vec<f64>,
        format: BeatFileFormat,
        source: String,
    ) -> Result<Self, BeatImportError> {
        if times.is_empty() {
            return Err(BeatImportError::Empty { source });
        }
        for (index, &time) in times.iter().enumerate() {
            if !time.is_finite() || time < 0.0 {
                return Err(BeatImportError::InvalidTimestamp { index, value: time });
            }
            if index > 0 {
                let previous = times[index - 1];
                if time <= previous {
                    return Err(BeatImportError::NonMonotonic {
                        index,
                        previous,
                        current: time,
                    });
                }
            }
        }
        if times.len() < 2 {
            return Err(BeatImportError::TooFewBeats { count: times.len() });
        }

        let mut bpms = Vec::with_capacity(times.len() - 1);
        for index in 0..times.len() - 1 {
            let seconds = times[index + 1] - times[index];
            let raw = 60.0 / seconds;
            let bpm = (raw * BPM_SCALE).round() / BPM_SCALE;
            if !bpm.is_finite() || !(MIN_BPM..=MAX_BPM).contains(&bpm) {
                return Err(BeatImportError::BpmOutOfRange { index, bpm });
            }
            bpms.push(bpm);
        }

        let base = bpms[0];
        let uniform = bpms
            .iter()
            .all(|bpm| (bpm - base).abs() <= UNIFORM_REL_EPS * base);
        let mut ops = vec![Op::SetTempo {
            old_bpm: project.bpm,
            new_bpm: base,
        }];
        let mut tempo_points = BTreeMap::new();
        if !uniform {
            for (index, &bpm) in bpms.iter().enumerate() {
                // 第 0 段的基准速度写 `project.bpm`；后面的段按拍位落点。
                if index == 0 {
                    continue;
                }
                let tick = u64::try_from(index).map_err(|_| BeatImportError::Parse {
                    source: source.clone(),
                    detail: "beat 数量溢出 u64 tick".to_owned(),
                })? * PPQ;
                tempo_points.insert(tick, bpm);
                ops.push(Op::SetTempoPoint {
                    tick,
                    old_bpm: project.tempo_map.get(&tick).copied(),
                    new_bpm: Some(bpm),
                });
            }
        }

        Ok(Self {
            source,
            format,
            beat_count: times.len(),
            uniform_bpm: uniform.then_some(base),
            tempo_points,
            ops,
        })
    }
}

/// 解析 CSV 的时间戳列；行号从 1 起，错误里带行号方便响亮定位。
fn parse_csv_timestamps(text: &str, source: &str) -> Result<Vec<f64>, BeatImportError> {
    let rows: Vec<(usize, Vec<&str>)> = text
        .lines()
        .enumerate()
        .map(|(index, line)| (index + 1, line))
        .filter(|(_, line)| {
            let trimmed = line.trim();
            !trimmed.is_empty() && !trimmed.starts_with('#')
        })
        .map(|(index, line)| (index, line.split(',').map(str::trim).collect::<Vec<_>>()))
        .collect();

    if rows.is_empty() {
        return Err(BeatImportError::Empty {
            source: source.to_owned(),
        });
    }

    let has_header = rows[0].1.iter().any(|field| field.parse::<f64>().is_err());
    let time_column = if has_header {
        let header = &rows[0].1;
        header
            .iter()
            .position(|name| {
                let lower = name.to_ascii_lowercase();
                lower.contains("time") || lower.contains("timestamp")
            })
            .or_else(|| (header.len() == 2).then_some(1))
            .ok_or_else(|| BeatImportError::Parse {
                source: source.to_owned(),
                detail: format!(
                    "第 {} 行表头没有时间列（需要含 time/timestamp 的列名，或恰好两列取第二列）",
                    rows[0].0
                ),
            })?
    } else {
        if rows[0].1.len() != 1 {
            return Err(BeatImportError::Parse {
                source: source.to_owned(),
                detail: format!(
                    "第 {} 行有 {} 列但没有表头：单列 CSV 每行只能是一个时间戳（秒）",
                    rows[0].0,
                    rows[0].1.len()
                ),
            });
        }
        0
    };

    let data_rows = if has_header { &rows[1..] } else { &rows[..] };
    let mut times = Vec::with_capacity(data_rows.len());
    for (line_number, fields) in data_rows {
        let field = fields
            .get(time_column)
            .copied()
            .ok_or_else(|| BeatImportError::Parse {
                source: source.to_owned(),
                detail: format!("第 {line_number} 行只有 {} 列，缺时间列", fields.len()),
            })?;
        let time = field.parse::<f64>().map_err(|err| BeatImportError::Parse {
            source: source.to_owned(),
            detail: format!("第 {line_number} 行时间列 `{field}` 不是数字: {err}"),
        })?;
        times.push(time);
    }
    if times.is_empty() {
        return Err(BeatImportError::Empty {
            source: source.to_owned(),
        });
    }
    Ok(times)
}
