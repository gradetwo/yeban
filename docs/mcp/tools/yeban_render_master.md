<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_render_master`

> 规范 ID：`MCP-TOOL-008` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

离线导出 WAV 并返回哈希与路径 (多线程，逐字节相同)。响应带 `data.clippedSamples`/`data.truePeakDbtp`/`data.headroomDb` 实测读数。削波时 `data.warnings[]` 恰好一条 `code:"exportClipping"` (带 `suggestedTrimDb` 与最响的源); 可闻轨上音频片段引用的资产在工程索引里有、会话 CAS 池里没有字节时，另由一条 `code:"missingAudioAssets"` 逐片段点名 (`hash` / `track` / `clip` / `placement` / `originalPath`, ⛔ 不自动修且渲染前以 IO_ERROR/missingAudioAssetsBlocked 拒绝写出部分母带); 可闻却 `peak == 0.0` 的源由一条 `code:"silentSources"` 点名; 被渲染跳过的侧链边由一条 `code:"sidechainEdgeSkipped"` 逐条点名 (`edges[]` 含 `edge`/`source`/`dest`/`reason`, ⛔ 只报告不改渲染); 鼓机键位没写全的设备由一条 `code:"incompleteDrumNoteMap"` 点名; 都不出现时 `warnings` 为空数组。⛔ 读数与预警不自动改增益; 默认 `normalize:false` / `targetLufs:null` / `masteringClipper:null`, 唯一会改增益的是显式 `targetLufs`。逐源峰值见 `data.sources[]`；`data.peak` 为归一化前/后浮点峰值（非文件峰值）。可选 `frames`/`durationSeconds` 指定总长度, `startTick`/`endTick` 圈定部分渲染区间, `contributions:true` 附逐轨贡献读数。`outputs:[{path,startTick?,endTick?}]` 批量多集导出（最多 64 项）：按序逐项排队渲染并逐项给 `{index,path,bytes,durationMs,success,reason?}` 结果，子项路径非法整批预检拒绝零落盘，其余一项失败不吞其余项、整体如实失败；空/超限/重复 path/越界区间响亮拒绝；已存在目标默认拒绝覆盖并逐项披露。`data.automation.tracks` 缺省按 `automationDetail:"summary"` 仅保留未成功应用的 lanes 并折叠已应用逐轨详情（`detailHint` 写明如何以 `automationDetail:"full"` 取全量）。`sampleRate` 缺省 = 工程采样率

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `format` | `string` | 是 | —（说明未给） | **必填**：输出容器/编码，合法值 `wav` / `rf64` / `bw64` / `mp3` / `ogg` / `flac`（`flac` 为 24-bit 无损）；建议 `wav`（PCM 24-bit，兼容性最好）。**没有缺省值**，必须显式给出；缺参错误会给出可直接照抄的合法值 |
| `sampleRate` | `integer` | 否 | `工程采样率`（摘自说明） | 输出采样率 (Hz); 缺省 = 工程采样率 (`audio_config.sample_rate`), 原样导出不必给、也不重采样; 显式给出且与工程不一致时引擎以该率直接渲染、素材在解码时按目标率重采样 (导入档 rubato sinc, ARCH-DSP-002), 不是对已渲染结果再重采样; 非法值 (非正/非有限/超范围) 仍显式拒绝 |
| `normalize` | `boolean` | 否 | `false` | 是否做峰值归一化 (目标满量程)。母带全静音 (峰值 0) 时归一化无法施加, 渲染仍成功但 `data.warnings[]` 报 `code:"normalizeSilentMaster"` 且 `data.normalize.applied=false`, 不静默假成功 |
| `targetLufs` | `number` | 否 | —（说明未给） | 响度目标 (LUFS, ITU-R BS.1770-4 门限积分; 闭区间 [−70, 0])。给了就**施加增益**去够它: 与 CLI `--loudness-target` 同一份伺服 (增益 = 目标 − 实测, 真峰值上限 −1.0 dBTP), 施加后按 ±0.5 LU 容差复测判定; 结果在 `data.loudness`。已达标时增益恒为 0、产物逐字节不变。施加后仍未达标 ⇒ `RENDER_FAILED`。不给则只报实测读数。先降 crest 再补增益见 `masteringClipper` |
| `targetRmsDb` | `number` | 否 | —（说明未给） | RMS 目标 (dBFS, 闭区间 [−60, 0])。给了就**施加增益**使交付信号 RMS 够它: 口径 = 交付声道布局全样本 RMS (channels=1 时为下混后单声道), 样本峰值上限 −1.0 dBFS 截断, 施加后按 ±0.5 dB 容差复测判定, 结果在 `data.rms`; 截断/静音未达标 ⇒ `RENDER_FAILED`。与 `targetLufs` **互斥** (同给 ⇒ `INVALID_PARAMETER_RANGE`); 与 `normalize` 同给时 normalize 被覆盖并报 warning。不给则只在 `data.rms` 报实测 RMS |
| `channels` | `integer` | 否 | `2` | 交付声道数: `2` = 立体声 (缺省, 与旧行为逐字节一致); `1` = `(L+R)/2` 下混单声道导出 (帧数不变, 容器 fmt 声道数=1)。其它值 ⇒ `INVALID_PARAMETER_RANGE` 并给出 accepted [1, 2] |
| `masteringClipper` | `object` | 否 | `6`（摘自说明） | 软削波段: 只与 `targetLufs` 同给时生效 (单独给 ⇒ `INVALID_PARAMETER_RANGE`)。流程 = clipper 先降 crest → 增益伺服补剩余增益 → 真峰值上限 −1.0 dBTP 兜底。子键全可选: `driveDb` [0, 24] 缺省 6 / `ceilingDb` [−6, 0] 缺省 −1 / `kneeDb` [0, 6] 缺省 3 / `mix` [0, 1] 缺省 1 (mix<1 时干声绕过削波器, `targetLufs` 可能到不了 —— 可达上限见 `data.loudness.reachableIntegratedLufs`) / `oversample` 1\|2\|4\|8 缺省 4 / `curve` 0\|1\|2 缺省 0 (0=指数软膝, 1=全幅tanh, 2=膝点tanh)。未知子键/非数字/越界 ⇒ `INVALID_PARAMETER_RANGE` 并点名子键 |
| `masteringLimiter` | `object` | 否 | `−1.0`（摘自说明） | 前瞻真峰值砖墙限幅器: 可与 `targetLufs`/`targetRmsDb` 闭环响度伺服联动（先拉响度再限峰并迭代收口到目标响度），也可单独启用。子键全可选: `ceilingDb` [−12, 0] 缺省 −1.0 / `thresholdDb` [−24, 0] 缺省同 ceilingDb / `releaseMs` [5, 2000] 缺省 60 / `lookahead` [1, 192] 缺省 48 / `truePeak` bool 缺省 true。另外 `autoLimiter: true` 在设了 `targetLufs`/`targetRmsDb` 时也会自动挂接砖墙限幅器参与伺服闭环 |
| `path` | `string` | 否 | `<工程文件 stem>.master.<format>`（摘自说明） | 输出路径; 缺省为 <工程文件 stem>.master.<format> (与工程同目录)；约束：≤1024 |
| `frames` | `integer` | 否 | `按工程末端推导`（摘自说明） | 显式总帧数 (整数, 1..=172800000)。缺省 = 按工程末端推导。用途: 与 CLI `--export-wav --wav-frames` 的帧数逐帧对齐。与 `durationSeconds` 二选一: 同给必须指向同一个帧数, 否则 `INVALID_PARAMETER_RANGE`。大于工程末端 ⇒ 末尾补静音; 小于 ⇒ 裁掉末端。补出的静音尾 > 5 秒且 > 内容时长 25% 时 `data.warnings[]` 报一条 `code:"silentTailPadding"` (含 `contentEndsAtSeconds`/`silentTailSeconds`, 导出长度不改) |
| `durationSeconds` | `number` | 否 | —（说明未给） | 显式总时长 (秒, 有限且 > 0)。帧数 = round(秒 × sampleRate) (请求的采样率, ⛔ 不是工程采样率)。与 `frames` 二选一 (同给必须一致); 换算后 0 帧或超过 172800000 帧 ⇒ 显式拒绝。远超工程内容终点 (静音尾 > 5 秒且 > 内容时长 25%) 时末尾补静音且 `data.warnings[]` 报 `code:"silentTailPadding"` (含 `contentEndsAtSeconds`/`silentTailSeconds`, 导出长度不改) |
| `startTick` | `integer` | 否 | `0` | 部分渲染区间起点 (tick, ≥ 0, 左闭)。与 `endTick` 一起圈定区间: 真区间渲染 (只按区间编译、音源 seek 到起点起渲, ⛔ 不是先渲全程再切)。跨起点的音符由引擎音源预滚追补; 起点前已结束内容的尾音不带入。缺省 = 工程起点; 只给一端时另一端取工程首/尾。统计与 `targetLufs` 只算区间。负数/小数/`startTick >= endTick`/与 `contributions` 同给 ⇒ `INVALID_PARAMETER_RANGE`; 换算成帧后为空或起点已越过内容末端 ⇒ `RENDER_FAILED`; 终点越过内容末端则钳位到内容边界渲染, `data.warnings[]` 报 `code:"renderRangeClampedToContentEnd"` (含原区间/钳位后区间/`clampedFrames`), `data.renderRange` 的 `endTick` 报钳位后实际生效值并另带 `requestedEndTick`/`effectiveEndTick`/`requestedEndFrame`/`clampedFrames`，warning 同步披露请求与实际 endTick; 但请求区间换算帧数超过单次上限 172800000 帧 (1 小时 @48kHz) ⇒ `RENDER_FAILED` 响亮拒绝、不落盘 (detail 含 `requestedFrames`/`maxFrames`, `stateChanged:false`), 不钳位放行, 钳位只适用于上限内区间 |
| `endTick` | `integer` | 否 | `本次全程渲染的末端`（摘自说明） | 部分渲染区间终点 (tick, ≥ 0, 右开)。语义与校验见 `startTick`; 缺省 = 本次全程渲染的末端 |
| `sectionId` | `string` | 否 | —（说明未给） | 可选：按 section 身份（ULID）渲染该段落区间（等价 startTick/endTick=section 区间），回执回显 sectionId/sectionName；与 startTick/endTick 混给响亮拒绝 |
| `sectionName` | `string` | 否 | —（说明未给） | 可选：按 section 名精确渲染该段落区间（同名多个响亮拒绝并给候选）；回执回显 section 身份 |
| `tailSeconds` | `number` | 否 | `0.0` | 额外尾音延展时长 (秒, 0..=30)。加在主渲染时长之后；省略或 0 不追加任何隐式尾巴（默认严格按请求/内容时长输出），显式 N 恰追加 N 秒，回执用 effectiveTailSeconds / effectiveTailSource 披露实际超出内容末端的尾长与来源。单次渲染帧上限按主渲染帧数加尾巴帧数的输出总帧数计（上限 172800000 帧），总帧数超限响亮拒绝并在错误里给出 frames/baseFrames/tailFrames/maxFrames。非零值与 startTick/endTick 部分渲染区间同给 ⇒ InvalidParameterRange（不能静默越过 endTick；要留尾请把 endTick 后移） |
| `preRollSeconds` | `number` | 否 | `2.0` | 区间渲染内部预滚时长 (秒, 0..=10)。仅 `startTick > 0` 时在区间起点前内部预热有状态效果器（缺省 2.0 s；传 0 关闭）[P0-3]。预滚样本不写入输出、不增加输出帧数或时长，输出首帧即区间起点，不是前置静音；响应 `data.preRoll` 披露 mode=internalWarmUpDiscarded、effectiveSeconds、实际 appliedFrames（钳到起点帧）与 outputFramesAdded=0，全程渲染显式给该参数时 appliedFrames=0 并同样披露 |
| `contributions` | `boolean` | 否 | `false` | 逐轨贡献读数: 缺省 false = 不额外渲染 (`data.contributions` 不出现, 写盘字节不变)。true = 对每条非 master 轨各渲染一次"只静音该轨", 在 `data.contributions[]` 报 `{trackId, name, alreadyMuted, deltaRmsDbfs, deltaPeakDbfs}` (两次未归一化母带逐样本差的 RMS/峰值; 无差异或渲染前已静音 ⇒ null)。成本 = 1 + 未静音轨数次额外渲染。与 `startTick`/`endTick` 同给 ⇒ `INVALID_PARAMETER_RANGE` |
| `automationDetail` | `string` | 否 | `"summary"` | `data.automation.tracks` 的返回粒度：缺省 `summary` = 折叠已成功应用的逐轨逐 lane 详情，只保留未成功应用的 lanes（`evaluable && !applied`）与顶层计数；响应内 `data.automation.tracksOmitted` / `tracksOmittedLanes` / `detailHint` 会响亮标明被省略的数量及如何取回。`full` = 返回全量逐轨逐 lane 详情（旧行为）。两者均不改变音频、peak、loudness 等实测结果 |
| `threads` | `integer` | 否 | `多线程默认路径`（摘自说明） | 审评 2026-10-31（P1-1）: 显式渲染线程数（正整数，范围 1..=64）。缺省 = 多线程默认路径（可用并行度；Nightfall v1）；输出与单线程逐字节相同（固定顺序汇聚，与线程数无关）。超过上限 64 时钳位到 64 并产出 `warnings[]` 的 `threadsClamped`（含 requestedThreads / effectiveThreads / maxThreads），绝不原样透传/回显不可达线程数；`data.request.threads` 回显实际生效值，`data.request.threadsRequested` 回显原始请求值（未给为 null）。0 / 负数 / 非整数 ⇒ INVALID_PARAMETER_RANGE |
| `maxSampleFiles` | `integer` | 否 | `1024` | 每条采样器轨最多读多少个**不同**样本文件 (去重后); 缺省 1024, `0` = 不限。与 `yeban_load_sfz` 的同名上限同一份解析实现与缺省值。逐轨记账 (已解码 PCM 跨轨共享)。截断如实进 `data.sources[].sampler` 的记账字段, 预算在 `data.request.sampleLimits` 回显 |
| `maxSampleFrames` | `integer` | 否 | `134217728` | 每条采样器轨最多读入多少帧 (合计, 按解码后规模算); 缺省 134217728, `0` = 不限。缺省取 2^27: 过单文件字节门的文件必过本门, 本门只约束同轨多文件合计。采样器轨没有正弦回退: 被本门截断的音区就是数字静音, 截断如实记账在 `data.sources[].sampler`。逐轨记账; 已解码 PCM 由一次渲染内的共享池复用 |
| `adm` | `object` | 否 | —（说明未给） | **仅 BW64**：ADM 元数据块对象，子键全可选 `axml` / `bxml` / `sxml` / `chna`，值为原样负载的非空字符串。给出任一块时 `format` 必须是 `bw64`（否则 `INVALID_PARAMETER_RANGE`）。四个块都缺省 ⇒ 不写任何 ADM chunk，`data.admChunks` 为空且 `data.admNote` 明说未写；给了就按 BS.2088 顺序 axml → bxml → sxml → chna 写在 bext/data 之前，`data.admChunks` 逐一列出 |
| `targetTruePeakDb` | `number` | 否 | `-1.0` | 多轮母带目标真峰值上限（dBTP，−12.0..=0.0，缺省 −1.0）。与 `targetLufs` 同给时启用母带前级多轮自动对齐，并在 `data.masterAlignment` 返回每轮 `{pass, lufs, peak, truePeakDbtp, deltaDb, preGainDb}` 与 `converged`/`reason`/`advice` |
| `toleranceLu` | `number` | 否 | `0.5` | 多轮母带目标响度容差（LU，0.01..=2.0，缺省 0.5，与单轮判定同口径）。与 `targetLufs` 同给时启用母带前级多轮自动对齐 |
| `maxPasses` | `integer` | 否 | `3` | 多轮母带响度自动对齐最大迭代轮数（1..=8，多轮模式缺省 3）。与 `targetLufs` 同给时启用母带前级多轮自动对齐；达到上限或限幅/真峰值饱和仍未收敛时响亮返回 `RENDER_FAILED`（`outputWritten = false`，不落盘），`error.data.masterAlignment.converged = false` 并带明确 `reason`/`advice` |
| `autoHeadroomPeakDb` | `number` | 否 | —（说明未给） | REQ-11：母带前级自动余量目标峰值（dBFS，−24.0..=12.0）。给定时先探测 pre-master 峰值并自动写入前级增益再走母带链；回执 `data.headroomCalibration` 报告实际采用的增益 |
| `disableCorrections` | `boolean` | 否 | `false` | REQ-14：是否旁通全部标注为补偿/校声角色的设备（默认 false）。为 true 时渲染与手工删除这些补偿设备逐采样一致，用于 A/B 对照 |
| `autoLimiter` | `boolean` | 否 | `false` | Optional hot-mix limiter matching GUI default policy (default false: explicit-only). When true without targetLufs/targetRmsDb, peaks above -0.1 dBTP are limited before encoding; when true with targetLufs/targetRmsDb (and masteringLimiter unset), engages a lookahead true-peak brickwall limiter in the loudness servo loop; receipts report limiterPolicy. |
| `outputs` | `array` | 否 | —（说明未给） | 批量多集导出（仅同步 `yeban_render_master`；异步 start 给 outputs 响亮拒 `renderOutputsAsyncUnsupported`）。每项 `{path, startTick?, endTick?}` 字段名/校验与顶层单输出参数一致，按数组顺序逐项排队渲染并逐项返回 `{index, path, startTick, endTick, success, rendered, fileWritten, bytes, durationMs, sha256, ...}`；子项路径非法（扩展名与 format 不符、占位符、.yeban/锁文件、沙箱外等）整批预检拒绝、零渲染零落盘并标注 `index`；其余一项失败不吞其余项结果（失败项带 `reason`/`message`/`error`，其余项仍落盘并在 `data.outputs[]` 列出），任一失败整体返回 error（`data.ok=false`, `data.partial`, `data.batchSummary` 如实计数，⛔ 不假成功）。空数组 `renderOutputsEmpty`、超过上限 `renderOutputsLimitExceeded`（maxOutputs=64）、重复 path `renderOutputsDuplicatePath`、越界/反向区间 `renderOutputsInvalidRange`、与顶层 path/startTick/endTick 混给 `renderOutputsWithScalarSelector`、与 contributions 或非零 tailSeconds+区间混给均响亮拒绝；目标文件已存在且 overwrite=false 按单输出口径 `CONFLICT/exportTargetExists` 逐项拒绝覆盖并披露，⛔ 静默覆盖。不传 outputs 时旧单输出调用与响应逐位兼容 |
| `overwrite` | `boolean` | 否 | `false` | Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `RENDER_FAILED`
- `BUSY`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
