# 工具可用性与 feature 门控（tool-availability）

本文件回答三个问题：MCP 工具在**哪种形态**里能用、被哪个 **feature** 门控、
哪些工具还依赖**宿主注入的 provider**。每条都给出代码出处，与代码不一致时以代码为准。

工具注册表的唯一事实源是 `crates/yeban-mcp/src/tools.rs` 的 `TOOLS`
（现读：`TOOL_COUNT = 62` ＝ `DOCUMENTED_TOOL_COUNT 10` ＋ `EXTENSION_TOOL_COUNT 52`；
⛔ 不要引用任何文档里手抄的旧数字，工具数以这三个常量与注册表为准）。

---

## 1. 两种形态，同一份注册表

出处：`crates/yeban-mcp/src/lib.rs` 模块文档、`crates/yeban-mcp/src/transport/mod.rs`。

| 形态 | 是什么 | 入口 |
| :--- | :--- | :--- |
| **形态 A（库形态）** | `yeban-app` 进程内托管，AI Agent 在运行中的 DAW 上工作 | `crates/yeban-app/src/mcp_mount.rs` 挂载；传输为环回 HTTP（仅 `127.0.0.1`）或进程内直调 |
| **形态 B（二进制形态）** | 独立 `yeban-mcp` 二进制走 stdio 批处理，无 GUI 环境 | `crates/yeban-mcp/src/bin/yeban-mcp.rs` |

两种形态共用同一份 `TOOLS` 注册表与同一个 `Domain`。差异只有两个：
① 形态 A 挂载时宿主会注入 provider（见 §3），形态 B 没有注入方；
② 形态 A 的 HTTP 监听多一道运行时开关（见 §2）。

### 1.1 活跃工程的会话作用域（T-FIX-1101）

**活跃工程是每进程独立持有的运行态，不跨进程共享。** 每个 `yeban-mcp --stdio`
进程维护自己的 `Domain`（活跃工程 + 提交图谱 + 提案记录）；会话 A `open_project`
成功后，新起的会话 B 直接调 `edit_notes` / `query_project` 会得到
`NO_ACTIVE_PROJECT`（`ISS-MX05G7HA-1A0D1D` 实测）。这不是 bug，是会话边界；
错误 `data.detail` 与三处工具描述（`open_project` / `query_project` /
`save_project`，常量 `tools::STDIO_SESSION_SCOPE_NOTE`）都写明这条前置条件。

⛔ 不要假定"上一个进程打开过 = 本进程也有活跃工程"。**换进程 / 新会话必须先在本进程
重新 `open_project`。** 最小可用单会话流程（全部在同一个 stdio 进程内完成）：

```text
会话 A（单个 yeban-mcp --stdio 进程，逐行 JSON-RPC）:
  1. tools/call yeban_open_project   {path:"/path/to/song.yeban"}    → 本进程有了活跃工程
  2. tools/call yeban_propose_section {stylePreset:"folk", bars:8, autoMerge:true}
  3. tools/call yeban_edit_notes      {...}                          → 写音符 / 加轨
  4. tools/call yeban_save_project    {}                             → 落盘
  5. tools/call yeban_render_master   {path:"/path/to/out.wav"}      → 导出母带

会话 B（另一个进程）若只跑第 3 步 ⇒ NO_ACTIVE_PROJECT；
正确做法是先在本会话跑第 1 步（或整条流程照搬）。
```

### 1.2 扩展工具清单（52 个）

除 §7.2 规范表格的 10 个工具外，注册表另有 52 个扩展工具
（规范 ID 前缀 `MCP-TOOL-EXT-*`）。唯一事实源是 `crates/yeban-mcp/src/tools.rs`
的 `TOOLS`（`EXTENSION_TOOL_COUNT = 52`）；下表是该注册表的快照，只列名称，
各工具的参数与行为契约以 `tools.rs` 与 `schemas/mcp-tools.schema.json` 为准，
与代码不一致时以代码为准。

| 规范 ID | 工具名 | 规范 ID | 工具名 |
| :--- | :--- | :--- | :--- |
| `MCP-TOOL-EXT-UNDO` | `yeban_undo` | `MCP-TOOL-EXT-REDO` | `yeban_redo` |
| `MCP-TOOL-EXT-AUTOMATION` | `yeban_edit_automation` | `MCP-TOOL-EXT-ENGINE-STATE` | `yeban_query_engine_state` |
| `MCP-TOOL-EXT-IMPORT-AUDIO` | `yeban_import_audio` | `MCP-TOOL-EXT-DIAGNOSTICS` | `yeban_export_diagnostics` |
| `MCP-TOOL-EXT-EXPORT-MIDI` | `yeban_export_midi` | `MCP-TOOL-EXT-EXPORT-MUSICXML` | `yeban_export_musicxml` |
| `MCP-TOOL-EXT-IMPORT-MIDI` | `yeban_import_midi` | `MCP-TOOL-EXT-IMPORT-MUSICXML` | `yeban_import_musicxml` |
| `MCP-TOOL-EXT-SFZ-LOAD` | `yeban_load_sfz` | `MCP-TOOL-EXT-SFZ-WAV` | `yeban_render_sfz_wav` |
| `MCP-TOOL-EXT-RECORD-WAV` | `yeban_record_wav` | `MCP-TOOL-EXT-MIDI-INPUT` | `yeban_midi_input_probe` |
| `MCP-TOOL-EXT-LIST-PROPOSALS` | `yeban_list_proposals` | `MCP-TOOL-EXT-AUDITION-PROPOSAL` | `yeban_audition_proposal` |
| `MCP-TOOL-EXT-SCENE-LAUNCH` | `yeban_launch_scene` | `MCP-TOOL-EXT-EXPORT-STEMS` | `yeban_export_stems` |
| `MCP-TOOL-EXT-LIST-INSTRUMENTS` | `yeban_list_instruments` | `MCP-TOOL-EXT-SCAN-PLUGINS` | `yeban_scan_plugins` |
| `MCP-TOOL-EXT-LOAD-PLUGIN` | `yeban_load_plugin` | `MCP-TOOL-EXT-ARA-BIND` | `yeban_ara_bind` |
| `MCP-TOOL-EXT-ARA-QUERY` | `yeban_ara_query` | `MCP-TOOL-EXT-ARA-RENDER` | `yeban_ara_render` |
| `MCP-TOOL-EXT-ARA-UNBIND` | `yeban_ara_unbind` | `MCP-TOOL-EXT-SVS-SUBMIT` | `synthesize_singing` |
| `MCP-TOOL-EXT-SVS-JOB` | `svs_job` | `MCP-TOOL-EXT-LIST-PRESETS` | `yeban_list_presets` |
| `MCP-TOOL-EXT-APPLY-PRESET` | `yeban_apply_preset` | `MCP-TOOL-EXT-SAVE-PRESET` | `yeban_save_preset` |
| `MCP-TOOL-EXT-PRESET-BYPASS` | `yeban_preset_bypass` | `MCP-TOOL-EXT-SONG-OVERVIEW` | `get_song_overview` |
| `MCP-TOOL-EXT-OTCP-CORRECT` | `yeban_correct_pitch` | `MCP-TOOL-EXT-OTCP-JOB` | `yeban_correct_pitch_job` |
| `MCP-TOOL-EXT-OTCP-NOTES` | `yeban_correct_pitch_notes` | `MCP-TOOL-EXT-MOVE-TRACK` | `yeban_move_track` |
| `MCP-TOOL-EXT-COMPARE-SNAPSHOT` | `compare_song_snapshots` | `MCP-TOOL-EXT-PHASE-ALIGN-AUTO` | `yeban_auto_align_tracks` |
| `MCP-TOOL-EXT-DRUM-GENERATE` | `yeban_generate_drum_pattern` | `MCP-TOOL-EXT-EXPORT-LOGIC` | `yeban_export_logic` |
| `MCP-TOOL-EXT-EXPORT-ALS` | `yeban_export_als` | `MCP-TOOL-EXT-RENDER-MASTER-START` | `yeban_render_master_start` |
| `MCP-TOOL-EXT-RENDER-MASTER-STATUS` | `yeban_render_master_status` | `MCP-TOOL-EXT-RENDER-MASTER-CANCEL` | `yeban_render_master_cancel` |
| `MCP-TOOL-EXT-FREEZE-TRACK` | `yeban_freeze_track` | `MCP-TOOL-EXT-UNFREEZE-TRACK` | `yeban_unfreeze_track` |
| `MCP-TOOL-EXT-CLEANUP-UNUSED-ASSETS` | `yeban_cleanup_unused_assets` | `MCP-TOOL-EXT-IMPORT-BEATS` | `yeban_import_beats` |
| `MCP-TOOL-EXT-SLICE-AUDIO` | `slice_audio` | `MCP-TOOL-EXT-POLISH-VOCAL` | `polish_vocal` |
| `MCP-TOOL-EXT-AUDIO-TO-MIDI` | `audio_to_midi` | `MCP-TOOL-EXT-GENRE-RECIPE` | `yeban_genre_recipe` |

### 1.3 §7.2 规范十工具的逐工具说明落点（补齐此前无参数说明的 5 个）

逐工具的完整参数表（类型 / 必填 / 默认 / 说明文案）、错误码与许可（作用域 + 副作用）
在 [`docs/mcp/tools/<工具名>.md`](mcp/README.md)（索引见 [`docs/mcp/README.md`](mcp/README.md)）。
本节补齐此前只在正文流程里出现过名字、没有参数说明的 5 个工具（其余 5 个
`yeban_open_project` / `yeban_save_project` / `yeban_propose_section` /
`yeban_edit_notes` / `yeban_render_master` 的路径见 §1.1 与 §4）：

| 工具 | 规范 ID | 作用域 | 参数（名: 类型，*必填*） | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| [`yeban_close_project`](mcp/tools/yeban_close_project.md) | `MCP-TOOL-003` | `app:save` | `saveFirst`: boolean | 释放当前工程与 `.yeban.lock`；`saveFirst` 缺省 true ⇒ 先保存，false ⇒ 不保存并丢弃未保存编辑（回执响亮警告） |
| [`yeban_query_project`](mcp/tools/yeban_query_project.md) | `MCP-TOOL-004` | `app:admin` | `limit`: integer；`offset`: integer；`fields`: array | 分页拉取工程稀疏视图（`clip_pool` 默认只给摘要，全量音符要显式字段 `clip_pool.full`），防止海量音符撑爆 Agent 上下文 |
| [`yeban_set_macro`](mcp/tools/yeban_set_macro.md) | `MCP-TOOL-007` | `app:admin` | `trackId` / `trackName` / `trackIndex`: 三选一寻址；*`macroIndex`*: integer；*`value`*: number；`mappings`: array；`autoMerge`: boolean；`mergeCommitMessage`: string | 调节乐器宏旋钮，触发级联平滑自动化展开；`includeOps` / `autoMerge` 走提案路径 |
| [`yeban_merge_proposal`](mcp/tools/yeban_merge_proposal.md) | `MCP-TOOL-009` | `app:admin` | *`proposalId`*: string；`commitMessage`: string | 把审查通过的提案分支以原子 `Op::Batch` 合入主分支并广播重绘；**只改内存态，不等于落盘**——回执 `persisted:false` 时须按 `nextStep` 调 `yeban_save_project` |
| [`yeban_reject_proposal`](mcp/tools/yeban_reject_proposal.md) | `MCP-TOOL-010` | `app:admin` | *`proposalId`*: string；*`reason`*: string（≤1000） | 拒绝并归档指定提案分支，释放无用内存快照 |

公共参数（逐工具都广播）：`dryRun`（boolean，只读模拟，缺省 false）与
`idempotencyKey`（string ≤256，同键重放回首次缓存）。逐字段说明见
[`docs/mcp/README.md`](mcp/README.md) 的「公共参数」一节。

## 2. feature 门控（`yeban-app`）

出处：`crates/yeban-app/Cargo.toml` 的 `[features]`、`crates/yeban-app/src/cli.rs`
的 `*_FEATURE` 常量与 `ParseError::*NotCompiled`。

### 2.1 缺省构建里有什么

- `default = ["in-process-mcp", "midi-input", "midi-output"]`。**2026-11-12 负责人裁决（ADR-0072）**：
  `in-process-mcp` 默认开；`midi-input` 自 2026-12-03（T-FIX-2005101）起也默认开；`midi-output` 自 2026-12-07（T-FIX-2012328）起也默认开（设置面板 MIDI 输出入口）；它转发 `yeban-mcp/mcp-http`，即形态 A 的监听代码  **编译进**缺省构建。`--no-default-features` 仍可整组关掉。
- ⚠ 编译进来 ≠ 在监听。运行时还有**第二道开关**：不给 `--enable-mcp-http`
  也不设 `YEBAN_MCP_HTTP=1` 就不监听（`mcp_mount.rs` / `transport`）。
  `yeban-mcp` 自己的 `default = []`：`mcp-http` **绝不**进 `yeban-mcp` 的
  default（MUST-GATE-009），只能由宿主显式转发打开。
- 被 `in-process-mcp` 门控的 CLI 出口在缺省构建里**直接可用**；在
  `--no-default-features` 构建里调用它们 ⇒ 点名 feature 的用法错误
  （退出码 2，⛔ 不静默忽略）：`SongOverviewNotCompiled` /
  `ApplyOpsNotCompiled` / `ExportStemsNotCompiled`。

### 2.2 缺省关的 feature（给了开关先看这里）

出处：`crates/yeban-app/Cargo.toml` `[features]`、`crates/yeban-mcp/Cargo.toml`
`[features]`（`mcp-http` 行）与
`scripts/guards/policy_check.py` 的 `FORBIDDEN_DEFAULT_FEATURES`。

| feature | 开关 | 缺省 | 缺省构建里调用的后果 |
| :--- | :--- | :--- | :--- |
| `experimental-als-export` | `--export-als` | 关 | `AlsNotCompiled` 用法错误（退出码 2），点名 feature |
| `experimental-logic-export` | `--export-logic` | 关 | `LogicNotCompiled`，同上 |
| `experimental-logic-import` | `--inspect-logic` / `--import-logic` | 关 | `InspectLogicNotCompiled` / `ImportLogicNotCompiled`，同上 |
| `ui-mcp-http` | `--enable-ui-mcp-http` | 关 | `UiMcpHttpNotCompiled`，同上 |
| `mcp-http`（`yeban-mcp`） | `--enable-mcp-http` / `YEBAN_MCP_HTTP=1` | 关 | `yeban-app` 缺省构建经 `in-process-mcp` 转发编译进来，但不给第二道开关 ⇒ 不监听（stdio 不受影响） |
| `midi-input` | `--midi-in` | 开 | 默认构建可用；`--no-default-features` 去掉默认特性后，物理 MIDI 输入入口不编译 |
| `midi-output` | 设置面板 MIDI 输出（无 CLI 开关） | 开 | 默认构建可用；`--no-default-features` 去掉默认特性后，物理 MIDI 输出入口不编译（设置面板显示 feature-disabled） |
| `ui-test-port` | `--features ui-test-port`（仅供 `[[test]] test_port_adapter` 测试目标） | 关 | 测试目标不编译；不是运行时开关，与 `--ui-test-mode` 无关 |

> `--ui-test-mode` 不属于 `ui-test-port`：它是 `ui-mcp-http` 的运行时开关
> （`crates/yeban-app/src/cli.rs:902–905`），须与 `--enable-ui-mcp-http` 同给、
> 且须置 `YEBAN_ALLOW_UI_INJECT=1`，才把 UI 控制面从生产模式切成测试模式、开放
> `ui:inject` 族；两把锁少一把即用法错误，不静默降级。`ui-mcp-http` feature 本身把
> `dep:yeban-ui-test-port` 作为其依赖之一拉入（`crates/yeban-app/Cargo.toml:353–356`），
> 那是 crate 依赖，不是 `ui-test-port` feature 开关。

## 3. 依赖宿主 provider 的工具（只有两个）

出处：`crates/yeban-mcp/src/domain/mod.rs` 的 `Domain` 字段与
`set_song_overview_provider` / `set_phase_align_auto_provider`；
实现侧 `crates/yeban-mcp/src/domain/song_overview.rs` /
`crates/yeban-mcp/src/domain/phase_align_auto.rs`。

| 工具 | 依赖的 provider trait | 宿主实现（形态 A） | 注入点 |
| :--- | :--- | :--- | :--- |
| `get_song_overview` | `SongOverviewProvider` | `RealSongOverviewProvider`（`crates/yeban-mcp/src/song_overview_provider.rs`，宿主在 `mcp_mount.rs` 注入） | `Domain::set_song_overview_provider`，`mcp_mount.rs` 挂载时调用 |
| `yeban_auto_align_tracks` | `PhaseAlignAutoProvider` | `RealPhaseAlignAutoProvider`（`crates/yeban-mcp/src/phase_align_auto_provider.rs`，宿主在 `mcp_mount.rs` 注入） | `Domain::set_phase_align_auto_provider`，同上 |

**为什么是注入而不是直接实现**：`yeban-mcp` 是轻量 crate，依赖方向由
`scripts/gates/check_mcp_dependency_direction.py` 机械守卫——它不得拖
`yeban-dsp` 音频分析栈进来。分析实现住在 `yeban-dsp` 一侧，只能由宿主
（`yeban-app`）以 provider 形式注入。没有任何工具会自己写这两个字段。

**无 provider 时的契约（两个工具同口径）**：调用 ⇒ `CONFLICT` 错误，
`data.reason = "providerUnavailable"`（常量 `PROVIDER_UNAVAILABLE_REASON`），
并带 `providerAttached: false` 与指向形态 A 的 `hint`。
⛔ **绝不返回估算值、占位值或假测量**——没有 provider 就是响亮地不可用。

**推论**：形态 B（独立 stdio 二进制）在当前主干没有任何注入方 ⇒ 上表两个工具
在形态 B 里恒报 `providerUnavailable`；其余工具（现 53 个）不依赖 provider，
两种形态行为一致（`yeban_export_logic` / `yeban_export_als` 需显式开 feature）。

## 4. CLI 导出开关 ↔ MCP 工具对应表

出处：`crates/yeban-app/src/cli.rs`（开关字面值与 `*_FEATURE` 常量）、
`crates/yeban-app/src/lib.rs` 的模块门控、各出口模块文档。

| CLI 开关 | 做什么 | MCP 对应 | feature 门 |
| :--- | :--- | :--- | :--- |
| `--export-wav` | 母带音频导出（`export_wav.rs`，后缀门放行七个 `wav`/`wave`/`rf64`/`bw64`/`flac`/`mp3`/`ogg`，真可写六个——`rf64` 过门后无容器被拒） | `yeban_render_master`（同一渲染口径；`format` 白名单六种 `wav`/`rf64`/`bw64`/`mp3`/`ogg`/`flac`；母带缺省 24-bit） | 无（常开） |
| `--export-midi` | SMF 导出（字节由 `yeban-render` 编码器产出，app 只做薄封装） | `yeban_export_midi`（响应契约 `{encoding:"base64", content, bytes, sha256}`） | 无（常开） |
| `--export-musicxml` | MusicXML 导出（每条实际有音符的 MIDI 轨一个部件，960 PPQ；仅跳过静音摆放，循环摆放只导出第一遍；拒绝覆盖已存在目标，原子落盘） | `yeban_export_musicxml` | 无（常开） |
| `--export-elements` / `--dump-elements` | 无头元素树导出 | 无对应工具（UI 内省面） | 无（常开） |
| `--export-song-overview` | 整曲总览 JSON；内容与 `get_song_overview` 响应 `data` 语义相同，但落盘有四处刻意差异（pretty 缩进 / 不带 `pngPath`·`pngNote` / 不带 `commitModel` / 多一个 `renderMode`）；删掉 `commitModel` 与 `renderMode` 并排序后才逐字节相同，见 `song_overview_export.rs` 模块注释 | `get_song_overview`（`format:"json"`） | `in-process-mcp`（缺省开） |
| `--export-song-overview-html` | 同一份总览的单文件 HTML 报告 | `get_song_overview`（`format:"html"`） | `in-process-mcp`（缺省开） |
| `--export-stems` | 分轨导出；后端与工具同一份（`stems::export` / `stems::write`），值是输出目录（不存在时写盘时创建） | `yeban_export_stems` | `in-process-mcp`（缺省开） |
| `--apply-ops` | 批量执行 ops 文件；文件格式就是 `yeban_edit_notes` 的实参对象，执行管线（`parse_ops` / `compile` / 提交）住在 `yeban-mcp`；`--dry-run` 是它的修饰器 | `yeban_edit_notes` | `in-process-mcp`（缺省开） |
| `--edit-samples` | 采样库批处理编辑（`sample_editor.rs`） | 无对应工具 | 无（常开） |
| `--slice-audio` | 音频切片批处理（实现住 `yeban-sample-edit`，app 经 `pub use` 再导出；`tape` 变速变调 / `shift` 移调时长不变 / `stretch` 拉伸音高不变） | `slice_audio`（同一份 `yeban-sample-edit` 实现，T-FIX-2019866） | 无（常开） |
| `--export-lyrics` | 歌词时间轴与已摆放音符音节汇聚导出成 LRC（纯模型数据 `YebanProjectV1::lyrics` 与已摆放音符 `syllable` ⇒ LRC 文本，**不经过 MCP**） | 无对应工具 | 无（常开；明确不需要 `in-process-mcp`） |
| `--export-als` | Ableton `.als` 导出 | `yeban_export_als`（同一份 `yeban-render::als` 映射；回执含 `losses` / `durabilityWarning`） | `experimental-als-export`（缺省关；MCP 侧同名转发） |
| `--export-logic` | Logic Pro `.logicx` 导出 | `yeban_export_logic`（同一份 `yeban-render::logic` 映射；回执含 `losses` / `durabilityWarnings`） | `experimental-logic-export`（缺省关；MCP 侧同名转发） |

### 4.1 导出修饰开关（登记全集，语义以 `cli.rs` 帮助串为准）

修饰开关单独给（没跟被修饰的导出开关）是用法错误（退出码 2）；重复给同一开关亦然。

| 修饰开关 | 修饰对象 | 语义 |
| :--- | :--- | :--- |
| `--wav-bit-depth <d>` | `--export-wav` | WAV/FLAC 位深 `16` \| `24` \| `32f`，**缺省 24，不跟随工程位深**；`32f` 配 FLAC 响亮拒绝（不写文件、不降位深）；WAV/BW64 的 16/24 走 TPDF 抖动，FLAC 16/24 确定性舍入不抖动，`32f` 浮点透传；写 `32` 是用法错误 |
| `--wav-sample-rate <hz>` | `--export-wav` | 输出采样率，**只接受工程采样率**，其余值拒收（MP3 只接受九种 MPEG 采样率）；工程率须是规范枚举 `44100 \| 48000 \| 88200 \| 96000 \| 192000` 之一；缺省跟随工程 `audio_config.sample_rate`，显式给工程率等价于默认 |
| `--wav-seconds <秒>` | `--export-wav` | 时长；不给时按工程可闻末端推导（与 GUI/MCP 同款）；帧数 = round(秒 × 采样率)；秒数必须为正；与 `--wav-frames` 互斥 |
| `--wav-frames <n>` | `--export-wav` | 精确帧数（与 MCP `render_master.frames` 同量纲），原样使用不再换算；必须是正整数；与 `--wav-seconds` 互斥 |
| `--limiter` | `--export-wav` | 在主总线推子之后跑母线限制器；默认关；开启时补偿 33 帧前瞻延迟，输出长度不变 |
| `--render-threads <n>` | `--export-wav` | 显式渲染线程数（与 MCP `render_master.threads` 同量纲）；缺省为多线程默认路径；必须是正整数；输出逐字节相同 |
| `--loudness-target <lufs>` | `--export-wav` | 响度归一化目标（LUFS，-70 到 0）；渲染后施加增益达到目标；达不到（偏离超过 0.5 LU）时响亮失败、不写文件；不给 = 不归一化 |
| `--true-peak-ceiling <dbtp>` | `--export-wav` | 真峰值上限（dBTP，必须 ≤ 0）；上限赢时减小增益（目标没达到是预期，如实报告）；只给上限不给目标时只做上限 |
| `--mastering-clipper <spec>` | `--export-wav` | 母带削波段（与 MCP `masteringClipper` 同口径）；逗号分隔子键 `driveDb` (0..=24) / `ceilingDb` (-6..=0) / `kneeDb` (0..=6) / `mix` (0..=1) / `oversample` (1\|2\|4\|8)，缺省子键取缺省值（drive 6 / ceiling -1 / knee 3 / mix 1 / x4）；**必须与 `--loudness-target` 同给** |
| `--stems-track-ids <list>` | `--export-stems` | 选轨修饰：逗号分隔 ULID 清单，只导这些轨（与 MCP `trackIds` 同义，顺序无关）；缺省 = 全部非 master 源节点轨；空清单/空条目/非法 ULID 是用法错误 |
| `--overview-score-only` | `--export-song-overview` / `--export-song-overview-html` | 口径修饰：跳过整曲渲染，只出谱面分析（回执 `render=score-only`） |

一行总结：**缺省构建里，除 `yeban_export_als` / `yeban_export_logic` 外的 MCP 工具
与上表除最后两行外的 CLI 出口都可用**；这两条 MCP 工具在缺省构建里仍会出现在
`tools/list`（契约与 census 是静态读数），但调用会响亮回 `RENDER_FAILED` +
`featureNotCompiled` —— 要真的导出，重编译时显式开对应 feature。两个 provider
工具只在形态 A 里有真数据。
