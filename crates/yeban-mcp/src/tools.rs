//! `yeban_*` 意图工具的注册表 [MCP-TOOL-001..010 + `ADR-0001` D45/D46 及后续的九条扩展, ROAD-M4-003]。
//!
//! ## 权威契约
//!
//! - **工具名集合 / `dryRun` / `idempotencyKey`**：`schemas/mcp-tools.schema.json`
//!   的 `definitions.ToolCall`；
//! - **每个工具的参数概要、领域语义、错误码**：`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §7.2
//!   的 `MCP-TOOL-001..010` 表格。
//!
//! 这两份契约在"错误码"上**不一致**（见 [`ErrorCode`] 的说明），本模块的处置是
//! "两份都实现、把差异钉成常量、让判据把它暴露出来"，而不是悄悄选一边。
//!
//! ## 工具总数 = [`DOCUMENTED_TOOL_COUNT`] + [`EXTENSION_TOOL_COUNT`]（= [`TOOL_COUNT`]）
//!
//! 计数以三个常量的现读为准（本文件底部有判据把它们与 `TOOL_COUNT`、schema 的
//! `name.enum` 对齐）；⛔ 不在此处手抄数字 —— 工具数历史上多次手抄后漂移。
//!
//! 扩展段的**唯一清单**是 [`EXTENSION_NAMES`]（各项分类见下表）：D45 的撤销 / 重做、D46 的三类能力、
//! D56 的诊断包、SMF 导出 / 导入、SFZ 装载与音色导出、录音导出、物理 MIDI 输入探针、未合并提案清单
//! （`#176`）、场景启动（`#290`）、分轨导出（`ADR-0030`）、会话乐器清单（审计 `N13`）、插件扫描 +
//! 装载（`ADR-0069`）、ARA 绑定 / 查询 / 渲染、伶人 SVS、原生预制、整曲总览（设计稿 §8，Phase 1）、
//! OTCP 音高校正、移轨、快照对比（设计稿 §8.3，Phase 2）等，条数以 [`EXTENSION_TOOL_COUNT`] 为准。
//!
//! `ADR-0001` **D46** 明文："十工具是**起点不是上限**；扩充时必须同步
//! `schemas/mcp-tools.schema.json`（契约是唯一权威定义）"。**D45** 则要求撤销入口
//! "UI+MCP 两侧同接，共用同一实现"。下表列出的是扩展的一部分（全表见 [`EXTENSION_NAMES`]）：
//!
//! | 工具 | 作用 | 规范 ID |
//! | :--- | :--- | :--- |
//! | `yeban_undo` | 撤销最近 N 步（默认 1），走 [`crate::undo_session`] 的**唯一**实现 | `MCP-TOOL-EXT-UNDO` |
//! | `yeban_redo` | 重做最近 N 步（默认 1），同一个实现 | `MCP-TOOL-EXT-REDO` |
//! | `yeban_edit_automation` | 自动化泳道读（唯一求值入口）+ 写一个点 | `MCP-TOOL-EXT-AUTOMATION` |
//! | `yeban_query_engine_state` | 设备链 + 引擎/会话读数（只读） | `MCP-TOOL-EXT-ENGINE-STATE` |
//! | `yeban_import_audio` | 音频素材登记成 `clip_pool` 条目（`yeban-decode`） | `MCP-TOOL-EXT-IMPORT-AUDIO` |
//! | `yeban_export_diagnostics` | 诊断包采集（zip） | `MCP-TOOL-EXT-DIAGNOSTICS` |
//! | `yeban_export_midi` | 共享 SMF 映射导出（base64 内联 / 可选 `path` 落盘） | `MCP-TOOL-EXT-EXPORT-MIDI` |
//! | `yeban_export_musicxml` | 共享 MusicXML 映射导出（UTF-8 文本内联 / 可选 `path` 落盘） | `MCP-TOOL-EXT-EXPORT-MUSICXML` |
//! | `yeban_import_midi` | 导入 SMF 文件到空 MIDI 音轨/片段并上报损失 | `MCP-TOOL-EXT-IMPORT-MIDI` |
//! | `yeban_import_musicxml` | 导入 MusicXML / .mxl 文件到空 MIDI 片段并上报损失 | `MCP-TOOL-EXT-IMPORT-MUSICXML` |
//! | `yeban_load_sfz` | 装载 SFZ 乐器进会话 registry（读盘 + 解析 + 区域摘要） | `MCP-TOOL-EXT-SFZ-LOAD` |
//! | `yeban_render_sfz_wav` | 用已装载的 SFZ 区域把活跃工程的 MIDI 音符导出成 24-bit WAV | `MCP-TOOL-EXT-SFZ-WAV` |
//! | `yeban_record_wav` | `ARCH-REC-001` 三段（无锁环 + 后台抽干）录一段测试音成 24-bit WAV | `MCP-TOOL-EXT-RECORD-WAV` |
//! | `yeban_midi_input_probe` | 物理 MIDI 输入端口的一段事件窗口（`ADR-0006`，feature `midi-input`：app 默认开、独立 mcp 默认关） | `MCP-TOOL-EXT-MIDI-INPUT` |
//! | `yeban_list_proposals` | **未合并**的提案清单（只读；`#176`，`#174` 坑②的发现面） | `MCP-TOOL-EXT-LIST-PROPOSALS` |
//! | `yeban_launch_scene` | 把一次**量化场景启动**交给宿主（`#290`；引擎由形态 A 的 app 经 attach 口接上） | `MCP-TOOL-EXT-SCENE-LAUNCH` |
//! | `yeban_export_stems` | 一次调用把每条轨弹成**一个 32-bit float WAV 分轨**（`ADR-0030`；`N + 1` 次渲染，母带 24-bit 路径逐字节不变） | `MCP-TOOL-EXT-EXPORT-STEMS` |
//! | `yeban_export_logic` | 把活跃工程写成 `.logicx` bundle（`T-FIX-1145`；共享 `yeban-render::logic` 映射，逐文件原子落盘；需 `experimental-logic-export`） | `MCP-TOOL-EXT-EXPORT-LOGIC` |
//! | `yeban_export_als` | 把活跃工程写成 Gzip `.als` 文件（`T-FIX-1145`；共享 `yeban-render::als` 映射，原子落盘；需 `experimental-als-export`） | `MCP-TOOL-EXT-EXPORT-ALS` |
//! | `yeban_list_instruments` | 会话 SFZ registry 的只读枚举（审计 `N13`） | `MCP-TOOL-EXT-LIST-INSTRUMENTS` |
//! | `yeban_ara_bind` | 音频 wav 绑定到 ARA 插件进会话 registry（plan 解码、apply 打开会话） | `MCP-TOOL-EXT-ARA-BIND` |
//! | `yeban_ara_query` | ARA 会话的分析状态与内容查询（只读；内容不可用时报状态不报错） | `MCP-TOOL-EXT-ARA-QUERY` |
//! | `yeban_ara_render` | 已绑定 ARA 会话离线渲染成 WAV（原子落盘 + 文档 blob 哈希回传） | `MCP-TOOL-EXT-ARA-RENDER` |
//! | `yeban_ara_unbind` | 解绑并释放一个 ARA 会话（回收会话名额，只动会话态） | `MCP-TOOL-EXT-ARA-UNBIND` |
//!
//! | `get_song_overview` | 整曲多层总览图：小节级列式 JSON + 自动异常诊断摘要（设计稿 §8，Phase 1；只读；分析由宿主注入的 provider 提供） | `MCP-TOOL-EXT-SONG-OVERVIEW` |
//! | `yeban_correct_pitch` | 把一个音频片段提交给用户自备的 OpenTune 做离线调性 snap（`ADR-0070`；后台线程跑，立即回 `job_id`） | `MCP-TOOL-EXT-OTCP-CORRECT` |
//! | `yeban_correct_pitch_job` | 查校正任务状态；成功后经提案换资产（默认只出提案，`autoMerge` 时当场合并） | `MCP-TOOL-EXT-OTCP-JOB` |
//! | `yeban_correct_pitch_notes` | 读某片段最近一次校正的检测音符表（只读；无任务时报 `otcpNotesUnavailable`） | `MCP-TOOL-EXT-OTCP-NOTES` |
//! | `compare_song_snapshots` | 两版 Songmap 快照的 A/B Diff：逐小节差值 + 新增/删除小节 + 异常与重复增减（设计稿 §8.3，Phase 2；只读；入参的纯函数，不要求活跃工程） | `MCP-TOOL-EXT-COMPARE-SNAPSHOT` |
//! | `yeban_auto_align_tracks` | 自动相位对齐（手动层第二层）：互相关测两轨延时，补偿经提案路径写延时/极性（`apply: false` 只测量） | `MCP-TOOL-EXT-PHASE-ALIGN-AUTO` |

//! ### 为什么它们的 `specId` 不是 `MCP-TOOL-011/012`
//!
//! `AGENTS.md` §4.1 立过先例（`MODEL-AST-006` 在规范里缺号 ⇒ **不得凭空发明编号**）：
//! 四份规范里 `MCP-TOOL-` 族**只有** `001..010`，而本线**无权**改 `docs/YEBAN_*.md`。
//! 因此扩展工具带一个**形态上就不是编号**的 ID（`MCP-TOOL-EXT-*`，没有三位数字后缀），
//! 并在判据里钉住"规范族恰好是 001..010、扩展 ID 不得伪装成编号"。
//!
//! ## 为什么注册表是 `const` 数组而不是 `HashMap`
//!
//! 红线 4（`MODEL-AST-003` 的确定性精神）：工具集是**契约**，不是运行时数据。
//! `const` 数组的顺序即规范顺序（`MCP-TOOL-001` … `MCP-TOOL-010`，扩展追加在后），
//! `tools/list` 的输出因此逐字节稳定，跨进程、跨重启可对账。
//!
//! ## 与契约逐条对账的判据
//!
//! [`crate::tools`] 自带的单元判据 + `tests/contract.rs` 里的跨语言判据一共断言：
//!
//! - 工具名集合与 `definitions.ToolCall.properties.name.enum` **完全相等**（双向包含 + 计数）；
//! - 每个工具都声明 `dryRun` 与 `idempotencyKey`；
//! - 契约里的错误码全部被 [`ErrorCode`] 覆盖；
//! - `MCP-TOOL-001..010` 顺序与规范表格一致，扩展追在其后。
//!
//! 新增或漏掉一个工具，上述判据立刻变红。

use std::fmt;

use serde_json::{Map, Value};

use crate::dispatch_timing::ToolCategory;
use crate::security::Scope;

/// 每个工具都必须支持的"只读模拟"参数名。
pub const DRY_RUN_PARAM: &str = "dryRun";

/// 每个工具都必须支持的"幂等重放"参数名。
pub const IDEMPOTENCY_KEY_PARAM: &str = "idempotencyKey";

/// 三个提案类工具（`yeban_propose_section` / `yeban_edit_notes` / `yeban_set_macro`）
/// 的可选实参：是否在响应里回传**完整 op 载荷** `[BASELINE-006]`。
///
/// - 缺省 `false` ⇒ 响应只带**结构化字段**（`willCreate` + 提案摘要的
///   `opCount` / `opKinds`），完整 `Op` 载荷留在隔离分支与 op 日志里；
/// - 给 `true` ⇒ 响应额外回传逐条 `ops`（审查用途），代价是载荷变大。
///
/// 为什么缺省是 `false`：规范 `[BASELINE-006]` 对"生成 16 小节段落的完整 MCP
/// 工具往返载荷"的判据是**序列化 JSON 载荷 ≤ 4 KB** 且**结构化字段传输**。
/// 本 crate 实测（`tests/payload_budget.rs`）：
///
/// | 16 小节 `yeban_propose_section` 往返 | 请求 | 响应 | 合计 |
/// | :--- | ---: | ---: | ---: |
/// | 回传完整 op 载荷（旧默认） | 214 | 9,456 | **9,670** |
/// | 只回结构化字段（现默认） | 196 | 2,747 | **2,943** |
///
/// 这条实参的缺省值**改变**了本 crate 早先的默认响应形状（那时
/// `data.proposal.ops` 恒在）。判定依据是上面那条规范判据，不是偏好；
/// 完整记账见 `src/payload.rs` 的文件头与 `tests/payload_budget.rs`。
pub const INCLUDE_OPS_PARAM: &str = "includeOps";

/// **成功回执**里的自述键：这次调用属于哪一种提交模型（`ADR-0032` **D1**）。
///
/// 取值恰好四个（`proposal` / `proposalAutoMerged` / `direct` / `none`），由
/// `domain::commit_model_of` 从 `Plan` 推导、在 `apply_inner` 的
/// 成功出口统一注入 —— ⛔ 任何 `apply_*` 里都不许手写这个键（那会把"易错"从
/// 调用方的记忆里搬进生产代码）。
pub const COMMIT_MODEL_KEY: &str = "commitModel";

/// 工具集规模（规范表格的 10 个 + `ADR-0001` D45/D46 的扩展 + 插件扫描／装载 2 条 + ARA 4 条 + 伶人 SVS 2 条 + 原生预制 4 条 + 整曲总览 1 条 + OTCP 音高校正 3 条 + 移轨 1 条 + 快照对比 1 条 + 自动相位对齐 1 条 + 鼓机生成 1 条 + 异步母带渲染 2 条）。
pub const TOOL_COUNT: usize = 55;

/// **规范表格**里的工具数（`MCP-TOOL-001..010`）。
pub const DOCUMENTED_TOOL_COUNT: usize = 10;

/// 扩展工具数（`MCP-TOOL-EXT-*`）：D45 的撤销入口 2 条 + D46 的三类能力 3 条
/// + D56 的诊断包 1 条 + SMF 导出 1 条 + SMF 导入 1 条 + SFZ 装载 / SFZ 音色导出 2 条
/// + **MusicXML 导出 / 导入 2 条**（T-FIX-2005996：`yeban_export_musicxml` /
///   `yeban_import_musicxml`，映射复用 `yeban-midi` 的共享 MusicXML 实现）。
/// + 录音导出 1 条 + **物理 MIDI 输入探针 1 条**（`ADR-0006`，`midi-input` 默认关）
/// + **未合并提案清单 1 条**（`#176`，`#174` 坑②）+ **场景启动 1 条**（`#290`）
/// + **分轨导出 1 条**（`ADR-0030`，一次调用弹完 N 条轨）
/// + **会话乐器清单 1 条**（审计 `N13`，会话 SFZ registry 的只读枚举）
/// + **插件扫描 1 条**（`ADR-0069`，VST3 发现与验证的只读枚举）
/// + **插件装载 1 条**（`ADR-0069`，验证加载后经提案路径挂外部乐器设备）。
/// + **ARA 绑定 1 条**（ARA2 宿主原型：音频 wav 绑定到 ARA 插件进会话 registry）
/// + **ARA 查询 1 条**（ARA2 宿主原型：会话分析状态与内容查询，只读）
/// + **ARA 渲染 1 条**（ARA2 宿主原型：已绑定会话离线渲染成 WAV，写盘）。
/// + **伶人 SVS 2 条**（`synthesize_singing` 提交 + `svs_job` 查询/取回，Phase 2）。
/// + **原生预制 4 条**（`yeban_list_presets` / `yeban_apply_preset` /
///   `yeban_save_preset` / `yeban_preset_bypass`，夜半原生预制机制一期，MCP-only）。
/// + **整曲总览 1 条**（设计稿 §8，Phase 1：`get_song_overview`，小节级列式 JSON + 自动异常诊断摘要）。
/// + **OTCP 音高校正 3 条**（`ADR-0070`：`yeban_correct_pitch` 提交 +
///   `yeban_correct_pitch_job` 查询/交付 + `yeban_correct_pitch_notes` 读谱，
///   子进程驱动用户自备的 OpenTune API 分支构建，单 clip 调性 snap）。
/// + **移轨 1 条**（`yeban_move_track`，`Op::MoveTrack` 的 MCP 出口：显示顺序里的绝对位置，主总线不参与）。
/// + **快照对比 1 条**（设计稿 §8.3，Phase 2：`compare_song_snapshots`，两版快照的 A/B Diff）。
/// + **自动相位对齐 1 条**（手动层第二层：`yeban_auto_align_tracks`，互相关测两轨延时
///   + 经提案路径写延时/极性补偿；测量住在 `yeban-dsp`，宿主注入 provider）。
/// + **鼓机生成 1 条**（鼓机一期：`yeban_generate_drum_pattern`，风格预置 + 三旋钮
///   + 种子经 `yeban-theory` 生成鼓型，落成目标轨上的 MIDI 片段；轨无音源时
///     按风格族装默认鼓组——原声 SFZ / 电子合成）。
/// + **ARA 解绑 1 条**（审计 `#24.5`：`yeban_ara_unbind`，解绑并释放会话，
///   给有界会话 registry 一个显式的回收出口）。
/// + **Logic 导出 1 条**（T-FIX-1145：`yeban_export_logic`，`.logicx` bundle，
///   映射复用 `yeban-render::logic`；需 `experimental-logic-export`）。
/// + **ALS 导出 1 条**（T-FIX-1145：`yeban_export_als`，`.als` 文件，
///   映射复用 `yeban-render::als`；需 `experimental-als-export`）。
/// + **异步母带渲染 2 条**（T-FIX-2004726：`yeban_render_master_start` 启动
///   后台渲染并立即返回 `renderId` + `yeban_render_master_status` 按 id 续查，
///   与同步 `yeban_render_master` 同一条渲染路径）。
pub const EXTENSION_TOOL_COUNT: usize = 45;

/// 扩展工具的规范 ID 前缀。
///
/// 刻意**不带**三位数字后缀：`MCP-TOOL-011` 会**伪装成**规范编号，而四份规范里
/// `MCP-TOOL-` 族只有 `001..010`（`AGENTS.md` §4.1 的 `MODEL-AST-006` 先例：
/// 不得凭空发明编号）。
pub const EXTENSION_SPEC_ID_PREFIX: &str = "MCP-TOOL-EXT-";

/// 扩展工具名，**注册顺序**（D45 的撤销入口在前，D46 的三类能力在后）。
///
/// 这是扩展段的**唯一清单**：判据、契约对账与样本导出都从它派生，
/// 因此"注册表里多了一条但清单没跟上"会立刻变红。
pub const EXTENSION_NAMES: [&str; EXTENSION_TOOL_COUNT] = [
    "yeban_undo",
    "yeban_redo",
    "yeban_edit_automation",
    "yeban_query_engine_state",
    "yeban_import_audio",
    "yeban_export_diagnostics",
    "yeban_export_midi",
    "yeban_export_musicxml",
    "yeban_import_midi",
    "yeban_import_musicxml",
    "yeban_load_sfz",
    "yeban_render_sfz_wav",
    "yeban_record_wav",
    "yeban_midi_input_probe",
    "yeban_list_proposals",
    "yeban_audition_proposal",
    "yeban_launch_scene",
    "yeban_export_stems",
    "yeban_list_instruments",
    "yeban_scan_plugins",
    "yeban_load_plugin",
    "yeban_ara_bind",
    "yeban_ara_query",
    "yeban_ara_render",
    "yeban_ara_unbind",
    "synthesize_singing",
    "svs_job",
    "yeban_list_presets",
    "yeban_apply_preset",
    "yeban_save_preset",
    "yeban_preset_bypass",
    "get_song_overview",
    "yeban_correct_pitch",
    "yeban_correct_pitch_job",
    "yeban_correct_pitch_notes",
    "yeban_move_track",
    "compare_song_snapshots",
    "yeban_auto_align_tracks",
    "yeban_generate_drum_pattern",
    "yeban_export_logic",
    "yeban_export_als",
    "yeban_render_master_start",
    "yeban_render_master_status",
    "yeban_freeze_track",
    "yeban_unfreeze_track",
];

/// 规范 ID 前缀。
pub const SPEC_ID_PREFIX: &str = "MCP-TOOL-";

/// stdio 活跃工程的会话作用域说明（T-FIX-1101）。
///
/// 独立 `yeban-mcp --stdio` 二进制的活跃工程是**每进程独立持有**的运行态，
/// 不跨进程共享：会话 A `open_project` 成功后，新起的会话 B 直接调用依赖工程的
/// 工具会 `NO_ACTIVE_PROJECT`。追加到依赖活跃工程的工具描述，让客户端在
/// `tools/list` 阶段就能读到这条前置条件，而不是撞到错误才知道。
/// 语义不变（不改会话实现），只补可发现性。
pub const STDIO_SESSION_SCOPE_NOTE: &str = "stdio 活跃工程每进程独立; 新会话先 yeban_open_project";

/// `yeban_midi_input_probe` 的**构建前提标注**（T-FIX-1980）。
///
/// `midi-input` 默认关（ADR-0006 D5 既有裁决，本单不推翻）⇒ 工具仍在注册表里，
/// 但未编译时**执行**会报结构化不可用。把这条前提写进 `tools/list` 描述，让客户端
/// **在调用前**就知道当前构建未必可用，而不是撞到错误才发现、进而误判成硬件冲突
/// 反复重试。语义不变（不改默认关裁决），只补可发现性。
///
/// 与 [`STDIO_SESSION_SCOPE_NOTE`] 同范式：判据以本常量为唯一事实源，防止
/// tools.rs 的 summary 与 `schemas/mcp-tools.schema.json` 的 description 漂移。
pub const MIDI_INPUT_BUILD_FEATURE_NOTE: &str = "buildFeatureRequired: midi-input —— 未编译该 feature 的构建调用回结构化不可用 (errorKind: buildFeatureRequired), ⛔ 不是硬件冲突；官方默认档已含";

/// 契约里的错误码 [MCP-TOOL-001..010]。
///
/// # 契约缺口与它的裁决（ADR-0001 D25）
///
/// 本线第一轮测出来的事实是：schema 的 `ToolResponse.error.code` 只列了 **7** 个值，
/// 而架构 §7.2 的表格逐工具列出的并集是 **16** 个，交集只有 3 个
/// （`PROJECT_LOCKED` / `IO_ERROR` / `PROPOSAL_NOT_FOUND`）—— 也就是 **13 个领域错误码
/// 没有家**，任何一个真实的领域失败都会产出被本 schema 判为非法的 `ToolResponse`。
///
/// 集成者按 **ADR-0001 D25** 把契约修成**联集 20 值**（原有 7 个一个不删，
/// 规范并集一个不缺），缺口因此关闭。本模块随之把 [`ErrorCode::SCHEMA_CONTRACT`]
/// 对齐成那 20 个，判据从"钉住缺口"升级成"实现集合 **==** 契约集合"。
/// 历史缺口清单保留在 `docs/ledger/mcp-core-notes.md` §3.1（作为方法论留痕）。
///
/// 联集里 schema 原有而规范表格未列的 4 个（[`ErrorCode::SCHEMA_ONLY`]）：
/// `ROUTING_CYCLE_DETECTED` / `ENTITY_NOT_FOUND` / `INVALID_PARAMETER_RANGE` /
/// `PERMISSION_DENIED`。其中 `PERMISSION_DENIED` 是 scope 强制的必需码
/// （[`crate::security::Denial`] 的语义），不是冗余。
///
/// [`ErrorCode::NotImplemented`] 是**实现级**错误码，不在任何契约 enum 里：
/// [`crate::dispatch`] 对"尚未接线"这类状况走 JSON-RPC `-32005`，
/// 绝不伪造一个契约里没有的 `ToolResponse.error.code`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErrorCode {
    // ---- 架构 §7.2 的 16 个领域错误码（规范顺序） ----
    /// `PROJECT_LOCKED`：`.yeban.lock` 已被其他进程独占。
    ProjectLocked,
    /// `FILE_NOT_FOUND`：目标工程文件不存在。
    FileNotFound,
    /// `IO_ERROR`：落盘 / 读盘失败。
    IoError,
    /// `DISK_FULL`：磁盘写满。
    DiskFull,
    /// `NO_ACTIVE_PROJECT`：当前没有活跃工程。
    NoActiveProject,
    /// `INVALID_FIELD_SELECTOR`：稀疏视图的字段选择器非法。
    InvalidFieldSelector,
    /// `STYLE_NOT_FOUND`：风格预设不存在。
    StyleNotFound,
    /// `CYCLE_DETECTED`：声部连接产生环路。
    CycleDetected,
    /// `CLIP_NOT_FOUND`：片段不存在。
    ClipNotFound,
    /// `OUT_OF_RANGE`：音域 / 发声数越界。
    OutOfRange,
    /// `TRACK_NOT_FOUND`：音轨不存在。
    TrackNotFound,
    /// `INDEX_OUT_OF_BOUNDS`：宏索引越界。
    IndexOutOfBounds,
    /// `RENDER_FAILED`：离线渲染失败。
    RenderFailed,
    /// `BUSY`：引擎正忙（已有渲染在跑）。
    Busy,
    /// `PROPOSAL_NOT_FOUND`：提案分支不存在。
    ProposalNotFound,
    /// `CONFLICT`：合并冲突。
    Conflict,
    // ---- 4 个 schema 原有、架构 §7.2 表格未列的错误码（ADR-0001 D25 裁决保留） ----
    /// `ROUTING_CYCLE_DETECTED`：schema 里对 `CYCLE_DETECTED` 的另一种写法（同名异形）。
    RoutingCycleDetected,
    /// `ENTITY_NOT_FOUND`：schema 的通用"实体不存在"。
    EntityNotFound,
    /// `INVALID_PARAMETER_RANGE`：schema 的通用"参数越界"。
    InvalidParameterRange,
    /// `PERMISSION_DENIED`：schema 的通用"权限不足"（运行期权限，不是 token/scope）。
    PermissionDenied,
    // ---- 实现级（**不在任何契约 enum 里**） ----
    /// `NOT_IMPLEMENTED`：分发链路已就绪，领域实现尚未接线。
    NotImplemented,
}

impl ErrorCode {
    /// 全部错误码（规范顺序 + schema 独有 + 实现级），共 21 个。
    pub const ALL: [Self; 21] = [
        Self::ProjectLocked,
        Self::FileNotFound,
        Self::IoError,
        Self::DiskFull,
        Self::NoActiveProject,
        Self::InvalidFieldSelector,
        Self::StyleNotFound,
        Self::CycleDetected,
        Self::ClipNotFound,
        Self::OutOfRange,
        Self::TrackNotFound,
        Self::IndexOutOfBounds,
        Self::RenderFailed,
        Self::Busy,
        Self::ProposalNotFound,
        Self::Conflict,
        Self::RoutingCycleDetected,
        Self::EntityNotFound,
        Self::InvalidParameterRange,
        Self::PermissionDenied,
        Self::NotImplemented,
    ];

    /// `schemas/mcp-tools.schema.json` 的 `ToolResponse.error.code` enum
    /// （**联集 20 值**，按 schema 里的字母序；ADR-0001 D25）。
    ///
    /// 判据 `tests/contract.rs::implementation_error_codes_equal_the_contract_enum_exactly`
    /// 要求本常量与契约文件里的 enum **集合完全相等**（双向包含 + 计数）。
    pub const SCHEMA_CONTRACT: [Self; 20] = [
        Self::Busy,
        Self::ClipNotFound,
        Self::Conflict,
        Self::CycleDetected,
        Self::DiskFull,
        Self::EntityNotFound,
        Self::FileNotFound,
        Self::IndexOutOfBounds,
        Self::InvalidFieldSelector,
        Self::InvalidParameterRange,
        Self::IoError,
        Self::NoActiveProject,
        Self::OutOfRange,
        Self::PermissionDenied,
        Self::ProjectLocked,
        Self::ProposalNotFound,
        Self::RenderFailed,
        Self::RoutingCycleDetected,
        Self::StyleNotFound,
        Self::TrackNotFound,
    ];

    /// 契约里的 20 个减去规范表格的 16 个 = **4 个 schema 原有码**
    /// （架构 §7.2 表格未列，但 ADR-0001 D25 裁决保留）。
    pub const SCHEMA_ONLY: [Self; 4] = [
        Self::RoutingCycleDetected,
        Self::EntityNotFound,
        Self::InvalidParameterRange,
        Self::PermissionDenied,
    ];

    /// 架构 §7.2 表格里的 16 个领域错误码（表格顺序）。
    pub const DOCUMENTED_TOOL_CODES: [Self; 16] = [
        Self::ProjectLocked,
        Self::FileNotFound,
        Self::IoError,
        Self::DiskFull,
        Self::NoActiveProject,
        Self::InvalidFieldSelector,
        Self::StyleNotFound,
        Self::CycleDetected,
        Self::ClipNotFound,
        Self::OutOfRange,
        Self::TrackNotFound,
        Self::IndexOutOfBounds,
        Self::RenderFailed,
        Self::Busy,
        Self::ProposalNotFound,
        Self::Conflict,
    ];

    /// 规范字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProjectLocked => "PROJECT_LOCKED",
            Self::FileNotFound => "FILE_NOT_FOUND",
            Self::IoError => "IO_ERROR",
            Self::DiskFull => "DISK_FULL",
            Self::NoActiveProject => "NO_ACTIVE_PROJECT",
            Self::InvalidFieldSelector => "INVALID_FIELD_SELECTOR",
            Self::StyleNotFound => "STYLE_NOT_FOUND",
            Self::CycleDetected => "CYCLE_DETECTED",
            Self::ClipNotFound => "CLIP_NOT_FOUND",
            Self::OutOfRange => "OUT_OF_RANGE",
            Self::TrackNotFound => "TRACK_NOT_FOUND",
            Self::IndexOutOfBounds => "INDEX_OUT_OF_BOUNDS",
            Self::RenderFailed => "RENDER_FAILED",
            Self::Busy => "BUSY",
            Self::ProposalNotFound => "PROPOSAL_NOT_FOUND",
            Self::Conflict => "CONFLICT",
            Self::RoutingCycleDetected => "ROUTING_CYCLE_DETECTED",
            Self::EntityNotFound => "ENTITY_NOT_FOUND",
            Self::InvalidParameterRange => "INVALID_PARAMETER_RANGE",
            Self::PermissionDenied => "PERMISSION_DENIED",
            Self::NotImplemented => "NOT_IMPLEMENTED",
        }
    }

    /// `true` 表示该错误码出现在 schema 的 `ToolResponse.error.code` enum 里。
    #[must_use]
    pub fn is_schema_contract(self) -> bool {
        Self::SCHEMA_CONTRACT.contains(&self)
    }

    /// `true` 表示该错误码在架构 §7.2 的工具表格里被列出。
    #[must_use]
    pub fn is_documented_tool_code(self) -> bool {
        Self::DOCUMENTED_TOOL_CODES.contains(&self)
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 工具的副作用等级（决定 `dryRun` 必须短路掉什么）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideEffect {
    /// 只读：`dryRun` 与真调用在状态上等价（仍然会做参数校验）。
    ReadOnly,
    /// 改变内存中的权威工程状态（Ops Log / 提案分支 / 宏）。
    ProjectState,
    /// ⭐ T-FIX-2003007：改变**会话态** registry（SFZ 乐器 / ARA 绑定），
    /// 不改工程、不落盘、不进提交图谱，但确实是状态变更 ⇒ `dryRun` 必须短路。
    /// 此前把这类工具标成 ReadOnly 会让 `dryRun` 误以为真调用与预览等价。
    SessionState,
    /// 写盘：工程文件、CAS 资产或渲染产物。
    Disk,
    /// 外部副作用：不改工程、不落盘，但在外部服务侧产生状态
    /// （`synthesize_singing` 在 SVS 服务侧建任务）。`dryRun` 必须短路它。
    External,
}

impl SideEffect {
    /// 规范字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::ProjectState => "project-state",
            Self::SessionState => "session-state",
            Self::Disk => "disk",
            Self::External => "external",
        }
    }

    /// `true` 表示 `dryRun` 必须真的短路掉副作用。
    #[must_use]
    pub const fn is_side_effecting(self) -> bool {
        !matches!(self, Self::ReadOnly)
    }
}

/// 一个参数的类型与必填性。
#[derive(Clone, Copy, Debug)]
pub struct ParamSpec {
    /// JSON 属性名（`camelCase`，与规范表格一致）。
    pub name: &'static str,
    /// JSON 类型：`boolean` / `string` / `integer` / `number` / `array` / `object`。
    pub json_type: &'static str,
    /// 是否必填。
    pub required: bool,
    /// `minLength`（**Unicode 码点**计数，JSON Schema 语义）；`None` = 不约束。
    pub min_len: Option<usize>,
    /// `maxLength`（**Unicode 码点**计数，JSON Schema 语义）；`None` = 不约束。
    pub max_len: Option<usize>,
    /// `array` 参数的 item schema 构造器；`None` = 不广播 `items`。
    ///
    /// 用函数指针而不是 `Value`：`ParamSpec` 必须保持 `Copy` + `const`
    /// （注册表是 `const TOOLS`），而 `serde_json::Value` 不能 const 构造。
    /// 目前只有 `yeban_edit_notes` 的 `ops` 用它（[`crate::op_schema::ops_items`]）。
    pub items: Option<fn() -> Value>,
    /// `string` 参数的合法值枚举构造器；`None` = 不广播 `enum`。
    ///
    /// 同样用函数指针（不是 `Value`）以保持 `ParamSpec: Copy + const`；
    /// 清单在调用时从单一真相生成，⛔ 不在注册表里手抄。
    pub enum_values: Option<fn() -> Vec<String>>,
    /// 额外的 JSON Schema 广播构造器（object 的 `properties`/`required`、array 的
    /// `items`/`maxItems` 等）；`None` = 不广播。
    ///
    /// 同样用函数指针（不是 `Value`）以保持 `ParamSpec: Copy + const`；
    /// 约束在调用时由单一真相生成，⛔ 不在注册表里手抄。
    pub extra_schema: Option<fn() -> Value>,
    /// 可接受的**兼容别名**（JSON 属性名）；空 = 无别名。
    ///
    /// 别名在解析后会规范成 [`Self::name`]，领域层只读规范名；
    /// `tools/list` 会把别名作为兼容属性广播出去，静态契约同步。
    pub aliases: &'static [&'static str],
    /// 规范语义。
    pub doc: &'static str,
}

impl ParamSpec {
    /// 该 JSON 值是否符合本参数声明的类型。
    #[must_use]
    pub fn accepts(&self, value: &Value) -> bool {
        match self.json_type {
            "boolean" => value.is_boolean(),
            "string" => value.is_string(),
            "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
            "number" => value.is_number(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            // T-FIX-1732：写侧同时接受 `"N/D"` 文本与 query 回读的对象形状。
            "string|object" => value.is_string() || value.is_object(),
            _ => false,
        }
    }
}

/// 所有工具共有的两个参数 [MCP-TOOL-001..010, 架构 §7.2 前言]。
pub const COMMON_PARAMS: [ParamSpec; 2] = [
    ParamSpec {
        name: DRY_RUN_PARAM,
        json_type: "boolean",
        required: false,
        min_len: None,
        max_len: None,
        items: None,
        enum_values: None,
        extra_schema: None,
        aliases: &[],
        doc: "只读模拟：只校验参数/领域合法性，不改状态",
    },
    ParamSpec {
        name: IDEMPOTENCY_KEY_PARAM,
        json_type: "string",
        required: false,
        // D46 收口（实现侧）：契约 `schemas/mcp-tools.schema.json` 写着
        // `maxLength: 256` ⇒ 工具面**必须真的拒**，否则"契约说有界、实现无界"
        // 就是 R142 的"静默永不生效"。以 Unicode 码点计数（JSON Schema 语义）。
        min_len: None,
        max_len: Some(256),
        items: None,
        enum_values: None,
        extra_schema: None,
        aliases: &[],
        doc: "幂等键：同键重放回首次缓存（`replayed:true`）；空串=未提供；作用域=工具名+键。",
    },
];

/// 一个工具的全部规范信息。
#[derive(Clone, Copy, Debug)]
pub struct ToolSpec {
    /// 规范 ID（`MCP-TOOL-001` … `MCP-TOOL-010`）。
    pub spec_id: &'static str,
    /// 工具名（`yeban_*`）。
    pub name: &'static str,
    /// 分发延迟类别（T-FIX-2006632：查询类 / 编辑类 / 长任务类），
    /// 决定分位预算；只用于计时台账，不进 `tools/list` 响应。
    pub category: ToolCategory,
    /// 领域语义一句话。
    pub summary: &'static str,
    /// 调用该工具需要的作用域 [ARCH-SEC-002]。
    pub scope: Scope,
    /// 副作用等级。
    pub side_effect: SideEffect,
    /// 工具**特有**参数（公共的 `dryRun` / `idempotencyKey` 由 [`ToolSpec::all_params`] 追加）。
    pub params: &'static [ParamSpec],
    /// 规范表格里列出的错误码。
    pub errors: &'static [ErrorCode],
}

impl ToolSpec {
    /// 公共参数 + 工具特有参数（顺序稳定：公共在前）。
    #[must_use]
    pub fn all_params(&self) -> Vec<&'static ParamSpec> {
        COMMON_PARAMS.iter().chain(self.params.iter()).collect()
    }

    /// 按名查找参数。
    #[must_use]
    pub fn param(&self, name: &str) -> Option<&'static ParamSpec> {
        self.all_params().into_iter().find(|spec| spec.name == name)
    }

    /// 必填参数清单。
    #[must_use]
    pub fn required_params(&self) -> Vec<&'static ParamSpec> {
        self.all_params()
            .into_iter()
            .filter(|spec| spec.required)
            .collect()
    }

    /// 校验实参（**纯函数**，`dryRun` 与真调用共用同一条校验）。
    ///
    /// 规则：
    ///
    /// 1. 必填参数必须存在且类型正确；
    /// 2. 可选参数若存在，类型必须正确；
    /// 3. 未知参数被拒绝（`_` 前缀的 MCP 保留键除外）—— 静默忽略拼错的参数
    ///    会让 Agent 以为自己的意图生效了。
    ///
    /// # Errors
    ///
    /// 违反上述任一条。
    pub fn validate_arguments(&self, arguments: &Map<String, Value>) -> Result<(), ToolCallError> {
        let specs = self.all_params();
        for spec in &specs {
            match arguments.get(spec.name) {
                Some(value) => {
                    if !spec.accepts(value) {
                        return Err(ToolCallError::InvalidParam {
                            name: spec.name.to_owned(),
                            expected: spec.json_type,
                        });
                    }
                    // D46：长度约束必须**真的执行**（契约里写着就必须成立）。
                    if spec.json_type == "string"
                        && let Some(text) = value.as_str()
                    {
                        let length = text.chars().count();
                        if spec.min_len.is_some_and(|min| length < min)
                            || spec.max_len.is_some_and(|max| length > max)
                        {
                            return Err(ToolCallError::ParamLengthOutOfRange {
                                name: spec.name.to_owned(),
                                min: spec.min_len,
                                max: spec.max_len,
                            });
                        }
                    }
                }
                None if spec.required => {
                    // T-FIX-709: `placement.add` 自带的 `trackId` 与顶层同权 ——
                    // 只有它给了目标轨时，顶层 `trackId` 才可以省略。
                    if spec.name == "trackId" && placement_carries_its_own_track(arguments) {
                        continue;
                    }
                    return Err(ToolCallError::MissingParam {
                        name: spec.name.to_owned(),
                    });
                }
                None => {}
            }
        }
        for key in arguments.keys() {
            if key.starts_with('_') {
                continue;
            }
            if !specs.iter().any(|spec| spec.name == key) {
                return Err(ToolCallError::UnknownParam { name: key.clone() });
            }
        }
        Ok(())
    }
}

/// `arguments` 的 `placement.add` 是否自带目标轨（T-FIX-709）。
///
/// 只有 `kind` 缺省或等于 `add`、且 `placement.trackId` 在场时才成立：`move` /
/// `remove` 的 `trackId` 属于本形态不适用，不能拿来豁免顶层实参。
fn placement_carries_its_own_track(arguments: &Map<String, Value>) -> bool {
    arguments
        .get("placement")
        .and_then(Value::as_object)
        .is_some_and(|object| {
            let kind = object.get("kind").and_then(Value::as_str).unwrap_or("add");
            kind == "add" && object.get("trackId").is_some()
        })
}

/// 参数概要的简写构造（保持注册表可读）。
const fn param(
    name: &'static str,
    json_type: &'static str,
    required: bool,
    doc: &'static str,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type,
        required,
        min_len: None,
        max_len: None,
        items: None,
        enum_values: None,
        extra_schema: None,
        aliases: &[],
        doc,
    }
}

/// 带**长度约束**的参数（`minLength` / `maxLength`，Unicode 码点计数）。
///
/// 为什么需要它：契约（`schemas/mcp-tools.schema.json`）是唯一权威定义，
/// 但它自己**不会**执行任何东西 —— 实现侧不照着做，约束就是 R142 说的
/// "静默永不生效"（第五批实测：schema 改完，64 KiB 的幂等键**照样**被接受）。
const fn bounded_param(
    name: &'static str,
    json_type: &'static str,
    required: bool,
    doc: &'static str,
    min_len: Option<usize>,
    max_len: Option<usize>,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type,
        required,
        min_len,
        max_len,
        items: None,
        enum_values: None,
        extra_schema: None,
        aliases: &[],
        doc,
    }
}

/// `array` 参数，带一个**广播给 `tools/list` 的 item schema**。
///
/// 为什么需要它（#156）：`yeban_edit_notes` 的 `ops` 此前只声明
/// `{"type": "array"}` ⇒ 外部 Agent 只能靠一段长 description 猜 op 形状与
/// 效果器参数名。item schema 由 [`crate::op_schema::ops_items`] 生成
/// （每个 kind 一个 `oneOf` 分支，`insertDevice.device.params.items` 里是
/// 效果器参数契约）。
const fn array_param(
    name: &'static str,
    required: bool,
    doc: &'static str,
    items: fn() -> Value,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type: "array",
        required,
        min_len: None,
        max_len: None,
        items: Some(items),
        enum_values: None,
        extra_schema: None,
        aliases: &[],
        doc,
    }
}

/// `array` 参数，带 item schema 与数组级约束广播（如 `minItems`）。
///
/// 与 `array_param` 同款函数指针做法，保持 `ParamSpec: Copy + const`。
/// 数组级约束不能走 `min_len`（那条只映射 `minLength`，是字符串语义）；
/// 它们走 [`ParamSpec::extra_schema`]，由 `input_schema()` 原样并入广播。
const fn array_param_extra(
    name: &'static str,
    required: bool,
    doc: &'static str,
    items: fn() -> Value,
    extra_schema: fn() -> Value,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type: "array",
        required,
        min_len: None,
        max_len: None,
        items: Some(items),
        enum_values: None,
        extra_schema: Some(extra_schema),
        aliases: &[],
        doc,
    }
}

/// `string` 参数：合法值由单一真相在调用时生成，广播成 JSON Schema 的 `enum`。
///
/// 这里**只**加 schema 广播，⛔ 不动 `validate_arguments`：未知值仍由领域层
/// 给出 `STYLE_NOT_FOUND`（含完整清单），"合法值生成路径逐字节不变"。
const fn enum_param(
    name: &'static str,
    required: bool,
    doc: &'static str,
    enum_values: fn() -> Vec<String>,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type: "string",
        required,
        min_len: None,
        max_len: None,
        items: None,
        enum_values: Some(enum_values),
        extra_schema: None,
        aliases: &[],
        doc,
    }
}

/// 带**长度上界**且有合法值枚举的 `string` 参数（`enum_param` + `max_len`）。
///
/// T-FIX-2003068：`stylePreset` 既走单一真相的 `enum` 广播，也在长度维有界 ——
/// 枚举约束由领域层 `STYLE_NOT_FOUND` 判定，长度上界由 [`ParamSpec::max_len`]
/// 在契约层（`validate_arguments`）判定，两者互不覆盖。
const fn enum_bounded_param(
    name: &'static str,
    required: bool,
    doc: &'static str,
    enum_values: fn() -> Vec<String>,
    min_len: Option<usize>,
    max_len: Option<usize>,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type: "string",
        required,
        min_len,
        max_len,
        items: None,
        enum_values: Some(enum_values),
        extra_schema: None,
        aliases: &[],
        doc,
    }
}

/// 带额外 JSON Schema 广播的参数（object 嵌套约束 / array items+maxItems）。
/// 与 `array_param` / `enum_param` 同款函数指针做法，保持 `ParamSpec: Copy + const`。
const fn schema_param(
    name: &'static str,
    json_type: &'static str,
    required: bool,
    doc: &'static str,
    extra_schema: fn() -> Value,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type,
        required,
        min_len: None,
        max_len: None,
        items: None,
        enum_values: None,
        extra_schema: Some(extra_schema),
        aliases: &[],
        doc,
    }
}

/// 带**兼容别名**的字符串参数（别名在解析后规范成 `name`）。
const fn aliased_param(
    name: &'static str,
    required: bool,
    doc: &'static str,
    aliases: &'static [&'static str],
) -> ParamSpec {
    ParamSpec {
        name,
        json_type: "string",
        required,
        min_len: None,
        max_len: None,
        items: None,
        enum_values: None,
        extra_schema: None,
        aliases,
        doc,
    }
}

/// `stylePreset` 的完整合法值集合 —— **直接**由 theory 的 `GenreLibrary::ids`
/// 生成，与 `STYLE_NOT_FOUND` 的 `data.availablePresets` 同源同一条。
#[must_use]
pub fn style_preset_enum() -> Vec<String> {
    yeban_theory::genre::GenreLibrary::ids()
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// `yeban_render_master.format` 的完整合法值集合 —— **直接**取自
/// `domain::render::FORMATS`（领域层唯一事实源），供 `tools/list` 的 `enum`
/// 与缺参 `nextStep` 的首个合法值共用。
#[must_use]
pub fn render_master_formats() -> Vec<String> {
    crate::domain::render::FORMATS
        .iter()
        .map(|value| (*value).to_owned())
        .collect()
}

/// `yeban_list_proposals.kind` 的完整合法值集合 —— **直接**取自
/// `domain::proposal::PROPOSAL_KINDS`（提案类别的唯一事实源：恢复白名单、
/// 清单筛选与生产者常量都查它），供 `tools/list` 的 `enum` 与契约
/// `schemas/mcp-tools.schema.json` 的 `enum` 共用。
///
/// T-FIX-2005430：此前契约手抄了 `section` / `notes` / `macro` 三个值，而实现侧
/// 已有 8 类（`plugin` / `preset` / `move_track` / `generate_drum_pattern` /
/// `otcp-correct` 只写在领域层）⇒ 外部 agent 按契约写 `kind:"preset"` 会被契约
/// 判非法、按实现写又读不到广播。现在两侧同源，判据见
/// `tests/contract.rs::list_proposals_kind_enum_equals_the_implementation_table`。
#[must_use]
pub fn proposal_kind_enum() -> Vec<String> {
    crate::domain::proposal::PROPOSAL_KINDS
        .iter()
        .map(|value| (*value).to_owned())
        .collect()
}

/// `get_song_overview.resolution` 的完整合法值集合 —— **直接**由
/// `domain::song_overview::Resolution::ALL` 生成（与 `plan_song_overview` 的
/// 接受值同一张表），供 `tools/list` 的 `enum` 与契约
/// `schemas/mcp-tools.schema.json` 的 `enum` 共用（T-FIX-2005431）。
#[must_use]
pub fn song_overview_resolutions() -> Vec<String> {
    crate::domain::song_overview::Resolution::ALL
        .iter()
        .map(|value| value.as_str().to_owned())
        .collect()
}

/// `get_song_overview.profile` 的完整合法值集合 —— **直接**由
/// `domain::song_overview::Profile::ALL` 生成（与 `Profile::from_name` 的
/// 接受值同一张表），供 `tools/list` 的 `enum` 与契约的 `enum` 共用（T-FIX-2005431）。
#[must_use]
pub fn song_overview_profiles() -> Vec<String> {
    crate::domain::song_overview::Profile::ALL
        .iter()
        .map(|value| value.as_str().to_owned())
        .collect()
}

/// `get_song_overview.format` 的完整合法值集合 —— **直接**由
/// `domain::song_overview::OverviewFormat::ALL` 生成（与 `plan_song_overview` 的
/// 接受值同一张表），供 `tools/list` 的 `enum` 与契约的 `enum` 共用（T-FIX-2005431）。
#[must_use]
pub fn song_overview_formats() -> Vec<String> {
    crate::domain::song_overview::OverviewFormat::ALL
        .iter()
        .map(|value| value.as_str().to_owned())
        .collect()
}

/// `yeban_correct_pitch.scale` 的完整合法值集合 —— **直接**由
/// `yeban_otcp::VALID_SCALES` 生成（与 `domain::otcp::validate_scale` 的
/// 接受值同一张表），供 `tools/list` 的 `enum` 与契约的 `enum` 共用（T-FIX-2005431）。
#[must_use]
pub fn correct_pitch_scales() -> Vec<String> {
    yeban_otcp::VALID_SCALES
        .iter()
        .map(|value| (*value).to_owned())
        .collect()
}

/// `yeban_correct_pitch.mode` 的完整合法值集合 —— **直接**由
/// `domain::otcp::CORRECT_PITCH_MODES` 生成（与 `validate_mode` 的
/// 接受值同一张表），供 `tools/list` 的 `enum` 与契约的 `enum` 共用（T-FIX-2005431）。
#[must_use]
pub fn correct_pitch_modes() -> Vec<String> {
    crate::domain::otcp::CORRECT_PITCH_MODES
        .iter()
        .map(|value| (*value).to_owned())
        .collect()
}

/// `yeban_record_wav.sampleRate` 的完整合法值集合（整数 enum）—— **直接**由
/// `yeban_model::SampleRate::ALL` 生成（与 `domain::record_wav` 的校验同一张表），
/// 供 `tools/list` 的 `enum` 与契约的 `enum` 共用（T-FIX-2005431）。
/// 整数 enum 走 `extra_schema` 广播（`enum_values` 只支持 string）。
#[must_use]
pub fn sample_rate_enum_schema() -> Value {
    serde_json::json!({
        "enum": yeban_model::SampleRate::ALL
            .iter()
            .map(|rate| rate.hz())
            .collect::<Vec<u32>>(),
    })
}

/// `beatGrouping` 的 item schema（`ADR-0046` D5）：逐项 = 该组的拍数，正整数。
///
/// ⛔ 写 `maximum`、⛔ 写数组级 `maxItems`：两者的上界都是**该拍号的拍数**
/// （`felt_beats_per_bar(meter)`），写死会对窄拍号报出"契约说能、本层拒"的矛盾。
#[must_use]
pub fn beat_grouping_items() -> Value {
    serde_json::json!({ "type": "integer", "minimum": 1 })
}

/// `beatGrouping` 的数组级约束广播（`ADR-0046` D5）：空表在任何拍号上都
/// 不合法 ⇒ `minItems: 1` 必须由注册表发出，与契约两面同源（审计 340 A30）。
///
/// ⛔ 写数组级 `maxItems`：组数的上界是该拍号的拍数，写死会对窄拍号报出
/// "契约说能、本层拒"的矛盾（与 `items` 的 `maximum` 同一条纪律）。
#[must_use]
pub fn beat_grouping_extra_schema() -> Value {
    serde_json::json!({ "minItems": 1 })
}

/// `materialClipIds`/`partTracks` 这类**身份数组**的 item schema
/// （审计 `N2`/`N9`）：逐项 = 实体身份（26 字符 ULID 字符串）。
/// ⛔ 写数组级 `minItems`/`maxItems` —— 合法长度是**该流派的声部数**
/// （3 或 4），写死会对另一档声部数报出"契约说能、本层拒"的矛盾
/// （与 `beatGrouping` 的纪律同一条）。
#[must_use]
pub fn entity_id_items() -> Value {
    serde_json::json!({ "type": "string" })
}

/// `paths` 这类**自由字符串数组**的 item schema：逐项 = 一条文件系统路径
/// （⛔ 不是实体身份，别复用 `entity_id_items` —— 那名字会让人以为逐项是 ULID）。
#[must_use]
pub fn string_items() -> Value {
    serde_json::json!({ "type": "string" })
}

/// `yeban_render_master` 与 `yeban_render_master_start` 共用的参数表（同一份声明，
/// 两条工具的参数语义不可能漂移；`sampleRate` 可选、缺省 = 工程采样率）。
const RENDER_MASTER_PARAMS: &[ParamSpec] = &[
    enum_param(
        "format",
        true,
        "**必填**：输出容器/编码，合法值 `wav` / `rf64` / `bw64` / `mp3` / `ogg`；建议 `wav`（PCM 24-bit，兼容性最好）。**没有缺省值**，必须显式给出；缺参错误会给出可直接照抄的合法值。",
        render_master_formats,
    ),
    param(
        "sampleRate",
        "integer",
        false,
        "输出采样率 (Hz); 缺省 = 工程采样率 (`audio_config.sample_rate`), 原样导出不必给、也不重采样; 显式给出且与工程不一致时由 rubato sinc 重采样 (ARCH-DSP-002); 非法值 (非正/非有限/超范围) 仍显式拒绝",
    ),
    param(
        "normalize",
        "boolean",
        false,
        "是否做峰值归一化 (目标满量程)",
    ),
    param(
        "targetLufs",
        "number",
        false,
        "响度目标 (LUFS, ITU-R BS.1770-4 门限积分; 闭区间 [−70, 0])。给了就**施加增益**去够它: 与 CLI `--loudness-target` 同一份伺服 (增益 = 目标 − 实测, 真峰值上限 −1.0 dBTP), 施加后按 ±0.5 LU 容差复测判定; 结果在 `data.loudness`。已达标时增益恒为 0、产物逐字节不变。施加后仍未达标 ⇒ `RENDER_FAILED`。不给则只报实测读数。先降 crest 再补增益见 `masteringClipper`",
    ),
    param(
        "masteringClipper",
        "object",
        false,
        "软削波段: 只与 `targetLufs` 同给时生效 (单独给 ⇒ `INVALID_PARAMETER_RANGE`)。流程 = clipper 先降 crest → 增益伺服补剩余增益 → 真峰值上限 −1.0 dBTP 兜底。子键全可选: `driveDb` [0, 24] 缺省 6 / `ceilingDb` [−6, 0] 缺省 −1 / `kneeDb` [0, 6] 缺省 3 / `mix` [0, 1] 缺省 1 (mix<1 时干声绕过削波器, `targetLufs` 可能到不了 —— 可达上限见 `data.loudness.reachableIntegratedLufs`) / `oversample` 1|2|4|8 缺省 4。未知子键/非数字/越界 ⇒ `INVALID_PARAMETER_RANGE` 并点名子键",
    ),
    bounded_param(
        "path",
        "string",
        false,
        "输出路径; 缺省为 <工程文件 stem>.master.<format> (与工程同目录)",
        None,
        Some(1024),
    ),
    param(
        "frames",
        "integer",
        false,
        "显式总帧数 (整数, 1..=172800000)。缺省 = 按工程末端推导。用途: 与 CLI `--export-wav --wav-frames` 的帧数逐帧对齐。与 `durationSeconds` 二选一: 同给必须指向同一个帧数, 否则 `INVALID_PARAMETER_RANGE`。大于工程末端 ⇒ 末尾补静音; 小于 ⇒ 裁掉末端",
    ),
    param(
        "durationSeconds",
        "number",
        false,
        "显式总时长 (秒, 有限且 > 0)。帧数 = round(秒 × sampleRate) (请求的采样率, ⛔ 不是工程采样率)。与 `frames` 二选一 (同给必须一致); 换算后 0 帧或超过 172800000 帧 ⇒ 显式拒绝",
    ),
    param(
        "startTick",
        "integer",
        false,
        "部分渲染区间起点 (tick, ≥ 0, 左闭)。与 `endTick` 一起圈定区间: 真区间渲染 (只按区间编译、音源 seek 到起点起渲, ⛔ 不是先渲全程再切)。跨起点的音符由引擎音源预滚追补; 起点前已结束内容的尾音不带入。缺省 = 工程起点; 只给一端时另一端取工程首/尾。统计与 `targetLufs` 只算区间。负数/小数/`startTick >= endTick`/与 `contributions` 同给 ⇒ `INVALID_PARAMETER_RANGE`; 换算成帧后为空或超出工程总长 ⇒ `RENDER_FAILED`",
    ),
    param(
        "endTick",
        "integer",
        false,
        "部分渲染区间终点 (tick, ≥ 0, 右开)。语义与校验见 `startTick`; 缺省 = 本次全程渲染的末端",
    ),
    param(
        "contributions",
        "boolean",
        false,
        "逐轨贡献读数: 缺省 false = 不额外渲染 (`data.contributions` 不出现, 写盘字节不变)。true = 对每条非 master 轨各渲染一次\"只静音该轨\", 在 `data.contributions[]` 报 `{trackId, name, alreadyMuted, deltaRmsDbfs, deltaPeakDbfs}` (两次未归一化母带逐样本差的 RMS/峰值; 无差异或渲染前已静音 ⇒ null)。成本 = 1 + 未静音轨数次额外渲染。与 `startTick`/`endTick` 同给 ⇒ `INVALID_PARAMETER_RANGE`",
    ),
    param(
        "threads",
        "integer",
        false,
        "审评 2026-10-31（P1-1）: 显式渲染线程数（正整数）。缺省 = 多线程默认路径（可用并行度；Nightfall v1）。给了就透传给渲染器；输出与单线程逐字节相同（固定顺序汇聚，与线程数无关）。0 / 负数 / 非整数 ⇒ INVALID_PARAMETER_RANGE。`data.request.threads` 回显请求值（缺省为 null）",
    ),
    param(
        "maxSampleFiles",
        "integer",
        false,
        "每条采样器轨最多读多少个**不同**样本文件 (去重后); 缺省 1024, `0` = 不限。与 `yeban_load_sfz` 的同名上限同一份解析实现与缺省值。逐轨记账 (已解码 PCM 跨轨共享)。截断如实进 `data.sources[].sampler` 的记账字段, 预算在 `data.request.sampleLimits` 回显",
    ),
    param(
        "maxSampleFrames",
        "integer",
        false,
        "每条采样器轨最多读入多少帧 (合计, 按解码后规模算); 缺省 134217728, `0` = 不限。缺省取 2^27: 过单文件字节门的文件必过本门, 本门只约束同轨多文件合计。采样器轨没有正弦回退: 被本门截断的音区就是数字静音, 截断如实记账在 `data.sources[].sampler`。逐轨记账; 已解码 PCM 由一次渲染内的共享池复用",
    ),
    param(
        "adm",
        "object",
        false,
        "**仅 BW64**：ADM 元数据块对象，子键全可选 `axml` / `bxml` / `sxml` / `chna`，值为原样负载的非空字符串。给出任一块时 `format` 必须是 `bw64`（否则 `INVALID_PARAMETER_RANGE`）。四个块都缺省 ⇒ 不写任何 ADM chunk，`data.admChunks` 为空且 `data.admNote` 明说未写；给了就按 BS.2088 顺序 axml → bxml → sxml → chna 写在 bext/data 之前，`data.admChunks` 逐一列出",
    ),
];

/// 五十个工具，**规范顺序**（`MCP-TOOL-001..010` 在前，D45/D46 及后续的扩展在后）。
pub const TOOLS: [ToolSpec; TOOL_COUNT] = [
    ToolSpec {
        spec_id: "MCP-TOOL-001",
        name: "yeban_open_project",
        category: ToolCategory::Edit,
        summary: concat!(
            "校验排他锁并打开指定 `.yeban` 工程; `sample` 可打开内置样本的可写副本; `create:true` 时从零建一个可渲染的工程 (主总线在路由图里)",
            " stdio 活跃工程每进程独立; 新会话先 yeban_open_project"
        ),
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            bounded_param(
                "path",
                "string",
                false,
                "工程文件路径 (打开已有容器时必填; 给 `sample` 时可省略, 此时落到临时目录的唯一新文件并回填实际路径)",
                None,
                Some(1024),
            ),
            param(
                "readOnly",
                "boolean",
                false,
                "以只读方式打开 (不取写锁); 与 `sample` 同给 ⇒ `INVALID_PARAMETER_RANGE` (样本总是打开为可写副本)",
            ),
            param(
                "sample",
                "string",
                false,
                "打开内置样本为**可写副本**: `default` (6 轨演示夹具), `filled` (丰富样本), `empty` (空工程 + 主总线); `demo` 是 `default` 的别名。与 `path` 同给 ⇒ 物化到该新路径; 不给 `path` ⇒ 物化到临时目录的唯一新文件 (回执 `path` 报明实际路径), 该临时副本在 `yeban_close_project` 时自动回收; 要保留请用 `yeban_save_project` 另存。未知名字 ⇒ `INVALID_PARAMETER_RANGE` 并回传 `available` 列表; 目标已存在 ⇒ `CONFLICT`, 绝不覆盖",
            ),
            // `create` 与它的三个伙伴是本线新增的**可选**实参（缺省 = 逐字节等于旧行为）。
            //
            // 为什么扩 `yeban_open_project` 而不新增工具：建工程需要的三样东西
            // （路径、`.yeban.lock` 协议、"打开后成为活跃工程"）这个工具已经全有；
            // 新增工具会动 `TOOL_COUNT`、契约的 `name.enum` 与台账的计数
            // （`ADR-0001` D46：先扩参数，确实不合适才新增）。
            //
            // 主总线身份**不是**任何 `Op` 的载荷（模型 `Op` 全集没有写
            // `master_bus_track_id` 的变体，见 `domain/project_create.rs` 模块头的逐条证据），
            // 因此模板文档由本工具定型，内容改动仍走 `Op`。
            param(
                "create",
                "boolean",
                false,
                "从零新建工程 (默认 false = 打开已存在的容器)。缺省创建主总线、MIDI 轨 `Track 1`（−12 dB）和一小节的四音 `Motif`。创建回执的 `data.seed.seedTracks[]` 与 `data.seed.seedClips[]` 列出实际创建的轨道与片段。目标路径已存在 ⇒ `CONFLICT`, 绝不静默覆盖; 与 `readOnly:true` 同给 ⇒ `INVALID_PARAMETER_RANGE`; 不给它时再给 `title`/`bpm`/`timeSignature`/`seed` 里任何一个 ⇒ `INVALID_PARAMETER_RANGE` (`createOnlyParameter`, 绝不静默丢弃)",
            ),
            bounded_param(
                "title",
                "string",
                false,
                "`create:true` 时的工程标题 (缺省 `Untitled`)",
                None,
                Some(200),
            ),
            param(
                "bpm",
                "number",
                false,
                "`create:true` 时的速度 (BPM, 模型区间 20..=999; 缺省 120)",
            ),
            // `timeSignature` 是**可选**实参（缺省 = 模型默认 `4/4` = 逐字节等于旧行为）。
            //
            // 为什么必须有一条通路：`YebanProjectV1::time_signature` 是模型层一等字段，
            // 且已经被四个地方消费 —— 本 crate 的 `section_build::ticks_per_bar`
            // (配器段落长度)、`export_midi` (SMF 的拍号元事件)、`engine_state` (会话读数)、
            // 以及宿主的 小节/时间码 投影。但模型 `Op` 全集里**没有**写它的变体，
            // 因此模板层 (本工具) 是唯一的落点：接线之前，工具面建出来的工程恒为 `4/4`,
            // 也就是说 `propose_section` 的 `bars`、SMF 的拍号与界面时间码都按一个
            // 谁也设不了的值走。
            schema_param(
                "timeSignature",
                "string|object",
                false,
                "`create:true` 时的拍号; **写侧接受两种等价形状**: \"N/D\" 文本 (例 \"3/4\"、\"6/8\") 或对象 {\"numerator\":3,\"denominator\":4} (即 `yeban_query_project` 的回读形状, 可原样写回); 缺省 4/4。**读侧**恒为对象 {\"numerator\":N,\"denominator\":D}。取值由模型层 `TimeSignature::validate` 判决: 分子 1..=32, 分母 ∈ {1,2,4,8,16,32}; 形状错误 (含对象缺键/未知键/非整数) ⇒ `INVALID_PARAMETER_RANGE` 并给可照抄示例; 取值越界 ⇒ `OUT_OF_RANGE`。不给 `create` 时给它 ⇒ `INVALID_PARAMETER_RANGE` (`createOnlyParameter`)",
                ToolSpec::time_signature_schema,
            ),
            param(
                "seed",
                "object",
                false,
                "`create:true` 内容不是随机种子; `melodySeed`/`harmonySeed`: `{trackCount: 0..=8, clipName: string, notes: [{pitch: 0..=127, durationTicks: >=1}]}`。`trackCount: 0` 只建 Master 轨与路由节点（空工程；不建种子轨、Motif 片段与摆放；`renderReady=false`）；`trackCount: 0` 时给 `sampler` 响亮拒绝（无种子轨可绑）。`trackCount: N` 给每条新建 MIDI 轨各配独立种子片段+摆放（显式 `notes: []` 时只建轨道，`data.seed.seedClips` 为空数组）；`sampler` 是 SFZ 路径，**只绑第一条种子轨**（Track 1；trackCount>1 时其余轨不绑，不静默全绑）；缺省不绑。缺省 = MIDI 轨 `Track 1`（−12 dB）+ 四音 `Motif` + 一小节摆放（立即可渲染）。计数：`trackCount` 只数非 Master 轨；query 的 `project` 保留原始 `tracks` 并另给 `nonMasterTrackCount`",
            ),
        ],
        // `CONFLICT` 是 `ADR-0001` D25 的 20 值联集与 §7.2 表格里都有的既有码,
        // 用于"目标路径已存在, 拒绝新建覆盖"。**没有**发明新错误码。
        errors: &[
            ErrorCode::ProjectLocked,
            ErrorCode::FileNotFound,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-002",
        name: "yeban_save_project",
        category: ToolCategory::Edit,
        summary: concat!(
            "将内存权威状态与 CAS 资产原子刷盘",
            " stdio 活跃工程每进程独立; 新会话先 yeban_open_project"
        ),
        scope: Scope::AppSave,
        side_effect: SideEffect::Disk,
        params: &[
            param("force", "boolean", false, "忽略未保存标记强制落盘"),
            bounded_param(
                "path",
                "string",
                false,
                "可选**另存为**目标: 给一个与活跃工程不同的新路径时, 内容写到该文件并把活跃工程切换过去 (后续保存落新文件); 目标已存在 ⇒ `CONFLICT`。只读工程不给 `path` 会被拒, 错误 hint 指向本参数",
                None,
                Some(1024),
            ),
            param(
                "includeUserPresets",
                "boolean",
                false,
                "导出时是否带出用户预制（设计稿 §5；缺省 true = 物化进包，条目名 `presets/user/<id>.json`，一律 stored；false = 不内嵌，接收方打开缺用户预制会响亮报错）。收据 `embeddedPresets` 如实报内嵌预制数、字节数与本取值",
            ),
        ],
        errors: &[ErrorCode::IoError, ErrorCode::DiskFull],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-003",
        name: "yeban_close_project",
        category: ToolCategory::Edit,
        summary: "释放当前工程与 `.yeban.lock`；saveFirst:true（缺省）时先保存，\
                  saveFirst:false 时不保存并丢弃未保存编辑（回执会响亮警告）",
        scope: Scope::AppSave,
        side_effect: SideEffect::ProjectState,
        params: &[param("saveFirst", "boolean", false, "关闭前先保存")],
        errors: &[ErrorCode::NoActiveProject],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-004",
        name: "yeban_query_project",
        category: ToolCategory::Query,
        summary: concat!(
            "分页拉取工程稀疏视图（clip_pool 默认只给摘要；全量音符需显式字段 clip_pool.full），防止海量音符撑爆 Agent 上下文",
            "；顶层 `historyCommits` 是工程级提交数，与 `commitModel`（只描述本次调用）分工不同",
            " stdio 活跃工程每进程独立; 新会话先 yeban_open_project"
        ),
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            param("limit", "integer", false, "分页大小"),
            param("offset", "integer", false, "分页偏移"),
            // `#177` 坑⑩：`fields` 此前只声明 `{"type":"array"}` ⇒ 合法字段名**无从
            // 得知**（只能靠猜，猜错一律 `INVALID_FIELD_SELECTOR`）。`items` 的 `enum`
            // 直接引用解析器的白名单 `crate::domain::view::SELECTORS`（⛔ 不手抄第二份
            // 清单），因此"白名单增删了而广播没跟上"在结构上不可能发生。
            array_param(
                "fields",
                false,
                "字段选择器 (稀疏视图): 元素必须**恰好**是 `items.enum` 里的一个名字 (白名单 = 解析器的 `SELECTORS`; 不在里面 ⇒ `INVALID_FIELD_SELECTOR`, 带 `availableSelectors`)。去重、保序; 缺省 = 稀疏顶层视图 (`clip_pool` 只给摘要; 全量音符需显式 `clip_pool.full`)",
                crate::domain::view::selector_items,
            ),
        ],
        errors: &[ErrorCode::InvalidFieldSelector],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-005",
        name: "yeban_propose_section",
        category: ToolCategory::Edit,
        summary: "在隔离分支 `ai/proposal-{ulid}` 创建章节配器骨架与声部连接 (材料来源: 工程片段池或乐理生成)。本工具没有裸 `seed`：旋律/和声随机性分别由 `melodySeed`/`harmonySeed` 驱动，同参数+同种子可重现（`yeban_open_project` 的 `seed` 是创建内容对象，不是生成种子）",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            bounded_param(
                "sectionName",
                "string",
                true,
                "章节名 (非空; 用于提案分支内的章节标识)",
                None,
                Some(200),
            ),
            enum_bounded_param(
                "stylePreset",
                true,
                "风格预设: 合法值见本参数的 enum 数组（来源 yeban-theory::genre::GenreLibrary::ids，总数口径 = enum 数组长度 = GenreLibrary::ids() 的条目数；未知值仍由领域层 STYLE_NOT_FOUND 给出同源清单）",
                style_preset_enum,
                None,
                Some(200),
            ),
            param(
                "bars",
                "integer",
                true,
                "小节数 (正整数; 越界 → `OUT_OF_RANGE`)",
            ),
            bounded_param("scale", "string", false, "音阶", None, Some(200)),
            param(
                "materialSource",
                "string",
                false,
                "材料来源 [ADR-0016]: \"project\" (缺省) = 从 `clip_pool` 的可用 MIDI 材料装配; \"theory\" = 由 `yeban-theory` 的走向展开 + 声部连接生成 3/4 声部骨架 (空 `clip_pool` 也可用; 给了它就不再读片段池)。其余取值 ⇒ `INVALID_PARAMETER_RANGE`",
            ),
            param(
                "progression",
                "string",
                false,
                "自定义走向 (例 \"i-VI-III-VII\"), 只被 `materialSource:\"theory\"` 消费; 缺省 = 该流派登记的首选走向, 无登记时兜底 \"I-V-vi-IV\"。接受两种文本: 罗马数字级数 (在目标调式上展开) 与绝对和弦符号 (例 \"Dm7-G7-Cmaj7\", 符号自带根音/性质、不依赖调式); 整体先罗马、失败再试符号, 混合写法 (\"I-Dm7\") 两边都拒。都失败 ⇒ `INVALID_PARAMETER_RANGE` (带 `romanError`/`symbolError`); 声部连接无可行解 ⇒ 同码 (带 `theoryStep`)",
            ),
            param(
                "includeDrums",
                "boolean",
                false,
                "是否追加鼓组声部 [ADR-0017]: 缺省 false。true = 在段落末尾追加 `\"{sectionName} · Drums\"` 音轨: 鼓点由流派 `GenreRule` 生成, 映射 GM 打击乐键 (底鼓 36 / 军鼓 38 / 踩镲 42 / 吊镲 51), 时值固定 120 tick, 重音取 `velocityMax` 其余取 `velocityMin`, 并直连主总线。两条材料源都支持 (`'project'` 源上 `swingPermille`/`drumBackbeat`/`drumStyle`/`beatGrouping`/`onsetsPerBar`/`drumDensity`/`velocityMin`/`velocityMax` 同样被消费)",
            ),
            param(
                "includeMelody",
                "boolean",
                false,
                "是否追加旋律声部 [ADR-0017]: 缺省 false。true = 在段落末尾追加 `\"{sectionName} · Melody\"` 音轨: 旋律由 `melody_over_chords` 在当前段落展开的 `ChordSpan` 与流派节奏网格上生成, 音域缺省 `48..=84` (`melodyLower`/`melodyUpper` [ADR-0038]), 跳进上界缺省 12 半音 (`melodyMaxLeap` [ADR-0039]), 取音种子缺省由段落 `EntityId` 派生 (`melodySeed` [ADR-0045]), 和弦音取 `velocityMax` 其余取 `velocityMin`, 并直连主总线。`'project'` 源上和声跨度逐小节从材料判出 (判不出 ⇒ `INVALID_PARAMETER_RANGE` 带 `bar`+`hint`), 且要求 `scale` 显式指名",
            ),
            param(
                "drumDensity",
                "string",
                false,
                "鼓点密度档位 [ADR-0028]: 缺省 \"normal\"。\"sparse\" = 只保留流派鼓型里登记为重音 (`accent`) 的击点; 该流派没有登记重音时 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`)。只允许与 `includeDrums:true` 同给, 否则同码 (带 `hint`); 其余取值同码 (带 `accepted`)",
            ),
            param(
                "voiceSubdivision",
                "integer",
                false,
                "和声声部的节奏切分 [ADR-0033]: 单位 = **每个和弦跨度切成几条** (⛔ 不是每小节击点数, 勿与 `onsetsPerBar` 混同)。取值 1..=16, 缺省 1。N>1 时每个 `ChordSpan` 均匀切成 N 条同音高音符 (力度取 `velocityMin` 档), 最后一条吸收余数 ⇒ 总时值守恒。本参数是**整数**; 若要按声部名分别给切分, 请用相邻的 `voiceSubdivisions` (**对象**, 例 `{\"Bass\": 8}`), 勿把对象写进本键。只作用于 `materialSource:\"theory\"` 的和声声部, 只允许与它同给; 否则或越界/非整数 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`/`range`)",
            ),
            param(
                "voiceSubdivisions",
                "object",
                false,
                "按声部名给值的切分覆盖表 [ADR-0035]： `{\"Bass\": 8, \"Soprano\": 1}`。本参数必须是对象；全声部同一切分请用 `voiceSubdivision`（整数 1..=16），勿把整数写进本键。单位与 `voiceSubdivision` 一致 (每个和弦跨度切成几条, 1..=16)。组合规则: 列出的声部用表里的值, **没列出的沿用 `voiceSubdivision`** (缺省 1)。键必须是该风格预设的和声声部名 (含 `\"Drums\"`/`\"Melody\"` 在内的非声部名 ⇒ `INVALID_PARAMETER_RANGE` 带 `part`+`allowedParts`, ⛔ 静默忽略); 非整数/越界同码。空对象 `{}` 合法 = 无覆盖。只允许与 `materialSource:\"theory\"` 同给",
            ),
            param(
                "onsetsPerBar",
                "integer",
                false,
                "鼓组与旋律的**每小节**音头数 [ADR-0036]: 单位 = 每小节 (⛔ 与 `voiceSubdivision` 的\"每个和弦跨度\"不是同一个量)。缺省 = 该流派拍号一小节的 16 分格位数 (4/4⇒16, 3/4⇒12, 2/4⇒8, 6/8⇒12, 7/8⇒14)。下界 1; 上界 = 该拍号格位数 (由 `yeban-theory` 判定), 超过 ⇒ `INVALID_PARAMETER_RANGE` (带 `maxOnsetsPerBar`+`hint`, ⛔ 静默夹紧)。只作用于鼓组与旋律, 要求 `includeDrums` 或 `includeMelody` 至少一条为 true",
            ),
            param(
                "velocityMin",
                "integer",
                false,
                "生成音符的力度**下档** [ADR-0037]: 单位 = MIDI velocity。取值 0..=127, 缺省 96。消费点: 和声声部全部音符 + 鼓的非重音 + 旋律的非和弦音。支持条件: `materialSource:\"theory\"` 在场, 或鼓/旋律任一在场 (外部素材自身的力度不被覆盖); 既不走 theory 也无鼓/旋律生成时给键 ⇒ `INVALID_PARAMETER_RANGE`; 越界 ⇒ `INVALID_PARAMETER_RANGE`。与 `velocityMax` 的相对界 (`min <= max`) 同在此判定 (⛔ 不支持反重音)。⛔ 不改音符身份: 音符 id 与不传时逐条对齐",
            ),
            param(
                "velocityMax",
                "integer",
                false,
                "生成音符的力度**上档** (重音档) [ADR-0037]: 单位 = MIDI velocity。取值 0..=127, 缺省 112 = 逐字节维持既有输出。消费点: 鼓 `hit.accent==true` 与旋律 `chord_tone==true` (即既有\"重音 112 其余 96\"里的那个 112)。约束与拒绝形状同 `velocityMin` (含 `min <= max`); 与 `velocityMin` 相等 ⇒ 全曲单档 (合法, 不视作错误)",
            ),
            param(
                "melodyLower",
                "integer",
                false,
                "旋律声部音高窗口的**下端** [ADR-0038]: 单位 = **MIDI 音高值** (⛔ 不是八度号、⛔ 不是半音偏移)。取值 0..=127, 缺省 48。消费点: 仅旋律生成路径 (`melody_over_chords`); 要求与 `includeMelody:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`)。越界同码; 相对界 (`melodyLower <= melodyUpper`) 同在此判定。窗口内没有该调式的音 ⇒ 由 `yeban-theory` 判定并原样转发 (带 `theoryStep:\"melody_over_chords\"`)。⛔ 不筛点、⛔ 不改时值: 只有音高变。跳进上界是另一个键 `melodyMaxLeap` [ADR-0039]",
            ),
            param(
                "melodyUpper",
                "integer",
                false,
                "旋律声部音高窗口的**上端** [ADR-0038]: 单位 = MIDI 音高值。取值 0..=127, 缺省 84 (= theory 的 `MELODY_UPPER_BOUND`) ⇒ 逐字节维持既有输出。约束与拒绝形状同 `melodyLower` (含 `melodyLower <= melodyUpper`); 与 `melodyLower` 相等 = 单音音域 (合法: theory 实测把整条旋律压成那一个音高, onset 数不变)",
            ),
            param(
                "melodyMaxLeap",
                "integer",
                false,
                "旋律**相邻两音的跳进上界** [ADR-0039]: 单位 = **半音距离** (⛔ 不是 MIDI 音高值、⛔ 不是八度号)。取值 0..=127, 缺省 12。`0` 合法 = 只允许同音反复。消费点与 `melodyLower`/`melodyUpper` 同一个 (只被 `melody_over_chords` 读取), 要求与 `includeMelody:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 越界同码。⛔ 不筛点、⛔ 不改时值: 只有音高变; 窗口里没有满足上界的音阶音时由 `yeban-theory` 判定并原样转发 (带 `theoryStep`)",
            ),
            param(
                "melodySeed",
                "integer",
                false,
                "旋律**取音种子** [ADR-0045]: 单位 = 无单位整数 (u64)。同一个数 + 同一组其余参数 ⇒ 同一条旋律 (确定性)。缺省不给 = 沿用由段落 `EntityId` 派生的种子 (**每个段落不同**) ⇒ 契约里不写 `default`/`maximum`。消费点: 仅旋律生成路径, 要求 `includeMelody:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 非整数/负数/浮点同码。换种子改的是**音高选择**与随之的力度档 ⇒ 起点/时值/音符 id 逐条不变; 可行性随种子移动, 无解由 `yeban-theory` 判定并原样转发 (带 `theoryStep`), ⛔ 静默放宽或换种子重试",
            ),
            param(
                "harmonySeed",
                "integer",
                false,
                "**和声编排种子** [审计 N3]: 单位 = `u64` 整数。缺省不给 = 走向取流派首选、音阶取 `primary_scale`。给了 = `scale` 缺席时音阶改由种子抽取、走向改由种子抽取 (与 `melodySeed` 同一支\"换个数再来一版\"语义, 消费点不同)。要求 `materialSource:\"theory\"` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); `progression` 与 `scale` 都显式给了时无槽位可消费, 同码。本键不兼作鼓种子 (theory 的鼓生成没有种子入参)",
            ),
            param(
                "harmonyMaxVoiceJump",
                "integer",
                false,
                "和声声部相邻和弦间的跳进上界 [ADR-0040]：单位 = 半音距离（同声部前后音高差）。取值 0..=127; 缺省不给 = 不覆盖 theory 出厂值 (3/4 声部同为 12)。消费点: 仅和声生成路径 (`voice_leading::realize`, 3 与 4 声部都接线), 只要求与 `materialSource:\"theory\"` 同给。越界 ⇒ `INVALID_PARAMETER_RANGE` (带 `field`+`value`+`range`)。`0` 合法 (和弦不动); 某上界在该进行里可不可行随进行移动, 由 `yeban-theory` 判定并原样转发 (带 `theoryStep`), ⛔ 静默放宽。⛔ 不筛和弦、⛔ 不改时值: 只有和声声部音高变。与 `melodyMaxLeap` 是两个键 (那个管旋律线相邻两音)",
            ),
            param(
                "swingPermille",
                "integer",
                false,
                "鼓网格的**摇摆比例** [ADR-0041]: 单位 = **千分比** (每对相邻格位里第二个 onset 向后推移的比例; 500 = 平直不推, 1000 = 推到半个格位)。取值 500..=1000。⛔ 没有固定缺省值: 不给 = 不覆盖该流派登记的摇摆值 (随流派移动) ⇒ 契约里不写 `default`。消费点: 仅鼓轨网格, 要求与 `includeDrums:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 越界同码。⛔ 不筛点、⛔ 不改音色/力度/时值: 只改 `tick`。与 `onsetsPerBar`、`drumDensity` 是不同的轴",
            ),
            param(
                "drumBackbeat",
                "integer",
                false,
                "鼓的军鼓落点 [ADR-0043]：单位 = 拍序号（第 0 基；打在能被它整除的拍起点上； `1` = 每一拍都打, ⛔ 不是\"不打军鼓\"; 3/4 上 `2` = 第 0、2 拍)。取值 1..=该流派拍号的拍数 (上界随拍号移动 ⇒ 契约里不写 `maximum`/`default`)。缺省不给 = 不覆盖 theory 的派生值。消费点: 仅鼓轨, 要求与 `includeDrums:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 越界由本层先拒 (带 `field`+`value`+`range`)。本键会加/筛击点 (与 `swingPermille` 只推 tick 不同)。该落点在此拍号下产不产得出鼓点由 `yeban-theory` 判定并原样转发 (带 `theoryStep`)",
            ),
            param(
                "drumStyle",
                "string",
                false,
                "鼓的**底鼓口径** [ADR-0044]: 单位 = 档位名 (⛔ 数字、⛔ 枚举下标)。`\"metric\"` = 底鼓落在**组起点**; `\"four-on-the-floor\"` = 底鼓落在**每一个拍的起点**。候选 = theory 的 `DrumStyle` 词表 (契约 `enum` 与错误载荷 `accepted` 同源生成)。⛔ 没有固定缺省值: 不给 = 不覆盖该流派登记的口径 ⇒ 契约里不写 `default`。消费点: 仅鼓轨, 要求与 `includeDrums:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 未知取值同码 (带 `accepted`), ⛔ 静默降级成 `metric`。本键只动底鼓。与 `drumBackbeat`/`swingPermille`/`onsetsPerBar`/`drumDensity` 是不同的轴",
            ),
            array_param_extra(
                "beatGrouping",
                false,
                "鼓网格的拍内分组 [ADR-0046]：单位 = 拍数序列，逐项 = 该组拍数（非 tick、非 \"每小节打几下\"); item = 正整数。缺省不给 = 不覆盖拍号自身的度量层级 ⇒ 契约里不写 `default`。合法形状随拍号移动: 逐项 >= 1 且总和 == 该拍号的拍数 (4/4 ⇒ `[4]`/`[2,2]`/`[1,1,1,1]`), 唯一判者是 theory 的 `BeatGrouping::new` ⇒ 契约里不写 `maximum`; 不合法 ⇒ `INVALID_PARAMETER_RANGE` (带 `field`+`value`+`beatsPerBar`), ⛔ 夹紧、⛔ 静默降级。消费点: 仅鼓轨, 要求与 `includeDrums:true` 同给。本键改分派与重量 (组起点决定底鼓与吊镲落点、重音档跟着变), ⛔ 不改网格",
                crate::tools::beat_grouping_items,
                crate::tools::beat_grouping_extra_schema,
            ),
            array_param(
                "materialClipIds",
                false,
                "**指名材料表**: 单位 = 片段池条目身份数组 (ULID 字符串, 第 `i` 项喂第 `i` 个声部); item = 实体身份字符串。缺省不给 = 可用材料按 `clip_pool` 顺序轮询分配。长度必须**恰等于**该流派的**和声**声部数 (3 或 4); 每一项必须在 `clip_pool` 里存在且是可用 MIDI 材料 (至少一个音符), 重复项允许。只允许与 `materialSource:\"project\"` (或缺省) 同给, 与 `progression`/`melodySeed` 等 theory 键互斥 (同给必有一边被静默忽略 ⇒ 响亮拒)。长度不符 ⇒ `INVALID_PARAMETER_RANGE`; 条目不存在或不是可用材料 ⇒ `CLIP_NOT_FOUND`",
                crate::tools::entity_id_items,
            ),
            array_param(
                "partTracks",
                false,
                "**复用既有音轨**: 单位 = 音轨身份数组 (ULID 字符串, 第 `i` 项是第 `i` 个声部的目标音轨); item = 实体身份字符串。缺省不给 = 每个声部新开一条确定性派生轨。长度必须**恰等于**声部总数 (含 `includeDrums`/`includeMelody` 追加的声部); 每一项必须在 `project.tracks` 里存在且是 `TrackKind::Midi`; **不允许重复项**。复用的轨不改名不改电平, 路由按现状补齐 (缺节点/缺边才补)。长度不符/重复 ⇒ `INVALID_PARAMETER_RANGE`; 轨不存在或不是 MIDI 轨 ⇒ `TRACK_NOT_FOUND`。与 `materialClipIds` 正交, 与 `materialSource` 两条路径都可同给",
                crate::tools::entity_id_items,
            ),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true`。",
            ),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\"merge proposal {id}\"`",
                None,
                Some(2000),
            ),
            param("dryRun", "boolean", false, "只读模拟校验"),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ),
        ],
        errors: &[ErrorCode::StyleNotFound, ErrorCode::CycleDetected],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-006",
        name: "yeban_edit_notes",
        category: ToolCategory::Edit,
        summary: "**本调用永远写入隔离提案分支，必须 `yeban_merge_proposal` 才落到 main**（缺省只建提案；`autoMerge:true` 时本次内合并）。易错点：效果器参数名拼错（编辑距离 ≤ 2）解析期 `INVALID_PARAMETER_RANGE`（`unknownEffectParam`，带最近邻建议）；更远的未知名字接受但不生效，逐条报 `data.warnings[]`。`insertDevice` 装到无可发声源轨时另报 `deviceOnSilentTrack`。内置音色走 `insertDevice` + `device.kind:\"InternalInstrument\"；鼓机五个 `*_note` 只写一部分 ⇒ `INVALID_PARAMETER_RANGE`（`incompleteDrumNoteMap`）。【G5 音色发现性（ADR-0027 D4）】波形下标：`osc1_wave`/`osc2_wave` 取 `ENGINE_WAVE_RECIPES` 下标，0=hollow、1=organ、2=vocal、3=metallic、4=glass。引擎消费名（`CONSUMED_INSTRUMENT_PARAMS`，37 个）：cutoff_hz、cutoff、resonance、res、drive、osc1_wave、osc2_wave、osc1_level、osc1_detune_cents、osc2_level、osc2_detune_cents、attack_s、decay_s、sustain、release_s、lfo_wave、lfo_rate_hz、lfo_depth、lfo_target、filter_env_attack_s、filter_env_decay_s、filter_env_sustain、filter_env_release_s、filter_env_depth；模态乐器（识别键 `modal_model`，0 弦 / 1 梁 / 2 膜 / 3 板）：modal_model、modal_excitation、modal_damping、modal_damping_slope、modal_stiffness、modal_mix、modal_aspect、modal_excitation_x、modal_excitation_y、modal_pickup_x、modal_pickup_y、modal_coupling、modal_coupling_ratio。鼓组键名（`consumes_drum_param`）：5 个必备 `*_note`（kick_note、snare_note、closed_hat_note、open_hat_note、clap_note）+ 9 个可选扩展键（rim_note、tom_low_note、tom_mid_note、tom_high_note、crash_note、ride_note、cowbell_note、shaker_note、bass808_note）与 kit 旋钮。非采样器轨上引擎已消费的音色参数编辑**不再**报 `deviceChainDsp`（采样器轨仍按 D3 注册；外部设备宿主例外见 ADR-0069/T-FIX-417）。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "音轨 EntityId (26 字符 ULID); **按 `ops[].kind` 条件必需**: 批内每条自带 `ops[].trackId`、或为 `removeTrack`/`addTrack`/路由级形态 (寻址在 `nodeId`/`edgeId`) 时顶层可省略；`setParam`/`setTrackMute`/`setTrackSolo`/`setTrackPolarity`/`setTrackDelay`/`setTrackTune`/`insertDevice`/`removeDevice` 可用 `ops[].trackId` 逐条点名, 省缺回退顶层；`setTrackName`/`setTrackColor` 的 `ops[].trackId` 必填。需要而缺 ⇒ `INVALID_PARAMETER_RANGE` (`reason: \"trackIdRequired\"`): 设备形态点名 `ops[i].trackId`; 其余点名顶层 `trackId`、`requiredByKinds` 与 `opIndex`。顶层与逐条不一致时以逐条为准；⭐ T-FIX-563：顶层也可用 `trackName` / `trackIndex`（与 `trackId` 三选一或并存，并存必须同一条轨；解析出的身份回显在 `data.resolvedIds.trackId`）。`addTrack` 的逐条 `trackId` 可省略，派生值见 `data.createdTrackIds`；显式身份重复时返回 `CONFLICT`。",
            ),
            param(
                "clipId",
                "string",
                false,
                "片段 EntityId; **按 `ops[].kind` 条件必需**: 只有读它的形态需要 —— 音符形态 (清单以 `domain::notes::ENVELOPE_CLIP_KINDS` 为准)、池级 `removeClip`, 以及 `placement` 在场 / `create:true` 时。其余形态不读它: 省略即可, 给了也忽略。需要而缺 ⇒ `INVALID_PARAMETER_RANGE` (`reason:\"clipIdRequired\"`, 带 `requiredByKinds`)。逐 kind 口径见 `ops.items` 各分支的 `x-envelope.clipId`。`create:true` 时它是**将要新建的**片段身份 (池里已有 ⇒ `CONFLICT`)；省略 (含显式 `null`) ⇒ 服务端按 (`trackId`, 音符内容) 确定性派生, 新身份经 `willCreate.clipPoolEntries[].id` 回传。内容相同的再次创建命中同一身份而 `CONFLICT` —— 要建第二份请显式给 `clipId`；⭐ T-FIX-563：`create:false` 时也可用 `clipName` 按名寻址（与 `clipId` 二选一或并存，并存必须指向同一片段；名字不存在/同名多片段/空串都响亮拒绝，不猜；解析出的身份回显在 `data.resolvedIds.clipId`）；省略 (含显式 `null`) ⇒ 服务端按 (`trackId`, 音符内容) 确定性派生 (`domain::notes::mint_create_clip_id`)，新身份经回执 `willCreate.clipPoolEntries[].id` 回传；同请求 dryRun 预览与真调用同一身份。",
            ),
            array_param(
                "ops",
                true,
                "操作列表 (NoteOp 数组): 逐 `kind` 的形状、必填键与封闭性见本参数 `items` 的 `oneOf` 分支; `insertDevice` 的效果器参数名/单位/值域见该分支的 `device.params.items`。封闭形态上多余的键一律 `INVALID_PARAMETER_RANGE` (⛔ 静默丢弃)。顶层 `clipId` 只在读它的形态上必需 (见 `clipId` 参数)。批量加音: `addChord` 一次写一个和弦 (`notes` 各音共享起点，起点不齐 ⇒ `chordStartTickMismatch`，`data.opIndex` 点名第几组)，`addNotes` 一次写一批音符 (各音起点独立); 两者都展开成 per-note 的 `add`，折算 tick 在回执 `data.addedNotes` 回显。最小示例: `[{\"kind\":\"add\",\"note\":{\"startTick\":0,\"pitch\":60,\"durationTicks\":480}}]` ⭐ 身份口径：`sceneId` 仍由调用方给出；`clipId`（`create:true` 省略时）与 `deviceId`（`insertDevice` 省略时）可由服务端派生，派生值分别经 `willCreate.clipPoolEntries[].id` 与 `insertedDeviceIds` 回传。",
                crate::op_schema::ops_items,
            ),
            // `create` / `clipName` 是**可选**实参（缺省 = 逐字节等于旧行为），
            // 与 `yeban_open_project` 的 `create` 同词同义（ADR-0001 D48）。
            //
            // 为什么扩本工具而不新增工具：`ADR-0001` D46 的扩张原则是"先扩既有工具的
            // 参数，只有确实不合适才新增工具"；新增工具要同步 `schemas/mcp-tools.schema.json`
            // 的 `name.enum` + `ExtensionToolArguments.$defs` + `allOf` 三处（本线禁改
            // `schemas/**`）。§7.2 的参数表因此**一字未动**；`clipId` 在 `#177` 之前是
            // 无条件必填，`#177` 把它改成**按 `ops[].kind` 条件必需**（见下面那条
            // `clipId` 的 `required: false` 与 `crate::domain::notes::ENVELOPE_CLIP_KINDS`）：
            // 只有**读**它的音符形态（清单 = `ENVELOPE_CLIP_KINDS` 去掉 `removeClip`）/ 池级
            // `removeClip` / `placement` / `create:true` 读它。
            param(
                "create",
                "boolean",
                false,
                "新建 MIDI 片段池条目（`clipId` 可省，省略时确定性派生；缺省 false = 编辑已有片段）。`create:true` 时 `ops` 允许 `add`/`addNotes`/`addChord` (批量加音展开为 per-note add；空批拒绝)、纯音轨元数据 `setTrackName`/`setTrackColor` 与不依赖片段内容的音轨级 `setParam` (`TrackVolume`/`TrackPan`；`DeviceParam` ⇒ 拒绝) —— 与 `Op::AddClip` 同批原子施加；身份已存在 ⇒ `CONFLICT`，其他 kind ⇒ `INVALID_PARAMETER_RANGE`；指向不存在的轨 ⇒ 整批拒绝。可与 `placement` 同给。示例: `ops:[{\"kind\":\"add\",\"note\":{\"startTick\":0,\"pitch\":60,\"durationTicks\":480}}]` —— 音符必须包在 `{kind:\"add\", note:{...}}` 里; 裸音符对象会被拒绝（`bareNoteNeedsAddWrapper`）",
            ),
            bounded_param(
                "clipName",
                "string",
                false,
                "`create:true` 时的片段名 (缺省 `Clip`; 只是给人看的标签, 不参与身份)。`create:false` 时是**按名寻址**（与 `clipId` 二选一；并存必须指向同一片段，不一致响亮拒绝；名字不存在时响亮报错；同名多条片段时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.clipId` 回显解析出的身份",
                None,
                Some(200),
            ),
            // ⭐ T-FIX-563：信封轨也可按名/按序号寻址（与 `trackId` 三选一或并存）。
            bounded_param(
                "trackName",
                "string",
                false,
                "按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "按显示位置寻址（`display_track_ids` 里的位置，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
            ),
            // `placement` 是**可选**实参（缺省 = 不摆放 = 逐字节等于旧行为）。
            // 它关闭 `docs/ledger/mcp-tools-expansion-notes.md` §6 的 needs-6：
            // 渲染器只遍历 `track.clips`，池子里没被摆放的片段一帧都不出声，
            // 而此前**没有任何工具**能把已有片段摆到音轨上（`create:true` 建出来的
            // MIDI 材料正是这种"在池子里但发不出声"的状态）。
            //
            // `kind`（缺省 `add`）让同一参数承载三种摆放编辑：`add` 之后，
            // `move` / `remove` 分别编译成 `Op::MoveClipPlacement` /
            // `Op::RemoveClipPlacement` —— 那两个模型变体与渲染器的出片路径
            // 早已存在，此前工具面够不着。
            schema_param(
                "placement",
                "object",
                false,
                "摆放编辑，`kind` 缺省 `add`：`add` 把 `clipId` 摆到 `trackId`（`placement.trackId?` 与顶层不一致 ⇒ `INVALID_PARAMETER_RANGE`/`placementTrackIdMismatch`；省略用顶层）。键：`startTick?`(0)、`durationTicks?`(缺省片段长度，推不出必填)、`placementId?`(确定性派生)、`muted?`/`loopEnabled?`(false)、`loopStartTick?`/`loopEndTick?`、`fadeInTicks?`/`fadeOutTicks?`(仅音频，MIDI 拒绝，和≤`durationTicks`)。`move`={kind,placementId,startTick}；`remove`={kind,placementId}；`sourceStart`={kind,placementId,sourceStartSamples} 只改音频素材内起点；`resize`={kind,placementId,durationTicks} 改时长（0/淡化越界/不存在⇒拒绝且不变）。多余键⇒`INVALID_PARAMETER_RANGE`；move/remove 的 `clipId` 须等于引用片段（`placementClipMismatch`）；轨上无摆放⇒`ENTITY_NOT_FOUND`；与 `create:true` 同给只能 `add`。",
                crate::op_schema::placement_schema,
            ),
            // 第八批实测：这一条**遮蔽**了公共那份（`ParamSpec` 同名两份、界不同：
            // 公共 `(None, Some(256))` vs 本条 `(None, None)`）⇒ `input_schema()` 合并前
            // 会**丢掉约束**。同名参数在不同工具里的界须逐值相同（该规则的旧机械
            // 判据已随 f7a4d9584 剪枝，规则本身仍有效）。这里补上与契约**逐值相同**的界。
            bounded_param(
                "idempotencyKey",
                "string",
                false,
                "幂等重放键: 同键第二次调用返回 `{\"replayed\":true,\"response\":…}` 信封 (契约 `definitions.ReplayedToolResponse`)",
                None,
                Some(256),
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true`。",
            ),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\"merge proposal {id}\"`",
                None,
                Some(2000),
            ),
        ],
        // `CONFLICT` 是 §7.2 表格 16 个里的既有码（`MCP-TOOL-001` 的 `create` 同款语义：
        // "目标已存在就响亮拒绝"，见 `domain/project_create.rs`）。`INVALID_PARAMETER_RANGE`
        // 是本工具**本来就**在产的 schema 独有码（`parse_ops` 的缺字段 / 未知 `kind`），
        // 按既有口径不列进文档工具的错误码表（那条表只收 §7.2 的 16 个）。
        errors: &[
            ErrorCode::ClipNotFound,
            ErrorCode::OutOfRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-007",
        name: "yeban_set_macro",
        category: ToolCategory::Edit,
        summary: "调节乐器宏旋钮, 触发级联平滑自动化展开",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "音轨 EntityId (26 字符 ULID); 音轨不存在 ⇒ `TRACK_NOT_FOUND`；⭐ T-FIX-563：也可改用 `trackName` / `trackIndex` 按名/按序号寻址（三者三选一或并存，并存必须指向同一条轨，不一致响亮拒绝；解析出的身份随回执 `data.resolvedIds.trackId` 回显）",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "按显示位置寻址（`display_track_ids` 里的位置，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
            ),
            param(
                "macroIndex",
                "integer",
                true,
                "宏索引 (整数; 须落在该轨宏数组内, 越界 ⇒ `INDEX_OUT_OF_BOUNDS`)",
            ),
            param(
                "value",
                "number",
                true,
                "目标宏值 (按所挂乐器宏的值域解释; 越界由模型层拒绝)",
            ),
            param(
                "mappings",
                "array",
                false,
                "整体替换该宏的映射列表: 每项 = {\"target\": <AutomationTarget 同形载荷>, \"depth\": <目标单位振幅>}。提供时在值调整的级联展开之后追加 `Op::SetMacroMappings` (old = 文档现值, 陈旧载荷在模型层逐项相等校验; 空数组 = 清空全部映射); 缺省 / null = 不动映射",
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true`。",
            ),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\"merge proposal {id}\"`",
                None,
                Some(2000),
            ),
        ],
        errors: &[ErrorCode::TrackNotFound, ErrorCode::IndexOutOfBounds],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-008",
        name: "yeban_render_master",
        category: ToolCategory::Edit,
        summary: "离线导出 WAV 并返回哈希与路径 (多线程，逐字节相同)。响应带 `data.clippedSamples`/`data.truePeakDbtp`/`data.headroomDb` 实测读数。削波时 `data.warnings[]` 恰好一条 `code:\"exportClipping\"` (带 `suggestedTrimDb` 与最响的源); 可闻轨上音频片段引用的资产在工程索引里有、会话 CAS 池里没有字节时，另由一条 `code:\"missingAudioAssets\"` 逐片段点名 (`hash` / `track` / `clip` / `placement` / `originalPath`, 非阻断、不自动修); 可闻却 `peak == 0.0` 的源由一条 `code:\"silentSources\"` 点名; 鼓机键位没写全的设备由一条 `code:\"incompleteDrumNoteMap\"` 点名; 都不出现时 `warnings` 为空数组。⛔ 读数与预警不自动改增益; 默认 `normalize:false` / `targetLufs:null` / `masteringClipper:null`, 唯一会改增益的是显式 `targetLufs`。逐源峰值见 `data.sources[]`；`data.peak` 为归一化前/后浮点峰值（非文件峰值）。可选 `frames`/`durationSeconds` 指定总长度, `startTick`/`endTick` 圈定部分渲染区间, `contributions:true` 附逐轨贡献读数。`sampleRate` 缺省 = 工程采样率",

        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: RENDER_MASTER_PARAMS,
        // 这里声明的仍然是**规范表格那一行**的错误码。实现还会真实产出
        // `NO_ACTIVE_PROJECT` / `INVALID_PARAMETER_RANGE`（参数与路径护栏）/
        // `IO_ERROR`（落盘失败）—— 它们全在 ADR-0001 D25 的 20 值联集内,
        // 由 `docs/ledger/tools-domain-notes.md` 的 boundary-7 与本线台账登记,
        // 不塞进这一列（这一列的口径是"表格里列了什么"）。
        //
        // 本线新增的 `targetLufs` **没有**改变这一列：它产生的两条出口里,
        // `RENDER_FAILED`（未达标 / 测不出）本来就在列内；另一条
        // `INVALID_PARAMETER_RANGE`（目标越出 [−70, 0] 或非有限数）**必须**留在列外
        // —— 判据 `tools::tests::documented_tools_error_codes_cover_the_table_exactly`
        // 明文要求文档十工具声明的每一个码都属于架构 §7.2 的表格并集, 往这一列塞
        // 一个表格外的码会**当场变红**（本线第一版就是这么红的）。
        // ⇒ 口径与上面那段注释一致：**这一列是"表格里列了什么"，不是"实现能产出什么"**。
        // `BUSY` 仍不可达（领域状态单线程同步），见 `domain/render.rs` 模块头。
        errors: &[ErrorCode::RenderFailed, ErrorCode::Busy],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-009",
        name: "yeban_merge_proposal",
        category: ToolCategory::Edit,
        summary: "将审查通过的 AI 提案分支以原子 `Op::Batch` 合并至主分支并广播重绘；**合并只改活跃工程内存态，不等于落盘**——回执的 `persisted` 给出真话，`false` 时必须按 `nextStep` 调用 `yeban_save_project` 再结束会话",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "proposalId",
                "string",
                true,
                "提案分支 EntityId（26 字符 ULID）；无活跃工程 ⇒ `NO_ACTIVE_PROJECT`；提案不存在 ⇒ `PROPOSAL_NOT_FOUND`。",
            ),
            bounded_param(
                "commitMessage",
                "string",
                false,
                "合并提交信息; 缺省 = `\"merge proposal {proposalId}\"` [ADR-0029] (建议显式书写, 但不再必填 —— 代码口径 `plan_merge` 本来就接受缺省)",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::ProposalNotFound,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-010",
        name: "yeban_reject_proposal",
        category: ToolCategory::Edit,
        summary: "拒绝并归档指定提案分支, 释放无用内存快照",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "proposalId",
                "string",
                true,
                "提案分支 EntityId（26 字符 ULID）；无活跃工程 ⇒ `NO_ACTIVE_PROJECT`；提案不存在 ⇒ `PROPOSAL_NOT_FOUND`。",
            ),
            bounded_param(
                "reason",
                "string",
                true,
                "拒绝原因 (非空; 写入归档记录)",
                None,
                Some(1000),
            ),
        ],
        errors: &[ErrorCode::NoActiveProject, ErrorCode::ProposalNotFound],
    },
    // ---- ADR-0001 D45/D46 的两条扩展（规范表格里没有，契约 enum 里有） ----
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-UNDO",
        name: "yeban_undo",
        category: ToolCategory::Edit,
        summary: "撤销最近 N 步领域操作 (默认 1; 一次提交算一步, 与 UI 的 Cmd+Z 同一实现)",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[param(
            "steps",
            "integer",
            false,
            "撤销步数 (默认 1; 一次提交算一步)",
        )],
        // `INDEX_OUT_OF_BOUNDS` 承担"没有可撤销的历史"（ADR-0001 D25 的联集里没有
        // 专门的 `NO_HISTORY`，且**不许发明新码**；语义就是"请求的步数超出可回退深度"）。
        // `NO_ACTIVE_PROJECT` 是没有活跃工程时的领域失败。
        errors: &[ErrorCode::IndexOutOfBounds, ErrorCode::NoActiveProject],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-REDO",
        name: "yeban_redo",
        category: ToolCategory::Edit,
        summary: "重做最近 N 步被撤销的领域操作 (默认 1; 与 UI 的 Cmd+Shift+Z 同一实现)",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[param("steps", "integer", false, "重做步数 (默认 1)")],
        errors: &[ErrorCode::IndexOutOfBounds, ErrorCode::NoActiveProject],
    },
    // ---- ADR-0001 D46 的三类扩展能力（每类一个工具，全部**真做事**） ----
    //
    // 三个工具的错误码都落在 **D25 的 20 值联集**里（判据
    // `crates/yeban-mcp/src/tools.rs::extension_tools_only_declare_codes_inside_the_d25_union`）：
    // 既有十工具的"表格 16 码"口径**没有**被放宽 —— 这一列的口径是"本工具真的会产出哪些码"。
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-AUTOMATION",
        name: "yeban_edit_automation",
        category: ToolCategory::Edit,
        summary: "读某条自动化泳道的点与值（唯一求值入口）并写入一个点（Op，可逆）。给 `point` 时**本调用直接提交**到当前文档（`OpOrigin::McpEdit`）：⛔ 不创建提案、没有 `proposalId`、不需要 `yeban_merge_proposal`；成功响应 `data.applied` 为 `true`。遮蔽：有自动化值时用自动化值，静态值被遮蔽（不叠加）；无自动化值时退回静态值。工程文件里泳道 `points` 是「点 id → 点对象」的对象映射（⛔ 不是数组）；本工具的读响应把点报成 `lane.points[]` 数组。",
        scope: Scope::AppAdmin,
        // 按**最坏情况**声明：给了 `point` 就改工程状态。只读调用在响应里如实标
        // `readOnly: true`（不给 `point` 时一位都不改）。
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "目标音轨 EntityId (26 字符 ULID)（⭐ T-FIX-563：也可改用 `trackName` / `trackIndex` 按名/按序号寻址，见同名参数；三者三选一或并存，并存必须指向同一条轨，不一致响亮拒绝；解析出的身份随回执 `data.resolvedIds.trackId` 回显）",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "按显示位置寻址（`display_track_ids` 里的位置，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
            ),
            param(
                "lane",
                "string",
                true,
                "自动化目标变体名: TrackVolume | TrackPan | SendGain | DeviceParam | Macro | MidiCc (与 project.json 同一份词汇表; 不接受别名)。固有值域: `TrackVolume`/`SendGain` 为 [-60, +12] dB, `TrackPan` 为 [-1, 1], `Macro` 为 [0, 1], `MidiCc` 点值为 0..=127; `DeviceParam` 无固有值域 (由目标设备参数自身决定)",
            ),
            param("edgeId", "string", false, "SendGain 必需: 路由边 EntityId"),
            param(
                "controller",
                "integer",
                false,
                "MidiCc 必需: MIDI 控制器号 0..=127 (128..=255 由模型对账拒绝, >255 形状拒绝); 点值域为 0..=127",
            ),
            param(
                "slotIndex",
                "integer",
                false,
                "DeviceParam: 设备链插槽下标 (默认 0)",
            ),
            param(
                "paramIndex",
                "integer",
                false,
                "DeviceParam: 参数下标 (默认 0)",
            ),
            bounded_param(
                "paramName",
                "string",
                false,
                "DeviceParam: 按参数名寻址 (与 paramIndex 二选一或并存; 并存必须指向同一个参数, 不一致响亮拒绝; 名字不存在时报错并列出该设备可用名全集)。落盘目标仍是下标形态; 成功响应以 resolvedParamName 回显落点规范名",
                None,
                Some(200),
            ),
            param("macroIndex", "integer", false, "Macro: 宏下标 (默认 0)"),
            schema_param(
                "ticks",
                "array",
                false,
                "要读取自动化值的 tick 列表 (保持给定顺序; 最多 256 个)",
                ToolSpec::automation_ticks_schema,
            ),
            schema_param(
                "point",
                "object",
                false,
                "要写入的一个点 {tick, value, curve?}; 缺省 = 只读调用 (一位都不改)",
                ToolSpec::automation_point_schema,
            ),
            param(
                "pointId",
                "string",
                false,
                "点的显式 EntityId; 缺省由 (目标, tick) 确定性派生 (同一 tick 重复写 = 更新同一点)",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::TrackNotFound,
            ErrorCode::EntityNotFound,
            ErrorCode::IndexOutOfBounds,
            ErrorCode::OutOfRange,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-ENGINE-STATE",
        name: "yeban_query_engine_state",
        category: ToolCategory::Query,
        summary: "查询某轨的设备链与引擎/会话读数 (采样率/缓冲/走带位置/是否播放 + 宿主注入的响度读数)。形态 A 的宿主每跳把引擎 `TransportReading` 的 `isPlaying`/`playheadTicks` 注入同一个会话 ⇒ `session` 段是**现行走带**；暂停 = `isPlaying=false` 且**位置保留**（模型/UI 没有独立 `paused` 档，⛔ 不编造）。形态 B（独立 stdio 进程）无宿主引擎: 引擎读数如实回 `null`, `bufferSource`/`pdcSource`/`sceneLaunchesAppliedSource` 等来源标记回 `\"unavailable\"`, `session` 只反映该进程自己的内存会话（冷启动 `stopped`/`0`） (⛔ 不静默编造读数)",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "要展开设备链的音轨 EntityId; 缺省只报引擎与会话读数",
            ),
            // 读数游标（`docs/ledger/open-questions.md` 问题 2 选 (a)）：本次传输的既有形态是
            // **一请求一响应**（无 keep-alive / 无 chunked），因此"服务端主动推"表达不了；
            // 这里给的是最小的诚实替代 —— 客户端带上次的 `engine.readingsRevision`，
            // 就只取没见过的读数。缺省（不带）时响应形状与从前逐字段相同。
            param(
                "since",
                "integer",
                false,
                "读数游标: 只回传修订号大于它的引擎读数 (缺省 = 不带增量段; 取上一次响应的 engine.readingsRevision)",
            ),
        ],
        errors: &[ErrorCode::NoActiveProject, ErrorCode::TrackNotFound],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-IMPORT-AUDIO",
        name: "yeban_import_audio",
        category: ToolCategory::Edit,
        summary: "把会话资产池里的哈希或磁盘音频文件登记成 clip_pool 音频条目, 并在**同一个 Op::Batch** 里用 Op::SetAsset 声明工程 assets 索引 (许可/原路径/字节数, 由 yeban-decode 的 asset_index 产出); 给了 trackId 就在同一次调用里摆放 (Op::AddClipPlacement)",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            // D46 收口（实现侧）：契约写着 `minLength: 1` ⇒ 空名字必须被拒
            // （第五批实测：空串会**真的落进** `clip_pool`）。
            bounded_param(
                "name",
                "string",
                true,
                "片段显示名 (非空, minLength 1)",
                Some(1),
                None,
            ),
            param(
                "assetHash",
                "string",
                false,
                "已在会话 CAS 池 (assets/{sha256}) 里的资产哈希; 与 `path` 恰好给一个",
            ),
            bounded_param(
                "path",
                "string",
                false,
                "磁盘音频文件路径 (WAV/FLAC/OGG); 与 `assetHash` 恰好给一个",
                None,
                Some(1024),
            ),
            // `MUST-GATE-014` 要求资产许可**逐条可查**，而
            // `yeban_decode::asset_index` 的契约明文写着"本 crate 不会凭空编一个许可
            // 字符串" ⇒ 这条值只能由调用方给 ⇒ **必填**且非空。
            // ⛔ 本工具**不发明**默认许可（那会让每条导入都留一个假许可）。
            bounded_param(
                "license",
                "string",
                true,
                "资产许可标识 (非空, 逐条可查); 必须在白名单里 \
                 (现读 assets/samples/manifest.json 的 licence_whitelist)， \
                 否则结构化拒绝 (licenseNotAllowed); 清单读不到也拒绝 \
                 (licenseWhitelistUnavailable, ⛔ 绝不放行)",
                Some(1),
                None,
            ),
            param("gainDb", "number", false, "片段增益 (dB); 默认 0.0"),
            param(
                "clipId",
                "string",
                false,
                "片段的显式 EntityId; 缺省由 (来源, 名字, 增益) 确定性派生",
            ),
            param(
                "trackId",
                "string",
                false,
                "目标音轨 EntityId (26 字符 ULID); 给了就摆放, 不给就只登记 (片段在母带里不会出现)",
            ),
            param(
                "startTick",
                "integer",
                false,
                "摆放起点 (tick); 默认 0 (只在给了 trackId 时有效)",
            ),
            param(
                "durationTicks",
                "integer",
                false,
                "摆放时值 (tick, >= 1, 剪辑边界); 缺省由素材全长换算 ceil(frames * PPQ * bpm / (sampleRate * 60)) (只在给了 trackId 时有效)",
            ),
            param(
                "placementId",
                "string",
                false,
                "摆放的显式 EntityId; 缺省由 (片段, 音轨, 起点) 确定性派生 (只在给了 trackId 时有效)",
            ),
            param(
                "muted",
                "boolean",
                false,
                "摆放是否静音; 默认 false (只在给了 trackId 时有效)",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::EntityNotFound,
            ErrorCode::FileNotFound,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
            ErrorCode::RenderFailed,
            ErrorCode::Conflict,
            // 摆放新增的一条出口：目标音轨不存在。它本来就是 D25 联集里的既有码
            // （`yeban_edit_automation` 已声明同一个码），**不是**新码。
            ErrorCode::TrackNotFound,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-DIAGNOSTICS",
        name: "yeban_export_diagnostics",
        category: ToolCategory::Edit,
        summary: "把调试信息与相关文件采集并导出成 zip 诊断包 (人工触发, 供复现排查)",
        scope: Scope::AppAdmin,
        // ⭐ T-FIX-2003007：明确会写盘（zip 诊断包落盘）⇒ Disk，此前误标 ReadOnly。
        side_effect: SideEffect::Disk,
        params: &[
            bounded_param(
                "outDir",
                "string",
                false,
                "输出目录; 缺省为系统临时目录 (响应里给出完整路径)",
                None,
                Some(1024),
            ),
            param(
                "includeProject",
                "boolean",
                false,
                "显式 opt-in: 是否把工程文档放进 project/ (默认 false, 隐私决定); 显式 true 但当前没有活跃工程 ⇒ 响亮拒绝且不写包",
            ),
        ],
        errors: &[ErrorCode::IoError, ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-EXPORT-MIDI",
        name: "yeban_export_midi",
        category: ToolCategory::Edit,
        summary: "把活跃工程经 yeban-midi 的共享 SMF 映射导出成字节。不给 `path` 时以 base64 内联回传（readOnly，不落盘，调用方自行解码写盘）；给 `path` 时复用同一份 SMF 字节原子落盘并回执 `path`/`bytes`/`sha256`。`note.syllable`（非空）写成 `FF 05` 歌词元事件，条数是响应里的 `data.lyrics`；`phonemes` 没有 SMF 载体 ⇒ 只在工程真带 phonemes 时进 `data.unsupported`。",
        scope: Scope::AppAdmin,
        // 按最坏情况声明：给了 `path` 就会写盘 ⇒ Disk（D47 修订后不再是纯只读）。
        // 副作用分类取最坏情况，`dryRun` 据此短路落盘；不给 `path` 的实际调用仍不落盘。
        side_effect: SideEffect::Disk,
        // 映射本身没有可调参数：SMF 字节只由工程内容决定（ARCH-DET-* 的确定性口径）。
        // 唯一新增的 `path` 只决定"字节落到哪里"，不影响字节内容，也不新增第二份编码实现。
        params: &[bounded_param(
            "path",
            "string",
            false,
            "可选落盘目标 (.mid); 不给则维持 base64 内联回传不落盘; 给定则复用共享 SMF 字节原子写盘 (护栏同 render/stems: 拒绝覆盖工程/锁文件, 失败不留半文件)",
            None,
            Some(1024),
        )],
        // 错误码全部取自 `ADR-0001` D25 的 20 值联集（判据
        // `crates/yeban-mcp/src/tools.rs::extension_tools_only_declare_codes_inside_the_d25_union`）：
        // 没有可导出内容 / 编码器拒绝 → RENDER_FAILED；悬空片段 → CLIP_NOT_FOUND；
        // 拍号或 PPQ 装不进 SMF → INVALID_PARAMETER_RANGE；PPQ 漂移 → CONFLICT；
        // 落盘 IO 失败 / 受保护路径 → IO_ERROR / INVALID_PARAMETER_RANGE。
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::ClipNotFound,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
            ErrorCode::RenderFailed,
            ErrorCode::IoError,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-EXPORT-MUSICXML",
        name: "yeban_export_musicxml",
        category: ToolCategory::Edit,
        summary: "把活跃工程经 yeban-midi 的共享映射导出成 MusicXML 文本。不给 `path` 时以 UTF-8 文本内联回传（readOnly，不落盘，调用方自行写盘）；给 `path` 时复用同一份 XML 文本原子落盘并回执 `path`/`bytes`/`sha256`。静音摆放/音频轨/主总线轨跳过并计数，循环摆放不展开，表现力字段只计数；响应字段见 `domain/export_musicxml.rs` 的 `data()`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[bounded_param(
            "path",
            "string",
            false,
            "可选落盘目标 (.musicxml); 不给则维持 UTF-8 文本内联回传不落盘; 给定则复用共享 XML 文本原子写盘 (护栏同 render/stems: 拒绝覆盖工程/锁文件, 失败不留半文件)",
            None,
            Some(1024),
        )],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::IoError,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-IMPORT-MIDI",
        name: "yeban_import_midi",
        category: ToolCategory::Edit,
        summary: "从磁盘导入 Standard MIDI File (.mid) 到指定空 MIDI 片段，采纳头元数据并原子提交撤销历史。多轨拆分 (`splitTracks:true`) 自动新建轨并连 master (单位增益)；未采纳元数据原因见 `data.losses.aux_events`，响应字段见 `domain/import_midi.rs` 的 `describe()`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            bounded_param(
                "path",
                "string",
                true,
                "源标准 MIDI 文件 (.mid) 磁盘路径",
                None,
                Some(1024),
            ),
            param(
                "trackId",
                "string",
                false,
                "可选的目标音轨 EntityId (26 字符 ULID)；缺省由 destination 选择第一条**带 MIDI 片段**的非 master 音轨（与 app CLI 的 --import-midi 同一条规则；音频片段不会成为目标）",
            ),
            param(
                "clipId",
                "string",
                false,
                "可选的目标片段 EntityId (26 字符 ULID)；缺省取目标音轨上的第一个 **MIDI** 摆放（音频摆放跳过）；显式指定 `clipId` 时：音频片段 ⇒ 拒绝，非空 MIDI ⇒ CONFLICT；缺省时若默认目标非空则自动新建空片段（T-FIX-364），不报 CONFLICT",
            ),
            param(
                "splitTracks",
                "boolean",
                false,
                "可选的目标行为：是否将多轨 SMF 中的后续音符轨道拆分到新轨道，缺省为 true",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::FileNotFound,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
            ErrorCode::TrackNotFound,
            ErrorCode::ClipNotFound,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-IMPORT-MUSICXML",
        name: "yeban_import_musicxml",
        category: ToolCategory::Edit,
        summary: "从磁盘导入 MusicXML / .mxl 文件到指定空 MIDI 片段，采纳速度/拍号并原子提交撤销历史。部件不分轨（全部音符合成单轨）；未采纳元数据原因见 `data.losses.aux_events`，响应字段见 `domain/import_musicxml.rs` 的 `describe()`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            bounded_param(
                "path",
                "string",
                true,
                "源 MusicXML (.musicxml) 或压缩 (.mxl) 文件磁盘路径",
                None,
                Some(1024),
            ),
            param(
                "trackId",
                "string",
                false,
                "可选的目标音轨 EntityId (26 字符 ULID)；缺省由 destination 选择第一条**带 MIDI 片段**的非 master 音轨（与 app CLI 的 --import-musicxml 同一条规则；音频片段不会成为目标）",
            ),
            param(
                "clipId",
                "string",
                false,
                "可选的目标片段 EntityId (26 字符 ULID)；缺省取目标音轨上的第一个 **MIDI** 摆放（音频摆放跳过）；显式指定 `clipId` 时：音频片段 ⇒ 拒绝，非空 MIDI ⇒ CONFLICT；缺省时若默认目标非空则自动新建空片段（T-FIX-364），不报 CONFLICT",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::FileNotFound,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
            ErrorCode::TrackNotFound,
            ErrorCode::ClipNotFound,
            ErrorCode::Conflict,
        ],
    },
    // ---- 本线的 SFZ 两条扩展（`crates/yeban-mcp/src/domain/sfz.rs`） ----
    //
    // 缺口是**实测**出来的，不是从词面推的（`AGENTS.md` §6.3）：`grep` 全仓
    // `yeban-mcp` 当时的全部工具 ⇒ `yeban_load_sfz` / `yeban_render_sfz_wav` 一个都不存在，
    // 而当时 `yeban_render_master` 的 `unsupported` 里**明写**采样器绑定这个键
    // （`domain/render.rs` 模块头："本模型版本（`DeviceKind`）里没有 SFZ 设备变体"）。
    // 那个键已在 `#221` **退役**（采样器现在真的被渲染）：现行全集以
    // `domain/render.rs` 的 `KNOWN_UNSUPPORTED_KEYS` 为**唯一事实源**，里面没有它。
    // 因此"用 SFZ 音色导出 WAV"在工具面**没有通路** —— 这两条补的就是它。
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SFZ-LOAD",
        name: "yeban_load_sfz",
        category: ToolCategory::Edit,
        summary: "装载 SFZ v2 乐器并返回区域数与会话内 instrumentId。`data.silentRegionCount` 为静音区域数（缺样本 + 内建静音）。样本读不到时 status 仍是 success，但 `warnings[]` 点名 `sfzSamplesUnreadable`（采样器轨没有正弦回退，绑轨即整轨静音）。解析器非致命降级逐条进 `warnings[]`；CC 门控普查非 0 时点名 `sfzCcGatedSilence`；样本被预算跳过时 `data.sampleTruncation` 记账。23 个 `fil_type` 全部可装载且全部有 DSP 实现（`unsupportedFilterTypes[]` 恒为空）。",
        scope: Scope::AppAdmin,
        // ⭐ T-FIX-2003007：装载改变会话态 registry（SFZ 乐器登记），不是纯只读。
        // 不改工程、不落盘、不进提交图谱，但 `dryRun` 必须短路这次登记 ⇒ SessionState。
        side_effect: SideEffect::SessionState,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的 `$defs.yeban_load_sfz` 逐字段一致
            // （判据 `tests/contract.rs::extension_argument_constraints_match_the_registry`
            // 双向核对属性集合 / 类型 / 必填集合）。
            // `path` 的长度界**必须**与注册表里其他工具的 `path` 一致（都是无界）：
            // 同名参数在不同工具里的界须**逐值相同**（该规则的旧机械判据已随 f7a4d9584
            // 剪枝，规则本身仍有效），而既有的
            // `yeban_open_project` / `yeban_render_master` / `yeban_import_audio` 都声明
            // `BoundStatus::Unbounded`。空串由**领域层**拒绝（`domain/sfz.rs` 的
            // `parse_load_arguments`），这条拒绝不体现在 `ParamSpec` 上。
            bounded_param(
                "path",
                "string",
                true,
                "磁盘上的 .sfz 文件路径 (空串/目录/不存在 ⇒ `IO_ERROR` 或 `INVALID_PARAMETER_RANGE`; 联集里没有专门的 SFZ 错误码, 且不许发明)。同一份内容已登记 ⇒ 复用登记项, 响应回报**登记时**的路径 (本次路径只用于读文件算内容摘要, 不改变登记项)",
                None,
                Some(1024),
            ),
            param(
                "sampleHz",
                "number",
                false,
                "样本侧采样率 (Hz); 只进报告 (响应里的 `sampleHz` 回显, dryRun 预览同样回显), 本仓不读采样文件、也不计算播放速率比; 缺省 48000。同一份内容已登记 ⇒ 复用登记项, 本次的取值不生效 (回报登记时的值)",
            ),
            param(
                "maxSampleFiles",
                "integer",
                false,
                "本次装载最多读多少个**不同**样本文件 (去重后); 缺省 1024, `0` = 不限。真实大库一件乐器就有上百份不同样本, 缺省太小会把音区/力度层砍掉 —— 采样器轨没有正弦回退, 砍掉的音区就是数字静音。截断响亮报告 (`sampleTruncation` 记账 + `sfzSampleBudgetTruncated` 警告 + 逐条 `sampleFailures`), 预算在响应 `sampleLimits` 回显",
            ),
            param(
                "maxSampleFrames",
                "integer",
                false,
                "本次装载最多读入多少帧 (所有文件合计, 按**解码后**规模算); 缺省 134217728, `0` = 不限。旧缺省 8000000 帧只够 181 s 单声道, 而 VSCO-2-CE 的 FHornSus 一件就要 1266 万帧 ⇒ 读数 `regions=29 samples=17 silent=12`。缺省于 2026-11-18 升到 2^27 (= 256 MiB 单文件门以 16-bit 单声道计的帧数), 任何过单文件门的文件必过本门, 本门只约束同轨多文件合计",
            ),
            param(
                "initialCc",
                "object",
                false,
                "用户初始 CC (控制器号 → 值, 如 `{\"1\": 64}`): 与文件 `<control> set_ccN` 并入同一张 CC 种子表 (用户值覆盖文件值), 装载时播种。控制器号与值合法域均为 0..=127, 越界响亮拒绝、⛔ 不钳位。给了它时 `data.ccGateCensus` 按生效种子算, 响应回显 `data.initialCc`",
            ),
        ],
        errors: &[
            // `IO_ERROR` 承担"读文件失败 / 路径是目录"；`INVALID_PARAMETER_RANGE` 承担
            // 空串、非有限采样率、以及"这个路径根本不是音频样本"以外的形状错误。
            // SFZ 文本非法 ⇒ 同样是 `INVALID_PARAMETER_RANGE`（联集里没有 `PARSE_ERROR`，
            // 不许发明），并在 `data.reason = "sfzParseFailed"` 里如实说明来源。
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SFZ-WAV",
        name: "yeban_render_sfz_wav",
        category: ToolCategory::Edit,
        summary: "用已装载的 SFZ 乐器把活跃工程的 MIDI 音符离线渲染成 24-bit WAV 并原子落盘",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            param(
                "instrumentId",
                "integer",
                true,
                "`yeban_load_sfz` 返回的会话内 instrumentId; 未知取值 ⇒ `INVALID_PARAMETER_RANGE` (`sfzInstrumentNotFound`)",
            ),
            param(
                "velocity",
                "integer",
                false,
                "整段统一的力度覆盖 (0..=127): 给了 ⇒ 每个音符改用这个力度（区域选择 matches_velocity 与增益都随之改变）; 不给 ⇒ 用工程里每个音符自己的力度",
            ),
            param(
                "frames",
                "integer",
                true,
                "输出总帧数 (> 0; 上限 172800000 帧 = 1 小时 @48 kHz); 它就是输出时长, 不是估算",
            ),
            param(
                "sampleRate",
                "integer",
                false,
                "输出采样率 (Hz); 缺省 48000",
            ),
            param(
                "toneHz",
                "number",
                false,
                "内存正弦样本的频率 (Hz); 缺省 440。样本数据来自它（仅当区域没有可用采样文件时才走这条内存正弦回退；调用方给了 samples 时按 SFZ 的 sample= 读文件）",
            ),
            // 同 `yeban_load_sfz` 的 `path`：界必须与既有工具逐值相同（无界）。
            // 空串与"撞工程/锁文件"由领域层拒绝（`sfz::validate` + `store::guard_file_output`）。
            bounded_param(
                "path",
                "string",
                true,
                "输出 WAV 路径 (空串/撞工程文件/撞 .yeban.lock ⇒ `INVALID_PARAMETER_RANGE`)",
                None,
                Some(1024),
            ),
            param(
                "note",
                "integer",
                false,
                "只在**活跃工程已排程的 MIDI 音符**里筛出这一个音高 (0..=127); 不给 = 不过滤。⛔ 它不是单音试听器: 工程里没有该音高的音符 ⇒ 仍写出合法 WAV 但全部为零帧, 回执会带 `notesEmpty.reason`。若窗口内的音符全部无声（只落在 `sample=*silence` 区域上、或全无区域命中），回执另带 `silentRender`（`reason` 为 `allNotesBuiltinSilence` / `allNotesSilent`）；有任何音符发声时不带该键",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::IoError,
            ErrorCode::RenderFailed,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-RECORD-WAV",
        name: "yeban_record_wav",
        category: ToolCategory::Edit,
        summary: "按 ARCH-REC-001 的三段 (预分配无锁环 + 整帧原子推送 + 后台抽干) 录一段内存测试音成 24-bit WAV",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            // 与 `schemas/mcp-tools.schema.json` 的 `$defs.yeban_record_wav` 逐字段一致。
            bounded_param(
                "path",
                "string",
                true,
                "输出 WAV 路径 (空串/撞工程文件/撞 .yeban.lock ⇒ `INVALID_PARAMETER_RANGE`; 长度界与其他工具的 path 一致 = 无界)",
                None,
                Some(1024),
            ),
            param(
                "seconds",
                "number",
                false,
                "录制秒数 (> 0; 上限 3600 秒, 且 seconds × sampleRate ≤ 11520000 帧); 缺省 2.0。实际写出帧数由环与抽干决定, 响应分列 `requestedFrames` / `framesWritten` / `dropped`",
            ),
            schema_param(
                "sampleRate",
                "integer",
                false,
                "采样率 (Hz): 只接受工程支持的 44100 / 48000 / 88200 / 96000 / 192000; 缺省 48000。其它值 ⇒ `INVALID_PARAMETER_RANGE`",
                sample_rate_enum_schema,
            ),
            param(
                "channels",
                "integer",
                false,
                "声道数: 只接受 1 (单声道) 或 2 (立体声); 缺省 2",
            ),
            param(
                "capacityFrames",
                "integer",
                false,
                "无锁环容量 (帧, > 0, ≤ 1920000 = 192 kHz 下 10 秒); 缺省 = 采样率 × 1000ms / 1000 (即 1 秒的环)。故意给小的值可观测到 `dropped`",
            ),
            param(
                "drainBatch",
                "integer",
                false,
                "抽取批大小 (帧/次 `pump`, > 0, ≤ 1920000); 缺省 4096。生产与消费按它**交错**",
            ),
            param(
                "toneHz",
                "number",
                false,
                "内存测试音的频率 (Hz, > 0); 缺省 440。⛔ 不是声卡输入",
            ),
        ],
        errors: &[
            // 路径护栏 / 参数越界 ⇒ `INVALID_PARAMETER_RANGE`；抽干 I/O ⇒ `IO_ERROR`；
            // 容器编码被拒 ⇒ `RENDER_FAILED`。全部取自 D25 的 20 值联集, ⛔ 不发明新码。
            ErrorCode::InvalidParameterRange,
            ErrorCode::IoError,
            ErrorCode::RenderFailed,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-MIDI-INPUT",
        name: "yeban_midi_input_probe",
        category: ToolCategory::Query,
        summary: "打开一个物理 MIDI 输入端口并收一段事件窗口（只读；官方 nightly/release 默认档已含 `midi-input`；未启用或无端口时如实报结构化不可用；独立构建需 `--features midi-input`）。端口只在事件窗口内持有，返回前关闭；不注册进会话 registry、不改工程、不落盘。",
        scope: Scope::AppAdmin,
        // ⭐ T-FIX-2003007：边界补明 —— 端口是窗口内临时资源, 返回前关闭, 不构成
        // 会话态 registry 变更/写盘 ⇒ 仍为 ReadOnly。若将来改为常驻订阅须升级分类。
        side_effect: SideEffect::ReadOnly,
        params: &[
            // 与 `schemas/mcp-tools.schema.json` 的 name enum 同名登记一致（契约只冻结工具名）。
            bounded_param(
                "port",
                "string",
                false,
                "端口选择: 全十进制字符串 (如 \"0\") 按端口下标; 否则按**大小写不敏感的名字子串**匹配。缺省仅在**恰好一个**端口时合法 (两个同型号设备时\"默认挑第一个\"会让调用方以为在跟另一台说话) ⇒ 否则 `INVALID_PARAMETER_RANGE` (reason: midiInputPortRequired / midiInputNoSuchPortIndex / midiInputUnknownPort / midiInputAmbiguousPort); 空串按歧义拒绝",
                None,
                Some(200),
            ),
            param(
                "seconds",
                "number",
                false,
                "收取窗口秒数 (0 < seconds <= 60); 缺省 3。本工具在请求线程上**真的等**这段窗口",
            ),
        ],
        errors: &[
            // 不可用 (feature 未启用 / 零端口 / 宿主不可用 / 连接失败) ⇒ `CONFLICT`;
            // 端口选择与 `seconds` 越界 ⇒ `INVALID_PARAMETER_RANGE`。全部取自 D25 的 20 值联集。
            ErrorCode::Conflict,
            ErrorCode::InvalidParameterRange,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-LIST-PROPOSALS",
        name: "yeban_list_proposals",
        category: ToolCategory::Query,
        summary: "列出当前**未合并**的提案（只读）：每条给 `proposalId` / `branch` / `kind` / `title` / `status` / `opCount` / `opKinds` 等（键全集见 outputSchema）。没有未合并的提案 ⇒ `proposals: []` + 一句 `note`（⛔ 不报错）。未合并提案随工程容器落盘：保存后重开工程（或进程重启后重新打开）会恢复它们，`proposalId` 不变、可继续 merge / reject。",
        scope: Scope::AppAdmin,
        // 只读：读 `domain.proposals`，不改工程、不落盘（`Plan::ListProposals` 的 `apply` 原样回传）。
        side_effect: SideEffect::ReadOnly,
        // T-FIX-2005430：类别词表由 `PROPOSAL_KINDS`（领域层唯一事实源）在调用时
        // 生成并广播成 `enum`，⛔ 不再在注册表里手抄一份 —— 手抄正是本次缺陷的
        // 入口（契约只写了 3 个值，实现已有 8 类）。
        params: &[enum_param(
            "kind",
            false,
            "只看某一类提案; 合法值见本参数的 enum 数组 (来源 `domain::proposal::PROPOSAL_KINDS`, 与提案恢复白名单 / 清单筛选 / 生产者常量同一张表: section / notes / macro / plugin / preset / move_track / generate_drum_pattern / otcp-correct); 其余取值 ⇒ `INVALID_PARAMETER_RANGE` (⛔ 不静默返回全部)",
            proposal_kind_enum,
        )],
        errors: &[ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-AUDITION-PROPOSAL",
        name: "yeban_audition_proposal",
        category: ToolCategory::Query,
        summary: "对指定**未合并**提案做 dryRun 试听：在提案分支的克隆体上（proposal_project_after）跑与 yeban_render_master 同一条渲染路径，回传 base64 WAV、sha256、时长、实测 truePeakDbtp 与 loudness。**不改提交图谱、不改提案记录、不落盘**；听到的就是将来 merge 会得到的同一分支。只渲染前 `seconds` 秒（缺省 10，1..=30），避免长工程把回包撑爆。",
        scope: Scope::AppAdmin,
        // 只读：plan 只拿 `&Domain`，渲染产物只在内存里回传。
        side_effect: SideEffect::ReadOnly,
        params: &[
            param(
                "proposalId",
                "string",
                true,
                "未合并提案的 26 字符 ULID（与 yeban_list_proposals 的 proposals[].proposalId 同形）；不存在/已合并/已拒绝 ⇒ PROPOSAL_NOT_FOUND 或 CONFLICT",
            ),
            param(
                "seconds",
                "number",
                false,
                "试听片段秒数（0 < seconds <= 30）；缺省 10。走渲染器的 durationSeconds，从 0 tick 起算",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::ProposalNotFound,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
            ErrorCode::RenderFailed,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SCENE-LAUNCH",
        name: "yeban_launch_scene",
        category: ToolCategory::LongTask,
        summary: "把一次**量化场景启动**交给宿主: `sceneId` 必须是当前工程里的场景; 成功响应的 `data.queued` 只代表**已交给宿主** (宿主在量化点调用引擎), ⛔ 不代表已生效; `data.applied` 恒为 `false`。生效读数用 `yeban_query_engine_state` 的 `engine.sceneLaunchesApplied`。形态 B（独立 stdio 进程）不托管引擎 ⇒ 响亮报 `CONFLICT` (`reason:\"engineUnavailable\"`), ⛔ 不静默成功",
        scope: Scope::AppAdmin,
        // 最坏情况声明：它不改工程文档（`Plan::mutates_project = false`），但会改
        // 会话/引擎运行态 ⇒ `dryRun` 必须短路。标成 `ProjectState` 与
        // `yeban_edit_automation`（同一条纪律）一致。
        side_effect: SideEffect::ProjectState,
        params: &[param(
            "sceneId",
            "string",
            true,
            "场景身份（26 字符 ULID；与 yeban_query_project 的 entities[] 里 kind == \"scene\" 的 id 同形）。合法但不在当前工程里 ⇒ ENTITY_NOT_FOUND (reason sceneNotFound, 带 sceneCount)；⛔ 不回落第一个场景",
        )],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::EntityNotFound,
            ErrorCode::InvalidParameterRange,
            ErrorCode::OutOfRange,
            ErrorCode::Conflict,
            ErrorCode::Busy,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-EXPORT-STEMS",
        name: "yeban_export_stems",
        category: ToolCategory::Edit,
        summary: "将活跃工程每条能出信号的轨（源节点轨 + 有内容的总线/分组/Aux 轨）分别弹成 32-bit float WAV 分轨（N+1 次渲染，无抖动不重定响度，保轨间电平），并在 `outDir` 写 `stems-manifest.json`。mute/solo 不参与选取；目标文件已存在 ⇒ 整批拒绝 (`CONFLICT`)；主总线及无通路/无内容轨记入 `skippedTracks[]`；AuxReturn 总线缺省不导（`includeBuses:true` 才导）；`trackIds` 传空数组 ⇒ `INVALID_PARAMETER_RANGE`（省略为全部）；`dryRun` 只测不写。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            bounded_param(
                "outDir",
                "string",
                true,
                "分轨落盘的目录。不存在时在**写盘时**创建 (`validate` 只读不建, `dryRun` 不创建); 已存在但不是目录 ⇒ `INVALID_PARAMETER_RANGE` 带 `notADirectory`",
                None,
                Some(1024),
            ),
            param(
                "trackIds",
                "array",
                false,
                "可选: 只导这些轨 (26 字符 ULID 数组, 顺序无关, 重复会被去重)。缺省 = 工程里每一条能出信号的轨（源节点轨 + 有内容且能到主总线的总线/分组/Aux 轨；主总线/空轨/无通路轨不在缺省集合）。点名**不改变**帧数基线 (公共帧数仍来自整工程基线渲染) ⇒ 子集与全集的每条 stem 逐字节相同; 未知身份 ⇒ `TRACK_NOT_FOUND` 带 `unknownTrackIds`",
            ),
            param(
                "includeBuses",
                "boolean",
                false,
                "可选: `true` 时把 AuxReturn 总线也当成一等分轨导出（逐轨隔离渲染、取其在主总线上的实际贡献）；缺省 `false`：AuxReturn 总线不占序号、不出文件，在 `data.skippedTracks[]` 以 `auxReturnBus` 点名",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
            ErrorCode::TrackNotFound,
            ErrorCode::RenderFailed,
            ErrorCode::IoError,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-LIST-INSTRUMENTS",
        name: "yeban_list_instruments",
        category: ToolCategory::Query,
        summary: "列出本会话已装载的 SFZ 乐器（会话运行态不落盘，空时返回空数组 + `note`）。装乐器用 `yeban_load_sfz`，绑轨用 `yeban_edit_notes` 的 `insertDevice`。传 `directory` 时改扫磁盘目录（不查会话、不装载；目录不存在 ⇒ `IO_ERROR`）；传 `includeEffectParams:true` 或 `effectGroup` 可同时返回内置效果器参数注册表。",
        scope: Scope::AppAdmin,
        // 只读：枚举 `domain.sfz_instruments` 或扫磁盘目录，不改工程、不装载、不落盘。
        side_effect: SideEffect::ReadOnly,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的 `$defs.yeban_list_instruments` 逐字段一致
            // （判据 `tests/contract.rs::extension_argument_constraints_match_the_registry`
            // 双向核对属性集合 / 类型 / 必填集合）。
            bounded_param(
                "directory",
                "string",
                false,
                "可选: 目录模式的根目录（磁盘路径）；给出时递归扫描该目录的 SFZ 与 manifest，不查会话 registry；不存在/不是目录 ⇒ `IO_ERROR`；不给 = 会话模式（既有行为）",
                None,
                Some(1024),
            ),
            param(
                "includeEffectParams",
                "boolean",
                false,
                "可选: true 时在同一次会话模式响应里返回引擎认的**全部效果器参数**（`data.effectParams[]`: 规范名 / canonicalName / aliases / unit / min / max / default / doc / group / consumed）与分组表 `data.effectGroups[]`（与 insertDevice 校验同一份词表）。consumed:true = 引擎真的消费；未列出的名字只存储不生效（由 insertDevice 的 warnings 点名）。与 directory 同给 ⇒ INVALID_PARAMETER_RANGE",
            ),
            param(
                "effectGroup",
                "string",
                false,
                "可选: 只返回某个器件分组的参数（id 逐字取自 effect_params 模块的 EFFECT_GROUPS 常量，如 reverb / eq / channelStrip）；未知分组 ⇒ INVALID_PARAMETER_RANGE（unknownEffectGroup，带 availableGroups）。给出时隐含 includeEffectParams:true",
            ),
        ],
        // 会话模式没有业务失败面（空 registry 是合法状态）；目录模式的
        // 路径失败走 `IO_ERROR`、空串走 `InvalidParameterRange`。
        errors: &[ErrorCode::InvalidParameterRange, ErrorCode::IoError],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SCAN-PLUGINS",
        name: "yeban_scan_plugins",
        category: ToolCategory::Query,
        summary: "⛔ 已按 Wang 2026-11-24 裁决硬禁用（VST3 只接 GUI、MCP 不接）：调用一律返回 vst3GuiOnly，不扫描、不加载。原只读枚举语义：扫描 `YEBAN_VST3_PATHS` 与平台标准路径 + `paths` 额外目录，逐个打开枚举实例化探针，失败记原因不中断；扫描只证明能打开实例化通过验证激活，不证明真实工程里出声。",
        scope: Scope::AppAdmin,
        // ⭐ T-FIX-2003007：边界补明 —— 实例化是探针用临时资源, 返回前释放, 不进
        // 会话 registry、不写工程、不落盘 ⇒ 仍为 ReadOnly。若改为常驻实例须升级分类。
        side_effect: SideEffect::ReadOnly,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的 `$defs.yeban_scan_plugins` 逐字段一致
            // （判据 `tests/contract.rs::extension_argument_constraints_match_the_registry`
            // 双向核对属性集合 / 类型 / 必填集合）。
            array_param(
                "paths",
                false,
                "额外扫描目录（数组，逐项为路径字符串）；不给则只扫环境变量与平台标准路径；不存在的目录静默跳过，不报错",
                crate::tools::string_items,
            ),
        ],
        // 扫描本身没有业务失败面（坏插件是数据，不是错误）；仍声明
        // `InvalidParameterRange`：契约的实参形状校验（多余键等）走这个码
        // —— 判据要求每个工具至少声明一个 D25 联集内的码，⛔ 留空。
        errors: &[ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-LOAD-PLUGIN",
        name: "yeban_load_plugin",
        category: ToolCategory::Edit,
        summary: "⛔ 已按 Wang 2026-11-24 裁决硬禁用（VST3 只接 GUI、MCP 不接）：调用一律返回 vst3GuiOnly，不加载插件。原装载语义：验证加载一个 VST3 插件并经提案路径挂到指定轨道（`kind` 缺省 `instrument`）；测试桩 `stub:sine`/`stub:gain` 可用（仅测试夹具）。",
        scope: Scope::AppAdmin,
        // 提案路径：建提案（ProjectState），autoMerge 时同一调用内合并；⛔ 不直写 main。
        side_effect: SideEffect::ProjectState,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的 `$defs.yeban_load_plugin` 逐字段一致
            // （判据 `tests/contract.rs::extension_argument_constraints_match_the_registry`
            // 双向核对属性集合 / 类型 / 必填集合）。
            param(
                "trackId",
                "string",
                true,
                "目标音轨 EntityId（26 字符 ULID）；设备追加到该轨 devices 末尾；音轨不存在 ⇒ `TRACK_NOT_FOUND`",
            ),
            bounded_param(
                "pluginPath",
                "string",
                true,
                "插件路径：.vst3 包路径、散动态库路径，或测试桩 stub:sine（仅测试夹具）；打不开 ⇒ `IO_ERROR`",
                None,
                Some(1024),
            ),
            bounded_param(
                "pluginId",
                "string",
                false,
                "类名或类 CID 十六进制；不给则按 `kind` 取首个同类；指名类不存在或 kind 不对 ⇒ `INVALID_PARAMETER_RANGE`",
                None,
                Some(256),
            ),
            param(
                "kind",
                "string",
                false,
                "插件种类：`instrument`（缺省，挂 ExternalInstrument）或 `effect`（挂 ExternalEffect）；其它值 ⇒ `INVALID_PARAMETER_RANGE`",
            ),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案；true = 同一次调用内背靠背执行既有的合并实现（与 `yeban_edit_notes` 同一条纪律）",
            ),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]：`autoMerge` 合并提交的信息，只随 `autoMerge:true` 生效；缺省同手动合并的既有缺省",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-ARA-BIND",
        name: "yeban_ara_bind",
        category: ToolCategory::Edit,
        summary: "把一段音频 wav 绑定到 ARA 插件（ARA2 宿主原型）：plan 只做实参校验 + wav 解码，apply 打开 ARA 会话并以 sessionId 登记进会话 registry。绑定不改工程、不落盘（会话运行态；打开/关闭工程整体重置）；sessionId 只在本会话有效。pluginId 不给则取首个 ARA 类；MIDI 轨不能挂 ARA（须先渲染成音频）。",
        scope: Scope::AppAdmin,
        // ⭐ T-FIX-2003007：绑定改变会话态 registry（ARA 实例登记）⇒ SessionState。
        // 不改工程、不落盘，但 `dryRun` 必须短路这次登记。
        side_effect: SideEffect::SessionState,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的 `$defs.yeban_ara_bind` 逐字段一致
            // （判据 `tests/contract.rs::extension_argument_constraints_match_the_registry`
            // 双向核对属性集合 / 类型 / 必填集合）。
            bounded_param(
                "pluginPath",
                "string",
                true,
                "插件路径：.vst3 包路径或散动态库路径；打不开 ⇒ `IO_ERROR`",
                None,
                Some(1024),
            ),
            bounded_param(
                "pluginId",
                "string",
                false,
                "ARA 类名；不给则取首个 ARA 类；指名类不存在或无同名 Audio Module 类 ⇒ `INVALID_PARAMETER_RANGE`",
                None,
                Some(256),
            ),
            bounded_param(
                "wavPath",
                "string",
                true,
                "片段 wav 路径；解码失败 ⇒ `IO_ERROR`",
                None,
                Some(1024),
            ),
            param(
                "tempoBpm",
                "number",
                false,
                "片段速度（BPM）；缺省 120；须大于 0",
            ),
            param(
                "loopIterations",
                "integer",
                false,
                "循环迭代数；缺省 1；须 ≥ 1 且 ≤ 4096（上限与宿主 MAX_LOOP_ITERATIONS 同源）",
            ),
            param(
                "muted",
                "boolean",
                false,
                "静音摆放；缺省 false；静音时不建 playback region",
            ),
        ],
        errors: &[ErrorCode::InvalidParameterRange, ErrorCode::IoError],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-ARA-QUERY",
        name: "yeban_ara_query",
        category: ToolCategory::Query,
        summary: "ARA 会话的分析状态与内容查询（只读）：回 sessionId、factory 名与版本、analysisAvailable、regionCount、head/tail 秒数、notes（可用时）与 notesError（不可用时）。会话不存在 ⇒ `INVALID_PARAMETER_RANGE` + `araSessionNotFound`；内容不可用时不报错（状态查询工具报状态，不把未完成当失败）。",
        scope: Scope::AppAdmin,
        // 纯只读：读会话 registry 与插件内容查询，不写任何状态。
        side_effect: SideEffect::ReadOnly,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的 `$defs.yeban_ara_query` 逐字段一致。
            bounded_param(
                "sessionId",
                "string",
                true,
                "会话 id（`yeban_ara_bind` 的响应）；不存在 ⇒ `INVALID_PARAMETER_RANGE`",
                None,
                Some(200),
            ),
        ],
        errors: &[ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-ARA-RENDER",
        name: "yeban_ara_render",
        category: ToolCategory::Edit,
        summary: "把已绑定 ARA 会话离线渲染成 WAV（ARA2 宿主原型）：按块调处理器渲染整段，编成 32-bit float WAV 后原子落盘。回帧数、峰值、非零帧数、字节数与文档 blob 的字节数与 SHA-256。渲染仅支持 44100Hz 片段，非 44100 片段响亮失败、不静默变调或截断。会话不存在 ⇒ `INVALID_PARAMETER_RANGE` + `araSessionNotFound`。",
        scope: Scope::AppAdmin,
        // 写盘（渲染 WAV）；不改工程文档。
        side_effect: SideEffect::Disk,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的 `$defs.yeban_ara_render` 逐字段一致。
            bounded_param(
                "sessionId",
                "string",
                true,
                "会话 id（`yeban_ara_bind` 的响应）；不存在 ⇒ `INVALID_PARAMETER_RANGE`",
                None,
                Some(200),
            ),
            bounded_param(
                "outPath",
                "string",
                true,
                "输出 wav 路径；父目录不存在 ⇒ `IO_ERROR`",
                None,
                Some(1024),
            ),
            param(
                "blockFrames",
                "integer",
                false,
                "渲染块大小；缺省 1024；须在 1..=4096 内",
            ),
        ],
        errors: &[ErrorCode::InvalidParameterRange, ErrorCode::IoError],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-ARA-UNBIND",
        name: "yeban_ara_unbind",
        category: ToolCategory::Edit,
        summary: "解绑并释放一个已绑定的 ARA 会话: 从会话 registry 移除该 sessionId, 插件实例的资源随之释放。只动会话态, 不改工程、不落盘; 解绑后该 id 立即失效。会话数达上限时用本工具回收旧会话即可继续绑定。会话不存在 ⇒ `INVALID_PARAMETER_RANGE` + `araSessionNotFound`",
        scope: Scope::AppAdmin,
        // ⭐ T-FIX-2003007：解绑改变会话态 registry（释放 ARA 实例）⇒ SessionState。
        // 不改工程、不落盘，但 `dryRun` 必须短路这次释放。
        side_effect: SideEffect::SessionState,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的 `$defs.yeban_ara_unbind` 逐字段一致。
            bounded_param(
                "sessionId",
                "string",
                true,
                "要解绑的会话 id（`yeban_ara_bind` 的响应）；不存在 ⇒ `INVALID_PARAMETER_RANGE`",
                None,
                Some(200),
            ),
        ],
        errors: &[ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SVS-SUBMIT",
        name: "synthesize_singing",
        category: ToolCategory::LongTask,
        summary: "把乐谱提交到伶人 SVS 服务（只提交、不含推理）：`parts` 每项 `{label, score, voice_id, model?, variant?, takes?, seeds?, options?}`；`score = {bpm, language?, notes: [{lyric, midi, start_s, dur_s, tie?, phoneme?}]}`，`lyric` 为 `''` 或 `'<SP>'` 表示休止；`takes` 缺省 1（1..=8）。返回 `{jobId, status, partsTotal, takesTotal, serviceUrl}`；提交失败直接报 `IO_ERROR`。服务地址：`service_url` > `YEBAN_SVS_URL` > `http://127.0.0.1:8000`；API key 只从 `YEBAN_SVS_API_KEY` 读；只支持 http；`dryRun` 只校验不提交。",
        scope: Scope::AppAdmin,
        // 外部副作用（服务端建任务）：不改工程、不落盘，但 `dryRun` 必须短路它。
        side_effect: SideEffect::External,
        params: &[
            param(
                "parts",
                "array",
                true,
                "乐谱 part 数组 (至少 1 项), 每项 `{label, score, voice_id, model?, variant?, takes?, seeds?, options?}`; `score = {bpm, language?, notes: [{lyric, midi, start_s, dur_s, tie?, phoneme?}]}`; `lyric` 为 `''` 或 `'<SP>'` = 休止; `takes` 缺省 1 (1..=8); 未知 `model` 由服务端响亮拒绝",
            ),
            param(
                "service_url",
                "string",
                false,
                "SVS 服务地址（只支持 http）；缺省读 `YEBAN_SVS_URL` 环境变量，再缺省 `http://127.0.0.1:8000`",
            ),
        ],
        errors: &[ErrorCode::InvalidParameterRange, ErrorCode::IoError],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SVS-JOB",
        name: "svs_job",
        category: ToolCategory::Query,
        summary: "查 SVS 任务状态、取音频与回执（`want` 缺省 `status`）。`audio` 按 `part` + `take` 取单份 wav（不混音；失败或未完成 ⇒ `IO_ERROR`），给 `trackId` 时按 `yeban_import_audio` 落轨（`license` 必填且须在白名单），否则只返暂存路径。SoulX 按乐谱时钟贴轨（偏差 >100 ms 记入 `deviationWarnings`），VocalRender 按实测起点贴。",
        scope: Scope::AppAdmin,
        // 按最坏情况：`want=audio` + `trackId` 时改工程（与 `yeban_edit_automation` 同款口径）。
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "job_id",
                "string",
                true,
                "SVS 任务 id（服务端生成的 16 位十六进制；本层只接受字母 / 数字 / `_` / `-`，防 URL 路径与暂存文件名越界）",
            ),
            param(
                "want",
                "string",
                false,
                "`status` | `audio` | `receipt`，缺省 `status`",
            ),
            bounded_param(
                "part",
                "string",
                false,
                "`want=audio` 时必填：part label（服务端允许多遍歧义回落，但本工具⛔ 不替调用方猜是哪一遍）",
                None,
                Some(200),
            ),
            param(
                "take",
                "integer",
                false,
                "`want=audio` 时必填：遍号（0 起）",
            ),
            param(
                "trackId",
                "string",
                false,
                "`want=audio` 时可选：给了就把取回的 wav 落到该轨（26 字符 ULID）；不给只返回暂存路径",
            ),
            param(
                "startTick",
                "integer",
                false,
                "落轨时乐谱起点 tick（缺省 0；只在给了 `trackId` 时有效；SoulX 按此贴轨，VocalRender 在此基础上按实测首音节移位）",
            ),
            bounded_param(
                "license",
                "string",
                false,
                "落轨时必填：资产许可标识（须在 `assets/samples/manifest.json` 白名单内，如 `CC0-1.0`；与 `yeban_import_audio` 同一条 MUST-GATE-014 判定，本工具不发明默认值）",
                Some(1),
                None,
            ),
            param(
                "gainDb",
                "number",
                false,
                "落轨时片段增益（dB，缺省 0.0；只在给了 `trackId` 时有效）",
            ),
            param(
                "service_url",
                "string",
                false,
                "SVS 服务地址（只支持 http）；缺省读 `YEBAN_SVS_URL` 环境变量，再缺省 `http://127.0.0.1:8000`",
            ),
        ],
        errors: &[
            ErrorCode::InvalidParameterRange,
            ErrorCode::IoError,
            ErrorCode::EntityNotFound,
            ErrorCode::NoActiveProject,
            ErrorCode::TrackNotFound,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-LIST-PRESETS",
        name: "yeban_list_presets",
        category: ToolCategory::Query,
        summary: "列出可用的预制: 系统预制 (发行表) + 用户预制库。只读, 不要求活跃工程; `kind` 缺省 `all`; `instrument` 按乐器 slug 过滤。响应 `presets[]` 每条给 `id` / `name` / `kind` / `instrument` / `scope` / `default` (该乐器的默认预制) 等; 坏文件逐条进 `skipped`, 不拦整个列表",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            param(
                "kind",
                "string",
                false,
                "`system` | `user` | `all`（缺省 `all`）；其它值 ⇒ `INVALID_PARAMETER_RANGE`",
            ),
            bounded_param(
                "instrument",
                "string",
                false,
                "乐器 slug 过滤（如 `salamander-grand`）；不给则不过滤",
                None,
                Some(200),
            ),
        ],
        errors: &[ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-APPLY-PRESET",
        name: "yeban_apply_preset",
        category: ToolCategory::Edit,
        summary: "把预制应用到指定音轨（提案路径，`autoMerge:true` 当场落 main）：落成 `Preset: …` 设备、更新已有发送/宏位（超出跳过并报告）、乐器变更时写 `SetTrackSampler` 并更新 `track.preset`。`categories` 缺省全开（未知类名或对 AuxReturn/Master 套用 `instrument` ⇒ `INVALID_PARAMETER_RANGE`）；查无预制 ⇒ `ENTITY_NOT_FOUND`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "目标音轨 EntityId（26 字符 ULID）（⭐ T-FIX-563：也可改用 `trackName` / `trackIndex` 按名/按序号寻址，见同名参数；三者三选一或并存，并存必须指向同一条轨，不一致响亮拒绝；解析出的身份随回执 `data.resolvedIds.trackId` 回显）",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "按显示位置寻址（`display_track_ids` 里的位置，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
            ),
            param(
                "presetId",
                "string",
                true,
                "预制标识（`sys:<乐器>:<名>` 或 `user:<ulid>`）；查不到 ⇒ `ENTITY_NOT_FOUND`",
            ),
            array_param(
                "categories",
                false,
                "应用类别（缺省 = 全部五类）：`instrument` / `strip` / `effects` / `sends` / `macros`；未知类名 ⇒ `INVALID_PARAMETER_RANGE`",
                crate::tools::string_items,
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true`。",
            ),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\\\"merge proposal {id}\\\"`",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::EntityNotFound,
            ErrorCode::InvalidParameterRange,
            ErrorCode::NoActiveProject,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SAVE-PRESET",
        name: "yeban_save_preset",
        category: ToolCategory::Edit,
        summary: "把当前轨状态另存为一份用户预制：从轨上的 `Preset:` 设备收通道条与四件、从 `SendToAux` 边收发送、取轨宏数组，写进用户预制库，标识 `user:<ulid>`。不改工程、不动提交图谱；要进工程包须保存工程。名重复 ⇒ `CONFLICT`（`overwrite:true` 才覆盖）。单份超 64 KiB ⇒ 拒绝保存。轨未绑定已知乐器 ⇒ `INVALID_PARAMETER_RANGE`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            param(
                "trackId",
                "string",
                true,
                "来源音轨 EntityId（26 字符 ULID）",
            ),
            // D46 收口（实现侧）：与 `yeban_import_audio` 的 `name` 同一条纪律 ——
            // 契约 `minLength: 1`，空名字必须在参数层被拒（`build_save_preset` 在
            // plan 层同样拒空名；两道口径一致）。
            bounded_param(
                "name",
                "string",
                true,
                "预制显示名（非空，用户库内不得重名，除非 `overwrite: true`）",
                Some(1),
                None,
            ),
            param(
                "scope",
                "string",
                false,
                "`instrument`（乐器调优，缺省）| `track`（整轨快照，另记 mute/solo）；其它值 ⇒ `INVALID_PARAMETER_RANGE`",
            ),
            param(
                "overwrite",
                "boolean",
                false,
                "同名已存在时是否覆盖同一标识的文件（缺省 false = 响亮拒绝，不静默覆盖）",
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::Conflict,
            ErrorCode::InvalidParameterRange,
            ErrorCode::NoActiveProject,
            ErrorCode::IoError,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-PRESET-BYPASS",
        name: "yeban_preset_bypass",
        category: ToolCategory::Edit,
        summary: "开关一条轨的预制旁通 (提案路径): `bypassed:true` = 恢复 `previous` 快照 (通道条、四件、发送、宏), 只旁通处理、不换乐器; 没有快照 ⇒ 响亮拒绝。`bypassed:false` = 按当前 `preset_id` 重新应用该预制 (带 `cc` 段时重播初始 CC 种子)。缺省建提案; `autoMerge` 为真时当场落 main",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                true,
                "目标音轨 EntityId（26 字符 ULID）",
            ),
            param(
                "bypassed",
                "boolean",
                true,
                "true = 旁通（恢复应用前快照，含乐器绑定：应用前没绑采样器就清掉），false = 取消旁通（重新应用当前预制）",
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true`。",
            ),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\\\"merge proposal {id}\\\"`",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::EntityNotFound,
            ErrorCode::InvalidParameterRange,
            ErrorCode::NoActiveProject,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SONG-OVERVIEW",
        name: "get_song_overview",
        category: ToolCategory::Query,
        summary: "只读返回整曲总览列式 JSON（或 `format:\"html\"` 单文件报告）与异常诊断摘要，字段见 outputSchema。`resolution` 缺省 `\"bar\"`（可选 `\"beat\"`），同会话同参数走缓存；需活跃工程与 provider（未注入 ⇒ `CONFLICT` + `providerUnavailable`），`scoreOnly:true` 仅分析谱面、不要求 provider。工具名不带 `yeban_` 前缀。",
        scope: Scope::AppAdmin,
        // 只读：取 provider 已算好的总览做映射，不改工程、不落盘。
        side_effect: SideEffect::ReadOnly,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的
            // `definitions.ExtensionToolArguments.$defs.get_song_overview` 逐字段一致
            // （判据 `tests/contract.rs::extension_argument_constraints_match_the_registry`
            // 双向核对属性集合 / 类型 / 必填集合）。
            enum_param(
                "resolution",
                false,
                "时间分辨率：\"bar\"（缺省，一小节一行）或 \"beat\"（一拍一行）；其它值 ⇒ `INVALID_PARAMETER_RANGE`",
                song_overview_resolutions,
            ),
            enum_param(
                "profile",
                false,
                "曲风预设档: 缺省 `default` (均衡流行摇滚); `orchestral` (管弦/原声叙事: 音区与和声权重调高); `electronic` (电子/律动: 响度与密度权重调高)。方差自适应: 某特征全曲标准差 σ ≤ 0.05 时该权重衰减 50% 并按比例重分配。其它值 ⇒ `INVALID_PARAMETER_RANGE` (`reason:\"unknownProfile\"`, `accepted:[\"default\",\"orchestral\",\"electronic\"]`)",
                song_overview_profiles,
            ),
            param(
                "expected_levels",
                "object",
                false,
                "段落期望张力等级表: 对象, 键 = 段落名 (如 `Chorus`), 值 = 期望张力等级 1–5 的整数 (例 `{\"Chorus\": 5}`)。实际张力偏离期望带过远的小节进 `envelope_deviation` 异常。空对象 `{}` 合法 = 无标注。非对象 ⇒ 协议层拒绝; 对象内非整数值/越界等级 ⇒ `INVALID_PARAMETER_RANGE` (`reason:\"invalidExpectedLevels\"`)。等级只活在本次分析请求里, 不写工程",
            ),
            param(
                "include_png_path",
                "boolean",
                false,
                "是否返回 PNG 路径（缺省 false）。Phase 1 只接受参数、不产 PNG：给 true 时响应带 `pngPath: null` + 一句 Phase 2 说明（设计稿 §8.1）",
            ),
            enum_param(
                "format",
                false,
                "响应形态: `\"json\"` (缺省) 或 `\"html\"` (单文件自包含 HTML 报告字符串, 与 JSON 同一份数); 其它值 ⇒ `INVALID_PARAMETER_RANGE` (`reason:\"unknownFormat\"`); 与 `include_png_path:true` 同给 ⇒ 同码 (`reason:\"includePngPathRequiresJson\"`)",
                song_overview_formats,
            ),
            param(
                "scoreOnly",
                "boolean",
                false,
                "只算谱面总览 (缺省 false, 与 app CLI 的 `--overview-score-only` 同一模式): true 时跳过整曲渲染与音频面分析, 只由谱面算出同构总览 —— 不要求宿主注入 provider。响应带 `scoreOnly:true` 与 `audioUnavailable:true`，并**省略**音频派生字段 `bar_series[].lufs_short` / `lufs_momentary_max` / `bands_tilted_db` 与 `structural_summary.dynamic_range_lu` (⛔ 哨兵值不冒充测量值；谱面派生字段照常完整)。HTML 模式顶部带「本次没有做音频分析」声明。`cacheHit` 恒 `false` (不走共享缓存)。`profile`/`expected_levels` 本模式下不参与计算 (仍被校验, 非法值照样响亮拒绝)",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-OTCP-CORRECT",
        name: "yeban_correct_pitch",
        category: ToolCategory::LongTask,
        summary: "提交单声道音频片段到 OpenTune 做离线调性 snap（仅改音高），立即返回 `running` 任务并用 `yeban_correct_pitch_job` 轮询。立体声 ⇒ `otcpStereoUnsupported`，已挂外部 OpenTune 绑定 ⇒ `otcpDoubleCorrection`；`mode` 仅支持 `snapNotes`；`autoMerge` 缺省 false（仅提案），`predictOnly:true` 只返预测音符不交付；失败 ⇒ `RENDER_FAILED` 不落盘。",
        scope: Scope::AppAdmin,
        // 外部副作用（启动 OpenTune 子进程建任务）：不改工程、不落盘，但 `dryRun` 必须短路它。
        side_effect: SideEffect::External,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的
            // `definitions.ExtensionToolArguments.$defs.yeban_correct_pitch` 逐字段一致
            // （判据 `tests/contract.rs::extension_argument_constraints_match_the_registry`
            // 双向核对属性集合 / 类型 / 必填集合）。
            param("trackId", "string", true, "目标音轨 id（26 字符 ULID）"),
            param(
                "clipId",
                "string",
                true,
                "目标音频片段 id（26 字符 ULID，`clip_pool` 的键）",
            ),
            param(
                "keyRoot",
                "integer",
                true,
                "目标调性根音 0–11（C=0）；越界 ⇒ `INVALID_PARAMETER_RANGE`",
            ),
            enum_bounded_param(
                "scale",
                true,
                "音阶名：`major` | `minor` | `chromatic` | `harmonicMinor` | `dorian` | `mixolydian` | `pentatonicMajor` | `pentatonicMinor`；其它值 ⇒ `INVALID_PARAMETER_RANGE`",
                correct_pitch_scales,
                None,
                Some(200),
            ),
            enum_param(
                "mode",
                false,
                "校正模式：`snapNotes`（缺省，v1 只执行它）；`regenerate` / `notesOnly` 须先探针验证，给了即 `INVALID_PARAMETER_RANGE`",
                correct_pitch_modes,
            ),
            param("tuningHz", "number", false, "A4 频率 Hz（缺省 440）"),
            param(
                "autoMerge",
                "boolean",
                false,
                "交付时是否立即合并提案（缺省 false：只出提案；true 时当场合并，像 `yeban_load_plugin`）",
            ),
            param(
                "predictOnly",
                "boolean",
                false,
                "只预测不交付（缺省 false）：真跑一遍导入→F0→调音→读谱，只返回预测音符表，不导出、不交付；与通用 `dryRun` 不同（`dryRun` 只校验参数、不提交）",
            ),
            param(
                "noteOps",
                "array",
                false,
                "`content.editNotes` 的 op 列表（JSON 原样透传；空 = 不做；干跑时只预测）",
            ),
        ],
        errors: &[
            ErrorCode::InvalidParameterRange,
            ErrorCode::IoError,
            ErrorCode::NoActiveProject,
            ErrorCode::TrackNotFound,
            ErrorCode::ClipNotFound,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-OTCP-JOB",
        name: "yeban_correct_pitch_job",
        category: ToolCategory::Query,
        summary: "按 `job_id`（别名 `jobId`）查询音高校正任务状态（进程重启后仍可查）。`succeeded` 时返回音符表与测量读数并按提交时的 `autoMerge` 生成/合并换资产提案；`failed` 时原样返回 `error` 且不改动源片段。响应字段见 outputSchema。",
        scope: Scope::AppAdmin,
        // 按最坏情况：成功后交付走提案路径改工程（与 `svs_job` 同款口径）。
        side_effect: SideEffect::ProjectState,
        params: &[aliased_param(
            "job_id",
            true,
            "校正任务 id（提交时返回的 `job_id`；也接受 camelCase 别名 `jobId`，两者同给且不同值会响亮拒绝）",
            &["jobId"],
        )],
        errors: &[
            ErrorCode::InvalidParameterRange,
            ErrorCode::IoError,
            ErrorCode::EntityNotFound,
            ErrorCode::NoActiveProject,
            ErrorCode::Conflict,
            ErrorCode::RenderFailed,
            ErrorCode::Busy,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-OTCP-NOTES",
        name: "yeban_correct_pitch_notes",
        category: ToolCategory::Query,
        summary: "读某片段最近一次校正的检测音符表（只读）。给 `trackId` + `clipId` 取该片段最近一次校正任务的音符表；给 `contentId` 取该 OpenTune 内容的任务音符表。返回 `{contentId, tuningHz, totalCount, notes:[…]}`。这是 OpenTune **检测到**的音符，不是夜半乐谱（探针会过分割，含短碎片）；无任务时报 `otcpNotesUnavailable`，⛔ 不返回空表。v1 不现算音符（须已有任务收据）。",
        scope: Scope::AppAdmin,
        // 只读：读任务收据里的音符表，不改工程、不落盘、不启动服务端。
        side_effect: SideEffect::ReadOnly,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "片段所属音轨 id（26 字符 ULID；与 `clipId` 成对给）",
            ),
            param(
                "clipId",
                "string",
                false,
                "目标片段 id（26 字符 ULID，`clip_pool` 的键；与 `trackId` 成对给）",
            ),
            param(
                "contentId",
                "string",
                false,
                "OpenTune 内容 id（在途任务的 `contentId`；与 `trackId`/`clipId` 二选一）",
            ),
        ],
        errors: &[
            ErrorCode::InvalidParameterRange,
            ErrorCode::IoError,
            ErrorCode::EntityNotFound,
            ErrorCode::NoActiveProject,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-MOVE-TRACK",
        name: "yeban_move_track",
        category: ToolCategory::Edit,
        summary: "移动音轨在显示顺序里的位置（`Op::MoveTrack` 的 MCP 出口；提案路径，`autoMerge` 可一次调用落 main）。`newIndex` 是显示顺序里的绝对位置（不含主总线）；`oldIndex` 由服务端从当前文档读，调用方不传。等于现位置即 `INVALID_PARAMETER_RANGE`（无操作不建提案），主总线即 `CONFLICT`，越界即 `INDEX_OUT_OF_BOUNDS`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "被移动的音轨 EntityId（26 字符 ULID）（⭐ T-FIX-563：也可改用 `trackName` / `trackIndex` 按名/按序号寻址，见同名参数；三者三选一或并存，并存必须指向同一条轨，不一致响亮拒绝；解析出的身份随回执 `data.resolvedIds.trackId` 回显）",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "要移动的音轨在显示顺序里的位置（源轨，与 `newIndex` 同一标尺，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
            ),
            param(
                "newIndex",
                "integer",
                true,
                "移动后在显示顺序里的位置（0..显示轨数，不含主总线）；等于现位置即 INVALID_PARAMETER_RANGE，越界即 INDEX_OUT_OF_BOUNDS",
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true`。",
            ),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\\\"merge proposal {id}\\\"`",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::IndexOutOfBounds,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-COMPARE-SNAPSHOT",
        name: "compare_song_snapshots",
        category: ToolCategory::Query,
        summary: "返回两版 Songmap 快照的 A/B Diff: 逐小节差值 (Δ = B − A, 小数口径与 `get_song_overview` 同) + 新增/删除小节 + 异常与重复条目的增减 + 结构摘要变化。快照 = `get_song_overview` 的 `data` 原样: 先取修改前快照 A, 改谱后再取当前版 B, 两份原样传进来。只比小节级: 任一快照含拍级行 ⇒ `INVALID_PARAMETER_RANGE` (`reason:\"snapshotMismatch\"`); 两版 `schema_version`/`band_definitions_hz` 不等 ⇒ 同码; 两版 `project_id` 不等或任一缺失 ⇒ 同码 (`field:\"project_id\"`, 无法证明同一工程时一律拒绝); 快照形状非法 ⇒ 同码 (`reason:\"invalidSnapshot\"`)。只读: 纯函数, 不要求活跃工程、不改工程、不落盘。",
        scope: Scope::AppAdmin,
        // 只读：对两份入参快照做纯算术，不改工程、不落盘。
        side_effect: SideEffect::ReadOnly,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的
            // `definitions.ExtensionToolArguments.$defs.compare_song_snapshots` 逐字段一致
            // （判据 `tests/contract.rs::extension_argument_constraints_match_the_registry`
            // 双向核对属性集合 / 类型 / 必填集合）。
            param(
                "snapshot_a",
                "object",
                true,
                "修改前的快照：`get_song_overview` 的 `data`（`SongOverview`，schema 1.1）原样；非对象 ⇒ 协议层 `-32602`（注册表类型先拒），形状非法 ⇒ `INVALID_PARAMETER_RANGE`（`reason: \"invalidSnapshot\"`）",
            ),
            param(
                "snapshot_b",
                "object",
                true,
                "当前版的快照：`get_song_overview` 的 `data`（`SongOverview`，schema 1.1）原样；与 `snapshot_a` 同口径（版本 / 频段定义 / 小节级）",
            ),
        ],
        errors: &[ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-PHASE-ALIGN-AUTO",
        name: "yeban_auto_align_tracks",
        category: ToolCategory::Edit,
        summary: "自动相位对齐：对两轨 solo 渲染做归一化互相关，测延时 `lagSamples` 并经提案路径给先到轨施加正延时（反相时翻目标轨极性）。`apply` 缺省 true（false 只测不写），`autoMerge` 缺省 false；|ρ| < 0.3 ⇒ `lowCorrelation`，超 ±4800 采样 ⇒ `compensationOutOfRange`；未注入 provider ⇒ `CONFLICT` + `providerUnavailable`。",
        scope: Scope::AppAdmin,
        // 提案路径：建提案（ProjectState），autoMerge 时同一调用内合并；⛔ 不直写 main。
        side_effect: SideEffect::ProjectState,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的 `$defs.yeban_auto_align_tracks` 逐字段一致
            // （判据 `tests/contract.rs::extension_argument_constraints_match_the_registry`
            // 双向核对属性集合 / 类型 / 必填集合）。
            param(
                "referenceTrackId",
                "string",
                true,
                "基准轨 EntityId（26 字符 ULID）；时间锚点：补偿只延时先到的轨，基准轨是被对齐的参照",
            ),
            param(
                "targetTrackId",
                "string",
                true,
                "目标轨 EntityId（26 字符 ULID）；须与基准轨不同，相同 ⇒ `INVALID_PARAMETER_RANGE` + `sameReferenceAndTarget`；音轨不存在 ⇒ `TRACK_NOT_FOUND`",
            ),
            param(
                "maxLagMs",
                "number",
                false,
                "最大搜索延时（毫秒，缺省 50；须 > 0 且折算 ≤ 4800 采样；越界 ⇒ `INVALID_PARAMETER_RANGE` + `maxLagOutOfRange`）",
            ),
            param(
                "apply",
                "boolean",
                false,
                "缺省 true = 有补偿时建提案；false = 只测量、不建提案（响应仍带完整测量字段，`applied: false`）",
            ),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案；true = 同一次调用内背靠背执行既有的合并实现（与 `yeban_edit_notes` 同一条纪律）",
            ),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]：`autoMerge` 合并提交的信息，只随 `autoMerge:true` 生效；缺省同手动合并的既有缺省",
                None,
                Some(2000),
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::TrackNotFound,
            ErrorCode::Conflict,
            ErrorCode::RenderFailed,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-DRUM-GENERATE",
        name: "yeban_generate_drum_pattern",
        category: ToolCategory::Edit,
        summary: "按 26 种内置风格与乐句角色生成鼓型并落成 MIDI 片段（提案路径，`autoMerge` 可直接落 main），同参数同 `seed` 逐字节复现。`trackId` 缺省时新建鼓轨，目标轨无音源时按风格族装默认鼓组；未知风格 ⇒ `STYLE_NOT_FOUND`（附 `availableStyles`）；响应字段见 outputSchema。",
        scope: Scope::AppAdmin,
        // 提案路径：建提案（ProjectState），autoMerge 时同一调用内合并；⛔ 不直写 main。
        side_effect: SideEffect::ProjectState,
        params: &[
            // 必须与 `schemas/mcp-tools.schema.json` 的 `$defs.yeban_generate_drum_pattern` 逐字段一致
            // （判据 `tests/contract.rs::extension_argument_constraints_match_the_registry`
            // 双向核对属性集合 / 类型 / 必填集合）。
            param(
                "style",
                "string",
                true,
                "风格预置 id（出厂 26 个：trap/drill/phonk/lofi/boombap/afro-house/guofeng-pop/kpop/house/techno/edm/pop/rock/jazz/funk/city-pop/rnb/hiphop/pluggnb/amapiano/melodic-techno/rage/tech-house/speed-garage/bedroom-pop/anison）；不存在 ⇒ STYLE_NOT_FOUND",
            ),
            enum_param(
                "loop",
                false,
                "乐句角色（缺省 main_a）：intro 引子、main_a 主循环甲、main_b 主循环乙、sparse 简版、busy 繁版、breakdown 间奏、drop 高潮、fill_phrase 过门乐句。",
                || {
                    yeban_theory::DrumLoopRole::ALL
                        .iter()
                        .map(|role| role.as_str().to_owned())
                        .collect()
                },
            ),
            param(
                "trackId",
                "string",
                false,
                "目标音轨 EntityId（26 字符 ULID）；缺省 = 新建一条鼓轨（含到主总线的路由）；音轨不存在 ⇒ TRACK_NOT_FOUND",
            ),
            param(
                "complexity",
                "integer",
                false,
                "复杂度 0..=100（缺省 50）：<34 只出核心层、34..=66 加标准层、>=67 全层 + 军鼓鬼音（种子驱动）；越界 ⇒ INVALID_PARAMETER_RANGE",
            ),
            param(
                "intensity",
                "integer",
                false,
                "强度 0..=100（缺省 80）：力度缩放（100 = 预置原力度，0 = 压到 55%）；越界 ⇒ INVALID_PARAMETER_RANGE",
            ),
            param(
                "swingPermille",
                "integer",
                false,
                "摇摆千分比 500..=1000（500 = 平直）；缺省 = 风格预置定值；越界 ⇒ INVALID_PARAMETER_RANGE",
            ),
            param(
                "seed",
                "integer",
                false,
                "生成种子（缺省 0）：同种子 + 同参数 ⇒ 片段逐字节一致；驱动鬼音层",
            ),
            param(
                "bars",
                "integer",
                false,
                "生成小节数 1..=16（缺省 4；预置 pattern 循环取用）；越界 ⇒ INVALID_PARAMETER_RANGE",
            ),
            param(
                "fill",
                "boolean",
                false,
                "缺省 true = 在结尾使用过门乐句；选择 fill_phrase 时直接生成过门乐句；false = 全程主 pattern",
            ),
            param("startTick", "integer", false, "摆放起始 tick（缺省 0）"),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]: 缺省 false = 逐字节不变 (只建提案, `pendingMerge:true`)。true = 同一次调用内背靠背执行既有的 `yeban_merge_proposal` 合并实现, 响应 = 提案回执 ⊕ 合并回执",
            ),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\\\"merge proposal {id}\\\"`",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::StyleNotFound,
            ErrorCode::TrackNotFound,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-EXPORT-LOGIC",
        name: "yeban_export_logic",
        category: ToolCategory::Edit,
        summary: "把活跃工程原子导出为 Logic Pro `.logicx` bundle（缺后缀自动补齐），响应字段见 outputSchema。落点被普通文件/目录冲突 ⇒ `INVALID_PARAMETER_RANGE` 不落盘；须启用 `experimental-logic-export`，否则回 `RENDER_FAILED` + `featureNotCompiled`；`dryRun` 仅返回实测字节与损失表。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[bounded_param(
            "path",
            "string",
            true,
            "`.logicx` bundle 目录；缺后缀时自动补（已有 `.logicx` 不重复加）。已存在但不是目录 ⇒ `INVALID_PARAMETER_RANGE`（notADirectory）；父级不是目录 ⇒ 同样拒绝；不存在时在写盘时创建（dryRun 不创建）",
            None,
            Some(1024),
        )],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
            ErrorCode::RenderFailed,
            ErrorCode::IoError,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-EXPORT-ALS",
        name: "yeban_export_als",
        category: ToolCategory::Edit,
        summary: "把活跃工程原子导出为 Ableton Live `.als`（Gzip XML），响应字段见 outputSchema。`path` 为目录或父目录不存在时拒绝落盘（不自动建父目录）；须启用 `experimental-als-export`，否则回 `RENDER_FAILED` + `featureNotCompiled`；`dryRun` 仅返回实测字节与损失表。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[bounded_param(
            "path",
            "string",
            true,
            "`.als` 文件落点。目标是目录 ⇒ `INVALID_PARAMETER_RANGE`（targetIsDirectory）；父级不是目录 ⇒ `INVALID_PARAMETER_RANGE`；父目录不存在 ⇒ `IO_ERROR`（parentDirectoryMissing）；已存在的普通文件按 GUI 同口径原子覆盖",
            None,
            Some(1024),
        )],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
            ErrorCode::RenderFailed,
            ErrorCode::IoError,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-RENDER-MASTER-START",
        name: "yeban_render_master_start",
        category: ToolCategory::LongTask,
        summary: "启动**异步**母带渲染并立即返回 `renderId`；参数与 `yeban_render_master` 完全一致。渲染在后台执行同一份 `render::build` ＋ 原子落盘，因此 `done` 的 `result` 与同步渲染同路径、同 `sha256` / `masterDigest`。⭐ `contributions:true` 的成本 = 1 次基线 ＋ 每条未静音非 master 轨各 1 次额外整曲渲染（`1 + N`），启动响应与状态查询都带 `contributions.extraRenders` / `mode` / `costNote`，阶段为 `master` → `contributions` → `writing`。客户端超时后用 `yeban_render_master_status` 续查，⛔ 不靠 timeout 猜。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: RENDER_MASTER_PARAMS,
        errors: &[
            ErrorCode::RenderFailed,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-RENDER-MASTER-STATUS",
        name: "yeban_render_master_status",
        category: ToolCategory::Query,
        summary: "按 `renderId` 查询异步母带渲染：`state` = `rendering` / `done` / `failed`，`phase` = `master` / `contributions` / `writing` / `done` / `failed`，并带 `phaseHistory`。`done` 时 `result` 与同步 `yeban_render_master` 的 `data` 同形（含 `path` / `sha256` / `masterDigest`）；`failed` 时 `reason` 带 `code` / `message` / `data` / `correctiveHint`。`contributions.enabled:true` 时带 `mode:\"perTrackRerender\"`、`extraRenders`、`tracksCompleted/tracksTotal`、`currentTrack` 与成本说明。未知 `renderId` ⇒ `ENTITY_NOT_FOUND` + `reason:\"renderNotFound\"` + `knownRenderIds`，⛔ 不静默等待。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[param(
            "renderId",
            "string",
            true,
            "`yeban_render_master_start` 返回的任务身份（ULID 字符串）；未知 id 响亮失败",
        )],
        errors: &[ErrorCode::EntityNotFound],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-FREEZE-TRACK",
        name: "yeban_freeze_track",
        category: ToolCategory::Edit,
        summary: "冻结一条轨并走既有烘焙渲染旁路（`Op::SetTrackFrozen` 的 MCP 出口；冻结 S4）。`oldFrozen` 由服务端从当前工程读，调用方不传；重复冻结 ⇒ `CONFLICT` + `reason:\"alreadyFrozen\"` + `hint:\"call yeban_unfreeze_track first\"`。缺省建提案，`autoMerge:true` 可同次合并落工程；冻结后只接受混音（mute/solo）与解冻操作，内容编辑会被模型拒绝。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                true,
                "要冻结的音轨 EntityId（26 字符 ULID）；不存在 ⇒ TRACK_NOT_FOUND",
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷（审查用途），缺省 false",
            ),
            param(
                "autoMerge",
                "boolean",
                false,
                "缺省 false = 只建提案；true = 同次调用合并落工程",
            ),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "`autoMerge:true` 时的合并提交信息",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::Conflict,
            ErrorCode::InvalidParameterRange,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-UNFREEZE-TRACK",
        name: "yeban_unfreeze_track",
        category: ToolCategory::Edit,
        summary: "解冻一条轨，恢复实时渲染（`Op::SetTrackFrozen` 的 MCP 出口；冻结 S4）。`oldFrozen` 由服务端从当前工程读，调用方不传；对未冻结的轨解冻 ⇒ `CONFLICT` + `reason:\"notFrozen\"` + `hint:\"call yeban_freeze_track first\"`。落盘归一为 `frozen: None`（未冻结），工程字节回到默认形状。缺省建提案，`autoMerge:true` 可同次合并落工程。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                true,
                "要解冻的音轨 EntityId（26 字符 ULID）；不存在 ⇒ TRACK_NOT_FOUND",
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷（审查用途），缺省 false",
            ),
            param(
                "autoMerge",
                "boolean",
                false,
                "缺省 false = 只建提案；true = 同次调用合并落工程",
            ),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "`autoMerge:true` 时的合并提交信息",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::Conflict,
            ErrorCode::InvalidParameterRange,
        ],
    },
];

/// 按名查找工具（`const` 数组上的线性查找；52 个元素，无需哈希表）。
#[must_use]
pub fn tool(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|spec| spec.name == name)
}

/// 按规范 ID 查找工具。
#[must_use]
pub fn tool_by_spec_id(spec_id: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|spec| spec.spec_id == spec_id)
}

/// 工具名清单，规范顺序。
#[must_use]
pub fn tool_names() -> Vec<&'static str> {
    TOOLS.iter().map(|spec| spec.name).collect()
}

/// 规范 ID 清单，规范顺序。
#[must_use]
pub fn spec_ids() -> Vec<&'static str> {
    TOOLS.iter().map(|spec| spec.spec_id).collect()
}

/// 某个错误码在工具表格里被哪些工具声明。
#[must_use]
pub fn tools_declaring(error: ErrorCode) -> Vec<&'static str> {
    TOOLS
        .iter()
        .filter(|spec| spec.errors.contains(&error))
        .map(|spec| spec.name)
        .collect()
}

/// `tools/list` 显式分页时的默认页大小（T-FIX-832 / T-FIX-1738）。
///
/// 为什么是 5：实测——`yeban_edit_notes` 一个描述符就 141,496 字节，占整表
/// 310,171 字节的 46%，且它在表里排第 6（下标 5）；于是 10 条一页的首响应仍有
/// 215,689 字节，5 条一页的首响应只有 32,179 字节（`yeban_open_project` …
/// `yeban_propose_section`）。T-FIX-1738 起**缺省不再分页**：一次返回全集，
/// 这个 5 只在客户端显式给 `cursor`（未给 `pageSize`）时作为续页大小。
pub const TOOLS_LIST_PAGE_SIZE: usize = 5;

/// `tools/list` 分页游标的前缀（不透明串：客户端只应原样回传，不得解析）。
const TOOLS_LIST_CURSOR_PREFIX: &str = "tools-list:";

/// 工具级描述的字符上限（T-FIX-2006324）：最长的几条 summary 把历史实现细节
/// 也塞进了 `tools/list`，每条要随 54 个工具全量发送。这里只截工具级摘要，
/// 参数/输出 schema 的详细约束仍保留；带判据逐字关键词的摘要原样不截。
const TOOL_DESCRIPTION_MAX_CHARS: usize = 140;

/// 工具级摘要的逐字保留标记：命中任一标记就跳过截断（判据按这些句子钉契约）。
const TOOL_DESCRIPTION_KEEP: [&str; 8] = [
    "stdio 活跃工程每进程独立",
    "形态 B",
    "engineUnavailable",
    "没有裸 `seed`",
    "未合并提案随工程容器落盘",
    "本调用永远写入隔离提案分支",
    "直接提交",
    "官方 nightly/release 默认档已含",
];

fn compact_tool_description(text: &str) -> String {
    if TOOL_DESCRIPTION_KEEP
        .iter()
        .any(|marker| text.contains(marker))
        || text.chars().count() <= TOOL_DESCRIPTION_MAX_CHARS
    {
        return text.to_owned();
    }
    format!(
        "{}…",
        text.chars()
            .take(TOOL_DESCRIPTION_MAX_CHARS)
            .collect::<String>()
    )
}

/// MCP `tools/list` 的结果：`{"tools":[…]}`（顺序 = 规范顺序，逐字节稳定）。
///
/// 结果缓存（[`OnceLock`]）：`TOOLS` 是编译期常量，描述符逐字节稳定，
/// 每次重建只是重复分配。调用方只把返回值当作只读响应体使用，不修改。
///
/// 预算瘦身：仅压缩 `description` 文案，不改键、类型、必填与分支结构。
/// 逐字判据依赖的关键词所在说明原样保留，其余超过 125 字符的说明截断。
fn compact_catalog_descriptions(value: &mut Value) {
    const KEEP: [&str; 6] = [
        "顶层 `clipId`",
        "整片段",
        "每个",
        "展开",
        "半音",
        "未合并提案随工程容器落盘",
    ];
    match value {
        Value::Object(map) => {
            if let Some(Value::String(text)) = map.get_mut("description")
                && !KEEP.iter().any(|marker| text.contains(marker))
                && text.chars().count() > 125
            {
                *text = format!("{}…", text.chars().take(125).collect::<String>());
            }
            for child in map.values_mut() {
                compact_catalog_descriptions(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                compact_catalog_descriptions(item);
            }
        }
        _ => {}
    }
}

/// 返回 `tools/list` 的完整清单（按需缓存）。
pub fn catalog() -> Value {
    use std::sync::OnceLock;
    static CACHED: OnceLock<Value> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let mut map = Map::new();
            map.insert(
                "tools".to_owned(),
                Value::Array(TOOLS.iter().map(ToolSpec::descriptor).collect()),
            );
            if let Some(Value::Array(tools)) = map.get_mut("tools") {
                for tool in tools {
                    for key in ["inputSchema", "outputSchema"] {
                        if let Some(schema) = tool.get_mut(key) {
                            compact_catalog_descriptions(schema);
                        }
                    }
                    // `yeban_edit_notes` 的 `ops` 是钉住的机器可读契约，不参与截断：
                    // effect_contract 要求发布出去的 `ops.items` 与
                    // `op_schema::ops_items()` 逐字相同（`op_schema_is_the_same_object_the_catalog_publishes`），
                    // 且参数分支描述必须保留“值域”（`the_published_effect_contract_carries_name_range_unit_and_default`）。
                    // 截断会改写描述、丢值域，所以这里把 `ops.items` 恢复为未经截断的直接构造结果；
                    // 其余工具与本工具的其余 schema 仍按预算截断。
                    if tool.get("name").and_then(Value::as_str) == Some("yeban_edit_notes")
                        && let Some(items) = tool
                            .get_mut("inputSchema")
                            .and_then(|schema| schema.get_mut("properties"))
                            .and_then(|props| props.get_mut("ops"))
                            .and_then(|ops| ops.get_mut("items"))
                    {
                        *items = crate::op_schema::ops_items();
                    }
                }
            }
            Value::Object(map)
        })
        .clone()
}

/// `tools/list` 的缺省全集、显式分页与按名拉取（T-FIX-832 / T-FIX-1738）。
///
/// `params` 缺省、`{}`、`{"cursor": null}` ⇒ **一次返回全部工具**（MCP 标准客户端
/// 不翻页也不应静默丢工具）。显式 `{"pageSize": N}` ⇒ 第一页；显式
/// `{"cursor": "<nextCursor>"}` ⇒ 续页（未给 `pageSize` 时续页大小仍取
/// [`TOOLS_LIST_PAGE_SIZE`]）。`{"name": "<工具名>"}` ⇒ 只要该工具的完整描述符
///（与 [`catalog()`] 里那一条逐字节相同——按名拉取就是从整表里切片，不另造
/// schema）。`name` 与 `cursor` / `pageSize` 不可同给；未知键、非法 `cursor`、
/// 非法 `pageSize`、未知工具名均响亮拒绝（`Err` 的文本由分发层按 `-32602` 回）。
///
/// 形状：
/// - 全集：`{"tools": […], "total": TOOL_COUNT}`（不带 `nextCursor`）；
/// - 显式分页：`{"tools": […], "total": TOOL_COUNT, "nextCursor": "…"}`（最后一页
///   不带 `nextCursor`）；
/// - 按名：`{"tools": [描述符]}`（不带 `nextCursor`/`total`）。
///
/// 工具顺序恒等于 [`catalog()`]。
pub fn tools_list(params: Option<&Value>) -> Result<Value, String> {
    let mut name: Option<&str> = None;
    let mut cursor: Option<&str> = None;
    let mut page_size: Option<usize> = None;
    if let Some(params) = params {
        let Value::Object(map) = params else {
            return Err("tools/list 的 params 必须是对象".to_owned());
        };
        for (key, value) in map {
            match key.as_str() {
                "name" => {
                    let Some(text) = value.as_str() else {
                        return Err("tools/list 的 name 必须是字符串".to_owned());
                    };
                    name = Some(text);
                }
                "cursor" => {
                    // 显式 null 按缺省处理（JSON-RPC 惯例：null = 未提供）。
                    if value.is_null() {
                        continue;
                    }
                    let Some(text) = value.as_str() else {
                        return Err("tools/list 的 cursor 必须是字符串".to_owned());
                    };
                    cursor = Some(text);
                }
                "pageSize" => {
                    // 显式 null 同样按缺省处理。
                    if value.is_null() {
                        continue;
                    }
                    let Some(size) = value.as_u64() else {
                        return Err("tools/list 的 pageSize 必须是正整数".to_owned());
                    };
                    let size = usize::try_from(size)
                        .map_err(|_| "tools/list 的 pageSize 超出平台整数范围".to_owned())?;
                    if size == 0 || size > TOOL_COUNT {
                        return Err(format!(
                            "tools/list 的 pageSize 必须在 1..={TOOL_COUNT}（实际 {size}）"
                        ));
                    }
                    page_size = Some(size);
                }
                other => {
                    return Err(format!(
                        "tools/list 不认识参数 `{other}`（只认 name / cursor / pageSize）"
                    ));
                }
            }
        }
    }
    if name.is_some() && (cursor.is_some() || page_size.is_some()) {
        return Err(
            "tools/list 的 name 与 cursor/pageSize 不可同传：按名拉取时不要给分页参数".to_owned(),
        );
    }
    let tools = catalog()["tools"]
        .as_array()
        .expect("catalog().tools 是数组")
        .clone();
    if let Some(name) = name {
        let Some(descriptor) = tools.iter().find(|tool| tool["name"] == name) else {
            return Err(format!(
                "tools/list 未知工具名 `{name}`（共 {TOOL_COUNT} 个工具）"
            ));
        };
        let mut result = Map::new();
        result.insert("tools".to_owned(), Value::Array(vec![descriptor.clone()]));
        return Ok(Value::Object(result));
    }
    let explicit_page = cursor.is_some() || page_size.is_some();
    let page_size = page_size.unwrap_or(TOOLS_LIST_PAGE_SIZE);
    let offset = match cursor {
        None => 0,
        Some(text) => parse_tools_list_cursor(text, page_size)?,
    };
    // 无 cursor、无显式 pageSize：一次回全集；分页只由显式参数触发。
    let end = if explicit_page {
        (offset + page_size).min(TOOL_COUNT)
    } else {
        TOOL_COUNT
    };
    let mut result = Map::new();
    result.insert(
        "tools".to_owned(),
        Value::Array(tools[offset..end].to_vec()),
    );
    result.insert("total".to_owned(), Value::from(TOOL_COUNT));
    if end < TOOL_COUNT {
        result.insert(
            "nextCursor".to_owned(),
            Value::from(format!("{TOOLS_LIST_CURSOR_PREFIX}{end}")),
        );
    }
    Ok(Value::Object(result))
}

/// 解析 `tools/list` 的分页游标（T-FIX-832）：只接受服务端发出的 `nextCursor`
///（`tools-list:<页边界偏移>`）；其余一律响亮拒绝。
fn parse_tools_list_cursor(cursor: &str, page_size: usize) -> Result<usize, String> {
    let Some(rest) = cursor.strip_prefix(TOOLS_LIST_CURSOR_PREFIX) else {
        return Err(format!(
            "tools/list 的 cursor 非法：`{cursor}`（应为服务端发出的 nextCursor）"
        ));
    };
    let offset: usize = rest
        .parse()
        .map_err(|_| format!("tools/list 的 cursor 非法：`{cursor}`（偏移必须是十进制整数）"))?;
    if offset >= TOOL_COUNT || !offset.is_multiple_of(page_size) {
        return Err(format!(
            "tools/list 的 cursor 越界或不在页边界：`{cursor}`（共 {TOOL_COUNT} 个工具，每页 {page_size} 条）"
        ));
    }
    Ok(offset)
}

impl ToolSpec {
    /// MCP 工具描述符（`tools/list` 的一项）。
    #[must_use]
    pub fn descriptor(&self) -> Value {
        let mut map = Map::new();
        map.insert("name".to_owned(), Value::from(self.name));
        // T-FIX-1980：构建前提类工具在 tools/list 阶段就广播前置条件，客户端调用前
        // 即可知道当前构建未必可用（⛔ 不等撞到错误才发现、误判成硬件冲突反复重试）。
        // 事实源是常量，判据按常量核对，summary 与 schema description 两处同步。
        let build_note = if self.spec_id == "MCP-TOOL-EXT-MIDI-INPUT" {
            format!("\n\n{}", MIDI_INPUT_BUILD_FEATURE_NOTE)
        } else {
            String::new()
        };
        let summary = compact_tool_description(self.summary);
        let description = format!(
            "{}{}\n\n读 `data`；错误读 `result.error` 与 `data.nextStep`。",
            summary, build_note
        );
        map.insert("description".to_owned(), Value::from(description));
        map.insert("inputSchema".to_owned(), self.input_schema());
        // #176（#174 坑⑥）：成功响应的 `data` 形状由 `crate::output_schema`
        // 派生。没声明形状的工具**不广播**这个键（⛔ 不拿空对象冒充）。
        if let Some(schema) = crate::output_schema::for_tool(self.name) {
            map.insert("outputSchema".to_owned(), schema);
        }
        let mut annotations = Map::new();
        annotations.insert("specId".to_owned(), Value::from(self.spec_id));
        annotations.insert("requiredScope".to_owned(), Value::from(self.scope.as_str()));
        annotations.insert(
            "sideEffect".to_owned(),
            Value::from(self.side_effect.as_str()),
        );
        annotations.insert("dryRunSupported".to_owned(), Value::from(true));
        annotations.insert(
            "sideEffecting".to_owned(),
            Value::from(self.side_effect.is_side_effecting()),
        );
        annotations.insert("idempotent".to_owned(), Value::from(true));
        annotations.insert(
            "errorCodes".to_owned(),
            Value::Array(
                self.errors
                    .iter()
                    .map(|code| Value::from(code.as_str()))
                    .collect(),
            ),
        );
        map.insert("annotations".to_owned(), Value::Object(annotations));
        Value::Object(map)
    }

    /// T-FIX-956：`point` 的嵌套 schema。上界 = `u64::MAX`，与运行时
    /// `parse_point` 的 `as_u64()` 同一口径（没有业务上限，⛔ 不另造一套）。
    #[must_use]
    pub fn automation_point_schema() -> Value {
        serde_json::json!({
            "properties": {
                "tick": {
                    "type": "integer",
                    "minimum": 0_u64,
                    "maximum": u64::MAX,
                },
                "value": { "type": "number" },
                "curve": {
                    "type": "string",
                    "enum": crate::domain::extension_pure::CURVE_NAMES,
                },
            },
            "required": ["tick", "value"],
        })
    }

    /// T-FIX-1732：`yeban_open_project` 的 `timeSignature` 值 schema
    /// （两形 `anyOf`：`"N/D"` 文本 / `{numerator, denominator}` 对象）。
    ///
    /// 对象形就是 `yeban_query_project` 的回读形状 ⇒ 客户端可把回读值原样写回；
    /// 文本形保留乐手写法与既有客户端兼容。`type` 必须是两形并集
    /// （`["string","object"]`），否则读 schema 的客户端会把对象当非法。
    #[must_use]
    pub fn time_signature_schema() -> Value {
        serde_json::json!({
            "type": ["string", "object"],
            "anyOf": [
                {
                    "type": "string",
                    "pattern": "^[0-9]+/[0-9]+$",
                    "description": "写侧文本形：\"N/D\"（例 \"3/4\"、\"6/8\"）；值域由 TimeSignature::validate 判决",
                },
                {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["numerator", "denominator"],
                    "properties": {
                        "numerator": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 32,
                            "description": "分子 1..=32",
                        },
                        "denominator": {
                            "type": "integer",
                            "enum": [1, 2, 4, 8, 16, 32],
                            "description": "分母 ∈ {1,2,4,8,16,32}",
                        },
                    },
                    "description": "写侧对象形 = yeban_query_project 的回读形状，可原样写回",
                },
            ],
            "description": "写侧接受 \"N/D\" 文本或 {numerator,denominator} 对象；读侧（yeban_query_project/回执）恒为对象",
        })
    }

    /// T-FIX-956：`ticks` 的 items 约束与条数护栏。上界同 `point.tick`；
    /// `maxItems` 直接取运行时常量 `MAX_READ_TICKS`，⛔ 不手抄 256。
    #[must_use]
    pub fn automation_ticks_schema() -> Value {
        serde_json::json!({
            "items": {
                "type": "integer",
                "minimum": 0_u64,
                "maximum": u64::MAX,
            },
            "maxItems": crate::domain::automation::MAX_READ_TICKS,
        })
    }

    /// 由注册表**派生**的 JSON Schema（`type: object` + `properties` + `required`）。
    ///
    /// 契约里的 `definitions.ToolCall.properties.arguments` 只声明了 `dryRun` /
    /// `idempotencyKey` 两个公共键；各工具的真实参数在架构 §7.2 的表格里。
    /// 这里把两处合成一份 schema，作为 `tools/list` 的 `inputSchema` ——
    /// **注册表即契约的唯一实现**，不存在第二份手写 schema 会漂移。
    #[must_use]
    pub fn input_schema(&self) -> Value {
        let mut properties = Map::new();
        let mut required: Vec<Value> = Vec::new();
        let mut any_of: Vec<Value> = Vec::new();
        for spec in self.all_params() {
            // 有的工具（如 `yeban_edit_notes`）**自己**又声明了一份 `idempotencyKey`
            // （描述文本与公共那份不同）⇒ `properties.insert` 会**覆盖**掉公共那份，
            // 于是公共参数的 `maxLength` 在广播面上**消失**（而校验面仍然生效 ⇒ 两边不一致）。
            // 处置：**合并** —— 描述文本取后者，长度约束**谁有取谁**。
            let mut property = properties
                .get(spec.name)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for key in ["minLength", "maxLength"] {
                if let Some(value) = property.get(key).cloned() {
                    property.insert(key.to_owned(), value);
                }
            }
            property.insert("type".to_owned(), Value::from(spec.json_type));
            property.insert("description".to_owned(), Value::from(spec.doc));
            // D46：注册表即契约的唯一实现 ⇒ 约束也要广播出去（否则 schema 与
            // `tools/list` 各说各话）。
            if let Some(min) = spec.min_len {
                property.insert("minLength".to_owned(), Value::from(min as u64));
            }
            if let Some(max) = spec.max_len {
                property.insert("maxLength".to_owned(), Value::from(max as u64));
            }
            // #156：`array` 参数的 item schema（每个 op 的形状 + 效果器参数契约）。
            // 这是"外部 agent 能发现怎么写 EQ / 混响 / 发送"的那一半 —— 只挂在
            // `params` 的声明上还不够，形状必须能**逐字段读到**。
            if let Some(items) = spec.items {
                property.insert("items".to_owned(), items());
            }
            // T-FIX-655：string 参数的合法值机器可读地广播出去。
            // 枚举由单一真相函数在调用时生成（此处不缓存、不手抄），
            // 与领域层 STYLE_NOT_FOUND 的 availablePresets 同源。
            if let Some(values) = spec.enum_values {
                property.insert(
                    "enum".to_owned(),
                    Value::Array(values().into_iter().map(Value::from).collect()),
                );
            }
            // T-FIX-956：object 嵌套 schema / array 的 items+maxItems 广播。
            // 约束由单一真相函数在调用时生成，与运行时校验共用同一常量。
            if let Some(extra) = spec.extra_schema
                && let Value::Object(map) = extra()
            {
                property.extend(map);
            }
            let canonical_property = Value::Object(property);
            properties.insert(spec.name.to_owned(), canonical_property.clone());
            for alias in spec.aliases {
                let mut alias_property =
                    canonical_property.as_object().cloned().unwrap_or_default();
                alias_property.insert(
                    "description".to_owned(),
                    Value::from(format!(
                        "兼容别名，等价于 `{}`；同给且值不同 ⇒ 解析期响亮拒绝",
                        spec.name
                    )),
                );
                properties.insert((*alias).to_owned(), Value::Object(alias_property));
            }
            if spec.required {
                if spec.aliases.is_empty() {
                    if !required
                        .iter()
                        .any(|value| value.as_str() == Some(spec.name))
                    {
                        required.push(Value::from(spec.name));
                    }
                } else {
                    for candidate in std::iter::once(spec.name).chain(spec.aliases.iter().copied())
                    {
                        let mut branch = Map::new();
                        branch.insert(
                            "required".to_owned(),
                            Value::Array(vec![Value::from(candidate)]),
                        );
                        any_of.push(Value::Object(branch));
                    }
                }
            }
        }
        let mut schema = Map::new();
        schema.insert("type".to_owned(), Value::from("object"));
        schema.insert("properties".to_owned(), Value::Object(properties));
        if !required.is_empty() {
            schema.insert("required".to_owned(), Value::Array(required));
        }
        if !any_of.is_empty() {
            schema.insert("anyOf".to_owned(), Value::Array(any_of));
        }
        schema.insert("additionalProperties".to_owned(), Value::from(false));
        Value::Object(schema)
    }

    /// 把兼容别名规范成规范名。
    ///
    /// 规则：
    /// - 只给别名 ⇒ 插入规范名；
    /// - 规范名与别名同给且值相同 ⇒ 删别名，保留规范名；
    /// - 值不同 ⇒ [`ToolCallError::ConflictingParamAlias`] 响亮拒绝（⛔ 不悄悄挑一个）。
    ///
    /// 归一化发生在 [`Self::validate_arguments`] 之前 ⇒ 类型/必填/长度校验都只跑规范名一份。
    fn normalize_aliases(&self, arguments: &mut Map<String, Value>) -> Result<(), ToolCallError> {
        for spec in self.all_params() {
            for alias in spec.aliases {
                let Some(alias_value) = arguments.remove(*alias) else {
                    continue;
                };
                if let Some(canonical) = arguments.get(spec.name) {
                    if canonical != &alias_value {
                        return Err(ToolCallError::ConflictingParamAlias {
                            name: spec.name.to_owned(),
                            alias: (*alias).to_owned(),
                        });
                    }
                } else {
                    arguments.insert(spec.name.to_owned(), alias_value);
                }
            }
        }
        Ok(())
    }
}

/// `tools/call` 解析 / 校验失败的形状。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ToolCallError {
    /// `params` 不是对象。
    #[error("`params` 必须是对象, 形如 {{\"name\": \"yeban_*\", \"arguments\": {{...}}}}")]
    ParamsNotAnObject,
    /// 缺少 `name`。
    #[error("缺少字符串字段 `name`")]
    MissingName,
    /// `arguments` 缺失（契约 `definitions.ToolCall` 把它列为 required）。
    #[error("缺少对象字段 `arguments` (契约 ToolCall 的必填项)")]
    MissingArguments,
    /// `arguments` 不是对象。
    #[error("`arguments` 必须是 JSON 对象")]
    ArgumentsNotAnObject,
    /// 工具名不在契约枚举里。
    #[error("工具 `{name}` 不在契约工具集中")]
    UnknownTool {
        /// 传入的工具名。
        name: String,
    },
    /// 缺少必填参数。
    #[error("缺少必填参数 `{name}`")]
    MissingParam {
        /// 参数名。
        name: String,
    },
    /// 参数类型不对。
    #[error("参数 `{name}` 类型非法, 期望 `{expected}`")]
    InvalidParam {
        /// 参数名。
        name: String,
        /// 期望的 JSON 类型。
        expected: &'static str,
    },
    /// 字符串参数**长度越界**（`minLength` / `maxLength`，Unicode 码点计数）。
    #[error("参数 `{name}` 长度越界 (minLength = {min:?}, maxLength = {max:?})")]
    ParamLengthOutOfRange {
        /// 参数名。
        name: String,
        /// 契约声明的下界。
        min: Option<usize>,
        /// 契约声明的上界。
        max: Option<usize>,
    },
    /// 兼容别名与规范名同给且值不同。
    #[error(
        "参数 `{alias}` 与规范名 `{name}` 同时出现且值不同；只给一个（`{alias}` 是 `{name}` 的别名）"
    )]
    ConflictingParamAlias {
        /// 规范名。
        name: String,
        /// 别名。
        alias: String,
    },
    /// 未知参数。
    #[error("未知参数 `{name}`")]
    UnknownParam {
        /// 参数名。
        name: String,
    },
}

/// 一次已解析并校验过的工具调用。
#[derive(Clone, Debug)]
pub struct ToolCall {
    /// 命中的工具规范。
    pub tool: &'static ToolSpec,
    /// 实参。
    pub arguments: Map<String, Value>,
}

impl ToolCall {
    /// 由 `tools/call` 的 `params` 解析并**校验**。
    ///
    /// # Errors
    ///
    /// 见 [`ToolCallError`]。
    pub fn from_params(params: Option<&Value>) -> Result<Self, ToolCallError> {
        let Some(Value::Object(object)) = params else {
            return Err(ToolCallError::ParamsNotAnObject);
        };
        let name = match object.get("name") {
            Some(Value::String(name)) => name.as_str(),
            _ => return Err(ToolCallError::MissingName),
        };
        let mut arguments = match object.get("arguments") {
            Some(Value::Object(arguments)) => arguments.clone(),
            Some(_) => return Err(ToolCallError::ArgumentsNotAnObject),
            None => return Err(ToolCallError::MissingArguments),
        };
        let Some(tool) = tool(name) else {
            return Err(ToolCallError::UnknownTool {
                name: name.to_owned(),
            });
        };
        tool.normalize_aliases(&mut arguments)?;
        tool.validate_arguments(&arguments)?;
        Ok(Self { tool, arguments })
    }

    /// `dryRun` 是否为真。
    #[must_use]
    pub fn is_dry_run(&self) -> bool {
        self.arguments
            .get(DRY_RUN_PARAM)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// 幂等键（空字符串按"未提供"处理，理由见 [`crate::dispatch`]）。
    #[must_use]
    pub fn idempotency_key(&self) -> Option<&str> {
        self.arguments
            .get(IDEMPOTENCY_KEY_PARAM)
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty())
    }

    /// 去掉公共参数后的领域实参（`dryRun` / `idempotencyKey` 不属于领域语义）。
    #[must_use]
    pub fn domain_arguments(&self) -> Map<String, Value> {
        let mut map = self.arguments.clone();
        map.remove(DRY_RUN_PARAM);
        map.remove(IDEMPOTENCY_KEY_PARAM);
        map
    }
}

/// 工具调用的结果，形状对齐 `schemas/mcp-tools.schema.json` 的 `definitions.ToolResponse`。
#[derive(Clone, Debug, PartialEq)]
pub enum ToolResponse {
    /// `{"status":"success","data":{...}}`
    Success {
        /// 领域数据（**必须是对象**，契约要求 `data` 是 object）。
        data: Value,
    },
    /// `{"status":"error","error":{"code":...,"message":...}}`
    Failure {
        /// 领域错误码。
        code: ErrorCode,
        /// 人话信息。
        message: String,
        /// 结构化补充。
        data: Option<Value>,
    },
}

impl ToolResponse {
    /// 成功。
    #[must_use]
    pub fn success(data: Value) -> Self {
        Self::Success { data }
    }

    /// 往成功回执的 `data` 里写入 [`COMMIT_MODEL_KEY`]（`ADR-0032` **D2** 的唯一注入点）。
    ///
    /// 三条口径：
    /// 1. **只作用于 `Success`** —— 失败回执没有"这次属于哪种提交模型"可说（它一位都没施加），
    ///    原样返回；
    /// 2. `data` 不是对象时**不强行造对象**（契约要求成功 `data` 恒为 object，那是别的判据
    ///    守着的事；本函数⛔ 不为了让一个键存在而篡改形状）；
    /// 3. **覆盖式写入** —— 生产代码里⛔ 任何人都不该手写这个键，真出现覆盖就是漂移，
    ///    由 `tests/commit_model.rs` 的取值判据把它抓出来。
    #[must_use]
    pub fn with_commit_model(self, model: &'static str) -> Self {
        match self {
            Self::Success { data } => {
                let mut data = data;
                if let Some(object) = data.as_object_mut() {
                    object.insert(COMMIT_MODEL_KEY.to_owned(), Value::from(model));
                }
                Self::Success { data }
            }
            failure @ Self::Failure { .. } => failure,
        }
    }

    /// 失败。
    #[must_use]
    pub fn failure(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Failure {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// `status` 字段值。
    #[must_use]
    pub const fn status(&self) -> &'static str {
        match self {
            Self::Success { .. } => "success",
            Self::Failure { .. } => "error",
        }
    }

    /// 错误码（成功时为 `None`）。
    #[must_use]
    pub const fn error_code(&self) -> Option<ErrorCode> {
        match self {
            Self::Success { .. } => None,
            Self::Failure { code, .. } => Some(*code),
        }
    }

    /// 契约形状的 JSON 值。
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("status".to_owned(), Value::from(self.status()));
        match self {
            Self::Success { data } => {
                map.insert("data".to_owned(), data.clone());
            }
            Self::Failure {
                code,
                message,
                data,
            } => {
                let mut error = Map::new();
                error.insert("code".to_owned(), Value::from(code.as_str()));
                error.insert("message".to_owned(), Value::from(message.clone()));
                if let Some(data) = data {
                    error.insert("data".to_owned(), data.clone());
                }
                map.insert("error".to_owned(), Value::Object(error));
            }
        }
        Value::Object(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_master_sample_rate_is_optional_and_schema_follows() {
        let spec = tool("yeban_render_master").expect("render_master 已注册");
        let sample_rate = spec.param("sampleRate").expect("sampleRate 参数仍在");
        assert!(
            !sample_rate.required,
            "sampleRate 必须可选（缺省 = 工程采样率）"
        );
        assert!(
            sample_rate.doc.contains("工程采样率"),
            "参数文案必须写明缺省 = 工程采样率: {}",
            sample_rate.doc
        );
        let minimal = serde_json::json!({"format": "wav"});
        spec.validate_arguments(minimal.as_object().expect("object"))
            .expect("省略 sampleRate 必须通过参数校验");
        let required: Vec<&str> = spec
            .required_params()
            .iter()
            .map(|param| param.name)
            .collect();
        assert!(
            !required.contains(&"sampleRate"),
            "required 清单不应再含 sampleRate: {required:?}"
        );
        // tools/list 的 inputSchema 由注册表派生，required 必须同步。
        let schema = spec.input_schema();
        let schema_required = schema["required"].as_array().expect("required 数组");
        assert!(
            !schema_required.iter().any(|value| value == "sampleRate"),
            "inputSchema.required 不应再含 sampleRate: {schema_required:?}"
        );
    }

    #[test]
    fn time_signature_schema_advertises_both_write_shapes_and_accepts_them() {
        let spec = tool("yeban_open_project").expect("open_project 已注册");
        let schema = spec.input_schema();
        let signature = &schema["properties"]["timeSignature"];
        assert_eq!(
            signature["type"],
            serde_json::json!(["string", "object"]),
            "schema.type 必须是两形并集: {signature}"
        );
        let branches = signature["anyOf"].as_array().expect("anyOf 两形");
        assert!(
            branches.iter().any(|branch| {
                branch["type"] == "string" && branch["pattern"] == "^[0-9]+/[0-9]+$"
            }),
            "文本形必须广播 N/D pattern: {branches:?}"
        );
        assert!(
            branches.iter().any(|branch| {
                branch["type"] == "object"
                    && branch["required"] == serde_json::json!(["numerator", "denominator"])
                    && branch["additionalProperties"] == false
            }),
            "对象形必须广播 numerator/denominator 且拒绝未知键: {branches:?}"
        );
        assert!(
            signature["description"]
                .as_str()
                .is_some_and(|text| text.contains("yeban_query_project")),
            "描述必须点名回读来源: {signature}"
        );

        let param = spec.param("timeSignature").expect("参数仍在");
        assert!(param.accepts(&serde_json::json!("3/4")));
        assert!(param.accepts(&serde_json::json!({"numerator": 3, "denominator": 4})));
        assert!(!param.accepts(&serde_json::json!(3)));
    }

    #[test]
    fn registry_has_the_documented_tools_then_the_extensions() {
        assert_eq!(TOOLS.len(), TOOL_COUNT);
        // 前 10 个必须是规范编号（顺序即契约顺序）；其后全是 ADR-0001 D45/D46 的扩展。
        assert_eq!(DOCUMENTED_TOOL_COUNT, 10);
        assert_eq!(
            TOOL_COUNT,
            DOCUMENTED_TOOL_COUNT + EXTENSION_TOOL_COUNT,
            "规格表十个 + D45/D46 的扩展"
        );
        assert_eq!(
            EXTENSION_TOOL_COUNT,
            EXTENSION_NAMES.len(),
            "扩展清单必须与常量同步"
        );
        let expected_ids: Vec<String> = (1..=DOCUMENTED_TOOL_COUNT)
            .map(|index| format!("{SPEC_ID_PREFIX}{index:03}"))
            .chain(EXTENSION_NAMES.iter().map(|name| {
                let spec = tool(name).expect("扩展工具必须注册");
                spec.spec_id.to_owned()
            }))
            .collect();
        let actual_ids: Vec<String> = spec_ids().iter().map(|id| (*id).to_owned()).collect();
        assert_eq!(
            actual_ids, expected_ids,
            "规范 ID 必须是 MCP-TOOL-001..010 顺序，扩展追在其后"
        );
        // 扩展 ID **不许**伪装成编号（`MCP-TOOL-011` 是凭空发明的规范编号）。
        for spec in TOOLS.iter().skip(DOCUMENTED_TOOL_COUNT) {
            assert!(
                spec.spec_id.starts_with(EXTENSION_SPEC_ID_PREFIX),
                "扩展工具的 specId 必须带扩展前缀: {}",
                spec.spec_id
            );
            assert!(
                !spec
                    .spec_id
                    .trim_start_matches(EXTENSION_SPEC_ID_PREFIX)
                    .chars()
                    .all(|c| c.is_ascii_digit()),
                "扩展 ID 不得是纯数字后缀（那会伪装成规范编号）: {}",
                spec.spec_id
            );
        }
        let mut names = tool_names();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), TOOL_COUNT, "工具名不得重复");
        // 规格名例外（跨线契约名，不带 `yeban_` 前缀）：`synthesize_singing` /
        // `svs_job` 的名字由 SVS Phase 1 规格定（服务文档与调用方都按此名），
        // 是 `yeban_` 族之外的第一个工具族；`get_song_overview` 的名字由整曲
        // 总览设计稿 §8.1/§12 定（MCP 工具名就叫它），是第二个；
        // `compare_song_snapshots` 的名字由同一设计稿 §11 定，是第三个。
        // 例外**只此四条**：新增工具仍须 `yeban_` 前缀；对齐守卫的 `TABLE_TOOL_RE`
        // 同步放了这四条（见该脚本注释）。
        const NON_YEBAN_PREFIX_NAMES: [&str; 4] = [
            "synthesize_singing",
            "svs_job",
            "get_song_overview",
            "compare_song_snapshots",
        ];
        for spec in &TOOLS {
            assert!(
                spec.name.starts_with("yeban_") || NON_YEBAN_PREFIX_NAMES.contains(&spec.name),
                "工具名必须是 yeban_*（SVS 两条与 get_song_overview 除外）: {}",
                spec.name
            );
            assert!(!spec.summary.is_empty());
        }
    }

    #[test]
    fn every_tool_declares_dry_run_and_idempotency_key() {
        for spec in &TOOLS {
            for name in [DRY_RUN_PARAM, IDEMPOTENCY_KEY_PARAM] {
                let param = spec
                    .param(name)
                    .unwrap_or_else(|| panic!("工具 {} 缺少契约要求的参数 `{name}`", spec.name));
                assert!(!param.required, "{name} 必须是可选参数");
                assert_eq!(
                    param.json_type,
                    if name == DRY_RUN_PARAM {
                        "boolean"
                    } else {
                        "string"
                    }
                );
            }
        }
    }

    #[test]
    fn documented_tools_error_codes_cover_the_table_exactly() {
        // 口径：这一条只管**规范表格的十个工具**。它们声明的错误码必须是
        // "架构 §7.2 表格 16 个"里的，且那 16 个**全部**至少被一个文档工具声明（不多不少）。
        // 扩展工具（D45/D46）另有口径：只要求落在 D25 的 20 值联集里 ——
        // 见下一条判据与 `tests/contract.rs`。
        let documented_tools: Vec<&ToolSpec> = TOOLS.iter().take(DOCUMENTED_TOOL_COUNT).collect();
        for spec in &documented_tools {
            assert!(!spec.errors.is_empty(), "{} 必须声明错误码", spec.name);
            for code in spec.errors {
                assert!(
                    code.is_documented_tool_code(),
                    "{} 声明了表格之外的错误码 {code}",
                    spec.name
                );
            }
        }
        // 16 个文档错误码**全部**至少被一个文档工具声明（不多不少）。
        for code in ErrorCode::DOCUMENTED_TOOL_CODES {
            assert!(
                documented_tools
                    .iter()
                    .any(|spec| spec.errors.contains(&code)),
                "文档错误码 {code} 没有任何文档工具声明 —— 说明契约里有一条没落地"
            );
        }
        let mut declared: Vec<&str> = documented_tools
            .iter()
            .flat_map(|spec| spec.errors.iter().map(|code| code.as_str()))
            .collect();
        declared.sort_unstable();
        declared.dedup();
        let mut documented: Vec<&str> = ErrorCode::DOCUMENTED_TOOL_CODES
            .iter()
            .map(|code| code.as_str())
            .collect();
        documented.sort_unstable();
        assert_eq!(
            declared, documented,
            "文档工具声明的错误码集合必须与表格完全一致"
        );
    }

    #[test]
    fn extension_tools_only_declare_codes_inside_the_d25_union() {
        // ADR-0001 D25：错误码只允许取自 20 值联集，**不许发明新码**。
        // 这条判据对本 crate 的**每一个**工具成立（含文档十工具），因此将来谁在
        // 扩展工具上写一个 `NO_HISTORY` 这种码，这里立刻红。
        for spec in &TOOLS {
            assert!(!spec.errors.is_empty(), "{} 必须声明错误码", spec.name);
            for code in spec.errors {
                assert!(
                    code.is_schema_contract(),
                    "{} 声明了 D25 联集之外的错误码 {code}",
                    spec.name
                );
            }
        }
        // 扩展工具确实用到了 schema 独有码（说明它们不是"照抄十工具那一列"）。
        let extension_codes: Vec<ErrorCode> = TOOLS
            .iter()
            .skip(DOCUMENTED_TOOL_COUNT)
            .flat_map(|spec| spec.errors.iter().copied())
            .collect();
        assert!(
            extension_codes
                .iter()
                .any(|code| ErrorCode::SCHEMA_ONLY.contains(code)),
            "扩展工具应当用到 schema 独有码 (ENTITY_NOT_FOUND / INVALID_PARAMETER_RANGE)"
        );
    }

    #[test]
    fn error_code_catalog_covers_the_union_contract_exactly() {
        // 21 = 契约联集 20 + 1 个实现级 (NOT_IMPLEMENTED)。
        assert_eq!(ErrorCode::ALL.len(), 21);
        assert_eq!(
            ErrorCode::SCHEMA_CONTRACT.len(),
            20,
            "ADR-0001 D25 的联集 20 值"
        );
        // 这条只是"计数（防空）"：它数的是**常量自己**，⛔ 不读文档 ⇒
        // 文档 §7.2 少一个码它**照样绿**。真正与文档对账的是
        // `documented_tool_codes_match_the_architecture_section_seven_two`
        // （它**现读** `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §7.2 并双向断言）。
        assert_eq!(
            ErrorCode::DOCUMENTED_TOOL_CODES.len(),
            16,
            "计数（防空）：常量自己的长度，文档对账见 `documented_tool_codes_match_…`"
        );
        assert_eq!(ErrorCode::SCHEMA_ONLY.len(), 4);

        for code in ErrorCode::SCHEMA_CONTRACT {
            assert!(
                ErrorCode::ALL.contains(&code),
                "契约错误码 {code} 未被实现覆盖"
            );
            assert!(code.is_schema_contract());
        }
        // 规范表格的 16 个**全部**落在契约里 (缺口已由 D25 关闭)。
        for code in ErrorCode::DOCUMENTED_TOOL_CODES {
            assert!(ErrorCode::ALL.contains(&code));
            assert!(code.is_documented_tool_code());
            assert!(
                code.is_schema_contract(),
                "表格错误码 {code} 仍然不在契约里 —— 缺口又回来了"
            );
        }
        // 契约减去表格 == 正好那 4 个 schema 原有码。
        let schema_only: Vec<&str> = ErrorCode::SCHEMA_CONTRACT
            .iter()
            .filter(|code| !code.is_documented_tool_code())
            .map(|code| code.as_str())
            .collect();
        assert_eq!(
            schema_only,
            vec![
                "ENTITY_NOT_FOUND",
                "INVALID_PARAMETER_RANGE",
                "PERMISSION_DENIED",
                "ROUTING_CYCLE_DETECTED",
            ],
            "schema 原有码清单是**实测**的"
        );
        // 实现级错误码不在任何契约里。
        assert!(!ErrorCode::NotImplemented.is_schema_contract());
        assert!(!ErrorCode::NotImplemented.is_documented_tool_code());
        // 单射: 字符串不重复。
        let mut texts: Vec<&str> = ErrorCode::ALL.iter().map(|code| code.as_str()).collect();
        texts.sort_unstable();
        texts.dedup();
        assert_eq!(texts.len(), ErrorCode::ALL.len());
    }

    /// `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §7.2 的表格 ↔
    /// [`ErrorCode::DOCUMENTED_TOOL_CODES`] 的**双向**对账。
    ///
    /// ## 为什么必须有它（第 44 条：手抄清单必须对账）
    ///
    /// `DOCUMENTED_TOOL_CODES` 是 §7.2 那张表里错误码的**手抄副本**。在它之前，
    /// 唯一"看着像"守卫的是 `assert_eq!(…len(), 16, "架构 §7.2 表格")` —— ⚠
    /// 那条**只数常量自己的长度**、⛔ **不读文档**：谁把 §7.2 的 `MCP-TOOL-008`
    /// 那格从 `RENDER_FAILED, BUSY` 改成只留 `RENDER_FAILED`，
    /// **长度 16 照样绿**，而规格表已经少了一个码。文档**加**一个码同理不会被发现。
    ///
    /// ## 抽取器的两条已知陷阱（都是**实测**踩过的，⛔ 不许重犯）
    ///
    /// 1. `git grep -E` 用的是 **POSIX ERE**，⛔ **不支持 `\b`** —— 靠它写第一版
    ///    扫描器会**全 0**（看起来像"文档里一个码都没有"）。
    /// 2. **用长度过滤**（例如 `[A-Z_]{4,}`）会漏掉 4 个字符的 `BUSY` ⇒ 一度报出
    ///    **假缺口**"文档缺 BUSY"。
    ///
    /// **正解**：直接拿**实际存在的 code 名**去匹配（名字从 [`ErrorCode::ALL`]
    /// **现读**，用 `as_str()` 取逐字文本），⛔ **不用长度、也不假设它在哪一列**。
    ///
    /// ## "抽不到东西"必须响亮失败（第 41 条）
    ///
    /// 一个**失灵的抽取器**（章节标题变了、文件被移动）会让"集合相等"变成
    /// "空 == 空" ⇒ 判据**永远绿**。因此这里对**三个**空集各自断言：
    /// 文档侧抽到 0 个码、常量侧为 0、以及 §7.2 段落找不到，都必须炸。
    #[test]
    fn documented_tool_codes_match_the_architecture_section_seven_two() {
        // ---- ① 常量侧：`DOCUMENTED_TOOL_CODES` 的逐字 code 文本 ----
        let constant: std::collections::BTreeSet<String> = ErrorCode::DOCUMENTED_TOOL_CODES
            .iter()
            .map(|code| code.as_str().to_owned())
            .collect();
        assert!(
            !constant.is_empty(),
            "`DOCUMENTED_TOOL_CODES` 抽出了 0 个码 —— ⛔ 不许静默通过"
        );

        // ---- ② 从**实际存在的** code 名里挑，用它们在文档里找（正解） ----
        let doc = std::fs::read_to_string(architecture_doc_path())
            .expect("读 docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md");
        // §7.2.1 逐码表列全部 21 码（含 schema 原有码与实现级码），不在本判据
        // 的工具表对账范围内；扫描止于 §7.2.1 标题（无此小节时止于 §7.3）。
        let section = architecture_section(&doc, "### 7.2 ", "#### 7.2.1")
            .or_else(|| architecture_section(&doc, "### 7.2 ", "### 7.3 "))
            .expect("文档里必须找得到 §7.2 段落（标题 `### 7.2 ` 到 `### 7.3 ` 之间）");

        // 名字来源是**实现自己的** 21 个码（⛔ 不是任何手抄清单）；
        // 直接子串匹配，⛔ 不用长度过滤、⛔ 不假设它在表格第几列。
        let from_doc: std::collections::BTreeSet<String> = ErrorCode::ALL
            .iter()
            .map(|code| code.as_str().to_owned())
            .filter(|name| section.contains(name.as_str()))
            .collect();
        assert!(
            !from_doc.is_empty(),
            "从 §7.2 抽出了 0 个 code —— 抽取路径已失灵, ⛔ 不许静默通过"
        );

        // ---- ③ 双向断言 ----
        let missing_in_doc: Vec<&String> = constant.difference(&from_doc).collect();
        assert!(
            missing_in_doc.is_empty(),
            "`DOCUMENTED_TOOL_CODES` 里这些码**没有出现在** §7.2 表格里: \
             {missing_in_doc:?} ⇒ 要么补文档, 要么把常量里那一条删掉 \
             (⛔ 不许把本判据放宽成单向)"
        );
        let missing_in_constant: Vec<&String> = from_doc.difference(&constant).collect();
        assert!(
            missing_in_constant.is_empty(),
            "§7.2 表格里这些码**不在** `DOCUMENTED_TOOL_CODES` 里: \
             {missing_in_constant:?} ⇒ 文档加了码而常量没跟 \
             (这正是本判据要抓的那一半)"
        );

        // 逐条读数：双向相等 ⇒ 数量也必须相等。
        assert_eq!(
            constant.len(),
            from_doc.len(),
            "双向相等 ⇒ 数量必须相等 (现读: 常量 {} 个 / 文档 §7.2 {} 个)",
            constant.len(),
            from_doc.len()
        );
    }

    /// `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` 的路径。
    ///
    /// 与 `tests/contract.rs` 的 `schema_path()` 同一条相对路径规则
    /// （`<crate>/../../docs/...`）。
    fn architecture_doc_path() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("docs")
            .join("YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md")
    }

    /// 取 `start` 标题与 `end` 标题之间的那段文本（⛔ 不假设行号）。
    ///
    /// `None` ⇒ 两个标题之一找不到（调用方**必须**把它当失败，⛔ 不许当"没有内容"）。
    fn architecture_section<'a>(doc: &'a str, start: &str, end: &str) -> Option<&'a str> {
        let from = doc.find(start)?;
        let rest = &doc[from + start.len()..];
        let to = rest.find(end)?;
        Some(&rest[..to])
    }

    #[test]
    fn tool_scopes_are_least_privilege_domain_scopes() {
        for spec in &TOOLS {
            assert!(
                spec.scope.is_app(),
                "{} 不得要求 ui:* 作用域 (界面能力属于 yeban-ui-mcp)",
                spec.name
            );
        }
        assert_eq!(
            tool("yeban_save_project").expect("存在").scope,
            Scope::AppSave
        );
        assert_eq!(
            tool("yeban_close_project").expect("存在").scope,
            Scope::AppSave
        );
        for spec in &TOOLS {
            if !matches!(spec.name, "yeban_save_project" | "yeban_close_project") {
                assert_eq!(
                    spec.scope,
                    Scope::AppAdmin,
                    "{} 是领域意图操作, 需要 app:admin",
                    spec.name
                );
            }
        }
    }

    #[test]
    fn side_effect_classification_is_explicit() {
        let read_only: Vec<&str> = TOOLS
            .iter()
            .filter(|spec| !spec.side_effect.is_side_effecting())
            .map(|spec| spec.name)
            .collect();
        assert_eq!(
            read_only,
            // 顺序 = `TOOLS` 数组顺序（规范 10 个在前, 扩展在后）,
            // 因为 `assert_eq!` 比较 Vec 顺序。`yeban_export_diagnostics` 与
            // `yeban_export_midi` 都是扩展, 所以排在文档工具**之后**。
            vec![
                "yeban_query_project",
                "yeban_query_engine_state",
                // T-FIX-2003007：`yeban_export_diagnostics` 会写 zip 诊断包 ⇒ Disk；
                // `yeban_load_sfz` 改变会话态 registry ⇒ SessionState（见下方单独断言）。
                // T-FIX-1131 / D47 修订：`yeban_export_midi` 接受可选 `path` 落盘，
                // 按最坏情况分类为 Disk，不再是纯只读（见下方单独断言）。
                // 物理 MIDI 输入探针：只读硬件端口的事件窗口；端口返回前关闭，
                // 不注册会话 registry、不改工程、不落盘 ⇒ 仍为 read-only。
                "yeban_midi_input_probe",
                // #176：未合并提案清单 —— 只读 `domain.proposals`，不动工程、不动提案记录。
                "yeban_list_proposals",
                // 提案盲听：dryRun 渲染只读提案分支，不改图谱、不落盘 ⇒ 只读。
                "yeban_audition_proposal",
                // 审计 `N13`：会话 SFZ registry 枚举 —— 只读 `domain.sfz_instruments`。
                "yeban_list_instruments",
                // 插件扫描：实例仅作探针、返回前释放，不进会话 registry、
                // 不改工程、不落盘 ⇒ 仍为 read-only（T-FIX-2003007 补明边界）。
                "yeban_scan_plugins",
                // ARA 查询：纯只读（读会话 registry 与插件内容查询）。
                "yeban_ara_query",
                // 原生预制清单：只读发行表 + 用户库，不改工程、不落盘 ⇒ 读-only。
                "yeban_list_presets",
                // 整曲总览：只取 provider 已算好的总览做映射，不改工程、不落盘 ⇒ 只读。
                "get_song_overview",
                // OTCP 音符表：只读任务收据（不派生服务端、不改工程、不落盘）⇒ 只读。
                "yeban_correct_pitch_notes",
                // 快照对比：对两份入参快照做纯算术，不读工程、不落盘 ⇒ 只读。
                "compare_song_snapshots",
                // T-FIX-2004726：异步渲染的任务状态查询只读 registry，不改工程、不落盘。
                "yeban_render_master_status"
            ],
            "只读工具必须显式分类为 read-only"
        );
        assert_eq!(
            tool("yeban_edit_automation").expect("存在").side_effect,
            SideEffect::ProjectState,
            "自动化编辑会写一个点 (按最坏情况声明)"
        );
        assert_eq!(
            tool("yeban_import_audio").expect("存在").side_effect,
            SideEffect::ProjectState
        );
        assert_eq!(
            tool("yeban_render_master").expect("存在").side_effect,
            SideEffect::Disk
        );
        assert_eq!(
            tool("yeban_export_midi").expect("存在").side_effect,
            SideEffect::Disk,
            "T-FIX-1131：可选 path 落盘 ⇒ 按最坏情况分类为 Disk"
        );
        assert_eq!(
            tool("yeban_save_project").expect("存在").side_effect,
            SideEffect::Disk
        );
        assert_eq!(
            tool("yeban_edit_notes").expect("存在").side_effect,
            SideEffect::ProjectState
        );
        assert!(SideEffect::Disk.is_side_effecting());
        assert_eq!(SideEffect::ReadOnly.as_str(), "read-only");
        // T-FIX-2003007：会话态是新的一类副作用，dryRun 必须短路。
        assert_eq!(SideEffect::SessionState.as_str(), "session-state");
        assert!(SideEffect::SessionState.is_side_effecting());
    }

    /// ⭐ T-FIX-2003007（红对照）：会写盘/改会话态的工具不得标 ReadOnly。
    /// 修复前四条都是 ReadOnly ⇒ 本判据红；修复后全绿。
    #[test]
    fn mislabeled_tools_are_not_read_only() {
        assert_eq!(
            tool("yeban_export_diagnostics").expect("存在").side_effect,
            SideEffect::Disk,
            "诊断包写 zip ⇒ 不得是只读"
        );
        for name in ["yeban_load_sfz", "yeban_ara_bind", "yeban_ara_unbind"] {
            assert_eq!(
                tool(name).expect("存在").side_effect,
                SideEffect::SessionState,
                "{name} 改变会话态 registry ⇒ 不得是只读（dryRun 必须短路）"
            );
        }
        // 边界含糊的两条补明后仍是只读：端口/探针实例在返回前释放。
        for name in ["yeban_midi_input_probe", "yeban_scan_plugins"] {
            assert_eq!(
                tool(name).expect("存在").side_effect,
                SideEffect::ReadOnly,
                "{name} 的临时资源返回前释放 ⇒ 只读"
            );
        }
    }

    #[test]
    fn tool_call_parsing_rejects_contract_violations() {
        // 契约 ToolCall 的 required 是 name + arguments。
        assert_eq!(
            ToolCall::from_params(Some(&serde_json::json!({"name": "yeban_query_project"})))
                .unwrap_err(),
            ToolCallError::MissingArguments
        );
        assert_eq!(
            ToolCall::from_params(Some(&serde_json::json!({"arguments": {}}))).unwrap_err(),
            ToolCallError::MissingName
        );
        assert!(matches!(
            ToolCall::from_params(Some(
                &serde_json::json!({"name": "yeban_nope", "arguments": {}})
            )),
            Err(ToolCallError::UnknownTool { .. })
        ));
        assert_eq!(
            ToolCall::from_params(Some(&Value::Null)).unwrap_err(),
            ToolCallError::ParamsNotAnObject
        );
        assert_eq!(
            ToolCall::from_params(Some(
                &serde_json::json!({"name": "yeban_query_project", "arguments": []})
            ))
            .unwrap_err(),
            ToolCallError::ArgumentsNotAnObject
        );
        // 必填参数 + 类型 + 未知参数。
        assert_eq!(
            ToolCall::from_params(Some(&serde_json::json!({
                "name": "yeban_set_macro",
                "arguments": {"trackId": "01J8ZQ00000000000000000001", "macroIndex": 0}
            })))
            .unwrap_err(),
            ToolCallError::MissingParam {
                name: "value".to_owned()
            }
        );
        assert_eq!(
            ToolCall::from_params(Some(&serde_json::json!({
                "name": "yeban_set_macro",
                "arguments": {
                    "trackId": "01J8ZQ00000000000000000001",
                    "macroIndex": 1.5,
                    "value": 0.5
                }
            })))
            .unwrap_err(),
            ToolCallError::InvalidParam {
                name: "macroIndex".to_owned(),
                expected: "integer"
            }
        );
        assert_eq!(
            ToolCall::from_params(Some(&serde_json::json!({
                "name": "yeban_set_macro",
                "arguments": {
                    "trackId": "01J8ZQ00000000000000000001",
                    "macroIndex": 0,
                    "value": 0.5,
                    "dryrun": true
                }
            })))
            .unwrap_err(),
            ToolCallError::UnknownParam {
                name: "dryrun".to_owned()
            },
            "拼错的参数必须被拒绝, 不能静默忽略"
        );
    }

    #[test]
    fn tool_call_reads_common_params_and_strips_them() {
        let call = ToolCall::from_params(Some(&serde_json::json!({
            "name": "yeban_query_project",
            "arguments": {"limit": 10, "dryRun": true, "idempotencyKey": "k1", "_meta": {"x": 1}}
        })))
        .expect("合法调用");
        assert!(call.is_dry_run());
        assert_eq!(call.idempotency_key(), Some("k1"));
        let domain = call.domain_arguments();
        assert!(domain.contains_key("limit"));
        assert!(!domain.contains_key(DRY_RUN_PARAM));
        assert!(!domain.contains_key(IDEMPOTENCY_KEY_PARAM));

        // 空字符串按"未提供"处理。
        let call = ToolCall::from_params(Some(&serde_json::json!({
            "name": "yeban_query_project",
            "arguments": {"idempotencyKey": ""}
        })))
        .expect("合法调用");
        assert_eq!(call.idempotency_key(), None);
        assert!(!call.is_dry_run(), "dryRun 默认 false");
    }

    #[test]
    fn tool_response_shape_matches_the_contract() {
        let ok = ToolResponse::success(serde_json::json!({"tracks": 3}));
        assert_eq!(ok.status(), "success");
        assert_eq!(ok.error_code(), None);
        let value = ok.to_value();
        assert_eq!(value["status"], "success");
        assert!(value["data"]["tracks"].is_number(), "data 必须是对象");
        assert!(value.get("error").is_none());

        let failed = ToolResponse::failure(ErrorCode::ProjectLocked, "锁被占用");
        assert_eq!(failed.status(), "error");
        assert_eq!(failed.error_code(), Some(ErrorCode::ProjectLocked));
        let value = failed.to_value();
        assert_eq!(value["status"], "error");
        assert_eq!(value["error"]["code"], "PROJECT_LOCKED");
        assert_eq!(value["error"]["message"], "锁被占用");
        assert!(value.get("data").is_none());
    }

    #[test]
    fn common_params_are_shared_by_every_tool_and_declared_once() {
        assert_eq!(COMMON_PARAMS.len(), 2);
        for spec in &TOOLS {
            let all = spec.all_params();
            assert_eq!(
                all.len(),
                spec.params.len() + 2,
                "{} 的参数清单必须恰好是特有参数 + 2 个公共参数",
                spec.name
            );
            assert_eq!(all[0].name, DRY_RUN_PARAM);
            assert_eq!(all[1].name, IDEMPOTENCY_KEY_PARAM);
            // yeban_propose_section 的表格里显式写了 dryRun / yeban_edit_notes 写了 idempotencyKey ——
            // 作为**特有**参数重复声明时必须与公共声明同型 (否则两份声明会漂移)。
            for extra in spec.params {
                if extra.name == DRY_RUN_PARAM || extra.name == IDEMPOTENCY_KEY_PARAM {
                    let common = spec.param(extra.name).expect("公共参数");
                    assert_eq!(extra.json_type, common.json_type);
                    assert!(!extra.required);
                }
            }
        }
    }

    /// T-FIX-655 判据①：`tools/list` 的 `stylePreset` enum 必须与
    /// `GenreLibrary::ids()` **逐项相等**（顺序也要一致 —— 单一真相，手抄子集必红）。
    #[test]
    fn style_preset_schema_enum_equals_genre_library_ids() {
        let catalog = catalog();
        let tools = catalog["tools"]
            .as_array()
            .expect("tools/list.tools 是数组");
        let spec = tools
            .iter()
            .find(|tool| tool["name"] == "yeban_propose_section")
            .expect("yeban_propose_section 必须在 tools/list 中");
        let property = &spec["inputSchema"]["properties"]["stylePreset"];
        let got: Vec<String> = property["enum"]
            .as_array()
            .expect("stylePreset 必须广播机器可读 enum")
            .iter()
            .map(|value| value.as_str().expect("enum 项必须是字符串").to_owned())
            .collect();
        let want: Vec<String> = yeban_theory::genre::GenreLibrary::ids()
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(got, want, "schema enum 必须逐项等于 GenreLibrary::ids()");
        assert!(!got.is_empty(), "枚举不许是空数组冒充");
    }

    /// 判据②：领域层 `availablePresets`（未知值 `STYLE_NOT_FOUND` 带的清单）
    /// 与 schema enum **同源逐项相等**；且枚举里每个值确实可用作风格预设。
    #[test]
    fn style_preset_enum_is_same_source_as_style_not_found_list() {
        let domain: Vec<String> = crate::domain::section_build::available_presets()
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(domain, style_preset_enum(), "两处必须由同一真相生成");
        for id in &domain {
            assert!(
                crate::domain::section_build::preset_parts(id).is_ok(),
                "枚举内的 `{id}` 必须能用作风格预设"
            );
        }
    }

    /// T-FIX-949：`yeban_correct_pitch_job` 的 `job_id` 保留，`jobId` 作为兼容别名；
    /// 两者同给且不同值必须响亮拒绝；未知参数仍按 UnknownParam 拒绝；schema 同时广播别名。
    #[test]
    fn correct_pitch_job_accepts_job_id_camel_alias() {
        let parse = |arguments: Value| {
            ToolCall::from_params(Some(&serde_json::json!({
                "name": "yeban_correct_pitch_job",
                "arguments": arguments,
            })))
        };

        let old = parse(serde_json::json!({"job_id": "job-abc"})).expect("旧调用必须可用");
        assert_eq!(old.arguments["job_id"], "job-abc");

        let alias = parse(serde_json::json!({"jobId": "job-abc"})).expect("别名必须可用");
        assert_eq!(alias.arguments["job_id"], "job-abc");
        assert!(!alias.arguments.contains_key("jobId"), "别名必须归一化掉");

        let same = parse(serde_json::json!({"job_id": "job-abc", "jobId": "job-abc"}))
            .expect("同值双写可接受");
        assert_eq!(same.arguments["job_id"], "job-abc");
        assert!(!same.arguments.contains_key("jobId"));

        let conflict = parse(serde_json::json!({"job_id": "job-a", "jobId": "job-b"}))
            .expect_err("值不同的双写必须拒绝");
        assert!(matches!(
            conflict,
            ToolCallError::ConflictingParamAlias { ref name, ref alias }
                if name == "job_id" && alias == "jobId"
        ));

        let unknown = parse(serde_json::json!({"jobId": "job-abc", "jobiId": "typo"}))
            .expect_err("未知参数仍必须响亮拒绝");
        assert!(matches!(
            unknown,
            ToolCallError::UnknownParam { ref name } if name == "jobiId"
        ));

        let schema = tool("yeban_correct_pitch_job")
            .expect("工具必须在注册表")
            .input_schema();
        assert!(
            schema["properties"]["jobId"]["type"] == "string",
            "tools/list 必须广播 jobId 别名"
        );
        assert!(
            schema["anyOf"]
                .as_array()
                .is_some_and(|branches| branches.len() == 2),
            "schema 必须允许 job_id 或 jobId 任一必填，实际={schema}"
        );
    }

    /// T-FIX-2006632：54 个工具逐一登记延迟类别（查询 14 / 编辑 36 / 长任务 4），
    /// 漏登或错登都会在这里响亮失败；新增工具必须同时登记类别。
    #[test]
    fn tool_categories_cover_all_tools() {
        let expected: &[(&str, ToolCategory)] = &[
            ("yeban_open_project", ToolCategory::Edit),
            ("yeban_save_project", ToolCategory::Edit),
            ("yeban_close_project", ToolCategory::Edit),
            ("yeban_query_project", ToolCategory::Query),
            ("yeban_propose_section", ToolCategory::Edit),
            ("yeban_edit_notes", ToolCategory::Edit),
            ("yeban_set_macro", ToolCategory::Edit),
            ("yeban_render_master", ToolCategory::Edit),
            ("yeban_merge_proposal", ToolCategory::Edit),
            ("yeban_reject_proposal", ToolCategory::Edit),
            ("yeban_undo", ToolCategory::Edit),
            ("yeban_redo", ToolCategory::Edit),
            ("yeban_edit_automation", ToolCategory::Edit),
            ("yeban_query_engine_state", ToolCategory::Query),
            ("yeban_import_audio", ToolCategory::Edit),
            ("yeban_export_diagnostics", ToolCategory::Edit),
            ("yeban_export_midi", ToolCategory::Edit),
            ("yeban_export_musicxml", ToolCategory::Edit),
            ("yeban_import_midi", ToolCategory::Edit),
            ("yeban_import_musicxml", ToolCategory::Edit),
            ("yeban_load_sfz", ToolCategory::Edit),
            ("yeban_render_sfz_wav", ToolCategory::Edit),
            ("yeban_record_wav", ToolCategory::Edit),
            ("yeban_midi_input_probe", ToolCategory::Query),
            ("yeban_list_proposals", ToolCategory::Query),
            ("yeban_audition_proposal", ToolCategory::Query),
            ("yeban_launch_scene", ToolCategory::LongTask),
            ("yeban_export_stems", ToolCategory::Edit),
            ("yeban_list_instruments", ToolCategory::Query),
            ("yeban_scan_plugins", ToolCategory::Query),
            ("yeban_load_plugin", ToolCategory::Edit),
            ("yeban_ara_bind", ToolCategory::Edit),
            ("yeban_ara_query", ToolCategory::Query),
            ("yeban_ara_render", ToolCategory::Edit),
            ("yeban_ara_unbind", ToolCategory::Edit),
            ("synthesize_singing", ToolCategory::LongTask),
            ("svs_job", ToolCategory::Query),
            ("yeban_list_presets", ToolCategory::Query),
            ("yeban_apply_preset", ToolCategory::Edit),
            ("yeban_save_preset", ToolCategory::Edit),
            ("yeban_preset_bypass", ToolCategory::Edit),
            ("get_song_overview", ToolCategory::Query),
            ("yeban_correct_pitch", ToolCategory::LongTask),
            ("yeban_correct_pitch_job", ToolCategory::Query),
            ("yeban_correct_pitch_notes", ToolCategory::Query),
            ("yeban_move_track", ToolCategory::Edit),
            ("compare_song_snapshots", ToolCategory::Query),
            ("yeban_auto_align_tracks", ToolCategory::Edit),
            ("yeban_generate_drum_pattern", ToolCategory::Edit),
            ("yeban_export_logic", ToolCategory::Edit),
            ("yeban_export_als", ToolCategory::Edit),
            ("yeban_render_master_start", ToolCategory::LongTask),
            ("yeban_render_master_status", ToolCategory::Query),
            ("yeban_freeze_track", ToolCategory::Edit),
            ("yeban_unfreeze_track", ToolCategory::Edit),
        ];
        assert_eq!(expected.len(), TOOL_COUNT, "期望表须覆盖全部工具");
        for (name, category) in expected {
            let spec = tool(name).unwrap_or_else(|| panic!("工具 {name} 未注册"));
            assert_eq!(spec.category, *category, "工具 {name} 的延迟类别登记错误");
        }
        assert_eq!(
            TOOLS
                .iter()
                .filter(|spec| spec.category == ToolCategory::Query)
                .count(),
            15,
            "查询类须为 15 个"
        );
        assert_eq!(
            TOOLS
                .iter()
                .filter(|spec| spec.category == ToolCategory::Edit)
                .count(),
            36,
            "编辑类须为 36 个"
        );
        assert_eq!(
            TOOLS
                .iter()
                .filter(|spec| spec.category == ToolCategory::LongTask)
                .count(),
            4,
            "长任务类须为 4 个"
        );
    }
}
