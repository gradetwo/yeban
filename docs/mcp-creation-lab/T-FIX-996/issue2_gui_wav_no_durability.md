## 问题：GUI 侧 WavExportReport 缺 durability 字段，五路径中唯独 WAV 不报持久化警告

- 任务：T-FIX-996 五条导出路径 durability 警告逐流可见性核查。
- 版本：main 尖端 `be45e8d3c`（2026-11-28）。

### 实测
五条 GUI 导出路径的 Report 结构对比 durability 字段：

| 路径 | Report | durability 字段 |
|---|---|---|
| WAV | `WavExportReport`（export_wav.rs:320） | ❌ 无 |
| MIDI | `MidiExportReport` | ✅ `durability_warning: Option<String>` |
| stems | `ExportStemsReport` | ✅ `durability_warnings: Vec<String>` |
| Logic | `LogicExportReport` | ✅ `durability_warnings: Vec<String>` |
| ALS | `AlsExportReport` | ✅ `durability_warning: Option<String>` |

后四条都有测试钉死（注释明确"修前 durability 被静默丢弃，导出照样报成功"）。唯独 WAV 没有。

更值得注意的是**反向不一致**：MCP 侧 `yeban_render_master`（对应 WAV 路径）**有** `data.durabilityWarning`（T-FIX-986 的 `apply_export_artifact` 统一口径，本轮实测为 `null`）。即同一条 WAV 路径，MCP 报 durability 而 GUI 不报。

### 影响
用户经 GUI 导出 WAV 时，若落盘发生"文件已替换但目录项未确认持久化"，界面无从得知（其它四条路径会提示）。这与已修复的"durability 警告逐流可见"（T-FIX-986/990/691）目标相悖——WAV 成了漏网之鱼。

### 建议
1. `WavExportReport` 增 `durability_warning: Option<String>`，由落盘处（`apply_export_artifact` 同款 `write_project_atomic_with_durability`）填充。
2. `WavExportReport::summary()` 在警告时追加一行（仿 `clipping_note`/`loudness_note` 写法），让 GUI 用户可见。
3. 加测试钉死：刷目录失败时回执必带警告，正常时 None。

### 证据
`crates/yeban-app/src/export_wav.rs:320-415`（WavExportReport 无 durability 字段）；对比 `export_midi.rs:56-62`/`export_stems.rs:130-131`/`export_logic.rs:161-162`/`export_als.rs:92-93`；MCP `domain/mod.rs:8544-8562`（render_master durabilityWarning）。核查报告 §三警告类。
