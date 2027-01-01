<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_query_engine_state`

> 规范 ID：`MCP-TOOL-EXT-ENGINE-STATE` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

查询某轨的设备链与引擎/会话读数 (采样率/缓冲/走带位置/是否播放 + 宿主注入的响度读数)。形态 A 的宿主每跳把引擎 `TransportReading` 的 `isPlaying`/`playheadTicks` 注入同一个会话 ⇒ `session` 段是**现行走带**；暂停 = `isPlaying=false` 且**位置保留**（模型/UI 没有独立 `paused` 档，⛔ 不编造）。有未合并提案时顶层附 `pendingProposals {count, proposalIds(有界), persisted, note}`（含 delta/transportOnly 瘦身形态；无提案时缺席，主分支状态未被提案改变）。形态 B（独立 stdio 进程）无宿主引擎: 引擎读数如实回 `null`, `bufferSource`/`pdcSource`/`sceneLaunchesAppliedSource` 等来源标记回 `"unavailable"`, `session` 只反映该进程自己的内存会话（冷启动 `stopped`/`0`） (⛔ 不静默编造读数)

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `trackId` | `string` | 否 | `只报引擎与会话读数`（摘自说明） | 要展开设备链的音轨 EntityId; 缺省只报引擎与会话读数 |
| `trackName` | `string` | 否 | —（说明未给） | Target track name (alternative to trackId / trackIndex)；约束：≤200 |
| `trackIndex` | `integer` | 否 | —（说明未给） | Target track 0-based index (alternative to trackId / trackName) |
| `since` | `integer` | 否 | `全量快照`（摘自说明） | 读数游标 (取上一次响应的 engine.readingsRevision): 给了就回瘦身 delta (走带子集 + 修订号大于它的新读数, 无变化回 unchanged:true, 百字符级, 不带 gainStaging 等工程侧段; 工程侧段是否变了看 stateRevision 与上次全量比对); 未来游标或游标超出保留窗口时回全量快照并标 agedOut/cursorReset + hint, 不静默冒充增量; 缺省 = 全量快照 |
| `transportOnly` | `boolean` | 否 | `false` | 只查走带/播放头 (session 走带子集 + engine.readingsRevision + stateRevision, 百字符级), 播放头高频轮询用; 不能与 trackId/trackName/trackIndex 同给; 与 since 同给时回 delta 并标 transportOnly |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `TRACK_NOT_FOUND`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
