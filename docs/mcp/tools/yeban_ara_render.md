<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_ara_render`

> 规范 ID：`MCP-TOOL-EXT-ARA-RENDER` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

把已绑定 ARA 会话离线渲染成 WAV（ARA2 宿主原型）：按块调处理器渲染整段，编成 32-bit float WAV 后原子落盘。回帧数、峰值、非零帧数、字节数与文档 blob 的字节数与 SHA-256。渲染仅支持 44100Hz 片段，非 44100 片段响亮失败、不静默变调或截断。会话不存在 ⇒ `INVALID_PARAMETER_RANGE` + `araSessionNotFound`。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `sessionId` | `string` | 是 | —（说明未给） | 会话 id（`yeban_ara_bind` 的响应）；不存在 ⇒ `INVALID_PARAMETER_RANGE`；约束：≤200 |
| `outPath` | `string` | 是 | —（说明未给） | 输出 wav 路径；父目录不存在 ⇒ `IO_ERROR`；约束：≤1024 |
| `blockFrames` | `integer` | 否 | `1024` | 渲染块大小；缺省 1024；须在 1..=4096 内 |
| `overwrite` | `boolean` | 否 | `false` | Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`
- `IO_ERROR`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
