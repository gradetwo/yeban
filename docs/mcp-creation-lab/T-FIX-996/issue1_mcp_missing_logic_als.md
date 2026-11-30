## 问题：MCP 侧缺 Logic/ALS 两条导出路径，五路径在 MCP 侧只覆盖 3/5

- 任务：T-FIX-996 五条导出路径回执一致性核查。
- 版本：main 尖端 `be45e8d3c`（2026-11-28），`yeban-mcp` release。

### 实测
GUI 侧五条路径模块齐全：`crates/yeban-app/src/export_wav.rs` / `export_midi.rs` / `export_stems.rs` / `export_logic.rs` / `export_als.rs`，后两条有完整 Report：
- `LogicExportReport{directory, files, mapped_regions, mapped_notes, losses, durability_warnings}`
- `AlsExportReport{path, bytes, temp_name, durability_warning, mapped_tracks, mapped_clips, mapped_notes, losses}`

但 MCP `tools/list` 全量 46 个工具（10 页翻页拉全）中，导出相关只有 `yeban_render_master`(WAV) / `yeban_export_midi` / `yeban_export_stems` 三条，**没有任何 Logic/ALS 导出工具**。

### 影响
经 MCP 使用夜半的用户/自动化无法导出 Logic 工程包或 ALS 工程，五条导出路径只覆盖 3/5；这两条路径的成功/失败/警告回执在 MCP 侧完全不可见，无从核查一致性。

### 建议
1. 新增 `yeban_export_logic` / `yeban_export_als` 工具，复用 GUI 侧 `export_logic`/`export_als` 的 Report 字段（含 losses 与 durability_warnings）。
2. 若设计上 MCP 有意不覆盖这两条，需在 capabilities/skill 文档明确"MCP 仅覆盖 WAV/MIDI/stems 三条导出"，避免使用者误判。

### 证据
`05_日志/tools_all.json`（46 工具全集）；源码 `crates/yeban-app/src/export_logic.rs:145` / `export_als.rs:82`；核查报告 §二逐流核查表。
