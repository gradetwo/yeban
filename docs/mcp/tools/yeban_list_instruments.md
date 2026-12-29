<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_list_instruments`

> 规范 ID：`MCP-TOOL-EXT-LIST-INSTRUMENTS` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

列出本会话已装载的 SFZ 乐器（会话运行态不落盘，空时返回空数组 + `note`）。装乐器用 `yeban_load_sfz`，绑轨用 `yeban_edit_notes` 的 `insertDevice`。传 `directory` 时改扫磁盘目录（不查会话、不装载；目录不存在 ⇒ `IO_ERROR`）；传 `includeEffectParams:true` 或 `effectGroup` 可同时返回内置效果器参数注册表。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false`（摘自说明） | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键重放回首次缓存（`replayed:true`）；空串=未提供；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）；约束：≤256 |
| `directory` | `string` | 否 | —（说明未给） | 可选: 目录模式的根目录（磁盘路径）；给出时递归扫描该目录的 SFZ 与 manifest，不查会话 registry；不存在/不是目录 ⇒ `IO_ERROR`；不给 = 会话模式（既有行为）；约束：≤1024 |
| `includeEffectParams` | `boolean` | 否 | —（说明未给） | 可选: true 时在同一次会话模式响应里返回引擎认的**全部效果器参数**（`data.effectParams[]`: 规范名 / canonicalName / aliases / unit / min / max / default / doc / group / consumed）与分组表 `data.effectGroups[]`（与 insertDevice 校验同一份词表）。consumed:true = 引擎真的消费；未列出的名字只存储不生效（由 insertDevice 的 warnings 点名）。与 directory 同给 ⇒ INVALID_PARAMETER_RANGE |
| `effectGroup` | `string` | 否 | —（说明未给） | 可选: 只返回某个器件分组的参数（id 逐字取自 effect_params 模块的 EFFECT_GROUPS 常量，如 reverb / eq / channelStrip）；未知分组 ⇒ INVALID_PARAMETER_RANGE（unknownEffectGroup，带 availableGroups）。给出时隐含 includeEffectParams:true |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`
- `IO_ERROR`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
