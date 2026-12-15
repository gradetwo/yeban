//! 渲染量子驱动：**不依赖 cpal** 的回调内逻辑。[ARCH-TOP-002, ARCH-RT-001, ARCH-UI-002]

use std::sync::Arc;

use yeban_dsp::band_solo::BandSoloFilter;
use yeban_dsp::device_param::DelayField;
use yeban_dsp::oversample::OS_TAPS;
use yeban_dsp::smoothing::ParamSmoother;
use yeban_model::EntityId;
use yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES;

use crate::block::{AudioBlock, DEFAULT_BLOCK_FRAMES};
use crate::cc_state::{ControlChangeState, TrackControlChangeBank};
use crate::fpu::{self, FtzDazOutcome};
use crate::graph::{CompensationBank, EdgeBank, PhaseBank, RearmShortfall};
use crate::input_monitor::{
    InputMonitorControls, InputMonitorHandoverCarry, InputMonitorHandoverConsumer,
    InputMonitorHandoverStats, InputMonitorRetireProducer, InputMonitorStatus,
    discard_input_monitor, drain_input_monitor_smoothed,
};
use crate::insert::{
    AmpCab, BitCrusher, CANONICAL_INSERT_STAGES, ChannelStrip, ChannelStripParams, Clipper,
    CombFilter, CombParams, CompressorParams, ConvolutionReverb, ConvolutionReverbParams,
    CrushParams, DeEsser, Delay, DelayParams, InsertLimiter, InsertStage, LimiterParams,
    Modulation, MultibandComp, NoiseGate, NoiseGateParams, NoiseParams, NoiseSource, Reverb,
    ReverbParams, SampleDelay, SampleDelayParams, TapeParams, TapeSaturation, TransientParams,
    TransientShaper, VocalRider, VocalShifter,
};
use crate::level::MAX_LINEAR_MAGNITUDE;
use crate::meter::{MeterBank, MeterFrame, MeterPublisher, SCRATCH_METERS};
use crate::metronome::{MetronomeVoice, render_quantum as render_metronome_quantum};
use crate::mixer::{BusLimiter, MonitorControls, MonitorSmoothers, PanLaw};
use crate::param::{
    MASTER_PAN_LEFT_SLOT, MASTER_PAN_RIGHT_SLOT, ParamTable, SEND_GAIN_SLOT, SEND_SLOTS,
    STRIP_OUTPUT_GAIN_SLOT, TRACK_PAN_LEFT_SLOT, TRACK_PAN_RIGHT_SLOT, decode_amp_cab_field,
    decode_clipper_field, decode_conv_field, decode_deesser_field, decode_delay_field,
    decode_gate_field, decode_midi_cc, decode_mod_field, decode_multiband_comp_field,
    decode_reverb_field, decode_sample_delay_field, decode_strip_field, decode_tape_field,
    decode_vocal_rider_field, decode_vocal_shifter_field,
};
use crate::record::RecordReceiver;
use crate::ring::{EngineEvent, EventReceiver, SCRATCH_EVENTS, TransportCommand};
use crate::routing::{RouteTarget, RoutingPlan};
use crate::rt_probe::{self, RtDiagEvent};
use crate::snapshot::{EngineSnapshot, RetireProducer, SnapshotReader, SnapshotSlot};
use crate::stats_mirror::EngineStatsMirror;
use crate::synth::{MAX_TRACK_SLOTS, NoteSchedule, SynthEngine};
use crate::transport::{
    Transport, TransportEffect, TransportMirror, TransportReading, TransportState, next_beat_tick,
};

const _: () = crate::block::assert_supported_frames::<DEFAULT_BLOCK_FRAMES>();
const _: () = assert!(SCRATCH_EVENTS >= DEFAULT_BLOCK_FRAMES);

/// 实时 PDC 延迟线池的**槽位数**（⛔ 不再派生自声部池的轨道数）。
pub const PDC_SLOTS: usize = 64;

/// 插入链器件池的**槽位数**：[`PDC_SLOTS`] 条轨 ＋ **1 条主总线**
pub const INSERT_SLOTS: usize = PDC_SLOTS + 1;

/// 单条轨或泳道的已武装插入阶段顺序槽位：前 `len` 项有效。
type StageOrderSlot = ([InsertStage; 20], u8);

/// ⭐ **lane 组链槽位**（逐件处理，期 5）：带非空组链的组按 (轨序, 组序)
pub const LANE_INSERT_SLOTS: usize = 64;

/// ⭐ **lane 键抽头池槽位**（期 5）：一个槽位 = 一个 `(轨, 源组)` 的立体声
pub const LANE_KEY_TAP_SLOTS: usize = 128;

/// 每条 PDC 延迟线的**最大补偿延迟**（采样点）。
pub const MAX_PDC_DELAY_FRAMES: usize = 8192;

/// 手动相位对齐第一层：逐轨延时线池的**单线容量上限**（采样点）。
pub const MAX_PHASE_DELAY_FRAMES: usize = 2 * PHASE_ALIGN_MAX_ABS_SAMPLES as usize;

/// 音频回调执行耗时的**直方图**（T-FIX-2012351：M1-D4 残余）。
pub const CALLBACK_TIME_BUCKET_WIDTH_NS: u64 = 100_000;
/// 回调耗时直方图的桶数（末桶为溢出桶）。
pub const CALLBACK_TIME_BUCKETS: usize = 32;

/// 音频回调执行耗时的直方图快照（`Copy`；诊断/判据用）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CallbackTimeHistogram {
    /// 各桶的累计样本数（下标 = 桶号；31 号桶是溢出桶）。
    pub buckets: [u64; CALLBACK_TIME_BUCKETS],
    /// 累计样本数（`process_quantum` 调用次数）。
    pub samples: u64,
    /// 观测到的最大单次耗时（纳秒；0 = 尚未观测）。
    pub max_ns: u64,
    /// 超预算次数（`elapsed_ns > budget_ns`，且预算已知）。
    pub over_budget: u64,
    /// 超 70% 预算次数（`elapsed_ns > budget_ns × 7 / 10`，且预算已知）。
    pub over_70pct_budget: u64,
    /// 最近一次观测的预算（纳秒；0 = 率未知）。
    pub budget_ns: u64,
}

impl CallbackTimeHistogram {
    /// 桶号（含溢出桶钳制）：`ns / 100µs`，超过 30 号桶的进 31 号溢出桶。
    #[must_use]
    pub const fn bucket_index(elapsed_ns: u64) -> usize {
        let index = (elapsed_ns / CALLBACK_TIME_BUCKET_WIDTH_NS) as usize;
        if index >= CALLBACK_TIME_BUCKETS - 1 {
            CALLBACK_TIME_BUCKETS - 1
        } else {
            index
        }
    }

    /// 记一次观测（纯算术；零分配/零锁/零 I/O）。
    pub fn record(&mut self, elapsed_ns: u64, frames: usize, sample_rate: u32) {
        let budget_ns = if sample_rate > 0 && frames > 0 {
            (frames as u64).saturating_mul(1_000_000_000) / u64::from(sample_rate)
        } else {
            0
        };
        self.budget_ns = budget_ns;
        self.samples = self.samples.saturating_add(1);
        if elapsed_ns > self.max_ns {
            self.max_ns = elapsed_ns;
        }
        let index = Self::bucket_index(elapsed_ns);
        self.buckets[index] = self.buckets[index].saturating_add(1);
        if budget_ns > 0 {
            if elapsed_ns > budget_ns {
                self.over_budget = self.over_budget.saturating_add(1);
            }
            if elapsed_ns > budget_ns.saturating_mul(7) / 10 {
                self.over_70pct_budget = self.over_70pct_budget.saturating_add(1);
            }
        }
    }

    /// `permille`（‰，1..=1000）分位数的估计值（纳秒）。
    #[must_use]
    pub fn quantile_ns(&self, permille: u32) -> u64 {
        if self.samples == 0 {
            return 0;
        }
        let permille = u64::from(permille.clamp(1, 1000));
        let rank = permille.saturating_mul(self.samples).div_ceil(1000);
        let rank = rank.max(1);
        let mut cumulative = 0u64;
        for (index, count) in self.buckets.iter().enumerate() {
            cumulative = cumulative.saturating_add(*count);
            if cumulative >= rank {
                if index >= CALLBACK_TIME_BUCKETS - 1 {
                    return (index as u64) * CALLBACK_TIME_BUCKET_WIDTH_NS;
                }
                return (index as u64) * CALLBACK_TIME_BUCKET_WIDTH_NS
                    + CALLBACK_TIME_BUCKET_WIDTH_NS / 2;
            }
        }
        ((CALLBACK_TIME_BUCKETS - 1) as u64) * CALLBACK_TIME_BUCKET_WIDTH_NS
    }
}

/// 渲染驱动的累计统计（音频线程写入，非实时线程读取 —— 只用于诊断/UI）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EngineStats {
    /// 累计渲染量子数。
    pub quanta: u64,
    /// 累计应用的事件条数（不含 `Idle` 填充）。
    pub events_applied: u64,
    /// ⭐ 环音符事件触发时的**窃取/重触发**次数（⭐ 与 `events_applied` **分开**）。
    pub note_steals: u64,
    /// ⭐ `NoteOff` **找不到匹配活跃声部**的次数（⭐ 与 `events_applied` **分开**）。
    pub orphan_note_offs: u64,
    /// 累计快照切换次数。
    pub snapshot_switches: u64,
    /// ⭐ 累计**真的生效**过的量化场景启动次数（[ARCH-RT-005 族]；幂等见证）。
    pub scene_launches_applied: u64,
    /// ⭐ T-FIX-2004761（返工 T-FIX-822）：场景启动到量化点时**实际应用的行槽位
    pub scene_slots_applied: u64,
    /// 累计批量出队调用次数（结构性判据：应等于 `quanta`）。
    pub event_bulk_pops: u64,
    /// 累计上报的电平帧数。
    pub meter_frames: u64,
    /// 累计电平批量发布次数（结构性判据：应等于"有快照的量子数"）。
    pub meter_bulk_publishes: u64,
    /// 累计因电平容量耗尽而未计量/被淘汰的节点次数
    pub meter_capacity_drops: u64,
    /// 累计因电平 SPSC 队列满而**丢弃的帧数**（`= MeterPublisher::dropped()`；
    pub meter_dropped_frames: u64,
    /// 本线程的 FTZ/DAZ 开关结果。
    pub ftz: Option<FtzDazOutcome>,
    /// 播放头已渲染的样本数（= 音频线程当前的绝对位置）。
    pub rendered_samples: u64,
    /// 当前快照里已调度的音符条数（模型 → 快照 → 合成的**覆盖度**判据）。
    pub scheduled_notes: u64,
    /// 当前快照构造时因容量上限丢弃的音符条数。
    pub note_schedule_drops: u64,
    /// 因声部池轨道槽耗尽而未参与合成的轨道次数。
    pub track_drops: u64,
    /// 累计触发过的音符数（**两条音源合计**：鼓机派发 + 复音派发）。
    pub notes_triggered: u64,
    /// **复音合成器器件自己**累计接收的触发数（各槽之和；单位：次；0 = 从没触发）。
    pub poly_notes_triggered: u64,
    /// **复音合成器此刻占用着的声部数**（各槽之和；单位：声部；0 = 一个都没有）。
    pub poly_active_voices: u64,
    /// 声部池累计**软窃取**次数（每次伴随 3 ms 淡出 [ARCH-RT-004]）。
    pub voice_steals: u64,
    /// 母线限制器**累计压过的样本数**（[ARCH-DSP-001]；0 = 从未越过阈值）。
    pub limiter_gain_reductions: u64,
    /// 母线限制器累计的**最大**瞬时压限量（1.0 − 最小增益；0 = 从未压过）。
    pub limiter_max_reduction: f32,
    /// 母线限制器**上一个有快照的渲染量子结束时**的瞬时压限量
    pub limiter_current_reduction: f32,
    /// **每轨插入器件**的**动态级**累计压过的帧数（[`crate::insert`]；0 = 从未压过）。
    pub insert_gain_reductions: u64,
    /// 每轨插入器件累计的**最大**增益衰减（dB，`≥ 0`；0 = 从未压过）。
    pub insert_max_reduction_db: f32,
    /// **每轨插入器件**动态级在**本量子结束时**的瞬时增益衰减
    pub insert_current_reduction_db: f32,
    /// **每轨插入器件**（通道条）动态级**检波器**看到的电平
    pub insert_detector_level_db: Option<f32>,
    /// **每轨插入器件**（通道条）累计处理过的帧数（[`crate::insert`]；0 = 从未处理）。
    pub insert_strip_frames: u64,
    /// ⭐ **通道条池轨槽容量丢弃数**：本修订里因 [`PDC_SLOTS`] 条轨槽已满而
    pub insert_strip_capacity_drops: u64,
    /// **每轨插入器件的混响级**累计处理过的帧数（[`crate::insert`]；0 = 从未处理）。
    pub insert_reverb_frames: u64,
    /// 因**混响延迟线的采样率与武装时不同**而整段未武装的快照修订次数
    pub insert_reverb_rate_rejects: u64,
    /// ⭐ **混响池轨槽容量丢弃数**：本修订里因 [`PDC_SLOTS`] 条轨槽已满而
    pub insert_reverb_capacity_drops: u64,
    /// **每轨插入器件的采样延迟级**累计处理过的帧数（手动相位对齐第一层；0 = 从未处理）。
    pub insert_sample_delay_frames: u64,
    /// 因**采样延迟量超过池容量**而未武装的设备次数（手动相位对齐第一层；正常恒为 0）。
    pub insert_sample_delay_capacity_rejects: u64,
    /// ⭐ **采样延迟池轨槽容量丢弃数**：本修订里因 [`PDC_SLOTS`] 条轨槽已满而
    pub insert_sample_delay_capacity_drops: u64,
    /// **每轨插入器件的卷积混响级**累计处理过的帧数（[`crate::insert`]；0 = 从未处理）。
    pub insert_convolution_frames: u64,
    /// 因**配置不可用**而整段未武装的卷积混响设备次数（[`crate::insert`] 模块文档 §9.5；
    pub insert_convolution_rejects: u64,
    /// ⭐ **卷积混响池轨槽容量丢弃数**：本修订里因 [`PDC_SLOTS`] 条轨槽已满
    pub insert_convolution_capacity_drops: u64,
    /// **每轨插入器件的磁带饱和级**累计处理过的帧数（[`crate::insert`]；0 = 从未处理）。
    pub insert_tape_frames: u64,
    /// ⭐ **磁带饱和池轨槽容量丢弃数**：本修订里因 [`PDC_SLOTS`] 条轨槽已满而
    pub insert_tape_capacity_drops: u64,
    /// **每轨插入器件的乒乓延迟级**累计处理过的帧数（[`crate::insert`]；0 = 从未处理）。
    pub insert_delay_frames: u64,
    /// 因**延迟线采样率与武装时不同**而整段未武装的快照修订次数
    pub insert_delay_rate_rejects: u64,
    /// ⭐ **乒乓延迟池轨槽容量丢弃数**：本修订里因 [`PDC_SLOTS`] 条轨槽已满而
    pub insert_delay_capacity_drops: u64,
    /// ⭐ **主总线插入链**累计处理过的帧数（任务单 `#173`；0 = 从未处理）。
    pub master_insert_frames: u64,
    /// ⭐ **stage 18 覆盖度见证**：**真的走了分声道渲染**的帧数（累计）。
    pub stereo_track_frames: u64,
    /// ⭐ **stage 20 覆盖度见证**：**处理型总线**插入链累计处理过的帧数（0 ＝ 从未处理）。
    pub bus_insert_frames: u64,
    /// ⭐ **逐件侧链声明数**（期 5）：带 lane 端点（`source_lane` / `dest_lane`
    pub lane_key_edges_declared: u64,
    /// ⭐ **逐件侧链求值数**（期 5）：声明里被 `RoutingPlan::compile_lane_routes`
    pub lane_key_edges_evaluated: u64,
    /// ⭐ **逐件侧链未求值数**（期 5）：声明 − 求值，按修订累计。未求值的边
    pub lane_key_edges_unevaluated: u64,
    /// ⭐ **lane 容量回退数**（期 5）：因组槽（`MAX_LANE_GROUP_SLOTS`）或
    pub lane_group_capacity_drops: u64,
    /// ⭐ **lane 组链多设备丢弃数**（T-FIX-2006378）：lane 组链的统一槽每族只装
    pub insert_lane_multi_device_drops: u64,
    /// ⭐ **SFZ 扼流组跨组回退数**（期 5）：轨的 SFZ 扼流组被 lane 切分跨组
    pub lane_choke_fallbacks: u64,
    /// ⭐ **lane 处理型总线回退数**（期 5）：轨同时是 lane 轨与「链在总线
    pub lane_bus_fallbacks: u64,
    /// ⭐ **lane 组链处理帧数**（期 5）：组通道条真的处理过的帧数（累计，
    pub lane_insert_frames: u64,
    /// **实时侧参数目标表**累计把增益乘过的帧数（[`crate::param`]；0 = 从未乘过）。
    pub param_gain_frames: u64,
    /// **主总线**增益乘子累计乘过的帧数（[`crate::param`] 模块文档 §2.3；0 = 从未乘过）。
    pub param_master_gain_frames: u64,
    /// 因**取值非法**（非有限 / 负数）而被忽略的 `SetParam` 事件数（[`crate::param`] §2）。
    pub param_gain_rejects: u64,
    /// 因**地址未映射**而被忽略的 `SetParam` 事件数（[`crate::param`] §2）。
    pub param_unmapped_events: u64,
    /// 因**参数槽位表已满**而未被接受的 `SetParam` 事件数（累计；正常恒为 0）。
    pub param_capacity_drops: u64,
    /// 因实时侧 PDC 延迟线池**槽位用尽**而未能武装的节点数（累计；正常恒为 0）[ROAD-M2-004]。
    pub pdc_unarmed_nodes: u64,
    /// ⭐ **stage 26**：因**逐边**补偿池槽位用尽而未能武装的**边**数（累计；正常恒为 0）。
    pub pdc_edge_unarmed_edges: u64,
    /// ⭐ **stage 26**：逐边池里因延迟线容量上限被钳掉的补偿帧数（累计；正常恒为 0）。
    pub pdc_edge_clamped_frames: u64,
    /// 因延迟线**容量上限**（[`MAX_PDC_DELAY_FRAMES`]）而被钳掉的补偿帧数
    pub pdc_clamped_frames: u64,
    /// 因实时逐件（lane）PDC 池**槽位用尽**而未能武装的组数（含余量源；累计；正常恒为 0）。
    pub lane_pdc_unarmed_groups: u64,
    /// 因逐件（lane）PDC 单槽容量上限（[`LANE_PDC_MAX_FRAMES`]）而被钳掉的补齐帧数
    /// （累计；正常恒为 0）。
    pub lane_pdc_clamped_frames: u64,
    /// 手动相位对齐第一层：因相位池**槽位用尽**而未能武装的节点数（累计；正常恒为 0）。
    pub phase_unarmed_nodes: u64,
    /// 手动相位对齐第一层：因延迟线**容量上限**（[`MAX_PHASE_DELAY_FRAMES`]）
    pub phase_clamped_frames: u64,
    /// 手动相位对齐第一层：相位池**真的施加过非零延迟或反转**的"节点·量子"次数（累计）。
    pub phase_processed_blocks: u64,
    /// PDC 延迟线**真的施加过非零延迟**的"节点·量子"次数（累计）[ROAD-M2-004]。
    pub pdc_processed_blocks: u64,
    /// **支路对齐基准 `L_max`**（采样点；`PdcPlan::total_latency()` 的读数）。
    pub pdc_alignment_frames: u32,
    /// **引擎输出延迟**（采样点；`PdcPlan::output_latency()` 的读数）。
    pub engine_output_latency_frames: u32,
    /// **音频回调 xrun 次数**（相邻回调间隔超过期望周期的 1.5 倍，
    /// 即真的错过截止期；抖动/时钟漂移内的小幅超期不记，T-FIX-2016817）。
    pub xrun_count: u64,
    /// **音频回调最大时间戳跳跃**（帧；`0` = 从未观测到 xrun）。
    pub max_gap_frames: u64,
    /// **音频回调执行耗时 p50**（纳秒；T-FIX-2012351）。
    pub callback_time_p50_ns: u64,
    /// **音频回调执行耗时 p99**（纳秒；T-FIX-2012351）。口径同上。
    pub callback_time_p99_ns: u64,
    /// **音频回调执行耗时 p99.9**（纳秒；T-FIX-2012351）。口径同上；任务单点名的
    pub callback_time_p999_ns: u64,
    /// **音频回调执行耗时最大值**（纳秒；0 = 尚未观测）。
    pub callback_time_max_ns: u64,
    /// **音频回调超预算次数**（`elapsed > budget` 的回调数；预算未知时不记）。
    pub callback_time_over_budget: u64,
    /// **音频回调超 70% 预算次数**（`elapsed > 70% × budget` 的回调数；预算未知时不记）。
    pub callback_time_over_70pct_budget: u64,
    /// **音频回调耗时已观测样本数**（`process_quantum` 调用次数）。
    pub callback_time_samples: u64,
    /// **最近一次回调的预算**（纳秒 = 本次调用帧数 × 1e9 / 武装采样率；0 = 率未知）。
    pub callback_time_budget_ns: u64,
    /// **节拍器累计触发过的咔哒声次数**（[`crate::metronome`]）。
    pub metronome_clicks: u64,
    /// **鼓机累计触发过的鼓击次数**（[`crate::drums`]；0 = 从没打过鼓）。
    pub drum_hits: u64,
    /// 鼓机器件**自己**累计接收的触发数（各槽之和；0 = 器件从没收到过触发）。
    pub drum_triggers: u64,
    /// 鼓机**声部池**累计的窃取次数（各槽之和；单位：次；0 = 从未窃取）。
    pub drum_voice_steals: u64,
    /// 累计的**闭镲 choke 开镲**次数（各槽之和；单位：次；0 = 从未 choke 过）。
    pub drum_hat_chokes: u64,
    /// 累计的**发声槽位帧**（各槽之和；单位：槽位×帧；0 = 器件从没算出过非零样本）。
    pub drum_sounding_slot_frames: u64,
    /// **鼓机此刻占用着的槽位数**（各槽之和；单位：槽位；0 = 一件鼓都不在响）。
    pub drum_active_slots: u64,
    /// 当前快照下武装的**每秒量子数**（= `sample_rate / DEFAULT_BLOCK_FRAMES`）。
    pub quanta_per_second: Option<f32>,
    /// 走带状态（[`crate::transport`]；**不是**设备流的播放状态）。
    pub transport_state: TransportState,
    /// 走带位置（960 PPQ 整数 tick）。
    pub position_ticks: u64,
    /// 走带位置（帧；与 [`Self::rendered_samples`] 同步）。
    pub position_frames: u64,
    /// 累计应用的走带命令条数（含幂等的重复 `Play`/`Stop`）。
    pub transport_commands: u64,
    /// 累计在**推进状态**下处理过的量子数（停住时不自增）。
    pub transport_quanta: u64,
    /// 因**退役队列满**而被迫把旧快照寄存到读者手里的累计次数
    pub snapshot_stash_events: u64,
    /// 退役队列当前待回收条数的**跨线程镜像**（**量规**：可升可降）。
    pub retire_pending: u64,
    /// 累计真正出队并 `Drop` 的旧快照条数（`= RetireQueue::dropped()`；单调不减，饱和）。
    pub retire_drained: u64,
    /// 累计**非空** `drain` 调用次数（`= RetireQueue::drain_calls()`；结构性判据：
    pub retire_drain_calls: u64,
    /// 累计由写者侧清单 `SnapshotSlot::prune()` 释放的强引用条数（单调不减，饱和）。
    pub retire_pruned: u64,
    /// ⭐ 输入监听交接（T-FIX-2005449）：累计装进运行时的新接收端条数（单调不减，饱和）。
    pub input_monitor_receivers_installed: u64,
    /// ⭐ 输入监听交接（T-FIX-2005449）：累计交回退役通道的旧接收端条数（单调不减，饱和）。
    pub input_monitor_receivers_retired: u64,
    /// ⭐ 输入监听交接（T-FIX-2005449）：交接时从旧接收端排空丢掉的陈旧帧数（单调不减，饱和）。
    pub input_monitor_stale_frames_discarded: u64,
    /// **释放线程归属**：首个执行退役释放的线程是否就是创建退役队列的那个线程
    pub release_thread_is_main: bool,
    /// 在释放归属线程**之外**发生的非空 `drain` 次数（`> 0` = 释放不集中；要求恒为 0）。
    pub foreign_drains: u64,
    /// 实时多核并行子图调度池当前配置的工作线程数（`0` 表示单线程）。
    pub parallel_worker_count: u32,
    /// 实时多核并行子图调度池累计派发的并行波次数。
    pub parallel_waves_dispatched: u64,
    /// SFZ DFD 磁盘流式读取器当前活跃流槽数（未启用时为 `0`）。
    pub dfd_active_slots: u32,
    /// SFZ DFD 磁盘流式读取器累计欠载次数（未启用时为 `0`）。
    pub dfd_underruns: u64,
    /// SFZ DFD 磁盘流式读取器累计从磁盘流式读入的帧数（未启用时为 `0`）。
    pub dfd_frames_streamed: u64,
}

impl EngineStats {
    /// **"追不上"的累计判定**：自进程开始以来，是否至少发生过一次
    #[must_use]
    pub const fn is_snapshot_lagging(&self) -> bool {
        self.snapshot_stash_events > 0
    }

    /// **自上次读取以来**新增的 stash 次数（增量；`previous` 是上一次的 `EngineStats`）。
    #[must_use]
    pub const fn stash_events_since_last_read(&self, previous: &Self) -> u64 {
        self.snapshot_stash_events
            .saturating_sub(previous.snapshot_stash_events)
    }

    /// 采样窗口内的"追不上"判定：`self` 相对 `previous` 新增了至少一次 stash。
    #[must_use]
    pub const fn is_snapshot_lagging_since(&self, previous: &Self) -> bool {
        self.stash_events_since_last_read(previous) > 0
    }

    /// 退役队列是否仍有待回收（背压还在；**量规**，与 [`Self::is_snapshot_lagging`] 不同：
    #[must_use]
    pub const fn has_retire_backlog(&self) -> bool {
        self.retire_pending > 0
    }

    /// **"UI 落后到丢电平帧"的累计判定**：自进程开始以来，是否至少丢弃过一帧
    #[must_use]
    pub const fn is_meter_lagging(&self) -> bool {
        self.meter_dropped_frames > 0
    }

    /// **自上次读取以来**丢弃的电平帧数（增量；饱和减法）。
    #[must_use]
    pub const fn meter_dropped_since_last_read(&self, previous: &Self) -> u64 {
        self.meter_dropped_frames
            .saturating_sub(previous.meter_dropped_frames)
    }

    /// 采样窗口内的"UI 落后"判定：`self` 相对 `previous` 至少新丢了一帧。
    #[must_use]
    pub const fn is_meter_lagging_since(&self, previous: &Self) -> bool {
        self.meter_dropped_since_last_read(previous) > 0
    }
}

/// A/B 盲听的**第二份可渲染版本**（[ARCH-RT-005]）。
pub struct AuditionBranch {
    /// 第二份版本的读者。⚠ 在册化时它**立刻**锚住该槽当时的快照（见
    reader: SnapshotReader,
    /// **第二个合成引擎**（[ARCH-RT-005] 片 2b）。
    synth: Box<SynthEngine>,
    /// 第二分支的**输出缓冲**（构造期预分配固定长度，⛔ 回调内不增长）。
    block: Box<AudioBlock<DEFAULT_BLOCK_FRAMES>>,
    /// 第二引擎已武装到哪个修订号（`None` ＝ 还没武装）。
    armed_revision: Option<u64>,
    /// **等功率淡化表**：`fade[k] = crossfade_gains(k / fade_len)`，长度 `fade_len + 1`。
    fade: Box<[(f32, f32)]>,
    /// 距**切换帧**还剩多少帧（控制路径置入；回调内只减）。
    frames_until_switch: u64,
    /// 本次试听的**绝对切换帧**（来自 [`Transport::audition_switch_frame`]）。
    switch_frame: u64,
    /// 第二分支**真的被渲染过**的块数（[MUST-GATE-001] 的**覆盖度见证**）。
    blocks_read: u64,
}

/// 试听被**拒绝**的原因（[ARCH-RT-005] 片 2b 的**受限版**口径）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditionRefusal {
    /// 主线侧**还没有任何快照** ⇒ 无从保证"共用武装表" ⇒ 拒绝。
    NoMainSnapshot,
    /// **音频配置**不同：采样率 / 块长 / 声道数 / 声相律。
    AudioConfig,
    /// **设备链**不同：轨道集合、每轨混音参数（增益/声相/静音/独奏/器件数）或插入参数。
    DeviceChain,
    /// **自动化目标**不同（宿主投影的定长指纹）。
    AutomationTargets,
    /// **PDC 计划**不同（拓扑序 / 累积延迟 / 补偿延迟）。
    PdcPlan,
}

impl AuditionRefusal {
    /// 稳定短名（用于读数与错误报告；⛔ 不改语义）。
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
}

/// 逐格片段激发的**拒绝原因**（与 [`AuditionRefusal`] 分开：A/B 试听不会
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipLaunchRefusal {
    /// 运行时没有挂第二分支（宿主必须先 attach）。
    NoBranch,
    /// 第二分支正在盲听或已在激发另一格。
    Busy,
    /// 片段结束帧不晚于切换帧（时值为空 / 时值换算后没有帧）。
    EmptySpan,
}

impl ClipLaunchRefusal {
    /// 稳定短名（宿主把它写进如实回执）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoBranch => "no-branch",
            Self::Busy => "busy",
            Self::EmptySpan => "empty-span",
        }
    }
}

/// **自动化目标的定长指纹**（[ARCH-RT-005] 片 2b）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutomationTargets {
    entities: [EntityId; MAX_TRACK_SLOTS],
    counts: [u16; MAX_TRACK_SLOTS],
    len: usize,
}

impl AutomationTargets {
    /// 没有任何自动化目标。
    #[must_use]
    pub fn empty() -> Self {
        Self {
            entities: [EntityId::default(); MAX_TRACK_SLOTS],
            counts: [0; MAX_TRACK_SLOTS],
            len: 0,
        }
    }

    /// 从**已按实体升序去重**的 `(实体, 目标条数)` 序列投影（多余项被截断）。
    #[must_use]
    pub fn from_sorted(pairs: &[(EntityId, u16)]) -> Self {
        let mut out = Self::empty();
        for (entity, count) in pairs.iter().take(MAX_TRACK_SLOTS) {
            out.entities[out.len] = *entity;
            out.counts[out.len] = *count;
            out.len += 1;
        }
        out
    }

    /// 有效项数。
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// 是否为空。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// 两份版本的**拓扑**是否一致；不一致 ⇒ `Some(原因)`（[ARCH-RT-005] 片 2b）。
#[must_use]
pub fn audition_topology_mismatch(
    main: &EngineSnapshot,
    proposal: &EngineSnapshot,
    main_automation: AutomationTargets,
    proposal_automation: AutomationTargets,
) -> Option<AuditionRefusal> {
    if main.sample_rate() != proposal.sample_rate()
        || main.block_frames() != proposal.block_frames()
        || main.channels() != proposal.channels()
        || main.pan_law() != proposal.pan_law()
    {
        return Some(AuditionRefusal::AudioConfig);
    }
    if main.tracks() != proposal.tracks()
        || main.inserts() != proposal.inserts()
        || main.lane_chains() != proposal.lane_chains()
    {
        return Some(AuditionRefusal::DeviceChain);
    }
    if main_automation != proposal_automation {
        return Some(AuditionRefusal::AutomationTargets);
    }
    if main.pdc() != proposal.pdc() {
        return Some(AuditionRefusal::PdcPlan);
    }
    None
}

/// 一次**排队等待量化点**的场景启动（[ARCH-RT-005 族]：⭐ 照 [`AuditionBranch`] 的形状）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PendingSceneLaunch {
    /// 目标场景身份（⭐ 只作读数；引擎不认识场景实体）。
    pub scene_id: Option<yeban_model::EntityId>,
    /// 该场景的 **tempo 覆盖**（BPM）。
    pub tempo_bpm: f64,
    /// 生效的**绝对帧**（由 `switch_frame` 与当前位置在控制路径算好）。
    pub switch_frame: u64,
    /// 距生效帧还剩多少帧（控制路径置入；回调内只减）。
    pub frames_until_switch: u64,
    /// 武装时走带是**停住**的 ⇒ 到点时先起播，再应用 tempo 覆盖。
    pub start_transport: bool,
}

impl PendingSceneLaunch {
    /// 控制路径：按**当前位置**与**生效帧**武装一次启动。
    #[must_use]
    pub fn arm(
        scene_id: Option<yeban_model::EntityId>,
        tempo_bpm: f64,
        switch_frame: u64,
        position_frames: u64,
        start_transport: bool,
    ) -> Self {
        Self {
            scene_id,
            tempo_bpm,
            switch_frame,
            frames_until_switch: switch_frame.saturating_sub(position_frames),
            start_transport,
        }
    }

    /// 本次启动的**绝对生效帧**。
    #[must_use]
    pub const fn switch_frame(&self) -> u64 {
        self.switch_frame
    }

    /// 距生效还有多少帧（`0` ＝ 本块内就该生效）。
    #[must_use]
    pub const fn frames_until_switch(&self) -> u64 {
        self.frames_until_switch
    }

    /// 实时路径：走完 `frames` 帧 ⇒ 若已跨过生效帧就返回 `true`（**恰好一次**）。
    pub const fn advance(&mut self, frames: u64) -> bool {
        self.frames_until_switch = self.frames_until_switch.saturating_sub(frames);
        self.frames_until_switch == 0
    }
}

/// 场景启动的**生效帧** —— 控制面 [`EngineRuntime::queue_scene_launch`] 与事件面
fn scene_launch_switch_frame(
    transport: &Transport,
    quantization: yeban_model::LaunchQuantization,
    time_signature: yeban_model::TimeSignature,
    bar_grid: Option<&yeban_model::BarGrid>,
) -> u64 {
    let position_frames = transport.position_frames();
    match quantization {
        yeban_model::LaunchQuantization::Off => position_frames,
        other => {
            let tick = crate::transport::next_launch_quantization_tick_with_grid(
                transport.position_ticks(),
                other,
                time_signature,
                bar_grid,
            );
            transport.frames_for_tick(tick)
        }
    }
}

/// 武装一次场景启动（`queue_scene_launch` 的**唯一本体**）。
fn arm_scene_launch(
    transport: &Transport,
    pending: &mut Option<PendingSceneLaunch>,
    scene_id: Option<EntityId>,
    tempo_bpm: f64,
    quantization: yeban_model::LaunchQuantization,
    time_signature: yeban_model::TimeSignature,
    bar_grid: Option<&yeban_model::BarGrid>,
) {
    let position_frames = transport.position_frames();
    let switch_frame = scene_launch_switch_frame(transport, quantization, time_signature, bar_grid);
    *pending = Some(PendingSceneLaunch::arm(
        scene_id,
        tempo_bpm,
        switch_frame,
        position_frames,
        !transport.is_playing(),
    ));
}

/// 回编曲的**待生效项**（`HandoffToTimeline` 的武装形态）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingHandoff {
    /// 生效 tick（960 PPQ）。
    pub at_tick: u64,
}

/// 回编曲武装/立即应用的**唯一本体**（控制面方法与实时侧事件出队共用）。
fn arm_or_apply_handoff(
    transport: &Transport,
    pending_handoff: &mut Option<PendingHandoff>,
    active_scene_id: &mut Option<yeban_model::EntityId>,
    handoffs_applied: &mut u64,
    at_tick: u64,
) {
    if active_scene_id.is_none() {
        *pending_handoff = None;
        return;
    }
    if !transport.is_playing() || at_tick <= transport.position_ticks() {
        *active_scene_id = None;
        *handoffs_applied = handoffs_applied.saturating_add(1);
        *pending_handoff = None;
    } else {
        *pending_handoff = Some(PendingHandoff { at_tick });
    }
}

impl AuditionBranch {
    /// 控制路径：按采样率**预计算等功率淡化表**，并记下本次的**切换帧**。
    pub fn prepare(&mut self, sample_rate: u32, switch_frame: u64, position_frames: u64) {
        let len = crate::mixer::crossfade_len_frames(sample_rate as f32).max(1);
        if self.fade.len() != len + 1 {
            self.fade = (0..=len)
                .map(|index| crate::mixer::crossfade_gains(index as f32 / len as f32))
                .collect();
        }
        self.switch_frame = switch_frame;
        self.frames_until_switch = switch_frame.saturating_sub(position_frames);
    }

    /// 本次试听的**绝对切换帧**（`0` ＝ 还没开始过）。
    #[must_use]
    pub const fn switch_frame(&self) -> u64 {
        self.switch_frame
    }

    /// 已存下的切换倒计时（帧）。
    #[must_use]
    pub const fn frames_until_switch(&self) -> u64 {
        self.frames_until_switch
    }

    /// 第二分支真的被渲染过的块数（空闲时必须是 `0`）。
    #[must_use]
    pub const fn blocks_read(&self) -> u64 {
        self.blocks_read
    }

    /// 淡化表（`fade[k] = crossfade_gains(k / fade_len)`）；空 ＝ 还没 prepare。
    #[must_use]
    pub fn fade_table(&self) -> &[(f32, f32)] {
        &self.fade
    }

    /// 在册化第二份版本。
    #[must_use]
    pub fn attach(slot: &Arc<SnapshotSlot>, retire: RetireProducer) -> Self {
        Self {
            reader: SnapshotReader::attach(slot, retire),
            synth: Box::new(SynthEngine::new(48_000)),
            block: Box::new(AudioBlock::new()),
            armed_revision: None,
            fade: Box::default(),
            frames_until_switch: 0,
            switch_frame: 0,
            blocks_read: 0,
        }
    }

    /// 本分支当前持有的快照**修订号**（`None` ＝ 还没锚到过快照）。
    #[must_use]
    pub fn held_revision(&self) -> Option<u64> {
        self.reader.held().map(|snapshot| snapshot.revision())
    }
}

/// **等功率混合**：`out = out·g_out + other·g_in`，逐样本（[ARCH-RT-005] 片 2c）。
fn blend_equal_power(
    out: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    other: &AudioBlock<DEFAULT_BLOCK_FRAMES>,
    frames: usize,
    frames_until_switch: u64,
    fade: &[(f32, f32)],
) {
    if fade.is_empty() {
        return;
    }
    let last = fade.len() - 1;
    let frames = frames.min(out.frames()).min(other.frames());
    let other_left = other.left();
    let other_right = other.right();
    let (out_left, out_right) = out.stereo_mut();
    for index in 0..frames {
        let offset = (index as u64).saturating_sub(frames_until_switch);
        #[allow(clippy::cast_possible_truncation)]
        let table_index = (offset as usize).min(last);
        let (gain_out, gain_in) = fade[table_index];
        out_left[index] = out_left[index] * gain_out + other_left[index] * gain_in;
        out_right[index] = out_right[index] * gain_out + other_right[index] * gain_in;
    }
}

/// 本快照的插入器件**武装顺序**：全部轨道按键序，**主总线收尾**（任务单 `#173`）。
fn master_last(
    current: &EngineSnapshot,
) -> impl Iterator<Item = (&EntityId, &crate::insert::InsertParams)> {
    let master = current.master();
    current
        .inserts()
        .iter()
        .filter(move |(id, _)| **id != master)
        .chain(current.inserts().get_key_value(&master))
}

/// 在 `master_last` 顺序的槽表里以 O(log N) 零分配定位 `track` 的连续槽区间。
/// 表尾可能有一段 `master` 槽（其 ID 未必大于前面），其余前缀按 `EntityId` 升序排列。
#[inline]
fn track_multiband_gr_db(
    armed: &[(EntityId, bool)],
    pool: &[MultibandComp],
    track: EntityId,
) -> [f32; 3] {
    for (idx, &(id, is_armed)) in armed.iter().enumerate() {
        if is_armed && id == track {
            return pool[idx].band_gain_reduction_db();
        }
    }
    [0.0; 3]
}

fn track_slot_range<T>(slice: &[(EntityId, T)], track: EntityId) -> core::ops::Range<usize> {
    let len = slice.len();
    if len == 0 {
        return 0..0;
    }
    let tail_id = slice[len - 1].0;
    let mut split = len - 1;
    while split > 0 && slice[split - 1].0 == tail_id {
        split -= 1;
    }
    if track == tail_id {
        return split..len;
    }
    let prefix = &slice[..split];
    let lo = prefix.partition_point(|(id, _)| *id < track);
    let mut hi = lo;
    while hi < split && prefix[hi].0 == track {
        hi += 1;
    }
    lo..hi
}

/// `node` 在本快照里**有没有已武装的插入器件**（通道条／混响／卷积混响任一）。
fn has_armed_insert_devices(share: &BranchShare<'_>, node: &EntityId) -> bool {
    let track = *node;
    let strips = &share.armed_strips[..*share.armed_insert_slots];
    let reverbs = &share.armed_reverbs[..*share.armed_reverb_slots];
    let convs = &share.armed_convs[..*share.armed_conv_slots];
    let tapes = &share.armed_tapes[..*share.armed_tape_slots];
    let clippers = &share.armed_clippers[..*share.armed_clipper_slots];
    let amp_cabs = &share.armed_amp_cabs[..*share.armed_amp_cab_slots];
    let multibands = &share.armed_multibands[..*share.armed_multiband_slots];
    let deessers = &share.armed_deessers[..*share.armed_deesser_slots];
    let vocal_riders = &share.armed_vocal_riders[..*share.armed_vocal_rider_slots];
    let vocal_shifters = &share.armed_vocal_shifters[..*share.armed_vocal_shifter_slots];
    let delays = &share.armed_delays[..*share.armed_delay_slots];
    let limiters = &share.armed_limiters[..*share.armed_limiter_slots];
    let transients = &share.armed_transients[..*share.armed_transient_slots];
    let crushers = &share.armed_crushers[..*share.armed_crusher_slots];
    let combs = &share.armed_combs[..*share.armed_comb_slots];
    let noises = &share.armed_noises[..*share.armed_noise_slots];
    strips[track_slot_range(strips, track)]
        .iter()
        .any(|(_, strip)| strip.is_some())
        || reverbs[track_slot_range(reverbs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || convs[track_slot_range(convs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || tapes[track_slot_range(tapes, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || clippers[track_slot_range(clippers, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || amp_cabs[track_slot_range(amp_cabs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || multibands[track_slot_range(multibands, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || deessers[track_slot_range(deessers, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || vocal_riders[track_slot_range(vocal_riders, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || vocal_shifters[track_slot_range(vocal_shifters, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || delays[track_slot_range(delays, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || limiters[track_slot_range(limiters, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || transients[track_slot_range(transients, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || crushers[track_slot_range(crushers, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || combs[track_slot_range(combs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || noises[track_slot_range(noises, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || share
            .external_effects
            .iter()
            .any(|slot| slot.track() == track && !slot.is_bypassed())
}

/// 判断 `node` 的已武装插入器件是否**仅包含**无侧链键的 `ChannelStrip`（可安全纳入多核波次并行）。
fn is_strip_only_insert(share: &BranchShare<'_>, node: &EntityId) -> bool {
    let track = *node;
    let strips = &share.armed_strips[..*share.armed_insert_slots];
    let has_strip = strips[track_slot_range(strips, track)]
        .iter()
        .any(|(_, strip)| strip.is_some());
    if !has_strip {
        return false;
    }
    let sample_delays = &share.armed_sample_delays[..*share.armed_sample_delay_slots];
    let modulations = &share.armed_modulations[..*share.armed_modulation_slots];
    let reverbs = &share.armed_reverbs[..*share.armed_reverb_slots];
    let convs = &share.armed_convs[..*share.armed_conv_slots];
    let tapes = &share.armed_tapes[..*share.armed_tape_slots];
    let clippers = &share.armed_clippers[..*share.armed_clipper_slots];
    let amp_cabs = &share.armed_amp_cabs[..*share.armed_amp_cab_slots];
    let multibands = &share.armed_multibands[..*share.armed_multiband_slots];
    let deessers = &share.armed_deessers[..*share.armed_deesser_slots];
    let vocal_riders = &share.armed_vocal_riders[..*share.armed_vocal_rider_slots];
    let vocal_shifters = &share.armed_vocal_shifters[..*share.armed_vocal_shifter_slots];
    let delays = &share.armed_delays[..*share.armed_delay_slots];
    let limiters = &share.armed_limiters[..*share.armed_limiter_slots];
    let transients = &share.armed_transients[..*share.armed_transient_slots];
    let crushers = &share.armed_crushers[..*share.armed_crusher_slots];
    let combs = &share.armed_combs[..*share.armed_comb_slots];
    let noises = &share.armed_noises[..*share.armed_noise_slots];
    !(sample_delays[track_slot_range(sample_delays, track)]
        .iter()
        .any(|(_, armed)| *armed)
        || modulations[track_slot_range(modulations, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || reverbs[track_slot_range(reverbs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || convs[track_slot_range(convs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || tapes[track_slot_range(tapes, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || clippers[track_slot_range(clippers, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || amp_cabs[track_slot_range(amp_cabs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || multibands[track_slot_range(multibands, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || deessers[track_slot_range(deessers, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || vocal_riders[track_slot_range(vocal_riders, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || vocal_shifters[track_slot_range(vocal_shifters, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || delays[track_slot_range(delays, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || limiters[track_slot_range(limiters, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || transients[track_slot_range(transients, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || crushers[track_slot_range(crushers, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || combs[track_slot_range(combs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || noises[track_slot_range(noises, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || share
            .external_effects
            .iter()
            .any(|slot| slot.track() == track && !slot.is_bypassed()))
}

/// **一条出边**有没有收到过被接受的发送量目标（任务单 `#261`）。
fn send_armed(share: &BranchShare<'_>, route: &RouteTarget) -> bool {
    route
        .edge()
        .and_then(|edge| {
            share.armed_sends[..*share.armed_send_slots]
                .iter()
                .position(|(id, _)| *id == edge)
        })
        .is_some_and(|index| share.armed_send_armed[index])
}

/// **一条分支的共享混音状态**（[ARCH-RT-005] 片 2a 的借用视图）。
fn edges_share_one_shift(
    edge_pdc: &crate::graph::EdgeBank,
    node: &EntityId,
    routes: &[RouteTarget],
) -> bool {
    let mut seen: Option<usize> = None;
    for route in routes {
        let shift = edge_pdc.delay_of(node, &route.destination()).unwrap_or(0);
        match seen {
            None => seen = Some(shift),
            Some(first) if first != shift => return false,
            Some(_) => {}
        }
    }
    true
}

/// 实时逐件并行 PDC 延迟池槽位上限（预分配于构造期，实时回调零堆分配；ADR-0078 D5）。
const LANE_PDC_SLOTS: usize = 64;
/// 实时逐件并行 PDC 单槽最大延迟帧数（覆盖 2x/4x/8x 过采样磁带/削波/限制器组合）。
const LANE_PDC_MAX_FRAMES: usize = 2048;

#[derive(Clone)]
struct LanePdcSlot {
    key: Option<(EntityId, Option<u8>)>,
    delay_frames: usize,
    write: usize,
    left: [f32; LANE_PDC_MAX_FRAMES],
    right: [f32; LANE_PDC_MAX_FRAMES],
}

impl LanePdcSlot {
    fn empty() -> Self {
        Self {
            key: None,
            delay_frames: 0,
            write: 0,
            left: [0.0; LANE_PDC_MAX_FRAMES],
            right: [0.0; LANE_PDC_MAX_FRAMES],
        }
    }

    fn reset(&mut self) {
        self.write = 0;
        self.left.fill(0.0);
        self.right.fill(0.0);
    }
}

/// ⭐ 实时逐件（lane）并行延迟对齐池（ADR-0078 D5）：
/// 将同一条鼓轨内较短的 lane 组与余量源补齐至 `max_lane_latency` 帧，与离线 `LaneSplitSource` 同构。
struct LanePdcBank {
    slots: Box<[LanePdcSlot]>,
    active_len: usize,
}

impl LanePdcBank {
    fn preallocated() -> Self {
        let mut slots = Vec::with_capacity(LANE_PDC_SLOTS);
        for _ in 0..LANE_PDC_SLOTS {
            slots.push(LanePdcSlot::empty());
        }
        Self {
            slots: slots.into_boxed_slice(),
            active_len: 0,
        }
    }

    fn rearm_from_snapshot(&mut self, current: &EngineSnapshot) -> RearmShortfall {
        let pads = current
            .lane_chains()
            .iter()
            .flat_map(|(&track_id, groups)| {
                let max_lat = groups.iter().map(|g| g.latency_frames()).max().unwrap_or(0);
                let group_pads = groups.iter().filter_map(move |group| {
                    let first_key = *group.keys().first()?;
                    let pad = max_lat.saturating_sub(group.latency_frames()) as usize;
                    (pad > 0).then_some((track_id, Some(first_key), pad))
                });
                let remainder = (max_lat > 0).then_some((track_id, None, max_lat as usize));
                group_pads.chain(remainder)
            });
        self.rearm_pads(pads)
    }

    /// 按 `(轨, lane 键, 期望补齐帧数)` 顺序武装槽位，返回未能精确兑现的量
    /// （与节点/逐边池同口径：槽位用尽记未武装且不再记钳制，武装后超容量记钳制帧数）。
    fn rearm_pads(
        &mut self,
        pads: impl Iterator<Item = (EntityId, Option<u8>, usize)>,
    ) -> RearmShortfall {
        let mut shortfall = RearmShortfall::default();
        let mut count = 0usize;
        for (track_id, lane_key, wanted) in pads {
            if count >= LANE_PDC_SLOTS {
                shortfall.unarmed_nodes += 1;
                continue;
            }
            let pad = wanted.min(LANE_PDC_MAX_FRAMES);
            if pad != wanted {
                shortfall.clamped_frames += (wanted - pad) as u64;
            }
            let target_key = Some((track_id, lane_key));
            let slot = &mut self.slots[count];
            if slot.key != target_key || slot.delay_frames != pad {
                slot.key = target_key;
                slot.delay_frames = pad;
                slot.reset();
            }
            count += 1;
        }
        for slot in &mut self.slots[count..self.active_len.max(count)] {
            slot.key = None;
            slot.delay_frames = 0;
        }
        self.active_len = count;
        shortfall
    }

    fn apply_pair(
        &mut self,
        track: EntityId,
        lane_key: Option<u8>,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let target = Some((track, lane_key));
        let Some(slot) = self.slots[..self.active_len]
            .iter_mut()
            .find(|s| s.key == target && s.delay_frames > 0)
        else {
            return;
        };
        let delay = slot.delay_frames;
        let frames = left.len().min(right.len());
        for frame in 0..frames {
            let in_l = left[frame];
            let in_r = right[frame];
            left[frame] = slot.left[slot.write];
            right[frame] = slot.right[slot.write];
            slot.left[slot.write] = in_l;
            slot.right[slot.write] = in_r;
            slot.write += 1;
            if slot.write == delay {
                slot.write = 0;
            }
        }
    }
}

struct BranchShare<'a> {
    pdc: &'a mut CompensationBank,
    /// ⭐ **stage 26**：**逐边**补偿延迟池（键是 `(源, 目的)`）。
    edge_pdc: &'a mut EdgeBank,
    lane_pdc: &'a mut LanePdcBank,
    /// 手动相位对齐第一层：逐轨延时＋极性反转池（与 `pdc` 同款借用视图）。
    phase_bank: &'a mut PhaseBank,
    params: &'a mut ParamTable,
    /// ⭐ **只读**的 MIDI CC 会话运行态（任务单 `#107`）。
    control_change: &'a TrackControlChangeBank,
    /// ⭐ T-FIX-2005304：CLAP 外置效果器槽（只读；实时插入链末尾调用）。
    external_effects: &'a [std::sync::Arc<crate::external::ExternalEffectSlot>],
    bank: &'a mut MeterBank<SCRATCH_METERS>,
    armed_strips: &'a mut [(EntityId, Option<ChannelStrip>)],
    armed_insert_slots: &'a mut usize,
    reverb_pool: &'a mut [Reverb],
    armed_reverbs: &'a mut [(EntityId, bool)],
    armed_reverb_slots: &'a mut usize,
    reverb_scratch: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]; 2],
    /// 采样延迟池（手动相位对齐第一层；与 `reverb_pool` 同款借用视图）。
    sample_delay_pool: &'a mut [SampleDelay],
    armed_sample_delays: &'a mut [(EntityId, bool)],
    armed_sample_delay_slots: &'a mut usize,
    /// 采样延迟级累计处理帧数（与 `insert_reverb_frames` 同款计数器借用）。
    insert_sample_delay_frames: &'a mut u64,
    conv_pool: &'a mut Box<[ConvolutionReverb]>,
    armed_convs: &'a mut [(EntityId, bool)],
    armed_conv_slots: &'a mut usize,
    conv_scratch: &'a mut [f32; 2 * DEFAULT_BLOCK_FRAMES],
    /// 磁带饱和池（与 `reverb_pool` 同款借用视图；器件的延迟线是固定内联数组）。
    tape_pool: &'a mut [TapeSaturation],
    armed_tapes: &'a mut [(EntityId, bool)],
    armed_tape_slots: &'a mut usize,
    clipper_pool: &'a mut [Clipper],
    armed_clippers: &'a mut [(EntityId, bool)],
    armed_clipper_slots: &'a mut usize,
    amp_cab_pool: &'a mut [AmpCab],
    armed_amp_cabs: &'a mut [(EntityId, bool)],
    armed_amp_cab_slots: &'a mut usize,
    multiband_pool: &'a mut [MultibandComp],
    armed_multibands: &'a mut [(EntityId, bool)],
    armed_multiband_slots: &'a mut usize,
    deesser_pool: &'a mut [DeEsser],
    armed_deessers: &'a mut [(EntityId, bool)],
    armed_deesser_slots: &'a mut usize,
    vocal_rider_pool: &'a mut [VocalRider],
    armed_vocal_riders: &'a mut [(EntityId, bool)],
    armed_vocal_rider_slots: &'a mut usize,
    vocal_shifter_pool: &'a mut [VocalShifter],
    armed_vocal_shifters: &'a mut [(EntityId, bool)],
    armed_vocal_shifter_slots: &'a mut usize,
    gate_pool: &'a mut [NoiseGate],
    armed_gates: &'a mut [(EntityId, bool)],
    armed_gate_slots: &'a mut usize,
    limiter_pool: &'a mut [InsertLimiter],
    armed_limiters: &'a mut [(EntityId, bool)],
    armed_limiter_slots: &'a mut usize,
    transient_pool: &'a mut [TransientShaper],
    armed_transients: &'a mut [(EntityId, bool)],
    armed_transient_slots: &'a mut usize,
    armed_transient_params: &'a mut [TransientParams],
    crusher_pool: &'a mut [BitCrusher],
    armed_crushers: &'a mut [(EntityId, bool)],
    armed_crusher_slots: &'a mut usize,
    armed_crusher_params: &'a mut [CrushParams],
    comb_pool: &'a mut [[CombFilter; 2]],
    armed_combs: &'a mut [(EntityId, bool)],
    armed_comb_slots: &'a mut usize,
    armed_comb_params: &'a mut [CombParams],
    noise_pool: &'a mut [NoiseSource],
    armed_noises: &'a mut [(EntityId, bool)],
    armed_noise_slots: &'a mut usize,
    armed_noise_params: &'a mut [NoiseParams],
    insert_sample_rate: f32,
    /// 磁带饱和的**单声道取中值**暂存：`[左, 右]` 各一个量子长度（与 `reverb_scratch` 同款）。
    tape_io: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]; 2],
    /// 磁带饱和的过采样工作缓冲：`2 × 量子长度`（器件接口要求，见 `TapeSaturation::process`）。
    tape_upsampled: &'a mut [f32; 2 * DEFAULT_BLOCK_FRAMES],
    /// 磁带饱和的过采样划痕缓冲：`OS_TAPS − 1 + 2 × 量子长度`（同上）。
    tape_scratch: &'a mut [f32; OS_TAPS - 1 + 2 * DEFAULT_BLOCK_FRAMES],
    /// 乒乓延迟池（与 `reverb_pool` 同款借用视图；延迟线在构造期按初始快照采样率分配）。
    delay_pool: &'a mut [Delay],
    armed_delays: &'a mut [(EntityId, bool)],
    armed_delay_slots: &'a mut usize,
    /// 各槽位武装进去的延迟参数（`Delay` 没有 `set_params`／`params()`，
    armed_delay_params: &'a mut [DelayParams],
    /// 调制效果池（合唱 / 镶边 / 颤音；与 `delay_pool` 同款借用视图）。
    modulation_pool: &'a mut [Modulation],
    armed_modulations: &'a mut [(EntityId, bool)],
    armed_modulation_slots: &'a mut usize,
    /// 乒乓延迟的**单声道取中值**暂存：`[左, 右]` 各一个量子长度（与 `reverb_scratch` 同款）。
    delay_scratch: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]; 2],
    armed_pan_l: &'a mut [ParamSmoother],
    armed_pan_r: &'a mut [ParamSmoother],
    armed_pan_slots: &'a mut usize,
    armed_pan_armed: &'a mut [bool],
    /// ⭐ **逐边发送量武装表**（任务单 `#261`）：`(边身份, 静态线性边增益)`。
    armed_sends: &'a [(EntityId, f32)],
    armed_send_slots: &'a usize,
    /// 逐边的**绝对增益**平滑器（与 `armed_sends` 同下标）。
    armed_send_gain: &'a mut [ParamSmoother; SEND_SLOTS],
    armed_send_armed: &'a [bool; SEND_SLOTS],
    /// 本量子起点的平滑器副本（第二处施加时重放同一条曲线；见字段文档）。
    armed_send_replay: &'a mut [ParamSmoother; SEND_SLOTS],
    /// 本量子已经推进过的槽位（每个平滑器每量子只推进一次）。
    send_advanced: &'a mut [bool; SEND_SLOTS],
    send_automation_frames: &'a mut u64,
    track_scratch: &'a mut [f32; DEFAULT_BLOCK_FRAMES],
    /// ⭐ stage 4：右声道暂存（见 `EngineRuntime::track_scratch_r` 的文档）。
    track_scratch_r: &'a mut [f32; DEFAULT_BLOCK_FRAMES],
    /// 实时多核并行子图调度池（预分配工作线程，运行期零分配）。
    rt_pool: &'a crate::rt_pool::RtSubgraphPool,
    /// 多核并行轨道渲染的左声道预分配暂存池（每项对应单条独立轨道）。
    parallel_scratch_l: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]],
    /// 多核并行轨道渲染的右声道预分配暂存池。
    parallel_scratch_r: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]],
    /// ⭐ **总线暂存池**（任务单 `#154`）：非 master 节点的立体声累积缓冲。
    routing_buses: &'a mut [AudioBlock<DEFAULT_BLOCK_FRAMES>],
    /// ⭐ **节点自有内容暂存池**（逐边 PDC 残余两形状修复；借用视图，见
    node_stash: &'a mut [AudioBlock<DEFAULT_BLOCK_FRAMES>],
    /// ⭐ **侧链键抽头池**（v1）：`[源槽位][帧]` 的单声道抽头，槽位 =
    key_taps: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]],
    /// [`BranchShare::key_taps`] 的右声道（⭐ T-FIX-2006223：抽头池改为立体声，
    key_taps_r: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]],
    /// 本量子各抽头槽位是否已写满（`render_branch` 起点清零）。
    key_tap_filled: &'a mut [bool],
    /// ⭐ **lane 组链武装表**（逐件处理，期 5）：统一槽位，身份 `(轨, 组首键)`
    armed_lane_strips: &'a mut [(EntityId, u8, Option<ChannelStrip>)],
    /// 本快照武装的 lane 组链条数（前 `n` 项有效）。
    armed_lane_slots: &'a mut usize,
    /// lane 混响池（统一槽位同下标）。
    lane_reverb_pool: &'a mut [Reverb],
    /// 各统一槽位的 lane 混响是否武装。
    armed_lane_reverbs: &'a mut [bool],
    /// lane 采样延迟池（统一槽位同下标）。
    lane_sample_delay_pool: &'a mut [SampleDelay],
    /// 各统一槽位的 lane 采样延迟是否武装。
    armed_lane_sample_delays: &'a mut [bool],
    /// lane 卷积池（统一槽位同下标）。
    lane_conv_pool: &'a mut Box<[ConvolutionReverb]>,
    /// 各统一槽位的 lane 卷积是否武装。
    armed_lane_convs: &'a mut [bool],
    /// lane 磁带饱和池（统一槽位同下标）。
    lane_tape_pool: &'a mut [TapeSaturation],
    /// 各统一槽位的 lane 磁带饱和是否武装。
    armed_lane_tapes: &'a mut [bool],
    /// lane 乒乓延迟池（统一槽位同下标）。
    lane_delay_pool: &'a mut [Delay],
    /// 各统一槽位的 lane 乒乓延迟是否武装。
    armed_lane_delays: &'a mut [bool],
    /// 各统一槽位武装进去的 lane 延迟参数（与 `armed_delay_params` 同一条理由）。
    armed_lane_delay_params: &'a mut [DelayParams],
    /// lane 调制效果池（合唱/镶边/颤音；统一槽位同下标）。
    lane_modulation_pool: &'a mut [Modulation],
    /// 各统一槽位的 lane 调制效果是否武装。
    armed_lane_modulations: &'a mut [bool],
    /// lane 软削波池（统一槽位同下标）。
    lane_clipper_pool: &'a mut [Clipper],
    /// 各统一槽位的 lane 软削波是否武装。
    armed_lane_clippers: &'a mut [bool],
    lane_amp_cab_pool: &'a mut [AmpCab],
    armed_lane_amp_cabs: &'a mut [bool],
    lane_multiband_pool: &'a mut [MultibandComp],
    armed_lane_multibands: &'a mut [bool],
    lane_deesser_pool: &'a mut [DeEsser],
    armed_lane_deessers: &'a mut [bool],
    lane_vocal_rider_pool: &'a mut [VocalRider],
    armed_lane_vocal_riders: &'a mut [bool],
    lane_vocal_shifter_pool: &'a mut [VocalShifter],
    armed_lane_vocal_shifters: &'a mut [bool],
    /// lane 噪声门池（统一槽位同下标）。
    lane_gate_pool: &'a mut [NoiseGate],
    /// 各统一槽位的 lane 噪声门是否武装。
    armed_lane_gates: &'a mut [bool],
    armed_track_stage_orders: &'a mut [(EntityId, StageOrderSlot)],
    armed_track_stage_order_slots: &'a mut usize,
    armed_lane_stage_orders: &'a mut [StageOrderSlot],
    /// lane 砖墙限制器池（统一槽位同下标）。
    lane_limiter_pool: &'a mut [InsertLimiter],
    /// 各统一槽位的 lane 限制器是否武装。
    armed_lane_limiters: &'a mut [bool],
    /// lane 瞬态整形池（统一槽位同下标）。
    lane_transient_pool: &'a mut [TransientShaper],
    /// 各统一槽位的 lane 瞬态整形是否武装。
    armed_lane_transients: &'a mut [bool],
    /// 各统一槽位的 lane 瞬态整形参数。
    armed_lane_transient_params: &'a mut [TransientParams],
    /// lane 位压碎池（统一槽位同下标）。
    lane_crusher_pool: &'a mut [BitCrusher],
    /// 各统一槽位的 lane 位压碎是否武装。
    armed_lane_crushers: &'a mut [bool],
    /// 各统一槽位的 lane 位压碎参数。
    armed_lane_crusher_params: &'a mut [CrushParams],
    /// lane 梳状滤波器池（统一槽位同下标，立体声 `[L, R]`）。
    lane_comb_pool: &'a mut [[CombFilter; 2]],
    /// 各统一槽位的 lane 梳状滤波器是否武装。
    armed_lane_combs: &'a mut [bool],
    /// 各统一槽位的 lane 梳状滤波器参数。
    armed_lane_comb_params: &'a mut [CombParams],
    /// lane 噪声发生器池（统一槽位同下标）。
    lane_noise_pool: &'a mut [NoiseSource],
    /// 各统一槽位的 lane 噪声发生器是否武装。
    armed_lane_noises: &'a mut [bool],
    /// 各统一槽位的 lane 噪声发生器参数。
    armed_lane_noise_params: &'a mut [NoiseParams],
    /// ⭐ 本快照**整轨 lane 化生效**的轨（武装期算好；只读借用）。
    lane_active_tracks: &'a [EntityId],
    /// lane 组渲染暂存（左/右，逐组复用）。
    lane_scratch: &'a mut [f32; DEFAULT_BLOCK_FRAMES],
    /// [`BranchShare::lane_scratch`] 的右声道。
    lane_scratch_r: &'a mut [f32; DEFAULT_BLOCK_FRAMES],
    /// ⭐ **lane 键抽头池**（期 5）：`[槽位][帧]` 左右各一份（组渲染是立体声对）。
    lane_key_taps_l: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]],
    /// [`BranchShare::lane_key_taps_l`] 的右声道。
    lane_key_taps_r: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]],
    /// 本量子各 lane 抽头槽位是否已写满（`render_branch` 起点清零）。
    lane_key_tap_filled: &'a mut [bool],
    /// lane 组链累计处理帧数（与 `EngineStats::lane_insert_frames` 同源）。
    lane_insert_frames: &'a mut u64,
    scratch_meters: &'a mut [MeterFrame; SCRATCH_METERS],
    insert_gain_reductions: &'a mut u64,
    insert_max_reduction_db: &'a mut f32,
    insert_current_reduction_db: &'a mut f32,
    insert_detector_level_db: &'a mut Option<f32>,
    insert_strip_frames: &'a mut u64,
    insert_reverb_frames: &'a mut u64,
    insert_convolution_frames: &'a mut u64,
    insert_tape_frames: &'a mut u64,
    insert_delay_frames: &'a mut u64,
    /// ⭐ **主总线插入链**累计处理过的帧数（任务单 `#173`；0 = 从未处理）。
    master_insert_frames: &'a mut u64,
    pan_automation_frames: &'a mut u64,
    /// ⭐ stage 18：本量子**真的走了分声道渲染**的帧数（跨轨累加）。
    stereo_track_frames: &'a mut u64,
    /// ⭐ stage 20：处理型总线插入链累计处理过的帧数。
    bus_insert_frames: &'a mut u64,
    meter_capacity_drops: &'a mut u64,
    pan_gains: &'a [(EntityId, f32, f32)],
}

/// 把 `share.track_scratch[..frames]` 里的**单声道**缓冲送过本轨已武装的插入链：
fn process_insert_chain(
    share: &mut BranchShare<'_>,
    track: EntityId,
    frames: usize,
    current_db: &mut f32,
    detector_db: &mut f32,
    key_slot: Option<usize>,
    stereo: bool,
) -> bool {
    let frames = frames.min(DEFAULT_BLOCK_FRAMES);
    let mut seen = false;

    let (stage_order, stage_len) = {
        let range = track_slot_range(
            &share.armed_track_stage_orders[..*share.armed_track_stage_order_slots],
            track,
        );
        if !range.is_empty() {
            share.armed_track_stage_orders[range.start].1
        } else if *share.armed_track_stage_order_slots >= PDC_SLOTS {
            (CANONICAL_INSERT_STAGES, CANONICAL_INSERT_STAGES.len() as u8)
        } else {
            (CANONICAL_INSERT_STAGES, 0)
        }
    };
    for &stage in &stage_order[..usize::from(stage_len).min(stage_order.len())] {
        match stage {
            InsertStage::SampleDelay => {
                for index in track_slot_range(
                    &share.armed_sample_delays[..*share.armed_sample_delay_slots],
                    track,
                ) {
                    if !share.armed_sample_delays[index].1 {
                        continue;
                    }
                    let device = &mut share.sample_delay_pool[index];
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        device.process_pair(left, right);
                    } else {
                        device.process_mono(&mut share.track_scratch[..frames]);
                    }
                    *share.insert_sample_delay_frames =
                        share.insert_sample_delay_frames.wrapping_add(frames as u64);
                }
            }
            InsertStage::Noise => {
                for index in
                    track_slot_range(&share.armed_noises[..*share.armed_noise_slots], track)
                {
                    if !share.armed_noises[index].1 {
                        continue;
                    }
                    let params = share.armed_noise_params[index];
                    if params.is_identity() {
                        continue;
                    }
                    let noise = &mut share.noise_pool[index];
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        noise.process_in_place(left, right, params, share.insert_sample_rate);
                    } else {
                        share.reverb_scratch[0][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        share.reverb_scratch[1][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.reverb_scratch.split_at_mut(1);
                        noise.process_in_place(
                            &mut left[0][..frames],
                            &mut right[0][..frames],
                            params,
                            share.insert_sample_rate,
                        );
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.reverb_scratch[0][frame]
                                + share.reverb_scratch[1][frame])
                                * 0.5;
                        }
                    }
                }
            }
            InsertStage::Strip => {
                for index in
                    track_slot_range(&share.armed_strips[..*share.armed_insert_slots], track)
                {
                    let (_, Some(strip)) = &mut share.armed_strips[index] else {
                        continue;
                    };
                    let before_reductions = strip.gain_reduction_count();
                    let before_frames = strip.processed_frames();
                    let key_pair =
                        key_slot
                            .filter(|&slot| share.key_tap_filled[slot])
                            .map(|slot| {
                                (
                                    &share.key_taps[slot][..frames],
                                    &share.key_taps_r[slot][..frames],
                                )
                            });
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        if let Some((key, key_r)) = key_pair {
                            strip.process_stereo_with_key(left, right, key, key_r);
                        } else {
                            strip.process_stereo(left, right);
                        }
                    } else if let Some((key, _)) = key_pair {
                        strip.process_mono_with_key(&mut share.track_scratch[..frames], key);
                    } else {
                        strip.process_mono(&mut share.track_scratch[..frames]);
                    }
                    let reduced = strip
                        .gain_reduction_count()
                        .saturating_sub(before_reductions);
                    *share.insert_gain_reductions =
                        share.insert_gain_reductions.wrapping_add(reduced);
                    let processed = strip.processed_frames().saturating_sub(before_frames);
                    *share.insert_strip_frames = share.insert_strip_frames.wrapping_add(processed);
                    let reduction_db = strip.max_gain_reduction_db();
                    if reduction_db > *share.insert_max_reduction_db {
                        *share.insert_max_reduction_db = reduction_db;
                    }
                    let measured_current_db = strip.current_gain_reduction_db();
                    if measured_current_db > *current_db {
                        *current_db = measured_current_db;
                    }
                    let measured_detector_db = strip.detector_level_db();
                    if measured_detector_db > *detector_db {
                        *detector_db = measured_detector_db;
                    }
                    seen = true;
                }
            }
            InsertStage::Modulation => {
                for index in track_slot_range(
                    &share.armed_modulations[..*share.armed_modulation_slots],
                    track,
                ) {
                    if !share.armed_modulations[index].1 {
                        continue;
                    }
                    let device = &mut share.modulation_pool[index];
                    if !device.is_active() {
                        continue;
                    }
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        device.process_stereo(left, right);
                    } else {
                        device.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::Transient => {
                for index in track_slot_range(
                    &share.armed_transients[..*share.armed_transient_slots],
                    track,
                ) {
                    if !share.armed_transients[index].1 {
                        continue;
                    }
                    let params = share.armed_transient_params[index];
                    let transient = &mut share.transient_pool[index];
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        transient.process_in_place(left, right, params, share.insert_sample_rate);
                    } else {
                        share.reverb_scratch[0][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        share.reverb_scratch[1][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.reverb_scratch.split_at_mut(1);
                        transient.process_in_place(
                            &mut left[0][..frames],
                            &mut right[0][..frames],
                            params,
                            share.insert_sample_rate,
                        );
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.reverb_scratch[0][frame]
                                + share.reverb_scratch[1][frame])
                                * 0.5;
                        }
                    }
                }
            }
            InsertStage::Tape => {
                for index in track_slot_range(&share.armed_tapes[..*share.armed_tape_slots], track)
                {
                    if !share.armed_tapes[index].1 {
                        continue;
                    }
                    let tape = &mut share.tape_pool[index];
                    if tape.is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        tape.process(
                            left,
                            right,
                            &mut share.tape_upsampled[..2 * frames],
                            &mut share.tape_scratch[..OS_TAPS - 1 + 2 * frames],
                        );
                        *share.insert_tape_frames =
                            share.insert_tape_frames.wrapping_add(frames as u64);
                    } else if tape.is_active() {
                        share.tape_io[0][..frames].copy_from_slice(&share.track_scratch[..frames]);
                        share.tape_io[1][..frames].copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.tape_io.split_at_mut(1);
                        tape.process(
                            &mut left[0][..frames],
                            &mut right[0][..frames],
                            &mut share.tape_upsampled[..2 * frames],
                            &mut share.tape_scratch[..OS_TAPS - 1 + 2 * frames],
                        );
                        for frame in 0..frames {
                            share.track_scratch[frame] =
                                (share.tape_io[0][frame] + share.tape_io[1][frame]) * 0.5;
                        }
                        *share.insert_tape_frames =
                            share.insert_tape_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Gate => {
                let gate_key_pair =
                    key_slot
                        .filter(|&slot| share.key_tap_filled[slot])
                        .map(|slot| {
                            (
                                &share.key_taps[slot][..frames],
                                &share.key_taps_r[slot][..frames],
                            )
                        });
                for index in track_slot_range(&share.armed_gates[..*share.armed_gate_slots], track)
                {
                    if !share.armed_gates[index].1 {
                        continue;
                    }
                    let gate = &mut share.gate_pool[index];
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        if let Some((key_l, key_r)) = gate_key_pair {
                            gate.process_stereo_with_key(left, right, key_l, key_r);
                        } else {
                            gate.process_stereo(left, right);
                        }
                    } else if let Some((key_l, _)) = gate_key_pair {
                        gate.process_mono_with_key(&mut share.track_scratch[..frames], key_l);
                    } else {
                        gate.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::Crusher => {
                for index in
                    track_slot_range(&share.armed_crushers[..*share.armed_crusher_slots], track)
                {
                    if !share.armed_crushers[index].1 {
                        continue;
                    }
                    let params = share.armed_crusher_params[index];
                    let crusher = &mut share.crusher_pool[index];
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        crusher.process_in_place(left, right, params, share.insert_sample_rate);
                    } else {
                        share.reverb_scratch[0][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        share.reverb_scratch[1][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.reverb_scratch.split_at_mut(1);
                        crusher.process_in_place(
                            &mut left[0][..frames],
                            &mut right[0][..frames],
                            params,
                            share.insert_sample_rate,
                        );
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.reverb_scratch[0][frame]
                                + share.reverb_scratch[1][frame])
                                * 0.5;
                        }
                    }
                }
            }
            InsertStage::Comb => {
                for index in track_slot_range(&share.armed_combs[..*share.armed_comb_slots], track)
                {
                    if !share.armed_combs[index].1 {
                        continue;
                    }
                    let params = share.armed_comb_params[index].sanitised();
                    if params.is_identity() {
                        continue;
                    }
                    let [comb_l, comb_r] = &mut share.comb_pool[index];
                    comb_l.process_in_place_mix(&mut share.track_scratch[..frames], params.mix);
                    if stereo {
                        comb_r
                            .process_in_place_mix(&mut share.track_scratch_r[..frames], params.mix);
                    }
                }
            }
            InsertStage::Clipper => {
                for index in
                    track_slot_range(&share.armed_clippers[..*share.armed_clipper_slots], track)
                {
                    if !share.armed_clippers[index].1 {
                        continue;
                    }
                    let clipper = &mut share.clipper_pool[index];
                    if clipper.is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        clipper.process(left, right);
                    } else if clipper.is_active() {
                        clipper.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::AmpCab => {
                for index in
                    track_slot_range(&share.armed_amp_cabs[..*share.armed_amp_cab_slots], track)
                {
                    if !share.armed_amp_cabs[index].1 {
                        continue;
                    }
                    let amp = &mut share.amp_cab_pool[index];
                    if amp.params().is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        amp.process_stereo(left, right);
                    } else if amp.params().is_active() {
                        amp.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::VocalRider => {
                for index in track_slot_range(
                    &share.armed_vocal_riders[..*share.armed_vocal_rider_slots],
                    track,
                ) {
                    if !share.armed_vocal_riders[index].1 {
                        continue;
                    }
                    let rider = &mut share.vocal_rider_pool[index];
                    if rider.params().is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        rider.process_block(left, right);
                    } else if rider.params().is_active() {
                        rider.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::DeEsser => {
                for index in
                    track_slot_range(&share.armed_deessers[..*share.armed_deesser_slots], track)
                {
                    if !share.armed_deessers[index].1 {
                        continue;
                    }
                    let deess = &mut share.deesser_pool[index];
                    if deess.params().is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        deess.process_stereo(left, right);
                    } else if deess.params().is_active() {
                        deess.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::Exciter => {}
            InsertStage::VocalShifter => {
                for index in track_slot_range(
                    &share.armed_vocal_shifters[..*share.armed_vocal_shifter_slots],
                    track,
                ) {
                    if !share.armed_vocal_shifters[index].1 {
                        continue;
                    }
                    let shifter = &mut share.vocal_shifter_pool[index];
                    if shifter.params().is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        shifter.process_block(left, right);
                    } else if shifter.params().is_active() {
                        shifter.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::MultibandComp => {
                for index in track_slot_range(
                    &share.armed_multibands[..*share.armed_multiband_slots],
                    track,
                ) {
                    if !share.armed_multibands[index].1 {
                        continue;
                    }
                    let mb = &mut share.multiband_pool[index];
                    if !mb.params().is_active() {
                        continue;
                    }
                    let key_pair =
                        key_slot
                            .filter(|&slot| share.key_tap_filled[slot])
                            .map(|slot| {
                                (
                                    &share.key_taps[slot][..frames],
                                    &share.key_taps_r[slot][..frames],
                                )
                            });
                    let low_only = mb.params().sidechain_low_only;
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        if let Some((key_l, key_r)) = key_pair {
                            mb.process_stereo_with_key(left, right, key_l, key_r, low_only);
                        } else {
                            mb.process_stereo(left, right);
                        }
                    } else if let Some((key_l, _)) = key_pair {
                        mb.process_mono_with_key(
                            &mut share.track_scratch[..frames],
                            key_l,
                            low_only,
                        );
                    } else {
                        mb.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::Reverb => {
                for index in
                    track_slot_range(&share.armed_reverbs[..*share.armed_reverb_slots], track)
                {
                    if !share.armed_reverbs[index].1 {
                        continue;
                    }
                    let reverb = &mut share.reverb_pool[index];
                    if reverb.is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        reverb.process(left, right);
                        *share.insert_reverb_frames =
                            share.insert_reverb_frames.wrapping_add(frames as u64);
                    } else if reverb.is_active() {
                        share.reverb_scratch[0][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        share.reverb_scratch[1][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.reverb_scratch.split_at_mut(1);
                        reverb.process(&mut left[0][..frames], &mut right[0][..frames]);
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.reverb_scratch[0][frame]
                                + share.reverb_scratch[1][frame])
                                * 0.5;
                        }
                        *share.insert_reverb_frames =
                            share.insert_reverb_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Convolution => {
                for index in track_slot_range(&share.armed_convs[..*share.armed_conv_slots], track)
                {
                    if !share.armed_convs[index].1 {
                        continue;
                    }
                    let conv = &mut share.conv_pool[index];
                    if conv.is_active() && stereo {
                        for frame in 0..frames {
                            share.conv_scratch[2 * frame] = share.track_scratch[frame];
                            share.conv_scratch[2 * frame + 1] = share.track_scratch_r[frame];
                        }
                        conv.process(&mut share.conv_scratch[..2 * frames]);
                        for frame in 0..frames {
                            share.track_scratch[frame] = share.conv_scratch[2 * frame];
                            share.track_scratch_r[frame] = share.conv_scratch[2 * frame + 1];
                        }
                        *share.insert_convolution_frames =
                            share.insert_convolution_frames.wrapping_add(frames as u64);
                    } else if conv.is_active() {
                        for frame in 0..frames {
                            let mono = share.track_scratch[frame];
                            share.conv_scratch[2 * frame] = mono;
                            share.conv_scratch[2 * frame + 1] = mono;
                        }
                        conv.process(&mut share.conv_scratch[..2 * frames]);
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.conv_scratch[2 * frame]
                                + share.conv_scratch[2 * frame + 1])
                                * 0.5;
                        }
                        *share.insert_convolution_frames =
                            share.insert_convolution_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Delay => {
                for index in
                    track_slot_range(&share.armed_delays[..*share.armed_delay_slots], track)
                {
                    if !share.armed_delays[index].1 {
                        continue;
                    }
                    let params = share.armed_delay_params[index];
                    if DelayField::Mix.sanitise(params.mix) != 0.0 && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        let delay = &mut share.delay_pool[index];
                        delay.process(params, left, right);
                        *share.insert_delay_frames =
                            share.insert_delay_frames.wrapping_add(frames as u64);
                    } else if DelayField::Mix.sanitise(params.mix) != 0.0 {
                        share.delay_scratch[0][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        share.delay_scratch[1][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.delay_scratch.split_at_mut(1);
                        let delay = &mut share.delay_pool[index];
                        delay.process(params, &mut left[0][..frames], &mut right[0][..frames]);
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.delay_scratch[0][frame]
                                + share.delay_scratch[1][frame])
                                * 0.5;
                        }
                        *share.insert_delay_frames =
                            share.insert_delay_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Limiter => {
                for index in
                    track_slot_range(&share.armed_limiters[..*share.armed_limiter_slots], track)
                {
                    if !share.armed_limiters[index].1 {
                        continue;
                    }
                    let limiter = &mut share.limiter_pool[index];
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        limiter.process_stereo(left, right);
                    } else {
                        share.reverb_scratch[0][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        share.reverb_scratch[1][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.reverb_scratch.split_at_mut(1);
                        limiter.process_stereo(&mut left[0][..frames], &mut right[0][..frames]);
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.reverb_scratch[0][frame]
                                + share.reverb_scratch[1][frame])
                                * 0.5;
                        }
                    }
                }
            }
        }
    }

    if let Some(slot) = share
        .external_effects
        .iter()
        .find(|slot| slot.track() == track)
    {
        if stereo {
            let (left, right) = (
                &mut share.track_scratch[..frames],
                &mut share.track_scratch_r[..frames],
            );
            let _ = slot.process(frames, left, right);
        } else {
            share.track_scratch_r[..frames].copy_from_slice(&share.track_scratch[..frames]);
            let (left, right) = (
                &mut share.track_scratch[..frames],
                &mut share.track_scratch_r[..frames],
            );
            let _ = slot.process(frames, left, right);
            for frame in 0..frames {
                left[frame] = (left[frame] + right[frame]) * 0.5;
            }
        }
    }

    seen
}

/// ⭐ 把 `share.lane_scratch(_r)[..frames]` 里**一组**的立体声信号送过该组的
fn process_lane_insert_chain(
    share: &mut BranchShare<'_>,
    slot: usize,
    frames: usize,
    current_db: &mut f32,
    detector_db: &mut f32,
    key: Option<(usize, f32)>,
) -> bool {
    let frames = frames.min(DEFAULT_BLOCK_FRAMES);
    let mut seen = false;

    let (stage_order, stage_len) = share
        .armed_lane_stage_orders
        .get(slot)
        .copied()
        .unwrap_or((CANONICAL_INSERT_STAGES, CANONICAL_INSERT_STAGES.len() as u8));
    for &stage in &stage_order[..usize::from(stage_len).min(stage_order.len())] {
        match stage {
            InsertStage::SampleDelay => {
                if share
                    .armed_lane_sample_delays
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let device = &mut share.lane_sample_delay_pool[slot];
                    let (left, right) = (
                        &mut share.lane_scratch[..frames],
                        &mut share.lane_scratch_r[..frames],
                    );
                    device.process_pair(left, right);
                    *share.insert_sample_delay_frames =
                        share.insert_sample_delay_frames.wrapping_add(frames as u64);
                }
            }
            InsertStage::Noise => {
                if share.armed_lane_noises.get(slot).copied().unwrap_or(false) {
                    let params = share.armed_lane_noise_params[slot];
                    if !params.is_identity() {
                        let noise = &mut share.lane_noise_pool[slot];
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        noise.process_in_place(left, right, params, share.insert_sample_rate);
                    }
                }
            }
            InsertStage::Strip => {
                let (_, _, strip) = &mut share.armed_lane_strips[slot];
                if let Some(strip) = strip {
                    let before_reductions = strip.gain_reduction_count();
                    let before_frames = strip.processed_frames();
                    let key_filled = key.is_some_and(|(tap, _)| {
                        tap < share.lane_key_tap_filled.len() && share.lane_key_tap_filled[tap]
                    });
                    if key_filled {
                        let (tap, gain) = key.unwrap_or((0, 1.0));
                        for frame in 0..frames {
                            share.reverb_scratch[0][frame] =
                                share.lane_key_taps_l[tap][frame] * gain;
                            share.reverb_scratch[1][frame] =
                                share.lane_key_taps_r[tap][frame] * gain;
                        }
                        let (key_l, key_r) = share.reverb_scratch.split_at_mut(1);
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        strip.process_stereo_with_key(
                            left,
                            right,
                            &key_l[0][..frames],
                            &key_r[0][..frames],
                        );
                    } else {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        strip.process_stereo(left, right);
                    }
                    let reduced = strip
                        .gain_reduction_count()
                        .saturating_sub(before_reductions);
                    *share.insert_gain_reductions =
                        share.insert_gain_reductions.wrapping_add(reduced);
                    let processed = strip.processed_frames().saturating_sub(before_frames);
                    *share.lane_insert_frames = share.lane_insert_frames.wrapping_add(processed);
                    let reduction_db = strip.max_gain_reduction_db();
                    if reduction_db > *share.insert_max_reduction_db {
                        *share.insert_max_reduction_db = reduction_db;
                    }
                    let measured_current_db = strip.current_gain_reduction_db();
                    if measured_current_db > *current_db {
                        *current_db = measured_current_db;
                    }
                    let measured_detector_db = strip.detector_level_db();
                    if measured_detector_db > *detector_db {
                        *detector_db = measured_detector_db;
                    }
                    seen = true;
                }
            }
            InsertStage::Modulation => {
                if share
                    .armed_lane_modulations
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let device = &mut share.lane_modulation_pool[slot];
                    if device.params().is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        device.process_stereo(left, right);
                    }
                }
            }
            InsertStage::Transient => {
                if share
                    .armed_lane_transients
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let params = share.armed_lane_transient_params[slot];
                    let transient = &mut share.lane_transient_pool[slot];
                    let (left, right) = (
                        &mut share.lane_scratch[..frames],
                        &mut share.lane_scratch_r[..frames],
                    );
                    transient.process_in_place(left, right, params, share.insert_sample_rate);
                }
            }
            InsertStage::Tape => {
                if share.armed_lane_tapes.get(slot).copied().unwrap_or(false) {
                    let tape = &mut share.lane_tape_pool[slot];
                    if tape.is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        tape.process(
                            left,
                            right,
                            &mut share.tape_upsampled[..2 * frames],
                            &mut share.tape_scratch[..OS_TAPS - 1 + 2 * frames],
                        );
                        *share.insert_tape_frames =
                            share.insert_tape_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Gate => {
                if share.armed_lane_gates.get(slot).copied().unwrap_or(false) {
                    let gate = &mut share.lane_gate_pool[slot];
                    let key_filled = key.is_some_and(|(tap, _)| {
                        tap < share.lane_key_tap_filled.len() && share.lane_key_tap_filled[tap]
                    });
                    if key_filled {
                        let (tap, gain) = key.unwrap_or((0, 1.0));
                        for frame in 0..frames {
                            share.reverb_scratch[0][frame] =
                                share.lane_key_taps_l[tap][frame] * gain;
                            share.reverb_scratch[1][frame] =
                                share.lane_key_taps_r[tap][frame] * gain;
                        }
                        let (key_l, key_r) = share.reverb_scratch.split_at_mut(1);
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        gate.process_stereo_with_key(
                            left,
                            right,
                            &key_l[0][..frames],
                            &key_r[0][..frames],
                        );
                    } else {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        gate.process_stereo(left, right);
                    }
                }
            }
            InsertStage::Crusher => {
                if share
                    .armed_lane_crushers
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let params = share.armed_lane_crusher_params[slot];
                    let crusher = &mut share.lane_crusher_pool[slot];
                    let (left, right) = (
                        &mut share.lane_scratch[..frames],
                        &mut share.lane_scratch_r[..frames],
                    );
                    crusher.process_in_place(left, right, params, share.insert_sample_rate);
                }
            }
            InsertStage::Comb => {
                if share.armed_lane_combs.get(slot).copied().unwrap_or(false) {
                    let params = share.armed_lane_comb_params[slot].sanitised();
                    if !params.is_identity() {
                        let [comb_l, comb_r] = &mut share.lane_comb_pool[slot];
                        comb_l.process_in_place_mix(&mut share.lane_scratch[..frames], params.mix);
                        comb_r
                            .process_in_place_mix(&mut share.lane_scratch_r[..frames], params.mix);
                    }
                }
            }
            InsertStage::Clipper => {
                if share
                    .armed_lane_clippers
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let clipper = &mut share.lane_clipper_pool[slot];
                    if clipper.is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        clipper.process(left, right);
                    }
                }
            }
            InsertStage::AmpCab => {
                if share
                    .armed_lane_amp_cabs
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let amp = &mut share.lane_amp_cab_pool[slot];
                    if amp.params().is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        amp.process_stereo(left, right);
                    }
                }
            }
            InsertStage::DeEsser => {
                if share
                    .armed_lane_deessers
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let deess = &mut share.lane_deesser_pool[slot];
                    if deess.params().is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        deess.process_stereo(left, right);
                    }
                }
            }
            InsertStage::VocalRider => {
                if share
                    .armed_lane_vocal_riders
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let rider = &mut share.lane_vocal_rider_pool[slot];
                    if rider.params().is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        rider.process_block(left, right);
                    }
                }
            }
            InsertStage::Exciter => {}
            InsertStage::VocalShifter => {
                if share
                    .armed_lane_vocal_shifters
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let shifter = &mut share.lane_vocal_shifter_pool[slot];
                    if shifter.params().is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        shifter.process_block(left, right);
                    }
                }
            }
            InsertStage::MultibandComp => {
                if share
                    .armed_lane_multibands
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let mb = &mut share.lane_multiband_pool[slot];
                    if mb.params().is_active() {
                        let key_filled = key.is_some_and(|(tap, _)| {
                            tap < share.lane_key_tap_filled.len() && share.lane_key_tap_filled[tap]
                        });
                        if key_filled {
                            let (tap, gain) = key.unwrap_or((0, 1.0));
                            for frame in 0..frames {
                                share.reverb_scratch[0][frame] =
                                    share.lane_key_taps_l[tap][frame] * gain;
                                share.reverb_scratch[1][frame] =
                                    share.lane_key_taps_r[tap][frame] * gain;
                            }
                            let (key_l, key_r) = share.reverb_scratch.split_at_mut(1);
                            let (left, right) = (
                                &mut share.lane_scratch[..frames],
                                &mut share.lane_scratch_r[..frames],
                            );
                            let low_only = mb.params().sidechain_low_only;
                            mb.process_stereo_with_key(
                                left,
                                right,
                                &key_l[0][..frames],
                                &key_r[0][..frames],
                                low_only,
                            );
                        } else {
                            let (left, right) = (
                                &mut share.lane_scratch[..frames],
                                &mut share.lane_scratch_r[..frames],
                            );
                            mb.process_stereo(left, right);
                        }
                    }
                }
            }
            InsertStage::Reverb => {
                if share.armed_lane_reverbs.get(slot).copied().unwrap_or(false) {
                    let reverb = &mut share.lane_reverb_pool[slot];
                    if reverb.is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        reverb.process(left, right);
                        *share.insert_reverb_frames =
                            share.insert_reverb_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Convolution => {
                if share.armed_lane_convs.get(slot).copied().unwrap_or(false) {
                    let conv = &mut share.lane_conv_pool[slot];
                    if conv.is_active() {
                        for frame in 0..frames {
                            share.conv_scratch[2 * frame] = share.lane_scratch[frame];
                            share.conv_scratch[2 * frame + 1] = share.lane_scratch_r[frame];
                        }
                        conv.process(&mut share.conv_scratch[..2 * frames]);
                        for frame in 0..frames {
                            share.lane_scratch[frame] = share.conv_scratch[2 * frame];
                            share.lane_scratch_r[frame] = share.conv_scratch[2 * frame + 1];
                        }
                        *share.insert_convolution_frames =
                            share.insert_convolution_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Delay => {
                if share.armed_lane_delays.get(slot).copied().unwrap_or(false) {
                    let params = share.armed_lane_delay_params[slot];
                    if DelayField::Mix.sanitise(params.mix) != 0.0 {
                        let delay = &mut share.lane_delay_pool[slot];
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        delay.process(params, left, right);
                        *share.insert_delay_frames =
                            share.insert_delay_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Limiter => {
                if share
                    .armed_lane_limiters
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let limiter = &mut share.lane_limiter_pool[slot];
                    let (left, right) = (
                        &mut share.lane_scratch[..frames],
                        &mut share.lane_scratch_r[..frames],
                    );
                    limiter.process_stereo(left, right);
                }
            }
        }
    }

    seen
}

/// ⭐ **SFZ 掐尾组是否被 lane 分组拆开**（期 5）：与离线
fn lane_choke_split(
    prepared: &crate::sfz_instrument::PreparedSfz,
    groups: &[crate::snapshot::LaneGroupParams],
) -> bool {
    let mut assign = [usize::MAX; 128];
    for (index, group) in groups.iter().enumerate() {
        for &key in group.keys() {
            let slot = &mut assign[usize::from(key)];
            if *slot == usize::MAX {
                *slot = index;
            }
        }
    }
    let assignment_set = |mask: [u64; 2]| -> u32 {
        let mut set = 0u32;
        for (word, bits_word) in mask.iter().enumerate() {
            let mut bits = *bits_word;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                let key = word * 64 + bit;
                let partition = assign[key];
                set |= if partition == usize::MAX {
                    1u32 << 31
                } else {
                    1u32 << partition
                };
                bits &= bits - 1;
            }
        }
        set
    };
    let mut has_any_off_by = false;
    for region in prepared.regions() {
        if region.off_by() != 0 {
            has_any_off_by = true;
        }
    }
    if !has_any_off_by {
        return false;
    }
    for trigger in prepared.regions() {
        let off_by = trigger.off_by();
        if off_by == 0 {
            continue;
        }
        let trigger_set = assignment_set(trigger.key_mask());
        if trigger_set == 0 {
            continue;
        }
        let victim_mask = prepared.choke_victim_key_mask(off_by);
        let victim_set = assignment_set(victim_mask);
        if victim_set != 0 && (trigger_set | victim_set).count_ones() > 1 {
            return true;
        }
    }
    false
}

/// ⭐ **lane 化轨的声源段**（逐件处理，期 5）：把一条 lane 化轨渲染进
#[allow(clippy::too_many_arguments)]
fn render_lane_track_source(
    share: &mut BranchShare<'_>,
    synth: &mut SynthEngine,
    current: &EngineSnapshot,
    routing: &RoutingPlan,
    track: EntityId,
    frames: usize,
    block_start_frame: u64,
    cc: Option<&dyn Fn(u8) -> u8>,
    insert_current_db: &mut f32,
    insert_detector_db: &mut f32,
    insert_current_seen: &mut bool,
) {
    let prepared_sfz = current.sfz_plan(&track).map(|plan| plan.prepared());
    let groups: &[crate::snapshot::LaneGroupParams] = current.lane_groups(&track).unwrap_or(&[]);
    let parts: &[NoteSchedule] = current.lane_schedules(&track).unwrap_or(&[]);

    for (index, group) in groups.iter().enumerate() {
        let &first_key = some_or_continue!(group.keys().first());
        let tap = some_or_continue!(routing.lane_key_tap_slot(&track, index));
        if tap >= share.lane_key_taps_l.len() {
            continue;
        }
        let part = parts.get(index);
        let (left, right) = (
            &mut share.lane_scratch[..frames],
            &mut share.lane_scratch_r[..frames],
        );
        synth.render_group_stereo_with_cc(track, first_key, part, prepared_sfz, left, right, cc);
        share.lane_key_taps_l[tap][..frames].copy_from_slice(&share.lane_scratch[..frames]);
        share.lane_key_taps_r[tap][..frames].copy_from_slice(&share.lane_scratch_r[..frames]);
        share.lane_key_tap_filled[tap] = true;
    }

    share.track_scratch[..frames].fill(0.0);
    share.track_scratch_r[..frames].fill(0.0);
    for (index, group) in groups.iter().enumerate() {
        let &first_key = some_or_continue!(group.keys().first());
        let part = parts.get(index);
        let from_tap = routing.lane_key_tap_slot(&track, index).filter(|tap| {
            *tap < share.lane_key_tap_filled.len() && share.lane_key_tap_filled[*tap]
        });
        if let Some(tap) = from_tap {
            share.lane_scratch[..frames].copy_from_slice(&share.lane_key_taps_l[tap][..frames]);
            share.lane_scratch_r[..frames].copy_from_slice(&share.lane_key_taps_r[tap][..frames]);
        } else {
            let (left, right) = (
                &mut share.lane_scratch[..frames],
                &mut share.lane_scratch_r[..frames],
            );
            synth.render_group_stereo_with_cc(
                track,
                first_key,
                part,
                prepared_sfz,
                left,
                right,
                cc,
            );
        }
        let has_notes = part.is_some_and(|schedule| !schedule.is_empty());
        if has_notes {
            let slot = share.armed_lane_strips[..*share.armed_lane_slots]
                .iter()
                .position(|(id, key, _)| *id == track && *key == first_key);
            if let Some(slot) = slot {
                let key = routing.lane_key_route_for(&track, index).and_then(|route| {
                    routing
                        .lane_key_tap_slot(&track, route.source_group())
                        .map(|tap| (tap, route.key_gain()))
                });
                if process_lane_insert_chain(
                    share,
                    slot,
                    frames,
                    insert_current_db,
                    insert_detector_db,
                    key,
                ) {
                    *insert_current_seen = true;
                }
            }
        }
        share.lane_pdc.apply_pair(
            track,
            Some(first_key),
            &mut share.lane_scratch[..frames],
            &mut share.lane_scratch_r[..frames],
        );
        if let Some(pan) = group.pan() {
            let (gain_l, gain_r) = crate::mixer::centered_pan_gains(pan, PanLaw::default());
            if (gain_l, gain_r) != (1.0, 1.0) {
                for frame in 0..frames {
                    share.lane_scratch[frame] *= gain_l;
                    share.lane_scratch_r[frame] *= gain_r;
                }
            }
        }
        if let Some(gain) = group.gain()
            && gain != 1.0
        {
            for frame in 0..frames {
                share.lane_scratch[frame] *= gain;
                share.lane_scratch_r[frame] *= gain;
            }
        }
        for route in routing.routes(&track) {
            if let Some(lane_key) = route.source_lane()
                && group.keys().contains(&lane_key)
                && let Some(bus_slot) = routing.slot_of(&route.destination())
            {
                let (bus_l, bus_r) = share.routing_buses[bus_slot].stereo_mut();
                add_route_scaled(
                    &mut bus_l[..frames],
                    &mut bus_r[..frames],
                    &share.lane_scratch[..frames],
                    &share.lane_scratch_r[..frames],
                    route.gain(),
                );
            }
        }
        for frame in 0..frames {
            share.track_scratch[frame] += share.lane_scratch[frame];
            share.track_scratch_r[frame] += share.lane_scratch_r[frame];
        }
    }

    if let Some(remainder) = parts.get(groups.len()) {
        let (left, right) = (
            &mut share.lane_scratch[..frames],
            &mut share.lane_scratch_r[..frames],
        );
        synth.render_track_stereo_with_cc(track, Some(remainder), prepared_sfz, left, right, cc);
        share.lane_pdc.apply_pair(
            track,
            None,
            &mut share.lane_scratch[..frames],
            &mut share.lane_scratch_r[..frames],
        );
        for frame in 0..frames {
            share.track_scratch[frame] += share.lane_scratch[frame];
            share.track_scratch_r[frame] += share.lane_scratch_r[frame];
        }
    }

    if let Some(clips) = current.audio_clip_schedule(&track) {
        share.lane_scratch[..frames].fill(0.0);
        share.lane_scratch_r[..frames].fill(0.0);
        crate::audio_clip::mix_into(
            clips,
            block_start_frame,
            &mut share.lane_scratch[..frames],
            &mut share.lane_scratch_r[..frames],
        );
        for frame in 0..frames {
            share.track_scratch[frame] += share.lane_scratch[frame];
            share.track_scratch_r[frame] += share.lane_scratch_r[frame];
        }
    }
}

/// ⭐ **游标对齐用的调度视图**（期 5）：lane 轨的**轨游标**对齐到**余量
fn cursor_schedules(
    snapshot: &EngineSnapshot,
    master: EntityId,
) -> impl Iterator<Item = (&EntityId, &NoteSchedule)> + '_ {
    snapshot
        .schedules()
        .iter()
        .filter(move |(id, _)| **id != master)
        .map(|(id, schedule)| (id, snapshot.lane_remainder_schedule(id).unwrap_or(schedule)))
}

/// **渲染一条分支**的逐轨材料到 `out`（逐轨合成 → 电平 → PDC → 声相 → 汇入母线）。
#[allow(clippy::too_many_arguments)]
fn render_branch(
    share: &mut BranchShare<'_>,
    synth: &mut SynthEngine,
    out: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    current: &EngineSnapshot,
    frames: usize,
    running: bool,
    quantum: u64,
    block_start_frame: u64,
    process_master_chain: bool,
    process_sends: bool,
) -> usize {
    let master = current.master();
    let mut produced = 0usize;
    out.silence();
    out.set_frames(frames);
    share.bank.begin_quantum();
    {
        let send_slots = *share.armed_send_slots;
        share.armed_send_replay[..send_slots].copy_from_slice(&share.armed_send_gain[..send_slots]);
        share.send_advanced[..send_slots].fill(false);
    }
    let routing = current.routing();
    let key_tap_len = routing.len().min(share.key_tap_filled.len());
    if key_tap_len > 0 {
        share.key_tap_filled[..key_tap_len].fill(false);
    }
    let lane_tap_len = routing
        .lane_key_tap_slots()
        .min(share.lane_key_tap_filled.len());
    if lane_tap_len > 0 {
        share.lane_key_tap_filled[..lane_tap_len].fill(false);
    }
    let buses_needed = routing.uses_buses();
    if buses_needed {
        for bus in share.routing_buses[..routing.len()].iter_mut() {
            bus.silence();
            bus.set_frames(frames);
        }
        for stash in share.node_stash[..routing.len()].iter_mut() {
            stash.silence();
            stash.set_frames(frames);
        }
    }

    let metered_tracks = current.tracks().keys().filter(|id| **id != master).count();
    let track_budget = share.scratch_meters.len().saturating_sub(1);
    if metered_tracks > track_budget {
        *share.meter_capacity_drops = share
            .meter_capacity_drops
            .wrapping_add((metered_tracks - track_budget) as u64);
        rt_probe::note_suppressed(RtDiagEvent::MeterCapacityDrop);
    }
    let mut insert_current_db = 0.0f32;
    let mut insert_detector_db = f32::NEG_INFINITY;
    let mut insert_current_seen = false;
    let cc_bank: &TrackControlChangeBank = share.control_change;

    // ⭐ 多核并行子图调度：当存在 ≥ 2 条可并行独立轨道且工作池已启用时，
    // 在零分配预分配槽上并行渲染各轨合成器/SFZ/鼓机/音频片段，随后按确定性轨序汇入总线与主输出。
    let mut parallel_job_ids = [EntityId::default(); crate::synth::MAX_PARALLEL_TRACK_JOBS];
    let mut parallel_job_count = 0usize;
    if running && share.rt_pool.worker_count() > 0 && current.tracks().len() > 2 {
        let mut jobs = [crate::synth::ParallelTrackJob {
            track: EntityId::default(),
            schedule: None,
            sfz: None,
            clips: None,
            block_start_frame,
            stereo_track: false,
            clip_stereo: false,
        }; crate::synth::MAX_PARALLEL_TRACK_JOBS];
        for id in current.tracks().keys() {
            if *id == master || parallel_job_count >= crate::synth::MAX_PARALLEL_TRACK_JOBS {
                continue;
            }
            let track = *id;
            if current.frozen_audio(&track).is_some()
                || current.external_instrument_for(&track).is_some()
                || (!share.lane_active_tracks.is_empty()
                    && share.lane_active_tracks.contains(&track))
            {
                continue;
            }
            let prepared_sfz = current.sfz_plan(&track).map(|plan| plan.prepared());
            let stereo_track = prepared_sfz.is_some_and(|plan| {
                plan.regions_with_pan() > 0
                    || plan.regions_with_cc_pan() > 0
                    || plan.has_multichannel_samples()
            });
            let clips = current.audio_clip_schedule(&track);
            let clip_stereo = clips.is_some_and(|schedule| schedule.has_stereo_pcm());
            jobs[parallel_job_count] = crate::synth::ParallelTrackJob {
                track,
                schedule: current.schedule(&track),
                sfz: prepared_sfz,
                clips,
                block_start_frame,
                stereo_track,
                clip_stereo,
            };
            parallel_job_ids[parallel_job_count] = track;
            parallel_job_count += 1;
        }
        if parallel_job_count >= 2 {
            synth.render_tracks_parallel(
                &jobs[..parallel_job_count],
                share.parallel_scratch_l,
                share.parallel_scratch_r,
                frames,
                Some(cc_bank),
                share.rt_pool,
            );
        } else {
            parallel_job_count = 0;
        }
    }
    let mut parallel_cursor = 0usize;

    let mut track_ordinal = 0usize;
    for id in current.tracks().keys() {
        if *id == master {
            continue;
        }
        let current_ordinal = track_ordinal;
        track_ordinal += 1;
        let track = *id;
        let routing_slot = routing.slot_of(&track);
        let has_incoming = routing_slot.is_some_and(|s| routing.has_incoming_at(s));
        let frozen_bake = current.frozen_audio(&track);
        let frozen = frozen_bake.is_some();
        let process_bus_inserts =
            !frozen && buses_needed && has_incoming && has_armed_insert_devices(share, &track);
        let defer_own_to_forward = buses_needed && has_incoming && !process_bus_inserts;
        let metered_at_forward =
            defer_own_to_forward && routing_slot.is_some_and(|s| !routing.routes_at(s).is_empty());
        let prepared_sfz = current.sfz_plan(&track).map(|plan| plan.prepared());
        let stereo_track = running
            && prepared_sfz.is_some_and(|plan| {
                plan.regions_with_pan() > 0
                    || plan.regions_with_cc_pan() > 0
                    || plan.has_multichannel_samples()
            });
        let lane_active = running
            && (!share.lane_active_tracks.is_empty() && share.lane_active_tracks.contains(&track));
        let clip_stereo = running
            && current
                .audio_clip_schedule(&track)
                .is_some_and(|schedule| schedule.has_stereo_pcm());
        let external_instrument = current.external_instrument_for(&track);
        let pair_track =
            stereo_track || lane_active || clip_stereo || frozen || external_instrument.is_some();

        if let Some(bake) = frozen_bake {
            if running {
                let (left, right) = bake.slice(block_start_frame, frames);
                share.track_scratch[..left.len()].copy_from_slice(left);
                share.track_scratch[left.len()..frames].fill(0.0);
                share.track_scratch_r[..right.len()].copy_from_slice(right);
                share.track_scratch_r[right.len()..frames].fill(0.0);
            } else {
                share.track_scratch[..frames].fill(0.0);
                share.track_scratch_r[..frames].fill(0.0);
            }
        } else if let Some(ext_inst) = external_instrument {
            share.track_scratch[..frames].fill(0.0);
            share.track_scratch_r[..frames].fill(0.0);
            if running {
                const MAX_EXT_MIDI_EVENTS: usize = 256;
                let mut midi_events = [crate::external::ExternalMidiEvent {
                    sample_offset: 0,
                    channel: 0,
                    pitch: 0,
                    velocity: 0.0,
                    kind: crate::external::ExternalMidiKind::NoteOn,
                }; MAX_EXT_MIDI_EVENTS];
                let mut midi_count = 0usize;
                if !current.macro_midi_cc().is_empty() {
                    for (&(_, controller), &val) in
                        current.macro_midi_cc().range((track, 0u8)..=(track, 127u8))
                    {
                        if midi_count >= MAX_EXT_MIDI_EVENTS {
                            break;
                        }
                        midi_events[midi_count] = crate::external::ExternalMidiEvent {
                            sample_offset: 0,
                            channel: 0,
                            pitch: controller,
                            velocity: val.clamp(0.0, 1.0),
                            kind: crate::external::ExternalMidiKind::ControlChange,
                        };
                        midi_count += 1;
                    }
                }
                let block_end_frame = block_start_frame.saturating_add(frames as u64);
                if let Some(schedule) = current.schedule(&track) {
                    let notes = schedule.notes();
                    let start_idx = schedule.first_sounding_index(block_start_frame);
                    for note in &notes[start_idx..] {
                        if note.start_sample() >= block_end_frame {
                            break;
                        }
                        if note.start_sample() >= block_start_frame
                            && midi_count < MAX_EXT_MIDI_EVENTS
                        {
                            midi_events[midi_count] = crate::external::ExternalMidiEvent {
                                sample_offset: (note.start_sample() - block_start_frame) as u32,
                                channel: 0,
                                pitch: note.pitch(),
                                velocity: f32::from(note.velocity()) / 127.0,
                                kind: crate::external::ExternalMidiKind::NoteOn,
                            };
                            midi_count += 1;
                        }
                        if note.end_sample() >= block_start_frame
                            && note.end_sample() < block_end_frame
                            && midi_count < MAX_EXT_MIDI_EVENTS
                        {
                            midi_events[midi_count] = crate::external::ExternalMidiEvent {
                                sample_offset: (note.end_sample() - block_start_frame) as u32,
                                channel: 0,
                                pitch: note.pitch(),
                                velocity: 0.0,
                                kind: crate::external::ExternalMidiKind::NoteOff,
                            };
                            midi_count += 1;
                        }
                    }
                }
                ext_inst.process(
                    frames,
                    &midi_events[..midi_count],
                    &mut share.track_scratch[..frames],
                    &mut share.track_scratch_r[..frames],
                );
            }
        } else if lane_active {
            let track_cc_probe = |controller: u8| cc_bank.value_for(track, controller);
            let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(track) {
                Some(&track_cc_probe)
            } else {
                None
            };
            render_lane_track_source(
                share,
                synth,
                current,
                routing,
                track,
                frames,
                block_start_frame,
                track_cc,
                &mut insert_current_db,
                &mut insert_detector_db,
                &mut insert_current_seen,
            );
        } else if parallel_cursor < parallel_job_count && parallel_job_ids[parallel_cursor] == track
        {
            let job_idx = parallel_cursor;
            parallel_cursor += 1;
            share.track_scratch[..frames]
                .copy_from_slice(&share.parallel_scratch_l[job_idx][..frames]);
            if pair_track {
                share.track_scratch_r[..frames]
                    .copy_from_slice(&share.parallel_scratch_r[job_idx][..frames]);
            }
            if stereo_track {
                *share.stereo_track_frames = share.stereo_track_frames.wrapping_add(frames as u64);
            }
        } else if running && stereo_track {
            let (left, right) = (
                &mut share.track_scratch[..frames],
                &mut share.track_scratch_r[..frames],
            );
            let track_cc_probe = |controller: u8| cc_bank.value_for(track, controller);
            let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(track) {
                Some(&track_cc_probe)
            } else {
                None
            };
            synth.render_track_stereo_with_cc(
                track,
                current.schedule(&track),
                prepared_sfz,
                left,
                right,
                track_cc,
            );
            if let Some(clips) = current.audio_clip_schedule(&track) {
                crate::audio_clip::mix_into(
                    clips,
                    block_start_frame,
                    &mut share.track_scratch[..frames],
                    &mut share.track_scratch_r[..frames],
                );
            }
            *share.stereo_track_frames = share.stereo_track_frames.wrapping_add(frames as u64);
        } else if running {
            let track_cc_probe = |controller: u8| cc_bank.value_for(track, controller);
            let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(track) {
                Some(&track_cc_probe)
            } else {
                None
            };
            synth.render_track_with_cc(
                track,
                current.schedule(&track),
                prepared_sfz,
                &mut share.track_scratch[..frames],
                track_cc,
            );
            if let Some(clips) = current.audio_clip_schedule(&track) {
                if clip_stereo {
                    share.track_scratch_r[..frames].copy_from_slice(&share.track_scratch[..frames]);
                }
                crate::audio_clip::mix_into(
                    clips,
                    block_start_frame,
                    &mut share.track_scratch[..frames],
                    &mut share.track_scratch_r[..frames],
                );
            }
        } else if synth.has_active_live_voices(track) {
            let track_cc_probe = |controller: u8| cc_bank.value_for(track, controller);
            let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(track) {
                Some(&track_cc_probe)
            } else {
                None
            };
            synth.render_live_voices_with_sources(
                track,
                current.sfz_plan(&track).map(|plan| plan.prepared()),
                &mut share.track_scratch[..frames],
                track_cc,
            );
        } else {
            share.track_scratch[..frames].fill(0.0);
        }
        if pair_track {
            share.params.apply_pair(
                track,
                &mut share.track_scratch[..frames],
                &mut share.track_scratch_r[..frames],
            );
        } else {
            share
                .params
                .apply(track, &mut share.track_scratch[..frames]);
        }
        if !process_bus_inserts
            && !frozen
            && process_insert_chain(
                share,
                track,
                frames,
                &mut insert_current_db,
                &mut insert_detector_db,
                routing_slot.and_then(|s| routing.key_route_at(s)),
                pair_track,
            )
        {
            insert_current_seen = true;
        }
        if !process_bus_inserts && let Some(slot) = routing_slot.and_then(|s| routing.key_tap_at(s))
        {
            share.key_taps[slot][..frames].copy_from_slice(&share.track_scratch[..frames]);
            if pair_track {
                share.key_taps_r[slot][..frames].copy_from_slice(&share.track_scratch_r[..frames]);
            } else {
                share.key_taps_r[slot][..frames].fill(0.0);
            }
            share.key_tap_filled[slot] = true;
        }
        if !process_bus_inserts && !metered_at_forward && produced < track_budget {
            let meter_source: &[f32] = if pair_track {
                for index in 0..frames {
                    let left = share.track_scratch[index];
                    let right = share.track_scratch_r[index];
                    share.reverb_scratch[0][index] = if left.abs() >= right.abs() {
                        left
                    } else {
                        right
                    };
                }
                &share.reverb_scratch[0][..frames]
            } else {
                &share.track_scratch[..frames]
            };
            if let Some(frame) = share.bank.measure(track, quantum, meter_source) {
                let mb_gr = track_multiband_gr_db(
                    &share.armed_multibands[..*share.armed_multiband_slots],
                    share.multiband_pool,
                    track,
                );
                share.scratch_meters[produced] = frame.with_multiband_gr_db(mb_gr);
                produced += 1;
            } else {
                *share.meter_capacity_drops = share.meter_capacity_drops.wrapping_add(1);
                rt_probe::note_suppressed(RtDiagEvent::MeterCapacityDrop);
            }
        }
        let routes = routing.routes(&track);
        let track_edges_uniform = edges_share_one_shift(share.edge_pdc, &track, routes);
        if track_edges_uniform && !defer_own_to_forward && !process_bus_inserts {
            if pair_track {
                share.pdc.apply_pair(
                    &track,
                    &mut share.track_scratch[..frames],
                    &mut share.track_scratch_r[..frames],
                );
            } else {
                share.pdc.apply(&track, &mut share.track_scratch[..frames]);
            }
        }
        if pair_track {
            let _ = share.phase_bank.apply_pair(
                &track,
                &mut share.track_scratch[..frames],
                &mut share.track_scratch_r[..frames],
            );
        } else {
            let _ = share
                .phase_bank
                .apply(&track, &mut share.track_scratch[..frames]);
        }
        let pan_index = if current_ordinal < *share.armed_pan_slots
            && share.pan_gains[current_ordinal].0 == track
        {
            Some(current_ordinal)
        } else {
            share.pan_gains[..*share.armed_pan_slots]
                .iter()
                .position(|(id, _, _)| *id == track)
        };
        let single_unit_to_master = routes.is_empty()
            || (routes.len() == 1
                && routes[0].destination() == master
                && routes[0].gain() == 1.0
                && !(process_sends && send_armed(share, &routes[0])));
        let mut sends = SendTable {
            edges: &share.armed_sends[..*share.armed_send_slots],
            slots: *share.armed_send_slots,
            gains: &mut *share.armed_send_gain,
            armed: share.armed_send_armed,
            replay: &*share.armed_send_replay,
            advanced: &mut *share.send_advanced,
            frames: &mut *share.send_automation_frames,
            enabled: process_sends,
        };

        macro_rules! route_panned_or_per_edge {
            ($frames:expr) => {{
                if track_edges_uniform {
                    route_panned(
                        routes,
                        routing,
                        current,
                        master,
                        &share.reverb_scratch[0][..$frames],
                        &share.reverb_scratch[1][..$frames],
                        out,
                        share.routing_buses,
                        &mut sends,
                    );
                } else {
                    share.track_scratch[..$frames]
                        .copy_from_slice(&share.reverb_scratch[0][..$frames]);
                    share.track_scratch_r[..$frames]
                        .copy_from_slice(&share.reverb_scratch[1][..$frames]);
                    for route in routes {
                        {
                            let (first, second) = share.reverb_scratch.split_at_mut(1);
                            first[0][..$frames].copy_from_slice(&share.track_scratch[..$frames]);
                            second[0][..$frames].copy_from_slice(&share.track_scratch_r[..$frames]);
                        }
                        {
                            let (first, second) = share.reverb_scratch.split_at_mut(1);
                            share.edge_pdc.apply_pair(
                                &track,
                                &route.destination(),
                                &mut first[0][..$frames],
                                &mut second[0][..$frames],
                            );
                        }
                        route_panned(
                            core::slice::from_ref(route),
                            routing,
                            current,
                            master,
                            &share.reverb_scratch[0][..$frames],
                            &share.reverb_scratch[1][..$frames],
                            out,
                            share.routing_buses,
                            &mut sends,
                        );
                    }
                }
            }};
        }
        if defer_own_to_forward {
            if let Some(stash_index) = routing.slot_of(&track) {
                if let Some(index) = pan_index.filter(|index| share.armed_pan_armed[*index]) {
                    let (left_source, right_source) = if pair_track {
                        (
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                        )
                    } else {
                        (
                            &share.track_scratch[..frames],
                            &share.track_scratch[..frames],
                        )
                    };
                    let (stash_left, stash_right) = share.node_stash[stash_index].stereo_mut();
                    if pair_track {
                        render_panned_pair_into_smoothed(
                            &mut stash_left[..frames],
                            &mut stash_right[..frames],
                            left_source,
                            right_source,
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                    } else {
                        render_panned_into_smoothed(
                            &mut stash_left[..frames],
                            &mut stash_right[..frames],
                            left_source,
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                    }
                    *share.pan_automation_frames =
                        share.pan_automation_frames.wrapping_add(frames as u64);
                } else {
                    let (gain_l, gain_r) = pan_index.map_or((1.0f32, 1.0f32), |index| {
                        (share.pan_gains[index].1, share.pan_gains[index].2)
                    });
                    let (stash_left, stash_right) = share.node_stash[stash_index].stereo_mut();
                    if pair_track {
                        render_panned_pair_into(
                            &mut stash_left[..frames],
                            &mut stash_right[..frames],
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                            gain_l,
                            gain_r,
                        );
                    } else {
                        render_panned_into(
                            &mut stash_left[..frames],
                            &mut stash_right[..frames],
                            &share.track_scratch[..frames],
                            gain_l,
                            gain_r,
                        );
                    }
                }
            }
        } else if process_bus_inserts {
            if let Some(index) = pan_index.filter(|index| share.armed_pan_armed[*index]) {
                {
                    let (first, second) = share.reverb_scratch.split_at_mut(1);
                    if pair_track {
                        render_panned_pair_into_smoothed(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                    } else {
                        render_panned_into_smoothed(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            &share.track_scratch[..frames],
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                    }
                }
                *share.pan_automation_frames =
                    share.pan_automation_frames.wrapping_add(frames as u64);
            } else {
                let (gain_l, gain_r) = pan_index.map_or((1.0f32, 1.0f32), |index| {
                    (share.pan_gains[index].1, share.pan_gains[index].2)
                });
                {
                    let (first, second) = share.reverb_scratch.split_at_mut(1);
                    if pair_track {
                        render_panned_pair_into(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                            gain_l,
                            gain_r,
                        );
                    } else {
                        render_panned_into(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            &share.track_scratch[..frames],
                            gain_l,
                            gain_r,
                        );
                    }
                }
            }
            if let Some(bus_index) = routing.slot_of(&track) {
                sum_stereo_into_bus(
                    &mut share.routing_buses[bus_index],
                    &share.reverb_scratch[0][..frames],
                    &share.reverb_scratch[1][..frames],
                    frames,
                );
            }
        } else if let Some(index) = pan_index.filter(|index| share.armed_pan_armed[*index]) {
            if single_unit_to_master {
                if pair_track {
                    sum_pair_into_bus_smoothed(
                        out,
                        &share.track_scratch[..frames],
                        &share.track_scratch_r[..frames],
                        &mut share.armed_pan_l[index],
                        &mut share.armed_pan_r[index],
                    );
                } else {
                    sum_into_bus_smoothed(
                        out,
                        &share.track_scratch[..frames],
                        &mut share.armed_pan_l[index],
                        &mut share.armed_pan_r[index],
                    );
                }
            } else {
                {
                    let (left_source, right_source) = if pair_track {
                        (
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                        )
                    } else {
                        (
                            &share.track_scratch[..frames],
                            &share.track_scratch[..frames],
                        )
                    };
                    let (first, second) = share.reverb_scratch.split_at_mut(1);
                    if pair_track {
                        render_panned_pair_into_smoothed(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            left_source,
                            right_source,
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                    } else {
                        render_panned_into_smoothed(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            left_source,
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                    }
                }
                route_panned_or_per_edge!(frames);
            }
            *share.pan_automation_frames = share.pan_automation_frames.wrapping_add(frames as u64);
        } else {
            let (gain_l, gain_r) = pan_index.map_or((1.0f32, 1.0f32), |index| {
                (share.pan_gains[index].1, share.pan_gains[index].2)
            });
            if single_unit_to_master {
                if pair_track {
                    if let Some(index) = pan_index.filter(|index| share.armed_pan_armed[*index]) {
                        sum_pair_into_bus_smoothed(
                            out,
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                        *share.pan_automation_frames =
                            share.pan_automation_frames.wrapping_add(frames as u64);
                    } else {
                        sum_pair_into_bus(
                            out,
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                            gain_l,
                            gain_r,
                        );
                    }
                } else {
                    sum_into_bus(out, &share.track_scratch[..frames], gain_l, gain_r);
                }
            } else {
                {
                    let (first, second) = share.reverb_scratch.split_at_mut(1);
                    if pair_track {
                        render_panned_pair_into(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                            gain_l,
                            gain_r,
                        );
                    } else {
                        render_panned_into(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            &share.track_scratch[..frames],
                            gain_l,
                            gain_r,
                        );
                    }
                }
                route_panned_or_per_edge!(frames);
            }
        }
    }

    if buses_needed {
        let slots = routing.slots();
        for wave in routing.parallel_waves() {
            // ⭐ 多核并行子图调度（Bus 波次）：当同波次内存在 ≥ 2 条互不依赖的纯汇总总线且工作池已启用时，
            // 跨核并行执行每条总线的输出级（gate/gain/pan）与 node_stash 叠加，结果写入互不重叠的
            // `parallel_scratch_l/r[job_idx]`，随后主线程仍按严格确定性波次顺序执行计量、PDC 与下游路由。
            let mut bus_wave_jobs = [(0usize, crate::snapshot::BusOutputStage::default());
                crate::synth::MAX_PARALLEL_TRACK_JOBS];
            let mut bus_wave_count = 0usize;
            if share.rt_pool.worker_count() > 0 && wave.len() >= 2 {
                let max_jobs = crate::synth::MAX_PARALLEL_TRACK_JOBS
                    .min(share.parallel_scratch_l.len())
                    .min(share.parallel_scratch_r.len());
                for &index in wave {
                    if bus_wave_count >= max_jobs {
                        break;
                    }
                    let node = &slots[index];
                    if routing.routes_at(index).is_empty() || !routing.has_incoming_at(index) {
                        continue;
                    }
                    let processing_bus = has_armed_insert_devices(share, node)
                        && current.frozen_audio(node).is_none();
                    if !processing_bus {
                        let bus_output =
                            current.bus_output_stage(index).copied().unwrap_or_default();
                        bus_wave_jobs[bus_wave_count] = (index, bus_output);
                        bus_wave_count += 1;
                    }
                }
                if bus_wave_count >= 2 {
                    struct BusSendMutPtr<T>(*mut T);
                    impl<T> BusSendMutPtr<T> {
                        #[inline]
                        fn ptr(&self) -> *mut T {
                            self.0
                        }
                    }
                    // SAFETY: 每个工作线程仅按严格唯一的 `job_idx` 写 `parallel_scratch_l/r[job_idx]`，
                    // 并只读 `routing_buses[index]` 与 `node_stash[index]`；波次屏障返回后才会继续主线程访问。
                    unsafe impl<T: Send> Sync for BusSendMutPtr<T> {}
                    // SAFETY: 每个工作线程仅按严格唯一的 `job_idx` 写 `parallel_scratch_l/r[job_idx]`，
                    // 并只读 `routing_buses[index]` 与 `node_stash[index]`；波次屏障返回后才会继续主线程访问。
                    unsafe impl<T: Send> Send for BusSendMutPtr<T> {}

                    let out_l_ptr = BusSendMutPtr(share.parallel_scratch_l.as_mut_ptr());
                    let out_r_ptr = BusSendMutPtr(share.parallel_scratch_r.as_mut_ptr());
                    let routing_buses: &[AudioBlock<DEFAULT_BLOCK_FRAMES>] = &*share.routing_buses;
                    let node_stash: &[AudioBlock<DEFAULT_BLOCK_FRAMES>] = &*share.node_stash;
                    let jobs_slice = &bus_wave_jobs[..bus_wave_count];

                    share.rt_pool.execute_wave(bus_wave_count, |job_idx| {
                        let (bus_index, bus_output) = jobs_slice[job_idx];
                        let bus_left = routing_buses[bus_index].left();
                        let bus_right = routing_buses[bus_index].right();
                        let stash_left = node_stash[bus_index].left();
                        let stash_right = node_stash[bus_index].right();
                        // SAFETY: `job_idx < bus_wave_count <= parallel_scratch_{l,r}.len()` 且各工作线程 `job_idx` 唯一。
                        let (dst_l, dst_r) = unsafe {
                            (
                                core::slice::from_raw_parts_mut(
                                    out_l_ptr.ptr().add(job_idx).cast::<f32>(),
                                    frames,
                                ),
                                core::slice::from_raw_parts_mut(
                                    out_r_ptr.ptr().add(job_idx).cast::<f32>(),
                                    frames,
                                ),
                            )
                        };
                        if bus_output.is_identity() {
                            dst_l.copy_from_slice(&bus_left[..frames]);
                            dst_r.copy_from_slice(&bus_right[..frames]);
                        } else {
                            let n = frames
                                .min(bus_left.len())
                                .min(bus_right.len())
                                .min(dst_l.len())
                                .min(dst_r.len());
                            for frame in 0..n {
                                let mut left = bus_left[frame] * bus_output.gate();
                                let mut right = bus_right[frame] * bus_output.gate();
                                left *= bus_output.gain();
                                right *= bus_output.gain();
                                left *= bus_output.pan_left();
                                right *= bus_output.pan_right();
                                dst_l[frame] = left;
                                dst_r[frame] = right;
                            }
                        }
                        for frame in 0..frames {
                            dst_l[frame] += stash_left[frame];
                            dst_r[frame] += stash_right[frame];
                        }
                    });
                } else {
                    bus_wave_count = 0;
                }
            }
            // ⭐ 多核并行子图调度（processing_bus 插入链波次）：当同波次内存在 ≥ 2 条仅挂载独立 ChannelStrip
            // 的处理总线时，跨核并发执行每条总线的立体声 ChannelStrip，再按严格波次顺序合并统计量。
            let mut proc_bus_jobs =
                [(0usize, 0usize, 0usize); crate::synth::MAX_PARALLEL_TRACK_JOBS];
            let mut proc_bus_stats = [(0u64, 0u64, 0.0f32, 0.0f32, 0.0f32, false);
                crate::synth::MAX_PARALLEL_TRACK_JOBS];
            let mut proc_bus_count = 0usize;
            if share.rt_pool.worker_count() > 0 && wave.len() >= 2 {
                let max_jobs = crate::synth::MAX_PARALLEL_TRACK_JOBS;
                let strips_len = *share.armed_insert_slots;
                for &index in wave {
                    if proc_bus_count >= max_jobs {
                        break;
                    }
                    let node = &slots[index];
                    if routing.routes_at(index).is_empty()
                        || !routing.has_incoming_at(index)
                        || current.frozen_audio(node).is_some()
                        || routing.key_route_at(index).is_some()
                        || !is_strip_only_insert(share, node)
                    {
                        continue;
                    }
                    let range = track_slot_range(&share.armed_strips[..strips_len], *node);
                    if !range.is_empty() {
                        proc_bus_jobs[proc_bus_count] = (index, range.start, range.end);
                        proc_bus_count += 1;
                    }
                }
                if proc_bus_count >= 2 {
                    struct ProcSendMutPtr<T>(*mut T);
                    impl<T> ProcSendMutPtr<T> {
                        #[inline]
                        fn ptr(&self) -> *mut T {
                            self.0
                        }
                    }
                    // SAFETY: 每个 job 的 `bus_index` 唯一，且 `strip_start..strip_end` 在已按 `EntityId` 排序的
                    // `armed_strips` 中严格互不重叠；`proc_bus_stats[job_idx]` 按唯一 `job_idx` 写入。
                    unsafe impl<T: Send> Sync for ProcSendMutPtr<T> {}
                    // SAFETY: 与上条同理——指针只被持有唯一 `job_idx` 的 job 解引用，
                    // 且各 job 的 `strip_start..strip_end` 严格互不重叠；`T: Send` 保证所指数据可跨线程发送。
                    unsafe impl<T: Send> Send for ProcSendMutPtr<T> {}

                    let buses_ptr = ProcSendMutPtr(share.routing_buses.as_mut_ptr());
                    let strips_ptr = ProcSendMutPtr(share.armed_strips.as_mut_ptr());
                    let stats_ptr = ProcSendMutPtr(proc_bus_stats.as_mut_ptr());
                    let jobs_slice = &proc_bus_jobs[..proc_bus_count];

                    share.rt_pool.execute_wave(proc_bus_count, |job_idx| {
                        let (bus_index, strip_start, strip_end) = jobs_slice[job_idx];
                        // SAFETY: `bus_index` 与 `strip_start..strip_end` 在同波次各 job 间严格互不重叠。
                        let (bus_left, bus_right) =
                            unsafe { (*buses_ptr.ptr().add(bus_index)).stereo_mut() };
                        let mut reduced = 0u64;
                        let mut processed = 0u64;
                        let mut max_red = 0.0f32;
                        let mut cur_db = 0.0f32;
                        let mut det_db = f32::NEG_INFINITY;
                        let mut seen = false;
                        for s_idx in strip_start..strip_end {
                            // SAFETY: `s_idx` 属于当前 job 独占区间。
                            let slot = unsafe { &mut *strips_ptr.ptr().add(s_idx) };
                            if let (_, Some(strip)) = slot {
                                let before_red = strip.gain_reduction_count();
                                let before_fr = strip.processed_frames();
                                strip.process_stereo(
                                    &mut bus_left[..frames],
                                    &mut bus_right[..frames],
                                );
                                reduced = reduced.wrapping_add(
                                    strip.gain_reduction_count().saturating_sub(before_red),
                                );
                                processed = processed.wrapping_add(
                                    strip.processed_frames().saturating_sub(before_fr),
                                );
                                max_red = max_red.max(strip.max_gain_reduction_db());
                                cur_db = cur_db.max(strip.current_gain_reduction_db());
                                det_db = det_db.max(strip.detector_level_db());
                                seen = true;
                            }
                        }
                        // SAFETY: `job_idx < proc_bus_count` 且各工作线程唯一。
                        unsafe {
                            *stats_ptr.ptr().add(job_idx) =
                                (reduced, processed, max_red, cur_db, det_db, seen);
                        }
                    });
                } else {
                    proc_bus_count = 0;
                }
            }
            let mut proc_bus_cursor = 0usize;
            let mut bus_wave_cursor = 0usize;

            for &index in wave {
                let node = &slots[index];
                let routes = routing.routes_at(index);
                if routes.is_empty() {
                    continue;
                }
                if !routing.has_incoming_at(index) {
                    continue;
                }
                let processing_bus =
                    has_armed_insert_devices(share, node) && current.frozen_audio(node).is_none();
                if processing_bus {
                    let precomputed_proc_bus = proc_bus_cursor < proc_bus_count
                        && proc_bus_jobs[proc_bus_cursor].0 == index;
                    if precomputed_proc_bus {
                        let (reduced, processed, max_red, cur_db, det_db, seen) =
                            proc_bus_stats[proc_bus_cursor];
                        proc_bus_cursor += 1;
                        *share.insert_gain_reductions =
                            share.insert_gain_reductions.wrapping_add(reduced);
                        *share.insert_strip_frames =
                            share.insert_strip_frames.wrapping_add(processed);
                        if max_red > *share.insert_max_reduction_db {
                            *share.insert_max_reduction_db = max_red;
                        }
                        if cur_db > insert_current_db {
                            insert_current_db = cur_db;
                        }
                        if det_db > insert_detector_db {
                            insert_detector_db = det_db;
                        }
                        if seen {
                            insert_current_seen = true;
                        }
                        *share.bus_insert_frames =
                            share.bus_insert_frames.wrapping_add(frames as u64);
                        let (bus_left, bus_right) = share.routing_buses[index].stereo_mut();
                        share.track_scratch[..frames].copy_from_slice(&bus_left[..frames]);
                        share.track_scratch_r[..frames].copy_from_slice(&bus_right[..frames]);
                    } else {
                        {
                            let (bus_left, bus_right) = share.routing_buses[index].stereo_mut();
                            share.track_scratch[..frames].copy_from_slice(&bus_left[..frames]);
                            share.track_scratch_r[..frames].copy_from_slice(&bus_right[..frames]);
                        }
                        if process_insert_chain(
                            share,
                            *node,
                            frames,
                            &mut insert_current_db,
                            &mut insert_detector_db,
                            routing.key_route_at(index),
                            true, // ⭐ stage 15：总线插入链走立体声
                        ) {
                            insert_current_seen = true;
                        }
                        *share.bus_insert_frames =
                            share.bus_insert_frames.wrapping_add(frames as u64);
                        {
                            let (bus_left, bus_right) = share.routing_buses[index].stereo_mut();
                            bus_left[..frames].copy_from_slice(&share.track_scratch[..frames]);
                            bus_right[..frames].copy_from_slice(&share.track_scratch_r[..frames]);
                        }
                    }
                    if produced < track_budget {
                        for frame in 0..frames {
                            let left = share.track_scratch[frame];
                            let right = share.track_scratch_r[frame];
                            share.reverb_scratch[0][frame] = if left.abs() >= right.abs() {
                                left
                            } else {
                                right
                            };
                        }
                        if let Some(frame) =
                            share
                                .bank
                                .measure(*node, quantum, &share.reverb_scratch[0][..frames])
                        {
                            let mb_gr = track_multiband_gr_db(
                                &share.armed_multibands[..*share.armed_multiband_slots],
                                share.multiband_pool,
                                *node,
                            );
                            share.scratch_meters[produced] = frame.with_multiband_gr_db(mb_gr);
                            produced += 1;
                        } else {
                            *share.meter_capacity_drops =
                                share.meter_capacity_drops.wrapping_add(1);
                            rt_probe::note_suppressed(RtDiagEvent::MeterCapacityDrop);
                        }
                    }
                }
                let precomputed_bus =
                    bus_wave_cursor < bus_wave_count && bus_wave_jobs[bus_wave_cursor].0 == index;
                if precomputed_bus {
                    let (first, second) = share.reverb_scratch.split_at_mut(1);
                    first[0][..frames]
                        .copy_from_slice(&share.parallel_scratch_l[bus_wave_cursor][..frames]);
                    second[0][..frames]
                        .copy_from_slice(&share.parallel_scratch_r[bus_wave_cursor][..frames]);
                    bus_wave_cursor += 1;
                } else {
                    let bus_output = current.bus_output_stage(index).copied().unwrap_or_default();
                    {
                        let (first, second) = share.reverb_scratch.split_at_mut(1);
                        let (bus_left, bus_right) = share.routing_buses[index].stereo_mut();
                        if bus_output.is_identity() {
                            first[0][..frames].copy_from_slice(bus_left);
                            second[0][..frames].copy_from_slice(bus_right);
                        } else {
                            let frames = frames
                                .min(bus_left.len())
                                .min(bus_right.len())
                                .min(first[0].len())
                                .min(second[0].len());
                            for frame in 0..frames {
                                let mut left = bus_left[frame] * bus_output.gate();
                                let mut right = bus_right[frame] * bus_output.gate();
                                left *= bus_output.gain();
                                right *= bus_output.gain();
                                left *= bus_output.pan_left();
                                right *= bus_output.pan_right();
                                first[0][frame] = left;
                                second[0][frame] = right;
                            }
                        }
                    }
                    if !processing_bus {
                        let stash_left = share.node_stash[index].left();
                        let stash_right = share.node_stash[index].right();
                        let (first, second) = share.reverb_scratch.split_at_mut(1);
                        for frame in 0..frames {
                            first[0][frame] += stash_left[frame];
                            second[0][frame] += stash_right[frame];
                        }
                    }
                }
                if !processing_bus && produced < track_budget {
                    let (first, second) = share.reverb_scratch.split_at_mut(1);
                    let frame = share.bank.measure_bus_stereo(
                        *node,
                        quantum,
                        &first[0][..frames],
                        &second[0][..frames],
                    );
                    let mb_gr = track_multiband_gr_db(
                        &share.armed_multibands[..*share.armed_multiband_slots],
                        share.multiband_pool,
                        *node,
                    );
                    share.scratch_meters[produced] = frame.with_multiband_gr_db(mb_gr);
                    produced += 1;
                }
                let uniform_edges = edges_share_one_shift(share.edge_pdc, node, routes);
                if uniform_edges {
                    {
                        let (first, second) = share.reverb_scratch.split_at_mut(1);
                        share.pdc.apply_pair(
                            node,
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                        );
                    }
                    route_panned(
                        routes,
                        routing,
                        current,
                        master,
                        &share.reverb_scratch[0][..frames],
                        &share.reverb_scratch[1][..frames],
                        out,
                        share.routing_buses,
                        &mut SendTable {
                            edges: &share.armed_sends[..*share.armed_send_slots],
                            slots: *share.armed_send_slots,
                            gains: &mut *share.armed_send_gain,
                            armed: share.armed_send_armed,
                            replay: &*share.armed_send_replay,
                            advanced: &mut *share.send_advanced,
                            frames: &mut *share.send_automation_frames,
                            enabled: process_sends,
                        },
                    );
                } else {
                    {
                        let (first, second) = share.reverb_scratch.split_at_mut(1);
                        share.track_scratch[..frames].copy_from_slice(&first[0][..frames]);
                        share.track_scratch_r[..frames].copy_from_slice(&second[0][..frames]);
                    }
                    let mut sends = SendTable {
                        edges: &share.armed_sends[..*share.armed_send_slots],
                        slots: *share.armed_send_slots,
                        gains: &mut *share.armed_send_gain,
                        armed: share.armed_send_armed,
                        replay: &*share.armed_send_replay,
                        advanced: &mut *share.send_advanced,
                        frames: &mut *share.send_automation_frames,
                        enabled: process_sends,
                    };
                    for route in routes {
                        {
                            let (first, second) = share.reverb_scratch.split_at_mut(1);
                            first[0][..frames].copy_from_slice(&share.track_scratch[..frames]);
                            second[0][..frames].copy_from_slice(&share.track_scratch_r[..frames]);
                        }
                        {
                            let (first, second) = share.reverb_scratch.split_at_mut(1);
                            share.edge_pdc.apply_pair(
                                node,
                                &route.destination(),
                                &mut first[0][..frames],
                                &mut second[0][..frames],
                            );
                        }
                        route_panned(
                            core::slice::from_ref(route),
                            routing,
                            current,
                            master,
                            &share.reverb_scratch[0][..frames],
                            &share.reverb_scratch[1][..frames],
                            out,
                            share.routing_buses,
                            &mut sends,
                        );
                    }
                }
            }
        }
    }

    if process_master_chain && has_armed_insert_devices(share, &master) {
        {
            let (bus_left, bus_right) = out.stereo_mut();
            share.track_scratch[..frames].copy_from_slice(&bus_left[..frames]);
            share.track_scratch_r[..frames].copy_from_slice(&bus_right[..frames]);
        }
        if process_insert_chain(
            share,
            master,
            frames,
            &mut insert_current_db,
            &mut insert_detector_db,
            routing.master_key_route(),
            true, // ⭐ stage 15：主总线插入链走立体声
        ) {
            insert_current_seen = true;
        }
        {
            let (bus_left, bus_right) = out.stereo_mut();
            bus_left[..frames].copy_from_slice(&share.track_scratch[..frames]);
            bus_right[..frames].copy_from_slice(&share.track_scratch_r[..frames]);
        }
        *share.master_insert_frames = share.master_insert_frames.wrapping_add(frames as u64);
    }

    if insert_current_seen {
        *share.insert_current_reduction_db = insert_current_db;
        *share.insert_detector_level_db = Some(insert_detector_db);
    }
    produced
}

/// 渲染驱动：音频回调持有的全部可变状态。
pub struct EngineRuntime {
    snapshot: SnapshotReader,
    /// A/B 盲听的第二份可渲染版本（[ARCH-RT-005] 片 1：**持有**，⛔ 不参与渲染）。
    audition: Option<AuditionBranch>,
    /// 试听是否**已开始**（[ARCH-RT-005] 片 2b 的受限版）。
    audition_active: bool,
    /// ⭐ **逐格片段激发**是否正在进行（与 A/B 盲听共用第二分支的渲染管道，
    clip_launch_active: bool,
    /// 是否已越过量化切换帧（`false` = 已武装但还在等点）。
    clip_launch_started: bool,
    /// 这次激发是否要**在量化点起播**（点击走带停住时 = `true`）。
    clip_launch_start_transport: bool,
    /// 逐格激发的**绝对结束帧**（到点自动关 `clip_launch_active`，回到主线）。
    clip_launch_end_frame: Option<u64>,
    /// ⭐ **排队等待量化点**的场景启动（`None` ＝ 没有排队的启动）。
    pending_launch: Option<PendingSceneLaunch>,
    /// ⭐ 累计**真的生效**过的场景启动次数（缺席见证 ⇒ `==` 计数没有牙齿）。
    scene_launches_applied: u64,
    /// ⭐ T-FIX-2004761（返工 T-FIX-822）：最近一次场景启动的 id（没有 ⇒
    active_scene_id: Option<yeban_model::EntityId>,
    /// ⭐ T-FIX-2004761：最近一次场景启动应用的**整行槽位数**（与
    scene_slots_applied: u64,
    /// ⭐ 回编曲待生效项（T-FIX-2012326）：`HandoffToTimeline` 武装后、到点前
    pending_handoff: Option<PendingHandoff>,
    /// ⭐ 累计**真的生效**过的回编曲次数（幂等见证 ⇒ `==` 计数没有牙齿）。
    handoffs_applied: u64,
    events: EventReceiver,
    /// ⭐ **MIDI CC 的会话运行态**（任务单 `#107`）。
    control_change: TrackControlChangeBank,
    meters: MeterPublisher,
    block: AudioBlock<DEFAULT_BLOCK_FRAMES>,
    /// ⭐ **频段独奏监听滤波器（Songmap follow-ons (a)）**：Alt+点总览图频段行时
    band_solo: BandSoloFilter,
    /// ⭐ **控制室监听开关（T-FIX-190）**：DIM / MONO / SIDE 的跨线程共享态
    monitor: Arc<MonitorControls>,
    /// ⭐ **监听旁通（T-FIX-190）**：离线渲染（`EngineHost::render_into`）在自己的
    monitor_bypass: bool,
    monitor_smoothers: MonitorSmoothers,
    /// ⭐ **输入监听开关（T-FIX-2005372）**：开／武装／增益／设备丢失的跨线程共享态
    input_monitor: Arc<InputMonitorControls>,
    /// ⭐ **输入监听抽头的接收端（T-FIX-2005372）**：[`yeban_record::RecordReceiver`]，
    input_monitor_receiver: Option<RecordReceiver>,
    /// ⭐ **输入监听交接面的运行侧（T-FIX-2005449）**：控制面投递新接收端的无锁环消费端。
    input_monitor_handover: Option<InputMonitorHandoverConsumer>,
    /// ⭐ **输入监听退役面的运行侧（T-FIX-2005449）**：换下来的旧接收端经它交回控制线程。
    input_monitor_retire: Option<InputMonitorRetireProducer>,
    /// ⭐ **暂存的新接收端（T-FIX-2005449）**：已从交接环取走、还没装进运行时的那一份。
    input_monitor_staged: Option<RecordReceiver>,
    /// ⭐ **暂存的退役接收端（T-FIX-2005449）**：已换下、还没送进退役环的那一份。
    input_monitor_pending_retire: Option<RecordReceiver>,
    /// ⭐ **输入监听交接计数（T-FIX-2005449）**：累计安装 / 退役 / 排空的陈旧帧数。
    input_monitor_handover_stats: InputMonitorHandoverStats,
    scratch_events: [EngineEvent; SCRATCH_EVENTS],
    scratch_meters: [MeterFrame; SCRATCH_METERS],
    /// 单轨渲染结果（声相之前、单声道）。复用同一个缓冲，避免每轨一份。
    track_scratch: [f32; DEFAULT_BLOCK_FRAMES],
    /// ⭐ **右声道暂存**（stage 4）：只在"干净轨 ＋ 有源侧声相"时使用 —— 那次渲染
    track_scratch_r: [f32; DEFAULT_BLOCK_FRAMES],
    /// 实时多核并行子图调度池（构造期拉起工作线程，实时量子内零堆分配）。
    rt_pool: crate::rt_pool::RtSubgraphPool,
    /// 多核并行轨道渲染的预分配左声道暂存池（最多 `MAX_PARALLEL_TRACK_JOBS` 条轨）。
    parallel_scratch_l: Box<[[f32; DEFAULT_BLOCK_FRAMES]]>,
    /// 多核并行轨道渲染的预分配右声道暂存池。
    parallel_scratch_r: Box<[[f32; DEFAULT_BLOCK_FRAMES]]>,
    /// ⭐ **总线暂存池**（任务单 `#154`）：最多 [`MAX_TRACK_SLOTS`] 条非 master 节点的
    routing_buses: Box<[AudioBlock<DEFAULT_BLOCK_FRAMES>]>,
    /// ⭐ **节点自有内容暂存池**（逐边 PDC 残余两形状修复）：与 `routing_buses`
    node_stash: Box<[AudioBlock<DEFAULT_BLOCK_FRAMES>]>,
    /// ⭐ **侧链键抽头池**（v1）：`[源槽位][帧]` 的单声道抽头。
    key_taps: Box<[[f32; DEFAULT_BLOCK_FRAMES]]>,
    /// [`Self::key_taps`] 的右声道（⭐ T-FIX-2006223）。又一个瘦指针，值尺寸
    key_taps_r: Box<[[f32; DEFAULT_BLOCK_FRAMES]]>,
    /// 本量子各抽头槽位是否已写满（`render_branch` 起点清零）。
    key_tap_filled: Box<[bool]>,
    /// 每节点电平状态机（峰值保持 / 平滑 RMS）。
    bank: MeterBank<SCRATCH_METERS>,
    /// 声部池 + 播放头（**真的合成**：见 [`crate::synth`]）。
    synth: SynthEngine,
    /// **走带状态机**（960 PPQ 整数 tick；[`crate::transport`]）[MODEL-ISO-001]。
    transport: Transport,
    /// RT → 控制侧的走带读数镜面（原子量 + seqlock；无锁、零分配）。
    transport_mirror: Arc<TransportMirror>,
    /// **累计统计的跨线程只读镜像**（[`crate::stats_mirror`]）。
    stats_mirror: Arc<EngineStatsMirror>,
    /// 母线峰值限制器（前瞻式，立体声联动）[ARCH-DSP-001]。
    limiter: BusLimiter,
    /// ⭐ **上一份已武装快照的 `limiter_enabled`**（任务单 `#302`）。
    limiter_was_enabled: bool,
    /// **内部 PDC 延迟线池** [ARCH-PDC-001, ROAD-M2-004]。
    pdc: CompensationBank,
    /// ⭐ **stage 26**：逐边补偿池（与 `pdc` 同形，键是 `(源, 目的)`）。
    edge_pdc: EdgeBank,
    lane_pdc: LanePdcBank,
    /// 见 [`EngineStats::pdc_unarmed_nodes`]。
    pdc_unarmed_nodes: u64,
    /// 见 [`EngineStats::pdc_edge_unarmed_edges`]。
    pdc_edge_unarmed_edges: u64,
    /// 见 [`EngineStats::pdc_edge_clamped_frames`]。
    pdc_edge_clamped_frames: u64,
    /// 见 [`EngineStats::pdc_clamped_frames`]。
    pdc_clamped_frames: u64,
    /// 见 [`EngineStats::lane_pdc_unarmed_groups`]。
    lane_pdc_unarmed_groups: u64,
    /// 见 [`EngineStats::lane_pdc_clamped_frames`]。
    lane_pdc_clamped_frames: u64,
    /// 手动相位对齐第一层：逐轨延时＋极性反转的预分配池（与 `pdc` 同形）。
    phase_bank: PhaseBank,
    /// 见 [`EngineStats::phase_unarmed_nodes`]。
    phase_unarmed_nodes: u64,
    /// 见 [`EngineStats::phase_clamped_frames`]。
    phase_clamped_frames: u64,
    /// 见 [`EngineStats::pdc_alignment_frames`]（快照边界覆写；初值 0）。
    pdc_alignment_frames: u32,
    /// 见 [`EngineStats::engine_output_latency_frames`]（快照边界覆写；初值 0）。
    engine_output_latency_frames: u32,
    /// 见 [`EngineStats::xrun_count`]（音频回调线程累加；初值 0）。
    xrun_count: u64,
    /// 见 [`EngineStats::max_gap_frames`]（音频回调线程累加；初值 0）。
    max_gap_frames: u64,
    /// 本快照武装的声相衰减律（`audio_config.pan_law` 的投影）。
    armed_pan_law: PanLaw,
    /// 本快照武装的每轨声相增益 `(左, 右)`（构造期算好，实时侧只做乘法）。
    armed_pan_gains: Box<[(EntityId, f32, f32)]>,
    /// 本快照武装的声相增益条数（前 `n` 项有效）。
    armed_pan_slots: usize,
    /// **声相自动化的逐样本平滑器**（左 / 右），与 `armed_pan_gains` 同下标。
    armed_pan_l: Box<[ParamSmoother]>,
    /// 见 [`Self::armed_pan_l`]（右声道）。
    armed_pan_r: Box<[ParamSmoother]>,
    /// 本槽位是否收到过**被接受的**声相自动化目标（真 ⇒ 走平滑路径）。
    armed_pan_armed: Box<[bool]>,
    /// **覆盖度见证**：被**平滑**声相乘过的帧数（累计）。
    pan_automation_frames: u64,
    /// ⭐ **stage 18 覆盖度见证**：**真的走了分声道渲染**（源侧 `render_track_stereo`）
    stereo_track_frames: u64,
    /// ⭐ **stage 20 覆盖度见证**：**处理型总线的插入链**累计处理过的帧数（0 ＝ 从未处理）。
    bus_insert_frames: u64,
    /// 被拒绝的声相**值**数（非有限 / 负数）。
    pan_automation_value_rejects: u64,
    /// **R76 的读数**：已经设好的声相自动化目标被**同量子的快照武装**取消掉的次数。
    pan_automation_resets: u64,
    /// ⭐ **逐边发送量武装表**（任务单 `#261`）：`(边身份, 静态线性边增益)`。
    armed_sends: [(EntityId, f32); SEND_SLOTS],
    /// 本快照武装的发送量条数（前 `n` 项有效）。
    armed_send_slots: usize,
    /// **逐边的绝对增益平滑器**（与 `armed_sends` 同下标）。
    armed_send_gain: [ParamSmoother; SEND_SLOTS],
    /// 该槽位是否收到过**被接受的**发送量目标（真 ⇒ 走平滑路径）。
    armed_send_armed: [bool; SEND_SLOTS],
    /// 本量子**开始**时每条边的平滑器副本（任务单 `#261` 的重放源）。
    armed_send_replay: [ParamSmoother; SEND_SLOTS],
    /// 本量子**已经推进过**的发送量槽位（保证每个平滑器每量子只推进一次）。
    send_advanced: [bool; SEND_SLOTS],
    /// **覆盖度见证**：被**平滑**发送量乘过的帧数（累计）。
    send_automation_frames: u64,
    /// 被拒绝的发送量**值**数（非有限 / 负数）。
    send_automation_value_rejects: u64,
    /// **换主人取消**的读数：已设好的发送量目标被同量子的快照武装取消掉的次数。
    send_automation_resets: u64,
    /// **容量读数**：因 [`SEND_SLOTS`] 装满而没有武装的**边**数（累计）。
    send_capacity_drops: u64,
    /// 本快照武装的**主总线线性增益**（构造期由
    armed_master_gain: f32,
    /// 本快照武装的**主总线输出级声相**（任务单 `#299`；构造期
    armed_master_pan_left: f32,
    /// 见 [`Self::armed_master_pan_left`]（右声道）。
    armed_master_pan_right: f32,
    /// ⭐ **主总线声相自动化的逐样本平滑器**（左声道；T-FIX-537）。
    armed_master_pan_l: ParamSmoother,
    /// 见 [`Self::armed_master_pan_l`]（右声道）。
    armed_master_pan_r: ParamSmoother,
    /// 本主总线是否收到过**被接受的**声相自动化目标（真 ⇒ 走平滑路径）。
    armed_master_pan_armed: bool,
    /// **覆盖度见证**：被**平滑**主总线声相乘过的帧数（累计）。
    master_pan_automation_frames: u64,
    /// 被拒绝的主总线声相**值**数（非有限 / 负数）。
    master_pan_automation_value_rejects: u64,
    /// 本快照是否开启节拍器（`transport.metronome_enabled` 的投影）。
    armed_metronome_enabled: bool,
    /// 本快照武装的**拍栅格**：一拍多少 tick（`PPQ × 4 / 拍号分母`，构造期算好）。
    armed_metronome_ticks_per_beat: u64,
    /// 本快照武装的一小节拍数（拍号分子）。
    armed_metronome_beats_per_bar: u64,
    /// 本快照武装的**逐小节网格摘要**（含顶层拍号；换档 ⇒ 重对齐）。
    armed_metronome_grid_digest: u64,
    /// **节拍器运行态**（游标 / 下一拍 / 累计触发数）。
    metronome: MetronomeVoice,
    /// 累计被限制器压过的样本数（与 [`EngineStats::limiter_gain_reductions`] 同源）。
    limiter_gain_reductions: u64,
    /// 累计最大压限量（与 [`EngineStats::limiter_max_reduction`] 同源）。
    limiter_max_reduction: f32,
    /// **上一个有快照的量子**结束时的瞬时压限量
    limiter_current_reduction: f32,
    /// **每轨插入链**：`(轨道, 通道条)`，前 [`Self::armed_insert_slots`] 项有效。
    armed_strips: Box<[(EntityId, Option<ChannelStrip>)]>,
    /// 本快照武装的插入器件条数（前 `n` 项有效）。
    armed_insert_slots: usize,
    /// ⭐ **被接受的 `output_gain_db` 落点数**（累计，S1 第一片）。
    strip_output_gain_events: u64,
    /// 被拒绝的 `output_gain_db` **值**数（非有限 / 负数，S1 第一片）。
    strip_output_gain_value_rejects: u64,
    /// **混响延迟线池**：每槽一台，**构造期**按初始快照的采样率预分配
    reverb_pool: Box<[Reverb]>,
    /// 本快照武装的混响 `(轨道, 是否武装)`；前 [`Self::armed_reverb_slots`] 项有效。
    armed_reverbs: Box<[(EntityId, bool)]>,
    /// 本快照武装的混响条数（前 `n` 项有效）。
    armed_reverb_slots: usize,
    /// 混响延迟线池武装时用的采样率（**构造期**定，运行期不变；§8.5）。
    armed_reverb_sample_rate: u32,
    /// 混响的**单声道取中值**暂存：`[左, 右]` 各一个量子长度（[`crate::insert`] §8.3）。
    reverb_scratch: [[f32; DEFAULT_BLOCK_FRAMES]; 2],
    /// **磁带饱和池**：每槽一台，**构造期**按初始快照的采样率 `configure`
    tape_pool: Box<[TapeSaturation]>,
    /// 本快照武装的磁带饱和 `(轨道, 是否武装)`；前 [`Self::armed_tape_slots`] 项有效。
    armed_tapes: Box<[(EntityId, bool)]>,
    /// 本快照武装的磁带饱和条数（前 `n` 项有效）。
    armed_tape_slots: usize,
    /// 实时削波器池（构造期预配置缓冲，音频回调零分配）。
    clipper_pool: Box<[Clipper]>,
    /// 本快照武装的削波器 `(轨道, 是否武装)`；前 [`Self::armed_clipper_slots`] 项有效。
    armed_clippers: Box<[(EntityId, bool)]>,
    /// 本快照已武装的削波器条目数（`<= INSERT_SLOTS`）。
    armed_clipper_slots: usize,
    amp_cab_pool: Box<[AmpCab]>,
    armed_amp_cabs: Box<[(EntityId, bool)]>,
    armed_amp_cab_slots: usize,
    multiband_pool: Box<[MultibandComp]>,
    armed_multibands: Box<[(EntityId, bool)]>,
    armed_multiband_slots: usize,
    deesser_pool: Box<[DeEsser]>,
    armed_deessers: Box<[(EntityId, bool)]>,
    armed_deesser_slots: usize,
    vocal_rider_pool: Box<[VocalRider]>,
    armed_vocal_riders: Box<[(EntityId, bool)]>,
    armed_vocal_rider_slots: usize,
    vocal_shifter_pool: Box<[VocalShifter]>,
    armed_vocal_shifters: Box<[(EntityId, bool)]>,
    armed_vocal_shifter_slots: usize,
    /// 噪声门 / 侧链闪避器预分配池。
    gate_pool: Box<[NoiseGate]>,
    /// 本快照武装的噪声门 `(轨道, 是否武装)`；前 [`Self::armed_gate_slots`] 项有效。
    armed_gates: Box<[(EntityId, bool)]>,
    /// 本快照已武装的噪声门条目数（`<= INSERT_SLOTS`）。
    armed_gate_slots: usize,
    /// 轨级插入式限制器预分配池。
    limiter_pool: Box<[InsertLimiter]>,
    armed_limiters: Box<[(EntityId, bool)]>,
    armed_limiter_slots: usize,
    /// 瞬态塑形器预分配池。
    transient_pool: Box<[TransientShaper]>,
    armed_transients: Box<[(EntityId, bool)]>,
    armed_transient_slots: usize,
    armed_transient_params: Box<[TransientParams]>,
    /// 比特碾碎器预分配池。
    crusher_pool: Box<[BitCrusher]>,
    armed_crushers: Box<[(EntityId, bool)]>,
    armed_crusher_slots: usize,
    armed_crusher_params: Box<[CrushParams]>,
    /// 反馈梳状滤波器预分配池（立体声 `[L, R]`，构建期按 `MAX_SR` 预备，RT 零分配）。
    comb_pool: Box<[[CombFilter; 2]]>,
    armed_combs: Box<[(EntityId, bool)]>,
    armed_comb_slots: usize,
    armed_comb_params: Box<[CombParams]>,
    /// 噪声源预分配池。
    noise_pool: Box<[NoiseSource]>,
    armed_noises: Box<[(EntityId, bool)]>,
    armed_noise_slots: usize,
    armed_noise_params: Box<[NoiseParams]>,
    /// 磁带饱和池上一次武装的采样率（采样率变了武装期 `configure`，
    armed_tape_sample_rate: u32,
    /// 磁带饱和的**单声道取中值**暂存：`[左, 右]` 各一个量子长度（与 [`Self::reverb_scratch`] 同款）。
    tape_io: [[f32; DEFAULT_BLOCK_FRAMES]; 2],
    /// 磁带饱和的过采样工作缓冲：`2 × 量子长度`（器件接口要求，见 `TapeSaturation::process`）。
    tape_upsampled: [f32; 2 * DEFAULT_BLOCK_FRAMES],
    /// 磁带饱和的过采样划痕缓冲：`OS_TAPS − 1 + 2 × 量子长度`（同上）。
    tape_scratch: [f32; OS_TAPS - 1 + 2 * DEFAULT_BLOCK_FRAMES],
    /// **采样延迟池**：每槽一台，**构造期**按初始快照的最大延迟预分配
    sample_delay_pool: Box<[SampleDelay]>,
    /// 本快照武装的采样延迟 `(轨道, 是否武装)`；前 [`Self::armed_sample_delay_slots`] 项有效。
    armed_sample_delays: Box<[(EntityId, bool)]>,
    /// 本快照武装的采样延迟条数（前 `n` 项有效）。
    armed_sample_delay_slots: usize,
    /// 采样延迟池每槽的容量（最大 `delay_samples`，构造期定，运行期不变；
    sample_delay_capacity: usize,
    /// **卷积混响池**：每槽一台，**构造期**按初始快照的采样率把 IR 频谱与预延迟线
    conv_pool: Box<[ConvolutionReverb]>,
    /// 本快照武装的卷积混响 `(轨道, 是否武装)`；前 [`Self::armed_conv_slots`] 项有效。
    armed_convs: Box<[(EntityId, bool)]>,
    /// 本快照武装的卷积混响条数（前 `n` 项有效）。
    armed_conv_slots: usize,
    /// 每个槽位里**当前装着的那一份 IR** 的内容标识（[`ConvolutionPlan::ir_hash`]）。
    armed_conv_ir_hashes: Box<[u64]>,
    /// 卷积混响池武装时用的采样率（**构造期**定，运行期不变）。
    armed_conv_sample_rate: u32,
    /// 卷积混响的**交错立体声**暂存：`2 × 量子长度`（`[L, R, L, R, …]`）。
    conv_scratch: [f32; 2 * DEFAULT_BLOCK_FRAMES],
    /// **乒乓延迟池**：每槽一台，**构造期**按初始快照的采样率 `configure`
    delay_pool: Box<[Delay]>,
    /// 本快照武装的乒乓延迟 `(轨道, 是否武装)`；前 [`Self::armed_delay_slots`] 项有效。
    armed_delays: Box<[(EntityId, bool)]>,
    /// 本快照武装的乒乓延迟条数（前 `n` 项有效）。
    armed_delay_slots: usize,
    /// 延迟池武装时用的采样率（**构造期**定，运行期不变；§8.5 同款守卫）。
    armed_delay_sample_rate: u32,
    /// 各槽位武装进去的延迟参数（`Delay` 没有 `set_params`／`params()`，
    armed_delay_params: Box<[DelayParams]>,
    /// 乒乓延迟的**单声道取中值**暂存：`[左, 右]` 各一个量子长度（与 [`Self::reverb_scratch`] 同款）。
    delay_scratch: [[f32; DEFAULT_BLOCK_FRAMES]; 2],
    /// **调制效果池**（合唱 / 镶边 / 颤音）：每槽一台，构造期建好固定延迟线。
    modulation_pool: Box<[Modulation]>,
    /// 本快照武装的调制效果 `(轨道, 是否武装)`；前 `armed_modulation_slots` 项有效。
    armed_modulations: Box<[(EntityId, bool)]>,
    /// 本快照武装的调制效果条数（前 `n` 项有效）。
    armed_modulation_slots: usize,
    /// 累计被**插入器件的动态级**压过的帧数（与 [`EngineStats::insert_gain_reductions`] 同源）。
    insert_gain_reductions: u64,
    /// 插入器件累计最大衰减（dB；与 [`EngineStats::insert_max_reduction_db`] 同源）。
    insert_max_reduction_db: f32,
    /// 插入链动态级**当前**衰减（dB；量规，可升可降。与
    insert_current_reduction_db: f32,
    /// 插入链动态级**检波器**看到的电平（dBFS；量规，可升可降。`None` = 从来没有一台
    insert_detector_level_db: Option<f32>,
    /// 累计被**插入器件**处理过的帧数（与 [`EngineStats::insert_strip_frames`] 同源）。
    insert_strip_frames: u64,
    /// 因通道条池轨槽容量已满而未武装的设备数
    insert_strip_capacity_drops: u64,
    /// 累计被**插入器件的混响级**处理过的帧数（与 [`EngineStats::insert_reverb_frames`] 同源）。
    insert_reverb_frames: u64,
    /// 因混响延迟线的采样率不匹配而未武装的修订次数
    insert_reverb_rate_rejects: u64,
    /// 因混响池轨槽容量已满而未武装的设备数
    insert_reverb_capacity_drops: u64,
    /// 累计被**插入器件的采样延迟级**处理过的帧数
    insert_sample_delay_frames: u64,
    /// 因采样延迟量超过池容量而未武装的设备次数
    insert_sample_delay_capacity_rejects: u64,
    /// 因采样延迟池轨槽容量已满而未武装的设备数
    insert_sample_delay_capacity_drops: u64,
    /// 累计被**插入器件的卷积混响级**处理过的帧数
    insert_convolution_frames: u64,
    /// 因配置不可用而未武装的卷积混响设备次数
    insert_convolution_rejects: u64,
    /// 因卷积混响池轨槽容量已满而未武装的设备数
    insert_convolution_capacity_drops: u64,
    /// 累计被**插入器件的磁带饱和级**处理过的帧数
    insert_tape_frames: u64,
    /// 因磁带饱和池轨槽容量已满而未武装的设备数
    insert_tape_capacity_drops: u64,
    /// 累计被**插入器件的乒乓延迟级**处理过的帧数
    insert_delay_frames: u64,
    /// 因延迟线采样率不匹配而未武装的修订次数
    insert_delay_rate_rejects: u64,
    /// 因乒乓延迟池轨槽容量已满而未武装的设备数
    insert_delay_capacity_drops: u64,
    /// ⭐ **主总线插入链**累计处理过的帧数（任务单 `#173`；与
    master_insert_frames: u64,
    /// ⭐ **lane 组链武装表**（逐件处理，期 5）：`(轨, 组首键, 通道条)`，
    armed_lane_strips: Box<[(EntityId, u8, Option<ChannelStrip>)]>,
    /// 本快照武装的 lane 组链条数（前 `n` 项有效，统一槽位计数）。
    armed_lane_slots: usize,
    /// **lane 混响延迟线池**：每统一槽位一台，构造期按初始快照采样率预分配
    lane_reverb_pool: Box<[Reverb]>,
    /// 本快照各统一槽位的 lane 混响是否武装（与 [`Self::armed_lane_strips`] 同下标）。
    armed_lane_reverbs: Box<[bool]>,
    /// **lane 采样延迟池**：每统一槽位一台，容量与轨池共用
    lane_sample_delay_pool: Box<[SampleDelay]>,
    /// 本快照各统一槽位的 lane 采样延迟是否武装。
    armed_lane_sample_delays: Box<[bool]>,
    /// **lane 卷积混响池**：每统一槽位一台，构造期占位 IR 建好（纪律同
    lane_conv_pool: Box<[ConvolutionReverb]>,
    /// 本快照各统一槽位的 lane 卷积是否武装。
    armed_lane_convs: Box<[bool]>,
    /// 每个统一槽位当前装着的 IR 内容标识（纪律同 [`Self::armed_conv_ir_hashes`]）。
    armed_lane_conv_ir_hashes: Box<[u64]>,
    /// **lane 磁带饱和池**：每统一槽位一台，构造期 `configure`（纪律同
    lane_tape_pool: Box<[TapeSaturation]>,
    /// 本快照各统一槽位的 lane 磁带饱和是否武装。
    armed_lane_tapes: Box<[bool]>,
    /// **lane 乒乓延迟池**：每统一槽位一台，构造期按初始快照采样率 `configure`
    lane_delay_pool: Box<[Delay]>,
    /// 本快照各统一槽位的 lane 乒乓延迟是否武装。
    armed_lane_delays: Box<[bool]>,
    /// 各统一槽位武装进去的 lane 延迟参数（与 [`Self::armed_delay_params`] 同一条理由）。
    armed_lane_delay_params: Box<[DelayParams]>,
    /// **lane 调制效果池**：每统一槽位一台，构造期按初始快照采样率建好（纪律同
    lane_modulation_pool: Box<[Modulation]>,
    /// 本快照各统一槽位的 lane 调制效果是否武装。
    armed_lane_modulations: Box<[bool]>,
    /// lane 软削波池（统一槽位同下标）。
    lane_clipper_pool: Box<[Clipper]>,
    /// 各统一槽位的 lane 软削波是否武装。
    armed_lane_clippers: Box<[bool]>,
    lane_amp_cab_pool: Box<[AmpCab]>,
    armed_lane_amp_cabs: Box<[bool]>,
    lane_multiband_pool: Box<[MultibandComp]>,
    armed_lane_multibands: Box<[bool]>,
    lane_deesser_pool: Box<[DeEsser]>,
    armed_lane_deessers: Box<[bool]>,
    lane_vocal_rider_pool: Box<[VocalRider]>,
    armed_lane_vocal_riders: Box<[bool]>,
    lane_vocal_shifter_pool: Box<[VocalShifter]>,
    armed_lane_vocal_shifters: Box<[bool]>,
    /// lane 噪声门池（统一槽位同下标）。
    lane_gate_pool: Box<[NoiseGate]>,
    /// 各统一槽位的 lane 噪声门是否武装。
    armed_lane_gates: Box<[bool]>,
    armed_track_stage_orders: Box<[(EntityId, StageOrderSlot)]>,
    armed_track_stage_order_slots: usize,
    armed_lane_stage_orders: Box<[StageOrderSlot]>,
    /// lane 砖墙限制器池（统一槽位同下标）。
    lane_limiter_pool: Box<[InsertLimiter]>,
    /// 各统一槽位的 lane 限制器是否武装。
    armed_lane_limiters: Box<[bool]>,
    /// lane 瞬态整形池（统一槽位同下标）。
    lane_transient_pool: Box<[TransientShaper]>,
    /// 各统一槽位的 lane 瞬态整形是否武装。
    armed_lane_transients: Box<[bool]>,
    /// 各统一槽位的 lane 瞬态整形参数。
    armed_lane_transient_params: Box<[TransientParams]>,
    /// lane 位压碎池（统一槽位同下标）。
    lane_crusher_pool: Box<[BitCrusher]>,
    /// 各统一槽位的 lane 位压碎是否武装。
    armed_lane_crushers: Box<[bool]>,
    /// 各统一槽位的 lane 位压碎参数。
    armed_lane_crusher_params: Box<[CrushParams]>,
    /// lane 梳状滤波器池（统一槽位同下标，立体声 `[L, R]`）。
    lane_comb_pool: Box<[[CombFilter; 2]]>,
    /// 各统一槽位的 lane 梳状滤波器是否武装。
    armed_lane_combs: Box<[bool]>,
    /// 各统一槽位的 lane 梳状滤波器参数。
    armed_lane_comb_params: Box<[CombParams]>,
    /// lane 噪声发生器池（统一槽位同下标）。
    lane_noise_pool: Box<[NoiseSource]>,
    /// 各统一槽位的 lane 噪声发生器是否武装。
    armed_lane_noises: Box<[bool]>,
    /// 各统一槽位的 lane 噪声发生器参数。
    armed_lane_noise_params: Box<[NoiseParams]>,
    /// ⭐ 本快照里**整轨 lane 化生效**的轨（武装期算好：组全武装 + 带链组
    lane_active_tracks: Box<[EntityId]>,
    /// [`Self::lane_active_tracks`] 的有效项数。
    lane_active_track_count: usize,
    /// **lane 组渲染暂存**（左/右）：组渲染与组链的工作缓冲，逐组复用
    lane_scratch: [f32; DEFAULT_BLOCK_FRAMES],
    /// [`Self::lane_scratch`] 的右声道。
    lane_scratch_r: [f32; DEFAULT_BLOCK_FRAMES],
    /// ⭐ **lane 键抽头池**（期 5）：`[槽位][帧]`，左右各一份（组渲染是立体声
    lane_key_taps_l: Box<[[f32; DEFAULT_BLOCK_FRAMES]]>,
    /// [`Self::lane_key_taps_l`] 的右声道。
    lane_key_taps_r: Box<[[f32; DEFAULT_BLOCK_FRAMES]]>,
    /// 本量子各 lane 抽头槽位是否已写满（`render_branch` 起点清零）。
    lane_key_tap_filled: Box<[bool]>,
    /// 见 [`EngineStats::lane_key_edges_declared`]。
    lane_key_edges_declared: u64,
    /// 见 [`EngineStats::lane_key_edges_evaluated`]。
    lane_key_edges_evaluated: u64,
    /// 见 [`EngineStats::lane_key_edges_unevaluated`]。
    lane_key_edges_unevaluated: u64,
    /// 见 [`EngineStats::lane_group_capacity_drops`]。
    lane_group_capacity_drops: u64,
    /// 见 [`EngineStats::insert_lane_multi_device_drops`]。
    insert_lane_multi_device_drops: u64,
    /// 见 [`EngineStats::lane_choke_fallbacks`]。
    lane_choke_fallbacks: u64,
    /// 见 [`EngineStats::lane_bus_fallbacks`]。
    lane_bus_fallbacks: u64,
    /// lane 组槽位容量丢弃的**上次已入账值**（内部记账，不进 `EngineStats`）：
    lane_group_drops_seen: u64,
    /// 见 [`EngineStats::lane_insert_frames`]。
    lane_insert_frames: u64,
    /// **实时侧参数目标表**（[`crate::param`]）：`SetParam` → 逐样本平滑的逐轨增益乘子。
    params: ParamTable,
    /// 当前快照的主总线身份（事件边界用来判定"这个地址本表不消费"）。
    armed_master: EntityId,
    /// 已按哪一份快照的采样率/块长设置过弹道系数。
    armed_revision: Option<u64>,
    quanta: u64,
    events_applied: u64,
    /// ⭐ 环音符事件的窃取/重触发次数（⭐ 与 `events_applied` 分开；⭐ 见 `EngineStats`）。
    note_steals: u64,
    /// ⭐ `NoteOff` 找不到匹配声部的次数（⭐ 合并口径；⭐ 见 `EngineStats`）。
    orphan_note_offs: u64,
    event_bulk_pops: u64,
    meter_frames: u64,
    meter_bulk_publishes: u64,
    meter_capacity_drops: u64,
    ftz: Option<FtzDazOutcome>,
    ftz_ready: bool,
    /// 与 [`EngineStats::quanta_per_second`] 同源（实时侧只写一次, 控制面只读）。
    armed_quanta_per_second: Option<f32>,
    /// 与 [`EngineStats::callback_time_budget_ns`] 同源：重武装时抓取的快照采样率
    armed_sample_rate: u32,
    /// 音频回调执行耗时直方图（T-FIX-2012351；音频线程独占，见 [`CallbackTimeHistogram`]）。
    callback_time: CallbackTimeHistogram,
    /// 与 [`EngineStats::scheduled_notes`] 同源（武装快照时抓取）。
    armed_scheduled_notes: u64,
    /// 与 [`EngineStats::note_schedule_drops`] 同源（武装快照时抓取）。
    armed_note_schedule_drops: u64,
}

impl EngineRuntime {
    /// 组装渲染驱动。
    pub fn reserve_sfx_slot(&mut self, sample_rate: u32, track: EntityId) {
        self.synth.reserve_track_slot(sample_rate, track);
    }

    /// 某轨的 SFZ 总线构造次数（判据读数；`None` ＝ 还没有该轨的槽）。
    #[must_use]
    pub fn sfz_bus_builds(&self, track: EntityId) -> Option<u64> {
        self.synth.sfz_bus_builds(track)
    }

    /// 配置实时多核并行子图调度池的工作线程数（`0` 表示纯单线程；仅应在控制线程调用）。
    pub fn set_parallel_workers(&mut self, workers: usize) {
        self.rt_pool = crate::rt_pool::RtSubgraphPool::new(workers);
    }

    /// 读取实时多核并行子图调度池的原子统计快照（零分配、无锁）。
    #[must_use]
    pub fn parallel_pool_stats(&self) -> crate::rt_pool::RtPoolStats {
        self.rt_pool.stats()
    }

    /// ⭐ 控制线程预热某轨的 SFZ 效果总线（转发给 [`SynthEngine::warm_sfz_buses`]）。
    pub fn warm_sfz_buses(
        &mut self,
        track: EntityId,
        plan: &crate::sfz_instrument::PreparedSfz,
        frames: usize,
    ) {
        self.synth.warm_sfz_buses(track, plan, frames);
    }

    /// 构造运行时（控制线程）：把快照读端、退役队列、事件端与各路镜像装起来。
    #[must_use]
    pub fn new(
        slot: &Arc<SnapshotSlot>,
        retire: RetireProducer,
        events: EventReceiver,
        meters: MeterPublisher,
    ) -> Self {
        *Self::new_boxed_with_track_slots(
            slot,
            retire,
            events,
            meters,
            crate::synth::DEFAULT_TRACK_SLOTS,
        )
    }

    /// ⭐ **装箱构造**：`size_of::<EngineRuntime>()`（本机 = `58752 B`）那一份值
    #[must_use]
    pub fn new_boxed(
        slot: &Arc<SnapshotSlot>,
        retire: RetireProducer,
        events: EventReceiver,
        meters: MeterPublisher,
    ) -> Box<Self> {
        Self::new_boxed_with_track_slots(
            slot,
            retire,
            events,
            meters,
            crate::synth::DEFAULT_TRACK_SLOTS,
        )
    }

    /// 与 [`Self::new_boxed`] 相同，但**显式指定声部池的轨道槽数**。
    pub fn new_boxed_with_track_slots(
        slot: &Arc<SnapshotSlot>,
        retire: RetireProducer,
        events: EventReceiver,
        meters: MeterPublisher,
        track_slots: usize,
    ) -> Box<Self> {
        let mut place = Box::<Self>::new_uninit();
        // SAFETY: `write_into` 的有效性前提由本函数满足（`place` 是堆上一块有效、对齐、
        // 未初始化的 `Self`），它写满全部字段；`Box::assume_init` 再把
        // `Box<MaybeUninit<Self>>` 变成 `Box<Self>`（⛔ 不搬值、⛔ 不复制）。
        unsafe {
            Self::write_into(
                place.as_mut_ptr(),
                slot,
                retire,
                events,
                meters,
                track_slots,
            );
            place.assume_init()
        }
    }

    /// 构造期**唯一的**字段写入点（[`Self::new`] 与 [`Self::new_boxed`] 共用）。
    unsafe fn write_into(
        dst: *mut Self,
        slot: &Arc<SnapshotSlot>,
        retire: RetireProducer,
        events: EventReceiver,
        meters: MeterPublisher,
        track_slots: usize,
    ) {
        let track_slots =
            track_slots.clamp(crate::synth::MIN_TRACK_SLOTS, crate::synth::MAX_TRACK_SLOTS);
        let armed_reverb_sample_rate = slot.current().sample_rate();
        let mut reverb_pool: Vec<Reverb> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            let mut reverb = Reverb::new();
            reverb.set_sample_rate(armed_reverb_sample_rate as f32);
            reverb_pool.push(reverb);
        }
        let reverb_pool = reverb_pool.into_boxed_slice();
        // SAFETY: `dst` 有效、对齐、未初始化；本字段（`@drained reverb_pool`）在此只写
        // 这一次，且发生在 `write_fields!` 的穷尽解构**之前** ⇒ 解构时它已初始化。
        unsafe {
            core::ptr::write(core::ptr::addr_of_mut!((*dst).reverb_pool), reverb_pool);
        }
        let armed_tape_sample_rate = armed_reverb_sample_rate;
        let mut tape_pool: Vec<TapeSaturation> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            let mut tape = TapeSaturation::new();
            tape.configure(armed_tape_sample_rate as f32);
            tape_pool.push(tape);
        }
        let tape_pool = tape_pool.into_boxed_slice();
        let mut clipper_pool: Vec<Clipper> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            let mut clipper = Clipper::new();
            clipper.configure(armed_reverb_sample_rate as f32);
            clipper_pool.push(clipper);
        }
        let clipper_pool = clipper_pool.into_boxed_slice();
        let amp_cab_pool = (0..INSERT_SLOTS)
            .map(|_| AmpCab::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let multiband_pool = (0..INSERT_SLOTS)
            .map(|_| MultibandComp::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let deesser_pool = (0..INSERT_SLOTS)
            .map(|_| DeEsser::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let max_pool_sr = armed_reverb_sample_rate.max(192_000) as f32;
        let vocal_rider_pool = (0..INSERT_SLOTS)
            .map(|_| {
                let mut rider = VocalRider::new(max_pool_sr);
                rider.set_sample_rate(armed_reverb_sample_rate as f32);
                rider
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let vocal_shifter_pool = (0..INSERT_SLOTS)
            .map(|_| {
                let mut shifter = VocalShifter::new(max_pool_sr);
                shifter.set_sample_rate(armed_reverb_sample_rate as f32);
                shifter
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let mut gate_pool: Vec<NoiseGate> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            gate_pool.push(NoiseGate::new(
                NoiseGateParams::default(),
                armed_reverb_sample_rate as f32,
            ));
        }
        let gate_pool = gate_pool.into_boxed_slice();
        let mut limiter_pool: Vec<InsertLimiter> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            limiter_pool.push(InsertLimiter::with_config(
                LimiterParams::default().config(armed_reverb_sample_rate as f32),
            ));
        }
        let limiter_pool = limiter_pool.into_boxed_slice();
        let transient_pool = vec![TransientShaper::new(); INSERT_SLOTS].into_boxed_slice();
        let crusher_pool = vec![BitCrusher::new(); INSERT_SLOTS].into_boxed_slice();
        let mut comb_pool: Vec<[CombFilter; 2]> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            let mut l = CombFilter::new();
            l.prepare(yeban_dsp::comb::MAX_SR);
            let mut r = CombFilter::new();
            r.prepare(yeban_dsp::comb::MAX_SR);
            comb_pool.push([l, r]);
        }
        let comb_pool = comb_pool.into_boxed_slice();
        let mut noise_pool: Vec<NoiseSource> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            noise_pool.push(NoiseSource::new(NoiseParams::default()));
        }
        let noise_pool = noise_pool.into_boxed_slice();
        let sample_delay_capacity = slot
            .current()
            .inserts()
            .values()
            .flat_map(|insert| insert.sample_delay())
            .map(|params| params.delay_samples)
            .chain(
                slot.current()
                    .lane_chains()
                    .values()
                    .flatten()
                    .flat_map(|group| group.insert().sample_delay())
                    .map(|params| params.delay_samples),
            )
            .max()
            .unwrap_or(0);
        let mut sample_delay_pool: Vec<SampleDelay> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            let mut device = SampleDelay::new();
            device.configure_with_capacity(armed_reverb_sample_rate as f32, sample_delay_capacity);
            sample_delay_pool.push(device);
        }
        let sample_delay_pool = sample_delay_pool.into_boxed_slice();
        let armed_delay_sample_rate = armed_reverb_sample_rate;
        let mut delay_pool: Vec<Delay> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            let mut delay = Delay::new();
            delay.configure(armed_delay_sample_rate as f32);
            delay_pool.push(delay);
        }
        let delay_pool = delay_pool.into_boxed_slice();
        let armed_conv_sample_rate = armed_reverb_sample_rate;
        let conv_placeholder_frames = crate::insert::convolution_ir_frames(armed_conv_sample_rate);
        let placeholder = vec![0.0f32; conv_placeholder_frames];
        let mut conv_pool: Vec<ConvolutionReverb> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            let mut conv = ConvolutionReverb::new();
            conv.set_sample_rate(armed_conv_sample_rate as f32);
            conv.set_impulse_response(&placeholder, &placeholder, &placeholder, &placeholder);
            conv_pool.push(conv);
        }
        let conv_pool = conv_pool.into_boxed_slice();
        let mut lane_reverb_pool: Vec<Reverb> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            let mut reverb = Reverb::new();
            reverb.set_sample_rate(armed_reverb_sample_rate as f32);
            lane_reverb_pool.push(reverb);
        }
        let lane_reverb_pool = lane_reverb_pool.into_boxed_slice();
        let mut lane_sample_delay_pool: Vec<SampleDelay> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            let mut device = SampleDelay::new();
            device.configure_with_capacity(armed_reverb_sample_rate as f32, sample_delay_capacity);
            lane_sample_delay_pool.push(device);
        }
        let lane_sample_delay_pool = lane_sample_delay_pool.into_boxed_slice();
        let mut lane_conv_pool: Vec<ConvolutionReverb> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            let mut conv = ConvolutionReverb::new();
            conv.set_sample_rate(armed_conv_sample_rate as f32);
            conv.set_impulse_response(&placeholder, &placeholder, &placeholder, &placeholder);
            lane_conv_pool.push(conv);
        }
        let lane_conv_pool = lane_conv_pool.into_boxed_slice();
        let mut lane_tape_pool: Vec<TapeSaturation> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            let mut tape = TapeSaturation::new();
            tape.configure(armed_reverb_sample_rate as f32);
            lane_tape_pool.push(tape);
        }
        let lane_tape_pool = lane_tape_pool.into_boxed_slice();
        let mut lane_delay_pool: Vec<Delay> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            let mut delay = Delay::new();
            delay.configure(armed_reverb_sample_rate as f32);
            lane_delay_pool.push(delay);
        }
        let lane_delay_pool = lane_delay_pool.into_boxed_slice();
        let mut lane_modulation_pool: Vec<Modulation> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            lane_modulation_pool.push(Modulation::new(armed_reverb_sample_rate as f32));
        }
        let lane_modulation_pool = lane_modulation_pool.into_boxed_slice();
        let mut lane_clipper_pool: Vec<Clipper> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            let mut clipper = Clipper::new();
            clipper.configure(armed_reverb_sample_rate as f32);
            lane_clipper_pool.push(clipper);
        }
        let lane_clipper_pool = lane_clipper_pool.into_boxed_slice();
        let lane_amp_cab_pool = (0..LANE_INSERT_SLOTS)
            .map(|_| AmpCab::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let lane_multiband_pool = (0..LANE_INSERT_SLOTS)
            .map(|_| MultibandComp::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let lane_deesser_pool = (0..LANE_INSERT_SLOTS)
            .map(|_| DeEsser::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let lane_vocal_rider_pool = (0..LANE_INSERT_SLOTS)
            .map(|_| {
                let mut rider = VocalRider::new(max_pool_sr);
                rider.set_sample_rate(armed_reverb_sample_rate as f32);
                rider
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let lane_vocal_shifter_pool = (0..LANE_INSERT_SLOTS)
            .map(|_| {
                let mut shifter = VocalShifter::new(max_pool_sr);
                shifter.set_sample_rate(armed_reverb_sample_rate as f32);
                shifter
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let mut lane_gate_pool: Vec<NoiseGate> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            lane_gate_pool.push(NoiseGate::new(
                NoiseGateParams::default(),
                armed_reverb_sample_rate as f32,
            ));
        }
        let lane_gate_pool = lane_gate_pool.into_boxed_slice();
        let mut lane_limiter_pool: Vec<InsertLimiter> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            lane_limiter_pool.push(InsertLimiter::with_config(
                LimiterParams::default().config(armed_reverb_sample_rate as f32),
            ));
        }
        let lane_limiter_pool = lane_limiter_pool.into_boxed_slice();
        let lane_transient_pool =
            vec![TransientShaper::new(); LANE_INSERT_SLOTS].into_boxed_slice();
        let lane_crusher_pool = vec![BitCrusher::new(); LANE_INSERT_SLOTS].into_boxed_slice();
        let mut lane_comb_pool: Vec<[CombFilter; 2]> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            let mut l = CombFilter::new();
            l.prepare(yeban_dsp::comb::MAX_SR);
            let mut r = CombFilter::new();
            r.prepare(yeban_dsp::comb::MAX_SR);
            lane_comb_pool.push([l, r]);
        }
        let lane_comb_pool = lane_comb_pool.into_boxed_slice();
        let mut lane_noise_pool: Vec<NoiseSource> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            lane_noise_pool.push(NoiseSource::new(NoiseParams::default()));
        }
        let lane_noise_pool = lane_noise_pool.into_boxed_slice();
        let mut modulation_pool: Vec<Modulation> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            modulation_pool.push(Modulation::new(armed_reverb_sample_rate as f32));
        }
        let modulation_pool = modulation_pool.into_boxed_slice();
        let params = ParamTable::with_slots(armed_reverb_sample_rate as f32, track_slots);
        let armed_master = slot.current().master();
        macro_rules! write_fields {
            (@drained $($drained:ident),*; $( put!($field:ident, $value:expr); )*) => {{
                $(
                    // SAFETY: 调用方是本函数 —— `dst` 有效、对齐、未初始化；每个字段名在
                    // 本清单里恰好出现一次（`@drained` 那一组由本函数别处各写一次）
                    // ⇒ 每次展开都只写一个字段，写满后 `*dst` 完整初始化。
                    unsafe {
                        core::ptr::write(core::ptr::addr_of_mut!((*dst).$field), $value)
                    };
                )*
                // ⭐ **编译期字段普查**：穷尽解构（⛔ 无 `..`）⇒ 本清单必须与
                // `struct EngineRuntime` 的字段**逐个对上**，否则这一行不编译（报
                // "pattern requires .. due to inaccessible fields"）。⚠ 照它的提示补 `..`
                // 就等于把本断言**关掉** ⇒ 正确修法是**把漏掉的字段写回清单**。
                // 全部绑定为 `_` ⇒ 只读：⛔ 不搬值、⛔ 不分配、⛔ 不改任何字段。
                // SAFETY: 上面已把**全部**字段各写一次（`@drained` 那一组由本函数别处
                // 各写一次）⇒ `*dst` 是一份合法、已初始化的 `Self` ⇒ 取共享引用合法。
                let Self { $($drained: _,)* $($field: _,)* } = unsafe { &*dst };
            }};
        }
        write_fields! {
            @drained reverb_pool;
            put!(snapshot, SnapshotReader::attach(slot, retire));
            put!(audition, None);
            put!(audition_active, false);
            put!(clip_launch_active, false);
            put!(clip_launch_started, false);
            put!(clip_launch_start_transport, false);
            put!(clip_launch_end_frame, None);
            put!(pending_launch, None);
            put!(scene_launches_applied, 0);
            put!(active_scene_id, None);
            put!(scene_slots_applied, 0);
            put!(pending_handoff, None);
            put!(handoffs_applied, 0);
            put!(events, events);
            put!(control_change, TrackControlChangeBank::new());
            put!(meters, meters);
            put!(block, AudioBlock::new());
            put!(
                band_solo,
                BandSoloFilter::new(armed_reverb_sample_rate as f32)
            );
            put!(monitor, Arc::new(MonitorControls::new()));
            put!(monitor_bypass, false);
            put!(monitor_smoothers, MonitorSmoothers::new(48_000.0));
            put!(input_monitor, Arc::new(InputMonitorControls::new()));
            put!(input_monitor_receiver, None);
            put!(input_monitor_handover, None);
            put!(input_monitor_retire, None);
            put!(input_monitor_staged, None);
            put!(input_monitor_pending_retire, None);
            put!(
                input_monitor_handover_stats,
                InputMonitorHandoverStats::default()
            );
            put!(scratch_events, [EngineEvent::IDLE; SCRATCH_EVENTS]);
            put!(scratch_meters, [MeterFrame::default(); SCRATCH_METERS]);
            put!(track_scratch, [0.0; DEFAULT_BLOCK_FRAMES]);
            put!(track_scratch_r, [0.0; DEFAULT_BLOCK_FRAMES]);
            put!(rt_pool, crate::rt_pool::RtSubgraphPool::auto());
            put!(
                parallel_scratch_l,
                vec![[0.0; DEFAULT_BLOCK_FRAMES]; crate::synth::MAX_PARALLEL_TRACK_JOBS]
                    .into_boxed_slice()
            );
            put!(
                parallel_scratch_r,
                vec![[0.0; DEFAULT_BLOCK_FRAMES]; crate::synth::MAX_PARALLEL_TRACK_JOBS]
                    .into_boxed_slice()
            );
            put!(
                routing_buses,
                vec![AudioBlock::new(); MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(
                node_stash,
                vec![AudioBlock::new(); MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(
                key_taps,
                vec![[0.0; DEFAULT_BLOCK_FRAMES]; MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(
                key_taps_r,
                vec![[0.0; DEFAULT_BLOCK_FRAMES]; MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(
                key_tap_filled,
                vec![false; MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(bank, MeterBank::new());
            put!(synth, SynthEngine::with_track_slots(48_000, track_slots));
            put!(
                transport,
                Transport::free_running(48_000, yeban_model::project::DEFAULT_BPM)
            );
            put!(transport_mirror, Arc::new(TransportMirror::new()));
            put!(stats_mirror, Arc::new(EngineStatsMirror::new()));
            put!(limiter, BusLimiter::new());
            put!(limiter_was_enabled, false);
            put!(
                pdc,
                CompensationBank::preallocated(PDC_SLOTS, MAX_PDC_DELAY_FRAMES)
            );
            put!(
                edge_pdc,
                EdgeBank::preallocated(PDC_SLOTS, MAX_PDC_DELAY_FRAMES)
            );
            put!(lane_pdc, LanePdcBank::preallocated());
            put!(pdc_unarmed_nodes, 0);
            put!(pdc_edge_unarmed_edges, 0);
            put!(pdc_edge_clamped_frames, 0);
            put!(pdc_clamped_frames, 0);
            put!(lane_pdc_unarmed_groups, 0);
            put!(lane_pdc_clamped_frames, 0);
            put!(
                phase_bank,
                PhaseBank::preallocated(PDC_SLOTS, MAX_PHASE_DELAY_FRAMES)
            );
            put!(phase_unarmed_nodes, 0);
            put!(phase_clamped_frames, 0);
            put!(pdc_alignment_frames, 0);
            put!(engine_output_latency_frames, 0);
            put!(xrun_count, 0);
            put!(max_gap_frames, 0);
            put!(armed_pan_law, PanLaw::default());
            put!(
                armed_pan_gains,
                vec![(EntityId::default(), 1.0f32, 1.0f32); MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(armed_pan_slots, 0);
            put!(
                armed_pan_l,
                vec![ParamSmoother::with_default_time(48_000.0); MAX_TRACK_SLOTS]
                    .into_boxed_slice()
            );
            put!(
                armed_pan_r,
                vec![ParamSmoother::with_default_time(48_000.0); MAX_TRACK_SLOTS]
                    .into_boxed_slice()
            );
            put!(
                armed_pan_armed,
                vec![false; MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(pan_automation_frames, 0);
            put!(stereo_track_frames, 0);
            put!(bus_insert_frames, 0);
            put!(pan_automation_value_rejects, 0);
            put!(pan_automation_resets, 0);
            put!(
                armed_sends,
                [(EntityId::default(), 1.0); SEND_SLOTS]
            );
            put!(armed_send_slots, 0);
            put!(
                armed_send_gain,
                core::array::from_fn(|_| ParamSmoother::with_default_time(48_000.0))
            );
            put!(armed_send_armed, [false; SEND_SLOTS]);
            put!(
                armed_send_replay,
                core::array::from_fn(|_| ParamSmoother::with_default_time(48_000.0))
            );
            put!(send_advanced, [false; SEND_SLOTS]);
            put!(send_automation_frames, 0);
            put!(send_automation_value_rejects, 0);
            put!(send_automation_resets, 0);
            put!(send_capacity_drops, 0);
            put!(armed_master_gain, 1.0);
            put!(armed_master_pan_left, 1.0);
            put!(armed_master_pan_right, 1.0);
            put!(
                armed_master_pan_l,
                ParamSmoother::with_default_time(48_000.0)
            );
            put!(
                armed_master_pan_r,
                ParamSmoother::with_default_time(48_000.0)
            );
            put!(armed_master_pan_armed, false);
            put!(master_pan_automation_frames, 0);
            put!(master_pan_automation_value_rejects, 0);
            put!(armed_metronome_enabled, false);
            put!(armed_metronome_ticks_per_beat, 0);
            put!(armed_metronome_beats_per_bar, 0);
            put!(armed_metronome_grid_digest, 0);
            put!(metronome, MetronomeVoice::new());
            put!(limiter_gain_reductions, 0);
            put!(limiter_max_reduction, 0.0);
            put!(limiter_current_reduction, 0.0);
            put!(
                armed_strips,
                vec![(EntityId::default(), None); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_insert_slots, 0);
            put!(strip_output_gain_events, 0);
            put!(strip_output_gain_value_rejects, 0);
            put!(
                armed_reverbs,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_reverb_slots, 0);
            put!(armed_reverb_sample_rate, armed_reverb_sample_rate);
            put!(reverb_scratch, [[0.0; DEFAULT_BLOCK_FRAMES]; 2]);
            put!(tape_pool, tape_pool);
            put!(clipper_pool, clipper_pool);
            put!(
                armed_clippers,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_clipper_slots, 0);
            put!(amp_cab_pool, amp_cab_pool);
            put!(
                armed_amp_cabs,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_amp_cab_slots, 0);
            put!(multiband_pool, multiband_pool);
            put!(
                armed_multibands,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_multiband_slots, 0);
            put!(deesser_pool, deesser_pool);
            put!(
                armed_deessers,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_deesser_slots, 0);
            put!(vocal_rider_pool, vocal_rider_pool);
            put!(
                armed_vocal_riders,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_vocal_rider_slots, 0);
            put!(vocal_shifter_pool, vocal_shifter_pool);
            put!(
                armed_vocal_shifters,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_vocal_shifter_slots, 0);
            put!(gate_pool, gate_pool);
            put!(
                armed_gates,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_gate_slots, 0);
            put!(limiter_pool, limiter_pool);
            put!(
                armed_limiters,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_limiter_slots, 0);
            put!(transient_pool, transient_pool);
            put!(
                armed_transients,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_transient_slots, 0);
            put!(
                armed_transient_params,
                vec![TransientParams::default(); INSERT_SLOTS].into_boxed_slice()
            );
            put!(crusher_pool, crusher_pool);
            put!(
                armed_crushers,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_crusher_slots, 0);
            put!(
                armed_crusher_params,
                vec![CrushParams::default(); INSERT_SLOTS].into_boxed_slice()
            );
            put!(comb_pool, comb_pool);
            put!(
                armed_combs,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_comb_slots, 0);
            put!(
                armed_comb_params,
                vec![CombParams::default(); INSERT_SLOTS].into_boxed_slice()
            );
            put!(noise_pool, noise_pool);
            put!(
                armed_noises,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_noise_slots, 0);
            put!(
                armed_noise_params,
                vec![NoiseParams::default(); INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_tapes,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_tape_slots, 0);
            put!(armed_tape_sample_rate, armed_tape_sample_rate);
            put!(tape_io, [[0.0; DEFAULT_BLOCK_FRAMES]; 2]);
            put!(tape_upsampled, [0.0; 2 * DEFAULT_BLOCK_FRAMES]);
            put!(
                tape_scratch,
                [0.0; OS_TAPS - 1 + 2 * DEFAULT_BLOCK_FRAMES]
            );
            put!(sample_delay_pool, sample_delay_pool);
            put!(
                armed_sample_delays,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_sample_delay_slots, 0);
            put!(sample_delay_capacity, sample_delay_capacity);
            put!(conv_pool, conv_pool);
            put!(
                armed_convs,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_conv_slots, 0);
            put!(armed_conv_ir_hashes, vec![0u64; INSERT_SLOTS].into_boxed_slice());
            put!(armed_conv_sample_rate, armed_conv_sample_rate);
            put!(conv_scratch, [0.0; 2 * DEFAULT_BLOCK_FRAMES]);
            put!(delay_pool, delay_pool);
            put!(
                armed_delays,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_delay_slots, 0);
            put!(armed_delay_sample_rate, armed_delay_sample_rate);
            put!(
                armed_delay_params,
                vec![DelayParams::default(); INSERT_SLOTS].into_boxed_slice()
            );
            put!(delay_scratch, [[0.0; DEFAULT_BLOCK_FRAMES]; 2]);
            put!(modulation_pool, modulation_pool);
            put!(
                armed_modulations,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_modulation_slots, 0);
            put!(insert_gain_reductions, 0);
            put!(insert_max_reduction_db, 0.0);
            put!(insert_current_reduction_db, 0.0);
            put!(insert_detector_level_db, None);
            put!(insert_strip_frames, 0);
            put!(insert_strip_capacity_drops, 0);
            put!(insert_reverb_frames, 0);
            put!(insert_reverb_rate_rejects, 0);
            put!(insert_reverb_capacity_drops, 0);
            put!(insert_sample_delay_frames, 0);
            put!(insert_sample_delay_capacity_rejects, 0);
            put!(insert_sample_delay_capacity_drops, 0);
            put!(insert_convolution_frames, 0);
            put!(insert_convolution_rejects, 0);
            put!(insert_convolution_capacity_drops, 0);
            put!(insert_tape_frames, 0);
            put!(insert_tape_capacity_drops, 0);
            put!(insert_delay_frames, 0);
            put!(insert_delay_rate_rejects, 0);
            put!(insert_delay_capacity_drops, 0);
            put!(master_insert_frames, 0);
            put!(
                armed_lane_strips,
                vec![(EntityId::default(), 0u8, None); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_lane_slots, 0);
            put!(lane_reverb_pool, lane_reverb_pool);
            put!(
                armed_lane_reverbs,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_sample_delay_pool, lane_sample_delay_pool);
            put!(
                armed_lane_sample_delays,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_conv_pool, lane_conv_pool);
            put!(
                armed_lane_convs,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_lane_conv_ir_hashes,
                vec![0u64; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_tape_pool, lane_tape_pool);
            put!(
                armed_lane_tapes,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_delay_pool, lane_delay_pool);
            put!(
                armed_lane_delays,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_lane_delay_params,
                vec![DelayParams::default(); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_modulation_pool, lane_modulation_pool);
            put!(
                armed_lane_modulations,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_clipper_pool, lane_clipper_pool);
            put!(
                armed_lane_clippers,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_amp_cab_pool, lane_amp_cab_pool);
            put!(
                armed_lane_amp_cabs,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_multiband_pool, lane_multiband_pool);
            put!(
                armed_lane_multibands,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_deesser_pool, lane_deesser_pool);
            put!(
                armed_lane_deessers,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_vocal_rider_pool, lane_vocal_rider_pool);
            put!(
                armed_lane_vocal_riders,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_vocal_shifter_pool, lane_vocal_shifter_pool);
            put!(
                armed_lane_vocal_shifters,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_gate_pool, lane_gate_pool);
            put!(
                armed_lane_gates,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_track_stage_orders,
                vec![(EntityId::default(), (CANONICAL_INSERT_STAGES, 0)); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_track_stage_order_slots, 0);
            put!(
                armed_lane_stage_orders,
                vec![(CANONICAL_INSERT_STAGES, CANONICAL_INSERT_STAGES.len() as u8); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_limiter_pool, lane_limiter_pool);
            put!(
                armed_lane_limiters,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_transient_pool, lane_transient_pool);
            put!(
                armed_lane_transients,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_lane_transient_params,
                vec![TransientParams::default(); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_crusher_pool, lane_crusher_pool);
            put!(
                armed_lane_crushers,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_lane_crusher_params,
                vec![CrushParams::default(); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_comb_pool, lane_comb_pool);
            put!(
                armed_lane_combs,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_lane_comb_params,
                vec![CombParams::default(); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_noise_pool, lane_noise_pool);
            put!(
                armed_lane_noises,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_lane_noise_params,
                vec![NoiseParams::default(); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                lane_active_tracks,
                vec![EntityId::default(); MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(lane_active_track_count, 0);
            put!(lane_scratch, [0.0; DEFAULT_BLOCK_FRAMES]);
            put!(lane_scratch_r, [0.0; DEFAULT_BLOCK_FRAMES]);
            put!(
                lane_key_taps_l,
                vec![[0.0; DEFAULT_BLOCK_FRAMES]; LANE_KEY_TAP_SLOTS].into_boxed_slice()
            );
            put!(
                lane_key_taps_r,
                vec![[0.0; DEFAULT_BLOCK_FRAMES]; LANE_KEY_TAP_SLOTS].into_boxed_slice()
            );
            put!(
                lane_key_tap_filled,
                vec![false; LANE_KEY_TAP_SLOTS].into_boxed_slice()
            );
            put!(lane_key_edges_declared, 0);
            put!(lane_key_edges_evaluated, 0);
            put!(lane_key_edges_unevaluated, 0);
            put!(lane_group_capacity_drops, 0);
            put!(insert_lane_multi_device_drops, 0);
            put!(lane_choke_fallbacks, 0);
            put!(lane_bus_fallbacks, 0);
            put!(lane_group_drops_seen, 0);
            put!(lane_insert_frames, 0);
            put!(params, params);
            put!(armed_master, armed_master);
            put!(armed_revision, None);
            put!(quanta, 0);
            put!(events_applied, 0);
            put!(note_steals, 0);
            put!(orphan_note_offs, 0);
            put!(event_bulk_pops, 0);
            put!(meter_frames, 0);
            put!(meter_bulk_publishes, 0);
            put!(meter_capacity_drops, 0);
            put!(ftz, None);
            put!(ftz_ready, false);
            put!(armed_quanta_per_second, None);
            put!(armed_sample_rate, 0);
            put!(callback_time, CallbackTimeHistogram::default());
            put!(armed_scheduled_notes, 0);
            put!(armed_note_schedule_drops, 0);
        }
        // 先发布一次初值：控制面在**第一次量子之前**就能读到"Playing / tick 0"，
        // 而不是一个与引擎实际状态不符的冷值（`TransportReading::cold`）。
        // SAFETY: 上面已把**全部**字段各写一次 ⇒ `*dst` 现在是一份合法、已初始化的
        // `EngineRuntime` ⇒ 取共享引用合法（`publish` 只读这两个字段）。
        let runtime: &Self = unsafe { &*dst };
        runtime.transport.publish(&runtime.transport_mirror);
        let cold = runtime.stats();
        runtime.stats_mirror.publish(&cold);
    }

    /// 挂上 A/B 盲听的**第二份可渲染版本**（[ARCH-RT-005] 片 1：**只持有**）。
    pub fn attach_audition_branch(&mut self, slot: &Arc<SnapshotSlot>, retire: RetireProducer) {
        self.audition = Some(AuditionBranch::attach(slot, retire));
    }

    /// 是否已挂上第二份可渲染版本（判据用它证明「管道不是死代码」）。
    #[must_use]
    pub fn has_audition_branch(&self) -> bool {
        self.audition.is_some()
    }

    /// **开始试听**（[ARCH-RT-005] 片 2b 的**准入判定**）。
    pub fn begin_audition(
        &mut self,
        proposal: &Arc<EngineSnapshot>,
        main_automation: AutomationTargets,
        proposal_automation: AutomationTargets,
    ) -> Result<(), AuditionRefusal> {
        let main = match self.snapshot.held() {
            Some(main) => Arc::clone(main),
            None => return Err(AuditionRefusal::NoMainSnapshot),
        };
        if let Some(reason) =
            audition_topology_mismatch(&main, proposal, main_automation, proposal_automation)
        {
            return Err(reason);
        }
        let sample_rate = proposal.sample_rate();
        let position_frames = self.transport.position_frames();
        let preroll = crate::mixer::audition_preroll_frames(sample_rate as f32) as u64;
        let mut tick = next_beat_tick(self.transport.position_ticks());
        while self
            .transport
            .frames_for_tick(tick)
            .saturating_sub(position_frames)
            < preroll
        {
            tick = next_beat_tick(tick);
        }
        let switch_frame = self.transport.frames_for_tick(tick);
        if let Some(branch) = self.audition.as_mut() {
            branch.prepare(sample_rate, switch_frame, position_frames);
        }
        self.audition_active = true;
        Ok(())
    }

    /// ⭐ 控制路径：**武装一次量化场景启动**（照 [`Self::begin_audition`] 的形状）。
    pub fn queue_scene_launch(
        &mut self,
        scene_id: Option<yeban_model::EntityId>,
        tempo_bpm: f64,
        quantization: yeban_model::LaunchQuantization,
        time_signature: yeban_model::TimeSignature,
    ) {
        let bar_grid = self
            .snapshot
            .begin_block()
            .and_then(|snapshot| snapshot.bar_grid());
        arm_scene_launch(
            &self.transport,
            &mut self.pending_launch,
            scene_id,
            tempo_bpm,
            quantization,
            time_signature,
            bar_grid,
        );
        self.snapshot.end_block();
    }

    /// ⭐ 控制路径：**取消**尚未生效的启动（幂等；⛔ 已生效的不受影响）。
    pub fn cancel_scene_launch(&mut self) {
        self.pending_launch = None;
    }

    /// ⭐ 控制路径：**回编曲**（`HandoffToTimeline` 的直接本体）。
    pub fn handoff_to_timeline(&mut self, at_tick: u64) {
        arm_or_apply_handoff(
            &self.transport,
            &mut self.pending_handoff,
            &mut self.active_scene_id,
            &mut self.handoffs_applied,
            at_tick,
        );
    }

    /// ⭐ 控制路径：**取消**尚未生效的回编曲（幂等；⛔ 已生效的不受影响）。
    pub fn cancel_handoff(&mut self) {
        self.pending_handoff = None;
    }

    /// ⭐ 频段独奏（Songmap follow-ons (a)）：设定监听总线的独奏频段。
    pub fn set_band_solo(&mut self, band: Option<u8>) {
        self.band_solo.set_band(band.map(usize::from));
    }

    /// 当前独奏的频段（`None` = 未激活，直通）。读口：控制面显示独奏态用。
    #[must_use]
    pub fn band_solo(&self) -> Option<u8> {
        self.band_solo.band().map(|band| band as u8)
    }

    /// 控制室监听开关的共享句柄（T-FIX-190）。
    #[must_use]
    pub const fn monitor_controls(&self) -> &Arc<MonitorControls> {
        &self.monitor
    }

    /// 当前这一代的 MIDI CC 会话表（只读快照；`Copy`，144 B）。
    #[must_use]
    pub const fn control_change_state(&self) -> ControlChangeState {
        *self.control_change.global()
    }

    /// 把宿主持有的 CC 会话表恢复到这一代运行时（T-FIX-2003135）。
    pub fn restore_control_change_state(&mut self, state: ControlChangeState) {
        self.control_change.restore_global(state);
    }

    /// ⭐ 逐轨 CC 读数（HD-65：本轨优先，否则回退到会话级全局 CC）。
    #[must_use]
    pub fn track_control_change(&self, track: EntityId, controller: u8) -> Option<u8> {
        self.control_change.received_for(track, controller)
    }

    /// ⭐ 逐轨 CC 是否已 armed（HD-65）。
    #[must_use]
    pub fn track_control_change_armed(&self, track: EntityId) -> bool {
        self.control_change.is_armed_for(track)
    }

    /// 离线渲染旁通（T-FIX-190）：`true` ⇒ `process_quantum` 跳过监听级。
    pub fn set_monitor_bypass(&mut self, bypass: bool) {
        self.monitor_bypass = bypass;
    }

    /// 当前旁通值（判据读口）。
    #[must_use]
    pub const fn monitor_bypass(&self) -> bool {
        self.monitor_bypass
    }

    /// 输入监听的共享句柄（T-FIX-2005372）。
    #[must_use]
    pub const fn input_monitor_controls(&self) -> &Arc<InputMonitorControls> {
        &self.input_monitor
    }

    /// 输入监听的状态（判据读口；控制面读口在宿主侧）。
    #[must_use]
    pub fn input_monitor_status(&self) -> InputMonitorStatus {
        let (enabled, armed, _, lost) = self.input_monitor.snapshot();
        if lost {
            InputMonitorStatus::DeviceLost
        } else if !enabled {
            InputMonitorStatus::Disabled
        } else if !armed || self.input_monitor_receiver.is_none() {
            InputMonitorStatus::Idle
        } else {
            InputMonitorStatus::Active
        }
    }

    /// 把输入监听抽头的接收端装进运行时（T-FIX-2005372）。
    pub fn attach_input_monitor_receiver(&mut self, receiver: RecordReceiver) {
        self.input_monitor_receiver = Some(receiver);
    }

    /// 把输入监听抽头的接收端从运行时取回来（换代时宿主用；`None` ⇒ 没装过）。
    pub fn take_input_monitor_receiver(&mut self) -> Option<RecordReceiver> {
        self.input_monitor_receiver.take()
    }

    /// 把输入监听交接面装进运行时（T-FIX-2005449）。
    pub fn attach_input_monitor_handover(
        &mut self,
        consumer: InputMonitorHandoverConsumer,
        retire: InputMonitorRetireProducer,
    ) {
        self.input_monitor_handover = Some(consumer);
        self.input_monitor_retire = Some(retire);
    }

    /// 把输入监听交接件从运行时取回来（换代时宿主用；`None` ⇒ 没装过交接面）。
    pub fn take_input_monitor_handover(&mut self) -> Option<InputMonitorHandoverCarry> {
        if self.input_monitor_handover.is_none() || self.input_monitor_retire.is_none() {
            return None;
        }
        Some(InputMonitorHandoverCarry {
            consumer: self
                .input_monitor_handover
                .take()
                .expect("上面已判交接面在场"),
            retire: self
                .input_monitor_retire
                .take()
                .expect("上面已判退役面在场"),
            staged: self.input_monitor_staged.take(),
            pending_retire: self.input_monitor_pending_retire.take(),
        })
    }

    /// 输入监听交接的累计计数（控制面读口；设备腿上读镜像里的同一份数）。
    #[must_use]
    pub const fn input_monitor_handover_stats(&self) -> InputMonitorHandoverStats {
        self.input_monitor_handover_stats
    }

    /// 输入监听交接：把控制面投递的新接收端在量子边界装进运行时（T-FIX-2005449）。
    fn install_pending_input_monitor_receivers(&mut self) {
        if self.input_monitor_handover.is_none() {
            return;
        }
        if let Some(old) = self.input_monitor_pending_retire.take()
            && !self.try_retire_input_monitor_receiver(old)
        {
            return;
        }
        for _ in 0..4 {
            let Some(rx) = self
                .input_monitor_handover
                .as_mut()
                .and_then(InputMonitorHandoverConsumer::take)
            else {
                break;
            };
            if let Some(mut prev) = self.input_monitor_staged.replace(rx) {
                let stale = discard_input_monitor(&mut prev);
                self.input_monitor_handover_stats.stale_frames_discarded = self
                    .input_monitor_handover_stats
                    .stale_frames_discarded
                    .saturating_add(stale as u64);
                if !self.try_retire_input_monitor_receiver(prev) {
                    return;
                }
            }
        }
        if self.input_monitor_pending_retire.is_some() {
            return;
        }
        let new = some_or_return!(self.input_monitor_staged.take());
        if let Some(mut old) = self.input_monitor_receiver.take() {
            let stale = discard_input_monitor(&mut old);
            self.input_monitor_handover_stats.stale_frames_discarded = self
                .input_monitor_handover_stats
                .stale_frames_discarded
                .saturating_add(stale as u64);
            if !self.try_retire_input_monitor_receiver(old) {
                self.input_monitor_staged = Some(new);
                return;
            }
        }
        self.input_monitor_receiver = Some(new);
        self.input_monitor_handover_stats.installed = self
            .input_monitor_handover_stats
            .installed
            .saturating_add(1);
    }

    /// 把一份旧接收端推进退役环；环满（或没接退役通道）⇒ 暂存进 `pending_retire`、返回 `false`。
    fn try_retire_input_monitor_receiver(&mut self, receiver: RecordReceiver) -> bool {
        match self.input_monitor_retire.as_mut() {
            Some(producer) => match producer.retire(receiver) {
                Ok(()) => {
                    self.input_monitor_handover_stats.retired =
                        self.input_monitor_handover_stats.retired.saturating_add(1);
                    true
                }
                Err(rtrb::PushError::Full(returned)) => {
                    self.input_monitor_pending_retire = Some(returned);
                    false
                }
            },
            None => {
                self.input_monitor_pending_retire = Some(receiver);
                false
            }
        }
    }

    /// 当前是否有排队的场景启动。
    #[must_use]
    pub const fn has_pending_scene_launch(&self) -> bool {
        self.pending_launch.is_some()
    }

    /// ⭐ 累计**真的生效**过的场景启动次数。
    #[must_use]
    pub const fn scene_launches_applied(&self) -> u64 {
        self.scene_launches_applied
    }

    /// ⭐ T-FIX-2004761（返工 T-FIX-822）：最近一次场景启动应用的**整行槽位数**
    #[must_use]
    pub const fn scene_slots_applied(&self) -> u64 {
        self.scene_slots_applied
    }

    /// ⭐ T-FIX-2004761：最近一次场景启动的 id（未启动过 ⇒ `None`；取消不重置）。
    #[must_use]
    pub const fn active_scene_id(&self) -> Option<yeban_model::EntityId> {
        self.active_scene_id
    }

    /// ⭐ T-FIX-2004761：最近一次场景启动的整行槽位（轨道 → 摆放；未启动过 ⇒ 空）。
    #[must_use]
    pub fn active_scene_slots(
        &self,
    ) -> std::collections::BTreeMap<yeban_model::EntityId, yeban_model::EntityId> {
        match self.active_scene_id {
            Some(scene_id) => self
                .snapshot
                .held()
                .and_then(|current| current.scene_slots(&scene_id))
                .cloned()
                .unwrap_or_default(),
            None => std::collections::BTreeMap::new(),
        }
    }

    /// ⭐ T-FIX-2012326：当前播放权归属（由 `active_scene_id` 派生；未启动过场景 ⇒
    #[must_use]
    pub fn playback_owner(&self) -> yeban_model::PlaybackOwner {
        match self.active_scene_id {
            Some(scene_id) => yeban_model::PlaybackOwner::SessionScene(scene_id),
            None => yeban_model::PlaybackOwner::Timeline,
        }
    }

    /// ⭐ T-FIX-2012326：累计**真的生效**过的回编曲次数（幂等见证）。
    #[must_use]
    pub const fn handoffs_applied(&self) -> u64 {
        self.handoffs_applied
    }

    /// 结束试听（幂等；不分配）。逐格激发的读数一并清掉（同一根第二分支）。
    pub fn end_audition(&mut self) {
        self.audition_active = false;
        self.clip_launch_active = false;
        self.clip_launch_started = false;
        self.clip_launch_start_transport = false;
        self.clip_launch_end_frame = None;
    }

    /// ⭐ 控制路径：**武装一次逐格片段激发**（与 [`Self::begin_audition`] 共用
    pub fn begin_clip_launch(
        &mut self,
        switch_tick: u64,
        end_tick: u64,
        time_signature: yeban_model::TimeSignature,
        start_transport: bool,
    ) -> Result<(), ClipLaunchRefusal> {
        if self.audition.is_none() {
            return Err(ClipLaunchRefusal::NoBranch);
        }
        if self.audition_active || self.clip_launch_active {
            return Err(ClipLaunchRefusal::Busy);
        }
        let position_frames = self.transport.position_frames();
        let switch_frame = self.transport.frames_for_tick(switch_tick);
        let end_frame = if start_transport {
            switch_frame.saturating_add(self.transport.frames_for_tick(end_tick))
        } else {
            self.transport.frames_for_tick(end_tick)
        };
        if end_frame <= switch_frame {
            return Err(ClipLaunchRefusal::EmptySpan);
        }
        let sample_rate = self
            .snapshot
            .held()
            .map_or(48_000, |snapshot| snapshot.sample_rate());
        if let Some(branch) = self.audition.as_mut() {
            branch.prepare(sample_rate, switch_frame, position_frames);
        }
        self.audition_active = true;
        self.clip_launch_active = true;
        self.clip_launch_started = false;
        self.clip_launch_start_transport = start_transport;
        self.clip_launch_end_frame = Some(end_frame);
        let _ = time_signature; // 边界已由控制面按同一拍号算好；这里只用绝对 tick。
        Ok(())
    }

    /// 逐格激发是否正在进行（宿主/判据读口；⛔ 不是"已排队"）。
    #[must_use]
    pub const fn is_clip_launching(&self) -> bool {
        self.clip_launch_active
    }

    /// 本次逐格激发的结束帧（`None` ＝ 没有进行中的激发）。
    #[must_use]
    pub const fn clip_launch_end_frame(&self) -> Option<u64> {
        self.clip_launch_end_frame
    }

    /// 试听是否已开始。
    #[must_use]
    pub const fn is_auditioning(&self) -> bool {
        self.audition_active
    }

    /// 走带口径：**距下一拍**还有多少帧（与试听是否已开始无关）。
    #[must_use]
    pub fn frames_until_audition_switch(&self) -> u64 {
        self.transport.frames_until_audition_switch()
    }

    /// 本次试听**已存下的**倒计时（`None` ＝ 未挂第二分支）。
    #[must_use]
    pub fn audition_frames_until_switch(&self) -> Option<u64> {
        self.audition
            .as_ref()
            .map(AuditionBranch::frames_until_switch)
    }

    /// 第二分支**真的被渲染过**的块数（`None` ＝ 未挂上）。空闲时必须恒为 `0`。
    #[must_use]
    pub fn audition_blocks_read(&self) -> Option<u64> {
        self.audition.as_ref().map(AuditionBranch::blocks_read)
    }

    /// 本次试听的**绝对切换帧**（`None` ＝ 还没挂第二分支；`0` ＝ 还没开始过）。
    #[must_use]
    pub fn audition_switch_frame(&self) -> Option<u64> {
        self.audition.as_ref().map(AuditionBranch::switch_frame)
    }

    /// 第二分支当前持有的快照修订号（`None` ＝ 未挂上）。
    #[must_use]
    pub fn audition_held_revision(&self) -> Option<u64> {
        self.audition
            .as_ref()
            .and_then(AuditionBranch::held_revision)
    }

    /// 累计统计的**跨线程只读镜像**（构造期建好；`Arc` 的一份克隆）。
    #[must_use]
    pub fn stats_mirror(&self) -> Arc<EngineStatsMirror> {
        Arc::clone(&self.stats_mirror)
    }

    /// 处理一个（可能是任意长度的）输出缓冲：按 [`DEFAULT_BLOCK_FRAMES`] 切成整量子。
    pub fn process_quantum(&mut self, output: &mut [f32], channels: u16) {
        let started = std::time::Instant::now();
        self.arm_fpu_once();
        self.install_pending_input_monitor_receivers();
        let channels = usize::from(channels.max(1));
        let total_frames = output.len() / channels;
        let mut offset = 0usize;
        while offset < total_frames {
            let frames = (total_frames - offset).min(DEFAULT_BLOCK_FRAMES);
            self.render_block(frames);
            let (left, right) = self.block.stereo_mut();
            let n = frames.min(left.len());
            self.band_solo
                .process_in_place(&mut left[..n], &mut right[..n]);
            if !self.monitor_bypass {
                let (mon_enabled, mon_armed, mon_gain, mon_lost) = self.input_monitor.snapshot();
                if let Some(receiver) = self.input_monitor_receiver.as_mut() {
                    if mon_enabled && mon_armed && !mon_lost {
                        let smoother = self.monitor_smoothers.input_gain_smoother(mon_gain);
                        let _ = drain_input_monitor_smoothed(
                            receiver,
                            &mut left[..n],
                            &mut right[..n],
                            n,
                            smoother,
                        );
                    } else {
                        let _ = discard_input_monitor(receiver);
                    }
                }
                let (bus, bus_gain, bus_mute) = self.monitor.snapshot_bus();
                let (dim, mono, side) = self.monitor.snapshot();
                self.monitor_smoothers.apply(
                    &mut left[..n],
                    &mut right[..n],
                    bus,
                    bus_gain,
                    bus_mute,
                    dim,
                    mono,
                    side,
                );
            }
            if channels == 2 {
                for (frame, pair) in output[offset * 2..(offset + n) * 2]
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .enumerate()
                {
                    pair[0] = left[frame];
                    pair[1] = right[frame];
                }
            } else if channels == 1 {
                for frame in 0..frames {
                    let left_s = self.block.get(0, frame).unwrap_or(0.0);
                    let right_s = self.block.get(1, frame).unwrap_or(0.0);
                    output[offset + frame] = (left_s + right_s) * 0.5;
                }
            } else {
                for frame in 0..frames {
                    let base = (offset + frame) * channels;
                    for channel in 0..channels {
                        let sample = self.block.get(channel, frame).unwrap_or(0.0);
                        output[base + channel] = sample;
                    }
                }
            }
            offset += frames;
        }
        let elapsed_ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.record_callback_time(elapsed_ns, total_frames);
        let stats = self.stats();
        self.stats_mirror.publish(&stats);
    }

    /// **记录一次音频回调时间戳跳跃**（设备腿的数据回调线程调用）。
    pub fn record_callback_gap(&mut self, gap_frames: u64) {
        if gap_frames == 0 {
            return;
        }
        self.xrun_count = self.xrun_count.saturating_add(1);
        if gap_frames > self.max_gap_frames {
            self.max_gap_frames = gap_frames;
        }
    }

    /// **记录一次音频回调的执行耗时**（T-FIX-2012351；`process_quantum` 出口调用）。
    pub fn record_callback_time(&mut self, elapsed_ns: u64, frames: usize) {
        self.callback_time
            .record(elapsed_ns, frames, self.armed_sample_rate);
    }

    /// 音频回调执行耗时直方图的当前快照（`Copy`；诊断/判据用）。
    #[must_use]
    pub fn callback_time_histogram(&self) -> CallbackTimeHistogram {
        self.callback_time
    }

    /// 当前累计统计（**只读快照**：无锁、零分配；读它不会影响渲染路径）。
    #[must_use]
    pub fn stats(&self) -> EngineStats {
        let retire = self.snapshot.retire_accounting();
        let synth_stats = self.synth.stats_summary();
        let pool_stats = self.rt_pool.stats();
        let dfd_stats = crate::dfd::DfdStreamer::shared_stats_if_initialized();
        EngineStats {
            quanta: self.quanta,
            events_applied: self.events_applied,
            note_steals: self.note_steals,
            orphan_note_offs: self.orphan_note_offs,
            snapshot_switches: self.snapshot.switches(),
            scene_launches_applied: self.scene_launches_applied,
            scene_slots_applied: self.scene_slots_applied,
            event_bulk_pops: self.event_bulk_pops,
            meter_frames: self.meter_frames,
            meter_bulk_publishes: self.meter_bulk_publishes,
            meter_capacity_drops: self
                .meter_capacity_drops
                .saturating_add(self.bank.capacity_drops()),
            meter_dropped_frames: self.meters.dropped(),
            ftz: self.ftz,
            rendered_samples: self.synth.position(),
            scheduled_notes: self.armed_scheduled_notes,
            note_schedule_drops: self.armed_note_schedule_drops,
            voice_steals: synth_stats.voice_steals,
            track_drops: self.synth.track_drops(),
            notes_triggered: self.synth.notes_triggered(),
            poly_notes_triggered: synth_stats.poly_notes_triggered,
            poly_active_voices: synth_stats.poly_active_voices,
            limiter_gain_reductions: self.limiter_gain_reductions,
            limiter_max_reduction: self.limiter_max_reduction,
            limiter_current_reduction: self.limiter_current_reduction,
            insert_gain_reductions: self.insert_gain_reductions,
            insert_max_reduction_db: self.insert_max_reduction_db,
            insert_current_reduction_db: self.insert_current_reduction_db,
            insert_detector_level_db: self.insert_detector_level_db,
            insert_strip_frames: self.insert_strip_frames,
            insert_strip_capacity_drops: self.insert_strip_capacity_drops,
            insert_reverb_frames: self.insert_reverb_frames,
            insert_reverb_rate_rejects: self.insert_reverb_rate_rejects,
            insert_reverb_capacity_drops: self.insert_reverb_capacity_drops,
            insert_sample_delay_frames: self.insert_sample_delay_frames,
            insert_sample_delay_capacity_rejects: self.insert_sample_delay_capacity_rejects,
            insert_sample_delay_capacity_drops: self.insert_sample_delay_capacity_drops,
            insert_convolution_frames: self.insert_convolution_frames,
            insert_convolution_rejects: self.insert_convolution_rejects,
            insert_convolution_capacity_drops: self.insert_convolution_capacity_drops,
            insert_tape_frames: self.insert_tape_frames,
            insert_tape_capacity_drops: self.insert_tape_capacity_drops,
            insert_delay_frames: self.insert_delay_frames,
            insert_delay_rate_rejects: self.insert_delay_rate_rejects,
            insert_delay_capacity_drops: self.insert_delay_capacity_drops,
            master_insert_frames: self.master_insert_frames,
            stereo_track_frames: self.stereo_track_frames,
            bus_insert_frames: self.bus_insert_frames,
            lane_key_edges_declared: self.lane_key_edges_declared,
            lane_key_edges_evaluated: self.lane_key_edges_evaluated,
            lane_key_edges_unevaluated: self.lane_key_edges_unevaluated,
            lane_group_capacity_drops: self.lane_group_capacity_drops,
            insert_lane_multi_device_drops: self.insert_lane_multi_device_drops,
            lane_choke_fallbacks: self.lane_choke_fallbacks,
            lane_bus_fallbacks: self.lane_bus_fallbacks,
            lane_insert_frames: self.lane_insert_frames,
            param_gain_frames: self.params.gain_frames(),
            param_master_gain_frames: self.params.master_gain_frames(),
            param_gain_rejects: self.params.rejections(),
            param_unmapped_events: self.params.unmapped(),
            param_capacity_drops: self.params.capacity_drops(),
            pdc_unarmed_nodes: self.pdc_unarmed_nodes,
            pdc_edge_unarmed_edges: self.pdc_edge_unarmed_edges,
            pdc_edge_clamped_frames: self.pdc_edge_clamped_frames,
            pdc_clamped_frames: self.pdc_clamped_frames,
            lane_pdc_unarmed_groups: self.lane_pdc_unarmed_groups,
            lane_pdc_clamped_frames: self.lane_pdc_clamped_frames,
            phase_unarmed_nodes: self.phase_unarmed_nodes,
            phase_clamped_frames: self.phase_clamped_frames,
            phase_processed_blocks: self.phase_bank.processed_blocks(),
            pdc_processed_blocks: self.pdc.processed_blocks(),
            pdc_alignment_frames: self.pdc_alignment_frames,
            engine_output_latency_frames: self.engine_output_latency_frames,
            xrun_count: self.xrun_count,
            max_gap_frames: self.max_gap_frames,
            callback_time_p50_ns: self.callback_time.quantile_ns(500),
            callback_time_p99_ns: self.callback_time.quantile_ns(990),
            callback_time_p999_ns: self.callback_time.quantile_ns(999),
            callback_time_max_ns: self.callback_time.max_ns,
            callback_time_over_budget: self.callback_time.over_budget,
            callback_time_over_70pct_budget: self.callback_time.over_70pct_budget,
            callback_time_samples: self.callback_time.samples,
            callback_time_budget_ns: self.callback_time.budget_ns,
            metronome_clicks: self.metronome.clicks(),
            drum_hits: self.synth.drum_hits(),
            drum_triggers: synth_stats.drum_triggers,
            drum_voice_steals: synth_stats.drum_voice_steals,
            drum_hat_chokes: synth_stats.drum_hat_chokes,
            drum_sounding_slot_frames: synth_stats.drum_sounding_slot_frames,
            drum_active_slots: synth_stats.drum_active_slots,
            quanta_per_second: self.armed_quanta_per_second,
            transport_state: self.transport.state(),
            position_ticks: self.transport.position_ticks(),
            position_frames: self.transport.position_frames(),
            transport_commands: self.transport.commands_applied(),
            transport_quanta: self.transport.quanta_played(),
            snapshot_stash_events: self.snapshot.stash_events(),
            retire_pending: retire.pending(),
            retire_drained: retire.drained(),
            retire_drain_calls: retire.drain_calls(),
            retire_pruned: self.snapshot.pruned(),
            input_monitor_receivers_installed: self.input_monitor_handover_stats.installed,
            input_monitor_receivers_retired: self.input_monitor_handover_stats.retired,
            input_monitor_stale_frames_discarded: self
                .input_monitor_handover_stats
                .stale_frames_discarded,
            release_thread_is_main: retire.release_thread_is_owner(),
            foreign_drains: retire.foreign_drains(),
            parallel_worker_count: pool_stats.worker_count as u32,
            parallel_waves_dispatched: pool_stats.waves_dispatched,
            dfd_active_slots: dfd_stats.active_slots as u32,
            dfd_underruns: dfd_stats.underruns,
            dfd_frames_streamed: dfd_stats.frames_streamed,
        }
    }

    /// 本快照武装的**每轨 PDC 补偿延迟**（诊断/判据用；采样点）。
    #[must_use]
    pub fn armed_pdc_delay(&self, node: &EntityId) -> Option<usize> {
        self.pdc.line(node).map(crate::graph::DelayLine::delay)
    }

    /// 本快照武装的**每轨手动相位对齐**（诊断/判据用）。
    #[must_use]
    pub fn armed_phase_delay(&self, track: &EntityId) -> Option<(usize, bool)> {
        let delay = self.phase_bank.effective_delay(track)?;
        let invert = self.phase_bank.invert(track)?;
        Some((delay, invert))
    }

    /// 武装表里的**手动相位对齐**条数。
    #[must_use]
    pub const fn armed_phase_delay_slot_count(&self) -> usize {
        self.phase_bank.len()
    }

    /// 相位池**真的施加过非零延迟或反转**的"节点·量子"次数（见证；累计）。
    #[must_use]
    pub const fn phase_processed_blocks(&self) -> u64 {
        self.phase_bank.processed_blocks()
    }

    /// 相位池槽位**换过主人**的累计次数（见证；与 `pdc_rebindings` 同族）。
    #[must_use]
    pub const fn phase_rebindings(&self) -> u64 {
        self.phase_bank.rebindings()
    }

    /// **见证**：PDC 补偿延迟线的槽位**换过主人**的累计次数
    #[must_use]
    pub const fn pdc_rebindings(&self) -> u64 {
        self.pdc.rebindings()
    }

    /// **声相自动化的覆盖度见证**：被**平滑**声相乘过的帧数（累计）。
    #[must_use]
    pub const fn pan_automation_frames(&self) -> u64 {
        self.pan_automation_frames
    }

    /// **主总线声相自动化的覆盖度见证**：被**平滑**主总线声相乘过的帧数（累计）。
    #[must_use]
    pub const fn master_pan_automation_frames(&self) -> u64 {
        self.master_pan_automation_frames
    }

    /// **不静默**：被拒绝的主总线声相自动化**值**数（非有限 / 负数）。
    #[must_use]
    pub const fn master_pan_automation_value_rejects(&self) -> u64 {
        self.master_pan_automation_value_rejects
    }

    /// ⭐ **stage 18 覆盖度见证**：**真的走了分声道渲染**的帧数（累计）。
    #[must_use]
    pub const fn stereo_track_frames(&self) -> u64 {
        self.stereo_track_frames
    }

    /// ⭐ **stage 20 覆盖度见证**：处理型总线插入链累计处理过的帧数。
    #[must_use]
    pub const fn bus_insert_frames(&self) -> u64 {
        self.bus_insert_frames
    }

    /// **不静默**：被拒绝的声相自动化**值**数（非有限 / 负数）。
    #[must_use]
    pub const fn pan_automation_value_rejects(&self) -> u64 {
        self.pan_automation_value_rejects
    }

    /// **R76 的读数**：已设好的声相自动化目标被**同量子的快照武装**取消掉的次数
    #[must_use]
    pub const fn pan_automation_resets(&self) -> u64 {
        self.pan_automation_resets
    }

    /// ⭐ 本快照武装的**逐边发送量表**（诊断/判据用；前
    #[must_use]
    pub fn armed_send_edges(&self) -> &[(EntityId, f32)] {
        &self.armed_sends[..self.armed_send_slots]
    }

    /// 本快照武装的发送量**表长**（`(边, 静态增益)` 的行数，上限 [`SEND_SLOTS`]）。
    #[must_use]
    pub const fn armed_send_table_len(&self) -> usize {
        self.armed_send_slots
    }

    /// ⭐ **收到过被接受的 `SendGain` 目标的边数**（武装 = 走平滑路径）。
    #[must_use]
    pub fn armed_send_slot_count(&self) -> usize {
        self.armed_send_armed[..self.armed_send_slots]
            .iter()
            .filter(|armed| **armed)
            .count()
    }

    /// 读一条边**当前**的发送量增益值（平滑器输出；未武装 ⇒ `None`）。
    #[must_use]
    pub fn armed_send_gain(&self, edge: &EntityId) -> Option<f32> {
        self.armed_sends[..self.armed_send_slots]
            .iter()
            .position(|(id, _)| id == edge)
            .map(|index| self.armed_send_gain[index].value())
    }

    /// 读一条边**当前的发送量目标值**（平滑器目标；未武装 ⇒ `None`）。
    #[must_use]
    pub fn armed_send_target(&self, edge: &EntityId) -> Option<f32> {
        self.armed_sends[..self.armed_send_slots]
            .iter()
            .position(|(id, _)| id == edge)
            .map(|index| self.armed_send_gain[index].target())
    }

    /// **覆盖度见证**：被**平滑**发送量乘过的帧数（累计）。
    #[must_use]
    pub const fn send_automation_frames(&self) -> u64 {
        self.send_automation_frames
    }

    /// **不静默**：被拒绝的发送量**值**数（非有限 / 负数）。
    #[must_use]
    pub const fn send_automation_value_rejects(&self) -> u64 {
        self.send_automation_value_rejects
    }

    /// **换主人取消**的读数：已设好的发送量目标被同量子的快照武装取消掉的次数。
    #[must_use]
    pub const fn send_automation_resets(&self) -> u64 {
        self.send_automation_resets
    }

    /// ⭐ **覆盖度见证**（S1 第一片）：被接受的 `output_gain_db` **落点数**（累计）。
    #[must_use]
    pub const fn strip_output_gain_events(&self) -> u64 {
        self.strip_output_gain_events
    }

    /// ⭐ **不静默**（S1 第一片）：被拒绝的 `output_gain_db` **值**数（非有限 / 负数）。
    #[must_use]
    pub const fn strip_output_gain_value_rejects(&self) -> u64 {
        self.strip_output_gain_value_rejects
    }

    /// **容量读数**：因 [`SEND_SLOTS`] 装满而没有武装的**边**数（累计）。
    #[must_use]
    pub const fn send_capacity_drops(&self) -> u64 {
        self.send_capacity_drops
    }

    /// ⭐ **读一个 MIDI CC 的当前值**（任务单 `#107`；会话运行态）。
    #[must_use]
    pub const fn control_change(&self, controller: u8) -> Option<u8> {
        self.control_change.global().received(controller)
    }

    /// ⭐ **整张全局 CC 表是否已 armed**（＝ 至少收到过一条全局 CC 事件；任务单 `#107`）。
    #[must_use]
    pub const fn control_change_armed(&self) -> bool {
        self.control_change.global().is_armed()
    }

    /// 全局 CC 表收到过事件的**控制器个数**（读数：分母 128；任务单 `#107`）。
    #[must_use]
    pub const fn control_change_received_count(&self) -> u32 {
        self.control_change.global().received_count()
    }

    /// **本量子**已计量的节点次数
    #[must_use]
    pub const fn meter_active_nodes(&self) -> usize {
        self.bank.active_nodes()
    }

    /// 走带状态机的只读视图（**实时侧状态**；同线程判据/诊断用）。
    #[must_use]
    pub const fn transport(&self) -> &Transport {
        &self.transport
    }

    /// 因**退役队列满**而被迫把旧快照寄存在读者手里的次数（[MUST-GATE-012] 的观测面）。
    #[must_use]
    pub const fn snapshot_stash_events(&self) -> u64 {
        self.snapshot.stash_events()
    }

    /// RT → 控制侧的走带读数镜面（原子量；跨线程安全）。
    #[must_use]
    pub const fn transport_mirror(&self) -> &Arc<TransportMirror> {
        &self.transport_mirror
    }

    /// 控制侧读到的走带读数（**一致的一帧**，无锁）。
    #[must_use]
    pub fn transport_reading(&self) -> TransportReading {
        self.transport_mirror.read()
    }

    /// 本快照武装的**声相增益表**（诊断/判据用；`(轨道, 左, 右)`，前
    #[must_use]
    pub fn armed_pan_gain(&self, track: &EntityId) -> Option<(f32, f32)> {
        self.armed_pan_gains[..self.armed_pan_slots]
            .iter()
            .find(|(id, _, _)| id == track)
            .map(|(_, left, right)| (*left, *right))
    }

    /// 武装表里的轨道条数。
    #[must_use]
    pub const fn armed_pan_slot_count(&self) -> usize {
        self.armed_pan_slots
    }

    /// 本快照武装的**每轨插入器件（通道条）参数**（诊断/判据用）。
    #[must_use]
    pub fn armed_strip(&self, track: &EntityId) -> Option<ChannelStripParams> {
        self.armed_strips[..self.armed_insert_slots]
            .iter()
            .find(|(id, _)| id == track)
            .and_then(|(_, strip)| strip.as_ref())
            .map(ChannelStrip::params)
    }

    /// 本快照武装的**每轨插入器件的动态级参数**（通道条 `compressor` 字段的直读）。
    #[must_use]
    pub fn armed_compressor(&self, track: &EntityId) -> Option<CompressorParams> {
        self.armed_strip(track).map(|strip| strip.compressor)
    }

    /// 武装表里的**插入器件**条数。
    #[must_use]
    pub const fn armed_insert_slot_count(&self) -> usize {
        self.armed_insert_slots
    }

    /// 参数目标表里**已分配**的槽位数（[`crate::param`]；诊断/判据用）。
    #[must_use]
    pub const fn armed_param_slot_count(&self) -> usize {
        self.params.slot_count()
    }

    /// 某条轨当前的**参数增益乘子目标值**（`None` = 本表里没有它的槽位）。
    #[must_use]
    pub fn armed_param_target(&self, track: &EntityId) -> Option<f32> {
        self.params.target(*track)
    }

    /// 某条轨当前的**参数增益乘子输出值**（平滑中的瞬时值；`None` = 没有槽位）。
    #[must_use]
    pub fn armed_param_gain(&self, track: &EntityId) -> Option<f32> {
        self.params.gain(*track)
    }

    /// 主总线参数槽位当前的**目标值**（`None` = 从未收到过被接受的目标）。
    #[must_use]
    pub fn armed_master_param_target(&self) -> Option<f32> {
        self.params
            .master_armed()
            .then(|| self.params.master_target())
    }

    /// 主总线参数槽位当前的**输出值**（平滑中的瞬时值；同上口径）。
    #[must_use]
    pub fn armed_master_param_gain(&self) -> Option<f32> {
        self.params
            .master_armed()
            .then(|| self.params.master_gain())
    }

    /// 本快照武装的**每轨插入器件（混响）参数**（诊断/判据用）。
    #[must_use]
    pub fn armed_reverb(&self, track: &EntityId) -> Option<ReverbParams> {
        self.armed_reverbs[..self.armed_reverb_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.reverb_pool[index].params())
    }

    /// 武装表里的**混响**条数。
    #[must_use]
    pub const fn armed_reverb_slot_count(&self) -> usize {
        self.armed_reverb_slots
    }

    /// 本快照武装的**每轨插入器件（采样延迟）参数**（诊断/判据用）。
    #[must_use]
    pub fn armed_sample_delay(&self, track: &EntityId) -> Option<SampleDelayParams> {
        self.armed_sample_delays[..self.armed_sample_delay_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.sample_delay_pool[index].params())
    }

    /// 武装表里的**采样延迟**条数。
    #[must_use]
    pub const fn armed_sample_delay_slot_count(&self) -> usize {
        self.armed_sample_delay_slots
    }

    /// 采样延迟池每槽的容量（最大 `delay_samples`，构造期按初始快照定；
    #[must_use]
    pub const fn sample_delay_capacity(&self) -> usize {
        self.sample_delay_capacity
    }

    /// 混响延迟线池武装时用的采样率（**构造期**定；诊断/判据用）。
    #[must_use]
    pub const fn armed_reverb_sample_rate(&self) -> u32 {
        self.armed_reverb_sample_rate
    }

    /// 本快照武装的**每轨插入器件（磁带饱和）参数**（诊断/判据用）。
    #[must_use]
    pub fn armed_tape(&self, track: &EntityId) -> Option<TapeParams> {
        self.armed_tapes[..self.armed_tape_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.tape_pool[index].params())
    }

    /// 武装表里的**磁带饱和**条数。
    #[must_use]
    pub const fn armed_tape_slot_count(&self) -> usize {
        self.armed_tape_slots
    }

    /// 磁带饱和池上一次武装的采样率（诊断/判据用）。
    #[must_use]
    pub const fn armed_tape_sample_rate(&self) -> u32 {
        self.armed_tape_sample_rate
    }

    /// 本快照武装的**每轨插入器件（卷积混响）参数**（诊断/判据用）。
    #[must_use]
    pub fn armed_convolution(&self, track: &EntityId) -> Option<ConvolutionReverbParams> {
        self.armed_convs[..self.armed_conv_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.conv_pool[index].params())
    }

    /// 武装表里的**卷积混响**条数。
    #[must_use]
    pub const fn armed_convolution_slot_count(&self) -> usize {
        self.armed_conv_slots
    }

    /// 卷积混响池武装时用的采样率（**构造期**定；诊断/判据用）。
    #[must_use]
    pub const fn armed_convolution_sample_rate(&self) -> u32 {
        self.armed_conv_sample_rate
    }

    /// 本快照武装的**每轨插入器件（乒乓延迟）参数**（诊断/判据用）。
    #[must_use]
    pub fn armed_delay(&self, track: &EntityId) -> Option<DelayParams> {
        self.armed_delays[..self.armed_delay_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.armed_delay_params[index])
    }

    /// 武装表里的**乒乓延迟**条数。
    #[must_use]
    pub const fn armed_delay_slot_count(&self) -> usize {
        self.armed_delay_slots
    }

    /// 乒乓延迟池武装时用的采样率（**构造期**定；诊断/判据用）。
    #[must_use]
    pub const fn armed_delay_sample_rate(&self) -> u32 {
        self.armed_delay_sample_rate
    }

    /// 某条轨**武装进去的 IR 帧数**（诊断/判据用；`None` = 没有武装卷积混响）。
    #[must_use]
    pub fn armed_convolution_ir_frames(&self, track: &EntityId) -> Option<usize> {
        self.armed_convs[..self.armed_conv_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.conv_pool[index].ir_frames())
    }

    /// 某条轨武装的 `AmpCab` 是否装载了自定义 WAV 箱体 IR（诊断/判据用）。
    #[must_use]
    pub fn armed_amp_cab_has_custom_ir(&self, track: &EntityId) -> Option<bool> {
        self.armed_amp_cabs[..self.armed_amp_cab_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.amp_cab_pool[index].has_custom_cab_ir())
    }

    /// 某条轨武装的 `MultibandComp` 当前三段 `[低, 中, 高]` 增益衰减（dB，负值表示压缩；诊断/表头用）。
    #[must_use]
    pub fn armed_multiband_band_gr_db(&self, track: &EntityId) -> Option<[f32; 3]> {
        self.armed_multibands[..self.armed_multiband_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.multiband_pool[index].band_gain_reduction_db())
    }

    /// 本快照武装的**每轨鼓机音源**（[`crate::drums`]；诊断/判据用）。
    #[must_use]
    pub fn armed_drums(&self, track: &EntityId) -> Option<crate::drums::DrumsParams> {
        self.synth.drum_params(*track)
    }

    /// 武装为**鼓机音源**的槽位数（诊断/判据用）。
    #[must_use]
    pub fn armed_drum_slot_count(&self) -> usize {
        self.synth.armed_drum_slots()
    }

    /// 本快照武装的**每轨音色参数**（[`crate::synth::ToneParams`]；诊断/判据用）。
    #[must_use]
    pub fn armed_tone(&self, track: &EntityId) -> Option<crate::synth::ToneParams> {
        self.synth.tone_params(*track)
    }

    /// 本快照武装的**主总线线性增益**（诊断/判据用）。
    #[must_use]
    pub const fn armed_master_gain(&self) -> f32 {
        self.armed_master_gain
    }

    /// 本快照武装的**主总线输出级声相** `(pan_left, pan_right)`（任务单 `#299`；
    #[must_use]
    pub const fn armed_master_pan(&self) -> (f32, f32) {
        (self.armed_master_pan_left, self.armed_master_pan_right)
    }

    /// 本快照武装的**节拍器开关**（`transport.metronome_enabled` 的投影；
    #[must_use]
    pub const fn armed_metronome_enabled(&self) -> bool {
        self.armed_metronome_enabled
    }

    /// 本快照武装的**每拍 tick 数**（`PPQ × 4 / 拍号分母`；诊断/判据用）。
    #[must_use]
    pub const fn armed_metronome_ticks_per_beat(&self) -> u64 {
        self.armed_metronome_ticks_per_beat
    }

    /// 本快照武装的**一小节拍数**（拍号分子；诊断/判据用）。
    #[must_use]
    pub const fn armed_metronome_beats_per_bar(&self) -> u64 {
        self.armed_metronome_beats_per_bar
    }

    /// 累计触发过的咔哒声次数（= [`EngineStats::metronome_clicks`]）。
    #[must_use]
    pub const fn metronome_clicks(&self) -> u64 {
        self.metronome.clicks()
    }

    /// 播放头当前所在的绝对样本位置（0 = 工程 tick 0）。
    #[must_use]
    pub const fn position_samples(&self) -> u64 {
        self.synth.position()
    }

    /// 走带位置（960 PPQ 整数 tick）—— 判据/UI 的权威读数。
    #[must_use]
    pub const fn position_ticks(&self) -> u64 {
        self.transport.position_ticks()
    }

    /// 当前快照的模型层版本号（音频线程是否已追上模型线程）。
    #[must_use]
    pub fn revision(&self) -> Option<u64> {
        self.snapshot.held().map(|snapshot| snapshot.revision())
    }

    /// 最近一个量子的输出块（测试与诊断用；只读）。
    #[must_use]
    pub fn last_block(&self) -> &AudioBlock<DEFAULT_BLOCK_FRAMES> {
        &self.block
    }

    /// FTZ/DAZ 是否已在本线程生效 [ARCH-RT-003]。
    #[must_use]
    pub fn ftz_armed(&self) -> bool {
        self.ftz_ready
    }

    /// 每个回调线程**一次**：开启 FTZ/DAZ。
    fn arm_fpu_once(&mut self) {
        if !self.ftz_ready {
            self.ftz = Some(fpu::enable_ftz_daz());
            self.ftz_ready = true;
        }
    }

    /// 渲染一个量子（**实时路径**：零分配、零锁、零 I/O）。
    fn render_block(&mut self, frames: usize) {
        rt_probe::quantum_enter();
        let Self {
            snapshot,
            audition,
            audition_active,
            clip_launch_active,
            clip_launch_started,
            clip_launch_start_transport,
            clip_launch_end_frame,
            events,
            control_change,
            meters,
            block,
            band_solo,
            scratch_events,
            scratch_meters,
            track_scratch,
            track_scratch_r,
            rt_pool,
            parallel_scratch_l,
            parallel_scratch_r,
            routing_buses,
            node_stash,
            bank,
            synth,
            transport,
            transport_mirror,
            limiter,
            limiter_was_enabled,
            limiter_gain_reductions,
            limiter_max_reduction,
            limiter_current_reduction,
            armed_strips,
            armed_insert_slots,
            insert_gain_reductions,
            insert_max_reduction_db,
            insert_current_reduction_db,
            insert_detector_level_db,
            insert_strip_frames,
            insert_strip_capacity_drops,
            reverb_pool,
            armed_reverbs,
            armed_reverb_slots,
            armed_reverb_sample_rate,
            reverb_scratch,
            insert_reverb_frames,
            insert_reverb_rate_rejects,
            insert_reverb_capacity_drops,
            tape_pool,
            armed_tapes,
            armed_tape_slots,
            clipper_pool,
            armed_clippers,
            armed_clipper_slots,
            amp_cab_pool,
            armed_amp_cabs,
            armed_amp_cab_slots,
            multiband_pool,
            armed_multibands,
            armed_multiband_slots,
            deesser_pool,
            armed_deessers,
            armed_deesser_slots,
            vocal_rider_pool,
            armed_vocal_riders,
            armed_vocal_rider_slots,
            vocal_shifter_pool,
            armed_vocal_shifters,
            armed_vocal_shifter_slots,
            gate_pool,
            armed_gates,
            armed_gate_slots,
            limiter_pool,
            armed_limiters,
            armed_limiter_slots,
            transient_pool,
            armed_transients,
            armed_transient_slots,
            armed_transient_params,
            crusher_pool,
            armed_crushers,
            armed_crusher_slots,
            armed_crusher_params,
            comb_pool,
            armed_combs,
            armed_comb_slots,
            armed_comb_params,
            noise_pool,
            armed_noises,
            armed_noise_slots,
            armed_noise_params,
            armed_tape_sample_rate,
            tape_io,
            tape_upsampled,
            tape_scratch,
            insert_tape_frames,
            insert_tape_capacity_drops,
            sample_delay_pool,
            armed_sample_delays,
            armed_sample_delay_slots,
            sample_delay_capacity,
            insert_sample_delay_frames,
            insert_sample_delay_capacity_rejects,
            insert_sample_delay_capacity_drops,
            conv_pool,
            armed_convs,
            armed_conv_slots,
            armed_conv_ir_hashes,
            armed_conv_sample_rate,
            conv_scratch,
            insert_convolution_frames,
            insert_convolution_rejects,
            insert_convolution_capacity_drops,
            delay_pool,
            armed_delays,
            armed_delay_slots,
            armed_delay_sample_rate,
            armed_delay_params,
            delay_scratch,
            modulation_pool,
            armed_modulations,
            armed_modulation_slots,
            insert_delay_frames,
            insert_delay_rate_rejects,
            insert_delay_capacity_drops,
            master_insert_frames,
            armed_lane_strips,
            armed_lane_slots,
            lane_reverb_pool,
            armed_lane_reverbs,
            lane_sample_delay_pool,
            armed_lane_sample_delays,
            lane_conv_pool,
            armed_lane_convs,
            armed_lane_conv_ir_hashes,
            lane_tape_pool,
            armed_lane_tapes,
            lane_delay_pool,
            armed_lane_delays,
            armed_lane_delay_params,
            lane_modulation_pool,
            armed_lane_modulations,
            lane_clipper_pool,
            armed_lane_clippers,
            lane_amp_cab_pool,
            armed_lane_amp_cabs,
            lane_multiband_pool,
            armed_lane_multibands,
            lane_deesser_pool,
            armed_lane_deessers,
            lane_vocal_rider_pool,
            armed_lane_vocal_riders,
            lane_vocal_shifter_pool,
            armed_lane_vocal_shifters,
            lane_gate_pool,
            armed_lane_gates,
            armed_track_stage_orders,
            armed_track_stage_order_slots,
            armed_lane_stage_orders,
            lane_limiter_pool,
            armed_lane_limiters,
            lane_transient_pool,
            armed_lane_transients,
            armed_lane_transient_params,
            lane_crusher_pool,
            armed_lane_crushers,
            armed_lane_crusher_params,
            lane_comb_pool,
            armed_lane_combs,
            armed_lane_comb_params,
            lane_noise_pool,
            armed_lane_noises,
            armed_lane_noise_params,
            lane_active_tracks,
            lane_active_track_count,
            lane_scratch,
            lane_scratch_r,
            lane_key_taps_l,
            lane_key_taps_r,
            lane_key_tap_filled,
            lane_key_edges_declared,
            lane_key_edges_evaluated,
            lane_key_edges_unevaluated,
            lane_group_capacity_drops,
            insert_lane_multi_device_drops,
            lane_choke_fallbacks,
            lane_bus_fallbacks,
            lane_group_drops_seen,
            lane_insert_frames,
            params,
            armed_master,
            armed_pan_gains,
            armed_pan_slots,
            armed_pan_l,
            armed_pan_r,
            armed_pan_armed,
            pan_automation_frames,
            stereo_track_frames,
            bus_insert_frames,
            pan_automation_value_rejects,
            pan_automation_resets,
            armed_sends,
            armed_send_slots,
            armed_send_gain,
            armed_send_armed,
            armed_send_replay,
            send_advanced,
            send_automation_frames,
            send_automation_value_rejects,
            send_automation_resets,
            send_capacity_drops,
            strip_output_gain_events,
            strip_output_gain_value_rejects,
            pdc,
            edge_pdc,
            lane_pdc,
            pdc_unarmed_nodes,
            pdc_edge_unarmed_edges,
            pdc_edge_clamped_frames,
            pdc_clamped_frames,
            lane_pdc_unarmed_groups,
            lane_pdc_clamped_frames,
            phase_bank,
            phase_unarmed_nodes,
            phase_clamped_frames,
            pdc_alignment_frames,
            engine_output_latency_frames,
            armed_revision,
            armed_master_gain,
            armed_master_pan_left,
            armed_master_pan_right,
            armed_master_pan_l,
            armed_master_pan_r,
            armed_master_pan_armed,
            master_pan_automation_frames,
            master_pan_automation_value_rejects,
            armed_metronome_enabled,
            armed_metronome_ticks_per_beat,
            armed_metronome_beats_per_bar,
            armed_metronome_grid_digest,
            metronome,
            armed_scheduled_notes,
            armed_note_schedule_drops,
            quanta,
            events_applied,
            note_steals,
            orphan_note_offs,
            event_bulk_pops,
            meter_frames,
            meter_bulk_publishes,
            meter_capacity_drops,
            pending_launch,
            scene_launches_applied,
            active_scene_id,
            scene_slots_applied,
            pending_handoff,
            handoffs_applied,
            key_taps,
            key_taps_r,
            key_tap_filled,
            ..
        } = self;

        let current_snapshot = snapshot.begin_block();
        let mut early_armed = false;
        if !synth.has_armed_tracks()
            && let Some(current) = current_snapshot
        {
            let master = current.master();
            synth.begin_snapshot(
                current.sample_rate(),
                current.tracks().keys().filter(|id| **id != master),
                current.tones().iter().filter(|(id, _)| **id != master),
                current.drums().iter().filter(|(id, _)| **id != master),
            );
            synth.align_cursors(cursor_schedules(current, master));
            synth.set_track_gain_scales(current);
            synth.arm_lane_from_snapshot(current);
            early_armed = true;
        }

        *quanta = quanta.wrapping_add(1);
        let quantum = *quanta;

        let mut applied = 0usize;
        let mut pedal_transition: Option<bool> = None;
        let mut cc_crossings: [(Option<EntityId>, u8, u8, u8); 8] = [(None, 0, 0, 0); 8];
        let mut cc_crossing_count = 0usize;
        let mut seeked = false;
        let mut event_idx = 0usize;
        let mut post_seek_start = 0usize;
        let drained = events.drain_with(scratch_events, |event| {
            let current_idx = event_idx;
            event_idx += 1;
            if !event.is_idle() {
                applied += 1;
            }
            if let EngineEvent::SetParam { target, value } = event {
                let pan_index =
                    if target.slot == TRACK_PAN_LEFT_SLOT || target.slot == TRACK_PAN_RIGHT_SLOT {
                        armed_pan_gains[..*armed_pan_slots]
                            .iter()
                            .position(|(id, _, _)| *id == target.entity)
                    } else {
                        None
                    };
                let master_pan = (target.slot == MASTER_PAN_LEFT_SLOT
                    || target.slot == MASTER_PAN_RIGHT_SLOT)
                    && target.entity == *armed_master;
                let send_index = if target.slot == SEND_GAIN_SLOT {
                    armed_sends[..*armed_send_slots]
                        .iter()
                        .position(|(id, _)| *id == target.entity)
                } else {
                    None
                };
                let strip_index = if target.slot == STRIP_OUTPUT_GAIN_SLOT {
                    armed_strips[..*armed_insert_slots]
                        .iter()
                        .position(|(id, strip)| *id == target.entity && strip.is_some())
                } else {
                    None
                };
                if let Some(index) = pan_index {
                    if !value.is_finite() || value < 0.0 {
                        *pan_automation_value_rejects =
                            pan_automation_value_rejects.wrapping_add(1);
                    } else {
                        if target.slot == TRACK_PAN_LEFT_SLOT {
                            armed_pan_l[index].set_target(value);
                        } else {
                            armed_pan_r[index].set_target(value);
                        }
                        armed_pan_armed[index] = true;
                    }
                } else if master_pan {
                    if !value.is_finite() || value < 0.0 {
                        *master_pan_automation_value_rejects =
                            master_pan_automation_value_rejects.wrapping_add(1);
                    } else {
                        if target.slot == MASTER_PAN_LEFT_SLOT {
                            armed_master_pan_l.set_target(value);
                        } else {
                            armed_master_pan_r.set_target(value);
                        }
                        *armed_master_pan_armed = true;
                    }
                } else if let Some(index) = send_index {
                    if !value.is_finite() || value < 0.0 {
                        *send_automation_value_rejects =
                            send_automation_value_rejects.wrapping_add(1);
                    } else {
                        armed_send_gain[index].set_target(value);
                        armed_send_armed[index] = true;
                    }
                } else if let Some(index) = strip_index {
                    if !value.is_finite() || value < 0.0 {
                        *strip_output_gain_value_rejects =
                            strip_output_gain_value_rejects.wrapping_add(1);
                    } else if let Some((_, Some(strip))) = armed_strips.get_mut(index) {
                        strip.set_output_gain(value);
                        *strip_output_gain_events = strip_output_gain_events.wrapping_add(1);
                    } else {
                        let _ = params.accept(target, value, *armed_master);
                    }
                } else if let Some(field) = decode_strip_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_strips[..*armed_insert_slots], target.entity)
                        {
                            if let Some((_, Some(strip))) = armed_strips.get_mut(idx) {
                                let mut p = strip.params();
                                field.store(&mut p, value);
                                strip.set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_reverb_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_reverbs[..*armed_reverb_slots], target.entity)
                        {
                            if armed_reverbs[idx].1 {
                                let mut p = reverb_pool[idx].params();
                                field.store(&mut p, value);
                                reverb_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_conv_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_convs[..*armed_conv_slots], target.entity)
                        {
                            if armed_convs[idx].1 {
                                let mut p = conv_pool[idx].params();
                                field.store(&mut p, value);
                                conv_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_delay_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_delays[..*armed_delay_slots], target.entity)
                        {
                            if armed_delays[idx].1 {
                                let p = &mut armed_delay_params[idx];
                                let clean = field.sanitise(value);
                                match field {
                                    yeban_dsp::device_param::DelayField::TimeS => {
                                        p.time_s = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::Feedback => {
                                        p.feedback = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::Mix => {
                                        p.mix = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::Damp => {
                                        p.damp = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::PingPong => {
                                        p.ping_pong = clean >= 0.5;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                } else if let Some(field) = decode_mod_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_modulations[..*armed_modulation_slots],
                            target.entity,
                        ) {
                            if armed_modulations[idx].1 {
                                let mut p = modulation_pool[idx].params();
                                field.store(&mut p, value);
                                modulation_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_sample_delay_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_sample_delays[..*armed_sample_delay_slots],
                            target.entity,
                        ) {
                            if armed_sample_delays[idx].1 {
                                let mut p = sample_delay_pool[idx].params();
                                field.store(&mut p, value);
                                sample_delay_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_tape_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_tapes[..*armed_tape_slots], target.entity)
                        {
                            if armed_tapes[idx].1 {
                                let mut p = tape_pool[idx].params();
                                field.store(&mut p, value);
                                tape_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_clipper_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_clippers[..*armed_clipper_slots], target.entity)
                        {
                            if armed_clippers[idx].1 {
                                let mut p = clipper_pool[idx].params();
                                field.store(&mut p, value);
                                clipper_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_gate_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_gates[..*armed_gate_slots], target.entity)
                        {
                            if armed_gates[idx].1 {
                                let mut p = *gate_pool[idx].params();
                                field.store(&mut p, value);
                                gate_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_amp_cab_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_amp_cabs[..*armed_amp_cab_slots], target.entity)
                        {
                            if armed_amp_cabs[idx].1 {
                                let mut p = amp_cab_pool[idx].params();
                                field.store(&mut p, value);
                                amp_cab_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_multiband_comp_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_multibands[..*armed_multiband_slots],
                            target.entity,
                        ) {
                            if armed_multibands[idx].1 {
                                let mut p = multiband_pool[idx].params();
                                field.store(&mut p, value);
                                multiband_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_deesser_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_deessers[..*armed_deesser_slots], target.entity)
                        {
                            if armed_deessers[idx].1 {
                                let mut p = deesser_pool[idx].params();
                                field.store(&mut p, value);
                                deesser_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_vocal_rider_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_vocal_riders[..*armed_vocal_rider_slots],
                            target.entity,
                        ) {
                            if armed_vocal_riders[idx].1 {
                                let mut p = vocal_rider_pool[idx].params();
                                field.store(&mut p, value);
                                vocal_rider_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_vocal_shifter_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_vocal_shifters[..*armed_vocal_shifter_slots],
                            target.entity,
                        ) {
                            if armed_vocal_shifters[idx].1 {
                                let mut p = vocal_shifter_pool[idx].params();
                                field.store(&mut p, value);
                                vocal_shifter_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(cc) = decode_midi_cc(target.slot) {
                    let sfz = current_snapshot.and_then(|snap| {
                        snap.sfz().get(&target.entity).map(|plan| plan.prepared())
                    });
                    let _ = synth.set_track_cc(target.entity, cc, value, sfz);
                } else {
                    let _ = params.accept(target, value, *armed_master);
                }
            }
            if let EngineEvent::Transport { command } = event {
                if matches!(
                    command,
                    crate::ring::TransportCommand::Stop | crate::ring::TransportCommand::Pause
                ) {
                    *pending_launch = None;
                    *pending_handoff = None;
                }
                if matches!(command, crate::ring::TransportCommand::Stop) {
                    *audition_active = false;
                    *clip_launch_active = false;
                    *clip_launch_started = false;
                    *clip_launch_start_transport = false;
                    *clip_launch_end_frame = None;
                }
                if let crate::ring::TransportCommand::HandoffToTimeline { at_tick } = command {
                    arm_or_apply_handoff(
                        transport,
                        pending_handoff,
                        active_scene_id,
                        handoffs_applied,
                        at_tick,
                    );
                }
                let tempo_points = current_snapshot
                    .and_then(|current| current.tempo_points())
                    .unwrap_or(&[]);
                if let TransportEffect::Seeked { frames, .. } =
                    transport.apply_with_tempo(command, tempo_points)
                {
                    synth.seek(frames);
                    post_seek_start = current_idx + 1;
                    seeked = true;
                    metronome.request_resync(transport.position_ticks());
                }
            }
            if let EngineEvent::MpeExpression {
                track,
                channel,
                pitch_bend_semitones,
                pressure,
                slide,
            } = event
            {
                let _ =
                    synth.set_mpe_expression(track, channel, pitch_bend_semitones, pressure, slide);
            }
            if let EngineEvent::PitchBend { track, wheel } = event {
                synth.set_live_pitch_bend(track, wheel);
            }
            if let EngineEvent::ControlChange { controller, value } = event {
                let global_cc = control_change.global();
                let pedal_before = if controller & 0x7F == 64 {
                    global_cc.is_received(64) && global_cc.value(64) >= 64
                } else {
                    false
                };
                let cc_old = if global_cc.is_received(controller & 0x7F) {
                    global_cc.value(controller & 0x7F)
                } else {
                    0
                };
                let _ = control_change.apply_global(controller, value);
                let cc_new = value & 0x7F;
                if cc_old != cc_new && cc_crossing_count < cc_crossings.len() {
                    cc_crossings[cc_crossing_count] = (None, controller & 0x7F, cc_old, cc_new);
                    cc_crossing_count += 1;
                }
                if controller & 0x7F == 64 {
                    let pedal_after = (value & 0x7F) >= 64;
                    if pedal_before != pedal_after {
                        pedal_transition = Some(pedal_after);
                    }
                }
            }
            if let EngineEvent::TrackControlChange {
                track,
                controller,
                value,
            } = event
            {
                let cc_old = control_change
                    .received_for(track, controller & 0x7F)
                    .unwrap_or(0);
                let _ = control_change.apply_track(track, controller, value);
                let cc_new = value & 0x7F;
                if cc_old != cc_new && cc_crossing_count < cc_crossings.len() {
                    cc_crossings[cc_crossing_count] =
                        (Some(track), controller & 0x7F, cc_old, cc_new);
                    cc_crossing_count += 1;
                }
            }
            if let EngineEvent::SceneLaunch {
                scene_id,
                tempo_bpm,
                quantization,
                time_signature,
            } = event
            {
                let bar_grid = current_snapshot.and_then(|snapshot| snapshot.bar_grid());
                arm_scene_launch(
                    transport,
                    pending_launch,
                    scene_id,
                    tempo_bpm,
                    quantization,
                    time_signature,
                    bar_grid,
                );
            }
            if let EngineEvent::BandSolo { band } = event {
                band_solo.set_band(band.map(usize::from));
            }
            if let EngineEvent::ClipLaunch {
                switch_tick,
                end_tick,
                time_signature: _,
                start_transport,
            } = event
            {
                let position_frames = transport.position_frames();
                let switch_frame = transport.frames_for_tick(switch_tick);
                let end_frame = if start_transport {
                    switch_frame.saturating_add(transport.frames_for_tick(end_tick))
                } else {
                    transport.frames_for_tick(end_tick)
                };
                if end_frame > switch_frame && !*audition_active {
                    if let Some(branch) = audition.as_mut() {
                        branch.prepare(
                            current_snapshot.map_or(48_000, |snapshot| snapshot.sample_rate()),
                            switch_frame,
                            position_frames,
                        );
                    }
                    *audition_active = true;
                    *clip_launch_active = true;
                    *clip_launch_started = false;
                    *clip_launch_start_transport = start_transport;
                    *clip_launch_end_frame = Some(end_frame);
                }
            }
        });
        *event_bulk_pops = event_bulk_pops.wrapping_add(1);
        *events_applied = events_applied.wrapping_add(applied as u64);

        let mut produced = 0usize;
        if let Some(current) = current_snapshot {
            let master = current.master();

            if let Some(down) = pedal_transition {
                for (track, plan) in current.sfz() {
                    synth.set_sustain_pedal(*track, down, Some(plan.prepared()));
                }
                for track in current.tracks().keys() {
                    synth.set_sustain_pedal(*track, down, None);
                }
            }

            if seeked {
                synth.realign_cursors(cursor_schedules(current, master));
                synth.realign_group_cursors(current.lane_group_schedules());
            }

            let revision = current.revision();
            if *armed_revision != Some(revision) {
                let quanta_per_second = current.sample_rate() as f32 / DEFAULT_BLOCK_FRAMES as f32;
                bank.set_quanta_per_second(quanta_per_second);
                bank.set_sample_rate(current.sample_rate() as f32);
                self.armed_quanta_per_second = Some(quanta_per_second);
                self.armed_sample_rate = current.sample_rate();
                *armed_revision = Some(revision);

                control_change.retain_tracks(|id| current.tracks().contains_key(&id));
                for (&track_id, plan) in current.sfz() {
                    let seeds = plan.prepared().cc_seeds();
                    if seeds.is_empty() {
                        continue;
                    }
                    seeds.for_each(|cc, value| {
                        let _ = control_change.seed_track(track_id, cc, value);
                    });
                }

                params.set_sample_rate(current.sample_rate() as f32);
                band_solo.set_sample_rate(current.sample_rate() as f32);
                *armed_master = master;

                if !early_armed {
                    synth.begin_snapshot(
                        current.sample_rate(),
                        current.tracks().keys().filter(|id| **id != master),
                        current.tones().iter().filter(|(id, _)| **id != master),
                        current.drums().iter().filter(|(id, _)| **id != master),
                    );
                    synth.align_cursors(cursor_schedules(current, master));
                    synth.set_track_gain_scales(current);
                    synth.arm_lane_from_snapshot(current);
                }
                transport.arm_with_tempo(
                    current.sample_rate(),
                    current.bpm(),
                    current.tempo_points(),
                );
                *armed_scheduled_notes = current.scheduled_notes() as u64;
                *armed_note_schedule_drops = current.note_schedule_drops();

                let shortfall = pdc.rearm(current.pdc());
                *pdc_unarmed_nodes = pdc_unarmed_nodes.wrapping_add(shortfall.unarmed_nodes as u64);
                *pdc_clamped_frames = pdc_clamped_frames.wrapping_add(shortfall.clamped_frames);
                let edge_shortfall = edge_pdc.rearm(current.pdc());
                let lane_shortfall = lane_pdc.rearm_from_snapshot(current);
                *lane_pdc_unarmed_groups =
                    lane_pdc_unarmed_groups.wrapping_add(lane_shortfall.unarmed_nodes as u64);
                *lane_pdc_clamped_frames =
                    lane_pdc_clamped_frames.wrapping_add(lane_shortfall.clamped_frames);
                *pdc_edge_unarmed_edges =
                    pdc_edge_unarmed_edges.wrapping_add(edge_shortfall.unarmed_nodes as u64);
                *pdc_edge_clamped_frames =
                    pdc_edge_clamped_frames.wrapping_add(edge_shortfall.clamped_frames);

                {
                    let mut phases: [(EntityId, i32, bool); PDC_SLOTS] =
                        [(EntityId::default(), 0, false); PDC_SLOTS];
                    let mut phase_count = 0usize;
                    let mut phase_overflow = 0usize;
                    let mut min_delay = 0i32;
                    for (id, params) in current.tracks() {
                        if *id == master {
                            continue;
                        }
                        min_delay = min_delay.min(params.delay_samples());
                    }
                    for (id, params) in current.tracks() {
                        if *id == master {
                            continue;
                        }
                        let delay = params.delay_samples();
                        let invert = params.invert_polarity();
                        if delay == 0 && !invert && min_delay == 0 {
                            continue;
                        }
                        if phase_count >= PDC_SLOTS {
                            phase_overflow += 1;
                            continue;
                        }
                        phases[phase_count] = (*id, delay, invert);
                        phase_count += 1;
                    }
                    let shortfall = phase_bank.rearm(&phases[..phase_count]);
                    *phase_unarmed_nodes = phase_unarmed_nodes
                        .wrapping_add(shortfall.unarmed_nodes as u64)
                        .wrapping_add(phase_overflow as u64);
                    *phase_clamped_frames =
                        phase_clamped_frames.wrapping_add(shortfall.clamped_frames);
                }

                *pdc_alignment_frames = current.pdc().total_latency();
                *engine_output_latency_frames = current.pdc().output_latency();

                let limiter_enabled = current.limiter_enabled();
                if limiter_enabled != *limiter_was_enabled {
                    limiter.reset();
                    *limiter_was_enabled = limiter_enabled;
                }

                self.armed_pan_law = current.pan_law();
                *armed_pan_slots = 0;
                let pan_sample_rate = current.sample_rate() as f32;
                for (id, params) in current.tracks() {
                    if *id == master || *armed_pan_slots >= MAX_TRACK_SLOTS {
                        continue;
                    }
                    let (gain_l, gain_r) = params.pan_gains(self.armed_pan_law);
                    let slot = *armed_pan_slots;
                    if armed_pan_gains[slot].0 != *id {
                        if armed_pan_armed[slot] {
                            *pan_automation_resets = pan_automation_resets.wrapping_add(1);
                        }
                        armed_pan_armed[slot] = false;
                    }
                    armed_pan_gains[slot] = (*id, gain_l, gain_r);
                    armed_pan_l[slot].set_sample_rate(pan_sample_rate);
                    armed_pan_r[slot].set_sample_rate(pan_sample_rate);
                    if !armed_pan_armed[slot] {
                        armed_pan_l[slot].snap_to(gain_l);
                        armed_pan_r[slot].snap_to(gain_r);
                    }
                    *armed_pan_slots += 1;
                }

                *armed_send_slots = 0;
                let send_sample_rate = current.sample_rate() as f32;
                let send_routing = current.routing();
                for node in send_routing.slots() {
                    for route in send_routing.routes(node) {
                        let Some(edge) = route.edge() else {
                            continue;
                        };
                        if *armed_send_slots >= SEND_SLOTS {
                            *send_capacity_drops = send_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_send_slots;
                        let static_gain = route.gain();
                        if armed_sends[slot].0 != edge {
                            if armed_send_armed[slot] {
                                *send_automation_resets = send_automation_resets.wrapping_add(1);
                            }
                            armed_send_armed[slot] = false;
                        }
                        armed_sends[slot] = (edge, static_gain);
                        armed_send_gain[slot].set_sample_rate(send_sample_rate);
                        if !armed_send_armed[slot] {
                            armed_send_gain[slot].snap_to(static_gain);
                        }
                        *armed_send_slots += 1;
                    }
                }

                *armed_master_gain = current.master_gain();
                *armed_master_pan_left = current.master_pan_left();
                *armed_master_pan_right = current.master_pan_right();
                armed_master_pan_l.set_sample_rate(current.sample_rate() as f32);
                armed_master_pan_r.set_sample_rate(current.sample_rate() as f32);
                if !*armed_master_pan_armed {
                    armed_master_pan_l.snap_to(current.master_pan_left());
                    armed_master_pan_r.snap_to(current.master_pan_right());
                }

                *armed_insert_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.strip().iter().copied() {
                        if *armed_insert_slots >= PDC_SLOTS && *id != master {
                            *insert_strip_capacity_drops =
                                insert_strip_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_insert_slots;
                        let sample_rate = current.sample_rate() as f32;
                        match &mut armed_strips[slot] {
                            (existing, Some(strip)) if *existing == *id => {
                                strip.set_params(params);
                                strip.set_sample_rate(sample_rate);
                            }
                            entry => {
                                *entry = (*id, Some(ChannelStrip::new(params, sample_rate)));
                            }
                        }
                        *armed_insert_slots += 1;
                    }
                }

                *armed_modulation_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.modulation().iter().copied() {
                        if *armed_modulation_slots >= PDC_SLOTS && *id != master {
                            *insert_strip_capacity_drops =
                                insert_strip_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_modulation_slots;
                        let (existing, was_armed) = armed_modulations[slot];
                        if existing == *id && was_armed {
                            modulation_pool[slot].set_sample_rate(current.sample_rate() as f32);
                            modulation_pool[slot].set_params(params);
                        } else {
                            modulation_pool[slot].reset();
                            modulation_pool[slot].set_sample_rate(current.sample_rate() as f32);
                            modulation_pool[slot].set_params(params);
                            armed_modulations[slot] = (*id, true);
                        }
                        *armed_modulation_slots += 1;
                    }
                }

                *armed_reverb_slots = 0;
                if current.sample_rate() == *armed_reverb_sample_rate {
                    for (id, insert) in master_last(current) {
                        for params in insert.reverb().iter().copied() {
                            if *armed_reverb_slots >= PDC_SLOTS && *id != master {
                                *insert_reverb_capacity_drops =
                                    insert_reverb_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            let slot = *armed_reverb_slots;
                            let sample_rate = current.sample_rate() as f32;
                            let (existing, was_armed) = armed_reverbs[slot];
                            if existing == *id && was_armed {
                                reverb_pool[slot].set_params(params);
                            } else {
                                reverb_pool[slot].set_sample_rate(sample_rate);
                                reverb_pool[slot].set_params(params);
                                armed_reverbs[slot] = (*id, true);
                            }
                            *armed_reverb_slots += 1;
                        }
                    }
                } else {
                    *insert_reverb_rate_rejects = insert_reverb_rate_rejects.wrapping_add(1);
                }

                *armed_conv_slots = 0;
                if current.sample_rate() == *armed_conv_sample_rate {
                    for (id, insert) in master_last(current) {
                        for plan in insert.convolution() {
                            if *armed_conv_slots >= PDC_SLOTS && *id != master {
                                *insert_convolution_capacity_drops =
                                    insert_convolution_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            let slot = *armed_conv_slots;
                            if plan.ir_frames() == 0
                                || plan.ir_frames()
                                    > crate::insert::convolution_ir_capacity_frames(
                                        *armed_conv_sample_rate,
                                    )
                            {
                                *insert_convolution_rejects =
                                    insert_convolution_rejects.wrapping_add(1);
                                continue;
                            }
                            let (existing, was_armed) = armed_convs[slot];
                            if existing == *id
                                && was_armed
                                && armed_conv_ir_hashes[slot] == plan.ir_hash()
                            {
                                conv_pool[slot].set_params(plan.params());
                            } else {
                                let right = plan.ir_r().unwrap_or_else(|| plan.ir());
                                let accepted = conv_pool[slot].set_impulse_response(
                                    plan.ir(),
                                    plan.silence(),
                                    plan.silence(),
                                    right,
                                );
                                if accepted != plan.ir_frames() {
                                    *insert_convolution_rejects =
                                        insert_convolution_rejects.wrapping_add(1);
                                    continue;
                                }
                                conv_pool[slot].set_params(plan.params());
                                armed_convs[slot] = (*id, true);
                                armed_conv_ir_hashes[slot] = plan.ir_hash();
                            }
                            *armed_conv_slots += 1;
                        }
                    }
                } else {
                    let unarmed = current
                        .inserts()
                        .values()
                        .map(|insert| insert.convolution().len())
                        .sum::<usize>() as u64;
                    *insert_convolution_rejects = insert_convolution_rejects.wrapping_add(unarmed);
                }

                *armed_sample_delay_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.sample_delay().iter().copied() {
                        if *armed_sample_delay_slots >= PDC_SLOTS && *id != master {
                            *insert_sample_delay_capacity_drops =
                                insert_sample_delay_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        if params.is_identity() {
                            continue;
                        }
                        if params.delay_samples > *sample_delay_capacity {
                            *insert_sample_delay_capacity_rejects =
                                insert_sample_delay_capacity_rejects.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_sample_delay_slots;
                        let (existing, was_armed) = armed_sample_delays[slot];
                        if existing == *id && was_armed {
                            sample_delay_pool[slot].set_params(params);
                        } else {
                            sample_delay_pool[slot].reset();
                            sample_delay_pool[slot].set_params(params);
                            armed_sample_delays[slot] = (*id, true);
                        }
                        *armed_sample_delay_slots += 1;
                    }
                }

                let tape_rate_changed = current.sample_rate() != *armed_tape_sample_rate;
                *armed_tape_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.saturation().iter().copied() {
                        if *armed_tape_slots >= PDC_SLOTS && *id != master {
                            *insert_tape_capacity_drops =
                                insert_tape_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_tape_slots;
                        let (existing, was_armed) = armed_tapes[slot];
                        if existing == *id && was_armed {
                            if tape_rate_changed {
                                tape_pool[slot].configure(current.sample_rate() as f32);
                            }
                            tape_pool[slot].set_params(params);
                        } else {
                            tape_pool[slot].configure(current.sample_rate() as f32);
                            tape_pool[slot].set_params(params);
                            armed_tapes[slot] = (*id, true);
                        }
                        *armed_tape_slots += 1;
                    }
                }
                *armed_tape_sample_rate = current.sample_rate();

                *armed_clipper_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.clipper().iter().copied() {
                        if *armed_clipper_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_clipper_slots;
                        clipper_pool[slot].set_params(params);
                        armed_clippers[slot] = (*id, true);
                        *armed_clipper_slots += 1;
                    }
                }
                let snap_rate_f32 = current.sample_rate() as f32;
                let prev_amp_cab_slots = *armed_amp_cab_slots;
                *armed_amp_cab_slots = 0;
                for (id, insert) in master_last(current) {
                    for (idx, params) in insert.amp_cab().iter().copied().enumerate() {
                        if *armed_amp_cab_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_amp_cab_slots;
                        let (existing, was_armed) = armed_amp_cabs[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            amp_cab_pool[slot].set_sample_rate(snap_rate_f32);
                            amp_cab_pool[slot].reset();
                        }
                        match insert.amp_cab_ir().get(idx).and_then(|ir| ir.as_ref()) {
                            Some(taps) => {
                                amp_cab_pool[slot].set_custom_cab_ir(taps);
                            }
                            None => {
                                amp_cab_pool[slot].clear_custom_cab_ir();
                            }
                        }
                        amp_cab_pool[slot].set_params(params);
                        armed_amp_cabs[slot] = (*id, true);
                        *armed_amp_cab_slots += 1;
                    }
                }
                for slot in *armed_amp_cab_slots..prev_amp_cab_slots {
                    armed_amp_cabs[slot].1 = false;
                }
                let prev_multiband_slots = *armed_multiband_slots;
                *armed_multiband_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.multiband_comp().iter().copied() {
                        if *armed_multiband_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_multiband_slots;
                        let (existing, was_armed) = armed_multibands[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            multiband_pool[slot].set_sample_rate(snap_rate_f32);
                            multiband_pool[slot].reset();
                        }
                        multiband_pool[slot].set_params(params);
                        armed_multibands[slot] = (*id, true);
                        *armed_multiband_slots += 1;
                    }
                }
                for slot in *armed_multiband_slots..prev_multiband_slots {
                    armed_multibands[slot].1 = false;
                }
                let prev_deesser_slots = *armed_deesser_slots;
                *armed_deesser_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.deesser().iter().copied() {
                        if *armed_deesser_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_deesser_slots;
                        let (existing, was_armed) = armed_deessers[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            deesser_pool[slot].set_sample_rate(snap_rate_f32);
                            deesser_pool[slot].reset();
                        }
                        deesser_pool[slot].set_params(params);
                        armed_deessers[slot] = (*id, true);
                        *armed_deesser_slots += 1;
                    }
                }
                for slot in *armed_deesser_slots..prev_deesser_slots {
                    armed_deessers[slot].1 = false;
                }
                let prev_vocal_rider_slots = *armed_vocal_rider_slots;
                *armed_vocal_rider_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.vocal_rider().iter().copied() {
                        if *armed_vocal_rider_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_vocal_rider_slots;
                        let (existing, was_armed) = armed_vocal_riders[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            vocal_rider_pool[slot].set_sample_rate(snap_rate_f32);
                            vocal_rider_pool[slot].reset();
                        }
                        vocal_rider_pool[slot].set_params(params);
                        armed_vocal_riders[slot] = (*id, true);
                        *armed_vocal_rider_slots += 1;
                    }
                }
                for slot in *armed_vocal_rider_slots..prev_vocal_rider_slots {
                    armed_vocal_riders[slot].1 = false;
                }
                let prev_vocal_shifter_slots = *armed_vocal_shifter_slots;
                *armed_vocal_shifter_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.vocal_shifter().iter().copied() {
                        if *armed_vocal_shifter_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_vocal_shifter_slots;
                        let (existing, was_armed) = armed_vocal_shifters[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            vocal_shifter_pool[slot].set_sample_rate(snap_rate_f32);
                            vocal_shifter_pool[slot].reset();
                        }
                        vocal_shifter_pool[slot].set_params(params);
                        armed_vocal_shifters[slot] = (*id, true);
                        *armed_vocal_shifter_slots += 1;
                    }
                }
                for slot in *armed_vocal_shifter_slots..prev_vocal_shifter_slots {
                    armed_vocal_shifters[slot].1 = false;
                }
                let prev_gate_slots = *armed_gate_slots;
                *armed_gate_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.gate().iter().copied() {
                        if *armed_gate_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_gate_slots;
                        let (existing, was_armed) = armed_gates[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            gate_pool[slot].set_sample_rate(snap_rate_f32);
                            gate_pool[slot].reset();
                        }
                        gate_pool[slot].set_params(params);
                        armed_gates[slot] = (*id, true);
                        *armed_gate_slots += 1;
                    }
                }
                for slot in *armed_gate_slots..prev_gate_slots {
                    armed_gates[slot].1 = false;
                }
                *armed_limiter_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.limiter().iter().copied() {
                        if *armed_limiter_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_limiter_slots;
                        let (existing, was_armed) = armed_limiters[slot];
                        if existing != *id || !was_armed {
                            limiter_pool[slot].reset();
                        }
                        limiter_pool[slot].configure(params.config(snap_rate_f32));
                        armed_limiters[slot] = (*id, true);
                        *armed_limiter_slots += 1;
                    }
                }
                *armed_transient_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.transient().iter().copied() {
                        if *armed_transient_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_transient_slots;
                        let (existing, was_armed) = armed_transients[slot];
                        if existing != *id || !was_armed {
                            transient_pool[slot] = TransientShaper::new();
                        }
                        armed_transient_params[slot] = params;
                        armed_transients[slot] = (*id, true);
                        *armed_transient_slots += 1;
                    }
                }
                *armed_crusher_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.crusher().iter().copied() {
                        if *armed_crusher_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_crusher_slots;
                        let (existing, was_armed) = armed_crushers[slot];
                        if existing != *id || !was_armed {
                            crusher_pool[slot] = BitCrusher::new();
                        }
                        armed_crusher_params[slot] = params;
                        armed_crushers[slot] = (*id, true);
                        *armed_crusher_slots += 1;
                    }
                }
                *armed_comb_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.comb().iter().copied() {
                        if *armed_comb_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_comb_slots;
                        let (existing, was_armed) = armed_combs[slot];
                        let sanitised = params.sanitised();
                        if existing != *id || !was_armed {
                            comb_pool[slot][0].reset();
                            comb_pool[slot][1].reset();
                        }
                        comb_pool[slot][0].tune(
                            current.sample_rate() as f32,
                            sanitised.freq_hz,
                            sanitised.resonance,
                        );
                        comb_pool[slot][1].tune(
                            current.sample_rate() as f32,
                            sanitised.freq_hz,
                            sanitised.resonance,
                        );
                        armed_comb_params[slot] = sanitised;
                        armed_combs[slot] = (*id, true);
                        *armed_comb_slots += 1;
                    }
                }
                *armed_noise_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.noise().iter().copied() {
                        if *armed_noise_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_noise_slots;
                        let (existing, was_armed) = armed_noises[slot];
                        if existing != *id || !was_armed {
                            noise_pool[slot].reset();
                            noise_pool[slot].reseed(params.seed_u32());
                        }
                        armed_noise_params[slot] = params;
                        armed_noises[slot] = (*id, true);
                        *armed_noise_slots += 1;
                    }
                }

                *armed_delay_slots = 0;
                if current.sample_rate() == *armed_delay_sample_rate {
                    for (id, insert) in master_last(current) {
                        for params in insert.delay().iter().copied() {
                            if *armed_delay_slots >= PDC_SLOTS && *id != master {
                                *insert_delay_capacity_drops =
                                    insert_delay_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            let slot = *armed_delay_slots;
                            let (existing, was_armed) = armed_delays[slot];
                            if existing == *id && was_armed {
                                armed_delay_params[slot] = params;
                            } else {
                                delay_pool[slot].reset();
                                armed_delay_params[slot] = params;
                                armed_delays[slot] = (*id, true);
                            }
                            *armed_delay_slots += 1;
                        }
                    }
                } else {
                    *insert_delay_rate_rejects = insert_delay_rate_rejects.wrapping_add(1);
                }

                *armed_track_stage_order_slots = 0;
                for (id, insert) in master_last(current) {
                    if insert.is_empty() {
                        continue;
                    }
                    if *armed_track_stage_order_slots >= PDC_SLOTS && *id != master {
                        continue;
                    }
                    let track = *id;
                    let mut active_stages = CANONICAL_INSERT_STAGES;
                    let mut active_len: u8 = 0;
                    for &stage in insert.stage_order() {
                        let armed = match stage {
                            InsertStage::SampleDelay => armed_sample_delays[track_slot_range(
                                &armed_sample_delays[..*armed_sample_delay_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Noise => armed_noises
                                [track_slot_range(&armed_noises[..*armed_noise_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Strip => armed_strips
                                [track_slot_range(&armed_strips[..*armed_insert_slots], track)]
                            .iter()
                            .any(|(_, s)| s.is_some()),
                            InsertStage::Modulation => armed_modulations[track_slot_range(
                                &armed_modulations[..*armed_modulation_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Transient => armed_transients[track_slot_range(
                                &armed_transients[..*armed_transient_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Tape => armed_tapes
                                [track_slot_range(&armed_tapes[..*armed_tape_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Gate => armed_gates
                                [track_slot_range(&armed_gates[..*armed_gate_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Crusher => armed_crushers
                                [track_slot_range(&armed_crushers[..*armed_crusher_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Comb => armed_combs
                                [track_slot_range(&armed_combs[..*armed_comb_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Clipper => armed_clippers
                                [track_slot_range(&armed_clippers[..*armed_clipper_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::AmpCab => armed_amp_cabs
                                [track_slot_range(&armed_amp_cabs[..*armed_amp_cab_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::VocalRider => armed_vocal_riders[track_slot_range(
                                &armed_vocal_riders[..*armed_vocal_rider_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::DeEsser => armed_deessers
                                [track_slot_range(&armed_deessers[..*armed_deesser_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Exciter => false,
                            InsertStage::VocalShifter => armed_vocal_shifters[track_slot_range(
                                &armed_vocal_shifters[..*armed_vocal_shifter_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::MultibandComp => armed_multibands[track_slot_range(
                                &armed_multibands[..*armed_multiband_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Reverb => armed_reverbs
                                [track_slot_range(&armed_reverbs[..*armed_reverb_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Convolution => armed_convs
                                [track_slot_range(&armed_convs[..*armed_conv_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Delay => armed_delays
                                [track_slot_range(&armed_delays[..*armed_delay_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Limiter => armed_limiters
                                [track_slot_range(&armed_limiters[..*armed_limiter_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                        };
                        if armed {
                            active_stages[usize::from(active_len)] = stage;
                            active_len += 1;
                        }
                    }
                    if active_len > 0 {
                        let slot = *armed_track_stage_order_slots;
                        armed_track_stage_orders[slot] = (track, (active_stages, active_len));
                        *armed_track_stage_order_slots += 1;
                    }
                }

                {
                    let routing = current.routing();
                    let sample_rate = current.sample_rate() as f32;
                    *armed_lane_slots = 0;
                    let lane_reverb_rate_ok = current.sample_rate() == *armed_reverb_sample_rate;
                    if !lane_reverb_rate_ok
                        && current
                            .lane_chains()
                            .values()
                            .flatten()
                            .any(|group| !group.insert().reverb().is_empty())
                    {
                        *insert_reverb_rate_rejects = insert_reverb_rate_rejects.wrapping_add(1);
                    }
                    let lane_conv_rate_ok = current.sample_rate() == *armed_conv_sample_rate;
                    if !lane_conv_rate_ok {
                        let unarmed = current
                            .lane_chains()
                            .values()
                            .flatten()
                            .map(|group| group.insert().convolution().len())
                            .sum::<usize>() as u64;
                        *insert_convolution_rejects =
                            insert_convolution_rejects.wrapping_add(unarmed);
                    }
                    let lane_delay_rate_ok = current.sample_rate() == *armed_delay_sample_rate;
                    if !lane_delay_rate_ok {
                        let unarmed = current
                            .lane_chains()
                            .values()
                            .flatten()
                            .map(|group| group.insert().delay().len())
                            .sum::<usize>() as u64;
                        *insert_delay_rate_rejects =
                            insert_delay_rate_rejects.wrapping_add(unarmed);
                    }
                    for (track, groups) in current.lane_chains() {
                        for group in groups {
                            let insert = group.insert();
                            if insert.is_empty() {
                                continue;
                            }
                            for n in [
                                insert.strip().len(),
                                insert.reverb().len(),
                                insert.convolution().len(),
                                insert.sample_delay().len(),
                                insert.saturation().len(),
                                insert.delay().len(),
                                insert.modulation().len(),
                                insert.clipper().len(),
                                insert.gate().len(),
                                insert.limiter().len(),
                                insert.transient().len(),
                                insert.crusher().len(),
                                insert.comb().len(),
                                insert.noise().len(),
                                insert.amp_cab().len(),
                                insert.multiband_comp().len(),
                                insert.deesser().len(),
                                insert.vocal_rider().len(),
                                insert.vocal_shifter().len(),
                            ] {
                                if n > 1 {
                                    *insert_lane_multi_device_drops =
                                        insert_lane_multi_device_drops.wrapping_add((n - 1) as u64);
                                }
                            }
                            if *armed_lane_slots >= LANE_INSERT_SLOTS {
                                continue;
                            }
                            let slot = *armed_lane_slots;
                            let first_key = group.first_key();
                            let same_identity = armed_lane_strips[slot].0 == *track
                                && armed_lane_strips[slot].1 == first_key;
                            match insert.strip().first().copied() {
                                Some(params) => match &mut armed_lane_strips[slot] {
                                    (_, _, Some(strip)) if same_identity => {
                                        strip.set_params(params);
                                        strip.set_sample_rate(sample_rate);
                                    }
                                    entry => {
                                        *entry = (
                                            *track,
                                            first_key,
                                            Some(ChannelStrip::new(params, sample_rate)),
                                        );
                                    }
                                },
                                None => {
                                    armed_lane_strips[slot] = (*track, first_key, None);
                                }
                            }
                            if lane_reverb_rate_ok {
                                if let Some(params) = insert.reverb().first().copied() {
                                    if same_identity && armed_lane_reverbs[slot] {
                                        lane_reverb_pool[slot].set_params(params);
                                    } else {
                                        lane_reverb_pool[slot].set_sample_rate(sample_rate);
                                        lane_reverb_pool[slot].set_params(params);
                                        armed_lane_reverbs[slot] = true;
                                    }
                                } else {
                                    armed_lane_reverbs[slot] = false;
                                }
                            } else {
                                armed_lane_reverbs[slot] = false;
                            }
                            if lane_conv_rate_ok {
                                match insert.convolution().first() {
                                    Some(plan)
                                        if plan.ir_frames() > 0
                                            && plan.ir_frames()
                                                <= crate::insert::convolution_ir_capacity_frames(
                                                    *armed_conv_sample_rate,
                                                ) =>
                                    {
                                        if same_identity
                                            && armed_lane_convs[slot]
                                            && armed_lane_conv_ir_hashes[slot] == plan.ir_hash()
                                        {
                                            lane_conv_pool[slot].set_params(plan.params());
                                        } else {
                                            let right = plan.ir_r().unwrap_or_else(|| plan.ir());
                                            let accepted = lane_conv_pool[slot]
                                                .set_impulse_response(
                                                    plan.ir(),
                                                    plan.silence(),
                                                    plan.silence(),
                                                    right,
                                                );
                                            if accepted != plan.ir_frames() {
                                                *insert_convolution_rejects =
                                                    insert_convolution_rejects.wrapping_add(1);
                                                armed_lane_convs[slot] = false;
                                            } else {
                                                lane_conv_pool[slot].set_params(plan.params());
                                                armed_lane_convs[slot] = true;
                                                armed_lane_conv_ir_hashes[slot] = plan.ir_hash();
                                            }
                                        }
                                    }
                                    Some(_) => {
                                        *insert_convolution_rejects =
                                            insert_convolution_rejects.wrapping_add(1);
                                        armed_lane_convs[slot] = false;
                                    }
                                    None => {
                                        armed_lane_convs[slot] = false;
                                    }
                                }
                            } else {
                                armed_lane_convs[slot] = false;
                            }
                            match insert.sample_delay().first().copied() {
                                Some(params) if !params.is_identity() => {
                                    if params.delay_samples > *sample_delay_capacity {
                                        *insert_sample_delay_capacity_rejects =
                                            insert_sample_delay_capacity_rejects.wrapping_add(1);
                                        armed_lane_sample_delays[slot] = false;
                                    } else if same_identity && armed_lane_sample_delays[slot] {
                                        lane_sample_delay_pool[slot].set_params(params);
                                    } else {
                                        lane_sample_delay_pool[slot].reset();
                                        lane_sample_delay_pool[slot].set_params(params);
                                        armed_lane_sample_delays[slot] = true;
                                    }
                                }
                                _ => {
                                    armed_lane_sample_delays[slot] = false;
                                }
                            }
                            match insert.saturation().first().copied() {
                                Some(params) => {
                                    if same_identity && armed_lane_tapes[slot] {
                                        if tape_rate_changed {
                                            lane_tape_pool[slot].configure(sample_rate);
                                        }
                                        lane_tape_pool[slot].set_params(params);
                                    } else {
                                        lane_tape_pool[slot].configure(sample_rate);
                                        lane_tape_pool[slot].set_params(params);
                                        armed_lane_tapes[slot] = true;
                                    }
                                }
                                None => {
                                    armed_lane_tapes[slot] = false;
                                }
                            }
                            if lane_delay_rate_ok {
                                match insert.delay().first().copied() {
                                    Some(params) => {
                                        if same_identity && armed_lane_delays[slot] {
                                            armed_lane_delay_params[slot] = params;
                                        } else {
                                            lane_delay_pool[slot].reset();
                                            armed_lane_delay_params[slot] = params;
                                            armed_lane_delays[slot] = true;
                                        }
                                    }
                                    None => {
                                        armed_lane_delays[slot] = false;
                                    }
                                }
                            } else {
                                armed_lane_delays[slot] = false;
                            }
                            match insert.modulation().first().copied() {
                                Some(params) => {
                                    if same_identity && armed_lane_modulations[slot] {
                                        lane_modulation_pool[slot].set_params(params);
                                    } else {
                                        lane_modulation_pool[slot]
                                            .set_sample_rate(*armed_reverb_sample_rate as f32);
                                        lane_modulation_pool[slot].reset();
                                        lane_modulation_pool[slot].set_params(params);
                                        armed_lane_modulations[slot] = true;
                                    }
                                }
                                None => {
                                    armed_lane_modulations[slot] = false;
                                }
                            }
                            match insert.clipper().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_clippers[slot]
                                        || tape_rate_changed
                                    {
                                        lane_clipper_pool[slot].configure(sample_rate);
                                    }
                                    lane_clipper_pool[slot].set_params(params);
                                    armed_lane_clippers[slot] = true;
                                }
                                None => {
                                    armed_lane_clippers[slot] = false;
                                }
                            }
                            match insert.amp_cab().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_amp_cabs[slot]
                                        || tape_rate_changed
                                    {
                                        lane_amp_cab_pool[slot].set_sample_rate(sample_rate);
                                        lane_amp_cab_pool[slot].reset();
                                    }
                                    match insert.amp_cab_ir().first().and_then(|ir| ir.as_ref()) {
                                        Some(taps) => {
                                            lane_amp_cab_pool[slot].set_custom_cab_ir(taps);
                                        }
                                        None => {
                                            lane_amp_cab_pool[slot].clear_custom_cab_ir();
                                        }
                                    }
                                    lane_amp_cab_pool[slot].set_params(params);
                                    armed_lane_amp_cabs[slot] = true;
                                }
                                None => {
                                    armed_lane_amp_cabs[slot] = false;
                                }
                            }
                            match insert.multiband_comp().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_multibands[slot]
                                        || tape_rate_changed
                                    {
                                        lane_multiband_pool[slot].set_sample_rate(sample_rate);
                                        lane_multiband_pool[slot].reset();
                                    }
                                    lane_multiband_pool[slot].set_params(params);
                                    armed_lane_multibands[slot] = true;
                                }
                                None => {
                                    armed_lane_multibands[slot] = false;
                                }
                            }
                            match insert.deesser().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_deessers[slot]
                                        || tape_rate_changed
                                    {
                                        lane_deesser_pool[slot].set_sample_rate(sample_rate);
                                        lane_deesser_pool[slot].reset();
                                    }
                                    lane_deesser_pool[slot].set_params(params);
                                    armed_lane_deessers[slot] = true;
                                }
                                None => {
                                    armed_lane_deessers[slot] = false;
                                }
                            }
                            match insert.vocal_rider().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_vocal_riders[slot]
                                        || tape_rate_changed
                                    {
                                        lane_vocal_rider_pool[slot].set_sample_rate(sample_rate);
                                        lane_vocal_rider_pool[slot].reset();
                                    }
                                    lane_vocal_rider_pool[slot].set_params(params);
                                    armed_lane_vocal_riders[slot] = true;
                                }
                                None => {
                                    armed_lane_vocal_riders[slot] = false;
                                }
                            }
                            match insert.vocal_shifter().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_vocal_shifters[slot]
                                        || tape_rate_changed
                                    {
                                        lane_vocal_shifter_pool[slot].set_sample_rate(sample_rate);
                                        lane_vocal_shifter_pool[slot].reset();
                                    }
                                    lane_vocal_shifter_pool[slot].set_params(params);
                                    armed_lane_vocal_shifters[slot] = true;
                                }
                                None => {
                                    armed_lane_vocal_shifters[slot] = false;
                                }
                            }
                            match insert.gate().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_gates[slot]
                                        || tape_rate_changed
                                    {
                                        lane_gate_pool[slot].set_sample_rate(sample_rate);
                                        lane_gate_pool[slot].reset();
                                    }
                                    lane_gate_pool[slot].set_params(params);
                                    armed_lane_gates[slot] = true;
                                }
                                None => {
                                    armed_lane_gates[slot] = false;
                                }
                            }
                            match insert.limiter().first().copied() {
                                Some(params) => {
                                    if !same_identity || !armed_lane_limiters[slot] {
                                        lane_limiter_pool[slot].reset();
                                    }
                                    lane_limiter_pool[slot].configure(params.config(sample_rate));
                                    armed_lane_limiters[slot] = true;
                                }
                                None => {
                                    armed_lane_limiters[slot] = false;
                                }
                            }
                            match insert.transient().first().copied() {
                                Some(params) => {
                                    if !same_identity || !armed_lane_transients[slot] {
                                        lane_transient_pool[slot] = TransientShaper::new();
                                    }
                                    armed_lane_transient_params[slot] = params;
                                    armed_lane_transients[slot] = true;
                                }
                                None => {
                                    armed_lane_transients[slot] = false;
                                }
                            }
                            match insert.crusher().first().copied() {
                                Some(params) => {
                                    if !same_identity || !armed_lane_crushers[slot] {
                                        lane_crusher_pool[slot] = BitCrusher::new();
                                    }
                                    armed_lane_crusher_params[slot] = params;
                                    armed_lane_crushers[slot] = true;
                                }
                                None => {
                                    armed_lane_crushers[slot] = false;
                                }
                            }
                            match insert.comb().first().copied() {
                                Some(params) => {
                                    let sanitised = params.sanitised();
                                    if !same_identity || !armed_lane_combs[slot] {
                                        lane_comb_pool[slot][0].reset();
                                        lane_comb_pool[slot][1].reset();
                                    }
                                    lane_comb_pool[slot][0].tune(
                                        current.sample_rate() as f32,
                                        sanitised.freq_hz,
                                        sanitised.resonance,
                                    );
                                    lane_comb_pool[slot][1].tune(
                                        current.sample_rate() as f32,
                                        sanitised.freq_hz,
                                        sanitised.resonance,
                                    );
                                    armed_lane_comb_params[slot] = sanitised;
                                    armed_lane_combs[slot] = true;
                                }
                                None => {
                                    armed_lane_combs[slot] = false;
                                }
                            }
                            match insert.noise().first().copied() {
                                Some(params) => {
                                    if !same_identity || !armed_lane_noises[slot] {
                                        lane_noise_pool[slot].reset();
                                        lane_noise_pool[slot].reseed(params.seed_u32());
                                    }
                                    armed_lane_noise_params[slot] = params;
                                    armed_lane_noises[slot] = true;
                                }
                                None => {
                                    armed_lane_noises[slot] = false;
                                }
                            }
                            let mut active_stages = CANONICAL_INSERT_STAGES;
                            let mut active_len: u8 = 0;
                            for &stage in insert.stage_order() {
                                let armed = match stage {
                                    InsertStage::SampleDelay => armed_lane_sample_delays[slot],
                                    InsertStage::Noise => armed_lane_noises[slot],
                                    InsertStage::Gate => armed_lane_gates[slot],
                                    InsertStage::Strip => armed_lane_strips[slot].2.is_some(),
                                    InsertStage::Modulation => armed_lane_modulations[slot],
                                    InsertStage::Transient => armed_lane_transients[slot],
                                    InsertStage::Tape => armed_lane_tapes[slot],
                                    InsertStage::Crusher => armed_lane_crushers[slot],
                                    InsertStage::Comb => armed_lane_combs[slot],
                                    InsertStage::Clipper => armed_lane_clippers[slot],
                                    InsertStage::Reverb => armed_lane_reverbs[slot],
                                    InsertStage::Convolution => false,
                                    InsertStage::Delay => armed_lane_delays[slot],
                                    InsertStage::Limiter => armed_lane_limiters[slot],
                                    InsertStage::AmpCab => armed_lane_amp_cabs[slot],
                                    InsertStage::MultibandComp => armed_lane_multibands[slot],
                                    InsertStage::DeEsser => armed_lane_deessers[slot],
                                    InsertStage::VocalRider => armed_lane_vocal_riders[slot],
                                    InsertStage::VocalShifter => armed_lane_vocal_shifters[slot],
                                    InsertStage::Exciter => false,
                                };
                                if armed {
                                    active_stages[usize::from(active_len)] = stage;
                                    active_len += 1;
                                }
                            }
                            armed_lane_stage_orders[slot] = (active_stages, active_len);
                            *armed_lane_slots += 1;
                        }
                    }

                    *lane_key_edges_declared =
                        lane_key_edges_declared.wrapping_add(routing.lane_edges_declared() as u64);
                    *lane_key_edges_evaluated = lane_key_edges_evaluated
                        .wrapping_add(routing.lane_edges_evaluated() as u64);
                    *lane_key_edges_unevaluated = lane_key_edges_unevaluated.wrapping_add(
                        (routing.lane_edges_declared() - routing.lane_edges_evaluated()) as u64,
                    );
                    let group_drops_total = synth.group_drops();
                    *lane_group_capacity_drops = lane_group_capacity_drops
                        .wrapping_add(group_drops_total - *lane_group_drops_seen);
                    *lane_group_drops_seen = group_drops_total;
                    *lane_group_capacity_drops = lane_group_capacity_drops.wrapping_add(
                        routing
                            .lane_key_tap_slots()
                            .saturating_sub(LANE_KEY_TAP_SLOTS) as u64,
                    );
                    *lane_active_track_count = 0;
                    for (track, groups) in current.lane_chains() {
                        if groups.is_empty() || *track == master {
                            continue;
                        }
                        let synth_ok = synth.lane_groups_armed_for(track) == groups.len();
                        let chains_ok = groups.iter().all(|group| {
                            group.insert().is_empty()
                                || armed_lane_strips[..*armed_lane_slots]
                                    .iter()
                                    .any(|(id, key, _)| id == track && *key == group.first_key())
                        });
                        if !synth_ok {
                            continue;
                        }
                        if !chains_ok {
                            *lane_group_capacity_drops = lane_group_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let choke_split = current
                            .sfz_plan(track)
                            .is_some_and(|plan| lane_choke_split(plan.prepared(), groups));
                        if choke_split {
                            *lane_choke_fallbacks = lane_choke_fallbacks.wrapping_add(1);
                            continue;
                        }
                        let bus_fallback = routing.has_incoming_audio(track)
                            && (armed_strips[..*armed_insert_slots]
                                .iter()
                                .any(|(id, strip)| id == track && strip.is_some())
                                || armed_reverbs[..*armed_reverb_slots]
                                    .iter()
                                    .any(|(id, armed)| *armed && id == track)
                                || armed_convs[..*armed_conv_slots]
                                    .iter()
                                    .any(|(id, armed)| *armed && id == track));
                        if bus_fallback {
                            *lane_bus_fallbacks = lane_bus_fallbacks.wrapping_add(1);
                            continue;
                        }
                        if *lane_active_track_count < lane_active_tracks.len() {
                            lane_active_tracks[*lane_active_track_count] = *track;
                            *lane_active_track_count += 1;
                        }
                    }
                }

                match current.metronome() {
                    Some(plan) => {
                        let grid_changed = *armed_metronome_grid_digest != plan.grid_digest();
                        *armed_metronome_enabled = true;
                        *armed_metronome_ticks_per_beat = plan.ticks_per_beat();
                        *armed_metronome_beats_per_bar = plan.beats_per_bar();
                        *armed_metronome_grid_digest = plan.grid_digest();
                        if grid_changed {
                            metronome.request_resync(transport.position_ticks());
                        }
                    }
                    None => {
                        *armed_metronome_enabled = false;
                        *armed_metronome_ticks_per_beat = 0;
                        *armed_metronome_beats_per_bar = 0;
                        *armed_metronome_grid_digest = 0;
                        metronome.silence();
                    }
                }
            }

            let running = transport.is_playing();
            {
                let cc_bank: &TrackControlChangeBank = &*control_change;
                for &event in &scratch_events[post_seek_start..drained] {
                    if let EngineEvent::NoteOn {
                        track,
                        pitch,
                        velocity,
                    } = event
                    {
                        let track_cc_probe = |controller: u8| cc_bank.value_for(track, controller);
                        let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(track) {
                            Some(&track_cc_probe)
                        } else {
                            None
                        };
                        if synth.note_on_with_sources(
                            track,
                            pitch,
                            velocity,
                            current.sfz_plan(&track).map(|plan| plan.prepared()),
                            track_cc,
                            running,
                        ) {
                            *note_steals = note_steals.wrapping_add(1);
                        }
                    }
                    if let EngineEvent::NoteOff { track, pitch } = event
                        && !synth.note_off_with_sources(
                            track,
                            pitch,
                            current.sfz_plan(&track).map(|plan| plan.prepared()),
                            running,
                        )
                    {
                        *orphan_note_offs = orphan_note_offs.wrapping_add(1);
                    }
                }
                for &(scope_track, controller, old, new) in &cc_crossings[..cc_crossing_count] {
                    for (track, plan) in current.sfz() {
                        if let Some(target) = scope_track
                            && target != *track
                        {
                            continue;
                        }
                        let track_cc_probe = |c: u8| cc_bank.value_for(*track, c);
                        let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(*track) {
                            Some(&track_cc_probe)
                        } else {
                            None
                        };
                        synth.trigger_cc(
                            *track,
                            plan.prepared(),
                            controller,
                            old,
                            new,
                            track_cc,
                            running,
                        );
                    }
                }
            }
            let block_start_frame = transport.position_frames();
            {
                let pan_slots = *armed_pan_slots;
                let mut share = BranchShare {
                    pdc: &mut *pdc,
                    edge_pdc: &mut *edge_pdc,
                    lane_pdc: &mut *lane_pdc,
                    phase_bank: &mut *phase_bank,
                    params: &mut *params,
                    control_change: &*control_change,
                    external_effects: current.external_effects(),
                    bank: &mut *bank,
                    armed_strips: &mut *armed_strips,
                    armed_insert_slots: &mut *armed_insert_slots,
                    reverb_pool: &mut *reverb_pool,
                    armed_reverbs: &mut *armed_reverbs,
                    armed_reverb_slots: &mut *armed_reverb_slots,
                    reverb_scratch: &mut *reverb_scratch,
                    tape_pool: &mut *tape_pool,
                    armed_tapes: &mut *armed_tapes,
                    armed_tape_slots: &mut *armed_tape_slots,
                    tape_io: &mut *tape_io,
                    tape_upsampled: &mut *tape_upsampled,
                    tape_scratch: &mut *tape_scratch,
                    clipper_pool: &mut *clipper_pool,
                    armed_clippers: &mut *armed_clippers,
                    armed_clipper_slots: &mut *armed_clipper_slots,
                    amp_cab_pool: &mut *amp_cab_pool,
                    armed_amp_cabs: &mut *armed_amp_cabs,
                    armed_amp_cab_slots: &mut *armed_amp_cab_slots,
                    multiband_pool: &mut *multiband_pool,
                    armed_multibands: &mut *armed_multibands,
                    armed_multiband_slots: &mut *armed_multiband_slots,
                    deesser_pool: &mut *deesser_pool,
                    armed_deessers: &mut *armed_deessers,
                    armed_deesser_slots: &mut *armed_deesser_slots,
                    vocal_rider_pool: &mut *vocal_rider_pool,
                    armed_vocal_riders: &mut *armed_vocal_riders,
                    armed_vocal_rider_slots: &mut *armed_vocal_rider_slots,
                    vocal_shifter_pool: &mut *vocal_shifter_pool,
                    armed_vocal_shifters: &mut *armed_vocal_shifters,
                    armed_vocal_shifter_slots: &mut *armed_vocal_shifter_slots,
                    gate_pool: &mut *gate_pool,
                    armed_gates: &mut *armed_gates,
                    armed_gate_slots: &mut *armed_gate_slots,
                    limiter_pool: &mut *limiter_pool,
                    armed_limiters: &mut *armed_limiters,
                    armed_limiter_slots: &mut *armed_limiter_slots,
                    transient_pool: &mut *transient_pool,
                    armed_transients: &mut *armed_transients,
                    armed_transient_slots: &mut *armed_transient_slots,
                    armed_transient_params: &mut *armed_transient_params,
                    crusher_pool: &mut *crusher_pool,
                    armed_crushers: &mut *armed_crushers,
                    armed_crusher_slots: &mut *armed_crusher_slots,
                    armed_crusher_params: &mut *armed_crusher_params,
                    comb_pool: &mut *comb_pool,
                    armed_combs: &mut *armed_combs,
                    armed_comb_slots: &mut *armed_comb_slots,
                    armed_comb_params: &mut *armed_comb_params,
                    noise_pool: &mut *noise_pool,
                    armed_noises: &mut *armed_noises,
                    armed_noise_slots: &mut *armed_noise_slots,
                    armed_noise_params: &mut *armed_noise_params,
                    insert_sample_rate: current.sample_rate() as f32,
                    sample_delay_pool: &mut *sample_delay_pool,
                    armed_sample_delays: &mut *armed_sample_delays,
                    armed_sample_delay_slots: &mut *armed_sample_delay_slots,
                    insert_sample_delay_frames: &mut *insert_sample_delay_frames,
                    conv_pool: &mut *conv_pool,
                    armed_convs: &mut *armed_convs,
                    armed_conv_slots: &mut *armed_conv_slots,
                    conv_scratch: &mut *conv_scratch,
                    delay_pool: &mut *delay_pool,
                    armed_delays: &mut *armed_delays,
                    armed_delay_slots: &mut *armed_delay_slots,
                    armed_delay_params: &mut *armed_delay_params,
                    modulation_pool: &mut *modulation_pool,
                    armed_modulations: &mut *armed_modulations,
                    armed_modulation_slots: &mut *armed_modulation_slots,
                    delay_scratch: &mut *delay_scratch,
                    armed_pan_l: &mut *armed_pan_l,
                    armed_pan_r: &mut *armed_pan_r,
                    armed_pan_slots: &mut *armed_pan_slots,
                    armed_pan_armed: &mut *armed_pan_armed,
                    armed_sends: &armed_sends[..*armed_send_slots],
                    armed_send_slots: &*armed_send_slots,
                    armed_send_gain: &mut *armed_send_gain,
                    armed_send_armed: &*armed_send_armed,
                    armed_send_replay: &mut *armed_send_replay,
                    send_advanced: &mut *send_advanced,
                    send_automation_frames: &mut *send_automation_frames,
                    track_scratch: &mut *track_scratch,
                    track_scratch_r: &mut *track_scratch_r,
                    rt_pool: &*rt_pool,
                    parallel_scratch_l: &mut *parallel_scratch_l,
                    parallel_scratch_r: &mut *parallel_scratch_r,
                    routing_buses: &mut *routing_buses,
                    node_stash: &mut *node_stash,
                    scratch_meters: &mut *scratch_meters,
                    insert_gain_reductions: &mut *insert_gain_reductions,
                    insert_max_reduction_db: &mut *insert_max_reduction_db,
                    insert_current_reduction_db: &mut *insert_current_reduction_db,
                    insert_detector_level_db: &mut *insert_detector_level_db,
                    insert_strip_frames: &mut *insert_strip_frames,
                    insert_reverb_frames: &mut *insert_reverb_frames,
                    insert_convolution_frames: &mut *insert_convolution_frames,
                    insert_tape_frames: &mut *insert_tape_frames,
                    insert_delay_frames: &mut *insert_delay_frames,
                    master_insert_frames: &mut *master_insert_frames,
                    pan_automation_frames: &mut *pan_automation_frames,
                    stereo_track_frames: &mut *stereo_track_frames,
                    bus_insert_frames: &mut *bus_insert_frames,
                    meter_capacity_drops: &mut *meter_capacity_drops,
                    pan_gains: &armed_pan_gains[..pan_slots],
                    key_taps: &mut *key_taps,
                    key_taps_r: &mut *key_taps_r,
                    key_tap_filled: &mut key_tap_filled[..],
                    armed_lane_strips: &mut *armed_lane_strips,
                    armed_lane_slots: &mut *armed_lane_slots,
                    lane_reverb_pool: &mut *lane_reverb_pool,
                    armed_lane_reverbs: &mut *armed_lane_reverbs,
                    lane_sample_delay_pool: &mut *lane_sample_delay_pool,
                    armed_lane_sample_delays: &mut *armed_lane_sample_delays,
                    lane_conv_pool: &mut *lane_conv_pool,
                    armed_lane_convs: &mut *armed_lane_convs,
                    lane_tape_pool: &mut *lane_tape_pool,
                    armed_lane_tapes: &mut *armed_lane_tapes,
                    lane_delay_pool: &mut *lane_delay_pool,
                    armed_lane_delays: &mut *armed_lane_delays,
                    armed_lane_delay_params: &mut *armed_lane_delay_params,
                    lane_modulation_pool: &mut *lane_modulation_pool,
                    armed_lane_modulations: &mut *armed_lane_modulations,
                    lane_clipper_pool: &mut *lane_clipper_pool,
                    armed_lane_clippers: &mut *armed_lane_clippers,
                    lane_amp_cab_pool: &mut *lane_amp_cab_pool,
                    armed_lane_amp_cabs: &mut *armed_lane_amp_cabs,
                    lane_multiband_pool: &mut *lane_multiband_pool,
                    armed_lane_multibands: &mut *armed_lane_multibands,
                    lane_deesser_pool: &mut *lane_deesser_pool,
                    armed_lane_deessers: &mut *armed_lane_deessers,
                    lane_vocal_rider_pool: &mut *lane_vocal_rider_pool,
                    armed_lane_vocal_riders: &mut *armed_lane_vocal_riders,
                    lane_vocal_shifter_pool: &mut *lane_vocal_shifter_pool,
                    armed_lane_vocal_shifters: &mut *armed_lane_vocal_shifters,
                    lane_gate_pool: &mut *lane_gate_pool,
                    armed_lane_gates: &mut *armed_lane_gates,
                    armed_track_stage_orders: &mut *armed_track_stage_orders,
                    armed_track_stage_order_slots,
                    armed_lane_stage_orders: &mut *armed_lane_stage_orders,
                    lane_limiter_pool: &mut *lane_limiter_pool,
                    armed_lane_limiters: &mut *armed_lane_limiters,
                    lane_transient_pool: &mut *lane_transient_pool,
                    armed_lane_transients: &mut *armed_lane_transients,
                    armed_lane_transient_params: &mut *armed_lane_transient_params,
                    lane_crusher_pool: &mut *lane_crusher_pool,
                    armed_lane_crushers: &mut *armed_lane_crushers,
                    armed_lane_crusher_params: &mut *armed_lane_crusher_params,
                    lane_comb_pool: &mut *lane_comb_pool,
                    armed_lane_combs: &mut *armed_lane_combs,
                    armed_lane_comb_params: &mut *armed_lane_comb_params,
                    lane_noise_pool: &mut *lane_noise_pool,
                    armed_lane_noises: &mut *armed_lane_noises,
                    armed_lane_noise_params: &mut *armed_lane_noise_params,
                    lane_active_tracks: &lane_active_tracks[..*lane_active_track_count],
                    lane_scratch: &mut *lane_scratch,
                    lane_scratch_r: &mut *lane_scratch_r,
                    lane_key_taps_l: &mut *lane_key_taps_l,
                    lane_key_taps_r: &mut *lane_key_taps_r,
                    lane_key_tap_filled: &mut lane_key_tap_filled[..],
                    lane_insert_frames: &mut *lane_insert_frames,
                };
                produced = render_branch(
                    &mut share,
                    synth,
                    block,
                    current,
                    frames,
                    running,
                    quantum,
                    block_start_frame,
                    true,
                    true,
                );

                if *audition_active
                    && let Some(branch) = audition.as_mut()
                    && let Some(proposal) = branch.reader.begin_block()
                {
                    if branch.armed_revision != Some(proposal.revision()) {
                        branch.synth.begin_snapshot(
                            proposal.sample_rate(),
                            proposal.tracks().keys().filter(|id| **id != master),
                            proposal.tones().iter().filter(|(id, _)| **id != master),
                            proposal.drums().iter().filter(|(id, _)| **id != master),
                        );
                        branch
                            .synth
                            .align_cursors(cursor_schedules(proposal, master));
                        branch.synth.set_track_gain_scales(proposal);
                        branch.synth.arm_lane_from_snapshot(proposal);
                        branch.armed_revision = Some(proposal.revision());
                    }
                    let _ = render_branch(
                        &mut share,
                        &mut branch.synth,
                        &mut branch.block,
                        proposal,
                        frames,
                        running,
                        quantum,
                        block_start_frame,
                        false,
                        false,
                    );
                    blend_equal_power(
                        block,
                        &branch.block,
                        frames,
                        branch.frames_until_switch,
                        &branch.fade,
                    );
                    branch.blocks_read = branch.blocks_read.saturating_add(1);
                    branch.frames_until_switch =
                        branch.frames_until_switch.saturating_sub(frames as u64);
                    if *clip_launch_active && *clip_launch_started && *clip_launch_start_transport {
                        let (out_left, out_right) = block.stereo_mut();
                        for (index, (left, right)) in branch
                            .block
                            .left()
                            .iter()
                            .zip(branch.block.right())
                            .take(frames)
                            .enumerate()
                        {
                            out_left[index] = *left;
                            out_right[index] = *right;
                        }
                    }
                }
            }

            if *clip_launch_active
                && !*clip_launch_started
                && audition
                    .as_ref()
                    .is_some_and(|branch| branch.frames_until_switch == 0)
            {
                *clip_launch_started = true;
                if *clip_launch_start_transport && !transport.is_playing() {
                    let _ = transport.apply(TransportCommand::Play);
                }
            }

            if *clip_launch_active
                && let Some(end_frame) = *clip_launch_end_frame
                && block_start_frame.saturating_add(frames as u64) >= end_frame
            {
                *audition_active = false;
                *clip_launch_active = false;
                *clip_launch_started = false;
                *clip_launch_start_transport = false;
                *clip_launch_end_frame = None;
            }

            if *armed_metronome_enabled && let Some(plan) = current.metronome() {
                render_metronome_quantum(metronome, plan, transport, block, frames);
            }

            if *armed_master_pan_armed {
                pan_bus_smoothed(block, &mut *armed_master_pan_l, &mut *armed_master_pan_r);
                *master_pan_automation_frames =
                    master_pan_automation_frames.wrapping_add(frames as u64);
            } else {
                let (master_pan_left, master_pan_right) =
                    (*armed_master_pan_left, *armed_master_pan_right);
                if master_pan_left != 1.0 || master_pan_right != 1.0 {
                    pan_bus(block, master_pan_left, master_pan_right);
                }
            }

            let master_gain = *armed_master_gain;
            if master_gain != 1.0 {
                scale_bus(block, master_gain);
            }

            let (master_left, master_right) = block.stereo_mut();
            params.apply_master(master_left, master_right);

            if running {
                let tempo_points = current_snapshot
                    .and_then(|current| current.tempo_points())
                    .unwrap_or(&[]);
                transport.advance_frames_with_tempo(frames as u64, tempo_points);
                synth.advance(frames);
            }

            if let Some(launch) = pending_launch
                && (running || launch.start_transport)
                && launch.advance(frames as u64)
            {
                transport.retune(launch.tempo_bpm);
                if launch.start_transport && !transport.is_playing() {
                    transport.apply(crate::ring::TransportCommand::Play);
                }
                if let Some(scene_id) = launch.scene_id
                    && let Some(current) = snapshot.begin_block()
                    && let Some(slots) = current.scene_slots(&scene_id)
                {
                    *active_scene_id = Some(scene_id);
                    *scene_slots_applied = slots.len() as u64;
                }
                *pending_launch = None;
                *scene_launches_applied = scene_launches_applied.saturating_add(1);
            }

            if let Some(handoff) = *pending_handoff
                && transport.position_ticks() >= handoff.at_tick
            {
                arm_or_apply_handoff(
                    transport,
                    pending_handoff,
                    active_scene_id,
                    handoffs_applied,
                    handoff.at_tick,
                );
            }

            let before = limiter.reduction_count();
            {
                let limiter_frames = frames.min(block.capacity());
                let (left, right) = block.stereo_mut();
                saturate_bus_to_finite(&mut left[..limiter_frames], &mut right[..limiter_frames]);
                if *limiter_was_enabled {
                    limiter
                        .process_stereo(&mut left[..limiter_frames], &mut right[..limiter_frames]);
                }
            }
            let reduced = limiter.reduction_count().saturating_sub(before);
            if reduced > 0 {
                *limiter_gain_reductions = limiter_gain_reductions.wrapping_add(reduced);
            }
            let reduction = 1.0 - limiter.gain();
            if reduction > *limiter_max_reduction {
                *limiter_max_reduction = reduction;
            }
            *limiter_current_reduction = reduction;

            if produced < scratch_meters.len() {
                let mb_gr = track_multiband_gr_db(
                    &armed_multibands[..*armed_multiband_slots],
                    multiband_pool,
                    master,
                );
                scratch_meters[produced] = bank
                    .measure_master_bus_stereo(master, quantum, block.left(), block.right())
                    .with_multiband_gr_db(mb_gr);
                produced += 1;
            } else {
                *meter_capacity_drops = meter_capacity_drops.wrapping_add(1);
                rt_probe::note_suppressed(RtDiagEvent::MeterCapacityDrop);
            }
        } else {
            let running = transport.is_playing();
            for &event in &scratch_events[post_seek_start..drained] {
                if let EngineEvent::NoteOn {
                    track,
                    pitch,
                    velocity,
                } = event
                    && synth.note_on_with_sources(track, pitch, velocity, None, None, running)
                {
                    *note_steals = note_steals.wrapping_add(1);
                }
                if let EngineEvent::NoteOff { track, pitch } = event
                    && !synth.note_off_with_sources(track, pitch, None, running)
                {
                    *orphan_note_offs = orphan_note_offs.wrapping_add(1);
                }
            }
            block.silence();
            block.set_frames(frames);
            rt_probe::note_suppressed(RtDiagEvent::NoSnapshot);
        }
        snapshot.end_block();

        if produced > 0 {
            let published = meters.publish(&scratch_meters[..produced]);
            *meter_frames = meter_frames.wrapping_add(published as u64);
            *meter_bulk_publishes = meter_bulk_publishes.wrapping_add(1);
        }

        transport.publish(transport_mirror.as_ref());
        transport_mirror.store_clip_launch_active(*clip_launch_active && *clip_launch_started);
    }
}

/// 把一段**立体声**信号以**单位增益**累加进一条总线暂存槽（任务单 `#158`）。
fn sum_stereo_into_bus(
    bus: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    left: &[f32],
    right: &[f32],
    frames: usize,
) {
    let (bus_left, bus_right) = bus.stereo_mut();
    let frames = frames.min(bus_left.len()).min(left.len()).min(right.len());
    for frame in 0..frames {
        bus_left[frame] += left[frame];
        bus_right[frame] += right[frame];
    }
}

/// 母线汇流：把一条轨的**单声道、声相之前**渲染结果按声相增益写进左右两声道。
fn sum_pair_into_bus(
    block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    left: &[f32],
    right: &[f32],
    gain_l: f32,
    gain_r: f32,
) {
    let (out_l, out_r) = block.stereo_mut();
    for (((l, r), source_l), source_r) in
        out_l.iter_mut().zip(out_r.iter_mut()).zip(left).zip(right)
    {
        *l += *source_l * gain_l;
        *r += *source_r * gain_r;
    }
}

/// ⭐ **stage 10**：把"源侧已分好左右"的一对缓冲按**逐帧平滑的轨声相增益**
fn sum_pair_into_bus_smoothed(
    block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    left: &[f32],
    right: &[f32],
    gain_l: &mut ParamSmoother,
    gain_r: &mut ParamSmoother,
) {
    let (out_l, out_r) = block.stereo_mut();
    for (((l, r), source_l), source_r) in
        out_l.iter_mut().zip(out_r.iter_mut()).zip(left).zip(right)
    {
        *l += *source_l * gain_l.process();
        *r += *source_r * gain_r.process();
    }
}

fn sum_into_bus(
    block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    mono: &[f32],
    gain_l: f32,
    gain_r: f32,
) {
    let (left, right) = block.stereo_mut();
    for ((l, r), m) in left.iter_mut().zip(right.iter_mut()).zip(mono) {
        *l += *m * gain_l;
        *r += *m * gain_r;
    }
}

/// 与 [`sum_into_bus`] **同形**，但两个增益**逐帧**从各自的平滑器里取
fn sum_into_bus_smoothed(
    block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    mono: &[f32],
    gain_l: &mut ParamSmoother,
    gain_r: &mut ParamSmoother,
) {
    let (left, right) = block.stereo_mut();
    for ((l, r), m) in left.iter_mut().zip(right.iter_mut()).zip(mono) {
        *l += *m * gain_l.process();
        *r += *m * gain_r.process();
    }
}

/// ⭐ 把一条轨的**声相之后**立体声写进暂存（**赋值**，不是累加）—— 任务单 `#154`。
fn render_panned_pair_into(
    left: &mut [f32],
    right: &mut [f32],
    source_left: &[f32],
    source_right: &[f32],
    gain_l: f32,
    gain_r: f32,
) {
    for (((l, r), sl), sr) in left
        .iter_mut()
        .zip(right.iter_mut())
        .zip(source_left)
        .zip(source_right)
    {
        *l = *sl * gain_l;
        *r = *sr * gain_r;
    }
}

/// 与 [`render_panned_pair_into`] 同形，但两个增益**逐帧**从平滑器里取
fn render_panned_pair_into_smoothed(
    left: &mut [f32],
    right: &mut [f32],
    source_left: &[f32],
    source_right: &[f32],
    gain_l: &mut ParamSmoother,
    gain_r: &mut ParamSmoother,
) {
    for (((l, r), sl), sr) in left
        .iter_mut()
        .zip(right.iter_mut())
        .zip(source_left)
        .zip(source_right)
    {
        *l = *sl * gain_l.process();
        *r = *sr * gain_r.process();
    }
}

/// ⭐ 把一条轨的**声相之后**立体声写进暂存（**赋值**，不是累加）—— 任务单 `#154`。
fn render_panned_into(left: &mut [f32], right: &mut [f32], mono: &[f32], gain_l: f32, gain_r: f32) {
    for ((l, r), m) in left.iter_mut().zip(right.iter_mut()).zip(mono) {
        *l = *m * gain_l;
        *r = *m * gain_r;
    }
}

/// 与 [`render_panned_into`] 同形，但两个增益**逐帧**从各自的平滑器里取
fn render_panned_into_smoothed(
    left: &mut [f32],
    right: &mut [f32],
    mono: &[f32],
    gain_l: &mut ParamSmoother,
    gain_r: &mut ParamSmoother,
) {
    for ((l, r), m) in left.iter_mut().zip(right.iter_mut()).zip(mono) {
        *l = *m * gain_l.process();
        *r = *m * gain_r.process();
    }
}

/// ⭐ 逐边发送量的**实时视图**（任务单 `#261`）。
struct SendTable<'a> {
    /// 武装表的键与静态值：`(边身份, 构造期算好的线性边增益)`，前 `slots` 项有效。
    edges: &'a [(EntityId, f32)],
    slots: usize,
    /// 逐边的绝对增益平滑器（与 `edges` 同下标）。
    gains: &'a mut [ParamSmoother; SEND_SLOTS],
    /// 该槽位是否收到过**被接受的** `SendGain` 目标（真 ⇒ 走平滑路径）。
    armed: &'a [bool; SEND_SLOTS],
    /// 本量子起点的平滑器副本（同一个量子里**第二次**施加同一条边时重放用）。
    replay: &'a [ParamSmoother; SEND_SLOTS],
    /// 本量子已经推进过的槽位（保证每个平滑器每量子只推进一次）。
    advanced: &'a mut [bool; SEND_SLOTS],
    /// 覆盖度见证：被**平滑**发送量乘过的帧数（累计）。
    frames: &'a mut u64,
    /// ⭐ **只有主线**那次 `render_branch` 为真（裁决 6）。
    enabled: bool,
}

impl SendTable<'_> {
    /// 这条边在武装表里的下标（至多 [`SEND_SLOTS`] 项、无分配）。
    fn index_of(&self, edge: EntityId) -> Option<usize> {
        self.edges[..self.slots]
            .iter()
            .position(|(id, _)| *id == edge)
    }

    /// 这条出边**真的**走平滑路径吗（三个条件缺一不可）。
    fn smoothed_index(&self, route: &RouteTarget) -> Option<usize> {
        if !self.enabled {
            return None;
        }
        let edge = route.edge()?;
        let index = self.index_of(edge)?;
        self.armed[index].then_some(index)
    }

    /// 把一条边的平滑增益加到目的地，返回**真的推进了平滑器**的帧数。
    fn apply(
        &mut self,
        index: usize,
        target_left: &mut [f32],
        target_right: &mut [f32],
        source_left: &[f32],
        source_right: &[f32],
    ) -> u64 {
        if self.advanced[index] {
            let mut replay = self.replay[index];
            add_route_smoothed(
                target_left,
                target_right,
                source_left,
                source_right,
                &mut replay,
            );
            0
        } else {
            self.advanced[index] = true;
            add_route_smoothed(
                target_left,
                target_right,
                source_left,
                source_right,
                &mut self.gains[index],
            );
            source_left.len() as u64
        }
    }
}

/// 把一条出边的**静态**增益乘到目的地（`*l += *sl * gain`，逐位与 `#154` 相同）。
fn add_route_scaled(
    target_left: &mut [f32],
    target_right: &mut [f32],
    source_left: &[f32],
    source_right: &[f32],
    gain: f32,
) {
    for ((l, r), (sl, sr)) in target_left
        .iter_mut()
        .zip(target_right.iter_mut())
        .zip(source_left.iter().zip(source_right))
    {
        *l += *sl * gain;
        *r += *sr * gain;
    }
}

/// 同 [`add_route_scaled`]，但增益**逐帧**从那条边的平滑器里取（`#261`）。
fn add_route_smoothed(
    target_left: &mut [f32],
    target_right: &mut [f32],
    source_left: &[f32],
    source_right: &[f32],
    gain: &mut ParamSmoother,
) {
    for ((l, r), (sl, sr)) in target_left
        .iter_mut()
        .zip(target_right.iter_mut())
        .zip(source_left.iter().zip(source_right))
    {
        let g = gain.process();
        *l += *sl * g;
        *r += *sr * g;
    }
}

/// ⭐ **按边搬运**：把暂存里的立体声按每条出边的增益加到目的地（任务单 `#154`）。
#[allow(clippy::too_many_arguments)]
fn route_panned(
    routes: &[RouteTarget],
    routing: &RoutingPlan,
    current: &EngineSnapshot,
    master: EntityId,
    source_left: &[f32],
    source_right: &[f32],
    out: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    buses: &mut [AudioBlock<DEFAULT_BLOCK_FRAMES>],
    sends: &mut SendTable<'_>,
) {
    for route in routes {
        if route.source_lane().is_some() {
            continue;
        }
        if route.destination() != master && current.frozen_audio(&route.destination()).is_some() {
            continue;
        }
        let smoothed = sends.smoothed_index(route);
        if route.destination() == master {
            let (left, right) = out.stereo_mut();
            match smoothed {
                Some(index) => {
                    let counted = sends.apply(index, left, right, source_left, source_right);
                    *sends.frames = (*sends.frames).wrapping_add(counted);
                }
                None => add_route_scaled(left, right, source_left, source_right, route.gain()),
            }
        } else if let Some(bus) = routing.slot_of(&route.destination()) {
            let (left, right) = buses[bus].stereo_mut();
            match smoothed {
                Some(index) => {
                    let counted = sends.apply(index, left, right, source_left, source_right);
                    *sends.frames = (*sends.frames).wrapping_add(counted);
                }
                None => add_route_scaled(left, right, source_left, source_right, route.gain()),
            }
        }
    }
}

/// 主总线推子：把**已汇流**的立体声块按构造期算好的标量缩放（左右各一次乘）。
fn scale_bus(block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>, gain: f32) {
    let (left, right) = block.stereo_mut();
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
        *l *= gain;
        *r *= gain;
    }
}

/// ⭐ 主总线**输出级声相**（任务单 `#299`）：左右各一次乘，**不是**单声道声相。
fn pan_bus(block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>, pan_left: f32, pan_right: f32) {
    let (left, right) = block.stereo_mut();
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
        *l *= pan_left;
        *r *= pan_right;
    }
}

/// ⭐ 主总线**输出级声相的自动化版**（T-FIX-537）：逐帧平滑值，替换静态声相。
fn pan_bus_smoothed(
    block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    pan_left: &mut ParamSmoother,
    pan_right: &mut ParamSmoother,
) {
    let (left, right) = block.stereo_mut();
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
        *l *= pan_left.process();
        *r *= pan_right.process();
    }
}

/// 母线**有限值守卫**：把非有限样本收进有限域，**有限样本逐位不变**。
fn saturate_bus_to_finite(left: &mut [f32], right: &mut [f32]) {
    for sample in left.iter_mut().chain(right.iter_mut()) {
        if !sample.is_finite() {
            *sample = if sample.is_nan() {
                0.0
            } else {
                MAX_LINEAR_MAGNITUDE.copysign(*sample)
            };
        }
    }
}

#[cfg(test)]
mod lane_pdc_tests {
    use super::{EntityId, LANE_PDC_MAX_FRAMES, LANE_PDC_SLOTS, LanePdcBank};

    #[test]
    fn lane_pdc_rearm_counts_groups_beyond_slot_capacity_as_unarmed() {
        let mut bank = LanePdcBank::preallocated();
        let track = EntityId::new();
        let pads = (0..LANE_PDC_SLOTS + 3).map(|i| {
            (
                track,
                u8::try_from(i).ok().filter(|_| i < LANE_PDC_SLOTS),
                16usize,
            )
        });
        let shortfall = bank.rearm_pads(pads);
        assert_eq!(shortfall.unarmed_nodes, 3);
        assert_eq!(shortfall.clamped_frames, 0);
        assert_eq!(bank.active_len, LANE_PDC_SLOTS);
    }

    #[test]
    fn lane_pdc_rearm_counts_pad_beyond_slot_capacity_as_clamped() {
        let mut bank = LanePdcBank::preallocated();
        let track = EntityId::new();
        let shortfall = bank.rearm_pads(
            [
                (track, Some(36), LANE_PDC_MAX_FRAMES + 500),
                (track, None, 31),
            ]
            .into_iter(),
        );
        assert_eq!(shortfall.unarmed_nodes, 0);
        assert_eq!(shortfall.clamped_frames, 500);
        assert_eq!(bank.slots[0].delay_frames, LANE_PDC_MAX_FRAMES);
        assert_eq!(bank.slots[1].delay_frames, 31);
    }

    #[test]
    fn lane_pdc_rearm_within_capacity_is_exact() {
        let mut bank = LanePdcBank::preallocated();
        let track = EntityId::new();
        let shortfall = bank.rearm_pads([(track, Some(38), 31), (track, None, 31)].into_iter());
        assert!(shortfall.is_exact());
        assert_eq!(bank.active_len, 2);
    }
}
