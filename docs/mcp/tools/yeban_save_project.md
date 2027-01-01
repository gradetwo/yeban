<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_save_project`

> 规范 ID：`MCP-TOOL-002` · 作用域：`app:save` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

将内存权威状态与 CAS 资产原子刷盘; 有未完成异步 render 时回执带 `pendingRenders` 与 `warnings[kind=pendingRenders]`：render 不随工程落盘，done 前结束会话将放弃任务且新会话无法恢复旧 renderId，须先等待或用 yeban_render_master_cancel 取消排队中或运行中的任务 stdio 活跃工程每进程独立; 新会话先 yeban_open_project

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `force` | `boolean` | 否 | `false` | 忽略未保存标记强制落盘；源文件自打开/上次保存后被外部改写或删除时，保存与另存为默认响亮拒绝（externalFileChanged），force:true 才显式接受以内存快照覆盖/另存 |
| `path` | `string` | 否 | —（说明未给） | 可选**另存为**目标: 给一个与活跃工程不同的新路径时, 内容写到该文件并把活跃工程切换过去 (后续保存落新文件); 目标已存在 ⇒ `CONFLICT`。只读工程不给 `path` 会被拒, 错误 hint 指向本参数；约束：≤1024 |
| `includeUserPresets` | `boolean` | 否 | `true` | 导出时是否带出用户预制（设计稿 §5；缺省 true = 物化进包，条目名 `presets/user/<id>.json`，一律 stored；false = 不内嵌，接收方打开缺用户预制会响亮报错）。收据 `embeddedPresets` 如实报内嵌预制数、字节数与本取值 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `IO_ERROR`
- `DISK_FULL`

## 许可清单

- 调用作用域（许可）：`app:save`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
