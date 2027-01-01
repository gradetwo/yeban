<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_import_beats`

> 规范 ID：`MCP-TOOL-EXT-IMPORT-BEATS` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

导入外部 beat 时间戳文件（.csv / beats.json）生成速度图提案（2019669）：单一速度写 bpm，变速写速度点，走既有提案机制；坏文件响亮报错，工程不动。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `path` | `string` | 是 | —（说明未给） | 源 beat 文件磁盘路径（.csv 每行一个秒级时间戳，或 beats.json）；约束：≤1024 |
| `includeOps` | `boolean` | 否 | `false` | 是否回传完整 op 载荷（审查用途），缺省 false |
| `autoMerge` | `boolean` | 否 | `false` | 缺省 false = 只建提案；true = 同次调用合并落工程 |
| `mergeCommitMessage` | `string` | 否 | —（说明未给） | `autoMerge:true` 时的合并提交信息；约束：≤2000 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `FILE_NOT_FOUND`
- `IO_ERROR`
- `INVALID_PARAMETER_RANGE`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
