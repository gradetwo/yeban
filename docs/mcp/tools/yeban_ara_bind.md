<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_ara_bind`

> 规范 ID：`MCP-TOOL-EXT-ARA-BIND` · 作用域：`AppNative` · 副作用：`session-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

把一段音频 wav 绑定到 ARA 插件（ARA2 宿主原型）：plan 只做实参校验 + wav 解码，apply 打开 ARA 会话并以 sessionId 登记进会话 registry。绑定不改工程、不落盘（会话运行态；打开/关闭工程整体重置）；sessionId 只在本会话有效。pluginId 不给则取首个 ARA 类；MIDI 轨不能挂 ARA（须先渲染成音频）。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `pluginPath` | `string` | 是 | —（说明未给） | 插件路径：.vst3 包路径或散动态库路径；须位于平台插件标准根或环境变量 `YEBAN_VST3_PATHS`/`YEBAN_CLAP_PATHS` 指定的目录内（根外 ⇒ `pluginPathNotAllowed`）；打不开 ⇒ `IO_ERROR`；约束：≤1024 |
| `pluginId` | `string` | 否 | —（说明未给） | ARA 类名；不给则取首个 ARA 类；指名类不存在或无同名 Audio Module 类 ⇒ `INVALID_PARAMETER_RANGE`；约束：≤256 |
| `wavPath` | `string` | 是 | —（说明未给） | 片段 wav 路径；解码失败 ⇒ `IO_ERROR`；约束：≤1024 |
| `tempoBpm` | `number` | 否 | `120.0` | 片段速度（BPM）；缺省 120；须为有限正数（> 0） |
| `loopIterations` | `integer` | 否 | `1` | 循环迭代数；缺省 1；须 ≥ 1 且 ≤ 4096（上限与宿主 MAX_LOOP_ITERATIONS 同源） |
| `muted` | `boolean` | 否 | `false` | 静音摆放；缺省 false；静音时不建 playback region |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`
- `IO_ERROR`

## 许可清单

- 调用作用域（许可）：`AppNative`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`session-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
