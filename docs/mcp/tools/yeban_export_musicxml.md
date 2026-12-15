<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_export_musicxml`

> 规范 ID：`MCP-TOOL-EXT-EXPORT-MUSICXML` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

把活跃工程经 yeban-midi 的共享映射导出成 MusicXML 文本。不给 `path` 时以 UTF-8 文本内联回传（readOnly，不落盘，调用方自行写盘）；给 `path` 时复用同一份 XML 文本原子落盘并回执 `path`/`bytes`/`sha256`。静音摆放/音频轨/主总线轨跳过并计数，循环摆放不展开，表现力字段只计数；响应字段见 `domain/export_musicxml.rs` 的 `data()`。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false`（摘自说明） | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键重放回首次缓存（`replayed:true`）；空串=未提供；作用域=工具名+键；约束：≤256 |
| `path` | `string` | 否 | —（说明未给） | 可选落盘目标 (只接受 .musicxml 后缀, .mxl/.xml 等响亮拒绝并点名; 目标已存在拒绝覆盖); 不给则维持 UTF-8 文本内联回传不落盘; 给定则复用共享 XML 文本原子写盘 (护栏同 render/stems: 拒绝覆盖工程/锁文件, 失败不留半文件)；约束：≤1024 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `INVALID_PARAMETER_RANGE`
- `CONFLICT`
- `IO_ERROR`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
