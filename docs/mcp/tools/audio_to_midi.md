<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `audio_to_midi`

> 规范 ID：`MCP-TOOL-EXT-AUDIO-TO-MIDI` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

音频转 MIDI 音符表（只读，2019866）：读 WAV 混单声道，按粗 onset 逐段提取基频/起止/力度，返回 960 PPQ 量化音符（startTick/durationTicks/pitch/velocity/confidence）；不写文件、不改工程。工具名不带 yeban_ 前缀。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `path` | `string` | 是 | —（说明未给） | 源 WAV 磁盘路径（256 MiB 门；多声道混单声道提取）；约束：≤1024 |
| `bpm` | `number` | 否 | `120.0` | 量化速度（BPM，须有限且 > 0，缺省 120；tick = 秒 * bpm/60 * 960） |
| `onsets` | `array` | 是 | —（说明未给） | 粗 onset 时刻（秒，数组，升序）：逐段在其邻域内精修起止与基频；空数组响亮拒绝；上限 1024 项（超限 parameterTooManyItems 整批拒绝） |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `FILE_NOT_FOUND`
- `IO_ERROR`
- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
