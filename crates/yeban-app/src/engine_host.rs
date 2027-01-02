//! **引擎宿主**：把 `YebanProjectV1` 变成一个真的在跑的 `EngineRuntime` + 一条新的电平队列

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::audition::{self, AuditionBranch};
use crate::record_device::InputMonitorTap;
use yeban_engine::audio_clip::{AudioClipTransformKey, AudioPcm};
use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_engine::cc_state::ControlChangeState;
use yeban_engine::device::{
    BackendErrorCounts, DeviceError, EndpointHealth, EndpointProbe, EngineConfig,
    OutputStreamHandle, ShareMode,
};
use yeban_engine::input_monitor::{
    INPUT_MONITOR_HANDOVER_CAPACITY, INPUT_MONITOR_RETIRE_CAPACITY, InputMonitorControls,
    InputMonitorHandoverConsumer, InputMonitorRetireProducer, InputMonitorRetireQueue,
    InputMonitorStatus, input_monitor_handover_channel, input_monitor_retire_channel,
};
use yeban_engine::insert::strip_source_index;
use yeban_engine::level::db_to_gain;
use yeban_engine::meter::{DEFAULT_METER_CAPACITY, MeterCollector, meter_channel};
use yeban_engine::metronome::MetronomePlan;
use yeban_engine::mixer::{MonitorBus, MonitorControls, PanLaw, SoloMode, centered_pan_gains};
use yeban_engine::param::{
    GateField, MASTER_GAIN_SLOT, MASTER_PAN_LEFT_SLOT, MASTER_PAN_RIGHT_SLOT, PARAM_SLOTS,
    SEND_GAIN_SLOT, SEND_SLOTS, STRIP_OUTPUT_GAIN_SLOT, TRACK_GAIN_SLOT, TRACK_PAN_LEFT_SLOT,
    TRACK_PAN_RIGHT_SLOT, encode_amp_cab_field, encode_clipper_field, encode_comb_field,
    encode_conv_field, encode_crusher_field, encode_deesser_field, encode_delay_field,
    encode_exciter_field, encode_gate_field, encode_limiter_field, encode_midi_cc,
    encode_mod_field, encode_multiband_comp_field, encode_noise_field, encode_reverb_field,
    encode_sample_delay_field, encode_strip_field, encode_tape_field, encode_transient_field,
    encode_vocal_rider_field, encode_vocal_shifter_field,
};
use yeban_engine::ring::{EngineEvent, EventSender, ParamAddress, TransportCommand, event_channel};
use yeban_engine::routing::edge_carries_audio;
use yeban_engine::rt::{EngineRuntime, EngineStats};
use yeban_engine::sfz_instrument::SfzPlan;
#[cfg(feature = "in-process-mcp")]
use yeban_engine::snapshot::FrozenAudio;
use yeban_engine::snapshot::{
    EngineSnapshot, RetireQueue, SnapshotError, SnapshotSlot, clamp_macro_gain_db, retire_channel,
};
use yeban_engine::stats_mirror::EngineStatsMirror;
use yeban_engine::transport::{TransportMirror, TransportReading, TransportState};
use yeban_model::AutomationLane;
use yeban_model::AutomationTarget;
use yeban_model::EntityId;
use yeban_model::project::YebanProjectV1;
use yeban_model::{AssetHash, ClipContent};
use yeban_model::{LaunchQuantization, TimeSignature};
use yeban_render::inserts::{StripField, sanitised_output_gain_db};

use crate::arm_worker::{ArmJob, ArmJobKey, ArmOutcome, ArmWorker, AudioOutcomeMap};
use crate::audio_inject::{
    AudioAssetSource, AudioCacheReadings, AudioClipInjection, AudioClipReport, AudioClipSkip,
    AudioPcmCache, CacheProbe,
};
use crate::sfz_cache::{SfzCacheReadings, SfzPlanCache};
use crate::sfz_load::SfzLoadError;

/// 走带命令等待设备回调确认的上界。
const DEVICE_COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

/// 设备腿轮询确认的间隔（控制线程；不是实时路径）。
const DEVICE_COMMAND_POLL: std::time::Duration = std::time::Duration::from_millis(1);

/// **GUI 走带派发的乐观确认窗口**（L-01 / T-FIX-2012208）。
const GUI_TRANSPORT_CONFIRM_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1_000);

/// ⭐ `T-FIX-240`：环满时留在宿主 pending 队列里的走带事件**上限**（条）。
const PENDING_TRANSPORT_CAP: usize = 64;

/// ⭐ `T-FIX-240`：pending 队列的补写期限。
const PENDING_TRANSPORT_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1_000);

/// ⭐ `T-FIX-240`：控制腿就地为一次发送**腾挪 + 补写**的最大量子数。
const CONTROL_TRANSPORT_RETRY_PUMPS: u64 = 8;

/// 退役队列容量（条）。
const RETIRE_CAPACITY: usize = 32;

/// UI → 引擎事件通道容量（条）。通道必须**在打开设备之前**建立
const EVENT_CAPACITY: usize = 256;

/// 墙钟泵送每跳上限（量子数）。
const WALL_CLOCK_PUMP_MAX_QUANTA_PER_TICK: u64 = 32;

/// 引擎重建失败的原因。
#[derive(Debug)]
pub enum EngineHostError {
    /// 工程无法投影成引擎快照（没有主总线 / 路由图成环 / 模型校验失败）。
    Snapshot(SnapshotError),
    /// 还没有一代引擎（`reload` 从未成功过）⇒ 没有槽可以发布。
    NoEngine,
    /// **设备腿**打开失败（[`EngineHost::open_device`]）：设备不存在 / 采样率不支持 /
    Device(DeviceError),
    /// ⭐ **SFZ 摊平失败**（任务单 `#80`）：某条待摊平项的 SFZ 文件读不到 / 文本非法 /
    Sfz(SfzLoadError),
    /// ⭐ T-FIX-2005304：GUI CLAP 插件装载/激活失败（坏插件**可见**报错）。
    ExternalPlugin(String),
    /// 音频片段弹性变换后台渲染失败（ISS-MY7ONQ4P-4E1EB5；响亮报错，不静默吞）。
    AudioTransform(String),
}

impl core::fmt::Display for EngineHostError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Snapshot(error) => write!(formatter, "引擎快照投影失败: {error}"),
            Self::NoEngine => write!(formatter, "还没有一代引擎 (reload 从未成功过)"),
            Self::Device(error) => write!(formatter, "音频设备打开失败: {error}"),
            Self::Sfz(error) => write!(formatter, "SFZ 摊平失败: {error}"),
            Self::ExternalPlugin(error) => write!(formatter, "插件实时装载失败: {error}"),
            Self::AudioTransform(error) => write!(formatter, "音频片段弹性变换失败: {error}"),
        }
    }
}

impl core::error::Error for EngineHostError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Snapshot(error) => Some(error),
            Self::NoEngine => None,
            Self::Device(error) => Some(error),
            Self::Sfz(error) => Some(error),
            Self::ExternalPlugin(_) => None,
            Self::AudioTransform(_) => None,
        }
    }
}

impl From<SnapshotError> for EngineHostError {
    fn from(value: SnapshotError) -> Self {
        Self::Snapshot(value)
    }
}

impl From<SfzLoadError> for EngineHostError {
    fn from(value: SfzLoadError) -> Self {
        Self::Sfz(value)
    }
}

/// ⭐ **一跳增量发布的结局**（P0-7：解码离开 UI 线程之后的两种结局）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishOutcome {
    /// 快照已发布到槽里；值 = 新快照的修订号（与旧签名前 `Ok(u64)` 的值相同）。
    Published(u64),
    /// 本跳**没有**发布：至少一项解码还在后台线程上。当前快照一位不动，
    Deferred,
}

/// 工程改动的**轻量标记**：这一跳要不要重新发布快照。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditMark {
    /// 活跃分支头（一次提交 ⇒ 新身份）。
    pub head: Option<EntityId>,
    /// 已撤销步数（一次撤销 / 重做 ⇒ 变化）。
    pub undone: usize,
}

/// 一次冻结烘焙装载的读数（T-FIX-2005088，冻结 S2）。
#[derive(Clone, Debug, Default)]
pub struct FrozenBakeReport {
    /// 本次装载的快照版本号。
    pub revision: u64,
    /// 成功烘焙并注入的轨。
    pub baked: Vec<FrozenBakeInjection>,
    /// 跳过的轨（逐字原因；烘焙失败时该轨无 bake、实时回退 live 源）。
    pub skipped: Vec<FrozenBakeSkip>,
    /// 其中命中缓存的条数（未重渲染）。
    pub from_cache: usize,
}

/// 一条成功烘焙的轨。
#[derive(Clone, Debug)]
pub struct FrozenBakeInjection {
    /// 轨身份。
    pub track: EntityId,
    /// 烘焙帧数。
    pub frames: usize,
    /// 烘焙 PCM 的位级摘要（十六进制，与分轨 `masterDigest` 同口径）。
    pub digest: String,
    /// 是否来自缓存（未重渲染）。
    pub from_cache: bool,
}

/// 一条跳过的轨。
#[derive(Clone, Debug)]
pub struct FrozenBakeSkip {
    /// 轨身份。
    pub track: EntityId,
    /// 逐字原因。
    pub reason: String,
}

/// 一条延迟烘焙完成后的 GUI 通知（F3：Deferred 首冻不提前报成功，异步有果再响亮提示）。
#[derive(Clone, Debug)]
pub struct FrozenBakeNotice {
    /// 目标轨。
    pub track: EntityId,
    /// `Some(reason)` = 烘焙跳过/失败；`None` = 烘焙完成。
    pub skipped_reason: Option<String>,
}

impl FrozenBakeReport {
    /// 空报告（没有注入也没有跳过）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.baked.is_empty() && self.skipped.is_empty()
    }

    /// 一行摘要（`[yeban-app] …` 的 eprintln 口径）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "冻结烘焙: revision {} 烘焙 {} 条轨（其中缓存 {} 条）/ 跳过 {} 条",
            self.revision,
            self.baked.len(),
            self.from_cache,
            self.skipped.len()
        )
    }
}

impl EditMark {
    /// 由两个字段构造。
    #[must_use]
    pub const fn new(head: Option<EntityId>, undone: usize) -> Self {
        Self { head, undone }
    }

    /// 从撤销端口的显示态取标记（**唯一**来源；不要另算一份）。
    #[must_use]
    pub fn from_display(display: &crate::undo::UndoDisplay) -> Self {
        Self::new(display.head, display.undone)
    }
}

/// 一次心跳（[`EngineHost::heartbeat`]）的**字面读数**。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeartbeatReadings {
    /// 累计发布次数（`SnapshotSlot::published()`）。
    pub published: u64,
    /// 心跳**之后**写者侧待回收清单的长度（`SnapshotSlot::pending_len()`）。
    pub pending_len: usize,
    /// 累计由 `SnapshotSlot::prune()` 释放的条数。
    pub pruned: u64,
    /// **本次** `prune` 释放的条数。
    pub released: usize,
    /// **本次** `drain` 真的 `Drop` 掉的旧快照条数。
    pub retired: usize,
    /// 心跳**之后**退役队列里还排着几条。
    pub retire_pending: usize,
    /// **本次**监听退役队列排空真的 `Drop` 掉的旧接收端条数（T-FIX-2005449）。
    pub monitor_retired: usize,
    /// **本次**非空排空与**上一次**非空排空之间的量子差（`EngineStats::quanta` 之差）。
    pub retire_drain_interval_quanta: Option<u64>,
    /// 自最近一次非空排空以来走过的量子数。
    pub retire_quanta_since_drain: Option<u64>,
    /// 静止点上的退役对账（宿主读数 vs [`EngineStats`] 退役字段）。
    pub retire_reconciliation: Option<RetireReconciliation>,
}

/// 静止点上的一次退役对账：宿主侧读数 vs 引擎侧 [`EngineStats`] 退役字段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetireReconciliation {
    /// 宿主侧累计已排空的旧快照条数（心跳 + `drain_retired` 一并计数）。
    pub host_drained: u64,
    /// 引擎统计面累计真正出队并 `Drop` 的旧快照条数。
    pub engine_drained: u64,
    /// 宿主精确读到的退役队列余量（静止点上应为 0）。
    pub host_pending: usize,
    /// 引擎镜像的退役队列余量（静止点上应与精确读恒等）。
    pub engine_pending: u64,
}

impl RetireReconciliation {
    /// 两对读数是否同时相等。
    #[must_use]
    pub const fn matched(self) -> bool {
        self.host_drained == self.engine_drained && self.host_pending as u64 == self.engine_pending
    }

    /// 对不上就响亮失败（panic，带两对数与"哪一对不等"）。
    pub fn assert_matched(self) {
        assert!(
            self.matched(),
            "retire reconciliation mismatch: host_drained={} vs engine_drained={}; \
             host_pending={} vs engine_pending={}",
            self.host_drained,
            self.engine_drained,
            self.host_pending,
            self.engine_pending,
        );
    }
}

/// 快照槽的计数读数（[`EngineHost::snapshot_counts`]，没有引擎时是 `None`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotCounts {
    /// 累计发布次数。
    pub published: u64,
    /// 写者侧待回收清单长度。
    pub pending_len: usize,
    /// 累计由 `prune` 释放的条数。
    pub pruned: u64,
    /// 纪元（每次发布 +1）。
    pub epoch: u64,
    /// 当前快照的版本号（`EngineSnapshot::revision`）。
    pub revision: u64,
    /// 退役队列里排着几条。
    pub retire_pending: usize,
    /// 累计真的 `Drop` 掉的旧快照条数。
    pub retire_dropped: u64,
}

/// 一次引擎重建的**读数**（判据与 `ui/reload_engine` 的回执都用它）。
#[derive(Debug)]
pub struct EngineRebuild {
    /// 第几代引擎（1 起，单调递增）。
    pub generation: u64,
    /// 快照的模型层版本号（`EngineSnapshot::from_project` 的 `revision`）。
    pub revision: u64,
    /// 快照里的节点数（含主总线）。
    pub tracks: usize,
    /// 本代引擎预分配的轨道槽数（按工程轨数动态，可由 `YEBAN_TRACK_SLOTS` 覆盖）。
    pub track_slots: usize,
    /// 因轨道槽耗尽而未获槽位的轨道次数（正常应为 0；非 0 已响亮记录）。
    pub track_drops: u64,
    /// 本次真的推了多少个量子。
    pub quanta: u64,
    /// 引擎累计的批量发布次数（**结构性契约**：应等于 `quanta`）。
    pub meter_bulk_publishes: u64,
    /// 引擎累计发布的电平帧数（应等于 `quanta × (非母线轨数 + 1)`）。
    pub meter_frames: u64,
    /// 容量耗尽导致未计量/被淘汰的次数（应为 0）。
    pub meter_capacity_drops: u64,
    /// 重建之后引擎上报的**走带读数**。
    pub transport: TransportReading,
    /// 新引擎的电平队列**消费端** —— UI 线程必须采纳它（[`crate::meters::MeterRuntime::adopt`]）。
    pub collector: MeterCollector,
}

impl EngineRebuild {
    /// 非母线轨数（发布帧数的分母；快照里含主总线）。
    #[must_use]
    pub const fn non_bus_tracks(&self) -> usize {
        self.tracks.saturating_sub(1)
    }
}

/// 一次**设备腿打开**的读数（[`EngineHost::open_device`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceOpening {
    /// 设备的显示名（`device::OutputStreamHandle::device_name()` 直读）。
    pub device_name: String,
    /// 通道数（协商结果）。
    pub channels: u16,
    /// 采样率（Hz，协商结果）：**设备流**真正跑的率。
    pub sample_rate: u32,
    /// ⭐ **工程采样率**（Hz）（T-FIX-72）：与 `sample_rate` 不同 ⇒ 实时通路
    pub source_rate: u32,
    /// **实际**共享模式：当前实现恒为 [`ShareMode::Shared`]（独占不可用，见模块文档缺口 ②）。
    pub share_mode: ShareMode,
    /// 请求的每回调帧数是否被后端接受为 `BufferSize::Fixed`。
    pub fixed_block_accepted: bool,
    /// 请求的每回调帧数（`EngineConfig::block_frames`）。
    pub block_frames: u32,
    /// 把新运行时**带到当前走带位置**所推的量子数（交设备之前，控制面自己推的）。
    pub carryover_quanta: u64,
    /// 交接时引擎上报的走带位置（960 PPQ tick）—— 设备腿的起点。
    pub carryover_position_ticks: u64,
    /// 交接时引擎上报的走带状态（`Playing` ⇒ 已入队一条 `Play`，由设备回调生效）。
    pub carryover_state: TransportState,
    /// 本次打开的协商 trace（`device::negotiate_traced` 的逐步记录，
    pub negotiation_trace: Vec<String>,
}

impl DeviceOpening {
    /// 设备腿接通后打给终端的一行（装配点与运行期换工程共用同一份格式）。
    #[must_use]
    pub fn status_line(&self) -> String {
        format!(
            "音频设备: `{}` · {} Hz{} / {} ch · 请求每回调 {} 帧 (后端接受 Fixed = {}) · \
             共享模式 {:?} · 交接量子 {} @ tick {} ({:?}) · **真实时钟驱动音频线程**",
            self.device_name,
            self.sample_rate,
            if self.source_rate != self.sample_rate {
                format!(
                    " · 采样率转换: 工程 {} Hz → 设备 {} Hz",
                    self.source_rate, self.sample_rate
                )
            } else {
                String::new()
            },
            self.channels,
            self.block_frames,
            self.fixed_block_accepted,
            self.share_mode,
            self.carryover_quanta,
            self.carryover_position_ticks,
            self.carryover_state,
        )
    }
}

/// **一代引擎的四个端点 + 渲染驱动**（[`EngineHost::reload`] 与
struct FreshRuntime {
    /// ⭐ **装箱**：`size_of::<EngineRuntime>()` 本机 = `58752 B`（⭐ `#107` 后曾为 `180144 B`，前 `180000 B`）。按值持有 ⇒ `fresh_runtime`
    runtime: Box<EngineRuntime>,
    retire: RetireQueue,
    events: EventSender,
    mirror: std::sync::Arc<TransportMirror>,
    /// ⭐ **stage 25**：`EngineStats` 的跨线程只读镜像（与运行时里那一份是**同一个**
    stats_mirror: std::sync::Arc<EngineStatsMirror>,
    collector: MeterCollector,
}

/// 声部池的轨道槽数：按工程实际轨道数 + 固定余量动态决定；`YEBAN_TRACK_SLOTS` 显式覆盖。
fn track_slots_for_project(track_count: usize) -> usize {
    let fallback = yeban_engine::synth::track_slots_for_track_count(track_count);
    let raw = ok_or_return!(std::env::var("YEBAN_TRACK_SLOTS"), fallback);
    match raw.trim().parse::<usize>() {
        Ok(slots) => {
            let clamped = slots.clamp(
                yeban_engine::synth::MIN_TRACK_SLOTS,
                yeban_engine::synth::MAX_TRACK_SLOTS,
            );
            if clamped != slots {
                crate::etr!(
                    "YEBAN_TRACK_SLOTS=`{}` 超出范围 {}..={} ⇒ 钳到 {}",
                    slots,
                    yeban_engine::synth::MIN_TRACK_SLOTS,
                    yeban_engine::synth::MAX_TRACK_SLOTS,
                    clamped
                );
            }
            clamped
        }
        Err(error) => {
            crate::etr!(
                "YEBAN_TRACK_SLOTS=`{}` 不是合法槽位数（{}）⇒ 退回按轨数动态 {}",
                raw,
                error,
                fallback
            );
            fallback
        }
    }
}

/// 用**当前快照槽**造一套全新端点（[`EngineRuntime::new_boxed`] 要求全部通道在开设备之前建立）。
fn fresh_runtime(slot: &std::sync::Arc<SnapshotSlot>, track_count: usize) -> FreshRuntime {
    let (retire_producer, retire) = retire_channel(RETIRE_CAPACITY);
    let (events, event_receiver) = event_channel(EVENT_CAPACITY);
    let (publisher, collector) = meter_channel(DEFAULT_METER_CAPACITY);
    let runtime = EngineRuntime::new_boxed_with_track_slots(
        slot,
        retire_producer,
        event_receiver,
        publisher,
        track_slots_for_project(track_count),
    );
    let mirror = std::sync::Arc::clone(runtime.transport_mirror());
    let stats_mirror = runtime.stats_mirror();
    FreshRuntime {
        runtime,
        retire,
        events,
        mirror,
        stats_mirror,
        collector,
    }
}

/// ⭐ **stage 25**：[`EngineHost::performance_ledger`] 返回的那一行读数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerformanceLedger {
    /// 这一代引擎处理过的量子数（"有没有真的跑起来"的唯一见证）。
    pub quanta: u64,
    /// ⭐ stage 18：**分声道**（左右各乘各的增益、不下混）渲染过的帧数。
    pub stereo_track_frames: u64,
    /// ⭐ stage 20：**处理型总线**插入链跑过的帧数（与 `insert_strip_frames` 不同口径）。
    pub bus_insert_frames: u64,
    /// 通道条插入链跑过的帧数。
    pub insert_strip_frames: u64,
    /// PDC 真的**挪动**过的帧数（"补偿到底有没有生效"的见证）。
    pub pdc_alignment_frames: u32,
    /// ⭐ stage 21：`chain_compensation` 里最大的一个补偿量（帧）。
    pub pdc_chain_compensation_max: u32,
    /// 补偿量 **> 0** 的节点数。
    pub pdc_compensated_nodes: usize,
    /// ⭐ **stage 26**：**逐边**补偿里最大的一个补偿量（帧）。
    pub pdc_edge_compensation_max: u32,
    /// 节点补偿池槽位用尽而未能武装的节点数（累计；正常恒为 0）。
    pub pdc_unarmed_nodes: u64,
    /// 节点补偿被延迟线容量钳掉的帧数（累计；正常恒为 0）。
    pub pdc_clamped_frames: u64,
    /// 逐边补偿池槽位用尽而未能武装的边数（累计；正常恒为 0）。
    pub pdc_edge_unarmed_edges: u64,
    /// 逐边补偿被延迟线容量钳掉的帧数（累计；正常恒为 0）。
    pub pdc_edge_clamped_frames: u64,
    /// 逐件（lane）PDC 池槽位用尽而未能武装的组数（含余量源；累计；正常恒为 0）。
    pub lane_pdc_unarmed_groups: u64,
    /// 逐件（lane）PDC 被单槽容量钳掉的补齐帧数（累计；正常恒为 0）。
    pub lane_pdc_clamped_frames: u64,
    /// 这份读数从哪来（设备腿只能读镜像）。
    pub source: LedgerSource,
}

/// 性能台账的**读数来源**。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedgerSource {
    /// 控制驱动：`EngineRuntime` 在宿主手里，读同线程的 `stats()`。
    Runtime,
    /// 设备腿：运行时在 cpal 回调线程上，读 `EngineStatsMirror`（引擎每量子发布）。
    Mirror,
}

/// 一次走带动作的**记录**（走带接线判据的注入点）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportActionRecord {
    /// 发出的命令（`Stop`/`Pause` 会展开成一条记录；`stop_and_rewind` 是两条）。
    pub command: TransportCommand,
    /// 命令**应用之后**引擎上报的状态。
    pub state_after: TransportState,
    /// 命令应用之后引擎上报的位置（960 PPQ tick）。
    pub position_ticks_after: u64,
    /// 为了让命令在量子边界生效而推进的量子数（0 = 没有推进）。
    pub quanta_pumped: u64,
}

/// **实时引擎不执行的自动化泳道**（按目标分类的读数；任务单 `#259`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnappliedAutomationLanes {
    /// 开着的 `SendGain` 泳道数**且它的边在实时侧没有落点**。
    pub send_gain: u64,
    /// 开着的 `DeviceParam` 泳道数**且它在实时侧没有落点**。
    pub device_param: u64,
    /// 开着的 `Macro` 泳道数（实时与离线**都**没有落点）。
    pub macro_lanes: u64,
    /// ⭐ `#341`：开着的 `MidiCc` 泳道数。
    pub midi_cc: u64,
}

impl UnappliedAutomationLanes {
    /// 总数 = 实时引擎不执行的泳道条数。
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.send_gain
            .saturating_add(self.device_param)
            .saturating_add(self.macro_lanes)
            .saturating_add(self.midi_cc)
    }

    /// 一条都没有（实时引擎能执行本工程里的**全部**自动化泳道）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.total() == 0
    }
}

/// 一条 `SendGain` 泳道的边在**实时侧有没有落点**（任务单 `#261`）。
fn send_gain_lands(project: &YebanProjectV1, edge_id: EntityId) -> bool {
    project
        .routing_graph
        .edges
        .get(&edge_id)
        .is_some_and(|edge| {
            edge_carries_audio(edge, project.master_bus_track_id, |node| {
                project.tracks.contains_key(&node)
            })
        })
}

/// 解析任意内置效果器参数在实时引擎中的槽位号（`None` = 实时侧暂无执行落点）。
#[must_use]
fn realtime_device_param_slot(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: usize,
) -> Option<u16> {
    let track = project.tracks.get(&track_id)?;
    let device = track.devices.get(slot_index)?;
    if device.bypassed || device.kind != yeban_model::DeviceKind::InternalEffect {
        return None;
    }
    let name = device.params.get(param_index)?.name.as_str();
    if strip_source_index(&track.devices) == Some(slot_index)
        && let Some(field) = StripField::from_name(name)
    {
        return Some(encode_strip_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::ReverbField::from_name(name) {
        return Some(encode_reverb_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::ConvolutionField::from_name(name) {
        return Some(encode_conv_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::DelayField::from_name(name) {
        return encode_delay_field(field);
    }
    if let Some((_, field)) = yeban_dsp::device_param::ModulationField::from_name(name) {
        return Some(encode_mod_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::SampleDelayField::from_name(name) {
        return Some(encode_sample_delay_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::TapeField::from_name(name) {
        return Some(encode_tape_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::ClipperField::from_name(name) {
        return Some(encode_clipper_field(field));
    }
    if let Some(field) = GateField::from_name(name) {
        return Some(encode_gate_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::AmpCabField::from_name(name) {
        return Some(encode_amp_cab_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::MultibandCompField::from_name(name) {
        return Some(encode_multiband_comp_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::DeEsserField::from_name(name) {
        return Some(encode_deesser_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::VocalRiderField::from_name(name) {
        return encode_vocal_rider_field(field);
    }
    if let Some(field) = yeban_dsp::device_param::VocalShifterField::from_name(name) {
        return Some(encode_vocal_shifter_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::ExciterField::from_name(name) {
        return Some(encode_exciter_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::LimiterField::from_name(name) {
        return encode_limiter_field(field);
    }
    if let Some(field) = yeban_dsp::device_param::TransientField::from_name(name) {
        return Some(encode_transient_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::CrusherField::from_name(name) {
        return Some(encode_crusher_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::NoiseField::from_name(name) {
        return Some(encode_noise_field(field));
    }
    if let Some(field) = yeban_dsp::device_param::CombField::from_name(name) {
        return Some(encode_comb_field(field));
    }
    None
}

/// ⭐ 设备参数在实时侧有没有落点（采样与未落地诊断共用）。
/// 解析外置 VST3/CLAP 插件参数在实时侧的转发目标：`(device_id, param_id, is_clap)`。
#[must_use]
fn realtime_external_plugin_param(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: usize,
) -> Option<(EntityId, u32, bool)> {
    let track = project.tracks.get(&track_id)?;
    let device = track.devices.get(slot_index)?;
    if device.bypassed
        || !matches!(
            device.kind,
            yeban_model::DeviceKind::ExternalEffect | yeban_model::DeviceKind::ExternalInstrument
        )
    {
        return None;
    }
    let param_id = device.params.get(param_index)?.param_id?;
    let is_clap = device.plugin.as_ref().is_some_and(|binding| {
        std::path::Path::new(&binding.path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("clap"))
    });
    Some((device.id, param_id, is_clap))
}

fn device_param_lands_in_realtime(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: usize,
) -> bool {
    realtime_device_param_slot(project, track_id, slot_index, param_index).is_some()
        || realtime_external_plugin_param(project, track_id, slot_index, param_index).is_some()
}

/// 预编译的实时自动化目标类型（避免 60Hz 心跳重复查轨/判槽/算静态增益）。
enum RealtimeAutomationKind {
    Volume {
        track_id: EntityId,
        slot: u16,
        static_gain: f32,
    },
    Pan {
        track_id: EntityId,
        left_slot: u16,
        right_slot: u16,
        pan_law: PanLaw,
    },
    SendGain {
        edge_id: EntityId,
    },
    StripOutputGain {
        track_id: EntityId,
    },
    DeviceParam {
        track_id: EntityId,
        slot: u16,
    },
    MidiCc {
        track_id: EntityId,
        cc: u8,
    },
    ExternalPluginParam {
        device_id: EntityId,
        param_id: u32,
        is_clap: bool,
    },
}

/// 预编译的单条实时自动化目标：本泳道（若有）＋ 宏级联（若有）。
struct CompiledRealtimeTarget {
    kind: RealtimeAutomationKind,
    lane: Option<yeban_model::CompiledAutomationLane>,
    static_value: Option<f32>,
    cascade: Option<yeban_render::automation::MacroCascade>,
    last_external_value: Option<f32>,
}

impl CompiledRealtimeTarget {
    fn new(
        project: &YebanProjectV1,
        target: &AutomationTarget,
        kind: RealtimeAutomationKind,
        cascades: &mut BTreeMap<AutomationTarget, yeban_render::automation::MacroCascade>,
    ) -> Option<Self> {
        let lane = if target.validate_against(project).is_ok() {
            project
                .automation_lane(target)
                .filter(|lane| lane.read_enabled && !lane.points.is_empty())
                .map(yeban_model::CompiledAutomationLane::from_lane)
        } else {
            None
        };
        let cascade = cascades.remove(target).filter(|c| c.has_sources());
        if lane.is_none() && cascade.is_none() {
            return None;
        }
        let static_value = if lane.is_none() {
            target.static_value(project).ok().filter(|v| v.is_finite())
        } else {
            None
        };
        if lane.is_none() && static_value.is_none() {
            return None;
        }
        Some(Self {
            kind,
            lane,
            static_value,
            cascade,
            last_external_value: None,
        })
    }

    fn value_at(&mut self, tick: u64) -> (Option<f32>, bool) {
        let lane_value = self
            .lane
            .as_mut()
            .and_then(|lane| lane.value_at(tick))
            .filter(|v| v.is_finite());
        let (offset, has_cascade) = match self.cascade.as_mut() {
            Some(cascade) => (cascade.offset_at(tick), true),
            None => (0.0, false),
        };
        let value = match lane_value {
            Some(value) => Some(value + offset),
            None if has_cascade => self.static_value.map(|s| s + offset),
            None => None,
        };
        (value.filter(|v| v.is_finite()), has_cascade)
    }
}

/// 工程变更时一次性预编译的实时自动化计划（60Hz 心跳零分配、O(活跃目标数) 步进）。
struct RealtimeAutomationPlan {
    targets: Vec<CompiledRealtimeTarget>,
    /// 所有 `read_enabled` 非空泳道的预编译游标（供 60Hz 光标标签与混音台推子镜像 O(1) 均摊查询）。
    compiled_lanes: BTreeMap<AutomationTarget, yeban_model::CompiledAutomationLane>,
    /// 仅包含拥有 `TrackVolume` 预编译泳道的轨道 `canonical_id -> EntityId`，避免 60Hz 推子镜像逐轨解析 ULID。
    volume_track_ids: BTreeMap<String, EntityId>,
    /// Tracks with `TrackPan` compiled lanes (`canonical_id -> EntityId`).
    pan_track_ids: BTreeMap<String, EntityId>,
    /// Active `DeviceParam` targets for 60Hz device-card playback follow.
    has_device_param_lanes: bool,
    unapplied: UnappliedAutomationLanes,
    batch: Vec<EngineEvent>,
}

impl RealtimeAutomationPlan {
    fn compile(project: &YebanProjectV1, batch_capacity: usize) -> Self {
        let unapplied = unapplied_automation_lanes(project);
        let mut cascades = yeban_render::automation::MacroCascade::index_for_project(project);
        let pan_law = PanLaw::from_model(project.audio_config.pan_law);
        let mut compiled_lanes = BTreeMap::new();
        let mut volume_track_ids = BTreeMap::new();
        let mut pan_track_ids = BTreeMap::new();
        let mut has_device_param_lanes = false;
        for track in project.tracks.values() {
            for (target, lane) in &track.automation_lanes {
                if lane.read_enabled
                    && !lane.points.is_empty()
                    && target.validate_against(project).is_ok()
                {
                    compiled_lanes.insert(
                        *target,
                        yeban_model::CompiledAutomationLane::from_lane(lane),
                    );
                    match *target {
                        AutomationTarget::TrackVolume { track_id } => {
                            volume_track_ids.insert(track_id.to_canonical_string(), track_id);
                        }
                        AutomationTarget::TrackPan { track_id } => {
                            pan_track_ids.insert(track_id.to_canonical_string(), track_id);
                        }
                        AutomationTarget::DeviceParam { .. } => {
                            has_device_param_lanes = true;
                        }
                        _ => {}
                    }
                }
            }
        }
        let mut targets = Vec::new();
        for track in project.tracks.values() {
            let is_master = track.id == project.master_bus_track_id;
            let volume_target = AutomationTarget::TrackVolume { track_id: track.id };
            if let Some(compiled) = CompiledRealtimeTarget::new(
                project,
                &volume_target,
                RealtimeAutomationKind::Volume {
                    track_id: track.id,
                    slot: if is_master {
                        MASTER_GAIN_SLOT
                    } else {
                        TRACK_GAIN_SLOT
                    },
                    static_gain: db_to_gain(track.volume_db),
                },
                &mut cascades,
            ) {
                targets.push(compiled);
            }

            let pan_target = AutomationTarget::TrackPan { track_id: track.id };
            let (left_slot, right_slot) = if is_master {
                (MASTER_PAN_LEFT_SLOT, MASTER_PAN_RIGHT_SLOT)
            } else {
                (TRACK_PAN_LEFT_SLOT, TRACK_PAN_RIGHT_SLOT)
            };
            if let Some(compiled) = CompiledRealtimeTarget::new(
                project,
                &pan_target,
                RealtimeAutomationKind::Pan {
                    track_id: track.id,
                    left_slot,
                    right_slot,
                    pan_law,
                },
                &mut cascades,
            ) {
                targets.push(compiled);
            }

            for lane in track.automation_lanes.values() {
                let AutomationTarget::SendGain { edge_id, .. } = lane.target else {
                    continue;
                };
                if !lane.read_enabled || !send_gain_lands(project, edge_id) {
                    continue;
                }
                if let Some(compiled) = CompiledRealtimeTarget::new(
                    project,
                    &lane.target,
                    RealtimeAutomationKind::SendGain { edge_id },
                    &mut cascades,
                ) {
                    targets.push(compiled);
                }
            }

            for lane in track.automation_lanes.values() {
                if !lane.read_enabled {
                    continue;
                }
                match lane.target {
                    AutomationTarget::DeviceParam {
                        track_id: lane_track,
                        slot_index,
                        param_index,
                    } => {
                        let kind = if let Some(slot) =
                            realtime_device_param_slot(project, lane_track, slot_index, param_index)
                        {
                            if slot == STRIP_OUTPUT_GAIN_SLOT {
                                RealtimeAutomationKind::StripOutputGain {
                                    track_id: lane_track,
                                }
                            } else {
                                RealtimeAutomationKind::DeviceParam {
                                    track_id: lane_track,
                                    slot,
                                }
                            }
                        } else if let Some((device_id, param_id, is_clap)) =
                            realtime_external_plugin_param(
                                project,
                                lane_track,
                                slot_index,
                                param_index,
                            )
                        {
                            RealtimeAutomationKind::ExternalPluginParam {
                                device_id,
                                param_id,
                                is_clap,
                            }
                        } else {
                            continue;
                        };
                        if let Some(compiled) =
                            CompiledRealtimeTarget::new(project, &lane.target, kind, &mut cascades)
                        {
                            targets.push(compiled);
                        }
                    }
                    AutomationTarget::MidiCc {
                        track_id: lane_track,
                        controller,
                        ..
                    } => {
                        if let Some(compiled) = CompiledRealtimeTarget::new(
                            project,
                            &lane.target,
                            RealtimeAutomationKind::MidiCc {
                                track_id: lane_track,
                                cc: controller,
                            },
                            &mut cascades,
                        ) {
                            targets.push(compiled);
                        }
                    }
                    _ => {}
                }
            }
        }

        // 仅被 Macro 级联映射、没有显式目标泳道的 SendGain / DeviceParam 目标
        let extra_targets: Vec<AutomationTarget> = cascades.keys().copied().collect();
        for target in extra_targets {
            if project.automation_lane(&target).is_some() {
                continue;
            }
            match target {
                AutomationTarget::SendGain { edge_id, .. } => {
                    if !send_gain_lands(project, edge_id) {
                        continue;
                    }
                    if let Some(compiled) = CompiledRealtimeTarget::new(
                        project,
                        &target,
                        RealtimeAutomationKind::SendGain { edge_id },
                        &mut cascades,
                    ) {
                        targets.push(compiled);
                    }
                }
                AutomationTarget::DeviceParam {
                    track_id,
                    slot_index,
                    param_index,
                } => {
                    let kind = if let Some(slot) =
                        realtime_device_param_slot(project, track_id, slot_index, param_index)
                    {
                        if slot == STRIP_OUTPUT_GAIN_SLOT {
                            RealtimeAutomationKind::StripOutputGain { track_id }
                        } else {
                            RealtimeAutomationKind::DeviceParam { track_id, slot }
                        }
                    } else if let Some((device_id, param_id, is_clap)) =
                        realtime_external_plugin_param(project, track_id, slot_index, param_index)
                    {
                        RealtimeAutomationKind::ExternalPluginParam {
                            device_id,
                            param_id,
                            is_clap,
                        }
                    } else {
                        continue;
                    };
                    if let Some(compiled) =
                        CompiledRealtimeTarget::new(project, &target, kind, &mut cascades)
                    {
                        targets.push(compiled);
                    }
                }
                AutomationTarget::MidiCc {
                    track_id,
                    controller,
                    ..
                } => {
                    if let Some(compiled) = CompiledRealtimeTarget::new(
                        project,
                        &target,
                        RealtimeAutomationKind::MidiCc {
                            track_id,
                            cc: controller,
                        },
                        &mut cascades,
                    ) {
                        targets.push(compiled);
                    }
                }
                _ => {}
            }
        }

        Self {
            targets,
            compiled_lanes,
            volume_track_ids,
            pan_track_ids,
            has_device_param_lanes,
            unapplied,
            batch: vec![EngineEvent::Idle; batch_capacity],
        }
    }

    fn sample(&mut self, tick: u64) -> (usize, u64) {
        let batch_capacity = self.batch.len();
        let mut len = 0usize;
        let mut dropped = 0u64;
        for target in &mut self.targets {
            let (Some(raw), has_cascade) = target.value_at(tick) else {
                continue;
            };
            match target.kind {
                RealtimeAutomationKind::Volume {
                    track_id,
                    slot,
                    static_gain,
                } => {
                    let gain = if static_gain.is_finite() && static_gain > 0.0 {
                        db_to_gain(raw) / static_gain
                    } else {
                        db_to_gain(raw)
                    };
                    if !gain.is_finite() || gain < 0.0 || len == batch_capacity {
                        dropped += 1;
                    } else {
                        self.batch[len] = EngineEvent::SetParam {
                            target: ParamAddress::new(track_id, slot),
                            value: gain,
                        };
                        len += 1;
                    }
                }
                RealtimeAutomationKind::Pan {
                    track_id,
                    left_slot,
                    right_slot,
                    pan_law,
                } => {
                    let pan = if has_cascade {
                        raw.clamp(-1.0, 1.0)
                    } else {
                        raw
                    };
                    let (left, right) = centered_pan_gains(pan, pan_law);
                    for (slot, value) in [(left_slot, left.max(0.0)), (right_slot, right.max(0.0))]
                    {
                        if !value.is_finite() || len == batch_capacity {
                            dropped += 1;
                            continue;
                        }
                        self.batch[len] = EngineEvent::SetParam {
                            target: ParamAddress::new(track_id, slot),
                            value,
                        };
                        len += 1;
                    }
                }
                RealtimeAutomationKind::SendGain { edge_id } => {
                    // 与离线快照共用同一夹取域（-96..+12 dB），
                    // 宏映射覆盖时实时不得比离线更响或更静。
                    let value = db_to_gain(clamp_macro_gain_db(raw));
                    if !value.is_finite() || value < 0.0 || len == batch_capacity {
                        dropped += 1;
                        continue;
                    }
                    self.batch[len] = EngineEvent::SetParam {
                        target: ParamAddress::new(edge_id, SEND_GAIN_SLOT),
                        value,
                    };
                    len += 1;
                }
                RealtimeAutomationKind::StripOutputGain { track_id } => {
                    let value = db_to_gain(sanitised_output_gain_db(raw));
                    if !value.is_finite() || value < 0.0 || len == batch_capacity {
                        dropped += 1;
                        continue;
                    }
                    self.batch[len] = EngineEvent::SetParam {
                        target: ParamAddress::new(track_id, STRIP_OUTPUT_GAIN_SLOT),
                        value,
                    };
                    len += 1;
                }
                RealtimeAutomationKind::DeviceParam { track_id, slot } => {
                    if !raw.is_finite() || len == batch_capacity {
                        dropped += 1;
                        continue;
                    }
                    self.batch[len] = EngineEvent::SetParam {
                        target: ParamAddress::new(track_id, slot),
                        value: raw,
                    };
                    len += 1;
                }
                RealtimeAutomationKind::MidiCc { track_id, cc } => {
                    if !raw.is_finite() || len == batch_capacity {
                        dropped += 1;
                        continue;
                    }
                    self.batch[len] = EngineEvent::SetParam {
                        target: ParamAddress::new(track_id, encode_midi_cc(cc)),
                        value: raw.clamp(0.0, 127.0),
                    };
                    len += 1;
                }
                RealtimeAutomationKind::ExternalPluginParam {
                    device_id,
                    param_id,
                    is_clap,
                } => {
                    if !raw.is_finite() {
                        dropped += 1;
                        continue;
                    }
                    let norm = raw.clamp(0.0, 1.0);
                    if target.last_external_value.map(f32::to_bits) == Some(norm.to_bits()) {
                        continue;
                    }
                    target.last_external_value = Some(norm);
                    let ok = if is_clap {
                        crate::clap_live::set_live_clap_effect_param(
                            device_id,
                            param_id,
                            f64::from(norm),
                        )
                    } else {
                        crate::vst3_live::set_live_vst3_effect_param(
                            device_id,
                            param_id,
                            f64::from(norm),
                        )
                    };
                    if !ok {
                        dropped += 1;
                    }
                }
            }
        }
        (len, dropped)
    }
}

/// 递归判定 `Macro` 映射链是否在实时路径里至少落到一个可执行目标（防环，上限 8 层）。
fn macro_node_lands_in_realtime(
    project: &YebanProjectV1,
    track_id: EntityId,
    macro_index: usize,
    visited: &mut Vec<(EntityId, usize)>,
    depth_remaining: usize,
) -> bool {
    let macro_track = some_or_return!(project.tracks.get(&track_id), false);
    let macro_parameter = some_or_return!(macro_track.macros.get(macro_index), false);
    macro_parameter.mappings.iter().any(|mapping| {
        if !mapping.depth.is_finite() || mapping.depth == 0.0 {
            return false;
        }
        match mapping.target {
            AutomationTarget::TrackVolume { .. } | AutomationTarget::TrackPan { .. } => true,
            AutomationTarget::SendGain { edge_id, .. } => send_gain_lands(project, edge_id),
            AutomationTarget::DeviceParam {
                track_id,
                slot_index,
                param_index,
            } => device_param_lands_in_realtime(project, track_id, slot_index, param_index),
            AutomationTarget::MidiCc { .. } => true,
            AutomationTarget::Macro {
                track_id: dst_track,
                macro_index: dst_macro,
            } => {
                if depth_remaining == 0 || visited.contains(&(dst_track, dst_macro)) {
                    return false;
                }
                visited.push((dst_track, dst_macro));
                let lands = macro_node_lands_in_realtime(
                    project,
                    dst_track,
                    dst_macro,
                    visited,
                    depth_remaining - 1,
                );
                visited.pop();
                lands
            }
        }
    })
}

/// 一条 `Macro` 泳道的值是否在实时路径里落地（T-FIX-2012325；支持 `Macro -> Macro` 级联）。
fn macro_lane_lands_in_realtime(
    project: &YebanProjectV1,
    lane: &AutomationLane,
    track_id: EntityId,
    macro_index: usize,
) -> bool {
    if lane.points.is_empty() {
        return false;
    }
    let mut visited = vec![(track_id, macro_index)];
    macro_node_lands_in_realtime(project, track_id, macro_index, &mut visited, 8)
}

/// 单条自动化泳道是否计入未落地读数（T-FIX-529：`unapplied_automation_lanes` 的逐条谓词）。
#[must_use]
pub fn automation_lane_is_unapplied(project: &YebanProjectV1, lane: &AutomationLane) -> bool {
    if !lane.read_enabled {
        return false;
    }
    match lane.target {
        AutomationTarget::SendGain { edge_id, .. } => !send_gain_lands(project, edge_id),
        AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        } => !device_param_lands_in_realtime(project, track_id, slot_index, param_index),
        AutomationTarget::Macro {
            track_id,
            macro_index,
        } => !macro_lane_lands_in_realtime(project, lane, track_id, macro_index),
        AutomationTarget::MidiCc { .. }
        | AutomationTarget::TrackVolume { .. }
        | AutomationTarget::TrackPan { .. } => false,
    }
}

/// 扫描工程里的自动化泳道，数出**实时引擎没有执行落点**的那些（任务单 `#259`）。
#[must_use]
pub fn unapplied_automation_lanes(project: &YebanProjectV1) -> UnappliedAutomationLanes {
    let mut lanes = UnappliedAutomationLanes::default();
    for track in project.tracks.values() {
        for lane in track.automation_lanes.values() {
            if !automation_lane_is_unapplied(project, lane) {
                continue;
            }
            match lane.target {
                AutomationTarget::SendGain { .. } => {
                    lanes.send_gain = lanes.send_gain.saturating_add(1);
                }
                AutomationTarget::DeviceParam { .. } => {
                    lanes.device_param = lanes.device_param.saturating_add(1);
                }
                AutomationTarget::Macro { .. } => {
                    lanes.macro_lanes = lanes.macro_lanes.saturating_add(1);
                }
                AutomationTarget::MidiCc { .. } => {
                    // MidiCc 泳道已实时落地（见 automation_lane_is_unapplied），走不到这里；
                    // 计数恒 0，保留字段只为与旧日志格式兼容。
                    lanes.midi_cc = lanes.midi_cc.saturating_add(1);
                }
                AutomationTarget::TrackVolume { .. } | AutomationTarget::TrackPan { .. } => {}
            }
        }
    }
    lanes
}

/// `automation-engine:` 诊断行（CLI 的 `--headless` 报告；任务单 `#259`）。
#[must_use]
pub fn automation_unapplied_line(lanes: UnappliedAutomationLanes) -> String {
    format!(
        "automation-engine: unapplied-lanes={} send-gain={} device-param={} macro={} \
         midi-cc={} \
         note=\"有 {} 条自动化泳道在监听里没落地；SendGain 的边在监听里没有落点\
         （离线导出/MCP 按边求值），DeviceParam 的 output_gain_db 在有通道条来源的轨上有实时落点\
         （拼写 output_gain / fader_db 同一条），其余通道条（含压缩）/混响/卷积标量名字在离线导出/MCP \
         渲染里有落点（卷积 IR 形状没有），Macro 在映射到有实时落点的目标时监听生效\
         （未映射/映射到无落点目标时只在离线导出/MCP 按映射级联），MIDI CC 的泳道在监听里实时落地\
         （与 TrackVolume/TrackPan 同列、不进未落地计数，故 midi-cc 计数恒为 0；离线导出/MCP \
         同样把 MidiCc 泳道求值成探针，逐块喂给 render_track_with_cc）\"",
        lanes.total(),
        lanes.send_gain,
        lanes.device_param,
        lanes.macro_lanes,
        lanes.midi_cc,
        lanes.total(),
    )
}

/// ⭐ 任务单 `#283`：产品路径的一次**场景启动请求**（Session View 的场景按钮 → 引擎）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneLaunchRequest {
    /// 目标场景身份（引擎只作读数）。
    pub scene_id: Option<EntityId>,
    /// 该场景的 tempo 覆盖（BPM）。
    pub tempo_bpm: f64,
    /// 工程配置的量化档。
    pub quantization: LaunchQuantization,
    /// 工程拍号（引擎快照里没有 ⇒ 由控制面给）。
    pub time_signature: TimeSignature,
}

/// ⭐ 任务单 `#283`：请求**真的落到哪条腿上** —— 如实报告，⛔ 不假装成功。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneLaunchDisposition {
    /// 控制驱动：请求已武装在实时运行时上（下一次量子边界开始倒计时）。
    Direct,
    /// 设备腿：请求已写进**既有**无锁 SPSC，cpal 回调在量子边界武装。
    QueuedToDevice,
    /// 事件环满（极罕见）：⛔ 一条都没写进去 ⇒ 调用方必须如实告诉用户。
    EventQueueFull,
    /// 没有引擎 / 没有命令通道：⛔ 一位都没动。
    NoEngine,
}

impl SceneLaunchDisposition {
    /// 这次请求**是否真的送到了引擎**（两个成功变体之一）。
    #[must_use]
    pub const fn is_delivered(self) -> bool {
        matches!(self, Self::Direct | Self::QueuedToDevice)
    }
}

/// ⭐ **一次逐格片段激发请求的落点**（与 [`SceneLaunchDisposition`] 分开：
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipLaunchDisposition {
    /// 控制驱动：已在实时运行时上武装。
    Direct,
    /// 设备腿：已写进既有事件环，回调在量子边界武装。
    QueuedToDevice,
    /// 事件环满：⛔ 一条都没写进去。
    EventQueueFull,
    /// 没有引擎 / 没有走带读数：⛔ 一位都没动。
    NoEngine,
    /// 目标轨或摆放不存在（调用方应把它当"这一格没有片段"）。
    SlotNotFound,
    /// 第二分支还没挂（设备腿换代的极窄窗口）。
    NoBranch,
    /// 第二分支正在 A/B 盲听或已在激发另一格。
    Busy,
    /// 片段时值为零（结束 tick 不晚于切换 tick）。
    EmptySpan,
    /// 投影失败（人话原因已进 [`Self::ClipLaunchDisposition`] 的调用方回执）。
    ProjectionError,
}

impl ClipLaunchDisposition {
    /// 这次请求**是否真的送到了引擎**（两个成功变体之一）。
    #[must_use]
    pub const fn is_delivered(self) -> bool {
        matches!(self, Self::Direct | Self::QueuedToDevice)
    }
}

/// ⭐ 逐格激发**过滤投影**的判据读数：只含目标摆放，其他轨一条不剩。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipLaunchProbe {
    /// 目标轨。
    pub track_id: EntityId,
    /// 目标摆放。
    pub placement_id: EntityId,
    /// 过滤后工程里的摆放总数（验收要求 = 1）。
    pub clip_count: usize,
}

/// ⭐ 任务单 `T-FIX-271`：一批走带命令的**如实落点**（"写进环几条 / 是否真落地"）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransportDispatch {
    /// 命令通道是否存在（有引擎才有）。
    pub channel: bool,
    /// 本批请求的命令条数。
    pub requested: usize,
    /// 真正写进事件环的条数（`EventSender::publish` 的真实返回值）。
    pub written: usize,
    /// ⭐ `T-FIX-240`：因环满而**留在宿主 pending 队列**、等后续 `pump` /
    pub pending: usize,
    /// 本批的后置条件是否在引擎读数上成立。
    pub confirmed: bool,
}

impl TransportDispatch {
    /// 本批是否**完整落地**：通道在、一条没丢、后置条件成立。
    #[must_use]
    pub const fn is_success(&self) -> bool {
        self.channel && self.written == self.requested && self.confirmed
    }

    /// 本批是否**还没有全部写进环**（通道在场但没全写进去）。
    #[must_use]
    pub const fn is_dropped(&self) -> bool {
        self.channel && self.written < self.requested
    }

    /// ⭐ `T-FIX-240`：本批是否有命令**彻底没进环**（既没写进去、也不在 pending）。
    #[must_use]
    pub const fn is_hard_dropped(&self) -> bool {
        self.channel && self.written + self.pending < self.requested
    }

    /// ⭐ L-01：命令是否**已被接收**（通道在，且没有任何一条彻底丢在环外）。
    #[must_use]
    pub const fn is_accepted(&self) -> bool {
        self.channel && self.written + self.pending >= self.requested
    }
}

/// ⭐ 任务单 `T-FIX-271`：一批走带命令的**后置条件**（⛔ 不是计数器）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TransportExpectation {
    state: Option<TransportState>,
    position_ticks: Option<u64>,
    /// 发出走带命令后期待音频线程至少消费到的 `commands_applied` 计数（供播放态 Seek/循环回卷确认）。
    min_commands_applied: Option<u64>,
}

impl TransportExpectation {
    fn of(commands: &[TransportCommand]) -> Self {
        let mut expectation = Self::default();
        for command in commands {
            match command {
                TransportCommand::Play => expectation.state = Some(TransportState::Playing),
                TransportCommand::Stop | TransportCommand::Pause => {
                    expectation.state = Some(TransportState::Stopped);
                }
                TransportCommand::SeekTicks(tick) => expectation.position_ticks = Some(*tick),
                TransportCommand::HandoffToTimeline { .. } => {}
            }
        }
        expectation
    }

    fn with_min_commands_applied(mut self, min_commands_applied: Option<u64>) -> Self {
        self.min_commands_applied = min_commands_applied;
        self
    }

    fn satisfied_by(&self, reading: &TransportReading) -> bool {
        let state_ok = self.state.is_none_or(|state| reading.state == state);
        let applied_ok = self
            .min_commands_applied
            .is_none_or(|want| reading.commands_applied >= want);
        let position_ok = self.position_ticks.is_none_or(|tick| {
            if reading.state != TransportState::Playing {
                reading.position_ticks == tick
            } else {
                // 播放态下的 SeekTicks（含循环回卷）落地后播放头立即继续前进，
                // 以 RT 线程单调递增的 `commands_applied` 判定命令已生效，不再死等永不成立的精确 tick。
                applied_ok
            }
        });
        state_ok && position_ok && applied_ok
    }

    /// 把镜面真实读数投影成“命令已生效”的乐观读数（只改可观察的状态/位置）。
    fn optimistic_reading(self, actual: TransportReading) -> TransportReading {
        let state = self.state.unwrap_or(actual.state);
        let position = self.position_ticks.unwrap_or(actual.position_ticks);
        TransportReading {
            state,
            position_ticks: position,
            ..actual
        }
    }
}

/// **GUI 走带派发的待确认槽**（L-01 / T-FIX-2012208）。
#[derive(Clone, Copy, Debug)]
struct PendingTransportExpectation {
    expectation: TransportExpectation,
    /// 命令送达前界面先显示的读数。
    optimistic: TransportReading,
    /// 发起时刻（回执/诊断用）。
    sent_at: std::time::Instant,
    /// 超过它仍未满足后置条件 ⇒ 回弹并告警。
    deadline: std::time::Instant,
}

/// 60 Hz 心跳给 GUI 的走带帧。
#[derive(Clone, Copy, Debug)]
pub struct GuiTransportFrame {
    /// 本帧应显示的读数：待确认时是乐观读数；确认/超时后是镜面真实读数。
    pub reading: TransportReading,
    /// 是否仍在乐观待确认窗口内（`true` = 镜面尚未做出后置条件）。
    pub pending: bool,
    /// 是否刚刚超过 1 s 未确认并已回弹（状态栏据此告警一次）。
    pub timed_out: bool,
    /// 从发起到本帧的等待时长（`pending` 时为 `None`）。
    pub waited: Option<std::time::Duration>,
}

/// 频段独奏（Songmap follow-ons (a)）：独奏请求**真的落到哪条腿上** —— 如实报告，不假装成功。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BandSoloDisposition {
    /// 控制驱动：独奏已武装在实时运行时上（下一个量子即滤）。
    Direct,
    /// 设备腿：请求已写进**既有**无锁 SPSC，cpal 回调在量子边界武装。
    QueuedToDevice,
    /// 事件环满（极罕见）：一条都没写进去 ⇒ 调用方必须如实告诉用户。
    EventQueueFull,
    /// 没有引擎 / 没有命令通道：一位都没动。
    NoEngine,
}

impl BandSoloDisposition {
    /// 这次请求**是否真的送到了引擎**（两个成功变体之一）。
    #[must_use]
    pub const fn is_delivered(self) -> bool {
        matches!(self, Self::Direct | Self::QueuedToDevice)
    }
}

/// ⭐ **T-FIX-2005315**：走带循环计划（`cycle-enabled` 与 `cycle-start/end-ticks` 的
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoopPlan {
    /// 循环开关（镜像界面 `cycle-enabled`，关闭 ⇒ 不拦不卷）。
    pub enabled: bool,
    /// 循环起点（tick，960 PPQ）。
    pub start_tick: u64,
    /// 循环终点（tick，960 PPQ，**开区间**：位置 >= 它即回卷）。
    pub end_tick: u64,
}

impl LoopPlan {
    /// 这一份计划**能不能真的卷**：开关开着**且**区间严格正长。
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.enabled && self.end_tick > self.start_tick
    }
}

/// 设备腿的**后台端点探针**：把 `OutputStreamHandle::poll_endpoint` 从 UI 心跳线程
struct DeviceHealthWatch {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    latest: std::sync::Arc<std::sync::RwLock<Option<EndpointHealth>>>,
}

impl DeviceHealthWatch {
    /// 起线程并**立即在后台种第一帧**：`open_device_on` 本身一次设备枚举都不做，
    fn start(probe: EndpointProbe) -> Self {
        Self::start_with(move || probe.poll_endpoint())
    }

    /// `start` 的注入版：`poll` 是后台线程唯一会阻塞的动作。判据用它模拟
    fn start_with<F>(poll: F) -> Self
    where
        F: Fn() -> EndpointHealth + Send + 'static,
    {
        let latest = std::sync::Arc::new(std::sync::RwLock::new(Some(EndpointHealth::Unknown)));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread_latest = std::sync::Arc::clone(&latest);
        let thread_stop = std::sync::Arc::clone(&stop);
        let _ = std::thread::Builder::new()
            .name("yeban-device-health".to_owned())
            .spawn(move || {
                loop {
                    let health = poll();
                    if let Ok(mut slot) = thread_latest.write() {
                        *slot = Some(health);
                    }
                    for _ in 0..10 {
                        if thread_stop.load(std::sync::atomic::Ordering::Acquire) {
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                }
            });
        Self { stop, latest }
    }

    /// **non-blocking**：worker 正在写时返回 `None`（调用方按 Unknown 处理），
    fn read(&self) -> Option<EndpointHealth> {
        self.latest.try_read().ok().and_then(|slot| slot.clone())
    }
}

impl Drop for DeviceHealthWatch {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
    }
}

/// 引擎宿主：持有"当前这一代"的全部引擎侧对象。
/// 生成 SFZ 缓存键（含八度偏移覆盖），保证预热、同步装载、异步预检三处口径一致。
fn sfz_cache_key(resolved: &std::path::Path, octave_override: Option<i32>) -> String {
    match octave_override {
        Some(shift) => format!(
            "{}\u{1f}octave-override={shift}",
            resolved.to_string_lossy()
        ),
        None => resolved.to_string_lossy().into_owned(),
    }
}

/// 单条轨的 SFZ 后台预热描述（跨线程只带最小字段）。
#[derive(Clone, Debug)]
pub struct SfzPrewarmSpec {
    /// 轨道 ID。
    pub track: EntityId,
    /// 采样器 SFZ 路径（与工程模型原文一致）。
    pub path: String,
    /// 可选八度偏移覆盖。
    pub octave_override: Option<i32>,
}

/// 后台线程打开声卡并完成运行时初始化与交接后的完整产物。
pub struct OpenedDevice {
    handle: OutputStreamHandle,
    new_slot: std::sync::Arc<SnapshotSlot>,
    retire: RetireQueue,
    events: EventSender,
    mirror: std::sync::Arc<TransportMirror>,
    stats_mirror: std::sync::Arc<EngineStatsMirror>,
    collector: MeterCollector,
    clip_branch: audition::AuditionBranch,
    monitor_controls: std::sync::Arc<yeban_engine::mixer::MonitorControls>,
    carryover_quanta: u64,
    before: TransportReading,
}

impl OpenedDevice {
    /// 协商完成的流配置（只读；供调试与日志）。
    #[must_use]
    pub fn negotiated(&self) -> &yeban_engine::device::NegotiatedConfig {
        self.handle.negotiated()
    }
}

/// 阶段 2（后台线程执行）的声卡打开任务（`Send`）。
pub struct DeviceOpenTask {
    config: EngineConfig,
    device_name: Option<String>,
    current_snapshot: std::sync::Arc<EngineSnapshot>,
    before: TransportReading,
    control_change: ControlChangeState,
    desired_band_solo: Option<u8>,
    parallel_workers: Option<usize>,
    monitor_controls_src: std::sync::Arc<yeban_engine::mixer::MonitorControls>,
    input_monitor_controls: std::sync::Arc<InputMonitorControls>,
    input_monitor_handover: Option<(InputMonitorHandoverConsumer, InputMonitorRetireProducer)>,
}

impl DeviceOpenTask {
    /// 在后台线程完成新 `EngineRuntime` 构建、交接预跑以及阻塞的 `cpal` 声卡流打开与 `play()`，
    /// 确保 UI 主线程在会话解锁/设备重建时零阻塞（ISS-MY1QDJ0R-00CE27 / ISS-MY1QDGT5-D3DBDA）。
    pub fn execute(self) -> Result<OpenedDevice, EngineHostError> {
        let channels = self.current_snapshot.channels().max(1);
        let clip_main_snapshot = std::sync::Arc::clone(&self.current_snapshot);
        let track_count = self.current_snapshot.tracks().len();
        let sample_rate = self.current_snapshot.sample_rate();
        let track_ids: Vec<yeban_model::EntityId> =
            self.current_snapshot.tracks().keys().copied().collect();
        let sfz_warm: Vec<(yeban_model::EntityId, yeban_engine::sfz_instrument::SfzPlan)> = self
            .current_snapshot
            .sfz()
            .iter()
            .map(|(track, plan)| (*track, plan.clone()))
            .collect();
        if !sfz_warm.is_empty() {
            // Pre-warm the 64 MiB DFD streamer + I/O thread off-RT before audio starts.
            let _ = yeban_engine::dfd::DfdStreamer::shared();
        }
        let new_slot = SnapshotSlot::from_arc(self.current_snapshot);
        let FreshRuntime {
            mut runtime,
            retire,
            mut events,
            mirror,
            stats_mirror,
            collector,
        } = fresh_runtime(&new_slot, track_count);
        if let Some(workers) = self.parallel_workers {
            runtime.set_parallel_workers(workers);
        }
        runtime.restore_control_change_state(self.control_change);
        for track in &track_ids {
            runtime.reserve_sfx_slot(sample_rate, *track);
        }
        for (track, plan) in &sfz_warm {
            runtime.warm_sfz_buses(*track, plan.prepared(), DEFAULT_BLOCK_FRAMES);
        }

        let mut scratch = vec![0.0_f32; DEFAULT_BLOCK_FRAMES * usize::from(channels)];
        let carryover = [
            EngineEvent::Transport {
                command: TransportCommand::Stop,
            },
            EngineEvent::Transport {
                command: TransportCommand::SeekTicks(self.before.position_ticks),
            },
        ];
        let written = events.publish(&carryover);
        debug_assert_eq!(written, carryover.len(), "交接命令必须全部被通道接受");
        runtime.process_quantum(&mut scratch, channels);
        let carryover_stats = runtime.stats();
        if self.before.state.is_running() {
            let resume = [EngineEvent::Transport {
                command: TransportCommand::Play,
            }];
            let written = events.publish(&resume);
            debug_assert_eq!(written, 1, "交接的 Play 必须被通道接受");
        }

        let monitor_controls = std::sync::Arc::clone(runtime.monitor_controls());
        monitor_controls.copy_from(&self.monitor_controls_src);
        runtime.attach_input_monitor_controls(self.input_monitor_controls);
        if let Some((consumer, retire_prod)) = self.input_monitor_handover {
            runtime.attach_input_monitor_handover(consumer, retire_prod);
        }
        runtime.set_band_solo(self.desired_band_solo);

        let (clip_branch, clip_retire) = audition::branch_from_snapshots(
            std::sync::Arc::clone(&clip_main_snapshot),
            clip_main_snapshot,
        );
        runtime.attach_audition_branch(&clip_branch.proposal_slot, clip_retire);

        let handle = yeban_engine::device::open_output_boxed_named(
            &self.config,
            runtime,
            self.device_name.as_deref(),
        )
        .map_err(EngineHostError::Device)?;
        handle.play().map_err(EngineHostError::Device)?;
        Ok(OpenedDevice {
            handle,
            new_slot,
            retire,
            events,
            mirror,
            stats_mirror,
            collector,
            clip_branch,
            monitor_controls,
            carryover_quanta: carryover_stats.quanta,
            before: self.before,
        })
    }
}

/// 留在 UI 线程、等待 [`DeviceOpenTask`] 完成后由 [`EngineHost::commit_opened_device`] 提交的轻量令牌。
pub struct PendingDeviceCommit {
    config: EngineConfig,
}

impl PendingDeviceCommit {
    /// 目标声卡配置。
    #[must_use]
    pub const fn config(&self) -> EngineConfig {
        self.config
    }
}

/// ⭐ 后台线程预解码的工程资产（SFZ 摊平表 + 音频片段 PCM），交回 UI 线程直接灌入
/// [`EngineHost`] 缓存，避免 `open_archive_runtime` → `EngineHost::reload` 在主线程同步读盘与解码。
#[derive(Default)]
pub struct PrewarmedProjectAssets {
    sfz_plans: Vec<(EntityId, String, f32, SfzPlan)>,
    sfz_resolved_paths: Vec<(Option<PathBuf>, String, PathBuf)>,
    audio_outcomes: Vec<(AssetHash, u32, crate::audio_inject::DecodeOutcome)>,
    #[cfg(feature = "in-process-mcp")]
    frozen_bakes: Vec<(
        EntityId,
        String,
        yeban_engine::snapshot::FrozenAudio,
        String,
    )>,
    clap_live: Vec<crate::clap_live::LiveClap>,
    clap_live_instruments: Vec<crate::clap_live::LiveClapInstrument>,
    vst3_live: Vec<crate::vst3_live::LiveVst3>,
    vst3_live_instruments: Vec<crate::vst3_live::LiveVst3Instrument>,
}

impl PrewarmedProjectAssets {
    /// 是否为空（没有预热到任何 SFZ、音频、冻结烘焙或外部插件资产）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        #[cfg(feature = "in-process-mcp")]
        let frozen_empty = self.frozen_bakes.is_empty();
        #[cfg(not(feature = "in-process-mcp"))]
        let frozen_empty = true;
        self.sfz_plans.is_empty()
            && self.audio_outcomes.is_empty()
            && frozen_empty
            && self.clap_live.is_empty()
            && self.clap_live_instruments.is_empty()
            && self.vst3_live.is_empty()
            && self.vst3_live_instruments.is_empty()
    }

    /// 已预热的 SFZ 轨数。
    #[must_use]
    pub fn sfz_count(&self) -> usize {
        self.sfz_plans.len()
    }

    /// 已预热的音频素材数。
    #[must_use]
    pub fn audio_count(&self) -> usize {
        self.audio_outcomes.len()
    }

    /// 合并另一批预热结果（后合入的条目覆盖同轨/同资产的旧结果）。
    pub fn merge(&mut self, other: Self) {
        self.sfz_plans.extend(other.sfz_plans);
        self.audio_outcomes.extend(other.audio_outcomes);
        #[cfg(feature = "in-process-mcp")]
        self.frozen_bakes.extend(other.frozen_bakes);
        self.clap_live.extend(other.clap_live);
        self.clap_live_instruments
            .extend(other.clap_live_instruments);
        self.vst3_live.extend(other.vst3_live);
        self.vst3_live_instruments
            .extend(other.vst3_live_instruments);
    }
}

/// GUI / CLI 控制侧的音频引擎宿主。
#[derive(Default)]
pub struct EngineHost {
    generation: u64,
    /// ⭐ T-FIX-2005304 / 多槽升级：已激活的全部 CLAP 效果器列表（增量发布按 key/track 复用）。
    clap_live: Vec<crate::clap_live::LiveClap>,
    /// 已激活的全部 CLAP 外部乐器列表（增量发布按 key/track 复用）。
    clap_live_instruments: Vec<crate::clap_live::LiveClapInstrument>,
    /// ⭐ T-FIX-2012319 / 多槽升级：已激活的全部 VST3 效果器列表（增量发布按 key/track 复用）。
    vst3_live: Vec<crate::vst3_live::LiveVst3>,
    /// 已激活的全部 VST3 外部乐器列表（增量发布按 key/track 复用）。
    vst3_live_instruments: Vec<crate::vst3_live::LiveVst3Instrument>,
    /// 可选覆盖实时多核并行子图调度池工作线程数（`None` 表示使用引擎默认自动探测值）。
    parallel_workers: Option<usize>,
    /// VST3 故障上一次已投递的状态（避免每跳重复弹同一条）。
    vst3_notice_seen: crate::vst3_live::Vst3LiveStatus,
    /// **快照版本号**（`EngineSnapshot::revision` 的唯一来源）：每次
    snapshot_revision: u64,
    slot: Option<std::sync::Arc<SnapshotSlot>>,
    /// ⭐ **装箱**：`EngineHost` **按值**活在调用者栈上（`ProductionLoop::start` 里先建它、
    runtime: Option<Box<EngineRuntime>>,
    retire: Option<RetireQueue>,
    /// ⭐ **最近一次非空排空发生的引擎量子**（T-FIX-2007163 返工）。
    last_retire_drain_quanta: Option<u64>,
    /// ⭐ **宿主侧累计已排空的旧快照条数**（T-FIX-2007163 返工）。
    retire_drained_observed: u64,
    /// ⭐ **A/B 盲听的分支句柄**（T-FIX-259，`[ARCH-RT-005]`）：
    audition_branch: Option<AuditionBranch>,
    /// ⭐ **方向性盲听键定死的那一侧**（T-FIX-2016519，裁决 3591 F-02）：
    /// `None` ＝ 没有盲听在跑；`Some(Proposal)` ＝ 已经按 `]` 进到提案侧。
    audition_target: Option<AuditionTarget>,
    /// ⭐ **最近一版已发布工程**：增量发布差分基准（T-FIX-2017774），
    /// 兼作逐格激发在未注入 `project_reader` 时的后备缓存。
    last_project: Option<std::sync::Arc<YebanProjectV1>>,
    /// 按需读取当前工程的回调（逐格激发读当前版；增量发布差分基准是 `last_project`）。
    project_reader: Option<Box<dyn Fn() -> Option<YebanProjectV1>>>,
    /// 已解析过的 SFZ 路径缓存 `(project_dir, raw_path) -> resolved_path`，避免 60Hz 热路径反复 `stat()`。
    sfz_resolved_cache: std::collections::HashMap<(Option<PathBuf>, String), PathBuf>,
    /// 最近一次逐格激发的过滤投影探针（`None` ＝ 还没成功过滤过）。
    last_clip_launch_probe: Option<ClipLaunchProbe>,
    /// 最近一次发布所依据的工程标记（[`EngineHost::should_publish`] 的比较基准）。
    last_mark: Option<EditMark>,
    /// 最近一次因后台装载未就绪而返回 `Deferred` 的标记（在结果回来前免去 60Hz 重复构建快照与克隆工程）。
    deferred_mark: Option<EditMark>,
    /// UI → 引擎的**唯一**命令生产端（既有无锁 SPSC）。
    events: Option<EventSender>,
    /// RT → UI 的走带读数镜面（与 `EngineRuntime` 里那一份是**同一个** `Arc`）。
    transport_mirror: Option<std::sync::Arc<TransportMirror>>,
    /// ⭐ **控制室监听开关（T-FIX-190）**：DIM / MONO / SIDE 的跨线程共享态
    monitor_controls: std::sync::Arc<MonitorControls>,
    /// ⭐ **输入监听开关（T-FIX-2005372）**：开／武装／增益／设备丢失的跨线程共享态
    input_monitor_controls: std::sync::Arc<InputMonitorControls>,
    /// ⭐ **输入监听交接的抽头**（T-FIX-2005449）：录制端生产者跨流开关的交接点。
    input_monitor_tap: Option<std::sync::Arc<InputMonitorTap>>,
    /// ⭐ **输入监听交接的运行侧**（T-FIX-2005449）：交接环的消费端。
    input_monitor_handover_consumer: Option<InputMonitorHandoverConsumer>,
    /// ⭐ **输入监听退役的生产端**（T-FIX-2005449）：与交接消费端成对出现
    input_monitor_retire_producer: Option<InputMonitorRetireProducer>,
    /// ⭐ **输入监听退役的队列**（T-FIX-2005449）：宿主在 [`EngineHost::heartbeat`]
    input_monitor_retire_queue: Option<InputMonitorRetireQueue>,
    /// ⭐ **MIDI CC 会话表（T-FIX-2003135）**：设备/运行时换代的交接镜面。
    control_change: ControlChangeState,
    /// ⭐ **频段独奏的 desired 值**（Songmap follow-ons (a)；T-FIX-2003136）：
    desired_band_solo: Option<u8>,
    /// ⭐ **stage 25**：`EngineStats` 的跨线程只读镜像（与运行时里那一份是**同一个**
    stats_mirror: Option<std::sync::Arc<EngineStatsMirror>>,
    /// **R55 自动化下发的读数**：累计写进 SPSC 的 `SetParam` 条数。
    automation_published: u64,
    /// **R55 自动化下发的读数**：因"装不下"（SPSC 满 / 批次上限）而没有写进去的条数。
    automation_dropped: u64,
    /// **R55 去重缓存**：最近一次**真的写进 SPSC** 的 `(参数地址, 值)`（`O(1)` 哈希表，零每跳重建）。
    automation_last_values: std::collections::HashMap<ParamAddress, f32>,
    /// ⭐ **T-FIX-2005315**：当前循环计划（[`LoopPlan`]）。界面每跳经
    loop_plan: LoopPlan,
    /// 回卷去重：上一次**已经发过**回卷命令时的位置（`position_ticks`）。
    loop_wrap_from: Option<u64>,
    /// **墙钟泵送锚点**：控制面模式（无音频设备）下上一次泵送的墙钟时点。
    wall_clock_pump_last: Option<std::time::Instant>,
    /// **墙钟泵送余帧**：不足一个量子的零头帧数（漂移校正的进位）。
    wall_clock_pump_debt_frames: f64,
    /// **`#259` 的读数**：最近一跳"**实时引擎不执行**"的自动化泳道（gauge，不是累计）。
    automation_unapplied: UnappliedAutomationLanes,
    /// **预编译的实时自动化计划**（工程变更时一次构建，60Hz 心跳零分配步进）。
    automation_plan: Option<RealtimeAutomationPlan>,
    /// 已编译 `automation_plan` 对应的工程编辑印记（用于 60Hz 心跳跳过未变更工程的重复编译）。
    automation_plan_mark: Option<EditMark>,
    /// **设备腿**：已经交给真实声卡的那条流（[`EngineHost::open_device`]）。
    device: Option<OutputStreamHandle>,
    /// 设备腿的端点看护线程（`Some` 只在 `device` 也 `Some` 时成立）。
    device_health: Option<DeviceHealthWatch>,
    /// 走带动作日志（控制线程私有；判据的注入点，见 [`TransportActionRecord`]）。
    journal: Vec<TransportActionRecord>,
    /// ⭐ `T-FIX-271`：上一次 [`EngineHost::send_transport`] 批次的**如实落点**
    last_transport_dispatch: TransportDispatch,
    /// ⭐ L-01：GUI 走带派发的**非阻塞待确认槽**（已经写进环、等设备镜面做后置条件）。
    pending_expectation: Option<PendingTransportExpectation>,
    /// ⭐ `T-FIX-240`：环满时**没能写进事件环**的走带事件（命令原文，⛔ 不是索引）。
    pending_transport: Vec<EngineEvent>,
    /// pending 队列要满足的后置条件（`None` = 队列空）。
    pending_transport_expectation: Option<TransportExpectation>,
    /// pending 队列的**补写期限**：过了这一刻还没补写完 ⇒ 记为真丢并清空。
    pending_transport_deadline: Option<std::time::Instant>,
    /// ⭐ `T-FIX-240`：被彻底丢掉的走带命令**累计条数**（pending 超时 / 超上限）。
    transport_dropped_total: u64,
    /// ⭐ ⭐ **路径 ⇒ 已摊平 SFZ 的控制侧缓存**（任务单 `#80`）。
    sfz_cache: SfzPlanCache,
    /// ⭐ ⭐ **工程文件所在目录**（任务单 `#168`）：相对 SFZ 路径的**第一个**候选根。
    project_dir: Option<PathBuf>,
    /// ⭐ **当前工程文件路径**（T-FIX-422）：真实磁盘落点（`None` = 未保存工程）。
    project_path: Option<PathBuf>,
    /// ⭐ ⭐ **音频片段字节的只读来源**（任务单 `#136`）：`AssetHash ⇒ 会话 CAS 池里的字节`。
    audio_asset_source: Option<AudioAssetSource>,
    /// ⭐ **按 `AssetHash` 键控的解码缓存**（任务单 `#136`）：PCM 不在工程模型里 ⇒ 每个
    audio_cache: AudioPcmCache,
    /// ⭐ **最近一次注入的读数**（注入几个素材 / 每个的 `frames` / 跳过原因）。
    audio_report: AudioClipReport,
    /// ⭐ **最近一次冻结烘焙的读数**（T-FIX-2005088，冻结 S2）。
    frozen_bake_report: FrozenBakeReport,
    /// ⭐ **冻结烘焙缓存**（T-FIX-2005088）：轨 ⇒（逐轨缓存键，烘焙 PCM）。
    #[cfg(feature = "in-process-mcp")]
    frozen_bake_cache: BTreeMap<EntityId, (String, FrozenAudio, String)>,
    /// ⭐ **冻结烘焙后台失败记录**：(轨, 逐轨缓存键) ⇒ 错误文本（免主线程死循环重试）。
    #[cfg(feature = "in-process-mcp")]
    frozen_bake_failures: BTreeMap<(EntityId, String), String>,
    /// 首冻结返回 `Deferred` 后等待异步结果再向 GUI 提示的轨。
    pending_freeze_bake_announcements: BTreeSet<EntityId>,
    /// 异步冻结烘焙落到终态后待 GUI 取走的响亮通知。
    deferred_freeze_bake_notices: Vec<FrozenBakeNotice>,
    /// ⭐ ⭐ **发布装载的后台线程**（CODE_AUDIT_REPORT P0-7）：`publish_project`
    arm_worker: ArmWorker,
    /// ⭐ **SFZ 后台解码的失败记录**（P0-7）：`(轨, 缓存键, 采样率位型) ⇒ 错误`。
    sfz_arm_failures: BTreeMap<(EntityId, String, u32), SfzLoadError>,
    /// ⭐ **音频后台解码的已就绪结果**（P0-7）：`(素材, 目标率) ⇒ 结果`。
    audio_arm_outcomes: AudioOutcomeMap,
    /// ⭐ **音频弹性变换缓存**（ISS-MY7ONQ4P-4E1EB5）：精确键 ⇒ 已渲染 PCM，跨轨/跨修订复用。
    audio_transform_cache: BTreeMap<AudioClipTransformKey, std::sync::Arc<AudioPcm>>,
    /// 弹性变换后台渲染失败记录（响亮报错，避免主线程死循环重试）。
    audio_transform_failures: BTreeMap<AudioClipTransformKey, String>,
    /// ⭐ **CLAP 后台装载失败记录**：`(轨, 缓存键, 采样率) ⇒ 错误`。
    clap_arm_failures: BTreeMap<(EntityId, String, u32), String>,
    /// ⭐ **VST3 后台装载失败记录**：`(轨, 缓存键, 采样率) ⇒ 错误`。
    vst3_arm_failures: BTreeMap<(EntityId, String, u32), String>,
    clap_inst_arm_failures: BTreeMap<(EntityId, String, u32), String>,
    vst3_inst_arm_failures: BTreeMap<(EntityId, String, u32), String>,
    /// **诊断静默**：`true` 时不写 stdout/stderr（TUI 等独占终端的消费者接管后必须置位）。
    quiet_diagnostics: bool,
}

/// 手写 `Debug`：`EngineRuntime` / `SnapshotSlot` 刻意没有 `Debug`（它们持有裸指针与
impl core::fmt::Debug for EngineHost {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("EngineHost")
            .field("generation", &self.generation)
            .field("has_engine", &self.has_engine())
            .finish_non_exhaustive()
    }
}

/// [`EngineHost::toggle_audition`] 一次按键的**结构化结果**（按键臂照它出人话，
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditionOutcome {
    /// 准入成功：盲听进行中（渲染侧按引擎的等功率瞬切与预滚计划走）。
    Started,
    /// 原本在跑，这次按键把它结束掉了（已回主线；幂等）。
    Stopped,
    /// 引擎拓扑比对拒绝（逐值短名见 [`crate::audition::AuditionMismatch::as_str`]）。
    Refused(crate::audition::AuditionMismatch),
    /// 两份工程投影失败（人话原因原样透出）。
    ProjectionError(String),
    /// 盲听不可用：设备腿接管中（`&mut EngineRuntime` 已 move 进回调线程）或还没有引擎。
    Unavailable,
}

/// ⭐ **方向性盲听键定死的那一侧**（T-FIX-2016519，裁决 3591 F-02）：
/// `[` 恒听主线（不在盲听里就保持主线），`]` 恒听 AI 提案分支（重复按不变）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditionTarget {
    /// `[`：回到 / 保持主线。
    Main,
    /// `]`：进入 / 保持提案侧。
    Proposal,
}

impl AuditionTarget {
    /// 键面（用于回执与调试读数；⛔ 不参与判定）。
    #[must_use]
    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::Main => "[",
            Self::Proposal => "]",
        }
    }
}

/// [`EngineHost::switch_audition_to`] 的结构化结果（方向性按键臂照它出人话）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditionSwitchOutcome {
    /// 本次真的开起了盲听（提案侧在下一拍交叉淡化后进来）。
    Started,
    /// 本次真的把盲听停掉，回到主线。
    Stopped,
    /// 本来就在主线（幂等：没有动作）。
    AlreadyMain,
    /// 本来就在盲听里（幂等：没有动作，不重排切换帧）。
    AlreadyProposal,
    /// 引擎拓扑比对拒绝。
    Refused(crate::audition::AuditionMismatch),
    /// 工程投影失败。
    ProjectionError(String),
    /// 不可用（设备腿接管 / 没有引擎 / 没给出两份工程）。
    Unavailable,
}

impl EngineHost {
    /// 还没有引擎的宿主。
    #[must_use]
    pub fn new() -> Self {
        let mut host = Self::default();
        let (handover_producer, handover_consumer) =
            input_monitor_handover_channel(INPUT_MONITOR_HANDOVER_CAPACITY);
        let (retire_producer, retire_queue) =
            input_monitor_retire_channel(INPUT_MONITOR_RETIRE_CAPACITY);
        host.input_monitor_tap = Some(InputMonitorTap::new(
            std::sync::Arc::clone(&host.input_monitor_controls),
            handover_producer,
        ));
        host.input_monitor_handover_consumer = Some(handover_consumer);
        host.input_monitor_retire_producer = Some(retire_producer);
        host.input_monitor_retire_queue = Some(retire_queue);
        host
    }

    /// 当前是第几代（`0` = 从未成功重建过）。
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// 是否有一代活的引擎。
    #[must_use]
    pub const fn has_engine(&self) -> bool {
        self.runtime.is_some() || self.device.is_some()
    }

    /// ⭐ **写下工程文件所在目录**（任务单 `#168`）：相对 SFZ 路径的第一个候选根。
    pub fn set_project_dir(&mut self, project_dir: Option<PathBuf>) {
        let next = project_dir.map(|dir| std::path::absolute(&dir).unwrap_or_else(|_| dir.clone()));
        if self.project_dir != next {
            self.sfz_resolved_cache.clear();
            self.project_dir = next;
        }
    }

    /// ⭐ **写下当前工程文件的真实磁盘路径**（T-FIX-422）。
    pub fn set_project_path(&mut self, project_path: Option<PathBuf>) {
        let path =
            project_path.map(|path| std::path::absolute(&path).unwrap_or_else(|_| path.clone()));
        let next_dir = path
            .as_ref()
            .and_then(|path| path.parent().map(std::path::Path::to_path_buf));
        if self.project_dir != next_dir {
            self.sfz_resolved_cache.clear();
            self.project_dir = next_dir;
        }
        self.project_path = path;
    }

    /// 注入按需读取当前工程的回调，使 `publish_project`/`reload` 免去每跳深拷贝整份工程。
    pub fn set_project_reader(&mut self, reader: Box<dyn Fn() -> Option<YebanProjectV1>>) {
        self.project_reader = Some(reader);
        self.last_project = None;
    }

    /// 当前工程文件的真实磁盘路径（诊断 / 导出护栏读数）。
    #[must_use]
    pub fn project_path(&self) -> Option<&Path> {
        self.project_path.as_deref()
    }

    /// 当前写下的工程文件所在目录（诊断/判据读数）。
    #[must_use]
    pub fn project_dir(&self) -> Option<&Path> {
        self.project_dir.as_deref()
    }

    /// **设备腿**是否活跃（`open_device` 成功且流已 `play()`）。
    #[must_use]
    pub const fn device_active(&self) -> bool {
        self.device.is_some()
    }

    /// 设备腿那台设备的显示名（没有设备腿 ⇒ `None`）。
    #[must_use]
    pub fn device_name(&self) -> Option<&str> {
        self.device.as_ref().map(OutputStreamHandle::device_name)
    }

    /// 设备腿的**两侧采样率** `(工程采样率, 设备采样率)`（Hz）；没有设备腿 ⇒ `None`。
    #[must_use]
    pub fn device_rates(&self) -> Option<(u32, u32)> {
        self.device.as_ref().map(|handle| {
            let negotiated = *handle.negotiated();
            (negotiated.source_rate, negotiated.sample_rate)
        })
    }

    /// 设备腿的**后端错误计数**（cpal 错误回调只做一次原子自增 [红线 7]；
    #[must_use]
    pub fn device_backend_errors(&self) -> Option<u64> {
        self.device.as_ref().map(OutputStreamHandle::backend_errors)
    }

    /// 后端错误的两档读数 + 首条错误的种类/消息（控制面读；T-FIX-2015992）。
    #[must_use]
    pub fn device_backend_error_counts(&self) -> Option<BackendErrorCounts> {
        self.device
            .as_ref()
            .map(OutputStreamHandle::backend_error_counts)
    }

    /// 设备腿的**完整协商结果**（T-FIX-71，「设置 → 音频」面板的状态行读它：
    #[must_use]
    pub fn device_negotiated(&self) -> Option<yeban_engine::device::NegotiatedConfig> {
        self.device.as_ref().map(|handle| *handle.negotiated())
    }

    /// 关掉设备腿（停流并异步丢掉那一代运行时，避免声卡 teardown 阻塞 UI 线程）。返回"之前是否活跃"。
    pub fn close_device(&mut self) -> bool {
        let old_health = self.device_health.take();
        let old_device = self.device.take();
        let was_active = old_device.is_some();
        if old_health.is_some() || old_device.is_some() {
            let _ = std::thread::Builder::new()
                .name("yeban-audio-close".to_owned())
                .spawn(move || {
                    drop(old_health);
                    drop(old_device);
                });
        }
        was_active
    }

    /// 设备腿的**端点健康**（T-FIX-225 / `ISS-MWTUUMJU-8BB641`）。
    #[must_use]
    pub fn device_health(&self) -> Option<EndpointHealth> {
        let Some(watch) = self.device_health.as_ref() else {
            return self.device.as_ref().map(OutputStreamHandle::poll_endpoint);
        };
        Some(watch.read().unwrap_or(EndpointHealth::Unknown))
    }

    /// 输出回调线程的实时优先级快照（T-FIX-2014087；控制面读，原子量）。
    #[must_use]
    pub fn device_rt_priority(&self) -> Option<yeban_engine::rt_priority::RtPriorityReport> {
        self.device.as_ref().map(OutputStreamHandle::rt_priority)
    }

    /// ⭐ ⭐ **把快照里的待摊平表 arm 成摊平表**（任务单 `#80`：`#79` 登记的
    /// 从工程模型提取待预热的 SFZ 轨列表与引擎采样率（纯数据投影，可在任意线程调用）。
    #[must_use]
    pub fn extract_sfz_prewarm_specs(project: &YebanProjectV1) -> (f32, Vec<SfzPrewarmSpec>) {
        match EngineSnapshot::from_project(project, 0) {
            Ok(snapshot) => {
                let engine_hz = snapshot.sample_rate() as f32;
                let specs = snapshot
                    .sfz_pending()
                    .iter()
                    .map(|(track, entry)| SfzPrewarmSpec {
                        track: *track,
                        path: entry.path().to_owned(),
                        octave_override: entry.octave_override(),
                    })
                    .collect();
                (engine_hz, specs)
            }
            Err(_) => (project.audio_config.sample_rate.hz() as f32, Vec::new()),
        }
    }

    /// 在后台线程按需预解码一批 SFZ 摊平表（同路径去重；失败静默跳过，由主线程 `reload` 正常报错）。
    #[must_use]
    pub fn prewarm_sfz_specs(
        specs: &[SfzPrewarmSpec],
        engine_hz: f32,
        project_dir: Option<&std::path::Path>,
        is_cancelled: &dyn Fn() -> bool,
    ) -> PrewarmedProjectAssets {
        let mut out = PrewarmedProjectAssets::default();
        if specs.is_empty() {
            return out;
        }
        let roots = match project_dir {
            Some(dir) => crate::sfz_load::SfzRoots::under_project(dir),
            None => crate::sfz_load::SfzRoots::none(),
        };
        let mut decoded_by_key: BTreeMap<String, SfzPlan> = BTreeMap::new();
        for spec in specs {
            if is_cancelled() {
                break;
            }
            let Ok(resolved) = crate::sfz_load::resolve_sampler_path(&spec.path, roots) else {
                continue;
            };
            let dir_key = project_dir
                .map(|dir| std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf()));
            out.sfz_resolved_paths
                .push((dir_key, spec.path.clone(), resolved.clone()));
            let key = sfz_cache_key(&resolved, spec.octave_override);
            if let Some(plan) = decoded_by_key.get(&key) {
                out.sfz_plans
                    .push((spec.track, key, engine_hz, plan.clone()));
                continue;
            }
            if let Ok((plan, _report)) = crate::sfz_load::decode_sfz_plan_with_override(
                &resolved,
                engine_hz,
                spec.octave_override,
            ) {
                crate::bridge::prewarm_sampler_display(&spec.path, spec.octave_override);
                decoded_by_key.insert(key.clone(), plan.clone());
                out.sfz_plans.push((spec.track, key, engine_hz, plan));
            }
        }
        out
    }

    /// 在后台线程预解码整份工程的 SFZ 摊平表与音频素材 PCM，消除打开工程时的 UI 线程卡顿。
    #[must_use]
    pub fn prewarm_project_assets(
        project: &YebanProjectV1,
        assets: &[(AssetHash, Vec<u8>)],
        project_dir: Option<&std::path::Path>,
        is_cancelled: &dyn Fn() -> bool,
    ) -> PrewarmedProjectAssets {
        let (engine_hz, specs) = Self::extract_sfz_prewarm_specs(project);
        let mut out = Self::prewarm_sfz_specs(&specs, engine_hz, project_dir, is_cancelled);
        if is_cancelled() {
            return out;
        }
        let target_rate = engine_hz as u32;
        let live_audio: BTreeSet<AssetHash> = project
            .clip_pool
            .values()
            .filter_map(|entry| match &entry.content {
                ClipContent::Audio { asset, .. } => Some(asset.clone()),
                _ => None,
            })
            .collect();
        if !live_audio.is_empty() && !assets.is_empty() {
            for hash in &live_audio {
                if is_cancelled() {
                    break;
                }
                if let Some((_, bytes)) = assets.iter().find(|(asset_hash, _)| asset_hash == hash) {
                    let outcome = crate::audio_inject::decode_and_shape(hash, bytes, target_rate);
                    out.audio_outcomes
                        .push((hash.clone(), target_rate, outcome));
                }
            }
        }
        #[cfg(feature = "in-process-mcp")]
        if !is_cancelled() {
            let frozen = crate::freeze_bake::frozen_tracks(project);
            if !frozen.is_empty() {
                let project_path = project_dir.map_or_else(
                    || std::path::PathBuf::from("project.yeban"),
                    |dir| dir.join("project.yeban"),
                );
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_millis() as u64)
                    .unwrap_or(0);
                let asset_map: BTreeMap<AssetHash, Vec<u8>> = assets
                    .iter()
                    .filter(|(hash, _)| live_audio.contains(hash))
                    .cloned()
                    .collect();
                for track in frozen {
                    if is_cancelled() {
                        break;
                    }
                    let Some(cache_key) =
                        crate::freeze_bake::bake_cache_key_for_track(project, track)
                    else {
                        continue;
                    };
                    if let Ok(audio) = crate::freeze_bake::bake_frozen_track(
                        project,
                        track,
                        &project_path,
                        now_ms,
                        &asset_map,
                    ) {
                        let digest = crate::freeze_bake::frozen_audio_digest(&audio);
                        out.frozen_bakes.push((track, cache_key, audio, digest));
                    }
                }
            }
        }
        for spec in crate::clap_live::all_clap_effect_specs(project) {
            if is_cancelled() {
                break;
            }
            if let Ok(live) = crate::clap_live::load_clap_effect(&spec, target_rate) {
                out.clap_live.push(live);
            }
        }
        crate::clap_live::sync_live_clap_params_from_project(project);
        for spec in crate::clap_live::all_clap_instrument_specs(project) {
            if is_cancelled() {
                break;
            }
            if let Ok(live) = crate::clap_live::load_clap_instrument(&spec, target_rate) {
                out.clap_live_instruments.push(live);
            }
        }
        if let Ok(specs) = crate::vst3_live::all_vst3_effect_specs(project) {
            for spec in specs {
                if is_cancelled() {
                    break;
                }
                if let Ok(live) = crate::vst3_live::load_vst3_effect(&spec, target_rate) {
                    out.vst3_live.push(live);
                }
            }
        }
        crate::vst3_live::sync_live_vst3_params_from_project(project);
        for spec in crate::vst3_live::all_vst3_instrument_specs(project) {
            if is_cancelled() {
                break;
            }
            if let Ok(live) = crate::vst3_live::load_vst3_instrument(&spec, target_rate) {
                out.vst3_live_instruments.push(live);
            }
        }
        out
    }

    /// 将后台线程预解码好的 SFZ 摊平表、音频素材 PCM、冻结轨烘焙音频与外部插件实例灌入本机缓存，供随后的 `reload` 直接命中。
    pub fn install_prewarmed_assets(&mut self, prewarmed: PrewarmedProjectAssets) {
        for (dir_key, raw_path, resolved) in prewarmed.sfz_resolved_paths {
            self.sfz_resolved_cache
                .insert((dir_key, raw_path), resolved);
        }
        for (track, key, engine_hz, plan) in prewarmed.sfz_plans {
            self.sfz_cache.store_prepared(track, &key, engine_hz, plan);
        }
        for (hash, target_rate, outcome) in prewarmed.audio_outcomes {
            self.audio_arm_outcomes.insert((hash, target_rate), outcome);
        }
        #[cfg(feature = "in-process-mcp")]
        for (track, cache_key, audio, digest) in prewarmed.frozen_bakes {
            self.frozen_bake_failures
                .retain(|(failed_track, _), _| *failed_track != track);
            self.frozen_bake_cache
                .insert(track, (cache_key, audio, digest));
        }
        if !prewarmed.clap_live.is_empty() {
            self.clap_arm_failures.clear();
            self.clap_live = prewarmed.clap_live;
        }
        if !prewarmed.clap_live_instruments.is_empty() {
            self.clap_inst_arm_failures.clear();
            self.clap_live_instruments = prewarmed.clap_live_instruments;
        }
        if !prewarmed.vst3_live.is_empty() {
            self.vst3_arm_failures.clear();
            self.vst3_live = prewarmed.vst3_live;
        }
        if !prewarmed.vst3_live_instruments.is_empty() {
            self.vst3_inst_arm_failures.clear();
            self.vst3_live_instruments = prewarmed.vst3_live_instruments;
        }
    }

    fn embedded_sfz_snapshot(
        &self,
        project: &YebanProjectV1,
    ) -> crate::sfz_load::EmbeddedSfzSnapshot {
        let source = self.audio_asset_source.as_ref();
        crate::sfz_load::EmbeddedSfzSnapshot::from_project_and_assets(
            &project.embedded_samples,
            |hash| source.and_then(|load| load(hash)).map(std::sync::Arc::new),
        )
    }

    fn arm_pending_sfz_into_snapshot(
        &mut self,
        snapshot: EngineSnapshot,
        project: &YebanProjectV1,
    ) -> Result<EngineSnapshot, EngineHostError> {
        let engine_hz = snapshot.sample_rate() as f32;
        let embedded = self.embedded_sfz_snapshot(project);
        let project_dir = self.project_dir.clone();
        let roots = match project_dir.as_deref() {
            Some(dir) => crate::sfz_load::SfzRoots::under_project(dir),
            None => crate::sfz_load::SfzRoots::none(),
        };
        let pending: Vec<(EntityId, String, Option<i32>)> = snapshot
            .sfz_pending()
            .iter()
            .map(|(track, entry)| (*track, entry.path().to_owned(), entry.octave_override()))
            .collect();
        let live: BTreeSet<EntityId> = pending.iter().map(|(track, _, _)| *track).collect();
        self.sfz_cache.retain_tracks(&live);
        if pending.is_empty() {
            return Ok(snapshot);
        }
        let mut prebuilt: BTreeMap<EntityId, SfzPlan> = BTreeMap::new();
        for (track, path, octave_override) in pending {
            // 内嵌优先：绑定登记在 embedded_samples 时，SFZ 文本与样本只从容器/CAS
            // 读取（与 render_master 同一快照优先级），外部原文件改名不再影响引擎装载。
            let embedded_token = embedded.cache_token(&path);
            let (resolved, use_embedded) = match embedded_token {
                Some(token) => (std::path::PathBuf::from(token), true),
                None => {
                    let cache_key = (project_dir.clone(), path.clone());
                    let resolved = if let Some(cached) = self.sfz_resolved_cache.get(&cache_key) {
                        cached.clone()
                    } else {
                        let resolved = crate::sfz_load::resolve_sampler_path(&path, roots)
                            .map_err(|error| {
                                crate::sfz_load::with_track_context(
                                    SfzLoadError::Read(error.to_string()),
                                    track,
                                    None,
                                )
                            })?;
                        self.sfz_resolved_cache.insert(cache_key, resolved.clone());
                        resolved
                    };
                    (resolved, false)
                }
            };
            let key = sfz_cache_key(&resolved, octave_override);
            let plan = self
                .sfz_cache
                .get_or_prepare(track, &key, engine_hz, |_key, hz| {
                    let decoded = if use_embedded {
                        crate::sfz_load::decode_embedded_sfz_plan(
                            &embedded,
                            &path,
                            hz,
                            octave_override,
                        )
                        .map(|(plan, _report)| plan)
                    } else {
                        crate::sfz_load::decode_sfz_plan_with_override(
                            &resolved,
                            hz,
                            octave_override,
                        )
                        .map(|(plan, _report)| plan)
                    };
                    decoded.map_err(|error| crate::sfz_load::with_track_context(error, track, None))
                })?;
            prebuilt.insert(track, (*plan).clone());
        }
        let (snapshot, _reports) =
            crate::sfz_load::arm_pending_sfz(snapshot, engine_hz, prebuilt, roots)?;
        Ok(snapshot)
    }

    /// ⭐ **接上资产字节的只读来源**（`AssetHash ⇒ 会话 CAS 池里的字节`；控制线程）。
    pub fn set_audio_asset_source(&mut self, source: AudioAssetSource) {
        self.audio_asset_source = Some(source);
    }

    /// 是否接上了资产字节来源（没有 ⇒ 音频片段会被逐条记为"跳过"）。
    #[must_use]
    pub const fn has_audio_asset_source(&self) -> bool {
        self.audio_asset_source.is_some()
    }

    /// ⭐ **带真实 IR 解析的实时快照投影**（P1 实时侧）。
    ///
    /// 卷积设备的 `ir_asset` 哈希经会话资产池解析成 WAV/AIFF 字节后烘焙成真实 IR，
    /// 与离线渲染同口径。资产池未接上或哈希无效时回退到合成 IR（不影响播放）。
    ///
    /// `source` 单独作为参数而非 `&self`，是为了让已可变借用 `runtime` / `audition_branch`
    /// 的调用点也能用（字段名级借用，不与整体借用冲突）。
    fn project_snapshot_with_ir(
        project: &YebanProjectV1,
        revision: u64,
        source: Option<&AudioAssetSource>,
    ) -> Result<EngineSnapshot, EngineHostError> {
        let ir_resolver = |hash: &str| {
            let asset = AssetHash::parse(hash).ok()?;
            let source = source?;
            source(&asset)
        };
        EngineSnapshot::from_project_with_ir(project, revision, &ir_resolver)
            .map_err(EngineHostError::Snapshot)
    }

    /// ⭐ **最近一次注入的读数**（任务单 `#136` 的判据入口）。
    #[must_use]
    pub const fn audio_clip_report(&self) -> &AudioClipReport {
        &self.audio_report
    }

    /// ⭐ **最近一次冻结烘焙的读数**（T-FIX-2005088 的判据入口）。
    #[must_use]
    pub const fn frozen_bake_report(&self) -> &FrozenBakeReport {
        &self.frozen_bake_report
    }

    /// 首冻被 `Deferred` 时登记目标轨：等异步烘焙写入最终报告后再向 GUI 报完成或跳过。
    pub fn watch_deferred_freeze_bake(&mut self, track: EntityId) {
        self.pending_freeze_bake_announcements.insert(track);
    }

    /// 取走已落终态的异步冻结烘焙通知（GUI 心跳消费，一次清空）。
    #[must_use]
    pub fn take_deferred_freeze_bake_notices(&mut self) -> Vec<FrozenBakeNotice> {
        std::mem::take(&mut self.deferred_freeze_bake_notices)
    }

    /// 把已登记轨的异步终态转成通知：跳过带原因，成功无原因；已解冻/不在报告的安静丢弃。
    fn settle_deferred_freeze_bake_notices(&mut self, report: &FrozenBakeReport) {
        if self.pending_freeze_bake_announcements.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_freeze_bake_announcements);
        for track in pending {
            if let Some(skip) = report.skipped.iter().find(|skip| skip.track == track) {
                self.deferred_freeze_bake_notices.push(FrozenBakeNotice {
                    track,
                    skipped_reason: Some(skip.reason.clone()),
                });
            } else if report.baked.iter().any(|baked| baked.track == track) {
                self.deferred_freeze_bake_notices.push(FrozenBakeNotice {
                    track,
                    skipped_reason: None,
                });
            }
        }
    }

    /// 打开/关闭诊断输出（默认关闭静默，保持既有 CLI 行为）。
    pub fn set_quiet_diagnostics(&mut self, quiet: bool) {
        self.quiet_diagnostics = quiet;
    }

    /// 音频解码缓存的读数（`decodes` / `hits` / 回收与上限计数）。
    #[must_use]
    pub fn audio_cache_readings(&self) -> AudioCacheReadings {
        self.audio_cache.readings()
    }

    /// ⭐ ⭐ **第 1.3 步：枚举 `clip_pool` 的音频素材 ⇒ 注入快照**（任务单 `#136`／`#138`）。
    #[must_use]
    fn arm_audio_clips_into_snapshot(
        &mut self,
        project: &YebanProjectV1,
        snapshot: EngineSnapshot,
    ) -> EngineSnapshot {
        let live: BTreeSet<AssetHash> = project
            .clip_pool
            .values()
            .filter_map(|entry| match &entry.content {
                ClipContent::Audio { asset, .. } => Some(asset.clone()),
                _ => None,
            })
            .collect();
        self.audio_cache.begin_revision();
        self.audio_cache.retain_live(&live);
        let target_rate = snapshot.sample_rate();
        let mut report = AudioClipReport {
            revision: snapshot.revision(),
            ..AudioClipReport::default()
        };
        let mut snapshot = snapshot;
        for asset in &live {
            let attached_before = snapshot.audio_pcm_spans();
            match self.audio_cache.lookup_or_outcome(
                asset,
                self.audio_asset_source.as_ref(),
                target_rate,
                &mut self.audio_arm_outcomes,
            ) {
                Ok(lookup) => {
                    let frames = lookup.pcm.frames();
                    let channels = lookup.pcm.channels();
                    let sample_rate = lookup.pcm.sample_rate();
                    let source_sample_rate = lookup.source_sample_rate;
                    let source_frames = lookup.source_frames;
                    let resampled = lookup.resampled;
                    let from_cache = lookup.from_cache;
                    match snapshot.attach_audio_asset_with_transforms(
                        asset,
                        lookup.pcm,
                        &mut self.audio_transform_cache,
                    ) {
                        Ok(()) => {
                            let attached =
                                snapshot.audio_pcm_spans().saturating_sub(attached_before);
                            report.injected_assets = report.injected_assets.saturating_add(1);
                            report.spans_attached = report.spans_attached.saturating_add(attached);
                            if resampled {
                                report.resampled_assets = report.resampled_assets.saturating_add(1);
                            }
                            report.assets.push(AudioClipInjection {
                                asset: asset.clone(),
                                frames,
                                channels,
                                sample_rate,
                                source_sample_rate,
                                source_frames,
                                resampled,
                                spans_attached: attached,
                                from_cache,
                            });
                        }
                        Err(error) => report.skipped.push(AudioClipSkip {
                            asset: asset.as_str().to_owned(),
                            reason: error.to_string(),
                        }),
                    }
                }
                Err(reason) => report.skipped.push(AudioClipSkip {
                    asset: asset.as_str().to_owned(),
                    reason,
                }),
            }
        }
        let required_transforms = snapshot.audio_transform_keys(target_rate);
        self.audio_transform_cache
            .retain(|key, _| required_transforms.contains(key));
        self.audio_transform_failures
            .retain(|key, _| required_transforms.contains(key));
        report.cache = self.audio_cache.readings();
        if !report.is_empty() && !self.quiet_diagnostics {
            eprintln!("[yeban-app] {}", report.summary());
            for line in report.asset_lines() {
                eprintln!("[yeban-app] {line}");
            }
            for skip in &report.skipped {
                eprintln!(
                    "[yeban-app] 音频片段注入跳过: asset {}：{}",
                    skip.asset, skip.reason
                );
            }
        }
        self.audio_report = report;
        snapshot
    }

    /// 烘焙渲染的工程路径（`render::build` 的 `project_path` 实参）。
    #[cfg(feature = "in-process-mcp")]
    fn bake_project_path(&self) -> PathBuf {
        if let Some(path) = &self.project_path {
            return path.clone();
        }
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("untitled.yeban")
    }

    /// 烘焙要的原始资产字节表（`ClipContent::Audio` 的哈希 ⇒ 会话 CAS 池字
    #[cfg(feature = "in-process-mcp")]
    fn bake_asset_map(&self, project: &YebanProjectV1) -> BTreeMap<AssetHash, Vec<u8>> {
        let source = some_or_return!(self.audio_asset_source.as_ref(), BTreeMap::new());
        project
            .clip_pool
            .values()
            .filter_map(|entry| match &entry.content {
                ClipContent::Audio { asset, .. } => Some(asset.clone()),
                _ => None,
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|asset| source(&asset).map(|bytes| (asset, bytes)))
            .collect()
    }

    /// ⭐ ⭐ **第 1.4 步：枚举已冻结轨 ⇒ 烘焙 ⇒ 注入快照**（T-FIX-2005088）。
    #[cfg(feature = "in-process-mcp")]
    fn arm_frozen_tracks_into_snapshot(
        &mut self,
        project: &YebanProjectV1,
        snapshot: EngineSnapshot,
    ) -> EngineSnapshot {
        let frozen = crate::freeze_bake::frozen_tracks(project);
        let mut report = FrozenBakeReport {
            revision: snapshot.revision(),
            ..FrozenBakeReport::default()
        };
        self.frozen_bake_cache
            .retain(|track, _| frozen.contains(track));
        if frozen.is_empty() {
            self.settle_deferred_freeze_bake_notices(&report);
            self.frozen_bake_report = report;
            return snapshot;
        }
        let project_path = self.bake_project_path();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or(0);
        let mut lazy_assets: Option<BTreeMap<AssetHash, Vec<u8>>> = None;
        let mut snapshot = snapshot;
        for track in &frozen {
            let cache_key = crate::freeze_bake::bake_cache_key_for_track(project, *track);
            if let Some(key) = &cache_key
                && let Some((cached_key, audio, cached_digest)) = self.frozen_bake_cache.get(track)
                && cached_key == key
            {
                let audio = audio.clone();
                let frames = audio.frames();
                let digest = cached_digest.clone();
                match snapshot.insert_frozen_audio(*track, audio) {
                    Ok(()) => {
                        report.from_cache = report.from_cache.saturating_add(1);
                        report.baked.push(FrozenBakeInjection {
                            track: *track,
                            frames,
                            digest,
                            from_cache: true,
                        });
                    }
                    Err(error) => {
                        report.skipped.push(FrozenBakeSkip {
                            track: *track,
                            reason: error.to_string(),
                        });
                    }
                }
                continue;
            }
            if let Some(key) = &cache_key
                && let Some(reason) = self.frozen_bake_failures.get(&(*track, key.clone()))
            {
                report.skipped.push(FrozenBakeSkip {
                    track: *track,
                    reason: reason.clone(),
                });
                continue;
            }
            let assets = lazy_assets.get_or_insert_with(|| self.bake_asset_map(project));
            match crate::freeze_bake::bake_frozen_track(
                project,
                *track,
                &project_path,
                now_ms,
                assets,
            ) {
                Ok(audio) => {
                    let frames = audio.frames();
                    let digest = crate::freeze_bake::frozen_audio_digest(&audio);
                    match snapshot.insert_frozen_audio(*track, audio.clone()) {
                        Ok(()) => {
                            if let Some(key) = &cache_key {
                                self.frozen_bake_cache
                                    .insert(*track, (key.clone(), audio, digest.clone()));
                            }
                            report.baked.push(FrozenBakeInjection {
                                track: *track,
                                frames,
                                digest,
                                from_cache: false,
                            });
                        }
                        Err(error) => report.skipped.push(FrozenBakeSkip {
                            track: *track,
                            reason: error.to_string(),
                        }),
                    }
                }
                Err(error) => report.skipped.push(FrozenBakeSkip {
                    track: *track,
                    reason: error.to_string(),
                }),
            }
        }
        if !report.is_empty() && !self.quiet_diagnostics {
            eprintln!("[yeban-app] {}", report.summary());
            for skip in &report.skipped {
                eprintln!(
                    "[yeban-app] 冻结烘焙跳过: track {}：{}",
                    skip.track.to_canonical_string(),
                    skip.reason
                );
            }
        }
        self.settle_deferred_freeze_bake_notices(&report);
        self.frozen_bake_report = report;
        snapshot
    }

    /// 未编译进程内 MCP 的构建没有烘焙器：冻结轨回退 live 声源（与烘焙失败
    #[cfg(not(feature = "in-process-mcp"))]
    fn arm_frozen_tracks_into_snapshot(
        &mut self,
        _project: &YebanProjectV1,
        snapshot: EngineSnapshot,
    ) -> EngineSnapshot {
        snapshot
    }

    /// **重建引擎**：投影新快照 → 建新队列 → 推 `quanta` 个量子 → 交还消费端。
    pub fn reload(
        &mut self,
        project: &YebanProjectV1,
        quanta: u64,
    ) -> Result<EngineRebuild, EngineHostError> {
        self.drain_arm_outcomes();
        self.sfz_arm_failures.clear();
        let generation = self.generation.saturating_add(1);
        let revision = self.snapshot_revision.saturating_add(1);
        let snapshot =
            Self::project_snapshot_with_ir(project, revision, self.audio_asset_source.as_ref())?;
        let snapshot = self.arm_pending_sfz_into_snapshot(snapshot, project)?;
        let snapshot = self.arm_audio_clips_into_snapshot(project, snapshot);
        let (snapshot, clap_live) =
            crate::clap_live::arm_all_clap_effects(project, snapshot, &self.clap_live)
                .map_err(EngineHostError::ExternalPlugin)?;
        let (snapshot, clap_live_instruments) = crate::clap_live::arm_all_clap_instruments(
            project,
            snapshot,
            &self.clap_live_instruments,
        )
        .map_err(EngineHostError::ExternalPlugin)?;
        let (snapshot, vst3_live) =
            crate::vst3_live::arm_all_vst3_effects(project, snapshot, &self.vst3_live)
                .map_err(EngineHostError::ExternalPlugin)?;
        let (snapshot, vst3_live_instruments) = crate::vst3_live::arm_all_vst3_instruments(
            project,
            snapshot,
            &self.vst3_live_instruments,
        )
        .map_err(EngineHostError::ExternalPlugin)?;
        let snapshot = self.arm_frozen_tracks_into_snapshot(project, snapshot);
        let tracks = snapshot.tracks().len();
        let channels = snapshot.channels().max(1);

        self.close_device();

        let sfz_warm: Vec<(yeban_model::EntityId, SfzPlan)> = snapshot
            .sfz()
            .iter()
            .map(|(track, plan)| (*track, plan.clone()))
            .collect();
        let track_ids: Vec<yeban_model::EntityId> = snapshot.tracks().keys().copied().collect();
        let sample_rate = snapshot.sample_rate();
        let slot = SnapshotSlot::new(snapshot);
        let FreshRuntime {
            mut runtime,
            retire,
            events,
            mirror,
            stats_mirror,
            collector,
        } = fresh_runtime(&slot, tracks);
        if let Some(workers) = self.parallel_workers {
            runtime.set_parallel_workers(workers);
        }
        runtime.restore_control_change_state(self.control_change);
        for track in &track_ids {
            runtime.reserve_sfx_slot(sample_rate, *track);
        }
        for (track, plan) in &sfz_warm {
            runtime.warm_sfz_buses(*track, plan.prepared(), DEFAULT_BLOCK_FRAMES);
        }
        if !sfz_warm.is_empty() {
            let _ = yeban_engine::dfd::DfdStreamer::shared();
        }

        let mut output = vec![0.0_f32; DEFAULT_BLOCK_FRAMES * usize::from(channels)];
        for _ in 0..quanta {
            runtime.process_quantum(&mut output, channels);
        }
        let stats = runtime.stats();
        let track_slots = runtime.track_slots();

        self.sync_monitor_controls(&runtime);
        self.sync_input_monitor_controls(&mut runtime);
        self.carry_input_monitor_handover(&mut runtime);
        self.restore_band_solo(&mut runtime);

        self.audition_branch = None;
        self.slot = Some(slot);
        self.runtime = Some(runtime);
        self.retire = Some(retire);
        self.last_retire_drain_quanta = None;
        self.retire_drained_observed = 0;
        self.events = Some(events);
        self.transport_mirror = Some(mirror);
        self.stats_mirror = Some(stats_mirror);
        self.pending_expectation = None;
        self.generation = generation;
        self.clap_live = clap_live;
        self.clap_live_instruments = clap_live_instruments;
        self.vst3_live = vst3_live;
        self.vst3_live_instruments = vst3_live_instruments;
        self.vst3_notice_seen = crate::vst3_live::Vst3LiveStatus::Healthy;
        self.snapshot_revision = revision;
        // T-FIX-2017774：增量发布要拿上一版工程做差分，reader 只能读当前版，
        // 故无论是否注入 reader 都缓存上一版；旧门控使生产环境 last_project
        // 恒为 None，增量路径永不命中，每次编辑都全量重建快照+全 arm 链。
        self.last_project = Some(std::sync::Arc::new(project.clone()));
        self.automation_last_values.clear();
        self.automation_plan_mark = None;
        self.wall_clock_pump_last = None;
        self.wall_clock_pump_debt_frames = 0.0;
        self.last_mark = None;
        self.drain_retired();

        let transport = self.transport();

        let track_drops = stats.track_drops;
        if track_drops > 0 {
            crate::etr!(
                "引擎轨道槽不足：{} 条轨未获槽位（track_slots={}，工程轨数={}），超上限的轨道将无声",
                track_drops,
                track_slots,
                tracks
            );
        }
        let insert_pool_drops = stats.insert_reverb_capacity_drops
            + stats.insert_convolution_capacity_drops
            + stats.insert_delay_capacity_drops;
        if insert_pool_drops > 0 {
            crate::etr!(
                "引擎插入器件池槽位不足：{} 个重型插入器件未获槽位（混响/卷积/延迟池按工程轨数与 lane 组数动态分配），超限器件将旁路无声",
                insert_pool_drops
            );
        }
        let rebuild = EngineRebuild {
            generation: self.generation,
            revision,
            tracks,
            track_slots,
            track_drops,
            quanta: stats.quanta,
            meter_bulk_publishes: stats.meter_bulk_publishes,
            meter_frames: stats.meter_frames,
            meter_capacity_drops: stats.meter_capacity_drops,
            transport,
            collector,
        };
        debug_assert_eq!(
            rebuild.meter_bulk_publishes, rebuild.quanta,
            "引擎的结构性契约: 每量子恰好一次电平批量发布 [ROAD-M2-007]"
        );
        Ok(rebuild)
    }

    /// **把这一代引擎交给真实声卡**（`yeban_engine::device`；`ROAD-M2-001` 的接线那一半）。
    pub fn open_device(
        &mut self,
        config: EngineConfig,
    ) -> Result<(DeviceOpening, MeterCollector), EngineHostError> {
        self.open_device_on(config, None)
    }

    /// ⭐ **阶段 1（UI 线程 O(1) 捕获）**：只捕获快照 `Arc` 与原子控制句柄，把
    /// `fresh_runtime`、交接 `process_quantum` 和声卡流打开全部下沉到 [`DeviceOpenTask::execute`]
    /// 后台线程（ISS-MY1QDJ0R-00CE27 / ISS-MY1QDGT5-D3DBDA）。
    pub fn prepare_device_open(
        &mut self,
        config: EngineConfig,
        device_name: Option<String>,
    ) -> Result<(DeviceOpenTask, PendingDeviceCommit), EngineHostError> {
        let current_snapshot = some_or_return!(
            self.slot.as_ref().map(|slot| slot.current()),
            Err(EngineHostError::NoEngine)
        );
        let before = self.transport();
        let input_monitor_handover = self.take_input_monitor_handover_pair();
        if let Some(tap) = self.input_monitor_tap.as_ref() {
            tap.set_controls(std::sync::Arc::clone(&self.input_monitor_controls));
        }

        Ok((
            DeviceOpenTask {
                config,
                device_name,
                current_snapshot,
                before,
                control_change: self.control_change,
                desired_band_solo: self.desired_band_solo,
                parallel_workers: self.parallel_workers,
                monitor_controls_src: std::sync::Arc::clone(&self.monitor_controls),
                input_monitor_controls: std::sync::Arc::clone(&self.input_monitor_controls),
                input_monitor_handover,
            },
            PendingDeviceCommit { config },
        ))
    }

    /// ⭐ **阶段 3（UI 线程快速提交）**：把后台线程打开并完成运行时交接的 [`OpenedDevice`] 接管到宿主，
    /// 并将旧声卡流的析构移到后台线程，避免切换音频设备时旧流 teardown 阻塞 UI。
    pub fn commit_opened_device(
        &mut self,
        pending: PendingDeviceCommit,
        opened: OpenedDevice,
    ) -> (DeviceOpening, MeterCollector) {
        let handle = opened.handle;
        let negotiated = *handle.negotiated();
        let device_name = handle.device_name().to_owned();
        let negotiation_trace = handle.negotiation_trace().to_vec();

        let old_health = self.device_health.take();
        let old_device = self.device.take();
        if old_health.is_some() || old_device.is_some() {
            let _ = std::thread::Builder::new()
                .name("yeban-audio-close".to_owned())
                .spawn(move || {
                    drop(old_health);
                    drop(old_device);
                });
        }

        opened.monitor_controls.copy_from(&self.monitor_controls);
        self.monitor_controls = opened.monitor_controls;
        self.audition_branch = Some(opened.clip_branch);
        self.runtime = None;
        self.slot = Some(opened.new_slot);
        self.events = Some(opened.events);
        self.transport_mirror = Some(opened.mirror);
        self.pending_expectation = None;
        self.stats_mirror = Some(opened.stats_mirror);
        self.retire = Some(opened.retire);
        self.last_retire_drain_quanta = None;
        self.retire_drained_observed = 0;
        let endpoint_probe = handle.endpoint_probe();
        self.device = Some(handle);
        self.device_health = Some(DeviceHealthWatch::start(endpoint_probe));
        self.automation_last_values.clear();
        self.automation_plan_mark = None;
        self.wall_clock_pump_last = None;
        self.wall_clock_pump_debt_frames = 0.0;
        (
            DeviceOpening {
                device_name,
                channels: negotiated.channels,
                sample_rate: negotiated.sample_rate,
                source_rate: negotiated.source_rate,
                share_mode: negotiated.share_mode,
                fixed_block_accepted: negotiated.fixed_block_accepted,
                block_frames: pending.config.block_frames,
                carryover_quanta: opened.carryover_quanta,
                carryover_position_ticks: opened.before.position_ticks,
                carryover_state: opened.before.state,
                negotiation_trace,
            },
            opened.collector,
        )
    }

    /// ⭐ **按名开设备腿**（T-FIX-71）：与 [`Self::open_device`] 的唯一差别是
    pub fn open_device_on(
        &mut self,
        config: EngineConfig,
        device_name: Option<&str>,
    ) -> Result<(DeviceOpening, MeterCollector), EngineHostError> {
        let (task, commit) = self.prepare_device_open(config, device_name.map(str::to_owned))?;
        let handle = task.execute()?;
        Ok(self.commit_opened_device(commit, handle))
    }

    /// 上一次成功发布到引擎的编辑标记（供调用方按 `CommitGraph` 提取单步混音标量差分提示）。
    #[must_use]
    pub const fn last_published_mark(&self) -> Option<EditMark> {
        self.last_mark
    }

    /// 判断 `prev -> next` 过渡是否完全由纯轨混音标量操作（音量/声相/静音/独奏/极性）构成；
    /// 若是，返回受影响轨道 ID 列表供 `EngineSnapshot::apply_mixer_scalar_update` 零全树扫描更新。
    #[must_use]
    pub fn mixer_scalar_changed_tracks_between(
        graph: &yeban_model::CommitGraph,
        prev: EditMark,
        next: EditMark,
    ) -> Option<Vec<EntityId>> {
        fn mixer_scalar_track(op: &yeban_model::Op) -> Option<EntityId> {
            match op {
                yeban_model::Op::SetParam {
                    target:
                        yeban_model::AutomationTarget::TrackVolume { track_id }
                        | yeban_model::AutomationTarget::TrackPan { track_id },
                    ..
                }
                | yeban_model::Op::SetTrackMute { track_id, .. }
                | yeban_model::Op::SetTrackSolo { track_id, .. }
                | yeban_model::Op::SetTrackSoloSafe { track_id, .. }
                | yeban_model::Op::SetTrackPolarity { track_id, .. } => Some(*track_id),
                _ => None,
            }
        }

        let mut tracks: Vec<EntityId> = Vec::new();
        let mut push_unique = |id: EntityId| {
            if !tracks.contains(&id) {
                tracks.push(id);
            }
        };

        // 1) 正向追加单次提交（最高频：拖推子/声相/M/S/极性/双击复位）
        if prev.undone == 0
            && next.undone == 0
            && let Some(next_head) = next.head
            && let Some(commit) = graph.commits.get(&next_head)
            && commit.first_parent() == prev.head
            && !commit.ops.is_empty()
        {
            for stamped in &commit.ops {
                push_unique(mixer_scalar_track(&stamped.op)?);
            }
            return Some(tracks);
        }

        // 2) 同分支头上的撤销 / 重做（Ctrl+Z / Ctrl+Y）：取 [lo, hi) 范围内的反向/正向 ops
        if prev.head == next.head
            && prev.undone != next.undone
            && let Some(head) = next.head
        {
            let lo = prev.undone.min(next.undone);
            let hi = prev.undone.max(next.undone);
            if hi - lo > 64 {
                return None;
            }
            let mut cursor = Some(head);
            let mut seen = 0usize;
            while seen < hi {
                let id = cursor?;
                let commit = graph.commits.get(&id)?;
                for stamped in commit.ops.iter().rev() {
                    if seen >= lo && seen < hi {
                        push_unique(mixer_scalar_track(&stamped.op)?);
                    }
                    seen += 1;
                    if seen >= hi {
                        break;
                    }
                }
                cursor = commit.first_parent();
            }
            return (!tracks.is_empty()).then_some(tracks);
        }

        None
    }

    /// **增量发布**：把 `project` 投影成一份新快照，经 `SnapshotSlot::publish_arc`
    pub fn publish_project(
        &mut self,
        project: &YebanProjectV1,
        mark: EditMark,
    ) -> Result<PublishOutcome, EngineHostError> {
        self.publish_project_impl(project, None, mark, None)
    }

    /// **零二次克隆的增量发布**：调用方已持有 `Arc<YebanProjectV1>`（如心跳线程快照）时，
    /// 直接缓存 `Arc` 作为下次增量差分基准，省去整份 `YebanProjectV1::clone()`。
    pub fn publish_project_arc(
        &mut self,
        project: std::sync::Arc<YebanProjectV1>,
        mark: EditMark,
    ) -> Result<PublishOutcome, EngineHostError> {
        self.publish_project_arc_with_hint(project, mark, None)
    }

    /// 同 [`Self::publish_project_arc`]，并可选携带来自 `CommitGraph` 的纯混音标量变更轨列表，
    /// 命中时完全跳过 `clip_pool` / 设备链全树深比较（32 轨工程 >300× 加速）。
    pub fn publish_project_arc_with_hint(
        &mut self,
        project: std::sync::Arc<YebanProjectV1>,
        mark: EditMark,
        mixer_tracks_hint: Option<&[EntityId]>,
    ) -> Result<PublishOutcome, EngineHostError> {
        let project_ref = std::sync::Arc::clone(&project);
        self.publish_project_impl(&project_ref, Some(project), mark, mixer_tracks_hint)
    }

    fn publish_project_impl(
        &mut self,
        project: &YebanProjectV1,
        owned_arc: Option<std::sync::Arc<YebanProjectV1>>,
        mark: EditMark,
        mixer_tracks_hint: Option<&[EntityId]>,
    ) -> Result<PublishOutcome, EngineHostError> {
        let slot = some_or_return!(
            self.slot.as_ref().map(std::sync::Arc::clone),
            Err(EngineHostError::NoEngine)
        );
        let _ = self.drain_arm_outcomes();
        let revision = self.snapshot_revision.saturating_add(1);
        if self.deferred_mark.is_none()
            && let Some(tracks) = mixer_tracks_hint
            && let Some(current) = self.current_snapshot()
            && let Some(updated) = current.apply_mixer_scalar_update(project, tracks, revision)
        {
            let published = std::sync::Arc::new(updated);
            slot.publish_arc(std::sync::Arc::clone(&published));
            self.snapshot_revision = revision;
            self.last_mark = Some(mark);
            self.deferred_mark = None;
            self.last_project =
                Some(owned_arc.unwrap_or_else(|| std::sync::Arc::new(project.clone())));
            return Ok(PublishOutcome::Published(revision));
        }
        if self.deferred_mark.is_none()
            && let Some(prev) = self.last_project.as_deref()
            && let Some(current) = self.current_snapshot()
            && let Some(updated) = current.try_incremental_midi_update(prev, project, revision)
        {
            let published = std::sync::Arc::new(updated);
            slot.publish_arc(std::sync::Arc::clone(&published));
            self.snapshot_revision = revision;
            self.last_mark = Some(mark);
            self.deferred_mark = None;
            // T-FIX-2017774：增量发布要拿上一版工程做差分，reader 只能读当前版，
            // 故无论是否注入 reader 都缓存上一版；旧门控使生产环境 last_project
            // 恒为 None，增量路径永不命中，每次编辑都全量重建快照+全 arm 链。
            self.last_project =
                Some(owned_arc.unwrap_or_else(|| std::sync::Arc::new(project.clone())));
            return Ok(PublishOutcome::Published(revision));
        }
        let snapshot =
            Self::project_snapshot_with_ir(project, revision, self.audio_asset_source.as_ref())?;
        if self.arm_precheck(&snapshot, project)? {
            self.deferred_mark = Some(mark);
            return Ok(PublishOutcome::Deferred);
        }
        let snapshot = self.arm_pending_sfz_into_snapshot(snapshot, project)?;
        let snapshot = self.arm_audio_clips_into_snapshot(project, snapshot);
        let (snapshot, clap_live) =
            crate::clap_live::arm_all_clap_effects(project, snapshot, &self.clap_live)
                .map_err(EngineHostError::ExternalPlugin)?;
        let (snapshot, clap_live_instruments) = crate::clap_live::arm_all_clap_instruments(
            project,
            snapshot,
            &self.clap_live_instruments,
        )
        .map_err(EngineHostError::ExternalPlugin)?;
        let (snapshot, vst3_live) =
            crate::vst3_live::arm_all_vst3_effects(project, snapshot, &self.vst3_live)
                .map_err(EngineHostError::ExternalPlugin)?;
        let (snapshot, vst3_live_instruments) = crate::vst3_live::arm_all_vst3_instruments(
            project,
            snapshot,
            &self.vst3_live_instruments,
        )
        .map_err(EngineHostError::ExternalPlugin)?;
        let snapshot = self.arm_frozen_tracks_into_snapshot(project, snapshot);
        let published = std::sync::Arc::new(snapshot);
        slot.publish_arc(std::sync::Arc::clone(&published));
        if let Some(runtime) = self.runtime.as_deref_mut() {
            let sample_rate = published.sample_rate();
            for &track in published.tracks().keys() {
                runtime.reserve_sfx_slot(sample_rate, track);
            }
            for (&track, plan) in published.sfz() {
                runtime.warm_sfz_buses(track, plan.prepared(), DEFAULT_BLOCK_FRAMES);
            }
        }
        self.snapshot_revision = revision;
        self.clap_live = clap_live;
        self.clap_live_instruments = clap_live_instruments;
        self.vst3_live = vst3_live;
        self.vst3_live_instruments = vst3_live_instruments;
        self.last_mark = Some(mark);
        self.deferred_mark = None;
        // T-FIX-2017774：增量发布要拿上一版工程做差分，reader 只能读当前版，
        // 故无论是否注入 reader 都缓存上一版；旧门控使生产环境 last_project
        // 恒为 None，增量路径永不命中，每次编辑都全量重建快照+全 arm 链。
        self.last_project = Some(owned_arc.unwrap_or_else(|| std::sync::Arc::new(project.clone())));
        Ok(PublishOutcome::Published(revision))
    }

    /// ⭐ T-FIX-748：**瞬态节拍器计划覆盖**（只为预备拍发声）。
    pub fn publish_metronome_override(
        &mut self,
        plan: Option<MetronomePlan>,
    ) -> Result<u64, EngineHostError> {
        let slot = some_or_return!(
            self.slot.as_ref().map(std::sync::Arc::clone),
            Err(EngineHostError::NoEngine)
        );
        let current = some_or_return!(self.current_snapshot(), Err(EngineHostError::NoEngine));
        let revision = self.snapshot_revision.saturating_add(1);
        let snapshot = (*current)
            .clone()
            .with_metronome(plan)
            .with_revision(revision);
        slot.publish_arc(std::sync::Arc::new(snapshot));
        self.snapshot_revision = revision;
        Ok(revision)
    }

    /// ⭐ **回收后台装载结果**（P0-7）：摊平表 ⇒ 入 [`SfzPlanCache`]；返回本次回收条数。
    fn drain_arm_outcomes(&mut self) -> usize {
        let outcomes = self.arm_worker.drain();
        let count = outcomes.len();
        for outcome in outcomes {
            match outcome {
                ArmOutcome::Sfz {
                    track,
                    key,
                    hz_bits,
                    result,
                } => {
                    if matches!(&result, Err(SfzLoadError::Cancelled(_))) {
                        continue;
                    }
                    match result {
                        Ok(plan) => {
                            self.sfz_cache.store_prepared(
                                track,
                                &key,
                                f32::from_bits(hz_bits),
                                *plan,
                            );
                        }
                        Err(error) => {
                            self.sfz_arm_failures.insert((track, key, hz_bits), error);
                        }
                    }
                }
                ArmOutcome::Audio {
                    hash,
                    target_rate,
                    outcome,
                } => {
                    self.audio_arm_outcomes.insert((hash, target_rate), outcome);
                }
                ArmOutcome::AudioTransform { key, result } => match result {
                    Ok(pcm) => {
                        self.audio_transform_failures.remove(&key);
                        self.audio_transform_cache.insert(key, pcm);
                    }
                    Err(reason) => {
                        self.audio_transform_cache.remove(&key);
                        self.audio_transform_failures.insert(key, reason);
                    }
                },
                #[cfg(feature = "in-process-mcp")]
                ArmOutcome::FreezeBake {
                    track,
                    cache_key,
                    result,
                } => match result {
                    Ok((audio, digest)) => {
                        self.frozen_bake_failures
                            .retain(|(failed_track, _), _| *failed_track != track);
                        self.frozen_bake_cache
                            .insert(track, (cache_key, audio, digest));
                    }
                    Err(reason) => {
                        self.frozen_bake_failures.insert((track, cache_key), reason);
                    }
                },
                ArmOutcome::ClapEffect {
                    track,
                    key,
                    sample_rate,
                    result,
                } => match result {
                    Ok(live) => {
                        self.clap_arm_failures.remove(&(
                            live.1.track(),
                            live.0.clone(),
                            sample_rate,
                        ));
                        self.clap_live
                            .retain(|(k, s)| !(k == &live.0 && s.track() == live.1.track()));
                        self.clap_live.push(live);
                    }
                    Err(reason) => {
                        self.clap_arm_failures
                            .insert((track, key, sample_rate), reason);
                    }
                },
                ArmOutcome::Vst3Effect {
                    track,
                    key,
                    sample_rate,
                    result,
                } => match result {
                    Ok(live) => {
                        self.vst3_arm_failures.remove(&(
                            live.1.track(),
                            live.0.clone(),
                            sample_rate,
                        ));
                        self.vst3_live
                            .retain(|(k, s, _, _)| !(k == &live.0 && s.track() == live.1.track()));
                        self.vst3_live.push(live);
                    }
                    Err(reason) => {
                        self.vst3_arm_failures
                            .insert((track, key, sample_rate), reason);
                    }
                },
                ArmOutcome::ClapInstrument {
                    track,
                    key,
                    sample_rate,
                    result,
                } => match result {
                    Ok(live) => {
                        self.clap_inst_arm_failures.remove(&(
                            live.1.track(),
                            live.0.clone(),
                            sample_rate,
                        ));
                        self.clap_live_instruments
                            .retain(|(k, s)| !(k == &live.0 && s.track() == live.1.track()));
                        self.clap_live_instruments.push(live);
                    }
                    Err(reason) => {
                        self.clap_inst_arm_failures
                            .insert((track, key, sample_rate), reason);
                    }
                },
                ArmOutcome::Vst3Instrument {
                    track,
                    key,
                    sample_rate,
                    result,
                } => match result {
                    Ok(live) => {
                        self.vst3_inst_arm_failures.remove(&(
                            live.1.track(),
                            live.0.clone(),
                            sample_rate,
                        ));
                        self.vst3_live_instruments
                            .retain(|(k, s)| !(k == &live.0 && s.track() == live.1.track()));
                        self.vst3_live_instruments.push(live);
                    }
                    Err(reason) => {
                        self.vst3_inst_arm_failures
                            .insert((track, key, sample_rate), reason);
                    }
                },
            }
        }
        count
    }

    /// ⭐ **发布预检**（P0-7）：这一跳要用的解码是否全部就绪。
    fn arm_precheck(
        &mut self,
        snapshot: &EngineSnapshot,
        project: &YebanProjectV1,
    ) -> Result<bool, EngineHostError> {
        let mut blocked = false;
        let engine_hz = snapshot.sample_rate() as f32;
        let hz_bits = engine_hz.to_bits();
        let project_dir = self.project_dir.clone();
        let roots = match project_dir.as_deref() {
            Some(dir) => crate::sfz_load::SfzRoots::under_project(dir),
            None => crate::sfz_load::SfzRoots::none(),
        };
        let mut items: Vec<(EntityId, String, String, std::path::PathBuf, Option<i32>)> =
            Vec::new();
        for (track, entry) in snapshot.sfz_pending() {
            let cache_key = (project_dir.clone(), entry.path().to_owned());
            if let Some(cached_resolved) = self.sfz_resolved_cache.get(&cache_key) {
                let key = sfz_cache_key(cached_resolved, entry.octave_override());
                if self.sfz_cache.probe(*track, &key, engine_hz) {
                    items.push((
                        *track,
                        key,
                        entry.path().to_owned(),
                        cached_resolved.clone(),
                        entry.octave_override(),
                    ));
                    continue;
                }
            }
            let track_name = project.track(track).ok().map(|t| t.name.as_str());
            let resolved =
                crate::sfz_load::resolve_sampler_path(entry.path(), roots).map_err(|error| {
                    crate::sfz_load::with_track_context(
                        SfzLoadError::Read(error.to_string()),
                        *track,
                        track_name,
                    )
                })?;
            match std::fs::metadata(&resolved) {
                Ok(meta) if meta.is_file() => {}
                Ok(_) => {
                    return Err(EngineHostError::Sfz(crate::sfz_load::with_track_context(
                        SfzLoadError::Read(format!(
                            "读 `{}` 失败: 不是普通文件",
                            resolved.display()
                        )),
                        *track,
                        track_name,
                    )));
                }
                Err(error) => {
                    return Err(EngineHostError::Sfz(crate::sfz_load::with_track_context(
                        SfzLoadError::Read(format!("读 `{}` 失败: {error}", resolved.display())),
                        *track,
                        track_name,
                    )));
                }
            }
            self.sfz_resolved_cache.insert(cache_key, resolved.clone());
            let key = sfz_cache_key(&resolved, entry.octave_override());
            items.push((
                *track,
                key,
                entry.path().to_owned(),
                resolved,
                entry.octave_override(),
            ));
        }
        let live_keys: std::collections::BTreeSet<(EntityId, String, u32)> = items
            .iter()
            .map(|(track, key, _, _, _)| (*track, key.clone(), hz_bits))
            .collect();
        self.sfz_arm_failures
            .retain(|key, _| live_keys.contains(key));
        for (track, key, raw_path, resolved, octave_override) in items {
            if self.sfz_cache.probe(track, &key, engine_hz) {
                continue;
            }
            if let Some(error) = self.sfz_arm_failures.get(&(track, key.clone(), hz_bits)) {
                return Err(EngineHostError::Sfz(error.clone()));
            }
            let job_key = ArmJobKey::Sfz {
                track,
                key: key.clone(),
                hz_bits,
            };
            if !self.arm_worker.in_flight(&job_key) {
                let generation = self.arm_worker.next_sfz_generation(track);
                self.arm_worker.dispatch(ArmJob::Sfz {
                    track,
                    key,
                    hz_bits,
                    raw_path,
                    resolved,
                    hz: engine_hz,
                    octave_override,
                    generation,
                });
            }
            blocked = true;
        }
        let target_rate = snapshot.sample_rate();
        let live: BTreeSet<AssetHash> = project
            .clip_pool
            .values()
            .filter_map(|entry| match &entry.content {
                ClipContent::Audio { asset, .. } => Some(asset.clone()),
                _ => None,
            })
            .collect();
        self.audio_arm_outcomes
            .retain(|(hash, rate), _| live.contains(hash) && *rate == target_rate);
        for asset in &live {
            if self.audio_cache.probe(asset, target_rate) != CacheProbe::Missing {
                continue;
            }
            if self
                .audio_arm_outcomes
                .contains_key(&(asset.clone(), target_rate))
            {
                continue;
            }
            let job_key = ArmJobKey::Audio {
                hash: asset.clone(),
                target_rate,
            };
            if self.arm_worker.in_flight(&job_key) {
                blocked = true;
                continue;
            }
            let bytes = self
                .audio_asset_source
                .as_ref()
                .and_then(|source| source(asset));
            if let Some(bytes) = bytes {
                self.arm_worker.dispatch(ArmJob::Audio {
                    hash: asset.clone(),
                    target_rate,
                    bytes,
                });
                blocked = true;
            }
        }
        // 弹性变换同样离开 UI 线程：按精确键预渲染（源 PCM 就绪后才派发），
        // 全部命中缓存才放行发布（ISS-MY7ONQ4P-4E1EB5）。
        let required_transforms = snapshot.audio_transform_keys(target_rate);
        self.audio_transform_cache
            .retain(|key, _| required_transforms.contains(key));
        self.audio_transform_failures
            .retain(|key, _| required_transforms.contains(key));
        for key in &required_transforms {
            if self.audio_transform_cache.contains_key(key) {
                continue;
            }
            if let Some(reason) = self.audio_transform_failures.get(key) {
                return Err(EngineHostError::AudioTransform(format!(
                    "asset {}: {reason}",
                    key.asset()
                )));
            }
            let asset = key.asset().clone();
            let pcm = if let Some(pcm) = self.audio_cache.ready_pcm(&asset, target_rate) {
                Some(pcm)
            } else if self
                .audio_arm_outcomes
                .contains_key(&(asset.clone(), target_rate))
            {
                match self.audio_cache.lookup_or_outcome(
                    &asset,
                    None,
                    target_rate,
                    &mut self.audio_arm_outcomes,
                ) {
                    Ok(lookup) => Some(lookup.pcm),
                    Err(_) => None,
                }
            } else {
                if self.arm_worker.in_flight(&ArmJobKey::Audio {
                    hash: asset.clone(),
                    target_rate,
                }) {
                    blocked = true;
                }
                continue;
            };
            let Some(pcm) = pcm else {
                continue;
            };
            let job_key = ArmJobKey::AudioTransform { key: key.clone() };
            if self.arm_worker.in_flight(&job_key) {
                blocked = true;
                continue;
            }
            self.arm_worker.dispatch(ArmJob::AudioTransform {
                key: key.clone(),
                pcm,
            });
            blocked = true;
        }
        #[cfg(feature = "in-process-mcp")]
        {
            let frozen = crate::freeze_bake::frozen_tracks(project);
            let frozen_keys: BTreeMap<EntityId, String> = frozen
                .iter()
                .filter_map(|track| {
                    crate::freeze_bake::bake_cache_key_for_track(project, *track)
                        .map(|key| (*track, key))
                })
                .collect();
            self.frozen_bake_failures
                .retain(|(track, key), _| frozen_keys.get(track).is_some_and(|live| live == key));
            if !frozen.is_empty() {
                let mut lazy_assets: Option<std::sync::Arc<BTreeMap<AssetHash, Vec<u8>>>> = None;
                let project_path = self.bake_project_path();
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_millis() as u64)
                    .unwrap_or(0);
                for track in frozen {
                    let Some(cache_key) = frozen_keys.get(&track).cloned() else {
                        continue;
                    };
                    if self
                        .frozen_bake_cache
                        .get(&track)
                        .is_some_and(|(cached, _, _)| *cached == cache_key)
                    {
                        continue;
                    }
                    if self
                        .frozen_bake_failures
                        .contains_key(&(track, cache_key.clone()))
                    {
                        continue;
                    }
                    let job_key = ArmJobKey::FreezeBake {
                        track,
                        cache_key: cache_key.clone(),
                    };
                    if !self.arm_worker.in_flight(&job_key) {
                        let assets = std::sync::Arc::clone(lazy_assets.get_or_insert_with(|| {
                            std::sync::Arc::new(self.bake_asset_map(project))
                        }));
                        self.arm_worker.dispatch(ArmJob::FreezeBake {
                            track,
                            cache_key,
                            project: Box::new(project.clone()),
                            project_path: project_path.clone(),
                            now_ms,
                            assets,
                        });
                    }
                    blocked = true;
                }
            }
        }
        let clap_specs = crate::clap_live::all_clap_effect_specs(project);
        if clap_specs.is_empty() {
            self.clap_arm_failures.clear();
        } else {
            let live_keys: Vec<(yeban_model::EntityId, String, u32)> = clap_specs
                .iter()
                .map(|s| (s.track, s.key.clone(), target_rate))
                .collect();
            self.clap_arm_failures.retain(|k, _| live_keys.contains(k));
            for spec in clap_specs {
                let live_key = (spec.track, spec.key.clone(), target_rate);
                let cached_hit = self.clap_live.iter().any(|(cached_key, slot)| {
                    cached_key == &spec.key && slot.track() == spec.track
                });
                if !cached_hit {
                    if let Some(error) = self.clap_arm_failures.get(&live_key) {
                        return Err(EngineHostError::ExternalPlugin(error.clone()));
                    }
                    let job_key = ArmJobKey::ClapEffect {
                        track: spec.track,
                        key: spec.key.clone(),
                        sample_rate: target_rate,
                    };
                    if !self.arm_worker.in_flight(&job_key) {
                        self.arm_worker.dispatch(ArmJob::ClapEffect {
                            spec,
                            sample_rate: target_rate,
                        });
                    }
                    blocked = true;
                }
            }
        }
        let vst3_specs = crate::vst3_live::all_vst3_effect_specs(project)
            .map_err(EngineHostError::ExternalPlugin)?;
        if vst3_specs.is_empty() {
            self.vst3_arm_failures.clear();
        } else {
            let live_keys: Vec<(yeban_model::EntityId, String, u32)> = vst3_specs
                .iter()
                .map(|s| (s.track, s.key.clone(), target_rate))
                .collect();
            self.vst3_arm_failures.retain(|k, _| live_keys.contains(k));
            for spec in vst3_specs {
                let live_key = (spec.track, spec.key.clone(), target_rate);
                let cached_hit = self.vst3_live.iter().any(|(cached_key, slot, _, _)| {
                    cached_key == &spec.key && slot.track() == spec.track
                });
                if !cached_hit {
                    if let Some(error) = self.vst3_arm_failures.get(&live_key) {
                        return Err(EngineHostError::ExternalPlugin(error.clone()));
                    }
                    let job_key = ArmJobKey::Vst3Effect {
                        track: spec.track,
                        key: spec.key.clone(),
                        sample_rate: target_rate,
                    };
                    if !self.arm_worker.in_flight(&job_key) {
                        self.arm_worker.dispatch(ArmJob::Vst3Effect {
                            spec,
                            sample_rate: target_rate,
                        });
                    }
                    blocked = true;
                }
            }
        }
        let clap_inst_specs = crate::clap_live::all_clap_instrument_specs(project);
        if clap_inst_specs.is_empty() {
            self.clap_inst_arm_failures.clear();
        } else {
            let live_keys: Vec<(yeban_model::EntityId, String, u32)> = clap_inst_specs
                .iter()
                .map(|s| (s.track, s.key.clone(), target_rate))
                .collect();
            self.clap_inst_arm_failures
                .retain(|k, _| live_keys.contains(k));
            for spec in clap_inst_specs {
                let live_key = (spec.track, spec.key.clone(), target_rate);
                let cached_hit = self.clap_live_instruments.iter().any(|(cached_key, slot)| {
                    cached_key == &spec.key && slot.track() == spec.track
                });
                if !cached_hit {
                    if let Some(error) = self.clap_inst_arm_failures.get(&live_key) {
                        return Err(EngineHostError::ExternalPlugin(error.clone()));
                    }
                    let job_key = ArmJobKey::ClapInstrument {
                        track: spec.track,
                        key: spec.key.clone(),
                        sample_rate: target_rate,
                    };
                    if !self.arm_worker.in_flight(&job_key) {
                        self.arm_worker.dispatch(ArmJob::ClapInstrument {
                            spec,
                            sample_rate: target_rate,
                        });
                    }
                    blocked = true;
                }
            }
        }
        let vst3_inst_specs = crate::vst3_live::all_vst3_instrument_specs(project);
        if vst3_inst_specs.is_empty() {
            self.vst3_inst_arm_failures.clear();
        } else {
            let live_keys: Vec<(yeban_model::EntityId, String, u32)> = vst3_inst_specs
                .iter()
                .map(|s| (s.track, s.key.clone(), target_rate))
                .collect();
            self.vst3_inst_arm_failures
                .retain(|k, _| live_keys.contains(k));
            for spec in vst3_inst_specs {
                let live_key = (spec.track, spec.key.clone(), target_rate);
                let cached_hit = self.vst3_live_instruments.iter().any(|(cached_key, slot)| {
                    cached_key == &spec.key && slot.track() == spec.track
                });
                if !cached_hit {
                    if let Some(error) = self.vst3_inst_arm_failures.get(&live_key) {
                        return Err(EngineHostError::ExternalPlugin(error.clone()));
                    }
                    let job_key = ArmJobKey::Vst3Instrument {
                        track: spec.track,
                        key: spec.key.clone(),
                        sample_rate: target_rate,
                    };
                    if !self.arm_worker.in_flight(&job_key) {
                        self.arm_worker.dispatch(ArmJob::Vst3Instrument {
                            spec,
                            sample_rate: target_rate,
                        });
                    }
                    blocked = true;
                }
            }
        }
        Ok(blocked)
    }

    /// ⭐ **SFZ 摊平缓存的读数**（任务单 `#80` 的缓存判据；单位见 [`SfzCacheReadings`]）。
    #[must_use]
    pub fn sfz_cache_readings(&self) -> SfzCacheReadings {
        self.sfz_cache.readings()
    }

    /// 这一跳要不要发布：`true` = 标记与"当前快照已经反映的"不同。
    #[must_use]
    pub fn should_publish(&self, mark: EditMark) -> bool {
        self.last_mark != Some(mark)
    }

    /// 60Hz 心跳快路径：先非阻塞回收后台装载结果；若同一 `mark` 仍在等待后台任务且本跳无新结果，
    /// 直接返回 `false`，避免每 16ms 克隆整份工程、重投影 UI 与重复构建 `EngineSnapshot`。
    #[must_use]
    pub fn should_publish_now(&mut self, mark: EditMark) -> bool {
        if self.last_mark == Some(mark) {
            return false;
        }
        let drained = self.drain_arm_outcomes();
        !(self.deferred_mark == Some(mark) && drained == 0 && self.arm_worker.has_in_flight())
    }

    /// 记下"当前快照已经反映这个标记"（`reload` 之后调用一次，避免开局多发一份）。
    pub fn mark_applied(&mut self, mark: EditMark) {
        self.last_mark = Some(mark);
        self.deferred_mark = None;
    }

    /// **心跳**（控制线程 / 主线程，60Hz）：释放写者侧待回收清单，并排空退役队列。
    pub fn runtime_for_criteria(&mut self) -> Option<&mut yeban_engine::rt::EngineRuntime> {
        self.runtime.as_deref_mut()
    }

    /// ⭐ **A/B 盲听开关**（T-FIX-259，`[ARCH-RT-005]` 的宿主产品口）：
    pub fn toggle_audition(
        &mut self,
        main: &YebanProjectV1,
        proposal: &YebanProjectV1,
    ) -> AuditionOutcome {
        if self.is_auditioning() {
            self.stop_audition();
            return AuditionOutcome::Stopped;
        }
        self.start_audition(main, proposal)
    }

    /// ⭐ **方向性盲听入口**（T-FIX-2016519，裁决 3591 F-02）：`[` 定死主线、`]` 定死提案侧。
    ///
    /// - `Main`：把盲听停掉（已经在主线 ⇒ 什么都不做，幂等）；不需要两份工程，传 `None`。
    /// - `Proposal`：开盲听（已在盲听里 ⇒ 什么都不做，幂等，不重排切换帧）；
    ///   此时必须给出主线与提案两份工程。
    ///
    /// ⛔ 与 [`Self::toggle_audition`] 分开：翻转仍留给 `audition-toggle` 回调的既有调用方。
    pub fn switch_audition_to(
        &mut self,
        target: AuditionTarget,
        main: Option<&YebanProjectV1>,
        proposal: Option<&YebanProjectV1>,
    ) -> AuditionSwitchOutcome {
        match target {
            AuditionTarget::Main => {
                if self.stop_audition() {
                    AuditionSwitchOutcome::Stopped
                } else {
                    AuditionSwitchOutcome::AlreadyMain
                }
            }
            AuditionTarget::Proposal => {
                if self.is_auditioning() {
                    return AuditionSwitchOutcome::AlreadyProposal;
                }
                let (Some(main), Some(proposal)) = (main, proposal) else {
                    return AuditionSwitchOutcome::Unavailable;
                };
                match self.start_audition(main, proposal) {
                    AuditionOutcome::Started => AuditionSwitchOutcome::Started,
                    AuditionOutcome::Refused(mismatch) => AuditionSwitchOutcome::Refused(mismatch),
                    AuditionOutcome::ProjectionError(reason) => {
                        AuditionSwitchOutcome::ProjectionError(reason)
                    }
                    AuditionOutcome::Unavailable => AuditionSwitchOutcome::Unavailable,
                    // 走不到：试听没在跑时起不来只会是上面三种之一。
                    AuditionOutcome::Stopped => AuditionSwitchOutcome::AlreadyProposal,
                }
            }
        }
    }

    /// 方向性盲听键此刻定死的那一侧（读数；`None` ＝ 没有盲听在跑）。
    #[must_use]
    pub const fn audition_target(&self) -> Option<AuditionTarget> {
        self.audition_target
    }

    /// ⭐ **停掉盲听**（幂等）：`true` ＝ 本次真的从"在听"回到主线。
    fn stop_audition(&mut self) -> bool {
        let Some(runtime) = self.runtime.as_deref_mut() else {
            self.audition_target = None;
            return false;
        };
        if !audition::is_running(runtime) {
            self.audition_target = None;
            return false;
        }
        audition::stop(runtime);
        self.audition_target = None;
        true
    }

    /// ⭐ **起盲听**（`toggle` 与方向性入口共用的唯一启动段）。
    fn start_audition(
        &mut self,
        main: &YebanProjectV1,
        proposal: &YebanProjectV1,
    ) -> AuditionOutcome {
        // 先构造 IR resolver（只借用 audio_asset_source 字段；P1 实时侧真实 IR）。
        // 绑定到局部变量，避免闭包捕获整个 self 而与 runtime / audition_branch 的可变借用冲突。
        let asset_source = self.audio_asset_source.as_ref();
        let ir_resolver = |hash: &str| {
            let asset = AssetHash::parse(hash).ok()?;
            let source = asset_source?;
            source(&asset)
        };
        let runtime = some_or_return!(self.runtime.as_deref_mut(), AuditionOutcome::Unavailable);
        if self.audition_branch.is_none() {
            let (branch, retire) =
                match audition::project_branch(main, proposal, Some(&ir_resolver)) {
                    Ok(pair) => pair,
                    Err(reason) => return AuditionOutcome::ProjectionError(reason),
                };
            runtime.attach_audition_branch(&branch.proposal_slot, retire);
            self.audition_branch = Some(branch);
        } else if let Some(branch) = self.audition_branch.as_mut() {
            let proposal_snapshot =
                match EngineSnapshot::from_project_with_ir(proposal, 2, &ir_resolver) {
                    Ok(snapshot) => std::sync::Arc::new(snapshot),
                    Err(error) => {
                        return AuditionOutcome::ProjectionError(format!("提案投影失败: {error}"));
                    }
                };
            branch.proposal_slot.publish((*proposal_snapshot).clone());
            branch.proposal_snapshot = proposal_snapshot;
        }
        let branch = self.audition_branch.as_ref().expect("上一步刚建/复用");
        let main_targets = audition::automation_targets_for(main);
        let proposal_targets = audition::automation_targets_for(proposal);
        let outcome =
            match runtime.begin_audition(&branch.proposal_snapshot, main_targets, proposal_targets)
            {
                Ok(()) => AuditionOutcome::Started,
                Err(refusal) => {
                    runtime.end_audition();
                    AuditionOutcome::Refused(audition::mismatch_of(refusal.as_str()))
                }
            };
        if outcome == AuditionOutcome::Started {
            self.audition_target = Some(AuditionTarget::Proposal);
        }
        outcome
    }

    /// 盲听是否进行中（读数，⛔ 不改变状态；没有引擎 / 设备腿形态 ⇒ `false`）。
    #[must_use]
    pub fn is_auditioning(&self) -> bool {
        self.runtime.as_deref().is_some_and(audition::is_running)
    }

    /// ⭐ **T-FIX-2005315**：写下循环计划（幂等；值没变就是一次比较）。
    pub fn set_loop_plan(&mut self, plan: LoopPlan) {
        if plan != self.loop_plan {
            self.loop_plan = plan;
            self.loop_wrap_from = None;
            // 这里每跳都在 UI 线程上跑：拖动循环端点时计划每个鼠标事件都变，
            // 绝不向 stdout 打印（控制台/管道写满即阻塞 UI 线程 → 冻结）。
        }
    }

    /// 当前循环计划（判据/控制面读数；⛔ 不返回界面副本，回的是宿主这一份）。
    #[must_use]
    pub const fn loop_plan(&self) -> LoopPlan {
        self.loop_plan
    }

    /// ⭐ **T-FIX-2005315：越界即回卷**。在每次心跳里跑（设备腿与控制驱动档共用）。
    fn enforce_loop(&mut self) {
        if !self.loop_plan.is_active() {
            self.loop_wrap_from = None;
            return;
        }
        // 用户已发出 Stop/Pause 正在等 RT 确认时，禁止心跳补发循环回卷 Seek 覆写用户期望或把停止后的播放头挪走。
        if self
            .pending_expectation
            .is_some_and(|pending| pending.expectation.state == Some(TransportState::Stopped))
        {
            return;
        }
        let reading = self.transport();
        if !reading.state.is_running() || reading.position_ticks < self.loop_plan.end_tick {
            self.loop_wrap_from = None;
            return;
        }
        if self.loop_wrap_from == Some(reading.position_ticks) {
            return;
        }
        let plan = self.loop_plan;
        let span = plan.end_tick - plan.start_tick;
        let target = plan.start_tick + (reading.position_ticks - plan.end_tick) % span;
        self.loop_wrap_from = Some(reading.position_ticks);
        let saved_user_pending = self.pending_expectation;
        let _ = self.seek_nonblocking(target);
        if saved_user_pending.is_some() {
            self.pending_expectation = saved_user_pending;
        }
    }

    /// 心跳：把**写者侧**要做的事做完（电平读数 ＋ 快照退役回收 ＋ 循环回卷判定）。
    pub fn heartbeat(&mut self) -> HeartbeatReadings {
        self.flush_pending_transport();
        self.enforce_loop();
        let slot = some_or_return!(
            self.slot.as_ref(),
            HeartbeatReadings {
                published: 0,
                pending_len: 0,
                pruned: 0,
                released: 0,
                retired: 0,
                retire_pending: 0,
                monitor_retired: 0,
                retire_drain_interval_quanta: None,
                retire_quanta_since_drain: None,
                retire_reconciliation: None,
            }
        );
        let released = slot.prune();
        let retired = self
            .retire
            .as_mut()
            .map_or(0, |queue| queue.drain(RETIRE_CAPACITY));
        let monitor_retired = self
            .input_monitor_retire_queue
            .as_mut()
            .map_or(0, |queue| queue.drain(INPUT_MONITOR_RETIRE_CAPACITY));
        if let Some(tap) = self.input_monitor_tap.as_ref() {
            tap.retry_pending();
        }
        let retire_pending = self.retire.as_ref().map_or(0, RetireQueue::pending);
        let published = slot.published();
        let pending_len = slot.pending_len();
        let pruned = slot.pruned();
        self.note_retire_drain(retired);
        let (retire_drain_interval_quanta, retire_quanta_since_drain, retire_reconciliation) =
            match self.engine_stats() {
                Some(stats) => self.retire_drain_readings(retired, retire_pending, stats),
                None => (None, None, None),
            };
        HeartbeatReadings {
            published,
            pending_len,
            pruned,
            released,
            retired,
            retire_pending,
            monitor_retired,
            retire_drain_interval_quanta,
            retire_quanta_since_drain,
            retire_reconciliation,
        }
    }

    /// 宿主侧排空计数：心跳与 [`Self::drain_retired`] 共用的唯一记账点。
    fn note_retire_drain(&mut self, drained: usize) {
        self.retire_drained_observed = self.retire_drained_observed.saturating_add(drained as u64);
    }

    /// 心跳内算退役排空的三条读数（T-FIX-2007163 返工；量子 = 音频时钟）。
    fn retire_drain_readings(
        &mut self,
        retired: usize,
        retire_pending: usize,
        stats: EngineStats,
    ) -> (Option<u64>, Option<u64>, Option<RetireReconciliation>) {
        let quanta = stats.quanta;
        if retired > 0 {
            let interval = self
                .last_retire_drain_quanta
                .map(|previous| quanta.saturating_sub(previous));
            self.last_retire_drain_quanta = Some(quanta);
            return (interval, Some(0), None);
        }
        let previous = some_or_return!(self.last_retire_drain_quanta, (None, None, None));
        let since_drain = quanta.saturating_sub(previous);
        let reconciliation = if retire_pending == 0 && since_drain >= 1 {
            Some(RetireReconciliation {
                host_drained: self.retire_drained_observed,
                engine_drained: stats.retire_drained,
                host_pending: retire_pending,
                engine_pending: stats.retire_pending,
            })
        } else {
            None
        };
        (None, Some(since_drain), reconciliation)
    }

    /// ⭐ T-FIX-2012319：取一次**新**的 VST3 故障状态（同一条只返回一次）。
    pub fn take_new_vst3_fault(&mut self) -> Option<&'static str> {
        let status = self
            .vst3_live
            .iter()
            .map(|(_, _, monitor, _)| monitor.status())
            .find(|&s| s != crate::vst3_live::Vst3LiveStatus::Healthy)
            .unwrap_or(crate::vst3_live::Vst3LiveStatus::Healthy);
        if status == self.vst3_notice_seen {
            return None;
        }
        self.vst3_notice_seen = status;
        status.notice()
    }

    /// 当前 VST3 实时延迟（插件自报 + 一块传输；无 VST3 ⇒ None）。
    #[must_use]
    pub fn vst3_live_latency(&self) -> Option<u32> {
        self.vst3_live
            .iter()
            .map(|(_, _, _, latency)| *latency)
            .max()
    }

    /// 检查是否存在进入故障隔离或后台装载失败的外部乐器（CLAP / VST3）。
    #[must_use]
    pub fn first_external_instrument_error(&self) -> Option<String> {
        if let Some((_, slot)) = self
            .clap_live_instruments
            .iter()
            .find(|(_, slot)| slot.has_failed())
        {
            return Some(format!(
                "CLAP 外部乐器运行时故障（轨 {}），已自动静音隔离",
                slot.track()
            ));
        }
        if let Some((_, slot)) = self
            .vst3_live_instruments
            .iter()
            .find(|(_, slot)| slot.has_failed())
        {
            return Some(format!(
                "VST3 外部乐器运行时故障（轨 {}），已自动静音隔离",
                slot.track()
            ));
        }
        if let Some(err) = self.clap_inst_arm_failures.values().next() {
            return Some(err.clone());
        }
        if let Some(err) = self.vst3_inst_arm_failures.values().next() {
            return Some(err.clone());
        }
        None
    }

    /// 配置实时多核并行子图调度池工作线程数（`None` 恢复自动探测；`Some(0)` 强制单线程）。
    pub fn set_parallel_workers(&mut self, workers: Option<usize>) {
        self.parallel_workers = workers;
        if let Some(runtime) = self.runtime.as_mut()
            && let Some(count) = workers
        {
            runtime.set_parallel_workers(count);
        }
    }

    /// **R55：把已开启的 `TrackVolume` 自动化泳道采样成 `SetParam` 并下发**。
    const fn automation_batch_capacity() -> usize {
        PARAM_SLOTS * 3 + SEND_SLOTS + PARAM_SLOTS
    }

    /// 按工程编辑印记增量编译并下发实时自动化：同一 `EditMark` 下 60Hz 心跳复用预编译计划、游标与去重缓存。
    pub fn publish_automation_for_mark(
        &mut self,
        project: Option<&YebanProjectV1>,
        mark: EditMark,
    ) -> usize {
        let needs_compile = project.is_some()
            && (self.automation_plan.is_none() || self.automation_plan_mark != Some(mark));
        if needs_compile {
            let written = self.publish_automation(project);
            self.automation_plan_mark = Some(mark);
            written
        } else {
            self.publish_automation(None)
        }
    }

    /// **把工程里的自动化泳道采样成 `SetParam` 事件并下发**（裁决 R55／R68／P4=(b)）。
    pub fn publish_automation(&mut self, project: Option<&YebanProjectV1>) -> usize {
        if let Some(project) = project {
            let plan = RealtimeAutomationPlan::compile(project, Self::automation_batch_capacity());
            self.automation_unapplied = plan.unapplied;
            self.automation_plan = Some(plan);
            self.automation_plan_mark = None;
            self.automation_last_values.clear();
        }
        if self.automation_plan.is_none() {
            self.automation_unapplied = UnappliedAutomationLanes::default();
            return 0;
        }
        let tick = self.transport().position_ticks;
        let Some(plan) = self.automation_plan.as_mut() else {
            return 0;
        };
        let (mut len, dropped) = plan.sample(tick);
        let mut kept = 0usize;
        for i in 0..len {
            let keep = match plan.batch[i] {
                EngineEvent::SetParam { target, value } => {
                    self.automation_last_values.get(&target) != Some(&value)
                }
                _ => true,
            };
            if keep {
                plan.batch[kept] = plan.batch[i];
                kept += 1;
            }
        }
        len = kept;
        let written = if len == 0 {
            0
        } else {
            self.events
                .as_mut()
                .map_or(0, |sender| sender.publish(&plan.batch[..len]))
        };
        for event in &plan.batch[..written] {
            if let EngineEvent::SetParam { target, value } = event {
                self.automation_last_values.insert(*target, *value);
            }
        }
        self.automation_published = self.automation_published.saturating_add(written as u64);
        self.automation_dropped = self
            .automation_dropped
            .saturating_add(dropped + (len - written) as u64);
        written
    }

    /// **R55 的读数**：`(累计写进 SPSC 的条数, 累计因装不下而丢弃的条数)`。
    #[must_use]
    pub const fn automation_counts(&self) -> (u64, u64) {
        (self.automation_published, self.automation_dropped)
    }

    /// 使用预编译游标计算 60Hz 播放头处的自动化泳道标签（O(Lanes) 均摊，免逐点线性扫描）。
    #[must_use]
    pub fn automation_cursor_labels(
        &mut self,
        lanes: &[crate::automation::AutomationLaneView],
        tick: u64,
        lang: crate::cli::Language,
    ) -> Option<Vec<String>> {
        let plan = self.automation_plan.as_mut()?;
        Some(
            lanes
                .iter()
                .map(|lane| {
                    let value = plan
                        .compiled_lanes
                        .get_mut(&lane.target)
                        .and_then(|compiled| compiled.value_at(tick));
                    lane.label_with_value(value, lang)
                })
                .collect(),
        )
    }

    /// 使用预编译游标计算 60Hz 播放头处的混音台音量推子镜像（O(Tracks) 均摊，免逐点线性扫描）。
    #[must_use]
    pub fn track_volume_mirror_at(
        &mut self,
        view: &crate::bridge::ViewState,
        tick: u64,
        playing: bool,
    ) -> Option<Vec<f32>> {
        self.track_volume_mirror_at_with_project(view, None, tick, playing)
    }

    /// 同 [`Self::track_volume_mirror_at`]，但在权威工程可用时优先取 `project.tracks[id].volume_db`
    /// 作为非自动化轨的基线值（#18），防止推迟刷新后的陈旧 `ViewState` 在播放/停止边界把 UI 推子覆写回旧 dB。
    #[must_use]
    pub fn track_volume_mirror_at_with_project(
        &mut self,
        view: &crate::bridge::ViewState,
        project: Option<&YebanProjectV1>,
        tick: u64,
        playing: bool,
    ) -> Option<Vec<f32>> {
        let plan = self.automation_plan.as_mut()?;
        let has_volume = playing && !plan.volume_track_ids.is_empty();
        Some(
            view.tracks
                .iter()
                .map(|track| {
                    let base_db = project
                        .and_then(|p| {
                            track
                                .id
                                .parse::<EntityId>()
                                .ok()
                                .and_then(|id| p.tracks.get(&id))
                                .map(|t| t.volume_db)
                        })
                        .unwrap_or(track.volume_db);
                    if !has_volume {
                        return base_db;
                    }
                    let Some(&track_id) = plan.volume_track_ids.get(track.id.as_str()) else {
                        return base_db;
                    };
                    plan.compiled_lanes
                        .get_mut(&AutomationTarget::TrackVolume { track_id })
                        .and_then(|compiled| compiled.value_at(tick))
                        .unwrap_or(base_db)
                })
                .collect(),
        )
    }

    /// Evaluates 60 Hz mixer pan mirror values at `tick` (O(Tracks) amortized).
    #[must_use]
    pub fn track_pan_mirror_at_with_project(
        &mut self,
        view: &crate::bridge::ViewState,
        project: Option<&YebanProjectV1>,
        tick: u64,
        playing: bool,
    ) -> Option<Vec<f32>> {
        let plan = self.automation_plan.as_mut()?;
        if plan.pan_track_ids.is_empty() {
            return None;
        }
        let has_pan = playing && !plan.pan_track_ids.is_empty();
        Some(
            view.tracks
                .iter()
                .map(|track| {
                    let base_pan = project
                        .and_then(|p| {
                            track
                                .id
                                .parse::<EntityId>()
                                .ok()
                                .and_then(|id| p.tracks.get(&id))
                                .map(|t| t.pan)
                        })
                        .unwrap_or(track.pan_millis as f32 / 1000.0);
                    if !has_pan {
                        return base_pan;
                    }
                    let Some(&track_id) = plan.pan_track_ids.get(track.id.as_str()) else {
                        return base_pan;
                    };
                    plan.compiled_lanes
                        .get_mut(&AutomationTarget::TrackPan { track_id })
                        .and_then(|compiled| compiled.value_at(tick))
                        .unwrap_or(base_pan)
                        .clamp(-1.0, 1.0)
                })
                .collect(),
        )
    }

    /// Evaluates active `DeviceParam` automation values for `selected_track_id` at `tick`.
    /// Returns `(device_id, param_name_lower, value)` tuples for in-place UI updates.
    #[must_use]
    pub fn device_param_mirror_at(
        &mut self,
        project: Option<&YebanProjectV1>,
        selected_track_id: &str,
        tick: u64,
        playing: bool,
    ) -> Option<Vec<(String, String, f32)>> {
        if !playing {
            return None;
        }
        let project = project?;
        let plan = self.automation_plan.as_mut()?;
        if !plan.has_device_param_lanes {
            return None;
        }
        let track_id = selected_track_id.parse::<EntityId>().ok()?;
        let track = project.tracks.get(&track_id)?;
        let mut updates = Vec::new();
        for (target, compiled) in &mut plan.compiled_lanes {
            if let AutomationTarget::DeviceParam {
                track_id: t,
                slot_index,
                param_index,
            } = *target
                && t == track_id
                && let Some(device) = track.devices.get(slot_index)
                && let Some(param) = device.params.get(param_index)
                && let Some(val) = compiled.value_at(tick)
                && val.is_finite()
            {
                updates.push((
                    device.id.to_canonical_string(),
                    param.name.to_ascii_lowercase(),
                    val,
                ));
            }
        }
        (!updates.is_empty()).then_some(updates)
    }

    /// ⭐ **`#259` 的读数**：最近一跳**实时引擎不执行**的自动化泳道**总数**（gauge）。
    #[must_use]
    pub const fn automation_unapplied(&self) -> u64 {
        self.automation_unapplied.total()
    }

    /// [`Self::automation_unapplied`] 的按目标分类形态（`send-gain` / `device-param` / `macro`）。
    #[must_use]
    pub const fn automation_unapplied_breakdown(&self) -> UnappliedAutomationLanes {
        self.automation_unapplied
    }

    /// 当前快照槽的计数（[`HeartbeatReadings`] 之外的静止读数；没有引擎时 `None`）。
    #[must_use]
    pub fn snapshot_counts(&self) -> Option<SnapshotCounts> {
        self.slot.as_ref().map(|slot| SnapshotCounts {
            published: slot.published(),
            pending_len: slot.pending_len(),
            pruned: slot.pruned(),
            epoch: slot.epoch(),
            revision: self.snapshot_revision,
            retire_pending: self.retire.as_ref().map_or(0, RetireQueue::pending),
            retire_dropped: self.retire.as_ref().map_or(0, RetireQueue::dropped),
        })
    }

    /// 当前快照的一份 `Arc`（**控制线程**读：`SnapshotSlot::current()` 会在写者锁上短暂等待）。
    #[must_use]
    pub fn current_snapshot(&self) -> Option<std::sync::Arc<EngineSnapshot>> {
        self.slot.as_ref().map(|slot| slot.current())
    }

    /// 引擎累计统计（没有引擎时 `None`）。
    #[must_use]
    pub fn engine_stats(&self) -> Option<EngineStats> {
        if let Some(runtime) = self.runtime.as_deref() {
            return Some(runtime.stats());
        }
        self.stats_mirror.as_ref().map(|mirror| mirror.read())
    }

    /// ⭐ **stage 25**：**app 侧性能台账的一行**（引擎健康读数的唯一消费口径）。
    #[must_use]
    pub fn performance_ledger(&self) -> Option<PerformanceLedger> {
        let (stats, source) = match self.runtime.as_deref() {
            Some(runtime) => (runtime.stats(), LedgerSource::Runtime),
            None => (self.stats_mirror.as_ref()?.read(), LedgerSource::Mirror),
        };
        let pdc_edge_compensation_max = self
            .current_snapshot()
            .map_or(0, |snapshot| snapshot.pdc().max_edge_compensation());
        let (pdc_chain_compensation_max, pdc_compensated_nodes) =
            self.current_snapshot().map_or((0, 0), |snapshot| {
                let mut peak = 0u32;
                let mut nodes = 0usize;
                for (_node, shift) in snapshot.pdc().chain_compensations() {
                    peak = peak.max(*shift);
                    if *shift > 0 {
                        nodes += 1;
                    }
                }
                (peak, nodes)
            });
        Some(PerformanceLedger {
            source,
            quanta: stats.quanta,
            stereo_track_frames: stats.stereo_track_frames,
            bus_insert_frames: stats.bus_insert_frames,
            insert_strip_frames: stats.insert_strip_frames,
            pdc_alignment_frames: stats.pdc_alignment_frames,
            pdc_chain_compensation_max,
            pdc_compensated_nodes,
            pdc_edge_compensation_max,
            pdc_unarmed_nodes: stats.pdc_unarmed_nodes,
            pdc_clamped_frames: stats.pdc_clamped_frames,
            pdc_edge_unarmed_edges: stats.pdc_edge_unarmed_edges,
            pdc_edge_clamped_frames: stats.pdc_edge_clamped_frames,
            lane_pdc_unarmed_groups: stats.lane_pdc_unarmed_groups,
            lane_pdc_clamped_frames: stats.lane_pdc_clamped_frames,
        })
    }

    /// 当前走带读数（**来自引擎**；还没有引擎时是中性冷值）。
    #[must_use]
    pub fn transport(&self) -> TransportReading {
        self.transport_mirror
            .as_ref()
            .map_or_else(TransportReading::cold, |mirror| mirror.read())
    }

    /// 走带动作日志（判据的注入点；见 [`TransportActionRecord`]）。
    #[must_use]
    pub fn transport_journal(&self) -> &[TransportActionRecord] {
        &self.journal
    }

    /// 控制室监听开关的共享句柄（T-FIX-190；与 `EngineRuntime` 里那一份是
    #[must_use]
    pub fn monitor_controls(&self) -> std::sync::Arc<MonitorControls> {
        std::sync::Arc::clone(&self.monitor_controls)
    }

    /// 当前这一代运行时里的 MIDI CC 会话表快照（控制驱动腿可读；设备腿为 `None`）。
    #[must_use]
    pub fn engine_control_change(&self) -> Option<ControlChangeState> {
        self.runtime
            .as_ref()
            .map(|runtime| runtime.control_change_state())
    }

    /// DIM 开关写进引擎（控制室回调的落点；`&self` 即可 —— 原子，⛔ 不需要
    pub fn set_monitor_dim(&self, dim: bool) {
        self.monitor_controls.set_dim(dim);
    }

    /// MONO 开关写进引擎（控制室回调与下坞 `master-toggle-mono` 的共同落点）。
    pub fn set_monitor_mono(&self, mono: bool) {
        self.monitor_controls.set_mono(mono);
    }

    /// SIDE 开关写进引擎（控制室回调的落点）。
    pub fn set_monitor_side(&self, side: bool) {
        self.monitor_controls.set_side(side);
    }

    /// 设置控制室多终端声学翻译监听档位（仅监听输出，不写入离线导出）。
    pub fn set_monitor_translation_profile(
        &self,
        profile: yeban_engine::mixer::MonitorTranslationProfile,
    ) {
        self.monitor_controls.set_translation_profile(profile);
    }

    /// 开关控制室流媒体 −14 LUFS 响度惩罚预览。
    pub fn set_monitor_streaming_norm_preview(&self, enabled: bool) {
        self.monitor_controls.set_streaming_norm_preview(enabled);
    }

    /// 按当前实测积分响度更新控制室 −14 LUFS 预览衰减量。
    pub fn update_monitor_streaming_penalty(&self, integrated_lufs: f32) {
        self.monitor_controls
            .update_streaming_penalty_from_lufs(integrated_lufs, -14.0);
    }

    /// 监听总线选择写进引擎（MON A/B 回调的落点；`&self` 即可 —— 原子，⛔ 不需要
    pub fn set_monitor_bus(&self, bus: MonitorBus) {
        self.monitor_controls.set_bus(bus);
    }

    /// 当前选中的监听总线（控制面读口）。
    #[must_use]
    pub fn monitor_bus(&self) -> MonitorBus {
        self.monitor_controls.bus()
    }

    /// 某路监听总线的增益 trim 写进引擎（校准口；当前 UI 未暴露，由判据与后续
    pub fn set_monitor_bus_gain(&self, bus: MonitorBus, gain: f32) {
        self.monitor_controls.set_bus_gain(bus, gain);
    }

    /// 某路监听总线的增益 trim 当前值（控制面读口）。
    #[must_use]
    pub fn monitor_bus_gain(&self, bus: MonitorBus) -> f32 {
        self.monitor_controls.bus_gain(bus)
    }

    /// 某路监听总线的静音写进引擎（校准口；当前 UI 未暴露）。
    pub fn set_monitor_bus_mute(&self, bus: MonitorBus, mute: bool) {
        self.monitor_controls.set_bus_mute(bus, mute);
    }

    /// 某路监听总线的静音当前值（控制面读口）。
    #[must_use]
    pub fn monitor_bus_mute(&self, bus: MonitorBus) -> bool {
        self.monitor_controls.bus_mute(bus)
    }

    /// 设定独奏监听模式（SIP / PFL / AFL）。
    pub fn set_solo_mode(&self, mode: SoloMode) {
        self.monitor_controls.set_solo_mode(mode);
        self.monitor_controls
            .set_cue_audition_on_main(!matches!(mode, SoloMode::Sip));
    }

    /// Manually toggle whether Cue/PFL/AFL folds back onto stereo Main output (ch 1-2).
    pub fn set_cue_audition_on_main(&self, enabled: bool) {
        self.monitor_controls.set_cue_audition_on_main(enabled);
    }

    /// Whether Cue/PFL/AFL currently folds back onto stereo Main output (ch 1-2).
    #[must_use]
    pub fn cue_audition_on_main(&self) -> bool {
        self.monitor_controls.cue_audition_on_main()
    }

    /// 当前独奏监听模式。
    #[must_use]
    pub fn solo_mode(&self) -> SoloMode {
        self.monitor_controls.solo_mode()
    }

    /// 设定 Cue/耳机总线增益（线性）。
    pub fn set_cue_gain(&self, gain: f32) {
        self.monitor_controls.set_cue_gain(gain);
    }

    /// 当前 Cue/耳机总线增益（线性）。
    #[must_use]
    pub fn cue_gain(&self) -> f32 {
        self.monitor_controls.cue_gain()
    }

    /// 设定 Cue/耳机总线静音。
    pub fn set_cue_mute(&self, mute: bool) {
        self.monitor_controls.set_cue_mute(mute);
    }

    /// 当前 Cue/耳机总线是否静音。
    #[must_use]
    pub fn cue_mute(&self) -> bool {
        self.monitor_controls.cue_mute()
    }

    /// 设定对讲（Talkback）开关。
    pub fn set_talkback_active(&self, active: bool) {
        self.monitor_controls.set_talkback_active(active);
    }

    /// 当前对讲（Talkback）是否激活。
    #[must_use]
    pub fn talkback_active(&self) -> bool {
        self.monitor_controls.talkback_active()
    }

    /// 设定对讲时是否自动压低主监听（DIM）。
    pub fn set_talkback_dim(&self, dim: bool) {
        self.monitor_controls.set_talkback_dim(dim);
    }

    /// 当前对讲自动压低（DIM）开关。
    #[must_use]
    pub fn talkback_dim(&self) -> bool {
        self.monitor_controls.talkback_dim()
    }

    /// 设定主监听总电平（线性）。
    pub fn set_monitor_level(&self, level: f32) {
        self.monitor_controls.set_monitor_level(level);
    }

    /// 当前主监听总电平（线性）。
    #[must_use]
    pub fn monitor_level(&self) -> f32 {
        self.monitor_controls.monitor_level()
    }

    /// 输入监听开关的共享句柄（T-FIX-2005372；与 `EngineRuntime` 里那一份是
    #[must_use]
    pub fn input_monitor_controls(&self) -> std::sync::Arc<InputMonitorControls> {
        std::sync::Arc::clone(&self.input_monitor_controls)
    }

    /// 输入监听交接的抽头（T-FIX-2005449；录音接线读它，见 `host.rs` 的默认接线）。
    #[must_use]
    pub fn input_monitor_tap(&self) -> Option<std::sync::Arc<InputMonitorTap>> {
        self.input_monitor_tap.as_ref().map(std::sync::Arc::clone)
    }

    /// 把输入监听交接面装进新一代运行时（T-FIX-2005449）。
    fn take_input_monitor_handover_pair(
        &mut self,
    ) -> Option<(InputMonitorHandoverConsumer, InputMonitorRetireProducer)> {
        let (mut handover, installed) = match self.runtime.as_mut() {
            Some(old) => (
                old.take_input_monitor_handover(),
                old.take_input_monitor_receiver(),
            ),
            None => (None, None),
        };
        if let Some(tap) = self.input_monitor_tap.as_ref() {
            if let Some(receiver) = installed {
                tap.offer(receiver);
            }
            if let Some(staged) = handover.as_mut().and_then(|carry| carry.staged.take()) {
                tap.offer(staged);
            }
        }
        if let Some(pending) = handover
            .as_mut()
            .and_then(|carry| carry.pending_retire.take())
        {
            eprintln!(
                "INPUT-MONITOR-HANDOVER direction=control action=drop-pending-retire reason=retire-ring-full-at-reload"
            );
            drop(pending);
        }
        match handover {
            Some(carry) => Some((carry.consumer, carry.retire)),
            None => match (
                self.input_monitor_handover_consumer.take(),
                self.input_monitor_retire_producer.take(),
            ) {
                (Some(c), Some(r)) => Some((c, r)),
                _ => {
                    let (new_prod, new_cons) =
                        input_monitor_handover_channel(INPUT_MONITOR_HANDOVER_CAPACITY);
                    let (new_retire_prod, new_retire_queue) =
                        input_monitor_retire_channel(INPUT_MONITOR_RETIRE_CAPACITY);
                    if let Some(tap) = self.input_monitor_tap.as_ref() {
                        tap.rebind_handover(new_prod);
                    }
                    self.input_monitor_retire_queue = Some(new_retire_queue);
                    Some((new_cons, new_retire_prod))
                }
            },
        }
    }

    fn carry_input_monitor_handover(&mut self, runtime: &mut EngineRuntime) {
        if let Some((consumer, retire)) = self.take_input_monitor_handover_pair() {
            runtime.attach_input_monitor_handover(consumer, retire);
        }
    }

    /// 输入监听总开关写进引擎（监听面板回调的落点；`&self` 即可 —— 原子，⛔ 不需要
    pub fn set_input_monitor_enabled(&self, enabled: bool) {
        self.input_monitor_controls.set_enabled(enabled);
    }

    /// 输入监听武装写进引擎（监听面板回调的落点）。未武装 ⇒ 监听不出声（判据 IM3）。
    pub fn set_input_monitor_armed(&self, armed: bool) {
        self.input_monitor_controls.set_armed(armed);
    }

    /// 输入监听增益写进引擎（监听面板回调的落点；非法值由 `InputMonitorControls`
    pub fn set_input_monitor_gain(&self, gain: f32) {
        self.input_monitor_controls.set_gain(gain);
    }

    /// 输入设备丢失标志写进引擎（输入侧端点看护的落点；置位 ⇒ 监听静默 ＋ 状态
    pub fn set_input_monitor_device_lost(&self, lost: bool) {
        self.input_monitor_controls.set_device_lost(lost);
    }

    /// 输入监听的状态（控制面读口；开关态的镜像）。
    #[must_use]
    pub fn input_monitor_status(&self) -> InputMonitorStatus {
        self.input_monitor_controls.status()
    }

    /// Keep ONE persistent `Arc<InputMonitorControls>` shared across all runtime
    /// generations so existing `InputMonitorProducer`s never become orphaned.
    fn sync_input_monitor_controls(&mut self, runtime: &mut EngineRuntime) {
        runtime.attach_input_monitor_controls(std::sync::Arc::clone(&self.input_monitor_controls));
        if let Some(tap) = self.input_monitor_tap.as_ref() {
            tap.set_controls(std::sync::Arc::clone(&self.input_monitor_controls));
        }
    }

    /// 把宿主记住的监听开关拷进新运行时的那一份，并把宿主的句柄换成新运行时的
    fn sync_monitor_controls(&mut self, runtime: &EngineRuntime) {
        let controls = std::sync::Arc::clone(runtime.monitor_controls());
        controls.copy_from(&self.monitor_controls);
        self.monitor_controls = controls;
    }

    /// 把宿主记住的频段独奏 desired 值重新 apply 到新运行时（T-FIX-2003136）。
    fn restore_band_solo(&self, runtime: &mut EngineRuntime) {
        runtime.set_band_solo(self.desired_band_solo);
    }

    /// 是否有一代活着的引擎（走带命令只有在这种情况下才发得出去）。
    #[must_use]
    pub fn transport_ready(&self) -> bool {
        self.has_engine() && self.events.is_some()
    }

    /// 发一批走带命令，返回**命令应用之后**的读数。
    pub fn send_transport(&mut self, commands: &[TransportCommand]) -> TransportReading {
        let (dispatch, reading) = self.dispatch_transport(commands);
        self.last_transport_dispatch = dispatch;
        reading
    }

    /// ⭐ L-01：**GUI 专用**非阻塞走带派发。
    pub fn send_transport_nonblocking(
        &mut self,
        commands: &[TransportCommand],
    ) -> TransportReading {
        let (dispatch, reading) = self.dispatch_transport_nowait(commands);
        self.last_transport_dispatch = dispatch;
        reading
    }

    /// ⭐ `T-FIX-271`：上一次走带批次的如实落点。
    #[must_use]
    pub const fn last_transport_dispatch(&self) -> TransportDispatch {
        self.last_transport_dispatch
    }

    /// 发一批走带命令，**同时**交回"这批到底落没落地"。
    fn dispatch_transport(
        &mut self,
        commands: &[TransportCommand],
    ) -> (TransportDispatch, TransportReading) {
        self.dispatch_transport_impl(commands, true)
    }

    /// 非阻塞实现：写环 + 排队，设备腿**不等**回调；后置条件交给心跳。
    fn dispatch_transport_nowait(
        &mut self,
        commands: &[TransportCommand],
    ) -> (TransportDispatch, TransportReading) {
        self.dispatch_transport_impl(commands, false)
    }

    /// `wait` 只对设备腿有意义：控制腿本来就在本线程量子边界落地。
    fn dispatch_transport_impl(
        &mut self,
        commands: &[TransportCommand],
        wait: bool,
    ) -> (TransportDispatch, TransportReading) {
        let requested = commands.len();
        if self.events.is_none() {
            self.pending_expectation = None;
            return (
                TransportDispatch {
                    channel: false,
                    requested,
                    written: 0,
                    pending: 0,
                    confirmed: false,
                },
                TransportReading::cold(),
            );
        }
        let commands_applied_before = self.transport().commands_applied;
        let events: Vec<EngineEvent> = commands
            .iter()
            .map(|command| EngineEvent::Transport { command: *command })
            .collect();
        let mut written = match self.events.as_mut() {
            Some(sender) => sender.publish(&events),
            None => 0,
        };
        let control = self.runtime.is_some();
        let mut pumped = 0u64;
        if control {
            let mut attempts = 0u64;
            while written < requested && attempts < CONTROL_TRANSPORT_RETRY_PUMPS {
                self.pump(1);
                pumped += 1;
                attempts += 1;
                if let Some(sender) = self.events.as_mut() {
                    written += sender.publish(&events[written..]);
                }
            }
            self.pump(1);
            pumped += 1;
            self.reanchor_wall_clock_after_transport();
        }
        let mut pending = 0usize;
        if written < requested {
            let room = PENDING_TRANSPORT_CAP.saturating_sub(self.pending_transport.len());
            let enqueue = (requested - written).min(room);
            for event in &events[written..written + enqueue] {
                self.pending_transport.push(*event);
            }
            self.transport_dropped_total += (requested - written - enqueue) as u64;
            if self.pending_transport_expectation.is_none() {
                self.pending_transport_expectation = Some(TransportExpectation::of(commands));
                self.pending_transport_deadline =
                    Some(std::time::Instant::now() + PENDING_TRANSPORT_TIMEOUT);
            }
            pending = enqueue;
        }
        let min_applied =
            (written > 0).then(|| commands_applied_before.saturating_add(written as u64));
        let expectation = TransportExpectation::of(commands).with_min_commands_applied(min_applied);
        let mut actual_after_dispatch = self.transport();
        let confirmed = if written == requested {
            if control {
                expectation.satisfied_by(&actual_after_dispatch)
            } else if wait {
                let confirmed = self.await_device_commands(&expectation);
                actual_after_dispatch = self.transport();
                confirmed
            } else {
                expectation.satisfied_by(&actual_after_dispatch)
            }
        } else {
            false
        };
        let mut reading = actual_after_dispatch;
        if confirmed {
            self.pending_expectation = None;
        } else if !control && !wait && written + pending >= requested && requested > 0 {
            let now = std::time::Instant::now();
            let optimistic = expectation.optimistic_reading(actual_after_dispatch);
            self.pending_expectation = Some(PendingTransportExpectation {
                expectation,
                optimistic,
                sent_at: now,
                deadline: now + GUI_TRANSPORT_CONFIRM_TIMEOUT,
            });
            reading = optimistic;
        } else if !control && !wait {
            self.pending_expectation = None;
        }
        for command in commands {
            self.journal.push(TransportActionRecord {
                command: *command,
                state_after: actual_after_dispatch.state,
                position_ticks_after: actual_after_dispatch.position_ticks,
                quanta_pumped: pumped,
            });
        }
        (
            TransportDispatch {
                channel: true,
                requested,
                written,
                pending,
                confirmed,
            },
            reading,
        )
    }

    /// ⭐ `T-FIX-240`：把 pending 队列里没进环的走带事件补写进去。
    fn flush_pending_transport(&mut self) {
        if self.pending_transport.is_empty() {
            self.pending_transport_expectation = None;
            self.pending_transport_deadline = None;
            return;
        }
        if self
            .pending_transport_deadline
            .is_some_and(|deadline| std::time::Instant::now() >= deadline)
        {
            self.transport_dropped_total += self.pending_transport.len() as u64;
            self.pending_transport.clear();
            self.pending_transport_expectation = None;
            self.pending_transport_deadline = None;
            return;
        }
        let mut pushed = 0usize;
        if let Some(sender) = self.events.as_mut() {
            pushed = sender.publish(&self.pending_transport);
        }
        if pushed > 0 {
            self.pending_transport.drain(..pushed);
        }
        if self.pending_transport.is_empty() {
            self.pending_transport_expectation = None;
            self.pending_transport_deadline = None;
        }
    }

    /// ⭐ `T-FIX-240`：pending 队列里还剩多少条走带命令（判据与界面回执读它）。
    #[must_use]
    pub const fn pending_transport_len(&self) -> usize {
        self.pending_transport.len()
    }

    /// ⭐ `T-FIX-240`：至今**真正丢掉**的走带命令累计条数（pending 超期 / 超上限）。
    #[must_use]
    pub const fn transport_dropped_total(&self) -> u64 {
        self.transport_dropped_total
    }

    /// ⭐ `T-FIX-240`：pending 队列的后置条件此刻是否成立（队列空且期望成立）。
    #[must_use]
    pub fn pending_transport_satisfied(&self) -> bool {
        self.pending_transport.is_empty()
            && self
                .pending_transport_expectation
                .as_ref()
                .is_none_or(|expectation| expectation.satisfied_by(&self.transport()))
    }

    /// ⭐ L-01：60 Hz 心跳取一帧 GUI 走带读数。
    pub fn gui_transport_frame(&mut self) -> GuiTransportFrame {
        self.gui_transport_frame_at(std::time::Instant::now())
    }

    /// 判据可注入 `now` 的版本（避免测试真的 `sleep` 1 s）。
    fn gui_transport_frame_at(&mut self, now: std::time::Instant) -> GuiTransportFrame {
        let actual = self.transport();
        let pending = some_or_return!(
            self.pending_expectation,
            GuiTransportFrame {
                reading: actual,
                pending: false,
                timed_out: false,
                waited: None,
            }
        );
        let waited = now.saturating_duration_since(pending.sent_at);
        if pending.expectation.satisfied_by(&actual) {
            self.pending_expectation = None;
            return GuiTransportFrame {
                reading: actual,
                pending: false,
                timed_out: false,
                waited: Some(waited),
            };
        }
        if now >= pending.deadline {
            self.pending_expectation = None;
            return GuiTransportFrame {
                reading: actual,
                pending: false,
                timed_out: true,
                waited: Some(waited),
            };
        }
        GuiTransportFrame {
            reading: pending.optimistic,
            pending: true,
            timed_out: false,
            waited: None,
        }
    }

    /// ⭐ `T-FIX-240` 的判据缝：给**没有运行时**的宿主装一条事件环，并把读者交出去。
    #[doc(hidden)]
    pub fn install_event_channel_for_criteria(
        &mut self,
        capacity: usize,
    ) -> yeban_engine::ring::EventReceiver {
        let (sender, receiver) = yeban_engine::ring::event_channel(capacity);
        self.events = Some(sender);
        receiver
    }

    /// ⭐ 任务单 `#283`：**产品路径的场景启动**（Session View 的场景按钮 → 引擎）。
    pub fn queue_scene_launch(&mut self, request: SceneLaunchRequest) -> SceneLaunchDisposition {
        let SceneLaunchRequest {
            scene_id,
            tempo_bpm,
            quantization,
            time_signature,
        } = request;
        if let Some(runtime) = self.runtime.as_deref_mut() {
            runtime.queue_scene_launch(scene_id, tempo_bpm, quantization, time_signature);
            return SceneLaunchDisposition::Direct;
        }
        let sender = some_or_return!(self.events.as_mut(), SceneLaunchDisposition::NoEngine);
        let written = sender.publish(&[EngineEvent::SceneLaunch {
            scene_id,
            tempo_bpm,
            quantization,
            time_signature,
        }]);
        if written == 1 {
            SceneLaunchDisposition::QueuedToDevice
        } else {
            SceneLaunchDisposition::EventQueueFull
        }
    }

    /// ⭐ **产品路径的逐格片段激发**（Session View 的格子 → 引擎）。
    pub fn queue_clip_launch(
        &mut self,
        track_id: EntityId,
        placement_id: EntityId,
        quantization: LaunchQuantization,
        time_signature: TimeSignature,
    ) -> ClipLaunchDisposition {
        let project = some_or_return!(
            self.project_reader
                .as_ref()
                .and_then(|reader| reader())
                .map(std::sync::Arc::new)
                .or_else(|| self.last_project.as_ref().map(std::sync::Arc::clone)),
            ClipLaunchDisposition::NoEngine
        );
        let project: &YebanProjectV1 = &project;
        let reading = some_or_return!(
            self.transport_mirror.as_ref().map(|mirror| mirror.read()),
            ClipLaunchDisposition::NoEngine
        );
        let start_transport = !reading.state.is_running();
        let track = some_or_return!(
            project.tracks.get(&track_id),
            ClipLaunchDisposition::SlotNotFound
        );
        let placement = some_or_return!(
            track.clips.get(&placement_id).copied(),
            ClipLaunchDisposition::SlotNotFound
        );
        let duration_ticks = placement.duration_ticks;
        if duration_ticks == 0 {
            return ClipLaunchDisposition::EmptySpan;
        }
        let bar_grid = if project.time_signature_map.is_empty() {
            None
        } else {
            let grid = some_or_return!(
                yeban_model::BarGrid::new(time_signature, &project.time_signature_map),
                ClipLaunchDisposition::ProjectionError
            );
            Some(grid)
        };
        let switch_tick = yeban_engine::transport::next_launch_quantization_tick_with_grid(
            reading.position_ticks,
            quantization,
            time_signature,
            bar_grid.as_ref(),
        );
        if switch_tick == u64::MAX {
            return ClipLaunchDisposition::ProjectionError;
        }
        let clip_start_tick = if start_transport {
            reading.position_ticks
        } else {
            switch_tick
        };
        let end_tick = if start_transport {
            duration_ticks
        } else {
            switch_tick.saturating_add(duration_ticks)
        };

        let mut filtered = project.clone();
        for target in filtered.tracks.values_mut() {
            target.clips.clear();
        }
        let target_track = some_or_return!(
            filtered.tracks.get_mut(&track_id),
            ClipLaunchDisposition::SlotNotFound
        );
        let mut launched = placement;
        launched.start_tick = clip_start_tick;
        target_track.clips.insert(placement_id, launched);
        filtered.take_groups.clear();
        self.last_clip_launch_probe = Some(ClipLaunchProbe {
            track_id,
            placement_id,
            clip_count: filtered
                .tracks
                .values()
                .map(|candidate| candidate.clips.len())
                .sum(),
        });

        let _ = self.drain_arm_outcomes();
        let snapshot =
            match Self::project_snapshot_with_ir(&filtered, 2, self.audio_asset_source.as_ref()) {
                Ok(snapshot) => snapshot,
                Err(_) => return ClipLaunchDisposition::ProjectionError,
            };
        match self.arm_precheck(&snapshot, &filtered) {
            Ok(true) => return ClipLaunchDisposition::Busy,
            Ok(false) => {}
            Err(_) => return ClipLaunchDisposition::ProjectionError,
        }
        let snapshot = match self.arm_pending_sfz_into_snapshot(snapshot, &filtered) {
            Ok(snapshot) => snapshot,
            Err(_) => return ClipLaunchDisposition::ProjectionError,
        };
        let snapshot = std::sync::Arc::new(self.arm_audio_clips_into_snapshot(&filtered, snapshot));

        if let Some(runtime) = self.runtime.as_deref_mut() {
            if runtime.is_auditioning() || runtime.is_clip_launching() {
                return ClipLaunchDisposition::Busy;
            }
            if self.audition_branch.is_none() {
                let main_snapshot = some_or_return!(
                    self.slot.as_ref().map(|slot| slot.current()),
                    ClipLaunchDisposition::NoEngine
                );
                let (branch, retire) = audition::branch_from_snapshots(
                    main_snapshot,
                    std::sync::Arc::clone(&snapshot),
                );
                runtime.attach_audition_branch(&branch.proposal_slot, retire);
                self.audition_branch = Some(branch);
            }
            if let Some(branch) = self.audition_branch.as_mut() {
                branch.proposal_slot.publish((*snapshot).clone());
                branch.proposal_snapshot = snapshot;
            }
            return match runtime.begin_clip_launch(
                switch_tick,
                end_tick,
                time_signature,
                start_transport,
            ) {
                Ok(()) => ClipLaunchDisposition::Direct,
                Err(yeban_engine::rt::ClipLaunchRefusal::Busy) => ClipLaunchDisposition::Busy,
                Err(yeban_engine::rt::ClipLaunchRefusal::EmptySpan) => {
                    ClipLaunchDisposition::EmptySpan
                }
                Err(yeban_engine::rt::ClipLaunchRefusal::NoBranch) => {
                    ClipLaunchDisposition::NoBranch
                }
            };
        }

        if self.is_clip_launching() == Some(true) {
            return ClipLaunchDisposition::Busy;
        }
        let branch = some_or_return!(
            self.audition_branch.as_mut(),
            ClipLaunchDisposition::NoBranch
        );
        branch.proposal_slot.publish((*snapshot).clone());
        branch.proposal_snapshot = snapshot;
        let sender = some_or_return!(self.events.as_mut(), ClipLaunchDisposition::NoEngine);
        let written = sender.publish(&[EngineEvent::ClipLaunch {
            switch_tick,
            end_tick,
            time_signature,
            start_transport,
        }]);
        if written == 1 {
            ClipLaunchDisposition::QueuedToDevice
        } else {
            ClipLaunchDisposition::EventQueueFull
        }
    }

    /// 频段独奏（Songmap follow-ons (a)）：设定监听总线的独奏频段。
    pub fn set_band_solo(&mut self, band: Option<u8>) -> BandSoloDisposition {
        let disposition = if let Some(runtime) = self.runtime.as_deref_mut() {
            runtime.set_band_solo(band);
            BandSoloDisposition::Direct
        } else if let Some(sender) = self.events.as_mut() {
            let written = sender.publish(&[EngineEvent::BandSolo { band }]);
            if written == 1 {
                BandSoloDisposition::QueuedToDevice
            } else {
                BandSoloDisposition::EventQueueFull
            }
        } else {
            BandSoloDisposition::NoEngine
        };
        if disposition.is_delivered() {
            self.desired_band_solo = band;
        }
        disposition
    }

    /// 频段独奏（Songmap follow-ons (a)）：引擎侧当前独奏的频段。
    #[must_use]
    pub fn band_solo(&self) -> Option<Option<u8>> {
        self.runtime.as_deref().map(EngineRuntime::band_solo)
    }

    /// ⭐ 任务单 `#283`：引擎侧**有没有**排队的场景启动（判据读口）。
    #[must_use]
    pub fn has_pending_scene_launch(&self) -> Option<bool> {
        self.runtime
            .as_deref()
            .map(EngineRuntime::has_pending_scene_launch)
    }

    /// ⭐ 任务单 `#283`：引擎累计**真的生效**过的场景启动次数（判据读口）。
    #[must_use]
    pub fn scene_launches_applied(&self) -> Option<u64> {
        self.runtime
            .as_deref()
            .map(EngineRuntime::scene_launches_applied)
    }

    /// ⭐ 最近一次逐格激发的过滤投影探针（测试/审计用，见 [`ClipLaunchProbe`]）。
    #[must_use]
    pub const fn last_clip_launch_probe(&self) -> Option<ClipLaunchProbe> {
        self.last_clip_launch_probe
    }

    /// ⭐ 逐格片段激发是否**真的在响**（设备腿也读得到，因为读数走
    #[must_use]
    pub fn is_clip_launching(&self) -> Option<bool> {
        self.transport_mirror
            .as_ref()
            .map(|mirror| mirror.clip_launch_active())
    }

    /// 等设备回调把**至少** `expected` 条命令应用掉（控制线程，有界轮询）。
    fn await_device_commands(&self, expectation: &TransportExpectation) -> bool {
        let mirror = some_or_return!(self.transport_mirror.as_ref(), false);
        let deadline = std::time::Instant::now() + DEVICE_COMMAND_TIMEOUT;
        loop {
            if expectation.satisfied_by(&mirror.read()) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(DEVICE_COMMAND_POLL);
        }
    }

    /// 推 `quanta` 个运行时量子（每个量子 [`DEFAULT_BLOCK_FRAMES`] 帧），返回实际推进数。
    pub fn pump(&mut self, quanta: u64) -> u64 {
        self.flush_pending_transport();
        let driven = self.drive_audio(quanta);
        self.drain_retired();
        driven
    }

    /// 只推量子、**不**排空退役队列（返回实际推进数；没有引擎时 0）。
    pub fn drive_audio(&mut self, quanta: u64) -> u64 {
        let runtime = some_or_return!(self.runtime.as_mut(), 0);
        let channels = self
            .slot
            .as_ref()
            .map_or(2, |slot| slot.current().channels().max(1));
        let mut output = vec![0.0_f32; DEFAULT_BLOCK_FRAMES * usize::from(channels)];
        for _ in 0..quanta {
            runtime.process_quantum(&mut output, channels);
        }
        quanta
    }

    /// 墙钟泵送：控制面模式下按真实时间推进量子（无声）。
    pub fn pump_wall_clock(&mut self) -> u64 {
        let now = std::time::Instant::now();
        if !self.wall_clock_is_pumpable() {
            self.reset_wall_clock_anchor();
            return 0; // 停住 / 设备腿：不立锚、不泵（暂停期间不欠量）。
        }
        let Some(last) = self.wall_clock_pump_last.replace(now) else {
            return 0; // 锚点刚立：这一跳只记时，不泵。
        };
        self.pump_wall_clock_for(now.duration_since(last))
    }

    /// 墙钟泵送的前提：**控制驱动**（`runtime` 在手里）且走带**播放中**。
    fn wall_clock_is_pumpable(&self) -> bool {
        self.runtime.is_some() && self.transport().state.is_running()
    }

    /// 丢掉墙钟锚点与余帧（停住 / 设备腿 / 换代）。
    fn reset_wall_clock_anchor(&mut self) {
        self.wall_clock_pump_last = None;
        self.wall_clock_pump_debt_frames = 0.0;
    }

    /// ⭐ `ISS-MX3GKUZ7-72E1F2`：**一批走带命令之后重建墙钟基准**。
    fn reanchor_wall_clock_after_transport(&mut self) {
        self.wall_clock_pump_debt_frames = 0.0;
        if self.wall_clock_is_pumpable() {
            self.wall_clock_pump_last = Some(std::time::Instant::now());
        } else {
            self.reset_wall_clock_anchor();
        }
    }

    /// 可注入时长的泵送核（判据入口；生产只走 [`Self::pump_wall_clock`]）。
    fn pump_wall_clock_for(&mut self, elapsed: std::time::Duration) -> u64 {
        if !self.wall_clock_is_pumpable() {
            self.reset_wall_clock_anchor();
            return 0;
        }
        let sample_rate = some_or_return!(
            self.slot.as_ref().map(|slot| slot.current().sample_rate()),
            0
        );
        let frames =
            elapsed.as_secs_f64() * f64::from(sample_rate) + self.wall_clock_pump_debt_frames;
        let quanta = (frames / DEFAULT_BLOCK_FRAMES as f64) as u64;
        let quanta = quanta.min(WALL_CLOCK_PUMP_MAX_QUANTA_PER_TICK);
        self.wall_clock_pump_debt_frames = frames - quanta as f64 * DEFAULT_BLOCK_FRAMES as f64;
        self.pump(quanta)
    }

    /// 播放（**位置保留** ⇒ 停住之后从这里继续）。
    pub fn play(&mut self) -> TransportReading {
        self.send_transport(&[TransportCommand::Play])
    }

    /// ⭐ L-01：GUI 播放（非阻塞；返回乐观读数，心跳确认/回弹）。
    pub fn play_nonblocking(&mut self) -> TransportReading {
        self.send_transport_nonblocking(&[TransportCommand::Play])
    }

    /// ⭐ 把**任意引擎事件**（音符开/关、参数、走带）写进**既有的** UI→引擎通道。
    #[must_use]
    pub fn event_bulk_push_calls(&self) -> u64 {
        self.events
            .as_ref()
            .map_or(0, |sender| sender.bulk_push_calls())
    }

    /// 把音符/参数事件推给实时引擎(与 `--midi-in` 的"弹一下就响"同一条通道)。
    pub fn send_engine_events(&mut self, events: &[EngineEvent]) -> usize {
        let written = match self.events.as_mut() {
            Some(sender) => sender.publish(events),
            None => 0,
        };
        for event in events.get(..written).unwrap_or_default() {
            if let EngineEvent::ControlChange { controller, value } = event {
                self.control_change.apply(*controller, *value);
            }
        }
        written
    }

    /// ⭐ **离线渲染**：把 `quanta` 个量子推进运行时，并把**真实输出**取回来。
    pub fn render_into(&mut self, out: &mut [f32], channels: u16, quanta: u64) -> u64 {
        let channels = channels.max(1);
        let block = DEFAULT_BLOCK_FRAMES * usize::from(channels);
        let capacity = u64::try_from(out.len() / block).unwrap_or(0);
        let quanta = quanta.min(capacity);
        let runtime = some_or_return!(self.runtime.as_mut(), 0);
        let bypass = runtime.monitor_bypass();
        runtime.set_monitor_bypass(true);
        for index in 0..quanta {
            let start = usize::try_from(index).unwrap_or(0) * block;
            let end = start + block;
            runtime.process_quantum(&mut out[start..end], channels);
        }
        runtime.set_monitor_bypass(bypass);
        quanta
    }

    /// 离线渲染时一个量子对应的**帧数**（`DEFAULT_BLOCK_FRAMES`）。
    #[must_use]
    pub const fn quantum_frames() -> usize {
        DEFAULT_BLOCK_FRAMES
    }

    /// 停住（**位置保留**）。"回到起始点"用 [`Self::stop_and_rewind`]。
    pub fn stop(&mut self) -> TransportReading {
        self.send_transport(&[TransportCommand::Stop])
    }

    /// ⭐ L-01：GUI 停住（非阻塞；返回乐观读数，心跳确认/回弹）。
    pub fn stop_nonblocking(&mut self) -> TransportReading {
        self.send_transport_nonblocking(&[TransportCommand::Stop])
    }

    /// 停止并回到 tick 0：**一条批量里的两条命令**（`Stop` + `SeekTicks(0)`），
    pub fn stop_and_rewind(&mut self) -> TransportReading {
        self.send_transport(&[TransportCommand::Stop, TransportCommand::SeekTicks(0)])
    }

    /// ⭐ L-01：GUI 停止并回起点（非阻塞）。
    pub fn stop_and_rewind_nonblocking(&mut self) -> TransportReading {
        self.send_transport_nonblocking(&[TransportCommand::Stop, TransportCommand::SeekTicks(0)])
    }

    /// ⭐ T-FIX-2004162：**从起点重新起播**（结尾态按一次 `Space` 的落点）。
    pub fn restart_from_start(&mut self) -> TransportReading {
        self.send_transport(&[TransportCommand::SeekTicks(0), TransportCommand::Play])
    }

    /// ⭐ L-01：GUI 从起点重新起播（非阻塞）。
    pub fn restart_from_start_nonblocking(&mut self) -> TransportReading {
        self.send_transport_nonblocking(&[TransportCommand::SeekTicks(0), TransportCommand::Play])
    }

    /// 播放 / 停住的切换（界面 `toggle-play` 的落点）。
    pub fn toggle_play(&mut self) -> TransportReading {
        if self.transport().state.is_running() {
            self.stop()
        } else {
            self.play()
        }
    }

    /// ⭐ L-01：GUI 播放/暂停切换（非阻塞；判断用乐观帧，连点也按界面所见切换）。
    pub fn toggle_play_nonblocking(&mut self) -> TransportReading {
        if self.gui_transport_frame().reading.state.is_running() {
            self.stop_nonblocking()
        } else {
            self.play_nonblocking()
        }
    }

    /// 定位到 `tick`（960 PPQ），播放状态不变。
    pub fn seek(&mut self, tick: u64) -> TransportReading {
        self.send_transport(&[TransportCommand::SeekTicks(tick)])
    }

    /// ⭐ L-01：GUI 定位（非阻塞；返回乐观位置，心跳确认/回弹）。
    pub fn seek_nonblocking(&mut self, tick: u64) -> TransportReading {
        self.send_transport_nonblocking(&[TransportCommand::SeekTicks(tick)])
    }

    /// 主线程腿：把退役队列里的旧快照真正 **Drop** 掉（[`RetireQueue::drain`]）。
    pub fn drain_retired(&mut self) -> usize {
        let drained = self
            .retire
            .as_mut()
            .map_or(0, |queue| queue.drain(RETIRE_CAPACITY));
        self.note_retire_drain(drained);
        drained
    }
}

#[cfg(test)]
mod prewarm_tests {
    use super::*;
    use std::time::Instant;
    use yeban_model::project::{SampleRate, SamplerBinding, TrackKind, TrackV3};

    fn write_stereo_wav(path: &std::path::Path, sample_rate: u32, frames: usize, freq_hz: f32) {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(path, spec).expect("create wav");
        let step = std::f32::consts::TAU * freq_hz / sample_rate as f32;
        for i in 0..frames {
            let s = (i as f32 * step).sin() * 0.5;
            let sample = (s * i16::MAX as f32) as i16;
            writer.write_sample(sample).expect("write L");
            writer.write_sample(sample).expect("write R");
        }
        writer.finalize().expect("finalize wav");
    }

    #[test]
    fn prewarm_project_assets_hits_sfz_cache_on_reload() {
        let mpath = crate::builtin_sounds::manifest_path();
        let t0 = Instant::now();
        let raw = std::fs::read_to_string(&mpath).expect("read manifest");
        let parsed = crate::builtin_sounds::parse_manifest(&raw).expect("parse manifest");
        let manifest_before_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let bg_sounds = std::thread::spawn(|| {
            crate::builtin_sounds::load_builtin_sounds().expect("bg load_builtin_sounds")
        })
        .join()
        .expect("join bg manifest");
        let t1 = Instant::now();
        let cached =
            crate::builtin_sounds::load_builtin_sounds().expect("cached load_builtin_sounds");
        let manifest_after_ms = t1.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(parsed.len(), bg_sounds.len());
        assert_eq!(parsed.len(), cached.len());

        let tmp = tempfile::tempdir().expect("tempdir");
        let mut project = crate::host::new_project_archive().project;
        project.audio_config.sample_rate = SampleRate::Hz44100;
        for inst in 0..4usize {
            let inst_dir = tmp.path().join(format!("inst_{inst}"));
            std::fs::create_dir_all(&inst_dir).expect("mkdir inst");
            let mut sfz = String::from("<group>\n");
            for reg in 0..8usize {
                let wav_name = format!("note_{reg:02}.wav");
                let wav_path = inst_dir.join(&wav_name);
                let note = 36 + reg * 4;
                let freq = 440.0 * 2.0_f32.powf((note as f32 - 69.0) / 12.0);
                write_stereo_wav(&wav_path, 44_100, 44_100, freq);
                sfz.push_str(&format!(
                    "<region> sample={wav_name} lokey={} hikey={} pitch_keycenter={note}\n",
                    note.saturating_sub(2),
                    note + 1
                ));
            }
            let sfz_path = inst_dir.join(format!("inst_{inst}.sfz"));
            std::fs::write(&sfz_path, sfz).expect("write sfz");

            let id = EntityId::new();
            let track = TrackV3 {
                id,
                name: format!("SFZ Track {inst}"),
                kind: TrackKind::Midi,
                sampler: Some(SamplerBinding {
                    path: sfz_path.to_string_lossy().into_owned(),
                    note_octave_override: None,
                }),
                ..TrackV3::default()
            };
            project.tracks.insert(id, track);
        }

        // BEFORE: cold reload directly on UI thread
        let mut host_before = EngineHost::new();
        host_before.set_quiet_diagnostics(true);
        host_before.set_project_dir(Some(tmp.path().to_path_buf()));
        let t2 = Instant::now();
        let rebuild_before = host_before.reload(&project, 1).expect("reload before");
        let reload_before_ms = t2.elapsed().as_secs_f64() * 1000.0;
        let readings_before = host_before.sfz_cache_readings();
        assert_eq!(readings_before.hits, 0);
        assert_eq!(readings_before.misses, 4);

        // AFTER: background prewarm + UI install & reload
        let proj_bg = project.clone();
        let dir_bg = tmp.path().to_path_buf();
        let t_bg = Instant::now();
        let prewarmed = std::thread::spawn(move || {
            EngineHost::prewarm_project_assets(&proj_bg, &[], Some(&dir_bg), &|| false)
        })
        .join()
        .expect("join prewarm");
        let bg_prewarm_ms = t_bg.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(prewarmed.sfz_count(), 4);

        let mut host_after = EngineHost::new();
        host_after.set_quiet_diagnostics(true);
        host_after.set_project_dir(Some(tmp.path().to_path_buf()));
        let t3 = Instant::now();
        host_after.install_prewarmed_assets(prewarmed);
        let rebuild_after = host_after.reload(&project, 1).expect("reload after");
        let reload_after_ms = t3.elapsed().as_secs_f64() * 1000.0;
        let readings_after = host_after.sfz_cache_readings();

        assert_eq!(rebuild_before.tracks, rebuild_after.tracks);
        assert_eq!(readings_after.hits, 4);

        eprintln!(
            "[bench] manifest(8.5MB, {} entries): UI BEFORE={:.3} ms | UI AFTER={:.3} ms ({:.1}x)",
            parsed.len(),
            manifest_before_ms,
            manifest_after_ms,
            manifest_before_ms / manifest_after_ms.max(1e-6)
        );
        eprintln!(
            "[bench] sfz_reload(4 tracks, 32 stereo WAVs): UI BEFORE={:.3} ms | UI AFTER={:.3} ms (hits={}, bg_prewarm={:.3} ms, {:.1}x)",
            reload_before_ms,
            reload_after_ms,
            readings_after.hits,
            bg_prewarm_ms,
            reload_before_ms / reload_after_ms.max(1e-6)
        );
        let total_before = manifest_before_ms + reload_before_ms;
        let total_after = manifest_after_ms + reload_after_ms;
        eprintln!(
            "[bench] total_ui_block: BEFORE={:.3} ms | AFTER={:.3} ms ({:.1}x, -{:.1}%)",
            total_before,
            total_after,
            total_before / total_after.max(1e-6),
            (1.0 - total_after / total_before) * 100.0
        );
    }
}

#[cfg(all(test, feature = "in-process-mcp"))]
mod frozen_zero_copy_tests {
    use super::*;
    use std::sync::Arc;
    use yeban_engine::snapshot::FrozenAudio;

    #[test]
    fn cached_frozen_bake_reuses_digest_and_pcm_without_rehash_or_sample_clone() {
        let mut project = yeban_model::samples::filled_project();
        let track_id = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .expect("filled project 至少一条非主总线轨")
            .id;
        project
            .tracks
            .get_mut(&track_id)
            .expect("目标轨存在")
            .frozen = Some(true);

        let pcm = FrozenAudio::new(
            Arc::from([0.25f32, -0.5, 0.75, -1.0]),
            Arc::from([-0.25f32, 0.5, -0.75, 1.0]),
            project.audio_config.sample_rate.hz(),
        )
        .expect("等长立体声 PCM");
        let key = crate::freeze_bake::bake_cache_key_for_track(&project, track_id)
            .expect("冻结轨必须能算出逐轨缓存键");
        let sentinel_digest = "sentinel:not-recomputed".to_owned();

        let mut host = EngineHost::new();
        host.frozen_bake_cache
            .insert(track_id, (key, pcm.clone(), sentinel_digest.clone()));
        let snapshot = EngineSnapshot::from_project(&project, 0).expect("快照");
        let injected = host.arm_frozen_tracks_into_snapshot(&project, snapshot);

        assert_eq!(
            host.frozen_bake_report.from_cache, 1,
            "命中缓存必须走 from_cache 路径"
        );
        assert_eq!(
            host.frozen_bake_report.baked[0].digest, sentinel_digest,
            "缓存路径不得重算摘要；若重算会得到真实摘要而不是哨兵"
        );
        let applied = injected
            .frozen_audio(&track_id)
            .expect("注入后的快照持有冻结 PCM");
        assert_eq!(
            applied.left().as_ptr(),
            pcm.left().as_ptr(),
            "左声道必须复用同一 Arc 分配，不得复制采样"
        );
        assert_eq!(
            applied.right().as_ptr(),
            pcm.right().as_ptr(),
            "右声道必须复用同一 Arc 分配，不得复制采样"
        );
    }

    #[test]
    fn deferred_freeze_bake_queues_notice_only_after_async_terminal_state() {
        let mut project = yeban_model::samples::filled_project();
        let track = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .expect("filled project 至少一条非主总线轨")
            .id;
        let mut host = EngineHost::new();
        host.set_quiet_diagnostics(true);
        host.reload(&project, 1).expect("初始快照");
        project.tracks.get_mut(&track).expect("目标轨存在").frozen = Some(true);
        let mark = EditMark {
            head: Some(EntityId::new()),
            undone: 0,
        };
        assert_eq!(
            host.publish_project(&project, mark).expect("首冻发布"),
            PublishOutcome::Deferred,
            "后台烘焙入队时首冻必须返回 Deferred"
        );
        assert!(
            host.take_deferred_freeze_bake_notices().is_empty(),
            "Deferred 首冻不得提前报完成"
        );
        host.watch_deferred_freeze_bake(track);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            match host.publish_project(&project, mark).expect("轮询发布") {
                PublishOutcome::Published(_) => break,
                PublishOutcome::Deferred => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "等待冻结烘焙异步结果超时"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        }
        let notices = host.take_deferred_freeze_bake_notices();
        assert_eq!(notices.len(), 1, "异步落终态后应恰好投一条通知");
        assert_eq!(notices[0].track, track);
        if notices[0].skipped_reason.is_none() {
            assert!(
                host.frozen_bake_report()
                    .baked
                    .iter()
                    .any(|baked| baked.track == track),
                "无跳过原因的通知必须对应真实烘焙成功"
            );
        }
        assert!(
            host.take_deferred_freeze_bake_notices().is_empty(),
            "通知取走后不得重复投递"
        );
    }

    #[test]
    fn deferred_freeze_failure_notice_carries_reason_after_drain() {
        let mut project = yeban_model::samples::filled_project();
        let track = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .expect("filled project 至少一条非主总线轨")
            .id;
        project.tracks.get_mut(&track).expect("目标轨存在").frozen = Some(true);
        let key =
            crate::freeze_bake::bake_cache_key_for_track(&project, track).expect("冻结轨缓存键");
        let mut host = EngineHost::new();
        host.watch_deferred_freeze_bake(track);
        host.frozen_bake_failures
            .insert((track, key), "NoAudibleContent: probe".to_owned());
        let snapshot = EngineSnapshot::from_project(&project, 0).expect("快照");
        let _ = host.arm_frozen_tracks_into_snapshot(&project, snapshot);
        let notices = host.take_deferred_freeze_bake_notices();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].track, track);
        assert_eq!(
            notices[0].skipped_reason.as_deref(),
            Some("NoAudibleContent: probe"),
            "异步失败通知必须带逐字原因"
        );
    }

    #[test]
    fn stale_frozen_bake_failure_is_pruned_when_cache_key_changes_and_retried_on_rollback() {
        let mut base_project = yeban_model::samples::filled_project();
        let track = base_project
            .tracks
            .values()
            .find(|track| track.id != base_project.master_bus_track_id)
            .expect("filled project 至少一条非主总线轨")
            .id;
        let mut host = EngineHost::new();
        host.set_quiet_diagnostics(true);
        host.reload(&base_project, 1).expect("初始快照");
        base_project
            .tracks
            .get_mut(&track)
            .expect("目标轨存在")
            .frozen = Some(true);
        let project_a = base_project;
        let key_a = crate::freeze_bake::bake_cache_key_for_track(&project_a, track).expect("key A");
        host.frozen_bake_failures
            .insert((track, key_a.clone()), "old-key-failure".to_owned());
        let mark_a = EditMark {
            head: Some(EntityId::new()),
            undone: 0,
        };
        assert!(matches!(
            host.publish_project(&project_a, mark_a).expect("publish A"),
            PublishOutcome::Published(_)
        ));
        assert!(
            host.frozen_bake_report()
                .skipped
                .iter()
                .any(|skip| skip.track == track && skip.reason == "old-key-failure"),
            "当前 key 的失败记录应生效并报告跳过"
        );

        let mut project_b = project_a.clone();
        project_b.rng_seed = project_b.rng_seed.wrapping_add(1);
        let key_b = crate::freeze_bake::bake_cache_key_for_track(&project_b, track).expect("key B");
        assert_ne!(key_a, key_b);
        host.frozen_bake_failures
            .insert((track, key_b.clone()), "new-key-failure".to_owned());
        let mark_b = EditMark {
            head: Some(EntityId::new()),
            undone: 0,
        };
        assert!(matches!(
            host.publish_project(&project_b, mark_b).expect("publish B"),
            PublishOutcome::Published(_)
        ));
        assert!(
            !host
                .frozen_bake_failures
                .contains_key(&(track, key_a.clone())),
            "切到新 key 后旧 key 失败项必须清除，不能永驻"
        );
        assert!(host.frozen_bake_failures.contains_key(&(track, key_b)));

        let mark_rollback = EditMark {
            head: Some(EntityId::new()),
            undone: 0,
        };
        assert_eq!(
            host.publish_project(&project_a, mark_rollback)
                .expect("rollback publish"),
            PublishOutcome::Deferred,
            "回退旧 key 后应重新派发烘焙（Deferred），不得命中陈旧失败永不重试"
        );
    }
}

#[cfg(test)]
mod t20380_tests {
    use super::*;
    use std::time::{Duration, Instant};
    use yeban_model::samples::{filled_project, filled_project_assets};
    use yeban_model::{
        AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, TrackKind,
    };

    fn id(n: usize) -> EntityId {
        format!("{n:026}").parse().expect("entity id")
    }

    fn mark(tag: u128) -> EditMark {
        EditMark {
            head: Some(format!("{tag:026}").parse().expect("head id")),
            undone: 0,
        }
    }

    fn wait_published(
        host: &mut EngineHost,
        project: &yeban_model::YebanProjectV1,
        mark: EditMark,
    ) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match host.publish_project(project, mark).expect("publish") {
                PublishOutcome::Published(_) => return,
                PublishOutcome::Deferred => {
                    assert!(Instant::now() < deadline, "等待音频异步发布超时");
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    /// T-FIX-2020380：批量改 stretch/pitch 后首次发布必须毫秒级 Deferred（后台按精确
    /// 键预渲染，不再在 UI 线程同步跑 DSP），后台完成后命中缓存发布并接上全部 PCM。
    #[test]
    fn batch_stretch_pitch_publish_is_async_then_cached() {
        let mut initial = filled_project();
        let assets = filled_project_assets();
        let (asset, bytes) = assets.first().expect("filled asset").clone();
        let audio_track = initial
            .tracks
            .values()
            .find(|track| track.kind == TrackKind::Audio)
            .expect("audio track")
            .id;
        let mut clip_ids = Vec::with_capacity(82);
        initial
            .tracks
            .get_mut(&audio_track)
            .expect("track")
            .clips
            .clear();
        initial
            .clip_pool
            .retain(|_, entry| !matches!(entry.content, ClipContent::Audio { .. }));
        for index in 0..82usize {
            let clip_id = id(50_000 + index);
            clip_ids.push(clip_id);
            initial.clip_pool.insert(
                clip_id,
                ClipPoolEntry {
                    id: clip_id,
                    name: format!("StretchClip{index}"),
                    content: ClipContent::Audio {
                        asset: asset.clone(),
                        gain_db: 0.0,
                        stretch_ratio: 1.0,
                        pitch_shift_cents: 0.0,
                        reverse: false,
                        pan: 0.0,
                        send_db: -60.0,
                    },
                },
            );
            initial
                .tracks
                .get_mut(&audio_track)
                .expect("track")
                .clips
                .insert(
                    id(60_000 + index),
                    ClipPlacement {
                        id: id(60_000 + index),
                        clip_id,
                        start_tick: (index as u64) * 480,
                        duration_ticks: 480,
                        loop_config: LoopConfig::default(),
                        muted: false,
                        solo: false,
                        offset_samples: None,
                        fade_in_ticks: None,
                        fade_out_ticks: None,
                        source_start_samples: None,
                    },
                );
        }

        let mut host = EngineHost::new();
        host.set_quiet_diagnostics(true);
        let source_asset: AssetHash = asset.clone();
        host.set_audio_asset_source(Box::new(move |hash| {
            (hash == &source_asset).then(|| bytes.clone())
        }));
        host.reload(&initial, 1).expect("reload");
        wait_published(&mut host, &initial, mark(1));

        let mut changed = initial.clone();
        for (index, clip_id) in clip_ids.iter().enumerate() {
            let stretch = 1.02_f32 + 0.045_f32 * (index % 5) as f32;
            let pitch = 25.0_f32 * (index % 5) as f32;
            let entry = changed.clip_pool.get_mut(clip_id).expect("clip");
            if let ClipContent::Audio {
                stretch_ratio,
                pitch_shift_cents,
                ..
            } = &mut entry.content
            {
                *stretch_ratio = stretch;
                *pitch_shift_cents = pitch;
            }
        }
        let changed_mark = mark(2);
        let started = Instant::now();
        let outcome = host
            .publish_project(&changed, changed_mark)
            .expect("changed publish");
        let deferred_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(
            outcome,
            PublishOutcome::Deferred,
            "变换未就绪时必须 Deferred（后台预渲染）"
        );
        assert!(
            deferred_ms < 250.0,
            "首次发布不得在 UI 线程同步跑 DSP，实测 {deferred_ms:.2} ms"
        );

        let deadline = Instant::now() + Duration::from_secs(30);
        let (outcome, published_ms) = loop {
            if host.should_publish_now(changed_mark) {
                let published_started = Instant::now();
                let res = host
                    .publish_project(&changed, changed_mark)
                    .expect("cached publish");
                let elapsed_ms = published_started.elapsed().as_secs_f64() * 1000.0;
                if matches!(res, PublishOutcome::Published(_)) {
                    break (res, elapsed_ms);
                }
            }
            assert!(Instant::now() < deadline, "等待后台弹性变换完成超时");
            std::thread::sleep(Duration::from_millis(2));
        };
        let total_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert!(
            matches!(outcome, PublishOutcome::Published(_)),
            "后台完成后发布必须成功: {outcome:?}"
        );
        assert!(
            published_ms < 250.0,
            "命中缓存后的发布不得重跑 DSP，实测 {published_ms:.2} ms"
        );
        let snapshot = host.current_snapshot().expect("snapshot");
        let mut spans = 0usize;
        let mut attached = 0usize;
        for schedule in snapshot.audio_clips().values() {
            for span in schedule.spans() {
                spans += 1;
                if span.has_pcm() {
                    attached += 1;
                }
            }
        }
        assert_eq!(spans, 82, "应发布 82 个音频 span");
        assert_eq!(attached, 82, "全部 span 必须接上变换后的 PCM");
        eprintln!(
            "T-FIX-2020380 deferred={deferred_ms:.2}ms total_async={total_ms:.2}ms cached_publish={published_ms:.2}ms spans={spans} attached={attached}"
        );
    }
}
