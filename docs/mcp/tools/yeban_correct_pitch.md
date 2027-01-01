<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_correct_pitch`

> 规范 ID：`MCP-TOOL-EXT-OTCP-CORRECT` · 作用域：`app:admin` · 副作用：`external` · 分发类别：长任务类 · 幂等：是 · dryRun：支持

提交单声道音频片段到 OpenTune 做离线调性 snap（仅改音高），立即返回 `running` 任务并用 `yeban_correct_pitch_job` 轮询。立体声 ⇒ `otcpStereoUnsupported`，已挂外部 OpenTune 绑定 ⇒ `otcpDoubleCorrection`；`mode` 仅支持 `snapNotes`；`autoMerge` 缺省 false（仅提案），`predictOnly:true` 只返预测音符不交付；失败 ⇒ `RENDER_FAILED` 不落盘。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `trackId` | `string` | 是 | —（说明未给） | 目标音轨 id（26 字符 ULID） |
| `clipId` | `string` | 是 | —（说明未给） | 目标音频片段 id（26 字符 ULID，`clip_pool` 的键） |
| `keyRoot` | `integer` | 是 | —（说明未给） | 目标调性根音 0–11（C=0）；越界 ⇒ `INVALID_PARAMETER_RANGE` |
| `scale` | `string` | 是 | —（说明未给） | 音阶名：`major` \| `minor` \| `chromatic` \| `harmonicMinor` \| `dorian` \| `mixolydian` \| `pentatonicMajor` \| `pentatonicMinor`；其它值 ⇒ `INVALID_PARAMETER_RANGE`；约束：≤200 |
| `mode` | `string` | 否 | `"snapNotes"` | 校正模式：`snapNotes`（缺省，v1 只执行它）；`regenerate` / `notesOnly` 须先探针验证，给了即 `INVALID_PARAMETER_RANGE` |
| `tuningHz` | `number` | 否 | `440.0` | A4 频率 Hz（缺省 440） |
| `autoMerge` | `boolean` | 否 | `false` | 交付时是否立即合并提案（缺省 false：只出提案；true 时当场合并，像 `yeban_load_plugin`） |
| `predictOnly` | `boolean` | 否 | `false` | 只预测不交付（缺省 false）：真跑一遍导入→F0→调音→读谱，只返回预测音符表，不导出、不交付；与通用 `dryRun` 不同（`dryRun` 只校验参数、不提交） |
| `noteOps` | `array` | 否 | `[]` | `content.editNotes` 的 op 列表（JSON 原样透传；空 = 不做；干跑时只预测）；上限 1024 项，超限 `parameterTooManyItems` 整批拒绝 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`
- `IO_ERROR`
- `NO_ACTIVE_PROJECT`
- `TRACK_NOT_FOUND`
- `CLIP_NOT_FOUND`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`external`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
