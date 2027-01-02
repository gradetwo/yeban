<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_render_master_status`

> 规范 ID：`MCP-TOOL-EXT-RENDER-MASTER-STATUS` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

按 `renderId` 查询异步母带渲染：`state` = `rendering` / `done` / `failed` / `cancelled`，`phase` = `queued` / `master` / `contributions` / `writing` / `done` / `failed` / `cancelled`，带 `queue{limit,running,queued,position}` 队列深度（position=null 表示不在队）、`phaseHistory` 与真实 `progress`（`doneFrames`/`totalFrames`/`ratio`/`percent`）。`done` 时 `result` 缺省为**瘦身摘要**（保留 `path`/`format`/`sampleRate`/`channels`/`frames`/`durationSeconds`/`bytes`/`sha256`/`masterDigest`/`rendered`/`renderedAtUnixMs`，并显式带 `resultSlim:true`、`resultCharsFull` 与 `resultHint`，不静默丢信息）；传 `includeResult:true` 返回与同步 `yeban_render_master` 同形的完整 `result`（含 `sources`/`audio`/`automation` 等）。`failed` 时 `reason` 带 `code`/`message`/`data`/`correctiveHint`；`cancelled` 表示排队中或运行中被 `yeban_render_master_cancel` 取消且未落盘（reason.data.wasQueued 区分）。`contributions.enabled:true` 时带 `mode:"perTrackRerender"`、`extraRenders`、`tracksCompleted/tracksTotal`、`currentTrack` 与成本说明。未知 `renderId` ⇒ `ENTITY_NOT_FOUND` + `reason:"renderNotFound"` + `knownRenderIds`，⛔ 不静默等待。未合并提案恒披露：`pendingProposals{count,proposalIds,countAtRenderStart,appearedAfterRenderStart}` + `warnings[kind=pendingProposals]` 按查询时当前 open 集合（启动后新增提案未进本次渲染同样披露，`appearedAfterRenderStart:true`）；启动时有、查询时已全部合并或拒绝时 count=0、proposalIds 为空，启动集合只在 `proposalIdsAtRenderStart` 并标 `resolvedAfterRenderStart:true`，nextStep 只提示重新渲染；启动与查询时均无未合并提案时不出现。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `renderId` | `string` | 是 | —（说明未给） | `yeban_render_master_start` 返回的任务身份（ULID 字符串）；未知 id 响亮失败；约束：≤256 |
| `includeResult` | `boolean` | 否 | —（说明未给） | 仅 `done` 态生效：false（缺省）返回瘦身 result 摘要以降低轮询成本；true 返回完整 result（与同步 yeban_render_master 的 data 同形） |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `ENTITY_NOT_FOUND`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
