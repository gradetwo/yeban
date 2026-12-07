## 问题：导出失败码 GUI（Rust enum 类型名）与 MCP（字符串码）口径不统一

- 任务：T-FIX-996 五条导出路径失败结果可见性核查。
- 版本：main 尖端 `be45e8d3c`（2026-11-28）。

### 实测
两侧失败都能报出，但口径分属两套词汇：

- GUI 侧用 Rust enum 类型名/变体：`MidiExportError::{Export,Encode,TargetExists,InvalidExtension,Save}`（五变体，`export_midi.rs:18`）、`ExportStemsError::Fault`、`LogicExportError::{Directory,Save}`、`AlsExportError::{Export,Save}`（`crates/yeban-app/src/export_*.rs`）。
- MCP 侧用冻结字符串码（本轮真实调用实测）：
  - 无活跃工程：`NO_ACTIVE_PROJECT`（export_midi/export_stems/render_master 三条一致）
  - 参数错误：`INVALID_PARAMETER_RANGE`（outDir 非目录、trackIds 非 ULID，message 点名字段）
  - 落点冲突：`CONFLICT`（T-FIX-995 实测）
  - 响度不可达：`RENDER_FAILED`

### 影响
同一类失败（如"保存失败/落盘冲突"）在 GUI 是 `LogicExportError::Save`，在 MCP 是 `RENDER_FAILED`/`CONFLICT`，跨侧无法一一对应。自动化核查"两侧口径一致"时必须手工维护映射表，且 enum 类型名会随重构漂移，映射不可靠。

### 建议
1. 统一一份导出 failure code 词汇（MCP 已有冻结的 error code catalog，见 `crates/yeban-mcp/src/domain/error.rs`），GUI 侧错误类型实现 `code()` 返回同一套字符串。
2. GUI 回执文本（summary/toast）在人类可读文案外一并打印 code（如 `[EXPORT_SAVE_FAILED] ...`），便于跨侧比对与日志检索。
3. 文档给出 GUI enum ↔ MCP code 对照表作为过渡。

### 证据
GUI `export_midi.rs:18` / `export_stems.rs:257` / `export_logic.rs:100` / `export_als.rs:39` 的 enum 定义；MCP 实测见本目录 `calls.jsonl`（7 条记录；`seq_996_failure*.json` 为任务期本地证据，未入库）；MCP 冻结错误码表为 `ErrorCode` enum（`crates/yeban-mcp/src/tools.rs:276`），领域映射层见 `domain/error.rs:149`（`code_for_model`）。核查报告 §三失败类。
