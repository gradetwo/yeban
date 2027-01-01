<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_import_musicxml`

> 规范 ID：`MCP-TOOL-EXT-IMPORT-MUSICXML` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

从磁盘导入 MusicXML / .mxl 文件到指定空 MIDI 片段，采纳速度/拍号并原子提交撤销历史。调号不采纳（key/clef 未实现，见 unsupportedElements），响应无 adoptedKeySignature 字段。部件不分轨（全部音符合成单轨）；未采纳元数据原因见 `data.losses.aux_events`，响应字段见 `domain/import_musicxml.rs` 的 `describe()`。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `path` | `string` | 是 | —（说明未给） | 源 MusicXML (.musicxml) 或压缩 (.mxl) 文件磁盘路径；约束：≤1024 |
| `trackId` | `string` | 否 | —（说明未给） | 可选的目标音轨 EntityId (26 字符 ULID)；缺省由 destination 选择第一条**带 MIDI 片段**的非 master 音轨（与 app CLI 的 --import-musicxml 同一条规则；音频片段不会成为目标） |
| `clipId` | `string` | 否 | `取目标音轨上的第一个`（摘自说明） | 可选的目标片段 EntityId (26 字符 ULID)；缺省取目标音轨上的第一个 **MIDI** 摆放（音频摆放跳过）；显式指定 `clipId` 时：音频片段 ⇒ 拒绝，非空 MIDI ⇒ CONFLICT；缺省时若默认目标非空则自动新建空片段（T-FIX-364），不报 CONFLICT |
| `splitTracks` | `boolean` | 否 | `true` | Whether to split multi-part MusicXML scores into separate MIDI tracks (default true). |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `FILE_NOT_FOUND`
- `IO_ERROR`
- `INVALID_PARAMETER_RANGE`
- `TRACK_NOT_FOUND`
- `CLIP_NOT_FOUND`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
