//! `yeban_export_als` 的领域实现：把活跃工程写成一个 `.als` 文件。

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::error::Fault;
use super::store;
use super::{Domain, Plan};
use crate::tools::{ToolCall, ToolResponse};

/// 一次已生成、等待 `apply` 落盘的 ALS 导出。
#[derive(Clone, Debug)]
pub struct AlsArtifact {
    /// 最终落点（调用方给的那个路径）。
    pub path: PathBuf,
    /// 已编码好的 `.als` 字节。
    pub bytes: Vec<u8>,
    /// 写进 XML 的音轨数（含 Master）。
    pub mapped_tracks: usize,
    /// 写进 XML 的片段数。
    pub mapped_clips: usize,
    /// 写进 XML 的音符事件数。
    pub mapped_notes: usize,
    /// 映射损失表（`entity` / `reason` / `bouncedToAudio` 三键）。
    pub losses: Vec<Value>,
}

impl AlsArtifact {
    /// `dryRun` 预览与成功回执共用的**非落盘**读数。
    #[must_use]
    pub fn preview(&self) -> Value {
        json!({
            "path": self.path.display().to_string(),
            "bytes": self.bytes.len(),
            "tempName": Value::Null,
            "durabilityWarning": Value::Null,
            "mappedTracks": self.mapped_tracks,
            "mappedClips": self.mapped_clips,
            "mappedNotes": self.mapped_notes,
            "losses": self.losses,
        })
    }
}

fn parent_dir(path: &Path) -> PathBuf {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

fn invalid(message: impl Into<String>, data: Value) -> Fault {
    Fault::invalid_param(message, data)
}

fn next_step(action: &str, tool: &str) -> Value {
    json!({ "tool": tool, "action": action })
}

/// 校验实参并生成 `.als` 字节（**不落盘**；`dryRun` 与真调用共用这一半）。
pub fn build(domain: &Domain, call: &ToolCall) -> Result<AlsArtifact, Fault> {
    let project = super::require_active(domain)?;
    let project_path = domain.active_path().ok_or_else(super::no_active_project)?;

    let path = match call.arguments.get("path") {
        Some(Value::String(text)) if !text.trim().is_empty() => {
            store::expand_tilde_path(Path::new(text))?
        }
        Some(other) => {
            return Err(invalid(
                "`path` 必须是非空字符串（.als 文件落点）",
                json!({ "field": "path", "received": other, "errorKind": "pathNotString" }),
            ));
        }
        None => {
            return Err(invalid(
                "`path` 是必填实参：ALS 导出要写出一个 .als 文件",
                json!({ "field": "path", "errorKind": "missingPath" }),
            ));
        }
    };

    if path.exists() && path.is_dir() {
        return Err(invalid(
            format!("`path` 已存在且是目录: {}", path.display()),
            json!({
                "field": "path",
                "path": path.display().to_string(),
                "errorKind": "targetIsDirectory",
                "nextStep": next_step("把 path 指到一个文件落点（不是目录）", "yeban_export_als"),
            }),
        ));
    }
    let parent = parent_dir(&path);
    if parent.exists() && !parent.is_dir() {
        return Err(invalid(
            format!("`path` 的父级不是目录: {}", parent.display()),
            json!({
                "field": "path",
                "parent": parent.display().to_string(),
                "errorKind": "parentNotADirectory",
                "nextStep": next_step("把 path 指到一个父级已经是目录的位置", "yeban_export_als"),
            }),
        ));
    }
    if !parent.is_dir() {
        return Err(Fault::io_error(
            format!("`path` 的父目录不存在: {}", parent.display()),
            json!({
                "field": "path",
                "parent": parent.display().to_string(),
                "errorKind": "parentDirectoryMissing",
                "nextStep": next_step("先创建该父目录，或把 path 改为已存在目录下的文件后重试", "yeban_export_als"),
            }),
        ));
    }
    super::store::guard_file_output_with_sandbox(
        &path,
        Some(project_path),
        domain.export_sandbox_project_path(),
        "als",
    )?;
    if !super::arg_bool(call, "overwrite", false) {
        super::store::ensure_export_target_absent(&path)?;
    }

    #[cfg(feature = "experimental-als-export")]
    {
        let export = yeban_render::als::export_project(project).map_err(|error| {
            Fault::render_failed(
                format!(".als 映射/封装失败: {error}"),
                json!({
                    "errorKind": "alsExportFailed",
                    "path": path.display().to_string(),
                    "nextStep": next_step("报告映射器缺陷；不要落盘这份 .als", "yeban_export_als"),
                }),
            )
        })?;
        let losses = export
            .losses
            .into_iter()
            .map(|loss| {
                json!({
                    "entity": loss.entity,
                    "errorKind": loss.reason,
                    "bouncedToAudio": loss.bounced_to_audio,
                })
            })
            .collect();
        Ok(AlsArtifact {
            path,
            bytes: export.bytes,
            mapped_tracks: export.mapped_tracks,
            mapped_clips: export.mapped_clips,
            mapped_notes: export.mapped_notes,
            losses,
        })
    }

    #[cfg(not(feature = "experimental-als-export"))]
    {
        let _ = project;
        Err(Fault::render_failed(
            "本构建未启用 ALS 导出（yeban-render 的 `experimental-als-export` 未编译）",
            json!({
                "errorKind": "featureNotCompiled",
                "feature": "experimental-als-export",
                "nextStep": next_step(
                    "用 `cargo build -p yeban-mcp --features experimental-als-export` 重新构建，再调用本工具",
                    "yeban_export_als"
                ),
            }),
        ))
    }
}

/// 原子落盘 `.als` 并把持久化读数并进回执。
pub fn apply(artifact: &AlsArtifact) -> Result<ToolResponse, Fault> {
    let written = match store::write_project_atomic_with_details(&artifact.path, &artifact.bytes) {
        Ok(written) => written,
        Err(error) => {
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
            data.insert("errorKind".to_owned(), Value::from("alsWriteFailed"));
            data.insert(
                "path".to_owned(),
                Value::from(artifact.path.display().to_string()),
            );
            data.insert(
                "nextStep".to_owned(),
                next_step(
                    "检查落点父目录/权限后原样重试；原子写失败不会留下半个文件",
                    "yeban_export_als",
                ),
            );
            return Err(Fault::domain_with_data(code, message, Value::Object(data)));
        }
    };

    let actual_bytes = std::fs::metadata(&artifact.path)
        .map_or(artifact.bytes.len(), |metadata| metadata.len() as usize);
    let warning = written
        .durability
        .warning()
        .map(Value::from)
        .unwrap_or(Value::Null);
    let mut data = artifact.preview();
    if let Value::Object(map) = &mut data {
        map.insert("bytes".to_owned(), Value::from(actual_bytes));
        map.insert("tempName".to_owned(), Value::from(written.temp_name));
        map.insert("durabilityWarning".to_owned(), warning);
    }
    Ok(ToolResponse::success(data))
}

/// 工具入口：组装 [`Plan::ExportAls`]。
pub fn plan(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    Ok(Plan::ExportAls {
        artifact: Box::new(build(domain, call)?),
    })
}
