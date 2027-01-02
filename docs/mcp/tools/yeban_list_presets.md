<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_list_presets`

> 规范 ID：`MCP-TOOL-EXT-LIST-PRESETS` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

列出可用的预制: 系统预制 (发行表) + 用户预制库。只读, 不要求活跃工程; `kind` 缺省 `all`; `instrument` 按乐器 slug 过滤; `query` 按 id/name/instrument 子串过滤; `sort` 排序 (default/name/nameDesc/kind/created)。响应 `presets[]` 每条给 `id` / `name` / `kind` / `instrument` / `scope` / `default` (该乐器的默认预制) 等; 坏文件逐条进 `skipped`, 不拦整个列表

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `kind` | `string` | 否 | `"all"` | `system` \| `user` \| `all`（缺省 `all`）；其它值 ⇒ `INVALID_PARAMETER_RANGE` |
| `instrument` | `string` | 否 | —（说明未给） | 乐器 slug 过滤（内置零下载物理建模：`yeban-folk` 39 件民乐/唐乐、`yeban-modal` 含 7 件西方耦合引擎、`yeban-synth`、`yeban-drums`；或 SFZ 如 `salamander-grand`）；不给则不过滤；约束：≤200 |
| `compact` | `boolean` | 否 | `false` | Return compact rows omitting sends/macros/sampleStatus (default false) |
| `query` | `string` | 否 | —（说明未给） | Case-insensitive substring filter on id, name, or instrument；约束：≤200 |
| `limit` | `integer` | 否 | —（说明未给） | Maximum number of presets to return (1..=500)；约束：≤500；≥1 |
| `offset` | `integer` | 否 | `0` | Number of matched presets to skip (default 0)；约束：≤Some(100_000) |
| `sort` | `string` | 否 | `"default"` | 排序: `default`（缺省发行表序）\| `name` \| `nameDesc` \| `kind` \| `created`（id 升序）; 其它值 ⇒ `INVALID_PARAMETER_RANGE`; 非缺省时响应回读 `sort` |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
