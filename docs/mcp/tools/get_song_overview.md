<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `get_song_overview`

> 规范 ID：`MCP-TOOL-EXT-SONG-OVERVIEW` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

只读返回整曲总览列式 JSON（或 `format:"html"` 单文件报告）与异常诊断摘要，字段见 outputSchema。数值全精度、不做十进制量化（与 query/render 同口径）：`song_meta.base_bpm` 与工程 `bpm` 逐位相等，`bar_series` 等派生指标原样透传分析值。`resolution` 缺省 `"bar"`（可选 `"beat"`），同会话同参数走缓存；`scoreOnly` 缺省 `true`（仅分析谱面、不要求 provider），传 `scoreOnly:false` 跑完整真实音频渲染与分析（未注入 provider ⇒ `CONFLICT` + `providerUnavailable`）。有未合并提案时 JSON 顶层附 `pendingProposals {count, proposalIds(有界), persisted, note}`、HTML 顶部带同口径提示（无提案时缺席；数值恒为主分支，未含提案）。谱面投影超过 65,536 个音符事件时仍返回显式 partial overview（`data.partial=true`、`data.projection` 报真实 `projectedNotes`/`cap`/`causes`/`hint`；未启用循环时原因点名 `placementTiling`，不误报循环展开；音频分析跳过并标 `audioUnavailable:true`）。工具名不带 `yeban_` 前缀。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `resolution` | `string` | 否 | `"bar"` | 时间分辨率："bar"（缺省，一小节一行）或 "beat"（一拍一行）；其它值 ⇒ `INVALID_PARAMETER_RANGE` |
| `profile` | `string` | 否 | `"default"` | 曲风预设档: 缺省 `default` (均衡流行摇滚); `orchestral` (管弦/原声叙事: 音区与和声权重调高); `electronic` (电子/律动: 响度与密度权重调高)。方差自适应: 某特征全曲标准差 σ ≤ 0.05 时该权重衰减 50% 并按比例重分配。其它值 ⇒ `INVALID_PARAMETER_RANGE` (`reason:"unknownProfile"`, `accepted:["default","orchestral","electronic"]`) |
| `expected_levels` | `object` | 否 | `{}` | 段落期望张力等级表: 对象, 键 = 段落名 (如 `Chorus`), 值 = 期望张力等级 1–5 的整数 (例 `{"Chorus": 5}`)。实际张力偏离期望带过远的小节进 `envelope_deviation` 异常。空对象 `{}` 合法 = 无标注。非对象 ⇒ 协议层拒绝; 对象内非整数值/越界等级 ⇒ `INVALID_PARAMETER_RANGE` (`reason:"invalidExpectedLevels"`)。等级只活在本次分析请求里, 不写工程 |
| `include_png_path` | `boolean` | 否 | `false` | 是否返回 PNG 路径（缺省 false）。Phase 1 只接受参数、不产 PNG：给 true 时响应带 `pngPath: null` + 一句 Phase 2 说明（设计稿 §8.1） |
| `format` | `string` | 否 | `"json"` | 响应形态: `"json"` (缺省) 或 `"html"` (单文件自包含 HTML 报告字符串, 与 JSON 同一份数); 其它值 ⇒ `INVALID_PARAMETER_RANGE` (`reason:"unknownFormat"`); 与 `include_png_path:true` 同给 ⇒ 同码 (`reason:"includePngPathRequiresJson"`) |
| `scoreOnly` | `boolean` | 否 | `true` | 只算谱面总览 (缺省 true, 与 app CLI 的 `--overview-score-only` 同一模式): true 时跳过整曲渲染与音频面分析, 只由谱面算出同构总览 —— 不要求宿主注入 provider；传 `scoreOnly:false` 执行完整真实音频渲染与分析。响应带 `scoreOnly:true` 与 `audioUnavailable:true`，并**省略**音频派生字段 `bar_series[].lufs_short` / `lufs_momentary_max` / `bands_tilted_db` 与 `structural_summary.dynamic_range_lu` (⛔ 哨兵值不冒充测量值；谱面派生字段照常完整)。谱面投影 >65,536 音符事件时（含 `scoreOnly:false`）返回 `partial:true` + `partialReason:"noteProjectionCap"` + `projection{projectedNotes,materializedNotes,cap,truncated,causes,hint,...}`，音频分析跳过；无循环启用时 `causes` 只含 `placementTiling`（不归咎循环）。HTML 模式顶部带「本次没有做音频分析」声明。`cacheHit` 恒 `false` (对外契约；内部复用缓存)。`profile`/`expected_levels` 本模式下不参与计算 (仍被校验, 非法值照样响亮拒绝); 给了非缺省 `profile` 或非空 `expected_levels` 时响应 `warnings[]` 点名 `scoreOnlyParamsIgnored` + `ignoredParams` 并提示传 `scoreOnly:false` (HTML 顶部同款声明), ⛔ 不静默吞参 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `INVALID_PARAMETER_RANGE`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
