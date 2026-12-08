//! ⭐ **录音落点**：把停录后**已经落盘**的那段 WAV 变成工程里的**真实编辑**
//! （`Op::AddClip` ＋ `Op::AddClipPlacement`）＋ 容器资产池里的**字节**
//! （`assets/{sha256}`）。
//!
//! 任务单 `#132`（L2＋L3：进池）与 `#134`（L5：摆到轨道上、能响）；
//! 依据 `#130` 的分层分析。L1／L4 不归本模块（L4 已由 `#133` 接力）。
//!
//! ## 它补的是哪一格（三条缺口，一条数据流）
//!
//! `#130` 之后，"按录音键 ⇒ 真设备的样本逐码落盘"已经成立
//! （`crate::record_device` ＋ `crate::record_wav` 的判据）。但那段 WAV 到此为止
//! **什么都不是**：工程的 `clip_pool` 里没有它，容器的 `assets/{sha256}` 里也没有它，
//! 更不在任何轨道上 ⇒ 人录完音，工程**一位没变**、播放**没有声音**。本模块把这几跳
//! 接上：
//!
//! ```text
//! 停录成功（frames > 0）＋ 磁盘上那段 WAV
//!   ──▶ plan_recording（**纯函数**：读字节 ＋ 解码校验 ＋ 内容哈希 ＋ 派生 `Op::AddClip`）
//!   ──▶ land_recording_at（薄：读工程 → 规划 → 算摆放 → **一次**提交 → 登记资产池）
//!         ├─ 目标轨 = 选中的／待录的音频轨（T-FIX-239：⛔ 不再默认第一条音频轨）
//!         ├─ 起点   = 起录时捕获的 tick（`RecordReport::start_tick`，⛔ 不是停录播放头）
//!         └─ 长度   = frames_to_ticks_ceil(frames, PPQ, bpm, facts.sample_rate)
//!   ──▶ UndoPort 的 CAS 池（`assets/{sha256}` 的字节）
//!   ──▶ host::wire_save 把池写进容器（`ProjectArchive.assets`）
//! ```
//!
//! ## 为什么把"WAV 路径 → 资产 ＋ clip"抽成纯函数
//!
//! 这是 `#132` 的**设计要点**（与 `#129` 的 `new_project_archive` 同款）：判据要能在
//! **无桌面会话**下判 ① 资产哈希是不是字节的 SHA-256、② clip 指向的资产对不对得上 ——
//! 那两句话都不需要窗口、不需要设备、不需要工程会话。于是"从 WAV 到 `(资产, clip)`"
//! 的唯一实现是 [`plan_recording`]（只读文件、⛔ 不碰会话、⛔ 不写盘），
//! 而"把它变成一次提交"是 [`land_recording_at`]（薄到只剩端口调用）。
//! ⭐ 摆放的算术（帧 → tick）在**模型层** [`yeban_model::time_math::frames_to_ticks_ceil`]，
//! 这里只决定"哪条轨、哪个起点"。
//!
//! ## 三条**如实登记**（⛔ 不假装）
//!
//! 1. ⭐ **L4（素材池面板）**：`#132` 时 `.slint` 对 `clip_pool` 的投影是 0 处；
//!    该格已由 `#133` 落地（`ViewState::asset_pool` → `asset-pool-*` 三个数组）。
//!    本模块**仍然不碰** `.slint`／`apply_view`（绘制预算一位不动）。
//! 2. ⭐ **L5（frames → tick 摆放）已落地（任务单 `#134`）**：本模块除了 `Op::AddClip`
//!    ＋ 资产，还在**同一次提交**里写一条 `Op::AddClipPlacement` ⇒ 那段音频真的落在
//!    **选中的／待录的音频轨**的**起录 tick** 上（T-FIX-239：起点是起录时捕获的
//!    `RecordReport::start_tick`，⛔ 不是停录时播放头在哪；目标轨是起录时解析的
//!    [`RecordTarget`]，⛔ 不再默认第一条音频轨）。帧 → tick 的换算已下移到
//!    [`yeban_model::time_math::frames_to_ticks_ceil`]（模型层纯函数，app 直接调用，
//!    ⛔ 不再"够不着 mcp"）；`yeban-mcp` 那份既有实现**保留**并登记为重复实现
//!    （见模型层模块文档：那条文件被裸 `rustc` 验证脚手架 `#[path]` 引入，
//!    改成跨 crate 调用会断掉本机零依赖验证路径）。
//! 3. **撤销不回收资产池里的字节**：资产字节不是 `Op` 的载荷（模型的 `Op` 全集没有
//!    资产变体）⇒ `AddClip` 的逆只移除 `clip_pool` 里的条目，⛔ 不会删掉容器的
//!    `assets/{sha256}`。与 `crate::import_audio` 模块文档第 3 条**逐字同款**。
//!
//! ⚠ **听得到的边界（如实）**：实时引擎快照**不消费** `ClipContent::Audio`
//! （`yeban-engine/src/snapshot.rs` 的 `project_schedules` 第 5 条：音频不产生声音）⇒
//! 走带（`EngineHost`）**听不到**这段录音。**离线渲染**入口
//! （`crate::render_core::render_project_f32_with_assets`，`--export-wav` 与录音侧共用）
//! 会真的把它混进母带 ⇒ 本单的"能响"判据走那条真实渲染路径。实时那半属引擎层，本单
//! ⛔ 不改 `crates/yeban-engine/**`。
//!
//! ## 与"音频导入"的关系（⛔ 没有第二份解码／哈希／幂等实现）
//!
//! 规划一律经过 `crate::import_audio::plan_audio_import`：同一份 WAV 读取器
//! （`yeban_render::wav::read_plain_wav`）、同一个内容哈希（`AssetHash::of_bytes`）、
//! 同一条幂等规则（`clip_pool` 里已有同内容且增益为 `0.0` 的音频条目 ⇒ 复用、⛔ 不发提交）。
//! 本模块**只**负责"录音"这一侧的两件不同的事：
//!
//! - **来源标记**：录音用 [`OpOrigin::UserUi`]（人按了录音键），⛔ 不是
//!   [`OpOrigin::Import`]（"外部工程／格式导入"描述的不是这件事）。
//!   `OpOrigin` 的变体全集在 `yeban-model` 且被 `schemas/ops.schema.json` 的
//!   `origin.oneOf` 钉住 ⇒ ⛔ 本单**不新增**变体（`AutomationRecord` 只描述自动化录制）。
//! - **资产池**：录音的字节进 [`crate::undo::UndoPort`] 的会话 CAS 池
//!   （导入那边由**调用方**——CLI 的 `register_audio_asset`／MCP 的响应 `notes`——负责）。

use std::path::{Path, PathBuf};

use yeban_model::project::{AssetMetadata, MediaKind};
use yeban_model::time_math::FrameToTickRounding;
use yeban_model::{
    AssetHash, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, Op, OpOrigin, PPQ, TakeGroup,
    TrackKind, YebanProjectV1,
};

use crate::import_audio::{
    AudioImportError, AudioImportFacts, AudioImportOptions, plan_audio_import,
};

/// 一次"停录产物 → 资产 ＋ clip"的规划（[`plan_recording`] 的全部产物）。
///
/// 它是**纯数据**：拿它不需要工程会话，因此判据可以只喂一个 WAV 路径就把
/// ① `asset` 与 ② `clip` 两件事都读出来（无桌面会话）。
#[derive(Clone, Debug, PartialEq)]
pub struct RecordingPlan {
    /// 停录落盘的那段 WAV（事实来源；字节是从**这个路径**读回来的）。
    pub path: PathBuf,
    /// 内容寻址键 = WAV **完整字节**的 SHA-256（⛔ 不接受调用方声明）。
    pub asset: AssetHash,
    /// 要落进容器资产池的字节（= `std::fs::read(path)`，与 `asset` 一一对应）。
    pub bytes: Vec<u8>,
    /// 解码事实（帧数／采样率／声道／位深）。
    pub facts: AudioImportFacts,
    /// 要（或已经）在 `clip_pool` 里的条目。
    pub clip: ClipPoolEntry,
    /// 待提交的操作：空 = `clip_pool` 里已有同内容条目（幂等命中，一位都不改）。
    pub ops: Vec<Op>,
}

impl RecordingPlan {
    /// 这条规划会**新建**一条 `clip_pool` 条目吗。
    #[must_use]
    pub fn creates_clip(&self) -> bool {
        !self.ops.is_empty()
    }

    /// 一行可读摘要（产品路径用它打 `stderr`；键值对以空白分隔）。
    ///
    /// ⚠ 与 `imported-audio:` 同一条口径：值**不加引号**（路径／名字里有空白时这一行
    /// 不再可机械切分 —— 需要精确读数的调用方走结构化的字段，⛔ 不解析这一行）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "recorded-clip: path={} name={} asset={} asset-bytes={} frames={} rate={} \
             channels={} bits={} float={} clip={} creates-clip={}",
            self.path.display(),
            self.clip.name,
            self.asset,
            self.bytes.len(),
            self.facts.frames,
            self.facts.sample_rate,
            self.facts.channels,
            self.facts.bits_per_sample,
            self.facts.is_float,
            self.clip.id.to_canonical_string(),
            self.creates_clip(),
        )
    }
}

/// ⭐⭐ **纯函数**：`WAV 路径 → (资产, clip)`（⛔ 不碰会话、⛔ 不写盘）。
///
/// 只读 `path` 的字节，然后：
///
/// 1. 用**既有**的导入规划器解码校验一遍（⛔ 不登记一个渲染时才发现是坏的资产）；
/// 2. 内容哈希由**字节**算出（`AssetHash::of_bytes`）；
/// 3. 按同一条幂等规则派生 `Op::AddClip`（同内容条目已在 `clip_pool` ⇒ 空 `ops`）。
///
/// `project` 只用于第 3 步的幂等判断（⛔ 不被本函数修改）。
///
/// # Errors
///
/// 透传 [`AudioImportError`]：读失败／不是普通文件／超上限／推不出名字／解码失败。
pub fn plan_recording(
    path: &Path,
    project: &YebanProjectV1,
) -> Result<RecordingPlan, AudioImportError> {
    let plan = plan_audio_import(path, project, &AudioImportOptions::default())?;
    Ok(RecordingPlan {
        path: path.to_path_buf(),
        asset: plan.asset,
        bytes: plan.bytes,
        facts: plan.facts,
        clip: plan.clip,
        ops: plan.ops,
    })
}

/// 一条已经摆到轨道上的录音（[`land_recording_at`] 的产物，任务单 `#134`）。
///
/// 它逐字携带**那次提交**里的 `Op::AddClipPlacement` 载荷 ⇒ 判据能直接读出
/// 轨道 id ／ 起点 tick ／ 长度 tick ／ 摆放 id 与 clip id 的对应关系。
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedRecording {
    /// 目标音轨（T-FIX-239：起录时解析的 [`RecordTarget`]——选中的／待录的
    /// 音频轨；工程只有一条音频轨时就是它）。
    pub track_id: EntityId,
    /// 提交进 `TrackV3::clips` 的那条摆放（`id`／`clip_id`／`start_tick`／
    /// `duration_ticks`／`loop_config`／`muted` 逐字段可读）。
    pub placement: ClipPlacement,
}

/// 一次真的落进工程的录音（[`land_recording`]／[`land_recording_at`] 的结果）。
#[derive(Clone, Debug, PartialEq)]
pub struct RecordedClip {
    /// 停录落盘的 WAV。
    pub path: PathBuf,
    /// 内容寻址键（= 那段 WAV 字节的 SHA-256）。
    pub asset: AssetHash,
    /// 已登记进会话资产池的字节数。
    pub asset_bytes: usize,
    /// `clip_pool` 里的条目身份（新建或幂等复用的那一条）。
    pub clip_id: EntityId,
    /// 片段显示名。
    pub clip_name: String,
    /// 解码事实。
    pub facts: AudioImportFacts,
    /// 本次的摆放（`None` = 工程里**没有**音频轨，无处可摆；如实登记，⛔ 不假装）。
    /// 多轨同步时这是**第一条**摆放；全部摆放见 [`Self::placements`]。
    pub placement: Option<PlacedRecording>,
    /// ⭐ T-FIX-2005295：本次落地的全部摆放（单轨时长度 1；多轨同步时按目标轨顺序）。
    /// 它们共享同一 `clip_id` 与同一 `start_tick`。
    pub placements: Vec<PlacedRecording>,
    /// `true` = 本次真的提交了操作（`AddClip` 和／或摆放）；`false` = 一位都没改。
    pub committed: bool,
    /// 提交身份（`None` = 没有提交，即幂等命中）。
    pub commit: Option<EntityId>,
}

impl RecordedClip {
    /// 一行可读摘要（产品路径打 `stderr`；资产哈希就是容器里的 `assets/{sha256}`）。
    #[must_use]
    pub fn summary(&self) -> String {
        let (placement_id, track_id, start_tick, duration_ticks) =
            self.placement.as_ref().map_or_else(
                || ("<none>".to_owned(), "<none>".to_owned(), 0, 0),
                |placed| {
                    (
                        placed.placement.id.to_canonical_string(),
                        placed.track_id.to_canonical_string(),
                        placed.placement.start_tick,
                        placed.placement.duration_ticks,
                    )
                },
            );
        format!(
            "recorded-clip: path={} name={} asset={} asset-bytes={} frames={} rate={} \
             channels={} bits={} float={} clip={} placement={placement_id} track={track_id} \
             start-tick={start_tick} duration-ticks={duration_ticks} placements={} \
             committed={} commit={}",
            self.path.display(),
            self.clip_name,
            self.asset,
            self.asset_bytes,
            self.facts.frames,
            self.facts.sample_rate,
            self.facts.channels,
            self.facts.bits_per_sample,
            self.facts.is_float,
            self.clip_id.to_canonical_string(),
            self.placements.len(),
            self.committed,
            self.commit
                .map_or_else(|| "<none>".to_owned(), |id| id.to_canonical_string()),
        )
    }
}

/// 录音落点失败的原因（⛔ 不吞、⛔ 不猜）。
///
/// 为什么**不**派生 `PartialEq` / `Clone`：载荷里的 `AudioImportError` 带
/// `std::io::Error`（既不可比较也不可克隆）⇒ 比较／复制错误值没有意义；
/// 判据读的是 `Display` 文本与工程读数（`clip_pool` / 资产池）。
#[derive(Debug)]
pub enum RecordLandingError {
    /// 端口里此刻没有工程（控制面可以关掉工程）。
    NoProject,
    /// 读不到／解不开那段 WAV。
    Plan(AudioImportError),
    /// 停录产物**一帧都没有** ⇒ 既不登记片段、也不摆放（任务单 `#134` 的 §4 第 5 条）。
    ///
    /// 产品路径（`host::wire_record`）在调用本模块**之前**就按 `report.frames > 0`
    /// 挡了一层；本错误把同一条边界钉在落点函数**自己**身上 —— 任何直接调用
    /// `land_recording_at` 的路径（判据／未来的其它入口）都不会把 0 帧写成一条
    /// "播放时什么都没有"的摆放。
    EmptyRecording {
        /// 那段 0 帧 WAV 的路径。
        path: PathBuf,
    },
    /// 帧 → tick 换算没有答案（工程 BPM 非有限／≤ 0，或素材采样率为 0）。
    ///
    /// 模型层 [`frames_to_ticks_ceil`] 对病态输入返回 `None`（⛔ 没有哨兵值：
    /// 0 会被 `ClipPlacement::validate` 拒绝）⇒ 这里必须在**提交之前**明确拒绝，
    /// ⛔ 不许写一条时长错误的摆放。
    Ticks {
        /// 工程速度。
        bpm: f64,
        /// 素材采样率（Hz）。
        sample_rate: u32,
        /// 素材帧数。
        frames: u64,
    },
    /// 提交被会话拒绝（工程与游标一位不动）。
    Refused(String),
    /// ⭐ 多条音频轨，但没有一条被选中／待录（T-FIX-239）⇒ **响亮地拒绝**，
    /// ⛔ 不静默落到第一条音频轨。WAV 已落盘（⛔ 不丢），报告会说清原因。
    NoTargetTrack,
    /// ⭐ 指定的目标轨不存在、不是音频轨、或就是主总线（T-FIX-239）。
    TargetTrack {
        /// 调用方给的那个轨身份。
        track: EntityId,
    },
    /// ⭐ T-FIX-839 / ISS-MWXSGWJN-E4FE32：目标轨在该时间区间已有会发声的摆放。
    ///
    /// ⛔ 不再静默新增一条同时段摆放（两条素材一起响）；拒绝落地并列出冲突身份，
    /// WAV 仍在磁盘上，工程一位不动。
    OverlappingPlacements {
        /// 目标音轨。
        track: EntityId,
        /// 新 take 的起点（tick）。
        start_tick: u64,
        /// 新 take 的终点（tick，开区间）。
        end_tick: u64,
        /// 冲突摆放身份（按轨内 `BTreeMap` 键序）。
        conflicts: Vec<EntityId>,
    },
    /// ⭐ 工程里没有音频轨 —— 录音已经落盘，但**没有地方可摆**（T-FIX-331）。
    /// 这是落点方的响亮拒绝（⛔ 不是“成功但 placement=None”）。
    NoAudioTrack,
    /// ⭐ T-FIX-840：punch 区间本身非法（落盘数据里 `out <= in`）。
    PunchInvalidRange {
        /// punch-in 打点（tick）。
        in_tick: u64,
        /// punch-out 打点（tick）。
        out_tick: u64,
    },
    /// ⭐ T-FIX-840：这段录音没有覆盖整个 punch 区间 ⇒ ⛔ 不落地。
    PunchNotCovered {
        /// punch-in 打点（tick）。
        in_tick: u64,
        /// punch-out 打点（tick）。
        out_tick: u64,
        /// 这段录音实际覆盖的起点（tick）。
        record_start: u64,
        /// 这段录音实际覆盖的终点（tick）。
        record_end: u64,
    },
    /// ⭐ T-FIX-840：punch 区间只与旧摆放**部分**重叠 ⇒ 现有 Op 无法裁剪其头部，
    /// 响亮拒绝并列出冲突身份（整条落在区间内的旧摆放由同一批次移除，一步撤销）。
    PunchPartialOverlap {
        /// 只部分重叠、无法裁剪的旧摆放身份。
        conflicts: Vec<EntityId>,
    },
    /// ⭐ T-FIX-840：punch 区间与起录 tick 的换算无解。
    PunchTicks,
    /// 工程内只有 Punch-out，无法确定区间起点。
    PunchMissingIn,
    /// ⭐ T-FIX-2005294：要挂 take 的摆放不在工程里（主 take 没落地／已被撤销）。
    PlacementNotFound {
        /// 目标音轨。
        track: EntityId,
        /// 目标摆放身份。
        placement: EntityId,
    },
}

impl std::fmt::Display for RecordLandingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoProject => f.write_str("撤销端口里此刻没有工程，录音无处可落"),
            Self::Plan(error) => write!(f, "录音产物无法变成工程资产: {error}"),
            Self::EmptyRecording { path } => write!(
                f,
                "`{}` 是 0 帧录音 ⇒ ⛔ 不登记片段、⛔ 不摆放",
                path.display()
            ),
            Self::Ticks {
                bpm,
                sample_rate,
                frames,
            } => write!(
                f,
                "无法把 {frames} 帧换算成 tick（bpm={bpm}, sample_rate={sample_rate}）\
                 ⇒ ⛔ 不摆放（时长会错）"
            ),
            Self::Refused(reason) => write!(f, "录音进工程的提交被拒绝: {reason}"),
            Self::NoTargetTrack => f.write_str(
                "工程里有多条音频轨，但没有一条被选中／待录 ⇒ 录音已落盘但没有进工程，\
                 ⛔ 不静默落到第一条音频轨；选中或待录一条音频轨后再录",
            ),
            Self::TargetTrack { track } => write!(
                f,
                "指定的目标轨 `{}` 不存在、不是音频轨、或就是主总线 ⇒ ⛔ 不摆放",
                track.to_canonical_string()
            ),
            Self::OverlappingPlacements {
                track,
                start_tick,
                end_tick,
                conflicts,
            } => write!(
                f,
                "目标轨 `{}` 在 [{start_tick}, {end_tick}) 已有 {} 条会发声的摆放 ⇒ ⛔ 不摆放（静默叠加会让两条素材同时响）: {}",
                track.to_canonical_string(),
                conflicts.len(),
                conflicts
                    .iter()
                    .map(EntityId::to_canonical_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::NoAudioTrack => f.write_str("工程里没有音频轨，录音未进工程"),
            Self::PunchInvalidRange { in_tick, out_tick } => write!(
                f,
                "punch 区间非法（in={in_tick}, out={out_tick}，必须 out > in）⇒ ⛔ 不摆放"
            ),
            Self::PunchNotCovered {
                in_tick,
                out_tick,
                record_start,
                record_end,
            } => write!(
                f,
                "这段录音 [{record_start}, {record_end}) 没有覆盖 punch 区间 [{in_tick}, {out_tick}) ⇒ ⛔ 不摆放"
            ),
            Self::PunchPartialOverlap { conflicts } => write!(
                f,
                "punch 区间只与 {} 条旧摆放部分重叠；现有 Op 无法裁剪其头部 ⇒ ⛔ 不摆放（冲突: {}）",
                conflicts.len(),
                conflicts
                    .iter()
                    .map(EntityId::to_canonical_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::PunchTicks => {
                f.write_str("punch 区间的 tick → 帧换算无解或区间小于一帧 ⇒ ⛔ 不摆放")
            }
            Self::PunchMissingIn => f.write_str("Punch-out 没有对应的 Punch-in ⇒ ⛔ 不摆放"),
            Self::PlacementNotFound { track, placement } => write!(
                f,
                "目标摆放 `{}`（轨 `{}`）不在工程里 ⇒ 这一遍 take 无处可挂，⛔ 不新建摆放",
                placement.to_canonical_string(),
                track.to_canonical_string()
            ),
        }
    }
}

impl std::error::Error for RecordLandingError {}

/// ⭐ T-FIX-2013915：重叠拒绝的**用户可见回执前缀**。
///
/// 落盘失败的统一格式是「录音已落盘但没有进工程：{原因}。WAV：{路径}」。
/// 重叠这一类改用**独立前缀**，后面直接跟 [`RecordLandingError::overlap_user_detail`]
/// 给出的具体细节（目标轨／tick 区间／冲突个数与身份）；`host::record_failure_human`
/// 按这个前缀把细节原样带到提示条，⛔ 不再折叠成「没能放进这个工程」一句泛化话。
pub const OVERLAP_REPORT_PREFIX: &str = "录音已落盘但没有进工程（与已有片段重叠）：";

impl RecordLandingError {
    /// 重叠拒绝的用户可见细节（⛔ 不含 WAV 路径、⛔ 不含「没有进工程」前缀）。
    ///
    /// 仅 [`Self::OverlappingPlacements`] 返回 `Some`；文案形如
    /// `目标音频轨「Bass」在 [3840, 7680) tick 与已有片段重叠（2 个：01…、01…）`。
    ///
    /// `track_label` 由调用方从活工程借读轨名（⛔ 不 clone 工程）；取不到 ⇒ 退回轨 id。
    /// 冲突身份最多列 3 个，其余以「等」收尾（提示条有长度上限，数量仍逐字给出）。
    #[must_use]
    pub fn overlap_user_detail(&self, track_label: Option<&str>) -> Option<String> {
        let Self::OverlappingPlacements {
            track,
            start_tick,
            end_tick,
            conflicts,
        } = self
        else {
            return None;
        };
        let label = track_label.map_or_else(
            || track.to_canonical_string(),
            std::borrow::ToOwned::to_owned,
        );
        let shown = conflicts
            .iter()
            .take(3)
            .map(EntityId::to_canonical_string)
            .collect::<Vec<_>>();
        let ids = if shown.is_empty() {
            "—".to_owned()
        } else if conflicts.len() > shown.len() {
            format!("{} 等", shown.join("、"))
        } else {
            shown.join("、")
        };
        Some(format!(
            "目标音频轨「{label}」在 [{start_tick}, {end_tick}) tick 与已有片段重叠（{} 个：{ids}）",
            conflicts.len()
        ))
    }
}

impl From<AudioImportError> for RecordLandingError {
    fn from(error: AudioImportError) -> Self {
        Self::Plan(error)
    }
}

/// ⭐ **录音落到哪条轨**（T-FIX-239）：起录时由调用方解析一次、停录时原样用。
///
/// ⛔ **不再**有"默认第一条音频轨"：多条音频轨时没有选择 ⇒ 响亮地拒绝
/// （[`RecordLandingError::NoTargetTrack`]），⛔ 不猜。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordTarget {
    /// 落到这条音频轨。
    Track(EntityId),
    /// ⭐ T-FIX-2005295：多条音频轨同时待录 ⇒ **一条 take 同起点落到全部这些轨**。
    ///
    /// 这些轨的摆放共享同一份素材（同一个 `clip_id`）与同一个 `start_tick`；
    /// 任何一条轨的校验/重叠检查失败 ⇒ 整次落地拒绝，⛔ 不做半批提交。
    Tracks(Vec<EntityId>),
    /// 工程里**没有**音频轨 ⇒ 落点方在提交前响亮拒绝
    /// （[`RecordLandingError::NoAudioTrack`]，见 [`plan_placements`]）。
    NoAudioTrack,
    /// 工程里有多条音频轨，但没有一条被选中／待录 ⇒ 响亮地拒绝。
    NoSelection,
}

/// 工程里全部音频轨的身份（`BTreeMap` 键序 ⇒ 身份升序，跨进程确定）。
///
/// 主总线按构造是 `TrackKind::Master`，不会被选中；这里仍显式排除一次，避免未来
/// 有工程把主总线误标成 Audio 时把素材摆到唯一的声学出口上。
#[must_use]
pub fn audio_track_ids(project: &YebanProjectV1) -> Vec<EntityId> {
    project
        .tracks
        .iter()
        .filter(|(id, track)| **id != project.master_bus_track_id && track.kind == TrackKind::Audio)
        .map(|(id, _)| *id)
        .collect()
}

/// ⭐ **纯函数**：从"待录的轨 ＋ 选中的轨"解析出本次录音的目标轨（T-FIX-239）。
///
/// 优先级（**第一条**命中的胜出）：
/// 1. **待录**的音频轨（`armed` 与工程音频轨的交集，按工程 `BTreeMap` 键序）：
///    - 多条待录 ⇒ [`RecordTarget::Tracks`]：同一 take 同起点落到全部待录轨
///      （T-FIX-2005295；⛔ 不再用选中轨消歧，也不按界面行序猜）；
///    - 恰好一条 ⇒ [`RecordTarget::Track`]；
/// 2. **选中**的音频轨（`selected`）；
/// 3. 工程里**恰好只有一条**音频轨 ⇒ 就是它（没得选 ⇒ 不是“静默猜”）；
/// 4. 否则 [`RecordTarget::NoSelection`]（响亮地拒绝，⛔ 不落到第一条）。
///
/// ⛔ **非音频轨（MIDI／Aux／Master）与不存在的 id 一律跳过**：把音频片段摆到
/// MIDI 轨上渲染时仍然是静音（`clip_pool` 里那条是 `ClipContent::Audio`），
/// 那是"看起来摆了、其实听不见"的假成功。
#[must_use]
pub fn resolve_record_target(
    project: &YebanProjectV1,
    armed: &[EntityId],
    selected: Option<EntityId>,
) -> RecordTarget {
    let audio = audio_track_ids(project);
    if audio.is_empty() {
        return RecordTarget::NoAudioTrack;
    }
    // ⭐ T-FIX-2005295：多条音频轨同时待录 ⇒ 全部落录（不再用选中轨消歧）。
    // 去重按 `audio` 的 BTreeMap 顺序，保证跨进程/跨次录音的批次顺序稳定。
    let armed_audio: Vec<EntityId> = audio
        .iter()
        .filter(|id| armed.contains(id))
        .copied()
        .collect();
    if armed_audio.len() > 1 {
        return RecordTarget::Tracks(armed_audio);
    }
    if let Some(track) = armed_audio.first() {
        return RecordTarget::Track(*track);
    }
    if let Some(track) = selected.filter(|id| audio.contains(id)) {
        return RecordTarget::Track(track);
    }
    if audio.len() == 1 {
        return RecordTarget::Track(audio[0]);
    }
    RecordTarget::NoSelection
}

/// ⭐ T-FIX-2005295：把**输入延迟**从起录 tick 里减掉，返回
/// `(补偿后的落点 tick, 实际应用的延迟 tick)`。
///
/// `latency_samples == None` ⇒ 未测量：原样返回 `(raw_tick, 0)`，由调用方
/// **响亮**提示"未补偿"；`Some(n)` ⇒ 按当前速度把 `n` 帧换成 tick 并向前移。
/// 起录点在工程开头、延迟大于播放头时，落点饱和到 0，`applied_ticks` 如实
/// 只记真正减掉的部分（⛔ 不假装整段都补偿了）。
///
/// 速度病态（`bpm <= 0` / 采样率 0）⇒ `None`；调用方必须响亮拒绝，⛔ 不静默
/// 把延迟当成 0。
#[must_use]
pub fn compensated_start_tick(
    project: &YebanProjectV1,
    raw_tick: u64,
    latency_samples: Option<u32>,
) -> Option<(u64, u64)> {
    let Some(samples) = latency_samples else {
        return Some((raw_tick, 0));
    };
    if samples == 0 {
        return Some((raw_tick, 0));
    }
    let requested = yeban_model::time_math::frames_to_ticks_ceil(
        u64::from(samples),
        PPQ,
        project.bpm,
        project.audio_config.sample_rate.hz(),
    )?;
    let applied = requested.min(raw_tick);
    Some((raw_tick.saturating_sub(applied), applied))
}

/// ⭐ **停录成功之后的落地函数**（播放头取 0、无目标轨的兼容形态）。
///
/// 它转调 [`land_recording_at`]，起点 tick 取 `0`、目标轨取
/// [`RecordTarget::NoAudioTrack`] ⇒ 没有音频轨时响亮拒绝
/// （[`RecordLandingError::NoAudioTrack`]，⛔ 不是“成功但不摆放”）。
/// 产品路径走后者；保留本函数是为了**不打断**既有调用方与判据的签名。
/// （本函数今天没有调用方；见 T-FIX-239 的收据。）
///
/// # Errors
///
/// 与 [`land_recording_at`] 相同。
pub fn land_recording(
    port: &crate::undo::UndoPort,
    path: &Path,
    now_ms: u64,
) -> Result<RecordedClip, RecordLandingError> {
    land_recording_at(port, path, now_ms, 0, RecordTarget::NoAudioTrack)
}

/// ⭐ T-FIX-840：把 punch 区间应用到这次落地的摆放。
///
/// 区间外音频**不落摆放**：用 `ClipPlacement::source_start_samples` 从素材里跳过
/// `punch_in − 起录 tick` 对应的帧，摆放起点/时值改为 punch 区间本身。
/// 区间内**整条**旧摆放由同一批次 `Op::RemoveClipPlacement` 移除 ⇒ 一步撤销可恢复；
/// 只部分重叠的旧摆放无法用现有 Op 裁剪头部，响亮拒绝并列出身份。
fn apply_punch_interval(
    project: &yeban_model::YebanProjectV1,
    plan: &RecordingPlan,
    placed: &mut PlacedRecording,
) -> Result<Vec<Op>, RecordLandingError> {
    let transport = &project.transport;
    let Some(out_tick) = transport.punch_out_tick else {
        // An IN marker alone does not define a replacement interval.
        return Ok(Vec::new());
    };
    let in_tick = transport
        .punch_in_tick
        .ok_or(RecordLandingError::PunchMissingIn)?;
    if out_tick <= in_tick {
        return Err(RecordLandingError::PunchInvalidRange { in_tick, out_tick });
    }
    let record_start = placed.placement.start_tick;
    let record_end = record_start
        .checked_add(placed.placement.duration_ticks)
        .ok_or(RecordLandingError::PunchTicks)?;
    let not_covered = RecordLandingError::PunchNotCovered {
        in_tick,
        out_tick,
        record_start,
        record_end,
    };
    if in_tick < record_start || out_tick > record_end {
        return Err(not_covered);
    }
    let tempo = project.tempo();
    let end_frame = tempo
        .frames_between_ticks(record_start, out_tick, PPQ, plan.facts.sample_rate)
        .ok_or(RecordLandingError::PunchTicks)?;
    if end_frame > plan.facts.frames {
        return Err(not_covered);
    }
    let skip_frames = tempo
        .frames_between_ticks(record_start, in_tick, PPQ, plan.facts.sample_rate)
        .ok_or(RecordLandingError::PunchTicks)?;
    if skip_frames >= end_frame {
        return Err(RecordLandingError::PunchTicks);
    }
    placed.placement.start_tick = in_tick;
    placed.placement.duration_ticks = out_tick - in_tick;
    placed.placement.source_start_samples = (skip_frames > 0).then_some(skip_frames);

    let mut removals = Vec::new();
    let mut partial = Vec::new();
    if let Some(track) = project.tracks.get(&placed.track_id) {
        for (id, old) in track.clips.iter() {
            if old.muted || old.duration_ticks == 0 {
                continue;
            }
            let old_end = old.start_tick.saturating_add(old.duration_ticks);
            if old_end <= in_tick || out_tick <= old.start_tick {
                continue;
            }
            if old.start_tick >= in_tick && old_end <= out_tick {
                removals.push(Op::RemoveClipPlacement {
                    track_id: placed.track_id,
                    placement_id: *id,
                    previous_placement: *old,
                });
            } else {
                partial.push(*id);
            }
        }
    }
    if !partial.is_empty() {
        return Err(RecordLandingError::PunchPartialOverlap { conflicts: partial });
    }
    Ok(removals)
}

/// ⭐⭐ **停录成功之后的唯一落地函数**（任务单 `#132` 的 L2＋L3，`#134` 补上 L5）。
///
/// 顺序是承重的：
///
/// 1. **先**规划（读字节 ＋ 解码校验 ＋ 哈希）；
/// 2. **再**算摆放（起录时解析的 [`RecordTarget`] ＋ `start_tick` 起点 ＋ 帧 → tick 长度）；
/// 3. **一次**提交 `Op::AddClip`（若片段是新的）＋ `Op::AddClipPlacement`；
/// 4. **最后**才登记资产池 —— 提交被拒时池里不会留下"没有任何片段引用"的孤儿字节。
///
/// ⚠ 两条操作在**同一个** `Vec<Op>` 里 ⇒ 同一次提交、同一份撤销单元：`AddClip`
/// 的片段**先**进池、`AddClipPlacement` 的摆放**后**引用它（顺序即施加顺序）。
///
/// `start_tick` 是摆放起点（T-FIX-239：调用方在起录时捕获的
/// `起录播放头 + 预备拍 tick`，见 [`RecordReport::start_tick`]；
/// ⛔ **不再**是停录时播放头在哪）。`target` 是起录时解析的目标轨
/// （[`resolve_record_target`]）；多条音频轨且没有选择 ⇒
/// [`RecordLandingError::NoTargetTrack`]（响亮地拒绝，⛔ 不静默落到第一条）。
/// 没有音频轨 ⇒ [`RecordLandingError::NoAudioTrack`]（响亮地拒绝，
/// ⛔ 不登记片段、不写资产池）。
/// **0 帧** ⇒ [`RecordLandingError::EmptyRecording`]，工程一位不动（⛔ 不 AddClip、
/// ⛔ 不摆放）。
///
/// `now_ms` 是提交时间戳（调用方给；判据给固定值 ⇒ 可复现）。
///
/// # Errors
///
/// [`RecordLandingError::NoProject`] / [`RecordLandingError::Plan`] /
/// [`RecordLandingError::EmptyRecording`] / [`RecordLandingError::Ticks`] /
/// [`RecordLandingError::NoTargetTrack`] / [`RecordLandingError::TargetTrack`] /
/// [`RecordLandingError::NoAudioTrack`] / [`RecordLandingError::Refused`]。
/// 任何一种都意味着**工程一位没动**（或只有池没变）。
pub fn land_recording_at(
    port: &crate::undo::UndoPort,
    path: &Path,
    now_ms: u64,
    start_tick: u64,
    target: RecordTarget,
) -> Result<RecordedClip, RecordLandingError> {
    let project = port.try_project().ok_or(RecordLandingError::NoProject)?;
    let plan = plan_recording(path, &project)?;
    if plan.facts.frames == 0 {
        return Err(RecordLandingError::EmptyRecording { path: plan.path });
    }
    // ⭐ T-FIX-331：没有音频轨 ⇒ 响亮地拒绝（提交前；⛔ 不登记片段、不写资产池）。
    if target == RecordTarget::NoAudioTrack {
        return Err(RecordLandingError::NoAudioTrack);
    }
    // punch 区间会先移除旧 take ⇒ 有 punch 时不能先按原工程查重叠；
    // 无 punch 时直接走带重叠检查的普通入口（保留 T-FIX-839 的既有错误形态）。
    let punch_active = project.transport.punch_out_tick.is_some();
    let mut placements = if punch_active {
        plan_placements_without_overlap_check(&project, &plan, start_tick, target)?
    } else {
        plan_placements(&project, &plan, start_tick, target)?
    };
    let mut punch_removals = Vec::new();
    for placed in &mut placements {
        punch_removals.extend(apply_punch_interval(&project, &plan, placed)?);
    }
    // punch 区间内整条旧摆放会在同一次提交里被移除 ⇒ 重叠检查必须把它们排除，
    // 否则“punch 替换旧 take”会被误判成新增重叠（T-FIX-840 的既有行为）。
    let removed: std::collections::BTreeSet<EntityId> = punch_removals
        .iter()
        .filter_map(|op| match op {
            Op::RemoveClipPlacement { placement_id, .. } => Some(*placement_id),
            _ => None,
        })
        .collect();
    ensure_no_overlap(&project, &placements, &removed)?;
    let mut ops = plan.ops;
    // 整条落在 punch 区间内的旧摆放：与 AddClip 同一次提交 ⇒ 一步撤销恢复。
    ops.extend(punch_removals);
    // ⭐ T-FIX-468：录音落地与 CAS 池**双登记**。
    //
    // `UndoPort::insert_asset`（本函数末尾那次）只写会话池 —— 那是保存时落进
    // 容器 `assets/{sha256}` 的**字节**。`project.assets` 是 `project.json` 里的
    // **索引**，两者不是同一件事：只写池不写索引 ⇒ T-FIX-329 的保存跨层核对
    // 一旦生效，「录一段就保存」会被判 `MissingAsset` 而不是"能存"。
    //
    // 索引是工程文档的一部分 ⇒ 走 `Op::SetAsset`（`old_asset: None` 编码"创建"，
    // 见该变体的文档），与 `AddClip` 同一次提交、同一个撤销单元。放在 `ops`
    // **最前**：声明先于引用，撤销时逆序先撤片段、再撤声明。
    //
    // 幂等：索引里已有同哈希 ⇒ 不产 op（重复调用 `land_recording_at` 不重复声明）；
    // 但池里已有索引里没有（旧工程的历史形态）时**仍补一次声明**，这正是一次
    // 编辑，`committed` 如实为 `true`。
    if !project.assets.contains_key(&plan.asset) {
        ops.insert(
            0,
            Op::SetAsset {
                asset_hash: plan.asset.clone(),
                old_asset: None,
                new_asset: AssetMetadata {
                    hash: plan.asset.clone(),
                    // 与 CLI 导入侧（`cli::register_audio_asset`）同一条口径：
                    // `original_path` 只留痕、不参与寻址 ⇒ 只取源文件**名**，
                    // ⛔ 不把录音机的临时目录钉进 `.yeban`（否则同一段录音在两台
                    // 机器上产出的工程不再逐字节相同）。
                    original_path: plan.path.file_name().map_or_else(
                        || "Media/Audio Files".to_owned(),
                        |name| name.to_string_lossy().into_owned(),
                    ),
                    byte_len: u64::try_from(plan.bytes.len()).unwrap_or(u64::MAX),
                    media_kind: MediaKind::Audio,
                    // 录音不是"导入"：来源如实标 `user-recorded`，与 `user-imported` 区分。
                    license: "user-recorded".to_owned(),

                    frames: None,
                    sample_rate: None,
                },
            },
        );
    }
    for placed in &placements {
        ops.push(Op::AddClipPlacement {
            track_id: placed.track_id,
            placement: placed.placement,
        });
    }
    let commit = if ops.is_empty() {
        None
    } else {
        // 来源 = `UserUi`：这是"人按了录音键"的直接结果（见模块文档的登记）。
        Some(
            port.commit_ops_with_origin(now_ms, OpOrigin::UserUi, "record audio clip", ops)
                .map_err(|refusal| RecordLandingError::Refused(refusal.to_string()))?,
        )
    };
    // 资产池登记（幂等；同键不重复）。放在提交**之后**，理由见函数头。
    port.insert_asset(plan.asset.clone(), plan.bytes.clone());
    let placement = placements.first().cloned();
    Ok(RecordedClip {
        path: plan.path,
        asset: plan.asset,
        asset_bytes: plan.bytes.len(),
        clip_id: plan.clip.id,
        clip_name: plan.clip.name,
        facts: plan.facts,
        placement,
        placements,
        committed: commit.is_some(),
        commit,
    })
}

/// ⭐ **T-FIX-2005294：把一段循环录制的额外遍挂到已落地的摆放上当 take**。
///
/// 与 [`land_recording_at`] 的区别：**不新建摆放**（⛔ 不走 `plan_placement` 的
/// 重叠检查 —— 这一遍与主 take 本来就是同一时段），只做三件事：
/// 1. `plan_recording`：WAV ⇒ 资产 ＋ clip（与主 take 同一条规划器）；
/// 2. `Op::AddClip`（幂等命中时为空）＋ `Op::SetAsset`（资产未登记时）；
/// 3. `Op::SetClipTakes`：把新 clip 追加进摆放现有的 take 组（没有组 ⇒ 新建
///    `TakeGroup { takes: [主 clip, 新 clip], active_take: 0 }`；激活 take
///    **恒为第 1 遍**，⛔ 不改摆放自己的 `clip_id`）。
///
/// ## 语义与边界
///
/// - 幂等：新 clip 已在组里（两遍录到逐字节相同，如两圈静音）⇒ 返回
///   `committed: false` 的 [`RecordedClip`]，**不报错**、一位不动（调用方按
///   `committed` 如实报"内容相同，未重复加入"）。
/// - 0 帧 ⇒ [`RecordLandingError::EmptyRecording`]（与主 take 同一条边界）。
/// - 摆放不存在（主 take 没落地／已被撤销）⇒
///   [`RecordLandingError::PlacementNotFound`]，⛔ 不新建摆放。
/// - 各遍只按**同一摆放跨度**读：循环中途起录时首遍是局部跨度，后遍是整圈
///   （见 `RecordGate` 文档），后遍超出摆放时长的部分渲染时不读 ——
///   循环起点起录时各遍严格对齐；中途起录时后遍存在相位差（已知局限，见 REPORT）。
/// - 每次调用只挂一遍；多遍**顺序**调用（每次重读工程现组 ⇒ `old_group`
///   永远对得上，⛔ 不批量拼 op）。
///
/// # Errors
///
/// [`RecordLandingError::NoProject`] / `Plan` / `EmptyRecording` /
/// `PlacementNotFound` / `TargetTrack`（轨不存在／不是音频轨）/ `Refused`。
pub fn land_recording_as_take(
    port: &crate::undo::UndoPort,
    path: &Path,
    now_ms: u64,
    track_id: EntityId,
    placement_id: EntityId,
) -> Result<RecordedClip, RecordLandingError> {
    let project = port.try_project().ok_or(RecordLandingError::NoProject)?;
    let plan = plan_recording(path, &project)?;
    if plan.facts.frames == 0 {
        return Err(RecordLandingError::EmptyRecording { path: plan.path });
    }
    let track = project
        .tracks
        .get(&track_id)
        .ok_or(RecordLandingError::TargetTrack { track: track_id })?;
    if track.kind != TrackKind::Audio || track_id == project.master_bus_track_id {
        return Err(RecordLandingError::TargetTrack { track: track_id });
    }
    let placement =
        track
            .clips
            .get(&placement_id)
            .ok_or(RecordLandingError::PlacementNotFound {
                track: track_id,
                placement: placement_id,
            })?;
    // ⭐ T-FIX-2005294：这遍挂到的摆放（主 take 的那条）；`RecordedClip` 的
    // `placement`/`placements` 如实指它（T-FIX-2005295 给 `RecordedClip`
    // 加了 `placements` 字段；单轨时长度 1）。
    let placed = PlacedRecording {
        track_id,
        // ⭐ `ClipPlacement` 是 `Copy` ⇒ 直接取值（复制类型不用 `.clone()`）。
        placement: *placement,
    };
    let old_group = project.take_groups.get(&placement_id).cloned();
    // ⭐ 幂等：这一遍的内容已是组员 ⇒ 不报错、不重复加（返回 committed=false，
    // 调用方按它如实报"内容相同，未重复加入"）。
    if old_group
        .as_ref()
        .is_some_and(|group| group.takes.contains(&plan.clip.id))
    {
        return Ok(RecordedClip {
            path: plan.path,
            asset: plan.asset,
            asset_bytes: plan.bytes.len(),
            clip_id: plan.clip.id,
            clip_name: plan.clip.name,
            facts: plan.facts,
            placement: Some(placed.clone()),
            placements: vec![placed],
            committed: false,
            commit: None,
        });
    }
    let mut takes: Vec<EntityId> = old_group
        .as_ref()
        .map_or_else(|| vec![placement.clip_id], |group| group.takes.clone());
    takes.push(plan.clip.id);
    let new_group = TakeGroup {
        id: placement_id,
        takes,
        // ⭐ 激活 take 恒为第 1 遍（⛔ 不改摆放自己的 clip_id ⇒ undo/redo 与
        // 渲染读到的仍是主 take）。
        active_take: 0,
        comp_regions: old_group
            .as_ref()
            .map_or_else(Vec::new, |group| group.comp_regions.clone()),
    };
    let mut ops = plan.ops;
    // ⭐ T-FIX-468 同款双登记：索引先于引用（与 `land_recording_at` 同一顺序）。
    if !project.assets.contains_key(&plan.asset) {
        ops.insert(
            0,
            Op::SetAsset {
                asset_hash: plan.asset.clone(),
                old_asset: None,
                new_asset: AssetMetadata {
                    hash: plan.asset.clone(),
                    original_path: plan.path.file_name().map_or_else(
                        || "Media/Audio Files".to_owned(),
                        |name| name.to_string_lossy().into_owned(),
                    ),
                    byte_len: u64::try_from(plan.bytes.len()).unwrap_or(u64::MAX),
                    media_kind: MediaKind::Audio,
                    license: "user-recorded".to_owned(),
                    frames: None,
                    sample_rate: None,
                },
            },
        );
    }
    ops.push(Op::SetClipTakes {
        track_id,
        placement_id,
        old_clip_id: placement.clip_id,
        // ⭐ 激活 take 是第 1 遍 ⇒ 摆放自己的 clip_id 不变。
        new_clip_id: placement.clip_id,
        old_group,
        new_group: Some(new_group),
    });
    let commit = Some(
        port.commit_ops_with_origin(now_ms, OpOrigin::UserUi, "record audio take", ops)
            .map_err(|refusal| RecordLandingError::Refused(refusal.to_string()))?,
    );
    port.insert_asset(plan.asset.clone(), plan.bytes.clone());
    Ok(RecordedClip {
        path: plan.path,
        asset: plan.asset,
        asset_bytes: plan.bytes.len(),
        clip_id: plan.clip.id,
        clip_name: plan.clip.name,
        facts: plan.facts,
        placement: Some(placed.clone()),
        placements: vec![placed],
        committed: commit.is_some(),
        commit,
    })
}

/// 摆放的**目的地策略**（任务单 `#134`；T-FIX-239 重写了"哪条轨"与"起点"）。
///
/// - **哪条轨**：调用方起录时解析的 [`RecordTarget`]（见 [`resolve_record_target`]）。
///   `Track(id)` ⇒ 校验它存在＋是音频轨＋不是主总线，否则
///   [`RecordLandingError::TargetTrack`]；`NoAudioTrack` ⇒
///   [`RecordLandingError::NoAudioTrack`]（工程里没有音频轨 ⇒ 响亮地拒绝，
///   ⛔ 不登记片段、⛔ 不硬塞到别的轨）；
///   `NoSelection` ⇒ [`RecordLandingError::NoTargetTrack`]（响亮地拒绝，
///   ⛔ 不静默落到第一条音频轨）。
///   ⛔ 不挑 MIDI／Aux／Master：把音频片段摆到 MIDI 轨上渲染时仍然是静音
///   （`clip_pool` 里那条是 `ClipContent::Audio`），那是"看起来摆了、
///   其实听不见"的假成功。
/// - **起点**：调用方给的 `start_tick`（T-FIX-239：起录时捕获的
///   `起录播放头 + 预备拍 tick`；⛔ 不是停录时播放头在哪）。
/// - **长度**：`project.tempo().ticks_for_frames_from(start_tick, frames, PPQ, sample_rate, Ceil)`。
///   用**素材自己的**采样率（`facts.sample_rate`）—— `frames` 是它数出来的帧；
///   产品路径上它与工程采样率同为 48 kHz（`RecordOptions::default().sample_rate`，
///   工程缺省 48 kHz）。⚠ 票面写"用工程采样率"：两者同值时读数逐字相同；
///   若未来两者不同，用工程率会把时长算成另一个秒数（同一口径见 MCP 的
///   `import_audio.rs`，它同样传 `facts.sample_rate`）。
///
/// **没有音频轨** ⇒ [`RecordLandingError::NoAudioTrack`]：工程里无处可摆，
/// 响亮地拒绝（⛔ 不登记片段、⛔ 不硬塞到别的轨）。
fn plan_placements_without_overlap_check(
    project: &YebanProjectV1,
    plan: &RecordingPlan,
    start_tick: u64,
    target: RecordTarget,
) -> Result<Vec<PlacedRecording>, RecordLandingError> {
    let track_ids = match target {
        RecordTarget::Track(id) => vec![id],
        // 空集合不能静默成功；多轨集合必须逐条校验，任何一条坏 ⇒ 整批拒绝。
        RecordTarget::Tracks(ids) if ids.is_empty() => {
            return Err(RecordLandingError::NoTargetTrack);
        }
        RecordTarget::Tracks(ids) => ids,
        RecordTarget::NoAudioTrack => return Err(RecordLandingError::NoAudioTrack),
        RecordTarget::NoSelection => return Err(RecordLandingError::NoTargetTrack),
    };
    for track_id in &track_ids {
        let is_audio = project
            .tracks
            .get(track_id)
            .is_some_and(|track| track.kind == TrackKind::Audio);
        if !is_audio || *track_id == project.master_bus_track_id {
            return Err(RecordLandingError::TargetTrack { track: *track_id });
        }
    }
    let duration_ticks = project
        .tempo()
        .ticks_for_frames_from(
            start_tick,
            plan.facts.frames,
            PPQ,
            plan.facts.sample_rate,
            FrameToTickRounding::Ceil,
        )
        .ok_or(RecordLandingError::Ticks {
            bpm: project.bpm,
            sample_rate: plan.facts.sample_rate,
            frames: plan.facts.frames,
        })?;
    let mut placements = Vec::with_capacity(track_ids.len());
    for track_id in track_ids {
        placements.push(PlacedRecording {
            track_id,
            placement: ClipPlacement {
                id: EntityId::new(),
                clip_id: plan.clip.id,
                start_tick,
                duration_ticks,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        });
    }
    Ok(placements)
}

/// 普通落地路径的规划入口：先算摆放，再按**未受 punch 影响**的工程检查重叠。
fn plan_placements(
    project: &YebanProjectV1,
    plan: &RecordingPlan,
    start_tick: u64,
    target: RecordTarget,
) -> Result<Vec<PlacedRecording>, RecordLandingError> {
    let placements = plan_placements_without_overlap_check(project, plan, start_tick, target)?;
    ensure_no_overlap(project, &placements, &std::collections::BTreeSet::new())?;
    Ok(placements)
}

/// ⭐ T-FIX-839：落地前查目标轨的**时间重叠**。
///
/// 区间按半开 `[start, start+duration)` 比较；静音摆放不发声，不算冲突。
/// 现有模型 Op 只能整条移除 / 改长度 / 平移起点，无法把“旧 take 的头部”按任意
/// tick 从素材里裁掉（`SetClipPlacementOffset` 只给 ±100ms 相位偏移，不是内容裁剪）
/// ⇒ **响亮拒绝并列出冲突 id**，⛔ 不静默新增同时段摆放。
///
/// `ignored` 是本批次会先移除的旧摆放（punch 区间内整条覆盖的 take）；
/// 它们不算冲突，否则 punch 替换会被误拒。
fn ensure_no_overlap(
    project: &YebanProjectV1,
    placements: &[PlacedRecording],
    ignored: &std::collections::BTreeSet<EntityId>,
) -> Result<(), RecordLandingError> {
    for placed in placements {
        let track_id = placed.track_id;
        let start_tick = placed.placement.start_tick;
        let end_tick = start_tick.saturating_add(placed.placement.duration_ticks);
        let conflicts: Vec<EntityId> = project
            .tracks
            .get(&track_id)
            .into_iter()
            .flat_map(|track| track.clips.iter())
            .filter(|(id, _)| !ignored.contains(id))
            .filter(|(_, existing)| !existing.muted && existing.duration_ticks > 0)
            .filter(|(_, existing)| {
                let existing_end = existing.start_tick.saturating_add(existing.duration_ticks);
                existing.start_tick < end_tick && start_tick < existing_end
            })
            .map(|(id, _)| *id)
            .collect();
        if !conflicts.is_empty() {
            return Err(RecordLandingError::OverlappingPlacements {
                track: track_id,
                start_tick,
                end_tick,
                conflicts,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 写一段**最小合法**的 16-bit 单声道 WAV（判据自己的夹具 ⇒ ⛔ 不依赖设备）。
    fn write_wav(path: &Path, samples: &[i16]) {
        let data_len = u32::try_from(samples.len() * 2).expect("夹具长度");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&96_000u32.to_le_bytes()); // byte rate
        bytes.extend_from_slice(&2u16.to_le_bytes()); // block align
        bytes.extend_from_slice(&16u16.to_le_bytes()); // bits
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, bytes).expect("写夹具 WAV");
    }

    fn scratch_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-record-landing-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// ⭐ 纯函数的两句话：资产哈希 = 字节哈希；clip 的 `ClipContent::Audio` 指向它。
    #[test]
    fn the_plan_hashes_the_wav_bytes_and_points_the_clip_at_them() {
        let dir = scratch_dir();
        let path = dir.join("take.wav");
        write_wav(&path, &[0, 1_000, -1_000, 32_000]);
        let project = yeban_model::samples::default_project();

        let plan = plan_recording(&path, &project).expect("规划");
        let bytes = std::fs::read(&path).expect("读回 WAV");
        assert_eq!(
            plan.asset,
            AssetHash::of_bytes(&bytes),
            "哈希必须由字节算出"
        );
        assert_eq!(plan.bytes, bytes, "落池的字节必须与磁盘逐字相同");
        assert!(plan.creates_clip(), "空工程里第一次录音必须新建片段");
        let yeban_model::ClipContent::Audio { asset, gain_db, .. } = &plan.clip.content else {
            panic!("录音片段必须是 Audio 内容");
        };
        assert_eq!(*asset, plan.asset, "clip 必须指向同一个 sha256");
        assert_eq!(*gain_db, 0.0, "单位增益");
        assert!(
            plan.facts.frames == 4 && plan.facts.channels == 1,
            "解码事实必须如实：{plan:?}"
        );

        // 幂等：把这条 clip 放进工程再规划一次 ⇒ 空 `ops`，一位都不改。
        let mut with_clip = project;
        with_clip.clip_pool.insert(plan.clip.id, plan.clip.clone());
        let again = plan_recording(&path, &with_clip).expect("二次规划");
        assert!(!again.creates_clip(), "同内容必须幂等命中");
        assert_eq!(again.clip.id, plan.clip.id, "复用同一条片段");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 两条音频轨的夹具工程：`filled_project` 的 Bass ＋ 新加一条音频轨。
    fn two_audio_tracks_project() -> (YebanProjectV1, EntityId, EntityId) {
        let mut project = yeban_model::samples::filled_project();
        let first = audio_track_ids(&project)[0];
        let second = EntityId::new();
        project.tracks.insert(
            second,
            yeban_model::TrackV3 {
                id: second,
                name: "Vox".to_owned(),
                kind: TrackKind::Audio,
                ..yeban_model::TrackV3::default()
            },
        );
        (project, first, second)
    }

    /// ⭐ **T-FIX-239**：待录的音频轨优先于选中的。
    #[test]
    fn armed_audio_track_wins_over_selected() {
        let (project, first, second) = two_audio_tracks_project();
        assert_eq!(
            resolve_record_target(&project, &[second], Some(first)),
            RecordTarget::Track(second),
            "⭐ 待录轨必须赢过选中轨"
        );
    }

    /// ⭐ T-FIX-2005295：多条待录 ⇒ **全部落录**（一条 take 同起点到每一轨），
    /// 不再用选中轨消歧。顺序按工程音频轨键序，保证可复现。
    #[test]
    fn multiple_armed_tracks_land_on_all_tracks() {
        let (project, first, second) = two_audio_tracks_project();
        assert_eq!(
            resolve_record_target(&project, &[second, first], Some(second)),
            RecordTarget::Tracks(vec![first, second]),
            "⭐ 两条待录 ⇒ 两条都要落录，⛔ 不许只挑选中轨"
        );
        assert_eq!(
            resolve_record_target(&project, &[first, second], None),
            RecordTarget::Tracks(vec![first, second]),
            "⭐ 两条待录、没有选中 ⇒ 仍然两条都落录"
        );
    }

    /// ⭐ **T-FIX-239**：没有待录时，选中的音频轨是目标。
    #[test]
    fn selected_audio_track_wins_when_nothing_armed() {
        let (project, first, second) = two_audio_tracks_project();
        assert_eq!(
            resolve_record_target(&project, &[], Some(second)),
            RecordTarget::Track(second),
            "⭐ 选中第二条音频轨 ⇒ 必须落到第二条（⛔ 不是键序第一条）"
        );
        assert_eq!(
            resolve_record_target(&project, &[], Some(first)),
            RecordTarget::Track(first),
            "⭐ 选中第一条 ⇒ 落到第一条"
        );
    }

    /// ⭐ **T-FIX-239**：工程里恰好只有一条音频轨 ⇒ 就是它（没得选 ⇒ 不是"静默猜"）。
    #[test]
    fn single_audio_track_is_the_target_without_any_selection() {
        let project = yeban_model::samples::filled_project();
        let only = audio_track_ids(&project)[0];
        assert_eq!(
            resolve_record_target(&project, &[], None),
            RecordTarget::Track(only),
            "⭐ 单音频轨工程不选不待录 ⇒ 仍落到那条轨"
        );
    }

    /// ⭐ **T-FIX-239**：多条音频轨、既不选也不待录 ⇒ `NoSelection`
    ///（落点方响亮地拒绝，⛔ 不落到第一条）。
    #[test]
    fn multiple_audio_tracks_without_selection_is_no_selection() {
        let (project, _, _) = two_audio_tracks_project();
        assert_eq!(
            resolve_record_target(&project, &[], None),
            RecordTarget::NoSelection,
            "⭐ 两条音频轨、无选择 ⇒ 必须拒绝（⛔ 不许默认第一条）"
        );
    }

    /// ⭐ **T-FIX-239 / T-FIX-331**：工程里没有音频轨 ⇒ `NoAudioTrack`
    ///（落点方在提交前响亮拒绝，见 `RecordLandingError::NoAudioTrack`）。
    #[test]
    fn no_audio_track_is_no_audio_track() {
        let project = yeban_model::samples::default_project();
        assert_eq!(
            resolve_record_target(&project, &[], None),
            RecordTarget::NoAudioTrack,
            "⭐ 只有主总线的工程 ⇒ 没有音频轨"
        );
    }

    /// ⭐ **T-FIX-239**：非音频轨与不存在的 id 一律跳过（⛔ 不摆到 MIDI 轨上假成功）。
    #[test]
    fn non_audio_and_stale_ids_are_skipped() {
        let (project, _, second) = two_audio_tracks_project();
        let midi = project
            .tracks
            .iter()
            .find(|(_, track)| track.kind == TrackKind::Midi)
            .map(|(id, _)| *id)
            .expect("夹具里有一条 MIDI 轨");
        let stale = EntityId::new();
        // 待录里只有 MIDI＋不存在的 id ⇒ 都跳过 ⇒ 没有选择。
        assert_eq!(
            resolve_record_target(&project, &[midi, stale], Some(midi)),
            RecordTarget::NoSelection,
            "⭐ 待录/选中里只有 MIDI 轨与不存在的 id ⇒ 必须拒绝"
        );
        // 待录里 MIDI 在前、音频在后 ⇒ 跳过 MIDI，落到音频轨。
        assert_eq!(
            resolve_record_target(&project, &[midi, second], None),
            RecordTarget::Track(second),
            "⭐ 待录里的 MIDI 轨必须跳过"
        );
        // 选中主总线 ⇒ 不是音频轨 ⇒ 跳过；单条音频轨时仍落到那条音频轨。
        let single = yeban_model::samples::filled_project();
        let only = audio_track_ids(&single)[0];
        assert_eq!(
            resolve_record_target(&single, &[], Some(single.master_bus_track_id)),
            RecordTarget::Track(only),
            "⭐ 主总线永远不是目标"
        );
    }

    /// ⭐ T-FIX-2005295：两轨待录 ⇒ 同一 plan 产两条摆放，起点/素材/clip 完全一致；
    /// 输入延迟补偿再把这个**共同起点**一起前移。
    #[test]
    fn two_tracks_land_synchronously_and_latency_moves_both() {
        let (mut project, first, second) = two_audio_tracks_project();
        project.audio_config.sample_rate = yeban_model::SampleRate::Hz48000;
        project.bpm = 120.0;
        let dir = scratch_dir();
        let path = dir.join("sync-take.wav");
        write_wav(&path, &vec![0i16; 4_800]);
        let plan = plan_recording(&path, &project).expect("规划");
        let placements = plan_placements(
            &project,
            &plan,
            1_200,
            RecordTarget::Tracks(vec![first, second]),
        )
        .expect("两轨都合法");
        assert_eq!(placements.len(), 2, "两条待录轨必须各有一条摆放");
        assert_eq!(
            placements[0].placement.start_tick, placements[1].placement.start_tick,
            "⭐ 多轨同步录音的起点必须一致"
        );
        assert_eq!(
            placements[0].placement.clip_id, placements[1].placement.clip_id,
            "同一 take 的所有摆放共享同一份素材"
        );

        // 120 BPM / 48 kHz：1 200 采样 = 25 ms = 48 tick；起点 1 200 → 1 152。
        let (compensated, applied) =
            compensated_start_tick(&project, 1_200, Some(1_200)).expect("速度合法");
        assert_eq!(applied, 48);
        assert_eq!(compensated, 1_152);
        let shifted = plan_placements(
            &project,
            &plan,
            compensated,
            RecordTarget::Tracks(vec![first, second]),
        )
        .expect("两轨都合法");
        assert_eq!(shifted.len(), 2, "两轨都必须落位");
        assert!(
            shifted
                .iter()
                .all(|placed| placed.placement.start_tick == 1_152)
        );

        // 未测量 ⇒ 不偏移，但调用方会负责响亮提示。
        assert_eq!(
            compensated_start_tick(&project, 1_200, None),
            Some((1_200, 0))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-833：录音落点长度按 `tempo_map` 从起录 tick 起分段积分。
    ///
    /// 120 BPM 起、tick 960 后 240 BPM；起录 tick 0、录 36 000 帧（48 kHz）：
    /// 前 24 000 帧 @120 = 960 tick，后 12 000 帧 @240 = 960 tick ⇒ 1 920 tick。
    /// 旧实现按 120 BPM 一整段算得 1 440 tick ⇒ 本判据红。
    #[test]
    fn recording_duration_walks_the_tempo_map_from_the_start_tick() {
        let mut project = yeban_model::samples::filled_project();
        project.bpm = 120.0;
        project.tempo_map.insert(960, 240.0);
        let track = audio_track_ids(&project)[0];
        let dir = scratch_dir();
        let path = dir.join("tempo-take.wav");
        write_wav(&path, &vec![0i16; 36_000]);
        let plan = plan_recording(&path, &project).expect("规划");
        let placed = plan_placements(&project, &plan, 0, RecordTarget::Track(track))
            .expect("落点必须可计算")
            .into_iter()
            .next()
            .expect("有目标轨 ⇒ 必须摆");
        assert_eq!(
            placed.placement.duration_ticks, 1_920,
            "36 000 帧跨 120→240 必须得 1920 tick，旧常量 BPM 会得 1440"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
