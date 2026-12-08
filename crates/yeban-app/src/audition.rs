//! **A/B 试听的控制面落点**（`[ARCH-RT-005]`）：把"主线 vs 提案"两份工程交给引擎的
//! 盲听机制（`attach_audition_branch` ⇒ `begin_audition`）。
//!
//! ## 为什么这份代码住在 `yeban-app`（而不是 `yeban-mcp`）
//!
//! ⭐ `yeban-app` 是**全仓唯一**依赖 `yeban-engine` 的 crate（`yeban-mcp/Cargo.toml` 自己
//! 写明了不加引擎依赖的理由，且加了会变 `mcp-dependency-direction` 守卫的第二条例外）
//! ⇒ 试听这条路只能落在本 crate。
//!
//! ## ⚠ 如实登记的边界（⛔ 不假装已接）
//!
//! * **app 侧看得见提案、但按不下它**：抽屉的数据面自 2026-10-30 起由
//!   `host::wire_proposal_drawer` 从唯一可变权威注入（`src/proposals.rs`；更早之前
//!   那几个属性是内联演示常量），而**合并**提案要走领域的
//!   `yeban_propose_section` / `yeban_merge_proposal`，那两步要的是 `proposalId`
//!   ⇒ ⭐ **故本模块把"两份工程"做成**可注入参数**，判据喂**合成工程**；
//!   ⭐ **真实提案接入仍归提案线**（`ADR-0005` 的"界面侧不新造提案状态"约束）。
//! * **真实听感本机无法验证**（无声卡监听回路）⇒ 判据只证"接受/拒绝/回基线"的**结构性**
//!   事实，⛔ 不声称"听过"。
//!
//! ## 一条纪律：`NoMainSnapshot` 也算一种拒绝
//!
//! 引擎的 `AuditionRefusal` 有**五**个值（`NoMainSnapshot` ＋ 四种拓扑不一致）
//! ⇒ 本模块把它们**逐值**转成结构化读数，⛔ 不合并、⛔ 不丢。

use yeban_engine::rt::{AutomationTargets, EngineRuntime};
use yeban_engine::snapshot::{EngineSnapshot, SnapshotSlot};
use yeban_model::{EntityId, YebanProjectV1};

/// ⭐ 一次试听尝试的结果。
///
/// `Err` 的形状**刻意**是结构化的：`reason`（一族）＋ `mismatch`（**哪一个**不一致）
/// ⇒ 界面/控制面可以照它出人话，⛔ 不需要解析字符串。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditionStart {
    /// ⭐ 接受：两份工程拓扑一致，试听已开始。
    Started,
    /// ⛔ 拒绝，并**逐字**带上引擎给的那一个值。
    Refused(AuditionMismatch),
}

/// ⭐ 引擎五种拒绝的**本仓结构化镜像**（⭐ 与 `AuditionRefusal::as_str()` **逐字**同值）。
///
/// ⚠ **单独一个类型**（而不是直接用引擎的枚举）：控制面的读数需要"稳定短名"，而
/// 那条映射必须**被钉住**（判据 `the_refusal_short_names_are_pinned_literals` 逐值断言）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditionMismatch {
    /// 主线侧还没有任何快照。
    NoMainSnapshot,
    /// 音频配置（采样率 / 块长 / 声道数 / 声相律）不一致。
    AudioConfig,
    /// 设备链（轨道集合 / 每轨混音参数 / 插入参数）不一致。
    DeviceChain,
    /// 自动化目标指纹不一致。
    AutomationTargets,
    /// PDC 计划不一致。
    PdcPlan,
}

impl AuditionMismatch {
    /// ⭐ 稳定短名（⭐ **与 `AuditionRefusal::as_str()` 逐字相同** —— 判据逐值钉住）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoMainSnapshot => "no-main-snapshot",
            Self::AudioConfig => "audio-config",
            Self::DeviceChain => "device-chain",
            Self::AutomationTargets => "automation-targets",
            Self::PdcPlan => "pdc-plan",
        }
    }

    /// ⭐ 全部五个值（**规范顺序**）：判据与文档共用这一份真相。
    pub const ALL: [Self; 5] = [
        Self::NoMainSnapshot,
        Self::AudioConfig,
        Self::DeviceChain,
        Self::AutomationTargets,
        Self::PdcPlan,
    ];
}

/// ⭐ 结构化读数里 `reason` 那一个字的**唯一**字面（`[UI-A11Y-*]` 同款：错误面要能被断言）。
pub const AUDITION_TOPOLOGY_MISMATCH_REASON: &str = "auditionTopologyMismatch";

impl AuditionStart {
    /// ⭐ `reason`（⭐ `None` ＝ 接受）。
    #[must_use]
    pub const fn reason(self) -> Option<&'static str> {
        match self {
            Self::Started => None,
            Self::Refused(_) => Some(AUDITION_TOPOLOGY_MISMATCH_REASON),
        }
    }

    /// ⭐ `mismatch`（⭐ `None` ＝ 接受）。
    #[must_use]
    pub const fn mismatch(self) -> Option<AuditionMismatch> {
        match self {
            Self::Started => None,
            Self::Refused(which) => Some(which),
        }
    }
}

/// ⭐ **从模型推导自动化目标指纹**（⭐ 宿主侧的定长投影）。
///
/// 口径：每一条**轨道**（按 `EntityId` 升序 ⇒ `from_sorted` 要求的"已排序"）记它的
/// `automation_lanes` **条数**。⛔ 不含 master（它不是被自动化的目标）。
///
/// ⚠ **为什么本模块自己推导**：引擎只提供构造器（`empty` / `from_sorted`），
/// ⛔ **不提供**"从快照导出"的路（`grep` 实测：`crates/yeban-engine/src` 里没有
/// `automation_targets` 的读取面）⇒ 投影责任在**宿主**，也就是这里。
#[must_use]
pub fn automation_targets_for(project: &YebanProjectV1) -> AutomationTargets {
    let mut tracks: Vec<&EntityId> = project.tracks.keys().collect();
    tracks.sort_unstable();
    let pairs: Vec<(EntityId, u16)> = tracks
        .into_iter()
        .map(|id| {
            let lanes = project
                .tracks
                .get(id)
                .map_or(0, |track| track.automation_lanes.len());
            (*id, u16::try_from(lanes).unwrap_or(u16::MAX))
        })
        .collect();
    AutomationTargets::from_sorted(&pairs)
}

/// ⭐ **一份已投影好的试听分支**（主线条 ＋ 提案条 ＋ 各自的快照句柄）。
///
/// ⚠ **为什么自己持有 `Arc<EngineSnapshot>`**：引擎的 `SnapshotSlot` **不暴露**它槽里
/// 那一份（公开面只有 `new` / `publish` / `publish_arc`），而 `begin_audition` 要的正是
/// **那份 `Arc`**（它按值收 ⇒ 试听期间由引擎持有）⇒ 宿主必须在**投影那一刻**把句柄留下来。
///
/// `retire` 必须由持有者**留到停机**（`attach_audition_branch` 的契约）。
pub struct AuditionBranch {
    /// 主线条（引擎侧"当前快照"用它）。
    pub main_slot: std::sync::Arc<SnapshotSlot>,
    /// 提案条（`attach_audition_branch` 用它）。
    pub proposal_slot: std::sync::Arc<SnapshotSlot>,
    /// 主线那一份快照句柄。
    pub main_snapshot: std::sync::Arc<EngineSnapshot>,
    /// 提案那一份快照句柄（`begin_audition` 按值收）。
    pub proposal_snapshot: std::sync::Arc<EngineSnapshot>,
}

/// ⭐ **把两份工程投影成（未挂载的）试听分支**（⭐ 纯构造，⛔ 不碰设备、⛔ 不起线程）。
///
/// # Errors
///
/// 任一份工程投影失败时原样透出**人话原因**（⛔ 不吞、⛔ 不 panic）。
pub fn project_branch(
    main: &YebanProjectV1,
    proposal: &YebanProjectV1,
) -> Result<(AuditionBranch, yeban_engine::snapshot::RetireProducer), String> {
    // ⚠ **每份恰好投影一次**：先建成 `Arc`，槽与"句柄"共用**同一份**（`Arc::clone`）。
    // 早期版本把两份工程各投影了两次（`SnapshotSlot::new` 会吞掉快照）—— 纯浪费，实测记下。
    let main_snapshot = std::sync::Arc::new(
        EngineSnapshot::from_project(main, 1).map_err(|error| format!("主线投影失败: {error}"))?,
    );
    let proposal_snapshot = std::sync::Arc::new(
        EngineSnapshot::from_project(proposal, 2)
            .map_err(|error| format!("提案投影失败: {error}"))?,
    );
    // ⚠ `SnapshotSlot::new` 按值收 ⇒ 槽里那一份是**克隆**（`EngineSnapshot: Clone`）。
    // 克隆比 `from_project` 便宜得多：**投影只发生一次**，克隆只是内存拷贝。
    let main_slot = SnapshotSlot::new((*main_snapshot).clone());
    let proposal_slot = SnapshotSlot::new((*proposal_snapshot).clone());
    // 撤回通道：`retire` **按值**交给 `attach_audition_branch`（它不是 `Clone`）。
    let (retire, _retire_queue) = yeban_engine::snapshot::retire_channel(RETIRE_CAPACITY);
    Ok((
        AuditionBranch {
            main_slot,
            proposal_slot,
            main_snapshot,
            proposal_snapshot,
        },
        retire,
    ))
}

/// ⭐ **由两份已投影的快照直接构造分支**（逐格片段激发用：提案快照已经带着
/// SFZ/音频资产，不能让 [`project_branch`] 再按工程重投影一份没有资产的）。
///
/// 两份快照必须来自**同一份工程拓扑**（只允许 clips 不同）；拓扑比对仍由
/// `begin_clip_launch` 之后的第一帧渲染前的既有准入保证。
///
/// # Errors
///
/// 不返回错误；槽构造本身不失败（容量问题由 `SnapshotSlot::new` 的既有契约处理）。
#[must_use]
pub fn branch_from_snapshots(
    main_snapshot: std::sync::Arc<EngineSnapshot>,
    proposal_snapshot: std::sync::Arc<EngineSnapshot>,
) -> (AuditionBranch, yeban_engine::snapshot::RetireProducer) {
    let main_slot = SnapshotSlot::new((*main_snapshot).clone());
    let proposal_slot = SnapshotSlot::new((*proposal_snapshot).clone());
    let (retire, _retire_queue) = yeban_engine::snapshot::retire_channel(RETIRE_CAPACITY);
    (
        AuditionBranch {
            main_slot,
            proposal_slot,
            main_snapshot,
            proposal_snapshot,
        },
        retire,
    )
}

/// ⭐ 本模块自用的撤回通道容量（⭐ 与 `engine_host::RETIRE_CAPACITY` 同量级；本模块
/// ⛔ 不 import 那个私有常量）。
const RETIRE_CAPACITY: usize = 32;

/// ⭐ **在既有 runtime 上开始试听**（⭐ 本模块的唯一"动作"函数）。
///
/// 形状刻意做成"runtime 进、结果出"：判据可以自建 runtime（⛔ 不需要真设备），
/// 产品路径由宿主在它自己的 runtime 上调用。
///
/// 顺序（⭐ 与引擎的纪律一致）：`attach_audition_branch` 只**持有** ⇒ 再
/// `begin_audition` 做拓扑比对 ⇒ 拒绝时**不留半个分支**（`end_audition` 清干净）。
pub fn start(
    runtime: &mut EngineRuntime,
    branch: &AuditionBranch,
    main_project: &YebanProjectV1,
    proposal_project: &YebanProjectV1,
    retire: yeban_engine::snapshot::RetireProducer,
) -> AuditionStart {
    // ⚠ 顺序：先挂分支（引擎要求"只在音频线程启动前"）。
    runtime.attach_audition_branch(&branch.proposal_slot, retire);
    let main_targets = automation_targets_for(main_project);
    let proposal_targets = automation_targets_for(proposal_project);
    match runtime.begin_audition(&branch.proposal_snapshot, main_targets, proposal_targets) {
        Ok(()) => AuditionStart::Started,
        Err(refusal) => {
            // ⭐ 拒绝 ⇒ **不留半个分支**：把刚挂上的那条清掉（`end_audition` 幂等）。
            runtime.end_audition();
            AuditionStart::Refused(mismatch_of(refusal.as_str()))
        }
    }
}

/// ⭐ 把引擎的稳定短名映到本模块的枚举（⭐ **唯一的映射点**）。
///
/// ⚠ 兜底是**显式**的：引擎将来加第六种拒绝时，它落进 `PdcPlan` ⇒ 判据
/// `the_refusal_short_names_are_pinned_literals` 会因 `ALL` 与实测不一致而红
/// （⛔ 不静默错认）。
#[must_use]
pub fn mismatch_of(short_name: &str) -> AuditionMismatch {
    match short_name {
        "no-main-snapshot" => AuditionMismatch::NoMainSnapshot,
        "audio-config" => AuditionMismatch::AudioConfig,
        "device-chain" => AuditionMismatch::DeviceChain,
        "automation-targets" => AuditionMismatch::AutomationTargets,
        _ => AuditionMismatch::PdcPlan,
    }
}

/// ⭐ **结束试听**（幂等）：回到主线。
pub fn stop(runtime: &mut EngineRuntime) {
    runtime.end_audition();
}

/// ⭐ 试听是否在跑（⭐ 读数，⛔ 不改变状态）。
#[must_use]
pub fn is_running(runtime: &EngineRuntime) -> bool {
    runtime.is_auditioning()
}
