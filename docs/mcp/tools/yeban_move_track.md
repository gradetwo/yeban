<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_move_track`

> 规范 ID：`MCP-TOOL-EXT-MOVE-TRACK` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

移动音轨在显示顺序里的位置（`Op::MoveTrack` 的 MCP 出口；提案路径，`autoMerge` 可一次调用落 main）。`newIndex` 是显示顺序里的绝对位置（0..=显示轨数-1，不含主总线）；`oldIndex` 由服务端从当前文档读，调用方不传。等于现位置即 `INVALID_PARAMETER_RANGE`（无操作不建提案），主总线即 `CONFLICT`，越界即 `INDEX_OUT_OF_BOUNDS`。带 folder_id 的文件夹轨移动时整棵子树作为连续块一起移动；trackOrder 逆序/拆散子树会以 INVALID_PARAMETER_RANGE(reason: invalidTreeOrder) 拒绝；moves[] 项只接受 trackId/trackName/trackIndex/newIndex，未知键按 JSON-RPC -32602 unknownParam 响亮拒绝。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `trackId` | `string` | 否 | —（说明未给） | 被移动的音轨 EntityId（26 字符 ULID）（⭐ T-FIX-563：也可改用 `trackName` / `trackIndex` 按名/按序号寻址，见同名参数；三者三选一或并存，并存必须指向同一条轨，不一致响亮拒绝；解析出的身份随回执 `data.resolvedIds.trackId` 回显） |
| `trackName` | `string` | 否 | —（说明未给） | 按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份；约束：≤200 |
| `trackIndex` | `integer` | 否 | —（说明未给） | 要移动的音轨在显示顺序里的位置（源轨，与 `newIndex` 同一标尺，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份 |
| `newIndex` | `integer` | 否 | —（说明未给） | 移动后在显示顺序里的位置（0..=显示轨数-1，不含主总线；单轨移动时必填，与 `moves`/`trackOrder` 互斥） |
| `moves` | `array` | 否 | —（说明未给） | Batch sequential moves: array of `{trackId\|trackName\|trackIndex, newIndex}`; unknown keys in items are rejected with -32602 unknownParam. Folder roots move their whole subtree block. Mutually exclusive with single-track fields and `trackOrder`. Committed in one proposal/undo step. |
| `trackOrder` | `array` | 否 | —（说明未给） | Full target display order: array of track IDs/names (non-master tracks, exact permutation). Parent must precede descendants and each folder subtree must be contiguous, otherwise rejected with INVALID_PARAMETER_RANGE(reason: invalidTreeOrder). Mutually exclusive with single-track fields and `moves`. Committed in one proposal/undo step. |
| `includeOps` | `boolean` | 否 | `false` | 是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006] |
| `autoMerge` | `boolean` | 否 | `false` | [ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true` |
| `mergeCommitMessage` | `string` | 否 | `同手动合并的既有缺省`（摘自说明） | [ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\"merge proposal {id}\"`；约束：≤2000 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `TRACK_NOT_FOUND`
- `INDEX_OUT_OF_BOUNDS`
- `INVALID_PARAMETER_RANGE`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
