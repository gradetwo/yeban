# 导出失败码对照（T-FIX-1147）

GUI 与 MCP 导出失败共用 `yeban-mcp/src/tools.rs` 的冻结 `ErrorCode` 字符串码。
GUI 侧导出错误类型提供 `code()`；GUI 回执在 `error=` / `message=` 之外另带
`code=`，便于跨侧比对与日志检索。既有 MCP 码含义不变。唯一例外是
`CANCELLED`：GUI/CLI 侧码，不是 MCP `ErrorCode`（见下表 Cancelled 行）。

| GUI 错误类型 / 变体 | `code()` | MCP 同类 |
| :--- | :--- | :--- |
| `MidiExportError::Export/Encode` | `INVALID_PARAMETER_RANGE` | 契约 `INVALID_PARAMETER_RANGE` |
| `MidiExportError::TargetExists` | `CONFLICT` | 同码（与 `SaveError::TargetExists` 一致） |
| `MidiExportError::Save` | `save_error_code()`（见下表） | 同码 |
| `WavExportError::Render/Engine` | `RENDER_FAILED` | `RENDER_FAILED` |
| `WavExportError::Write/Io` | `IO_ERROR` | `IO_ERROR` |
| `WavExportError::Empty/Sfz/Loudness/Plugin` | `INVALID_PARAMETER_RANGE` | 契约 `INVALID_PARAMETER_RANGE` |
| `WavExportError::Cancelled` | `CANCELLED`（GUI/CLI 侧码，不是 MCP `ErrorCode`：不在 `crates/yeban-mcp/src/tools.rs` 枚举与 `schemas/mcp-tools.schema.json` 20 码 enum 内；GUI 走 `outcome=cancelled` 专用回执，不落失败臂） | —（无 MCP 同类） |
| `LogicExportError::Directory` | `IO_ERROR` | `IO_ERROR` |
| `LogicExportError::Save` | `save_error_code()` | 同码 |
| `AlsExportError::Export` | `INVALID_PARAMETER_RANGE` | 契约 `INVALID_PARAMETER_RANGE` |
| `AlsExportError::Save` | `save_error_code()` | 同码 |
| `ExportStemsError::Fault(Domain)` | `Fault.code.as_str()` | 同源 |
| `ExportStemsError::Fault(Impl)` | `INTERNAL_ERROR` | 实现级兜底 |

`SaveError` 映射（`crates/yeban-app/src/export_failure_code.rs`）：

| SaveError | 码 |
| :--- | :--- |
| `NoFileName` / `Container` / `RequiresArchive` | `INVALID_PARAMETER_RANGE` |
| `Io` / `LockUnsupported` | `IO_ERROR` |
| `Locked` | `PROJECT_LOCKED` |
| `TargetExists` | `CONFLICT` |
| `MissingAsset` | `FILE_NOT_FOUND` |

`match` 全部穷尽（无 `_` 兜底）：新增 enum 变体若没补映射，编译即红；
`WavExportError::code()` 映射由 `crates/yeban-app/src/export_wav.rs` 内
`wav_export_error_codes_are_pinned` 判据逐变体钉住。未映射 / 实现级失败
（已取消情形除外，取消落独立码 `CANCELLED`）统一落 `INTERNAL_ERROR`，
并在 GUI 回执的 `code=` 字段显式可见，⛔ 不静默吞掉。

回执落在四个导出失败臂：`export-wav` / `export-midi`（带既有 `next=`）、
`export-als` / `export-logic`；`export-stems` 的 CLI 侧码由
`ExportStemsError::code()` 既有提供，GUI 无该入口。
