<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_export_stems`

> 规范 ID：`MCP-TOOL-EXT-EXPORT-STEMS` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

将活跃工程每条能出信号的轨（源节点轨 + 有内容的总线/分组/Aux 轨）分别弹成 32-bit float WAV 分轨（N+1 次渲染，无抖动不重定响度，保轨间电平），并在 `outDir` 写 `stems-manifest.json`。mute/solo 不参与选取；目标文件已存在 ⇒ 整批拒绝 (`CONFLICT`)；主总线及无通路/无内容轨记入 `skippedTracks[]`；AuxReturn 总线缺省不导（`includeBuses:true` 才导）；`trackIds` 传空数组 ⇒ `INVALID_PARAMETER_RANGE`（省略为全部）；`dryRun` 只测不写。响度口径：每轨 `integratedLufs` 保留 ITU-R BS.1770-4 标准门限积分（400 ms 块/100 ms 跳，绝对门限 -70 LUFS + 相对门限 -10 LU；整段渲染窗口扫描，零能量静音填充块不参与平均）；短音效在绝对门限跨阈时该标准值会跳变，另提供 `scaleInvariantIntegratedLufs`（非标准线性参考：无绝对门限，块入围线为距最响块不超过 60 LU，再过 -10 LU 相对门限，随增益严格平移），对齐目标 LUFS 时用 `targetLufs - scaleInvariantIntegratedLufs` 一遍算增益；`loudnessMeasurement` 在响应、manifest 与 dryRun 预览中披露两套门限/块长/静音填充口径。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `outDir` | `string` | 是 | —（说明未给） | 分轨落盘的目录。不存在时在**写盘时**创建 (`validate` 只读不建, `dryRun` 不创建); 已存在但不是目录 ⇒ `INVALID_PARAMETER_RANGE` 带 `notADirectory`；约束：≤1024 |
| `trackIds` | `array` | 否 | `工程里每一条能出信号的轨`（摘自说明） | 可选: 只导这些轨 (26 字符 ULID 数组, 顺序无关, 重复会被去重)。缺省 = 工程里每一条能出信号的轨（源节点轨 + 有内容且能到主总线的总线/分组/Aux 轨；主总线/空轨/无通路轨不在缺省集合）。点名**不改变**帧数基线 (公共帧数仍来自整工程基线渲染) ⇒ 子集与全集的每条 stem 逐字节相同; 未知身份 ⇒ `TRACK_NOT_FOUND` 带 `unknownTrackIds` |
| `includeBuses` | `boolean` | 否 | `false` | 可选: `true` 时把 AuxReturn 总线也当成一等分轨导出（逐轨隔离渲染、取其在主总线上的实际贡献）；缺省 `false`：AuxReturn 总线不占序号、不出文件，在 `data.skippedTracks[]` 以 `auxReturnBus` 点名 |
| `includeMuted` | `boolean` | 否 | `false` | Whether to export muted tracks (default false: skip with SkipReason::MutedTrack in skippedTracks[]). |
| `sampleRate` | `integer` | 否 | `工程采样率`（摘自说明） | 可选输出采样率 (Hz): 44100 / 48000 / 88200 / 96000 / 192000；缺省 = 工程采样率。分轨与清单的 stemsBasis.sampleRate 同此口径 |
| `overwrite` | `boolean` | 否 | `false` | Whether to overwrite existing stem files and manifest (default false: refuse with CONFLICT) |
| `startTick` | `integer` | 否 | `0` | 可选：分轨区间起点 tick（960 PPQ，左闭右开，与 `yeban_render_master` 的 `startTick` 同一语义与校验）。缺省 = 0；与 `endTick` 同时给时必须 startTick < endTick，否则 `INVALID_PARAMETER_RANGE`。换算为空/起点越过内容末端 ⇒ `RENDER_FAILED`；终点越过内容末端钳位到内容末端并给出 `renderRangeClampedToContentEnd` warning（不静默，响应与 manifest 的 `renderRange.endTick` 报实际生效值、请求值放 `requestedEndTick`，warning 同步披露两者）；但请求区间换算帧数超过单次上限 172800000 帧 ⇒ `RENDER_FAILED` 响亮拒绝、不落盘（detail 含 `requestedFrames`/`maxFrames`），不钳位放行；已解析区间写入 manifest 的 `renderRange` 与响应 |
| `endTick` | `integer` | 否 | `全工程内容末端`（摘自说明） | 可选：分轨区间终点 tick（960 PPQ，左闭右开，与 `yeban_render_master` 的 `endTick` 同一语义与校验）。缺省 = 全工程内容末端；越过内容末端钳位并给 warning；区间内每条分轨帧数一致（共用同一 `renderRange`） |
| `sectionId` | `string` | 否 | —（说明未给） | 可选：按 section 身份（ULID）导出该段落区间（等价 startTick/endTick=section 区间），回执回显 sectionId/sectionName；与 startTick/endTick 混给响亮拒绝 |
| `sectionName` | `string` | 否 | —（说明未给） | 可选：按 section 名精确导出该段落区间（同名多个响亮拒绝并给候选）；回执回显 section 身份 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `INVALID_PARAMETER_RANGE`
- `CONFLICT`
- `TRACK_NOT_FOUND`
- `RENDER_FAILED`
- `IO_ERROR`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
