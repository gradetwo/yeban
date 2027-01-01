<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_midi_input_probe`

> 规范 ID：`MCP-TOOL-EXT-MIDI-INPUT` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

打开一个物理 MIDI 输入端口并收一段事件窗口（只读；yeban-app 默认档已含 `midi-input`；独立 `yeban-mcp` 默认档**不含**该 feature，未启用时如实报结构化不可用（errorKind: buildFeatureRequired），需 `--features midi-input` 重新构建）。端口只在事件窗口内持有，返回前关闭；不注册进会话 registry、不改工程、不落盘。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `port` | `string` | 否 | `仅在**恰好一个**端口时合法`（摘自说明） | 端口选择: 全十进制字符串 (如 "0") 按端口下标; 否则按**大小写不敏感的名字子串**匹配。缺省仅在**恰好一个**端口时合法 (两个同型号设备时"默认挑第一个"会让调用方以为在跟另一台说话) ⇒ 否则 `INVALID_PARAMETER_RANGE` (reason: midiInputPortRequired / midiInputNoSuchPortIndex / midiInputUnknownPort / midiInputAmbiguousPort); 空串按歧义拒绝；约束：≤200 |
| `seconds` | `number` | 否 | `3.0` | 收取窗口秒数 (0 < seconds <= 60); 缺省 3。本工具在请求线程上**真的等**这段窗口 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `CONFLICT`
- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
