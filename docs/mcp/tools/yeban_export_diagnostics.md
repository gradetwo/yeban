<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_export_diagnostics`

> 规范 ID：`MCP-TOOL-EXT-DIAGNOSTICS` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

把调试信息与相关文件采集并导出成 zip 诊断包 (人工触发, 供复现排查)

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false`（摘自说明） | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键重放回首次缓存（`replayed:true`）；空串=未提供；作用域=工具名+键；约束：≤256 |
| `outDir` | `string` | 否 | `为系统临时目录`（摘自说明） | 输出目录; 缺省为系统临时目录 (响应里给出完整路径)；约束：≤1024 |
| `includeProject` | `boolean` | 否 | `false,`（摘自说明） | 显式 opt-in: 是否把工程文档放进 project/ (默认 false, 隐私决定); 显式 true 但当前没有活跃工程 ⇒ 响亮拒绝且不写包 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `IO_ERROR`
- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
