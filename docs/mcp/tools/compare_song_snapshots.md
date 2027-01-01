<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `compare_song_snapshots`

> 规范 ID：`MCP-TOOL-EXT-COMPARE-SNAPSHOT` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

返回两版 Songmap 快照的 A/B Diff: 逐小节差值 (Δ = B − A, 全精度口径与 `get_song_overview` 同) + 新增/删除小节 + 异常与重复条目的增减 + 结构摘要变化。快照 = `get_song_overview` 的 `data` 原样: 先取修改前快照 A, 改谱后再取当前版 B, 两份原样传进来。只比小节级: 任一快照含拍级行 ⇒ `INVALID_PARAMETER_RANGE` (`reason:"snapshotMismatch"`); 两版 `schema_version`/`band_definitions_hz` 不等 ⇒ 同码; 两版 `project_id` 不等或任一缺失 ⇒ 同码 (`field:"project_id"`, 无法证明同一工程时一律拒绝); 快照形状非法 ⇒ 同码 (`reason:"invalidSnapshot"`)。快照自带或当前会话有未合并提案时顶层附 `pendingProposals {snapshotA?, snapshotB?, current?, note}`（Diff 数值只含主分支快照、未含提案；无提案时缺席）。只读: 不要求活跃工程、不改工程、不落盘。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `snapshot_a` | `object` | 是 | —（说明未给） | 修改前的快照：`get_song_overview` 的 `data`（`SongOverview`，schema 1.1）原样；非对象 ⇒ 协议层 `-32602`（注册表类型先拒），形状非法 ⇒ `INVALID_PARAMETER_RANGE`（`reason: "invalidSnapshot"`） |
| `snapshot_b` | `object` | 是 | —（说明未给） | 当前版的快照：`get_song_overview` 的 `data`（`SongOverview`，schema 1.1）原样；与 `snapshot_a` 同口径（版本 / 频段定义 / 小节级） |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
