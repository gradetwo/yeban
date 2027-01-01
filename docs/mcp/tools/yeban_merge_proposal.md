<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_merge_proposal`

> 规范 ID：`MCP-TOOL-009` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

将审查通过的 AI 提案分支以原子 `Op::Batch` 合并至主分支并广播重绘；**合并只改活跃工程内存态，不等于落盘**——回执的 `persisted` 给出真话，`false` 时必须按 `nextStep` 调用 `yeban_save_project` 再结束会话

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `proposalId` | `string` | 是 | —（说明未给） | 提案分支 EntityId（26 字符 ULID）；无活跃工程 ⇒ `NO_ACTIVE_PROJECT`；提案不存在 ⇒ `PROPOSAL_NOT_FOUND`；约束：≤26 |
| `commitMessage` | `string` | 否 | `"merge proposal {proposalId}"`（摘自说明） | 合并提交信息; 缺省 = `"merge proposal {proposalId}"` [ADR-0029] (建议显式书写, 但不再必填 —— 代码口径 `plan_merge` 本来就接受缺省)；约束：≤2000 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `PROPOSAL_NOT_FOUND`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
