//! 领域实现层：十个 Intent 工具的**真实执行** [MCP-TOOL-001..010, ROAD-M4-003/004]。

pub mod ara;
pub mod audio_analysis;
pub mod automation;
pub mod automation_audit;
pub mod cleanup_assets;
pub mod compare_snapshots;
pub mod cue_sheet;
mod diagnostics;
pub mod embed_samples;
pub mod engine_state;
pub mod error;
pub mod export_als;
pub mod export_logic;
pub mod export_midi;
pub mod export_musicxml;
pub mod export_range;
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
mod name_refs;
pub mod notes;
pub mod otcp;
pub mod phase_align_auto;
pub mod pitch_bandlimit;
pub mod preset;
pub mod project_create;
pub mod proposal;
mod proposal_rebase;
pub mod record_wav;
pub mod render;
pub mod render_clip_math;
pub mod render_math;
pub mod render_task;
pub mod sample_edit;
mod sample_roots;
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
// 字符口径只定义在 `yeban_model::display_name` 一处（T-FIX-2020681）。
use yeban_model::display_name::{
    has_visible_base, is_invisible_or_control, normalize_display_name,
};
use yeban_model::preset::Preset;
use yeban_model::{
    AssetHash, AutomationTarget, ClipContent, CommitDraft, CommitGraph, DeviceDefinition,
    DeviceKind, EntityId, MacroMapping, Op, OpOrigin, SessionRuntimeState, StampedOp, TrackV3,
    YebanProjectV1,
};

use yeban_plugin_host::{AraClip, AraClipKind, AraPlacement, AraSession, Host, HostError, PcmData};

use crate::jsonrpc::{ErrorObject, INVALID_PARAMS};
use crate::locale::{Locale, Msg};
use crate::tools::{ErrorCode, ToolCall, ToolResponse};
use crate::undo_session::{self, CommitRequest, UndoRefusal};

use error::Fault;
use proposal::{
    PROPOSAL_KINDS, Proposal, ProposalDraft, ProposalRow, ProposalStatus, canonical_kind,
    creation_order, draft_ops_value, insert_removed_routing_edges, kinds,
    ops_are_pure_routing_disconnect,
};
use store::AcquiredLock;

/// 主分支名。
pub const MAIN_BRANCH: &str = undo_session::MAIN_BRANCH;

/// 隔离提案分支名前缀（架构 §7.2：`ai/proposal-{ulid}`）。
pub const PROPOSAL_BRANCH_PREFIX: &str = "ai/proposal-";

/// 写进 `OpOrigin::McpProposal` 的代理名。
pub const AGENT_NAME: &str = "yeban-mcp";

/// 会话内 ARA 绑定数上限（T-FIX-25 / #24.5）：超过即响亮拒绝新建。
pub const MAX_ARA_SESSIONS: usize = 64;

/// 会话 registry 是否还容得下一段新绑定（T-FIX-25）。纯函数，便于边界测试。
#[must_use]
pub const fn ara_session_limit_allows(current: usize) -> bool {
    current < MAX_ARA_SESSIONS
}

/// 一次已经打开的工程（会话态）。
#[derive(Debug)]
struct Active {
    /// 工程文件/来源路径（用于相对资源解析与只读来源保护）。
    path: PathBuf,
    /// `path` 是否是可写保存落点；模板/演示新建的未命名副本为 `false`
    /// （来源路径只用于相对资源解析，绝不作为原地保存目标）。
    path_is_save_target: bool,
    /// 未命名副本的只读来源路径（会话内始终拒绝把保存目标指向它）。
    protected_source_path: Option<PathBuf>,
    /// 是否以只读方式打开。
    read_only: bool,
    /// 内存中的权威工程状态。
    project: YebanProjectV1,
    /// 当前内存工程的 SHA-256 摘要缓存（`project` 变更时失效，避免重复整工程序列化）。
    cached_digest: std::cell::RefCell<Option<String>>,
    /// 片段内容摘要缓存（仅结构类操作保留；其它变更 `cached_digest=None` 后冷建）。
    clip_digest_cache: std::cell::RefCell<store::ClipDigestCache>,
    /// 全工程实体身份索引（首次跨命名空间查重时懒构建；工程变更时失效，
    /// 快路径提交按变更集增量维护），避免每次新增摆放重扫 clip pool / 音符。
    entity_id_index: std::cell::RefCell<Option<std::collections::HashSet<EntityId>>>,
    /// 最近一次落盘（或打开）时的内容摘要，用于"未保存标记"。
    saved_digest: String,
    /// 最近一次落盘（或打开）时的**未合并提案段**摘要（T-FIX-43）。
    saved_proposals_digest: String,
    /// 最近一次落盘（或打开）时提案段里的未合并提案 id 集（T-78）：
    /// `saveFirst:false` 关闭时据此逐条区分丢弃 / 保留 / 重开恢复，
    /// 段摘要只能判整段变没变，给不出条数。
    saved_open_proposal_ids: std::collections::BTreeSet<EntityId>,
    /// 会话 CAS 资产池（`assets/{sha256}` 的**字节**，`BTreeMap` 保证键序确定）。
    /// Arc COW：异步渲染启动只增引用计数做快照，不复制整池字节；后续资产改动才克隆。
    assets: Arc<BTreeMap<AssetHash, Vec<u8>>>,
    /// 清理未引用资产移出的字节暂存（2016847）：撤销恢复索引时对账移回池，
    /// 保存不写出；会话结束即丢弃（不可逆清理的会话内撤销保障）。
    retired_assets: BTreeMap<AssetHash, Vec<u8>>,
    /// 曾被清理移出的哈希（重做清理时据此把字节再次移出池）。
    retired_hashes: std::collections::BTreeSet<AssetHash>,
    /// 本会话已通过 SHA-256 校验的不可变资产哈希集合（增量保存免重复哈希）。
    verified_asset_hashes: std::collections::BTreeSet<AssetHash>,
    /// 会话 CAS 资产池相对最近一次落盘是否发生新增/删除（原地修复缺失媒体时即使
    /// `project.json` 摘要不变，也必须让 `save_project` 真写盘而不是 skipped）。
    assets_dirty: bool,
    /// 最近一次落盘写出的容器字节数（未变更快速跳过保存时直接回显）。
    last_saved_bytes: Option<usize>,
    /// 打开或最近一次成功落盘时的磁盘指纹 `(len, modified_at)`，用于检测外部并发改写/删除。
    disk_fingerprint: Option<(u64, Option<std::time::SystemTime>)>,
    /// 持有的锁（内存会话没有工程文件时为 `None`）。
    lock: Option<AcquiredLock>,
    /// 本工程是否是 MCP 为 `sample`-only 打开自动物化的临时副本。
    ephemeral_sample_copy: bool,
    /// 装载期说明（未知字段、排序归一化等），由 `yeban_open_project` 逐条带回。
    load_notes: Vec<String>,
    /// 装载时容器缺少 proposals.json 但 history 仍有提案分支（ISS-MYA08R8H-3DE82A）；
    /// 打开/保存回执都必须带 proposalsSegmentMissing 警告，不能静默吞掉丢失事实。
    proposals_segment_missing: bool,
}

fn disk_fingerprint(path: &Path) -> Option<(u64, Option<std::time::SystemTime>)> {
    std::fs::metadata(path)
        .ok()
        .map(|meta| (meta.len(), meta.modified().ok()))
}

fn is_protected_source(active: &Active, target: &Path) -> bool {
    active
        .protected_source_path
        .as_deref()
        .is_some_and(|source| store::paths_refer_to_same_target(target, source))
}

fn check_disk_unchanged(active: &Active, target: &Path) -> Result<(), Fault> {
    let Some(expected) = active.disk_fingerprint else {
        return Ok(());
    };
    let actual = disk_fingerprint(target);
    if actual != Some(expected) {
        return Err(fault_json!(
            conflict,
            format!(
                "project file changed or disappeared on disk since last open/save: {} (reopen to pick up the on-disk version, or pass force: true to proceed with the in-memory snapshot anyway)",
                target.display()
            ),
            "reason": "externalFileChanged",
            "path": target.display().to_string(),
        ));
    }
    Ok(())
}

/// 打开一个工程所需的全部会话种子（[`Domain::reset_history`] 的入参）。
#[derive(Debug)]
struct SessionSeed {
    /// 工程路径。
    path: PathBuf,
    /// `path` 是否是可写保存落点（未命名模板/演示副本为 `false`）。
    path_is_save_target: bool,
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
    proposals: BTreeMap<EntityId, Proposal>,
    /// 是否 MCP 自动物化的临时样本副本（`sample`-only 打开）。
    ephemeral_sample_copy: bool,
    /// 装载期说明（未知字段、排序归一化等）。
    load_notes: Vec<String>,
    /// 容器缺少 proposals.json 但 history 仍有提案分支（ISS-MYA08R8H-3DE82A）。
    proposals_segment_missing: bool,
}

/// 系统实时时钟（Unix 毫秒）。
fn wall_clock_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |delta| {
            u64::try_from(delta.as_millis()).unwrap_or(u64::MAX)
        })
}

/// 领域会话状态：活跃工程 + 提交图谱 + 提案记录 + **撤销会话态** + 注入的时钟
#[derive(Debug)]
pub struct Domain {
    active: Option<Active>,
    graph: undo_session::UndoGraph,
    proposals: BTreeMap<EntityId, Proposal>,
    /// 撤销会话态（游标 + 活跃分支）[`crate::undo_session`]。
    undo: undo_session::UndoState,
    /// 当前会话自打开工程以来已提交（且未被撤销）的提交步数（用于检测 `yeban_undo` 越界回退既有历史）。
    session_commits_depth: usize,
    /// **第 2 层：会话运行态**（`MODEL-ISO-001`）—— 走带位置 / 播放状态 / 长任务进度 /
    session: SessionRuntimeState,
    /// 宿主注入的**引擎读数镜像**（只读快照；见 [`engine_state`] 的模块文档）。
    engine: Option<engine_state::EngineReadings>,
    /// 引擎读数镜像的**单调修订号**（`0` = 从未注入；每次注入 +1）。
    readings_revision: u64,
    /// 最近 [`engine_state::READINGS_TAIL_CAPACITY`] 条读数（含各自的修订号），**按修订递增**。
    readings_tail: Vec<(u64, engine_state::EngineReadings)>,
    /// 宿主的**场景启动口**是否接上（形态 A 的 `yeban-app` 在引擎起来后 attach）。
    scene_launch_host_attached: bool,
    /// 尚未被宿主取走的场景启动请求（有界；见
    pending_scene_launches: Vec<scene_launch::SceneLaunchRequest>,
    /// 宿主注入的 `EngineStats::scene_launches_applied` **只读镜像**。
    scene_launches_applied: Option<u64>,
    /// ⭐ **stage 29**：宿主注入的**PDC 三读数**（`PerformanceLedger` 里与补偿有关的
    pdc: Option<engine_state::PdcReadings>,
    /// 宿主注入的整曲总览分析 provider（`get_song_overview` 的唯一分析来源）。
    song_overview_provider: Option<Arc<dyn song_overview::SongOverviewProvider>>,
    /// 线 H 的**共享总览缓存**（`get_song_overview` 的共享计算层，见
    song_overview_cache: Mutex<song_overview::SharedOverviewCache>,
    /// 宿主注入的两轨相位测量 provider（`yeban_auto_align_tracks` 的唯一测量来源）。
    phase_align_auto_provider: Option<Arc<dyn phase_align_auto::PhaseAlignAutoProvider>>,
    /// 本 crate 自带真实 provider 的**共享上下文**（工程目录 + 会话 CAS 池）。
    provider_context: crate::song_overview_provider::SharedProviderContext,
    /// 时钟源：`Some(v)` = 调用方注入的固定时刻（测试与需要逐字节稳定
    now_ms: Option<u64>,
    /// **会话内已装载的 SFZ 乐器**（`yeban_load_sfz` 的登记表），键 = instrumentId。
    sfz_instruments: BTreeMap<u64, sfz::SfzLoad>,
    /// 下一个 `instrumentId`（单调；从 1 开始，`0` 从不出现 ⇒ 客户端可把它当"未提供"）。
    sfz_next_id: u64,
    /// **会话内异步母带渲染任务**（`yeban_render_master_start` 的登记表），键 = `renderId`。
    render_tasks: render_task::TaskRegistry,
    /// **会话内嵌的用户预制副本**（设计稿 §5）：打开工程时从容器
    embedded_presets: BTreeMap<String, Preset>,
    /// 打开旧式未内嵌工程时从用户库捕获进 `embedded_presets` 的 preset_id
    /// （用于 apply 来源/分叉风险披露，不写进容器）。
    captured_open_presets: BTreeSet<String>,
    /// **会话内已绑定的 ARA 会话**（`yeban_ara_bind` 的登记表），键 = sessionId。
    ara_sessions: BTreeMap<String, AraSession>,
    /// T-FIX-352：每会话解码前的驻留估计，供总量闸门求和。
    ara_session_bytes: BTreeMap<String, u64>,
    /// 下一个 ARA sessionId 序号（单调；从 1 开始，id 形如 `ara-1`）。
    ara_next_id: u64,
    /// **施加修订号**：每施加一个**可能改工程**的计划就 +1（只读计划不推进）。
    apply_revision: u64,
    /// **会话状态修订号**：工程/提案/历史/会话资源每次变更或重开都 +1（幂等缓存失效用）。
    state_revision: u64,
    /// **MCP 保存修订号**：每次 MCP `yeban_save_project` 真正写盘就 +1（宿主据此刷新保存回执）。
    save_revision: u64,
    /// 资产池代数：只在会话 CAS/资产池内容变化时递增（工程编辑推进 state_revision
    /// 不再触发宿主整池拷贝，ISS-MY7ONQ4P-4E1EB5）。
    asset_generation: u64,
    /// 进行中的拖拽手势（T-FIX-2020313）：预览已施加、尚未记账的 op 缓冲。
    gesture: Option<GestureBuffer>,
    /// 会话语言（T-FIX-2020447）：`YEBAN_LOCALE` 解析结果，默认 zh-CN。
    locale: Locale,
}

/// 一次拖拽手势的会话态（T-FIX-2020313）。
///
/// `move` 阶段的 op 直接施加到活跃工程（预览可见），只累积进 `ops`，
/// **不写历史**；`end` 时合成（同片段平移/同音符移动求和）后以一条
/// 提案提交 + 一条合并提交记账；`cancel` 逆序施加逆操作恢复原状。
#[derive(Debug)]
struct GestureBuffer {
    /// 调用方给的手势身份（`gestureId`）。
    id: String,
    /// 已施加到工程、待记账的 op（施加顺序）。
    ops: Vec<Op>,
    /// 已收到的 `move` 步数（含 `end` 自带的最后一步）。
    steps: usize,
    /// 手势开始时的活跃分支头（提案基线）。
    base_commit: EntityId,
    /// 手势开始时的撤销游标（提案基线）。
    base_undone: usize,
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
            session_commits_depth: 0,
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
            captured_open_presets: BTreeSet::new(),
            ara_sessions: BTreeMap::new(),
            ara_session_bytes: BTreeMap::new(),
            ara_next_id: 1,
            apply_revision: 0,
            state_revision: 0,
            save_revision: 0,
            asset_generation: 0,
            gesture: None,
            locale: Locale::default(),
        }
    }

    /// 会话语言（T-FIX-2020447）。
    #[must_use]
    pub const fn locale(&self) -> Locale {
        self.locale
    }

    /// 设置会话语言（宿主注入 / 判据用；`YEBAN_LOCALE` 解析在 Dispatcher）。
    pub fn set_locale(&mut self, locale: Locale) {
        self.locale = locale;
    }

    /// 会话内嵌的用户预制（只读；`yeban_apply_preset` / 保存的解析来源）。
    #[must_use]
    pub fn embedded_presets(&self) -> &BTreeMap<String, Preset> {
        &self.embedded_presets
    }

    /// 装入打开时从容器读到的内嵌用户预制（逐条解析并校验；坏条目 ⇒ 响亮拒绝打开）。
    fn set_embedded_presets(&mut self, entries: &[(String, Vec<u8>)]) -> Result<(), Fault> {
        self.embedded_presets = preset::parse_embedded_presets(entries)?;
        self.captured_open_presets.clear();
        Ok(())
    }

    /// 登记一份会话内用户预制快照（`yeban_apply_preset` 解析后调用）。
    /// 保存打包只从内存快照取引用预制，用户库文件删除/损坏不再困死保存。
    fn register_embedded_preset(&mut self, preset: &Preset) {
        if preset.id.starts_with("user:") {
            self.embedded_presets
                .insert(preset.id.clone(), preset.clone());
        }
    }

    /// 按 `instrumentId` 取一份已装载的 SFZ（只读；`yeban_render_sfz_wav` 的唯一来源）。
    #[must_use]
    pub fn sfz_instrument(&self, id: u64) -> Option<&sfz::SfzLoad> {
        self.sfz_instruments.get(&id)
    }

    /// 已装载的 `instrumentId`（升序）。
    #[must_use]
    fn sfz_instrument_ids(&self) -> Vec<u64> {
        self.sfz_instruments.keys().copied().collect()
    }

    /// 按 `(digest, base_dir)` 找一份已装载的 SFZ（避免同文本异目录样本库被误复用，ISS-MY49H4K6-BEE3A6）。
    #[must_use]
    fn sfz_instrument_by_digest(&self, digest: &str, base_dir: &Path) -> Option<&sfz::SfzLoad> {
        self.sfz_instruments.values().find(|instrument| {
            instrument.digest == digest && sfz_base_dir(&instrument.path) == base_dir
        })
    }

    /// 按 `(digest, base_dir, initial_cc, sample_hz, limits)` 精确匹配已装载的 SFZ，避免同文本异目录、不同 CC/采样率或不同样本预算时误撞首条（预算不同 ⇒ 样本处置不同，不得复用，ISS-MYA8UZ8A-755162）。
    #[must_use]
    fn sfz_instrument_by_key(
        &self,
        digest: &str,
        base_dir: &Path,
        initial_cc: &std::collections::BTreeMap<u8, u8>,
        sample_hz: f32,
        limits: sfz::SampleLimits,
    ) -> Option<&sfz::SfzLoad> {
        self.sfz_instruments.values().find(|instrument| {
            instrument.digest == digest
                && sfz_base_dir(&instrument.path) == base_dir
                && instrument.initial_cc == *initial_cc
                && instrument.sample_hz.to_bits() == sample_hz.to_bits()
                && instrument.limits == limits
        })
    }

    /// 下一个 `instrumentId`（`yeban_load_sfz` 的 `plan` 用它给出**确定性**身份）。
    #[must_use]
    pub const fn sfz_next_id(&self) -> u64 {
        self.sfz_next_id
    }

    /// 按 sessionId 取一份已绑定的 ARA 会话（只读；`yeban_ara_query` /
    #[must_use]
    fn ara_session(&self, id: &str) -> Option<&AraSession> {
        self.ara_sessions.get(id)
    }

    /// 已绑定的 ARA sessionId（升序）。
    #[must_use]
    fn ara_session_ids(&self) -> Vec<String> {
        self.ara_sessions.keys().cloned().collect()
    }

    /// 下一个 ARA sessionId 序号（`yeban_ara_bind` 的 `apply` 用它给出**确定性**身份）。
    #[must_use]
    pub const fn ara_next_id(&self) -> u64 {
        self.ara_next_id
    }

    /// **施加修订号**（`0` = 从未施加过任何可能改工程的计划）。
    #[must_use]
    pub const fn apply_revision(&self) -> u64 {
        self.apply_revision
    }

    /// **会话状态修订号**（每次工程/提案/历史/会话资源变化都单调递增，供幂等缓存失效校验）。
    #[must_use]
    pub const fn state_revision(&self) -> u64 {
        self.state_revision
    }

    /// **MCP 保存修订号**（每次真正写盘 +1；仅宿主状态栏刷新用，不改变修订语义）。
    #[must_use]
    pub const fn save_revision(&self) -> u64 {
        self.save_revision
    }

    /// 最近一次真正落盘写出的容器字节数（未保存/从未写盘时为 `None`）。
    #[must_use]
    pub fn last_saved_bytes(&self) -> Option<usize> {
        self.active
            .as_ref()
            .and_then(|active| active.last_saved_bytes)
    }

    /// 供幂等缓存绑定的轻量状态令牌：`(state_revision, active_path)`。
    #[must_use]
    pub fn idempotency_state_token(&self) -> (u64, Option<PathBuf>) {
        (
            self.state_revision,
            self.active_path().map(Path::to_path_buf),
        )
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
    #[must_use]
    pub fn readings_tail(&self) -> &[(u64, engine_state::EngineReadings)] {
        &self.readings_tail
    }

    /// 注入 / 清除引擎读数镜像，并推进**读数修订号**（`[ARCH-UI-002]` 的交付侧）。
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
    pub const fn attach_scene_launch_host(&mut self) {
        self.scene_launch_host_attached = true;
    }

    /// **断开**宿主的场景启动口，并清掉尚未取走的请求（幂等）。
    pub fn detach_scene_launch_host(&mut self) {
        self.scene_launch_host_attached = false;
        self.pending_scene_launches.clear();
    }

    /// 把一条场景启动请求放进**有界**队列。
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
    fn pending_scene_launch_count(&self) -> usize {
        self.pending_scene_launches.len()
    }

    /// 注入宿主读到的 `scene_launches_applied`（`None` = 这一代引擎拿不到 ⇒ 如实 `null`）。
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

    /// ⭐ **stage 29**：注入宿主读到的 **PDC 读数**（`None` = 不知道）。
    pub fn set_pdc_readings(&mut self, pdc: Option<engine_state::PdcReadings>) {
        self.pdc = pdc;
        if let Some(engine) = self.engine.as_mut() {
            let chain = pdc.and_then(|readings| readings.chain_compensation_max);
            let nodes = pdc.and_then(|readings| readings.compensated_nodes);
            let edge = pdc.and_then(|readings| readings.edge_compensation_max);
            engine.pdc_chain_compensation_max = chain;
            engine.pdc_compensated_nodes = nodes;
            engine.pdc_edge_compensation_max = edge;
            engine.pdc_unarmed_nodes = pdc.and_then(|readings| readings.unarmed_nodes);
            engine.pdc_clamped_frames = pdc.and_then(|readings| readings.clamped_frames);
            engine.pdc_edge_unarmed_edges = pdc.and_then(|readings| readings.edge_unarmed_edges);
            engine.pdc_edge_clamped_frames = pdc.and_then(|readings| readings.edge_clamped_frames);
            engine.lane_pdc_unarmed_groups = pdc.and_then(|readings| readings.lane_unarmed_groups);
            engine.lane_pdc_clamped_frames = pdc.and_then(|readings| readings.lane_clamped_frames);
        }
    }

    /// 宿主注入的 PDC 读数（`None` = 不知道）。
    #[must_use]
    pub const fn pdc_readings(&self) -> Option<engine_state::PdcReadings> {
        self.pdc
    }

    /// 宿主注入的整曲总览分析 provider（`None` = 未注入）。
    #[must_use]
    pub fn song_overview_provider(&self) -> Option<Arc<dyn song_overview::SongOverviewProvider>> {
        self.sync_provider_context();
        self.song_overview_provider.clone()
    }

    /// 注入 / 替换整曲总览分析 provider（形态 A 的 `yeban-app` 在挂载时调用；
    pub fn set_song_overview_provider(
        &mut self,
        provider: Arc<dyn song_overview::SongOverviewProvider>,
    ) {
        self.song_overview_provider = Some(provider);
    }

    /// 线 H 共享总览缓存的句柄（只供 `plan_song_overview` 在只读规划里用：
    pub(crate) fn song_overview_cache(&self) -> &Mutex<song_overview::SharedOverviewCache> {
        &self.song_overview_cache
    }

    /// 宿主注入的两轨相位测量 provider（`None` = 未注入）。
    #[must_use]
    pub fn phase_align_auto_provider(
        &self,
    ) -> Option<Arc<dyn phase_align_auto::PhaseAlignAutoProvider>> {
        self.sync_provider_context();
        self.phase_align_auto_provider.clone()
    }

    /// 注入 / 替换两轨相位测量 provider（形态 A 的 `yeban-app` 在挂载时调用；
    pub fn set_phase_align_auto_provider(
        &mut self,
        provider: Arc<dyn phase_align_auto::PhaseAlignAutoProvider>,
    ) {
        self.phase_align_auto_provider = Some(provider);
    }

    /// 装上本 crate 自带的真实 provider（整曲总览 + 自动相位对齐）。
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
    fn sync_provider_context(&self) {
        let (path, assets) = match &self.active {
            Some(active) => (Some(active.path.as_path()), Some(active.assets.as_ref())),
            None => (None, None),
        };
        let mut context = self
            .provider_context
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        context.sync_from(path, assets);
    }

    /// 把模型会话态里那份**撤销游标镜像**同步成权威值（见 [`Domain::session`]）。
    fn sync_session(&mut self) {
        self.session.undo_cursor = self.undo.cursor();
    }

    /// 注入时钟（Unix 毫秒）。
    pub fn set_now_ms(&mut self, now_ms: u64) {
        self.now_ms = Some(now_ms);
    }

    /// 选用系统实时时钟（Unix 毫秒）。
    pub fn set_wall_clock(&mut self) {
        self.now_ms = None;
    }

    /// 当前时刻（Unix 毫秒）：注入值优先，未注入则读系统时钟。
    #[must_use]
    pub fn now_ms(&self) -> u64 {
        self.now_ms.unwrap_or_else(wall_clock_ms)
    }

    /// 取全工程实体身份索引的只读借用；首次调用从当前工程懒构建。
    /// 注意：借用期间不得触发会失效/重建索引的提交或查询。
    fn ensure_entity_id_index(
        &self,
    ) -> Option<std::cell::Ref<'_, std::collections::HashSet<EntityId>>> {
        let active = self.active.as_ref()?;
        {
            let mut slot = active.entity_id_index.borrow_mut();
            if slot.is_none() {
                *slot = Some(notes::collect_all_entity_ids(&active.project));
            }
        }
        Some(std::cell::Ref::map(
            active.entity_id_index.borrow(),
            |slot| slot.as_ref().expect("索引已在上方填充"),
        ))
    }

    /// 活跃工程（只读）。
    #[must_use]
    pub fn active_project(&self) -> Option<&YebanProjectV1> {
        self.active.as_ref().map(|active| &active.project)
    }

    /// 活跃工程的来源/工作路径（可能只用于相对资源解析，不等于可写保存落点）。
    #[must_use]
    pub fn active_path(&self) -> Option<&Path> {
        self.active.as_ref().map(|active| active.path.as_path())
    }

    /// 活跃工程的**可写保存落点**；模板/演示新建的未命名副本为 `None`。
    #[must_use]
    pub fn save_target_path(&self) -> Option<&Path> {
        self.active
            .as_ref()
            .filter(|active| active.path_is_save_target)
            .map(|active| active.path.as_path())
    }

    /// 当前活跃工程是否是 MCP 自动物化的临时样本副本（`sample`-only 打开）。
    #[must_use]
    fn is_ephemeral_sample_copy(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.ephemeral_sample_copy)
    }

    /// 默认导出沙箱根所依赖的工程路径（`sample`-only 临时副本返回 `None`，避免把沙箱钉在 `/tmp`）。
    #[must_use]
    pub(crate) fn export_sandbox_project_path(&self) -> Option<&Path> {
        self.active
            .as_ref()
            .filter(|active| !active.ephemeral_sample_copy)
            .map(|active| active.path.as_path())
    }

    /// 是否以只读方式打开。
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.active.as_ref().is_some_and(|active| active.read_only)
    }

    /// 当前持有的锁文件路径（内存会话时为 `None`）。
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

    /// **活跃**分支头（撤销之后继续编辑会派生匿名分支，因此活跃头可能不在 `main` 上）。
    #[must_use]
    pub fn active_head(&self) -> Option<EntityId> {
        self.undo.head(&self.graph).ok()
    }

    /// 活跃分支名。
    #[must_use]
    pub fn active_branch(&self) -> &str {
        self.undo.branch()
    }

    /// 让图谱持久化的活跃分支与撤销会话分支保持一致。
    ///
    /// 提案分支（`ai/proposal-*`）只承载待合并/已归档记录，绝不能成为活跃分支，
    /// 否则保存后重开会沿提案分支回放 undo。`main` 始终存在时也负责把旧版本
    /// 留下的提案活跃分支归位。
    fn restore_active_branch(&mut self) {
        let branch = self.undo.branch().to_owned();
        if self.graph.active_branch.as_deref() != Some(branch.as_str())
            && self.graph.branches.contains_key(&branch)
        {
            self.graph.make_mut().active_branch = Some(branch);
        }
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

    /// 该提案当前是否仍为 open（不存在/已 merged/已 rejected ⇒ `false`）。
    #[must_use]
    pub fn proposal_is_open(&self, proposal_id: &str) -> bool {
        parse_id(proposal_id, "proposalId").is_ok_and(|id| {
            self.proposal(&id)
                .is_some_and(|record| record.status == ProposalStatus::Open)
        })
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

    /// **未合并**（`status == Open`）的提案记录，按创建序升序
    /// （[`creation_order`]：单调 `created_seq` 为准，同毫秒创建也不
    /// 退到 ULID 随机尾乱序，ISS-MYAE5XKX-177A1B）。清单 `index` 与
    /// `pendingProposals.proposalIds` 都源于此序。
    #[must_use]
    pub fn open_proposals(&self) -> Vec<&Proposal> {
        let mut open: Vec<&Proposal> = self
            .proposals
            .values()
            .filter(|record| record.status == ProposalStatus::Open)
            .collect();
        open.sort_by(|left, right| creation_order(left, right));
        open
    }

    /// 下一条新提案的创建序号：现存提案 `created_seq` 最大值 + 1
    /// （提案集有界——未合并有上限、已决议有裁剪——线性扫描足够；
    /// 恢复的旧存档提案序号为 0，新提案自然排在其后）。
    fn next_proposal_created_seq(&self) -> u64 {
        self.proposals
            .values()
            .map(|record| record.created_seq)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
    }

    /// 当前未合并提案的 id 集（确定性键序）。
    #[must_use]
    pub fn open_proposal_id_set(&self) -> std::collections::BTreeSet<EntityId> {
        self.open_proposals()
            .into_iter()
            .map(|proposal| proposal.id)
            .collect()
    }

    /// 当前未合并提案条数（生命周期回执披露用，不构造整段披露值）。
    #[must_use]
    pub fn open_proposal_count(&self) -> usize {
        self.open_proposals().len()
    }

    /// 工程**文档**本身是否有未保存改动（不含提案段；[`Self::is_dirty`]
    /// 是两者合并口径，关闭丢弃警告须分开说清丢的是哪一半）。
    #[must_use]
    pub fn unsaved_document_edits(&self) -> bool {
        let active = some_or_return!(self.active.as_ref(), false);
        active.assets_dirty
            || self
                .project_digest()
                .is_none_or(|digest| digest != active.saved_digest)
    }

    /// 当前未合并提案集的**容器提案段**字节（T-FIX-43；序列化口径的唯一
    pub fn proposals_segment(&self) -> Result<Option<Vec<u8>>, serde_json::Error> {
        proposal::proposals_segment(&self.proposals)
    }

    /// 当前未合并提案集的**段摘要**：有段时是段字节的 SHA-256，无段
    #[must_use]
    fn proposals_segment_digest(&self) -> String {
        match self.proposals_segment() {
            Ok(Some(bytes)) => store::digest_of(&bytes),
            Ok(None) => store::digest_of(&[]),
            Err(_) => String::new(),
        }
    }

    /// 未合并提案的**只读投影行**（界面抽屉的数据面；排序 = [`Self::open_proposals`]）。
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
    #[must_use]
    fn asset_snapshot(&self) -> Arc<BTreeMap<AssetHash, Vec<u8>>> {
        self.active
            .as_ref()
            .map(|active| Arc::clone(&active.assets))
            .unwrap_or_else(|| Arc::new(BTreeMap::new()))
    }

    /// 异步渲染任务表（只读；状态查询与判据用）。
    #[must_use]
    pub const fn render_tasks(&self) -> &render_task::TaskRegistry {
        &self.render_tasks
    }

    /// 当前资产池代数（只在资产池内容变化时递增；工程内容编辑不变）。
    #[must_use]
    pub const fn asset_generation(&self) -> u64 {
        self.asset_generation
    }

    /// 标记资产池内容已变化（调用方必须真的动过 `active.assets` 或活跃工程）。
    pub(crate) const fn mark_assets_changed(&mut self) {
        self.asset_generation = self.asset_generation.saturating_add(1);
    }

    /// 把一份资产放进**会话 CAS 池**（`ARCH-SEC-003` 的 `assets/{sha256}`）。
    pub fn put_asset(&mut self, bytes: Vec<u8>) -> Result<AssetHash, Fault> {
        let hash = AssetHash::of_bytes(&bytes);
        let active = self.active.as_mut().ok_or_else(no_active_project)?;
        let is_new = !active.assets.contains_key(&hash);
        Arc::make_mut(&mut active.assets).insert(hash.clone(), bytes);
        if is_new {
            active.assets_dirty = true;
            self.mark_assets_changed();
        }
        Ok(hash)
    }

    /// 当前工程内容的 SHA-256 摘要（没有活跃工程时为 `None`）。
    #[must_use]
    pub fn project_digest(&self) -> Option<String> {
        let active = self.active.as_ref()?;
        if let Some(cached) = active.cached_digest.borrow().as_ref() {
            return Some(cached.clone());
        }
        let (digest, cache) =
            store::digest_of_project_with_cache(&active.project, &store::ClipDigestCache::new())
                .ok()?;
        *active.clip_digest_cache.borrow_mut() = cache;
        *active.cached_digest.borrow_mut() = Some(digest.clone());
        Some(digest)
    }

    /// 结构类提交（transport/loop/section）后刷新摘要：复用上一版片段内容摘要缓存，
    /// 不重新序列化/哈希整池音符；其它路径仍走 `cached_digest=None` 的冷计算。
    fn project_digest_reusing_clip_cache(&self) -> Option<String> {
        let active = self.active.as_ref()?;
        let (digest, new_cache) = {
            let cache = active.clip_digest_cache.borrow();
            store::digest_of_project_with_cache(&active.project, &cache).ok()?
        };
        *active.clip_digest_cache.borrow_mut() = new_cache;
        *active.cached_digest.borrow_mut() = Some(digest.clone());
        Some(digest)
    }

    /// 是否有未保存改动。
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        let active = some_or_return!(self.active.as_ref(), false);
        if active.assets_dirty || self.proposals_segment_digest() != active.saved_proposals_digest {
            return true;
        }
        self.project_digest()
            .is_none_or(|digest| digest != active.saved_digest)
    }

    /// **不碰文件系统**地注入一个已经打开的工程（会话 CAS 池为空）。
    pub fn open_in_memory(
        &mut self,
        path: impl Into<PathBuf>,
        project: YebanProjectV1,
        read_only: bool,
    ) -> Result<(), Fault> {
        self.open_in_memory_with_assets(path, project, read_only, std::iter::empty())
    }

    /// 与 [`Self::open_in_memory`] **同一条口子**，但把会话 CAS 池一起交进来。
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
    pub fn open_in_memory_with_assets_and_proposals(
        &mut self,
        path: impl Into<PathBuf>,
        project: YebanProjectV1,
        read_only: bool,
        assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>,
        proposals_raw: Option<&[u8]>,
    ) -> Result<(), Fault> {
        self.open_in_memory_session(path.into(), project, read_only, true, assets, proposals_raw)
    }

    /// 以**未命名副本**打开内存工程：`source_path` 只作为相对资源解析来源与
    /// 只读来源保护，**不是保存落点**（`save_target_path()` 返回 `None`，
    /// 首次保存必须走另存到新路径，绝不覆写来源文件）。
    pub fn open_untitled_copy_in_memory_with_assets_and_proposals(
        &mut self,
        source_path: impl Into<PathBuf>,
        project: YebanProjectV1,
        assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>,
        proposals_raw: Option<&[u8]>,
    ) -> Result<(), Fault> {
        self.open_in_memory_session(
            source_path.into(),
            project,
            false,
            false,
            assets,
            proposals_raw,
        )
    }

    fn open_in_memory_session(
        &mut self,
        path: PathBuf,
        project: YebanProjectV1,
        read_only: bool,
        path_is_save_target: bool,
        assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>,
        proposals_raw: Option<&[u8]>,
    ) -> Result<(), Fault> {
        project
            .check_readable()
            .map_err(|error| error::from_model("工程版本门", &error))?;
        project
            .validate()
            .map_err(|error| error::from_model("工程结构校验", &error))?;
        let proposals = store::decode_proposals(&path, proposals_raw)?;
        let digest = store::digest_of_project(&project)?;
        self.reset_history(SessionSeed {
            path,
            path_is_save_target,
            read_only,
            project,
            digest,
            lock: None,
            history: None,
            assets: assets.into_iter().collect(),
            proposals,
            ephemeral_sample_copy: false,
            load_notes: Vec::new(),
            proposals_segment_missing: false,
        })
    }

    /// 重建会话历史（打开工程 = 恢复 `history.dag`，或新会话的根提交）。
    fn reset_history(&mut self, seed: SessionSeed) -> Result<(), Fault> {
        self.state_revision = self.state_revision.saturating_add(1);
        self.asset_generation = self.asset_generation.saturating_add(1);
        self.graph = undo_session::UndoGraph::default();
        self.proposals = seed.proposals;
        self.sfz_instruments.clear();
        self.sfz_next_id = 1;
        self.embedded_presets.clear();
        self.captured_open_presets.clear();
        self.ara_sessions.clear();
        self.ara_session_bytes.clear();
        self.ara_next_id = 1;
        self.pending_scene_launches.clear();
        self.scene_launches_applied = None;
        self.pdc = None;
        if let Some(engine) = self.engine.as_mut() {
            engine.scene_launches_applied = None;
            engine.pdc_chain_compensation_max = None;
            engine.pdc_compensated_nodes = None;
            engine.pdc_edge_compensation_max = None;
            engine.pdc_unarmed_nodes = None;
            engine.pdc_clamped_frames = None;
            engine.pdc_edge_unarmed_edges = None;
            engine.pdc_edge_clamped_frames = None;
            engine.lane_pdc_unarmed_groups = None;
            engine.lane_pdc_clamped_frames = None;
        }
        self.undo = undo_session::UndoState::new(AGENT_NAME);
        self.session_commits_depth = 0;
        if let Some(history) = seed.history {
            let mut history = history;
            undo_session::repair_active_branch(&mut history);
            self.graph = history.into();
            self.undo
                .align_with(&self.graph, &seed.project)
                .map_err(undo_refusal_to_fault)?;
        } else {
            let now_ms = self.now_ms();
            undo_session::genesis(
                self.graph.make_mut(),
                &mut self.undo,
                now_ms,
                &format!("open {}", seed.path.display()),
            )
            .map_err(undo_refusal_to_fault)?;
        }
        let last_saved_bytes = seed
            .path_is_save_target
            .then(|| std::fs::metadata(&seed.path).ok())
            .flatten()
            .and_then(|meta| usize::try_from(meta.len()).ok());
        let saved_fingerprint = seed
            .path_is_save_target
            .then(|| disk_fingerprint(&seed.path))
            .flatten();
        let protected_source_path = (!seed.path_is_save_target).then(|| seed.path.clone());
        let (_, clip_digest_cache) =
            store::digest_of_project_with_cache(&seed.project, &store::ClipDigestCache::new())?;
        self.active = Some(Active {
            path: seed.path,
            path_is_save_target: seed.path_is_save_target,
            protected_source_path,
            read_only: seed.read_only,
            project: seed.project,
            cached_digest: std::cell::RefCell::new(Some(seed.digest.clone())),
            clip_digest_cache: std::cell::RefCell::new(clip_digest_cache),
            entity_id_index: std::cell::RefCell::new(None),
            saved_digest: seed.digest,
            saved_proposals_digest: self.proposals_segment_digest(),
            saved_open_proposal_ids: self.open_proposal_id_set(),
            verified_asset_hashes: seed.assets.keys().cloned().collect(),
            assets_dirty: false,
            last_saved_bytes,
            disk_fingerprint: saved_fingerprint,
            assets: Arc::new(seed.assets),
            retired_assets: BTreeMap::new(),
            retired_hashes: std::collections::BTreeSet::new(),
            lock: seed.lock,
            ephemeral_sample_copy: seed.ephemeral_sample_copy,
            load_notes: seed.load_notes,
            proposals_segment_missing: seed.proposals_segment_missing,
        });
        self.sync_session();
        Ok(())
    }

    /// 释放当前工程（`yeban_close_project` 的落点）：返回 `(工程路径, 是否持有并释放了排他锁)`。
    fn release(&mut self) -> Option<(PathBuf, bool)> {
        let active = self.active.take()?;
        self.asset_generation = self.asset_generation.saturating_add(1);
        // 提案随工程容器落盘、打开时由 seed 恢复；关闭后内存清单必须清掉，
        // 否则 list_proposals 会返回已关闭工程的陈旧提案并误导 merge/reject
        //（T-FIX-2020332）。未保存就关闭 = 丢弃，与 dirty 丢弃同口径。
        self.proposals.clear();
        self.graph = undo_session::UndoGraph::default();
        self.undo = undo_session::UndoState::new(AGENT_NAME);
        self.session_commits_depth = 0;
        self.pending_scene_launches.clear();
        self.scene_launches_applied = None;
        self.pdc = None;
        if let Some(engine) = self.engine.as_mut() {
            engine.scene_launches_applied = None;
            engine.pdc_chain_compensation_max = None;
            engine.pdc_compensated_nodes = None;
            engine.pdc_edge_compensation_max = None;
            engine.pdc_unarmed_nodes = None;
            engine.pdc_clamped_frames = None;
            engine.pdc_edge_unarmed_edges = None;
            engine.pdc_edge_clamped_frames = None;
            engine.lane_pdc_unarmed_groups = None;
            engine.lane_pdc_clamped_frames = None;
        }
        let held_lock = !active.read_only
            && active.lock.as_ref().is_some_and(|acquired| {
                acquired.guard.mode().is_exclusive() && acquired.guard.owns_lock_file()
            });
        Some((active.path, held_lock))
    }
}

/// `yeban_open_project` 的**已校验**打开请求（[`plan_open`] 的产物）。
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
    pub embedded_presets: Vec<(String, Vec<u8>)>,
    /// 容器里 `proposals.json` 恢复出的未合并提案集（T-FIX-43）；无段 /
    pub proposals: BTreeMap<EntityId, Proposal>,
    /// 容器缺少 proposals.json 但 history 仍有提案分支（ISS-MYA08R8H-3DE82A）。
    pub proposals_segment_missing: bool,
    /// 打开时发现的悬空音频资产哈希（T-FIX-500）：Audio 片段引用的哈希不在
    pub missing_audio_assets: Vec<AssetHash>,
    /// **新建**工程或**内置样本物化**的落盘字节（目标路径不存在时才有值）。
    pub created: Option<CreatedSeed>,
    /// 本次打开的内置样本名（`None` = 普通打开 / `create:true`）。
    pub sample: Option<String>,
    /// 是否 MCP 自动物化的临时样本副本（`sample`-only 打开）。
    pub ephemeral_sample_copy: bool,
    /// 若本次打开执行了旧工程 `Aux -> Aux` 自动迁移，携带迁移报告（REQ-01）。
    pub migration: Option<yeban_model::AuxChainMigrationReport>,
    /// 装载期说明（未知字段、排序归一化等）；打开回执原样暴露为 `warnings`。
    pub load_notes: Vec<String>,
    /// 打开时检测到的用户预制漂移/捕获来源结构化 warnings。
    pub preset_warnings: Vec<Value>,
    /// 打开旧式未内嵌工程时从用户库捕获的 preset_id（apply 披露来源/分叉风险）。
    pub captured_open_presets: Vec<String>,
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
    MergeProposal {
        /// 提案身份（`ProposalRow::id` 的** canonical ULID **原文；解析口径与工具面
        proposal_id: String,
        /// 合并提交信息；`None` ⇒ 与工具面同一缺省口径（见 [`merge_plan`]）。
        commit_message: Option<String>,
    },
    /// **放弃**一条提案（抽屉的「放弃」/ `Esc`）—— `yeban_reject_proposal` 的宿主面。
    RejectProposal {
        /// 提案身份（同上）。
        proposal_id: String,
        /// 拒绝原因；`None` ⇒ 与工具面同一缺省口径（见 [`reject_plan`]）。
        reason: Option<String>,
    },
}

/// 一次 [`HostAction`] 施加后的**结构化读数**。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostOutcome {
    /// **实际**走的步数（撤销可能少于请求值；提交 = 1；采纳 = 真落了提交才 1，
    pub steps: usize,
    /// 施加后已撤销的总步数（会话运行态）。
    pub undone_total: usize,
    /// 被处理的 op 变体名（`Op::name()`，顺序 = 处理顺序）。
    pub op_kinds: Vec<String>,
    /// 施加后**新增**的那条提交身份；撤销 / 重做 / 放弃 / 采纳的幂等命中都是 `None`
    pub commit: Option<EntityId>,
    /// 施加后的**显示态**（模型读数；界面不许自己算）。
    pub display: undo_session::UndoDisplay,
}

/// 一次**宿主保存动作**（[`host_save_project`]）的结构化读数（`ROAD-M4-008` 选项 (a)：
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
    pub durability_warning: Option<String>,
}

/// `ApplyProjectMutation` 的可选提交载荷：有值时走 `undo_session` 提交
/// （可撤销、进提交模型、按批校验），而不是直接覆盖 `active.project`。
#[derive(Debug)]
pub struct ProjectMutationCommit {
    /// 将施加并提交的模型 op 列表。
    pub ops: Vec<Op>,
    /// 提交信息（进历史标签）。
    pub message: String,
}

/// 一次已经校验过的执行计划（**只读计算的产物**）。
#[derive(Debug)]
pub enum Plan {
    /// `yeban_open_project`
    Open(Box<OpenRequest>),
    /// `yeban_open_project` (`migrationDryRun: true`)
    OpenMigrationDryRun {
        /// 目标工程路径。
        path: PathBuf,
        /// 预览的迁移计划。
        plan: yeban_model::AuxChainMigrationPlan,
    },
    /// `yeban_export_diagnostics`
    Diagnostics {
        /// 已校验的输出目录（`plan` 的产物）。
        export: Box<diagnostics::DiagnosticsExport>,
    },
    /// 原地更新活跃工程内存状态（REQ-03/04 工程配置、REQ-10 分轨参考校准、REQ-12 混响湿比标定）。
    ApplyProjectMutation {
        /// 更新后的工程状态。
        project: Box<YebanProjectV1>,
        /// 返回给调用方的结构化回执。
        data: Value,
        /// 可选提交载荷；有值时按模型 op 提交进历史（可撤销），否则直接替换工程状态。
        commit: Option<Box<ProjectMutationCommit>>,
    },
    /// `yeban_save_project`
    Save {
        /// 目标路径。
        path: PathBuf,
        /// 是否**另存为**（`path` 与活跃工程路径不同）。
        save_as: bool,
        /// 将要写出的**容器字节**（`ARCH-SEC-003`；由 `write_project_container` 产出；未变更跳过时为空）。
        bytes: Vec<u8>,
        /// 容器字节长度（跳过打包时回显磁盘/缓存字节数）。
        bytes_len: usize,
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
        embedded: embed_samples::EmbeddedCollection,
        /// 将写进容器的内嵌用户预制数（设计稿 §5 的导出收据）。
        embedded_preset_count: usize,
        /// 内嵌用户预制的字节总数。
        embedded_preset_bytes: usize,
        /// 本次保存是否带出用户预制（`yeban_save_project` 的 `includeUserPresets`，
        include_user_presets: bool,
        /// 将要写出的**未合并提案段**摘要（T-FIX-43）：`apply_save` 落盘成功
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
        include_ops: bool,
        /// 本次提案的 `warnings[]`（**规划期**对模拟施加后的工程求值一次）。
        warnings: Vec<Value>,
        /// [ADR-0029] `arguments.autoMerge`（缺省 `false`）：`true` ⇒ `apply` 在同一把
        auto_merge: bool,
        /// [ADR-0029] `arguments.mergeCommitMessage`：只随 `auto_merge` 生效；
        merge_commit_message: Option<String>,
        /// ⭐ 预制初始 CC 的播种登记（只有 `yeban_apply_preset` 在预制带 `cc`
        sfz_load: Option<Box<sfz::SfzLoad>>,
        /// ⭐ T-FIX-48 后续 ①：本批**新绑上**（或改绑）的采样器在绑定当刻的缺样本预检。
        sampler_warnings: Vec<embed_samples::MissingSample>,
        /// ⭐ 第五份报告 A-3：`yeban_edit_notes` 的 `setParam`（`DeviceParam`）
        param_echoes: Vec<Value>,
        /// ⭐ T-FIX-741：`yeban_edit_notes` 回执的派生读数（`clip` / `placement`）。
        clip_receipt: Option<Value>,
        /// ⭐ T-FIX-654：`yeban_propose_section` 每条生成轨的音源说明
        sound_sources: Option<Value>,
        /// ⭐ T-FIX-563：本次调用经名字/序号解析出的身份回显（`resolvedIds`）。
        resolved_ids: Value,
        /// T-FIX-2020329：纯摆放 move 且 `autoMerge:true` 的固定成本快路径
        /// （跳过全工程克隆/全量校验/全量摘要，回执保持紧凑）。
        fast_placement_move: Option<Box<PlacementMoveFast>>,
        /// ISS-MY88NOJA-AE5998：单写（摆放新增 / 音轨元数据）`autoMerge:true`
        /// 的增量化提交路径（只做前置条件与变更集校验，不克隆/不重扫整个
        /// clip pool、不重算全工程摘要）。
        fast_edit: Option<Box<FastEdit>>,
        /// `yeban_apply_preset` 解析用户预制得到的会话快照；提案/合并成功后
        /// 登记进 `Domain::embedded_presets`，保存不再回读用户库文件。
        preset_snapshot: Option<Box<Preset>>,
        /// `yeban_apply_preset` 的预制实际来源/漂移元数据（响应 `presetSource`）。
        preset_source: Option<Value>,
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
    /// `yeban_render_master`：**已经渲染好**的产物（只差落盘）。
    /// 旧单输出走 `artifact: Some(..)`（逐位兼容）；`outputs[]` 批量走
    /// `artifact: None` + `outputs` 逐项规划结果。
    RenderMaster {
        /// 单输出已编码的容器字节 + 全部实测数字；批量调用为 `None`。
        artifact: Option<Box<render::RenderArtifact>>,
        /// 批量 `outputs[]` 逐项规划结果（空 = 旧单输出路径）。
        outputs: Vec<render::PreparedRenderOutput>,
        /// 批量调用的全局请求回显（单输出为 `None`，由 artifact.request 自含）。
        request: Option<Box<render::RenderRequest>>,
        /// 是否允许覆盖已有目标文件（缺省 `false`）。
        overwrite: bool,
    },
    /// `yeban_render_master_start`：已校验的请求（`apply` 才启动后台线程）
    RenderMasterStart {
        /// 与同步工具同一份校验产物。
        request: Box<render::RenderRequest>,
        /// 启动时即可见的逐轨贡献成本。
        contributions: render_task::ContributionsPlan,
        /// 是否允许覆盖已有目标文件（缺省 `false`）。
        overwrite: bool,
    },
    /// `yeban_render_master_status`：按 `renderId` 读任务状态（只读）
    RenderMasterStatus {
        /// 已解析且确认存在的任务身份。
        render_id: String,
        /// 是否回传完整 `result`（缺省 false：`done` 回执将 `result` 瘦身为摘要）
        include_result: bool,
    },
    /// `yeban_render_master_cancel`：取消排队中的异步渲染任务
    RenderMasterCancel {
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
    LaunchScene {
        /// 已经解析好的请求（字段与 `EngineRuntime::queue_scene_launch` 一一对应）。
        request: scene_launch::SceneLaunchRequest,
        /// `dryRun` 预览 / 成功响应共用的场景读数。
        data: Value,
    },
    /// `yeban_list_proposals`（**只读**）：当前**未合并**的提案清单 `[#176]`。
    ListProposals {
        /// 已经组装好的清单（`proposals` / `openCount`（全部未合并）/ `filteredCount`
        /// （本次返回）/ `kindFilter` / `totalCount`（全部记录）/ `mergeTool` / `note`）。
        data: Value,
    },
    /// `yeban_audition_proposal`：对未合并提案做 dryRun 试听渲染（可选落盘，免 base64 膨胀）。
    AuditionProposal {
        /// 已经组装好的试听回执（renderer / sha256 / frames / truePeakDbtp / 可选 wavBase64）。
        data: Value,
        /// 可选落盘目标 `(path, wav_bytes, overwrite)`。
        output: Option<(PathBuf, Vec<u8>, bool)>,
    },
    /// `yeban_list_instruments`（**只读**，审计 `N13`）：会话 SFZ registry 的枚举。
    ListInstruments {
        /// 已经组装好的清单（`instruments` / `count` / `note`）。
        data: Value,
    },
    /// `yeban_save_preset`：把当前轨状态另存为一份用户预制（设计稿 §2.4）。
    SavePreset {
        /// 已校验的预制（`plan` 的产物）。`Box` 是刻意的：`Preset` 含多个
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
    ExportMidi {
        /// 规划的产物（SMF 字节 + 计数 + SHA-256 + 可选落盘目标）。
        export: Box<export_midi::MidiExportArtifact>,
        /// 可选落盘目标（已过 `guard_output_path` 预检）。
        path: Option<PathBuf>,
        /// 是否允许覆盖已有目标文件（缺省 `false`）。
        overwrite: bool,
    },
    /// `yeban_export_musicxml`：已经编好的 MusicXML 文本 + 全部实测读数。
    ExportMusicxml {
        /// 规划的产物（MusicXML 文本 + 计数 + SHA-256 + 可选落盘目标）。
        export: Box<export_musicxml::MusicXmlExportArtifact>,
        /// 可选落盘目标（已过 `guard_output_path` 预检）。
        path: Option<PathBuf>,
        /// 是否允许覆盖已有目标文件（缺省 `false`）。
        overwrite: bool,
    },
    /// `yeban_export_musicxml` 的 cue-sheet 形态（`format=cueSheetText|CueSheetCsv`）。
    ExportCueSheet {
        /// 规划好的 cue-sheet 文本产物。
        export: Box<cue_sheet::CueSheetArtifact>,
        /// 可选落盘目标。
        path: Option<PathBuf>,
        /// 是否允许覆盖已有目标。
        overwrite: bool,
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
        /// 是否允许覆盖已有目标文件（缺省 `false`）。
        overwrite: bool,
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
    MidiInputProbe {
        /// 已经收完并算好的读数（`apply` 原样回传，一位都不改）。
        report: Box<midi_input::ProbeReport>,
    },
    /// `synthesize_singing`（伶人 SVS 提交）：提交回执（或 `dryRun` 预览）。
    SvsSubmit {
        /// 提交回执 `{jobId, status, partsTotal, takesTotal, serviceUrl}`
        data: Value,
    },
    /// `svs_job`（状态 / 回执）：只读读数，`plan` 里已取好，`apply` 原样回传。
    SvsJob {
        /// 状态摘要 `{jobId, status, partsTotal, takesTotal, partsCompleted,
        data: Value,
    },
    /// `svs_job`（`want=audio`）：取回 wav；`trackId` 给定时落轨。
    SvsAudio {
        /// 只读规划的产物（`import_audio::plan` 的同一产物；落轨时才有）。
        import: Option<Box<import_audio::AudioImport>>,
        /// SVS 侧报告（任务 / part / 遍 / 模型 / 放置语义 / 暂存路径）。
        report: Value,
    },
    /// `get_song_overview`（**只读**）：整曲多层总览图（设计稿 §8，Phase 1）。
    SongOverview {
        /// 已经组装好的总览（`schema_version` / `song_meta` /
        data: Value,
    },
    /// `yeban_correct_pitch`（OTCP 音高校正提交，`ADR-0070`）：提交回执
    OtcpSubmit {
        /// 提交回执 `{jobId, status: "running", dryRun, server, notesBefore, receiptPath}`
        data: Value,
    },
    /// `yeban_correct_pitch_job`（状态 / 交付）：只读读数（`plan` 里已取好，
    OtcpJob {
        /// 状态数据 `{jobId, status, dryRun, contentId, notesBefore, notesAfter,
        data: Value,
    },
    /// `yeban_correct_pitch_notes`（**只读**）：某片段最近一次校正的检测音符表。
    OtcpNotes {
        /// 音符表 `{jobId, contentId, tuningHz, totalCount, notes}`。
        data: Value,
    },
    /// `yeban_correct_pitch_job`（`succeeded` 且未交付）：交付一次校正。
    OtcpDeliver {
        /// 待创建的提案（与 `Plan::Propose` 的 `draft` 同一款）。
        draft: Box<ProposalDraft>,
        /// 响应是否回传完整 op 载荷（本变体恒为 `false`，字段只为与
        include_ops: bool,
        /// 本次提案的 `warnings[]`（恒为空 —— 见 `otcp::plan_succeeded_job`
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
    CompareSongSnapshots {
        /// 已经组装好的 Diff（`schema_version` / `snapshot_a` /
        data: Value,
    },
    /// `yeban_auto_align_tracks`（自动相位对齐，手动层第二层）：测量结果 +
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
    /// `yeban_cleanup_unused_assets`（2016847）
    CleanupUnusedAssets {
        /// 显式确认（缺省 `false` 只列清单，不删）。
        confirm: bool,
        /// 规划时算出的未引用清单。
        items: Vec<yeban_model::asset_audit::UnreferencedAsset>,
    },
    /// `slice_audio` / `polish_vocal` / `audio_to_midi`（T-FIX-2019866）：
    /// 文件面三工具，计算在 `plan` 完成，`apply` 只落盘（转 MIDI 只回数据）。
    SampleEdit(Box<sample_edit::SampleEditPlan>),
    /// **宿主动作**（形态 A 的 GUI 经唯一可变权威写入；`ROAD-M4-008` 选项 (a) 第二片）。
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
            Self::ApplyProjectMutation { .. } => "apply_project_mutation",
            Self::Propose { .. } => "propose",
            Self::Merge { .. } => "merge",
            Self::Reject { .. } => "reject",
            Self::RenderMaster { .. } => "render",
            Self::RenderMasterStart { .. } => "render_start",
            Self::RenderMasterStatus { .. } => "render_status",
            Self::RenderMasterCancel { .. } => "render_cancel",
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
            Self::ExportCueSheet { .. } => "export_musicxml",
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
            Self::CleanupUnusedAssets { .. } => "cleanup_unused_assets",
            Self::SampleEdit(plan) => plan.op(),
            Self::OpenMigrationDryRun { .. } => "open_migration_dry_run",
            Self::Host(_) => "host_action",
        }
    }

    /// 该计划会向提交图谱添加的提交数（`dryRun` 的"提交数不变"判据用它预测）。
    #[must_use]
    pub fn commit_delta(&self) -> usize {
        match self {
            Self::Propose { auto_merge, .. } => {
                if *auto_merge {
                    2
                } else {
                    1
                }
            }
            Self::Merge { .. } | Self::OtcpDeliver { .. } => 1,
            // T-FIX-2021326: a commit-carrying project mutation (genre
            // recipe apply) adds one commit; preview must predict it.
            Self::ApplyProjectMutation { commit, .. } => usize::from(commit.is_some()),
            Self::PhaseAlignAuto { draft, .. } => usize::from(draft.is_some()),
            Self::EditAutomation { edit } => usize::from(!edit.writes.is_empty()),
            Self::ImportAudio { import } => usize::from(!import.ops.is_empty()),
            Self::SvsAudio { import, .. } => import
                .as_ref()
                .map_or(0, |import| usize::from(!import.ops.is_empty())),
            Self::ImportMidi(_) => 1,
            Self::ImportMusicxml(_) => 1,
            Self::CleanupUnusedAssets { confirm, items } => {
                usize::from(*confirm && items.iter().any(|item| item.indexed))
            }
            Self::Host(action) => match action {
                HostAction::Commit { ops, .. } => usize::from(!ops.is_empty()),
                HostAction::Undo { .. } | HostAction::Redo { .. } => 0,
                HostAction::MergeProposal { .. } => 1,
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
            | Self::RenderMasterCancel { .. }
            | Self::EngineState { .. }
            | Self::ListProposals { .. }
            | Self::AuditionProposal { .. }
            | Self::ListInstruments { .. }
            | Self::SavePreset { .. }
            | Self::ExportMidi { .. }
            | Self::ExportMusicxml { .. }
            | Self::ExportCueSheet { .. }
            | Self::LoadSfz { .. }
            | Self::RenderSfzWav { .. }
            | Self::SampleEdit(_)
            | Self::AraBind { .. }
            | Self::AraRender { .. }
            | Self::AraUnbind { .. }
            | Self::ExportStems { .. }
            | Self::RecordWav { .. }
            | Self::ExportLogic { .. }
            | Self::ExportAls { .. }
            | Self::MidiInputProbe { .. }
            | Self::SvsSubmit { .. }
            | Self::SvsJob { .. }
            | Self::OtcpSubmit { .. }
            | Self::OtcpJob { .. }
            | Self::OtcpNotes { .. }
            | Self::SongOverview { .. }
            | Self::CompareSongSnapshots { .. }
            | Self::LaunchScene { .. }
            | Self::Undo { .. }
            | Self::OpenMigrationDryRun { .. }
            | Self::Redo { .. } => 0,
        }
    }

    /// 施加后提交图谱里的提交数（`dryRun` 预览的**精确**预测，不是 `+delta` 的近似）。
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
    #[must_use]
    pub fn mutates_project(&self) -> bool {
        match self {
            Self::Open(..) | Self::Close { .. } | Self::Merge { .. } => true,
            Self::Undo { .. } | Self::Redo { .. } => true,
            Self::EditAutomation { edit } => !edit.writes.is_empty(),
            Self::ImportAudio { import } => import.state_changed(),
            Self::SvsAudio { import, .. } => {
                import.as_ref().is_some_and(|import| !import.ops.is_empty())
            }
            Self::ImportMidi(import) => !import.ops.is_empty(),
            Self::ImportMusicxml(import) => !import.ops.is_empty(),
            Self::CleanupUnusedAssets { confirm, items } => *confirm && !items.is_empty(),
            Self::ApplyProjectMutation { .. } => true,
            Self::Propose { auto_merge, .. } => *auto_merge,
            Self::OtcpDeliver { auto_merge, .. } => *auto_merge,
            Self::PhaseAlignAuto {
                draft, auto_merge, ..
            } => draft.is_some() && *auto_merge,
            Self::Host(action) => match action {
                HostAction::Commit { ops, .. } => !ops.is_empty(),
                HostAction::Undo { .. } | HostAction::Redo { .. } => true,
                HostAction::MergeProposal { .. } => true,
                HostAction::RejectProposal { .. } => false,
            },
            Self::Save { .. }
            | Self::Query { .. }
            | Self::Diagnostics { .. }
            | Self::Reject { .. }
            | Self::RenderMaster { .. }
            | Self::RenderMasterStart { .. }
            | Self::RenderMasterStatus { .. }
            | Self::RenderMasterCancel { .. }
            | Self::EngineState { .. }
            | Self::ListProposals { .. }
            | Self::AuditionProposal { .. }
            | Self::ListInstruments { .. }
            | Self::SavePreset { .. }
            | Self::ExportMidi { .. }
            | Self::ExportMusicxml { .. }
            | Self::ExportCueSheet { .. }
            | Self::LoadSfz { .. }
            | Self::RenderSfzWav { .. }
            | Self::SampleEdit(_)
            | Self::AraBind { .. }
            | Self::AraRender { .. }
            | Self::AraUnbind { .. }
            | Self::ExportStems { .. }
            | Self::RecordWav { .. }
            | Self::ExportLogic { .. }
            | Self::ExportAls { .. }
            | Self::MidiInputProbe { .. }
            | Self::LaunchScene { .. }
            | Self::SvsSubmit { .. }
            | Self::SvsJob { .. }
            | Self::OtcpSubmit { .. }
            | Self::OtcpJob { .. }
            | Self::OtcpNotes { .. }
            | Self::SongOverview { .. }
            | Self::OpenMigrationDryRun { .. }
            | Self::CompareSongSnapshots { .. } => false,
        }
    }

    /// 这个计划**是否试图修改工程内容、提交历史或提案队列**（用于 `readOnly` 统一拦截）。
    ///
    /// 注意：刻意**不**拦截 `Open` / `Close` / `Save(save_as: true)` / 只读查询 /
    /// 渲染导出 / `LoadSfz` / `RenderSfzWav`（见 `embedded_sfz_tools::read_only_gates_saving_but_not_the_two_sfz_tools`）。
    #[must_use]
    pub fn mutates_project_state(&self) -> bool {
        match self {
            Self::Propose { .. }
            | Self::Merge { .. }
            | Self::Reject { .. }
            | Self::Undo { .. }
            | Self::Redo { .. }
            | Self::ApplyProjectMutation { .. }
            | Self::OtcpDeliver { .. } => true,
            Self::PhaseAlignAuto { draft, .. } => draft.is_some(),
            Self::EditAutomation { edit } => !edit.writes.is_empty(),
            Self::ImportAudio { import } => import.state_changed(),
            Self::SvsAudio { import, .. } => {
                import.as_ref().is_some_and(|import| !import.ops.is_empty())
            }
            Self::ImportMidi(import) => !import.ops.is_empty(),
            Self::ImportMusicxml(import) => !import.ops.is_empty(),
            Self::CleanupUnusedAssets { confirm, .. } => *confirm,
            Self::Host(action) => match action {
                HostAction::Commit { ops, .. } => !ops.is_empty(),
                HostAction::Undo { .. }
                | HostAction::Redo { .. }
                | HostAction::MergeProposal { .. }
                | HostAction::RejectProposal { .. } => true,
            },
            _ => false,
        }
    }

    /// 这个计划是否改变任何会话级可变状态（用于推进 `Domain::state_revision`）。
    #[must_use]
    fn mutates_session_state(&self) -> bool {
        self.mutates_project()
            || self.mutates_project_state()
            || matches!(
                self,
                Self::Save { .. }
                    | Self::LoadSfz { .. }
                    | Self::AraBind { .. }
                    | Self::AraUnbind { .. }
                    | Self::SavePreset { .. }
            )
    }

    /// 施加后工程的形态（`None` 表示"工程内容不变"）。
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
                for op in &import.ops {
                    op.apply(&mut simulated)
                        .map_err(|failure| error::from_model("音频登记模拟", &failure))?;
                }
                Ok(Some(simulated))
            }
            Self::SvsAudio { import, .. } => {
                let import = some_or_return!(import, Ok(None));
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
            Self::CleanupUnusedAssets { confirm, items } => {
                if !confirm || items.is_empty() {
                    return Ok(None);
                }
                let current = domain.active_project().ok_or_else(no_active_project)?;
                let mut simulated = current.clone();
                for item in items.iter().filter(|item| item.indexed) {
                    if let Some(previous) = simulated.assets.get(&item.hash).cloned() {
                        Op::RemoveAsset {
                            asset_hash: item.hash.clone(),
                            previous_asset: previous,
                        }
                        .apply(&mut simulated)
                        .map_err(|failure| error::from_model("清理未引用资产模拟", &failure))?;
                    }
                }
                Ok(Some(simulated))
            }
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
                HostAction::MergeProposal { proposal_id, .. } => {
                    let (_, snapshot) = proposal_for_host(domain, proposal_id)?;
                    simulate_merge(domain, &snapshot)
                }
                HostAction::RejectProposal { .. } => {
                    require_active(domain)?;
                    Ok(None)
                }
            },
            // Preview simulates the proposal's effect whether or not it
            // auto-merges: projectDigestAfter/projectChanges describe what
            // merging would do (pendingMerge/wouldAutoMerge disclose that
            // it has not landed yet). T-FIX-2020344.
            Self::Propose { draft, .. } => {
                let current = domain.active_project().ok_or_else(no_active_project)?;
                let mut simulated = current.clone();
                Op::Batch {
                    ops: draft.ops.clone(),
                    description: draft.title.clone(),
                }
                .apply(&mut simulated)
                .map_err(|failure| error::from_model("proposal autoMerge preview", &failure))?;
                Ok(Some(simulated))
            }
            // T-FIX-2021326: planned project is the preview truth;
            // returning None made dryRun report projectChanges:false
            // for a mutation that rewrites bpm and adds a track.
            Self::ApplyProjectMutation { project, .. } => Ok(Some((**project).clone())),
            Self::Save { .. }
            | Self::Close { .. }
            | Self::Query { .. }
            | Self::Diagnostics { .. }
            | Self::OtcpDeliver { .. }
            | Self::Reject { .. }
            | Self::RenderMaster { .. }
            | Self::RenderMasterStart { .. }
            | Self::RenderMasterStatus { .. }
            | Self::RenderMasterCancel { .. }
            | Self::EngineState { .. }
            | Self::ListProposals { .. }
            | Self::AuditionProposal { .. }
            | Self::ListInstruments { .. }
            | Self::SavePreset { .. }
            | Self::ExportMidi { .. }
            | Self::ExportMusicxml { .. }
            | Self::ExportCueSheet { .. }
            | Self::LoadSfz { .. }
            | Self::RenderSfzWav { .. }
            | Self::SampleEdit(_)
            | Self::AraBind { .. }
            | Self::AraRender { .. }
            | Self::AraUnbind { .. }
            | Self::ExportStems { .. }
            | Self::RecordWav { .. }
            | Self::ExportLogic { .. }
            | Self::ExportAls { .. }
            | Self::MidiInputProbe { .. }
            | Self::LaunchScene { .. }
            | Self::SongOverview { .. }
            | Self::CompareSongSnapshots { .. }
            | Self::OpenMigrationDryRun { .. }
            | Self::PhaseAlignAuto { .. } => Ok(None),
        }
    }

    /// `dryRun` 的预览载荷（**只读**）。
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
                bytes_len: _,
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
                preview.insert("isDirty".to_owned(), Value::from(domain.is_dirty()));
                preview.insert(
                    "willDiscardUnsavedEdits".to_owned(),
                    Value::from(*discarded_dirty),
                );
                preview.insert(
                    "pendingCount".to_owned(),
                    Value::from(domain.open_proposal_count()),
                );
                if !save_first {
                    let facts = close_discard_facts(domain);
                    preview.insert(
                        "discardedPendingCount".to_owned(),
                        Value::from(facts.discarded_ids.len()),
                    );
                    preview.insert(
                        "preservedPendingCount".to_owned(),
                        Value::from(facts.preserved_count),
                    );
                    preview.insert(
                        "restoredPendingCount".to_owned(),
                        Value::from(facts.restored_ids.len()),
                    );
                    preview.insert(
                        "restoredProposalIds".to_owned(),
                        Value::Array(bounded_proposal_ids(
                            &facts.restored_ids,
                            MAX_DISCLOSED_PROPOSALS,
                        )),
                    );
                    preview.insert(
                        "restoredProposalIdsTruncated".to_owned(),
                        Value::from(facts.restored_ids.len() > MAX_DISCLOSED_PROPOSALS),
                    );
                }
                if *discarded_dirty {
                    preview.insert(
                        "warning".to_owned(),
                        Value::from(discard_warning_text(domain, true)),
                    );
                }
                // T-FIX-2020657 (ISS-MYA75F3N-5FA926): the dryRun close
                // preview must disclose in-flight async renders exactly
                // like the real close receipt; previewing a close that
                // silently leaves a render writing a large file after
                // close is the same silent side effect.
                let mut preview_value = Value::Object(preview.clone());
                attach_pending_renders(&mut preview_value, domain, RenderDisclosure::Close, true);
                if let Value::Object(map) = preview_value {
                    preview = map;
                }
            }
            Self::Diagnostics { export } => {
                preview.insert("readOnly".to_owned(), Value::from(true));
                preview.insert(
                    "outDir".to_owned(),
                    export
                        .out_dir
                        .as_ref()
                        .map_or(Value::Null, |p| Value::from(p.display().to_string())),
                );
                preview.insert(
                    "includeProject".to_owned(),
                    Value::from(export.include_project),
                );
            }
            Self::ApplyProjectMutation { data, .. } => {
                preview.insert("result".to_owned(), data.clone());
            }
            Self::Query { data } => {
                preview.insert("readOnly".to_owned(), Value::from(true));
                let result = if data.get("project").is_some() || data.get("entities").is_some() {
                    serde_json::json!({
                        "project": data.get("project").cloned().unwrap_or(Value::Null),
                        "page": data.get("page").cloned().unwrap_or(Value::Null),
                        "entityCount": data
                            .get("entities")
                            .and_then(Value::as_array)
                            .map_or(0, Vec::len),
                    })
                } else {
                    data.clone()
                };
                preview.insert("result".to_owned(), result);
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
                preset_source,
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
                insert_bounded_resolved_params(&mut preview, param_echoes);
                if let Some(receipt) = clip_receipt
                    && let Some(receipt) = receipt.as_object()
                {
                    for (key, value) in receipt {
                        preview.insert(key.clone(), value.clone());
                    }
                }
                insert_removed_routing_edges(&mut preview, draft.ops.iter());
                if *include_ops {
                    preview.insert("ops".to_owned(), draft_ops_value(draft));
                }
                preview.insert(
                    "willCreate".to_owned(),
                    section_build::summarize_ops(&draft.ops),
                );
                preview.insert("pendingMerge".to_owned(), Value::from(true));
                preview.insert("mergeTool".to_owned(), Value::from("yeban_merge_proposal"));
                preview.insert("resolvedIds".to_owned(), resolved_ids.clone());
                if let Some(source) = preset_source {
                    preview.insert("presetSource".to_owned(), source.clone());
                }
                preview.insert(
                    "nextStep".to_owned(),
                    next_step_for_preview(domain.locale(), *auto_merge),
                );
                preview.insert("warnings".to_owned(), Value::Array(warnings.clone()));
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
                if let Some(sources) = sound_sources {
                    preview.insert("soundSources".to_owned(), sources.clone());
                }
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
                preview.insert("nextStep".to_owned(), next_step_for_merge_preview());
                // T-FIX-2021411 (ISS-MYCNAUQ9-725953): the merge dryRun
                // must not read clean when merging would create a
                // duplicate section name (the mainline took the pending
                // proposal's section name after it was created). Mirror
                // the real merge: rebase onto the current mainline,
                // apply to a clone, and disclose sameNameSection before
                // the duplicate exists instead of only after merging.
                if let Some(current) = domain.active_project() {
                    let base_moved = proposal_base_moved(domain, snapshot);
                    let outcome = proposal_rebase::rebase_merge_ops(current, snapshot, base_moved);
                    let mut warnings = outcome.warnings;
                    if let Some(detail) = outcome.conflict {
                        warnings.push(detail);
                    } else {
                        let mut after = current.clone();
                        if (Op::Batch {
                            ops: outcome.ops.clone(),
                            description: "merge preview".to_owned(),
                        })
                        .apply(&mut after)
                        .is_ok()
                        {
                            warnings.extend(same_name_section_warnings(&after, &outcome.ops));
                        }
                    }
                    if !warnings.is_empty() {
                        preview.insert("warnings".to_owned(), Value::Array(warnings));
                    }
                }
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
                if let Value::Object(details) = load.preview() {
                    preview.extend(details);
                }
            }
            Self::RenderSfzWav { artifact } => {
                if let Value::Object(details) = artifact.preview() {
                    preview.extend(details);
                }
            }
            Self::ExportStems { batch } => {
                if let Value::Object(details) = batch.preview() {
                    preview.extend(details);
                }
            }
            Self::RecordWav { artifact, .. } => {
                if let Value::Object(details) = artifact.preview() {
                    preview.extend(details);
                }
            }
            Self::ExportLogic { artifact } => {
                if let Value::Object(details) = artifact.preview() {
                    preview.extend(details);
                }
            }
            Self::ExportAls { artifact } => {
                if let Value::Object(details) = artifact.preview() {
                    preview.extend(details);
                }
            }
            Self::RenderMaster {
                artifact,
                outputs,
                request,
                ..
            } => {
                if let Some(artifact) = artifact {
                    if let Value::Object(details) = artifact.preview() {
                        preview.extend(details);
                    }
                } else {
                    preview.insert("batch".to_owned(), Value::from(true));
                    preview.insert("dryRun".to_owned(), Value::from(true));
                    let entries = render_batch_preview_entries(outputs.iter());
                    let summary = render_batch_summary(&entries);
                    preview.insert("ok".to_owned(), summary["ok"].clone());
                    // T-FIX-2021318 / ISS-MYCCL21W-C99D58: the batch preview
                    // mirrors the real apply receipt (partial /
                    // failedIndexes / reason / wouldApply) so a dryRun
                    // with failed items cannot read as plain success.
                    let succeeded = summary["succeeded"].as_u64().unwrap_or(0);
                    let failed = summary["failed"].as_u64().unwrap_or(0);
                    preview.insert(
                        "partial".to_owned(),
                        Value::from(succeeded > 0 && failed > 0),
                    );
                    preview.insert("wouldApply".to_owned(), Value::from(succeeded > 0));
                    if failed > 0 {
                        let failed_indexes: Vec<Value> = entries
                            .iter()
                            .filter(|entry| {
                                entry.get("success").and_then(Value::as_bool) != Some(true)
                            })
                            .filter_map(|entry| entry.get("index").and_then(Value::as_u64))
                            .map(Value::from)
                            .collect();
                        preview.insert("reason".to_owned(), Value::from("renderOutputsFailed"));
                        preview.insert("failedIndexes".to_owned(), Value::Array(failed_indexes));
                    }
                    preview.insert(
                        "request".to_owned(),
                        request.as_ref().map_or(Value::Null, |req| req.to_value()),
                    );
                    preview.insert("batchSummary".to_owned(), summary);
                    preview.insert("outputs".to_owned(), Value::Array(entries));
                }
            }
            Self::RenderMasterStart {
                request,
                contributions,
                ..
            } => {
                preview.insert("request".to_owned(), request.to_value());
                if let Some(warning) = render::threads_clamped_warning(request) {
                    preview.insert("warnings".to_owned(), Value::Array(vec![warning]));
                }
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
            Self::RenderMasterStatus {
                render_id,
                include_result,
            } => {
                if let Some(record) = domain.render_tasks.get(render_id) {
                    let mut snapshot = render_task::lock(&record).snapshot();
                    if let Value::Object(map) = &mut snapshot {
                        map.insert(
                            "queue".to_owned(),
                            domain.render_tasks.gate().info_for(render_id).to_value(),
                        );
                    }
                    if !include_result
                        && snapshot.get("state").and_then(Value::as_str) == Some("done")
                    {
                        slim_done_result(&mut snapshot);
                    }
                    preview.insert("renderTask".to_owned(), snapshot);
                } else {
                    preview.insert(
                        "renderTask".to_owned(),
                        serde_json::json!({
                            "renderId": render_id,
                            "status": "missing",
                        }),
                    );
                }
            }
            Self::RenderMasterCancel { render_id } => {
                preview.insert("renderId".to_owned(), Value::from(render_id.clone()));
                preview.insert("wouldCancelQueuedRender".to_owned(), Value::from(true));
                preview.insert(
                    "note".to_owned(),
                    Value::from(
                        "dryRun validates only; cancellation is accepted only while the task is \
                         still phase=queued, then state/phase become cancelled and no file is written.",
                    ),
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
                let will_undo = (*steps).min(*undoable);
                preview.insert("willUndoSteps".to_owned(), Value::from(will_undo));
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
                    Value::from(domain.undo_state().undone() + will_undo),
                );
                let pruned_total = domain.graph().pruned_total();
                preview.insert("clamped".to_owned(), Value::from(*steps > *undoable));
                if *steps > *undoable {
                    let mut warning = serde_json::json!({
                        "code": "undoStepsClamped",
                        "severity": "warning",
                        "blocking": false,
                        "message": format!(
                            "dryRun 预览：请求撤销 {steps} 步，但可用历史只有 {undoable} 步，实际将撤销 {will_undo} 步"
                        ),
                        "requestedSteps": *steps,
                        "appliedSteps": will_undo,
                        "undoableSteps": *undoable,
                    });
                    if pruned_total > 0 {
                        preview.insert("historyPruned".to_owned(), Value::from(true));
                        preview.insert("prunedTotal".to_owned(), Value::from(pruned_total));
                        warning["historyPruned"] = Value::from(true);
                        warning["prunedTotal"] = Value::from(pruned_total);
                        warning["message"] = Value::from(format!(
                            "dryRun 预览：历史已按提交上限裁剪（累计裁剪 {pruned_total} 条提交），仅保留最近 {undoable} 步可撤销；请求 {steps} 步将夹取为 {will_undo} 步，更早步骤不可恢复"
                        ));
                    }
                    preview.insert("warnings".to_owned(), Value::Array(vec![warning]));
                }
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
            Self::EditAutomation { edit } => {
                let data = edit.data()?;
                if let Value::Object(fields) = data {
                    preview.extend(fields);
                }
                preview.insert(
                    "wouldApply".to_owned(),
                    Value::from(!edit.writes.is_empty()),
                );
            }
            Self::EngineState { data } => {
                if let Value::Object(fields) = data.clone() {
                    preview.extend(fields);
                }
                preview.insert("readOnly".to_owned(), Value::from(true));
                preview.insert("result".to_owned(), data.clone());
            }
            Self::LaunchScene { data, .. } => {
                if let Value::Object(fields) = data.clone() {
                    preview.extend(fields);
                }
                preview.insert("wouldQueue".to_owned(), Value::from(true));
                preview.insert("engineAction".to_owned(), Value::from(true));
            }
            Self::ListProposals { data }
            | Self::ListInstruments { data }
            | Self::AuditionProposal { data, .. } => {
                if let Value::Object(fields) = data.clone() {
                    preview.extend(fields);
                }
                preview.insert("readOnly".to_owned(), Value::from(true));
                preview.insert("result".to_owned(), data.clone());
            }
            Self::ImportAudio { import } => {
                let data = import.data(true)?;
                if let Value::Object(fields) = data {
                    preview.extend(fields);
                }
                preview.insert("wouldApply".to_owned(), Value::from(import.state_changed()));
            }
            Self::MidiInputProbe { report } => {
                if let Value::Object(fields) = report.data() {
                    preview.extend(fields);
                }
            }
            Self::ExportMidi { export, .. } => {
                let data = export.data();
                if let Value::Object(fields) = data.clone() {
                    preview.extend(fields);
                }
                preview.insert("result".to_owned(), data);
            }
            Self::ExportMusicxml { export, .. } => {
                let data = export.data();
                if let Value::Object(fields) = data.clone() {
                    preview.extend(fields);
                }
                preview.insert("result".to_owned(), data);
            }
            Self::ExportCueSheet { export, .. } => {
                let data = export.data();
                if let Value::Object(fields) = data.clone() {
                    preview.extend(fields);
                }
                preview.insert("result".to_owned(), data);
            }
            Self::ImportMidi(import) => {
                let data = import_midi::describe(import);
                if let Value::Object(fields) = data {
                    preview.extend(fields);
                }
                preview.insert("wouldApply".to_owned(), Value::from(true));
            }
            Self::ImportMusicxml(import) => {
                let data = import_musicxml::describe(import);
                if let Value::Object(fields) = data {
                    preview.extend(fields);
                }
                preview.insert("wouldApply".to_owned(), Value::from(true));
            }
            Self::OtcpSubmit { data } | Self::OtcpJob { data } | Self::OtcpNotes { data } => {
                if let Value::Object(fields) = data.clone() {
                    preview.extend(fields);
                }
                if !matches!(self, Self::OtcpSubmit { .. }) {
                    preview.insert("readOnly".to_owned(), Value::from(true));
                    preview.insert("result".to_owned(), data.clone());
                }
            }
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
            Self::SvsSubmit { data } => {
                if let Value::Object(fields) = data.clone() {
                    preview.extend(fields);
                }
            }
            Self::SvsJob { data } => {
                if let Value::Object(fields) = data.clone() {
                    preview.extend(fields);
                }
                preview.insert("readOnly".to_owned(), Value::from(true));
                preview.insert("result".to_owned(), data.clone());
            }
            Self::SongOverview { data } => {
                if let Value::Object(fields) = data.clone() {
                    preview.extend(fields);
                }
                preview.insert("readOnly".to_owned(), Value::from(true));
                preview.insert("result".to_owned(), data.clone());
            }
            Self::CompareSongSnapshots { data } => {
                if let Value::Object(fields) = data.clone() {
                    preview.extend(fields);
                }
                preview.insert("readOnly".to_owned(), Value::from(true));
                preview.insert("result".to_owned(), data.clone());
            }
            Self::PhaseAlignAuto {
                data,
                draft,
                include_ops,
                warnings,
                auto_merge,
                ..
            } => {
                if let Value::Object(fields) = data.clone() {
                    preview.extend(fields);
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
            Self::SvsAudio { import, report } => {
                if let Value::Object(fields) = report.clone() {
                    preview.extend(fields);
                }
                if let Some(import) = import {
                    let data = import.data(true)?;
                    if let Value::Object(fields) = data {
                        preview.extend(fields);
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
            Self::SampleEdit(plan) => {
                if let Value::Object(details) = plan.preview() {
                    preview.extend(details);
                }
            }
            Self::CleanupUnusedAssets { confirm, items } => {
                preview.insert("confirm".to_owned(), Value::from(*confirm));
                // 只列清单 / 空池 confirm 都是空操作：dryRun 预览不得
                // 报 wouldChangeState:true（ISS-MYABIZF2-F25B8C 附带项）。
                let would_apply = *confirm && !items.is_empty();
                preview.insert("wouldApply".to_owned(), Value::from(would_apply));
                preview.insert("readOnly".to_owned(), Value::from(!would_apply));
                preview.insert(
                    "unreferencedAssets".to_owned(),
                    cleanup_assets::readout_value(items),
                );
            }
            Self::OpenMigrationDryRun { .. } => {}
            Self::Host(_) => {}
        }

        let before = domain.project_digest();
        let after = self.project_after(domain)?;
        // ISS-MYCD0C6R-4A1418: 预览须与真实调用一致披露兄弟冲突。
        // `after` 即模拟合并后的工程（Propose/Merge 由 project_after
        // 施加）；Otcp/PhaseAlign 的 project_after 为 None，单独模拟
        // draft。无兄弟提案时不做任何额外克隆/探测。
        let preview_warning = if domain.open_proposals().is_empty() {
            None
        } else {
            match self {
                Self::Propose { auto_merge, .. } => after.as_ref().and_then(|simulated| {
                    let hint = if *auto_merge {
                        Msg::PendingSiblingMainlineEditConflictHint
                    } else {
                        Msg::PendingSiblingNewConflictHint
                    };
                    preview_sibling_conflict_warning(
                        domain,
                        simulated,
                        None,
                        *auto_merge,
                        &domain.locale().render(hint, &[]),
                    )
                }),
                Self::OtcpDeliver {
                    draft, auto_merge, ..
                }
                | Self::PhaseAlignAuto {
                    draft: Some(draft),
                    auto_merge,
                    ..
                } => domain.active_project().and_then(|current| {
                    let mut simulated = current.clone();
                    Op::Batch {
                        ops: draft.ops.clone(),
                        description: draft.title.clone(),
                    }
                    .apply(&mut simulated)
                    .ok()?;
                    let hint = if *auto_merge {
                        Msg::PendingSiblingMainlineEditConflictHint
                    } else {
                        Msg::PendingSiblingNewConflictHint
                    };
                    preview_sibling_conflict_warning(
                        domain,
                        &simulated,
                        None,
                        *auto_merge,
                        &domain.locale().render(hint, &[]),
                    )
                }),
                Self::Merge { snapshot, .. } => {
                    if snapshot.status == ProposalStatus::Rejected {
                        None
                    } else {
                        let already_merged = snapshot.status == ProposalStatus::Merged;
                        let hint = if already_merged {
                            Msg::PendingSiblingMergedThisConflictHint
                        } else {
                            Msg::PendingSiblingMergeOtherConflictHint
                        };
                        after
                            .as_ref()
                            .or_else(|| domain.active_project())
                            .and_then(|simulated| {
                                preview_sibling_conflict_warning(
                                    domain,
                                    simulated,
                                    Some(snapshot.id),
                                    !already_merged,
                                    &domain.locale().render(hint, &[]),
                                )
                            })
                    }
                }
                _ => None,
            }
        };
        if let Some(warning) = preview_warning {
            match preview.get_mut("warnings") {
                Some(Value::Array(warnings)) => warnings.push(warning),
                _ => {
                    preview.insert("warnings".to_owned(), Value::Array(vec![warning]));
                }
            }
        } else if matches!(self, Self::Merge { .. }) {
            // 真实 merge 回执恒带 warnings[]，预览同形（无冲突即空表）。
            preview
                .entry("warnings".to_owned())
                .or_insert_with(|| Value::Array(Vec::new()));
        }
        let after_digest = match &after {
            Some(project) => Some(store::digest_of_project(project)?),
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
            Value::from(match (&before, &after_digest) {
                (Some(b), Some(a)) => a != b,
                _ => after.is_some(),
            }),
        );
        preview.insert(
            "commitCountBefore".to_owned(),
            Value::from(domain.commit_count()),
        );
        preview.insert(
            "commitCountAfter".to_owned(),
            Value::from(self.planned_commit_count(domain)),
        );
        preview
            .entry("wouldApply".to_owned())
            .or_insert(Value::from(true));
        Ok(Value::Object(preview))
    }
}

/// `NO_ACTIVE_PROJECT` 的简写。
fn no_active_project() -> Fault {
    Fault::no_active_project("当前没有活跃工程")
}

/// [`UndoRefusal`] → 契约错误码的**唯一**映射 [ADR-0001 **D25**：联集 20 值，不发明新码]。
fn undo_refusal_to_fault(refusal: UndoRefusal) -> Fault {
    match refusal {
        UndoRefusal::NoHistory { undoable } => {
            fault_json!(index_out_of_bounds, "没有可撤销的历史", "undoable": undoable, "reason": "no-history")
        }
        UndoRefusal::HistoryDepthExhausted {
            undoable,
            requested,
            pruned_total,
        } => {
            fault_json!(
                index_out_of_bounds,
                format!(
                    "撤销历史深度耗尽：历史已按提交上限裁剪（累计裁剪 {pruned_total} 条提交），当前可撤销 {undoable} 步，本次请求 {requested} 步；工程未改动（不是冲突，不是工程损坏）"
                ),
                "reason": "undoDepthExhausted",
                "historyDepthExhausted": true,
                "historyPruned": true,
                "undoable": undoable,
                "requested": requested,
                "prunedTotal": pruned_total,
                "stateChanged": false,
                "hint": "历史仅保留最近提交；更早的步骤已被裁剪且不可恢复。请核对当前工程状态后继续编辑，不要原样重试撤销"
            )
        }
        UndoRefusal::NoRedo => {
            fault_json!(index_out_of_bounds, "没有可重做的步骤", "redoable": 0, "reason": "no-redo")
        }
        UndoRefusal::NoBranch { branch } => {
            fault_json!(conflict, format!("提交图谱里没有分支 `{branch}`"), "branch": branch)
        }
        UndoRefusal::NotAtCommitBoundary { undone } => {
            fault_json!(conflict, format!("撤销位置 {undone} 不落在提交边界上"), "undone": undone)
        }
        UndoRefusal::Model { detail } => {
            fault_json!(conflict, format!("模型层拒绝: {detail}"), "model": detail)
        }
        UndoRefusal::RolledBack {
            action,
            applied,
            failed_at,
            detail,
        } => {
            fault_json!(conflict, format!("{action}第 {failed_at} 步失败，已回滚整批（工程与游标回到批前）"), "reason": "rolledBack",
                "action": action,
                "applied": applied,
                "failedAt": failed_at,
                "detail": detail,)
        }
        UndoRefusal::StateMismatch { op, hint } => {
            fault_json!(conflict, format!("重做栈与当前工程不一致（`{op}`)"), "reason": "cursorProjectMismatch",
                "op": op,
                "hint": hint,)
        }
        UndoRefusal::Serialization { detail } => {
            Fault::io_msg(format!("工程容器写出失败: {detail}"))
        }
        UndoRefusal::BatchTooLarge { ops, max } => {
            fault_json!(invalid_param, format!("一次提交 {ops} 条子操作，超过上限 {max}"), "ops": ops,
                "max": max,
                "hint": "请分批提交（每批仍是一步撤销）或缩小选区",)
        }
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

/// 读字符串实参。
fn arg_str<'a>(call: &'a ToolCall, name: &str) -> Option<&'a str> {
    call.arguments.get(name).and_then(Value::as_str)
}

/// 提交信息类字段（`commitMessage` / `mergeCommitMessage` / 拒绝 `reason`）
/// 的**唯一**校验口径（T-68）：给了就必须是非空单行文本——空串/纯空白、
/// 或含控制字符（含 `\n`/`\t`/`\r`/DEL）与零宽/双向不可见格式字符，一律
/// 响亮拒绝，绝不原样落进提交历史（终端/日志注入）。`reason` 与显示名守卫
/// 同口径 `parameterMustBeNonEmpty`，`field` 点名实际参数。缺省（`None`）
/// 由调用方走各自缺省文案，不在此拦。
pub(crate) fn validate_commit_message(
    field: &'static str,
    value: Option<&str>,
) -> Result<(), Fault> {
    let Some(value) = value else {
        return Ok(());
    };
    if !has_visible_base(value) {
        return Err(fault_json!(
            invalid_param,
            format!("`{field}` 必须是非空字符串（空串、纯空白或纯组合标记等无可见基字文本都不允许）"),
            "reason": "parameterMustBeNonEmpty",
            "parameter": field,
            "field": field,
            "expected": "non-empty string",
        ));
    }
    if value.chars().any(is_invisible_or_control) {
        return Err(fault_json!(
            invalid_param,
            format!(
                "`{field}` 不得含控制字符或零宽/双向不可见格式字符（单行文本，含 \\n/\\t/\\r/ESC/NUL 一律拒绝）"
            ),
            "reason": "parameterMustBeNonEmpty",
            "parameter": field,
            "field": field,
            "expected": "single-line string without control/zero-width characters",
        ));
    }
    Ok(())
}

/// `autoMerge` / `mergeCommitMessage` 实参的**唯一**解析与护栏
/// （T-FIX-2021137）：`mergeCommitMessage` 只随 `autoMerge: true` 生效，
/// 无 autoMerge 时给了就响亮拒绝，绝不静默丢弃；给了就再过
/// `validate_commit_message` 的单行文本校验。提案路径与
/// `yeban_auto_align_tracks` 共用同一口径，调用方只拿解析结果。
pub(crate) fn parse_auto_merge_args(call: &ToolCall) -> Result<(bool, Option<String>), Fault> {
    let auto_merge = arg_bool(call, "autoMerge", false);
    let merge_commit_message = arg_str(call, "mergeCommitMessage").map(str::to_owned);
    if merge_commit_message.is_some() && !auto_merge {
        return Err(fault_json!(
            invalid_param,
            "`mergeCommitMessage` 只随 `autoMerge: true` 生效；当前 autoMerge=false，拒绝把该参数静默丢弃",
            "field": "mergeCommitMessage",
            "reason": "mergeCommitMessageRequiresAutoMerge",
            "received": merge_commit_message,
            "hint": "要么同次调用给 `autoMerge: true`，要么去掉 `mergeCommitMessage` 改为稍后调 yeban_merge_proposal 时再给",
        ));
    }
    validate_commit_message("mergeCommitMessage", merge_commit_message.as_deref())?;
    Ok((auto_merge, merge_commit_message))
}

/// 读**可选**字符串实参：键在场但类型不是字符串时**响亮拒绝**，不静默当作缺省。
fn arg_optional_string<'a>(call: &'a ToolCall, name: &str) -> Result<Option<&'a str>, Fault> {
    match call.arguments.get(name) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.as_str())),
        Some(other) => Err(
            fault_json!(invalid_param, format!("`{name}` 必须是字符串"), "reason": "parameterMustBeString",
                "parameter": name,
                "received": other.clone(),),
        ),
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
            Fault::invalid_param_msg(format!("`{name}` 必须是非负整数, 实际收到 {value}"))
        }),
    }
}

/// 读整数实参并给出**真实区间**（下界不为 0 的参数用这条）。
fn arg_u64_in(
    arguments: &Map<String, Value>,
    name: &str,
    min: u64,
    expected: &str,
) -> Result<Option<u64>, Fault> {
    let value = some_or_return!(arguments.get(name), Ok(None));
    match value.as_u64() {
        Some(number) if number >= min => Ok(Some(number)),
        Some(number) => Err(
            fault_json!(invalid_param, format!("`{name}` 必须是 {expected} 的整数, 实际收到 {number}"), "parameter": name, "expected": expected, "received": number),
        ),
        None => Err(
            fault_json!(invalid_param, format!("`{name}` 必须是 {expected} 的整数, 实际收到 {value}"), "parameter": name, "expected": expected, "received": value),
        ),
    }
}

/// 读非负整数数组实参（缺省 `None`）。
fn arg_u64_list(call: &ToolCall, name: &str) -> Result<Option<Vec<u64>>, Fault> {
    match call.arguments.get(name) {
        None => Ok(None),
        Some(Value::Array(items)) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                let value = item.as_u64().ok_or_else(|| {
                    Fault::invalid_param_msg(format!(
                        "`{name}` 的每一项都必须是非负整数, 实际收到 {item}"
                    ))
                })?;
                values.push(value);
            }
            Ok(Some(values))
        }
        Some(value) => Err(Fault::invalid_param_msg(format!(
            "`{name}` 必须是整数数组, 实际收到 {value}"
        ))),
    }
}

/// 读 `EntityId` 数组实参（缺省 `None`；逐项必须是 26 字符 ULID 字符串）。
fn arg_id_list(call: &ToolCall, name: &str) -> Result<Option<Vec<EntityId>>, Fault> {
    use std::str::FromStr as _;
    match call.arguments.get(name) {
        None => Ok(None),
        Some(Value::Array(items)) => {
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                let text = item.as_str().ok_or_else(|| {
                    Fault::invalid_param_msg(format!(
                        "`{name}` 的每一项都必须是 26 字符 ULID 字符串, 实际收到 {item}"
                    ))
                })?;
                ids.push(EntityId::from_str(text).map_err(|error| {
                    Fault::invalid_param_msg(format!(
                        "`{name}` 的第 {} 项不是合法 ULID: {error}",
                        ids.len()
                    ))
                })?);
            }
            Ok(Some(ids))
        }
        Some(value) => Err(Fault::invalid_param_msg(format!(
            "`{name}` 必须是 ULID 字符串数组, 实际收到 {value}"
        ))),
    }
}

/// 读 `EntityId` 实参。
fn arg_id(call: &ToolCall, name: &str) -> Result<EntityId, Fault> {
    let text = arg_str(call, name)
        .ok_or_else(|| Fault::invalid_param_msg(format!("`{name}` 必须是 26 字符 ULID 字符串")))?;
    parse_id(text, name)
}

/// ULID **文本 → 身份**的唯一解析口径（工具面的实参与宿主面带来的字符串共用它）。
fn parse_id(text: &str, name: &str) -> Result<EntityId, Fault> {
    use std::str::FromStr as _;
    EntityId::from_str(text)
        .map_err(|error| Fault::invalid_param_msg(format!("`{name}` 不是合法 ULID: {error}")))
}

/// ⭐ `#177` 坑④：**需要 `clipId` 的形态**缺它时**响亮拒绝**（不是含糊的 ULID 解析失败）。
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
        return Err(fault_json!(invalid_param, format!(
                "`clipId` / `clipName` 是必需的: 这次调用含 {kinds} —— 这些形态/条目**没有自带** \
                 `clipId`, 读顶层 `clipId`（或按名解析的 `clipName`，⭐ T-FIX-563）。\
                 ⭐ `delete` 可在条目里自带 `clipId` 避开本要求（第五份报告 B-4：顶层或条目自带二选一）; \
                 `placement` / `create:true` 仍只读顶层。\
                 不读它的形态 (`addTrack` / 设备 / 路由 / 段落 / 场景 / 资产 / 音轨属性 / 文档级) \
                 可以省略它 (省略 = 占位身份, 给了也接受但忽略)。"
            ), "reason": "clipIdRequired",
                "requiredByKinds": required_by,
                "hint": "给顶层 `clipId` (26 字符 ULID) 或 `clipName`（按名解析）, 或给 `delete` 条目自带 `clipId`, 或改用不读它的形态 (例如 `addTrack`)",));
    }
    arg_id(call, "clipId")
}

/// 取活跃工程，否则 `NO_ACTIVE_PROJECT`。
fn require_active(domain: &Domain) -> Result<&YebanProjectV1, Fault> {
    domain.active_project().ok_or_else(no_active_project)
}

/// 提案基线是否已移动（合并 / 预览 / 列表 / 试听共用同一定义）：
/// 分支头变化，或撤销游标步数偏离创建时记录。undo/redo 只移动游标
/// 不移动分支头，只看头会漏报；只看 `undone > 0` 又会在提案本就
/// 建在撤销态、或保存重开后误报（ISS-MY7O052D-DB6B57）。
fn proposal_base_moved(domain: &Domain, record: &Proposal) -> bool {
    domain.active_head() != Some(record.base_commit)
        || domain.undo_display().undone != record.base_undone
}

/// 合并冲突点名上限（整批 64 条时只列前几条 + 总数，不膨胀错误回执）。
const MAX_CONFLICTING_OPS_DETAIL: usize = 8;

/// 逐条重放提案 op 找出真冲突条目（ISS-MY7TXBMP-4D376C）：整批原子冲突
/// 只报 op 名时调用方要逐轨 diff 才能定位。冲突 op 跳过不施加、继续查
/// 其余独立 op；`SetParam` 点名 track/lane/提案值/当前值，其余 op 至少
/// 给 opIndex + op 名 + 模型错误。返回（前 [`MAX_CONFLICTING_OPS_DETAIL`]
/// 条详情， 冲突总数）。
fn conflicting_ops_detail(current: &YebanProjectV1, ops: &[Op]) -> (Vec<Value>, usize) {
    fn flatten<'a>(ops: &'a [Op], out: &mut Vec<&'a Op>) {
        for op in ops {
            match op {
                Op::Batch { ops, .. } => flatten(ops, out),
                other => out.push(other),
            }
        }
    }
    let mut flat = Vec::new();
    flatten(ops, &mut flat);
    let mut sim = current.clone();
    let mut detail = Vec::new();
    let mut count = 0usize;
    for (index, op) in flat.iter().enumerate() {
        if let Err(failure) = op.apply(&mut sim) {
            count += 1;
            if detail.len() >= MAX_CONFLICTING_OPS_DETAIL {
                continue;
            }
            let mut entry = serde_json::json!({
                "opIndex": index,
                "op": op.name(),
                "error": failure.to_string(),
            });
            if let Op::SetParam {
                target,
                old_val,
                new_val,
            } = op
            {
                let track_id = target.track_id();
                entry["trackId"] = Value::from(track_id.to_canonical_string());
                entry["trackName"] = current
                    .tracks
                    .get(&track_id)
                    .map_or(Value::Null, |track| Value::from(track.name.clone()));
                entry["lane"] = Value::from(proposal::automation_target_lane_name(*target));
                entry["proposalOldValue"] = Value::from(*old_val);
                entry["proposalNewValue"] = Value::from(*new_val);
                entry["currentValue"] = target
                    .static_value(current)
                    .map_or(Value::Null, Value::from);
            }
            detail.push(entry);
        }
    }
    (detail, count)
}

/// 提案真冲突的故障：自带终态引导。原样重放 merge/audition 只会再次
/// 冲突，nextStep 必须指向查状态 + 拒绝重提，绝不回指同一提案重试
/// （T-FIX-2020273 的 nextStep 重放成环）。
fn proposal_conflict_fault(
    proposal_id: EntityId,
    base_moved: bool,
    failure: &yeban_model::ModelError,
    current: &YebanProjectV1,
    ops: &[Op],
    locale: crate::locale::Locale,
) -> Fault {
    let (conflicting_ops, conflicting_op_count) = conflicting_ops_detail(current, ops);
    fault_json!(
        conflict,
        format!("提案无法合并到当前工程: {failure}"),
        "proposalId": proposal_id.to_canonical_string(),
        "baseCommitMoved": base_moved,
        "model": failure.to_string(),
        "reason": "proposalConflict",
        "conflictingOps": conflicting_ops,
        "conflictingOpCount": conflicting_op_count,
        "conflictingOpsTruncated": conflicting_op_count > MAX_CONFLICTING_OPS_DETAIL,
        "hint": "主线已把提案目标改到与提案不同的值（真冲突）：原样重放 merge/audition 只会再次冲突。先用 yeban_list_proposals 核对 conflict/baseCommitMoved，再 yeban_reject_proposal 拒绝该提案并按当前工程状态重新提案；或先撤销造成冲突的主线编辑后重试合并",
        "nextStep": {
            "tool": "yeban_list_proposals",
            "arguments": {},
            "action": locale.render(Msg::MergeConflictNextStep, &[]),
        },
    )
}

/// rebase 判定的合并真冲突：slot 寻址目标已消失/身份未知
/// （ISS-MYA9E3OO-1DBE37，绝不把提案编辑落到现在占据该 slot 的另一台
/// 设备）、合并终态音轨重名（T-FIX-2021344，绝不静默造出重名轨）或
/// 合并终态 placement cue 编号/名称重复（T-FIX-2021236/2021253，绝不
/// 静默造出重复编号/名称）。响亮拒绝，`reason` 取冲突详情的 code；
/// 重名/撞号时顶层同
/// 直接编辑守卫形状点名冲突双方与 opIndex。
fn proposal_rebase_conflict_fault(
    proposal_id: EntityId,
    base_moved: bool,
    detail: &Value,
    locale: crate::locale::Locale,
) -> Fault {
    let reason = detail
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("proposalSlotTargetGone")
        .to_owned();
    if reason == "proposalRoutingEdgeRetargeted" {
        return fault_json!(
            conflict,
            "提案的路由增益目标边已被主线改连到别的端点或类型，拒绝把增益静默落到新边上".to_owned(),
            "proposalId": proposal_id.to_canonical_string(),
            "baseCommitMoved": base_moved,
            "reason": reason,
            "edgeConflict": detail.clone(),
            "hint": "先用 yeban_list_proposals 核对 conflict/baseCommitMoved，再 yeban_reject_proposal 拒绝该提案并按当前路由边重新提案；或先撤销主线改连后重试合并",
            "nextStep": {
                "tool": "yeban_list_proposals",
                "arguments": {},
                "action": "核对该提案的 conflict/baseCommitMoved；确认后 reject 该提案并按当前路由边重新提案，不要原样重试 merge",
            },
        );
    }
    if reason == "duplicateSetTrackNameTarget" {
        return fault_json!(
            conflict,
            "提案对同一音轨改名两次，合并会静默覆盖第一条改名，拒绝合并".to_owned(),
            "proposalId": proposal_id.to_canonical_string(),
            "baseCommitMoved": base_moved,
            "reason": reason,
            "trackId": detail.get("trackId").cloned().unwrap_or(Value::Null),
            "firstOpIndex": detail.get("firstOpIndex").cloned().unwrap_or(Value::Null),
            "opIndex": detail.get("opIndex").cloned().unwrap_or(Value::Null),
            "firstName": detail.get("firstName").cloned().unwrap_or(Value::Null),
            "name": detail.get("name").cloned().unwrap_or(Value::Null),
            "stateChanged": false,
            "conflictDetail": detail.clone(),
            "hint": "先用 yeban_list_proposals 核对 conflict/baseCommitMoved，再 yeban_reject_proposal 拒绝该提案，只保留一条 setTrackName（最终名字）重新提案，不要原样重试 merge",
            "nextStep": {
                "tool": "yeban_list_proposals",
                "arguments": {},
                "action": "核对该提案的 conflict/baseCommitMoved；确认后 reject 该提案并以单条 setTrackName 重新提案",
            },
        );
    }
    if reason == "duplicateTrackName" {
        let name = detail.get("name").cloned().unwrap_or(Value::Null);
        return fault_json!(
            conflict,
            format!(
                "提案合并会造出重名音轨 `{}`，拒绝合并",
                name.as_str().unwrap_or_default()
            ),
            "proposalId": proposal_id.to_canonical_string(),
            "baseCommitMoved": base_moved,
            "reason": reason,
            "name": name,
            "trackId": detail.get("trackId").cloned().unwrap_or(Value::Null),
            "existingTrackId": detail.get("existingTrackId").cloned().unwrap_or(Value::Null),
            "opIndex": detail.get("opIndex").cloned().unwrap_or(Value::Null),
            "conflictDetail": detail.clone(),
            "hint": "先用 yeban_list_proposals 核对 conflict/baseCommitMoved；改掉占用该名字的音轨名后可重试合并，或 yeban_reject_proposal 拒绝该提案并换一个未被占用的名字重新提案，不要原样重试 merge",
            "nextStep": {
                "tool": "yeban_list_proposals",
                "arguments": {},
                "action": locale.render(Msg::MergeNameConflictNextStep, &[]),
            },
        );
    }
    if reason == "duplicatePlacementCueNumber" {
        let number = detail.get("number").cloned().unwrap_or(Value::Null);
        return fault_json!(
            conflict,
            format!(
                "提案合并会造出重复的 placement cue 编号 `{}`，拒绝合并",
                number.as_str().unwrap_or_default()
            ),
            "proposalId": proposal_id.to_canonical_string(),
            "baseCommitMoved": base_moved,
            "reason": reason,
            "number": number,
            "numberKey": detail.get("numberKey").cloned().unwrap_or(Value::Null),
            "placementId": detail.get("placementId").cloned().unwrap_or(Value::Null),
            "conflictingPlacementId": detail.get("conflictingPlacementId").cloned().unwrap_or(Value::Null),
            "existingNumber": detail.get("existingNumber").cloned().unwrap_or(Value::Null),
            "existingName": detail.get("existingName").cloned().unwrap_or(Value::Null),
            "opIndex": detail.get("opIndex").cloned().unwrap_or(Value::Null),
            "conflictDetail": detail.clone(),
            "stateChanged": false,
            "hint": "先用 yeban_list_proposals 核对 conflict/baseCommitMoved；给占用该编号的摆放改号后可重试合并，或 yeban_reject_proposal 拒绝该提案并换一个未被占用的编号重新提案，不要原样重试 merge",
            "nextStep": {
                "tool": "yeban_list_proposals",
                "arguments": {},
                "action": locale.render(Msg::MergeCueConflictNextStep, &[]),
            },
        );
    }
    if reason == "duplicatePlacementCueName" {
        let name = detail.get("name").cloned().unwrap_or(Value::Null);
        return fault_json!(
            conflict,
            format!(
                "提案合并会造出重复的 placement cue 名称 `{}`，拒绝合并",
                name.as_str().unwrap_or_default()
            ),
            "proposalId": proposal_id.to_canonical_string(),
            "baseCommitMoved": base_moved,
            "reason": reason,
            "name": name,
            "nameKey": detail.get("nameKey").cloned().unwrap_or(Value::Null),
            "placementId": detail.get("placementId").cloned().unwrap_or(Value::Null),
            "conflictingPlacementId": detail.get("conflictingPlacementId").cloned().unwrap_or(Value::Null),
            "existingName": detail.get("existingName").cloned().unwrap_or(Value::Null),
            "existingNumber": detail.get("existingNumber").cloned().unwrap_or(Value::Null),
            "proposedName": detail.get("proposedName").cloned().unwrap_or(Value::Null),
            "proposedNumber": detail.get("proposedNumber").cloned().unwrap_or(Value::Null),
            "opIndex": detail.get("opIndex").cloned().unwrap_or(Value::Null),
            "conflictDetail": detail.clone(),
            "stateChanged": false,
            "hint": "先用 yeban_list_proposals 核对 conflict/baseCommitMoved；给占用该名称的摆放改名后可重试合并，或 yeban_reject_proposal 拒绝该提案并换一个未被占用的名称重新提案，不要原样重试 merge",
            "nextStep": {
                "tool": "yeban_list_proposals",
                "arguments": {},
                "action": locale.render(Msg::MergeCueConflictNextStep, &[]),
            },
        );
    }
    fault_json!(
        conflict,
        "提案 slot 寻址的原设备已不在当前设备链上（或身份未知），拒绝静默改指合并".to_owned(),
        "proposalId": proposal_id.to_canonical_string(),
        "baseCommitMoved": base_moved,
        "reason": reason,
        "slotConflict": detail.clone(),
        "hint": "先用 yeban_list_proposals 核对 conflict/baseCommitMoved，再 yeban_reject_proposal 拒绝该提案并按当前设备链重新提案（setParam 优先用 deviceId 稳定寻址）；或先撤销造成设备链变化的主线编辑后重试合并",
        "nextStep": {
            "tool": "yeban_list_proposals",
            "arguments": {},
            "action": locale.render(Msg::MergeDeviceChainConflictNextStep, &[]),
        },
    )
}

/// 合并的**差异预览**本体（克隆体上跑 `Op::apply`，⛔ 不碰真实状态）。
fn simulate_merge(domain: &Domain, snapshot: &Proposal) -> Result<Option<YebanProjectV1>, Fault> {
    if snapshot.status == ProposalStatus::Merged {
        return Ok(None);
    }
    let current = domain.active_project().ok_or_else(no_active_project)?;
    let base_moved = proposal_base_moved(domain, snapshot);
    let outcome = proposal_rebase::rebase_merge_ops(current, snapshot, base_moved);
    if let Some(detail) = &outcome.conflict {
        return Err(proposal_rebase_conflict_fault(
            snapshot.id,
            base_moved,
            detail,
            domain.locale(),
        ));
    }
    let ops = outcome.ops;
    if ops.is_empty() {
        return Ok(None);
    }
    let mut simulated = current.clone();
    Op::Batch {
        ops: ops.clone(),
        description: "dryRun".to_owned(),
    }
    .apply(&mut simulated)
    .map_err(|failure| {
        proposal_conflict_fault(
            snapshot.id,
            base_moved,
            &failure,
            current,
            &ops,
            domain.locale(),
        )
    })?;
    Ok(Some(simulated))
}

/// Wang 2026-11-24 裁决：VST3 只接 GUI、MCP 不接。两个 MCP VST3 工具在此硬禁用：
fn vst3_gui_only_fault(tool: &str) -> Fault {
    fault_json!(invalid_param, format!(
            "MCP 工具 `{tool}` 已按裁决硬禁用：VST3 只接 GUI、MCP 不接；本次调用未扫描、未加载、未改工程"
        ), "reason": "vst3GuiOnly",
            "tool": tool,
            "decision": "Wang 2026-11-24: VST3 GUI-only",)
}

/// 只读规划：参数校验 + 领域合法性校验（`yeban_render_master` 连渲染都在这里做完）。
pub fn plan(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    if let Some((field, placeholder)) = crate::recovery::find_placeholder_argument(&call.arguments)
    {
        return Err(
            fault_json!(invalid_param, format!("参数 `{field}` 仍是占位符 `{placeholder}` —— 拒绝执行，工程和文件一位没动"), "reason": "placeholderArgument",
                "field": field,
                "placeholder": placeholder,
                "hint": "把 nextStep.arguments 中的占位符换成真实值后再调用；不要原样重放。标记了 needsReplacement:true 的 nextStep 不可直接执行。",),
        );
    }
    let planned = match call.tool.name {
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
        "yeban_render_master_cancel" => plan_render_master_cancel(domain, call),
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
        "yeban_list_presets" => plan_list_presets(domain, call),
        "yeban_genre_recipe" => plan_genre_recipe(domain, call),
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
        "compare_song_snapshots" => compare_snapshots::plan_compare_song_snapshots(domain, call),
        "yeban_freeze_track" => plan_freeze_track(domain, call),
        "yeban_unfreeze_track" => plan_unfreeze_track(domain, call),
        "yeban_cleanup_unused_assets" => cleanup_assets::plan(domain, call),
        "yeban_import_beats" => plan_import_beats(domain, call),
        "slice_audio" => sample_edit::plan_slice_audio(call),
        "polish_vocal" => sample_edit::plan_polish_vocal(call),
        "audio_to_midi" => sample_edit::plan_audio_to_midi(call, domain.locale()),
        other => Err(Fault::conflict_msg(format!(
            "未接线到领域实现的工具 `{other}`"
        ))),
    }?;
    if domain.is_read_only() && planned.mutates_project_state() {
        return Err(read_only_project_fault(domain, call.tool.name));
    }
    Ok(planned)
}

/// 撤销 / 重做的 `steps` 实参（缺省 1；`0` 是非法的**显式**取值）。
fn parse_steps(call: &ToolCall) -> Result<usize, Fault> {
    let expected = format!("1..={}", crate::undo_session::MAX_STEPS);
    let raw = arg_u64_in(&call.arguments, "steps", 1, &expected)?.unwrap_or(1);
    usize::try_from(raw)
        .map_err(|_| Fault::invalid_param_msg(format!("`steps` 超出 usize 表示范围: {raw}")))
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
                Fault::invalid_param_msg(format!(
                    "parameter '{key}' is not a valid 26-character ULID: {err}"
                ))
            })?;
            Ok(Some(id))
        }
        Some(_) => Err(Fault::invalid_param_msg(format!(
            "parameter '{key}' must be a string"
        ))),
    }
}

/// 提交记录的人话摘要（用于工具结果的 `commit` 键）。
pub fn commit_summary(commit: &yeban_model::Commit) -> Value {
    serde_json::json!({
        "id": commit.id.to_canonical_string(),
        "branch": commit.branch_id,
        "message": commit.message,
        "labelKey": commit.label_key,
        "labelParams": commit.label_params,
        "parents": commit.parents.iter().map(|p| p.to_canonical_string()).collect::<Vec<_>>(),
        "parentCount": commit.parents.len(),
        "isMerge": commit.parents.len() > 1,
    })
}

/// `yeban_undo` [ADR-0001 **D45**]。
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
const CREATE_ONLY_PARAMS: [&str; 4] =
    ["title", "bpm", project_create::TIME_SIGNATURE_PARAM, "seed"];

/// `yeban_open_project` 的 `sample` 可接受的内置样本名。
const BUILTIN_SAMPLE_NAMES: [&str; 4] = ["default", "filled", "empty", "demo"];

/// 内置样本（**在 MCP 进程内合成**，不读仓库里的文件）。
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
        return Err(
            fault_json!(invalid_param, "`create: true` 与 `sample` 相互矛盾: 一个是新建空工程, 一个是打开内置样本", "reason": "createAndSample", "sample": sample),
        );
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
        return Err(fault_json!(invalid_param, format!(
                "`{}` 只在 `create: true` 时有效 ({context})",
                create_only.join("`, `")
            ), "reason": "createOnlyParameter",
                "parameters": create_only,));
    }
    Ok(())
}

/// 内置样本**未给 `path`** 时的物化落点。
fn default_sample_path(sample: BuiltinSample) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban-mcp-sample-{}-{}.yeban",
        sample.canonical_name(),
        EntityId::new().to_canonical_string()
    ))
}

/// `yeban_open_project` 的内置样本分支：把样本**物化**到一个新的可写容器再打开。
/// 落盘盖章的唯一定义（T-FIX-2020126 F1）：样本副本与新建工程落盘
/// 共用，盘上 `writer_version` 恒为本次构建。
fn stamp_writer_version(project: &mut YebanProjectV1) {
    project.writer_version = yeban_model::project::DEFAULT_WRITER_VERSION.to_owned();
}

fn plan_sample(
    domain: &Domain,
    sample: BuiltinSample,
    requested: &str,
    path: PathBuf,
    ephemeral_sample_copy: bool,
) -> Result<Plan, Fault> {
    if path.symlink_metadata().is_ok() {
        return Err(fault_json!(conflict, format!(
                "目标路径已存在, 拒绝覆盖内置样本副本: {} (要打开它就不要给这个 path)",
                path.display()
            ), "reason": "projectAlreadyExists",
                "path": path.display().to_string(),));
    }
    if domain.active_path().is_some() {
        return Err(fault_json!(conflict, format!(
                "已有另一个活跃工程 `{}`, 请先关闭它",
                domain
                    .active_path()
                    .map_or_else(String::new, |open| open.display().to_string())
            ), "activePath": domain.active_path().map(|open| open.display().to_string())));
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
        .map_err(|error| Fault::io_msg(format!("空图谱序列化失败: {error}")))?;
    // T-FIX-2019933 F1：样本副本落盘即一次保存，盘上 modified_at 盖保存
    // 时刻；会话工程与摘要保持样本原值（同 save_material 口径）。
    let mut stamped = project.clone();
    // T-FIX-2020126 F1：样本副本落盘即保存，writer_version 同盖本次构建。
    stamp_writer_version(&mut stamped);
    if !stamped.record_modification_time(yeban_model::project::now_unix_ms()) {
        eprintln!(
            "warning: system clock unavailable; modified_at_unix_ms kept at {} instead of stamping save time",
            stamped.metadata.modified_at_unix_ms
        );
    }
    let bytes = yeban_model::container::write_project_container(&stamped, &history, &assets)
        .map_err(|error| Fault::io_msg(format!("内置样本的容器写出被拒: {error}")))?;
    let digest = store::digest_of_project(&project)?;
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
        proposals_segment_missing: false,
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
        migration: None,
        load_notes: Vec::new(),
        preset_warnings: Vec::new(),
        captured_open_presets: Vec::new(),
    })))
}

/// 已有另一个活跃工程时的冲突错误（T-78）：披露活跃工程的 dirty 与
/// 未合并提案条数，`nextStep` 显式写 `saveFirst:true` 并说明照做会落盘、
/// 想丢弃须改传 `saveFirst:false`——⛔ 不让照 nextStep 字面执行变成静默保存。
fn another_project_active_fault(domain: &Domain, retry_hint: &str) -> Fault {
    fault_json!(conflict, format!(
        "已有另一个活跃工程 `{}`, 请先关闭它",
        domain
            .active_path()
            .map_or_else(String::new, |open| open.display().to_string())
    ), "reason": "anotherProjectActive",
        "activePath": domain.active_path().map(|open| open.display().to_string()),
        "activeDirty": domain.is_dirty(),
        "activePendingCount": domain.open_proposal_count(),
        "hint": format!("先调用 yeban_close_project 关闭当前活跃工程，{retry_hint}"),
        "nextStep": {
            "tool": "yeban_close_project",
            "arguments": {"saveFirst": true},
            "action": "先关闭当前活跃工程：saveFirst:true 会把未保存编辑与未合并提案全部落盘；\
                       若想丢弃未保存改动，改传 saveFirst:false（回执会逐条披露丢弃/保留的提案）。\
                       关闭后再重试 yeban_open_project"
        })
}

/// `yeban_open_project`。
fn plan_open(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let path_arg = arg_optional_string(call, "path")?.map(PathBuf::from);
    let sample_arg = arg_optional_string(call, "sample")?;
    let read_only = arg_bool(call, "readOnly", false);
    let create = arg_bool(call, "create", false);
    reject_create_and_sample(create, sample_arg)?;
    if create {
        if arg_bool(call, "migrationDryRun", false) || arg_bool(call, "autoMigrate", false) {
            return Err(fault_json!(
                invalid_param,
                "`create: true` 与 `migrationDryRun` / `autoMigrate` 相互矛盾：新建工程没有旧版迁移可做",
                "reason": "migrationModeWithCreate",
                "field": "migrationDryRun",
                "hint": "新建工程去掉 migrationDryRun/autoMigrate；迁移旧工程去掉 create:true",
            ));
        }
        let path = path_arg
            .ok_or_else(|| Fault::invalid_param_msg("`create: true` 需要 `path` 字符串"))?;
        return plan_create(domain, path, read_only, call);
    }
    reject_create_only_arguments(call, "本次不是 create: true")?;
    if let Some(sample_name) = sample_arg {
        let sample = BuiltinSample::resolve(sample_name).ok_or_else(|| {
            fault_json!(invalid_param, format!("未知内置样本 `{sample_name}`"), "reason": "unknownSample",
                    "sample": sample_name,
                    "available": BUILTIN_SAMPLE_NAMES,)
        })?;
        if read_only {
            return Err(
                fault_json!(invalid_param, "内置样本必须打开为**可写副本** (readOnly: true 与之矛盾)", "reason": "sampleIsNotReadOnly", "sample": sample_name),
            );
        }
        let (path, ephemeral_sample_copy) = match path_arg {
            Some(path) => (path, false),
            None => (default_sample_path(sample), true),
        };
        return plan_sample(domain, sample, sample_name, path, ephemeral_sample_copy);
    }
    let auto_migrate = arg_bool(call, "autoMigrate", false);
    let migration_dry_run = arg_bool(call, "migrationDryRun", false);
    let path = path_arg.ok_or_else(|| {
        fault_json!(invalid_param, "打开已有工程需要 `path`; 要打开内置样本请给 `sample`", "reason": "pathOrSampleRequired",
                "availableSamples": BUILTIN_SAMPLE_NAMES,)
    })?;
    let migration_mode = if migration_dry_run {
        store::LoadMigrationMode::DryRun
    } else if auto_migrate {
        store::LoadMigrationMode::AutoMigrate
    } else {
        store::LoadMigrationMode::Strict
    };
    let (mut loaded, migration) = match store::load_project_with_migration(
        &path,
        &yeban_model::container::ContainerLimits::default(),
        migration_mode,
    )? {
        store::LoadMigrationOutcome::DryRunPlan(plan) => {
            return Ok(Plan::OpenMigrationDryRun { path, plan });
        }
        store::LoadMigrationOutcome::Loaded { loaded, migration } => (*loaded, migration),
    };
    let embedded = preset::parse_embedded_presets(&loaded.embedded_presets)?;
    preset::validate_preset_references(&loaded.project, &embedded)?;
    let mut preset_warnings = preset::user_preset_drift_warnings(&loaded.project, &embedded);
    let captured_open_presets = preset::capture_open_user_presets(
        &loaded.project,
        &mut loaded.embedded_presets,
        &embedded,
    )?;
    preset_warnings.extend(preset::captured_from_library_warnings(
        &loaded.project,
        &path,
        &captured_open_presets,
    ));
    let digest = store::digest_of_project(&loaded.project)?;
    let already_open = domain
        .active_path()
        .is_some_and(|open| store::paths_refer_to_same_target(open, &path));
    let conflict_open = domain
        .active_path()
        .is_some_and(|open| !store::paths_refer_to_same_target(open, &path));
    if conflict_open {
        return Err(another_project_active_fault(domain, "再打开目标工程"));
    }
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
        proposals_segment_missing: loaded.proposals_segment_missing,
        missing_audio_assets,
        created: None,
        sample: None,
        ephemeral_sample_copy: false,
        migration,
        load_notes: loaded.load_notes,
        preset_warnings,
        captured_open_presets,
    })))
}

/// `yeban_open_project` 的 **`create: true`** 分支。
fn plan_create(
    domain: &Domain,
    path: PathBuf,
    read_only: bool,
    call: &ToolCall,
) -> Result<Plan, Fault> {
    if read_only {
        return Err(
            fault_json!(invalid_param, "`create: true` 与 `readOnly: true` 相互矛盾: 新建工程必须写盘", "reason": "createIsNotReadOnly"),
        );
    }
    store::guard_project_output(&path)?;
    if path.symlink_metadata().is_ok() {
        let existing = path.display().to_string();
        return Err(fault_json!(conflict, format!(
            "工程已存在, 拒绝新建覆盖: {existing} (要打开它就不要给 `create`)",
        ), "reason": "projectAlreadyExists",
            "path": existing,
            "hint": "去掉 create:true 并保留 path，用 yeban_open_project 打开已有工程",
            "nextStep": {
                "tool": "yeban_open_project",
                "arguments": {"path": path.display().to_string()},
                "action": "去掉 create:true，保留 path 打开已有工程（不会覆盖原文件）"
            }));
    }
    if domain
        .active_path()
        .is_some_and(|open| !store::paths_refer_to_same_target(open, &path))
    {
        return Err(another_project_active_fault(domain, "再新建/打开目标工程"));
    }
    let seed = call.arguments.get("seed");
    if let Some(seed) = seed
        && !seed.is_null()
    {
        let object = seed.as_object().ok_or_else(|| {
            fault_json!(
                invalid_param,
                "`seed` 必须是对象",
                "field": "seed",
                "reason": "seedMustBeObject",
                "received": seed,
            )
        })?;
        let unknown: Vec<&str> = object
            .keys()
            .map(String::as_str)
            .filter(|key| {
                !matches!(
                    *key,
                    "trackCount" | "clipName" | "notes" | "sampler" | "muted" | "enabled"
                )
            })
            .collect();
        if !unknown.is_empty() {
            return Err(fault_json!(
                invalid_param,
                format!("`seed` 含未知子键: {}", unknown.join(", ")),
                "field": "seed",
                "reason": "unknownSeedField",
                "unsupportedFields": unknown,
                "supportedFields": ["trackCount", "clipName", "notes", "sampler", "muted", "enabled"],
            ));
        }
        if let Some(Value::Array(notes)) = object.get("notes") {
            for (index, entry) in notes.iter().enumerate() {
                let Some(note) = entry.as_object() else {
                    continue;
                };
                let bad: Vec<&str> = note
                    .keys()
                    .map(String::as_str)
                    .filter(|key| {
                        !matches!(*key, "pitch" | "durationTicks" | "startTick" | "velocity")
                    })
                    .collect();
                if !bad.is_empty() {
                    return Err(fault_json!(
                        invalid_param,
                        format!("`seed.notes[{index}]` 含未知子键: {}", bad.join(", ")),
                        "field": format!("seed.notes[{index}]"),
                        "reason": "unknownSeedNoteField",
                        "unsupportedFields": bad,
                        "supportedFields": ["pitch", "durationTicks", "startTick", "velocity"],
                    ));
                }
            }
        }
    }
    let mut config = project_create::parse_config(
        call.arguments.get("title"),
        call.arguments.get("bpm"),
        call.arguments.get(project_create::TIME_SIGNATURE_PARAM),
        seed.and_then(|seed| seed.get("trackCount")),
        seed.and_then(|seed| seed.get("clipName")),
        seed.and_then(|seed| seed.get("notes")),
        seed.and_then(|seed| seed.get("sampler")),
    )?;
    if let Some(enabled) = seed.and_then(|s| s.get("enabled")) {
        let flag = enabled
            .as_bool()
            .ok_or_else(|| Fault::invalid_param_msg("`seed.enabled` must be a boolean"))?;
        if !flag {
            config.track_count = 0;
            config.notes.clear();
            config.note_overrides.clear();
        }
    }
    if let Some(muted) = seed.and_then(|s| s.get("muted")) {
        config.muted = muted
            .as_bool()
            .ok_or_else(|| Fault::invalid_param_msg("`seed.muted` must be a boolean"))?;
    }
    let mut created = project_create::build(&config, &path)?;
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
    // T-FIX-2020126 F1：新建落盘即保存，就地盖本次构建 writer_version
    // （不整工程 clone；会话工程与盘上同值）。先盖章再算摘要，保持内存与摘要同口径。
    stamp_writer_version(&mut created.project);
    let digest = store::digest_of_project(&created.project)?;
    let history = serde_json::to_vec(&CommitGraph::new())
        .map_err(|error| Fault::io_msg(format!("空图谱序列化失败: {error}")))?;
    let bytes = yeban_model::container::write_project_container(
        &created.project,
        &history,
        &BTreeMap::new(),
    )
    .map_err(|error| Fault::io_msg(format!("新建工程的容器写出被拒: {error}")))?;
    let preflight = embed_samples::preflight_assets(&created.project, &path, &BTreeMap::new());
    let preflight_ok = preflight
        .get("ok")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let summary = project_create::seed_summary(&created, preflight_ok)?;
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
        proposals_segment_missing: false,
        missing_audio_assets: Vec::new(),
        created: Some(CreatedSeed {
            bytes,
            master_bus_track_id: created.master_bus_track_id,
            summary,
        }),
        sample: None,
        ephemeral_sample_copy: false,
        migration: None,
        load_notes: Vec::new(),
        preset_warnings: Vec::new(),
        captured_open_presets: Vec::new(),
    })))
}

/// `yeban_save_project`。
fn plan_save(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let active = domain.active.as_ref().ok_or_else(no_active_project)?;
    let requested_path = arg_optional_string(call, "path")?.map(PathBuf::from);
    let save_as = requested_path
        .as_ref()
        .is_some_and(|path| !store::paths_refer_to_same_target(path, &active.path));
    let target = if save_as {
        requested_path.unwrap_or_else(|| active.path.clone())
    } else {
        active.path.clone()
    };
    if save_as {
        store::guard_project_output(&target)?;
    }
    if (!active.path_is_save_target && !save_as) || is_protected_source(active, &target) {
        let source = active
            .protected_source_path
            .as_deref()
            .unwrap_or(active.path.as_path());
        return Err(fault_json!(
            conflict,
            format!(
                "工程是从模板/演示新建的未命名副本（只读来源 `{}`），未另存前没有保存落点且拒绝覆盖来源文件；请传入新的 `path` 另存为正式 .yeban 文件",
                source.display()
            ),
            "reason": "untitledCopyRequiresPath",
            "path": active.path.display().to_string(),
            "hint": "调用 yeban_save_project 并传入新的 `path` 参数另存；来源模板/演示文件不会被修改",
            "saveAsParameter": "path",
        ));
    }
    if active.read_only && !save_as {
        return Err(fault_json!(io_error, format!(
                "工程 `{}` 是只读打开的, 拒绝落盘; 要另存为请给 `path` 实参 (例如给一个新路径 /tmp/copy.yeban), 当前内容会写入新文件并切换为可写活跃工程",
                active.path.display()
            ), "reason": "readOnlyProject",
                "path": active.path.display().to_string(),
                "hint": "给 yeban_save_project 的 `path` 实参另存为新文件; 新文件成为活跃工程后可继续保存",
                "saveAsParameter": "path",));
    }
    if active.ephemeral_sample_copy && !save_as {
        return Err(fault_json!(
            conflict,
            format!(
                "工程 `{}` 是示例临时副本（关闭后会被删除），拒绝原地保存到临时路径；请传入 `path` 参数另存为正式 .yeban 文件",
                active.path.display()
            ),
            "reason": "ephemeralSampleRequiresPath",
            "path": active.path.display().to_string(),
            "hint": "调用 yeban_save_project 并传入新的 `path` 参数（例如 /path/to/my-song.yeban）持久化保存",
            "saveAsParameter": "path",
        ));
    }
    if save_as && target.symlink_metadata().is_ok() {
        return Err(fault_json!(conflict, format!(
                "另存为的目标已存在, 拒绝覆盖: {} (换一个新路径, 或先打开它再保存)",
                target.display()
            ), "reason": "saveAsTargetExists",
                "path": target.display().to_string(),));
    }
    let include_user_presets = arg_bool(call, "includeUserPresets", true);
    let force = arg_bool(call, "force", false);
    if !force {
        // Save-as is guarded against the *source* file too (T-FIX-2020596):
        // forking a snapshot whose on-disk original was externally replaced
        // or deleted must refuse loudly instead of silently diverging,
        // exactly like an in-place writer save. Untitled copies carry no
        // fingerprint and pass. `force: true` is the explicit opt-in.
        let source = active.path.clone();
        check_disk_unchanged(active, &source)?;
    }
    let material = save_material(domain, include_user_presets, !force && !save_as)
        .map_err(|fault| with_unsaved_change_stats(domain, fault))?;
    Ok(Plan::Save {
        path: target,
        save_as,
        changed: material.changed,
        assets: material.assets,
        history_commits: material.history_commits,
        bytes_len: material.bytes_len,
        bytes: material.bytes,
        digest: material.digest,
        embedded: material.embedded,
        force,
        embedded_preset_count: material.embedded_preset_count,
        embedded_preset_bytes: material.embedded_preset_bytes,
        include_user_presets,
        proposals_digest: material.proposals_digest,
    })
}

/// B2（第四份报告，2026-11-14）：`yeban_save_project` 因采样不可读被拒时，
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
struct SaveMaterial {
    /// 容器字节（`ARCH-SEC-003`；未变更快速跳过时为空）。
    bytes: Vec<u8>,
    /// 容器字节数（未变更快速跳过时为缓存/磁盘字节数）。
    bytes_len: usize,
    /// 相对上次落盘是否有实质变更。
    changed: bool,
    /// 工程内容摘要（规范化 JSON 的 SHA-256）。
    digest: String,
    /// 写进容器的 CAS 资产数。
    assets: usize,
    /// 写进 `history.dag` 的提交数。
    history_commits: usize,
    /// 保存时一并安装的内嵌载荷（plan 阶段算好，apply 阶段安装进会话；
    embedded: embed_samples::EmbeddedCollection,
    /// 写进容器的内嵌用户预制数（设计稿 §5 的导出收据）。
    embedded_preset_count: usize,
    /// 内嵌用户预制的字节总数。
    embedded_preset_bytes: usize,
    /// 将要写出的未合并提案段摘要（T-FIX-43；无段时为空字节摘要）。
    proposals_digest: String,
}

/// "这份工程现在会写出哪些字节 / 摘要 / 条目数" —— `yeban_save_project` 与
fn save_material(
    domain: &Domain,
    include_user_presets: bool,
    skip_container_if_unchanged: bool,
) -> Result<SaveMaterial, Fault> {
    let active = domain.active.as_ref().ok_or_else(no_active_project)?;
    let missing = store::missing_audio_assets(&active.project, &active.assets);
    if !missing.is_empty() {
        return Err(store::missing_audio_assets_fault(&missing));
    }
    let collected = embed_samples::collect(&active.project, &active.path, &active.assets)?;
    // 零克隆组装借用资产视图：过滤被裁剪项并叠加新增项，避免大工程保存时深拷贝全部音频字节。
    let pruned_set: std::collections::BTreeSet<&AssetHash> = collected.pruned.iter().collect();
    let mut borrowed_map: BTreeMap<&AssetHash, &[u8]> = BTreeMap::new();
    for (hash, data) in active.assets.iter() {
        if !pruned_set.contains(hash) {
            borrowed_map.insert(hash, data.as_slice());
        }
    }
    for (hash, data) in &collected.added {
        borrowed_map.insert(hash, data.as_slice());
    }
    let borrowed_assets: Vec<(&AssetHash, &[u8])> = borrowed_map.into_iter().collect();
    let asset_count = borrowed_assets.len();

    let (digest, project_for_pack) = if active.project.embedded_samples == collected.map {
        let digest = if let Some(cached) = active.cached_digest.borrow().as_ref() {
            cached.clone()
        } else {
            let (computed, cache) = store::digest_of_project_with_cache(
                &active.project,
                &store::ClipDigestCache::new(),
            )?;
            *active.clip_digest_cache.borrow_mut() = cache;
            *active.cached_digest.borrow_mut() = Some(computed.clone());
            computed
        };
        (digest, None)
    } else {
        let mut project = active.project.clone();
        project.embedded_samples.clone_from(&collected.map);
        let computed = store::digest_of_project(&project)?;
        (computed, Some(project))
    };
    let project_ref = project_for_pack.as_ref().unwrap_or(&active.project);

    let proposals = domain
        .proposals_segment()
        .map_err(|error| Fault::io_msg(format!("序列化未合并提案段失败: {error}")))?;
    let proposals_digest = proposals
        .as_deref()
        .map_or_else(|| store::digest_of(&[]), store::digest_of);
    let has_new_embedded = collected
        .added
        .keys()
        .any(|h| !active.assets.contains_key(h));
    let changed = active.assets_dirty
        || digest != active.saved_digest
        || proposals_digest != active.saved_proposals_digest
        || has_new_embedded
        || !collected.pruned.is_empty();

    let embedded = preset::collect_embedded_presets(
        &domain.embedded_presets,
        &active.project,
        include_user_presets,
    )?;
    let embedded_preset_count = embedded.len();
    let embedded_preset_bytes = embedded.iter().map(|(_, data)| data.len()).sum();

    if skip_container_if_unchanged && !changed {
        let cached_len = active
            .last_saved_bytes
            .or_else(|| {
                std::fs::metadata(&active.path)
                    .ok()
                    .and_then(|meta| usize::try_from(meta.len()).ok())
            })
            .unwrap_or(0);
        return Ok(SaveMaterial {
            bytes: Vec::new(),
            bytes_len: cached_len,
            changed: false,
            digest,
            assets: asset_count,
            history_commits: domain.graph.commit_count(),
            embedded: collected,
            embedded_preset_count,
            embedded_preset_bytes,
            proposals_digest,
        });
    }

    // T-FIX-2019933 F1：盘上 `modified_at_unix_ms` 刷新为保存时刻（唯一写
    // 入口）；内存工程与内容摘要不动，未变更跳过口径不变。时钟读不到（0）
    // 时响亮告警并保留原值，绝不写 0 冒充。只读打开 / 导出 / 渲染不经此。
    let mut stamped = project_ref.clone();
    if !stamped.record_modification_time(yeban_model::project::now_unix_ms()) {
        eprintln!(
            "warning: system clock unavailable; modified_at_unix_ms kept at {} instead of stamping save time",
            stamped.metadata.modified_at_unix_ms
        );
    }
    // T-FIX-2020126 F1：与 app 保存漏斗同口径盖 writer_version（复用模型
    // 层同一盖章序列化），MCP 保存后盘上恒为本次构建。
    let compact_json = yeban_model::container::serialize_project_with_writer_version(
        &stamped,
        yeban_model::project::DEFAULT_WRITER_VERSION,
    )
    .map_err(|error| Fault::io_msg(format!("序列化工程失败: {error}")))?;
    let history_dag = yeban_model::commit::encode_history_dag_with_undone(
        domain.graph(),
        Some(domain.undo_state().undone()),
    );
    embed_samples::check_container_limits_borrowed(
        compact_json.len(),
        history_dag.len(),
        proposals.as_ref().map_or(0, Vec::len),
        &borrowed_assets,
        &ContainerLimits::default(),
    )?;
    let borrowed_presets: Vec<(&str, &[u8])> = embedded
        .iter()
        .map(|(name, data)| (name.as_str(), data.as_slice()))
        .collect();
    let bytes = store::container_bytes_preencoded_verified(
        &active.path,
        &compact_json,
        &history_dag,
        &borrowed_assets,
        &borrowed_presets,
        proposals.as_deref(),
        &active.verified_asset_hashes,
    )?;
    let bytes_len = bytes.len();
    Ok(SaveMaterial {
        bytes,
        bytes_len,
        changed,
        digest,
        assets: asset_count,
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
    if save_first && !active.path_is_save_target && domain.is_dirty() {
        let source = active
            .protected_source_path
            .as_deref()
            .unwrap_or(active.path.as_path());
        return Err(fault_json!(
            conflict,
            format!(
                "工程是从模板/演示新建的未命名副本（只读来源 `{}`），没有保存落点；请先用 yeban_save_project 传入新 `path` 另存，或显式传 saveFirst:false 丢弃修改后关闭",
                source.display()
            ),
            "reason": "untitledCopyRequiresPath",
            "path": active.path.display().to_string(),
        ));
    }
    let save = if save_first && !active.read_only && active.path_is_save_target {
        let material = save_material(domain, true, true)?;
        Some(Box::new(Plan::Save {
            path: active.path.clone(),
            save_as: false,
            bytes_len: material.bytes_len,
            bytes: material.bytes,
            digest: material.digest,
            force: false,
            changed: material.changed,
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
    if let Some(map) = data.as_object_mut() {
        let rev = domain.state_revision();
        map.insert("snapshotRevision".to_owned(), Value::from(rev));
        if let Some(expected_rev) = query.snapshot_revision
            && expected_rev != rev
        {
            // ISS-MY9OUTB3-1BBE23: a caller-supplied expected revision that
            // does not match must always be disclosed, not only while
            // paginating; otherwise optimistic-concurrency callers read a
            // changed snapshot as unchanged.
            let paginating = query.note_offset > 0
                || query.clip_offset > 0
                || query.note_after_id.is_some()
                || query.clip_after_id.is_some();
            let warn = serde_json::json!({
                "code": if paginating {
                    "paginationSnapshotChanged"
                } else {
                    "snapshotRevisionMismatch"
                },
                "expectedRevision": expected_rev,
                "actualRevision": rev,
                "message": format!(
                    "Project snapshot revision mismatch (expected snapshotRevision={expected_rev}, actual={rev}); the returned data is from the actual revision, re-read before relying on the expected snapshot"
                ),
            });
            if let Some(arr) = map
                .entry("warnings".to_owned())
                .or_insert_with(|| serde_json::json!([]))
                .as_array_mut()
            {
                arr.push(warn);
            }
        }
        map.insert("historyCommits".to_owned(), Value::from(history_commits));
        map.insert("dirty".to_owned(), Value::from(domain.is_dirty()));
        map.insert(
            "activePath".to_owned(),
            domain
                .save_target_path()
                .map_or(Value::Null, |path| Value::from(path.display().to_string())),
        );
        map.insert(
            "unreferencedAssets".to_owned(),
            cleanup_assets::readout_value(&cleanup_assets::readout(domain)),
        );
        map.insert(
            "projectConfig".to_owned(),
            serde_json::json!({
                "exportEnd": project.export_end_config(),
                "sfzDefaultAmpVeltrack": project.sfz_default_amp_veltrack(),
                "masterInputTrimDb": project.master_input_trim_db(),
                "masterAutoHeadroomPeakDb": project.master_auto_headroom_peak_db(),
            }),
        );
        // ISS-MXVQ9Z8G-F7A447：主状态视图必须能看见未合并提案；否则提案改名在主视图不可见。
        // T-85：未显式请求 pendingProposals 时只附 count 级摘要（ids 截到
        // MAX_SUMMARY_PROPOSAL_IDS），稀疏查询不被 pending 块撑爆；显式
        // 请求时给完整有界披露（MAX_DISCLOSED_PROPOSALS）。
        // T-FIX-2020444：count=0 时两种查询同形——都附下面的 count=0 块，
        // 稀疏查询不再让字段整个缺席，调用方只处理一种形状。
        // T-FIX-2020710: always the shared disclosure, even at count 0 —
        // a hardcoded persisted:true empty shape hid proposals merged/
        // rejected after the last save that reopening would restore.
        let pending_requested = query.fields.iter().any(|field| field == "pendingProposals");
        let id_cap = if pending_requested {
            MAX_DISCLOSED_PROPOSALS
        } else {
            MAX_SUMMARY_PROPOSAL_IDS
        };
        map.insert(
            "pendingProposals".to_owned(),
            pending_disclosure_value_capped(domain, PendingDisclosure::NoSave, id_cap),
        );
    }
    Ok(Plan::Query { data })
}

/// 音符批量变更的实测回执统计：去重到音符身份，区分实际变化与未变。
#[derive(Clone, Debug, Default)]
struct NoteMutationSummary {
    /// 实际被新增/修改/删除的音符数（去重后）。
    changed_note_count: usize,
    /// 被本批音符 op 指向、但模拟前后完全相同的音符数（去重后）。
    unchanged_note_count: usize,
    /// 本批新变为 velocity=0（note-off / 无声）的音符数（去重后）：新增的
    /// 零力度音符与由 >0 改到 0 的音符。同值复写 0 不计（无变化不误报，
    /// T-FIX-2021091）。
    zero_velocity_count: usize,
    /// 原有 velocity=0 的静音音符被本批改成 >0（复活）的数量（去重后）。
    zero_velocity_revived_count: usize,
    /// 被删除的音符身份（按 op 出现顺序，供回执截断展示）。
    deleted_note_ids: Vec<String>,
}

impl NoteMutationSummary {
    /// 把 velocity=0 的写入/新增与静音音符复活作为非阻断 warnings 响亮披露。
    fn warnings(&self) -> Vec<Value> {
        let mut warnings = Vec::new();
        if self.zero_velocity_count > 0 {
            warnings.push(serde_json::json!({
                "code": "zeroVelocityNote",
                "count": self.zero_velocity_count,
                "severity": "warning",
                "blocking": false,
                "hint": "本批有音符最终 velocity=0；MIDI velocity=0 等于 note-off/不可闻，不是最弱可闻音。若要保留可闻请改为 >=1；若有意静音可忽略本提醒。"
            }));
        }
        if self.zero_velocity_revived_count > 0 {
            warnings.push(serde_json::json!({
                "code": "zeroVelocityRevived",
                "count": self.zero_velocity_revived_count,
                "severity": "warning",
                "blocking": false,
                "hint": "本批把原本 velocity=0 的静音音符改成 >0，会让它们重新发声；这通常是客户端缩放 clamp(1,127,...) 的副作用，请确认是否有意。"
            }));
        }
        warnings
    }
}

/// T-FIX-2020329：纯 placement move 自动合并的固定成本快路径载荷。
#[derive(Clone, Debug)]
pub struct PlacementMoveFast {
    /// 已逐条预检的移动（每条带实际所在轨与前/后起点）。
    moves: Vec<notes::PlacementMove>,
    /// 本次调用的相对位移（绝对单条 move 记 0，仅供紧凑回执区分）。
    delta_tick: i64,
    /// 是否来自 `placementIds`/`deltaTick` 形态。
    relative: bool,
    /// 名字解析回显（批量 move 可省略顶层 trackId/clipId，通常为空）。
    resolved_ids: Value,
    /// 单条绝对 move 的片段回执身份（批量/delta 形态无顶层 clipId，保持 None）。
    receipt_clip_id: Option<EntityId>,
}

/// ISS-MY88NOJA-AE5998：单写 `edit_notes` 自动合并快路径的载荷。
/// `receipt` 在提交成功后从活跃工程读取派生读数；`merge_warnings` 是合并回执
/// 的 proposal_warnings（顶层 `warnings` 另含 placement/note 级告警）。
#[derive(Clone, Debug)]
pub struct FastEdit {
    receipt: ReceiptRequest,
    merge_warnings: Vec<Value>,
}

/// 三个提案类工具共用的收尾：先模拟，再打包成 [`Plan::Propose`]。
#[derive(Clone, Debug, Default)]
struct ReceiptRequest {
    /// 要回显的片段（创建或改音符之后）。
    clip_id: Option<EntityId>,
    /// 要回显的摆放 `(trackId, placementId)`。
    placement: Option<(EntityId, EntityId)>,
    /// 批量摆放 move 的紧凑回执 `(移动条数, deltaTick, 统一目标轨)`（不逐条回显，固定大小）。
    placement_batch: Option<(usize, i64, Option<EntityId>)>,
    /// 摆放 remove 的条数回执（单条与批量同口径）。
    placement_removed: Option<usize>,
    /// ISS-MYAF7961-1F6C85：本次编译 op 的摆放影响汇总（被删摆放/被销毁
    /// cue/波纹平移/裁剪计数与有界清单），deleteRange 与单删回执不得只报
    /// 全零音符计数。
    placement_impact: Option<Value>,
    /// T-FIX-2021332 (ISS-MYCE78EL-E212C0)：批量 move/remove 逐项结果
    /// （placementId/成败/受影响 cue 与重叠冲突身份），不得只有聚合计数。
    placement_results: Option<Value>,
    /// 本次调用新加的音符（T-FIX-831：批量加音的折算 tick 在回执回显 ——
    added_notes: Vec<Value>,
    /// 音符变更的去重统计（ISS-MY7V9EYB-3AC121 / ISS-MY7V9N8B-705A83）。
    note_mutation: NoteMutationSummary,
}

/// 去重统计一批编译后 op 实际改动的音符，并收集删除身份与 velocity 零值信号。
/// `scoped` 是整片段变换（quantizeClip）覆盖但未必产生编译 op 的音符集合
/// （T-FIX-2021231）：并入 touched 后，未动的在格音符才会计入
/// unchangedNoteCount，changed+unchanged 与处理范围总数自洽。
fn note_mutation_summary(
    project: &YebanProjectV1,
    simulated: Option<&YebanProjectV1>,
    compiled: &[Op],
    scoped: &BTreeSet<(EntityId, EntityId)>,
) -> NoteMutationSummary {
    fn note_at(
        project: &YebanProjectV1,
        clip_id: EntityId,
        clip_note_id: EntityId,
    ) -> Option<&yeban_model::MidiNote> {
        project
            .clip_pool
            .get(&clip_id)?
            .content
            .notes()?
            .get(&clip_note_id)
    }

    fn visit(
        op: &Op,
        project: &YebanProjectV1,
        simulated: Option<&YebanProjectV1>,
        touched: &mut BTreeSet<(EntityId, EntityId)>,
        velocity_targets: &mut BTreeSet<(EntityId, EntityId)>,
        deleted: &mut Vec<String>,
    ) {
        match op {
            Op::AddNote { clip_id, note, .. } => {
                let key = (*clip_id, note.id);
                touched.insert(key);
                velocity_targets.insert(key);
            }
            Op::AddClip { clip } => {
                if let Some(notes) = clip.content.notes() {
                    for note in notes.values() {
                        let key = (clip.id, note.id);
                        touched.insert(key);
                        velocity_targets.insert(key);
                    }
                }
            }
            Op::DeleteNote {
                clip_id, note_id, ..
            } => {
                touched.insert((*clip_id, *note_id));
                deleted.push(note_id.to_canonical_string());
            }
            Op::MoveNote {
                clip_id, note_id, ..
            }
            | Op::SetNoteTiming {
                clip_id, note_id, ..
            }
            | Op::SetNoteExpression {
                clip_id, note_id, ..
            }
            | Op::SetNotePitchShape {
                clip_id, note_id, ..
            }
            | Op::SetNotePitchBendPoint {
                clip_id, note_id, ..
            } => {
                touched.insert((*clip_id, *note_id));
            }
            Op::ModifyNoteVelocity {
                clip_id, note_id, ..
            } => {
                let key = (*clip_id, *note_id);
                touched.insert(key);
                velocity_targets.insert(key);
            }
            // T-FIX-2021088: whole-clip transpose/shift compiles to one
            // compact op, so expand it back to the clip's notes here or the
            // receipt reports all-zero counts for a real shift. Counting
            // basis is unique notes inside the shared clip (the touched set
            // dedupes by clip and note id), so extra placements of the same
            // clip never multiply the count. Union of before/after note ids
            // covers a clip created or pruned inside the same batch.
            Op::ShiftClipNotes { clip_id, .. } => {
                for source in [Some(project), simulated].into_iter().flatten() {
                    if let Some(notes) = source
                        .clip_pool
                        .get(clip_id)
                        .and_then(|clip| clip.content.notes())
                    {
                        for note_id in notes.keys() {
                            touched.insert((*clip_id, *note_id));
                        }
                    }
                }
            }
            Op::Batch { ops, .. } => {
                for inner in ops {
                    visit(
                        inner,
                        project,
                        simulated,
                        touched,
                        velocity_targets,
                        deleted,
                    );
                }
            }
            _ => {}
        }
    }

    let mut touched: BTreeSet<(EntityId, EntityId)> = scoped.clone();
    let mut velocity_targets = BTreeSet::new();
    let mut deleted_note_ids = Vec::new();
    for op in compiled {
        visit(
            op,
            project,
            simulated,
            &mut touched,
            &mut velocity_targets,
            &mut deleted_note_ids,
        );
    }
    let mut summary = NoteMutationSummary {
        deleted_note_ids,
        ..NoteMutationSummary::default()
    };
    for key in touched {
        let before = note_at(project, key.0, key.1);
        let after = simulated.and_then(|sim| note_at(sim, key.0, key.1));
        if before == after {
            summary.unchanged_note_count += 1;
        } else {
            summary.changed_note_count += 1;
        }
        if velocity_targets.contains(&key)
            && let Some(after_note) = after
        {
            // T-FIX-2021091: 0 and 127 are legal velocities, not clamps.
            // Out-of-range velocity input is rejected while parsing, so no
            // successful batch ever clamps a note (see the receipt field).
            if after_note.velocity == 0 && before.is_none_or(|note| note.velocity != 0) {
                summary.zero_velocity_count += 1;
            }
            if before.is_some_and(|note| note.velocity == 0) && after_note.velocity > 0 {
                summary.zero_velocity_revived_count += 1;
            }
        }
    }
    summary
}

/// 从**已编译**的 `Op` 里取本次新加音符的回执（T-FIX-831）。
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

/// 单个片段的派生读数（`build_clip_receipt` 与 compact move 回执共用）。
fn clip_brief(project: &YebanProjectV1, clip_id: EntityId) -> Option<Value> {
    let entry = project.clip_pool.get(&clip_id)?;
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
    Some(serde_json::json!({
        "clipId": clip_id.to_canonical_string(),
        "name": entry.name,
        "kind": kind,
        "noteCount": note_count,
        "endTick": end_tick,
    }))
}

/// 单个摆放的派生读数（`build_clip_receipt` 与 compact move 回执共用）。
fn placement_brief(
    project: &YebanProjectV1,
    track_id: EntityId,
    placement_id: EntityId,
) -> Option<Value> {
    let placement = project.tracks.get(&track_id)?.clips.get(&placement_id)?;
    Some(serde_json::json!({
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
    }))
}

/// 从**模拟后**的工程读回 `clip` / `placement` 派生读数（T-FIX-741）。
fn build_clip_receipt(project: &YebanProjectV1, request: ReceiptRequest) -> Value {
    let mut receipt = serde_json::Map::new();
    if let Some(clip_id) = request.clip_id
        && let Some(clip) = clip_brief(project, clip_id)
    {
        receipt.insert("clip".to_owned(), clip);
    }
    if let Some((moved_count, delta_tick, target_track)) = request.placement_batch {
        receipt.insert("movedCount".to_owned(), Value::from(moved_count));
        receipt.insert("movedPlacementCount".to_owned(), Value::from(moved_count));
        receipt.insert("deltaTick".to_owned(), Value::from(delta_tick));
        if let Some(target_track) = target_track {
            receipt.insert(
                "targetTrackId".to_owned(),
                Value::from(target_track.to_canonical_string()),
            );
        }
    }
    if let Some(removed_count) = request.placement_removed {
        receipt.insert("removedCount".to_owned(), Value::from(removed_count));
        receipt.insert(
            "removedPlacementCount".to_owned(),
            Value::from(removed_count),
        );
    }
    if let Some(impact) = request.placement_impact
        && let Some(fields) = impact.as_object()
    {
        for (key, value) in fields {
            receipt.insert(key.clone(), value.clone());
        }
    }
    if let Some(results) = request.placement_results
        && let Some(fields) = results.as_object()
    {
        for (key, value) in fields {
            receipt.insert(key.clone(), value.clone());
        }
    }
    if let Some((track_id, placement_id)) = request.placement
        && let Some(placement) = placement_brief(project, track_id, placement_id)
    {
        receipt.insert("placement".to_owned(), placement);
    }
    const MAX_FULL_ADDED_NOTES: usize = 50;
    let total_added = request.added_notes.len();
    receipt.insert("addedNoteCount".to_owned(), Value::from(total_added));
    if total_added > MAX_FULL_ADDED_NOTES {
        receipt.insert("addedNotesTruncated".to_owned(), Value::from(true));
        receipt.insert("addedNoteIdsTruncated".to_owned(), Value::from(true));
        let ids: Vec<Value> = request
            .added_notes
            .iter()
            .take(MAX_FULL_ADDED_NOTES)
            .filter_map(|v| v.get("noteId").cloned())
            .collect();
        receipt.insert("addedNoteIds".to_owned(), Value::Array(ids));
        receipt.insert(
            "addedNotes".to_owned(),
            Value::Array(
                request
                    .added_notes
                    .into_iter()
                    .take(MAX_FULL_ADDED_NOTES)
                    .collect(),
            ),
        );
    } else {
        receipt.insert("addedNotes".to_owned(), Value::Array(request.added_notes));
    }
    const MAX_DELETED_NOTE_IDS: usize = 50;
    let mutation = request.note_mutation;
    receipt.insert(
        "affectedNoteCount".to_owned(),
        Value::from(mutation.changed_note_count),
    );
    receipt.insert(
        "changedNoteCount".to_owned(),
        Value::from(mutation.changed_note_count),
    );
    receipt.insert(
        "unchangedNoteCount".to_owned(),
        Value::from(mutation.unchanged_note_count),
    );
    // Retained for receipt shape compatibility. Velocity input outside
    // 0..=127 is rejected atomically instead of clamped, and legal
    // boundary values 0 and 127 are not clamps, so this is always 0 on a
    // successful receipt (T-FIX-2021091).
    receipt.insert("clampedNoteCount".to_owned(), Value::from(0));
    receipt.insert(
        "zeroVelocityCount".to_owned(),
        Value::from(mutation.zero_velocity_count),
    );
    receipt.insert(
        "zeroVelocityRevivedCount".to_owned(),
        Value::from(mutation.zero_velocity_revived_count),
    );
    receipt.insert(
        "deletedNoteCount".to_owned(),
        Value::from(mutation.deleted_note_ids.len()),
    );
    if !mutation.deleted_note_ids.is_empty() {
        let ids: Vec<Value> = mutation
            .deleted_note_ids
            .into_iter()
            .take(MAX_DELETED_NOTE_IDS)
            .map(Value::String)
            .collect();
        receipt.insert("deletedNoteIds".to_owned(), Value::Array(ids));
    }
    Value::Object(receipt)
}

#[allow(clippy::too_many_arguments)] // 与 propose_draft 同一条 7 参接口 + 回执/音源/预模拟副本选项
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
    param_echoes: Vec<Value>,
    pre_simulated: Option<(YebanProjectV1, bool)>,
) -> Result<Plan, Fault> {
    let base_commit = domain
        .active_head()
        .ok_or_else(|| Fault::conflict_msg("主分支没有头提交（提交图谱未初始化）"))?;
    let (simulated, already_validated) = match pre_simulated {
        Some((sim, validated)) => (sim, validated),
        None => {
            let mut sim = project.clone();
            Op::Batch {
                ops: ops.clone(),
                description: description.clone(),
            }
            .apply(&mut sim)
            .map_err(|failure| error::from_model("proposal simulation", &failure))?;
            (sim, false)
        }
    };
    if !already_validated {
        simulated
            .validate_for_ops(&ops)
            .map_err(|failure| error::from_model("proposal result validation", &failure))?;
    }
    let mut warnings = proposal_warnings(
        project,
        &simulated,
        &ops,
        domain.active.as_ref().map(|active| active.path.as_path()),
        domain.locale(),
    );
    // T-FIX-2021411 (ISS-MYCNAUQ9-725953): the simulated project holds
    // only the mainline, so a section name an open pending proposal
    // already introduces is invisible above; without this the mainline
    // create (or a second pending) reads clean and the duplicate name
    // is created silently when the pending proposal later merges.
    warnings.extend(pending_same_name_section_warnings(domain, &ops));
    let sampler_warnings = sampler_binding_warnings_for_changed_tracks(domain, project, &simulated);
    let clip_receipt = receipt.map(|request| build_clip_receipt(&simulated, request));
    let base_digest = match domain.project_digest() {
        Some(digest) => digest,
        None => store::digest_of_project(project)?,
    };
    let (auto_merge, merge_commit_message) = parse_auto_merge_args(call)?;
    Ok(Plan::Propose {
        draft: Box::new(ProposalDraft {
            kind,
            title,
            description,
            ops,
            base_commit,
            base_undone: domain.undo_display().undone,
            base_digest,
            base_transform_clip_ids: BTreeSet::new(),
        }),
        include_ops: include_ops(call),
        warnings,
        auto_merge,
        merge_commit_message,
        sfz_load: None,
        sampler_warnings,
        param_echoes,
        clip_receipt,
        sound_sources,
        resolved_ids: Value::Object(Default::default()),
        fast_placement_move: None,
        fast_edit: None,
        preset_snapshot: None,
        preset_source: None,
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
        None,
    )
}

/// 同 [`propose_draft`]，复用已模拟完成的工程副本，消除重复整库深拷贝与重放。
#[allow(clippy::too_many_arguments)]
fn propose_draft_with_sim(
    domain: &Domain,
    project: &YebanProjectV1,
    kind: &'static str,
    title: String,
    description: String,
    ops: Vec<Op>,
    call: &ToolCall,
    pre_simulated: Option<(YebanProjectV1, bool)>,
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
        pre_simulated,
    )
}

/// 同 [`propose_draft`]，读回 `clip` / `placement` 派生读数（T-FIX-741）并复用已模拟副本以省去重复深拷贝。
#[allow(clippy::too_many_arguments)]
fn propose_draft_with_receipt_and_sim(
    domain: &Domain,
    project: &YebanProjectV1,
    kind: &'static str,
    title: String,
    description: String,
    ops: Vec<Op>,
    call: &ToolCall,
    receipt: ReceiptRequest,
    pre_simulated: Option<YebanProjectV1>,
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
        pre_simulated.map(|sim| (sim, false)),
    )
}

/// 同 [`propose_draft`]，但额外带上每条生成轨的音源说明（T-FIX-654），并复用已模拟校验副本。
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
    pre_simulated: Option<(YebanProjectV1, bool)>,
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
        pre_simulated,
    )
}

/// `yeban_propose_section`。
fn plan_propose_section(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let section_name = arg_str(call, "sectionName")
        .ok_or_else(|| Fault::invalid_param_msg("`sectionName` 必须是字符串"))?;
    if !has_visible_base(section_name) || section_name.chars().any(is_invisible_or_control) {
        return Err(fault_json!(invalid_param,
                domain.locale().render(Msg::SectionNameInvalid, &[]),
                "parameter": "sectionName",
                "expected": "non-empty string with a visible base character",));
    }
    let section_name = &normalize_display_name(section_name);
    let style_preset = arg_str(call, "stylePreset")
        .ok_or_else(|| Fault::invalid_param_msg("`stylePreset` 必须是字符串"))?;
    if yeban_theory::genre::GenreLibrary::get(style_preset).is_err() {
        return Err(
            fault_json!(domain_with_data, ErrorCode::StyleNotFound, format!("未知风格预设 `{style_preset}`"), "stylePreset": style_preset,
                "availableStyles": yeban_theory::genre::GenreLibrary::ids(),
                "availablePresets": yeban_theory::genre::GenreLibrary::ids(),
                "stylePresetSource": "yeban-theory::genre::GenreLibrary::ids",
                "presetCount": yeban_theory::genre::GenreLibrary::len(),
                "suggested": section_build::suggested_presets(style_preset),
                "suggestedSource": "umbrella alias filtered by GenreLibrary::ids",),
        );
    }
    let bars = arg_u64_in(
        &call.arguments,
        "bars",
        1,
        &format!("1..={}", section_build::MAX_BARS),
    )?
    .unwrap_or(0);
    let scale = arg_str(call, "scale");
    let material_source = arg_str(call, "materialSource");
    let progression = arg_str(call, "progression");
    let include_drums = arg_bool(call, "includeDrums", false);
    let include_melody = arg_bool(call, "includeMelody", false);
    let drum_density = arg_str(call, "drumDensity");
    let voice_subdivision = arg_u64(call, "voiceSubdivision")?;
    let voice_subdivisions = call.arguments.get("voiceSubdivisions");
    let onsets_per_bar = arg_u64(call, "onsetsPerBar")?;
    let velocity_min = arg_u64(call, "velocityMin")?;
    let velocity_max = arg_u64(call, "velocityMax")?;
    let melody_lower = arg_u64(call, "melodyLower")?;
    let melody_upper = arg_u64(call, "melodyUpper")?;
    let melody_max_leap = arg_u64(call, "melodyMaxLeap")?;
    let harmony_max_voice_jump = arg_u64(call, "harmonyMaxVoiceJump")?;
    let swing_permille = arg_u64(call, "swingPermille")?;
    let drum_backbeat = arg_u64(call, "drumBackbeat")?;
    let drum_style = arg_str(call, "drumStyle");
    let beat_grouping = arg_u64_list(call, "beatGrouping")?;
    let melody_seed = arg_u64(call, "melodySeed")?;
    let harmony_seed = arg_u64(call, "harmonySeed")?;
    let material_clip_ids = arg_id_list(call, "materialClipIds")?;
    let part_tracks = arg_id_list(call, "partTracks")?;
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
    let section_warnings = section_plan.warnings;
    let mut plan = propose_draft_with_sound_sources(
        domain,
        project,
        kinds::SECTION,
        format!("章节骨架: {section_name} ({style_preset}, {bars} 小节)"),
        format!("propose_section {section_name}"),
        section_plan.ops,
        call,
        section_plan.sound_sources,
        section_plan.resolved_params,
        section_plan.simulated.map(|sim| (sim, true)),
    )?;
    if let Plan::Propose {
        warnings: warnings_slot,
        ..
    } = &mut plan
    {
        warnings_slot.extend(section_warnings);
    }
    Ok(plan)
}

/// T-FIX-957：当前活跃撤销链上出现过的 `DeleteNote` 身份集合。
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
/// `noOp` warning naming the dropped submitted `ops[]` indices
/// (T-FIX-2021190), bounded like the other per-op disclosures: the count
/// is always the true total, the index list is capped and truncation is
/// disclosed rather than silent.
fn no_op_warning(count: usize, dropped_op_indices: &[usize], message: String) -> Value {
    const MAX_NO_OP_INDICES: usize = 16;
    // Past the cap only a small sample rides along (the count stays the
    // true total): a 512-op batch must not grow the bounded receipt.
    let sample = if dropped_op_indices.len() > MAX_NO_OP_INDICES {
        4
    } else {
        MAX_NO_OP_INDICES
    };
    let mut warning = serde_json::json!({
        "code": "noOp",
        "count": count,
        "opIndices": dropped_op_indices.iter().take(sample).copied().collect::<Vec<_>>(),
        "opIndexBasis": "submittedOps",
        "message": message,
    });
    if dropped_op_indices.len() > MAX_NO_OP_INDICES {
        warning["opIndicesTruncated"] = Value::Bool(true);
    }
    warning
}

fn plan_edit_notes(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let actual_revision = domain.state_revision();
    if let Some(expected_revision) = arg_u64(call, notes::EXPECTED_REVISION_PARAM)?
        && expected_revision != actual_revision
    {
        return Err(fault_json!(conflict,
            format!(
                "工程已变更，拒绝基于陈旧读的写入：expectedRevision={expected_revision}，当前 snapshotRevision={actual_revision}；本次调用未修改工程"
            ),
            "reason": "revisionMismatch",
            "expectedRevision": expected_revision,
            "actualRevision": actual_revision,
            "snapshotRevision": actual_revision,
            "proposedWriteDiscarded": true,
            "hint": "重新调用 yeban_query_project 读取最新工程状态与 snapshotRevision，基于新状态重算 ops 后再用最新 expectedRevision 重试"));
    }
    let raw_ops = call
        .arguments
        .get("ops")
        .ok_or_else(|| Fault::invalid_param_msg("缺少 `ops`"))?;
    let creating = arg_bool(call, notes::CREATE_PARAM, false);
    let empty_ops_allowed = call
        .arguments
        .get("ops")
        .and_then(Value::as_array)
        .is_some_and(|items| items.is_empty())
        && (call.arguments.get(notes::PLACEMENT_FIELD).is_some() || creating);
    let (mut note_ops, op_origins): (Vec<notes::NoteOp>, Vec<notes::OpOrigin>) =
        if empty_ops_allowed {
            (Vec::new(), Vec::new())
        } else {
            notes::parse_ops_attributed_with_locale(raw_ops, domain.locale())?
                .into_iter()
                .unzip()
        };
    let placement_raw = call.arguments.get(notes::PLACEMENT_FIELD);
    let delta_move = notes::placement_edit_is_delta_move(&call.arguments);
    // A placement adjunct always needs its own target resolution (top-level
    // trackId or the unique placementId) even when every submitted op is
    // document-level/self-addressed; taking the zero-id shortcut here made
    // move/sourceStart combinations report a bogus all-zero track.
    let self_addressed_only = placement_raw.is_none()
        && !creating
        && (notes::NoteOp::all_self_addressed(&note_ops)
            || notes::NoteOp::all_ops_address_their_own_track(&note_ops));
    let needs_clip = notes::NoteOp::envelope_clip_required(&note_ops)
        || (placement_raw.is_some() && !delta_move)
        || creating;
    let pool_only_remove = matches!(note_ops.as_slice(), [notes::NoteOp::RemoveClip])
        && placement_raw.is_none()
        && !creating;
    let mut resolved_ids = serde_json::Map::new();
    let uses_envelope_track_for_sampler = note_ops
        .iter()
        .any(|op| matches!(op, notes::NoteOp::SetTrackSampler { track_id: None, .. }));
    // 顶层给了音轨引用就必须解析并核对（哪怕每条 op 都自带 `trackId`）：
    // 否则顶层 `trackId` 与 `ops[].trackId` 不一致时会被静默忽略/改轨。
    let has_envelope_track_ref = ["trackId", "trackName", "trackIndex"].iter().any(|key| {
        call.arguments
            .get(*key)
            .is_some_and(|value| !value.is_null())
    });
    let track_ref =
        if self_addressed_only && !uses_envelope_track_for_sampler && !has_envelope_track_ref {
            None
        } else {
            name_refs::resolve_track(project, &call.arguments, domain.locale())?
        };
    if let Some(track_ref) = &track_ref
        && let Some((key, value)) = &track_ref.echo
    {
        resolved_ids.insert(key.clone(), value.clone());
    }
    let envelope_track = track_ref.map(|resolved| resolved.id);
    let mut track_override_warnings: Vec<Value> = Vec::new();
    if let Some(env_id) = envelope_track {
        for (expanded_index, op) in note_ops.iter().enumerate() {
            let index = op_origins
                .get(expanded_index)
                .map_or(expanded_index, |origin| origin.source_index);
            // setTrackSampler：顶层与 ops[].trackId 同时出现必须指向同一条音轨。
            if let notes::NoteOp::SetTrackSampler {
                track_id: Some(op_id),
                ..
            } = op
                && *op_id != env_id
            {
                return Err(fault_json!(invalid_param,
                    format!("ops[{index}].trackId ({op_id}) 与顶层 trackId ({env_id}) 不一致；两处同时出现必须指向同一条音轨"),
                    "reason": "trackIdConflict",
                    "field": format!("ops[{index}].trackId"),
                    "opIndex": index,
                    "expected": env_id.to_canonical_string(),
                    "received": op_id.to_canonical_string(),));
            }
            // 自带必填 trackId 的形态（摆放编辑/设备编辑/音轨元数据等）与
            // 顶层音轨引用同时出现时必须指向同一条轨，不一致响亮拒绝
            // （ISS-MY64GFHC-A20B10：此前静默忽略顶层 id 只按 op id 生效）。
            if let Some(op_id) = op.required_track_id()
                && op_id != env_id
            {
                return Err(fault_json!(invalid_param,
                    format!("ops[{index}].trackId ({op_id}) 与顶层 trackId ({env_id}) 不一致；两处同时出现必须指向同一条音轨"),
                    "reason": "trackIdConflict",
                    "field": format!("ops[{index}].trackId"),
                    "opIndex": index,
                    "expected": env_id.to_canonical_string(),
                    "received": op_id.to_canonical_string(),));
            }
            // setParam 的逐条 `trackId` 是文档允许的覆盖写法（顶层是缺省），
            // 但覆盖发生时必须响亮点名实际被改的那条轨（ISS-MYA30JLQ-B246A5：
            // 旧行为静默改轨且 warnings=[]）。
            if let notes::NoteOp::SetParam {
                track_id: Some(op_id),
                ..
            } = op
                && *op_id != env_id
            {
                track_override_warnings.push(serde_json::json!({
                    "code": "trackIdOverride",
                    "severity": "warning",
                    "message": format!(
                        "ops[{index}].trackId ({op_id}) 与顶层 trackId ({env_id}) 不同；本 op 已改到音轨 {op_id}（顶层轨 {env_id} 未被该 op 修改）"
                    ),
                    "kind": "setParam",
                    "opIndex": index,
                    "envelopeTrackId": env_id.to_canonical_string(),
                    "appliedTrackId": op_id.to_canonical_string(),
                }));
            }
        }
    }
    let placement_track = notes::placement_target_track(envelope_track.as_ref(), &call.arguments)?;
    let (track_id, clip_id) = if self_addressed_only {
        // T-FIX-2020697: 自带目标音轨不等于自带源片段 —— `duplicateClip`
        // 摆放形态的源仍读顶层 `clipId`/`clipName`。此前快捷分支把 clip
        // 一并置零，copy-and-place 恒以全零 id 报 CLIP_NOT_FOUND，顶层
        // 给的源被静默忽略。批内有形态读顶层 clip 时必须照常解析（缺失
        // 则响亮拒绝），只有音轨寻址可以省。
        let clip_id = if needs_clip && !creating {
            match name_refs::resolve_clip(project, &call.arguments, domain.locale())? {
                Some(clip_ref) => {
                    if let Some((key, value)) = &clip_ref.echo {
                        resolved_ids.insert(key.clone(), value.clone());
                    }
                    clip_ref.id
                }
                None => require_envelope_clip(call, &note_ops, placement_raw.is_some(), creating)?,
            }
        } else {
            EntityId::default()
        };
        (EntityId::default(), clip_id)
    } else {
        if call.arguments.get("trackId").is_none()
            && envelope_track.is_none()
            && let Some(index) = notes::NoteOp::first_device_without_track(&note_ops)
        {
            let index = op_origins
                .get(index)
                .map_or(index, |origin| origin.source_index);
            let missing = format!("ops[{index}].trackId");
            return Err(fault_json!(invalid_param, format!(
                    "缺少 `{missing}`: 该设备形态（ops[{index}].kind = {}）没有自带目标音轨, \
                     顶层 `trackId` 也未给出（两处都缺）",
                    note_ops[index].kind_name()
                ), "reason": "trackIdRequired",
                    "field": missing,
                    "missing": missing,
                    "opIndex": index,
                    "requiredByKinds": [note_ops[index].kind_name()],
                    "hint": format!(
                        "在该 op 里写 `\"{}\": \"<音轨 ULID>\"`，\
                         或给工具顶层 `trackId` 作为回退",
                        notes::DEVICE_TRACK_FIELD,
                    ),));
        }
        if call.arguments.get("trackId").is_none()
            && envelope_track.is_none()
            && let Some(index) = notes::NoteOp::first_op_needing_envelope_track(&note_ops)
        {
            let index = op_origins
                .get(index)
                .map_or(index, |origin| origin.source_index);
            let required_by = notes::NoteOp::envelope_track_kinds(&note_ops);
            let kinds = if required_by.is_empty() {
                "(未知)".to_owned()
            } else {
                required_by.join(" / ")
            };
            return Err(fault_json!(invalid_param, format!(
                    "缺少顶层 `trackId`: 这次调用含 {kinds} —— 这些形态没有自带 \
                     `trackId`，读顶层 `trackId`（目标音轨）。给顶层 `trackId`（26 字符 ULID），\
                     或给每条 op 自带 `trackId`（`setTrackName` / `setTrackColor` / `setParam` / \
                     开关与设备形态都支持逐条点名）。"
                ), "reason": "trackIdRequired",
                    "field": "trackId",
                    "missing": "trackId",
                    "opIndex": index,
                    "requiredByKinds": required_by,
                    "hint": "给顶层 `trackId` (26 字符 ULID)，或给每条 op 自带 `trackId`",));
        }
        let explicit_track = envelope_track.or(placement_track);
        if explicit_track.is_none() && creating {
            return Err(Fault::invalid_param_msg(
                "缺少必填参数 `trackId` (或在 `placement.add.trackId` 里给出目标轨)".to_owned(),
            ));
        }
        // 自带寻址的 placement 形态（批量 move/remove、delta、纯跨轨）不要求
        // 信封 clipId，但给了就必须解析并参与信封校验，不静默忽略。
        let clip_ref = if creating || (!needs_clip && !delta_move) {
            None
        } else {
            name_refs::resolve_clip(project, &call.arguments, domain.locale())?
        };
        if let Some(clip_ref) = &clip_ref
            && let Some((key, value)) = &clip_ref.echo
        {
            resolved_ids.insert(key.clone(), value.clone());
        }

        let clip_id = if let Some(clip_ref) = clip_ref {
            clip_ref.id
        } else if needs_clip {
            if creating && matches!(call.arguments.get("clipId"), None | Some(Value::Null)) {
                notes::mint_create_clip_id(&explicit_track.unwrap_or_default(), &note_ops)
            } else {
                require_envelope_clip(call, &note_ops, placement_raw.is_some(), creating)?
            }
        } else {
            EntityId::default()
        };
        let placement_edit_track = if explicit_track.is_none() && !creating {
            notes::placement_edit_target_track(project, &call.arguments)?
        } else {
            None
        };
        let track_id = if pool_only_remove && explicit_track.is_none() {
            EntityId::default()
        } else if delta_move && explicit_track.is_none() {
            // 批量/相对 move 按全工程唯一 placementId 定位；顶层 trackId 省略 = 不限定。
            EntityId::default()
        } else if let Some(track_id) = explicit_track.or(placement_edit_track) {
            track_id
        } else if let Some(owner) = project.tracks.iter().find_map(|(id, track)| {
            // retrogradeClip 批量形态不读顶层 clipId：按首个目标片段的摆放轨推导。
            let anchor_clip = if needs_clip {
                clip_id
            } else {
                notes::NoteOp::first_retrograde_batch_clip(&note_ops).unwrap_or(clip_id)
            };
            track
                .clips
                .values()
                .any(|placement| placement.clip_id == anchor_clip)
                .then_some(*id)
        }) {
            owner
        } else {
            return Err(Fault::invalid_param_msg(
                "缺少必填参数 `trackId` (或在 `placement.add.trackId` 里给出目标轨)".to_owned(),
            ));
        };
        (track_id, clip_id)
    };
    if creating {
        // T-66: an explicitly given clipName shares the setClipName guard
        // (empty/whitespace/control/zero-width reject, never silently
        // renamed); only an absent/null clipName defaults to "Clip".
        let clip_name = match call.arguments.get(notes::CLIP_NAME_PARAM) {
            None | Some(Value::Null) => notes::DEFAULT_NEW_CLIP_NAME.to_owned(),
            Some(Value::String(text)) => {
                let name = notes::validate_display_name(
                    text.clone(),
                    notes::CLIP_NAME_PARAM,
                    "clip name",
                )?;
                notes::reject_name_too_long(&name, notes::CLIP_NAME_PARAM, "clip name")?;
                name
            }
            Some(other) => {
                return Err(fault_json!(
                    invalid_param,
                    format!("`{}` 必须是字符串", notes::CLIP_NAME_PARAM),
                    "reason": "parameterMustBeString",
                    "parameter": notes::CLIP_NAME_PARAM,
                    "received": other.clone(),
                ));
            }
        };
        let mut compiled =
            notes::compile_create(project, &track_id, &clip_id, &clip_name, &note_ops)?;
        let duplicate_warnings =
            notes::duplicate_target_write_warnings(project, &track_id, &note_ops);
        let pitch_shape_warnings =
            notes::pitch_shape_beyond_duration_warnings(project, &clip_id, &note_ops);
        let mut placed_placement_id = None;
        let mut placement_warnings = Vec::new();
        if placement_raw.is_some() {
            let placement = notes::parse_placement_for_create(
                project,
                &track_id,
                &clip_id,
                &note_ops,
                &call.arguments,
            )?;
            placed_placement_id = Some(placement.id);
            placement_warnings =
                notes::placement_overlap_warnings(project, &[(track_id, placement)]);
            compiled.push(Op::AddClipPlacement {
                track_id,
                placement,
            });
        }
        let mut simulated = project.clone();
        for op in &compiled {
            op.apply(&mut simulated)
                .map_err(|failure| error::from_model("音符操作模拟", &failure))?;
        }
        notes::check_polyphony_on_project(&simulated, &clip_id)?;
        let note_count = compiled
            .iter()
            .filter_map(|op| match op {
                Op::AddClip { clip } => clip.content.notes().map(|notes| notes.len()),
                _ => None,
            })
            .sum::<usize>();
        let description = if placement_raw.is_some() {
            format!("新建并摆放 MIDI 片段: {clip_name} ({note_count} 个音符) → 音轨 {track_id}")
        } else {
            format!("新建 MIDI 片段: {clip_name} ({note_count} 个音符)")
        };
        let added_notes = added_note_receipts(&compiled);
        let note_mutation =
            note_mutation_summary(project, Some(&simulated), &compiled, &BTreeSet::new());
        let mutation_warnings = note_mutation.warnings();
        let mut plan = propose_draft_with_receipt_and_sim(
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
                placement_batch: None,
                placement_removed: None,
                placement_impact: None,
                placement_results: None,
                added_notes,
                note_mutation,
            },
            Some(simulated),
        )?;
        if let Plan::Propose {
            resolved_ids: slot,
            warnings: warnings_slot,
            ..
        } = &mut plan
        {
            *slot = Value::Object(resolved_ids);
            warnings_slot.extend(mutation_warnings);
            warnings_slot.extend(duplicate_warnings);
            warnings_slot.extend(pitch_shape_warnings);
            warnings_slot.extend(placement_warnings);
        }
        return Ok(plan);
    }
    let removing_track = matches!(note_ops.as_slice(), [notes::NoteOp::RemoveTrack { .. }]);
    let removed_track = match note_ops.as_slice() {
        [notes::NoteOp::RemoveTrack { track_id: target }] => Some(*target),
        _ => None,
    };
    notes::reject_remove_track_conflicts(&note_ops, &op_origins, placement_raw.is_some())?;
    let placement = {
        let known_ids = domain.ensure_entity_id_index();
        notes::parse_placement_edit_with_locale(
            project,
            &track_id,
            &clip_id,
            &call.arguments,
            known_ids.as_deref(),
            domain.locale(),
        )?
    };
    let mut placement_updates: Vec<(EntityId, yeban_model::ClipPlacement)> = Vec::new();
    match &placement {
        Some(notes::PlacementEdit::Add(placement)) => {
            placement_updates.push((track_id, *placement));
        }
        Some(notes::PlacementEdit::Move {
            placement_id,
            new_start_tick,
            target_track_id,
            ..
        }) => {
            if let Some(current) = project
                .tracks
                .get(&track_id)
                .and_then(|track| track.clips.get(placement_id))
            {
                let mut updated = *current;
                updated.start_tick = *new_start_tick;
                placement_updates.push((*target_track_id, updated));
            }
        }
        Some(notes::PlacementEdit::MoveBatch { moves, .. }) => {
            for item in moves {
                if let Some(current) = project
                    .tracks
                    .get(&item.track_id)
                    .and_then(|track| track.clips.get(&item.placement_id))
                {
                    let mut updated = *current;
                    updated.start_tick = item.new_start_tick;
                    placement_updates.push((item.target_track_id, updated));
                }
            }
        }
        Some(notes::PlacementEdit::Swap {
            placement_id,
            other_placement_id,
            other_track_id,
            ..
        }) => {
            if let (Some(first), Some(other)) = (
                project
                    .tracks
                    .get(&track_id)
                    .and_then(|track| track.clips.get(placement_id)),
                project
                    .tracks
                    .get(other_track_id)
                    .and_then(|track| track.clips.get(other_placement_id)),
            ) {
                let mut updated_first = *first;
                updated_first.start_tick = other.start_tick;
                let mut updated_other = *other;
                updated_other.start_tick = first.start_tick;
                placement_updates.push((*other_track_id, updated_first));
                placement_updates.push((track_id, updated_other));
            }
        }
        Some(notes::PlacementEdit::Resize {
            placement_id,
            old_duration_ticks,
            new_duration_ticks,
            ..
        }) => {
            if old_duration_ticks != new_duration_ticks
                && let Some(current) = project
                    .tracks
                    .get(&track_id)
                    .and_then(|track| track.clips.get(placement_id))
            {
                let mut updated = *current;
                updated.duration_ticks = *new_duration_ticks;
                placement_updates.push((track_id, updated));
            }
        }
        _ => {}
    }
    let placement_warnings = notes::placement_overlap_warnings(project, &placement_updates);
    let removing_clip = matches!(note_ops.as_slice(), [notes::NoteOp::RemoveClip]);
    notes::reject_remove_clip_conflicts(&note_ops, placement.is_some())?;
    for op in &mut note_ops {
        if let notes::NoteOp::RemoveSection {
            section_id,
            section_name,
        } = op
            && let Some(name) = section_name.take()
        {
            let resolved = name_refs::resolve_section_by_name(project, &name, domain.locale())?;
            *section_id = resolved;
            resolved_ids.insert(
                "sectionId".to_owned(),
                Value::from(resolved.to_canonical_string()),
            );
        }
    }
    let mut param_echoes: Vec<Value> = Vec::new();
    let mut transform_warnings: Vec<Value> = Vec::new();
    let mut no_op_count = 0usize;
    let mut no_op_op_indices: Vec<usize> = Vec::new();
    let (mut compiled, mut simulated) = if note_ops.is_empty() {
        (Vec::new(), None)
    } else {
        notes::reject_duplicate_lane_targets(&track_id, &note_ops)?;
        notes::reject_duplicate_scene_targets(&note_ops)?;
        notes::reject_duplicate_placement_fades(&note_ops)?;
        notes::reject_duplicate_placement_cues(&note_ops)?;
        notes::reject_duplicate_routing_gains(&note_ops)?;
        notes::reject_conflicting_pitch_shape_writes(&note_ops)?;
        transform_warnings = notes::duplicate_target_write_warnings(project, &track_id, &note_ops);
        transform_warnings.extend(notes::pitch_transform_summaries(
            project, &clip_id, &note_ops,
        )?);
        transform_warnings.extend(notes::clip_placement_fade_clear_warnings(
            project, &note_ops,
        ));
        transform_warnings.extend(notes::lane_domain_warnings(project, &track_id, &note_ops));
        transform_warnings.extend(notes::insert_time_warnings(project, &note_ops));
        transform_warnings.extend(notes::delete_range_warnings(project, &note_ops));
        transform_warnings.extend(notes::duplicate_track_cue_warnings(project, &note_ops));
        transform_warnings.extend(notes::title_author_nfc_warnings(&note_ops));
        transform_warnings.extend(notes::pitch_shape_beyond_duration_warnings(
            project, &clip_id, &note_ops,
        ));
        transform_warnings.extend(notes::quantize_collision_warnings(
            project, &clip_id, &note_ops,
        ));
        transform_warnings.extend(track_override_warnings);
        let mut deleted_history_cache: Option<BTreeSet<(EntityId, EntityId)>> = None;
        let (compiled, echoes, sim, skipped_no_op_indices) =
            notes::compile_with_param_echoes_and_sim_attributed_locale(
                project,
                &track_id,
                &clip_id,
                &note_ops,
                &op_origins,
                |target_clip, target_note| {
                    let set = deleted_history_cache
                        .get_or_insert_with(|| active_history_deleted_note_keys(domain));
                    set.contains(&(*target_clip, *target_note))
                },
                domain.locale(),
            )?;
        // T-FIX-2021027 / T-FIX-2021034: every setParam lane's delta
        // clamp warns from the shared ParamEcho, so the summary text
        // and structuredContent facts disclose it; the nested
        // resolvedParams echo alone never reaches those surfaces.
        transform_warnings.extend(notes::param_echo_clamp_warnings(&echoes));
        param_echoes = echoes.iter().map(notes::ParamEcho::to_value).collect();
        no_op_count = skipped_no_op_indices.len();
        no_op_op_indices = skipped_no_op_indices;
        (compiled, sim)
    };
    // duplicateClip 落盘摆放的重叠披露由 proposal_warnings 按
    // AddClipPlacement 统一给出（T-FIX-2021122），此处不再重复 extend。
    let pre_placement_len = compiled.len();
    let mut placement_noop = false;
    let placement_description = match placement.as_ref() {
        Some(notes::PlacementEdit::Add(placement)) => {
            compiled.push(Op::AddClipPlacement {
                track_id,
                placement: *placement,
            });
            format!("摆放片段: {clip_id} → 音轨 {track_id}")
        }
        Some(notes::PlacementEdit::Move {
            placement_id,
            previous_start_tick,
            new_start_tick,
            target_track_id,
        }) => {
            compiled.push(
                notes::PlacementMove {
                    track_id,
                    target_track_id: *target_track_id,
                    placement_id: *placement_id,
                    previous_start_tick: *previous_start_tick,
                    new_start_tick: *new_start_tick,
                }
                .op(),
            );
            if *target_track_id == track_id {
                format!("平移摆放: {placement_id} → tick {new_start_tick}")
            } else {
                format!(
                    "跨轨平移摆放: {placement_id} → 音轨 {target_track_id} tick {new_start_tick}"
                )
            }
        }
        Some(notes::PlacementEdit::MoveBatch { moves, delta_tick }) => {
            for item in moves {
                compiled.push(item.op());
            }
            format!("批量平移摆放: {} 条 → Δtick {delta_tick}", moves.len())
        }
        Some(notes::PlacementEdit::Swap {
            placement_id,
            other_placement_id,
            other_track_id,
            previous_start_tick,
            other_previous_start_tick,
        }) => {
            let placement_id = *placement_id;
            let other_placement_id = *other_placement_id;
            let other_track_id = *other_track_id;
            let previous_start_tick = *previous_start_tick;
            let other_previous_start_tick = *other_previous_start_tick;
            let first_new_start = other_previous_start_tick;
            let second_new_start = previous_start_tick;
            if track_id == other_track_id {
                compiled.push(Op::MoveClipPlacement {
                    track_id,
                    placement_id,
                    old_start_tick: previous_start_tick,
                    new_start_tick: first_new_start,
                });
                compiled.push(Op::MoveClipPlacement {
                    track_id,
                    placement_id: other_placement_id,
                    old_start_tick: other_previous_start_tick,
                    new_start_tick: second_new_start,
                });
            } else {
                compiled.push(Op::MoveClipPlacementToTrack {
                    from_track: track_id,
                    to_track: other_track_id,
                    placement_id,
                    old_start_tick: previous_start_tick,
                    new_start_tick: first_new_start,
                });
                compiled.push(Op::MoveClipPlacementToTrack {
                    from_track: other_track_id,
                    to_track: track_id,
                    placement_id: other_placement_id,
                    old_start_tick: other_previous_start_tick,
                    new_start_tick: second_new_start,
                });
            }
            format!("交换摆放位置: {placement_id} ⇄ {other_placement_id}")
        }
        Some(notes::PlacementEdit::SourceStart {
            placement_id,
            previous_placement,
            source_start_samples,
        }) => {
            // 单字段 op：不再 Remove+Add 整条摆放重建，正交主线编辑
            // （move/resize/offset/fade/muted）与 cue 身份都能组合且撤销
            // 只回滚素材内起点（ISS-MYAR0YOB-7BA492）。
            compiled.push(Op::SetClipPlacementSourceStart {
                track_id,
                placement_id: *placement_id,
                old_source_start_samples: previous_placement.source_start_samples,
                new_source_start_samples: Some(*source_start_samples),
            });
            format!("改素材内起点: {placement_id} → 第 {source_start_samples} 帧")
        }
        Some(notes::PlacementEdit::Remove { removals }) => {
            for item in removals {
                compiled.push(Op::RemoveClipPlacement {
                    track_id: item.track_id,
                    placement_id: item.placement_id,
                    previous_placement: item.previous_placement,
                    previous_cue: project.placement_cues.get(&item.placement_id).cloned(),
                });
            }
            if removals.len() == 1 {
                format!("取走摆放: {}", removals[0].placement_id)
            } else {
                format!("批量取走摆放: {} 条", removals.len())
            }
        }
        Some(notes::PlacementEdit::Resize {
            placement_id,
            old_duration_ticks,
            new_duration_ticks,
        }) => {
            if old_duration_ticks == new_duration_ticks {
                placement_noop = true;
                no_op_count = no_op_count.saturating_add(1);
            } else {
                compiled.push(Op::SetClipPlacementDuration {
                    track_id,
                    placement_id: *placement_id,
                    old_duration_ticks: *old_duration_ticks,
                    new_duration_ticks: *new_duration_ticks,
                });
            }
            format!("改摆放时长: {placement_id} {old_duration_ticks} → {new_duration_ticks} tick")
        }
        None => String::new(),
    };
    if let Some(sim) = simulated.as_mut() {
        for op in &compiled[pre_placement_len..] {
            if op.apply(sim).is_err() {
                simulated = None;
                break;
            }
        }
    }
    if !removing_clip && !removing_track && !note_ops.is_empty() {
        if let Some(sim) = simulated.as_ref() {
            notes::check_polyphony_on_project(sim, &clip_id)?;
        } else {
            notes::check_polyphony(project, &clip_id, &compiled)?;
        }
    }
    // T-FIX-2021190: the proposal title counts *effective* ops only.
    // Same-value ops dropped at compile time (e.g. a setParam delta
    // clamped at the boundary it already sits on) are disclosed by the
    // `noOp` / clamp warnings, not by inflating the title past
    // `opCount`/`opSummary`.
    let mut note_level = note_ops.iter().filter(|op| op.is_note_level()).count();
    let mut routing_level = note_ops.iter().filter(|op| op.is_routing_level()).count();
    let mut section_level = note_ops.iter().filter(|op| op.is_section_level()).count();
    let mut scene_level = note_ops.iter().filter(|op| op.is_scene_level()).count();
    let mut track_entity_level = note_ops
        .iter()
        .filter(|op| op.is_track_entity_level())
        .count();
    let mut device_level = note_ops.iter().filter(|op| op.is_device_level()).count();
    let mut track_level = note_ops.len()
        - note_level
        - routing_level
        - section_level
        - scene_level
        - track_entity_level
        - device_level;
    for dropped_index in &no_op_op_indices {
        // The dropped op's category via its submitted index; expanded
        // ops share their submitted op's kind, so the first match names
        // the category. Saturating: a compile-internal expansion drop
        // must never underflow the title counts.
        let representative = note_ops
            .iter()
            .zip(op_origins.iter())
            .find(|(_, origin)| origin.source_index == *dropped_index)
            .map(|(op, _)| op)
            .or_else(|| note_ops.get(*dropped_index));
        let Some(op) = representative else { continue };
        let slot = if op.is_note_level() {
            &mut note_level
        } else if op.is_routing_level() {
            &mut routing_level
        } else if op.is_section_level() {
            &mut section_level
        } else if op.is_scene_level() {
            &mut scene_level
        } else if op.is_track_entity_level() {
            &mut track_entity_level
        } else if op.is_device_level() {
            &mut device_level
        } else {
            &mut track_level
        };
        *slot = slot.saturating_sub(1);
    }
    let effective_op_count = note_level
        + routing_level
        + section_level
        + scene_level
        + track_entity_level
        + device_level
        + track_level;
    let mut description = if removing_clip {
        format!("取走片段池条目: {clip_id}")
    } else if removing_track {
        format!(
            "取走音轨: {}",
            removed_track.expect("removing_track 蕴含批里只有一条 removeTrack")
        )
    } else if note_ops.is_empty() || effective_op_count == 0 {
        placement_description
    } else if routing_level == effective_op_count {
        format!("路由级编辑: {routing_level} 步")
    } else if section_level == effective_op_count {
        format!("段落级编辑: {section_level} 步")
    } else if scene_level == effective_op_count {
        format!("场景级编辑: {scene_level} 步")
    } else if device_level == effective_op_count {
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
    let envelope_target = if removing_track {
        removed_track.expect("removing_track 蕴含批里只有一条 removeTrack")
    } else if let Some(notes::PlacementEdit::MoveBatch { moves, .. }) = &placement {
        moves.first().map_or(track_id, |item| item.placement_id)
    } else if needs_clip {
        clip_id
    } else {
        track_id
    };
    // Self-addressed batches (for example `setClipGain` naming only its
    // clip, with no envelope track) leave the envelope ids at the zero
    // placeholder; name the first op target instead so the pending
    // proposal description never carries the all-zero id
    // (ISS-MYBU9JCL-FB826E).
    let title_target = if envelope_target == EntityId::default() {
        proposal::first_op_target_id(compiled.iter()).unwrap_or_else(|| {
            compiled
                .first()
                .map_or_else(|| "ops".to_owned(), |op| op.name().to_owned())
        })
    } else {
        envelope_target.to_canonical_string()
    };
    let pre_auto_len = compiled.len();
    let auto_loaded =
        preset::auto_load_default_presets(&domain.embedded_presets, project, &mut compiled);
    if compiled.len() > pre_auto_len
        && let Some(sim) = simulated.as_mut()
    {
        for op in &compiled[pre_auto_len..] {
            if op.apply(sim).is_err() {
                simulated = None;
                break;
            }
        }
    }
    if !auto_loaded.is_empty() {
        let names: Vec<String> = auto_loaded
            .iter()
            .map(|(target, id)| format!("音轨 {target} ← {id}"))
            .collect();
        description.push_str(&format!("；自动加载默认预制：{}", names.join("、")));
    }
    transform_warnings.extend(pitch_bandlimit::clip_pitch_bandlimit_warnings(
        domain,
        project,
        &compiled,
        project.audio_config.sample_rate.hz(),
    ));
    if compiled.is_empty() && (placement_noop || (!note_ops.is_empty() && placement.is_none())) {
        let message = if no_op_count > 0 {
            let count = no_op_count.to_string();
            domain.locale().render(Msg::NoOpAllSkipped, &[&count])
        } else {
            domain.locale().render(Msg::NoOpAllSame, &[])
        };
        // T-FIX-2021027: a delta clamped at the boundary it already sits
        // on compiles to a no-op, but the clamp itself must still be
        // disclosed next to the noOp warning.
        let mut warnings = vec![no_op_warning(no_op_count, &no_op_op_indices, message)];
        warnings.extend(
            transform_warnings
                .iter()
                .filter(|w| w.get("code").and_then(Value::as_str) == Some("setParamDeltaClamped"))
                .cloned(),
        );
        let mut data = serde_json::json!({
            "applied": false,
            "unchanged": true,
            // T-FIX-2021009：与提案回执同口径明示工程未变、未建提案，
            // 避免调用方把 no-op 误读为已落地的 projectUnchanged=false。
            "projectUnchanged": true,
            // T-FIX-2021094：与落地回执同口径明示未建任何东西，
            // 规格要求同值 no-op 回 created:false 而非缺字段。
            "created": false,
            "proposalCreated": false,
            "opCount": 0,
            "noOpCount": no_op_count,
            "affectedNoteCount": 0,
            "warnings": warnings,
            "commitCount": domain.commit_count(),
            "resolvedIds": Value::Object(resolved_ids),
        });
        // T-FIX-2021231: an all-on-grid quantizeClip compiles to zero
        // ops and lands here; account for every scoped note so the
        // no-op receipt carries the same changed/unchanged/deleted
        // counts as a partial-move receipt (changed 0, unchanged =
        // scoped total) instead of omitting the fields.
        let quantize_scoped = notes::quantize_scoped_note_keys(project, &clip_id, &note_ops);
        if !quantize_scoped.is_empty()
            && let Some(object) = data.as_object_mut()
        {
            object.insert("changedNoteCount".to_owned(), Value::from(0));
            object.insert(
                "unchangedNoteCount".to_owned(),
                Value::from(quantize_scoped.len()),
            );
            object.insert("deletedNoteCount".to_owned(), Value::from(0));
        }
        // T-FIX-2021034: the at-boundary clamp echo rides along too, so
        // resolvedParams discloses previous/applied/clamped exactly like
        // a landed clamp instead of vanishing with the no-op.
        if !param_echoes.is_empty()
            && let Some(object) = data.as_object_mut()
        {
            insert_bounded_resolved_params(object, &param_echoes);
        }
        return Ok(Plan::Query { data });
    }
    if no_op_count > 0 {
        transform_warnings.push(no_op_warning(no_op_count, &no_op_op_indices, {
            let count = no_op_count.to_string();
            domain.locale().render(Msg::NoOpPartiallySkipped, &[&count])
        }));
    }
    let added_notes = added_note_receipts(&compiled);
    let quantize_scoped = notes::quantize_scoped_note_keys(project, &clip_id, &note_ops);
    let note_mutation =
        note_mutation_summary(project, simulated.as_ref(), &compiled, &quantize_scoped);
    let mutation_warnings = note_mutation.warnings();
    let receipt = ReceiptRequest {
        clip_id: needs_clip.then_some(clip_id),
        placement: match &placement {
            Some(notes::PlacementEdit::Add(placement)) => Some((track_id, placement.id)),
            Some(notes::PlacementEdit::Move {
                placement_id,
                target_track_id,
                ..
            }) => Some((*target_track_id, *placement_id)),
            Some(notes::PlacementEdit::MoveBatch { moves, .. }) if moves.len() == 1 => {
                Some((moves[0].target_track_id, moves[0].placement_id))
            }
            Some(notes::PlacementEdit::Swap {
                placement_id,
                other_track_id,
                ..
            }) => Some((*other_track_id, *placement_id)),
            _ => None,
        },
        placement_batch: match &placement {
            Some(notes::PlacementEdit::MoveBatch { moves, delta_tick }) => {
                let target = moves
                    .first()
                    .map(|item| item.target_track_id)
                    .filter(|target| moves.iter().all(|item| item.target_track_id == *target));
                Some((moves.len(), *delta_tick, target))
            }
            _ => None,
        },
        placement_removed: match &placement {
            Some(notes::PlacementEdit::Remove { removals }) => Some(removals.len()),
            _ => None,
        },
        placement_impact: placement_impact_receipt(project, &compiled),
        placement_results: placement_batch_results(
            project,
            placement.as_ref(),
            &placement_warnings,
        ),
        added_notes,
        note_mutation,
    };
    // T-FIX-2020329：纯 placement move + autoMerge:true 走固定成本快路径，
    // 不克隆工程、不全量 validate/digest，回执保持紧凑（与 placement 总数解耦）。
    let fast_move = match &placement {
        Some(notes::PlacementEdit::Move {
            placement_id,
            previous_start_tick,
            new_start_tick,
            target_track_id,
        }) if note_ops.is_empty() => Some((
            vec![notes::PlacementMove {
                track_id,
                target_track_id: *target_track_id,
                placement_id: *placement_id,
                previous_start_tick: *previous_start_tick,
                new_start_tick: *new_start_tick,
            }],
            0_i64,
            false,
        )),
        Some(notes::PlacementEdit::MoveBatch { moves, delta_tick }) if note_ops.is_empty() => {
            Some((moves.clone(), *delta_tick, delta_move))
        }
        _ => None,
    };
    if let Some((moves, delta_tick, relative)) = fast_move
        && auto_loaded.is_empty()
        && !arg_bool(call, "dryRun", false)
        && arg_bool(call, "autoMerge", false)
        && !include_ops(call)
    {
        let merge_commit_message = arg_str(call, "mergeCommitMessage").map(str::to_owned);
        validate_commit_message("mergeCommitMessage", merge_commit_message.as_deref())?;
        // T-FIX-2020903: `precheck`, not bare `precondition` — the latter
        // skips the frozen-track guard, so a move touching a frozen track
        // passed planning, created the proposal branch/commit, and only
        // failed at merge time, leaving an open conflict proposal and a
        // history commit behind a `stateChanged:false` receipt.
        for op in &compiled {
            op.precheck(project)
                .map_err(|failure| error::from_model("placement shift precheck", &failure))?;
        }
        let base_commit = domain.active_head().ok_or_else(|| {
            Fault::conflict_msg("main branch has no head commit (commit graph not initialized)")
        })?;
        let resolved_ids_value = Value::Object(resolved_ids);
        return Ok(Plan::Propose {
            draft: Box::new(ProposalDraft {
                kind: "notes",
                title: format!("edit_notes {title_target}"),
                description: description.clone(),
                ops: compiled.clone(),
                base_commit,
                base_undone: domain.undo_state().undone(),
                base_digest: String::new(),
                base_transform_clip_ids: BTreeSet::new(),
            }),
            include_ops: false,
            warnings: {
                let mut warnings = transform_warnings;
                warnings.extend(placement_warnings);
                warnings.extend(placement_cue_impact_warnings(project, &compiled));
                warnings
            },
            auto_merge: true,
            merge_commit_message,
            sfz_load: None,
            sampler_warnings: Vec::new(),
            param_echoes,
            clip_receipt: None,
            sound_sources: None,
            resolved_ids: resolved_ids_value.clone(),
            fast_placement_move: Some(Box::new(PlacementMoveFast {
                moves,
                delta_tick,
                relative,
                resolved_ids: resolved_ids_value,
                receipt_clip_id: needs_clip.then_some(clip_id),
            })),
            fast_edit: None,
            preset_snapshot: None,
            preset_source: None,
        });
    }
    // ISS-MY88NOJA-AE5998：单写（摆放新增 / 音轨元数据）且 autoMerge:true 时
    // 走增量校验 + 直接提交：不克隆整工程、不重扫整个 clip pool 做全量
    // validate()/digest，也不走提案→合并的两次模拟；校验语义与误写拒绝仍
    // 逐条经 Op::precheck，非法载荷照常响亮报错。
    let fast_edit_eligible = !arg_bool(call, "dryRun", false)
        && arg_bool(call, "autoMerge", false)
        && !include_ops(call)
        && auto_loaded.is_empty()
        && !creating
        && ((note_ops.is_empty()
            && matches!(&placement, Some(notes::PlacementEdit::Add(_)))
            && matches!(compiled.as_slice(), [Op::AddClipPlacement { .. }]))
            || (placement.is_none()
                && !note_ops.is_empty()
                && compiled
                    .iter()
                    .all(|op| matches!(op, Op::SetTrackName { .. } | Op::SetTrackColor { .. }))));
    if fast_edit_eligible {
        validate_fast_edit(project, &compiled)?;
        let merge_commit_message = arg_str(call, "mergeCommitMessage").map(str::to_owned);
        validate_commit_message("mergeCommitMessage", merge_commit_message.as_deref())?;
        let base_commit = domain
            .active_head()
            .ok_or_else(|| Fault::conflict_msg("主分支没有头提交（提交图谱未初始化）"))?;
        let merge_warnings = proposal_warnings(
            project,
            project,
            &compiled,
            domain.active.as_ref().map(|active| active.path.as_path()),
            domain.locale(),
        );
        let mut warnings = merge_warnings.clone();
        warnings.extend(transform_warnings);
        warnings.extend(mutation_warnings);
        return Ok(Plan::Propose {
            draft: Box::new(ProposalDraft {
                kind: "notes",
                title: format!("edit_notes {title_target}"),
                description,
                ops: compiled,
                base_commit,
                base_undone: domain.undo_state().undone(),
                base_digest: String::new(),
                base_transform_clip_ids: BTreeSet::new(),
            }),
            include_ops: false,
            warnings,
            auto_merge: true,
            merge_commit_message,
            sfz_load: None,
            sampler_warnings: Vec::new(),
            param_echoes,
            clip_receipt: None,
            sound_sources: None,
            resolved_ids: Value::Object(resolved_ids),
            fast_placement_move: None,
            fast_edit: Some(Box::new(FastEdit {
                receipt,
                merge_warnings,
            })),
            preset_snapshot: None,
            preset_source: None,
        });
    }
    let base_transform_clip_ids = notes::expanded_transform_clip_ids(&note_ops, clip_id);
    let mut plan = propose_draft_with_receipt_and_sim(
        domain,
        project,
        "notes",
        description,
        format!("edit_notes {title_target}"),
        compiled,
        call,
        receipt,
        simulated,
    )?;
    if let Plan::Propose {
        draft,
        param_echoes: echoes_slot,
        resolved_ids: ids_slot,
        warnings: warnings_slot,
        ..
    } = &mut plan
    {
        draft.base_transform_clip_ids = base_transform_clip_ids;
        *echoes_slot = param_echoes;
        *ids_slot = Value::Object(resolved_ids);
        warnings_slot.extend(transform_warnings);
        warnings_slot.extend(mutation_warnings);
    }
    Ok(plan)
}

/// `mappings` 合法形状提示（T-FIX-2020992）：非法形状报错必须带正确形状，
/// 与 `tools/list` 的 items 子 schema 同一份变体/字段清单。
const MACRO_MAPPINGS_SHAPE_HINT: &str = "mappings 每项 = {\"target\": <单键变体对象>, \"depth\": <数字>}，target 变体与必填字段 (snake_case): TrackVolume{track_id} / TrackPan{track_id} / SendGain{track_id, edge_id} / DeviceParam{track_id, slot_index, param_index} / Macro{track_id, macro_index} / MidiCc{track_id, controller, channel?}；例 {\"target\":{\"SendGain\":{\"track_id\":\"…\",\"edge_id\":\"…\"}},\"depth\":0.5}；缺省或 null = 不动映射";

/// `set_macro` 的 `mappings[]` 闭形状校验（ISS-MY9POF9V-649677）：
/// item 层与 `target` 变体内部的未知键必须响亮拒绝并指名，与顶层参数
/// 闭形状一致；serde 反序列化会静默丢弃未知键，拼写错误因此假成功。
fn reject_unknown_macro_mapping_keys(raw: &Value) -> Result<(), Fault> {
    fn target_fields(variant: &str) -> Option<&'static [&'static str]> {
        Some(match variant {
            "TrackVolume" | "TrackPan" => &["track_id"],
            "SendGain" => &["track_id", "edge_id"],
            "DeviceParam" => &["track_id", "slot_index", "param_index"],
            "Macro" => &["track_id", "macro_index"],
            "MidiCc" => &["track_id", "controller", "channel"],
            _ => return None,
        })
    }
    let Some(items) = raw.as_array() else {
        // 非数组形状交给随后的 serde 解析响亮报错。
        return Ok(());
    };
    let mut unknown: Vec<String> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Some(object) = item.as_object() else {
            continue;
        };
        for key in object.keys() {
            if !matches!(key.as_str(), "target" | "depth") {
                unknown.push(format!("mappings[{index}].{key}"));
            }
        }
        if let Some(target) = object.get("target").and_then(Value::as_object) {
            for (variant, inner) in target {
                if let (Some(allowed), Some(inner)) = (target_fields(variant), inner.as_object()) {
                    for key in inner.keys() {
                        if !allowed.contains(&key.as_str()) {
                            unknown.push(format!("mappings[{index}].target.{variant}.{key}"));
                        }
                    }
                }
            }
        }
    }
    if unknown.is_empty() {
        return Ok(());
    }
    Err(fault_json!(
        invalid_param,
        format!(
            "`mappings` 含不支持的键: {}; item 只支持 target/depth, target 变体内部只支持该变体的字段",
            unknown.join(", ")
        ),
        "reason": "unknownMacroMappingField",
        "field": "mappings",
        "unsupportedFields": unknown,
        "supportedFields": ["target", "depth"],
        "hint": MACRO_MAPPINGS_SHAPE_HINT,
    ))
}

/// `yeban_set_macro`。
fn plan_set_macro(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let track_ref = name_refs::resolve_track_required(project, &call.arguments, domain.locale())?;
    let track_id = track_ref.id;
    let macro_index = arg_u64(call, "macroIndex")?
        .ok_or_else(|| Fault::invalid_param_msg("`macroIndex` 是必填参数"))?;
    let macro_index = usize::try_from(macro_index)
        .map_err(|_| Fault::invalid_param_msg("`macroIndex` 超出 usize 表示范围"))?;
    let value = call
        .arguments
        .get("value")
        .and_then(Value::as_f64)
        .ok_or_else(|| Fault::invalid_param_msg("`value` 必须是数字"))?;
    #[allow(clippy::cast_possible_truncation)]
    let value = value as f32;
    let (ops, pre_simulated) = match call.arguments.get("mappings") {
        None | Some(Value::Null) => {
            let macro_plan = macros::plan(project, &track_id, macro_index, value)?;
            (macro_plan.ops, macro_plan.simulated.map(|sim| (sim, true)))
        }
        Some(raw) => {
            reject_unknown_macro_mapping_keys(raw)?;
            let new_mappings: Vec<MacroMapping> =
                serde_json::from_value(raw.clone()).map_err(|error| {
                    fault_json!(invalid_param, format!("`mappings` 解析失败: {error}"), "detail": error.to_string(), "field": "mappings", "hint": MACRO_MAPPINGS_SHAPE_HINT)
                })?;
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
            (ops, None)
        }
    };
    // T-FIX-2021209 (ISS-MYC9K018-29D6D9): a same-value set_macro (incl.
    // 0.0 -> -0.0, an identical mappings replace, or clearing already-empty
    // mappings) used to commit dead history steps with warnings=[] and a
    // dryRun claiming wouldChangeState while the digest stayed put. When
    // the simulated result equals the current project the call is a
    // disclosed no-op, mirroring the setParam same-value shape; a stale or
    // missing cascade point makes the simulation differ, so that call
    // still lands for real.
    let (simulated, already_validated) = match pre_simulated {
        Some((sim, validated)) => (sim, validated),
        None => {
            let mut sim = project.clone();
            Op::Batch {
                ops: ops.clone(),
                description: format!("set_macro {track_id}#{macro_index}"),
            }
            .apply(&mut sim)
            .map_err(|failure| error::from_model("proposal simulation", &failure))?;
            (sim, false)
        }
    };
    if simulated == *project {
        // Keep autoMerge argument validation loud on the no-op path too.
        parse_auto_merge_args(call)?;
        let digest = match domain.project_digest() {
            Some(digest) => digest,
            None => store::digest_of_project(project)?,
        };
        return Ok(Plan::Query {
            data: serde_json::json!({
                "applied": false,
                "unchanged": true,
                "projectUnchanged": true,
                "created": false,
                "proposalCreated": false,
                "pendingMerge": false,
                "opCount": 0,
                "noOpCount": ops.len(),
                "trackId": track_id.to_canonical_string(),
                "macroIndex": macro_index,
                "value": value,
                "projectDigest": digest,
                "commitCount": domain.commit_count(),
                "resolvedIds": track_ref.echo_value(),
                "warnings": [{
                    "code": "noOp",
                    "count": ops.len(),
                    "message": "宏值与映射已是目标状态，未创建历史提交（no-op）",
                }],
            }),
        });
    }
    let mut plan = propose_draft_with_sim(
        domain,
        project,
        kinds::MACRO,
        format!("宏调整: 音轨 {track_id} 宏 #{macro_index} → {value}"),
        format!("set_macro {track_id}#{macro_index}"),
        ops,
        call,
        Some((simulated, already_validated)),
    )?;
    if let Plan::Propose {
        resolved_ids: slot, ..
    } = &mut plan
    {
        *slot = track_ref.echo_value();
    }
    Ok(plan)
}

/// `yeban_move_track`（提案路径；`autoMerge: true` 可一次调用落 main）。
fn move_track_target_out_of_bounds(
    locale: Locale,
    track_text: &str,
    old_index: usize,
    new_index: usize,
    track_count: usize,
) -> Fault {
    fault_json!(index_out_of_bounds, locale.render(
            Msg::TargetOutOfBounds,
            &[
                &new_index.to_string(),
                &track_count.to_string(),
                &if track_count == 0 {
                    locale.render(Msg::NoValidPosition, &[])
                } else {
                    format!("0..={}", track_count - 1)
                },
            ],
        ), "trackId": track_text,
            "oldIndex": old_index,
            "newIndex": new_index,
            "trackCount": track_count,
            "validRange": if track_count == 0 {
                Value::Null
            } else {
                serde_json::json!({ "min": 0, "max": track_count - 1 })
            },
            "hint": locale.render(Msg::TargetOutOfBoundsHint, &[]),)
}

fn move_tree_order_fault(locale: Locale, message: impl Into<String>, detail: Value) -> Fault {
    let mut payload = Map::new();
    payload.insert("reason".to_owned(), Value::from("invalidTreeOrder"));
    if let Value::Object(fields) = detail {
        payload.extend(fields);
    }
    payload.insert(
        "nextStep".to_owned(),
        Value::from(locale.render(Msg::TreeOrderNextStep, &[])),
    );
    Fault::invalid_param(message, Value::Object(payload))
}

fn move_unknown_key_fault(locale: Locale, location: String, key: &str) -> Fault {
    let accepted = serde_json::json!(["trackId", "trackName", "trackIndex", "newIndex"]);
    let mut data = Map::new();
    data.insert("reason".to_owned(), Value::from("unknownParam"));
    data.insert("location".to_owned(), Value::from(location));
    data.insert("received".to_owned(), Value::from(key));
    data.insert("accepted".to_owned(), accepted.clone());
    data.insert(
        "nextStep".to_owned(),
        serde_json::json!({
            "action": locale.render(Msg::UnknownMoveFieldNextStep, &[]),
            "accepted": accepted,
        }),
    );
    Fault::implementation(
        ErrorObject::new(INVALID_PARAMS, locale.render(Msg::UnknownMoveField, &[key]))
            .with_data(Value::Object(data)),
    )
}

fn subtree_ids(project: &YebanProjectV1, root: EntityId, order: &[EntityId]) -> Vec<EntityId> {
    // Children index built once: O(n log n) instead of rescanning the whole
    // order for every descendant (T-FIX-2020344).
    let mut children: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
    for &candidate in order {
        if let Some(parent) = project
            .tracks
            .get(&candidate)
            .and_then(|track| track.folder_id)
        {
            children.entry(parent).or_default().push(candidate);
        }
    }
    fn visit(
        children: &BTreeMap<EntityId, Vec<EntityId>>,
        parent: EntityId,
        out: &mut Vec<EntityId>,
    ) {
        if let Some(direct) = children.get(&parent) {
            for &child in direct {
                out.push(child);
                visit(children, child, out);
            }
        }
    }
    let mut out = vec![root];
    visit(&children, root, &mut out);
    out
}

fn validate_tree_order(
    locale: Locale,
    project: &YebanProjectV1,
    order: &[EntityId],
) -> Result<(), Fault> {
    // Single stack scan (T-FIX-2020344): parent-before-descendant plus
    // subtree contiguity is exactly "each track's parent is the nearest
    // enclosing open folder". O(n log n) for the position index, O(n) scan,
    // replacing the per-root subtree rescans.
    let mut position = BTreeMap::new();
    for (idx, id) in order.iter().enumerate() {
        position.insert(*id, idx);
    }
    let mut stack: Vec<EntityId> = Vec::new();
    for (idx, id) in order.iter().enumerate() {
        let Some(track) = project.tracks.get(id) else {
            return Err(Fault::invalid_param_msg(
                locale.render(Msg::TrackOrderMissingTrack, &[&id.to_string()]),
            ));
        };
        let parent = track.folder_id;
        if let Some(parent_id) = parent {
            let Some(&parent_idx) = position.get(&parent_id) else {
                return Err(move_tree_order_fault(
                    locale,
                    locale.render(
                        Msg::TreeParentMissing,
                        &[&id.to_string(), &parent_id.to_string()],
                    ),
                    serde_json::json!({"trackId": id.to_canonical_string(), "parentId": parent_id.to_canonical_string(), "index": idx}),
                ));
            };
            if parent_idx >= idx {
                return Err(move_tree_order_fault(
                    locale,
                    locale.render(
                        Msg::TreeChildBeforeParent,
                        &[
                            &id.to_string(),
                            &parent_id.to_string(),
                            &idx.to_string(),
                            &parent_idx.to_string(),
                        ],
                    ),
                    serde_json::json!({"trackId": id.to_canonical_string(), "parentId": parent_id.to_canonical_string(), "index": idx, "parentIndex": parent_idx}),
                ));
            }
        }
        while stack.last().is_some_and(|top| Some(*top) != parent) {
            stack.pop();
        }
        if let Some(parent_id) = parent
            && stack.last() != Some(&parent_id)
        {
            return Err(move_tree_order_fault(
                locale,
                locale.render(
                    Msg::TreeSubtreeNotContiguous,
                    &[&parent_id.to_string(), &id.to_string(), &idx.to_string()],
                ),
                serde_json::json!({
                    "folderId": parent_id.to_canonical_string(),
                    "trackId": id.to_canonical_string(),
                    "index": idx,
                }),
            ));
        }
        stack.push(*id);
    }
    Ok(())
}

fn plan_order_transition(working: &mut Vec<EntityId>, target: &[EntityId], ops: &mut Vec<Op>) {
    // Minimal move set (T-FIX-2020344): keep a longest subsequence of the
    // target that already appears in the same relative order in `working`
    // (LIS over working positions), move only the rest. A rotate-one is
    // one op instead of n-1 shifted ops; each emitted op carries the
    // sequential old_index at emission time.
    let position: BTreeMap<EntityId, usize> = working
        .iter()
        .enumerate()
        .map(|(idx, id)| (*id, idx))
        .collect();
    let seq: Vec<usize> = target
        .iter()
        .map(|id| *position.get(id).expect("validated permutation"))
        .collect();
    // Patience LIS with parent pointers, O(n log n).
    let mut tails: Vec<usize> = Vec::new(); // indices into seq
    let mut parent: Vec<Option<usize>> = vec![None; seq.len()];
    for (i, &value) in seq.iter().enumerate() {
        let slot = tails.partition_point(|&t| seq[t] < value);
        if slot > 0 {
            parent[i] = Some(tails[slot - 1]);
        }
        if slot == tails.len() {
            tails.push(i);
        } else {
            tails[slot] = i;
        }
    }
    let mut kept = vec![false; seq.len()];
    let mut cursor = tails.last().copied();
    while let Some(i) = cursor {
        kept[i] = true;
        cursor = parent[i];
    }
    for (target_index, &target_id) in target.iter().enumerate() {
        if kept[target_index] {
            continue;
        }
        let old_index = working
            .iter()
            .position(|id| *id == target_id)
            .expect("validated permutation");
        let moved = working.remove(old_index);
        let new_index = if target_index == 0 {
            0
        } else {
            let prev_id = target[target_index - 1];
            working
                .iter()
                .position(|id| *id == prev_id)
                .expect("validated permutation")
                + 1
        };
        working.insert(new_index, moved);
        if old_index != new_index {
            ops.push(Op::MoveTrack {
                track_id: target_id,
                old_index,
                new_index,
            });
        }
    }
    debug_assert_eq!(working.as_slice(), target);
}

/// Applies one sequential move to `working`, emitting its op(s) directly:
/// a leaf move is exactly one `Op::MoveTrack` (never a shifted-op fan-out);
/// a folder block goes through the minimal transition. `has_folders`
/// lets folder-free projects skip tree validation entirely.
#[allow(clippy::too_many_arguments)] // locale 加入后 8 参；打包成结构体只为过 lint 不划算
fn apply_move_request(
    locale: Locale,
    project: &YebanProjectV1,
    working: &mut Vec<EntityId>,
    track_id: EntityId,
    new_index: usize,
    label: &str,
    has_folders: bool,
    ops: &mut Vec<Op>,
) -> Result<bool, Fault> {
    let Some(old_index) = working.iter().position(|id| *id == track_id) else {
        // Not in display order: only the master bus itself earns the
        // master-bus reason; an id that does not exist is trackNotFound
        // (T-FIX-2020344, matching the single form).
        if track_id == project.master_bus_track_id {
            return Err(fault_json!(
                conflict,
                locale.render(Msg::MasterBusCannotMove, &[&track_id.to_string()]),
                "trackId": track_id.to_canonical_string(),
                "reason": "masterBusTrackCannotBeMoved",
                "field": format!("{label}.trackId"),
            ));
        }
        return Err(fault_json!(
            track_not_found,
            locale.render(Msg::TrackDoesNotExist, &[&track_id.to_string()]),
            "trackId": track_id.to_canonical_string(),
            "reason": "trackNotFound",
            "field": format!("{label}.trackId"),
            "hint": locale.render(Msg::TrackNotFoundHint, &[]),
        ));
    };
    let block = if has_folders {
        subtree_ids(project, track_id, working)
    } else {
        vec![track_id]
    };
    if block.len() > 1 {
        let max_start = working.len().saturating_sub(block.len());
        if new_index > max_start {
            return Err(Fault::invalid_param(
                locale.render(
                    Msg::FolderSubtreeOutOfBounds,
                    &[
                        &track_id.to_string(),
                        &block.len().to_string(),
                        &new_index.to_string(),
                        &max_start.to_string(),
                    ],
                ),
                serde_json::json!({
                    "reason": "folderSubtreeOutOfBounds",
                    "trackId": track_id.to_canonical_string(),
                    "oldIndex": old_index,
                    "newIndex": new_index,
                    "subtreeSize": block.len(),
                    "validRange": {"min": 0, "max": max_start},
                }),
            ));
        }
        if new_index == old_index {
            return Ok(true);
        }
        let mut target = working.clone();
        target.retain(|id| !block.contains(id));
        let insert_at = new_index;
        for (offset, id) in block.iter().enumerate() {
            target.insert(insert_at + offset, *id);
        }
        validate_tree_order(locale, project, &target)?;
        let mut before = working.clone();
        plan_order_transition(&mut before, &target, ops);
        *working = target;
        return Ok(false);
    }
    if new_index >= working.len() {
        return Err(move_track_target_out_of_bounds(
            locale,
            &track_id.to_canonical_string(),
            old_index,
            new_index,
            working.len(),
        ));
    }
    if new_index == old_index {
        return Ok(true);
    }
    if has_folders {
        let mut target = working.clone();
        let moved = target.remove(old_index);
        target.insert(new_index, moved);
        validate_tree_order(locale, project, &target).map_err(|fault| {
            if let Fault::Domain {
                data: Some(Value::Object(mut map)),
                ..
            } = fault
            {
                map.insert("moveLabel".to_owned(), Value::from(label));
                map.insert(
                    "trackId".to_owned(),
                    Value::from(track_id.to_canonical_string()),
                );
                map.insert("oldIndex".to_owned(), Value::from(old_index));
                map.insert("newIndex".to_owned(), Value::from(new_index));
                Fault::invalid_param(
                    locale.render(
                        Msg::TreeOrderBreak,
                        &[&track_id.to_string(), &new_index.to_string()],
                    ),
                    Value::Object(map),
                )
            } else {
                fault
            }
        })?;
        *working = target;
    } else {
        let moved = working.remove(old_index);
        working.insert(new_index, moved);
    }
    ops.push(Op::MoveTrack {
        track_id,
        old_index,
        new_index,
    });
    Ok(false)
}

/// `moves` 形状错误（非数组 / 空数组）：`moves` 在工具规格里是可选字段
/// （与单轨形、`trackOrder` 三选一），若只报一句无结构化 data 的消息，
/// 恢复层会把被拒的 `moves` 当可选字段删掉，合成
/// `nextStep.arguments={}` 并称 default applies——字面重放又报缺音轨
/// 寻址，nextStep 不可执行（ISS-MYB0FG0R-F49651）。故自带结构化
/// 故障：nextStep 保留调用方的 `autoMerge`/`includeOps`，`moves`
/// 给一项占位寻址并标 `needsReplacement`，不臆造真实音轨或目标位置。
fn moves_shape_fault(locale: Locale, call: &ToolCall, message: String, reason: &str) -> Fault {
    let mut arguments = Map::new();
    for key in ["autoMerge", "includeOps"] {
        if let Some(value) = call.arguments.get(key) {
            arguments.insert(key.to_owned(), value.clone());
        }
    }
    arguments.insert(
        "moves".to_owned(),
        serde_json::json!([{"trackId": "<replace>", "newIndex": "<replace>"}]),
    );
    fault_json!(
        invalid_param,
        message,
        "reason": reason,
        "field": "moves",
        "hint": locale.render(Msg::MovesShapeHint, &[]),
        "nextStep": {
            "tool": "yeban_move_track",
            "arguments": Value::Object(arguments),
            "needsReplacement": true,
            "placeholders": ["moves[0].trackId", "moves[0].newIndex"],
            "action": locale.render(Msg::MovesShapeNextStep, &[]),
        },
    )
}

fn plan_move_track(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let locale = domain.locale();
    let project = require_active(domain)?;
    let has_moves = call.arguments.contains_key("moves");
    let has_order = call.arguments.contains_key("trackOrder");
    let has_single = call.arguments.contains_key("trackId")
        || call.arguments.contains_key("trackName")
        || call.arguments.contains_key("trackIndex")
        || call.arguments.contains_key("newIndex");

    let has_folders = project
        .tracks
        .values()
        .any(|track| track.folder_id.is_some());
    if usize::from(has_moves) + usize::from(has_order) + usize::from(has_single) > 1
        && (has_moves || has_order)
    {
        return Err(Fault::invalid_param_msg(
            locale.render(Msg::MoveFormsExclusive, &[]),
        ));
    }

    if has_moves {
        let Some(Value::Array(items)) = call.arguments.get("moves") else {
            return Err(moves_shape_fault(
                locale,
                call,
                locale.render(Msg::MovesNotArray, &[]),
                "movesNotArray",
            ));
        };
        if items.is_empty() {
            return Err(moves_shape_fault(
                locale,
                call,
                locale.render(Msg::MovesEmpty, &[]),
                "movesEmpty",
            ));
        }
        let initial_order = project.display_track_ids();
        let mut working = initial_order.clone();
        let mut ops = Vec::new();
        // Same-index members are skipped, never silently: each one is named
        // in the receipt warnings (mixed batch) or in the rejection detail
        // (all-same-index batch), matching the single form's loud
        // alreadyAtTargetIndex (ISS-MYC8E2JI-565B92).
        let mut skipped_moves: Vec<Value> = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                return Err(Fault::invalid_param_msg(
                    locale.render(Msg::MovesItemNotObject, &[&idx.to_string()]),
                ));
            };
            for key in obj.keys() {
                if !matches!(
                    key.as_str(),
                    "trackId" | "trackName" | "trackIndex" | "newIndex"
                ) {
                    return Err(move_unknown_key_fault(
                        locale,
                        format!("arguments.moves[{idx}].{key}"),
                        key,
                    ));
                }
            }
            // Sequential semantics (schema: "Batch sequential moves"):
            // trackIndex resolves against the working order left by the
            // previous moves, not the pre-batch snapshot (T-FIX-2020344).
            let track_id = match obj.get("trackIndex") {
                Some(value) if !value.is_null() => {
                    let index = value.as_u64().ok_or_else(|| {
                        Fault::invalid_param_msg(
                            locale.render(Msg::MovesTrackIndexInvalid, &[&idx.to_string()]),
                        )
                    })?;
                    let index = usize::try_from(index).map_err(|_| {
                        Fault::invalid_param_msg(
                            locale.render(Msg::MovesTrackIndexTooLarge, &[&idx.to_string()]),
                        )
                    })?;
                    let resolved = working.get(index).copied().ok_or_else(|| {
                        fault_json!(index_out_of_bounds, locale.render(Msg::MovesTrackIndexOutOfBounds, &[&idx.to_string(), &index.to_string(), &working.len().to_string()]), "reason": "trackIndexOutOfBounds",
                            "field": format!("moves[{idx}].trackIndex"),
                            "trackIndex": index,
                            "trackCount": working.len(),
                            "hint": locale.render(Msg::MovesTrackIndexHint, &[]),)
                    })?;
                    if obj.contains_key("trackId") || obj.contains_key("trackName") {
                        let mut rest = obj.clone();
                        rest.remove("trackIndex");
                        let other =
                            name_refs::resolve_track_required(project, &rest, domain.locale())?;
                        if other.id != resolved {
                            return Err(
                                fault_json!(invalid_param, locale.render(Msg::TrackRefConflict, &[&idx.to_string(), &other.id.to_string(), &resolved.to_string()]), "reason": "trackRefConflict",
                                "field": format!("moves[{idx}]"),
                                "candidates": [other.id.to_canonical_string(), resolved.to_canonical_string()],
                                "hint": locale.render(Msg::TrackRefConflictHint, &[]),),
                            );
                        }
                    }
                    resolved
                }
                _ => name_refs::resolve_track_required(project, obj, domain.locale())?.id,
            };
            let new_index = match obj.get("newIndex").and_then(Value::as_u64) {
                Some(n) => usize::try_from(n).map_err(|_| {
                    Fault::invalid_param_msg(
                        locale.render(Msg::MovesNewIndexTooLarge, &[&idx.to_string()]),
                    )
                })?,
                None => {
                    return Err(Fault::invalid_param_msg(
                        locale.render(Msg::MovesNewIndexRequired, &[&idx.to_string()]),
                    ));
                }
            };
            let noop = apply_move_request(
                locale,
                project,
                &mut working,
                track_id,
                new_index,
                &format!("moves[{idx}]"),
                has_folders,
                &mut ops,
            )?;
            if noop {
                skipped_moves.push(serde_json::json!({
                    "code": "alreadyAtTargetIndex",
                    "severity": "warning",
                    "message": locale.render(
                        Msg::AlreadyAtTarget,
                        &[&track_id.to_string(), &new_index.to_string()],
                    ),
                    "reason": "alreadyAtTargetIndex",
                    "field": format!("moves[{idx}]"),
                    "moveIndex": idx,
                    "trackId": track_id.to_canonical_string(),
                    "trackName": project
                        .tracks
                        .get(&track_id)
                        .map_or(Value::Null, |track| Value::from(track.name.clone())),
                    "oldIndex": new_index,
                    "newIndex": new_index,
                    "skipped": true,
                }));
            }
        }
        if ops.is_empty() {
            return Err(fault_json!(
                invalid_param,
                locale.render(Msg::MovesAllNoop, &[]),
                "reason": "alreadyAtTargetIndex",
                "field": "moves",
                "skippedCount": skipped_moves.len(),
                "skippedMoves": skipped_moves,
            ));
        }
        // Sequential moves can cancel each other out (A 0→1 then 1→0):
        // reject the net-zero batch as a no-op instead of creating a dead
        // commit / undo step.
        if working == initial_order {
            return Err(fault_json!(
                invalid_param,
                locale.render(Msg::MovesAllNoop, &[]),
                "reason": "netZeroMoveBatch",
                "field": "moves",
                "skippedCount": skipped_moves.len(),
                "skippedMoves": skipped_moves,
                "hint": "moves 的顺序移动互相抵消，净结果与调用前一致；请去掉冗余往返移动"
            ));
        }
        let count = ops.len();
        let mut plan = propose_draft(
            domain,
            project,
            kinds::MOVE_TRACK,
            format!("batch move {count} track move(s)"),
            format!("batch_move_tracks count={count}"),
            ops,
            call,
        )?;
        if let Plan::Propose {
            warnings: warnings_slot,
            ..
        } = &mut plan
        {
            warnings_slot.extend(skipped_moves);
        }
        return Ok(plan);
    }

    if has_order {
        let Some(Value::Array(items)) = call.arguments.get("trackOrder") else {
            return Err(Fault::invalid_param_msg(
                locale.render(Msg::TrackOrderNotArray, &[]),
            ));
        };
        let mut working = project.display_track_ids();
        if items.len() != working.len() {
            return Err(Fault::invalid_param_msg(locale.render(
                Msg::TrackOrderLength,
                &[&working.len().to_string(), &items.len().to_string()],
            )));
        }
        let mut target_order = Vec::with_capacity(items.len());
        let mut seen = BTreeSet::new();
        for (idx, item) in items.iter().enumerate() {
            let Some(text) = item.as_str() else {
                return Err(Fault::invalid_param_msg(
                    locale.render(Msg::TrackOrderItemNotString, &[&idx.to_string()]),
                ));
            };
            let mut single_args = Map::new();
            if text.parse::<EntityId>().is_ok() {
                single_args.insert("trackId".to_owned(), Value::from(text));
            } else {
                single_args.insert("trackName".to_owned(), Value::from(text));
            }
            let track_ref =
                name_refs::resolve_track_required(project, &single_args, domain.locale())?;
            if track_ref.id == project.master_bus_track_id {
                return Err(fault_json!(
                    conflict,
                    locale.render(Msg::MasterBusCannotMove, &[&track_ref.id.to_string()]),
                    "trackId": track_ref.id.to_canonical_string(),
                    "reason": "masterBusTrackCannotBeMoved",
                    "field": format!("trackOrder[{idx}]"),
                ));
            }
            if !project.tracks.contains_key(&track_ref.id) {
                return Err(fault_json!(
                    track_not_found,
                    locale.render(Msg::TrackDoesNotExist, &[&track_ref.id.to_string()]),
                    "trackId": track_ref.id.to_canonical_string(),
                    "reason": "trackNotFound",
                    "field": format!("trackOrder[{idx}]"),
                    "hint": locale.render(Msg::TrackOrderNotFoundHint, &[]),
                ));
            }
            if !seen.insert(track_ref.id) {
                return Err(fault_json!(
                    invalid_param,
                    locale.render(Msg::DuplicateInTrackOrder, &[text]),
                    "trackId": track_ref.id.to_canonical_string(),
                    "reason": "duplicateTrackInOrder",
                    "field": format!("trackOrder[{idx}]"),
                    "hint": locale.render(Msg::DuplicateHint, &[]),
                ));
            }
            target_order.push(track_ref.id);
        }
        validate_tree_order(locale, project, &target_order)?;
        let mut ops = Vec::new();
        plan_order_transition(&mut working, &target_order, &mut ops);
        if ops.is_empty() {
            return Err(Fault::invalid_param_msg(
                locale.render(Msg::TrackOrderAlready, &[]),
            ));
        }
        let count = ops.len();
        return propose_draft(
            domain,
            project,
            kinds::MOVE_TRACK,
            format!("reorder {count} track move(s)"),
            format!("reorder_tracks count={count}"),
            ops,
            call,
        );
    }

    let track_ref = name_refs::resolve_track_required(project, &call.arguments, domain.locale())?;
    let track_id = track_ref.id;
    let new_index = arg_u64(call, "newIndex")?
        .ok_or_else(|| Fault::invalid_param_msg(locale.render(Msg::SingleNewIndexRequired, &[])))?;
    let new_index = usize::try_from(new_index)
        .map_err(|_| Fault::invalid_param_msg(locale.render(Msg::SingleNewIndexTooLarge, &[])))?;
    project
        .track(&track_id)
        .map_err(|error| error::from_model("音轨查找", &error))?;
    let mut working = project.display_track_ids();
    let old_index = working
        .iter()
        .position(|id| id == &track_id)
        .ok_or_else(|| {
            Fault::conflict(
                locale.render(Msg::MasterBusCannotMove, &[&track_id.to_string()]),
                serde_json::json!({
                    "trackId": track_id.to_canonical_string(),
                    "masterBusTrackId": project.master_bus_track_id.to_canonical_string(),
                    "reason": "masterBusTrackCannotBeMoved",
                    "hint": locale.render(Msg::MasterBusHint, &[]),
                }),
            )
        })?;
    if new_index == old_index {
        return Err(
            fault_json!(invalid_param, locale.render(Msg::AlreadyAtTarget, &[&track_id.to_string(), &old_index.to_string()]), "trackId": track_id.to_canonical_string(),
                "oldIndex": old_index,
                "newIndex": new_index,
                "reason": "alreadyAtTargetIndex",),
        );
    }
    let mut ops = Vec::new();
    let noop = apply_move_request(
        locale,
        project,
        &mut working,
        track_id,
        new_index,
        "single",
        has_folders,
        &mut ops,
    )?;
    if noop {
        return Err(
            fault_json!(invalid_param, locale.render(Msg::AlreadyAtTarget, &[&track_id.to_string(), &old_index.to_string()]), "trackId": track_id.to_canonical_string(),
                "oldIndex": old_index,
                "newIndex": new_index,
                "reason": "alreadyAtTargetIndex",),
        );
    }
    let mut plan = propose_draft(
        domain,
        project,
        kinds::MOVE_TRACK,
        format!("移轨：音轨 {track_id} 从位置 {old_index} → {new_index}"),
        format!("move_track {track_id} {old_index}->{new_index}"),
        ops,
        call,
    )?;
    if let Plan::Propose {
        resolved_ids: slot, ..
    } = &mut plan
    {
        *slot = track_ref.echo_value();
    }
    Ok(plan)
}

/// 预置自动化曲线（theory 侧镜像枚举）→ 模型 `CurveType`；生成路径
fn drum_automation_curve(curve: yeban_theory::DrumAutomationCurve) -> yeban_model::CurveType {
    match curve {
        yeban_theory::DrumAutomationCurve::Linear => yeban_model::CurveType::Linear,
        yeban_theory::DrumAutomationCurve::Exponential => yeban_model::CurveType::Exponential,
        yeban_theory::DrumAutomationCurve::Logarithmic => yeban_model::CurveType::Logarithmic,
        yeban_theory::DrumAutomationCurve::SCurve => yeban_model::CurveType::SCurve,
    }
}

/// 默认原声鼓组的绑定前可读性闸（`ISS-MX4BUT2B-07E8CC`）：SFZ 本身可解析，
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
            return Err(fault_json!(render_failed, format!(
                    "风格 `{style}` 的默认鼓组绑定失败：SFZ `{sfz_path}` 找不到；未绑定采样器、未报告生成成功。"
                ), "reason": "samplerUnreadable",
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
                    "hint": "默认鼓组必须能解析到 SFZ；装好采样包或修正 YEBAN_SAMPLE_LIBRARY 后重试。⛔ 本工具不会静默换音色或绑一个读不了的采样器。",));
        }
    };

    let probe = match sfz::probe_samples(&resolved) {
        Ok(probe) => probe,
        Err(fault) => {
            return Err(fault_json!(render_failed, format!(
                    "风格 `{style}` 的默认鼓组绑定失败：SFZ `{sfz_path}` 解析/读取失败（{}）；未绑定采样器、未报告生成成功。",
                    fault_message(&fault)
                ), "reason": "samplerUnreadable",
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
                    "hint": "默认鼓组 SFZ 必须可解析；修复/重装采样包后重试。",));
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
    Err(fault_json!(render_failed, format!(
            "风格 `{style}` 的默认鼓组采样不可读：SFZ `{sfz_path}` 解析到 {count} 个缺失/不可读样本；未绑定采样器、未报告生成成功。"
        ), "reason": "samplerUnreadable",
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
            "hint": "默认鼓组必须开箱可导出；按 nextSteps 安装采样包后重试。⛔ 本工具不会静默绑一个读不了的采样器，也不会静默换音色。",))
}

/// `yeban_generate_drum_pattern`（鼓机一期；提案路径，`autoMerge` 可一次调用落 main）。
fn plan_generate_drum_pattern(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project_path = domain.active_path().unwrap_or_else(|| Path::new("."));
    let style =
        arg_str(call, "style").ok_or_else(|| Fault::invalid_param_msg("`style` 是必填参数"))?;
    let preset = yeban_theory::factory_drum_style(style)
        .map_err(|error| Fault::invalid_param_msg(format!("风格预置 `{style}` 解析失败: {error}")))?
        .ok_or_else(|| {
            fault_json!(domain_with_data, ErrorCode::StyleNotFound, format!("没有名为 `{style}` 的鼓机风格预置"), "style": style,
                    "availableStyles": yeban_theory::factory_drum_style_ids(),)
        })?;
    let role = match call.arguments.get("loop") {
        None => yeban_theory::DrumLoopRole::MainA,
        Some(value) => value.as_str()
            .and_then(yeban_theory::DrumLoopRole::from_name)
            .ok_or_else(|| Fault::invalid_param_msg(format!("未知鼓机乐句 loop={value}；可用角色为 intro/main_a/main_b/sparse/busy/breakdown/drop/fill_phrase"),
            ))?,
    };
    let role_name = role.as_str();
    let project = require_active(domain)?;
    let knob = |name: &str, default: u64| -> Result<u8, Fault> {
        let raw = arg_u64(call, name)?.unwrap_or(default);
        u8::try_from(raw).ok().filter(|v| *v <= 100).ok_or_else(|| {
            Fault::invalid_param_msg(format!("`{name}` 必须是 0..=100 的整数, 实际收到 {raw}"))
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
            Fault::invalid_param_msg(format!("`bars` 必须是 1..=16 的整数, 实际收到 {bars_raw}"))
        })?;
    let swing = match arg_u64(call, "swingPermille")? {
        None => None,
        Some(raw) => Some(
            u16::try_from(raw)
                .ok()
                .filter(|v| (500..=1000).contains(v))
                .ok_or_else(|| {
                    Fault::invalid_param_msg(format!(
                        "`swingPermille` 必须是 500..=1000 的整数, 实际收到 {raw}"
                    ))
                })?,
        ),
    };
    let fill = arg_bool(call, "fill", true);
    let start_tick = arg_u64(call, "startTick")?.unwrap_or(0);
    let swing_resolved = swing.unwrap_or(preset.swing_permille);

    let uncovered = yeban_theory::uncovered_pattern_keys(&preset);
    if !uncovered.is_empty() {
        let lanes: Vec<String> = uncovered
            .iter()
            .map(|(role, key)| format!("{role}(key {key})"))
            .collect();
        return Err(Fault::invalid_param_msg(format!(
            "风格 `{style}` 的这些鼓道有击点但绑不到音色（生成会无声）: {}",
            lanes.join(", ")
        )));
    }

    let lane_violations = yeban_theory::lane_chain_generation_violations(&preset);
    if !lane_violations.is_empty() {
        return Err(Fault::invalid_param_msg(format!(
            "风格 `{style}` 的逐件链不可生成: {}",
            lane_violations.join("; ")
        )));
    }

    let requested_track =
        name_refs::resolve_track(project, &call.arguments, domain.locale())?.map(|r| r.id);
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
            notes::reject_non_content_placement_target(project, id, track)?;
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
                    let use_aux_room = bus.room.is_some()
                        && preset
                            .lane_chains
                            .iter()
                            .any(|lc| lc.room_send.is_some_and(|v| v > 0.0));
                    for (slot_index, spec) in
                        yeban_theory::drum_bus_device_specs_for_preset(bus, use_aux_room)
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
                                        param_id: None,
                                    })
                                    .collect(),
                                latency_samples: 0,
                                plugin: None,
                                ir_asset: None,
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
                    if use_aux_room && let Some(room) = &bus.room {
                        let room_id = ids::deterministic_id(&format!("drum-gen:room:{label}"));
                        ops.push(Op::AddTrack {
                            track: TrackV3 {
                                id: room_id,
                                name: format!("{} Drum Room", preset.name),
                                kind: yeban_model::TrackKind::AuxReturn,
                                volume_db: 0.0,
                                ..TrackV3::default()
                            },
                            index: None,
                        });
                        ops.push(Op::AddRoutingNode { node: room_id });
                        let room_spec = yeban_theory::drum_room_return_device_spec(room);
                        ops.push(Op::InsertDevice {
                            track_id: room_id,
                            slot_index: 0,
                            device: DeviceDefinition {
                                id: ids::deterministic_id(&format!("drum-gen:room-rev:{label}")),
                                name: room_spec.name.to_owned(),
                                kind: DeviceKind::InternalEffect,
                                bypassed: false,
                                params: room_spec
                                    .params
                                    .into_iter()
                                    .map(|(name, value)| yeban_model::ParameterValue {
                                        name,
                                        value,
                                        unit: None,
                                        param_id: None,
                                    })
                                    .collect(),
                                latency_samples: 0,
                                plugin: None,
                                ir_asset: None,
                            },
                        });
                        ops.push(Op::ConnectRouting {
                            edge: yeban_model::RoutingEdge {
                                id: ids::deterministic_id(&format!("drum-gen:room-to-bus:{label}")),
                                source_node: room_id,
                                destination_node: bus_id,
                                kind: yeban_model::RoutingKind::TrackToBus,
                                gain_db: None,
                                source_lane: None,
                                dest_lane: None,
                            },
                        });
                        for lc in &preset.lane_chains {
                            if let Some(send) = lc.room_send
                                && send > 0.0
                                && let Some(&first_key) = lc.keys.first()
                            {
                                let send_db = 20.0 * send.log10();
                                ops.push(Op::ConnectRouting {
                                    edge: yeban_model::RoutingEdge {
                                        id: ids::deterministic_id(&format!(
                                            "drum-gen:room-send:{label}:{}",
                                            lc.name
                                        )),
                                        source_node: id,
                                        destination_node: room_id,
                                        kind: yeban_model::RoutingKind::SendToAux,
                                        gain_db: Some(send_db),
                                        source_lane: Some(first_key),
                                        dest_lane: None,
                                    },
                                });
                            }
                        }
                    }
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

    let has_instrument = existing_track
        .as_ref()
        .is_some_and(|track| track.sampler.is_some() || !track.devices.is_empty());
    let replacing_default_synth = existing_track
        .as_ref()
        .and_then(yeban_model::builtin_instrument::default_synth_slot)
        .is_some();
    if replacing_default_synth
        && let Some(track) = existing_track.as_ref()
        && track.clips.values().any(|placement| {
            project
                .clip_pool
                .get(&placement.clip_id)
                .and_then(|entry| entry.content.notes())
                .is_some_and(|notes| !notes.is_empty())
        })
    {
        return Err(fault_json!(
            conflict,
            format!(
                "目标音轨 {track_id} 已有音符内容；把默认合成器替换为鼓组会改变这些既有音符的音色，已拒绝。请省略 trackId 新建鼓轨，或先清空该轨再生成"
            ),
            "reason": "targetTrackHasNotes",
            "trackId": track_id.to_canonical_string(),
            "hint": "去掉 `trackId` 让本工具新建一条鼓轨；或换一条空轨",
        ));
    }
    let mut kit_note = "轨上已有音源，沿用现有鼓组".to_owned();
    let mut kit_warnings: Vec<Value> = Vec::new();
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
                        note_octave_override: None,
                    }),
                });
                if replacing_default_synth {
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
                                param_id: None,
                            })
                            .collect(),
                        latency_samples: 0,
                        plugin: None,
                        ir_asset: None,
                    },
                });
                let kit_param_names: Vec<String> =
                    params.iter().map(|(name, _)| name.clone()).collect();
                if replacing_default_synth {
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
            yeban_theory::DrumKitSetup::Hybrid {
                sfz_path,
                device_name,
                params,
            } => {
                let sfz_ok =
                    ensure_default_drum_kit_readable(project_path, style, &sfz_path).is_ok();
                if sfz_ok {
                    ops.push(Op::SetTrackSampler {
                        track_id,
                        old_sampler: None,
                        new_sampler: Some(yeban_model::SamplerBinding {
                            path: sfz_path.to_owned(),
                            note_octave_override: None,
                        }),
                    });
                } else {
                    kit_warnings.push(serde_json::json!({
                        "code": "sfzSamplesUnreadable",
                        "severity": "warning",
                        "blocking": false,
                        "style": style,
                        "sfzPath": sfz_path,
                        "fallback": "synthDrumKit",
                        "hint": "Hybrid drum SFZ layer is missing or unreadable; falling back to the built-in synth drum kit only.",
                    }));
                }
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
                                param_id: None,
                            })
                            .collect(),
                        latency_samples: 0,
                        plugin: None,
                        ir_asset: None,
                    },
                });
                let kit_param_names: Vec<String> =
                    params.iter().map(|(name, _)| name.clone()).collect();
                if replacing_default_synth {
                    device_param_names[0] = kit_param_names;
                } else {
                    device_param_names.push(kit_param_names);
                }
                kit_note = if sfz_ok {
                    format!("装混合鼓组：合成鼓机 + SFZ 采样（{sfz_path}）")
                } else {
                    "装鼓组：合成鼓机（SFZ 采样未就绪，回落纯合成）".to_owned()
                };
            }
        }
    }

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
                                param_id: None,
                            })
                            .collect(),
                        latency_samples: 0,
                        plugin: None,
                        ir_asset: None,
                    },
                });
                slot_index += 1;
            }
        }
    }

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
                                    param_id: None,
                                })
                                .collect(),
                            latency_samples: 0,
                            plugin: None,
                            ir_asset: None,
                        })
                        .collect(),
                    pan: chain.pan,
                    gain_db: chain.gain_db,
                    mute: false,
                    solo: false,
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
            let mut existing_sidechains: std::collections::BTreeSet<(u8, u8)> = project
                .routing_graph
                .edges
                .values()
                .filter_map(|edge| {
                    (edge.kind == yeban_model::RoutingKind::Sidechain
                        && edge.source_node == track_id
                        && edge.destination_node == track_id)
                        .then(|| edge.source_lane.zip(edge.dest_lane))
                        .flatten()
                })
                .collect();
            for chain in preset.lane_chains.iter() {
                let sidechain = some_or_continue!(&chain.sidechain);
                let (Some(&source_key), Some(&dest_key)) =
                    (sidechain.key_keys.first(), chain.keys.first())
                else {
                    continue;
                };
                if !existing_sidechains.insert((source_key, dest_key)) {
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

    let mut auto_note = "无自动化（预置未带 automation 段）".to_owned();
    if !preset.automation.is_empty() {
        let mut landed: Vec<String> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();
        for (seg_index, segment) in preset.automation.iter().enumerate() {
            let landing = some_or_return!(
                segment.landing(&device_param_names),
                Err(Fault::invalid_param_msg(format!(
                    "风格 `{style}` 的自动化目标 `{}` 在生成后的鼓轨上找不到落点（目标参数不在轨上器件中）",
                    segment.target.describe()
                )))
            );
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
                    bound_device_id: None,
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

    let bar_ticks = section::ticks_per_bar(project);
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
    .map_err(|error| Fault::invalid_param_msg(format!("鼓型生成失败: {error}")))?;
    if generated.is_empty() {
        return Err(fault_json!(
            invalid_param,
            format!("style `{style}` role `{role_name}` produced no drum hits for complexity={complexity} intensity={intensity}"),
            "hint": "try increasing complexity (e.g. >= 50) or choosing a busier loop role such as main_a/busy",
            "complexity": complexity,
            "intensity": intensity,
            "loop": role_name,
        ));
    }
    let mut notes = std::collections::BTreeMap::new();
    for (index, note) in generated.iter().enumerate() {
        let (tick, duration_ticks) = if bar_ticks == yeban_theory::TICKS_PER_BAR {
            (note.tick, note.duration_ticks)
        } else {
            let bar_idx = note.tick / yeban_theory::TICKS_PER_BAR;
            let tick_in_bar = note.tick % yeban_theory::TICKS_PER_BAR;
            if tick_in_bar >= bar_ticks {
                continue;
            }
            let max_dur = (bar_ticks - tick_in_bar).max(1);
            (
                bar_idx
                    .saturating_mul(bar_ticks)
                    .saturating_add(tick_in_bar),
                note.duration_ticks.min(max_dur),
            )
        };
        let id = ids::deterministic_id(&format!("drum-gen:note:{label}:{index}"));
        let midi = yeban_model::MidiNote {
            velocity: note.velocity,
            pitch_bend_curve: if note.pitch_semitones == 0 {
                Vec::new()
            } else {
                vec![(0, i16::from(note.pitch_semitones) * 100)]
            },
            ..yeban_model::MidiNote::new(id, tick, note.gm_key, duration_ticks)
        };
        notes.insert(id, midi);
    }
    if notes.is_empty() {
        return Err(fault_json!(
            invalid_param,
            format!("style `{style}` role `{role_name}` produced no drum hits inside project time signature ({}/{}), complexity={complexity}", project.time_signature.numerator, project.time_signature.denominator),
            "hint": "try increasing complexity (e.g. >= 50) or choosing a busier loop role such as main_a/busy",
        ));
    }
    let target_inaudible = requested_track.is_some() && !project.track_is_audible(track_id);
    let inaudible_note = if target_inaudible {
        "; warning: target track is muted or excluded by solo"
    } else {
        ""
    };
    let clip_id = ids::deterministic_id(&format!("drum-gen:clip:{label}"));
    let note_count = notes.len();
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
            duration_ticks: u64::from(bars) * bar_ticks,
            loop_config: yeban_model::LoopConfig::default(),
            muted: false,
            solo: false,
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
            "generate_drum_pattern {style} loop={role_name} seed={seed} complexity={complexity} intensity={intensity} swing={swing_resolved} bars={bars} fill={fill} notes={note_count}；{kit_note}；{fx_note}；{bus_note}；{lane_note}；{auto_note}{inaudible_note}",
        ),
        ops,
        call,
    )?;
    if let Plan::Propose {
        clip_receipt,
        warnings,
        ..
    } = &mut drafted
    {
        warnings.extend(kit_warnings);
        let mut receipt = serde_json::json!({
            "trackId": track_id.to_canonical_string(),
            "trackCreated": requested_track.is_none(),
            "busTrackId": created_bus_track.map(|id| id.to_canonical_string()),
            "clipId": clip_id.to_canonical_string(),
            "placementId": ids::deterministic_id(&format!("drum-gen:placement:{label}")).to_canonical_string(),
        });
        if target_inaudible {
            receipt["warnings"] = serde_json::json!([{
                "code": "targetTrackInaudible",
                "trackId": track_id.to_canonical_string(),
                "message": "target track is muted or excluded by solo; rendered output will be silent until audible",
            }]);
        }
        *clip_receipt = Some(receipt);
    }
    Ok(drafted)
}

/// `yeban_genre_recipe`：53 条曲风配方查询/应用（ISS-MY85BQPD-676A8B）。
fn plan_genre_recipe(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    use yeban_theory::genre::{GENRE_SOUND_RECIPES, genre_sound_recipe};
    fn recipe_json(r: &yeban_theory::genre::GenreSoundRecipe) -> Value {
        serde_json::json!({
            "genreId": r.genre_id,
            "nameZh": r.name_zh,
            "bpmRange": [r.bpm_range.0, r.bpm_range.1],
            "grooveId": r.groove_id,
            "synthPreset": r.synth_preset,
            "bass808Preset": r.bass808_preset,
            "productionTip": r.production_tip,
        })
    }
    let action = arg_str(call, "action").unwrap_or("list");
    // Companion fields are action-scoped (`query` list-only, `recipeId`
    // apply-only): reject the other action's field loudly instead of
    // silently ignoring it (ISS-MYCK5CMT-44F023).
    let reject_companion = |field: &str, owner: &str| -> Result<(), Fault> {
        if call.arguments.contains_key(field) {
            return Err(Fault::invalid_param(
                format!(
                    "`{field}` 只属于 action:{owner}，与 action:{action} 同给不会生效，拒绝静默丢弃"
                ),
                serde_json::json!({
                    "reason": "companionParameterNotApplicable",
                    "parameter": field,
                    "action": action,
                    "nextStep": {"action": format!("去掉 `{field}` 后重试，或改用 action:{owner}")},
                }),
            ));
        }
        Ok(())
    };
    match action {
        "list" => {
            reject_companion("recipeId", "apply")?;
            let query = arg_str(call, "query").map(|q| q.to_ascii_lowercase());
            let rows: Vec<Value> = GENRE_SOUND_RECIPES
                .iter()
                .filter(|r| {
                    query.as_ref().is_none_or(|q| {
                        r.genre_id.to_ascii_lowercase().contains(q)
                            || r.name_zh.to_ascii_lowercase().contains(q)
                    })
                })
                .map(recipe_json)
                .collect();
            Ok(Plan::Query {
                data: serde_json::json!({
                    "total": GENRE_SOUND_RECIPES.len(),
                    "count": rows.len(),
                    "recipes": rows,
                    "idAlignment": {
                        "genreRecipes": GENRE_SOUND_RECIPES.len(),
                        "stylePresets": yeban_theory::genre::GenreLibrary::len(),
                        "note": "recipe.genreId 与 yeban_propose_section.stylePreset 同名者可直接联用；其余仅作为配方引导",
                    },
                }),
            })
        }
        "apply" => {
            reject_companion("query", "list")?;
            let recipe_id = arg_str(call, "recipeId").ok_or_else(|| {
                Fault::invalid_param(
                    "`recipeId` 是 apply 的必填参数".to_owned(),
                    serde_json::json!({"reason": "missingRecipeId", "nextStep": {"action": "先调用 yeban_genre_recipe {action:\"list\"} 获取 genreId"}}),
                )
            })?;
            let recipe = genre_sound_recipe(recipe_id).ok_or_else(|| {
                Fault::invalid_param(
                    format!("未知曲风配方 `{recipe_id}`（共 {} 条）", GENRE_SOUND_RECIPES.len()),
                    serde_json::json!({
                        "reason": "genreRecipeNotFound",
                        "received": recipe_id,
                        "availableRecipeIds": GENRE_SOUND_RECIPES.iter().map(|r| r.genre_id).take(20).collect::<Vec<_>>(),
                        "nextStep": {"action": "用 yeban_genre_recipe {action:\"list\"} 选择合法 genreId"},
                    }),
                )
            })?;
            let project = require_active(domain)?;
            let old_bpm = project.bpm;
            let bpm = f64::from(recipe.bpm_range.0 + recipe.bpm_range.1) / 2.0;
            let track_id = EntityId::new();
            let starter_track_name = format!("{} · {}", recipe.genre_id, recipe.name_zh);
            let track = TrackV3 {
                id: track_id,
                name: starter_track_name.clone(),
                kind: yeban_model::TrackKind::Midi,
                ..TrackV3::default()
            };
            // T-FIX-2021326 residuals: bpm overwrite and duplicate
            // starter tracks were silent; warn in both preview result
            // and real receipt (same data payload). dryRun itself is
            // intercepted by dispatch -> preview(), so plan always
            // builds the real mutation plan.
            let mut warnings = Vec::new();
            if old_bpm != bpm {
                warnings.push(serde_json::json!({
                    "code": "genreRecipeBpmOverwrite",
                    "severity": "warning",
                    "blocking": false,
                    "previousBpm": old_bpm,
                    "bpm": bpm,
                    "message": format!("genre recipe apply overwrites project bpm {old_bpm} -> {bpm} (undoable commit)"),
                }));
            }
            let duplicate_starter_ids: Vec<String> = project
                .tracks
                .values()
                .filter(|t| t.name == starter_track_name)
                .map(|t| t.id.to_canonical_string())
                .collect();
            if !duplicate_starter_ids.is_empty() {
                warnings.push(serde_json::json!({
                    "code": "genreRecipeDuplicateStarterTrack",
                    "severity": "warning",
                    "blocking": false,
                    "starterTrackName": starter_track_name,
                    "existingTrackIds": duplicate_starter_ids,
                    "message": "a starter track with this name already exists; apply adds another",
                }));
            }
            let mut ops = Vec::new();
            if old_bpm != bpm {
                ops.push(Op::SetTempo {
                    old_bpm,
                    new_bpm: bpm,
                });
            }
            ops.push(Op::AddTrack { track, index: None });
            let message = format!("apply genre recipe {}", recipe.genre_id);
            let mut next = project.clone();
            Op::Batch {
                ops: ops.clone(),
                description: message.clone(),
            }
            .apply(&mut next)
            .map_err(|error| error::from_model("genre recipe simulation", &error))?;
            Ok(Plan::ApplyProjectMutation {
                project: Box::new(next),
                data: serde_json::json!({
                    "applied": true,
                    "dryRun": false,
                    "projectChanges": true,
                    "recipe": recipe_json(recipe),
                    "bpm": bpm,
                    "previousBpm": old_bpm,
                    "trackId": track_id.to_canonical_string(),
                    "starterTrackName": starter_track_name,
                    "warnings": warnings,
                }),
                commit: Some(Box::new(ProjectMutationCommit { ops, message })),
            })
        }
        other => Err(Fault::invalid_param(
            format!("`action` 只接受 list/apply，收到 `{other}`"),
            serde_json::json!({"reason": "invalidAction", "accepted": ["list", "apply"]}),
        )),
    }
}

/// `yeban_list_presets`（只读；不要求活跃工程）。
fn plan_list_presets(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let kind = arg_str(call, "kind").unwrap_or("all");
    if !matches!(kind, "system" | "user" | "all") {
        return Err(Fault::invalid_param_msg(format!(
            "`kind` 只认 system/user/all，实际收到 `{kind}`"
        )));
    }
    let instrument = arg_str(call, "instrument");
    if let Some(want) = instrument {
        if want.trim().is_empty() {
            return Err(fault_json!(
                invalid_param,
                "`instrument` 必须是非空乐器名（省略 = 不过滤）".to_owned(),
                "reason": "parameterMustBeNonEmpty",
                "parameter": "instrument",
                "field": "instrument"
            ));
        }
        let available = preset::available_instruments(domain.embedded_presets());
        if !available.iter().any(|name| name == want) {
            let candidates: Vec<&String> = available
                .iter()
                .filter(|name| {
                    name.to_ascii_lowercase()
                        .contains(&want.to_ascii_lowercase())
                })
                .take(10)
                .collect();
            return Err(fault_json!(
                invalid_param,
                format!(
                    "`instrument` 没有匹配的预制乐器名: {want:?}（大小写敏感；可用乐器 {} 个，见 availableInstruments）",
                    available.len()
                ),
                "reason": "unknownInstrument",
                "field": "instrument",
                "received": want,
                "examples": candidates,
                "availableInstruments": available
            ));
        }
    }
    let compact = arg_bool(call, "compact", false);
    let sort = match arg_optional_string(call, "sort")? {
        None => view::ListSort::Default,
        Some(raw) => view::ListSort::parse(raw)
            .ok_or_else(|| view::invalid_enum_param("sort", raw, &view::ListSort::ACCEPTED))?,
    };
    let query = arg_str(call, "query");
    let offset = arg_u64(call, "offset")?
        .map(|v| usize::try_from(v).unwrap_or(usize::MAX))
        .unwrap_or(0);
    let limit = match arg_u64(call, "limit")? {
        None => None,
        Some(n) if (1..=500).contains(&n) => Some(n as usize),
        Some(n) => {
            return Err(fault_json!(
                invalid_param,
                format!("`limit` must be in 1..=500, got {n}"),
                "reason": "limitOutOfRange",
                "field": "limit",
                "min": 1,
                "max": 500,
            ));
        }
    };
    Ok(Plan::Query {
        data: preset::list_presets_json_filtered(
            kind,
            instrument,
            domain.embedded_presets(),
            compact,
            query,
            limit,
            offset,
            sort,
        ),
    })
}

/// `yeban_apply_preset`（提案路径；`autoMerge: true` 可一次调用落 main）。
fn plan_apply_preset(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let preset_id = arg_str(call, "presetId")
        .ok_or_else(|| Fault::invalid_param_msg("`presetId` 必须是字符串"))?;
    let preset = preset::resolve_preset(&domain.embedded_presets, preset_id)?;
    let categories = preset::parse_categories(call.arguments.get("categories"), domain.locale())?;
    let project = require_active(domain)?;
    let track_ref = name_refs::resolve_track_required(project, &call.arguments, domain.locale())?;
    let track_id = track_ref.id;
    if preset.scope == yeban_model::preset::PresetScope::Track
        && preset.id != "sys:internal:legacy-master-tanh-2x"
        && project
            .tracks
            .get(&track_id)
            .is_some_and(|track| track.kind == yeban_model::TrackKind::Master)
    {
        return Err(fault_json!(invalid_param, format!(
            "拒绝在 Master 主总线轨 `{track_id}` 上应用 track-scope 预设 `{preset_id}`：整轨快照会覆盖推子/声像/静音等主总线混音状态，但 Master 轨不支持此类改写",
        ), "reason": "presetTrackScopeUnsupportedOnMaster",
            "trackId": track_id.to_canonical_string(),
            "presetId": preset_id,
            "hint": "track-scope 预设仅用于普通轨/辅助返回轨；不要用它改写 Master 主总线，若只需处理设备请改用 instrument-scope 或显式针对具体设备/参数操作"));
    }
    let effective_chains = project
        .tracks
        .get(&track_id)
        .filter(|track| !track.lane_chains.is_empty())
        .map_or_else(Vec::new, |track| track.lane_chains.clone());
    if !effective_chains.is_empty()
        && categories.contains(&"instrument")
        && let Some(reason) = preset::choke_lane_conflict(&preset.instrument_sfz, &effective_chains)
    {
        return Err(
            fault_json!(invalid_param, format!("预制 {preset_id} 与音轨 {track_id} 的逐件链不兼容：{reason}"), "reason": "laneChokeConflict",
                "presetId": preset_id,
                "trackId": track_id.to_canonical_string(),
                "detail": reason,
                "hint": "换用没有 lane_chains 的轨，或换不带 off_by/group 独占组的预设；要保留 choke 就把同组键放进同一条 lane 链。",),
        );
    }
    let plan = preset::build_apply_ops(project, &track_id, &preset, &categories)?;
    let embedded_preset_present = domain.embedded_presets.contains_key(preset_id);
    let captured_from_library =
        embedded_preset_present && domain.captured_open_presets.contains(preset_id);
    let library_snapshot = if preset_id.starts_with("user:") {
        preset::user_library_snapshot(preset_id)
    } else {
        None
    };
    let library_drift = embedded_preset_present
        && library_snapshot
            .as_ref()
            .is_some_and(|library| library.preset != preset);
    let existing_track_ids = if preset_id.starts_with("user:") {
        preset::referencing_track_ids(project, preset_id)
    } else {
        Vec::new()
    };
    let library_path = if preset_id.starts_with("user:") {
        library_snapshot
            .as_ref()
            .map(|library| library.path.display().to_string())
            .or_else(|| {
                preset::user_preset_path(preset_id)
                    .ok()
                    .map(|path| path.display().to_string())
            })
    } else {
        None
    };
    let preset_source_value = serde_json::json!({
        "presetId": preset_id,
        "source": if preset_id.starts_with("user:") {
            if embedded_preset_present { "embedded" } else { "userLibrary" }
        } else {
            "factory"
        },
        "embedded": embedded_preset_present,
        "capturedFromLibrary": captured_from_library,
        "libraryPath": library_path,
        "libraryExists": library_snapshot.is_some(),
        "libraryDrift": library_drift,
        "embeddedDigest": embedded_preset_present.then(|| preset::preset_digest(&preset)),
        "libraryDigest": library_snapshot.as_ref().map(|library| library.digest.clone()),
        "existingTrackIds": existing_track_ids.clone(),
    });
    let mut description = format!(
        "应用预制 {preset_id} → 音轨 {track_id}（类别：{}）",
        plan.categories.join(", ")
    );
    if preset.scope == yeban_model::preset::PresetScope::Track {
        description.push_str(
            "；整轨快照覆盖 sampler/strip/effects/sends/macros/mix，不含轨道色标、自动化泳道与片段摆放",
        );
    }
    if !plan.sends_skipped.is_empty() {
        description.push_str(&format!(
            "；跳过的发送（目标 Aux 不存在）：{}",
            plan.sends_skipped.join(", ")
        ));
    }
    if !plan.macro_mappings_skipped.is_empty() {
        description.push_str(&format!(
            "；跳过的宏映射：{} 条（macroName/slotIndex/reason 见 warnings）",
            plan.macro_mappings_skipped.len()
        ));
    }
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
        if instrument_status.is_some() && (parse_error || (declared > 0 && present < declared)) {
            return Err(fault_json!(invalid_param, format!(
                "预制 `{preset_id}` 的乐器样本不完整（present={present}, declared={declared}{}），拒绝创建可合并的采样器提案；先安装完整样本包再重试",
                if parse_error {
                    ", SFZ 解析失败"
                } else {
                    ""
                }
            ), "reason": "presetSamplesMissing",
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
                    "action": "先安装该预制声明的完整样本包，再用 yeban_list_presets 复核 sampleStatus（presentSampleCount 必须等于 declaredSampleCount）后重试 apply_preset",
                    "tool": "yeban_list_presets",
                    "arguments": {"kind": "system"}
                }));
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
    if (plan.fader_changed.is_some() || plan.pan_changed.is_some())
        && let Plan::Propose { warnings, .. } = &mut drafted
    {
        let mut details = Vec::new();
        if let Some((old_db, new_db)) = plan.fader_changed {
            details.push(format!("faderDb: {old_db:.2} -> {new_db:.2}"));
        }
        if let Some((old_pan, new_pan)) = plan.pan_changed {
            details.push(format!("pan: {old_pan:.2} -> {new_pan:.2}"));
        }
        warnings.push(serde_json::json!({
            "code": "presetMixOverwritten",
            "severity": "warning",
            "blocking": false,
            "trackId": track_id.to_canonical_string(),
            "presetId": preset_id,
            "faderChanged": plan.fader_changed.map(|(o, n)| serde_json::json!({ "oldDb": o, "newDb": n })),
            "panChanged": plan.pan_changed.map(|(o, n)| serde_json::json!({ "oldPan": o, "newPan": n })),
            "message": format!("track-scope preset `{preset_id}` overwrote mix settings ({})", details.join(", ")),
        }));
    }
    if plan.kept_user_devices > 0
        && plan.appended_preset_devices > 0
        && let Plan::Propose { warnings, .. } = &mut drafted
    {
        let resulting = plan.kept_user_devices + plan.appended_preset_devices;
        warnings.push(serde_json::json!({
            "code": "presetStackedExistingDevices",
            "severity": "warning",
            "blocking": false,
            "trackId": track_id.to_canonical_string(),
            "presetId": preset_id,
            "keptUserDevices": plan.kept_user_devices,
            "appendedPresetDevices": plan.appended_preset_devices,
            "resultingDeviceCount": resulting,
            "message": format!(
                "preset `{preset_id}` kept {} existing user device(s) and appended {} preset device(s) ({} -> {resulting})",
                plan.kept_user_devices, plan.appended_preset_devices, plan.kept_user_devices
            ),
        }));
    }
    if !plan.warnings.is_empty()
        && let Plan::Propose { warnings, .. } = &mut drafted
    {
        for message in &plan.warnings {
            warnings.push(serde_json::json!({
                "code": if message.contains("already applied") {
                    "presetAlreadyApplied"
                } else {
                    "presetDanglingReferencesCleared"
                },
                "severity": "warning",
                "blocking": false,
                "trackId": track_id.to_canonical_string(),
                "presetId": preset_id,
                "message": message,
            }));
        }
    }
    if !plan.macro_mappings_skipped.is_empty()
        && let Plan::Propose { warnings, .. } = &mut drafted
    {
        for skip in &plan.macro_mappings_skipped {
            let mut warning = serde_json::json!({
                "code": "presetDanglingReferencesCleared",
                "reason": skip.reason,
                "severity": "warning",
                "blocking": false,
                "trackId": track_id.to_canonical_string(),
                "presetId": preset_id,
                "macroName": skip.macro_name,
                "message": skip.message,
            });
            if let Some(slot_index) = skip.slot_index {
                warning["slotIndex"] = serde_json::json!(slot_index);
            }
            if let Some(param_index) = skip.param_index {
                warning["paramIndex"] = serde_json::json!(param_index);
            }
            warnings.push(warning);
        }
    }
    if let Plan::Propose { sfz_load, .. } = &mut drafted {
        *sfz_load = seed_load;
    }
    if let Plan::Propose {
        resolved_ids: slot, ..
    } = &mut drafted
    {
        *slot = track_ref.echo_value();
    }
    let mut preset_warnings = Vec::new();
    if preset_id.starts_with("user:") && embedded_preset_present {
        if library_drift {
            let library = library_snapshot
                .as_ref()
                .expect("library_drift requires parsed library snapshot");
            preset_warnings.push(serde_json::json!({
                "code": "userPresetDrift",
                "kind": "userPreset",
                "severity": "warning",
                "blocking": false,
                "presetId": preset_id,
                "presetName": preset.name,
                "source": "embedded",
                "targetTrackId": track_id.to_canonical_string(),
                "libraryPath": library.path.display().to_string(),
                "libraryDrift": true,
                "embeddedDigest": preset::preset_digest(&preset),
                "libraryDigest": library.digest,
                "existingTrackIds": existing_track_ids.clone(),
                "message": format!(
                    "用户预制 `{preset_id}` 的工程内嵌版本与用户库当前文件不一致（预制漂移：库文件已修改/覆盖）；本次 apply 实际来源为 embedded 快照（非用户库新版）。"
                ),
                "hint": "如需采用用户库新版，请在确认后从用户库更新工程内嵌快照；现有引用轨保留原烘焙参数。"
            }));
        } else if captured_from_library && !existing_track_ids.is_empty() {
            preset_warnings.push(serde_json::json!({
                "code": "userPresetDivergenceRisk",
                "kind": "userPreset",
                "severity": "warning",
                "blocking": false,
                "presetId": preset_id,
                "presetName": preset.name,
                "source": "embedded",
                "capturedFromLibrary": true,
                "targetTrackId": track_id.to_canonical_string(),
                "existingTrackIds": existing_track_ids.clone(),
                "libraryPath": library_path,
                "message": format!(
                    "本次 apply 使用打开工程时从用户库捕获的快照（presetId `{preset_id}`）；现有轨 {} 已引用同一 preset_id 并保留其保存时参数（预制漂移风险：库文件可能在工程落盘后被修改），两轨将同 preset_id 分叉。",
                    existing_track_ids.join(", ")
                ),
                "hint": "重套前请核对现有引用轨参数；如需采用用户库新版可继续，但请知悉同 preset_id 的参数分叉。"
            }));
        }
    }
    if let Plan::Propose {
        warnings,
        preset_source: slot,
        ..
    } = &mut drafted
    {
        warnings.extend(preset_warnings);
        *slot = Some(preset_source_value);
    }
    if let Plan::Propose {
        preset_snapshot: slot,
        ..
    } = &mut drafted
        && preset.id.starts_with("user:")
    {
        *slot = Some(Box::new(preset));
    }
    Ok(drafted)
}

/// `yeban_save_preset`（写用户库，不改工程；`plan` 只构造校验好的预制，`apply`
fn plan_save_preset(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let track_id = name_refs::resolve_track_required(project, &call.arguments, domain.locale())?.id;
    let name =
        arg_str(call, "name").ok_or_else(|| Fault::invalid_param_msg("`name` 必须是字符串"))?;
    // T-66: preset creation shares the display-name guard; control/zero-width
    // names must not land in the user preset library.
    let name = notes::validate_display_name(name.to_owned(), "name", "preset name")?;
    let scope = match arg_str(call, "scope").unwrap_or("instrument") {
        "instrument" => yeban_model::preset::PresetScope::Instrument,
        "track" => yeban_model::preset::PresetScope::Track,
        other => {
            return Err(Fault::invalid_param_msg(format!(
                "`scope` 只认 instrument/track，实际收到 `{other}`"
            )));
        }
    };
    let overwrite = arg_bool(call, "overwrite", false);
    let (mut preset, path, overwritten) =
        preset::build_save_preset(project, &track_id, &name, scope, overwrite)?;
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
            let base_dir = sfz_base_dir(&resolved);
            if let Some(load) = domain.sfz_instrument_by_digest(&digest, &base_dir)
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
fn plan_preset_bypass(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let track_id = name_refs::resolve_track_required(project, &call.arguments, domain.locale())?.id;
    let bypassed = call
        .arguments
        .get("bypassed")
        .and_then(Value::as_bool)
        .ok_or_else(|| Fault::invalid_param_msg("`bypassed` 必须是布尔值"))?;
    let (ops, sends_skipped) =
        preset::build_bypass_ops(project, &track_id, bypassed, &domain.embedded_presets)?;
    let mut description = if bypassed {
        format!("旁通预制处理：音轨 {track_id}（恢复应用前快照，含乐器绑定）")
    } else {
        format!("取消预制旁通：音轨 {track_id}（按当前预制重新应用）")
    };
    if !sends_skipped.is_empty() {
        description.push_str(&format!(
            "；跳过的发送/已清除的悬空引用：{}",
            sends_skipped.join(", ")
        ));
    }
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
    if !sends_skipped.is_empty()
        && let Plan::Propose { warnings, .. } = &mut drafted
    {
        warnings.push(serde_json::json!({
            "code": "presetDanglingReferencesCleared",
            "severity": "warning",
            "blocking": false,
            "trackId": track_id.to_canonical_string(),
            "presetId": project
                .tracks
                .get(&track_id)
                .and_then(|track| track.preset.as_deref())
                .and_then(|state| state.preset_id.clone()),
            "message": format!("preset bypass noted dangling/skipped references: {}", sends_skipped.join("; ")),
        }));
    }
    Ok(drafted)
}

/// `yeban_freeze_track`（冻结 S4）：冻结走既有烘焙渲染旁路，只提交一等状态
fn plan_freeze_track(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let track_id = name_refs::resolve_track_required(project, &call.arguments, domain.locale())?.id;
    let track = project
        .track(&track_id)
        .map_err(|error| error::from_model("音轨查找", &error))?;
    let old_frozen = track.is_frozen();
    if old_frozen {
        return Err(
            fault_json!(conflict, format!("音轨 {track_id} 已冻结，不能重复冻结"), "reason": "alreadyFrozen",
                "trackId": track_id.to_canonical_string(),
                "hint": "call yeban_unfreeze_track first",),
        );
    }
    let plugins_not_executed: Vec<String> = track
        .devices
        .iter()
        .filter(|d| {
            !d.bypassed
                && matches!(
                    d.kind,
                    yeban_model::DeviceKind::ExternalInstrument
                        | yeban_model::DeviceKind::ExternalEffect
                )
        })
        .map(|d| {
            yeban_render::plugin_hosting::not_executed_label(
                &track.name,
                &d.name,
                d.kind,
                "freeze-external-plugin-unhosted",
            )
        })
        .collect();
    let mut drafted = propose_draft(
        domain,
        project,
        kinds::FREEZE,
        format!("冻结音轨 {track_id}"),
        "冻结后渲染以烘焙 PCM 替代轨源（内容锁定）；推子/声相/发送等混音仍实时，解冻恢复实时渲染"
            .to_owned(),
        vec![Op::SetTrackFrozen {
            track_id,
            old_frozen,
            new_frozen: true,
        }],
        call,
    )?;
    if !plugins_not_executed.is_empty()
        && let Plan::Propose { warnings, .. } = &mut drafted
    {
        warnings.push(serde_json::json!({
            "code": "pluginsNotExecuted",
            "severity": "warning",
            "blocking": false,
            "pluginsNotExecuted": plugins_not_executed,
            "hint": "冻结轨包含未在离线冻结路径中执行的外部插件；请确认冻结结果是否符合预期",
        }));
    }
    Ok(drafted)
}

/// 「对未冻结的轨解冻」的冲突口径（T-FIX-2019554 F-07）。
///
/// `yeban_freeze_track` 只建提案：提案没合并，工程里的轨就仍未冻结。这里的提示必须点名
/// 「先合并提案」，否则调用方照旧只会再调一次 freeze，拿回同一个冲突。
fn unfreeze_not_frozen_fault(track_id: yeban_model::EntityId) -> Fault {
    fault_json!(conflict, format!("音轨 {track_id} 未冻结，无需解冻"), "reason": "notFrozen",
        "trackId": track_id.to_canonical_string(),
        "hint": "冻结是提案式操作：先合并上一个 yeban_freeze_track 的提案\
                 （或带 autoMerge:true 重发 freeze）把冻结落进工程，再调 yeban_unfreeze_track",
        "nextTool": "yeban_merge_proposal",)
}

/// `yeban_unfreeze_track`（冻结 S4）：解冻恢复实时渲染，`frozen` 落盘归一回 `None`。
fn plan_unfreeze_track(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let track_id = name_refs::resolve_track_required(project, &call.arguments, domain.locale())?.id;
    let track = project
        .track(&track_id)
        .map_err(|error| error::from_model("音轨查找", &error))?;
    let old_frozen = track.is_frozen();
    if !old_frozen {
        return Err(unfreeze_not_frozen_fault(track_id));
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

/// `yeban_import_beats`（2019669）：外部 beat 时间戳文件（.csv / beats.json）
/// 经 `yeban_model::beat_import` 规划成速度图提案，走既有提案机制
/// （缺省只建提案，`autoMerge:true` 同次合并，合并后可撤销）——⛔ 不新建
/// 第二条速度图写路径。坏文件（不存在 / 为空 / 解析失败 / 时间戳非单调 /
/// 推出速度越界）响亮报错，工程一位不动。
fn plan_import_beats(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let Some(path) = arg_str(call, "path") else {
        return Err(
            fault_json!(invalid_param, "`path` 必填（源 beat 文件磁盘路径）", "reason": "parameterRequired",
            "parameter": "path",
            "hint": "give the path of a .csv or beats.json beat file",),
        );
    };
    let proposal = yeban_model::beat_import::BeatImportProposal::plan_file(
        project,
        std::path::Path::new(path),
    )
    .map_err(|error| beat_import_fault(path, &error))?;
    let tempo_summary = match proposal.uniform_bpm {
        Some(bpm) => format!("单一速度 {bpm} BPM"),
        None => format!("变速 {} 个速度点", proposal.tempo_points.len()),
    };
    let mut notes = Vec::new();
    if proposal.first_beat_offset_s > 0.01 {
        notes.push(format!(
            "warning: first beat offset {:.3}s before beat 0 is not represented in tick-0 tempo map",
            proposal.first_beat_offset_s
        ));
    }
    if let Some(declared) = proposal.declared_bpm {
        let derived = proposal
            .uniform_bpm
            .or_else(|| {
                proposal.ops.iter().find_map(|op| match op {
                    Op::SetTempo { new_bpm, .. } => Some(*new_bpm),
                    _ => None,
                })
            })
            .unwrap_or(declared);
        if (declared - derived).abs() > 1.0 {
            notes.push(format!(
                "warning: declared bpm ({declared:.3}) differs from derived beat-interval bpm ({derived:.3}); derived timestamps were used"
            ));
        }
    }
    let summary_suffix = if notes.is_empty() {
        String::new()
    } else {
        format!("; {}", notes.join("; "))
    };
    propose_draft(
        domain,
        project,
        kinds::BEAT_IMPORT,
        format!("导入 beat 速度图 {}", proposal.source),
        format!(
            "beat 文件 {}（{}，{} 个 beat）：{}；合并后写入速度图，可撤销{summary_suffix}",
            proposal.source, proposal.format, proposal.beat_count, tempo_summary
        ),
        proposal.ops,
        call,
    )
}

/// beat 导入失败 → 契约错误码：读不到文件走 `FILE_NOT_FOUND`，内容问题走
/// `INVALID_PARAMETER_RANGE`；两种都带结构化 `reason` 与可执行 `hint`。
fn beat_import_fault(path: &str, error: &yeban_model::beat_import::BeatImportError) -> Fault {
    use yeban_model::beat_import::BeatImportError;
    match error {
        BeatImportError::Io { .. } => fault_json!(
            domain_with_data,
            ErrorCode::FileNotFound,
            format!("beat 文件读不到：{error}"),
            "reason": "beatFileUnreadable",
            "path": path,
            "hint": "check the path exists and is a readable .csv or beats.json file",
        ),
        // 与 sample-edit 工具同一契约：非常规文件（FIFO/设备/目录）
        // 在 open 前被 stat 拒绝（T-FIX-2020877），⛔ 不挂死会话。
        BeatImportError::NotAFile { .. } => fault_json!(
            domain_with_data,
            ErrorCode::FileNotFound,
            format!("beat 输入不是常规文件：{error}"),
            "reason": "inputNotAFile",
            "path": path,
            "hint": "give a regular .csv or beats.json file, not a directory, pipe or device",
        ),
        BeatImportError::TooLarge { .. } => fault_json!(
            domain_with_data,
            ErrorCode::InvalidParameterRange,
            format!("beat 文件过大：{error}"),
            "reason": "inputTooLarge",
            "path": path,
            "hint": "beat files are capped at 16 MiB; trim the file to the beat timestamps only",
        ),
        _ => fault_json!(
            invalid_param,
            format!("beat 文件不合法：{error}"),
            "reason": "beatFileInvalid",
            "path": path,
            "hint": "fix the beat file: timestamps in seconds, strictly increasing, at least 2 beats, implied BPM in range",
        ),
    }
}

/// `arguments.includeOps`（缺省 `false`）—— 三个提案类工具共用的**响应形状**开关
fn include_ops(call: &ToolCall) -> bool {
    arg_bool(call, crate::tools::INCLUDE_OPS_PARAM, false)
}

/// 渲染/母带导出前的缺音频资产阻断：避免缺片段时仍写出“部分母带”冒充成功。
fn ensure_render_audio_assets_present(
    domain: &Domain,
    project: &YebanProjectV1,
) -> Result<(), Fault> {
    let assets = domain.asset_snapshot();
    let missing = store::missing_audio_assets(project, &assets);
    if missing.is_empty() {
        return Ok(());
    }
    let mut items = Vec::with_capacity(missing.len());
    for hash in &missing {
        for (track_id, track) in &project.tracks {
            for (placement_id, placement) in &track.clips {
                let matched = project
                    .clip_pool
                    .get(&placement.clip_id)
                    .is_some_and(|entry| {
                        matches!(
                            &entry.content,
                            ClipContent::Audio { asset, .. } if asset == hash
                        )
                    });
                if matched {
                    items.push(serde_json::json!({
                        "hash": hash.as_str(),
                        "trackId": track_id.to_canonical_string(),
                        "clipId": placement.clip_id.to_canonical_string(),
                        "placementId": placement_id.to_canonical_string(),
                        "originalPath": project
                            .assets
                            .get(hash)
                            .map(|meta| meta.original_path.clone())
                            .unwrap_or_default(),
                        "message": format!("audio clip references missing asset hash `{}`", hash.as_str()),
                    }));
                }
            }
        }
    }
    let hashes: Vec<String> = missing
        .iter()
        .map(|hash| hash.as_str().to_owned())
        .collect();
    Err(fault_json!(io_error, format!(
            "工程含 {} 个缺失音频资产，拒绝渲染以免写出不完整母带: {hashes:?}",
            missing.len()
        ), "reason": "missingAudioAssetsBlocked",
            "missingAudioAssets": items,
            "missingAssets": hashes,
            "rendered": false,
            "hint": "先补齐/重链或重新导入缺失音频资产（缺资产列表见 missingAudioAssets），再重试渲染；本次未写出任何目标文件",
            "nextStep": {"action": "补齐缺失音频资产后重试渲染；不要声称本次已渲染完整母带", "needsReplacement": true}))
}

/// 给批量 `outputs[index]` 预检失败的 fault 标注项序号与字段名，
/// 保留原 reason/rule/hint，调用方能定位是哪一项非法。
fn annotate_output_item_fault(fault: Fault, index: usize) -> Fault {
    match fault {
        Fault::Domain {
            code,
            message,
            data,
        } => {
            let mut data = match data {
                Some(Value::Object(map)) => Value::Object(map),
                Some(other) => serde_json::json!({ "detail": other }),
                None => serde_json::json!({}),
            };
            if let Value::Object(map) = &mut data {
                map.insert("index".to_owned(), Value::from(index));
                map.insert(
                    "field".to_owned(),
                    Value::from(format!("outputs[{index}].path")),
                );
            }
            Fault::Domain {
                code,
                message: format!("`outputs[{index}]` 非法，整批未渲染未落盘：{message}"),
                data: Some(data),
            }
        }
        other => other,
    }
}

/// `yeban_render_master`。
fn plan_render_master(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    ensure_render_audio_assets_present(domain, project)?;
    let project_path = domain.active_path().ok_or_else(no_active_project)?;
    let (arguments, range) = resolve_range_arguments(project, &call.arguments, domain.locale())?;
    let mut request = render::validate_with_sample_rate_locale(
        &arguments,
        Some(project.sample_rate()),
        domain.locale(),
    )?;
    if let Some(range) = &range {
        request.section = range.section.clone();
    }
    let overwrite = arg_bool(call, "overwrite", false);
    if let Some(outputs) = render::parse_outputs_with_locale(&call.arguments, domain.locale())? {
        if let Some(field) = ["path", "startTick", "endTick"]
            .iter()
            .find(|field| call.arguments.contains_key(**field))
        {
            return Err(fault_json!(
                invalid_param,
                format!(
                    "`outputs` 批量导出不能与顶层 `{field}` 同时给出：每个输出项的 path/startTick/endTick 逐项写进 `outputs[]`，避免语义歧义"
                ),
                "field": field,
                "reason": "renderOutputsWithScalarSelector",
                "scalarSelectorFields": ["path", "startTick", "endTick"],
                "maxOutputs": render::MAX_RENDER_OUTPUTS,
                "hint": "删掉顶层 path/startTick/endTick，把各自取值移到 outputs[i] 对应字段"
            ));
        }
        if request.contributions {
            return Err(fault_json!(
                invalid_param,
                "`outputs` 批量导出与 `contributions:true` 不能同时给：逐轨贡献每项都要额外整曲重渲（1 + N 轨×项数），批量逐项结果只承载交付摘要，不支持静默跳过贡献",
                "field": "contributions",
                "reason": "renderOutputsContributionsUnsupported",
                "maxOutputs": render::MAX_RENDER_OUTPUTS,
                "hint": "需要逐轨贡献请用单输出调用 `yeban_render_master`（不带 outputs）"
            ));
        }
        // 先一次性校完所有项（tailSeconds 与区间互斥等），保证结构/参数错误零渲染。
        let item_requests: Vec<render::RenderRequest> = outputs
            .iter()
            .enumerate()
            .map(|(index, spec)| request.with_output(spec, index, domain.locale()))
            .collect::<Result<_, _>>()?;
        // T-FIX-2021305 / ISS-MYCCPGBG-CEB2FA：子项路径合法性（扩展名与
        // format 不符、占位符/tilde、.yeban/锁文件、活跃工程、沙箱外、
        // 目录/FIFO/悬空符号链接等 guard 类）同样整批预检：任一项非法
        // 整批响亮拒绝、零渲染零落盘，不得让合法前项先落盘再报后项非法。
        // 目标已存在（overwrite=false）与渲染期失败仍逐项披露、部分成功，
        // 那是运行时状态而非参数非法，语义不变。
        for (index, item_request) in item_requests.iter().enumerate() {
            let item_path = item_request
                .output_path(project_path)
                .map_err(|fault| annotate_output_item_fault(fault, index))?;
            store::guard_file_output(&item_path, Some(project_path), item_request.format())
                .map_err(|fault| annotate_output_item_fault(fault, index))?;
        }
        let sandbox_path = domain.export_sandbox_project_path();
        let mut prepared = Vec::with_capacity(outputs.len());
        for (spec, item_request) in outputs.into_iter().zip(item_requests) {
            let started = std::time::Instant::now();
            // 覆盖先拒绝：每项在渲染前先查目标路径（含占位/沙箱/符号链接/
            // 已存在目标）；该项失败只记录本项，不吞其余项结果、不静默覆盖。
            let outcome = (|| -> Result<Box<render::RenderArtifact>, Fault> {
                let item_path = item_request.output_path(project_path)?;
                store::guard_file_output(&item_path, Some(project_path), item_request.format())?;
                if !overwrite {
                    store::ensure_export_target_absent(&item_path)?;
                }
                store::with_sandbox_project_path(sandbox_path, || {
                    render::build(
                        project,
                        project_path,
                        &item_request,
                        domain.now_ms(),
                        domain,
                    )
                })
                .map(Box::new)
            })();
            let duration_ms = render::elapsed_ms(started);
            prepared.push(match outcome {
                Ok(artifact) => render::PreparedRenderOutput::Ready {
                    spec,
                    artifact,
                    duration_ms,
                },
                Err(fault) => render::PreparedRenderOutput::Failed {
                    spec,
                    fault,
                    duration_ms,
                },
            });
        }
        return Ok(Plan::RenderMaster {
            artifact: None,
            outputs: prepared,
            request: Some(Box::new(request)),
            overwrite,
        });
    }
    let out_path = request.output_path(project_path)?;
    // Always guard target path (placeholder / sandbox / FIFO / dangling symlink)
    // synchronously before spawning the background render worker, even when overwrite=true.
    store::guard_file_output(&out_path, Some(project_path), request.format())?;
    if !overwrite {
        store::ensure_export_target_absent(&out_path)?;
    }
    let sandbox_path = domain.export_sandbox_project_path();
    let mut artifact = store::with_sandbox_project_path(sandbox_path, || {
        render::build(project, project_path, &request, domain.now_ms(), domain)
    })
    .map_err(|fault| attach_render_pending(domain, fault))?;
    if request.contributions {
        artifact.contributions = Some(
            store::with_sandbox_project_path(sandbox_path, || {
                render::track_contributions(
                    project,
                    project_path,
                    &artifact,
                    &request,
                    domain.now_ms(),
                    domain,
                )
            })
            .map_err(|fault| attach_render_pending(domain, fault))?,
        );
    }
    Ok(Plan::RenderMaster {
        artifact: Some(Box::new(artifact)),
        outputs: Vec::new(),
        request: None,
        overwrite,
    })
}

/// `yeban_render_master_start`：只校验参数并算出成本预告；**不渲染、不落盘**。
fn plan_render_master_start(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    ensure_render_audio_assets_present(domain, project)?;
    let project_path = domain.active_path().ok_or_else(no_active_project)?;
    let (arguments, range) = resolve_range_arguments(project, &call.arguments, domain.locale())?;
    let mut request = render::validate_with_sample_rate_locale(
        &arguments,
        Some(project.sample_rate()),
        domain.locale(),
    )?;
    if let Some(range) = &range {
        request.section = range.section.clone();
    }
    if call.arguments.contains_key("outputs") {
        return Err(fault_json!(
            invalid_param,
            "`outputs` 批量导出只支持同步 `yeban_render_master`；`yeban_render_master_start` 异步任务只接受单输出参数（避免把异步任务状态/取消语义与 N 项队列混在一起，⛔ 不静默忽略 outputs）",
            "field": "outputs",
            "reason": "renderOutputsAsyncUnsupported",
            "maxOutputs": render::MAX_RENDER_OUTPUTS,
            "hint": "同步批量导出请调用 `yeban_render_master` + `outputs`；异步渲染请去掉 outputs 并使用顶层 path/startTick/endTick"
        ));
    }
    // ISS-MY7YY2H2-E3D0E0：异步 start 与同步 build 共用 plan_basis 的时长/区间预检
    // （工程终点、frames/durationSeconds 冲突），提交即拒绝，不再先返回 rendering 等 poll 失败。
    let _ = render::plan_basis(project, &request)?;
    let overwrite = arg_bool(call, "overwrite", false);
    let out_path = request.output_path(project_path)?;
    // Always guard target path (placeholder / sandbox / FIFO / dangling symlink)
    // synchronously before spawning the background render worker, even when overwrite=true.
    store::guard_file_output(&out_path, Some(project_path), request.format())?;
    if !overwrite {
        store::ensure_export_target_absent(&out_path)?;
    }
    let contributions = render_task::ContributionsPlan::for_project(project, &request);
    Ok(Plan::RenderMasterStart {
        request: Box::new(request),
        contributions,
        overwrite,
    })
}

/// `yeban_render_master_status`：按 `renderId` 找任务；未知 id 必须响亮失败。
fn plan_render_master_status(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let render_id = arg_str(call, "renderId").ok_or_else(|| {
        Fault::invalid_param_msg("yeban_render_master_status 需要非空字符串 renderId")
    })?;
    if domain.render_tasks.get(render_id).is_none() {
        return Err(render_not_found(domain, render_id));
    }
    Ok(Plan::RenderMasterStatus {
        render_id: render_id.to_owned(),
        include_result: arg_bool(call, "includeResult", false),
    })
}

/// `yeban_render_master_cancel`：验证参数与任务存在性；排队/运行状态在 apply 判定。
fn plan_render_master_cancel(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let render_id = arg_str(call, "renderId").ok_or_else(|| {
        Fault::invalid_param_msg("yeban_render_master_cancel 需要非空字符串 renderId")
    })?;
    if domain.render_tasks.get(render_id).is_none() {
        return Err(render_not_found(domain, render_id));
    }
    Ok(Plan::RenderMasterCancel {
        render_id: render_id.to_owned(),
    })
}

/// `yeban_merge_proposal`。
fn plan_merge(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    require_active(domain)?;
    if domain.is_read_only() {
        return Err(fault_json!(
            io_error,
            "project is opened read-only; cannot merge proposal".to_owned(),
            "reason": "readOnlyProject",
        ));
    }
    merge_plan(
        domain,
        arg_id(call, "proposalId")?,
        arg_str(call, "commitMessage").map(str::to_owned),
    )
}

/// 合并计划的**唯一**构造点：身份查找 + 缺省提交信息口径。
fn merge_plan(
    domain: &Domain,
    proposal_id: EntityId,
    commit_message: Option<String>,
) -> Result<Plan, Fault> {
    require_active(domain)?;
    validate_commit_message("commitMessage", commit_message.as_deref())?;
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
    require_active(domain)?;
    if domain.is_read_only() {
        return Err(fault_json!(
            io_error,
            "project is opened read-only; cannot reject proposal".to_owned(),
            "reason": "readOnlyProject",
        ));
    }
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
    require_active(domain)?;
    validate_commit_message("reason", reason.as_deref())?;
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
fn proposal_for_host(domain: &Domain, proposal_id: &str) -> Result<(EntityId, Proposal), Fault> {
    require_active(domain)?;
    let id = parse_id(proposal_id, "proposalId")?;
    let snapshot = domain
        .proposal(&id)
        .ok_or_else(|| proposal_not_found(domain, &id))?;
    Ok((id, snapshot.clone()))
}

/// `PROPOSAL_NOT_FOUND` 的载荷（带上已知提案，便于调用方自纠）。
fn proposal_not_found(domain: &Domain, id: &EntityId) -> Fault {
    let open = domain.open_proposals();
    let known: Vec<Value> = open.iter().map(|record| record.summary()).collect();
    let known_count = known.len();
    let id_text = id.to_canonical_string();
    let known_count_text = known_count.to_string();
    fault_json!(domain_with_data, ErrorCode::ProposalNotFound,
        domain
            .locale()
            .render(Msg::ProposalNotFoundDetail, &[&id_text, &known_count_text]),
        "reason": "proposalNotFound",
            "proposalId": id.to_canonical_string(),
            "knownProposals": known,
            "knownCount": known_count,
            "listTool": "yeban_list_proposals",)
}

/// `yeban_edit_automation` [ADR-0001 **D46** 第 1 类能力]。
fn plan_edit_automation(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let track_ref = name_refs::resolve_track_required(project, &call.arguments, domain.locale())?;
    let track_id = track_ref.id;
    let mut edit = automation::plan_with_cached_digest(
        project,
        &call.arguments,
        track_id,
        domain.project_digest(),
        domain.locale(),
    )?;
    edit.resolved_ids = track_ref.echo_value();
    Ok(Plan::EditAutomation {
        edit: Box::new(edit),
    })
}

/// `yeban_query_engine_state` [ADR-0001 **D46** 第 2 类能力]（**只读**）。
fn plan_query_engine_state(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let track_id =
        name_refs::resolve_track(project, &call.arguments, domain.locale())?.map(|r| r.id);
    let since = arg_u64(call, "since")?;
    let transport_only = arg_bool(call, "transportOnly", false);
    if transport_only && track_id.is_some() {
        return Err(fault_json!(invalid_param,
            "`transportOnly` 只查走带, 不能与 trackId/trackName/trackIndex 同给; 查某轨设备链请去掉 transportOnly (可带 since 走 delta)",
            "reason": "transportOnlyWithTrack",));
    }
    let undo_display = domain.undo_display();
    let mut data = engine_state::snapshot(
        project,
        engine_state::SessionInputs {
            session: domain.session(),
            undo: &undo_display,
            undo_cursor: undo_display.undoable,
            history: &domain.graph.history_stats(),
            state_revision: domain.state_revision(),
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
        transport_only,
    )?;
    if let Some(map) = data.as_object_mut() {
        map.insert("dirty".to_owned(), Value::from(domain.is_dirty()));
        map.insert(
            "activePath".to_owned(),
            domain
                .save_target_path()
                .map_or(Value::Null, |path| Value::from(path.display().to_string())),
        );
        // ISS-MY7VJDTQ-D6E3D5: 与 query/export/save 同口径披露未合并
        // 提案（有才出现）；delta/transportOnly 瘦身形态同样披露，
        // 否则走带轮询会把主分支状态误读为已含提案。
        if let Some(pending) = pending_proposals_value(domain, PendingDisclosure::NoSave) {
            map.insert("pendingProposals".to_owned(), pending);
        }
    }
    Ok(Plan::EngineState { data })
}

/// `yeban_launch_scene`（`#290`）：解析场景 + 检查宿主口 + 组一条待排队请求。
fn plan_launch_scene(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let scene_id_text = arg_str(call, "sceneId").ok_or_else(|| {
        fault_json!(invalid_param, "`sceneId` 必填（26 字符 ULID）", "reason": "sceneIdRequired",
                "hint": "用 yeban_query_project 的 entities[] 读 kind == \"scene\" 的 id",)
    })?;
    let resolved = scene_launch::resolve(project, scene_id_text)?;
    if !domain.scene_launch_host_attached() {
        return Err(
            fault_json!(conflict, "本形态没有引擎：独立 stdio 进程（形态 B）不托管 yeban-engine，\
             yeban_launch_scene 无法启动场景。", "reason": "engineUnavailable",
                "form": "stdio",
                "hostAttached": false,
                "hint": "请在形态 A（yeban-app 的进程内控制面）里调用；\
                         本 crate 的依赖图里没有 yeban-engine（见 check_mcp_dependency_direction.py 的 FORBIDDEN）",),
        );
    }
    if domain.pending_scene_launch_count() >= scene_launch::MAX_PENDING_SCENE_LAUNCHES {
        return Err(fault_json!(busy, format!(
                "场景启动队列已满（容量 {} 条）：宿主还没有取走上一批请求",
                scene_launch::MAX_PENDING_SCENE_LAUNCHES
            ), "reason": "sceneLaunchQueueFull",
                "capacity": scene_launch::MAX_PENDING_SCENE_LAUNCHES,
                "pending": domain.pending_scene_launch_count(),));
    }
    let data = resolved.data(false);
    Ok(Plan::LaunchScene {
        request: resolved.request,
        data,
    })
}

/// `yeban_list_proposals` `[#176]`（**只读**）。
/// Compare `current` and `after` clip pools & placements to find the earliest
/// tick that differs so `yeban_audition_proposal` can center its preview window
/// on edits past the default opening seconds.
fn earliest_changed_tick(current: &YebanProjectV1, after: &YebanProjectV1) -> Option<u64> {
    let mut best: Option<u64> = None;
    let mut consider = |tick: u64| {
        best = Some(best.map_or(tick, |prev| prev.min(tick)));
    };
    let mut changed_clips = std::collections::BTreeSet::new();
    for (clip_id, entry) in &after.clip_pool {
        if current.clip_pool.get(clip_id) != Some(entry) {
            changed_clips.insert(*clip_id);
        }
    }
    for (clip_id, entry) in &current.clip_pool {
        if after.clip_pool.get(clip_id) != Some(entry) {
            changed_clips.insert(*clip_id);
        }
    }
    for (track_id, track) in &after.tracks {
        let old_track = current.tracks.get(track_id);
        for (pid, p) in &track.clips {
            let old_p = old_track.and_then(|t| t.clips.get(pid));
            if old_p != Some(p) {
                consider(p.start_tick);
            } else if changed_clips.contains(&p.clip_id) {
                if let (Some(old_c), Some(new_c)) = (
                    current.clip_pool.get(&p.clip_id),
                    after.clip_pool.get(&p.clip_id),
                ) && let (
                    yeban_model::ClipContent::Midi { notes: old_n, .. },
                    yeban_model::ClipContent::Midi { notes: new_n, .. },
                ) = (&old_c.content, &new_c.content)
                {
                    for (nid, note) in new_n {
                        if old_n.get(nid) != Some(note) {
                            consider(p.start_tick.saturating_add(note.start_tick));
                        }
                    }
                    for (nid, note) in old_n {
                        if !new_n.contains_key(nid) {
                            consider(p.start_tick.saturating_add(note.start_tick));
                        }
                    }
                } else {
                    consider(p.start_tick);
                }
            }
        }
        if let Some(old_t) = old_track {
            for (pid, p) in &old_t.clips {
                if !track.clips.contains_key(pid) {
                    consider(p.start_tick);
                }
            }
            for (target, lane) in &track.automation_lanes {
                match old_t.automation_lanes.get(target) {
                    None => {
                        for pt in lane.points.values() {
                            consider(pt.tick);
                        }
                    }
                    Some(old_lane) if old_lane != lane => {
                        for (pt_id, pt) in &lane.points {
                            if old_lane.points.get(pt_id) != Some(pt) {
                                consider(pt.tick);
                            }
                        }
                        for (pt_id, pt) in &old_lane.points {
                            if !lane.points.contains_key(pt_id) {
                                consider(pt.tick);
                            }
                        }
                    }
                    Some(_) => {}
                }
            }
            for (target, old_lane) in &old_t.automation_lanes {
                if !track.automation_lanes.contains_key(target) {
                    for pt in old_lane.points.values() {
                        consider(pt.tick);
                    }
                }
            }
        } else {
            for lane in track.automation_lanes.values() {
                for pt in lane.points.values() {
                    consider(pt.tick);
                }
            }
        }
    }
    for (track_id, old_track) in &current.tracks {
        if !after.tracks.contains_key(track_id) {
            for p in old_track.clips.values() {
                consider(p.start_tick);
            }
            for lane in old_track.automation_lanes.values() {
                for pt in lane.points.values() {
                    consider(pt.tick);
                }
            }
        }
    }
    for (tick, bpm) in &after.tempo_map {
        if current.tempo_map.get(tick) != Some(bpm) {
            consider(*tick);
        }
    }
    for tick in current.tempo_map.keys() {
        if !after.tempo_map.contains_key(tick) {
            consider(*tick);
        }
    }
    for (tick, ts) in &after.time_signature_map {
        if current.time_signature_map.get(tick) != Some(ts) {
            consider(*tick);
        }
    }
    for tick in current.time_signature_map.keys() {
        if !after.time_signature_map.contains_key(tick) {
            consider(*tick);
        }
    }
    best
}

fn plan_audition_proposal(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    require_active(domain)?;
    let proposal_id = arg_str(call, "proposalId").ok_or_else(|| {
        fault_json!(invalid_param, "yeban_audition_proposal 需要非空字符串 proposalId", "field": "proposalId",
                "reason": "missingProposalId",
                "hint": "先用 yeban_list_proposals 取 proposals[].proposalId",)
    })?;
    let id = parse_id(proposal_id, "proposalId")?;
    let record = domain
        .proposal(&id)
        .ok_or_else(|| proposal_not_found(domain, &id))?;
    if record.status != ProposalStatus::Open {
        return Err(fault_json!(conflict, format!(
                "提案 {id} 状态是 {:?}，只有未合并（open）的提案可以试听",
                record.status
            ), "proposalId": id.to_canonical_string(),
                "status": format!("{:?}", record.status),
                "reason": "proposalNotOpen",));
    }
    let summary = record.summary();
    let seconds = match call.arguments.get("seconds") {
        None => 10.0_f64,
        Some(Value::Number(number)) => number.as_f64().ok_or_else(|| {
            fault_json!(invalid_param, "seconds 必须是有限数字", "field": "seconds", "reason": "invalidSeconds")
        })?,
        Some(other) => {
            return Err(fault_json!(invalid_param, "seconds 必须是数字", "field": "seconds",
                    "received": other.clone(),
                    "reason": "invalidSeconds",));
        }
    };
    if !seconds.is_finite() || seconds <= 0.0 || seconds > 30.0 {
        return Err(
            fault_json!(invalid_param, format!("seconds = {seconds} 越界：必须满足 0 < seconds <= 30"), "field": "seconds",
                "min": 0,
                "exclusiveMin": 0,
                "max": 30,
                "reason": "secondsOutOfRange",),
        );
    }
    let output_path_arg = match call.arguments.get("outputPath") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err(fault_json!(
                    invalid_param,
                    "outputPath must be a non-empty string",
                    "field": "outputPath",
                    "reason": "emptyOutputPath",
                ));
            }
            Some(PathBuf::from(trimmed))
        }
        Some(other) => {
            return Err(fault_json!(
                invalid_param,
                format!("outputPath must be a string, got {other}"),
                "field": "outputPath",
                "reason": "invalidOutputPath",
            ));
        }
    };
    let overwrite = arg_bool(call, "overwrite", false);
    let project_path = domain.active_path().ok_or_else(no_active_project)?;
    let sandbox_path = domain.export_sandbox_project_path();
    let guarded_output = if let Some(raw_out) = output_path_arg {
        let out_path = if raw_out.is_absolute() {
            raw_out
        } else {
            project_path
                .parent()
                .map_or_else(|| raw_out.clone(), |dir| dir.join(&raw_out))
        };
        store::guard_file_output_with_sandbox(&out_path, Some(project_path), sandbox_path, "wav")?;
        if !overwrite {
            store::ensure_export_target_absent(&out_path)?;
        }
        Some(out_path)
    } else {
        None
    };
    let after = proposal_project_after(domain, proposal_id)?.ok_or_else(|| {
        fault_json!(conflict, format!("提案 {id} 模拟合并后与当前工程逐字节相同，没有可试听的第二分支"), "proposalId": id.to_canonical_string(),
                "reason": "auditionNoDifference",)
    })?;
    let mut arguments = serde_json::Map::new();
    arguments.insert("format".to_owned(), Value::from("wav"));
    let auto_window = domain
        .active_project()
        .and_then(|current| earliest_changed_tick(current, &after))
        .and_then(|change_tick| {
            let tempo = after.tempo();
            let window_secs = seconds;
            let sample_rate = after.sample_rate().hz();
            let change_frames =
                tempo.frames_at_tick(change_tick, yeban_model::ids::PPQ, sample_rate)?;
            let window_frames = (window_secs * f64::from(sample_rate)).round().max(1.0) as u64;
            if change_frames < (window_frames * 4) / 5 {
                return None;
            }
            let start_frame = change_frames.saturating_sub(window_frames / 4);
            let end_frame = start_frame.saturating_add(window_frames);
            let start_tick =
                tempo.ticks_at_frame(start_frame, yeban_model::ids::PPQ, sample_rate)?;
            let end_tick = tempo
                .ticks_at_frame(end_frame, yeban_model::ids::PPQ, sample_rate)?
                .max(start_tick.saturating_add(1));
            Some((start_tick, end_tick))
        });
    if let Some((start_tick, end_tick)) = auto_window {
        arguments.insert("startTick".to_owned(), Value::from(start_tick));
        arguments.insert("endTick".to_owned(), Value::from(end_tick));
    } else {
        arguments.insert("durationSeconds".to_owned(), Value::from(seconds));
    }
    let request = render::validate_with_sample_rate_locale(
        &arguments,
        Some(after.sample_rate()),
        domain.locale(),
    )?;
    let now_ms = domain.now_ms();
    let artifact = store::with_sandbox_project_path(sandbox_path, || {
        render::build(&after, project_path, &request, now_ms, domain)
    })?;
    // T-FIX-2020331: `identicalToMain` compares rendered bytes against the
    // mainline in the same window/request, not project structure — freeze,
    // track-color and muted-track edits change the project but render
    // byte-identical audio. A mainline render failure must not fail the
    // audition: it is disclosed as a warning and reported as not identical.
    let mainline = domain.active_project().map(|current| {
        store::with_sandbox_project_path(sandbox_path, || {
            render::build(current, project_path, &request, now_ms, domain)
        })
    });
    let (identical_to_main, mainline_sha256, mainline_warning) = match mainline {
        Some(Ok(main)) => (main.bytes == artifact.bytes, Value::from(main.sha256), None),
        Some(Err(error)) => (
            false,
            Value::Null,
            Some(serde_json::json!({
                "code": "mainlineRenderFailedForComparison",
                "severity": "warning",
                "message": format!(
                    "mainline render in the same window failed; cannot verify identicalToMain by rendered bytes; reporting false: {error:?}"
                ),
            })),
        ),
        None => (false, Value::Null, None),
    };
    let mut data = artifact.details();
    if let Some(ref out_path) = guarded_output {
        data.insert(
            "path".to_owned(),
            Value::from(out_path.display().to_string()),
        );
        data.insert("bytes".to_owned(), Value::from(artifact.bytes.len()));
    } else {
        // Audition without outputPath never writes to disk; drop any phantom output path.
        data.remove("path");
    }
    let ignored_open: Vec<String> = domain
        .proposal_ids()
        .into_iter()
        .filter(|other| *other != id)
        .filter(|other| {
            domain
                .proposal(other)
                .is_some_and(|record| record.status == ProposalStatus::Open)
        })
        .map(|other| other.to_canonical_string())
        .collect();
    data.insert("audition".to_owned(), Value::from(true));
    data.insert(
        "auditionedProposalId".to_owned(),
        Value::from(id.to_canonical_string()),
    );
    data.insert(
        "ignoredOpenProposalIds".to_owned(),
        Value::from(ignored_open.clone()),
    );
    data.insert(
        "ignoredOpenProposalCount".to_owned(),
        Value::from(ignored_open.len()),
    );
    data.insert("dryRunOnly".to_owned(), Value::from(true));
    data.insert("projectChanged".to_owned(), Value::from(false));
    data.insert("wroteFile".to_owned(), Value::from(false));
    data.insert("identicalToMain".to_owned(), Value::from(identical_to_main));
    data.insert("mainlineSha256".to_owned(), mainline_sha256);
    if identical_to_main {
        data.insert(
            "noDifferenceReason".to_owned(),
            Value::from("renderedBytesIdenticalToMainline"),
        );
    }
    data.insert("proposal".to_owned(), summary);
    if let Some(current_project) = domain.active_project().cloned() {
        let base_moved = proposal_base_moved(domain, record);
        let outcome = proposal_rebase::rebase_merge_ops(&current_project, record, base_moved);
        let (ops, mut proposal_ws) = (outcome.ops, outcome.warnings);
        if let Some(detail) = outcome.conflict {
            proposal_ws.push(detail);
        }
        if let Some(warning) = mainline_warning {
            proposal_ws.push(warning);
        }
        proposal_ws.extend(proposal_warnings(
            &current_project,
            &after,
            &ops,
            Some(project_path),
            domain.locale(),
        ));
        if let Some(existing) = data.get("warnings").and_then(Value::as_array) {
            proposal_ws.extend(existing.iter().cloned());
        }
        if !proposal_ws.is_empty() {
            data.insert("warnings".to_owned(), Value::Array(proposal_ws.clone()));
            if let Some(Value::Object(diag)) = data.get_mut("diagnostics") {
                diag.insert("warnings".to_owned(), Value::Array(proposal_ws));
                diag.insert("ok".to_owned(), Value::from(false));
            }
        }
    }
    let audible = data
        .get("truePeakDbtp")
        .and_then(Value::as_f64)
        .is_some_and(|peak| peak > -120.0);
    data.insert("audible".to_owned(), Value::from(audible));
    if guarded_output.is_none() {
        data.insert(
            "wavBase64".to_owned(),
            Value::from(export_midi::base64_encode(&artifact.bytes)),
        );
    } else {
        data.insert("wavBase64Omitted".to_owned(), Value::from("writtenToDisk"));
    }
    let mut note = if identical_to_main {
        "proposal renders byte-identical audio to the mainline in this window (identicalToMain=true, mainlineSha256 == sha256); merging it changes no sound here."
            .to_owned()
    } else {
        "试听分支 = proposal_project_after 与真 merge 同一套模拟；回执只含前 seconds 秒，未写盘、未改提交图谱。".to_owned()
    };
    if !ignored_open.is_empty() {
        note.push_str(&format!(
            " ⚠ 另有 {} 个 open 提案未被纳入本次试听：{}（只试听 auditionedProposalId 一条，不叠加其它 pending）；要听叠加效果请先合并它们或逐条试听。",
            ignored_open.len(),
            ignored_open.join(", ")
        ));
    }
    if !audible {
        // 试听全静音（truePeakDbtp <= -120 或缺失）时必须响亮说明原因，不能只回
        // `audible:false` 让调用方以为“工具坏了/鼓机没声”。已有具体告警（缺失素材、
        // 鼓机键位不匹配、静音源、侧链等）时不重复塞泛化告警，只补一句试听说明。
        let warnings = data
            .get("warnings")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let has_specific = warnings.iter().any(|warning| {
            warning
                .get("code")
                .and_then(Value::as_str)
                .is_some_and(|code| {
                    matches!(
                        code,
                        "silentSources"
                            | "missingAudioAssets"
                            | "incompleteDrumNoteMap"
                            | "drumNotesUnmapped"
                    )
                })
        });
        if !has_specific {
            let mut warnings = warnings;
            warnings.push(serde_json::json!({
                "code": "auditionSilent",
                "severity": "warning",
                "message": "本次试听渲染为全静音（truePeakDbtp <= -120 dBTP 或峰值不可测）。常见原因：提案只换音源/效果器但该轨还没有 MIDI 音符或音频片段，或音符不在鼓机键位映射内，或相关轨被静音/独奏门控。请给该轨写入能发声的内容或按 warnings 里的具体告警处理后重试。",
            }));
            data.insert("warnings".to_owned(), Value::Array(warnings.clone()));
            if let Some(diagnostics) = data.get_mut("diagnostics")
                && let Some(object) = diagnostics.as_object_mut()
            {
                object.insert("warnings".to_owned(), Value::Array(warnings.clone()));
                object.insert("ok".to_owned(), Value::from(false));
            }
            if let Some(summary) = data.get_mut("summary")
                && let Some(object) = summary.as_object_mut()
            {
                object.insert(
                    "warnings".to_owned(),
                    Value::Array(
                        warnings
                            .iter()
                            .filter_map(|warning| warning.get("code").and_then(Value::as_str))
                            .map(Value::from)
                            .collect(),
                    ),
                );
            }
        }
        note.push_str(
            " ⚠ 试听结果为全静音：见 warnings（audible:false）；本回执不改工程，也不会自动补音符。",
        );
    }
    data.insert("note".to_owned(), Value::from(note));
    let output = guarded_output.map(|path| (path, artifact.bytes, overwrite));
    Ok(Plan::AuditionProposal {
        data: Value::Object(data),
        output,
    })
}

fn plan_list_proposals(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let wanted = match arg_str(call, "kind") {
        Some(kind) => match canonical_kind(kind) {
            Some(known) => Some(known),
            None => {
                return Err(fault_json!(invalid_param, format!(
                        "`kind` 只接受 {} 之一, 实际收到 `{kind}`",
                        PROPOSAL_KINDS.join(" / ")
                    ), "reason": "unknownProposalKind",
                        "field": "kind",
                        "received": kind,
                        "accepted": PROPOSAL_KINDS,));
            }
        },
        None => None,
    };
    // 无活跃工程统一口径（T-FIX-2020332）：空清单 + note 明示，不返回
    // 已关闭工程的陈旧提案，也不引导必报 noActiveProject 的 merge/reject。
    if domain.active_project().is_none() {
        return Ok(Plan::ListProposals {
            data: serde_json::json!({
                "proposals": [],
                "openCount": 0,
                "filteredCount": 0,
                "kindFilter": wanted,
                "totalCount": 0,
                "activeProject": false,
                "persisted": false,
                "restoredPendingCount": 0,
                "restoredProposalIds": [],
                "restoredProposalIdsTruncated": false,
                "omittedRestoredProposalIdCount": 0,
                "mergeTool": "yeban_merge_proposal",
                "note": domain.locale().render(Msg::ListNoActiveProject, &[]),
            }),
        });
    }
    // 计数口径（T-80 / ISS-MY7NDWJF-923A78）：`openCount` 恒为全部未合并
    // 提案数（不随 kind 过滤变化），`filteredCount` = 本次返回条数，
    // `kindFilter` 回显过滤条件（无过滤为 null），`totalCount` = 全部提案
    // 记录数（含已合并/已拒绝）。此前 kind 过滤时 openCount 静默变过滤
    // 计数而 totalCount 未过滤，只读 openCount 会误判无未合并提案。
    let all_open = domain.open_proposals();
    let open_count = all_open.len();
    let open: Vec<&Proposal> = all_open
        .into_iter()
        .filter(|record| wanted.is_none_or(|kind| record.kind == kind))
        .collect();
    // T-FIX-2021410 (ISS-MYCNAU38-891E4A): conflict disclosure shares
    // the creation-receipt computation, sibling-proposal conflicts
    // included; probing only against the main branch reported two
    // mutually exclusive pending proposals as conflict=false. Computed
    // over all open proposals so a kind filter cannot hide a sibling.
    let conflicts = open_proposal_conflicts(domain);
    let proposals: Vec<Value> = open
        .iter()
        .enumerate()
        .map(|(index, record)| {
            let mut entry = record.summary();
            if let Value::Object(fields) = &mut entry {
                fields.insert("index".to_owned(), Value::from(index as u64 + 1));
                fields.insert(
                    "baseCommitMoved".to_owned(),
                    Value::from(proposal_base_moved(domain, record)),
                );
            }
            if let Some(conflict) = conflicts
                .iter()
                .find(|conflict| conflict.proposal_id == record.id.to_canonical_string())
            {
                mark_proposal_conflict(&mut entry, conflict);
            }
            entry
        })
        .collect();
    let filtered_count = proposals.len();
    let returned_ids: Vec<&str> = proposals
        .iter()
        .filter_map(|entry| entry.get("proposalId").and_then(Value::as_str))
        .collect();
    let returned_conflicts: Vec<&OpenProposalConflict> = conflicts
        .iter()
        .filter(|conflict| returned_ids.contains(&conflict.proposal_id.as_str()))
        .collect();
    let conflict_count = returned_conflicts
        .iter()
        .filter(|conflict| conflict.conflict())
        .count();
    let sibling_conflict_ids: Vec<Value> = returned_conflicts
        .iter()
        .filter(|conflict| !conflict.sibling_ids.is_empty())
        .map(|conflict| Value::from(conflict.proposal_id.clone()))
        .collect();
    // T-FIX-2020710: saved-then-merged/rejected proposals are absent
    // here but still open on disk; disclose instead of "none".
    let restored_ids = close_discard_facts(domain).restored_ids;
    let persisted = proposals_persisted(domain) && restored_ids.is_empty();
    let locale = domain.locale();
    let open_count_text = open_count.to_string();
    let filtered_count_text = filtered_count.to_string();
    let mut note = match (wanted, filtered_count) {
        (Some(kind), 0) if open_count > 0 => {
            locale.render(Msg::ListKindEmptyOthers, &[kind, &open_count_text])
        }
        (Some(kind), 0) => locale.render(Msg::ListKindEmpty, &[kind]),
        (None, 0) => locale.render(Msg::ListNoOpen, &[]),
        (Some(kind), _) => locale.render(
            Msg::ListKindSummary,
            &[kind, &filtered_count_text, &open_count_text],
        ),
        (None, n) => locale.render(Msg::ListSummary, &[&n.to_string()]),
    };
    if !restored_ids.is_empty() {
        note.push_str(&locale.render(Msg::ListRestoredAppend, &[&restored_ids.len().to_string()]));
    }
    Ok(Plan::ListProposals {
        data: serde_json::json!({
            "proposals": proposals,
            "conflictCount": conflict_count,
            "siblingConflictCount": sibling_conflict_ids.len(),
            "siblingConflictProposalIds": sibling_conflict_ids,
            "openCount": open_count,
            "filteredCount": filtered_count,
            "kindFilter": wanted,
            "totalCount": domain.proposal_count(),
            "activeProject": true,
            "persisted": persisted,
            "restoredPendingCount": restored_ids.len(),
            "restoredProposalIds": bounded_proposal_ids(&restored_ids, MAX_DISCLOSED_PROPOSALS),
            "restoredProposalIdsTruncated": restored_ids.len() > MAX_DISCLOSED_PROPOSALS,
            "omittedRestoredProposalIdCount": restored_ids.len().saturating_sub(MAX_DISCLOSED_PROPOSALS),
            "mergeTool": "yeban_merge_proposal",
            "note": note,
        }),
    })
}

/// `yeban_import_audio` [ADR-0001 **D46** 第 3 类能力]。
fn plan_export_diagnostics(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    // 多模式参数不得静默丢弃：本工具一次只执行一个模式（matchReferenceDir 可带
    // alignMasterToReference，compareMasterPath 须带 referenceAudioPath），
    // 其余模式/伴随/诊断包参数混给一律响亮拒绝，不按优先级吞掉。
    {
        let present = |key: &str| call.arguments.get(key).is_some_and(|v| !v.is_null());
        let mut modes: Vec<&str> = Vec::new();
        if call.arguments.contains_key("setProjectConfig") {
            modes.push("setProjectConfig");
        }
        if arg_bool(call, "preflight", false) {
            modes.push("preflight");
        }
        if arg_str(call, "analyzeAudioPath").is_some() {
            modes.push("analyzeAudioPath");
        }
        if arg_str(call, "compareMasterPath").is_some() {
            modes.push("compareMasterPath");
        }
        if call.arguments.contains_key("wetDryTargets") {
            modes.push("wetDryTargets");
        }
        if arg_str(call, "matchReferenceDir").is_some() {
            modes.push("matchReferenceDir");
        }
        if modes.len() > 1 {
            return Err(fault_json!(
                invalid_param,
                format!(
                    "`yeban_export_diagnostics` 一次只执行一个模式，实际同时给了 {}；请拆开逐个调用，未执行任何模式",
                    modes.join(" + ")
                ),
                "reason": "exportDiagnosticsMultipleModes",
                "modes": modes,
                "hint": "保留一个模式参数再调用；matchReferenceDir 可带 alignMasterToReference，compareMasterPath 须带 referenceAudioPath",
            ));
        }
        let has_match = modes.contains(&"matchReferenceDir");
        let has_compare = modes.contains(&"compareMasterPath");
        let has_wet_dry = modes.contains(&"wetDryTargets");
        if let Some(align) = arg_str(call, "alignMasterToReference")
            && !align.trim().is_empty()
            && !has_match
        {
            return Err(fault_json!(
                invalid_param,
                "`alignMasterToReference` 必须与 `matchReferenceDir` 同给；单独传入不会生效，拒绝假成功",
                "reason": "alignMasterRequiresMatchReferenceDir",
                "field": "alignMasterToReference",
                "hint": "同时给 `matchReferenceDir`（参考分轨目录）让分轨对照后执行母带对齐；或先用 yeban_render_master 的 targetLufs/targetTruePeakDbtp 做独立对齐",
            ));
        }
        let orphan = if present("referenceAudioPath") && !has_compare {
            Some(("referenceAudioPath", "compareMasterPath"))
        } else if present("suggestPeq") && !has_compare {
            Some(("suggestPeq", "compareMasterPath"))
        } else if present("referenceTrackMap") && !has_match {
            Some(("referenceTrackMap", "matchReferenceDir"))
        } else if present("referenceNamePattern") && !has_match {
            Some(("referenceNamePattern", "matchReferenceDir"))
        } else if present("trackFilter") && !has_match {
            Some(("trackFilter", "matchReferenceDir"))
        } else if present("dryRun")
            && call.arguments.get("dryRun") != Some(&Value::Bool(false))
            && !has_match
            && !has_wet_dry
        {
            // Explicit dryRun:false = "do not simulate" = normal execution
            // of whatever face was chosen, so it behaves as absent (generic
            // MCP clients always send defaults; sibling includeProject:false
            // / overwrite:false / preflight:false already succeed). Only
            // dryRun:true orphans: analyze/preflight/setProjectConfig/zip
            // faces cannot simulate, so honouring it silently would run
            // for real. (T-FIX-2021315 / ISS-MYCCL4PA-2E574D)
            Some(("dryRun", "matchReferenceDir / wetDryTargets"))
        } else {
            None
        };
        if let Some((field, needs)) = orphan {
            return Err(fault_json!(
                invalid_param,
                format!("`{field}` 必须与 `{needs}` 同给；单独传入不会生效，拒绝静默丢弃"),
                "reason": "exportDiagnosticsOrphanParameter",
                "field": field,
                "hint": format!("同时给 `{needs}`，或去掉 `{field}` 再调用"),
            ));
        }
        if !modes.is_empty() {
            let mut bundle_params: Vec<&str> = Vec::new();
            if arg_str(call, "outDir").is_some_and(|s| !s.trim().is_empty()) {
                bundle_params.push("outDir");
            }
            if arg_bool(call, "includeProject", false) {
                bundle_params.push("includeProject");
            }
            if arg_bool(call, "overwrite", false) {
                bundle_params.push("overwrite");
            }
            if !bundle_params.is_empty() {
                return Err(fault_json!(
                    invalid_param,
                    format!(
                        "`{}` 只属于诊断包导出模式，与 `{}` 混给不会生效，拒绝静默丢弃",
                        bundle_params.join(" / "),
                        modes[0]
                    ),
                    "reason": "exportDiagnosticsBundleParamsWithMode",
                    "fields": bundle_params,
                    "mode": modes[0],
                    "hint": "去掉诊断包参数只跑该模式；或去掉模式参数只导出诊断包",
                ));
            }
        }
    }
    if let Some(cfg_val) = call.arguments.get("setProjectConfig") {
        let project = require_active(domain)?;
        let patch = cfg_val.as_object().ok_or_else(|| {
            Fault::invalid_param(
                "`setProjectConfig` 必须是 JSON 对象".to_owned(),
                serde_json::json!({
                    "code": "InvalidParameterRange",
                    "message": "`setProjectConfig` 必须是 JSON 对象",
                    "fix": "传入包含 exportEnd / sfzDefaultAmpVeltrack / masterInputTrimDb / masterAutoHeadroomPeakDb 的对象",
                }),
            )
        })?;
        let (updated, mut data) = audio_analysis::apply_project_config_patch(project, patch)?;
        if data["changed"] == Value::Bool(false) {
            // Same-value patch: no mutation, no modified-at bump, and the
            // receipt dirty flag reports the real pre-existing state.
            data["dirty"] = Value::from(domain.is_dirty());
            return Ok(Plan::Query { data });
        }
        return Ok(Plan::ApplyProjectMutation {
            project: Box::new(updated),
            data,
            commit: None,
        });
    }
    if arg_bool(call, "preflight", false) {
        let project = require_active(domain)?;
        let assets = domain.asset_snapshot();
        let report = audio_analysis::run_preflight(project, domain.active_path(), &assets);
        return Ok(Plan::Query { data: report });
    }
    if let Some(audio_path) = arg_str(call, "analyzeAudioPath") {
        let analysis = audio_analysis::analyze_audio_file(Path::new(audio_path), None)?;
        return Ok(Plan::Query {
            data: analysis.to_value(),
        });
    }
    if let Some(target_path) = arg_str(call, "compareMasterPath") {
        let Some(ref_path) = arg_str(call, "referenceAudioPath") else {
            return Err(Fault::invalid_param_msg(
                "`compareMasterPath` 必须与 `referenceAudioPath` 同给",
            ));
        };
        let suggest_peq = arg_bool(call, "suggestPeq", true);
        let data = audio_analysis::compare_master_files(
            Path::new(target_path),
            Path::new(ref_path),
            suggest_peq,
        )?;
        return Ok(Plan::Query { data });
    }
    if let Some(targets_val) = call.arguments.get("wetDryTargets") {
        let project = require_active(domain)?;
        let obj = targets_val.as_object().ok_or_else(|| {
            Fault::invalid_param_msg("`wetDryTargets` 必须是 `{ deviceId或名称: targetDb }` 对象")
        })?;
        if obj.is_empty() {
            // Empty targets calibrate nothing; returning calibratedCount 0
            // success would read as a real calibration (T-FIX-2021347).
            return Err(fault_json!(
                invalid_param,
                "`wetDryTargets` 为空对象，没有可校准的目标；拒绝假成功",
                "reason": "exportDiagnosticsEmptyModifier",
                "field": "wetDryTargets",
                "hint": "至少给一个 `{ deviceId或名称: targetDb }` 条目，或去掉 `wetDryTargets`",
            ));
        }
        let mut targets = BTreeMap::new();
        for (k, v) in obj {
            let num = v.as_f64().ok_or_else(|| {
                Fault::invalid_param_msg(format!("`wetDryTargets.{k}` 必须是数字（dB）"))
            })?;
            targets.insert(k.clone(), num);
        }
        let dry_run = arg_bool(call, "dryRun", true);
        let assets = domain.asset_snapshot();
        let fallback_path = PathBuf::from(".");
        let p_path = domain.active_path().unwrap_or(&fallback_path);
        let (data, updated) =
            audio_analysis::calibrate_reverb_wet_dry(project, p_path, &assets, &targets, dry_run)?;
        return match updated {
            Some(proj) => Ok(Plan::ApplyProjectMutation {
                project: Box::new(proj),
                data,
                commit: None,
            }),
            None => Ok(Plan::Query { data }),
        };
    }
    if let Some(ref_dir) = arg_str(call, "matchReferenceDir") {
        let project = require_active(domain)?;
        let dry_run = arg_bool(call, "dryRun", true);
        let track_map: Option<BTreeMap<String, String>> =
            match call.arguments.get("referenceTrackMap") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let obj = v.as_object().ok_or_else(|| {
                        Fault::invalid_param_msg("`referenceTrackMap` 必须是字符串映射对象")
                    })?;
                    let mut m = BTreeMap::new();
                    for (k, val) in obj {
                        let s = val.as_str().ok_or_else(|| {
                            Fault::invalid_param_msg(format!(
                                "`referenceTrackMap.{k}` 必须是字符串路径或文件名"
                            ))
                        })?;
                        m.insert(k.clone(), s.to_owned());
                    }
                    Some(m)
                }
            };
        let name_pattern = arg_str(call, "referenceNamePattern");
        let track_filter: Option<Vec<String>> = match call.arguments.get("trackFilter") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let arr = v.as_array().ok_or_else(|| {
                    Fault::invalid_param_msg("`trackFilter` must be an array of strings")
                })?;
                if arr.is_empty() {
                    // An empty filter excludes every track and reads as a
                    // clean match report; reject instead of silently
                    // meaning exclude-all (T-FIX-2021347).
                    return Err(fault_json!(
                        invalid_param,
                        "`trackFilter` 为空数组会排除全部轨道；拒绝静默 exclude-all",
                        "reason": "exportDiagnosticsEmptyModifier",
                        "field": "trackFilter",
                        "hint": "至少给一个轨道 id 或名称，或去掉 `trackFilter` 对照全部轨道",
                    ));
                }
                let mut list = Vec::with_capacity(arr.len());
                for item in arr {
                    let s = item.as_str().ok_or_else(|| {
                        Fault::invalid_param_msg("`trackFilter` 元素必须是字符串")
                    })?;
                    list.push(s.to_owned());
                }
                Some(list)
            }
        };
        let align_master = arg_str(call, "alignMasterToReference").map(Path::new);
        let assets = domain.asset_snapshot();
        let fallback_path = PathBuf::from(".");
        let p_path = domain.active_path().unwrap_or(&fallback_path);
        let (data, updated, ops) = audio_analysis::match_reference_directory_v2(
            project,
            p_path,
            &assets,
            Path::new(ref_dir),
            track_map.as_ref(),
            name_pattern,
            track_filter.as_deref(),
            dry_run,
            align_master,
        )?;
        return match updated {
            Some(proj) => Ok(Plan::ApplyProjectMutation {
                project: Box::new(proj),
                data,
                commit: (!ops.is_empty()).then(|| {
                    Box::new(ProjectMutationCommit {
                        ops,
                        message: "export_diagnostics match_reference calibration".to_owned(),
                    })
                }),
            }),
            None => Ok(Plan::Query { data }),
        };
    }
    let export = diagnostics::plan(
        &call.arguments,
        domain.active_path(),
        domain.export_sandbox_project_path(),
    )?;
    Ok(Plan::Diagnostics {
        export: Box::new(export),
    })
}

fn plan_import_audio(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let import = import_audio::plan(project, domain, &call.arguments, domain.locale())?;
    Ok(Plan::ImportAudio {
        import: Box::new(import),
    })
}

/// `yeban_list_instruments`（**只读**，审计 `N13`）：枚举会话 SFZ registry。
fn plan_list_instruments(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    if let Some(directory) = arg_str(call, "directory") {
        if arg_bool(call, "includeEffectParams", false) || arg_str(call, "effectGroup").is_some() {
            return Err(
                fault_json!(invalid_param, "`includeEffectParams` / `effectGroup` 只属于会话模式; 目录模式不返回效果参数表"
                    .to_owned(), "reason": "effectParamsWithDirectory",
                    "hint": "去掉 `directory` 再查效果参数; 或去掉发现面实参只扫目录",),
            );
        }
        let query = arg_optional_string(call, "query")?;
        if let Some(query) = query
            && query.trim().is_empty()
        {
            return Err(
                fault_json!(invalid_param, "`query` 不得为空串".to_owned(), "reason": "listQueryEmpty"),
            );
        }
        let limit = match arg_u64(call, "limit")? {
            None => None,
            Some(value) if (1..=1000).contains(&value) => Some(value as usize),
            Some(value) => {
                return Err(
                    fault_json!(invalid_param, format!("`limit` 必须是 1..=1000 的整数, 实际收到 {value}"), "parameter": "limit", "expected": "1..=1000", "received": value),
                );
            }
        };
        let offset = match arg_u64(call, "offset")? {
            None => 0,
            Some(value) if value <= 100_000 => value as usize,
            Some(value) => {
                return Err(
                    fault_json!(invalid_param, format!("`offset` 必须是 0..=100000 的整数, 实际收到 {value}"), "parameter": "offset", "expected": "0..=100000", "received": value),
                );
            }
        };
        let refresh = arg_bool(call, "refresh", false);
        return plan_list_instruments_directory(directory, query, limit, offset, refresh);
    }
    for name in ["query", "limit", "offset", "refresh"] {
        if call.arguments.contains_key(name) {
            return Err(
                fault_json!(invalid_param, format!("`{name}` 只属于目录模式; 会话模式不接受窗口/过滤参数"), "reason": "directoryWindowParamsRequireDirectory",
                    "parameter": name,
                    "hint": "给 `directory` 再用窗口/过滤; 或去掉该参数查会话 registry",),
            );
        }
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
        return Err(
            fault_json!(invalid_param, format!("未知效果器分组 `{group}`; 可选: {available:?}"), "reason": "unknownEffectGroup",
                "effectGroup": group,
                "availableGroups": available,
                "hint": "分组 id 逐字来自 effect_params 模块的 EFFECT_GROUPS 常量; 不猜近似名",),
        );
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

// 目录模式下算作**样本文件**的扩展名（小写比较）与音频导入共用唯一事实源
// `yeban_decode::SUPPORTED_AUDIO_IMPORT_EXTENSIONS`，⛔ 不得手抄一份清单
// （旧手抄表含不可导入的 mp3、漏可导入的 wave/aifc，双向误报，
// T-FIX-2016700）。样本不是乐器定义。

/// 目录走树结果（T-FIX-2020338）：文件清单外加四类显式披露——
/// 隐藏条目（默认排除）、跟随的 symlink 目录、跳过的重复/环目录、
/// 断链。旧实现隐藏全入列、symlink 目录与断链静默消失。
struct DirectoryWalk {
    files: Vec<PathBuf>,
    hidden_skipped: Vec<PathBuf>,
    symlinked_dirs: Vec<PathBuf>,
    /// (路径, 是否经 symlink 到达, 原因)；环与别名都记在这里。
    skipped_dirs: Vec<(PathBuf, bool, &'static str)>,
    broken_symlinks: Vec<PathBuf>,
}

/// 递归收集 `root` 下的全部普通文件（路径升序，确定性）。读目录失败
/// 响亮报错。隐藏条目（名字以 `.` 开头，root 本身除外）整棵排除并
/// 记录；symlink 目录跟随，但已访问过的 canonical 目录（环/别名）
/// 跳过并记录；断链记录不入列。真实目录先于 symlink 别名入队，
/// 同一目录的条目路径优先取真实路径。
fn collect_directory_files(root: &Path) -> Result<DirectoryWalk, Fault> {
    let mut walk = DirectoryWalk {
        files: Vec::new(),
        hidden_skipped: Vec::new(),
        symlinked_dirs: Vec::new(),
        skipped_dirs: Vec::new(),
        broken_symlinks: Vec::new(),
    };
    let mut visited: BTreeSet<PathBuf> = BTreeSet::new();
    let root_canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    visited.insert(root_canonical.clone());
    let mut queue: std::collections::VecDeque<PathBuf> = std::collections::VecDeque::new();
    queue.push_back(root.to_path_buf());
    while let Some(dir) = queue.pop_front() {
        // DirEntry::file_type 来自目录项本身、不另发 stat（T-FIX-2020320：
        // 逐件 symlink_metadata 是大目录重扫的主要成本）；取不到时按文件计。
        let mut entries: Vec<(PathBuf, Option<std::fs::FileType>)> = Vec::new();
        let read = std::fs::read_dir(&dir).map_err(|error| {
            fault_json!(io_error, format!("读目录失败: {} ({error})", dir.display()), "reason": "listDirectoryReadFailed",
                    "directory": dir.display().to_string(),
                    "ioError": error.kind().to_string(),)
        })?;
        for entry in read {
            let entry = entry.map_err(|error| {
                fault_json!(io_error, format!("读目录条目失败: {} ({error})", dir.display()), "reason": "listDirectoryReadFailed",
                        "directory": dir.display().to_string(),
                        "ioError": error.kind().to_string(),)
            })?;
            entries.push((entry.path(), entry.file_type().ok()));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        // 真实条目先处理、symlink 后处理：别名指向同级真实目录时
        // 真实路径先占 visited，条目路径不被别名抢走。
        entries.sort_by_key(|(_, kind)| kind.is_some_and(|kind| kind.is_symlink()));
        for (path, file_type) in entries {
            let hidden = path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with('.'));
            if hidden {
                walk.hidden_skipped.push(path);
                continue;
            }
            match file_type {
                Some(kind) if kind.is_dir() => {
                    enqueue_walk_dir(&mut walk, &mut visited, &mut queue, path, false);
                }
                Some(kind) if kind.is_symlink() => {
                    // 可见名 symlink 指向 root 内隐藏条目不得绕过隐藏排除
                    // （T-FIX-2020562）：按 canonical 相对 root 的组件判定；
                    // root 外目标与显式指向隐藏目录的 root 不受影响。
                    let hidden_target =
                        std::fs::canonicalize(&path).ok().is_some_and(|canonical| {
                            canonical
                                .strip_prefix(&root_canonical)
                                .is_ok_and(|relative| {
                                    relative.components().any(|component| {
                                        component.as_os_str().to_string_lossy().starts_with('.')
                                    })
                                })
                        });
                    if hidden_target {
                        walk.hidden_skipped.push(path);
                        continue;
                    }
                    match std::fs::metadata(&path) {
                        Ok(metadata) if metadata.is_dir() => {
                            enqueue_walk_dir(&mut walk, &mut visited, &mut queue, path, true);
                        }
                        Ok(_) => walk.files.push(path),
                        Err(_) => walk.broken_symlinks.push(path),
                    }
                }
                _ => walk.files.push(path),
            }
        }
    }
    walk.files.sort();
    walk.hidden_skipped.sort();
    walk.symlinked_dirs.sort();
    walk.skipped_dirs.sort();
    walk.broken_symlinks.sort();
    Ok(walk)
}

fn enqueue_walk_dir(
    walk: &mut DirectoryWalk,
    visited: &mut BTreeSet<PathBuf>,
    queue: &mut std::collections::VecDeque<PathBuf>,
    path: PathBuf,
    via_symlink: bool,
) {
    let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    if !visited.insert(canonical) {
        walk.skipped_dirs
            .push((path, via_symlink, "alreadyVisited"));
        return;
    }
    if via_symlink {
        walk.symlinked_dirs.push(path.clone());
    }
    queue.push_back(path);
}

/// 一件磁盘 SFZ 的目录模式条目：**只解析文本、只 stat 样本，⛔ 不解码**。
fn directory_instrument_entry(path: &Path) -> Value {
    let base = serde_json::json!({
        "path": path.display().to_string(),
        "sessionScoped": false,
        "loaded": false,
        "source": "directory",
        "symlink": std::fs::symlink_metadata(path)
            .is_ok_and(|metadata| metadata.file_type().is_symlink()),
    });
    let fail = |entry: &mut Value, message: String| {
        entry["valid"] = Value::from(false);
        entry["warnings"] = serde_json::json!([]);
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
    let (regions, declared_samples) = match sfz::sfz_instrument_census(&text, path) {
        Ok(census) => census,
        Err(fault) => {
            let detail = match &fault {
                Fault::Domain { message, .. } => message.clone(),
                other => format!("{other:?}"),
            };
            return fail(&mut entry, format!("SFZ 解析失败: {detail}"));
        }
    };
    let mut declared: BTreeSet<PathBuf> = BTreeSet::new();
    let mut rejected: Vec<String> = Vec::new();
    for sample in declared_samples {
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
    entry["valid"] = Value::from(true);
    // 零 region 的 SFZ 解析成功但不出声（垃圾文本多落这里）：保留行
    // 并显式标注，不冒充可用乐器（T-FIX-2020338）。
    entry["warnings"] = if regions == 0 {
        serde_json::json!(["noRegions"])
    } else {
        serde_json::json!([])
    };
    entry["regions"] = Value::from(regions);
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
    let items = some_or_return!(
        parsed.get("items").and_then(Value::as_array),
        fail("manifest 缺 `items` 数组，不是样品清单形状".to_owned())
    );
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

/// 目录模式扫描缓存（T-FIX-2020320）：按根目录存已解析条目与 manifest
/// 对账，以目录树指纹校验。指纹覆盖全部文件路径（增删/改名样本都会变）
/// 加 SFZ/manifest 的长度与 mtime（原地改内容也会变）；指纹未变时条目
/// 与 manifest 直接复用，不再逐件读文件、算哈希、解析、stat 声明样本。
/// 指纹变了只重解析本次命中的乐器（`query` 窄化时未命中者不解析），
/// 已解析条目按路径增量合并，扩宽查询只补解析缺口。
struct DirectoryScanCache {
    fingerprint: String,
    entries: BTreeMap<PathBuf, Value>,
    manifest: Value,
}

fn directory_scan_cache() -> &'static Mutex<BTreeMap<PathBuf, DirectoryScanCache>> {
    static CACHE: std::sync::OnceLock<Mutex<BTreeMap<PathBuf, DirectoryScanCache>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// 目录树指纹：全部文件路径 + SFZ/manifest 的 (len, mtime) 与
/// unix 下的 (dev, ino, ctime)——同长度改写并还原 mtime（rsync/tar/
/// 备份还原）仍会变 ctime/ino，不得静默复用旧条目（T-FIX-2020562）。
fn directory_tree_fingerprint(files: &[PathBuf]) -> String {
    let mut buffer = String::new();
    for path in files {
        buffer.push_str(&path.display().to_string());
        buffer.push('\n');
        let extension = path
            .extension()
            .map(|ext| ext.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let is_manifest = path.file_name().is_some_and(|name| name == "manifest.json");
        if (extension == "sfz" || is_manifest)
            && let Ok(metadata) = std::fs::metadata(path)
        {
            #[cfg(unix)]
            let identity = {
                use std::os::unix::fs::MetadataExt as _;
                format!(
                    ":{}:{}:{}:{}",
                    metadata.dev(),
                    metadata.ino(),
                    metadata.ctime(),
                    metadata.ctime_nsec()
                )
            };
            #[cfg(not(unix))]
            let identity = String::new();
            buffer.push_str(&format!(
                "{}:{:?}{}\n",
                metadata.len(),
                metadata.modified().ok(),
                identity
            ));
        }
    }
    AssetHash::of_bytes(buffer.as_bytes()).as_str().to_owned()
}

/// `yeban_list_instruments` 的**目录模式**（B7，只读）。
///
/// 窗口/过滤/缓存（T-FIX-2020320）：`query` 对 SFZ 路径做大小写不敏感
/// 子串过滤且只解析命中者；`limit`/`offset` 切响应窗口（不给 `limit`
/// = 全部命中，兼容旧行为）；扫描条目按目录树指纹缓存，树未变不重解析，
/// `refresh` 强制重扫。`count` = 本次返回条数，`matchedCount` = 命中
/// 总数，`totalCount` = 目录内 SFZ 总数；声明/present/missing 合计按
/// 命中集统计（无 `query` 时即全目录，与旧口径一致）。
fn plan_list_instruments_directory(
    directory: &str,
    query: Option<&str>,
    limit: Option<usize>,
    offset: usize,
    refresh: bool,
) -> Result<Plan, Fault> {
    if directory.trim().is_empty() {
        return Err(
            fault_json!(invalid_param, "`directory` 不得为空串", "reason": "listDirectoryEmpty"),
        );
    }
    let root = PathBuf::from(directory);
    let metadata = std::fs::metadata(&root).map_err(|error| {
        fault_json!(io_error, format!("目录不存在或不可读: {} ({error})", root.display()), "reason": "listDirectoryNotFound",
                "directory": root.display().to_string(),
                "ioError": error.kind().to_string(),)
    })?;
    if !metadata.is_dir() {
        return Err(
            fault_json!(io_error, format!("`directory` 不是目录: {}", root.display()), "reason": "listDirectoryNotDirectory",
                "directory": root.display().to_string(),),
        );
    }
    let walk = collect_directory_files(&root)?;
    let files = &walk.files;
    let manifest_path = root.join("manifest.json");
    let mut sfz_paths: Vec<PathBuf> = Vec::new();
    let mut sample_file_count = 0usize;
    let mut unsupported: Vec<String> = Vec::new();
    for path in files {
        if *path == manifest_path {
            continue;
        }
        let extension = path
            .extension()
            .map(|ext| ext.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if extension == "sfz" {
            sfz_paths.push(path.clone());
        } else if yeban_decode::SUPPORTED_AUDIO_IMPORT_EXTENSIONS.contains(&extension.as_str()) {
            sample_file_count += 1;
        } else {
            unsupported.push(path.display().to_string());
        }
    }
    // 同一文件的别名（symlink 文件/目录别名）只留一条：按 canonical
    // 路径去重，保留字典序首条，重复逐条披露（T-FIX-2020338）。
    let mut canonical_first: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
    let mut duplicate_paths: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut deduped_sfz: Vec<PathBuf> = Vec::new();
    // 代表路径优先真实文件，别名只进 duplicatePaths 披露。
    sfz_paths.sort_by_key(|path| {
        (
            std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink()),
            path.clone(),
        )
    });
    for path in sfz_paths {
        let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        match canonical_first.get(&canonical) {
            Some(first) => duplicate_paths.push((path, first.clone())),
            None => {
                canonical_first.insert(canonical, path.clone());
                deduped_sfz.push(path);
            }
        }
    }
    deduped_sfz.sort();
    let sfz_paths = deduped_sfz;
    let needle = query.map(|value| value.to_lowercase());
    let matched: Vec<PathBuf> = sfz_paths
        .iter()
        .filter(|path| {
            needle
                .as_ref()
                .is_none_or(|needle| path.display().to_string().to_lowercase().contains(needle))
        })
        .cloned()
        .collect();
    // duplicatePath 披露与 duplicateContent 同为命中集口径
    // （T-FIX-2020562）：代表路径在命中集内、且别名路径命中 query
    //（无 query 时全量）才披露，避免 query 无命中仍报别名、或
    // query 命中代表路径却报不匹配的别名。
    let duplicate_paths: Vec<(PathBuf, PathBuf)> = duplicate_paths
        .into_iter()
        .filter(|(alias, first)| {
            matched.contains(first)
                && needle.as_ref().is_none_or(|needle| {
                    alias
                        .display()
                        .to_string()
                        .to_lowercase()
                        .contains(needle.as_str())
                })
        })
        .collect();
    let fingerprint = directory_tree_fingerprint(files);
    let cache_key = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    let (mut entries, manifest, manifest_reused) = {
        let cache = directory_scan_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match cache.get(&cache_key) {
            Some(cached) if !refresh && cached.fingerprint == fingerprint => {
                (cached.entries.clone(), cached.manifest.clone(), true)
            }
            _ => (BTreeMap::new(), Value::Null, false),
        }
    };
    let manifest = if manifest_reused {
        manifest
    } else if manifest_path.is_file() {
        directory_manifest_report(&root, &manifest_path)
    } else {
        Value::Null
    };
    let mut reparsed = 0usize;
    for path in &matched {
        if !entries.contains_key(path) {
            entries.insert(path.clone(), directory_instrument_entry(path));
            reparsed += 1;
        }
    }
    let reused = matched.len() - reparsed;
    {
        let mut cache = directory_scan_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !cache.contains_key(&cache_key) && cache.len() >= 8 {
            cache.clear();
        }
        cache.insert(
            cache_key,
            DirectoryScanCache {
                fingerprint,
                entries: entries.clone(),
                manifest: manifest.clone(),
            },
        );
    }
    // 同内容副本（不同文件、sha256 相同）保留行但标注 duplicateOf，
    // 口径为本次命中集（T-FIX-2020338）。
    let mut content_first: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut duplicate_content: Vec<(PathBuf, PathBuf)> = Vec::new();
    for path in &matched {
        if let Some(sha) = entries[path]["sha256"].as_str() {
            match content_first.get(sha) {
                Some(first) => duplicate_content.push((path.clone(), first.clone())),
                None => {
                    content_first.insert(sha.to_owned(), path.clone());
                }
            }
        }
    }
    let duplicate_content_of: BTreeMap<PathBuf, PathBuf> =
        duplicate_content.iter().cloned().collect();
    let mut parse_failure_count = 0usize;
    let mut empty_instrument_count = 0usize;
    let mut total_declared = 0usize;
    let mut total_present = 0usize;
    let mut total_missing = 0usize;
    for path in &matched {
        let entry = &entries[path];
        if entry["parseError"].is_string() {
            parse_failure_count += 1;
        } else {
            if entry["regions"].as_u64() == Some(0) {
                empty_instrument_count += 1;
            }
            total_declared += entry["declaredSampleCount"].as_u64().unwrap_or(0) as usize;
            total_present += entry["presentSampleCount"].as_u64().unwrap_or(0) as usize;
            total_missing += entry["missingSampleCount"].as_u64().unwrap_or(0) as usize;
        }
    }
    let window_end = limit.map_or(matched.len(), |limit| {
        offset.saturating_add(limit).min(matched.len())
    });
    let window: Vec<Value> = matched
        .iter()
        .skip(offset)
        .take(window_end.saturating_sub(offset))
        .map(|path| {
            let mut entry = entries[path].clone();
            entry["duplicateContentOf"] = duplicate_content_of
                .get(path)
                .map(|first| Value::from(first.display().to_string()))
                .unwrap_or(Value::Null);
            entry
        })
        .collect();
    let has_more = window_end < matched.len();
    let cache_hit = reparsed == 0 && manifest_reused;
    let note = if sfz_paths.is_empty() {
        format!(
            "目录 {} 里没有 SFZ 乐器定义（扫到 {} 个文件）; 装载走 `yeban_load_sfz`，\
             会话内枚举不给 `directory`。",
            root.display(),
            files.len()
        )
    } else if matched.is_empty() {
        format!(
            "目录 {} 里共 {} 件 SFZ 乐器定义，但 `query` 无命中; 换过滤词或去掉 `query` 全量枚举。",
            root.display(),
            sfz_paths.len()
        )
    } else {
        format!(
            "目录 {} 里共 {} 件 SFZ 乐器定义，命中 {} 件，本次返回 {} 件（offset {}）; \
             命中集声明样本 {} 个，本地 present {} 个、missing {} 个（missing 的乐器绑轨渲染会静音，\
             先按清单/样本来源补齐）。本模式只读磁盘、⛔ 不装载，`instrumentId` 仍以 \
             `yeban_load_sfz` 装载为准。{}",
            root.display(),
            sfz_paths.len(),
            matched.len(),
            window.len(),
            offset,
            total_declared,
            total_present,
            total_missing,
            if has_more {
                format!("还有更多命中，用 offset={window_end} 续取。")
            } else {
                String::new()
            }
        )
    };
    let mut disclosures: Vec<String> = Vec::new();
    if !walk.hidden_skipped.is_empty() {
        disclosures.push(format!("隐藏条目 {} 个已排除", walk.hidden_skipped.len()));
    }
    if !walk.symlinked_dirs.is_empty() {
        disclosures.push(format!(
            "symlink 目录 {} 个已跟随",
            walk.symlinked_dirs.len()
        ));
    }
    // 文件 symlink 与目录 symlink 同一跟随策略，同样披露
    // （T-FIX-2020694）；口径为本次命中集，与 parseFailureCount 一致。
    let symlinked_files: Vec<PathBuf> = matched
        .iter()
        .filter(|path| entries[*path]["symlink"].as_bool() == Some(true))
        .cloned()
        .collect();
    if !symlinked_files.is_empty() {
        disclosures.push(format!("symlink 文件 {} 个已跟随", symlinked_files.len()));
    }
    let skipped_symlink_dirs = walk
        .skipped_dirs
        .iter()
        .filter(|(_, via_symlink, _)| *via_symlink)
        .count();
    if !walk.skipped_dirs.is_empty() {
        disclosures.push(format!("重复/环目录 {} 个已跳过", walk.skipped_dirs.len()));
    }
    if !walk.broken_symlinks.is_empty() {
        disclosures.push(format!("断链 {} 个", walk.broken_symlinks.len()));
    }
    if !duplicate_paths.is_empty() {
        disclosures.push(format!("同文件别名 {} 条已去重", duplicate_paths.len()));
    }
    if !duplicate_content.is_empty() {
        disclosures.push(format!("同内容副本 {} 件已标注", duplicate_content.len()));
    }
    if empty_instrument_count > 0 {
        disclosures.push(format!(
            "零 region 乐器 {} 件已标注 noRegions",
            empty_instrument_count
        ));
    }
    let note = if disclosures.is_empty() {
        note
    } else {
        format!("{note} 披露：{}。", disclosures.join("；"))
    };
    let path_examples = |paths: &[PathBuf]| -> Vec<String> {
        paths
            .iter()
            .take(5)
            .map(|path| path.display().to_string())
            .collect()
    };
    Ok(Plan::ListInstruments {
        data: serde_json::json!({
            "instruments": window,
            "count": window.len(),
            "totalCount": sfz_paths.len(),
            "matchedCount": matched.len(),
            "query": query,
            "offset": offset,
            "limit": limit,
            "hasMore": has_more,
            "nextOffset": if has_more { Value::from(window_end) } else { Value::Null },
            "cacheHit": cache_hit,
            "reparsedInstrumentCount": reparsed,
            "reusedInstrumentCount": reused,
            "mode": "directory",
            "directory": root.display().to_string(),
            "loadTool": "yeban_load_sfz",
            "scannedFileCount": files.len(),
            "sampleFileCount": sample_file_count,
            "unsupportedFileCount": unsupported.len(),
            "unsupportedExamples": unsupported.iter().take(5).cloned().collect::<Vec<_>>(),
            "parseFailureCount": parse_failure_count,
            "emptyInstrumentCount": empty_instrument_count,
            "hiddenSkippedCount": walk.hidden_skipped.len(),
            "hiddenSkippedExamples": path_examples(&walk.hidden_skipped),
            "symlinkedDirCount": walk.symlinked_dirs.len(),
            "symlinkedDirExamples": path_examples(&walk.symlinked_dirs),
            "symlinkedFileCount": symlinked_files.len(),
            "symlinkedFileExamples": path_examples(&symlinked_files),
            "skippedSymlinkDirCount": skipped_symlink_dirs,
            "skippedDirCount": walk.skipped_dirs.len(),
            "skippedDirExamples": walk.skipped_dirs.iter().take(5).map(|(path, via_symlink, reason)| serde_json::json!({
                "path": path.display().to_string(),
                "viaSymlink": via_symlink,
                "reason": reason,
            })).collect::<Vec<_>>(),
            "brokenSymlinkCount": walk.broken_symlinks.len(),
            "brokenSymlinkExamples": path_examples(&walk.broken_symlinks),
            "duplicatePathCount": duplicate_paths.len(),
            "duplicatePathExamples": duplicate_paths.iter().take(5).map(|(path, first)| serde_json::json!({
                "path": path.display().to_string(),
                "duplicateOf": first.display().to_string(),
            })).collect::<Vec<_>>(),
            "duplicateContentCount": duplicate_content.len(),
            "duplicateContentExamples": duplicate_content.iter().take(5).map(|(path, first)| serde_json::json!({
                "path": path.display().to_string(),
                "duplicateOf": first.display().to_string(),
            })).collect::<Vec<_>>(),
            "declaredSampleCount": total_declared,
            "presentSampleCount": total_present,
            "missingSampleCount": total_missing,
            "manifest": manifest,
            "note": note,
        }),
    })
}

/// `HostError` → `Fault`（与 `ara_host_error` 同一条映射：打不开库 ⇒
fn guard_plugin_path(path: &str) -> Result<(), Fault> {
    Host::validate_plugin_path(path)
        .map(|_| ())
        .map_err(|error| {
            fault_json!(invalid_param, format!("插件路径校验失败，拒绝加载: {error}"), "reason": "pluginPathNotAllowed",
                    "field": "pluginPath",
                    "received": path,
                    "pluginPath": path,
                    "hint": "插件路径须位于平台插件标准根或环境变量 YEBAN_VST3_PATHS/YEBAN_CLAP_PATHS 指定目录内；把该目录加入环境变量或换用根内插件后重试")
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
fn ara_session_not_found(domain: &Domain, session_id: &str) -> Fault {
    fault_json!(invalid_param, format!("没有 ARA 会话 `{session_id}`"), "reason": "araSessionNotFound",
            "loadedSessionIds": domain.ara_session_ids(),)
}

/// `yeban_ara_bind`：把一段音频 wav 绑定到 ARA 插件（只做实参校验 + 解码）。
fn plan_ara_bind(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    if !ara_session_limit_allows(domain.ara_sessions.len()) {
        return Err(
            fault_json!(invalid_param, format!("ARA 会话数已达上限 {MAX_ARA_SESSIONS}，请先解绑（yeban_ara_unbind）再绑定"), "reason": "araSessionLimitReached",
                "limit": MAX_ARA_SESSIONS,
                "current": domain.ara_sessions.len(),),
        );
    }
    let plugin_path = arg_str(call, "pluginPath")
        .ok_or_else(|| Fault::invalid_param_msg("`pluginPath` 是必填实参"))?;
    let plugin_id = arg_str(call, "pluginId").map(str::to_owned);
    let wav_path =
        arg_str(call, "wavPath").ok_or_else(|| Fault::invalid_param_msg("`wavPath` 是必填实参"))?;
    let tempo_bpm = match call.arguments.get("tempoBpm") {
        None => 120.0,
        Some(Value::Number(number)) => {
            let value = number.as_f64().unwrap_or(f64::NAN);
            if !value.is_finite() || value <= 0.0 {
                return Err(fault_json!(invalid_param, format!(
                    "`tempoBpm` 须为有限正数（> 0，缺省 120），实际收到 {value}"
                ), "field": "tempoBpm",
                    "reason": "tempoBpmOutOfRange",
                    "received": value,
                    "expected": "finite number > 0",
                    "accepted": [120.0],
                    "hint": "把 `tempoBpm` 改为有限正数（例如 120）后重试"));
            }
            value
        }
        Some(other) => {
            return Err(fault_json!(invalid_param, format!(
                "`tempoBpm` 须为有限正数（> 0，缺省 120），实际收到 {other}"
            ), "field": "tempoBpm",
                "reason": "valueMustBeNumber",
                "received": other,
                "expected": "finite number > 0",
                "accepted": [120.0],
                "hint": "把 `tempoBpm` 改为有限正数（例如 120）后重试"));
        }
    };
    let max_loop = yeban_plugin_host::ara::MAX_LOOP_ITERATIONS;
    let loop_iterations = match call.arguments.get("loopIterations") {
        None => 1usize,
        Some(value) => match value.as_u64() {
            Some(number) if number >= 1 && number <= max_loop as u64 => {
                usize::try_from(number).map_err(|_| {
                    fault_json!(invalid_param, "`loopIterations` 超出平台整数范围", "field": "loopIterations",
                        "reason": "loopIterationsOutOfRange",
                        "received": value)
                })?
            }
            _ => {
                return Err(fault_json!(invalid_param, format!(
                    "`loopIterations` 须为 1..={max_loop} 的整数，实际收到 {value}"
                ), "field": "loopIterations",
                    "reason": "loopIterationsOutOfRange",
                    "received": value,
                    "min": 1,
                    "max": max_loop,
                    "expected": format!("integer in 1..={max_loop}"),
                    "hint": "把 `loopIterations` 改为 1..=4096 内的整数后重试"));
            }
        },
    };
    let muted = arg_bool(call, "muted", false);
    // 先完整解码 WAV，再校验插件路径：插件根限制不能掩盖坏 WAV 的解码诊断。
    let active_bytes: u64 = domain.ara_session_bytes.values().copied().sum();
    let (pcm, estimated_bytes) = ara::decode_wav_to_pcm(Path::new(wav_path), active_bytes)?;
    guard_plugin_path(plugin_path)?;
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
fn plan_ara_query(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let session_id = arg_str(call, "sessionId")
        .ok_or_else(|| Fault::invalid_param_msg("`sessionId` 是必填实参"))?;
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
fn plan_ara_render(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let session_id = arg_str(call, "sessionId")
        .ok_or_else(|| Fault::invalid_param_msg("`sessionId` 是必填实参"))?;
    let out_path =
        arg_str(call, "outPath").ok_or_else(|| Fault::invalid_param_msg("`outPath` 是必填实参"))?;
    let out_path_buf = PathBuf::from(out_path);
    store::guard_file_output_with_sandbox(
        &out_path_buf,
        domain.active_path(),
        domain.export_sandbox_project_path(),
        "wav",
    )?;
    if !arg_bool(call, "overwrite", false) {
        store::ensure_export_target_absent(&out_path_buf)?;
    }
    if domain.ara_session(session_id).is_none() {
        return Err(ara_session_not_found(domain, session_id));
    }
    let block_frames = arg_u64(call, "blockFrames")?.unwrap_or(1024);
    if !(1..=4096).contains(&block_frames) {
        return Err(Fault::invalid_param_msg("`blockFrames` 须在 1..=4096 内"));
    }
    let block_frames = usize::try_from(block_frames)
        .map_err(|_| Fault::invalid_param_msg("`blockFrames` 超出范围"))?;
    Ok(Plan::AraRender {
        session_id: session_id.to_owned(),
        out_path: out_path_buf,
        block_frames,
    })
}

/// `yeban_ara_unbind`：解绑并释放一个已绑定的 ARA 会话（T-FIX-25 / #24.5）。
fn plan_ara_unbind(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let session_id = arg_str(call, "sessionId")
        .ok_or_else(|| Fault::invalid_param_msg("`sessionId` 是必填实参"))?;
    if domain.ara_session(session_id).is_none() {
        return Err(ara_session_not_found(domain, session_id));
    }
    Ok(Plan::AraUnbind {
        session_id: session_id.to_owned(),
    })
}

/// `yeban_ara_bind` 的施加参数（clippy 形参上限 7 个；字段与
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
fn apply_ara_unbind(domain: &mut Domain, session_id: &str) -> Result<ToolResponse, Fault> {
    let released = some_or_return!(
        domain.ara_sessions.remove(session_id),
        Err(ara_session_not_found(domain, session_id))
    );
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
fn apply_ara_render(
    domain: &mut Domain,
    session_id: &str,
    out_path: &Path,
    block_frames: usize,
) -> Result<ToolResponse, Fault> {
    let session = match domain.ara_sessions.get_mut(session_id) {
        Some(session) => session,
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

/// `yeban_export_midi`：把活跃工程交给 `yeban-midi` 的**共享**映射层编字节。
/// section 寻址 → tick 区间注入（stems/render 共用）：解析后把
/// `sectionId`/`sectionName` 换成 `startTick`/`endTick` 再走既有校验，
/// section 身份由调用方写回请求回显（ISS-MY9ZPVUY-F1C0BF）。
fn resolve_range_arguments(
    project: &YebanProjectV1,
    arguments: &Map<String, Value>,
    locale: Locale,
) -> Result<(Map<String, Value>, Option<export_range::ExportRange>), Fault> {
    let range = export_range::resolve(project, arguments, locale)?;
    let mut arguments = arguments.clone();
    if let Some(range) = &range
        && range.section.is_some()
    {
        arguments.remove("sectionId");
        arguments.remove("sectionName");
        arguments.insert("startTick".to_owned(), Value::from(range.start_tick));
        if let Some(end_tick) = range.end_tick {
            arguments.insert("endTick".to_owned(), Value::from(end_tick));
        }
    }
    Ok((arguments, range))
}

fn plan_export_midi(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let range = export_range::resolve(project, &call.arguments, domain.locale())?;
    let sliced;
    let (project, slice_stats) = match &range {
        Some(range) => {
            let (project, stats) = export_range::slice_project(project, range);
            sliced = project;
            (&sliced, Some(stats))
        }
        None => (project, None),
    };
    let mut export = export_midi::plan(project)?;
    if let Some(range) = &range {
        export.range = Some(range.clone());
        export.slice_stats = slice_stats;
    }
    let overwrite = arg_bool(call, "overwrite", false);
    let path = match arg_str(call, "path") {
        Some(raw) if raw.trim().is_empty() => {
            return Err(fault_json!(
                invalid_param,
                "path must not be empty or whitespace".to_owned(),
                "reason": "parameterMustBeNonEmpty",
                "field": "path",
            ));
        }
        Some(raw) => {
            let path = PathBuf::from(raw);
            store::guard_file_output_with_extensions_and_sandbox(
                &path,
                Some(domain.active_path().expect("require_active 已保证")),
                domain.export_sandbox_project_path(),
                &["mid", "midi"],
            )?;
            if !overwrite {
                store::ensure_export_target_absent(&path)?;
            }
            export.land_path = Some(path.clone());
            Some(path)
        }
        None => None,
    };
    Ok(Plan::ExportMidi {
        export: Box::new(export),
        path,
        overwrite,
    })
}

/// `yeban_export_musicxml`：把活跃工程交给 `yeban-midi` 的**共享**映射层写 MusicXML 文本。
fn plan_export_musicxml(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let format_raw = arg_str(call, "format").unwrap_or("musicxml");
    enum Choice {
        Musicxml(Box<export_musicxml::MusicXmlExportArtifact>),
        CueSheet(Box<cue_sheet::CueSheetArtifact>),
    }
    let range = export_range::resolve(project, &call.arguments, domain.locale())?;
    // T-FIX-2021106: 切片前工程内容计数，用于区分「区间不覆盖内容」
    // 与「真空工程」，避免前者误报空工程。
    let project_sections = project.sections.len() as u64;
    let project_placements: u64 = project
        .tracks
        .values()
        .map(|track| track.clips.len() as u64)
        .sum();
    // T-FIX-2021085: cue sheet rows are point rows keyed by their
    // start tick, so range membership is start in [startTick,
    // endTick), not placement overlap. slice_project keeps an
    // overlapping placement and clips its start to the range start,
    // which would export a tick 0 cue for [960, 2880) relabelled as
    // startTick 0. Capture the in-range placement and section ids
    // from the original project before slicing erases original
    // starts, and filter the sliced copy to them in the cue branch.
    let cue_range_keep = match (&range, cue_sheet::CueSheetFormat::parse(format_raw)) {
        (Some(range), Some(_)) => {
            let end = range.end_tick.unwrap_or(u64::MAX);
            let placements: BTreeSet<EntityId> = project
                .tracks
                .values()
                .flat_map(|track| track.clips.values())
                .filter(|placement| {
                    placement.start_tick >= range.start_tick && placement.start_tick < end
                })
                .map(|placement| placement.id)
                .collect();
            let sections: BTreeSet<EntityId> = project
                .sections
                .values()
                .filter(|section| {
                    section.start_tick >= range.start_tick && section.start_tick < end
                })
                .map(|section| section.id)
                .collect();
            Some((placements, sections))
        }
        _ => None,
    };
    let sliced;
    let (project, slice_stats) = match &range {
        Some(range) => {
            let (project, stats) = export_range::slice_project(project, range);
            sliced = project;
            (&sliced, Some(stats))
        }
        None => (project, None),
    };
    let (mut choice, extension) = if format_raw == "musicxml" {
        (
            Choice::Musicxml(Box::new(export_musicxml::plan(project)?)),
            yeban_midi::musicxml_export::MUSICXML_EXPORT_EXTENSION,
        )
    } else {
        let Some(format) = cue_sheet::CueSheetFormat::parse(format_raw) else {
            return Err(fault_json!(
                invalid_param,
                format!(
                    "不支持的导出格式 `{format_raw}`；可用：musicxml（缺省）、cueSheetText、cueSheetCsv"
                ),
                "reason": "unsupportedExportFormat",
                "field": "format",
                "received": format_raw,
                "supported": ["musicxml", "cueSheetText", "cueSheetCsv"],
            ));
        };
        // T-FIX-2021085: drop sliced rows whose original start lies
        // outside the range (overlapping placements and sections the
        // slice kept), and disclose the excluded row counts instead
        // of silently filtering.
        let sliced_cues: u64 = project
            .tracks
            .values()
            .map(|track| track.clips.len() as u64)
            .sum();
        let sliced_sections = project.sections.len() as u64;
        let filtered;
        let project = match &cue_range_keep {
            Some((keep_placements, keep_sections)) => {
                let mut copy = project.clone();
                copy.sections.retain(|id, _| keep_sections.contains(id));
                for track in copy.tracks.values_mut() {
                    track.clips.retain(|id, _| keep_placements.contains(id));
                }
                copy.placement_cues
                    .retain(|id, _| keep_placements.contains(id));
                filtered = copy;
                &filtered
            }
            None => project,
        };
        let mut artifact = cue_sheet::plan(project, format);
        if let Some(range) = &range
            && cue_range_keep.is_some()
        {
            let cues_excluded = sliced_cues.saturating_sub(artifact.cues);
            let sections_excluded = sliced_sections.saturating_sub(artifact.sections);
            if cues_excluded > 0 || sections_excluded > 0 {
                artifact.warnings.push(serde_json::json!({
                    "code": "cueSheetRangeFiltered",
                    "count": cues_excluded + sections_excluded,
                    "cuesExcluded": cues_excluded,
                    "sectionsExcluded": sections_excluded,
                    "range": range.to_value(),
                    "message": "区间外 cue/section 行已按起点过滤排除（行起点不在所选区间内，即使摆放或段落与区间重叠也不导出）",
                }));
            }
            // T-FIX-2021443 (ISS-MYCV99QD-CAABF0): an explicit range
            // end is the export window, as in render/stems. The plan
            // above reports the last exported content end, so a range
            // ending in a gap (or exactly at the next cue) silently
            // shrank endTick/durationSeconds back to that content end
            // while range.endTick echoed the request. Report the
            // requested window length instead, and disclose loudly
            // when exported content ends before the window does.
            if let Some(requested_end) = range.end_tick {
                let window_ticks = requested_end - range.start_tick;
                let content_end = artifact.end_tick;
                if content_end < window_ticks {
                    artifact.warnings.push(serde_json::json!({
                        "code": "cueSheetRangeContentEndsEarly",
                        "count": 1,
                        "range": range.to_value(),
                        "contentEndTick": range.start_tick + content_end,
                        "requestedEndTick": requested_end,
                        "message": "所选区间内最后一条导出内容在区间终点之前结束，区间尾部无 cue/section 内容；endTick 与 durationSeconds 按请求区间计，不静默截短到内容末端",
                    }));
                }
                artifact.end_tick = window_ticks;
                artifact.duration_seconds = project
                    .tempo()
                    .micros_at_tick(window_ticks, yeban_model::PPQ)
                    .map_or(0.0, |micros| micros as f64 / 1_000_000.0);
            }
        }
        // ISS-MY9WYRAM-C54773: 空工程 cue sheet 不得静默假成功落空表。
        // T-FIX-2021106: 区间不覆盖内容（工程本身有摆放/section）与
        // 真空工程分开披露，reason/message/hint 不自相矛盾。
        if artifact.cues == 0 && artifact.sections == 0 {
            if let Some(range) = &range
                && (project_sections > 0 || project_placements > 0)
            {
                return Err(fault_json!(
                    invalid_param,
                    format!(
                        "所选区间 [{}, {}) 内没有 cue 或 section，拒绝生成空 cue sheet；工程本身有 {project_sections} 个 section、{project_placements} 个摆放",
                        range.start_tick,
                        range
                            .end_tick
                            .map_or_else(|| "内容末端".to_owned(), |end| end.to_string()),
                    ),
                    "reason": "cueSheetRangeEmpty",
                    "cues": 0,
                    "sections": 0,
                    "projectSections": project_sections,
                    "projectPlacements": project_placements,
                    "range": range.to_value(),
                    "hint": "扩大或移动区间选择器以覆盖内容，或去掉区间选择器导出全工程",
                ));
            }
            return Err(fault_json!(
                invalid_param,
                "工程没有可导出的 cue 或 section（空工程），拒绝生成空 cue sheet".to_owned(),
                "reason": "emptyCueSheet",
                "cues": 0,
                "sections": 0,
                "hint": "先添加摆放/section 后再导出 cue sheet",
            ));
        }
        (Choice::CueSheet(Box::new(artifact)), format.extension())
    };
    match &mut choice {
        Choice::Musicxml(export) => {
            export.range = range.clone();
            export.slice_stats = slice_stats;
        }
        Choice::CueSheet(export) => {
            export.range = range.clone();
            export.slice_stats = slice_stats;
        }
    }
    let overwrite = arg_bool(call, "overwrite", false);
    let path = match arg_str(call, "path") {
        Some(raw) if raw.trim().is_empty() => {
            return Err(fault_json!(
                invalid_param,
                "path must not be empty or whitespace".to_owned(),
                "reason": "parameterMustBeNonEmpty",
                "field": "path",
            ));
        }
        Some(raw) => {
            let path = PathBuf::from(raw);
            if matches!(choice, Choice::Musicxml(_)) {
                // T-FIX-2018801：MusicXML 只接受 `.musicxml` 后缀（共享门禁点名实际后缀）。
                if let Some(rejection) =
                    yeban_midi::musicxml_export::musicxml_export_extension_rejection(&path)
                {
                    return Err(Fault::invalid_param_msg(rejection));
                }
            } else {
                let actual = path
                    .extension()
                    .and_then(|value| value.to_str())
                    .unwrap_or("");
                if !actual.eq_ignore_ascii_case(extension) {
                    return Err(fault_json!(
                        invalid_param,
                        format!(
                            "cue-sheet 导出后缀不匹配：格式要求 `.{extension}`，实际路径 `{}`",
                            path.display()
                        ),
                        "reason": "exportExtensionMismatch",
                        "field": "path",
                        "expectedExtension": format!(".{extension}"),
                        "actualExtension": actual,
                    ));
                }
            }
            store::guard_file_output_with_sandbox(
                &path,
                Some(domain.active_path().expect("require_active 已保证")),
                domain.export_sandbox_project_path(),
                extension,
            )?;
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
                && !parent.is_dir()
            {
                return Err(fault_json!(
                    io_error,
                    format!("output parent directory does not exist: {}", parent.display()),
                    "reason": "parentDirectoryMissing",
                    "path": path.display().to_string(),
                ));
            }
            if !overwrite {
                store::ensure_export_target_absent(&path)?;
            }
            match &mut choice {
                Choice::Musicxml(export) => export.land_path = Some(path.clone()),
                Choice::CueSheet(export) => export.land_path = Some(path.clone()),
            }
            Some(path)
        }
        None => None,
    };
    Ok(match choice {
        Choice::Musicxml(export) => Plan::ExportMusicxml {
            export,
            path,
            overwrite,
        },
        Choice::CueSheet(export) => Plan::ExportCueSheet {
            export,
            path,
            overwrite,
        },
    })
}

/// `yeban_import_midi`：从磁盘导入一个 SMF 文件到指定的空 MIDI 片段。
fn plan_import_midi(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let import = import_midi::plan(project, &call.arguments)?;
    Ok(Plan::ImportMidi(Box::new(import)))
}

/// `yeban_import_musicxml`：从磁盘导入 MusicXML / `.mxl` 文件到指定的空 MIDI 片段。
fn plan_import_musicxml(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let import = import_musicxml::plan(project, &call.arguments)?;
    Ok(Plan::ImportMusicxml(Box::new(import)))
}

/// `yeban_load_sfz`（**只读**）：读文件 + 解析 + 算摘要。
fn plan_load_sfz(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let initial_cc = sfz::parse_initial_cc(&call.arguments)?;
    let load = plan_sfz_registration(domain, &call.arguments, &initial_cc)?;
    Ok(Plan::LoadSfz {
        load: Box::new(load),
    })
}

/// 会话 SFZ 登记的计划侧构造（`yeban_load_sfz` 与 `yeban_apply_preset` 的
fn plan_sfz_registration(
    domain: &Domain,
    arguments: &serde_json::Map<String, Value>,
    initial_cc: &std::collections::BTreeMap<u8, u8>,
) -> Result<sfz::SfzLoad, Fault> {
    let project_dir = domain
        .active_path()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    let (path, sample_hz) = sfz::parse_load_arguments(arguments, project_dir.as_deref())?;
    let limits = sfz::parse_sample_limits(arguments)?;
    let bytes = store::read_bounded_io(&path, 16 * 1024 * 1024).map_err(|error| {
        fault_json!(io_error, format!("读 SFZ 文件失败: {} ({error})", path.display()), "reason": "sfzReadFailed",
                "path": path.display().to_string(),
                "ioError": error.kind().to_string(),)
    })?;
    let digest = AssetHash::of_bytes(&bytes).as_str().to_owned();
    let base_dir = sfz_base_dir(&path);
    let existing = domain
        .sfz_instrument_by_key(&digest, &base_dir, initial_cc, sample_hz, limits)
        .or_else(|| domain.sfz_instrument_by_digest(&digest, &base_dir));
    let lazy = arguments
        .get("lazy")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let load = match existing {
        Some(instrument)
            if instrument.initial_cc == *initial_cc
                && instrument.sample_hz.to_bits() == sample_hz.to_bits()
                && instrument.limits == limits =>
        {
            let mut record = instrument.clone();
            record.reused = true;
            record
        }
        // 克隆只换 CC/采样率元数据，样本处置原样保留 ⇒ 仅当预算相同时才成立；
        // 预算不同必须按本次预算重新装载，不得静默沿用旧处置与旧回显。
        Some(instrument) if instrument.limits == limits => {
            let mut record = instrument.clone();
            record.id = domain.sfz_next_id();
            record.sample_hz = sample_hz;
            record.initial_cc = initial_cc.clone();
            record.reused = false;
            let (cc_seed_defaults, cc_census) = sfz::recompute_cc_metadata(&path, initial_cc)?;
            record.cc_seed_defaults = cc_seed_defaults;
            record.cc_census = cc_census;
            record
        }
        _ if lazy => sfz::load_lazy(
            &path,
            sample_hz,
            domain.sfz_next_id(),
            false,
            limits,
            initial_cc,
        )?,
        _ => sfz::load(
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
fn plan_render_sfz_wav(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    let project_path = domain.active_path().ok_or_else(no_active_project)?;
    let request = sfz::validate(&call.arguments)?;
    let instrument = domain.sfz_instrument(request.instrument_id).ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "会话里没有 instrumentId = {} 的 SFZ 乐器 (先调 yeban_load_sfz; 打开/关闭工程会清空会话 registry)",
                request.instrument_id
            ), "reason": "sfzInstrumentNotFound",
                "instrumentId": request.instrument_id,
                "loadedInstruments": domain.sfz_instrument_ids(),)
    })?;
    store::guard_file_output_with_sandbox(
        &request.path,
        Some(project_path),
        domain.export_sandbox_project_path(),
        "wav",
    )?;
    if !arg_bool(call, "overwrite", false) {
        store::ensure_export_target_absent(&request.path)?;
    }
    let (notes, notes_silenced) =
        sfz::collect_notes(project, request.sample_rate, request.note, request.velocity);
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
        Some("allScheduledNotesOutsideWindow")
    } else {
        None
    };
    let sfz_path = instrument.path.clone();
    // 与 `yeban_load_sfz` 的 ccCensus / 主渲染同一份「生效种子」：文件
    // `<control> set_ccN` 缺省 ⊕ 用户显式 initialCc；旧实现只传用户映射，
    // 导致 `*_oncc` 调制与门控在单渲路径忽略文件种子。
    let effective_cc: std::collections::BTreeMap<u8, u8> = instrument
        .cc_seed_defaults
        .iter()
        .filter_map(|(controller, value)| {
            u8::try_from(*controller)
                .ok()
                .map(|controller| (controller, *value))
        })
        .collect();
    let outcome = instrument.with_instrument(|parsed| {
        sfz::render(
            parsed,
            &notes,
            request.tone_hz,
            request.frames,
            request.sample_rate,
            Some(sfz_path.as_path()),
            &effective_cc,
            instrument.limits,
        )
    })??;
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
    let (bytes, _container, header_bytes, payload_bytes, _date, _time, _reference, _history) =
        render::write_master_container(
            &outcome.samples,
            request.sample_rate,
            project,
            "wav",
            false,
            0,
            &render::AdmMetadata::empty(),
            render::MASTER_CHANNELS,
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
            limits: instrument.limits,
            notes_using_builtin_silence: outcome.notes_using_builtin_silence,
            notes_using_file_sample: outcome.notes_using_file_sample,
            notes_using_empty_span: outcome.notes_using_empty_span,
            notes_using_sine_fallback: outcome.notes_using_sine_fallback,
            notes_velocity_out_of_range: outcome.notes_velocity_out_of_range,
            notes_zero_velocity: outcome.notes_zero_velocity,
            notes_amplitude_silenced: outcome.notes_amplitude_silenced,
            sample_sources: outcome.sample_sources,
            sample_failures: outcome.sample_failures,
            sample_reads_truncated: outcome.sample_reads_truncated,
            sample_truncation: outcome.sample_truncation,
            sample_frames_loaded: outcome.sample_frames_loaded,
            notes_with_amplitude: outcome.notes_with_amplitude,
            notes_with_tune_cc: outcome.notes_with_tune_cc,
            notes_with_volume_cc: outcome.notes_with_volume_cc,
            notes_with_sample_span: outcome.notes_with_sample_span,
            notes_with_multiple_regions: outcome.notes_with_multiple_regions,
            notes_with_pan: outcome.notes_with_pan,
            notes_with_eg_or_lfo: outcome.notes_with_eg_or_lfo,
            preview_unapplied_opcodes: outcome.preview_unapplied_opcodes,
            notes_in_project,
            notes_in_window,
            empty_schedule_reason,
        }),
    })
}

/// 只读工程的统一拒绝错误（`ISS-MXW8FPU1-F40CF6`）。
fn read_only_project_fault(domain: &Domain, action: &str) -> Fault {
    let path = domain
        .active_path()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    fault_json!(
        conflict,
        format!(
            "工程 `{path}` 当前为只读打开，拒绝执行写操作 `{action}`；内存与磁盘未做任何修改"
        ),
        "reason": "readOnlyProject",
        "path": path,
        "action": action,
        "hint": "调用 yeban_save_project(path=<新路径>) 另存为可写副本，或用 yeban_open_project(readOnly=false) 重新打开后再修改",
    )
}

/// T-FIX-2020765：undo 后新编辑/合并按 ARCH-OPS-002 派生匿名分支保全被撤销
/// 历史，活跃分支随之离开原分支——这一步**必须响亮披露**，不得静默切换。
/// 把新分支名与原因写进回执顶层 `warnings`（dispatch 文本摘要由此带上
/// warning code）与 `branchFork` / `activeBranch` 结构化字段；保存重开后
/// 仍停留在该匿名分支，与披露一致。`data` 非对象时无处披露，原样返回。
fn disclose_anonymous_branch_fork(
    data: &mut Value,
    previous_branch: &str,
    undone_steps: usize,
    branch: &str,
) {
    let Some(object) = data.as_object_mut() else {
        return;
    };
    let fork = serde_json::json!({
        "code": "undoForkedAnonymousBranch",
        "previousBranch": previous_branch,
        "branch": branch,
        "undoneSteps": undone_steps,
        "reason": "editAfterUndo",
        "hint": format!(
            "撤销后提交新编辑：活跃分支已从 `{previous_branch}` 切到匿名分支 `{branch}`（ARCH-OPS-002 分叉保全被撤销的 {undone_steps} 步历史，原分支头不变）；后续编辑与保存重开都停留在 `{branch}`，undo/redo 沿该分支进行"
        ),
    });
    object.insert("branchFork".to_owned(), fork.clone());
    object.insert("activeBranch".to_owned(), Value::from(branch));
    object.insert("previousBranch".to_owned(), Value::from(previous_branch));
    match object.get_mut("warnings") {
        Some(Value::Array(warnings)) => warnings.push(fork),
        Some(_) => {}
        None => {
            object.insert("warnings".to_owned(), Value::Array(vec![fork]));
        }
    }
}

/// 本次施加是否把活跃分支从原分支切到了匿名 fork 分支；是则披露进回执。
fn disclose_branch_fork_if_any(
    domain: &Domain,
    previous_branch: &str,
    undone_steps: usize,
    response: ToolResponse,
) -> ToolResponse {
    let branch = domain.active_branch();
    if undone_steps == 0
        || branch == previous_branch
        || !branch.starts_with(yeban_model::ANONYMOUS_BRANCH_PREFIX)
    {
        return response;
    }
    match response {
        ToolResponse::Success { mut data } => {
            disclose_anonymous_branch_fork(&mut data, previous_branch, undone_steps, branch);
            ToolResponse::Success { data }
        }
        failure => failure,
    }
}

/// 施加一个计划。**这是唯一会改变状态的入口。**
pub fn apply(domain: &mut Domain, plan: Plan) -> Result<ToolResponse, Fault> {
    if domain.is_read_only() && plan.mutates_project_state() {
        return Err(read_only_project_fault(domain, "apply"));
    }
    let mutates = plan.mutates_project();
    let mutates_session = plan.mutates_session_state();
    // 打开/关闭是恢复既有活跃分支，不是 undo 后分叉，不披露。
    let fork_watch = (!matches!(plan, Plan::Open(..) | Plan::Close { .. })).then(|| {
        (
            domain.active_branch().to_owned(),
            domain.undo_state().undone(),
        )
    });
    let outcome = apply_inner(domain, plan).map(|response| match &fork_watch {
        Some((previous_branch, undone_steps)) => {
            disclose_branch_fork_if_any(domain, previous_branch, *undone_steps, response)
        }
        None => response,
    });
    if outcome.is_ok() {
        if mutates {
            domain.apply_revision = domain.apply_revision.saturating_add(1);
        }
        if mutates_session {
            domain.state_revision = domain.state_revision.saturating_add(1);
        }
    }
    domain.sync_session();
    outcome
}

/// **宿主（形态 A 的 GUI）的写入口** —— `ROAD-M4-008` 选项 (a) 第二片。
pub fn apply_host_action(domain: &mut Domain, action: HostAction) -> Result<HostOutcome, Fault> {
    if domain.is_read_only() {
        return Err(read_only_project_fault(domain, "host_action"));
    }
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
                return Err(Fault::invalid_param_msg(
                    "宿主动作提交必须携带至少一个 op（空批不改工程）",
                ));
            }
            let batch = Op::Batch {
                ops: Vec::new(),
                description: String::new(),
            };
            vec![batch.name()]
        }
        HostAction::MergeProposal { proposal_id, .. } => {
            let (_, snapshot) = proposal_for_host(domain, proposal_id)?;
            snapshot
                .ops
                .iter()
                .map(|stamped| stamped.op.name())
                .collect::<Vec<_>>()
        }
        HostAction::RejectProposal { .. } => Vec::new(),
    };
    apply(domain, Plan::Host(action))?;
    let after = domain.undo_display();
    let landed = kind == HostKind::Merge && domain.active_head() != head_before;
    Ok(HostOutcome {
        steps: match kind {
            HostKind::Commit => 1,
            HostKind::Merge => usize::from(landed),
            HostKind::Reject => 0,
            HostKind::History => before.undone.abs_diff(after.undone),
        },
        undone_total: after.undone,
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
pub fn host_save_project(
    domain: &mut Domain,
    target: &Path,
    force: bool,
) -> Result<HostSaveOutcome, Fault> {
    let (material, changed, session_path, save_as) = {
        let active = domain.active.as_ref().ok_or_else(no_active_project)?;
        let save_as = !store::paths_refer_to_same_target(target, &active.path);
        if (!active.path_is_save_target && !save_as) || is_protected_source(active, target) {
            let source = active
                .protected_source_path
                .as_deref()
                .unwrap_or(active.path.as_path());
            return Err(fault_json!(
                conflict,
                format!(
                    "工程是从模板/演示新建的未命名副本（只读来源 `{}`），未另存前没有保存落点且拒绝覆盖来源文件；请另存到新路径",
                    source.display()
                ),
                "reason": "untitledCopyRequiresPath",
                "path": active.path.display().to_string(),
                "saveAsParameter": "path",
            ));
        }
        if active.read_only && !save_as {
            return Err(fault_json!(
                io_error,
                format!(
                    "工程 `{}` 是只读打开的，拒绝直接覆盖原文件；请使用「另存为」保存到新路径",
                    active.path.display()
                ),
                "reason": "readOnlyProject",
                "path": active.path.display().to_string(),
            ));
        }
        if !force {
            // Same external-change guard as the tool save path, save-as
            // included: never fork or overwrite a stale snapshot silently.
            let source = active.path.clone();
            check_disk_unchanged(active, &source)?;
        }
        let material = save_material(domain, true, !force && !save_as)?;
        let changed = material.changed;
        (material, changed, active.path.clone(), save_as)
    };
    let SaveMaterial {
        bytes,
        bytes_len,
        changed: _,
        digest,
        assets,
        history_commits,
        embedded,
        embedded_preset_count,
        embedded_preset_bytes,
        proposals_digest,
    } = material;
    let missing_samples = embedded.missing.clone();
    if !force && !changed && !save_as {
        return Ok(HostSaveOutcome {
            path: target.to_path_buf(),
            bytes: bytes_len,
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
    let new_lock = if save_as {
        Some(store::lock(target, store::LockMode::ExclusiveWrite)?)
    } else {
        None
    };
    let durability = store::write_project_atomic_with_durability(target, &bytes)?;
    let saved_open_proposal_ids = domain.open_proposal_id_set();
    if let Some(active) = domain.active.as_mut()
        && (save_as || session_path.as_path() == target)
    {
        if save_as {
            if active.ephemeral_sample_copy {
                active.ephemeral_sample_copy = false;
            }
            active.path = target.to_path_buf();
            active.path_is_save_target = true;
            active.read_only = false;
            active.lock = new_lock;
        }
        active.saved_digest.clone_from(&digest);
        active.saved_proposals_digest.clone_from(&proposals_digest);
        active.saved_open_proposal_ids = saved_open_proposal_ids;
        active.assets_dirty = false;
        active.project.embedded_samples = embedded.map;
        *active.cached_digest.borrow_mut() = Some(digest.clone());
        active.last_saved_bytes = Some(bytes.len());
        active.disk_fingerprint = disk_fingerprint(target);
        let mut assets_changed = false;
        for (hash, data) in embedded.added {
            active.verified_asset_hashes.insert(hash.clone());
            Arc::make_mut(&mut active.assets).insert(hash, data);
            assets_changed = true;
        }
        for hash in embedded.pruned {
            active.verified_asset_hashes.remove(&hash);
            if Arc::make_mut(&mut active.assets).remove(&hash).is_some() {
                assets_changed = true;
            }
        }
        if assets_changed {
            domain.asset_generation = domain.asset_generation.saturating_add(1);
        }
    }
    domain.state_revision = domain.state_revision.saturating_add(1);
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
        durability_warning: durability.warning().map(str::to_owned),
    })
}

/// [`Plan::Host`] 的施加：**复用**工具路径的那两个函数（撤销 / 重做），
fn apply_host_plan(domain: &mut Domain, action: HostAction) -> Result<ToolResponse, Fault> {
    match action {
        HostAction::Undo { steps } => apply_undo(domain, steps),
        HostAction::Redo { steps } => apply_redo(domain, steps),
        HostAction::Commit {
            now_ms,
            origin,
            message,
            ops,
        } => apply_host_commit(domain, now_ms, origin, message, ops),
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
fn apply_host_commit(
    domain: &mut Domain,
    now_ms: u64,
    origin: OpOrigin,
    message: String,
    ops: Vec<Op>,
) -> Result<ToolResponse, Fault> {
    if ops.is_empty() {
        return Err(Fault::invalid_param_msg(
            "宿主动作提交必须携带至少一个 op（空批不改工程）",
        ));
    }
    undo_session::check_batch_size(ops.len()).map_err(undo_refusal_to_fault)?;
    let removed_assets: Vec<Op> = ops
        .iter()
        .filter(|op| matches!(op, Op::RemoveAsset { .. }))
        .cloned()
        .collect();
    let id = {
        let Domain {
            active,
            graph,
            undo,
            session_commits_depth,
            ..
        } = domain;
        let active = active.as_mut().ok_or_else(no_active_project)?;
        *active.cached_digest.borrow_mut() = None;
        *active.clip_digest_cache.borrow_mut() = store::ClipDigestCache::new();
        *active.entity_id_index.borrow_mut() = None;
        let id = undo_session::commit(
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
        .map_err(undo_refusal_to_fault)?;
        *session_commits_depth = session_commits_depth.saturating_add(1);
        if now_ms > 0 {
            active.project.metadata.modified_at_unix_ms = now_ms;
        }
        id
    };
    cleanup_assets::retire_removed_assets(domain, &removed_assets);
    cleanup_assets::reconcile_retired(domain);
    let display = domain.undo_display();
    Ok(ToolResponse::success(serde_json::json!({
        "committed": true,
        "commit": id.to_canonical_string(),
        "cursorPersisted": false,
        "after": undo_display_value(&display),
    })))
}

/// [`apply`] 的本体（同步会话态的那一步在外面，见上）。
fn apply_inner(domain: &mut Domain, plan: Plan) -> Result<ToolResponse, Fault> {
    let model = commit_model_of(&plan);
    apply_plan_model(domain, plan).map(|response| response.with_commit_model(model))
}

/// 成功回执 `commitModel` 的**全部**合法取值（`ADR-0032` **D1**）。
pub const COMMIT_MODEL_VALUES: [&str; 4] = ["proposal", "proposalAutoMerged", "direct", "none"];

/// 一个计划属于哪一种提交模型（`ADR-0032` **D1** 的映射表，`commitModel` 的唯一来源）。
#[must_use]
pub fn commit_model_of(plan: &Plan) -> &'static str {
    match plan {
        Plan::Propose { auto_merge, .. } | Plan::OtcpDeliver { auto_merge, .. } => {
            if *auto_merge {
                "proposalAutoMerged"
            } else {
                "proposal"
            }
        }
        Plan::Merge { .. }
        | Plan::Undo { .. }
        | Plan::Redo { .. }
        | Plan::ImportAudio { .. }
        | Plan::ImportMidi(_)
        | Plan::ImportMusicxml(_)
        | Plan::LoadSfz { .. }
        | Plan::AraBind { .. }
        | Plan::AraUnbind { .. } => "direct",
        Plan::EditAutomation { edit } => {
            if edit.writes.is_empty() {
                "none"
            } else {
                "direct"
            }
        }
        Plan::CleanupUnusedAssets { confirm, items } => {
            if *confirm && items.iter().any(|item| item.indexed) {
                "direct"
            } else {
                "none"
            }
        }
        Plan::SvsAudio { import, .. } => {
            if import.as_ref().is_some_and(|import| !import.ops.is_empty()) {
                "direct"
            } else {
                "none"
            }
        }
        Plan::Host(action) => match action {
            HostAction::RejectProposal { .. } => "none",
            HostAction::Undo { .. }
            | HostAction::Redo { .. }
            | HostAction::Commit { .. }
            | HostAction::MergeProposal { .. } => "direct",
        },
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
        Plan::ApplyProjectMutation { commit, .. } => {
            if commit.is_some() {
                "direct"
            } else {
                "none"
            }
        }
        Plan::Open(..)
        | Plan::OpenMigrationDryRun { .. }
        | Plan::Save { .. }
        | Plan::Close { .. }
        | Plan::Query { .. }
        | Plan::Diagnostics { .. }
        | Plan::Reject { .. }
        | Plan::RenderMaster { .. }
        | Plan::RenderMasterStart { .. }
        | Plan::RenderMasterStatus { .. }
        | Plan::RenderMasterCancel { .. }
        | Plan::EngineState { .. }
        | Plan::LaunchScene { .. }
        | Plan::ListProposals { .. }
        | Plan::AuditionProposal { .. }
        | Plan::ListInstruments { .. }
        | Plan::SavePreset { .. }
        | Plan::ExportMidi { .. }
        | Plan::ExportMusicxml { .. }
        | Plan::ExportCueSheet { .. }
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
        | Plan::CompareSongSnapshots { .. }
        | Plan::SampleEdit(_) => "none",
    }
}

/// [`apply_inner`] 的本体：对**每个** `Plan` 变体的唯一一次施加。
fn apply_plan_model(domain: &mut Domain, plan: Plan) -> Result<ToolResponse, Fault> {
    match plan {
        Plan::Open(request) => apply_open(domain, *request),
        Plan::OpenMigrationDryRun { path, plan } => Ok(ToolResponse::success(serde_json::json!({
            "opened": false,
            "dryRun": true,
            "path": path.display().to_string(),
            "hasChanges": plan.has_changes(),
            "steps": plan.steps,
        }))),
        Plan::Save {
            path,
            save_as,
            bytes,
            bytes_len,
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
            bytes_len,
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
            fast_placement_move,
            fast_edit,
            preset_snapshot,
            preset_source,
        } => {
            let result = if let Some(fast) = fast_edit {
                apply_fast_edit(
                    domain,
                    *draft,
                    *fast,
                    merge_commit_message,
                    warnings,
                    &param_echoes,
                    &resolved_ids,
                )
            } else if let Some(fast) = fast_placement_move {
                apply_placement_move_fast(domain, *draft, *fast, merge_commit_message, warnings)
            } else {
                apply_propose(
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
                    &preset_source,
                )
            };
            if result.is_ok()
                && let Some(snapshot) = preset_snapshot
            {
                domain.register_embedded_preset(&snapshot);
            }
            result
        }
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
        Plan::RenderMaster {
            artifact,
            outputs,
            request,
            overwrite,
        } => {
            if let Some(artifact) = artifact {
                apply_render(*artifact, render_pending_attachment(domain), overwrite)
            } else {
                apply_render_outputs(
                    domain,
                    &outputs,
                    request.as_deref(),
                    render_pending_attachment(domain),
                    overwrite,
                )
            }
        }
        Plan::RenderMasterStart {
            request,
            contributions,
            overwrite,
        } => apply_render_start(domain, *request, contributions, overwrite),
        Plan::RenderMasterStatus {
            render_id,
            include_result,
        } => apply_render_status(domain, &render_id, include_result),
        Plan::RenderMasterCancel { render_id } => apply_render_master_cancel(domain, &render_id),
        Plan::Undo { steps, .. } => apply_undo(domain, steps),
        Plan::Redo { steps, .. } => apply_redo(domain, steps),
        Plan::CleanupUnusedAssets { confirm, items } => {
            cleanup_assets::apply(domain, confirm, &items)
        }
        Plan::SampleEdit(plan) => plan.apply(),
        Plan::Host(action) => apply_host_plan(domain, action),
        Plan::EditAutomation { edit } => automation::apply(domain, &edit),
        Plan::EngineState { data } => Ok(ToolResponse::success(data)),
        Plan::LaunchScene { request, mut data } => {
            if !domain.queue_scene_launch(request) {
                return Err(
                    fault_json!(busy, "场景启动队列拒绝入队（宿主口已断开或队列已满）", "reason": "sceneLaunchQueueFull",
                        "hostAttached": domain.scene_launch_host_attached(),
                        "pending": domain.pending_scene_launch_count(),),
                );
            }
            if let Some(object) = data.as_object_mut() {
                object.insert("queued".to_owned(), Value::from(true));
            }
            Ok(ToolResponse::success(data))
        }
        Plan::ListProposals { data } => Ok(ToolResponse::success(data)),
        Plan::AuditionProposal { data, output } => {
            if let Some((path, bytes, overwrite)) = output {
                if !overwrite {
                    store::ensure_export_target_absent(&path)?;
                }
                let mut data = data;
                if let Some(obj) = data.as_object_mut() {
                    obj.insert("wroteFile".to_owned(), Value::from(true));
                    obj.insert("dryRunOnly".to_owned(), Value::from(false));
                }
                apply_export_artifact(&path, &bytes, data)
            } else {
                Ok(ToolResponse::success(data))
            }
        }
        Plan::ListInstruments { data } => Ok(ToolResponse::success(data)),
        Plan::SavePreset {
            preset,
            path,
            overwritten,
            track_id,
        } => apply_save_preset(
            domain.active.as_ref().map(|a| &a.project),
            &preset,
            &path,
            overwritten,
            &track_id,
        ),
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
        Plan::SongOverview { data } => Ok(ToolResponse::success(data)),
        Plan::CompareSongSnapshots { data } => Ok(ToolResponse::success(data)),
        Plan::SvsAudio { import, report } => svs::apply_svs_audio(domain, import, report),
        Plan::Diagnostics { export } => diagnostics::apply(domain, &export),
        Plan::ApplyProjectMutation {
            project,
            data,
            commit,
        } => {
            let now_ms = domain.now_ms();
            let Some(commit) = commit else {
                if let Some(active) = domain.active.as_mut() {
                    active.project = *project;
                    if now_ms > 0 {
                        active.project.metadata.modified_at_unix_ms = now_ms;
                    }
                    *active.cached_digest.borrow_mut() = None;
                    *active.clip_digest_cache.borrow_mut() = store::ClipDigestCache::new();
                    *active.entity_id_index.borrow_mut() = None;
                }
                return Ok(ToolResponse::success(data));
            };
            let ProjectMutationCommit { ops, message } = *commit;
            if ops.is_empty() {
                return Err(Fault::invalid_param_msg(
                    "提交型工程变更必须携带至少一个 op（空批不改工程）",
                ));
            }
            undo_session::check_batch_size(ops.len()).map_err(undo_refusal_to_fault)?;
            let commit_id = {
                let Domain {
                    active,
                    graph,
                    undo,
                    session_commits_depth,
                    ..
                } = domain;
                let active = active.as_mut().ok_or_else(no_active_project)?;
                *active.cached_digest.borrow_mut() = None;
                *active.clip_digest_cache.borrow_mut() = store::ClipDigestCache::new();
                *active.entity_id_index.borrow_mut() = None;
                let id = undo_session::commit(
                    graph.make_mut(),
                    &mut active.project,
                    undo,
                    CommitRequest {
                        now_ms,
                        origin: OpOrigin::McpEdit {
                            agent_name: AGENT_NAME.to_owned(),
                        },
                        message,
                        ops,
                    },
                )
                .map_err(undo_refusal_to_fault)?;
                *session_commits_depth = session_commits_depth.saturating_add(1);
                if now_ms > 0 {
                    active.project.metadata.modified_at_unix_ms = now_ms;
                }
                id
            };
            // 保留计划里非 Op 的附加变更（例如母带输入 trim）：校准设备
            // 变更已由上面的 commit 写入历史并可撤销。
            if let Some(active) = domain.active.as_mut() {
                active.project = *project;
                if now_ms > 0 {
                    active.project.metadata.modified_at_unix_ms = now_ms;
                }
                *active.cached_digest.borrow_mut() = None;
                *active.clip_digest_cache.borrow_mut() = store::ClipDigestCache::new();
                *active.entity_id_index.borrow_mut() = None;
            }
            let mut data = data;
            if let Some(object) = data.as_object_mut() {
                object.insert("committed".to_owned(), Value::from(true));
                object.insert(
                    "commit".to_owned(),
                    Value::from(commit_id.to_canonical_string()),
                );
                object.insert("projectChanges".to_owned(), Value::from(true));
                // T-FIX-2021326: mainline commit receipts disclose open
                // pending proposals (their base just moved).
                object
                    .entry("pendingProposals".to_owned())
                    .or_insert_with(|| pending_write_disclosure(domain, &[]));
            }
            Ok(ToolResponse::success(data))
        }
        Plan::ExportMidi {
            export,
            path,
            overwrite,
        } => match path {
            Some(path) => {
                if !overwrite {
                    store::ensure_export_target_absent(&path)?;
                }
                let mut data = export.data();
                attach_export_pending_disclosure(domain, &mut data);
                apply_export_artifact(&path, &export.bytes, data)
            }
            None => {
                let mut data = export.data();
                attach_export_pending_disclosure(domain, &mut data);
                Ok(ToolResponse::success(data))
            }
        },
        Plan::ExportMusicxml {
            export,
            path,
            overwrite,
        } => match path {
            Some(path) => {
                // T-FIX-2018801：落盘前复查目标仍不存在（overwrite=true 时放行）。
                if !overwrite {
                    store::ensure_export_target_absent(&path)?;
                }
                let mut data = export.data();
                attach_export_pending_disclosure(domain, &mut data);
                apply_export_artifact(&path, export.xml.as_bytes(), data)
            }
            None => {
                let mut data = export.data();
                attach_export_pending_disclosure(domain, &mut data);
                Ok(ToolResponse::success(data))
            }
        },
        Plan::ExportCueSheet {
            export,
            path,
            overwrite,
        } => match path {
            Some(path) => {
                if !overwrite {
                    store::ensure_export_target_absent(&path)?;
                }
                let mut data = export.data();
                attach_export_pending_disclosure(domain, &mut data);
                apply_export_artifact(&path, export.content.as_bytes(), data)
            }
            None => {
                let mut data = export.data();
                attach_export_pending_disclosure(domain, &mut data);
                Ok(ToolResponse::success(data))
            }
        },
        Plan::ImportMidi(import) => import_midi::apply(domain, &import),
        Plan::ImportMusicxml(import) => import_musicxml::apply(domain, &import),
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
        Plan::ExportStems { mut batch } => {
            // 分轨只含主分支：落盘前注入未合并提案披露，响应与
            // manifest 同带一份（无提案时为 None，不误报）。
            batch.pending_disclosure = export_pending_attachment(domain);
            let sandbox_path = domain.export_sandbox_project_path();
            store::with_sandbox_project_path(sandbox_path, || stems::write(&batch))
                .map(ToolResponse::success)
        }
        Plan::RecordWav {
            artifact,
            overwrite,
        } => {
            if !overwrite {
                store::ensure_export_target_absent(&artifact.path)?;
            }
            apply_record_wav(&artifact)
        }
        Plan::ExportLogic { artifact } => export_logic::apply(&artifact),
        Plan::ExportAls { artifact } => export_als::apply(&artifact),
    }
}

/// 撤销 / 重做响应里那份**模型读数**（界面与工具同源：`Domain::undo_display`）。
fn undo_display_value(display: &undo_session::UndoDisplay) -> Value {
    serde_json::json!({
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

/// 撤销/重做只作用于主线提交；若 `heads` 指向某条提案的基准提交，而该提案
/// 仍 `open` 或 `rejected`（均不在撤销栈中），用结构化 warning 响亮说明
/// 本次操作没有触碰提案，避免调用方误以为撤销/拒绝了提案。
fn proposal_not_in_undo_stack_warnings(
    domain: &Domain,
    heads: &[Option<EntityId>],
    verb: &str,
) -> Vec<Value> {
    let mut related: Vec<&Proposal> = domain
        .proposals
        .values()
        .filter(|proposal| {
            proposal.status != ProposalStatus::Merged
                && heads
                    .iter()
                    .flatten()
                    .any(|head| *head == proposal.base_commit)
        })
        .collect();
    related.sort_by(|left, right| creation_order(left, right));
    related
        .into_iter()
        .map(|proposal| {
            let status = proposal.status.as_str();
            let (message, hint) = match proposal.status {
                ProposalStatus::Open => (
                    format!(
                        "本次{verb}涉及提案 {} 的基准提交，但该提案仍为 open、不在撤销栈中；\
                         本次{verb}只作用于主线已提交操作，提案内容保持不变。",
                        proposal.id.to_canonical_string()
                    ),
                    format!(
                        "要撤回该提案请调用 yeban_reject_proposal，应用请调用 yeban_merge_proposal\
                         （合并提交才进入撤销栈）；本次{verb}只作用于主线已提交操作。"
                    ),
                ),
                ProposalStatus::Rejected => (
                    format!(
                        "本次{verb}涉及提案 {} 的基准提交，但该提案已 rejected、不在撤销栈中；\
                         本次{verb}只作用于主线已提交操作，已拒绝记录保持不变。",
                        proposal.id.to_canonical_string()
                    ),
                    format!(
                        "已拒绝提案仅保留归档，不能再用 yeban_reject_proposal 更改状态；\
                         可用 yeban_list_proposals 查看记录。本次{verb}只作用于主线已提交操作。"
                    ),
                ),
                ProposalStatus::Merged => unreachable!("filtered out merged proposals"),
            };
            let op_kinds: Vec<&str> = proposal
                .ops
                .iter()
                .map(|stamped| stamped.op.name())
                .collect();
            serde_json::json!({
                "code": "proposalNotInUndoStack",
                "kind": proposal.kind,
                "proposalId": proposal.id.to_canonical_string(),
                "branch": proposal.branch,
                "status": status,
                "title": proposal.title,
                "baseCommit": proposal.base_commit.to_canonical_string(),
                "headCommit": proposal.head_commit.to_canonical_string(),
                "opKinds": op_kinds,
                "message": message,
                "hint": hint,
            })
        })
        .collect()
}

/// undo/redo 响应里 `opKinds` 的内联上限；超过后保留样本并响亮披露总数与计数。
const OP_KINDS_INLINE_LIMIT: usize = 64;
/// 超限时响应内保留的样本条数。
const OP_KINDS_SAMPLE_LIMIT: usize = 8;

/// 把 op 类型列表写入 undo/redo 响应；超限时聚合计数并截断样本，绝不静默丢弃。
fn attach_op_kinds(data: &mut serde_json::Value, op_kinds: &[&'static str]) {
    if op_kinds.len() <= OP_KINDS_INLINE_LIMIT {
        data["opKinds"] = serde_json::json!(op_kinds);
        return;
    }
    let mut counts = std::collections::BTreeMap::<&'static str, usize>::new();
    for kind in op_kinds {
        *counts.entry(*kind).or_insert(0) += 1;
    }
    data["opKinds"] = serde_json::json!(
        op_kinds
            .iter()
            .take(OP_KINDS_SAMPLE_LIMIT)
            .copied()
            .collect::<Vec<_>>()
    );
    data["opKindCounts"] = serde_json::json!(counts);
    data["opKindsTotal"] = serde_json::Value::from(op_kinds.len());
    data["opKindsTruncated"] = serde_json::Value::from(true);
}

/// `yeban_undo` 的施加 [ADR-0001 **D45**]。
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
        *active.cached_digest.borrow_mut() = None;
        *active.clip_digest_cache.borrow_mut() = store::ClipDigestCache::new();
        *active.entity_id_index.borrow_mut() = None;
        undo_session::undo(graph, &mut active.project, undo, steps)
            .map_err(undo_refusal_to_fault)?
    };
    cleanup_assets::reconcile_retired(domain);
    let display_after = domain.undo_display();
    let digest = domain.project_digest().map_or(Value::Null, Value::from);
    let mut data = serde_json::json!({
        "undone": true,
        "requestedSteps": steps,
        "steps": outcome.steps,
        "undoneTotal": outcome.undone_total,
        "branch": display_after.branch,
        "projectDigest": digest,
        "cursorPersisted": false,
        "before": undo_display_value(&display_before),
        "after": undo_display_value(&display_after),
    });
    attach_op_kinds(&mut data, &outcome.op_kinds);
    let session_before = domain.session_commits_depth;
    let preexisting_undone = outcome.steps.saturating_sub(session_before);
    domain.session_commits_depth = session_before.saturating_sub(outcome.steps);
    let mut warnings = proposal_not_in_undo_stack_warnings(
        domain,
        &[display_before.head, display_after.head],
        "撤销",
    );
    if preexisting_undone > 0 {
        data["preexistingCommitsUndone"] = serde_json::Value::from(preexisting_undone);
        warnings.push(serde_json::json!({
            "code": "undoCrossedSessionBoundary",
            "severity": "warning",
            "blocking": false,
            "sessionCommitsBefore": session_before,
            "appliedSteps": outcome.steps,
            "preexistingCommitsUndone": preexisting_undone,
            "message": format!(
                "yeban_undo rolled back {} commit(s), exceeding the {} commit(s) applied in this session ({preexisting_undone} earlier history commit(s) were also undone)",
                outcome.steps, session_before
            ),
        }));
    }
    if steps != outcome.steps {
        let pruned_total = domain.graph().pruned_total();
        data["clamped"] = serde_json::Value::from(true);
        let mut warning = serde_json::json!({
            "code": "undoStepsClamped",
            "severity": "warning",
            "blocking": false,
            "message": format!("请求撤销 {steps} 步，但可用历史只有 {} 步，已按 {} 步执行", outcome.steps, outcome.steps),
            "requestedSteps": steps,
            "appliedSteps": outcome.steps,
        });
        if pruned_total > 0 {
            data["historyPruned"] = serde_json::Value::from(true);
            data["prunedTotal"] = serde_json::Value::from(pruned_total);
            warning["historyPruned"] = serde_json::Value::from(true);
            warning["prunedTotal"] = serde_json::Value::from(pruned_total);
            warning["undoableSteps"] = serde_json::Value::from(outcome.steps);
            warning["message"] = Value::from(format!(
                "请求撤销 {steps} 步，但历史已按提交上限裁剪（累计裁剪 {pruned_total} 条提交），仅保留最近 {} 步可撤销；已夹取并执行 {} 步，更早步骤不可恢复",
                outcome.steps, outcome.steps
            ));
            warning["hint"] = Value::from(
                "历史仅保留最近提交；更早的步骤已被裁剪且不可恢复。请核对当前工程状态后继续编辑，不要原样重试撤销。",
            );
        }
        warnings.push(warning);
    }
    if !warnings.is_empty() {
        data["warnings"] = Value::Array(warnings);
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
        *active.cached_digest.borrow_mut() = None;
        *active.clip_digest_cache.borrow_mut() = store::ClipDigestCache::new();
        *active.entity_id_index.borrow_mut() = None;
        undo_session::redo(graph, &mut active.project, undo, steps)
            .map_err(undo_refusal_to_fault)?
    };
    domain.session_commits_depth = domain.session_commits_depth.saturating_add(outcome.steps);
    cleanup_assets::reconcile_retired(domain);
    let display_after = domain.undo_display();
    let digest = domain.project_digest().map_or(Value::Null, Value::from);
    let mut data = serde_json::json!({
        "redone": true,
        "requestedSteps": steps,
        "steps": outcome.steps,
        "undoneTotal": outcome.undone_total,
        "branch": display_after.branch,
        "projectDigest": digest,
        "cursorPersisted": false,
        "before": undo_display_value(&display_before),
        "after": undo_display_value(&display_after),
    });
    attach_op_kinds(&mut data, &outcome.op_kinds);
    let mut warnings = proposal_not_in_undo_stack_warnings(
        domain,
        &[display_before.head, display_after.head],
        "重做",
    );
    if steps != outcome.steps {
        data["clamped"] = serde_json::Value::from(true);
        warnings.push(serde_json::json!({
            "code": "redoStepsClamped",
            "message": format!("请求重做 {steps} 步，但可重做历史只有 {} 步，已按 {} 步执行", outcome.steps, outcome.steps),
            "requestedSteps": steps,
            "appliedSteps": outcome.steps,
        }));
    }
    if !warnings.is_empty() {
        data["warnings"] = Value::Array(warnings);
    }
    Ok(ToolResponse::success(data))
}

fn render_fault_parts(fault: &Fault) -> (ErrorCode, String, Value) {
    match fault {
        Fault::Domain {
            code,
            message,
            data,
        } => (*code, message.clone(), data.clone().unwrap_or(Value::Null)),
        Fault::Impl { error } => (
            ErrorCode::RenderFailed,
            format!("implementation error: {error:?}"),
            Value::Null,
        ),
    }
}

fn render_output_failure_entry(
    spec: &render::RenderOutputSpec,
    index: usize,
    fault: &Fault,
    duration_ms: f64,
) -> Value {
    let (code, message, fault_data) = render_fault_parts(fault);
    let reason = fault_data
        .get("reason")
        .and_then(Value::as_str)
        .map_or_else(|| code.as_str().to_owned(), str::to_owned);
    let message_json = Value::from(message);
    serde_json::json!({
        "index": index,
        "path": spec.path.display().to_string(),
        "startTick": spec.start_tick,
        "endTick": spec.end_tick,
        "success": false,
        "rendered": false,
        "fileWritten": false,
        "bytes": 0,
        "durationMs": duration_ms,
        "reason": reason,
        "message": message_json.clone(),
        "error": {
            "code": code.as_str(),
            "message": message_json,
            "data": fault_data,
        },
    })
}

fn render_batch_summary(entries: &[Value]) -> Value {
    let mut succeeded = 0_u64;
    let mut failed = 0_u64;
    let mut total_bytes = 0_u64;
    let mut total_duration_ms = 0.0_f64;
    for entry in entries {
        if entry.get("success").and_then(Value::as_bool) == Some(true) {
            succeeded = succeeded.saturating_add(1);
        } else {
            failed = failed.saturating_add(1);
        }
        total_bytes =
            total_bytes.saturating_add(entry.get("bytes").and_then(Value::as_u64).unwrap_or(0));
        total_duration_ms += entry
            .get("durationMs")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
    }
    serde_json::json!({
        "requested": entries.len(),
        "succeeded": succeeded,
        "failed": failed,
        "ok": failed == 0,
        "totalBytes": total_bytes,
        "totalDurationMs": (total_duration_ms * 1000.0).round() / 1000.0,
    })
}

fn render_batch_preview_entries<'a>(
    outputs: impl Iterator<Item = &'a render::PreparedRenderOutput>,
) -> Vec<Value> {
    outputs
        .enumerate()
        .map(|(index, output)| match output {
            render::PreparedRenderOutput::Ready {
                spec,
                artifact,
                duration_ms,
            } => {
                let mut entry = artifact.batch_entry(spec, index, *duration_ms);
                entry["fileWritten"] = Value::from(false);
                entry["wouldWrite"] = Value::from(true);
                entry
            }
            render::PreparedRenderOutput::Failed {
                spec,
                fault,
                duration_ms,
            } => render_output_failure_entry(spec, index, fault, *duration_ms),
        })
        .collect()
}

/// `yeban_render_master` 的施加：把**已经渲染好**的容器字节原子落盘。
fn apply_render(
    artifact: render::RenderArtifact,
    pending: Option<Value>,
    overwrite: bool,
) -> Result<ToolResponse, Fault> {
    let mut data = artifact.response_data();
    attach_render_pending_disclosure(&mut data, &pending);
    echo_overwrite_in_request(&mut data, overwrite);
    if !overwrite {
        store::ensure_export_target_absent(&artifact.path)?;
    }
    apply_export_artifact(&artifact.path, &artifact.bytes, data)
}

/// 异步母带渲染的落盘：分块写临时文件时可协作取消，并在发布（轮转备份/rename）
/// 前经 `begin_commit` 守卫与 `yeban_render_master_cancel` 串行化——要么取消成功
/// 且不落盘，要么已进入发布窗口后取消被响亮拒绝，绝不出现「已报 cancelled 却落盘」。
fn apply_render_cancellable(
    artifact: render::RenderArtifact,
    pending: Option<Value>,
    overwrite: bool,
    task: &Arc<std::sync::Mutex<render_task::TaskState>>,
    expected_target: &store::OutputTargetSnapshot,
) -> Result<ToolResponse, Fault> {
    let mut data = artifact.response_data();
    attach_render_pending_disclosure(&mut data, &pending);
    echo_overwrite_in_request(&mut data, overwrite);
    if !overwrite {
        store::ensure_export_target_absent(&artifact.path)?;
    }
    // ISS-MYA9EF17-9A669A：启动时的覆盖授权只覆盖启动时的目标；
    // 目标在渲染期间被新建/改写则响亮失败，不顶掉更新的文件。
    store::ensure_output_target_unchanged(&artifact.path, expected_target)?;
    let existed_before = target_existed_before(&artifact.path);
    let cancel = render_task::lock(task).cancel_token();
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err(Fault::render_cancelled());
    }
    let commit_task = Arc::clone(task);
    let commit_path = artifact.path.clone();
    let commit_expected = expected_target.clone();
    // 写临时文件期间目标仍可能被更新：发布前最后一刻再复检一次，
    // 与 begin_commit 同一守卫内串行化，复检不过绝不 rename。
    let target_changed: Arc<std::sync::Mutex<Option<Fault>>> =
        Arc::new(std::sync::Mutex::new(None));
    let commit_fault = Arc::clone(&target_changed);
    let mut before_commit = move || {
        if let Err(fault) = store::ensure_output_target_unchanged(&commit_path, &commit_expected) {
            *commit_fault.lock().unwrap_or_else(|e| e.into_inner()) = Some(fault);
            return false;
        }
        render_task::lock(&commit_task).begin_commit()
    };
    let outcome = store::write_project_atomic_with_details_cancellable(
        &artifact.path,
        &artifact.bytes,
        Some(&cancel),
        Some(&mut before_commit),
    );
    match outcome {
        Ok(written) => Ok(ToolResponse::success(with_orphan_temp_disclosure(
            with_durability_warning(
                with_overwritten_disclosure(data, existed_before),
                written.durability,
            ),
            &written.orphan_temps,
        ))),
        Err(fault) => {
            if let Some(changed) = target_changed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                return Err(changed);
            }
            let state = render_task::lock(task);
            if !state.is_rendering() || cancel.load(std::sync::atomic::Ordering::Acquire) {
                Err(Fault::render_cancelled())
            } else {
                drop(state);
                Err(fault)
            }
        }
    }
}

/// `yeban_render_master.outputs[]` 的施加：按 `outputs[]` 原顺序逐项落盘并
/// 生成逐项结果；一项失败不吞其余项，任何失败都让整体返回 error（不假成功）。
fn apply_render_outputs(
    _domain: &Domain,
    outputs: &[render::PreparedRenderOutput],
    request: Option<&render::RenderRequest>,
    pending: Option<Value>,
    overwrite: bool,
) -> Result<ToolResponse, Fault> {
    let mut entries = Vec::with_capacity(outputs.len());
    let mut first_failure: Option<(ErrorCode, String, usize)> = None;
    for (index, output) in outputs.iter().enumerate() {
        match output {
            render::PreparedRenderOutput::Ready {
                spec,
                artifact,
                duration_ms,
            } => {
                let started = std::time::Instant::now();
                let existed_before = target_existed_before(&artifact.path);
                let write_result = (|| -> Result<store::AtomicWrite, Fault> {
                    if !overwrite {
                        store::ensure_export_target_absent(&artifact.path)?;
                    }
                    store::write_project_atomic_with_details(&artifact.path, &artifact.bytes)
                })();
                let total_duration_ms = duration_ms + render::elapsed_ms(started);
                match write_result {
                    Ok(written) => {
                        let entry = artifact.batch_entry(spec, index, total_duration_ms);
                        entries.push(with_orphan_temp_disclosure(
                            with_durability_warning(
                                with_overwritten_disclosure(entry, existed_before),
                                written.durability,
                            ),
                            &written.orphan_temps,
                        ));
                    }
                    Err(fault) => {
                        let (code, message, _) = render_fault_parts(&fault);
                        if first_failure.is_none() {
                            first_failure = Some((code, message, index));
                        }
                        entries.push(render_output_failure_entry(
                            spec,
                            index,
                            &fault,
                            total_duration_ms,
                        ));
                    }
                }
            }
            render::PreparedRenderOutput::Failed {
                spec,
                fault,
                duration_ms,
            } => {
                let (code, message, _) = render_fault_parts(fault);
                if first_failure.is_none() {
                    first_failure = Some((code, message, index));
                }
                entries.push(render_output_failure_entry(
                    spec,
                    index,
                    fault,
                    *duration_ms,
                ));
            }
        }
    }
    let summary = render_batch_summary(&entries);
    let succeeded = summary["succeeded"].as_u64().unwrap_or(0);
    let failed = summary["failed"].as_u64().unwrap_or(0);
    let partial = succeeded > 0 && failed > 0;
    let mut data = serde_json::json!({
        "batch": true,
        "ok": first_failure.is_none(),
        "rendered": first_failure.is_none(),
        "partial": partial,
        "request": request.map_or(Value::Null, |req| req.to_value()),
        "outputs": entries,
        "batchSummary": summary,
    });
    if let Some((_code, _message, _)) = &first_failure {
        let failed_indexes: Vec<Value> = data["outputs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| entry["success"].as_bool() != Some(true))
            .filter_map(|entry| entry["index"].as_u64())
            .map(Value::from)
            .collect();
        data["reason"] = Value::from("renderOutputsFailed");
        data["failedIndexes"] = Value::Array(failed_indexes);
    }
    echo_overwrite_in_request(&mut data, overwrite);
    attach_render_pending_disclosure(&mut data, &pending);
    if let Some((code, first_message, first_index)) = first_failure {
        let message = format!(
            "批量渲染 {} 项：{} 项成功落盘，{} 项失败（首个失败第 {} 项：{}）；逐项结果见 data.outputs[]",
            outputs.len(),
            succeeded,
            failed,
            first_index,
            first_message
        );
        return Err(Fault::domain_with_data(code, message, data));
    }
    Ok(ToolResponse::success(data))
}

/// `yeban_render_master_start` 的施加：生成任务身份并启动后台线程，**立即返回**。
fn apply_render_start(
    domain: &mut Domain,
    request: render::RenderRequest,
    contributions: render_task::ContributionsPlan,
    overwrite: bool,
) -> Result<ToolResponse, Fault> {
    let project = require_active(domain)?.clone();
    let project_path = domain
        .active_path()
        .ok_or_else(no_active_project)?
        .to_path_buf();
    let output_path = request.output_path(&project_path)?;
    // ISS-MY9ZCRDH-4963DE：同输出路径已有 async 渲染在途时，第二个
    // start 在启动时响亮拒绝（路径预留），不论 overwrite 真假——
    // 否则两 job 都 accepted 后竞态落盘，overwrite:false 保证被
    // 打破且 done 回执 sha 可能与文件不符。
    if let Some(existing_render_id) = domain
        .render_tasks
        .rendering_output_conflict(&output_path.display().to_string())
    {
        return Err(Fault::conflict(
            format!(
                "输出路径 {} 已有异步渲染任务 {existing_render_id} 在途；                 同路径并发渲染会竞态落盘，已拒绝本次启动",
                output_path.display()
            ),
            serde_json::json!({
                "reason": "renderOutputPathInUse",
                "outputPath": output_path.display().to_string(),
                "existingRenderId": existing_render_id,
                "overwrite": overwrite,
                "correctiveHint": "等在途任务 done/failed/cancelled 后再启动，或换一个输出路径；                                   可用 yeban_render_master_status 查询在途任务。",
            }),
        ));
    }
    // ISS-MYABJ09P-EE3D5B：启动时捕获父目录解析后落点，最终写入前复检，
    // 渲染期间父目录被换成符号链接改道时响亮失败而不是静默写去别处。
    let expected_parent = store::resolved_output_parent(&output_path)?;
    // ISS-MYA9EF17-9A669A：同时捕获输出目标身份，发布前复检——
    // 覆盖授权只针对启动时的目标，不顶掉渲染期间新建/改写的文件。
    let expected_target = store::capture_output_target(&output_path)?;
    let sandbox_project_path = domain.export_sandbox_project_path().map(Path::to_path_buf);
    let now_ms = domain.now_ms();
    let assets = domain.asset_snapshot();
    let render_id = EntityId::new().to_canonical_string();
    let mut request_value = request.to_value();
    if let Some(object) = request_value.as_object_mut() {
        object.insert("overwrite".to_owned(), Value::from(overwrite));
    }
    let threads_warning = render::threads_clamped_warning(&request);
    let contributions_value = contributions.to_value(0, 0, None);
    let frozen_tracks = frozen_tracks_value(&project);
    let est_audio_secs = request.duration_seconds().unwrap_or(16.0).clamp(0.5, 600.0);
    let extra_mult = 1.0 + contributions.extra_renders() as f64;
    let track_mult = 1.0 + (project.tracks.len() as f64 / 32.0);
    let est_wall_ms = (est_audio_secs * extra_mult * track_mult / 20.0) * 1000.0;
    let initial_poll_ms = ((est_wall_ms * 0.6).round() as u64).clamp(50, 1000);
    // 启动时捕获未合并提案披露：本次渲染只含主分支，start/status/result
    // 全程带同一份（与同步 render 同口径，不随提案后续合并而消失）。
    let pending = render_pending_attachment(domain);
    let mut state = render_task::TaskState::new_with_poll(
        render_id.clone(),
        now_ms,
        contributions,
        initial_poll_ms,
    );
    state.set_pending_attachment(pending.clone());
    // T-FIX-2020815: capture the solo disclosure at start (same shape as
    // the sync receipt) so start/status/done-slim all disclose it.
    let (solo_track_ids, solo_clip_ids) = render::solo_state_lists(&project);
    let solo_warning = render::solo_state_warning(&project);
    state.set_solo_disclosure(
        solo_track_ids.clone(),
        solo_clip_ids.clone(),
        solo_warning.clone(),
    );
    // ISS-MY9VVLB4-D8F623：捕获启动时工程摘要，status 对比当前摘要
    // 披露渲染期间工程是否已变更（快照语义本身不变）。
    state.set_snapshot_project_digest(domain.project_digest());
    state.set_paths(
        project_path.display().to_string(),
        output_path.display().to_string(),
    );
    // T-FIX-2020813: seed the expected total frames from the explicit
    // request so queued-cancel / early-failure terminal progress is
    // 0/N instead of 0/0.
    if let Some(frames) = request.frames {
        state.set_expected_total_frames(frames);
    } else if let Some(seconds) = request.duration_seconds()
        && let Ok(frames) = render::duration_seconds_frames(seconds, request.sample_rate.hz())
    {
        state.set_expected_total_frames(frames);
    }
    let task = domain.render_tasks.insert(state);
    // 有界队列：先登记票据（响应带深度/位置），工作线程等放行才渲染，
    // 避免无界渲染线程饿死 MCP 主线程的 start/status 簿记。
    let gate = domain.render_tasks.gate();
    let queue_info = gate.enqueue(&render_id);
    let worker_gate = Arc::clone(&gate);
    let worker_render_id = render_id.clone();
    let worker_task = Arc::clone(&task);
    let spawned = std::thread::Builder::new()
        .name(format!("yeban-render-{render_id}"))
        .spawn(move || {
            if !worker_gate.wait_turn(&worker_render_id) {
                // 排队中取消（或启动回滚）：票已撤销，不占用运行位、不渲染、不落盘。
                return;
            }
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                store::with_sandbox_project_path(sandbox_project_path.as_deref(), || {
                    perform_render_task(
                        &project,
                        &project_path,
                        &request,
                        now_ms,
                        &assets,
                        &worker_task,
                        overwrite,
                        &expected_parent,
                        &expected_target,
                    )
                })
            }));
            {
                let mut state = render_task::lock(&worker_task);
                match outcome {
                    Ok(Ok(data)) => state.mark_done(data),
                    Ok(Err(fault)) => state.mark_failed(render_task::failure_from_fault(&fault)),
                    Err(_) => state.mark_failed(render_task::panic_reason()),
                }
            }
            worker_gate.release();
        });
    if let Err(error) = spawned {
        gate.cancel_ticket(&render_id);
        domain.render_tasks.remove(&render_id);
        return Err(Fault::render_failed(
            format!("无法启动渲染后台线程: {error}"),
            render_task::spawn_failure_reason(&error.to_string()),
        ));
    }
    let mut data = serde_json::json!({
        "renderId": render_id,
        "outputPath": output_path.display().to_string(),
        "state": "rendering",
        "phase": if queue_info.position == Some(0) && queue_info.running < queue_info.limit {
            "master"
        } else {
            "queued"
        },
        "queue": queue_info.as_running_receipt().to_value(),
        "contributions": contributions_value,
        "request": request_value,
        "frozenTrackCount": frozen_tracks.len(),
        "frozenTracks": frozen_tracks,
        "soloTrackIds": solo_track_ids,
        "soloClipIds": solo_clip_ids,
        "statusTool": "yeban_render_master_status",
        "cancelTool": "yeban_render_master_cancel",
        "pollAfterMs": initial_poll_ms,
        "note": "The render runs in the background. Query yeban_render_master_status with this \
                 renderId; never infer completion from a client timeout. Default render concurrency \
                 is 1 (FIFO): one render already uses all available cores, so queued starts return \
                 immediately and batch wall time matches serial sync renders. A task still in \
                 phase=queued can be cancelled with yeban_render_master_cancel (no file is written).",
    });
    attach_render_pending_disclosure(&mut data, &pending);
    if let Some(warning) = threads_warning {
        render::append_render_warning(&mut data, warning);
    }
    if let Some(warning) = solo_warning {
        render::append_render_warning(&mut data, warning);
    }
    Ok(ToolResponse::success(data))
}

/// 后台线程的一次完整渲染（与同步 `yeban_render_master` 同一实现）。
#[allow(clippy::too_many_arguments)]
fn perform_render_task(
    project: &YebanProjectV1,
    project_path: &std::path::Path,
    request: &render::RenderRequest,
    now_ms: u64,
    assets: &Arc<std::collections::BTreeMap<AssetHash, Vec<u8>>>,
    task: &Arc<std::sync::Mutex<render_task::TaskState>>,
    overwrite: bool,
    expected_parent: &std::path::Path,
    expected_target: &store::OutputTargetSnapshot,
) -> Result<Value, Fault> {
    // 启动时捕获的未合并提案披露随任务登记，result 与 start/status 同带。
    let cancel_token = {
        let mut guard = render_task::lock(task);
        if !guard.is_rendering() {
            return Err(Fault::render_cancelled());
        }
        let pending = guard.pending_attachment();
        guard.set_phase(render_task::Phase::Master);
        (guard.cancel_token(), pending)
    };
    let (cancel_token, pending) = cancel_token;
    let progress_task = Arc::clone(task);
    let on_progress = move |done_frames: u64, total_frames: u64| {
        render_task::lock(&progress_task).set_progress(done_frames, total_frames);
    };
    let mut artifact = render::build_cancellable_with_progress(
        project,
        project_path,
        request,
        now_ms,
        assets.as_ref(),
        Some(&cancel_token),
        Some(&on_progress),
    )?;
    if cancel_token.load(std::sync::atomic::Ordering::Acquire) {
        return Err(Fault::render_cancelled());
    }
    if request.contributions {
        // 目标已被更新文件占据时不必再跑逐轨额外渲染：早失败，
        // 发布前守卫仍是最终判据（ISS-MYA9EF17-9A669A）。
        store::ensure_output_target_unchanged(&artifact.path, expected_target)?;
        {
            let mut guard = render_task::lock(task);
            if !guard.is_rendering() || guard.cancel_requested() {
                return Err(Fault::render_cancelled());
            }
            guard.set_phase(render_task::Phase::Contributions);
        }
        artifact.contributions = Some(render::track_contributions_with_progress_cancellable(
            project,
            project_path,
            &artifact,
            request,
            now_ms,
            assets.as_ref(),
            &mut |tracks_completed, _tracks_total, extra_renders_completed, current_track| {
                render_task::lock(task).set_contribution_progress(
                    extra_renders_completed,
                    tracks_completed,
                    current_track,
                );
            },
            Some(cancel_token.as_ref()),
        )?);
    }
    {
        let mut guard = render_task::lock(task);
        if !guard.is_rendering() || guard.cancel_requested() {
            return Err(Fault::render_cancelled());
        }
        guard.set_phase(render_task::Phase::Writing);
    }
    store::ensure_output_parent_unchanged(&artifact.path, expected_parent)?;
    match apply_render_cancellable(artifact, pending, overwrite, task, expected_target)?
        .with_commit_model("none")
    {
        ToolResponse::Success { data } => Ok(data),
        ToolResponse::Failure { .. } => unreachable!("apply_render 只返回成功"),
    }
}

/// `yeban_render_master_status` 的施加：读任务快照（未知 id 已在 `plan` 响亮失败）。
///
/// `done` 的完整 `result` 含 `sources` / `audio` / `automation` 等逐轨明细（约 14–16k 字符），
/// 轮询时每 50–1000ms 重复拉取成本高。缺省回传瘦身摘要（保留 `path`/`sha256`/`masterDigest`/
/// `bytes`/`format`/`sampleRate`/`channels`/`frames`/`durationSeconds` 等关键字段），并显式标
/// `resultSlim:true` 与 `resultCharsFull`，绝不静默丢信息；需要完整 `result` 时传 `includeResult:true`。
fn apply_render_status(
    domain: &Domain,
    render_id: &str,
    include_result: bool,
) -> Result<ToolResponse, Fault> {
    let task = domain
        .render_tasks
        .get(render_id)
        .ok_or_else(|| render_not_found(domain, render_id))?;
    let (mut snapshot, pending, snapshot_digest) = {
        let state = render_task::lock(&task);
        (
            state.snapshot(),
            state.pending_attachment(),
            state.snapshot_project_digest(),
        )
    };
    // ISS-MYA9HZ44-E4A503：启动时捕获只覆盖启动前已有的提案；渲染期间
    // （或完成后）新增的 pending 同样未进本次渲染，status 查询时必须按
    // 当前 open 集合合并披露，不得在 openCount>0 时报 pendingProposals
    // 缺失。result 同步同一份披露（includeResult 时 result 内也可见）。
    let pending = merge_render_pending_disclosure(
        pending,
        render_pending_attachment(domain),
        domain.locale(),
    );
    attach_render_pending_disclosure(&mut snapshot, &pending);
    if let Some(result) = snapshot.get_mut("result") {
        attach_render_pending_disclosure(result, &pending);
    }
    if let Value::Object(map) = &mut snapshot {
        map.insert(
            "queue".to_owned(),
            domain.render_tasks.gate().info_for(render_id).to_value(),
        );
    }
    if snapshot.get("frozenTracks").is_none() {
        attach_frozen_tracks(&mut snapshot, domain.active_project());
    }
    // ISS-MY9VVLB4-D8F623：渲染是启动快照；工程在渲染期间被改过时
    // status/done 必须明示过期，不得让轮询方以为文件反映当前工程。
    let current_digest = domain.project_digest();
    let project_changed = match (&snapshot_digest, &current_digest) {
        (Some(before), Some(now)) => before != now,
        (Some(_), None) => true,
        _ => false,
    };
    if let Value::Object(map) = &mut snapshot {
        map.insert(
            "projectChangedDuringRender".to_owned(),
            Value::from(project_changed),
        );
        map.insert(
            "snapshotProjectDigest".to_owned(),
            snapshot_digest.map_or(Value::Null, Value::from),
        );
        map.insert(
            "currentProjectDigest".to_owned(),
            current_digest.map_or(Value::Null, Value::from),
        );
    }
    // ISS-MY9VVLZ8-100311：done 是历史 job 记录；输出文件被删/篡改后
    // status 必须校验存在性/大小/sha 并明示，不得仍报 done+原 sha
    // 与「文件在且匹配」不可区分。
    if snapshot.get("state").and_then(Value::as_str) == Some("done")
        && let Some(result) = snapshot.get("result").cloned()
    {
        let check = render_output_file_check(&result);
        let matches = check["matchesReceipt"].as_bool().unwrap_or(false);
        if let Value::Object(map) = &mut snapshot {
            map.insert("outputFile".to_owned(), check);
            map.insert("outputFileMatchesReceipt".to_owned(), Value::from(matches));
        }
    }
    if !include_result && snapshot.get("state").and_then(Value::as_str) == Some("done") {
        slim_done_result(&mut snapshot);
    }
    Ok(ToolResponse::success(snapshot))
}

/// 把 `done` 快照里的完整 `result` 瘦身为关键摘要（保留核心校验/定位字段）。
fn slim_done_result(snapshot: &mut Value) {
    let Some(map) = snapshot.as_object_mut() else {
        return;
    };
    let Some(result) = map.get("result").cloned() else {
        return;
    };
    const SLIM_KEYS: &[&str] = &[
        "path",
        "format",
        "container",
        "sampleRate",
        "channels",
        "bitDepth",
        "frames",
        "durationSeconds",
        "bytes",
        "sha256",
        "masterDigest",
        "rendered",
        "renderedAtUnixMs",
    ];
    let full_chars = serde_json::to_string(&result)
        .map(|text| text.chars().count())
        .unwrap_or(0);
    let mut slim = serde_json::Map::new();
    if let Value::Object(full) = result {
        for key in SLIM_KEYS {
            if let Some(value) = full.get(*key) {
                slim.insert((*key).to_owned(), value.clone());
            }
        }
    }
    map.insert("result".to_owned(), Value::Object(slim));
    map.insert("resultSlim".to_owned(), Value::from(true));
    map.insert("resultCharsFull".to_owned(), Value::from(full_chars));
    map.insert(
        "resultHint".to_owned(),
        Value::from(
            "done 回执默认将 result 瘦身为关键摘要（path/sha256/masterDigest/bytes/format 等）；\
             需要完整 result（含 sources/audio/automation/contributions 等）时给 yeban_render_master_status \
             传 includeResult:true。",
        ),
    );
}

/// done 回执的输出文件实测校验（ISS-MY9VVLZ8-100311）：存在性、实际
/// 字节数与回执 `bytes` 对比、大小一致时流式复算 sha256 与回执
/// `sha256` 对比。任一不符 `matchesReceipt=false` 响亮披露。
fn render_output_file_check(result: &Value) -> Value {
    let path = result.get("path").and_then(Value::as_str).unwrap_or("");
    let receipt_bytes = result.get("bytes").and_then(Value::as_u64);
    let receipt_sha = result.get("sha256").and_then(Value::as_str);
    let metadata = std::fs::metadata(path).ok().filter(|m| m.is_file());
    let exists = metadata.is_some();
    let actual_bytes = metadata.as_ref().map(std::fs::Metadata::len);
    let size_matches = match (actual_bytes, receipt_bytes) {
        (Some(actual), Some(receipt)) => actual == receipt,
        _ => false,
    };
    let sha256_matches = if exists && size_matches {
        receipt_sha.map(|expected| {
            let Ok(mut file) = std::fs::File::open(path) else {
                return false;
            };
            use std::io::Read as _;
            let mut hasher = yeban_model::AssetHasher::new();
            let mut buffer = [0_u8; 64 * 1024];
            loop {
                match file.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => hasher.update(&buffer[..read]),
                    Err(_) => return false,
                }
            }
            hasher.finalize().as_str() == expected
        })
    } else {
        None
    };
    let matches_receipt = exists && size_matches && sha256_matches != Some(false);
    serde_json::json!({
        "path": path,
        "exists": exists,
        "bytes": actual_bytes,
        "receiptBytes": receipt_bytes,
        "sizeMatches": size_matches,
        "sha256Matches": sha256_matches,
        "matchesReceipt": matches_receipt,
        "note": if matches_receipt {
            "输出文件存在且大小/sha256 与 done 回执一致"
        } else {
            "输出文件缺失或已被篡改，与 done 回执不一致；done 只是历史 job 记录，不得按回执 sha 交付该路径"
        },
    })
}

/// `yeban_render_master_cancel` 的施加：排队中从 FIFO 队列撤票；运行中（master /
/// contributions / writing）置协作取消令牌并进入 `cancelled` 终态，保证不发布输出文件。
fn apply_render_master_cancel(domain: &Domain, render_id: &str) -> Result<ToolResponse, Fault> {
    let task = domain
        .render_tasks
        .get(render_id)
        .ok_or_else(|| render_not_found(domain, render_id))?;
    let gate = domain.render_tasks.gate();
    let mut state = render_task::lock(&task);
    if !state.is_rendering() {
        let terminal_state = state.state_label();
        let terminal_phase = state.phase_label();
        return Err(fault_json!(conflict, format!(
            "renderId `{render_id}` 已处于终态 `{terminal_state}`，不能取消"
        ), "reason": "renderAlreadyTerminal",
            "renderId": render_id,
            "state": terminal_state,
            "phase": terminal_phase,
            "correctiveHint": "终态任务无需取消；需要新结果请用 yeban_render_master_start 启动新任务。"));
    }
    if state.is_committing() {
        let current_phase = state.phase_label();
        return Err(fault_json!(conflict, format!(
            "renderId `{render_id}` 正在完成最终落盘（phase={current_phase}），已过取消点"
        ), "reason": "renderAlreadyCommitting",
            "renderId": render_id,
            "state": "rendering",
            "phase": current_phase,
            "hint": "输出已进入最终原子发布窗口，不再受理取消；稍后用 yeban_render_master_status 查询终态。"));
    }
    let phase_before = state.phase_label();
    let was_queued = gate.cancel_ticket(render_id);
    state.mark_cancelled();
    let snapshot = state.snapshot();
    drop(state);
    let note = if was_queued {
        "任务在排队阶段（尚未取得运行位）被取消：不会开始渲染、不会创建或覆盖输出路径；可用 yeban_render_master_status 查询 cancelled 终态。"
    } else {
        "任务在运行中被取消：已停止后台渲染、未创建或覆盖输出路径（临时文件清理）；可用 yeban_render_master_status 查询 cancelled 终态。"
    };
    Ok(ToolResponse::success(serde_json::json!({
        "renderId": render_id,
        "state": "cancelled",
        "phase": "cancelled",
        "cancelled": true,
        "wasQueued": was_queued,
        "wasRunning": !was_queued,
        "phaseBefore": phase_before,
        "fileWritten": false,
        "queue": gate.info_for(render_id).to_value(),
        "statusTool": "yeban_render_master_status",
        "cancelledSnapshot": snapshot,
        "note": note,
    })))
}

/// `RENDER_NOT_FOUND` 的载荷（带上已知 `renderId` 与修正方向）。
fn render_not_found(domain: &Domain, render_id: &str) -> Fault {
    // ISS-MYA30L97-3BEF46: never echo an unbounded id back twice; schema
    // caps renderId at 256 chars, and the echo is truncated regardless.
    let char_count = render_id.chars().count();
    let echoed: String = render_id.chars().take(64).collect();
    let truncated = char_count > 64;
    let shown = if truncated {
        format!("{echoed}…")
    } else {
        echoed
    };
    fault_json!(entity_not_found, format!("renderId `{shown}` 不存在"), "reason": "renderNotFound",
            "renderId": shown,
            "renderIdLength": char_count,
            "renderIdTruncated": truncated,
            "knownRenderIds": domain.render_tasks.ids(),
            "correctiveHint": "先用 yeban_render_master_start 启动渲染并保存返回的 renderId；\
                               未知 id 不会被静默等待或当成成功。",)
}

/// 冻结轨披露（README freeze 披露缺口 ISS-MY7OO4JB）：所有导出/保存/关闭/异步回执统一带。
#[must_use]
pub(crate) fn frozen_tracks_value(project: &YebanProjectV1) -> Vec<Value> {
    project
        .tracks
        .values()
        .filter(|track| track.is_frozen())
        .map(|track| {
            serde_json::json!({
                "trackId": track.id.to_canonical_string(),
                "name": track.name,
                "kind": format!("{:?}", track.kind),
            })
        })
        .collect()
}

pub(crate) fn attach_frozen_tracks(data: &mut Value, project: Option<&YebanProjectV1>) {
    let Some(map) = data.as_object_mut() else {
        return;
    };
    let tracks = project.map_or_else(Vec::new, frozen_tracks_value);
    map.insert(
        "frozenTrackCount".to_owned(),
        Value::from(tracks.len() as u64),
    );
    map.insert("frozenTracks".to_owned(), Value::Array(tracks));
}

/// 未合并提案的硬上限（T-FIX-2020276）：每条提案都持有 op 日志与隔离分支
/// 提交，且 `yeban_list_proposals` 要逐条做冲突探针——无界累积会让内存、
/// 存档提案段与清单耗时一起无界增长。达到上限后新建提案响亮拒绝，
/// 先合并或拒绝既有提案再建。
pub const MAX_OPEN_PROPOSALS: usize = 64;

/// 回执里披露的提案 id / 兄弟条目上限（总数恒以 `count` 给出，
/// 截断时 `proposalIdsTruncated` / `proposalsTruncated` 明示）。
pub const MAX_DISCLOSED_PROPOSALS: usize = 32;

/// 未显式请求 `pendingProposals` 的稀疏查询里附带的提案 id 上限
/// （T-85）：稀疏字段的目的是防响应撑爆上下文，未点名的 pending 块
/// 只给 count 级摘要 + 少量可寻址 id，全量走 `fields=["pendingProposals"]`
/// 或 `yeban_list_proposals`；截断以 `proposalIdsTruncated` /
/// `omittedProposalIdCount` 明示，不静默丢弃。
pub const MAX_SUMMARY_PROPOSAL_IDS: usize = 8;

/// `resolvedParams` 回显上限（T-FIX-2020347）：512 实例批量调节时逐条回显
/// 会让响应无界增长；只披露前若干条，总数与截断以
/// `resolvedParamsCount` / `resolvedParamsTruncated` 明示，不静默丢弃。
pub const MAX_DISCLOSED_RESOLVED_PARAMS: usize = 32;

/// 把 `resolvedParams` 回显有界化后写进响应对象（预览与正式回执共用）。
fn insert_bounded_resolved_params(object: &mut serde_json::Map<String, Value>, echoes: &[Value]) {
    object.insert(
        "resolvedParams".to_owned(),
        Value::Array(
            echoes
                .iter()
                .take(MAX_DISCLOSED_RESOLVED_PARAMS)
                .cloned()
                .collect(),
        ),
    );
    object.insert("resolvedParamsCount".to_owned(), Value::from(echoes.len()));
    object.insert(
        "resolvedParamsTruncated".to_owned(),
        Value::from(echoes.len() > MAX_DISCLOSED_RESOLVED_PARAMS),
    );
}

/// 提案段是否已与磁盘一致（当前段摘要 == 上次保存记录的段摘要）。
fn proposals_persisted(domain: &Domain) -> bool {
    domain
        .active
        .as_ref()
        .is_some_and(|active| domain.proposals_segment_digest() == active.saved_proposals_digest)
}

/// `saveFirst:false` 关闭时未合并提案的去向真值（T-78）：重开工程恢复的是
/// 磁盘上的提案段，所以当前集减已落盘集 = 丢弃，交集 = 保留，
/// 已落盘集减当前集（保存后被合并/拒绝的）= 重开后恢复出现。
struct CloseDiscardFacts {
    discarded_ids: Vec<EntityId>,
    preserved_count: usize,
    restored_ids: Vec<EntityId>,
}

/// 有界提案 id 清单（总数恒另以 count 字段给出，截断明示）。
fn bounded_proposal_ids(ids: &[EntityId], cap: usize) -> Vec<Value> {
    ids.iter()
        .take(cap)
        .map(|id| Value::from(id.to_canonical_string()))
        .collect()
}

fn close_discard_facts(domain: &Domain) -> CloseDiscardFacts {
    let current = domain.open_proposal_id_set();
    let saved = domain
        .active
        .as_ref()
        .map_or_else(std::collections::BTreeSet::new, |active| {
            active.saved_open_proposal_ids.clone()
        });
    CloseDiscardFacts {
        discarded_ids: current.difference(&saved).copied().collect(),
        preserved_count: current.intersection(&saved).count(),
        restored_ids: saved.difference(&current).copied().collect(),
    }
}

/// `saveFirst:false` 关闭脏工程的警告文案：按实际丢弃的是文档、提案还是
/// 两者分别措辞（⛔ 不再用「工程文档与/或未合并提案」把保留与丢失写成同一句），
/// 并点明已落盘提案保留条数。`preview` 为 dryRun 预览语气（将丢弃）。
fn discard_warning_text(domain: &Domain, preview: bool) -> String {
    let locale = domain.locale();
    let facts = close_discard_facts(domain);
    let mut parts: Vec<String> = Vec::new();
    if domain.unsaved_document_edits() {
        parts.push(locale.render(
            if preview {
                Msg::CloseDiscardDocPreview
            } else {
                Msg::CloseDiscardDocActual
            },
            &[],
        ));
    }
    if !facts.discarded_ids.is_empty() {
        let count = facts.discarded_ids.len().to_string();
        parts.push(locale.render(
            if preview {
                Msg::CloseDiscardProposalsPreview
            } else {
                Msg::CloseDiscardProposalsActual
            },
            &[&count],
        ));
    }
    // parts 为空 = is_dirty 只剩提案段摘要差异（如保存后合并/拒绝使段变化）：
    // 没有条目被丢弃，但重开会回到磁盘段，必须说清（restored 句在下）。
    let mut text = if parts.is_empty() {
        locale.render(Msg::CloseDiscardNothing, &[])
    } else {
        locale.render(Msg::CloseDiscardWrapper, &[&parts.join(", ")])
    };
    if facts.preserved_count > 0 {
        let count = facts.preserved_count.to_string();
        text.push_str(&locale.render(Msg::CloseDiscardPreserved, &[&count]));
    }
    if !facts.restored_ids.is_empty() {
        let count = facts.restored_ids.len().to_string();
        text.push_str(&locale.render(Msg::CloseDiscardRestored, &[&count]));
    }
    text.push_str(&locale.render(Msg::CloseDiscardKeepHint, &[]));
    text
}

/// 异步母带 render 的 pending 披露语境（T-FIX-2020534）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderDisclosure {
    Save,
    Close,
    Open,
}

/// 未完成异步 render 披露值：任务是**会话内**状态，不随工程文件持久化；
/// 会话/进程在 `done` 前结束即放弃该任务，输出文件可能不生成，新会话
/// 重开工程也无法恢复旧 renderId（只能重新启动）。同会话内关闭/重开
/// 工程不取消任务，仍可用旧 renderId 查询/取消排队任务。
fn pending_renders_value(domain: &Domain, context: RenderDisclosure) -> Value {
    let renders = domain.render_tasks.pending_entries();
    let render_ids: Vec<Value> = renders
        .iter()
        .filter_map(|entry| entry.get("renderId").cloned())
        .collect();
    let locale = domain.locale();
    let note = match context {
        RenderDisclosure::Save => locale.render(Msg::PendingRendersSaveNote, &[]),
        RenderDisclosure::Close => locale.render(Msg::PendingRendersCloseNote, &[]),
        RenderDisclosure::Open => locale.render(Msg::PendingRendersOpenNote, &[]),
    };
    serde_json::json!({
        "count": renders.len(),
        "renderIds": render_ids,
        "renders": renders,
        "persisted": false,
        "recoverableAfterRestart": false,
        "note": note,
    })
}

/// 把 pending render 披露挂到回执：`always` 时无 pending 也给 count 0
/// 形状（open/close，与 pendingProposals 同口径）；有 pending 时另进
/// `warnings[kind=pendingRenders]` 响亮警告。
fn attach_pending_renders(
    data: &mut Value,
    domain: &Domain,
    context: RenderDisclosure,
    always: bool,
) {
    let pending = pending_renders_value(domain, context);
    let count = pending["count"].as_u64().unwrap_or(0);
    if count == 0 && !always {
        return;
    }
    if count > 0 {
        let warning = serde_json::json!({
            "kind": "pendingRenders",
            "count": count,
            "renderIds": pending["renderIds"].clone(),
            "message": pending["note"].clone(),
        });
        match data.get_mut("warnings").and_then(Value::as_array_mut) {
            Some(warnings) => warnings.push(warning),
            None => data["warnings"] = Value::Array(vec![warning]),
        }
    }
    data["pendingRenders"] = pending;
}

/// 未合并提案披露的语境：`note` 必须与实际发生的动作一致，
/// 只读查询 / 导出 / 跳过写盘的保存不得宣称"本次保存已持久化"。
#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingDisclosure {
    /// 只读查询 / 创建回执等没有发生保存的语境。
    NoSave,
    /// 本次保存真的写了盘。
    Saved,
    /// 保存因内存与磁盘一致而跳过写盘。
    SaveSkipped,
}

/// 未合并提案读数：数量、有界可寻址 id、落盘真话，并说明主分支内容
/// 没有被提案改变。无未合并提案 ⇒ `None`（调用方决定是否给空形状）。
fn pending_proposals_value(domain: &Domain, context: PendingDisclosure) -> Option<Value> {
    let proposals = domain.open_proposals();
    if proposals.is_empty() {
        return None;
    }
    Some(pending_disclosure_value(domain, context))
}

/// 同 [`pending_proposals_value`]，但无未合并提案时也给 `count: 0` 形状
/// （创建 / 合并 / 拒绝回执恒披露 pending 集合，不留零披露）。
fn pending_disclosure_value(domain: &Domain, context: PendingDisclosure) -> Value {
    pending_disclosure_value_capped(domain, context, MAX_DISCLOSED_PROPOSALS)
}

fn pending_disclosure_value_capped(
    domain: &Domain,
    context: PendingDisclosure,
    id_cap: usize,
) -> Value {
    let conflicts = open_proposal_conflicts(domain);
    pending_disclosure_value_capped_with(domain, context, id_cap, &conflicts)
}

fn pending_disclosure_value_capped_with(
    domain: &Domain,
    context: PendingDisclosure,
    id_cap: usize,
    conflicts: &[OpenProposalConflict],
) -> Value {
    let proposals = domain.open_proposals();
    // T-FIX-2020710: proposals merged/rejected after the last save are
    // gone from memory but still open in the on-disk segment; reopening
    // restores them. That state must never read as persisted / "no
    // pending proposals" (query/close/list share this disclosure).
    let restored_ids = close_discard_facts(domain).restored_ids;
    let persisted = proposals_persisted(domain) && restored_ids.is_empty();
    let proposal_ids: Vec<Value> = proposals
        .iter()
        .take(id_cap)
        .map(|proposal| Value::from(proposal.id.to_canonical_string()))
        .collect();
    let truncated = proposals.len() > id_cap;
    // T-FIX-2021306 (ISS-MYCDM419-AA1FBE): read surfaces (query_project
    // sparse/explicit, open/close/save, export attachment) must disclose
    // main-branch conflicts like write receipts do; omitting
    // conflictCount/conflictProposalIds read as "no conflict".
    // T-FIX-2021410 (ISS-MYCNAU38-891E4A): the same surfaces must also
    // disclose sibling-proposal conflicts, not only main-branch ones;
    // two mutually exclusive pending proposals read as conflictCount=0
    // here while the creation receipt warned. Counts are true totals;
    // ids follow the same cap as proposalIds with truncation counts.
    let conflict_ids: Vec<String> = conflicts
        .iter()
        .filter(|conflict| conflict.conflict())
        .map(|conflict| conflict.proposal_id.clone())
        .collect();
    let conflict_count = conflict_ids.len();
    let conflict_proposal_ids: Vec<Value> = conflict_ids
        .iter()
        .take(id_cap)
        .cloned()
        .map(Value::from)
        .collect();
    let sibling_conflict_ids: Vec<String> = conflicts
        .iter()
        .filter(|conflict| !conflict.sibling_ids.is_empty())
        .map(|conflict| conflict.proposal_id.clone())
        .collect();
    let sibling_conflict_count = sibling_conflict_ids.len();
    let sibling_conflict_proposal_ids: Vec<Value> = sibling_conflict_ids
        .iter()
        .take(id_cap)
        .cloned()
        .map(Value::from)
        .collect();
    let locale = domain.locale();
    let restored_count = restored_ids.len().to_string();
    let restored_note = locale.render(Msg::PendingRestoredNote, &[&restored_count]);
    // T-FIX-2020714: zero open proposals must not claim a proposal segment
    // was persisted by any save; match the query_project empty shape.
    let note = if proposals.is_empty() {
        if restored_ids.is_empty() {
            locale.render(Msg::PendingNoOpen, &[])
        } else {
            locale.render(Msg::PendingMemoryEmptyRestored, &[&restored_note])
        }
    } else {
        let base = match context {
            PendingDisclosure::Saved => locale.render(Msg::PendingSaved, &[]),
            PendingDisclosure::SaveSkipped => locale.render(Msg::PendingSaveSkipped, &[]),
            PendingDisclosure::NoSave if persisted => locale.render(Msg::PendingPersisted, &[]),
            PendingDisclosure::NoSave => locale.render(Msg::PendingUnpersisted, &[]),
        };
        if restored_ids.is_empty() {
            base
        } else {
            format!(
                "{base}{}",
                locale.render(Msg::PendingRestoredAppend, &[&restored_note])
            )
        }
    };
    serde_json::json!({
        "count": proposals.len(),
        "limit": MAX_OPEN_PROPOSALS,
        "proposalIds": proposal_ids,
        "proposalIdsTruncated": truncated,
        "omittedProposalIdCount": proposals.len().saturating_sub(id_cap),
        "conflictCount": conflict_count,
        "conflictProposalIds": conflict_proposal_ids,
        "conflictProposalIdsTruncated": conflict_count > id_cap,
        "omittedConflictProposalIdCount": conflict_count.saturating_sub(id_cap),
        "siblingConflictCount": sibling_conflict_count,
        "siblingConflictProposalIds": sibling_conflict_proposal_ids,
        "siblingConflictProposalIdsTruncated": sibling_conflict_count > id_cap,
        "omittedSiblingConflictProposalIdCount": sibling_conflict_count.saturating_sub(id_cap),
        "restoredPendingCount": restored_ids.len(),
        "restoredProposalIds": bounded_proposal_ids(&restored_ids, id_cap),
        "restoredProposalIdsTruncated": restored_ids.len() > id_cap,
        "omittedRestoredProposalIdCount": restored_ids.len().saturating_sub(id_cap),
        "persisted": persisted,
        "mainBranchContentChangedBySave": false,
        "note": note,
    })
}

/// 单条未合并提案对给定工程状态的冲突探针（`remaining_pending_value` 与
/// 新建提案的兄弟探针共用）：先按基线偏移重放，再在克隆工程上预检/施加。
fn proposal_conflicts_with_project(
    project: &YebanProjectV1,
    record: &Proposal,
    base_moved: bool,
) -> bool {
    let outcome = proposal_rebase::rebase_merge_ops(project, record, base_moved);
    if outcome.conflict.is_some() {
        return true;
    }
    let mut probe = project.clone();
    Op::Batch {
        ops: outcome.ops,
        description: "conflict check".to_owned(),
    }
    .apply(&mut probe)
    .is_err()
}

/// 合并 / 拒绝后仍未合并的兄弟提案披露：逐条给显式状态与冲突探针
/// （与 `yeban_list_proposals` 同口径），避免兄弟提案被静默作废——
/// 合并一条会移动基线，兄弟可能已冲突，调用方必须当场看见。
/// 返回 `(披露值, 已披露条目中冲突的提案 id 清单)`。
fn remaining_pending_value(domain: &Domain) -> (Value, Vec<String>) {
    let conflicts = open_proposal_conflicts(domain);
    remaining_pending_value_with(domain, &conflicts)
}

fn remaining_pending_value_with(
    domain: &Domain,
    conflicts: &[OpenProposalConflict],
) -> (Value, Vec<String>) {
    let open = domain.open_proposals();
    if open.is_empty() {
        return (
            serde_json::json!({
                "count": 0,
                "limit": MAX_OPEN_PROPOSALS,
                "proposals": [],
                "proposalsTruncated": false,
                "persisted": proposals_persisted(domain),
                "note": domain.locale().render(Msg::PendingNoOpen, &[]),
            }),
            Vec::new(),
        );
    }
    let mut conflicted: Vec<String> = Vec::new();
    let entries: Vec<Value> = open
        .iter()
        .take(MAX_DISCLOSED_PROPOSALS)
        .map(|record| {
            let mut entry = serde_json::json!({
                "proposalId": record.id.to_canonical_string(),
                "kind": record.kind,
                "title": record.title,
                "status": record.status.as_str(),
                "baseCommitMoved": proposal_base_moved(domain, record),
            });
            if let Some(conflict) = conflicts
                .iter()
                .find(|conflict| conflict.proposal_id == record.id.to_canonical_string())
            {
                if conflict.conflict() {
                    conflicted.push(conflict.proposal_id.clone());
                }
                mark_proposal_conflict(&mut entry, conflict);
            }
            entry
        })
        .collect();
    let value = serde_json::json!({
        "count": open.len(),
        "limit": MAX_OPEN_PROPOSALS,
        "proposals": entries,
        "proposalsTruncated": open.len() > MAX_DISCLOSED_PROPOSALS,
        "persisted": proposals_persisted(domain),
        "note": domain.locale().render(Msg::PendingRemainingList, &[]),
    });
    (value, conflicted)
}

/// 把一条提案模拟施加到主分支克隆体上（兄弟互斥探针共用）：
/// 与当前主分支已冲突或施加失败时返回 `None`。
fn simulate_proposal_applied(
    domain: &Domain,
    project: &YebanProjectV1,
    record: &Proposal,
) -> Option<YebanProjectV1> {
    let base_moved = proposal_base_moved(domain, record);
    let outcome = proposal_rebase::rebase_merge_ops(project, record, base_moved);
    if outcome.conflict.is_some() {
        return None;
    }
    let mut simulated = project.clone();
    (Op::Batch {
        ops: outcome.ops,
        description: "sibling conflict check".to_owned(),
    })
    .apply(&mut simulated)
    .ok()?;
    Some(simulated)
}

/// 一条未合并提案的冲突全貌：与主分支冲突、与哪些兄弟提案互斥。
/// 创建回执、list_proposals、query pendingProposals、remaining/write
/// 披露共用同一份计算（T-FIX-2021410），口径不得再分叉。
struct OpenProposalConflict {
    proposal_id: String,
    main_branch: bool,
    sibling_ids: Vec<String>,
}

impl OpenProposalConflict {
    fn conflict(&self) -> bool {
        self.main_branch || !self.sibling_ids.is_empty()
    }
}

/// 全部未合并提案的冲突计算（按 open 顺序）：每条先模拟施加到主分支
/// 克隆体（施加失败即主分支冲突），再两两双向探测兄弟互斥——把一条
/// 施加后探测另一条，任一合并顺序会使另一条冲突/作废即互斥。只探
/// 单向会不对称：如 freeze 与 DeviceParam SetParam，先合并 freeze 使
/// SetParam 作废，反序却可双双落盘（T-FIX-2021314）。
fn open_proposal_conflicts(domain: &Domain) -> Vec<OpenProposalConflict> {
    let open = domain.open_proposals();
    let Some(current_project) = domain.active_project() else {
        return open
            .iter()
            .map(|record| OpenProposalConflict {
                proposal_id: record.id.to_canonical_string(),
                main_branch: false,
                sibling_ids: Vec::new(),
            })
            .collect();
    };
    let simulated: Vec<Option<YebanProjectV1>> = open
        .iter()
        .map(|record| simulate_proposal_applied(domain, current_project, record))
        .collect();
    let mut conflicts: Vec<OpenProposalConflict> = open
        .iter()
        .zip(&simulated)
        .map(|(record, simulated)| OpenProposalConflict {
            proposal_id: record.id.to_canonical_string(),
            main_branch: simulated.is_none(),
            sibling_ids: Vec::new(),
        })
        .collect();
    for i in 0..open.len() {
        for j in (i + 1)..open.len() {
            let forward = simulated[i].as_ref().is_some_and(|simulated_i| {
                proposal_conflicts_with_project(
                    simulated_i,
                    open[j],
                    proposal_base_moved(domain, open[j]),
                )
            });
            let reverse = simulated[j].as_ref().is_some_and(|simulated_j| {
                proposal_conflicts_with_project(
                    simulated_j,
                    open[i],
                    proposal_base_moved(domain, open[i]),
                )
            });
            if forward || reverse {
                let (id_i, id_j) = (
                    conflicts[i].proposal_id.clone(),
                    conflicts[j].proposal_id.clone(),
                );
                conflicts[i].sibling_ids.push(id_j);
                conflicts[j].sibling_ids.push(id_i);
            }
        }
    }
    conflicts
}

/// 把冲突全貌写进一条提案披露条目：`conflict` 恒给，兄弟互斥另给
/// `siblingConflict`/`conflictWithProposalIds`，`conflictWith` 区分
/// 兄弟与主分支（两者皆冲突时以兄弟为 conflictWith、另以
/// `mainBranchConflict` 明示主分支冲突不被吞）。
fn mark_proposal_conflict(entry: &mut Value, conflict: &OpenProposalConflict) {
    entry["conflict"] = Value::from(conflict.conflict());
    entry["siblingConflict"] = Value::from(!conflict.sibling_ids.is_empty());
    entry["mainBranchConflict"] = Value::from(conflict.main_branch);
    if !conflict.sibling_ids.is_empty() {
        entry["conflictWith"] = Value::from("siblingProposal");
        entry["conflictWithProposalIds"] = Value::Array(
            conflict
                .sibling_ids
                .iter()
                .cloned()
                .map(Value::from)
                .collect(),
        );
    } else if conflict.main_branch {
        entry["conflictWith"] = Value::from("mainBranch");
    }
}

/// 新建提案与既有未合并兄弟提案的互斥清单（ISS-MYA1CDL5-DF5055）：
/// 取共享冲突计算中该提案的兄弟清单；新提案本身已与主分支冲突时
/// 不报兄弟互斥（主分支冲突另行披露，与既有口径一致）。
fn proposal_sibling_conflicts(domain: &Domain, new_proposal_id: EntityId) -> Vec<String> {
    let new_id = new_proposal_id.to_canonical_string();
    open_proposal_conflicts(domain)
        .into_iter()
        .find(|conflict| conflict.proposal_id == new_id)
        .filter(|conflict| !conflict.main_branch)
        .map(|conflict| conflict.sibling_ids)
        .unwrap_or_default()
}

/// 写回执（edit_notes create/merge/mainline autoMerge）统一的 `pendingProposals`：
/// 在通用 count 摘要上补齐逐条冲突状态（与 `remainingPendingProposals`/`list_proposals` 同口径），
/// 并把被新提案互斥牵连的兄弟条目标成 `conflict:true`。
fn pending_write_disclosure(domain: &Domain, sibling_conflicts: &[String]) -> Value {
    let conflicts = open_proposal_conflicts(domain);
    let (remaining, _main_conflicted) = remaining_pending_value_with(domain, &conflicts);
    let entries = remaining["proposals"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut pending = pending_disclosure_value_capped_with(
        domain,
        PendingDisclosure::NoSave,
        MAX_DISCLOSED_PROPOSALS,
        &conflicts,
    );
    if let Some(object) = pending.as_object_mut() {
        object.insert(
            "proposalsTruncated".to_owned(),
            remaining["proposalsTruncated"].clone(),
        );
        object.insert("proposals".to_owned(), Value::Array(entries));
        if !sibling_conflicts.is_empty() {
            // 创建回执的 siblingConflictProposalIds 口径是「被新提案
            // 牵连的既有兄弟」，覆盖通用披露的全体互斥清单。
            object.insert(
                "siblingConflictCount".to_owned(),
                Value::from(sibling_conflicts.len() as u64),
            );
            object.insert(
                "siblingConflictProposalIdsTruncated".to_owned(),
                Value::from(false),
            );
            object.insert(
                "omittedSiblingConflictProposalIdCount".to_owned(),
                Value::from(0),
            );
            object.insert(
                "siblingConflictProposalIds".to_owned(),
                Value::Array(sibling_conflicts.iter().cloned().map(Value::from).collect()),
            );
            object.insert(
                "note".to_owned(),
                Value::from(
                    domain
                        .locale()
                        .render(Msg::PendingWriteSiblingConflict, &[]),
                ),
            );
        }
    }
    pending
}

/// 待合并/待处理提案的冲突警告（写回执顶层 `warnings[]` 与 merge 回执共用）。
fn sibling_conflict_warning(
    proposal_ids: &[String],
    new_proposal_id: Option<&str>,
    hint: &str,
) -> Value {
    let mut warning = serde_json::json!({
        "code": "siblingProposalConflict",
        "kind": "pendingProposals",
        "severity": "warning",
        "blocking": false,
        "conflict": true,
        "proposalIds": proposal_ids,
        "hint": hint,
    });
    if let Some(new_id) = new_proposal_id {
        warning["newProposalId"] = Value::from(new_id);
    }
    warning
}

/// `dryRun` 预览的兄弟冲突披露（ISS-MYCD0C6R-4A1418）：把模拟施加后的
/// 工程状态拿来逐条探测仍未合并的兄弟提案，与真实调用同口径——真实
/// 合并/autoMerge 会移动主分支头，剩余提案的基线随之偏移
/// （`base_moved_after`），只建提案则按当前基线判互斥。预览不得报
/// 无警告、实跑才冲突。
fn preview_sibling_conflict_warning(
    domain: &Domain,
    simulated: &YebanProjectV1,
    exclude: Option<EntityId>,
    base_moved_after: bool,
    hint: &str,
) -> Option<Value> {
    let conflicts: Vec<String> = domain
        .open_proposals()
        .iter()
        .filter(|record| Some(record.id) != exclude)
        .filter(|record| {
            proposal_conflicts_with_project(
                simulated,
                record,
                base_moved_after || proposal_base_moved(domain, record),
            )
        })
        .map(|record| record.id.to_canonical_string())
        .collect();
    (!conflicts.is_empty()).then(|| sibling_conflict_warning(&conflicts, None, hint))
}

/// 提交导致承诺历史被裁剪时的回执警告（不静默丢撤销深度）。
fn history_prune_receipt_warning(pruned_before: usize, domain: &Domain) -> Option<Value> {
    let pruned_total = domain.graph().pruned_total();
    let pruned_this_call = pruned_total.saturating_sub(pruned_before);
    if pruned_this_call == 0 {
        return None;
    }
    let undoing = domain.undo_display();
    Some(serde_json::json!({
        "code": "historyPruned",
        "severity": "warning",
        "blocking": false,
        "prunedThisCall": pruned_this_call,
        "prunedTotal": pruned_total,
        "historyMaxCommits": undoing.history_max_commits,
        "undoableSteps": undoing.undoable,
        "message": format!(
            "本次提交触发历史裁剪：丢弃 {} 条最旧提交（累计裁剪 {} 条）；当前仅保留最近 {} 步可撤销，更早步骤不可恢复",
            pruned_this_call, pruned_total, undoing.undoable
        ),
        "hint": "历史按提交上限裁剪后深层撤销已不可用；批量编辑前先 yeban_save_project / 另存检查点，重要状态请保留独立副本。",
    }))
}

/// 主分支**已排程**的可闻内容读数：MIDI 音符数与音频片段数（只看未静音摆放）。
fn main_branch_content_counts(domain: &Domain) -> Option<Value> {
    let project = domain.active_project()?;
    let mut notes = 0u64;
    let mut audio_clips = 0u64;
    for track in project.tracks.values() {
        for placement in track
            .clips
            .values()
            .filter(|placement| project.placement_is_audible(placement))
        {
            let clip = some_or_continue!(project.clip_pool.get(&placement.clip_id));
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

/// 导出回执的未合并提案附件（`{pendingProposals, warnings}`）：主分支
/// 导出不含未合并提案。无提案 ⇒ `None`（不误报）。
fn export_pending_attachment(domain: &Domain) -> Option<Value> {
    let pending = pending_proposals_value(domain, PendingDisclosure::NoSave)?;
    let count = pending["count"].clone();
    let first = pending["proposalIds"]
        .as_array()
        .and_then(|items| items.first())
        .cloned()
        .unwrap_or(Value::Null);
    // T-85：ids 已在同回执的 pendingProposals 里披露一份，警告不再重复。
    Some(serde_json::json!({
        "pendingProposals": pending,
        "warnings": [{
            "code": "pendingProposals",
            "kind": "pendingProposals",
            "count": count,
            "blocking": false,
            "message": domain.locale().render(Msg::ExportPendingWarning, &[]),
            "nextStep": {
                "tool": "yeban_merge_proposal",
                "arguments": { "proposalId": first },
            },
        }],
    }))
}

/// 导出（MIDI / MusicXML / cue sheet / 分轨预览）回执的未合并提案附件。
fn attach_export_pending_disclosure(domain: &Domain, data: &mut Value) {
    let attachment = export_pending_attachment(domain);
    stems::insert_pending_disclosure(data, &attachment);
}

/// 渲染回执的未合并提案附件：明确说明本次只含主分支，并给出合并入口。
fn render_pending_attachment(domain: &Domain) -> Option<Value> {
    let proposals = domain.open_proposals();
    if proposals.is_empty() {
        return None;
    }
    let proposal_ids: Vec<Value> = proposals
        .iter()
        .take(MAX_DISCLOSED_PROPOSALS)
        .map(|proposal| Value::from(proposal.id.to_canonical_string()))
        .collect();
    let first_id = proposal_ids.first().cloned().unwrap_or(Value::Null);
    let content = main_branch_content_counts(domain)
        .unwrap_or_else(|| serde_json::json!({"notes": 0, "audioClips": 0, "audible": false}));
    let blocking = !content["audible"].as_bool().unwrap_or(false);
    let message = if blocking {
        domain
            .locale()
            .render(Msg::RenderPendingBlockingWarning, &[])
    } else {
        domain.locale().render(Msg::RenderPendingWarning, &[])
    };
    Some(serde_json::json!({
        "pendingProposals": {
            "count": proposals.len(),
            "limit": MAX_OPEN_PROPOSALS,
            "proposalIds": proposal_ids,
            "proposalIdsTruncated": proposals.len() > MAX_DISCLOSED_PROPOSALS,
            "omittedProposalIdCount": proposals.len().saturating_sub(MAX_DISCLOSED_PROPOSALS),
            "mainBranchContent": content,
        },
        // T-85：警告不再重复 ids（此前此处是全量无界清单，与上方有界
        // pendingProposals.proposalIds 重复且绕过截断上限）。
        "warning": {
            "kind": "pendingProposals",
            "count": proposals.len(),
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

/// 合并异步渲染的未合并提案披露：启动时捕获（`start`）与 status 查询时
/// 当前 open 集合（`current`）。
///
/// - 当前为空、启动时有：保留启动捕获（提案虽已合并/拒绝，但本次渲染
///   确实未包含，不得随后续处置消失）。
/// - 当前非空：以当前集合为准披露（count/proposalIds 与
///   `yeban_list_proposals` 同口径），并标注 `countAtRenderStart` 与
///   `appearedAfterRenderStart`（启动后新增提案未进本次渲染的归属）；
///   启动时 id 集合与当前不同时另带 `proposalIdsAtRenderStart`。
fn merge_render_pending_disclosure(
    start: Option<Value>,
    current: Option<Value>,
    locale: Locale,
) -> Option<Value> {
    fn ids(attachment: &Value) -> Vec<String> {
        attachment["pendingProposals"]["proposalIds"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
    fn count(attachment: &Value) -> u64 {
        attachment["pendingProposals"]["count"]
            .as_u64()
            .unwrap_or(0)
    }
    fn annotate(attachment: &mut Value, at_start: u64, appeared: bool, locale: Locale) {
        if let Some(pending) = attachment
            .get_mut("pendingProposals")
            .and_then(Value::as_object_mut)
        {
            pending.insert("countAtRenderStart".to_owned(), Value::from(at_start));
            pending.insert("appearedAfterRenderStart".to_owned(), Value::from(appeared));
        }
        if let Some(warning) = attachment.get_mut("warning").and_then(Value::as_object_mut) {
            warning.insert("countAtRenderStart".to_owned(), Value::from(at_start));
            warning.insert("appearedAfterRenderStart".to_owned(), Value::from(appeared));
            let blocking = warning
                .get("blocking")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if appeared && !blocking {
                warning.insert(
                    "message".to_owned(),
                    Value::from(locale.render(Msg::RenderPendingAppearedWarning, &[])),
                );
            }
        }
        if appeared {
            let message = attachment["warning"]["message"].as_str().map(str::to_owned);
            if let (Some(message), Some(next_step)) = (
                message,
                attachment
                    .get_mut("nextStep")
                    .and_then(Value::as_object_mut),
            ) {
                next_step.insert("action".to_owned(), Value::from(message));
            }
        }
    }
    match (start, current) {
        (None, None) => None,
        (Some(mut start), None) => {
            let at_start = count(&start);
            annotate(&mut start, at_start, false, locale);
            Some(start)
        }
        (None, Some(mut current)) => {
            annotate(&mut current, 0, true, locale);
            Some(current)
        }
        (Some(start), Some(mut current)) => {
            let at_start = count(&start);
            let start_ids = ids(&start);
            let current_ids = ids(&current);
            let appeared =
                count(&current) > at_start || current_ids.iter().any(|id| !start_ids.contains(id));
            if start_ids != current_ids
                && let Some(pending) = current
                    .get_mut("pendingProposals")
                    .and_then(Value::as_object_mut)
            {
                pending.insert(
                    "proposalIdsAtRenderStart".to_owned(),
                    Value::from(start_ids),
                );
            }
            annotate(&mut current, at_start, appeared, locale);
            Some(current)
        }
    }
}

/// 把渲染未合并提案附件并入回执顶层（同步 result / 异步 start /
/// status 共用同一拼装点）：`pendingProposals` + `warnings` + 合并入口。
fn attach_render_pending_disclosure(data: &mut Value, pending: &Option<Value>) {
    let Some(pending) = pending else { return };
    let Value::Object(map) = data else { return };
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
        .entry("warnings".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Value::Array(warnings) = warnings {
        // 同一份披露可能被重复拼装（result 已带启动捕获、status 再合并
        // 当前集合）：旧 pendingProposals 警告替换为最新一份，不重复。
        warnings.retain(|existing| existing["kind"] != "pendingProposals");
        warnings.push(warning);
        let total = warnings.len();
        if map.contains_key("warningCount") {
            map.insert("warningCount".to_owned(), Value::from(total));
        }
    }
}

/// 渲染失败回执同样带未合并提案读数（T-FIX-1150 的缺口）。
fn attach_render_pending(domain: &Domain, fault: Fault) -> Fault {
    let pending = some_or_return!(render_pending_attachment(domain), fault);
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
fn apply_export_artifact(
    path: &std::path::Path,
    bytes: &[u8],
    data: Value,
) -> Result<ToolResponse, Fault> {
    // ISS-MY9UK6E3-0A1671：破坏性覆盖必须在回执留痕——落盘前记录目标先前
    // 存在性，成功回执带 overwritten/targetExistedBefore 供事后审计。
    let existed_before = target_existed_before(path);
    let written = store::write_project_atomic_with_details(path, bytes)?;
    Ok(ToolResponse::success(with_orphan_temp_disclosure(
        with_durability_warning(
            with_overwritten_disclosure(data, existed_before),
            written.durability,
        ),
        &written.orphan_temps,
    )))
}

/// 落盘前目标是否已存在（普通文件/符号链接等一切目录项；守卫已先拒绝
/// FIFO/目录/悬空链接，故存在即意味着本次写入覆盖了既有文件）。
fn target_existed_before(path: &std::path::Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// 把覆盖披露并进回执：`overwritten` 与 `targetExistedBefore` 同值恒带，
/// 无覆盖时为 false（不缺席，审计方不用猜键缺失的含义）。
fn with_overwritten_disclosure(mut data: Value, existed_before: bool) -> Value {
    if let Value::Object(map) = &mut data {
        map.insert("overwritten".to_owned(), Value::from(existed_before));
        map.insert(
            "targetExistedBefore".to_owned(),
            Value::from(existed_before),
        );
    }
    data
}

/// 请求回显带 `overwrite`（ISS-MY9UK6E3-0A1671：此前 request 根本无此字段，
/// 调用方无法从回执确认本次是否授权了覆盖）。
fn echo_overwrite_in_request(data: &mut Value, overwrite: bool) {
    if let Some(request) = data.get_mut("request").and_then(Value::as_object_mut) {
        request.insert("overwrite".to_owned(), Value::from(overwrite));
    }
}

/// 把落盘的持久化读数并进回执（无警告 ⇒ `null`，与保存路径逐字同口径）。
fn with_durability_warning(mut data: Value, durability: store::Durability) -> Value {
    let warning = durability.warning().map(Value::from).unwrap_or(Value::Null);
    if let Value::Object(map) = &mut data {
        map.insert("durabilityWarning".to_owned(), warning);
    }
    data
}

/// 把原子落盘临时文件残留并进回执（T-FIX-2020739）：无残留时回执逐字
/// 不变；有残留时带 `orphanTempFiles[]` 逐条读数，并在 `warnings[]`
/// 追加 `code: "orphanTempFile"` 条目——陈旧残留已清理、新鲜残留保留
/// （可能属于另一个活进程），两种都响亮披露，绝不静默共存。
fn with_orphan_temp_disclosure(mut data: Value, orphans: &[store::OrphanTempFile]) -> Value {
    if orphans.is_empty() {
        return data;
    }
    if let Value::Object(map) = &mut data {
        map.insert(
            "orphanTempFiles".to_owned(),
            Value::Array(orphans.iter().map(store::OrphanTempFile::to_json).collect()),
        );
        let warnings = map
            .entry("warnings".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(warnings) = warnings {
            warnings.extend(orphans.iter().map(store::OrphanTempFile::warning_json));
        }
    }
    data
}

fn sfz_base_dir(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf())
}

/// 把一份已解析的装载登记进会话 registry（`yeban_load_sfz` 与预制应用的
fn register_sfz_load(domain: &mut Domain, load: sfz::SfzLoad) -> bool {
    let base_dir = sfz_base_dir(&load.path);
    if domain
        .sfz_instrument_by_key(
            &load.digest,
            &base_dir,
            &load.initial_cc,
            load.sample_hz,
            load.limits,
        )
        .is_some()
    {
        return false;
    }
    let id = load.id;
    domain.sfz_instruments.insert(id, load);
    domain.sfz_next_id = domain.sfz_next_id.max(id.saturating_add(1));
    true
}

/// `yeban_load_sfz` 的施加：把**已经解析好**的装载产物登记进会话 registry。
fn apply_load_sfz(domain: &mut Domain, load: sfz::SfzLoad) -> Result<ToolResponse, Fault> {
    let base_dir = sfz_base_dir(&load.path);
    if let Some(existing) = domain.sfz_instrument_by_key(
        &load.digest,
        &base_dir,
        &load.initial_cc,
        load.sample_hz,
        load.limits,
    ) {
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
fn apply_render_sfz_wav(artifact: &sfz::SfzWavArtifact) -> Result<ToolResponse, Fault> {
    apply_export_artifact(&artifact.path, &artifact.bytes, artifact.response_data())
}

/// `yeban_record_wav` 的施加：把**已经录好并编码好**的 WAV 字节原子落盘。
fn apply_record_wav(artifact: &record_wav::RecordArtifact) -> Result<ToolResponse, Fault> {
    apply_export_artifact(&artifact.path, &artifact.bytes, artifact.response_data())
}

/// `yeban_export_stems`（⭐ `ADR-0030`）：一次调用把每条源节点轨弹成一个 32-bit float WAV。
fn plan_export_stems(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let project = require_active(domain)?;
    ensure_render_audio_assets_present(domain, project)?;
    let project_path = domain.active_path().ok_or_else(no_active_project)?;
    let (arguments, range) = resolve_range_arguments(project, &call.arguments, domain.locale())?;
    let mut request = stems::validate(domain.locale(), &arguments)?;
    if let Some(range) = &range {
        request.section = range.section.clone();
    }
    let overwrite = request.overwrite;
    // ISS-MYAJYFR2-60BDBD：任一 stem/manifest 目标已被在途异步渲染
    // 声明时响亮拒绝——否则 stems 先报 partial=false 成功，随后被
    // 在途 render 静默覆盖，manifest 与磁盘失真。与 async-vs-async
    // 同一路径预留口径（renderOutputPathInUse），不论 overwrite。
    let mut targets = stems::stem_target_paths(project, &request);
    targets.push(request.out_dir.join(stems::STEMS_MANIFEST_FILE_NAME));
    for target in &targets {
        let target_text = target.display().to_string();
        let absolute_text = if target.is_absolute() {
            None
        } else {
            std::env::current_dir()
                .ok()
                .map(|cwd| cwd.join(target).display().to_string())
        };
        let conflict = domain
            .render_tasks
            .rendering_output_conflict(&target_text)
            .or_else(|| {
                absolute_text
                    .as_deref()
                    .and_then(|text| domain.render_tasks.rendering_output_conflict(text))
            });
        if let Some(existing_render_id) = conflict {
            return Err(Fault::conflict(
                format!(
                    "分轨目标 {target_text} 已有异步渲染任务 {existing_render_id} 在途；                     先导出会被在途渲染静默覆盖、manifest 失真，已拒绝本次导出"
                ),
                serde_json::json!({
                    "reason": "renderOutputPathInUse",
                    "outputPath": target_text,
                    "existingRenderId": existing_render_id,
                    "overwrite": overwrite,
                    "correctiveHint": "等在途任务 done/failed/cancelled 后再导出，或换一个 outDir；                                       可用 yeban_render_master_status 查询在途任务。",
                }),
            ));
        }
    }
    let sandbox_path = domain.export_sandbox_project_path();
    Ok(Plan::ExportStems {
        batch: Box::new(store::with_sandbox_project_path(sandbox_path, || {
            stems::export_with_overwrite(
                project,
                project_path,
                &request,
                domain.now_ms(),
                domain,
                overwrite,
            )
        })?),
    })
}

/// `yeban_record_wav`：录一段测试音（`ARCH-REC-001` 三段）并编码成 24-bit WAV。
fn plan_record_wav(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault> {
    let (path, request) = record_wav::validate(&call.arguments)?;
    store::guard_file_output_with_sandbox(
        &path,
        domain.active_path(),
        domain.export_sandbox_project_path(),
        "wav",
    )?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.is_dir()
    {
        return Err(fault_json!(
            io_error,
            format!("output parent directory does not exist: {}", parent.display()),
            "reason": "parentDirectoryMissing",
            "path": path.display().to_string(),
        ));
    }
    let overwrite = arg_bool(call, "overwrite", false);
    if !overwrite {
        store::ensure_export_target_absent(&path)?;
    }
    let mut artifact = record_wav::record(&request)?;
    artifact.path = path;
    Ok(Plan::RecordWav {
        artifact: Box::new(artifact),
        overwrite,
    })
}

/// `yeban_midi_input_probe`（**只读**）：真的打开一个物理 MIDI 输入端口，收一段窗口。
fn plan_midi_input_probe(call: &ToolCall) -> Result<Plan, Fault> {
    let request = midi_input::parse_arguments(&call.arguments)?;
    let report = midi_input::plan(&request)?;
    Ok(Plan::MidiInputProbe {
        report: Box::new(report),
    })
}

/// 装载期说明 → `yeban_open_project` 回执 `warnings[]`（不静默丢字段）。
fn load_warning_values(notes: &[String]) -> Vec<Value> {
    notes
        .iter()
        .map(|message| {
            serde_json::json!({
                "code": "projectLoadNote",
                "message": message,
            })
        })
        .collect()
}

/// T-FIX-2021093（ISS-MYC12I0D-95FE2E）：存量工程里 `bound_device_id`
/// 指向本轨设备链不存在的设备（旧版 duplicateTrack 未重映射、删原轨后
/// 悬空）时，装载回执逐条响亮披露，绝不静默保留坏引用。只披露不改绑：
/// 渲染仍按槽位应用，改绑/删除泳道由用户显式决定。
fn dangling_bound_device_warnings(project: &YebanProjectV1) -> Vec<Value> {
    let mut warnings = Vec::new();
    for track in project.tracks.values() {
        for lane in track.automation_lanes.values() {
            let Some(bound) = lane.bound_device_id else {
                continue;
            };
            if track.devices.iter().any(|device| device.id == bound) {
                continue;
            }
            let (slot_index, param_index) = match lane.target {
                AutomationTarget::DeviceParam {
                    slot_index,
                    param_index,
                    ..
                } => (Some(slot_index), Some(param_index)),
                _ => (None, None),
            };
            warnings.push(serde_json::json!({
                "code": "danglingBoundDeviceId",
                "kind": "automationLaneBinding",
                "severity": "warning",
                "blocking": false,
                "trackId": track.id.to_canonical_string(),
                "trackName": track.name,
                "boundDeviceId": bound.to_canonical_string(),
                "slotIndex": slot_index,
                "paramIndex": param_index,
                "message": format!(
                    "音轨 `{}` 的自动化泳道绑定的设备 {} 不在本轨设备链里（悬空 bound_device_id）；渲染仍按槽位应用，可能改错参数",
                    track.name,
                    bound.to_canonical_string()
                ),
                "hint": "用 yeban_query_project 核对该轨 devices 与 automation_lanes；确认槽位设备无误后在该槽位重写自动化点可重绑，或删除该泳道",
            }));
        }
    }
    warnings
}

#[cfg(test)]
mod dangling_bound_device_tests {
    use super::dangling_bound_device_warnings;
    use yeban_model::project::{AutomationLane, AutomationTarget, TrackV3};
    use yeban_model::{EntityId, YebanProjectV1};

    #[test]
    fn dangling_bound_device_id_is_disclosed_at_load() {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let bound = EntityId::new();
        let target = AutomationTarget::DeviceParam {
            track_id,
            slot_index: 0,
            param_index: 0,
        };
        let mut lane = AutomationLane::implicit(target);
        lane.bound_device_id = Some(bound);
        let mut track = TrackV3 {
            id: track_id,
            name: "Copy".to_owned(),
            ..TrackV3::default()
        };
        track.automation_lanes.insert(target, lane);
        project.tracks.insert(track_id, track);
        let warnings = dangling_bound_device_warnings(&project);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0]["code"], "danglingBoundDeviceId");
        assert_eq!(
            warnings[0]["boundDeviceId"],
            bound.to_canonical_string().as_str()
        );
        assert_eq!(warnings[0]["slotIndex"], 0);
    }
}

/// 把 preflight 的缺失项合并进 open 回执的 `missingAudioAssets` 与顶层 `warnings`：
/// 音频 CAS 资产沿用原有细目，采样器/采样/IR 缺失补成同形状条目并计数，
/// 保证 `missingAudioAssetCount`、`warnings` 与 `preflight.ok=false` 同口径披露。
fn open_missing_disclosures(
    preflight: &Value,
    audio_missing: Vec<Value>,
) -> (Vec<Value>, Vec<Value>) {
    let mut missing = audio_missing;
    let mut warnings = Vec::new();
    for item in preflight
        .get("missing")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("asset");
        let reason = item
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("missing");
        let detail = item
            .get("detail")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .or_else(|| item.get("message").and_then(Value::as_str))
            .unwrap_or("");
        let binding = item.get("binding").and_then(Value::as_str);
        let sample = item.get("sample").and_then(Value::as_str);
        let asset = item
            .get("asset")
            .and_then(Value::as_str)
            .or(binding)
            .or(sample)
            .or_else(|| item.get("key").and_then(Value::as_str))
            .unwrap_or(kind);
        let message = if detail.is_empty() {
            format!("preflight 缺失 {kind}（{reason}）：{asset}")
        } else {
            format!("preflight 缺失 {kind}（{reason}）：{asset} — {detail}")
        };
        warnings.push(serde_json::json!({
            "code": "projectLoadNote",
            "message": message,
        }));
        if kind != "audioAsset" {
            let mut entry = serde_json::json!({
                "asset": asset,
                "message": message,
                "kind": kind,
                "reason": reason,
            });
            if let Some(object) = entry.as_object_mut() {
                for key in ["trackId", "binding", "sample", "detail", "key", "sha256"] {
                    if let Some(value) = item.get(key) {
                        object.insert(key.to_owned(), value.clone());
                    }
                }
            }
            missing.push(entry);
        }
    }
    // T-FIX-2020926：preflight 的 SFZ 解析/缺失 include 警告同样进重开回执顶层。
    if let Some(preflight_warnings) = preflight.get("warnings").and_then(Value::as_array) {
        for warning in preflight_warnings {
            if warning.get("code").and_then(Value::as_str) == Some("sfzParserWarning") {
                warnings.push(warning.clone());
            }
        }
    }
    (missing, warnings)
}

/// `yeban_open_project` 的施加。
/// 容器缺失 proposals.json 但 history 仍有提案分支时的统一披露警告
/// （ISS-MYA08R8H-3DE82A）。打开与保存回执必须响亮携带，避免静默永久丢失。
fn proposals_segment_missing_warning() -> Value {
    serde_json::json!({
        "code": "proposalsSegmentMissing",
        "kind": "containerIntegrity",
        "severity": "warning",
        "blocking": false,
        "containerEntry": "proposals.json",
        "message": "容器缺少 proposals.json 条目，但 history.dag 仍含未合并提案分支；原提案段已丢失且无法恢复，当前 pending 提案为空。",
        "hint": "如需挽救原提案请从备份/原容器恢复 proposals.json 后重开；继续保存会把当前无提案状态写回容器。",
    })
}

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
        proposals_segment_missing,
        missing_audio_assets,
        created,
        sample,
        ephemeral_sample_copy,
        migration,
        load_notes,
        preset_warnings,
        captured_open_presets,
    } = request;
    let mut temp_sample_guard = if ephemeral_sample_copy && created.is_some() && !already_open {
        Some(TempSampleCopyGuard::new(path.clone()))
    } else {
        None
    };
    let asset_count = assets.len();
    let embedded_count = embedded_presets.len();
    let history_commits = history.as_ref().map_or(0, |graph| graph.commit_count());
    if already_open {
        let load_notes = domain
            .active
            .as_ref()
            .map_or_else(Vec::new, |active| active.load_notes.clone());
        let preflight = domain.active.as_ref().map_or(Value::Null, |active| {
            embed_samples::preflight_assets(&active.project, &path, &active.assets)
        });
        let audio_missing_json = domain.active.as_ref().map_or_else(Vec::new, |active| {
            let missing: Vec<_> = store::missing_audio_assets(&active.project, &active.assets)
                .into_iter()
                .collect();
            store::missing_audio_assets_json(&active.project, &missing)
        });
        let (missing_audio_assets_json, preflight_warnings) =
            open_missing_disclosures(&preflight, audio_missing_json);
        let missing_audio_assets_count = missing_audio_assets_json.len();
        let mut warnings = load_warning_values(&load_notes);
        warnings.extend(preflight_warnings);
        if domain
            .active
            .as_ref()
            .is_some_and(|active| active.proposals_segment_missing)
        {
            warnings.push(proposals_segment_missing_warning());
        }
        // T-FIX-2020739：工程目录下的原子落盘临时文件残留响亮披露。
        let orphan_temps = store::orphan_temp_files_in(&store::parent_dir(&path));
        warnings.extend(orphan_temps.iter().map(store::OrphanTempFile::warning_json));
        warnings.extend(preset_warnings);
        if let Some(project) = domain.active_project() {
            warnings.extend(dangling_bound_device_warnings(project));
        }
        let mut summary = domain.active_project().map_or(Value::Null, project_summary);
        if let Some(obj) = summary.as_object_mut()
            && let Some(non_master) = obj.get("nonMasterTrackCount").cloned()
        {
            obj.insert("trackCount".to_owned(), non_master);
        }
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
            "dirty": domain.is_dirty(),
            "pendingProposals": pending_disclosure_value(domain, PendingDisclosure::NoSave),
            "warnings": warnings,
            "preflight": preflight,
        });
        if let Some(sample) = sample {
            data["sample"] = Value::from(sample);
        }
        if !orphan_temps.is_empty() {
            data["orphanTempFiles"] = Value::Array(
                orphan_temps
                    .iter()
                    .map(store::OrphanTempFile::to_json)
                    .collect(),
            );
        }
        attach_pending_renders(&mut data, domain, RenderDisclosure::Open, true);
        return Ok(ToolResponse::success(data));
    }
    if created.is_some() && path.exists() {
        return Err(
            fault_json!(conflict, format!("工程在新建落盘前已出现, 拒绝覆盖: {}", path.display()), "reason": "projectAlreadyExists",
                "path": path.display().to_string(),),
        );
    }
    // T-FIX-2020552（ISS-MY9U25GI-42FE02）：先拿建议锁再落盘新建工程。
    // 旧顺序先写文件后拿锁，锁被目录/符号链接占住时 create 报错却把
    // 可打开的孤儿 .yeban 留在磁盘上；先拿锁可让锁/IO 失败发生在写文件前，
    // 不会产生任何需要人工清理的孤儿工程。
    let lock = store::lock(&path, lock_mode(read_only))?;
    if let Some(seed) = created.as_ref() {
        if path.exists() {
            return Err(
                fault_json!(conflict, format!("工程在新建落盘前已出现, 拒绝覆盖: {}", path.display()), "reason": "projectAlreadyExists",
                "path": path.display().to_string(),),
            );
        }
        store::write_project_atomic(&path, &seed.bytes)?;
    }
    let took_over_stale_lock = lock.took_over_stale_lock();
    let lock_wait_ms = lock.waited_ms();
    let lock_wait_steps = lock.waited_steps();
    domain.reset_history(SessionSeed {
        path: path.clone(),
        path_is_save_target: true,
        read_only,
        project: *project,
        digest: digest.clone(),
        lock: Some(lock),
        history: history.map(|graph| *graph),
        assets,
        proposals,
        ephemeral_sample_copy,
        load_notes: load_notes.clone(),
        proposals_segment_missing,
    })?;
    if let Some(guard) = temp_sample_guard.as_mut() {
        guard.disarm();
    }
    domain.set_embedded_presets(&embedded_presets)?;
    domain.captured_open_presets = captured_open_presets.into_iter().collect();
    let seed_summary = created.as_ref().map(|seed| seed.summary.clone());
    let preflight = domain.active.as_ref().map_or(Value::Null, |active| {
        embed_samples::preflight_assets(&active.project, &path, &active.assets)
    });
    let audio_missing_json = domain.active.as_ref().map_or_else(Vec::new, |active| {
        store::missing_audio_assets_json(&active.project, &missing_audio_assets)
    });
    let (missing_audio_assets_json, preflight_warnings) =
        open_missing_disclosures(&preflight, audio_missing_json);
    let missing_audio_assets_count = missing_audio_assets_json.len();
    let mut warnings = load_warning_values(&load_notes);
    warnings.extend(preflight_warnings);
    if proposals_segment_missing {
        warnings.push(proposals_segment_missing_warning());
    }
    // T-FIX-2020739：工程目录下的原子落盘临时文件残留响亮披露（先前
    // 进程在渲染/保存写盘窗口被杀的遗留；只披露不删除，新鲜残留可能
    // 属于另一个活进程）。
    let orphan_temps = store::orphan_temp_files_in(&store::parent_dir(&path));
    warnings.extend(orphan_temps.iter().map(store::OrphanTempFile::warning_json));
    warnings.extend(preset_warnings);
    if let Some(project) = domain.active_project() {
        warnings.extend(dangling_bound_device_warnings(project));
    }
    let mut data = serde_json::json!({
        "opened": true,
        "alreadyOpen": false,
        "created": created.is_some(),
        "path": path.display().to_string(),
        "readOnly": read_only,
        "lockMode": lock_mode(read_only).as_str(),
        "locked": true,
        "advisoryLock": true,
        "tookOverStaleLock": took_over_stale_lock,
        "lockWaitMs": lock_wait_ms,
        "lockWaitSteps": lock_wait_steps,
        "lockFile": store::lock_path(&path).display().to_string(),
        "bytes": bytes,
        "format": store::DOCUMENT_FORMAT,
        "historyRestored": history_commits > 0,
        "historyCommits": domain.commit_count(),
        "assets": domain.asset_count(),
        "embeddedPresets": embedded_count,
        "missingAudioAssets": missing_audio_assets_json,
        "missingAudioAssetCount": missing_audio_assets_count,
        "projectDigest": digest,
        "project": domain.active_project().map_or(Value::Null, |project| {
            let mut summary = project_summary(project);
            summary["trackCount"] = summary["nonMasterTrackCount"].clone();
            summary
        }),
        "seed": seed_summary.unwrap_or(Value::Null),
        "dirty": domain.is_dirty(),
        "pendingProposals": pending_disclosure_value(domain, PendingDisclosure::NoSave),
        "warnings": warnings,
        "preflight": preflight,
    });
    if let Some(sample) = sample {
        data["sample"] = Value::from(sample);
        if let Some(active) = domain.active_project() {
            let empty_tracks: Vec<Value> = active
                .tracks
                .iter()
                .filter(|(id, track)| **id != active.master_bus_track_id && track.clips.is_empty())
                .map(|(_, track)| Value::from(track.name.clone()))
                .collect();
            data["emptyTrackCount"] = Value::from(empty_tracks.len());
            data["emptyTrackNames"] = Value::Array(empty_tracks);
        }
    }
    if ephemeral_sample_copy {
        data["ephemeralSampleCopy"] = Value::from(true);
        data["tempCopyCleanup"] = Value::from("yeban_close_project");
    }
    if let Some(active) = domain.active.as_ref() {
        // T-FIX-2020297：preflight 只读借用资产池，不再克隆整个 CAS 池
        // （92MB 工程打开时这份克隆与池本体双份驻留，峰值翻倍）。
        let correction_devices: Vec<Value> = active
            .project
            .tracks
            .values()
            .flat_map(|track| {
                track.devices.iter().filter_map(move |device| {
                    if active.project.is_correction_device(device.id, &device.name) {
                        Some(serde_json::json!({
                            "trackId": track.id.to_canonical_string(),
                            "trackName": track.name,
                            "deviceId": device.id.to_canonical_string(),
                            "deviceName": device.name,
                            "enabled": !device.bypassed,
                        }))
                    } else {
                        None
                    }
                })
            })
            .collect();
        if !correction_devices.is_empty() {
            data["correctionDevices"] = Value::Array(correction_devices);
        }
    }
    if let Some(report) = migration {
        data["migration"] = serde_json::json!({
            "applied": report.migrated,
            "steps": report.steps,
            "note": "已在内存中完成 Aux->Aux 路由边迁移；如需持久化请调用 yeban_save_project",
        });
    }
    if !orphan_temps.is_empty() {
        data["orphanTempFiles"] = Value::Array(
            orphan_temps
                .iter()
                .map(store::OrphanTempFile::to_json)
                .collect(),
        );
    }
    attach_pending_renders(&mut data, domain, RenderDisclosure::Open, true);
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EmbeddedPresetReceipt {
    /// 写进容器的内嵌用户预制数。
    count: usize,
    /// 内嵌用户预制的字节总数。
    bytes: usize,
    /// 本次保存是否带出用户预制。
    included: bool,
}

/// `yeban_save_project` 的施加。8 个参数与两处调用点均直传 `Plan::Save` 的字段；
/// 拆包会多一层无收益的转发，故此处保留原签名。
#[allow(clippy::too_many_arguments)]
fn apply_save(
    domain: &mut Domain,
    path: &Path,
    bytes: &[u8],
    bytes_len: usize,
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
    let frozen_tracks = domain
        .active_project()
        .map(frozen_tracks_value)
        .unwrap_or_default();
    let missing_samples = missing_samples_value(&embeds.samples.missing);
    let sampler_warnings = embeds.samples.warnings.clone();
    let save_as = embeds.save_as;
    if !force && let Some(active) = domain.active.as_ref() {
        // Re-check at apply time against the source file (still
        // `active.path` before a save-as switch), closing the plan/apply
        // window for both in-place saves and save-as forks.
        let source = active.path.clone();
        check_disk_unchanged(active, &source)?;
    }
    if !force && !changed && !save_as {
        let mut data = serde_json::json!({
            "saved": false,
            "skipped": true,
            "reason": domain.locale().render(Msg::SaveSkippedReason, &[]),
            "path": path.display().to_string(),
            "bytes": bytes_len,
            "format": store::DOCUMENT_FORMAT,
            "projectDigest": digest,
            "embeddedPresets": embedded_presets,
            "missingSamples": missing_samples.clone(),
            "durabilityWarning": null,
            "frozenTrackCount": frozen_tracks.len(),
            "frozenTracks": frozen_tracks,
        });
        if let Some(pending) = pending_proposals_value(domain, PendingDisclosure::SaveSkipped) {
            data["pendingProposals"] = pending;
        }
        let mut save_warnings = sampler_warnings.clone();
        if domain
            .active
            .as_ref()
            .is_some_and(|active| active.proposals_segment_missing)
        {
            save_warnings.push(proposals_segment_missing_warning());
        }
        if !save_warnings.is_empty() {
            data["warnings"] = Value::Array(save_warnings);
        }
        attach_pending_renders(&mut data, domain, RenderDisclosure::Save, false);
        return Ok(ToolResponse::success(data));
    }
    if save_as {
        store::ensure_save_parent(path)?;
    }
    let new_lock = if save_as {
        if path.symlink_metadata().is_ok() {
            return Err(
                fault_json!(conflict, format!("另存为的目标在落盘前已出现, 拒绝覆盖: {}", path.display()), "reason": "saveAsTargetExists",
                    "path": path.display().to_string(),),
            );
        }
        Some(store::lock(path, store::LockMode::ExclusiveWrite)?)
    } else {
        None
    };
    let durability = store::write_project_atomic_with_durability(path, bytes)?;
    let saved_open_proposal_ids = domain.open_proposal_id_set();
    let mut retired_temp_copy = None;
    if let Some(active) = domain.active.as_mut() {
        if save_as {
            if active.ephemeral_sample_copy {
                retired_temp_copy = Some(active.path.clone());
                active.ephemeral_sample_copy = false;
            }
            active.path = path.to_path_buf();
            active.path_is_save_target = true;
            active.read_only = false;
            active.lock = new_lock;
        }
        active.saved_digest.clone_from(&digest);
        active
            .saved_proposals_digest
            .clone_from(&embeds.proposals_digest);
        active.saved_open_proposal_ids = saved_open_proposal_ids;
        active.assets_dirty = false;
        active.project.embedded_samples = embeds.samples.map;
        *active.cached_digest.borrow_mut() = Some(digest.clone());
        active.last_saved_bytes = Some(bytes.len());
        active.disk_fingerprint = disk_fingerprint(path);
        let mut assets_changed = false;
        for (hash, data) in embeds.samples.added {
            active.verified_asset_hashes.insert(hash.clone());
            Arc::make_mut(&mut active.assets).insert(hash, data);
            assets_changed = true;
        }
        for hash in embeds.samples.pruned {
            active.verified_asset_hashes.remove(&hash);
            if Arc::make_mut(&mut active.assets).remove(&hash).is_some() {
                assets_changed = true;
            }
        }
        if assets_changed {
            domain.asset_generation = domain.asset_generation.saturating_add(1);
        }
    }
    domain.save_revision = domain.save_revision.saturating_add(1);
    let mut data = serde_json::json!({
        "saved": true,
        "skipped": false,
        "atomic": true,
        "format": store::DOCUMENT_FORMAT,
        "path": path.display().to_string(),
        "bytes": bytes.len(),
        "assets": domain.asset_count(),
        "historyCommits": domain.commit_count(),
        "projectDigest": digest,
        "forced": force,
        "embeddedPresets": embedded_presets,
        "missingSamples": missing_samples,
        "durabilityWarning": durability.warning(),
        "frozenTrackCount": frozen_tracks.len(),
        "frozenTracks": frozen_tracks,
    });
    if let Some(pending) = pending_proposals_value(domain, PendingDisclosure::Saved) {
        data["pendingProposals"] = pending;
    }
    let mut save_warnings = sampler_warnings;
    if domain
        .active
        .as_ref()
        .is_some_and(|active| active.proposals_segment_missing)
    {
        save_warnings.push(proposals_segment_missing_warning());
    }
    if !save_warnings.is_empty() {
        data["warnings"] = Value::Array(save_warnings);
    }
    attach_pending_renders(&mut data, domain, RenderDisclosure::Save, false);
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
/// 各 `scope` 的快照**不捕获**内容（回执逐项披露，不把“整轨快照”误当成完整工程副本）。
#[must_use]
pub fn preset_snapshot_omissions(
    scope: yeban_model::preset::PresetScope,
) -> &'static [&'static str] {
    match scope {
        yeban_model::preset::PresetScope::Track => &[
            "trackColor",
            "automationLanes",
            "clipPlacements",
            "folderId",
        ],
        yeban_model::preset::PresetScope::Instrument => &[],
    }
}

/// `yeban_save_preset` 的施加：把 `plan` 里已校验的预制写进用户库。
fn apply_save_preset(
    project: Option<&YebanProjectV1>,
    preset: &Preset,
    path: &Path,
    overwritten: bool,
    track_id: &EntityId,
) -> Result<ToolResponse, Fault> {
    preset::write_user_preset_file(path, preset)?;
    let scope = if preset.scope == yeban_model::preset::PresetScope::Track {
        "track"
    } else {
        "instrument"
    };
    let omissions = preset_snapshot_omissions(preset.scope);
    let mut warnings = Vec::new();
    if preset.scope == yeban_model::preset::PresetScope::Track {
        let mut present_omitted: Vec<String> = Vec::new();
        if let Some(track) = project.and_then(|p| p.track(track_id).ok()) {
            if track.color.is_some() {
                present_omitted.push("trackColor".to_owned());
            }
            if !track.automation_lanes.is_empty() {
                present_omitted.push(format!("automationLanes({})", track.automation_lanes.len()));
            }
            if !track.clips.is_empty() {
                present_omitted.push(format!("clipPlacements({})", track.clips.len()));
            }
            if track.folder_id.is_some() {
                present_omitted.push("folderId".to_owned());
            }
        }
        if !present_omitted.is_empty() {
            warnings.push(serde_json::json!({
                "code": "presetFieldsOmitted",
                "severity": "warning",
                "blocking": false,
                "trackId": track_id.to_canonical_string(),
                "omittedFields": present_omitted,
                "message": format!(
                    "track preset snapshot omitted non-empty track state: {}",
                    present_omitted.join(", ")
                ),
            }));
        }
    }
    Ok(ToolResponse::success(serde_json::json!({
        "saved": true,
        "id": preset.id,
        "name": preset.name,
        "instrument": preset.instrument,
        "scope": scope,
        "path": path.display().to_string(),
        "overwritten": overwritten,
        "trackId": track_id.to_canonical_string(),
        "notCaptured": omissions,
        "warnings": warnings,
        "note": if omissions.is_empty() {
            "已写用户预制库；不改工程。要进工程包须保存工程（导出缺省带出用户预制）。".to_owned()
        } else {
            format!(
                "已写用户预制库；不改工程。scope=track 是处理/混音快照（设备链、发送、推子、声像、静音/独奏、宏），未捕获 {}；需要这些内容请另存工程或模板。",
                omissions.join(" / ")
            )
        },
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
    // T-78：dirty 是关闭**开始时**的真值（saveFirst 保存后恒为 false，
    // 那样回执就分不清「本来干净」与「脏但已落盘」）。
    let dirty_before_close = domain.is_dirty();
    let mut saved = false;
    let mut save_skipped = false;
    if let Some(Plan::Save {
        path: save_path,
        bytes,
        digest,
        force,
        bytes_len,
        changed,
        embedded,
        embedded_preset_count,
        embedded_preset_bytes,
        include_user_presets,
        proposals_digest,
        ..
    }) = save.map(|boxed| *boxed)
    {
        if changed {
            apply_save(
                domain,
                &save_path,
                &bytes,
                bytes_len,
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
        } else {
            // 零编辑关闭：内存状态与磁盘一致，跳过整包重写（不刷新 mtime / 摘要）。
            save_skipped = true;
        }
    }
    // T-78：释放会话前捕获 pending 真值——关闭回执必须能区分
    // 「pending 已落盘保留」与「pending 未保存丢失」，释放后就无从得知。
    let pending_context = if saved {
        PendingDisclosure::Saved
    } else if save_skipped {
        PendingDisclosure::SaveSkipped
    } else {
        PendingDisclosure::NoSave
    };
    let mut pending = pending_disclosure_value(domain, pending_context);
    let discard_facts = if save_first {
        None
    } else {
        Some(close_discard_facts(domain))
    };
    if let Some(facts) = &discard_facts {
        // T-FIX-2020710: the note must account for restored proposals
        // (saved, then merged/rejected unsaved) too — claiming only
        // "0 preserved" hid that reopening resurrects them.
        let locale = domain.locale();
        let preserved = facts.preserved_count.to_string();
        let mut note = if facts.discarded_ids.is_empty() {
            locale.render(Msg::ClosePendingNoneDiscarded, &[&preserved])
        } else {
            let discarded = facts.discarded_ids.len().to_string();
            locale.render(Msg::ClosePendingDiscarded, &[&discarded, &preserved])
        };
        if !facts.restored_ids.is_empty() {
            let restored = facts.restored_ids.len().to_string();
            note.push_str(&locale.render(Msg::ClosePendingRestored, &[&restored]));
        }
        pending["note"] = Value::from(note);
    }
    let discard_warning = discarded_dirty.then(|| discard_warning_text(domain, false));
    let ephemeral_sample_copy = domain.is_ephemeral_sample_copy();
    let was_read_only = domain.is_read_only();
    let lock_file = domain.lock_path().map(|lock| lock.display().to_string());
    let frozen_tracks = domain
        .active_project()
        .map(frozen_tracks_value)
        .unwrap_or_default();
    let closed = domain.release();
    let released = closed.is_some();
    let released_lock = closed.is_some_and(|(_, lock)| lock);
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
        "saveSkipped": save_skipped,
        "releasedLock": released_lock && !was_read_only,
        "releasedLockFile": lock_file,
        "commitCount": domain.commit_count(),
        "historyReleased": released,
        "frozenTrackCount": frozen_tracks.len(),
        "frozenTracks": frozen_tracks,
        "dirty": dirty_before_close,
        "pendingProposals": pending,
    });
    if let Some(facts) = &discard_facts {
        let discarded_ids: Vec<Value> = facts
            .discarded_ids
            .iter()
            .take(MAX_DISCLOSED_PROPOSALS)
            .map(|id| Value::from(id.to_canonical_string()))
            .collect();
        data["discardedPendingCount"] = Value::from(facts.discarded_ids.len());
        data["discardedProposalIds"] = Value::Array(discarded_ids);
        data["discardedProposalIdsTruncated"] =
            Value::from(facts.discarded_ids.len() > MAX_DISCLOSED_PROPOSALS);
        data["preservedPendingCount"] = Value::from(facts.preserved_count);
        data["restoredPendingCount"] = Value::from(facts.restored_ids.len());
        data["restoredProposalIds"] = Value::Array(bounded_proposal_ids(
            &facts.restored_ids,
            MAX_DISCLOSED_PROPOSALS,
        ));
        data["restoredProposalIdsTruncated"] =
            Value::from(facts.restored_ids.len() > MAX_DISCLOSED_PROPOSALS);
        data["omittedRestoredProposalIdCount"] = Value::from(
            facts
                .restored_ids
                .len()
                .saturating_sub(MAX_DISCLOSED_PROPOSALS),
        );
    }
    if ephemeral_sample_copy {
        data["ephemeralSampleCopy"] = Value::from(true);
        data["tempCopyRemoved"] = Value::from(temp_copy_removed);
        if let Some(error) = temp_copy_cleanup_error {
            data["tempCopyCleanupError"] = Value::from(error);
        }
    }
    if discarded_dirty {
        data["discardedUnsavedEdits"] = Value::from(true);
        data["warning"] =
            Value::from(discard_warning.expect("discarded_dirty 时已在释放前生成警告文案"));
    }
    attach_pending_renders(&mut data, domain, RenderDisclosure::Close, true);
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
            let _ = remove_ephemeral_sample_copy(&path);
        }
    }
}

/// 删除 sample-only 临时副本及其 `.lock`；`NotFound` 视为已清理。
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
/// 待合并的提案**须** `yeban_save_project` 才持久化（未合并提案随保存落盘、
/// 重开恢复，无需先合并；T-FIX-2016143 / T-FIX-2016915）。文案走 locale 目录
/// （T-FIX-2020768）。
fn next_step_to_merge(locale: Locale, proposal_id: EntityId) -> Value {
    serde_json::json!({
        "action": locale.render(Msg::ProposalPersistenceHint, &[]),
        "tool": "yeban_merge_proposal",
        "proposalId": proposal_id.to_canonical_string(),
        "saveTool": "yeban_save_project",
    })
}

/// 改动已落 main 时的 `nextStep`：建议渲染试听（落盘另调 `yeban_save_project`）。
fn next_step_after_landed() -> Value {
    serde_json::json!({
        "tool": "yeban_render_master",
    })
}

/// `dryRun` 预览的 `nextStep`：预览没有提案（`proposalId` 尚不存在），只能给合并工具、
fn next_step_for_preview(locale: Locale, auto_merge: bool) -> Value {
    if auto_merge {
        serde_json::json!({
            "tool": "yeban_render_master",
        })
    } else {
        serde_json::json!({
            "action": locale.render(Msg::NextStepDryRunPreview, &[]),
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
    preset_source: &Option<Value>,
) -> Result<ToolResponse, Fault> {
    if domain.active_project().is_none() {
        return Err(no_active_project());
    }
    let history_pruned_before = domain.graph().pruned_total();
    let open_count = domain.open_proposals().len();
    if open_count >= MAX_OPEN_PROPOSALS {
        return Err(fault_json!(
            conflict,
            format!(
                "未合并提案已达上限 {MAX_OPEN_PROPOSALS}（当前 {open_count} 个），拒绝新建提案；先合并或拒绝既有提案"
            ),
            "reason": "tooManyOpenProposals",
            "openCount": open_count,
            "limit": MAX_OPEN_PROPOSALS,
            "hint": "用 yeban_list_proposals 查看未合并提案，yeban_merge_proposal 合并或 yeban_reject_proposal 拒绝后再建"
        ));
    }
    let now_ms = domain.now_ms();
    let proposal_id = EntityId::new();
    let branch = format!(
        "{PROPOSAL_BRANCH_PREFIX}{}",
        proposal_id.to_canonical_string()
    );
    let will_create = section_build::summarize_ops(&draft.ops);
    let is_notes = draft.kind == "notes";
    let mut created_track_ids = Vec::new();
    if is_notes {
        walk_ops(&draft.ops, &mut |op| {
            if let Op::AddTrack { track, .. } = op {
                created_track_ids.push(Value::String(track.id.to_canonical_string()));
            }
        });
    }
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
    // `CommitGraph::append` 会把 active_branch 切到提案分支；提案不在撤销栈里，
    // 这里立刻归位到撤销会话的活跃分支，避免保存后重开沿提案分支执行 undo。
    domain.restore_active_branch();
    let record = Proposal {
        id: proposal_id,
        branch: branch.clone(),
        kind: draft.kind,
        title: draft.title.clone(),
        description: draft.description.clone(),
        status: ProposalStatus::Open,
        base_commit: draft.base_commit,
        base_undone: draft.base_undone,
        head_commit,
        merge_commit: None,
        ops: stamped,
        created_at: now_ms,
        created_seq: domain.next_proposal_created_seq(),
        resolved_at: None,
        resolution: None,
        base_device_chains: domain
            .active_project()
            .map(proposal::capture_device_chains)
            .unwrap_or_default(),
        base_routing_edges: domain
            .active_project()
            .map(proposal::capture_routing_edges)
            .unwrap_or_default(),
        base_clip_note_ids: domain
            .active_project()
            .map(proposal::capture_clip_note_ids)
            .unwrap_or_default(),
        base_transform_clip_ids: draft.base_transform_clip_ids.clone(),
    };
    let wire_projection = if include_ops {
        record.detail()
    } else {
        record.summary()
    };
    domain.proposals.insert(proposal_id, record);
    let proposal_id_text = proposal_id.to_canonical_string();
    let sibling_conflicts = if auto_merge {
        Vec::new()
    } else {
        proposal_sibling_conflicts(domain, proposal_id)
    };
    let mut receipt_warnings = warnings.to_vec();
    if !sibling_conflicts.is_empty() {
        receipt_warnings.push(sibling_conflict_warning(
            &sibling_conflicts,
            Some(&proposal_id_text),
            &domain
                .locale()
                .render(Msg::PendingSiblingNewConflictHint, &[]),
        ));
    }
    let pending_proposal = pending_write_disclosure(domain, &sibling_conflicts);
    if sibling_conflicts.is_empty()
        && pending_proposal["conflictProposalIds"]
            .as_array()
            .is_some_and(|ids| !ids.is_empty())
    {
        let ids: Vec<String> = pending_proposal["conflictProposalIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        receipt_warnings.push(sibling_conflict_warning(
            &ids,
            None,
            &domain
                .locale()
                .render(Msg::PendingSiblingExistingMainConflictHint, &[]),
        ));
    }

    let project_digest = domain
        .project_digest_reusing_clip_cache()
        .ok_or_else(no_active_project)?;
    let unwired = draft_unwired(&wire_projection);
    let inserted_device_ids: Vec<String> = draft
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::InsertDevice { device, .. } => Some(device.id.to_canonical_string()),
            _ => None,
        })
        .collect();
    let mut data = serde_json::json!({
        // T-FIX-2020517: top-level id so scalar-fact surfaces
        // (structuredContent / content text) name the pending proposal
        // without digging into `proposal` / `nextStep`.
        "proposalId": proposal_id.to_canonical_string(),
        // T-FIX-2020975: a pure disconnectRouting batch creates nothing;
        // `proposalCreated` carries the proposal-creation fact instead.
        "created": !ops_are_pure_routing_disconnect(&draft.ops),
        "proposalCreated": true,
        "projectUnchanged": true,
        "pendingMerge": true,
        "mergeTool": "yeban_merge_proposal",
        "projectDigest": project_digest,
        "unwired": unwired,
        "willCreate": will_create,
        "warnings": Value::Array(receipt_warnings.clone()),
        "proposal": wire_projection,
        "pendingProposals": pending_proposal,
        "resolvedIds": resolved_ids.clone(),
        "nextStep": next_step_to_merge(domain.locale(), proposal_id),
    });
    if let Some(source) = preset_source
        && let Some(object) = data.as_object_mut()
    {
        object.insert("presetSource".to_owned(), source.clone());
    }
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
    if let Some(object) = data.as_object_mut() {
        insert_bounded_resolved_params(object, param_echoes);
        if let Some(receipt) = clip_receipt
            && let Some(receipt) = receipt.as_object()
        {
            for (key, value) in receipt {
                object.insert(key.clone(), value.clone());
            }
        }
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
        if let Some(sources) = sound_sources {
            object.insert("soundSources".to_owned(), sources.clone());
        }
        insert_removed_routing_edges(object, draft.ops.iter());
    }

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
        let (_, conflicted_after_merge) = remaining_pending_value(domain);
        if !conflicted_after_merge.is_empty()
            && !receipt_warnings.iter().any(|warning| {
                warning.get("code").and_then(Value::as_str) == Some("siblingProposalConflict")
            })
        {
            receipt_warnings.push(sibling_conflict_warning(
                &conflicted_after_merge,
                None,
                &domain
                    .locale()
                    .render(Msg::PendingSiblingMainlineEditConflictHint, &[]),
            ));
        }
        let pending_after_merge = pending_write_disclosure(domain, &[]);
        if let Some(object) = data.as_object_mut() {
            object.insert("pendingMerge".to_owned(), Value::from(false));
            object.insert("pendingProposals".to_owned(), pending_after_merge);
            if !receipt_warnings.is_empty() {
                object.insert(
                    "warnings".to_owned(),
                    Value::Array(receipt_warnings.clone()),
                );
            }
            object.insert("autoMerged".to_owned(), Value::from(true));
            object.insert(
                "mergeTool".to_owned(),
                Value::from("applied-in-process:autoMerge"),
            );
            object.insert("projectUnchanged".to_owned(), Value::from(false));
            let orphan_clip_ids: Vec<String> = object
                .get("warnings")
                .and_then(Value::as_array)
                .map(|ws| {
                    ws.iter()
                        .filter(|w| {
                            w.get("code").and_then(Value::as_str) == Some("orphanClipCreated")
                        })
                        .filter_map(|w| w.get("clipId").and_then(Value::as_str).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let next_step = match orphan_clip_ids.first() {
                Some(first_clip_id) => {
                    let action = if orphan_clip_ids.len() == 1 {
                        format!(
                            "orphan clip {first_clip_id} created with no placement (will render silence); place it on a track first"
                        )
                    } else {
                        format!(
                            "{} orphan clips created with no placement (will render silence); place them on tracks first: {}",
                            orphan_clip_ids.len(),
                            orphan_clip_ids.join(", ")
                        )
                    };
                    serde_json::json!({
                        "tool": "yeban_edit_notes",
                        "action": action,
                        "arguments": {
                            "clipId": first_clip_id,
                            "ops": [],
                            "placement": {
                                "kind": "add",
                                "trackId": "<replace>",
                                "startTick": 0
                            }
                        },
                        "needsReplacement": true,
                        "placeholders": ["placement.trackId"],
                        "orphanClipIds": orphan_clip_ids,
                    })
                }
                None => next_step_after_landed(),
            };
            object.insert("nextStep".to_owned(), next_step);
            object.insert("merge".to_owned(), merged_data);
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
    if let Some(load) = sfz_load {
        let digest = load.digest.clone();
        let base_dir = sfz_base_dir(&load.path);
        register_sfz_load(domain, load);
        if let Some(registered) = domain.sfz_instrument_by_digest(&digest, &base_dir)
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
    if let Some(warning) = history_prune_receipt_warning(history_pruned_before, domain)
        && let Some(object) = data.as_object_mut()
    {
        let mut warnings = object
            .get("warnings")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        warnings.push(warning);
        object.insert("warnings".to_owned(), Value::Array(warnings));
    }
    Ok(ToolResponse::success(data))
}

/// [ADR-0029] D4：autoMerge 第二步失败时，在既有结构化错误上**如实追加**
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
/// 响应体积必须有界（ISS-MXWPTMXX-C3F79D）：`knownParams` 是 300+ 名的全量列表，
/// 逐条内嵌会让 1000 个未知参数膨胀到十几 MB。这里只在首条 warning 附带
/// `knownParams`，并最多逐条展开 32 条（其余用一条汇总条目如实报 count）。
fn effect_param_warnings(ops: &[Op]) -> Vec<Value> {
    const MAX_EXPANDED_WARNINGS: usize = 32;
    let mut warnings = Vec::new();
    let mut omitted = 0_u64;
    let mut first = true;
    walk_ops(ops, &mut |op| {
        let Op::InsertDevice { device, .. } = op else {
            return;
        };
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
            if warnings.len() >= MAX_EXPANDED_WARNINGS {
                omitted = omitted.saturating_add(1);
                continue;
            }
            let hint = if first {
                "引擎不认这个拼写: 参数会被存储但不生效; 读回见 yeban_query_engine_state 的 tracks[].inserts[].unrecognisedParams; 可用的拼写逐字见本条的 knownParams"
            } else {
                "引擎不认这个拼写: 参数会被存储但不生效; 可用的拼写逐字见同批首条 warning 的 knownParams"
            };
            let mut warning = serde_json::json!({
                "code": "unrecognisedEffectParam",
                "deviceName": device.name,
                "paramName": param.name,
                "hint": hint,
            });
            if first {
                warning["knownParams"] = Value::Array(
                    crate::effect_params::recognised_names()
                        .into_iter()
                        .map(Value::from)
                        .collect(),
                );
                first = false;
            }
            warnings.push(warning);
        }
    });
    if omitted > 0 {
        warnings.push(serde_json::json!({
            "code": "unrecognisedEffectParam",
            "count": omitted,
            "hint": format!(
                "另有 {omitted} 个未识别的效果器参数未逐条展开（响应体积有上限）；它们仍会被存储但不生效，请修正拼写后重试"
            ),
        }));
    }
    warnings
}

/// 同一设备上互相覆盖的兄弟参数（例如 `conv_ir_preset` 选内置空间 IR 时其余卷积 IR 参数不参与合成，
/// `reverb_decay_s` 非零时 `reverb_size` 被 T60 覆盖）。提案响应必须披露胜出者与被忽略项。
fn effect_param_shadow_warnings(ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::InsertDevice { device, .. } = op else {
            return;
        };
        if matches!(
            device.kind,
            DeviceKind::InternalInstrument | DeviceKind::ExternalInstrument
        ) {
            return;
        }
        let mut conv_preset = 0.0_f32;
        let mut conv_ignored: Vec<String> = Vec::new();
        let mut reverb_decay = 0.0_f32;
        let mut reverb_has_size = false;
        for param in &device.params {
            match param.name.to_ascii_lowercase().as_str() {
                "conv_ir_preset" => conv_preset = param.value,
                "conv_ir_decay_s"
                | "conv_ir_decay"
                | "conv_ir_seed"
                | "conv_ir_stereo"
                | "conv_ir_len_s"
                | "conv_ir_len"
                | "conv_ir_lowpass_hz"
                | "conv_ir_lp_hz"
                | "conv_lp_hz"
                | "conv_ir_highpass_hz"
                | "conv_ir_hp_hz"
                | "conv_hp_hz"
                | "conv_ir_predelay_s" => {
                    conv_ignored.push(param.name.clone());
                }
                "reverb_size" => reverb_has_size = true,
                "reverb_decay_s" | "reverb_decay" => reverb_decay = param.value,
                _ => {}
            }
        }
        if conv_preset.is_finite() && conv_preset.round() >= 1.0 && !conv_ignored.is_empty() {
            warnings.push(serde_json::json!({
                "code": "effectParamShadowed",
                "deviceId": device.id.to_canonical_string(),
                "deviceName": device.name,
                "winningParam": "conv_ir_preset",
                "ignoredParams": conv_ignored,
                "hint": "conv_ir_preset 1..=5 会直接选用内置空间 IR，其余 conv_ir_* 合成参数（decay/seed/stereo/len/lowpass/highpass/predelay）不再参与合成；请二选一，不要同时给",
            }));
        }
        if reverb_has_size && reverb_decay.is_finite() && reverb_decay > 0.0 {
            warnings.push(serde_json::json!({
                "code": "effectParamShadowed",
                "deviceId": device.id.to_canonical_string(),
                "deviceName": device.name,
                "winningParam": "reverb_decay_s",
                "ignoredParams": ["reverb_size"],
                "hint": "reverb_decay_s > 0 时混响衰减由 T60 覆盖，reverb_size 的旧公式不再生效；请二选一",
            }));
        }
    });
    warnings
}

/// T-FIX-746：乐器设备里**引擎不认**的参数名。
fn instrument_param_warnings(ops: &[Op]) -> Vec<Value> {
    // 与 effect_param_warnings 同口径有界展开（ISS-MYA0TR9C-140570）：
    // 未知乐器参数再多也只逐条报 32 条，其余一条汇总带 count。
    const MAX_EXPANDED_WARNINGS: usize = 32;
    let mut warnings = Vec::new();
    let mut omitted = 0_u64;
    walk_ops(ops, &mut |op| {
        let Op::InsertDevice { device, .. } = op else {
            return;
        };
        if device.kind != DeviceKind::InternalInstrument {
            return;
        }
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
            if warnings.len() >= MAX_EXPANDED_WARNINGS {
                omitted = omitted.saturating_add(1);
                continue;
            }
            warnings.push(serde_json::json!({
                "code": "unrecognisedInstrumentParam",
                "deviceName": device.name,
                "paramName": name,
                "hint": "引擎不认这个乐器参数: 会被存储但不生效; 合法拼写见 drum_preset.rs 与 yeban-model/src/drums.rs",
            }));
        }
    });
    if omitted > 0 {
        warnings.push(serde_json::json!({
            "code": "unrecognisedInstrumentParam",
            "count": omitted,
            "hint": format!(
                "另有 {omitted} 个未识别的乐器参数未逐条展开（响应体积有上限）；它们仍会被存储但不生效，请修正拼写后重试"
            ),
        }));
    }
    warnings
}

/// 静默 inert 设备的响亮披露（ISS-MYA1Z1IE-8D6F4C / ISS-MYA0TQPC-14A41B）：
/// - `InternalEffect` 没有任何引擎认的参数时只是直通（名字是自由标签，
///   参数才武装效果器），命名 Reverb 也不会有混响；
/// - `InternalInstrument` 只在 MIDI 轨发声，落在 Audio/AuxReturn/Master
///   轨上插入与后续 `setParam` 都不会改变声音。
///
/// 旁通设备是调用方显式关闭，不报。
fn inert_device_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    fn instrument_on_non_midi(
        track: &yeban_model::TrackV3,
        device: &yeban_model::DeviceDefinition,
    ) -> Value {
        serde_json::json!({
            "code": "internalInstrumentOnNonMidiTrack",
            "trackId": track.id.to_canonical_string(),
            "track": track.name,
            "trackKind": format!("{:?}", track.kind),
            "deviceId": device.id.to_canonical_string(),
            "deviceName": device.name,
            "hint": "InternalInstrument 只在 MIDI 轨发声：这台乐器落在非 MIDI 轨上不会产生声音，改它的参数也不会；请把它插到 MIDI 轨，或改用 setTrackSampler 绑 MIDI 轨",
        })
    }
    walk_ops(ops, &mut |op| match op {
        Op::InsertDevice {
            track_id, device, ..
        } if !device.bypassed => {
            if device.kind == DeviceKind::InternalEffect
                && !device
                    .params
                    .iter()
                    .any(|param| crate::effect_params::recognise(&param.name).is_some())
            {
                warnings.push(serde_json::json!({
                    "code": "internalEffectNoArmingParams",
                    "trackId": track_id.to_canonical_string(),
                    "deviceId": device.id.to_canonical_string(),
                    "deviceName": device.name,
                    "hint": "InternalEffect 没有任何引擎认的参数：名字只是标签、参数才武装效果器，这台设备当前是直通、不会改变声音；请在 device.params 里写 eq_*/reverb_*/conv_* 等已识别参数名（见 yeban_list_instruments 的 effectParams）",
                }));
            }
            if device.kind == DeviceKind::InternalInstrument
                && let Some(track) = project.tracks.get(track_id)
                && track.kind != yeban_model::TrackKind::Midi
            {
                warnings.push(instrument_on_non_midi(track, device));
            }
        }
        Op::SetParam {
            target:
                yeban_model::AutomationTarget::DeviceParam {
                    track_id,
                    slot_index,
                    ..
                },
            ..
        } => {
            if let Some(track) = project.tracks.get(track_id)
                && track.kind != yeban_model::TrackKind::Midi
                && let Some(device) = track.devices.get(*slot_index)
                && !device.bypassed
                && device.kind == DeviceKind::InternalInstrument
            {
                warnings.push(instrument_on_non_midi(track, device));
            }
        }
        _ => {}
    });
    warnings
}
/// 本次提案的完整 `warnings[]`（`#175` 的未识别参数名 ＋ `#178` 的"设备落在静音轨上"）。
fn sampler_binding_warnings(
    project: &YebanProjectV1,
    project_path: Option<&Path>,
    ops: &[Op],
) -> Vec<Value> {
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
        let binding = some_or_return!(new_sampler.as_ref());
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
                "code": "samplerPathUnresolved",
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
                "code": "samplerSfzMissing",
                "reason": "sfz_missing",
                "detail": fault_message(&error),
            })),
            Ok(path) => match sfz::probe_samples(&path) {
                Err(error) => out.push(serde_json::json!({
                    "kind": "samplerBinding",
                    "trackId": track,
                    "binding": binding.path,
                    "sample": Value::Null,
                    "code": "samplerSfzMissing",
                    "reason": "sfz_missing",
                    "detail": fault_message(&error),
                })),
                Ok(probe) => {
                    for warning in probe.parser_warnings {
                        out.push(serde_json::json!({
                            "kind": "samplerBinding",
                            "trackId": track,
                            "binding": binding.path,
                            "code": "sfzParserWarning",
                            "reason": "sfz_parser_warning",
                            "detail": warning,
                            "display": warning,
                            "blocking": false,
                            "hint": "解析器对这份 SFZ 的某条声明做了降级/钳位；按 display 修正文件后重新绑定。⛔ 绑轨不会把解析器警告静默吞掉。",
                        }));
                    }
                    if probe.cc_census.silent_regions > 0 {
                        let has_matching_lane = project.tracks.get(track_id).is_some_and(|bound| {
                            bound.automation_lanes.keys().any(|target| {
                                matches!(
                                    target,
                                    yeban_model::AutomationTarget::MidiCc { controller, .. }
                                        if probe.cc_census.cc_numbers.contains(controller)
                                )
                            })
                        });
                        if !has_matching_lane {
                            out.push(serde_json::json!({
                                "kind": "samplerBinding",
                                "trackId": track,
                                "binding": binding.path,
                                "code": "sfzCcGatedSilence",
                                "reason": "sfz_cc_gated_silence",
                                "count": probe.cc_census.silent_regions,
                                "byGate": probe.cc_census.gate_silent_regions,
                                "byAmplitude": probe.cc_census.amplitude_silent_regions,
                                "ccNumbers": probe.cc_census.cc_numbers,
                                "blocking": false,
                                "hint": "Track has no matching MidiCc lane; CC-gated SFZ regions stay silent at default CC 0.",
                            }));
                        }
                    }
                    if let Some((low, high)) = probe.key_range {
                        let shift = binding.effective_octave_override().unwrap_or(0);
                        let (low, high) = (low.saturating_add(shift), high.saturating_add(shift));
                        let mut pitches: Vec<u8> = Vec::new();
                        if let Some(bound) = project.tracks.get(track_id) {
                            for placement in bound.clips.values() {
                                if let Some(entry) = project.clip_pool.get(&placement.clip_id)
                                    && let yeban_model::ClipContent::Midi { notes } = &entry.content
                                {
                                    for note in notes.values() {
                                        if note.velocity > 0 {
                                            pitches.push(note.pitch);
                                        }
                                    }
                                }
                            }
                        }
                        let all_out = !pitches.is_empty()
                            && pitches.iter().all(|&pitch| {
                                let pitch = i32::from(pitch);
                                pitch < low || pitch > high
                            });
                        if all_out {
                            let min_pitch = pitches.iter().copied().min().unwrap_or(0);
                            let max_pitch = pitches.iter().copied().max().unwrap_or(0);
                            out.push(serde_json::json!({
                                "kind": "samplerBinding",
                                "trackId": track,
                                "binding": binding.path,
                                "sample": Value::Null,
                                "code": "samplerAllNotesOutOfKeyRange",
                                "reason": "all_notes_out_of_key_range",
                                "detail": format!(
                                    "该轨 {} 个可闻音符（MIDI {}..{}）全部落在 SFZ 可触发键域 {}..{} 之外，播放/渲染将全静音",
                                    pitches.len(),
                                    min_pitch,
                                    max_pitch,
                                    low,
                                    high
                                ),
                                "noteCount": pitches.len(),
                                "noteRange": [min_pitch, max_pitch],
                                "keyRange": [low, high],
                                "blocking": false,
                                "hint": "把音符移到键域内，或在采样器上设置八度覆盖 / 更换覆盖该音域的 SFZ。",
                            }));
                        }
                    }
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
                            let code = match reason {
                                "sample_missing" => "samplerSampleMissing",
                                "sample_unsupported" => "samplerSampleUnsupported",
                                "sample_unreadable" => "samplerSampleUnreadable",
                                _ => "samplerSampleIssue",
                            };
                            out.push(serde_json::json!({
                                "kind": "samplerBinding",
                                "trackId": track,
                                "binding": binding.path,
                                "sample": Value::Null,
                                "code": code,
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
            },
        }
    });
    out
}

fn effect_param_shadow_warnings_for_project(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = effect_param_shadow_warnings(ops);
    let mut seen_device_ids: std::collections::BTreeSet<String> = warnings
        .iter()
        .filter_map(|w| w.get("deviceId").and_then(Value::as_str).map(str::to_owned))
        .collect();
    walk_ops(ops, &mut |op| {
        let Op::SetParam {
            target:
                yeban_model::AutomationTarget::DeviceParam {
                    track_id,
                    slot_index,
                    param_index,
                },
            ..
        } = op
        else {
            return;
        };
        let Some(track) = project.tracks.get(track_id) else {
            return;
        };
        let Some(device) = track.devices.get(*slot_index) else {
            return;
        };
        if matches!(
            device.kind,
            DeviceKind::InternalInstrument | DeviceKind::ExternalInstrument
        ) {
            return;
        }
        let Some(edited_param) = device.params.get(*param_index) else {
            return;
        };
        let edited_name = edited_param.name.to_ascii_lowercase();
        let dev_id = device.id.to_canonical_string();
        if edited_name == "reverb_size"
            && let Some(decay) = device
                .params
                .iter()
                .find(|p| {
                    matches!(
                        p.name.to_ascii_lowercase().as_str(),
                        "reverb_decay_s" | "reverb_decay"
                    )
                })
                .map(|p| p.value)
            && decay.is_finite()
            && decay > 0.0
            && seen_device_ids.insert(dev_id.clone())
        {
            warnings.push(serde_json::json!({
                "code": "effectParamShadowed",
                "deviceId": dev_id,
                "deviceName": device.name,
                "winningParam": "reverb_decay_s",
                "ignoredParams": ["reverb_size"],
                "hint": "reverb_decay_s > 0 时混响衰减由 T60 覆盖，reverb_size 的旧公式不再生效；请二选一",
            }));
        }
    });
    warnings
}

/// `insertDevice`/`moveDevice` 的槽位漂移披露（T-FIX-2020348）：插入或
/// 重排会让既有设备换槽，排队中的 `setParam slotIndex` 写入随后会静默
/// 改指到另一台设备。按提案前设备链逐 op 模拟，每次漂移一条 warning，
/// 点名受影响 `deviceId` 的旧/新槽位映射（有界展开，超出部分计数
/// 披露、不静默截断），并指路 `deviceId` 稳定寻址。链尾追加与原地
/// 移动不漂移、不报。`removeDevice` 只更新模拟链（其漂移不在本判据
/// 范围），保证同批后续映射仍对得上。
fn device_slot_drift_warnings(base_project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    const MAX_DRIFT_WARNINGS: usize = 32;
    const MAX_SHIFTED_DEVICES: usize = 64;
    let mut chains: BTreeMap<EntityId, Vec<EntityId>> = base_project
        .tracks
        .iter()
        .map(|(track_id, track)| {
            (
                *track_id,
                track.devices.iter().map(|device| device.id).collect(),
            )
        })
        .collect();
    let mut warnings = Vec::new();
    let mut omitted = 0_usize;
    let push_drift = |warnings: &mut Vec<Value>,
                      omitted: &mut usize,
                      kind: &str,
                      track_id: EntityId,
                      shifted: Vec<(EntityId, usize, usize)>| {
        if shifted.is_empty() {
            return;
        }
        if warnings.len() >= MAX_DRIFT_WARNINGS {
            *omitted += 1;
            return;
        }
        let shifted_count = shifted.len();
        let truncated = shifted_count > MAX_SHIFTED_DEVICES;
        warnings.push(serde_json::json!({
            "code": "deviceSlotDrift",
            "severity": "warning",
            "blocking": false,
            "kind": kind,
            "trackId": track_id.to_canonical_string(),
            "shiftedCount": shifted_count,
            "shiftedDevicesTruncated": truncated,
            "shiftedDevices": shifted
                .iter()
                .take(MAX_SHIFTED_DEVICES)
                .map(|(device_id, from, to)| serde_json::json!({
                    "deviceId": device_id.to_canonical_string(),
                    "fromSlotIndex": from,
                    "toSlotIndex": to,
                }))
                .collect::<Vec<_>>(),
            "message": format!(
                "{kind} 使音轨 {track_id} 上 {shifted_count} 台既有设备换槽{}；\
                 此前排队的 setParam slotIndex 写入会改指到别的设备，\
                 请改用 deviceId 稳定寻址或按 shiftedDevices 的新槽位重发",
                if truncated { "（映射已截断，shiftedCount 为总数）" } else { "" }
            ),
        }));
    };
    walk_ops(ops, &mut |op| match op {
        Op::InsertDevice {
            track_id,
            slot_index,
            device,
        } => {
            let chain = chains.entry(*track_id).or_default();
            let slot = (*slot_index).min(chain.len());
            let shifted: Vec<(EntityId, usize, usize)> = chain[slot..]
                .iter()
                .enumerate()
                .map(|(offset, id)| (*id, slot + offset, slot + offset + 1))
                .collect();
            push_drift(
                &mut warnings,
                &mut omitted,
                "insertDevice",
                *track_id,
                shifted,
            );
            chain.insert(slot, device.id);
        }
        Op::MoveDevice {
            track_id,
            from_slot,
            to_slot,
        } => {
            let chain = chains.entry(*track_id).or_default();
            if *from_slot < chain.len() && *to_slot < chain.len() && from_slot != to_slot {
                let before = chain.clone();
                let moved = chain.remove(*from_slot);
                chain.insert(*to_slot, moved);
                let shifted: Vec<(EntityId, usize, usize)> = before
                    .iter()
                    .enumerate()
                    .filter_map(|(from, id)| {
                        let to = chain.iter().position(|candidate| candidate == id)?;
                        (to != from).then_some((*id, from, to))
                    })
                    .collect();
                push_drift(
                    &mut warnings,
                    &mut omitted,
                    "moveDevice",
                    *track_id,
                    shifted,
                );
            }
        }
        Op::RemoveDevice {
            track_id,
            slot_index,
            ..
        } => {
            let chain = chains.entry(*track_id).or_default();
            if *slot_index < chain.len() {
                chain.remove(*slot_index);
            }
        }
        _ => {}
    });
    if omitted > 0 {
        warnings.push(serde_json::json!({
            "code": "deviceSlotDrift",
            "severity": "warning",
            "blocking": false,
            "omittedDriftWarningCount": omitted,
            "message": format!(
                "另有 {omitted} 次 insertDevice/moveDevice 槽位漂移未逐条展开；\
                 排队的 setParam slotIndex 写入请改用 deviceId 稳定寻址"
            ),
        }));
    }
    warnings
}

/// 不可听状态编辑披露（ISS-MY9VL2DN-8A37B9）：编辑落在当前不可听的轨上
/// （master 静音 / 轨静音（含文件夹级联）/ 被 solo 排除）时逐轨报一条，
/// 编辑者当场知道这次改动听不见；对 bypassed 设备的 setParam/SetDeviceParams
/// 单独报；移除 MIDI 轨上唯一发声源（内部/外部乐器且无 sampler）而轨上仍有
/// 音符时报。判定用提案后工程：同一提案里解除静音/bypass 的不误报。
/// 改 mute/solo 本身的 op 不触发（那正是改变可听性的动作）。
fn inaudible_edit_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut touched: BTreeSet<EntityId> = BTreeSet::new();
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| match op {
        Op::SetParam { target, .. }
        | Op::SetAutomationPoint { target, .. }
        | Op::SetAutomationLane { target, .. }
        | Op::RemoveAutomationPoint { target, .. }
        | Op::RemoveAutomationLane { target, .. } => {
            touched.insert(target.track_id());
        }
        Op::InsertDevice { track_id, .. }
        | Op::RemoveDevice { track_id, .. }
        | Op::MoveDevice { track_id, .. }
        | Op::SetDeviceParams { track_id, .. }
        | Op::SetTrackPreset { track_id, .. }
        | Op::SetTrackSampler { track_id, .. }
        | Op::SetTrackName { track_id, .. }
        | Op::AddClipPlacement { track_id, .. }
        | Op::RemoveClipPlacement { track_id, .. }
        | Op::MoveClipPlacement { track_id, .. }
        | Op::SetClipPlacementMuted { track_id, .. }
        | Op::SetClipPlacementSolo { track_id, .. }
        | Op::SetClipPlacementFade { track_id, .. }
        | Op::SetClipPlacementLoop { track_id, .. }
        | Op::SetClipPlacementOffset { track_id, .. }
        | Op::SetClipPlacementSourceStart { track_id, .. }
        | Op::SetClipPlacementDuration { track_id, .. }
        | Op::SetClipPlacementCue { track_id, .. } => {
            touched.insert(*track_id);
        }
        Op::MoveClipPlacementToTrack { to_track, .. } => {
            touched.insert(*to_track);
        }
        _ => {}
    });
    let master_id = project.master_bus_track_id;
    let master_muted = project
        .tracks
        .get(&master_id)
        .is_some_and(|track| track.mute);
    let any_solo = project.any_solo_excluding_master();
    let mut warned_tracks: BTreeSet<EntityId> = BTreeSet::new();
    for track_id in touched {
        let Some(track) = project.tracks.get(&track_id) else {
            continue;
        };
        let track_muted = project.track_effective_mute(track_id);
        let solo_excluded = any_solo
            && !project.track_effective_solo(track_id)
            && !track.solo_safe
            && track_id != master_id;
        let reason = if master_muted {
            Some("masterMuted")
        } else if track_muted {
            Some("trackMuted")
        } else if solo_excluded {
            Some("soloExcluded")
        } else {
            None
        };
        let Some(reason) = reason else {
            continue;
        };
        let hint = match reason {
            "masterMuted" => {
                "master 当前静音：本次编辑落在不可听状态，渲染/播放听不到效果；先解除 master 静音再核对"
            }
            "trackMuted" => "该轨当前静音（含 mute+solo）：本次编辑不可听；解除静音后才能听到效果",
            _ => "该轨被其它轨 solo 排除：本次编辑不可听；取消 solo 或 solo 本轨后才能听到效果",
        };
        warned_tracks.insert(track_id);
        warnings.push(serde_json::json!({
            "code": "editOnInaudibleTrack",
            "trackId": track_id.to_canonical_string(),
            "track": track.name,
            "reason": reason,
            "masterMuted": master_muted,
            "trackMuted": track_muted,
            "soloExcluded": solo_excluded,
            "hint": hint,
        }));
    }
    // AuxReturn 总线未接线（ISS-MY6OEFC1-62D35D）：AuxReturn 靠路由边的
    // SendToAux 接收信号、经输出边到达 master；没有输入边（或输出边不通向
    // master，且没有「无出边默认直连 master」兜底）时总线永远是静音，
    // 推子/声相写入虽落盘却没有任何可闻效果。只对混音参数写入披露，
    // 改轨名等无关编辑不误报；已有 mute/solo 警告的轨不重复报。
    let mut bus_mix_tracks: BTreeSet<EntityId> = BTreeSet::new();
    walk_ops(ops, &mut |op| {
        let target = match op {
            Op::SetParam { target, .. } => target,
            Op::SetAutomationPoint { target, .. } | Op::SetAutomationLane { target, .. } => target,
            _ => return,
        };
        if matches!(
            target,
            yeban_model::AutomationTarget::TrackVolume { .. }
                | yeban_model::AutomationTarget::TrackPan { .. }
        ) {
            bus_mix_tracks.insert(target.track_id());
        }
    });
    let audio_edges = project.routing_graph.audio_edges();
    for track_id in bus_mix_tracks {
        if warned_tracks.contains(&track_id) {
            continue;
        }
        let Some(track) = project.tracks.get(&track_id) else {
            continue;
        };
        if track.kind != yeban_model::TrackKind::AuxReturn {
            continue;
        }
        let has_incoming = audio_edges.iter().any(|(_, dest)| *dest == track_id);
        let has_outgoing = audio_edges.iter().any(|(source, _)| *source == track_id);
        let reaches_master = yeban_model::RoutingGraph::reachable_forward(&audio_edges, track_id)
            .contains(&project.master_bus_track_id);
        // 没有出边时引擎默认直连 master；有出边却通不到 master 才是真的断线。
        let output_wired = reaches_master || !has_outgoing;
        if has_incoming && output_wired {
            continue;
        }
        warnings.push(serde_json::json!({
            "code": "editOnInaudibleTrack",
            "trackId": track_id.to_canonical_string(),
            "track": track.name,
            "reason": "auxReturnBusUnwired",
            "hasIncoming": has_incoming,
            "reachesMaster": reaches_master,
            "hint": "AuxReturn 总线当前未接线（没有 SendToAux 输入，或输出边不通向 master）：推子/声相写入已落盘但总线没有可闻信号，渲染听不到任何变化；先用 connectRouting 建 SendToAux 输入与 BusToMaster 输出",
        }));
    }
    // bypassed 设备参数写入：值写进去了但器件不执行，解除 bypass 前零效果。
    let mut bypass_seen: BTreeSet<(EntityId, usize)> = BTreeSet::new();
    walk_ops(ops, &mut |op| {
        let (track_id, slot_index, param_index) = match op {
            Op::SetParam {
                target:
                    AutomationTarget::DeviceParam {
                        track_id,
                        slot_index,
                        param_index,
                    },
                ..
            } => (*track_id, *slot_index, Some(*param_index)),
            Op::SetDeviceParams {
                track_id,
                slot_index,
                ..
            } => (*track_id, *slot_index, None),
            _ => return,
        };
        if !bypass_seen.insert((track_id, slot_index)) {
            return;
        }
        let Some(track) = project.tracks.get(&track_id) else {
            return;
        };
        let Some(device) = track.devices.get(slot_index) else {
            return;
        };
        if !device.bypassed {
            return;
        }
        let param_name = param_index
            .and_then(|index| device.params.get(index))
            .map(|param| param.name.clone());
        warnings.push(serde_json::json!({
            "code": "setParamOnBypassedDevice",
            "trackId": track_id.to_canonical_string(),
            "track": track.name,
            "deviceId": device.id.to_canonical_string(),
            "deviceName": device.name,
            "slotIndex": slot_index,
            "paramName": param_name,
            "hint": "目标设备当前 bypassed：参数已写入但不执行，解除 bypass 前听不到效果",
        }));
    });
    // 移除唯一发声源：轨上仍有音符但提案后无乐器/sampler，整轨变哑。
    walk_ops(ops, &mut |op| {
        let Op::RemoveDevice {
            track_id,
            previous_device,
            ..
        } = op
        else {
            return;
        };
        if previous_device.bypassed
            || !matches!(
                previous_device.kind,
                DeviceKind::InternalInstrument | DeviceKind::ExternalInstrument
            )
        {
            return;
        }
        let Some(track) = project.tracks.get(track_id) else {
            return;
        };
        if track.sampler.is_some() {
            return;
        }
        let has_source = track.devices.iter().any(|device| {
            !device.bypassed
                && matches!(
                    device.kind,
                    DeviceKind::InternalInstrument | DeviceKind::ExternalInstrument
                )
        });
        if has_source {
            return;
        }
        let survey = survey_track_playable(project, track);
        if survey.notes == 0 {
            return;
        }
        warnings.push(serde_json::json!({
            "code": "removedOnlyInstrument",
            "trackId": track_id.to_canonical_string(),
            "track": track.name,
            "deviceId": previous_device.id.to_canonical_string(),
            "deviceName": previous_device.name,
            "notes": survey.notes,
            "hint": "已移除该轨唯一乐器且无 sampler：轨上音符不再发声；如需保留声音请插入乐器或绑定 sampler",
        }));
    });
    warnings
}

/// T-FIX-2020556：冻结轨的混音编辑（推子/声相/发送自动化与参数）仍被接受
/// 且会改变渲染结果——必须响亮披露，不得让调用方误以为冻结后渲染不变。
fn frozen_mix_edit_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut touched: BTreeSet<EntityId> = BTreeSet::new();
    walk_ops(ops, &mut |op| match op {
        Op::SetParam { target, .. }
        | Op::SetAutomationPoint { target, .. }
        | Op::SetAutomationLane { target, .. }
        | Op::RemoveAutomationPoint { target, .. }
        | Op::RemoveAutomationLane { target, .. }
            if matches!(
                target,
                yeban_model::AutomationTarget::TrackVolume { .. }
                    | yeban_model::AutomationTarget::TrackPan { .. }
                    | yeban_model::AutomationTarget::SendGain { .. }
            ) =>
        {
            touched.insert(target.track_id());
        }
        Op::SetTrackMute { track_id, .. } | Op::SetTrackSolo { track_id, .. } => {
            touched.insert(*track_id);
        }
        _ => {}
    });
    touched
        .into_iter()
        .filter_map(|track_id| {
            let track = project.tracks.get(&track_id)?;
            if !track.is_frozen() {
                return None;
            }
            Some(serde_json::json!({
                "code": "frozenTrackMixEdit",
                "trackId": track_id.to_canonical_string(),
                "track": track.name,
                "hint": "该轨已冻结（内容已烘焙锁定），本次混音编辑仍会改变渲染/播放结果；内容编辑须先解冻",
            }))
        })
        .collect()
}

fn proposal_warnings(
    base_project: &YebanProjectV1,
    project: &YebanProjectV1,
    ops: &[Op],
    project_path: Option<&Path>,
    locale: Locale,
) -> Vec<Value> {
    let mut warnings = effect_param_warnings(ops);
    warnings.extend(effect_param_shadow_warnings_for_project(project, ops));
    warnings.extend(instrument_param_warnings(ops));
    warnings.extend(device_on_silent_track_warnings(project, ops));
    warnings.extend(inert_device_warnings(project, ops));
    warnings.extend(external_device_binding_warnings(project, ops));
    warnings.extend(orphan_created_clip_warnings(ops));
    warnings.extend(containment_overlap_no_crossfade_warnings(project, ops));
    warnings.extend(sampler_binding_warnings(project, project_path, ops));
    warnings.extend(same_name_clip_warnings(project, ops));
    warnings.extend(same_name_section_warnings(project, ops));
    warnings.extend(same_name_scene_warnings(project, ops));
    warnings.extend(routing_gain_shadow_warnings(project, ops));
    warnings.extend(routing_gain_reset_warnings(ops));
    warnings.extend(routing_parallel_path_warnings(project, ops));
    warnings.extend(parameter_shadow_warnings(project, ops));
    warnings.extend(automation_lane_reenable_warnings(project, ops));
    // 设备/泳道影响必须拿**提案前**的工程判定：同一提案里新建的泳道
    // 不应当被后续 op 误报为「既有自动化被改指/移除」。
    warnings.extend(automation_lane_impact_warnings(base_project, ops));
    warnings.extend(internal_instrument_automation_warnings(project, ops));
    warnings.extend(high_gain_headroom_warnings(project, ops, locale));
    warnings.extend(overlapping_notes_warnings(project, ops));
    warnings.extend(macro_automation_shadow_warnings(base_project, project, ops));
    warnings.extend(sampler_internal_instrument_warnings(project, ops));
    warnings.extend(device_slot_drift_warnings(base_project, ops));
    warnings.extend(sidechain_edge_cascade_warnings(ops));
    warnings.extend(sidechain_connect_missing_consumer_warnings(project, ops));
    warnings.extend(muted_sidechain_key_proposal_warnings(project, ops));
    warnings.extend(inaudible_edit_warnings(project, ops));
    warnings.extend(frozen_mix_edit_warnings(project, ops));
    warnings.extend(placement_cue_impact_warnings(base_project, ops));
    warnings.extend(placement_overlap_proposal_warnings(
        base_project,
        project,
        ops,
    ));
    warnings
}

/// 本次提案新增/移动/改长摆放与同轨既有摆放重叠时逐条披露
/// `placementOverlap`（T-FIX-2021122）：与直接编辑同口径走
/// `notes::placement_overlap_warnings`。提案创建、合并与试听共用
/// `proposal_warnings`，合并回执不得把创建时已披露的重叠丢成
/// `warnings=[]`；主线在提案后移动导致合并时才重叠的同样在此披露。
/// 只认本批 ops 触及的摆放，既有重叠不重复报。
fn placement_overlap_proposal_warnings(
    base_project: &YebanProjectV1,
    project: &YebanProjectV1,
    ops: &[Op],
) -> Vec<Value> {
    fn lookup(
        base_project: &YebanProjectV1,
        project: &YebanProjectV1,
        track_id: &EntityId,
        placement_id: &EntityId,
    ) -> Option<yeban_model::ClipPlacement> {
        project
            .tracks
            .get(track_id)
            .and_then(|track| track.clips.get(placement_id))
            .or_else(|| {
                base_project
                    .tracks
                    .get(track_id)
                    .and_then(|track| track.clips.get(placement_id))
            })
            .copied()
    }
    let mut updates: Vec<(EntityId, yeban_model::ClipPlacement)> = Vec::new();
    walk_ops(ops, &mut |op| match op {
        Op::AddClipPlacement {
            track_id,
            placement,
        } => updates.push((*track_id, *placement)),
        Op::MoveClipPlacement {
            track_id,
            placement_id,
            new_start_tick,
            ..
        } => {
            if let Some(mut updated) = lookup(base_project, project, track_id, placement_id) {
                updated.start_tick = *new_start_tick;
                updates.push((*track_id, updated));
            }
        }
        Op::MoveClipPlacementToTrack {
            from_track,
            to_track,
            placement_id,
            new_start_tick,
            ..
        } => {
            if let Some(mut updated) = lookup(base_project, project, to_track, placement_id)
                .or_else(|| lookup(base_project, project, from_track, placement_id))
            {
                updated.start_tick = *new_start_tick;
                updates.push((*to_track, updated));
            }
        }
        Op::SetClipPlacementDuration {
            track_id,
            placement_id,
            new_duration_ticks,
            ..
        } => {
            if let Some(mut updated) = lookup(base_project, project, track_id, placement_id) {
                updated.duration_ticks = *new_duration_ticks;
                updates.push((*track_id, updated));
            }
        }
        _ => {}
    });
    // 同一摆放被多条 op 触及时只保留最后形态，避免重复警告。
    let mut deduped: Vec<(EntityId, yeban_model::ClipPlacement)> = Vec::new();
    for update in updates.into_iter().rev() {
        if !deduped.iter().any(|(_, kept)| kept.id == update.1.id) {
            deduped.push(update);
        }
    }
    deduped.reverse();
    notes::placement_overlap_warnings(project, &deduped)
}

/// 本次提案删除或移动带 placement cue 的摆放时逐条披露（T-FIX-2020598）：
/// 删除（单条 remove、removeTrack、deleteRange 与合并的连带删除）同事务
/// 清理 cue 条目、不留 orphan，但不得静默——回执点名被删 cue 的编号与
/// 名称；移动保留 cue 与摆放的关联，同样点名披露受影响 cue。
fn placement_cue_impact_warnings(base_project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    let removed_warning = |placement_id: EntityId, cue: &yeban_model::PlacementCue| {
        serde_json::json!({
            "code": "placementCueRemoved",
            "placementId": placement_id.to_canonical_string(),
            "cueNumber": cue.number,
            "cueName": cue.name,
            "hint": "被删除的摆放带有 placement cue，该 cue 已随摆放同事务移除（不留 orphan）；撤销本次编辑可同时恢复摆放与 cue",
        })
    };
    walk_ops(ops, &mut |op| match op {
        Op::RemoveClipPlacement {
            placement_id,
            previous_cue: Some(cue),
            ..
        } => warnings.push(removed_warning(*placement_id, cue)),
        Op::RemoveTrack { previous_cues, .. } | Op::MergeClipPlacements { previous_cues, .. } => {
            for (placement_id, cue) in previous_cues {
                warnings.push(removed_warning(*placement_id, cue));
            }
        }
        // T-FIX-2021323 (ISS-MYCDUB7T-6210B6): only disclose a cue move
        // when the placement actually changes position/track. A deleteRange
        // head trim compiles to Move(old == new == startTick) + duration
        // shrink; reporting placementCueMoved ("随迁到新位置") there is a
        // false warning (startTick unchanged).
        Op::MoveClipPlacement {
            placement_id,
            old_start_tick,
            new_start_tick,
            ..
        } if old_start_tick != new_start_tick => {
            if let Some(cue) = base_project.placement_cues.get(placement_id) {
                warnings.push(serde_json::json!({
                    "code": "placementCueMoved",
                    "placementId": placement_id.to_canonical_string(),
                    "cueNumber": cue.number,
                    "cueName": cue.name,
                    "hint": "被移动的摆放带有 placement cue，cue 已随摆放保留关联并随迁到新位置",
                }));
            }
        }
        Op::MoveClipPlacementToTrack {
            from_track,
            to_track,
            placement_id,
            old_start_tick,
            new_start_tick,
        } if from_track != to_track || old_start_tick != new_start_tick => {
            if let Some(cue) = base_project.placement_cues.get(placement_id) {
                warnings.push(serde_json::json!({
                    "code": "placementCueMoved",
                    "placementId": placement_id.to_canonical_string(),
                    "cueNumber": cue.number,
                    "cueName": cue.name,
                    "hint": "被移动的摆放带有 placement cue，cue 已随摆放保留关联并随迁到新位置",
                }));
            }
        }
        Op::SetClipPlacementCue {
            placement_id,
            old_cue: Some(old),
            new_cue,
            ..
        } if new_cue.as_ref() != Some(old) => {
            // 全清（new_cue=None）同为覆盖，必须披露旧 cue（T-FIX-2021419）。
            let new = new_cue.clone().unwrap_or_default();
            warnings.push(serde_json::json!({
                "code": "placementCueOverwritten",
                "placementId": placement_id.to_canonical_string(),
                "oldCue": {
                    "name": old.name,
                    "number": old.number,
                    "notes": old.notes,
                    "standby": old.standby,
                },
                "newCue": {
                    "name": new.name,
                    "number": new.number,
                    "notes": new.notes,
                    "standby": new.standby,
                },
                "oldName": old.name,
                "oldNumber": old.number,
                "newName": new.name,
                "newNumber": new.number,
                "changedFields": new.changed_fields_from(old),
                "cueCleared": new_cue.is_none(),
                "hint": "已显式覆盖既有 placement cue（overwrite:true）；旧值→新值见本 warning，撤销本次编辑可恢复旧 cue",
            }));
        }
        _ => {}
    });
    warnings
}

/// T-FIX-2021332 (ISS-MYCE78EL-E212C0)：批量 `placementIds` move/remove 的
/// 逐项成功披露。整批原子校验意味着成功回执里每项都成功（任一 id 无效
/// 整批点名拒绝，不存在部分成功），但回执仍须逐项点名 placementId、
/// 成败、受影响 cue 与重叠冲突项身份，不能只有聚合计数与逗号字符串
/// warningCodes。清单与摆放影响回执同口径有界（至多 8 条），总数与
/// 截断标记恒带，选择集大小不静默。
fn placement_batch_results(
    project: &YebanProjectV1,
    placement: Option<&notes::PlacementEdit>,
    warnings: &[Value],
) -> Option<Value> {
    const MAX_RESULT_ENTRIES: usize = 8;
    fn cue_fields(project: &YebanProjectV1, entry: &mut Value, placement_id: EntityId) {
        if let Some(cue) = project.placement_cues.get(&placement_id) {
            entry["cueNumber"] = Value::from(cue.number.clone());
            entry["cueName"] = Value::from(cue.name.clone());
        }
    }
    fn overlaps(warnings: &[Value], placement_id: EntityId) -> Vec<Value> {
        let id = placement_id.to_canonical_string();
        warnings
            .iter()
            .filter(|warning| {
                warning.get("code").and_then(Value::as_str) == Some("placementOverlap")
                    && (warning.get("placementId").and_then(Value::as_str) == Some(id.as_str())
                        || warning.get("otherPlacementId").and_then(Value::as_str)
                            == Some(id.as_str()))
            })
            .map(|warning| {
                let other = if warning.get("placementId").and_then(Value::as_str)
                    == Some(id.as_str())
                {
                    warning.get("otherPlacementId").cloned()
                } else {
                    warning.get("placementId").cloned()
                };
                serde_json::json!({
                    "otherPlacementId": other.unwrap_or(Value::Null),
                    "otherClipId": warning.get("otherClipId").cloned().unwrap_or(Value::Null),
                    "trackId": warning.get("trackId").cloned().unwrap_or(Value::Null),
                    "overlapStartTick": warning.get("overlapStartTick").cloned().unwrap_or(Value::Null),
                    "overlapEndTick": warning.get("overlapEndTick").cloned().unwrap_or(Value::Null),
                    "sameStart": warning.get("sameStart").cloned().unwrap_or(Value::Null),
                })
            })
            .collect()
    }
    let entries: Vec<Value> = match placement {
        Some(notes::PlacementEdit::MoveBatch { moves, .. }) if moves.len() > 1 => moves
            .iter()
            .map(|item| {
                let clip_id = project
                    .tracks
                    .get(&item.track_id)
                    .and_then(|track| track.clips.get(&item.placement_id))
                    .or_else(|| {
                        project
                            .tracks
                            .get(&item.target_track_id)
                            .and_then(|track| track.clips.get(&item.placement_id))
                    })
                    .map(|placement| placement.clip_id.to_canonical_string());
                let mut entry = serde_json::json!({
                    "placementId": item.placement_id.to_canonical_string(),
                    "success": true,
                    "action": "move",
                    "sourceTrackId": item.track_id.to_canonical_string(),
                    "targetTrackId": item.target_track_id.to_canonical_string(),
                    "oldStartTick": item.previous_start_tick,
                    "newStartTick": item.new_start_tick,
                    "overlaps": overlaps(warnings, item.placement_id),
                });
                if let Some(clip_id) = clip_id {
                    entry["clipId"] = Value::from(clip_id);
                }
                cue_fields(project, &mut entry, item.placement_id);
                entry
            })
            .collect(),
        Some(notes::PlacementEdit::Remove { removals }) if removals.len() > 1 => removals
            .iter()
            .map(|item| {
                let mut entry = serde_json::json!({
                    "placementId": item.placement_id.to_canonical_string(),
                    "success": true,
                    "action": "remove",
                    "trackId": item.track_id.to_canonical_string(),
                    "clipId": item.previous_placement.clip_id.to_canonical_string(),
                    "startTick": item.previous_placement.start_tick,
                    "durationTicks": item.previous_placement.duration_ticks,
                    "overlaps": [],
                });
                cue_fields(project, &mut entry, item.placement_id);
                entry
            })
            .collect(),
        _ => return None,
    };
    let total = entries.len();
    Some(serde_json::json!({
        "placementResults": entries.into_iter().take(MAX_RESULT_ENTRIES).collect::<Vec<_>>(),
        "placementResultCount": total,
        "placementResultsTruncated": total > MAX_RESULT_ENTRIES,
    }))
}

/// ISS-MYAF7961-1F6C85：从编译后 op 汇总摆放影响进回执——被删摆放、
/// 被销毁的 placement cue、波纹/批量平移的幸存摆放、被裁剪的摆放。
/// deleteRange 与单删此前回执只有全零音符计数，调用方无从审计 cue
/// 损失与平移；计数恒精确，清单有界（每类至多 8 条 + truncated 标记）。
/// 同 id 删后重建（素材起点编辑）不算删除；合并/删轨的 cue 销毁同样计入。
fn placement_impact_receipt(project: &YebanProjectV1, ops: &[Op]) -> Option<Value> {
    const MAX_IMPACT_ENTRIES: usize = 8;
    let mut added_ids: BTreeSet<EntityId> = BTreeSet::new();
    walk_ops(ops, &mut |op| {
        if let Op::AddClipPlacement { placement, .. } = op {
            added_ids.insert(placement.id);
        }
    });
    let mut removed: Vec<Value> = Vec::new();
    let mut destroyed_cues: Vec<Value> = Vec::new();
    let mut shifted: Vec<Value> = Vec::new();
    let mut resized: Vec<Value> = Vec::new();
    let mut push_destroyed = |placement_id: EntityId, cue: &yeban_model::PlacementCue| {
        destroyed_cues.push(serde_json::json!({
            "placementId": placement_id.to_canonical_string(),
            "cueNumber": cue.number,
            "cueName": cue.name,
        }));
    };
    let mut push_removed = |track_id: EntityId,
                            placement: &yeban_model::ClipPlacement,
                            cue: Option<&yeban_model::PlacementCue>| {
        let mut entry = serde_json::json!({
            "trackId": track_id.to_canonical_string(),
            "placementId": placement.id.to_canonical_string(),
            "startTick": placement.start_tick,
            "durationTicks": placement.duration_ticks,
        });
        if let Some(cue) = cue {
            entry["cueNumber"] = Value::from(cue.number.clone());
            entry["cueName"] = Value::from(cue.name.clone());
        }
        removed.push(entry);
    };
    walk_ops(ops, &mut |op| match op {
        Op::RemoveClipPlacement {
            track_id,
            placement_id,
            previous_placement,
            previous_cue,
        } if !added_ids.contains(placement_id) => {
            push_removed(*track_id, previous_placement, previous_cue.as_ref());
            if let Some(cue) = previous_cue {
                push_destroyed(*placement_id, cue);
            }
        }
        Op::RemoveTrack {
            track_id,
            previous_track,
            previous_cues,
            ..
        } => {
            let mut placements: Vec<&yeban_model::ClipPlacement> =
                previous_track.clips.values().collect();
            placements.sort_by_key(|placement| (placement.start_tick, placement.id));
            for placement in placements {
                push_removed(*track_id, placement, previous_cues.get(&placement.id));
            }
            for (placement_id, cue) in previous_cues {
                push_destroyed(*placement_id, cue);
            }
        }
        Op::MergeClipPlacements { previous_cues, .. } => {
            for (placement_id, cue) in previous_cues {
                push_destroyed(*placement_id, cue);
            }
        }
        Op::MoveClipPlacement {
            track_id,
            placement_id,
            old_start_tick,
            new_start_tick,
        } if old_start_tick != new_start_tick => {
            push_shifted(
                &mut shifted,
                project,
                *track_id,
                *placement_id,
                *old_start_tick,
                *new_start_tick,
            );
        }
        Op::MoveClipPlacementToTrack {
            to_track,
            placement_id,
            old_start_tick,
            new_start_tick,
            ..
        } if old_start_tick != new_start_tick => {
            push_shifted(
                &mut shifted,
                project,
                *to_track,
                *placement_id,
                *old_start_tick,
                *new_start_tick,
            );
        }
        Op::SetClipPlacementDuration {
            track_id,
            placement_id,
            old_duration_ticks,
            new_duration_ticks,
        } if old_duration_ticks != new_duration_ticks => {
            resized.push(serde_json::json!({
                "trackId": track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "oldDurationTicks": old_duration_ticks,
                "newDurationTicks": new_duration_ticks,
            }));
        }
        _ => {}
    });
    if removed.is_empty() && destroyed_cues.is_empty() && shifted.is_empty() && resized.is_empty() {
        return None;
    }
    fn bounded(entries: Vec<Value>, max: usize) -> (usize, Vec<Value>, bool) {
        let total = entries.len();
        let truncated = total > max;
        (total, entries.into_iter().take(max).collect(), truncated)
    }
    let (removed_count, removed_list, removed_truncated) = bounded(removed, MAX_IMPACT_ENTRIES);
    let (destroyed_count, destroyed_list, destroyed_truncated) =
        bounded(destroyed_cues, MAX_IMPACT_ENTRIES);
    let (shifted_count, shifted_list, shifted_truncated) = bounded(shifted, MAX_IMPACT_ENTRIES);
    let (resized_count, resized_list, resized_truncated) = bounded(resized, MAX_IMPACT_ENTRIES);
    Some(serde_json::json!({
        "removedPlacementCount": removed_count,
        "removedPlacements": removed_list,
        "removedPlacementsTruncated": removed_truncated,
        "destroyedCueCount": destroyed_count,
        "destroyedCues": destroyed_list,
        "destroyedCuesTruncated": destroyed_truncated,
        "shiftedPlacementCount": shifted_count,
        "shiftedPlacements": shifted_list,
        "shiftedPlacementsTruncated": shifted_truncated,
        "resizedPlacementCount": resized_count,
        "resizedPlacements": resized_list,
        "resizedPlacementsTruncated": resized_truncated,
    }))
}

fn push_shifted(
    shifted: &mut Vec<Value>,
    project: &YebanProjectV1,
    track_id: EntityId,
    placement_id: EntityId,
    old_start_tick: u64,
    new_start_tick: u64,
) {
    // 同一摆放多次平移只报一条：起点保留首次、终点更新为末次。
    if let Some(entry) = shifted
        .iter_mut()
        .find(|entry| entry["placementId"] == placement_id.to_canonical_string())
    {
        entry["newStartTick"] = Value::from(new_start_tick);
        entry["trackId"] = Value::from(track_id.to_canonical_string());
        return;
    }
    let mut entry = serde_json::json!({
        "trackId": track_id.to_canonical_string(),
        "placementId": placement_id.to_canonical_string(),
        "oldStartTick": old_start_tick,
        "newStartTick": new_start_tick,
    });
    if let Some(cue) = project.placement_cues.get(&placement_id) {
        entry["cueNumber"] = Value::from(cue.number.clone());
        entry["cueName"] = Value::from(cue.name.clone());
    }
    shifted.push(entry);
}

/// 本次提案因删除音轨或删除最后一个启用的 key 消费设备而级联移除的
/// Sidechain 路由边：逐边披露 edgeId / 两端 / 种类与原因（ISS-MY9XCN5Q /
/// ISS-MY9VI1DT）。不静默丢路由依赖。
fn sidechain_edge_cascade_warnings(ops: &[Op]) -> Vec<Value> {
    let mut removed_device_tracks: BTreeSet<EntityId> = BTreeSet::new();
    walk_ops(ops, &mut |op| {
        if let Op::RemoveDevice { track_id, .. } = op {
            removed_device_tracks.insert(*track_id);
        }
    });
    let mut warnings = Vec::new();
    let mut push_removed =
        |edge: &yeban_model::RoutingEdge, reason: &str, removed_track_id: Option<EntityId>| {
            let mut warning = serde_json::json!({
                "code": "sidechainEdgeCascadeRemoved",
                "reason": reason,
                "edgeId": edge.id.to_canonical_string(),
                "edgeKind": "Sidechain",
                "sourceNode": edge.source_node.to_canonical_string(),
                "destinationNode": edge.destination_node.to_canonical_string(),
                "gainDb": edge.gain_db,
                "hint": "Sidechain 路由边已被级联移除，不再生效；撤销本次编辑可恢复该边",
            });
            if let Some(track_id) = removed_track_id {
                warning["removedTrackId"] = Value::from(track_id.to_canonical_string());
            }
            warnings.push(warning);
        };
    walk_ops(ops, &mut |op| match op {
        Op::RemoveTrack {
            track_id,
            previous_routing_edges,
            ..
        } => {
            for edge in previous_routing_edges
                .iter()
                .filter(|edge| edge.kind == yeban_model::RoutingKind::Sidechain)
            {
                push_removed(edge, "trackRemoved", Some(*track_id));
            }
        }
        Op::DisconnectRouting { previous_edge, .. }
            if previous_edge.kind == yeban_model::RoutingKind::Sidechain
                && removed_device_tracks.contains(&previous_edge.destination_node) =>
        {
            push_removed(previous_edge, "keyConsumerDeviceRemoved", None);
        }
        _ => {}
    });
    warnings
}

/// connectRouting 新建 Sidechain 边时，目标轨若没有启用的 key 消费器件，
/// 编辑回执立刻告警（与 render 共用 `sidechainMissingKeyConsumer`），
/// 而不是等到渲染才发现这条边不会改变声音（ISS-MY9VI2IP-3127E7）。
fn sidechain_connect_missing_consumer_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| {
        if let Op::ConnectRouting { edge } = op
            && edge.kind == yeban_model::RoutingKind::Sidechain
            && let Some(warning) = render::sidechain_missing_consumer_warning(project, edge)
        {
            warnings.push(warning);
        }
    });
    warnings
}

/// 本次提案把 sidechain key 轨静音、或把已静音的轨接为 sidechain key 时
/// 响亮披露（T-FIX-2020449）：静音门在源头，静音后该轨不再驱动闪避。
/// 只报本次提案触及的轨；既有静音 key 在渲染回执里报，不在此重复刷。
fn muted_sidechain_key_proposal_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut touched: BTreeSet<EntityId> = BTreeSet::new();
    walk_ops(ops, &mut |op| match op {
        Op::SetTrackMute {
            track_id,
            new_mute: true,
            ..
        } => {
            touched.insert(*track_id);
        }
        Op::ConnectRouting { edge } if edge.kind == yeban_model::RoutingKind::Sidechain => {
            touched.insert(edge.source_node);
        }
        _ => {}
    });
    if touched.is_empty() {
        return Vec::new();
    }
    render::muted_sidechain_key_warnings(project, Some(&touched))
}

/// 宏 × 自动化接缝的静默失效披露（ISS-MY7PSSF3-EE497B / ISS-MY7PSTAO-344B77）：
/// - set_macro 的映射目标泳道 readEnabled=false ⇒ 宏值与点被改写但渲染不变；
/// - set_macro 烘焙目标泳道时源 Macro 泳道仍在读 ⇒ 烘焙泳道静默遮蔽 Macro 泳道；
/// - 写 Macro 泳道点时目标参数已有启用的烘焙泳道 ⇒ Macro 泳道点不可听。
fn macro_automation_shadow_warnings(
    _base_project: &YebanProjectV1,
    project: &YebanProjectV1,
    ops: &[Op],
) -> Vec<Value> {
    let mut warnings = Vec::new();
    let mut seen = BTreeSet::new();
    walk_ops(ops, &mut |op| match op {
        Op::SetMacro {
            track_id,
            macro_index,
            ..
        } => {
            let Some(track) = project.tracks.get(track_id) else {
                return;
            };
            let Some(macro_param) = track.macros.get(*macro_index) else {
                return;
            };
            if macro_param.mappings.is_empty()
                && seen.insert(("no_mappings", *track_id, *macro_index, String::new()))
            {
                warnings.push(serde_json::json!({
                    "code": "macroMappingAffected",
                    "reason": "noMappings",
                    "trackId": track_id.to_canonical_string(),
                    "macroIndex": macro_index,
                    "macroName": macro_param.name,
                    "message": "该宏没有任何映射，调整宏值不会改变任何参数或声音",
                    "hint": "用 yeban_set_macro 的 mappings 给这个宏绑定目标（如 DeviceParam/TrackVolume），或删除无映射的宏",
                }));
            }
            for mapping in &macro_param.mappings {
                let target = mapping.target;
                if let Some(target_track) = project.tracks.get(&target.track_id())
                    && let Some(lane) = target_track.automation_lanes.get(&target)
                    && !lane.read_enabled
                    && seen.insert(("disabled", *track_id, *macro_index, format!("{target:?}")))
                {
                    warnings.push(serde_json::json!({
                        "code": "macroTargetLaneReadDisabled",
                        "trackId": track_id.to_canonical_string(),
                        "macroIndex": macro_index,
                        "laneTrackId": target.track_id().to_canonical_string(),
                        "laneTarget": format!("{target:?}"),
                        "readEnabled": false,
                        "hint": "该宏映射目标的自动化泳道 readEnabled=false：set_macro 会改宏值和点，但渲染按关闭读取的泳道回退静态值，声音不会变化；请用 yeban_edit_automation / setAutomationLane 打开 readEnabled 或改用静态 setParam",
                    }));
                }
                let macro_target = AutomationTarget::Macro {
                    track_id: *track_id,
                    macro_index: *macro_index,
                };
                if let Some(source_lane) = track.automation_lanes.get(&macro_target)
                    && source_lane.read_enabled
                    && !source_lane.points.is_empty()
                    && seen.insert(("bake", *track_id, *macro_index, format!("{target:?}")))
                {
                    warnings.push(serde_json::json!({
                        "code": "macroAutomationShadowedByBakedLane",
                        "trackId": track_id.to_canonical_string(),
                        "macroIndex": macro_index,
                        "macroLaneTarget": format!("{macro_target:?}"),
                        "bakedTarget": format!("{target:?}"),
                        "hint": "该宏同时存在启用的 Macro 自动化泳道与 set_macro 烘焙出的目标参数泳道：渲染以烘焙的目标参数泳道为准，Macro 泳道点当前不可听；请二选一（删/关烘焙泳道，或不要用 set_macro 改写有 Macro 泳道的宏）",
                    }));
                }
            }
        }
        Op::SetAutomationPoint { target, .. } | Op::SetAutomationLane { target, .. } => {
            if let AutomationTarget::Macro {
                track_id,
                macro_index,
            } = target
            {
                let Some(track) = project.tracks.get(track_id) else {
                    return;
                };
                let Some(macro_param) = track.macros.get(*macro_index) else {
                    return;
                };
                for mapping in &macro_param.mappings {
                    let baked = mapping.target;
                    if baked.track_id() == *track_id
                        && let Some(lane) = project
                            .tracks
                            .get(&baked.track_id())
                            .and_then(|t| t.automation_lanes.get(&baked))
                        && lane.read_enabled
                        && !lane.points.is_empty()
                        && seen.insert((
                            "macro_write",
                            *track_id,
                            *macro_index,
                            format!("{baked:?}"),
                        ))
                    {
                        warnings.push(serde_json::json!({
                            "code": "macroAutomationShadowedByBakedLane",
                            "trackId": track_id.to_canonical_string(),
                            "macroIndex": macro_index,
                            "macroLaneTarget": format!("{target:?}"),
                            "bakedTarget": format!("{baked:?}"),
                            "hint": "目标参数上已有启用的烘焙自动化泳道（set_macro 产生）：它优先于 Macro 泳道，当前写入的 Macro 点不会改变渲染；请先删除/关闭烘焙的目标参数泳道",
                        }));
                    }
                }
            }
        }
        _ => {}
    });
    warnings
}

/// 同一轨同时存在启用 sampler 与未旁通 InternalInstrument 时两者会双源/影子化
/// （ISS-MY7TDD8N-D1771C / ISS-MY7TDE22-3FE98A），在直改与提案/合并路径统一告警。
fn sampler_internal_instrument_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut touched: BTreeSet<EntityId> = BTreeSet::new();
    walk_ops(ops, &mut |op| match op {
        Op::InsertDevice { track_id, .. }
        | Op::SetTrackSampler { track_id, .. }
        | Op::SetTrackPreset { track_id, .. } => {
            touched.insert(*track_id);
        }
        _ => {}
    });
    let mut warnings = Vec::new();
    for track_id in touched {
        let Some(track) = project.tracks.get(&track_id) else {
            continue;
        };
        let Some(sampler) = &track.sampler else {
            continue;
        };
        let instruments: Vec<String> = track
            .devices
            .iter()
            .filter(|d| !d.bypassed && d.kind == DeviceKind::InternalInstrument)
            .map(|d| d.id.to_canonical_string())
            .collect();
        if instruments.is_empty() {
            continue;
        }
        warnings.push(serde_json::json!({
            "code": "multipleInternalInstruments",
            "reason": "samplerAndInternalInstrument",
            "trackId": track_id.to_canonical_string(),
            "track": track.name,
            "samplerPath": sampler.path,
            "instrumentDeviceIds": instruments,
            "existingCount": instruments.len(),
            "hint": "该轨同时启用了 sampler 绑定与未旁通的 InternalInstrument：渲染以 sampler 为准，内部乐器不发声（或双源叠加）；请解绑 sampler 或旁通/移除多余乐器",
        }));
    }
    warnings
}

/// Detect same-pitch temporal overlaps on MIDI clips modified by the proposal.
fn overlapping_notes_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut touched_clips: std::collections::BTreeSet<EntityId> = std::collections::BTreeSet::new();
    walk_ops(ops, &mut |op| match op {
        Op::AddNote { clip_id, .. } | Op::SetNoteTiming { clip_id, .. } => {
            touched_clips.insert(*clip_id);
        }
        Op::AddClip { clip } => {
            touched_clips.insert(clip.id);
        }
        Op::SetClipGain { clip_id, .. } => {
            touched_clips.insert(*clip_id);
        }
        _ => {}
    });
    let mut out = Vec::new();
    for clip_id in touched_clips {
        let Some(entry) = project.clip_pool.get(&clip_id) else {
            continue;
        };
        let Some(notes) = entry.content.notes() else {
            continue;
        };
        let mut by_pitch: std::collections::BTreeMap<u8, Vec<(u64, u64)>> =
            std::collections::BTreeMap::new();
        for note in notes.values() {
            by_pitch.entry(note.pitch).or_default().push((
                note.start_tick,
                note.start_tick.saturating_add(note.duration_ticks),
            ));
        }
        let mut overlap_count = 0usize;
        for spans in by_pitch.values_mut() {
            spans.sort_unstable();
            let mut prev_end = 0u64;
            for &(start, end) in spans.iter() {
                if start < prev_end {
                    overlap_count += 1;
                }
                prev_end = prev_end.max(end);
            }
        }
        if overlap_count > 0 {
            out.push(serde_json::json!({
                "code": "overlappingNotes",
                "clipId": clip_id.to_canonical_string(),
                "clipName": entry.name,
                "overlapCount": overlap_count,
                "hint": "同一音高存在时间重叠音符；后续 quantizeClip 可能合并或删除重叠音符",
            }));
        }
    }
    out
}

/// Detect excessive cumulative positive static gain boosts (> +6 dB) on audible
/// tracks touched by the proposal so clipping risks are surfaced before render.
fn high_gain_headroom_warnings(project: &YebanProjectV1, ops: &[Op], locale: Locale) -> Vec<Value> {
    let mut touched_tracks: std::collections::BTreeSet<EntityId> =
        std::collections::BTreeSet::new();
    let mut touched_clips: std::collections::BTreeSet<EntityId> = std::collections::BTreeSet::new();
    walk_ops(ops, &mut |op| match op {
        Op::InsertDevice { track_id, .. }
        | Op::SetTrackPreset { track_id, .. }
        | Op::SetDeviceBypassed { track_id, .. }
        | Op::AddClipPlacement { track_id, .. } => {
            touched_tracks.insert(*track_id);
        }
        Op::SetParam { target, .. }
        | Op::SetAutomationPoint { target, .. }
        | Op::SetAutomationLane { target, .. } => {
            touched_tracks.insert(target.track_id());
        }
        Op::AddClip { clip } => {
            touched_clips.insert(clip.id);
        }
        Op::SetClipGain { clip_id, .. } => {
            touched_clips.insert(*clip_id);
        }
        _ => {}
    });
    if !touched_clips.is_empty() {
        for (tid, track) in &project.tracks {
            if track
                .clips
                .values()
                .any(|pl| touched_clips.contains(&pl.clip_id))
            {
                touched_tracks.insert(*tid);
            }
        }
    }
    let mut out = Vec::new();
    for tid in touched_tracks {
        let Some(track) = project.tracks.get(&tid) else {
            continue;
        };
        if !project.track_is_audible(tid) {
            continue;
        }
        let mut device_boost_db = 0.0_f64;
        for dev in &track.devices {
            if dev.bypassed {
                continue;
            }
            for param in &dev.params {
                if matches!(
                    param.name.to_ascii_lowercase().as_str(),
                    "input_gain_db"
                        | "output_gain_db"
                        | "strip_input_gain_db"
                        | "strip_output_gain_db"
                        | "trim_db"
                        | "output_db"
                        | "exciter_trim_db"
                        | "comb_output_db"
                        | "delay_output_db"
                        | "makeup_db"
                ) && param.value.is_finite()
                    && param.value > 0.0
                {
                    device_boost_db += f64::from(param.value);
                }
            }
        }
        let max_clip_gain_db = track
            .clips
            .values()
            .filter(|pl| !pl.muted)
            .filter_map(|pl| project.clip_pool.get(&pl.clip_id))
            .filter_map(|entry| match &entry.content {
                yeban_model::project::ClipContent::Audio { gain_db, .. } => {
                    (gain_db.is_finite() && *gain_db > 0.0).then_some(*gain_db)
                }
                _ => None,
            })
            .fold(0.0_f64, |acc, g| acc.max(f64::from(g)));
        let auto_vol_max_db = track
            .automation_lanes
            .get(&yeban_model::AutomationTarget::TrackVolume { track_id: tid })
            .filter(|lane| lane.read_enabled && !lane.points.is_empty())
            .and_then(|lane| {
                lane.points
                    .values()
                    .map(|p| p.value)
                    .filter(|v| v.is_finite())
                    .reduce(f32::max)
            });
        let effective_fader_db =
            auto_vol_max_db.map_or(track.volume_db, |auto_max| track.volume_db.max(auto_max));
        let fader_boost_db = f64::from(effective_fader_db.max(0.0));
        let total_boost_db = fader_boost_db + max_clip_gain_db + device_boost_db;
        if total_boost_db > 6.0 {
            out.push(serde_json::json!({
                "code": "highGainHeadroomRisk",
                "severity": "warning",
                "blocking": false,
                "trackId": tid.to_canonical_string(),
                "trackName": track.name,
                "totalPositiveBoostDb": (total_boost_db * 100.0).round() / 100.0,
                "faderDb": track.volume_db,
                "automationVolumeMaxDb": auto_vol_max_db,
                "clipGainMaxDb": max_clip_gain_db,
                "devicePositiveBoostDb": (device_boost_db * 100.0).round() / 100.0,
                "message": match auto_vol_max_db {
                    Some(auto_max) => locale.render(
                        Msg::HighGainCumulative,
                        &[
                            &track.name,
                            &locale.format_db(total_boost_db, false),
                            &locale.format_db(f64::from(track.volume_db), true),
                            &locale.format_db(f64::from(auto_max), true),
                            &locale.format_db(max_clip_gain_db, false),
                            &locale.format_db(device_boost_db, false),
                        ],
                    ),
                    None => locale.render(
                        Msg::HighGainCumulativeNoAuto,
                        &[
                            &track.name,
                            &locale.format_db(total_boost_db, false),
                            &locale.format_db(f64::from(track.volume_db), true),
                            &locale.format_db(max_clip_gain_db, false),
                            &locale.format_db(device_boost_db, false),
                        ],
                    ),
                },
            }));
        }
    }
    out
}

/// 本次批里**只新建了片段池条目、没有任何摆放**的片段：明确告知调用方它不会发声。
fn orphan_created_clip_warnings(ops: &[Op]) -> Vec<Value> {
    let mut added: Vec<EntityId> = Vec::new();
    let mut placed: std::collections::BTreeSet<EntityId> = std::collections::BTreeSet::new();
    walk_ops(ops, &mut |op| match op {
        Op::AddClip { clip } => added.push(clip.id),
        Op::AddClipPlacement { placement, .. } => {
            placed.insert(placement.clip_id);
        }
        // duplicateTrack adds a whole track whose clips already contain
        // placements (the placements are not separate AddClipPlacement ops);
        // treat those clip ids as placed so the copied clips are not falsely
        // reported as orphanClipCreated (ISS-MYCBZIAZ-2F565A).
        Op::AddTrack { track, .. } => {
            for placement in track.clips.values() {
                placed.insert(placement.clip_id);
            }
        }
        _ => {}
    });
    added
        .into_iter()
        .filter(|id| !placed.contains(id))
        .map(|clip_id| {
            serde_json::json!({
                "code": "orphanClipCreated",
                "clipId": clip_id.to_canonical_string(),
                "hint": "本批只新建了片段池条目、没有生成任何轨道摆放：它不会出现在时间线也不会发声；需要播放请同时给 placement 或另行摆放",
            })
        })
        .collect()
}

/// 外部乐器/效果器必须带插件绑定才可能执行；未绑定插入或解绑后静默无声 ⇒ 响亮警告。
fn external_device_binding_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| match op {
        Op::InsertDevice {
            track_id, device, ..
        } if matches!(
            device.kind,
            yeban_model::DeviceKind::ExternalInstrument | yeban_model::DeviceKind::ExternalEffect
        ) && device.plugin.is_none() =>
        {
            warnings.push(serde_json::json!({
                "code": "externalDeviceUnbound",
                "trackId": track_id.to_canonical_string(),
                "deviceId": device.id.to_canonical_string(),
                "deviceKind": format!("{:?}", device.kind),
                "hint": "插入的外部插件设备没有 plugin 绑定，实时与离线渲染都不会执行；请用插件面板装载或补上插件绑定",
            }));
        }
        Op::SetPluginBinding {
            track_id,
            device_id,
            new_binding: None,
            ..
        } => {
            let Some(device) = project
                .tracks
                .get(track_id)
                .and_then(|track| track.devices.iter().find(|device| device.id == *device_id))
            else {
                return;
            };
            if matches!(
                device.kind,
                yeban_model::DeviceKind::ExternalInstrument
                    | yeban_model::DeviceKind::ExternalEffect
            ) {
                warnings.push(serde_json::json!({
                    "code": "externalDeviceUnbound",
                    "trackId": track_id.to_canonical_string(),
                    "deviceId": device_id.to_canonical_string(),
                    "deviceKind": format!("{:?}", device.kind),
                    "hint": "外部插件设备已解绑，实时与离线渲染都不会执行",
                }));
            }
        }
        _ => {}
    });
    warnings
}

/// 内置乐器设备参数的 `DeviceParam` 自动化目前不会在渲染/实时求值：明确警告而非静默接受。
fn internal_instrument_automation_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::SetAutomationLane { new_lane, .. } = op else {
            return;
        };
        let yeban_model::AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        } = new_lane.target
        else {
            return;
        };
        let Some(track) = project.tracks.get(&track_id) else {
            return;
        };
        let Some(device) = track.devices.get(slot_index) else {
            return;
        };
        if device.kind != yeban_model::DeviceKind::InternalInstrument {
            return;
        }
        let param_name = device
            .params
            .get(param_index)
            .map(|param| param.name.clone())
            .unwrap_or_default();
        if yeban_render::is_automatable_instrument_param(&param_name) {
            return;
        }
        warnings.push(serde_json::json!({
            "code": "instrumentParamAutomationUnsupported",
            "reason": "internalInstrumentAutomationNotRendered",
            "trackId": track_id.to_canonical_string(),
            "slotIndex": slot_index,
            "paramIndex": param_index,
            "paramName": param_name,
            "message": "内置乐器参数的 DeviceParam 自动化在实时引擎与离线渲染中尚未求值；该泳道不会改变声音",
            "hint": "改用静态设备参数或可自动化的效果器参数；渲染报告的 automation residualReason 也会标记该泳道未消费",
        }));
    });
    warnings
}

/// SendGain 路由边被断开/随删轨移除时，指向这些边的宏映射也会被级联清理；
/// 逐条点名所属轨、宏下标与边身份，apply 与 dryRun 共用本函数。
fn send_gain_macro_mapping_warnings(
    project: &YebanProjectV1,
    removed_edges: &BTreeSet<EntityId>,
    reason: &str,
    removed_track_id: Option<EntityId>,
) -> Vec<Value> {
    let mut warnings = Vec::new();
    if removed_edges.is_empty() {
        return warnings;
    }
    for (macro_track_id, macro_track) in &project.tracks {
        for (macro_index, macro_parameter) in macro_track.macros.iter().enumerate() {
            for mapping in &macro_parameter.mappings {
                let yeban_model::project::AutomationTarget::SendGain { edge_id, .. } =
                    mapping.target
                else {
                    continue;
                };
                if !removed_edges.contains(&edge_id) {
                    continue;
                }
                let mut warning = serde_json::json!({
                    "code": "macroMappingAffected",
                    "reason": reason,
                    "trackId": macro_track_id.to_canonical_string(),
                    "macroIndex": macro_index,
                    "macroName": macro_parameter.name,
                    "edgeId": edge_id.to_canonical_string(),
                    "mappingTarget": format!("{:?}", mapping.target),
                    "hint": if removed_track_id.is_some() {
                        "删除该音轨会级联移除宏中指向其 SendGain 路由边的映射；撤销可恢复，重连边不会自动恢复该映射，需要重新设置"
                    } else {
                        "断开该路由边会级联移除宏中指向它的 SendGain 映射；重连不会恢复该映射，需要重新设置"
                    },
                });
                if let Some(removed_track_id) = removed_track_id {
                    warning["removedTrackId"] =
                        serde_json::json!(removed_track_id.to_canonical_string());
                }
                warnings.push(warning);
            }
        }
    }
    warnings
}

/// 设备增删/移动或路由断开会移除/重排现有自动化泳道（ISS-MXX6BMSD / ISS-MXX4R366）：
/// 逐条响亮告警，避免 owner 在未知情况下丢掉自动化或让泳道悄悄改指其他参数。
fn automation_lane_impact_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| match op {
        Op::DisconnectRouting { edge_id, .. } => {
            for (track_id, track) in &project.tracks {
                for target in track.automation_lanes.keys() {
                    if let yeban_model::project::AutomationTarget::SendGain {
                        edge_id: lane_edge,
                        ..
                    } = target
                        && lane_edge == edge_id
                    {
                        warnings.push(serde_json::json!({
                            "code": "automationLaneAffected",
                            "reason": "edgeDisconnected",
                            "trackId": track_id.to_canonical_string(),
                            "edgeId": edge_id.to_canonical_string(),
                            "laneTarget": format!("{target:?}"),
                            "hint": "断开该路由边会删除/失效其 SendGain 自动化泳道；重连不会恢复这条泳道，需要重新创建",
                        }));
                    }
                }
            }
            let mut edges = BTreeSet::new();
            edges.insert(*edge_id);
            warnings.extend(send_gain_macro_mapping_warnings(
                project,
                &edges,
                "edgeDisconnected",
                None,
            ));
        }
        Op::RemoveDevice {
            track_id,
            slot_index,
            ..
        } => {
            if let Some(track) = project.tracks.get(track_id) {
                for target in track.automation_lanes.keys() {
                    if let yeban_model::project::AutomationTarget::DeviceParam {
                        track_id: lane_track,
                        slot_index: lane_slot,
                        ..
                    } = target
                        && lane_track == track_id
                        && lane_slot >= slot_index
                    {
                        warnings.push(serde_json::json!({
                            "code": "automationLaneAffected",
                            "reason": if lane_slot == slot_index { "targetDeviceRemoved" } else { "deviceSlotShifted" },
                            "trackId": track_id.to_canonical_string(),
                            "removedSlot": slot_index,
                            "laneSlot": lane_slot,
                            "laneTarget": format!("{target:?}"),
                            "hint": "删除设备会移除命中同一槽位的 DeviceParam 泳道，并使其后槽位的自动化重新指向新槽位参数",
                        }));
                    }
                }
                let removed_device_id = track
                    .devices
                    .get(*slot_index)
                    .map(|device| device.id.to_canonical_string());
                for (macro_track_id, macro_track) in &project.tracks {
                    for (macro_index, macro_parameter) in macro_track.macros.iter().enumerate() {
                        for mapping in &macro_parameter.mappings {
                            let yeban_model::project::AutomationTarget::DeviceParam {
                                track_id: target_track,
                                slot_index: target_slot,
                                ..
                            } = mapping.target
                            else {
                                continue;
                            };
                            if target_track != *track_id || target_slot != *slot_index {
                                continue;
                            }
                            let mut warning = serde_json::json!({
                                "code": "macroMappingAffected",
                                "reason": "targetDeviceRemoved",
                                "trackId": macro_track_id.to_canonical_string(),
                                "macroIndex": macro_index,
                                "macroName": macro_parameter.name,
                                "targetTrackId": track_id.to_canonical_string(),
                                "removedSlot": slot_index,
                                "mappingTarget": format!("{:?}", mapping.target),
                                "hint": "删除该设备会级联移除宏中指向它的 DeviceParam 映射；撤销可恢复，重新插入设备不会自动恢复映射，需要重新设置",
                            });
                            if let Some(device_id) = &removed_device_id {
                                warning["deviceId"] = Value::from(device_id.clone());
                            }
                            warnings.push(warning);
                        }
                    }
                }
            }
        }
        Op::InsertDevice {
            track_id,
            slot_index,
            ..
        } => {
            if let Some(track) = project.tracks.get(track_id) {
                for target in track.automation_lanes.keys() {
                    if let yeban_model::project::AutomationTarget::DeviceParam {
                        track_id: lane_track,
                        slot_index: lane_slot,
                        ..
                    } = target
                        && lane_track == track_id
                        && lane_slot >= slot_index
                    {
                        warnings.push(serde_json::json!({
                            "code": "automationLaneAffected",
                            "reason": "deviceSlotShifted",
                            "trackId": track_id.to_canonical_string(),
                            "insertedSlot": slot_index,
                            "laneSlot": lane_slot,
                            "laneTarget": format!("{target:?}"),
                            "hint": "前置插入设备会改变其后槽位编号，现有 DeviceParam 自动化可能改指另一台设备/参数",
                        }));
                    }
                }
            }
        }
        Op::RemoveTrack { track_id, .. } => {
            if let Some(track) = project.tracks.get(track_id) {
                for target in track.automation_lanes.keys() {
                    warnings.push(serde_json::json!({
                        "code": "automationLaneAffected",
                        "reason": "trackRemoved",
                        "trackId": track_id.to_canonical_string(),
                        "laneTarget": format!("{target:?}"),
                        "hint": "删除音轨会连同其全部自动化泳道一并移除；撤销可恢复",
                    }));
                }
            }
            // ISS-MYA7PGBE-165754：存活轨上指向被删轨 incident 边的
            // SendGain 泳道随删轨级联删除，逐条披露（apply 与 dryRun
            // 同源于本函数），不得静默悬空或静默删除。
            let incident_edges: BTreeSet<_> = project
                .routing_graph
                .edges
                .values()
                .filter(|edge| edge.source_node == *track_id || edge.destination_node == *track_id)
                .map(|edge| edge.id)
                .collect();
            for (other_id, other) in &project.tracks {
                if other_id == track_id {
                    continue;
                }
                for target in other.automation_lanes.keys() {
                    if let yeban_model::project::AutomationTarget::SendGain {
                        edge_id: lane_edge,
                        ..
                    } = target
                        && incident_edges.contains(lane_edge)
                    {
                        warnings.push(serde_json::json!({
                            "code": "automationLaneAffected",
                            "reason": "sendEdgeTrackRemoved",
                            "trackId": other_id.to_canonical_string(),
                            "removedTrackId": track_id.to_canonical_string(),
                            "edgeId": lane_edge.to_canonical_string(),
                            "laneTarget": format!("{target:?}"),
                            "hint": "删除该音轨会级联删除存活轨上指向其路由边的 SendGain 自动化泳道；撤销可恢复，重连边不会恢复这条泳道，需要重新创建",
                        }));
                    }
                }
            }
            warnings.extend(send_gain_macro_mapping_warnings(
                project,
                &incident_edges,
                "sendEdgeTrackRemoved",
                Some(*track_id),
            ));
        }
        Op::MoveDevice {
            track_id,
            from_slot,
            to_slot,
        } if from_slot != to_slot => {
            if let Some(track) = project.tracks.get(track_id) {
                let low = (*from_slot).min(*to_slot);
                let high = (*from_slot).max(*to_slot);
                for target in track.automation_lanes.keys() {
                    if let yeban_model::project::AutomationTarget::DeviceParam {
                        track_id: lane_track,
                        slot_index: lane_slot,
                        ..
                    } = target
                        && lane_track == track_id
                        && *lane_slot >= low
                        && *lane_slot <= high
                    {
                        warnings.push(serde_json::json!({
                            "code": "automationLaneAffected",
                            "reason": "deviceSlotShifted",
                            "trackId": track_id.to_canonical_string(),
                            "fromSlot": from_slot,
                            "toSlot": to_slot,
                            "laneSlot": lane_slot,
                            "laneTarget": format!("{target:?}"),
                            "hint": "移动设备会改变相关槽位编号，现有 DeviceParam 自动化可能改指另一台设备/参数",
                        }));
                    }
                }
            }
        }
        _ => {}
    });
    warnings
}

/// `setRoutingGain` 写的静态边增益若被启用的 `SendGain` 自动化泳道覆盖，
/// 渲染时静态值不会生效（ISS-MXWMKMAL-47B534）—— 响亮告警而不是静默遮蔽。
fn routing_gain_shadow_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::SetRoutingGain { edge_id, .. } = op else {
            return;
        };
        for (track_id, track) in &project.tracks {
            for lane in track.automation_lanes.values() {
                if !lane.read_enabled || lane.points.is_empty() {
                    continue;
                }
                if let yeban_model::project::AutomationTarget::SendGain {
                    edge_id: lane_edge, ..
                } = lane.target
                    && lane_edge == *edge_id
                {
                    warnings.push(serde_json::json!({
                        "code": "routingGainShadowedByAutomation",
                        "edgeId": edge_id.to_canonical_string(),
                        "trackId": track_id.to_canonical_string(),
                        "laneTarget": format!("{:?}", lane.target),
                        "hint": "该发送边存在启用的 SendGain 自动化泳道：渲染以泳道值为准，静态 gain_db 不会生效；请改写自动化点或关闭/清空该泳道",
                    }));
                }
            }
        }
    });
    warnings
}

/// `setRoutingGain value:null` 清除既有静态增益即把发送边重置回单位增益
/// （T-FIX-2020989 / ISS-MYBHLJUO-4CFD35）—— 回执逐边点名被清掉的旧值与
/// 生效的 0 dB，不得以空 warnings 静默重置。数值写入与 null→null 同值
/// no-op 不报（后者根本不进 ops）。
fn routing_gain_reset_warnings(ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::SetRoutingGain {
            edge_id,
            old_gain_db: Some(previous),
            new_gain_db: None,
        } = op
        else {
            return;
        };
        warnings.push(serde_json::json!({
            "code": "routingGainResetToUnity",
            "edgeId": edge_id.to_canonical_string(),
            "previousGainDb": previous,
            "effectiveGainDb": 0.0,
            "hint": "setRoutingGain value:null 已清除该发送边的静态增益并重置回单位增益（0 dB）；要恢复旧值请显式写回 previousGainDb",
        }));
    });
    warnings
}

/// `connectRouting` 若让同一源节点到主总线出现多条音频路径，渲染会把信号按各路径
/// 增益分别相加（翻倍/三倍）—— 响亮告警而不是让用户以电平异常去猜。
fn routing_parallel_path_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    fn count_paths(
        graph: &yeban_model::RoutingGraph,
        node: yeban_model::EntityId,
        target: yeban_model::EntityId,
        visited: &mut Vec<yeban_model::EntityId>,
        limit: usize,
    ) -> usize {
        if node == target {
            return 1;
        }
        if visited.contains(&node) || visited.len() >= limit {
            return 0;
        }
        visited.push(node);
        let mut count = 0usize;
        for edge in graph.edges.values() {
            if edge.kind == yeban_model::RoutingKind::Sidechain || edge.source_node != node {
                continue;
            }
            count += count_paths(graph, edge.destination_node, target, visited, limit);
            if count >= limit {
                break;
            }
        }
        visited.pop();
        count
    }

    let master = project.master_bus_track_id;
    let mut warnings = Vec::new();
    let mut seen: Vec<yeban_model::EntityId> = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::ConnectRouting { edge } = op else {
            return;
        };
        if edge.kind == yeban_model::RoutingKind::Sidechain || seen.contains(&edge.source_node) {
            return;
        }
        let paths = count_paths(
            &project.routing_graph,
            edge.source_node,
            master,
            &mut Vec::new(),
            4,
        );
        if paths < 2 {
            return;
        }
        seen.push(edge.source_node);
        warnings.push(serde_json::json!({
            "code": "routingParallelPathsSum",
            "sourceNode": edge.source_node.to_canonical_string(),
            "destinationNode": master.to_canonical_string(),
            "parallelPathCount": paths,
            "hint": "该源节点到主总线存在多条有向音频路径（TrackToBus/SendToAux 并行），渲染会把同一信号按每条路径分别相加，电平可能翻倍/三倍；请断开旧路径或确认这就是所需叠加",
        }));
    });
    warnings
}

/// ISS-MXXZN7CB：`setParam` 目标上存在启用的自动化泳道时静态值会被遮蔽，
/// 渲染以泳道为准；旧实现 warnings=[]。逐条响亮告警。泳道未在离线渲染
/// 生效时改报 static-wins（ISS-MYAC8608-DC03DE），不误报遮蔽。
/// ISS-MYAD496K-C42B9A：泳道 `readEnabled=false` 时写的静态值只是暂时
/// 生效，重新打开读取会被泳道值再次遮蔽 —— 同样逐条披露泳道与两值，
/// 不等到重新启用那一刻才让用户猜。
fn parameter_shadow_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    let mut seen: Vec<(
        yeban_model::EntityId,
        yeban_model::project::AutomationTarget,
    )> = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::SetParam {
            target, new_val, ..
        } = op
        else {
            return;
        };
        for (track_id, track) in &project.tracks {
            let Some(lane) = track.automation_lanes.get(target) else {
                continue;
            };
            if lane.points.is_empty() {
                continue;
            }
            if seen.contains(&(track_id.to_owned(), target.to_owned())) {
                continue;
            }
            seen.push((track_id.to_owned(), target.to_owned()));
            // 只有泳道真在离线渲染生效时静态值才被遮蔽；未生效时渲染以
            // 静态值为准（static wins），不得误报 shadow，须点名真实原因
            // （如设备旁路 bypass）（ISS-MYAC8608-DC03DE）。
            let status = render::offline_lane_status(project, target);
            if status.supported && lane.read_enabled {
                warnings.push(serde_json::json!({
                    "code": "parameterShadowedByAutomation",
                    "trackId": track_id.to_canonical_string(),
                    "laneTarget": format!("{target:?}"),
                    "staticValue": new_val,
                    "automationValue": lane.value_at(0),
                    "hint": "该参数存在启用的自动化泳道：渲染以泳道值为准，静态 setParam 值会被遮蔽；请改写自动化点、清空泳道或关闭 readEnabled",
                }));
            } else if status.supported {
                // readEnabled=false：静态值暂时生效，但重新打开读取后
                // 泳道值会再次遮蔽它（ISS-MYAD496K-C42B9A）。
                warnings.push(serde_json::json!({
                    "code": "parameterShadowedByAutomation",
                    "reason": "laneReadDisabled",
                    "trackId": track_id.to_canonical_string(),
                    "laneTarget": format!("{target:?}"),
                    "staticValue": new_val,
                    "automationValue": lane.value_at(0),
                    "hint": format!(
                        "该参数的自动化泳道 readEnabled=false：静态值 {new_val} 暂时生效，但重新打开 readEnabled 后泳道值 {:?} 将再次遮蔽它；请改写自动化点、清空泳道，或确认重新启用时以泳道为准",
                        lane.value_at(0)
                    ),
                }));
            } else if lane.read_enabled {
                let reason = status
                    .residual
                    .map_or("notApplied", yeban_render::automation::LaneResidual::as_str);
                let bypassed =
                    status.residual == Some(yeban_render::automation::LaneResidual::DeviceBypassed);
                warnings.push(serde_json::json!({
                    "code": "automationLaneNotAppliedStaticWins",
                    "trackId": track_id.to_canonical_string(),
                    "laneTarget": format!("{target:?}"),
                    "staticValue": new_val,
                    "reason": reason,
                    "hint": if bypassed {
                        "该设备已被旁路 (bypassed)：自动化泳道未在离线渲染生效，渲染以静态 setParam 值为准 (static wins)，泳道值不会遮蔽它；请先取消旁路 (un-bypass) 泳道才会生效"
                    } else {
                        "自动化泳道未在离线渲染生效：渲染以静态 setParam 值为准 (static wins)，泳道值不会遮蔽它；请改用可在离线渲染落点的目标"
                    },
                }));
            }
        }
    });
    warnings
}

/// ISS-MYAD496K-C42B9A：把一条有点的泳道从 `readEnabled=false` 重新
/// 打开时，泳道值立刻再次遮蔽静态值（可能正是关闭期间刚写的那个）；
/// 旧实现 warnings=[] 静默生效。逐条披露泳道、静态值与泳道值。泳道
/// 未在离线渲染生效时改报 static-wins，不误报遮蔽。
fn automation_lane_reenable_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    let mut seen: Vec<yeban_model::project::AutomationTarget> = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::SetAutomationLane {
            target,
            old_lane: Some(old_lane),
            new_lane,
        } = op
        else {
            return;
        };
        if old_lane.read_enabled || !new_lane.read_enabled || new_lane.points.is_empty() {
            return;
        }
        if seen.contains(target) {
            return;
        }
        seen.push(*target);
        let static_value = target.static_value(project).ok();
        let automation_value = new_lane.value_at(0);
        let status = render::offline_lane_status(project, target);
        if status.supported {
            warnings.push(serde_json::json!({
                "code": "parameterShadowedByAutomation",
                "reason": "laneReenabled",
                "trackId": target.track_id().to_canonical_string(),
                "laneTarget": format!("{target:?}"),
                "staticValue": static_value,
                "automationValue": automation_value,
                "hint": format!(
                    "已重新打开该泳道的 readEnabled：泳道值 {automation_value:?} 立刻遮蔽静态值 {static_value:?}，渲染以泳道为准；如需静态值生效请关闭 readEnabled、改写自动化点或清空泳道"
                ),
            }));
        } else {
            let reason = status
                .residual
                .map_or("notApplied", yeban_render::automation::LaneResidual::as_str);
            warnings.push(serde_json::json!({
                "code": "automationLaneNotAppliedStaticWins",
                "reason": reason,
                "trackId": target.track_id().to_canonical_string(),
                "laneTarget": format!("{target:?}"),
                "staticValue": static_value,
                "automationValue": automation_value,
                "hint": "已重新打开该泳道的 readEnabled，但泳道未在离线渲染生效：渲染以静态值为准 (static wins)，泳道值不会遮蔽它",
            }));
        }
    });
    warnings
}

/// 建同名片段的**可区分回执**（T-FIX-827）：本批 `AddClip` 的名字在池里已有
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

/// 一批 ops **引入**的章节名（新建或改名进入该名），按章节 id 折叠到
/// 本批内的最终名：先建 "Verse" 再改名 "Chorus" 不算引入 "Verse"；
/// 编辑既有同名章节（旧名 == 新名）不算引入，不重复警告。同名章节
/// 守卫的唯一判定口径，主线、pending 与合并预览共用。
fn section_name_introductions(ops: &[Op]) -> Vec<(EntityId, String)> {
    // (section id, final name in this batch, introduced a name)
    let mut folded: Vec<(EntityId, String, bool)> = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::SetSection {
            section_id,
            old_section,
            new_section,
        } = op
        else {
            return;
        };
        let introduced = old_section
            .as_ref()
            .is_none_or(|old| old.name != new_section.name);
        match folded.iter_mut().find(|(id, _, _)| id == section_id) {
            Some(entry) => {
                entry.1.clone_from(&new_section.name);
                entry.2 |= introduced;
            }
            None => folded.push((*section_id, new_section.name.clone(), introduced)),
        }
    });
    folded
        .into_iter()
        .filter(|(_, _, introduced)| *introduced)
        .map(|(id, name, _)| (id, name))
        .collect()
}

/// 建同名章节的**可区分回执**（ISS-MY9ZPV3F-202752）：本批新建
/// `SetSection` 的名字在工程里已有另一个章节时披露。`sectionName` 是
/// 按名寻址的标识（removeSection/setSection），同名使名字寻址歧义，
/// 与同名片段同一理由，不得只报片段不报章节。
fn same_name_section_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    section_name_introductions(ops)
        .into_iter()
        .filter_map(|(section_id, name)| {
            let same: Vec<String> = project
                .sections
                .values()
                .filter(|section| section.name == name && section.id != section_id)
                .map(|section| section.id.to_canonical_string())
                .collect();
            (!same.is_empty()).then(|| {
                serde_json::json!({
                    "code": "sameNameSection",
                    "sectionName": name,
                    "sectionId": section_id.to_canonical_string(),
                    "sameNameSectionIds": same,
                    "hint": "工程里已有同名章节, sectionName 不再能唯一指代它; 用 sectionId 寻址, 或改名后再建",
                })
            })
        })
        .collect()
}

/// 本批引入的章节名与**未合并提案**引入的同名章节相撞时披露
/// （T-FIX-2021411 / ISS-MYCNAUQ9-725953）：pending 提案不在主线工程
/// 里，只看主线的 `same_name_section_warnings` 看不见它，主线
/// autoMerge 建同名章节曾报 `warnings=[]`，重复名要等 pending 合并后
/// 才警告。创建回执（主线直建与新建 pending 共用）必须在重复创建前
/// 响亮披露，与主线同名守卫同一 `sameNameSection` 口径。
fn pending_same_name_section_warnings(domain: &Domain, ops: &[Op]) -> Vec<Value> {
    let introductions = section_name_introductions(ops);
    if introductions.is_empty() {
        return Vec::new();
    }
    let open = domain.open_proposals();
    if open.is_empty() {
        return Vec::new();
    }
    let pending: Vec<(String, Vec<(EntityId, String)>)> = open
        .iter()
        .map(|record| {
            let pending_ops: Vec<Op> = record
                .ops
                .iter()
                .map(|stamped| stamped.op.clone())
                .collect();
            (
                record.id.to_canonical_string(),
                section_name_introductions(&pending_ops),
            )
        })
        .filter(|(_, names)| !names.is_empty())
        .collect();
    introductions
        .into_iter()
        .filter_map(|(section_id, name)| {
            let mut same_ids: Vec<String> = Vec::new();
            let mut proposal_ids: Vec<String> = Vec::new();
            for (proposal_id, names) in &pending {
                for (pending_id, pending_name) in names {
                    if *pending_name == name && *pending_id != section_id {
                        let pending_id = pending_id.to_canonical_string();
                        if !same_ids.contains(&pending_id) {
                            same_ids.push(pending_id);
                        }
                        if !proposal_ids.contains(proposal_id) {
                            proposal_ids.push(proposal_id.clone());
                        }
                    }
                }
            }
            (!same_ids.is_empty()).then(|| {
                serde_json::json!({
                    "code": "sameNameSection",
                    "sectionName": name,
                    "sectionId": section_id.to_canonical_string(),
                    "sameNameSectionIds": same_ids,
                    "pendingProposalIds": proposal_ids,
                    "hint": "未合并提案里已有同名章节, 该提案合并后 sectionName 不再能唯一指代它; 用 sectionId 寻址, 或改名后再建, 或先处置该 pending 提案",
                })
            })
        })
        .collect()
}

/// 建同名场景的**可区分回执**（ISS-MYCGWKMQ-CC14D5）：与同名章节
/// 同一口径——本批新建或改名 `SetScene` 的名字在工程里已有另一个
/// 场景时披露。直接创建与 pending 提案合并都走 `proposal_warnings`，
/// 故两条路径同报；场景名不再能唯一指代它，不得只报章节不报场景。
fn same_name_scene_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::SetScene {
            scene_id,
            old_scene,
            new_scene,
        } = op
        else {
            return;
        };
        // Only creation or a rename into the collision is new ambiguity;
        // editing an already-duplicated scene under its existing name
        // does not re-warn on every unrelated change.
        if old_scene
            .as_ref()
            .is_some_and(|old| old.name == new_scene.name)
        {
            return;
        }
        let same: Vec<String> = project
            .scenes
            .values()
            .filter(|scene| scene.name == new_scene.name && scene.id != *scene_id)
            .map(|scene| scene.id.to_canonical_string())
            .collect();
        if same.is_empty() {
            return;
        }
        warnings.push(serde_json::json!({
            "code": "sameNameScene",
            "sceneName": new_scene.name,
            "sceneId": scene_id.to_canonical_string(),
            "sameNameSceneIds": same,
            "hint": "工程里已有同名场景, 场景名不再能唯一指代它; 用 sceneId 寻址, 或改名后再建",
        }));
    });
    warnings
}

/// 本批 `SetClipPlacementFade` 触及的轨道上，当前仍存在的包含式重叠。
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
        let track = some_or_continue!(project.tracks.get(&track_id));
        let mut entries: Vec<(EntityId, u64, u64, yeban_model::clip_fade::ClipFadeInterval)> =
            Vec::new();
        for placement in track.clips.values() {
            if !project.placement_is_audible(placement) {
                continue;
            }
            let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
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
fn sampler_binding_warnings_for_changed_tracks(
    domain: &Domain,
    before: &YebanProjectV1,
    after: &YebanProjectV1,
) -> Vec<embed_samples::MissingSample> {
    let project_path = domain.active_path().unwrap_or_else(|| Path::new("."));
    let mut out = Vec::new();
    for (track_id, track) in &after.tracks {
        let sampler = some_or_continue!(track.sampler.as_ref());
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
    let project = some_or_return!(domain.active_project(), Vec::new());
    let mut simulated = project.clone();
    let batch = Op::Batch {
        ops: ops.to_vec(),
        description: String::new(),
    };
    if batch.apply(&mut simulated).is_err() {
        return Vec::new();
    }
    sampler_binding_warnings_for_changed_tracks(domain, project, &simulated)
}

/// [`Fault`] 的人读文本（领域失败取 `message`，实现级状况取 JSON-RPC 报文）。
fn fault_message(fault: &Fault) -> String {
    match fault {
        Fault::Domain { message, .. } => message.clone(),
        Fault::Impl { error } => error.message.clone(),
    }
}

/// 缺样本项 → 响应里的 `{count, items[]}`（保存侧 `missingSamples` 与提案侧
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
        if !project.placement_is_audible(placement) {
            continue;
        }
        let Some(clip) = project.clip_pool.get(&placement.clip_id) else {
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
fn device_on_silent_track_warnings(project: &YebanProjectV1, ops: &[Op]) -> Vec<Value> {
    let mut warnings = Vec::new();
    walk_ops(ops, &mut |op| {
        let Op::InsertDevice {
            track_id, device, ..
        } = op
        else {
            return;
        };
        let track = some_or_return!(project.tracks.get(track_id));
        if track.id == project.master_bus_track_id {
            return;
        }
        if !device.bypassed
            && device.kind == DeviceKind::InternalInstrument
            && track.sampler.is_none()
        {
            let existing_active = track
                .devices
                .iter()
                .filter(|d| {
                    d.id != device.id && !d.bypassed && d.kind == DeviceKind::InternalInstrument
                })
                .count();
            if existing_active > 0 {
                warnings.push(serde_json::json!({
                    "code": "multipleInternalInstruments",
                    "trackId": track.id.to_canonical_string(),
                    "track": track.name.clone(),
                    "deviceId": device.id.to_canonical_string(),
                    "deviceName": device.name.clone(),
                    "existingCount": existing_active,
                    "hint": "only the first non-bypassed InternalInstrument on a track produces sound; remove or bypass the extra instrument",
                }));
            }
        }
        let survey = survey_track_playable(project, track);
        if survey.sounding_placements > 0 {
            return;
        }
        if track_has_sounding_upstream(project, track.id, &mut BTreeSet::new()) {
            return;
        }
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
fn merge_persistence_receipt(domain: &Domain) -> (bool, Value) {
    let persisted = !domain.is_dirty();
    let next_step = if persisted {
        Value::Null
    } else {
        serde_json::json!({
            "action": domain.locale().render(Msg::MergePersistenceNextStep, &[]),
            "tool": "yeban_save_project",
            "arguments": {},
        })
    };
    (persisted, next_step)
}
/// 可无克隆预检：全部为 transport/loop/section/frozen 操作，且同一目标在批内只出现一次
/// （避免后续 op 的 old_* 前提依赖前序 op 的中间态）。
fn ops_precheckable_without_clone(ops: &[Op]) -> bool {
    if !yeban_model::ops::ops_are_structural_safe(ops) {
        return false;
    }
    fn visit(
        ops: &[Op],
        seen: &mut std::collections::BTreeSet<String>,
        section_ops: &mut usize,
    ) -> bool {
        ops.iter().all(|op| match op {
            Op::Batch { ops, .. } => visit(ops, seen, section_ops),
            Op::SetTransportConfig { .. } => seen.insert("transport".to_owned()),
            Op::SetTrackFrozen { track_id, .. } => seen.insert(format!("frozen:{track_id}")),
            Op::SetClipPlacementLoop {
                track_id,
                placement_id,
                ..
            } => seen.insert(format!("loop:{track_id}:{placement_id}")),
            Op::SetSection { section_id, .. } | Op::RemoveSection { section_id, .. } => {
                // 多条 section 操作之间可能互相重叠/依赖前序结果，退回完整克隆探针。
                *section_ops += 1;
                *section_ops <= 1 && seen.insert(format!("section:{section_id}"))
            }
            _ => false,
        })
    }
    visit(ops, &mut std::collections::BTreeSet::new(), &mut 0usize)
}

/// Conservative allowlist: returns `false` only for ops known NOT to mutate `clip_pool`
/// or note contents, so `clip_digest_cache` can be safely reused across merges.
fn ops_touch_clip_pool(ops: &[Op]) -> bool {
    ops.iter().any(|op| match op {
        Op::Batch { ops, .. } => ops_touch_clip_pool(ops),
        Op::AddClipPlacement { .. }
        | Op::RemoveClipPlacement { .. }
        | Op::SetDeviceBypassed { .. }
        | Op::SetPluginBinding { .. }
        | Op::SetDeviceIrAsset { .. }
        | Op::SetDeviceName { .. }
        | Op::SetClipPlacementDuration { .. }
        | Op::SetClipPlacementMuted { .. }
        | Op::SetClipPlacementSolo { .. }
        | Op::SetClipPlacementOffset { .. }
        | Op::SetClipPlacementSourceStart { .. }
        | Op::SetClipPlacementLoop { .. }
        | Op::SetClipPlacementFade { .. }
        | Op::SetClipPlacementCue { .. }
        | Op::MoveClipPlacement { .. }
        | Op::MoveClipPlacementToTrack { .. }
        | Op::AddTrack { .. }
        | Op::RemoveTrack { .. }
        | Op::MoveTrack { .. }
        | Op::ConnectRouting { .. }
        | Op::DisconnectRouting { .. }
        | Op::AddRoutingNode { .. }
        | Op::RemoveRoutingNode { .. }
        | Op::SetRoutingGain { .. }
        | Op::InsertDevice { .. }
        | Op::RemoveDevice { .. }
        | Op::MoveDevice { .. }
        | Op::SetParam { .. }
        | Op::SetDeviceParams { .. }
        | Op::SetTrackMute { .. }
        | Op::SetTransportConfig { .. }
        | Op::SetAudioConfig { .. }
        | Op::SetRngSeed { .. }
        | Op::SetTempo { .. }
        | Op::SetAuthor { .. }
        | Op::SetTitle { .. }
        | Op::SetDescription { .. }
        | Op::SetTags { .. }
        | Op::SetLyrics { .. }
        | Op::SetTimeSignature { .. }
        | Op::SetTempoPoint { .. }
        | Op::SetTimeSignaturePoint { .. }
        | Op::SetKeySignature { .. }
        | Op::SetAsset { .. }
        | Op::RemoveAsset { .. }
        | Op::SetTrackColor { .. }
        | Op::SetTrackSampler { .. }
        | Op::SetTrackLaneChains { .. }
        | Op::SetTrackPreset { .. }
        | Op::SetTrackName { .. }
        | Op::SetTrackSolo { .. }
        | Op::SetTrackSoloSafe { .. }
        | Op::SetTrackFolder { .. }
        | Op::SetTrackCollapsed { .. }
        | Op::SetTrackArmed { .. }
        | Op::SetTrackFrozen { .. }
        | Op::SetTrackDelay { .. }
        | Op::SetTrackInputRouting { .. }
        | Op::SetTrackTune { .. }
        | Op::SetTrackMidiProgram { .. }
        | Op::SetTrackPolarity { .. }
        | Op::SetMacro { .. }
        | Op::SetMacroMappings { .. }
        | Op::SetTrackMacros { .. }
        | Op::SetAutomationPoint { .. }
        | Op::RemoveAutomationPoint { .. }
        | Op::SetAutomationLane { .. }
        | Op::RemoveAutomationLane { .. }
        | Op::SetSection { .. }
        | Op::RemoveSection { .. }
        | Op::SetScene { .. }
        | Op::RemoveScene { .. }
        | Op::AddPlaybackMarker { .. }
        | Op::DeletePlaybackMarker { .. }
        | Op::RenamePlaybackMarker { .. }
        | Op::SetChords { .. }
        | Op::SetModRoute { .. }
        | Op::RemoveModRoute { .. } => false,
        _ => true,
    })
}

fn current_project_path(domain: &Domain) -> &Path {
    domain
        .active
        .as_ref()
        .map_or(Path::new(""), |active| active.path.as_path())
}

/// 提案快路径共享的提交骨架：建提案分支/记录、一次合并提交、回收提案分支。
/// 与 [`apply_propose`] + [`apply_merge`] 使用同一套提交/撤销/裁剪原语，
/// 但不克隆工程做合并探针；调用方须在进入前完成与变更集等价的校验。
struct FastCommitResult {
    proposal_id: EntityId,
    merge_commit: EntityId,
    message: String,
}

/// T-FIX-2020903: undo a just-created fast-path proposal after a failed
/// autoMerge so the failed batch is atomic — no open proposal record, no
/// proposal branch, and no proposal head commit inflating
/// `historyCommits`. The head commit is a fresh leaf (nothing can parent
/// on it yet), so removing it plus its depth entry restores the graph;
/// the project itself is already rolled back by `commit_merge`.
fn rollback_fast_proposal(
    domain: &mut Domain,
    proposal_id: EntityId,
    branch: &str,
    head_commit: Option<EntityId>,
) {
    domain.proposals.remove(&proposal_id);
    domain.restore_active_branch();
    let graph = domain.graph.make_mut();
    graph.remove_branch(branch);
    if let Some(head_commit) = head_commit {
        graph.commits.remove(&head_commit);
        graph.depths.remove(&head_commit);
    }
}

fn commit_fast_proposal(
    domain: &mut Domain,
    draft: &ProposalDraft,
    merge_commit_message: Option<String>,
) -> Result<FastCommitResult, Fault> {
    // Reject an oversized batch before creating anything (T-FIX-2020903):
    // this check used to run after the proposal was already recorded.
    undo_session::check_batch_size(draft.ops.len()).map_err(undo_refusal_to_fault)?;
    let open_count = domain.open_proposals().len();
    if open_count >= MAX_OPEN_PROPOSALS {
        return Err(fault_json!(
            conflict,
            format!(
                "未合并提案已达上限 {MAX_OPEN_PROPOSALS}（当前 {open_count} 个），拒绝新建提案；先合并或拒绝既有提案"
            ),
            "reason": "tooManyOpenProposals",
            "openCount": open_count,
            "limit": MAX_OPEN_PROPOSALS,
            "hint": "用 yeban_list_proposals 查看未合并提案，yeban_merge_proposal 合并或 yeban_reject_proposal 拒绝后再建"
        ));
    }
    let now_ms = domain.now_ms();
    let proposal_id = EntityId::new();
    let branch = format!(
        "{PROPOSAL_BRANCH_PREFIX}{}",
        proposal_id.to_canonical_string()
    );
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
        let graph = domain.graph.make_mut();
        graph
            .create_branch(branch.clone(), &draft.base_commit)
            .map_err(|failure| error::from_model("proposal branch", &failure))?;
        match graph.append(
            CommitDraft::new(
                EntityId::new(),
                branch.clone(),
                AGENT_NAME,
                draft.title.clone(),
            )
            .with_created_at(now_ms)
            .with_ops(stamped.clone()),
        ) {
            Ok(head_commit) => head_commit,
            Err(failure) => {
                // Do not strand the just-created proposal branch.
                rollback_fast_proposal(domain, proposal_id, &branch, None);
                return Err(error::from_model("proposal branch", &failure));
            }
        }
    };
    domain.restore_active_branch();
    let record = Proposal {
        id: proposal_id,
        branch: branch.clone(),
        kind: draft.kind,
        title: draft.title.clone(),
        description: draft.description.clone(),
        status: ProposalStatus::Open,
        base_commit: draft.base_commit,
        base_undone: draft.base_undone,
        head_commit,
        merge_commit: None,
        ops: stamped,
        created_at: now_ms,
        created_seq: domain.next_proposal_created_seq(),
        resolved_at: None,
        resolution: None,
        base_device_chains: domain
            .active_project()
            .map(proposal::capture_device_chains)
            .unwrap_or_default(),
        base_routing_edges: domain
            .active_project()
            .map(proposal::capture_routing_edges)
            .unwrap_or_default(),
        base_clip_note_ids: domain
            .active_project()
            .map(proposal::capture_clip_note_ids)
            .unwrap_or_default(),
        base_transform_clip_ids: draft.base_transform_clip_ids.clone(),
    };
    domain.proposals.insert(proposal_id, record);
    let message = merge_commit_message.unwrap_or_else(|| format!("merge proposal {proposal_id}"));
    let ops = draft.ops.clone();
    let added_ids: Vec<EntityId> = draft
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::AddClipPlacement { placement, .. } => Some(placement.id),
            _ => None,
        })
        .collect();
    let merge_result = {
        let Domain {
            active,
            graph,
            undo,
            ..
        } = domain;
        match active.as_mut() {
            None => Err(no_active_project()),
            Some(active) => {
                *active.cached_digest.borrow_mut() = None;
                if let Some(index) = active.entity_id_index.borrow_mut().as_mut() {
                    index.extend(added_ids.iter().copied());
                }
                let result = undo_session::commit_merge(
                    graph.make_mut(),
                    &mut active.project,
                    undo,
                    CommitRequest {
                        now_ms,
                        origin: OpOrigin::McpProposal {
                            proposal_id,
                            agent_name: AGENT_NAME.to_owned(),
                        },
                        message: message.clone(),
                        ops,
                    },
                    &[head_commit],
                )
                .map_err(undo_refusal_to_fault);
                match result {
                    Ok(merge_commit) => {
                        if now_ms > 0 {
                            active.project.metadata.modified_at_unix_ms = now_ms;
                        }
                        Ok(merge_commit)
                    }
                    Err(fault) => {
                        // The placement never landed; its id must not
                        // linger in the entity-id index either.
                        if let Some(index) = active.entity_id_index.borrow_mut().as_mut() {
                            for id in &added_ids {
                                index.remove(id);
                            }
                        }
                        Err(fault)
                    }
                }
            }
        }
    };
    let merge_commit = match merge_result {
        Ok(merge_commit) => merge_commit,
        Err(fault) => {
            // T-FIX-2020903: a failed fast autoMerge is atomic — remove
            // the proposal record, branch and head commit created above
            // instead of stranding an open conflict proposal.
            rollback_fast_proposal(domain, proposal_id, &branch, Some(head_commit));
            return Err(fault);
        }
    };
    domain.session_commits_depth = domain.session_commits_depth.saturating_add(1);
    if let Some(record) = domain.proposals.get_mut(&proposal_id) {
        record.status = ProposalStatus::Merged;
        record.merge_commit = Some(merge_commit);
        record.resolved_at = Some(now_ms);
        record.resolution = Some(message.clone());
    }
    domain.restore_active_branch();
    domain.graph.make_mut().remove_branch(&branch);
    prune_resolved_proposals(domain, proposal_id);
    Ok(FastCommitResult {
        proposal_id,
        merge_commit,
        message,
    })
}

/// 单写快路径的**变更集校验**（ISS-MY88NOJA-AE5998）：
/// 复刻全量 `YebanProjectV1::validate()` 中会被这些 op 影响的约束，
/// 但不遍历 clip pool / 全工程实体身份表。非法载荷仍响亮拒绝。
fn validate_fast_edit(project: &YebanProjectV1, ops: &[Op]) -> Result<(), Fault> {
    // 同批可多次改名/改色同一音轨：编译阶段已按序填好 old_*
    // （首条对基线、后续对前条结果），这里必须按同一顺序核对；
    // 逐条都对基线 precheck 会把第二条误报 OpStateMismatch/CONFLICT
    // 并让 `duplicateOperationTarget` 永远发不出来（ISS-MY72ORJ1-A176D3）。
    let mut names: BTreeMap<EntityId, String> = BTreeMap::new();
    let mut colors: BTreeMap<EntityId, Option<String>> = BTreeMap::new();
    for op in ops {
        match op {
            Op::AddClipPlacement { placement, .. } => {
                op.precheck(project)
                    .map_err(|failure| error::from_model("proposal simulation", &failure))?;
                if project
                    .tracks
                    .values()
                    .any(|track| track.clips.contains_key(&placement.id))
                {
                    return Err(error::from_model(
                        "proposal result validation",
                        &yeban_model::ModelError::DuplicateEntityId { id: placement.id },
                    ));
                }
                let entry = project.clip_pool.get(&placement.clip_id).ok_or_else(|| {
                    error::from_model(
                        "proposal result validation",
                        &yeban_model::ModelError::ClipNotFound {
                            id: placement.clip_id,
                        },
                    )
                })?;
                if matches!(entry.content, ClipContent::Midi { .. })
                    && (placement.fade_in_ticks.is_some() || placement.fade_out_ticks.is_some())
                {
                    return Err(error::from_model(
                        "proposal result validation",
                        &yeban_model::ModelError::ClipFadeOnMidiPlacement {
                            placement: placement.id,
                        },
                    ));
                }
            }
            Op::SetTrackName {
                track_id,
                old_name,
                new_name,
            } => {
                let current = match names.get(track_id) {
                    Some(current) => current.clone(),
                    None => project
                        .track(track_id)
                        .map_err(|failure| error::from_model("proposal simulation", &failure))?
                        .name
                        .clone(),
                };
                if current != *old_name {
                    return Err(error::from_model(
                        "proposal simulation",
                        &yeban_model::ModelError::OpStateMismatch { op: "SetTrackName" },
                    ));
                }
                names.insert(*track_id, new_name.clone());
            }
            Op::SetTrackColor {
                track_id,
                old_color,
                new_color,
            } => {
                let current = match colors.get(track_id) {
                    Some(current) => current.clone(),
                    None => project
                        .track(track_id)
                        .map_err(|failure| error::from_model("proposal simulation", &failure))?
                        .color
                        .clone(),
                };
                if current != *old_color {
                    return Err(error::from_model(
                        "proposal simulation",
                        &yeban_model::ModelError::OpStateMismatch {
                            op: "SetTrackColor",
                        },
                    ));
                }
                colors.insert(*track_id, new_color.clone());
            }
            _ => {
                return Err(fault_json!(
                    invalid_param,
                    format!("单写快路径不支持的操作: {}", op.name()),
                ));
            }
        }
    }
    Ok(())
}

/// Reject a merge whose `SetClipPlacementCue` ops would collide with a live
/// placement cue on the merged mainline state (ISS-MYCBZH3U-57709B). Pending
/// cue proposals were validated against their authoring base; merging them
/// after the mainline added a same-name/same-number cue must fail loudly
/// instead of persisting duplicate identifiers.
fn validate_merged_placement_cue_uniqueness(
    project: &YebanProjectV1,
    ops: &[Op],
    proposal_id: EntityId,
) -> Result<(), Fault> {
    let targeted: BTreeSet<EntityId> = ops
        .iter()
        .filter_map(|op| match op {
            Op::SetClipPlacementCue {
                placement_id,
                new_cue: Some(cue),
                ..
            } if !cue.is_empty() => Some(*placement_id),
            _ => None,
        })
        .collect();
    if targeted.is_empty() {
        return Ok(());
    }
    let live: BTreeSet<EntityId> = project
        .tracks
        .values()
        .flat_map(|track| track.clips.keys().copied())
        .collect();
    for target in &targeted {
        let Some(cue) = project.placement_cues.get(target) else {
            continue;
        };
        let target_number = yeban_model::PlacementCue::number_uniqueness_key(&cue.number);
        let target_name = notes::placement_cue_name_key(&cue.name);
        for (other_id, other) in &project.placement_cues {
            if other_id == target || !live.contains(other_id) {
                continue;
            }
            let same_number = target_number.is_some()
                && target_number == yeban_model::PlacementCue::number_uniqueness_key(&other.number);
            let same_name = !cue.name.trim().is_empty()
                && target_name == notes::placement_cue_name_key(&other.name);
            if !same_number && !same_name {
                continue;
            }
            let (reason, field, label) = if same_number {
                ("duplicatePlacementCueNumber", "number", "cue 编号")
            } else {
                ("duplicatePlacementCueName", "name", "cue 名称")
            };
            return Err(fault_json!(
                conflict,
                format!(
                    "合并提案 {proposal_id} 会把摆放 {target} 的{label}写成与现有摆放 {other_id} 冲突的值；cue 名称/编号在工程内唯一，合并已拒绝、工程未修改"
                ),
                "reason": reason,
                "proposalId": proposal_id.to_canonical_string(),
                "placementId": target.to_canonical_string(),
                "conflictingPlacementId": other_id.to_canonical_string(),
                "field": field,
                "existingName": other.name,
                "existingNumber": other.number,
                "proposedName": cue.name,
                "proposedNumber": cue.number,
                "stateChanged": false,
                "hint": "拒绝该提案后按当前主线状态重新提案，改用工程内唯一的 cue 名称/编号"
            ));
        }
    }
    Ok(())
}

/// `yeban_merge_proposal` 的施加。
/// T-FIX-2020329：纯 placement move + autoMerge 的固定成本落盘路径。
///
/// 与 [`apply_propose`] + [`apply_merge`] 使用同一套提交/撤销/裁剪原语，但跳过
/// 全工程克隆、全量 `validate()`、全量摘要与完整提案/合并回执（回执只含固定大小
/// 摘要字段，大小不随工程 placement 总数或选中条数膨胀）。
fn apply_placement_move_fast(
    domain: &mut Domain,
    draft: ProposalDraft,
    fast: PlacementMoveFast,
    merge_commit_message: Option<String>,
    mut warnings: Vec<Value>,
) -> Result<ToolResponse, Fault> {
    if domain.active_project().is_none() {
        return Err(no_active_project());
    }
    let history_pruned_before = domain.graph().pruned_total();
    let committed = commit_fast_proposal(domain, &draft, merge_commit_message)?;
    let proposal_id = committed.proposal_id;
    let merge_commit = committed.merge_commit;
    let moved_count = fast.moves.len();
    let (_, conflicted_siblings) = remaining_pending_value(domain);
    if !conflicted_siblings.is_empty() {
        warnings.push(sibling_conflict_warning(
            &conflicted_siblings,
            None,
            &domain
                .locale()
                .render(Msg::PendingSiblingMainlineMoveConflictHint, &[]),
        ));
    }
    if let Some(warning) = history_prune_receipt_warning(history_pruned_before, domain) {
        warnings.push(warning);
    }
    let pending_disclosure = pending_write_disclosure(domain, &[]);
    let placement_receipt = if moved_count == 1 {
        fast.moves.first().and_then(|item| {
            placement_brief(
                domain.active_project()?,
                item.target_track_id,
                item.placement_id,
            )
        })
    } else {
        None
    };
    let clip_receipt = fast
        .receipt_clip_id
        .and_then(|clip_id| clip_brief(domain.active_project()?, clip_id));
    let mut data = serde_json::json!({
        "autoMerged": true,
        "proposalMerged": true,
        "pendingMerge": false,
        "projectUnchanged": false,
        "persisted": false,
        "stateChanged": true,
        "movedCount": moved_count,
        "movedPlacementCount": moved_count,
        "appliedOps": moved_count,
        "proposalId": proposal_id.to_canonical_string(),
        "mergeCommit": merge_commit.to_canonical_string(),
        "commitCount": domain.commit_count(),
        "historyCommits": domain.commit_count(),
        "warnings": warnings,
        "pendingProposals": pending_disclosure,
        "resolvedIds": fast.resolved_ids,
        "nextStep": next_step_after_landed(),
    });
    if let Some(object) = data.as_object_mut() {
        // T-FIX-2021332: the fast batch-move receipt carries the same
        // per-item placementResults as the proposal path; aggregate
        // counts plus comma-joined warningCodes are not disclosure.
        if moved_count > 1
            && let Some(project) = domain.active_project()
            && let Some(results) = placement_batch_results(
                project,
                Some(&notes::PlacementEdit::MoveBatch {
                    moves: fast.moves.clone(),
                    delta_tick: fast.delta_tick,
                }),
                &warnings,
            )
            && let Some(fields) = results.as_object()
        {
            for (key, value) in fields {
                object.insert(key.clone(), value.clone());
            }
        }
        if fast.relative {
            object.insert("deltaTick".to_owned(), Value::from(fast.delta_tick));
        } else if let Some(item) = fast.moves.first() {
            object.insert("startTick".to_owned(), Value::from(item.new_start_tick));
        }
        if let Some(receipt) = clip_receipt {
            object.insert("clip".to_owned(), receipt);
        }
        if moved_count == 1
            && let Some(item) = fast.moves.first()
        {
            if let Some(placement) = placement_receipt {
                object.insert("placement".to_owned(), placement);
            } else {
                object.insert(
                    "placement".to_owned(),
                    serde_json::json!({
                        "trackId": item.target_track_id.to_canonical_string(),
                        "placementId": item.placement_id.to_canonical_string(),
                        "startTick": item.new_start_tick,
                    }),
                );
            }
            object.insert(
                "placementId".to_owned(),
                Value::from(item.placement_id.to_canonical_string()),
            );
            object.insert(
                "trackId".to_owned(),
                Value::from(item.target_track_id.to_canonical_string()),
            );
            if item.target_track_id != item.track_id {
                object.insert(
                    "targetTrackId".to_owned(),
                    Value::from(item.target_track_id.to_canonical_string()),
                );
                object.insert(
                    "sourceTrackId".to_owned(),
                    Value::from(item.track_id.to_canonical_string()),
                );
            }
        }
    }
    Ok(ToolResponse::success(data))
}

const MAX_RESOLVED_PROPOSALS: usize = 256;

/// Bound resolved proposal history in memory (keeping `keep_id` and the newest
/// `MAX_RESOLVED_PROPOSALS` entries so long `autoMerge` sessions never leak `Vec<Op>`).
fn prune_resolved_proposals(domain: &mut Domain, keep_id: EntityId) {
    let mut resolved: Vec<(u64, EntityId)> = domain
        .proposals
        .iter()
        .filter(|(id, p)| **id != keep_id && p.status != ProposalStatus::Open)
        .map(|(id, p)| (p.resolved_at.unwrap_or(0), *id))
        .collect();
    let keep_others = MAX_RESOLVED_PROPOSALS.saturating_sub(1);
    if resolved.len() <= keep_others {
        return;
    }
    resolved.sort_unstable();
    let drop_count = resolved.len() - keep_others;
    for (_, id) in resolved.into_iter().take(drop_count) {
        domain.proposals.remove(&id);
    }
}

/// ISS-MY88NOJA-AE5998：单写 `edit_notes` + `autoMerge:true` 的增量化落盘。
/// 与正常 autoMerge 回执保持同一组可追溯字段（proposal/merge/commit/warnings/
/// 派生读数），但省略需要整工程规范化 JSON 重算的 `projectDigest`，并以
/// `projectDigestOmitted: true` 显式披露该省略（与
/// [`apply_placement_move_fast`] 的紧凑回执同口径），避免每次单写按 clip pool
/// 大小线性付费。
fn apply_fast_edit(
    domain: &mut Domain,
    draft: ProposalDraft,
    mut fast: FastEdit,
    merge_commit_message: Option<String>,
    mut warnings: Vec<Value>,
    param_echoes: &[Value],
    resolved_ids: &Value,
) -> Result<ToolResponse, Fault> {
    if domain.active_project().is_none() {
        return Err(no_active_project());
    }
    let history_pruned_before = domain.graph().pruned_total();
    let will_create = section_build::summarize_ops(&draft.ops);
    let created_track_ids: Vec<Value> = draft
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::AddTrack { track, .. } => Some(Value::String(track.id.to_canonical_string())),
            _ => None,
        })
        .collect();
    let auto_merged_placement_id = {
        let mut ids = draft.ops.iter().filter_map(|op| match op {
            Op::AddClipPlacement { placement, .. } => Some(placement.id.to_canonical_string()),
            _ => None,
        });
        let first = ids.next();
        if ids.next().is_some() { None } else { first }
    };
    let committed = commit_fast_proposal(domain, &draft, merge_commit_message)?;
    let proposal_id = committed.proposal_id;
    let merge_commit = committed.merge_commit;
    let proposal = domain
        .proposal(&proposal_id)
        .map(Proposal::summary)
        .unwrap_or(Value::Null);
    let commit_record = domain
        .graph()
        .commit(&merge_commit)
        .map_err(|failure| error::from_model("merge commit read", &failure))?;
    let commit_parents: Vec<Value> = commit_record
        .parents
        .iter()
        .map(|parent| Value::from(parent.to_canonical_string()))
        .collect();
    let commit_is_merge = commit_record.is_merge();
    let commit_depth = domain
        .graph()
        .depth_of(&merge_commit)
        .map_err(|failure| error::from_model("merge commit depth read", &failure))?;
    let (remaining, conflicted_siblings) = remaining_pending_value(domain);
    let sibling_warning = (!conflicted_siblings.is_empty()).then(|| {
        sibling_conflict_warning(
            &conflicted_siblings,
            None,
            &domain
                .locale()
                .render(Msg::PendingSiblingMainlineEditConflictHint, &[]),
        )
    });
    let pending_disclosure = pending_write_disclosure(domain, &[]);
    if let Some(warning) = sibling_warning.clone() {
        warnings.push(warning.clone());
        // merge 子回执与顶层同口径披露兄弟冲突（不再只留在静默列表里）。
        fast.merge_warnings.push(warning);
    }
    if let Some(warning) = history_prune_receipt_warning(history_pruned_before, domain) {
        warnings.push(warning);
    }
    let next_step = serde_json::json!({
        "action": domain.locale().render(Msg::MergePersistenceNextStep, &[]),
        "tool": "yeban_save_project",
        "arguments": {},
    });
    let merged_data = serde_json::json!({
        "merged": true,
        "alreadyMerged": false,
        "appliedOps": draft.ops.len(),
        "baseCommitMoved": false,
        "persisted": false,
        "nextStep": next_step,
        "warnings": fast.merge_warnings,
        "remainingPendingProposals": remaining,
        "commit": {
            "id": merge_commit.to_canonical_string(),
            "branch": domain.active_branch(),
            "message": committed.message,
            "atomicBatch": true,
            "parents": commit_parents,
            "parentCount": commit_parents.len(),
            "isMerge": commit_is_merge,
            "depth": commit_depth,
        },
        "proposal": proposal,
    });
    let active_project = domain.active_project().ok_or_else(no_active_project)?;
    let clip_receipt = build_clip_receipt(active_project, fast.receipt);
    let mut data = serde_json::json!({
        // T-FIX-2020975: pure disconnect creates nothing (see apply_propose).
        "created": !ops_are_pure_routing_disconnect(&draft.ops),
        "proposalCreated": true,
        "projectUnchanged": false,
        "pendingMerge": false,
        "mergeTool": "applied-in-process:autoMerge",
        "autoMerged": true,
        "proposalMerged": true,
        "persisted": false,
        "stateChanged": true,
        "projectDigestOmitted": true,
        "appliedOps": draft.ops.len(),
        "proposalId": proposal_id.to_canonical_string(),
        "mergeCommit": merge_commit.to_canonical_string(),
        "commitCount": domain.commit_count(),
        "historyCommits": domain.commit_count(),
        "unwired": [],
        "willCreate": will_create,
        "warnings": warnings,
        "proposal": proposal,
        "pendingProposals": pending_disclosure,
        "resolvedIds": resolved_ids,
        "insertedDeviceIds": [],
        "createdTrackIds": created_track_ids,
        "samplerWarnings": [],
        "merge": merged_data,
        "nextStep": next_step_after_landed(),
    });
    if let Some(object) = data.as_object_mut() {
        insert_bounded_resolved_params(object, param_echoes);
        if let Some(receipt) = clip_receipt.as_object() {
            for (key, value) in receipt {
                object.insert(key.clone(), value.clone());
            }
        }
        if let Some(placement_id) = auto_merged_placement_id {
            object.insert("createdPlacementId".to_owned(), Value::from(placement_id));
        }
        insert_removed_routing_edges(object, draft.ops.iter());
    }
    Ok(ToolResponse::success(data))
}

/// T-FIX-2020564 (ISS-MY9ZPWP8-B2262A)：合并的 op 若删除设备，而当前主线
/// 上有绑定该设备的 DeviceParam 泳道（提案基线之后才建），删除后泳道会
/// 悬空（渲染恒报 automationLanesNotApplied、edit_automation 读不回）。
/// 生成随合并同批施加的泳道删除 op（自带撤销载荷）并逐条警告披露，
/// 与直接 removeDevice 清理悬空泳道的口径一致，绝不静默留死泳道。
fn dangling_device_param_lane_cleanup(
    current: &YebanProjectV1,
    ops: &[Op],
) -> (Vec<Op>, Vec<Value>) {
    fn collect_removed(
        ops: &[Op],
        removed: &mut BTreeSet<EntityId>,
        lane_removed: &mut BTreeSet<AutomationTarget>,
    ) {
        for op in ops {
            match op {
                Op::RemoveDevice {
                    previous_device, ..
                } => {
                    removed.insert(previous_device.id);
                }
                // T-FIX-2021238 (ISS-MYCAGUPJ-C4F7DF)：直接 removeDevice
                // 编译时已级联生成同泳道的 RemoveAutomationLane；合并时
                // 再补一份会让第二份恒 mismatch 冲突并留 stuck 提案。
                // 已被 ops 删除的泳道（按 target 认）不再补；同设备
                // 其它参数的泳道仍须补删，不得按绑定设备整批跳过。
                Op::RemoveAutomationLane { target, .. } => {
                    lane_removed.insert(*target);
                }
                Op::Batch { ops, .. } => {
                    collect_removed(ops, removed, lane_removed);
                }
                _ => {}
            }
        }
    }
    let mut removed = BTreeSet::new();
    let mut lane_removed = BTreeSet::new();
    collect_removed(ops, &mut removed, &mut lane_removed);
    if removed.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut cleanup = Vec::new();
    let mut warnings = Vec::new();
    for track in current.tracks.values() {
        for (target, lane) in &track.automation_lanes {
            let AutomationTarget::DeviceParam {
                track_id,
                slot_index,
                param_index,
            } = target
            else {
                continue;
            };
            let Some(bound) = lane.bound_device_id else {
                continue;
            };
            if !removed.contains(&bound) || lane_removed.contains(target) {
                continue;
            }
            cleanup.push(Op::RemoveAutomationLane {
                target: *target,
                previous_lane: lane.clone(),
            });
            warnings.push(serde_json::json!({
                "code": "danglingDeviceParamLaneRemoved",
                "trackId": track_id.to_canonical_string(),
                "deviceId": bound.to_canonical_string(),
                "slotIndex": slot_index,
                "paramIndex": param_index,
                "hint": "合并删除了该泳道绑定的设备，悬空 DeviceParam 泳道已随合并一并删除（撤销合并可恢复）；如需保留自动化，请在新设备上重建泳道",
            }));
        }
    }
    (cleanup, warnings)
}

fn apply_merge(
    domain: &mut Domain,
    proposal_id: EntityId,
    commit_message: &str,
    snapshot: &Proposal,
) -> Result<ToolResponse, Fault> {
    if snapshot.status == ProposalStatus::Merged {
        let (persisted, next_step) = merge_persistence_receipt(domain);
        let (remaining, conflicted_siblings) = remaining_pending_value(domain);
        let mut warnings = Vec::new();
        if !conflicted_siblings.is_empty() {
            warnings.push(sibling_conflict_warning(
                &conflicted_siblings,
                None,
                &domain
                    .locale()
                    .render(Msg::PendingSiblingMergedThisConflictHint, &[]),
            ));
        }
        let pending = pending_write_disclosure(domain, &[]);
        return Ok(ToolResponse::success(serde_json::json!({
            "merged": true,
            "alreadyMerged": true,
            "appliedOps": 0,
            "persisted": persisted,
            "nextStep": next_step,
            "warnings": warnings,
            "remainingPendingProposals": remaining,
            "pendingProposals": pending,
            "proposal": snapshot.summary(),
        })));
    }
    if snapshot.status == ProposalStatus::Rejected {
        return Err(fault_json!(
            conflict,
            format!("提案 {proposal_id} 已被拒绝, 不能再合并"),
            "proposalId": proposal_id.to_canonical_string(),
            "reason": "proposalAlreadyRejected",
            "status": "Rejected",
            "hint": "已拒绝的提案是终态，不能再合并；用 yeban_list_proposals 查看其它未合并提案"
        ));
    }
    let history_pruned_before = domain.graph().pruned_total();
    let now_ms = domain.now_ms();
    // 撤销/重做把游标移离分支头时，活跃分支 head 仍是旧值；基线同样已经
    // 不在提案创建时的提交上（否则会在 undo 后的状态上静默 fork）。
    let base_moved = proposal_base_moved(domain, snapshot);
    let (ops, mut merge_warnings, structural_fast) = {
        let current_project = domain.active_project().ok_or_else(no_active_project)?;
        let outcome = proposal_rebase::rebase_merge_ops(current_project, snapshot, base_moved);
        if let Some(detail) = &outcome.conflict {
            return Err(proposal_rebase_conflict_fault(
                proposal_id,
                base_moved,
                detail,
                domain.locale(),
            ));
        }
        let (mut ops, mut merge_warnings) = (outcome.ops, outcome.warnings);
        let (cleanup_ops, cleanup_warnings) =
            dangling_device_param_lane_cleanup(current_project, &ops);
        ops.extend(cleanup_ops);
        merge_warnings.extend(cleanup_warnings);
        let structural_fast = ops_precheckable_without_clone(&ops);
        if domain.graph().commit(&snapshot.head_commit).is_err() {
            merge_warnings.push(serde_json::json!({
                "code": "proposalHeadCommitMissing",
                "proposalId": proposal_id.to_canonical_string(),
                "hint": "提案分支头提交不在当前提交图谱中（旧存档/裁剪）：合并提交不带该第二父，提案内容仍按 op 施加",
            }));
        }
        if structural_fast {
            for op in &ops {
                op.precheck(current_project).map_err(|failure| {
                    proposal_conflict_fault(
                        proposal_id,
                        base_moved,
                        &failure,
                        current_project,
                        &ops,
                        domain.locale(),
                    )
                })?;
            }
            merge_warnings.extend(proposal_warnings(
                current_project,
                current_project,
                &ops,
                Some(current_project_path(domain)),
                domain.locale(),
            ));
            if ops
                .iter()
                .any(|op| matches!(op, Op::SetClipPlacementCue { .. }))
            {
                let mut probe = current_project.clone();
                for op in &ops {
                    op.apply(&mut probe).map_err(|failure| {
                        proposal_conflict_fault(
                            proposal_id,
                            base_moved,
                            &failure,
                            current_project,
                            &ops,
                            domain.locale(),
                        )
                    })?;
                }
                validate_merged_placement_cue_uniqueness(&probe, &ops, proposal_id)?;
            }
            (ops, merge_warnings, true)
        } else {
            let mut probe = current_project.clone();
            Op::Batch {
                ops: ops.clone(),
                description: commit_message.to_owned(),
            }
            .apply(&mut probe)
            .map_err(|failure| {
                proposal_conflict_fault(
                    proposal_id,
                    base_moved,
                    &failure,
                    current_project,
                    &ops,
                    domain.locale(),
                )
            })?;
            probe
                .validate_for_ops(&ops)
                .map_err(|failure| error::from_model("merged result validation", &failure))?;
            validate_merged_placement_cue_uniqueness(&probe, &ops, proposal_id)?;
            merge_warnings.extend(proposal_warnings(
                current_project,
                &probe,
                &ops,
                Some(current_project_path(domain)),
                domain.locale(),
            ));
            (ops, merge_warnings, false)
        }
    };

    undo_session::check_batch_size(ops.len()).map_err(undo_refusal_to_fault)?;
    let reuse_clip_cache = structural_fast || !ops_touch_clip_pool(&ops);
    let merge_commit = {
        let Domain {
            active,
            graph,
            undo,
            ..
        } = domain;
        let active = active.as_mut().ok_or_else(no_active_project)?;
        *active.cached_digest.borrow_mut() = None;
        if !reuse_clip_cache {
            *active.clip_digest_cache.borrow_mut() = store::ClipDigestCache::new();
        }
        *active.entity_id_index.borrow_mut() = None;
        let merge_commit = undo_session::commit_merge(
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
                ops: ops.clone(),
            },
            &[snapshot.head_commit],
        )
        .map_err(undo_refusal_to_fault)?;
        if now_ms > 0 {
            active.project.metadata.modified_at_unix_ms = now_ms;
        }
        merge_commit
    };
    domain.session_commits_depth = domain.session_commits_depth.saturating_add(1);

    let commit_record = domain
        .graph()
        .commit(&merge_commit)
        .map_err(|failure| error::from_model("merge commit read", &failure))?;
    let commit_parents: Vec<Value> = commit_record
        .parents
        .iter()
        .map(|parent| Value::from(parent.to_canonical_string()))
        .collect();
    let commit_is_merge = commit_record.is_merge();
    let commit_depth = domain
        .graph()
        .depth_of(&merge_commit)
        .map_err(|failure| error::from_model("merge commit depth read", &failure))?;

    let new_digest = (if reuse_clip_cache {
        domain.project_digest_reusing_clip_cache()
    } else {
        domain.project_digest()
    })
    .map_or(Value::Null, Value::from);
    if let Some(record) = domain.proposals.get_mut(&proposal_id) {
        record.status = ProposalStatus::Merged;
        record.merge_commit = Some(merge_commit);
        record.resolved_at = Some(now_ms);
        record.resolution = Some(commit_message.to_owned());
    }
    prune_resolved_proposals(domain, proposal_id);
    // Release the resolved proposal branch head so it never pins the entire DAG
    // and defeats CommitGraph::prune_to_limit() past 1024 commits.
    domain.restore_active_branch();
    domain.graph.make_mut().remove_branch(&snapshot.branch);
    let branch = domain.active_branch().to_owned();
    let detail = domain
        .proposal(&proposal_id)
        .map(Proposal::summary)
        .unwrap_or(Value::Null);
    let (persisted, next_step) = merge_persistence_receipt(domain);
    let (remaining, conflicted_siblings) = remaining_pending_value(domain);
    if !conflicted_siblings.is_empty() {
        merge_warnings.push(sibling_conflict_warning(
            &conflicted_siblings,
            None,
            &domain
                .locale()
                .render(Msg::PendingSiblingMergeOtherConflictHint, &[]),
        ));
    }
    if let Some(warning) = history_prune_receipt_warning(history_pruned_before, domain) {
        merge_warnings.push(warning);
    }
    let pending = pending_write_disclosure(domain, &[]);
    let mut data = serde_json::json!({
        "merged": true,
        "alreadyMerged": false,
        "appliedOps": ops.len(),
        "baseCommitMoved": base_moved,
        "persisted": persisted,
        "nextStep": next_step,
        "warnings": Value::Array(merge_warnings),
        "remainingPendingProposals": remaining,
        "pendingProposals": pending,
        "projectDigest": new_digest,
        "commit": {
            "id": merge_commit.to_canonical_string(),
            "branch": branch,
            "message": commit_message,
            "atomicBatch": true,
            "parents": commit_parents,
            "parentCount": commit_parents.len(),
            "isMerge": commit_is_merge,
            "depth": commit_depth,
        },
        "proposal": detail,
    });
    if let Some(object) = data.as_object_mut() {
        insert_removed_routing_edges(object, ops.iter());
    }
    Ok(ToolResponse::success(data))
}

/// `yeban_reject_proposal` 的施加（只改记录，**绝不**删除）。
fn apply_reject(
    domain: &mut Domain,
    proposal_id: EntityId,
    reason: &str,
    snapshot: &Proposal,
) -> Result<ToolResponse, Fault> {
    if snapshot.status == ProposalStatus::Rejected {
        let (remaining, _) = remaining_pending_value(domain);
        let (persisted, next_step) = merge_persistence_receipt(domain);
        return Ok(ToolResponse::success(serde_json::json!({
            "rejected": true,
            "alreadyRejected": true,
            "persisted": persisted,
            "nextStep": next_step,
            "remainingPendingProposals": remaining,
            "proposal": snapshot.summary(),
        })));
    }
    if snapshot.status == ProposalStatus::Merged {
        return Err(fault_json!(
            conflict,
            format!("提案 {proposal_id} 已合并, 不能再拒绝"),
            "proposalId": proposal_id.to_canonical_string(),
            "reason": "proposalAlreadyMerged",
            "status": "Merged",
            "hint": "已合并的提案是终态；用 yeban_list_proposals 查看其它未合并提案，或用 yeban_undo 撤销合并提交"
        ));
    }
    let now_ms = domain.now_ms();
    if let Some(record) = domain.proposals.get_mut(&proposal_id) {
        record.status = ProposalStatus::Rejected;
        record.resolved_at = Some(now_ms);
        record.resolution = Some(reason.to_owned());
    }
    prune_resolved_proposals(domain, proposal_id);
    domain.restore_active_branch();
    domain.graph.make_mut().remove_branch(&snapshot.branch);
    let detail = domain
        .proposal(&proposal_id)
        .map(Proposal::summary)
        .unwrap_or(Value::Null);
    let (remaining, _) = remaining_pending_value(domain);
    // T-FIX-2020564 (ISS-MY9ZCQL0-BEF58A): reject 只改内存记录，与 merge
    // 同口径披露 persisted/nextStep，否则 discard-close 后提案复活无提示。
    let (persisted, next_step) = merge_persistence_receipt(domain);
    Ok(ToolResponse::success(serde_json::json!({
        "rejected": true,
        "alreadyRejected": false,
        "archived": true,
        "reason": reason,
        "persisted": persisted,
        "nextStep": next_step,
        "remainingPendingProposals": remaining,
        "proposal": detail,
    })))
}

// ---------- 拖拽手势合并（T-FIX-2020313） ----------

/// 手势阶段（`gesturePhase`）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum GesturePhase {
    Move,
    End,
    Cancel,
}

/// 解析 `gestureId` / `gesturePhase`；两者都不给 = 非手势调用。
fn parse_gesture_args(call: &ToolCall) -> Result<Option<(String, GesturePhase)>, Fault> {
    let id = arg_optional_string(call, "gestureId")?;
    let phase = arg_optional_string(call, "gesturePhase")?;
    match (id, phase) {
        (None, None) => Ok(None),
        (Some(id), Some(phase)) => {
            if id.trim().is_empty() {
                return Err(
                    fault_json!(invalid_param, "`gestureId` must be a non-empty string",
                    "reason": "parameterMustBeNonEmpty", "field": "gestureId"),
                );
            }
            let phase = match phase {
                "move" => GesturePhase::Move,
                "end" => GesturePhase::End,
                "cancel" => GesturePhase::Cancel,
                other => {
                    return Err(fault_json!(invalid_param,
                        format!("`gesturePhase` 只能是 move/end/cancel，收到 `{other}`"),
                        "reason": "gesturePhaseInvalid", "field": "gesturePhase",
                        "received": other, "allowed": ["move", "end", "cancel"]));
                }
            };
            Ok(Some((id.to_owned(), phase)))
        }
        _ => Err(fault_json!(invalid_param,
            "`gestureId` 与 `gesturePhase` 必须同给（move 多步 + end/cancel 收尾）",
            "reason": "gestureArgsIncomplete",
            "hint": "拖拽每步给同一 gestureId + gesturePhase:\"move\"，松手给 gesturePhase:\"end\"")),
    }
}

/// 手势进行中拒绝其它写调用（预览状态未记账，交错写会让合成/取消失真）。
fn gesture_guard_fault(domain: &Domain, tool: &str) -> Fault {
    let id = domain
        .gesture
        .as_ref()
        .map_or("", |gesture| gesture.id.as_str());
    fault_json!(conflict,
        format!("拖拽手势 `{id}` 进行中，拒绝 `{tool}`：先以 gesturePhase:\"end\" 提交或 \"cancel\" 取消该手势"),
        "reason": "gestureInProgress", "gestureId": id, "tool": tool,
        "hint": "手势期间只允许同 gestureId 的 move/end/cancel 与只读查询/渲染")
}

/// 合成手势累积 op：同片段 `ShiftClipNotes` 与同音符 `MoveNote` 求和
/// （保留首条锚点），零增量丢弃，其余 op 原样按序保留。
fn compose_gesture_ops(ops: Vec<Op>) -> Vec<Op> {
    let mut composed: Vec<Op> = Vec::with_capacity(ops.len());
    let mut placement_slots: BTreeMap<(EntityId, EntityId), usize> = BTreeMap::new();
    for op in ops {
        match op {
            Op::ShiftClipNotes {
                track_id,
                clip_id,
                delta_tick,
                delta_pitch,
                ..
            } => {
                let existing = composed.iter_mut().find_map(|candidate| match candidate {
                    Op::ShiftClipNotes {
                        track_id: t,
                        clip_id: c,
                        delta_tick: dt,
                        delta_pitch: dp,
                        ..
                    } if *t == track_id && *c == clip_id => Some((dt, dp)),
                    _ => None,
                });
                match existing {
                    Some((dt, dp)) => {
                        *dt = dt.saturating_add(delta_tick);
                        *dp = dp.saturating_add(delta_pitch);
                    }
                    None => composed.push(op),
                }
            }
            Op::MoveNote {
                track_id,
                clip_id,
                note_id,
                delta_tick,
                delta_pitch,
                ..
            } => {
                let existing = composed.iter_mut().find_map(|candidate| match candidate {
                    Op::MoveNote {
                        track_id: t,
                        clip_id: c,
                        note_id: n,
                        delta_tick: dt,
                        delta_pitch: dp,
                        ..
                    } if *t == track_id && *c == clip_id && *n == note_id => Some((dt, dp)),
                    _ => None,
                });
                match existing {
                    Some((dt, dp)) => {
                        *dt = dt.saturating_add(delta_tick);
                        *dp = dp.saturating_add(delta_pitch);
                    }
                    None => composed.push(op),
                }
            }
            Op::MoveClipPlacement {
                track_id,
                placement_id,
                old_start_tick,
                new_start_tick,
            } => {
                let key = (track_id, placement_id);
                if let Some(&slot) = placement_slots.get(&key) {
                    if let Op::MoveClipPlacement {
                        new_start_tick: merged,
                        ..
                    } = &mut composed[slot]
                    {
                        *merged = new_start_tick;
                    }
                } else {
                    let slot = composed.len();
                    placement_slots.insert(key, slot);
                    composed.push(Op::MoveClipPlacement {
                        track_id,
                        placement_id,
                        old_start_tick,
                        new_start_tick,
                    });
                }
            }
            other => composed.push(other),
        }
    }
    composed.retain(|op| match op {
        Op::ShiftClipNotes {
            delta_tick,
            delta_pitch,
            ..
        } => *delta_tick != 0 || *delta_pitch != 0,
        Op::MoveNote {
            delta_tick,
            delta_pitch,
            ..
        } => *delta_tick != 0 || *delta_pitch != 0,
        Op::MoveClipPlacement {
            old_start_tick,
            new_start_tick,
            ..
        } => old_start_tick != new_start_tick,
        _ => true,
    });
    composed
}

/// 把一批 op 施加到活跃工程（手势预览）；失败时逆序回滚已施加部分。
fn apply_gesture_ops(domain: &mut Domain, ops: &[Op]) -> Result<(), Fault> {
    let active = domain.active.as_mut().ok_or_else(no_active_project)?;
    *active.cached_digest.borrow_mut() = None;
    *active.clip_digest_cache.borrow_mut() = store::ClipDigestCache::new();
    *active.entity_id_index.borrow_mut() = None;
    let batch = Op::Batch {
        ops: ops.to_vec(),
        description: "gesture preview".to_owned(),
    };
    batch
        .apply(&mut active.project)
        .map_err(|failure| error::from_model("gesture preview apply", &failure))
}

/// 编译手势一步的 ops（走与普通 edit_notes 相同的 NoteOp / placement 编译，
/// 但不建提案、不算 warnings/digest —— 拖拽帧预算路径）。
fn compile_gesture_step(domain: &Domain, call: &ToolCall) -> Result<Vec<Op>, Fault> {
    let project = require_active(domain)?;
    if arg_bool(call, notes::CREATE_PARAM, false) {
        return Err(fault_json!(invalid_param,
            "手势步不支持 `create`（拖拽只移动既有音符/摆放）",
            "reason": "gestureStepUnsupported",
            "hint": "先普通调用建片段/摆放，再用手势拖拽"));
    }
    let placement_raw = call.arguments.get(notes::PLACEMENT_FIELD);
    let raw_ops = call.arguments.get("ops");
    let note_ops = match (raw_ops, placement_raw.is_some()) {
        (Some(raw), true) if raw.as_array().is_some_and(Vec::is_empty) => Vec::new(),
        (Some(raw), _) => notes::parse_ops_with_locale(raw, domain.locale())?,
        (None, true) => Vec::new(),
        (None, false) => return Err(Fault::invalid_param_msg("missing `ops`")),
    };
    if placement_raw.is_some() && !note_ops.is_empty() {
        return Err(fault_json!(invalid_param,
            "手势步不能同时带 `ops` 音符操作与 `placement`（一次拖拽只合并同一类目标）",
            "reason": "gestureStepMixedPayload",
            "hint": "音符拖拽用 `ops`；摆放拖拽用 `placement:{kind:\"move\",...}`"));
    }
    if let Some(raw) = placement_raw {
        let kind = raw
            .as_object()
            .and_then(|object| object.get(notes::PLACEMENT_KIND_FIELD))
            .and_then(Value::as_str)
            .unwrap_or(notes::PLACEMENT_KIND_ADD);
        if kind != notes::PLACEMENT_KIND_MOVE {
            return Err(fault_json!(invalid_param, format!(
                    "手势步只支持 `placement` 的 move 形态（收到 `{kind}`）；本次未改动工程"
                ), "reason": "gestureStepUnsupported",
                    "placementKind": kind,
                    "supportedPlacementKinds": [notes::PLACEMENT_KIND_MOVE],
                    "hint": "新增/删除/裁剪/改素材内起点请先普通调用，再用手势拖拽 move"));
        }
        let delta_move = notes::placement_edit_is_delta_move(&call.arguments);
        let (track_id, clip_id) = if delta_move {
            (EntityId::default(), EntityId::default())
        } else {
            let track_id = name_refs::resolve_track(project, &call.arguments, domain.locale())?
                .map(|resolved| resolved.id)
                .or(notes::placement_edit_target_track(
                    project,
                    &call.arguments,
                )?)
                .unwrap_or_default();
            let clip_id = name_refs::resolve_clip(project, &call.arguments, domain.locale())?
                .map(|resolved| resolved.id)
                .unwrap_or_default();
            (track_id, clip_id)
        };
        let Some(edit) = notes::parse_placement_edit_with_locale(
            project,
            &track_id,
            &clip_id,
            &call.arguments,
            None,
            domain.locale(),
        )?
        else {
            return Err(fault_json!(invalid_param,
                "手势步的 `placement` 未解析出摆放移动",
                "reason": "gestureStepUnsupported"));
        };
        return match edit {
            notes::PlacementEdit::Move {
                placement_id,
                previous_start_tick,
                new_start_tick,
                target_track_id,
            } => Ok(vec![
                notes::PlacementMove {
                    track_id,
                    target_track_id,
                    placement_id,
                    previous_start_tick,
                    new_start_tick,
                }
                .op(),
            ]),
            notes::PlacementEdit::MoveBatch { moves, .. } => {
                Ok(moves.iter().map(notes::PlacementMove::op).collect())
            }
            other => Err(fault_json!(invalid_param, format!(
                    "手势步只支持 placement move（解析为 `{}`）",
                    other.kind_name()
                ), "reason": "gestureStepUnsupported")),
        };
    }
    let track_id =
        name_refs::resolve_track(project, &call.arguments, domain.locale())?.map(|r| r.id);
    let clip_id = name_refs::resolve_clip(project, &call.arguments, domain.locale())?.map(|r| r.id);
    // 自带寻址形态不需要顶层 trackId；其余缺失时给占位，
    // compile_inner 会按形态报缺参/查轨错误。
    let track_id = track_id.unwrap_or_default();
    let clip_id = clip_id.unwrap_or_default();
    notes::compile(project, &track_id, &clip_id, &note_ops)
}

/// 手势调用执行：move 预览累积、end 一次记账、cancel 回滚。
/// T-FIX-2021324 (ISS-MYCDU6G0-CED353): gesture placement drags bypass
/// the ordinary proposal/autoMerge receipt path, so overlap and cue
/// impact warnings were silently dropped on move/end. Compute them from
/// the accumulated (move) / composed (end) ops against the previewed
/// project with the same helpers ordinary edits use.
fn gesture_placement_warnings(domain: &Domain, ops: &[Op]) -> Vec<Value> {
    let Some(project) = domain.active_project() else {
        return Vec::new();
    };
    let mut warnings = placement_overlap_proposal_warnings(project, project, ops);
    for warning in placement_cue_impact_warnings(project, ops) {
        let duplicate = warnings.iter().any(|kept| {
            kept.get("code") == warning.get("code")
                && kept.get("placementId") == warning.get("placementId")
        });
        if !duplicate {
            warnings.push(warning);
        }
    }
    warnings
}

fn execute_gesture(
    domain: &mut Domain,
    call: &ToolCall,
    gesture_id: &str,
    phase: GesturePhase,
) -> Result<Value, Fault> {
    if call.tool.name != "yeban_edit_notes" {
        return Err(fault_json!(invalid_param,
            "`gestureId`/`gesturePhase` 只适用于 `yeban_edit_notes`",
            "reason": "gestureToolUnsupported", "tool": call.tool.name));
    }
    if domain.is_read_only() {
        return Err(read_only_project_fault(domain, "gesture"));
    }
    if !arg_bool(call, "autoMerge", false) {
        return Err(fault_json!(invalid_param,
            "手势调用必须给 `autoMerge: true`（end 时一次合并记账，不留待合并提案）",
            "reason": "gestureRequiresAutoMerge", "field": "autoMerge"));
    }
    // T-68：`mergeCommitMessage` 在 end 才被消费、且消费点在分支提交落账
    // 之后——必须在入口、任何变更之前校验，拒绝时手势缓冲原样保留。
    validate_commit_message("mergeCommitMessage", arg_str(call, "mergeCommitMessage"))?;
    let ops_present = call
        .arguments
        .get("ops")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty());
    let placement_present = call.arguments.get(notes::PLACEMENT_FIELD).is_some();
    let payload_present = ops_present || placement_present;
    match phase {
        GesturePhase::Move => {
            if !payload_present {
                return Err(fault_json!(invalid_param,
                    "gesturePhase:\"move\" 必须带非空 `ops` 或 `placement` move",
                    "reason": "gestureMoveNeedsOps", "field": "ops"));
            }
            if domain.gesture.is_none() {
                let base_commit = domain.active_head().ok_or_else(|| {
                    Fault::conflict_msg(
                        "main branch has no head commit (commit graph not initialized)",
                    )
                })?;
                domain.gesture = Some(GestureBuffer {
                    id: gesture_id.to_owned(),
                    ops: Vec::new(),
                    steps: 0,
                    base_commit,
                    base_undone: domain.undo_display().undone,
                });
            }
            let active_id = domain
                .gesture
                .as_ref()
                .expect("gesture just ensured")
                .id
                .clone();
            if active_id != gesture_id {
                return Err(gesture_guard_fault(domain, call.tool.name));
            }
            let compiled = compile_gesture_step(domain, call)?;
            apply_gesture_ops(domain, &compiled)?;
            let gesture = domain.gesture.as_mut().expect("gesture active");
            gesture.steps += 1;
            gesture.ops.extend(compiled);
            let (steps, accumulated) = (gesture.steps, gesture.ops.len());
            let accumulated_ops = gesture.ops.clone();
            let warnings = gesture_placement_warnings(domain, &accumulated_ops);
            domain.apply_revision = domain.apply_revision.saturating_add(1);
            domain.state_revision = domain.state_revision.saturating_add(1);
            domain.sync_session();
            Ok(ToolResponse::success(serde_json::json!({
                "gesture": {
                    "id": gesture_id,
                    "phase": "move",
                    "steps": steps,
                    "accumulatedOps": accumulated,
                    "committed": false,
                },
                "warnings": warnings,
                "historyCommits": domain.commit_count(),
                "commitModel": "none",
            }))
            .to_value())
        }
        GesturePhase::Cancel => {
            if payload_present {
                return Err(fault_json!(invalid_param,
                    "gesturePhase:\"cancel\" 不带 `ops` / `placement`（取消即回滚全部预览）",
                    "reason": "gestureCancelWithOps", "field": "ops"));
            }
            let Some(gesture) = domain.gesture.take() else {
                return Err(fault_json!(conflict,
                    format!("没有进行中的手势 `{gesture_id}` 可取消"),
                    "reason": "gestureNotActive", "gestureId": gesture_id));
            };
            if gesture.id != gesture_id {
                let fault = gesture_guard_fault(domain, call.tool.name);
                domain.gesture = Some(gesture);
                return Err(fault);
            }
            // 逆序施加逆操作恢复手势前状态（预览 op 均由本会话施加）。
            let active = domain.active.as_mut().ok_or_else(no_active_project)?;
            *active.cached_digest.borrow_mut() = None;
            *active.clip_digest_cache.borrow_mut() = store::ClipDigestCache::new();
            *active.entity_id_index.borrow_mut() = None;
            for op in gesture.ops.iter().rev() {
                op.apply_inverse(&mut active.project)
                    .map_err(|failure| error::from_model("gesture cancel rollback", &failure))?;
            }
            domain.apply_revision = domain.apply_revision.saturating_add(1);
            domain.state_revision = domain.state_revision.saturating_add(1);
            domain.sync_session();
            Ok(ToolResponse::success(serde_json::json!({
                "gesture": {
                    "id": gesture_id,
                    "phase": "cancel",
                    "steps": gesture.steps,
                    "committed": false,
                    "rolledBackOps": gesture.ops.len(),
                },
                "historyCommits": domain.commit_count(),
                "commitModel": "none",
            }))
            .to_value())
        }
        GesturePhase::End => {
            if domain.gesture.is_none() && !payload_present {
                return Err(fault_json!(conflict,
                    format!("没有进行中的手势 `{gesture_id}` 可结束（先 move 或在 end 带 ops/placement）"),
                    "reason": "gestureNotActive", "gestureId": gesture_id));
            }
            if let Some(gesture) = &domain.gesture
                && gesture.id != gesture_id
            {
                return Err(gesture_guard_fault(domain, call.tool.name));
            }
            // end 自带最后一步 ops：先预览施加再合成记账。
            let mut buffer = domain.gesture.take().unwrap_or_else(|| GestureBuffer {
                id: gesture_id.to_owned(),
                ops: Vec::new(),
                steps: 0,
                base_commit: domain.active_head().unwrap_or_default(),
                base_undone: domain.undo_display().undone,
            });
            if payload_present {
                let compiled = match compile_gesture_step(domain, call) {
                    Ok(compiled) => compiled,
                    Err(fault) => {
                        domain.gesture = Some(buffer);
                        return Err(fault);
                    }
                };
                if let Err(fault) = apply_gesture_ops(domain, &compiled) {
                    domain.gesture = Some(buffer);
                    return Err(fault);
                }
                buffer.steps += 1;
                buffer.ops.extend(compiled);
            }
            let steps = buffer.steps;
            let composed = compose_gesture_ops(buffer.ops);
            if composed.is_empty() {
                // 净位移为零：预览已回到原状，不写任何历史。
                domain.apply_revision = domain.apply_revision.saturating_add(1);
                domain.state_revision = domain.state_revision.saturating_add(1);
                domain.sync_session();
                return Ok(ToolResponse::success(serde_json::json!({
                    "gesture": {
                        "id": gesture_id,
                        "phase": "end",
                        "steps": steps,
                        "committed": false,
                        "composedOps": 0,
                    },
                    "historyCommits": domain.commit_count(),
                    "commitModel": "none",
                }))
                .to_value());
            }
            let branch_before_gesture = domain.active_branch().to_owned();
            // 一次记账：提案分支提交（合成 op）+ 合并提交（同 op，
            // 已施加只记账），与普通 autoMerge 的历史形态一致。
            let now_ms = domain.now_ms();
            let proposal_id = EntityId::new();
            let branch = format!(
                "{PROPOSAL_BRANCH_PREFIX}{}",
                proposal_id.to_canonical_string()
            );
            let title = format!("gesture {gesture_id} ({steps} steps)");
            let stamped: Vec<StampedOp> = composed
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
                let graph = domain.graph.make_mut();
                graph
                    .create_branch(branch.clone(), &buffer.base_commit)
                    .map_err(|failure| error::from_model("gesture proposal branch", &failure))?;
                graph
                    .append(
                        CommitDraft::new(
                            EntityId::new(),
                            branch.clone(),
                            AGENT_NAME,
                            title.clone(),
                        )
                        .with_created_at(now_ms)
                        .with_ops(stamped.clone()),
                    )
                    .map_err(|failure| error::from_model("gesture proposal branch", &failure))?
            };
            domain.restore_active_branch();
            let message = arg_str(call, "mergeCommitMessage")
                .map(str::to_owned)
                .unwrap_or_else(|| format!("merge proposal {proposal_id}"));
            let merge_commit = {
                let Domain {
                    active,
                    graph,
                    undo,
                    ..
                } = domain;
                let active = active.as_mut().ok_or_else(no_active_project)?;
                *active.cached_digest.borrow_mut() = None;
                *active.clip_digest_cache.borrow_mut() = store::ClipDigestCache::new();
                *active.entity_id_index.borrow_mut() = None;
                let merge_commit = undo_session::commit_merge_recorded(
                    graph.make_mut(),
                    &mut active.project,
                    undo,
                    CommitRequest {
                        now_ms,
                        origin: OpOrigin::McpProposal {
                            proposal_id,
                            agent_name: AGENT_NAME.to_owned(),
                        },
                        message: message.clone(),
                        ops: composed.clone(),
                    },
                    &[head_commit],
                )
                .map_err(undo_refusal_to_fault)?;
                if now_ms > 0 {
                    active.project.metadata.modified_at_unix_ms = now_ms;
                }
                merge_commit
            };
            domain.session_commits_depth = domain.session_commits_depth.saturating_add(1);
            domain.proposals.insert(
                proposal_id,
                Proposal {
                    id: proposal_id,
                    branch: branch.clone(),
                    kind: "notes",
                    title,
                    description: format!("手势拖拽合并: {steps} 步"),
                    status: ProposalStatus::Merged,
                    base_commit: buffer.base_commit,
                    base_undone: buffer.base_undone,
                    head_commit,
                    merge_commit: Some(merge_commit),
                    ops: stamped,
                    created_at: now_ms,
                    created_seq: domain.next_proposal_created_seq(),
                    resolved_at: Some(now_ms),
                    resolution: Some(message),
                    base_device_chains: BTreeMap::new(),
                    base_routing_edges: BTreeMap::new(),
                    base_clip_note_ids: BTreeMap::new(),
                    base_transform_clip_ids: BTreeSet::new(),
                },
            );
            domain.restore_active_branch();
            domain.graph.make_mut().remove_branch(&branch);
            domain.apply_revision = domain.apply_revision.saturating_add(1);
            domain.state_revision = domain.state_revision.saturating_add(1);
            domain.sync_session();
            // 手势 end 绕过 `apply` 记账，undo 后分叉同样必须披露（T-FIX-2020765）。
            let warnings = gesture_placement_warnings(domain, &composed);
            let response = disclose_branch_fork_if_any(
                domain,
                &branch_before_gesture,
                buffer.base_undone,
                ToolResponse::success(serde_json::json!({
                    "gesture": {
                        "id": gesture_id,
                        "phase": "end",
                        "steps": steps,
                        "committed": true,
                        "composedOps": composed.len(),
                    },
                    "warnings": warnings,
                    "proposalId": proposal_id.to_canonical_string(),
                    "mergeCommit": merge_commit.to_canonical_string(),
                    "historyCommits": domain.commit_count(),
                    "commitModel": "proposalAutoMerged",
                })),
            );
            Ok(response.to_value())
        }
    }
}

/// 真调用：`plan` + `apply`（手势调用在此拦截，见 T-FIX-2020313）。
pub fn execute(domain: &mut Domain, call: &ToolCall) -> Result<Value, ErrorObject> {
    match execute_inner(domain, call) {
        Ok(value) => Ok(value),
        Err(fault) => fault.into_result(),
    }
}

fn execute_inner(domain: &mut Domain, call: &ToolCall) -> Result<Value, Fault> {
    if let Some((gesture_id, phase)) = parse_gesture_args(call)? {
        return execute_gesture(domain, call, &gesture_id, phase);
    }
    let planned = plan(domain, call)?;
    if domain.gesture.is_some()
        && (planned.mutates_project()
            || planned.mutates_project_state()
            || matches!(
                planned,
                Plan::Save { .. } | Plan::Open(..) | Plan::Close { .. }
            ))
    {
        return Err(gesture_guard_fault(domain, call.tool.name));
    }
    let history_pruned_before =
        if matches!(call.tool.name, "yeban_open_project" | "yeban_close_project") {
            None
        } else {
            Some(domain.graph().pruned_total())
        };
    let mut response = apply(domain, planned)?;
    if let Some(pruned_before) = history_pruned_before
        && let Some(warning) = history_prune_receipt_warning(pruned_before, domain)
        && let crate::tools::ToolResponse::Success { data } = &mut response
        && let Some(object) = data.as_object_mut()
    {
        let warnings = object
            .entry("warnings".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(array) = warnings.as_array_mut() {
            let already_disclosed = array
                .iter()
                .any(|item| item.get("code").and_then(Value::as_str) == Some("historyPruned"));
            if !already_disclosed {
                array.push(warning);
            }
        }
    }
    Ok(response.to_value())
}

/// `dryRun` 的领域侧：**只读**差异预览载荷。
pub fn preview(domain: &Domain, call: &ToolCall) -> Result<Value, Fault> {
    if parse_gesture_args(call)?.is_some() {
        return Err(fault_json!(invalid_param,
            "dryRun 不支持手势调用（手势 move 本身就是预览，end 才记账）",
            "reason": "gestureDryRunUnsupported"));
    }
    if call.tool.name == "yeban_export_stems" {
        return preview_export_stems_fast(domain, call);
    }
    plan(domain, call).and_then(|planned| planned.describe(domain))
}

/// Fast non-rendering `dryRun` preview for `yeban_export_stems` (avoids N+1 PCM renders).
fn preview_export_stems_fast(domain: &Domain, call: &ToolCall) -> Result<Value, Fault> {
    let project = require_active(domain)?;
    let (arguments, range) = resolve_range_arguments(project, &call.arguments, domain.locale())?;
    let mut request = stems::validate(domain.locale(), &arguments)?;
    if let Some(range) = &range {
        request.section = range.section.clone();
    }
    let project_path = domain.active.as_ref().map(|active| active.path.as_path());
    ensure_render_audio_assets_present(domain, project)?;
    store::guard_directory_output(&request.out_dir, project_path)?;
    if let Some(ref track_ids) = request.track_ids {
        for tid in track_ids {
            if !project.tracks.contains_key(tid) {
                return Err(fault_json!(
                    track_not_found,
                    format!("trackIds 中轨道 `{tid}` 不存在"),
                    "field": "trackIds",
                    "trackId": tid.to_canonical_string(),
                    "reason": "trackNotFound",
                ));
            }
        }
    }
    let render_range = stems::preview_render_range(project, &request)?;
    // T-FIX-2020754: preview carries the real basis plan (frames/cap/
    // durationSource/exportEnd warning) and rejects over-cap plans
    // exactly like the real export instead of previewing false success.
    let (basis_frames, duration_source, export_end_warning) =
        stems::preview_basis(project, &request)?;
    // T-FIX-2020594 (ISS-MYA0TSS5-FC55E8): the preview is the real plan —
    // empty / non-source tracks are skipped here exactly as the real export
    // skips them, never promised as phantom stems.
    let (planned, skipped) = stems::preview_plan(project, &request)?;
    let paths: Vec<std::path::PathBuf> = planned.iter().map(|(_, path)| path.clone()).collect();
    let overwrite = request.overwrite;
    // ISS-MY9VL1O6-1ABD4C: dryRun 必须与真实执行同口径拒绝目录目标
    // （stem 或 manifest 落点是目录），不得预览假成功。
    for path in &paths {
        store::guard_file_output(path, project_path, "wav")?;
    }
    store::guard_file_output(
        &request.out_dir.join(stems::STEMS_MANIFEST_FILE_NAME),
        project_path,
        "json",
    )?;
    if !overwrite {
        for path in &paths {
            if path.exists() {
                return Err(fault_json!(
                    conflict,
                    format!("目标分轨文件已存在且 overwrite=false：{}", path.display()),
                    "path": path.display().to_string(),
                    "reason": "stemTargetExists",
                ));
            }
        }
    }
    let planned_stems: Vec<Value> = planned
        .iter()
        .map(|(entry, path)| {
            serde_json::json!({
                "index": entry.index,
                "trackId": entry.track_id.to_canonical_string(),
                "trackName": entry.name,
                "path": path.display().to_string(),
            })
        })
        .collect();
    // Same skipped-track shape (camelCase reason, hint) as the real receipt.
    let skipped_tracks: Vec<Value> = skipped.iter().map(|item| item.to_value()).collect();
    let mut preview = serde_json::json!({
        "dryRun": true,
        "tool": call.tool.name,
        "outDir": request.out_dir.display().to_string(),
        "stemCount": planned_stems.len(),
        "stems": planned_stems,
        "skippedTracks": skipped_tracks,
        "stemIndexRule": stems::STEM_INDEX_RULE,
        "stemIndexRuleNote": stems::STEM_INDEX_RULE_NOTE,
        "renderSkipped": true,
    });
    preview["frames"] = serde_json::json!(basis_frames);
    preview["maxFrames"] = serde_json::json!(render::MAX_RENDER_FRAMES);
    preview["request"] = request.to_value();
    if !request.duplicate_track_ids.is_empty() {
        let warning = stems::duplicate_track_ids_warning(&request.duplicate_track_ids);
        match preview.get_mut("warnings") {
            Some(Value::Array(existing)) => existing.push(warning),
            _ => {
                preview["warnings"] = serde_json::json!([warning]);
            }
        }
    }
    preview["sampleRate"] = serde_json::json!(request.effective_sample_rate(project).hz());
    preview["request"] = request.to_value();
    preview["durationSeconds"] = serde_json::json!(
        basis_frames as f64 / f64::from(request.effective_sample_rate(project).hz().max(1))
    );
    preview["durationSource"] = serde_json::json!(duration_source);
    if let Some(warning) = export_end_warning {
        match preview.get_mut("warnings") {
            Some(Value::Array(existing)) => existing.push(warning),
            _ => {
                preview["warnings"] = serde_json::json!([warning]);
            }
        }
    }
    if let Some(range) = render_range {
        let sample_rate = request.effective_sample_rate(project).hz();
        let range_frames = range.end_frame.saturating_sub(range.start_frame);
        let predicted_tail_fade =
            (((f64::from(sample_rate) * 0.005).round() as u64).max(1)).min(range_frames);
        stems::insert_render_range(&mut preview, Some(range), sample_rate, predicted_tail_fade);
    }
    if planned_stems.is_empty() {
        match preview.get_mut("warnings") {
            Some(Value::Array(existing)) => existing.push(stems::zero_stem_warning()),
            _ => {
                preview["warnings"] = serde_json::json!([stems::zero_stem_warning()]);
            }
        }
    }
    if let Some((section_id, section_name)) = &request.section {
        preview["sectionId"] = Value::from(section_id.to_canonical_string());
        preview["sectionName"] = Value::from(section_name.clone());
    }
    let mut overwritten_files: Vec<std::path::PathBuf> = Vec::new();
    if overwrite {
        overwritten_files.extend(paths.iter().filter(|path| path.exists()).cloned());
        let manifest_path = request.out_dir.join(stems::STEMS_MANIFEST_FILE_NAME);
        if manifest_path.symlink_metadata().is_ok() {
            overwritten_files.push(manifest_path);
        }
    }
    stems::insert_overwrite_disclosure(&mut preview, overwrite, &overwritten_files);
    let stale_stem_files = if overwrite {
        stems::stale_stem_files(&request.out_dir, &paths)
    } else {
        Vec::new()
    };
    stems::insert_stale_stem_files_disclosure(&mut preview, &stale_stem_files);
    attach_export_pending_disclosure(domain, &mut preview);
    Ok(preview)
}

impl render::AssetStore for Domain {
    /// 会话 CAS 池的只读投影（`ARCH-SEC-003` 的 `assets/{sha256}`）。
    fn asset(&self, hash: &AssetHash) -> Option<&[u8]> {
        Domain::asset(self, hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_safety_warnings_cover_macro_sampler_and_preset_shadowing() {
        use yeban_model::preset::{TrackPresetSnapshot, TrackPresetState};
        use yeban_model::{AutomationLane, AutomationPoint, CurveType};
        let mut project = yeban_model::samples::filled_project();
        let lead_id = *project
            .tracks
            .keys()
            .find(|id| **id != project.master_bus_track_id)
            .expect("lead track");
        let master_id = project.master_bus_track_id;

        // Issue #1/#2: macro target lane readEnabled=false and Macro lane dual source warnings.
        let target = AutomationTarget::DeviceParam {
            track_id: lead_id,
            slot_index: 0,
            param_index: 0,
        };
        {
            let track = project.tracks.get_mut(&lead_id).expect("lead");
            let mut lane = AutomationLane::implicit(target);
            lane.read_enabled = false;
            lane.points.insert(
                lead_id,
                AutomationPoint {
                    id: lead_id,
                    tick: 0,
                    value: 1200.0,
                    curve: CurveType::Linear,
                },
            );
            track.automation_lanes.insert(target, lane);
        }
        let macro_ops = vec![Op::SetMacro {
            track_id: lead_id,
            macro_index: 0,
            old_val: 0.5,
            new_val: 1.0,
        }];
        let warnings = proposal_warnings(
            &project.clone(),
            &project.clone(),
            &macro_ops,
            None,
            Locale::ZhCn,
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.get("code") == Some(&Value::from("macroTargetLaneReadDisabled"))),
            "readEnabled=false 宏目标必须告警: {warnings:?}"
        );
        {
            let track = project.tracks.get_mut(&lead_id).expect("lead");
            track
                .automation_lanes
                .get_mut(&target)
                .expect("lane")
                .read_enabled = true;
            let macro_target = AutomationTarget::Macro {
                track_id: lead_id,
                macro_index: 0,
            };
            let mut macro_lane = AutomationLane::implicit(macro_target);
            macro_lane.points.insert(
                master_id,
                AutomationPoint {
                    id: master_id,
                    tick: 0,
                    value: 1.0,
                    curve: CurveType::Linear,
                },
            );
            track.automation_lanes.insert(macro_target, macro_lane);
        }
        let warnings2 = proposal_warnings(
            &project.clone(),
            &project.clone(),
            &macro_ops,
            None,
            Locale::ZhCn,
        );
        assert!(
            warnings2
                .iter()
                .any(|w| w.get("code") == Some(&Value::from("macroAutomationShadowedByBakedLane"))),
            "Macro 泳道与烘焙目标泳道双源必须告警: {warnings2:?}"
        );

        // Issue #4/#5: sampler + InternalInstrument dual source must warn.
        {
            let track = project.tracks.get_mut(&lead_id).expect("lead");
            track.sampler = Some(yeban_model::SamplerBinding {
                path: "instruments/tone440.sfz".to_owned(),
                note_octave_override: None,
            });
        }
        let warnings3 = proposal_warnings(
            &project.clone(),
            &project.clone(),
            &[Op::SetTrackSampler {
                track_id: lead_id,
                old_sampler: None,
                new_sampler: project.tracks[&lead_id].sampler.clone(),
            }],
            None,
            Locale::ZhCn,
        );
        assert!(
            warnings3.iter().any(|w| {
                w.get("code") == Some(&Value::from("multipleInternalInstruments"))
                    && w.get("reason") == Some(&Value::from("samplerAndInternalInstrument"))
            }),
            "sampler + 内部乐器必须给 multipleInternalInstruments 告警: {warnings3:?}"
        );
        // Issue #3: merge-time warning recomputation catches a lane added after proposal creation.
        let lane_target = AutomationTarget::TrackVolume { track_id: lead_id };
        let mut after = project.clone();
        after.tracks.get_mut(&lead_id).expect("lead").volume_db = 6.0;
        let param_warning = proposal_warnings(
            &project,
            &after,
            &[Op::SetParam {
                target: lane_target,
                old_val: -3.0,
                new_val: 6.0,
            }],
            None,
            Locale::ZhCn,
        );
        assert!(
            param_warning
                .iter()
                .any(|w| w.get("code") == Some(&Value::from("parameterShadowedByAutomation"))),
            "合并时重算 parameterShadowedByAutomation: {param_warning:?}"
        );

        // Issue #6 + #5: stale base rebases InsertDevice to tail and snapshots merge-time sampler.
        let base = project.clone();
        let snapshot = Proposal {
            id: master_id,
            branch: "ai/proposal-test".to_owned(),
            kind: kinds::PRESET,
            title: "test".to_owned(),
            description: "test".to_owned(),
            status: ProposalStatus::Open,
            base_commit: master_id,
            base_undone: 0,
            head_commit: master_id,
            merge_commit: None,
            ops: vec![
                StampedOp::new(
                    OpOrigin::McpProposal {
                        proposal_id: master_id,
                        agent_name: "test".to_owned(),
                    },
                    0,
                    Op::InsertDevice {
                        track_id: lead_id,
                        slot_index: 0,
                        // 新设备身份：克隆既有设备会被 rebase 判为已达成丢弃。
                        device: yeban_model::DeviceDefinition {
                            id: EntityId::new(),
                            ..base.tracks[&lead_id].devices[0].clone()
                        },
                    },
                ),
                StampedOp::new(
                    OpOrigin::McpProposal {
                        proposal_id: master_id,
                        agent_name: "test".to_owned(),
                    },
                    0,
                    Op::SetTrackPreset {
                        track_id: lead_id,
                        old_preset: None,
                        new_preset: Some(TrackPresetState {
                            preset_id: Some("test".to_owned()),
                            previous: Some(TrackPresetSnapshot::default()),
                            ..TrackPresetState::default()
                        }),
                    },
                ),
            ],
            created_at: 0,
            created_seq: 0,
            resolved_at: None,
            resolution: None,
            base_device_chains: BTreeMap::new(),
            base_routing_edges: BTreeMap::new(),
            base_clip_note_ids: BTreeMap::new(),
            base_transform_clip_ids: BTreeSet::new(),
        };
        let outcome = proposal_rebase::rebase_merge_ops(&base, &snapshot, true);
        let (ops, rebase_warnings) = (outcome.ops, outcome.warnings);
        match &ops[0] {
            Op::InsertDevice { slot_index, .. } => {
                assert_eq!(*slot_index, base.tracks[&lead_id].devices.len());
            }
            other => panic!("expected InsertDevice, got {other:?}"),
        }
        assert!(
            rebase_warnings
                .iter()
                .any(|w| w.get("code") == Some(&Value::from("proposalInsertDeviceAppended")))
        );
        match &ops[1] {
            Op::SetTrackPreset {
                new_preset: Some(state),
                ..
            } => {
                assert_eq!(
                    state.previous.as_ref().and_then(|p| p.sampler.clone()),
                    base.tracks[&lead_id].sampler
                );
            }
            other => panic!("expected SetTrackPreset, got {other:?}"),
        }
        // Bypass must not clear a sampler binding added after preset apply.
        let mut preset_base = project.clone();
        preset_base.tracks.get_mut(&lead_id).expect("lead").preset =
            Some(Box::new(TrackPresetState {
                preset_id: Some("test".to_owned()),
                bypassed: false,
                previous: Some(TrackPresetSnapshot::default()),
                ..TrackPresetState::default()
            }));
        let (bypass_ops, _) =
            preset::build_bypass_ops(&preset_base, &lead_id, true, &BTreeMap::new())
                .expect("build bypass ops");
        assert!(
            !bypass_ops.iter().any(|op| matches!(
                op,
                Op::SetTrackSampler {
                    new_sampler: None,
                    ..
                }
            )),
            "旁通不得清掉快照外 sampler 绑定: {bypass_ops:?}"
        );
    }

    /// T-FIX-2016915：恢复提示必须与实现一致——未合并提案随工程保存
    /// 落盘（`proposals.json`）、重开恢复，无需先合并；修前文案称提案
    /// 只在内存、结束会话即丢失、先合并再落盘，与恢复实现矛盾。
    #[test]
    fn proposal_persistence_hint_matches_restore_2016915() {
        let hint = Locale::ZhCn.render(Msg::ProposalPersistenceHint, &[]);
        assert!(
            hint.contains("未合并提案随工程保存落盘"),
            "hint must state unmerged proposals persist on save: {hint}"
        );
        assert!(
            hint.contains("重开") && hint.contains("无需先合并"),
            "hint must state reopen restores them without merging first: {hint}"
        );
        assert!(
            !hint.contains("只在活跃工程内存里") && !hint.contains("结束会话即丢失"),
            "hint must not claim proposals live only in memory: {hint}"
        );
    }

    /// T-FIX-2016700（裁决 3868 F-05）：目录盘点的样本口径必须与音频导入常量
    /// 同源——wave/aifc 计入 sampleFileCount 且不在 unsupported 清单；
    /// mp3 是否计数完全由导入常量决定（2012321 把 mp3 入表后自动翻转，
    /// 本判据不写死清单项数）。
    #[test]
    fn t2016700_directory_sample_extensions_follow_import_constant() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-t2016700-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("建判据临时目录");
        for name in [
            "kick.wave",
            "snare.aifc",
            "hat.wav",
            "loop.mp3",
            "notes.txt",
        ] {
            std::fs::write(dir.join(name), b"x").expect("写判据样本文件");
        }
        let plan = plan_list_instruments_directory(&dir.to_string_lossy(), None, None, 0, false)
            .expect("目录盘点必须成功");
        let data = match plan {
            Plan::ListInstruments { data } => data,
            _ => panic!("目录模式必须产出 ListInstruments"),
        };
        let _ = std::fs::remove_dir_all(&dir);
        let mp3_is_sample = yeban_decode::SUPPORTED_AUDIO_IMPORT_EXTENSIONS.contains(&"mp3");
        assert_eq!(
            data["sampleFileCount"].as_u64(),
            Some(if mp3_is_sample { 4 } else { 3 }),
            "wave/aifc/wav 必须计入 sampleFileCount，mp3 按导入常量口径: {data}"
        );
        let unsupported = data["unsupportedExamples"]
            .as_array()
            .expect("unsupportedExamples 必须是数组");
        for entry in unsupported {
            let text = entry.as_str().unwrap_or_default();
            assert!(
                !text.ends_with(".wave") && !text.ends_with(".aifc"),
                "wave/aifc 不得出现在 unsupported 清单: {text}"
            );
            assert!(
                !text.ends_with(".mp3") || !mp3_is_sample,
                "mp3 在导入常量内时不得出现在 unsupported 清单: {text}"
            );
        }
        assert_eq!(
            unsupported
                .iter()
                .any(|entry| entry.as_str().unwrap_or_default().ends_with(".mp3")),
            !mp3_is_sample,
            "mp3 的 unsupported 归属必须与导入常量一致: {data}"
        );
        assert_eq!(
            data["unsupportedFileCount"].as_u64(),
            Some(if mp3_is_sample { 1 } else { 2 }),
            "unsupported 只剩 notes.txt（mp3 按导入常量口径）: {data}"
        );
    }
    /// T-FIX-2020320：目录模式窗口/过滤/缓存——`query` 只解析命中、
    /// `limit`/`offset` 切窗口且带续取信号、树指纹未变不重解析、
    /// 树变了只重解析命中集、`refresh` 强制重扫。
    #[test]
    fn t2020320_directory_window_filter_and_cache() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-t2020320-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("建判据临时目录");
        std::fs::write(dir.join("a.wav"), b"RIFF").expect("写样本");
        for name in [
            "piano-a.sfz",
            "piano-b.sfz",
            "strings-c.sfz",
            "strings-d.sfz",
            "strings-e.sfz",
        ] {
            std::fs::write(dir.join(name), "<region> sample=a.wav key=60\n").expect("写 SFZ");
        }
        let root = dir.to_string_lossy().into_owned();
        let data_of = |plan: Plan| match plan {
            Plan::ListInstruments { data } => data,
            _ => panic!("目录模式必须产出 ListInstruments"),
        };

        // 冷扫：全量解析，count=totalCount=matchedCount。
        let cold =
            data_of(plan_list_instruments_directory(&root, None, None, 0, false).expect("冷扫"));
        assert_eq!(cold["count"].as_u64(), Some(5), "{cold}");
        assert_eq!(cold["totalCount"].as_u64(), Some(5), "{cold}");
        assert_eq!(cold["matchedCount"].as_u64(), Some(5), "{cold}");
        assert_eq!(cold["reparsedInstrumentCount"].as_u64(), Some(5), "{cold}");
        assert_eq!(cold["cacheHit"].as_bool(), Some(false), "{cold}");
        assert_eq!(cold["hasMore"].as_bool(), Some(false), "{cold}");

        // 树未变：整表复用，零重解析。
        let warm =
            data_of(plan_list_instruments_directory(&root, None, None, 0, false).expect("热扫"));
        assert_eq!(warm["cacheHit"].as_bool(), Some(true), "{warm}");
        assert_eq!(warm["reparsedInstrumentCount"].as_u64(), Some(0), "{warm}");
        assert_eq!(warm["instruments"], cold["instruments"], "{warm}");

        // 过滤：只命中 piano 两件，合计按命中集。
        let filtered = data_of(
            plan_list_instruments_directory(&root, Some("PIANO"), None, 0, false).expect("过滤扫"),
        );
        assert_eq!(filtered["matchedCount"].as_u64(), Some(2), "{filtered}");
        assert_eq!(filtered["count"].as_u64(), Some(2), "{filtered}");
        assert_eq!(filtered["totalCount"].as_u64(), Some(5), "{filtered}");
        assert_eq!(
            filtered["declaredSampleCount"].as_u64(),
            Some(2),
            "{filtered}"
        );

        // 窗口：limit/offset 切片 + 续取信号。
        let page = data_of(
            plan_list_instruments_directory(&root, None, Some(2), 0, false).expect("第一页"),
        );
        assert_eq!(page["count"].as_u64(), Some(2), "{page}");
        assert_eq!(page["hasMore"].as_bool(), Some(true), "{page}");
        assert_eq!(page["nextOffset"].as_u64(), Some(2), "{page}");
        let tail =
            data_of(plan_list_instruments_directory(&root, None, Some(2), 4, false).expect("尾页"));
        assert_eq!(tail["count"].as_u64(), Some(1), "{tail}");
        assert_eq!(tail["hasMore"].as_bool(), Some(false), "{tail}");
        assert!(tail["nextOffset"].is_null(), "{tail}");

        // refresh 强制重解析命中集。
        let refreshed = data_of(
            plan_list_instruments_directory(&root, Some("piano"), None, 0, true).expect("强制重扫"),
        );
        assert_eq!(
            refreshed["reparsedInstrumentCount"].as_u64(),
            Some(2),
            "{refreshed}"
        );
        assert_eq!(refreshed["cacheHit"].as_bool(), Some(false), "{refreshed}");

        // 树变化（原地改一件 SFZ）：指纹失效，只重解析命中集，
        // 扩宽查询时只补解析缺口。
        std::fs::write(
            dir.join("strings-c.sfz"),
            "<region> sample=a.wav key=60\n<region> sample=a.wav key=62\n",
        )
        .expect("改 SFZ");
        let narrowed = data_of(
            plan_list_instruments_directory(&root, Some("piano"), None, 0, false)
                .expect("树变后窄查"),
        );
        assert_eq!(
            narrowed["reparsedInstrumentCount"].as_u64(),
            Some(2),
            "{narrowed}"
        );
        let widened = data_of(
            plan_list_instruments_directory(&root, None, None, 0, false).expect("扩宽查询"),
        );
        assert_eq!(
            widened["reparsedInstrumentCount"].as_u64(),
            Some(3),
            "{widened}"
        );
        // 同一件内重复声明同一路径按集合去重（strings-c 两 region 同指 a.wav）。
        assert_eq!(
            widened["declaredSampleCount"].as_u64(),
            Some(5),
            "{widened}"
        );

        // 工具规格必须广播新参数（否则调用方无从发现、且会被未知参数拒绝）。
        let spec = crate::tools::tool("yeban_list_instruments").expect("工具已注册");
        for name in ["query", "limit", "offset", "refresh"] {
            assert!(spec.param(name).is_some(), "规格缺参数 {name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-2020338：目录模式四类显式化——隐藏默认排除并披露、
    /// symlink 目录跟随（环/别名跳过并披露）、断链披露、垃圾不产
    /// 假行（parseError/零 region 标注）、同文件别名去重、同内容
    /// 副本标注；query/limit/缓存口径不破坏。
    #[cfg(unix)]
    #[test]
    fn t2020338_directory_hidden_symlink_garbage_duplicate() {
        let base = std::env::temp_dir().join(format!(
            "yeban-t2020338-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let root_dir = base.join("lib");
        let external = base.join("external");
        std::fs::create_dir_all(root_dir.join("copy")).expect("建 copy");
        std::fs::create_dir_all(root_dir.join(".hidden-dir")).expect("建隐藏目录");
        std::fs::create_dir_all(&external).expect("建外部目录");
        std::fs::write(root_dir.join("a.wav"), b"RIFF").expect("写样本");
        std::fs::write(external.join("a.wav"), b"RIFF").expect("写外部样本");
        let piano = "<region> sample=a.wav key=60\n";
        std::fs::write(root_dir.join("piano.sfz"), piano).expect("写 piano");
        std::fs::write(root_dir.join("copy/piano-copy.sfz"), piano).expect("写副本");
        std::fs::write(root_dir.join(".hidden.sfz"), piano).expect("写隐藏 SFZ");
        std::fs::write(root_dir.join(".hidden-dir/secret.sfz"), piano).expect("写隐藏目录 SFZ");
        std::fs::write(root_dir.join(".DS_Store"), b"junk").expect("写隐藏垃圾");
        std::fs::write(root_dir.join("garbage.txt"), b"junk").expect("写垃圾");
        std::fs::write(root_dir.join("broken.sfz"), [0xff, 0xfe, 0x00]).expect("写坏 SFZ");
        std::fs::write(root_dir.join("empty.sfz"), "not an sfz at all\n").expect("写空 SFZ");
        std::fs::write(external.join("ext.sfz"), piano).expect("写外部 SFZ");
        std::os::unix::fs::symlink(root_dir.join("piano.sfz"), root_dir.join("link.sfz"))
            .expect("建文件别名");
        std::os::unix::fs::symlink(&external, root_dir.join("linked-dir")).expect("建目录链接");
        std::os::unix::fs::symlink(&root_dir, root_dir.join("cycle")).expect("建环链接");
        std::os::unix::fs::symlink(root_dir.join("nope.sfz"), root_dir.join("broken-link.sfz"))
            .expect("建断链");
        let root = root_dir.to_string_lossy().into_owned();
        let data_of = |plan: Plan| match plan {
            Plan::ListInstruments { data } => data,
            _ => panic!("目录模式必须产出 ListInstruments"),
        };
        let data =
            data_of(plan_list_instruments_directory(&root, None, None, 0, false).expect("目录扫"));
        let paths: Vec<&str> = data["instruments"]
            .as_array()
            .expect("instruments 数组")
            .iter()
            .filter_map(|row| row["path"].as_str())
            .collect();
        assert_eq!(data["totalCount"].as_u64(), Some(5), "{data}");
        assert_eq!(paths.len(), 5, "{data}");
        for banned in [".hidden.sfz", "secret.sfz", "link.sfz", "cycle"] {
            assert!(
                !paths.iter().any(|path| path.contains(banned)),
                "{banned} 不得入列: {paths:?}"
            );
        }
        assert!(
            paths
                .iter()
                .any(|path| path.ends_with("linked-dir/ext.sfz")),
            "symlink 目录必须跟随: {paths:?}"
        );
        assert_eq!(data["hiddenSkippedCount"].as_u64(), Some(3), "{data}");
        assert_eq!(data["symlinkedDirCount"].as_u64(), Some(1), "{data}");
        assert_eq!(data["skippedSymlinkDirCount"].as_u64(), Some(1), "{data}");
        assert_eq!(data["brokenSymlinkCount"].as_u64(), Some(1), "{data}");
        assert_eq!(data["duplicatePathCount"].as_u64(), Some(1), "{data}");
        assert_eq!(data["duplicateContentCount"].as_u64(), Some(2), "{data}"); // piano 与 ext 均与 copy 同内容
        assert_eq!(data["parseFailureCount"].as_u64(), Some(1), "{data}");
        assert_eq!(data["emptyInstrumentCount"].as_u64(), Some(1), "{data}");
        let rows = data["instruments"].as_array().expect("rows");
        let broken = rows
            .iter()
            .find(|row| {
                row["path"]
                    .as_str()
                    .is_some_and(|p| p.ends_with("broken.sfz"))
            })
            .expect("broken 行保留");
        assert_eq!(broken["valid"].as_bool(), Some(false), "{broken}");
        assert!(broken["parseError"].is_string(), "{broken}");
        let empty = rows
            .iter()
            .find(|row| {
                row["path"]
                    .as_str()
                    .is_some_and(|p| p.ends_with("empty.sfz"))
            })
            .expect("empty 行保留");
        assert_eq!(empty["regions"].as_u64(), Some(0), "{empty}");
        assert!(
            empty["warnings"]
                .as_array()
                .is_some_and(|w| w.iter().any(|v| v.as_str() == Some("noRegions"))),
            "零 region 必须标注: {empty}"
        );
        assert!(
            rows.iter().any(|row| row["duplicateContentOf"].is_string()),
            "同内容副本必须标注 duplicateContentOf: {data}"
        );
        let unsupported = data["unsupportedExamples"].as_array().expect("unsupported");
        assert!(
            unsupported
                .iter()
                .any(|v| v.as_str().is_some_and(|p| p.ends_with("garbage.txt"))),
            "{data}"
        );
        assert!(
            !unsupported
                .iter()
                .any(|v| v.as_str().is_some_and(|p| p.contains(".DS_Store"))),
            "隐藏垃圾不得污染 unsupported: {data}"
        );

        // query/limit/缓存口径不破坏。
        let filtered = data_of(
            plan_list_instruments_directory(&root, Some("piano"), Some(1), 0, false)
                .expect("过滤窗口扫"),
        );
        assert_eq!(filtered["matchedCount"].as_u64(), Some(2), "{filtered}");
        assert_eq!(filtered["count"].as_u64(), Some(1), "{filtered}");
        assert_eq!(filtered["hasMore"].as_bool(), Some(true), "{filtered}");
        let warm =
            data_of(plan_list_instruments_directory(&root, None, None, 0, false).expect("热扫"));
        assert_eq!(warm["cacheHit"].as_bool(), Some(true), "{warm}");
        assert_eq!(warm["totalCount"].as_u64(), Some(5), "{warm}");
        assert_eq!(warm["hiddenSkippedCount"].as_u64(), Some(3), "{warm}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// T-FIX-2020694（ISS-MYACKNCX-C5D6A0）：指向扫描根外的文件 symlink
    /// 与目录 symlink 同一策略——跟随并披露。旧实现把合法外部 SFZ 误报
    /// 为 `#include` 沙箱逃逸解析失败，且 note 不提文件 symlink。
    /// `#include` 真逃逸仍须拒绝（沙箱不放松）。
    #[cfg(unix)]
    #[test]
    fn t2020694_directory_file_symlink_outside_root_followed_and_disclosed() {
        let base = std::env::temp_dir().join(format!(
            "yeban-t2020694-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let outside = base.join("outside6");
        let root_file = base.join("symroot_file");
        let root_dir = base.join("symroot_dir");
        let root_escape = base.join("symroot_escape");
        for dir in [&outside, &root_file, &root_dir, &root_escape] {
            std::fs::create_dir_all(dir).expect("建夹具目录");
        }
        let out_sfz = "<region> sample=tone.wav key=60 lokey=60 hikey=60 pitch_keycenter=60\n";
        std::fs::write(outside.join("out.sfz"), out_sfz).expect("写外部 SFZ");
        std::fs::write(outside.join("tone.wav"), b"RIFF").expect("写外部样本");
        for root in [&root_file, &root_dir] {
            std::fs::write(root.join("local.sfz"), out_sfz).expect("写本地 SFZ");
            std::fs::write(root.join("tone.wav"), b"RIFF").expect("写本地样本");
        }
        std::os::unix::fs::symlink(outside.join("out.sfz"), root_file.join("link_out_file.sfz"))
            .expect("建文件链接");
        std::os::unix::fs::symlink(&outside, root_dir.join("link_out_dir")).expect("建目录链接");
        std::fs::write(
            root_escape.join("escape.sfz"),
            "#include \"../outside6/out.sfz\"\n",
        )
        .expect("写逃逸 SFZ");
        let data_of = |plan: Plan| match plan {
            Plan::ListInstruments { data } => data,
            _ => panic!("目录模式必须产出 ListInstruments"),
        };
        let scan = |root: &PathBuf| {
            data_of(
                plan_list_instruments_directory(&root.to_string_lossy(), None, None, 0, false)
                    .expect("目录扫"),
            )
        };
        // 文件 symlink 路：跟随、有效、不计解析失败、note 披露。
        let file_data = scan(&root_file);
        assert_eq!(
            file_data["parseFailureCount"].as_u64(),
            Some(0),
            "{file_data}"
        );
        assert_eq!(
            file_data["symlinkedFileCount"].as_u64(),
            Some(1),
            "{file_data}"
        );
        let linked = file_data["instruments"]
            .as_array()
            .expect("instruments 数组")
            .iter()
            .find(|row| {
                row["path"]
                    .as_str()
                    .is_some_and(|p| p.ends_with("link_out_file.sfz"))
            })
            .expect("文件链接行保留");
        assert_eq!(linked["valid"].as_bool(), Some(true), "{linked}");
        assert_eq!(linked["symlink"].as_bool(), Some(true), "{linked}");
        assert_eq!(linked["regions"].as_u64(), Some(1), "{linked}");
        assert_eq!(linked["presentSampleCount"].as_u64(), Some(1), "{linked}");
        assert!(linked["parseError"].is_null(), "{linked}");
        assert!(
            file_data["note"]
                .as_str()
                .is_some_and(|note| note.contains("symlink 文件 1 个已跟随")),
            "note 必须披露文件 symlink 处理: {file_data}"
        );
        // 目录 symlink 对照组不回归。
        let dir_data = scan(&root_dir);
        assert_eq!(
            dir_data["parseFailureCount"].as_u64(),
            Some(0),
            "{dir_data}"
        );
        assert_eq!(
            dir_data["symlinkedDirCount"].as_u64(),
            Some(1),
            "{dir_data}"
        );
        assert!(
            dir_data["instruments"]
                .as_array()
                .expect("instruments 数组")
                .iter()
                .any(|row| {
                    row["path"]
                        .as_str()
                        .is_some_and(|p| p.ends_with("link_out_dir/out.sfz"))
                        && row["valid"].as_bool() == Some(true)
                }),
            "目录链接目标必须有效: {dir_data}"
        );
        // 真 #include 逃逸仍拒绝并计解析失败。
        let escape_data = scan(&root_escape);
        assert_eq!(
            escape_data["parseFailureCount"].as_u64(),
            Some(1),
            "{escape_data}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
    /// T-FIX-2020562：缓存指纹不得被同长度同 mtime 改写骗过
    /// （ISS-MY9WIYMX-786ECA）；duplicatePath 披露随 query 过滤
    /// （ISS-MY9WIXU3-50E604）；可见 symlink 不得绕过隐藏排除
    /// （ISS-MY9WIUUU-A3668C）。
    #[cfg(unix)]
    #[test]
    fn t2020562_directory_cache_query_scope_hidden_symlink() {
        let base = std::env::temp_dir().join(format!(
            "yeban-t2020562-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let data_of = |plan: Plan| match plan {
            Plan::ListInstruments { data } => data,
            _ => panic!("目录模式必须产出 ListInstruments"),
        };
        let scan = |root: &PathBuf, query: Option<&str>| {
            data_of(
                plan_list_instruments_directory(&root.to_string_lossy(), query, None, 0, false)
                    .expect("目录扫"),
            )
        };

        // 1) 同长度改写 + 还原 mtime：不得 cacheHit 返回旧 sha256。
        let cache_root = base.join("cache");
        std::fs::create_dir_all(&cache_root).expect("建缓存夹具");
        let one = cache_root.join("One.sfz");
        let v1 = "<control>\n<group>\n<region> sample=none.wav lokey=60 hikey=72\n";
        let v2 = "<control>\n<group>\n<region> sample=none.wav lokey=60 hikey=73\n";
        assert_eq!(v1.len(), v2.len());
        std::fs::write(&one, v1).expect("写 v1");
        let reference = base.join("mtime-reference");
        let copied = std::process::Command::new("cp")
            .args(["-p"])
            .arg(&one)
            .arg(&reference)
            .status()
            .expect("cp -p 保存 mtime");
        assert!(copied.success(), "cp -p 必须成功");
        let cold = scan(&cache_root, None);
        let warm = scan(&cache_root, None);
        assert_eq!(warm["cacheHit"].as_bool(), Some(true), "{warm}");
        let old_sha = cold["instruments"][0]["sha256"].clone();
        std::fs::write(&one, v2).expect("同长度改写");
        let touched = std::process::Command::new("touch")
            .arg("-r")
            .arg(&reference)
            .arg(&one)
            .status()
            .expect("touch -r 还原 mtime");
        assert!(touched.success(), "touch -r 必须成功");
        let after = scan(&cache_root, None);
        assert_eq!(
            after["cacheHit"].as_bool(),
            Some(false),
            "同长度同 mtime 改写不得命中缓存: {after}"
        );
        assert_ne!(
            after["instruments"][0]["sha256"], old_sha,
            "必须返回新内容 sha256: {after}"
        );

        // 2) duplicatePath 随 query 过滤。
        let query_root = base.join("query");
        std::fs::create_dir_all(query_root.join("copy")).expect("建 query 夹具");
        let piano = "<region> sample=a.wav key=60\n";
        std::fs::write(query_root.join("Piano.sfz"), piano).expect("写 Piano");
        std::fs::write(query_root.join("copy/Piano_copy.sfz"), piano).expect("写副本");
        std::os::unix::fs::symlink(
            query_root.join("Piano.sfz"),
            query_root.join("zz_alias.sfz"),
        )
        .expect("建别名");
        let all = scan(&query_root, None);
        assert_eq!(all["duplicatePathCount"].as_u64(), Some(1), "{all}");
        let by_piano = scan(&query_root, Some("Piano"));
        assert_eq!(by_piano["matchedCount"].as_u64(), Some(2), "{by_piano}");
        assert_eq!(
            by_piano["duplicatePathCount"].as_u64(),
            Some(0),
            "query 不匹配的别名不得披露: {by_piano}"
        );
        let by_alias = scan(&query_root, Some("zz_alias"));
        assert_eq!(by_alias["matchedCount"].as_u64(), Some(0), "{by_alias}");
        assert_eq!(
            by_alias["duplicatePathCount"].as_u64(),
            Some(0),
            "query 无命中时不得披露别名: {by_alias}"
        );
        let by_ext = scan(&query_root, Some("sfz"));
        assert_eq!(by_ext["duplicatePathCount"].as_u64(), Some(1), "{by_ext}");

        // 3) 可见 symlink 指向隐藏目录：整棵排除，披露不矛盾。
        let hidden_root = base.join("hidden");
        std::fs::create_dir_all(hidden_root.join(".hidden")).expect("建隐藏夹具");
        std::fs::write(hidden_root.join(".hidden/H.sfz"), piano).expect("写隐藏 SFZ");
        std::os::unix::fs::symlink(
            hidden_root.join(".hidden/nope.sfz"),
            hidden_root.join(".hidden/BrokenInside.sfz"),
        )
        .expect("建隐藏内断链");
        std::os::unix::fs::symlink(hidden_root.join(".hidden"), hidden_root.join("hiddenlink"))
            .expect("建可见名链接");
        std::fs::write(hidden_root.join("Visible.sfz"), piano).expect("写可见 SFZ");
        let hidden = scan(&hidden_root, None);
        let paths: Vec<&str> = hidden["instruments"]
            .as_array()
            .expect("instruments 数组")
            .iter()
            .filter_map(|row| row["path"].as_str())
            .collect();
        assert_eq!(paths.len(), 1, "{hidden}");
        assert!(paths[0].ends_with("Visible.sfz"), "{paths:?}");
        assert_eq!(hidden["hiddenSkippedCount"].as_u64(), Some(2), "{hidden}");
        assert_eq!(hidden["symlinkedDirCount"].as_u64(), Some(0), "{hidden}");
        assert_eq!(hidden["brokenSymlinkCount"].as_u64(), Some(0), "{hidden}");
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod unfreeze_hint_tests {
    use super::unfreeze_not_frozen_fault;

    /// T-FIX-2019554 F-07：解冻未冻结的轨，冲突提示必须点名「先合并冻结提案」这个下一步。
    #[test]
    fn not_frozen_conflict_names_the_merge_step() {
        let track_id = yeban_model::EntityId::new();
        let rendered = format!("{:?}", unfreeze_not_frozen_fault(track_id));
        assert!(
            rendered.contains("yeban_merge_proposal"),
            "提示必须点名下一步工具，实际: {rendered}"
        );
        assert!(
            rendered.contains("autoMerge"),
            "提示要给出免两步的替代（autoMerge 重发 freeze），实际: {rendered}"
        );
        assert!(
            !rendered.contains("call yeban_freeze_track first"),
            "旧提示只说再 freeze 一次，会把调用方送进同一个冲突: {rendered}"
        );
    }
}

#[cfg(test)]
mod import_beats_tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use super::{Domain, SessionSeed, execute};
    use crate::tools::ToolCall;
    use yeban_model::project::YebanProjectV1;

    fn call(name: &str, args: serde_json::Value) -> ToolCall {
        ToolCall {
            tool: crate::tools::tool(name).expect("registered tool"),
            arguments: args.as_object().cloned().unwrap_or_default(),
        }
    }

    #[test]
    fn asset_snapshot_is_shared_arc_cow_o1() {
        let mut domain = seeded_domain("asset-cow");
        let payload = vec![7_u8; 8 * 1024 * 1024];
        let hash = domain.put_asset(payload).expect("put asset");
        let first = domain.asset_snapshot();
        let second = domain.asset_snapshot();
        assert!(
            Arc::ptr_eq(&first, &second),
            "asset snapshot must share the Arc pool instead of cloning bytes"
        );
        assert_eq!(first[&hash].len(), 8 * 1024 * 1024);
        let started = std::time::Instant::now();
        for _ in 0..1000 {
            let snapshot = domain.asset_snapshot();
            std::hint::black_box(&snapshot);
        }
        assert!(
            started.elapsed().as_millis() < 1500,
            "1000 Arc snapshots of 8MB pool should be O(1) refcount clones, took {:?}",
            started.elapsed()
        );
        let extra = domain.put_asset(vec![1, 2, 3]).expect("put second asset");
        let third = domain.asset_snapshot();
        assert!(
            !Arc::ptr_eq(&first, &third),
            "COW mutation must detach the pool"
        );
        assert!(
            !first.contains_key(&extra),
            "old snapshot must stay immutable"
        );
    }

    fn seeded_domain(tag: &str) -> Domain {
        let mut domain = Domain::new();
        domain
            .reset_history(SessionSeed {
                path: std::env::temp_dir().join(format!(
                    "yeban-beats-test-{tag}-{}.yeban",
                    std::process::id()
                )),
                path_is_save_target: true,
                read_only: false,
                project: YebanProjectV1::default(),
                digest: "test".to_owned(),
                lock: None,
                history: None,
                assets: BTreeMap::new(),
                proposals: BTreeMap::new(),
                ephemeral_sample_copy: false,
                load_notes: Vec::new(),
                proposals_segment_missing: false,
            })
            .expect("seed session");
        domain
    }

    fn write_sample(tag: &str, name: &str, contents: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("yeban-beats-sample-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("sample dir");
        let path = dir.join(name);
        std::fs::write(&path, contents).expect("write sample");
        path
    }

    /// T-FIX-2019669：beats.json（变速）经新出口建提案，合并后 tempo_map
    /// 真的变；提案未合并前工程一位不动。
    #[test]
    fn beats_json_proposal_merges_into_tempo_map() {
        let mut domain = seeded_domain("json");
        let before_bpm = domain.active_project().expect("active").bpm;
        assert!(
            domain
                .active_project()
                .expect("active")
                .tempo_map
                .is_empty()
        );
        // 0.5s 间隔（120 BPM）后变 1.0s 间隔（60 BPM）：变速。
        let path = write_sample(
            "json",
            "beats.json",
            r#"{"beats": [0.0, 0.5, 1.0, 2.0, 3.0]}"#,
        );
        let created = execute(
            &mut domain,
            &call(
                "yeban_import_beats",
                serde_json::json!({ "path": path.to_string_lossy() }),
            ),
        )
        .expect("import beats");
        assert_eq!(created["status"], "success", "{created}");
        // 未合并：工程不动。
        let project = domain.active_project().expect("active");
        assert_eq!(project.bpm, before_bpm);
        assert!(project.tempo_map.is_empty());

        let listed = execute(
            &mut domain,
            &call("yeban_list_proposals", serde_json::json!({})),
        )
        .expect("list proposals");
        let proposals = listed["data"]["proposals"]
            .as_array()
            .expect("proposals array");
        let beat = proposals
            .iter()
            .find(|p| p["kind"] == "beat_import")
            .expect("beat_import proposal listed");
        let proposal_id = beat["proposalId"].as_str().expect("proposalId").to_owned();

        let merged = execute(
            &mut domain,
            &call(
                "yeban_merge_proposal",
                serde_json::json!({ "proposalId": proposal_id }),
            ),
        )
        .expect("merge proposal");
        assert_eq!(merged["status"], "success", "{merged}");
        let project = domain.active_project().expect("active");
        assert!(
            !project.tempo_map.is_empty(),
            "合并后 tempo_map 必须有速度点: bpm={} tempo_map={:?}",
            project.bpm,
            project.tempo_map
        );
        assert!(
            project
                .tempo_map
                .values()
                .any(|bpm| (*bpm - 60.0).abs() < 1e-6),
            "变速段 60 BPM 必须落进 tempo_map: {:?}",
            project.tempo_map
        );
    }

    /// T-FIX-2019669：CSV（单一速度）autoMerge 同次落工程，bpm 真的变。
    #[test]
    fn csv_auto_merge_sets_uniform_bpm() {
        let mut domain = seeded_domain("csv");
        // 每 0.4s 一拍 = 150 BPM 单一速度。
        let path = write_sample("csv", "beats.csv", "0.0\n0.4\n0.8\n1.2\n");
        let created = execute(
            &mut domain,
            &call(
                "yeban_import_beats",
                serde_json::json!({ "path": path.to_string_lossy(), "autoMerge": true }),
            ),
        )
        .expect("import beats csv");
        assert_eq!(created["status"], "success", "{created}");
        let project = domain.active_project().expect("active");
        assert!(
            (project.bpm - 150.0).abs() < 1e-6,
            "autoMerge 后 bpm 必须是 150，实际 {}",
            project.bpm
        );
        assert!(project.tempo_map.is_empty(), "单一速度不写速度点");
    }

    /// T-FIX-2019669：坏文件响亮报错（不存在 / 非单调），工程一位不动。
    #[test]
    fn bad_beat_files_error_loudly_and_leave_project_untouched() {
        let mut domain = seeded_domain("bad");
        let before_bpm = domain.active_project().expect("active").bpm;

        let missing = execute(
            &mut domain,
            &call(
                "yeban_import_beats",
                serde_json::json!({ "path": "/nonexistent/beats.json" }),
            ),
        )
        .expect("missing file still returns a tool response");
        assert_eq!(missing["status"], "error", "{missing}");
        assert_eq!(missing["error"]["code"], "FILE_NOT_FOUND", "{missing}");

        let path = write_sample("bad", "beats.csv", "0.0\n1.0\n0.5\n");
        let invalid = execute(
            &mut domain,
            &call(
                "yeban_import_beats",
                serde_json::json!({ "path": path.to_string_lossy() }),
            ),
        )
        .expect("invalid file still returns a tool response");
        assert_eq!(invalid["status"], "error", "{invalid}");
        assert_eq!(
            invalid["error"]["code"], "INVALID_PARAMETER_RANGE",
            "{invalid}"
        );

        let project = domain.active_project().expect("active");
        assert_eq!(project.bpm, before_bpm);
        assert!(project.tempo_map.is_empty());
    }

    #[test]
    fn untitled_copy_active_path_is_null_and_save_requires_new_path() {
        use std::path::PathBuf;
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-untitled-copy-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let source = dir.join("template.yeban");
        let copy = dir.join("saved-copy.yeban");
        let mut domain = Domain::new();
        domain
            .open_untitled_copy_in_memory_with_assets_and_proposals(
                PathBuf::from(&source),
                YebanProjectV1::default(),
                Vec::new(),
                None,
            )
            .expect("open untitled template copy");
        assert_eq!(domain.save_target_path(), None);
        let query = execute(
            &mut domain,
            &call("yeban_query_project", serde_json::json!({})),
        )
        .expect("query project");
        assert_eq!(
            query["data"]["activePath"],
            serde_json::Value::Null,
            "{query}"
        );
        let save_plain = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("save without target");
        assert_eq!(
            save_plain["error"]["data"]["reason"], "untitledCopyRequiresPath",
            "{save_plain}"
        );
        assert!(!source.exists(), "来源模板不得被写出/覆写");
        let save_source = execute(
            &mut domain,
            &call(
                "yeban_save_project",
                serde_json::json!({ "path": source.to_string_lossy() }),
            ),
        )
        .expect("save to source");
        assert_eq!(
            save_source["error"]["data"]["reason"], "untitledCopyRequiresPath",
            "{save_source}"
        );
        assert!(!source.exists(), "来源模板路径仍不得被写出");
        {
            let active = domain.active.as_mut().expect("active");
            active.project.title = "edited".to_owned();
            *active.cached_digest.borrow_mut() = None;
        }
        assert!(domain.is_dirty());
        let close_save = execute(
            &mut domain,
            &call("yeban_close_project", serde_json::json!({})),
        )
        .expect("close with saveFirst default");
        assert_eq!(
            close_save["error"]["data"]["reason"], "untitledCopyRequiresPath",
            "{close_save}"
        );
        let saved = execute(
            &mut domain,
            &call(
                "yeban_save_project",
                serde_json::json!({ "path": copy.to_string_lossy() }),
            ),
        )
        .expect("save as copy");
        assert_eq!(saved["status"], "success", "{saved}");
        assert!(copy.exists(), "另存的新路径必须落盘");
        let query_after = execute(
            &mut domain,
            &call("yeban_query_project", serde_json::json!({})),
        )
        .expect("query after save as");
        assert_eq!(
            query_after["data"]["activePath"],
            serde_json::Value::from(copy.to_string_lossy().to_string()),
            "{query_after}"
        );
        let save_back_to_source = execute(
            &mut domain,
            &call(
                "yeban_save_project",
                serde_json::json!({ "path": source.to_string_lossy() }),
            ),
        )
        .expect("save back to protected source");
        assert_eq!(
            save_back_to_source["error"]["data"]["reason"], "untitledCopyRequiresPath",
            "{save_back_to_source}"
        );
        assert!(!source.exists(), "来源模板仍受只读保护");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_detects_external_modification_and_deletion_unless_forced() {
        let dir =
            std::env::temp_dir().join(format!("yeban-mcp-lost-update-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("song.yeban");

        let mut domain = Domain::new();
        let created = execute(
            &mut domain,
            &call(
                "yeban_open_project",
                serde_json::json!({ "path": path.to_string_lossy(), "create": true }),
            ),
        )
        .expect("create response");
        assert_eq!(created["status"], "success", "{created}");

        // External modification while in-memory state has changed == false
        std::fs::write(&path, b"externally-modified-bytes").expect("external overwrite");
        let err = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("save conflict response");
        assert_eq!(err["status"], "error", "{err}");
        assert_eq!(err["error"]["code"], "CONFLICT", "{err}");
        assert_eq!(
            err["error"]["data"]["reason"], "externalFileChanged",
            "{err}"
        );

        // External deletion while in-memory state has changed == false
        std::fs::remove_file(&path).expect("external delete");
        let err_del = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("save conflict response after delete");
        assert_eq!(err_del["status"], "error", "{err_del}");
        assert_eq!(err_del["error"]["code"], "CONFLICT", "{err_del}");

        // force: true overwrites cleanly and refreshes fingerprint
        let forced = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({ "force": true })),
        )
        .expect("forced save response");
        assert_eq!(forced["status"], "success", "{forced}");
        assert!(path.exists());

        let clean = execute(
            &mut domain,
            &call("yeban_save_project", serde_json::json!({})),
        )
        .expect("clean save skip response");
        assert_eq!(clean["status"], "success", "{clean}");
        assert_eq!(clean["data"]["skipped"], true, "{clean}");

        let _ = execute(
            &mut domain,
            &call("yeban_close_project", serde_json::json!({})),
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn canonical_path_identity_and_dangling_symlink_guards() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-path-identity-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let real_path = dir.join("real.yeban");
        let link_path = dir.join("alias.yeban");

        let mut domain = Domain::new();
        let created = execute(
            &mut domain,
            &call(
                "yeban_open_project",
                serde_json::json!({ "path": real_path.to_string_lossy(), "create": true }),
            ),
        )
        .expect("create");
        assert_eq!(created["status"], "success", "{created}");

        std::os::unix::fs::symlink(&real_path, &link_path).expect("symlink to active");
        let reopen = execute(
            &mut domain,
            &call(
                "yeban_open_project",
                serde_json::json!({ "path": link_path.to_string_lossy() }),
            ),
        )
        .expect("reopen via symlink");
        assert_eq!(reopen["status"], "success", "{reopen}");
        assert_eq!(reopen["data"]["alreadyOpen"], true, "{reopen}");

        // Saving via symlink path to the active project must NOT take save-as conflict branch.
        let save_via_link = execute(
            &mut domain,
            &call(
                "yeban_save_project",
                serde_json::json!({ "path": link_path.to_string_lossy() }),
            ),
        )
        .expect("save via symlink");
        assert_eq!(save_via_link["status"], "success", "{save_via_link}");

        // Dangling symlink at save-as target must be rejected with CONFLICT.
        let dangling = dir.join("dangling.yeban");
        std::os::unix::fs::symlink(dir.join("missing-target.yeban"), &dangling)
            .expect("dangling symlink");
        let save_as_dangling = execute(
            &mut domain,
            &call(
                "yeban_save_project",
                serde_json::json!({ "path": dangling.to_string_lossy() }),
            ),
        )
        .expect("save-as dangling");
        assert_eq!(save_as_dangling["status"], "error", "{save_as_dangling}");
        assert_eq!(
            save_as_dangling["error"]["code"], "CONFLICT",
            "{save_as_dangling}"
        );

        let _ = execute(
            &mut domain,
            &call("yeban_close_project", serde_json::json!({})),
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod ara_bind_range_tests {
    use super::{Domain, execute};
    use crate::tools::ToolCall;
    use serde_json::{Value, json};

    fn call(arguments: Value) -> ToolCall {
        ToolCall {
            tool: crate::tools::tool("yeban_ara_bind").expect("registered tool"),
            arguments: arguments.as_object().cloned().unwrap_or_default(),
        }
    }

    fn enriched_error(call: &ToolCall) -> Value {
        let mut domain = Domain::new();
        let value = execute(&mut domain, call).expect("domain error response");
        assert_eq!(value["status"], "error", "{value}");
        crate::recovery::enrich_tool_value(value, call, &domain)
    }

    #[test]
    fn invalid_tempo_bpm_returns_structured_error_and_executable_replacement() {
        for bad in [json!(-5.0), json!(0.0), json!("fast")] {
            let call = call(json!({
                "pluginPath": "/nonexistent/plugin.vst3",
                "wavPath": "/nonexistent/take.wav",
                "tempoBpm": bad,
            }));
            let enriched = enriched_error(&call);
            let data = &enriched["error"]["data"];
            assert_eq!(data["field"], "tempoBpm", "{enriched}");
            assert_eq!(data["received"], bad, "{enriched}");
            assert_eq!(
                data["nextStep"]["arguments"]["tempoBpm"], 120.0,
                "{enriched}"
            );
            assert_ne!(
                data["nextStep"]["arguments"]["tempoBpm"], bad,
                "nextStep 不得原样回放被拒值: {enriched}"
            );
        }
    }

    #[test]
    fn out_of_range_loop_iterations_returns_structured_error_and_clamped_replacement() {
        for (bad, fixed) in [
            (json!(0), 1),
            (json!(-2), 1),
            (json!(4097), 4096),
            (json!("many"), 1),
        ] {
            let call = call(json!({
                "pluginPath": "/nonexistent/plugin.vst3",
                "wavPath": "/nonexistent/take.wav",
                "loopIterations": bad,
            }));
            let enriched = enriched_error(&call);
            let data = &enriched["error"]["data"];
            assert_eq!(data["field"], "loopIterations", "{enriched}");
            assert_eq!(data["received"], bad, "{enriched}");
            assert_eq!(data["min"], 1, "{enriched}");
            assert_eq!(data["max"], 4096, "{enriched}");
            assert_eq!(
                data["nextStep"]["arguments"]["loopIterations"], fixed,
                "{enriched}"
            );
            assert_ne!(
                data["nextStep"]["arguments"]["loopIterations"], bad,
                "nextStep 不得原样回放被拒值: {enriched}"
            );
        }
    }
}

#[cfg(test)]
mod ara_bind_validation_order_tests {
    use super::{Domain, execute};
    use crate::tools::ToolCall;
    use serde_json::json;

    #[test]
    fn bad_wav_is_diagnosed_before_plugin_root_rejection() {
        let call = ToolCall {
            tool: crate::tools::tool("yeban_ara_bind").expect("registered tool"),
            arguments: json!({
                "pluginPath": "/outside/plugin.vst3",
                "wavPath": "/definitely/missing/ara-input.wav",
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        };
        let mut domain = Domain::new();
        let value = execute(&mut domain, &call).expect("domain error response");
        assert_eq!(value["status"], "error", "{value}");
        let reason = value["error"]["data"]["reason"]
            .as_str()
            .unwrap_or_default();
        assert_ne!(
            reason, "pluginPathNotAllowed",
            "坏 WAV 不应被插件根限制掩盖: {value}"
        );
        let message = value["error"]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("ara-input.wav"),
            "WAV 解码错误必须点名缺失文件: {value}"
        );
    }
}

#[cfg(test)]
mod render_missing_assets_tests {
    use super::ensure_render_audio_assets_present;
    use std::collections::BTreeMap;
    use yeban_model::project::{ClipContent, ClipPoolEntry};
    use yeban_model::{AssetHash, EntityId, YebanProjectV1};

    #[test]
    fn render_is_blocked_when_audio_clip_asset_bytes_are_missing() {
        let mut project = YebanProjectV1::default();
        let id = EntityId::new();
        project.clip_pool.insert(
            id,
            ClipPoolEntry {
                id,
                name: "missing".to_owned(),
                content: ClipContent::Audio {
                    asset: AssetHash::parse("aa".repeat(32)).expect("hash"),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: 0.0,
                },
            },
        );
        let _ = BTreeMap::<AssetHash, Vec<u8>>::new();
        let domain = super::Domain::new();
        let fault =
            ensure_render_audio_assets_present(&domain, &project).expect_err("缺资产必须阻断渲染");
        let rendered = fault
            .into_result()
            .expect("domain error")
            .get("error")
            .cloned()
            .unwrap_or_default();
        assert_eq!(rendered["data"]["reason"], "missingAudioAssetsBlocked");
        assert_eq!(rendered["data"]["rendered"], false);
    }
}

#[cfg(test)]
mod effect_param_shadow_tests {
    use super::effect_param_shadow_warnings;
    use yeban_model::ops::Op;
    use yeban_model::project::{DeviceDefinition, DeviceKind, ParameterValue};

    #[test]
    fn convolution_preset_and_reverb_decay_disclose_shadowed_siblings() {
        let device = DeviceDefinition {
            id: yeban_model::EntityId::new(),
            name: "Convolution".to_owned(),
            kind: DeviceKind::InternalEffect,
            params: vec![
                ParameterValue {
                    name: "conv_ir_preset".to_owned(),
                    value: 3.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "conv_ir_decay_s".to_owned(),
                    value: 0.5,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "reverb_decay_s".to_owned(),
                    value: 2.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "reverb_size".to_owned(),
                    value: 0.8,
                    unit: None,
                    param_id: None,
                },
            ],
            ..DeviceDefinition::default()
        };
        let wp = effect_param_shadow_warnings(&[Op::InsertDevice {
            track_id: yeban_model::EntityId::new(),
            slot_index: 0,
            device,
        }]);
        assert_eq!(wp.len(), 2, "两类兄弟覆盖必须各报一条: {wp:?}");
        assert!(wp.iter().all(|w| w["code"] == "effectParamShadowed"));
        assert!(
            wp[0]["ignoredParams"]
                .to_string()
                .contains("conv_ir_decay_s")
        );
        assert_eq!(wp[1]["winningParam"], "reverb_decay_s");
        let clipper = DeviceDefinition {
            id: yeban_model::EntityId::new(),
            name: "Clipper".to_owned(),
            kind: DeviceKind::InternalEffect,
            params: vec![ParameterValue {
                name: "clipper_ceiling_db".to_owned(),
                value: -1.0,
                unit: None,
                param_id: None,
            }],
            ..DeviceDefinition::default()
        };
        let cw = effect_param_shadow_warnings(&[Op::InsertDevice {
            track_id: yeban_model::EntityId::new(),
            slot_index: 0,
            device: clipper,
        }]);
        assert!(
            cw.is_empty(),
            "clipper drive 缺省已改 0 dB，只写 ceiling 不应再报缺省驱动武装: {cw:?}"
        );
    }
}

#[cfg(test)]
mod move_tree_regression_tests {
    use serde_json::{Value, json};
    use yeban_model::{EntityId, TrackV3};

    use super::{Domain, execute};
    use crate::tools::ToolCall;

    fn call(args: Value) -> ToolCall {
        ToolCall {
            tool: crate::tools::tool("yeban_move_track").expect("move tool"),
            arguments: args.as_object().cloned().unwrap_or_default(),
        }
    }

    struct Fixture {
        domain: Domain,
        parent: EntityId,
        child1: EntityId,
        grandchild: EntityId,
        child2: EntityId,
        x: EntityId,
        y: EntityId,
    }

    fn fixture(tag: &str, order_mode: &str) -> Fixture {
        let path = std::env::temp_dir().join(format!(
            "yeban-move-tree-{tag}-{}.yeban",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let mut domain = Domain::new();
        execute(
            &mut domain,
            &ToolCall {
                tool: crate::tools::tool("yeban_open_project").expect("open tool"),
                arguments: json!({"path": path.to_string_lossy(), "create": true})
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            },
        )
        .expect("open create");
        let parent = EntityId::new();
        let child1 = EntityId::new();
        let grandchild = EntityId::new();
        let child2 = EntityId::new();
        let x = EntityId::new();
        let y = EntityId::new();
        let active = domain.active.as_mut().expect("active");
        let master = active.project.master_bus_track_id;
        active.project.tracks.retain(|id, _| *id == master);
        active.project.routing_graph.edges.clear();
        active
            .project
            .routing_graph
            .nodes
            .retain(|id| *id == master);
        let make = |id: EntityId, name: &str, folder_id: Option<EntityId>| TrackV3 {
            id,
            name: name.to_owned(),
            folder_id,
            ..TrackV3::default()
        };
        active
            .project
            .tracks
            .insert(parent, make(parent, "Folder", None));
        active
            .project
            .tracks
            .insert(child1, make(child1, "Child 1", Some(parent)));
        active
            .project
            .tracks
            .insert(grandchild, make(grandchild, "Grandchild", Some(child1)));
        active
            .project
            .tracks
            .insert(child2, make(child2, "Child 2", Some(parent)));
        active.project.tracks.insert(x, make(x, "X", None));
        active.project.tracks.insert(y, make(y, "Y", None));
        active.project.track_order = match order_mode {
            "broken" => vec![parent, x, child1, grandchild, child2, y],
            _ => vec![parent, child1, grandchild, child2, x, y],
        };
        Fixture {
            domain,
            parent,
            child1,
            grandchild,
            child2,
            x,
            y,
        }
    }

    fn order(f: &Fixture) -> Vec<EntityId> {
        f.domain
            .active_project()
            .expect("active")
            .display_track_ids()
    }

    #[test]
    fn moves_reject_unknown_keys_and_leave_project_untouched() {
        let mut f = fixture("unknown", "valid");
        let before = order(&f);
        let err = execute(
            &mut f.domain,
            &call(json!({
                "moves": [{"trackId": f.x, "newIndex": 0, "folderId": f.parent, "parentId": f.parent}],
                "autoMerge": true
            })),
        )
        .expect_err("unknown move field must be rejected");
        assert_eq!(err.code, -32602, "{err:?}");
        assert_eq!(
            err.data.as_ref().and_then(|d| d["reason"].as_str()),
            Some("unknownParam")
        );
        assert!(
            err.data.as_ref().is_some_and(|d| d["nextStep"].is_object()),
            "{err:?}"
        );
        assert_eq!(order(&f), before);
    }

    #[test]
    fn empty_moves_error_next_step_carries_placeholder_addressing() {
        let mut f = fixture("empty-moves", "valid");
        let before = order(&f);
        let empty_call = call(json!({"moves": [], "autoMerge": true}));
        let resp = execute(&mut f.domain, &empty_call).expect("domain response");
        assert_eq!(resp["status"], json!("error"), "{resp}");
        assert_eq!(
            resp["error"]["code"],
            json!("INVALID_PARAMETER_RANGE"),
            "{resp}"
        );
        let enriched = crate::recovery::enrich_tool_value(resp, &empty_call, &f.domain);
        let data = &enriched["error"]["data"];
        assert_eq!(data["reason"], json!("movesEmpty"), "{enriched}");
        assert_eq!(data["field"], json!("moves"), "{enriched}");
        let next = &data["nextStep"];
        assert_eq!(next["tool"], json!("yeban_move_track"), "{enriched}");
        assert_eq!(next["needsReplacement"], json!(true), "{enriched}");
        assert_ne!(next["arguments"], json!({}), "{enriched}");
        assert_eq!(
            next["arguments"]["moves"][0]["trackId"],
            json!("<replace>"),
            "{enriched}"
        );
        assert_eq!(
            next["arguments"]["moves"][0]["newIndex"],
            json!("<replace>"),
            "{enriched}"
        );
        assert_eq!(next["arguments"]["autoMerge"], json!(true), "{enriched}");
        assert!(
            !next["action"]
                .as_str()
                .unwrap_or_default()
                .contains("default applies"),
            "{enriched}"
        );
        assert_eq!(order(&f), before);
    }

    #[test]
    fn addressed_moves_still_move_track() {
        let mut f = fixture("addressed-moves", "valid");
        let resp = execute(
            &mut f.domain,
            &call(json!({
                "moves": [{"trackId": f.y, "newIndex": 0}],
                "autoMerge": true
            })),
        )
        .expect("addressed move");
        assert_eq!(resp["status"], json!("success"), "{resp}");
        assert_eq!(order(&f)[0], f.y);
    }

    #[test]
    fn moving_folder_moves_whole_subtree_block_preserving_tree_order() {
        let mut f = fixture("subtree", "valid");
        let resp = execute(
            &mut f.domain,
            &call(json!({"trackId": f.parent, "newIndex": 2, "autoMerge": true})),
        )
        .expect("folder move");
        assert_eq!(resp["data"]["autoMerged"], json!(true), "{resp}");
        assert_eq!(
            order(&f),
            vec![f.x, f.y, f.parent, f.child1, f.grandchild, f.child2]
        );
    }

    #[test]
    fn reversed_track_order_with_folder_is_rejected_loudly() {
        let mut f = fixture("reverse", "valid");
        let reversed: Vec<EntityId> = order(&f).into_iter().rev().collect();
        let before = order(&f);
        let resp = execute(
            &mut f.domain,
            &call(json!({"trackOrder": reversed, "autoMerge": true})),
        )
        .expect("domain response");
        assert_eq!(resp["status"], json!("error"), "{resp}");
        assert_eq!(
            resp["error"]["code"],
            json!("INVALID_PARAMETER_RANGE"),
            "{resp}"
        );
        assert_eq!(
            resp["error"]["data"]["reason"],
            json!("invalidTreeOrder"),
            "{resp}"
        );
        assert_eq!(order(&f), before);
    }

    #[test]
    fn undo_crossing_session_boundary_warns_with_preexisting_count() {
        let mut f = fixture("undo-boundary", "valid");
        let r1 = execute(
            &mut f.domain,
            &call(json!({"trackId": f.parent, "newIndex": 2, "autoMerge": true})),
        )
        .expect("move 1");
        assert_eq!(r1["status"], json!("success"), "{r1}");
        // Simulate reopening a project that already has commit history:
        f.domain.session_commits_depth = 0;
        let r2 = execute(
            &mut f.domain,
            &call(json!({"trackId": f.parent, "newIndex": 0, "autoMerge": true})),
        )
        .expect("move 2");
        assert_eq!(r2["status"], json!("success"), "{r2}");
        assert_eq!(f.domain.session_commits_depth, 1);

        let undo_call = ToolCall {
            tool: crate::tools::tool("yeban_undo").expect("undo tool"),
            arguments: json!({"steps": 2}).as_object().cloned().unwrap_or_default(),
        };
        let undo_resp = execute(&mut f.domain, &undo_call).expect("undo 2");
        assert_eq!(undo_resp["status"], json!("success"), "{undo_resp}");
        assert_eq!(undo_resp["data"]["preexistingCommitsUndone"], json!(1));
        let warnings = undo_resp["data"]["warnings"]
            .as_array()
            .expect("warnings array");
        assert!(
            warnings
                .iter()
                .any(|w| w["code"] == "undoCrossedSessionBoundary"),
            "expected undoCrossedSessionBoundary warning, got {warnings:?}"
        );
    }

    #[test]
    fn commit_fast_proposal_prunes_resolved_proposals() {
        use super::{MAX_RESOLVED_PROPOSALS, ProposalDraft, commit_fast_proposal};
        let mut f = fixture("fast-prune", "valid");
        let base_commit = f.domain.active_head().expect("head");
        for step in 0..(MAX_RESOLVED_PROPOSALS + 20) {
            let draft = ProposalDraft {
                kind: "notes",
                title: format!("fast step {step}"),
                description: format!("step {step}"),
                base_commit,
                base_undone: 0,
                base_digest: String::new(),
                base_transform_clip_ids: std::collections::BTreeSet::new(),
                ops: Vec::new(),
            };
            let _ = commit_fast_proposal(&mut f.domain, &draft, Some(format!("merge {step}")))
                .expect("fast commit");
        }
        assert!(
            f.domain.proposals.len() <= MAX_RESOLVED_PROPOSALS,
            "resolved proposals must stay bounded at {MAX_RESOLVED_PROPOSALS}, got {}",
            f.domain.proposals.len()
        );
    }

    #[test]
    fn commit_fast_proposal_failure_rolls_back_proposal_branch_and_commit() {
        // T-FIX-2020903: even when a fast autoMerge op only fails at
        // merge time (past planning prechecks), nothing may be stranded.
        use super::{ProposalDraft, commit_fast_proposal};
        let mut f = fixture("fast-rollback", "valid");
        let base_commit = f.domain.active_head().expect("head");
        let commits_before = f.domain.commit_count();
        let branches_before = f.domain.graph.branch_count();
        let draft = ProposalDraft {
            kind: "notes",
            title: "bogus move".to_owned(),
            description: "bogus move".to_owned(),
            base_commit,
            base_undone: 0,
            base_digest: String::new(),
            base_transform_clip_ids: std::collections::BTreeSet::new(),
            ops: vec![yeban_model::Op::MoveClipPlacement {
                track_id: EntityId::new(),
                placement_id: EntityId::new(),
                old_start_tick: 0,
                new_start_tick: 480,
            }],
        };
        assert!(commit_fast_proposal(&mut f.domain, &draft, None).is_err());
        assert_eq!(f.domain.open_proposals().len(), 0, "open proposal stranded");
        assert_eq!(
            f.domain.commit_count(),
            commits_before,
            "proposal head commit stranded in history"
        );
        assert_eq!(
            f.domain.graph.branch_count(),
            branches_before,
            "proposal branch stranded"
        );
    }

    #[test]
    fn internal_instrument_warning_skips_supported_params_and_warns_others() {
        use super::internal_instrument_automation_warnings;
        use yeban_model::{
            AutomationLane, AutomationTarget, DeviceDefinition, DeviceKind, Op, ParameterValue,
            TrackKind, TrackV3,
        };
        let mut project = yeban_model::samples::default_project();
        let track_id = EntityId::new();
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: "Synth".to_owned(),
                kind: TrackKind::Midi,
                devices: vec![DeviceDefinition {
                    id: EntityId::new(),
                    name: "Internal Synth".to_owned(),
                    kind: DeviceKind::InternalInstrument,
                    bypassed: false,
                    params: vec![
                        ParameterValue {
                            name: "cutoff_hz".to_owned(),
                            value: 1000.0,
                            unit: None,
                            param_id: None,
                        },
                        ParameterValue {
                            name: "osc1_detune_cents".to_owned(),
                            value: 0.0,
                            unit: None,
                            param_id: None,
                        },
                    ],
                    latency_samples: 0,
                    plugin: None,
                    ir_asset: None,
                }],
                ..TrackV3::default()
            },
        );
        let op_for = |param_index: usize| Op::SetAutomationLane {
            target: AutomationTarget::DeviceParam {
                track_id,
                slot_index: 0,
                param_index,
            },
            old_lane: None,
            new_lane: AutomationLane::implicit(AutomationTarget::DeviceParam {
                track_id,
                slot_index: 0,
                param_index,
            }),
        };
        assert!(
            internal_instrument_automation_warnings(&project, &[op_for(0)]).is_empty(),
            "cutoff_hz is automated in offline render and must not emit unsupported warning"
        );
        let unsupported = internal_instrument_automation_warnings(&project, &[op_for(1)]);
        assert_eq!(unsupported.len(), 1);
        assert_eq!(
            unsupported[0]["code"],
            json!("instrumentParamAutomationUnsupported")
        );
    }

    #[test]
    fn ops_touch_clip_pool_and_frozen_precheck_behave_conservatively() {
        use super::{ops_precheckable_without_clone, ops_touch_clip_pool};
        use yeban_model::{ClipContent, ClipPoolEntry, Op};
        let track_id = EntityId::new();
        let freeze_op = Op::SetTrackFrozen {
            track_id,
            old_frozen: false,
            new_frozen: true,
        };
        assert!(!ops_touch_clip_pool(std::slice::from_ref(&freeze_op)));
        assert!(ops_precheckable_without_clone(std::slice::from_ref(
            &freeze_op
        )));
        let mute_op = Op::SetTrackMute {
            track_id,
            old_mute: false,
            new_mute: true,
        };
        assert!(!ops_touch_clip_pool(&[mute_op]));
        let clip_id = EntityId::new();
        let add_clip = Op::AddClip {
            clip: ClipPoolEntry {
                id: clip_id,
                name: "Test".to_owned(),
                content: ClipContent::Midi {
                    notes: std::collections::BTreeMap::new(),
                },
            },
        };
        assert!(ops_touch_clip_pool(&[add_clip]));
    }

    #[test]
    fn earliest_changed_tick_detects_automation_and_removed_track() {
        use super::earliest_changed_tick;
        let mut base = yeban_model::YebanProjectV1::default();
        let keep_id = EntityId::new();
        let rm_id = EntityId::new();
        let target = yeban_model::project::AutomationTarget::TrackVolume { track_id: keep_id };
        let keep_track = yeban_model::TrackV3 {
            id: keep_id,
            name: "Keep".to_owned(),
            ..yeban_model::TrackV3::default()
        };
        let mut rm_track = yeban_model::TrackV3 {
            id: rm_id,
            name: "Removed".to_owned(),
            ..yeban_model::TrackV3::default()
        };
        let rm_clip = yeban_model::ClipPlacement {
            id: EntityId::new(),
            clip_id: EntityId::new(),
            start_tick: 9_600,
            duration_ticks: 960,
            ..yeban_model::ClipPlacement::default()
        };
        rm_track.clips.insert(rm_clip.id, rm_clip);
        base.tracks.insert(keep_id, keep_track);
        base.tracks.insert(rm_id, rm_track);

        let mut auto_edited = base.clone();
        let pt_id = EntityId::new();
        let mut lane = yeban_model::project::AutomationLane::implicit(target);
        lane.points.insert(
            pt_id,
            yeban_model::project::AutomationPoint {
                id: pt_id,
                tick: 19_200,
                value: -3.0,
                curve: yeban_model::CurveType::Linear,
            },
        );
        auto_edited
            .tracks
            .get_mut(&keep_id)
            .expect("keep")
            .automation_lanes
            .insert(target, lane);
        assert_eq!(earliest_changed_tick(&base, &auto_edited), Some(19_200));

        let mut track_removed = base.clone();
        track_removed.tracks.remove(&rm_id);
        assert_eq!(earliest_changed_tick(&base, &track_removed), Some(9_600));
    }

    #[test]
    fn sfz_cache_keys_include_canonical_base_dir() {
        use super::{sfz, sfz_base_dir};
        let dir_a = std::env::temp_dir().join(format!("yeban-sfz-a-{}", EntityId::new()));
        let dir_b = std::env::temp_dir().join(format!("yeban-sfz-b-{}", EntityId::new()));
        std::fs::create_dir_all(&dir_a).expect("dir a");
        std::fs::create_dir_all(&dir_b).expect("dir b");
        let path_a = dir_a.join("inst.sfz");
        let path_b = dir_b.join("inst.sfz");
        let sfz_text = "<region> sample=tone.wav\n";
        std::fs::write(&path_a, sfz_text).expect("write a");
        std::fs::write(&path_b, sfz_text).expect("write b");

        let mut f = fixture("sfz-dir", "valid");
        let digest = yeban_model::AssetHash::of_bytes(sfz_text.as_bytes())
            .as_str()
            .to_owned();
        let cc = std::collections::BTreeMap::new();
        let limits = sfz::parse_sample_limits(&serde_json::Map::new()).expect("limits");
        let load_a = sfz::load_lazy(&path_a, 48_000.0, 1, false, limits, &cc).expect("load_lazy");
        f.domain.sfz_instruments.insert(load_a.id, load_a);
        assert!(
            f.domain
                .sfz_instrument_by_key(&digest, &sfz_base_dir(&path_a), &cc, 48_000.0, limits)
                .is_some()
        );
        assert!(
            f.domain
                .sfz_instrument_by_key(&digest, &sfz_base_dir(&path_b), &cc, 48_000.0, limits)
                .is_none()
        );
        assert!(
            f.domain
                .sfz_instrument_by_digest(&digest, &sfz_base_dir(&path_b))
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    /// ISS-MYAC8608-DC03DE: lane not applied in offline render must not claim
    /// effectiveValue/source=automation nor false shadow warning; bypass named.
    #[test]
    fn unapplied_automation_disclosure_static_wins_and_bypass_named() {
        use super::*;
        use yeban_model::{AutomationLane, AutomationPoint, CurveType, DeviceKind};
        let mut project = yeban_model::samples::filled_project();
        let lead_id = *project
            .tracks
            .iter()
            .find(|(_, t)| !t.devices.is_empty())
            .map(|(id, _)| id)
            .expect("lead");
        let target = AutomationTarget::DeviceParam {
            track_id: lead_id,
            slot_index: 0,
            param_index: 0,
        };
        // Repro A: instrument param lane (cutoff) not applied; static 1200 wins.
        let mut args = Map::new();
        args.insert("lane".to_owned(), Value::from("DeviceParam"));
        args.insert("slotIndex".to_owned(), Value::from(0_u64));
        args.insert("paramIndex".to_owned(), Value::from(0_u64));
        args.insert("ticks".to_owned(), serde_json::json!([0]));
        args.insert(
            "point".to_owned(),
            serde_json::json!({"tick": 0, "value": 20000.0}),
        );
        let edit = automation::plan(&project, &args, lead_id).expect("plan A");
        assert!(!edit.applied_in_offline_render, "A lane must be unapplied");
        let after = edit.values_after.as_ref().expect("valuesAfter")[0];
        assert_eq!(after.automation_value, Some(20000.0));
        assert_eq!(after.effective_value, 1200.0, "static wins: {after:?}");
        assert_eq!(after.source, "static");
        let data = edit.data().expect("data A");
        assert_eq!(data["valuesAfter"][0]["source"], "static");
        assert!(
            data["warnings"]
                .as_array()
                .expect("warnings")
                .iter()
                .any(|w| {
                    w["code"] == "automationLanesNotApplied"
                        && w["message"].as_str().is_some_and(|m| m.contains("static"))
                }),
            "warning must name static-wins: {data}"
        );
        // Shadow: enabled unapplied lane + setParam => no false shadow.
        {
            let track = project.tracks.get_mut(&lead_id).expect("lead");
            let mut lane = AutomationLane::implicit(target);
            lane.points.insert(
                lead_id,
                AutomationPoint {
                    id: lead_id,
                    tick: 0,
                    value: 20000.0,
                    curve: CurveType::Linear,
                },
            );
            track.automation_lanes.insert(target, lane);
        }
        let set_param = [Op::SetParam {
            target,
            old_val: 1200.0,
            new_val: 500.0,
        }];
        let warnings = parameter_shadow_warnings(&project, &set_param);
        assert!(
            !warnings
                .iter()
                .any(|w| w["code"] == "parameterShadowedByAutomation"),
            "false shadow A: {warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w["code"] == "automationLaneNotAppliedStaticWins"),
            "static-wins disclosure A: {warnings:?}"
        );
        // Repro B: bypassed channel-strip effect input_gain_db.
        {
            let track = project.tracks.get_mut(&lead_id).expect("lead");
            track.devices[0].kind = DeviceKind::InternalEffect;
            track.devices[0].bypassed = true;
            track.devices[0].params[0].name = "input_gain_db".to_owned();
            track.devices[0].params[0].value = 0.0;
        }
        let mut args_b = args.clone();
        args_b.insert(
            "point".to_owned(),
            serde_json::json!({"tick": 0, "value": 6.0}),
        );
        let edit_b = automation::plan(&project, &args_b, lead_id).expect("plan B");
        assert!(!edit_b.applied_in_offline_render);
        let data_b = edit_b.data().expect("data B");
        assert_eq!(data_b["residualReason"], "deviceBypassed", "{data_b}");
        assert_eq!(data_b["valuesAfter"][0]["source"], "static");
        assert_eq!(data_b["valuesAfter"][0]["effectiveValue"], 0.0);
        let warnings_b = parameter_shadow_warnings(&project, &set_param);
        assert!(
            !warnings_b
                .iter()
                .any(|w| w["code"] == "parameterShadowedByAutomation"),
            "false shadow B: {warnings_b:?}"
        );
        assert!(
            warnings_b.iter().any(|w| {
                w["code"] == "automationLaneNotAppliedStaticWins"
                    && w["reason"] == "deviceBypassed"
                    && w["hint"].as_str().is_some_and(|h| h.contains("bypass"))
            }),
            "bypass disclosure B: {warnings_b:?}"
        );
        // Contrast: applied TrackVolume lane still shadows + effective=automation.
        let vol = AutomationTarget::TrackVolume { track_id: lead_id };
        let warnings_c = parameter_shadow_warnings(
            &project,
            &[Op::SetParam {
                target: vol,
                old_val: -3.0,
                new_val: 0.0,
            }],
        );
        assert!(
            warnings_c
                .iter()
                .any(|w| w["code"] == "parameterShadowedByAutomation"),
            "applied lane still shadows: {warnings_c:?}"
        );
        let mut args_c = Map::new();
        args_c.insert("lane".to_owned(), Value::from("TrackVolume"));
        args_c.insert("ticks".to_owned(), serde_json::json!([0]));
        let edit_c = automation::plan(&project, &args_c, lead_id).expect("plan C");
        assert!(edit_c.applied_in_offline_render, "contrast applied");
        assert_eq!(edit_c.values_before[0].source, "automation");
        assert_eq!(edit_c.values_before[0].effective_value, -6.0);
    }

    /// T-FIX-2020550：不可听编辑 / bypassed setParam / 移除唯一乐器 /
    /// overwrite 回执披露（ISS-MY9VL2DN-8A37B9、ISS-MY9UK6E3-0A1671）。
    #[test]
    fn inaudible_edit_and_overwrite_disclosure() {
        use super::*;
        let base = yeban_model::samples::filled_project();
        let master_id = base.master_bus_track_id;
        let lead_id = *base
            .tracks
            .iter()
            .find(|(_, t)| !t.devices.is_empty())
            .map(|(id, _)| id)
            .expect("lead");
        let bass_id = *base
            .tracks
            .iter()
            .find(|(id, t)| **id != master_id && **id != lead_id && !t.clips.is_empty())
            .map(|(id, _)| id)
            .expect("bass");
        let vol_edit = |track_id| {
            vec![Op::SetParam {
                target: AutomationTarget::TrackVolume { track_id },
                old_val: -3.0,
                new_val: 0.0,
            }]
        };
        let has_code = |warnings: &[Value], code: &str, reason: Option<&str>| {
            warnings
                .iter()
                .any(|w| w["code"] == code && reason.is_none_or(|r| w["reason"] == r))
        };
        // solo 排除：solo Lead 后编辑 Bass。
        let mut project = base.clone();
        project.tracks.get_mut(&lead_id).expect("lead").solo = true;
        let warnings = proposal_warnings(&base, &project, &vol_edit(bass_id), None, Locale::ZhCn);
        assert!(
            has_code(&warnings, "editOnInaudibleTrack", Some("soloExcluded")),
            "solo-excluded edit must disclose: {warnings:?}"
        );
        // master 静音：编辑 Lead。
        let mut project = base.clone();
        project.tracks.get_mut(&master_id).expect("master").mute = true;
        let warnings = proposal_warnings(&base, &project, &vol_edit(lead_id), None, Locale::ZhCn);
        assert!(
            has_code(&warnings, "editOnInaudibleTrack", Some("masterMuted")),
            "master-muted edit must disclose: {warnings:?}"
        );
        // mute+solo 同轨。
        let mut project = base.clone();
        {
            let lead = project.tracks.get_mut(&lead_id).expect("lead");
            lead.mute = true;
            lead.solo = true;
        }
        let warnings = proposal_warnings(&base, &project, &vol_edit(lead_id), None, Locale::ZhCn);
        assert!(
            has_code(&warnings, "editOnInaudibleTrack", Some("trackMuted")),
            "mute+solo edit must disclose: {warnings:?}"
        );
        // 可听编辑不报；改 mute 本身不报。
        let warnings = proposal_warnings(&base, &base, &vol_edit(lead_id), None, Locale::ZhCn);
        assert!(
            !has_code(&warnings, "editOnInaudibleTrack", None),
            "audible edit must not warn: {warnings:?}"
        );
        let mut project = base.clone();
        project.tracks.get_mut(&lead_id).expect("lead").mute = true;
        let unmute = vec![Op::SetTrackMute {
            track_id: lead_id,
            old_mute: true,
            new_mute: false,
        }];
        let warnings = proposal_warnings(&base, &project, &unmute, None, Locale::ZhCn);
        assert!(
            !has_code(&warnings, "editOnInaudibleTrack", None),
            "mute toggle itself must not warn: {warnings:?}"
        );
        // bypassed 设备 setParam。
        let mut project = base.clone();
        project.tracks.get_mut(&lead_id).expect("lead").devices[0].bypassed = true;
        let set_param = vec![Op::SetParam {
            target: AutomationTarget::DeviceParam {
                track_id: lead_id,
                slot_index: 0,
                param_index: 0,
            },
            old_val: 1200.0,
            new_val: 500.0,
        }];
        let warnings = proposal_warnings(&base, &project, &set_param, None, Locale::ZhCn);
        assert!(
            has_code(&warnings, "setParamOnBypassedDevice", None),
            "bypassed setParam must disclose: {warnings:?}"
        );
        // 移除唯一乐器（轨上仍有音符）。
        let previous_device = base.tracks[&lead_id].devices[0].clone();
        let mut project = base.clone();
        project
            .tracks
            .get_mut(&lead_id)
            .expect("lead")
            .devices
            .remove(0);
        let remove = vec![Op::RemoveDevice {
            track_id: lead_id,
            slot_index: 0,
            previous_device,
        }];
        let warnings = proposal_warnings(&base, &project, &remove, None, Locale::ZhCn);
        assert!(
            has_code(&warnings, "removedOnlyInstrument", None),
            "removing only instrument must disclose: {warnings:?}"
        );
        // AuxReturn 总线未接线（ISS-MY6OEFC1-62D35D）：推子/声相写入须披露
        // 「落盘但听不到效果」；接入 SendToAux 输入与 BusToMaster 输出后不报。
        let aux_id = EntityId::new();
        let mut aux_project = base.clone();
        aux_project.tracks.insert(
            aux_id,
            yeban_model::TrackV3 {
                id: aux_id,
                name: "Aux Unwired".to_owned(),
                kind: yeban_model::TrackKind::AuxReturn,
                ..yeban_model::TrackV3::default()
            },
        );
        let warnings =
            proposal_warnings(&base, &aux_project, &vol_edit(aux_id), None, Locale::ZhCn);
        assert!(
            has_code(
                &warnings,
                "editOnInaudibleTrack",
                Some("auxReturnBusUnwired")
            ),
            "unwired AuxReturn fader edit must disclose: {warnings:?}"
        );
        let in_edge = EntityId::new();
        aux_project.routing_graph.edges.insert(
            in_edge,
            yeban_model::RoutingEdge {
                id: in_edge,
                source_node: bass_id,
                destination_node: aux_id,
                kind: yeban_model::RoutingKind::SendToAux,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        let out_edge = EntityId::new();
        aux_project.routing_graph.edges.insert(
            out_edge,
            yeban_model::RoutingEdge {
                id: out_edge,
                source_node: aux_id,
                destination_node: master_id,
                kind: yeban_model::RoutingKind::BusToMaster,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        let warnings =
            proposal_warnings(&base, &aux_project, &vol_edit(aux_id), None, Locale::ZhCn);
        assert!(
            !has_code(&warnings, "editOnInaudibleTrack", None),
            "wired AuxReturn fader edit must not warn: {warnings:?}"
        );
        // overwrite 回执：既有文件被覆盖须留痕，新文件为 false。
        let dir = std::env::temp_dir().join(format!("yeban-overwrite-{}", EntityId::new()));
        std::fs::create_dir_all(&dir).expect("dir");
        let target = dir.join("out.wav");
        std::fs::write(&target, b"sentinel").expect("sentinel");
        let response = apply_export_artifact(
            &target,
            b"new-bytes",
            serde_json::json!({"request": {"path": "out.wav"}}),
        )
        .expect("overwrite write");
        let ToolResponse::Success { data } = response else {
            panic!("expected success");
        };
        assert_eq!(data["overwritten"], true, "{data}");
        assert_eq!(data["targetExistedBefore"], true, "{data}");
        assert_eq!(std::fs::read(&target).expect("read"), b"new-bytes");
        let fresh = dir.join("fresh.wav");
        let response =
            apply_export_artifact(&fresh, b"bytes", serde_json::json!({})).expect("fresh write");
        let ToolResponse::Success { data } = response else {
            panic!("expected success");
        };
        assert_eq!(data["overwritten"], false, "{data}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod export_range_regression_tests {
    use std::collections::BTreeMap;

    use super::{Domain, SessionSeed, execute, preview};
    use crate::tools::ToolCall;

    fn call(name: &str, args: serde_json::Value) -> ToolCall {
        ToolCall {
            tool: crate::tools::tool(name).expect("registered tool"),
            arguments: args.as_object().cloned().unwrap_or_default(),
        }
    }

    fn seeded(tag: &str, project: yeban_model::YebanProjectV1) -> Domain {
        let mut domain = Domain::new();
        domain
            .reset_history(SessionSeed {
                path: std::env::temp_dir().join(format!(
                    "yeban-range-test-{tag}-{}.yeban",
                    std::process::id()
                )),
                path_is_save_target: true,
                read_only: false,
                project,
                digest: "test".to_owned(),
                lock: None,
                history: None,
                assets: yeban_model::samples::filled_project_assets()
                    .into_iter()
                    .collect(),
                proposals: BTreeMap::new(),
                ephemeral_sample_copy: false,
                load_notes: Vec::new(),
                proposals_segment_missing: false,
            })
            .expect("seed session");
        domain
    }

    /// ISS-MY9WYRAM-C54773: empty-project cue sheet rejects loudly.
    #[test]
    fn empty_project_cue_sheet_rejects() {
        let mut domain = seeded("empty-cue", yeban_model::YebanProjectV1::default());
        let result = execute(
            &mut domain,
            &call(
                "yeban_export_musicxml",
                serde_json::json!({ "format": "cueSheetText" }),
            ),
        )
        .expect("error envelope");
        assert_eq!(
            result["status"], "error",
            "empty cue sheet must fail: {result}"
        );
        assert!(
            result.to_string().contains("emptyCueSheet"),
            "reason must name emptyCueSheet: {result}"
        );
    }

    /// T-FIX-2021106: range covering no content on a non-empty project
    /// must not misreport an empty project.
    #[test]
    fn t20270101_cue_sheet_range_empty_not_empty_project() {
        for format in ["cueSheetText", "cueSheetCsv"] {
            let mut domain = seeded("cue-range-empty", yeban_model::samples::filled_project());
            let result = execute(
                &mut domain,
                &call(
                    "yeban_export_musicxml",
                    serde_json::json!({
                        "format": format,
                        "startTick": 10_000_000,
                        "endTick": 10_001_920,
                    }),
                ),
            )
            .expect("error envelope");
            assert_eq!(result["status"], "error", "{result}");
            let text = result.to_string();
            assert!(text.contains("cueSheetRangeEmpty"), "{result}");
            assert!(!text.contains("emptyCueSheet"), "{result}");
            assert!(!text.contains("空工程"), "{result}");
            assert!(text.contains("10000000"), "{result}");
        }
        // Truly empty project with a range still reports emptyCueSheet.
        let mut domain = seeded(
            "cue-range-truly-empty",
            yeban_model::YebanProjectV1::default(),
        );
        let result = execute(
            &mut domain,
            &call(
                "yeban_export_musicxml",
                serde_json::json!({
                    "format": "cueSheetText",
                    "startTick": 0,
                    "endTick": 1920,
                }),
            ),
        )
        .expect("error envelope");
        assert_eq!(result["status"], "error", "{result}");
        assert!(result.to_string().contains("emptyCueSheet"), "{result}");
    }

    /// T-FIX-2021085 (ISS-MYC05DB6-FAF93A): cue sheet range filters cue
    /// and section rows by row start tick in [startTick, endTick). The
    /// filled project lead placement spans [0, 3840) with Cue A at tick
    /// 0 and overlaps [960, 2880), yet its cue row must not export for
    /// that range; only the bass placement starting at 1920 remains.
    /// Sections Intro [0, 7680) and Drop [7680, 15360) likewise stay
    /// out when their start is outside the range. An explicit endTick
    /// is the export window (T-FIX-2021443): endTick/durationSeconds
    /// follow the request even past the content end, with a warning
    /// disclosing where content actually ends. No range keeps
    /// every row.
    #[test]
    fn t20270101_cue_sheet_range_filters_cue_and_section_rows() {
        let project_with_cue_a = || {
            let mut project = yeban_model::samples::filled_project();
            let placement_id = *project
                .tracks
                .values()
                .flat_map(|track| track.clips.values())
                .find(|placement| placement.start_tick == 0)
                .map(|placement| &placement.id)
                .expect("lead placement at tick 0");
            project.placement_cues.insert(
                placement_id,
                yeban_model::PlacementCue {
                    name: "Cue A".to_owned(),
                    number: "1".to_owned(),
                    notes: String::new(),
                    standby: false,
                },
            );
            project
        };
        for format in ["cueSheetText", "cueSheetCsv"] {
            // Overlap is not membership: Cue A at tick 0 is outside
            // [960, 2880) even though its placement overlaps the range.
            let mut domain = seeded("cue-range-filter", project_with_cue_a());
            let result = execute(
                &mut domain,
                &call(
                    "yeban_export_musicxml",
                    serde_json::json!({
                        "format": format,
                        "startTick": 960,
                        "endTick": 2880,
                    }),
                ),
            )
            .expect("range cue sheet");
            assert_eq!(result["status"], "success", "{result}");
            let data = &result["data"];
            assert_eq!(data["cues"], 1, "{data}");
            assert_eq!(data["sections"], 0, "{data}");
            assert!(
                !data["content"].as_str().expect("content").contains("Cue A"),
                "tick 0 cue leaked into [960, 2880): {data}"
            );
            assert!(
                data["warnings"]
                    .as_array()
                    .expect("warnings")
                    .iter()
                    .any(|warning| warning["code"] == "cueSheetRangeFiltered"),
                "range filtering must be disclosed: {data}"
            );
            // Nothing starts inside [960, 1920): the bass placement at
            // 1920 is end-excluded, so this rejects as range-empty,
            // distinguishable from an empty project.
            let mut domain = seeded("cue-range-none", project_with_cue_a());
            let result = execute(
                &mut domain,
                &call(
                    "yeban_export_musicxml",
                    serde_json::json!({
                        "format": format,
                        "startTick": 960,
                        "endTick": 1920,
                    }),
                ),
            )
            .expect("error envelope");
            assert_eq!(result["status"], "error", "{result}");
            let text = result.to_string();
            assert!(text.contains("cueSheetRangeEmpty"), "{result}");
            assert!(!text.contains("emptyCueSheet"), "{result}");
            // Start-inclusive: [0, 1920) keeps Cue A and Intro, drops
            // the bass placement starting exactly at endTick.
            let mut domain = seeded("cue-range-start", project_with_cue_a());
            let result = execute(
                &mut domain,
                &call(
                    "yeban_export_musicxml",
                    serde_json::json!({
                        "format": format,
                        "startTick": 0,
                        "endTick": 1920,
                    }),
                ),
            )
            .expect("start-inclusive cue sheet");
            assert_eq!(result["status"], "success", "{result}");
            assert_eq!(result["data"]["cues"], 1, "{result}");
            assert_eq!(result["data"]["sections"], 1, "{result}");
            assert!(
                result["data"]["content"]
                    .as_str()
                    .expect("content")
                    .contains("Cue A"),
                "{result}"
            );
            // endTick beyond the content end (Drop ends 15360): the
            // requested window wins for endTick/durationSeconds and a
            // warning discloses the content end instead of silently
            // shrinking the receipt to it (T-FIX-2021443).
            let mut domain = seeded("cue-range-beyond", project_with_cue_a());
            let result = execute(
                &mut domain,
                &call(
                    "yeban_export_musicxml",
                    serde_json::json!({
                        "format": format,
                        "startTick": 0,
                        "endTick": 20_000,
                    }),
                ),
            )
            .expect("beyond-end cue sheet");
            assert_eq!(result["status"], "success", "{result}");
            let data = &result["data"];
            assert_eq!(data["range"]["endTick"], 20_000, "{data}");
            assert_eq!(data["endTick"], 20_000, "{data}");
            assert!(
                data["warnings"].as_array().expect("warnings").iter().any(
                    |warning| warning["code"] == "cueSheetRangeContentEndsEarly"
                        && warning["contentEndTick"] == 15_360
                        && warning["requestedEndTick"] == 20_000
                ),
                "content ending before the window must be disclosed: {data}"
            );
            assert!(
                data["durationSeconds"].as_f64().expect("seconds") > 0.0,
                "{data}"
            );
            assert_eq!(data["cues"], 2, "{data}");
            assert_eq!(data["sections"], 2, "{data}");
            // No range: every row exports, no filtering warning.
            let mut domain = seeded("cue-no-range", project_with_cue_a());
            let result = execute(
                &mut domain,
                &call(
                    "yeban_export_musicxml",
                    serde_json::json!({ "format": format }),
                ),
            )
            .expect("full cue sheet");
            assert_eq!(result["status"], "success", "{result}");
            let data = &result["data"];
            assert_eq!(data["cues"], 2, "{data}");
            assert_eq!(data["sections"], 2, "{data}");
            assert!(data.get("range").is_none(), "{data}");
            assert!(
                !data["warnings"]
                    .as_array()
                    .expect("warnings")
                    .iter()
                    .any(|warning| warning["code"] == "cueSheetRangeFiltered"),
                "{data}"
            );
        }
    }

    /// T-FIX-2021443 (ISS-MYCV99QD-CAABF0): a cue range ending in a
    /// gap, or exactly at the next cue start, must not silently
    /// shrink to the last exported placement end. Lead spans
    /// [0, 3840), the second placement moved to 4800, no sections,
    /// 120 BPM: [0, 4800) reports endTick 4800 / 2.5s (the audio
    /// export window) with a content-ends-early warning, [0, 4000)
    /// likewise, and [0, 4801) hits the second cue with no such
    /// warning. On the base code the first two report 3840 / 2.0s
    /// with warnings empty.
    #[test]
    fn t20270102_cue_sheet_range_gap_end_not_silently_truncated() {
        let gap_project = || {
            let mut project = yeban_model::samples::filled_project();
            project.bpm = 120.0;
            project.tempo_map.clear();
            project.sections.clear();
            for track in project.tracks.values_mut() {
                for placement in track.clips.values_mut() {
                    if placement.start_tick == 1920 {
                        placement.start_tick = 4800;
                    }
                }
            }
            project
        };
        for format in ["cueSheetText", "cueSheetCsv"] {
            for (end, seconds, cues) in [(4800_u64, 2.5_f64, 1_u64), (4000, 4000.0 / 1920.0, 1)] {
                let mut domain = seeded("cue-range-gap", gap_project());
                let result = execute(
                    &mut domain,
                    &call(
                        "yeban_export_musicxml",
                        serde_json::json!({
                            "format": format,
                            "startTick": 0,
                            "endTick": end,
                        }),
                    ),
                )
                .expect("gap range cue sheet");
                assert_eq!(result["status"], "success", "{result}");
                let data = &result["data"];
                assert_eq!(data["range"]["endTick"], end, "{data}");
                assert_eq!(data["endTick"], end, "window must not shrink: {data}");
                assert_eq!(data["cues"], cues, "{data}");
                let duration = data["durationSeconds"].as_f64().expect("seconds");
                assert!(
                    (duration - seconds).abs() < 1e-6,
                    "duration {duration} != {seconds}: {data}"
                );
                assert!(
                    data["warnings"].as_array().expect("warnings").iter().any(
                        |warning| warning["code"] == "cueSheetRangeContentEndsEarly"
                            && warning["contentEndTick"] == 3840
                            && warning["requestedEndTick"] == end
                    ),
                    "gap tail must be disclosed, not silent: {data}"
                );
            }
            // One tick past the moved cue: both cues export, content
            // reaches the window end, no early-end warning.
            let mut domain = seeded("cue-range-hit", gap_project());
            let result = execute(
                &mut domain,
                &call(
                    "yeban_export_musicxml",
                    serde_json::json!({
                        "format": format,
                        "startTick": 0,
                        "endTick": 4801,
                    }),
                ),
            )
            .expect("hit range cue sheet");
            assert_eq!(result["status"], "success", "{result}");
            let data = &result["data"];
            assert_eq!(data["endTick"], 4801, "{data}");
            assert_eq!(data["cues"], 2, "{data}");
            assert!(
                !data["warnings"]
                    .as_array()
                    .expect("warnings")
                    .iter()
                    .any(|warning| warning["code"] == "cueSheetRangeContentEndsEarly"),
                "content reaching the window end needs no warning: {data}"
            );
        }
    }

    /// ISS-MY9ZPVUY-F1C0BF: tick range export echoes range + slice stats.
    #[test]
    fn export_midi_range_echoes_selector() {
        let mut domain = seeded("midi-range", yeban_model::samples::filled_project());
        let result = execute(
            &mut domain,
            &call(
                "yeban_export_midi",
                serde_json::json!({ "startTick": 0, "endTick": 960 }),
            ),
        )
        .expect("midi range export");
        assert_eq!(result["status"], "success", "{result}");
        let data = &result["data"];
        assert_eq!(data["range"]["startTick"], 0);
        assert_eq!(data["range"]["endTick"], 960);
        assert!(data["slice"]["placementsKept"].is_number(), "{data}");
    }

    /// ISS-MY9VL1O6-1ABD4C: stems dryRun rejects directory manifest target.
    #[test]
    fn stems_preview_rejects_directory_manifest() {
        let domain = seeded("stems-dir", yeban_model::samples::filled_project());
        let out_dir =
            std::env::temp_dir().join(format!("yeban-range-stems-{}", std::process::id()));
        let manifest_dir = out_dir.join("stems-manifest.json");
        std::fs::create_dir_all(&manifest_dir).expect("manifest dir");
        let result = preview(
            &domain,
            &call(
                "yeban_export_stems",
                serde_json::json!({
                    "outDir": out_dir.display().to_string(),
                    "overwrite": true,
                }),
            ),
        );
        let _ = std::fs::remove_dir_all(&out_dir);
        let fault = result.expect_err("directory manifest must reject in dryRun");
        assert!(
            format!("{fault:?}").contains("outputPathIsDirectory"),
            "fault must name outputPathIsDirectory: {fault:?}"
        );
    }
}
