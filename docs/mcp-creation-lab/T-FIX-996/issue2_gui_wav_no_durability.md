## 问题：GUI 侧 WavExportReport 缺 durability 字段，五路径中唯独 WAV 不报持久化警告

> ✅ **已由 T-FIX-1880 修复**（main 尖端 `1ea67b3d`，2026-12-06 核对）：`WavExportReport`
> 现有 `durability_warning: Option<String>`（`export_wav.rs:527`），由落盘处填充。
> 本文档记录的是修复前的缺口，**不得再把它当成现存缺口**。

- 任务：T-FIX-996 五条导出路径 durability 警告逐流可见性核查。
- 版本：main 尖端 `1ea67b3d`（2026-12-06，pack69）。原文基线 `be45e8d3c`（2026-11-28）已过期。

### 实测（修复前原文，行号已按活尖端订正）
五条 GUI 导出路径的 Report 结构对比 durability 字段：

| 路径 | Report | durability 字段 |
|---|---|---|
| WAV | `WavExportReport`（export_wav.rs:436-550，字段在 :527） | ✅ `durability_warning: Option<String>` |
| MIDI | `MidiExportReport` | ✅ `durability_warning: Option<String>` |
| stems | `ExportStemsReport` | ✅ `durability_warnings: Vec<String>` |
| Logic | `LogicExportReport` | ✅ `durability_warnings: Vec<String>` |
| ALS | `AlsExportReport` | ✅ `durability_warning: Option<String>` |

五条路径都有测试钉死（注释明确“修前 durability 被静默丢弃，导出照样报成功”）。WAV 的缺口
由 T-FIX-1880 补齐（`export_wav.rs:1850`、`:2273` 落盘处填充，`:1902`、`:2325` 进回执）。

**反向不一致已消除**：MCP 侧 `yeban_render_master`（对应 WAV 路径）**有** `data.durabilityWarning`
（T-FIX-986 的 `apply_export_artifact` 统一口径，本轮实测为 `null`）；GUI 侧现也报
（`WavExportReport::durability_warning`）。同一条 WAV 路径，MCP 与 GUI 都报 durability。

### 影响（已修复）
修复前，用户经 GUI 导出 WAV 时，若落盘发生“文件已替换但目录项未确认持久化”，界面无从得知
（其它四条路径会提示）。这与已修复的“durability 警告逐流可见”（T-FIX-986/990/691）目标相悖
——WAV 曾是漏网之鱼；T-FIX-1880 落地后不再是。

### 建议（已落地）
1. `WavExportReport` 增 `durability_warning: Option<String>`，由落盘处填充 —— ✅ T-FIX-1880 已做。
2. `WavExportReport::summary()` 在警告时追加一行（仿 `clipping_note`/`loudness_note` 写法），让 GUI 用户可见
   —— ⚠️ 未按此做（订正，2026-12-07，活尖端 `96b50323b`）：`summary()`（`export_wav.rs:610`）至今只追加 lossy/loudness/plugin/silence/clipping 行，**从未追加 durability 行**。警告经 host 回执字段面向用户：成功回执带 `durability_warning="…"` 字段（`host.rs:27313-27310`）与 `durability_clause` 子句（`host.rs:27111`、`host.rs:36482`），机制表述以实现为准。
3. 加测试钉死：刷目录失败时回执必带警告，正常时 None —— ✅ 正常路径已有
   `wav_write_with_durability_matches_the_legacy_path_when_clean`（`export_wav.rs:3957`）与 GUI 回执判据
   `wav_export_success_receipt_surfaces_durability_warning`（`host.rs:63311`）。

### 后续
审计 T-AUDIT-20261206-528 另发现一条辅助路径丢弃：`write_interleaved_wav`（`export_wav.rs:2360`）
以下划线忽略 `write_interleaved_wav_with_durability` 返回的警告。已由 T-FIX-2008422 修复：
该函数现返回 `(字节数, 位深, durability_warning)`，警告透传至三个调用方
（`midi_notes::render_to_wav` 的 `OfflineRenderReport`、`yeban-tui` 的 `ExportReceipt` 与日志、
测试辅助 `embedded_digest` 的读数打印）。

### 证据
`crates/yeban-app/src/export_wav.rs:436-550`（`WavExportReport`，`durability_warning` 在 :527）；
对比 `export_midi.rs:166`（`MidiExportReport` 结构体见 `crates/yeban-midi/src/export.rs:89`）、
`export_stems.rs:108-143`（字段 :138）、`export_logic.rs:156-174`（字段 :173）、
`export_als.rs:101-121`（字段 :112）；MCP `domain/mod.rs:9870-9885`（render_master durabilityWarning）。
核查报告 §三警告类。
