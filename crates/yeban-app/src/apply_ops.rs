//! `--apply-ops <ops.json>` —— 批量编辑（ops）的**批处理**出口。

use std::path::{Path, PathBuf};
use std::str::FromStr as _;

use serde_json::Value;
use yeban_mcp::domain::error::{Fault, from_model};
use yeban_mcp::domain::notes::{self, NoteOp};
use yeban_mcp::tools::ErrorCode;
use yeban_model::{EntityId, Op, OpOrigin, YebanProjectV1};

/// 真执行的回执前缀（稳定前缀，判据与脚本据此切片）。
pub const RECEIPT_PREFIX: &str = "applied-ops:";
/// 干跑的回执前缀。
pub const DRY_RUN_RECEIPT_PREFIX: &str = "applied-ops-dryrun:";

/// 一次真实执行的实测读数（回执行的**唯一**来源：⛔ 不从入参抄）。
#[derive(Debug)]
pub struct ApplyOpsReport {
    /// ops 文件路径（原样回显）。
    pub file: PathBuf,
    /// 输入的 NoteOp 条数（`parse_ops` 之后）。
    pub note_ops: usize,
    /// 编译出的模型 `Op` 条数。
    pub model_ops: usize,
    /// 去重后的 kind 列表（首次出现序）。
    pub kinds: Vec<&'static str>,
    /// 提交后的提交总数（`UndoDisplay::commit_count`，模型读数）。
    pub commit_count: usize,
    /// 还能撤销的步数（`UndoDisplay::undoable`）。
    pub undoable: usize,
}

impl ApplyOpsReport {
    /// 回执行（**一行**，字段顺序即契约）。
    #[must_use]
    pub fn line(&self) -> String {
        let kinds = self.kinds.join(",");
        if self.model_ops == 0 {
            return format!(
                "{RECEIPT_PREFIX} file={} noteOps={} modelOps=0 kinds={kinds} \
                 commit_count={} undoable={} (编译出 0 条模型操作, 工程未改, 未提交)",
                self.file.display(),
                self.note_ops,
                self.commit_count,
                self.undoable,
            );
        }
        format!(
            "{RECEIPT_PREFIX} file={} noteOps={} modelOps={} kinds={kinds} \
             commit_count={} undoable={}",
            self.file.display(),
            self.note_ops,
            self.model_ops,
            self.commit_count,
            self.undoable,
        )
    }
}

/// 一次干跑的实测读数（**没有**提交，因此没有 `commit_count` / `undoable`）。
#[derive(Debug)]
pub struct ApplyOpsDryRunReport {
    /// ops 文件路径（原样回显）。
    pub file: PathBuf,
    /// 输入的 NoteOp 条数（`parse_ops` 之后）。
    pub note_ops: usize,
    /// 编译出的模型 `Op` 条数。
    pub model_ops: usize,
    /// 去重后的 kind 列表（首次出现序）。
    pub kinds: Vec<&'static str>,
}

impl ApplyOpsDryRunReport {
    /// 回执行（**一行**，字段顺序即契约；`written=no` 是干跑的全部保证）。
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "{DRY_RUN_RECEIPT_PREFIX} file={} noteOps={} modelOps={} kinds={} written=no",
            self.file.display(),
            self.note_ops,
            self.model_ops,
            self.kinds.join(","),
        )
    }
}

/// `--apply-ops` / `--dry-run` 的失败（退出码由 `cli::CliError` 统一给）。
#[derive(Debug)]
pub enum ApplyOpsError {
    /// ops 文件读不到或不是合法 JSON（落盘层之外唯一的人话档）。
    Io {
        /// ops 文件路径。
        path: PathBuf,
        /// 读失败 / 解析失败的原文。
        source: String,
    },
    /// 领域失败（`parse_ops` / `compile` / 模拟 / 提交的 `Fault` 原文）。
    Fault(Box<Fault>),
}

impl ApplyOpsError {
    /// 稳定错误码（`CliError::ApplyOps::code` 的**唯一**来源，⛔ 不从文案里正则抠）。
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io { .. } => "IO_ERROR",
            Self::Fault(fault) => match fault.as_ref() {
                Fault::Domain { code, .. } => code.as_str(),
                Fault::Impl { .. } => "INTERNAL_ERROR",
            },
        }
    }

    /// 人话原因（`CliError::ApplyOps::reason` 的**唯一**来源：原文逐字带出去）。
    #[must_use]
    pub fn reason(&self) -> String {
        match self {
            Self::Io { source, .. } => source.clone(),
            Self::Fault(fault) => match fault.as_ref() {
                Fault::Domain { message, .. } => message.clone(),
                Fault::Impl { error } => format!("{error:?}"),
            },
        }
    }
}

impl core::fmt::Display for ApplyOpsError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(formatter, "读 ops 文件 `{}` 失败: {source}", path.display())
            }
            Self::Fault(fault) => match fault.as_ref() {
                Fault::Domain { message, .. } => write!(formatter, "{message}"),
                Fault::Impl { error } => write!(formatter, "ops 执行失败（实现级）: {error:?}"),
            },
        }
    }
}

/// 解析好的编译产物（真执行与干跑共用：⛔ 两条路不各走一遍解析）。
struct CompiledBatch {
    /// 输入的 NoteOp 条数。
    note_ops: usize,
    /// 去重后的 kind 列表（首次出现序）。
    kinds: Vec<&'static str>,
    /// 编译出的模型 `Op`（按批内投影顺序）。
    model_ops: Vec<Op>,
}

fn fault(code: ErrorCode, message: String) -> ApplyOpsError {
    ApplyOpsError::Fault(Box::new(Fault::domain(code, message)))
}

/// 从 JSON 对象里读一个可选的 ULID 身份（缺席 / `null` ⇒ `None`）。
fn read_optional_id(
    object: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<Option<EntityId>, ApplyOpsError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => EntityId::from_str(text).map(Some).map_err(|error| {
            fault(
                ErrorCode::InvalidParameterRange,
                format!("`{field}` 不是合法 ULID: {error}"),
            )
        }),
        Some(other) => Err(fault(
            ErrorCode::InvalidParameterRange,
            format!("`{field}` 必须是 ULID 字符串, 收到: {other}"),
        )),
    }
}

/// 读文件 → 解析 → 编译（真执行与干跑的**公共前缀**）。
fn load_and_compile(project: &YebanProjectV1, path: &Path) -> Result<CompiledBatch, ApplyOpsError> {
    let text = std::fs::read_to_string(path).map_err(|error| ApplyOpsError::Io {
        path: path.to_path_buf(),
        source: error.to_string(),
    })?;
    let value: Value = serde_json::from_str(&text).map_err(|error| ApplyOpsError::Io {
        path: path.to_path_buf(),
        source: format!("ops JSON 解析失败: {error}"),
    })?;
    let object = value.as_object().ok_or_else(|| {
        fault(
            ErrorCode::InvalidParameterRange,
            "ops 文件顶层必须是对象（`yeban_edit_notes` 的实参形状：{\"trackId\"?, \"clipId\"?, \"ops\": [...]}），不是数组".to_owned(),
        )
    })?;
    let raw_ops = object.get("ops").ok_or_else(|| {
        fault(
            ErrorCode::InvalidParameterRange,
            "ops 文件缺少 `ops`（必须是 `yeban_edit_notes` 的实参对象，含 `ops` 数组）".to_owned(),
        )
    })?;
    let note_ops =
        notes::parse_ops(raw_ops).map_err(|error| ApplyOpsError::Fault(Box::new(error)))?;
    let mut kinds: Vec<&'static str> = Vec::new();
    for op in &note_ops {
        let kind = op.kind_name();
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    let (track_id, clip_id) = if NoteOp::all_ops_address_their_own_track(&note_ops) {
        // T-FIX-2020697: 自带目标音轨的形态（如 `duplicateClip` 摆放）
        // 源片段仍读顶层 `clipId`，不能随音轨一起置零。
        let clip_id = if NoteOp::envelope_clip_required(&note_ops) {
            read_optional_id(object, "clipId")?.ok_or_else(|| {
                fault(
                    ErrorCode::InvalidParameterRange,
                    "缺少 `clipId`：这批里有形态需要顶层 clipId（目标片段）".to_owned(),
                )
            })?
        } else {
            EntityId::default()
        };
        (EntityId::default(), clip_id)
    } else {
        let track_id = read_optional_id(object, "trackId")?.ok_or_else(|| {
            fault(
                ErrorCode::InvalidParameterRange,
                "缺少 `trackId`：这批里有形态需要顶层 trackId（目标片段所在的音轨）；全是自带寻址的形态时才可省".to_owned(),
            )
        })?;
        let clip_id = if NoteOp::envelope_clip_required(&note_ops) {
            read_optional_id(object, "clipId")?.ok_or_else(|| {
                fault(
                    ErrorCode::InvalidParameterRange,
                    "缺少 `clipId`：这批里有音符级形态需要顶层 clipId（目标片段）".to_owned(),
                )
            })?
        } else {
            EntityId::default()
        };
        (track_id, clip_id)
    };
    let model_ops = notes::compile(project, &track_id, &clip_id, &note_ops)
        .map_err(|error| ApplyOpsError::Fault(Box::new(error)))?;
    Ok(CompiledBatch {
        note_ops: note_ops.len(),
        kinds,
        model_ops,
    })
}

/// 真执行：解析 → 编译 → **一次提交**，返回提交后的工程与实测读数。
pub fn apply_ops(
    project: &crate::undo::SharedProject,
    path: &Path,
    history_dag: &[u8],
) -> Result<
    (
        YebanProjectV1,
        Option<yeban_model::CommitGraph>,
        ApplyOpsReport,
    ),
    ApplyOpsError,
> {
    let compiled = {
        let borrowed = project.borrow();
        load_and_compile(&borrowed, path)?
    };
    if compiled.model_ops.is_empty() {
        return Ok((
            std::mem::take(&mut *project.borrow_mut()),
            None,
            ApplyOpsReport {
                file: path.to_path_buf(),
                note_ops: compiled.note_ops,
                model_ops: 0,
                kinds: compiled.kinds,
                commit_count: 0,
                undoable: 0,
            },
        ));
    }
    let model_ops_len = compiled.model_ops.len();
    let now = crate::host::now_ms();
    let session =
        crate::undo::session_from_archive("<cli:apply-ops>", project.clone(), history_dag, now)
            .map_err(|error| fault(ErrorCode::Conflict, format!("建撤销会话失败: {error}")))?;
    let (display, graph) = {
        let port = crate::undo::UndoPort::new(session);
        port.commit_ops_with_origin(now, OpOrigin::Import, "cli --apply-ops", compiled.model_ops)
            .map_err(|error| fault(ErrorCode::Conflict, format!("提交被拒: {error}")))?;
        (port.display(), port.graph())
    };
    Ok((
        std::mem::take(&mut *project.borrow_mut()),
        Some(graph),
        ApplyOpsReport {
            file: path.to_path_buf(),
            note_ops: compiled.note_ops,
            model_ops: model_ops_len,
            kinds: compiled.kinds,
            commit_count: display.commit_count,
            undoable: display.undoable,
        },
    ))
}

/// 干跑：解析 → 编译 → 在**克隆**上模拟施加 + 校验，不碰原工程、不写盘。
pub fn dry_run_ops(
    project: &YebanProjectV1,
    path: &Path,
) -> Result<ApplyOpsDryRunReport, ApplyOpsError> {
    let compiled = load_and_compile(project, path)?;
    let mut simulated = project.clone();
    Op::Batch {
        ops: compiled.model_ops.clone(),
        description: "cli --apply-ops dry-run".to_owned(),
    }
    .apply(&mut simulated)
    .map_err(|error| ApplyOpsError::Fault(Box::new(from_model("ops 模拟", &error))))?;
    simulated
        .validate()
        .map_err(|error| ApplyOpsError::Fault(Box::new(from_model("ops 结果校验", &error))))?;
    Ok(ApplyOpsDryRunReport {
        file: path.to_path_buf(),
        note_ops: compiled.note_ops,
        model_ops: compiled.model_ops.len(),
        kinds: compiled.kinds,
    })
}
