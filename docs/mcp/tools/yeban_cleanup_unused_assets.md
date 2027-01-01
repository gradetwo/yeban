<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_cleanup_unused_assets`

> 规范 ID：`MCP-TOOL-EXT-CLEANUP-UNUSED-ASSETS` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

未引用资产读数与清理（2016847）：池里有字节、但工程与可解析历史都不引用的资产清单（count/totalBytes/items[{hash,name,bytes,indexed}]，与 yeban_query_project 的 unreferencedAssets 同口径）。confirm 缺省 false 只列清单不删；confirm:true 提交 Op::RemoveAsset 移除索引并把池字节移出会话池（保存不再写出，引用资产不动），字节进会话 retired 暂存，撤销清理可恢复索引与字节。无未引用资产时 confirm:true 也是空操作 applied:false。applied:true 时回执 dirty:true，删除靠保存写容器持久化，未保存前仅会话内生效。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `confirm` | `boolean` | 否 | `false` | 显式确认清理；缺省 false 只列清单 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
