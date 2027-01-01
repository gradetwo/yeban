<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_freeze_track`

> 规范 ID：`MCP-TOOL-EXT-FREEZE-TRACK` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

冻结一条轨并走既有烘焙渲染旁路（`Op::SetTrackFrozen` 的 MCP 出口；冻结 S4）。`oldFrozen` 由服务端从当前工程读，调用方不传；重复冻结 ⇒ `CONFLICT` + `reason:"alreadyFrozen"` + `hint:"call yeban_unfreeze_track first"`。缺省建提案（回执顶层带 `proposalId`，`structuredContent` 同带；`yeban_list_proposals` 的 `proposals` 条目数组可对照），`autoMerge:true` 可同次合并落工程；冻结后只接受混音（mute/solo、音量/声相/发送增益参数）、改名/颜色/文件夹/武装与解冻操作，内容编辑会被模型拒绝。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `trackId` | `string` | 否 | —（说明未给） | 要冻结的音轨 EntityId（26 字符 ULID）；不存在 ⇒ TRACK_NOT_FOUND（与 `trackName` / `trackIndex` 三选一或并存） |
| `trackName` | `string` | 否 | —（说明未给） | Target track name (alternative to trackId / trackIndex)；约束：≤200 |
| `trackIndex` | `integer` | 否 | —（说明未给） | Target track 0-based index (alternative to trackId / trackName) |
| `includeOps` | `boolean` | 否 | `false` | 是否回传完整 op 载荷（审查用途），缺省 false |
| `autoMerge` | `boolean` | 否 | `false` | 缺省 false = 只建提案；true = 同次调用合并落工程 |
| `mergeCommitMessage` | `string` | 否 | —（说明未给） | `autoMerge:true` 时的合并提交信息；约束：≤2000 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `TRACK_NOT_FOUND`
- `CONFLICT`
- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
