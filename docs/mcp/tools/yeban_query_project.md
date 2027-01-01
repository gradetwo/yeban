<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_query_project`

> 规范 ID：`MCP-TOOL-004` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

分页拉取工程稀疏视图（clip_pool 默认只给摘要；全量音符需显式字段 clip_pool.full），防止海量音符撑爆 Agent 上下文；顶层 `historyCommits` 是工程级提交数，与 `commitModel`（只描述本次调用）分工不同；entities[] 可用 `sort`（default/name/nameDesc/kind/created）与 `nameQuery`/`entityKind`/`trackKind`/`clipKind` 过滤；fields 选中的 tracks 映射受 `limit`/`offset` 窗口约束（顶层 tracksPage 回报 total/returned/hasMore/nextOffset），scenes / tempo_map / time_signature_map 及 *_points 同样窗口化（顶层 scenesPage / tempoMapPage / timeSignatureMapPage 报分页），clip_pool/clip_pool.name/clip_pool.usage 摘要映射与 clip_pool.full 受 `clipLimit`/`clipOffset` 约束（clipsPage 回报分页）；无 fields 默认投影有界：tracks 窗口化、clip_pool 摘要缺省最多 50 条，超大 routing_graph/assets/embedded_samples 省略并在 project.omittedFields 列出 stdio 活跃工程每进程独立; 新会话先 yeban_open_project

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `limit` | `integer` | 否 | `100` | 分页大小（entities 与 fields 选中的 tracks 映射共用；缺省 100，上限 1000） |
| `offset` | `integer` | 否 | `0` | 分页偏移（entities 与 fields 选中的 tracks 映射共用；缺省 0） |
| `clipId` | `string` | 否 | —（说明未给） | Optional clip ULID filter for clip_pool.full. |
| `noteLimit` | `integer` | 否 | —（说明未给） | Max notes returned per clip in clip_pool.full (pagination). |
| `noteOffset` | `integer` | 否 | `0` | Note offset per clip in clip_pool.full (pagination, default 0). |
| `compact` | `boolean` | 否 | `false` | When true, encodes clip_pool.full notes as compact arrays [start_tick, duration_ticks, pitch, velocity, id] (or 4-tuples when omitNoteIds is true) to minimize payload size. |
| `clipOffset` | `integer` | 否 | `0` | Clip offset for clip_pool/clip_pool.name/clip_pool.usage summaries and clip_pool.full pagination (default 0). |
| `clipLimit` | `integer` | 否 | —（说明未给） | Max clips returned for clip_pool/clip_pool.name/clip_pool.usage summaries and clip_pool.full pagination (summary default cap 50 when omitted). |
| `omitNoteIds` | `boolean` | 否 | `false` | When true with compact:true, omits note ULIDs to emit 4-tuples [start_tick, duration_ticks, pitch, velocity]. |
| `noteAfterId` | `string` | 否 | —（说明未给） | Keyset cursor ULID for clip_pool.full notes; returns notes strictly after this ID. |
| `clipAfterId` | `string` | 否 | —（说明未给） | Keyset cursor ULID for clip_pool.full clips; returns clips strictly after this ID. |
| `snapshotRevision` | `integer` | 否 | —（说明未给） | Expected stateRevision from an earlier read; any mismatch emits a warning (paginationSnapshotChanged while paginating, otherwise snapshotRevisionMismatch) with expectedRevision and actualRevision. |
| `sort` | `string` | 否 | `"default"` | entities[] 排序: `default`（缺省组序 tracks→sections→scenes→clips）\| `name` \| `nameDesc` \| `kind` \| `created`（ULID 升序）; 其它值 ⇒ `INVALID_PARAMETER_RANGE`。tracks/clip_pool 是 id 键映射, 顺序面即 entities[]（配 entityKind 可得单类有序列表） |
| `nameQuery` | `string` | 否 | —（说明未给） | 名称子串过滤（大小写不敏感）: 作用于 entities[] 并修剪 project.tracks/clip_pool 映射; page.total 为过滤后计数；约束：≤200 |
| `entityKind` | `string` | 否 | —（说明未给） | entities kind 过滤: `track` \| `section` \| `scene` \| `clip`; 其它值 ⇒ `INVALID_PARAMETER_RANGE` |
| `trackKind` | `string` | 否 | —（说明未给） | 轨道 kind 过滤: `Midi` \| `Audio` \| `AuxReturn` \| `Master`; entities 只剩该类轨道, project.tracks 同步修剪; 其它值 ⇒ `INVALID_PARAMETER_RANGE` |
| `clipKind` | `string` | 否 | —（说明未给） | 片段 kind 过滤: `midi` \| `audio`; entities 只剩该类片段, project.clip_pool 同步修剪; 其它值 ⇒ `INVALID_PARAMETER_RANGE` |
| `fields` | `array` | 否 | `[]` | 字段选择器 (稀疏视图): 元素必须**恰好**是 `items.enum` 里的一个名字 (白名单 = 解析器的 `SELECTORS`; 不在里面 ⇒ `INVALID_FIELD_SELECTOR`, 带 `availableSelectors`)。去重、保序; 缺省 = 有界稀疏顶层视图（tracks 按 `limit`/`offset` 窗口化并在顶层 `tracksPage` 报告分页；`clip_pool` 摘要按 `clipLimit`/`clipOffset` 窗口化且缺省最多 50 条并在顶层 `clipsPage` 报告分页；音频片段摘要含 `gainDb`/`stretchRatio`/`pitchShiftCents`/`reverse`/`pan`/`sendDb` 回读；超大 routing_graph/assets/embedded_samples 省略并列入 `project.omittedFields`；全量音符需显式 `clip_pool.full`）。显式 `tracks`/`tracks.*` 映射同样受 `limit`/`offset` 约束；`scenes` 与 `tempo_map`/`time_signature_map` 及 `*_points` 受 `limit`/`offset` 窗口化（顶层 `scenesPage`/`tempoMapPage`/`timeSignatureMapPage` 报 total/returned/hasMore/nextOffset）；轻量 `clip_pool`/`clip_pool.name`/`clip_pool.usage` 同样受 `clipLimit`/`clipOffset` 约束。`placements.loop` 是 loop 状态 slim selector：只回每条摆放的 `placementId` + `loop{enabled,startTick,endTick}`，按 `limit`/`offset` 分页（嵌套 `project.placements.page` 报 total/returned/hasMore/nextOffset），避免为查 loop 倾倒整棵 `tracks` 树 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_FIELD_SELECTOR`
- `INVALID_PARAMETER_RANGE`
- `NO_ACTIVE_PROJECT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
