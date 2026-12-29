<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_query_project`

> 规范 ID：`MCP-TOOL-004` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

分页拉取工程稀疏视图（clip_pool 默认只给摘要；全量音符需显式字段 clip_pool.full），防止海量音符撑爆 Agent 上下文；顶层 `historyCommits` 是工程级提交数，与 `commitModel`（只描述本次调用）分工不同 stdio 活跃工程每进程独立; 新会话先 yeban_open_project

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false`（摘自说明） | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键重放回首次缓存（`replayed:true`）；空串=未提供；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）；约束：≤256 |
| `limit` | `integer` | 否 | —（说明未给） | 分页大小 |
| `offset` | `integer` | 否 | —（说明未给） | 分页偏移 |
| `clipId` | `string` | 否 | —（说明未给） | Optional clip ULID filter for clip_pool.full. |
| `noteLimit` | `integer` | 否 | —（说明未给） | Max notes returned per clip in clip_pool.full (pagination). |
| `noteOffset` | `integer` | 否 | —（说明未给） | Note offset per clip in clip_pool.full (pagination, default 0). |
| `compact` | `boolean` | 否 | —（说明未给） | When true, encodes clip_pool.full notes as compact arrays [start_tick, duration_ticks, pitch, velocity, id] (or 4-tuples when omitNoteIds is true) to minimize payload size. |
| `clipOffset` | `integer` | 否 | —（说明未给） | Clip offset for clip_pool.full pagination (default 0). |
| `clipLimit` | `integer` | 否 | —（说明未给） | Max clips returned in clip_pool.full (pagination). |
| `omitNoteIds` | `boolean` | 否 | —（说明未给） | When true with compact:true, omits note ULIDs to emit 4-tuples [start_tick, duration_ticks, pitch, velocity]. |
| `noteAfterId` | `string` | 否 | —（说明未给） | Keyset cursor ULID for clip_pool.full notes; returns notes strictly after this ID. |
| `clipAfterId` | `string` | 否 | —（说明未给） | Keyset cursor ULID for clip_pool.full clips; returns clips strictly after this ID. |
| `snapshotRevision` | `integer` | 否 | —（说明未给） | Expected stateRevision from an earlier page; emits paginationSnapshotChanged if state changed. |
| `fields` | `array` | 否 | `=`（摘自说明） | 字段选择器 (稀疏视图): 元素必须**恰好**是 `items.enum` 里的一个名字 (白名单 = 解析器的 `SELECTORS`; 不在里面 ⇒ `INVALID_FIELD_SELECTOR`, 带 `availableSelectors`)。去重、保序; 缺省 = 稀疏顶层视图 (`clip_pool` 只给摘要（音频片段摘要含 `gainDb`/`stretchRatio`/`pitchShiftCents`/`reverse`/`pan`/`sendDb` 回读）; 全量音符需显式 `clip_pool.full`) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_FIELD_SELECTOR`
- `INVALID_PARAMETER_RANGE`
- `NO_ACTIVE_PROJECT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
