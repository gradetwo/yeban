<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_export_diagnostics`

> 规范 ID：`MCP-TOOL-EXT-DIAGNOSTICS` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

导出诊断包（包内恒含 missing-audio-assets.json 缺失资产披露与可用日志，响应带 missingAudioAssets/missingAudioAssetCount）；setProjectConfig 工程配置：exportEnd 三档 lastNote/marker/fixedDuration（marker 用 endMarkerName 匹配播放标记/段落名，fixedDuration 用 endDurationSeconds）

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `outDir` | `string` | 否 | `系统临时目录`（摘自说明） | 输出目录; 缺省为系统临时目录 (响应里给出完整路径)；约束：≤1024 |
| `includeProject` | `boolean` | 否 | `false` | 显式 opt-in: 是否把工程文档放进 project/ (默认 false, 隐私决定); 显式 true 但当前没有活跃工程 ⇒ 响亮拒绝且不写包 |
| `overwrite` | `boolean` | 否 | `false` | Whether to overwrite an existing same-named diagnostic bundle (default false: refuse with CONFLICT/exportTargetExists; true replaces it and the receipt discloses `overwritten`) |
| `preflight` | `boolean` | 否 | `false` | REQ-09：非渲染工程预检模式（默认 false）。为 true 时不写 zip 包，直接返回分级结构 `{ok, errors, warnings, info, missingAudioAssets, missingAudioAssetCount}`（检查路由/schema、采样与外置 IR 可达性、参数越界、侧链缺失 key；缺失音频资产逐条给 hash/originalPath/关联 clips） |
| `analyzeAudioPath` | `string` | 否 | —（说明未给） | REQ-10：分析单个音频文件（WAV/FLAC/OGG/AIFF），返回 durationSec/lufs/rmsDb/activeRmsDb/samplePeakDb/truePeakDb/crestDb 与 6 段频谱占比；约束：≤1024 |
| `compareMasterPath` | `string` | 否 | —（说明未给） | REQ-10：母带 A/B 对照目标音频路径（需与 `referenceAudioPath` 同给），输出 6 段频段差、LUFS/峰值差及可选保守 PEQ 建议；约束：≤1024 |
| `referenceAudioPath` | `string` | 否 | —（说明未给） | REQ-10：母带 A/B 对照参考音频路径（与 `compareMasterPath` 同给）；约束：≤1024 |
| `suggestPeq` | `boolean` | 否 | `true` | REQ-10：母带 A/B 对照时是否生成保守 PEQ 建议及模拟预测误差（默认 true） |
| `matchReferenceDir` | `string` | 否 | —（说明未给） | REQ-10：参考分轨目录路径，按轨名匹配参考 WAV 并返回逐轨参考 RMS/activeRmsDb/LUFS 对照表；约束：≤1024 |
| `dryRun` | `boolean` | 否 | `true` | REQ-10 / REQ-12：`matchReferenceDir` / `wetDryTargets` 模式下是否仅返回对照表而不修改工程（默认 true；false 时写入内存工程并标脏） |
| `referenceTrackMap` | `object` | 否 | —（说明未给） | REQ-10：显式分轨映射对象 `{ 工程轨名或 trackId: 参考文件名或路径 }`（如 `{"人声·主唱": "p_vox.wav"}`）；命中该轨时只认指定目标，目标缺失报 unmatched 并披露原因，不回退扫描替换 |
| `referenceNamePattern` | `string` | 否 | —（说明未给） | REQ-10：参考分轨命名模板（如 `p_{key}.wav`，支持 `{key}`/`{name}`/`{trackId}` 占位符）；未命中报 unmatched 并披露原因，不回退扫描替换。无显式指定时扫描精确同名优先，模糊子串命中带 matchMethod=fuzzySubstring 与 warnings，且 dryRun=false 不写入模糊校准；约束：≤256 |
| `trackFilter` | `array` | 否 | —（说明未给） | REQ-10：可选仅参与参考匹配的轨道名称或 trackId 白名单数组 |
| `alignMasterToReference` | `string` | 否 | —（说明未给） | REQ-10：可选整曲参考 WAV 路径；在分轨对照后按该参考 LUFS 调用 REQ-08 多轮母带对齐并返回 trace；约束：≤1024 |
| `wetDryTargets` | `object` | 否 | —（说明未给） | REQ-12：卷积混响目标实测湿/干能量比（dB）映射 `{ deviceId 或 轨名+设备名: targetDb }`；结合 `dryRun` 测算或写回 `conv_wet_trim_db`（钳制 -24..+24）并重渲验证 |
| `setProjectConfig` | `object` | 否 | —（说明未给） | exportEnd marker endMarkerName 工程级配置（REQ-03 / REQ-04 / REQ-11）：写入 `{ exportEnd?, sfzDefaultAmpVeltrack?, masterInputTrimDb?, masterAutoHeadroomPeakDb? }`（传 null 清除对应项）。`exportEnd` 支持三档 `endMode`: `lastNote` / `marker` / `fixedDuration`，配套字段 `endMarkerName`（marker 档：匹配播放标记 label/id 或曲式段落名/id，段落取末端 endTick；设置时校验名称存在，查 marker 可用 yeban_query_project 的 `fields:["markers"]`）、`endDurationSeconds`（fixedDuration 必填；与 render 的 `durationSeconds` 同口径，按工程采样率换算须至少 1 帧且不超过单次上限 172800000 帧，不足 1 帧或超限在写入时响亮拒绝且 `stateChanged:false`，不持久化后静默取整）、`endPaddingSeconds`（尾部填充秒数，三档同义：fixedDuration 有效时长 = endDurationSeconds + endPaddingSeconds，lastNote/marker 在终点后叠加；叠加后超过单次上限 172800000 帧在导出时响亮拒绝；有效时长经回执/manifest 的 frames 与 durationSeconds 披露）；与 endMode 不相关的字段（fixedDuration/lastNote 带 endMarkerName、lastNote/marker 带 endDurationSeconds）写入时响亮拒绝且 stateChanged:false，不会静默忽略。`masterAutoHeadroomPeakDb` 合法域与 render 参数 `autoHeadroomPeakDb` 一致为 -24..=12 dBFS。非法值返回结构化 InvalidParameterRange 错误且不改工程 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `IO_ERROR`
- `INVALID_PARAMETER_RANGE`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
