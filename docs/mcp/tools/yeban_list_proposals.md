<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_list_proposals`

> 规范 ID：`MCP-TOOL-EXT-LIST-PROPOSALS` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

列出当前**未合并**的提案（只读）：每条给 `proposalId` / `branch` / `kind` / `title` / `status` / `opCount` / `opKinds` 等。计数口径：`openCount` 恒为**全部**未合并提案数（不随 `kind` 过滤变化）、`filteredCount` 为本次返回条数、`kindFilter` 回显过滤条件（无过滤为 `null`）、`totalCount` 为全部提案记录数（含已合并/已拒绝）——带 `kind` 时看 `filteredCount` 判断本类条数、看 `openCount` 判断是否还有其他类别待处理。没有未合并的提案 ⇒ `proposals: []` + 一句 `note`（⛔ 不报错）。没有活跃工程（未打开 / 已关闭）⇒ 同样空清单 + `activeProject:false` + note 明示无活跃工程，⛔ 不返回已关闭工程的陈旧提案、不引导 merge/reject；重开工程后其已保存提案恢复。未合并提案随工程容器落盘：保存后重开工程（或进程重启后重新打开）会恢复它们，`proposalId` 不变、可继续 merge / reject。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `kind` | `string` | 否 | —（说明未给） | 只看某一类提案 (过滤只影响 `proposals`/`filteredCount`; `openCount` 恒为全部未合并数、`totalCount` 恒为全部提案记录数, 回执 `kindFilter` 回显本过滤); 合法值见本参数的 enum 数组 (来源 `domain::proposal::PROPOSAL_KINDS`, 与提案恢复白名单 / 清单筛选 / 生产者常量同一张表: section / notes / macro / plugin / preset / move_track / generate_drum_pattern / otcp-correct / freeze / beat_import); 其余取值 ⇒ `INVALID_PARAMETER_RANGE` (⛔ 不静默返回全部) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
