<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_render_master_status`

> 规范 ID：`MCP-TOOL-EXT-RENDER-MASTER-STATUS` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

按 `renderId` 查询异步母带渲染：`state` = `rendering` / `done` / `failed`，`phase` = `queued` / `master` / `contributions` / `writing` / `done` / `failed`，并带 `queue{limit,running,queued,position}` 队列深度信号（position 为 null 表示不在队），并带 `phaseHistory` 与真实 `progress`（`doneFrames` / `totalFrames` / `ratio` / `percent`）。`done` 时 `result` 与同步 `yeban_render_master` 的 `data` 同形（含 `path` / `sha256` / `masterDigest`）；`failed` 时 `reason` 带 `code` / `message` / `data` / `correctiveHint`。`contributions.enabled:true` 时带 `mode:"perTrackRerender"`、`extraRenders`、`tracksCompleted/tracksTotal`、`currentTrack` 与成本说明。未知 `renderId` ⇒ `ENTITY_NOT_FOUND` + `reason:"renderNotFound"` + `knownRenderIds`，⛔ 不静默等待。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false`（摘自说明） | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键重放回首次缓存（`replayed:true`）；空串=未提供；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）；约束：≤256 |
| `renderId` | `string` | 是 | —（说明未给） | `yeban_render_master_start` 返回的任务身份（ULID 字符串）；未知 id 响亮失败 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `ENTITY_NOT_FOUND`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
