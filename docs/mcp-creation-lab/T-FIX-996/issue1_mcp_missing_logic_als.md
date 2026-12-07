## 问题（已修复：T-FIX-1145）：MCP 侧 Logic/ALS 导出工具已补齐，五路径在 MCP 侧覆盖 5/5（注册表口径）

> 本文档记录的是修复前的缺口（原文基线 `be45e8d3c`，2026-11-28），**不得再把它当成现存缺口**。订正于 2026-12-07，活尖端 `96b50323b` 实测。

- 任务：T-FIX-996 五条导出路径回执一致性核查。
- 版本：main 尖端 `be45e8d3c`（2026-11-28），`yeban-mcp` release。

### 实测
GUI 侧五条路径模块齐全：`crates/yeban-app/src/export_wav.rs` / `export_midi.rs` / `export_stems.rs` / `export_logic.rs` / `export_als.rs`，后两条有完整 Report：
- `LogicExportReport{directory, files, mapped_regions, mapped_notes, losses, durability_warnings}`
- `AlsExportReport{path, bytes, temp_name, durability_warning, mapped_tracks, mapped_clips, mapped_notes, losses}`

MCP 工具集现为 54 个（活尖端 `96b50323b` 实测：`TOOL_COUNT` 54 = 10 文档化 + 44 扩展，`schemas/mcp-tools.schema.json` 的 `ToolCall.properties.name` enum 亦为 54 项），导出相关五条齐全：`yeban_render_master`(WAV) / `yeban_export_midi` / `yeban_export_stems` / `yeban_export_logic` / `yeban_export_als`（后两条由 T-FIX-1145 落地，`crates/yeban-mcp/src/tools.rs:222-223`）。

### 影响
修复前，经 MCP 使用夜半的用户/自动化无法导出 Logic 工程包或 ALS 工程，五条导出路径只覆盖 3/5；这两条路径的成功/失败/警告回执在 MCP 侧完全不可见。修复后五条齐全，但注意：`yeban_export_logic` / `yeban_export_als` 需实验特性（`experimental-logic-export` / `experimental-als-export`），默认构建调用回 `RENDER_FAILED` + `featureNotCompiled`——清单覆盖不等于默认构建功能覆盖。

### 建议
1. 新增 `yeban_export_logic` / `yeban_export_als` 工具，复用 GUI 侧 `export_logic`/`export_als` 的 Report 字段（含 losses 与 durability_warnings）—— ✅ T-FIX-1145 已做。
2. 若设计上 MCP 有意不覆盖这两条，需在 capabilities/skill 文档明确"MCP 仅覆盖 WAV/MIDI/stems 三条导出"，避免使用者误判。

### 证据
`tools_all.json` 未入库（任务期本地证据，仓库内无此文件）；现以 `crates/yeban-mcp/src/tools.rs:129`（`TOOL_COUNT` 54）与 `schemas/mcp-tools.schema.json` 的 `ToolCall.properties.name` enum（54 项）为准。源码 `crates/yeban-app/src/export_logic.rs:156` / `export_als.rs:101`（`LogicExportReport` / `AlsExportReport` 结构体）；核查报告 §二逐流核查表。
