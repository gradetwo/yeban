<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_scan_plugins`

> 规范 ID：`MCP-TOOL-EXT-SCAN-PLUGINS` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

⛔ 已按 Wang 2026-11-24 裁决硬禁用（VST3 只接 GUI、MCP 不接）：调用一律返回 vst3GuiOnly，不扫描、不加载；vst3GuiOnly 是终态拒绝，不是可修正的参数错误，改参数重试不会成功。原只读枚举语义：VST3 扫 `YEBAN_VST3_PATHS` 与平台 VST3 标准根、CLAP 扫 `YEBAN_CLAP_PATHS` 与平台 CLAP 标准根（各扫各根，`paths` 额外目录两边都算），逐个打开枚举实例化探针，失败记原因不中断；额外目录不存在或读不了逐条点名（missing_roots 与 unreadable_roots 分列），不静默跳过。GUI 插件禁用表（plugin_status，上限 512 条）参与扫描：模块级禁用条目整模块跳过不探针，类级禁用条目不产出该类行、改产合成禁用行；路径按分隔符与 Windows 大小写规范化比较。扫描只证明能打开实例化通过验证激活，不证明真实工程里出声。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `paths` | `array` | 否 | —（说明未给） | 额外扫描目录（数组，逐项为路径字符串），VST3 与 CLAP 两边都算；不给则只扫环境变量（`YEBAN_VST3_PATHS` 与 `YEBAN_CLAP_PATHS`）与平台标准根；不存在的目录逐条点名记 missing_roots、读不了的记 unreadable_roots，不静默跳过 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
