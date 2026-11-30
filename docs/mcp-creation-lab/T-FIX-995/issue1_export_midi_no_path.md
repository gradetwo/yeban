## 问题：yeban_export_midi 回执不落盘、无 path 字段，与 render_master/export_stems 习惯不一致

- 发现场景：T-FIX-995 用 MCP 真实创作 16 小节流行伴奏并导出，任务要求"附工程/导出文件说明"。
- 版本：main 尖端 `be45e8d3c`（2026-11-28），`yeban-mcp` release 构建。

### 实测
调用 `yeban_export_midi {}`（打开"霓虹慢拍"工程后），成功回执字段全集：
`bytes, commitModel, content, encoder, encoding, format, formatNumber, lyrics, notes, ppq, readOnly, sha256, source, tempos, tracks, unsupported, unsupportedCounts`

- 无 `path`：`content` 是 base64（`TVRoZAAAAAYAAQAHA8BNVHJr...`），调用方必须自己 base64 解码写盘。
- 对比：同次实测里 `yeban_render_master` 回执有 `path=/.../霓虹慢拍_母带.wav`（直接落盘），`yeban_export_stems` 回执有 `manifestPath` + `stems[].path`。三者习惯不一致。

### 影响
Agent/脚本按"导出=给路径"的心智模型调用会拿不到文件，必须额外写 base64 解码逻辑；不同导出工具返回值形态不统一，增加集成成本与出错面。

### 建议
1. `yeban_export_midi` 增可选 `path` 参数（类似 render_master），给出时落盘并回执 `path`；不给时维持 base64 兼容。
2. 或回执固定带一个 `suggestedPath`/临时落盘路径，与其他导出工具对齐。
3. 工具 summary/description 明确写"本工具只回内联 base64，不落盘"，避免误用。

### 证据
`/workspace` 交付包 `05_日志/calls.jsonl` step 4（label=`export_midi`），data 字段全集见上；实测脚本 `seq_phase3.json`。
