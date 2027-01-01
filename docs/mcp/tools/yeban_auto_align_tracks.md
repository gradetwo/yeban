<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_auto_align_tracks`

> 规范 ID：`MCP-TOOL-EXT-PHASE-ALIGN-AUTO` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

自动相位对齐：对两轨 solo 渲染做归一化互相关，测延时 `lagSamples` 并经提案路径给先到轨施加正延时（反相时翻目标轨极性）。`apply` 缺省 true（false 只测不写），`autoMerge` 缺省 false；|ρ| < 0.3 ⇒ `lowCorrelation`，超 ±4800 采样 ⇒ `compensationOutOfRange`；未注入 provider ⇒ `CONFLICT` + `providerUnavailable`。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `referenceTrackId` | `string` | 是 | —（说明未给） | 基准轨 EntityId（26 字符 ULID）；时间锚点：补偿只延时先到的轨，基准轨是被对齐的参照 |
| `targetTrackId` | `string` | 是 | —（说明未给） | 目标轨 EntityId（26 字符 ULID）；须与基准轨不同，相同 ⇒ `INVALID_PARAMETER_RANGE` + `sameReferenceAndTarget`；音轨不存在 ⇒ `TRACK_NOT_FOUND` |
| `maxLagMs` | `number` | 否 | `50.0` | 最大搜索延时（毫秒，缺省 50；须 > 0 且折算 ≤ 4800 采样；越界 ⇒ `INVALID_PARAMETER_RANGE` + `maxLagOutOfRange`） |
| `apply` | `boolean` | 否 | `true` | 缺省 true = 有补偿时建提案；false = 只测量、不建提案（响应仍带完整测量字段，`applied: false`） |
| `autoMerge` | `boolean` | 否 | `false` | [ADR-0029]：缺省 false = 只建提案；true = 同一次调用内背靠背执行既有的合并实现（与 `yeban_edit_notes` 同一条纪律） |
| `mergeCommitMessage` | `string` | 否 | `同手动合并的既有缺省`（摘自说明） | [ADR-0029]：`autoMerge` 合并提交的信息，只随 `autoMerge:true` 生效；缺省同手动合并的既有缺省；约束：≤2000 |
| `includeOps` | `boolean` | 否 | `false` | 是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006] |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `INVALID_PARAMETER_RANGE`
- `TRACK_NOT_FOUND`
- `CONFLICT`
- `RENDER_FAILED`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
