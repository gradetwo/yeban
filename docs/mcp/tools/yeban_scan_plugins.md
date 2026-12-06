<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_scan_plugins`

> 规范 ID：`MCP-TOOL-EXT-SCAN-PLUGINS` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

⛔ 已按 Wang 2026-11-24 裁决硬禁用（VST3 只接 GUI、MCP 不接）：调用一律返回 vst3GuiOnly，不扫描、不加载。原只读枚举语义：扫描 `YEBAN_VST3_PATHS` 与平台标准路径 + `paths` 额外目录，逐个打开枚举实例化探针，失败记原因不中断；扫描只证明能打开实例化通过验证激活，不证明真实工程里出声。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false`（摘自说明） | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键重放回首次缓存（`replayed:true`）；空串=未提供；作用域=工具名+键；约束：≤256 |
| `paths` | `array` | 否 | —（说明未给） | 额外扫描目录（数组，逐项为路径字符串）；不给则只扫环境变量与平台标准路径；不存在的目录静默跳过，不报错 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
