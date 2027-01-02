<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_genre_recipe`

> 规范 ID：`MCP-TOOL-EXT-GENRE-RECIPE` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

曲风制作配方查询/应用（53 条 GENRE_SOUND_RECIPES 的 MCP 出口，ISS-MY85BQPD-676A8B）：`action:list` 只读返回全部/过滤配方（genreId/nameZh/bpmRange/grooveId/synthPreset/bass808Preset/productionTip）；`action:apply` 把指定 recipeId 的推荐 BPM 中值与命名起步音轨以可撤销提交写入当前活跃工程（需有活跃工程，返回 applied/bpm/previousBpm/trackId/recipe/warnings/pendingProposals；覆盖 BPM 与重复起步轨进 warnings，dryRun 预览如实报 projectChanges/commitCountAfter）。未知 recipeId 返回 INVALID_PARAMETER_RANGE + availableRecipeIds 引导。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `action` | `string` | 否 | `"list"` | `list`（缺省）或 `apply` |
| `recipeId` | `string` | 否 | —（说明未给） | 曲风配方 ID（apply 必填；先 action:list 查看）；约束：≤120 |
| `query` | `string` | 否 | —（说明未给） | list 时按 genreId/nameZh 子串过滤；约束：≤200 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`
- `NO_ACTIVE_PROJECT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
