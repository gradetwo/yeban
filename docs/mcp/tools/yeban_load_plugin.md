<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_load_plugin`

> 规范 ID：`MCP-TOOL-EXT-LOAD-PLUGIN` · 作用域：`AppNative` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

⛔ 已按 Wang 2026-11-24 裁决硬禁用（VST3 只接 GUI、MCP 不接）：调用一律返回 vst3GuiOnly，不加载插件；vst3GuiOnly 是终态拒绝，不是可修正的参数错误，改参数重试不会成功。原装载语义：验证加载一个 VST3 插件并经提案路径挂到指定轨道（`kind` 缺省 `instrument`）；测试桩 `stub:sine`/`stub:gain` 可用（仅测试夹具）。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `trackId` | `string` | 是 | —（说明未给） | 目标音轨 EntityId（26 字符 ULID）；设备追加到该轨 devices 末尾；音轨不存在 ⇒ `TRACK_NOT_FOUND` |
| `pluginPath` | `string` | 是 | —（说明未给） | 插件路径：.vst3 包路径、散动态库路径，或测试桩 stub:sine（仅测试夹具）；打不开 ⇒ `IO_ERROR`；约束：≤1024 |
| `pluginId` | `string` | 否 | —（说明未给） | 类名或类 CID 十六进制；不给则按 `kind` 取首个同类；指名类不存在或 kind 不对 ⇒ `INVALID_PARAMETER_RANGE`；约束：≤256 |
| `kind` | `string` | 否 | `"instrument"` | 插件种类：`instrument`（缺省，挂 ExternalInstrument）或 `effect`（挂 ExternalEffect）；其它值 ⇒ `INVALID_PARAMETER_RANGE` |
| `autoMerge` | `boolean` | 否 | `false` | [ADR-0029]：缺省 false = 只建提案；true = 同一次调用内背靠背执行既有的合并实现（与 `yeban_edit_notes` 同一条纪律） |
| `mergeCommitMessage` | `string` | 否 | `同手动合并的既有缺省`（摘自说明） | [ADR-0029]：`autoMerge` 合并提交的信息，只随 `autoMerge:true` 生效；缺省同手动合并的既有缺省；约束：≤2000 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `TRACK_NOT_FOUND`
- `IO_ERROR`
- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`AppNative`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
