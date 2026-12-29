<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `polish_vocal`

> 规范 ID：`MCP-TOOL-EXT-POLISH-VOCAL` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

人声精修（2019866）：读 WAV 混单声道，依次噪声门清理、气口检测、逐音符 EQ，写 32 位浮点 WAV；与 GUI 人声管线同一实现（yeban-sample-edit::polish_vocal_mono）。工具名不带 yeban_ 前缀。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false`（摘自说明） | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键重放回首次缓存（`replayed:true`）；空串=未提供；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）；约束：≤256 |
| `path` | `string` | 是 | —（说明未给） | 源 WAV 磁盘路径（256 MiB 门；多声道混单声道处理）；约束：≤1024 |
| `outPath` | `string` | 是 | —（说明未给） | 输出 WAV 路径（父目录会创建；临时文件 + 改名落盘）；约束：≤1024 |
| `gateThresholdDb` | `number` | 否 | `-40`（摘自说明） | 噪声门开门阈值（dBFS，-80..=0，缺省 -40；其余门参数取器件缺省） |
| `denoiseStrength` | `number` | 否 | —（说明未给） | Spectral denoise strength 0..=1 (optional) |
| `breathGaps` | `array` | 否 | `空`（摘自说明） | 气口/呼吸候选区间 [[startS, endS], ...]（秒；缺省空 = 只做门 + EQ） |
| `notes` | `array` | 否 | `空`（摘自说明） | 逐音符精修读数 [{preS, vopS, offS, anchored, confidence, f0MedianHz, hnrDb}]（秒/Hz；缺省空） |
| `noteEqBands` | `array` | 否 | `空`（摘自说明） | 逐音符 EQ 条目 [{noteIndex, centerHz, gainDb, q}]（noteIndex 指 notes 下标；缺省空） |
| `overwrite` | `boolean` | 否 | —（说明未给） | Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `FILE_NOT_FOUND`
- `IO_ERROR`
- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
