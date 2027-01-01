<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_render_master_cancel`

> 规范 ID：`MCP-TOOL-EXT-RENDER-MASTER-CANCEL` · 作用域：`app:admin` · 副作用：`session-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

取消排队中或运行中的异步母带渲染任务：排队中（`phase=queued`）从 FIFO 队列撤销票据；运行中（`phase=master`/`contributions`/`writing`）置协作取消令牌、停止后台渲染并清理临时文件；两者都进入 `state=cancelled` / `phase=cancelled` 终态，保证不创建/覆盖输出文件（`fileWritten:false`），`yeban_render_master_status` 可继续查询该终态（`wasQueued`/`wasRunning`/`phaseBefore` 区分取消时阶段）。已完成/失败/已取消的终态返回 `CONFLICT` + `reason:"renderAlreadyTerminal"`；已进入最终原子发布窗口返回 `CONFLICT` + `reason:"renderAlreadyCommitting"`；未知 `renderId` ⇒ `ENTITY_NOT_FOUND` + `reason:"renderNotFound"`。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `renderId` | `string` | 是 | —（说明未给） | 要取消的渲染任务身份（`yeban_render_master_start` 返回的 ULID 字符串）；未知 id 响亮失败；约束：≤256 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `ENTITY_NOT_FOUND`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`session-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
