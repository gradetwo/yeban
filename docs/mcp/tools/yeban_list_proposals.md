<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_list_proposals`

> 规范 ID：`MCP-TOOL-EXT-LIST-PROPOSALS` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

列出当前**未合并**的提案（只读）：每条给 `proposalId` / `branch` / `kind` / `title` / `status` / `opCount` / `opKinds` 等（键全集见 outputSchema）。没有未合并的提案 ⇒ `proposals: []` + 一句 `note`（⛔ 不报错）。未合并提案随工程容器落盘：保存后重开工程（或进程重启后重新打开）会恢复它们，`proposalId` 不变、可继续 merge / reject。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false`（摘自说明） | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键重放回首次缓存（`replayed:true`）；空串=未提供；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）；约束：≤256 |
| `kind` | `string` | 否 | —（说明未给） | 只看某一类提案; 合法值见本参数的 enum 数组 (来源 `domain::proposal::PROPOSAL_KINDS`, 与提案恢复白名单 / 清单筛选 / 生产者常量同一张表: section / notes / macro / plugin / preset / move_track / generate_drum_pattern / otcp-correct / freeze / beat_import); 其余取值 ⇒ `INVALID_PARAMETER_RANGE` (⛔ 不静默返回全部) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
