<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `polish_vocal`

> 规范 ID：`MCP-TOOL-EXT-POLISH-VOCAL` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

人声精修：读 WAV 混单声道，噪声门/气口/逐音符 EQ，写 32 位浮点 WAV。源 WAV 上限 1280 MiB（覆盖 45 分钟 48 kHz 立体声 float32），超限 inputTooLarge 拒绝；长章按章切分。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `path` | `string` | 是 | —（说明未给） | 源 WAV 磁盘路径（polish_vocal 上限 1280 MiB = 1,342,177,280 字节；45 分钟 48 kHz 立体声 float32 约 1,036,800,044 字节在限内；超过上限响亮 inputTooLarge 拒绝、不静默截断；更长章节请先按章切分（每段 ≤45 分钟）逐段 polish 再拼接；多声道混单声道处理）；约束：≤1024 |
| `outPath` | `string` | 是 | —（说明未给） | 输出 WAV 路径（父目录会创建；临时文件 + 改名落盘）；约束：≤1024 |
| `gateThresholdDb` | `number` | 否 | `-40.0` | 噪声门开门阈值（dBFS，-80..=0，缺省 -40；其余门参数取器件缺省） |
| `denoiseStrength` | `number` | 否 | —（说明未给） | Spectral denoise strength 0..=1 (optional) |
| `breathGaps` | `array` | 否 | `[]` | 气口/呼吸候选区间 [[startS, endS], ...]（秒；缺省空 = 只做门 + EQ；上限 4096 项，超限 parameterTooManyItems 整批拒绝） |
| `notes` | `array` | 否 | `[]` | 逐音符精修读数 [{preS, vopS, offS, anchored, confidence, f0MedianHz, hnrDb}]（秒/Hz；缺省空；上限 4096 项，超限 parameterTooManyItems 整批拒绝） |
| `noteEqBands` | `array` | 否 | `[]` | 逐音符 EQ 条目 [{noteIndex, centerHz, gainDb, q}]（noteIndex 指 notes 下标；缺省空；上限 1024 项，超限 parameterTooManyItems 整批拒绝） |
| `overwrite` | `boolean` | 否 | `false` | Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `FILE_NOT_FOUND`
- `IO_ERROR`
- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
