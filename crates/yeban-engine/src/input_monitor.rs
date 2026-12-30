//! 输入监听（input-monitor）总线（T-FIX-2005372，T-FIX-2005077 拆分 B）。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::record::{RecordReceiver, RecordSender, push_input_block, record_channel};
use crate::resample::{RESAMPLER_TAPS, RateConverter};

/// 输入监听抽头的默认环容量（帧）。
pub const INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES: usize = 8192;

/// 输入监听的状态（控制面读口）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputMonitorStatus {
    /// 开关没开 —— 监听不存在，输入流也不为监听而打开。
    Disabled,
    /// 开关开了、但没有已武装的音频轨 —— 抽头不发声（等武装）。
    Idle,
    /// 开关开 ＋ 已武装 ＋ 设备在 —— 条件齐备（实际可闻还需录音会话提供抽头生产端）。
    Active,
    /// 设备丢了 —— 排空静默、状态响亮（恢复入口在拆分 A 的 UI 面）。
    DeviceLost,
}

/// 输入监听的跨线程共享态（T-FIX-2005372）。
pub struct InputMonitorControls {
    /// 监听开关（拆分 A 的 UI 开关写这里；默认关）。
    enabled: AtomicBool,
    /// 是否至少有一条音频轨已武装（宿主按 `TrackV3::is_armed` 聚合；默认 false）。
    armed: AtomicBool,
    /// 监听增益（线性；`f32` 位型存进 `AtomicU32`，默认 1.0 unity）。
    gain: AtomicU32,
    /// 输入设备已丢失（输入侧端点看护写这里；默认 false）。
    device_lost: AtomicBool,
}

impl Default for InputMonitorControls {
    /// 全关、未武装、增益 unity、设备在的初始态。
    fn default() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            armed: AtomicBool::new(false),
            gain: AtomicU32::new(1.0f32.to_bits()),
            device_lost: AtomicBool::new(false),
        }
    }
}

impl InputMonitorControls {
    /// 全关的初始态。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 一次读出四个标志（实时侧每块读一次；`Relaxed` 见结构体文档）。
    #[must_use]
    pub fn snapshot(&self) -> (bool, bool, f32, bool) {
        (
            self.enabled.load(Ordering::Relaxed),
            self.armed.load(Ordering::Relaxed),
            f32::from_bits(self.gain.load(Ordering::Relaxed)),
            self.device_lost.load(Ordering::Relaxed),
        )
    }

    /// 由原子态推导的监听状态（控制面读口）。
    #[must_use]
    pub fn status(&self) -> InputMonitorStatus {
        let (enabled, armed, _, lost) = self.snapshot();
        if lost {
            InputMonitorStatus::DeviceLost
        } else if !enabled {
            InputMonitorStatus::Disabled
        } else if !armed {
            InputMonitorStatus::Idle
        } else {
            InputMonitorStatus::Active
        }
    }

    /// 把另一份的四个标志拷过来（宿主在 `reload` / `open_device` 换代时用）。
    pub fn copy_from(&self, other: &Self) {
        let (enabled, armed, gain, lost) = other.snapshot();
        self.set_enabled(enabled);
        self.set_armed(armed);
        self.set_gain(gain);
        self.set_device_lost(lost);
    }

    /// 监听开关（拆分 A 的 UI 开关落点）。
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    /// 监听开关当前值（控制面读口）。
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// 已武装标志（宿主按 `TrackV3::is_armed` 聚合后写这里）。
    pub fn set_armed(&self, armed: bool) {
        self.armed.store(armed, Ordering::Relaxed);
    }

    /// 已武装标志当前值（控制面读口）。
    #[must_use]
    pub fn armed(&self) -> bool {
        self.armed.load(Ordering::Relaxed)
    }

    /// 监听增益（线性；非法值钳到 0.0 静音 —— 实时侧读到的永远是可用的增益）。
    pub fn set_gain(&self, gain: f32) {
        let gain = if gain.is_finite() && gain >= 0.0 {
            gain
        } else {
            0.0
        };
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
    }

    /// 监听增益当前值（控制面读口）。
    #[must_use]
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Relaxed))
    }

    /// 设备丢失标志（输入侧端点看护写这里；置位 ⇒ 排空静默 + 状态 `DeviceLost`）。
    pub fn set_device_lost(&self, lost: bool) {
        self.device_lost.store(lost, Ordering::Relaxed);
    }

    /// 设备丢失标志当前值（控制面读口）。
    #[must_use]
    pub fn device_lost(&self) -> bool {
        self.device_lost.load(Ordering::Relaxed)
    }
}

/// 设备率 → 工程率的监听实时转换桥（T-FIX-2020141）。
struct InputMonitorRateBridge {
    converter: RateConverter,
    scratch: Vec<f32>,
    max_input_frames: usize,
}

/// 输入监听抽头的生产端（捕获回调持有）。
pub struct InputMonitorProducer {
    sender: RecordSender,
    controls: Arc<InputMonitorControls>,
    rate_bridge: Option<InputMonitorRateBridge>,
}

impl InputMonitorProducer {
    /// 推入一帧块（与 [`yeban_record::push_input_block`] 同口径：`data` 是按
    pub fn push(&mut self, data: &[f32], channels: u16) -> usize {
        let (enabled, armed, _, lost) = self.controls.snapshot();
        if !enabled || !armed || lost {
            return 0;
        }
        if let Some(bridge) = self.rate_bridge.as_mut() {
            let width = usize::from(channels.max(1));
            let max_samples = bridge.max_input_frames * width;
            let mut pushed = 0usize;
            for chunk in data.chunks(max_samples) {
                let frames = chunk.len() / width;
                if frames == 0 {
                    continue;
                }
                let mut filled = 0usize;
                bridge.converter.push_block(
                    &chunk[..frames * width],
                    &mut bridge.scratch,
                    &mut filled,
                );
                if filled > 0 {
                    pushed += push_input_block(
                        &mut self.sender,
                        &bridge.scratch[..filled * width],
                        channels,
                    );
                }
            }
            return pushed;
        }
        push_input_block(&mut self.sender, data, channels)
    }

    /// 配置设备率 → 工程率转换（T-FIX-2020141）：异率监听不再按原始设备帧混入。
    /// 同率或非法参数时清掉转换桥、保持直通。
    #[cfg_attr(not(any(feature = "cpal-realtime", test)), allow(dead_code))]
    pub(crate) fn configure_rate(&mut self, input_rate: u32, output_rate: u32) {
        if input_rate == output_rate {
            self.rate_bridge = None;
            return;
        }
        let channels = self.sender.channels().max(1);
        let Some(converter) = RateConverter::new(input_rate, output_rate, channels) else {
            eprintln!(
                "input monitor: invalid sample rates {input_rate} -> {output_rate} Hz; monitoring passes through unconverted"
            );
            self.rate_bridge = None;
            return;
        };
        let width = usize::from(channels);
        let max_input_frames = (1024 / width).max(1);
        let max_out_frames = ((max_input_frames as u128 * u128::from(output_rate))
            .div_ceil(u128::from(input_rate)) as usize)
            .saturating_add(RESAMPLER_TAPS * 2 + 4);
        self.rate_bridge = Some(InputMonitorRateBridge {
            converter,
            scratch: vec![0.0f32; max_out_frames * width],
            max_input_frames,
        });
    }

    /// 抽头声道数（建通道时定，＝ 设备协商到的声道数）。
    #[must_use]
    pub fn channels(&self) -> u16 {
        self.sender.channels()
    }

    /// 已推入的帧数（可观测读数）。
    #[must_use]
    pub fn pushed_frames(&self) -> u64 {
        self.sender.pushed_frames()
    }

    /// 因环满而丢弃的帧数（可观测降级）。
    #[must_use]
    pub fn dropped_frames(&self) -> u64 {
        self.sender.dropped_frames()
    }
}

/// 建一条输入监听抽头通道（生产端 + 消费端）。
#[must_use]
pub fn input_monitor_channel(
    controls: &Arc<InputMonitorControls>,
    capacity_frames: usize,
    channels: u16,
) -> (InputMonitorProducer, RecordReceiver) {
    let (sender, receiver) = record_channel(capacity_frames, channels);
    (
        InputMonitorProducer {
            sender,
            controls: Arc::clone(controls),
            rate_bridge: None,
        },
        receiver,
    )
}

/// 交接通道的容量（条）：控制面一次最多排队两份待装接收端。
pub const INPUT_MONITOR_HANDOVER_CAPACITY: usize = 2;

/// 退役通道的容量（条）：运行侧每量子最多交回两份旧接收端（已装的一份 + 排队里被
pub const INPUT_MONITOR_RETIRE_CAPACITY: usize = 16;

/// 输入监听交接的**累计计数**（T-FIX-2005449；进 `EngineStats` + 镜像，控制面响亮读数）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputMonitorHandoverStats {
    /// 累计装进运行时的新接收端条数。
    pub installed: u64,
    /// 累计交回退役通道的旧接收端条数。
    pub retired: u64,
    /// 交接时从旧接收端排空丢掉的陈旧帧数。
    pub stale_frames_discarded: u64,
}

/// 输入监听交接面的**控制面**（T-FIX-2005449）。
pub struct InputMonitorHandoverProducer {
    inner: rtrb::Producer<RecordReceiver>,
}

impl InputMonitorHandoverProducer {
    /// 投递一个新的接收端。环满 ⇒ `Err` 原样还回（见类型文档）。
    pub fn offer(
        &mut self,
        receiver: RecordReceiver,
    ) -> Result<(), rtrb::PushError<RecordReceiver>> {
        self.inner.push(receiver)
    }

    /// 投递一份接收端；环满 ⇒ 把接收端原样还回来（`Some` = 没进去）。
    #[must_use]
    pub fn offer_or_return(&mut self, receiver: RecordReceiver) -> Option<RecordReceiver> {
        match self.offer(receiver) {
            Ok(()) => None,
            Err(rtrb::PushError::Full(returned)) => Some(returned),
        }
    }

    /// 当前排队待装的条数（控制面读口）。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.inner.buffer().capacity() - self.inner.slots()
    }
}

impl core::fmt::Debug for InputMonitorHandoverProducer {
    /// 手写 `Debug`：`rtrb::Producer` 的可调试性不构成本模块的契约，这里只暴露排队条数。
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("InputMonitorHandoverProducer")
            .field("pending", &self.pending())
            .finish_non_exhaustive()
    }
}

/// 输入监听交接面的**运行侧**（T-FIX-2005449）：量子边界取走待装接收端。
pub struct InputMonitorHandoverConsumer {
    inner: rtrb::Consumer<RecordReceiver>,
}

impl InputMonitorHandoverConsumer {
    /// 取走一份待装接收端（没有 ⇒ `None`）。
    pub fn take(&mut self) -> Option<RecordReceiver> {
        self.inner.pop().ok()
    }

    /// 当前排队待装的条数（运行侧读口；`take` 之前先问它，避免白跑一趟 `pop`）。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.inner.slots()
    }
}

impl core::fmt::Debug for InputMonitorHandoverConsumer {
    /// 手写 `Debug`：只暴露排队条数（见 [`InputMonitorHandoverProducer`]）。
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("InputMonitorHandoverConsumer")
            .field("pending", &self.pending())
            .finish_non_exhaustive()
    }
}

/// 建一条输入监听交接通道（控制面 + 运行侧）。
#[must_use]
pub fn input_monitor_handover_channel(
    capacity: usize,
) -> (InputMonitorHandoverProducer, InputMonitorHandoverConsumer) {
    let (producer, consumer) = rtrb::RingBuffer::new(capacity.max(1));
    (
        InputMonitorHandoverProducer { inner: producer },
        InputMonitorHandoverConsumer { inner: consumer },
    )
}

/// 输入监听退役面的**运行侧**（T-FIX-2005449）：把换下来的旧接收端交回控制面。
pub struct InputMonitorRetireProducer {
    inner: rtrb::Producer<RecordReceiver>,
}

impl InputMonitorRetireProducer {
    /// 交回一份旧接收端。环满 ⇒ `Err` 原样还回（调用方暂存重试，⛔ 不静默丢）。
    pub fn retire(
        &mut self,
        receiver: RecordReceiver,
    ) -> Result<(), rtrb::PushError<RecordReceiver>> {
        self.inner.push(receiver)
    }

    /// 当前排队待回收的条数（运行侧读口）。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.inner.buffer().capacity() - self.inner.slots()
    }
}

impl core::fmt::Debug for InputMonitorRetireProducer {
    /// 手写 `Debug`：只暴露排队条数（见 [`InputMonitorHandoverProducer`]）。
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("InputMonitorRetireProducer")
            .field("pending", &self.pending())
            .finish_non_exhaustive()
    }
}

/// 输入监听退役面的**控制面**（T-FIX-2005449）：主线程排空退役队列并真正 `Drop`。
pub struct InputMonitorRetireQueue {
    inner: rtrb::Consumer<RecordReceiver>,
    retired: u64,
}

impl InputMonitorRetireQueue {
    /// 一次性出队至多 `max` 条并 **Drop**，返回实际回收条数（本函数在主线程调用，允许真正的 `dealloc`）。
    pub fn drain(&mut self, max: usize) -> usize {
        let available = self.inner.slots();
        let take = available.min(max);
        let mut count = 0usize;
        for _ in 0..take {
            match self.inner.pop() {
                Ok(receiver) => {
                    drop(receiver);
                    count += 1;
                }
                Err(_) => break,
            }
        }
        self.retired += count as u64;
        count
    }

    /// 当前排队待回收的条数（控制面读口）。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.inner.slots()
    }

    /// 累计已回收（Drop）的接收端条数。
    #[must_use]
    pub fn retired(&self) -> u64 {
        self.retired
    }
}

impl core::fmt::Debug for InputMonitorRetireQueue {
    /// 手写 `Debug`：只暴露排队条数与累计回收数（见 [`InputMonitorHandoverProducer`]）。
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("InputMonitorRetireQueue")
            .field("pending", &self.pending())
            .field("retired", &self.retired)
            .finish_non_exhaustive()
    }
}

/// 建一条输入监听退役通道（运行侧 + 控制面）。
#[must_use]
pub fn input_monitor_retire_channel(
    capacity: usize,
) -> (InputMonitorRetireProducer, InputMonitorRetireQueue) {
    let (producer, consumer) = rtrb::RingBuffer::new(capacity.max(1));
    (
        InputMonitorRetireProducer { inner: producer },
        InputMonitorRetireQueue {
            inner: consumer,
            retired: 0,
        },
    )
}

/// `EngineRuntime::take_input_monitor_handover` 交回宿主的交接件（T-FIX-2005449）。
pub struct InputMonitorHandoverCarry {
    /// 交接环的运行侧（取走待装接收端）。
    pub consumer: InputMonitorHandoverConsumer,
    /// 退役环的运行侧（交回旧接收端）。
    pub retire: InputMonitorRetireProducer,
    /// 已投递、还没装上的新接收端。
    pub staged: Option<RecordReceiver>,
    /// 已换下、还没送进退役环的旧接收端。
    pub pending_retire: Option<RecordReceiver>,
}

impl core::fmt::Debug for InputMonitorHandoverCarry {
    /// 手写 `Debug`：只暴露四件的在场与否（接收端本身不展开）。
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("InputMonitorHandoverCarry")
            .field("consumer", &self.consumer)
            .field("retire", &self.retire)
            .field("staged", &self.staged.is_some())
            .field("pending_retire", &self.pending_retire.is_some())
            .finish_non_exhaustive()
    }
}

/// **cpal 输入回调的完整负载（含监听扇出）** —— [`crate::device::capture_callback`]
pub fn capture_callback_with_monitor(
    sender: &mut RecordSender,
    monitor: Option<&mut InputMonitorProducer>,
    data: &[f32],
    channels: u16,
) -> (usize, usize) {
    let recorded = push_input_block(sender, data, channels);
    let monitored = monitor.map_or(0, |producer| producer.push(data, channels));
    (recorded, monitored)
}

/// [`drain_input_monitor`] 的返回读数（可观测降级，⛔ 不静默丢）。
pub struct InputMonitorDrain {
    /// 本次混入 master 的帧数。
    pub mixed_frames: usize,
    /// 本次丢掉的积压帧数（超出本块的部分；监听要最新音频，不是延迟 backlog）。
    pub dropped_frames: usize,
}

/// 把监听抽头里的帧按增益混进左右声道（[`crate::rt::EngineRuntime::process_quantum`] 调它）。
#[must_use]
pub fn drain_input_monitor(
    receiver: &mut RecordReceiver,
    left: &mut [f32],
    right: &mut [f32],
    frames: usize,
    gain: f32,
) -> InputMonitorDrain {
    let frames = frames.min(left.len()).min(right.len());
    let channels = receiver.channels();
    let mut index = 0usize;
    let mixed = receiver.drain_frames(frames, |frame| {
        if channels <= 1 {
            let sample = frame.first().copied().unwrap_or(0.0) * gain;
            left[index] += sample;
            right[index] += sample;
        } else {
            left[index] += frame[0] * gain;
            right[index] += frame[1] * gain;
        }
        index += 1;
    });
    let dropped = receiver.drain_frames(usize::MAX, |_| {});
    debug_assert_eq!(mixed, index);
    InputMonitorDrain {
        mixed_frames: mixed,
        dropped_frames: dropped,
    }
}

/// 与 [`drain_input_monitor`] 相同，但按逐样本平滑增益混入（避免调节输入监听音量时产生拉链声）。
#[must_use]
pub fn drain_input_monitor_smoothed(
    receiver: &mut RecordReceiver,
    left: &mut [f32],
    right: &mut [f32],
    frames: usize,
    smoother: &mut yeban_dsp::smoothing::ParamSmoother,
) -> InputMonitorDrain {
    drain_input_monitor_smoothed_chunk(receiver, left, right, frames, smoother, true)
}

/// 与 [`drain_input_monitor_smoothed`] 相同，但允许仅在缓冲区的最后一块（`flush_excess = true`）
/// 排空剩余过量帧，避免 >128 帧回调（256/512/1024/2048）的首块把后续子块样本清零。
#[must_use]
pub fn drain_input_monitor_smoothed_chunk(
    receiver: &mut RecordReceiver,
    left: &mut [f32],
    right: &mut [f32],
    frames: usize,
    smoother: &mut yeban_dsp::smoothing::ParamSmoother,
    flush_excess: bool,
) -> InputMonitorDrain {
    let frames = frames.min(left.len()).min(right.len());
    let channels = receiver.channels();
    let mut index = 0usize;
    let mixed = receiver.drain_frames(frames, |frame| {
        let gain = smoother.process();
        if channels <= 1 {
            let sample = frame.first().copied().unwrap_or(0.0) * gain;
            left[index] += sample;
            right[index] += sample;
        } else {
            left[index] += frame[0] * gain;
            right[index] += frame[1] * gain;
        }
        index += 1;
    });
    let dropped = if flush_excess {
        receiver.drain_frames(usize::MAX, |_| {})
    } else {
        0
    };
    debug_assert_eq!(mixed, index);
    InputMonitorDrain {
        mixed_frames: mixed,
        dropped_frames: dropped,
    }
}

/// 丢掉监听抽头里全部待处理帧（开关关／未武装／丢设备／离线渲染时调）。
#[must_use]
pub fn discard_input_monitor(receiver: &mut RecordReceiver) -> usize {
    receiver.drain_frames(usize::MAX, |_| {})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_controls_are_all_off_with_unity_gain() {
        let controls = InputMonitorControls::default();
        assert_eq!(controls.snapshot(), (false, false, 1.0, false));
        assert_eq!(controls.status(), InputMonitorStatus::Disabled);
        assert!(!controls.enabled());
        assert!(!controls.armed());
        assert_eq!(controls.gain(), 1.0);
        assert!(!controls.device_lost());
    }

    #[test]
    fn push_requires_enabled_armed_and_device_present() {
        let controls = Arc::new(InputMonitorControls::default());
        let (mut producer, _receiver) = input_monitor_channel(&controls, 8, 2);
        let block = [0.25f32, -0.25, 0.5, -0.5];

        assert_eq!(producer.push(&block, 2), 0, "default all-off rejects");
        controls.set_armed(true);
        assert_eq!(producer.push(&block, 2), 0, "disabled rejects");
        controls.set_enabled(true);
        controls.set_armed(false);
        assert_eq!(producer.push(&block, 2), 0, "not armed rejects");
        controls.set_armed(true);
        controls.set_device_lost(true);
        assert_eq!(producer.push(&block, 2), 0, "device lost rejects");
        assert_eq!(producer.pushed_frames(), 0);

        controls.set_device_lost(false);
        assert_eq!(
            producer.push(&block, 2),
            2,
            "all three gates open pushes frames"
        );
        assert_eq!(producer.pushed_frames(), 2);
    }

    #[test]
    fn probe_rate_conversion_resamples_device_rate_to_project_rate() {
        let controls = Arc::new(InputMonitorControls::default());
        controls.set_enabled(true);
        controls.set_armed(true);
        let (mut producer, _receiver) = input_monitor_channel(&controls, 8192, 2);
        producer.configure_rate(44_100, 48_000);
        let frames = 2048usize;
        let input: Vec<f32> = (0..frames * 2).map(|i| (i % 17) as f32 / 17.0).collect();
        let pushed = producer.push(&input, 2);
        let expected_low = 2190usize;
        let expected_high = 2225usize;
        assert!(
            (expected_low..=expected_high).contains(&pushed),
            "监听 44.1k→48k 应产出约 2211 帧，实际 {pushed}"
        );
        assert_ne!(pushed, frames, "异率监听不得保持设备原始帧数");

        let (mut same, _rx) = input_monitor_channel(&controls, 128, 2);
        same.configure_rate(48_000, 48_000);
        let raw = vec![0.25f32; 200];
        assert_eq!(same.push(&raw, 2), 100, "同率监听保持逐帧直通");
    }
}
