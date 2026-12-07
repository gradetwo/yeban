//! 领域实现层：十个 Intent 工具的**真实执行** [MCP-TOOL-001..010, ROAD-M4-003/004]。
//!
//! ## 结构：`plan`（只读）与 `apply`（可变）**分家**
//!
//! ```text
//! plan(&Domain, &ToolCall)  ->  Result<Plan, Fault>     // 只读：参数 + 领域合法性校验
//! apply(&mut Domain, Plan)  ->  Result<ToolResponse>    // 可变：真的做事
//! execute(&mut Domain, &ToolCall) = plan + apply
//! ```
//!
//! 这个切分不是风格问题，它是 `dryRun` 判据的**类型系统级**保证：
//! [`plan`] 拿到的是 `&Domain`（共享引用），**物理上不可能**改任何状态；
//! `dryRun` 走的就是 [`plan`] ⇒ "`dryRun` 不改状态"不靠自觉，靠借用检查器。
//! 运行期判据（`tests/tools_e2e.rs`）再独立地把它证明一遍：
//! 前后 `YebanProjectV1` 序列化**逐字节相同** + `CommitGraph` 提交数不变。
//!
//! ## 逆操作的唯一来源
//!
//! 本层**从不**自己写逆操作。所有会改工程的东西都表达成
//! [`yeban_model::Op`]，撤销一律由 [`Op::invert`] / [`Op::apply_inverse`] 提供
//! （判据 `proposal_ops_are_reversible_through_the_model_inverse`）。
//! 在 MCP 层再写一套 `invert` 就会有两份会漂移的真相。
//!
//! ## 模块地图
//!
//! | 模块 | 职责 |
//! | :--- | :--- |
//! | [`error`] | 领域失败 ↔ 契约错误码的**唯一**映射；实现级状况走 JSON-RPC |
//! | [`store`] | 工程文件读取、**原子落盘**（临时文件 + `fsync` + `rename`）、`.yeban.lock` |
//! | [`view`] | `yeban_query_project` 的字段选择器与分页 |
//! | [`notes`] | `yeban_edit_notes` 的 `NoteOp` → `Op` 编译 + 发声数校验 |
//! | [`section`] | `yeban_propose_section` 的**契约适配层**（`BuildFault` → `Fault`、`Op` → JSON） |
//! | [`section_build`] | `yeban_propose_section` 的**零重依赖**骨架生成器（段落 / 片段池条目 / 摆放 / 声部连接），本机可单独验证 |
//! | [`macros`] | `yeban_set_macro` 的宏与级联自动化展开 |
//! | [`proposal`] | 提案记录（Musical PR 的可追溯性） |
//! | [`render`] | `yeban_render_master` 的参数校验 **+ 真渲染**（`yeban-render` 接线、原子落盘） |
//! | [`render_task`] | `yeban_render_master_start` / `_status` 的任务身份、阶段与可续查状态（后台执行同一渲染路径） |
//! | [`render_math`] | 渲染的**零第三方依赖**纯逻辑（tick→帧、归一化、包络、日历），本机可单独验证 |
//! | [`render_clip_math`] | 音频片段装配的**零第三方依赖**纯逻辑（帧落位、增益合成、声道矩阵、重采样判定、延迟裁剪、魔数嗅探），本机可单独验证 |
//! | [`ids`] | 确定性夹具身份（让 `dryRun` 预览与真调用逐字节相同） |
//! | [`automation`] | `yeban_edit_automation`：泳道读（唯一求值入口）+ 写一个点（`Op`，可逆） |
//! | [`automation_audit`] | **零依赖**审计：生产代码里不许有第二份自动化求值，本机可单独验证 |
//! | [`engine_state`] | `yeban_query_engine_state`：设备链 + 引擎/会话读数（只读） |
//! | [`scene_launch`] | `yeban_launch_scene`：解析场景并把启动请求交给宿主（引擎无关；`#290`） |
//! | [`project_create`] | `yeban_open_project` 的 **`create: true`** 分支：从零建一个可渲染、可配器的工程（主总线在路由图里） |
//! | [`import_audio`] | `yeban_import_audio`：`yeban-decode` + `PcmBudget` + `Op::AddClip` |
//! | [`import_musicxml`] | `yeban_import_musicxml`：磁盘 MusicXML / .mxl → 指定空 MIDI 片段（共享映射） |
//! | [`export_midi`] | `yeban_export_midi`：`yeban-midi` 共享映射 → SMF 字节（base64 内联 / 可选 `path` 落盘） |
//! | [`export_musicxml`] | `yeban_export_musicxml`：`yeban-midi` 共享映射 → MusicXML 文本（UTF-8 内联 / 可选 `path` 落盘） |
//! | [`extension_pure`] | 三个扩展工具的**零第三方依赖**纯逻辑（词表 / 来源二选一 / 确定性标签），本机可单独验证 |
//! | [`extension_audit`] | **零依赖**文本守卫：写路径 / `dryRun` 入口 / 错误码词表 / 无孤儿模块，本机可单独验证 |
//! | [`sfz`] | `yeban_load_sfz` / `yeban_render_sfz_wav`：`yeban-sfz` 装载 + 用 SFZ 区域离线导出 WAV |
//! | [`song_overview`] | `get_song_overview`：整曲多层总览图（设计稿 §8，Phase 1）—— `SongOverviewProvider` trait + stub；分析住在 `yeban-dsp`，宿主注入 |
//! | [`compare_snapshots`] | `compare_song_snapshots`：Songmap A/B 快照 Diff（设计稿 §8.3，Phase 2）—— 两份 `SongOverview` 的纯函数比对，不要求活跃工程 |
//! | [`phase_align_auto`] | `yeban_auto_align_tracks`：自动相位对齐（手动层第二层）—— `PhaseAlignAutoProvider` trait + stub；测量住在 `yeban-dsp`，宿主注入 |
//! | [`sfz_stream`] | P2 磁盘流式引擎：后台读盘线程＋逐声部无锁环＋起音预载（预览＝已用区域、实时＝整件乐器） |
//! | [`record_wav`] | `yeban_record_wav`：`ARCH-REC-001` 三段（无锁环 + 后台抽干）→ 24-bit WAV |

pub mod ara;
pub mod automation;
pub mod automation_audit;
pub mod compare_snapshots;
pub mod diagnostics;
// ⭐ 保存侧内嵌收集：逐音触发样本 ＋ SFZ 文本进会话 CAS 池（`embedded_samples`）。
pub mod embed_samples;
pub mod engine_state;
pub mod error;
pub mod export_als;
pub mod export_logic;
pub mod export_midi;
pub mod export_musicxml;
pub mod extension_audit;
pub mod extension_pure;
pub mod humanize;
pub mod ids;
pub mod import_audio;
pub mod import_midi;
pub mod import_musicxml;
pub mod lock;
pub mod macros;
pub mod midi_input;
pub mod name_refs;
pub mod notes;
pub mod otcp;
pub mod phase_align_auto;
pub mod preset;
pub mod project_create;
pub mod proposal;
pub mod record_wav;
pub mod render;
pub mod render_clip_math;
pub mod render_math;
pub mod render_task;
// ⭐ `#271`：采样器路径的根推导（MCP 不能依赖 `yeban-app`，这里与 app 同口径重算）。
mod sample_roots;
// ⭐ `#290`：场景启动的领域面（只解析 + 排队；引擎由形态 A 的宿主经 attach 口接上）。
pub mod scene_launch;
pub mod section;
pub mod section_build;
pub mod sfz;
pub mod sfz_stream;
pub mod song_overview;
pub mod stems;
pub mod store;
pub mod svs;
pub mod view;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use yeban_model::container::ContainerLimits;
use yeban_model::preset::Preset;
use yeban_model::{
    AssetHash, ClipContent, CommitDraft, CommitGraph, DeviceDefinition, DeviceKind, EntityId,
    MacroMapping, Op, OpOrigin, SessionRuntimeState, StampedOp, TrackV3, YebanProjectV1,
};

use yeban_plugin_host::{AraClip, AraClipKind, AraPlacement, AraSession, Host, HostError, PcmData};

use crate::jsonrpc::ErrorObject;
use crate::tools::{ErrorCode, ToolCall, ToolResponse};
use crate::undo_session::{self, CommitRequest, UndoRefusal};

use error::Fault;
use proposal::{
    PROPOSAL_KINDS, Proposal, ProposalDraft, ProposalRow, ProposalStatus, canonical_kind,
    draft_ops_value, kinds,
};
use store::AcquiredLock;

/// 主分支名。
/// 主分支名（唯一字面量在 [`crate::undo_session::MAIN_BRANCH`]，这里只是转发）。
pub const MAIN_BRANCH: &str = undo_session::MAIN_BRANCH;

/// 隔离提案分支名前缀（架构 §7.2：`ai/proposal-{ulid}`）。
pub const PROPOSAL_BRANCH_PREFIX: &str = "ai/proposal-";

/// 写进 `OpOrigin::McpProposal` 的代理名。
pub const AGENT_NAME: &str = "yeban-mcp";

/// 会话内 ARA 绑定数上限（T-FIX-25 / #24.5）：超过即响亮拒绝新建。
///
/// 取 64：ARA 会话是重量级插件实例（每个持有模块加载 + 文档图），无界增长会吃掉
/// 内存与文件描述符。上限只作用于会话 registry（换工程整体清零），超限报
/// `INVALID_PARAMETER_RANGE` 并带当前占用，不静默替换旧会话。
pub const MAX_ARA_SESSIONS: usize = 64;

/// 会话 registry 是否还容得下一段新绑定（T-FIX-25）。纯函数，便于边界测试。
#[must_use]
pub const fn ara_session_limit_allows(current: usize) -> bool {
    current < MAX_ARA_SESSIONS
}

/// 一次已经打开的工程（会话态）。
#[derive(Debug)]
struct Active {
    /// 工程文件路径。
    path: PathBuf,
    /// 是否以只读方式打开。
    read_only: bool,
    /// 内存中的权威工程状态。
    project: YebanProjectV1,
    /// 最近一次落盘（或打开）时的内容摘要，用于"未保存标记"。
    saved_digest: String,
    /// 最近一次落盘（或打开）时的**未合并提案段**摘要（T-FIX-43）。
    ///
    /// 与 [`Self::saved_digest`] 并列的第二个未保存口径：提案不进工程文档
    /// （`projectDigest` 只描述文档），但未决提案是未完成的工作 —— 只提案、
    /// 不改文档时文档摘要不变，保存若只看文档摘要就会被跳过、提案照样丢。
    /// 段摘要的算法见 [`Domain::proposals_segment_digest`]（无段时为空字节
    /// 的摘要）。
    saved_proposals_digest: String,
    /// 会话 CAS 资产池（`assets/{sha256}` 的**字节**，`BTreeMap` 保证键序确定）。
    ///
    /// 打开工程时由容器里的 `assets/{sha256}` 填充；[`Domain::open_in_memory_with_assets`]
    /// 注入的会话（`yeban-app` 内嵌控制面，`#292`）由调用方把**同一份**池交进来；
    /// 只有 [`Domain::open_in_memory`] 这条口子固定为空池（夹具 / 测试）。
    /// ⚠ 空池 ＋ 工程里有音频片段 ＝ 渲染层如实登记 `audioClips` 并把片段当静音。
    /// 保存时整体交给 `write_project_container` 逐条重算 SHA-256。
    assets: BTreeMap<AssetHash, Vec<u8>>,
    /// 持有的锁（内存会话没有工程文件时为 `None`）。
    ///
    /// 排他写是 [`store::LockGuard`]，共享读是包着共享建议锁的 [`AcquiredLock`] ——
    /// 两者都是 RAII：`Drop` 即释放，进程死亡由内核释放。
    lock: Option<AcquiredLock>,
    /// 本工程是否是 MCP 为 `sample`-only 打开自动物化的临时副本。
    ///
    /// 只对**没有调用方给 `path`** 的 `yeban_open_project {sample}` 为 `true`；
    /// `close` 时据此回收文件和 `.lock`，绝不把调用方自己指定的路径当临时文件删。
    ephemeral_sample_copy: bool,
}

/// 打开一个工程所需的全部会话种子（[`Domain::reset_history`] 的入参）。
///
/// 收成一个结构体而不是 8 个参数：`clippy::too_many_arguments` 是承重的信号，
/// 而不是需要 `allow` 掉的噪音 —— 参数一多就意味着"打开"这件事有太多可选形态。
#[derive(Debug)]
struct SessionSeed {
    /// 工程路径。
    path: PathBuf,
    /// 只读打开。
    read_only: bool,
    /// 权威工程状态。
    project: YebanProjectV1,
    /// 内容摘要（规范化 JSON 的 SHA-256）。
    digest: String,
    /// 已获取的锁（内存注入时为 `None`）。
    lock: Option<AcquiredLock>,
    /// `history.dag` 恢复出的提交图谱；`None` = 从根提交开始的新会话。
    history: Option<CommitGraph>,
    /// 会话 CAS 资产池。
    assets: BTreeMap<AssetHash, Vec<u8>>,
    /// `proposals.json` 恢复出的未合并提案集（T-FIX-43）；无段 / 内存注入
    /// 时为空集。提案分支与提交本就在图谱里（随 `history` 一并恢复），
    /// 这里恢复的是提案**记录**本身。
    proposals: BTreeMap<EntityId, Proposal>,
    /// 是否 MCP 自动物化的临时样本副本（`sample`-only 打开）。
    ephemeral_sample_copy: bool,
}

/// 系统实时时钟（Unix 毫秒）。
///
/// 读不到系统时钟时退化成 `0` 而不是 panic：调用方把时间只用于记录，
/// 不该因为时钟不可用就整条工具链失败。
fn wall_clock_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |delta| {
            u64::try_from(delta.as_millis()).unwrap_or(u64::MAX)
        })
}

/// 领域会话状态：活跃工程 + 提交图谱 + 提案记录 + **撤销会话态** + 注入的时钟
/// + **第 2 层会话运行态** + 宿主注入的引擎镜像。
///
/// **刻意不实现 `Clone`**：它内涵 `.yeban.lock` 的 RAII 守卫与提交图谱，
/// 克隆会产出两个独立的写者。
#[derive(Debug)]
pub struct Domain {
    active: Option<Active>,
    graph: undo_session::UndoGraph,
    proposals: BTreeMap<EntityId, Proposal>,
    /// 撤销会话态（游标 + 活跃分支）[`crate::undo_session`]。
    ///
    /// **属于会话运行态，不是持久化文档层** [MODEL-ISO-001]：打开 / 关闭工程都会把它
    /// 整体重置，它也不会进 `project.json` 或 `history.dag`（模型层把这点做成了类型事实：
    /// `UndoCursor` 不实现 `Serialize`）。
    undo: undo_session::UndoState,
    /// **第 2 层：会话运行态**（`MODEL-ISO-001`）—— 走带位置 / 播放状态 / 长任务进度 /
    /// 插件进程 / 打开的视窗。
    ///
    /// 为什么不自己造一份：这一层的**模型类型**已经存在
    /// （`yeban_model::SessionRuntimeState`，且**不实现 `Serialize`** ⇒ 结构上不可能
    /// 落盘），MCP 侧再造一个"会话态结构体"就是第二份真相。
    ///
    /// ## 关于 `session.undo_cursor`（这里**不是**第二个游标）
    ///
    /// 撤销游标的权威是 [`Domain::undo`]（`undo_session::UndoState`，它内部持有的
    /// 就是模型 `UndoCursor`）。`SessionRuntimeState::undo_cursor` 是模型层对**同一件事**
    /// 的读法，因此 [`Domain::sync_session`] 在**唯一**的可变入口
    /// [`apply`] 结束时把它单向同步成权威值 —— 两处不可能漂移（判据
    /// `session_mirror_never_drifts_from_the_undo_authority` 逐次工具调用核对）。
    session: SessionRuntimeState,
    /// 宿主注入的**引擎读数镜像**（只读快照；见 [`engine_state`] 的模块文档）。
    ///
    /// 本 crate **不依赖** `yeban-engine`（零新增依赖），因此缓冲帧数只能由宿主
    /// （形态 A 的 `yeban-app`）通过 [`Domain::set_engine_readings`] 交进来；
    /// 没有注入时读数是 `null` + `bufferSource: "unavailable"`。
    engine: Option<engine_state::EngineReadings>,
    /// 引擎读数镜像的**单调修订号**（`0` = 从未注入；每次注入 +1）。
    ///
    /// 它就是控制面上的**读数游标**（见 [`engine_state`] 的模块文档）：客户端拿它当
    /// `yeban_query_engine_state` 的 `since`，就能只取没见过的读数。单调性由
    /// [`Domain::set_engine_readings`] 这**一个**写入点保证。
    readings_revision: u64,
    /// 最近 [`engine_state::READINGS_TAIL_CAPACITY`] 条读数（含各自的修订号），**按修订递增**。
    ///
    /// `Vec` 而不是环形缓冲：容量 64，且这里**不在实时线程上**（宿主按控制面节奏注入）。
    /// 与 `engine` 一样是**会话运行态**（`MODEL-ISO-001` 第 2 层）：打开 / 关闭工程会整体重置，
    /// 不进 `project.json` 也不进 `history.dag`。
    readings_tail: Vec<(u64, engine_state::EngineReadings)>,
    /// 宿主的**场景启动口**是否接上（形态 A 的 `yeban-app` 在引擎起来后 attach）。
    ///
    /// 形态 B（独立 stdio 二进制）永远 `false` ⇒ `yeban_launch_scene` 响亮报
    /// `engineUnavailable`，⛔ 不静默成功。这个位与 [`Self::engine`] 是两件事：
    /// 后者是**读数**，前者是**动作口**（宿主必须显式声明"我这里有引擎"）。
    scene_launch_host_attached: bool,
    /// 尚未被宿主取走的场景启动请求（有界；见
    /// [`scene_launch::MAX_PENDING_SCENE_LAUNCHES`]）。
    ///
    /// 它是**会话运行态**（`MODEL-ISO-001` 第 2 层）：不进 `project.json`、不进
    /// `history.dag`；打开 / 关闭工程会整体清空（否则会把上一份工程的场景启动
    /// 悄悄带进下一份）。
    pending_scene_launches: Vec<scene_launch::SceneLaunchRequest>,
    /// 宿主注入的 `EngineStats::scene_launches_applied` **只读镜像**。
    ///
    /// `None` = 宿主没有（或这一代引擎拿不到该读数：设备腿的运行时在 cpal 回调
    /// 线程上，`EngineHost` 拿不到 stats）⇒ `engine.sceneLaunchesApplied` 如实为
    /// `null`，⛔ 不沿用上一代引擎的旧数字。
    scene_launches_applied: Option<u64>,
    /// ⭐ **stage 29**：宿主注入的**PDC 三读数**（`PerformanceLedger` 里与补偿有关的
    /// 三格：节点式峰值 / 吃到补偿的节点数 / 逐边峰值）。
    ///
    /// `None` = 宿主没有注入（或这一代引擎拿不到）⇒ `engine.pdc*` 三格如实为 `null`，
    /// ⛔ 不编造 `0`。与 [`Self::scene_launches_applied`] 同一条纪律：它是**标量读数**，
    /// 不推进 `readings_revision`（不是一条完整的 [`engine_state::EngineReadings`]）。
    pdc: Option<engine_state::PdcReadings>,
    /// 宿主注入的整曲总览分析 provider（`get_song_overview` 的唯一分析来源）。
    ///
    /// `None` = 宿主既没有注入、也没有调 [`Self::install_real_providers`]
    /// ⇒ 工具响亮报 `CONFLICT` + `reason: "providerUnavailable"`，⛔ 不返回
    /// 空总览。真实实现住在本 crate 的 [`crate::song_overview_provider`]
    /// （两种形态共用同一份）：形态 A 由 `yeban-app` 在挂载时注入固定
    /// 上下文的那份，形态 B 由独立二进制在启动时经
    /// [`Self::install_real_providers`] 装上；`yeban-mcp` 自身**不**直接
    /// 依赖 `yeban-dsp`（见 `domain::song_overview` 模块头的证据）。
    ///
    /// 它是**宿主能力**，不是工程状态：打开 / 关闭工程**不**重置它（与
    /// [`Self::engine`] 的引擎读数镜像同一口径 —— 换一份工程不等于换一台
    /// 分析引擎）。`Arc` 共享：宿主与控制面会话可各持一份句柄。
    song_overview_provider: Option<Arc<dyn song_overview::SongOverviewProvider>>,
    /// 线 H 的**共享总览缓存**（`get_song_overview` 的共享计算层，见
    /// [`song_overview::SharedOverviewCache`]）：同一 (工程指纹, provider,
    /// 分辨率) 的重复调用只算一次，响应以 `cacheHit` 如实标注。
    ///
    /// 它是**会话运行态**（`MODEL-ISO-001` 第 2 层）：不进 `project.json`、
    /// 不进 `history.dag`。打开 / 关闭 / 替换工程**不**显式清它 —— 键里
    /// 的工程指纹变了就自然未命中，旧条目只是再也命中不了（与真实
    /// provider 的整曲哈希缓存同一条失效口径）。`Mutex` 是因为只读规划
    /// 只拿到 `&Domain`（与 provider 内部缓存同一条先例）。
    song_overview_cache: Mutex<song_overview::SharedOverviewCache>,
    /// 宿主注入的两轨相位测量 provider（`yeban_auto_align_tracks` 的唯一测量来源）。
    ///
    /// `None` = 宿主既没有注入、也没有调 [`Self::install_real_providers`]
    /// ⇒ 工具响亮报 `CONFLICT` + `reason: "providerUnavailable"`，⛔ 不返回
    /// 假测量。与 `song_overview_provider` 同一条口径：宿主能力，不是工程
    /// 状态，打开 / 关闭工程不重置它。
    phase_align_auto_provider: Option<Arc<dyn phase_align_auto::PhaseAlignAutoProvider>>,
    /// 本 crate 自带真实 provider 的**共享上下文**（工程目录 + 会话 CAS 池）。
    ///
    /// [`Self::install_real_providers`] 装的两个 provider 读的就是这一份；
    /// 它由 [`Self::sync_provider_context`] 在每次取 provider 时按**当前活跃
    /// 工程**刷新（键 = 工程路径 + 资产键集，没变就不动）。宿主自己构造
    /// provider 注入时（形态 A）用的是宿主那份上下文，本字段不参与。
    provider_context: crate::song_overview_provider::SharedProviderContext,
    /// 时钟源：`Some(v)` = 调用方注入的固定时刻（测试与需要逐字节稳定
    /// 提交记录的调用方）；`None` = 跟随系统实时时钟（独立二进制）。
    ///
    /// 默认 `Some(0)` 保持"领域层不自取时钟"的历史契约不变 —— 时钟由
    /// 调用方决定，独立二进制用 [`Self::set_wall_clock`] 显式选用实时源。
    now_ms: Option<u64>,
    /// **会话内已装载的 SFZ 乐器**（`yeban_load_sfz` 的登记表），键 = instrumentId。
    ///
    /// `BTreeMap` 而不是 `HashMap`：红线 4 的确定性精神（响应里的 `instrumentId`
    /// 分配与列举都必须跨进程、跨重启稳定）。
    ///
    /// 它是**会话运行态**（`MODEL-ISO-001` 第 2 层）：打开 / 关闭工程整体重置，
    /// 不进 `project.json`、不进 `history.dag`，也不进任何落盘路径 ——
    /// 因此"装载一份 SFZ"**不是**一个 `Op`，提交图谱一位都不动。
    sfz_instruments: BTreeMap<u64, sfz::SfzLoad>,
    /// 下一个 `instrumentId`（单调；从 1 开始，`0` 从不出现 ⇒ 客户端可把它当"未提供"）。
    sfz_next_id: u64,
    /// **会话内异步母带渲染任务**（`yeban_render_master_start` 的登记表），键 = `renderId`。
    ///
    /// 与 SFZ / ARA registry 同属**会话运行态**（`MODEL-ISO-001` 第 2 层），但不随
    /// 打开 / 关闭工程清空：后台任务可能仍在写盘，清掉会让调用方永远查不到自己的
    /// 任务；终态记录保留给客户端超时后的续查。
    render_tasks: render_task::TaskRegistry,
    /// **会话内嵌的用户预制副本**（设计稿 §5）：打开工程时从容器
    /// `presets/user/*.json` 条目读进来的已解析预制，键 = 预制标识。
    ///
    /// 它是**会话运行态**（`MODEL-ISO-001` 第 2 层）：打开 / 关闭工程整体重置，
    /// 不进 `project.json`、不进 `history.dag`。轨引用指向它，`save` 时它就是
    /// 重新物化进包的来源（用户库是第二来源）。
    embedded_presets: BTreeMap<String, Preset>,
    /// **会话内已绑定的 ARA 会话**（`yeban_ara_bind` 的登记表），键 = sessionId。
    ///
    /// 与 SFZ registry 同一条纪律：**会话运行态**（`MODEL-ISO-001` 第 2 层），
    /// 打开 / 关闭工程整体重置，不进 `project.json`、不进 `history.dag`；
    /// sessionId 只在本会话有效，不能跨会话引用。
    ara_sessions: BTreeMap<String, AraSession>,
    /// T-FIX-352：每会话解码前的驻留估计，供总量闸门求和。
    ara_session_bytes: BTreeMap<String, u64>,
    /// 下一个 ARA sessionId 序号（单调；从 1 开始，id 形如 `ara-1`）。
    ara_next_id: u64,
    /// **施加修订号**：每施加一个**可能改工程**的计划就 +1（只读计划不推进）。
    ///
    /// 它是**宿主投影刷新的触发口径**（`ROAD-M4-008` 选项 (a)）：形态 A 的
    /// `yeban-app` 把控制面会话当唯一可变权威，界面是它的**投影** —— 投影只在
    /// 这个号前进时重做一次，因此"AI 改模型 ⇒ 界面跟着变"不依赖宿主记住
    /// "刚才那次调用改了没有"（那正是选项 (b) 的弱点）。
    ///
    /// 单调性由 [`apply`] 这**一个**写入点保证（推进口径见 [`Plan::mutates_project`]）；
    /// 与 [`Self::readings_revision`] 是两件事：后者是**引擎读数**的游标，住在会话运行态。
    apply_revision: u64,
}

impl Default for Domain {
    fn default() -> Self {
        Self::new()
    }
}

impl Domain {
    /// 空会话（没有活跃工程，提交图谱为空）。
    #[must_use]
    pub fn new() -> Self {
        Self {
            active: None,
            graph: undo_session::UndoGraph::default(),
            proposals: BTreeMap::new(),
            undo: undo_session::UndoState::new(AGENT_NAME),
            session: SessionRuntimeState::new(),
            engine: None,
            readings_revision: 0,
            readings_tail: Vec::new(),
            scene_launch_host_attached: false,
            pending_scene_launches: Vec::new(),
            scene_launches_applied: None,
            pdc: None,
            song_overview_provider: None,
            song_overview_cache: Mutex::new(song_overview::SharedOverviewCache::new()),
            phase_align_auto_provider: None,
            provider_context: crate::song_overview_provider::ProviderContext::shared(
                None,
                Arc::new(BTreeMap::new()),
            ),
            now_ms: Some(0),
            sfz_instruments: BTreeMap::new(),
            sfz_next_id: 1,
            render_tasks: render_task::TaskRegistry::default(),
            embedded_presets: BTreeMap::new(),
            ara_sessions: BTreeMap::new(),
            ara_session_bytes: BTreeMap::new(),
            ara_next_id: 1,
            apply_revision: 0,
        }
    }

    /// 会话内嵌的用户预制（只读；`yeban_apply_preset` / 保存的解析来源）。
    #[must_use]
    pub fn embedded_presets(&self) -> &BTreeMap<String, Preset> {
        &self.embedded_presets
    }

    /// 装入打开时从容器读到的内嵌用户预制（逐条解析并校验；坏条目 ⇒ 响亮拒绝打开）。
    ///
    /// # Errors
    ///
    /// 任一条目不是合法预制（格式 / 标识 / 超 64 KiB）。
    pub fn set_embedded_presets(&mut self, entries: &[(String, Vec<u8>)]) -> Result<(), Fault> {
        self.embedded_presets = preset::parse_embedded_presets(entries)?;
        Ok(())
    }

    /// 会话内已装载的 SFZ 乐器数。
    #[must_use]
    pub fn sfz_instrument_count(&self) -> usize {
        self.sfz_instruments.len()
    }

    /// 按 `instrumentId` 取一份已装载的 SFZ（只读；`yeban_render_sfz_wav` 的唯一来源）。
    #[must_use]
    pub fn sfz_instrument(&self, id: u64) -> Option<&sfz::SfzLoad> {
        self.sfz_instruments.get(&id)
    }

    /// 已装载的 `instrumentId`（升序）。
    #[must_use]
    pub fn sfz_instrument_ids(&self) -> Vec<u64> {
        self.sfz_instruments.keys().copied().collect()
    }

    /// 按**内容摘要**找一份已装载的 SFZ（内容寻址：同一份文本只登记一次）。
    #[must_use]
    pub fn sfz_instrument_by_digest(&self, digest: &str) -> Option<&sfz::SfzLoad> {
        self.sfz_instruments
            .values()
            .find(|instrument| instrument.digest == digest)
    }

    /// 下一个 `instrumentId`（`yeban_load_sfz` 的 `plan` 用它给出**确定性**身份）。
    #[must_use]
    pub const fn sfz_next_id(&self) -> u64 {
        self.sfz_next_id
    }

    /// 按 sessionId 取一份已绑定的 ARA 会话（只读；`yeban_ara_query` /
    /// `yeban_ara_render` 的唯一来源）。
    #[must_use]
    pub fn ara_session(&self, id: &str) -> Option<&AraSession> {
        self.ara_sessions.get(id)
    }

    /// 已绑定的 ARA sessionId（升序）。
    #[must_use]
    pub fn ara_session_ids(&self) -> Vec<String> {
        self.ara_sessions.keys().cloned().collect()
    }

    /// 下一个 ARA sessionId 序号（`yeban_ara_bind` 的 `apply` 用它给出**确定性**身份）。
    #[must_use]
    pub const fn ara_next_id(&self) -> u64 {
        self.ara_next_id
    }

    /// **施加修订号**（`0` = 从未施加过任何可能改工程的计划）。
    ///
    /// 宿主用它驱动界面投影的刷新（`ROAD-M4-008` 选项 (a)）：见字段文档。
    #[must_use]
    pub const fn apply_revision(&self) -> u64 {
        self.apply_revision
    }

    /// 会话运行态（只读）[`MODEL-ISO-001` 第 2 层]。
    #[must_use]
    pub const fn session(&self) -> &SessionRuntimeState {
        &self.session
    }

    /// 会话运行态的**注入口**（宿主与判据用：定位播放头、起停走带）。
    pub const fn session_mut(&mut self) -> &mut SessionRuntimeState {
        &mut self.session
    }

    /// 宿主注入的引擎读数镜像（`None` = 没注入，读数如实为 `null`）。
    #[must_use]
    pub const fn engine_readings(&self) -> Option<engine_state::EngineReadings> {
        self.engine
    }

    /// 引擎读数镜像的当前**修订号**（控制面游标；`0` = 从未注入）。
    #[must_use]
    pub const fn readings_revision(&self) -> u64 {
        self.readings_revision
    }

    /// 最近注入的读数（含修订号），**按修订递增**，最多
    /// [`engine_state::READINGS_TAIL_CAPACITY`] 条（游标段从这里取增量）。
    #[must_use]
    pub fn readings_tail(&self) -> &[(u64, engine_state::EngineReadings)] {
        &self.readings_tail
    }

    /// 注入 / 清除引擎读数镜像，并推进**读数修订号**（`[ARCH-UI-002]` 的交付侧）。
    ///
    /// **只对宿主开放**：没有任何工具的 `apply` 会碰它（判据
    /// `tools_never_write_the_engine_mirror` 用"调用前后镜像逐位相同"钉住）。
    ///
    /// 与读数一起推进的还有**有界尾部**：`since` 游标只会拿到**新注入**的读数，
    /// 且窗口之外的游标会被如实标记 `agedOut`（见 [`engine_state`] 的模块文档）。
    /// 修订号只在**注入内容与当前不同**时推进 —— 同一条读数重复注入不制造假更新。
    pub fn set_engine_readings(&mut self, readings: Option<engine_state::EngineReadings>) {
        let changed = self.engine != readings;
        self.engine = readings;
        if !changed {
            return;
        }
        self.readings_revision = self.readings_revision.saturating_add(1);
        if let Some(readings) = readings {
            self.readings_tail.push((self.readings_revision, readings));
            let excess = self
                .readings_tail
                .len()
                .saturating_sub(engine_state::READINGS_TAIL_CAPACITY);
            if excess > 0 {
                self.readings_tail.drain(..excess);
            }
        }
    }

    /// 宿主的**场景启动口**是否接上（见 [`Domain::scene_launch_host_attached`] 字段）。
    #[must_use]
    pub const fn scene_launch_host_attached(&self) -> bool {
        self.scene_launch_host_attached
    }

    /// **接上**宿主的场景启动口（只对宿主开放；形态 A 的 `yeban-app` 在引擎起来后调用）。
    ///
    /// 它不是第二条写通道：没有任何 JSON-RPC 方法能到达它，它也不改工程文档。
    pub const fn attach_scene_launch_host(&mut self) {
        self.scene_launch_host_attached = true;
    }

    /// **断开**宿主的场景启动口，并清掉尚未取走的请求（幂等）。
    pub fn detach_scene_launch_host(&mut self) {
        self.scene_launch_host_attached = false;
        self.pending_scene_launches.clear();
    }

    /// 把一条场景启动请求放进**有界**队列。
    ///
    /// 返回 `false` 表示"没有接上宿主"或"队列满"—— 调用方（`apply_launch_scene`）
    /// 必须把它变成**响亮错误**，⛔ 不允许静默丢弃。
    pub fn queue_scene_launch(&mut self, request: scene_launch::SceneLaunchRequest) -> bool {
        if !self.scene_launch_host_attached
            || self.pending_scene_launches.len() >= scene_launch::MAX_PENDING_SCENE_LAUNCHES
        {
            return false;
        }
        self.pending_scene_launches.push(request);
        true
    }

    /// 宿主取走全部待启动请求（取走即清空；顺序 = 入队顺序）。
    pub fn take_scene_launch_requests(&mut self) -> Vec<scene_launch::SceneLaunchRequest> {
        std::mem::take(&mut self.pending_scene_launches)
    }

    /// 尚未被宿主取走的请求条数（`dryRun` 预览与判据读它）。
    #[must_use]
    pub fn pending_scene_launch_count(&self) -> usize {
        self.pending_scene_launches.len()
    }

    /// 注入宿主读到的 `scene_launches_applied`（`None` = 这一代引擎拿不到 ⇒ 如实 `null`）。
    ///
    /// **只对宿主开放**：没有任何工具会写它。它**不**推进 `readings_revision` ——
    /// 它不是一条完整的 [`engine_state::EngineReadings`]，而是同一份引擎事实的
    /// 一个**标量**读数；把它塞进读数尾部会让 `since` 游标收到"没有新字段"的更新。
    pub fn set_scene_launches_applied(&mut self, applied: Option<u64>) {
        self.scene_launches_applied = applied;
        if let Some(engine) = self.engine.as_mut() {
            engine.scene_launches_applied = applied;
        }
    }

    /// 宿主注入的 `scene_launches_applied` 只读镜像（`None` = 不知道）。
    #[must_use]
    pub const fn scene_launches_applied(&self) -> Option<u64> {
        self.scene_launches_applied
    }

    /// ⭐ **stage 29**：注入宿主读到的**PDC 三读数**（`None` = 不知道）。
    ///
    /// **只对宿主开放**：没有任何 JSON-RPC 方法能到达它（判据
    /// `tools_never_write_the_engine_mirror` 的同一把尺子：工具前后三格逐位相同）。
    /// 与 [`Self::set_scene_launches_applied`] 同一条纪律 —— 它是**标量读数**，
    /// ⛔ 不推进 `readings_revision`（不是一条完整的 [`engine_state::EngineReadings`]）。
    ///
    /// 同时把三格回写进已注入的完整快照（若有）：两个来源对同一件事必须是**同一个数**
    /// （否则"当前读数"与"游标读数"会读出两套值，正是账本坑⑪ 的形状）。
    pub fn set_pdc_readings(&mut self, pdc: Option<engine_state::PdcReadings>) {
        self.pdc = pdc;
        if let Some(engine) = self.engine.as_mut() {
            let chain = pdc.and_then(|readings| readings.chain_compensation_max);
            let nodes = pdc.and_then(|readings| readings.compensated_nodes);
            let edge = pdc.and_then(|readings| readings.edge_compensation_max);
            engine.pdc_chain_compensation_max = chain;
            engine.pdc_compensated_nodes = nodes;
            engine.pdc_edge_compensation_max = edge;
        }
    }

    /// 宿主注入的 PDC 三读数（`None` = 不知道）。
    #[must_use]
    pub const fn pdc_readings(&self) -> Option<engine_state::PdcReadings> {
        self.pdc
    }

    /// 宿主注入的整曲总览分析 provider（`None` = 未注入）。
    ///
    /// **只对宿主开放**：没有任何工具会写它（判据 `tests/song_overview.rs`
    /// 用"调用前后 provider 句柄逐位相同"钉住）。取之前先按活跃工程同步
    /// 本 crate 自带 provider 的共享上下文（见 [`Self::sync_provider_context`]；
    /// 同步只写上下文单元，⛔ 不换 provider 句柄）。
    #[must_use]
    pub fn song_overview_provider(&self) -> Option<Arc<dyn song_overview::SongOverviewProvider>> {
        self.sync_provider_context();
        self.song_overview_provider.clone()
    }

    /// 注入 / 替换整曲总览分析 provider（形态 A 的 `yeban-app` 在挂载时调用；
    /// 挂载之后再注入同样生效，工具下一次调用即用新 provider）。
    ///
    /// 注入是**宿主能力声明**，不是工程写操作：它不推进 `apply_revision`，
    /// 也不动提交图谱。打开 / 关闭工程不清除它（见字段文档）。
    pub fn set_song_overview_provider(
        &mut self,
        provider: Arc<dyn song_overview::SongOverviewProvider>,
    ) {
        self.song_overview_provider = Some(provider);
    }

    /// 线 H 共享总览缓存的句柄（只供 `plan_song_overview` 在只读规划里用：
    /// 规划只拿到 `&Domain`，缓存靠 `Mutex` 的内部可变性，见字段文档）。
    pub(crate) fn song_overview_cache(&self) -> &Mutex<song_overview::SharedOverviewCache> {
        &self.song_overview_cache
    }

    /// 共享总览缓存的（命中，未命中）计数（判据与诊断用：重复调用不重算
    /// 的证据；失败的调用两边都不计，见 [`song_overview::SharedOverviewCache`]）。
    #[must_use]
    pub fn song_overview_cache_stats(&self) -> (u64, u64) {
        let cache = self
            .song_overview_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (cache.hits(), cache.misses())
    }

    /// 宿主注入的两轨相位测量 provider（`None` = 未注入）。
    ///
    /// 与 [`Self::song_overview_provider`] 同一条口径：没有任何工具会写它；
    /// 取之前同样先同步共享上下文。
    #[must_use]
    pub fn phase_align_auto_provider(
        &self,
    ) -> Option<Arc<dyn phase_align_auto::PhaseAlignAutoProvider>> {
        self.sync_provider_context();
        self.phase_align_auto_provider.clone()
    }

    /// 注入 / 替换两轨相位测量 provider（形态 A 的 `yeban-app` 在挂载时调用；
    /// 挂载之后再注入同样生效，工具下一次调用即用新 provider）。
    ///
    /// 注入是**宿主能力声明**，不是工程写操作：它不推进 `apply_revision`，
    /// 也不动提交图谱。打开 / 关闭工程不清除它（见字段文档）。
    pub fn set_phase_align_auto_provider(
        &mut self,
        provider: Arc<dyn phase_align_auto::PhaseAlignAutoProvider>,
    ) {
        self.phase_align_auto_provider = Some(provider);
    }

    /// 装上本 crate 自带的真实 provider（整曲总览 + 自动相位对齐）。
    ///
    /// 形态 B 的独立二进制在启动时调用：两个 provider 读
    /// [`Self::provider_context`] 那份共享单元，单元由
    /// [`Self::sync_provider_context`] 按当前活跃工程维护，因此会话里
    /// 开 / 换 / 关工程都不需要重装。形态 A 的 `yeban-app` 不走这里 ——
    /// 它在挂载时用固定上下文构造同一份实现、经两个 setter 注入。
    ///
    /// 与 setter 一样是**宿主能力声明**：不推进 `apply_revision`、不动
    /// 提交图谱；之后再调 setter 注入会覆盖这里装的那份。
    pub fn install_real_providers(&mut self) {
        self.song_overview_provider = Some(Arc::new(
            crate::song_overview_provider::RealSongOverviewProvider::new(
                self.provider_context.clone(),
            ),
        ));
        self.phase_align_auto_provider = Some(Arc::new(
            crate::phase_align_auto_provider::RealPhaseAlignAutoProvider::new(
                self.provider_context.clone(),
            ),
        ));
    }

    /// 把共享 provider 上下文按**当前活跃工程**同步一次（没有活跃工程
    /// ⇒ 工程目录 `None` + 空池）。
    ///
    /// 同步键是（工程路径、资产键集）：两者都没变时
    /// [`ProviderContext::sync_from`](crate::song_overview_provider::ProviderContext)
    /// 原样返回，⛔ 不逐调用深拷 CAS 池。宿主自己注入的 provider 用的是
    /// 宿主那份上下文，不读这一份 ⇒ 本同步对形态 A 无副作用。
    fn sync_provider_context(&self) {
        let (path, assets) = match &self.active {
            Some(active) => (Some(active.path.as_path()), Some(&active.assets)),
            None => (None, None),
        };
        let mut context = self
            .provider_context
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        context.sync_from(path, assets);
    }

    /// 把模型会话态里那份**撤销游标镜像**同步成权威值（见 [`Domain::session`]）。
    ///
    /// 只在 [`apply`]（唯一会改变状态的入口）结束时调用，因此不存在"某条路径忘了同步"。
    fn sync_session(&mut self) {
        self.session.undo_cursor = self.undo.cursor();
    }

    /// 注入时钟（Unix 毫秒）。
    ///
    /// 模型层刻意不自取时钟（可测试性）；MCP 工具的契约里也没有时钟参数，
    /// 因此时钟由**调用方**注入：测试注入固定值以获得逐字节稳定的提交记录，
    /// 独立二进制用 [`Self::set_wall_clock`] 选用实时源。
    pub fn set_now_ms(&mut self, now_ms: u64) {
        self.now_ms = Some(now_ms);
    }

    /// 选用系统实时时钟（Unix 毫秒）。
    ///
    /// 独立二进制必须调用它：只注入一次固定值会让 `createdAt` / 提交时间
    /// 永久冻结在启动时刻（T-FIX-38）。需要可复现记录的调用方继续用
    /// [`Self::set_now_ms`] 覆盖。
    pub fn set_wall_clock(&mut self) {
        self.now_ms = None;
    }

    /// 当前时刻（Unix 毫秒）：注入值优先，未注入则读系统时钟。
    #[must_use]
    pub fn now_ms(&self) -> u64 {
        self.now_ms.unwrap_or_else(wall_clock_ms)
    }

    /// 活跃工程（只读）。
    #[must_use]
    pub fn active_project(&self) -> Option<&YebanProjectV1> {
        self.active.as_ref().map(|active| &active.project)
    }

    /// 活跃工程路径。
    #[must_use]
    pub fn active_path(&self) -> Option<&Path> {
        self.active.as_ref().map(|active| active.path.as_path())
    }

    /// 当前活跃工程是否是 MCP 自动物化的临时样本副本（`sample`-only 打开）。
    #[must_use]
    pub fn is_ephemeral_sample_copy(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.ephemeral_sample_copy)
    }

    /// 是否以只读方式打开。
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.active.as_ref().is_some_and(|active| active.read_only)
    }

    /// 当前持有的锁文件路径（内存会话时为 `None`）。
    ///
    /// 这个访问器同时承担一个结构职责：`Active::lock` 是 RAII 守卫
    /// （`Drop` 释放 `.yeban.lock` 的建议锁），**必须被持有**；通过它读一次，
    /// "锁一直是活的"这件事就有一个可观察的出口，而不是一个只写字段。
    #[must_use]
    pub fn lock_path(&self) -> Option<&Path> {
        self.active
            .as_ref()
            .and_then(|active| active.lock.as_ref())
            .map(|lock| lock.guard.path())
    }

    /// 当前持有的锁模式（内存会话时为 `None`）。
    #[must_use]
    pub fn lock_mode(&self) -> Option<store::LockMode> {
        self.active
            .as_ref()
            .and_then(|active| active.lock.as_ref())
            .map(|lock| lock.guard.mode())
    }

    /// 当前会话**持有的锁**里那份持有者元数据（内存会话时为 `None`）。
    ///
    /// 这是"谁持有这个工程"的**唯一**跨平台可靠来源：它住在守卫（内存）里，
    /// 而不是"现场去读 `.yeban.lock`"。后者在 Windows 上必然失败 —— `LockFileEx`
    /// 是**强制**字节区间锁，持锁期间连本进程的另一个句柄都读不到那个文件
    /// （见 `src/domain/lock.rs` 的平台矩阵与 `docs/ledger/store-container-notes.md`）。
    #[must_use]
    pub fn lock_holder(&self) -> Option<&store::LockMetadata> {
        self.active
            .as_ref()
            .and_then(|active| active.lock.as_ref())
            .and_then(|lock| lock.guard.holder())
    }

    /// 提交总数（`dryRun` "状态未变" 判据的一半）。
    #[must_use]
    pub fn commit_count(&self) -> usize {
        self.graph.commit_count()
    }

    /// 分支总数（含提案分支）。
    #[must_use]
    pub fn branch_count(&self) -> usize {
        self.graph.branch_count()
    }

    /// 提交图谱（只读）。
    #[must_use]
    pub fn graph(&self) -> &CommitGraph {
        &self.graph
    }

    /// Shared read snapshot of the authoritative commit graph.
    #[must_use]
    pub fn graph_arc(&self) -> Arc<CommitGraph> {
        self.graph.snapshot()
    }

    /// 主分支头。
    #[must_use]
    pub fn main_head(&self) -> Option<EntityId> {
        self.graph
            .branches
            .get(MAIN_BRANCH)
            .map(|branch| branch.head)
    }

    /// **活跃**分支头（撤销之后继续编辑会派生匿名分支，因此活跃头可能不在 `main` 上）。
    ///
    /// 为什么单独给一个入口：`yeban_propose_section` 的 `baseCommit` 与
    /// `yeban_merge_proposal` 的"基线是否移动过"都必须看**活跃**头 ——
    /// 盯着 `main` 会在撤销之后把提案挂到一条只读孤岛上。
    #[must_use]
    pub fn active_head(&self) -> Option<EntityId> {
        self.undo.head(&self.graph).ok()
    }

    /// 活跃分支名。
    #[must_use]
    pub fn active_branch(&self) -> &str {
        self.undo.branch()
    }

    /// 撤销会话态（只读）：可撤销 / 可重做 / 提交数等**模型读数**都在这里。
    #[must_use]
    pub const fn undo_state(&self) -> &undo_session::UndoState {
        &self.undo
    }

    /// 撤销能力的显示态（模型读数）。
    #[must_use]
    pub fn undo_display(&self) -> undo_session::UndoDisplay {
        self.graph.display(&self.undo)
    }

    /// 提案记录。
    #[must_use]
    pub fn proposal(&self, id: &EntityId) -> Option<&Proposal> {
        self.proposals.get(id)
    }

    /// 提案条数。
    #[must_use]
    pub fn proposal_count(&self) -> usize {
        self.proposals.len()
    }

    /// 提案身份清单（`BTreeMap` 键序 = 字典序，确定性）。
    #[must_use]
    pub fn proposal_ids(&self) -> Vec<EntityId> {
        self.proposals.keys().copied().collect()
    }

    /// **未合并**（`status == Open`）的提案记录，按 `(created_at, id)` 升序。
    ///
    /// ## 为什么排序口径住在这里
    ///
    /// 这个顺序今天有两个消费者：工具面 `yeban_list_proposals`
    /// （[`plan_list_proposals`]）与界面的提案抽屉（经
    /// `crates/yeban-app/src/mcp_mount.rs` 的 `ProjectAuthorityHandle`）。
    /// 把 `sort_by` 抄第二遍就会产生"工具说第 1 条是 A、界面把 A 画在第 2 行"这类
    /// 无法从任何一侧发现的漂移 ⇒ **只有这一处**定义顺序。
    ///
    /// 三条口径（与 [`plan_list_proposals`] 的文档逐字同源）：
    /// 1. 只列 `Open`（`merged` / `rejected` 不再需要审查）；
    /// 2. 没有提案是正常状态 ⇒ 空 `Vec`，⛔ 不是错误；
    /// 3. 同毫秒时用 `id`（ULID，字典序 = 创建序）打破平局。
    #[must_use]
    pub fn open_proposals(&self) -> Vec<&Proposal> {
        let mut open: Vec<&Proposal> = self
            .proposal_ids()
            .into_iter()
            .filter_map(|id| self.proposal(&id))
            .filter(|record| record.status == ProposalStatus::Open)
            .collect();
        open.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        open
    }

    /// 当前未合并提案集的**容器提案段**字节（T-FIX-43；序列化口径的唯一
    /// 入口在 [`proposal::proposals_segment`]）。
    ///
    /// # Errors
    ///
    /// 序列化失败时原样上抛（保存侧据此响亮拒绝，⛔ 不吞成无段）。
    pub fn proposals_segment(&self) -> Result<Option<Vec<u8>>, serde_json::Error> {
        proposal::proposals_segment(&self.proposals)
    }

    /// 当前未合并提案集的**段摘要**：有段时是段字节的 SHA-256，无段
    /// （无未合并提案）时是空字节的 SHA-256。
    ///
    /// 它是保存"无变化跳过"判定与未保存标记的**提案侧口径**，与工程文档
    /// 摘要（`projectDigest`）分开：提案不进文档，文档摘要对提案增删无感。
    /// 序列化失败（理论上不会）时返回空串 —— 它不可能等于任何一次成功
    /// 保存留下的摘要，于是保存会走到 [`save_material`] 并在那里响亮
    /// 失败，而不是被"无变化"跳过后静默丢弃提案。
    #[must_use]
    pub fn proposals_segment_digest(&self) -> String {
        match self.proposals_segment() {
            Ok(Some(bytes)) => store::digest_of(&bytes),
            Ok(None) => store::digest_of(&[]),
            Err(_) => String::new(),
        }
    }

    /// 未合并提案的**只读投影行**（界面抽屉的数据面；排序 = [`Self::open_proposals`]）。
    ///
    /// 它只给界面画得出来的那五格（身份 / 类别 / 标题 / 状态 / op 条数），
    /// ⛔ 不给"置信度"这类领域里不存在的读数 —— 见 [`ProposalRow`] 的字段清单。
    #[must_use]
    pub fn open_proposal_rows(&self) -> Vec<ProposalRow> {
        self.open_proposals()
            .into_iter()
            .map(ProposalRow::new)
            .collect()
    }

    /// 会话 CAS 池里的资产键（哈希升序 = `BTreeMap` 键序 = 容器内条目顺序）。
    #[must_use]
    pub fn asset_hashes(&self) -> Vec<AssetHash> {
        self.active
            .as_ref()
            .map(|active| active.assets.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// 会话 CAS 池里的资产数量。
    #[must_use]
    pub fn asset_count(&self) -> usize {
        self.active.as_ref().map_or(0, |active| active.assets.len())
    }

    /// 取一份 CAS 资产的**原始字节**（没有活跃工程或池里没有它时为 `None`）。
    #[must_use]
    pub fn asset(&self, hash: &AssetHash) -> Option<&[u8]> {
        self.active
            .as_ref()
            .and_then(|active| active.assets.get(hash))
            .map(Vec::as_slice)
    }

    /// 会话 CAS 池的**所有权快照**（异步渲染线程用；线程不能借 `Domain`）。
    ///
    /// 只克隆当前活跃工程的池；没有活跃工程时为空。快照与工程快照取自同一
    /// 时刻，因此后台渲染看到的是启动那一刻的一致视图。
    #[must_use]
    pub fn asset_snapshot(&self) -> BTreeMap<AssetHash, Vec<u8>> {
        self.active
            .as_ref()
            .map(|active| active.assets.clone())
            .unwrap_or_default()
    }

    /// 异步渲染任务表（只读；状态查询与判据用）。
    #[must_use]
    pub const fn render_tasks(&self) -> &render_task::TaskRegistry {
        &self.render_tasks
    }

    /// 把一份资产放进**会话 CAS 池**（`ARCH-SEC-003` 的 `assets/{sha256}`）。
    ///
    /// 内容寻址：哈希由字节**算出**并作为返回值/池键，**不接受**调用方声明的哈希 ——
    /// 否则池里就能存在"条目名与字节不符"的资产，而容器写出时会直接拒绝它，
    /// 把矛盾推迟到保存那一刻才暴露。返回算出的 [`AssetHash`] 供调用方引用。
    ///
    /// 只改内存，不碰文件系统；持久化发生在下一次 `yeban_save_project`。
    ///
    /// # Errors
    ///
    /// 没有活跃工程 → `NO_ACTIVE_PROJECT`。
    pub fn put_asset(&mut self, bytes: Vec<u8>) -> Result<AssetHash, Fault> {
        let hash = AssetHash::of_bytes(&bytes);
        let active = self.active.as_mut().ok_or_else(no_active_project)?;
        active.assets.insert(hash.clone(), bytes);
        Ok(hash)
    }

    /// 当前工程内容的 SHA-256 摘要（没有活跃工程时为 `None`）。
    #[must_use]
    pub fn project_digest(&self) -> Option<String> {
        let active = self.active.as_ref()?;
        let json = store::serialize_project(&active.project).ok()?;
        Some(store::digest_of(json.as_bytes()))
    }

    /// 是否有未保存改动。
    ///
    /// 两个口径并列（T-FIX-43 起）：工程文档摘要，或未合并提案段摘要 ——
    /// 只增删提案、不动文档时文档摘要不变，但未决提案同样是未保存的工作，
    /// 未保存标记必须亮。
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        if self.proposals_segment_digest() != active.saved_proposals_digest {
            return true;
        }
        self.project_digest()
            .is_none_or(|digest| digest != active.saved_digest)
    }

    /// **不碰文件系统**地注入一个已经打开的工程（会话 CAS 池为空）。
    ///
    /// 两个用途，都是正当的：
    ///
    /// 1. 形态 A（`yeban-app` 内嵌）：应用进程自己持有 `YebanProjectV1`，
    ///    通过这个口子把它交给 MCP 层，而不是让 MCP 去读盘；
    /// 2. 判据与规范样本：需要一个确定性的"已打开"起点。
    ///
    /// ⚠ 应用进程手里通常**还有资产字节**（`ProjectArchive::assets` /
    /// `UndoPort::assets()`）⇒ 那条路走 [`Self::open_in_memory_with_assets`]。
    /// 用本函数注入一个**带音频片段**的工程等于告诉渲染层"声明了但没有字节"，
    /// 片段会被当静音并登记 `audioClips`（如实，但多半不是调用方想要的）。
    ///
    /// # Errors
    ///
    /// 工程未通过 `validate()`，或提交图谱创建失败。
    pub fn open_in_memory(
        &mut self,
        path: impl Into<PathBuf>,
        project: YebanProjectV1,
        read_only: bool,
    ) -> Result<(), Fault> {
        self.open_in_memory_with_assets(path, project, read_only, std::iter::empty())
    }

    /// 与 [`Self::open_in_memory`] **同一条口子**，但把会话 CAS 池一起交进来。
    ///
    /// `assets` 的形态与 [`crate::domain::render::AssetStore`] 读的那个池一致
    /// （`assets/{sha256}` 的 `(哈希, 字节)`；`ProjectArchive::assets` 与
    /// `UndoPort::assets()` 都是它）⇒ 调用方**不必**再逐条 [`Self::put_asset`]，
    /// 渲染层看到的字节与容器里落盘的是**同一份**。
    ///
    /// 内容寻址的校验**不在**这里重复：哈希由字节算出（[`AssetHash::of_bytes`]）
    /// 是导入与容器读写的纪律，而渲染层在消费前仍会复核一遍
    /// （不符 ⇒ `assetHashMismatch`）。本函数只负责"把池放进会话"。
    ///
    /// # Errors
    ///
    /// 同 [`Self::open_in_memory`]。
    pub fn open_in_memory_with_assets(
        &mut self,
        path: impl Into<PathBuf>,
        project: YebanProjectV1,
        read_only: bool,
        assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>,
    ) -> Result<(), Fault> {
        self.open_in_memory_with_assets_and_proposals(path, project, read_only, assets, None)
    }

    /// 与 [`Self::open_in_memory_with_assets`] **同一条口子**，并消费容器里的
    /// `proposals.json` 原始字节（T-FIX-2004527）。
    ///
    /// 解码口径直接复用 [`store::decode_proposals`]（与 `yeban_open_project` 同一份实现）：
    /// - `None` ⇒ 空提案集（既有行为不变）；
    /// - `Some(raw)` ⇒ 按 `proposal::restore_proposals` 恢复未合并提案并写进
    ///   `Domain::proposals`，损坏或非法段按 `IO_ERROR` 响亮拒绝。
    ///
    /// # Errors
    ///
    /// 同 [`Self::open_in_memory_with_assets`]，外加 `proposals.json` 损坏/版本不认识/非法类别。
    pub fn open_in_memory_with_assets_and_proposals(
        &mut self,
        path: impl Into<PathBuf>,
        project: YebanProjectV1,
        read_only: bool,
        assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>,
        proposals_raw: Option<&[u8]>,
    ) -> Result<(), Fault> {
        project
            .check_readable()
            .map_err(|error| error::from_model("工程版本门", &error))?;
        project
            .validate()
            .map_err(|error| error::from_model("工程结构校验", &error))?;
        let path = path.into();
        let proposals = store::decode_proposals(&path, proposals_raw)?;
        let json = store::serialize_project(&project)?;
        let digest = store::digest_of(json.as_bytes());
        self.reset_history(SessionSeed {
            path,
            read_only,
            project,
            digest,
            lock: None,
            history: None,
            assets: assets.into_iter().collect(),
            proposals,
            ephemeral_sample_copy: false,
        })
    }

    /// 重建会话历史（打开工程 = 恢复 `history.dag`，或新会话的根提交）。
    ///
    /// `seed.history` 为 `Some` 时**整体采用**容器里的提交图谱（`ARCH-OPS-002` 的
    /// "编曲时光机"必须跨打开存活）；为 `None` 时按老语义建一条根提交。
    ///
    /// **撤销会话态在这里整体重置** —— 这是"撤销不越过工程打开边界"的落点：
    /// 换一个工程之后，游标与活跃分支都从头开始（判据
    /// `undo_does_not_cross_a_project_open_boundary`）。
    fn reset_history(&mut self, seed: SessionSeed) -> Result<(), Fault> {
        self.graph = undo_session::UndoGraph::default();
        // 未合并提案随工程恢复（T-FIX-43）：种子带来的就是本次打开的提案集
        // （无段 / 内存注入时为空集，与此前"打开即清空"的读数一致）。
        self.proposals = seed.proposals;
        // 已装载的 SFZ 乐器是**会话运行态**（[MODEL-ISO-001] 第 2 层）：
        // 换一个工程之后旧乐器的 instrumentId 不该还能用（那会让"上一份工程的
        // 乐器"悄悄参与这一份工程的导出）。
        self.sfz_instruments.clear();
        self.sfz_next_id = 1;
        // 内嵌用户预制同样是会话运行态：换一个工程之后上一份工程的内嵌副本
        // 不该还能被引用（否则“上一份工程的预制”会悄悄参与这一份工程的导出）。
        self.embedded_presets.clear();
        // ARA 会话同样是会话运行态：换工程 ⇒ 旧 sessionId 一律作废
        // （旧会话持有的插件实例与文档控制器随会话关闭而释放）。
        self.ara_sessions.clear();
        self.ara_session_bytes.clear();
        self.ara_next_id = 1;
        // 场景启动队列与引擎读数都是**会话运行态**：换工程 ⇒ 上一份工程的排队请求
        // 与旧引擎的 applied 计数一律作废（⛔ 不让它们跨打开边界存活）。
        self.pending_scene_launches.clear();
        self.scene_launches_applied = None;
        self.pdc = None;
        if let Some(engine) = self.engine.as_mut() {
            engine.scene_launches_applied = None;
            // ⭐ stage 29：三格 PDC 读数随工程边界一起作废（⛔ 不跨打开/关闭存活）。
            engine.pdc_chain_compensation_max = None;
            engine.pdc_compensated_nodes = None;
            engine.pdc_edge_compensation_max = None;
        }
        self.undo = undo_session::UndoState::new(AGENT_NAME);
        if let Some(history) = seed.history {
            self.graph = history.into();
            // 采纳别人的图谱之前先确认它有一条活跃分支（`main`），否则宁可拒绝；
            // 随后按（文档, 图谱）**推导**游标 —— "撤销 → 保存 → 重开"之后
            // 重做栈仍然是对的，而游标一个字节都没落盘 [MODEL-ISO-001]。
            self.undo
                .align_with(&self.graph, &seed.project)
                .map_err(undo_refusal_to_fault)?;
        } else {
            // 先取时刻：`genesis` 同时可变借用 `graph` 与 `undo`，
            // 在那两个参数求值后再调 `self.now_ms()` 会撞借用检查。
            let now_ms = self.now_ms();
            undo_session::genesis(
                self.graph.make_mut(),
                &mut self.undo,
                now_ms,
                &format!("open {}", seed.path.display()),
            )
            .map_err(undo_refusal_to_fault)?;
        }
        self.active = Some(Active {
            path: seed.path,
            read_only: seed.read_only,
            project: seed.project,
            saved_digest: seed.digest,
            // 段摘要按恢复出的提案集现算：序列化是确定性的（身份升序 +
            // 固定字段序），与保存侧对同一提案集算出的摘要逐字节一致。
            saved_proposals_digest: self.proposals_segment_digest(),
            assets: seed.assets,
            lock: seed.lock,
            ephemeral_sample_copy: seed.ephemeral_sample_copy,
        });
        // 打开工程会重建撤销会话态（游标可能被 `align_with` 推导出来），
        // 因此模型会话态里那份镜像必须跟着走 —— 否则"打开一个带历史的工程"之后
        // 两处游标立刻不一致。
        self.sync_session();
        Ok(())
    }

    /// 释放当前工程（`yeban_close_project` 的落点）。
    fn release(&mut self) -> Option<(PathBuf, bool)> {
        let active = self.active.take()?;
        // T-FIX-2003172（ISS-MX3DBNXW-84D68D）：提交图谱与撤销状态是工程级会话态，
        // 必须随关闭一起释放 —— 一个带大历史的工程 close 之后不该把 CommitGraph /
        // UndoState 留在内存里等下一次 open 才回收。与 `reset_history` 同一口径：
        // 空图 + 新 UndoState；`commit_count()` 在无活跃工程时因此返回 0。
        // ⛔ 不再把"下一次 open 会重置"当作关闭释放（它会让关闭后内存一直挂着）。
        self.graph = undo_session::UndoGraph::default();
        self.undo = undo_session::UndoState::new(AGENT_NAME);
        // 会话运行态随工程关闭一起作废（与 `reset_history` 同口径）。
        self.pending_scene_launches.clear();
        self.scene_launches_applied = None;
        self.pdc = None;
        if let Some(engine) = self.engine.as_mut() {
            engine.scene_launches_applied = None;
            // ⭐ stage 29：三格 PDC 读数随工程边界一起作废（⛔ 不跨打开/关闭存活）。
            engine.pdc_chain_compensation_max = None;
            engine.pdc_compensated_nodes = None;
            engine.pdc_edge_compensation_max = None;
        }
        let saved = !active.read_only;
        Some((active.path, saved))
    }
}

/// `yeban_open_project` 的**已校验**打开请求（[`plan_open`] 的产物）。
///
/// 收成一个结构体而不是 9 个 `Plan::Open` 字段：打开一个容器要携带的东西是
/// "工程 + 历史 + 资产池"三类，平铺进枚举变体会让每一处 `match` 都变成
/// 一长串 `..`。结构体也让"打开时必须一起决定的事"在类型上绑在一起。
/// `yeban_open_project` 的**已校验**打开请求（[`plan_open`] 的产物）。
///
/// 收成一个结构体而不是 9 个 `Plan::Open` 字段：打开一个容器要携带的东西是
/// "工程 + 历史 + 资产池"三类，平铺进枚举变体会让每一处 `match` 都变成
/// 一长串 `..`。结构体也让"打开时必须一起决定的事"在类型上绑在一起。
///
/// `create: true` 时 [`OpenRequest::created`] 携带"这份文档是刚建出来的"
/// 以及它的落盘字节；其余路径为 `None`。
#[derive(Debug)]
pub struct OpenRequest {
    /// 目标路径。
    pub path: PathBuf,
    /// 只读打开。
    pub read_only: bool,
    /// 已经解析并校验过的工程。
    pub project: Box<YebanProjectV1>,
    /// 工程内容的规范化摘要。
    pub digest: String,
    /// 磁盘上的文件字节数（**容器字节**）。
    pub bytes: u64,
    /// 是否已经打开了同一个工程（幂等）。
    pub already_open: bool,
    /// `history.dag` 恢复出的提交图谱（空图谱为 `None`）。
    pub history: Option<Box<CommitGraph>>,
    /// `assets/{sha256}` 解出的会话 CAS 资产池。
    pub assets: BTreeMap<AssetHash, Vec<u8>>,
    /// 容器里 `presets/user/*.json` 的内嵌用户预制条目（名 + 字节，名升序）。
    /// `apply_open` 在 `reset_history` 之后解析装入会话（`plan` 里已校验过
    /// 引用与条目，因此 `apply` 只做装入，不再重做引用校验）。
    pub embedded_presets: Vec<(String, Vec<u8>)>,
    /// 容器里 `proposals.json` 恢复出的未合并提案集（T-FIX-43）；无段 /
    /// 新建工程时为空集。解码在 `plan` 的读盘阶段已完成
    /// （[`store::load_project`]），`apply` 只经 `SessionSeed` 装入会话。
    pub proposals: BTreeMap<EntityId, Proposal>,
    /// 打开时发现的悬空音频资产哈希（T-FIX-500）：Audio 片段引用的哈希不在
    /// `project.assets` 或容器 CAS 池里。保存会被拒绝；打开本身放行并回执警告，
    /// 与 `yeban-app` 的 `AssetAudit`“打开即告警”口径一致。
    pub missing_audio_assets: Vec<AssetHash>,
    /// **新建**工程或**内置样本物化**的落盘字节（目标路径不存在时才有值）。
    ///
    /// 为什么放在这里而不是在 [`apply_open`] 里现算：`plan` 是**只读**的
    /// （`dryRun` 走同一条路，见模块头），所以"这份文档长什么样"必须在 `plan` 里定死；
    /// `apply` 只负责把它原子落盘（`store::write_project_atomic`）。
    /// 两个相位读的是**同一份**字节，因此 `dryRun` 的预览与真调用不会漂移。
    pub created: Option<CreatedSeed>,
    /// 本次打开的内置样本名（`None` = 普通打开 / `create:true`）。
    ///
    /// 回执用它点名"这份工程来自哪个内置样本"；`path` 是物化后的实际路径。
    pub sample: Option<String>,
    /// 是否 MCP 自动物化的临时样本副本（`sample`-only 打开）。
    ///
    /// `close` 时只有它为 `true` 才删文件；调用方显式给 `path` 时永远 `false`。
    pub ephemeral_sample_copy: bool,
}

/// `create: true` 建出来的东西（文档 + 字节 + 读数）。
#[derive(Debug)]
pub struct CreatedSeed {
    /// 已通过 `validate()` 的容器字节。
    pub bytes: Vec<u8>,
    /// 主总线音轨身份（**非 nil**）。
    pub master_bus_track_id: EntityId,
    /// `data.seed` 载荷。
    pub summary: Value,
}

/// **宿主（形态 A 的 GUI）经唯一可变权威施加的一次会话动作**（`ROAD-M4-008` 选项 (a) 第二片）。
///
/// ## 为什么住在领域层而不是 GUI 层
///
/// 生产 GUI 的写入口（`Cmd+Z` / 时光机按钮 / 卷帘铅笔）过去改的是 `yeban-app` 自己的
/// `undo::UndoPort`（一份 `RefCell<UndoSession>`）。那让"界面改了工程"与"控制面会话改了工程"
/// 成为**两处**可变状态。本类型把 GUI 的动作**翻译成领域层的动作**，由
/// [`apply`]（唯一可变入口）施加到控制面正在服务的那一个 [`Domain`] 上 ——
/// 于是 GUI 与控制面读写的是同一份 `Active::project` + `CommitGraph` + `UndoState`。
///
/// ## 它不是第二个工具面
///
/// 它**不**出现在 [`crate::tools::ToolCall`] 的契约里，也**没有**对应的 `yeban_*` 工具：
/// 工具面仍然只有那十个。宿主拿到它的路径是
/// [`crate::transport::http::HttpServer::apply_host_action`] —— 与宿主读数口
/// [`crate::transport::http::HttpServer::host_domain`] 共用**同一个** `Mutex<Dispatcher>`，
/// 没有新端口、新令牌、新通道。
///
/// ## 为什么要走 `Plan` 而不是直接调 `undo_session`
///
/// [`Domain::apply_revision`] 的推进口径写在 [`Plan::mutates_project`] 里、推进动作写在
/// [`apply`] 里。宿主动作若绕过 `apply`，就会长出第二个"推进修订号"的地方。
/// 因此宿主路径与工具路径在**同一处**汇合：`apply(&mut Domain, Plan)`。
///
/// ## `MergeProposal` / `RejectProposal` 不是第二个提案面
///
/// 采纳与放弃是 2026-10-30 加上的两臂（抽屉「采纳 / 放弃」接线）。它们**不**新写
/// 合并语义：施加时构造的是工具面那**同一个** [`Plan::Merge`] / [`Plan::Reject`]
/// （经 [`merge_plan`] / [`reject_plan`]），落到 [`apply_merge`] / [`apply_reject`]。
/// 于是"界面采纳成功而图谱里没有那条合并提交"在结构上不可能发生，而
/// [`crate::tools`] 的契约一位都没变 —— 这两个动作**没有**对应的对外工具入口，
/// 工具面仍然只经 [`execute`]。
#[derive(Debug)]
pub enum HostAction {
    /// 撤销若干步（`Cmd+Z` / 时光机）。
    Undo {
        /// 请求的步数（≥ 1）。
        steps: usize,
    },
    /// 重做若干步（`Cmd+Shift+Z`）。
    Redo {
        /// 请求的步数（≥ 1）。
        steps: usize,
    },
    /// 提交一批 op（卷帘铅笔加音符 / 将来的编辑入口）。
    ///
    /// `origin` 由调用方给出：GUI 的动作是 [`OpOrigin::UserUi`]，与 MCP 采纳提案的
    /// [`OpOrigin::McpProposal`] 区分开 —— 提交血缘不能因为走了一条不同的路就变。
    Commit {
        /// Unix 毫秒（模型不自取时钟，由调用方注入）。
        now_ms: u64,
        /// 操作来源。
        origin: OpOrigin,
        /// 提交信息。
        message: String,
        /// 本次提交携带的 op（**整批算一步**）。
        ops: Vec<Op>,
    },
    /// **采纳**一条提案（抽屉的「采纳」/ `Shift+Enter`）—— `yeban_merge_proposal`
    /// 的宿主面，不是第二份合并实现。
    ///
    /// 为什么它进的是同一个 [`Plan::Merge`]：合并要动 `history.dag`（多父合并提交）、
    /// 要按提案的 `base_digest` 判冲突、要把提案状态改成 `merged`。这几件事今天
    /// 只由 [`apply_merge`] 一处实现；界面上的按钮若自己拼一套，就会长出第二个
    /// "什么叫做提案被采纳"。
    MergeProposal {
        /// 提案身份（`ProposalRow::id` 的** canonical ULID **原文；解析口径与工具面
        /// `proposalId` 共用 [`parse_id`]，非法或不存在都响亮拒绝）。
        proposal_id: String,
        /// 合并提交信息；`None` ⇒ 与工具面同一缺省口径（见 [`merge_plan`]）。
        commit_message: Option<String>,
    },
    /// **放弃**一条提案（抽屉的「放弃」/ `Esc`）—— `yeban_reject_proposal` 的宿主面。
    ///
    /// 只改记录状态（`rejected` + 时间 + 原因），**绝不**删除，也**不**产生提交
    /// ⇒ [`Plan::mutates_project`] 对它取 `false`（与 `Plan::Reject` 同一读数）。
    RejectProposal {
        /// 提案身份（同上）。
        proposal_id: String,
        /// 拒绝原因；`None` ⇒ 与工具面同一缺省口径（见 [`reject_plan`]）。
        reason: Option<String>,
    },
}

/// 一次 [`HostAction`] 施加后的**结构化读数**。
///
/// GUI 侧用它写动作日志与界面显示态，**不必**去解析工具响应 JSON：字段就在这里，
/// 与 [`Plan::Host`] 的响应是同一处定义的。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostOutcome {
    /// **实际**走的步数（撤销可能少于请求值；提交 = 1；采纳 = 真落了提交才 1，
    /// 幂等命中 = 0；放弃恒 0 —— 它不产生提交）。
    pub steps: usize,
    /// 施加后已撤销的总步数（会话运行态）。
    pub undone_total: usize,
    /// 被处理的 op 变体名（`Op::name()`，顺序 = 处理顺序）。
    pub op_kinds: Vec<String>,
    /// 施加后**新增**的那条提交身份；撤销 / 重做 / 放弃 / 采纳的幂等命中都是 `None`
    /// （从图谱的实际变化读出来，不是"请求里期望的那个"）。
    pub commit: Option<EntityId>,
    /// 施加后的**显示态**（模型读数；界面不许自己算）。
    pub display: undo_session::UndoDisplay,
}

/// 一次**宿主保存动作**（[`host_save_project`]）的结构化读数（`ROAD-M4-008` 选项 (a)：
/// 单一写者会话）。
///
/// GUI 侧用它写保存回执，**不必**解析工具响应 JSON；字段与 `yeban_save_project` 的
/// 响应同源（同一个 `apply_save` 口径），但**不经过** `Plan` / 工具分发面。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostSaveOutcome {
    /// 最终落点（调用方给的目标路径）。
    pub path: PathBuf,
    /// 写出的容器字节数。
    pub bytes: usize,
    /// 是否**跳过**了写盘（`force = false` 且内存状态与磁盘一致）。
    pub skipped: bool,
    /// 写进容器的 CAS 资产数。
    pub assets: usize,
    /// 写进 `history.dag` 的提交数。
    pub history_commits: usize,
    /// 写进容器的内嵌用户预制数（设计稿 §5 的导出收据）。
    pub embedded_preset_count: usize,
    /// 内嵌用户预制的字节总数。
    pub embedded_preset_bytes: usize,
    /// 本次保存是否带出用户预制（缺省 `true`）。
    pub include_user_presets: bool,
    /// 工程内容摘要（规范化 JSON 的 SHA-256）。
    pub digest: String,
    /// T-FIX-154：本次保存遇到的缺失样本（与 MCP apply 回执 missingSamples 同源同形状）。
    pub missing_samples: Vec<embed_samples::MissingSample>,
    /// T-FIX-498：持久化警告（"已提交但目录项未确认持久化"）；完全落盘时为 [`Option::None`]。
    ///
    /// 与 app 侧 `SaveReport.durability` 同口径：`rename` 成功后刷目录失败**不是**
    /// 保存失败，调用方应照常更新落点状态，同时把警告如实转给用户 ——
    /// ⛔ 不回滚、⛔ 不说"保存失败"。跳过落盘的分支恒为 [`Option::None`]
    /// （那次根本没写盘，没有"目录项未确认"这回事）。
    pub durability_warning: Option<String>,
}

/// 一次已经校验过的执行计划（**只读计算的产物**）。
#[derive(Debug)]
pub enum Plan {
    /// `yeban_open_project`
    Open(Box<OpenRequest>),
    /// `yeban_export_diagnostics`
    Diagnostics {
        /// 已校验的输出目录（`plan` 的产物）。
        export: Box<diagnostics::DiagnosticsExport>,
    },
    /// `yeban_save_project`
    Save {
        /// 目标路径。
        path: PathBuf,
        /// 是否**另存为**（`path` 与活跃工程路径不同）。
        save_as: bool,
        /// 将要写出的**容器字节**（`ARCH-SEC-003`；由 `write_project_container` 产出）。
        bytes: Vec<u8>,
        /// 将要写出的工程内容摘要（规范化 JSON 的 SHA-256）。
        digest: String,
        /// 是否强制落盘。
        force: bool,
        /// 相比磁盘上的内容是否真有变化。
        changed: bool,
        /// 将写进容器的 CAS 资产数。
        assets: usize,
        /// 将写进 `history.dag` 的提交数。
        history_commits: usize,
        /// 保存时一并安装的内嵌载荷（plan 阶段算好，apply 阶段安装进会话；
        /// `bytes` 里已经是带 `embedded_samples` 表的工程）。
        embedded: embed_samples::EmbeddedCollection,
        /// 将写进容器的内嵌用户预制数（设计稿 §5 的导出收据）。
        embedded_preset_count: usize,
        /// 内嵌用户预制的字节总数。
        embedded_preset_bytes: usize,
        /// 本次保存是否带出用户预制（`yeban_save_project` 的 `includeUserPresets`，
        /// 缺省 `true`；`false` 时上面两数均为 0，接收方打开缺预制会响亮报错）。
        include_user_presets: bool,
        /// 将要写出的**未合并提案段**摘要（T-FIX-43）：`apply_save` 落盘成功
        /// 后把它记为已保存口径。`changed` 的判定有一半在它身上 —— 只增删
        /// 提案时工程文档摘要不变，段变了就必须真写。
        proposals_digest: String,
    },
    /// `yeban_close_project`
    Close {
        /// 关闭前是否先保存。
        save_first: bool,
        /// 保存计划（`save_first` 且非只读时存在）。
        save: Option<Box<Self>>,
        /// 被关闭的工程路径。
        path: PathBuf,
        /// 关闭时有未保存编辑、但 `save_first=false` ⇒ 这些编辑会被丢弃。
        ///
        /// 在 `plan_close` 时以 [`Domain::is_dirty`] 快照（plan 与 apply 之间 domain 不变），
        /// dryRun 与实际关闭都据此响亮报告，绝不静默丢弃用户工作。
        discarded_dirty: bool,
    },
    /// `yeban_query_project`（只读；`apply` 是空操作）
    Query {
        /// 查询结果 `{project, entities, page}`。
        data: Value,
    },
    /// 三个提案类工具共用的落点
    Propose {
        /// 待创建的提案。
        draft: Box<ProposalDraft>,
        /// 响应是否回传**完整 op 载荷**（`arguments.includeOps`）`[BASELINE-006]`。
        ///
        /// `false`（缺省）⇒ 预览与提交响应只带结构化字段；`true` ⇒ 额外带逐条 `ops`。
        /// 这个标志放在 [`Plan`] 上而不是 [`ProposalDraft`] 上：它是**响应的形状**，
        /// 不是提案的领域内容（提案在两种取值下逐字节相同）。
        include_ops: bool,
        /// 本次提案的 `warnings[]`（**规划期**对模拟施加后的工程求值一次）。
        ///
        /// ⭐ `#178`：警告取决于工程内容（设备落在那条轨上有没有东西可发声），
        /// 而 [`ProposalDraft`] 只带 `base_digest`、不带工程本体。把它算在 `plan`
        /// 阶段随 [`Plan`] 一路带到响应，`dryRun` 预览与真正创建提案才**不可能**
        /// 各算一份、各说一套（`#175` 的 `warnings[]` 只依赖 `ops`，所以能在两处
        /// 各自调一次；本票的警告依赖文档，不能再走那条路）。
        warnings: Vec<Value>,
        /// [ADR-0029] `arguments.autoMerge`（缺省 `false`）：`true` ⇒ `apply` 在同一把
        /// 锁内**背靠背**执行合并（`apply_merge`，与 `yeban_merge_proposal` 同一实现），
        /// 一次调用完成「提案 + 合并」。`false` ⇒ 响应逐字节不变。
        auto_merge: bool,
        /// [ADR-0029] `arguments.mergeCommitMessage`：只随 `auto_merge` 生效；
        /// 缺省口径与 `plan_merge` 相同（`"merge proposal {id}"`）。
        merge_commit_message: Option<String>,
        /// ⭐ 预制初始 CC 的播种登记（只有 `yeban_apply_preset` 在预制带 `cc`
        /// 段且本次应用含乐器类别时非空）：`apply` 在提案落地后把这份装载
        /// 登记进会话 registry —— 与 `yeban_load_sfz` 同一条登记路、同一
        /// 内容寻址。`dryRun` 不走 `apply` ⇒ 不登记；其余提案工具恒 `None`，
        /// 行为逐字不变。
        sfz_load: Option<Box<sfz::SfzLoad>>,
        /// ⭐ T-FIX-48 后续 ①：本批**新绑上**（或改绑）的采样器在绑定当刻的缺样本预检。
        ///
        /// 口径（管理侧裁决）：工具结果警告是**主承载面** —— 类比 Logic Pro，缺样本
        /// 在操作当时报告；GUI 状态区只读回执里的同一份数组，⛔ 不另设 GUI 专属状态。
        /// 与 [`Self::warnings`] 同一条纪律：只在 `plan` 阶段算一次，`dryRun` 预览与
        /// 真正创建读同一份 ⇒ 不可能各说一套。⛔ 不阻断提案（绑定本身是合法的）。
        sampler_warnings: Vec<embed_samples::MissingSample>,
        /// ⭐ 第五份报告 A-3：`yeban_edit_notes` 的 `setParam`（`DeviceParam`）
        /// 在**编译期**命中的参数回显（`notes::ParamEcho` 的 JSON 形状）。
        ///
        /// 与 `warnings` 同一条纪律：它是**响应的形状**、不是提案的领域内容，
        /// 且只能在 `plan` 阶段由那一次解析产生 ⇒ 放在 [`Plan`] 上随响应走，
        /// 预览与真正创建读同一份。其余提案工具恒为空（响应不带该键）。
        param_echoes: Vec<Value>,
        /// ⭐ T-FIX-741：`yeban_edit_notes` 回执的派生读数（`clip` / `placement`）。
        ///
        /// 与 `warnings` / `param_echoes` 同一条纪律：它是**响应的形状**、不是提案内容，
        /// 在 `plan` 阶段对模拟后工程读一次，预览与真正创建读同一份。其余提案工具恒 `None`。
        clip_receipt: Option<Value>,
        /// ⭐ T-FIX-654：`yeban_propose_section` 每条生成轨的音源说明
        /// （`SectionPlan::sound_sources`，响应 `data.soundSources[]`）。
        ///
        /// 与 `warnings` / `clip_receipt` 同一条纪律：它是**响应的形状**、不是提案内容，
        /// 在 `plan` 阶段由领域层一次算清，预览与真正创建读同一份。
        /// 其余提案工具恒 `None`（响应不带该键）。
        sound_sources: Option<Value>,
        /// ⭐ T-FIX-563：本次调用经名字/序号解析出的身份回显（`resolvedIds`）。
        ///
        /// 与 `param_echoes` 同一条纪律：它是**响应的形状**、不是提案内容，在 `plan`
        /// 阶段由那一次解析产生，预览与真正创建读同一份。恒为对象：没有走名字/序号
        /// 的调用为空对象 `{}`（ULID 直给不回显，调用方已经知道它）；走了名字/序号
        /// 时含解析出的键（`trackId` / `clipId` / `sectionId`，值为规范 ULID 字符串）。
        resolved_ids: Value,
    },
    /// `yeban_merge_proposal`
    Merge {
        /// 提案身份。
        proposal_id: EntityId,
        /// 合并提交信息。
        commit_message: String,
        /// 已经在那份**提案**记录里（用于预览）。
        snapshot: Box<Proposal>,
    },
    /// `yeban_reject_proposal`
    Reject {
        /// 提案身份。
        proposal_id: EntityId,
        /// 拒绝原因。
        reason: String,
        /// 预览用的记录快照。
        snapshot: Box<Proposal>,
    },
    /// `yeban_render_master`：**已经渲染好**的产物（只差落盘）
    RenderMaster {
        /// 已编码的容器字节 + 全部实测数字。
        artifact: Box<render::RenderArtifact>,
    },
    /// `yeban_render_master_start`：已校验的请求（`apply` 才启动后台线程）
    RenderMasterStart {
        /// 与同步工具同一份校验产物。
        request: Box<render::RenderRequest>,
        /// 启动时即可见的逐轨贡献成本。
        contributions: render_task::ContributionsPlan,
    },
    /// `yeban_render_master_status`：按 `renderId` 读任务状态（只读）
    RenderMasterStatus {
        /// 已解析且确认存在的任务身份。
        render_id: String,
    },
    /// `yeban_undo` [ADR-0001 **D45**]
    Undo {
        /// 请求的步数（已校验 ≥ 1）。
        steps: usize,
        /// 只读规划时**模型给出**的可撤销深度（预览与真做共用同一口径）。
        undoable: usize,
        /// 将要被撤销的 op 变体名（只读）。
        op_kinds: Vec<&'static str>,
        /// 撤销前的活跃分支（若这次撤销之后接着编辑，会派生匿名分支）。
        branch: String,
    },
    /// `yeban_redo` [ADR-0001 **D45**]
    Redo {
        /// 请求的步数（已校验 ≥ 1）。
        steps: usize,
        /// 只读规划时的可重做深度。
        redoable: usize,
        /// 将要被重做的 op 变体名（只读）。
        op_kinds: Vec<&'static str>,
        /// 重做前的活跃分支。
        branch: String,
    },
    /// `yeban_edit_automation` [ADR-0001 **D46** 第 1 类能力]
    EditAutomation {
        /// 只读规划的产物（读的读数 + 将要写入的那个点）。
        edit: Box<automation::AutomationEdit>,
    },
    /// `yeban_query_engine_state` [ADR-0001 **D46** 第 2 类能力]（**只读**）
    EngineState {
        /// 已经组装好的读数（`apply` 原样返回，一位都不改）。
        data: Value,
    },
    /// `yeban_launch_scene`（`#290`）：把一次**量化场景启动**交给宿主。
    ///
    /// 它**不**改工程文档（[`Plan::mutates_project`] = `false`），但会改**会话/引擎
    /// 运行态**：`plan` 只解析场景与校验宿主口，`apply` 把 `request` 放进宿主的
    /// **有界**队列，由形态 A 的 `yeban-app` 在它自己的线程上调用引擎。
    /// ⚠ `data.queued` 在 `plan` 相位是 `false`（`dryRun` 预览），在 `apply` 相位改成
    /// `true`；`data.applied` **恒为 `false`** —— 量化启动在**未来**生效。
    LaunchScene {
        /// 已经解析好的请求（字段与 `EngineRuntime::queue_scene_launch` 一一对应）。
        request: scene_launch::SceneLaunchRequest,
        /// `dryRun` 预览 / 成功响应共用的场景读数。
        data: Value,
    },
    /// `yeban_list_proposals`（**只读**）：当前**未合并**的提案清单 `[#176]`。
    ///
    /// 它是 `#174` 坑②的发现面：提案记录住在 [`Domain::proposals`]（会话运行态），
    /// 此前**没有任何工具能读它** —— 调用方漏了 `proposalId` 就再也找不到那条提案。
    /// `data` 在 `plan` 里就组装好（`apply` 原样回传，一位都不改）。
    ListProposals {
        /// 已经组装好的清单（`proposals` / `openCount` / `totalCount` / `mergeTool` / `note`）。
        data: Value,
    },
    /// `yeban_audition_proposal`（**只读**）：对未合并提案做 dryRun 试听渲染。
    ///
    /// `data` 在 `plan` 里就组装好（base64 WAV + 实测读数）；`apply` 原样回传，
    /// 不写盘、不改提案记录、不推进提交图谱。
    AuditionProposal {
        /// 已经组装好的试听回执（renderer / sha256 / frames / truePeakDbtp / wavBase64）。
        data: Value,
    },
    /// `yeban_list_instruments`（**只读**，审计 `N13`）：会话 SFZ registry 的枚举。
    /// `data` 在 `plan` 里组装好（`apply` 原样回传，一位都不改）。
    ListInstruments {
        /// 已经组装好的清单（`instruments` / `count` / `note`）。
        data: Value,
    },
    /// `yeban_save_preset`：把当前轨状态另存为一份用户预制（设计稿 §2.4）。
    /// 预制在 `plan` 里已经构造并校验好（≤ 64 KiB）；`apply` 只负责写用户库，
    /// 因此 `dryRun` 拿到的预览与真调用是同一份预制，且一个字节都不写。
    /// 不改工程、不动提交图谱。
    SavePreset {
        /// 已校验的预制（`plan` 的产物）。`Box` 是刻意的：`Preset` 含多个
        /// `String` / `Value` / `Vec`，内联会把 `Plan` 的最大变体撑过 clippy
        /// 的 `large_enum_variant` 线（与 `Open(Box<OpenRequest>)` 同一口径）。
        preset: Box<Preset>,
        /// 用户库目标路径。
        path: PathBuf,
        /// 是否覆盖了同名旧文件。
        overwritten: bool,
        /// 来源音轨。
        track_id: EntityId,
    },
    /// `yeban_import_audio` [ADR-0001 **D46** 第 3 类能力]
    ImportAudio {
        /// 只读规划的产物（片段条目 + 需要登记进 CAS 池的字节）。
        import: Box<import_audio::AudioImport>,
    },
    /// `yeban_export_midi`：已经编好的 SMF 字节 + 全部实测读数。
    ///
    /// T-FIX-1131：`path` 为 `None` 时维持只读 base64 契约（apply 原样回传）；
    /// `Some` 时 apply 把同一份字节原子落盘。落盘目标在 plan 阶段过护栏预检，
    /// 但**不在 plan 落盘**（dryRun 只走 describe ⇒ 不写盘）。
    ExportMidi {
        /// 规划的产物（SMF 字节 + 计数 + SHA-256 + 可选落盘目标）。
        export: Box<export_midi::MidiExportArtifact>,
        /// 可选落盘目标（已过 `guard_output_path` 预检）。
        path: Option<PathBuf>,
    },
    /// `yeban_export_musicxml`：已经编好的 MusicXML 文本 + 全部实测读数。
    ///
    /// T-FIX-1131 的 MusicXML 版：`path` 为 `None` 时维持只读 UTF-8 文本内联契约
    /// （apply 原样回传）；`Some` 时 apply 把同一份文本原子落盘。落盘目标在 plan
    /// 阶段过护栏预检，但**不在 plan 落盘**（dryRun 只走 describe ⇒ 不写盘）。
    ExportMusicxml {
        /// 规划的产物（MusicXML 文本 + 计数 + SHA-256 + 可选落盘目标）。
        export: Box<export_musicxml::MusicXmlExportArtifact>,
        /// 可选落盘目标（已过 `guard_output_path` 预检）。
        path: Option<PathBuf>,
    },
    /// `yeban_import_midi` [MCP-TOOL-EXT-IMPORT-MIDI]
    ImportMidi(Box<import_midi::MidiImport>),
    /// `yeban_import_musicxml` [MCP-TOOL-EXT-IMPORT-MUSICXML]
    ImportMusicxml(Box<import_musicxml::MusicXmlImport>),
    /// `yeban_load_sfz`：装载一份 SFZ 乐器进**会话态**（不改工程、不落盘）。
    LoadSfz {
        /// 已经解析好的装载产物（`apply` 把它登记进会话 registry）。
        load: Box<sfz::SfzLoad>,
    },
    /// `yeban_render_sfz_wav`：用已装载的 SFZ 音色导出 WAV（渲染 + 编码都在 `plan` 里）。
    RenderSfzWav {
        /// 已经渲染并编码好的产物（`apply` 只落盘）。
        artifact: Box<sfz::SfzWavArtifact>,
    },
    /// `yeban_ara_bind`：绑定一段音频到 ARA 插件（`apply` 打开会话并登记）。
    AraBind {
        /// 插件路径（.vst3 包路径或散动态库路径；`Host::resolve_module_path` 口径）。
        plugin_path: String,
        /// ARA 类名（不给则取首个 ARA 类；类名配对见 `AraSession::open`）。
        plugin_id: Option<String>,
        /// 片段 wav 路径（`plan` 已解码；`apply` 只用 PCM，不再读盘）。
        wav_path: PathBuf,
        /// 解码后的片段 PCM（`plan` 的产物）。
        pcm: PcmData,
        /// T-FIX-352：解码前算出的驻留估计（apply 登记进总量账）。
        estimated_bytes: u64,
        /// 片段速度（BPM；缺省 120）。
        tempo_bpm: f64,
        /// 循环迭代数（≥1；缺省 1）。
        loop_iterations: usize,
        /// 静音摆放（缺省 false）。
        muted: bool,
    },
    /// `yeban_ara_render`：把已绑定 ARA 会话离线渲染成 WAV（`apply` 渲染 + 落盘）。
    AraRender {
        /// 会话 id（`yeban_ara_bind` 的响应）。
        session_id: String,
        /// 输出 wav 路径。
        out_path: PathBuf,
        /// 渲染块大小（1..=4096；缺省 1024）。
        block_frames: usize,
    },
    /// `yeban_ara_unbind`：解绑并释放一个 ARA 会话（T-FIX-25 / #24.5）。
    AraUnbind {
        /// 要解绑的会话 id。
        session_id: String,
    },
    /// `yeban_export_stems`（`ADR-0030`）：逐轨弹分轨（`N + 1` 次渲染与编码都在 `plan` 里）。
    ExportStems {
        /// 已经渲染并编码好的整批分轨（`apply` 只逐条落盘）。
        batch: Box<stems::StemBatch>,
    },
    /// `yeban_record_wav`：录一段测试音（`ARCH-REC-001` 三段）并编码成 WAV。
    RecordWav {
        /// 已经录完并编码好的产物（`apply` 只落盘）。
        artifact: Box<record_wav::RecordArtifact>,
    },
    /// `yeban_export_logic`：把活跃工程写成 `.logicx` bundle（映射在 `plan` 里完成）。
    ExportLogic {
        /// 已经生成好的 bundle 文件（`apply` 逐文件原子落盘）。
        artifact: Box<export_logic::LogicArtifact>,
    },
    /// `yeban_export_als`：把活跃工程写成 `.als` 文件（映射与 Gzip 在 `plan` 里完成）。
    ExportAls {
        /// 已经编码好的 `.als` 字节（`apply` 原子落盘）。
        artifact: Box<export_als::AlsArtifact>,
    },
    /// `yeban_midi_input_probe`（**只读**）：物理 MIDI 输入端口的一段事件窗口。
    ///
    /// ⚠ 与 `ExportMidi` 一样**不改工程、不落盘**：`plan` 里已经收完那段窗口，
    /// `apply` 只原样回传读数。**不可用**（未启用 `midi-input`／零端口／宿主不可用）
    /// 与**端口选择非法**都在 `plan` 里变成结构化 `Fault`，⛔ 不会走到这里。
    MidiInputProbe {
        /// 已经收完并算好的读数（`apply` 原样回传，一位都不改）。
        report: Box<midi_input::ProbeReport>,
    },
    /// `synthesize_singing`（伶人 SVS 提交）：提交回执（或 `dryRun` 预览）。
    ///
    /// 提交本身是**外部**副作用（服务端建任务），不改工程文档、不落盘；
    /// `dryRun` 时 `plan` 只校验参数、不提交（见 `svs` 模块头的分工说明）。
    SvsSubmit {
        /// 提交回执 `{jobId, status, partsTotal, takesTotal, serviceUrl}`
        /// 或 `dryRun` 预览 `{wouldSubmit, serviceUrl, partsTotal, takesTotal}`。
        data: Value,
    },
    /// `svs_job`（状态 / 回执）：只读读数，`plan` 里已取好，`apply` 原样回传。
    SvsJob {
        /// 状态摘要 `{jobId, status, partsTotal, takesTotal, partsCompleted,
        /// takesCompleted, error}` 或回执 `{jobId, receipt}`。
        data: Value,
    },
    /// `svs_job`（`want=audio`）：取回 wav；`trackId` 给定时落轨。
    ///
    /// `import` 为 `Some` ⇔ 真落轨（`apply` 走 `import_audio::apply` 再合并
    /// 报告）；`None` ⇔ 只取回（不落轨）或 `dryRun` 预览。
    SvsAudio {
        /// 只读规划的产物（`import_audio::plan` 的同一产物；落轨时才有）。
        import: Option<Box<import_audio::AudioImport>>,
        /// SVS 侧报告（任务 / part / 遍 / 模型 / 放置语义 / 暂存路径）。
        report: Value,
    },
    /// `get_song_overview`（**只读**）：整曲多层总览图（设计稿 §8，Phase 1）。
    /// `data` 在 `plan` 里就组装好（`apply` 原样回传，一位都不改）。
    SongOverview {
        /// 已经组装好的总览（`schema_version` / `song_meta` /
        /// `band_definitions_hz` / `structural_summary` / `bar_series`
        /// + `provider` / `resolution`，`include_png_path` 时另有
        ///   `pngPath: null` + `pngNote`）。
        ///
        /// `format: "html"` 时 `data` 是完整 HTML 报告字符串（不是对象）。
        data: Value,
    },
    /// `yeban_correct_pitch`（OTCP 音高校正提交，`ADR-0070`）：提交回执
    /// （或 `dryRun` 预览）。
    ///
    /// 提交本身是**外部**副作用（后台线程驱动 OpenTune 子进程建任务），
    /// 不改工程文档、不落盘工程；`dryRun` 时 `plan` 只校验参数、不提交
    /// （见 `otcp` 模块头的分工说明）。
    OtcpSubmit {
        /// 提交回执 `{jobId, status: "running", dryRun, server, notesBefore, receiptPath}`
        /// 或 `dryRun` 预览 `{wouldSubmit, trackId, clipId, keyRoot, scale, mode, tuningHz, autoMerge, predictOnly}`。
        data: Value,
    },
    /// `yeban_correct_pitch_job`（状态 / 交付）：只读读数（`plan` 里已取好，
    /// `apply` 原样回传）—— 但 `succeeded` 且未交付时 `plan` 产出的不是它，
    /// 而是下面的 `OtcpDeliver`。
    OtcpJob {
        /// 状态数据 `{jobId, status, dryRun, contentId, notesBefore, notesAfter,
        /// measurement, asset, error, server, receiptPath}`（成功时另有
        /// `proposal` / `delivery` 块）。
        data: Value,
    },
    /// `yeban_correct_pitch_notes`（**只读**）：某片段最近一次校正的检测音符表。
    /// `data` 在 `plan` 里就从任务收据里读好（`apply` 原样回传，一位都不改）。
    OtcpNotes {
        /// 音符表 `{jobId, contentId, tuningHz, totalCount, notes}`。
        data: Value,
    },
    /// `yeban_correct_pitch_job`（`succeeded` 且未交付）：交付一次校正。
    ///
    /// 与 `Plan::Propose` 同一款提案（`SetAsset` 登记新资产 + `SetClipAsset`
    /// 换片段引用），只是资产字节随计划一起带到 `apply`（`apply` 先
    /// `put_asset` 再 `apply_propose`，最后给收据记交付）。
    OtcpDeliver {
        /// 待创建的提案（与 `Plan::Propose` 的 `draft` 同一款）。
        draft: Box<ProposalDraft>,
        /// 响应是否回传完整 op 载荷（本变体恒为 `false`，字段只为与
        /// `Plan::Propose` 的 `apply_propose` 签名对齐）。
        include_ops: bool,
        /// 本次提案的 `warnings[]`（恒为空 —— 见 `otcp::plan_succeeded_job`
        /// 的注释：`[SetAsset, SetClipAsset]` 不触发任何一条警告规则）。
        warnings: Vec<Value>,
        /// 交付时是否立即合并提案（提交时记录的值）。
        auto_merge: bool,
        /// 合并提交信息（本变体恒为 `None`：用缺省文案）。
        merge_commit_message: Option<String>,
        /// 校正后导出的 WAV 字节（`plan` 里已读好；`apply` 登记进会话 CAS 池）。
        asset_bytes: Vec<u8>,
        /// 任务 id（交付收据记 `delivered_proposal_id` 用）。
        job_id: String,
    },
    /// `compare_song_snapshots`（**只读**）：两版快照的 A/B Diff（设计稿 §8.3，
    /// Phase 2）。`data` 在 `plan` 里就组装好（`apply` 原样回传，一位都不改）。
    CompareSongSnapshots {
        /// 已经组装好的 Diff（`schema_version` / `snapshot_a` /
        /// `snapshot_b` / `meta_changes` / `summary` / `bar_diffs` /
        /// `bars_added` / `bars_removed` / `anomalies_*` /
        /// `repetition_changes` / `structural_changes`）。
        data: Value,
    },
    /// `yeban_auto_align_tracks`（自动相位对齐，手动层第二层）：测量结果 +
    /// 可选的补偿提案（`OtcpDeliver` 同款：`data` + 可选 `draft`）。
    ///
    /// `draft` 为 `Some` ⇔ `apply: true` 且有补偿可写（lag ≠ 0 或极性反转）；
    /// `None` ⇔ 只测量（`apply: false` / 无事可做 / `dryRun` 预览）。
    /// 补偿只延时先到的轨（正延时），写 `Op::SetTrackDelay`（+ 极性反转时
    /// `Op::SetTrackPolarity`），提案 kind 为 `"notes"`。
    PhaseAlignAuto {
        /// 测量结果（成功响应的 `data` 主体；`apply` 原样回传并拼提案块）。
        data: Value,
        /// `apply: true` 且有补偿可写时待创建的提案；`None` = 只测量。
        draft: Option<Box<ProposalDraft>>,
        /// 响应是否回传完整 op 载荷（`arguments.includeOps`）。
        include_ops: bool,
        /// 本次提案的 `warnings[]`（恒为空：延时与极性 op 不触发任何一条警告规则）。
        warnings: Vec<Value>,
        /// 交付时是否立即合并提案（提交时记录的值）。
        auto_merge: bool,
        /// 合并提交信息（`None` = 用缺省文案）。
        merge_commit_message: Option<String>,
    },
    /// **宿主动作**（形态 A 的 GUI 经唯一可变权威写入；`ROAD-M4-008` 选项 (a) 第二片）。
    ///
    /// 工具面的 [`plan`] **永远不产出**这个变体（它不是任何一个 `yeban_*` 工具）；
    /// 它只由 [`apply_host`] 构造，再交给 [`apply`] —— 因此它走的是与工具路径
    /// **同一条**施加链，`apply_revision` / `sync_session` 一位不少。
    Host(HostAction),
}

impl Plan {
    /// 计划的工具名（用于预览信封）。
    #[must_use]
    pub const fn op(&self) -> &'static str {
        match self {
            Self::Open(..) => "open",
            Self::Save { .. } => "save",
            Self::Close { .. } => "close",
            Self::Query { .. } => "query",
            Self::Diagnostics { .. } => "diagnostics",
            Self::Propose { .. } => "propose",
            Self::Merge { .. } => "merge",
            Self::Reject { .. } => "reject",
            Self::RenderMaster { .. } => "render",
            Self::RenderMasterStart { .. } => "render_start",
            Self::RenderMasterStatus { .. } => "render_status",
            Self::Undo { .. } => "undo",
            Self::Redo { .. } => "redo",
            Self::EditAutomation { .. } => "edit_automation",
            Self::EngineState { .. } => "engine_state",
            Self::LaunchScene { .. } => "launch_scene",
            Self::ListProposals { .. } => "list_proposals",
            Self::AuditionProposal { .. } => "audition_proposal",
            Self::ListInstruments { .. } => "list_instruments",
            Self::SavePreset { .. } => "save_preset",
            Self::ImportAudio { .. } => "import_audio",
            Self::ExportMidi { .. } => "export_midi",
            Self::ExportMusicxml { .. } => "export_musicxml",
            Self::ImportMidi(_) => "import_midi",
            Self::ImportMusicxml(_) => "import_musicxml",
            Self::LoadSfz { .. } => "load_sfz",
            Self::RenderSfzWav { .. } => "render_sfz_wav",
            Self::AraBind { .. } => "ara_bind",
            Self::AraRender { .. } => "ara_render",
            Self::AraUnbind { .. } => "ara_unbind",
            Self::ExportStems { .. } => "export_stems",
            Self::RecordWav { .. } => "record_wav",
            Self::ExportLogic { .. } => "export_logic",
            Self::ExportAls { .. } => "export_als",
            Self::MidiInputProbe { .. } => "midi_input_probe",
            Self::SvsSubmit { .. } => "svs_submit",
            Self::SvsJob { .. } => "svs_job",
            Self::SvsAudio { .. } => "svs_audio",
            Self::SongOverview { .. } => "song_overview",
            Self::OtcpSubmit { .. } => "otcp_submit",
            Self::OtcpJob { .. } => "otcp_job",
            Self::OtcpNotes { .. } => "otcp_notes",
            Self::OtcpDeliver { .. } => "otcp_deliver",
            Self::CompareSongSnapshots { .. } => "compare_song_snapshots",
            Self::PhaseAlignAuto { .. } => "phase_align_auto",
            // 宿主动作不是工具（`plan` 不产出它）；名字只用于留痕与判据点名。
            Self::Host(_) => "host_action",
        }
    }

    /// 该计划会向提交图谱添加的提交数（`dryRun` 的"提交数不变"判据用它预测）。
    ///
    /// `Open` 的增量是**变量**（恢复的 `history.dag` 有多少条提交就装多少条），
    /// 因此它的预测值由 [`Plan::planned_commit_count`] 单独给出，不在这里。
    #[must_use]
    pub fn commit_delta(&self) -> usize {
        match self {
            Self::Propose { .. } | Self::Merge { .. } | Self::OtcpDeliver { .. } => 1,
            // 有补偿提案才提交；只测量 / 预览 = 0。
            Self::PhaseAlignAuto { draft, .. } => usize::from(draft.is_some()),
            // 只写一个点的自动化编辑 = 一条提交；只读调用（没有 `point`）= 0。
            Self::EditAutomation { edit } => usize::from(edit.write.is_some()),
            // 真登记才提交；幂等命中（内容已存在）一位都不改。
            Self::ImportAudio { import } => usize::from(!import.ops.is_empty()),
            // SVS 落轨与音频导入同一口径；只取回 / 预览 = 0。
            Self::SvsAudio { import, .. } => import
                .as_ref()
                .map_or(0, |import| usize::from(!import.ops.is_empty())),
            Self::ImportMidi(_) => 1,
            Self::ImportMusicxml(_) => 1,
            // 宿主动作：提交恰好一条 `Op::Batch`；撤销 / 重做不动图谱。
            Self::Host(action) => match action {
                HostAction::Commit { ops, .. } => usize::from(!ops.is_empty()),
                HostAction::Undo { .. } | HostAction::Redo { .. } => 0,
                // 采纳 = 工具面的合并（一条多父合并提交）；已合并再点一次是幂等命中,
                // 那位读数由 [`apply_merge`] 的 `alreadyMerged` 分支负责, 这里说的
                // 是"这个动作**计划**添加几条"。
                HostAction::MergeProposal { .. } => 1,
                // 放弃只改提案记录, 一位提交都不加。
                HostAction::RejectProposal { .. } => 0,
            },
            Self::Open(..)
            | Self::Save { .. }
            | Self::Close { .. }
            | Self::Query { .. }
            | Self::Diagnostics { .. }
            | Self::Reject { .. }
            | Self::RenderMaster { .. }
            | Self::RenderMasterStart { .. }
            | Self::RenderMasterStatus { .. }
            // 引擎/会话读数是**只读**的。
            | Self::EngineState { .. }
            // 未合并提案清单也**只读**（不动工程、不动提案记录）。
            | Self::ListProposals { .. }
            // 提案盲听只渲染克隆体（不写盘、不改提案、不动图谱）。
            | Self::AuditionProposal { .. }
            // 会话乐器清单同样只读（枚举会话 registry）。
            | Self::ListInstruments { .. }
            // 用户预制另存只写用户库（不改工程、不动图谱）。
            | Self::SavePreset { .. }
            // SMF 导出也是**只读**的（字节只回传，不落盘、不改工程）。
            | Self::ExportMidi { .. }
            // MusicXML 导出也是**只读**的（文本只回传，不落盘、不改工程）。
            | Self::ExportMusicxml { .. }
            // SFZ 装载只动**会话态** registry（不是工程文档）；SFZ 导出与录音只写盘。
            | Self::LoadSfz { .. }
            | Self::RenderSfzWav { .. }
            | Self::AraBind { .. }
            | Self::AraRender { .. }
            | Self::AraUnbind { .. }
            | Self::ExportStems { .. }
            | Self::RecordWav { .. }
            | Self::ExportLogic { .. }
            | Self::ExportAls { .. }
            // 物理 MIDI 探针只读硬件端口，⛔ 不碰工程文档、⛔ 不落盘。
            | Self::MidiInputProbe { .. }
            // SVS 提交 / 状态 / 回执不产生提交；落轨那条走上面的 `SvsAudio` 臂。
            | Self::SvsSubmit { .. }
            | Self::SvsJob { .. }
            // OTCP 提交 / 状态 / 音符表不产生提交；交付那条走上面的 `OtcpDeliver` 臂。
            | Self::OtcpSubmit { .. }
            | Self::OtcpJob { .. }
            | Self::OtcpNotes { .. }
            // 整曲总览是只读读数（provider 只算数，不改工程）。
            | Self::SongOverview { .. }
            // 快照 Diff 是入参的纯函数（不读工程、不落盘）⇒ 提交数不变。
            | Self::CompareSongSnapshots { .. }
            // 场景启动不改工程文档（只改会话/引擎运行态）⇒ 提交数不变。
            | Self::LaunchScene { .. }
            // 撤销 / 重做**不动提交图谱**（只动文档与游标）⇒ 提交数不变。
            | Self::Undo { .. }
            | Self::Redo { .. } => 0,
        }
    }

    /// 施加后提交图谱里的提交数（`dryRun` 预览的**精确**预测，不是 `+delta` 的近似）。
    ///
    /// `Open` 会**整体替换**图谱（恢复 `history.dag` 或建一条根提交），所以
    /// `current + 1` 在"打开一个带历史的容器"时是错的读数 —— 这条判据存在的意义
    /// 就是不让预览报一个自己都知道不对的数。
    #[must_use]
    pub fn planned_commit_count(&self, domain: &Domain) -> usize {
        match self {
            Self::Open(request) => request
                .history
                .as_ref()
                .map_or(1, |graph| graph.commit_count()),
            other => domain.commit_count() + other.commit_delta(),
        }
    }

    /// 这个计划**可能改动工程文档**吗（只读变体 = `false`）。
    ///
    /// 与 [`Self::op`] / [`Self::commit_delta`] 同一位置、同一风格：它是
    /// [`Domain::apply_revision`] 的**推进口径**，因此"一次查询把界面刷新了一遍"
    /// 在结构上不会发生。三处容易搞错的地方都写在这里，而不是散在 `apply_inner` 里：
    ///
    /// | 变体 | 为什么是这个答案 |
    /// | :--- | :--- |
    /// | `Propose` / `Reject` | 只动提案记录与提案分支 —— 工作工程（`Active::project`）一位不变，因此界面**不需要**重投影 |
    /// | `Save` / `Close` | `Save` 只改"未保存标记"；`Close` 把工程整体放掉（从"有工程"变成"没有工程"），投影确实会失效 ⇒ 算**可能改**，由调用方如实处理"没有活跃工程"这一档 |
    /// | `Undo` / `Redo` | 不动提交图谱（`commit_delta` = 0），但**真的动工程字节** ⇒ 必须算 |
    #[must_use]
    pub fn mutates_project(&self) -> bool {
        match self {
            Self::Open(..) | Self::Close { .. } | Self::Merge { .. } => true,
            // 撤销 / 重做只移动游标，但工程字节真的回退/前进。
            Self::Undo { .. } | Self::Redo { .. } => true,
            // 只写一个点的自动化编辑改工程；只读调用（没有 `point`）一位都不改。
            Self::EditAutomation { edit } => edit.write.is_some(),
            // 真登记才改工程；幂等命中（内容已存在）一位都不改。
            Self::ImportAudio { import } => !import.ops.is_empty(),
            // SVS 落轨与音频导入同一口径；只取回 / 预览不改工程。
            Self::SvsAudio { import, .. } => import
                .as_ref()
                .is_some_and(|import| !import.ops.is_empty()),
            Self::ImportMidi(import) => !import.ops.is_empty(),
            Self::ImportMusicxml(import) => !import.ops.is_empty(),
            // 宿主动作：撤销 / 重做真的动工程字节；提交在携带 op 时才算（空批不改文档）。
            Self::Host(action) => match action {
                HostAction::Commit { ops, .. } => !ops.is_empty(),
                HostAction::Undo { .. } | HostAction::Redo { .. } => true,
                // 采纳把提案的 op 落到主分支上 ⇒ 工作工程真的变了（界面要重投影）。
                HostAction::MergeProposal { .. } => true,
                // 放弃与工具面的 `Plan::Reject` 同一读数：只动提案记录, 工作工程一位不变。
                HostAction::RejectProposal { .. } => false,
            },
            Self::Save { .. }
            | Self::Query { .. }
            | Self::Diagnostics { .. }
            | Self::Propose { .. }
            | Self::OtcpDeliver { .. }
            // 自动相位对齐与 `Propose` 同一款（只动提案记录与提案分支）。
            | Self::PhaseAlignAuto { .. }
            | Self::Reject { .. }
            | Self::RenderMaster { .. }
            | Self::RenderMasterStart { .. }
            | Self::RenderMasterStatus { .. }
            // 引擎/会话读数是**只读**的。
            | Self::EngineState { .. }
            // 未合并提案清单也**只读**（不动工程、不动提案记录）。
            | Self::ListProposals { .. }
            // 提案盲听只渲染克隆体（不写盘、不改提案、不动图谱）。
            | Self::AuditionProposal { .. }
            // 会话乐器清单同样只读（枚举会话 registry）。
            | Self::ListInstruments { .. }
            // 用户预制另存只写用户库（不改工程文档）。
            | Self::SavePreset { .. }
            // SMF 导出也是**只读**的（字节只回传，不落盘、不改工程）。
            | Self::ExportMidi { .. }
            // MusicXML 导出也是**只读**的（文本只回传，不落盘、不改工程）。
            | Self::ExportMusicxml { .. }
            // SFZ 装载只动会话态 registry（不是工程文档）；SFZ 导出与录音只写盘。
            | Self::LoadSfz { .. }
            | Self::RenderSfzWav { .. }
            // ARA 绑定只动会话态 registry；ARA 渲染只写盘（两者都不改工程文档）。
            | Self::AraBind { .. }
            | Self::AraRender { .. }
            | Self::AraUnbind { .. }
            | Self::ExportStems { .. }
            | Self::RecordWav { .. }
            | Self::ExportLogic { .. }
            | Self::ExportAls { .. }
            // 物理 MIDI 探针只读硬件端口（连工程都不要求活跃）。
            | Self::MidiInputProbe { .. }
            // 场景启动只往宿主队列里放一条请求：工程文档一个字节都不改
            // ⇒ ⛔ 不推进 `apply_revision`（界面不需要重投影）。
            | Self::LaunchScene { .. }
            // SVS 提交 / 状态 / 回执不改工程文档（提交是外部副作用）。
            | Self::SvsSubmit { .. }
            | Self::SvsJob { .. }
            // OTCP 提交 / 状态 / 音符表不改工程文档（提交是外部副作用）；
            // 交付与 `Propose` 同一款（只动提案记录与提案分支）。
            | Self::OtcpSubmit { .. }
            | Self::OtcpJob { .. }
            | Self::OtcpNotes { .. }
            // 整曲总览是只读读数（provider 只算数）。
            | Self::SongOverview { .. }
            // 快照 Diff 是入参的纯函数（不读工程、不落盘）。
            | Self::CompareSongSnapshots { .. } => false,
        }
    }

    /// 施加后工程的形态（`None` 表示"工程内容不变"）。
    ///
    /// 这是 `dryRun` 的**差异预览**：把"将要发生什么"算出来给调用方看，
    /// 但**不改**真实状态（`Merge` 与撤销 / 重做都在克隆体上模拟）。
    ///
    /// 撤销 / 重做的模拟走的就是 [`crate::undo_session`] 里的那个 `undo` / `redo`
    /// （在克隆体上跑），因此预览与真做**不可能**漂移。
    ///
    /// # Errors
    ///
    /// `Merge` 的 op 无法整体施加（即真的会冲突）→ `CONFLICT`；
    /// 撤销 / 重做没有可动的东西 → 对应领域失败（`INDEX_OUT_OF_BOUNDS`）。
    pub fn project_after(&self, domain: &Domain) -> Result<Option<YebanProjectV1>, Fault> {
        match self {
            Self::Open(request) => Ok(Some((*request.project).clone())),
            Self::Merge { snapshot, .. } => simulate_merge(domain, snapshot),
            Self::Undo { steps, .. } => {
                let current = domain.active_project().ok_or_else(no_active_project)?;
                undo_session::simulate_undo(domain.graph(), current, domain.undo_state(), *steps)
                    .map(Some)
                    .map_err(undo_refusal_to_fault)
            }
            Self::Redo { steps, .. } => {
                let current = domain.active_project().ok_or_else(no_active_project)?;
                undo_session::simulate_redo(domain.graph(), current, domain.undo_state(), *steps)
                    .map(Some)
                    .map_err(undo_refusal_to_fault)
            }
            // 差异预览的**模拟**：写入一个自动化点 / 登记一个音频片段。
            // 两者都只走 `Op::apply`（模型自己的实现），因此预览不可能与真做漂移；
            // 只读调用（没有点 / 幂等命中）返回 `None` ⇒ "工程内容不变"。
            Self::EditAutomation { edit } => {
                let ops = edit.ops();
                if ops.is_empty() {
                    return Ok(None);
                }
                let current = domain.active_project().ok_or_else(no_active_project)?;
                let mut simulated = current.clone();
                Op::Batch {
                    ops,
                    description: "dryRun edit_automation".to_owned(),
                }
                .apply(&mut simulated)
                .map_err(|failure| error::from_model("自动化写入模拟", &failure))?;
                Ok(Some(simulated))
            }
            Self::ImportAudio { import } => {
                if import.ops.is_empty() {
                    return Ok(None);
                }
                let current = domain.active_project().ok_or_else(no_active_project)?;
                let mut simulated = current.clone();
                // 与 `undo_session::commit` 同一口径：`ops` 是**顺序**施加的
                // （`commit` 把它们包成 `Op::Batch`，而模型层的 `Batch` 就是顺序 + 原子）。
                for op in &import.ops {
                    op.apply(&mut simulated)
                        .map_err(|failure| error::from_model("音频登记模拟", &failure))?;
                }
                Ok(Some(simulated))
            }
            // SVS 落轨与音频导入同一段模拟；只取回 / 预览 / 幂等命中 = 工程不变。
            Self::SvsAudio { import, .. } => {
                let Some(import) = import else {
                    return Ok(None);
                };
                if import.ops.is_empty() {
                    return Ok(None);
                }
                let current = domain.active_project().ok_or_else(no_active_project)?;
                let mut simulated = current.clone();
                for op in &import.ops {
                    op.apply(&mut simulated)
                        .map_err(|failure| error::from_model("SVS 音频落轨模拟", &failure))?;
                }
                Ok(Some(simulated))
            }
            // SVS 提交 / 状态 / 回执不改工程内容 ⇒ `dryRun` 的工程差异是 `None`。
            // OTCP 提交 / 状态 / 音符表同样只读。
            Self::SvsSubmit { .. }
            | Self::SvsJob { .. }
            | Self::OtcpSubmit { .. }
            | Self::OtcpJob { .. }
            | Self::OtcpNotes { .. } => Ok(None),
            Self::ImportMidi(import) => {
                if import.ops.is_empty() {
                    return Ok(None);
                }
                let current = domain.active_project().ok_or_else(no_active_project)?;
                let mut simulated = current.clone();
                for op in &import.ops {
                    op.apply(&mut simulated)
                        .map_err(|failure| error::from_model("MIDI 导入模拟", &failure))?;
                }
                Ok(Some(simulated))
            }
            Self::ImportMusicxml(import) => {
                if import.ops.is_empty() {
                    return Ok(None);
                }
                let current = domain.active_project().ok_or_else(no_active_project)?;
                let mut simulated = current.clone();
                for op in &import.ops {
                    op.apply(&mut simulated)
                        .map_err(|failure| error::from_model("MusicXML 导入模拟", &failure))?;
                }
                Ok(Some(simulated))
            }
            // 宿主动作的差异预览：与真做**共用**同一个 `undo_session` / `Op::apply`
            // （尽管 `plan` 永不产出这个变体，这里的口径仍与真做一致）。
            Self::Host(action) => match action {
                HostAction::Undo { steps } => {
                    let current = domain.active_project().ok_or_else(no_active_project)?;
                    undo_session::simulate_undo(
                        domain.graph(),
                        current,
                        domain.undo_state(),
                        *steps,
                    )
                    .map(Some)
                    .map_err(undo_refusal_to_fault)
                }
                HostAction::Redo { steps } => {
                    let current = domain.active_project().ok_or_else(no_active_project)?;
                    undo_session::simulate_redo(
                        domain.graph(),
                        current,
                        domain.undo_state(),
                        *steps,
                    )
                    .map(Some)
                    .map_err(undo_refusal_to_fault)
                }
                HostAction::Commit { ops, message, .. } => {
                    if ops.is_empty() {
                        return Ok(None);
                    }
                    let current = domain.active_project().ok_or_else(no_active_project)?;
                    let mut simulated = current.clone();
                    Op::Batch {
                        ops: ops.clone(),
                        description: message.clone(),
                    }
                    .apply(&mut simulated)
                    .map_err(|failure| error::from_model("宿主动作提交模拟", &failure))?;
                    Ok(Some(simulated))
                }
                // 采纳的预览与工具面的 `Plan::Merge` **同一段模拟**（`simulate_merge`）;
                // 身份解析失败 / 提案不存在 ⇒ 与真做同一个拒绝（⛔ 不报"工程不变"）。
                HostAction::MergeProposal { proposal_id, .. } => {
                    let (_, snapshot) = proposal_for_host(domain, proposal_id)?;
                    simulate_merge(domain, &snapshot)
                }
                // 放弃一个字节都不改工程（只改提案记录）⇒ 差异预览就是"无差异"。
                // 但“无差异”不是“无需工程”：没有活跃工程时预览也必须与施加同报
                // NO_ACTIVE_PROJECT，不能先给出一张空 diff 让界面误以为可点。
                HostAction::RejectProposal { .. } => {
                    require_active(domain)?;
                    Ok(None)
                }
            },
            Self::Save { .. }
            | Self::Close { .. }
            | Self::Query { .. }
            | Self::Diagnostics { .. }
            | Self::Propose { .. }
            | Self::OtcpDeliver { .. }
            | Self::Reject { .. }
            | Self::RenderMaster { .. }
            | Self::RenderMasterStart { .. }
            | Self::RenderMasterStatus { .. }
            | Self::EngineState { .. }
            | Self::ListProposals { .. }
            | Self::AuditionProposal { .. }
            | Self::ListInstruments { .. }
            // 用户预制另存不改工程内容 ⇒ `dryRun` 的“工程差异”是 `None`。
            | Self::SavePreset { .. }
            | Self::ExportMidi { .. }
            | Self::ExportMusicxml { .. }
            | Self::LoadSfz { .. }
            | Self::RenderSfzWav { .. }
            // ARA 绑定只动会话态 registry；ARA 渲染只写盘（两者都不改工程文档）。
            | Self::AraBind { .. }
            | Self::AraRender { .. }
            | Self::AraUnbind { .. }
            | Self::ExportStems { .. }
            | Self::RecordWav { .. }
            | Self::ExportLogic { .. }
            | Self::ExportAls { .. }
            // 探针不改工程内容（连工程都不要求活跃）。
            | Self::MidiInputProbe { .. }
            // 场景启动不改工程文档 ⇒ `dryRun` 的“工程差异”是 `None`。
            | Self::LaunchScene { .. }
            // 整曲总览是只读读数 ⇒ `dryRun` 的“工程差异”同样是 `None`。
            | Self::SongOverview { .. }
            // 快照 Diff 是入参的纯函数 ⇒ `dryRun` 的“工程差异”同样是 `None`。
            | Self::CompareSongSnapshots { .. }
            // 自动相位对齐只建提案（或只测量）⇒ 工作工程一位不变。
            | Self::PhaseAlignAuto { .. } => Ok(None),
        }
    }

    /// `dryRun` 的预览载荷（**只读**）。
    ///
    /// # Errors
    ///
    /// 差异预览本身需要模拟合并且模拟失败时返回 `CONFLICT`。
    pub fn describe(&self, domain: &Domain) -> Result<Value, Fault> {
        let mut preview = Map::new();
        preview.insert("plan".to_owned(), Value::from(self.op()));
        match self {
            Self::Open(request) => {
                preview.insert(
                    "path".to_owned(),
                    Value::from(request.path.display().to_string()),
                );
                preview.insert("readOnly".to_owned(), Value::from(request.read_only));
                preview.insert("bytes".to_owned(), Value::from(request.bytes));
                // `format` 只有一个取值（`ADR-0001 D43`）：常量，不是枚举。
                preview.insert("format".to_owned(), Value::from(store::DOCUMENT_FORMAT));
                preview.insert(
                    "historyCommits".to_owned(),
                    Value::from(
                        request
                            .history
                            .as_ref()
                            .map_or(0, |graph| graph.commit_count()),
                    ),
                );
                preview.insert("assets".to_owned(), Value::from(request.assets.len()));
                preview.insert(
                    "projectDigest".to_owned(),
                    Value::from(request.digest.clone()),
                );
                preview.insert("alreadyOpen".to_owned(), Value::from(request.already_open));
                if let Some(sample) = request.sample.clone() {
                    preview.insert("sample".to_owned(), Value::from(sample));
                }
                preview.insert("summary".to_owned(), project_summary(&request.project));
            }
            Self::Save {
                path,
                save_as,
                bytes,
                digest,
                force,
                changed,
                assets,
                history_commits,
                embedded,
                embedded_preset_count,
                embedded_preset_bytes,
                include_user_presets,
                proposals_digest,
            } => {
                preview.insert("path".to_owned(), Value::from(path.display().to_string()));
                if *save_as {
                    preview.insert("saveAs".to_owned(), Value::from(true));
                }
                preview.insert("bytes".to_owned(), Value::from(bytes.len()));
                preview.insert("format".to_owned(), Value::from(store::DOCUMENT_FORMAT));
                // 提案段在场 ⇔ 段摘要 ≠ 空字节摘要（无段时的口径）。
                let has_proposals = *proposals_digest != store::digest_of(&[]);
                preview.insert(
                    "containerEntries".to_owned(),
                    Value::from(2 + assets + embedded_preset_count + usize::from(has_proposals)),
                );
                preview.insert("proposalsPersisted".to_owned(), Value::from(has_proposals));
                preview.insert("assets".to_owned(), Value::from(*assets));
                preview.insert("historyCommits".to_owned(), Value::from(*history_commits));
                preview.insert("projectDigest".to_owned(), Value::from(digest.clone()));
                preview.insert("force".to_owned(), Value::from(*force));
                preview.insert("changed".to_owned(), Value::from(*changed));
                preview.insert("atomic".to_owned(), Value::from(true));
                // ⭐ T-FIX-48：缺失样本不再拒存——但在回执里点名（轨道 ＋ 绑定 ＋ 样本键）。
                let missing = &embedded.missing;
                preview.insert(
                    "missingSamples".to_owned(),
                    serde_json::json!({
                        "count": missing.len(),
                        "items": missing
                            .iter()
                            .map(|item| serde_json::json!({
                                "trackId": item.track_id,
                                "binding": item.binding,
                                "sample": item.sample,
                                "reason": item.reason,
                                "detail": item.detail,
                            }))
                            .collect::<Vec<_>>(),
                    }),
                );
                preview.insert(
                    "embeddedPresets".to_owned(),
                    serde_json::json!({
                        "count": embedded_preset_count,
                        "bytes": embedded_preset_bytes,
                        "includedUserPresets": include_user_presets,
                    }),
                );
                preview.insert(
                    "strategy".to_owned(),
                    Value::from(
                        "容器字节 (ARCH-SEC-003: project.json + history.dag + assets/{sha256}) \
                         + 同目录临时文件 + fsync + rename (ARCH-SEC-004)",
                    ),
                );
                preview.insert("wouldSkip".to_owned(), Value::from(!force && !changed));
            }
            Self::Close {
                save_first,
                save,
                path,
                discarded_dirty,
            } => {
                preview.insert("path".to_owned(), Value::from(path.display().to_string()));
                preview.insert("saveFirst".to_owned(), Value::from(*save_first));
                preview.insert("willSave".to_owned(), Value::from(save.is_some()));
                preview.insert(
                    "willReleaseLock".to_owned(),
                    Value::from(domain.active_path().is_some() && !domain.is_read_only()),
                );
                // dryRun 必须报告工程脏状态与将丢失的编辑（默认不能静默）。
                preview.insert("isDirty".to_owned(), Value::from(domain.is_dirty()));
                preview.insert(
                    "willDiscardUnsavedEdits".to_owned(),
                    Value::from(*discarded_dirty),
                );
                if *discarded_dirty {
                    preview.insert(
                        "warning".to_owned(),
                        Value::from(
                            "saveFirst:false 将丢弃未保存编辑（工程文档与/或未合并提案）；\
                             如需保留请先以 saveFirst:true 关闭，或先调用 yeban_save_project。",
                        ),
                    );
                }
            }
            // 诊断导出没有工程差异可预览；顶部的 `plan` 键已足够。
            Self::Diagnostics { .. } => {}
            Self::Query { data } => {
                preview.insert("readOnly".to_owned(), Value::from(true));
                preview.insert(
                    "result".to_owned(),
                    serde_json::json!({
                        "project": data.get("project").cloned().unwrap_or(Value::Null),
                        "page": data.get("page").cloned().unwrap_or(Value::Null),
                        "entityCount": data
                            .get("entities")
                            .and_then(Value::as_array)
                            .map_or(0, Vec::len),
                    }),
                );
            }
            Self::Propose {
                draft,
                include_ops,
                warnings,
                auto_merge,
                param_echoes,
                sampler_warnings,
                clip_receipt,
                sound_sources,
                resolved_ids,
                ..
            } => {
                preview.insert("kind".to_owned(), Value::from(draft.kind));
                preview.insert("title".to_owned(), Value::from(draft.title.clone()));
                preview.insert(
                    "branchPrefix".to_owned(),
                    Value::from(PROPOSAL_BRANCH_PREFIX),
                );
                preview.insert(
                    "baseCommit".to_owned(),
                    Value::from(draft.base_commit.to_canonical_string()),
                );
                preview.insert("opCount".to_owned(), Value::from(draft.ops.len()));
                // ⭐ 第五份报告 A-3：预览与真正创建读**同一份**命中回显
                // （恒带、空批为空数组，与 `apply_propose` 的 `resolvedParams` 同口径）。
                preview.insert(
                    "resolvedParams".to_owned(),
                    Value::Array(param_echoes.clone()),
                );
                // T-FIX-741：派生读数（`clip` / `placement`）随预览一起给。
                if let Some(receipt) = clip_receipt
                    && let Some(receipt) = receipt.as_object()
                {
                    for (key, value) in receipt {
                        preview.insert(key.clone(), value.clone());
                    }
                }
                // 完整 op 载荷是**可选**的（`arguments.includeOps`，缺省 false）：
                // `[BASELINE-006]` 要求 16 小节段落生成的往返 JSON ≤ 4 KB 且
                // "结构化字段传输"，而逐条 op 载荷正是把这条判据顶破的那一块。
                if *include_ops {
                    preview.insert("ops".to_owned(), draft_ops_value(draft));
                }
                // "将要做什么"的**派生**清单（从同一份 `ops` 数出来, 因此不可能漂移）。
                preview.insert(
                    "willCreate".to_owned(),
                    section_build::summarize_ops(&draft.ops),
                );
                // ⭐ #175：`dryRun` 也必须说清"这是一份提案, 还要 merge"。
                preview.insert("pendingMerge".to_owned(), Value::from(true));
                preview.insert("mergeTool".to_owned(), Value::from("yeban_merge_proposal"));
                // ⭐ T-FIX-563：名字/序号解析的回显（恒带；没有走名字/序号时为空对象）。
                preview.insert("resolvedIds".to_owned(), resolved_ids.clone());
                // ⭐ T-FIX-563：预览的 `nextStep`（没有提案，`proposalId` 尚不存在；
                // `wouldAutoMerge` 时直接给渲染建议，见 `next_step_for_preview`）。
                preview.insert("nextStep".to_owned(), next_step_for_preview(*auto_merge));
                // ⭐ #178：预览与真正创建提案用的是**同一份** `warnings`（规划期算好的）。
                preview.insert("warnings".to_owned(), Value::Array(warnings.clone()));
                // ⭐ T-FIX-48 后续 ①：绑定当刻缺样本预检，预览与响应同一份。
                preview.insert(
                    "samplerWarnings".to_owned(),
                    Value::Array(
                        sampler_warnings
                            .iter()
                            .map(|item| {
                                serde_json::json!({
                                    "trackId": item.track_id,
                                    "binding": item.binding,
                                    "sample": item.sample,
                                    "reason": item.reason,
                                    "detail": item.detail,
                                })
                            })
                            .collect(),
                    ),
                );
                // ⭐ T-FIX-654：每条生成轨的音源说明，预览与响应同一份。
                if let Some(sources) = sound_sources {
                    preview.insert("soundSources".to_owned(), sources.clone());
                }
                // ⭐ [ADR-0029] D5：`dryRun` 的承诺（一位都不改）优先级更高 ⇒
                // **不落盘、不合并**，但如实标出"真跑这一步会顺带合并"。
                // 缺省路径（无 `autoMerge`）预览逐字节不变（键**只在 `true` 时出现**）。
                if *auto_merge {
                    preview.insert("wouldAutoMerge".to_owned(), Value::from(true));
                }
            }
            Self::Merge {
                proposal_id,
                commit_message,
                snapshot,
            } => {
                preview.insert(
                    "proposalId".to_owned(),
                    Value::from(proposal_id.to_canonical_string()),
                );
                preview.insert(
                    "commitMessage".to_owned(),
                    Value::from(commit_message.clone()),
                );
                preview.insert("proposal".to_owned(), snapshot.summary());
                preview.insert("batchOpCount".to_owned(), Value::from(snapshot.ops.len()));
                // ⭐ T-FIX-563：合并预览的 `nextStep`（合并后改动落 main ⇒ 渲染建议）。
                preview.insert("nextStep".to_owned(), next_step_for_merge_preview());
            }
            Self::Reject {
                proposal_id,
                reason,
                snapshot,
            } => {
                preview.insert(
                    "proposalId".to_owned(),
                    Value::from(proposal_id.to_canonical_string()),
                );
                preview.insert("reason".to_owned(), Value::from(reason.clone()));
                preview.insert("proposal".to_owned(), snapshot.summary());
            }
            Self::SavePreset {
                preset,
                path,
                overwritten,
                track_id,
            } => {
                preview.insert("id".to_owned(), Value::from(preset.id.clone()));
                preview.insert("name".to_owned(), Value::from(preset.name.clone()));
                preview.insert(
                    "instrument".to_owned(),
                    Value::from(preset.instrument.clone()),
                );
                preview.insert("path".to_owned(), Value::from(path.display().to_string()));
                preview.insert("overwritten".to_owned(), Value::from(*overwritten));
                preview.insert(
                    "trackId".to_owned(),
                    Value::from(track_id.to_canonical_string()),
                );
                preview.insert(
                    "note".to_owned(),
                    Value::from(
                        "写用户预制库；不改工程。要进工程包须保存工程（导出缺省带出用户预制）。",
                    ),
                );
            }
            Self::LoadSfz { load } => {
                // 装载在 `plan`（只读）里就完成了: 因此预览里的区域数与 SHA-256
                // 都是**实测值**。登记（拿 instrumentId）只发生在 `apply`。
                if let Value::Object(details) = load.preview() {
                    for (key, value) in details {
                        preview.insert(key, value);
                    }
                }
            }
            Self::RenderSfzWav { artifact } => {
                // 渲染与编码在 `plan`（只读）里就完成了: 帧数 / 字节数 / SHA-256
                // 都是实测值。落盘只发生在 `apply`。
                if let Value::Object(details) = artifact.preview() {
                    for (key, value) in details {
                        preview.insert(key, value);
                    }
                }
            }
            Self::ExportStems { batch } => {
                // ⭐ `ADR-0030`：`N + 1` 次渲染与编码都在 `plan`（只读）里完成 ——
                // 预览里的每条 stem 的字节数 / SHA-256 / 帧数都是**实测值**，
                // 而一个字节都不写盘。落盘（逐条原子写）只发生在 `apply`。
                if let Value::Object(details) = batch.preview() {
                    for (key, value) in details {
                        preview.insert(key, value);
                    }
                }
            }
            Self::RecordWav { artifact } => {
                // 录制与编码同样在 `plan`（只读）里完成: 帧数 / 丢弃 / 字节数 / SHA-256
                // 都是实测值。落盘只发生在 `apply`。
                if let Value::Object(details) = artifact.preview() {
                    for (key, value) in details {
                        preview.insert(key, value);
                    }
                }
            }
            Self::ExportLogic { artifact } => {
                // bundle 的全部字节在 `plan`（只读）里生成；预览里的 fileCount /
                // bytesTotal / losses 都是实测值，一个文件都不写。
                if let Value::Object(details) = artifact.preview() {
                    for (key, value) in details {
                        preview.insert(key, value);
                    }
                }
            }
            Self::ExportAls { artifact } => {
                // `.als` 字节与损失表同样在 `plan` 里生成；`dryRun` 一个字节都不写。
                if let Value::Object(details) = artifact.preview() {
                    for (key, value) in details {
                        preview.insert(key, value);
                    }
                }
            }
            Self::RenderMaster { artifact } => {
                // 渲染在 `plan`（只读）里就完成了: 因此预览里的字节数、SHA-256、帧数
                // 都是**实测值**而不是估算。落盘只发生在 `apply`。
                if let Value::Object(details) = artifact.preview() {
                    for (key, value) in details {
                        preview.insert(key, value);
                    }
                }
            }
            Self::RenderMasterStart {
                request,
                contributions,
            } => {
                // dryRun **不启动线程、不渲染**：只回显已校验请求与成本预告。
                preview.insert("request".to_owned(), request.to_value());
                preview.insert("wouldStartRenderTask".to_owned(), Value::from(true));
                preview.insert(
                    "contributions".to_owned(),
                    contributions.to_value(0, 0, None),
                );
                preview.insert(
                    "note".to_owned(),
                    Value::from(
                        "dryRun validates and previews only; it does not start a background render \
                         task and does not write a file.",
                    ),
                );
            }
            Self::RenderMasterStatus { render_id } => {
                let record = domain.render_tasks.get(render_id).unwrap_or_else(|| {
                    // `plan_status` 已确认存在；这里只是同一把锁的另一读点。
                    unreachable!("render task disappeared between plan and describe")
                });
                preview.insert(
                    "renderTask".to_owned(),
                    render_task::lock(&record).snapshot(),
                );
            }
            Self::Undo {
                steps,
                undoable,
                op_kinds,
                branch,
            } => {
                preview.insert("branch".to_owned(), Value::from(branch.clone()));
                preview.insert("requestedSteps".to_owned(), Value::from(*steps));
                preview.insert("undoableSteps".to_owned(), Value::from(*undoable));
                preview.insert(
                    "willUndoSteps".to_owned(),
                    Value::from((*steps).min(*undoable)),
                );
                preview.insert(
                    "opKinds".to_owned(),
                    Value::Array(op_kinds.iter().map(|kind| Value::from(*kind)).collect()),
                );
                preview.insert(
                    "undoneBefore".to_owned(),
                    Value::from(domain.undo_state().undone()),
                );
                preview.insert(
                    "undoneAfter".to_owned(),
                    Value::from(domain.undo_state().undone() + (*steps).min(*undoable)),
                );
            }
            Self::Redo {
                steps,
                redoable,
                op_kinds,
                branch,
            } => {
                preview.insert("branch".to_owned(), Value::from(branch.clone()));
                preview.insert("requestedSteps".to_owned(), Value::from(*steps));
                preview.insert("redoableSteps".to_owned(), Value::from(*redoable));
                preview.insert(
                    "willRedoSteps".to_owned(),
                    Value::from((*steps).min(*redoable)),
                );
                preview.insert(
                    "opKinds".to_owned(),
                    Value::Array(op_kinds.iter().map(|kind| Value::from(*kind)).collect()),
                );
                preview.insert(
                    "undoneBefore".to_owned(),
                    Value::from(domain.undo_state().undone()),
                );
                preview.insert(
                    "undoneAfter".to_owned(),
                    Value::from(
                        domain
                            .undo_state()
                            .undone()
                            .saturating_sub((*steps).min(*redoable)),
                    ),
                );
            }
            // 自动化编辑：预览与真做**共用** `AutomationEdit::data()`，
            // 因此"预览说的"与"真做的"逐字段相同（判据在 `tests/extension_tools.rs`）。
            Self::EditAutomation { edit } => {
                let data = edit.data()?;
                if let Value::Object(fields) = data {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                preview.insert("wouldApply".to_owned(), Value::from(edit.write.is_some()));
            }
            // 引擎/会话读数：预览 = 真做（只读工具没有任何差异可预览）。
            // 与上面两个计划**同一个做法**：把 `data` 的键合并进预览，因此
            // "预览与真做逐字段一致"这条判据能用同一段代码对三个工具成立。
            Self::EngineState { data } => {
                if let Value::Object(fields) = data.clone() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                preview.insert("readOnly".to_owned(), Value::from(true));
                preview.insert("result".to_owned(), data.clone());
            }
            // 场景启动：预览 = 同一份场景读数（`queued:false`）；它**不是只读**，
            // 但也不改工程文档 —— `wouldChangeState` 由 `ToolSpec::side_effect` 给出。
            Self::LaunchScene { data, .. } => {
                if let Value::Object(fields) = data.clone() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                preview.insert("wouldQueue".to_owned(), Value::from(true));
                preview.insert("engineAction".to_owned(), Value::from(true));
            }
            // 未合并提案清单：预览 = 真做（只读工具没有任何差异可预览）。
            // 与 `EngineState` 同一做法：把 `data` 的键合并进预览。
            Self::ListProposals { data }
            | Self::ListInstruments { data }
            | Self::AuditionProposal { data } => {
                if let Value::Object(fields) = data.clone() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                preview.insert("readOnly".to_owned(), Value::from(true));
                preview.insert("result".to_owned(), data.clone());
            }
            // 音频导入：与自动化编辑同一个做法（共用 `AudioImport::data()`）。
            Self::ImportAudio { import } => {
                let data = import.data()?;
                if let Value::Object(fields) = data {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                preview.insert("wouldApply".to_owned(), Value::from(!import.ops.is_empty()));
            }
            // SMF 导出：**只读**且不做差异模拟 —— 与引擎读数同一个做法
            // （共用 `MidiExportArtifact::data()`，于是预览与真做逐字段一致）。
            Self::MidiInputProbe { report } => {
                // 读数（端口 / 条数 / 分位数 / 前几条）在 `plan` 里就是实测值 ⇒
                // 预览与真调用**逐字段相同**（`apply` 原样回传同一份载荷）。
                if let Value::Object(fields) = report.data() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
            }
            Self::ExportMidi { export, .. } => {
                // T-FIX-1131：data() 已按有无落盘目标派生 readOnly/inline/landed/path，
                // 预览与真调用读同一份 data()，逐字段相同（dryRun 不落盘只预览目标）。
                let data = export.data();
                if let Value::Object(fields) = data.clone() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                preview.insert("result".to_owned(), data);
            }
            // MusicXML 导出：与 SMF 导出同一个做法（共用 `MusicXmlExportArtifact::data()`，
            // 预览与真做逐字段一致；dryRun 不落盘只预览目标）。
            Self::ExportMusicxml { export, .. } => {
                let data = export.data();
                if let Value::Object(fields) = data.clone() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                preview.insert("result".to_owned(), data);
            }
            Self::ImportMidi(import) => {
                let data = import_midi::describe(import);
                if let Value::Object(fields) = data {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                preview.insert("wouldApply".to_owned(), Value::from(true));
            }
            // MusicXML 导入：与 SMF 导入同一个做法（共用 `MusicXmlImport::describe()`）。
            Self::ImportMusicxml(import) => {
                let data = import_musicxml::describe(import);
                if let Value::Object(fields) = data {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                preview.insert("wouldApply".to_owned(), Value::from(true));
            }
            // OTCP 提交：`dryRun` 预览就是 plan 的 data（`wouldSubmit` 在内）；
            // 真提交不走预览。⛔ 不标 `readOnly` —— 提交是外部副作用。
            Self::OtcpSubmit { data } | Self::OtcpJob { data } | Self::OtcpNotes { data } => {
                if let Value::Object(fields) = data.clone() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                // 任务状态 / 音符表是只读查询，预览 = 真做（与 `SvsJob` 同一做法）；
                // 提交预览不标 `readOnly`（提交是外部副作用，见上）。
                if !matches!(self, Self::OtcpSubmit { .. }) {
                    preview.insert("readOnly".to_owned(), Value::from(true));
                    preview.insert("result".to_owned(), data.clone());
                }
            }
            // OTCP 交付：与 `Propose` 同一款预览（提案内容 + 待合并说明），
            // 另带任务 id 与资产字节数（交付的载荷是"换哪份音频"）。
            Self::OtcpDeliver {
                draft,
                include_ops,
                warnings,
                auto_merge,
                asset_bytes,
                job_id,
                ..
            } => {
                preview.insert("jobId".to_owned(), Value::from(job_id.clone()));
                preview.insert("kind".to_owned(), Value::from(draft.kind));
                preview.insert("title".to_owned(), Value::from(draft.title.clone()));
                preview.insert(
                    "branchPrefix".to_owned(),
                    Value::from(PROPOSAL_BRANCH_PREFIX),
                );
                preview.insert(
                    "baseCommit".to_owned(),
                    Value::from(draft.base_commit.to_canonical_string()),
                );
                preview.insert("opCount".to_owned(), Value::from(draft.ops.len()));
                preview.insert("assetByteLen".to_owned(), Value::from(asset_bytes.len()));
                if *include_ops {
                    preview.insert("ops".to_owned(), draft_ops_value(draft));
                }
                preview.insert(
                    "willCreate".to_owned(),
                    section_build::summarize_ops(&draft.ops),
                );
                preview.insert("pendingMerge".to_owned(), Value::from(true));
                preview.insert("mergeTool".to_owned(), Value::from("yeban_merge_proposal"));
                preview.insert("warnings".to_owned(), Value::Array(warnings.clone()));
                if *auto_merge {
                    preview.insert("wouldAutoMerge".to_owned(), Value::from(true));
                }
            }
            // SVS 提交：`dryRun` 预览就是 plan 的 data（`wouldSubmit` 在内）；
            // 真提交不走预览。⛔ 不标 `readOnly` —— 提交是外部副作用。
            Self::SvsSubmit { data } => {
                if let Value::Object(fields) = data.clone() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
            }
            // SVS 状态 / 回执：只读查询，预览 = 真做。
            Self::SvsJob { data } => {
                if let Value::Object(fields) = data.clone() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                preview.insert("readOnly".to_owned(), Value::from(true));
                preview.insert("result".to_owned(), data.clone());
            }
            // 整曲总览：只读读数，预览 = 真做（与 `SvsJob` 同一做法）。
            Self::SongOverview { data } => {
                if let Value::Object(fields) = data.clone() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                preview.insert("readOnly".to_owned(), Value::from(true));
                preview.insert("result".to_owned(), data.clone());
            }
            // 快照 Diff：只读读数，预览 = 真做（与总览同一做法）。
            Self::CompareSongSnapshots { data } => {
                if let Value::Object(fields) = data.clone() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                preview.insert("readOnly".to_owned(), Value::from(true));
                preview.insert("result".to_owned(), data.clone());
            }
            // 自动相位对齐：`dryRun` 预览就是 plan 的 data（`wouldMeasure` 在内）；
            // 有 draft 时另附提案预览（与 `Propose` 臂同一组键）。
            Self::PhaseAlignAuto {
                data,
                draft,
                include_ops,
                warnings,
                auto_merge,
                ..
            } => {
                if let Value::Object(fields) = data.clone() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                if let Some(draft) = draft {
                    preview.insert("kind".to_owned(), Value::from(draft.kind));
                    preview.insert("title".to_owned(), Value::from(draft.title.clone()));
                    preview.insert(
                        "baseCommit".to_owned(),
                        Value::from(draft.base_commit.to_canonical_string()),
                    );
                    preview.insert("opCount".to_owned(), Value::from(draft.ops.len()));
                    if *include_ops {
                        preview.insert("ops".to_owned(), draft_ops_value(draft));
                    }
                    preview.insert(
                        "willCreate".to_owned(),
                        section_build::summarize_ops(&draft.ops),
                    );
                    preview.insert("pendingMerge".to_owned(), Value::from(true));
                    preview.insert("mergeTool".to_owned(), Value::from("yeban_merge_proposal"));
                    preview.insert("warnings".to_owned(), Value::Array(warnings.clone()));
                    if *auto_merge {
                        preview.insert("wouldAutoMerge".to_owned(), Value::from(true));
                    }
                }
            }
            // SVS 取音频：报告键 +（落轨时）导入计划的 `data()`，与音频导入同款。
            Self::SvsAudio { import, report } => {
                if let Value::Object(fields) = report.clone() {
                    for (key, value) in fields {
                        preview.insert(key, value);
                    }
                }
                if let Some(import) = import {
                    let data = import.data()?;
                    if let Value::Object(fields) = data {
                        for (key, value) in fields {
                            preview.insert(key, value);
                        }
                    }
                    preview.insert("wouldApply".to_owned(), Value::from(!import.ops.is_empty()));
                }
            }
            Self::AraBind {
                plugin_path,
                wav_path,
                ..
            } => {
                preview.insert("pluginPath".to_owned(), Value::from(plugin_path.clone()));
                preview.insert(
                    "wavPath".to_owned(),
                    Value::from(wav_path.display().to_string()),
                );
            }
            Self::AraRender {
                session_id,
                out_path,
                ..
            } => {
                preview.insert("sessionId".to_owned(), Value::from(session_id.clone()));
                preview.insert(
                    "outPath".to_owned(),
                    Value::from(out_path.display().to_string()),
                );
            }
            Self::AraUnbind { session_id } => {
                preview.insert("sessionId".to_owned(), Value::from(session_id.clone()));
            }
            // 宿主动作没有工具信封可预览；顶部的 `plan` 键 + 下面的工程摘要已足够。
            // （`plan` 永不产出这个变体，因此这条分支在实践中不可达。）
            Self::Host(_) => {}
        }

        // 差异预览的公共部分：工程内容摘要 + 提交数（**预测**，不是实测）。
        let before = domain.project_digest();
        let after = self.project_after(domain)?;
        let after_digest = match &after {
            Some(project) => Some(store::digest_of(
                store::serialize_project(project)?.as_bytes(),
            )),
            None => before.clone(),
        };
        preview.insert(
            "projectDigestBefore".to_owned(),
            before.clone().map_or(Value::Null, Value::from),
        );
        preview.insert(
            "projectDigestAfter".to_owned(),
            after_digest.clone().map_or(Value::Null, Value::from),
        );
        preview.insert(
            "projectChanges".to_owned(),
            Value::from(after_digest != before || after.is_some()),
        );
        preview.insert(
            "commitCountBefore".to_owned(),
            Value::from(domain.commit_count()),
        );
        preview.insert(
            "commitCountAfter".to_owned(),
            Value::from(self.planned_commit_count(domain)),
        );
        // 计划自己的口径优先：只读调用（不给 `point` / 幂等命中）在各自的臂里已经写了
        // `wouldApply: false` —— 无条件覆盖成 `true` 会让预览对**只读调用**撒谎。
        preview
            .entry("wouldApply".to_owned())
            .or_insert(Value::from(true));
        Ok(Value::Object(preview))
    }
}

/// `NO_ACTIVE_PROJECT` 的简写。
fn no_active_project() -> Fault {
    Fault::domain(ErrorCode::NoActiveProject, "当前没有活跃工程")
}

/// [`UndoRefusal`] → 契约错误码的**唯一**映射 [ADR-0001 **D25**：联集 20 值，不发明新码]。
///
/// | 拒绝 | 契约码 | 为什么是它 |
/// | :--- | :--- | :--- |
/// | `NoHistory` | `INDEX_OUT_OF_BOUNDS` | D25 的联集里没有 `NO_HISTORY`；"请求的步数超出可回退深度"就是索引/计数越界 |
/// | `NoRedo` | `INDEX_OUT_OF_BOUNDS` | 同上（重做游标已在头上） |
/// | `NoBranch` / `NotAtCommitBoundary` / `Model` | `CONFLICT` | 会话状态与操作日志不一致 ⇒ 状态冲突 |
/// | `Serialization` | `IO_ERROR` | 容器写出失败是 I/O 面的失败 |
fn undo_refusal_to_fault(refusal: UndoRefusal) -> Fault {
    match refusal {
        UndoRefusal::NoHistory { undoable } => Fault::domain_with_data(
            ErrorCode::IndexOutOfBounds,
            "没有可撤销的历史",
            serde_json::json!({ "undoable": undoable, "reason": "no-history" }),
        ),
        UndoRefusal::NoRedo => Fault::domain_with_data(
            ErrorCode::IndexOutOfBounds,
            "没有可重做的步骤",
            serde_json::json!({ "redoable": 0, "reason": "no-redo" }),
        ),
        UndoRefusal::NoBranch { branch } => Fault::domain_with_data(
            ErrorCode::Conflict,
            format!("提交图谱里没有分支 `{branch}`"),
            serde_json::json!({ "branch": branch }),
        ),
        UndoRefusal::NotAtCommitBoundary { undone } => Fault::domain_with_data(
            ErrorCode::Conflict,
            format!("撤销位置 {undone} 不落在提交边界上"),
            serde_json::json!({ "undone": undone }),
        ),
        UndoRefusal::Model { detail } => Fault::domain_with_data(
            ErrorCode::Conflict,
            format!("模型层拒绝: {detail}"),
            serde_json::json!({ "model": detail }),
        ),
        // T-FIX-2002224：多步批在第 N 步失败 ⇒ 已整批回滚；给调用方人话 + 机器字段。
        UndoRefusal::RolledBack {
            action,
            applied,
            failed_at,
            detail,
        } => Fault::domain_with_data(
            ErrorCode::Conflict,
            format!("{action}第 {failed_at} 步失败，已回滚整批（工程与游标回到批前）"),
            serde_json::json!({
                "reason": "rolledBack",
                "action": action,
                "applied": applied,
                "failedAt": failed_at,
                "detail": detail,
            }),
        ),
        // T-FIX-865：会话级不一致必须有自己的 reason + hint，不能伪装成裸模型 CONFLICT。
        UndoRefusal::StateMismatch { op, hint } => Fault::domain_with_data(
            ErrorCode::Conflict,
            format!("重做栈与当前工程不一致（`{op}`)"),
            serde_json::json!({
                "reason": "cursorProjectMismatch",
                "op": op,
                "hint": hint,
            }),
        ),
        UndoRefusal::Serialization { detail } => {
            Fault::domain(ErrorCode::IoError, format!("工程容器写出失败: {detail}"))
        }
        // T-FIX-2003171：超大批次是参数范围问题，必须把 ops/max 与下一步回给调用方。
        //
        // ⚠ 这里**不**新造 `data.reason` 词：`reason` 是已冻结的机器词表
        // （`tests/fault_vocabulary.rs` 的 `GOLDEN_REASONS`），而本层已用
        // `INVALID_PARAMETER_RANGE` 表达了机器可读语义；结构化数据只补 `ops`/`max` 与
        // 人话 `hint`，既不污染词表，也不让调用方只能读一句自然语言。
        UndoRefusal::BatchTooLarge { ops, max } => Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("一次提交 {ops} 条子操作，超过上限 {max}"),
            serde_json::json!({
                "ops": ops,
                "max": max,
                "hint": "请分批提交（每批仍是一步撤销）或缩小选区",
            }),
        ),
    }
}

/// 工程的**摘要**（预览与打开响应共用；不含音符，避免把上下文撑爆）。
fn project_summary(project: &YebanProjectV1) -> Value {
    serde_json::json!({
        "id": project.id.to_canonical_string(),
        "title": project.title,
        "schemaVersion": project.schema_version,
        "minReaderVersion": project.min_reader_version,
        "bpm": project.bpm,
        "timeSignature": project.time_signature,
        "sampleRate": project.sample_rate().hz(),
        // `trackCount` 保持既有口径（含 Master，不破坏既有字段）；
        // T-FIX-1425 另给不含 Master 的计数，供调用方区分"工程轨"与"总线"。
        "trackCount": project.tracks.len(),
        "nonMasterTrackCount": project
            .tracks
            .values()
            .filter(|track| track.kind != yeban_model::TrackKind::Master)
            .count(),
        "masterBusTrackId": project.master_bus_track_id.to_canonical_string(),
        "sectionCount": project.sections.len(),
        "sceneCount": project.scenes.len(),
        "clipCount": project.clip_pool.len(),
        "noteCount": project
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .map(std::collections::BTreeMap::len)
            .sum::<usize>(),
        "routingNodeCount": project.routing_graph.nodes.len(),
        "routingEdgeCount": project.routing_graph.edges.len(),
    })
}

// ---------------------------------------------------------------------------
// 实参读取
// ---------------------------------------------------------------------------

/// 读字符串实参。
fn arg_str<'a>(call: &'a ToolCall, name: &str) -> Option<&'a str> {
    call.arguments.get(name).and_then(Value::as_str)
}

/// 读**可选**字符串实参：键在场但类型不是字符串时**响亮拒绝**，不静默当作缺省。
///
/// 新增的 `path` / `sample` 都走这条口子：调用方给了键就必须知道它被读了没有。
fn arg_optional_string<'a>(call: &'a ToolCall, name: &str) -> Result<Option<&'a str>, Fault> {
    match call.arguments.get(name) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.as_str())),
        Some(other) => Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("`{name}` 必须是字符串"),
            serde_json::json!({
                "reason": "parameterMustBeString",
                "parameter": name,
                "received": other.clone(),
            }),
        )),
    }
}

/// 读布尔实参（缺省值由调用方给）。
fn arg_bool(call: &ToolCall, name: &str, default: bool) -> bool {
    call.arguments
        .get(name)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

/// 读非负整数实参（缺省 `None`）。
fn arg_u64(call: &ToolCall, name: &str) -> Result<Option<u64>, Fault> {
    match call.arguments.get(name) {
        None => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(|| {
            Fault::domain(
                ErrorCode::InvalidParameterRange,
                format!("`{name}` 必须是非负整数, 实际收到 {value}"),
            )
        }),
    }
}

/// 读整数实参并给出**真实区间**（下界不为 0 的参数用这条）。
///
/// `bars` 这类“下界 1”的参数若沿用 [`arg_u64`] 的“非负整数”文案，会把 0 说成合法，
/// 与实测拒绝 0 相矛盾（T-FIX-1107）。`expected` 必须是代码里的**真实区间**字符串，
/// 同时进文案与 `data.expected`；上界是否在这里判由调用方决定——`bars` 超上限仍由
/// 领域层给 `OUT_OF_RANGE`（口径不变）。
fn arg_u64_in(
    arguments: &Map<String, Value>,
    name: &str,
    min: u64,
    expected: &str,
) -> Result<Option<u64>, Fault> {
    let Some(value) = arguments.get(name) else {
        return Ok(None);
    };
    match value.as_u64() {
        Some(number) if number >= min => Ok(Some(number)),
        Some(number) => Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("`{name}` 必须是 {expected} 的整数, 实际收到 {number}"),
            serde_json::json!({ "parameter": name, "expected": expected, "received": number }),
        )),
        None => Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("`{name}` 必须是 {expected} 的整数, 实际收到 {value}"),
            serde_json::json!({ "parameter": name, "expected": expected, "received": value }),
        )),
    }
}

/// 读非负整数数组实参（缺省 `None`）。
///
/// ⭐ `ADR-0046` D2：这里只判**类型面**（是数组、逐项是非负整数）。语义面
/// （逐项 `>= 1`、总和 == 该拍号的拍数）随拍号移动 ⇒ 只由领域层在拿到 `meter` 之后判。
fn arg_u64_list(call: &ToolCall, name: &str) -> Result<Option<Vec<u64>>, Fault> {
    match call.arguments.get(name) {
        None => Ok(None),
        Some(Value::Array(items)) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                let value = item.as_u64().ok_or_else(|| {
                    Fault::domain(
                        ErrorCode::InvalidParameterRange,
                        format!("`{name}` 的每一项都必须是非负整数, 实际收到 {item}"),
                    )
                })?;
                values.push(value);
            }
            Ok(Some(values))
        }
        Some(value) => Err(Fault::domain(
            ErrorCode::InvalidParameterRange,
            format!("`{name}` 必须是整数数组, 实际收到 {value}"),
        )),
    }
}

/// 读 `EntityId` 数组实参（缺省 `None`；逐项必须是 26 字符 ULID 字符串）。
///
/// 这里只判**类型面**（是数组、逐项能解析成 `EntityId`）；语义面（存在性、
/// 长度、是否可用材料）交给领域层 —— 与 `arg_u64_list` 同一条分工纪律。
fn arg_id_list(call: &ToolCall, name: &str) -> Result<Option<Vec<EntityId>>, Fault> {
    use std::str::FromStr as _;
    match call.arguments.get(name) {
        None => Ok(None),
        Some(Value::Array(items)) => {
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                let text = item.as_str().ok_or_else(|| {
                    Fault::domain(
                        ErrorCode::InvalidParameterRange,
                        format!("`{name}` 的每一项都必须是 26 字符 ULID 字符串, 实际收到 {item}"),
                    )
                })?;
                ids.push(EntityId::from_str(text).map_err(|error| {
                    Fault::domain(
                        ErrorCode::InvalidParameterRange,
                        format!("`{name}` 的第 {} 项不是合法 ULID: {error}", ids.len()),
                    )
                })?);
            }
            Ok(Some(ids))
        }
        Some(value) => Err(Fault::domain(
            ErrorCode::InvalidParameterRange,
            format!("`{name}` 必须是 ULID 字符串数组, 实际收到 {value}"),
        )),
    }
}

/// 读 `EntityId` 实参。
fn arg_id(call: &ToolCall, name: &str) -> Result<EntityId, Fault> {
    let text = arg_str(call, name).ok_or_else(|| {
        Fault::domain(
            ErrorCode::InvalidParameterRange,
            format!("`{name}` 必须是 26 字符 ULID 字符串"),
        )
    })?;
    parse_id(text, name)
}

/// ULID **文本 → 身份**的唯一解析口径（工具面的实参与宿主面带来的字符串共用它）。
///
/// 为什么单独出来：界面上那颗按钮拿的是 `ProposalRow::id`（canonical 字符串），
/// 如果宿主路径自己再写一遍 `EntityId::from_str` 与那句错误文案，两条路就会在
/// "什么算一个非法身份"上漂移 —— 而这类漂移只在生产环境看得见。
fn parse_id(text: &str, name: &str) -> Result<EntityId, Fault> {
    use std::str::FromStr as _;
    EntityId::from_str(text).map_err(|error| {
        Fault::domain(
            ErrorCode::InvalidParameterRange,
            format!("`{name}` 不是合法 ULID: {error}"),
        )
    })
}

/// ⭐ `#177` 坑④：**需要 `clipId` 的形态**缺它时**响亮拒绝**（不是含糊的 ULID 解析失败）。
///
/// `yeban_edit_notes` 的顶层 `clipId` 现在是**条件必需**：`required: false` 之后，
/// 只要批里有一条读它的形态（[`notes::NoteOp::reads_envelope_clip`]）或 `placement`
/// 在场 / `create:true`，缺参就必须报出"**为什么**缺"—— `reason: "clipIdRequired"`
/// 逐条点名 `requiredByKinds`，调用方一眼能看懂要补哪一个 kind 的寻址。
///
/// 不需要它的形态**走不到这里**（调用方用**同一个**谓词短路），因此
/// "不可能出现在这里的形态"不会借这条错误变成"看起来需要 `clipId`"。
fn require_envelope_clip(
    call: &ToolCall,
    ops: &[notes::NoteOp],
    placement: bool,
    creating: bool,
) -> Result<EntityId, Fault> {
    if call.arguments.get("clipId").is_none() {
        let mut required_by = notes::NoteOp::envelope_clip_kinds(ops);
        if placement {
            required_by.push(notes::PLACEMENT_FIELD);
        }
        if creating {
            required_by.push(notes::CREATE_PARAM);
        }
        let kinds = if required_by.is_empty() {
            "(未知)".to_owned()
        } else {
            required_by.join(" / ")
        };
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!(
                "`clipId` / `clipName` 是必需的: 这次调用含 {kinds} —— 这些形态/条目**没有自带** \
                 `clipId`, 读顶层 `clipId`（或按名解析的 `clipName`，⭐ T-FIX-563）。\
                 ⭐ `delete` 可在条目里自带 `clipId` 避开本要求（第五份报告 B-4：顶层或条目自带二选一）; \
                 `placement` / `create:true` 仍只读顶层。\
                 不读它的形态 (`addTrack` / 设备 / 路由 / 段落 / 场景 / 资产 / 音轨属性 / 文档级) \
                 可以省略它 (省略 = 占位身份, 给了也接受但忽略)。"
            ),
            serde_json::json!({
                "reason": "clipIdRequired",
                "requiredByKinds": required_by,
                "hint": "给顶层 `clipId` (26 字符 ULID) 或 `clipName`（按名解析）, 或给 `delete` 条目自带 `clipId`, 或改用不读它的形态 (例如 `addTrack`)",
            }),
        ));
    }
    arg_id(call, "clipId")
}

/// 取活跃工程，否则 `NO_ACTIVE_PROJECT`。
fn require_active(domain: &Domain) -> Result<&YebanProjectV1, Fault> {
    domain.active_project().ok_or_else(no_active_project)
}

/// 提案的 `Op::Batch`（合并与预览共用同一份构造）。
fn merge_batch(proposal: &Proposal, description: &str) -> Op {
    Op::Batch {
        ops: proposal
            .ops
            .iter()
            .map(|stamped| stamped.op.clone())
            .collect(),
        description: description.to_owned(),
    }
}

/// 合并的**差异预览**本体（克隆体上跑 `Op::apply`，⛔ 不碰真实状态）。
///
/// `Plan::Merge` 的预览与宿主"采纳"的预览共用这一段：两处各写一遍的话,
/// "预览说能合、真做说冲突"就是可造的漂移。
fn simulate_merge(domain: &Domain, snapshot: &Proposal) -> Result<Option<YebanProjectV1>, Fault> {
    let current = domain.active_project().ok_or_else(no_active_project)?;
    let mut simulated = current.clone();
    merge_batch(snapshot, "dryRun")
        .apply(&mut simulated)
        .map_err(|failure| {
            Fault::domain_with_data(
                ErrorCode::Conflict,
                format!("提案无法合并到当前工程: {failure}"),
                serde_json::json!({ "model": format!("{failure:?}") }),
            )
        })?;
    Ok(Some(simulated))
}

// ---------------------------------------------------------------------------
// plan：只读
// ---------------------------------------------------------------------------

/// Wang 2026-11-24 裁决：VST3 只接 GUI、MCP 不接。两个 MCP VST3 工具在此硬禁用：
/// 不扫描、不加载、不碰插件宿主；保留工具条目只为契约/计数稳定，调用一律响亮拒绝。
fn vst3_gui_only_fault(tool: &str) -> Fault {
    Fault::domain_with_data(
        ErrorCode::InvalidParameterRange,
        format!(
            "MCP 工具 `{tool}` 已按裁决硬禁用：VST3 只接 GUI、MCP 不接；本次调用未扫描、未加载、未改工程"
        ),
        serde_json::json!({
            "reason": "vst3GuiOnly",
            "tool": tool,
            "decision": "Wang 2026-11-24: VST3 GUI-only",
        }),
    )
}

/// 只读规划：参数校验 + 领域合法性校验（`yeban_render_master` 连渲染都在这里做完）。
/// **改不了任何状态**（拿到的是 `&Domain`），也**不碰文件系统**。
///
/// # Errors
///
/// 见各工具的领域语义。目前所有工具的实现级状况都不在 `plan` 里产生。
pub fn plan(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    // ⭐ T-FIX-1103：nextStep 模板里的占位符（`recovery::placeholder` 生成的
    // `<replace>` / `<project path>` 等）在 `mark_placeholders` 里已显式标记，
    // 这里作为**执行面唯一准入**响亮拒绝 —— 绝不把占位符当字面参数落盘 / 打开。
    // 放在 `plan` 而不是各工具里：execute / preview / dryRun 共用这一处。
    if let Some((field, placeholder)) = crate::recovery::find_placeholder_argument(&call.arguments)
    {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("参数 `{field}` 仍是占位符 `{placeholder}` —— 拒绝执行，工程和文件一位没动"),
            serde_json::json!({
                "reason": "placeholderArgument",
                "field": field,
                "placeholder": placeholder,
                "hint": "把 nextStep.arguments 中的占位符换成真实值后再调用；不要原样重放。标记了 needsReplacement:true 的 nextStep 不可直接执行。",
            }),
        ));
    }
    match call.tool.name {
        "yeban_open_project" => plan_open(domain, call),
        "yeban_save_project" => plan_save(domain, call),
        "yeban_close_project" => plan_close(domain, call),
        "yeban_query_project" => plan_query(domain, call),
        "yeban_propose_section" => plan_propose_section(domain, call),
        "yeban_edit_notes" => plan_edit_notes(domain, call),
        "yeban_set_macro" => plan_set_macro(domain, call),
        "yeban_render_master" => plan_render_master(domain, call),
        "yeban_render_master_start" => plan_render_master_start(domain, call),
        "yeban_render_master_status" => plan_render_master_status(domain, call),
        "yeban_merge_proposal" => plan_merge(domain, call),
        "yeban_reject_proposal" => plan_reject(domain, call),
        "yeban_undo" => plan_undo(domain, call),
        "yeban_redo" => plan_redo(domain, call),
        "yeban_edit_automation" => plan_edit_automation(domain, call),
        "yeban_query_engine_state" => plan_query_engine_state(domain, call),
        "yeban_launch_scene" => plan_launch_scene(domain, call),
        "yeban_list_proposals" => plan_list_proposals(domain, call),
        "yeban_audition_proposal" => plan_audition_proposal(domain, call),
        "yeban_list_instruments" => plan_list_instruments(domain, call),
        "yeban_list_presets" => plan_list_presets(call),
        "yeban_apply_preset" => plan_apply_preset(domain, call),
        "yeban_save_preset" => plan_save_preset(domain, call),
        "yeban_preset_bypass" => plan_preset_bypass(domain, call),
        "yeban_scan_plugins" => Err(vst3_gui_only_fault("yeban_scan_plugins")),
        "yeban_ara_bind" => plan_ara_bind(domain, call),
        "yeban_ara_query" => plan_ara_query(domain, call),
        "yeban_ara_render" => plan_ara_render(domain, call),
        "yeban_ara_unbind" => plan_ara_unbind(domain, call),
        "yeban_load_plugin" => Err(vst3_gui_only_fault("yeban_load_plugin")),
        "yeban_import_audio" => plan_import_audio(domain, call),
        "yeban_export_diagnostics" => plan_export_diagnostics(domain, call),
        "yeban_export_midi" => plan_export_midi(domain, call),
        "yeban_export_musicxml" => plan_export_musicxml(domain, call),
        "yeban_import_midi" => plan_import_midi(domain, call),
        "yeban_import_musicxml" => plan_import_musicxml(domain, call),
        "yeban_load_sfz" => plan_load_sfz(domain, call),
        "yeban_render_sfz_wav" => plan_render_sfz_wav(domain, call),
        "yeban_record_wav" => plan_record_wav(domain, call),
        "yeban_export_stems" => plan_export_stems(domain, call),
        "yeban_export_logic" => export_logic::plan(domain, call),
        "yeban_export_als" => export_als::plan(domain, call),
        "yeban_midi_input_probe" => plan_midi_input_probe(call),
        "synthesize_singing" => svs::plan_synthesize(domain, call),
        "svs_job" => svs::plan_svs_job(domain, call),
        "get_song_overview" => song_overview::plan_song_overview(domain, call),
        "yeban_auto_align_tracks" => phase_align_auto::plan_auto_align_tracks(domain, call),
        "yeban_correct_pitch" => otcp::plan_correct_pitch(domain, call),
        "yeban_correct_pitch_job" => otcp::plan_correct_pitch_job(domain, call),
        "yeban_correct_pitch_notes" => otcp::plan_correct_pitch_notes(domain, call),
        "yeban_move_track" => plan_move_track(domain, call),
        "yeban_generate_drum_pattern" => plan_generate_drum_pattern(domain, call),
        "compare_song_snapshots" => compare_snapshots::plan_compare_song_snapshots(call),
        "yeban_freeze_track" => plan_freeze_track(domain, call),
        "yeban_unfreeze_track" => plan_unfreeze_track(domain, call),
        // `ToolCall::from_params` 已按契约枚举把关, 因此这里不可达;
        // 用 CONFLICT 而不是 panic: 未知工具名不该让服务进程倒下。
        other => Err(Fault::domain(
            ErrorCode::Conflict,
            format!("未接线到领域实现的工具 `{other}`"),
        )),
    }
}

/// 撤销 / 重做的 `steps` 实参（缺省 1；`0` 是非法的**显式**取值）。
///
/// 为什么 `0` 不给"等价于 1"的宽容：Agent 传 0 时最可能的意思是"我不想改任何东西"，
/// 而"一次 Cmd+Z 至少撤一步"是界面侧的语义。含糊地替它决定一步，不如明确拒绝。
fn parse_steps(call: &ToolCall) -> Result<usize, Fault> {
    // 下界 1 的读者必须点名真实区间：`0` 与负数同一条文案，且 `data.expected`
    // 与 schema 的上限同源（T-FIX-1824 / T-FIX-1107 同类残留）。
    let expected = format!("1..={}", crate::undo_session::MAX_STEPS);
    let raw = arg_u64_in(&call.arguments, "steps", 1, &expected)?.unwrap_or(1);
    usize::try_from(raw).map_err(|_| {
        Fault::domain(
            ErrorCode::InvalidParameterRange,
            format!("`steps` 超出 usize 表示范围: {raw}"),
        )
    })
}

/// 从实参里解析可选的 26 字符 ULID 字符串。
pub fn parse_optional_entity_id(
    arguments: &Map<String, Value>,
    key: &str,
) -> Result<Option<EntityId>, Fault> {
    use std::str::FromStr as _;
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let id = EntityId::from_str(s).map_err(|err| {
                Fault::domain(
                    ErrorCode::InvalidParameterRange,
                    format!("parameter '{key}' is not a valid 26-character ULID: {err}"),
                )
            })?;
            Ok(Some(id))
        }
        Some(_) => Err(Fault::domain(
            ErrorCode::InvalidParameterRange,
            format!("parameter '{key}' must be a string"),
        )),
    }
}

/// 提交记录的人话摘要（用于工具结果的 `commit` 键）。
pub fn commit_summary(commit: &yeban_model::Commit) -> Value {
    serde_json::json!({
        "id": commit.id.to_canonical_string(),
        "branch": commit.branch_id,
        "message": commit.message,
        "parents": commit.parents.iter().map(|p| p.to_canonical_string()).collect::<Vec<_>>(),
        "parentCount": commit.parents.len(),
        "isMerge": commit.parents.len() > 1,
    })
}

/// `yeban_undo` [ADR-0001 **D45**]。
///
/// **只读**规划：确认有活跃工程、实参合法、并且**真的有东西可撤**
/// （否则在这里就报 `INDEX_OUT_OF_BOUNDS`，`dryRun` 因此也能如实回答"撤不动"）。
/// 真正的逆操作由 [`crate::undo_session::undo`] 里的模型入口施加。
fn plan_undo(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    require_active(domain)?;
    let steps = parse_steps(call)?;
    let head = domain
        .undo
        .head(domain.graph())
        .map_err(undo_refusal_to_fault)?;
    let undoable = domain
        .graph
        .first_parent_stats(head, domain.undo.branch())
        .map_err(undo_refusal_to_fault)?
        .ops
        .saturating_sub(domain.undo.undone());
    let op_kinds = undo_session::undo_op_kinds(domain.graph(), domain.undo_state(), steps)
        .map_err(undo_refusal_to_fault)?;
    Ok(Plan::Undo {
        steps,
        undoable,
        op_kinds,
        branch: domain.active_branch().to_owned(),
    })
}

/// `yeban_redo` [ADR-0001 **D45**]。
fn plan_redo(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    require_active(domain)?;
    let steps = parse_steps(call)?;
    let redoable = domain.undo_state().undone();
    let op_kinds = undo_session::redo_op_kinds(domain.graph(), domain.undo_state(), steps)
        .map_err(undo_refusal_to_fault)?;
    Ok(Plan::Redo {
        steps,
        redoable,
        op_kinds,
        branch: domain.active_branch().to_owned(),
    })
}

/// `yeban_open_project` 里**只对 `create: true` 有意义**的实参。
///
/// 没有 `create` 时给它们一律**响亮拒绝**（`INVALID_PARAMETER_RANGE` +
/// `data.reason = "createOnlyParameter"`），绝不静默丢弃 —— 与
/// `yeban_import_audio` 的 `placementWithoutTrack` 同一条纪律：调用方给了键，
/// 就必须知道那个键到底被读了没有。"`timeSignature` 给了但没 `create` ⇒ 工程仍是 `4/4`"
/// 正是这条纪律要拦住的那种"看起来有"。
const CREATE_ONLY_PARAMS: [&str; 4] =
    ["title", "bpm", project_create::TIME_SIGNATURE_PARAM, "seed"];

/// `yeban_open_project` 的 `sample` 可接受的内置样本名。
///
/// 名字与 `yeban-app --project-sample` 同一口径（`default` / `filled` / `empty`），
/// 另加 `demo` 作为 `default` 的显式别名 —— 调用方常把"演示夹具"就叫 demo。
/// 未知名字一律响亮拒绝并回传本表，绝不静默回退到某个默认样本。
const BUILTIN_SAMPLE_NAMES: [&str; 4] = ["default", "filled", "empty", "demo"];

/// 内置样本（**在 MCP 进程内合成**，不读仓库里的文件）。
///
/// ⚠ `yeban-mcp` 刻意不依赖 `yeban-app`（依赖方向是 app → mcp），因此这里不能
/// 复用 `yeban_app::cli::Sample`；样本内容仍来自 `yeban_model::samples`，
/// 与 app / CLI 是同一份模型级夹具。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuiltinSample {
    /// 演示夹具（6 条普通轨 + 主总线），即 CLI 的 `default`。
    Default,
    /// 模型级丰富样本。
    Filled,
    /// 模型级空工程（0 条普通轨 + 1 条主总线）。
    Empty,
}

impl BuiltinSample {
    /// 把调用方给的名字解析成样本；未知名字返回 `None`（由调用方响亮拒绝）。
    fn resolve(name: &str) -> Option<Self> {
        match name {
            "default" | "demo" => Some(Self::Default),
            "filled" => Some(Self::Filled),
            "empty" => Some(Self::Empty),
            _ => None,
        }
    }

    /// 物化文件名里用的稳定短名（`demo` 别名落成 `default`）。
    const fn canonical_name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Filled => "filled",
            Self::Empty => "empty",
        }
    }

    /// 样本工程本体。
    fn project(self) -> YebanProjectV1 {
        match self {
            Self::Default => yeban_model::samples::demo_project(),
            Self::Filled => yeban_model::samples::filled_project(),
            Self::Empty => yeban_model::samples::default_project(),
        }
    }

    /// 样本自带的会话 CAS 资产池（与工程里的 `AssetHash` 同源合成）。
    fn assets(self) -> Vec<(AssetHash, Vec<u8>)> {
        match self {
            Self::Default => yeban_model::samples::demo_project_assets(),
            Self::Filled => yeban_model::samples::filled_project_assets(),
            Self::Empty => Vec::new(),
        }
    }
}

/// `yeban_open_project` 的 `create` / `sample` 互斥检查。
fn reject_create_and_sample(create: bool, sample: Option<&str>) -> Result<(), Fault> {
    if create && sample.is_some() {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            "`create: true` 与 `sample` 相互矛盾: 一个是新建空工程, 一个是打开内置样本",
            serde_json::json!({ "reason": "createAndSample", "sample": sample }),
        ));
    }
    Ok(())
}

/// `create: true` 才有意义的实参，在没有 `create` 时必须响亮拒绝。
fn reject_create_only_arguments(call: &ToolCall, context: &str) -> Result<(), Fault> {
    let create_only: Vec<&str> = CREATE_ONLY_PARAMS
        .into_iter()
        .filter(|name| call.arguments.contains_key(*name))
        .collect();
    if !create_only.is_empty() {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!(
                "`{}` 只在 `create: true` 时有效 ({context})",
                create_only.join("`, `")
            ),
            serde_json::json!({
                "reason": "createOnlyParameter",
                "parameters": create_only,
            }),
        ));
    }
    Ok(())
}

/// 内置样本**未给 `path`** 时的物化落点。
///
/// 每个调用一个唯一文件（临时目录 + ULID），避免两次 sample-only 打开
/// 抢同一个路径；调用方从回执的 `path` 取实际位置。
fn default_sample_path(sample: BuiltinSample) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban-mcp-sample-{}-{}.yeban",
        sample.canonical_name(),
        EntityId::new().to_canonical_string()
    ))
}

/// `yeban_open_project` 的内置样本分支：把样本**物化**到一个新的可写容器再打开。
///
/// 关键纪律：
/// - 目标已存在 ⇒ `CONFLICT`（绝不覆盖用户文件）；样本永远写到**新路径**；
/// - `readOnly: true` 与"可写副本"矛盾 ⇒ `INVALID_PARAMETER_RANGE`；
/// - 物化字节在 `plan` 阶段算好（`created`），`apply` 只做原子落盘 + 取写锁。
fn plan_sample(
    domain: &Domain,
    sample: BuiltinSample,
    requested: &str,
    path: PathBuf,
    ephemeral_sample_copy: bool,
) -> Result<Plan, Fault> {
    if path.exists() {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!(
                "目标路径已存在, 拒绝覆盖内置样本副本: {} (要打开它就不要给这个 path)",
                path.display()
            ),
            serde_json::json!({
                "reason": "projectAlreadyExists",
                "path": path.display().to_string(),
            }),
        ));
    }
    if domain.active_path().is_some() {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!(
                "已有另一个活跃工程 `{}`, 请先关闭它",
                domain
                    .active_path()
                    .map_or_else(String::new, |open| open.display().to_string())
            ),
            serde_json::json!({ "activePath": domain.active_path().map(|open| open.display().to_string()) }),
        ));
    }
    let project = sample.project();
    project
        .check_readable()
        .map_err(|error| error::from_model("内置样本版本门", &error))?;
    project
        .validate()
        .map_err(|error| error::from_model("内置样本结构校验", &error))?;
    let assets: BTreeMap<AssetHash, Vec<u8>> = sample.assets().into_iter().collect();
    let history = serde_json::to_vec(&CommitGraph::new())
        .map_err(|error| Fault::domain(ErrorCode::IoError, format!("空图谱序列化失败: {error}")))?;
    let bytes = yeban_model::container::write_project_container(&project, &history, &assets)
        .map_err(|error| {
            Fault::domain(
                ErrorCode::IoError,
                format!("内置样本的容器写出被拒: {error}"),
            )
        })?;
    let json = store::serialize_project(&project)?;
    let digest = store::digest_of(json.as_bytes());
    let byte_count = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let master_bus_track_id = project.master_bus_track_id;
    let missing_audio_assets = store::missing_audio_assets(&project, &assets)
        .into_iter()
        .collect::<Vec<_>>();
    Ok(Plan::Open(Box::new(OpenRequest {
        path,
        read_only: false,
        project: Box::new(project),
        digest,
        bytes: byte_count,
        already_open: false,
        history: None,
        assets,
        missing_audio_assets,
        embedded_presets: Vec::new(),
        proposals: BTreeMap::new(),
        created: Some(CreatedSeed {
            bytes,
            master_bus_track_id,
            summary: serde_json::json!({
                "sample": sample.canonical_name(),
                "source": "builtin",
            }),
        }),
        sample: Some(requested.to_owned()),
        ephemeral_sample_copy,
    })))
}

/// `yeban_open_project`。
///
/// 读盘一律走 [`store::load_project`]（**只接受 `.yeban` 容器**，`ADR-0001 D43`），
/// 工程**历史 / CAS 资产池**一并进入 [`OpenRequest`]。
fn plan_open(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let path_arg = arg_optional_string(call, "path")?.map(PathBuf::from);
    let sample_arg = arg_optional_string(call, "sample")?;
    let read_only = arg_bool(call, "readOnly", false);
    let create = arg_bool(call, "create", false);
    reject_create_and_sample(create, sample_arg)?;
    // `create: true` 走**建工程**分支：从零构造一份可渲染、可配器的文档。
    // 它不读盘（路径本来就不存在），因此不会撞 `FILE_NOT_FOUND` ——
    // 这正是本能力要关的那个缺口（旧行为：不存在的路径 ⇒ FILE_NOT_FOUND，
    // 而没有任何工具能建工程）。
    if create {
        let path = path_arg.ok_or_else(|| {
            Fault::domain(
                ErrorCode::InvalidParameterRange,
                "`create: true` 需要 `path` 字符串",
            )
        })?;
        return plan_create(domain, path, read_only, call);
    }
    // 只对 `create: true` 有意义的实参：在没有 `create` 时**响亮拒绝**，
    // 而不是静默丢弃（`title` / `bpm` / `seed` 在加这条之前就是被静默忽略的）。
    reject_create_only_arguments(call, "本次不是 create: true")?;
    if let Some(sample_name) = sample_arg {
        let sample = BuiltinSample::resolve(sample_name).ok_or_else(|| {
            Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                format!("未知内置样本 `{sample_name}`"),
                serde_json::json!({
                    "reason": "unknownSample",
                    "sample": sample_name,
                    "available": BUILTIN_SAMPLE_NAMES,
                }),
            )
        })?;
        if read_only {
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                "内置样本必须打开为**可写副本** (readOnly: true 与之矛盾)",
                serde_json::json!({ "reason": "sampleIsNotReadOnly", "sample": sample_name }),
            ));
        }
        // `path` 给了就是物化落点（归调用方所有，close 不删）；没给就落
        // 临时目录里的唯一新文件，并在 close 时由 MCP 自动回收。
        let (path, ephemeral_sample_copy) = match path_arg {
            Some(path) => (path, false),
            None => (default_sample_path(sample), true),
        };
        return plan_sample(domain, sample, sample_name, path, ephemeral_sample_copy);
    }
    let path = path_arg.ok_or_else(|| {
        Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            "打开已有工程需要 `path`; 要打开内置样本请给 `sample`",
            serde_json::json!({
                "reason": "pathOrSampleRequired",
                "availableSamples": BUILTIN_SAMPLE_NAMES,
            }),
        )
    })?;
    let loaded = store::load_project(&path)?;
    // 内嵌预制先解析、再校验轨引用：系统预制必须在发行表里，用户预制必须
    // 在内嵌副本或用户库里；查不到 ⇒ 响亮拒绝打开，不静默回干声（设计稿 §5）。
    let embedded = preset::parse_embedded_presets(&loaded.embedded_presets)?;
    preset::validate_preset_references(&loaded.project, &embedded)?;
    let json = store::serialize_project(&loaded.project)?;
    let digest = store::digest_of(json.as_bytes());
    let already_open = domain.active_path().is_some_and(|open| open == path);
    let conflict_open = domain.active_path().is_some_and(|open| open != path);
    if conflict_open {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!(
                "已有另一个活跃工程 `{}`, 请先关闭它",
                domain
                    .active_path()
                    .map_or_else(String::new, |open| open.display().to_string())
            ),
            serde_json::json!({ "activePath": domain.active_path().map(|open| open.display().to_string()) }),
        ));
    }
    // 幂等分支只在**模式相同**时成立。
    //
    // 本会话只读持有共享建议锁时，再来一个 `readOnly: false` 是**模式升级**：
    // 放行它等于让一个写者绕过共享锁（那正是 `MUST-GATE-008` 要拦的）。
    // 必须让底层建议锁仲裁 —— 复用当前句柄是拿不到升级的，直接报 `PROJECT_LOCKED`。
    if already_open && read_only != domain.is_read_only() {
        return Err(store::locked_fault(&path));
    }
    let missing_audio_assets: Vec<AssetHash> =
        store::missing_audio_assets(&loaded.project, &loaded.assets)
            .into_iter()
            .collect();
    Ok(Plan::Open(Box::new(OpenRequest {
        path,
        read_only,
        project: Box::new(loaded.project),
        digest,
        bytes: loaded.bytes,
        already_open,
        history: loaded.graph.map(Box::new),
        assets: loaded.assets,
        embedded_presets: loaded.embedded_presets,
        proposals: loaded.proposals,
        missing_audio_assets,
        created: None,
        sample: None,
        ephemeral_sample_copy: false,
    })))
}

/// `yeban_open_project` 的 **`create: true`** 分支。
///
/// 三条判据（顺序即错误码优先级）：
///
/// 1. `readOnly: true` 同给 ⇒ `INVALID_PARAMETER_RANGE`（只读地新建一个文件
///    是自相矛盾的要求，静默忽略只读位会让调用方以为"没写盘"）；
/// 2. 目标路径**已存在** ⇒ `CONFLICT` + `data.reason = "projectAlreadyExists"`
///    （**绝不**静默覆盖；`yeban_save_project` 的语义是"刷盘到当前工程路径"，
///    与本工具的"写一个新文件"是两件事，因此这里不复用它）；
/// 3. 已有另一个活跃工程 ⇒ `CONFLICT`（与普通打开分支同一口径）。
fn plan_create(
    domain: &Domain,
    path: PathBuf,
    read_only: bool,
    call: &ToolCall,
) -> Result<Plan, Fault> {
    if read_only {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            "`create: true` 与 `readOnly: true` 相互矛盾: 新建工程必须写盘",
            serde_json::json!({ "reason": "createIsNotReadOnly" }),
        ));
    }
    // T-FIX-1023：新建工程必须是 .yeban 文件；扩展名/目录在 plan 期拒绝，不写盘。
    store::guard_project_output(&path)?;
    if path.exists() {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!(
                "工程已存在, 拒绝新建覆盖: {} (要打开它就不要给 `create`)",
                path.display()
            ),
            serde_json::json!({
                "reason": "projectAlreadyExists",
                "path": path.display().to_string(),
            }),
        ));
    }
    if domain.active_path().is_some_and(|open| open != path) {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!(
                "已有另一个活跃工程 `{}`, 请先关闭它",
                domain
                    .active_path()
                    .map_or_else(String::new, |open| open.display().to_string())
            ),
            serde_json::json!({ "activePath": domain.active_path().map(|open| open.display().to_string()) }),
        ));
    }
    let seed = call.arguments.get("seed");
    let config = project_create::parse_config(
        call.arguments.get("title"),
        call.arguments.get("bpm"),
        call.arguments.get(project_create::TIME_SIGNATURE_PARAM),
        seed.and_then(|seed| seed.get("trackCount")),
        seed.and_then(|seed| seed.get("clipName")),
        seed.and_then(|seed| seed.get("notes")),
        seed.and_then(|seed| seed.get("sampler")),
    )?;
    let mut created = project_create::build(&config, &path)?;
    // ⭐ 预制自动加载（设计稿 §2.2/§2.6）：创建时绑了种子采样器 ⇒ 与
    // `setTrackSampler` 走同一共享钩子。创建批次已应用、轨已存在，追加的
    // 预制 op 再以第二批落到文档上，并追加进 `created.ops`（`seed_summary`
    // 的 `opKinds` 如实反映）；不给 `seed.sampler` 时钩子是空操作。
    let preset_start = created.ops.len();
    let _loaded = preset::auto_load_default_presets(
        &domain.embedded_presets,
        &created.project,
        &mut created.ops,
    );
    if created.ops.len() > preset_start {
        Op::Batch {
            ops: created.ops[preset_start..].to_vec(),
            description: "create project (auto-load default preset)".to_owned(),
        }
        .apply(&mut created.project)
        .map_err(|error| error::from_model("新建工程的预制自动加载", &error))?;
    }
    let json = store::serialize_project(&created.project)?;
    let digest = store::digest_of(json.as_bytes());
    // `history.dag`：新工程从**空图谱**开始（与 `yeban-app --save-as` 的
    // 内置样本同一条路径：样本本来就没有归档历史层）。
    let history = serde_json::to_vec(&CommitGraph::new())
        .map_err(|error| Fault::domain(ErrorCode::IoError, format!("空图谱序列化失败: {error}")))?;
    let bytes = yeban_model::container::write_project_container(
        &created.project,
        &history,
        &BTreeMap::new(),
    )
    .map_err(|error| {
        Fault::domain(
            ErrorCode::IoError,
            format!("新建工程的容器写出被拒: {error}"),
        )
    })?;
    let summary = project_create::seed_summary(&created)?;
    let byte_count = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    Ok(Plan::Open(Box::new(OpenRequest {
        path,
        read_only: false,
        project: Box::new(created.project),
        digest,
        bytes: byte_count,
        already_open: false,
        history: None,
        assets: BTreeMap::new(),
        embedded_presets: Vec::new(),
        proposals: BTreeMap::new(),
        missing_audio_assets: Vec::new(),
        created: Some(CreatedSeed {
            bytes,
            master_bus_track_id: created.master_bus_track_id,
            summary,
        }),
        sample: None,
        ephemeral_sample_copy: false,
    })))
}

/// `yeban_save_project`。
fn plan_save(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let active = domain.active.as_ref().ok_or_else(no_active_project)?;
    let requested_path = arg_optional_string(call, "path")?.map(PathBuf::from);
    let save_as = requested_path
        .as_ref()
        .is_some_and(|path| path != &active.path);
    let target = requested_path.unwrap_or_else(|| active.path.clone());
    // T-FIX-1023：只有另存为的新目标需要工程扩展名；刷盘到活跃路径沿用打开时的
    // 既有路径（包括历史无扩展名工程），不在此扩大限制。既有目标的冲突仍由下方
    // `save_asTargetExists` 先判。
    if save_as {
        store::guard_project_output(&target)?;
    }
    if active.read_only && !save_as {
        // 只读工程不能刷盘到**原路径**（那会绕过共享读锁）；但另存为是允许的：
        // 写到一个**新路径**并把它变成可写活跃工程，正是给只读样本的出口。
        return Err(Fault::domain_with_data(
            ErrorCode::IoError,
            format!(
                "工程 `{}` 是只读打开的, 拒绝落盘; 要另存为请给 `path` 实参 (例如给一个新路径 /tmp/copy.yeban), 当前内容会写入新文件并切换为可写活跃工程",
                active.path.display()
            ),
            serde_json::json!({
                "reason": "readOnlyProject",
                "path": active.path.display().to_string(),
                "hint": "给 yeban_save_project 的 `path` 实参另存为新文件; 新文件成为活跃工程后可继续保存",
                "saveAsParameter": "path",
            }),
        ));
    }
    if save_as && target.exists() {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!(
                "另存为的目标已存在, 拒绝覆盖: {} (换一个新路径, 或先打开它再保存)",
                target.display()
            ),
            serde_json::json!({
                "reason": "saveAsTargetExists",
                "path": target.display().to_string(),
            }),
        ));
    }
    // `includeUserPresets` 缺省 `true`（设计稿 §5：导出缺省带出用户预制）。
    let include_user_presets = arg_bool(call, "includeUserPresets", true);
    let material = save_material(domain, include_user_presets)
        .map_err(|fault| with_unsaved_change_stats(domain, fault))?;
    Ok(Plan::Save {
        path: target,
        save_as,
        // 变化判定 = 文档摘要 **或** 提案段摘要（T-FIX-43）：只提案不改文档
        // 时前者不变，只看它会把保存跳过、未决提案随"已保存"假象一起丢掉。
        changed: material.digest != active.saved_digest
            || material.proposals_digest != active.saved_proposals_digest,
        assets: material.assets,
        history_commits: material.history_commits,
        bytes: material.bytes,
        digest: material.digest,
        embedded: material.embedded,
        force: arg_bool(call, "force", false),
        embedded_preset_count: material.embedded_preset_count,
        embedded_preset_bytes: material.embedded_preset_bytes,
        include_user_presets,
        proposals_digest: material.proposals_digest,
    })
}

/// B2（第四份报告，2026-11-14）：`yeban_save_project` 因采样不可读被拒时，
/// 把"内存里还有多少未保存编辑"的证据并入错误载荷。
///
/// 报告场景：保存 fail-fast、磁盘保持旧态（有意的原子语义，`ARCH-SEC-004`），
/// 但旧载荷只有 `reason` + `path`，调用方无从判断这次失败有没有丢编辑。
/// 内存编辑其实不丢（失败不触会话态），缺的只是证据。本函数只读计算内存
/// 摘要并与 `saved_digest` 对照，把 `unsavedChanges` / `memoryDigest` /
/// `savedDigest` 并入 `samplerUnreadable` 的 `data`；口径与
/// [`Domain::is_dirty`] / [`Domain::project_digest`] 同一条（只读序列化，
/// 不写盘、不改会话态，plan 只读契约不变）。其它失败原样返回。
fn with_unsaved_change_stats(domain: &Domain, fault: Fault) -> Fault {
    let is_sampler_unreadable = matches!(
        &fault,
        Fault::Domain { data: Some(data), .. }
            if data.get("reason").and_then(Value::as_str) == Some("samplerUnreadable")
    );
    if !is_sampler_unreadable {
        return fault;
    }
    let (Some(active), Some(memory_digest)) = (domain.active.as_ref(), domain.project_digest())
    else {
        return fault;
    };
    let saved_digest = active.saved_digest.clone();
    let Fault::Domain {
        code,
        message,
        data: Some(Value::Object(mut data)),
    } = fault
    else {
        return fault;
    };
    data.insert(
        "unsavedChanges".to_owned(),
        Value::from(memory_digest != saved_digest),
    );
    data.insert("memoryDigest".to_owned(), Value::from(memory_digest));
    data.insert("savedDigest".to_owned(), Value::from(saved_digest));
    Fault::Domain {
        code,
        message,
        data: Some(Value::Object(data)),
    }
}

/// [`save_material`] 的产物：一次保存要写出的全部实测数字（容器字节 ＋ 摘要 ＋
/// 计数 ＋ 内嵌安装载荷 ＋ 内嵌预制收据）。具名结构是刻意的：六元组会触发 clippy
/// 的 `type_complexity` 线，且调用方按位置解构容易错位。
struct SaveMaterial {
    /// 容器字节（`ARCH-SEC-003`）。
    bytes: Vec<u8>,
    /// 工程内容摘要（规范化 JSON 的 SHA-256）。
    digest: String,
    /// 写进容器的 CAS 资产数。
    assets: usize,
    /// 写进 `history.dag` 的提交数。
    history_commits: usize,
    /// 保存时一并安装的内嵌载荷（plan 阶段算好，apply 阶段安装进会话；
    /// `bytes` 里已经是带 `embedded_samples` 表的工程）。
    embedded: embed_samples::EmbeddedCollection,
    /// 写进容器的内嵌用户预制数（设计稿 §5 的导出收据）。
    embedded_preset_count: usize,
    /// 内嵌用户预制的字节总数。
    embedded_preset_bytes: usize,
    /// 将要写出的未合并提案段摘要（T-FIX-43；无段时为空字节摘要）。
    /// 与 [`SaveMaterial::digest`] 并列：保存的变化判定两边都看。
    proposals_digest: String,
}

/// "这份工程现在会写出哪些字节 / 摘要 / 条目数" —— `yeban_save_project` 与
/// **宿主保存动作** [`host_save_project`] 的**唯一**口径。
///
/// 为什么不各算一遍：容器字节的口径（`ARCH-SEC-003`：工程 + 提交图谱 + CAS 资产池）
/// 一旦有两份实现，迟早会出现"工具保存写进去的东西与宿主保存写进去的不一样"。
/// `yeban_close_project` 的 save-first 也走这里（⛔ 不再内联第二份序列化）。
///
/// 保存时一并算内嵌（[`embed_samples::collect`]）：写出的工程带
/// `embedded_samples` 表、容器带触发样本 ＋ SFZ 文本；会话里的工程本身不动 ——
/// 表与资产的安装是 apply 阶段的事（[`apply_save`] / [`host_save_project`]）。
/// 缺触发样本或超容器上限 ⇒ 保存被拒绝（响亮失败，⛔ 不写半成品）。
///
/// `include_user_presets = false` 时内嵌预制数为 0（设计稿 §5：用户可选择不导出）。
///
/// # Errors
///
/// 没有活跃工程、内嵌收集失败、工程 / 图谱序列化失败、上限预检失败、容器层拒绝、
/// 或引用的用户预制查不到（响亮拒绝保存，不静默写出缺件工程）。
fn save_material(domain: &Domain, include_user_presets: bool) -> Result<SaveMaterial, Fault> {
    let active = domain.active.as_ref().ok_or_else(no_active_project)?;
    // ⭐ T-FIX-500：写盘前的跨层核对 —— Audio 片段引用的哈希必须同时在
    // `project.assets` 索引与本次会话 CAS 池里；缺一边 ⇒ 拒绝保存，一个字节都不写。
    // 与 `yeban-app` 的 `save::missing_audio_assets` 同口径，避免 MCP 把 GUI
    // 会拒绝的悬空容器原样存回去。
    let missing = store::missing_audio_assets(&active.project, &active.assets);
    if !missing.is_empty() {
        return Err(store::missing_audio_assets_fault(&missing));
    }
    // ① 收集内嵌（逐音触发集 ＋ SFZ 文本）；缺样本 ⇒ 响亮失败，保存被拒绝。
    let collected = embed_samples::collect(&active.project, &active.path, &active.assets)?;
    // ② 带内嵌表的工程副本（会话里的工程本身不动 —— 安装是 apply 阶段的事）。
    let mut project = active.project.clone();
    project.embedded_samples.clone_from(&collected.map);
    // ③ 合并后的 CAS 池（旧池 ＋ 新收 − 剪枝；剪枝绝不碰工程 `assets` 引用的音频）。
    let mut assets = active.assets.clone();
    for (hash, bytes) in &collected.added {
        assets.insert(hash.clone(), bytes.clone());
    }
    for hash in &collected.pruned {
        assets.remove(hash);
    }
    let json = store::serialize_project(&project)?;
    let digest = store::digest_of(json.as_bytes());
    // ④ 上限预检（写容器路径本身不执行这三道上限 —— 读侧才查 —— 因此保存侧先算）。
    let history_dag = serde_json::to_vec(domain.graph()).map_err(|error| {
        Fault::domain_with_data(
            ErrorCode::IoError,
            format!("序列化提交图谱失败: {error}"),
            serde_json::json!({ "specId": "ARCH-OPS-002" }),
        )
    })?;
    // ⑤ 未合并提案段（T-FIX-43）：由保存这一刻的未合并集现导出 ——
    // merge / reject 之后已决议记录已不在集里，本次段自然不含它们
    // （落盘状态随保存同步清除）；序列化失败响亮拒绝保存，⛔ 不吞成无段。
    let proposals = domain.proposals_segment().map_err(|error| {
        Fault::domain(
            ErrorCode::IoError,
            format!("序列化未合并提案段失败: {error}"),
        )
    })?;
    let proposals_digest = proposals
        .as_deref()
        .map_or_else(|| store::digest_of(&[]), store::digest_of);
    embed_samples::check_container_limits(
        json.len(),
        history_dag.len(),
        proposals.as_ref().map_or(0, Vec::len),
        &assets,
        &ContainerLimits::default(),
    )?;
    // 落盘字节 = `ARCH-SEC-003` 的容器（`project.json` + `history.dag` + `assets/{sha256}`）。
    // 与"工程内容摘要"是**两个量**：前者含提交图谱与资产，后者只描述工程文档。
    let embedded = preset::collect_embedded_presets(
        &domain.embedded_presets,
        &active.project,
        include_user_presets,
    )?;
    let embedded_preset_count = embedded.len();
    let embedded_preset_bytes = embedded.iter().map(|(_, data)| data.len()).sum();
    // 注意：容器写 `&project`（带 `embedded_samples` 表的副本）与 `&assets`（合并后的
    // 池），不是 `&active.project` / `&active.assets` —— 后两者不含本次内嵌收集的表与资产。
    let bytes = store::container_bytes_with_proposals(
        &active.path,
        &project,
        &domain.graph,
        &assets,
        &embedded,
        proposals.as_deref(),
    )?;
    Ok(SaveMaterial {
        bytes,
        digest,
        assets: assets.len(),
        history_commits: domain.graph.commit_count(),
        embedded: collected,
        embedded_preset_count,
        embedded_preset_bytes,
        proposals_digest,
    })
}

/// `yeban_close_project`。
fn plan_close(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let active = domain.active.as_ref().ok_or_else(no_active_project)?;
    let save_first = arg_bool(call, "saveFirst", true);
    let save = if save_first && !active.read_only {
        let material = save_material(domain, true)?;
        Some(Box::new(Plan::Save {
            path: active.path.clone(),
            save_as: false,
            bytes: material.bytes,
            digest: material.digest,
            force: false,
            changed: true,
            assets: material.assets,
            history_commits: material.history_commits,
            embedded: material.embedded,
            embedded_preset_count: material.embedded_preset_count,
            embedded_preset_bytes: material.embedded_preset_bytes,
            include_user_presets: true,
            proposals_digest: material.proposals_digest,
        }))
    } else {
        None
    };
    // saveFirst:false 且工程有未保存编辑 ⇒ 关闭会丢弃这些编辑。先在这里快照脏状态，
    // dryRun 与实际关闭都据此响亮报告（默认不能静默：丢弃用户编辑不得无声发生）。
    let discarded_dirty = !save_first && domain.is_dirty();
    Ok(Plan::Close {
        save_first,
        save,
        path: active.path.clone(),
        discarded_dirty,
    })
}

/// `yeban_query_project`。
fn plan_query(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let query = view::parse(&call.arguments)?;
    let history_commits = domain.commit_count();
    let mut data = view::data(project, &query)?;
    // T-FIX-1976：`commitModel` 只描述**本次调用**（查询从不提交 ⇒ `none`），
    // 工程是否有提交历史必须另有工程级读数。此前 query 没有这个读数，客户端只能
    // 把 `commitModel: "none"` 误读成"工程没有提交"，从而与 edit/merge 的 `direct`
    // 回执互相矛盾。`historyCommits` 与 `yeban_save_project` 同名字段同口径。
    if let Some(map) = data.as_object_mut() {
        map.insert("historyCommits".to_owned(), Value::from(history_commits));
    }
    Ok(Plan::Query { data })
}

/// 三个提案类工具共用的收尾：先模拟，再打包成 [`Plan::Propose`]。
///
/// `include_ops` 直接来自 `arguments.includeOps`（缺省 `false`）—— 它只影响
/// **响应的形状**，不影响提案内容：两种取值下被创建的隔离分支、op 日志与提交
/// 逐字节相同（判据 `tests/payload_budget.rs::include_ops_only_changes_the_response_shape`）。
/// T-FIX-741：回执要带哪一块派生读数（由 `yeban_edit_notes` 指定）。
#[derive(Clone, Debug, Default)]
struct ReceiptRequest {
    /// 要回显的片段（创建或改音符之后）。
    clip_id: Option<EntityId>,
    /// 要回显的摆放 `(trackId, placementId)`。
    placement: Option<(EntityId, EntityId)>,
    /// 本次调用新加的音符（T-FIX-831：批量加音的折算 tick 在回执回显 ——
    /// 每条 `{noteId, pitch, startTick, durationTicks, velocity}`，按编译顺序）。
    /// 空 = 本次没加音符，但 `addedNotes` **仍恒发空数组**：outputSchema 已声明该字段，
    /// `validate_complete` 要求声明字段必现（T-FIX-1051；与 `resolvedParams` /
    /// `warnings` 的恒发口径一致）。
    added_notes: Vec<Value>,
}

/// 从**已编译**的 `Op` 里取本次新加音符的回执（T-FIX-831）。
///
/// `create:true` 与非 create 路径共用这一条，避免只修一条又让另一条漂移。
fn added_note_receipts(compiled: &[Op]) -> Vec<Value> {
    let mut receipts = Vec::new();
    let mut push = |note: &yeban_model::MidiNote| {
        receipts.push(serde_json::json!({
            "noteId": note.id.to_canonical_string(),
            "pitch": note.pitch,
            "startTick": note.start_tick,
            "durationTicks": note.duration_ticks,
            "velocity": note.velocity,
        }));
    };
    for op in compiled {
        match op {
            Op::AddNote { note, .. } => push(note),
            // `create:true` 的编译产物是 `AddClip`：音符装在新建片段的 MIDI 内容里，
            // 不是逐条 `AddNote`。回执必须从 `AddClip` 里取，否则真实新增的音被报成空。
            Op::AddClip { clip } => {
                if let Some(notes) = clip.content.notes() {
                    for note in notes.values() {
                        push(note);
                    }
                }
            }
            _ => {}
        }
    }
    receipts
}

/// 从**模拟后**的工程读回 `clip` / `placement` 派生读数（T-FIX-741）。
///
/// 读模拟结果而不是重跑一遍 op ⇒ `dryRun` 预览与真正落地不可能各说一套。
fn build_clip_receipt(project: &YebanProjectV1, request: ReceiptRequest) -> Value {
    let mut receipt = serde_json::Map::new();
    if let Some(clip_id) = request.clip_id
        && let Some(entry) = project.clip_pool.get(&clip_id)
    {
        let (kind, note_count, end_tick) = match &entry.content {
            ClipContent::Midi { notes } => (
                "midi",
                u64::try_from(notes.len()).unwrap_or(u64::MAX),
                notes
                    .values()
                    .map(|note| note.start_tick.saturating_add(note.duration_ticks))
                    .max()
                    .unwrap_or(0),
            ),
            ClipContent::Audio { .. } => ("audio", 0, 0),
        };
        receipt.insert(
            "clip".to_owned(),
            serde_json::json!({
                "clipId": clip_id.to_canonical_string(),
                "name": entry.name,
                "kind": kind,
                "noteCount": note_count,
                "endTick": end_tick,
            }),
        );
    }
    if let Some((track_id, placement_id)) = request.placement
        && let Some(placement) = project
            .tracks
            .get(&track_id)
            .and_then(|track| track.clips.get(&placement_id))
    {
        receipt.insert(
            "placement".to_owned(),
            serde_json::json!({
                "trackId": track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "clipId": placement.clip_id.to_canonical_string(),
                "startTick": placement.start_tick,
                "durationTicks": placement.duration_ticks,
                "loop": {
                    "enabled": placement.loop_config.enabled,
                    "startTick": placement.loop_config.start_tick,
                    "endTick": placement.loop_config.end_tick,
                },
            }),
        );
    }
    // T-FIX-1051：`addedNotes` 是 schema 声明字段，恒发（空数组也发），
    // 与 `resolvedParams` / `warnings` 的恒发口径一致；⛔ 不靠“不声明”蒙混。
    receipt.insert("addedNotes".to_owned(), Value::Array(request.added_notes));
    Value::Object(receipt)
}

#[allow(clippy::too_many_arguments)] // 与 propose_draft 同一条 7 参接口 + 一个派生回执选项 + 一个音源说明选项
fn propose_draft_impl(
    domain: &Domain,
    project: &YebanProjectV1,
    kind: &'static str,
    title: String,
    description: String,
    ops: Vec<Op>,
    call: &ToolCall,
    receipt: Option<ReceiptRequest>,
    sound_sources: Option<Value>,
    // T-FIX-2003910：解析回显（与 `resolvedParams` 同形）—— 由调用方传入，
    // `yeban_propose_section` 的 theory 路径因此不再恒发空数组。
    param_echoes: Vec<Value>,
) -> Result<Plan, Fault> {
    let base_commit = domain.active_head().ok_or_else(|| {
        Fault::domain(ErrorCode::Conflict, "主分支没有头提交（提交图谱未初始化）")
    })?;
    // 模拟：整批 op 必须能在**当前**工程上干净地施加，否则这个提案不该被创建。
    let mut simulated = project.clone();
    Op::Batch {
        ops: ops.clone(),
        description: description.clone(),
    }
    .apply(&mut simulated)
    .map_err(|failure| error::from_model("提案模拟", &failure))?;
    simulated
        .validate()
        .map_err(|failure| error::from_model("提案结果校验", &failure))?;
    // ⭐ #178：警告在**模拟施加之后**的工程上求值（同批里给这条轨摆片段 ⇒ 不误报），
    // 且只算这一次：预览与响应共用这份读数。
    let warnings = proposal_warnings(
        &simulated,
        &ops,
        domain.active.as_ref().map(|active| active.path.as_path()),
    );
    // ⭐ T-FIX-48 后续 ①：绑定当刻的缺样本预检也在**模拟施加之后**的工程上做
    // （同批 `setTrackSampler` 才看得见新绑定），且只算这一次。
    // 注：T-FIX-154 已把同一预检的 op 驱动版并进 `warnings[]`；这里是
    // 顶层 `samplerWarnings[]` 用的换绑比对版（只报本次新绑的轨）。
    let sampler_warnings = sampler_binding_warnings_for_changed_tracks(domain, project, &simulated);
    let clip_receipt = receipt.map(|request| build_clip_receipt(&simulated, request));
    let base_digest = store::digest_of(store::serialize_project(project)?.as_bytes());
    Ok(Plan::Propose {
        draft: Box::new(ProposalDraft {
            kind,
            title,
            description,
            ops,
            base_commit,
            base_digest,
        }),
        include_ops: include_ops(call),
        warnings,
        auto_merge: arg_bool(call, "autoMerge", false),
        merge_commit_message: arg_str(call, "mergeCommitMessage").map(str::to_owned),
        sfz_load: None,
        sampler_warnings,
        param_echoes,
        clip_receipt,
        sound_sources,
        // ⭐ T-FIX-563：名字/序号解析的回显由各 `plan_*` 在返回前填进这个槽
        // （与 `param_echoes` 同一款事后填槽）；不解析名字的工具恒为空对象。
        resolved_ids: Value::Object(Default::default()),
    })
}

/// 三个提案类工具共用的收尾（无派生回执）。
fn propose_draft(
    domain: &Domain,
    project: &YebanProjectV1,
    kind: &'static str,
    title: String,
    description: String,
    ops: Vec<Op>,
    call: &ToolCall,
) -> Result<Plan, Fault> {
    propose_draft_impl(
        domain,
        project,
        kind,
        title,
        description,
        ops,
        call,
        None,
        None,
        Vec::new(),
    )
}

/// 同 [`propose_draft`]，但额外读回 `clip` / `placement` 派生读数（T-FIX-741）。
#[allow(clippy::too_many_arguments)] // 见 propose_draft_impl 的同名豁免
fn propose_draft_with_receipt(
    domain: &Domain,
    project: &YebanProjectV1,
    kind: &'static str,
    title: String,
    description: String,
    ops: Vec<Op>,
    call: &ToolCall,
    receipt: ReceiptRequest,
) -> Result<Plan, Fault> {
    propose_draft_impl(
        domain,
        project,
        kind,
        title,
        description,
        ops,
        call,
        Some(receipt),
        None,
        Vec::new(),
    )
}

/// 同 [`propose_draft`]，但额外带上每条生成轨的音源说明（T-FIX-654）。
#[allow(clippy::too_many_arguments)] // 见 propose_draft_impl 的同名豁免
fn propose_draft_with_sound_sources(
    domain: &Domain,
    project: &YebanProjectV1,
    kind: &'static str,
    title: String,
    description: String,
    ops: Vec<Op>,
    call: &ToolCall,
    sound_sources: Vec<Value>,
    param_echoes: Vec<Value>,
) -> Result<Plan, Fault> {
    propose_draft_impl(
        domain,
        project,
        kind,
        title,
        description,
        ops,
        call,
        None,
        Some(Value::Array(sound_sources)),
        param_echoes,
    )
}

/// `yeban_propose_section`。
fn plan_propose_section(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let section_name = arg_str(call, "sectionName").ok_or_else(|| {
        Fault::domain(
            ErrorCode::InvalidParameterRange,
            "`sectionName` 必须是字符串",
        )
    })?;
    // ⭐ ISS-MX3CELS4-996885：公开契约写的是“非空”，但缺少这里的一道门会让
    // 空串/纯空白原样参与 deterministic_id 并写成空标题章节。`trim().is_empty()`
    // 判的是“全空白”，合法名称的首尾空格**保留原名**（不 trim 后写入），
    // 以免改变既有提案的身份派生与章节/声部名。
    if section_name.trim().is_empty() {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            "`sectionName` 必须是非空字符串（空串或纯空白都不允许）",
            serde_json::json!({
                "parameter": "sectionName",
                "expected": "non-empty string",
            }),
        ));
    }
    let style_preset = arg_str(call, "stylePreset").ok_or_else(|| {
        Fault::domain(
            ErrorCode::InvalidParameterRange,
            "`stylePreset` 必须是字符串",
        )
    })?;
    // T-FIX-2003912：风格存在性是无会话依赖的纯校验，先于 `require_active` 判，
    // 否则无工程时坏风格名一律被 NO_ACTIVE_PROJECT 掩盖（领域层的同一条
    // STYLE_NOT_FOUND 语义在这里前置复用，不改成功路径）。
    // T-FIX-2004818（返工 T-FIX-1149）：前置校验与领域层 `genre_rule` 回同一份
    // 载荷，否则工具路径永远到不了领域层、建议字段在真实调用里根本不出海。
    if yeban_theory::genre::GenreLibrary::get(style_preset).is_err() {
        return Err(Fault::domain_with_data(
            ErrorCode::StyleNotFound,
            format!("未知风格预设 `{style_preset}`"),
            serde_json::json!({
                "stylePreset": style_preset,
                "availableStyles": yeban_theory::genre::GenreLibrary::ids(),
                "availablePresets": yeban_theory::genre::GenreLibrary::ids(),
                "stylePresetSource": "yeban-theory::genre::GenreLibrary::ids",
                "presetCount": yeban_theory::genre::GenreLibrary::len(),
                "suggested": section_build::suggested_presets(style_preset),
                "suggestedSource": "umbrella alias filtered by GenreLibrary::ids",
            }),
        ));
    }
    let bars = arg_u64_in(
        &call.arguments,
        "bars",
        1,
        &format!("1..={}", section_build::MAX_BARS),
    )?
    .unwrap_or(0);
    let scale = arg_str(call, "scale");
    // `ADR-0016`：材料来源与自定义走向都是可选键；缺省 = 既有 `'project'` 路径。
    let material_source = arg_str(call, "materialSource");
    let progression = arg_str(call, "progression");
    // `ADR-0017`：鼓组/旋律只在 `materialSource: "theory"` 下可用（否则领域层拒绝）。
    let include_drums = arg_bool(call, "includeDrums", false);
    let include_melody = arg_bool(call, "includeMelody", false);
    // `ADR-0028`：鼓密度是可选键；缺省 = 既有 "normal" 路径（逐字节相同）。
    let drum_density = arg_str(call, "drumDensity");
    // ⭐ `ADR-0033`：和声切分是可选整数键；缺省 = 既有一整条满跨度（逐字节相同）。
    // 上下界与"给了却不走 theory"的拒绝都留给领域层（`plan_with_options`）。
    let voice_subdivision = arg_u64(call, "voiceSubdivision")?;
    // ⭐ `ADR-0035` D1/D2：逐声部覆盖表**原样转发**（不在这儿预解析）—— 那四行拒绝
    // 的形状要点名是哪个声部，只有领域层同时握着声部清单，预解析会把它拆成两个写者。
    let voice_subdivisions = call.arguments.get("voiceSubdivisions");
    // ⭐ `ADR-0036` D2：每小节网格是可选整数键；缺省 = 从该流派拍号导出（4/4 ⇒ 16 ⇒
    // 逐字节相同）。**上界不进这里**：那是拍号的函数，只有 theory 知道（D3）。
    let onsets_per_bar = arg_u64(call, "onsetsPerBar")?;
    // ⭐ `ADR-0037` D1/D2：力度阶梯的两个端点都是可选整数键；**都不给 = 既有 96/112**
    // ⇒ 逐字节相同。`0..=127` 的界与 `min <= max` 交给领域层（`velocity_ladder`），
    // 这里⛔ 再校验一遍 —— 同一参数的界只能有一个写者。
    let velocity_min = arg_u64(call, "velocityMin")?;
    let velocity_max = arg_u64(call, "velocityMax")?;
    // ⭐ `ADR-0038` D1/D2：旋律音高窗口的两端都是可选整数键；**都不给 = 既有 48/84**
    // ⇒ 逐字节相同。`0..=127` 的界与 `lower <= upper`、以及"没有旋律声部却不给拒"的消费
    // 校验都交给领域层（`melody_register`），这里⛔ 再校验一遍。
    let melody_lower = arg_u64(call, "melodyLower")?;
    let melody_upper = arg_u64(call, "melodyUpper")?;
    // ⭐ `ADR-0039` D1/D2：跳进上界（单位 = 半音距离）同理 —— 不给 = 既有 12。
    // 界与消费校验都交给领域层（`melody_leap`），这里⛔ 判第二次。
    let melody_max_leap = arg_u64(call, "melodyMaxLeap")?;
    // ⭐ `ADR-0040` D1：和声声部的跳进上界同理 —— 不给 = 不覆盖 theory 的出厂值。
    let harmony_max_voice_jump = arg_u64(call, "harmonyMaxVoiceJump")?;
    // ⭐ `ADR-0041` D1：鼓网格的摇摆千分比 —— 不给 = 不覆盖该流派登记的值
    // （⛔ 写死 500：实测 synthwave=500 / bossa_nova=540 / lo_fi_hip_hop=560 / bebop=580）。
    let swing_permille = arg_u64(call, "swingPermille")?;
    // ⭐ `ADR-0043` D1：军鼓落点的拍序号 —— 不给 = 不覆盖 theory 的派生值 `default_backbeat(meter)`
    // （实测 4/4→2、3/4→2、2/4→1、5/4→3、6/8→1 ⇒ ⛔ 在这里写死任何一个数）。
    let drum_backbeat = arg_u64(call, "drumBackbeat")?;
    // ⭐ `ADR-0044` D1：底鼓口径的**档位名** —— 不给 = 不覆盖该流派登记的 `GenreRule::drum_style`
    // （现读 `GENRES` 182 条: 169 条 `metric` / 13 条 `four-on-the-floor` ⇒ ⛔ 在这里写死任何一项）。
    let drum_style = arg_str(call, "drumStyle");
    // ⭐ `ADR-0046` D1/D2：拍内分组的**原始读数**（逐项 = 该组的拍数）—— 这里只判类型面
    // （数组 + 逐项非负整数）。合法形状随拍号移动（总和 == `felt_beats_per_bar(meter)`）
    // ⇒ 语义面只由领域层在拿到 `meter` 之后判（`beat_grouping_u8` + `BeatGrouping::new`）。
    let beat_grouping = arg_u64_list(call, "beatGrouping")?;
    // ⭐ `ADR-0045` D1/D5：旋律取音种子 —— 不给 = 沿用 `section_seed(section_id)` 的派生值
    // （派生发生在领域层）。本键⛔ 有上界可写（`0..=u64::MAX` 是 `arg_u64` 的类型面）⇒
    // 契约里⛔ `maximum`、⛔ `default`（缺省是**每个段落不同的派生值**，不是一个固定数）。
    let melody_seed = arg_u64(call, "melodySeed")?;
    // ⭐ 审计 `N2`：指名材料表 —— 这里只判类型面（数组 + 逐项 ULID）。长度必须
    // 恰等于声部数、存在性与"是不是可用 MIDI 材料"都在领域层判（`project_contents`），
    // 因为只有那里同时握着声部清单与片段池（⛔ 拆成两个写者）。
    // ⭐ 审计 `N3`：和声编排种子 —— 不给 = 流派第 0 条走向 + 主音阶（逐字节不变）；
    // 给了 = `progression_for`/`scale_for` 各抽一条登记项。耦合口径与 `progression`
    // 同一支（theory 材料源），两个槽位都被指名时无槽可抽 ⇒ 领域层响亮拒。
    let harmony_seed = arg_u64(call, "harmonySeed")?;
    let material_clip_ids = arg_id_list(call, "materialClipIds")?;
    // ⭐ 审计 `N9`：复用既有音轨表 —— 这里只判类型面（数组 + 逐项 ULID）。
    // 长度必须恰等于声部数、存在性/`TrackKind::Midi`/不重名都在领域层判
    // （`resolve_part_tracks`），因为只有那里同时握着声部清单与 `project.tracks`。
    let part_tracks = arg_id_list(call, "partTracks")?;
    // T-FIX-2003912：所有不依赖会话的纯参数校验完成后才查会话（见函数开头）。
    let project = require_active(domain)?;
    let section_plan = section::plan_with_options(
        project,
        section_name,
        style_preset,
        bars,
        scale,
        section::PlanOptions {
            material_source,
            progression,
            include_drums: Some(include_drums),
            include_melody: Some(include_melody),
            drum_density,
            voice_subdivision,
            voice_subdivisions,
            onsets_per_bar,
            velocity_min,
            velocity_max,
            melody_lower,
            melody_upper,
            melody_max_leap,
            harmony_max_voice_jump,
            swing_permille,
            drum_backbeat,
            drum_style,
            beat_grouping: beat_grouping.as_deref(),
            melody_seed,
            harmony_seed,
            material_clip_ids: material_clip_ids.as_deref(),
            part_tracks: part_tracks.as_deref(),
        },
    )?;
    propose_draft_with_sound_sources(
        domain,
        project,
        kinds::SECTION,
        format!("章节骨架: {section_name} ({style_preset}, {bars} 小节)"),
        format!("propose_section {section_name}"),
        section_plan.ops,
        call,
        section_plan.sound_sources,
        section_plan.resolved_params,
    )
}

/// T-FIX-957：当前活跃撤销链上出现过的 `DeleteNote` 身份集合。
///
/// 只沿 active head 的**第一父**回溯（撤销链口径），不含提案分支或其它孤岛；
/// 因此“随机不存在 ID”不会因为别处某条删除而被误判成已删除。
fn active_history_deleted_note_keys(domain: &Domain) -> BTreeSet<(EntityId, EntityId)> {
    fn collect(op: &Op, out: &mut BTreeSet<(EntityId, EntityId)>) {
        match op {
            Op::DeleteNote {
                clip_id, note_id, ..
            } => {
                let _ = out.insert((*clip_id, *note_id));
            }
            Op::Batch { ops, .. } => {
                for child in ops {
                    collect(child, out);
                }
            }
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    let mut cursor = domain.active_head();
    let mut seen = BTreeSet::new();
    while let Some(id) = cursor {
        if !seen.insert(id) {
            break;
        }
        let Ok(commit) = domain.graph.commit(&id) else {
            break;
        };
        for stamped in &commit.ops {
            collect(&stamped.op, &mut out);
        }
        cursor = commit.first_parent();
    }
    out
}

/// `yeban_edit_notes`。
///
/// 十个形态（同一个工具、同一份 `NoteOp` 解析器、同一个发声数上限）：
///
/// - **编辑**（缺省，`create: false` 且无 `placement`）：`clipId` 必须已经在
///   `clip_pool` 里，每条 `NoteOp` 编译成一条 `Op` —— **缺省路径逐字节不变**；
/// - **创建材料**（`create: true`）：`clipId` 是**将要新建的**片段身份，
///   `ops` 只允许 `add`，整批折成**一条** `Op::AddClip` ⇒ 池子里多一条
///   "MIDI 且至少一个音符"的材料（关闭 `docs/ledger/tools-domain-notes.md:283`
///   的 needs-8：空池工程从此能做 `yeban_propose_section`）。⭐ `ADR-0018`：
///   若同时给了 `placement`，再追加一条 `Op::AddClipPlacement`，材料与摆放
///   在**同一次**提案里原子生成（此时 `placement.kind` 只能是 `add`，且
///   `durationTicks` 缺省由新片段的全部音符推导）；
/// - **取走材料**（`ops[].kind == "removeClip"`，必须单独出现）：把顶层 `clipId`
///   这个**片段池条目**取走（`Op::RemoveClip`，撤销载荷 `previous_clip` 从当前文档读）
///   ⇒ 上一形态的镜像；此前池里的条目**没有任何工具**能取走（`yeban_query_project`
///   的实体索引却在报它们的身份）。与 `create: true` / `placement` / 其它任何
///   `kind` 同给都是**响亮失败**（`removeClipTakesNoOtherOps` /
///   `removeClipIsNotPlacement` / `createRequiresAddOps`）；还有摆放引用它时由模型
///   报 `ClipInUse` ⇒ `CONFLICT`；
/// - **摆放材料**（`placement` 在场）：在音符那一半之外**追加**一条
///   `Op::AddClipPlacement`，把已有的 `clipId` 摆到 `trackId` 的 `startTick` 上
///   （关闭 `docs/ledger/mcp-tools-expansion-notes.md` §6 的 needs-6：
///   池子里的片段此前**没有任何工具**能摆上时间轴 ⇒ 渲染器一帧都不出声）。
///   此时 `ops` 允许是**空数组** —— "这次调用做什么"由 `placement` 承载。
///   与 `create: true` 同给时摆的是**本次新建**的片段（`ADR-0018`）。
/// - **音轨级编辑**（`ops[].kind` ∈ `setParam` / `setTrackMute` / `setTrackSolo` /
///   `setTrackPolarity` / `setTrackDelay` / `setAutomationLane` / `removeAutomationPoint`）：
///   分别写 `trackId` 那条轨的
///   `TrackV3::volume_db` / `pan`（`Op::SetParam`）、`TrackV3::mute` / `solo` /
///   `invert_polarity`（`Op::SetTrackMute` / `Op::SetTrackSolo` / `Op::SetTrackPolarity`）、
///   `TrackV3::delay_samples`（`Op::SetTrackDelay`）、自动化泳道自己的属性
///   （`Op::SetAutomationLane` / `Op::RemoveAutomationLane`）与泳道里的**一个**点
///   （`Op::RemoveAutomationPoint`，按文档上的 `tick` 或点的显式身份寻址）
///   —— 关闭"17 个工具没有一个能写静态混音值 / 通道条开关 / 泳道属性 /
///   取走一个自动化点"这条缺口。
///   它们都是**音轨级**的：`compile` 的"片段必须是 MIDI"断言只在真的有音符操作时
///   成立（见 `notes::NoteOp::is_note_level`）。
/// - **路由级编辑**（`ops[].kind == "setRoutingGain"`）：写操作对象**自带的**
///   `edgeId` 那条路由边的静态增益（`Op::SetRoutingGain`，载荷是 `Option<f32>`：
///   `value: null` = 单位增益）。目标**不在**顶层 `trackId` / `clipId` 上 ——
///   与音轨级形态一样，它与片段内容无关（见 `notes::NoteOp::is_routing_level`），
///   因此提案标题按实际内容报成"路由级编辑"，不冒充音轨级。
/// - **路由级取走**（`ops[].kind == "disconnectRouting"`）：把操作对象**自带的**
///   `edgeId` 那条路由边**取走**（`Op::DisconnectRouting`，撤销载荷 `previous_edge`
///   从当前文档读整条边）。同一个"路由级"分类（`notes::NoteOp::is_routing_level`），
///   但改的是边**本身**而不是边上的一个值 —— 关闭"工具面造得出的边取不走"这条
///   缺口（`yeban_propose_section` 的建批是 `Op::ConnectRouting` 在 MCP 侧唯一的
///   构造点，而 `yeban_query_project` 的实体索引一直在报那些边的身份）。
/// - **路由级节点取走**（`ops[].kind == "removeRoutingNode"`）：把操作对象**自带的**
///   `nodeId` 那个路由**节点**从 `routing_graph.nodes` 取走
///   （`Op::RemoveRoutingNode`，载荷只有节点身份 —— 它与 `AddRoutingNode` 互为逆操作，
///   因此**没有**撤销载荷要读）。同一个"路由级"分类，但对象是**节点**而不是边：
///   `yeban_propose_section` 的建批是 `Op::AddRoutingNode` 在 MCP 侧唯一的构造点，
///   而此前**没有**任何工具能取走它 —— 工具说明甚至写了"再单独一次调用取走节点"，
///   那次调用却不存在。本形态只有**非**主总线节点可被取走（主总线身份由 `compile`
///   响亮拒绝），"没有任何边引用它"由模型 `RoutingNodeInUse` 报出。
/// - **段落级取走**（`ops[].kind == "removeSection"`）：把操作对象**自带的**
///   `sectionId` 那个**曲式段落**从 `project.sections` 取走
///   （`Op::RemoveSection`，撤销载荷 `previous_section` 从当前文档读整条段落）。
///   `yeban_propose_section` 的建批是 `Op::SetSection` 在 MCP 侧唯一的构造点，
///   而此前**没有**任何工具能取走一个段落 —— 工具面能建、能看见身份、取不走。
///   本形态是**段落级**（既不是音轨级也不是路由级，见 `notes::NoteOp::is_section_level`），
///   因此提案标题必须自带一个桶，不冒充"音轨级编辑"。
/// - **场景级取走**（`ops[].kind == "removeScene"`）：把操作对象**自带的**
///   `sceneId` 那个**场景**从 `project.scenes` 取走
///   （`Op::RemoveScene`，撤销载荷 `previous_scene` 从当前文档读整条场景）。
///   与段落那一半不同，写侧此前**一处都没有**：`Op::SetScene` 与 `Op::RemoveScene`
///   在 MCP 侧实测构造点都是 0，而 `yeban_query_project` 的 `entities[]` 一直把
///   `kind == "scene"` 的身份报给客户端 —— 看得见、一个字都写不了。本形态只关
///   **无自由度**的那一半（D12：删除的语义由 `SetScene` 的逆定义；创建/更新那一半
///   要决定 `sceneId` / `name` / `tempo` / `color` 的形状，留在它自己的一票）。
///   本形态是**场景级**（既不是音轨级也不是路由级也不是段落级，见
///   `notes::NoteOp::is_scene_level`），因此提案标题必须自带一个桶。
/// - **场景级写入**（`ops[].kind == "setScene"`）：把操作对象**自带的** `scene.sceneId`
///   那个**场景**写进 `project.scenes`（`Op::SetScene`，撤销载荷 `old_scene` 从当前
///   文档读：新建时是 `None`，更新时是整条现值的克隆）。`scene.create: true` 表示新建
///   （身份必须**不在**文档里，否则 `CONFLICT`；且 `name` 必填），缺省表示更新
///   （身份必须**在**文档里，否则 `ENTITY_NOT_FOUND`）。上面那个"场景级取走"形态只关掉了
///   读侧报得出、写侧动不了的那一半 —— 这一半把**建/改**也接上，于是
///   `Op::SetScene` 与 `Op::RemoveScene` 这一对互逆操作在工具面上都可达。
///   三个属性键（`name` / `tempo` / `color`）按**合并**语义施加（缺省 = 保留现值，
///   显式 `null` = 清空可空的那两个），与 `setAutomationLane` 的 `lane` 逐条同口径。
///   同一个场景在一次调用里写两次由 `notes::reject_duplicate_scene_targets` 响亮拒绝。
///   本形态与取走形态共用**同一个**场景级桶（见 `notes::NoteOp::is_scene_level`），
///   因此提案标题在两个形态上是同一个说法。
///
/// `placement` 与 `create: true` **同给**是**受支持的单次提案**（`ADR-0018`）：
/// 一次编译同时产出 `Op::AddClip` 与 `Op::AddClipPlacement`，撤销时逆序摘除
/// （先摘摆放、再摘材料）。`placement.kind` 此时只能是 `add`（缺省）——
/// `move` / `remove` 找不到新片段上不存在的摆放，响亮拒绝。
fn plan_edit_notes(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let raw_ops = call
        .arguments
        .get("ops")
        .ok_or_else(|| Fault::domain(ErrorCode::InvalidParameterRange, "缺少 `ops`"))?;
    // `ops` 先解析（一次），因此"这一批到底要做什么"在**任何寻址之前**就已知：
    // 寻址自带的形态（`removeTrack` 与**逐条给了** `trackId` 的设备形态
    // `insertDevice` / `removeDevice`）自带 `trackId`，它们不需要顶层
    // `trackId` / `clipId` —— 那两个实参的语义是"目标片段（及其音轨）"，
    // 这些形态一个音符都不读、也不碰片段池。设备形态**省略** `ops[].trackId`
    // 时（T-FIX-652）回退顶层 `trackId`，两处都缺在取身份前响亮拒绝。
    // 路由级形态（`addRoutingNode` / `connectRouting` / `disconnectRouting` /
    // `setRoutingGain` / `removeRoutingNode`）的寻址全在 `nodeId` / `edgeId` 里，
    // T-FIX-708 起与设备形态同一条"整批自寻址 ⇒ 不读顶层 `trackId`"的路；
    // 段落形态 / 场景形态仍按本工具既有入口口径要求顶层身份（本票不放松）。
    //
    // ⚠ 空 `ops` 的**合法**情形只有两种（T-FIX-41 把第二种接上）：
    // ① 只摆放（"这次调用做什么"由 `placement` 承载）；
    // ② `create: true` 建**空片段**（导入 MIDI 需要一个落点，而新轨可能一条摆放都没有）。
    // 其余情形仍走 `parse_ops` 自己的空数组守卫 —— "空操作不是一次编辑请求"没有放松。
    let creating = arg_bool(call, notes::CREATE_PARAM, false);
    let empty_ops_allowed = call
        .arguments
        .get("ops")
        .and_then(Value::as_array)
        .is_some_and(|items| items.is_empty())
        && (call.arguments.get(notes::PLACEMENT_FIELD).is_some() || creating);
    let mut note_ops = if empty_ops_allowed {
        Vec::new()
    } else {
        notes::parse_ops(raw_ops)?
    };
    let placement_raw = call.arguments.get(notes::PLACEMENT_FIELD);
    // ⭐ 占位 envelope 身份的两条路: ① 批内**全是**自带寻址形态（`removeTrack` / 设备
    // 形态, 逐字节旧行为）; ② 批内**每条**要么自带寻址、要么自带 `ops[].trackId`
    // （`setParam` / `setTrackMute` / `setTrackSolo` / `setTrackPolarity` /
    // `setTrackDelay` / `setTrackName` / `setTrackColor` 的逐条点名形态, 以及只建新轨的
    // `addTrack` —— 它连顶层 `trackId` 都不读）, 且没有 `placement`
    // 在场、也不是 `create`（那两件事的语义挂在顶层身份上, 占位身份会把它们引向 nil）。
    // 判定住在 `notes::NoteOp::all_ops_address_their_own_track`（与 `compile` 同一份真相）。
    let self_addressed_only = if notes::NoteOp::all_self_addressed(&note_ops) {
        true
    } else {
        placement_raw.is_none()
            && !creating
            && notes::NoteOp::all_ops_address_their_own_track(&note_ops)
    };
    // ⭐ `#177` 坑④：顶层 `clipId` 从"无条件必填"改成"按 `ops[].kind` 条件必需"。
    // 唯一真相是 `NoteOp::reads_envelope_clip()`（`compile` 真正读 `clip_id` 的那几个臂）
    // ∪ `placement` 在场（摆放编辑要核对它引用的片段）∪ `create:true`（它是新建身份）。
    // 其余形态（`addTrack` / 设备 / 路由 / 段落 / 场景 / 资产 / 音轨属性 / 文档级）
    // 一个字节都不读它 ⇒ 缺省用**占位** nil 身份；给了也**接受但忽略**
    // （不解析 ULID、也不查片段池 —— 与"省略"逐字节同一条路）。
    let needs_clip =
        notes::NoteOp::envelope_clip_required(&note_ops) || placement_raw.is_some() || creating;
    // ⭐ T-FIX-1151：池级 `removeClip` 单独出现时只读顶层 `clipId` 与片段池，
    // 不读目标音轨。删掉原轨后调用方没有轨可借，因此这一形态允许省顶层
    // `trackId`（旧写法带轨仍照旧校验轨存在）。仅在**没有**顶层/摆放轨可借时
    // 才走占位轨身份，避免把"给了但不存在"的旧调用静默放行。
    let pool_only_remove = matches!(note_ops.as_slice(), [notes::NoteOp::RemoveClip])
        && placement_raw.is_none()
        && !creating;
    // ⭐ T-FIX-563：便捷寻址 —— 顶层 `trackId` / `trackName` / `trackIndex`
    // 三选一（可并存，并存必须指向同一条轨），`clipId` / `clipName` 二选一。
    // `track` 的解析是**急切**的（与既有 `arg_id` 的 eager 口径一致：引用写错了
    // 就在这里响亮拒绝，不等到编译）；`clip` 只在**需要它时**才解析（既有纪律：
    // 不读它的形态连 ULID 都不解析、不查片段池 ⇒ 写错的 `clipName` 也不该卡住
    // 一次纯音轨级调用）。`clipName` 在 `create:true` 时是**新建片段的名字**
    // （`notes::CLIP_NAME_PARAM`），不是寻址 ⇒ 建片段时不把它当地址解析。
    // 顺序纪律（T-FIX-724 回归）：`clip` 的解析放在**信封音轨确立之后** ——
    // 缺信封音轨的错误必须先报（旧口径），不能让一段写错的 `clipId` 把它盖住；
    // 自带寻址批（`self_addressed_only`）根本不读 `clip`，也不解析它。
    let mut resolved_ids = serde_json::Map::new();
    let track_ref = name_refs::resolve_track(project, &call.arguments)?;
    if let Some(track_ref) = &track_ref
        && let Some((key, value)) = &track_ref.echo
    {
        resolved_ids.insert(key.clone(), value.clone());
    }
    // T-FIX-709: `placement.add` 自带的 `trackId` 与顶层同权（不一致由
    // `notes::placement_target_track` 响亮拒绝）；只有 `placement` 给了轨道时
    // 顶层才可以省略。
    let envelope_track = track_ref.map(|resolved| resolved.id);
    let placement_track = notes::placement_target_track(envelope_track.as_ref(), &call.arguments)?;
    let (track_id, clip_id) = if self_addressed_only {
        // 缺省的两个身份在这里取**占位**的 nil 身份：本分支下它们一个都不会被读
        // （`compile` 走的是"不查音轨与片段池"的那条路），而且它们**不**参与
        // `ops[].kind` 的任何判定。判据
        // `remove_track_does_not_need_the_envelope_ids_or_midi` 与
        // `device_ops_do_not_need_the_envelope_ids_or_midi` 钉住这条。
        (EntityId::default(), EntityId::default())
    } else {
        // T-FIX-652：设备形态省略 `ops[].trackId` 时回退顶层 `trackId`；两处都缺
        // 就把错误点名到具体那个 op（`ops[i].trackId`），而不是笼统的顶层缺参。
        if call.arguments.get("trackId").is_none()
            && envelope_track.is_none()
            && let Some(index) = notes::NoteOp::first_device_without_track(&note_ops)
        {
            let missing = format!("ops[{index}].trackId");
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                format!(
                    "缺少 `{missing}`: 该设备形态（ops[{index}].kind = {}）没有自带目标音轨, \
                     顶层 `trackId` 也未给出（两处都缺）",
                    note_ops[index].kind_name()
                ),
                serde_json::json!({
                    "reason": "trackIdRequired",
                    "missing": missing,
                    "opIndex": index,
                    "requiredByKinds": [note_ops[index].kind_name()],
                    "hint": format!(
                        "在该 op 里写 `\"{}\": \"<音轨 ULID>\"`，\
                         或给工具顶层 `trackId` 作为回退",
                        notes::DEVICE_TRACK_FIELD,
                    ),
                }),
            ));
        }
        // T-FIX-828：其余形态缺顶层 `trackId` 时也结构化拒绝 —— 点名顶层
        // `trackId` 与真正需要它的 kind（`requiredByKinds`）及第一条这样的
        // op 下标（`opIndex`），而不是 `arg_id` 那句笼统的「必须是 26 字符
        // ULID」（tools.rs 的 `trackId` 参数描述早已这样承诺，代码一直没兑现）。
        // 设备形态两处都缺的那条分支在上面先行，本分支只剩非设备形态；空批
        // （只有 `placement` / `create` 承载调用）没有一条读顶层 `trackId`，
        // 照旧落到下面的顶层/placement 解析（顶层身份是那两件事的语义锚点）。
        if call.arguments.get("trackId").is_none()
            && envelope_track.is_none()
            && let Some(index) = notes::NoteOp::first_op_needing_envelope_track(&note_ops)
        {
            let required_by = notes::NoteOp::envelope_track_kinds(&note_ops);
            let kinds = if required_by.is_empty() {
                "(未知)".to_owned()
            } else {
                required_by.join(" / ")
            };
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                format!(
                    "缺少顶层 `trackId`: 这次调用含 {kinds} —— 这些形态没有自带 \
                     `trackId`，读顶层 `trackId`（目标音轨）。给顶层 `trackId`（26 字符 ULID），\
                     或给每条 op 自带 `trackId`（`setTrackName` / `setTrackColor` / `setParam` / \
                     开关与设备形态都支持逐条点名）。"
                ),
                serde_json::json!({
                    "reason": "trackIdRequired",
                    "missing": "trackId",
                    "opIndex": index,
                    "requiredByKinds": required_by,
                    "hint": "给顶层 `trackId` (26 字符 ULID)，或给每条 op 自带 `trackId`",
                }),
            ));
        }
        let track_id = if pool_only_remove && envelope_track.is_none() && placement_track.is_none()
        {
            EntityId::default()
        } else {
            envelope_track.or(placement_track).ok_or_else(|| {
                Fault::domain(
                    ErrorCode::InvalidParameterRange,
                    "缺少必填参数 `trackId` (或在 `placement.add.trackId` 里给出目标轨)".to_owned(),
                )
            })?
        };

        // ⭐ T-FIX-563：`clip` 在这里才解析（信封音轨已确立、缺轨错误已先报）。
        let clip_ref = if creating || !needs_clip {
            None
        } else {
            name_refs::resolve_clip(project, &call.arguments)?
        };
        if let Some(clip_ref) = &clip_ref
            && let Some((key, value)) = &clip_ref.echo
        {
            resolved_ids.insert(key.clone(), value.clone());
        }

        let clip_id = if let Some(clip_ref) = clip_ref {
            clip_ref.id
        } else if needs_clip {
            // ⭐ T-FIX-830：`create: true` 省略 `clipId`（含显式 `null`）⇒ 确定性派生。
            if creating && matches!(call.arguments.get("clipId"), None | Some(Value::Null)) {
                notes::mint_create_clip_id(&track_id, &note_ops)
            } else {
                require_envelope_clip(call, &note_ops, placement_raw.is_some(), creating)?
            }
        } else {
            EntityId::default()
        };
        (track_id, clip_id)
    };
    if creating {
        let clip_name = arg_str(call, notes::CLIP_NAME_PARAM)
            .filter(|name| !name.is_empty())
            .unwrap_or(notes::DEFAULT_NEW_CLIP_NAME);
        let mut compiled =
            notes::compile_create(project, &track_id, &clip_id, clip_name, &note_ops)?;
        // `ADR-0018`：材料与摆放可以在**同一次**提案里原子落盘。摆放跟在
        // `Op::AddClip` 之后施加，模型的前置条件因此看得到刚建出来的片段。
        let mut placed_placement_id = None;
        if placement_raw.is_some() {
            let placement = notes::parse_placement_for_create(
                project,
                &track_id,
                &clip_id,
                &note_ops,
                &call.arguments,
            )?;
            placed_placement_id = Some(placement.id);
            compiled.push(Op::AddClipPlacement {
                track_id,
                placement,
            });
        }
        notes::check_polyphony(project, &clip_id, &compiled)?;
        // T-FIX-650：`ops` 现在可以同批携带纯音轨元数据，描述里的数字只数音符。
        let note_count = note_ops
            .iter()
            .filter(|op| matches!(op, notes::NoteOp::Add { .. }))
            .count();
        let description = if placement_raw.is_some() {
            format!("新建并摆放 MIDI 片段: {clip_name} ({note_count} 个音符) → 音轨 {track_id}")
        } else {
            format!("新建 MIDI 片段: {clip_name} ({note_count} 个音符)")
        };
        // T-FIX-1051：`create:true` 同样从已编译 op 回显本次新加的音，
        // 不能因为入口不同就把真实新增音符报成空数组。
        let added_notes = added_note_receipts(&compiled);
        let mut plan = propose_draft_with_receipt(
            domain,
            project,
            "notes",
            description,
            format!("edit_notes create {clip_id}"),
            compiled,
            call,
            ReceiptRequest {
                clip_id: Some(clip_id),
                placement: placed_placement_id.map(|id| (track_id, id)),
                added_notes,
            },
        )?;
        // ⭐ T-FIX-563：建片段这条路也回显按名/按序号解析出的目标轨。
        if let Plan::Propose {
            resolved_ids: slot, ..
        } = &mut plan
        {
            *slot = Value::Object(resolved_ids);
        }
        return Ok(plan);
    }
    // 音轨实体级形态（`removeTrack`）**单独成一路**：摘掉一条音轨和"在同一次调用里
    // 编辑它 / 在它上面摆片段"是同一批里互相矛盾的两件事。规则住在 `notes::`
    // （本机探针真的执行得到），判定时点是**编译之前**。它紧接在 `create` 那条分支之后：
    // `create` 是更外层的那一条（它连 `ops` 的合法集合都变了，且提前返回），
    // 因此 `createRequiresAddOps` 优先。
    let removing_track = matches!(note_ops.as_slice(), [notes::NoteOp::RemoveTrack { .. }]);
    // 被取走的那条音轨身份（`removing_track` 为真时必有；否则 `None`）。
    let removed_track = match note_ops.as_slice() {
        [notes::NoteOp::RemoveTrack { track_id: target }] => Some(*target),
        _ => None,
    };
    notes::reject_remove_track_conflicts(&note_ops, placement_raw.is_some())?;
    // 摆放那一半先解析（它会拒绝未知形态、未知键、越界与"推不出长度"，
    // 也拒绝已被占用的摆放身份，以及 `move`/`remove` 找不到的摆放身份）。
    let placement = notes::parse_placement_edit(project, &track_id, &clip_id, &call.arguments)?;
    // 空 `ops` 只在摆放在场时成立（上面 `placement_only` 已经放行了那一格）；其余情形
    // 走的是 `parse_ops` 自己的空数组守卫 —— "空操作不是一次编辑请求"这条口径没有放松。
    // `note_ops` 在上面**只解析这一次**，因此同一次调用里不可能出现"两份形状不同的 ops"。
    // 池级形态（`removeClip`）**单独成一路**：它把顶层 `clipId` 那个**片段池条目**
    // 取走，既不读不写音符，也不碰摆放 ⇒ 与另外三路互斥。两条排他性规则住在
    // `notes::reject_remove_clip_conflicts`（那里能被本机探针真的执行到），
    // 判定时点是**编译之前**（绝不让一个自相矛盾的批去撞一个更难懂的错误）。
    let removing_clip = matches!(note_ops.as_slice(), [notes::NoteOp::RemoveClip]);
    notes::reject_remove_clip_conflicts(&note_ops, placement.is_some())?;
    // ⭐ T-FIX-563：`removeSection` op 里 `sectionName` 的解析（`sectionId` 的替代写法）。
    // 解析在规划期做（`compile` 只认已解析的身份；未解析的名字到 `compile` 是防御性
    // Fault，见 `notes::compile_with_param_echoes` 的 `RemoveSection` 臂）；解析出的
    // 身份回显进 `resolvedIds`。`create:true` 走不到这里（早在上面返回）。
    for op in &mut note_ops {
        if let notes::NoteOp::RemoveSection {
            section_id,
            section_name,
        } = op
            && let Some(name) = section_name.take()
        {
            let resolved = name_refs::resolve_section_by_name(project, &name)?;
            *section_id = resolved;
            resolved_ids.insert(
                "sectionId".to_owned(),
                Value::from(resolved.to_canonical_string()),
            );
        }
    }
    // 顺序 = 施加顺序: 先改音符, 再施加（此刻内容已确定的）摆放编辑。
    // ⭐ 第五份报告 A-3：编译走带回显的变体 —— 每条 `setParam`（`DeviceParam`）
    // 命中的参数名随回执 `data.resolvedParams` 回给调用方（与
    // `yeban_edit_automation` 的 `resolvedParamName` 同名同义）。
    let mut param_echoes: Vec<Value> = Vec::new();
    let mut compiled = if note_ops.is_empty() {
        Vec::new()
    } else {
        // 同一个泳道在一次调用里只能被写一次：批内第二条的 `old_lane` 与文档现值
        // 必然不符（模型会报 `OpStateMismatch`），因此在建提案之前就响亮拒绝。
        notes::reject_duplicate_lane_targets(&track_id, &note_ops)?;
        // 同一个**场景**同理（`setScene` 的 `old_scene` 也从调用前的文档读）。
        notes::reject_duplicate_scene_targets(&note_ops)?;
        let deleted_history = if note_ops
            .iter()
            .any(|op| matches!(op, notes::NoteOp::Delete { .. }))
        {
            active_history_deleted_note_keys(domain)
        } else {
            BTreeSet::new()
        };
        let (compiled, echoes) = notes::compile_with_param_echoes_and_deleted(
            project,
            &track_id,
            &clip_id,
            &note_ops,
            &deleted_history,
        )?;
        param_echoes = echoes.iter().map(notes::ParamEcho::to_value).collect();
        compiled
    };
    let placement_description = match placement {
        Some(notes::PlacementEdit::Add(placement)) => {
            compiled.push(Op::AddClipPlacement {
                track_id,
                placement,
            });
            format!("摆放片段: {clip_id} → 音轨 {track_id}")
        }
        Some(notes::PlacementEdit::Move {
            placement_id,
            previous_start_tick,
            new_start_tick,
        }) => {
            compiled.push(Op::MoveClipPlacement {
                track_id,
                placement_id,
                old_start_tick: previous_start_tick,
                new_start_tick,
            });
            format!("平移摆放: {placement_id} → tick {new_start_tick}")
        }
        Some(notes::PlacementEdit::SourceStart {
            placement_id,
            previous_placement,
            source_start_samples,
        }) => {
            let mut updated = previous_placement;
            updated.source_start_samples = Some(source_start_samples);
            compiled.push(Op::RemoveClipPlacement {
                track_id,
                placement_id,
                previous_placement,
            });
            compiled.push(Op::AddClipPlacement {
                track_id,
                placement: updated,
            });
            format!("改素材内起点: {placement_id} → 第 {source_start_samples} 帧")
        }
        Some(notes::PlacementEdit::Remove {
            placement_id,
            previous_placement,
        }) => {
            compiled.push(Op::RemoveClipPlacement {
                track_id,
                placement_id,
                previous_placement,
            });
            format!("取走摆放: {placement_id}")
        }
        // T-FIX-1424：一次调用改时长；identity / startTick 都不动，模型层负责
        // 时长 ≥ 1、淡入淡出与循环区间校验（非法 ⇒ 整批拒绝、摆放不变）。
        Some(notes::PlacementEdit::Resize {
            placement_id,
            old_duration_ticks,
            new_duration_ticks,
        }) => {
            compiled.push(Op::SetClipPlacementDuration {
                track_id,
                placement_id,
                old_duration_ticks,
                new_duration_ticks,
            });
            format!("改摆放时长: {placement_id} {old_duration_ticks} → {new_duration_ticks} tick")
        }
        None => String::new(),
    };
    // 池级取走**跳过发声数检查**：那项检查量的是"这条片段在施加 ops 之后的音符重叠"，
    // 而池级取走一个音符都不读、取走之后池里也没有这条片段可量（旧代码会在克隆体上
    // 白跑一遍全文档模拟，然后读到一个已被取走的身份）。模型的 `ClipInUse` 前置条件
    // 仍由 `propose_draft` 的整批模拟把关 —— 那一步没有被跳过。
    if !removing_clip && !removing_track {
        notes::check_polyphony(project, &clip_id, &compiled)?;
    }
    // 描述按**实际内容**报（不把一次纯音轨级写入说成"音符编辑"，把池级取走说成
    // "音轨级编辑"，不把一次纯路由边增益写入说成"音轨级编辑"，不把一次纯段落取走
    // 说成"音轨级编辑"，也不把一次纯场景取走说成"段落级编辑"，更不把一次纯设备链
    // 编辑说成"音轨级编辑" —— 那是**八个**不同的对象）。七个非音符的桶各自计数，
    // 混合调用只报**真的出现过**的那些桶。
    let note_level = note_ops.iter().filter(|op| op.is_note_level()).count();
    let routing_level = note_ops.iter().filter(|op| op.is_routing_level()).count();
    let section_level = note_ops.iter().filter(|op| op.is_section_level()).count();
    let scene_level = note_ops.iter().filter(|op| op.is_scene_level()).count();
    let track_entity_level = note_ops
        .iter()
        .filter(|op| op.is_track_entity_level())
        .count();
    let device_level = note_ops.iter().filter(|op| op.is_device_level()).count();
    // "音轨级"= 写一条音轨的**属性**（那些形态的目标是顶层 `trackId`），
    // 因此要把音轨实体级与设备级那两条**减掉** —— 取走音轨不是"改音轨属性"，
    // 设备链编辑也不是（它的目标是操作对象自带的 `trackId`）。
    let track_level = note_ops.len()
        - note_level
        - routing_level
        - section_level
        - scene_level
        - track_entity_level
        - device_level;
    let mut description = if removing_clip {
        format!("取走片段池条目: {clip_id}")
    } else if removing_track {
        // `removeTrack` 单独成一路（`reject_remove_track_conflicts` 保证），
        // 因此这里可以逐条点名被取走的那条音轨（而不是报一个计数）。
        format!(
            "取走音轨: {}",
            removed_track.expect("removing_track 蕴含批里只有一条 removeTrack")
        )
    } else if note_ops.is_empty() {
        placement_description
    } else if routing_level == note_ops.len() {
        format!("路由级编辑: {routing_level} 步")
    } else if section_level == note_ops.len() {
        format!("段落级编辑: {section_level} 步")
    } else if scene_level == note_ops.len() {
        format!("场景级编辑: {scene_level} 步")
    } else if device_level == note_ops.len() {
        format!("设备链编辑: {device_level} 步")
    } else if note_level == 0
        && routing_level == 0
        && section_level == 0
        && scene_level == 0
        && device_level == 0
    {
        format!("音轨级编辑: {track_level} 步")
    } else if track_level == 0
        && track_entity_level == 0
        && device_level == 0
        && routing_level == 0
        && section_level == 0
        && scene_level == 0
    {
        format!("音符编辑: {note_level} 步")
    } else {
        let mut parts: Vec<String> = Vec::with_capacity(7);
        if note_level > 0 {
            parts.push(format!("音符编辑: {note_level} 步"));
        }
        if track_level > 0 {
            parts.push(format!("音轨级编辑: {track_level} 步"));
        }
        if track_entity_level > 0 {
            parts.push(format!("音轨实体级编辑: {track_entity_level} 步"));
        }
        if device_level > 0 {
            parts.push(format!("设备链编辑: {device_level} 步"));
        }
        if section_level > 0 {
            parts.push(format!("段落级编辑: {section_level} 步"));
        }
        if scene_level > 0 {
            parts.push(format!("场景级编辑: {scene_level} 步"));
        }
        if routing_level > 0 {
            parts.push(format!("路由级编辑: {routing_level} 步"));
        }
        parts.join(" + ")
    };
    // 音轨实体级形态自带寻址：顶层 `clip_id` 在这个分支下是**占位**的 nil 身份，
    // 因此标题点的是自带的那条音轨，而不是一个假身份。
    // ⭐ `#177`：不读 `clipId` 的形态（`addTrack` / 路由 / 段落 / 场景 / 资产 /
    // 文档级 / 音轨属性级）现在也拿占位身份 ⇒ 标题点顶层 `trackId`，而不是 nil ULID。
    let title_target = if removing_track {
        removed_track.expect("removing_track 蕴含批里只有一条 removeTrack")
    } else if needs_clip {
        clip_id
    } else {
        track_id
    };
    // ⭐ 预制自动加载（设计稿 §2.6）：共享函数 `preset::auto_load_default_presets`
    //（同一逻辑亦供 `plan_create` 的创建路径用；描述文本逐字不变）。
    let auto_loaded =
        preset::auto_load_default_presets(&domain.embedded_presets, project, &mut compiled);
    if !auto_loaded.is_empty() {
        let names: Vec<String> = auto_loaded
            .iter()
            .map(|(target, id)| format!("音轨 {target} ← {id}"))
            .collect();
        // 描述里点名自动加载的预制（提案摘要随响应回传）。
        description.push_str(&format!("；自动加载默认预制：{}", names.join("、")));
    }
    // ⭐ T-FIX-831：批量加音的折算 tick 在回执回显 —— 从**已编译**的 `Op` 里读
    // 本次新加的音符（逐条 `add` 同样回显；`Op::Batch` 包装的 `AddTrack` 接线
    // 批次里没有 `AddNote`，不受影响）。编译顺序 = 回显顺序。
    let added_notes = added_note_receipts(&compiled);
    let receipt = ReceiptRequest {
        clip_id: needs_clip.then_some(clip_id),
        placement: match &placement {
            Some(notes::PlacementEdit::Add(placement)) => Some((track_id, placement.id)),
            Some(notes::PlacementEdit::Move { placement_id, .. }) => {
                Some((track_id, *placement_id))
            }
            _ => None,
        },
        added_notes,
    };
    let mut plan = propose_draft_with_receipt(
        domain,
        project,
        "notes",
        description,
        format!("edit_notes {title_target}"),
        compiled,
        call,
        receipt,
    )?;
    // ⭐ 第五份报告 A-3：把编译期命中的参数回显随计划带到响应（`data.resolvedParams`）。
    // ⭐ T-FIX-563：把名字/序号解析的回显随计划带到响应（`data.resolvedIds`）。
    if let Plan::Propose {
        param_echoes: echoes_slot,
        resolved_ids: ids_slot,
        ..
    } = &mut plan
    {
        *echoes_slot = param_echoes;
        *ids_slot = Value::Object(resolved_ids);
    }
    Ok(plan)
}

/// `yeban_set_macro`。
fn plan_set_macro(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    // ⭐ T-FIX-563：便捷寻址 —— `trackId` / `trackName` / `trackIndex` 三选一
    // （可并存，并存必须指向同一条轨）；`trackId` 不再必填。
    let track_ref = name_refs::resolve_track_required(project, &call.arguments)?;
    let track_id = track_ref.id;
    let macro_index = arg_u64(call, "macroIndex")?.ok_or_else(|| {
        Fault::domain(ErrorCode::InvalidParameterRange, "`macroIndex` 是必填参数")
    })?;
    let macro_index = usize::try_from(macro_index).map_err(|_| {
        Fault::domain(
            ErrorCode::InvalidParameterRange,
            "`macroIndex` 超出 usize 表示范围",
        )
    })?;
    let value = call
        .arguments
        .get("value")
        .and_then(Value::as_f64)
        .ok_or_else(|| Fault::domain(ErrorCode::InvalidParameterRange, "`value` 必须是数字"))?;
    // f64 → f32: 值域校验在 macros::plan 里, 这里只做宽度转换。
    #[allow(clippy::cast_possible_truncation)]
    let value = value as f32;
    // T-FIX-527：`mappings` 是**同批结构变更**，必须先按新映射展开级联；
    // 修前是 `macros::plan`（按旧 mappings）后再追加 `SetMacroMappings`，
    // 旧目标级联点因此留成孤儿、新映射当次不落点。
    let ops = match call.arguments.get("mappings") {
        None | Some(Value::Null) => macros::plan(project, &track_id, macro_index, value)?.ops,
        Some(raw) => {
            let new_mappings: Vec<MacroMapping> =
                serde_json::from_value(raw.clone()).map_err(|error| {
                    Fault::domain_with_data(
                        ErrorCode::InvalidParameterRange,
                        format!("`mappings` 解析失败: {error}"),
                        serde_json::json!({ "detail": error.to_string() }),
                    )
                })?;
            // 先对账（陈旧载荷在模型层校验；这里提前把悬空目标/非有限 depth 拒掉），
            // 再按**新映射**规划级联，最后把映射替换 op 追加在同一次 `Op::Batch`。
            let mapping_ops = macros::plan_set_macro_mappings(
                project,
                &track_id,
                macro_index,
                new_mappings.clone(),
            )?;
            let mut ops =
                macros::plan_with_mappings(project, &track_id, macro_index, value, &new_mappings)?
                    .ops;
            ops.extend(mapping_ops);
            ops
        }
    };
    let mut plan = propose_draft(
        domain,
        project,
        kinds::MACRO,
        format!("宏调整: 音轨 {track_id} 宏 #{macro_index} → {value}"),
        format!("set_macro {track_id}#{macro_index}"),
        ops,
        call,
    )?;
    // ⭐ T-FIX-563：名字/序号解析的回显随计划带到响应（`data.resolvedIds`）。
    if let Plan::Propose {
        resolved_ids: slot, ..
    } = &mut plan
    {
        *slot = track_ref.echo_value();
    }
    Ok(plan)
}

/// `yeban_move_track`（提案路径；`autoMerge: true` 可一次调用落 main）。
///
/// 参数语义照 [`Op::MoveTrack`]：`newIndex` 是显示顺序里的绝对位置
/// （`YebanProjectV1::display_track_ids`，不含主总线）；`oldIndex` 由服务端
/// 从当前文档读，调用方不传（陈旧的旧值在模型层必被 `OpStateMismatch` 拒绝，
/// 见 `Op::MoveTrack` 的文档）。前置校验全部在建提案之前做完，不让模型的
/// `OpStateMismatch` 冒泡成泛 `CONFLICT`（与 `notes.rs` 同款纪律）：
/// - 音轨不存在 → `TRACK_NOT_FOUND`；
/// - 主总线 → `CONFLICT`（`reason: "masterBusTrackCannotBeMoved"`，与
///   `removeTrack` 的 `masterBusTrackCannotBeRemoved` 同型）；
/// - `newIndex` 越界 → `INDEX_OUT_OF_BOUNDS`；
/// - 等于现位置（无操作）→ `INVALID_PARAMETER_RANGE`（`reason: "alreadyAtTargetIndex"`）。
///
/// `yeban_move_track` 的 `newIndex` 越界报文（`reason` 不在 data 里，靠 code 区分）。
///
/// 修前只说"只有 N 条轨"：调用方知道上限，但不知道**合法区间**是 `0..=N-1`、
/// 也不知道顺序从哪查（主总线不在表里这件事只有文档写）。
fn move_track_target_out_of_bounds(
    track_text: &str,
    old_index: usize,
    new_index: usize,
    track_count: usize,
) -> Fault {
    Fault::domain_with_data(
        ErrorCode::IndexOutOfBounds,
        format!(
            "目标位置 {new_index} 越界：显示顺序只有 {track_count} 条轨，合法位置 {}",
            if track_count == 0 {
                "无".to_owned()
            } else {
                format!("0..={}", track_count - 1)
            }
        ),
        serde_json::json!({
            "trackId": track_text,
            "oldIndex": old_index,
            "newIndex": new_index,
            "trackCount": track_count,
            "validRange": if track_count == 0 {
                Value::Null
            } else {
                serde_json::json!({ "min": 0, "max": track_count - 1 })
            },
            "hint": "`newIndex` 是显示顺序里的绝对位置（不含主总线，0 起）；顺序见 `yeban_query_project` 的显示轨列表",
        }),
    )
}

fn plan_move_track(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    // ⭐ T-FIX-563：便捷寻址 —— `trackId` / `trackName` / `trackIndex` 三选一
    // （可并存，并存必须指向同一条轨）；`trackId` 不再必填。`trackIndex` 是**源轨**
    // 的显示位置（与 `newIndex` 同一标尺，见 `display_track_ids`）。
    let track_ref = name_refs::resolve_track_required(project, &call.arguments)?;
    let track_id = track_ref.id;
    let new_index = arg_u64(call, "newIndex")?
        .ok_or_else(|| Fault::domain(ErrorCode::InvalidParameterRange, "`newIndex` 是必填参数"))?;
    let new_index = usize::try_from(new_index).map_err(|_| {
        Fault::domain(
            ErrorCode::InvalidParameterRange,
            "`newIndex` 超出 usize 表示范围",
        )
    })?;
    // 音轨存在性：`doc.track` 一臂（不存在 → TRACK_NOT_FOUND）。
    project
        .track(&track_id)
        .map_err(|error| error::from_model("音轨查找", &error))?;
    let ids = project.display_track_ids();
    let Some(old_index) = ids.iter().position(|id| id == &track_id) else {
        // `display_track_ids` 恒含全部非主总线轨 ⇒ 不在表里即主总线。
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!("音轨 {track_id} 是工程的主总线，主总线不参与显示顺序，不能移动"),
            serde_json::json!({
                "trackId": track_id.to_canonical_string(),
                "masterBusTrackId": project.master_bus_track_id.to_canonical_string(),
                "reason": "masterBusTrackCannotBeMoved",
                "hint": "主总线有固定角色，只移动非主总线音轨",
            }),
        ));
    };
    if new_index >= ids.len() {
        return Err(move_track_target_out_of_bounds(
            &track_id.to_canonical_string(),
            old_index,
            new_index,
            ids.len(),
        ));
    }
    if new_index == old_index {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("音轨 {track_id} 已在位置 {old_index}，没有可移动的位置"),
            serde_json::json!({
                "trackId": track_id.to_canonical_string(),
                "oldIndex": old_index,
                "newIndex": new_index,
                "reason": "alreadyAtTargetIndex",
            }),
        ));
    }
    let op = Op::MoveTrack {
        track_id,
        old_index,
        new_index,
    };
    let mut plan = propose_draft(
        domain,
        project,
        kinds::MOVE_TRACK,
        format!("移轨：音轨 {track_id} 从位置 {old_index} → {new_index}"),
        format!("move_track {track_id} {old_index}->{new_index}"),
        vec![op],
        call,
    )?;
    // ⭐ T-FIX-563：名字/序号解析的回显随计划带到响应（`data.resolvedIds`）。
    if let Plan::Propose {
        resolved_ids: slot, ..
    } = &mut plan
    {
        *slot = track_ref.echo_value();
    }
    Ok(plan)
}

/// 预置自动化曲线（theory 侧镜像枚举）→ 模型 `CurveType`；生成路径
/// 逐点写入 `AutomationPoint::curve`（模型侧该字段必需、无缺省）。
/// 与 UI 路径（`yeban-app` 的 `drum_gen_ops`）同一映射。
fn drum_automation_curve(curve: yeban_theory::DrumAutomationCurve) -> yeban_model::CurveType {
    match curve {
        yeban_theory::DrumAutomationCurve::Linear => yeban_model::CurveType::Linear,
        yeban_theory::DrumAutomationCurve::Exponential => yeban_model::CurveType::Exponential,
        yeban_theory::DrumAutomationCurve::Logarithmic => yeban_model::CurveType::Logarithmic,
        yeban_theory::DrumAutomationCurve::SCurve => yeban_model::CurveType::SCurve,
    }
}

/// 默认原声鼓组的绑定前可读性闸（`ISS-MX4BUT2B-07E8CC`）：SFZ 本身可解析，
/// 且它声明的样本文件都在盘上、文件头可读。
///
/// 解析根与渲染侧**同一个函数** [`render::resolve_sampler_path`]（工程目录 ⇒ 采样库根
/// ⇒ 仓库根 ⇒ cwd；`assets/samples/` 前缀在库根下剥掉），样本检查用
/// [`sfz::probe_samples`]（只读 SFZ 文本与样本文件头，不解码 PCM）。
///
/// 失败一律 `RENDER_FAILED` + `data.reason = "samplerUnreadable"`：与 `render_master`
/// 的缺采样器错误同一个词，调用方能用同一条分支处理；同时点名绑定的 SFZ、采样库根、
/// 采样包与安装/下载下一步。这里只做**默认鼓组**的闸，用户自己已有的采样器不走本闸
/// （不阻止用户生成到既有音源）。
fn ensure_default_drum_kit_readable(
    project_path: &Path,
    style: &str,
    sfz_path: &str,
) -> Result<(), Fault> {
    let library_root = sample_roots::library_root();
    let package = sfz_path
        .strip_prefix("assets/samples/")
        .and_then(|relative| relative.split('/').next())
        .filter(|name| !name.is_empty());
    let install_dir = package.map(|name| library_root.join(name));
    let next_steps = {
        let mut steps = Vec::new();
        if let (Some(package), Some(install_dir)) = (package, install_dir.as_ref()) {
            steps.push(format!(
                "把 `{package}` 采样包按库布局安装到 `{}`（库内路径需包含 `Programs/01-basic-kit.sfz` 及其 `Samples/` 目录）",
                install_dir.display()
            ));
        }
        steps.push(format!(
            "或设置 `YEBAN_SAMPLE_LIBRARY` 指向已安装的采样库根；当前解析到的库根是 `{}`",
            library_root.display()
        ));
        steps.push(
            "采样包来源/许可/体积见 `assets/samples/manifest.json` 的 `virtuosity-drums-basic` 条目（`bundled=false`，nightly 包不会自带该采样字节）"
                .to_owned(),
        );
        steps
    };

    let resolved = match render::resolve_sampler_path(sfz_path, project_path) {
        Ok(path) => path,
        Err(fault) => {
            let tried = match &fault {
                Fault::Domain {
                    data: Some(data), ..
                } => data.get("tried").cloned().unwrap_or(Value::Null),
                _ => Value::Null,
            };
            return Err(Fault::domain_with_data(
                ErrorCode::RenderFailed,
                format!(
                    "风格 `{style}` 的默认鼓组绑定失败：SFZ `{sfz_path}` 找不到；未绑定采样器、未报告生成成功。"
                ),
                serde_json::json!({
                    "reason": "samplerUnreadable",
                    "path": sfz_path,
                    "resolvedPath": Value::Null,
                    "missingSfz": true,
                    "tried": tried,
                    "sampleLibraryRoot": library_root.display().to_string(),
                    "sampleLibraryEnv": sample_roots::SAMPLE_LIBRARY_ENV,
                    "package": package,
                    "installDir": install_dir.as_ref().map(|p| p.display().to_string()),
                    "manifest": "assets/samples/manifest.json",
                    "missingCount": 0,
                    "missingExamples": [],
                    "nextSteps": next_steps,
                    "hint": "默认鼓组必须能解析到 SFZ；装好采样包或修正 YEBAN_SAMPLE_LIBRARY 后重试。⛔ 本工具不会静默换音色或绑一个读不了的采样器。",
                }),
            ));
        }
    };

    let probe = match sfz::probe_samples(&resolved) {
        Ok(probe) => probe,
        Err(fault) => {
            return Err(Fault::domain_with_data(
                ErrorCode::RenderFailed,
                format!(
                    "风格 `{style}` 的默认鼓组绑定失败：SFZ `{sfz_path}` 解析/读取失败（{}）；未绑定采样器、未报告生成成功。",
                    fault_message(&fault)
                ),
                serde_json::json!({
                    "reason": "samplerUnreadable",
                    "path": sfz_path,
                    "resolvedPath": resolved.display().to_string(),
                    "missingSfz": false,
                    "sampleLibraryRoot": library_root.display().to_string(),
                    "sampleLibraryEnv": sample_roots::SAMPLE_LIBRARY_ENV,
                    "package": package,
                    "installDir": install_dir.as_ref().map(|p| p.display().to_string()),
                    "manifest": "assets/samples/manifest.json",
                    "missingCount": 0,
                    "missingExamples": [],
                    "nextSteps": next_steps,
                    "hint": "默认鼓组 SFZ 必须可解析；修复/重装采样包后重试。",
                }),
            ));
        }
    };
    if probe.issues.is_empty() {
        return Ok(());
    }

    let count = probe.issues.len();
    let examples: Vec<Value> = probe
        .issues
        .iter()
        .take(5)
        .map(|issue| {
            serde_json::json!({
                "sample": issue.sample,
                "reason": issue.reason.warning_reason(),
                "detail": issue.detail,
            })
        })
        .collect();
    Err(Fault::domain_with_data(
        ErrorCode::RenderFailed,
        format!(
            "风格 `{style}` 的默认鼓组采样不可读：SFZ `{sfz_path}` 解析到 {count} 个缺失/不可读样本；未绑定采样器、未报告生成成功。"
        ),
        serde_json::json!({
            "reason": "samplerUnreadable",
            "path": sfz_path,
            "resolvedPath": resolved.display().to_string(),
            "missingSfz": false,
            "sampleLibraryRoot": library_root.display().to_string(),
            "sampleLibraryEnv": sample_roots::SAMPLE_LIBRARY_ENV,
            "package": package,
            "installDir": install_dir.as_ref().map(|p| p.display().to_string()),
            "manifest": "assets/samples/manifest.json",
            "missingCount": count,
            "missingExamples": examples,
            "nextSteps": next_steps,
            "hint": "默认鼓组必须开箱可导出；按 nextSteps 安装采样包后重试。⛔ 本工具不会静默绑一个读不了的采样器，也不会静默换音色。",
        }),
    ))
}

/// `yeban_generate_drum_pattern`（鼓机一期；提案路径，`autoMerge` 可一次调用落 main）。
///
/// 风格预置（`yeban_theory::factory_drum_style`，出厂 22 风格）+ 三旋钮
/// （`complexity` / `intensity` / `swingPermille`）+ `seed` 经
/// `yeban_theory::generate_drum_pattern` 生成音符列，落成目标轨上的一个
/// MIDI 片段（`Op::AddClip` + `Op::AddClipPlacement`，片段可在编曲区与
/// 钢琴卷帘继续编辑）。`trackId` 缺省 ⇒ 新建鼓轨（`Op::AddTrack` +
/// 路由到主总线，口径与 `project_create` 的种子轨一致）。
///
/// 默认鼓组（轨上尚无音源时才装；已有采样器或设备 ⇒ 用户鼓组优先，
/// 只落片段）：原声族 `Op::SetTrackSampler` 绑 Virtuosity Drums 基础组
/// （SFZ，GM 映射）；电子族 `Op::InsertDevice` 一台内置合成鼓机
/// （五键 GM 映射 + 按风格的 808 系音色定值，见 `yeban_theory::kit_setup`）。
///
/// 效果层：预置带 `fx` 段时在鼓组之后追加效果器件（配方与 UI 路径共用
/// `yeban_theory::drum_fx_device_specs` 一份，身份按本函数的确定性纪律
/// 派生）；既有轨上已有同族效果（按参数名判读，与插入链投影同口径）
/// 时不重复叠加。
///
/// 自动化：预置带 `automation` 段时逐段落成一条自动化泳道
/// （`Op::SetAutomationLane` 整表写入，点 tick 按 `startTick` 平移，
/// 身份确定性派生）；器件参数按名在生成后的鼓轨器件表上换算落点，
/// 换算不到 ⇒ 响亮拒绝；既有轨已有该目标的用户泳道 ⇒ 跳过并在
/// 计划文本里如实说明（用户自动化优先）。
///
/// 身份纪律：轨/片段/摆放/音符 id 全部由 `(目标, 风格, 种子, 三旋钮,
/// 小节数, fill, 起始 tick)` 确定性派生 ⇒ 同参数重复调用命中同一身份
/// （与段落构建的确定性 id 同一条纪律）；同种子同参数两次生成的片段
/// 内容逐字节一致（判据在 tests 里以两份新工程对账）。
fn plan_generate_drum_pattern(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    // 默认原声鼓组在绑定前必须确认 SFZ 与采样真的可读。⛔ 不能先绑一个读不了的
    // 采样器、报生成成功，把硬失败推到 render_master（`ISS-MX4BUT2B-07E8CC`）。
    // 解析与探针都走既有设施：`render::resolve_sampler_path`（工程目录 ⇒ 采样库根 ⇒
    // 仓库根 ⇒ cwd，与 renderer 同一个函数）＋ `sfz::probe_samples`（只读 SFZ 与样本
    // 文件头，不解码 PCM）。⛔ 不另写库根公式，也不静默换音色。
    let project_path = domain.active_path().unwrap_or_else(|| Path::new("."));
    let style = arg_str(call, "style")
        .ok_or_else(|| Fault::domain(ErrorCode::InvalidParameterRange, "`style` 是必填参数"))?;
    let preset = yeban_theory::factory_drum_style(style)
        .map_err(|error| {
            Fault::domain(
                ErrorCode::InvalidParameterRange,
                format!("风格预置 `{style}` 解析失败: {error}"),
            )
        })?
        .ok_or_else(|| {
            Fault::domain_with_data(
                ErrorCode::StyleNotFound,
                format!("没有名为 `{style}` 的鼓机风格预置"),
                serde_json::json!({
                    "style": style,
                    "availableStyles": yeban_theory::factory_drum_style_ids(),
                }),
            )
        })?;
    let role = match call.arguments.get("loop") {
        None => yeban_theory::DrumLoopRole::MainA,
        Some(value) => value.as_str()
            .and_then(yeban_theory::DrumLoopRole::from_name)
            .ok_or_else(|| Fault::domain(
                ErrorCode::InvalidParameterRange,
                format!("未知鼓机乐句 loop={value}；可用角色为 intro/main_a/main_b/sparse/busy/breakdown/drop/fill_phrase"),
            ))?,
    };
    let role_name = role.as_str();
    // T-FIX-2003912：坏风格名的 STYLE_NOT_FOUND 先于 NO_ACTIVE_PROJECT 判（无会话依赖）。
    let project = require_active(domain)?;
    let knob = |name: &str, default: u64| -> Result<u8, Fault> {
        let raw = arg_u64(call, name)?.unwrap_or(default);
        u8::try_from(raw).ok().filter(|v| *v <= 100).ok_or_else(|| {
            Fault::domain(
                ErrorCode::InvalidParameterRange,
                format!("`{name}` 必须是 0..=100 的整数, 实际收到 {raw}"),
            )
        })
    };
    let complexity = knob("complexity", 50)?;
    let intensity = knob("intensity", 80)?;
    let seed = arg_u64(call, "seed")?.unwrap_or(0);
    let bars_raw = arg_u64_in(&call.arguments, "bars", 1, "1..=16")?.unwrap_or(4);
    let bars = u32::try_from(bars_raw)
        .ok()
        .filter(|b| (1..=16).contains(b))
        .ok_or_else(|| {
            Fault::domain(
                ErrorCode::InvalidParameterRange,
                format!("`bars` 必须是 1..=16 的整数, 实际收到 {bars_raw}"),
            )
        })?;
    let swing = match arg_u64(call, "swingPermille")? {
        None => None,
        Some(raw) => Some(
            u16::try_from(raw)
                .ok()
                .filter(|v| (500..=1000).contains(v))
                .ok_or_else(|| {
                    Fault::domain(
                        ErrorCode::InvalidParameterRange,
                        format!("`swingPermille` 必须是 500..=1000 的整数, 实际收到 {raw}"),
                    )
                })?,
        ),
    };
    let fill = arg_bool(call, "fill", true);
    let start_tick = arg_u64(call, "startTick")?.unwrap_or(0);
    let swing_resolved = swing.unwrap_or(preset.swing_permille);

    // 击点覆盖审计（默认不能静默）：pattern 里有击点但绑不到音色的
    // 鼓道 ⇒ 响亮拒绝，不许整道无声地生成出去。
    let uncovered = yeban_theory::uncovered_pattern_keys(&preset);
    if !uncovered.is_empty() {
        let lanes: Vec<String> = uncovered
            .iter()
            .map(|(role, key)| format!("{role}(key {key})"))
            .collect();
        return Err(Fault::domain(
            ErrorCode::InvalidParameterRange,
            format!(
                "风格 `{style}` 的这些鼓道有击点但绑不到音色（生成会无声）: {}",
                lanes.join(", ")
            ),
        ));
    }

    // 逐件链生成校验（默认不能静默，与覆盖审计同一路线）：choke 组
    // 拆分 / 侧链声明（lane 级侧链求值期 4 才落地）⇒ 响亮拒绝。
    let lane_violations = yeban_theory::lane_chain_generation_violations(&preset);
    if !lane_violations.is_empty() {
        return Err(Fault::domain(
            ErrorCode::InvalidParameterRange,
            format!(
                "风格 `{style}` 的逐件链不可生成: {}",
                lane_violations.join("; ")
            ),
        ));
    }

    // 目标轨：给 `trackId` 用既有轨；缺省新建鼓轨。
    let requested_track = if call.arguments.get("trackId").is_some() {
        Some(arg_id(call, "trackId")?)
    } else {
        None
    };
    let mut label = format!(
        "{}:{style}:{seed}:{complexity}:{intensity}:{swing_resolved}:{bars}:{fill}:{start_tick}",
        requested_track.map_or_else(|| "new".to_owned(), |id| id.to_canonical_string()),
    );
    if role != yeban_theory::DrumLoopRole::MainA {
        label.push(':');
        label.push_str(role_name);
    }
    let levels = yeban_theory::factory_drum_levels(&preset);
    let mut ops: Vec<Op> = Vec::new();
    let mut bus_note = "无鼓总线（预置未带 bus 段）".to_owned();
    let mut created_bus_track = None;
    let (track_id, existing_track) = match requested_track {
        Some(id) => {
            let track = project
                .track(&id)
                .map_err(|error| error::from_model("音轨查找", &error))?;
            if preset.bus.is_some() {
                bus_note = "目标为既有轨，未新建鼓总线（沿用现有路由）".to_owned();
            }
            (id, Some(track.clone()))
        }
        None => {
            let id = ids::deterministic_id(&format!("drum-gen:track:{label}"));
            ops.push(Op::AddTrack {
                track: TrackV3 {
                    id,
                    name: format!("{} Drums", preset.name),
                    kind: yeban_model::TrackKind::Midi,
                    volume_db: levels.track_volume_db,
                    ..TrackV3::default()
                },
                index: None,
            });
            ops.push(Op::AddRoutingNode { node: id });
            // 鼓总线（预置带 bus 段时）：新建 AuxReturn 总线轨，鼓轨先进
            // 总线、总线再进主总线；总线链（胶水压缩 → Soft Clipper）
            // 挂在总线轨上。无 bus 段 ⇒ 鼓轨直连主总线（一期行为）。
            let drum_destination = match &preset.bus {
                Some(bus) => {
                    let bus_id = ids::deterministic_id(&format!("drum-gen:bus:{label}"));
                    created_bus_track = Some(bus_id);
                    ops.push(Op::AddTrack {
                        track: TrackV3 {
                            id: bus_id,
                            name: format!("{} Drum Bus", preset.name),
                            kind: yeban_model::TrackKind::AuxReturn,
                            volume_db: levels.bus_volume_db,
                            ..TrackV3::default()
                        },
                        index: None,
                    });
                    ops.push(Op::AddRoutingNode { node: bus_id });
                    for (slot_index, spec) in yeban_theory::drum_bus_device_specs(bus)
                        .into_iter()
                        .enumerate()
                    {
                        ops.push(Op::InsertDevice {
                            track_id: bus_id,
                            slot_index,
                            device: DeviceDefinition {
                                id: ids::deterministic_id(&format!(
                                    "drum-gen:bus-{}:{label}",
                                    spec.family
                                )),
                                name: spec.name.to_owned(),
                                kind: DeviceKind::InternalEffect,
                                bypassed: false,
                                params: spec
                                    .params
                                    .into_iter()
                                    .map(|(name, value)| yeban_model::ParameterValue {
                                        name,
                                        value,
                                        unit: None,
                                    })
                                    .collect(),
                                latency_samples: 0,
                                plugin: None,
                            },
                        });
                    }
                    ops.push(Op::ConnectRouting {
                        edge: yeban_model::RoutingEdge {
                            id: ids::deterministic_id(&format!("drum-gen:bus-edge:{label}")),
                            source_node: bus_id,
                            destination_node: project.master_bus_track_id,
                            kind: yeban_model::RoutingKind::BusToMaster,
                            gain_db: None,
                            source_lane: None,
                            dest_lane: None,
                        },
                    });
                    bus_note = format!(
                        "鼓总线：Glue Compressor（{}:1 / {:.0} ms）→ Soft Clipper（ceiling {:.1} dB）",
                        bus.glue.ratio,
                        bus.glue.attack_s * 1000.0,
                        bus.clipper.ceiling_db
                    );
                    bus_id
                }
                None => project.master_bus_track_id,
            };
            ops.push(Op::ConnectRouting {
                edge: yeban_model::RoutingEdge {
                    id: ids::deterministic_id(&format!("drum-gen:edge:{label}")),
                    source_node: id,
                    destination_node: drum_destination,
                    kind: yeban_model::RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            });
            (id, None)
        }
    };

    // 自动化落点换算用的器件参数名表（按生成后鼓轨的最终槽位序）：
    // 先抄既有轨器件，生成中装入的器件在各插入点按插入序追加。
    let mut device_param_names: Vec<Vec<String>> =
        existing_track.as_ref().map_or_else(Vec::new, |track| {
            track
                .devices
                .iter()
                .map(|device| {
                    device
                        .params
                        .iter()
                        .map(|param| param.name.clone())
                        .collect()
                })
                .collect()
        });

    // 默认鼓组：轨上尚无音源时才装。新建 MIDI 轨只有默认合成器时例外：
    // 默认合成器是建轨自动装的占位音源，不是用户选的乐器 —— 先移走它，
    // 再装鼓组（同一批次、一次撤销）。
    let has_instrument = existing_track
        .as_ref()
        .is_some_and(|track| track.sampler.is_some() || !track.devices.is_empty());
    let replacing_default_synth = existing_track
        .as_ref()
        .and_then(yeban_model::builtin_instrument::default_synth_slot)
        .is_some();
    let mut kit_note = "轨上已有音源，沿用现有鼓组".to_owned();
    let mut kit_added_device = false;
    if !has_instrument || replacing_default_synth {
        if replacing_default_synth {
            let track = existing_track.as_ref().expect("既有轨才有默认合成器可替");
            let slot =
                yeban_model::builtin_instrument::default_synth_slot(track).expect("默认合成器槽位");
            ops.push(Op::RemoveDevice {
                track_id,
                slot_index: slot,
                previous_device: track.devices[slot].clone(),
            });
        }
        match yeban_theory::kit_setup(&preset) {
            yeban_theory::DrumKitSetup::AcousticSfz { sfz_path } => {
                ensure_default_drum_kit_readable(project_path, style, &sfz_path)?;
                ops.push(Op::SetTrackSampler {
                    track_id,
                    old_sampler: None,
                    new_sampler: Some(yeban_model::SamplerBinding {
                        path: sfz_path.to_owned(),
                        // 鼓机默认鼓组不设手动八度覆盖（None ⇒ 装载跑记法自动检测；
                        // 该构造点来自鼓机合入，本线 S3 加字段时它尚不在树上）。
                        note_octave_override: None,
                    }),
                });
                if replacing_default_synth {
                    // 原声族不加器件：默认合成器的参数名表随移除一并去掉，
                    // 否则自动化落点会多算一个已不存在的槽位。
                    device_param_names.remove(0);
                }
                kit_note = if replacing_default_synth {
                    format!("替换默认合成器，装默认鼓组：SFZ 采样（{sfz_path}）")
                } else {
                    format!("装默认鼓组：SFZ 采样（{sfz_path}）")
                };
            }
            yeban_theory::DrumKitSetup::SynthDevice {
                device_name,
                params,
            } => {
                kit_added_device = true;
                ops.push(Op::InsertDevice {
                    track_id,
                    slot_index: 0,
                    device: DeviceDefinition {
                        id: ids::deterministic_id(&format!("drum-gen:device:{label}")),
                        name: device_name.to_owned(),
                        kind: DeviceKind::InternalInstrument,
                        bypassed: false,
                        params: params
                            .iter()
                            .map(|(name, value)| yeban_model::ParameterValue {
                                name: name.clone(),
                                value: *value,
                                unit: None,
                            })
                            .collect(),
                        latency_samples: 0,
                        plugin: None,
                    },
                });
                let kit_param_names: Vec<String> =
                    params.iter().map(|(name, _)| name.clone()).collect();
                if replacing_default_synth {
                    // 鼓组落回 0 号槽：替换默认合成器的参数名表，不追加。
                    device_param_names[0] = kit_param_names;
                } else {
                    device_param_names.push(kit_param_names);
                }
                kit_note = if replacing_default_synth {
                    "替换默认合成器，装默认鼓组：合成鼓机（电子件）".to_owned()
                } else {
                    "装默认鼓组：合成鼓机（电子件）".to_owned()
                };
            }
        }
    }

    // 效果层：预置 fx 段 → 效果器件（配方与 UI 路径共用一份；既有轨按
    // 参数名判同族在场则跳过该族，用户效果优先）。
    let mut fx_note = "无效果层（预置未带 fx 段）".to_owned();
    if let Some(fx) = &preset.fx {
        use yeban_render::inserts::{
            CrusherField, DelayField, NoiseField, ReverbField, StripField, TapeField,
            TransientField,
        };
        let mut present = yeban_theory::DrumFxFamilies::default();
        if let Some(track) = &existing_track {
            for device in &track.devices {
                if device.bypassed || device.kind != DeviceKind::InternalEffect {
                    continue;
                }
                for param in &device.params {
                    present.strip |= StripField::from_name(&param.name).is_some();
                    present.tape |= TapeField::from_name(&param.name).is_some();
                    present.reverb |= ReverbField::from_name(&param.name).is_some();
                    present.delay |= DelayField::from_name(&param.name).is_some();
                    present.transient |= TransientField::from_name(&param.name).is_some();
                    present.crusher |= CrusherField::from_name(&param.name).is_some();
                    present.noise |= NoiseField::from_name(&param.name).is_some();
                }
            }
        }
        let mut slot_index = existing_track
            .as_ref()
            .map_or(0, |track| track.devices.len());
        if replacing_default_synth {
            // 默认合成器已从链上移走：效果层从移除后的链尾起算。
            slot_index -= 1;
        }
        if kit_added_device {
            slot_index += 1;
        }
        let specs = yeban_theory::drum_fx_device_specs(fx, present);
        if specs.is_empty() {
            fx_note = "效果层：同族效果已在轨上，未重复叠加".to_owned();
        } else {
            let names: Vec<&str> = specs.iter().map(|spec| spec.name).collect();
            fx_note = format!("效果层（风格预置）：{}", names.join(" + "));
            for spec in specs {
                device_param_names.push(spec.params.iter().map(|(name, _)| name.clone()).collect());
                ops.push(Op::InsertDevice {
                    track_id,
                    slot_index,
                    device: DeviceDefinition {
                        id: ids::deterministic_id(&format!("drum-gen:fx-{}:{label}", spec.family)),
                        name: spec.name.to_owned(),
                        kind: DeviceKind::InternalEffect,
                        bypassed: false,
                        params: spec
                            .params
                            .into_iter()
                            .map(|(name, value)| yeban_model::ParameterValue {
                                name,
                                value,
                                unit: None,
                            })
                            .collect(),
                        latency_samples: 0,
                        plugin: None,
                    },
                });
                slot_index += 1;
            }
        }
    }

    // 逐件链：预置 `lane_chains` 段 → 整表写入目标轨的 `lane_chains`
    // （配方与 UI 路径共用一份；身份按本路径的确定性纪律派生）。
    // 既有轨已有用户逐件链时**不覆盖**，计划文本如实说明（用户链优先）。
    let mut lane_note = "无逐件链（预置未带 lane_chains 段）".to_owned();
    if !preset.lane_chains.is_empty() {
        let existing_chains = existing_track
            .as_ref()
            .map_or_else(Vec::new, |track| track.lane_chains.clone());
        if existing_track.is_some() && !existing_chains.is_empty() {
            lane_note = "逐件链：目标轨已有用户逐件链，未覆盖".to_owned();
        } else {
            let lane_chains: Vec<yeban_model::LaneChainDef> = preset
                .lane_chains
                .iter()
                .map(|chain| yeban_model::LaneChainDef {
                    keys: chain.keys.clone(),
                    name: chain.name.clone(),
                    devices: yeban_theory::drum_lane_device_specs(chain)
                        .into_iter()
                        .map(|spec| DeviceDefinition {
                            id: ids::deterministic_id(&format!(
                                "drum-gen:lane-{}-{}:{label}",
                                chain.name, spec.family
                            )),
                            name: spec.name.to_owned(),
                            kind: DeviceKind::InternalEffect,
                            bypassed: false,
                            params: spec
                                .params
                                .into_iter()
                                .map(|(name, value)| yeban_model::ParameterValue {
                                    name,
                                    value,
                                    unit: None,
                                })
                                .collect(),
                            latency_samples: 0,
                            plugin: None,
                        })
                        .collect(),
                    pan: chain.pan,
                    gain_db: chain.gain_db,
                })
                .collect();
            let groups: Vec<String> = lane_chains
                .iter()
                .map(|chain| format!("{} {:?}", chain.name, chain.keys))
                .collect();
            lane_note = format!("逐件链：{}", groups.join("、"));
            ops.push(Op::SetTrackLaneChains {
                track_id,
                old_lane_chains: existing_chains,
                new_lane_chains: lane_chains,
            });
            // ⭐ 逐件＋侧链期 4：预置的侧链声明落成同轨 lane 级侧链边
            // （key = key 键组所在 lane 的链前信号，目的 = 本组）。
            // 重复生成进已有轨时同端点边已存在则跳过（⛔ 不叠加重复边）。
            for chain in preset.lane_chains.iter() {
                let Some(sidechain) = &chain.sidechain else {
                    continue;
                };
                let (Some(&source_key), Some(&dest_key)) =
                    (sidechain.key_keys.first(), chain.keys.first())
                else {
                    continue;
                };
                let already = project.routing_graph.edges.values().any(|edge| {
                    edge.kind == yeban_model::RoutingKind::Sidechain
                        && edge.source_node == track_id
                        && edge.destination_node == track_id
                        && edge.source_lane == Some(source_key)
                        && edge.dest_lane == Some(dest_key)
                });
                if already {
                    continue;
                }
                ops.push(Op::ConnectRouting {
                    edge: yeban_model::RoutingEdge {
                        id: ids::deterministic_id(&format!(
                            "drum-gen:sidechain-edge:{label}:{}",
                            chain.name
                        )),
                        source_node: track_id,
                        destination_node: track_id,
                        kind: yeban_model::RoutingKind::Sidechain,
                        gain_db: None,
                        source_lane: Some(source_key),
                        dest_lane: Some(dest_key),
                    },
                });
            }
        }
    }

    // 自动化：预置 `automation` 段 → 逐段一条 `Op::SetAutomationLane`
    // （整表写入，与 UI 路径同一落法；点 tick 按片段摆放起点
    // `start_tick` 平移）。器件参数在上面攒齐的最终器件表上按名换算
    // 落点；换算不到 ⇒ 响亮拒绝（不许静默丢段）。既有轨已有该目标
    // 的用户泳道 ⇒ 跳过该段并在计划文本里如实说明（用户自动化优先，
    // 与逐件链不覆盖同一口径）。
    let mut auto_note = "无自动化（预置未带 automation 段）".to_owned();
    if !preset.automation.is_empty() {
        let mut landed: Vec<String> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();
        for (seg_index, segment) in preset.automation.iter().enumerate() {
            let Some(landing) = segment.landing(&device_param_names) else {
                return Err(Fault::domain(
                    ErrorCode::InvalidParameterRange,
                    format!(
                        "风格 `{style}` 的自动化目标 `{}` 在生成后的鼓轨上找不到落点（目标参数不在轨上器件中）",
                        segment.target.describe()
                    ),
                ));
            };
            let auto_target = match landing {
                yeban_theory::DrumAutomationLanding::TrackVolume => {
                    yeban_model::AutomationTarget::TrackVolume { track_id }
                }
                yeban_theory::DrumAutomationLanding::TrackPan => {
                    yeban_model::AutomationTarget::TrackPan { track_id }
                }
                yeban_theory::DrumAutomationLanding::DeviceParam {
                    slot_index,
                    param_index,
                } => yeban_model::AutomationTarget::DeviceParam {
                    track_id,
                    slot_index,
                    param_index,
                },
            };
            if existing_track
                .as_ref()
                .is_some_and(|track| track.automation_lanes.contains_key(&auto_target))
            {
                skipped.push(segment.target.describe());
                continue;
            }
            let curve = drum_automation_curve(segment.curve);
            let points: std::collections::BTreeMap<
                yeban_model::EntityId,
                yeban_model::AutomationPoint,
            > = segment
                .points
                .iter()
                .map(|point| {
                    let tick = start_tick + point.tick;
                    let id = ids::deterministic_id(&format!(
                        "drum-gen:auto-point:{label}:{seg_index}:{tick}"
                    ));
                    (
                        id,
                        yeban_model::AutomationPoint {
                            id,
                            tick,
                            value: point.value,
                            curve,
                        },
                    )
                })
                .collect();
            ops.push(Op::SetAutomationLane {
                target: auto_target,
                old_lane: None,
                new_lane: yeban_model::AutomationLane {
                    target: auto_target,
                    points,
                    read_enabled: true,
                    write_mode: yeban_model::AutomationWriteMode::Off,
                    domain: None,
                },
            });
            landed.push(format!(
                "{}（{} 点）",
                segment.target.describe(),
                segment.points.len()
            ));
        }
        auto_note = match (landed.is_empty(), skipped.is_empty()) {
            (false, true) => format!("自动化：{}", landed.join("、")),
            (false, false) => format!(
                "自动化：{}；跳过（目标轨已有该目标的用户泳道）：{}",
                landed.join("、"),
                skipped.join("、")
            ),
            (true, _) => format!(
                "自动化：全部跳过（目标轨已有该目标的用户泳道）：{}",
                skipped.join("、")
            ),
        };
    }

    // 生成音符列 ⇒ MIDI 片段 + 摆放。
    let generated = yeban_theory::generate_drum_pattern_for_role(
        &preset,
        &yeban_theory::DrumGenParams {
            complexity,
            intensity,
            swing_permille: swing,
            seed,
            bars,
            fill,
        },
        role,
    )
    .map_err(|error| {
        Fault::domain(
            ErrorCode::InvalidParameterRange,
            format!("鼓型生成失败: {error}"),
        )
    })?;
    if generated.is_empty() {
        return Err(Fault::domain(
            ErrorCode::InvalidParameterRange,
            format!("风格 `{style}` 的 {role_name} 在当前参数下生成不出任何鼓点"),
        ));
    }
    let mut notes = std::collections::BTreeMap::new();
    for (index, note) in generated.iter().enumerate() {
        let id = ids::deterministic_id(&format!("drum-gen:note:{label}:{index}"));
        let midi = yeban_model::MidiNote {
            velocity: note.velocity,
            // 逐拍音高（T-DRUM-15）：偏移换算成恒定弯音曲线承载
            // （起点 0 tick、半音 × 100 音分）；无音高 ⇒ 空曲线
            // ⇒ 音符与引入本功能前逐字段一致（与 app 桥同一口径）。
            pitch_bend_curve: if note.pitch_semitones == 0 {
                Vec::new()
            } else {
                vec![(0, i16::from(note.pitch_semitones) * 100)]
            },
            ..yeban_model::MidiNote::new(id, note.tick, note.gm_key, note.duration_ticks)
        };
        notes.insert(id, midi);
    }
    let clip_id = ids::deterministic_id(&format!("drum-gen:clip:{label}"));
    ops.push(Op::AddClip {
        clip: yeban_model::ClipPoolEntry {
            id: clip_id,
            name: format!("{} Drums", preset.name),
            content: ClipContent::Midi { notes },
        },
    });
    ops.push(Op::AddClipPlacement {
        track_id,
        placement: yeban_model::ClipPlacement {
            id: ids::deterministic_id(&format!("drum-gen:placement:{label}")),
            clip_id,
            start_tick,
            duration_ticks: u64::from(bars) * yeban_theory::TICKS_PER_BAR,
            loop_config: yeban_model::LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    });

    let mut drafted = propose_draft(
        domain,
        project,
        kinds::GENERATE_DRUM_PATTERN,
        format!("生成鼓型：{} → 音轨 {track_id}", preset.name),
        format!(
            "generate_drum_pattern {style} loop={role_name} seed={seed} complexity={complexity} intensity={intensity} swing={swing_resolved} bars={bars} fill={fill} notes={}；{kit_note}；{fx_note}；{bus_note}；{lane_note}；{auto_note}",
            generated.len(),
        ),
        ops,
        call,
    )?;
    // T-FIX-1050：新建鼓轨/鼓总线的确定性 id 直接进回执，调用方不必再按
    // 名字在 tracks 里猜哪条是 MIDI 鼓轨、哪条是 AuxReturn。
    if let Plan::Propose { clip_receipt, .. } = &mut drafted {
        *clip_receipt = Some(serde_json::json!({
            "trackId": track_id.to_canonical_string(),
            "trackCreated": requested_track.is_none(),
            "busTrackId": created_bus_track.map(|id| id.to_canonical_string()),
            "clipId": clip_id.to_canonical_string(),
            "placementId": ids::deterministic_id(&format!("drum-gen:placement:{label}")).to_canonical_string(),
        }));
    }
    Ok(drafted)
}

/// `yeban_list_presets`（只读；不要求活跃工程）。
///
/// `kind` 缺省 `all`；`instrument` 可选（乐器 slug 过滤）。
fn plan_list_presets(call: &ToolCall) -> Result<Plan, Fault> {
    let kind = arg_str(call, "kind").unwrap_or("all");
    if !matches!(kind, "system" | "user" | "all") {
        return Err(Fault::domain(
            ErrorCode::InvalidParameterRange,
            format!("`kind` 只认 system/user/all，实际收到 `{kind}`"),
        ));
    }
    let instrument = arg_str(call, "instrument");
    Ok(Plan::Query {
        data: preset::list_presets_json(kind, instrument),
    })
}

/// `yeban_apply_preset`（提案路径；`autoMerge: true` 可一次调用落 main）。
///
/// 跳过的发送 / 宏不静默丢弃：写进提案描述（提案摘要随响应回传）。
fn plan_apply_preset(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let preset_id = arg_str(call, "presetId").ok_or_else(|| {
        Fault::domain(ErrorCode::InvalidParameterRange, "`presetId` 必须是字符串")
    })?;
    let preset = preset::resolve_preset(&domain.embedded_presets, preset_id)?;
    let categories = preset::parse_categories(call.arguments.get("categories"))?;
    // T-FIX-2003912：trackId / presetId / categories 的纯校验先于 NO_ACTIVE_PROJECT，
    // 无工程时坏 preset 先报自己的参数错误（成功路径语义不变）。
    let project = require_active(domain)?;
    // ⭐ T-FIX-563：便捷寻址 —— `trackId` / `trackName` / `trackIndex` 三选一
    // （可并存，并存必须指向同一条轨）。解析放在纯校验之后，保住 2003912 的报错顺序。
    let track_ref = name_refs::resolve_track_required(project, &call.arguments)?;
    let track_id = track_ref.id;
    // T-FIX-661：套用期就判 SFZ 独占组与逐件链的冲突，⛔ 不把不兼容状态留到
    // render_master 才整体失败。有效链口径与 build_apply_ops 一致：目标轨已有
    // 用户逐件链则预置不覆盖，否则用预置自带的 lane_chains。
    let effective_chains = project
        .tracks
        .get(&track_id)
        .filter(|track| !track.lane_chains.is_empty())
        .map_or_else(Vec::new, |track| track.lane_chains.clone());
    if !effective_chains.is_empty()
        && categories.contains(&"instrument")
        && let Some(reason) = preset::choke_lane_conflict(&preset.instrument_sfz, &effective_chains)
    {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("预制 {preset_id} 与音轨 {track_id} 的逐件链不兼容：{reason}"),
            serde_json::json!({
                "reason": "laneChokeConflict",
                "presetId": preset_id,
                "trackId": track_id.to_canonical_string(),
                "detail": reason,
                "hint": "换用没有 lane_chains 的轨，或换不带 off_by/group 独占组的预设；要保留 choke 就把同组键放进同一条 lane 链。",
            }),
        ));
    }
    let plan = preset::build_apply_ops(project, &track_id, &preset, &categories)?;
    let mut description = format!(
        "应用预制 {preset_id} → 音轨 {track_id}（类别：{}）",
        plan.categories.join(", ")
    );
    if !plan.sends_skipped.is_empty() {
        description.push_str(&format!(
            "；跳过的发送（目标 Aux 不存在）：{}",
            plan.sends_skipped.join(", ")
        ));
    }
    if plan.macros_skipped > 0 {
        description.push_str(&format!(
            "；跳过的宏（超出当前宏位数）：{} 个",
            plan.macros_skipped
        ));
    }
    // ⭐ 预制 `cc` 段（初始 CC）：与 `yeban_load_sfz.initialCc` 同一语义 ——
    // 域校验已在预制解析期由 `Preset::validate` 用共享实现把过关；这里在
    // 本次应用含乐器类别时，按**同一条登记构造**（`plan_sfz_registration`）
    // 备好装载，`apply` 落地提案后登记进会话 registry 并播种（生效种子表
    // 随回执 `initialCcSeeded` 回报）。不含乐器类别 ⇒ 不播种（如实写进描述）。
    let applies_instrument = plan
        .categories
        .iter()
        .any(|category| category.as_str() == "instrument");
    let instrument_status =
        applies_instrument.then(|| preset::sample_status(&preset.instrument_sfz));
    if let Some(status) = &instrument_status {
        let declared = status["declaredSampleCount"].as_u64().unwrap_or(0);
        let present = status["presentSampleCount"].as_u64().unwrap_or(0);
        let parse_error = !status["parseError"].is_null();
        // T-FIX-1154: 全缺失（声明 > 0 且 present = 0）或 SFZ 解析失败时，
        // ⛔ 不得先建一个“可合并”的采样器绑定提案再只报 warning。那会让回执
        // 看起来像套用成功，而这条轨永远不会发声。部分缺失仍走 warning 路径。
        if instrument_status.is_some() && (parse_error || (declared > 0 && present == 0)) {
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                format!(
                    "预制 `{preset_id}` 的乐器样本不可用（present={present}, declared={declared}{}），拒绝创建可合并的采样器提案；先安装样本包再重试",
                    if parse_error {
                        ", SFZ 解析失败"
                    } else {
                        ""
                    }
                ),
                serde_json::json!({
                    "reason": "presetSamplesMissing",
                    "presetId": preset_id,
                    "trackId": track_id.to_canonical_string(),
                    "instrumentSfz": preset.instrument_sfz,
                    "declaredSampleCount": status["declaredSampleCount"].clone(),
                    "presentSampleCount": status["presentSampleCount"].clone(),
                    "missingSampleCount": status["missingSampleCount"].clone(),
                    "missingSampleExamples": status["missingSampleExamples"].clone(),
                    "parseError": status["parseError"].clone(),
                    "proposalCreated": false,
                    "nextStep": {
                        "action": "先安装该预制声明的样本包，再用 yeban_list_presets 复核 sampleStatus（present 必须大于 0）后重试 apply_preset",
                        "tool": "yeban_list_presets",
                        "arguments": {"kind": "system"}
                    }
                }),
            ));
        }
    }
    let seed_load = if preset.cc.is_empty() {
        None
    } else if !applies_instrument {
        description.push_str("；预制带初始 CC，但本次未应用乐器类别 ⇒ 不播种");
        None
    } else {
        let mut arguments = serde_json::Map::new();
        arguments.insert(
            "path".to_owned(),
            Value::from(preset.instrument_sfz.clone()),
        );
        let load = plan_sfz_registration(domain, &arguments, &preset.cc)?;
        description.push_str(&format!(
            "；初始 CC 播种（生效值以登记为准）：{}",
            sfz::initial_cc_value(&load.initial_cc)
        ));
        Some(Box::new(load))
    };
    let mut drafted = propose_draft(
        domain,
        project,
        kinds::PRESET,
        description,
        format!("apply_preset {track_id} {preset_id}"),
        plan.ops,
        call,
    )?;
    // ⭐ T-FIX-660：套用即绑定乐器的预制时，样本缺失必须在**套用回执**里响亮可见。
    // 走既有顶层 `samplerWarnings[]`（与 T-FIX-48 的缺样本预检同一承载面）：
    // 与“成功但点名”的既有语义一致，预制的设备/路由/宏仍然可用；⛔ 不新造 warning
    // code、不改广播名册，也不让一次套用被样本部署状态卡死。
    if let Some(status) = &instrument_status
        && preset::requires_sample_pack(status)
        && let Plan::Propose {
            sampler_warnings, ..
        } = &mut drafted
    {
        let missing = status["missingSampleCount"].as_u64().unwrap_or(0);
        sampler_warnings.push(embed_samples::MissingSample {
            track_id: track_id.to_canonical_string(),
            binding: preset.instrument_sfz.clone(),
            sample: None,
            reason: "sample_missing",
            detail: format!(
                "preset `{preset_id}` 的乐器样本缺失: missingSampleCount = {missing}, \
                         declaredSampleCount = {}, presentSampleCount = {}, sfz = {}; \
                         设备链/路由已套用，但这条轨当前不会发声。装好样本包后无需重套预制。",
                status["declaredSampleCount"], status["presentSampleCount"], preset.instrument_sfz,
            ),
        });
    }
    if let Plan::Propose { sfz_load, .. } = &mut drafted {
        *sfz_load = seed_load;
    }
    // ⭐ T-FIX-563：名字/序号解析的回显随计划带到响应（`data.resolvedIds`）。
    if let Plan::Propose {
        resolved_ids: slot, ..
    } = &mut drafted
    {
        *slot = track_ref.echo_value();
    }
    Ok(drafted)
}

/// `yeban_save_preset`（写用户库，不改工程；`plan` 只构造校验好的预制，`apply`
/// 才写盘，因此 `dryRun` 一个字节都不写 —— 不走 `Plan::Query`，因为 `plan` 阶段
/// 写盘违反“plan 只读、dryRun 短路”纪律）。
///
/// 名重复时响亮拒绝（`overwrite: true` 才覆盖同一标识的文件）。
fn plan_save_preset(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let track_id = arg_id(call, "trackId")?;
    let name = arg_str(call, "name")
        .ok_or_else(|| Fault::domain(ErrorCode::InvalidParameterRange, "`name` 必须是字符串"))?;
    let scope = match arg_str(call, "scope").unwrap_or("instrument") {
        "instrument" => yeban_model::preset::PresetScope::Instrument,
        "track" => yeban_model::preset::PresetScope::Track,
        other => {
            return Err(Fault::domain(
                ErrorCode::InvalidParameterRange,
                format!("`scope` 只认 instrument/track，实际收到 `{other}`"),
            ));
        }
    };
    let overwrite = arg_bool(call, "overwrite", false);
    let (mut preset, path, overwritten) =
        preset::build_save_preset(project, &track_id, name, scope, overwrite)?;
    // ⭐ 初始 CC 捕获：轨状态本身不带 CC —— 若本会话登记过这条轨所绑文件
    // 的装载、且那份装载带 `initialCc`，把初始 CC 抄进预制的 `cc` 段，
    // 此后 `apply_preset` 能重播同一份种子（存 / 用效果一致）。匹配按内容
    // 摘要（与 registry 的内容寻址同一把尺）；文件读不到 / 从未装载过 ⇒
    // 预制不带 `cc` 段（与改前逐字一致），不因此让另存失败。
    {
        let mut arguments = serde_json::Map::new();
        arguments.insert(
            "path".to_owned(),
            Value::from(preset.instrument_sfz.clone()),
        );
        let project_dir = domain
            .active_path()
            .and_then(|path| path.parent().map(Path::to_path_buf));
        if let Ok((resolved, _)) = sfz::parse_load_arguments(&arguments, project_dir.as_deref())
            && let Ok(bytes) = store::read_bounded(&resolved, 16 * 1024 * 1024, "SFZ 文件")
        {
            let digest = AssetHash::of_bytes(&bytes).as_str().to_owned();
            if let Some(load) = domain.sfz_instrument_by_digest(&digest)
                && !load.initial_cc.is_empty()
            {
                preset.cc = load.initial_cc.clone();
            }
        }
    }
    Ok(Plan::SavePreset {
        preset: Box::new(preset),
        path,
        overwritten,
        track_id,
    })
}

/// `yeban_preset_bypass`（提案路径；`autoMerge: true` 可一次调用落 main）。
///
/// `bypassed = true`：恢复 `previous` 快照，只旁通处理、不换乐器；
/// `bypassed = false`：按当前 `preset_id` 重新应用该预制；预制带 `cc` 段时
/// 与 [`plan_apply_preset`] 同口径重播初始 CC 种子（initialCc 合入留项 ——
/// 此前取消旁通只重应用设备/发送/宏/绑定，CC 种子停留在旁通前的登记上）。
fn plan_preset_bypass(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let track_id = arg_id(call, "trackId")?;
    let bypassed = call
        .arguments
        .get("bypassed")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            Fault::domain(ErrorCode::InvalidParameterRange, "`bypassed` 必须是布尔值")
        })?;
    let (ops, sends_skipped, macros_skipped) =
        preset::build_bypass_ops(project, &track_id, bypassed, &domain.embedded_presets)?;
    let mut description = if bypassed {
        format!("旁通预制处理：音轨 {track_id}（恢复应用前快照，含乐器绑定）")
    } else {
        format!("取消预制旁通：音轨 {track_id}（按当前预制重新应用）")
    };
    if !sends_skipped.is_empty() {
        description.push_str(&format!(
            "；跳过的发送（目标 Aux 不存在）：{}",
            sends_skipped.join(", ")
        ));
    }
    if macros_skipped > 0 {
        description.push_str(&format!(
            "；跳过的宏（超出当前宏位数）：{macros_skipped} 个"
        ));
    }
    // ⭐ 取消旁通重播初始 CC：`bypassed = false` 是全类别重新应用
    // （`build_bypass_ops` 内部走 `build_apply_ops`，含乐器类别），因此与
    // `plan_apply_preset` 走同一条登记构造（`plan_sfz_registration`）备好
    // 装载，提案落地后登记进会话 registry 并播种（回执 `initialCcSeeded`
    // 回报）。旁通方向不播种：它恢复应用前快照（含乐器绑定），种子表不归它管。
    let seed_load = if bypassed {
        None
    } else {
        let preset_id = project
            .tracks
            .get(&track_id)
            .and_then(|track| track.preset.as_deref())
            .and_then(|state| state.preset_id.clone());
        match preset_id {
            Some(id) => {
                let preset = preset::resolve_preset(&domain.embedded_presets, &id)?;
                if preset.cc.is_empty() {
                    None
                } else {
                    let mut arguments = serde_json::Map::new();
                    arguments.insert(
                        "path".to_owned(),
                        Value::from(preset.instrument_sfz.clone()),
                    );
                    let load = plan_sfz_registration(domain, &arguments, &preset.cc)?;
                    description.push_str(&format!(
                        "；取消旁通重播初始 CC 播种（生效值以登记为准）：{}",
                        sfz::initial_cc_value(&load.initial_cc)
                    ));
                    Some(Box::new(load))
                }
            }
            // `build_bypass_ops` 已先行校验：取消旁通时预制状态与当前预制
            // 标识必然在册，到不了这一支；防御性地不播种，不新造错误路径。
            None => None,
        }
    };
    let mut drafted = propose_draft(
        domain,
        project,
        kinds::PRESET,
        description,
        format!("preset_bypass {track_id} bypassed={bypassed}"),
        ops,
        call,
    )?;
    if let Plan::Propose { sfz_load, .. } = &mut drafted {
        *sfz_load = seed_load;
    }
    Ok(drafted)
}

/// `yeban_freeze_track`（冻结 S4）：冻结走既有烘焙渲染旁路，只提交一等状态
/// `Op::SetTrackFrozen`。重复冻结响亮拒绝并给出解冻这一步的修正路径。
fn plan_freeze_track(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let track_id = arg_id(call, "trackId")?;
    let track = project
        .track(&track_id)
        .map_err(|error| error::from_model("音轨查找", &error))?;
    let old_frozen = track.is_frozen();
    if old_frozen {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!("音轨 {track_id} 已冻结，不能重复冻结"),
            serde_json::json!({
                "reason": "alreadyFrozen",
                "trackId": track_id.to_canonical_string(),
                "hint": "call yeban_unfreeze_track first",
            }),
        ));
    }
    propose_draft(
        domain,
        project,
        kinds::FREEZE,
        format!("冻结音轨 {track_id}"),
        "冻结走既有烘焙渲染旁路；解冻恢复实时渲染".to_owned(),
        vec![Op::SetTrackFrozen {
            track_id,
            old_frozen,
            new_frozen: true,
        }],
        call,
    )
}

/// `yeban_unfreeze_track`（冻结 S4）：解冻恢复实时渲染，`frozen` 落盘归一回 `None`。
/// 对未冻结的轨解冻同样响亮拒绝并给出冻结这一步的修正路径。
fn plan_unfreeze_track(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let track_id = arg_id(call, "trackId")?;
    let track = project
        .track(&track_id)
        .map_err(|error| error::from_model("音轨查找", &error))?;
    let old_frozen = track.is_frozen();
    if !old_frozen {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!("音轨 {track_id} 未冻结，无需解冻"),
            serde_json::json!({
                "reason": "notFrozen",
                "trackId": track_id.to_canonical_string(),
                "hint": "call yeban_freeze_track first",
            }),
        ));
    }
    propose_draft(
        domain,
        project,
        kinds::FREEZE,
        format!("解冻音轨 {track_id}"),
        "解冻恢复实时渲染，frozen 落盘归一为 None".to_owned(),
        vec![Op::SetTrackFrozen {
            track_id,
            old_frozen,
            new_frozen: false,
        }],
        call,
    )
}

/// `arguments.includeOps`（缺省 `false`）—— 三个提案类工具共用的**响应形状**开关
/// `[BASELINE-006]`，见 [`crate::tools::INCLUDE_OPS_PARAM`]。
fn include_ops(call: &ToolCall) -> bool {
    arg_bool(call, crate::tools::INCLUDE_OPS_PARAM, false)
}

/// `yeban_render_master`。
///
/// **只读**：参数校验 + 从活跃工程构造渲染计划、执行渲染、编码容器字节。
/// 渲染产物只放在 [`Plan::RenderMaster`] 里，落盘是 `apply` 的事 ——
/// 因此 `dryRun` 拿到的是**实测**的帧数/字节数/SHA-256，且一个字节都不写盘。
fn plan_render_master(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let project_path = domain.active_path().ok_or_else(no_active_project)?;
    // `sampleRate` 可选：省略时回落工程采样率（audio_config.sample_rate 唯一来源）。
    let request = render::validate_with_sample_rate(&call.arguments, Some(project.sample_rate()))?;
    // 资产字节的唯一来源是会话 CAS 池（`assets/{sha256}`）；`Domain` 自己实现
    // `render::AssetStore`，因此渲染层不需要认识 `Domain` 的任何内部结构。
    let mut artifact = render::build(project, project_path, &request, domain.now_ms(), domain)
        .map_err(|fault| attach_render_pending(domain, fault))?;
    // ⭐ `ADR-0020`：逐轨贡献是 `1 + N` 次**额外**渲染（不是 `build` 的一部分），
    // 因此只在这里按需追加；缺省 `false` 时一位都不多渲染。
    if request.contributions {
        artifact.contributions = Some(
            render::track_contributions(
                project,
                project_path,
                &artifact,
                &request,
                domain.now_ms(),
                domain,
            )
            .map_err(|fault| attach_render_pending(domain, fault))?,
        );
    }
    Ok(Plan::RenderMaster {
        artifact: Box::new(artifact),
    })
}

/// `yeban_render_master_start`：只校验参数并算出成本预告；**不渲染、不落盘**。
///
/// 真正的后台启动在 [`apply_render_start`]；因此 `dryRun` 不启动线程。
fn plan_render_master_start(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    // 与同步 `plan_render_master` 同一份 `render::validate_with_sample_rate`
    //（`sampleRate` 可选、省略时回落工程采样率）：异步路径与同步路径的参数语义
    // 不可能漂移。输出路径护栏也在 `render::build` 里复用同一条，不在本层另写一套。
    let request = render::validate_with_sample_rate(&call.arguments, Some(project.sample_rate()))?;
    let contributions = render_task::ContributionsPlan::for_project(project, &request);
    Ok(Plan::RenderMasterStart {
        request: Box::new(request),
        contributions,
    })
}

/// `yeban_render_master_status`：按 `renderId` 找任务；未知 id 必须响亮失败。
fn plan_render_master_status(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let render_id = arg_str(call, "renderId").ok_or_else(|| {
        Fault::domain(
            ErrorCode::InvalidParameterRange,
            "yeban_render_master_status 需要非空字符串 renderId",
        )
    })?;
    if domain.render_tasks.get(render_id).is_none() {
        return Err(render_not_found(domain, render_id));
    }
    Ok(Plan::RenderMasterStatus {
        render_id: render_id.to_owned(),
    })
}

/// `yeban_merge_proposal`。
fn plan_merge(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    // 活跃工程前提先于参数/提案查找：没有工程时，merge 的语义是“没有可合并的工程”，
    // 不是“提案不存在”。否则恢复链会按 PROPOSAL_NOT_FOUND 指向只读的 list，
    // 而 list 在无工程时合法返回空列表，调用方永远绕不回来（T-FIX-1109）。
    require_active(domain)?;
    merge_plan(
        domain,
        arg_id(call, "proposalId")?,
        arg_str(call, "commitMessage").map(str::to_owned),
    )
}

/// 合并计划的**唯一**构造点：身份查找 + 缺省提交信息口径。
///
/// 工具面（[`plan_merge`]）与宿主面（[`apply_host_plan`] 的 `MergeProposal` 臂）共用它 ——
/// 缺省那句 `"merge proposal {proposal_id}"` 因此只有一处（`documented_arg_coverage.rs`
/// 的缺省轴钉的就是这一处）。
fn merge_plan(
    domain: &Domain,
    proposal_id: EntityId,
    commit_message: Option<String>,
) -> Result<Plan, Fault> {
    // 宿主面也走这里：无论工具还是抽屉，无工程都必须是 NO_ACTIVE_PROJECT。
    require_active(domain)?;
    let snapshot = domain
        .proposal(&proposal_id)
        .ok_or_else(|| proposal_not_found(domain, &proposal_id))?;
    Ok(Plan::Merge {
        proposal_id,
        commit_message: commit_message.unwrap_or_else(|| format!("merge proposal {proposal_id}")),
        snapshot: Box::new(snapshot.clone()),
    })
}

/// **提案分支的干跑形态**（T-FIX-259 盲听接线的提案来源读口）：
/// 把"合并这条提案**之后**的工程"算出来给调用方看，**一位都不改**真实状态。
///
/// ## 为什么走 [`Plan::project_after`] 而不是另写一份模拟
///
/// [`Plan::project_after`] 的 `Merge` 臂在**克隆体**上模拟（`simulate_merge`），
/// 与真做共用同一套施加机制 ⇒ "预览"与"真合并"**不可能**漂移 —— 盲听听到的分支
/// 与用户将来采纳的分支因此是同一个东西。⛔ 不在这里第二份实现 op 施加。
///
/// ## 边界
///
/// * **只读**：本函数不推进 `apply_revision`、不产生提交、不动提案记录
///   （`Plan::Merge` 只是构造出来做模拟的载体，从未被施加）。
/// * `Ok(None)` ＝ "工程内容不变"（[`Plan::project_after`] 的口径）：这条提案
///   模拟后与活跃工程相同 ⇒ 盲听没有可对比的第二分支，调用方按空态处理。
/// * 身份非法 / 提案不存在 → 逐字 [`Fault`]（与 [`plan_merge`] 同一张嘴）。
///
/// # Errors
///
/// [`plan_merge`] 的查找失败与 [`simulate_merge`] 的 op 施加冲突，都原样透出。
pub fn proposal_project_after(
    domain: &Domain,
    proposal_id: &str,
) -> Result<Option<YebanProjectV1>, Fault> {
    let id = parse_id(proposal_id, "proposalId")?;
    let plan = merge_plan(domain, id, None)?;
    plan.project_after(domain)
}

/// `yeban_reject_proposal`。
fn plan_reject(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    // 与 merge 同一条前提顺序：无工程 → NO_ACTIVE_PROJECT，再谈 proposalId。
    require_active(domain)?;
    reject_plan(
        domain,
        arg_id(call, "proposalId")?,
        arg_str(call, "reason").map(str::to_owned),
    )
}

/// 拒绝计划的**唯一**构造点（缺省原因口径同样只在这里）。
fn reject_plan(
    domain: &Domain,
    proposal_id: EntityId,
    reason: Option<String>,
) -> Result<Plan, Fault> {
    // 宿主放弃也走这里，前提与工具面相同。
    require_active(domain)?;
    // ⭐ T-FIX-1104：`reason` 的契约是非空（tools.rs 的参数说明逐字写着），
    // 但此前只有 `None` 会走缺省文本，空串 / 纯空白原样进 `Plan::Reject` 并
    // 被归档成一条空 resolution ⇒ 用户看到"已拒绝"却不知道为什么。
    // 缺失（`None`）仍保留既有缺省行为；只有在场的空/空白值才响亮拒绝。
    if reason
        .as_deref()
        .is_some_and(|value| value.trim().is_empty())
    {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            "`reason` 必须是非空原因（空串或纯空白都不允许）".to_owned(),
            serde_json::json!({
                "reason": "parameterMustBeNonEmpty",
                "parameter": "reason",
                "expected": "non-empty string",
            }),
        ));
    }
    let snapshot = domain
        .proposal(&proposal_id)
        .ok_or_else(|| proposal_not_found(domain, &proposal_id))?;
    Ok(Plan::Reject {
        proposal_id,
        reason: reason.unwrap_or_else(|| String::from("(未提供原因)")),
        snapshot: Box::new(snapshot.clone()),
    })
}

/// 宿主字符串身份 → `(身份, 记录)`（**只读**；供 `apply_host_action` 的 op 名单预读）。
///
/// 解析走 [`parse_id`]、查找与"找不到"的载荷走 [`proposal_not_found`] —— 两者都是
/// 工具面在用的那两个函数，界面上因此不可能出现"工具说不存在、按钮却说成功"。
fn proposal_for_host(domain: &Domain, proposal_id: &str) -> Result<(EntityId, Proposal), Fault> {
    // 宿主的预览 / op 预读 / 施加三处都先走这里；无工程必须与工具面同一句
    // NO_ACTIVE_PROJECT，不能先掉进“提案不存在”的只读恢复链。
    require_active(domain)?;
    let id = parse_id(proposal_id, "proposalId")?;
    let snapshot = domain
        .proposal(&id)
        .ok_or_else(|| proposal_not_found(domain, &id))?;
    Ok((id, snapshot.clone()))
}

/// `PROPOSAL_NOT_FOUND` 的载荷（带上已知提案，便于调用方自纠）。
///
/// ⭐ `#177` 坑⑥'：这句注释此前**在撒谎** —— `data` 只有 `{proposalId}`，
/// 而它承诺的是"带上已知提案"。现在兑现：`knownProposals` 是**未合并**提案的
/// 摘要（与 `yeban_list_proposals` 的 `proposals[]` 同一份 `Proposal::summary()`，
/// 顺序同 (createdAt, proposalId)），外加 `knownCount` / `listTool` 与
/// `reason: "proposalNotFound"`。提案表就在本层（`Domain::proposals`，打开时已从容器恢复），
/// 本层直接可达 ⇒ 不需要改注释的诚实版本（没有出现"不可达"的情形）。
fn proposal_not_found(domain: &Domain, id: &EntityId) -> Fault {
    let mut open: Vec<&Proposal> = domain
        .proposal_ids()
        .into_iter()
        .filter_map(|known| domain.proposal(&known))
        .filter(|record| record.status == ProposalStatus::Open)
        .collect();
    open.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    let known: Vec<Value> = open.iter().map(|record| record.summary()).collect();
    let known_count = known.len();
    Fault::domain_with_data(
        ErrorCode::ProposalNotFound,
        format!(
            "提案不存在: {id}（当前有 {known_count} 个未合并的提案，见 knownProposals / yeban_list_proposals）"
        ),
        serde_json::json!({
            "reason": "proposalNotFound",
            "proposalId": id.to_canonical_string(),
            "knownProposals": known,
            "knownCount": known_count,
            "listTool": "yeban_list_proposals",
        }),
    )
}

// ---------------------------------------------------------------------------
// ADR-0001 D46 的三类扩展能力的 plan（只读）
// ---------------------------------------------------------------------------

/// `yeban_edit_automation` [ADR-0001 **D46** 第 1 类能力]。
///
/// 读的一半走**唯一求值入口**（`automation_value_at`），写的一半走
/// [`Op::SetAutomationPoint`]；两者都在 [`automation::plan`] 里完成（因此 `dryRun`
/// 拿到的是**同一份**规划数据）。
fn plan_edit_automation(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    // ⭐ T-FIX-563：便捷寻址 —— `trackId` / `trackName` / `trackIndex` 三选一
    // （可并存，并存必须指向同一条轨）；`trackId` 不再必填。解析出的身份随
    // `AutomationEdit.resolved_ids` 带到响应（`data.resolvedIds`）。
    let track_ref = name_refs::resolve_track_required(project, &call.arguments)?;
    let track_id = track_ref.id;
    let mut edit = automation::plan(project, &call.arguments, track_id)?;
    edit.resolved_ids = track_ref.echo_value();
    Ok(Plan::EditAutomation {
        edit: Box::new(edit),
    })
}

/// `yeban_query_engine_state` [ADR-0001 **D46** 第 2 类能力]（**只读**）。
///
/// 三份状态的来源见 [`engine_state`] 的模块文档：采样率读工程、走带读
/// `SessionRuntimeState`、缓冲读宿主注入的镜像。本函数**不**碰文件系统、**不**改状态。
///
/// 可选的 `since` 是**读数游标**（客户端上一个见过的 `readingsRevision`）：给了它，
/// 响应里就多一段 `readingsStream`（只含游标之后注入的读数）。缺省 ⇒ 形状不变。
///
/// ⭐ `#177` 坑⑪：`session.undoCursor` 之前取 `undo_state().undone()`（**已撤销**步数），
/// 而 `yeban_undo` 响应给的是 `before.undoable`（**还能撤销**步数）⇒ 同一会话读到
/// `0` 与 `1` 两个不同的数。现在两处都取**同一个**函数
/// （[`Domain::undo_display`] 的 `undoable`）⇒ 游标口径 = "已应用的 op 数"（从根算起
/// 的位置），它**等于**还能撤销的步数（每次提交一条 op）。判据见 `tests/trap_177.rs`。
fn plan_query_engine_state(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let track_id = match call.arguments.get("trackId") {
        Some(_) => Some(arg_id(call, "trackId")?),
        None => None,
    };
    let since = arg_u64(call, "since")?;
    let undo_display = domain.undo_display();
    let data = engine_state::snapshot(
        project,
        engine_state::SessionInputs {
            session: domain.session(),
            undo: &undo_display,
            undo_cursor: undo_display.undoable,
            history: &domain.graph().history_stats(),
        },
        engine_state::HostReadings {
            mirror: domain.engine_readings(),
            scene_launches_applied: domain.scene_launches_applied(),
            pdc: domain.pdc_readings(),
        },
        track_id,
        engine_state::ReadingsCursor {
            revision: domain.readings_revision(),
            tail: domain.readings_tail(),
            since,
        },
    )?;
    Ok(Plan::EngineState { data })
}

/// `yeban_launch_scene`（`#290`）：解析场景 + 检查宿主口 + 组一条待排队请求。
///
/// ## 为什么这不是“只读”
///
/// 它不改工程文档（[`Plan::mutates_project`] = `false`），但**真的会改变会话/引擎
/// 运行态**：`apply` 把请求放进宿主队列，宿主下一次心跳会把它送进引擎的
/// `EngineRuntime::queue_scene_launch`。因此 `ToolSpec` 按最坏情况声明
/// `SideEffect::ProjectState`（`dryRun` 必须短路），而 `apply_revision` **不**推进
/// （界面没有可重投影的东西）。
///
/// ## 形态 B 的响亮拒绝
///
/// 独立 stdio 进程没有引擎，也永远没人调用 [`Domain::attach_scene_launch_host`]
/// ⇒ 这里返回 `CONFLICT` + `reason:"engineUnavailable"`，⛔ **不**返回
/// `success` + `engine:null`（那会静默成功）。
fn plan_launch_scene(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let scene_id_text = arg_str(call, "sceneId").ok_or_else(|| {
        Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            "`sceneId` 必填（26 字符 ULID）",
            serde_json::json!({
                "reason": "sceneIdRequired",
                "hint": "用 yeban_query_project 的 entities[] 读 kind == \"scene\" 的 id",
            }),
        )
    })?;
    let resolved = scene_launch::resolve(project, scene_id_text)?;
    if !domain.scene_launch_host_attached() {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            "本形态没有引擎：独立 stdio 进程（形态 B）不托管 yeban-engine，\
             yeban_launch_scene 无法启动场景。",
            serde_json::json!({
                "reason": "engineUnavailable",
                "form": "stdio",
                "hostAttached": false,
                "hint": "请在形态 A（yeban-app 的进程内控制面）里调用；\
                         本 crate 的依赖图里没有 yeban-engine（见 check_mcp_dependency_direction.py 的 FORBIDDEN）",
            }),
        ));
    }
    if domain.pending_scene_launch_count() >= scene_launch::MAX_PENDING_SCENE_LAUNCHES {
        return Err(Fault::domain_with_data(
            ErrorCode::Busy,
            format!(
                "场景启动队列已满（容量 {} 条）：宿主还没有取走上一批请求",
                scene_launch::MAX_PENDING_SCENE_LAUNCHES
            ),
            serde_json::json!({
                "reason": "sceneLaunchQueueFull",
                "capacity": scene_launch::MAX_PENDING_SCENE_LAUNCHES,
                "pending": domain.pending_scene_launch_count(),
            }),
        ));
    }
    let data = resolved.data(false);
    Ok(Plan::LaunchScene {
        request: resolved.request,
        data,
    })
}

/// `yeban_list_proposals` `[#176]`（**只读**）。
///
/// ## 它解决的是哪一个坑
///
/// `#174` 的外部 agent 试跑：`yeban_edit_notes` 只回一次 `proposalId`，之后
/// **没有任何工具能列出未合并的提案**（`grep -rn "list_proposals"` = 0）⇒
/// 调用方一旦漏读响应，提案就永久成孤儿。这里把它变成**可发现**的读面。
///
/// ## 三条口径
///
/// 1. **只列未合并的**（`status == open`）：`merged` / `rejected` 都不算
///    "还需要 merge"，把它们混进来会让"合并后列表变空"这条读数变成假话；
/// 2. **没有提案是正常状态**：`proposals: []` + 一句 `note`，⛔ 不报错
///    （空列表也是答案；"没有活跃工程"同样返回空列表 —— 提案本来就不存在）；
/// 3. **顺序 = (createdAt, proposalId) 升序**：`createdAt` 由注入时钟给，
///    同毫秒时用 `proposalId`（ULID，字典序 = 创建序）打破平局 ⇒ 读数稳定。
///
/// ⭐ **跨进程恢复已落地**（T-FIX-43）：未合并提案随工程容器落盘
/// （`proposals.json` 段），打开时恢复进 [`Domain::proposals`] —— 本工具
/// 读到的就是恢复后的集合。这条口径写在工具描述里，判据
/// `tests/props_176.rs` 把描述钉成如实读数；恢复行为本身由
/// `unmerged_proposal_survives_save_and_reopen_and_merges` 等判据钉住。
/// 已合并 / 已拒绝的记录仍只住在会话内（它们的事实由 `history.dag`
/// 的合并提交承担），不在恢复面里。
/// `yeban_audition_proposal`：对未合并提案做 **dryRun 试听**。
///
/// 提案分支用 [`proposal_project_after`] 在克隆体上模拟（与真 merge 同一套
/// `simulate_merge`，⛔ 不另写一份 op 施加），随后复用
/// [`render::build`] 的**同一条**渲染路径把前 `seconds` 秒渲染成 24-bit WAV。
/// 渲染产物只在 `RenderArtifact.bytes` 里，`apply` 不写盘 ⇒ 工程、提案记录、
/// 提交图谱一位都不动。
fn plan_audition_proposal(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    require_active(domain)?;
    let proposal_id = arg_str(call, "proposalId").ok_or_else(|| {
        Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            "yeban_audition_proposal 需要非空字符串 proposalId",
            serde_json::json!({
                "field": "proposalId",
                "reason": "missingProposalId",
                "hint": "先用 yeban_list_proposals 取 proposals[].proposalId",
            }),
        )
    })?;
    let id = parse_id(proposal_id, "proposalId")?;
    let record = domain
        .proposal(&id)
        .ok_or_else(|| proposal_not_found(domain, &id))?;
    if record.status != ProposalStatus::Open {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!(
                "提案 {id} 状态是 {:?}，只有未合并（open）的提案可以试听",
                record.status
            ),
            serde_json::json!({
                "proposalId": id.to_canonical_string(),
                "status": format!("{:?}", record.status),
                "reason": "proposalNotOpen",
            }),
        ));
    }
    let summary = record.summary();
    let seconds = match call.arguments.get("seconds") {
        None => 10.0_f64,
        Some(Value::Number(number)) => number.as_f64().ok_or_else(|| {
            Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                "seconds 必须是有限数字",
                serde_json::json!({ "field": "seconds", "reason": "invalidSeconds" }),
            )
        })?,
        Some(other) => {
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                "seconds 必须是数字",
                serde_json::json!({
                    "field": "seconds",
                    "received": other.clone(),
                    "reason": "invalidSeconds",
                }),
            ));
        }
    };
    if !seconds.is_finite() || seconds <= 0.0 || seconds > 30.0 {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("seconds = {seconds} 越界：必须满足 0 < seconds <= 30"),
            serde_json::json!({
                "field": "seconds",
                "min": 0,
                "max": 30,
                "reason": "secondsOutOfRange",
            }),
        ));
    }
    let project_path = domain.active_path().ok_or_else(no_active_project)?;
    let after = proposal_project_after(domain, proposal_id)?.ok_or_else(|| {
        Fault::domain_with_data(
            ErrorCode::Conflict,
            format!("提案 {id} 模拟合并后与当前工程逐字节相同，没有可试听的第二分支"),
            serde_json::json!({
                "proposalId": id.to_canonical_string(),
                "reason": "auditionNoDifference",
            }),
        )
    })?;
    let mut arguments = serde_json::Map::new();
    arguments.insert("format".to_owned(), Value::from("wav"));
    arguments.insert("durationSeconds".to_owned(), Value::from(seconds));
    let request = render::validate_with_sample_rate(&arguments, Some(after.sample_rate()))?;
    let artifact = render::build(&after, project_path, &request, domain.now_ms(), domain)?;
    let mut data = artifact.details();
    data.insert("audition".to_owned(), Value::from(true));
    data.insert("dryRunOnly".to_owned(), Value::from(true));
    data.insert("projectChanged".to_owned(), Value::from(false));
    data.insert("wroteFile".to_owned(), Value::from(false));
    data.insert("proposal".to_owned(), summary);
    data.insert(
        "audible".to_owned(),
        Value::from(
            data.get("truePeakDbtp")
                .and_then(Value::as_f64)
                .is_some_and(|peak| peak > -120.0),
        ),
    );
    data.insert(
        "wavBase64".to_owned(),
        Value::from(export_midi::base64_encode(&artifact.bytes)),
    );
    data.insert(
        "note".to_owned(),
        Value::from("试听分支 = proposal_project_after 与真 merge 同一套模拟；回执只含前 seconds 秒，未写盘、未改提交图谱。"),
    );
    Ok(Plan::AuditionProposal {
        data: Value::Object(data),
    })
}

fn plan_list_proposals(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    // T-FIX-419：`yeban_load_plugin` 以 `autoMerge:false` 创建的提案 kind 是
    // `"plugin"`，必须能被它自己的过滤入口按 kind 列出。
    // T-FIX-1148：`preset` 同上。
    // T-FIX-2004528：类别词表**不再在这里另抄一份** —— 校验与恢复共用
    // `proposal::canonical_kind`，规范表只有 `proposal::PROPOSAL_KINDS` 一处。
    let wanted = match arg_str(call, "kind") {
        Some(kind) => match canonical_kind(kind) {
            Some(known) => Some(known),
            None => {
                return Err(Fault::domain_with_data(
                    ErrorCode::InvalidParameterRange,
                    format!(
                        "`kind` 只接受 {} 之一, 实际收到 `{kind}`",
                        PROPOSAL_KINDS.join(" / ")
                    ),
                    serde_json::json!({
                        "reason": "unknownProposalKind",
                        "field": "kind",
                        "received": kind,
                        "accepted": PROPOSAL_KINDS,
                    }),
                ));
            }
        },
        None => None,
    };
    // 顺序**不在这里**定义：`open_proposals` 是唯一的排序口径（界面的抽屉走同一个读面）。
    let open: Vec<&Proposal> = domain
        .open_proposals()
        .into_iter()
        .filter(|record| wanted.is_none_or(|kind| record.kind == kind))
        .collect();
    let proposals: Vec<Value> = open
        .iter()
        .enumerate()
        .map(|(index, record)| {
            let mut entry = record.summary();
            if let Value::Object(fields) = &mut entry {
                // `index` 是**本次**返回顺序里的 1 起始序号（与 `createdAt` 一起回答
                // "这是第几个提案 / 什么时候建的"）。
                fields.insert("index".to_owned(), Value::from(index as u64 + 1));
            }
            entry
        })
        .collect();
    let note = if proposals.is_empty() {
        match wanted {
            Some(kind) => format!("当前没有未合并的 `{kind}` 类提案。"),
            None => "当前没有未合并的提案。".to_owned(),
        }
    } else {
        format!(
            "共 {} 个未合并的提案; 用 `yeban_merge_proposal` 合并 (需要 proposalId), \
             或 `yeban_reject_proposal` 拒绝。",
            proposals.len()
        )
    };
    Ok(Plan::ListProposals {
        data: serde_json::json!({
            "proposals": proposals,
            "openCount": proposals.len(),
            // 全部记录数（含 merged / rejected）—— 与 `openCount` 的差就是"历史提案"。
            "totalCount": domain.proposal_count(),
            "mergeTool": "yeban_merge_proposal",
            "note": note,
        }),
    })
}

/// `yeban_import_audio` [ADR-0001 **D46** 第 3 类能力]。
///
/// 资产池的读法**复用** [`render::AssetStore`]（[`Domain`] 自己实现它），
/// 因此"池里有什么字节"只有一个事实源。
/// `yeban_export_diagnostics`：**不**要求活跃工程 —— 出问题时常常连工程都打不开，
/// 而日志与环境信息恰恰最该能采。
fn plan_export_diagnostics(_domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let export = diagnostics::plan(&call.arguments, _domain.active_path())?;
    Ok(Plan::Diagnostics {
        export: Box::new(export),
    })
}

fn plan_import_audio(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let import = import_audio::plan(project, domain, &call.arguments)?;
    Ok(Plan::ImportAudio {
        import: Box::new(import),
    })
}

/// `yeban_list_instruments`（**只读**，审计 `N13`）：枚举会话 SFZ registry。
///
/// 装载进 registry 的乐器此前**没有任何枚举入口**（拿到 `instrumentId` 只能靠
/// 记 `yeban_load_sfz` 的响应）⇒ 调用方一旦丢了 id 就得重载文件。这里照
/// `yeban_list_proposals` 的同一形状回清单：**不要求活跃工程**（registry 是
/// 会话态，与工程无关），空 registry 回 `instruments: []` ＋ `note`（⛔ 不报错）。
///
/// ⭐ B7 **目录模式**：给可选实参 `directory` 时不查会话 registry，改扫磁盘
/// 目录（见 [`plan_list_instruments_directory`]）——绑定/装载**之前**就能看见
/// 「本地有哪些 SFZ、每件声明的样本有几个在盘上、几个缺失」。缺这个信号时，
/// 登记式分发（`assets/samples/manifest.json` 的 `policy`：官方仓库不随包
/// 分发采样字节）的库绑上轨才在装载后报 `sfzSamplesUnreadable`，为时已晚。
fn plan_list_instruments(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    if let Some(directory) = arg_str(call, "directory") {
        // 默认不能静默：目录模式与效果参数发现面是两件事，同给会让人以为
        // 目录里也有参数表 ⇒ 响亮拒绝。
        if arg_bool(call, "includeEffectParams", false) || arg_str(call, "effectGroup").is_some() {
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                "`includeEffectParams` / `effectGroup` 只属于会话模式; 目录模式不返回效果参数表"
                    .to_owned(),
                serde_json::json!({
                    "reason": "effectParamsWithDirectory",
                    "hint": "去掉 `directory` 再查效果参数; 或去掉发现面实参只扫目录",
                }),
            ));
        }
        return plan_list_instruments_directory(directory);
    }
    let instruments: Vec<Value> = domain
        .sfz_instrument_ids()
        .into_iter()
        .filter_map(|id| domain.sfz_instrument(id))
        .map(|instrument| {
            serde_json::json!({
                "instrumentId": instrument.id,
                "path": instrument.path.display().to_string(),
                "regions": instrument.regions.len(),
                "silentRegionCount": instrument.silent_regions,
                "builtinSilentRegionCount": instrument.builtin_silent_regions,
                "sha256": instrument.digest,
                "sampleSource": instrument.sample_source(),
                "sampleFilesReadCount": instrument.sample_sources.len(),
                "sampleFilesFailedCount": instrument.sample_failures.len(),
                "sampleHz": instrument.sample_hz,
                "sessionScoped": true,
            })
        })
        .collect();
    let note = if instruments.is_empty() {
        "会话 registry 是空的; 用 `yeban_load_sfz` 装载一份 SFZ 乐器（内容寻址 ⇒ \
         同一文本复用同一 instrumentId）。"
            .to_owned()
    } else {
        format!(
            "共 {} 个已装载的乐器; `instrumentId` 只在本会话有效 \
             （打开/关闭工程或进程重启后 registry 为空）。",
            instruments.len()
        )
    };
    // 空串不是"没给"：它是未知分组（ISS-MX3CEO0Q-644A0A）。默认不能静默——
    // 旧写法 `filter(|group| !group.is_empty())` 把 `effectGroup:""` 吃成 None，
    // 既绕过了下面的未知分组拒绝，也让隐含的 `includeEffectParams` 不触发。
    let requested_group = arg_str(call, "effectGroup");
    if let Some(group) = requested_group
        && crate::effect_params::EFFECT_GROUPS
            .iter()
            .all(|candidate| candidate.id != group)
    {
        let available: Vec<&str> = crate::effect_params::EFFECT_GROUPS
            .iter()
            .map(|candidate| candidate.id)
            .collect();
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("未知效果器分组 `{group}`; 可选: {available:?}"),
            serde_json::json!({
                "reason": "unknownEffectGroup",
                "effectGroup": group,
                "availableGroups": available,
                "hint": "分组 id 逐字来自 effect_params 模块的 EFFECT_GROUPS 常量; 不猜近似名",
            }),
        ));
    }
    let include_effect_params =
        arg_bool(call, "includeEffectParams", false) || requested_group.is_some();
    let mut data = serde_json::json!({
        "instruments": instruments,
        "count": instruments.len(),
        "mode": "session",
        "loadTool": "yeban_load_sfz",
        "note": note,
    });
    if include_effect_params {
        let groups: Vec<&crate::effect_params::EffectGroup> = crate::effect_params::EFFECT_GROUPS
            .iter()
            .filter(|group| requested_group.is_none_or(|wanted| group.id == wanted))
            .collect();
        let mut params: Vec<Value> = Vec::new();
        let mut group_rows: Vec<Value> = Vec::new();
        for group in &groups {
            group_rows.push(serde_json::json!({
                "id": group.id,
                "title": group.title,
                "summary": group.summary,
                "paramCount": group.params.len(),
            }));
            for param in group.params {
                params.push(serde_json::json!({
                    "group": group.id,
                    "groupTitle": group.title,
                    "name": param.name,
                    "canonicalName": param.name,
                    "aliases": param.aliases,
                    "unit": param.unit,
                    "min": param.min,
                    "max": param.max,
                    "default": param.default,
                    "doc": param.doc,
                    "consumed": true,
                }));
            }
        }
        data["effectGroups"] = serde_json::json!(group_rows);
        data["effectParams"] = serde_json::json!(params);
        data["effectParamCount"] = serde_json::json!(params.len());
        data["effectParamSource"] = serde_json::json!(
            "effect_params 模块的 EFFECT_GROUPS 常量 (与 insertDevice 校验同一份词表)"
        );
        data["storedOnlyPolicy"] = serde_json::json!(
            "未列出的参数名会被存储但引擎不消费, 由 insertDevice 的 warnings[].unrecognisedParams 点名; 本表每条的 consumed:true 都表示引擎真的消费"
        );
    }
    Ok(Plan::ListInstruments { data })
}

/// 目录模式下算作**样本文件**的扩展名（小写比较）。样本不是乐器定义，
/// ⛔ 不进 `instruments`、⛔ 不算「不支持」——它们由每件 SFZ 的
/// present/missing 计数点名；这里只报一个总数供对账。
const LIST_DIRECTORY_SAMPLE_EXTENSIONS: [&str; 6] = ["wav", "flac", "ogg", "mp3", "aif", "aiff"];

/// 递归收集 `root` 下的全部普通文件（路径升序，确定性）。读目录失败
/// ⇒ 响亮 `IO_ERROR`（⛔ 不静默跳过子目录，否则计数会悄悄少算）。
fn collect_directory_files(root: &Path) -> Result<Vec<PathBuf>, Fault> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut entries: Vec<PathBuf> = Vec::new();
        let read = std::fs::read_dir(&dir).map_err(|error| {
            Fault::domain_with_data(
                ErrorCode::IoError,
                format!("读目录失败: {} ({error})", dir.display()),
                serde_json::json!({
                    "reason": "listDirectoryReadFailed",
                    "directory": dir.display().to_string(),
                    "ioError": error.kind().to_string(),
                }),
            )
        })?;
        for entry in read {
            let entry = entry.map_err(|error| {
                Fault::domain_with_data(
                    ErrorCode::IoError,
                    format!("读目录条目失败: {} ({error})", dir.display()),
                    serde_json::json!({
                        "reason": "listDirectoryReadFailed",
                        "directory": dir.display().to_string(),
                        "ioError": error.kind().to_string(),
                    }),
                )
            })?;
            entries.push(entry.path());
        }
        entries.sort();
        for path in entries {
            let file_type = std::fs::symlink_metadata(&path)
                .map(|metadata| metadata.file_type())
                .ok();
            match file_type {
                Some(kind) if kind.is_dir() => stack.push(path),
                Some(kind) if kind.is_symlink() => {
                    // 符号链接只按它指向的目标定性：指向目录 ⛔ 不跟随
                    // （防环）；指向普通文件按文件计。
                    if std::fs::metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
                        files.push(path);
                    }
                }
                _ => files.push(path),
            }
        }
    }
    files.sort();
    Ok(files)
}

/// 一件磁盘 SFZ 的目录模式条目：**只解析文本、只 stat 样本，⛔ 不解码**。
///
/// 读不到 / 非 UTF-8 / 解析失败的 SFZ 仍占一条，带 `parseError` 点名原因
/// （⛔ 不静默丢弃——调用方要能区分「目录里没有这件乐器」与「有但坏了」）。
fn directory_instrument_entry(path: &Path) -> Value {
    let base = serde_json::json!({
        "path": path.display().to_string(),
        "sessionScoped": false,
        "loaded": false,
        "source": "directory",
    });
    let fail = |entry: &mut Value, message: String| {
        entry["regions"] = Value::Null;
        entry["declaredSampleCount"] = Value::Null;
        entry["presentSampleCount"] = Value::Null;
        entry["missingSampleCount"] = Value::Null;
        entry["missingSampleExamples"] = serde_json::json!([]);
        entry["parseError"] = Value::from(message);
        entry.clone()
    };
    let mut entry = base;
    let bytes = match store::read_bounded(path, 16 * 1024 * 1024, "SFZ 文件") {
        Ok(bytes) => bytes,
        Err(error) => {
            return fail(&mut entry, format!("读 SFZ 文件失败: {error:?}"));
        }
    };
    entry["bytes"] = Value::from(bytes.len());
    entry["sha256"] = Value::from(AssetHash::of_bytes(&bytes).as_str().to_owned());
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            return fail(
                &mut entry,
                format!(
                    "SFZ 文件不是合法 UTF-8 文本 (validUpTo={})",
                    error.utf8_error().valid_up_to()
                ),
            );
        }
    };
    let instrument = match sfz::parse(&text) {
        Ok(instrument) => instrument,
        Err(fault) => {
            let detail = match &fault {
                Fault::Domain { message, .. } => message.clone(),
                other => format!("{other:?}"),
            };
            return fail(&mut entry, format!("SFZ 解析失败: {detail}"));
        }
    };
    // 声明样本按**解析后路径**去重（`sample_path()` 已拼 `default_path=`，
    // `resolve_sample_path` 再做分隔符归一与相对解析，与装载侧同一口径）；
    // 内建静音与空 `sample=` 不是文件，⛔ 不计入声明数。
    let mut declared: BTreeSet<PathBuf> = BTreeSet::new();
    let mut rejected: Vec<String> = Vec::new();
    for region in instrument.regions() {
        if region.is_builtin_silence() {
            continue;
        }
        let sample = region.sample_path();
        if sample.trim().is_empty() {
            continue;
        }
        match sfz::resolve_sample_path(path, &sample) {
            Ok(resolved) => {
                declared.insert(resolved);
            }
            Err(error) => rejected.push(format!("{sample}: {error}")),
        }
    }
    let mut missing: Vec<String> = Vec::new();
    let mut present = 0usize;
    for candidate in &declared {
        if candidate.is_file() {
            present += 1;
        } else {
            missing.push(candidate.display().to_string());
        }
    }
    entry["regions"] = Value::from(instrument.regions().len());
    entry["declaredSampleCount"] = Value::from(declared.len());
    entry["presentSampleCount"] = Value::from(present);
    entry["missingSampleCount"] = Value::from(missing.len());
    entry["missingSampleExamples"] =
        Value::from(missing.iter().take(5).cloned().collect::<Vec<_>>());
    entry["rejectedSampleCount"] = Value::from(rejected.len());
    entry["rejectedSampleExamples"] =
        Value::from(rejected.iter().take(5).cloned().collect::<Vec<_>>());
    entry["parseError"] = Value::Null;
    entry
}

/// `manifest.json`（样品根目录）逐文件 stat 的 present/missing 对账（B7）。
///
/// 清单条目的 `relative_path` 是**仓库相对**路径（如
/// `assets/samples/<库>/…`），而 `directory` 可能是仓库根、样品根或单个
/// 乐器根中的任何一层 ⇒ 每条按三档候选解析（清单原样 / 乐器根基名＋后缀 /
/// 后缀原样），任一候选是普通文件即算 present，全不中算 missing。
/// 清单本身读不到 / 不是 JSON / 没有 `items` 数组 ⇒ 回带 `error` 的对象
/// 点名，⛔ 不静默当作「无清单」。
fn directory_manifest_report(root: &Path, manifest_path: &Path) -> Value {
    let fail = |message: String| {
        serde_json::json!({
            "path": manifest_path.display().to_string(),
            "error": message,
        })
    };
    let text = match std::fs::read_to_string(manifest_path) {
        Ok(text) => text,
        Err(error) => return fail(format!("读 manifest 失败: {error}")),
    };
    let parsed: Value = match serde_json::from_str(&text) {
        Ok(parsed) => parsed,
        Err(error) => return fail(format!("manifest 不是合法 JSON: {error}")),
    };
    let Some(items) = parsed.get("items").and_then(Value::as_array) else {
        return fail("manifest 缺 `items` 数组，不是样品清单形状".to_owned());
    };
    let instruments_meta: BTreeMap<String, &Value> = parsed
        .get("instruments")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    row.get("id")
                        .and_then(Value::as_str)
                        .map(|id| (id.to_owned(), row))
                })
                .collect()
        })
        .unwrap_or_default();
    // 每件乐器：(present, missing)。
    let mut per_instrument: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut total_present = 0usize;
    let mut total_missing = 0usize;
    for item in items {
        let instrument_id = item
            .get("instrument")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let relative_path = item
            .get("relative_path")
            .and_then(Value::as_str)
            .unwrap_or("");
        let meta = instruments_meta.get(&instrument_id);
        let relative_root = meta
            .and_then(|row| row.get("relative_root"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let suffix = if !relative_root.is_empty() {
            relative_path
                .strip_prefix(&format!("{relative_root}/"))
                .unwrap_or(relative_path)
        } else {
            relative_path
        };
        let root_base = Path::new(relative_root)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut candidates = vec![root.join(relative_path), root.join(suffix)];
        if !root_base.is_empty() {
            candidates.push(root.join(&root_base).join(suffix));
        }
        let present = candidates.iter().any(|candidate| candidate.is_file());
        let counts = per_instrument.entry(instrument_id).or_insert((0, 0));
        if present {
            counts.0 += 1;
            total_present += 1;
        } else {
            counts.1 += 1;
            total_missing += 1;
        }
    }
    let rows: Vec<Value> = per_instrument
        .iter()
        .map(|(id, (present, missing))| {
            let meta = instruments_meta.get(id);
            serde_json::json!({
                "id": id,
                "name": meta.and_then(|row| row.get("name")).cloned().unwrap_or(Value::Null),
                "sfz": meta.and_then(|row| row.get("sfz")).cloned().unwrap_or(Value::Null),
                "fileCount": present + missing,
                "presentCount": present,
                "missingCount": missing,
                "allPresent": *missing == 0,
            })
        })
        .collect();
    serde_json::json!({
        "path": manifest_path.display().to_string(),
        "instrumentCount": rows.len(),
        "totalFiles": total_present + total_missing,
        "presentFiles": total_present,
        "missingFiles": total_missing,
        "instruments": rows,
        "error": Value::Null,
    })
}

/// `yeban_list_instruments` 的**目录模式**（B7，只读）。
///
/// 语义逐条：
/// - 目录不存在 ⇒ `IO_ERROR`（`reason=listDirectoryNotFound`）；给的是
///   普通文件 ⇒ `IO_ERROR`（`reason=listDirectoryNotDirectory`）；空串
///   ⇒ `INVALID_PARAMETER_RANGE`。⛔ 不把「路径写错」报成空清单。
/// - 空目录（无 SFZ）⇒ 成功回 `instruments: []` ＋ `count: 0` ＋ `note`
///   点名目录为空（与空 registry 同口径：没乐器不是错误，但必须说清）。
/// - 不支持的文件（非 SFZ、非样本音频、非根 `manifest.json`）⛔ 不进
///   清单、⛔ 不报错，但计数 `unsupportedFileCount` 并给例子点名。
/// - 根目录有 `manifest.json` 时附 `manifest` 对账（逐文件 stat 的
///   present/missing，见 [`directory_manifest_report`]）。
fn plan_list_instruments_directory(directory: &str) -> Result<Plan, Fault> {
    if directory.trim().is_empty() {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            "`directory` 不得为空串",
            serde_json::json!({ "reason": "listDirectoryEmpty" }),
        ));
    }
    let root = PathBuf::from(directory);
    let metadata = std::fs::metadata(&root).map_err(|error| {
        Fault::domain_with_data(
            ErrorCode::IoError,
            format!("目录不存在或不可读: {} ({error})", root.display()),
            serde_json::json!({
                "reason": "listDirectoryNotFound",
                "directory": root.display().to_string(),
                "ioError": error.kind().to_string(),
            }),
        )
    })?;
    if !metadata.is_dir() {
        return Err(Fault::domain_with_data(
            ErrorCode::IoError,
            format!("`directory` 不是目录: {}", root.display()),
            serde_json::json!({
                "reason": "listDirectoryNotDirectory",
                "directory": root.display().to_string(),
            }),
        ));
    }
    let files = collect_directory_files(&root)?;
    let manifest_path = root.join("manifest.json");
    let mut instruments: Vec<Value> = Vec::new();
    let mut sample_file_count = 0usize;
    let mut unsupported: Vec<String> = Vec::new();
    let mut parse_failure_count = 0usize;
    let mut total_declared = 0usize;
    let mut total_present = 0usize;
    let mut total_missing = 0usize;
    for path in &files {
        if *path == manifest_path {
            continue;
        }
        let extension = path
            .extension()
            .map(|ext| ext.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if extension == "sfz" {
            let entry = directory_instrument_entry(path);
            if entry["parseError"].is_string() {
                parse_failure_count += 1;
            } else {
                total_declared += entry["declaredSampleCount"].as_u64().unwrap_or(0) as usize;
                total_present += entry["presentSampleCount"].as_u64().unwrap_or(0) as usize;
                total_missing += entry["missingSampleCount"].as_u64().unwrap_or(0) as usize;
            }
            instruments.push(entry);
        } else if LIST_DIRECTORY_SAMPLE_EXTENSIONS.contains(&extension.as_str()) {
            sample_file_count += 1;
        } else {
            unsupported.push(path.display().to_string());
        }
    }
    let manifest = if manifest_path.is_file() {
        directory_manifest_report(&root, &manifest_path)
    } else {
        Value::Null
    };
    let note = if instruments.is_empty() {
        format!(
            "目录 {} 里没有 SFZ 乐器定义（扫到 {} 个文件）; 装载走 `yeban_load_sfz`，\
             会话内枚举不给 `directory`。",
            root.display(),
            files.len()
        )
    } else {
        format!(
            "目录 {} 里共 {} 件 SFZ 乐器定义; 声明样本 {} 个，本地 present {} 个、\
             missing {} 个（missing 的乐器绑轨渲染会静音，先按清单/样本来源补齐）。\
             本模式只读磁盘、⛔ 不装载，`instrumentId` 仍以 `yeban_load_sfz` 装载为准。",
            root.display(),
            instruments.len(),
            total_declared,
            total_present,
            total_missing
        )
    };
    Ok(Plan::ListInstruments {
        data: serde_json::json!({
            "instruments": instruments,
            "count": instruments.len(),
            "mode": "directory",
            "directory": root.display().to_string(),
            "loadTool": "yeban_load_sfz",
            "scannedFileCount": files.len(),
            "sampleFileCount": sample_file_count,
            "unsupportedFileCount": unsupported.len(),
            "unsupportedExamples": unsupported.iter().take(5).cloned().collect::<Vec<_>>(),
            "parseFailureCount": parse_failure_count,
            "declaredSampleCount": total_declared,
            "presentSampleCount": total_present,
            "missingSampleCount": total_missing,
            "manifest": manifest,
            "note": note,
        }),
    })
}

/// 扫描行的 ARA 能力列（`descriptor.ara` 的 JSON 形状）。
///
/// 模块打不开 / 无 ARA factory ⇒ `null`（不阻塞扫描、不记入模块 `error`，
/// 与 host 层 `PluginDescriptor.ara` 的口径一致）；否则给 factory 名、
/// 版本、factoryId 与可分析内容类型（`yeban_scan_plugins` 的 `ara` 列）。
#[cfg(test)]
fn ara_factory_json(descriptor: &yeban_plugin_host::PluginDescriptor) -> Value {
    match &descriptor.ara {
        None => Value::Null,
        Some(info) => serde_json::json!({
            "name": info.plug_in_name,
            "version": info.version,
            "factoryId": info.factory_id,
            "analyzeableContentTypes": info.analyzeable_content_types,
        }),
    }
}

/// `HostError` → `Fault`（与 `ara_host_error` 同一条映射：打不开库 ⇒
/// `IO_ERROR`，其余 ⇒ `INVALID_PARAMETER_RANGE`）。
/// P0-5：插件路径准入门（`yeban_ara_bind` 使用；`yeban_load_plugin` 已在派发处
/// 按 VST3 只接 GUI 的裁决硬拒，不再走到这里）。
///
/// 外部实参 `pluginPath` 在交给宿主 `dlopen` 之前必须先过
/// [`Host::validate_plugin_path`]（形态＋`canonicalize`＋白名单根
/// containment）；不过门 ⇒ `INVALID_PARAMETER_RANGE` +
/// `pluginPathNotAllowed` 响亮拒绝，不许放行到加载层再报错。
/// 调用点在工具真正加载插件的那一步：`yeban_ara_bind` 的 plan 不打开
/// 插件，但解码输入 WAV 会消耗大内存，故在 plan 解码之前先验，apply
/// 打开会话前再验一次（纵深防御）。
fn guard_plugin_path(path: &str) -> Result<(), Fault> {
    Host::validate_plugin_path(path)
        .map(|_| ())
        .map_err(|error| {
            Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                format!("插件路径校验失败，拒绝加载: {error}"),
                serde_json::json!({
                    "reason": "pluginPathNotAllowed",
                    "pluginPath": path,
                }),
            )
        })
}

fn ara_host_error(error: HostError) -> Fault {
    let code = match error {
        HostError::LibraryLoad(_) => ErrorCode::IoError,
        _ => ErrorCode::InvalidParameterRange,
    };
    Fault::domain(code, format!("ARA 操作失败: {error}"))
}

/// 没有 ARA 会话时的 Fault（`reason: araSessionNotFound` + 已登记 id 清单，
/// 与 `yeban_render_sfz_wav` 的"乐器不存在"同一口径）。
fn ara_session_not_found(domain: &Domain, session_id: &str) -> Fault {
    Fault::domain_with_data(
        ErrorCode::InvalidParameterRange,
        format!("没有 ARA 会话 `{session_id}`"),
        serde_json::json!({
            "reason": "araSessionNotFound",
            "loadedSessionIds": domain.ara_session_ids(),
        }),
    )
}

/// `yeban_ara_bind`：把一段音频 wav 绑定到 ARA 插件（只做实参校验 + 解码）。
///
/// **不打开插件**：打开会话（模块加载、ARA 绑定、文档图构建）是 `apply`
/// 的事，与 `yeban_load_sfz`（plan 解析、apply 登记）同一条切分。
/// **不要求活跃工程**（会话 registry 与工程无关；SFZ 装载同款口径）。
///
/// 实参：`pluginPath`（必填）、`pluginId`（可选，不给取首个 ARA 类）、
/// `wavPath`（必填）、`tempoBpm`（可选，缺省 120，须 > 0）、
/// `loopIterations`（可选，缺省 1，须 ≥ 1 且 ≤ `MAX_LOOP_ITERATIONS`）、`muted`（可选，缺省 false）。
fn plan_ara_bind(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    // T-FIX-25 / #24.5：会话数上限在 plan 阶段就查（早于解码 wav / 打开插件），
    // 超限响亮拒绝，不浪费资源、不静默替换旧会话。
    if !ara_session_limit_allows(domain.ara_sessions.len()) {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("ARA 会话数已达上限 {MAX_ARA_SESSIONS}，请先解绑（yeban_ara_unbind）再绑定"),
            serde_json::json!({
                "reason": "araSessionLimitReached",
                "limit": MAX_ARA_SESSIONS,
                "current": domain.ara_sessions.len(),
            }),
        ));
    }
    let plugin_path = arg_str(call, "pluginPath").ok_or_else(|| {
        Fault::domain(ErrorCode::InvalidParameterRange, "`pluginPath` 是必填实参")
    })?;
    let plugin_id = arg_str(call, "pluginId").map(str::to_owned);
    let wav_path = arg_str(call, "wavPath")
        .ok_or_else(|| Fault::domain(ErrorCode::InvalidParameterRange, "`wavPath` 是必填实参"))?;
    let tempo_bpm = match call.arguments.get("tempoBpm") {
        None => 120.0,
        Some(Value::Number(number)) => number.as_f64().ok_or_else(|| {
            Fault::domain(ErrorCode::InvalidParameterRange, "`tempoBpm` 须为数字")
        })?,
        Some(_) => {
            return Err(Fault::domain(
                ErrorCode::InvalidParameterRange,
                "`tempoBpm` 须为数字",
            ));
        }
    };
    // 有限正数：NaN 与 inf 都不是合法速度（JSON 极大指数可解析成 inf）。
    if !tempo_bpm.is_finite() || tempo_bpm <= 0.0 {
        return Err(Fault::domain(
            ErrorCode::InvalidParameterRange,
            "`tempoBpm` 须为有限正数",
        ));
    }
    // 与 `parse_steps` 同一条下界 1 口径：0 / 负数都点名 1..=4096，不写“非负整数”。
    let loop_expected = format!("1..={}", yeban_plugin_host::ara::MAX_LOOP_ITERATIONS);
    let loop_iterations =
        arg_u64_in(&call.arguments, "loopIterations", 1, &loop_expected)?.unwrap_or(1);
    let loop_iterations = usize::try_from(loop_iterations).map_err(|_| {
        Fault::domain(
            ErrorCode::InvalidParameterRange,
            "`loopIterations` 超出范围",
        )
    })?;
    // ⭐ T-FIX-351：上限与宿主共用**同一个常量**（`MAX_LOOP_ITERATIONS`）。
    // 在 plan 阶段就拒，避免 `apply` 里先展开十亿个 region 描述把进程打死。
    if loop_iterations > yeban_plugin_host::ara::MAX_LOOP_ITERATIONS {
        return Err(Fault::domain(
            ErrorCode::InvalidParameterRange,
            format!(
                "`loopIterations` 须 ≤ {}（收到 {loop_iterations}）",
                yeban_plugin_host::ara::MAX_LOOP_ITERATIONS
            ),
        ));
    }
    let muted = arg_bool(call, "muted", false);
    // P0-5：插件路径准入门必须早于 `decode_wav_to_pcm`。非法 `pluginPath`
    // 在 plan / dryRun 阶段就响亮拒绝，既不把它放行到 apply，也不让它
    // 先诱发一次全量 WAV 解码（大文件可打爆内存）。
    guard_plugin_path(plugin_path)?;
    let active_bytes: u64 = domain.ara_session_bytes.values().copied().sum();
    let (pcm, estimated_bytes) = ara::decode_wav_to_pcm(Path::new(wav_path), active_bytes)?;
    // P0-5：插件路径校验已在解码之前完成（见上），plan 不打开插件；
    // apply 在 `AraSession::open`（dlopen）之前仍会再验一次（纵深防御）。
    Ok(Plan::AraBind {
        plugin_path: plugin_path.to_owned(),
        plugin_id,
        wav_path: PathBuf::from(wav_path),
        pcm,
        estimated_bytes,
        tempo_bpm,
        loop_iterations,
        muted,
    })
}

/// `yeban_ara_query`：ARA 会话的分析状态与内容查询（只读）。
///
/// 会话不存在 ⇒ `INVALID_PARAMETER_RANGE` + `araSessionNotFound`。
/// 内容不可用时**不**报错：响应里 `analysisAvailable: false` + `notesError`
/// 如实说明 —— 状态查询工具的职责是报状态，不是把"未完成"当失败
/// （PitchNet 无头流程从不发布 Notes 内容，见 `AraSession` 的分析门注释）。
fn plan_ara_query(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let session_id = arg_str(call, "sessionId")
        .ok_or_else(|| Fault::domain(ErrorCode::InvalidParameterRange, "`sessionId` 是必填实参"))?;
    let session = domain
        .ara_session(session_id)
        .ok_or_else(|| ara_session_not_found(domain, session_id))?;
    let available = session.analysis_available().map_err(ara_host_error)?;
    let (notes, notes_error) = match session.notes() {
        Ok(notes) => (
            Some(
                notes
                    .iter()
                    .map(|note| {
                        serde_json::json!({
                            "frequencyHz": note.frequency,
                            "pitchNumber": note.pitch_number,
                            "volume": note.volume,
                            "startSeconds": note.start_position,
                            "attackSeconds": note.attack_duration,
                            "noteSeconds": note.note_duration,
                            "signalSeconds": note.signal_duration,
                        })
                    })
                    .collect::<Vec<Value>>(),
            ),
            None,
        ),
        Err(error) => (None, Some(error.to_string())),
    };
    let (head_seconds, tail_seconds) = session.head_tail().map_err(ara_host_error)?;
    Ok(Plan::Query {
        data: serde_json::json!({
            "sessionId": session_id,
            "factoryName": session.factory_info().plug_in_name,
            "factoryVersion": session.factory_info().version,
            "analysisAvailable": available,
            "regionCount": session.region_count(),
            "headSeconds": head_seconds,
            "tailSeconds": tail_seconds,
            "notes": notes,
            "notesError": notes_error,
            "sessionScoped": true,
        }),
    })
}

/// `yeban_ara_render`：把已绑定 ARA 会话离线渲染成 WAV（只校验实参 +
/// 会话存在；渲染 + 编码 + 落盘是 `apply` 的事）。
///
/// 实参：`sessionId`（必填）、`outPath`（必填）、`blockFrames`
/// （可选，缺省 1024，须在 1..=4096 内，与激活上限一致）。
fn plan_ara_render(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let session_id = arg_str(call, "sessionId")
        .ok_or_else(|| Fault::domain(ErrorCode::InvalidParameterRange, "`sessionId` 是必填实参"))?;
    let out_path = arg_str(call, "outPath")
        .ok_or_else(|| Fault::domain(ErrorCode::InvalidParameterRange, "`outPath` 是必填实参"))?;
    let out_path_buf = PathBuf::from(out_path);
    // T-FIX-1023：无活跃工程也必须过门 —— 盘上的 .yeban / .yeban.lock 与目录目标
    // 不因"没开工程"而失去保护；ARA 产物固定 WAV。放在会话查找之前，保证任何
    // `yeban_ara_render` 调用都不会先走到会话/插件分支再发现落点危险。
    store::guard_file_output(&out_path_buf, domain.active_path(), "wav")?;
    if domain.ara_session(session_id).is_none() {
        return Err(ara_session_not_found(domain, session_id));
    }
    let block_frames = arg_u64(call, "blockFrames")?.unwrap_or(1024);
    if !(1..=4096).contains(&block_frames) {
        return Err(Fault::domain(
            ErrorCode::InvalidParameterRange,
            "`blockFrames` 须在 1..=4096 内",
        ));
    }
    let block_frames = usize::try_from(block_frames)
        .map_err(|_| Fault::domain(ErrorCode::InvalidParameterRange, "`blockFrames` 超出范围"))?;
    Ok(Plan::AraRender {
        session_id: session_id.to_owned(),
        out_path: out_path_buf,
        block_frames,
    })
}

/// `yeban_ara_unbind`：解绑并释放一个已绑定的 ARA 会话（T-FIX-25 / #24.5）。
///
/// 实参只有 `sessionId`（必填）；会话不存在 ⇒ [`ara_session_not_found`]（纯校验，
/// 与 query / render 同款）。真正的 `remove` 在 `apply`（只动会话态 registry）。
fn plan_ara_unbind(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let session_id = arg_str(call, "sessionId")
        .ok_or_else(|| Fault::domain(ErrorCode::InvalidParameterRange, "`sessionId` 是必填实参"))?;
    if domain.ara_session(session_id).is_none() {
        return Err(ara_session_not_found(domain, session_id));
    }
    Ok(Plan::AraUnbind {
        session_id: session_id.to_owned(),
    })
}

/// `yeban_ara_bind` 的施加参数（clippy 形参上限 7 个；字段与
/// `Plan::AraBind` 一一对应，施加臂由变体字段原样构造）。
struct AraBindRequest {
    plugin_path: String,
    plugin_id: Option<String>,
    wav_path: PathBuf,
    pcm: PcmData,
    estimated_bytes: u64,
    tempo_bpm: f64,
    loop_iterations: usize,
    muted: bool,
}

/// `yeban_ara_bind` 的施加：打开 ARA 会话并登记进会话 registry。
///
/// sessionId 在**打开成功后**才消耗序号（打开失败不消耗，与 SFZ 的
/// "复用不消耗 id"同一精神：失败调用不污染 id 序列）。片段名取 wav
/// 文件 stem；persistent_id 取 `{sessionId}-clip`（文档内唯一）。
fn apply_ara_bind(domain: &mut Domain, request: AraBindRequest) -> Result<ToolResponse, Fault> {
    let AraBindRequest {
        plugin_path,
        plugin_id,
        wav_path,
        pcm,
        estimated_bytes,
        tempo_bpm,
        loop_iterations,
        muted,
    } = request;
    let id = format!("ara-{}", domain.ara_next_id());
    let clip_name = wav_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| id.clone());
    let frames = pcm.frames();
    let sample_rate = pcm.sample_rate;
    let clip = AraClip {
        name: clip_name,
        persistent_id: format!("{id}-clip"),
        kind: AraClipKind::Audio,
        pcm,
        tempo_bpm,
    };
    let placement = AraPlacement {
        loop_iterations,
        muted,
    };
    // P0-5：打开会话即 dlopen，之前必须再过一次插件路径准入门
    // （plan 已在解码前验过；apply 也可能被单独调用，同一函数同一口径）。
    guard_plugin_path(&plugin_path)?;
    let session = AraSession::open(&plugin_path, plugin_id.as_deref(), clip, placement)
        .map_err(ara_host_error)?;
    let factory = session.factory_info().clone();
    domain.ara_sessions.insert(id.clone(), session);
    domain.ara_session_bytes.insert(id.clone(), estimated_bytes);
    domain.ara_next_id = domain.ara_next_id.saturating_add(1);
    Ok(ToolResponse::success(serde_json::json!({
        "sessionId": id,
        "pluginPath": plugin_path,
        "pluginId": plugin_id,
        "wavPath": wav_path.display().to_string(),
        "factoryName": factory.plug_in_name,
        "factoryVersion": factory.version,
        "factoryId": factory.factory_id,
        "analyzeableContentTypes": factory.analyzeable_content_types,
        "frames": frames,
        "sampleRateHz": sample_rate,
        "loopIterations": loop_iterations,
        "muted": muted,
        "sessionScoped": true,
    })))
}

/// `yeban_ara_unbind` 的施加：从会话 registry 移除并释放会话（T-FIX-25）。
///
/// `BTreeMap::remove` 返回的 `AraSession` 在本函数末尾被 drop —— 插件实例持有的
/// 文档图 / 模块资源随之释放，这就是"解绑并释放会话"。只动会话态，不碰工程、不落盘；
/// 解绑后该 sessionId 立即不可用（query / render / 再次 unbind 都报会话不存在）。
fn apply_ara_unbind(domain: &mut Domain, session_id: &str) -> Result<ToolResponse, Fault> {
    // plan 已校验存在；这里再判一次是防御性的（apply 可能被单独调用）。
    let Some(released) = domain.ara_sessions.remove(session_id) else {
        return Err(ara_session_not_found(domain, session_id));
    };
    domain.ara_session_bytes.remove(session_id);
    let factory = released.factory_info().clone();
    Ok(ToolResponse::success(serde_json::json!({
        "sessionId": session_id,
        "released": true,
        "factoryName": factory.plug_in_name,
        "remainingSessions": domain.ara_sessions.len(),
        "sessionScoped": true,
    })))
}

/// `yeban_ara_render` 的施加：离线渲染 + f32 WAV 编码 + 原子落盘。
///
/// 落盘走 [`store::write_project_atomic`]（`ARCH-SEC-004`，与 SFZ 导出
/// 同款）。渲染后另取文档 blob 计 SHA-256 回传供对账：blob 字节本身
/// 不进工程 JSON（CAS 口径；会话态无工程可附，blob 存取往返由插件
/// 宿主集成测试覆盖）。
fn apply_ara_render(
    domain: &mut Domain,
    session_id: &str,
    out_path: &Path,
    block_frames: usize,
) -> Result<ToolResponse, Fault> {
    let session = match domain.ara_sessions.get_mut(session_id) {
        Some(session) => session,
        // `None` 臂里没有悬着的可变借用，可以再不可变借 domain 报结构化原因。
        None => return Err(ara_session_not_found(domain, session_id)),
    };
    let total_frames = session.clip_frames();
    let rendered = session
        .render(total_frames, block_frames)
        .map_err(ara_host_error)?;
    let sample_rate = session.clip_sample_rate() as u32;
    let bytes = ara::encode_f32_wav_stereo(&rendered.left, &rendered.right, sample_rate)?;
    store::write_project_atomic(out_path, &bytes)?;
    let blob = session.store_blob().map_err(ara_host_error)?;
    let blob_sha256 = AssetHash::of_bytes(&blob).as_str().to_owned();
    Ok(ToolResponse::success(serde_json::json!({
        "sessionId": session_id,
        "outPath": out_path.display().to_string(),
        "frames": rendered.left.len(),
        "peak": rendered.peak(),
        "nonzeroFrames": rendered.nonzero_frames(),
        "bytes": bytes.len(),
        "blobBytes": blob.len(),
        "blobSha256": blob_sha256,
        "note": "blob 字节不进工程 JSON（CAS 口径）；哈希供对账，blob 存取往返见插件宿主集成测试。",
    })))
}

/// 把插件宿主错误折成 MCP 故障：库打不开仍是 `IO_ERROR`；参数形态错误仍是
/// `INVALID_PARAMETER_RANGE`；其余插件验证/实例化/总线失败是插件故障，用
/// `RENDER_FAILED` 表达（现有 `ErrorCode` 词表没有插件专用码）。
///
/// 根因留在 `message`（`HostError::InstantiationFailed` 的 `Display` 已带失败类与
/// `tresult`）；`data` 保持原有 `reason` / `pluginPath` / `pluginId` 三键，⛔ 不为
/// 本单新增词表键（避免拖 `fault_vocabulary` 的冻结面）。
///
/// ⚠ 生产路径**没有**调用者（T-FIX-2004984）：`yeban_load_plugin` 在派发处按 VST3
/// 只接 GUI 的既有裁决返回 `vst3_gui_only_fault`，原先的 `plan_load_plugin` 已删除。
/// 本函数只剩判据 `plugin_instantiation_failure_uses_render_failed_not_parameter`
/// 使用 ⇒ 标 `#[cfg(test)]`，保留映射覆盖，⛔ 不用 `#[allow(dead_code)]` 掩盖。
#[cfg(test)]
fn plugin_load_fault(error: HostError, path: &str, class: Option<&str>) -> Fault {
    let code = match &error {
        HostError::LibraryLoad(_) => ErrorCode::IoError,
        HostError::ClassNotFound(_) | HostError::InvalidPluginPath(_) => {
            ErrorCode::InvalidParameterRange
        }
        _ => ErrorCode::RenderFailed,
    };
    Fault::domain_with_data(
        code,
        format!("插件验证加载失败: {error}"),
        serde_json::json!({
            "reason": "pluginLoadFailed",
            "pluginPath": path,
            "pluginId": class,
        }),
    )
}

/// `yeban_export_midi`：把活跃工程交给 `yeban-midi` 的**共享**映射层编字节。
///
/// 本函数只拿 `&Domain`（借用检查器保证 `dryRun` 改不了任何状态），且**不碰文件系统**：
/// 字节留在 [`Plan::ExportMidi`] 里；给了 `path` 也只是在这里过护栏预检，
/// 真正的落盘是 `apply` 的事（dryRun 只走 `describe` ⇒ 不写盘）。
///
/// T-FIX-1131：`path` 可选。不给 = 维持只读 base64 内联契约；给定 = 复用同一份
/// SMF 字节原子落盘（护栏同 render/stems，拒绝覆盖工程/锁文件），⛔ 不新增
/// 第二份 SMF 映射/编码实现。
fn plan_export_midi(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let mut export = export_midi::plan(project)?;
    // 可选落盘目标：先过与 render/stems 同一把尺子的护栏（工程/锁文件同路径 ⇒ 拒绝）。
    // 护栏只在有活跃工程时才有比较对象（这里 require_active 已保证有）。
    let path = match arg_str(call, "path") {
        Some(raw) if !raw.trim().is_empty() => {
            let path = PathBuf::from(raw);
            store::guard_file_output_with_extensions(
                &path,
                Some(domain.active_path().expect("require_active 已保证")),
                &["mid", "midi"],
            )?;
            // 让回执的 data() 知道这是落盘调用（内联/落盘标志位由它统一派生）。
            export.land_path = Some(path.clone());
            Some(path)
        }
        // 空串等同未给：维持只读内联契约，不把 "" 当成当前目录写盘。
        _ => None,
    };
    Ok(Plan::ExportMidi {
        export: Box::new(export),
        path,
    })
}

/// `yeban_export_musicxml`：把活跃工程交给 `yeban-midi` 的**共享**映射层写 MusicXML 文本。
///
/// 本函数只拿 `&Domain`，且**不碰文件系统**：文本留在 [`Plan::ExportMusicxml`] 里；
/// 给了 `path` 也只是在这里过护栏预检，真正的落盘是 `apply` 的事。
/// （与 `plan_export_midi` 同一条口径，T-FIX-1131 的 MusicXML 版。）
/// 落盘目标只接受 `.musicxml` —— 写出器产出的是 MusicXML **文本**，不是 `.mxl` zip，
/// 把文本写进 `.mxl` 路径会造出一个打不开的压缩文件。
fn plan_export_musicxml(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let mut export = export_musicxml::plan(project)?;
    let path = match arg_str(call, "path") {
        Some(raw) if !raw.trim().is_empty() => {
            let path = PathBuf::from(raw);
            store::guard_file_output_with_extensions(
                &path,
                Some(domain.active_path().expect("require_active 已保证")),
                &["musicxml"],
            )?;
            export.land_path = Some(path.clone());
            Some(path)
        }
        _ => None,
    };
    Ok(Plan::ExportMusicxml {
        export: Box::new(export),
        path,
    })
}

/// `yeban_import_midi`：从磁盘导入一个 SMF 文件到指定的空 MIDI 片段。
fn plan_import_midi(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let import = import_midi::plan(project, &call.arguments)?;
    Ok(Plan::ImportMidi(Box::new(import)))
}

/// `yeban_import_musicxml`：从磁盘导入 MusicXML / `.mxl` 文件到指定的空 MIDI 片段。
///
/// 部件不分轨：全部音符合成单轨（`score_to_parsed_midi` 的 `format=SingleTrack`），
/// 与 app CLI 的 `--import-musicxml` 同一条映射。
fn plan_import_musicxml(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let import = import_musicxml::plan(project, &call.arguments)?;
    Ok(Plan::ImportMusicxml(Box::new(import)))
}

// ---------------------------------------------------------------------------
// 本线的 SFZ 两条扩展的 plan（`domain/sfz.rs`）
// ---------------------------------------------------------------------------

/// `yeban_load_sfz`（**只读**）：读文件 + 解析 + 算摘要。
///
/// 身份分配是**内容寻址**的：同一份文本（同一个 SHA-256）已经在会话里装载过
/// ⇒ 复用它的 `instrumentId` 并如实标 `reused: true`。这样"同一次会话里
/// 反复装载同一份 SFZ"不会把 registry 撑大，也不会让此前引用该 id 的调用失效。
///
/// **不碰工程状态**、**不落盘**。读盘是"装载"这件事本身的语义（与
/// `yeban_open_project` 的 `plan` 真的读盘同一条口径）。
fn plan_load_sfz(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    // ⭐ 用户初始 CC（可选）：形状/域两段校验在 `sfz::parse_initial_cc` 里
    // （与预制 `cc` 段共用同一份域校验），越界响亮拒绝、⛔ 不钳位。
    let initial_cc = sfz::parse_initial_cc(&call.arguments)?;
    let load = plan_sfz_registration(domain, &call.arguments, &initial_cc)?;
    Ok(Plan::LoadSfz {
        load: Box::new(load),
    })
}

/// 会话 SFZ 登记的计划侧构造（`yeban_load_sfz` 与 `yeban_apply_preset` 的
/// 播种登记共用一份，⛔ 不许两处各写一份）：路径解析 → 读字节算摘要 →
/// 内容寻址复用或真装载（带用户初始 CC）。
fn plan_sfz_registration(
    domain: &Domain,
    arguments: &serde_json::Map<String, Value>,
    initial_cc: &std::collections::BTreeMap<u8, u8>,
) -> Result<sfz::SfzLoad, Fault> {
    // ⭐ 补丁 `P1`：**相对路径**（`assets/samples/<乐器>/…`）先按渲染侧那**四档**
    // 解析成一份找得到的文件（工程目录 ⇒ 采样库根 ⇒ 仓库根 ⇒ cwd），再交给 `load`。
    // 修前本行是 `parse_load_arguments(&call.arguments)?`，返回的 `PathBuf` 原样
    // 进 `fs::read` ⇒ 相对路径必失败，与 `yeban_render_master` 的解析口径不一致。
    let project_dir = domain
        .active_path()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    let (path, sample_hz) = sfz::parse_load_arguments(arguments, project_dir.as_deref())?;
    // ⭐ 样本读取预算（`maxSampleFiles` / `maxSampleFrames`；缺省 = 合理默认值）。
    // 与 `yeban_render_master` 的**同一份**解析实现 ⇒ 两个工具对同一条预算说同一句话。
    let limits = sfz::parse_sample_limits(arguments)?;
    // 先算内容摘要（`load` 内部会算），因此这里先用文件字节判重用。
    let bytes = store::read_bounded_io(&path, 16 * 1024 * 1024).map_err(|error| {
        Fault::domain_with_data(
            ErrorCode::IoError,
            format!("读 SFZ 文件失败: {} ({error})", path.display()),
            serde_json::json!({
                "reason": "sfzReadFailed",
                "path": path.display().to_string(),
                "ioError": error.kind().to_string(),
            }),
        )
    })?;
    let digest = AssetHash::of_bytes(&bytes).as_str().to_owned();
    let existing = domain.sfz_instrument_by_digest(&digest);
    // 复用时不覆盖旧条目（见 [`apply_load_sfz`]）⇒ 报告必须照**登记的那份记录**造。
    // 若这里仍按本次请求重新 `load`：`path` 是本次路径、`sampleHz` 与样本读数也可能
    // 与登记记录不同（同内容的副本旁边可能有不同的样本文件）⇒ `dryRun` 预览与真做
    // 对同一份内容说两套数字。内容寻址保证 `id` 相同，因此直接克隆登记记录，只把
    // `reused` 置真（与 `apply_load_sfz` 对响应的改动一致）。
    // **代价如实登记**：同一份内容第二次装载时，本次的 `sampleHz`、路径与
    // `initialCc` 都不生效（`ADR-0016` 的"缺省逐字节"只保护首次登记）——
    // 回执里的 `initialCc` 回报的是登记时的那份，调用方据此能看出差别。
    let load = match existing {
        Some(instrument) => {
            let mut record = instrument.clone();
            record.reused = true;
            record
        }
        None => sfz::load(
            &path,
            sample_hz,
            domain.sfz_next_id(),
            false,
            limits,
            initial_cc,
        )?,
    };
    Ok(load)
}

/// `yeban_render_sfz_wav`：用**已装载**的 SFZ 音色把活跃工程的 MIDI 音符导出成 WAV。
///
/// **渲染 + 编码都在 `plan` 里完成**（与 `yeban_render_master` 同一条切分）：
/// 因此 `dryRun` 拿到的是实测帧数 / 字节数 / SHA-256，且一个字节都不写盘。
/// 落盘是 `apply` 的事。
fn plan_render_sfz_wav(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let project_path = domain.active_path().ok_or_else(no_active_project)?;
    let request = sfz::validate(&call.arguments)?;
    let instrument = domain.sfz_instrument(request.instrument_id).ok_or_else(|| {
        Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!(
                "会话里没有 instrumentId = {} 的 SFZ 乐器 (先调 yeban_load_sfz; 打开/关闭工程会清空会话 registry)",
                request.instrument_id
            ),
            serde_json::json!({
                "reason": "sfzInstrumentNotFound",
                "instrumentId": request.instrument_id,
                "loadedInstruments": domain.sfz_instrument_ids(),
            }),
        )
    })?;
    // 输出路径与 `yeban_render_master` **同一条**共享门：WAV 扩展名 + 工程/锁/目录保护。
    store::guard_file_output(&request.path, Some(project_path), "wav")?;
    let (notes, notes_silenced) =
        sfz::collect_notes(project, request.sample_rate, request.note, request.velocity);
    // ⭐ 空排程诊断：`note` 是**过滤器**（在工程已排程的音符里筛音高），不是单音试听。
    // 一个音符都没收上来时，输出是合法的全静音 WAV —— 以前调用方只能看到
    // `peak: 0.0` + `notesScheduled: 0`，分不清"工程里没有 MIDI"和"音高不在这份库里"。
    let notes_in_project = sfz::count_project_midi_notes(project);
    let notes_in_window = notes
        .iter()
        .filter(|note| note.start_frame < request.frames)
        .count() as u64;
    let empty_schedule_reason = if notes.is_empty() {
        Some(if notes_in_project == 0 {
            "projectHasNoMidiNotes"
        } else if notes_silenced > 0 {
            "allNotesSilencedByProbability"
        } else if request.note.is_some() {
            "pitchNotPresentInProject"
        } else {
            "noSchedulableNotes"
        })
    } else if notes_in_window == 0 {
        // ⭐ `peak: 0.0` 的第二种真实成因：音符都排在输出窗口之后
        // （工程第一句在 32 s，而 `frames` 只给了 2 s）。以前它与"目标音高不存在"
        // 在回执里长得一模一样。
        Some("allScheduledNotesOutsideWindow")
    } else {
        None
    };
    // ⚠ `sample=` 的路径语义：相对路径按 SFZ 惯例**相对 SFZ 文件所在目录**解析
    // （`resolve_sample_path`），因此这里把装载时的路径带下去。
    let sfz_path = instrument.path.clone();
    let outcome = instrument.with_instrument(|parsed| {
        sfz::render(
            parsed,
            &notes,
            request.tone_hz,
            request.frames,
            request.sample_rate,
            Some(sfz_path.as_path()),
            &instrument.initial_cc,
        )
    })??;
    // 装载报告与试听结果必须**交叉核对**：真实鼓组在仓库里没有样本字节时，
    // `sample=*silence` 区域会把排程音符吸成 390 条内建静音，而 `render`
    // 自身的 cache 只看命中区域 ⇒ 看不到「整份乐器一条样本都没读到」。
    // 这里用 `SfzLoad` 的真实读数补上这一条：零读入 + 有失败 + 全静音试听
    // ⇒ 在编码前响亮拒绝，⛔ 不写出 9 MB 全零 WAV。
    // ⭐ 管理侧复验修正（T-FIX-1049）：装载失败只在与排程音符的键/力度范围
    // 重叠时才算「本该出声却没声源」。与排程无关区域的失败（例如只渲染
    // `*silence` 音高时另一音高的 `missing.wav`）不得误拒合法的内建静音渲染。
    let loaded_sample_failure_count = if instrument.sample_sources.is_empty() {
        instrument
            .regions
            .iter()
            .filter(|region| {
                !region.builtin_silence
                    && (region.sample_file_state.starts_with("unreadable")
                        || region.sample_file_state.starts_with("rejected"))
                    && notes.iter().any(|note| {
                        i32::from(note.pitch) >= region.key_low
                            && i32::from(note.pitch) <= region.key_high
                            && note.velocity >= region.velocity_low
                            && note.velocity <= region.velocity_high
                    })
            })
            .count()
    } else {
        0
    };
    if let Some(fault) = sfz::no_source_render_fault(&outcome, loaded_sample_failure_count) {
        return Err(fault);
    }
    // 编码**复用**与 `yeban_render_master` 同一份实现（`write_master_container`）：
    // 24-bit PCM + 同一份 TPDF 抖动 + 同一个容器写入器。`with_bext = false` 是
    // 两者唯一刻意的差别 —— 本工具不写 `bext`（无时间戳）⇒ 同一请求逐字节可复现。
    let (bytes, _container, header_bytes, payload_bytes, _date, _time, _reference, _history) =
        render::write_master_container(
            &outcome.samples,
            request.sample_rate,
            project,
            "wav",
            false,
            // SFZ 导出恒全程编码 ⇒ 抖动不跳相位（0 = 与此前逐字节相同）。
            0,
            &render::AdmMetadata::empty(),
        )?;
    let path = request.path.clone();
    Ok(Plan::RenderSfzWav {
        artifact: Box::new(sfz::SfzWavArtifact {
            request,
            path,
            bytes,
            header_bytes,
            payload_bytes,
            frames: outcome.frames,
            peak: outcome.peak,
            notes_scheduled: outcome.notes_scheduled,
            notes_unmatched: outcome.notes_unmatched,
            regions_used: outcome.regions_used,
            notes_silenced,
            notes_looping: outcome.notes_looping,
            notes_using_builtin_silence: outcome.notes_using_builtin_silence,
            notes_using_file_sample: outcome.notes_using_file_sample,
            notes_using_sine_fallback: outcome.notes_using_sine_fallback,
            sample_sources: outcome.sample_sources,
            sample_failures: outcome.sample_failures,
            sample_reads_truncated: outcome.sample_reads_truncated,
            sample_truncation: outcome.sample_truncation,
            sample_frames_loaded: outcome.sample_frames_loaded,
            // ⭐ `#223`：四类已知但不生效的区域参数（键进 `unsupported`）。
            notes_with_amplitude: outcome.notes_with_amplitude,
            notes_with_tune_cc: outcome.notes_with_tune_cc,
            notes_with_volume_cc: outcome.notes_with_volume_cc,
            notes_with_sample_span: outcome.notes_with_sample_span,
            // ⭐ `#273`：多于一条区域命中同一音符（本工具只取第一条）。
            notes_with_multiple_regions: outcome.notes_with_multiple_regions,
            notes_with_pan: outcome.notes_with_pan,
            // ⭐ 空排程诊断（只在 `notesScheduled == 0` 时进回执的 `notesEmpty`）。
            notes_in_project,
            notes_in_window,
            empty_schedule_reason,
        }),
    })
}

// ---------------------------------------------------------------------------
// apply：可变
// ---------------------------------------------------------------------------

/// 施加一个计划。**这是唯一会改变状态的入口。**
///
/// 签名里没有 `&ToolCall`：十个工具的执行参数全部在 `plan` 阶段就被消化成
/// [`Plan`] 的字段（`RenderMaster` 连渲染都做完了），因此 `apply` 不需要再看原始实参 ——
/// 少一个参数就少一条"`plan` 与 `apply` 读的实参不一致"的漂移路径。
///
/// # Errors
///
/// 领域失败 → [`Fault::Domain`]（走 `ToolResponse`）；
/// 实现级状况 → [`Fault::Impl`]（走 JSON-RPC 错误对象）。
pub fn apply(domain: &mut Domain, plan: Plan) -> Result<ToolResponse, Fault> {
    // **施加修订号**在进 `apply_inner` 之前就定：`plan` 的所有权要交给 `apply_inner`，
    // 而"这个计划可不可能改工程"是**计划自己的**事实（[`Plan::mutates_project`]），
    // 不需要看施加结果。失败的计划不推进（下面只在 `Ok` 时提交这个读数）。
    let mutates = plan.mutates_project();
    let outcome = apply_inner(domain, plan);
    if mutates && outcome.is_ok() {
        domain.apply_revision = domain.apply_revision.saturating_add(1);
    }
    // 会话运行态里那份**撤销游标镜像**在唯一可变入口处同步（见 `Domain::session`）。
    // 放在这里而不是每个 `apply_*` 里：漏一处就会漂移，而这里是**唯一**的入口。
    domain.sync_session();
    outcome
}

/// **宿主（形态 A 的 GUI）的写入口** —— `ROAD-M4-008` 选项 (a) 第二片。
///
/// 它做的事只有三件：① 从 `&Domain` 只读预读"这次会处理哪些 op"（与真做同一口径：
/// [`undo_session::undo_op_kinds`] / [`undo_session::redo_op_kinds`]）；
/// ② 把动作包成 [`Plan::Host`] 交给 [`apply`]（**唯一可变入口** —— 施加、推进
/// [`Domain::apply_revision`]、[`Domain::sync_session`] 全都在那里发生，本函数
/// 不重复任何一步）；③ 读施加后的显示态并组装 [`HostOutcome`]。
///
/// # Errors
///
/// 与 [`apply`] 同：没有活跃工程、没有可撤销/可重做的历史、op 施加失败，
/// 或提交不带任何 op。
pub fn apply_host_action(domain: &mut Domain, action: HostAction) -> Result<HostOutcome, Fault> {
    let before = domain.undo_display();
    let head_before = domain.active_head();
    let kind = HostKind::of(&action);
    let planned_op_kinds = match &action {
        HostAction::Undo { steps } => {
            undo_session::undo_op_kinds(domain.graph(), domain.undo_state(), *steps)
                .map_err(undo_refusal_to_fault)?
        }
        HostAction::Redo { steps } => {
            undo_session::redo_op_kinds(domain.graph(), domain.undo_state(), *steps)
                .map_err(undo_refusal_to_fault)?
        }
        HostAction::Commit { ops, .. } => {
            if ops.is_empty() {
                return Err(Fault::domain(
                    ErrorCode::InvalidParameterRange,
                    "宿主动作提交必须携带至少一个 op（空批不改工程）",
                ));
            }
            // 提交在会话里恰好包成一条 `Op::Batch`（见 [`undo_session::commit`]）——
            // 名字取自模型自己的 `Op::name()`，不手抄字符串。
            let batch = Op::Batch {
                ops: Vec::new(),
                description: String::new(),
            };
            vec![batch.name()]
        }
        // 采纳：将要施加的 op 名单**就是提案记录里那一批**（与真做同一个来源
        // [`merge_batch`]），因此界面上的"这次合并动了什么"不可能与图谱里的不一致。
        HostAction::MergeProposal { proposal_id, .. } => {
            let (_, snapshot) = proposal_for_host(domain, proposal_id)?;
            snapshot
                .ops
                .iter()
                .map(|stamped| stamped.op.name())
                .collect::<Vec<_>>()
        }
        // 放弃不施加任何 op（只改提案记录）。
        HostAction::RejectProposal { .. } => Vec::new(),
    };
    // **唯一可变入口。**
    apply(domain, Plan::Host(action))?;
    let after = domain.undo_display();
    // "这一步到底落没落"从**图谱的实际变化**里读，不从"我请求了什么"里推：
    // 已合并的提案再点一次采纳是幂等命中（[`apply_merge`] 的 `alreadyMerged` 分支），
    // 一位提交都不加，此时报 `steps = 1` / 一条提交身份就是假读数。
    let landed = kind == HostKind::Merge && domain.active_head() != head_before;
    Ok(HostOutcome {
        steps: match kind {
            HostKind::Commit => 1,
            HostKind::Merge => usize::from(landed),
            HostKind::Reject => 0,
            HostKind::History => before.undone.abs_diff(after.undone),
        },
        undone_total: after.undone,
        // 采纳的**幂等命中**一位都没施加 ⇒ "这次处理了哪些 op"必须如实为空。
        // 预读的那一批是"将要施加的名单"，把它原样报出去就成了"动了 7 条，实际动了 0 条"
        // —— 而 `steps` 已经是 0，两个读数互相打脸。
        op_kinds: if kind == HostKind::Merge && !landed {
            Vec::new()
        } else {
            planned_op_kinds.into_iter().map(str::to_owned).collect()
        },
        commit: match kind {
            HostKind::Commit => domain.active_head(),
            HostKind::Merge => {
                if landed {
                    domain.active_head()
                } else {
                    None
                }
            }
            HostKind::Reject | HostKind::History => None,
        },
        display: after,
    })
}

/// [`apply_host_action`] 施加的那一次动作属于哪一类（读数口径按类分派）。
///
/// 为什么要先记下它：动作本体要**移动**进 [`Plan::Host`]，而组装 [`HostOutcome`] 时
/// 还需要知道"这是提交还是采纳"。在这里做一次分类，比在 `apply` 之后再从
/// `ToolResponse` 的 JSON 里解析出来诚实（那条路就是界面侧解析工具响应）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostKind {
    /// 撤销 / 重做（移动游标，不动图谱）。
    History,
    /// 提交一批 op。
    Commit,
    /// 采纳提案（= 工具面的合并）。
    Merge,
    /// 放弃提案（只改记录）。
    Reject,
}

impl HostKind {
    fn of(action: &HostAction) -> Self {
        match action {
            HostAction::Undo { .. } | HostAction::Redo { .. } => Self::History,
            HostAction::Commit { .. } => Self::Commit,
            HostAction::MergeProposal { .. } => Self::Merge,
            HostAction::RejectProposal { .. } => Self::Reject,
        }
    }
}

/// **宿主的保存动作**（`ROAD-M4-008` 选项 (a)：单一写者会话）。
///
/// 它要证的那句话是：**控制面会话是唯一写者时，宿主的保存按钮也落到这同一个会话上。**
/// 因此它只做三件事：① 只读预读"这份工程现在会写出哪些字节"（[`save_material`]，与
/// `yeban_save_project` **同一个口径**）；② 在**同一个原子落盘入口**
/// [`store::write_project_atomic`] 上写出；③ 读回结构化读数 [`HostSaveOutcome`]。
///
/// ## 它不制造第二个写者，也不制造第二个推进点
///
/// - **不落回 `Plan` / `apply`**：保存**不改工程内容**，因此
///   [`Domain::apply_revision`] 在这里**不推进**（推进点仍然只有 [`apply`] 一处）。
///   它也不出现在 [`crate::tools::ToolCall`] 的契约里 —— 对外 JSON-RPC 面一位没变；
/// - **写入口与工具路径同一个**：字节由 [`save_material`] 产出、落盘由
///   [`store::write_project_atomic`] 完成 —— "写工程文档"仍然只有一份实现；
/// - **只对写会话开放**：`read_only` 是"这个会话可不可以写盘"的**唯一**事实源。
///   只读会话（内存样本 / 只读挂载）在这里同样被拒 —— 宿主保存**不是**绕过
///   `read_only` 的后门，它是"写会话的宿主落点"。
///
/// ## 目标路径可以不是会话路径
///
/// `--save-as` 语义（另存到别处）由此可行：容器字节来自**会话**（权威工程 + 图谱 +
/// 资产池），写出的目标由调用方给。只有目标与会话路径**逐字相同**时才更新内存里的
/// `saved_digest`（否则"未保存标记"会错误地声称另一个文件与内存一致）。
///
/// 另存目标**不是**无法之地：目标 ≠ 会话路径时，本函数在落盘前对目标取一次排他写锁
/// （T-FIX-497，与 `apply_open` / app 侧 `acquire_write_lock` 同一把锁、同一个函数
/// [`store::lock`]）。目标正被另一活会话持有 ⇒ `PROJECT_LOCKED`，一个字节都不写。
/// 目标与会话路径逐字相同时不重取 —— 会话已持有这把排他锁，而 `flock` 是 fd 粒度，
/// 同进程第二个 fd 再取同一把锁必然 `WouldBlock`（见 `lock.rs` 场景 ①）。
///
/// # Errors
///
/// 没有活跃工程、只读会话、工程 / 图谱序列化失败、容器层拒绝，或落盘 I/O 失败
/// （原样携带领域错误码，与工具路径同源）。另存目标被另一活会话持有 ⇒
/// `PROJECT_LOCKED`（见上）。
pub fn host_save_project(
    domain: &mut Domain,
    target: &Path,
    force: bool,
) -> Result<HostSaveOutcome, Fault> {
    let (material, changed, session_path) = {
        let active = domain.active.as_ref().ok_or_else(no_active_project)?;
        if active.read_only {
            return Err(Fault::domain(
                ErrorCode::IoError,
                format!(
                    "工程 `{}` 是只读打开的, 宿主保存动作拒绝落盘",
                    active.path.display()
                ),
            ));
        }
        let material = save_material(domain, true)?;
        // 与 `plan_save` 同一条变化口径：文档摘要或提案段摘要（T-FIX-43）。
        let changed = material.digest != active.saved_digest
            || material.proposals_digest != active.saved_proposals_digest;
        (material, changed, active.path.clone())
    };
    let SaveMaterial {
        bytes,
        digest,
        assets,
        history_commits,
        embedded,
        embedded_preset_count,
        embedded_preset_bytes,
        proposals_digest,
    } = material;
    // T-FIX-154：内嵌收集在下面两个分支里会被部分移动（map / added / pruned），
    // 所以在分支**之前**把缺失清单取出来，供两处 HostSaveOutcome 共用。
    let missing_samples = embedded.missing.clone();
    if !force && !changed {
        return Ok(HostSaveOutcome {
            path: target.to_path_buf(),
            bytes: bytes.len(),
            skipped: true,
            assets,
            history_commits,
            embedded_preset_count,
            embedded_preset_bytes,
            include_user_presets: true,
            digest,
            missing_samples,
            durability_warning: None,
        });
    }
    // T-FIX-497：另存目标的排他写锁（与 `apply_open` / app 侧 `acquire_write_lock`
    // 同一把锁、同一个函数 `store::lock`）。目标 ≠ 会话路径时，目标的锁无人持有
    // 也无人检查 —— 不取锁就写，等于让另存绕过 ROAD-M4-008 的单一写者。
    // 拿不到 ⇒ `PROJECT_LOCKED`，一个字节都不写；守卫在写盘全程持有，写完才释放。
    // 目标 == 会话路径时不重取：会话已持有这把排他锁，而 `flock` 是 fd 粒度，
    // 同进程第二个 fd 再取同一把锁必然 `WouldBlock`（见 `lock.rs` 场景 ①），
    // 重取会把"保存到自己路径"误判成被锁。比较口径与下面 `saved_digest` 的
    // 更新分支同一条（逐字路径相等）。
    let _target_lock = if target != session_path.as_path() {
        Some(store::lock(target, store::LockMode::ExclusiveWrite)?)
    } else {
        None
    };
    let durability = store::write_project_atomic_with_durability(target, &bytes)?;
    if session_path.as_path() == target
        && let Some(active) = domain.active.as_mut()
    {
        active.saved_digest.clone_from(&digest);
        active.saved_proposals_digest.clone_from(&proposals_digest);
        // 内嵌安装（与 `apply_save` 同一条；只在写回会话自身路径时安装 ——
        // 另存到别处时会话仍指向旧路径，表与池不动）。
        active.project.embedded_samples = embedded.map;
        for (hash, bytes) in embedded.added {
            active.assets.insert(hash, bytes);
        }
        for hash in embedded.pruned {
            active.assets.remove(&hash);
        }
    }
    Ok(HostSaveOutcome {
        path: target.to_path_buf(),
        bytes: bytes.len(),
        skipped: false,
        assets,
        history_commits,
        embedded_preset_count,
        embedded_preset_bytes,
        include_user_presets: true,
        digest,
        missing_samples,
        // T-FIX-498：已提交 + 持久化警告（不是失败）；完全落盘时为 None。
        durability_warning: durability.warning().map(str::to_owned),
    })
}

/// [`Plan::Host`] 的施加：**复用**工具路径的那两个函数（撤销 / 重做），
/// 以及本文件里唯一的宿主动作提交实现。
///
/// 采纳 / 放弃**不在这里实现**：它们构造并分派到工具面同一个 `Plan`
/// （[`merge_plan`] / [`reject_plan`] + [`apply_plan_model`]），因此
/// "提案被采纳"这件事的语义（多父合并提交、`base_digest` 冲突判定、幂等命中、
/// 提案状态迁移）只有一份。⛔ 界面上不许长出第二套合并。
fn apply_host_plan(domain: &mut Domain, action: HostAction) -> Result<ToolResponse, Fault> {
    match action {
        // 与 `yeban_undo` / `yeban_redo` **同一个**施加函数、同一份响应形状。
        HostAction::Undo { steps } => apply_undo(domain, steps),
        HostAction::Redo { steps } => apply_redo(domain, steps),
        HostAction::Commit {
            now_ms,
            origin,
            message,
            ops,
        } => apply_host_commit(domain, now_ms, origin, message, ops),
        // 与 `yeban_merge_proposal` 同一个计划构造点 + 同一个施加函数（`apply_merge`）。
        // 提交血缘也因此相同：`OpOrigin::McpProposal`，⛔ 不是 `UserUi` ——
        // "谁按下的按钮"与"这条提交并了谁"是两条轴，不能因为换了入口就改写前者。
        HostAction::MergeProposal {
            proposal_id,
            commit_message,
        } => {
            let (id, _) = proposal_for_host(domain, &proposal_id)?;
            let plan = merge_plan(domain, id, commit_message)?;
            apply_plan_model(domain, plan)
        }
        HostAction::RejectProposal {
            proposal_id,
            reason,
        } => {
            let (id, _) = proposal_for_host(domain, &proposal_id)?;
            let plan = reject_plan(domain, id, reason)?;
            apply_plan_model(domain, plan)
        }
    }
}

/// 宿主动作的一次提交：**恰好**一条 `Op::Batch` 提交（= 一步撤销），与
/// [`undo_session::commit`] 同一条路 —— 逆操作仍由模型提供，本层不写第二份。
fn apply_host_commit(
    domain: &mut Domain,
    now_ms: u64,
    origin: OpOrigin,
    message: String,
    ops: Vec<Op>,
) -> Result<ToolResponse, Fault> {
    if ops.is_empty() {
        return Err(Fault::domain(
            ErrorCode::InvalidParameterRange,
            "宿主动作提交必须携带至少一个 op（空批不改工程）",
        ));
    }
    undo_session::check_batch_size(ops.len()).map_err(undo_refusal_to_fault)?;
    let id = {
        let Domain {
            active,
            graph,
            undo,
            ..
        } = domain;
        let active = active.as_mut().ok_or_else(no_active_project)?;
        undo_session::commit(
            graph.make_mut(),
            &mut active.project,
            undo,
            CommitRequest {
                now_ms,
                origin,
                message,
                ops,
            },
        )
        .map_err(undo_refusal_to_fault)?
    };
    let display = domain.undo_display();
    Ok(ToolResponse::success(serde_json::json!({
        "committed": true,
        "commit": id.to_canonical_string(),
        "cursorPersisted": false,
        "after": undo_display_value(&display),
    })))
}

/// [`apply`] 的本体（同步会话态的那一步在外面，见上）。
///
/// ⭐ `ADR-0032` **D2**：这一层同时是**每条成功回执的唯一注入点** —— 先按计划算出
/// 提交模型，再把整批 `apply_*` 交出去的结果包一层。做成 wrapper 而不是写进各个
/// `apply_*` 的理由就是本票要治的病：逐处手写必然漏一处。
fn apply_inner(domain: &mut Domain, plan: Plan) -> Result<ToolResponse, Fault> {
    let model = commit_model_of(&plan);
    apply_plan_model(domain, plan).map(|response| response.with_commit_model(model))
}

/// 成功回执 `commitModel` 的**全部**合法取值（`ADR-0032` **D1**）。
///
/// 与 `tools::TOOL_COUNT` 同一口径：取值集合是**读数**，加一条必须**故意**改这里
/// 与 `tests/commit_model.rs` 的判据（那条判据钉的就是"恰好四条"）。
pub const COMMIT_MODEL_VALUES: [&str; 4] = ["proposal", "proposalAutoMerged", "direct", "none"];

/// 一个计划属于哪一种提交模型（`ADR-0032` **D1** 的映射表，`commitModel` 的唯一来源）。
///
/// `match` 对 [`Plan`] **穷尽** ⇒ 以后新增变体若没在这里表态就**编不过**：这就是防漂移的
/// 机械防线，与 `ADR-0031`"词汇表是唯一权威面"同一条思路。
///
/// 三条边界口径（照抄 `ADR-0032` D1，⛔ 不要在这里发明新读法）：
/// - `Plan::Merge` ⇒ `direct`。它就是"合并这一步"，要说的一句话是"工程当场变了、
///   没有下一步"，⛔ 不是再回到 `proposal` 语义里。
/// - `none` 只说"没有提交"，⛔ 不说"没有副作用" —— 渲染落盘、启动场景、会话态装载
///   都写在工程之外，那条轴由既有字段（`sideEffect` / `appliedInOfflineRender` /
///   文件路径 / `commitDelta`）继续说。
/// - `direct` 同理只说"**当场生效、⛔ 不需要再去合并**"，⛔ 不等于"必然新增一条提交"
///   （`LoadSfz` 改的是会话态、`Undo` 移动的是游标）；提交数请读 `commitDelta`。
#[must_use]
pub fn commit_model_of(plan: &Plan) -> &'static str {
    match plan {
        // 提案家族：`autoMerge` 把同一条轴上的两种收尾分开（`ADR-0029`）。
        Plan::Propose { auto_merge, .. } | Plan::OtcpDeliver { auto_merge, .. } => {
            if *auto_merge {
                "proposalAutoMerged"
            } else {
                "proposal"
            }
        }
        // 当场生效、没有"下一步去合并"。
        Plan::Merge { .. }
        | Plan::EditAutomation { .. }
        | Plan::Undo { .. }
        | Plan::Redo { .. }
        | Plan::ImportAudio { .. }
        | Plan::ImportMidi(_)
        | Plan::ImportMusicxml(_)
        | Plan::LoadSfz { .. }
        | Plan::AraBind { .. }
        | Plan::AraUnbind { .. } => "direct",
        // SVS 落轨：真登记才算当场生效；只取回 / 预览 / 幂等命中 = 没有提交。
        Plan::SvsAudio { import, .. } => {
            if import.as_ref().is_some_and(|import| !import.ops.is_empty()) {
                "direct"
            } else {
                "none"
            }
        }
        // 宿主动作里除了"放弃提案"都是当场生效；放弃与 `Plan::Reject` 同一读数
        // （只改记录, 不产生任何提交）。
        Plan::Host(action) => match action {
            HostAction::RejectProposal { .. } => "none",
            HostAction::Undo { .. }
            | HostAction::Redo { .. }
            | HostAction::Commit { .. }
            | HostAction::MergeProposal { .. } => "direct",
        },
        // 自动相位对齐：有补偿提案时与 `Propose` 同一款；只测量 = 没有提交。
        Plan::PhaseAlignAuto {
            draft, auto_merge, ..
        } => {
            if draft.is_some() {
                if *auto_merge {
                    "proposalAutoMerged"
                } else {
                    "proposal"
                }
            } else {
                "none"
            }
        }
        // 不产生任何提交：只读读数、渲染/导出到文件、容器与会话操作、硬件探针。
        Plan::Open(..)
        | Plan::Save { .. }
        | Plan::Close { .. }
        | Plan::Query { .. }
        | Plan::Diagnostics { .. }
        | Plan::Reject { .. }
        | Plan::RenderMaster { .. }
        | Plan::RenderMasterStart { .. }
        | Plan::RenderMasterStatus { .. }
        | Plan::EngineState { .. }
        | Plan::LaunchScene { .. }
        | Plan::ListProposals { .. }
        | Plan::AuditionProposal { .. }
        | Plan::ListInstruments { .. }
        | Plan::SavePreset { .. }
        | Plan::ExportMidi { .. }
        | Plan::ExportMusicxml { .. }
        | Plan::RenderSfzWav { .. }
        | Plan::AraRender { .. }
        | Plan::ExportStems { .. }
        | Plan::RecordWav { .. }
        | Plan::ExportLogic { .. }
        | Plan::ExportAls { .. }
        | Plan::MidiInputProbe { .. }
        | Plan::SvsSubmit { .. }
        | Plan::SvsJob { .. }
        | Plan::OtcpSubmit { .. }
        | Plan::OtcpJob { .. }
        | Plan::OtcpNotes { .. }
        | Plan::SongOverview { .. }
        | Plan::CompareSongSnapshots { .. } => "none",
    }
}

/// [`apply_inner`] 的本体：对**每个** `Plan` 变体的唯一一次施加。
fn apply_plan_model(domain: &mut Domain, plan: Plan) -> Result<ToolResponse, Fault> {
    match plan {
        Plan::Open(request) => apply_open(domain, *request),
        Plan::Save {
            path,
            save_as,
            bytes,
            digest,
            force,
            changed,
            embedded,
            embedded_preset_count,
            embedded_preset_bytes,
            include_user_presets,
            proposals_digest,
            ..
        } => apply_save(
            domain,
            &path,
            &bytes,
            digest,
            force,
            changed,
            SaveEmbeds {
                samples: embedded,
                presets: EmbeddedPresetReceipt {
                    count: embedded_preset_count,
                    bytes: embedded_preset_bytes,
                    included: include_user_presets,
                },
                proposals_digest,
                save_as,
            },
        ),
        Plan::Close {
            save_first,
            save,
            path,
            discarded_dirty,
        } => apply_close(domain, save_first, save, path, discarded_dirty),
        Plan::Query { data } => Ok(ToolResponse::success(data)),
        Plan::Propose {
            draft,
            include_ops,
            warnings,
            auto_merge,
            merge_commit_message,
            sfz_load,
            param_echoes,
            sampler_warnings,
            clip_receipt,
            sound_sources,
            resolved_ids,
        } => apply_propose(
            domain,
            *draft,
            include_ops,
            &warnings,
            auto_merge,
            merge_commit_message,
            sfz_load.map(|load| *load),
            &param_echoes,
            &sampler_warnings,
            &clip_receipt,
            &sound_sources,
            &resolved_ids,
        ),
        Plan::Merge {
            proposal_id,
            commit_message,
            snapshot,
        } => apply_merge(domain, proposal_id, &commit_message, &snapshot),
        Plan::Reject {
            proposal_id,
            reason,
            snapshot,
        } => apply_reject(domain, proposal_id, &reason, &snapshot),
        Plan::RenderMaster { artifact } => {
            apply_render(*artifact, render_pending_attachment(domain))
        }
        Plan::RenderMasterStart {
            request,
            contributions,
        } => apply_render_start(domain, *request, contributions),
        Plan::RenderMasterStatus { render_id } => apply_render_status(domain, &render_id),
        Plan::Undo { steps, .. } => apply_undo(domain, steps),
        Plan::Redo { steps, .. } => apply_redo(domain, steps),
        // 宿主动作（`ROAD-M4-008` 选项 (a) 第二片）：`plan` 永不产出它，只有
        // [`apply_host_action`] 会构造它 —— 施加走的就是这条同一的链。
        Plan::Host(action) => apply_host_plan(domain, action),
        Plan::EditAutomation { edit } => automation::apply(domain, &edit),
        // 只读：`plan` 已经把读数组装好了，`apply` 原样返回（一位都不改）。
        Plan::EngineState { data } => Ok(ToolResponse::success(data)),
        // 场景启动：只把请求放进宿主队列（**不改工程文档**）；`queued` 在这里
        // 从 `false` 变成 `true` —— `applied` 仍然恒为 `false`（量化启动在未来生效）。
        Plan::LaunchScene { request, mut data } => {
            if !domain.queue_scene_launch(request) {
                // `plan` 已经检查过容量与 attach 位；走到这里只可能是同一把锁内的
                // 竞态（例如宿主刚 detach）。仍然响亮拒绝，⛔ 不假装已排队。
                return Err(Fault::domain_with_data(
                    ErrorCode::Busy,
                    "场景启动队列拒绝入队（宿主口已断开或队列已满）",
                    serde_json::json!({
                        "reason": "sceneLaunchQueueFull",
                        "hostAttached": domain.scene_launch_host_attached(),
                        "pending": domain.pending_scene_launch_count(),
                    }),
                ));
            }
            if let Some(object) = data.as_object_mut() {
                object.insert("queued".to_owned(), Value::from(true));
            }
            Ok(ToolResponse::success(data))
        }
        // 只读：清单在 `plan` 里就组装好了（`apply` 一位都不改）。
        Plan::ListProposals { data } => Ok(ToolResponse::success(data)),
        // 只读：渲染已在 plan（&Domain）完成，apply 只把字节回执交出去。
        Plan::AuditionProposal { data } => Ok(ToolResponse::success(data)),
        Plan::ListInstruments { data } => Ok(ToolResponse::success(data)),
        Plan::SavePreset {
            preset,
            path,
            overwritten,
            track_id,
        } => apply_save_preset(&preset, &path, overwritten, &track_id),
        Plan::ImportAudio { import } => import_audio::apply(domain, &import),
        Plan::SvsSubmit { data } => Ok(ToolResponse::success(data)),
        Plan::SvsJob { data } => Ok(ToolResponse::success(data)),
        Plan::OtcpSubmit { data } => Ok(ToolResponse::success(data)),
        Plan::OtcpJob { data } => Ok(ToolResponse::success(data)),
        Plan::OtcpNotes { data } => Ok(ToolResponse::success(data)),
        Plan::OtcpDeliver {
            draft,
            include_ops,
            warnings,
            auto_merge,
            merge_commit_message,
            asset_bytes,
            job_id,
        } => otcp::apply_deliver(
            domain,
            *draft,
            include_ops,
            &warnings,
            auto_merge,
            merge_commit_message,
            asset_bytes,
            &job_id,
        ),
        Plan::PhaseAlignAuto {
            data,
            draft,
            include_ops,
            warnings,
            auto_merge,
            merge_commit_message,
        } => phase_align_auto::apply_phase_align_auto(
            domain,
            data,
            draft,
            include_ops,
            &warnings,
            auto_merge,
            merge_commit_message,
        ),
        // 只读：总览在 `plan` 里就组装好了，`apply` 原样回传（一位都不改）。
        Plan::SongOverview { data } => Ok(ToolResponse::success(data)),
        // 只读：Diff 在 `plan` 里就组装好了，`apply` 原样回传（一位都不改、不落盘）。
        Plan::CompareSongSnapshots { data } => Ok(ToolResponse::success(data)),
        Plan::SvsAudio { import, report } => svs::apply_svs_audio(domain, import, report),
        Plan::Diagnostics { export } => diagnostics::apply(domain, &export),
        // T-FIX-1131：无 path = 只读 base64 内联回传（原样，不落盘）；
        // 有 path = 复用与 render/master/stems 同一把尺子原子落盘，回执带 durabilityWarning。
        // 落盘目标在 plan 已过 guard_output_path 预检，这里只写。
        Plan::ExportMidi { export, path } => match path {
            Some(path) => {
                let data = export.data();
                apply_export_artifact(&path, &export.bytes, data)
            }
            None => Ok(ToolResponse::success(export.data())),
        },
        Plan::ExportMusicxml { export, path } => match path {
            Some(path) => {
                let data = export.data();
                apply_export_artifact(&path, export.xml.as_bytes(), data)
            }
            None => Ok(ToolResponse::success(export.data())),
        },
        Plan::ImportMidi(import) => import_midi::apply(domain, &import),
        Plan::ImportMusicxml(import) => import_musicxml::apply(domain, &import),
        // 只读：读数在 `plan` 里就收完了，`apply` 原样回传（一位都不改、不落盘）。
        Plan::MidiInputProbe { report } => Ok(ToolResponse::success(report.data())),
        Plan::LoadSfz { load } => apply_load_sfz(domain, *load),
        Plan::RenderSfzWav { artifact } => apply_render_sfz_wav(&artifact),
        Plan::AraBind {
            plugin_path,
            plugin_id,
            wav_path,
            pcm,
            estimated_bytes,
            tempo_bpm,
            loop_iterations,
            muted,
        } => apply_ara_bind(
            domain,
            AraBindRequest {
                plugin_path,
                plugin_id,
                wav_path,
                pcm,
                estimated_bytes,
                tempo_bpm,
                loop_iterations,
                muted,
            },
        ),
        Plan::AraRender {
            session_id,
            out_path,
            block_frames,
        } => apply_ara_render(domain, &session_id, &out_path, block_frames),
        Plan::AraUnbind { session_id } => apply_ara_unbind(domain, &session_id),
        Plan::ExportStems { batch } => stems::write(&batch).map(ToolResponse::success),
        Plan::RecordWav { artifact } => apply_record_wav(&artifact),
        Plan::ExportLogic { artifact } => export_logic::apply(&artifact),
        Plan::ExportAls { artifact } => export_als::apply(&artifact),
    }
}

/// 撤销 / 重做响应里那份**模型读数**（界面与工具同源：`Domain::undo_display`）。
fn undo_display_value(display: &undo_session::UndoDisplay) -> Value {
    serde_json::json!({
        // T-FIX-2005299：无分支时 branch 为 null + branchPresent false，⛔ 不拿 "main" 冒充。
        "branch": display.branch_present.then(|| display.branch.clone()),
        "branchPresent": display.branch_present,
        "head": display.head.map(|head| head.to_canonical_string()),
        "commitCount": display.commit_count,
        "branchCount": display.branch_count,
        "undone": display.undone,
        "undoable": display.undoable,
        "canUndo": display.can_undo,
        "canRedo": display.can_redo,
        "historyOps": display.history_ops,
        "historyEstimatedBytes": display.history_estimated_bytes,
        "historyMaxCommits": display.history_max_commits,
        "historyPrunedTotal": display.history_pruned_total,
    })
}

/// `yeban_undo` 的施加 [ADR-0001 **D45**]。
///
/// 逆操作的施加**只有一条路**：`crate::undo_session::undo` → `CommitGraph::undo_with`。
/// 游标是会话运行态，因此响应里明确标 `cursorPersisted: false`
/// （判据 `the_cursor_never_reaches_the_project_container` 用逐字节证据钉住它）。
fn apply_undo(domain: &mut Domain, steps: usize) -> Result<ToolResponse, Fault> {
    let display_before = domain.undo_display();
    let outcome = {
        let Domain {
            active,
            graph,
            undo,
            ..
        } = domain;
        let active = active.as_mut().ok_or_else(no_active_project)?;
        undo_session::undo(graph, &mut active.project, undo, steps)
            .map_err(undo_refusal_to_fault)?
    };
    let display_after = domain.undo_display();
    let digest = domain.active_project().map_or(Value::Null, |project| {
        store::serialize_project(project)
            .ok()
            .map_or(Value::Null, |json| {
                Value::from(store::digest_of(json.as_bytes()))
            })
    });
    // T-FIX-864：钳位语义不变，但请求步数 ≠ 实际步数必须**响亮**回执 ——
    // `steps:10000` 撤空全部历史却只回一句 success 是静默吞掉用户的输入。
    // ⚠ 只在真钳位时带 `clamped` 键：正常步数逐字保持既有回执形状。
    let mut data = serde_json::json!({
        "undone": true,
        "requestedSteps": steps,
        "steps": outcome.steps,
        "undoneTotal": outcome.undone_total,
        "opKinds": outcome.op_kinds,
        "branch": display_after.branch,
        "projectDigest": digest,
        "cursorPersisted": false,
        "before": undo_display_value(&display_before),
        "after": undo_display_value(&display_after),
    });
    if steps != outcome.steps {
        data["clamped"] = serde_json::Value::from(true);
    }
    Ok(ToolResponse::success(data))
}

/// `yeban_redo` 的施加 [ADR-0001 **D45**]：按**正向** `Op::apply` 把刚撤销的 op 再打一次。
fn apply_redo(domain: &mut Domain, steps: usize) -> Result<ToolResponse, Fault> {
    let display_before = domain.undo_display();
    let outcome = {
        let Domain {
            active,
            graph,
            undo,
            ..
        } = domain;
        let active = active.as_mut().ok_or_else(no_active_project)?;
        undo_session::redo(graph, &mut active.project, undo, steps)
            .map_err(undo_refusal_to_fault)?
    };
    let display_after = domain.undo_display();
    let digest = domain.active_project().map_or(Value::Null, |project| {
        store::serialize_project(project)
            .ok()
            .map_or(Value::Null, |json| {
                Value::from(store::digest_of(json.as_bytes()))
            })
    });
    // T-FIX-864：与 `apply_undo` 同口径 —— `plan_redo` 同样会 clamp（含
    // 请求 0 步被抬到 1 步），钳位时响亮回 `clamped:true`，正常步数不带该键。
    let mut data = serde_json::json!({
        "redone": true,
        "requestedSteps": steps,
        "steps": outcome.steps,
        "undoneTotal": outcome.undone_total,
        "opKinds": outcome.op_kinds,
        "branch": display_after.branch,
        "projectDigest": digest,
        "cursorPersisted": false,
        "before": undo_display_value(&display_before),
        "after": undo_display_value(&display_after),
    });
    if steps != outcome.steps {
        data["clamped"] = serde_json::Value::from(true);
    }
    Ok(ToolResponse::success(data))
}

/// `yeban_render_master` 的施加：把**已经渲染好**的容器字节原子落盘。
///
/// 渲染本身在 `plan` 里完成（只读），这里只有一次 [`store::write_project_atomic`] ——
/// 即 `ARCH-SEC-004` 的同目录临时文件 + `fsync` + `rename`。失败时原文件不受影响、
/// 临时文件被清理，**不会留下半个母带**。
fn apply_render(
    artifact: render::RenderArtifact,
    pending: Option<Value>,
) -> Result<ToolResponse, Fault> {
    let mut data = artifact.response_data();
    if let Some(pending) = pending
        && let Value::Object(map) = &mut data
    {
        let warning = pending["warning"].clone();
        let blocking = warning["blocking"].as_bool().unwrap_or(false);
        map.insert(
            "pendingProposals".to_owned(),
            pending["pendingProposals"].clone(),
        );
        if blocking || pending["nextStep"].is_object() {
            map.insert("nextStep".to_owned(), pending["nextStep"].clone());
        }
        let warnings = map
            .entry("warnings")
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(warnings) = warnings {
            warnings.push(warning);
        }
    }
    apply_export_artifact(&artifact.path, &artifact.bytes, data)
}

/// `yeban_render_master_start` 的施加：生成任务身份并启动后台线程，**立即返回**。
///
/// 工程、资产池、已校验请求、时钟都在启动时刻取一致快照；后台线程只持有这份
/// 快照，不借 `Domain`。线程执行的是与同步工具相同的 `render::build` / 逐轨贡献
/// / `apply_render`，因此完成后 `result.path` / `result.sha256` 与同步渲染一致。
fn apply_render_start(
    domain: &mut Domain,
    request: render::RenderRequest,
    contributions: render_task::ContributionsPlan,
) -> Result<ToolResponse, Fault> {
    let project = require_active(domain)?.clone();
    let project_path = domain
        .active_path()
        .ok_or_else(no_active_project)?
        .to_path_buf();
    let now_ms = domain.now_ms();
    let assets = domain.asset_snapshot();
    let render_id = EntityId::new().to_canonical_string();
    let request_value = request.to_value();
    let contributions_value = contributions.to_value(0, 0, None);
    let state = render_task::TaskState::new(render_id.clone(), now_ms, contributions);
    let task = domain.render_tasks.insert(state);
    let worker_task = Arc::clone(&task);
    let spawned = std::thread::Builder::new()
        .name(format!("yeban-render-{render_id}"))
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                perform_render_task(
                    &project,
                    &project_path,
                    &request,
                    now_ms,
                    &assets,
                    &worker_task,
                )
            }));
            let mut state = render_task::lock(&worker_task);
            match outcome {
                Ok(Ok(data)) => state.mark_done(data),
                Ok(Err(fault)) => state.mark_failed(render_task::failure_from_fault(&fault)),
                Err(_) => state.mark_failed(render_task::panic_reason()),
            }
        });
    if let Err(error) = spawned {
        domain.render_tasks.remove(&render_id);
        return Err(Fault::domain_with_data(
            ErrorCode::RenderFailed,
            format!("无法启动渲染后台线程: {error}"),
            render_task::spawn_failure_reason(&error.to_string()),
        ));
    }
    Ok(ToolResponse::success(serde_json::json!({
        "renderId": render_id,
        "state": "rendering",
        "phase": "master",
        "contributions": contributions_value,
        "request": request_value,
        "statusTool": "yeban_render_master_status",
        "pollAfterMs": 1000,
        "note": "The render runs in the background. Query yeban_render_master_status with this \
                 renderId; never infer completion from a client timeout.",
    })))
}

/// 后台线程的一次完整渲染（与同步 `yeban_render_master` 同一实现）。
fn perform_render_task(
    project: &YebanProjectV1,
    project_path: &std::path::Path,
    request: &render::RenderRequest,
    now_ms: u64,
    assets: &std::collections::BTreeMap<AssetHash, Vec<u8>>,
    task: &Arc<std::sync::Mutex<render_task::TaskState>>,
) -> Result<Value, Fault> {
    render_task::lock(task).set_phase(render_task::Phase::Master);
    let mut artifact = render::build(project, project_path, request, now_ms, assets)?;
    if request.contributions {
        render_task::lock(task).set_phase(render_task::Phase::Contributions);
        artifact.contributions = Some(render::track_contributions_with_progress(
            project,
            project_path,
            &artifact,
            request,
            now_ms,
            assets,
            &mut |tracks_completed, _tracks_total, extra_renders_completed, current_track| {
                render_task::lock(task).set_contribution_progress(
                    extra_renders_completed,
                    tracks_completed,
                    current_track,
                );
            },
        )?);
    }
    render_task::lock(task).set_phase(render_task::Phase::Writing);
    match apply_render(artifact, None)?.with_commit_model("none") {
        ToolResponse::Success { data } => Ok(data),
        ToolResponse::Failure { .. } => unreachable!("apply_render 只返回成功"),
    }
}

/// `yeban_render_master_status` 的施加：读任务快照（未知 id 已在 `plan` 响亮失败）。
fn apply_render_status(domain: &Domain, render_id: &str) -> Result<ToolResponse, Fault> {
    let task = domain
        .render_tasks
        .get(render_id)
        .ok_or_else(|| render_not_found(domain, render_id))?;
    Ok(ToolResponse::success(render_task::lock(&task).snapshot()))
}

/// `RENDER_NOT_FOUND` 的载荷（带上已知 `renderId` 与修正方向）。
fn render_not_found(domain: &Domain, render_id: &str) -> Fault {
    Fault::domain_with_data(
        ErrorCode::EntityNotFound,
        format!("renderId `{render_id}` 不存在"),
        serde_json::json!({
            "reason": "renderNotFound",
            "renderId": render_id,
            "knownRenderIds": domain.render_tasks.ids(),
            "correctiveHint": "先用 yeban_render_master_start 启动渲染并保存返回的 renderId；\
                               未知 id 不会被静默等待或当成成功。",
        }),
    )
}

/// 保存回执的未合并提案读数：数量、可寻址 id，并说明主分支内容没有因保存而改变。
fn pending_proposals_value(domain: &Domain) -> Option<Value> {
    let proposals = domain.open_proposals();
    if proposals.is_empty() {
        return None;
    }
    let proposal_ids: Vec<Value> = proposals
        .iter()
        .map(|proposal| Value::from(proposal.id.to_canonical_string()))
        .collect();
    Some(serde_json::json!({
        "count": proposals.len(),
        "proposalIds": proposal_ids,
        "mainBranchContentChangedBySave": false,
        "note": "本次保存已持久化未合并提案段；主分支文档内容未被提案改变，合并后才进主分支。",
    }))
}

/// 主分支**已排程**的可闻内容读数：MIDI 音符数与音频片段数（只看未静音摆放）。
/// `clipsRendered` 只统计音频片段，⛔ 不能拿它冒充全部内容读数。
fn main_branch_content_counts(domain: &Domain) -> Option<Value> {
    let project = domain.active_project()?;
    let mut notes = 0u64;
    let mut audio_clips = 0u64;
    for track in project.tracks.values() {
        for placement in track.clips.values().filter(|placement| !placement.muted) {
            let Some(clip) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            match &clip.content {
                ClipContent::Midi { notes: midi } => notes += midi.len() as u64,
                ClipContent::Audio { .. } => audio_clips += 1,
            }
        }
    }
    Some(serde_json::json!({
        "notes": notes,
        "audioClips": audio_clips,
        "audible": notes > 0 || audio_clips > 0,
    }))
}

/// 渲染回执的未合并提案附件：明确说明本次只含主分支，并给出合并入口。
fn render_pending_attachment(domain: &Domain) -> Option<Value> {
    let proposals = domain.open_proposals();
    if proposals.is_empty() {
        return None;
    }
    let proposal_ids: Vec<Value> = proposals
        .iter()
        .map(|proposal| Value::from(proposal.id.to_canonical_string()))
        .collect();
    let first_id = proposal_ids.first().cloned().unwrap_or(Value::Null);
    let content = main_branch_content_counts(domain)
        .unwrap_or_else(|| serde_json::json!({"notes": 0, "audioClips": 0, "audible": false}));
    let blocking = !content["audible"].as_bool().unwrap_or(false);
    let message = if blocking {
        "主分支没有可闻的排程内容（音符与音频片段均为 0），且仍有未合并提案；本次渲染为空，先合并提案再渲染。"
    } else {
        "本次渲染只含主分支内容，未包含未合并提案；合并提案后需重新渲染。"
    };
    Some(serde_json::json!({
        "pendingProposals": {
            "count": proposals.len(),
            "proposalIds": proposal_ids,
            "mainBranchContent": content,
        },
        "warning": {
            "kind": "pendingProposals",
            "count": proposals.len(),
            "proposalIds": proposals.iter().map(|proposal| Value::from(proposal.id.to_canonical_string())).collect::<Vec<_>>(),
            "blocking": blocking,
            "message": message,
        },
        "nextStep": {
            "action": message,
            "tool": "yeban_merge_proposal",
            "arguments": {"proposalId": first_id},
        },
    }))
}

/// 渲染失败回执同样带未合并提案读数（T-FIX-1150 的缺口）。
///
/// 成功路径由 `apply_render` + [`render_pending_attachment`] 挂附件；失败时
/// `plan` 根本到不了 `apply`，`RENDER_FAILED` 的 `error.data` 里只有失败
/// 本身的原因。调用方在最需要知道"还有未保存提案"的失败时刻看不到计数。
/// 因此在 `plan_render_master` 的失败出口上同样挂附件，与成功路径同口径：
/// `pendingProposals` + `warnings` 里压一条 `pendingProposals` 警告；
/// 只有主分支无可闻内容（`blocking`）时才把 `nextStep` 换成合并入口——
/// 其它失败原因（缺资产、响度未达标……）的 `nextStep` 仍指向本次失败的
/// 纠正动作，不被合并入口盖掉。
fn attach_render_pending(domain: &Domain, fault: Fault) -> Fault {
    let Some(pending) = render_pending_attachment(domain) else {
        return fault;
    };
    let Fault::Domain {
        code,
        message,
        data,
    } = fault
    else {
        return fault;
    };
    let mut data = data.unwrap_or_else(|| serde_json::json!({}));
    if let Value::Object(map) = &mut data {
        map.insert(
            "pendingProposals".to_owned(),
            pending["pendingProposals"].clone(),
        );
        let warning = pending["warning"].clone();
        let blocking = warning["blocking"].as_bool().unwrap_or(false);
        let warnings = map
            .entry("warnings".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(warnings) = warnings {
            warnings.push(warning);
        }
        if blocking {
            map.insert("nextStep".to_owned(), pending["nextStep"].clone());
        }
    }
    Fault::domain_with_data(code, message, data)
}

/// ⭐ T-FIX-986：渲染 / 母带 SFZ / 录音三路导出共用的落盘＋回执口径。
/// 与保存、分轨同一把尺子：走 [`store::write_project_atomic_with_durability`]，
/// 把 `Durability::Warning`（文件已替换但目录项未确认持久化）写进
/// `data.durabilityWarning`；完全落盘时为 `null`，⛔ 不当成保存失败。
fn apply_export_artifact(
    path: &std::path::Path,
    bytes: &[u8],
    data: Value,
) -> Result<ToolResponse, Fault> {
    let durability = store::write_project_atomic_with_durability(path, bytes)?;
    Ok(ToolResponse::success(with_durability_warning(
        data, durability,
    )))
}

/// 把落盘的持久化读数并进回执（无警告 ⇒ `null`，与保存路径逐字同口径）。
fn with_durability_warning(mut data: Value, durability: store::Durability) -> Value {
    let warning = durability.warning().map(Value::from).unwrap_or(Value::Null);
    if let Value::Object(map) = &mut data {
        map.insert("durabilityWarning".to_owned(), warning);
    }
    data
}

/// 把一份已解析的装载登记进会话 registry（`yeban_load_sfz` 与预制应用的
/// 播种登记共用同一条路）。
///
/// 内容寻址：同一份文本（同一个 SHA-256）已经在 registry 里时**不重复插入**
/// （不覆盖旧条目 —— 旧条目的路径可能来自另一个位置，覆盖会让调用方看到
/// 的 `path` 与它装载时的路径不一致；同理，复用时本次的 `sampleHz` / 路径 /
/// `initialCc` 都不生效，以登记时的那份为准）。
///
/// 返回 `true` = 本次真的登记了新条目；`false` = 同摘要已在册、未动。
fn register_sfz_load(domain: &mut Domain, load: sfz::SfzLoad) -> bool {
    if domain.sfz_instrument_by_digest(&load.digest).is_some() {
        return false;
    }
    let id = load.id;
    domain.sfz_instruments.insert(id, load);
    // 单调推进下一个 id：只在**真的登记**了新条目时前进（复用不消耗 id）。
    domain.sfz_next_id = domain.sfz_next_id.max(id.saturating_add(1));
    true
}

/// `yeban_load_sfz` 的施加：把**已经解析好**的装载产物登记进会话 registry。
///
/// 内容寻址：同一份文本（同一个 SHA-256）已经在 registry 里时**不重复插入**
/// （`plan` 已经把 `instrumentId` 定成那一份的 id），响应里的 `reused` 如实说明。
fn apply_load_sfz(domain: &mut Domain, load: sfz::SfzLoad) -> Result<ToolResponse, Fault> {
    let digest = load.digest.clone();
    if let Some(existing) = domain.sfz_instrument_by_digest(&digest) {
        // 同一份内容：不覆盖旧条目（旧条目的路径可能来自另一个位置，覆盖会让
        // 调用方看到的 `path` 与它装载时的路径不一致）。
        let mut response = existing.response_data();
        if let Value::Object(map) = &mut response
            && let Some(Value::Bool(reused)) = map.get_mut("reused")
        {
            *reused = true;
        }
        return Ok(ToolResponse::success(response));
    }
    let response = load.response_data();
    register_sfz_load(domain, load);
    Ok(ToolResponse::success(response))
}

/// `yeban_render_sfz_wav` 的施加：把**已经渲染并编码好**的 WAV 字节原子落盘。
///
/// 与 `yeban_render_master` 共用 [`store::write_project_atomic`]：
/// `ARCH-SEC-004` 的同目录临时文件 + `fsync` + `rename`。失败时原文件不受影响、
/// 临时文件被清理 —— **不会留下半个母带**。
fn apply_render_sfz_wav(artifact: &sfz::SfzWavArtifact) -> Result<ToolResponse, Fault> {
    apply_export_artifact(&artifact.path, &artifact.bytes, artifact.response_data())
}

/// `yeban_record_wav` 的施加：把**已经录好并编码好**的 WAV 字节原子落盘。
///
/// 与前两条导出共用 [`store::write_project_atomic`]（`ARCH-SEC-004`）。
fn apply_record_wav(artifact: &record_wav::RecordArtifact) -> Result<ToolResponse, Fault> {
    apply_export_artifact(&artifact.path, &artifact.bytes, artifact.response_data())
}

/// `yeban_export_stems`（⭐ `ADR-0030`）：一次调用把每条源节点轨弹成一个 32-bit float WAV。
///
/// **`N + 1` 次渲染与全部编码都在 `plan` 里**（与 `yeban_render_master` /
/// `yeban_record_wav` 同一条切分）：`dryRun` 因此拿到的是实测的每条字节数、SHA-256、
/// 帧数与容器头，且一个字节都不写盘；落盘是 `apply` 的事（逐条
/// [`store::write_project_atomic`]，失败回报已写清单与 `resumeFrom`）。
fn plan_export_stems(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let project_path = domain.active_path().ok_or_else(no_active_project)?;
    let request = stems::validate(&call.arguments)?;
    Ok(Plan::ExportStems {
        batch: Box::new(stems::export(
            project,
            project_path,
            &request,
            domain.now_ms(),
            domain,
        )?),
    })
}

/// `yeban_record_wav`：录一段测试音（`ARCH-REC-001` 三段）并编码成 24-bit WAV。
///
/// **录制 + 编码都在 `plan` 里完成**（与 `yeban_render_master` 同一条切分）：
/// 因此 `dryRun` 拿到的是实测的帧数 / 丢弃 / 字节数 / SHA-256，且一个字节都不写盘。
/// 落盘是 `apply` 的事。
///
/// ⚠ 它**不要求**活跃工程：录音是"采集"，与工程内容无关（路径护栏只在**有工程**时
/// 才有对象：不得覆盖工程文件或它的锁文件）。
fn plan_record_wav(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let (path, request) = record_wav::validate(&call.arguments)?;
    // 无活跃工程也走同一门：盘上既有的 .yeban / .yeban.lock 与目录目标仍然受保护。
    store::guard_file_output(&path, domain.active_path(), "wav")?;
    let mut artifact = record_wav::record(&request)?;
    artifact.path = path;
    Ok(Plan::RecordWav {
        artifact: Box::new(artifact),
    })
}

/// `yeban_midi_input_probe`（**只读**）：真的打开一个物理 MIDI 输入端口，收一段窗口。
///
/// ⚠ **不要求活跃工程**：这是**硬件**探测，与工程状态无关（`domain` 参数刻意不取 ——
/// 借用检查器因此也保证了它**动不了**任何会话/文档状态）。
///
/// **不可用**与**端口选择非法**都在这里变成结构化 `Fault`（`CONFLICT` /
/// `INVALID_PARAMETER_RANGE`）⇒ 调用方**区分得出**"本机没有 MIDI 输入"与
/// "有端口但这段窗口里静默"（后者才是 `events: 0` 的成功响应）。
///
/// # Errors
///
/// 见 [`midi_input::plan`] 与 [`midi_input::parse_arguments`]。
fn plan_midi_input_probe(call: &ToolCall) -> Result<Plan, Fault> {
    let request = midi_input::parse_arguments(&call.arguments)?;
    let report = midi_input::plan(&request)?;
    Ok(Plan::MidiInputProbe {
        report: Box::new(report),
    })
}

/// `yeban_open_project` 的施加。
///
/// 打开一份 `.yeban` 容器会**恢复** `history.dag`（提交图谱）与
/// `assets/{sha256}`（CAS 池）—— `ADR-0001 D43` 之后这是唯一的读路径。
fn apply_open(domain: &mut Domain, request: OpenRequest) -> Result<ToolResponse, Fault> {
    let OpenRequest {
        path,
        read_only,
        project,
        digest,
        bytes,
        already_open,
        history,
        assets,
        embedded_presets,
        proposals,
        missing_audio_assets,
        created,
        sample,
        ephemeral_sample_copy,
    } = request;
    // sample-only 的临时文件在 apply_open 内先落盘再取锁/建会话；任何一步失败
    // 都不会有活跃工程可供 close 回收，因此错误路径必须由这个守卫兜底删除。
    // `already_open` 不会来自 sample-only（临时路径唯一），不建守卫，避免误删。
    let mut temp_sample_guard = if ephemeral_sample_copy && created.is_some() && !already_open {
        Some(TempSampleCopyGuard::new(path.clone()))
    } else {
        None
    };
    let asset_count = assets.len();
    let embedded_count = embedded_presets.len();
    let missing_audio_assets_json = missing_audio_assets
        .iter()
        .map(|hash| {
            serde_json::json!({
                "asset": hash.as_str(),
                "message": "音频片段引用了不在工程索引/容器资产池里的资产",
            })
        })
        .collect::<Vec<_>>();
    let missing_audio_assets_count = missing_audio_assets.len();
    let history_commits = history.as_ref().map_or(0, |graph| graph.commit_count());
    if already_open {
        // 幂等: 同一个工程重复打开不是错误, 但也不重建历史。
        let summary = domain.active_project().map_or(Value::Null, project_summary);
        let mut data = serde_json::json!({
            "opened": true,
            "alreadyOpen": true,
            "path": path.display().to_string(),
            "readOnly": domain.is_read_only(),
            "lockMode": lock_mode(domain.is_read_only()).as_str(),
            "locked": true,
            "advisoryLock": true,
            "tookOverStaleLock": false,
            "lockWaitMs": 0,
            "lockWaitSteps": 0,
            "bytes": bytes,
            "format": store::DOCUMENT_FORMAT,
            "historyRestored": false,
            "assets": asset_count,
            "missingAudioAssets": missing_audio_assets_json,
            "missingAudioAssetCount": missing_audio_assets_count,
            "projectDigest": digest,
            "project": summary,
        });
        if let Some(sample) = sample {
            data["sample"] = Value::from(sample);
        }
        return Ok(ToolResponse::success(data));
    }
    // ---- `create: true`：先把新文档原子落盘, 再取锁并成为活跃工程 ----
    //
    // 顺序是刻意的: 落盘在**取锁之前**。若反过来（先取锁再写盘），一次写盘失败
    // 会留下一个 `.yeban.lock` 与"没有工程"的状态；而先写盘时，写失败只是
    // "什么都没发生"（临时文件在 `write_project_atomic` 里被清理）。
    //
    // 覆盖保护在这里**再查一次**：`plan` 与 `apply` 之间有一段时间窗，
    // 期间另一个进程可能把文件放进来。第二次检查把"已存在的文件被静默覆盖"
    // 压缩到"两次 `exists()` 之间的纳秒级窗口"，并且写盘本身走的是
    // 同目录临时文件 + `rename`（`ARCH-SEC-004`），目标文件在 `rename` 之前
    // 一直保持原样。
    if created.is_some() && path.exists() {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!("工程在新建落盘前已出现, 拒绝覆盖: {}", path.display()),
            serde_json::json!({
                "reason": "projectAlreadyExists",
                "path": path.display().to_string(),
            }),
        ));
    }
    if let Some(seed) = created.as_ref() {
        store::write_project_atomic(&path, &seed.bytes)?;
    }
    let lock = store::lock(&path, lock_mode(read_only))?;
    let took_over_stale_lock = lock.took_over_stale_lock();
    let lock_wait_ms = lock.waited_ms();
    let lock_wait_steps = lock.waited_steps();
    domain.reset_history(SessionSeed {
        path: path.clone(),
        read_only,
        project: *project,
        digest: digest.clone(),
        lock: Some(lock),
        history: history.map(|graph| *graph),
        assets,
        proposals,
        ephemeral_sample_copy,
    })?;
    // `reset_history` 成功后活跃工程已接管这个临时副本：后续失败（例如内嵌
    // 预制的装入）走正常 close 回收，守卫不再越权删除一个活跃工程的文件。
    if let Some(guard) = temp_sample_guard.as_mut() {
        guard.disarm();
    }
    // `reset_history` 整体清空会话运行态（内嵌预制也在其中），因此这里再装入
    // 本次打开的内嵌副本；`plan_open` 已校验过条目与引用，这里只做装入。
    domain.set_embedded_presets(&embedded_presets)?;
    let seed_summary = created.as_ref().map(|seed| seed.summary.clone());
    let mut data = serde_json::json!({
        "opened": true,
        "alreadyOpen": false,
        "created": created.is_some(),
        "path": path.display().to_string(),
        "readOnly": read_only,
        // 排他写 = 独占; 共享读 = 与其他读者共存 (ARCH-SEC-001 第 3 条)。
        "lockMode": lock_mode(read_only).as_str(),
        "locked": true,
        "advisoryLock": true,
        // 崩溃遗留的陈旧锁被本次打开接管并重写 —— 这是 MUST-GATE-008
        // "不留下永久锁"的可观察证据。
        "tookOverStaleLock": took_over_stale_lock,
        // `lockWaitMs` 是实测墙钟；`lockWaitSteps` 是退避轮数，两者不再互相换算。
        "lockWaitMs": lock_wait_ms,
        "lockWaitSteps": lock_wait_steps,
        "lockFile": store::lock_path(&path).display().to_string(),
        "bytes": bytes,
        // 形态（唯一取值）+ 容器里另外两类条目的实际装载量（如实上报，不假装）。
        "format": store::DOCUMENT_FORMAT,
        "historyRestored": history_commits > 0,
        "historyCommits": domain.commit_count(),
        "assets": domain.asset_count(),
        "embeddedPresets": embedded_count,
        "missingAudioAssets": missing_audio_assets_json,
        "missingAudioAssetCount": missing_audio_assets_count,
        "projectDigest": digest,
        // T-FIX-1425：create 响应的 `project.trackCount` 只数非 Master 轨。
        "project": domain.active_project().map_or(Value::Null, |project| {
            let mut summary = project_summary(project);
            summary["trackCount"] = summary["nonMasterTrackCount"].clone();
            summary
        }),
        "seed": seed_summary.unwrap_or(Value::Null),
    });
    if let Some(sample) = sample {
        data["sample"] = Value::from(sample);
    }
    if ephemeral_sample_copy {
        data["ephemeralSampleCopy"] = Value::from(true);
        data["tempCopyCleanup"] = Value::from("yeban_close_project");
    }
    Ok(ToolResponse::success(data))
}

/// `readOnly` 参数 → 锁模式（`ARCH-SEC-001` 第 3 条的双模式）。
fn lock_mode(read_only: bool) -> store::LockMode {
    if read_only {
        store::LockMode::SharedRead
    } else {
        store::LockMode::ExclusiveWrite
    }
}

/// `apply_save` 的内嵌安装载荷：采样内嵌表（采样内嵌线）＋ 预制收据（原生预制线）。
/// 与 [`EmbeddedPresetReceipt`] 同理是具名结构：两个载荷各走各的安装路，拼成
/// 8 个参数会触发 clippy 的 `too_many_arguments` 线（硬线 7）。
struct SaveEmbeds {
    /// 保存时一并安装的内嵌采样载荷（`embedded_samples` 表 ＋ 新收资产 − 剪枝）。
    samples: embed_samples::EmbeddedCollection,
    /// 写进容器的内嵌用户预制收据（条目数 / 字节数 / 是否带出）。
    presets: EmbeddedPresetReceipt,
    /// 写进容器的未合并提案段摘要（T-FIX-43）；落盘成功后记为已保存口径。
    proposals_digest: String,
    /// 是否**另存为**（目标 ≠ 活跃路径）：落盘后切换活跃路径/锁，且即使内容未变也真写。
    save_as: bool,
}

/// `yeban_save_project` 的施加。
///
/// `bytes` 是**容器字节**（`ARCH-SEC-003`），落盘协议仍是 `ARCH-SEC-004` 的
/// 同目录临时文件 + `fsync` + `rename` + 目录刷盘（T-FIX-498，唯一入口
/// [`store::write_project_atomic_with_durability`]；旧入口
/// [`store::write_project_atomic`] 仍在，只是不带回读数）。
/// 保存收据里的内嵌预制三件套（设计稿 §5）：条目数、字节数、是否带出用户预制。
/// 具名结构是刻意的：`EmbeddedPresetReceipt` 与 [`SaveEmbeds`] 把内嵌载荷收束成
/// 两个参数，否则 `apply_save` 会触发 clippy 的 `too_many_arguments` 线（硬线 7）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EmbeddedPresetReceipt {
    /// 写进容器的内嵌用户预制数。
    count: usize,
    /// 内嵌用户预制的字节总数。
    bytes: usize,
    /// 本次保存是否带出用户预制。
    included: bool,
}

fn apply_save(
    domain: &mut Domain,
    path: &Path,
    bytes: &[u8],
    digest: String,
    force: bool,
    changed: bool,
    embeds: SaveEmbeds,
) -> Result<ToolResponse, Fault> {
    let embedded_presets = serde_json::json!({
        "count": embeds.presets.count,
        "bytes": embeds.presets.bytes,
        "includedUserPresets": embeds.presets.included,
    });
    // ⭐ T-FIX-151：缺失样本清单进 **apply 面**回执，与 plan/preview 面同一形状。
    // 两条分支都带：跳过落盘时"这次会缺什么"同样是要给的读数。
    let missing_samples = missing_samples_value(&embeds.samples.missing);
    let save_as = embeds.save_as;
    if !force && !changed && !save_as {
        let mut data = serde_json::json!({
            "saved": false,
            "skipped": true,
            "reason": "内存状态与磁盘一致; 传 force: true 可强制落盘",
            "path": path.display().to_string(),
            "bytes": bytes.len(),
            "format": store::DOCUMENT_FORMAT,
            "projectDigest": digest,
            "embeddedPresets": embedded_presets,
            "missingSamples": missing_samples.clone(),
            // T-FIX-498：这次根本没写盘 ⇒ 没有持久化警告（恒为 null）。
            "durabilityWarning": null,
        });
        if let Some(pending) = pending_proposals_value(domain) {
            data["pendingProposals"] = pending;
        }
        return Ok(ToolResponse::success(data));
    }
    // T-FIX-958：另存为取新锁之前先校验父目录 —— 否则会在 `.lock` 路径上
    // 先撞 `No such file or directory`，错误只剩内部锁文件名。普通保存不取新锁，
    // 保留原 `write_project_atomic` 的 IO_ERROR 口径，不扩大行为变更。
    if save_as {
        store::ensure_save_parent(path)?;
    }
    // 另存为：先对新路径取排他锁，再写盘，最后把活跃工程切到新路径。
    // 顺序与 `apply_open` 相反是有意的：这里活跃工程已经存在，写失败时旧工程
    // 必须原样保留（旧锁也继续持有），而新锁会在本函数返回时被 Drop 释放。
    let new_lock = if save_as {
        if path.exists() {
            return Err(Fault::domain_with_data(
                ErrorCode::Conflict,
                format!("另存为的目标在落盘前已出现, 拒绝覆盖: {}", path.display()),
                serde_json::json!({
                    "reason": "saveAsTargetExists",
                    "path": path.display().to_string(),
                }),
            ));
        }
        Some(store::lock(path, store::LockMode::ExclusiveWrite)?)
    } else {
        None
    };
    // T-FIX-498：落盘读数进回执 —— 已提交 + 持久化警告（不是失败）。
    let durability = store::write_project_atomic_with_durability(path, bytes)?;
    let mut retired_temp_copy = None;
    if let Some(active) = domain.active.as_mut() {
        if save_as {
            // 另存为把活跃工程切到调用方路径；原 sample-only 临时副本到此退休。
            // 记录旧路径，等旧锁随赋值释放后再删，避免"删了文件仍持有锁"。
            if active.ephemeral_sample_copy {
                retired_temp_copy = Some(active.path.clone());
                active.ephemeral_sample_copy = false;
            }
            active.path = path.to_path_buf();
            active.read_only = false;
            active.lock = new_lock;
        }
        active.saved_digest.clone_from(&digest);
        // 提案段的已保存口径随落盘一起推进（T-FIX-43）：不推进的话，
        // 保存成功之后未保存标记仍会因段摘要不一致而亮着。
        active
            .saved_proposals_digest
            .clone_from(&embeds.proposals_digest);
        // 内嵌安装：表 ＋ 新收资产进池 ＋ 剪枝。跳过时不安装 —— 摘要一致 ⇒
        // 表与池已在位（`changed` 是按带内嵌表的摘要算的，见 `plan_save`）。
        active.project.embedded_samples = embeds.samples.map;
        for (hash, bytes) in embeds.samples.added {
            active.assets.insert(hash, bytes);
        }
        for hash in embeds.samples.pruned {
            active.assets.remove(&hash);
        }
    }
    let mut data = serde_json::json!({
        "saved": true,
        "skipped": false,
        "atomic": true,
        // 落盘形态与容器里的条目数（2 = project.json + history.dag，其余是资产）。
        "format": store::DOCUMENT_FORMAT,
        "path": path.display().to_string(),
        "bytes": bytes.len(),
        "assets": domain.asset_count(),
        "historyCommits": domain.commit_count(),
        "projectDigest": digest,
        "forced": force,
        "embeddedPresets": embedded_presets,
        "missingSamples": missing_samples,
        // T-FIX-498：持久化警告（"已提交但目录项未确认持久化"）；完全落盘时为 null。
        // 有警告仍是 "saved": true —— 磁盘上已经是新内容，⛔ 不是保存失败。
        "durabilityWarning": durability.warning(),
    });
    if let Some(pending) = pending_proposals_value(domain) {
        data["pendingProposals"] = pending;
    }
    if save_as {
        data["saveAs"] = Value::from(true);
        data["readOnly"] = Value::from(domain.is_read_only());
    }
    if let Some(old_path) = retired_temp_copy {
        match remove_ephemeral_sample_copy(&old_path) {
            Ok(()) => data["retiredTempCopyRemoved"] = Value::from(true),
            Err(error) => {
                data["retiredTempCopyRemoved"] = Value::from(false);
                data["retiredTempCopyCleanupError"] = Value::from(error);
            }
        }
    }
    Ok(ToolResponse::success(data))
}

/// `yeban_save_preset` 的施加：把 `plan` 里已校验的预制写进用户库。
///
/// 不改工程、不动提交图谱、不动会话态（用户库是本机配置层，与工程无关）。
fn apply_save_preset(
    preset: &Preset,
    path: &Path,
    overwritten: bool,
    track_id: &EntityId,
) -> Result<ToolResponse, Fault> {
    preset::write_user_preset_file(path, preset)?;
    Ok(ToolResponse::success(serde_json::json!({
        "saved": true,
        "id": preset.id,
        "name": preset.name,
        "instrument": preset.instrument,
        "scope": if preset.scope == yeban_model::preset::PresetScope::Track { "track" } else { "instrument" },
        "path": path.display().to_string(),
        "overwritten": overwritten,
        "trackId": track_id.to_canonical_string(),
        "note": "已写用户预制库；不改工程。要进工程包须保存工程（导出缺省带出用户预制）。",
    })))
}

/// `yeban_close_project` 的施加。
fn apply_close(
    domain: &mut Domain,
    save_first: bool,
    save: Option<Box<Plan>>,
    path: PathBuf,
    discarded_dirty: bool,
) -> Result<ToolResponse, Fault> {
    let mut saved = false;
    if let Some(Plan::Save {
        path: save_path,
        bytes,
        digest,
        force,
        changed,
        embedded,
        embedded_preset_count,
        embedded_preset_bytes,
        include_user_presets,
        proposals_digest,
        ..
    }) = save.map(|boxed| *boxed)
    {
        apply_save(
            domain,
            &save_path,
            &bytes,
            digest,
            force,
            changed,
            SaveEmbeds {
                samples: embedded,
                presets: EmbeddedPresetReceipt {
                    count: embedded_preset_count,
                    bytes: embedded_preset_bytes,
                    included: include_user_presets,
                },
                proposals_digest,
                save_as: false,
            },
        )?;
        saved = true;
    }
    let ephemeral_sample_copy = domain.is_ephemeral_sample_copy();
    let was_read_only = domain.is_read_only();
    let lock_file = domain.lock_path().map(|lock| lock.display().to_string());
    let released = domain.release().is_some();
    // sample-only 的临时副本：锁释放后再删文件和 .lock。只有 MCP 自动物化的
    // 副本会走这里；调用方显式给了 path 的工程 `ephemeral_sample_copy=false`，
    // close 绝不碰调用方文件。
    let mut temp_copy_removed = false;
    let mut temp_copy_cleanup_error = None;
    if ephemeral_sample_copy && released {
        match remove_ephemeral_sample_copy(&path) {
            Ok(()) => temp_copy_removed = true,
            Err(error) => temp_copy_cleanup_error = Some(error),
        }
    }
    let mut data = serde_json::json!({
        "closed": true,
        "path": path.display().to_string(),
        "saveFirst": save_first,
        "saved": saved,
        "releasedLock": released && !was_read_only,
        "releasedLockFile": lock_file,
        "commitCount": domain.commit_count(),
        // T-FIX-2003172：关闭已释放提交图谱/撤销状态，回执如实声明（commitCount 现为 0）。
        "historyReleased": released,
    });
    if ephemeral_sample_copy {
        data["ephemeralSampleCopy"] = Value::from(true);
        data["tempCopyRemoved"] = Value::from(temp_copy_removed);
        if let Some(error) = temp_copy_cleanup_error {
            // 关闭本身已成功；清理失败不掩盖 close，但必须在回执里响亮可见。
            data["tempCopyCleanupError"] = Value::from(error);
        }
    }
    // 默认不能静默：saveFirst:false 关闭脏工程丢弃了用户编辑，必须在回执里响亮警告。
    // 只读工程没有可丢失的本地编辑（discarded_dirty 在 plan 时已排除只读路径）。
    if discarded_dirty {
        data["discardedUnsavedEdits"] = Value::from(true);
        data["warning"] = Value::from(
            "已关闭未保存的脏工程：saveFirst:false 丢弃了未保存编辑（工程文档与/或未合并提案）；\
             这些改动无法从本次会话恢复。如需保留请改用 saveFirst:true 或先调用 yeban_save_project。",
        );
    }
    Ok(ToolResponse::success(data))
}

/// `apply_open` 的临时副本兜底守卫：成功打开后 disarm，失败时 Drop 删除。
struct TempSampleCopyGuard {
    path: Option<PathBuf>,
}

impl TempSampleCopyGuard {
    const fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempSampleCopyGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            // 这是失败路径的兜底：close 回执不可达，删除失败只能放弃；
            // 正常成功路径已在 disarm 后交给 close 的响亮回收。
            let _ = remove_ephemeral_sample_copy(&path);
        }
    }
}

/// 删除 sample-only 临时副本及其 `.lock`；`NotFound` 视为已清理。
///
/// 返回的错误是给人看的具体路径与原因，调用方把它放进 close 回执
/// `tempCopyCleanupError`，不静默吞掉。
fn remove_ephemeral_sample_copy(path: &Path) -> Result<(), String> {
    let lock = store::lock_path(path);
    let mut errors = Vec::new();
    for target in [path, lock.as_path()] {
        match std::fs::remove_file(target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => errors.push(format!("{}: {error}", target.display())),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// ⭐ T-FIX-563：成功回执统一带的 `nextStep`（下一步建议，只建议，不自动执行额外副作用）。
///
/// 两条分支（与 `pendingMerge` 的状态一致，判据钉住）：
/// - 提案待合并 ⇒ 合并工具 + `proposalId`；
/// - 改动已落 main（`autoMerge` 或直写）⇒ 建议的 render 下一步（落盘另调 `yeban_save_project`）。
fn next_step_to_merge(proposal_id: EntityId) -> Value {
    serde_json::json!({
        "tool": "yeban_merge_proposal",
        "proposalId": proposal_id.to_canonical_string(),
    })
}

/// 改动已落 main 时的 `nextStep`：建议渲染试听（落盘另调 `yeban_save_project`）。
fn next_step_after_landed() -> Value {
    serde_json::json!({
        "tool": "yeban_render_master",
    })
}

/// `dryRun` 预览的 `nextStep`：预览没有提案（`proposalId` 尚不存在），只能给合并工具、
/// 不能给 `proposalId`；`wouldAutoMerge` 时本次调用会顺带合并 ⇒ 直接给渲染建议。
fn next_step_for_preview(auto_merge: bool) -> Value {
    if auto_merge {
        serde_json::json!({
            "tool": "yeban_render_master",
        })
    } else {
        serde_json::json!({
            "tool": "yeban_merge_proposal",
        })
    }
}

/// `yeban_merge_proposal` 干预览的 `nextStep`（合并后改动落 main ⇒ 渲染建议）。
fn next_step_for_merge_preview() -> Value {
    serde_json::json!({
        "tool": "yeban_render_master",
    })
}

/// 提案类工具：创建隔离分支 + 提交 + 记录。
///
/// `include_ops` 只选择**回传哪一份记录投影**：`true` ⇒ [`Proposal::detail`]（含逐条
/// op 载荷，审查用途）；`false`（缺省）⇒ [`Proposal::summary`]（结构化字段）
/// `[BASELINE-006]`。两种取值下**被创建的提案逐字节相同** —— 同一份 `record` 先插进
/// `domain.proposals`，只有回传的那一份 JSON 不同。
///
/// `warnings` 是 `plan` 阶段算好的那一份（`#178`）：本函数**不**重算，因此 `dryRun`
/// 预览与真正创建提案的 `warnings[]` 是同一批读数。
///
/// `param_echoes` 是 A-3 的 `setParam` 命中回显：**恒**以 `resolvedParams`
/// 进 `data`（无设备参数写入时为空数组，与本响应里 `warnings` / `unwired`
/// 等数组字段"恒发、可为空"的口径一致；广播 schema 已声明该字段，
/// `props_176` 的 `validate_complete` 要求声明字段在真实响应里出现）。
///
/// `resolved_ids` 是 T-FIX-563 的名字/序号解析回显：**恒**以 `resolvedIds`
/// 进 `data`（恒为对象；没有走名字/序号的调用为空对象 `{}`，与 `resolvedParams`
/// 同一款"恒发、可为空"的口径）。
// 参数面与 [`Plan::Propose`] 的字段一一对应（草稿＋响应形状），不另打包结构体。
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_propose(
    domain: &mut Domain,
    draft: ProposalDraft,
    include_ops: bool,
    warnings: &[Value],
    auto_merge: bool,
    merge_commit_message: Option<String>,
    sfz_load: Option<sfz::SfzLoad>,
    param_echoes: &[Value],
    sampler_warnings: &[embed_samples::MissingSample],
    clip_receipt: &Option<Value>,
    sound_sources: &Option<Value>,
    resolved_ids: &Value,
) -> Result<ToolResponse, Fault> {
    let project = domain
        .active_project()
        .cloned()
        .ok_or_else(no_active_project)?;
    let now_ms = domain.now_ms();
    let proposal_id = EntityId::new();
    let branch = format!(
        "{PROPOSAL_BRANCH_PREFIX}{}",
        proposal_id.to_canonical_string()
    );
    // "将要新建哪些实体"的派生清单：与 `dryRun` 预览同源（同一个 `summarize_ops`），
    // 因此"预览说的"与"提交的"不可能漂移。
    let will_create = section_build::summarize_ops(&draft.ops);
    // T-FIX-1731：`addTrack` 省略 `ops[].trackId` 时身份由服务端确定性派生。
    // `willCreate` 是对**顶层** op 的派生摘要，而自动接线的 `addTrack` 编译成
    // `Op::Batch`（AddTrack 在批次内）⇒ 这里单独递归收集实际新建的音轨身份，
    // 让调用方在缺省 `includeOps:false` 时也能直接拿派生身份继续寻址。
    let is_notes = draft.kind == "notes";
    let mut created_track_ids = Vec::new();
    if is_notes {
        walk_ops(&draft.ops, &mut |op| {
            if let Op::AddTrack { track, .. } = op {
                created_track_ids.push(Value::String(track.id.to_canonical_string()));
            }
        });
    }
    // T-FIX-725：`yeban_edit_notes` 的 `placement.add` 在 `autoMerge:true` 落地后，
    // 顶层回传新建摆放身份，供调用方不查 project 就继续 move/fade。只接受**恰好一条**
    // `AddClipPlacement`（本工具的 `placement` 每次只产一条）；未合并 / dryRun 不报
    // `createdPlacementId` —— 那一步只有 `willCreate.placements[0].id` 这份计划身份。
    // 其他提案类工具（section/macro）不在此列：它们的响应 schema 不声明该字段。
    let auto_merged_placement_id = if is_notes {
        let mut ids = draft.ops.iter().filter_map(|op| match op {
            Op::AddClipPlacement { placement, .. } => Some(placement.id.to_canonical_string()),
            _ => None,
        });
        let first = ids.next();
        if ids.next().is_some() { None } else { first }
    } else {
        None
    };
    let stamped: Vec<StampedOp> = draft
        .ops
        .iter()
        .map(|op| {
            StampedOp::new(
                OpOrigin::McpProposal {
                    proposal_id,
                    agent_name: AGENT_NAME.to_owned(),
                },
                now_ms,
                op.clone(),
            )
        })
        .collect();
    let head_commit = {
        // 隔离分支建在**提案的基线提交**上（`CommitGraph::create_branch`），再在上面写
        // 提案提交（`CommitGraph::append`）。于是"提案基于哪个提交"是**图谱里的一条父边**，
        // 而不是只写在 `Proposal` 记录里的一个字面量。
        //
        // 为什么不是 `genesis`（孤立根提交）：孤立根与基线之间没有任何父边 ⇒ 只看
        // `history.dag` 无法说出这个提案是从哪儿分出来的。两处的差别只在图谱写什么，
        // 主分支的头、工程字节与 op 日志都不动（`create_branch` **不**写提交，
        // 且**不**动任何既有分支头）。
        let graph = domain.graph.make_mut();
        graph
            .create_branch(branch.clone(), &draft.base_commit)
            .map_err(|failure| error::from_model("提案分支", &failure))?;
        graph
            .append(
                CommitDraft::new(
                    EntityId::new(),
                    branch.clone(),
                    AGENT_NAME,
                    draft.title.clone(),
                )
                .with_created_at(now_ms)
                .with_ops(stamped.clone()),
            )
            .map_err(|failure| error::from_model("提案分支", &failure))?
    };
    let record = Proposal {
        id: proposal_id,
        branch: branch.clone(),
        kind: draft.kind,
        title: draft.title.clone(),
        description: draft.description.clone(),
        status: ProposalStatus::Open,
        base_commit: draft.base_commit,
        head_commit,
        merge_commit: None,
        ops: stamped,
        created_at: now_ms,
        resolved_at: None,
        resolution: None,
    };
    // 回传哪一份记录投影：缺省只回结构化字段；`includeOps: true` 才回逐条 op 载荷。
    let wire_projection = if include_ops {
        record.detail()
    } else {
        record.summary()
    };
    domain.proposals.insert(proposal_id, record);

    // 提案**不**改工程内容 —— 这两行是给调用方的证据, 不是顺手加的字段。
    let project_digest = store::digest_of(store::serialize_project(&project)?.as_bytes());
    let unwired = draft_unwired(&wire_projection);
    // T-FIX-732：`deviceId` 省略时由服务端确定性派生 —— 调用方必须能从响应
    // 读到实际身份才能继续寻址该设备（includeOps 缺省 false 时也要有）。
    let inserted_device_ids: Vec<String> = draft
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::InsertDevice { device, .. } => Some(device.id.to_canonical_string()),
            _ => None,
        })
        .collect();
    let mut data = serde_json::json!({
        "created": true,
        "projectUnchanged": true,
        // ⭐ #175（#174 坑①）：提案语义必须是**显式字段**，⛔ 不许只靠
        // `projectUnchanged:true` 让调用方反推"还要 merge"。
        "pendingMerge": true,
        "mergeTool": "yeban_merge_proposal",
        "projectDigest": project_digest,
        "unwired": unwired,
        "willCreate": will_create,
        // ⭐ #175：本批写入里**引擎不认但又不是错字**的参数名（例如 `reverb_mix`）。
        // 它们被存储、不生效，因此逐条报出来 —— 远距离未知名字的唯一写入侧读数。
        // 拼错的（编辑距离 ≤ 2）在解析期就 `INVALID_PARAMETER_RANGE`，到不了这里。
        // ⭐ #178：同一数组里还有"设备落在没有东西可发声的音轨上"那一条
        // （`deviceOnSilentTrack`）；它是 `plan` 阶段对模拟后工程算好的同一份读数。
        "warnings": Value::Array(warnings.to_vec()),
        "proposal": wire_projection,
        // ⭐ T-FIX-563：名字/序号解析的回显（恒带；没有走名字/序号时为空对象）。
        "resolvedIds": resolved_ids.clone(),
        // ⭐ T-FIX-563：下一步建议（与 `pendingMerge` 的状态一致；`autoMerge` 时下面翻值）。
        "nextStep": next_step_to_merge(proposal_id),
    });
    // `insertedDeviceIds` 与 `soundSources[].deviceId` 在段落提案里是同一份
    // 身份的两次出现；段落路径只发后者（BASELINE-006 预算），其余提案工具
    // 没有 `soundSources`，照常发 `insertedDeviceIds`。
    // T-FIX-2005355：`createdTrackIds` **恒带**（无新增时为空数组）—— `edit_notes` 的
    // schema 声明了它，`validate_complete` 要求声明字段必现；与 `addedNotes` /
    // `insertedDeviceIds` 同口径（旧口径"无新增时省略"让声明与真实响应互相矛盾，
    // `props_176` :770 正红在这里）。只限 notes：section/macro 的 schema 不声明该字段。
    if is_notes && let Some(object) = data.as_object_mut() {
        object.insert(
            "createdTrackIds".to_owned(),
            Value::Array(created_track_ids),
        );
    }
    if sound_sources.is_none()
        && let Some(object) = data.as_object_mut()
    {
        object.insert(
            "insertedDeviceIds".to_owned(),
            Value::Array(
                inserted_device_ids
                    .iter()
                    .map(|id| Value::from(id.clone()))
                    .collect(),
            ),
        );
    }
    // ⭐ 第五份报告 A-3：`setParam`（`DeviceParam`）的命中回显，**恒带**
    // （无设备参数写入时为空数组 ⇒ 声明了该字段的广播 schema 与真实响应
    // 逐键一致，见 `apply_propose` 的文档注）。键名 `resolvedParams`，元素内
    // `resolvedParamName` 与母带回执 `data.automation[]` 同名同义。
    if let Some(object) = data.as_object_mut() {
        object.insert(
            "resolvedParams".to_owned(),
            Value::Array(param_echoes.to_vec()),
        );
        // T-FIX-741：与预览同一份派生读数（`clip` / `placement`）。
        if let Some(receipt) = clip_receipt
            && let Some(receipt) = receipt.as_object()
        {
            for (key, value) in receipt {
                object.insert(key.clone(), value.clone());
            }
        }
        // ⭐ T-FIX-48 后续 ①：绑定当刻的缺样本预检，**恒带**（没换绑定 ⇒ 空数组）。
        // 元素形状与保存侧 `missingSamples.items[]` 同源（同一个
        // [`embed_samples::MissingSample`]），GUI 只读这一份、不另设状态。
        object.insert(
            "samplerWarnings".to_owned(),
            Value::Array(
                sampler_warnings
                    .iter()
                    .map(|item| {
                        serde_json::json!({
                            "trackId": item.track_id,
                            "binding": item.binding,
                            "sample": item.sample,
                            "reason": item.reason,
                            "detail": item.detail,
                        })
                    })
                    .collect(),
            ),
        );
        // ⭐ T-FIX-654：每条生成轨的音源说明（只在 `yeban_propose_section` 带，
        // 见 `Plan::Propose::sound_sources`；其余提案工具恒 `None` ⇒ 不带该键）。
        if let Some(sources) = sound_sources {
            object.insert("soundSources".to_owned(), sources.clone());
        }
    }

    // ⭐ [ADR-0029] D2：`autoMerge` 走的是**现有** `apply_merge`（同一预演、同一
    // `commit_merge`、同一多父图谱语义），在同一把锁内背靠背 ⇒ "autoMerge 合并的"
    // 与"手动 merge 的"是同一份代码，不可能漂移。缺省路径（`false`）到这里一位都不多走。
    if auto_merge {
        let snapshot = domain
            .proposals
            .get(&proposal_id)
            .cloned()
            .ok_or_else(|| proposal_not_found(domain, &proposal_id))?;
        let message =
            merge_commit_message.unwrap_or_else(|| format!("merge proposal {proposal_id}"));
        let merged = apply_merge(domain, proposal_id, &message, &snapshot)
            .map_err(|fault| auto_merge_failure_proof(fault, proposal_id))?;
        let merged_data = match merged {
            ToolResponse::Success { data } => data,
            other => other.to_value().get("data").cloned().unwrap_or(Value::Null),
        };
        // D3 两段式回执：如实拼合（`mergeTool` 不再是"下一步去调谁"的指令）。
        if let Some(object) = data.as_object_mut() {
            object.insert("pendingMerge".to_owned(), Value::from(false));
            object.insert("autoMerged".to_owned(), Value::from(true));
            object.insert(
                "mergeTool".to_owned(),
                Value::from("applied-in-process:autoMerge"),
            );
            object.insert("projectUnchanged".to_owned(), Value::from(false));
            // ⭐ T-FIX-563：改动已落 main ⇒ `nextStep` 翻成渲染建议（与 `pendingMerge: false` 一致）。
            object.insert("nextStep".to_owned(), next_step_after_landed());
            object.insert("merge".to_owned(), merged_data);
            // `proposal` 投影**跟随合并后的真实状态**（`status:"merged"`），
            // 投影选择规则与上面缺省路径一致（`includeOps` ⇒ detail，否则 summary）。
            let updated_projection =
                domain
                    .proposals
                    .get(&proposal_id)
                    .map_or(Value::Null, |record| {
                        if include_ops {
                            record.detail()
                        } else {
                            record.summary()
                        }
                    });
            object.insert("proposal".to_owned(), updated_projection);
            if let Some(placement_id) = &auto_merged_placement_id {
                object.insert(
                    "createdPlacementId".to_owned(),
                    Value::from(placement_id.clone()),
                );
            }
        }
    }
    // ⭐ 预制初始 CC 的播种登记（`yeban_apply_preset` 带 `cc` 段、或
    // `yeban_preset_bypass` 取消旁通重播时到这里）：提案落地后把该乐器的
    // 装载登记进会话 registry —— 与
    // `yeban_load_sfz` 同一条登记路、同一内容寻址（同摘要已在册 ⇒ 不覆盖，
    // 回执回报**在册那份**的初始 CC，即真正会播种的值）。registry 是会话
    // 态、不写工程：提案日后被拒也不回滚这份登记（与单独调一次
    // `yeban_load_sfz` 等价）。
    if let Some(load) = sfz_load {
        let digest = load.digest.clone();
        register_sfz_load(domain, load);
        if let Some(registered) = domain.sfz_instrument_by_digest(&digest)
            && let Some(object) = data.as_object_mut()
        {
            object.insert(
                "initialCcSeeded".to_owned(),
                serde_json::json!({
                    "instrumentId": registered.id,
                    "initialCc": sfz::initial_cc_value(&registered.initial_cc),
                    "ccSeedDefaults": registered
                        .cc_seed_defaults
                        .iter()
                        .map(|(cc, value)| (cc.to_string(), Value::from(*value)))
                        .collect::<serde_json::Map<String, Value>>(),
                }),
            );
        }
    }
    Ok(ToolResponse::success(data))
}

/// [ADR-0029] D4：autoMerge 第二步失败时，在既有结构化错误上**如实追加**
/// "提案已创建且保持 Open"的证据（⛔ 不假装回滚、不补偿删除）。
fn auto_merge_failure_proof(fault: Fault, proposal_id: EntityId) -> Fault {
    match fault {
        Fault::Domain {
            code,
            message,
            data,
        } => {
            let mut payload = match data {
                Some(Value::Object(map)) => map,
                _ => Map::new(),
            };
            payload.insert("proposalCreated".to_owned(), Value::from(true));
            payload.insert(
                "proposalId".to_owned(),
                Value::from(proposal_id.to_canonical_string()),
            );
            payload.insert("proposalRemainsOpen".to_owned(), Value::from(true));
            Fault::domain_with_data(code, message, Value::Object(payload))
        }
        other => other,
    }
}

/// 逐条**深度遍历** `ops`：遇到 [`Op::Batch`] 就按批内顺序递归进去。
///
/// `Op::Batch` 是模型的一等原子批处理（`crates/yeban-model/src/ops.rs`），提案的
/// `ops` 里嵌套 `Batch` 是合法形态（宿主一次提交就是一条 `Batch`）。三个 warning
/// helper 原来各自只匹配顶层 `Op`、`Batch` 一律 `continue` ⇒ 批内警告全静默，
/// 批量提交比逐条提交更不透明。共用这一条遍历：
///
/// - **保持施加顺序**（先序、批内原位展开）；
/// - 每条叶子 op **恰好访问一次**（不重复计数）；
/// - `Batch` 外壳本身不带载荷，只向下走、不回调。
fn walk_ops(ops: &[Op], visit: &mut impl FnMut(&Op)) {
    for op in ops {
        if let Op::Batch { ops: inner, .. } = op {
            walk_ops(inner, visit);
        } else {
            visit(op);
        }
    }
}

/// 一批 `Op` 里"引擎不认、但又不是拼错"的设备参数名（进提案响应的 `warnings[]`）。
///
/// ## 它补的是哪一半（#175）
///
/// 拼错的参数名在 [`notes::parse_device`] 就**响亮失败**了（编辑距离 ≤ 2）。
/// 但工具面刻意保留了一条"距离更远的未知名字照旧接受"的路：
///
/// - `#156` 的验收面要求 `reverb_mix` 这类**引擎刻意不认**的名字能被存下来、并在读回
///   `tracks[].inserts[].unrecognisedParams` 里可见（判据钉住）；
/// - 外部插件自己的旋钮名不在本 crate 的任何词表里，替调用方拒绝会误伤。
///
/// 那条路的写入侧此前**一个字节都不提**这件事。现在它至少有一行 `warnings[]`：
/// `code` / 设备名 / 参数名 / 会出现的读回位置，外加 **`knownParams`** ——
/// 引擎真正认的全部拼写（规范名在前、别名紧随，逐字来自
/// [`crate::effect_params::recognised_names`]）。
///
/// ⭐ 为什么把**整张表**塞进每一条警告（而不是只给"最像的几个"）：
/// 走到这一支的前提就是 `similar_spellings` 为空（距离全 > 2），
/// ⇒ 此刻**没有任何**"最近邻"可给：`reverb_mix` 与 `reverb_wet` 差 3。
/// 只给"去读 schema"会把一次往返变成两次（调用方得先 `tools/list` 再重发）；
/// 逐字交出词表才是**当场可修**的信息。⛔ 这里不发明任何名字：
/// 表内容由 `tests/trap_175.rs` 与 `effect_params` 的 `insert.rs` 对账判据两头钉住。
///
/// ⚠ `code` 不是故障码（`reason`），它只是这条警告的稳定标识 ——
/// 调用**没有**失败，工程也照旧没变。
fn effect_param_warnings(ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::InsertDevice { device, .. } = op else {
            return;
        };
        // T-FIX-705: 乐器设备的参数属于**另一套词表**（鼓机键位 `*_note`、合成器
        // `kick_tune_hz` 等，见 `yeban-theory::drum_preset::kit_setup`），拿效果
        // 参数注册表去判它属**范畴错误**：工厂鼓组每次生成都会带一条
        // `unrecognisedEffectParam` 噪音，把真正的用户拼写错误淹没。
        // 乐器参数的真实性由乐器侧自己的校验负责（鼓机键位见
        // `drum_kit_missing_warnings`）；这里只审效果设备。
        if matches!(
            device.kind,
            DeviceKind::InternalInstrument | DeviceKind::ExternalInstrument
        ) {
            return;
        }
        for param in &device.params {
            if crate::effect_params::recognise(&param.name).is_some() {
                continue;
            }
            warnings.push(serde_json::json!({
                "code": "unrecognisedEffectParam",
                "deviceName": device.name,
                "paramName": param.name,
                "knownParams": crate::effect_params::recognised_names(),
                "hint": "引擎不认这个拼写: 参数会被存储但不生效; 读回见 \
                         `yeban_query_engine_state` 的 tracks[].inserts[].unrecognisedParams; \
                         可用的拼写逐字见本条的 knownParams",
            }));
        }
    });
    warnings
}

/// T-FIX-746：乐器设备里**引擎不认**的参数名。
///
/// 词表来自 `yeban-model::drums`（键位与旋钮的同一份 match 表，见
/// `unknown_kit_param_names`）⇒ 工厂预设的每个参数都会命中、零假警告；
/// T-FIX-705 的“乐器参数不按效果词表判噪音”因此**不回退**（两条警告各管一套词表）。
fn instrument_param_warnings(ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::InsertDevice { device, .. } = op else {
            return;
        };
        if device.kind != DeviceKind::InternalInstrument {
            return;
        }
        // 本设备若写了模态识别键，参数词表就是模态那 13 个；否则沿用合成器
        // 那 24 个。⛔ 不做"任一乐器词表"的并集：模态设备上的 `cutoff` 不生效，
        // 必须照实报未知，而不是被合成器词表豁免。
        let consumed: fn(&str) -> bool = if device
            .params
            .iter()
            .any(|param| yeban_model::builtin_instrument::is_modal_source_param(&param.name))
        {
            yeban_model::builtin_instrument::is_consumed_modal_param
        } else {
            yeban_model::builtin_instrument::is_consumed_synth_param
        };
        for name in yeban_model::drums::unknown_kit_param_names(device)
            .into_iter()
            .filter(|name| !consumed(name))
        {
            warnings.push(serde_json::json!({
                "code": "unrecognisedInstrumentParam",
                "deviceName": device.name,
                "paramName": name,
                "hint": "引擎不认这个乐器参数: 会被存储但不生效; 合法拼写见 drum_preset.rs 与 yeban-model/src/drums.rs",
            }));
        }
    });
    warnings
}
/// 本次提案的完整 `warnings[]`（`#175` 的未识别参数名 ＋ `#178` 的"设备落在静音轨上"）。
/// T-FIX-154：**绑定期**采样器预检 —— 逐条 `SetTrackSampler` 算缺失样本警告。
///
/// 只产警告、**从不阻断**绑定：解析不到 SFZ（`sfz_missing`），或样本读不到 /
/// 格式不认 / 文件头读不动（`sample_missing` / `sample_unsupported` /
/// `sample_unreadable`）都记一条，交给 op 结果的 `warnings[]` 响亮报告。
/// 预检走 [`sfz::probe_samples`]，**不解码样本帧**。
///
/// 批内（`Op::Batch`）的 `SetTrackSampler` 同样逐条算（[`walk_ops`]）。
///
/// ## 没有工程路径时（`project_path: None`）
///
/// 绝对绑定**不需要**工程目录解析（[`render::resolve_sampler_path`] 对绝对路径只试它
/// 自己），所以照常查；只有**相对**绑定在无工程路径时无从解析 —— 记一条
/// `reason: "path_unresolved"` 而不是静默丢（"没查"与"缺文件"不是一回事）。
fn sampler_binding_warnings(project_path: Option<&Path>, ops: &[Op]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::SetTrackSampler {
            track_id,
            new_sampler,
            ..
        } = op
        else {
            return;
        };
        let Some(binding) = new_sampler.as_ref() else {
            return;
        };
        let track = track_id.to_canonical_string();
        let resolved = match project_path {
            Some(project_path) => Some(render::resolve_sampler_path(&binding.path, project_path)),
            None if Path::new(&binding.path).is_absolute() => {
                Some(render::resolve_sampler_path(&binding.path, Path::new(".")))
            }
            None => None,
        };
        let Some(resolved) = resolved else {
            out.push(serde_json::json!({
                "kind": "samplerBinding",
                "trackId": track,
                "binding": binding.path,
                "sample": Value::Null,
                "reason": "path_unresolved",
                "detail": "没有工程路径: 相对绑定无法按工程目录解析（未查文件, 不等于样本缺失）",
            }));
            return;
        };
        match resolved {
            Err(error) => out.push(serde_json::json!({
                "kind": "samplerBinding",
                "trackId": track,
                "binding": binding.path,
                "sample": Value::Null,
                "reason": "sfz_missing",
                "detail": format!("{error:?}"),
            })),
            Ok(path) => match sfz::probe_samples(&path) {
                Err(error) => out.push(serde_json::json!({
                    "kind": "samplerBinding",
                    "trackId": track,
                    "binding": binding.path,
                    "sample": Value::Null,
                    "reason": "sfz_missing",
                    "detail": format!("{error:?}"),
                })),
                Ok(probe) => {
                    // 同一失败原因聚合一条（T-FIX-266 的体量口径不变）；探针已按
                    // `sample=` 原样串去重，不会一个 region 一条。
                    let mut groups: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
                    for issue in probe.issues {
                        groups
                            .entry(issue.reason.warning_reason())
                            .or_default()
                            .push(issue.detail);
                    }
                    for (reason, failures) in groups {
                        let mut seen = BTreeSet::new();
                        let mut unique: Vec<String> = Vec::new();
                        for failure in failures {
                            if seen.insert(failure.clone()) {
                                unique.push(failure);
                            }
                        }
                        if let Some(first) = unique.first() {
                            let examples: Vec<Value> = unique
                                .iter()
                                .take(5)
                                .map(|detail| Value::String(detail.clone()))
                                .collect();
                            if reason == "sample_missing" {
                                // 保留 `sample_missing` 的既有字面站点：Fault 词表普查
                                // 以 `"reason": "<值>"` 字面为准，动态 reason 会漏登。
                                out.push(serde_json::json!({
                                    "kind": "samplerBinding",
                                    "trackId": track,
                                    "binding": binding.path,
                                    "sample": Value::Null,
                                    "reason": "sample_missing",
                                    "detail": first,
                                    "count": unique.len(),
                                    "examples": examples,
                                    "blocking": false,
                                    "hint": "同一失败样本只报一次（count 为去重后的个数）；按外取流程安装/转换后重新应用即可消失。",
                                }));
                            } else {
                                out.push(serde_json::json!({
                                    "kind": "samplerBinding",
                                    "trackId": track,
                                    "binding": binding.path,
                                    "sample": Value::Null,
                                    "reason": reason,
                                    "detail": first,
                                    "count": unique.len(),
                                    "examples": examples,
                                    "blocking": false,
                                    "hint": "同一失败样本只报一次（count 为去重后的个数）；按外取流程安装/转换后重新应用即可消失。",
                                }));
                            }
                        }
                    }
                }
            },
        }
    });
    out
}

fn proposal_warnings(
    project: &YebanProjectV1,
    ops: &[Op],
    project_path: Option<&Path>,
) -> Vec<Value> {
    let mut warnings = effect_param_warnings(ops);
    // T-FIX-746：乐器参数走引擎自己的键位/旋钮表（与 effect 词表并行）。
    warnings.extend(instrument_param_warnings(ops));
    warnings.extend(device_on_silent_track_warnings(project, ops));
    // T-FIX-2014226：通道条遮挡预警已删除——多源已执行，第二台设备不再预警。
    // T-FIX-2002200：本批写淡值时，包含式重叠会被规划器**故意跳过 XF**；
    // 回执必须点名"无 XF + duck"，⛔ 不让调用方只看到窗口没扩展。
    warnings.extend(containment_overlap_no_crossfade_warnings(project, ops));
    // T-FIX-154：绑定期预检（只警告、不阻断）。
    warnings.extend(sampler_binding_warnings(project_path, ops));
    // T-FIX-827：同名建片段预检（只警告、不阻断）。
    warnings.extend(same_name_clip_warnings(project, ops));
    warnings
}

/// 建同名片段的**可区分回执**（T-FIX-827）：本批 `AddClip` 的名字在池里已有
/// 同名条目 ⇒ 记一条 `sameNameClipExists`，列出池里已有的同名片段身份。
///
/// 口径：
/// - 只警告、不阻断 —— 同名是合法的（名字不是身份），但名字从此不能唯一指代
///   一条片段，调用方必须用 `clipId` 寻址；警告就是这条区分信息；
/// - 在**模拟施加之后**的工程上求值（`propose_draft` 的口径）：新片段已在池
///   里，同名者 = 同名且身份不同的条目；名字唯一时一条都不报；
/// - 批内 `AddClip` 同样逐条算（[`walk_ops`]），一次建两条同名也各报一条。
fn same_name_clip_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::AddClip { clip } = op else {
            return;
        };
        let same: Vec<String> = project
            .clip_pool
            .values()
            .filter(|entry| entry.name == clip.name && entry.id != clip.id)
            .map(|entry| entry.id.to_canonical_string())
            .collect();
        if same.is_empty() {
            return;
        }
        warnings.push(serde_json::json!({
            "code": "sameNameClipExists",
            "clipName": clip.name,
            "clipId": clip.id.to_canonical_string(),
            "sameNameClipIds": same,
            "hint": "片段池里已有同名片段, 名字不再能唯一指代它; 用 clipId 寻址, 或改名后再建",
        }));
    });
    warnings
}

/// 本批 `SetClipPlacementFade` 触及的轨道上，当前仍存在的包含式重叠。
///
/// 判定事实源是模型规划器 [`yeban_model::clip_fade::plan_fade_windows`] 的
/// `containment_overlaps`（与本批回执同一份规则），本函数只负责把它翻成
/// `warnings[]` 的稳定 JSON。判定用与渲染器同形的帧区间（含 `offset_samples`
/// 与帧制淡值），回执里的 `startTick..endTick` 是内层在编曲区的 tick 起止。
fn containment_overlap_no_crossfade_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut touched: Vec<EntityId> = Vec::new();
    walk_ops(ops, &mut |op| {
        if let Op::SetClipPlacementFade { track_id, .. } = op
            && !touched.contains(track_id)
        {
            touched.push(*track_id);
        }
    });
    let mut warnings = Vec::new();
    let per_tick = yeban_model::time_math::samples_per_tick(
        project.bpm,
        yeban_model::PPQ,
        project.sample_rate().hz(),
    );
    let tick_frame = |tick: u64| {
        i64::try_from(yeban_model::time_math::tick_to_sample(tick, per_tick).unwrap_or(0))
            .unwrap_or(i64::MAX)
    };
    for track_id in touched {
        let Some(track) = project.tracks.get(&track_id) else {
            continue;
        };
        let mut entries: Vec<(EntityId, u64, u64, yeban_model::clip_fade::ClipFadeInterval)> =
            Vec::new();
        for placement in track.clips.values() {
            if placement.muted {
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            if !matches!(
                entry.content,
                yeban_model::project::ClipContent::Audio { .. }
            ) {
                continue;
            }
            let start_tick = placement.start_tick;
            let end_tick = start_tick.saturating_add(placement.duration_ticks.max(1));
            let offset = i64::from(placement.offset_samples.unwrap_or(0));
            let start = tick_frame(start_tick).saturating_add(offset).max(0);
            let end = tick_frame(end_tick)
                .saturating_add(offset)
                .max(0)
                .max(start.saturating_add(1));
            let span = u64::try_from(end - start).unwrap_or(0);
            let fade_frames = |from_tick: u64, to_tick: u64| {
                u64::try_from(tick_frame(to_tick).saturating_sub(tick_frame(from_tick)))
                    .unwrap_or(0)
                    .min(span)
            };
            let fade_in = placement.fade_in_ticks.map_or(0, |ticks| {
                fade_frames(start_tick, start_tick.saturating_add(ticks))
            });
            let fade_out = placement.fade_out_ticks.map_or(0, |ticks| {
                fade_frames(
                    start_tick.saturating_add(placement.duration_ticks.saturating_sub(ticks)),
                    start_tick.saturating_add(placement.duration_ticks),
                )
            });
            entries.push((
                placement.id,
                start_tick,
                end_tick,
                yeban_model::clip_fade::ClipFadeInterval {
                    start: u64::try_from(start).unwrap_or(0),
                    end: u64::try_from(end).unwrap_or(0),
                    fade_in_frames: fade_in,
                    fade_out_frames: fade_out,
                    explicit: placement.fade_in_ticks.is_some()
                        || placement.fade_out_ticks.is_some(),
                },
            ));
        }
        entries.sort_by_key(|(_, start, _, _)| *start);
        let intervals: Vec<yeban_model::clip_fade::ClipFadeInterval> = entries
            .iter()
            .map(|(_, _, _, interval)| *interval)
            .collect();
        let plan = yeban_model::clip_fade::plan_fade_windows(&intervals);
        for overlap in plan.containment_overlaps() {
            let Some((inner_id, start_tick, end_tick, _)) = entries.get(overlap.inner) else {
                continue;
            };
            let Some((outer_id, _, _, _)) = entries.get(overlap.outer) else {
                continue;
            };
            let clip_name = |placement_id: EntityId| {
                track
                    .clips
                    .get(&placement_id)
                    .and_then(|placement| project.clip_pool.get(&placement.clip_id))
                    .map_or_else(
                        || "未命名片段".to_owned(),
                        |entry| {
                            if entry.name.trim().is_empty() {
                                "未命名片段".to_owned()
                            } else {
                                entry.name.clone()
                            }
                        },
                    )
            };
            warnings.push(serde_json::json!({
                "code": "containmentOverlapNoCrossfade",
                "severity": "warning",
                "blocking": false,
                "trackId": track_id.to_canonical_string(),
                "track": track.name.clone(),
                "outerPlacementId": outer_id.to_canonical_string(),
                "outerClip": clip_name(*outer_id),
                "innerPlacementId": inner_id.to_canonical_string(),
                "innerClip": clip_name(*inner_id),
                "startTick": start_tick,
                "endTick": end_tick,
                "hardCutAtTick": end_tick,
                "message": format!(
                    "无 XF：轨「{}」的「{}」{}..{} tick 整段落在「{}」内且先结束，不自动交叉淡化；内层结束处硬切",
                    track.name, clip_name(*inner_id), start_tick, end_tick, clip_name(*outer_id)
                ),
                "nextStep": "需要压外层请用 duck 包络/音量自动化；不要用等功率交叉淡化窗口冒充",
            }));
        }
    }
    warnings
}

/// 绑定当刻的**缺样本预检**（T-FIX-48 后续 ①）。
///
/// 对**本批真的换了绑定**的每条轨（`before` 与 `after` 的 `sampler.path` 不同，
/// 含新绑、改绑；解绑不查），用 [`sfz::probe_samples`] **只读 SFZ 文本与样本文件头**，
/// 不进入帧解码。只把**读不到的东西**摘出来：SFZ 本身读不到 ⇒ `sfz_missing`；
/// 样本读不到 / 格式不认 / 文件头读不动 ⇒ 逐条 `sample_missing` /
/// `sample_unsupported` / `sample_unreadable`（键 = `sample=` 原串，
/// 细节 = 探针给的原因串）。
///
/// 口径（管理侧裁决）：
/// - **不阻断** —— 绑定本身是合法的，缺样本要说到位，但不能因此拒绝提案；
/// - **只报本次新绑的** —— 未变的绑定不重复预检（一次提案只买一次读盘）；
/// - **与保存侧同形** —— 复用 [`embed_samples::MissingSample`]，`reason` 词表
///   与 `missingSamples.items[]` 同一套，GUI 只读回执、不另设状态；
/// - **不占样本帧预算** —— 轻量探针不产出 PCM，也不存在"被预算截断/未触达"
///   的状态；⛔ 不把"没读"说成"没有"。显式 `yeban_load_sfz` 仍按调用方预算真装载。
fn sampler_binding_warnings_for_changed_tracks(
    domain: &Domain,
    before: &YebanProjectV1,
    after: &YebanProjectV1,
) -> Vec<embed_samples::MissingSample> {
    let project_path = domain.active_path().unwrap_or_else(|| Path::new("."));
    let mut out = Vec::new();
    for (track_id, track) in &after.tracks {
        let Some(sampler) = track.sampler.as_ref() else {
            continue;
        };
        let unchanged = before
            .tracks
            .get(track_id)
            .and_then(|old| old.sampler.as_ref())
            .is_some_and(|old| old.path == sampler.path);
        if unchanged {
            continue;
        }
        let track_text = track_id.to_canonical_string();
        let path = match render::resolve_sampler_path(&sampler.path, project_path) {
            Ok(path) => path,
            Err(fault) => {
                out.push(embed_samples::MissingSample {
                    track_id: track_text,
                    binding: sampler.path.clone(),
                    sample: None,
                    reason: "sfz_missing",
                    detail: fault_message(&fault),
                });
                continue;
            }
        };
        let probe = match sfz::probe_samples(&path) {
            Ok(probe) => probe,
            Err(fault) => {
                out.push(embed_samples::MissingSample {
                    track_id: track_text,
                    binding: sampler.path.clone(),
                    sample: None,
                    reason: "sfz_unreadable",
                    detail: fault_message(&fault),
                });
                continue;
            }
        };
        for issue in &probe.issues {
            let reason = issue.reason.warning_reason();
            // 键与保存侧**同一个**：`embedded_sample_key`（绑定目录 ＋ `sample=` 原串，
            // 词法折叠）—— 否则同一份缺失在两张回执上会有两种拼法。
            let key = sfz::embedded_sample_key(&sampler.path, &issue.sample);
            out.push(embed_samples::MissingSample {
                track_id: track_text.clone(),
                binding: sampler.path.clone(),
                sample: Some(key),
                reason,
                detail: issue.detail.clone(),
            });
        }
    }
    out
}

/// 不经过 [`propose_draft`] 的两条提案路（OTCP 交付、相位自动对齐）的兜底预检。
///
/// 这两条路自己已经模拟过 op 批（失败就早退了），但没把模拟后的工程留在手上；
/// 这里只为**真的含绑定变更**的批次再模拟一次（其余批次零成本返回空），
/// 口径与 [`sampler_binding_warnings_for_changed_tracks`] 逐字相同。
fn sampler_warnings_for_ops(domain: &Domain, ops: &[Op]) -> Vec<embed_samples::MissingSample> {
    let binds = ops.iter().any(|op| {
        matches!(
            op,
            Op::SetTrackSampler {
                new_sampler: Some(_),
                ..
            }
        )
    });
    if !binds {
        return Vec::new();
    }
    let Some(project) = domain.active_project() else {
        return Vec::new();
    };
    let mut simulated = project.clone();
    let batch = Op::Batch {
        ops: ops.to_vec(),
        description: String::new(),
    };
    if batch.apply(&mut simulated).is_err() {
        // 真正施加时会响亮失败；预检这里不抢在它前面造第二条错误路径。
        return Vec::new();
    }
    sampler_binding_warnings_for_changed_tracks(domain, project, &simulated)
}

/// [`Fault`] 的人读文本（领域失败取 `message`，实现级状况取 JSON-RPC 报文）。
fn fault_message(fault: &Fault) -> String {
    match fault {
        Fault::Domain { message, .. } => message.clone(),
        Fault::Impl { error } => format!("{error:?}"),
    }
}

/// 缺样本项 → 响应里的 `{count, items[]}`（保存侧 `missingSamples` 与提案侧
/// `samplerWarnings[]` 共用同一份元素形状）。
fn missing_samples_value(items: &[embed_samples::MissingSample]) -> Value {
    serde_json::json!({
        "count": items.len(),
        "items": items
            .iter()
            .map(|item| serde_json::json!({
                "trackId": item.track_id,
                "binding": item.binding,
                "sample": item.sample,
                "reason": item.reason,
                "detail": item.detail,
            }))
            .collect::<Vec<_>>(),
    })
}

/// 一条音轨**自己**"有没有东西可发声"的**实测读数**。
///
/// 只数本轨的摆放，不看路由图 —— 总线轨 / 主总线收到的音频不在这份读数里。
/// 与 `yeban_render_master` 的 `sources[].kind` 的同源关系只对**源轨**成立：
/// `sources[]` 只列源节点，总线 / 主总线从不进 `sources[]`，所以"本轨读数
/// 为静音"从来覆盖不了总线轨（见 [`track_has_sounding_upstream`] 与
/// [`device_on_silent_track_warnings`] 的豁免规则）。
///
/// - 摆放被 `muted` ⇒ 渲染器 `continue`，这里也不计；
/// - MIDI 片段：音符要先过 [`yeban_model::MidiNote::triggers`]（**同一个**概率判定
///   入口，本层不另掷骰子）才算"会发声"；
/// - 音频片段：非静音摆放即算（资产字节在不在会话 CAS 池里是**渲染期**才知道的事，
///   见 [`render`] 的 `sources[].audioClipsUnrendered` —— 写入侧不假装知道）。
#[derive(Clone, Copy, Debug)]
struct TrackPlayableSurvey {
    /// 该轨的摆放总数（含被静音的）。
    placements: usize,
    /// 其中**能发声**的摆放数（有 ≥ 1 个会触发的音符，或是音频片段）。
    sounding_placements: usize,
    /// 非静音摆放引用的 MIDI 片段里的音符总数（含不会触发的）。
    notes: u64,
    /// 其中过得了 `triggers()` 的音符数。
    triggering_notes: u64,
}

/// 数一条音轨的 [`TrackPlayableSurvey`]。
fn survey_track_playable(project: &YebanProjectV1, track: &TrackV3) -> TrackPlayableSurvey {
    let mut survey = TrackPlayableSurvey {
        placements: 0,
        sounding_placements: 0,
        notes: 0,
        triggering_notes: 0,
    };
    for placement in track.clips.values() {
        survey.placements += 1;
        if placement.muted {
            continue;
        }
        let Some(clip) = project.clip_pool.get(&placement.clip_id) else {
            // 悬空引用是工程损坏，不是"静音轨"：模型校验/提案模拟会先响亮失败。
            continue;
        };
        match &clip.content {
            ClipContent::Midi { notes } => {
                survey.notes = survey.notes.saturating_add(count_u64(notes.len()));
                let triggering = count_u64(
                    notes
                        .values()
                        .filter(|note| note.triggers(project.rng_seed))
                        .count(),
                );
                survey.triggering_notes = survey.triggering_notes.saturating_add(triggering);
                if triggering > 0 {
                    survey.sounding_placements += 1;
                }
            }
            ClipContent::Audio { .. } => {
                survey.sounding_placements += 1;
            }
        }
    }
    survey
}

/// 该轨经路由图**入边传递闭包**是否连到一条可发声的源轨。
///
/// 总线轨自己 0 摆放是常态：它的声音来自上游汇总 —— 只数本轨摆放会把
/// 每条有入边的总线轨都误判成静音。判定沿 `destination_node == 当前轨` 的
/// 边向上游走，任一上游轨的 [`survey_track_playable`] 有可发声摆放即成立。
/// `visited` 防环：路由图校验不禁环，遍历不带已访集会在环上打转。
fn track_has_sounding_upstream(
    project: &YebanProjectV1,
    track_id: EntityId,
    visited: &mut BTreeSet<EntityId>,
) -> bool {
    for edge in project.routing_graph.edges.values() {
        if edge.destination_node != track_id {
            continue;
        }
        let source = edge.source_node;
        if !visited.insert(source) {
            continue;
        }
        if let Some(source_track) = project.tracks.get(&source)
            && survey_track_playable(project, source_track).sounding_placements > 0
        {
            return true;
        }
        if track_has_sounding_upstream(project, source, visited) {
            return true;
        }
    }
    false
}

/// `usize` → `u64`（`saturating` 口径；读数是给人看的，不因平台宽度变化而回绕）。
fn count_u64(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// 一批 `Op` 里"设备装到了一条**没有东西可发声**的音轨上"的警告（`#178`）。
///
/// ## 补的是哪一半（`#174` 坑⑦）
///
/// `yeban_render_master` 的 `sources[]` 早在渲染时就把这类轨报成
/// `{"track":"Track 2","kind":"silent"}`，但**装设备时一个字都不说** ⇒ 外部 agent
/// 按 `tracks` 顺序取第一条（验收线实测：`trackCount:2`、只有一条有摆放）时，
/// 设备落在静音轨上、渲染**毫无变化**，白跑一轮。
///
/// ## 条件（裁决的是"没有东西可发声"，不是"没有摆放行"）
///
/// 对 `Op::InsertDevice` 的 `track_id`，在**本批模拟施加之后**的工程上数
/// [`TrackPlayableSurvey`]：`sounding_placements == 0` 就报一条。
/// ⇒ **0 clip** 与 **有 clip 但音符全空 / 全被静音 / 概率判定全不触发** 都算静音，
/// 因为渲染器的 `kind` 也只看"排程到的音符 + 真的渲染的音频片段"：
/// 两处若采用不同的口径，就会出现"装设备时不说、渲染时才说"的第二条裂缝。
/// ⭐ 同一批里给这条轨摆了片段 ⇒ 模拟后的工程里有东西可发声 ⇒ **不误报**.
///
/// ## 豁免（只对源轨裁决"静音"，总线 / 主总线不适用本条）
///
/// - 主总线（`master_bus_track_id`）永不报：本轨 0 片段是结构使然，且离线
///   渲染里它的设备链跑在"求和之后 → 插入"（`project_inserts` 不剔除任何
///   节点），旧规则对主总线必报是误报。
/// - 经路由入边（传递闭包）连到可发声源的轨不报：汇总进来的音频同样会过
///   它的设备链；只有上游（传递闭包）也全静音时才报。
/// - `sources[].kind` 的对照只对源轨成立：总线 / 主总线从不进 `sources[]`，
///   "静音源"读数从来覆盖不了总线轨。
///
/// ⚠ **不阻断**：装是合法的（先装设备、后写片段是正常顺序），`proposalCount` /
/// `commitCount` 照常前进，`code` 不是 `reason`。
/// ⚠ 已知边界：音频片段只按"非静音摆放"计数，不查会话 CAS 池里有没有字节 ——
/// 那个读数只有渲染期才有（`sources[].audioClipsUnrendered` 已如实报出）。
fn device_on_silent_track_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::InsertDevice {
            track_id, device, ..
        } = op
        else {
            return;
        };
        let Some(track) = project.tracks.get(track_id) else {
            return;
        };
        // 主总线永不报：本轨 0 片段是结构使然，且离线渲染里它的设备链跑在
        // "求和之后 → 插入"，旧规则对主总线必报是误报。
        if track.id == project.master_bus_track_id {
            return;
        }
        let survey = survey_track_playable(project, track);
        if survey.sounding_placements > 0 {
            return;
        }
        // 经路由入边（传递闭包）连到可发声源的总线轨也不报：汇总进来的音频
        // 同样会过它的设备链；只有上游也全静音时才报。
        if track_has_sounding_upstream(project, track.id, &mut BTreeSet::new()) {
            return;
        }
        // 两句话都只陈述**实测到的**事实：0 摆放与"有摆放但都发不出声"不是一回事，
        // 用同一句话会把前者的"没有任何片段"说成假话。
        let hint = if survey.placements == 0 {
            "该轨没有任何片段 ⇒ 这台设备对该轨的输出不会产生影响；若你是想给别的轨装、请核对 `trackId`"
        } else {
            "该轨的摆放里没有任何可发声内容（片段里没有会触发的音符 / 摆放全被静音）⇒ 这台设备对该轨的输出不会产生影响；若你是想给别的轨装、请核对 `trackId`"
        };
        warnings.push(serde_json::json!({
            "code": "deviceOnSilentTrack",
            "trackId": track.id.to_canonical_string(),
            "track": track.name.clone(),
            "deviceId": device.id.to_canonical_string(),
            "deviceName": device.name.clone(),
            "placements": survey.placements,
            "soundingPlacements": survey.sounding_placements,
            "notes": survey.notes,
            "triggeringNotes": survey.triggering_notes,
            "hint": hint,
        }));
    });
    warnings
}

/// 提案类工具里**明确没接线**的那部分（如实上报，不藏在错误码后面）。
///
/// ## 它是**推导**出来的，不是硬编码的声明
///
/// `yeban_propose_section` 曾经在这里写死 `["clipPoolEntries","routingEdges"]`，
/// 理由是"`Op` 全集没有 `AddClip`/`AddRoutingNode`"。那个理由在 `ADR-0001` **D27**
/// （`Op` 23 → 27，2026-10-04 追认）之后**已经不成立** —— 写死的声明于是变成了
/// 一条**过期的自我限制**：Agent 会相信它，然后绕开 `Op` 日志（丢掉撤销语义）。
///
/// 现在改成从提案**真实的 `opKinds`** 推导
/// （[`section_build::unwired_for_section_op_kinds`]）：代码真的生成了片段与声部连接，
/// 响应就报空；哪一天某条相位被删掉，响应会**自己**把对应的键报回来。
fn draft_unwired(detail: &Value) -> Vec<&'static str> {
    match detail.get("kind").and_then(Value::as_str) {
        Some("section") => {
            let kinds: Vec<&str> = detail
                .get("opKinds")
                .and_then(Value::as_array)
                .map(|kinds| kinds.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            section_build::unwired_for_section_op_kinds(&kinds)
        }
        _ => Vec::new(),
    }
}

/// 合并回执的落盘状态：`persisted` 与可执行的 `nextStep`。
///
/// 合并只改**活跃工程的内存态**（工程文档 + 提案记录），不调用保存。
/// 因此回执必须把“是否已经落盘”单独说出来，不能在语义上把 `merged:true`
/// 当成文件已更新：调用方若在 merge 后直接结束 MCP 进程，未保存的合并会丢失。
/// `is_dirty` 的既有口径包含提案段摘要，正好覆盖“只合并提案也会脏”的情况。
fn merge_persistence_receipt(domain: &Domain) -> (bool, Value) {
    let persisted = !domain.is_dirty();
    let next_step = if persisted {
        Value::Null
    } else {
        serde_json::json!({
            "action": "合并只改活跃工程内存态；调用 yeban_save_project 落盘后再结束会话",
            "tool": "yeban_save_project",
            "arguments": {},
        })
    };
    (persisted, next_step)
}

/// `yeban_merge_proposal` 的施加。
fn apply_merge(
    domain: &mut Domain,
    proposal_id: EntityId,
    commit_message: &str,
    snapshot: &Proposal,
) -> Result<ToolResponse, Fault> {
    // 幂等: 已合并的提案再合并一次, 返回**同一条**合并提交, 不重复施加。
    if snapshot.status == ProposalStatus::Merged {
        let (persisted, next_step) = merge_persistence_receipt(domain);
        return Ok(ToolResponse::success(serde_json::json!({
            "merged": true,
            "alreadyMerged": true,
            "appliedOps": 0,
            "persisted": persisted,
            "nextStep": next_step,
            "proposal": snapshot.summary(),
        })));
    }
    if snapshot.status == ProposalStatus::Rejected {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!("提案 {proposal_id} 已被拒绝, 不能再合并"),
            serde_json::json!({ "proposalId": proposal_id.to_canonical_string() }),
        ));
    }
    let now_ms = domain.now_ms();
    let current = domain
        .active_project()
        .cloned()
        .ok_or_else(no_active_project)?;
    // "基线移动过没有"必须看**活跃**头：撤销之后继续合并会派生匿名分支，
    // 盯着 `main` 会把提案挂到一条只读孤岛上（见 `Domain::active_head`）。
    let base_moved = domain.active_head() != Some(snapshot.base_commit);
    let ops: Vec<Op> = snapshot
        .ops
        .iter()
        .map(|stamped| stamped.op.clone())
        .collect();
    // 预演一遍（保持既有错误语义：CONFLICT + 结构化 data）。
    // 真正的施加与提交都交给 `crate::undo_session::commit`（唯一实现）。
    let mut probe = current;
    merge_batch(snapshot, commit_message)
        .apply(&mut probe)
        .map_err(|failure| {
            Fault::domain_with_data(
                ErrorCode::Conflict,
                format!("提案无法合并到当前工程: {failure}"),
                serde_json::json!({
                    "proposalId": proposal_id.to_canonical_string(),
                    "model": format!("{failure:?}"),
                    "baseCommitMoved": base_moved,
                }),
            )
        })?;
    probe
        .validate()
        .map_err(|failure| error::from_model("合并结果校验", &failure))?;

    undo_session::check_batch_size(ops.len()).map_err(undo_refusal_to_fault)?;
    let merge_commit = {
        let Domain {
            active,
            graph,
            undo,
            ..
        } = domain;
        let active = active.as_mut().ok_or_else(no_active_project)?;
        // **多父合并提交**（`docs/ledger/tools-domain-notes.md` 的 needs-5 第二半）：
        // 额外父 = 提案分支的头提交 ⇒ `history.dag` 自己就说得清"这次合并并了谁"。
        // 第一父仍是活跃分支头（`append_merge` 的既定语义）⇒ 主干方向与撤销不变。
        undo_session::commit_merge(
            graph.make_mut(),
            &mut active.project,
            undo,
            CommitRequest {
                now_ms,
                origin: OpOrigin::McpProposal {
                    proposal_id,
                    agent_name: AGENT_NAME.to_owned(),
                },
                message: commit_message.to_owned(),
                ops,
            },
            &[snapshot.head_commit],
        )
        .map_err(undo_refusal_to_fault)?
    };

    // 父集合从**图谱里读回**，不把"我请求的父"当成事实：有已撤销的步骤时提交落在
    // `fork_anonymous` 上（单父），此时上报一条 `isMerge: false` 才是真话。
    let commit_record = domain
        .graph()
        .commit(&merge_commit)
        .map_err(|failure| error::from_model("合并提交读取", &failure))?;
    let commit_parents: Vec<Value> = commit_record
        .parents
        .iter()
        .map(|parent| Value::from(parent.to_canonical_string()))
        .collect();
    let commit_is_merge = commit_record.is_merge();
    // 深度缓存与提交集合的键集**恒**相同（模型 `CommitGraph::validate` 的第 3 条不变量）
    // ⇒ 这里读不到深度是图谱损坏，按领域失败上报，绝不静默记成 0。
    let commit_depth = domain
        .graph()
        .depth_of(&merge_commit)
        .map_err(|failure| error::from_model("合并提交深度读取", &failure))?;

    let new_digest = domain
        .active_project()
        .map(store::serialize_project)
        .transpose()?
        .map_or(Value::Null, |json| {
            Value::from(store::digest_of(json.as_bytes()))
        });
    if let Some(record) = domain.proposals.get_mut(&proposal_id) {
        record.status = ProposalStatus::Merged;
        record.merge_commit = Some(merge_commit);
        record.resolved_at = Some(now_ms);
        record.resolution = Some(commit_message.to_owned());
    }
    let branch = domain.active_branch().to_owned();
    let detail = domain
        .proposal(&proposal_id)
        .map(Proposal::detail)
        .unwrap_or(Value::Null);
    let (persisted, next_step) = merge_persistence_receipt(domain);
    Ok(ToolResponse::success(serde_json::json!({
        "merged": true,
        "alreadyMerged": false,
        "appliedOps": snapshot.ops.len(),
        "baseCommitMoved": base_moved,
        "persisted": persisted,
        "nextStep": next_step,
        "projectDigest": new_digest,
        "commit": {
            "id": merge_commit.to_canonical_string(),
            // 撤销之后继续合并会落在 `anon-<ulid>` 上（模型的 `fork_anonymous`），
            // 因此这里**如实**报活跃分支，而不是永远写 `main`。
            "branch": branch,
            "message": commit_message,
            "atomicBatch": true,
            "parents": commit_parents,
            "parentCount": commit_parents.len(),
            "isMerge": commit_is_merge,
            "depth": commit_depth,
        },
        "proposal": detail,
    })))
}

/// `yeban_reject_proposal` 的施加（只改记录，**绝不**删除）。
fn apply_reject(
    domain: &mut Domain,
    proposal_id: EntityId,
    reason: &str,
    snapshot: &Proposal,
) -> Result<ToolResponse, Fault> {
    if snapshot.status == ProposalStatus::Rejected {
        return Ok(ToolResponse::success(serde_json::json!({
            "rejected": true,
            "alreadyRejected": true,
            "proposal": snapshot.summary(),
        })));
    }
    if snapshot.status == ProposalStatus::Merged {
        return Err(Fault::domain_with_data(
            ErrorCode::Conflict,
            format!("提案 {proposal_id} 已合并, 不能再拒绝"),
            serde_json::json!({ "proposalId": proposal_id.to_canonical_string() }),
        ));
    }
    let now_ms = domain.now_ms();
    if let Some(record) = domain.proposals.get_mut(&proposal_id) {
        record.status = ProposalStatus::Rejected;
        record.resolved_at = Some(now_ms);
        record.resolution = Some(reason.to_owned());
    }
    let detail = domain
        .proposal(&proposal_id)
        .map(Proposal::detail)
        .unwrap_or(Value::Null);
    Ok(ToolResponse::success(serde_json::json!({
        "rejected": true,
        "alreadyRejected": false,
        "archived": true,
        "reason": reason,
        "proposal": detail,
    })))
}

// ---------------------------------------------------------------------------
// 对外的两个入口
// ---------------------------------------------------------------------------

/// 真调用：`plan` + `apply`。
///
/// # Errors
///
/// 只有**实现级**状况才返回 `Err`（JSON-RPC 错误对象）；领域失败一律
/// `Ok(ToolResponse{status:"error"})` —— 契约要求领域失败带内传递。
pub fn execute(domain: &mut Domain, call: &ToolCall) -> Result<Value, ErrorObject> {
    let planned = match plan(domain, call) {
        Ok(planned) => planned,
        Err(fault) => return fault.into_result(),
    };
    match apply(domain, planned) {
        Ok(response) => Ok(response.to_value()),
        Err(fault) => fault.into_result(),
    }
}

/// `dryRun` 的领域侧：**只读**差异预览载荷。
///
/// 返回的 `Value` 直接进 `ToolResponse.data.preview`；信封里的
/// `dryRun` / `tool` / `specId` / `sideEffect` 等字段由 [`crate::dispatch`] 从注册表派生。
///
/// # Errors
///
/// 领域失败（参数/领域合法性）与实现级状况都通过 [`Fault`] 返回，
/// 由调用方用 [`Fault::into_result`] 分流。
pub fn preview(domain: &Domain, call: &ToolCall) -> Result<Value, Fault> {
    plan(domain, call).and_then(|planned| planned.describe(domain))
}

impl render::AssetStore for Domain {
    /// 会话 CAS 池的只读投影（`ARCH-SEC-003` 的 `assets/{sha256}`）。
    ///
    /// 语义与 [`Domain::asset`] 完全一致 —— 这里不复制一份查找逻辑，
    /// 而是直接转发，避免"池的读法"出现第二个事实源。
    fn asset(&self, hash: &AssetHash) -> Option<&[u8]> {
        Domain::asset(self, hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr as _;
    use std::sync::OnceLock;

    use crate::tools::ToolCall;

    /// 回归（T-FIX-38）：独立二进制曾把系统时间**注入一次**，于是 `createdAt`
    /// 永久冻结在启动时刻。`set_wall_clock` 之后每次读都必须走真实时钟；
    /// 同时 `set_now_ms` 的"固定值"语义不能变（可复现记录仍靠它）。
    #[test]
    fn wall_clock_advances_while_injected_clock_stays_fixed() {
        let mut domain = Domain::new();
        domain.set_wall_clock();
        let first = domain.now_ms();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let second = domain.now_ms();
        assert!(first > 1_600_000_000_000, "实时时钟读数不合理: {first}");
        assert!(second > first, "实时时钟必须前进: {first} vs {second}");

        domain.set_now_ms(1_760_000_000_000);
        assert_eq!(domain.now_ms(), 1_760_000_000_000);
        assert_eq!(domain.now_ms(), 1_760_000_000_000, "注入值必须稳定");
    }

    /// **T-FIX-1824**：`steps` 的 0 与负数必须同一条下界 1 文案，并点名 1..=10000。
    ///
    /// 直接构造 `ToolCall` 绕开 schema：这里钉的是领域读取器，不是 `minimum:1`
    /// 的 schema 前置门。`steps` 是 `yeban_undo` / `yeban_redo` 共用的同一个读者。
    #[test]
    fn steps_zero_and_negative_state_the_same_lower_bound_copy() {
        let direct = |name: &str, steps: Option<i64>| {
            let mut arguments = Map::new();
            if let Some(steps) = steps {
                arguments.insert("steps".to_owned(), Value::from(steps));
            }
            ToolCall {
                tool: crate::tools::tool(name).expect("工具已注册"),
                arguments,
            }
        };
        for name in ["yeban_undo", "yeban_redo"] {
            for bad in [0_i64, -1] {
                let fault = parse_steps(&direct(name, Some(bad))).expect_err("0 与负数都必须被拒");
                let Fault::Domain {
                    code,
                    message,
                    data,
                    ..
                } = &fault
                else {
                    panic!("必须是领域失败: {fault:?}");
                };
                assert_eq!(*code, ErrorCode::InvalidParameterRange);
                assert!(
                    message.starts_with("`steps` 必须是 1..=10000 的整数, 实际收到"),
                    "0 与负数必须共用同一条下界文案: {message}"
                );
                assert!(!message.contains("非负整数"), "不得暗示 0 合法: {message}");
                let data = data.as_ref().expect("必须带结构化 expected");
                assert_eq!(data["expected"], "1..=10000");
                assert_eq!(data["received"], bad);
            }
            assert_eq!(parse_steps(&direct(name, Some(1))).expect("合法值"), 1);
            assert_eq!(parse_steps(&direct(name, None)).expect("缺省"), 1);
        }
    }

    /// **T-FIX-1824**：`loopIterations` 的 0 / 负数也点名 1..=4096，不写“非负整数”。
    ///
    /// 直接构造 `ToolCall` 绕开 schema 的 `maximum:4096`：这里钉 plan 里的读取器。
    #[test]
    fn loop_iterations_zero_and_negative_name_the_real_range() {
        let direct = |iterations: i64| {
            let mut arguments = Map::new();
            arguments.insert(
                "pluginPath".to_owned(),
                Value::String("/nonexistent/plugin.vst3".to_owned()),
            );
            arguments.insert(
                "wavPath".to_owned(),
                Value::String("/nonexistent/cap.wav".to_owned()),
            );
            arguments.insert("loopIterations".to_owned(), Value::from(iterations));
            ToolCall {
                tool: crate::tools::tool("yeban_ara_bind").expect("yeban_ara_bind 已注册"),
                arguments,
            }
        };
        for bad in [0_i64, -1] {
            let fault = plan(&Domain::new(), &direct(bad)).expect_err("0 与负数都必须被拒");
            let Fault::Domain {
                code,
                message,
                data,
                ..
            } = &fault
            else {
                panic!("必须是领域失败: {fault:?}");
            };
            assert_eq!(*code, ErrorCode::InvalidParameterRange);
            assert!(
                message.contains("`loopIterations` 必须是 1..=4096 的整数")
                    && !message.contains("非负整数"),
                "必须点名真实区间且不得暗示 0 合法: {message}"
            );
            let data = data.as_ref().expect("必须带结构化 expected");
            assert_eq!(data["expected"], "1..=4096");
            assert_eq!(data["received"], bad);
        }
    }

    /// **T-FIX-1107**：下界为 1 的整数实参，文案与 `expected` 必须写真实区间。
    ///
    /// 旧的 [`arg_u64`] 文案是“必须是非负整数” ⇒ 暗示 0 合法，而 0 实际被拒。
    /// 这条判据同时钉住三件事：0 与负数都被拒、`data.expected` 给出真实区间、
    /// 合法值照常通过（不是把口子收紧到“只认区间内”而把合法值也拒了）。
    #[test]
    fn bounded_integer_reader_states_the_real_lower_bound() {
        let args = |value: serde_json::Value| value.as_object().cloned().expect("对象");
        let expected = format!("1..={}", section_build::MAX_BARS);
        let rendered = |fault: &Fault| match fault {
            Fault::Domain { message, data, .. } => format!("{message} {data:?}"),
            other => panic!("必须是领域失败: {other:?}"),
        };

        for rejected in [
            serde_json::json!({ "bars": 0 }),
            serde_json::json!({ "bars": -1 }),
        ] {
            let fault = arg_u64_in(&args(rejected.clone()), "bars", 1, &expected)
                .expect_err("0 与负数都必须被拒");
            assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
            let rendered = rendered(&fault);
            assert!(
                rendered.contains(&expected),
                "文案/数据必须写明真实区间 {expected}: {rendered}"
            );
            assert!(
                !rendered.contains("非负整数"),
                "下界为 1 的参数不得再说“非负整数”: {rendered}"
            );
            assert!(
                rendered.contains("parameter"),
                "错误数据必须点名参数: {rendered}"
            );
        }

        assert_eq!(
            arg_u64_in(
                &args(serde_json::json!({ "bars": 4 })),
                "bars",
                1,
                &expected
            )
            .expect("合法值"),
            Some(4)
        );
        assert_eq!(
            arg_u64_in(&args(serde_json::json!({})), "bars", 1, &expected).expect("缺省"),
            None
        );
        // 超上限不在这层判：口径是领域层的 OUT_OF_RANGE（这里照常放行）。
        assert_eq!(
            arg_u64_in(
                &args(serde_json::json!({ "bars": section_build::MAX_BARS + 1 })),
                "bars",
                1,
                &expected
            )
            .expect("超上限交给领域层"),
            Some(section_build::MAX_BARS + 1)
        );
    }

    /// 一个**保证不存在**的工程路径（父目录也没建）。
    ///
    /// 每个测试二进制只算一次，因此同一测试里的多次调用拿到同一个路径
    /// （`yeban_open_project` 的幂等分支需要它）。绝不污染仓库。
    fn unique_path() -> PathBuf {
        static PATH: OnceLock<PathBuf> = OnceLock::new();
        PATH.get_or_init(|| {
            std::env::temp_dir()
                .join(format!(
                    "yeban-mcp-unit-{}-{}",
                    std::process::id(),
                    EntityId::new().to_canonical_string()
                ))
                .join("demo.yeban")
        })
        .clone()
    }

    fn call(name: &str, arguments: Value) -> ToolCall {
        ToolCall::from_params(Some(&serde_json::json!({
            "name": name,
            "arguments": arguments,
        })))
        .expect("合法的工具调用")
    }

    /// 判据（T-FIX-361）：`plan_ara_bind` 的 `loopIterations` 上界是**常驻**判据，
    /// 与宿主共用 `MAX_LOOP_ITERATIONS`（⛔ 不另写第二份 4096）。
    ///
    /// 红线用法：删掉 `plan_ara_bind` 里 `> MAX_LOOP_ITERATIONS` 那一块 ⇒ 本判据红
    /// （4097 会一路走到解码 wav，报出来的就不是这个码/这段话）。
    #[test]
    fn plan_ara_bind_enforces_the_loop_iteration_cap() {
        use yeban_plugin_host::ara::MAX_LOOP_ITERATIONS;

        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-unit-ara-cap-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let wav = dir.join("cap.wav");
        // 16-bit 单声道 48 kHz、4 帧 —— 上界内的那一例要真的走完解码，不能靠"文件不存在"蒙过去。
        let samples: [i16; 4] = [0, 1_000, -1_000, 0];
        let data_len = u32::try_from(samples.len() * 2).expect("长度");
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // 单声道
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&96_000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(&wav, &bytes).expect("写 wav 夹具");

        // ⚠ 直接构造 `ToolCall`：走 `from_params` 会被 schema 的 `maximum: 4096` 先挡下，
        // 那条判据要钉的是**plan 里那道闸门**，不是 schema。
        let spec = crate::tools::tool("yeban_ara_bind").expect("yeban_ara_bind 在注册表里");
        let ara_call = |iterations: u64| {
            let mut arguments = Map::new();
            arguments.insert(
                "pluginPath".to_owned(),
                // 桩路径能过 P0-5 的路径准入门（`stub:` 前缀不按文件校验），
                // 这样上限内那一例才真的走到解码，不被路径门提前挡下。
                Value::String("stub:sine".to_owned()),
            );
            arguments.insert(
                "wavPath".to_owned(),
                Value::String(wav.to_string_lossy().into_owned()),
            );
            arguments.insert("loopIterations".to_owned(), Value::from(iterations));
            ToolCall {
                tool: spec,
                arguments,
            }
        };

        let over = MAX_LOOP_ITERATIONS as u64 + 1;
        let fault = plan(&Domain::new(), &ara_call(over)).expect_err("超上界必须在 plan 阶段被拒");
        assert!(
            matches!(
                &fault,
                Fault::Domain {
                    code: ErrorCode::InvalidParameterRange,
                    message,
                    ..
                } if message.contains("loopIterations")
                    && message.contains(&MAX_LOOP_ITERATIONS.to_string())
            ),
            "拒绝必须点名 loopIterations 与上限 {MAX_LOOP_ITERATIONS}，实际: {fault:?}"
        );

        // 正好等于上限 ⇒ 放行（落到 `Plan::AraBind`，插件打开留给 apply）。
        let at_cap =
            plan(&Domain::new(), &ara_call(MAX_LOOP_ITERATIONS as u64)).expect("上限本身必须放行");
        assert!(
            matches!(at_cap, Plan::AraBind { .. }),
            "上限值应规划成 AraBind，实际: {at_cap:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 一份**真 WAV**（16-bit 单声道 48 kHz, 4 帧）—— `yeban_import_audio` 的规划会真的解码它。
    ///
    /// ⚠ 用**自己的独占临时目录**（`unique_path()` 之外的新目录）。CI 实测教训：
    /// 第一版把它放进了 `unique_path()` 的父目录并 `create_dir_all` —— 于是
    /// `save_without_changes_is_skipped_unless_forced` 的**前提**（"那个父目录不存在 ⇒
    /// `force: true` 会撞 `IO_ERROR`"）被本夹具悄悄改掉了，该判据在并行执行下随机变红。
    /// **夹具不得改动别的判据依赖的路径前提。**
    fn wav_fixture() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-unit-wav-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("fixture.wav");
        let samples: [i16; 4] = [0, 1_000, -1_000, 0];
        let data: Vec<u8> = samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&u32::try_from(36 + data.len()).expect("小").to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1_u16.to_le_bytes()); // 单声道
        bytes.extend_from_slice(&48_000_u32.to_le_bytes());
        bytes.extend_from_slice(&(48_000_u32 * 2).to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&u32::try_from(data.len()).expect("小").to_le_bytes());
        bytes.extend_from_slice(&data);
        std::fs::write(&path, &bytes).expect("写 WAV 夹具");
        path
    }

    /// 一份**最小真 SFZ**（两条区域，键范围不同）—— `yeban_load_sfz` 会真的解析它。
    ///
    /// 与 `wav_fixture()` 同一条教训：用**自己的独占临时目录**，⛔ 不碰别的判据
    /// 依赖的路径前提（尤其 `unique_path()` 的父目录必须保持不存在）。
    fn sfz_fixture() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-unit-sfz-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("two-regions.sfz");
        std::fs::write(
            &path,
            "<region> sample=a.wav key=60 pitch_keycenter=60\n<region> sample=b.wav key=64 pitch_keycenter=64\n",
        )
        .expect("写 SFZ 夹具");
        path
    }

    /// 一份**真 WAV**（16-bit 单声道 44100Hz, 1 秒 440Hz 正弦，幅度 0.5）——
    /// `yeban_ara_bind` 的 live 测试用它绑定真插件并离线渲染（44100Hz 是
    /// PitchNet 渲染器的固定采样率，非 44100 片段渲染会响亮失败）。
    fn ara_sine_wav_fixture() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-unit-ara-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("sine-440.wav");
        let samples: Vec<i16> = (0..44_100)
            .map(|frame| {
                (0.5 * (2.0 * std::f64::consts::PI * 440.0 * frame as f64 / 44_100.0).sin()
                    * i16::MAX as f64) as i16
            })
            .collect();
        let data: Vec<u8> = samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&u32::try_from(36 + data.len()).expect("小").to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1_u16.to_le_bytes()); // 单声道
        bytes.extend_from_slice(&44_100_u32.to_le_bytes());
        bytes.extend_from_slice(&(44_100_u32 * 2).to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&u32::try_from(data.len()).expect("小").to_le_bytes());
        bytes.extend_from_slice(&data);
        std::fs::write(&path, &bytes).expect("写 ARA 正弦夹具");
        path
    }

    /// ARA 三工具 live 通路（门控 `YEBAN_ARA_TEST_PLUGIN`，未设置时跳过）。
    ///
    /// 绑定真插件 → 查询（只断言 `analysisAvailable` 键在场与 sessionId
    /// 一致，**不**断言 notes 非空：PitchNet 无头流程从不发布 Notes 内容）
    /// → 渲染（出声：peak > 0，文件存在；音高正确性见插件宿主集成测试）。
    #[test]
    fn ara_bind_query_render_live() {
        let plugin = match std::env::var("YEBAN_ARA_TEST_PLUGIN") {
            Ok(path) => path,
            Err(_) => return,
        };
        let mut domain = Domain::new();
        let wav = ara_sine_wav_fixture();
        let bind_plan = plan(
            &domain,
            &call(
                "yeban_ara_bind",
                serde_json::json!({
                    "pluginPath": plugin,
                    "wavPath": wav.display().to_string(),
                }),
            ),
        )
        .expect("ARA 绑定规划");
        let ToolResponse::Success { data: bind_data } =
            apply(&mut domain, bind_plan).expect("ARA 绑定施加")
        else {
            panic!("ARA 绑定施加不是成功响应");
        };
        let session_id = bind_data["sessionId"]
            .as_str()
            .expect("绑定响应含 sessionId")
            .to_owned();
        let query_plan = plan(
            &domain,
            &call(
                "yeban_ara_query",
                serde_json::json!({"sessionId": session_id}),
            ),
        )
        .expect("ARA 查询规划");
        let ToolResponse::Success { data: query_data } =
            apply(&mut domain, query_plan).expect("ARA 查询施加")
        else {
            panic!("ARA 查询施加不是成功响应");
        };
        assert_eq!(query_data["sessionId"].as_str(), Some(session_id.as_str()));
        assert!(
            query_data.get("analysisAvailable").is_some(),
            "查询响应须含 analysisAvailable: {query_data}"
        );
        let out = wav.with_file_name("rendered.wav");
        let render_plan = plan(
            &domain,
            &call(
                "yeban_ara_render",
                serde_json::json!({
                    "sessionId": session_id,
                    "outPath": out.display().to_string(),
                }),
            ),
        )
        .expect("ARA 渲染规划");
        let ToolResponse::Success { data: render_data } =
            apply(&mut domain, render_plan).expect("ARA 渲染施加")
        else {
            panic!("ARA 渲染施加不是成功响应");
        };
        assert!(
            render_data["peak"].as_f64().unwrap_or(0.0) > 0.0,
            "ARA 渲染须出声: {render_data}"
        );
        assert!(out.exists(), "ARA 渲染须落盘: {}", out.display());
    }

    /// 扫描 `ara` 列的映射（不依赖真插件）：有 factory ⇒ 四字段齐全；
    /// 无 factory ⇒ `null`（不阻塞扫描、不记入模块 `error` 的口径）。
    #[test]
    fn ara_scan_column_maps_factory_info_and_null() {
        let with_factory = yeban_plugin_host::PluginDescriptor {
            path: "/x/PitchNet.vst3".to_owned(),
            vendor: "Session Loops".to_owned(),
            classes: Vec::new(),
            error: None,
            ara: Some(yeban_plugin_host::AraFactoryInfo {
                plug_in_name: "PitchNet".to_owned(),
                manufacturer: "Session Loops".to_owned(),
                version: "0.7.4".to_owned(),
                factory_id: "com.sessionloops.pitchnet.arafactory.0.7.4".to_owned(),
                document_archive_id: "com.sessionloops.pitchnet.aradocumentarchive.1".to_owned(),
                analyzeable_content_types: vec![10],
                supported_playback_transformation_flags: 0,
                lowest_api_generation: 3,
                highest_api_generation: 4,
            }),
        };
        let column = ara_factory_json(&with_factory);
        assert_eq!(column["name"].as_str(), Some("PitchNet"));
        assert_eq!(column["version"].as_str(), Some("0.7.4"));
        assert_eq!(
            column["factoryId"].as_str(),
            Some("com.sessionloops.pitchnet.arafactory.0.7.4")
        );
        assert_eq!(column["analyzeableContentTypes"][0].as_i64(), Some(10));
        let without_factory = yeban_plugin_host::PluginDescriptor {
            path: "/x/NoAra.vst3".to_owned(),
            vendor: String::new(),
            classes: Vec::new(),
            error: None,
            ara: None,
        };
        assert!(ara_factory_json(&without_factory).is_null());
    }

    fn domain() -> Domain {
        let mut domain = Domain::new();
        domain.set_now_ms(1_760_000_000_000);
        domain
            .open_in_memory(unique_path(), yeban_model::samples::filled_project(), false)
            .expect("注入工程");
        domain
    }

    /// 带会话资产字节的规范夹具（保存 / 计划普查用）。
    ///
    /// `filled_project()` 的音频片段引用了 `filled_project_assets()` 的哈希；
    /// 只开工程不装字节会构成“悬空资产”，T-FIX-500 之后保存会响亮拒绝。
    fn domain_with_assets() -> Domain {
        let mut domain = Domain::new();
        domain.set_now_ms(1_760_000_000_000);
        domain
            .open_in_memory_with_assets(
                unique_path(),
                yeban_model::samples::filled_project(),
                false,
                yeban_model::samples::filled_project_assets(),
            )
            .expect("注入带资产的工程");
        domain
    }

    fn fixture_track(domain: &Domain) -> EntityId {
        domain
            .active_project()
            .expect("工程")
            .tracks
            .values()
            .find(|track| !track.macros.is_empty())
            .expect("带宏的音轨")
            .id
    }

    /// 最小合法 SongOverview 快照 JSON（两小节；两小节的张力由调用方给，
    /// 其余列固定 —— 只够 `compare_song_snapshots` 的规划臂走通正向通路；
    /// 差值的逐位算术在 `domain::compare_snapshots` 的单元判据里钉）。
    fn snapshot_json(tension_1: f64, tension_2: f64) -> serde_json::Value {
        let row = |bar: u64, tension: f64| {
            serde_json::json!({
                "bar": bar,
                "time_sec": (bar - 1) as f64 * 2.0,
                "section": "Verse",
                "tension": tension,
                "valence_hue": 0.5,
                "lufs_short": -14.0,
                "lufs_momentary_max": -10.0,
                "score_dyn": 0.5,
                "envelope_lo": 0.2,
                "envelope_hi": 0.8,
                "target_deviation": 0.0,
                "density_pitched_onsets_per_beat": 1.0,
                "density_pitched_duty": 0.5,
                "density_perc_onsets_per_beat": 1.0,
                "bands_tilted_db": [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            })
        };
        serde_json::json!({
            "schema_version": "1.2",
            "project_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "song_meta": {
                "total_bars": 2,
                "duration_sec": 10.0,
                "base_bpm": 120.0,
                "key_signature": "C major",
                "profile": "pop",
            },
            "band_definitions_hz": [[20, 60], [60, 250], [250, 500], [500, 2000], [2000, 4000], [4000, 6000], [6000, 10000], [10000, 20000]],
            "structural_summary": {
                "climax_bar": 1,
                "climax_tension": 0.9,
                "dynamic_range_lu": 8.0,
                "detected_anomalies": [],
            },
            "repetition": {
                "mechanical_index": 0.3,
                "best_matches": [],
                "repeated_passages": [],
            },
            // 夹具无分轨打架：空摘要（schema 1.2 起 `frequency_clash` 必填，
            // 与 7db30d77 的补法同形）。
            "frequency_clash": {
                "total_groups": 0,
                "overall_overlap": 0.0,
                "bar_overlaps": [],
                "entries": [],
            },
            "bar_series": [row(1, tension_1), row(2, tension_2)],
        })
    }

    #[test]
    fn every_tool_has_a_plan_arm_and_no_not_implemented_report() {
        // 十个工具都必须能进 `plan`（不再一律 -32005）。
        let mut domain = domain_with_assets();
        // `get_song_overview` 的 provider 是宿主注入的：本夹具注入 stub
        // （无 provider 的那条响亮拒绝由 `tests/song_overview.rs` 单独覆盖）。
        domain.set_song_overview_provider(Arc::new(song_overview::StubSongOverviewProvider));
        let track = fixture_track(&domain);
        // 移轨：把夹具音轨移到另一个合法位置 —— 规划必须成功（走 `_` 分支）。
        let move_track_new_index = {
            let project = domain.active_project().expect("工程");
            let ids = project.display_track_ids();
            let old = ids
                .iter()
                .position(|id| *id == track)
                .expect("夹具音轨在显示顺序里");
            if old == 0 { 1 } else { 0 }
        };
        // 自动相位对齐：取显示顺序里与夹具音轨不同的另一条轨当目标轨。
        let other_track = {
            let project = domain.active_project().expect("工程");
            project
                .display_track_ids()
                .iter()
                .copied()
                .find(|id| *id != track)
                .expect("夹具工程至少有两条显示轨")
        };
        // SVS 服务不在：绑一个临时端口后立刻释放 ⇒ 连接必被拒
        //（不依赖“某个端口恰好没人用”这种运气）。
        let closed_service_url = {
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .expect("临时端口")
                .local_addr()
                .expect("端口号")
                .port();
            format!("http://127.0.0.1:{port}")
        };
        let cases: Vec<(&str, Value)> = vec![
            (
                "yeban_open_project",
                serde_json::json!({"path": unique_path()}),
            ),
            ("yeban_save_project", serde_json::json!({})),
            ("yeban_close_project", serde_json::json!({})),
            ("yeban_query_project", serde_json::json!({})),
            (
                "yeban_propose_section",
                serde_json::json!({"sectionName": "Chorus", "stylePreset": "lo_fi_hip_hop", "bars": 8}),
            ),
            (
                "yeban_edit_notes",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "clipId": clip_id(&domain).to_canonical_string(),
                    "ops": [{"kind": "velocity", "noteId": note_id(&domain).to_canonical_string(), "velocity": 64}]
                }),
            ),
            (
                "yeban_set_macro",
                serde_json::json!({"trackId": track.to_canonical_string(), "macroIndex": 0, "value": 0.75}),
            ),
            (
                "yeban_render_master",
                serde_json::json!({"format": "wav", "sampleRate": 48000}),
            ),
            // T-FIX-657：异步启动只规划（不渲染、不启动线程）；状态查未知 id
            // 必须响亮 `ENTITY_NOT_FOUND`（见下面的 match 分支）。
            (
                "yeban_render_master_start",
                serde_json::json!({"format": "wav", "sampleRate": 48000}),
            ),
            (
                "yeban_render_master_status",
                serde_json::json!({"renderId": EntityId::new().to_canonical_string()}),
            ),
            (
                "yeban_merge_proposal",
                serde_json::json!({"proposalId": EntityId::new().to_canonical_string(), "commitMessage": "m"}),
            ),
            (
                "yeban_reject_proposal",
                serde_json::json!({"proposalId": EntityId::new().to_canonical_string(), "reason": "r"}),
            ),
            // D45 的两条扩展: 刚打开的会话一条 op 都没提交 ⇒ 规划阶段就该报"撤不动"。
            ("yeban_undo", serde_json::json!({})),
            ("yeban_redo", serde_json::json!({})),
            // D46 的三类扩展（`ADR-0001` D46）: 三者都必须**规划成功**。
            // 自动化那条只读（没有 `point`）; 引擎读数那条只读;
            // 音频导入那条指向一份**真 WAV**（`plan` 会真的解码 + 过 `PcmBudget`）。
            (
                "yeban_edit_automation",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "lane": "TrackVolume",
                    "ticks": [0, 1920],
                }),
            ),
            (
                "yeban_query_engine_state",
                serde_json::json!({"trackId": track.to_canonical_string()}),
            ),
            (
                "yeban_import_audio",
                serde_json::json!({
                    "name": "Kick",
                    "path": wav_fixture().display().to_string(),
                    // `license` 是**必填**（`MUST-GATE-014`：许可逐条可查）。
                    "license": "CC0-1.0",
                }),
            ),
            // [D56] 诊断导出：空参数合法（缺省写到当前目录），因此走 `_` 分支的"规划必须成功"。
            ("yeban_export_diagnostics", serde_json::json!({})),
            // SMF 导出：**只读**且没有可调参数 —— `filled_project` 有 MIDI 内容 ⇒ 规划成功。
            ("yeban_export_midi", serde_json::json!({})),
            // MusicXML 导出：**只读**且没有可调参数 —— `filled_project` 有 MIDI 内容 ⇒ 规划成功。
            ("yeban_export_musicxml", serde_json::json!({})),
            // SMF 导入：⭐ T-FIX-364 之后默认目标不再因"非空"而 CONFLICT ——
            // 夹具 `filled_project` 的目标片段非空时导入会自建空片段当落点，
            // 于是规划走到读盘这一步；`path` 指向不存在的文件 ⇒ `FILE_NOT_FOUND`。
            // （显式点名非空片段仍是 `CONFLICT`，由
            // `tests/import_midi_tool.rs` 的 `test_import_midi_fault_handling` 钉。）
            (
                "yeban_import_midi",
                serde_json::json!({"path": unique_path()}),
            ),
            // MusicXML 导入：与 SMF 导入同一口径 —— 规划走到读盘这一步；`path`
            // 指向不存在的文件 ⇒ `FILE_NOT_FOUND`（读盘先于扩展名分流，
            // 与扩展名无关；正向通路由 `tests/extension_tools.rs` 覆盖）。
            (
                "yeban_import_musicxml",
                serde_json::json!({"path": unique_path()}),
            ),
            // SFZ 装载：指向一份**真 SFZ 文件** ⇒ 规划成功（真的读盘 + 解析）。
            (
                "yeban_load_sfz",
                serde_json::json!({"path": sfz_fixture().display().to_string()}),
            ),
            // SFZ 导出：这个会话**没有**装载过任何乐器 ⇒ 规划阶段就报
            // `INVALID_PARAMETER_RANGE`（`sfzInstrumentNotFound`，见下面的 match 分支）。
            (
                "yeban_render_sfz_wav",
                serde_json::json!({
                    "instrumentId": 1,
                    "frames": 64,
                    "path": std::env::temp_dir().join(format!("yeban-mcp-unit-sfz-out-{}.wav", std::process::id())).display().to_string(),
                }),
            ),
            // 录音：**不要求**活跃工程, 且 `plan` 真的把三段跑完（只碰内存）⇒ 规划成功。
            (
                "yeban_record_wav",
                serde_json::json!({
                    "path": std::env::temp_dir().join(format!("yeban-mcp-unit-take-{}.wav", std::process::id())).display().to_string(),
                    "seconds": 0.01,
                }),
            ),
            // 物理 MIDI 探针：**不要求**活跃工程；本机（与 CI）通常没有 MIDI 输入端口
            // ⇒ 预期是**结构化不可用**（`CONFLICT`），⛔ 不是"规划成功"、⛔ 也不是 `-32005`。
            ("yeban_midi_input_probe", serde_json::json!({})),
            // #176：未合并提案清单（只读）⇒ 空会话里规划成功（`proposals: []`）。
            ("yeban_list_proposals", serde_json::json!({})),
            // #290：场景启动 —— 这个夹具**没有** attach 宿主口 ⇒ 规划阶段就响亮报
            // `CONFLICT`（`reason:"engineUnavailable"`），⛔ 不是"先入队再说"。
            (
                "yeban_launch_scene",
                serde_json::json!({
                    "sceneId": domain
                        .active_project()
                        .expect("工程")
                        .scenes
                        .keys()
                        .next()
                        .expect("场景")
                        .to_canonical_string(),
                }),
            ),
            // ⭐ `ADR-0030`：分轨导出 —— 这条只证明"有规划臂、绝不 -32005"。
            // `outDir` 指向**当前可执行文件本身**（一个已存在的文件）⇒ 规划阶段
            // 在**任何渲染之前**响亮拒绝。B6（2026-11-14）后"不存在"已不拒绝
            // （写盘时创建），故拒绝路径改用"是文件"来钉。正向的 `N + 1` 次渲染
            // 与十条判据在 `crates/yeban-mcp/tests/export_stems.rs`，本条因此
            // 刻意不付渲染代价。
            (
                "yeban_export_stems",
                serde_json::json!({
                    "outDir": std::env::current_exe()
                        .expect("当前可执行文件路径")
                        .display()
                        .to_string(),
                    "trackIds": [track.to_canonical_string()],
                }),
            ),
            // 审计 `N13`：会话乐器清单（只读枚举；空 registry 也是合法成功）。
            ("yeban_list_instruments", serde_json::json!({})),
            // 提案盲听：随机合法 ULID 在当前工程里不存在 ⇒ 响亮 PROPOSAL_NOT_FOUND。
            (
                "yeban_audition_proposal",
                serde_json::json!({"proposalId": "01ARZ3NDEKTSV4RRFFQ69G5FAV"}),
            ),
            // T-FIX-1145：Logic/ALS 导出 —— 两条都只证明"有规划臂、绝不 -32005"。
            // 落点故意指向**当前可执行文件本身**（一个普通文件 / 把它当父级）⇒
            // 规划阶段在生成任何字节之前就响亮拒绝；正向通路在
            // `tests/export_logic_als.rs`，由 feature 构建跑。
            (
                "yeban_export_logic",
                serde_json::json!({
                    "path": std::env::current_exe()
                        .expect("当前可执行文件路径")
                        .join("out.logicx")
                        .display()
                        .to_string(),
                }),
            ),
            (
                "yeban_export_als",
                serde_json::json!({
                    "path": std::env::current_exe()
                        .expect("当前可执行文件路径")
                        .join("out.als")
                        .display()
                        .to_string(),
                }),
            ),
            // ADR-0069：插件扫描（只读枚举；空目录 / 无插件也是合法成功）。
            ("yeban_scan_plugins", serde_json::json!({})),
            // ADR-0069：插件装载（验证加载测试桩后经提案路径挂设备；提案成功）。
            (
                "yeban_load_plugin",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "pluginPath": "stub:sine",
                }),
            ),
            // 原生预制 4 条：清单只读 ⇒ 规划成功；应用走提案路径 ⇒ 规划成功；
            // 另存与旁通在这个夹具上响亮拒绝（见下面两个 match 分支）。
            ("yeban_list_presets", serde_json::json!({})),
            (
                "yeban_apply_preset",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "presetId": "sys:salamander-grand:piano-warm-room",
                    // 只验证规划臂存在；含 instrument 会因样本包未安装（全缺失）
                    // 按 T-FIX-1154 响亮拒绝，正向绑定由 preset_tools 夹具覆盖。
                    "categories": ["strip"],
                }),
            ),
            (
                "yeban_save_preset",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "name": "plan-arm-save",
                }),
            ),
            (
                "yeban_preset_bypass",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "bypassed": true,
                }),
            ),
            // SVS 提交：合法 parts + 不可达服务 ⇒ 规划阶段响亮 `IO_ERROR`。
            (
                "synthesize_singing",
                serde_json::json!({
                    "parts": [{
                        "label": "lead",
                        "score": {
                            "bpm": 120.0,
                            "notes": [{"lyric": "la", "midi": 69, "start_s": 0.0, "dur_s": 1.0}],
                        },
                        "voice_id": "v1",
                    }],
                    "service_url": closed_service_url.clone(),
                }),
            ),
            // SVS 任务：状态查询 + 不可达服务 ⇒ 同样响亮 `IO_ERROR`。
            (
                "svs_job",
                serde_json::json!({
                    "job_id": "abcdef0123456789",
                    "service_url": closed_service_url,
                }),
            ),
            // 整曲总览：stub provider 已注入 ⇒ 缺省实参规划成功（8 小节总览）。
            ("get_song_overview", serde_json::json!({})),
            // OTCP 音高校正提交：随机音轨 id ⇒ 规划阶段响亮 `TRACK_NOT_FOUND`
            // （参数本身合法；正向通路由 `tests/otcp_tools.rs` 覆盖）。
            (
                "yeban_correct_pitch",
                serde_json::json!({
                    "trackId": EntityId::new().to_canonical_string(),
                    "clipId": EntityId::new().to_canonical_string(),
                    "keyRoot": 9,
                    "scale": "major",
                }),
            ),
            // OTCP 任务查询：无此任务收据 ⇒ 规划阶段响亮 `ENTITY_NOT_FOUND`。
            (
                "yeban_correct_pitch_job",
                serde_json::json!({
                    "job_id": "otcp-plan-case-no-such-job",
                }),
            ),
            // OTCP 音符表：随机片段 ⇒ 无片段→任务索引 ⇒ 响亮 `ENTITY_NOT_FOUND`。
            (
                "yeban_correct_pitch_notes",
                serde_json::json!({
                    "trackId": EntityId::new().to_canonical_string(),
                    "clipId": EntityId::new().to_canonical_string(),
                }),
            ),
            // 移轨：合法目标位置 ⇒ 规划成功（走 `_` 分支的"规划必须成功"）。
            (
                "yeban_move_track",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "newIndex": move_track_new_index,
                }),
            ),
            // 鼓机生成：风格合法 ⇒ 规划成功（新建鼓轨 + 电子默认鼓组 + 片段；
            // 正向通路的片段内容与逐字节复现由 `tests/drum_generate_tool.rs` 钉）。
            (
                "yeban_generate_drum_pattern",
                serde_json::json!({ "style": "trap" }),
            ),
            // Songmap A/B 快照对比：两份合法快照 ⇒ 规划成功（Diff 在 plan 里组装；
            // 不要求活跃工程 —— 这里有工程也一样走通，正向通路的逐位算术在
            // `domain::compare_snapshots` 的单元判据与 `tests/compare_song_snapshots.rs` 里钉）。
            (
                "compare_song_snapshots",
                serde_json::json!({
                    "snapshot_a": snapshot_json(0.3, 0.5),
                    "snapshot_b": snapshot_json(0.5, 0.5),
                }),
            ),
            // 自动相位对齐：两条真实轨、未注入 provider ⇒ 规划阶段响亮
            // `CONFLICT` + `providerUnavailable`（不返回假测量；注入 stub 的
            // 正向通路由 `tests/phase_align_auto_tool.rs` 覆盖）。
            (
                "yeban_auto_align_tracks",
                serde_json::json!({
                    "referenceTrackId": track.to_canonical_string(),
                    "targetTrackId": other_track.to_canonical_string(),
                }),
            ),
            // ARA2 宿主原型：非法 `pluginPath` 在 plan 阶段、解码 wav 之前就被
            // 路径准入门拒绝（带 `pluginPathNotAllowed`）；不再"先解码、apply 才拒"。
            (
                "yeban_ara_bind",
                serde_json::json!({
                    "pluginPath": "/nonexistent/PitchNet.vst3",
                    "wavPath": wav_fixture().display().to_string(),
                }),
            ),
            // ARA2 宿主原型：查询 / 渲染一个不存在的会话 ⇒ 规划阶段响亮拒绝
            // （`araSessionNotFound`，见下面的 match 分支）。
            (
                "yeban_ara_query",
                serde_json::json!({"sessionId": "ara-999"}),
            ),
            (
                "yeban_ara_render",
                serde_json::json!({
                    "sessionId": "ara-999",
                    "outPath": std::env::temp_dir()
                        .join("yeban-mcp-unit-ara-out.wav")
                        .display()
                        .to_string(),
                }),
            ),
            (
                "yeban_ara_unbind",
                serde_json::json!({"sessionId": "ara-999"}),
            ),
            // 冻结 S4：夹具轨未冻结 ⇒ freeze 规划成功；unfreeze 响亮 CONFLICT。
            (
                "yeban_freeze_track",
                serde_json::json!({"trackId": track.to_canonical_string()}),
            ),
            (
                "yeban_unfreeze_track",
                serde_json::json!({"trackId": track.to_canonical_string()}),
            ),
        ];
        for spec in &crate::tools::TOOLS {
            assert!(
                cases.iter().any(|(name, _)| *name == spec.name),
                "少了 {} 的用例",
                spec.name
            );
        }
        for (name, arguments) in cases {
            let call = call(name, arguments);
            let outcome = plan(&domain, &call);
            // 每个工具在这个夹具下的**预期**结果:
            // - merge / reject 用的是随机提案身份 ⇒ PROPOSAL_NOT_FOUND;
            // - open 指向一个磁盘上不存在的路径 ⇒ FILE_NOT_FOUND
            //   （规划阶段真的读盘 —— 那正是"打开"应当做的事）;
            // - undo / redo 在新会话上没有历史 ⇒ INDEX_OUT_OF_BOUNDS
            //   （D25 的联集里没有 NO_HISTORY, 且不许发明新码）;
            // - 其余工具必须规划成功 ⇒ 再没有"一律 -32005"这回事。
            match name {
                "yeban_merge_proposal" | "yeban_reject_proposal" => {
                    let fault = outcome.expect_err("未知提案");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::ProposalNotFound));
                }
                "yeban_open_project" => {
                    let fault = outcome.expect_err("路径不存在");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::FileNotFound));
                }
                "yeban_import_midi" => {
                    let fault = outcome.expect_err("路径不存在");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::FileNotFound));
                }
                "yeban_import_musicxml" => {
                    let fault = outcome.expect_err("路径不存在");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::FileNotFound));
                }
                "yeban_undo" | "yeban_redo" => {
                    let fault = outcome.expect_err("没有历史");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::IndexOutOfBounds));
                }
                "yeban_midi_input_probe" => {
                    // 无特征 / 无端口 / 宿主不可用 ⇒ 结构化 `CONFLICT`（带 reason）。
                    // ⚠ 这台机器**有**端口时规划会成功 ⇒ 两种结果都接受，但**共同**的
                    // 断言是：绝不 `-32005`、绝不 panic，且**不可用**时一定带 reason。
                    match outcome {
                        Ok(_) => {}
                        Err(fault) => {
                            assert_eq!(fault.domain_code(), Some(ErrorCode::Conflict));
                            let rendered = format!("{fault:?}");
                            assert!(
                                rendered.contains("reason"),
                                "不可用必须带结构化 reason: {rendered}"
                            );
                        }
                    }
                }
                "yeban_launch_scene" => {
                    // 没有 attach 宿主口 ⇒ 形态 B 的响亮拒绝（结构化 reason）。
                    let fault = outcome.expect_err("没有宿主引擎");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::Conflict));
                    let rendered = format!("{fault:?}");
                    assert!(
                        rendered.contains("engineUnavailable"),
                        "没有引擎必须带结构化 reason: {rendered}"
                    );
                }
                "yeban_render_master_status" => {
                    // 随机 id 在空任务表里不存在 ⇒ 响亮 ENTITY_NOT_FOUND。
                    let fault = outcome.expect_err("未知 renderId");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::EntityNotFound));
                }
                "yeban_render_sfz_wav" => {
                    // 这个夹具**没有**装载过乐器 ⇒ 规划阶段响亮拒绝（不是 -32005，
                    // 也不是 panic）。装载之后的那条正向通路由
                    // `sfz_load_then_render_writes_a_non_silent_wav` 覆盖。
                    let fault = outcome.expect_err("会话里没有已装载的 SFZ");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
                }
                "yeban_ara_bind" => {
                    // 非法插件路径 ⇒ 规划阶段响亮拒绝（`pluginPathNotAllowed`），
                    // 且拒绝发生在解码 WAV 之前（正向绑定由 live 测试覆盖）。
                    let fault = outcome.expect_err("非法 pluginPath 必须规划失败");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
                    let rendered = format!("{fault:?}");
                    assert!(
                        rendered.contains("pluginPathNotAllowed"),
                        "非法插件路径必须带 `pluginPathNotAllowed`: {rendered}"
                    );
                }
                "yeban_ara_query" | "yeban_ara_render" | "yeban_ara_unbind" => {
                    // 这个夹具**没有**绑定过 ARA 会话 ⇒ 规划阶段响亮拒绝
                    // （`araSessionNotFound` + 已登记 id 清单）。
                    let fault = outcome.expect_err("会话里没有 ARA 会话");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
                    let rendered = format!("{fault:?}");
                    assert!(
                        rendered.contains("araSessionNotFound"),
                        "缺失会话必须带 `araSessionNotFound`: {rendered}"
                    );
                }
                "yeban_unfreeze_track" => {
                    // 夹具轨未冻结 ⇒ 解冻响亮拒绝（ + 纠正提示）。
                    let fault = outcome.expect_err("未冻结的轨不能解冻");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::Conflict));
                    let rendered = format!("{fault:?}");
                    assert!(
                        rendered.contains("notFrozen"),
                        "未冻结解冻必须带 : {rendered}"
                    );
                }
                "yeban_export_stems" => {
                    // B6（2026-11-14）：`outDir` 是**已存在的文件** ⇒ 规划阶段在
                    // 任何渲染之前点名拒绝（带 `data.notADirectory`），⛔ 不是
                    // -32005。"不存在"的放行（写盘时创建）与 `dryRun` 不建目录
                    // 在 `tests/export_stems.rs` 判据 7。
                    let fault = outcome.expect_err("outDir 是文件必须拒绝");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
                    let rendered = format!("{fault:?}");
                    assert!(
                        rendered.contains("notADirectory"),
                        "是文件必须带 `data.notADirectory`: {rendered}"
                    );
                }
                "yeban_export_logic" => {
                    // `path` 的父级是当前可执行文件（不是目录）⇒ 规划阶段响亮拒绝，
                    // 一个字节都不写（feature 未编译也不影响这条前置校验）。
                    let fault = outcome.expect_err("父级是文件必须拒绝");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
                    let rendered = format!("{fault:?}");
                    assert!(
                        rendered.contains("parentNotADirectory"),
                        "父级是文件必须带 `data.parentNotADirectory`: {rendered}"
                    );
                }
                "yeban_export_als" => {
                    // 父级是当前可执行文件（不是目录）⇒ 规划阶段响亮拒绝。
                    let fault = outcome.expect_err("父级是文件必须拒绝");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
                    let rendered = format!("{fault:?}");
                    assert!(
                        rendered.contains("parentNotADirectory"),
                        "父级是文件必须带 `data.parentNotADirectory`: {rendered}"
                    );
                }
                "synthesize_singing" | "svs_job" => {
                    // 服务不在 ⇒ 连接被拒 ⇒ 结构化 `IO_ERROR`
                    //（响亮失败，绝不静默空成功；正向通路在 `tests/svs_tools.rs`）。
                    let fault = outcome.expect_err("服务不可达必须响亮失败");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::IoError));
                }
                "yeban_save_preset" => {
                    // 这个夹具的音轨**没有**绑定采样器 ⇒ 规划阶段响亮拒绝
                    // （`INVALID_PARAMETER_RANGE`，不是 -32005，也不是 panic）。
                    // 绑了采样器的正向通路由 `tests/preset_tools.rs` 覆盖。
                    let fault = outcome.expect_err("夹具音轨没有采样器");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
                }
                "yeban_correct_pitch" => {
                    // 随机音轨 id ⇒ 规划阶段响亮拒绝（`TRACK_NOT_FOUND`）。
                    // 正向通路（真提交 + 轮询 + 交付）在 `tests/otcp_tools.rs`。
                    let fault = outcome.expect_err("不存在的音轨");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::TrackNotFound));
                }
                "yeban_correct_pitch_job" | "yeban_correct_pitch_notes" => {
                    // 无任务收据 / 无片段索引 ⇒ 响亮 `ENTITY_NOT_FOUND`。
                    let fault = outcome.expect_err("无任务收据");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::EntityNotFound));
                }
                "yeban_preset_bypass" => {
                    // 这个夹具的音轨**没有**预制状态 ⇒ 旁通无从谈起，规划阶段响亮拒绝。
                    // 有快照的正向通路由 `tests/preset_tools.rs` 覆盖。
                    let fault = outcome.expect_err("夹具音轨没有预制状态");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
                }
                "yeban_auto_align_tracks" => {
                    // 未注入 provider ⇒ 响亮 `CONFLICT`（带 `providerUnavailable`）。
                    let fault = outcome.expect_err("没有相位测量 provider");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::Conflict));
                    let rendered = format!("{fault:?}");
                    assert!(
                        rendered.contains("providerUnavailable"),
                        "缺 provider 必须带 `providerUnavailable`: {rendered}"
                    );
                }
                "yeban_audition_proposal" => {
                    let fault = outcome.expect_err("不存在的提案不能试听");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::ProposalNotFound));
                }
                "yeban_scan_plugins" | "yeban_load_plugin" => {
                    // Wang 2026-11-24：VST3 只接 GUI，两个 MCP 工具硬禁用。
                    let fault = outcome.expect_err("VST3 MCP 工具必须响亮拒绝");
                    assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
                    assert!(format!("{fault:?}").contains("vst3GuiOnly"), "{fault:?}");
                }
                _ => {
                    outcome.unwrap_or_else(|fault| panic!("{name} 规划失败: {fault:?}"));
                }
            }
        }
    }

    fn clip_id(domain: &Domain) -> EntityId {
        domain
            .active_project()
            .expect("工程")
            .clip_pool
            .values()
            .find(|entry| entry.content.notes().is_some())
            .expect("MIDI 片段")
            .id
    }

    fn note_id(domain: &Domain) -> EntityId {
        domain
            .active_project()
            .expect("工程")
            .clip_pool
            .get(&clip_id(domain))
            .and_then(|entry| entry.content.notes())
            .expect("音符集合")
            .keys()
            .next()
            .copied()
            .expect("至少一个音符")
    }

    #[test]
    fn vst3_load_plugin_is_hard_disabled_even_for_effect_kind() {
        let domain = domain();
        let track = fixture_track(&domain);
        let call = call(
            "yeban_load_plugin",
            serde_json::json!({
                "trackId": track.to_canonical_string(),
                "pluginPath": "stub:gain",
                "kind": "effect",
            }),
        );
        let fault = plan(&domain, &call).expect_err("VST3 MCP 装载必须硬禁用");
        assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
        assert!(format!("{fault:?}").contains("vst3GuiOnly"), "{fault:?}");
        assert!(domain.active_project().is_some(), "硬禁用不得改工程");
    }

    /// T-FIX-419 红对照判据：`yeban_load_plugin` 以默认 `autoMerge:false`
    /// 创建的提案 kind 是 `"plugin"`，必须能被 `yeban_list_proposals` 用
    /// `kind:"plugin"` 列出；旧词表（只有 section/notes/macro）下这一步会
    /// 报 `INVALID_PARAMETER_RANGE` ⇒ 判据变红。
    ///
    /// 红线用法：把 `plan_list_proposals` 的 `KINDS` 删掉 `"plugin"` ⇒ 第一处
    /// assert 红；把 `proposal::PROPOSAL_KINDS` 删掉 `"plugin"` ⇒ 重开恢复红。
    #[test]
    fn list_proposals_kind_plugin_still_accepts_the_kind_after_vst3_disable() {
        let mut domain = domain();
        let track = fixture_track(&domain);
        // VST3 工具硬禁用后不再产生 plugin 提案；kind 词表与过滤接口仍须可用。
        let disabled = execute(
            &mut domain,
            &call(
                "yeban_load_plugin",
                serde_json::json!({"trackId": track.to_canonical_string(), "pluginPath": "stub:sine"}),
            ),
        )
        .expect("执行");
        assert_eq!(disabled["status"], "error");
        assert_eq!(disabled["error"]["data"]["reason"], "vst3GuiOnly");
        let by_plugin = execute(
            &mut domain,
            &call(
                "yeban_list_proposals",
                serde_json::json!({"kind": "plugin"}),
            ),
        )
        .expect("按 plugin 过滤应成功");
        assert_eq!(by_plugin["status"], "success", "{by_plugin}");
        // ③b T-FIX-2004528：**每一个**规范类别都必须能当筛选参数用。
        // 此前 move_track / generate_drum_pattern / otcp-correct 三类会被
        // 当成"不认识的类别"响亮拒绝 —— 与恢复侧同一个缺口。
        for kind in proposal::PROPOSAL_KINDS {
            let filtered = execute(
                &mut domain,
                &call("yeban_list_proposals", serde_json::json!({"kind": kind})),
            )
            .unwrap_or_else(|fault| panic!("kind `{kind}` 过滤必须成功: {fault:?}"));
            assert_eq!(filtered["status"], "success", "kind `{kind}`: {filtered}");
            let rows = filtered["data"]["proposals"]
                .as_array()
                .expect("proposals 数组");
            assert!(
                rows.iter().all(|row| row["kind"] == kind),
                "kind `{kind}` 不得混入其它类别: {filtered}"
            );
        }

        // ④ 未知 kind 仍响亮拒绝，不静默返回全部。
        let unknown = execute(
            &mut domain,
            &call("yeban_list_proposals", serde_json::json!({"kind": "bogus"})),
        )
        .expect("execute 应返回错误信封");
        assert_eq!(
            unknown["error"]["code"], "INVALID_PARAMETER_RANGE",
            "未知 kind 应报 INVALID_PARAMETER_RANGE: {unknown:?}"
        );
    }

    /// P0-5 判据夹具：temp 目录里一个真实存在的 `.so` 文件（内容任意）。
    /// temp 不在 `YEBAN_VST3_PATHS`／平台标准 VST3 根内，路径校验必须在
    /// dlopen 之前响亮拒绝它——未修树上两个工具都会把它放行到加载层。
    fn outside_roots_fake_plugin() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-unit-p05-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("outside.so");
        std::fs::write(&path, b"not a plugin").expect("写假插件文件");
        path
    }

    /// P0-5：`yeban_load_plugin` 的 `pluginPath` 在白名单根外 ⇒ plan 期
    /// 响亮拒绝（`INVALID_PARAMETER_RANGE` + `pluginPathNotAllowed`），
    /// 不许走到 `Host::load` 的 dlopen。
    #[test]
    fn vst3_load_plugin_is_disabled_before_path_admission() {
        let domain = domain();
        let track = fixture_track(&domain);
        let fake = std::env::temp_dir().join("outside-roots.vst3");
        let call = call(
            "yeban_load_plugin",
            serde_json::json!({
                "trackId": track.to_canonical_string(),
                "pluginPath": fake.display().to_string(),
            }),
        );
        let error = plan(&domain, &call).expect_err("硬禁用应先于任何路径准入");
        let Fault::Domain { code, data, .. } = error else {
            panic!("应报领域失败，实为 {error:?}");
        };
        assert_eq!(code, ErrorCode::InvalidParameterRange);
        assert_eq!(data.expect("结构化补充")["reason"], "vst3GuiOnly");
    }

    /// P0-5：`yeban_ara_bind` 的 `pluginPath` 在白名单根外 ⇒ **plan 阶段**
    /// 就在解码 WAV 之前响亮拒绝（`INVALID_PARAMETER_RANGE` +
    /// `pluginPathNotAllowed`）；非法路径不得先诱发一次全量解码。
    #[test]
    fn ara_bind_rejects_plugin_path_outside_roots_before_decode() {
        let domain = domain();
        let wav = ara_sine_wav_fixture();
        let fake = outside_roots_fake_plugin();
        let request = call(
            "yeban_ara_bind",
            serde_json::json!({
                "pluginPath": fake.display().to_string(),
                "wavPath": wav.display().to_string(),
            }),
        );
        let error = plan(&domain, &request).expect_err("根外插件路径必须在 plan 阶段被拒绝");
        let Fault::Domain { code, data, .. } = error else {
            panic!("根外路径应报领域失败，实为 {error:?}");
        };
        assert_eq!(code, ErrorCode::InvalidParameterRange);
        assert_eq!(
            data.expect("拒绝须带结构化补充")["reason"],
            "pluginPathNotAllowed"
        );

        // 解码前拒绝的最硬证据：WAV 指向不存在的文件，报错仍是插件路径，
        // 而不是解码的 IO_ERROR（若校验晚于解码，这里会先撞文件不存在）。
        let missing = std::env::temp_dir().join(format!(
            "yeban-mcp-unit-ara-missing-{}-{}.wav",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        let request = call(
            "yeban_ara_bind",
            serde_json::json!({
                "pluginPath": fake.display().to_string(),
                "wavPath": missing.display().to_string(),
            }),
        );
        let error = plan(&domain, &request).expect_err("非法插件路径必须先于解码被拒绝");
        let Fault::Domain { code, data, .. } = error else {
            panic!("非法插件路径应报领域失败，实为 {error:?}");
        };
        assert_eq!(code, ErrorCode::InvalidParameterRange);
        assert_eq!(
            data.expect("拒绝须带结构化补充")["reason"],
            "pluginPathNotAllowed",
            "必须先报插件路径，不能先因 wav 不存在报解码错误"
        );
    }

    #[test]
    fn plan_never_mutates_state_and_preview_says_so() {
        let domain = domain();
        let before_digest = domain.project_digest();
        let before_commits = domain.commit_count();
        let call = call(
            "yeban_set_macro",
            serde_json::json!({
                "trackId": fixture_track(&domain).to_canonical_string(),
                "macroIndex": 0,
                "value": 0.9,
            }),
        );
        let preview = preview(&domain, &call).expect("预览");
        assert_eq!(domain.project_digest(), before_digest, "工程摘要不得改变");
        assert_eq!(domain.commit_count(), before_commits, "提交数不得改变");
        assert_eq!(preview["plan"], "propose");
        assert_eq!(preview["commitCountBefore"], 1);
        assert_eq!(preview["commitCountAfter"], 2);
        assert_eq!(preview["wouldApply"], true);
        assert_eq!(preview["projectChanges"], false, "提案不改工程内容");
    }

    /// T-FIX-154：绑定期预检 —— 缺失样本产生 sample_missing 警告，绑定本身不被阻断。
    #[test]
    fn sampler_binding_precheck_reports_missing_sample() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-sampler-precheck-{}-{}",
            std::process::id(),
            yeban_model::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        std::fs::write(dir.join("kit.sfz"), "<region> sample=gone.wav key=60\n").expect("写 SFZ");
        let absolute = dir.join("kit.sfz").to_string_lossy().into_owned();
        let binding: yeban_model::SamplerBinding =
            serde_json::from_value(serde_json::json!({ "path": absolute })).expect("绑定");
        let op = Op::SetTrackSampler {
            track_id: yeban_model::EntityId::new(),
            old_sampler: None,
            new_sampler: Some(binding),
        };
        let warnings = sampler_binding_warnings(Some(&dir), std::slice::from_ref(&op));
        assert!(
            warnings
                .iter()
                .any(|item| item.get("reason").and_then(Value::as_str) == Some("sample_missing")),
            "缺样本必须产生 sample_missing 警告: {warnings:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-648：apply 侧绑定预检也走只读文件头探针，不进入帧解码。
    ///
    /// 红对照：把 `sampler_binding_warnings_for_changed_tracks` 里的
    /// `sfz::probe_samples` 换回 `sfz::load(... SampleLimits::default())`，
    /// `header_only.wav` 会变成 `sample_unreadable`，本条转红。
    #[test]
    fn apply_binding_precheck_probes_headers_without_decoding_frames() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-sampler-apply-probe-{}-{}",
            std::process::id(),
            yeban_model::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        // 只有 RIFF/WAVE 头、没有帧数据：`hound` 能读 spec，真读样本必错。
        let data_bytes = 1_000_000_u32 * 2;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&48000_u32.to_le_bytes());
        wav.extend_from_slice(&96000_u32.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        std::fs::write(dir.join("header_only.wav"), wav).expect("写只有头的 WAV");
        std::fs::write(dir.join("bad.xyz"), b"not an audio container").expect("写不支持格式");
        std::fs::write(
            dir.join("kit.sfz"),
            "<region> sample=header_only.wav key=59\n\
             <region> sample=gone.wav key=60\n\
             <region> sample=bad.xyz key=61\n",
        )
        .expect("写 SFZ");

        let domain = domain();
        let track_id = *domain
            .active_project()
            .expect("工程")
            .tracks
            .keys()
            .next()
            .expect("夹具工程至少有一条轨");
        let absolute = dir.join("kit.sfz").to_string_lossy().into_owned();
        let mut before = domain.active_project().expect("工程").clone();
        before.tracks.get_mut(&track_id).expect("轨").sampler = None;
        let mut after = before.clone();
        after.tracks.get_mut(&track_id).expect("轨").sampler =
            Some(serde_json::from_value(serde_json::json!({ "path": absolute })).expect("绑定"));

        let warnings = sampler_binding_warnings_for_changed_tracks(&domain, &before, &after);
        assert_eq!(
            warnings.len(),
            2,
            "只报缺失与不支持格式，不得为仅头可读的 WAV 报错: {warnings:?}"
        );
        let reasons: Vec<&str> = warnings.iter().map(|warning| warning.reason).collect();
        assert!(reasons.contains(&"sample_missing"), "{warnings:?}");
        assert!(reasons.contains(&"sample_unsupported"), "{warnings:?}");
        assert!(
            !warnings
                .iter()
                .any(|warning| warning.detail.contains("header_only.wav")),
            "仅头可读的 WAV 不得进警告: {warnings:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-170：**接线级**判据 —— 绑定期缺样本预检必须真的进提案的 `warnings[]`，
    /// 而不是只活在 helper 的返回值里。
    ///
    /// 走 `yeban_edit_notes` 的真实规划路径（`plan_edit_notes` → `propose_draft` →
    /// `proposal_warnings`），断言警告的**条数、身份、绑定、原因、细节**。
    ///
    /// 红线用法：把 `proposal_warnings` 里
    /// `warnings.extend(sampler_binding_warnings(project_path, ops));` 这一行注释掉，
    /// 本判据必须转红。既有 `sampler_binding_precheck_reports_missing_sample` 直调
    /// helper，删接线仍绿 —— 复验实测的正是这个缺口（T-FIX-154 的接线此前没有任何
    /// 判据覆盖）。
    #[test]
    fn edit_notes_preview_reports_sampler_binding_warnings_end_to_end() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-sampler-wiring-{}-{}",
            std::process::id(),
            yeban_model::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        std::fs::write(dir.join("kit.sfz"), "<region> sample=gone.wav key=60\n").expect("写 SFZ");
        let absolute = dir.join("kit.sfz").to_string_lossy().into_owned();
        let domain = domain();
        let track_id = *domain
            .active_project()
            .expect("工程")
            .tracks
            .keys()
            .next()
            .expect("夹具工程至少有一条轨");
        let track_text = track_id.to_canonical_string();
        let planned = preview(
            &domain,
            &call(
                "yeban_edit_notes",
                serde_json::json!({
                    "trackId": track_text,
                    "ops": [{
                        "kind": "setTrackSampler",
                        "trackId": track_text,
                        "sampler": {"path": absolute},
                    }],
                }),
            ),
        )
        .expect("预览");
        assert_eq!(planned["plan"], "propose", "{planned}");
        assert_eq!(
            planned["wouldApply"], true,
            "缺样本只警告、不阻断绑定: {planned}"
        );
        let warnings = planned["warnings"]
            .as_array()
            .expect("提案响应带 warnings[]");
        let sampler_warnings: Vec<&Value> = warnings
            .iter()
            .filter(|item| item.get("kind").and_then(Value::as_str) == Some("samplerBinding"))
            .collect();
        assert_eq!(
            sampler_warnings.len(),
            1,
            "一条缺失样本必须恰好报一次（多报/少报都算接线错）: {warnings:?}"
        );
        let warning = sampler_warnings[0];
        assert_eq!(warning["trackId"].as_str(), Some(track_text.as_str()));
        assert_eq!(warning["binding"].as_str(), Some(absolute.as_str()));
        assert_eq!(
            warning["reason"].as_str(),
            Some("sample_missing"),
            "SFZ 读得到、样本读不到 ⇒ sample_missing: {warning}"
        );
        assert!(
            warning["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains("gone.wav")),
            "细节必须点到缺的那个样本: {warning}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-726：`setClipPlacementFade` 走**真**工具路径。
    ///
    /// 判据：(①) 已有音频摆放 120/240 → 60/60 后 `placementId` 不变、工程读数真改；
    /// (②) 映射表与 schema 的 kind 行由 catalog 总账判据覆盖。
    ///
    /// 红对照：删掉 `parse_one` 的 `SET_CLIP_PLACEMENT_FADE_KIND` 分支 ⇒ 本判据在
    /// “未知 kind: setClipPlacementFade”处变红。
    #[test]
    fn edit_notes_sets_audio_placement_fade_without_changing_placement_id() {
        let mut project = yeban_model::samples::filled_project();
        let (track, placement_id, clip_id) = project
            .tracks
            .iter()
            .find_map(|(track_id, track)| {
                track
                    .clips
                    .iter()
                    .find(|(_, placement)| {
                        matches!(
                            project
                                .clip_pool
                                .get(&placement.clip_id)
                                .map(|entry| &entry.content),
                            Some(yeban_model::ClipContent::Audio { .. })
                        )
                    })
                    .map(|(placement_id, _)| {
                        (*track_id, *placement_id, track.clips[placement_id].clip_id)
                    })
            })
            .expect("filled_project 必须有音频摆放");
        project
            .tracks
            .get_mut(&track)
            .expect("轨")
            .clips
            .get_mut(&placement_id)
            .expect("摆放")
            .fade_in_ticks = Some(120);
        project
            .tracks
            .get_mut(&track)
            .expect("轨")
            .clips
            .get_mut(&placement_id)
            .expect("摆放")
            .fade_out_ticks = Some(240);

        let mut domain = Domain::new();
        domain.set_now_ms(1_760_000_000_000);
        domain
            .open_in_memory(unique_path(), project, false)
            .expect("注入工程");
        let response = execute(
            &mut domain,
            &call(
                "yeban_edit_notes",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "clipId": clip_id.to_canonical_string(),
                    "ops": [{
                        "kind": "setClipPlacementFade",
                        "trackId": track.to_canonical_string(),
                        "placementId": placement_id.to_canonical_string(),
                        "fadeInTicks": 60,
                        "fadeOutTicks": 60,
                    }],
                    "autoMerge": true,
                }),
            ),
        )
        .expect("工具必须成功");
        assert_eq!(response["status"], "success", "{response}");
        let project = domain.active_project().expect("工程存在");
        let placement = project.tracks[&track].clips[&placement_id];
        assert_eq!(placement.id, placement_id, "摆放身份必须不变");
        assert_eq!(
            (placement.fade_in_ticks, placement.fade_out_ticks),
            (Some(60), Some(60)),
            "工程读数必须改"
        );
    }

    /// T-FIX-705：乐器设备的参数不得按效果词表判噪音；效果设备拼错仍须警告。
    ///
    /// 工厂鼓组（`DeviceKind::InternalInstrument`）装的是 `kick_note` / `snare_note`
    /// 这类**乐器**键位参数，效果注册表当然不认它们。按 kind 分流后：
    ///
    /// - 乐器设备：一条警告都不出；
    /// - 效果设备（同一批里）：未识别拼写照旧报一条 —— 证明分流不是"把警告全关掉"。
    #[test]
    fn instrument_device_params_are_not_judged_by_the_effect_registry() {
        let instrument = Op::InsertDevice {
            track_id: EntityId::new(),
            slot_index: 0,
            device: DeviceDefinition {
                id: EntityId::new(),
                name: "Yeban Drum Kit (Synth)".to_owned(),
                kind: DeviceKind::InternalInstrument,
                bypassed: false,
                params: ["kick_note", "snare_note", "closed_hat_note"]
                    .into_iter()
                    .map(|name| yeban_model::ParameterValue {
                        name: name.to_owned(),
                        value: 36.0,
                        unit: None,
                    })
                    .collect(),
                latency_samples: 0,
                plugin: None,
            },
        };
        let effect = Op::InsertDevice {
            track_id: EntityId::new(),
            slot_index: 1,
            device: DeviceDefinition {
                id: EntityId::new(),
                name: "Yeban EQ".to_owned(),
                kind: DeviceKind::InternalEffect,
                bypassed: false,
                params: vec![yeban_model::ParameterValue {
                    name: "cutof".to_owned(),
                    value: 1200.0,
                    unit: None,
                }],
                latency_samples: 0,
                plugin: None,
            },
        };
        let warnings = effect_param_warnings(&[instrument, effect]);
        assert_eq!(
            warnings.len(),
            1,
            "乐器参数必须零警告，效果拼错必须恰好一条: {warnings:?}"
        );
        assert_eq!(warnings[0]["code"], "unrecognisedEffectParam");
        assert_eq!(warnings[0]["deviceName"], "Yeban EQ", "{warnings:?}");
        assert_eq!(warnings[0]["paramName"], "cutof", "{warnings:?}");
    }

    /// T-FIX-2201：`Op::Batch` 内的 `InsertDevice` 也必须出警告（含 Batch 套 Batch）。
    ///
    /// 修前三个 helper 都是"只匹配顶层 Op"的循环，`Batch` 直接 `continue` ⇒ 批内
    /// 拼错的参数名整批静默。这里的 op 故意套两层 Batch，同时钉住递归。
    #[test]
    fn effect_param_warnings_walks_nested_batches() {
        let device = DeviceDefinition {
            id: EntityId::new(),
            name: "Yeban EQ".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![yeban_model::ParameterValue {
                name: "cutof".to_owned(),
                value: 1200.0,
                unit: None,
            }],
            latency_samples: 0,
            plugin: None,
        };
        let insert = Op::InsertDevice {
            track_id: EntityId::new(),
            slot_index: 0,
            device,
        };
        let nested = Op::Batch {
            ops: vec![Op::Batch {
                ops: vec![insert],
                description: "inner".to_owned(),
            }],
            description: "outer".to_owned(),
        };
        let warnings = effect_param_warnings(std::slice::from_ref(&nested));
        assert_eq!(
            warnings.len(),
            1,
            "批内一条未识别参数名必须恰好报一次: {warnings:?}"
        );
        assert_eq!(warnings[0]["code"], "unrecognisedEffectParam");
        assert_eq!(warnings[0]["paramName"], "cutof", "{warnings:?}");
    }

    /// ⭐ T-FIX-827：建同名片段时回执必须能区分 —— `warnings[]` 里有一条
    /// `sameNameClipExists`，列出已在池里的同名片段身份。
    ///
    /// 口径：只对本批 `AddClip` 的名字查同名（`proposal_warnings` 在模拟施加后
    /// 的工程上求值，新片段已在池里；同名者 = 同名且身份不同）。名字唯一时
    /// 一条都不报 —— 既有"无警告"的判据与回执逐字节不变。
    #[test]
    fn same_name_clip_creation_warns_with_same_name_clip_ids() {
        let mut project = yeban_model::samples::filled_project();
        let existing = EntityId::new();
        project.clip_pool.insert(
            existing,
            yeban_model::ClipPoolEntry {
                id: existing,
                name: "Chords".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::new(),
                },
            },
        );
        let new_id = EntityId::new();
        let mut simulated = project.clone();
        simulated.clip_pool.insert(
            new_id,
            yeban_model::ClipPoolEntry {
                id: new_id,
                name: "Chords".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::new(),
                },
            },
        );
        let ops = vec![Op::AddClip {
            clip: yeban_model::ClipPoolEntry {
                id: new_id,
                name: "Chords".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::new(),
                },
            },
        }];
        let warnings = proposal_warnings(&simulated, &ops, None);
        let same_name: Vec<&Value> = warnings
            .iter()
            .filter(|item| item["code"] == "sameNameClipExists")
            .collect();
        assert_eq!(
            same_name.len(),
            1,
            "同名建片段必须恰好报一条 sameNameClipExists: {warnings:?}"
        );
        assert_eq!(same_name[0]["clipName"], "Chords", "{warnings:?}");
        assert_eq!(
            same_name[0]["clipId"],
            new_id.to_canonical_string(),
            "{warnings:?}"
        );
        let listed: Vec<&str> = same_name[0]["sameNameClipIds"]
            .as_array()
            .expect("sameNameClipIds 必须是数组")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            listed,
            vec![existing.to_canonical_string()],
            "必须列出池里已有的同名片段身份: {warnings:?}"
        );
    }

    /// T-FIX-827 负对照：名字唯一时不报同名警告。
    #[test]
    fn unique_clip_name_creation_warns_nothing_about_names() {
        let project = yeban_model::samples::filled_project();
        let new_id = EntityId::new();
        let mut simulated = project.clone();
        simulated.clip_pool.insert(
            new_id,
            yeban_model::ClipPoolEntry {
                id: new_id,
                name: "T-FIX-827-Unique-Name".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::new(),
                },
            },
        );
        let ops = vec![Op::AddClip {
            clip: yeban_model::ClipPoolEntry {
                id: new_id,
                name: "T-FIX-827-Unique-Name".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::new(),
                },
            },
        }];
        let warnings = proposal_warnings(&simulated, &ops, None);
        assert!(
            !warnings
                .iter()
                .any(|item| item["code"] == "sameNameClipExists"),
            "名字唯一时不得报同名警告: {warnings:?}"
        );
    }

    /// T-FIX-2201：`Op::Batch` 内的绝对 SFZ ＋ 缺失 wav ⇒ 必须产出 `sample_missing`。
    #[test]
    fn sampler_binding_warnings_walks_batches_for_absolute_binding() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-sampler-batch-{}-{}",
            std::process::id(),
            yeban_model::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        std::fs::write(dir.join("kit.sfz"), "<region> sample=gone.wav key=60\n").expect("写 SFZ");
        let absolute = dir.join("kit.sfz").to_string_lossy().into_owned();
        let binding: yeban_model::SamplerBinding =
            serde_json::from_value(serde_json::json!({ "path": absolute })).expect("绑定");
        let op = Op::SetTrackSampler {
            track_id: yeban_model::EntityId::new(),
            old_sampler: None,
            new_sampler: Some(binding),
        };
        let batch = Op::Batch {
            ops: vec![op],
            description: "批量绑定采样器".to_owned(),
        };
        let warnings = sampler_binding_warnings(Some(&dir), std::slice::from_ref(&batch));
        assert!(
            warnings
                .iter()
                .any(|item| item.get("reason").and_then(Value::as_str) == Some("sample_missing")),
            "批内缺样本必须产生 sample_missing 警告: {warnings:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-2201：没有工程路径（`project_path = None`）时**绝对**绑定仍要检查。
    ///
    /// 绝对路径不需要工程目录解析（`resolve_sampler_path` 对它只试它自己）；修前
    /// 这里在函数开头整体 `return Vec::new()`，于是一条缺失样本被静默吞掉。
    #[test]
    fn sampler_binding_warnings_checks_absolute_binding_without_project_path() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-sampler-noproject-{}-{}",
            std::process::id(),
            yeban_model::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        std::fs::write(dir.join("kit.sfz"), "<region> sample=gone.wav key=60\n").expect("写 SFZ");
        let absolute = dir.join("kit.sfz").to_string_lossy().into_owned();
        let binding: yeban_model::SamplerBinding =
            serde_json::from_value(serde_json::json!({ "path": absolute })).expect("绑定");
        let op = Op::SetTrackSampler {
            track_id: yeban_model::EntityId::new(),
            old_sampler: None,
            new_sampler: Some(binding),
        };
        let warnings = sampler_binding_warnings(None, std::slice::from_ref(&op));
        assert!(
            warnings
                .iter()
                .any(|item| item.get("reason").and_then(Value::as_str) == Some("sample_missing")),
            "无工程路径时绝对绑定缺样本也必须报 sample_missing: {warnings:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-2201：相对绑定 ＋ 无工程路径 ⇒ 明确登记 `path_unresolved`，**不静默**。
    #[test]
    fn sampler_binding_warnings_marks_relative_binding_unresolved_without_project_path() {
        let binding: yeban_model::SamplerBinding =
            serde_json::from_value(serde_json::json!({ "path": "assets/samples/tmp/kit.sfz" }))
                .expect("绑定");
        let op = Op::SetTrackSampler {
            track_id: yeban_model::EntityId::new(),
            old_sampler: None,
            new_sampler: Some(binding),
        };
        let warnings = sampler_binding_warnings(None, std::slice::from_ref(&op));
        assert_eq!(
            warnings.len(),
            1,
            "相对绑定在无工程路径时必须登记一条: {warnings:?}"
        );
        assert_eq!(warnings[0]["reason"], "path_unresolved", "{warnings:?}");
    }

    /// T-FIX-2002200：写淡值触发包含式重叠时，提案回执必须点名"无 XF + duck"；
    /// 清除淡值（`new_*` 全 `None`）时规划器不再启用自动 XF，不得留下旧警告。
    #[test]
    fn fade_on_containment_reports_no_crossfade_and_clearing_it_does_not() {
        use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, TrackKind, TrackV3};

        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let outer_clip_id = EntityId::new();
        let inner_clip_id = EntityId::new();
        let outer_placement_id = EntityId::new();
        let inner_placement_id = EntityId::new();
        let asset = yeban_model::AssetHash::of_bytes(b"t2200-mcp-audio");
        project.clip_pool.insert(
            outer_clip_id,
            ClipPoolEntry {
                id: outer_clip_id,
                name: "长垫底".to_owned(),
                content: ClipContent::Audio {
                    asset: asset.clone(),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                },
            },
        );
        project.clip_pool.insert(
            inner_clip_id,
            ClipPoolEntry {
                id: inner_clip_id,
                name: "短插句".to_owned(),
                content: ClipContent::Audio {
                    asset,
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: "音频 1".to_owned(),
            kind: TrackKind::Audio,
            ..TrackV3::default()
        };
        track.clips.insert(
            outer_placement_id,
            ClipPlacement {
                id: outer_placement_id,
                clip_id: outer_clip_id,
                start_tick: 0,
                duration_ticks: 1000,
                ..ClipPlacement::default()
            },
        );
        track.clips.insert(
            inner_placement_id,
            ClipPlacement {
                id: inner_placement_id,
                clip_id: inner_clip_id,
                start_tick: 100,
                duration_ticks: 100,
                fade_in_ticks: Some(10),
                fade_out_ticks: Some(10),
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);

        let op = Op::SetClipPlacementFade {
            track_id,
            placement_id: inner_placement_id,
            old_fade_in_ticks: None,
            old_fade_out_ticks: None,
            new_fade_in_ticks: Some(10),
            new_fade_out_ticks: Some(10),
        };
        let warnings =
            containment_overlap_no_crossfade_warnings(&project, std::slice::from_ref(&op));
        assert_eq!(warnings.len(), 1, "必须报出这对包含式重叠: {warnings:?}");
        assert_eq!(warnings[0]["code"], "containmentOverlapNoCrossfade");
        assert_eq!(
            warnings[0]["innerPlacementId"],
            inner_placement_id.to_canonical_string()
        );
        assert_eq!(warnings[0]["hardCutAtTick"], 200);
        let message = warnings[0]["message"].as_str().expect("message");
        assert!(message.contains("无 XF"), "{message}");
        assert!(
            warnings[0]["nextStep"]
                .as_str()
                .unwrap_or_default()
                .contains("duck"),
            "必须给出 duck 下一步: {warnings:?}"
        );

        let cleared = Op::SetClipPlacementFade {
            track_id,
            placement_id: inner_placement_id,
            old_fade_in_ticks: Some(10),
            old_fade_out_ticks: Some(10),
            new_fade_in_ticks: None,
            new_fade_out_ticks: None,
        };
        let mut cleared_project = project.clone();
        cleared
            .apply(&mut cleared_project)
            .expect("清除淡值必须能施加");
        assert!(
            containment_overlap_no_crossfade_warnings(&cleared_project, &[cleared]).is_empty(),
            "没有显式 fade ⇒ 自动 XF 未启用，不得报旧警告"
        );
    }

    /// T-FIX-2201：`Op::Batch` 内装在静音轨上的设备同样要出 `deviceOnSilentTrack`。
    ///
    /// 正对照：同一条 op 不包 Batch（候选 `Aux Reverb` 就是 0 摆放）行为不变；
    /// 包在 Batch 里也必须报；装在有发声摆放的 `Lead` 上（批内 / 批外）都不报。
    #[test]
    fn device_on_silent_track_warnings_walks_batches() {
        // `filled_project` 的每条轨都有内容（Aux 也有 Lead 的 SendToAux 入边）⇒
        // 这里把 Lead 的摆放清空，造一条**确定**的 0 摆放且无入边的轨作正样本，
        // 再拿仍有一条音频摆放的 Bass 作负对照。
        let mut project = yeban_model::samples::filled_project();
        let lead_id = project
            .tracks
            .values()
            .find(|track| track.name == "Lead")
            .expect("fixture 的 Lead")
            .id;
        project
            .tracks
            .get_mut(&lead_id)
            .expect("Lead")
            .clips
            .clear();
        let silent = project.tracks.get(&lead_id).expect("Lead");
        let sounding = project
            .tracks
            .values()
            .find(|track| track.name == "Bass")
            .expect("fixture 的 Bass");
        let device = |name: &str| DeviceDefinition {
            id: EntityId::new(),
            name: name.to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: Vec::new(),
            latency_samples: 0,
            plugin: None,
        };
        let silent_op = Op::InsertDevice {
            track_id: silent.id,
            slot_index: 0,
            device: device("Yeban Comp"),
        };
        let batch = Op::Batch {
            ops: vec![silent_op.clone()],
            description: "批量装设备".to_owned(),
        };
        let wrapped = device_on_silent_track_warnings(&project, std::slice::from_ref(&batch));
        assert_eq!(
            wrapped.len(),
            1,
            "批内装在静音轨上的设备必须报一条: {wrapped:?}"
        );
        assert_eq!(wrapped[0]["code"], "deviceOnSilentTrack", "{wrapped:?}");
        assert_eq!(wrapped[0]["trackId"], silent.id.to_canonical_string());
        // 批外行为不变：同一条 op 单发也报；装在有发声摆放的轨上（批内/批外）都不报。
        assert_eq!(
            device_on_silent_track_warnings(&project, std::slice::from_ref(&silent_op)).len(),
            1
        );
        let sounding_op = Op::InsertDevice {
            track_id: sounding.id,
            slot_index: 0,
            device: device("Yeban Comp"),
        };
        assert!(
            device_on_silent_track_warnings(&project, std::slice::from_ref(&sounding_op))
                .is_empty()
        );
        let sounding_batch = Op::Batch {
            ops: vec![sounding_op],
            description: "批量装设备".to_owned(),
        };
        assert!(
            device_on_silent_track_warnings(&project, std::slice::from_ref(&sounding_batch))
                .is_empty(),
            "有发声摆放的轨不该报"
        );
    }

    #[test]
    fn save_without_changes_is_skipped_unless_forced() {
        let mut domain = domain_with_assets();
        let no_force = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("执行");
        assert_eq!(no_force["status"], "success");

        // `force` 走真落盘路径 → 路径不存在 ⇒ IO_ERROR（领域失败, 带内）。
        let forced = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({"force": true})),
        )
        .expect("执行");
        assert_eq!(forced["status"], "error");
        assert_eq!(forced["error"]["code"], "IO_ERROR");
    }

    #[test]
    fn save_to_missing_parent_is_structured_file_not_found() {
        let mut domain = domain_with_assets();
        let missing = std::env::temp_dir()
            .join(format!(
                "yeban-mcp-t958-{}-{}",
                std::process::id(),
                EntityId::new().to_canonical_string()
            ))
            .join("song.yeban");
        let response = execute(
            &mut domain,
            &call(
                "yeban_save_project",
                serde_json::json!({"path": missing.display().to_string(), "force": true}),
            ),
        )
        .expect("执行");
        assert_eq!(response["status"], "error");
        assert_eq!(response["error"]["code"], "FILE_NOT_FOUND");
        let data = &response["error"]["data"];
        assert_eq!(data["field"], "path");
        assert_eq!(data["path"], missing.display().to_string());
        assert_eq!(
            data["parent"],
            missing.parent().expect("父目录").display().to_string()
        );
        assert_eq!(data["reason"], "parentDirectoryMissing");
        assert!(
            data["nextStep"].get("arguments").is_none(),
            "nextStep 不得原样回放坏 path: {data}"
        );
        assert!(
            !data["detail"]
                .as_str()
                .unwrap_or_default()
                .contains(".lock"),
            "业务错误文案不得只暴露内部 .lock: {data}"
        );
    }

    #[test]
    fn save_to_existing_directory_still_succeeds() {
        let mut domain = domain_with_assets();
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-t958-ok-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("song.yeban");
        let response = execute(
            &mut domain,
            &call(
                "yeban_save_project",
                serde_json::json!({"path": path.display().to_string(), "force": true}),
            ),
        )
        .expect("执行");
        assert_eq!(response["status"], "success", "{response}");
        assert_eq!(response["data"]["path"], path.display().to_string());
        assert_eq!(response["data"]["saved"], true);
        assert!(path.is_file(), "已存在目录保存必须真的落盘");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// T-FIX-43 判据用的**独占**临时工程路径（自己的目录，⛔ 不碰
    /// `unique_path()` 的父目录 —— 见 `wav_fixture` 的 CI 教训）。
    fn proposal_disk_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-unit-proposals-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir.join("song.yeban")
    }

    /// 在 `path` 上新建并打开一份真工程（`create: true` 的种子工程自带
    /// MIDI 材料，`propose_section` 可直接用）。
    fn create_on_disk(domain: &mut Domain, path: &Path) {
        let opened = execute(
            domain,
            &call(
                "yeban_open_project",
                serde_json::json!({"path": path.display().to_string(), "create": true}),
            ),
        )
        .expect("执行");
        assert_eq!(opened["status"], "success", "新建必须成功: {opened}");
    }

    /// 关闭后从磁盘重新打开同一份工程。
    fn reopen_from_disk(domain: &mut Domain, path: &Path) {
        let closed =
            execute(domain, &call("yeban_close_project", serde_json::json!({}))).expect("执行");
        assert_eq!(closed["status"], "success", "关闭必须成功: {closed}");
        let opened = execute(
            domain,
            &call(
                "yeban_open_project",
                serde_json::json!({"path": path.display().to_string()}),
            ),
        )
        .expect("执行");
        assert_eq!(opened["status"], "success", "重开必须成功: {opened}");
    }

    /// 提一条提案并返回它的身份（经 `yeban_list_proposals` 发现，
    /// 与真实调用方同一条面）。
    fn propose_and_get_id(domain: &mut Domain) -> String {
        let proposed = execute(
            domain,
            &call(
                "yeban_propose_section",
                serde_json::json!({"sectionName": "Chorus", "stylePreset": "lo_fi_hip_hop", "bars": 8}),
            ),
        )
        .expect("执行");
        assert_eq!(proposed["status"], "success", "提案必须成功: {proposed}");
        let listed =
            execute(domain, &call("yeban_list_proposals", serde_json::json!({}))).expect("执行");
        let proposals = listed["data"]["proposals"]
            .as_array()
            .expect("proposals 数组");
        assert_eq!(proposals.len(), 1, "应当恰有一条未合并提案: {listed}");
        proposals[0]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned()
    }

    fn listed_proposal_ids(domain: &mut Domain) -> Vec<String> {
        let listed =
            execute(domain, &call("yeban_list_proposals", serde_json::json!({}))).expect("执行");
        assert_eq!(listed["status"], "success", "清单必须成功: {listed}");
        listed["data"]["proposals"]
            .as_array()
            .expect("proposals 数组")
            .iter()
            .map(|entry| entry["proposalId"].as_str().expect("proposalId").to_owned())
            .collect()
    }

    /// 落盘容器里有没有 `proposals.json` 条目（直接读文件字节，不经会话）。
    fn disk_has_proposals_segment(path: &Path) -> bool {
        let bytes = std::fs::read(path).expect("读工程文件");
        let archive = yeban_model::container::read_container(
            &bytes,
            &yeban_model::container::ContainerLimits::default(),
        )
        .expect("容器必须可读");
        archive
            .names()
            .any(|name| name == yeban_model::container::PROPOSALS_JSON_NAME)
    }

    /// T-FIX-2004831 往返夹具 —— `filled_project` 注入内存、工程路径唯一
    ///（保存/关闭/重开走同一份落盘文件）。
    fn round_trip_domain(tag: &str) -> (Domain, PathBuf) {
        let path = proposal_disk_path(tag);
        let mut domain = Domain::new();
        domain.set_now_ms(1_760_000_000_000);
        domain
            .open_in_memory_with_assets(
                path.clone(),
                yeban_model::samples::filled_project(),
                false,
                yeban_model::samples::filled_project_assets(),
            )
            .expect("注入规范工程");
        (domain, path)
    }

    /// T-FIX-2004831 往返骨架：建提案（`autoMerge` 缺省 `false`）→ 保存 →
    /// 关闭重开 → 仍为 open 且 kind 不变 → 可 merge。
    fn assert_proposal_round_trip(
        domain: &mut Domain,
        path: &Path,
        tool: &str,
        args: serde_json::Value,
        expected_kind: &str,
    ) {
        let created = execute(domain, &call(tool, args)).expect("执行");
        assert_eq!(created["status"], "success", "建提案必须成功: {created}");
        let listed =
            execute(domain, &call("yeban_list_proposals", serde_json::json!({}))).expect("执行");
        let rows = listed["data"]["proposals"]
            .as_array()
            .expect("proposals 数组");
        assert_eq!(rows.len(), 1, "应当恰有一条未合并提案: {listed}");
        assert_eq!(
            rows[0]["kind"], expected_kind,
            "提案类别须为 {expected_kind}: {listed}"
        );
        assert_eq!(rows[0]["status"], "open", "提案须为 open: {listed}");
        let proposal_id = rows[0]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();

        // 过滤入口与恢复表是同一份词表：按本类别过滤必须被接受，而不是
        // `INVALID_PARAMETER_RANGE`。
        let filtered = execute(
            domain,
            &call(
                "yeban_list_proposals",
                serde_json::json!({"kind": expected_kind}),
            ),
        )
        .expect("按类别过滤");
        assert_eq!(filtered["status"], "success", "过滤必须成功: {filtered}");
        assert_eq!(
            filtered["data"]["proposals"]
                .as_array()
                .expect("proposals 数组")
                .len(),
            1,
            "按类别过滤应命中唯一提案: {filtered}"
        );

        let saved =
            execute(domain, &call("yeban_save_project", serde_json::json!({}))).expect("执行");
        assert_eq!(saved["data"]["saved"], true, "保存必须成功: {saved}");
        assert!(
            disk_has_proposals_segment(path),
            "落盘容器必须带 proposals.json"
        );

        reopen_from_disk(domain, path);
        let listed =
            execute(domain, &call("yeban_list_proposals", serde_json::json!({}))).expect("执行");
        let rows = listed["data"]["proposals"]
            .as_array()
            .expect("proposals 数组");
        assert_eq!(rows.len(), 1, "重开后未合并提案必须还在: {listed}");
        assert_eq!(rows[0]["proposalId"], proposal_id, "重开后提案身份不变");
        assert_eq!(
            rows[0]["kind"], expected_kind,
            "重开后类别仍为 {expected_kind}: {listed}"
        );
        assert_eq!(rows[0]["status"], "open", "重开后仍为 open: {listed}");

        let merged = execute(
            domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({"proposalId": proposal_id}),
            ),
        )
        .expect("执行");
        assert_eq!(
            merged["data"]["merged"], true,
            "重开后合并必须成功: {merged}"
        );
        assert!(listed_proposal_ids(domain).is_empty(), "合并后清单须空");
    }

    /// T-FIX-2004831：`move_track` 提案必须往返存活（此前恢复白名单没有该
    /// 类别，保存后重开整段 `IO_ERROR`）。生产修复已由 T-FIX-2004528 落地，
    /// 本判据钉住该类别的 save/reopen/merge 闭环不被回退。
    #[test]
    fn move_track_proposal_survives_save_and_reopen_and_merges() {
        let (mut domain, path) = round_trip_domain("move-track-roundtrip");
        let bass = domain
            .active_project()
            .expect("工程")
            .tracks
            .values()
            .find(|track| track.name == "Bass")
            .expect("Bass 轨")
            .id;
        assert_proposal_round_trip(
            &mut domain,
            &path,
            "yeban_move_track",
            serde_json::json!({
                "trackId": bass.to_canonical_string(),
                "newIndex": 0,
            }),
            "move_track",
        );
    }

    /// T-FIX-2004831：`generate_drum_pattern` 提案必须往返存活（此前恢复
    /// 白名单没有该类别，保存后重开整段 `IO_ERROR`）。
    #[test]
    fn drum_pattern_proposal_survives_save_and_reopen_and_merges() {
        let (mut domain, path) = round_trip_domain("drum-pattern-roundtrip");
        assert_proposal_round_trip(
            &mut domain,
            &path,
            "yeban_generate_drum_pattern",
            serde_json::json!({"style": "trap"}),
            "generate_drum_pattern",
        );
    }

    /// T-FIX-43 主判据：未合并提案随工程落盘 —— propose → save → 重开 →
    /// 还在且可 merge；merge 后再保存重开 ⇒ 不再出现，容器里也没有提案段。
    #[test]
    fn unmerged_proposal_survives_save_and_reopen_and_merges() {
        let path = proposal_disk_path("merge");
        let mut domain = Domain::new();
        domain.set_now_ms(1_760_000_000_000);
        create_on_disk(&mut domain, &path);
        let proposal_id = propose_and_get_id(&mut domain);

        // 只提案、未改文档：保存**不得**被"无变化"跳过（本修复的核心回归点）。
        let saved = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("执行");
        assert_eq!(saved["status"], "success");
        assert_eq!(
            saved["data"]["saved"], true,
            "只增提案的保存不得跳过: {saved}"
        );
        assert_eq!(saved["data"]["skipped"], false);
        assert!(
            disk_has_proposals_segment(&path),
            "落盘容器必须带 proposals.json"
        );
        // 幂等：紧接着再保存一次 ⇒ 无变化跳过（段摘要已推进到已保存口径）。
        let saved_again = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("执行");
        assert_eq!(
            saved_again["data"]["skipped"], true,
            "无变化的第二次保存应当跳过: {saved_again}"
        );

        reopen_from_disk(&mut domain, &path);
        assert_eq!(
            listed_proposal_ids(&mut domain),
            vec![proposal_id.clone()],
            "重开后未合并提案必须还在"
        );

        // 恢复出的提案必须可合并（记录与图谱都恢复了才行）。
        let merged = execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({"proposalId": proposal_id}),
            ),
        )
        .expect("执行");
        assert_eq!(merged["status"], "success", "重开后合并必须成功: {merged}");
        assert!(listed_proposal_ids(&mut domain).is_empty());

        let saved = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("执行");
        assert_eq!(saved["data"]["saved"], true);
        assert!(
            !disk_has_proposals_segment(&path),
            "合并并保存后容器不得再带 proposals.json（落盘同步清除）"
        );
        reopen_from_disk(&mut domain, &path);
        assert!(
            listed_proposal_ids(&mut domain).is_empty(),
            "合并后的提案重开不得复活"
        );
    }

    /// T-FIX-43：reject 之后保存重开 ⇒ 提案不再出现，容器无提案段。
    #[test]
    fn rejected_proposal_does_not_reappear_after_save_and_reopen() {
        let path = proposal_disk_path("reject");
        let mut domain = Domain::new();
        domain.set_now_ms(1_760_000_000_000);
        create_on_disk(&mut domain, &path);
        let proposal_id = propose_and_get_id(&mut domain);

        let saved = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("执行");
        assert_eq!(saved["data"]["saved"], true);
        reopen_from_disk(&mut domain, &path);
        assert_eq!(listed_proposal_ids(&mut domain), vec![proposal_id.clone()]);

        let rejected = execute(
            &mut domain,
            &call(
                "yeban_reject_proposal",
                serde_json::json!({"proposalId": proposal_id, "reason": "declined"}),
            ),
        )
        .expect("执行");
        assert_eq!(rejected["status"], "success", "拒绝必须成功: {rejected}");

        // 只拒绝、不改文档：保存同样不得跳过（段摘要变了）。
        let saved = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("执行");
        assert_eq!(
            saved["data"]["saved"], true,
            "只拒绝提案的保存不得跳过: {saved}"
        );
        assert!(
            !disk_has_proposals_segment(&path),
            "拒绝并保存后容器不得再带 proposals.json"
        );
        reopen_from_disk(&mut domain, &path);
        assert!(
            listed_proposal_ids(&mut domain).is_empty(),
            "被拒绝的提案重开不得复活"
        );
    }

    /// T-FIX-43：没有提案的工程保存后容器无提案段，重开按空集处理、不报错
    /// （旧工程口径）。
    #[test]
    fn project_without_proposals_opens_with_an_empty_proposal_set() {
        let path = proposal_disk_path("none");
        let mut domain = Domain::new();
        domain.set_now_ms(1_760_000_000_000);
        create_on_disk(&mut domain, &path);
        let saved = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({"force": true})),
        )
        .expect("执行");
        assert_eq!(saved["data"]["saved"], true);
        assert!(
            !disk_has_proposals_segment(&path),
            "没有未合并提案时不得写空段"
        );
        reopen_from_disk(&mut domain, &path);
        assert!(listed_proposal_ids(&mut domain).is_empty());
    }

    /// T-FIX-43：提案段损坏 ⇒ 打开响亮失败（⛔ 不静默丢弃未决工作）。
    #[test]
    fn a_corrupt_proposals_segment_fails_the_open_loudly() {
        let path = proposal_disk_path("corrupt");
        let mut domain = Domain::new();
        domain.set_now_ms(1_760_000_000_000);
        create_on_disk(&mut domain, &path);
        let _ = propose_and_get_id(&mut domain);
        let saved = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("执行");
        assert_eq!(saved["data"]["saved"], true);
        let closed = execute(
            &mut domain,
            &call("yeban_close_project", serde_json::json!({})),
        )
        .expect("执行");
        assert_eq!(closed["status"], "success");

        // 把容器里的提案段换成坏 JSON 后重写文件（经容器层读写，保持其余
        // 条目逐字节不变）。
        let bytes = std::fs::read(&path).expect("读工程文件");
        let archive = yeban_model::container::read_project_container(
            &bytes,
            &yeban_model::container::ContainerLimits::default(),
        )
        .expect("容器必须可读");
        assert!(archive.proposals.is_some(), "前置：提案段必须在盘上");
        let borrowed_assets: Vec<(&AssetHash, &[u8])> = archive
            .assets
            .iter()
            .map(|(hash, data)| (hash, data.as_slice()))
            .collect();
        let borrowed_presets: Vec<(&str, &[u8])> = archive
            .embedded_presets
            .iter()
            .map(|(name, data)| (name.as_str(), data.as_slice()))
            .collect();
        let damaged = yeban_model::container::write_project_container_with_proposals_borrowed(
            &archive.project,
            &archive.history_dag,
            &borrowed_assets,
            &borrowed_presets,
            Some(b"{not json".as_slice()),
        )
        .expect("重写容器");
        std::fs::write(&path, damaged).expect("写回工程文件");

        let opened = execute(
            &mut domain,
            &call(
                "yeban_open_project",
                serde_json::json!({"path": path.display().to_string()}),
            ),
        )
        .expect("执行");
        assert_eq!(
            opened["status"], "error",
            "坏提案段必须让打开失败，而不是静默丢弃: {opened}"
        );
    }

    #[test]
    fn render_master_validates_first_then_really_writes_a_master() {
        let mut domain = domain();
        // 坏参数: 领域错误码 (带内 ToolResponse) —— 校验仍然先于渲染。
        let bad = execute(
            &mut domain,
            &call(
                "yeban_render_master",
                serde_json::json!({"format": "flac", "sampleRate": 48000}),
            ),
        )
        .expect("带内");
        assert_eq!(bad["status"], "error");
        assert_eq!(bad["error"]["code"], "INVALID_PARAMETER_RANGE");

        // 好参数: 真的渲染 + 真的落盘。
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-render-unit-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let out = dir.join("master.wav");
        let good = execute(
            &mut domain,
            &call(
                "yeban_render_master",
                serde_json::json!({
                    "format": "wav",
                    "sampleRate": 48000,
                    "path": out.display().to_string(),
                }),
            ),
        )
        .expect("带内");
        assert_eq!(good["status"], "success", "{good}");
        assert_eq!(good["data"]["rendered"], true);
        assert_eq!(good["data"]["path"], out.display().to_string());
        let written = std::fs::read(&out).expect("产物必须真的存在");
        assert_eq!(
            written.len(),
            usize::try_from(good["data"]["bytes"].as_u64().expect("bytes")).expect("小尺寸")
        );
        // 128 BPM / 960 PPQ / 3840 tick ⇒ 1.875 s ⇒ 90 000 帧 @ 48 kHz。
        assert_eq!(good["data"]["frames"], 90_000);
        assert_eq!(good["data"]["channels"], 2);
        assert_eq!(good["data"]["bitDepth"], 24);
        assert_eq!(
            good["data"]["sha256"].as_str().expect("sha256").len(),
            64,
            "整份文件的 SHA-256"
        );
        assert!(
            good["data"]["unsupported"]
                .as_array()
                .expect("unsupported 必须是数组")
                .iter()
                .any(|key| key == "audioClips"),
            "规范样本工程含音频片段, 必须如实登记未渲染: {good}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn render_master_without_a_project_is_no_active_project() {
        let mut domain = Domain::new();
        let value = execute(
            &mut domain,
            &call(
                "yeban_render_master",
                serde_json::json!({"format": "wav", "sampleRate": 48000}),
            ),
        )
        .expect("带内");
        assert_eq!(value["error"]["code"], "NO_ACTIVE_PROJECT");
    }

    #[test]
    fn audition_proposal_renders_audible_wav_without_touching_project_or_graph() {
        let mut domain = domain_with_assets();
        let track = fixture_track(&domain);
        let created = execute(
            &mut domain,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.9,
                }),
            ),
        )
        .expect("创建提案");
        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();
        let project_before =
            serde_json::to_vec(domain.active_project().expect("工程")).expect("工程可序列化");
        let head_before = domain.active_head();
        let commits_before = domain.commit_count();
        let proposals_before = domain.proposal_count();
        let revision_before = domain.apply_revision;

        let audition = execute(
            &mut domain,
            &call(
                "yeban_audition_proposal",
                serde_json::json!({"proposalId": proposal_id, "seconds": 1}),
            ),
        )
        .expect("试听渲染");
        assert_eq!(audition["status"], "success");
        assert_eq!(audition["data"]["audition"], true);
        assert_eq!(audition["data"]["dryRunOnly"], true);
        assert_eq!(audition["data"]["projectChanged"], false);
        assert_eq!(audition["data"]["wroteFile"], false);
        let encoded = audition["data"]["wavBase64"].as_str().expect("base64 WAV");
        assert!(
            encoded.starts_with("UklGR"),
            "必须是 RIFF/WAV 的 base64（UklGR = RIFF）: {}",
            &encoded[..encoded.len().min(16)]
        );
        let frames = audition["data"]["frames"].as_u64().expect("frames");
        assert_eq!(frames, 48_000, "1 秒 48 kHz 必须是 48000 帧");
        assert_eq!(audition["data"]["sha256"].as_str().map(str::len), Some(64));
        assert!(
            audition["data"]["durationSeconds"]
                .as_f64()
                .is_some_and(|seconds| (seconds - 1.0).abs() < 1e-9)
        );

        let project_after =
            serde_json::to_vec(domain.active_project().expect("工程")).expect("工程可序列化");
        assert_eq!(project_before, project_after, "试听必须一位都不改工程字节");
        assert_eq!(domain.active_head(), head_before, "提交头不得移动");
        assert_eq!(domain.commit_count(), commits_before, "提交数不得增加");
        assert_eq!(
            domain.proposal_count(),
            proposals_before,
            "提案记录不得增删"
        );
        assert_eq!(domain.apply_revision, revision_before, "施加修订号不得推进");
        assert_eq!(
            domain
                .proposal(&parse_id(&proposal_id, "proposalId").expect("id"))
                .expect("提案")
                .status,
            ProposalStatus::Open,
            "试听后提案仍必须是 open"
        );
    }

    #[test]
    fn proposal_lifecycle_is_traceable_and_idempotent() {
        let mut domain = domain();
        let track = fixture_track(&domain);
        let created = execute(
            &mut domain,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.25,
                }),
            ),
        )
        .expect("创建提案");
        assert_eq!(created["status"], "success");
        assert_eq!(created["data"]["projectUnchanged"], true);
        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();
        assert_eq!(domain.proposal_count(), 1);

        // 合并。
        let merged = execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({"proposalId": proposal_id, "commitMessage": "接入宏"}),
            ),
        )
        .expect("合并");
        assert_eq!(merged["data"]["merged"], true);
        assert_eq!(merged["data"]["alreadyMerged"], false);
        assert_eq!(
            merged["data"]["persisted"], false,
            "合并只改内存态 ⇒ 未 save 前必须报 persisted:false"
        );
        assert_eq!(
            merged["data"]["nextStep"]["tool"], "yeban_save_project",
            "未落盘时必须给出可执行的保存下一步"
        );
        assert_eq!(
            merged["data"]["nextStep"]["arguments"],
            serde_json::json!({})
        );
        assert_eq!(domain.commit_count(), 3, "根提交 + 提案提交 + 合并提交");

        // 幂等: 再合并一次不重复施加。
        let again = execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({"proposalId": proposal_id, "commitMessage": "接入宏"}),
            ),
        )
        .expect("再合并");
        assert_eq!(again["data"]["alreadyMerged"], true);
        assert_eq!(again["data"]["appliedOps"], 0);
        assert_eq!(
            again["data"]["persisted"], false,
            "幂等回执同样要诚实报未落盘（此刻仍未 save）"
        );
        assert_eq!(again["data"]["nextStep"]["tool"], "yeban_save_project");
        assert_eq!(domain.commit_count(), 3, "不得新增提交");

        // 已合并的提案不能再拒绝。
        let rejected = execute(
            &mut domain,
            &call(
                "yeban_reject_proposal",
                serde_json::json!({"proposalId": proposal_id, "reason": "反悔"}),
            ),
        )
        .expect("带内");
        assert_eq!(rejected["error"]["code"], "CONFLICT");
    }

    /// 判据：merge 回执的 `persisted`/`nextStep` 必须随真实落盘翻转。
    ///
    /// 旧回执只报 `merged` ⇒ 调用方会误以为文件已更新；这里把
    /// “merge 后未 save = false + 可执行 nextStep；save 后再 merge = true + null”
    /// 钉在同一个真实 Domain 上，而不是只检查字段是否存在。
    #[test]
    fn merge_receipt_reports_persisted_after_save() {
        let mut domain = domain_with_assets();
        let track = fixture_track(&domain);
        let created = execute(
            &mut domain,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.25,
                }),
            ),
        )
        .expect("创建提案");
        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();

        let merged = execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({"proposalId": proposal_id, "commitMessage": "落盘判据"}),
            ),
        )
        .expect("合并");
        assert_eq!(merged["data"]["persisted"], false);
        assert_eq!(merged["data"]["nextStep"]["tool"], "yeban_save_project");

        // 另存到独立临时目录（父目录先建好；不能复用 `unique_path()` 的缺失父目录，
        // 那条路径被“父目录缺失必须报错”的判据共用）。
        let scratch = std::env::temp_dir().join(format!(
            "yeban-mcp-merge-persisted-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&scratch).expect("建临时目录");
        let save_path = scratch.join("after-merge.yeban");
        let saved = execute(
            &mut domain,
            &call(
                "yeban_save_project",
                serde_json::json!({
                    "path": save_path.display().to_string(),
                    "force": true,
                }),
            ),
        )
        .expect("落盘");
        assert_eq!(saved["status"], "success", "{saved}");

        let again = execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({"proposalId": proposal_id, "commitMessage": "落盘判据"}),
            ),
        )
        .expect("再合并");
        assert_eq!(again["data"]["alreadyMerged"], true);
        assert_eq!(
            again["data"]["persisted"], true,
            "save 之后幂等回执必须报已落盘"
        );
        assert!(
            again["data"]["nextStep"].is_null(),
            "已落盘时 nextStep 必须为 null: {again}"
        );
    }

    /// **sectionName 非空判据（ISS-MX3CELS4-996885）**：空串/纯空白（含全角空格）必须
    /// 在 `plan_propose_section` 取到参数后立即拒绝，错误码 `INVALID_PARAMETER_RANGE`，
    /// 报文和 `data` 同时点名 `sectionName`，且不得创建提案。合法名称的首尾空格
    /// 保留原名（不 trim 后写入）。
    #[test]
    fn propose_section_rejects_empty_or_whitespace_name_and_preserves_legal_spacing() {
        let mut domain = domain();
        for name in ["", "   ", "\t\n", "\u{3000}"] {
            let refused = execute(
                &mut domain,
                &call(
                    "yeban_propose_section",
                    serde_json::json!({
                        "sectionName": name,
                        "stylePreset": "lo_fi_hip_hop",
                        "bars": 8,
                    }),
                ),
            )
            .expect("带内错误");
            assert_eq!(refused["status"], "error", "空/空白名称必须被拒: {refused}");
            assert_eq!(
                refused["error"]["code"], "INVALID_PARAMETER_RANGE",
                "必须是参数范围错误: {refused}"
            );
            assert_eq!(
                refused["error"]["data"]["parameter"], "sectionName",
                "data 必须点名 sectionName: {refused}"
            );
            assert_eq!(
                refused["error"]["data"]["expected"], "non-empty string",
                "data 必须说明非空字符串: {refused}"
            );
            assert!(
                refused["error"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("sectionName")),
                "报文必须点名 sectionName: {refused}"
            );
            assert_eq!(domain.proposal_count(), 0, "拒绝后不得留下提案: {refused}");
        }

        let before: BTreeSet<String> = domain
            .active_project()
            .expect("工程")
            .sections
            .values()
            .map(|section| section.name.clone())
            .collect();
        let accepted = execute(
            &mut domain,
            &call(
                "yeban_propose_section",
                serde_json::json!({
                    "sectionName": "  Verse  ",
                    "stylePreset": "lo_fi_hip_hop",
                    "bars": 8,
                    "autoMerge": true,
                }),
            ),
        )
        .expect("执行");
        assert_eq!(
            accepted["status"], "success",
            "合法名称必须成功: {accepted}"
        );
        assert_eq!(accepted["data"]["autoMerged"], true, "{accepted}");
        let after: BTreeSet<String> = domain
            .active_project()
            .expect("工程")
            .sections
            .values()
            .map(|section| section.name.clone())
            .collect();
        assert!(
            after.difference(&before).any(|name| name == "  Verse  "),
            "合法名称的首尾空格必须原样保留: before={before:?} after={after:?}"
        );
    }

    /// 判据：合并提案写出的是一条**多父合并提交**，且"提案基于哪个提交"是图谱里的一条父边。
    ///
    /// 关闭 `docs/ledger/tools-domain-notes.md` 的 **needs-5** 第二半（模型层已提供
    /// `CommitGraph::append_merge` 与 `CommitGraph::create_branch`）。
    ///
    /// 三个量各自钉住一件事：
    ///
    /// 1. 合并提交的父集合**逐位**是 `[合并前的活跃头, 提案头]` ⇒ "并了谁"写进图谱；
    /// 2. `CommitGraph::ancestry` 只走第一父 ⇒ 提案的提交**不**进主干祖先链，
    ///    因此撤销仍然是"一次回退整套 AI 变更"；
    /// 3. 提案分支头的第一父 = 提案的 `baseCommit` ⇒ 分叉点也在图谱里。
    ///
    /// ⭐ T-FIX-1104：空 `reason` 必须响亮拒绝（`INVALID_PARAMETER_RANGE` + 点名参数），
    ///    不得原样进 `Plan::Reject` 被归档成空 resolution。
    #[test]
    fn rejecting_a_proposal_with_an_empty_reason_is_refused() {
        let mut domain = domain();
        let track = fixture_track(&domain);
        let created = execute(
            &mut domain,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.25,
                }),
            ),
        )
        .expect("创建提案");
        assert_eq!(created["status"], "success", "{created}");
        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();

        let refused = execute(
            &mut domain,
            &call(
                "yeban_reject_proposal",
                serde_json::json!({"proposalId": proposal_id, "reason": ""}),
            ),
        )
        .expect("带内错误");
        assert_eq!(refused["status"], "error", "{refused}");
        assert_eq!(refused["error"]["code"], "INVALID_PARAMETER_RANGE");
        assert_eq!(refused["error"]["data"]["parameter"], "reason");
        assert!(
            refused["error"]["data"]["expected"]
                .as_str()
                .is_some_and(|expected| expected.contains("non-empty")),
            "expected 必须说明非空: {refused}"
        );
        assert_eq!(domain.proposal_count(), 1, "拒绝被拒后提案必须仍在");
    }

    /// ⭐ T-FIX-1104：纯空白 `reason` 与空串同罪。
    #[test]
    fn rejecting_a_proposal_with_a_whitespace_only_reason_is_refused() {
        let mut domain = domain();
        let track = fixture_track(&domain);
        let created = execute(
            &mut domain,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.25,
                }),
            ),
        )
        .expect("创建提案");
        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();

        let refused = execute(
            &mut domain,
            &call(
                "yeban_reject_proposal",
                serde_json::json!({"proposalId": proposal_id, "reason": "  \t\n  "}),
            ),
        )
        .expect("带内错误");
        assert_eq!(refused["status"], "error", "{refused}");
        assert_eq!(refused["error"]["code"], "INVALID_PARAMETER_RANGE");
        assert_eq!(refused["error"]["data"]["parameter"], "reason");
        assert_eq!(domain.proposal_count(), 1);
    }

    /// ⭐ T-FIX-1104：正常 `reason` 仍逐字归档；缺失 `reason` 仍用既有缺省文本（钉住）。
    #[test]
    fn a_non_empty_reason_is_archived_and_a_missing_reason_keeps_the_legacy_default() {
        let mut domain1 = domain();
        let track = fixture_track(&domain1);
        let created = execute(
            &mut domain1,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.25,
                }),
            ),
        )
        .expect("创建提案");
        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();
        let rejected = execute(
            &mut domain1,
            &call(
                "yeban_reject_proposal",
                serde_json::json!({"proposalId": proposal_id, "reason": "织体过密"}),
            ),
        )
        .expect("拒绝");
        assert_eq!(rejected["status"], "success", "{rejected}");
        assert_eq!(
            rejected["data"]["proposal"]["resolution"], "织体过密",
            "正常原因必须逐字归档"
        );

        // 缺失 reason：既有缺省行为必须保留，⛔ 不能被本次修复一起改掉。
        let mut domain2 = domain();
        let track2 = fixture_track(&domain2);
        let created2 = execute(
            &mut domain2,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track2.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.25,
                }),
            ),
        )
        .expect("创建第二份提案");
        let id2 = created2["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();
        // 工具面把 `reason` 声明为必填，缺失在请求层即 MissingParam；缺省文本
        // 只属于宿主放弃路径（reject_plan 的 None 入参），在这里直接钉住它。
        let id2 = parse_id(&id2, "proposalId").expect("提案身份");
        let plan = reject_plan(&domain2, id2, None).expect("缺省原因拒绝计划");
        let Plan::Reject { reason, .. } = plan else {
            panic!("必须是 Reject 计划: {plan:?}");
        };
        assert_eq!(
            reason, "(未提供原因)",
            "缺失 reason 的既有缺省文本必须逐字保留"
        );
    }

    #[test]
    fn a_merged_proposal_is_a_two_parent_commit_and_the_base_is_a_real_parent() {
        let mut domain = domain();
        let track = fixture_track(&domain);
        let base_commit = domain.active_head().expect("基线头");

        let created = execute(
            &mut domain,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.25,
                }),
            ),
        )
        .expect("创建提案");
        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();
        let proposal_head = created["data"]["proposal"]["headCommit"]
            .as_str()
            .expect("headCommit")
            .to_owned();

        // ① 提案分支头是**基线提交的子**，不再是孤立根提交。
        let proposal_head_id = EntityId::from_str(&proposal_head).expect("提案头是 ULID");
        let proposal_commit = domain
            .graph()
            .commit(&proposal_head_id)
            .expect("提案提交在图谱里");
        assert_eq!(
            proposal_commit.parents,
            vec![base_commit],
            "提案提交的父必须恰是它的 baseCommit"
        );

        // ② 创建提案**不动**主分支头，也不动工程字节。
        assert_eq!(domain.active_head(), Some(base_commit), "主分支头不得前移");

        let merged = execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({"proposalId": proposal_id, "commitMessage": "接入宏"}),
            ),
        )
        .expect("合并");
        assert_eq!(merged["data"]["merged"], true);
        assert_eq!(domain.commit_count(), 3, "根提交 + 提案提交 + 合并提交");

        // ③ 合并提交：响应与图谱**逐位一致**，父集合是 `[基线, 提案头]`。
        let merge_commit = EntityId::from_str(
            merged["data"]["commit"]["id"]
                .as_str()
                .expect("合并提交身份"),
        )
        .expect("合并身份是 ULID");
        let expected_parents = vec![base_commit, proposal_head_id];
        assert_eq!(
            domain
                .graph()
                .commit(&merge_commit)
                .expect("合并提交")
                .parents,
            expected_parents,
            "第一父恒为合并前的活跃头, 第二父是提案头"
        );
        assert_eq!(
            merged["data"]["commit"]["parents"],
            serde_json::json!([base_commit.to_canonical_string(), proposal_head]),
            "响应里的父集合必须与图谱逐位相同"
        );
        assert_eq!(merged["data"]["commit"]["isMerge"], true);
        assert_eq!(merged["data"]["commit"]["parentCount"], 2);
        assert_eq!(merged["data"]["commit"]["depth"], 3, "根=1 ⇒ 合并提交=3");
        assert_eq!(domain.graph().validate(), Ok(()), "多父合并后图谱必须自洽");

        // ④ 主干祖先链只走第一父：提案提交**不**在 `main` 的祖先链上。
        let ancestry = domain.graph().ancestry(&merge_commit).expect("祖先链");
        assert_eq!(ancestry, vec![merge_commit, base_commit], "主干只有两跳");
        assert!(!ancestry.contains(&proposal_head_id), "提案提交不得进主干");

        // ⑤ 合并仍然算**一步**撤销。
        let undone =
            execute(&mut domain, &call("yeban_undo", serde_json::json!({}))).expect("撤销合并");
        assert_eq!(undone["data"]["steps"], 1);
    }

    /// 判据：撤销之后继续合并落在**匿名分支**上时，响应必须**如实**报"这不是一次合并"。
    ///
    /// 这一条钉住的是"父集合从图谱读回、而不是把请求当成事实"这个决定。
    /// `undo_session::commit_merge` 在"撤销位置"上只能走 `CommitGraph::fork_anonymous`
    /// （它没有额外父参数）⇒ 写出的提交是**单父**的。若这里改成把请求的父集合
    /// （`[活跃头, 提案头]`）当成事实写进响应，本条判据变红。
    #[test]
    fn merging_after_an_undo_reports_the_single_parent_it_actually_wrote() {
        let mut domain = domain();
        let track = fixture_track(&domain);
        let root_commit = domain.active_head().expect("根提交");

        // 第一条提案：合并 => main 头前移一格。
        let first = execute(
            &mut domain,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.25,
                }),
            ),
        )
        .expect("第一条提案");
        execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({
                    "proposalId": first["data"]["proposal"]["proposalId"],
                    "commitMessage": "第一次",
                }),
            ),
        )
        .expect("第一次合并");

        // 撤销一步 ⇒ 下一步编辑（这里是一次合并）必须落在撤销位置上的匿名分支。
        let undone =
            execute(&mut domain, &call("yeban_undo", serde_json::json!({}))).expect("撤销");
        assert_eq!(undone["data"]["steps"], 1);

        let second = execute(
            &mut domain,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.5,
                }),
            ),
        )
        .expect("第二条提案");
        let merged = execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({
                    "proposalId": second["data"]["proposal"]["proposalId"],
                    "commitMessage": "撤销之后",
                }),
            ),
        )
        .expect("撤销之后合并");

        assert_eq!(merged["data"]["merged"], true);
        // `baseCommitMoved` 量的是**活跃分支头**：撤销不动分支头，因此这里是 `false`。
        // 撤销留下的痕迹体现在别处 —— 提交落在一条匿名分支上（见下）。
        assert_eq!(merged["data"]["baseCommitMoved"], false);
        assert!(
            merged["data"]["commit"]["branch"]
                .as_str()
                .expect("分支名")
                .starts_with("anon-"),
            "撤销位置上的提交必须落在匿名分支上: {merged}"
        );
        assert_eq!(
            merged["data"]["commit"]["parents"],
            serde_json::json!([root_commit.to_canonical_string()]),
            "写出来的就是单父提交 ⇒ 响应不得声称它有两个父"
        );
        assert_eq!(merged["data"]["commit"]["isMerge"], false);
        assert_eq!(merged["data"]["commit"]["parentCount"], 1);
    }

    #[test]
    fn rejecting_a_proposal_keeps_the_record() {
        let mut domain = domain();
        let track = fixture_track(&domain);
        let created = execute(
            &mut domain,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.6,
                }),
            ),
        )
        .expect("创建");
        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();
        let digest_before = domain.project_digest();
        let rejected = execute(
            &mut domain,
            &call(
                "yeban_reject_proposal",
                serde_json::json!({"proposalId": proposal_id, "reason": "织体过密"}),
            ),
        )
        .expect("拒绝");
        assert_eq!(rejected["data"]["rejected"], true);
        assert_eq!(rejected["data"]["archived"], true);
        assert_eq!(rejected["data"]["proposal"]["status"], "rejected");
        assert_eq!(
            rejected["data"]["proposal"]["resolution"], "织体过密",
            "拒绝原因必须留痕"
        );
        assert_eq!(domain.project_digest(), digest_before, "拒绝不得改工程");
        // 记录仍在。
        assert_eq!(domain.proposal_count(), 1);
        // 再拒一次是幂等的。
        let again = execute(
            &mut domain,
            &call(
                "yeban_reject_proposal",
                serde_json::json!({"proposalId": proposal_id, "reason": "织体过密"}),
            ),
        )
        .expect("再拒绝");
        assert_eq!(again["data"]["alreadyRejected"], true);
    }

    /// **界面的提案清单与工具面的提案清单不可能各说一套**（抽屉接线的读面判据）。
    ///
    /// 三处交叉核对，提案都由**真工具调用**造出来（不手搓 `Proposal`）：
    /// 1. **顺序**：`open_proposal_rows()` 的身份序列 == `yeban_list_proposals` 的
    ///    `proposals[].proposalId` 序列。排序口径住在 [`Domain::open_proposals`] 一处；
    ///    谁抄第二遍，这里就变红（漂移方向是"工具说第 1 条是 A、界面把 A 画在第 2 行"，
    ///    而从任何一侧单独看都发现不了）。
    /// 2. **两个数回答两个问题**：被拒绝的那条**不在**行里（`merged` / `rejected`
    ///    不需要再审查），但 [`Domain::proposal_count`] 仍然数着它（历史记录保留）。
    /// 3. **每格的来源**：`kind` / `title` / `status` / `op_count` 逐字等于工具摘要的
    ///    `kind` / `title` / `status` / `opCount`。⛔ 投影里**不许**出现工具摘要里没有的
    ///    读数 —— 第三条断言因此扫 `ProposalRow` 的 `Debug` 文本：抽屉曾经有一格
    ///    "置信度百分比"，而领域里从来没有这个字段（见 `crates/yeban-mcp/src/domain/
    ///    proposal.rs` 的 `ProposalRow` 文档），所以 `%` 与 `confidence` 都不得出现。
    #[test]
    fn the_ui_proposal_rows_and_the_tool_list_share_one_ordering() {
        let mut domain = domain();
        let track = fixture_track(&domain);
        let note = note_id(&domain);
        let clip = clip_id(&domain);

        let first = execute(
            &mut domain,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.6,
                }),
            ),
        )
        .expect("第一条提案");
        let second = execute(
            &mut domain,
            &call(
                "yeban_edit_notes",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "clipId": clip.to_canonical_string(),
                    "ops": [{"kind": "velocity", "noteId": note.to_canonical_string(), "velocity": 42}],
                }),
            ),
        )
        .expect("第二条提案");
        let second_id = second["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();

        // 拒绝第二条 ⇒ 它必须从两个读面同时消失（历史里仍然留着）。
        execute(
            &mut domain,
            &call(
                "yeban_reject_proposal",
                serde_json::json!({"proposalId": second_id, "reason": "织体过密"}),
            ),
        )
        .expect("拒绝");

        let rows = domain.open_proposal_rows();
        assert_eq!(
            rows.len(),
            1,
            "未合并的只剩第一条 ⇒ 投影必须 1 行（实际 {} 行）",
            rows.len()
        );
        assert_eq!(domain.proposal_count(), 2, "被拒绝的记录仍然留在注册表里");

        let listed = execute(
            &mut domain,
            &call("yeban_list_proposals", serde_json::json!({})),
        )
        .expect("清单");
        let tool_ids: Vec<&str> = listed["data"]["proposals"]
            .as_array()
            .expect("proposals 必须是数组")
            .iter()
            .map(|entry| entry["proposalId"].as_str().expect("proposalId"))
            .collect();
        let row_ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(
            row_ids, tool_ids,
            "界面读面与工具读面的顺序必须逐位相同（排序口径只许有一处）"
        );

        let tool_first = listed["data"]["proposals"]
            .as_array()
            .expect("proposals")
            .first()
            .expect("至少一条")
            .clone();
        let row = rows.first().expect("一行");
        assert_eq!(row.kind, tool_first["kind"].as_str().expect("kind"));
        assert_eq!(row.title, tool_first["title"].as_str().expect("title"));
        assert_eq!(row.status, tool_first["status"].as_str().expect("status"));
        assert_eq!(
            row.op_count,
            usize::try_from(tool_first["opCount"].as_u64().expect("opCount"))
                .expect("opCount 必须落进 usize"),
        );
        assert_eq!(
            row.id,
            first["data"]["proposal"]["proposalId"]
                .as_str()
                .expect("proposalId")
        );

        let rendered = format!("{row:?}");
        for forbidden in ["%", "confidence", "置信度"] {
            assert!(
                !rendered.to_lowercase().contains(forbidden),
                "投影行里出现了领域不存在的读数 `{forbidden}`: {rendered}"
            );
        }
    }

    #[test]
    fn edit_notes_produces_a_reversible_proposal() {
        let mut domain = domain();
        let project = domain.active_project().cloned().expect("工程");
        let track = fixture_track(&domain);
        let clip = clip_id(&domain);
        let note = note_id(&domain);
        let created = execute(
            &mut domain,
            &call(
                "yeban_edit_notes",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "clipId": clip.to_canonical_string(),
                    "ops": [{"kind": "velocity", "noteId": note.to_canonical_string(), "velocity": 42}],
                }),
            ),
        )
        .expect("提案");
        assert_eq!(created["status"], "success");
        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("id")
            .to_owned();
        let id = EntityId::from_str(&proposal_id).expect("ULID");
        let proposal = domain.proposal(&id).expect("记录").clone();
        assert_eq!(proposal.kind, "notes");

        // 合并 → 音符力度真的变了 → 逆操作能回到原样。
        execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({"proposalId": proposal_id, "commitMessage": "力度"}),
            ),
        )
        .expect("合并");
        let after = domain.active_project().cloned().expect("工程");
        assert_ne!(after, project, "合并必须真的改了工程");
        let mut undone = after;
        for stamped in proposal.ops.iter().rev() {
            stamped.apply_inverse(&mut undone).expect("逆操作");
        }
        assert_eq!(undone, project, "model 的 invert 必须能回到合并前的字节");
    }

    /// T-FIX-725：`placement.add` 的顶层身份回执。
    ///
    /// 验收判据：(①) `autoMerge:true` 落地后，顶层 `createdPlacementId` 不查工程就能拿到；
    /// (②) 该值逐字等于 `willCreate.placements[0].id`，并可直接用于下一步 `move` 成功；
    /// (③) 未合并提案 / `dryRun` **不**冒充“已创建”，只给 `willCreate` 的计划身份。
    ///
    /// 红对照：删掉 `apply_propose` 里 `createdPlacementId` 的插入 ⇒ ① 立刻红。
    #[test]
    fn edit_notes_auto_merged_placement_reports_created_id_and_supports_move() {
        let mut domain = domain();
        let track = fixture_track(&domain);
        let clip = clip_id(&domain);
        let placement_id = EntityId::new();
        let start_tick = 960;
        let argued = |placement_id: EntityId, start_tick: u64, auto_merge: bool| {
            serde_json::json!({
                "trackId": track.to_canonical_string(),
                "clipId": clip.to_canonical_string(),
                "ops": [],
                "autoMerge": auto_merge,
                "placement": {
                    "placementId": placement_id.to_canonical_string(),
                    "startTick": start_tick,
                    "durationTicks": 480,
                },
            })
        };

        // ③ dryRun：预览只报计划身份，不报“已创建”。
        let previewed = preview(
            &domain,
            &call("yeban_edit_notes", {
                let mut value = argued(placement_id, start_tick, true);
                value["dryRun"] = Value::from(true);
                value
            }),
        )
        .expect("dryRun 预览");
        assert_eq!(previewed["plan"], "propose");
        assert_eq!(previewed["pendingMerge"], true);
        assert_eq!(
            previewed["willCreate"]["placements"][0]["id"],
            placement_id.to_canonical_string()
        );
        assert!(
            previewed.get("createdPlacementId").is_none(),
            "dryRun 不能把计划身份说成已创建: {previewed}"
        );

        // ③ 未合并提案：同样只有计划身份。
        let pending = execute(
            &mut domain,
            &call("yeban_edit_notes", argued(placement_id, start_tick, false)),
        )
        .expect("未合并提案");
        assert_eq!(pending["status"], "success");
        assert!(
            pending["data"].get("createdPlacementId").is_none(),
            "未合并提案没有已创建摆放: {pending}"
        );
        assert_eq!(
            pending["data"]["willCreate"]["placements"][0]["id"],
            placement_id.to_canonical_string()
        );
        // 清掉这条 Open 提案，避免下一步 autoMerge 的工程基线混淆（工程本来没动）。
        let proposal_id = pending["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId")
            .to_owned();
        execute(
            &mut domain,
            &call(
                "yeban_reject_proposal",
                serde_json::json!({"proposalId": proposal_id, "reason": "T-FIX-725 fixture"}),
            ),
        )
        .expect("拒绝夹具提案");

        // ① + ② autoMerge:true 真落地，顶层身份与 willCreate 同值。
        let merged = execute(
            &mut domain,
            &call("yeban_edit_notes", argued(placement_id, start_tick, true)),
        )
        .expect("autoMerge 摆放");
        assert_eq!(merged["status"], "success");
        let data = &merged["data"];
        assert_eq!(data["autoMerged"], true);
        assert_eq!(data["pendingMerge"], false);
        let created = data["createdPlacementId"]
            .as_str()
            .expect("autoMerge 已落地必须带顶层 createdPlacementId");
        assert_eq!(created, placement_id.to_canonical_string());
        assert_eq!(
            data["createdPlacementId"], data["willCreate"]["placements"][0]["id"],
            "顶层身份必须与 willCreate.placements[0].id 逐字相等"
        );

        // ② 用顶层 id 继续 move（不查 project 拿 id）。
        let moved_to = start_tick + 480;
        let moved = execute(
            &mut domain,
            &call(
                "yeban_edit_notes",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "clipId": clip.to_canonical_string(),
                    "ops": [],
                    "autoMerge": true,
                    "placement": {
                        "kind": "move",
                        "placementId": created,
                        "startTick": moved_to,
                    },
                }),
            ),
        )
        .expect("用顶层身份 move");
        assert_eq!(moved["status"], "success");
        assert!(
            moved["data"].get("createdPlacementId").is_none(),
            "move 不是新建，不能再报 createdPlacementId: {moved}"
        );
        let after = domain.active_project().expect("工程");
        assert_eq!(
            after
                .track(&track)
                .expect("轨")
                .clips
                .get(&placement_id)
                .expect("摆放")
                .start_tick,
            moved_to
        );
    }

    /// 提案，两次合并之后工程里那个节点真的没了，而每条提案自带的 `ops` 都能用模型
    /// 自己的 `apply_inverse` 逐步退回去。
    ///
    /// 这一条对着"已实现但工具面不可达"的缺口：`yeban_propose_section` 的建批是
    /// `Op::AddRoutingNode` 在 MCP 侧**唯一**的构造点 ⇒ 本票之前没有任何工具能取走
    /// 一个路由节点（工具说明却已经写了那一步存在）。
    ///
    /// 注入（实测红）：把 `notes::NoteOp::is_routing_level` 里的 `RemoveRoutingNode`
    /// 去掉 ⇒ 第二次提案的标题变成"音轨级编辑: 1 步"（那条 `title` 断言红）。
    #[test]
    fn edit_notes_takes_a_routing_node_away_through_the_tool_path() {
        let mut domain = domain();
        let project_before = domain.active_project().cloned().expect("工程");
        let track = fixture_track(&domain);
        let clip = clip_id(&domain);
        let (node, edges) = {
            let referencing = |node: EntityId| -> Vec<EntityId> {
                project_before
                    .routing_graph
                    .edges
                    .values()
                    .filter(|edge| edge.source_node == node || edge.destination_node == node)
                    .map(|edge| edge.id)
                    .collect()
            };
            project_before
                .routing_graph
                .nodes
                .iter()
                .copied()
                .filter(|node| *node != project_before.master_bus_track_id)
                .map(|node| (node, referencing(node)))
                .min_by_key(|(_, edges)| edges.len())
                .expect("样本里必须有非主总线节点")
        };
        assert_eq!(edges.len(), 1, "夹具前提: 只有一条引用边");
        assert!(project_before.routing_graph.nodes.contains(&node));

        let arguments = |ops: Value| {
            serde_json::json!({
                "trackId": track.to_canonical_string(),
                "clipId": clip.to_canonical_string(),
                "ops": ops,
            })
        };
        let proposal_id_of = |response: &Value| -> EntityId {
            EntityId::from_str(
                response["data"]["proposal"]["proposalId"]
                    .as_str()
                    .expect("提案身份"),
            )
            .expect("ULID")
        };
        let merge = |domain: &mut Domain, id: EntityId, message: &str| {
            execute(
                domain,
                &call(
                    "yeban_merge_proposal",
                    serde_json::json!({
                        "proposalId": id.to_canonical_string(),
                        "commitMessage": message,
                    }),
                ),
            )
            .expect("合并");
        };

        // 第一步: 断开引用它的那一条边。
        let first = execute(
            &mut domain,
            &call(
                "yeban_edit_notes",
                arguments(serde_json::json!([
                    {"kind": "disconnectRouting", "edgeId": edges[0].to_canonical_string()}
                ])),
            ),
        )
        .expect("提案");
        assert_eq!(first["status"], "success");
        let first_id = proposal_id_of(&first);
        let first_proposal = domain.proposal(&first_id).expect("记录").clone();
        assert_eq!(first_proposal.kind, "notes");
        assert_eq!(first_proposal.title, "路由级编辑: 1 步");
        merge(&mut domain, first_id, "断开引用边");
        let after_first = domain.active_project().cloned().expect("工程");
        assert!(
            after_first.routing_graph.edge(&edges[0]).is_none(),
            "边必须真的断开了"
        );
        assert!(
            after_first.routing_graph.nodes.contains(&node),
            "断开边一个字都不动 `nodes`"
        );

        // 第二步: 在**单独一次**调用里取走那个节点（工具说明的纪律：两步各自可审查）。
        let second = execute(
            &mut domain,
            &call(
                "yeban_edit_notes",
                arguments(serde_json::json!([
                    {"kind": "removeRoutingNode", "nodeId": node.to_canonical_string()}
                ])),
            ),
        )
        .expect("提案");
        assert_eq!(second["status"], "success");
        let second_id = proposal_id_of(&second);
        let second_proposal = domain.proposal(&second_id).expect("记录").clone();
        assert_eq!(second_proposal.kind, "notes");
        assert_eq!(second_proposal.title, "路由级编辑: 1 步");
        merge(&mut domain, second_id, "取走路由节点");
        let after_second = domain.active_project().cloned().expect("工程");
        assert!(
            !after_second.routing_graph.nodes.contains(&node),
            "节点必须真的从 `nodes` 里消失"
        );
        assert!(after_second.validate().is_ok(), "取走之后工程必须仍然合法");

        // 撤销: 两条提案的 `ops` 逆序回退 ⇒ 逐字节回到合并前。
        let mut undone = after_second;
        for proposal in [&second_proposal, &first_proposal] {
            for stamped in proposal.ops.iter().rev() {
                stamped.apply_inverse(&mut undone).expect("逆操作");
            }
        }
        assert_eq!(undone, project_before, "模型自己的 invert 必须能退回原状");
    }

    /// `removeSection` 走**真**工具路径：一次提案、一次合并之后工程里那个曲式段落真的
    /// 没了，而那条提案自带的 `ops` 能用模型自己的 `apply_inverse` 退回原状。
    ///
    /// 这一条对着"已实现但工具面不可达"的缺口：`yeban_propose_section` 的建批是
    /// `Op::SetSection` 在 MCP 侧**唯一**的构造点 ⇒ 本票之前没有任何工具能取走一个
    /// 已经存在的段落（读侧 `yeban_query_project` 的 `entities[]` 却一直在报它的身份）。
    ///
    /// 注入（实测红）：把 `notes::NoteOp::is_section_level` 里的 `RemoveSection` 去掉
    /// ⇒ 提案标题变成"音轨级编辑: 1 步"（那条 `title` 断言红）。
    #[test]
    fn edit_notes_takes_a_section_away_through_the_tool_path() {
        let mut domain = domain();
        let project_before = domain.active_project().cloned().expect("工程");
        let track = fixture_track(&domain);
        let clip = clip_id(&domain);
        let section = *project_before
            .sections
            .keys()
            .next()
            .expect("样本里必须有曲式段落");

        let created = execute(
            &mut domain,
            &call(
                "yeban_edit_notes",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "clipId": clip.to_canonical_string(),
                    "ops": [
                        {"kind": "removeSection", "sectionId": section.to_canonical_string()}
                    ],
                }),
            ),
        )
        .expect("提案");
        assert_eq!(created["status"], "success");
        let proposal_id = EntityId::from_str(
            created["data"]["proposal"]["proposalId"]
                .as_str()
                .expect("提案身份"),
        )
        .expect("ULID");
        let proposal = domain.proposal(&proposal_id).expect("记录").clone();
        assert_eq!(proposal.kind, "notes");
        assert_eq!(
            proposal.title, "段落级编辑: 1 步",
            "描述必须如实说这是段落级编辑 (不冒充音轨级): {created}"
        );

        execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({
                    "proposalId": proposal_id.to_canonical_string(),
                    "commitMessage": "取走曲式段落",
                }),
            ),
        )
        .expect("合并");
        let after = domain.active_project().cloned().expect("工程");
        assert!(
            !after.sections.contains_key(&section),
            "合并之后段落必须真的从工程里消失"
        );
        assert!(after.validate().is_ok(), "取走之后工程必须仍然合法");
        assert_ne!(after, project_before, "合并必须真的改了工程");

        let mut undone = after;
        for stamped in proposal.ops.iter().rev() {
            stamped.apply_inverse(&mut undone).expect("逆操作");
        }
        assert_eq!(undone, project_before, "模型自己的 invert 必须能退回原状");
    }

    /// `removeScene` 走**真**工具路径：一次提案、一次合并之后工程里那个场景真的
    /// 没了，而那条提案自带的 `ops` 能用模型自己的 `apply_inverse` 退回原状。
    ///
    /// 这一条对着"读侧报得出场景、工具面一个字都写不了"的缺口：`yeban_query_project`
    /// 的 `entities[]` 一直在报 `kind == "scene"` 的身份，而本票之前
    /// `Op::SetScene` 与 `Op::RemoveScene` 在 MCP 侧的构造点实测都是 0
    /// ⇒ 一个场景都动不了。
    ///
    /// 注入（实测红）：把 `notes::NoteOp::is_scene_level` 里的 `RemoveScene` 去掉
    /// ⇒ 提案标题变成"音轨级编辑: 1 步"（那条 `title` 断言红）。
    #[test]
    fn edit_notes_takes_a_scene_away_through_the_tool_path() {
        let mut domain = domain();
        let project_before = domain.active_project().cloned().expect("工程");
        let track = fixture_track(&domain);
        let clip = clip_id(&domain);
        let scene = *project_before
            .scenes
            .keys()
            .next()
            .expect("样本里必须有场景");

        let created = execute(
            &mut domain,
            &call(
                "yeban_edit_notes",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "clipId": clip.to_canonical_string(),
                    "ops": [
                        {"kind": "removeScene", "sceneId": scene.to_canonical_string()}
                    ],
                }),
            ),
        )
        .expect("提案");
        assert_eq!(created["status"], "success");
        let proposal_id = EntityId::from_str(
            created["data"]["proposal"]["proposalId"]
                .as_str()
                .expect("提案身份"),
        )
        .expect("ULID");
        let proposal = domain.proposal(&proposal_id).expect("记录").clone();
        assert_eq!(proposal.kind, "notes");
        assert_eq!(
            proposal.title, "场景级编辑: 1 步",
            "描述必须如实说这是场景级编辑 (不冒充音轨级或段落级): {created}"
        );

        execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({
                    "proposalId": proposal_id.to_canonical_string(),
                    "commitMessage": "取走场景",
                }),
            ),
        )
        .expect("合并");
        let after = domain.active_project().cloned().expect("工程");
        assert!(
            !after.scenes.contains_key(&scene),
            "合并之后场景必须真的从工程里消失"
        );
        assert!(after.validate().is_ok(), "取走之后工程必须仍然合法");
        assert_ne!(after, project_before, "合并必须真的改了工程");

        let mut undone = after;
        for stamped in proposal.ops.iter().rev() {
            stamped.apply_inverse(&mut undone).expect("逆操作");
        }
        assert_eq!(undone, project_before, "模型自己的 invert 必须能退回原状");
    }

    /// `setScene` 走**真**工具路径：一次提案把一个新场景建出来，合并之后它真的在
    /// `project.scenes` 里，而那条提案自带的 `ops` 能用模型自己的 `apply_inverse`
    /// 把工程退回原状（新建的逆操作是 `RemoveScene` —— D12）。
    ///
    /// 这一条对着"读侧报得出场景、写侧只能删不能建"的缺口：上一个形态关掉了取走那一半，
    /// 而本票之前 `Op::SetScene` 在 MCP 侧的构造点实测是 0
    /// ⇒ 一个场景都建不出来。
    ///
    /// 注入（实测红）：把 `notes::NoteOp::is_scene_level` 里的 `SetScene` 去掉
    /// ⇒ 提案标题变成"音轨级编辑: 1 步"（那条 `title` 断言红）。
    #[test]
    fn edit_notes_writes_a_scene_through_the_tool_path() {
        let mut domain = domain();
        let project_before = domain.active_project().cloned().expect("工程");
        let track = fixture_track(&domain);
        let clip = clip_id(&domain);
        let fresh = EntityId::from_str("01J8ZQ00000000000000000779").expect("ULID");
        assert!(
            !project_before.scenes.contains_key(&fresh),
            "夹具前提: 这个身份还没有场景"
        );

        let created = execute(
            &mut domain,
            &call(
                "yeban_edit_notes",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "clipId": clip.to_canonical_string(),
                    "ops": [
                        {"kind": "setScene", "scene": {
                            "create": true,
                            "sceneId": fresh.to_canonical_string(),
                            "name": "Bridge",
                            "tempo": 96.0,
                        }}
                    ],
                }),
            ),
        )
        .expect("提案");
        assert_eq!(created["status"], "success");
        let proposal_id = EntityId::from_str(
            created["data"]["proposal"]["proposalId"]
                .as_str()
                .expect("提案身份"),
        )
        .expect("ULID");
        let proposal = domain.proposal(&proposal_id).expect("记录").clone();
        assert_eq!(proposal.kind, "notes");
        assert_eq!(
            proposal.title, "场景级编辑: 1 步",
            "描述必须如实说这是场景级编辑 (不冒充音轨级或段落级): {created}"
        );

        execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({
                    "proposalId": proposal_id.to_canonical_string(),
                    "commitMessage": "新建场景",
                }),
            ),
        )
        .expect("合并");
        let after = domain.active_project().cloned().expect("工程");
        let scene = after
            .scenes
            .get(&fresh)
            .expect("合并之后场景必须真的在工程里");
        assert_eq!(scene.name, "Bridge");
        assert_eq!(scene.tempo, Some(96.0));
        assert!(after.validate().is_ok(), "新建之后工程必须仍然合法");
        assert_ne!(after, project_before, "合并必须真的改了工程");

        // 同一个场景在一次调用里写两次 ⇒ 在**建提案之前**就响亮拒绝
        // （不让一个自相矛盾的批去撞模型的 `OpStateMismatch`）。
        let duplicate = execute(
            &mut domain,
            &call(
                "yeban_edit_notes",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "clipId": clip.to_canonical_string(),
                    "ops": [
                        {"kind": "setScene", "scene": {
                            "sceneId": fresh.to_canonical_string(), "name": "a"}},
                        {"kind": "setScene", "scene": {
                            "sceneId": fresh.to_canonical_string(), "tempo": 100.0}}
                    ],
                }),
            ),
        )
        .expect("带内");
        assert_eq!(
            duplicate["error"]["code"], "INVALID_PARAMETER_RANGE",
            "{duplicate}"
        );
        assert_eq!(
            duplicate["error"]["data"]["reason"], "duplicateSceneTarget",
            "{duplicate}"
        );

        let mut undone = after;
        for stamped in proposal.ops.iter().rev() {
            stamped.apply_inverse(&mut undone).expect("逆操作");
        }
        assert_eq!(undone, project_before, "模型自己的 invert 必须能退回原状");
    }

    #[test]
    fn query_and_close_behave_on_the_session() {
        let mut domain = domain();
        let queried = execute(
            &mut domain,
            &call(
                "yeban_query_project",
                serde_json::json!({"limit": 2, "fields": ["bpm", "tracks.name"]}),
            ),
        )
        .expect("查询");
        assert_eq!(queried["data"]["page"]["returned"], 2);
        assert!(queried["data"]["project"].get("title").is_none());

        let fault = execute(
            &mut domain,
            &call(
                "yeban_query_project",
                serde_json::json!({"fields": ["nope"]}),
            ),
        )
        .expect("带内");
        assert_eq!(fault["error"]["code"], "INVALID_FIELD_SELECTOR");

        let closed = execute(
            &mut domain,
            &call(
                "yeban_close_project",
                serde_json::json!({"saveFirst": false}),
            ),
        )
        .expect("关闭");
        assert_eq!(closed["data"]["closed"], true);
        assert_eq!(closed["data"]["saved"], false);

        // 关闭之后所有需要工程的工具都是 NO_ACTIVE_PROJECT。
        let after = execute(
            &mut domain,
            &call("yeban_query_project", serde_json::json!({})),
        )
        .expect("带内");
        assert_eq!(after["error"]["code"], "NO_ACTIVE_PROJECT");
        let close_again = execute(
            &mut domain,
            &call("yeban_close_project", serde_json::json!({})),
        )
        .expect("带内");
        assert_eq!(close_again["error"]["code"], "NO_ACTIVE_PROJECT");
    }

    // ---- T-FIX-2003010：saveFirst:false 丢弃未保存编辑必须响亮 ----

    /// 用 set_macro 改活跃工程内存态，制造未保存改动。
    fn make_dirty(domain: &mut Domain) {
        assert!(!domain.is_dirty(), "刚打开的工程必须是干净的");
        let track = fixture_track(domain);
        execute(
            domain,
            &call(
                "yeban_set_macro",
                serde_json::json!({
                    "trackId": track.to_canonical_string(),
                    "macroIndex": 0,
                    "value": 0.75,
                }),
            ),
        )
        .expect("set_macro 成功");
        assert!(domain.is_dirty(), "set_macro 后必须有未保存改动");
    }

    #[test]
    fn t3010_dry_run_reports_dirty_state_and_edits_that_would_be_discarded() {
        let mut domain = domain();
        make_dirty(&mut domain);
        let preview = preview(
            &domain,
            &call(
                "yeban_close_project",
                serde_json::json!({"saveFirst": false}),
            ),
        )
        .expect("dryRun 预览");
        assert_eq!(
            preview["isDirty"], true,
            "dryRun 必须报告工程脏状态: {preview}"
        );
        assert_eq!(
            preview["willDiscardUnsavedEdits"], true,
            "dryRun 必须报告将丢失的未保存编辑: {preview}"
        );
        assert!(
            preview["warning"]
                .as_str()
                .is_some_and(|w| w.contains("丢弃未保存编辑")),
            "dryRun 必须带响亮警告: {preview}"
        );
    }

    #[test]
    fn t3010_close_dirty_without_saving_warns_loudly() {
        let mut domain = domain();
        make_dirty(&mut domain);
        let closed = execute(
            &mut domain,
            &call(
                "yeban_close_project",
                serde_json::json!({"saveFirst": false}),
            ),
        )
        .expect("关闭");
        assert_eq!(closed["data"]["closed"], true);
        assert_eq!(closed["data"]["saved"], false);
        assert_eq!(
            closed["data"]["discardedUnsavedEdits"], true,
            "关闭脏工程且 saveFirst:false 必须标记丢弃: {closed}"
        );
        assert!(
            closed["data"]["warning"]
                .as_str()
                .is_some_and(|w| w.contains("丢弃了未保存编辑")),
            "关闭脏工程必须返回响亮警告: {closed}"
        );
    }

    #[test]
    fn t3010_close_clean_project_has_no_discard_warning() {
        let mut domain = domain();
        assert!(!domain.is_dirty());
        let closed = execute(
            &mut domain,
            &call(
                "yeban_close_project",
                serde_json::json!({"saveFirst": false}),
            ),
        )
        .expect("关闭");
        assert_eq!(closed["data"]["saved"], false);
        assert!(
            closed["data"].get("discardedUnsavedEdits").is_none(),
            "干净工程不应报丢弃: {closed}"
        );
        assert!(
            closed["data"].get("warning").is_none(),
            "干净工程不应警告: {closed}"
        );
    }

    #[test]
    fn dry_run_preview_ops_equal_the_ops_actually_committed() {
        let mut domain = domain();
        let track = fixture_track(&domain);
        // `includeOps: true`：这条判据比的是**完整 op 载荷**，所以两侧都显式索取它
        // （缺省形状只回结构化字段, 见 `crate::tools::INCLUDE_OPS_PARAM`）。
        let arguments = serde_json::json!({
            "trackId": track.to_canonical_string(),
            "macroIndex": 0,
            "value": 0.3,
            "includeOps": true,
        });
        let call = call("yeban_set_macro", arguments);
        let preview = preview(&domain, &call).expect("预览");
        let planned_ops = preview["ops"].clone();

        let created = execute(&mut domain, &call).expect("执行");
        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("id");
        let record = domain
            .proposal(&EntityId::from_str(proposal_id).expect("ULID"))
            .expect("记录");
        let committed: Vec<Value> = record
            .ops
            .iter()
            .map(|stamped| serde_json::to_value(&stamped.op).expect("序列化"))
            .collect();
        assert_eq!(
            planned_ops,
            Value::Array(committed),
            "预览里的 op 必须与真实提交的 op 逐字节相同 (确定性身份)"
        );
    }

    /// T-FIX-830：`create: true` 省略 `clipId` 时，dryRun 预览的 op 也必须与
    /// 真提交的 op 逐字节相同 —— `preview()` 与 `execute()` 是两次独立的
    /// `plan()` 调用，服务端派生的身份若是随机的，两次派生就会不同。
    /// 这条判据与上一条同构，只是走 `create` 那条分支且不给 `clipId`。
    #[test]
    fn create_without_clip_id_dry_run_preview_ops_equal_the_ops_actually_committed() {
        let mut domain = domain();
        let track = domain
            .active_project()
            .expect("工程")
            .tracks
            .values()
            .find(|track| track.kind == yeban_model::TrackKind::Midi)
            .expect("样本里必须有 MIDI 音轨")
            .id;
        let arguments = serde_json::json!({
            "trackId": track.to_canonical_string(),
            "clipName": "Minted",
            "create": true,
            "includeOps": true,
            "ops": [
                {"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}},
                {"kind": "add", "note": {"startTick": 480, "pitch": 67, "durationTicks": 480}},
            ],
        });
        let call = call("yeban_edit_notes", arguments);
        let preview = preview(&domain, &call).expect("预览");
        let planned_ops = preview["ops"].clone();
        // 预览里那条 AddClip 用的就是服务端派生的身份，且回执点名了它。
        assert_eq!(
            preview["willCreate"]["clipPoolEntries"][0]["name"], "Minted",
            "预览回执必须点名新建片段: {preview}"
        );
        let minted = preview["willCreate"]["clipPoolEntries"][0]["id"]
            .as_str()
            .expect("回执必须含新片段 ID")
            .to_owned();
        assert_eq!(minted.len(), 26, "派生身份必须是 26 字符 ULID: {minted}");

        let created = execute(&mut domain, &call).expect("执行");
        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("id");
        let record = domain
            .proposal(&EntityId::from_str(proposal_id).expect("ULID"))
            .expect("记录");
        let committed: Vec<Value> = record
            .ops
            .iter()
            .map(|stamped| serde_json::to_value(&stamped.op).expect("序列化"))
            .collect();
        assert_eq!(
            planned_ops,
            Value::Array(committed),
            "省略 clipId 的 create：预览里的 op 必须与真实提交的 op 逐字节相同 (确定性派生)"
        );
        assert_eq!(
            created["data"]["willCreate"]["clipPoolEntries"][0]["id"], minted,
            "真调用的回执必须含同一派生身份: {created}"
        );
    }

    /// **施加修订号的推进口径**（`ROAD-M4-008` 选项 (a) 的触发口径）。
    ///
    /// 这条判据要证的句子：**只有真的可能改工程的计划才推进修订号**。
    /// 两侧都用**真工具调用**（不是手搓 `Plan`）：只读一侧是 `yeban_query_project`
    /// 与 `yeban_export_midi`；写一侧是 `yeban_edit_automation`（在一个从没有泳道的
    /// `TrackPan` 目标上写一个点）。
    ///
    /// 两处交叉核对都做，因为两种错法都会让界面出错，而且方向相反：
    /// - "修订号动了但工程没动" ⇒ 界面被**白刷**（因此只读一侧断言字节逐字不变）；
    /// - "工程动了而修订号没动" ⇒ 界面**不跟**（因此写一侧断言字节真的变了）。
    #[test]
    fn only_plans_that_can_change_the_project_advance_the_apply_revision() {
        let project_json = |domain: &Domain| -> String {
            crate::domain::store::serialize_project(domain.active_project().expect("活跃工程"))
                .expect("序列化")
        };
        let mut domain = domain();
        let revision = domain.apply_revision();
        let bytes_before = project_json(&domain);

        // ---- 只读一侧：修订号与工程字节都必须一位不动 ----
        for (name, arguments) in [
            ("yeban_query_project", serde_json::json!({"limit": 3})),
            ("yeban_export_midi", serde_json::json!({})),
        ] {
            let tool_call = call(name, arguments);
            let planned = plan(&domain, &tool_call).expect("只读工具必须规划成功");
            assert!(
                !planned.mutates_project(),
                "`{name}` 不得被算作「可能改工程」"
            );
            execute(&mut domain, &tool_call).expect("只读工具必须执行成功");
            assert_eq!(
                domain.apply_revision(),
                revision,
                "`{name}` 之后修订号不得动"
            );
            assert_eq!(
                project_json(&domain),
                bytes_before,
                "`{name}` 之后工程字节必须逐字不变"
            );
        }

        // ---- 写一侧：恰好推进一次，且工程字节真的变了 ----
        let track = fixture_track(&domain);
        let write = call(
            "yeban_edit_automation",
            serde_json::json!({
                "trackId": track.to_canonical_string(),
                "lane": "TrackPan",
                "point": {"tick": 0, "value": 0.25, "curve": "Linear"},
            }),
        );
        assert!(
            plan(&domain, &write)
                .expect("写类工具必须规划成功")
                .mutates_project(),
            "在从没有泳道的目标上写一个点必须被算作「可能改工程」"
        );
        execute(&mut domain, &write).expect("施加");
        assert_eq!(
            domain.apply_revision(),
            revision + 1,
            "改工程的施加必须恰好推进一个修订号"
        );
        assert_ne!(
            project_json(&domain),
            bytes_before,
            "修订号动了 ⇒ 工程字节必须真的变了"
        );
    }
    /// 引擎读数尾部窗口的已发布容量是 **64**，并且 `set_engine_readings` 真的按它裁剪。
    ///
    /// 第二轮注入实测：`ES-tail`（`READINGS_TAIL_CAPACITY` 64 → 63）**全绿** ——
    /// 常量此前只出现在文档与实现里，没有任何判据喂过**超过窗口**的注入序列。
    /// 窗口是可观测的契约：注入 65 条之后尾部必须恰好剩 64 条，且最旧的那条已出窗
    /// （游标比它更旧时客户端会看到 `agedOut`）。
    #[test]
    fn the_readings_tail_window_is_the_published_64() {
        use engine_state::EngineReadings;
        assert_eq!(engine_state::READINGS_TAIL_CAPACITY, 64);
        let mut domain = Domain::new();
        for index in 0..65_u32 {
            // 每次读数都不同 ⇒ 每次注入都推进修订号。
            domain.set_engine_readings(Some(EngineReadings {
                sample_rate: 48_000 + index,
                ..EngineReadings::default()
            }));
        }
        let tail = domain.readings_tail();
        assert_eq!(tail.len(), 64, "窗口必须恰好保留 64 条");
        assert_eq!(domain.readings_revision(), 65, "修订号按注入次数递增");
        // 最旧的一条是第 2 次注入（修订 2）；第 1 次（修订 1）已出窗。
        assert_eq!(tail[0].0, 2, "最旧的一条必须是第 2 条");
        assert_eq!(tail[63].0, 65, "最新的一条必须是第 65 条");
        assert_eq!(tail[0].1.sample_rate, 48_001);
    }
    /// `create: true` 与 `readOnly: true` 同给 ⇒ **响亮拒绝**
    /// （`INVALID_PARAMETER_RANGE`，`reason = "createIsNotReadOnly"`）。
    ///
    /// 为什么必须有这一条：静默忽略只读位会让调用方以为"没写盘"，而新建工程**必须**写盘
    /// —— 这是一条自相矛盾的要求，不是可以取默认值的余地。判据同时钉住"拒绝发生在
    /// 目标路径存在性检查**之前/之后**不影响本结论"（本夹具的路径不存在）。
    ///
    /// 注入（实测红）：删掉 `plan_create` 开头那条 `if read_only` 守卫 ⇒
    /// `create + readOnly` 会一路走到真正建工程的路径，本判据红。
    #[test]
    fn create_with_read_only_is_refused_as_a_contradiction() {
        let domain = domain();
        let fault = plan(
            &domain,
            &call(
                "yeban_open_project",
                serde_json::json!({
                    "path": unique_path().display().to_string(),
                    "create": true,
                    "readOnly": true,
                }),
            ),
        )
        .expect_err("create + readOnly 自相矛盾");
        assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
        let Fault::Domain { data, .. } = &fault else {
            panic!("应当是领域失败, 实际 {fault:?}");
        };
        let data = data.as_ref().expect("本形态的失败必须带 data");
        assert_eq!(data["reason"], "createIsNotReadOnly");
    }

    // -----------------------------------------------------------------------
    // T-FIX-25 / #24.5 ARA 会话上限与解绑工具回归判据
    // -----------------------------------------------------------------------

    /// 判据：会话上限纯函数边界 —— 未满放行、达到上限拒绝。
    #[test]
    fn ara_session_limit_boundary() {
        assert!(ara_session_limit_allows(0));
        assert!(ara_session_limit_allows(MAX_ARA_SESSIONS - 1));
        assert!(!ara_session_limit_allows(MAX_ARA_SESSIONS));
        assert!(!ara_session_limit_allows(MAX_ARA_SESSIONS + 1));
    }

    /// 判据：`yeban_ara_unbind` 已接线（plan 识别该工具名），且对不存在的会话
    /// 响亮报 `araSessionNotFound`（不依赖真插件，空 registry 即可判）。
    #[test]
    fn ara_unbind_rejects_unknown_session_and_is_registered() {
        let d = domain();
        let fault = plan(
            &d,
            &call(
                "yeban_ara_unbind",
                serde_json::json!({"sessionId": "ara-does-not-exist"}),
            ),
        )
        .expect_err("不存在的会话必须被拒");
        assert_eq!(fault.domain_code(), Some(ErrorCode::InvalidParameterRange));
        let Fault::Domain { data, .. } = &fault else {
            panic!("应当是领域失败, 实际 {fault:?}");
        };
        let data = data.as_ref().expect("失败必须带 data");
        assert_eq!(data["reason"], "araSessionNotFound");
        assert!(data["loadedSessionIds"].as_array().is_some());
    }

    /// 判据：`yeban_ara_unbind` 在注册表里的 `sessionId` 参数被标为必填。
    /// （缺参在 `ToolCall::from_params` 层就拒，plan 拿到的调用必带该字段；
    /// 这里钉住工具契约侧的必填标记，与 plan 侧的会话存在校验分工。）
    #[test]
    fn ara_unbind_declares_session_id_required() {
        let spec = crate::tools::tool("yeban_ara_unbind").expect("unbind 必须已注册");
        let session_param = spec
            .params
            .iter()
            .find(|param| param.name == "sessionId")
            .expect("必须声明 sessionId 参数");
        assert!(session_param.required, "sessionId 必须是必填实参");
    }

    /// T-FIX-707：`connectRouting` 重复边走**真**工具路径。
    ///
    /// 判据：已有边的端点 + `edgeKind` 不变、`edgeId` 换新身份时，必须报
    /// `CONFLICT` + `routingEdgeDuplicate`，并点名已有边身份；提案/合并两条路径
    /// 都在编译层被拒，工程与提案注册表都不动。
    ///
    /// 红对照：删掉 `compile` 的重复边提前拒绝块 ⇒ 本判据在"响应为 success"处变红。
    #[test]
    fn edit_notes_rejects_duplicate_endpoint_routing_edge_at_tool_layer() {
        for auto_merge in [false, true] {
            let mut domain = domain();
            let project = domain.active_project().cloned().expect("工程");
            let track = fixture_track(&domain);
            let clip = clip_id(&domain);
            let edge = *project.routing_graph.edges.values().next().expect("样本边");
            let new_id = EntityId::new();
            let response = execute(
                &mut domain,
                &call(
                    "yeban_edit_notes",
                    serde_json::json!({
                        "trackId": track.to_canonical_string(),
                        "clipId": clip.to_canonical_string(),
                        "ops": [{
                            "kind": "connectRouting",
                            "edgeId": new_id.to_canonical_string(),
                            "sourceNode": edge.source_node.to_canonical_string(),
                            "destinationNode": edge.destination_node.to_canonical_string(),
                            "edgeKind": serde_json::to_value(edge.kind).expect("kind"),
                            "gainDb": edge.gain_db,
                        }],
                        "autoMerge": auto_merge,
                    }),
                ),
            )
            .expect("领域失败也必须回契约信封");
            assert_eq!(
                response["status"], "error",
                "重复边不得静默成功 (autoMerge={auto_merge}): {response}"
            );
            assert_eq!(
                response["error"]["code"], "CONFLICT",
                "重复边必须是 CONFLICT (autoMerge={auto_merge}): {response}"
            );
            let data = &response["error"]["data"];
            assert_eq!(
                data["reason"], "routingEdgeDuplicate",
                "reason 必须可识别 (autoMerge={auto_merge}): {response}"
            );
            assert_eq!(
                data["existingEdgeId"],
                edge.id.to_canonical_string(),
                "必须点名已有边身份 (autoMerge={auto_merge}): {response}"
            );
            assert_eq!(domain.proposal_count(), 0, "拒绝必须发生在建提案之前");
            assert_eq!(
                domain.active_project(),
                Some(&project),
                "拒绝必须保持工程不变 (autoMerge={auto_merge})"
            );
        }
    }

    /// ⭐ T-FIX-986：三路导出共用的落盘回执在目录刷盘失败时必须带
    /// `durabilityWarning`（文件已替换、目录项未确认持久化），正常路径恒 null。
    /// 红对照：把 `apply_export_artifact` 改回 `write_project_atomic` ⇒ 警告消失，
    /// 本条红在 `.as_str().expect(...)`。
    #[cfg(unix)]
    #[test]
    fn export_artifact_receipt_carries_durability_warning() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!(
            "yeban-tfix986-{}-{}",
            std::process::id(),
            yeban_model::EntityId::new()
        ));
        fs::create_dir_all(&dir).expect("scratch dir");
        let path = dir.join("demo.yeban");
        fs::write(&path, b"OLD\n").expect("原文件");
        let data = serde_json::json!({"saved": true, "path": path.display().to_string()});

        store::DIR_SYNC_INJECTION.with(|flag| flag.set(true));
        let response =
            apply_export_artifact(&path, b"NEW\n", data.clone()).expect("目录刷盘失败不是导出失败");
        store::DIR_SYNC_INJECTION.with(|flag| flag.set(false));
        let ToolResponse::Success { data: got } = response else {
            panic!("导出必须成功");
        };
        let warning = got["durabilityWarning"]
            .as_str()
            .expect("导出回执必须带持久化警告");
        assert!(
            warning.contains("目录") || warning.contains("持"),
            "警告必须说清发生了什么: {warning}"
        );
        assert_eq!(
            fs::read(&path).expect("读"),
            b"NEW\n",
            "文件已替换（已提交语义不变）"
        );

        let clean = dir.join("clean.yeban");
        let response2 = apply_export_artifact(&clean, b"NEW\n", data).expect("正常落盘");
        let ToolResponse::Success { data: got2 } = response2 else {
            panic!("导出必须成功");
        };
        assert!(
            got2["durabilityWarning"].is_null(),
            "正常路径不出现警告（与保存/分轨同口径）"
        );
        fs::remove_dir_all(&dir).ok();
    }

    /// T-FIX-732：省略 `deviceId` / `latencySamples` 的工具面判据。
    /// 红对照：把派生改回 `EntityId::new()` ⇒ dryRun 与提交 ops 不等；
    /// 去掉 `insertedDeviceIds` 回显 ⇒ 本条的第二组断言红。
    #[test]
    fn insert_device_derived_id_is_echoed_and_dry_run_equals_commit() {
        let mut domain = domain();
        let track = fixture_track(&domain);
        let clip = clip_id(&domain);
        let arguments = serde_json::json!({
            "trackId": track.to_canonical_string(),
            "clipId": clip.to_canonical_string(),
            "includeOps": true,
            "ops": [{
                "kind": "insertDevice",
                "trackId": track.to_canonical_string(),
                "device": {
                    "name": "Probe Effect",
                    "kind": "InternalEffect",
                    "bypassed": false,
                    "params": [{"name": "mix", "value": 0.5}]
                }
            }]
        });
        let tool_call = call("yeban_edit_notes", arguments);
        let planned_ops = preview(&domain, &tool_call).expect("dryRun")["ops"].clone();
        let created = execute(&mut domain, &tool_call).expect("创建提案");
        assert_eq!(created["status"], "success");
        let echoed = created["data"]["insertedDeviceIds"][0]
            .as_str()
            .expect("实际分配的 deviceId 必须显式回显")
            .to_owned();
        assert!(!echoed.is_empty(), "回显身份不得为空");

        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId");
        let record = domain
            .proposal(&EntityId::from_str(proposal_id).expect("ULID"))
            .expect("提案记录")
            .clone();
        let committed: Vec<Value> = record
            .ops
            .iter()
            .map(|stamped| serde_json::to_value(&stamped.op).expect("序列化 op"))
            .collect();
        assert_eq!(
            planned_ops,
            Value::Array(committed),
            "同一请求 dryRun 预览 ops 必须与实际提交 ops 逐字相等"
        );
        let Op::InsertDevice { device, .. } = &record.ops[0].op else {
            panic!("提案里必须是 InsertDevice");
        };
        assert_eq!(
            device.id.to_canonical_string(),
            echoed,
            "回显必须是实际身份"
        );
        assert_eq!(device.latency_samples, 0, "省略延迟必须按 0 处理并回显");
    }

    /// T-FIX-1731：`addTrack` 省略 `ops[].trackId` 的工具面判据。
    /// 红对照：去掉 `createdTrackIds` 回显 ⇒ 第一条身份断言红；把派生改回随机
    /// `EntityId::new()` ⇒ dryRun 与提交 ops 逐字相等那条红。
    #[test]
    fn add_track_derived_id_is_echoed_and_dry_run_equals_commit() {
        let mut domain = domain();
        let arguments = serde_json::json!({
            "includeOps": true,
            "ops": [{
                "kind": "addTrack",
                "name": "Derived Track",
                "trackKind": "Audio"
            }]
        });
        let tool_call = call("yeban_edit_notes", arguments);
        let planned = preview(&domain, &tool_call).expect("dryRun");
        let planned_ops = planned["ops"].clone();
        assert!(
            planned_ops
                .as_array()
                .and_then(|ops| ops.first())
                .and_then(|op| op.get("Batch"))
                .is_some(),
            "addTrack 在完整工程里必须编译成自动接线批次: {planned_ops}"
        );

        let created = execute(&mut domain, &tool_call).expect("创建提案");
        assert_eq!(created["status"], "success", "{created}");
        let echoed = created["data"]["createdTrackIds"][0]
            .as_str()
            .expect("派生出的 trackId 必须显式回显")
            .to_owned();
        assert!(!echoed.is_empty(), "回显身份不得为空");

        let proposal_id = created["data"]["proposal"]["proposalId"]
            .as_str()
            .expect("proposalId");
        let record = domain
            .proposal(&EntityId::from_str(proposal_id).expect("ULID"))
            .expect("提案记录")
            .clone();
        let committed: Vec<Value> = record
            .ops
            .iter()
            .map(|stamped| serde_json::to_value(&stamped.op).expect("序列化 op"))
            .collect();
        assert_eq!(
            planned_ops,
            Value::Array(committed),
            "同一请求 dryRun 预览 ops 必须与实际提交 ops 逐字相等"
        );
        let derived = match &record.ops[0].op {
            Op::Batch { ops, .. } => match &ops[0] {
                Op::AddTrack { track, .. } => track.id,
                other => panic!("批次首条应当是 AddTrack: {other:?}"),
            },
            Op::AddTrack { track, .. } => track.id,
            other => panic!("应当是 AddTrack 或接线批次: {other:?}"),
        };
        assert_eq!(
            derived.to_canonical_string(),
            echoed,
            "回显必须是编译出的实际身份"
        );
    }

    // ---- T-FIX-1103：nextStep 占位符不得作为字面参数被执行 ----
    #[test]
    fn t1103_placeholder_save_argument_is_rejected_before_any_write() {
        let mut domain = domain_with_assets();
        let scratch =
            std::env::temp_dir().join(format!("yeban-mcp-t1103-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).expect("scratch");
        let literal = scratch.join("<replace>");
        let response = execute(
            &mut domain,
            &call(
                "yeban_save_project",
                serde_json::json!({"path": literal.display().to_string(), "force": true}),
            ),
        )
        .expect("执行");
        assert_eq!(response["status"], "error", "占位符必须被拒: {response}");
        assert_eq!(response["error"]["code"], "INVALID_PARAMETER_RANGE");
        let data = &response["error"]["data"];
        assert_eq!(data["reason"], "placeholderArgument", "{data}");
        assert_eq!(data["field"], "path", "{data}");
        assert!(!literal.exists(), "占位符不得落成字面文件名");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn t1103_placeholder_open_argument_is_rejected_loudly() {
        let mut domain = domain_with_assets();
        let response = execute(
            &mut domain,
            &call(
                "yeban_open_project",
                serde_json::json!({"path": "<project path>"}),
            ),
        )
        .expect("执行");
        assert_eq!(response["status"], "error", "占位符必须被拒: {response}");
        assert_eq!(response["error"]["code"], "INVALID_PARAMETER_RANGE");
        let data = &response["error"]["data"];
        assert_eq!(data["reason"], "placeholderArgument", "{data}");
        assert_eq!(data["placeholder"], "<project path>", "{data}");
        assert!(
            data.get("hint")
                .and_then(Value::as_str)
                .is_some_and(|hint| hint.contains("真实值")),
            "失败必须给可自愈的下一步提示: {data}"
        );
    }

    #[test]
    fn move_track_out_of_bounds_error_gives_valid_positions_and_order_hint() {
        let fault = move_track_target_out_of_bounds("tr-1", 0, 9, 3);
        let Fault::Domain {
            code,
            message,
            data,
        } = fault
        else {
            panic!("应当是领域失败");
        };
        assert_eq!(code, ErrorCode::IndexOutOfBounds);
        assert!(message.contains("合法位置 0..=2"), "{message}");
        let data = data.expect("越界必须带结构化 data");
        assert_eq!(data["trackCount"], serde_json::json!(3));
        assert_eq!(data["validRange"]["max"], serde_json::json!(2));
        assert!(
            data["hint"]
                .as_str()
                .is_some_and(|h| h.contains("newIndex"))
        );
    }

    /// T-FIX-2003072：插件实例化失败在 MCP 出口必须是 `RENDER_FAILED`，
    /// 不得再冒充 `INVALID_PARAMETER_RANGE`；根因（失败类＋tresult）留在 message。
    #[test]
    fn plugin_instantiation_failure_uses_render_failed_not_parameter() {
        use yeban_plugin_host::PluginKind;
        use yeban_plugin_host::error::InstantiationFailure;

        let fault = plugin_load_fault(
            HostError::InstantiationFailed {
                path: "Dexed.vst3".to_owned(),
                wanted: PluginKind::Instrument,
                total_classes: 1,
                failures: vec![InstantiationFailure {
                    class_name: "Dexed".to_owned(),
                    class_id: "00000000000000000000000000000001".to_owned(),
                    category: "Audio Module Class".to_owned(),
                    tresult: Some(-2_147_467_259),
                    reason: "插件调用 `createInstance` 失败（tresult = -2147467259）".to_owned(),
                }],
                kind_mismatches: Vec::new(),
                skipped_non_component: 0,
            },
            "Dexed.vst3",
            Some("Dexed"),
        );
        assert_eq!(fault.domain_code(), Some(ErrorCode::RenderFailed));
        match fault {
            Fault::Domain { message, data, .. } => {
                assert!(message.contains("实例化失败"), "实际 {message}");
                assert!(message.contains("Dexed"), "实际 {message}");
                assert!(message.contains("-2147467259"), "实际 {message}");
                let data = data.expect("插件故障必须带 data");
                assert_eq!(data["reason"], "pluginLoadFailed");
                assert_eq!(data["pluginPath"], "Dexed.vst3");
            }
            Fault::Impl { .. } => panic!("插件故障必须是领域故障"),
        }
    }

    /// **T-FIX-2003069**（ISS-MX3CEO0Q-644A0A）：`yeban_list_instruments` 的
    /// `effectGroup:""` 是**未知分组**，默认不能静默——旧实现用
    /// `filter(|group| !group.is_empty())` 把空串吃成"未提供"，既绕过了未知分组
    /// 拒绝，也让隐含的 `includeEffectParams:true` 不触发。这里直接钉领域读者
    /// （绕开 schema），空串与其它未知值必须走同一条 `unknownEffectGroup` 分支，
    /// 且合法分组（reverb）与缺省调用的成功形状不变。
    #[test]
    fn list_instruments_empty_effect_group_is_unknown_not_absent() {
        let direct = |arguments: serde_json::Value| ToolCall {
            tool: crate::tools::tool("yeban_list_instruments").expect("工具已注册"),
            arguments: arguments.as_object().cloned().unwrap_or_default(),
        };
        let domain = Domain::new();
        for arguments in [
            serde_json::json!({"effectGroup": ""}),
            serde_json::json!({"effectGroup": "reverbz"}),
        ] {
            let fault = plan_list_instruments(&domain, &direct(arguments.clone()))
                .expect_err("未知分组（含空串）必须被拒");
            let Fault::Domain {
                code,
                message,
                data,
                ..
            } = &fault
            else {
                panic!("必须是领域失败: {fault:?}");
            };
            assert_eq!(*code, ErrorCode::InvalidParameterRange, "{arguments}");
            assert!(
                message.starts_with("未知效果器分组"),
                "必须与其它未知值共用同一句文案: {message}"
            );
            let data = data.as_ref().expect("必须带结构化 data");
            assert_eq!(data["reason"], "unknownEffectGroup", "{data}");
            assert_eq!(data["effectGroup"], arguments["effectGroup"], "{data}");
            assert!(
                data["availableGroups"]
                    .as_array()
                    .is_some_and(|groups| !groups.is_empty()),
                "拒绝必须列出可用分组: {data}"
            );
        }
        // 合法分组：成功，且隐含 includeEffectParams（过滤到 reverb）。
        let reverb = plan_list_instruments(
            &domain,
            &direct(serde_json::json!({"effectGroup": "reverb"})),
        )
        .expect("reverb 是合法分组");
        let Plan::ListInstruments { data } = reverb else {
            panic!("必须是 ListInstruments");
        };
        assert_eq!(data["mode"], "session");
        assert_eq!(data["effectGroups"][0]["id"], "reverb", "{data}");
        let rows = data["effectParams"].as_array().expect("effectParams");
        assert!(!rows.is_empty(), "reverb 分组不得为空");
        assert!(
            rows.iter().all(|param| param["group"] == "reverb"),
            "过滤必须只留 reverb: {rows:?}"
        );
        // 缺省：成功，且不返回效果参数表（行为不变）。
        let absent = plan_list_instruments(&domain, &direct(serde_json::json!({})))
            .expect("缺省调用必须成功");
        let Plan::ListInstruments { data } = absent else {
            panic!("必须是 ListInstruments");
        };
        assert_eq!(data["count"], 0);
        assert!(
            data.get("effectParams").is_none(),
            "缺省不得附带效果参数表: {data}"
        );
    }
}
