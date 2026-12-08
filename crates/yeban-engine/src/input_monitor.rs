//! 输入监听（input-monitor）总线（T-FIX-2005372，T-FIX-2005077 拆分 B）。
//!
//! ## 问题
//!
//! `capture_callback`（[`crate::device`]）只写**单消费者录音环**：输入信号没有任何
//! 到 master 的监听路径、没有任何“监听不进导出”的旁通、非录音期输入流也没有明确的
//! 生命周期。本模块补齐引擎级的那一截。
//!
//! ## 结构（三件套，与控制室监听总线分工）
//!
//! * [`InputMonitorControls`] —— 跨线程共享的原子开关态（开／武装／增益／设备丢失），
//!   与 [`crate::mixer::MonitorControls`] **同一条镜面纪律**：宿主在构造期把它克隆
//!   出来，控制线程写、实时线程读；`reload` / `open_device` 换代时由宿主把旧值拷进
//!   新运行时，⛔ 不静默归零。开关默认**全关** ⇒ 未开启时渲染路径与“没有这个模块”
//!   逐位相同。
//! * 抽头通道 —— 就是一条 [`yeban_record::record_channel`]（复用，不另起环的实现）：
//!   生产端 [`InputMonitorProducer`] 挂进捕获回调，消费端 [`yeban_record::RecordReceiver`]
//!   装进 [`crate::rt::EngineRuntime`]，由 [`crate::rt::EngineRuntime::process_quantum`]
//!   在监听级里排空混入。生产端只在“开 ＋ 已武装 ＋ 未丢设备”时推帧 ⇒ 关着时环里
//!   没有积压、实时侧也不做无用功。
//! * [`drain_input_monitor`] —— 纯抽取混入函数（[`crate::rt::EngineRuntime::process_quantum`]
//!   调它；判据直接调它也能测）：把抽头里的帧按增益混进左右声道；超出本块的积压
//!   当场丢掉（监听要的是**最新**音频，不是延迟的 backlog；丢帧数如实返回）。
//!
//! ## 在渲染路径里的位置（与导出旁通的关系）
//!
//! 抽头在 `process_quantum` 的 `!monitor_bypass` 块里、**`band_solo` 之后、
//! `apply_monitor_bus` / `apply_monitor` 之前**混入 ⇒ DIM / MONO / SIDE 与总线
//! trim 同样作用于监听信号（它是“听到的”那条路的一部分）；离线渲染
//! （`EngineHost::render_into`）置 `monitor_bypass` ⇒ 整段跳过 ⇒ 监听声
//! ⛔ 不进导出（判据 IM4，复刻 `tests/monitor_bus.rs` 的 B5 /
//! `tests/monitor_controls.rs` 的 M5）。
//!
//! ## 非录音期输入流的生命周期（契约，本模块定口径、app 侧执行）
//!
//! * 流打开当且仅当 `录音中 || 监听开`（`InputMonitorControls::enabled`）：
//!   只录音不开监听时流的开关与今天完全相同；监听开时流保持打开，关监听且不在录音
//!   时流随之关闭。⛔ 不“为了监听方便”把输入流改成常驻 —— 独占模式、耗电与插拔
//!   重建都是产品行为，改常驻需要另案裁决。
//! * 抽头通道每代运行时建一次：消费端在运行时被 move 走之前装进去（
//!   [`crate::rt::EngineRuntime::attach_input_monitor_receiver`]；与
//!   `audition_branch` 同一条“只在音频线程启动前 attach”的纪律）；换代时宿主先
//!   把它取回来（[`crate::rt::EngineRuntime::take_input_monitor_receiver`]），
//!   再经**交接面**重投进新运行时（见下）。
//! * 生产端随输入流的开关附着／脱落：它由 [`input_monitor_channel`] 与消费端
//!   配对建出，调用方（`record_device`）在打开输入流时把它移进捕获闭包。
//!   ✅ 机制裁决（T-FIX-2005449，管理侧定）：**第二条 owned receiver 交接通道**
//!   （不用 MPMC 环、不用会话常驻流 —— 保持现有 SPSC 实时语义；不把独占/电池/插拔
//!   产品决策绑进本线；owned 对象交接与现有 snapshot/retire 跨线程所有权纪律同型）。
//!   控制面经 [`input_monitor_handover_channel`] 投递新接收端，运行时在量子边界
//!   安装/替换（见 [`crate::rt::EngineRuntime::process_quantum`]），旧接收端排空后
//!   经 [`input_monitor_retire_channel`] 交回控制线程释放（⛔ 不在音频线程释放大对象）。
//!   `record_device` 每次打开/重建流时新建 producer/receiver 对，producer 进捕获闭包，
//!   receiver 经交接面送运行时（判据 IM10–IM13）。
//!
//! ## 实时约束（红线 7）
//!
//! * 捕获侧：[`InputMonitorProducer::push`] 只做两次原子读（`Relaxed`）＋
//!   [`yeban_record::push_input_block`] 的无锁推入；关／未武装／丢设备时
//!   **一个样本都不推**。⛔ 零分配、零锁、零阻塞 I/O、零日志。
//! * 渲染侧：[`drain_input_monitor`] 只调 [`yeban_record::RecordReceiver::drain_frames`]
//!   （内部是批量 `read_chunk`），⛔ 不分配、不加锁；增益是逐样本乘加的纯函数。
//! * 设备丢失时排空**静默**（不把残帧当信号放出去），状态由
//!   [`InputMonitorControls::device_lost`] 如实上报（判据 IM5）；
//!   丢失的探测本身仍由输入侧已有的端点看护（T-FIX-538 的 `poll_endpoint` /
//!   `endpoint_losses`）负责，本模块只提供“响亮状态”的落点，⛔ 不另起第二套探测。
//! * 交接安装（T-FIX-2005449）：[`crate::rt::EngineRuntime::process_quantum`] 每量子开头
//!   先装待装接收端（无锁 `pop` + 旧接收端排空 + 无锁退役 `push`），⛔ 同样零分配、
//!   零锁、零阻塞 I/O、零日志；退役环满时旧接收端暂存在运行时的一格槽位里下量子重试，
//!   ⛔ 不在音频线程释放。
//!
//! ## 术语（避免与控制室监听总线混淆）
//!
//! * “监听总线 A/B”（`MonitorBus`）＝ **输出**总线选择（控制室）；
//! * “输入监听总线”（本模块）＝ **输入**信号到 master 的监听抽头。
//!   两者名字相近、落点完全不同：前者在 `mixer.rs`，后者在这里。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::record::{RecordReceiver, RecordSender, push_input_block, record_channel};

/// 输入监听抽头的默认环容量（帧）。
///
/// 与录音环同一量级：48 kHz 下约 170 ms 的缓冲 —— 够吸收输入／输出两条流的
/// 时钟漂移，又不至于让监听延迟失控（排空时超出本块的积压会被当场丢掉，
/// 见 [`drain_input_monitor`]）。
pub const INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES: usize = 8192;

/// 输入监听的状态（控制面读口）。
///
/// 由 [`InputMonitorControls`] 的原子态推导，不读运行时 ⇒ 控制面在播放中也能问。
/// “已接通”与否（接收端装没装）不在这里：那是运行时的事，由
/// [`crate::rt::EngineRuntime::input_monitor_status`]（如有）或判据 IM7 另行钉住。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputMonitorStatus {
    /// 开关没开 —— 监听不存在，输入流也不为监听而打开。
    Disabled,
    /// 开关开了、但没有已武装的音频轨 —— 抽头不发声（等武装）。
    Idle,
    /// 开关开 ＋ 已武装 ＋ 设备在 —— 抽头正在发声。
    Active,
    /// 设备丢了 —— 排空静默、状态响亮（恢复入口在拆分 A 的 UI 面）。
    DeviceLost,
}

/// 输入监听的跨线程共享态（T-FIX-2005372）。
///
/// 与 [`crate::mixer::MonitorControls`] 同一条镜面纪律（见模块文档）：宿主在
/// `fresh_runtime` 里把它克隆出来（`reload` / `open_device` 换代时先拷值、再换
/// 句柄），控制线程写、实时线程读；`Relaxed` 足够 —— 标志是“下一块就生效”的
/// 量规，读到旧值最多晚一个量子，⛔ 不会撕裂。
///
/// * **挥发性会话运行态**（与 `band_solo` 同层）：⛔ 不进快照、不进工程、不进撤销栈。
/// * **无状态**：开关与增益都是逐样本的纯量 ⇒ 关掉的下一个量子输出与从未开过
///   **逐位相同**（判据 IM2）。
pub struct InputMonitorControls {
    /// 监听开关（拆分 A 的 UI 开关写这里；默认关）。
    enabled: AtomicBool,
    /// 是否至少有一条音频轨已武装（宿主按 `TrackV3::is_armed` 聚合；默认 false）。
    ///
    /// 单布尔、⛔ 不是“哪条轨”：输入设备只有一路，监听要的是“有没有武装轨”，
    /// 具体是哪条轨的路由口径不存在（与 `EngineEvent::ControlChange` 不带 `track`
    /// 同一条“不发明”纪律）。
    armed: AtomicBool,
    /// 监听增益（线性；`f32` 位型存进 `AtomicU32`，默认 1.0 unity）。
    gain: AtomicU32,
    /// 输入设备已丢失（输入侧端点看护写这里；默认 false）。
    ///
    /// 置位 ⇒ 排空静默 ＋ 状态 `DeviceLost`；清零由看护在流重建成功后做。
    device_lost: AtomicBool,
}

impl Default for InputMonitorControls {
    /// 全关、未武装、增益 unity、设备在的初始态。
    ///
    /// 手写 `Default`（不用 derive）：增益的零值是 0.0（静音），⛔ 不是 unity。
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

/// 输入监听抽头的生产端（捕获回调持有）。
///
/// 就是一条录音环的生产端（[`RecordSender`]）＋ 一份共享开关态：
/// [`Self::push`] 先读开关 —— 关／未武装／丢设备时**一个样本都不推**
/// （环里没有积压，实时侧也不做无用功）；开着时与录音环同一条无锁推入。
///
/// ⚠ 本结构只在**控制面**创建（[`input_monitor_channel`]）；捕获回调只调用
/// [`Self::push`]，⛔ 不创建、不改开关。生产端随输入流的开关附着／脱落：
/// 调用方在打开输入流时把它移进捕获闭包（见模块文档的生命周期契约）。
pub struct InputMonitorProducer {
    sender: RecordSender,
    controls: Arc<InputMonitorControls>,
}

impl InputMonitorProducer {
    /// 推入一帧块（与 [`yeban_record::push_input_block`] 同口径：`data` 是按
    /// `channels` 声道交错的帧块；返回实际推入的帧数）。
    ///
    /// ⛔ 零分配、零锁、零阻塞 I/O、零日志 [红线 7]：只有两次原子读 ＋ 无锁推入。
    /// 关／未武装／丢设备 ⇒ 返回 0，一个样本都不推。
    pub fn push(&mut self, data: &[f32], channels: u16) -> usize {
        let (enabled, armed, _, lost) = self.controls.snapshot();
        if !enabled || !armed || lost {
            return 0;
        }
        push_input_block(&mut self.sender, data, channels)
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
///
/// 就是 [`record_channel`] 的一层薄包装：环的宽度（声道数）＝ 调用方传入的
/// `channels` —— 调用方**必须**传设备协商到的声道数（与 [`crate::record::record_channel`]
/// 同一条 #130 不变式：环宽 ≠ 回调宽度 ⇒ 逐帧拒收）。容量是**帧**数，
/// 内部会乘声道数；这里是**唯一**分配点，调用方必须在构造期／控制侧调用
/// （⛔ 不可在音频回调里调用）。
///
/// 生产端拿共享开关态（[`InputMonitorProducer::push`] 按它门控）；
/// 消费端由调用方装进运行时（[`crate::rt::EngineRuntime::attach_input_monitor_receiver`]）。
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
        },
        receiver,
    )
}

/// 交接通道的容量（条）：控制面一次最多排队两份待装接收端。
///
/// 两份够覆盖“关流又立刻重开”（旧的还没装、新的已经来了）的最坏一拍；再多就不是
/// 交接而是积压 —— 调用方（[`InputMonitorHandoverProducer::offer`]）会把接收端
/// 原样还回去、响亮失败，⛔ 不静默排队。
pub const INPUT_MONITOR_HANDOVER_CAPACITY: usize = 2;

/// 退役通道的容量（条）：运行侧每量子最多交回两份旧接收端（已装的一份 + 排队里被
/// 取代的一份）；控制面每跳（60 Hz）排空。16 条够扛“主线程卡住一整秒还在换流”
/// 的极端情形 —— 再满就是控制面已死，那时运行侧的 `pending` 暂存顶着，⛔ 不丢。
pub const INPUT_MONITOR_RETIRE_CAPACITY: usize = 16;

/// 输入监听交接的**累计计数**（T-FIX-2005449；进 `EngineStats` + 镜像，控制面响亮读数）。
///
/// 三个数都是**单调不减**的累计量（饱和加，⛔ 不回绕）：
/// * `installed` —— 累计装进运行时的新接收端条数（每代流开关 +1）；
/// * `retired` —— 累计交回退役通道的旧接收端条数（已装的 + 排队里被取代的都算）；
/// * `stale_frames_discarded` —— 交接时从旧接收端排空丢掉的陈旧帧数（旧帧 ⛔ 不当信号放出）。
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
///
/// 就是一条 `rtrb` SPSC 环（[`RecordReceiver`] 是 owned 对象）：
/// 控制面（`record_device` 打开/重建流时）投递新接收端，运行时在量子边界取走安装。
/// 与 [`crate::snapshot::retire_channel`] 同一条“owned 对象跨线程交接”纪律，
/// 只是方向相反（控制 → 运行）。
///
/// `offer` 的失败是**响亮**的：环满时把接收端原样还给调用方（`Err`），调用方负责暂存
/// 重试，⛔ 不静默丢 —— 丢了等于“这次换流监听没接上”却没人知道。
///
/// 本类型只在**控制面 / 工作线程**上用（`offer` 是 `&mut`，⛔ 不同步原语）；
/// 要跨线程共享时调用方在外面包一层 `Mutex`（见 `yeban-app` 的 `InputMonitorTap`）。
pub struct InputMonitorHandoverProducer {
    inner: rtrb::Producer<RecordReceiver>,
}

impl InputMonitorHandoverProducer {
    /// 投递一个新的接收端。环满 ⇒ `Err` 原样还回（见类型文档）。
    ///
    /// # Errors
    ///
    /// 环满时返回 [`rtrb::PushError::Full`]，其中带着**未被消费的接收端**。
    pub fn offer(
        &mut self,
        receiver: RecordReceiver,
    ) -> Result<(), rtrb::PushError<RecordReceiver>> {
        self.inner.push(receiver)
    }

    /// 投递一份接收端；环满 ⇒ 把接收端原样还回来（`Some` = 没进去）。
    ///
    /// 给**不直接依赖 `rtrb`** 的调用方（`yeban-app` 的 `InputMonitorTap`）用：
    /// 它们只关心"进没进"，⛔ 不用写 `rtrb::PushError` 的名字。
    #[must_use]
    pub fn offer_or_return(&mut self, receiver: RecordReceiver) -> Option<RecordReceiver> {
        match self.offer(receiver) {
            Ok(()) => None,
            Err(rtrb::PushError::Full(returned)) => Some(returned),
        }
    }

    /// 当前排队待装的条数（控制面读口）。
    ///
    /// ⚠ `rtrb::Producer::slots()` 是**空闲**槽数（⛔ 不是占用数）⇒ 这里用
    /// `capacity() − slots()` 换算成占用数。诊断读口：并发下 `slots()` 的
    /// 缓存尾指针可能滞后 ⇒ 读数可能比真实占用数略大，⛔ 不作实时门控。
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
///
/// 只在 [`crate::rt::EngineRuntime::process_quantum`] 里用（音频线程）；`take` 是一次
/// 无锁 `pop`，⛔ 零分配、零锁、零阻塞 I/O、零日志。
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
///
/// 容量是**条**数（⛔ 不是帧数）；这里是**唯一**分配点，调用方必须在构造期／控制侧调用
/// （⛔ 不可在音频回调里调用）。生产端由宿主持有（经 `InputMonitorTap` 共享），
/// 消费端由宿主装进每一代运行时（见 [`crate::rt::EngineRuntime::attach_input_monitor_handover`]）。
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
///
/// 与 [`crate::snapshot::RetireProducer`] 同型（owned 对象 + 无锁环 + 满则原样退回），
/// 只是载荷是 [`RecordReceiver`] 而不是快照。音频线程只 `push`，⛔ 不 `Drop` ——
/// 接收端背后的环缓冲（8192 帧）在最后一份 `Arc` 释放时才真正 dealloc，那一步必须
/// 发生在控制线程（见 [`InputMonitorRetireQueue::drain`]）。
pub struct InputMonitorRetireProducer {
    inner: rtrb::Producer<RecordReceiver>,
}

impl InputMonitorRetireProducer {
    /// 交回一份旧接收端。环满 ⇒ `Err` 原样还回（调用方暂存重试，⛔ 不静默丢）。
    ///
    /// # Errors
    ///
    /// 环满时返回 [`rtrb::PushError::Full`]，其中带着**未被消费的接收端**。
    pub fn retire(
        &mut self,
        receiver: RecordReceiver,
    ) -> Result<(), rtrb::PushError<RecordReceiver>> {
        self.inner.push(receiver)
    }

    /// 当前排队待回收的条数（运行侧读口）。
    ///
    /// ⚠ 与 [`InputMonitorHandoverProducer::pending`] 同一条换算：
    /// `rtrb::Producer::slots()` 是**空闲**槽数 ⇒ `capacity() − slots()` 才是占用数。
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
///
/// 与 [`crate::snapshot::RetireQueue`] 同型：`drain` 在主线程（60 Hz 心跳）调用，
/// 出队即 `Drop` —— “释放接收端”这件事永远不会发生在音频线程上。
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
                // `slots()` 与 `pop` 之间没有别的消费者，这里理论上不可达；
                // 真发生了也只是“这一轮少回收一点”，下一轮再来 —— 不 panic。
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
///
/// 容量是**条**数（⛔ 不是帧数）；这里是**唯一**分配点，调用方必须在构造期／控制侧调用
/// （⛔ 不可在音频回调里调用）。生产端由宿主装进每一代运行时（见
/// [`crate::rt::EngineRuntime::attach_input_monitor_handover`]），队列由宿主持有、
/// 在心跳里排空（见 `yeban-app` 的 `EngineHost::heartbeat`）。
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
///
/// 宿主在 `reload` / `open_device` 换代时用它把上一代运行时的交接面与接收端带到新运行时：
/// * `consumer` / `retire` —— 交接环的运行侧与退役环的运行侧（成对出现，⛔ 不拆开）；
/// * `staged` —— 已投递、还没装上的新接收端（下一代继续装它）；
/// * `pending_retire` —— 已换下、还没送进退役环的旧接收端（宿主在控制线程上直接释放）。
///
/// 已装的接收端**不在**这里 —— 宿主另调
/// [`crate::rt::EngineRuntime::take_input_monitor_receiver`] 取。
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
/// 的监听版。
///
/// 顺序固定：先推录音环（与今天**逐位相同**），再推监听抽头（生产端自己按
/// 开关门控；`None` ⇒ 不推 —— 此时本函数与 `capture_callback` **逐位相同**）。
/// 返回 `(录音环接受帧数, 监听抽头接受帧数)`（可观测读数；调用方不关心时可丢弃）。
///
/// # 实时约束（红线 7）
///
/// 两路都是无锁推入（录音环 [`push_input_block`] ＋ 抽头
/// [`InputMonitorProducer::push`] 的两次原子读）；⛔ 零分配、零锁、零阻塞 I/O、零日志。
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
///
/// * `left` / `right` 是本块的 master 左右声道（至少 `frames` 帧长）；`frames` 是本块帧数。
/// * 声道映射：抽头单声道 ⇒ 双耳同值（标准监听行为）；双声道及以上 ⇒ 第 0 路 → 左、
///   第 1 路 → 右（其余路忽略，⛔ 不偷偷下混）。
/// * 混入量：`frames` 帧（环里不够时只混已有的，余下部分保持原混音不变 ——
///   监听缺帧 ＝ 静默，⛔ 不补零写坏已有混音）。
/// * 超出 `frames` 的积压**当场丢掉**并计入 `dropped_frames`：输入／输出时钟漂移时
///   监听延迟恒 ≤ 一块，⛔ 不攒成 170 ms 的 backlog。
///
/// ⛔ 零分配、零锁：只调 [`RecordReceiver::drain_frames`]（内部批量 `read_chunk`）。
/// 调用方（`process_quantum`）负责只在“开 ＋ 已武装 ＋ 未丢设备 ＋ 未旁通”时调
/// 本函数；其余情况调 [`discard_input_monitor`] 排空（避免重开时陈旧突发声）。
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
    // 超出本块的积压当场丢掉（见函数文档）；`usize::MAX` 只是上限，实际弹出数
    // 受环容量（有界）约束。
    let dropped = receiver.drain_frames(usize::MAX, |_| {});
    debug_assert_eq!(mixed, index);
    InputMonitorDrain {
        mixed_frames: mixed,
        dropped_frames: dropped,
    }
}

/// 丢掉监听抽头里全部待处理帧（开关关／未武装／丢设备／离线渲染时调）。
///
/// 目的：重开监听时没有陈旧突发声。返回丢掉的帧数（可观测读数）。
/// ⛔ 零分配、零锁（同 [`drain_input_monitor`]）。
#[must_use]
pub fn discard_input_monitor(receiver: &mut RecordReceiver) -> usize {
    receiver.drain_frames(usize::MAX, |_| {})
}
