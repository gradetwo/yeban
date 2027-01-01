<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_record_wav`

> 规范 ID：`MCP-TOOL-EXT-RECORD-WAV` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

按 ARCH-REC-001 的三段 (预分配无锁环 + 整帧原子推送 + 后台抽干) 录一段内存测试音成 24-bit WAV

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `path` | `string` | 是 | —（说明未给） | 输出 WAV 路径 (空串/撞工程文件/撞 .yeban.lock ⇒ `INVALID_PARAMETER_RANGE`; 长度界与其他工具的 path 一致 = 无界)；约束：≤1024 |
| `seconds` | `number` | 否 | `2.0` | 录制秒数 (> 0; 上限 3600 秒, 且 seconds × sampleRate ≤ 11520000 帧); 缺省 2.0。实际写出帧数由环与抽干决定, 响应分列 `requestedFrames` / `framesWritten` / `dropped` |
| `sampleRate` | `integer` | 否 | `48000` | 采样率 (Hz): 只接受工程支持的 44100 / 48000 / 88200 / 96000 / 192000; 缺省 48000。其它值 ⇒ `INVALID_PARAMETER_RANGE` |
| `channels` | `integer` | 否 | `2` | 声道数: 只接受 1 (单声道) 或 2 (立体声); 缺省 2 |
| `capacityFrames` | `integer` | 否 | `采样率`（摘自说明） | 无锁环容量 (帧, > 0, ≤ 1920000 = 192 kHz 下 10 秒); 缺省 = 采样率 × 1000ms / 1000 (即 1 秒的环)。故意给小的值可观测到 `dropped` |
| `drainBatch` | `integer` | 否 | `4096` | 抽取批大小 (帧/次 `pump`, > 0, ≤ 1920000); 缺省 4096。生产与消费按它**交错** |
| `toneHz` | `number` | 否 | `440.0` | 内存测试音的频率 (Hz, > 0); 缺省 440。⛔ 不是声卡输入 |
| `overwrite` | `boolean` | 否 | `false` | Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`
- `CONFLICT`
- `IO_ERROR`
- `RENDER_FAILED`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
