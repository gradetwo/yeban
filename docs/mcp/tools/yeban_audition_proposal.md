<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_audition_proposal`

> 规范 ID：`MCP-TOOL-EXT-AUDITION-PROPOSAL` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

对指定**未合并**提案做 dryRun 试听：在提案分支的克隆体上（proposal_project_after）跑与 yeban_render_master 同一条渲染路径，回传 base64 WAV、sha256、时长、实测 truePeakDbtp 与 loudness。**不改提交图谱、不改提案记录、不落盘**；听到的就是将来 merge 会得到的同一分支。只渲染前 `seconds` 秒（缺省 10，1..=30），避免长工程把回包撑爆。`identicalToMain` 按同窗渲染字节/sha 与主线比较（freeze/改色/静音轨编辑等无听感差异 ⇒ true，并给 `mainlineSha256` 与 `noDifferenceReason`）；`idempotencyKey` 无论是否给 `outputPath` 都生效（同键同参回 `replayed:true` 缓存、同键异参 `idempotencyKeyConflict` 零执行、提案 merged/rejected 后同键重放仍回缓存）。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `proposalId` | `string` | 是 | —（说明未给） | 未合并提案的 26 字符 ULID（与 yeban_list_proposals 的 proposals[].proposalId 同形）；不存在/已合并/已拒绝 ⇒ PROPOSAL_NOT_FOUND 或 CONFLICT |
| `seconds` | `number` | 否 | `10.0` | 试听片段秒数（0 < seconds <= 30）；缺省 10。走渲染器的 durationSeconds，从 0 tick 起算 |
| `outputPath` | `string` | 否 | —（说明未给） | Optional WAV output path; when given, writes the audition WAV to disk and omits wavBase64 (receipt < 10 KB).；约束：≤1024 |
| `overwrite` | `boolean` | 否 | `false` | When outputPath is given, whether to overwrite an existing file (default false). |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `PROPOSAL_NOT_FOUND`
- `INVALID_PARAMETER_RANGE`
- `CONFLICT`
- `RENDER_FAILED`
- `IO_ERROR`
- `DISK_FULL`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
