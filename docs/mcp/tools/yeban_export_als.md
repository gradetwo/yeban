<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_export_als`

> 规范 ID：`MCP-TOOL-EXT-EXPORT-ALS` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

把活跃工程原子导出为 Ableton Live `.als`（Gzip XML），响应字段见 outputSchema。`path` 为目录或父目录不存在时拒绝落盘（不自动建父目录）；须启用 `experimental-als-export`，否则回 `RENDER_FAILED` + `featureNotCompiled`；`dryRun` 仅返回实测字节与损失表。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `path` | `string` | 是 | `拒绝覆盖`（摘自说明） | `.als` 文件落点。目标是目录 ⇒ `INVALID_PARAMETER_RANGE`（targetIsDirectory）；父级不是目录 ⇒ `INVALID_PARAMETER_RANGE`；父目录不存在 ⇒ `IO_ERROR`（parentDirectoryMissing）；已存在文件默认拒绝覆盖（传 `overwrite: true` 才覆盖）；约束：≤1024 |
| `overwrite` | `boolean` | 否 | `false` | Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `INVALID_PARAMETER_RANGE`
- `CONFLICT`
- `RENDER_FAILED`
- `IO_ERROR`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
