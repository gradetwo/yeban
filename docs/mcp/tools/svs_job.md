<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `svs_job`

> 规范 ID：`MCP-TOOL-EXT-SVS-JOB` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：查询类 · 幂等：是 · dryRun：支持

查 SVS 任务状态、取音频与回执（`want` 缺省 `status`）。`audio` 按 `part` + `take` 取单份 wav（不混音；失败或未完成 ⇒ `IO_ERROR`），给 `trackId` 时按 `yeban_import_audio` 落轨（`license` 必填且须在白名单），否则只返暂存路径。SoulX 按乐谱时钟贴轨（偏差 >100 ms 记入 `deviationWarnings`），VocalRender 按实测起点贴。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `job_id` | `string` | 是 | —（说明未给） | SVS 任务 id（服务端生成的 16 位十六进制；本层只接受字母 / 数字 / `_` / `-`，防 URL 路径与暂存文件名越界） |
| `want` | `string` | 否 | `"status"` | `status` \| `audio` \| `receipt`，缺省 `status` |
| `part` | `string` | 否 | —（说明未给） | `want=audio` 时必填：part label（服务端允许多遍歧义回落，但本工具⛔ 不替调用方猜是哪一遍）；约束：≤200 |
| `take` | `integer` | 否 | —（说明未给） | `want=audio` 时必填：遍号（0 起） |
| `trackId` | `string` | 否 | —（说明未给） | `want=audio` 时可选：给了就把取回的 wav 落到该轨（26 字符 ULID）；不给只返回暂存路径 |
| `startTick` | `integer` | 否 | `0` | 落轨时乐谱起点 tick（缺省 0；只在给了 `trackId` 时有效；SoulX 按此贴轨，VocalRender 在此基础上按实测首音节移位） |
| `license` | `string` | 否 | —（说明未给） | 落轨时必填：资产许可标识（须在 `assets/samples/manifest.json` 白名单内，如 `CC0-1.0`；与 `yeban_import_audio` 同一条 MUST-GATE-014 判定，本工具不发明默认值）；约束：≥1 |
| `gainDb` | `number` | 否 | `0.0` | 落轨时片段增益（dB，缺省 0.0；只在给了 `trackId` 时有效） |
| `service_url` | `string` | 否 | `http://127.0.0.1:8000`（摘自说明） | SVS 服务地址（只支持 http）；缺省读 `YEBAN_SVS_URL` 环境变量，再缺省 `http://127.0.0.1:8000` |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`
- `IO_ERROR`
- `ENTITY_NOT_FOUND`
- `NO_ACTIVE_PROJECT`
- `TRACK_NOT_FOUND`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
