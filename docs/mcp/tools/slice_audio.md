<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `slice_audio`

> 规范 ID：`MCP-TOOL-EXT-SLICE-AUDIO` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

把一段 WAV 按 onset（或显式 cuts 切点）切成采样器切片 WAV + SFZ（2019866）：与 CLI --slice-audio 同一实现（yeban-sample-edit），变形 transform 词表 none|tape:<0.25..=4>|shift:<-1200..=1200>|stretch:<0.25..=4>，根音 baseKey 缺省 60 逐片 +1；坏输入响亮报错、不留部分产物。工具名不带 yeban_ 前缀。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `path` | `string` | 是 | —（说明未给） | 源 WAV 磁盘路径（256 MiB 门，超限拒绝不截断）；约束：≤1024 |
| `outDir` | `string` | 是 | —（说明未给） | 切片输出目录（会创建，含父目录）；切片 WAV 与同名 .sfz 落在此处；约束：≤1024 |
| `transform` | `string` | 否 | `"none"` | 变形规格（缺省 none）：none \| tape:<0.25..=4> 变速变调 \| shift:<-1200..=1200> 移调音分 \| stretch:<0.25..=4> 拉伸；与 CLI --slice-transform 同词表，非法规格响亮拒绝；约束：≤64 |
| `baseKey` | `integer` | 否 | `60` | 第 0 片根音（MIDI 0..=127，缺省 60 = C4，逐片 +1；根音+片数超 127 响亮拒绝） |
| `cuts` | `array` | 否 | —（说明未给） | 显式切点（秒，数组）：给定时覆盖 onset 检测；须有限、> 0、< 总时长且严格递增（换算到采样帧不得重合）；乱序/重复/退化切点响亮拒绝（不静默排序或去重）；不可与 mode/thresholdDb/minGapMs/minSilenceMs 同时给；上限 1024 项（超限 parameterTooManyItems 整批拒绝） |
| `minGapMs` | `number` | 否 | `80.0` | onset 检测最小切点间隔（毫秒，缺省 80；仅 onsets 模式，与 cuts 或非 onsets 模式同给会响亮拒绝） |
| `thresholdDb` | `number` | 否 | `-50.0` | onset 检测绝对底线（dBFS，缺省 -50；与 cuts 同给会响亮拒绝） |
| `mode` | `string` | 否 | `"onsets"` | onsets \| stripSilence \| trimSilence (default onsets)；约束：≤32 |
| `minSilenceMs` | `number` | 否 | `120.0` | Min silence ms for strip/trim (default 120; 仅 stripSilence/trimSilence 生效，与 cuts 同给会响亮拒绝) |
| `overwrite` | `boolean` | 否 | `false` | Whether to overwrite existing slice WAV/SFZ files (default false: refuse with CONFLICT/exportTargetExists) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `FILE_NOT_FOUND`
- `IO_ERROR`
- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
