//! **A/B 试听的控制面落点**（`[ARCH-RT-005]`）：把"主线 vs 提案"两份工程交给引擎的

use yeban_engine::rt::{AutomationTargets, EngineRuntime};
use yeban_engine::snapshot::{EngineSnapshot, SnapshotSlot};
use yeban_model::{EntityId, YebanProjectV1};

/// ⭐ 一次试听尝试的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditionStart {
    /// ⭐ 接受：两份工程拓扑一致，试听已开始。
    Started,
    /// ⛔ 拒绝，并**逐字**带上引擎给的那一个值。
    Refused(AuditionMismatch),
}

/// ⭐ 引擎五种拒绝的**本仓结构化镜像**（⭐ 与 `AuditionRefusal::as_str()` **逐字**同值）。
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

/// 按名字解析 IR 字节的回调（`None` 表示无此 IR）。
pub type IrResolver<'a> = &'a dyn Fn(&str) -> Option<Vec<u8>>;

/// ⭐ **把两份工程投影成（未挂载的）试听分支**（⭐ 纯构造，⛔ 不碰设备、⛔ 不起线程）。
///
/// `ir_resolver` 为 `Some` 时两分支都烘焙真实 IR（P1 实时侧），保证 A/B 同口径；
/// 为 `None` 时走参数化合成 IR。
pub fn project_branch(
    main: &YebanProjectV1,
    proposal: &YebanProjectV1,
    ir_resolver: Option<IrResolver<'_>>,
) -> Result<(AuditionBranch, yeban_engine::snapshot::RetireProducer), String> {
    let no_ir: IrResolver<'_> = &|_| None;
    let resolver = ir_resolver.unwrap_or(no_ir);
    let main_snapshot = std::sync::Arc::new(
        EngineSnapshot::from_project_with_ir(main, 1, resolver)
            .map_err(|error| format!("主线投影失败: {error}"))?,
    );
    let proposal_snapshot = std::sync::Arc::new(
        EngineSnapshot::from_project_with_ir(proposal, 2, resolver)
            .map_err(|error| format!("提案投影失败: {error}"))?,
    );
    let main_slot = SnapshotSlot::new((*main_snapshot).clone());
    let proposal_slot = SnapshotSlot::new((*proposal_snapshot).clone());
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
const RETIRE_CAPACITY: usize = 32;

/// ⭐ **在既有 runtime 上开始试听**（⭐ 本模块的唯一"动作"函数）。
pub fn start(
    runtime: &mut EngineRuntime,
    branch: &AuditionBranch,
    main_project: &YebanProjectV1,
    proposal_project: &YebanProjectV1,
    retire: yeban_engine::snapshot::RetireProducer,
) -> AuditionStart {
    runtime.attach_audition_branch(&branch.proposal_slot, retire);
    let main_targets = automation_targets_for(main_project);
    let proposal_targets = automation_targets_for(proposal_project);
    match runtime.begin_audition(&branch.proposal_snapshot, main_targets, proposal_targets) {
        Ok(()) => AuditionStart::Started,
        Err(refusal) => {
            runtime.end_audition();
            AuditionStart::Refused(mismatch_of(refusal.as_str()))
        }
    }
}

/// ⭐ 把引擎的稳定短名映到本模块的枚举（⭐ **唯一的映射点**）。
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
