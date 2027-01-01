<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_correct_pitch_notes`

> 规范 ID：`MCP-TOOL-EXT-OTCP-NOTES` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

读某片段最近一次校正的检测音符表（只读）。给 `trackId` + `clipId` 取该片段最近一次校正任务的音符表；给 `contentId` 取该 OpenTune 内容的任务音符表。返回 `{contentId, tuningHz, totalCount, notes:[…]}`。这是 OpenTune **检测到**的音符，不是夜半乐谱（探针会过分割，含短碎片）；无任务时报 `otcpNotesUnavailable`，⛔ 不返回空表。v1 不现算音符（须已有任务收据）。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `trackId` | `string` | 否 | —（说明未给） | 片段所属音轨 id（26 字符 ULID；与 `clipId` 成对给） |
| `clipId` | `string` | 否 | —（说明未给） | 目标片段 id（26 字符 ULID，`clip_pool` 的键；与 `trackId` 成对给） |
| `contentId` | `string` | 否 | —（说明未给） | OpenTune 内容 id（在途任务的 `contentId`；与 `trackId`/`clipId` 二选一） |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`
- `IO_ERROR`
- `ENTITY_NOT_FOUND`
- `NO_ACTIVE_PROJECT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
