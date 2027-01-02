//! 离线母带渲染调度器 [ROAD-M4-004] [ROAD-M4-005] [ARCH-DET-002]。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use rayon::prelude::*;
use sha2::{Digest, Sha256};
use yeban_model::{EntityId, RoutingEdge, RoutingGraph, RoutingKind, TrackV3};

use crate::automation::{
    DeviceParamAutomation, SendGainAutomation, TrackGainAutomation, TrackPanAutomation,
    centered_pan_gains,
};
use crate::inserts::{InsertChain, InsertRuntime};
use crate::pdc::{self, DelayLine, PdcError};
use crate::sum;

/// [ARCH-DET-001] 规定的统一处理块大小: **128 采样点**。
pub const L1_BLOCK_SIZE: usize = 128;

/// 缺省工作线程数：可用并行度（Nightfall v1，Wang 2026-11-01 定：离线渲染缺省改多线程）。
fn default_thread_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

/// 按线程数缓存 Rayon 线程池，避免每次 `RenderPlan::execute` 反复拉起/销毁 OS 线程。
fn cached_thread_pool(thread_count: usize) -> Result<Arc<rayon::ThreadPool>, RenderError> {
    static POOL_CACHE: OnceLock<Mutex<BTreeMap<usize, Arc<rayon::ThreadPool>>>> = OnceLock::new();
    let cache = POOL_CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    {
        let guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pool) = guard.get(&thread_count) {
            return Ok(Arc::clone(pool));
        }
    }
    let built = Arc::new(
        rayon::ThreadPoolBuilder::new()
            .num_threads(thread_count)
            .build()
            .map_err(|error| RenderError::ThreadPool(error.to_string()))?,
    );
    let mut guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = guard.entry(thread_count).or_insert(built);
    Ok(Arc::clone(entry))
}

/// 渲染选项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderOptions {
    /// 处理块大小 (帧)。默认 [`L1_BLOCK_SIZE`]。
    pub block_size: usize,
    /// 工作线程数。`None` = 缺省多线程（可用并行度，与 Rayon 不设 `num_threads`
    pub threads: Option<usize>,
    /// 确定性随机种子 ([ARCH-DET-001] "固定种子 PRNG")。渲染器自身不使用熵源;
    pub seed: u64,
    /// 声道数。
    pub channels: usize,
    /// 总帧数（**输出**帧数：从 [`Self::start_frame`] 起要渲染的帧数）。
    pub frames: u64,
    /// ⭐ 第五份报告 B-1：渲染起点（绝对帧）。`0` = 从头渲染（旧行为
    pub start_frame: u64,
    /// 采样率 (Hz)。
    pub sample_rate: u32,
    /// 额外尾音延展帧数（加在 `frames` 之后，避免截断混响/释放尾音）[P0-3]。
    pub tail_frames: u64,
    /// 区间渲染静默预滚帧数（仅 `start_frame > 0` 时生效，预热有状态效果器）[P0-3]。
    pub pre_roll_frames: u64,
    /// 是否自动补偿 `longest_path_frames` 输出起音延迟（多渲染并裁去前导延迟帧）[P1-10]。
    pub compensate_output_latency: bool,
}

impl Default for RenderOptions {
    /// L1 契约要求的默认配置: 128 帧块、无额外熵源。
    fn default() -> Self {
        Self {
            block_size: L1_BLOCK_SIZE,
            threads: None,
            seed: 0,
            channels: 2,
            frames: 0,
            start_frame: 0,
            sample_rate: yeban_model::DEFAULT_SAMPLE_RATE_HZ,
            tail_frames: 0,
            pre_roll_frames: 0,
            compensate_output_latency: false,
        }
    }
}

impl RenderOptions {
    /// 按 [ARCH-DET-001] 的 L1 条件构造: 固定 128 帧块 + 调用方给定的固定种子。
    #[must_use]
    pub const fn l1(frames: u64, channels: usize, sample_rate: u32, seed: u64) -> Self {
        Self {
            block_size: L1_BLOCK_SIZE,
            threads: None,
            seed,
            channels,
            frames,
            start_frame: 0,
            sample_rate,
            tail_frames: 0,
            pre_roll_frames: 0,
            compensate_output_latency: false,
        }
    }

    /// 只用指定的线程数跑 (判据用: 1/2/4/8 线程必须逐位相同)。
    #[must_use]
    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = Some(threads);
        self
    }
}

/// 传给样本源的一块上下文。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockContext {
    /// 块序号 (从 0 开始)。
    pub block_index: u64,
    /// 本块第一帧在整条时间轴上的位置。
    pub first_frame: u64,
    /// 本块的帧数 (最后一块可能不足 `block_size`)。
    pub frames: usize,
    /// 声道数。
    pub channels: usize,
    /// 采样率。
    pub sample_rate: u32,
    /// 工程级确定性种子。
    pub seed: u64,
    /// 当前块起点的工程 BPM（来自 tempo map；`0.0` = 未提供，保持投影期静态值）。
    pub bpm: f64,
}

impl BlockContext {
    /// 本块需要写入的交错样本个数 (`frames * channels`)。
    #[must_use]
    pub const fn width(&self) -> usize {
        self.frames * self.channels
    }
}

/// 按绝对帧查速度点（`partition_point` `O(log P)`；空表返回 `0.0` 哨兵）。
#[inline]
fn bpm_at_frame(points: &[(u64, f64)], frame: u64) -> f64 {
    let idx = points.partition_point(|&(start, _)| start <= frame);
    if idx == 0 { 0.0 } else { points[idx - 1].1 }
}

/// "每轨道样本源"的注入抽象。
pub trait AudioSource: Send + Sync {
    /// 把本块的 `context.width()` 个交错样本写进 `out`。
    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError>;

    /// ⭐ 第五份报告 B-1：把播放头定位到绝对帧 `frame`（区间渲染的入口）。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        if frame == 0 {
            return Ok(());
        }
        Err("该音源未实现定位（seek_to），不能从非 0 帧起渲染".to_owned())
    }

    /// ⭐ 逐件＋侧链期 4：把 lane 级键路由装进本源（只有逐件分组源
    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        let _ = routes;
        false
    }

    /// 启用指定 GM 键的逐件发送分接缓冲（供 `SendToAux` 的 `source_lane` 读取）。
    fn enable_lane_send_taps(&mut self, keys: &[u8]) {
        let _ = keys;
    }

    /// 读取本块刚刚渲染完的指定 GM 键所属逐件组的立体声输出（供 `SendToAux` 消费）。
    fn lane_tap_buffer(&self, key: u8) -> Option<&[f32]> {
        let _ = key;
        None
    }
}

/// ⭐ 一条 **lane 级**侧链键路由（逐件＋侧链期 4）：同一条轨内，
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaneKeyRoute {
    /// 声明这条路由的侧链边身份。
    pub edge_id: EntityId,
    /// 源 lane 组下标（键信号 = 该组链前渲染）。
    pub source_group: usize,
    /// 目的 lane 组下标（该组链以键模式处理）。
    pub dest_group: usize,
    /// 键增益（线性；边 `gain_db` 的线性值，`None` ⇒ 1.0）。
    pub key_gain: f32,
}

/// ⭐ 一条轨的逐件 lane 布局快照（逐件＋侧链期 4）：调用方从工程投影
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaneKeyLayout {
    /// 每组的键集合（组序 = 工程 `lane_chains` 序）。
    pub groups: Vec<Vec<u8>>,
    /// 每组是否武装（与 `groups` 同长）。
    pub armed_groups: Vec<bool>,
}

/// 一条**确定输出 0** 的音轨源（`clips` 为空且没绑采样器）。
#[derive(Debug, Clone, Copy, Default)]
pub struct SilentSource;

impl AudioSource for SilentSource {
    fn render_block(
        &mut self,
        _context: BlockContext,
        _out: &mut [f32],
    ) -> Result<(), RenderError> {
        Ok(())
    }

    /// 静音没有位置状态 ⇒ 定位恒成功（输出仍是静音）。
    fn seek_to(&mut self, _frame: u64) -> Result<(), String> {
        Ok(())
    }
}

/// 渲染失败的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// 路由图自洽性校验失败 (`RoutingGraph::validate`)。
    InvalidGraph(String),
    /// Master 节点不在路由图里。
    MasterNotInGraph(EntityId),
    /// PDC 分析失败 (有环 / 端点缺失)。
    Pdc(String),
    /// 声道数为 0。
    ZeroChannels,
    /// 块大小为 0。
    ZeroBlockSize,
    /// 总帧数为 0。
    ZeroFrames,
    /// 尺寸的乘法**溢出 `usize`** —— `what` 是被算溢出的那个乘积。
    SizeOverflow {
        /// 溢出的那个乘积（如 `"block_size * channels"`）。
        what: &'static str,
    },
    /// 某条源节点没有注册样本源。
    MissingSource(EntityId),
    /// 给一个不在（剪枝后的）渲染计划里的节点注册了样本源。
    UnknownNode(EntityId),
    /// 线程池构建失败。
    ThreadPool(String),
    /// 样本源自己报的错。
    Source {
        /// 出错的节点。
        node: EntityId,
        /// 源给的说明。
        message: String,
    },
    /// 调用方在渲染过程中置了取消令牌；输出是不完整的，⛔ 不得落盘。
    Cancelled,
    /// 有插入链要处理, 但渲染声道数不是 2（本切片的混响/卷积只接立体声）。
    UnsupportedInsertChannels(usize),
}

impl core::fmt::Display for RenderError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidGraph(message) => write!(f, "路由图非法: {message}"),
            Self::MasterNotInGraph(master) => write!(f, "Master 节点不在路由图里: {master}"),
            Self::Pdc(message) => write!(f, "PDC 分析失败: {message}"),
            Self::ZeroChannels => f.write_str("声道数为 0"),
            Self::ZeroBlockSize => f.write_str("块大小为 0"),
            Self::ZeroFrames => f.write_str("总帧数为 0"),
            Self::SizeOverflow { what } => write!(f, "{what} 溢出 usize"),
            Self::MissingSource(node) => write!(f, "节点 {node} 没有注册样本源"),
            Self::UnknownNode(node) => {
                write!(f, "节点 {node} 不在渲染计划里（未知或被剪枝）")
            }
            Self::ThreadPool(message) => write!(f, "线程池构建失败: {message}"),
            Self::Source { node, message } => write!(f, "样本源 {node} 失败: {message}"),
            Self::Cancelled => f.write_str("渲染已取消"),
            Self::UnsupportedInsertChannels(channels) => write!(
                f,
                "有插入链要处理, 但声道数是 {channels}（本切片只支持立体声）"
            ),
        }
    }
}

impl std::error::Error for RenderError {}

impl From<PdcError> for RenderError {
    fn from(error: PdcError) -> Self {
        Self::Pdc(error.to_string())
    }
}

/// 某个总线节点的一条入边在**固定归约顺序**里的位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusInput {
    /// 上游（源）节点身份 —— 归约顺序的**第一排序键**。
    pub source_node: EntityId,
    /// 边身份 —— 第二排序键（保证键唯一）。
    pub edge_id: EntityId,
    /// 该边的 PDC 补偿延迟（帧）。
    pub delay_frames: u32,
}

/// 单个卷积混响实例在渲染期间累计的干/湿实测能量读数（REQ-12）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConvolutionEnergyReading {
    /// 所属轨道 ID。
    pub node: EntityId,
    /// 本轨内第几个卷积混响实例（0 起，与轨上非旁通卷积混响设备顺序一致）。
    pub slot_index: usize,
    /// 累计干路输出能量平方和。
    pub dry_energy_sum: f64,
    /// 累计湿路输出能量平方和。
    pub wet_energy_sum: f64,
    /// 累计干路输出 RMS（dBFS）；无有效能量时为 `None`。
    pub dry_rms_db: Option<f64>,
    /// 累计湿路输出 RMS（dBFS）；无有效能量时为 `None`。
    pub wet_rms_db: Option<f64>,
    /// 实测湿/干能量比（dB）；干或湿几乎为零时为 `None`。
    pub measured_wet_dry_ratio_db: Option<f64>,
}

/// 通道条动态级读数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InsertMeterReading {
    /// 节点身份。
    pub node: EntityId,
    /// 通道条处理过的帧数（0 = 本题没有通道条）。
    pub strip_frames: u64,
    /// 被压缩过的帧数（压缩器每帧一次 `process_gain`）。
    pub gain_reductions: u64,
    /// 全程最大增益衰减（dB，`≥ 0`；0 = 从未压过）。
    pub max_reduction_db: f32,
    /// 读完那一刻的增益衰减（dB，`≥ 0`）。
    pub current_reduction_db: f32,
    /// 检波器看到的输入电平（dBFS，**声相之前**；见 `inserts` 模块头 §1.1）。
    pub detector_level_db: f32,
    /// 独立限制器最大衰减（dB，`≥ 0`）[P1-7]。
    pub limiter_max_reduction_db: f32,
    /// 噪声门最大衰减（dB，`≥ 0`）[P1-7]。
    pub gate_max_reduction_db: f32,
    /// 齿音消除器最大衰减（dB，`≥ 0`）[P1-7]。
    pub deesser_max_reduction_db: f32,
    /// 三段多段压缩最大衰减（dB，`≥ 0`，低/中/高）[P1-7]。
    pub multiband_max_reduction_db: [f32; 3],
    /// 通道条压缩平均衰减（dB，`≥ 0`）；无计入帧时 `None`（T-FIX-2020453）。
    pub mean_reduction_db: Option<f32>,
    /// 独立限制器平均衰减（dB，`≥ 0`）。
    pub limiter_mean_reduction_db: Option<f32>,
    /// 噪声门平均衰减（dB，`≥ 0`）。
    pub gate_mean_reduction_db: Option<f32>,
    /// 齿音消除器平均衰减（dB，`≥ 0`）。
    pub deesser_mean_reduction_db: Option<f32>,
    /// 三段多段压缩平均衰减（dB，`≥ 0`，低/中/高）。
    pub multiband_mean_reduction_db: Option<[f32; 3]>,
}

/// 一条入边在固定归约顺序里的位置。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Contribution {
    /// 上游节点槽位。
    source_slot: usize,
    /// 上游节点身份 (判据要断言顺序, 因此留痕)。
    source_node: EntityId,
    /// 边身份 (顺序键的第二段)。
    edge_id: EntityId,
    /// 线性增益 (`gain_db` 转线性, `None` 即 1.0)。
    gain: f32,
    /// PDC 补偿延迟 (帧)。
    delay_frames: u32,
    /// 若为逐件 `SendToAux` 边，指向源轨中对应 GM 键的逐件组。
    source_lane: Option<u8>,
}

/// 离线设备参数自动化的子块步长（16 帧 ≈ 0.33 ms @ 48 kHz），
/// 消除滤波扫频/动态参数 128 帧台阶感，平段由 `value_changed_at_block` 零开销跳过。
const DEVICE_AUTOMATION_SUBBLOCK: usize = 16;

/// 一个节点的运行时状态。
struct NodeState {
    node: EntityId,
    /// 交错样本缓冲, 长度恒为 `block_size * channels`。
    buffer: Vec<f32>,
    /// 仅源节点有值。
    source: Option<Box<dyn AudioSource>>,
    /// 入边贡献, **已按 `(source_node, edge_id)` 字典序排好**。
    incoming: Vec<Contribution>,
    /// 与 `incoming` 一一对应的发送增益自动化（任务单 `#256`）。
    send_automations: Vec<Option<SendGainAutomation>>,
    /// 本节点的**设备参数**自动化（任务单 `#266`；`#267` 起接通道条整组字段；
    device_param_automations: Vec<DeviceParamAutomation>,
    /// 与 `incoming` 一一对应的延迟线 (零延迟时走旁路, 不使用 `scratch`)。
    delay_lines: Vec<DelayLine>,
    /// 延迟路径用的中转缓冲。
    scratch: Vec<f32>,
    /// 本节点的**输入级**（母带链序修复）：求和之后、插入链之前的一级增益。
    input: InputStage,
    /// 本节点的插入链运行态 (通道条 → Freeverb → 卷积)。
    inserts: Option<InsertRuntime>,
    /// 本节点进入 `input_stage` 与 `inserts` 之前的浮点求和峰值（线性振幅）。
    pre_insert_peak: f32,
    /// 手动相位对齐第一层：输出级之后的逐轨延时线（立体声交错，与 PDC 的
    phase_delay: Option<DelayLine>,
    /// 手动相位对齐第一层：极性反转（延时之后乘 −1；与延时无关，可单用）。
    phase_invert: bool,
    /// 键抽头缓冲：仅当本节点是某条**已求值**侧链边的源时，`render_node`
    key_buffer: Vec<f32>,
    /// 本节点若是某条已求值侧链边的目的，其源节点的槽位；否则 `None`。
    key_input: Option<usize>,
    /// 本节点是否被某条已求值侧链边抽头（`key_buffer` 是否有效）。
    key_tap: bool,
    /// 已求值侧链边的**键增益**（线性；边 `gain_db` 的线性值，`None` ⇒ 1.0）。
    key_gain: f32,
    /// 侧链键 PDC 对齐延时线：`arrival[dest] - output_latency[source]`（0 帧时为 `None`）。
    key_delay: Option<DelayLine>,
    /// 本节点的**输出级**（任务单 `#296`）：插入链之后、母线求和之前。
    output: OutputStage,
}

/// 声相曲线（`pan → (左, 右)`）的持有者。
#[derive(Clone)]
struct PanCurve(std::sync::Arc<dyn Fn(f32) -> (f32, f32) + Send + Sync>);

impl Debug for PanCurve {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("PanCurve(..)")
    }
}

impl PanCurve {
    fn gains(&self, pan: f32) -> (f32, f32) {
        (self.0)(pan)
    }
}

/// 节点的**输入级**：输入端求和之后、插入链之前的一级增益
#[derive(Clone, Debug)]
pub struct InputStage {
    /// 静态线性推子增益。
    gain: f32,
    /// 本节点的 `TrackVolume` 自动化（`None` = 没有可求值泳道）。
    gain_automation: Option<TrackGainAutomation>,
}

impl Default for InputStage {
    /// 与 [`InputStage::new`] 相同：恒等（`gain = 1.0`、无自动化）。
    fn default() -> Self {
        Self::new()
    }
}

impl InputStage {
    /// 恒等输入级（`gain = 1.0`、无自动化）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            gain: 1.0,
            gain_automation: None,
        }
    }

    /// 设静态推子（线性增益；非有限值退回恒等，与 [`OutputStage::with_gain`] 同口径）。
    #[must_use]
    pub fn with_gain(mut self, gain: f32) -> Self {
        self.gain = if gain.is_finite() { gain } else { 1.0 };
        self
    }

    /// 挂上该节点的 `TrackVolume` 自动化（求值 / 5 ms 平滑 / 恒等判定都在
    #[must_use]
    pub fn with_gain_automation(mut self, automation: TrackGainAutomation) -> Self {
        self.gain_automation = Some(automation);
        self
    }

    /// 恒等 ⇒ [`Self::apply_gain`] 一个样本都不碰。
    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.gain == 1.0
            && self
                .gain_automation
                .as_ref()
                .is_none_or(TrackGainAutomation::is_identity)
    }

    /// 在**插入链之前**应用这一级：静态推子 × 可选 R55 自动化
    fn apply_gain(&mut self, out: &mut [f32], first_frame: u64, frames: usize, channels: usize) {
        if channels == 0 || frames == 0 || self.is_identity() {
            return;
        }
        let frames = frames.min(out.len() / channels);
        if frames == 0 {
            return;
        }
        match self.gain_automation.as_mut() {
            Some(automation) => {
                automation.apply_gain_block(out, first_frame, frames, channels, self.gain);
            }
            None => {
                if self.gain != 1.0 {
                    let slice = &mut out[..frames * channels];
                    if self.gain.is_finite()
                        && self.gain >= 0.0
                        && slice.iter().all(|&s| s.to_bits() == 0)
                    {
                        return;
                    }
                    for sample in slice {
                        *sample *= self.gain;
                    }
                }
            }
        }
    }
}

/// 节点的**输出级**：通道条的最后一级（源 → 插入 → 推子 → 声相 → 母线）。
#[derive(Clone, Debug)]
pub struct OutputStage {
    /// 静态线性推子增益。
    gain: f32,
    /// 本节点的 `TrackVolume` 自动化（总线轨；`None` = 没有可求值泳道）。
    gain_automation: Option<TrackGainAutomation>,
    /// 左声道声相增益。
    pan_left: f32,
    /// 右声道声相增益。
    pan_right: f32,
    /// 声相模式（缺省 `StereoBalance`）。
    pan_mode: yeban_model::PanMode,
    /// 原始静态声相位置（仅 `TruePan` 路径使用）。
    pan_value: f32,
    /// 本节点的 `TrackPan` 自动化（总线轨；`None` = 没有可求值泳道）。
    pan_automation: Option<TrackPanAutomation>,
    /// 声相曲线（与 `pan_automation` 同时存在；`None` 表示没有泳道）。
    pan_curve: Option<PanCurve>,
}

impl Default for OutputStage {
    /// 与 [`OutputStage::new`] 相同：恒等（`gain = 1.0`、`pan = (1, 1)`）。
    fn default() -> Self {
        Self::new()
    }
}

impl OutputStage {
    /// 恒等输出级（`gain = 1.0`、无声相、无自动化）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            gain: 1.0,
            gain_automation: None,
            pan_left: 1.0,
            pan_right: 1.0,
            pan_mode: yeban_model::PanMode::StereoBalance,
            pan_value: 0.0,
            pan_automation: None,
            pan_curve: None,
        }
    }

    /// 设静态推子（线性增益；非有限值退回恒等）。
    #[must_use]
    pub fn with_gain(mut self, gain: f32) -> Self {
        self.gain = if gain.is_finite() { gain } else { 1.0 };
        self
    }

    /// 挂上该节点的 `TrackVolume` 自动化（求值 / 5 ms 平滑 / 恒等判定都在
    #[must_use]
    pub fn with_gain_automation(mut self, automation: TrackGainAutomation) -> Self {
        self.gain_automation = Some(automation);
        self
    }

    /// 设静态声相：**位置**经调用方给的既有等功率曲线，并由
    #[must_use]
    pub fn with_pan<F>(mut self, pan: f32, curve: F) -> Self
    where
        F: Fn(f32) -> (f32, f32),
    {
        let (left, right) = centered_pan_gains(pan, curve);
        self.pan_left = left;
        self.pan_right = right;
        self.pan_value = if pan.is_finite() {
            pan.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        self
    }

    /// 设置声相模式（`StereoBalance` 缺省 / `TruePan` 2×2 折叠矩阵）。
    #[must_use]
    pub const fn with_pan_mode(mut self, mode: yeban_model::PanMode) -> Self {
        self.pan_mode = mode;
        self
    }

    /// 挂上该节点的 `TrackPan` 自动化（求值 / 5 ms 平滑 / 恒等判定都在
    #[must_use]
    pub fn with_pan_automation<F>(mut self, automation: TrackPanAutomation, curve: F) -> Self
    where
        F: Fn(f32) -> (f32, f32) + Send + Sync + 'static,
    {
        self.pan_automation = Some(automation);
        self.pan_curve = Some(PanCurve(std::sync::Arc::new(curve)));
        self
    }

    /// 恒等 ⇒ [`Self::apply`] 一个样本都不碰。
    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.gain == 1.0
            && self.pan_left == 1.0
            && self.pan_right == 1.0
            && self
                .gain_automation
                .as_ref()
                .is_none_or(TrackGainAutomation::is_identity)
            && self
                .pan_automation
                .as_ref()
                .is_none_or(TrackPanAutomation::is_identity)
    }

    /// 在**插入链之后**应用这一级：先推子（含可选 R55 自动化），后声相（静态或
    fn apply(&mut self, out: &mut [f32], first_frame: u64, frames: usize, channels: usize) {
        if channels == 0 || frames == 0 || self.is_identity() {
            return;
        }
        let frames = frames.min(out.len() / channels);
        if frames == 0 {
            return;
        }
        match self.gain_automation.as_mut() {
            Some(automation) => {
                automation.apply_gain_block(out, first_frame, frames, channels, self.gain);
            }
            None => {
                if self.gain != 1.0 {
                    for sample in &mut out[..frames * channels] {
                        *sample *= self.gain;
                    }
                }
            }
        }
        if matches!(self.pan_mode, yeban_model::PanMode::TruePan)
            && self.pan_value != 0.0
            && channels >= 2
        {
            if channels == 2 {
                for [l, r] in out[..frames * 2].as_chunks_mut::<2>().0 {
                    let (nl, nr) = yeban_dsp::math::apply_true_pan(*l, *r, self.pan_value);
                    *l = nl;
                    *r = nr;
                }
            } else {
                for frame in 0..frames {
                    let base = frame * channels;
                    let (nl, nr) =
                        yeban_dsp::math::apply_true_pan(out[base], out[base + 1], self.pan_value);
                    out[base] = nl;
                    out[base + 1] = nr;
                    for channel in 2..channels {
                        out[base + channel] = 0.0;
                    }
                }
            }
        } else if self.pan_left != 1.0 || self.pan_right != 1.0 {
            if channels == 2 {
                for [l, r] in out[..frames * 2].as_chunks_mut::<2>().0 {
                    *l *= self.pan_left;
                    *r *= self.pan_right;
                }
            } else {
                for frame in 0..frames {
                    let base = frame * channels;
                    out[base] *= self.pan_left;
                    if channels > 1 {
                        out[base + 1] *= self.pan_right;
                    }
                    for channel in 2..channels {
                        out[base + channel] = 0.0;
                    }
                }
            }
        }
        if let Some(automation) = self.pan_automation.as_mut()
            && let Some(curve) = self.pan_curve.as_ref()
        {
            automation.apply_pan_block_with_mode(
                out,
                first_frame,
                frames,
                channels,
                self.pan_mode,
                |pan| curve.gains(pan),
            );
        }
    }
}

/// 侧链边**被渲染跳过**的原因（ADR 4148：默认不能静默，每条跳过的边都要有名字）。
///
/// 每个变体都对应 `attach_key_armed_nodes` / `attach_lane_key_routes` 里**确实存在**的
/// 一个 `continue` 分支；新增分支必须同时给出变体，否则诊断会漏项。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SidechainSkipKind {
    /// 目的轨当前没有启用压缩器（键输入无处可挂）。
    DestNotArmed,
    /// 目的轨已经有一条生效的键路由（v1 单键：先到者赢，后到者不生效）。
    DestAlreadyRouted,
    /// 源节点的层级高于目的节点（键必须先于目的渲染，层内顺序无法满足）。
    LevelOrder,
    /// 同层键边处于环上（同层拓扑序无法排开）。
    SameLayerCycle,
    /// 边只给了**一端** lane 键：节点级键路由不收 lane 边，lane 级要求两端都给。
    LaneIncomplete,
    /// lane 边跨轨（`source != dest`）：lane 键只在同一条轨内成立。
    LaneCrossTrack,
    /// 目的轨没有 lane 布局（键不属于任何已解析的分组）。
    LaneNoLayout,
    /// 声明的 lane 键不在目的轨任何分组里。
    LaneKeyNotInGroup,
    /// 目的分组当前没有启用压缩器（该组没有键输入）。
    LaneGroupNotArmed,
    /// 目的分组已经有一条生效的 lane 键路由（同一分组先到者赢）。
    LaneGroupAlreadyRouted,
    /// 边的某一端没有进入本次渲染计划（节点被剪枝/到不了 master）。
    EndpointNotRendered,
}

impl SidechainSkipKind {
    /// 稳定的线名（MCP `data.warnings[].reason` / 日志取值；不随界面语言变）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DestNotArmed => "destNotArmed",
            Self::DestAlreadyRouted => "destAlreadyRouted",
            Self::LevelOrder => "levelOrder",
            Self::SameLayerCycle => "sameLayerCycle",
            Self::LaneIncomplete => "laneIncomplete",
            Self::LaneCrossTrack => "laneCrossTrack",
            Self::LaneNoLayout => "laneNoLayout",
            Self::LaneKeyNotInGroup => "laneKeyNotInGroup",
            Self::LaneGroupNotArmed => "laneGroupNotArmed",
            Self::LaneGroupAlreadyRouted => "laneGroupAlreadyRouted",
            Self::EndpointNotRendered => "endpointNotRendered",
        }
    }
}

/// 一条**被跳过**的侧链边诊断（只读记录；⛔ 不影响谁生效、不改任何音频）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SidechainSkip {
    /// 边身份。
    pub edge: EntityId,
    /// 源节点。
    pub source: EntityId,
    /// 目的节点。
    pub dest: EntityId,
    /// 跳过原因。
    pub kind: SidechainSkipKind,
}

impl SidechainSkip {
    /// 单行文本（日志/回执用；与 MCP 的 `reason` 线名同源）。
    #[must_use]
    pub fn report_line(&self) -> String {
        format!(
            "sidechain edge {} skipped ({} -> {}): {}",
            self.edge,
            self.source,
            self.dest,
            self.kind.as_str()
        )
    }
}

/// 一条侧链边的声明：`(边身份, 源节点, 目的节点, 边的 gain_db, 源 lane 键, 目的 lane 键)`。
type SidechainEdgeDecl = (
    EntityId,
    EntityId,
    EntityId,
    Option<f32>,
    Option<u8>,
    Option<u8>,
);

/// 把侧链边按「键源是不是 bus」分开（T-FIX-2019657 F3）：键源是 master 或
/// bus（有 `BusToMaster` 边指向 master 的节点）的边不能作键、被忽略，收集为
/// `(边身份, 键源)` 供调用方打**一条**汇总 WARN；其余边原样保留为声明。
fn split_bus_key_sidechain_edges<'a>(
    edges: impl Iterator<Item = &'a RoutingEdge>,
    master: EntityId,
    bus_key_sources: &BTreeSet<EntityId>,
) -> (Vec<SidechainEdgeDecl>, Vec<(EntityId, EntityId)>) {
    let mut kept = Vec::new();
    let mut ignored = Vec::new();
    for edge in edges {
        if edge.source_node == master || bus_key_sources.contains(&edge.source_node) {
            ignored.push((edge.id, edge.source_node));
        } else {
            kept.push((
                edge.id,
                edge.source_node,
                edge.destination_node,
                edge.gain_db,
                edge.source_lane,
                edge.dest_lane,
            ));
        }
    }
    (kept, ignored)
}

/// 被忽略的 bus 键边汇总 WARN（单行；无忽略边返回 `None` 不打）。
/// 写明条数并逐边点名 `(边 id, 键源)`，汇总不吞信息。
fn bus_key_sidechain_warn_line(ignored: &[(EntityId, EntityId)]) -> Option<String> {
    if ignored.is_empty() {
        return None;
    }
    let named: Vec<String> = ignored
        .iter()
        .map(|(id, source)| format!("{id} (key source {source})"))
        .collect();
    Some(format!(
        "[yeban-render] WARN: {} sidechain edges ignored: key source is a bus, not a track: {}",
        ignored.len(),
        named.join(", ")
    ))
}

/// 编译后的执行计划。
pub struct RenderPlan {
    /// 全部保留节点, 按 `(层号, EntityId)` 排列 —— 因此每层是连续区间。
    states: Vec<NodeState>,
    /// 每层的槽位区间 `(start, end)`。
    layers: Vec<(usize, usize)>,
    /// Master 槽位。
    master_slot: usize,
    /// 最长延迟关键路径 (帧) [ARCH-PDC-001]。
    longest_path_frames: u32,
    /// 各节点输入端到达累积延迟（帧），供侧链键 PDC 对齐计算。
    pdc_arrival: BTreeMap<EntityId, u32>,
    /// 各节点输出端离开累积延迟（帧），供侧链键 PDC 对齐计算。
    pdc_output_latency: BTreeMap<EntityId, u32>,
    /// 选项。
    options: RenderOptions,
    /// 槽位 -> 节点身份 (供 `bus_reduction_order` 使用)。
    slot_of: BTreeMap<EntityId, usize>,
    /// 侧链边声明（编译期从图里抽出，边身份升序）：
    sidechain_edges: Vec<SidechainEdgeDecl>,
    /// 已求值的键路由：目的槽位 -> （源槽位，边身份）。v1 单键：每目的至多一条。
    key_routes: BTreeMap<usize, (usize, EntityId)>,
    /// 已求值的 **lane 级**键路由（逐件＋侧链期 4）：节点 -> 该轨内的
    lane_key_routes: BTreeMap<EntityId, Vec<LaneKeyRoute>>,
    /// 被跳过的侧链边诊断（ADR 4148；装载/编译期一次，按 `(边, 原因)` 去重）。
    sidechain_skips: Vec<SidechainSkip>,
    /// 同层键的层内渲染序：层号 -> 该层全部槽位的渲染顺序（拓扑序，源在目的之前）。
    layer_key_orders: BTreeMap<usize, Vec<Vec<usize>>>,
    /// 速度图投影（`(绝对帧, BPM)` 升序；空 = 未提供，保持投影期静态延迟）。
    tempo_points: Vec<(u64, f64)>,
}

impl Debug for RenderPlan {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RenderPlan")
            .field("nodes", &self.states.len())
            .field("layers", &self.layers.len())
            .field("longest_path_frames", &self.longest_path_frames)
            .field("options", &self.options)
            .finish()
    }
}

/// 导出终点/截断尾帧淡出（REQ-03）：尾帧非静音时对最后 <= 5 ms 施加
/// 半余弦平滑淡出，防止直流跳变咔嗒声。MCP 与 CLI 导出共用同一实现，
/// 两侧截断渲染逐位一致。
pub fn apply_tail_fade(samples: &mut [f32], channels: usize, sample_rate: u32) {
    if channels == 0 || samples.len() < channels {
        return;
    }
    let total_frames = samples.len() / channels;
    let last_base = (total_frames - 1) * channels;
    let tail_mag = samples[last_base..last_base + channels]
        .iter()
        .fold(0.0_f32, |acc, &s| acc.max(s.abs()));
    if tail_mag <= 1.0e-5 {
        return;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fade_frames =
        (((f64::from(sample_rate) * 0.005).round() as usize).max(1)).min(total_frames);
    let start = total_frames - fade_frames;
    #[allow(clippy::cast_precision_loss)]
    for i in 0..fade_frames {
        let t = (i + 1) as f32 / fade_frames as f32;
        let gain = 0.5 * (1.0 + libm::cosf(core::f32::consts::PI * t));
        let frame_idx = (start + i) * channels;
        for ch in 0..channels {
            samples[frame_idx + ch] *= gain;
        }
    }
}

/// 渲染产物。
#[derive(Clone, Debug, PartialEq)]
pub struct RenderOutput {
    /// 交错 (interleaved) 母带样本。
    pub samples: Vec<f32>,
    /// 总帧数。
    pub frames: u64,
    /// 声道数。
    pub channels: usize,
    /// 处理块数。
    pub blocks: u64,
    /// 最长延迟关键路径 (帧)。
    pub longest_path_frames: u32,
    /// 输出缓冲的 SHA-256 位级摘要 (MUST-GATE-002 的 L1 判据载体)。
    pub digest: [u8; 32],
    /// 进入母带总线插入链与推子之前的浮点求和峰值（线性振幅；> 1.0 表示 > 0 dBFS 未削波余量）。
    pub pre_master_peak: f32,
}

impl RenderOutput {
    /// 逐位哈希: 对每个 `f32` 取 IEEE-754 位型的小端字节流做 SHA-256（每 4096 样本批量喂入，与逐样本逐位一致）。
    #[must_use]
    pub fn digest_of(samples: &[f32]) -> [u8; 32] {
        match Self::digest_of_cancellable(samples, None) {
            Some(digest) => digest,
            None => unreachable!("digest_of_cancellable cannot cancel when no token is given"),
        }
    }

    /// 与 [`Self::digest_of`] 逐位一致，但每块检查协作取消令牌；token 置位返回 `None`
    /// （finalizing 阶段对长素材算整段 SHA-256 时取消不再等摘要跑完）。
    #[must_use]
    pub fn digest_of_cancellable(samples: &[f32], cancel: Option<&AtomicBool>) -> Option<[u8; 32]> {
        const CHUNK_SAMPLES: usize = 4096;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; CHUNK_SAMPLES * 4];
        for chunk in samples.chunks(CHUNK_SAMPLES) {
            if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
                return None;
            }
            let (slots, _) = buf.as_chunks_mut::<4>();
            for (slot, &sample) in slots.iter_mut().zip(chunk) {
                *slot = sample.to_bits().to_le_bytes();
            }
            hasher.update(&buf[..chunk.len() * 4]);
        }
        let output = hasher.finalize();
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&output);
        Some(digest)
    }

    /// 零堆分配流式计算双声道交错 PCM 的 SHA-256 摘要（与先交错再 [`Self::digest_of`] 逐位一致）。
    #[must_use]
    pub fn digest_of_stereo(left: &[f32], right: &[f32]) -> [u8; 32] {
        const CHUNK_FRAMES: usize = 2048;
        let frames = left.len().min(right.len());
        let mut hasher = Sha256::new();
        let mut buf = [0u8; CHUNK_FRAMES * 8];
        let mut start = 0usize;
        while start < frames {
            let end = (start + CHUNK_FRAMES).min(frames);
            let (slots, _) = buf.as_chunks_mut::<8>();
            for (slot, (&l, &r)) in slots
                .iter_mut()
                .zip(left[start..end].iter().zip(&right[start..end]))
            {
                let lb = l.to_bits().to_le_bytes();
                let rb = r.to_bits().to_le_bytes();
                *slot = [lb[0], lb[1], lb[2], lb[3], rb[0], rb[1], rb[2], rb[3]];
            }
            hasher.update(&buf[..(end - start) * 8]);
            start = end;
        }
        let output = hasher.finalize();
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&output);
        digest
    }
}

/// 从模型层的设备链累加每个轨道自身引入的处理延迟（帧）[ARCH-PDC-001]。
#[must_use]
pub fn track_latencies(
    tracks: &BTreeMap<EntityId, TrackV3>,
    sample_rate: u32,
) -> BTreeMap<EntityId, u32> {
    tracks
        .iter()
        .map(|(id, track)| {
            let hosted_effect_indices = crate::plugin_hosting::hosted_effect_indices(track);
            let hosted_instrument = crate::plugin_hosting::hosted_instrument_index(track);
            let declared = track
                .devices
                .iter()
                .enumerate()
                .filter(|(_, device)| !device.bypassed)
                .filter(|(index, device)| match device.kind {
                    yeban_model::DeviceKind::ExternalInstrument => {
                        hosted_instrument == Some(*index)
                    }
                    yeban_model::DeviceKind::ExternalEffect => {
                        hosted_effect_indices.contains(index)
                    }
                    _ => true,
                })
                .fold(0u32, |accumulated, (_, device)| {
                    accumulated.saturating_add(device.latency_samples)
                });
            let total = declared
                .saturating_add(crate::inserts::limiter_latency_frames(track))
                .saturating_add(crate::inserts::tape_latency_frames(track, sample_rate))
                .saturating_add(crate::inserts::clipper_latency_frames(track))
                .saturating_add(crate::inserts::vocal_rider_latency_frames(
                    track,
                    sample_rate,
                ))
                .saturating_add(crate::inserts::vocal_shifter_latency_frames(
                    track,
                    sample_rate,
                ))
                .saturating_add(crate::inserts::lane_chains_max_latency_frames(
                    track,
                    sample_rate,
                ));
            (*id, total)
        })
        .collect()
}

/// 手动相位对齐第一层：每轨的用户延时与极性反转（**原始值**，未做最小值平移）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhaseAlign {
    /// 用户延时（采样，±4800；原始值）。
    pub delay_samples: i32,
    /// 极性反转。
    pub invert_polarity: bool,
}

/// 从工程轨表投影每轨的手动相位对齐参数（恒等轨不进表）。
#[must_use]
pub fn project_phase_align(tracks: &BTreeMap<EntityId, TrackV3>) -> BTreeMap<EntityId, PhaseAlign> {
    tracks
        .iter()
        .filter_map(|(id, track)| {
            let delay = track.delay_samples.unwrap_or(0);
            let invert = track.invert_polarity.unwrap_or(false);
            if delay == 0 && !invert {
                None
            } else {
                Some((
                    *id,
                    PhaseAlign {
                        delay_samples: delay,
                        invert_polarity: invert,
                    },
                ))
            }
        })
        .collect()
}

/// 把 `gain_db` 转成线性增益（钳位输入域防止极端 dB 溢出到 `+inf`）。
#[must_use]
pub fn db_to_linear(gain_db: f32) -> f32 {
    if !gain_db.is_finite() {
        return 1.0;
    }
    if gain_db == 0.0 {
        return 1.0;
    }
    libm::powf(10.0, gain_db.clamp(-144.0, 60.0) / 20.0)
}

impl RenderPlan {
    /// 编译 `graph` 到 `master` 的执行计划。
    pub fn compile(
        graph: &RoutingGraph,
        master: EntityId,
        options: RenderOptions,
    ) -> Result<Self, RenderError> {
        Self::compile_with_latencies(graph, master, options, &BTreeMap::new())
    }

    /// 与 [`Self::compile`] 相同, 但显式注入每个节点**自身**引入的处理延迟（帧）,
    pub fn compile_with_latencies(
        graph: &RoutingGraph,
        master: EntityId,
        options: RenderOptions,
        latencies: &BTreeMap<EntityId, u32>,
    ) -> Result<Self, RenderError> {
        Self::compile_with_latencies_and_inserts(
            graph,
            master,
            options,
            latencies,
            &BTreeMap::new(),
        )
    }

    /// 与 [`Self::compile_with_latencies`] 相同, 但给每条轨挂上**插入链**。
    pub fn compile_with_latencies_and_inserts(
        graph: &RoutingGraph,
        master: EntityId,
        options: RenderOptions,
        latencies: &BTreeMap<EntityId, u32>,
        inserts: &BTreeMap<EntityId, InsertChain>,
    ) -> Result<Self, RenderError> {
        Self::compile_with_latencies_and_inserts_and_phase(
            graph,
            master,
            options,
            latencies,
            inserts,
            &BTreeMap::new(),
        )
    }

    /// 与 [`Self::compile_with_latencies_and_inserts`] 相同, 但给每条轨挂上
    pub fn compile_with_latencies_and_inserts_and_phase(
        graph: &RoutingGraph,
        master: EntityId,
        options: RenderOptions,
        latencies: &BTreeMap<EntityId, u32>,
        inserts: &BTreeMap<EntityId, InsertChain>,
        phase: &BTreeMap<EntityId, PhaseAlign>,
    ) -> Result<Self, RenderError> {
        if options.channels == 0 {
            return Err(RenderError::ZeroChannels);
        }
        if options.block_size == 0 {
            return Err(RenderError::ZeroBlockSize);
        }
        if options.frames == 0 {
            return Err(RenderError::ZeroFrames);
        }
        let block_width = some_or_return!(
            options.block_size.checked_mul(options.channels),
            Err(RenderError::SizeOverflow {
                what: "block_size * channels",
            })
        );
        let total_width = usize::try_from(options.frames)
            .ok()
            .and_then(|frames| frames.checked_mul(options.channels));
        if total_width.is_none() {
            return Err(RenderError::SizeOverflow {
                what: "frames * channels",
            });
        }
        graph
            .validate()
            .map_err(|error| RenderError::InvalidGraph(error.to_string()))?;
        if !graph.nodes.contains(&master) {
            return Err(RenderError::MasterNotInGraph(master));
        }

        let bus_key_sources: BTreeSet<EntityId> = graph
            .edges
            .values()
            .filter(|edge| edge.kind == RoutingKind::BusToMaster)
            .map(|edge| edge.source_node)
            .collect();
        let mut predecessors: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        for edge in graph.edges.values() {
            if edge.kind == RoutingKind::Sidechain {
                continue;
            }
            predecessors
                .entry(edge.destination_node)
                .or_default()
                .push(edge.source_node);
        }
        let mut keep: std::collections::BTreeSet<EntityId> = std::collections::BTreeSet::new();
        let mut frontier = vec![master];
        loop {
            while let Some(node) = frontier.pop() {
                if !keep.insert(node) {
                    continue;
                }
                if let Some(parents) = predecessors.get(&node) {
                    frontier.extend(parents.iter().copied());
                }
            }
            let mut added_key = false;
            for edge in graph.edges.values() {
                if edge.kind == RoutingKind::Sidechain
                    && keep.contains(&edge.destination_node)
                    && edge.source_node != master
                    && !bus_key_sources.contains(&edge.source_node)
                    && !keep.contains(&edge.source_node)
                {
                    frontier.push(edge.source_node);
                    added_key = true;
                }
            }
            if !added_key {
                break;
            }
        }
        if options.channels != 2
            && keep
                .iter()
                .any(|node| inserts.get(node).is_some_and(|chain| !chain.is_empty()))
        {
            return Err(RenderError::UnsupportedInsertChannels(options.channels));
        }
        let edges: Vec<&RoutingEdge> = graph
            .edges
            .values()
            .filter(|edge| {
                edge.kind != RoutingKind::Sidechain
                    && keep.contains(&edge.source_node)
                    && keep.contains(&edge.destination_node)
            })
            .collect();

        // T-FIX-2019657 F3：bus 键边在闭包外收集、单次编译至多一条汇总 WARN，
        // 不再逐边打印（重复渲染重复刷屏）；汇总点名条数与边 id，不静默丢弃。
        let (sidechain_edges, ignored_bus_key_edges) = split_bus_key_sidechain_edges(
            graph
                .edges
                .values()
                .filter(|edge| edge.kind == RoutingKind::Sidechain),
            master,
            &bus_key_sources,
        );
        if let Some(line) = bus_key_sidechain_warn_line(&ignored_bus_key_edges) {
            eprintln!("{line}");
        }

        let pdc_graph = pdc::Graph {
            nodes: keep.iter().copied().collect(),
            edges: edges
                .iter()
                .map(|edge| (edge.source_node, edge.destination_node))
                .collect(),
            latencies: latencies
                .iter()
                .filter(|(node, _)| keep.contains(node))
                .map(|(node, &frames)| (*node, frames))
                .collect(),
        };
        let pdc_plan = pdc::plan(&pdc_graph, master)?;

        let mut level: BTreeMap<EntityId, u32> = BTreeMap::new();
        let mut incoming_nodes: BTreeMap<EntityId, Vec<&RoutingEdge>> = BTreeMap::new();
        for &edge in &edges {
            incoming_nodes
                .entry(edge.destination_node)
                .or_default()
                .push(edge);
        }
        for &node in &pdc_plan.topological_order {
            let node_level = incoming_nodes
                .get(&node)
                .map(|list| {
                    list.iter()
                        .map(|edge| level.get(&edge.source_node).copied().unwrap_or(0) + 1)
                        .max()
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            level.insert(node, node_level);
        }

        let mut ordered: Vec<EntityId> = keep.iter().copied().collect();
        ordered.sort_by_key(|node| (level.get(node).copied().unwrap_or(0), *node));
        let slot_of: BTreeMap<EntityId, usize> = ordered
            .iter()
            .enumerate()
            .map(|(slot, &node)| (node, slot))
            .collect();
        let layer_count = ordered
            .iter()
            .map(|node| level.get(node).copied().unwrap_or(0))
            .max()
            .map_or(0, |max| max as usize + 1);
        let layers: Vec<(usize, usize)> = (0..layer_count)
            .map(|wanted| {
                let range: Vec<usize> = ordered
                    .iter()
                    .enumerate()
                    .filter(|(_, node)| level.get(node).copied().unwrap_or(0) as usize == wanted)
                    .map(|(slot, _)| slot)
                    .collect();
                match (range.first(), range.last()) {
                    (Some(&start), Some(&end)) => (start, end + 1),
                    _ => (0, 0),
                }
            })
            .collect();

        let min_delay = ordered
            .iter()
            .map(|node| phase.get(node).map_or(0, |align| align.delay_samples))
            .min()
            .unwrap_or(0)
            .min(0);
        let mut states: Vec<NodeState> = ordered
            .iter()
            .map(|&node| {
                let inserts = inserts
                    .get(&node)
                    .filter(|chain| !chain.is_empty())
                    .map(|chain| {
                        InsertRuntime::new(chain, options.sample_rate, options.block_size)
                    });
                let align = phase.get(&node).copied().unwrap_or_default();
                let effective_delay = if node == master {
                    0
                } else {
                    align.delay_samples.saturating_sub(min_delay)
                };
                let phase_invert = node != master && align.invert_polarity;
                NodeState {
                    node,
                    buffer: vec![0.0; block_width],
                    source: None,
                    incoming: Vec::new(),
                    send_automations: Vec::new(),
                    device_param_automations: Vec::new(),
                    delay_lines: Vec::new(),
                    scratch: vec![0.0; block_width],
                    input: InputStage::new(),
                    inserts,
                    pre_insert_peak: 0.0,
                    phase_delay: if effective_delay > 0 {
                        Some(DelayLine::new(effective_delay as usize, options.channels))
                    } else {
                        None
                    },
                    phase_invert,
                    key_buffer: Vec::new(),
                    key_input: None,
                    key_tap: false,
                    key_gain: 1.0,
                    key_delay: None,
                    output: OutputStage::new(),
                }
            })
            .collect();
        for (slot, &node) in ordered.iter().enumerate() {
            let list = some_or_continue!(incoming_nodes.get(&node));
            let contributions = sum::fixed_order(list.iter().map(|edge| {
                (
                    (edge.source_node, edge.id),
                    Contribution {
                        source_slot: slot_of[&edge.source_node],
                        source_node: edge.source_node,
                        edge_id: edge.id,
                        gain: edge.gain_db.map_or(1.0, db_to_linear),
                        delay_frames: pdc_plan
                            .delay_of(edge.source_node, edge.destination_node)
                            .unwrap_or(0),
                        source_lane: edge.source_lane,
                    },
                )
            }));
            states[slot].delay_lines = contributions
                .iter()
                .map(|contribution| {
                    DelayLine::new(contribution.delay_frames as usize, options.channels)
                })
                .collect();
            states[slot].send_automations = vec![None; contributions.len()];
            states[slot].incoming = contributions;
        }

        Ok(Self {
            states,
            layers,
            master_slot: slot_of[&master],
            longest_path_frames: pdc_plan.longest_path,
            pdc_arrival: pdc_plan.arrival,
            pdc_output_latency: pdc_plan.output_latency,
            options,
            slot_of,
            sidechain_edges,
            key_routes: BTreeMap::new(),
            lane_key_routes: BTreeMap::new(),
            sidechain_skips: Vec::new(),
            layer_key_orders: BTreeMap::new(),
            tempo_points: Vec::new(),
        })
    }

    /// 附加**速度图投影**（按块边界重算同步延迟时间；空 = 保持投影期静态值）。
    #[must_use]
    pub fn with_tempo_points(mut self, points: Vec<(u64, f64)>) -> Self {
        self.tempo_points = points;
        self
    }

    /// 渲染选项。
    #[must_use]
    pub const fn options(&self) -> RenderOptions {
        self.options
    }

    /// 最长延迟关键路径 `L_max` (帧) [ARCH-PDC-001]。
    #[must_use]
    pub const fn longest_path_frames(&self) -> u32 {
        self.longest_path_frames
    }

    /// 挂接侧链键路由（v1 单键；单调：已挂接的目的不再改写，可重复调用）。
    ///
    /// 每条没挂上的边都记一条 [`SidechainSkip`]（ADR 4148）：装载/编译期一次、按
    /// `(边, 原因)` 去重，⛔ 不改胜者规则、不改任何音频。
    pub fn attach_key_armed_nodes(&mut self, armed: &BTreeSet<EntityId>) {
        if self.sidechain_edges.is_empty() || armed.is_empty() {
            return;
        }
        let mut level_of_slot = vec![0u32; self.states.len()];
        for (level, &(start, end)) in self.layers.iter().enumerate() {
            level_of_slot[start..end].fill(level as u32);
        }
        let declarations = self.sidechain_edges.clone();
        let cycle_edges = same_layer_cycle_edge_ids(&declarations, &self.slot_of, &level_of_slot);
        let block_width = self.options.block_size * self.options.channels;
        for (edge_id, source_node, dest_node, key_gain_db, source_lane, dest_lane) in declarations {
            if source_lane.is_some() || dest_lane.is_some() {
                // lane 边归 `attach_lane_key_routes`（含它自己的诊断）。
                continue;
            }
            let (Some(&source_slot), Some(&dest_slot)) =
                (self.slot_of.get(&source_node), self.slot_of.get(&dest_node))
            else {
                self.note_sidechain_skip(
                    edge_id,
                    source_node,
                    dest_node,
                    SidechainSkipKind::EndpointNotRendered,
                );
                continue;
            };
            if !armed.contains(&dest_node) {
                self.note_sidechain_skip(
                    edge_id,
                    source_node,
                    dest_node,
                    SidechainSkipKind::DestNotArmed,
                );
                continue;
            }
            if let Some(&(_, routed_edge)) = self.key_routes.get(&dest_slot) {
                if routed_edge != edge_id {
                    self.note_sidechain_skip(
                        edge_id,
                        source_node,
                        dest_node,
                        SidechainSkipKind::DestAlreadyRouted,
                    );
                }
                continue;
            }
            if level_of_slot[source_slot] > level_of_slot[dest_slot] {
                self.note_sidechain_skip(
                    edge_id,
                    source_node,
                    dest_node,
                    SidechainSkipKind::LevelOrder,
                );
                continue;
            }
            if level_of_slot[source_slot] == level_of_slot[dest_slot]
                && cycle_edges.contains(&edge_id)
            {
                self.note_sidechain_skip(
                    edge_id,
                    source_node,
                    dest_node,
                    SidechainSkipKind::SameLayerCycle,
                );
                continue;
            }
            self.states[dest_slot].key_input = Some(source_slot);
            self.states[dest_slot].key_gain = key_gain_db.map_or(1.0, db_to_linear);
            let src_lat = self
                .pdc_output_latency
                .get(&source_node)
                .copied()
                .unwrap_or(0);
            let dst_arr = self.pdc_arrival.get(&dest_node).copied().unwrap_or(0);
            let key_delay_frames = dst_arr.saturating_sub(src_lat);
            self.states[dest_slot].key_delay = if key_delay_frames > 0 {
                Some(DelayLine::new(
                    key_delay_frames as usize,
                    self.options.channels,
                ))
            } else {
                None
            };
            self.states[source_slot].key_tap = true;
            if self.states[source_slot].key_buffer.is_empty() {
                self.states[source_slot].key_buffer = vec![0.0; block_width];
            }
            self.key_routes.insert(dest_slot, (source_slot, edge_id));
        }
        self.refresh_layer_key_orders();
    }

    /// 按当前 `key_routes` 重算同层键的层内渲染序（`attach_key_armed_nodes` 末尾调用）。
    fn refresh_layer_key_orders(&mut self) {
        let mut orders: BTreeMap<usize, Vec<Vec<usize>>> = BTreeMap::new();
        for (layer, &(start, end)) in self.layers.iter().enumerate() {
            let mut adjacency: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
            let mut indegree: BTreeMap<usize, usize> = (start..end).map(|slot| (slot, 0)).collect();
            for (&dest_slot, &(source_slot, _)) in &self.key_routes {
                if (start..end).contains(&source_slot) && (start..end).contains(&dest_slot) {
                    adjacency.entry(source_slot).or_default().push(dest_slot);
                    *indegree.get_mut(&dest_slot).expect("层内槽位必在入度表里") += 1;
                }
            }
            if adjacency.is_empty() {
                continue;
            }
            let mut ready: BTreeSet<usize> = indegree
                .iter()
                .filter(|&(_, &degree)| degree == 0)
                .map(|(&slot, _)| slot)
                .collect();
            let mut waves: Vec<Vec<usize>> = Vec::new();
            let mut covered = 0usize;
            while !ready.is_empty() {
                let wave: Vec<usize> = std::mem::take(&mut ready).into_iter().collect();
                covered += wave.len();
                for &slot in &wave {
                    if let Some(dests) = adjacency.get(&slot) {
                        for &dest in dests {
                            let degree = indegree.get_mut(&dest).expect("层内槽位必在入度表里");
                            *degree -= 1;
                            if *degree == 0 {
                                ready.insert(dest);
                            }
                        }
                    }
                }
                waves.push(wave);
            }
            debug_assert_eq!(covered, end - start, "同层键边无环 ⇒ 拓扑波次覆盖全层");
            orders.insert(layer, waves);
        }
        self.layer_key_orders = orders;
    }

    /// ⭐ 逐件＋侧链期 4：解析 **lane 级**侧链边（任一端带 lane 键的声明）。
    ///
    /// 每个 `continue` 分支都记一条 [`SidechainSkip`]：节点级键路由不收 lane 边，
    /// 这里再跳一次就等于用户建的边彻底不生效，必须响亮。
    pub fn attach_lane_key_routes(&mut self, layouts: &BTreeMap<EntityId, LaneKeyLayout>) {
        for (edge_id, source_node, dest_node, key_gain_db, source_lane, dest_lane) in
            self.sidechain_edges.clone()
        {
            if source_lane.is_none() && dest_lane.is_none() {
                // 两端都没有 lane 键：节点级键路由的活（含它的诊断），这里不重复报。
                continue;
            }
            let (Some(source_key), Some(dest_key)) = (source_lane, dest_lane) else {
                self.note_sidechain_skip(
                    edge_id,
                    source_node,
                    dest_node,
                    SidechainSkipKind::LaneIncomplete,
                );
                continue;
            };
            if source_node != dest_node {
                self.note_sidechain_skip(
                    edge_id,
                    source_node,
                    dest_node,
                    SidechainSkipKind::LaneCrossTrack,
                );
                continue;
            }
            let Some(layout) = layouts.get(&dest_node) else {
                self.note_sidechain_skip(
                    edge_id,
                    source_node,
                    dest_node,
                    SidechainSkipKind::LaneNoLayout,
                );
                continue;
            };
            if !self.slot_of.contains_key(&dest_node) {
                self.note_sidechain_skip(
                    edge_id,
                    source_node,
                    dest_node,
                    SidechainSkipKind::EndpointNotRendered,
                );
                continue;
            }
            let group_of = |key: u8| layout.groups.iter().position(|keys| keys.contains(&key));
            let (Some(source_group), Some(dest_group)) = (group_of(source_key), group_of(dest_key))
            else {
                self.note_sidechain_skip(
                    edge_id,
                    source_node,
                    dest_node,
                    SidechainSkipKind::LaneKeyNotInGroup,
                );
                continue;
            };
            if !layout
                .armed_groups
                .get(dest_group)
                .copied()
                .unwrap_or(false)
            {
                self.note_sidechain_skip(
                    edge_id,
                    source_node,
                    dest_node,
                    SidechainSkipKind::LaneGroupNotArmed,
                );
                continue;
            }
            let routes = self.lane_key_routes.entry(dest_node).or_default();
            if let Some(existing) = routes.iter().find(|route| route.dest_group == dest_group) {
                if existing.edge_id != edge_id {
                    self.note_sidechain_skip(
                        edge_id,
                        source_node,
                        dest_node,
                        SidechainSkipKind::LaneGroupAlreadyRouted,
                    );
                }
                continue;
            }
            routes.push(LaneKeyRoute {
                edge_id,
                source_group,
                dest_group,
                key_gain: key_gain_db.map_or(1.0, db_to_linear),
            });
        }
    }

    /// 记一条侧链跳过诊断（唯一入口；同 `(边, 原因)` 只记一次，重复调用不刷屏）。
    fn note_sidechain_skip(
        &mut self,
        edge: EntityId,
        source: EntityId,
        dest: EntityId,
        kind: SidechainSkipKind,
    ) {
        let skip = SidechainSkip {
            edge,
            source,
            dest,
            kind,
        };
        if !self.sidechain_skips.contains(&skip) {
            self.sidechain_skips.push(skip);
        }
    }

    /// 被跳过的侧链边诊断（ADR 4148；按发生顺序，已去重）。
    #[must_use]
    pub fn sidechain_skips(&self) -> &[SidechainSkip] {
        &self.sidechain_skips
    }

    /// 已求值的 **lane 级**键路由边身份（节点序、节点内解析序）。
    #[must_use]
    pub fn lane_key_evaluated_edge_ids(&self) -> Vec<EntityId> {
        self.lane_key_routes
            .values()
            .flat_map(|routes| routes.iter().map(|route| route.edge_id))
            .collect()
    }

    /// 已求值的键路由边身份（节点级按目的槽位序，lane 级附于其后）。
    #[must_use]
    pub fn key_evaluated_edge_ids(&self) -> Vec<EntityId> {
        let mut ids: Vec<EntityId> = self
            .key_routes
            .values()
            .map(|&(_, edge_id)| edge_id)
            .collect();
        ids.extend(self.lane_key_evaluated_edge_ids());
        ids
    }

    /// 保留下来的节点身份 (按 `(层号, EntityId)` 排列)。
    #[must_use]
    pub fn nodes(&self) -> Vec<EntityId> {
        self.states.iter().map(|state| state.node).collect()
    }

    /// 每个节点所属的层号。
    #[must_use]
    pub fn node_levels(&self) -> BTreeMap<EntityId, usize> {
        let mut out = BTreeMap::new();
        for (wanted, &(start, end)) in self.layers.iter().enumerate() {
            for state in &self.states[start..end] {
                out.insert(state.node, wanted);
            }
        }
        out
    }

    /// 全部节点卷积混响实例的干/湿实测能量读数（REQ-12；只读，不改音频）。
    #[must_use]
    pub fn convolution_energy_readings(&self) -> Vec<ConvolutionEnergyReading> {
        let mut out = Vec::new();
        for state in &self.states {
            if let Some(inserts) = state.inserts.as_ref() {
                for (slot_index, sample) in inserts
                    .convolution_energy_readings()
                    .into_iter()
                    .enumerate()
                {
                    out.push(ConvolutionEnergyReading {
                        node: state.node,
                        slot_index,
                        dry_energy_sum: sample.dry_energy_sum,
                        wet_energy_sum: sample.wet_energy_sum,
                        dry_rms_db: sample.dry_rms_db,
                        wet_rms_db: sample.wet_rms_db,
                        measured_wet_dry_ratio_db: sample.measured_wet_dry_ratio_db,
                    });
                }
            }
        }
        out
    }

    /// 每个有通道条运行态的节点的动态级读数。
    #[must_use]
    pub fn insert_meter_readings(&self) -> Vec<InsertMeterReading> {
        self.states
            .iter()
            .filter_map(|state| {
                let meter = state.inserts.as_ref()?.strip_meter()?;
                Some(InsertMeterReading {
                    node: state.node,
                    strip_frames: meter.strip_frames,
                    gain_reductions: meter.gain_reductions,
                    max_reduction_db: meter.max_reduction_db,
                    current_reduction_db: meter.current_reduction_db,
                    detector_level_db: meter.detector_level_db,
                    limiter_max_reduction_db: meter.limiter_max_reduction_db,
                    gate_max_reduction_db: meter.gate_max_reduction_db,
                    deesser_max_reduction_db: meter.deesser_max_reduction_db,
                    multiband_max_reduction_db: meter.multiband_max_reduction_db,
                    mean_reduction_db: meter.mean_reduction_db,
                    limiter_mean_reduction_db: meter.limiter_mean_reduction_db,
                    gate_mean_reduction_db: meter.gate_mean_reduction_db,
                    deesser_mean_reduction_db: meter.deesser_mean_reduction_db,
                    multiband_mean_reduction_db: meter.multiband_mean_reduction_db,
                })
            })
            .collect()
    }

    /// 某个总线节点的**归约顺序**（[`BusInput`] 列表, 按 `(source_node, edge_id)`
    #[must_use]
    pub fn bus_reduction_order(&self, bus: EntityId) -> Option<Vec<BusInput>> {
        let slot = *self.slot_of.get(&bus)?;
        Some(
            self.states[slot]
                .incoming
                .iter()
                .map(|contribution| BusInput {
                    source_node: contribution.source_node,
                    edge_id: contribution.edge_id,
                    delay_frames: contribution.delay_frames,
                })
                .collect(),
        )
    }

    /// 把一条**发送边**的自动化接到计划上（任务单 `#256`）。
    pub fn attach_send_automation(&mut self, automation: SendGainAutomation) -> bool {
        let edge_id = automation.edge_id();
        for state in &mut self.states {
            if let Some(index) = state
                .incoming
                .iter()
                .position(|contribution| contribution.edge_id == edge_id)
            {
                state.send_automations[index] = Some(automation);
                return true;
            }
        }
        false
    }

    /// 给一个节点挂**输出级**（任务单 `#296`：总线推子 / 主总线声相）。
    pub fn attach_output_stage(&mut self, node: EntityId, stage: OutputStage) -> bool {
        let slot = some_or_return!(self.slot_of.get(&node).copied(), false);
        self.states[slot].output = stage;
        true
    }

    /// 给一个节点挂**输入级**（母带链序修复：主总线推子）。
    pub fn attach_input_stage(&mut self, node: EntityId, stage: InputStage) -> bool {
        let slot = some_or_return!(self.slot_of.get(&node).copied(), false);
        self.states[slot].input = stage;
        true
    }

    /// 保留子图里全部**音频入边**身份（按 `(层号, EntityId)` 与归约顺序）。
    #[must_use]
    pub fn edge_ids(&self) -> Vec<EntityId> {
        self.states
            .iter()
            .flat_map(|state| {
                state
                    .incoming
                    .iter()
                    .map(|contribution| contribution.edge_id)
            })
            .collect()
    }

    /// 把一条**设备参数**自动化接到计划上（任务单 `#266`）。
    pub fn attach_device_param_automation(&mut self, automation: DeviceParamAutomation) -> bool {
        let track_id = automation.track_id();
        let slot = some_or_return!(self.slot_of.get(&track_id).copied(), false);
        let state = &mut self.states[slot];
        if !automation.is_identity() && state.inserts.is_none() {
            return false;
        }
        state.device_param_automations.push(automation);
        true
    }

    /// 执行渲染。
    pub fn execute(
        &mut self,
        sources: BTreeMap<EntityId, Box<dyn AudioSource>>,
    ) -> Result<RenderOutput, RenderError> {
        self.execute_with_progress(sources, None)
    }

    /// 与 [`Self::execute`] 相同，但每完成一块（单线程）或一批（并行）后调用
    pub fn execute_with_progress(
        &mut self,
        sources: BTreeMap<EntityId, Box<dyn AudioSource>>,
        progress: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
    ) -> Result<RenderOutput, RenderError> {
        self.execute_with_progress_cancellable(sources, progress, None)
    }

    /// 与 [`Self::execute_with_progress`] 相同，但每完成一块（单线程）或一批
    /// （并行）后检查取消令牌（T-FIX-2016184：分轨导出的单条渲染本身可长达数十
    /// 秒，令牌只在分轨之间检查时，取消收尾要等整条渲完；逐块检查把收尾压到
    /// 一块以内）。置位时返回 [`RenderError::Cancelled`]，输出是不完整的，
    /// ⛔ 不得落盘。
    pub fn execute_with_progress_cancellable(
        &mut self,
        sources: BTreeMap<EntityId, Box<dyn AudioSource>>,
        progress: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
        cancel: Option<&AtomicBool>,
    ) -> Result<RenderOutput, RenderError> {
        let channels = self.options.channels;
        let block_size = self.options.block_size;
        let total_frames = self.options.frames;

        for state in &mut self.states {
            state.source = None;
            for line in &mut state.delay_lines {
                line.reset();
            }
            if let Some(line) = &mut state.phase_delay {
                line.reset();
            }
            if let Some(line) = &mut state.key_delay {
                line.reset();
            }
            for automation in state.send_automations.iter_mut().flatten() {
                automation.reset_for_execution();
            }
            for automation in &mut state.device_param_automations {
                automation.reset_for_execution();
            }
            state.pre_insert_peak = 0.0;
            if let Some(inserts) = &mut state.inserts {
                inserts.reset();
            }
            if let Some(automation) = state.output.gain_automation.as_mut() {
                automation.reset_for_execution();
            }
            if let Some(automation) = state.output.pan_automation.as_mut() {
                automation.reset_for_execution();
            }
        }

        for &node in sources.keys() {
            self.slot_of
                .get(&node)
                .copied()
                .ok_or(RenderError::UnknownNode(node))?;
        }
        for (node, source) in sources {
            let slot = self.slot_of[&node];
            self.states[slot].source = Some(source);
        }
        for state in &self.states {
            if state.incoming.is_empty() && state.source.is_none() {
                return Err(RenderError::MissingSource(state.node));
            }
        }

        for (node, routes) in &self.lane_key_routes {
            let slot = self.slot_of[node];
            let source = some_or_return!(
                self.states[slot].source.as_mut(),
                Err(RenderError::MissingSource(*node))
            );
            if !source.attach_lane_keys(routes) {
                return Err(RenderError::Source {
                    node: *node,
                    message: "lane 级侧链键路由无处落点：该节点的源不是逐件分组源".to_owned(),
                });
            }
        }

        let output_frames = total_frames.saturating_add(self.options.tail_frames);
        let trim_frames = if self.options.compensate_output_latency {
            u64::from(self.longest_path_frames)
        } else {
            0
        };
        let render_frames = output_frames.saturating_add(trim_frames);
        let start_frame = self.options.start_frame;
        let pre_roll_frames = if start_frame > 0 {
            self.options.pre_roll_frames.min(start_frame)
        } else {
            0
        };
        let roll_start = start_frame.saturating_sub(pre_roll_frames);
        if roll_start > 0 {
            for state in &mut self.states {
                if let Some(source) = &mut state.source {
                    source
                        .seek_to(roll_start)
                        .map_err(|message| RenderError::Source {
                            node: state.node,
                            message: format!("区间渲染定位到帧 {roll_start} 失败: {message}"),
                        })?;
                }
            }
        }

        let max_parallel_layer_width = self
            .layers
            .iter()
            .enumerate()
            .map(|(layer, &(start, end))| {
                if let Some(waves) = self.layer_key_orders.get(&layer) {
                    waves.iter().map(Vec::len).max().unwrap_or(1)
                } else {
                    end - start
                }
            })
            .max()
            .unwrap_or(1);
        let thread_count = match self.options.threads {
            None | Some(0) => default_thread_count()
                .min(32)
                .min(max_parallel_layer_width)
                .max(1),
            Some(n) => n.min(max_parallel_layer_width).max(1),
        };
        let mut samples = vec![0.0f32; (output_frames as usize) * channels];
        if let Some(progress) = progress {
            progress(0, output_frames);
        }

        let mut lane_send_taps_by_slot: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
        for state in &self.states {
            for contribution in &state.incoming {
                if let Some(key) = contribution.source_lane {
                    let list = lane_send_taps_by_slot
                        .entry(contribution.source_slot)
                        .or_default();
                    if !list.contains(&key) {
                        list.push(key);
                    }
                }
            }
        }
        let has_lane_sends = !lane_send_taps_by_slot.is_empty();
        for (slot, keys) in &lane_send_taps_by_slot {
            if let Some(source) = self.states[*slot].source.as_mut() {
                source.enable_lane_send_taps(keys);
            }
        }
        let has_parallel_layer = max_parallel_layer_width > 1;
        let mut master_direct_stateless = false;
        let tempo_points = self.tempo_points.clone();

        // P0-3: Silent pre-roll to warm up reverbs, delays, compressors, PDC lines & sidechain keys.
        if pre_roll_frames > 0 {
            let states = &mut self.states;
            let layers = &self.layers;
            let layer_key_orders = &self.layer_key_orders;
            let mut roll_off = 0u64;
            let mut roll_block_idx = 0u64;
            while roll_off < pre_roll_frames {
                if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
                    return Err(RenderError::Cancelled);
                }
                let first_frame = roll_start + roll_off;
                let frames = ((pre_roll_frames - roll_off) as usize).min(block_size);
                let context = BlockContext {
                    block_index: roll_block_idx,
                    first_frame,
                    frames,
                    channels,
                    sample_rate: self.options.sample_rate,
                    seed: self.options.seed,
                    bpm: bpm_at_frame(&tempo_points, first_frame),
                };
                let width = context.width();
                for (layer, &(start, end)) in layers.iter().enumerate() {
                    if let Some(waves) = layer_key_orders.get(&layer) {
                        for wave in waves {
                            for &slot in wave {
                                let node_id = states[slot].node;
                                let mut state =
                                    std::mem::replace(&mut states[slot], detached_state(node_id));
                                let rendered = render_node(&mut state, &*states, context, width);
                                states[slot] = state;
                                rendered?;
                            }
                        }
                        continue;
                    }
                    let (done, current) = states.split_at_mut(start);
                    let done: &[NodeState] = done;
                    let current = &mut current[..end - start];
                    for state in current {
                        render_node(state, done, context, width)?;
                    }
                }
                roll_off += frames as u64;
                roll_block_idx += 1;
            }
            for state in states.iter_mut() {
                state.pre_insert_peak = 0.0;
            }
        }

        let blocks = render_frames.div_ceil(block_size as u64);
        let copy_trimmed_block = |dst: &mut [f32], src: &[f32], first_rel: u64, frames: usize| {
            let block_end = first_rel + frames as u64;
            let trim_end = trim_frames.saturating_add(output_frames);
            if block_end <= trim_frames || first_rel >= trim_end {
                return;
            }
            let keep_start = first_rel.max(trim_frames);
            let keep_end = block_end.min(trim_end);
            let src_start = ((keep_start - first_rel) as usize) * channels;
            let src_end = ((keep_end - first_rel) as usize) * channels;
            let dst_start = ((keep_start - trim_frames) as usize) * channels;
            let dst_end = ((keep_end - trim_frames) as usize) * channels;
            dst[dst_start..dst_end].copy_from_slice(&src[src_start..src_end]);
        };

        if thread_count <= 1 || !has_parallel_layer || has_lane_sends {
            let states = &mut self.states;
            let layers = &self.layers;
            let layer_key_orders = &self.layer_key_orders;
            let master_slot = self.master_slot;
            for block_index in 0..blocks {
                // T-FIX-2016184：每块检查一次取消令牌（块长 128 帧，约 2.7ms
                // @48kHz），取消收尾压到一块以内，而不是等整条渲染结束。
                if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
                    return Err(RenderError::Cancelled);
                }
                let first_rel = block_index * block_size as u64;
                let first_frame = start_frame + first_rel;
                let frames = ((render_frames - first_rel) as usize).min(block_size);
                let context = BlockContext {
                    block_index,
                    first_frame,
                    frames,
                    channels,
                    sample_rate: self.options.sample_rate,
                    seed: self.options.seed,
                    bpm: bpm_at_frame(&tempo_points, first_frame),
                };
                let width = context.width();

                for (layer, &(start, end)) in layers.iter().enumerate() {
                    if let Some(waves) = layer_key_orders.get(&layer) {
                        for wave in waves {
                            for &slot in wave {
                                let node_id = states[slot].node;
                                let mut state =
                                    std::mem::replace(&mut states[slot], detached_state(node_id));
                                let rendered = render_node(&mut state, &*states, context, width);
                                states[slot] = state;
                                rendered?;
                            }
                        }
                        continue;
                    }
                    let (done, current) = states.split_at_mut(start);
                    let done: &[NodeState] = done;
                    let current = &mut current[..end - start];
                    for state in current {
                        render_node(state, done, context, width)?;
                    }
                }

                let master = &states[master_slot].buffer[..width];
                copy_trimmed_block(&mut samples, master, first_rel, frames);
                if let Some(progress) = progress {
                    let done_out = first_rel
                        .saturating_add(frames as u64)
                        .saturating_sub(trim_frames)
                        .min(output_frames);
                    progress(done_out, output_frames);
                }
            }
        } else {
            let pool = cached_thread_pool(thread_count)?;
            let block_width = block_size * channels;
            let chunk_blocks = (32_768 / block_size.max(1))
                .clamp(1, 256)
                .min(usize::try_from(blocks).unwrap_or(usize::MAX))
                .max(1);
            master_direct_stateless = trim_frames == 0
                && self.layers.iter().enumerate().any(|(layer, &(s, e))| {
                    e - s == 1
                        && s == self.master_slot
                        && !self.layer_key_orders.contains_key(&layer)
                        && is_stateless_block_mixer(&self.states[self.master_slot])
                });
            let mut chunk_buffers: Vec<Vec<f32>> = self
                .states
                .iter()
                .enumerate()
                .map(|(slot, _)| {
                    if master_direct_stateless && slot == self.master_slot {
                        Vec::new()
                    } else {
                        vec![0.0; chunk_blocks * block_width]
                    }
                })
                .collect();
            let mut chunk_key_buffers: Vec<Vec<f32>> = self
                .states
                .iter()
                .map(|s| {
                    if s.key_tap {
                        vec![0.0; chunk_blocks * block_width]
                    } else {
                        Vec::new()
                    }
                })
                .collect();

            pool.install(|| -> Result<(), RenderError> {
                let states = &mut self.states;
                let layers = &self.layers;
                let layer_key_orders = &self.layer_key_orders;
                let master_slot = self.master_slot;
                let sample_rate = self.options.sample_rate;
                let seed = self.options.seed;

                let mut chunk_start = 0u64;
                while chunk_start < blocks {
                    // T-FIX-2016184：批头先查一次取消令牌（派发整批前的快路径）；
                    // 批内每块由 render_node_chunk 再查一次，收尾压到一块以内。
                    if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
                        return Err(RenderError::Cancelled);
                    }
                    let chunk_len = ((blocks - chunk_start) as usize).min(chunk_blocks);
                    for (layer, &(start, end)) in layers.iter().enumerate() {
                        if let Some(waves) = layer_key_orders.get(&layer) {
                            for wave in waves {
                                if wave.len() <= 1 {
                                    for &slot in wave {
                                        let state = &mut states[slot];
                                        let mut my_buf = std::mem::take(&mut chunk_buffers[slot]);
                                        let mut my_key =
                                            std::mem::take(&mut chunk_key_buffers[slot]);
                                        let rendered = render_node_chunk(
                                            state,
                                            &mut my_buf,
                                            &mut my_key,
                                            &chunk_buffers,
                                            &chunk_key_buffers,
                                            chunk_start,
                                            chunk_len,
                                            render_frames,
                                            start_frame,
                                            block_size,
                                            channels,
                                            block_width,
                                            sample_rate,
                                            seed,
                                            &tempo_points,
                                            cancel,
                                        );
                                        chunk_buffers[slot] = my_buf;
                                        chunk_key_buffers[slot] = my_key;
                                        rendered?;
                                    }
                                } else {
                                    let mut wave_items: Vec<(
                                        usize,
                                        NodeState,
                                        Vec<f32>,
                                        Vec<f32>,
                                    )> = Vec::with_capacity(wave.len());
                                    for &slot in wave {
                                        let node_id = states[slot].node;
                                        let state = std::mem::replace(
                                            &mut states[slot],
                                            detached_state(node_id),
                                        );
                                        let my_buf = std::mem::take(&mut chunk_buffers[slot]);
                                        let my_key = std::mem::take(&mut chunk_key_buffers[slot]);
                                        wave_items.push((slot, state, my_buf, my_key));
                                    }
                                    let done_bufs: &[Vec<f32>] = &chunk_buffers;
                                    let done_keys: &[Vec<f32>] = &chunk_key_buffers;
                                    let wave_result = wave_items.par_iter_mut().try_for_each(
                                        |(_, state, my_buf, my_key)| {
                                            render_node_chunk(
                                                state,
                                                my_buf,
                                                my_key,
                                                done_bufs,
                                                done_keys,
                                                chunk_start,
                                                chunk_len,
                                                render_frames,
                                                start_frame,
                                                block_size,
                                                channels,
                                                block_width,
                                                sample_rate,
                                                seed,
                                                &tempo_points,
                                                cancel,
                                            )
                                        },
                                    );
                                    for (slot, state, my_buf, my_key) in wave_items {
                                        states[slot] = state;
                                        chunk_buffers[slot] = my_buf;
                                        chunk_key_buffers[slot] = my_key;
                                    }
                                    wave_result?;
                                }
                            }
                            continue;
                        }
                        let (done_bufs, rest_bufs) = chunk_buffers.split_at_mut(start);
                        let (done_keys, rest_keys) = chunk_key_buffers.split_at_mut(start);
                        let done_bufs: &[Vec<f32>] = done_bufs;
                        let done_keys: &[Vec<f32>] = done_keys;
                        let current_states = &mut states[start..end];
                        let current_bufs = &mut rest_bufs[..end - start];
                        let current_keys = &mut rest_keys[..end - start];
                        if end - start <= 1 {
                            if end - start == 1 && is_stateless_block_mixer(&current_states[0]) {
                                let state = &current_states[0];
                                if master_direct_stateless && start == master_slot {
                                    let dst_start = (chunk_start as usize) * block_width;
                                    let dst_end =
                                        (dst_start + chunk_len * block_width).min(samples.len());
                                    render_stateless_mixer_chunk_par(
                                        state,
                                        &mut samples[dst_start..dst_end],
                                        done_bufs,
                                        chunk_start,
                                        render_frames,
                                        block_size,
                                        channels,
                                        block_width,
                                        cancel,
                                    )?;
                                } else {
                                    let dst_end = chunk_len * block_width;
                                    render_stateless_mixer_chunk_par(
                                        state,
                                        &mut current_bufs[0][..dst_end],
                                        done_bufs,
                                        chunk_start,
                                        render_frames,
                                        block_size,
                                        channels,
                                        block_width,
                                        cancel,
                                    )?;
                                }
                            } else {
                                for ((state, my_buf), my_key) in current_states
                                    .iter_mut()
                                    .zip(current_bufs.iter_mut())
                                    .zip(current_keys.iter_mut())
                                {
                                    render_node_chunk(
                                        state,
                                        my_buf,
                                        my_key,
                                        done_bufs,
                                        done_keys,
                                        chunk_start,
                                        chunk_len,
                                        render_frames,
                                        start_frame,
                                        block_size,
                                        channels,
                                        block_width,
                                        sample_rate,
                                        seed,
                                        &tempo_points,
                                        cancel,
                                    )?;
                                }
                            }
                        } else {
                            current_states
                                .par_iter_mut()
                                .zip(current_bufs.par_iter_mut())
                                .zip(current_keys.par_iter_mut())
                                .try_for_each(|((state, my_buf), my_key)| {
                                    render_node_chunk(
                                        state,
                                        my_buf,
                                        my_key,
                                        done_bufs,
                                        done_keys,
                                        chunk_start,
                                        chunk_len,
                                        render_frames,
                                        start_frame,
                                        block_size,
                                        channels,
                                        block_width,
                                        sample_rate,
                                        seed,
                                        &tempo_points,
                                        cancel,
                                    )
                                })?;
                        }
                    }

                    if !master_direct_stateless {
                        let master_buf = &chunk_buffers[master_slot];
                        for local_b in 0..chunk_len {
                            let block_index = chunk_start + local_b as u64;
                            let first_rel = block_index * block_size as u64;
                            let frames = ((render_frames - first_rel) as usize).min(block_size);
                            let width = frames * channels;
                            let src_offset = local_b * block_width;
                            copy_trimmed_block(
                                &mut samples,
                                &master_buf[src_offset..src_offset + width],
                                first_rel,
                                frames,
                            );
                        }
                    }
                    chunk_start += chunk_len as u64;
                    if let Some(progress) = progress {
                        let done_out = (chunk_start * block_size as u64)
                            .saturating_sub(trim_frames)
                            .min(output_frames);
                        progress(done_out, output_frames);
                    }
                }
                Ok(())
            })?;
        }

        let pre_master_peak = if master_direct_stateless {
            samples.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()))
        } else {
            self.states[self.master_slot].pre_insert_peak
        };
        let digest =
            RenderOutput::digest_of_cancellable(&samples, cancel).ok_or(RenderError::Cancelled)?;
        Ok(RenderOutput {
            samples,
            frames: output_frames,
            channels,
            blocks,
            longest_path_frames: self.longest_path_frames,
            digest,
            pre_master_peak,
        })
    }
}

/// 同层侧链声明边里落在有向环上的边身份集合（逐件＋侧链线期 1）。
fn same_layer_cycle_edge_ids(
    declarations: &[SidechainEdgeDecl],
    slot_of: &BTreeMap<EntityId, usize>,
    level_of_slot: &[u32],
) -> BTreeSet<EntityId> {
    let mut adjacency: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut same_layer: Vec<(EntityId, usize, usize)> = Vec::new();
    for (edge_id, source_node, dest_node, ..) in declarations {
        let (Some(&source_slot), Some(&dest_slot)) =
            (slot_of.get(source_node), slot_of.get(dest_node))
        else {
            continue;
        };
        if level_of_slot[source_slot] != level_of_slot[dest_slot] {
            continue;
        }
        adjacency.entry(source_slot).or_default().push(dest_slot);
        same_layer.push((*edge_id, source_slot, dest_slot));
    }
    let mut reachable: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for &start in adjacency.keys() {
        let mut seen = BTreeSet::new();
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            if !seen.insert(node) {
                continue;
            }
            if let Some(next) = adjacency.get(&node) {
                stack.extend(next.iter().copied());
            }
        }
        reachable.insert(start, seen);
    }
    same_layer
        .iter()
        .filter(|(_, source_slot, dest_slot)| {
            reachable
                .get(dest_slot)
                .is_some_and(|set| set.contains(source_slot))
        })
        .map(|(edge_id, _, _)| *edge_id)
        .collect()
}

/// 占位状态：同层键层串行渲染时，把当前节点的状态整份取出后留在槽位里的
fn detached_state(node: EntityId) -> NodeState {
    NodeState {
        node,
        buffer: Vec::new(),
        source: None,
        incoming: Vec::new(),
        send_automations: Vec::new(),
        device_param_automations: Vec::new(),
        delay_lines: Vec::new(),
        scratch: Vec::new(),
        input: InputStage::new(),
        inserts: None,
        pre_insert_peak: 0.0,
        phase_delay: None,
        phase_invert: false,
        key_buffer: Vec::new(),
        key_input: None,
        key_tap: false,
        key_gain: 1.0,
        key_delay: None,
        output: OutputStage::new(),
    }
}

enum UpstreamView<'a> {
    States(&'a [NodeState]),
    Chunk {
        buffers: &'a [Vec<f32>],
        key_buffers: &'a [Vec<f32>],
        offset: usize,
    },
}

impl<'a> UpstreamView<'a> {
    #[inline]
    fn buffer(&self, slot: usize, width: usize) -> &[f32] {
        match self {
            Self::States(states) => &states[slot].buffer[..width],
            Self::Chunk {
                buffers, offset, ..
            } => &buffers[slot][*offset..*offset + width],
        }
    }

    #[inline]
    fn lane_buffer(&self, slot: usize, key: u8, width: usize) -> &[f32] {
        if let Self::States(states) = self
            && let Some(source) = states[slot].source.as_deref()
            && let Some(tap) = source.lane_tap_buffer(key)
            && tap.len() >= width
        {
            return &tap[..width];
        }
        self.buffer(slot, width)
    }

    #[inline]
    fn key_buffer(&self, slot: usize, start: usize, end: usize) -> &[f32] {
        match self {
            Self::States(states) => &states[slot].key_buffer[start..end],
            Self::Chunk {
                key_buffers,
                offset,
                ..
            } => &key_buffers[slot][*offset + start..*offset + end],
        }
    }
}

/// 无跨块状态的纯求和总线/母线判定：允许同块批内各块按严格上游顺序并行求和，
/// 每样本浮点加法序与 `render_node_with_upstream` 逐位一致 [ARCH-DET-001]。
fn is_stateless_block_mixer(state: &NodeState) -> bool {
    state.source.is_none()
        && !state.incoming.is_empty()
        && state.inserts.is_none()
        && state.phase_delay.is_none()
        && !state.key_tap
        && state.delay_lines.iter().all(DelayLine::is_bypass)
        && state
            .send_automations
            .iter()
            .all(|a| a.as_ref().is_none_or(SendGainAutomation::is_identity))
        && state
            .input
            .gain_automation
            .as_ref()
            .is_none_or(TrackGainAutomation::is_identity)
        && state
            .output
            .gain_automation
            .as_ref()
            .is_none_or(TrackGainAutomation::is_identity)
        && state
            .output
            .pan_automation
            .as_ref()
            .is_none_or(TrackPanAutomation::is_identity)
        && state.output.pan_mode == yeban_model::PanMode::StereoBalance
}

#[allow(clippy::too_many_arguments)]
fn render_stateless_mixer_chunk_par(
    state: &NodeState,
    dst: &mut [f32],
    done_bufs: &[Vec<f32>],
    chunk_start: u64,
    total_frames: u64,
    block_size: usize,
    channels: usize,
    block_width: usize,
    cancel: Option<&AtomicBool>,
) -> Result<(), RenderError> {
    let incoming = &state.incoming;
    let in_gain = state.input.gain;
    let out_gain = state.output.gain;
    let pan_l = state.output.pan_left;
    let pan_r = state.output.pan_right;
    let phase_invert = state.phase_invert;
    dst.par_chunks_mut(block_width)
        .enumerate()
        .try_for_each(|(local_b, out_block)| {
            if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
                return Err(RenderError::Cancelled);
            }
            let block_index = chunk_start + local_b as u64;
            let frames =
                ((total_frames - block_index * block_size as u64) as usize).min(block_size);
            let width = frames * channels;
            let buf = &mut out_block[..width];
            buf.fill(0.0);
            let src_offset = local_b * block_width;
            for contribution in incoming {
                let upstream = &done_bufs[contribution.source_slot][src_offset..src_offset + width];
                sum::accumulate_into(upstream, buf, contribution.gain);
            }
            if in_gain != 1.0
                && !(in_gain.is_finite() && in_gain >= 0.0 && buf.iter().all(|&s| s.to_bits() == 0))
            {
                for s in buf.iter_mut() {
                    *s *= in_gain;
                }
            }
            if out_gain != 1.0 {
                for s in buf.iter_mut() {
                    *s *= out_gain;
                }
            }
            if pan_l != 1.0 || pan_r != 1.0 {
                if channels == 2 {
                    for [l, r] in buf.as_chunks_mut::<2>().0 {
                        *l *= pan_l;
                        *r *= pan_r;
                    }
                } else {
                    for frame in 0..frames {
                        let base = frame * channels;
                        buf[base] *= pan_l;
                        if channels > 1 {
                            buf[base + 1] *= pan_r;
                        }
                        for channel in 2..channels {
                            buf[base + channel] = 0.0;
                        }
                    }
                }
            }
            if phase_invert {
                for s in buf.iter_mut() {
                    *s = -*s;
                }
            }
            Ok(())
        })
}

#[allow(clippy::too_many_arguments)]
fn render_node_chunk(
    state: &mut NodeState,
    my_buf: &mut [f32],
    my_key: &mut [f32],
    done_bufs: &[Vec<f32>],
    done_keys: &[Vec<f32>],
    chunk_start: u64,
    chunk_len: usize,
    total_frames: u64,
    start_frame: u64,
    block_size: usize,
    channels: usize,
    block_width: usize,
    sample_rate: u32,
    seed: u64,
    tempo_points: &[(u64, f64)],
    cancel: Option<&AtomicBool>,
) -> Result<(), RenderError> {
    for local_b in 0..chunk_len {
        // T-FIX-2016184：每块检查一次取消令牌（与单线程路径同口径）。
        // 只在批头检查不够：一批至多 256 块，慢速源下一批壁钟可达数秒，
        // macOS CI 上曾因此 6.2s 才收尾、超 5s 上限；按块检查把收尾压到一块以内。
        if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
            return Err(RenderError::Cancelled);
        }
        let block_index = chunk_start + local_b as u64;
        let first_frame = start_frame + block_index * block_size as u64;
        let frames = ((total_frames - block_index * block_size as u64) as usize).min(block_size);
        let context = BlockContext {
            block_index,
            first_frame,
            frames,
            channels,
            sample_rate,
            seed,
            bpm: bpm_at_frame(tempo_points, first_frame),
        };
        let width = context.width();
        let upstream_offset = local_b * block_width;
        let upstream = UpstreamView::Chunk {
            buffers: done_bufs,
            key_buffers: done_keys,
            offset: upstream_offset,
        };
        let out_key = if state.key_tap {
            Some(&mut my_key[upstream_offset..upstream_offset + width])
        } else {
            None
        };
        render_node_with_upstream(
            state,
            &upstream,
            context,
            width,
            &mut my_buf[upstream_offset..upstream_offset + width],
            out_key,
        )?;
    }
    Ok(())
}

/// 渲染一个节点的一块：**输入端求和**（自己的源 ＋ 全部入边）→ **输入级**
fn render_node(
    state: &mut NodeState,
    done: &[NodeState],
    context: BlockContext,
    width: usize,
) -> Result<(), RenderError> {
    let upstream = UpstreamView::States(done);
    let mut out_buf = std::mem::take(&mut state.buffer);
    let mut out_key = if state.key_tap {
        Some(std::mem::take(&mut state.key_buffer))
    } else {
        None
    };
    let result = render_node_with_upstream(
        state,
        &upstream,
        context,
        width,
        &mut out_buf[..width],
        out_key.as_deref_mut().map(|buf| &mut buf[..width]),
    );
    state.buffer = out_buf;
    if let Some(buf) = out_key {
        state.key_buffer = buf;
    }
    result
}

fn render_node_with_upstream(
    state: &mut NodeState,
    done: &UpstreamView<'_>,
    context: BlockContext,
    width: usize,
    buffer: &mut [f32],
    out_key: Option<&mut [f32]>,
) -> Result<(), RenderError> {
    let NodeState {
        node,
        buffer: _,
        source,
        incoming,
        send_automations,
        device_param_automations,
        delay_lines,
        scratch,
        input,
        inserts,
        pre_insert_peak,
        phase_delay,
        phase_invert,
        key_buffer: _,
        key_input,
        key_tap: _,
        key_gain,
        key_delay,
        output,
    } = state;

    if let Some(ins) = inserts.as_mut() {
        ins.retune_delay_sync(context.bpm);
    }

    buffer[..width].fill(0.0);
    if let Some(source) = source.as_mut() {
        source.render_block(context, &mut buffer[..width])?;
    } else if incoming.is_empty() {
        return Err(RenderError::MissingSource(*node));
    }

    for (index, contribution) in incoming.iter().enumerate() {
        let upstream = match contribution.source_lane {
            Some(key) => done.lane_buffer(contribution.source_slot, key, width),
            None => done.buffer(contribution.source_slot, width),
        };
        let line = &mut delay_lines[index];
        let source_slice = if line.is_bypass() {
            upstream
        } else {
            line.process(upstream, &mut scratch[..width]);
            &scratch[..width]
        };
        match &mut send_automations[index] {
            Some(automation) if !automation.is_identity() => {
                automation.accumulate_block(
                    source_slice,
                    &mut buffer[..width],
                    context.first_frame,
                    context.frames,
                    context.channels,
                    contribution.gain,
                );
            }
            _ => {
                sum::accumulate_into(source_slice, &mut buffer[..width], contribution.gain);
            }
        }
    }
    let mut block_pre_peak = *pre_insert_peak;
    for &sample in &buffer[..width] {
        let a = sample.abs();
        if a > block_pre_peak {
            block_pre_peak = a;
        }
    }
    *pre_insert_peak = block_pre_peak;
    input.apply_gain(
        buffer,
        context.first_frame,
        context.frames,
        context.channels,
    );
    if let Some(inserts) = inserts.as_mut() {
        let delayed_key = if let (Some(source_slot), Some(line)) = (*key_input, key_delay.as_mut())
        {
            line.process(
                done.key_buffer(source_slot, 0, width),
                &mut scratch[..width],
            );
            true
        } else {
            false
        };
        let channels = context.channels;
        let process_range =
            |inserts: &mut InsertRuntime, buffer: &mut [f32], start: usize, end: usize| {
                let lo = start * channels;
                let hi = end * channels;
                if let Some(source_slot) = *key_input {
                    let key = if delayed_key {
                        &scratch[lo..hi]
                    } else {
                        done.key_buffer(source_slot, lo, hi)
                    };
                    inserts.process_with_key(&mut buffer[lo..hi], key, *key_gain);
                } else {
                    inserts.process(&mut buffer[lo..hi]);
                }
            };
        if device_param_automations
            .iter()
            .all(DeviceParamAutomation::is_identity)
        {
            process_range(inserts, buffer, 0, context.frames);
        } else {
            // 合并连续无参数变化的 16 帧子块为单次连续 `inserts.process` 调用：
            // 自动化斜坡段保持精确 16 帧粒度，平段退化为 1 次整块调用（零切片开销）。
            let mut run_start = 0usize;
            let mut probe = 0usize;
            while probe < context.frames {
                let block_first = context.first_frame.saturating_add(probe as u64);
                for automation in device_param_automations.iter_mut() {
                    if let (Some(value), Some(field)) = (
                        automation.value_changed_at_block(block_first),
                        automation.field(),
                    ) {
                        if probe > run_start {
                            process_range(inserts, buffer, run_start, probe);
                            run_start = probe;
                        }
                        inserts.apply_device_params(field, value);
                    }
                }
                probe = (probe + DEVICE_AUTOMATION_SUBBLOCK).min(context.frames);
            }
            if run_start < context.frames {
                process_range(inserts, buffer, run_start, context.frames);
            }
        }
    }
    if let Some(key_buffer) = out_key {
        key_buffer[..width].copy_from_slice(&buffer[..width]);
    }
    output.apply(
        buffer,
        context.first_frame,
        context.frames,
        context.channels,
    );
    if let Some(line) = phase_delay.as_mut() {
        line.process(&buffer[..width], &mut scratch[..width]);
        buffer[..width].copy_from_slice(&scratch[..width]);
    }
    if *phase_invert {
        for sample in buffer[..width].iter_mut() {
            *sample = -*sample;
        }
    }
    Ok(())
}

#[cfg(test)]
mod bus_key_sidechain_warn_tests {
    use super::*;

    fn node(seed: u8) -> EntityId {
        let mut text = [b'0'; 26];
        const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        for position in 0..4 {
            text[25 - position] = ALPHABET[((seed as u32 >> (5 * position)) & 0x1F) as usize];
        }
        core::str::from_utf8(&text)
            .expect("ASCII")
            .parse()
            .expect("合法 ULID")
    }

    fn sidechain(id: u8, source: EntityId, destination: EntityId) -> RoutingEdge {
        RoutingEdge {
            id: node(id),
            source_node: source,
            destination_node: destination,
            kind: RoutingKind::Sidechain,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        }
    }

    /// T-FIX-2019657 F3：多条 bus-key 边只汇总一条 WARN（条数 + 边 id 全点名），
    /// 非 bus 边的声明不受影响、原样保留。
    #[test]
    fn multiple_bus_key_edges_collapse_to_one_warn_line() {
        let master = node(90);
        let bus = node(91);
        let track_key = node(92);
        let dest = node(93);
        let edges = [
            sidechain(1, bus, dest),
            sidechain(2, master, dest),
            sidechain(3, track_key, dest),
        ];
        let bus_key_sources: BTreeSet<EntityId> = [bus].into_iter().collect();
        let (kept, ignored) = split_bus_key_sidechain_edges(edges.iter(), master, &bus_key_sources);
        assert_eq!(kept.len(), 1, "只有非 bus 键边保留");
        assert_eq!(kept[0].0, node(3));
        assert_eq!(ignored, vec![(node(1), bus), (node(2), master)]);
        let line = bus_key_sidechain_warn_line(&ignored).expect("有忽略边必须有汇总行");
        assert!(!line.contains('\n'), "汇总必须是单行: {line}");
        assert!(line.contains("2 sidechain edges"), "写明条数: {line}");
        assert!(line.contains(&node(1).to_string()), "点名边 1: {line}");
        assert!(line.contains(&node(2).to_string()), "点名边 2: {line}");
    }

    /// 无 bus-key 边时不打 WARN，非 bus 边全部保留。
    #[test]
    fn no_bus_key_edges_no_warn_line() {
        let master = node(90);
        let edges = [sidechain(3, node(92), node(93))];
        let (kept, ignored) = split_bus_key_sidechain_edges(edges.iter(), master, &BTreeSet::new());
        assert_eq!(kept.len(), 1);
        assert!(ignored.is_empty());
        assert!(bus_key_sidechain_warn_line(&ignored).is_none());
    }

    #[test]
    fn ghost_sidechain_key_without_master_edge_stays_in_plan_and_does_not_leak() {
        let master = node(100);
        let dest = node(101);
        let key = node(102);

        let mut edges = BTreeMap::new();
        let audio_edge = RoutingEdge {
            id: node(200),
            source_node: dest,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        };
        let sc_edge = RoutingEdge {
            id: node(201),
            source_node: key,
            destination_node: dest,
            kind: RoutingKind::Sidechain,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        };
        edges.insert(audio_edge.id, audio_edge);
        edges.insert(sc_edge.id, sc_edge);

        let graph = yeban_model::RoutingGraph {
            nodes: vec![master, dest, key],
            edges,
        };
        let options = RenderOptions::l1(256, 2, 48_000, 1);
        let mut plan =
            RenderPlan::compile_with_latencies(&graph, master, options, &BTreeMap::new())
                .expect("plan with ghost sidechain key should compile");
        let nodes = plan.nodes();
        assert!(
            nodes.contains(&key),
            "ghost sidechain key must stay in RenderPlan subgraph: {nodes:?}"
        );
        let mut armed = BTreeSet::new();
        armed.insert(dest);
        plan.attach_key_armed_nodes(&armed);
        assert!(
            plan.sidechain_skips().is_empty(),
            "ghost sidechain key should attach cleanly with no skips: {:?}",
            plan.sidechain_skips()
        );
        assert!(
            !plan.edge_ids().contains(&node(201)),
            "sidechain edge must not become an audio summing edge"
        );
    }
}

#[cfg(test)]
mod external_latency_tests {
    use super::track_latencies;
    use std::collections::BTreeMap;
    use yeban_model::project::{DeviceDefinition, PluginBinding, TrackV3};
    use yeban_model::{DeviceKind, EntityId, TrackKind};

    #[test]
    fn unhosted_external_latency_is_not_compensated_but_hosted_is() {
        let track_id = EntityId::new();
        let mut track = TrackV3 {
            id: track_id,
            name: "FX".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        track.devices.push(DeviceDefinition {
            id: EntityId::new(),
            name: "External FX".to_owned(),
            kind: DeviceKind::ExternalEffect,
            bypassed: false,
            params: Vec::new(),
            latency_samples: 128,
            plugin: None,
            ir_asset: None,
        });
        let mut tracks = BTreeMap::new();
        tracks.insert(track_id, track.clone());
        assert_eq!(
            track_latencies(&tracks, 48_000).get(&track_id).copied(),
            Some(0),
            "未宿主外部效果器不执行音频，不得把声明延迟计入离线 PDC"
        );
        track.devices[0].plugin = Some(PluginBinding {
            path: "stub:fx".to_owned(),
            class: None,
            state: Vec::new(),
        });
        tracks.insert(track_id, track);
        assert_eq!(
            track_latencies(&tracks, 48_000).get(&track_id).copied(),
            Some(128),
            "已宿主执行的外部效果器仍应补偿声明延迟"
        );
    }
}
