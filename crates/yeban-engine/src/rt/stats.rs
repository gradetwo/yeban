//! 音频回调耗时直方图与实时渲染诊断统计。

use crate::fpu::FtzDazOutcome;
use crate::transport::TransportState;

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
