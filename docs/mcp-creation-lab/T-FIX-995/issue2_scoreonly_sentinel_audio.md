> **已修复（T-FIX-1132）。** 修复提交：`be1dc221f`（活尖端祖先）。
>
> 现行行为：`get_song_overview {scoreOnly:true}` 回执省略音频派生字段（`bar_series[]` 的 `lufs_short` / `lufs_momentary_max` / `bands_tilted_db` 与 `structural_summary.dynamic_range_lu`），并回执 `audioUnavailable:true`；哨兵值不再冒充测量值。实现锚点：`strip_audio_fields_for_score_only`（`crates/yeban-mcp/src/domain/song_overview.rs:704`，`:873` 调用）与 `audioUnavailable` 插入（`:722`）。
>
> 下文为 T-FIX-995 当时的原始记录，保留用于证据链；其中“仍带音频字段”描述的是修复前行为。

## 问题：get_song_overview 的 scoreOnly 模式仍输出音频哨兵读数，易被误读为"全静音"

- 发现场景：T-FIX-995 用 MCP 实测曲风总览能力。
- 版本：main 尖端 `be45e8d3c`（2026-11-28），`yeban-mcp` release 构建。

### 实测（同一"霓虹慢拍"16 小节工程，4/4，112 BPM）
`get_song_overview {scoreOnly:true, resolution:"bar"}` 成功，回执 `provider:"score-only"`、`scoreOnly:true`，但 `bar_series` 与 `structural_summary` 里仍带音频字段，且全是哨兵值：

| 字段 | scoreOnly=true | scoreOnly=false（full, provider=real） |
|---|---|---|
| `bar_series[0].bands_tilted_db` | `[-120,-120,...,-120]`（8 段全 −120） | `[-58.2,-39.7,-25.3,-30.5,-27.8,-25.6,-40.8,-98.8]` |
| `bar_series[0].lufs_momentary_max` | `-70.0` | `-14.0` |
| `structural_summary.dynamic_range_lu` | `0.0` | `6.3` |

−120 dB / −70 LUFS / 0 LU 都是"无数据"的哨兵，不是真实静音测量。

### 影响
`scoreOnly` 的语义是"跳过整曲渲染与音频面分析，只由谱面算总览"。但回执复用 full 模式的 schema、形状一致却不标注哪些字段无效。调用方若不检查 `scoreOnly`/`provider`，会直接把 `dynamic_range_lu:0.0`、全 −120 频段当作"音频全静音/动态为零"的结论，产生错误判断。这是典型的"静默返回假数据"——表面成功、语义失真。

### 建议
1. scoreOnly 模式下省略音频字段（`bands_tilted_db`/`lufs_*`/`dynamic_range_lu` 等），或用 `null` + 显式 `audioUnavailable:true` 标记。
2. 或在回执顶层加 `dataQuality:"score-only"` / `audioFieldsOmitted:true`，让调用方一眼知道音频面不可信。
3. 保留 `provider:"score-only"` 是好设计，建议把它提升为调用方必须检查的显式契约并在工具 description 写明。

### 证据
本目录 `calls.jsonl`（仓库路径 `docs/mcp-creation-lab/T-FIX-995/calls.jsonl`）：scoreOnly step（label=`get_song_overview.scoreOnly`）与 full step（label=`get_song_overview.full`），两调用紧邻、同一工程文件；输入序列文件 `seq_phase3.json` / `seq_phase5.json` 未入仓。
