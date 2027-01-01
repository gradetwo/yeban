<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `synthesize_singing`

> 规范 ID：`MCP-TOOL-EXT-SVS-SUBMIT` · 作用域：`app:admin` · 副作用：`external` · 分发类别：长任务类 · 幂等：是 · dryRun：支持

把乐谱提交到伶人 SVS 服务（只提交、不含推理）：`parts` 每项 `{label, score, voice_id, model?, variant?, takes?, seeds?, options?}`；`score = {bpm, language?, notes: [{lyric, midi, start_s, dur_s, tie?, phoneme?}]}`，`lyric` 为 `''` 或 `'<SP>'` 表示休止；`takes` 缺省 1（1..=8）。返回 `{jobId, status, partsTotal, takesTotal, serviceUrl}`；提交失败直接报 `IO_ERROR`。服务地址：`service_url` > `YEBAN_SVS_URL` > `http://127.0.0.1:8000`；API key 只从 `YEBAN_SVS_API_KEY` 读；只支持 http；`dryRun` 只校验不提交。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `parts` | `array` | 是 | `1`（摘自说明） | 乐谱 part 数组 (至少 1 项), 每项 `{label, score, voice_id, model?, variant?, takes?, seeds?, options?}`; `score = {bpm, language?, notes: [{lyric, midi, start_s, dur_s, tie?, phoneme?}]}`; `lyric` 为 `''` 或 `'<SP>'` = 休止; `takes` 缺省 1 (1..=8); 未知 `model` 由服务端响亮拒绝 |
| `service_url` | `string` | 否 | `http://127.0.0.1:8000`（摘自说明） | SVS 服务地址（只支持 http）；缺省读 `YEBAN_SVS_URL` 环境变量，再缺省 `http://127.0.0.1:8000` |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`
- `IO_ERROR`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`external`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
