<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_set_macro`

> 规范 ID：`MCP-TOOL-007` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

调节乐器宏旋钮, 触发级联平滑自动化展开

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `trackId` | `string` | 否 | —（说明未给） | 音轨 EntityId (26 字符 ULID); 音轨不存在 ⇒ `TRACK_NOT_FOUND`；⭐ T-FIX-563：也可改用 `trackName` / `trackIndex` 按名/按序号寻址（三者三选一或并存，并存必须指向同一条轨，不一致响亮拒绝；解析出的身份随回执 `data.resolvedIds.trackId` 回显） |
| `trackName` | `string` | 否 | —（说明未给） | 按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份；约束：≤200 |
| `trackIndex` | `integer` | 否 | —（说明未给） | 按显示位置寻址（`display_track_ids` 里的位置，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份 |
| `macroIndex` | `integer` | 是 | —（说明未给） | 宏索引 (整数; 须落在该轨宏数组内, 越界 ⇒ `INDEX_OUT_OF_BOUNDS`) |
| `value` | `number` | 是 | —（说明未给） | 目标宏值 (宏位置, 值域 0..=1; 越界由模型层拒绝) |
| `mappings` | `array|null` | 否 | —（说明未给） | 整体替换该宏的映射列表: 每项 = {"target": <AutomationTarget 同形载荷>, "depth": <目标单位振幅>}，target 各变体的字段形状与必填项见本参数 `items` 子 schema (字段名 snake_case，如 {"SendGain":{"track_id":"…","edge_id":"…"}})。提供时在值调整的级联展开之后追加 `Op::SetMacroMappings` (old = 文档现值, 陈旧载荷在模型层逐项相等校验; 空数组 = 清空全部映射); 缺省 / null = 不动映射 |
| `includeOps` | `boolean` | 否 | `false` | 是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006] |
| `autoMerge` | `boolean` | 否 | `false` | [ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true` |
| `mergeCommitMessage` | `string` | 否 | `同手动合并的既有缺省`（摘自说明） | [ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `"merge proposal {id}"`；约束：≤2000 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `TRACK_NOT_FOUND`
- `INDEX_OUT_OF_BOUNDS`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
