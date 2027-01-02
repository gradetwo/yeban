<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_export_musicxml`

> 规范 ID：`MCP-TOOL-EXT-EXPORT-MUSICXML` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

把活跃工程经 yeban-midi 的共享映射导出成 MusicXML 文本（缺省 `format:"musicxml"`），或经 `format:"cueSheetText"|"cueSheetCsv"` 导出舞台 cue 表（sections + placements：cue 号/名/备注/standby、clip 名、start、fade、trackGainDb（音轨电平 track.volume_db，非 cue/clip 增益；旧列名 gainDb 已改名，见回执 gainSource/gainColumnRenamedFrom）；`.txt`/`.csv` 后缀）。不给 `path` 时以 UTF-8 文本内联回传（readOnly，不落盘，调用方自行写盘）；给 `path` 时复用**同一份**文本原子落盘并回执 `path`/`bytes`/`sha256`，同时 `content` 仍内联回传（落盘不省正文：`inline:false` + `landed:true`，正文出现两份，选 `path` 只是多写一份盘上副本）；MusicXML 的 `.musicxml` 后缀**大小写不敏感**（`.MUSICXML` 同样接受，`.mxl`/`.xml`/无后缀响亮拒绝并点名实际后缀），cue sheet 只接受对应 `.txt`/`.csv`。`data.unsupported`（去重键名列表）与 `data.unsupportedCounts`（键 ⇒ 次数）只会出现登记过的 36 键，分两段：映射层跳过 28 键 —— `tempo-map-at-zero-ignored`（速度图 tick 0 项让位给工程 bpm）、`time-signature-map-at-zero-ignored`（拍号图 tick 0 项让位给工程拍号）、`track-missing`（display id 指向不存在的轨）、`master-track-clips-not-exported`（主总线轨带片段）、`audio-track-not-exported`（整条音频轨）、`inaudible-track-skipped`（静音或被独奏排除的 MIDI 轨）、`muted-placement-skipped`（静音或被独奏排除的摆放）、`missing-clip-pool-entry`（摆放指向不存在的 clip）、`loop-not-unrolled`（循环摆放不展开）、`audio-clip-not-exported`（轨内音频片段）、`note-probability-not-exported`、`note-ratchet-not-exported`、`note-micro-timing-not-exported`、`note-slide-not-exported`、`note-pitch-bend-not-exported`、`note-detune-not-exported`、`note-lyrics-not-exported`（七项表现力字段只计数不写谱）、`automation-lanes-not-exported`（启用的自动化泳道）、`track-delay-not-exported`（非零轨道延迟）、`routing-edges-not-exported`（路由边含发送不写谱）、`aux-track-not-exported`（辅助返回轨整轨跳过）、`insert-devices-not-exported`（设备插入链不写谱）、`section-markers-not-exported`（曲式段落标记不写谱）、`scene-markers-not-exported`（场景标记不写谱）、`placement-offset-not-exported`（摆放 offsetSamples 非零）、`placement-cues-not-exported`（摆放舞台 cue 不写谱；同时用 `cuesOmitted` 报丢失条数）、`note-trimmed-to-placement`（超出摆放时长的音符被裁剪或丢弃）、`empty-track-omitted`（无音符而被省略的轨道）；写出层降级 8 键 —— `zero-duration-note`（零时值剔除）、`pitch-out-of-range`（越界音高剔除）、`voice-or-staff-normalized`（声部/谱表归一为 1）、`overlapping-note`（同键重叠）、`duplicate-part-id`（部件 id 撞名）、`time-signature-at-zero-ignored`、`time-signature-record-invalid`（拍号事件落点/记录非法）、`zero-velocity-clamped`（velocity=0 的力度会被钳位为 1）。完整键表是 `domain/export_musicxml.rs` 的 `UNSUPPORTED_KEYS`（判据同源核对，新增计数键未登记即红）。`side_effect` 登记为 `disk` 是**条件性**的：只有给 `path` 时才真的写盘，不给 `path` 全程只读、零副作用。响应字段见 `domain/export_musicxml.rs` 的 `data()`。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `format` | `string` | 否 | `"musicxml"`（摘自说明） | 导出格式: 缺省 "musicxml"; "cueSheetText" / "cueSheetCsv" 导出舞台 cue 表文本 (含 sections 与 placements 的 cue 号/名/备注/standby、clip 名、startTick、fade、trackGainDb（音轨电平）)。未知值 ⇒ INVALID_PARAMETER_RANGE (unsupportedExportFormat) |
| `path` | `string` | 否 | `拒绝覆盖`（摘自说明） | 可选落盘目标（MusicXML 只接受 .musicxml 后缀；cueSheetText 只接受 .txt，cueSheetCsv 只接受 .csv；大小写不敏感；不匹配响亮拒绝并点名实际后缀；目标已存在默认拒绝覆盖）；不给则维持 UTF-8 文本内联回传不落盘；给定则复用共享文本原子写盘（护栏同 render/stems：拒绝覆盖工程/锁文件，失败不留半文件），且 `content` 仍内联回传；约束：≤1024 |
| `overwrite` | `boolean` | 否 | `false` | Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists) |
| `startTick` | `integer` | 否 | `0` | 可选区间起点 tick（960 PPQ，左闭右开）：只导出 [startTick, endTick) 内容并平移到 tick 0；与 sectionId/sectionName 混给响亮拒绝 |
| `endTick` | `integer` | 否 | `到内容末端`（摘自说明） | 可选区间终点 tick（右开，须大于 startTick）；缺省到内容末端 |
| `sectionId` | `string` | 否 | —（说明未给） | 可选：按 section 身份（ULID）导出该段落区间，回执 range 回显 sectionId/sectionName；与 startTick/endTick 混给响亮拒绝 |
| `sectionName` | `string` | 否 | —（说明未给） | 可选：按 section 名精确导出该段落区间（同名多个响亮拒绝并给候选，改用 sectionId）；回执 range 回显 section 身份 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `INVALID_PARAMETER_RANGE`
- `CONFLICT`
- `IO_ERROR`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
