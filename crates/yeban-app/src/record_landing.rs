//! ⭐ **录音落点**：把停录后**已经落盘**的那段 WAV 变成工程里的**真实编辑**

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
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedRecording {
    /// 目标音轨（T-FIX-239：起录时解析的 [`RecordTarget`]——选中的／待录的
    pub track_id: EntityId,
    /// 提交进 `TrackV3::clips` 的那条摆放（`id`／`clip_id`／`start_tick`／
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
    pub placement: Option<PlacedRecording>,
    /// ⭐ T-FIX-2005295：本次落地的全部摆放（单轨时长度 1；多轨同步时按目标轨顺序）。
    pub placements: Vec<PlacedRecording>,
    /// `true` = 本次真的提交了操作（`AddClip` 和／或摆放）；`false` = 一位都没改。
    pub committed: bool,
    /// 提交身份（`None` = 没有提交，即幂等命中）。
    pub commit: Option<EntityId>,
    /// ⭐ T-FIX-2020511：多轨落轨时逐轨被拒的清单（空 = 全部落轨）。
    /// 合法轨照常落，被拒轨在此逐项披露，⛔ 不整批连坐、⛔ 不静默丢。
    pub rejected: Vec<RejectedTrackLanding>,
}

/// ⭐ T-FIX-2020511：多轨录音中一条轨未落轨的逐项披露。
#[derive(Clone, Debug, PartialEq)]
pub struct RejectedTrackLanding {
    /// 被拒的目标轨。
    pub track_id: EntityId,
    /// 目标轨显示名（工程里查不到时为轨身份字符串）。
    pub track_name: String,
    /// 该轨已落盘的 WAV（未进工程，文件仍在磁盘）。
    pub path: PathBuf,
    /// 拒绝原因（对应 [`RecordLandingError`] 的可读文案）。
    pub reason: String,
}

impl RejectedTrackLanding {
    /// 一行逐轨披露：轨名 + 原因 + WAV 路径。
    #[must_use]
    pub fn disclosure(&self) -> String {
        format!(
            "轨「{}」未落轨：{}（WAV 已落盘：{}）",
            self.track_name,
            self.reason,
            self.path.display()
        )
    }
}

/// 逐轨披露拼成一段（GUI 回执与全拒错误共用）。
#[must_use]
pub fn rejected_disclosure(rejected: &[RejectedTrackLanding]) -> String {
    rejected
        .iter()
        .map(RejectedTrackLanding::disclosure)
        .collect::<Vec<_>>()
        .join("；")
}

fn track_name_of(project: &YebanProjectV1, track_id: EntityId) -> String {
    project.tracks.get(&track_id).map_or_else(
        || track_id.to_canonical_string(),
        |track| track.name.clone(),
    )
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
#[derive(Debug)]
pub enum RecordLandingError {
    /// 端口里此刻没有工程（控制面可以关掉工程）。
    NoProject,
    /// 读不到／解不开那段 WAV。
    Plan(AudioImportError),
    /// 停录产物**一帧都没有** ⇒ 既不登记片段、也不摆放（任务单 `#134` 的 §4 第 5 条）。
    EmptyRecording {
        /// 那段 0 帧 WAV 的路径。
        path: PathBuf,
    },
    /// 帧 → tick 换算没有答案（工程 BPM 非有限／≤ 0，或素材采样率为 0）。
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
    NoTargetTrack,
    /// ⭐ 指定的目标轨不存在、不是音频轨、或就是主总线（T-FIX-239）。
    TargetTrack {
        /// 调用方给的那个轨身份。
        track: EntityId,
    },
    /// ⭐ T-FIX-839 / ISS-MWXSGWJN-E4FE32：目标轨在该时间区间已有会发声的摆放。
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
    PunchPartialOverlap {
        /// 只部分重叠、无法裁剪的旧摆放身份。
        conflicts: Vec<EntityId>,
    },
    /// ⭐ T-FIX-840：punch 区间与起录 tick 的换算无解。
    PunchTicks,
    /// 工程内只有 Punch-out，无法确定区间起点。
    PunchMissingIn,
    /// ⭐ T-FIX-2020121（审计 R1883-3 F2）：punch 替换撞上挂 take 组的旧摆放。
    /// 模型对挂组摆放的删除响亮拒绝（`TakeGroupBlocksRemoval`）；落地前预检
    /// 点名挡路的摆放，整批不提交，用户可改 punch 区间避开或换轨再录。
    PunchTakeGroupBlocks {
        /// 目标音轨。
        track: EntityId,
        /// 挂 take 组、挡住 punch 替换的旧摆放身份。
        placement: EntityId,
    },
    /// ⭐ T-FIX-2020121（审计 R1883-3 F3）：落点含冻结轨。冻结轨可以 Arm，
    /// 但向冻结轨加摆放会被模型以 `FrozenTrack` 拒绝并拖垮整批；落地前
    /// 预检点名全部冻结落点轨，整批不提交，先解冻或取消待录再录。
    FrozenTargetTracks {
        /// 落点中已冻结的轨（按落点顺序）。
        tracks: Vec<EntityId>,
    },
    /// ⭐ T-FIX-2005294：要挂 take 的摆放不在工程里（主 take 没落地／已被撤销）。
    /// ⭐ T-FIX-2020511：多轨录音全部轨都被拒 ⇒ 逐轨列明，不给单数泛化提示。
    AllTracksRejected {
        /// 逐轨拒绝清单。
        rejected: Vec<RejectedTrackLanding>,
    },
    /// 目标摆放不在工程里（take 无处可挂）。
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
            Self::PunchTakeGroupBlocks { track, placement } => write!(
                f,
                "punch 区间覆盖的旧摆放 `{}`（轨 `{}`）挂着 take 组，挂组摆放不能被替换删除（应用内无拆组入口）⇒ ⛔ 整次不摆放；改 punch 区间避开它，或换一条轨录",
                placement.to_canonical_string(),
                track.to_canonical_string()
            ),
            Self::FrozenTargetTracks { tracks } => write!(
                f,
                "录音落点含 {} 条已冻结的轨（{}），向冻结轨加摆放会被拒绝 ⇒ ⛔ 整批不摆放；先解冻这些轨（或取消其待录）再录",
                tracks.len(),
                tracks
                    .iter()
                    .map(EntityId::to_canonical_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::AllTracksRejected { rejected } => write!(
                f,
                "录音已落盘但没有进工程（{} 条待录轨全部被拒）：{}",
                rejected.len(),
                rejected_disclosure(rejected)
            ),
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
pub const OVERLAP_REPORT_PREFIX: &str = "录音已落盘但没有进工程（与已有片段重叠）：";

impl RecordLandingError {
    /// 重叠拒绝的用户可见细节（⛔ 不含 WAV 路径、⛔ 不含「没有进工程」前缀）。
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordTarget {
    /// 落到这条音频轨。
    Track(EntityId),
    /// ⭐ T-FIX-2005295：多条音频轨同时待录 ⇒ **一条 take 同起点落到全部这些轨**。
    Tracks(Vec<EntityId>),
    /// 工程里**没有**音频轨 ⇒ 落点方在提交前响亮拒绝
    NoAudioTrack,
    /// 工程里有多条音频轨，但没有一条被选中／待录 ⇒ 响亮地拒绝。
    NoSelection,
}

/// 工程里全部音频轨的身份（`BTreeMap` 键序 ⇒ 身份升序，跨进程确定）。
#[must_use]
pub fn audio_track_ids(project: &YebanProjectV1) -> Vec<EntityId> {
    project
        .tracks
        .iter()
        .filter(|(id, track)| **id != project.master_bus_track_id && track.kind == TrackKind::Audio)
        .map(|(id, _)| *id)
        .collect()
}

/// ⭐ T-FIX-2020121（审计 R1883-3 F1）：工程里保存的待录音频轨集合
/// （`BTreeMap` 键序 ⇒ 身份升序）。GUI 与 TUI 起录共用同一口径：
/// 待录是轨字段、随工程保存，哪个面起录都落全部待录轨，不静默丢轨。
#[must_use]
pub fn armed_track_ids(project: &YebanProjectV1) -> Vec<EntityId> {
    audio_track_ids(project)
        .into_iter()
        .filter(|id| project.tracks.get(id).is_some_and(|track| track.is_armed()))
        .collect()
}

/// ⭐ **纯函数**：从"待录的轨 ＋ 选中的轨"解析出本次录音的目标轨（T-FIX-239）。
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
    // ⛔ 不因工程里只有一条音频轨就自动把录音落上去：必须显式 Arm 或选中
    // 这条轨，否则未准备录音时会静默起录并把 WAV 写进工程（ISS-MXY9YXO6）。
    RecordTarget::NoSelection
}

/// ⭐ T-FIX-2005295：把**输入延迟**从起录 tick 里减掉，返回
#[must_use]
pub fn compensated_start_tick(
    project: &YebanProjectV1,
    raw_tick: u64,
    latency_samples: Option<u32>,
) -> Option<(u64, u64)> {
    let samples = some_or_return!(latency_samples, Some((raw_tick, 0)));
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
pub fn land_recording(
    port: &crate::undo::UndoPort,
    path: &Path,
    now_ms: u64,
) -> Result<RecordedClip, RecordLandingError> {
    land_recording_at(port, path, now_ms, 0, RecordTarget::NoAudioTrack)
}

/// ⭐ T-FIX-840：把 punch 区间应用到这次落地的摆放。
fn apply_punch_interval(
    project: &yeban_model::YebanProjectV1,
    plan: &RecordingPlan,
    placed: &mut PlacedRecording,
) -> Result<Vec<Op>, RecordLandingError> {
    let transport = &project.transport;
    let Some(out_tick) = transport.punch_out_tick else {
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

    let mut ops = Vec::new();
    if let Some(track) = project.tracks.get(&placed.track_id) {
        for (id, old) in track.clips.iter() {
            if !project.placement_is_audible(old) || old.duration_ticks == 0 {
                continue;
            }
            let old_end = old.start_tick.saturating_add(old.duration_ticks);
            if old_end <= in_tick || out_tick <= old.start_tick {
                continue;
            }
            // T-FIX-2020121（审计 R1883-3 F2）：挂 take 组的旧摆放删不掉，
            // 预检点名拒绝，不让整批提交撞模型 TakeGroupBlocksRemoval。
            if project.take_groups.contains_key(id) {
                return Err(RecordLandingError::PunchTakeGroupBlocks {
                    track: placed.track_id,
                    placement: *id,
                });
            }
            // 先移除被 punch 区间覆盖或部分重叠的旧摆放，再按左右残段补回（原子且可撤销）。
            ops.push(Op::RemoveClipPlacement {
                track_id: placed.track_id,
                placement_id: *id,
                previous_placement: *old,
                previous_cue: project.placement_cues.get(id).cloned(),
            });
            // 左残段：[old.start_tick, in_tick)
            if old.start_tick < in_tick {
                let mut left = *old;
                left.id = EntityId::new();
                left.duration_ticks = in_tick - old.start_tick;
                left.fade_out_ticks = None;
                ops.push(Op::AddClipPlacement {
                    track_id: placed.track_id,
                    placement: left,
                });
            }
            // 右残段：[out_tick, old_end)（按 tempo 推算需跳过的源帧数，推进 source_start_samples）
            if old_end > out_tick {
                let skip_old_frames = tempo
                    .frames_between_ticks(old.start_tick, out_tick, PPQ, plan.facts.sample_rate)
                    .ok_or(RecordLandingError::PunchTicks)?;
                let mut right = *old;
                right.id = EntityId::new();
                right.start_tick = out_tick;
                right.duration_ticks = old_end - out_tick;
                let base_src = old.source_start_samples.unwrap_or(0);
                let new_src = base_src.saturating_add(skip_old_frames);
                right.source_start_samples = (new_src > 0).then_some(new_src);
                right.fade_in_ticks = None;
                ops.push(Op::AddClipPlacement {
                    track_id: placed.track_id,
                    placement: right,
                });
            }
        }
    }
    Ok(ops)
}

/// ⭐ T-FIX-2016742：录音资产索引**恰声明一次**。
///
/// `plan_recording` 经 `plan_audio_import`（T-FIX-2015987）已在
/// `plan.ops` 里带一条 `Op::SetAsset`；落点若再按同一旧状态插入
/// 第二条，同批两条 `old_asset: None`，第二条 post-condition 必拒
/// （`SetAsset does not match the document state`），普通录音进不了工程。
/// 故：工程已声明则不动；`ops` 已声明则只把许可改回录音口径
/// （`user-recorded`，帧数/采样率沿用导入实测值）；两者皆无才补插。
fn ensure_recording_asset_op(
    ops: &mut Vec<Op>,
    project: &YebanProjectV1,
    asset: &AssetHash,
    path: &Path,
    byte_len: usize,
) {
    if project.assets.contains_key(asset) {
        ops.retain(|op| !matches!(op, Op::SetAsset { asset_hash, .. } if asset_hash == asset));
        return;
    }
    for op in ops.iter_mut() {
        if let Op::SetAsset {
            asset_hash,
            new_asset,
            ..
        } = op
            && asset_hash == asset
        {
            new_asset.license = "user-recorded".to_owned();
            return;
        }
    }
    ops.insert(
        0,
        Op::SetAsset {
            asset_hash: asset.clone(),
            old_asset: None,
            new_asset: AssetMetadata {
                hash: asset.clone(),
                original_path: path.file_name().map_or_else(
                    || "Media/Audio Files".to_owned(),
                    |name| name.to_string_lossy().into_owned(),
                ),
                byte_len: u64::try_from(byte_len).unwrap_or(u64::MAX),
                media_kind: MediaKind::Audio,
                license: "user-recorded".to_owned(),
                frames: None,
                sample_rate: None,
            },
        },
    );
}

/// ⭐⭐ **停录成功之后的唯一落地函数**（任务单 `#132` 的 L2＋L3，`#134` 补上 L5）。
pub fn land_recording_at(
    port: &crate::undo::UndoPort,
    path: &Path,
    now_ms: u64,
    start_tick: u64,
    target: RecordTarget,
) -> Result<RecordedClip, RecordLandingError> {
    let plan = port
        .with_project(|project| plan_recording(path, project))
        .ok_or(RecordLandingError::NoProject)??;
    land_recording_plan_at(port, plan, now_ms, start_tick, target)
}

/// 用后台线程预计算好的 [`RecordingPlan`] 在 UI 线程做轻量提交（零读盘、零解码、零字节深拷贝）。
pub fn land_recording_plan_at(
    port: &crate::undo::UndoPort,
    plan: RecordingPlan,
    now_ms: u64,
    start_tick: u64,
    target: RecordTarget,
) -> Result<RecordedClip, RecordLandingError> {
    let project = port.try_project().ok_or(RecordLandingError::NoProject)?;
    if plan.facts.frames == 0 {
        return Err(RecordLandingError::EmptyRecording { path: plan.path });
    }
    if target == RecordTarget::NoAudioTrack {
        return Err(RecordLandingError::NoAudioTrack);
    }
    let punch_active = project.transport.punch_out_tick.is_some();
    let planned = plan_placements_without_overlap_check(&project, &plan, start_tick, target)?;
    // ⭐ T-FIX-2020511：多轨逐轨判定——一轨冲突/冻结只拒该轨并逐项披露，
    // 合法轨照常落；单轨保持原有整单错误语义。
    let multi = planned.len() > 1;
    let mut placements: Vec<PlacedRecording> = Vec::new();
    let mut rejected: Vec<RejectedTrackLanding> = Vec::new();
    let mut punch_removals = Vec::new();
    for mut placed in planned {
        let track_id = placed.track_id;
        let frozen = project
            .tracks
            .get(&track_id)
            .is_some_and(|track| track.is_frozen());
        let verdict: Result<Vec<Op>, RecordLandingError> = if frozen {
            Err(RecordLandingError::FrozenTargetTracks {
                tracks: vec![track_id],
            })
        } else if punch_active {
            apply_punch_interval(&project, &plan, &mut placed)
        } else {
            ensure_no_overlap(
                &project,
                std::slice::from_ref(&placed),
                &std::collections::BTreeSet::new(),
            )
            .map(|()| Vec::new())
        };
        match verdict {
            Ok(removals) => {
                punch_removals.extend(removals);
                placements.push(placed);
            }
            Err(error) if multi => rejected.push(RejectedTrackLanding {
                track_id,
                track_name: track_name_of(&project, track_id),
                path: plan.path.clone(),
                reason: error.to_string(),
            }),
            Err(error) => return Err(error),
        }
    }
    if placements.is_empty() {
        return Err(RecordLandingError::AllTracksRejected { rejected });
    }
    let removed: std::collections::BTreeSet<EntityId> = punch_removals
        .iter()
        .filter_map(|op| match op {
            Op::RemoveClipPlacement { placement_id, .. } => Some(*placement_id),
            _ => None,
        })
        .collect();
    ensure_no_overlap(&project, &placements, &removed)?;
    let mut ops = plan.ops.clone();
    ops.extend(punch_removals);
    ensure_recording_asset_op(
        &mut ops,
        &project,
        &plan.asset,
        &plan.path,
        plan.bytes.len(),
    );
    // 多轨同步录音：每条武装轨各自落独立片段身份（避免三轨共享同一条 clip 且同名，
    // 让逐轨编辑/改名/删除不会串到别轨）；第一条沿用 plan.clip，其余克隆新身份。
    let mut per_track_ops: Vec<Op> = Vec::new();
    for (index, placed) in placements.iter_mut().enumerate() {
        let mut placement = placed.placement;
        if index > 0 {
            let mut extra_clip = plan.clip.clone();
            extra_clip.id = EntityId::new();
            let track_name = project
                .tracks
                .get(&placed.track_id)
                .map(|track| track.name.as_str())
                .unwrap_or("Audio");
            extra_clip.name = format!("{} ({track_name})", plan.clip.name);
            placement.clip_id = extra_clip.id;
            placed.placement = placement;
            per_track_ops.push(Op::AddClip { clip: extra_clip });
        }
        per_track_ops.push(Op::AddClipPlacement {
            track_id: placed.track_id,
            placement,
        });
    }
    ops.extend(per_track_ops);
    let commit = if ops.is_empty() {
        None
    } else {
        Some(
            port.commit_ops_with_origin(now_ms, OpOrigin::UserUi, "record audio clip", ops)
                .map_err(|refusal| RecordLandingError::Refused(refusal.to_string()))?,
        )
    };
    let asset_bytes = plan.bytes.len();
    port.insert_asset(plan.asset.clone(), plan.bytes);
    let placement = placements.first().cloned();
    Ok(RecordedClip {
        path: plan.path,
        asset: plan.asset,
        asset_bytes,
        clip_id: plan.clip.id,
        clip_name: plan.clip.name,
        facts: plan.facts,
        placement,
        placements,
        committed: commit.is_some(),
        commit,
        rejected,
    })
}

/// Multi-track recording landing: each armed track gets its OWN distinct
/// `RecordingPlan` (distinct WAV bytes, distinct `AssetHash`, distinct clip &
/// placement) committed in a single atomic undo batch.
#[allow(clippy::too_many_arguments)]
pub fn land_multitrack_recording_plans_at(
    port: &crate::undo::UndoPort,
    track_plans: Vec<(EntityId, RecordingPlan)>,
    now_ms: u64,
    start_tick: u64,
) -> Result<RecordedClip, RecordLandingError> {
    let project = port.try_project().ok_or(RecordLandingError::NoProject)?;
    if track_plans.is_empty() {
        return Err(RecordLandingError::NoAudioTrack);
    }
    let punch_active = project.transport.punch_out_tick.is_some();
    let mut ops: Vec<Op> = Vec::new();
    let mut punch_removals: Vec<Op> = Vec::new();
    let mut placements: Vec<PlacedRecording> = Vec::with_capacity(track_plans.len());
    let mut assets_to_insert: Vec<(AssetHash, Vec<u8>)> = Vec::with_capacity(track_plans.len());
    let mut seen_assets = std::collections::BTreeSet::<AssetHash>::new();
    let mut first_meta: Option<(
        PathBuf,
        AssetHash,
        usize,
        EntityId,
        String,
        AudioImportFacts,
    )> = None;

    // ⭐ T-FIX-2020511：逐轨判定——一轨冲突/冻结/空录只拒该轨并逐项披露，
    // 合法轨照常落，⛔ 不整批连坐。
    let mut rejected: Vec<RejectedTrackLanding> = Vec::new();
    for (track_id, plan) in track_plans {
        let verdict = (|| -> Result<(PlacedRecording, Vec<Op>), RecordLandingError> {
            if plan.facts.frames == 0 {
                return Err(RecordLandingError::EmptyRecording {
                    path: plan.path.clone(),
                });
            }
            let track = project
                .tracks
                .get(&track_id)
                .filter(|track| {
                    track.kind == TrackKind::Audio && track_id != project.master_bus_track_id
                })
                .ok_or(RecordLandingError::TargetTrack { track: track_id })?;
            if track.is_frozen() {
                return Err(RecordLandingError::FrozenTargetTracks {
                    tracks: vec![track_id],
                });
            }
            let mut single = if punch_active {
                plan_placements_without_overlap_check(
                    &project,
                    &plan,
                    start_tick,
                    RecordTarget::Track(track_id),
                )?
            } else {
                plan_placements(&project, &plan, start_tick, RecordTarget::Track(track_id))?
            };
            let Some(mut placed) = single.pop() else {
                return Err(RecordLandingError::NoAudioTrack);
            };
            let removals = apply_punch_interval(&project, &plan, &mut placed)?;
            Ok((placed, removals))
        })();
        let (mut placed, removals) = match verdict {
            Ok(pair) => pair,
            Err(error) => {
                rejected.push(RejectedTrackLanding {
                    track_id,
                    track_name: track_name_of(&project, track_id),
                    path: plan.path.clone(),
                    reason: error.to_string(),
                });
                continue;
            }
        };
        punch_removals.extend(removals);
        if seen_assets.insert(plan.asset.clone()) {
            let mut plan_ops = plan.ops.clone();
            ensure_recording_asset_op(
                &mut plan_ops,
                &project,
                &plan.asset,
                &plan.path,
                plan.bytes.len(),
            );
            // Push asset op if not already queued; always push distinct clip op.
            for op in plan_ops {
                match &op {
                    Op::AddClip { .. } => {}
                    _ => ops.push(op),
                }
            }
            assets_to_insert.push((plan.asset.clone(), plan.bytes));
        }
        let mut clip = plan.clip.clone();
        let track_name = project
            .tracks
            .get(&track_id)
            .map(|track| track.name.as_str())
            .unwrap_or("Audio");
        clip.name = format!("{} ({track_name})", plan.clip.name);
        placed.placement.clip_id = clip.id;
        ops.push(Op::AddClip { clip: clip.clone() });
        ops.push(Op::AddClipPlacement {
            track_id,
            placement: placed.placement,
        });
        if first_meta.is_none() {
            first_meta = Some((
                plan.path,
                plan.asset,
                assets_to_insert.last().map_or(0, |(_, b)| b.len()),
                clip.id,
                clip.name,
                plan.facts,
            ));
        }
        placements.push(placed);
    }

    let removed: std::collections::BTreeSet<EntityId> = punch_removals
        .iter()
        .filter_map(|op| match op {
            Op::RemoveClipPlacement { placement_id, .. } => Some(*placement_id),
            _ => None,
        })
        .collect();
    ensure_no_overlap(&project, &placements, &removed)?;
    let mut final_ops = punch_removals;
    final_ops.extend(ops);
    let commit = if final_ops.is_empty() {
        None
    } else {
        Some(
            port.commit_ops_with_origin(
                now_ms,
                OpOrigin::UserUi,
                "record multitrack audio clips",
                final_ops,
            )
            .map_err(|refusal| RecordLandingError::Refused(refusal.to_string()))?,
        )
    };
    for (hash, bytes) in assets_to_insert {
        port.insert_asset(hash, bytes);
    }
    let Some((path, asset, asset_bytes, clip_id, clip_name, facts)) = first_meta else {
        return Err(RecordLandingError::AllTracksRejected { rejected });
    };
    let placement = placements.first().cloned();
    Ok(RecordedClip {
        path,
        asset,
        asset_bytes,
        clip_id,
        clip_name,
        facts,
        placement,
        placements,
        committed: commit.is_some(),
        commit,
        rejected,
    })
}

/// ⭐ **T-FIX-2005294：把一段循环录制的额外遍挂到已落地的摆放上当 take**。
pub fn land_recording_as_take(
    port: &crate::undo::UndoPort,
    path: &Path,
    now_ms: u64,
    track_id: EntityId,
    placement_id: EntityId,
) -> Result<RecordedClip, RecordLandingError> {
    let mut plan = port
        .with_project(|project| plan_recording(path, project))
        .ok_or(RecordLandingError::NoProject)??;
    let mut bytes_slot = Some(std::mem::take(&mut plan.bytes));
    land_recording_plan_as_take(port, &plan, &mut bytes_slot, now_ms, track_id, placement_id)
}

/// 用后台预计算好的 [`RecordingPlan`] 将额外遍挂到目标摆放上当 take（多轨共享同一份预计算结果，字节只 move 一次）。
pub fn land_recording_plan_as_take(
    port: &crate::undo::UndoPort,
    plan: &RecordingPlan,
    bytes_slot: &mut Option<Vec<u8>>,
    now_ms: u64,
    track_id: EntityId,
    placement_id: EntityId,
) -> Result<RecordedClip, RecordLandingError> {
    let project = port.try_project().ok_or(RecordLandingError::NoProject)?;
    let asset_bytes = bytes_slot
        .as_ref()
        .map_or(plan.bytes.len(), std::vec::Vec::len);
    if plan.facts.frames == 0 {
        return Err(RecordLandingError::EmptyRecording {
            path: plan.path.clone(),
        });
    }
    let track = project
        .tracks
        .get(&track_id)
        .ok_or(RecordLandingError::TargetTrack { track: track_id })?;
    if track.kind != TrackKind::Audio || track_id == project.master_bus_track_id {
        return Err(RecordLandingError::TargetTrack { track: track_id });
    }
    // T-FIX-2020121（审计 R1883-3 F3）：冻结轨挂 take 同样预检点名。
    if track.is_frozen() {
        return Err(RecordLandingError::FrozenTargetTracks {
            tracks: vec![track_id],
        });
    }
    let placement =
        track
            .clips
            .get(&placement_id)
            .ok_or(RecordLandingError::PlacementNotFound {
                track: track_id,
                placement: placement_id,
            })?;
    let placed = PlacedRecording {
        track_id,
        placement: *placement,
    };
    let old_group = project.take_groups.get(&placement_id).cloned();
    if old_group
        .as_ref()
        .is_some_and(|group| group.takes.contains(&plan.clip.id))
    {
        return Ok(RecordedClip {
            path: plan.path.clone(),
            asset: plan.asset.clone(),
            asset_bytes,
            clip_id: plan.clip.id,
            clip_name: plan.clip.name.clone(),
            facts: plan.facts,
            placement: Some(placed.clone()),
            placements: vec![placed],
            committed: false,
            commit: None,
            rejected: Vec::new(),
        });
    }
    let mut takes: Vec<EntityId> = old_group
        .as_ref()
        .map_or_else(|| vec![placement.clip_id], |group| group.takes.clone());
    takes.push(plan.clip.id);
    let new_group = TakeGroup {
        id: placement_id,
        takes,
        active_take: 0,
        comp_regions: old_group
            .as_ref()
            .map_or_else(Vec::new, |group| group.comp_regions.clone()),
    };
    let mut ops = if project.clip_pool.contains_key(&plan.clip.id) {
        Vec::new()
    } else {
        plan.ops.clone()
    };
    ensure_recording_asset_op(&mut ops, &project, &plan.asset, &plan.path, asset_bytes);
    ops.push(Op::SetClipTakes {
        track_id,
        placement_id,
        old_clip_id: placement.clip_id,
        new_clip_id: placement.clip_id,
        old_group,
        new_group: Some(new_group),
    });
    let commit = Some(
        port.commit_ops_with_origin(now_ms, OpOrigin::UserUi, "record audio take", ops)
            .map_err(|refusal| RecordLandingError::Refused(refusal.to_string()))?,
    );
    if let Some(bytes) = bytes_slot.take() {
        port.insert_asset(plan.asset.clone(), bytes);
    }
    Ok(RecordedClip {
        path: plan.path.clone(),
        asset: plan.asset.clone(),
        asset_bytes,
        clip_id: plan.clip.id,
        clip_name: plan.clip.name.clone(),
        facts: plan.facts,
        placement: Some(placed.clone()),
        placements: vec![placed],
        committed: commit.is_some(),
        commit,
        rejected: Vec::new(),
    })
}

/// 摆放的**目的地策略**（任务单 `#134`；T-FIX-239 重写了"哪条轨"与"起点"）。
fn plan_placements_without_overlap_check(
    project: &YebanProjectV1,
    plan: &RecordingPlan,
    start_tick: u64,
    target: RecordTarget,
) -> Result<Vec<PlacedRecording>, RecordLandingError> {
    let track_ids = match target {
        RecordTarget::Track(id) => vec![id],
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
    let inherit_clip_solo = project.any_clip_solo();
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
                solo: inherit_clip_solo,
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
            .filter(|(_, existing)| {
                project.placement_is_audible(existing) && existing.duration_ticks > 0
            })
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
mod set_asset_dedup_tests {
    use super::*;
    use crate::undo::UndoSession;
    use yeban_model::samples::default_project;

    fn sample_wav_bytes() -> Vec<u8> {
        let mut out = Vec::with_capacity(44 + 8);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36u32 + 8).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&48_000u32.to_le_bytes());
        out.extend_from_slice(&(48_000u32 * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&8u32.to_le_bytes());
        out.extend_from_slice(&[0u8; 8]);
        out
    }

    #[test]
    fn land_recording_plan_as_take_strips_stale_set_asset_when_asset_already_exists() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-set-asset-dedup-{}",
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let wav1 = dir.join("take1.wav");
        let wav2 = dir.join("take2.wav");
        let bytes = sample_wav_bytes();
        std::fs::write(&wav1, &bytes).expect("write wav1");
        std::fs::write(&wav2, &bytes).expect("write wav2");

        let mut project = default_project();
        let track_id = EntityId::new();
        project.tracks.insert(
            track_id,
            yeban_model::project::TrackV3 {
                id: track_id,
                name: "Audio 1".to_owned(),
                kind: TrackKind::Audio,
                ..yeban_model::project::TrackV3::default()
            },
        );

        // Plan take 2 against the stale pre-landing snapshot (asset not yet present).
        let stale_plan = plan_recording(&wav2, &project).expect("plan take 2");
        assert!(
            stale_plan.ops.iter().any(|op| matches!(
                op,
                Op::SetAsset { asset_hash, old_asset: None, .. } if asset_hash == &stale_plan.asset
            )),
            "stale plan must contain SetAsset with old_asset: None"
        );

        let session = UndoSession::open("take-test", "tester", project, 1).expect("session");
        let port = crate::undo::UndoPort::new(session);

        // Land take 1 first so `project.assets` now contains the same asset hash.
        let take1 = land_recording_at(&port, &wav1, 2, 0, RecordTarget::Track(track_id))
            .expect("land take 1");
        let placement_id = take1.placement.expect("take 1 placement").placement.id;

        let mut bytes_slot = Some(stale_plan.bytes.clone());
        let landed = land_recording_plan_as_take(
            &port,
            &stale_plan,
            &mut bytes_slot,
            3,
            track_id,
            placement_id,
        )
        .expect("stale SetAsset must be stripped instead of failing precondition");
        assert!(landed.committed);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
