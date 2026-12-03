//! T-FIX-1147：GUI 导出失败与 MCP 导出失败共用**一套**字符串码。
//!
//! 唯一真相源是 `yeban-mcp` 的冻结 `ErrorCode` 目录（`tools.rs`）。GUI 侧不再
//! 把 Rust enum 类型名/变体名当错误码；每条导出失败路径提供 `code()`，返回
//! 同一套字符串。⛔ 不改动任何既有 MCP 码的含义。
//!
//! 未映射 / 实现级失败**不静默**：统一落到 [`UNMAPPED_EXPORT_CODE`]，
//! 并由回执的 `code=` 字段显式可见。

use crate::save::SaveError;

/// 未映射 / 实现级失败的兜底码（与 `ExportStemsError` 既有 `INTERNAL_ERROR` 一致）。
pub const UNMAPPED_EXPORT_CODE: &str = "INTERNAL_ERROR";

/// 原子落盘失败 → MCP 冻结码（穷尽匹配，新增 `SaveError` 变体必须显式映射）。
#[must_use]
pub const fn save_error_code(error: &SaveError) -> &'static str {
    match error {
        SaveError::NoFileName { .. }
        | SaveError::Container(_)
        | SaveError::RequiresArchive { .. } => "INVALID_PARAMETER_RANGE",
        SaveError::Io { .. } | SaveError::LockUnsupported { .. } => "IO_ERROR",
        SaveError::Locked(_) => "PROJECT_LOCKED",
        SaveError::TargetExists { .. } => "CONFLICT",
        SaveError::MissingAsset { .. } => "FILE_NOT_FOUND",
    }
}
