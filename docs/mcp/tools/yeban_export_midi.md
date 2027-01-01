<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_export_midi`

> 规范 ID：`MCP-TOOL-EXT-EXPORT-MIDI` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

把活跃工程经 yeban-midi 的共享 SMF 映射导出成字节。不给 `path` 时以 base64 内联回传（readOnly，不落盘，调用方自行解码写盘）；给 `path` 时复用同一份 SMF 字节原子落盘并回执 `path`/`bytes`/`sha256`。`note.syllable`（非空）写成 `FF 05` 歌词元事件，条数是响应里的 `data.lyrics`；`phonemes` 没有 SMF 载体 ⇒ 只在工程真带 phonemes 时进 `data.unsupported`。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `path` | `string` | 否 | —（说明未给） | 可选落盘目标 (.mid); 不给则维持 base64 内联回传不落盘; 给定则复用共享 SMF 字节原子写盘 (护栏同 render/stems: 拒绝覆盖工程/锁文件, 失败不留半文件)；约束：≤1024 |
| `overwrite` | `boolean` | 否 | `false` | Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists) |
| `startTick` | `integer` | 否 | `0` | 可选区间起点 tick（960 PPQ，左闭右开）：只导出 [startTick, endTick) 内容并平移到 tick 0；与 sectionId/sectionName 混给响亮拒绝 |
| `endTick` | `integer` | 否 | `到内容末端`（摘自说明） | 可选区间终点 tick（右开，须大于 startTick）；缺省到内容末端 |
| `sectionId` | `string` | 否 | —（说明未给） | 可选：按 section 身份（ULID）导出该段落区间，回执 range 回显 sectionId/sectionName；与 startTick/endTick 混给响亮拒绝 |
| `sectionName` | `string` | 否 | —（说明未给） | 可选：按 section 名精确导出该段落区间（同名多个响亮拒绝并给候选，改用 sectionId）；回执 range 回显 section 身份 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `CLIP_NOT_FOUND`
- `INVALID_PARAMETER_RANGE`
- `CONFLICT`
- `RENDER_FAILED`
- `IO_ERROR`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
