//! `yeban_export_logic` 的领域实现：把活跃工程写成一个 `.logicx` bundle。
//!
//! ## 为什么这里不另造一份映射
//!
//! Logic 的 `ProjectData` 分块布局与 bplist00 编码器只有一份，住在
//! [`yeban_render::logic`]（GUI 的 `crates/yeban-app/src/export_logic.rs` 也调用它）。
//! 本模块只做三件 MCP 侧必须自己负责的事：
//!
//! 1. 校验实参、补 `.logicx` 后缀、做落点与工程文件冲突预检；
//! 2. 调 `build_bundle_from_donor` 拿到**内存里的**相对路径 → 字节；
//! 3. 经 [`super::store::write_project_atomic_with_details`] 逐文件原子落盘，
//!    把每个文件的 `Durability` 警告去重后并进回执。
//!
//! 映射损失表（`LogicLoss`）**原样**转成回执里的 `losses[]`，不裁剪、不重排。
//!
//! ## feature 门
//!
//! `yeban-render` 的 `logic` 模块只在 `experimental-logic-export` 下存在
//! （`AGENTS.md` §2 红线 6）。`yeban-mcp` 的默认 feature 为空；要在本工具里真的导出，
//! 构建时必须开 `experimental-logic-export`。默认构建里本工具仍在注册表里（契约与
//! census 是静态读数），但调用会响亮返回 `RENDER_FAILED` + `featureNotCompiled`，
//! ⛔ 不静默降级、不假装成功。
//!
//! ## 多文件 bundle 的"不留半文件"
//!
//! 单文件落盘走 `ARCH-SEC-004`（同目录临时文件 + fsync + rename），因此**任何单个
//! 文件**都不会出现半截。bundle 是多文件产物，跨文件没有事务；本模块在写盘前把
//! 所有落点预检完（冲突 ⇒ 一个字节都不写），中途失败时清理**本次新建**的文件
//! （`existedBefore:false`），并在错误 data 里如实给出 `completedFiles` /
//! `failedFile` / `nextStep`。覆盖过的旧文件不能回滚 —— 那是用户盘上的既有数据，
//! 删掉比留一个如实的失败更危险。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::error::Fault;
use super::store;
use super::{Domain, Plan};
use crate::tools::{ErrorCode, ToolCall, ToolResponse};

/// `.logicx` bundle 的扩展名（与 GUI 侧 `LOGIC_BUNDLE_EXTENSION` 同一取值）。
pub const LOGIC_BUNDLE_EXTENSION: &str = ".logicx";

/// 写进目录名的 alternative 编号（与 GUI 侧 `LOGIC_ALTERNATIVE` 同一取值）。
pub const LOGIC_ALTERNATIVE: &str = "000";

/// bundle 内一个文件的落盘前读数。
#[derive(Clone, Debug)]
pub struct LogicFile {
    /// bundle 内相对路径。
    pub relative: String,
    /// 文件字节。
    pub bytes: Vec<u8>,
    /// 写盘前该落点是否已存在（失败清理只删本次**新建**的文件）。
    pub existed_before: bool,
}

/// 一次已生成、等待 `apply` 落盘的 Logic 导出。
#[derive(Clone, Debug)]
pub struct LogicArtifact {
    /// 实际 bundle 目录（已补 `.logicx`）。
    pub directory: PathBuf,
    /// 待落盘文件（`BTreeMap` 的确定顺序）。
    pub files: Vec<LogicFile>,
    /// 写进 `ProjectData` 的 region 条数。
    pub mapped_regions: usize,
    /// 写进 `ProjectData` 的音符事件数。
    pub mapped_notes: usize,
    /// 映射损失表（`entity` / `reason` 两键，原样来自 `yeban-render`）。
    pub losses: Vec<Value>,
    /// 规范化后的 alternative 目录名。
    pub alternative: String,
    /// 写进 `MetaData.plist` 的 variant 名。
    pub variant: String,
}

impl LogicArtifact {
    /// `dryRun` 预览与成功回执共用的**非落盘**读数。
    #[must_use]
    pub fn preview(&self) -> Value {
        let files: Vec<Value> = self
            .files
            .iter()
            .map(|file| {
                json!({
                    "path": file.relative,
                    "bytes": file.bytes.len(),
                })
            })
            .collect();
        let bytes_total: usize = self.files.iter().map(|file| file.bytes.len()).sum();
        json!({
            "directory": self.directory.display().to_string(),
            "files": files,
            "fileCount": self.files.len(),
            "bytesTotal": bytes_total,
            "mappedRegions": self.mapped_regions,
            "mappedNotes": self.mapped_notes,
            "losses": self.losses,
            "alternative": self.alternative,
            "variant": self.variant,
            "durabilityWarnings": [],
        })
    }
}

/// 把 `--export-logic` 的取值补成以 `.logicx` 结尾（`#200`，与 GUI 同一语义）。
#[must_use]
pub fn logic_bundle_directory(path: &Path) -> PathBuf {
    let Some(name) = path.file_name() else {
        return path.to_path_buf();
    };
    if name
        .to_string_lossy()
        .to_ascii_lowercase()
        .ends_with(LOGIC_BUNDLE_EXTENSION)
    {
        return path.to_path_buf();
    }
    let mut suffixed = name.to_os_string();
    suffixed.push(LOGIC_BUNDLE_EXTENSION);
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(suffixed),
        _ => PathBuf::from(suffixed),
    }
}

fn parent_dir(path: &Path) -> PathBuf {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

fn invalid(message: impl Into<String>, data: Value) -> Fault {
    Fault::domain_with_data(ErrorCode::InvalidParameterRange, message, data)
}

fn next_step(action: &str, tool: &str) -> Value {
    json!({ "tool": tool, "action": action })
}

/// 校验实参并生成 bundle 字节（**不落盘**；`dryRun` 与真调用共用这一半）。
///
/// # Errors
///
/// - `NO_ACTIVE_PROJECT`：没有活跃工程；
/// - `INVALID_PARAMETER_RANGE`：`path` 缺失/空/非字符串、落点被文件挡住、
///   bundle 内相对路径非法或目标落点被目录挡住；
/// - `RENDER_FAILED`：本构建未开 `experimental-logic-export`（`featureNotCompiled`）。
pub fn build(domain: &Domain, call: &ToolCall) -> Result<LogicArtifact, Fault> {
    let project = super::require_active(domain)?;
    let project_path = domain.active_path().ok_or_else(super::no_active_project)?;

    let raw = match call.arguments.get("path") {
        Some(Value::String(text)) if !text.trim().is_empty() => PathBuf::from(text),
        Some(other) => {
            return Err(invalid(
                "`path` 必须是非空字符串（.logicx bundle 目录；缺后缀时自动补）",
                json!({ "field": "path", "received": other, "errorKind": "pathNotString" }),
            ));
        }
        None => {
            return Err(invalid(
                "`path` 是必填实参：Logic 导出要写出一个 .logicx bundle 目录",
                json!({ "field": "path", "errorKind": "missingPath" }),
            ));
        }
    };

    let directory = logic_bundle_directory(&raw);

    // 落点预检：目录被普通文件挡住 / 父级不是目录 ⇒ 一个字节都不写。
    if directory.exists() && !directory.is_dir() {
        return Err(invalid(
            format!("`path` 已存在但不是目录: {}", directory.display()),
            json!({
                "field": "path",
                "path": directory.display().to_string(),
                "errorKind": "notADirectory",
                "nextStep": next_step("换一个未被普通文件占用的目录名，或先移走该文件", "yeban_export_logic"),
            }),
        ));
    }
    let parent = parent_dir(&directory);
    if parent.exists() && !parent.is_dir() {
        return Err(invalid(
            format!("bundle 目录的父级不是目录: {}", parent.display()),
            json!({
                "field": "path",
                "parent": parent.display().to_string(),
                "errorKind": "parentNotADirectory",
                "nextStep": next_step("把 path 指到一个父级已经是目录的位置", "yeban_export_logic"),
            }),
        ));
    }
    super::store::guard_directory_output(&directory, Some(project_path))?;

    #[cfg(feature = "experimental-logic-export")]
    {
        let variant = if project.title.trim().is_empty() {
            "Yeban Arrangement".to_owned()
        } else {
            project.title.clone()
        };
        let bundle = yeban_render::logic::build_bundle_from_donor(
            project,
            LOGIC_ALTERNATIVE,
            variant.as_str(),
        );
        let mut files = Vec::with_capacity(bundle.files.len());
        for (relative, bytes) in bundle.files {
            // bundle 内相对路径必须留在目录内（映射器产生的名字也不能带 `..`）。
            let relative_path = Path::new(&relative);
            if relative_path.is_absolute()
                || relative_path
                    .components()
                    .any(|component| matches!(component, std::path::Component::ParentDir))
            {
                return Err(Fault::domain_with_data(
                    ErrorCode::RenderFailed,
                    format!("bundle 内相对路径逃出目标目录: {relative}"),
                    json!({
                        "errorKind": "bundlePathEscape",
                        "path": relative,
                        "nextStep": next_step("报告映射器缺陷；不要落盘这份 bundle", "yeban_export_logic"),
                    }),
                ));
            }
            let target = directory.join(&relative);
            if target.exists() && target.is_dir() {
                return Err(invalid(
                    format!("bundle 内落点已存在且是目录: {}", target.display()),
                    json!({
                        "field": "path",
                        "conflictingPath": target.display().to_string(),
                        "errorKind": "conflictingPath",
                        "nextStep": next_step("换一个空的 bundle 目录，或先移走同名目录", "yeban_export_logic"),
                    }),
                ));
            }
            super::store::guard_generated_file_output(&target, Some(project_path))?;
            let existed_before = target.exists();
            files.push(LogicFile {
                relative,
                bytes,
                existed_before,
            });
        }
        let losses = bundle
            .losses
            .into_iter()
            .map(|loss| json!({ "entity": loss.entity, "errorKind": loss.reason }))
            .collect();
        Ok(LogicArtifact {
            directory,
            files,
            mapped_regions: bundle.mapped_regions,
            mapped_notes: bundle.mapped_notes,
            losses,
            alternative: bundle.alternative,
            variant,
        })
    }

    #[cfg(not(feature = "experimental-logic-export"))]
    {
        let _ = (project, project_path, directory);
        Err(Fault::domain_with_data(
            ErrorCode::RenderFailed,
            "本构建未启用 Logic 导出（yeban-render 的 `experimental-logic-export` 未编译）",
            json!({
                "errorKind": "featureNotCompiled",
                "feature": "experimental-logic-export",
                "nextStep": next_step(
                    "用 `cargo build -p yeban-mcp --features experimental-logic-export` 重新构建，再调用本工具",
                    "yeban_export_logic"
                ),
            }),
        ))
    }
}

/// 落盘整份 bundle；失败时清理本次新建的文件并把已完成清单带回。
///
/// # Errors
///
/// 建目录失败 / 某个文件原子落盘失败 ⇒ 原样保留 [`store`] 的错误码，
/// 并把 `completedFiles` / `failedFile` / `nextStep` 并进 data。
pub fn apply(artifact: &LogicArtifact) -> Result<ToolResponse, Fault> {
    let mut created_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut created_files: Vec<PathBuf> = Vec::new();
    let mut completed: Vec<Value> = Vec::new();
    let mut durability_warnings: Vec<String> = Vec::new();

    let cleanup_new_files = |created_files: &[PathBuf], created_dirs: &BTreeSet<PathBuf>| {
        for path in created_files.iter().rev() {
            let _ = std::fs::remove_file(path);
        }
        // 由深到浅删空目录：只删本次创建、且已空的目录。
        for dir in created_dirs.iter().rev() {
            let _ = std::fs::remove_dir(dir);
        }
    };

    for file in &artifact.files {
        let target = artifact.directory.join(&file.relative);
        if let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
            && !parent.exists()
        {
            if let Err(source) = std::fs::create_dir_all(parent) {
                cleanup_new_files(&created_files, &created_dirs);
                return Err(Fault::domain_with_data(
                    ErrorCode::IoError,
                    format!("创建 bundle 子目录失败: {}", parent.display()),
                    json!({
                        "errorKind": "createDirectoryFailed",
                        "directory": artifact.directory.display().to_string(),
                        "path": parent.display().to_string(),
                        "source": source.to_string(),
                        "completedFiles": completed,
                        "failedFile": file.relative,
                        "orphanedFiles": [],
                        "nextStep": next_step(
                            "检查父目录写权限；本次新建的文件已清理，可原样重试",
                            "yeban_export_logic"
                        ),
                    }),
                ));
            }
            // 记录本次新建的最深一级（cleanup 只需要能删掉的空目录）。
            created_dirs.insert(parent.to_path_buf());
        }

        let outcome = store::write_project_atomic_with_details(&target, &file.bytes);
        match outcome {
            Ok(written) => {
                if !file.existed_before {
                    created_files.push(target.clone());
                }
                if let Some(warning) = written.durability.warning()
                    && !durability_warnings.iter().any(|old| old == warning)
                {
                    durability_warnings.push(warning.to_owned());
                }
                let bytes = std::fs::metadata(&target)
                    .map_or(file.bytes.len(), |metadata| metadata.len() as usize);
                completed.push(json!({
                    "path": file.relative,
                    "bytes": bytes,
                    "tempName": written.temp_name,
                }));
            }
            Err(error) => {
                cleanup_new_files(&created_files, &created_dirs);
                let (code, message, existing_data) = match error {
                    Fault::Domain {
                        code,
                        message,
                        data,
                    } => (code, message, data),
                    Fault::Impl { error } => return Err(Fault::Impl { error }),
                };
                let mut data = match existing_data {
                    Some(Value::Object(map)) => map,
                    _ => Map::new(),
                };
                data.insert("errorKind".to_owned(), Value::from("logicWriteFailed"));
                data.insert(
                    "directory".to_owned(),
                    Value::from(artifact.directory.display().to_string()),
                );
                data.insert("failedFile".to_owned(), Value::from(file.relative.clone()));
                data.insert("completedFiles".to_owned(), Value::Array(completed));
                data.insert(
                    "orphanedFiles".to_owned(),
                    Value::Array(Vec::<Value>::new()),
                );
                data.insert(
                    "nextStep".to_owned(),
                    next_step(
                        "检查失败文件的父目录/权限后原样重试；本次新建的文件已清理，覆盖过的旧文件无法回滚",
                        "yeban_export_logic",
                    ),
                );
                return Err(Fault::domain_with_data(code, message, Value::Object(data)));
            }
        }
    }

    let mut data = artifact.preview();
    if let Value::Object(map) = &mut data {
        map.insert("files".to_owned(), Value::Array(completed));
        map.insert(
            "durabilityWarnings".to_owned(),
            Value::Array(durability_warnings.into_iter().map(Value::from).collect()),
        );
    }
    Ok(ToolResponse::success(data))
}

/// 工具入口：组装 [`Plan::ExportLogic`]。
///
/// # Errors
///
/// 见 [`build`]。
pub fn plan(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    Ok(Plan::ExportLogic {
        artifact: Box::new(build(domain, call)?),
    })
}
