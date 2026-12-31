//! 外部 beat 时间戳文件 → 可确认、可撤销的**速度图提案**（P0：不跑推理，只读入 beat 文件）。

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use serde_json::Value;

use crate::ids::PPQ;
use crate::project::{MAX_BPM, MIN_BPM, YebanProjectV1};
use crate::{ModelError, Op};

/// 由秒级浮点间隔算 BPM 时的定点化精度（微 BPM）。
const BPM_SCALE: f64 = 1_000_000.0;

/// 单次 beat 文件导入允许的最大时间戳点数（Batch 17 #2/#30：拦截 10 万点毒化工程）。
pub const MAX_IMPORT_BEAT_POINTS: usize = 10_000;

/// 单个 beat 文件的**读取上限**（字节）：超过即响亮拒绝、不截断。
/// 上限点数 [`MAX_IMPORT_BEAT_POINTS`] 下每点留约 1.6 KiB 文本余量，
/// 远超任何合法 csv/json 时间戳行长；同时把设备/管道类无界输入
/// （如 `/dev/zero` 符号链接）挡在读盘之前（T-FIX-2020877）。
pub const MAX_IMPORT_BEAT_FILE_BYTES: u64 = 16 * 1024 * 1024;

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
///
/// 刻意手写 `Display`/`Error` 而不用 thiserror derive（T-FIX-2019691
/// 混用点处置）：三个变体带公开字段 `source: String`（源文件显示名），
/// thiserror 无条件把名为 `source` 的字段当作错误源（无 opt-out），
/// derive 必然编译失败；改字段名是公开 API 破坏，不为 derive 而改。
/// 错误类型约定见 `docs/DEV_WORKFLOW.md`。
#[derive(Clone, Debug, PartialEq)]
pub enum BeatImportError {
    /// 文件不存在或读不出来。
    Io {
        /// 源文件显示名。
        source: String,
        /// 底层 IO 原因。
        detail: String,
    },
    /// 路径存在但不是常规文件（目录 / FIFO / 设备 / socket 等）：
    /// 在 open/read 之前由 stat 拒绝，⛔ 不得打开阻塞型特殊文件
    /// （FIFO 无写者时 open 永久挂死，T-FIX-2020877）。
    NotAFile {
        /// 源文件显示名。
        source: String,
    },
    /// 常规文件但字节数超过 [`MAX_IMPORT_BEAT_FILE_BYTES`]，拒绝不截断。
    TooLarge {
        /// 源文件显示名。
        source: String,
        /// 实际字节数。
        bytes: u64,
        /// 允许上限（字节）。
        max_bytes: u64,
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
            Self::NotAFile { source } => {
                write!(f, "beat 输入 `{source}` 不是常规文件，拒绝打开")
            }
            Self::TooLarge {
                source,
                bytes,
                max_bytes,
            } => write!(
                f,
                "beat 文件 `{source}` 有 {bytes} 字节，超过上限 {max_bytes} 字节，拒绝读取"
            ),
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
    /// 首个 beat 时间戳（秒）；> 0 时表示存在前导偏移未编码进 tick 0 速度图。
    pub first_beat_offset_s: f64,
    /// `beats.json` 显式声明的 `bpm` 字段（如有）。
    pub declared_bpm: Option<f64>,
    /// 待确认的整批操作（一次提交、一次撤销）。
    pub ops: Vec<Op>,
}

impl BeatImportProposal {
    /// 规划一份 CSV 导入提案。⛔ 不修改 `project`。
    pub fn plan_csv(
        project: &YebanProjectV1,
        bytes: &[u8],
        source: impl Into<String>,
    ) -> Result<Self, BeatImportError> {
        let source = source.into();
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let text = std::str::from_utf8(bytes).map_err(|err| BeatImportError::Parse {
            source: source.clone(),
            detail: format!("不是 UTF-8 文本: {err}"),
        })?;
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
        let times = parse_csv_timestamps(text, &source)?;
        Self::from_timestamps(project, times, BeatFileFormat::Csv, source, None)
    }

    /// 规划一份 `beats.json` 导入提案。⛔ 不修改 `project`。
    pub fn plan_beats_json(
        project: &YebanProjectV1,
        bytes: &[u8],
        source: impl Into<String>,
    ) -> Result<Self, BeatImportError> {
        let source = source.into();
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let value: Value = serde_json::from_slice(bytes).map_err(|err| BeatImportError::Parse {
            source: source.clone(),
            detail: format!("不是合法 JSON: {err}"),
        })?;
        let declared_bpm = match &value {
            Value::Object(map) => map.get("bpm").and_then(Value::as_f64),
            _ => None,
        };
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
        Self::from_timestamps(
            project,
            times,
            BeatFileFormat::BeatsJson,
            source,
            declared_bpm,
        )
    }

    /// 按扩展名识别格式并读盘规划（`.csv` / `.json`，大小写不敏感）。
    ///
    /// 顺序是硬性的（T-FIX-2020877）：先扩展名、再 stat 拒绝非
    /// 常规文件（FIFO / 设备 / 目录 / socket，含指向它们的符号
    /// 链接）、再字节上限，最后才 open 有界读。⛔ 不得先 open/read
    /// —— 无写者的 FIFO 会让 open 永久挂死，`/dev/zero` 一类设备
    /// 会被无界读入内存；扩展名校验也不得被阻塞型输入绕过。
    pub fn plan_file(project: &YebanProjectV1, path: &Path) -> Result<Self, BeatImportError> {
        use std::io::Read as _;

        let source = path.display().to_string();
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !matches!(extension.as_str(), "csv" | "json") {
            return Err(BeatImportError::Parse {
                source,
                detail: format!("无法识别的扩展名 `.{extension}`（只支持 .csv / .json）"),
            });
        }
        let metadata = std::fs::metadata(path).map_err(|err| BeatImportError::Io {
            source: source.clone(),
            detail: err.to_string(),
        })?;
        if !metadata.is_file() {
            return Err(BeatImportError::NotAFile { source });
        }
        if metadata.len() > MAX_IMPORT_BEAT_FILE_BYTES {
            return Err(BeatImportError::TooLarge {
                source,
                bytes: metadata.len(),
                max_bytes: MAX_IMPORT_BEAT_FILE_BYTES,
            });
        }
        // 有界读作纵深防御：stat 与 open 之间文件被换大/换成设备时，
        // 最多读上限+1 字节即响亮拒绝，⛔ 不无界读入。
        let file = std::fs::File::open(path).map_err(|err| BeatImportError::Io {
            source: source.clone(),
            detail: err.to_string(),
        })?;
        let mut bytes = Vec::new();
        file.take(MAX_IMPORT_BEAT_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| BeatImportError::Io {
                source: source.clone(),
                detail: err.to_string(),
            })?;
        if bytes.len() as u64 > MAX_IMPORT_BEAT_FILE_BYTES {
            return Err(BeatImportError::TooLarge {
                source,
                bytes: bytes.len() as u64,
                max_bytes: MAX_IMPORT_BEAT_FILE_BYTES,
            });
        }
        match extension.as_str() {
            "csv" => Self::plan_csv(project, &bytes, source),
            _ => Self::plan_beats_json(project, &bytes, source),
        }
    }

    /// 提案的操作条数。
    #[must_use]
    pub fn op_count(&self) -> usize {
        self.ops.len()
    }

    /// 确认提案：把整批 ops 交给**恰好一次**提交。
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
        declared_bpm: Option<f64>,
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
        if times.len() > MAX_IMPORT_BEAT_POINTS {
            let detail = format!(
                "beat count {} exceeds maximum {MAX_IMPORT_BEAT_POINTS}",
                times.len()
            );
            return Err(BeatImportError::Parse { source, detail });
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

        // ISS-MXX6SYRQ：毫秒精度时间戳的量化误差（0.5–1 ms）会让逐拍 BPM 抖动 ~0.2%，
        // 旧 1e-6 相对容差把恒速文件误判成逐拍变速并写出一串速度点。这里：
        // 以总跨度均值估计基准（而不是第一拍，避免首拍离群带偏全体），
        // 容差取时间戳量化量级（1.5 ms）与 0.01% 时值中较大者。
        let mean_interval = (times[times.len() - 1] - times[0]) / (times.len() - 1) as f64;
        let base_raw = 60.0 / mean_interval;
        let base = (base_raw * BPM_SCALE).round() / BPM_SCALE;
        if !base.is_finite() || !(MIN_BPM..=MAX_BPM).contains(&base) {
            return Err(BeatImportError::BpmOutOfRange {
                index: 0,
                bpm: base,
            });
        }
        let tolerance_s = 0.0015_f64.max(mean_interval * 1e-4);
        let uniform = (0..times.len() - 1).all(|index| {
            let interval = times[index + 1] - times[index];
            (interval - mean_interval).abs() <= tolerance_s
        });
        let mut ops = vec![Op::SetTempo {
            old_bpm: project.bpm,
            new_bpm: base,
        }];
        let mut tempo_points = BTreeMap::new();
        if !uniform {
            for (index, &bpm) in bpms.iter().enumerate() {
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
            first_beat_offset_s: times[0],
            declared_bpm,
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

#[cfg(test)]
mod bom_and_metadata_tests {
    use super::*;

    #[test]
    fn csv_and_json_with_utf8_bom_parse_and_capture_offset_and_bpm() {
        let project = YebanProjectV1::default();

        let csv_no_hdr = "\u{FEFF}5.0\n5.5\n6.0\n";
        let plan_csv =
            BeatImportProposal::plan_csv(&project, csv_no_hdr.as_bytes(), "bom.csv").unwrap();
        assert_eq!(plan_csv.beat_count, 3);
        assert_eq!(plan_csv.uniform_bpm, Some(120.0));
        assert!((plan_csv.first_beat_offset_s - 5.0).abs() < 1e-9);

        let csv_hdr = "\u{FEFF}time\n0.0\n0.5\n1.0\n";
        let plan_hdr =
            BeatImportProposal::plan_csv(&project, csv_hdr.as_bytes(), "hdr.csv").unwrap();
        assert_eq!(plan_hdr.beat_count, 3);

        let json_bom = "\u{FEFF}{\"bpm\": 60.0, \"beats\": [2.0, 2.5, 3.0]}";
        let plan_json =
            BeatImportProposal::plan_beats_json(&project, json_bom.as_bytes(), "beats.json")
                .unwrap();
        assert_eq!(plan_json.beat_count, 3);
        assert_eq!(plan_json.uniform_bpm, Some(120.0));
        assert!((plan_json.first_beat_offset_s - 2.0).abs() < 1e-9);
        assert_eq!(plan_json.declared_bpm, Some(60.0));
    }
}

#[cfg(test)]
mod uniform_jitter_tests {
    use super::*;

    #[test]
    fn millisecond_jitter_constant_tempo_stays_uniform() {
        let project = YebanProjectV1::default();
        let interval = 60.0_f64 / 90.0;
        let jitter_ms = [
            0.0_f64, 0.4, -0.5, 0.3, -0.2, 0.5, -0.4, 0.1, 0.0, -0.3, 0.2,
        ];
        let mut csv = String::new();
        for (index, jitter) in jitter_ms.iter().enumerate() {
            let time = index as f64 * interval + jitter / 1000.0;
            csv.push_str(&format!("{time:.6}\n"));
        }
        let plan = BeatImportProposal::plan_csv(&project, csv.as_bytes(), "jitter.csv").unwrap();
        assert!(
            plan.uniform_bpm.is_some(),
            "90 BPM ±0.5ms jitter must stay uniform: uniform={:?} tempo_points={}",
            plan.uniform_bpm,
            plan.tempo_points.len()
        );
        assert!(
            plan.tempo_points.is_empty(),
            "uniform file must not emit per-beat tempo points: {:?}",
            plan.tempo_points
        );
        assert!((plan.uniform_bpm.unwrap() - 90.0).abs() < 0.05);
    }
}

#[cfg(test)]
mod plan_file_guard_tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "yeban-beat-guard-{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// T-FIX-2020877：目录冒充 .csv 必须在 open 前被 stat 拒绝为
    /// `NotAFile`，而不是落进读盘错误。
    #[test]
    fn directory_named_csv_is_rejected_as_not_a_file() {
        let dir = temp_dir("dir");
        let path = dir.join("beats.csv");
        std::fs::create_dir_all(&path).expect("mkdir beats.csv");
        let error = BeatImportProposal::plan_file(&YebanProjectV1::default(), &path)
            .expect_err("directory must be rejected");
        assert!(
            matches!(error, BeatImportError::NotAFile { .. }),
            "expected NotAFile, got {error:?}"
        );
    }

    /// T-FIX-2020877：超过字节上限的常规文件响亮 `TooLarge`，不截断读。
    #[test]
    fn oversized_regular_file_is_rejected_as_too_large() {
        let dir = temp_dir("big");
        let path = dir.join("beats.csv");
        let file = std::fs::File::create(&path).expect("create sparse beats.csv");
        file.set_len(MAX_IMPORT_BEAT_FILE_BYTES + 1)
            .expect("sparse resize");
        drop(file);
        let error = BeatImportProposal::plan_file(&YebanProjectV1::default(), &path)
            .expect_err("oversized file must be rejected");
        assert!(
            matches!(
                error,
                BeatImportError::TooLarge {
                    bytes,
                    max_bytes,
                    ..
                } if bytes == MAX_IMPORT_BEAT_FILE_BYTES + 1
                    && max_bytes == MAX_IMPORT_BEAT_FILE_BYTES
            ),
            "expected TooLarge at cap+1, got {error:?}"
        );
    }

    /// T-FIX-2020877：FIFO（无写者）与指向 FIFO / `/dev/zero` 的符号
    /// 链接必须由 stat 立即拒绝，⛔ 不得 open 后永久挂死或无界读；
    /// 扩展名校验在 stat/open 之前，`.wav` FIFO 同样立即响亮报错。
    #[cfg(unix)]
    #[test]
    fn fifo_and_device_symlinks_are_rejected_without_opening() {
        let dir = temp_dir("fifo");
        let fifo = dir.join("pipe.csv");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo available on unix test hosts");
        assert!(status.success(), "mkfifo failed: {status}");

        let project = YebanProjectV1::default();
        let error = BeatImportProposal::plan_file(&project, &fifo)
            .expect_err("FIFO must be rejected, not opened");
        assert!(
            matches!(error, BeatImportError::NotAFile { .. }),
            "expected NotAFile for FIFO, got {error:?}"
        );

        let fifo_link = dir.join("link.csv");
        std::os::unix::fs::symlink(&fifo, &fifo_link).expect("symlink to FIFO");
        let error = BeatImportProposal::plan_file(&project, &fifo_link)
            .expect_err("symlink to FIFO must be rejected, not opened");
        assert!(
            matches!(error, BeatImportError::NotAFile { .. }),
            "expected NotAFile for symlink to FIFO, got {error:?}"
        );

        let zero_link = dir.join("zero.csv");
        std::os::unix::fs::symlink("/dev/zero", &zero_link).expect("symlink to /dev/zero");
        let error = BeatImportProposal::plan_file(&project, &zero_link)
            .expect_err("/dev/zero symlink must be rejected, not read unbounded");
        assert!(
            matches!(error, BeatImportError::NotAFile { .. }),
            "expected NotAFile for /dev/zero symlink, got {error:?}"
        );

        let wav_fifo = dir.join("pipe.wav");
        std::os::unix::fs::symlink(&fifo, &wav_fifo).expect("symlink .wav to FIFO");
        let error = BeatImportProposal::plan_file(&project, &wav_fifo)
            .expect_err(".wav FIFO must fail extension check before any open");
        assert!(
            matches!(error, BeatImportError::Parse { .. }),
            "expected extension Parse error for .wav FIFO, got {error:?}"
        );
    }

    /// 守卫不得误伤合法常规文件：普通 .csv 仍可规划。
    #[test]
    fn regular_csv_file_still_plans() {
        let dir = temp_dir("ok");
        let path = dir.join("beats.csv");
        std::fs::write(&path, "0.0\n0.5\n1.0\n").expect("write beats.csv");
        let plan = BeatImportProposal::plan_file(&YebanProjectV1::default(), &path)
            .expect("regular csv plans");
        assert_eq!(plan.beat_count, 3);
        assert_eq!(plan.uniform_bpm, Some(120.0));
    }
}
