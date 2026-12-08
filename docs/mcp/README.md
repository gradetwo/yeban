<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# MCP 逐工具说明（docs/mcp/）

本目录把 `crates/yeban-mcp/src/tools.rs` 注册表里的每个工具拆成一页：参数名 /
类型 / 是否必填 / 默认值 / 说明文案、错误码与许可（作用域 + 副作用）。
页面由 `scripts/docs/mcp_tool_docs.py` **直接从注册表源码生成**（不是手抄，也不是
`tools/list` 的压缩说明）—— `tools/list` 会按上下文预算把说明压到 ≤125 字符
（`compact_tool_description`），文档要的是完整文案。契约的权威定义仍是
[`schemas/mcp-tools.schema.json`](../../schemas/mcp-tools.schema.json)，
注册表仍是 [`crates/yeban-mcp/src/tools.rs`](../../crates/yeban-mcp/src/tools.rs)。

工具在哪种形态可用、被哪个 feature 门控，见
[`docs/tool-availability.md`](../tool-availability.md)。

## 注册表里的 54 个名字 = 50 个 `yeban_*` + 其余非前缀名

`TOOL_COUNT` 以 `tools.rs` 的三个 `*_TOOL_COUNT` 常量现读为准（⛔ 别信手抄数字）。
伶人 SVS 与整曲总览 / 快照对比用规格名（`synthesize_singing`、`svs_job`、
`get_song_overview`、`compare_song_snapshots`），单列在第二张表。

## `yeban_*` 工具

| # | 工具 | 规范 ID | 作用域 | 副作用 | 一句话 |
| ---: | :--- | :--- | :--- | :--- | :--- |
| 1 | [`yeban_open_project`](tools/yeban_open_project.md) | `MCP-TOOL-001` | `app:admin` | `project-state` | 校验排他锁并打开指定 `.yeban` 工程 |
| 2 | [`yeban_save_project`](tools/yeban_save_project.md) | `MCP-TOOL-002` | `app:save` | `disk` | 将内存权威状态与 CAS 资产原子刷盘 stdio 活跃工程每进程独立 |
| 3 | [`yeban_close_project`](tools/yeban_close_project.md) | `MCP-TOOL-003` | `app:save` | `project-state` | 释放当前工程与 `.yeban.lock`；saveFirst:true（缺省）时先保存，saveFirst:false 时不保存并丢弃未保存编辑（回执会响亮警告） |
| 4 | [`yeban_query_project`](tools/yeban_query_project.md) | `MCP-TOOL-004` | `app:admin` | `read-only` | 分页拉取工程稀疏视图（clip_pool 默认只给摘要；全量音符需显式字段 clip_pool.full），防止海量音符撑爆 Agent 上下文；顶层 `historyCommits` 是工程级提交数，与 `commitModel`（只描述本次调用）分工不同 stdio 活跃工程每进程独立 |
| 5 | [`yeban_propose_section`](tools/yeban_propose_section.md) | `MCP-TOOL-005` | `app:admin` | `project-state` | 在隔离分支 `ai/proposal-{ulid}` 创建章节配器骨架与声部连接 (材料来源: 工程片段池或乐理生成)。本工具没有裸 `seed`：旋律/和声随机性分别由 `melodySeed`/`harmonySeed` 驱动，同参数+同种子可重现（`yeban_open_project` 的 `seed` 是创建内容对象，不是生成种子） |
| 6 | [`yeban_edit_notes`](tools/yeban_edit_notes.md) | `MCP-TOOL-006` | `app:admin` | `project-state` | **本调用永远写入隔离提案分支，必须 `yeban_merge_proposal` 才落到 main**（缺省只建提案；`autoMerge:true` 时本次内合并）。易错点：效果器参数名拼错（编辑距离 ≤ 2）解析期 `INVALID_PARAMETER_RANGE`（`unknownEffectParam`，带最近邻建议）；更远的未知名字接受但不生效，逐条报 `data.warnings[]`。`insertDevice` 装到无可发声源轨时另报 `deviceOnSilentTrack`。内置音色走 `insertDevice` + `device.kind:"InternalInstrument"；鼓机五个 `*_note` 只写一部分 ⇒ `INVALID_PARAMETER_RANGE`（`incompleteDrumNoteMap`）。 |
| 7 | [`yeban_set_macro`](tools/yeban_set_macro.md) | `MCP-TOOL-007` | `app:admin` | `project-state` | 调节乐器宏旋钮, 触发级联平滑自动化展开 |
| 8 | [`yeban_render_master`](tools/yeban_render_master.md) | `MCP-TOOL-008` | `app:admin` | `disk` | 离线导出 WAV 并返回哈希与路径 (多线程，逐字节相同)。响应带 `data.clippedSamples`/`data.truePeakDbtp`/`data.headroomDb` 实测读数。削波时 `data.warnings[]` 恰好一条 `code:"exportClipping"` (带 `suggestedTrimDb` 与最响的源) |
| 9 | [`yeban_merge_proposal`](tools/yeban_merge_proposal.md) | `MCP-TOOL-009` | `app:admin` | `project-state` | 将审查通过的 AI 提案分支以原子 `Op::Batch` 合并至主分支并广播重绘；**合并只改活跃工程内存态，不等于落盘**——回执的 `persisted` 给出真话，`false` 时必须按 `nextStep` 调用 `yeban_save_project` 再结束会话 |
| 10 | [`yeban_reject_proposal`](tools/yeban_reject_proposal.md) | `MCP-TOOL-010` | `app:admin` | `project-state` | 拒绝并归档指定提案分支, 释放无用内存快照 |
| 11 | [`yeban_undo`](tools/yeban_undo.md) | `MCP-TOOL-EXT-UNDO` | `app:admin` | `project-state` | 撤销最近 N 步领域操作 (默认 1 |
| 12 | [`yeban_redo`](tools/yeban_redo.md) | `MCP-TOOL-EXT-REDO` | `app:admin` | `project-state` | 重做最近 N 步被撤销的领域操作 (默认 1 |
| 13 | [`yeban_edit_automation`](tools/yeban_edit_automation.md) | `MCP-TOOL-EXT-AUTOMATION` | `app:admin` | `project-state` | 读某条自动化泳道的点与值（唯一求值入口）并写入一个点（Op，可逆）。给 `point` 时**本调用直接提交**到当前文档（`OpOrigin::McpEdit`）：⛔ 不创建提案、没有 `proposalId`、不需要 `yeban_merge_proposal`；成功响应 `data.applied` 为 `true`。遮蔽：有自动化值时用自动化值，静态值被遮蔽（不叠加）；无自动化值时退回静态值。工程文件里泳道 `points` 是「点 id → 点对象」的对象映射（⛔ 不是数组）；本工具的读响应把点报成 `lane.points[]` 数组。 |
| 14 | [`yeban_query_engine_state`](tools/yeban_query_engine_state.md) | `MCP-TOOL-EXT-ENGINE-STATE` | `app:admin` | `read-only` | 查询某轨的设备链与引擎/会话读数 (采样率/缓冲/走带位置/是否播放 + 宿主注入的响度读数)。形态 A 的宿主每跳把引擎 `TransportReading` 的 `isPlaying`/`playheadTicks` 注入同一个会话 ⇒ `session` 段是**现行走带**；暂停 = `isPlaying=false` 且**位置保留**（模型/UI 没有独立 `paused` 档，⛔ 不编造）。形态 B（独立 stdio 进程）无宿主引擎: 引擎读数如实回 `null`, `bufferSource`/`pdcSource`/`sceneLaunchesAppliedSource` 等来源标记回 `"unavailable"`, `session` 只反映该进程自己的内存会话（冷启动 `stopped`/`0`） (⛔ 不静默编造读数) |
| 15 | [`yeban_import_audio`](tools/yeban_import_audio.md) | `MCP-TOOL-EXT-IMPORT-AUDIO` | `app:admin` | `project-state` | 把会话资产池里的哈希或磁盘音频文件登记成 clip_pool 音频条目, 并在**同一个 Op::Batch** 里用 Op::SetAsset 声明工程 assets 索引 (许可/原路径/字节数, 由 yeban-decode 的 asset_index 产出) |
| 16 | [`yeban_export_diagnostics`](tools/yeban_export_diagnostics.md) | `MCP-TOOL-EXT-DIAGNOSTICS` | `app:admin` | `disk` | 把调试信息与相关文件采集并导出成 zip 诊断包 (人工触发, 供复现排查) |
| 17 | [`yeban_export_midi`](tools/yeban_export_midi.md) | `MCP-TOOL-EXT-EXPORT-MIDI` | `app:admin` | `disk` | 把活跃工程经 yeban-midi 的共享 SMF 映射导出成字节。不给 `path` 时以 base64 内联回传（readOnly，不落盘，调用方自行解码写盘）；给 `path` 时复用同一份 SMF 字节原子落盘并回执 `path`/`bytes`/`sha256`。`note.syllable`（非空）写成 `FF 05` 歌词元事件，条数是响应里的 `data.lyrics`；`phonemes` 没有 SMF 载体 ⇒ 只在工程真带 phonemes 时进 `data.unsupported`。 |
| 18 | [`yeban_export_musicxml`](tools/yeban_export_musicxml.md) | `MCP-TOOL-EXT-EXPORT-MUSICXML` | `app:admin` | `disk` | 把活跃工程经 yeban-midi 的共享映射导出成 MusicXML 文本。不给 `path` 时以 UTF-8 文本内联回传（readOnly，不落盘，调用方自行写盘）；给 `path` 时复用同一份 XML 文本原子落盘并回执 `path`/`bytes`/`sha256`。静音摆放/音频轨/主总线轨跳过并计数，循环摆放不展开，表现力字段只计数；响应字段见 `domain/export_musicxml.rs` 的 `data()`。 |
| 19 | [`yeban_import_midi`](tools/yeban_import_midi.md) | `MCP-TOOL-EXT-IMPORT-MIDI` | `app:admin` | `project-state` | 从磁盘导入 Standard MIDI File (.mid) 到指定空 MIDI 片段，采纳头元数据并原子提交撤销历史。多轨拆分 (`splitTracks:true`) 自动新建轨并连 master (单位增益)；未采纳元数据原因见 `data.losses.aux_events`，响应字段见 `domain/import_midi.rs` 的 `describe()`。 |
| 20 | [`yeban_import_musicxml`](tools/yeban_import_musicxml.md) | `MCP-TOOL-EXT-IMPORT-MUSICXML` | `app:admin` | `project-state` | 从磁盘导入 MusicXML / .mxl 文件到指定空 MIDI 片段，采纳速度/拍号并原子提交撤销历史。部件不分轨（全部音符合成单轨）；未采纳元数据原因见 `data.losses.aux_events`，响应字段见 `domain/import_musicxml.rs` 的 `describe()`。 |
| 21 | [`yeban_load_sfz`](tools/yeban_load_sfz.md) | `MCP-TOOL-EXT-SFZ-LOAD` | `app:admin` | `session-state` | 装载 SFZ v2 乐器并返回区域数与会话内 instrumentId。`data.silentRegionCount` 为静音区域数（缺样本 + 内建静音）。样本读不到时 status 仍是 success，但 `warnings[]` 点名 `sfzSamplesUnreadable`（采样器轨没有正弦回退，绑轨即整轨静音）。解析器非致命降级逐条进 `warnings[]`；CC 门控普查非 0 时点名 `sfzCcGatedSilence`；样本被预算跳过时 `data.sampleTruncation` 记账。23 个 `fil_type` 全部可装载且全部有 DSP 实现（`unsupportedFilterTypes[]` 恒为空）。 |
| 22 | [`yeban_render_sfz_wav`](tools/yeban_render_sfz_wav.md) | `MCP-TOOL-EXT-SFZ-WAV` | `app:admin` | `disk` | 用已装载的 SFZ 乐器把活跃工程的 MIDI 音符离线渲染成 24-bit WAV 并原子落盘 |
| 23 | [`yeban_record_wav`](tools/yeban_record_wav.md) | `MCP-TOOL-EXT-RECORD-WAV` | `app:admin` | `disk` | 按 ARCH-REC-001 的三段 (预分配无锁环 + 整帧原子推送 + 后台抽干) 录一段内存测试音成 24-bit WAV |
| 24 | [`yeban_midi_input_probe`](tools/yeban_midi_input_probe.md) | `MCP-TOOL-EXT-MIDI-INPUT` | `app:admin` | `read-only` | 打开一个物理 MIDI 输入端口并收一段事件窗口（只读；官方 nightly/release 默认档已含 `midi-input`；未启用或无端口时如实报结构化不可用；独立构建需 `--features midi-input`）。端口只在事件窗口内持有，返回前关闭；不注册进会话 registry、不改工程、不落盘。 |
| 25 | [`yeban_list_proposals`](tools/yeban_list_proposals.md) | `MCP-TOOL-EXT-LIST-PROPOSALS` | `app:admin` | `read-only` | 列出当前**未合并**的提案（只读）：每条给 `proposalId` / `branch` / `kind` / `title` / `status` / `opCount` / `opKinds` 等（键全集见 outputSchema）。没有未合并的提案 ⇒ `proposals: []` + 一句 `note`（⛔ 不报错）。未合并提案随工程容器落盘：保存后重开工程（或进程重启后重新打开）会恢复它们，`proposalId` 不变、可继续 merge / reject。 |
| 26 | [`yeban_launch_scene`](tools/yeban_launch_scene.md) | `MCP-TOOL-EXT-SCENE-LAUNCH` | `app:admin` | `project-state` | 把一次**量化场景启动**交给宿主: `sceneId` 必须是当前工程里的场景 |
| 27 | [`yeban_export_stems`](tools/yeban_export_stems.md) | `MCP-TOOL-EXT-EXPORT-STEMS` | `app:admin` | `disk` | 将活跃工程每条能出信号的轨（源节点轨 + 有内容的总线/分组/Aux 轨）分别弹成 32-bit float WAV 分轨（N+1 次渲染，无抖动不重定响度，保轨间电平），并在 `outDir` 写 `stems-manifest.json`。mute/solo 不参与选取；目标文件已存在 ⇒ 整批拒绝 (`CONFLICT`)；主总线及无通路/无内容轨记入 `skippedTracks[]`；AuxReturn 总线缺省不导（`includeBuses:true` 才导）；`trackIds` 传空数组 ⇒ `INVALID_PARAMETER_RANGE`（省略为全部）；`dryRun` 只测不写。 |
| 28 | [`yeban_list_instruments`](tools/yeban_list_instruments.md) | `MCP-TOOL-EXT-LIST-INSTRUMENTS` | `app:admin` | `read-only` | 列出本会话已装载的 SFZ 乐器（会话运行态不落盘，空时返回空数组 + `note`）。装乐器用 `yeban_load_sfz`，绑轨用 `yeban_edit_notes` 的 `insertDevice`。传 `directory` 时改扫磁盘目录（不查会话、不装载；目录不存在 ⇒ `IO_ERROR`）；传 `includeEffectParams:true` 或 `effectGroup` 可同时返回内置效果器参数注册表。 |
| 29 | [`yeban_scan_plugins`](tools/yeban_scan_plugins.md) | `MCP-TOOL-EXT-SCAN-PLUGINS` | `app:admin` | `read-only` | ⛔ 已按 Wang 2026-11-24 裁决硬禁用（VST3 只接 GUI、MCP 不接）：调用一律返回 vst3GuiOnly，不扫描、不加载。原只读枚举语义：扫描 `YEBAN_VST3_PATHS` 与平台标准路径 + `paths` 额外目录，逐个打开枚举实例化探针，失败记原因不中断；扫描只证明能打开实例化通过验证激活，不证明真实工程里出声。 |
| 30 | [`yeban_load_plugin`](tools/yeban_load_plugin.md) | `MCP-TOOL-EXT-LOAD-PLUGIN` | `app:admin` | `project-state` | ⛔ 已按 Wang 2026-11-24 裁决硬禁用（VST3 只接 GUI、MCP 不接）：调用一律返回 vst3GuiOnly，不加载插件。原装载语义：验证加载一个 VST3 插件并经提案路径挂到指定轨道（`kind` 缺省 `instrument`）；测试桩 `stub:sine`/`stub:gain` 可用（仅测试夹具）。 |
| 31 | [`yeban_ara_bind`](tools/yeban_ara_bind.md) | `MCP-TOOL-EXT-ARA-BIND` | `app:admin` | `session-state` | 把一段音频 wav 绑定到 ARA 插件（ARA2 宿主原型）：plan 只做实参校验 + wav 解码，apply 打开 ARA 会话并以 sessionId 登记进会话 registry。绑定不改工程、不落盘（会话运行态；打开/关闭工程整体重置）；sessionId 只在本会话有效。pluginId 不给则取首个 ARA 类；MIDI 轨不能挂 ARA（须先渲染成音频）。 |
| 32 | [`yeban_ara_query`](tools/yeban_ara_query.md) | `MCP-TOOL-EXT-ARA-QUERY` | `app:admin` | `read-only` | ARA 会话的分析状态与内容查询（只读）：回 sessionId、factory 名与版本、analysisAvailable、regionCount、head/tail 秒数、notes（可用时）与 notesError（不可用时）。会话不存在 ⇒ `INVALID_PARAMETER_RANGE` + `araSessionNotFound`；内容不可用时不报错（状态查询工具报状态，不把未完成当失败）。 |
| 33 | [`yeban_ara_render`](tools/yeban_ara_render.md) | `MCP-TOOL-EXT-ARA-RENDER` | `app:admin` | `disk` | 把已绑定 ARA 会话离线渲染成 WAV（ARA2 宿主原型）：按块调处理器渲染整段，编成 32-bit float WAV 后原子落盘。回帧数、峰值、非零帧数、字节数与文档 blob 的字节数与 SHA-256。渲染仅支持 44100Hz 片段，非 44100 片段响亮失败、不静默变调或截断。会话不存在 ⇒ `INVALID_PARAMETER_RANGE` + `araSessionNotFound`。 |
| 34 | [`yeban_ara_unbind`](tools/yeban_ara_unbind.md) | `MCP-TOOL-EXT-ARA-UNBIND` | `app:admin` | `session-state` | 解绑并释放一个已绑定的 ARA 会话: 从会话 registry 移除该 sessionId, 插件实例的资源随之释放。只动会话态, 不改工程、不落盘 |
| 35 | [`yeban_list_presets`](tools/yeban_list_presets.md) | `MCP-TOOL-EXT-LIST-PRESETS` | `app:admin` | `read-only` | 列出可用的预制: 系统预制 (发行表) + 用户预制库。只读, 不要求活跃工程 |
| 36 | [`yeban_apply_preset`](tools/yeban_apply_preset.md) | `MCP-TOOL-EXT-APPLY-PRESET` | `app:admin` | `project-state` | 把预制应用到指定音轨（提案路径，`autoMerge:true` 当场落 main）：落成 `Preset: …` 设备、更新已有发送/宏位（超出跳过并报告）、乐器变更时写 `SetTrackSampler` 并更新 `track.preset`。`categories` 缺省全开（未知类名或对 AuxReturn/Master 套用 `instrument` ⇒ `INVALID_PARAMETER_RANGE`）；查无预制 ⇒ `ENTITY_NOT_FOUND`。 |
| 37 | [`yeban_save_preset`](tools/yeban_save_preset.md) | `MCP-TOOL-EXT-SAVE-PRESET` | `app:admin` | `disk` | 把当前轨状态另存为一份用户预制：从轨上的 `Preset:` 设备收通道条与四件、从 `SendToAux` 边收发送、取轨宏数组，写进用户预制库，标识 `user:<ulid>`。不改工程、不动提交图谱；要进工程包须保存工程。名重复 ⇒ `CONFLICT`（`overwrite:true` 才覆盖）。单份超 64 KiB ⇒ 拒绝保存。轨未绑定已知乐器 ⇒ `INVALID_PARAMETER_RANGE`。 |
| 38 | [`yeban_preset_bypass`](tools/yeban_preset_bypass.md) | `MCP-TOOL-EXT-PRESET-BYPASS` | `app:admin` | `project-state` | 开关一条轨的预制旁通 (提案路径): `bypassed:true` = 恢复 `previous` 快照 (通道条、四件、发送、宏), 只旁通处理、不换乐器 |
| 39 | [`yeban_correct_pitch`](tools/yeban_correct_pitch.md) | `MCP-TOOL-EXT-OTCP-CORRECT` | `app:admin` | `external` | 提交单声道音频片段到 OpenTune 做离线调性 snap（仅改音高），立即返回 `running` 任务并用 `yeban_correct_pitch_job` 轮询。立体声 ⇒ `otcpStereoUnsupported`，已挂外部 OpenTune 绑定 ⇒ `otcpDoubleCorrection`；`mode` 仅支持 `snapNotes`；`autoMerge` 缺省 false（仅提案），`predictOnly:true` 只返预测音符不交付；失败 ⇒ `RENDER_FAILED` 不落盘。 |
| 40 | [`yeban_correct_pitch_job`](tools/yeban_correct_pitch_job.md) | `MCP-TOOL-EXT-OTCP-JOB` | `app:admin` | `project-state` | 按 `job_id`（别名 `jobId`）查询音高校正任务状态（进程重启后仍可查）。`succeeded` 时返回音符表与测量读数并按提交时的 `autoMerge` 生成/合并换资产提案；`failed` 时原样返回 `error` 且不改动源片段。响应字段见 outputSchema。 |
| 41 | [`yeban_correct_pitch_notes`](tools/yeban_correct_pitch_notes.md) | `MCP-TOOL-EXT-OTCP-NOTES` | `app:admin` | `read-only` | 读某片段最近一次校正的检测音符表（只读）。给 `trackId` + `clipId` 取该片段最近一次校正任务的音符表；给 `contentId` 取该 OpenTune 内容的任务音符表。返回 `{contentId, tuningHz, totalCount, notes:[…]}`。这是 OpenTune **检测到**的音符，不是夜半乐谱（探针会过分割，含短碎片）；无任务时报 `otcpNotesUnavailable`，⛔ 不返回空表。v1 不现算音符（须已有任务收据）。 |
| 42 | [`yeban_move_track`](tools/yeban_move_track.md) | `MCP-TOOL-EXT-MOVE-TRACK` | `app:admin` | `project-state` | 移动音轨在显示顺序里的位置（`Op::MoveTrack` 的 MCP 出口；提案路径，`autoMerge` 可一次调用落 main）。`newIndex` 是显示顺序里的绝对位置（不含主总线）；`oldIndex` 由服务端从当前文档读，调用方不传。等于现位置即 `INVALID_PARAMETER_RANGE`（无操作不建提案），主总线即 `CONFLICT`，越界即 `INDEX_OUT_OF_BOUNDS`。 |
| 43 | [`yeban_auto_align_tracks`](tools/yeban_auto_align_tracks.md) | `MCP-TOOL-EXT-PHASE-ALIGN-AUTO` | `app:admin` | `project-state` | 自动相位对齐：对两轨 solo 渲染做归一化互相关，测延时 `lagSamples` 并经提案路径给先到轨施加正延时（反相时翻目标轨极性）。`apply` 缺省 true（false 只测不写），`autoMerge` 缺省 false；\|ρ\| < 0.3 ⇒ `lowCorrelation`，超 ±4800 采样 ⇒ `compensationOutOfRange`；未注入 provider ⇒ `CONFLICT` + `providerUnavailable`。 |
| 44 | [`yeban_generate_drum_pattern`](tools/yeban_generate_drum_pattern.md) | `MCP-TOOL-EXT-DRUM-GENERATE` | `app:admin` | `project-state` | 按 26 种内置风格与乐句角色生成鼓型并落成 MIDI 片段（提案路径，`autoMerge` 可直接落 main），同参数同 `seed` 逐字节复现。`trackId` 缺省时新建鼓轨，目标轨无音源时按风格族装默认鼓组；未知风格 ⇒ `STYLE_NOT_FOUND`（附 `availableStyles`）；响应字段见 outputSchema。 |
| 45 | [`yeban_export_logic`](tools/yeban_export_logic.md) | `MCP-TOOL-EXT-EXPORT-LOGIC` | `app:admin` | `disk` | 把活跃工程原子导出为 Logic Pro `.logicx` bundle（缺后缀自动补齐），响应字段见 outputSchema。落点被普通文件/目录冲突 ⇒ `INVALID_PARAMETER_RANGE` 不落盘；须启用 `experimental-logic-export`，否则回 `RENDER_FAILED` + `featureNotCompiled`；`dryRun` 仅返回实测字节与损失表。 |
| 46 | [`yeban_export_als`](tools/yeban_export_als.md) | `MCP-TOOL-EXT-EXPORT-ALS` | `app:admin` | `disk` | 把活跃工程原子导出为 Ableton Live `.als`（Gzip XML），响应字段见 outputSchema。`path` 为目录或父目录不存在时拒绝落盘（不自动建父目录）；须启用 `experimental-als-export`，否则回 `RENDER_FAILED` + `featureNotCompiled`；`dryRun` 仅返回实测字节与损失表。 |
| 47 | [`yeban_render_master_start`](tools/yeban_render_master_start.md) | `MCP-TOOL-EXT-RENDER-MASTER-START` | `app:admin` | `disk` | 启动**异步**母带渲染并立即返回 `renderId`；参数与 `yeban_render_master` 完全一致。渲染在后台执行同一份 `render::build` ＋ 原子落盘，因此 `done` 的 `result` 与同步渲染同路径、同 `sha256` / `masterDigest`。⭐ `contributions:true` 的成本 = 1 次基线 ＋ 每条未静音非 master 轨各 1 次额外整曲渲染（`1 + N`），启动响应与状态查询都带 `contributions.extraRenders` / `mode` / `costNote`，阶段为 `master` → `contributions` → `writing`。客户端超时后用 `yeban_render_master_status` 续查，⛔ 不靠 timeout 猜。 |
| 48 | [`yeban_render_master_status`](tools/yeban_render_master_status.md) | `MCP-TOOL-EXT-RENDER-MASTER-STATUS` | `app:admin` | `read-only` | 按 `renderId` 查询异步母带渲染：`state` = `rendering` / `done` / `failed`，`phase` = `master` / `contributions` / `writing` / `done` / `failed`，并带 `phaseHistory`。`done` 时 `result` 与同步 `yeban_render_master` 的 `data` 同形（含 `path` / `sha256` / `masterDigest`）；`failed` 时 `reason` 带 `code` / `message` / `data` / `correctiveHint`。`contributions.enabled:true` 时带 `mode:"perTrackRerender"`、`extraRenders`、`tracksCompleted/tracksTotal`、`currentTrack` 与成本说明。未知 `renderId` ⇒ `ENTITY_NOT_FOUND` + `reason:"renderNotFound"` + `knownRenderIds`，⛔ 不静默等待。 |
| 49 | [`yeban_freeze_track`](tools/yeban_freeze_track.md) | `MCP-TOOL-EXT-FREEZE-TRACK` | `app:admin` | `project-state` | 冻结一条轨并走既有烘焙渲染旁路（`Op::SetTrackFrozen` 的 MCP 出口；冻结 S4）。`oldFrozen` 由服务端从当前工程读，调用方不传；重复冻结 ⇒ `CONFLICT` + `reason:"alreadyFrozen"` + `hint:"call yeban_unfreeze_track first"`。缺省建提案，`autoMerge:true` 可同次合并落工程；冻结后只接受混音（mute/solo）与解冻操作，内容编辑会被模型拒绝。 |
| 50 | [`yeban_unfreeze_track`](tools/yeban_unfreeze_track.md) | `MCP-TOOL-EXT-UNFREEZE-TRACK` | `app:admin` | `project-state` | 解冻一条轨，恢复实时渲染（`Op::SetTrackFrozen` 的 MCP 出口；冻结 S4）。`oldFrozen` 由服务端从当前工程读，调用方不传；对未冻结的轨解冻 ⇒ `CONFLICT` + `reason:"notFrozen"` + `hint:"call yeban_freeze_track first"`。落盘归一为 `frozen: None`（未冻结），工程字节回到默认形状。缺省建提案，`autoMerge:true` 可同次合并落工程。 |

## 非 `yeban_` 前缀的注册名

| 工具 | 规范 ID | 作用域 | 副作用 | 一句话 |
| :--- | :--- | :--- | :--- | :--- |
| [`synthesize_singing`](tools/synthesize_singing.md) | `MCP-TOOL-EXT-SVS-SUBMIT` | `app:admin` | `external` | 把乐谱提交到伶人 SVS 服务（只提交、不含推理）：`parts` 每项 `{label, score, voice_id, model?, variant?, takes?, seeds?, options?}`；`score = {bpm, language?, notes: [{lyric, midi, start_s, dur_s, tie?, phoneme?}]}`，`lyric` 为 `''` 或 `'<SP>'` 表示休止；`takes` 缺省 1（1..=8）。返回 `{jobId, status, partsTotal, takesTotal, serviceUrl}`；提交失败直接报 `IO_ERROR`。服务地址：`service_url` > `YEBAN_SVS_URL` > `http://127.0.0.1:8000`；API key 只从 `YEBAN_SVS_API_KEY` 读；只支持 http；`dryRun` 只校验不提交。 |
| [`svs_job`](tools/svs_job.md) | `MCP-TOOL-EXT-SVS-JOB` | `app:admin` | `project-state` | 查 SVS 任务状态、取音频与回执（`want` 缺省 `status`）。`audio` 按 `part` + `take` 取单份 wav（不混音；失败或未完成 ⇒ `IO_ERROR`），给 `trackId` 时按 `yeban_import_audio` 落轨（`license` 必填且须在白名单），否则只返暂存路径。SoulX 按乐谱时钟贴轨（偏差 >100 ms 记入 `deviationWarnings`），VocalRender 按实测起点贴。 |
| [`get_song_overview`](tools/get_song_overview.md) | `MCP-TOOL-EXT-SONG-OVERVIEW` | `app:admin` | `read-only` | 只读返回整曲总览列式 JSON（或 `format:"html"` 单文件报告）与异常诊断摘要，字段见 outputSchema。`resolution` 缺省 `"bar"`（可选 `"beat"`），同会话同参数走缓存；需活跃工程与 provider（未注入 ⇒ `CONFLICT` + `providerUnavailable`），`scoreOnly:true` 仅分析谱面、不要求 provider。工具名不带 `yeban_` 前缀。 |
| [`compare_song_snapshots`](tools/compare_song_snapshots.md) | `MCP-TOOL-EXT-COMPARE-SNAPSHOT` | `app:admin` | `read-only` | 返回两版 Songmap 快照的 A/B Diff: 逐小节差值 (Δ = B − A, 小数口径与 `get_song_overview` 同) + 新增/删除小节 + 异常与重复条目的增减 + 结构摘要变化。快照 = `get_song_overview` 的 `data` 原样: 先取修改前快照 A, 改谱后再取当前版 B, 两份原样传进来。只比小节级: 任一快照含拍级行 ⇒ `INVALID_PARAMETER_RANGE` (`reason:"snapshotMismatch"`) |

## 公共参数（逐工具都广播）

| 参数 | 类型 | 必填 | 说明 |
| :--- | :--- | ---: | :--- |
| `dryRun` | `boolean` | 否 | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string`（≤256） | 否 | 同键重放回首次缓存（`replayed:true`）；空串=未提供 |
