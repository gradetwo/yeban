//! **引擎宿主**：把 `YebanProjectV1` 变成一个真的在跑的 `EngineRuntime` + 一条新的电平队列
//! （`ui/reload_engine` 的落地；`[ARCH-RT-002]` / `[ROAD-M2-002]` / `[ARCH-UI-002]`）。
//!
//! ## 规范来源 (Normative)
//!
//! - `[ARCH-RT-002]` / `[ROAD-M2-002]`：`EngineSnapshot` 投影 + `SnapshotSlot` 原子交换 +
//!   退役回收队列（旧快照由**非实时线程**释放）。
//! - `[ARCH-UI-002]`：电平经独立 SPSC 解耦 —— 本模块建队列、把**消费端**交给 UI 线程
//!   （[`crate::meters::MeterRuntime`]），生产端留在引擎运行时里。
//! - `[ARCH-TOP-002]`：线程拓扑。**实时线程**跑 `EngineRuntime::process_quantum`；
//!   本模块的 `reload` 是**控制面/测试线程**的动作（允许分配、允许建队列）。
//! - ADR-0001 **D19**：本文件只用 `yeban-engine` 的公开面，**一个 `cpal::*` 都不出现**
//!   （`snapshot` / `rt` / `ring` / `meter` / **`device`**）；声卡宿主本身仍是引擎侧的事
//!   —— 本 crate 不写一行 cpal 调用，只调 [`yeban_engine::device::open_output`]。
//!
//! ## 为什么这不是"假装重建"
//!
//! `reload` 做的是**真的**四件事，每一步都有可观测的后果：
//!
//! 1. `EngineSnapshot::from_project(project, revision)` —— 真的把工程投影成引擎快照
//!    （失败就**报错**，例如工程没有主总线 ⇒ `SnapshotError::NoMasterBus`）；
//! 2. `SnapshotSlot::new(snapshot)` + `retire_channel` + `event_channel` + `meter_channel`
//!    —— 四样东西全是**新**的，旧的一代整体丢弃（不是"改改参数继续用"）；
//! 3. `EngineRuntime::new(...)` 后**真的推 `quanta` 个量子**：
//!    `meter_bulk_publishes == quanta`、`meter_frames == quanta × (非母线轨数 + 1)`
//!    （这两个数是引擎侧的结构性契约，见 `docs/ledger/engine-meters-notes.md` §2）；
//! 4. 新队列的**消费端**交还给 UI 线程 ⇒ 电平面板被清空后重新收到引擎发布的新帧
//!    （界面上的可观测副作用：混音台电平条回到下限）。
//!
//! ## 诚实边界（不要误读）
//!
//! - **引擎在合成**（2026-10-08 就地改正）：轨道渲染**不再**是占位静音 ——
//!   `project_schedules` 真的按摆放生成调度表、`synth.render_track` 真的渲染，
//!   因此 `process_quantum` 发布的电平**不是**恒为静音。
//!   实测（**CI 作业 `rust (yeban-app)` 的 `test` 步，run `38037793136`**；判据
//!   `production_meter_leg::production_loop_start_adopts_the_engine_meter_consumer` 按**生产形态**
//!   传工程 ⇒ **自动化生效**）：0 号轨峰值
//!   `-17.3 / -7.1 / -6.8 / -7.4 / -7.7 / -7.9 / -8.4 / -8.6` dBFS，
//!   主总线 `-20.4 / -13.1 / -9.8 / -10.0 / -10.7 / -10.9 / -11.2 / -11.6` dBFS。
//!   ⚠ 这 8 对数值**取代**了 R68 之前的 `-17.3 / -7.1 / -6.8 / -7.3 / -7.6 / -7.9 / -8.3 / -8.5`
//!   与 `-20.4 / -13.1 / -9.8 / -10.0 / -10.6 / -10.9 / -11.1 / -11.5`：后者测于判据把
//!   **工程参数传成 `None`** 时 ⇒ 那一跳 `publish_automation` 整段不跑（自动化泳道被静默丢弃）。
//!   这是**施加曲线**这个语义本身（裁决 R55/R68），⛔ 不是漂移；前 3 跳未动是因为平滑器
//!   （τ ≈ 5 ms）在这几跳里还没走起来。
//!   出处 = `cargo test -p yeban-app --test production_meter_leg production_loop_start -- --nocapture`
//!   的 `[meter-leg] tick #0‥#7` 行（测试写 stderr ⇒ libtest 不吞 ⇒ CI 日志里读得到）。
//!   同 crate 的判据 `production_loop_start_adopts_the_engine_meter_consumer` 正是断言
//!   "至少一条轨的读数必须离开显示下限"。
//!   ⚠ 本行原文写「**引擎仍然不发声**：轨道渲染是占位静音，因此引擎实际发布的电平恒为静音
//!   （`docs/ledger/engine-meters-notes.md` §0.1）」—— 那句话与上面那条判据**矛盾**，
//!   也与这份实测矛盾，因此**就地改正**。残留（本票不许碰其它 `docs/**`）：
//!   `docs/ledger/engine-meters-notes.md` §0.1 至今仍写同一条旧结论，需要它自己的所有者更正。
//!   "重建是真的"仍然指快照/队列/量子驱动是真的 —— 这一半没有变。
//! - **开声卡了（2026-10-08 就地改正）**：本切片现在调用 `yeban_engine::device`
//!   （[`EngineHost::open_device`] 走 `device::open_output` + `play()`）。原文写
//!   「本切片不调用 `yeban_engine::device`（红线 6 与 D19 都要求设备 I/O 单独裁决）」
//!   —— 复核两条裁决的**原文**后，这个理由是**不成立**的：
//!   `AGENTS.md` §2 红线 6（裁决前原文）是「**发行特性安全红线**：官方默认 release 构建中严禁默认开启
//!   `mcp-http`、`ui-mcp`、`asio`、`experimental-vst3`、`experimental-als-export` 或
//!   `experimental-logic-export`」；ADR-0001 **D19** 是「实时引擎与离线渲染**共用 PDC 算法**，
//!   但离线侧不得被迫拖入 cpal」（裁决 = cpal 走 `yeban-engine` 的 `device` feature、
//!   `yeban-render` 用 `default-features = false`）。**两条都没有禁止开声卡**：
//!   红线 6 管的是"哪些 feature 不能默认开"，D19 管的是"离线渲染器不许被迫编译 cpal"。
//!   事实上 `yeban-engine` 的 `default = ["device"]` ⇒ `cpal 0.18.2` **早就在**
//!   `cargo tree -p yeban-app -e normal --locked` 的默认依赖图里，本票**没有**改任何
//!   feature、没有加任何依赖。D19 的字面要求（app 里不出现 `cpal::*`）继续成立：
//!   本文件只用 [`yeban_engine::device`] 的具名类型，裸 `cpal` 一个字都没有。
//! - **今天怎么驱动**：三种形态，同一时刻只有一种（[`EngineHost::open_device`] 成功之后
//!   控制面**不再**推进量子 —— `pump` / `drive_audio` 返回 0）：
//!
//!   | 形态 | 谁推进 `process_quantum` | 位置前进的驱动 |
//!   | :--- | :--- | :--- |
//!   | **设备腿**（有声卡） | cpal 回调线程（`device::open_output` 的闭包 → `device::render_callback`） | **真实时钟**（设备缓冲节拍） |
//!   | **控制驱动**（无声卡 / `open_device` 失败） | 控制面显式 `pump(n)` / `drive_audio(n)` ＋ 生产 16 ms 定时器墙钟泵送 | 播放时按真实时间泵送（`sample_rate / 128` 量子/秒，无声）；走带动作另推 **1** 个量子 |
//!   | 无引擎（快照投影失败） | 没有 | 没有 |
//!
//!   ⚠ **两处仍然存在的缺口**（如实登记，本票**不实现**）：
//!   ① `[ROAD-M2-001]` **实时线程优先级未实现** —— cpal 0.18 的 `realtime` feature 只覆盖
//!   WASAPI / AAudio / PipeWire / JACK，macOS CoreAudio 与 Linux-ALSA 没有任何开关；
//!   自实现要 `pthread_setschedparam`（= 新的 `libc` 依赖）⇒ **依赖图裁决**，不由本工作线
//!   单独决定（`crates/yeban-engine/src/device.rs` 的模块文档与
//!   `docs/ledger/engine-rt-notes.md` §4 同一条）。
//!   ② **独占模式**：cpal 0.18 没有 WASAPI Exclusive 的 API ⇒
//!   `ShareMode::PreferExclusive` 静默降级为共享、`ShareMode::RequireExclusive` 返回
//!   `DeviceError::ExclusiveModeUnsupported`（宁可明确失败也不假装独占成功）。
//!   ⚠ 还有一处**本票引入的新边界**：设备腿活跃时 `EngineRuntime` 归 cpal 回调线程所有
//!   ⇒ [`EngineHost::engine_stats`] 返回 `None`（引擎累计统计不再可读）。走带读数仍可读
//!   （`TransportMirror` 是 `Arc`），电平仍可读（独立 SPSC），快照槽计数仍可读
//!   （`snapshot_counts`）。需要一个"跨线程只读的 `EngineStats` 镜像"才能补上 ——
//!   **本票不做**（登记为 needs，不发明第二份统计来源）。
//!
//! ## 编辑 ⇒ 发声：增量发布 ＋ 退役回收心跳
//!
//! `reload` **整体换代**（新槽 / 新队列 / 新 `EngineRuntime`，并推 `quanta` 个量子），
//! 因此它只适合 `ui/reload_engine` 那种"重建"动作：工程**改了一个参数**之后要换的只是
//! **快照**，用 `reload` 会连带改掉 `quanta` 契约。编辑路径因此走另一条：
//!
//! | 动作 | 谁做 | 何时 | 线程 |
//! | :--- | :--- | :--- | :--- |
//! | 增量发布（[`EngineHost::publish_project`]） | 控制线程 | 工程改动的那一跳（[`EditMark`] 变了） | UI / 主线程 |
//! | 写者侧回收（`SnapshotSlot::prune`） | [`EngineHost::heartbeat`] | 每跳（60Hz） | UI / 主线程 |
//! | 退役队列排空（`RetireQueue::drain`） | [`EngineHost::heartbeat`] | 每跳（60Hz） | UI / 主线程 |
//!
//! 生产接线是 `src/main.rs` 的 `run_gui`：一个 `slint::Timer`（`TimerMode::Repeated`，
//! 16 ms ⇒ 62.5 Hz）在**创建该槽的那一个线程**上跑"按需发布 + 回收"。窗口关闭 ⇒
//! `run_gui` 返回 ⇒ 定时器被 drop（停止）；控制面会话被关掉 ⇒ 权威工程读不到 ⇒
//! 发布自然停止，回收心跳继续跑到窗口关闭为止。
//!
//! ⚠ **没有留下"只发布、不回收"的路径**：发布（[`EngineHost::publish_project`]）与回收
//! （[`EngineHost::heartbeat`]）是**同一个调用序列**里的相邻两步，并且两者都在
//! **非实时线程**上 —— 音频回调那条读路径（`SnapshotReader::begin_block`）一位没动
//! [ARCH-RT-001 / MUST-GATE-001]。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::audition::{self, AuditionBranch};
use crate::record_device::InputMonitorTap;
use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_engine::cc_state::ControlChangeState;
use yeban_engine::device::{
    DeviceError, EndpointHealth, EndpointProbe, EngineConfig, OutputStreamHandle, ShareMode,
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
use yeban_engine::mixer::{MonitorBus, MonitorControls, PanLaw, centered_pan_gains};
use yeban_engine::param::{
    MASTER_GAIN_SLOT, MASTER_PAN_LEFT_SLOT, MASTER_PAN_RIGHT_SLOT, PARAM_SLOTS, SEND_GAIN_SLOT,
    SEND_SLOTS, STRIP_OUTPUT_GAIN_SLOT, TRACK_GAIN_SLOT, TRACK_PAN_LEFT_SLOT, TRACK_PAN_RIGHT_SLOT,
};
use yeban_engine::ring::{EngineEvent, EventSender, ParamAddress, TransportCommand, event_channel};
use yeban_engine::routing::edge_carries_audio;
use yeban_engine::rt::{EngineRuntime, EngineStats};
use yeban_engine::sfz_instrument::SfzPlan;
#[cfg(feature = "in-process-mcp")]
use yeban_engine::snapshot::FrozenAudio;
use yeban_engine::snapshot::{
    EngineSnapshot, RetireQueue, SnapshotError, SnapshotSlot, retire_channel,
};
use yeban_engine::stats_mirror::EngineStatsMirror;
use yeban_engine::transport::{TransportMirror, TransportReading, TransportState};
use yeban_model::AutomationLane;
use yeban_model::AutomationTarget;
use yeban_model::EntityId;
use yeban_model::project::YebanProjectV1;
use yeban_model::{AssetHash, ClipContent};
use yeban_model::{LaunchQuantization, TimeSignature};
// ⭐ S1 第一片：`output_gain_db` 的**离线落点表**（拼写与钳制都由 render 那份定义）。
// 控制侧读它 ⇒ 监听与导出的"这个名字能不能落"不可能各答一套（`StripField::SPELLINGS`
// 是唯一一张名字表，`sanitised_output_gain_db` 走的是器件同一次钳制）。
use yeban_render::inserts::{StripField, sanitised_output_gain_db};

use crate::arm_worker::{ArmJob, ArmJobKey, ArmOutcome, ArmWorker, AudioOutcomeMap};
use crate::audio_inject::{
    AudioAssetSource, AudioCacheReadings, AudioClipInjection, AudioClipReport, AudioClipSkip,
    AudioPcmCache, CacheProbe,
};
use crate::sfz_cache::{SfzCacheReadings, SfzPlanCache};
use crate::sfz_load::SfzLoadError;

/// 走带命令等待设备回调确认的上界。
///
/// 设备腿活跃时命令只能**在下一个回调的块边界**生效（`render_block` 第 1 步出队）。
/// 控制面因此要等引擎自己的读数确认（`TransportReading::commands_applied` 前进），
/// 否则走带按钮会把**命令之前**的状态画回界面 —— 那是 UI 的假读数。
/// 一台正常的声卡回调周期是 3–10 ms，250 ms 是 25–80 倍余量；超时**不**换来源，
/// 只如实返回引擎此刻的读数（`quanta_pumped == 0`）。
const DEVICE_COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

/// 设备腿轮询确认的间隔（控制线程；不是实时路径）。
const DEVICE_COMMAND_POLL: std::time::Duration = std::time::Duration::from_millis(1);

/// **GUI 走带派发的乐观确认窗口**（L-01 / T-FIX-2012208）。
///
/// 点击 Play / Stop / Seek 时命令只投进 SPSC 就返回；界面先按后置条件画“乐观态”，
/// 由 60 Hz 心跳读设备镜面校正。超过这个窗口仍没做到后置条件 ⇒ 回弹到镜面真实读数
/// 并在状态栏告警。1 s 与 [`PENDING_TRANSPORT_TIMEOUT`] 同一量级：正常声卡回调
/// 3–10 ms，60 跳 ≈ 1 s 足够覆盖一次换设备/重载造成的停顿。
const GUI_TRANSPORT_CONFIRM_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1_000);

/// ⭐ `T-FIX-240`：环满时留在宿主 pending 队列里的走带事件**上限**（条）。
///
/// 走带批次本身只有几条命令；64 条已是"用户在满环上连按几十下"的极端。超过的部分
/// 才记为**真丢**（`transport_dropped_total`）—— ⛔ 不让控制线程为一个按不动的环
/// 无限攒内存。
const PENDING_TRANSPORT_CAP: usize = 64;

/// ⭐ `T-FIX-240`：pending 队列的补写期限。
///
/// 控制腿每次 `pump` 都会补写；这个期限只兜"环被别的写者长期占满"的极端 ——
/// 过了它就如实记 `transport_dropped_total` 并清空，界面才有可报的"没生效"。
/// 1 s ≈ 60 Hz 发布腿的 60 跳 / 数百个运行时量子，远长于一次正常腾挪。
const PENDING_TRANSPORT_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1_000);

/// ⭐ `T-FIX-240`：控制腿就地为一次发送**腾挪 + 补写**的最大量子数。
///
/// 与 [`PENDING_TRANSPORT_TIMEOUT`] 不同，它是**同步**重试：每次 `pump(1)` 让读者
/// 出队一个量子的旧事件，随后补写尾巴。8 ≈ 一个回调周期的余量，超过就交给
/// pending 队列的异步补写（⛔ 不在 UI 线程里自旋到卡帧）。
const CONTROL_TRANSPORT_RETRY_PUMPS: u64 = 8;

/// 退役队列容量（条）。
///
/// `reload` 同一次内最多发生一次快照交换；增量发布每一跳**至多**一次（[`EditMark`]
/// 变了才发），而心跳每一跳都会排空队列 ⇒ 32 条是 32 倍余量。真的排不上时读者会走
/// `stash`（寄存）并记 `stash_events`，**不会**在音频线程释放任何东西 [ARCH-RT-002]。
const RETIRE_CAPACITY: usize = 32;

/// UI → 引擎事件通道容量（条）。通道必须**在打开设备之前**建立
/// （`EngineRuntime::new` 的文档要求），所以它在这里就位。
///
/// 走带命令经这条通道进引擎（[`EngineHost::send_transport`]）：它是**既有的**
/// 无锁 SPSC 批量通道（`[ARCH-RT-001]` / `[ROAD-M2-007]`），不是为走带新造的第二条。
/// 容量 256 远超实际（一次走带动作只发 1–2 条），所以通道**永不成为瓶颈**。
const EVENT_CAPACITY: usize = 256;

/// 墙钟泵送每跳上限（量子数）。
///
/// 生产 16 ms 定时器正常每跳约 6.25 量子（16 ms @ 48 kHz）⇒ 32 是约 5 倍余量。
/// 定时器偶尔卡顿（窗口失焦 / 系统繁忙）时不一次性渲染几百个量子堵住 UI 线程；
/// 欠的帧留在余帧里，后面几跳追上（追赶有界，不丢时间）。
const WALL_CLOCK_PUMP_MAX_QUANTA_PER_TICK: u64 = 32;

/// 引擎重建失败的原因。
#[derive(Debug)]
pub enum EngineHostError {
    /// 工程无法投影成引擎快照（没有主总线 / 路由图成环 / 模型校验失败）。
    Snapshot(SnapshotError),
    /// 还没有一代引擎（`reload` 从未成功过）⇒ 没有槽可以发布。
    NoEngine,
    /// **设备腿**打开失败（[`EngineHost::open_device`]）：设备不存在 / 采样率不支持 /
    /// 格式不是 `f32` / 要求独占模式 / 后端错误。
    ///
    /// 变体直接承载引擎侧的 [`DeviceError`]（**不**翻译、**不**吞掉）—— 引擎是设备
    /// 错误码的**唯一**权威（与 D25 同一条纪律：不发明第二套错误码）。
    /// 打开失败时**既有引擎一位不动**（控制驱动形态可继续用）。
    Device(DeviceError),
    /// ⭐ **SFZ 摊平失败**（任务单 `#80`）：某条待摊平项的 SFZ 文件读不到 / 文本非法 /
    /// 区域表摊不平。
    ///
    /// ⚠ 它让 [`EngineHost::reload`] / [`EngineHost::publish_project`] **明确失败**
    /// （⛔ 不静默回退到复音合成器）：模型说"这条轨用这份文件"，而文件读不到时仍出一版
    /// **不是它**的声音，是用户听不出、报告里也看不见的内容错 —— 与 `#79` 的离线路径
    /// （`WavExportError::Sfz`）同一条裁决。
    ///
    /// 失败时**既有的一代引擎一位不动**（发布点在这一步之前没有动过任何状态）。
    Sfz(SfzLoadError),
    /// ⭐ T-FIX-2005304：GUI CLAP 插件装载/激活失败（坏插件**可见**报错）。
    ExternalPlugin(String),
}

impl core::fmt::Display for EngineHostError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Snapshot(error) => write!(formatter, "引擎快照投影失败: {error}"),
            Self::NoEngine => write!(formatter, "还没有一代引擎 (reload 从未成功过)"),
            Self::Device(error) => write!(formatter, "音频设备打开失败: {error}"),
            Self::Sfz(error) => write!(formatter, "SFZ 摊平失败: {error}"),
            Self::ExternalPlugin(error) => write!(formatter, "插件实时装载失败: {error}"),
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

/// ⭐ T-FIX-1439：实时侧 `tempo_map` **尚未接线**的响亮登记（九语闭集）。
///
/// `EngineSnapshot::from_project_with_tempo` 的契约明确只给离线渲染用：实时走带
/// （`EngineRuntime` 的位置推进 / 节拍器 / 循环边界）仍按基准 BPM 恒定速度，
/// 而它要求"听到的时间"与"走带显示的时间"一致，故本版本**不**把变速快照喂给
/// 实时槽（⛔ 不能让两者分叉）。
///
/// 有非空 `tempo_map` 的工程被打开时，宿主把这条提示写进**可见提示条**
/// （`host.rs` 的 open-project 收尾），⛔ 不允许静默按恒定 BPM 播放。
/// `None` = 空表 ⇒ 实时与离线本就一致，无需提示。
#[must_use]
pub fn tempo_map_realtime_notice(
    project: &yeban_model::YebanProjectV1,
    lang: crate::cli::Language,
) -> Option<&'static str> {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    if project.tempo_map.is_empty() {
        return None;
    }
    Some(match lang {
        ZhCn => {
            "实时播放仍按恒定 BPM（本版本尚未让走带时钟消费 tempo_map）；变速目前只在离线导出生效。"
        }
        EnUs => {
            "Realtime playback still uses constant BPM (the transport clock does not consume tempo_map yet); tempo changes currently apply only to offline export."
        }
        FrFr => {
            "La lecture en temps réel utilise encore un BPM constant (l'horloge de transport ne consomme pas encore tempo_map) ; les changements de tempo ne s'appliquent qu'à l'export hors ligne."
        }
        EsEs => {
            "La reproducción en tiempo real sigue usando BPM constante (el reloj de transporte aún no consume tempo_map); los cambios de tempo solo se aplican a la exportación sin conexión."
        }
        PtBr => {
            "A reprodução em tempo real ainda usa BPM constante (o relógio de transporte ainda não consome tempo_map); as mudanças de andamento só valem para a exportação offline."
        }
        JaJp => {
            "リアルタイム再生は引き続き一定 BPM です（トランスポートの CLK はまだ tempo_map を読みません）。テンポ変更はオフライン書き出しのみに反映されます。"
        }
        KoKr => {
            "실시간 재생은 여전히 일정 BPM입니다(전송 클록이 아직 tempo_map을 사용하지 않음). 템포 변경은 현재 오프라인 내보내기에만 적용됩니다."
        }
        RuRu => {
            "Воспроизведение в реальном времени по-прежнему использует постоянный BPM (часы транспорта ещё не читают tempo_map); изменения темпа сейчас действуют только при офлайн-экспорте."
        }
        DeDe => {
            "Die Echtzeit-Wiedergabe nutzt weiterhin konstantes BPM (die Transport-Uhr verarbeitet tempo_map noch nicht); Tempoänderungen wirken derzeit nur beim Offline-Export."
        }
    })
}

/// ⭐ **一跳增量发布的结局**（P0-7：解码离开 UI 线程之后的两种结局）。
///
/// `publish_project` 不再为了等一份大音源的解码而冻结心跳：缓存未命中的 SFZ 摊平 /
/// 音频解码被交给后台线程（[`crate::arm_worker`]），本跳以 [`Self::Deferred`] 收尾。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishOutcome {
    /// 快照已发布到槽里；值 = 新快照的修订号（与旧签名前 `Ok(u64)` 的值相同）。
    Published(u64),
    /// 本跳**没有**发布：至少一项解码还在后台线程上。当前快照一位不动，
    /// `EngineHost::last_mark` 不推进 ⇒ `should_publish(mark)` 仍为 `true`，
    /// 调用方（60 Hz 心跳）下一跳直接再调 `publish_project` 即可，
    /// **不需要**任何额外的就绪通知通道。就绪后那一跳返回
    /// [`Self::Published`]；解码失败则那一跳返回既有的 `Err`（响亮，不静默）。
    Deferred,
}

/// 工程改动的**轻量标记**：这一跳要不要重新发布快照。
///
/// 它取自撤销端口的**显示态**（[`crate::undo::UndoPort::display`] 的模型读数），只保留两个
/// 会随编辑变化的字段：
///
/// | 编辑 | 变化 |
/// | :--- | :--- |
/// | 一次提交（推子松手 / 静音 / 加音符 / 删音符 / AI 的工具调用） | `head` 换成新提交身份 |
/// | 一次撤销 / 重做 | `undone` 变，而 `head` **不变** |
///
/// 为什么不逐跳算 `UndoPort::fingerprint`：那是整份容器字节的 SHA-256，逐跳算它是浪费。
/// 标记只用来回答"要不要重新投影"，**不是**工程指纹 —— 指纹的唯一用途仍是判据的逐字节证据。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditMark {
    /// 活跃分支头（一次提交 ⇒ 新身份）。
    pub head: Option<EntityId>,
    /// 已撤销步数（一次撤销 / 重做 ⇒ 变化）。
    pub undone: usize,
}

/// 一次冻结烘焙装载的读数（T-FIX-2005088，冻结 S2）。
///
/// 与 [`AudioClipReport`](crate::audio_inject::AudioClipReport) 同一条形状：
/// 一行摘要 + 逐轨注入 + 逐轨跳过原因。没有冻结轨 / 还没装载过 ⇒ 空报告。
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
///
/// 单位：`published` / `pruned` 是**累计条数**（快照数，单调不减），`pending_len` /
/// `released` / `retired` / `retire_pending` 是**条数**（`released` / `retired` 是**本次**
/// 释放 / 排空的条数，其余是**此刻**的长度）。它们全部来自
/// `yeban-engine` 的快照槽与退役队列，不是从工程推算的。
///
/// 退役排空的三条新读数（T-FIX-2007163 返工，审计 T-AUDIT-20261206-418 O-05）：
/// `retire_drain_interval_quanta` / `retire_quanta_since_drain` /
/// `retire_reconciliation` 只在心跳内计算，量子以 [`EngineStats::quanta`]（音频时钟）
/// 为准 —— `retired` 是**本次**排空的条数，而"量子差"量的是两次**非空**排空之间
/// 音频时钟走过的量子数，不是墙钟、不是心跳跳数。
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
    ///
    /// 本次无排空 ⇒ `None`；首个非空排空没有前驱 ⇒ `None`；其后才是
    /// `Some(本次量子 − 上次排空量子)`。换代（`reload` / `open_device_on`）后
    /// 前驱清零 ⇒ 首个非空排空重新回到 `None`。
    pub retire_drain_interval_quanta: Option<u64>,
    /// 自最近一次非空排空以来走过的量子数。
    ///
    /// 排空后那一跳是 `Some(0)`，之后随音频时钟推进；从未排空过 ⇒ `None`。
    /// 本跳无排空时它照常推进（不是"本次无排空就 `None`"——那是
    /// `retire_drain_interval_quanta` 的口径）。
    pub retire_quanta_since_drain: Option<u64>,
    /// 静止点上的退役对账（宿主读数 vs [`EngineStats`] 退役字段）。
    ///
    /// 只在**本跳无新排空、队列为空、且排空后已跨过一个量子**时才给
    /// `Some`；其余跳（包括刚排空的那一跳）都是 `None`。`None` ≠ 不一致，
    /// 只是"还没到可以下结论的静止点"。
    pub retire_reconciliation: Option<RetireReconciliation>,
}

/// 静止点上的一次退役对账：宿主侧读数 vs 引擎侧 [`EngineStats`] 退役字段。
///
/// 两边数的都是**同一条退役回收**的两面 —— 宿主在心跳里亲眼排空的累计条数
/// （`EngineHost::retire_drained_observed`，私有字段），与引擎统计面累计真正出队并
/// `Drop` 的条数（`EngineStats::retire_drained`，即 `RetireQueue::dropped()`）；
/// 以及宿主精确读到的队列余量（`RetireQueue::pending()`）与引擎镜像的余量
/// （`EngineStats::retire_pending`，静止点上与精确读恒等，见 `rt.rs` 的字段文档）。
///
/// 只有两对数**同时**相等才算对上。任一对不等 ⇒ [`Self::assert_matched`] 响亮失败
/// （panic，带两对数）—— 对账是判据，不是摆设；生产路径的心跳本身**不**在这里
/// panic（`heartbeat` 只如实报告 `matched == false`，由调用方 / 判据决定怎么响）。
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
    ///
    /// 判据用它证明"不一致会被抓住"（`#[should_panic]`）；生产路径不调它，
    /// 心跳只把 `matched == false` 的读数原样交出去。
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
///
/// 每个数字都来自 `EngineRuntime::stats()` 或快照本身，**没有一个是从工程里推算出来的**
/// ——"报告的数字"与"引擎实际做的事"必须是同一份事实。
///
/// 刻意**不** derive `Clone` / `PartialEq`：它是"一次动作的读数"，不是可以随便复制比较的值
/// 对象，而且它携带的 [`MeterCollector`] 是**所有权**（消费端只能被采纳一次）。
#[derive(Debug)]
pub struct EngineRebuild {
    /// 第几代引擎（1 起，单调递增）。
    pub generation: u64,
    /// 快照的模型层版本号（`EngineSnapshot::from_project` 的 `revision`）。
    pub revision: u64,
    /// 快照里的节点数（含主总线）。
    pub tracks: usize,
    /// 本次真的推了多少个量子。
    pub quanta: u64,
    /// 引擎累计的批量发布次数（**结构性契约**：应等于 `quanta`）。
    pub meter_bulk_publishes: u64,
    /// 引擎累计发布的电平帧数（应等于 `quanta × (非母线轨数 + 1)`）。
    pub meter_frames: u64,
    /// 容量耗尽导致未计量/被淘汰的次数（应为 0）。
    pub meter_capacity_drops: u64,
    /// 重建之后引擎上报的**走带读数**。
    ///
    /// `reload` **不改变**走带状态（见它的第 5 步说明）：新引擎沿用"自由跑"默认值
    /// ⇒ 这里通常是 `Playing` / tick 0。"加载即停住"由控制面显式调 [`EngineHost::stop`]。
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
///
/// 每个数字都来自**引擎侧**：设备名来自 `device::OutputStreamHandle::device_name()`，
/// 采样率 / 通道数 / 块长接受与否来自 `device::NegotiatedConfig`，`carryover_quanta`
/// 来自新运行时自己的 `EngineStats::quanta`（不是"推算"的）。
///
/// 刻意**不**携带任何 `cpal::*` 类型（D19）：`sample_format` 恒为 `f32`（协商不成就返回
/// `DeviceError::UnsupportedSampleFormat`），因此这里不重复登记它；`buffer_size` 的
/// 原始形态（`BufferSize::Fixed/Default`）由 `fixed_block_accepted` + `block_frames`
/// 两个**纯量**表达。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceOpening {
    /// 设备的显示名（`device::OutputStreamHandle::device_name()` 直读）。
    pub device_name: String,
    /// 通道数（协商结果）。
    pub channels: u16,
    /// 采样率（Hz，协商结果）：**设备流**真正跑的率。
    pub sample_rate: u32,
    /// ⭐ **工程采样率**（Hz）（T-FIX-72）：与 `sample_rate` 不同 ⇒ 实时通路
    /// 正在做采样率转换，设备行必须如实写明（见 [`DeviceOpening::status_line`]），
    /// ⛔ 不许静默转换。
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
    /// T-FIX-70）：调试输出的数据源；调试关闭时调用方不打印，行为零差异。
    pub negotiation_trace: Vec<String>,
}

impl DeviceOpening {
    /// 设备腿接通后打给终端的一行（装配点与运行期换工程共用同一份格式）。
    ///
    /// 单独收成方法的原因：换工程现在已经会重开设备腿，同一条读数会打印**两次**；
    /// 字段顺序与单位若在两处各写一份，迟早漂移。
    #[must_use]
    pub fn status_line(&self) -> String {
        format!(
            "音频设备: `{}` · {} Hz{} / {} ch · 请求每回调 {} 帧 (后端接受 Fixed = {}) · \
             共享模式 {:?} · 交接量子 {} @ tick {} ({:?}) · **真实时钟驱动音频线程**",
            self.device_name,
            self.sample_rate,
            // ⭐ T-FIX-72：转换中就把两侧数值写进设备行（响亮报告）；
            // 等率时为空串，现行文一字不变。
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
/// [`EngineHost::open_device`] 用**同一份**构造）。
///
/// 抽出来是为了让"设备腿"能先造一个**全新**的运行时，只有在
/// `device::open_output` **和** `play()` 都成功之后才换掉手里那一代 ——
/// 这样"打开设备失败"绝不会把正在用的引擎弄丢（优雅降级的结构性保证）。
struct FreshRuntime {
    /// ⭐ **装箱**：`size_of::<EngineRuntime>()` 本机 = `180144 B`（⭐ `#107` 后；前 `180000 B`）。按值持有 ⇒ `fresh_runtime`
    /// 自己的帧里要留一份返回值位，而这条路会**多层**叠在 GUI 链上（`#72`／台账 R725）。
    /// 装箱后本结构的值尺寸与 `EngineRuntime` 无关，搬动恒为常数级。
    runtime: Box<EngineRuntime>,
    retire: RetireQueue,
    events: EventSender,
    mirror: std::sync::Arc<TransportMirror>,
    /// ⭐ **stage 25**：`EngineStats` 的跨线程只读镜像（与运行时里那一份是**同一个**
    /// `Arc`）。设备腿把运行时 move 进 cpal 回调之后，控制面只剩这一份能读。
    stats_mirror: std::sync::Arc<EngineStatsMirror>,
    collector: MeterCollector,
}

/// 声部池的轨道槽数：`YEBAN_TRACK_SLOTS` 覆盖默认值。
///
/// 默认 [`yeban_engine::synth::DEFAULT_TRACK_SLOTS`] = **1024**。超界不报错——
/// [`EngineRuntime::new_boxed_with_track_slots`] 会把它钳进
/// `[MIN_TRACK_SLOTS, MAX_TRACK_SLOTS]`，并在引擎侧留下
/// `requested_track_slots` 与 `track_slots` 的差可查。
///
/// ⚠ 解析失败**不静默**：打一行 stderr 再退回默认。这一行只在造引擎时出现一次
/// （不在音频线程上），但它决定了"为什么我的 300 轨工程只响了 16 条"能不能被查出来。
fn track_slots_from_env() -> usize {
    let fallback = yeban_engine::synth::DEFAULT_TRACK_SLOTS;
    let Ok(raw) = std::env::var("YEBAN_TRACK_SLOTS") else {
        return fallback;
    };
    match raw.trim().parse::<usize>() {
        Ok(slots) => slots,
        Err(error) => {
            crate::etr!(
                "YEBAN_TRACK_SLOTS=`{}` 不是合法槽位数（{}）⇒ 退回默认 {}",
                raw,
                error,
                fallback
            );
            fallback
        }
    }
}

/// 用**当前快照槽**造一套全新端点（[`EngineRuntime::new_boxed`] 要求全部通道在开设备之前建立）。
///
/// ⚠ 构造入口是 [`EngineRuntime::new_boxed`]（⛔ 不是按值返回的 `new`）：在堆上就地构造，
/// 栈上只有一个 `Box` 指针 —— 这条链在 Windows 主线程默认栈（≈ 1 MiB）下才装得下。
fn fresh_runtime(slot: &std::sync::Arc<SnapshotSlot>) -> FreshRuntime {
    let (retire_producer, retire) = retire_channel(RETIRE_CAPACITY);
    let (events, event_receiver) = event_channel(EVENT_CAPACITY);
    let (publisher, collector) = meter_channel(DEFAULT_METER_CAPACITY);
    let runtime = EngineRuntime::new_boxed_with_track_slots(
        slot,
        retire_producer,
        event_receiver,
        publisher,
        track_slots_from_env(),
    );
    let mirror = std::sync::Arc::clone(runtime.transport_mirror());
    // `stats_mirror()` 本身就返回 `Arc` 的一份克隆（不分配）。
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
///
/// 全部字段来自引擎（`EngineStats` ＋ 快照自己的 `PdcPlan`），⛔ 没有一个由 app
/// 推算或缓存旧值 —— 与"不发明第二份统计来源"同一条纪律。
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
    ///
    /// 与 [`Self::pdc_chain_compensation_max`] 是两个口径：后者是"节点式"（一个节点
    /// 一条线），这里是"一条边一条线"。两者可以不同 —— 上游求和点不同的两条边本来
    /// 就该吃不同的补偿量。
    pub pdc_edge_compensation_max: u32,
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
///
/// 它存在的唯一理由是"控件树里有这个元素"**不能**当作"回调接线了"的证据
/// （`docs/ledger/feature-alignment.md` 错位 7 登记过这个误判）。记录里每一个字段
/// 都来自**引擎**：命令本身、命令应用之后的状态与位置、为了让它生效推了几个量子。
///
/// 它是控制线程的私有缓冲（允许分配），不进实时路径。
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
///
/// `SendGain` 泳道**画得出来、写得进去**（`crate::automation` 的
/// `track-{i}-automation-send-{edge_id}-lane` 与 MCP 的 `yeban_edit_automation`），
/// 但实时引擎**没有发送量槽位**：`yeban_engine::param` 只有
/// `TRACK_GAIN_SLOT` / `MASTER_GAIN_SLOT` / `TRACK_PAN_LEFT_SLOT` /
/// `TRACK_PAN_RIGHT_SLOT`，`4..=65535` 一律 `Unmapped` ⇒ 监听时它**一条都不执行**，
/// 而离线导出（`--export-wav`）与 MCP 渲染走
/// `yeban_render::automation::SendGainAutomation` ⇒ **只在导出里生效**。
/// ⇒ 这种"沉默"必须变成**读数**，⛔ 不能只在代码里静默跳过。
///
/// 只数 `read_enabled == true` 的泳道：关掉的泳道**本来就不该生效**，把它算成缺口
/// 只会制造假读数。`TrackVolume` / `TrackPan` **不**计入 —— 它们已经被
/// [`EngineHost::publish_automation`] 真的落到引擎里了。
///
/// ⚠ ⭐ **T-FIX-537 对上面这段的修订**：上面写"`TrackPan` 已经被 `publish_automation`
/// 真的落到引擎里了"这句话**对母线当时是假的** —— 母线声相被声相分支跳过
/// （`track.id != master_bus_track_id`），而本分类又对 `TrackPan` 直接放行不计
/// ⇒ 母线声相泳道"监听听不到、导出有变化、读数也不计"。现在母线声相经
/// `MASTER_PAN_LEFT/RIGHT_SLOT` 真的落到引擎里了 ⇒ 这句话**重新为真**，本分类
/// 的放行口径一位不动（⛔ 不新增"主总线声相"一列：落点已补，数它就是假读数）。
///
/// `DeviceParam` / `Macro` 与 `SendGain` **不是**同一类：实时引擎没有槽位。
/// ⚠ ⭐ **任务单 `#266` 修订了这段话的"连离线也没有落点"那一半，`#267`/`#293`/`#304` 再扩**：
/// `DeviceParam` 里**插入链能改的标量字段**（`yeban_render::automation::
/// APPLIED_DEVICE_PARAM_NAMES`，143 个拼写 / 86 个字段：通道条 35 ＋ 磁带饱和 10
/// ＋ Freeverb 6 ＋ 卷积标量 4 ＋ 延迟 9 ＋ 限制器 5 ＋ 软削波 5 ＋ 瞬态塑形 2 ＋ 比特碾碎 3
/// ＋ 噪声源 5 ＋ 采样延迟 2）现在有离线落点（`yeban_render` 的
/// `DeviceParamAutomation` → `InsertRuntime::apply_device_params`，只在导出/MCP 渲染里）；
/// **卷积 IR 形状**（`conv_ir_decay*` / `conv_ir_seed`）/ 未知名字与 `Macro`
/// **仍然**没有落点。⇒ 读数里**分开列**，⛔ 不混进 `send-gain`。
///
/// ⚠ **这是一个 gauge（每跳重采的当前值），不是累计计数器**：它与
/// [`EngineHost::automation_counts`] 的两个数（累计事件条数）形状不同 ——
/// "没落地的泳道"是工程的状态，60 Hz 累加会每秒 +60，读不出"有几条"。
///
/// ⚠ ⭐ **任务单 `#261` 对上面这段的修订（⭐ 只改 `send_gain` 那一列的口径）**：
/// 上面写"实时引擎**没有发送量槽位**"这句话**当时是真的**，现在**不再是** ——
/// `yeban_engine::param::SEND_GAIN_SLOT = 4` 已存在，`crate::rt` 有一条逐**边**的
/// 发送量平滑表（容量 `SEND_SLOTS = 64`），[`EngineHost::publish_automation`] 也会为
/// 有落点的边下发 `(edge_id, 4, db_to_gain(dB))`。⇒ `send_gain` 这一列现在数的是
/// **边在实时侧没有落点**的那些 `SendGain` 泳道（`RoutingGraph` 里查不到 / 侧链 /
/// 源是母线 / 源不是可渲染音轨）；有落点的泳道**不再计入**（它们真的落地了）。
/// ⛔ 原文保留（不删、不弱化）；这份读数的"不静默"职责不变。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnappliedAutomationLanes {
    /// 开着的 `SendGain` 泳道数**且它的边在实时侧没有落点**。
    ///
    /// `#261` 之后有落点的 `SendGain` 泳道**真的**在监听里生效（逐边槽位）
    /// ⇒ 它们不计入本列；本列只剩"边根本不在可搬运音频的图里"的那一类
    /// （离线导出 / MCP 渲染按边求值，但对这类边同样没有落点）。
    pub send_gain: u64,
    /// 开着的 `DeviceParam` 泳道数**且它在实时侧没有落点**。
    ///
    /// ⭐ **S1 第一片之后这一列的口径变了**：`output_gain_db`（拼写 `output_gain` /
    /// `fader_db` 同）在**有通道条来源的那台设备**上已经真落到实时引擎的通道条
    /// （槽位 [`STRIP_OUTPUT_GAIN_SLOT`]）⇒ 它们**不计入**本列。剩下的仍是没落点的：
    /// 其余通道条字段（EQ／滤波／压缩，`#267` / `#304`）、Freeverb（`#293`）、
    /// 卷积标量（`#293`）—— 这些离线有落点（见任务单 `#266` / `#267` / `#293` / `#304`）、
    /// 实时没有；以及"`slot_index` 指的不是该轨的通道条来源"与"该轨没有通道条来源"
    /// （离线会强制实例化恒等通道条，实时不会 —— 谓词见 [`strip_output_gain_lands`]）。
    pub device_param: u64,
    /// 开着的 `Macro` 泳道数（实时与离线**都**没有落点）。
    pub macro_lanes: u64,
    /// ⭐ `#341`：开着的 `MidiCc` 泳道数。
    ///
    /// **实时**没有落点：监听里的 CC 只来自用户操作／外部 MIDI
    /// （`EngineEvent::ControlChange`），不是从泳道采样下发的；
    /// **离线**有落点：`EngineTrackSource::with_cc` 把泳道求值成探针，
    /// 逐块喂给 `render_track_with_cc`。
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
///
/// 判据是 [`edge_carries_audio`]（引擎 `RoutingPlan::compile` 用的**同一份**过滤条件）：
/// 只有能搬运音频的出边才会进实时侧的**逐边发送量武装表** ⇒ 只有那些边的
/// `SendGain` 自动化才可能生效。
///
/// ⛔ 容量（[`SEND_SLOTS`]）**不在**本谓词里：表满时是"保留静态边增益 + 计数"，
/// 由引擎的 `send_capacity_drops` 如实报告（⛔ 控制侧不复制一份"能装几条"的算术）。
///
/// 成本：一次 `BTreeMap` 查找 ＋ 一个 3 行的谓词 —— 控制面纯函数，⛔ 不碰音频线程。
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

/// ⭐ **`output_gain_db` 在实时侧有没有落点**（S1 第一片的谓词，采样与 gauge 共用）。
///
/// 两个条件**都要**成立（缺一就不发、也不落地 ⇒ 由 [`unapplied_automation_lanes`]
/// 计数，⛔ 不静默）：
///
/// 1. **这个名字能被落点**：`StripField::from_name`（离线渲染用的**同一张**拼写表，
///    `output_gain_db` / `output_gain` / `fader_db` 三个拼写）解析到
///    `OutputGainDb` —— 本单**只接这一组**，其余通道条字段（EQ／滤波／压缩）与
///    混响／卷积标量仍然只在导出里有落点（那是 S2 以后的事，读数照旧）；
/// 2. **这台设备就是该轨通道条的来源**：`slot_index ==` [`strip_source_index`]
///    （引擎 `InsertParams::from_devices` 的规则 1＋3，同一个函数）⇒ 否则实时侧改的是
///    **别的**器件的输出增益，那是"落错了地方"比"没落"更坏的结果。
///
/// ⚠ 本谓词**不**回答"引擎的通道条武装表里此刻有没有这条轨的槽位"：
/// 那要读 RT 状态，超出控制侧的边界。打不到 ⇒ 事件原样交给 `ParamTable`
/// 判 `Unmapped` 并计数（引擎侧读数 `param_unmapped_events`），⛔ 不是静默。
///
/// ⚠ **已知残留（如实登记）**：离线渲染在"本轨没有通道条来源器件"时会强制实例化一条
/// 恒等通道条把值落下去（`yeban_render::inserts::forced_identity_strip`），实时侧
/// ⛔ 不做 ⇒ 那类泳道计入 [`unapplied_automation_lanes`] 的 `device_param`。
#[must_use]
fn strip_output_gain_lands(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: usize,
) -> bool {
    let Some(track) = project.tracks.get(&track_id) else {
        return false;
    };
    if strip_source_index(&track.devices) != Some(slot_index) {
        return false;
    }
    let Some(name) = track
        .devices
        .get(slot_index)
        .and_then(|device| device.params.get(param_index))
        .map(|param| param.name.as_str())
    else {
        return false;
    };
    // `from_name` 自身**大小写不敏感** ⇒ ⛔ 不再复制一份 `to_ascii_lowercase`。
    StripField::from_name(name) == Some(StripField::OutputGainDb)
}

/// 目标在 `tick` 处的**实时有效值**：本泳道（若有）＋ 宏级联偏移（T-FIX-2012325）。
///
/// 与离线 `composed_*_at` 同一条公式（`TrackGainAutomation` / `TrackPanAutomation` /
/// `DeviceParamAutomation`）：有可求值泳道 ⇒ 基值 = 泳道值；无泳道但有级联 ⇒
/// 基值 = 静态值；两者皆无 ⇒ `None`（调用方走静态快路径、不发事件）。
/// 级联偏移与"是否有级联"由 [`yeban_render::automation::macro_cascade_offset_at`]
/// 一次扫描给出 —— 实时侧不复制第二份映射表。
///
/// 返回 `(值, 是否有宏级联)`：声相节用后者决定是否钳到 `-1.0..=1.0`
/// （离线 `composed_pan_at` 只在有级联时钳）。
fn realtime_composed_value_at(
    project: &YebanProjectV1,
    target: &AutomationTarget,
    tick: u64,
) -> (Option<f32>, bool) {
    let lane_value = match project.automation_value_at(target, tick) {
        Ok(Some(value)) if value.is_finite() => Some(value),
        _ => None,
    };
    let (offset, has_cascade) =
        yeban_render::automation::macro_cascade_offset_at(project, target, tick);
    let value = match lane_value {
        Some(value) => Some(value + offset),
        None if has_cascade => match target.static_value(project) {
            Ok(static_value) if static_value.is_finite() => Some(static_value + offset),
            _ => None,
        },
        None => None,
    };
    (value.filter(|v| v.is_finite()), has_cascade)
}

/// 一条 `Macro` 泳道的值是否在实时路径里落地（T-FIX-2012325）。
///
/// 宏本身不是音频参数：它的值只通过映射到达目标。只要有一条 `depth != 0` 的
/// 映射指到实时路径采样的目标（`TrackVolume` / `TrackPan` 恒采样；
/// `SendGain` / `DeviceParam` 按各自的落点谓词），且本泳道可求值
/// （`read_enabled` —— 调用方已在入口处保证 —— 且有点），它的值就进实时引擎。
/// 物化进目标泳道的映射不走级联、走目标泳道本身，同样落地，⛔ 不在这里排除
/// （与 `MacroCascade` 的"不叠加"是两个问题：那边防双计，这边问"值到没到引擎"）。
fn macro_lane_lands_in_realtime(
    project: &YebanProjectV1,
    lane: &AutomationLane,
    track_id: EntityId,
    macro_index: usize,
) -> bool {
    if lane.points.is_empty() {
        return false;
    }
    let Some(macro_track) = project.tracks.get(&track_id) else {
        return false;
    };
    let Some(macro_parameter) = macro_track.macros.get(macro_index) else {
        return false;
    };
    macro_parameter.mappings.iter().any(|mapping| {
        if mapping.depth == 0.0 {
            return false;
        }
        match mapping.target {
            AutomationTarget::TrackVolume { .. } | AutomationTarget::TrackPan { .. } => true,
            AutomationTarget::SendGain { edge_id, .. } => send_gain_lands(project, edge_id),
            AutomationTarget::DeviceParam {
                track_id,
                slot_index,
                param_index,
            } => strip_output_gain_lands(project, track_id, slot_index, param_index),
            AutomationTarget::Macro { .. } | AutomationTarget::MidiCc { .. } => false,
        }
    })
}

/// 单条自动化泳道是否计入未落地读数（T-FIX-529：`unapplied_automation_lanes` 的逐条谓词）。
///
/// 这是**唯一**的落点判断：[`unapplied_automation_lanes`]（计数）与自动化角标
/// （`automation::AutomationLaneView::unapplied`，GUI 标记）**都**调它 ⇒ 角标数与
/// breakdown 不可能各答一套（关掉的泳道不计也不标；`TrackVolume` / `TrackPan`
/// 真的落地了，不计也不标）。
///
/// 落点口径与 [`EngineHost::publish_automation`] 的采样共用同一批谓词
/// （[`send_gain_lands`] / [`strip_output_gain_lands`]）。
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
        } => !strip_output_gain_lands(project, track_id, slot_index, param_index),
        // ⭐ T-FIX-2012325：`Macro` 泳道在映射到有实时落点的目标时**落地**
        // （值经级联进实时引擎）⇒ 不计未落地；无落地映射时仍计（仅导出）。
        AutomationTarget::Macro {
            track_id,
            macro_index,
        } => !macro_lane_lands_in_realtime(project, lane, track_id, macro_index),
        AutomationTarget::MidiCc { .. } => true,
        AutomationTarget::TrackVolume { .. } | AutomationTarget::TrackPan { .. } => false,
    }
}

/// 扫描工程里的自动化泳道，数出**实时引擎没有执行落点**的那些（任务单 `#259`）。
///
/// 这是**唯一**的分类处：[`EngineHost::publish_automation`] 每跳调用它更新读数，
/// CLI 的 `automation-engine:` 行（[`automation_unapplied_line`]）也调用它
/// ⇒ 两处不可能各数一套。
///
/// ⚠ ⭐ **`#261` 之后 `send_gain` 的口径变了**：`SendGain` 现在**真的**落到实时引擎
/// （逐边发送量槽位）⇒ 只有"边在实时侧**没有落点**"的泳道才计入本读数
/// （谓词：[`send_gain_lands`]）。以前这里无条件计数 —— 那在当时是实话，
/// 现在会变成假读数。⛔ 不是"删掉一个计数"：落点判断与 [`Self::publish_automation`]
/// 的采样用的是**同一个**谓词。
///
/// ⚠ ⭐ **T-FIX-529**：逐条的落点判断抽到 [`automation_lane_is_unapplied`]（角标与计数
/// 共用）；本函数只剩"按目标分类累加"。`TrackVolume` / `TrackPan` 两臂永远走不到
/// （谓词对它们恒 false），留着是为了让"分类"与目标枚举的穷举一一对应、改目标时
/// 编译器逼着两处一起改。
///
/// 成本：O(轨道数 × 每条轨的泳道数)，**无分配**；与 `publish_automation` 自己的
/// 采样循环同阶。⚠ 它是控制面 / UI 线程的纯函数，⛔ 不碰音频线程。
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
                    lanes.midi_cc = lanes.midi_cc.saturating_add(1);
                }
                AutomationTarget::TrackVolume { .. } | AutomationTarget::TrackPan { .. } => {}
            }
        }
    }
    lanes
}

/// `automation-engine:` 诊断行（CLI 的 `--headless` 报告；任务单 `#259`）。
///
/// 它**逐字**说出缺口：有几条泳道在监听里没落地、其中哪些只在导出里生效、
/// 哪些在任何渲染器里都没有落点。⛔ 不是"加个计数就完了"。
///
/// ⚠ ⭐ **`#261` 之后 `send-gain` 那一列的措辞改了**：有落点的 `SendGain` 已经
/// 在监听里生效 ⇒ 这一列只剩"**边在实时侧没有落点**"的泳道，所以后半句从
/// "SendGain 只在离线导出/MCP 渲染里生效"改成"SendGain 的边在监听里没有落点"。
/// ⛔ 字段名与行形状（`unapplied-lanes=` 打头、四个 `key=value`）一字未动
/// （既有 CLI 判据按 `field(...)` 读，不按整行位置读）。
#[must_use]
pub fn automation_unapplied_line(lanes: UnappliedAutomationLanes) -> String {
    format!(
        "automation-engine: unapplied-lanes={} send-gain={} device-param={} macro={} \
         midi-cc={} \
         note=\"有 {} 条自动化泳道在监听里没落地；SendGain 的边在监听里没有落点\
         （离线导出/MCP 按边求值），DeviceParam 的 output_gain_db 在有通道条来源的轨上有实时落点\
         （拼写 output_gain / fader_db 同一条），其余通道条（含压缩）/混响/卷积标量名字在离线导出/MCP \
         渲染里有落点（卷积 IR 形状没有），Macro 在映射到有实时落点的目标时监听生效\
         （未映射/映射到无落点目标时只在离线导出/MCP 按映射级联），MIDI CC 在监听里没有落点\
         （离线导出/MCP 把 MidiCc 泳道求值成探针，逐块喂给 render_track_with_cc）\"",
        lanes.total(),
        lanes.send_gain,
        lanes.device_param,
        lanes.macro_lanes,
        lanes.midi_cc,
        lanes.total(),
    )
}

/// ⭐ 任务单 `#283`：产品路径的一次**场景启动请求**（Session View 的场景按钮 → 引擎）。
///
/// 字段与 [`yeban_engine::rt::EngineRuntime::queue_scene_launch`] 的入参一一对应
/// （⛔ 不在这里另算生效帧：那是引擎在**量子边界**用
/// [`yeban_engine::transport`] 的同一套整数算术算的，见
/// `yeban_engine::rt::scene_launch_switch_frame`）。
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
///
/// 两种驱动形态（见本文件的"驱动形态表"）各自有唯一通路：
///
/// | 形态 | 通路 | 变体 |
/// | :--- | :--- | :--- |
/// | 控制驱动（没有声卡 / 开设备失败） | 直接 `&mut EngineRuntime::queue_scene_launch` | [`Self::Direct`] |
/// | 设备腿（`EngineRuntime` 在 cpal 回调线程上） | 既有的事件环 `EngineEvent::SceneLaunch` | [`Self::QueuedToDevice`] |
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
/// 格子激发多出"槽位不存在 / 空槽 / 分支忙 / 时值为空"四种产品侧的响亮拒绝）。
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
///
/// 这是给测试/审计看的探针，⛔ 不是第二份播放事实源；UI 的选中/播放仍读
/// `TransportMirror::clip_launch_active`。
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
///
/// 为什么需要它：设备腿的回执曾经只等 `TransportReading::commands_applied` 这个**全局累计
/// 计数**前进到"当前 + 本批条数"。计数没有批次身份 ⇒ 环里残留的旧 `Stop`/`Seek` 被应用时
/// 也会 +1，把被丢弃的 `Play` 伪装成"已生效"。本结构把三件事分开如实报告：
///
/// | 字段 | 含义 |
/// | :--- | :--- |
/// | `channel` | 命令通道在不在（⛔ `false` = 根本没有引擎，冷读不是"丢了命令"） |
/// | `requested` / `written` | 本批想写几条 / `publish` 真正写进环几条（满环只写前缀） |
/// | `confirmed` | 本批**后置条件**在读数上成立（见 [`TransportExpectation`]），⛔ 不是计数 |
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransportDispatch {
    /// 命令通道是否存在（有引擎才有）。
    pub channel: bool,
    /// 本批请求的命令条数。
    pub requested: usize,
    /// 真正写进事件环的条数（`EventSender::publish` 的真实返回值）。
    pub written: usize,
    /// ⭐ `T-FIX-240`：因环满而**留在宿主 pending 队列**、等后续 `pump` /
    /// `heartbeat` 补写的条数（`written + pending < requested` 才是真丢）。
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
    ///
    /// ⚠ `T-FIX-240`：`true` **不一定**等于"丢了"——一部分可能还在
    /// [`EngineHost`] 的 pending 队列里等补写；判"真丢"用 [`Self::is_hard_dropped`]。
    #[must_use]
    pub const fn is_dropped(&self) -> bool {
        self.channel && self.written < self.requested
    }

    /// ⭐ `T-FIX-240`：本批是否有命令**彻底没进环**（既没写进去、也不在 pending）。
    ///
    /// 只有它才该向用户报"没生效"：pending 中的命令仍会在后续量子/心跳里补写。
    #[must_use]
    pub const fn is_hard_dropped(&self) -> bool {
        self.channel && self.written + self.pending < self.requested
    }

    /// ⭐ L-01：命令是否**已被接收**（通道在，且没有任何一条彻底丢在环外）。
    ///
    /// 非阻塞 GUI 路径的 `confirmed` 在设备腿还没走完回调时必然为 `false`；
    /// 起录 / 预备拍这类只关心“命令有没有送出去”的生产路径应看这一格，
    /// 而不是 `is_success()`（后者要求后置条件已成立，会拒绝正常的乐观派发）。
    #[must_use]
    pub const fn is_accepted(&self) -> bool {
        self.channel && self.written + self.pending >= self.requested
    }
}

/// ⭐ 任务单 `T-FIX-271`：一批走带命令的**后置条件**（⛔ 不是计数器）。
///
/// 只回答一个事实：这些命令按序执行完之后，读数**应该**长什么样。
/// - `Play` ⇒ 状态 `Playing`（位置由时钟推进，⛔ 不钉）；
/// - `Stop` / `Pause` ⇒ 状态 `Stopped`（位置保留，⛔ 不钉）；
/// - `SeekTicks(t)` ⇒ 位置 `t`（状态不变）。
///
/// 最后一条命令说了算（同一批里 `[Stop, SeekTicks(0)]` 就是"停住并回起点"）；
/// 若批里最后落到 `Playing`，位置钉不住（时钟会立刻推进）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TransportExpectation {
    state: Option<TransportState>,
    position_ticks: Option<u64>,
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
                // `HandoffToTimeline` 不改状态/位置 ⇒ 无后置条件可钉（只要求写进环，
                // 由 `written == requested` 兜住；生效与否读引擎的 `playback_owner`）。
                TransportCommand::HandoffToTimeline { .. } => {}
            }
        }
        // 播放中位置每量子都在走 ⇒ 只钉状态。
        if expectation.state == Some(TransportState::Playing) {
            expectation.position_ticks = None;
        }
        expectation
    }

    fn satisfied_by(&self, reading: &TransportReading) -> bool {
        let state_ok = self.state.is_none_or(|state| reading.state == state);
        // ⚠ 位置只在**停住**的读数上钉得住：播放中时钟每量子都在推进，
        // `SeekTicks(t)` 落地之后位置立刻越过 `t` —— 那时"位置 == t"会永远不成立。
        // 播放中丢掉的定位由"写进环几条"兜住（`written < requested` ⇒ 不确认）。
        let position_ok = self.position_ticks.is_none_or(|tick| {
            reading.state != TransportState::Playing && reading.position_ticks == tick
        });
        state_ok && position_ok
    }

    /// 把镜面真实读数投影成“命令已生效”的乐观读数（只改可观察的状态/位置）。
    ///
    /// ⚠ 保留原读数的计数器与帧位置：这里**不是**伪造引擎事实，只是界面在命令
    /// 送达前的临时显示；心跳要么用真实镜面替换它，要么在 1 s 后回弹并告警。
    fn optimistic_reading(self, actual: TransportReading) -> TransportReading {
        let state = self.state.unwrap_or(actual.state);
        let position = if state == TransportState::Playing {
            actual.position_ticks
        } else {
            self.position_ticks.unwrap_or(actual.position_ticks)
        };
        TransportReading {
            state,
            position_ticks: position,
            ..actual
        }
    }
}

/// **GUI 走带派发的待确认槽**（L-01 / T-FIX-2012208）。
///
/// 与 `pending_transport_expectation` 区分：后者是“环满没写进去的尾巴”的补写期望，
/// 本结构是“已经写进环、但设备回调还没做出后置条件”的 GUI 乐观态。二者可以同时
/// 存在（先环满、补写后再等回调），但确认判定互不影响。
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
///
/// 与 [`SceneLaunchDisposition`] 同一张表：控制驱动直接调
/// `EngineRuntime::set_band_solo`，设备腿走既有的事件环 `EngineEvent::BandSolo`。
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
/// 宿主侧事实源）。
///
/// 界面那三个属性只是**镜面**：它们本身不进引擎。生产 60Hz 心跳每跳用
/// [`crate::host::current_loop_plan`] 现读界面、调 [`EngineHost::set_loop_plan`] 写到这里，
/// 再由 [`EngineHost::enforce_loop`] 在播放越过 `end_tick` 时发**真的** `SeekTicks`
/// 回卷到起点 —— 即"循环开关与范围有真实命令通路"，⛔ 不是只有界面状态。
///
/// 合法性口径与 [`crate::host::loop_range_is_valid`] 同一把尺子：`end > start` 才算
/// 有区间；`end == start`（零长）与 `end < start`（脏值）都当**没开**，保持旧的
/// "到工程结尾自动停"行为，⛔ 不画一个假的循环。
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
    ///
    /// 纯函数；判据直接调它，⛔ 不需要窗口。
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.enabled && self.end_tick > self.start_tick
    }
}

/// 设备腿的**后台端点探针**：把 `OutputStreamHandle::poll_endpoint` 从 UI 心跳线程
/// 搬到专用看护线程。UI 侧只读最近一次判决（`try_read`，永不等待设备枚举）。
///
/// 生命周期跟 `EngineHost` 的 `device_health` 字段绑定：`close_device`/宿主 drop 置
/// `stop`，线程在下一次醒来时退出。线程可能仍在 `poll_endpoint` 里等后端回执，
/// 但这里不 join ⇒ 关设备绝不阻塞 UI。
struct DeviceHealthWatch {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    latest: std::sync::Arc<std::sync::RwLock<Option<EndpointHealth>>>,
}

impl DeviceHealthWatch {
    /// 起线程并**立即在后台种第一帧**：`open_device_on` 本身一次设备枚举都不做，
    /// 第一跳 `watch_device` 读到 `Unknown` 也不会重建（Unknown 要连续 3 拍才行动，
    /// 后台线程在这之前已把真实判决写进来）。
    fn start(probe: EndpointProbe) -> Self {
        Self::start_with(move || probe.poll_endpoint())
    }

    /// `start` 的注入版：`poll` 是后台线程唯一会阻塞的动作。判据用它模拟
    /// "设备枚举 300 ms"，验证 UI 侧 `read()` 不被拖住。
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
                    // 1 Hz 与 `DEVICE_WATCH_PERIOD` 同拍；按 100 ms 片睡，drop 置位后
                    // 最多 100 ms 退出（关设备不 join，不阻塞 UI）。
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
    /// ⛔ 不在 UI 线程等 `RwLock`，更不在这里调 `poll_endpoint`。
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
///
/// 字段全部私有 + 只有 [`EngineHost::reload`] 能换掉它们 —— "换引擎"这条路径只有一条，
/// 不存在"改了快照但没换队列"这类半更新的形态。
#[derive(Default)]
pub struct EngineHost {
    generation: u64,
    /// ⭐ T-FIX-2005304：已激活的 CLAP 效果器（增量发布复用同一实例，不重新装载）。
    clap_live: Option<(
        String,
        std::sync::Arc<yeban_engine::external::ExternalEffectSlot>,
    )>,
    /// ⭐ T-FIX-2012319：已激活的 VST3 效果器（增量发布复用同一子进程）。
    vst3_live: Option<crate::vst3_live::LiveVst3>,
    /// VST3 故障上一次已投递的状态（避免每跳重复弹同一条）。
    vst3_notice_seen: crate::vst3_live::Vst3LiveStatus,
    /// **快照版本号**（`EngineSnapshot::revision` 的唯一来源）：每次
    /// [`EngineHost::reload`] 或 [`EngineHost::publish_project`] `+1`。
    ///
    /// 它与 `generation`（换代计数）**不是**同一个量：增量发布不换代，因此版本号会比
    /// 代数跑得快。既有判据只约束"连续两次 `reload` 的 `revision` 是 1、2"，在没有发布的
    /// 情况下两者逐步相等。
    snapshot_revision: u64,
    slot: Option<std::sync::Arc<SnapshotSlot>>,
    /// ⭐ **装箱**：`EngineHost` **按值**活在调用者栈上（`ProductionLoop::start` 里先建它、
    /// 再搬进 `Rc<RefCell<..>>`），按值持有 `EngineRuntime` 会让 `size_of::<EngineHost>()`
    /// 跟着 `180144 B` 走 ⇒ GUI 链每一层都多背一份（台账 R725 逐帧实测）。
    runtime: Option<Box<EngineRuntime>>,
    retire: Option<RetireQueue>,
    /// ⭐ **最近一次非空排空发生的引擎量子**（T-FIX-2007163 返工）。
    ///
    /// 量子以 [`EngineStats::quanta`]（音频时钟）为准。`reload` /
    /// `open_device_on` 换代时重置为 `None`（新一代的引擎统计从 0 起，前驱不得
    /// 跨代沿用）；心跳在非空排空的那一跳把它记成当时的量子。
    last_retire_drain_quanta: Option<u64>,
    /// ⭐ **宿主侧累计已排空的旧快照条数**（T-FIX-2007163 返工）。
    ///
    /// 心跳（[`EngineHost::heartbeat`]）与 [`EngineHost::drain_retired`]
    ///（`pump` / `reload` 尾巴）**共用同一条计数**：两条路排的都是同一条
    /// `RetireQueue`，只数心跳那一条会把 `pump` 的合法排空误判成"对账不一致"。
    /// 换代时与 `last_retire_drain_quanta` 一起清零（新一代的
    /// `EngineStats::retire_drained` 也是从 0 起）。静止点上拿它与
    /// `EngineStats::retire_drained` 对账，见 [`RetireReconciliation`]。
    retire_drained_observed: u64,
    /// ⭐ **A/B 盲听的分支句柄**（T-FIX-259，`[ARCH-RT-005]`）：
    /// [`crate::audition::project_branch`] 产物里的槽数组 + 提案快照句柄。
    ///
    /// ## 生命周期（为什么它住在这里）
    ///
    /// `attach_audition_branch` 的契约是「**只在音频线程启动前**」；控制驱动形态
    /// （`self.runtime` 在手）没有音频线程，attach 在任何控制时刻都安全；设备腿
    /// 形态（`open_device` 之后 `self.runtime` 是 `None`）拿不到 `&mut runtime`
    /// ⇒ 盲听如实不可用（[`EngineHostOutcome::Unavailable`]）。
    ///
    /// * `attach` **每代至多一次**：`self.audition_branch` 记住挂上的那份槽数组；
    ///   之后换提案走 `SnapshotSlot::publish` + 换句柄，⛔ 不重复 attach
    ///   （attach 会覆盖引擎手里那份分支，旧 `RetireProducer` 会被丢，契约没有背书这一步）。
    /// * `reload` / `open_device` 换代 / 交出运行时时必须清空（旧分支跟着旧运行时走）。
    /// * 引擎侧 `end_audition` 只关 `audition_active` 不拆分支 ⇒ 「结束再开始」
    ///   复用同一分支，换提案才 publish。
    audition_branch: Option<AuditionBranch>,
    /// ⭐ 逐格激发用的**最近一版完整工程**（`reload` / `publish_project` 的唯一写者）。
    /// 片段激发要按目标摆放过滤工程，而宿主回调不必再拿一份 `Rc<工程>`；这里存的是
    /// 已经发布到引擎的那一版，⛔ 不是 UI 线程的第二份事实源。
    last_project: Option<YebanProjectV1>,
    /// 最近一次逐格激发的过滤投影探针（`None` ＝ 还没成功过滤过）。
    last_clip_launch_probe: Option<ClipLaunchProbe>,
    /// 最近一次发布所依据的工程标记（[`EngineHost::should_publish`] 的比较基准）。
    ///
    /// `None` = 还没有发布过（或刚 `reload` 过 ⇒ 由调用方用
    /// [`EngineHost::mark_applied`] 记下"当前快照已经反映哪个标记"）。
    last_mark: Option<EditMark>,
    /// UI → 引擎的**唯一**命令生产端（既有无锁 SPSC）。
    ///
    /// 它是 `Option` 只因为 `EngineHost::default()` 必须先存在（还没有引擎时没有通道）；
    /// 一旦 [`EngineHost::reload`] 成功，它就一定在（"有引擎必有通道"）。
    events: Option<EventSender>,
    /// RT → UI 的走带读数镜面（与 `EngineRuntime` 里那一份是**同一个** `Arc`）。
    transport_mirror: Option<std::sync::Arc<TransportMirror>>,
    /// ⭐ **控制室监听开关（T-FIX-190）**：DIM / MONO / SIDE 的跨线程共享态
    /// （与 `EngineRuntime` 里那一份是**同一个** `Arc`，在 `fresh_runtime` 里
    /// 克隆出来、**在运行时被 move 走之前**，与 `transport_mirror` 同一条镜面纪律）。
    ///
    /// 方向与走带镜面**相反**：这里是 UI → 引擎（控制线程写、实时线程读）。
    /// 设备腿（`open_device` 成功）之后 `runtime` 是 `None` ⇒ 开关只能走这份
    /// `Arc`（原子，⛔ 不需要 `&mut EngineRuntime`）。
    /// `reload` / `open_device` 换代时把旧值拷进新运行时的那一份（见
    /// [`Self::sync_monitor_controls`]），⛔ 不静默归零。
    monitor_controls: std::sync::Arc<MonitorControls>,
    /// ⭐ **输入监听开关（T-FIX-2005372）**：开／武装／增益／设备丢失的跨线程共享态
    /// （与 `EngineRuntime` 里那一份是**同一个** `Arc`，与 [`Self::monitor_controls`]
    /// 同一条镜面纪律：`reload` / `open_device` 换代时把旧值拷进新运行时的那一份，
    /// 见 [`Self::sync_input_monitor_controls`]，⛔ 不静默归零）。
    ///
    /// 方向是 UI → 引擎（控制线程写、实时线程读）。设备腿（`open_device` 成功）之后
    /// `runtime` 是 `None` ⇒ 开关只能走这份 `Arc`（原子，⛔ 不需要 `&mut EngineRuntime`）。
    /// 默认全关 ⇒ 未开启时与“没有这个字段”**逐位相同**。
    ///
    /// ⚠ 本字段只镜像**开关**：监听抽头的生产端／接收端由
    /// [`Self::input_monitor_tap`]（T-FIX-2005449，接在下面）交接 ——
    /// `record_device` 每次打开／重建输入流时新建生产端／接收端对，
    /// 生产端进捕获闭包、接收端经交接面送进运行时（T-FIX-2005372 的已知缺口，
    /// 本单按管理侧裁决的"第二条 owned receiver 交接通道"机制接上）。
    input_monitor_controls: std::sync::Arc<InputMonitorControls>,
    /// ⭐ **输入监听交接的抽头**（T-FIX-2005449）：录制端生产者跨流开关的交接点。
    ///
    /// 宿主在 [`EngineHost::new`] 里建好（连同交接通道的生产端），经
    /// [`EngineHost::input_monitor_tap`] 交给录音接线（`host.rs` 的默认接线）；
    /// `None` = 经 `Default` 直接构造的宿主（判据用）⇒ 录音接线走旧工厂，
    /// 行为与修前逐位相同。抽头里的开关 Arc 由
    /// [`Self::sync_input_monitor_controls`] 在换代时跟进（⛔ 不许留旧 Arc）。
    input_monitor_tap: Option<std::sync::Arc<InputMonitorTap>>,
    /// ⭐ **输入监听交接的运行侧**（T-FIX-2005449）：交接环的消费端。
    ///
    /// 在 [`EngineHost::carry_input_monitor_handover`] 里装进每一代新运行时；
    /// 换代时从旧运行时取回（连同暂存的新／旧接收端）再装进新运行时。
    /// `None` = 还没建过交接面（`Default` 直接构造的宿主）。
    input_monitor_handover_consumer: Option<InputMonitorHandoverConsumer>,
    /// ⭐ **输入监听退役的生产端**（T-FIX-2005449）：与交接消费端成对出现
    /// （⛔ 不拆开），在 [`EngineHost::carry_input_monitor_handover`] 里
    /// 一起装进每一代新运行时；旧接收端经它回退役环。
    input_monitor_retire_producer: Option<InputMonitorRetireProducer>,
    /// ⭐ **输入监听退役的队列**（T-FIX-2005449）：宿主在 [`EngineHost::heartbeat`]
    /// 里每跳排空（60 Hz）—— 旧接收端在**控制线程**上释放，⛔ 不在音频线程上。
    input_monitor_retire_queue: Option<InputMonitorRetireQueue>,
    /// ⭐ **MIDI CC 会话表（T-FIX-2003135）**：设备/运行时换代的交接镜面。
    ///
    /// CC 是挥发性会话态（⛔ 不进快照），但**换代不静默归零**：宿主在这里记住
    /// 已经真的写进事件环的 CC 值；`reload` / `open_device_on` 造好新运行时后、在
    /// 它被 move 走之前用 [`EngineRuntime::restore_control_change`] 恢复。外部控制器
    /// 只在参数变化时发 CC，不补发时音量 / 声相不会跳回默认。
    /// ⚠ 只记**写进环**（`publish` 成功前缀）的条目 —— 环满丢掉的条目不进镜面。
    control_change: ControlChangeState,
    /// ⭐ **频段独奏的 desired 值**（Songmap follow-ons (a)；T-FIX-2003136）：
    /// 与 [`Self::monitor_controls`] 同一条交接纪律，方向同样是 UI → 引擎。
    ///
    /// `set_band_solo` 只有在请求**真的送达**（`Direct` / `QueuedToDevice`）时才更新
    /// 这里；`NoEngine` / `EventQueueFull` 不假装成功。`reload` 与 `open_device_on`
    /// 造好新运行时后把这里重新 apply，避免"滤波器回到未激活、UI 仍显示独奏"。
    desired_band_solo: Option<u8>,
    /// ⭐ **stage 25**：`EngineStats` 的跨线程只读镜像（与运行时里那一份是**同一个**
    /// `Arc`，在 `fresh_runtime` 里克隆出来、**在运行时被 move 走之前**）。
    ///
    /// 为什么必须留着它：设备腿（`open_device` 成功）之后 `runtime` 是 `None`
    /// ⇒ 旧实现下 [`Self::engine_stats`] 恒为 `None`，控制面（界面 / 诊断包 / MCP）
    /// **看不到**引擎健康读数。本字段就是"不发明第二份统计来源"的那条搬运。
    stats_mirror: Option<std::sync::Arc<EngineStatsMirror>>,
    /// **R55 自动化下发的读数**：累计写进 SPSC 的 `SetParam` 条数。
    automation_published: u64,
    /// **R55 自动化下发的读数**：因"装不下"（SPSC 满 / 批次上限）而没有写进去的条数。
    ///
    /// ⛔ 不许静默丢：没有写进去的值会在**下一跳**重算并重发（采样是幂等的：同一个
    /// `position_ticks` 给出同一批值），同时这里逐条计数 —— 控制面能看出"最近有没有丢"。
    automation_dropped: u64,
    /// **R55 去重缓存**：最近一次**真的写进 SPSC** 的 `(参数地址, 值)`。
    ///
    /// 60 Hz 心跳每跳都重采自动化（[`Self::publish_automation`]），而采样是位置的
    /// 纯函数 ⇒ 停住时每一跳给出的都是同一批值。原样重发会把 256 条的环在约 1 s 内
    /// 灌满，之后 `send_transport` 的走带命令一条都写不进去（`publish` 返回 0，而
    /// 调用方不检查），控制面驱动（无声卡）下走带**永久**失灵（实测：两次点击
    /// `written=0`，`rt_applied` 每泵 +128 条陈旧 `SetParam`）。因此只发与上次
    /// 成功写入不同的值；写失败（环满）的条目不进缓存，下一跳重发（与
    /// `automation_dropped`"下一跳重算并重发"同一口径）。新运行时（`reload` /
    /// `open_device`）与新工程缓存（`Some(project)`）都要清掉它，否则新
    /// `ParamTable`（默认值）永远等不到第一批值。
    automation_last_values: Vec<(ParamAddress, f32)>,
    /// ⭐ **T-FIX-2005315**：当前循环计划（[`LoopPlan`]）。界面每跳经
    /// [`EngineHost::set_loop_plan`] 同步到这里；[`EngineHost::enforce_loop`] 以它为唯一判据。
    loop_plan: LoopPlan,
    /// 回卷去重：上一次**已经发过**回卷命令时的位置（`position_ticks`）。
    ///
    /// 命令从队列到实时侧生效要跨一个量子边界（控制驱动档还要等下一跳 `pump`）⇒
    /// 期间心跳读到的位置仍是旧值。没有这个门就会每一跳都补发一条 `SeekTicks`
    /// （环被灌满 ⇒ 走带失灵，与 `automation_last_values` 同一类事故）。位置一旦
    /// 落到 `end_tick` 之下（命令生效了）就清空，下一次越界再卷。
    loop_wrap_from: Option<u64>,
    /// **墙钟泵送锚点**：控制面模式（无音频设备）下上一次泵送的墙钟时点。
    ///
    /// 生产 16 ms 定时器（`src/main.rs` 的心跳闭包）每跳调
    /// [`Self::pump_wall_clock`]；锚点立在"播放中"的第一跳。停住 / 无引擎 /
    /// 设备腿时清掉 ⇒ 暂停期间不欠量，恢复播放不补泵（门在
    /// [`Self::pump_wall_clock_for`]）。
    wall_clock_pump_last: Option<std::time::Instant>,
    /// **墙钟泵送余帧**：不足一个量子的零头帧数（漂移校正的进位）。
    ///
    /// 每跳 `余帧 += 经过秒数 × 采样率`，够一个量子（128 帧）就泵、余帧减掉已泵
    /// 的帧数 ⇒ 长期平均速率与墙钟一致（⛔ 不许固定每跳泵 N 个而越走越偏）。
    wall_clock_pump_debt_frames: f64,
    /// **`#259` 的读数**：最近一跳"**实时引擎不执行**"的自动化泳道（gauge，不是累计）。
    ///
    /// 由 [`unapplied_automation_lanes`] 在 [`Self::publish_automation`] 的每一跳重采；
    /// 读口见 [`Self::automation_unapplied`] / [`Self::automation_unapplied_breakdown`]。
    automation_unapplied: UnappliedAutomationLanes,
    /// **最近一份工程**（R68 修的缓存）：自动化采样在"标记没变"的那些跳也要进行。
    ///
    /// 生产路径（`src/main.rs` 的 16 ms 定时器）只在**标记变了**的那一跳才
    /// `try_project()`（那一跳的成本契约是"没改就不克隆工程"），其余各跳传给
    /// [`Self::publish_automation`] 的是 `None`。因此采样不能挂在入参上 ——
    /// 否则自动化**只在工程改动的那一跳生效**（静默丢失）。这里保留最近一份克隆，
    /// 克隆次数与既有成本契约**完全相同**（还是只在那一跳）。
    automation_project: Option<YebanProjectV1>,
    /// **设备腿**：已经交给真实声卡的那条流（[`EngineHost::open_device`]）。
    ///
    /// `Some` ⇒ `runtime` 是 `None`（`EngineRuntime` 已经 **move 进** cpal 的回调闭包，
    /// 它必须在**音频线程**上活着）；同一时刻只有一种驱动形态，见模块文档。
    /// 丢掉这个句柄 = cpal 的 `Drop` 停流 ⇒ 引擎回到"没有运行时"的形态。
    device: Option<OutputStreamHandle>,
    /// 设备腿的端点看护线程（`Some` 只在 `device` 也 `Some` 时成立）。
    /// UI 的 `device_health` 只读它的最近判决，⛔ 不再在 60 Hz 心跳里等设备枚举。
    device_health: Option<DeviceHealthWatch>,
    /// 走带动作日志（控制线程私有；判据的注入点，见 [`TransportActionRecord`]）。
    journal: Vec<TransportActionRecord>,
    /// ⭐ `T-FIX-271`：上一次 [`EngineHost::send_transport`] 批次的**如实落点**
    /// （写进环几条 / 后置条件是否成立）。⛔ 不是计数器：旧事件的 `commands_applied`
    /// 推过目标也不构成"本批已生效"。
    last_transport_dispatch: TransportDispatch,
    /// ⭐ L-01：GUI 走带派发的**非阻塞待确认槽**（已经写进环、等设备镜面做后置条件）。
    /// `None` = 没有待确认的 GUI 命令；写者只有非阻塞派发/心跳确认。
    pending_expectation: Option<PendingTransportExpectation>,
    /// ⭐ `T-FIX-240`：环满时**没能写进事件环**的走带事件（命令原文，⛔ 不是索引）。
    ///
    /// 写者只有 [`EngineHost::dispatch_transport`]（环满时入队），读者只有
    /// [`EngineHost::flush_pending_transport`]（`pump` / `heartbeat` 里补写）。
    /// 它存在的原因：`publish` 只能写前缀，满环时尾巴被丢 ⇒ "按了 Play 却没播"
    /// 若只报 dropped 而不补写，用户就得再按一次。这里把尾巴留下，等下一次
    /// 量子/心跳腾出空间后补写，后置条件仍由 [`TransportExpectation`] 判。
    ///
    /// 上限 [`PENDING_TRANSPORT_CAP`]：超过的部分才真正算丢（计数在
    /// `transport_dropped_total`），⛔ 不让一批命令无限期占着控制线程内存。
    pending_transport: Vec<EngineEvent>,
    /// pending 队列要满足的后置条件（`None` = 队列空）。
    pending_transport_expectation: Option<TransportExpectation>,
    /// pending 队列的**补写期限**：过了这一刻还没补写完 ⇒ 记为真丢并清空。
    pending_transport_deadline: Option<std::time::Instant>,
    /// ⭐ `T-FIX-240`：被彻底丢掉的走带命令**累计条数**（pending 超时 / 超上限）。
    /// 判据与界面回执读它；`0` = 至今没真丢过。
    transport_dropped_total: u64,
    /// ⭐ ⭐ **路径 ⇒ 已摊平 SFZ 的控制侧缓存**（任务单 `#80`）。
    ///
    /// 为什么住在这里（⛔ 不是全局）：生命周期就是"这一代宿主"、写者只有 `reload` /
    /// `publish_project` 两条（都是 `&mut self` ⇒ 不需要 `Mutex`）、判据可隔离。
    /// 完整的设计与三条失效条件见 [`crate::sfz_cache`] 的模块文档。
    sfz_cache: SfzPlanCache,
    /// ⭐ ⭐ **工程文件所在目录**（任务单 `#168`）：相对 SFZ 路径的**第一个**候选根。
    ///
    /// 为什么住在这里（⛔ 不放进 `EngineSnapshot`）：快照是**实时侧**读的不可变投影，
    /// 而"工程从哪个文件打开"是**控制侧**的装配知识（引擎册 `#78` 的快照只带路径字符串）。
    /// 装配方在**打开工程 / 另存为**时经 [`Self::set_project_dir`] 写下它；`reload` /
    /// `publish_project` 用它调 [`crate::sfz_load::resolve_sampler_path`]。
    ///
    /// `None` = 工程不是从文件打开的（内置样本 / 判据装配）⇒ 解析从**仓库根**开始，
    /// 与 `#164`／`#165` 的旧口径一致。
    project_dir: Option<PathBuf>,
    /// ⭐ **当前工程文件路径**（T-FIX-422）：真实磁盘落点（`None` = 未保存工程）。
    ///
    /// `project_dir` 只够相对 SFZ 解析；导出护栏（`guard_output_path`）还必须知道
    /// **真实工程文件名**（例如 `Song.yeban`，⛔ 不是合成名 `project.yeban`）。
    /// 装配方在打开 / 另存为时和 `project_dir` 一起写下；点击导出时现读。
    project_path: Option<PathBuf>,
    /// ⭐ ⭐ **音频片段字节的只读来源**（任务单 `#136`）：`AssetHash ⇒ 会话 CAS 池里的字节`。
    ///
    /// 为什么住在这里：`reload` / `publish_project` 只拿得到 `&YebanProjectV1`，而 **PCM
    /// 不在工程模型里**（模型只有 `AssetHash`）⇒ 字节必须由装配方交进来。产品把它接成
    /// 会话池（`UndoPort::asset_bytes`，⛔ 不复制第二份事实源）；判据接自己的夹具表。
    ///
    /// ⚠ 只在**控制线程**、且**缓存未命中**时被调用（读字节/解码都允许分配）。
    audio_asset_source: Option<AudioAssetSource>,
    /// ⭐ **按 `AssetHash` 键控的解码缓存**（任务单 `#136`）：PCM 不在工程模型里 ⇒ 每个
    /// 修订都要重新注入 ⇒ 没有它就会每修订重解码。失效/上限见 [`crate::audio_inject`]。
    audio_cache: AudioPcmCache,
    /// ⭐ **最近一次注入的读数**（注入几个素材 / 每个的 `frames` / 跳过原因）。
    audio_report: AudioClipReport,
    /// ⭐ **最近一次冻结烘焙的读数**（T-FIX-2005088，冻结 S2）。
    frozen_bake_report: FrozenBakeReport,
    /// ⭐ **冻结烘焙缓存**（T-FIX-2005088）：轨 ⇒（工程字节摘要，烘焙 PCM）。
    ///
    /// 冻结轨内容不可编辑（模型层守卫），烘焙输入 = 整份工程 ⇒ 同一份工程
    /// 字节必得同一份烘焙（`render::build` 确定性）⇒ 命中时直接复用，不重渲
    /// （否则每次心跳发布都会为每条冻结轨做两次全量离线渲染）。键的算法见
    /// [`crate::freeze_bake::bake_cache_key`]。只在 `in-process-mcp` 下存在
    /// （没有烘焙器就没有缓存可写）。
    #[cfg(feature = "in-process-mcp")]
    frozen_bake_cache: BTreeMap<EntityId, (String, FrozenAudio)>,
    /// ⭐ ⭐ **发布装载的后台线程**（CODE_AUDIT_REPORT P0-7）：`publish_project`
    /// 缓存未命中的 SFZ 摊平 / 音频解码派给它，本跳延后、下一跳收结果。
    ///
    /// 为什么住在这里（与 `sfz_cache` 同一条所有权裁决）：生命周期＝这一代
    /// 宿主、写者只有控制线程（`&mut self`）、判据可隔离。线程懒启动；
    /// 设计见 [`crate::arm_worker`] 的模块文档。
    arm_worker: ArmWorker,
    /// ⭐ **SFZ 后台解码的失败记录**（P0-7）：`(轨, 缓存键, 采样率位型) ⇒ 错误`。
    ///
    /// 后台解码失败后，后续每一跳发布都从这里**直接**以 `EngineHostError::Sfz`
    /// 响亮失败（⛔ 不重复解码、不静默回退到复音合成器），与同步路径"文件坏了
    /// 就每跳报错"的语义一致。`reload` 开始时清掉（显式重建 = 重新给机会）；
    /// 条目离开待摊平集合时由发布预检顺手裁掉。
    sfz_arm_failures: BTreeMap<(EntityId, String, u32), SfzLoadError>,
    /// ⭐ **音频后台解码的已就绪结果**（P0-7）：`(素材, 目标率) ⇒ 结果`。
    ///
    /// 发布预检回收 worker 结果后暂存于此，注入时由
    /// `AudioPcmCache::lookup_or_outcome` 按 (哈希, 目标率) 取走入缓存；
    /// 不再被工程引用 / 目标率已变的条目由预检裁掉（⛔ 只涨不落不许）。
    audio_arm_outcomes: AudioOutcomeMap,
    /// **诊断静默**：`true` 时不写 stdout/stderr（TUI 等独占终端的消费者接管后必须置位）。
    quiet_diagnostics: bool,
}

/// 手写 `Debug`：`EngineRuntime` / `SnapshotSlot` 刻意没有 `Debug`（它们持有裸指针与
/// 互斥量，打印它们只会误导），因此这里只报告"第几代、活没活着"。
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
/// ⛔ 不解析字符串、不猜语义）。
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

impl EngineHost {
    /// 还没有引擎的宿主。
    #[must_use]
    pub fn new() -> Self {
        let mut host = Self::default();
        // ⭐ T-FIX-2005449：建输入监听交接面（控制面投递新 `RecordReceiver` 的无锁通道
        // ＋ 运行侧交回旧接收端的退役通道）。生产端进抽头，消费端／退役生产端／
        // 退役队列由宿主持有、在换代时装进每一代运行时。抽头拿的必须是宿主当时
        // 那份开关 Arc（⛔ 不是另建一份 —— 开关写入只认宿主那一份；换代时由
        // `sync_input_monitor_controls` 跟进新 Arc）。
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
    ///
    /// **两种驱动形态都算"活着"**：控制驱动（`runtime` 在手里）与设备腿
    /// （`runtime` 在 cpal 回调线程上，见 [`EngineHost::open_device`]）。
    #[must_use]
    pub const fn has_engine(&self) -> bool {
        self.runtime.is_some() || self.device.is_some()
    }

    /// ⭐ **写下工程文件所在目录**（任务单 `#168`）：相对 SFZ 路径的第一个候选根。
    ///
    /// 装配方在**打开工程**（`--open` / 运行期打开）之后、下一次 `reload` 之前调用。
    /// 传相对目录时按**进程 cwd** 先转绝对（`std::path::absolute`）—— 否则"之后改 cwd"
    /// 会把同一个工程目录解释成另一个目录。
    ///
    /// `None` = 工程不是从文件打开的 ⇒ 解析从仓库根开始（`#164`／`#165` 的旧口径）。
    pub fn set_project_dir(&mut self, project_dir: Option<PathBuf>) {
        self.project_dir =
            project_dir.map(|dir| std::path::absolute(&dir).unwrap_or_else(|_| dir.clone()));
    }

    /// ⭐ **写下当前工程文件的真实磁盘路径**（T-FIX-422）。
    ///
    /// 与 [`Self::set_project_dir`] 的分工：目录只服务 SFZ 解析；导出护栏还要区分
    /// 「输出路径是不是工程文件本身 / 工程锁文件」，因此必须有真实文件名。
    /// 传 `None` = 新建未保存 / 内置样本：目录与文件路径一起清掉，避免上一次工程的
    /// 真实文件名残留到下一个会话。
    pub fn set_project_path(&mut self, project_path: Option<PathBuf>) {
        let path =
            project_path.map(|path| std::path::absolute(&path).unwrap_or_else(|_| path.clone()));
        self.project_dir = path
            .as_ref()
            .and_then(|path| path.parent().map(std::path::Path::to_path_buf));
        self.project_path = path;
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
    ///
    /// 两个数都来自协商结果（[`DeviceOpening::source_rate`] / [`DeviceOpening::sample_rate`]
    /// 的同一个来源 `NegotiatedConfig`），⛔ 不从工程推算：设备行报告"工程 → 设备"
    /// 的前提是这两个数**真的**是引擎此刻跑的那对值。
    #[must_use]
    pub fn device_rates(&self) -> Option<(u32, u32)> {
        self.device.as_ref().map(|handle| {
            let negotiated = *handle.negotiated();
            (negotiated.source_rate, negotiated.sample_rate)
        })
    }

    /// 设备腿的**后端错误计数**（cpal 错误回调只做一次原子自增 [红线 7]；
    /// 没有设备腿 ⇒ `None`）。它由 `OutputStreamHandle::backend_errors()` 直读。
    #[must_use]
    pub fn device_backend_errors(&self) -> Option<u64> {
        self.device.as_ref().map(OutputStreamHandle::backend_errors)
    }

    /// 设备腿的**完整协商结果**（T-FIX-71，「设置 → 音频」面板的状态行读它：
    /// 实际采样率/通道数/缓冲模式都出自这一份，⛔ 不从工程或枚举另拼）；
    /// 没有设备腿 ⇒ `None`。
    #[must_use]
    pub fn device_negotiated(&self) -> Option<yeban_engine::device::NegotiatedConfig> {
        self.device.as_ref().map(|handle| *handle.negotiated())
    }

    /// 关掉设备腿（停流并丢掉那一代运行时）。返回"之前是否活跃"。
    ///
    /// 调用点：① [`EngineHost::reload`] 的开头（换代必然换驱动形态，同一时刻只允许
    /// 一个驱动）；② 窗口关闭时宿主整体 `Drop`（`OutputStreamHandle` 的 `Drop` 停流）。
    pub fn close_device(&mut self) -> bool {
        // 先停看护（drop 只置位，不 join）：后台线程下一次醒来就退出。
        self.device_health = None;
        self.device.take().is_some()
    }

    /// 设备腿的**端点健康**（T-FIX-225 / `ISS-MWTUUMJU-8BB641`）。
    ///
    /// `None` = 还没有设备腿（控制驱动形态）—— 那种形态没有端点可谈，调用方
    /// 不该据此做任何事。有设备腿 ⇒ 读 [`DeviceHealthWatch`] 的最近判决：
    /// 流自报失效 / 系统默认端点换了 / 点名设备不在场，三者任一都会让本函数返回
    /// `needs_rebuild() == true` 的值。
    ///
    /// ⚠ **绝不阻塞 UI**：真正的设备枚举由 `yeban-device-health` 线程按 1 Hz 调
    /// [`OutputStreamHandle::poll_endpoint`]；本函数只 `try_read` 最近一帧，
    /// worker 恰好在写 ⇒ 返回 `Unknown`（⛔ 不等锁、⛔ 不在 60 Hz 心跳里枚举）。
    #[must_use]
    pub fn device_health(&self) -> Option<EndpointHealth> {
        let Some(watch) = self.device_health.as_ref() else {
            // 兼容直接塞 `device` 的判据夹具 / 旧构造：仍能读到真实端点，但这条路径
            // 不在产品心跳上（产品在 `open_device_on` 里一定建 watch）。
            return self.device.as_ref().map(OutputStreamHandle::poll_endpoint);
        };
        Some(watch.read().unwrap_or(EndpointHealth::Unknown))
    }

    /// ⭐ ⭐ **把快照里的待摊平表 arm 成摊平表**（任务单 `#80`：`#79` 登记的
    /// "实时／GUI 播放未接线"那半边）。
    ///
    /// ## 它补的是哪一跳
    ///
    /// `#78` 让 `TrackV3.sampler` 在快照里只留一个**路径**（`PendingSfz`，引擎⛔ 不读盘）；
    /// `#79` 把"路径 ⇒ 摊平表"的六步接到了**导出／录音**的构造期。实时／GUI 那条路走的是
    /// [`EngineHost::reload`] 与 [`EngineHost::publish_project`] —— 本函数就是那两处的**同一个**
    /// 注入点（⛔ 不新建第三条引擎入口、⛔ 不另写一份解码）。
    ///
    /// ## 三步（每一步都复用 `#79` 的既有形状）
    ///
    /// ```text
    /// ① 待摊平项 ← EngineSnapshot::sfz_pending()          // 键升序 ⇒ 确定性 [MODEL-AST-003]
    /// ② 路径 ⇒ 摊平表 ← SfzPlanCache::get_or_prepare(…)    // ⭐ 本单的缓存；未命中才读盘
    ///        build = crate::sfz_load::decode_sfz_plan(path, engine_hz)   // #79 的同一条管线
    /// ③ 注入 ← crate::sfz_load::arm_pending_sfz(snapshot, hz, prebuilt, roots)  // #79 的同一条入口
    ///    （`roots` = 本宿主的 `project_dir` ⇒ 仓库根 ⇒ cwd，任务单 `#168`）
    /// ```
    ///
    /// ## 缓存（本单的核心设计点）
    ///
    /// 采样率取**快照自己的** `sample_rate()`（⛔ 不是界面/选项里的另一份声明）：
    /// 摊平表里的播放速率是相对**这个**采样率算的 ⇒ 它变了就必须重建（[`crate::sfz_cache`] ②）。
    ///
    /// ## 失败口径（⛔ 不静默）
    ///
    /// SFZ 文件读不到 / 文本非法 ⇒ [`EngineHostError::Sfz`] 原样透出；两个调用点都在
    /// "还没有动过任何状态"的位置调它 ⇒ **既有的一代引擎一位不动**。
    ///
    /// ## 红线 7（[MUST-GATE-001]）
    ///
    /// 读盘、解析、PCM 解码与 `SfzPlan` 的 clone **全部**在这里（控制线程）发生；
    /// 音频线程只读快照里已摊平的表。⛔ 本函数不在任何回调路径上。
    ///
    /// ⭐ P0-7 注：`publish_project` 走到本函数时，待摊平项必已全部命中缓存
    /// （预检把未命中的解码派去了后台线程并延后本跳）⇒ 发布路径上本函数的
    /// `build` 分支不再触发；`reload`（显式重建、不在心跳上）仍可在此同步解码。
    fn arm_pending_sfz_into_snapshot(
        &mut self,
        snapshot: EngineSnapshot,
    ) -> Result<EngineSnapshot, EngineHostError> {
        let engine_hz = snapshot.sample_rate() as f32;
        // ⭐ `#168`：相对路径的候选根（工程目录 ⇒ 仓库根 ⇒ cwd）。`project_dir` 先拷出来，
        //    否则下面 `self.sfz_cache` 的可变借用会与 `self.project_dir` 的不可变借用冲突。
        let project_dir = self.project_dir.clone();
        let roots = match project_dir.as_deref() {
            Some(dir) => crate::sfz_load::SfzRoots::under_project(dir),
            None => crate::sfz_load::SfzRoots::none(),
        };
        // ① 待摊平项（`BTreeMap` ⇒ 键升序；`Vec` 收集是因为 `with_sfz` 需要 `&mut self`）。
        //    阶段 2：八度覆盖随项收集（摊平必须按覆盖适配，见 `sfz_load` 阶段 2）。
        let pending: Vec<(EntityId, String, Option<i32>)> = snapshot
            .sfz_pending()
            .iter()
            .map(|(track, entry)| (*track, entry.path().to_owned(), entry.octave_override()))
            .collect();
        // ⭐ 缓存只保留"此刻还有 SFZ 绑定的轨"：sampler 被清回 `None` 的轨在这里回收条目
        //    （失效条件 ③；⛔ 不回收的话旧摊平表会只涨不落）。即使 `pending` 为空也要做。
        let live: BTreeSet<EntityId> = pending.iter().map(|(track, _, _)| *track).collect();
        self.sfz_cache.retain_tracks(&live);
        if pending.is_empty() {
            return Ok(snapshot);
        }
        // ② 路径 ⇒ 绝对路径（⭐ `#168` 的唯一解析）⇒ 摊平表（命中复用；未命中走 `#79` 管线）。
        //
        // ⚠ 缓存键用**解析后**的路径：同一条模型路径在不同 cwd/工程目录下可能指向不同文件，
        //    键必须是"真的读了哪一份"，否则失效条件 ① 会被一个稳定但错误的字符串骗过。
        let mut prebuilt: BTreeMap<EntityId, SfzPlan> = BTreeMap::new();
        for (track, path, octave_override) in pending {
            let resolved =
                crate::sfz_load::resolve_sampler_path(&path, roots).map_err(|error| {
                    crate::sfz_load::with_track_context(
                        SfzLoadError::Read(error.to_string()),
                        track,
                        None,
                    )
                })?;
            // ⭐ 阶段 2：缓存键必须含八度覆盖 —— 同一路径改了覆盖是**另一份摊平表**，
            //    只按路径命中会把旧移位的表喂给新绑定（分隔符用 \u{1f}，路径里不会出现）。
            let key = match octave_override {
                Some(shift) => {
                    format!(
                        "{}\u{1f}octave-override={shift}",
                        resolved.to_string_lossy()
                    )
                }
                None => resolved.to_string_lossy().into_owned(),
            };
            let plan = self
                .sfz_cache
                .get_or_prepare(track, &key, engine_hz, |_key, hz| {
                    crate::sfz_load::decode_sfz_plan_with_override(&resolved, hz, octave_override)
                        .map(|(plan, _report)| plan)
                        .map_err(|error| crate::sfz_load::with_track_context(error, track, None))
                })?;
            // ⭐ `#279`：`PreparedSample.pcm` 已是 `Arc<Vec<f32>>` ⇒ 注入的 `SfzPlan::clone`
            //    只复制**区域表/路径**（控制侧的小对象），PCM 用 `Arc::clone` 共享 —— 缓存与
            //    快照是**同一份**样本字节，⛔ 不再 memcpy PCM（`sfz-cache-needs-1` 记的那次
            //    PCM 拷贝不再发生；台账状态由集成者登记）。
            prebuilt.insert(track, (*plan).clone());
        }
        // ③ 复用 `#79` 的注入入口：它先注入 `prebuilt`（并**取代**待摊平项），再解码剩余
        //    待摊平项（这里已经没有剩余 —— 全部由缓存供给 ⇒ ⛔ 不会重复读盘）。
        let (snapshot, _reports) =
            crate::sfz_load::arm_pending_sfz(snapshot, engine_hz, prebuilt, roots)?;
        Ok(snapshot)
    }

    // -----------------------------------------------------------------------
    // 音频片段的 PCM 注入（任务单 `#136`）
    // -----------------------------------------------------------------------

    /// ⭐ **接上资产字节的只读来源**（`AssetHash ⇒ 会话 CAS 池里的字节`；控制线程）。
    ///
    /// 为什么需要它：`ClipContent::Audio` 在工程模型里**只有 `AssetHash`**（PCM 不在模型里）
    /// ⇒ [`Self::reload`] / [`Self::publish_project`] 拿不到字节。产品把会话池
    /// （`UndoPort::asset_bytes`）接进来；判据接自己的夹具表。⛔ 引擎侧一个字不改：
    /// 注入走既有的 `EngineSnapshot::with_audio_asset`（任务单 `#135`）。
    ///
    /// 来源只在**缓存未命中**时被调用；返回 `None` 表示"池里没有这份字节"，会进
    /// [`AudioClipReport::skipped`]（⛔ 不静默）。
    ///
    /// ⚠ 接上之后**已经存在的快照**不会自动补 PCM —— 下一次
    /// [`Self::reload`] / [`Self::publish_project`] 才注入（"每修订重注入"是契约，
    /// ⛔ 不是增量补丁）。
    pub fn set_audio_asset_source(&mut self, source: AudioAssetSource) {
        self.audio_asset_source = Some(source);
    }

    /// 是否接上了资产字节来源（没有 ⇒ 音频片段会被逐条记为"跳过"）。
    #[must_use]
    pub const fn has_audio_asset_source(&self) -> bool {
        self.audio_asset_source.is_some()
    }

    /// ⭐ **最近一次注入的读数**（任务单 `#136` 的判据入口）。
    ///
    /// 没有音频片段 / 还没注入过 ⇒ 一份空报告（`revision = 0`、两个列表都空）。
    #[must_use]
    pub const fn audio_clip_report(&self) -> &AudioClipReport {
        &self.audio_report
    }

    /// ⭐ **最近一次冻结烘焙的读数**（T-FIX-2005088 的判据入口）。
    ///
    /// 没有冻结轨 / 还没装载过 ⇒ 一份空报告（`revision = 0`、两个列表都空）。
    #[must_use]
    pub const fn frozen_bake_report(&self) -> &FrozenBakeReport {
        &self.frozen_bake_report
    }

    /// 打开/关闭诊断输出（默认关闭静默，保持既有 CLI 行为）。
    ///
    /// ⚠ TUI/GUI 这类**独占终端或窗口**的消费者：置 `true`，改由自己的日志行展示
    /// [`Self::audio_clip_report`]，否则 `eprintln!` 会直接撕碎整屏。
    pub fn set_quiet_diagnostics(&mut self, quiet: bool) {
        self.quiet_diagnostics = quiet;
    }

    /// 音频解码缓存的读数（`decodes` / `hits` / 回收与上限计数）。
    #[must_use]
    pub fn audio_cache_readings(&self) -> AudioCacheReadings {
        self.audio_cache.readings()
    }

    /// ⭐ ⭐ **第 1.3 步：枚举 `clip_pool` 的音频素材 ⇒ 注入快照**（任务单 `#136`／`#138`）。
    ///
    /// 口径（逐条与交付线一致）：
    ///
    /// 1. **枚举**：当前工程 `clip_pool` 里**所有** `ClipContent::Audio { asset, .. }` 的
    ///    `AssetHash`（`BTreeSet` ⇒ 键升序，确定性 [MODEL-AST-003]）；
    /// 2. **缓存失效**：先按这份集合调 [`AudioPcmCache::retain_live`] ⇒ 不再被引用的素材
    ///    在这一修订掉出缓存（快照自己持有的 `Arc` 由引擎退役队列回收）；
    /// 3. **取 PCM**：命中缓存 ⇒ `Arc` 克隆；未命中 ⇒ 向 [`AudioAssetSource`] 要字节 ⇒
    ///    **同一个** `crate::audio_clip::decode_asset_bytes`（`#134` 的解码器）⇒
    ///    **素材率 ≠ 快照率时**用唯一那份 `yeban_decode::resample_interleaved`（`#138`）
    ///    转到快照率（控制线程；输出帧数 = `ceil(原帧数 × 快照率 / 素材率)`）；
    /// 4. **注入**：`snapshot.with_audio_asset(&asset, pcm)`。传进去的 PCM **已经是快照率**
    ///    ⇒ 引擎的 `SampleRateMismatch` 不再触发；引擎仍保留那道拒绝（⛔ 不在 app 侧重写它）；
    /// 5. **报告**：每个素材的 `frames` / `channels` / `sample_rate`（注入后）＋
    ///    `source_sample_rate` / `source_frames` / `resampled`（重采样前），以及每个跳过的
    ///    **逐字原因**；非空时打到 stderr（`[yeban-app] …`）。
    ///
    /// ⚠ 这个方法**不返回 `Result`**：注入失败是"某一份素材不发声"，不是"整代引擎失败" ——
    /// 与投影失败（`reload` 必须返回 `Err`）是两种不同性质的事。⛔ 但失败一律**可见**。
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
        // 目标采样率 = 快照自己的率（`project.audio_config.sample_rate` 的投影，唯一来源）。
        let target_rate = snapshot.sample_rate();
        let mut report = AudioClipReport {
            revision: snapshot.revision(),
            ..AudioClipReport::default()
        };
        let mut snapshot = snapshot;
        for asset in &live {
            let attached_before = snapshot.audio_pcm_spans();
            // ⭐ P0-7：先吃后台解码结果（`publish_project` 预检回收的），没有
            //    再走同步 `lookup`（`reload` 路径与"字节拿不到"的情形）。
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
                    // ⚠ `with_audio_asset` 消费快照，而它唯一的 `Err`（采样率不符）必须
                    //    让**已经接上的素材**保留 ⇒ 在副本上调用、成功才替换。
                    //    代价 = 每份音频素材一次 `EngineSnapshot` 深拷贝（控制线程；音频素材
                    //    通常个位数，且只在"工程改了"的那一跳发生）—— 换来的是引擎仍是
                    //    **唯一**的采样率判据（⛔ 不在 app 侧重写采样率比较与错误文本）。
                    match snapshot.clone().with_audio_asset(asset, lookup.pcm) {
                        Ok(next) => {
                            let attached = next.audio_pcm_spans().saturating_sub(attached_before);
                            snapshot = next;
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
        report.cache = self.audio_cache.readings();
        if !report.is_empty() && !self.quiet_diagnostics {
            // ⛔ 不静默：一行摘要 ＋ 逐素材读数 ＋ 逐跳过原因（逐字文本）。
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

    // -----------------------------------------------------------------------
    // 冻结烘焙的 PCM 注入（T-FIX-2005088，冻结 S2）
    // -----------------------------------------------------------------------

    /// 烘焙渲染的工程路径（`render::build` 的 `project_path` 实参）。
    ///
    /// 已保存工程 ⇒ 真实路径；未保存（`None`）⇒ 以进程 cwd 为根的合成路径
    /// `untitled.yeban` —— 与 `arm_pending_sfz_into_snapshot` 的
    /// `SfzRoots::none()` 同一条“无工程目录”口径：采样器相对路径按
    /// cwd / 库 / 仓库根解析。`build` 不落盘，路径只过护栏与相对采样器解析。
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
    /// 节；没有接来源时为空表 —— 与分轨同一条口径：缺资产的摆放登记 + 静音）。
    #[cfg(feature = "in-process-mcp")]
    fn bake_asset_map(&self, project: &YebanProjectV1) -> BTreeMap<AssetHash, Vec<u8>> {
        let Some(source) = self.audio_asset_source.as_ref() else {
            return BTreeMap::new();
        };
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
    ///
    /// 口径（逐条与交付线一致）：
    ///
    /// 1. **枚举**：当前工程里全部已冻结的轨（`BTreeMap` 序 ⇒ 确定性）；
    /// 2. **缓存**：工程字节摘要命中 ⇒ 直接复用上次的烘焙 PCM（同一份工程字
    ///    节必得同一份烘焙，见 [`crate::freeze_bake::bake_cache_key`]）；
    ///    未命中 ⇒ 调 [`crate::freeze_bake::bake_frozen_track`] 烘焙；
    /// 3. **注入**：`snapshot.clone().with_frozen_audio(track, audio)` ——
    ///    失败时已注入的轨保留（与音频片段 `with_audio_asset` 同一条纪律）；
    /// 4. **报告**：每条轨的帧数 / 摘要 / 是否命中缓存，以及每个跳过的
    ///    **逐字原因**；非空时打到 stderr（`[yeban-app] …`）。
    ///
    /// ⚠ 这个方法**不返回 `Result`**：烘焙失败是“某轨无烘焙、实时回退 live
    /// 源”，不是“整代引擎失败” —— 与音频片段注入同一条口径。⛔ 但失败一律
    /// **可见**（跳过原因逐字打到 stderr + 进读数）。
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
        // 缓存裁剪：不再冻结的轨掉出缓存（与 `sfz_cache.retain_tracks` 同一条纪律）。
        self.frozen_bake_cache
            .retain(|track, _| frozen.contains(track));
        if frozen.is_empty() {
            self.frozen_bake_report = report;
            return snapshot;
        }
        let project_path = self.bake_project_path();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or(0);
        let assets = self.bake_asset_map(project);
        let mut snapshot = snapshot;
        for track in &frozen {
            // 按轨粒度缓存键：编辑其他无关轨不再失效本冻结轨的已烘焙缓存。
            let cache_key = crate::freeze_bake::bake_cache_key_for_track(project, *track);
            // 缓存命中 ⇒ 直接复用。
            if let Some(key) = &cache_key
                && let Some((cached_key, audio)) = self.frozen_bake_cache.get(track)
                && cached_key == key
            {
                let audio = audio.clone();
                let frames = audio.frames();
                let digest = crate::freeze_bake::frozen_audio_digest(&audio);
                match snapshot.clone().with_frozen_audio(*track, audio) {
                    Ok(next) => {
                        snapshot = next;
                        report.from_cache = report.from_cache.saturating_add(1);
                        report.baked.push(FrozenBakeInjection {
                            track: *track,
                            frames,
                            digest,
                            from_cache: true,
                        });
                    }
                    Err(error) => report.skipped.push(FrozenBakeSkip {
                        track: *track,
                        reason: error.to_string(),
                    }),
                }
                continue;
            }
            match crate::freeze_bake::bake_frozen_track(
                project,
                *track,
                &project_path,
                now_ms,
                &assets,
            ) {
                Ok(audio) => {
                    let frames = audio.frames();
                    let digest = crate::freeze_bake::frozen_audio_digest(&audio);
                    match snapshot.clone().with_frozen_audio(*track, audio.clone()) {
                        Ok(next) => {
                            snapshot = next;
                            if let Some(key) = &cache_key {
                                self.frozen_bake_cache.insert(*track, (key.clone(), audio));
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
            // ⛔ 不静默：一行摘要 ＋ 逐跳过原因（逐字文本）。
            eprintln!("[yeban-app] {}", report.summary());
            for skip in &report.skipped {
                eprintln!(
                    "[yeban-app] 冻结烘焙跳过: track {}：{}",
                    skip.track.to_canonical_string(),
                    skip.reason
                );
            }
        }
        self.frozen_bake_report = report;
        snapshot
    }

    /// 未编译进程内 MCP 的构建没有烘焙器：冻结轨回退 live 声源（与烘焙失败
    /// 同一条路；实时侧 `frozen_audio` 为空即走原声源，见 `rt.rs`）。
    #[cfg(not(feature = "in-process-mcp"))]
    fn arm_frozen_tracks_into_snapshot(
        &mut self,
        _project: &YebanProjectV1,
        snapshot: EngineSnapshot,
    ) -> EngineSnapshot {
        snapshot
    }

    /// **重建引擎**：投影新快照 → 建新队列 → 推 `quanta` 个量子 → 交还消费端。
    ///
    /// `quanta = 0` 是合法的（只重建、不推进）；但**失败必须被上报**：快照投影失败时
    /// 旧的一代**原样保留**（不做半更新），调用方拿到 `Err` 后界面上的引擎仍是上一代 ——
    /// 这比"清空成空引擎"诚实得多。
    ///
    /// ⚠ **换代必然先关掉设备腿**（同一时刻只有一个驱动形态）：新的一代是**控制驱动**的
    /// 一代，要重新交回设备请再调一次 [`EngineHost::open_device`]。关闭发生在投影**之前**
    /// 还是之后有区别吗？发生在**成功投影之后、装机之前**没有意义（失败要保留旧的一代，
    /// 而旧的一代可能就是设备腿）—— 因此关设备腿放在**投影成功之后**。
    ///
    /// # Errors
    ///
    /// [`EngineHostError::Snapshot`]：工程没有主总线 / 路由图成环 / 模型校验失败。
    pub fn reload(
        &mut self,
        project: &YebanProjectV1,
        quanta: u64,
    ) -> Result<EngineRebuild, EngineHostError> {
        // ⭐ P0-7：先回收后台结果（就绪的摊平表进缓存、本次 reload 直接复用），
        //    再清掉 SFZ 失败记录 —— `reload` 是显式重建动作，等于给失败的音源
        //    一次重新装载的机会（发布路径则靠记录直接报错，⛔ 不重复解码）。
        //    ⚠ `reload` 本身仍是**同步**装载：它不在 60 Hz 心跳路径上（打开
        //    工程/显式重建时才走），P0-7 的冻结面是心跳的增量发布，见
        //    `publish_project`。
        self.drain_arm_outcomes();
        self.sfz_arm_failures.clear();
        let generation = self.generation.saturating_add(1);
        let revision = self.snapshot_revision.saturating_add(1);
        // 第 1 步：真的投影快照（失败在这里就返回，旧的一代不动 —— 包括设备腿）。
        let snapshot = EngineSnapshot::from_project(project, revision)?;
        // ⭐ ⭐ 第 1.2 步（任务单 `#80`）：待摊平表 ⇒ 摊平表（缓存 ⇒ 控制侧解码 ⇒ `with_sfz`）。
        //    它在关设备腿**之前**、动任何状态**之前**：失败 ⇒ 旧的一代一位不动
        //    （与投影失败同一条口径）。读盘/分配都发生在**控制线程**上 [红线 7]。
        let snapshot = self.arm_pending_sfz_into_snapshot(snapshot)?;
        // ⭐ ⭐ 第 1.3 步（任务单 `#136`）：`ClipContent::Audio` 的 PCM 注入（缓存 ⇒ 解码 ⇒
        //    `with_audio_asset`）。位置与第 1.2 步**同一条纪律**：投影/摊平之后、关设备腿
        //    之前；失败**不**换代（某份素材跳过 ＋ 报告，见 `arm_audio_clips_into_snapshot`）。
        //    ⚠ 没有接字节来源 / 没有音频片段 ⇒ 这一步是**空操作**，输出与接线前逐位相同。
        let snapshot = self.arm_audio_clips_into_snapshot(project, snapshot);
        // ⭐ T-FIX-2005304：GUI 的 CLAP 首台效果器在**控制线程**装载/激活；坏插件在这里
        // 响亮失败（⛔ 不静默跳过），旧一代引擎保持不动。
        let (snapshot, clap_live) =
            crate::clap_live::arm_first_clap_effect(project, snapshot, None)
                .map_err(EngineHostError::ExternalPlugin)?;
        // ⭐ T-FIX-2012319：VST3 首台效果器同样在控制线程启动隔离子进程。
        let (snapshot, vst3_live) =
            crate::vst3_live::arm_first_vst3_effect(project, snapshot, None)
                .map_err(EngineHostError::ExternalPlugin)?;
        // ⭐ ⭐ 第 1.4 步（T-FIX-2005088，冻结 S2）：已冻结轨的烘焙 PCM 注入
        //    （离线渲染 ⇒ `with_frozen_audio`）。位置与第 1.3 步**同一条纪律**：
        //    投影/摊平/音频注入之后、关设备腿之前；失败**不**换代（某轨无烘焙 ＋
        //    报告，实时回退 live 源，见 `arm_frozen_tracks_into_snapshot`）。
        //    ⚠ 没有冻结轨 ⇒ 这一步是**空操作**，输出与接线前逐位相同。
        let snapshot = self.arm_frozen_tracks_into_snapshot(project, snapshot);
        let tracks = snapshot.tracks().len();
        let channels = snapshot.channels().max(1);

        // 第 1.5 步：投影已经成功 ⇒ 现在可以安全地放下旧驱动（旧设备腿在这里停流）。
        self.close_device();

        // 第 2 步：四样东西全是新的（与设备腿走**同一份**构造 [`fresh_runtime`]）。
        // 事件**生产端**保留下来（走带命令从这里进引擎）。
        // ⭐ `ADR-0077` D8：把"有 `<effect>` 的轨"记下来，运行时一建好就在**控制线程**
        // 预热总线（`BusBank` ＝ ≤4 台混响 ＋ 8 条缓冲）。没有这一句，第一次渲染块会
        // 在兜底路径上分配一次。计划按引用取出、随后 `snapshot` 移进槽里。
        let sfz_warm: Vec<(yeban_model::EntityId, SfzPlan)> = snapshot
            .sfz()
            .iter()
            .map(|(track, plan)| (*track, plan.clone()))
            .collect();
        // ⭐ `ADR-0077` D8：轨号与采样率也抄一份（槽预占要用；`snapshot` 马上移进槽）。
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
        } = fresh_runtime(&slot);
        // T-FIX-2003135：先把宿主持有的 CC 会话表搬进新一代运行时（再推量子 /
        // move 给设备回调），外部控制器不补发时音量/声相也不回默认。
        runtime.restore_control_change_state(self.control_change);
        // ① 先在控制线程**预占**每条轨的槽（`TrackSlot::empty` 零分配，但落在快照
        //    边界就晚了）；② 再预热总线 ⇒ 音频回调里"建槽"与"建总线"都不再发生。
        for track in &track_ids {
            runtime.reserve_sfx_slot(sample_rate, *track);
        }
        for (track, plan) in &sfz_warm {
            runtime.warm_sfz_buses(*track, plan.prepared(), DEFAULT_BLOCK_FRAMES);
        }

        // 第 3 步：真的推量子。
        //
        // ⚠ **输出缓冲必须恰好一个"运行时量子"**（`[ARCH-DET-001]` 的 `DEFAULT_BLOCK_FRAMES`
        // = 128 帧 × 声道数）。`EngineRuntime::process_quantum` 会把**任意长度**的缓冲按
        // `DEFAULT_BLOCK_FRAMES` 切片，每片一个量子（每片一次批量发布）——
        // 而快照里 `ProjectAudioConfig::block_size` 是**模型层的声明值**（演示工程 = 256），
        // 两者是两个概念。第一版按"快照声明的块长"分配缓冲 ⇒ 一次调用推进了 **2** 个量子
        // （实测 `meter_bulk_publishes = 2 × quanta`），本机探针当场抓到。
        // 详见 `docs/ledger/app-mixer-notes.md` §6 的实测记录与 needs。
        let mut output = vec![0.0_f32; DEFAULT_BLOCK_FRAMES * usize::from(channels)];
        for _ in 0..quanta {
            runtime.process_quantum(&mut output, channels);
        }
        let stats = runtime.stats();

        // ⭐ T-FIX-190：换代之前把监听开关拷进新运行时（之后它就归控制线程 /
        // 设备回调所有，宿主再也拿不到 `&mut`）。
        self.sync_monitor_controls(&runtime);
        // ⭐ T-FIX-2005372：同一位置把输入监听开关拷进新运行时（同一条镜面纪律）。
        self.sync_input_monitor_controls(&runtime);
        // ⭐ T-FIX-2005449：同一位置把输入监听交接面装进新运行时（旧一代的交接件
        // 与已装接收端先取回、再重投，见 `carry_input_monitor_handover`）。
        // ⚠ 必须在 `runtime` 被装机（第 4 步）之前调 —— 装机之后宿主再也拿不到 `&mut`。
        // （借用纪律：`carry` 要 `&mut self.runtime` 读旧运行时，而 `runtime` 是
        // 局部的 `FreshRuntime` 产物 ⇒ 两者不冲突；但 `carry` 之后 `runtime` 才被
        // move 进 `self.runtime`，顺序不能反。）
        self.carry_input_monitor_handover(&mut runtime);
        self.restore_band_solo(&mut runtime);

        // 第 4 步：装机（旧的一代在这里整体被替换；它持有的快照由 `SnapshotReader`
        // 的退役队列回收 —— 本线程内不会有积压，因此 `drain` 一次即可）。
        // ⭐ T-FIX-259：旧一代的盲听分支跟着旧运行时一起走（新运行时手里没有分支，
        // 需要时由下一次 [`Self::toggle_audition`] 重新 attach）。
        self.audition_branch = None;
        self.slot = Some(slot);
        self.runtime = Some(runtime);
        self.retire = Some(retire);
        // ⭐ T-FIX-2007163 返工：换代重置退役排空 bookkeeping（新一代的引擎统计从 0
        // 起，排空前驱与宿主累计不得跨代沿用；尾巴的 `drain_retired()` 排的是新
        // 队列，本来就是 0，重置放它前面才干净）。
        self.last_retire_drain_quanta = None;
        self.retire_drained_observed = 0;
        self.events = Some(events);
        self.transport_mirror = Some(mirror);
        self.stats_mirror = Some(stats_mirror);
        // L-01：换代后旧的待确认槽属于上一代镜面，必须清掉（⛔ 不让旧 Play/Stop 的
        // 乐观态跨代回弹到新引擎上）。
        self.pending_expectation = None;
        self.generation = generation;
        self.clap_live = clap_live;
        self.vst3_live = vst3_live;
        self.vst3_notice_seen = crate::vst3_live::Vst3LiveStatus::Healthy;
        self.snapshot_revision = revision;
        self.last_project = Some(project.clone());
        // 新运行时 ⇒ 新 `ParamTable`（默认值）⇒ 去重缓存清掉，下一跳全量重发。
        self.automation_last_values.clear();
        // 新运行时 ⇒ 墙钟泵送的锚点与余帧一起清掉（旧一代的时间线不带到新一代）。
        self.wall_clock_pump_last = None;
        self.wall_clock_pump_debt_frames = 0.0;
        // 新快照**就是** `project` 的投影 ⇒ "已经反映的标记"未知，由调用方用
        // [`EngineHost::mark_applied`] 记下（生产路径与判据都这么做）；在此之前
        // [`EngineHost::should_publish`] 恒为 `true`（宁多发一次，不漏发）。
        self.last_mark = None;
        self.drain_retired();

        // ⚠ 第 5 步**刻意不做**：`reload` 不碰走带状态。
        //
        // 为什么不在这里顺手发一条 `Stop`（本线第一版就是这么做的，被既有判据打红）：
        // `ui/reload_engine` 的契约是"推 `engine_quanta` 个量子"，而让命令在量子边界
        // 生效必须**再推一个量子**（命令是在 `render_block` 第 1 步出队的）——
        // 那会让报告里的 `quanta` 比调用方要的多 1（实测红在
        // `crates/yeban-app/tests/live_ui_mcp.rs` 的 `admin_reload_engine_...`）。
        // 因此"加载即停住"是**控制面的显式动作**：GUI 路径在 `reload` 之后调
        // [`EngineHost::stop`]，读回引擎读数再注入界面（见 `src/main.rs`）。
        let transport = self.transport();

        let rebuild = EngineRebuild {
            generation: self.generation,
            revision,
            tracks,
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

    // -----------------------------------------------------------------------
    // 设备腿：把这一代引擎交给真实声卡（真实时钟驱动音频线程）
    // -----------------------------------------------------------------------

    /// **把这一代引擎交给真实声卡**（`yeban_engine::device`；`ROAD-M2-001` 的接线那一半）。
    ///
    /// 顺序是契约 —— 每一步失败都留下一个**仍然可用**的产品：
    ///
    /// 1. **先造一套新端点**（[`fresh_runtime`]）：手里那一代（可能是控制驱动，也可能是
    ///    已经在跑的设备腿）**一位不动**；
    /// 2. **把新运行时带到当前走带位置**：往**新**事件通道发 `Stop` + `SeekTicks(位置)`，
    ///    再在新运行时上推**一个**量子让命令在块边界生效。少了这一步，新运行时是
    ///    "自由跑在 tick 0"的默认值 ⇒ 开设备会把播放位置重置成 0 —— 那等于**另造一条
    ///    未初始化的音频路径**，本票不许有。交接时在播放的话再补一条 `Play`：
    ///    它由**设备回调**在下一个块边界生效，因此**不丢帧**；
    /// 3. `device::open_output(&config, 新运行时)`：失败 ⇒ 丢掉新端点、返回
    ///    [`EngineHostError::Device`]，手里那一代继续按**控制驱动**形态工作；
    /// 4. `handle.play()`：失败 ⇒ 流被 `Drop`（停流），**仍然**不动手里那一代；
    /// 5. 只有 1–4 全成功才装机：换掉 `events` / `transport_mirror` / `retire` /
    ///    `collector`，`runtime` 置 `None`（它已经 **move 进** cpal 的回调闭包，必须在
    ///    音频线程上活着），`device = Some(handle)`。
    ///
    /// 返回 `(读数, 电平消费端)`：消费端**必须**被 UI 线程采纳（与
    /// [`EngineRebuild::collector`] 同一条纪律），否则设备腿发布的电平没有人抽。
    ///
    /// ⚠ 已经有一个活跃设备腿时调用它：旧腿在**装机那一步**才停（`close_device`）。
    /// ⚠ 之后 [`EngineHost::engine_stats`] 返回 `None`（运行时在音频线程上，见模块文档）。
    ///
    /// # Errors
    ///
    /// - [`EngineHostError::NoEngine`]：还没有一代引擎（没有快照槽可挂）；
    /// - [`EngineHostError::Device`]：设备不存在 / 采样率不支持 / 格式不是 `f32` /
    ///   要求独占模式 / 后端错误 —— **全部是返回值，绝不 panic**（`device.rs` 硬要求 #1）。
    pub fn open_device(
        &mut self,
        config: EngineConfig,
    ) -> Result<(DeviceOpening, MeterCollector), EngineHostError> {
        self.open_device_on(config, None)
    }

    /// ⭐ **按名开设备腿**（T-FIX-71）：与 [`Self::open_device`] 的唯一差别是
    /// 选设备那一步 —— `device_name` 是用户在「设置 → 音频」里选定的输出
    /// 设备显示名，经 [`yeban_engine::device::open_output_boxed_named`]
    /// 精确命中；不在场 ⇒ [`EngineHostError::Device`] 里的
    /// `NamedOutputDeviceUnavailable`（点名，⛔ 不静默回退默认设备）。
    /// `None` = 系统默认设备（与 [`Self::open_device`] 逐字同行为）。
    ///
    /// # Errors
    ///
    /// 同 [`Self::open_device`]，另加指定设备不在场的点名错误。
    pub fn open_device_on(
        &mut self,
        config: EngineConfig,
        device_name: Option<&str>,
    ) -> Result<(DeviceOpening, MeterCollector), EngineHostError> {
        // 1) 新端点（旧的一代一位不动；为候选 runtime 建独立 SnapshotSlot，避免与 live slot 冲突）。
        let Some(current_snapshot) = self.slot.as_ref().map(|slot| slot.current()) else {
            return Err(EngineHostError::NoEngine);
        };
        let channels = current_snapshot.channels().max(1);
        let clip_main_snapshot = std::sync::Arc::clone(&current_snapshot);
        let new_slot = SnapshotSlot::from_arc(current_snapshot);
        let before = self.transport();
        let FreshRuntime {
            mut runtime,
            retire,
            mut events,
            mirror,
            stats_mirror,
            collector,
        } = fresh_runtime(&new_slot);
        // T-FIX-2003135：CC 表随新一代运行时一起交接（在 move 进设备回调之前）。
        runtime.restore_control_change_state(self.control_change);

        // 2) 交接走带状态（只在**新**运行时上推量子）。
        let mut scratch = vec![0.0_f32; DEFAULT_BLOCK_FRAMES * usize::from(channels)];
        let carryover = [
            EngineEvent::Transport {
                command: TransportCommand::Stop,
            },
            EngineEvent::Transport {
                command: TransportCommand::SeekTicks(before.position_ticks),
            },
        ];
        let written = events.publish(&carryover);
        debug_assert_eq!(written, carryover.len(), "交接命令必须全部被通道接受");
        runtime.process_quantum(&mut scratch, channels);
        let carryover_stats = runtime.stats();
        if before.state.is_running() {
            let resume = [EngineEvent::Transport {
                command: TransportCommand::Play,
            }];
            let written = events.publish(&resume);
            debug_assert_eq!(written, 1, "交接的 Play 必须被通道接受");
        }

        // ⭐ T-FIX-190：交给设备回调之前把监听开关拷进新运行时（之后宿主再也
        // 拿不到 `&mut EngineRuntime`，开关只能走这份 `Arc`）。
        self.sync_monitor_controls(&runtime);
        // ⭐ T-FIX-2005372：同一位置把输入监听开关拷进新运行时（同一条镜面纪律）。
        self.sync_input_monitor_controls(&runtime);
        // ⭐ T-FIX-2005449：同一位置把输入监听交接面装进新运行时（旧一代的交接件
        // 与已装接收端先取回、再重投，见 `carry_input_monitor_handover`）。
        // ⚠ 必须在 `runtime` 被 move 进设备回调（第 3 步）之前调。
        // （`open_device_on` 里旧运行时仍在 `self.runtime` —— `self.runtime = None`
        // 是第 5 步才做的事；设备腿换代时第 1 步取不到旧运行时，见函数文档。）
        self.carry_input_monitor_handover(&mut runtime);
        self.restore_band_solo(&mut runtime);

        // ⭐ 逐格片段激发：设备腿的第二次 attach 只能发生在这里（运行时马上
        // move 进回调，之后没有 `&mut` 可 attach）。分支槽先放当前快照，
        // 第一次点格子时宿主再 publish 只含目标片段的那一份。
        let (clip_branch, clip_retire) = audition::branch_from_snapshots(
            std::sync::Arc::clone(&clip_main_snapshot),
            clip_main_snapshot,
        );
        runtime.attach_audition_branch(&clip_branch.proposal_slot, clip_retire);

        // 3) 开设备（失败 ⇒ 手里那一代一位不动）：把已装箱的运行时直接移入回调，
        // 避免在调用栈上按值搬运整份 EngineRuntime。
        // ⭐ T-FIX-71：选设备的名字在这一步进引擎（`None` = 默认设备，现行为）。
        let handle =
            match yeban_engine::device::open_output_boxed_named(&config, runtime, device_name) {
                Ok(handle) => handle,
                Err(error) => return Err(EngineHostError::Device(error)),
            };
        // 4) 启流（失败 ⇒ 流被 Drop、手里那一代一位不动）。
        if let Err(error) = handle.play() {
            return Err(EngineHostError::Device(error));
        }
        let negotiated = *handle.negotiated();
        let device_name = handle.device_name().to_owned();
        let negotiation_trace = handle.negotiation_trace().to_vec();

        // 5) 装机（只有到这里，旧的一代才被替换）。
        self.close_device();
        // ⭐ T-FIX-259：运行时已 move 进回调线程，旧的分支句柄已失效；
        // 逐格激发分支是刚刚 attach 的那一根，句柄要留给设备腿 publish 用。
        self.audition_branch = Some(clip_branch);
        self.runtime = None;
        self.slot = Some(new_slot);
        self.events = Some(events);
        self.transport_mirror = Some(mirror);
        // L-01：新设备腿 = 新镜面；旧待确认槽不得跨代。
        self.pending_expectation = None;
        // ⭐ **stage 25**：运行时已经 move 进回调 ⇒ 统计只剩这份镜像可读。
        self.stats_mirror = Some(stats_mirror);
        self.retire = Some(retire);
        // ⭐ T-FIX-2007163 返工：换代重置退役排空 bookkeeping（与 `reload` 同一条
        // 口径：新一代的引擎统计从 0 起，前驱与宿主累计不得跨代沿用）。
        self.last_retire_drain_quanta = None;
        self.retire_drained_observed = 0;
        let endpoint_probe = handle.endpoint_probe();
        self.device = Some(handle);
        // 端点枚举移出 UI：专用线程立即在后台轮询，`device_health` 只读槽。
        self.device_health = Some(DeviceHealthWatch::start(endpoint_probe));
        // 新运行时 ⇒ 新 `ParamTable`（默认值）⇒ 去重缓存清掉，下一跳全量重发。
        self.automation_last_values.clear();
        // 设备腿接管了时钟 ⇒ 墙钟泵送的锚点与余帧清掉（本函数之后 `runtime` 是
        // `None`，泵送门本来就会关；这里是换设备时的干净收尾）。
        self.wall_clock_pump_last = None;
        self.wall_clock_pump_debt_frames = 0.0;
        Ok((
            DeviceOpening {
                device_name,
                channels: negotiated.channels,
                sample_rate: negotiated.sample_rate,
                source_rate: negotiated.source_rate,
                share_mode: negotiated.share_mode,
                fixed_block_accepted: negotiated.fixed_block_accepted,
                block_frames: config.block_frames,
                carryover_quanta: carryover_stats.quanta,
                carryover_position_ticks: before.position_ticks,
                carryover_state: before.state,
                negotiation_trace,
            },
            collector,
        ))
    }

    // -----------------------------------------------------------------------
    // 编辑 ⇒ 发声（增量发布 + 退役回收心跳）
    // -----------------------------------------------------------------------

    /// **增量发布**：把 `project` 投影成一份新快照，经 `SnapshotSlot::publish_arc`
    /// 原子换掉当前快照。
    ///
    /// ⭐ **P0-7（异步装载）**：SFZ 摊平与音频解码**不在本函数里同步做** —— 缓存未命中
    /// 的项交给 [`crate::arm_worker`] 的后台线程，本跳返回
    /// [`PublishOutcome::Deferred`]（当前快照一位不动、`last_mark` 不推进 ⇒ 调用方的
    /// 60 Hz 心跳下一跳自动重试，解码就绪后那一跳完成发布）。解码失败在就绪的那一跳
    /// 以**既有**的 `Err` 形态响亮返回（SFZ ⇒ [`EngineHostError::Sfz`]；音频 ⇒ 进
    /// [`AudioClipReport::skipped`]），⛔ 不静默吞掉。`reload` 是显式重建动作，
    /// 不走这条心跳路径，仍同步装载（见 `reload` 的文档）。
    ///
    /// 这是"编辑 ⇒ 发声"链路的发布点。它与 [`EngineHost::reload`] 的分工是刻意的：
    ///
    /// | | `reload` | `publish_project` |
    /// | :--- | :--- | :--- |
    /// | 槽 / 队列 / `EngineRuntime` | **全部重建** | 一位不动 |
    /// | 推进量子 | 推 `quanta` 个 | 不推 |
    /// | `quanta` / `meter_*` 契约 | 由它定义（`ui/reload_engine` 的判据钉住） | **不影响** |
    /// | 走带状态 | 不动（见 `reload` 第 5 步） | 不动 |
    ///
    /// 音频线程在**下一个块边界**（`SnapshotReader::begin_block`）就会看到新快照；
    /// 本函数自己跑在**控制线程**上（写者路径允许 `Mutex`，见 `snapshot.rs` 的
    /// `publish_arc` 文档），因此不触碰实时红线 [ARCH-RT-001 / MUST-GATE-001]。
    ///
    /// 旧快照进入写者侧待回收清单 ⇒ 调用方**必须**紧接着跑 [`EngineHost::heartbeat`]
    /// （60Hz），否则清单只涨不回收。
    ///
    /// # Errors
    ///
    /// [`EngineHostError::NoEngine`]（还没 `reload` 过）、
    /// [`EngineHostError::Snapshot`]（投影失败 ⇒ **当前快照一位不动**）或
    /// [`EngineHostError::Sfz`]（路径解析失败 —— 与同步路径同形态、同步发生；
    /// 或一份已记录的后台解码失败 —— 在它就绪的那一跳返回）。
    pub fn publish_project(
        &mut self,
        project: &YebanProjectV1,
        mark: EditMark,
    ) -> Result<PublishOutcome, EngineHostError> {
        // ⚠ 先把槽的 `Arc` 拷出来（而不是借 `self.slot`）：本函数下面要 `&mut self`
        //    走 SFZ 缓存 ⇒ 不能同时持有对 `self` 的不可变借用。
        let Some(slot) = self.slot.as_ref().map(std::sync::Arc::clone) else {
            return Err(EngineHostError::NoEngine);
        };
        // ⭐ P0-7 第 0 步：回收后台装载结果（摊平表入缓存、解码失败入记录、
        //    音频结果入暂存表）—— 必须在预检之前，预检看的才是最新状态。
        self.drain_arm_outcomes();
        let revision = self.snapshot_revision.saturating_add(1);
        let snapshot = EngineSnapshot::from_project(project, revision)?;
        // ⭐ P0-7 预检：有缓存未命中的解码还没就绪 ⇒ 本跳**延后**（快照不发布、
        //    `last_mark` 不推进 ⇒ 下一跳心跳自动重试）；预检命中的已记录解码
        //    失败在此以 `EngineHostError::Sfz` 响亮返回（与同步路径同形态）。
        if self.arm_precheck(&snapshot, project)? {
            return Ok(PublishOutcome::Deferred);
        }
        // ⭐ ⭐ 任务单 `#80` 的**第二个**接线点：与 `reload` 走**同一个**注入函数
        //    （缓存 ＋ `#79` 的 `arm_pending_sfz`），因此"编辑 ⇒ 发声"这条生产路径
        //    （GUI 16 ms 一跳）只在**首次**读盘。失败 ⇒ 槽里当前快照一位不动。
        //    ⭐ P0-7 起：走到这里时全部待摊平项必已命中缓存（预检保证），
        //    本函数在发布路径上**不再同步解码**。
        let snapshot = self.arm_pending_sfz_into_snapshot(snapshot)?;
        // ⭐ ⭐ 任务单 `#136` 的**第二个**接线点：与 `reload` 走**同一个**
        //    `arm_audio_clips_into_snapshot` ⇒ 编辑（加音符 / 再录一次）发布的新快照
        //    **仍然带 PCM**（PCM 不在工程模型里 ⇒ 每个修订都要重注入）。缓存保证同一素材
        //    只解码一次（`audio_cache_readings().decodes` 是判据读数）。
        let snapshot = self.arm_audio_clips_into_snapshot(project, snapshot);
        // ⭐ T-FIX-2005304：增量发布复用已激活的 CLAP 实例；首次装载失败则响亮返回。
        let (snapshot, clap_live) =
            crate::clap_live::arm_first_clap_effect(project, snapshot, self.clap_live.as_ref())
                .map_err(EngineHostError::ExternalPlugin)?;
        // ⭐ T-FIX-2012319：发布路径复用已激活的 VST3 子进程；首次启动失败响亮返回。
        let (snapshot, vst3_live) =
            crate::vst3_live::arm_first_vst3_effect(project, snapshot, self.vst3_live.as_ref())
                .map_err(EngineHostError::ExternalPlugin)?;
        // ⭐ ⭐ T-FIX-2005088（冻结 S2）的**第二个**接线点：与 `reload` 走**同一个**
        //    `arm_frozen_tracks_into_snapshot` ⇒ 冻结 / 解冻 / 撤销 / 重做发布的新快照
        //    **仍然带烘焙**（PCM 不在工程模型里 ⇒ 每个修订都要重注入；缓存保证同一份
        //    工程字节只渲染一次）。失败 ⇒ 该轨无烘焙、实时回退 live 源（响亮报告）。
        let snapshot = self.arm_frozen_tracks_into_snapshot(project, snapshot);
        // 复用槽自己的写者路径（`publish` 就是本函数的包装）；直接共享同一份 `Arc<EngineSnapshot>`，
        // 避免仅在无头测试 `runtime.is_some()` 时才用的 `SfzPlan` 克隆与两份 `Vec` 分配。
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
        self.vst3_live = vst3_live;
        self.last_mark = Some(mark);
        self.last_project = Some(project.clone());
        Ok(PublishOutcome::Published(revision))
    }

    /// ⭐ T-FIX-748：**瞬态节拍器计划覆盖**（只为预备拍发声）。
    ///
    /// 把当前快照原样克隆、只把 `metronome` 一格换成给定的计划（`None` ⇒ 回到
    /// 文档值：关），并把修订号 +1（实时侧武装段以修订号为门，不换号就看不到这次
    /// 改动），经 `SnapshotSlot::publish_arc` 发布。⛔ 不碰文档、不写
    /// `UndoPort`、不改 `last_mark`（不是一次编辑）、不重算 SFZ/音频武装
    /// （克隆的那份已经带着）。
    ///
    /// 调用方（`host::RecordControl` 的预备拍会话）在预备拍开始时发 `Some(plan)`、
    /// 结束时发 `None` 恢复。失败（没引擎）⇒ 当前快照一位不动，调用方响亮处理。
    ///
    /// # Errors
    ///
    /// - [`EngineHostError::NoEngine`]：还没有一代引擎（没有快照槽可挂）。
    pub fn publish_metronome_override(
        &mut self,
        plan: Option<MetronomePlan>,
    ) -> Result<u64, EngineHostError> {
        let Some(slot) = self.slot.as_ref().map(std::sync::Arc::clone) else {
            return Err(EngineHostError::NoEngine);
        };
        let Some(current) = self.current_snapshot() else {
            return Err(EngineHostError::NoEngine);
        };
        // ⭐ 修订号必须一起换：实时侧的武装段以快照 `revision` 为门（`armed_revision
        // != Some(revision)` 才重武装）⇒ 只换计划不换修订号，读者切了快照也整段跳过
        // （T-FIX-748 实测）。修订号的唯一来源仍是宿主的 `snapshot_revision` 计数器。
        let revision = self.snapshot_revision.saturating_add(1);
        let snapshot = (*current)
            .clone()
            .with_metronome(plan)
            .with_revision(revision);
        slot.publish_arc(std::sync::Arc::new(snapshot));
        self.snapshot_revision = revision;
        Ok(revision)
    }

    /// ⭐ **回收后台装载结果**（P0-7）：摊平表 ⇒ 入 [`SfzPlanCache`]；SFZ 解码
    /// 失败 ⇒ 入失败记录；音频结果 ⇒ 入暂存表（注入时再入解码缓存）。
    ///
    /// 只在 `publish_project` 开头调（控制线程、非阻塞）：worker 还在解码的
    /// 工作留在在飞集合里，预检据此判延后。
    fn drain_arm_outcomes(&mut self) {
        for outcome in self.arm_worker.drain() {
            match outcome {
                ArmOutcome::Sfz {
                    track,
                    key,
                    hz_bits,
                    result,
                } => {
                    // ⭐ L-03：代际已前进的旧请求（`Cancelled`）⛔ 不是失败 —— 它已被
                    //    更新的请求取代，新请求会送来真正的摊平表；不记入失败记录。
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
            }
        }
    }

    /// ⭐ **发布预检**（P0-7）：这一跳要用的解码是否全部就绪。
    ///
    /// 返回 `true` = 有至少一项解码未就绪（已派发或在飞）⇒ 本跳延后。
    /// 逐项口径：
    ///
    /// * **SFZ**：待摊平项逐项算缓存键（路径解析与同步 arm **同一个**函数；
    ///   解析失败、或文件根本不存在 ⇒ 在此同步以 `Sfz` 错误返回，与改动前
    ///   同形态同文本）；缓存命中 ⇒ 过；有失败记录 ⇒ 以记录的错误响亮返回；
    ///   否则派发后台解码（或已在飞）⇒ 延后。
    /// * **音频**：缓存能服务（命中/已拒绝）⇒ 过；后台结果已在暂存表 ⇒ 过
    ///   （注入时吸收）；否则**在控制线程取字节**（资产来源不是 `Send`）后
    ///   派发后台解码 ⇒ 延后；拿不到字节（无来源/池里没有）⇒ **不延后** ——
    ///   同步注入会把逐字跳过原因记进报告（与改动前同语义，⛔ 不许为了等一份
    ///   永远不会来的字节把发布挂死）。
    ///
    /// # Errors
    ///
    /// SFZ 路径解析失败或已记录的后台解码失败 ⇒ [`EngineHostError::Sfz`]。
    fn arm_precheck(
        &mut self,
        snapshot: &EngineSnapshot,
        project: &YebanProjectV1,
    ) -> Result<bool, EngineHostError> {
        let mut blocked = false;
        // ---- SFZ 半边 ----
        let engine_hz = snapshot.sample_rate() as f32;
        let hz_bits = engine_hz.to_bits();
        let project_dir = self.project_dir.clone();
        let roots = match project_dir.as_deref() {
            Some(dir) => crate::sfz_load::SfzRoots::under_project(dir),
            None => crate::sfz_load::SfzRoots::none(),
        };
        // 先把全部待摊平项的键算齐（解析失败在此返回），再裁失败记录：
        // 只保留"此刻仍在待摊平集合里"的记录（绑定改了 ⇒ 旧失败不再相关）。
        let mut items: Vec<(EntityId, String, std::path::PathBuf, Option<i32>)> = Vec::new();
        for (track, entry) in snapshot.sfz_pending() {
            let track_name = project.track(track).ok().map(|t| t.name.as_str());
            let resolved =
                crate::sfz_load::resolve_sampler_path(entry.path(), roots).map_err(|error| {
                    crate::sfz_load::with_track_context(
                        SfzLoadError::Read(error.to_string()),
                        *track,
                        track_name,
                    )
                })?;
            // ⭐ 文件根本不存在 ⇒ 在此同步响亮失败（一次 `metadata` 统计）：
            //    路径写错是最常见的失败，同步路径的旧口径就是当场以同一文本
            //    报错（`sfz_realtime_cache` 判据六钉住），⛔ 不为它等一轮后台
            //    解码再报。存在但内容非法的文件仍走后台解码＋失败记录。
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
            let key = match entry.octave_override() {
                Some(shift) => format!(
                    "{}\u{1f}octave-override={shift}",
                    resolved.to_string_lossy()
                ),
                None => resolved.to_string_lossy().into_owned(),
            };
            items.push((*track, key, resolved, entry.octave_override()));
        }
        let live_keys: std::collections::BTreeSet<(EntityId, String, u32)> = items
            .iter()
            .map(|(track, key, _, _)| (*track, key.clone(), hz_bits))
            .collect();
        self.sfz_arm_failures
            .retain(|key, _| live_keys.contains(key));
        for (track, key, resolved, octave_override) in items {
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
                // ⭐ L-03：派发即取新代际（计数器 +1 ⇒ 该轨旧请求被取消）。
                let generation = self.arm_worker.next_sfz_generation(track);
                self.arm_worker.dispatch(ArmJob::Sfz {
                    track,
                    key,
                    hz_bits,
                    resolved,
                    hz: engine_hz,
                    octave_override,
                    generation,
                });
            }
            blocked = true;
        }
        // ---- 音频半边 ----
        let target_rate = snapshot.sample_rate();
        let live: BTreeSet<AssetHash> = project
            .clip_pool
            .values()
            .filter_map(|entry| match &entry.content {
                ClipContent::Audio { asset, .. } => Some(asset.clone()),
                _ => None,
            })
            .collect();
        // 暂存表只留"仍被引用且目标率未变"的结果（⛔ 只涨不落不许）。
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
            // 字节只能在控制线程取（来源不是 `Send`）；拿不到 ⇒ 不延后，
            // 同步注入会记逐字跳过原因（见本函数文档）。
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
        Ok(blocked)
    }

    /// ⭐ **SFZ 摊平缓存的读数**（任务单 `#80` 的缓存判据；单位见 [`SfzCacheReadings`]）。
    ///
    /// 它与 `yeban_app::sfz_load::read_probe` 的读盘计数是**两个互补的观测量**：
    /// 前者是"缓存自己怎么看"（命中/未命中/回收），后者是"磁盘真的被碰了几次"。
    /// ⛔ 两者都不进实时线程。
    #[must_use]
    pub fn sfz_cache_readings(&self) -> SfzCacheReadings {
        self.sfz_cache.readings()
    }

    /// 这一跳要不要发布：`true` = 标记与"当前快照已经反映的"不同。
    ///
    /// `reload` 之后到第一次 `publish_project` / [`EngineHost::mark_applied`] 之前恒为 `true`。
    #[must_use]
    pub fn should_publish(&self, mark: EditMark) -> bool {
        self.last_mark != Some(mark)
    }

    /// 记下"当前快照已经反映这个标记"（`reload` 之后调用一次，避免开局多发一份）。
    pub fn mark_applied(&mut self, mark: EditMark) {
        self.last_mark = Some(mark);
    }

    /// **心跳**（控制线程 / 主线程，60Hz）：释放写者侧待回收清单，并排空退役队列。
    ///
    /// 两条回收路径都必须在这里有着落，否则"队列空了"可能只是"写者侧清单在涨"
    /// （`snapshot.rs` 的 `pruned` 文档原话）：
    ///
    /// 1. `SnapshotSlot::prune()` —— 释放"被 `ptr` 淘汰、且读者已确认不再引用"的写者侧强引用；
    /// 2. `RetireQueue::drain(RETIRE_CAPACITY)` —— 出队并 **Drop** 读者持有的旧快照。
    ///
    /// 两者都在**非实时线程**上做真正的 `dealloc`：音频线程只 `push`，从不 `drop`
    /// [ARCH-RT-002 / MUST-GATE-012]。没有引擎时返回全 0（不 panic）。
    /// ⭐ **判据用**：当前这一代的 `EngineRuntime` 可变借用（⭐ 只给判据，⛔ 不给产品）。
    ///
    /// ⚠ **为什么必须有它**：`[ARCH-RT-005]` 的试听准入（`attach_audition_branch` /
    /// `begin_audition`）住在 `EngineRuntime` 上，而宿主⛔ 不公开它的 runtime
    /// （那是"换引擎只有一条路"的纪律）。判据要证"**产品的那一个** runtime 上真的能准入"
    /// ⇒ 需要一个**显式标注为判据用**的借用点；⛔ 产品代码不得借它绕过本宿主的 API。
    ///
    /// ⚠ 没装引擎（`reload` 之前 / 失败之后）⇒ `None`（⛔ 不 panic）。
    pub fn runtime_for_criteria(&mut self) -> Option<&mut yeban_engine::rt::EngineRuntime> {
        self.runtime.as_deref_mut()
    }

    /// ⭐ **A/B 盲听开关**（T-FIX-259，`[ARCH-RT-005]` 的宿主产品口）：
    /// 在跑 ⇒ 结束回主线；不在跑 ⇒ 用 `main`（活跃工程）与 `proposal`（提案分支的
    /// 干跑形态）开始盲听。
    ///
    /// ## 为什么宿主要开口子（而不是借用 `runtime_for_criteria`）
    ///
    /// [`Self::runtime_for_criteria`] 只给判据；`[ARCH-RT-005]` 的**产品**路径
    /// （按键臂的回调）也要动引擎的盲听状态 ⇒ 宿主在这里提供**唯一**的产品口，
    /// 沿用"换引擎只有一条路"的纪律：attach / begin / end 全部经本方法落到
    /// [`crate::audition`] 与 `EngineRuntime`，⛔ 不给调用方 `&mut EngineRuntime`。
    ///
    /// ## 口径（与按键臂文档一字对应）
    ///
    /// * `Started`：准入成功，盲听进行中（渲染侧走引擎的等功率瞬切与预滚计划）；
    /// * `Stopped`：原本在跑，这次按键 = 结束回主线（幂等）；
    /// * `Refused(mismatch)`：拓扑比对拒绝（逐值短名见 [`AuditionMismatch::as_str`]）；
    /// * `ProjectionError(reason)`：两份工程投影失败（人话原因原样透出）；
    /// * `Unavailable`：设备腿接管中（`open_device` 之后 `&mut EngineRuntime`
    ///   已 move 进回调线程）或还没有引擎 —— 盲听如实不可用，⛔ 不假装开始过。
    ///
    /// ## 分支的生命周期
    ///
    /// `attach` **每代至多一次**（契约"只在音频线程启动前"）：第一次开始时
    /// `project_branch` + `attach` 并把句柄留在 [`EngineHost::audition_branch`]；
    /// 之后"结束再开始"复用同一分支，**换提案**才 `SnapshotSlot::publish` +
    /// 换快照句柄。`reload` / `open_device` 换代时句柄随旧运行时清空。
    pub fn toggle_audition(
        &mut self,
        main: &YebanProjectV1,
        proposal: &YebanProjectV1,
    ) -> AuditionOutcome {
        let Some(runtime) = self.runtime.as_deref_mut() else {
            return AuditionOutcome::Unavailable;
        };
        // 在跑 ⇒ 这次按键 = 结束回主线（引擎 `end_audition` 幂等；分支保留供复用）。
        if audition::is_running(runtime) {
            audition::stop(runtime);
            return AuditionOutcome::Stopped;
        }
        // 不在跑：分支没挂过就 attach（每代一次）；换提案才 publish 新快照。
        if self.audition_branch.is_none() {
            let (branch, retire) = match audition::project_branch(main, proposal) {
                Ok(pair) => pair,
                Err(reason) => return AuditionOutcome::ProjectionError(reason),
            };
            runtime.attach_audition_branch(&branch.proposal_slot, retire);
            self.audition_branch = Some(branch);
        } else if let Some(branch) = self.audition_branch.as_mut() {
            // 换提案：槽内容与句柄一起换（渲染侧读槽，比对读句柄，两者必须同源）。
            let proposal_snapshot = match EngineSnapshot::from_project(proposal, 2) {
                Ok(snapshot) => std::sync::Arc::new(snapshot),
                Err(error) => {
                    return AuditionOutcome::ProjectionError(format!("提案投影失败: {error}"));
                }
            };
            branch.proposal_slot.publish((*proposal_snapshot).clone());
            branch.proposal_snapshot = proposal_snapshot;
        }
        // 准入判定：拓扑不一致就响亮拒绝（引擎侧 end_audition 已把半个分支清干净）。
        let branch = self.audition_branch.as_ref().expect("上一步刚建/复用");
        let main_targets = audition::automation_targets_for(main);
        let proposal_targets = audition::automation_targets_for(proposal);
        match runtime.begin_audition(&branch.proposal_snapshot, main_targets, proposal_targets) {
            Ok(()) => AuditionOutcome::Started,
            Err(refusal) => {
                runtime.end_audition();
                AuditionOutcome::Refused(audition::mismatch_of(refusal.as_str()))
            }
        }
    }

    /// 盲听是否进行中（读数，⛔ 不改变状态；没有引擎 / 设备腿形态 ⇒ `false`）。
    #[must_use]
    pub fn is_auditioning(&self) -> bool {
        self.runtime.as_deref().is_some_and(audition::is_running)
    }

    /// ⭐ **T-FIX-2005315**：写下循环计划（幂等；值没变就是一次比较）。
    ///
    /// 唯一写者是生产心跳与无头执行面（都从界面 `cycle-*` 现读）。换工程 / 换代
    /// **不清空**：循环区间是会话态，与 `T-FIX-2003154` 的录音中跳过同一口径——
    /// 清空会让"刚设好的循环在保存/打开后悄悄失效"。
    pub fn set_loop_plan(&mut self, plan: LoopPlan) {
        if plan != self.loop_plan {
            self.loop_plan = plan;
            self.loop_wrap_from = None;
            crate::cli::emit(&[format!(
                "transport-loop plan=enabled={} start={} end={}",
                plan.enabled, plan.start_tick, plan.end_tick
            )]);
        }
    }

    /// 当前循环计划（判据/控制面读数；⛔ 不返回界面副本，回的是宿主这一份）。
    #[must_use]
    pub const fn loop_plan(&self) -> LoopPlan {
        self.loop_plan
    }

    /// ⭐ **T-FIX-2005315：越界即回卷**。在每次心跳里跑（设备腿与控制驱动档共用）。
    ///
    /// 判据全部取**引擎时钟** `TransportReading::position_ticks`（⛔ 墙钟、⛔ 界面属性）：
    /// 播放中、计划有效、位置 >= `end_tick` ⇒ 按
    /// `start + (position - end) % (end - start)` 精确卷到区间内（保留越界的那一点
    /// 相位，不是粗暴回 `start`），走的是既有 `SeekTicks` 命令 —— 因此实时侧照旧
    /// 经 `TransportEffect::Seeked` 对齐`synth`，音画不脱节。
    ///
    /// 停住时**不卷**（停止是暂停语义，位置保留，见 `TransportCommand::Stop`）；
    /// 计划失效（关开关 / 区间非法）时只清去重门、⛔ 不卷。
    fn enforce_loop(&mut self) {
        if !self.loop_plan.is_active() {
            self.loop_wrap_from = None;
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
        let _ = self.seek(target);
    }

    /// 心跳：把**写者侧**要做的事做完（电平读数 ＋ 快照退役回收 ＋ 循环回卷判定）。
    ///
    /// ⚠ **只在 UI / 主线程上调用**（它读通道、回收快照，都允许分配）。
    pub fn heartbeat(&mut self) -> HeartbeatReadings {
        // ⭐ `T-FIX-240`：设备腿没有 `pump`（推进归真实时钟），pending 的走带尾巴
        // 只能在这里补写 —— 只写环，⛔ 不推量子。
        self.flush_pending_transport();
        // ⭐ `T-FIX-2005315`：回卷判定放在补写之后、本跳其余读数之前 ——
        // 光凭"越界了"就回卷，卷的命令走同一条 `flush_pending_transport` 通道。
        self.enforce_loop();
        let Some(slot) = self.slot.as_ref() else {
            return HeartbeatReadings {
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
            };
        };
        let released = slot.prune();
        let retired = self
            .retire
            .as_mut()
            .map_or(0, |queue| queue.drain(RETIRE_CAPACITY));
        // ⭐ T-FIX-2005449：监听退役队列也在同一跳排空（旧接收端在控制线程上释放）；
        // 抽头里暂存的接收端也在这里重试一次（没在录音 ⇒ `next_block` 不跑，
        // 光靠它重试不到；`retry_pending` 空时是快路径空操作）。
        let monitor_retired = self
            .input_monitor_retire_queue
            .as_mut()
            .map_or(0, |queue| queue.drain(INPUT_MONITOR_RETIRE_CAPACITY));
        if let Some(tap) = self.input_monitor_tap.as_ref() {
            tap.retry_pending();
        }
        let retire_pending = self.retire.as_ref().map_or(0, RetireQueue::pending);
        // ⭐ 借用顺序：`slot` 借的是 `self.slot`，而下面的两步要 `&mut self` ——
        // 先把槽的三个读数取到局部变量里，再做可变借用（否则 E0502）。
        let published = slot.published();
        let pending_len = slot.pending_len();
        let pruned = slot.pruned();
        // ⭐ T-FIX-2007163 返工：退役排空的三条读数都在心跳内算（见
        // `retire_drain_readings` 的口径）。没有引擎统计（`engine_stats()` 是
        // `None`）时三条全是 `None` —— 不编造量子数。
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
    ///
    /// 两条路排的都是同一条 `RetireQueue`，只数其中一条会把另一条的合法排空
    /// 误判成对账不一致（`pump` / `reload` 尾巴的排空是生产路径的一部分）。
    /// 饱和加法：累计量只增不减，溢出时钉在 `u64::MAX` 而不是回绕。
    fn note_retire_drain(&mut self, drained: usize) {
        self.retire_drained_observed = self.retire_drained_observed.saturating_add(drained as u64);
    }

    /// 心跳内算退役排空的三条读数（T-FIX-2007163 返工；量子 = 音频时钟）。
    ///
    /// 口径（简报原文，逐条兑现）：
    /// * 本跳有非空排空 ⇒ `interval` 是本次量子 − 上次排空量子（首个非空排空
    ///   无前驱 ⇒ `None`），`since_drain` 是 `Some(0)`，并把本次量子记成新的
    ///   前驱；对账是 `None`（刚排空不是静止点）。
    /// * 本跳无排空 ⇒ `interval` 是 `None`；`since_drain` 是当前量子 − 上次
    ///   排空量子（从未排空 ⇒ `None`），随量子推进；**静止点**（队列为空、且
    ///   排空后已跨过一个量子，即 `since_drain >= 1`）才给 `Some` 对账 ——
    ///   跨过一个量子的等待是给设备腿的统计镜像留出追赶时间（镜像每量子发布一次，
    ///   静止点上它与精确读恒等，见 `EngineStats::retire_pending` 的字段文档）。
    /// * 对账比较宿主累计排空（[`Self::retire_drained_observed`]）与
    ///   `EngineStats::retire_drained`、宿主精确余量与镜像余量；只报告，不 panic。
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
        let Some(previous) = self.last_retire_drain_quanta else {
            return (None, None, None);
        };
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
    ///
    /// 音频线程只写原子；本方法在 UI 心跳里读，并把状态转成响亮文案。
    /// `None` = 健康，或这条故障已经投递过。
    pub fn take_new_vst3_fault(&mut self) -> Option<&'static str> {
        let status = self.vst3_live.as_ref().map_or(
            crate::vst3_live::Vst3LiveStatus::Healthy,
            |(_, _, monitor, _)| monitor.status(),
        );
        if status == self.vst3_notice_seen {
            return None;
        }
        self.vst3_notice_seen = status;
        status.notice()
    }

    /// 当前 VST3 实时延迟（插件自报 + 一块传输；无 VST3 ⇒ None）。
    #[must_use]
    pub fn vst3_live_latency(&self) -> Option<u32> {
        self.vst3_live.as_ref().map(|(_, _, _, latency)| *latency)
    }

    /// **R55：把已开启的 `TrackVolume` 自动化泳道采样成 `SetParam` 并下发**。
    ///
    /// 返回**实际写进 SPSC 的条数**。设计口径（裁决 R55 / R61，逐条都有机械依据）：
    ///
    /// 1. **采样时点 = 音频时钟**：`self.transport().position_ticks`，也就是
    ///    [`TransportMirror`] 的读数（RT → UI 的原子 seqlock）⇒ ⛔ 一行墙钟都不用；
    /// 2. **每一跳（60 Hz）至多一批**：`≤ PARAM_SLOTS` 条装进定长数组、**一次**
    ///    `publish`。机械理由：渲染量子长度固定（[`DEFAULT_BLOCK_FRAMES`] = 128 帧 @
    ///    48 kHz ⇒ 375 量子/秒），而采样时点由 `position_ticks` **唯一确定** ⇒
    ///    同一条泳道在同一跳里只可能有一个值；
    /// 3. **不绕过平滑**：音频线程照旧走既有的 `yeban_engine::param` 目标表
    ///    （τ ≈ 5 ms 单极点）⇒ 本函数**不碰**引擎侧任何产线代码；
    /// 4. **换域**（槽位收的是**线性乘子**，见 `EngineEvent::SetParam` 的契约）：
    ///    `db_to_gain(自动化 dB) / db_to_gain(静态 dB)` —— 绝对值 ÷ 当前静态值。
    ///    `static_db` 非有限 ⇒ 静态增益为 0 ⇒ **直接取自动化绝对值**（R61-1）；
    ///    ⛔ 本函数绝不产出 `NaN`/`inf`（非有限或负的乘子一律**计数丢弃**）；
    /// 5. **不许静默丢**：`publish` 返回实际写入数，差额计进 `automation_dropped`，
    ///    并在下一跳自然重发（采样幂等）。读数见 [`Self::automation_counts`]。
    ///
    /// **为什么 60 Hz 够**（⚠ 改采样点的人先读这一段）：平滑时间常数 τ = 5 ms
    /// （`yeban_dsp::smoothing::DEFAULT_TIME_CONSTANT_S`），心跳 16.67 ms = **3.33 τ**
    /// ⇒ 每个新目标在下一跳之前收敛 `1 − e^(−3.33) ≈ 96.4 %` ⇒ 渲染参数以
    /// **≈5 ms 滞后 / 16.7 ms 阶梯**跟随曲线。60 Hz 的 Nyquist 是 30 Hz，而 5 ms
    /// 单极点拐点 ≈ 32 Hz ⇒ **保真上限 ≈ 10–15 Hz**：够推子曲线与渐强，
    /// **不够**音频速率调制（要更快就得移动采样点，那是另一条裁决）。
    ///
    /// 只处理 [`AutomationTarget::TrackVolume`]（音轨与主总线两个槽位）；
    /// `TrackPan` 由 P4 单独裁决（另票），这里**不**碰。
    ///
    /// ⚠ ⭐ **任务单 `#257` 对上面这条登记的修订（⭐ 只针对 `TrackPan` 那一支）**：
    /// ⭐ 原文**保留**（第 278 条：不删原文、不弱化原判据），但它已与代码**漂移** ——
    /// [`Self::publish_automation`] 的声相分支（`#250` 勘察点名的 `TrackPan` 采样段）
    /// **已经把 `TrackPan` 发布进引擎**：逐轨左/右**两条绝对增益**事件，值由同一个
    /// `centered_pan_gains` 与 `PanLaw::from_model(工程)` 算好（超越函数不进音频线程）。
    /// ⇒ “这里**不**碰 `TrackPan`”**不再成立**；`TrackVolume` 那一支没有改动。
    /// ⛔ 离线导出侧的声相自动化是**另一条**执行路径（`#257`，
    /// `yeban_render::automation::TrackPanAutomation`），两者共用同一条曲线、
    /// ⛔ 不共用执行。⚠ 母线仍被排除（引擎的声相表不含它）⇒ 原文的“主总线两个槽位”
    /// 只适用于 `TrackVolume`。
    ///
    /// ⚠ ⭐ **T-FIX-537 对上面这条登记的修订（⭐ 只改"母线声相"这一支）**：
    /// ⭐ “母线仍被排除”**不再成立**：声相分支现在也给母线下发两条**绝对**增益事件
    /// （槽位 `MASTER_PAN_LEFT/RIGHT_SLOT` = 6/7，实体 = 母线），引擎侧由
    /// `armed_master_pan_l/r` 平滑后施加在 3a'⁰（与静态主总线声相同一位置，推子之前）。
    /// 值仍由同一个 `centered_pan_gains` 算 ⇒ 同一 tick 的左右增益与离线
    /// `TrackPanAutomation` 的 `apply_pan_block` **逐位相同**。`TrackVolume` 那一支
    /// 没有改动；`unapplied_automation_lanes` 的 `TrackPan` 放行口径也因此从
    /// "声称已落地"变成了**真的已落地**（母线是最后一块）。
    ///
    /// ⚠ ⭐ **任务单 `#260` 对上面两条登记的修订（⭐ 只改"采样结构"，不改值）**：
    /// ⭐ `#257` 把 `TrackPan` 发布进了引擎，但它被**嵌在** `TrackVolume` 分支的
    /// `if let` **里面**（音量泳道缺失 ⇒ `continue` 把声相段一起跳过）⇒
    /// **只有声相泳道、没有音量泳道**的轨（demo 的贝斯轨就是）声相自动化**一条都不下发**。
    /// 本单把两块改成**并列的两个 `if let`**（见函数体注释 1 / 2）：
    /// * 声相不再依赖音量泳道，也不依赖"音量这一条有效"（无效音量只丢它自己）；
    /// * 两条都有泳道的轨：事件**条数、顺序、值**逐位不变（正对照）；
    /// * 每轨仍是**至多 3 条**（音量 1 ＋ 声相 2）⇒ [`Self::automation_batch_capacity`]
    ///   的 `PARAM_SLOTS * 3` = **48** 不需要变（48 = 16 条引擎槽位 × 3）；
    /// * ⛔ **没有第二份采样**：每条泳道仍然只调一次 `automation_value_at`，仍然只有
    ///   一个 `for track`、一次 `publish`、一份 `automation_project` 缓存；
    /// * `automation_unapplied`（`#259` 的 gauge）**一位不动**：它数的是"实时不执行"的
    ///   那几类目标，声相本来就不在其中。
    ///
    /// ⚠ ⭐ **任务单 `#261` 对上面三条登记的修订（⭐ 只加"第三块并列采样"）**：
    /// ⭐ `SendGain` 泳道**不再只在导出里生效** —— 实时引擎有了**逐边发送量槽位**
    /// （`yeban_engine::param::SEND_GAIN_SLOT = 4`，容量 `SEND_SLOTS = 64`）。
    /// 本函数为**每一对 (轨, 边)** 下发至多一条事件，地址的 `entity` 是**边身份**
    /// （⛔ 不是轨身份）⇒ 同一条轨的发送边与直连边各自独立。
    /// * 换域是**绝对值**（裁决 2）：`db_to_gain(自动化 dB)`，⛔ 不除以静态边增益
    ///   （与声相两条绝对增益同一条口径；音量那一支的"÷ 静态值"是针对**乘子**语义的）；
    /// * `read_enabled:false` ⇒ 不发（裁决 4）；
    /// * 边在实时侧没有落点（不存在 / 侧链 / 源是母线 / 源不是可渲染音轨）⇒ 不发，
    ///   由 [`unapplied_automation_lanes`] 计数（与声相跳过母线同一条先例）。
    ///
    /// 一跳最多下发的自动化事件数：**每条轨 3 条 ＋ 每条可寻址的 `SendGain` 边 1 条
    /// ＋ 每条轨的 `output_gain_db` 落点 1 条**（⭐ S1 第一片）。
    ///
    /// ⛔ 不用 [`PARAM_SLOTS`] 当上限：那个数是**引擎参数表的槽位数**（每条轨一个增益槽位）。
    /// 声相与发送量走引擎里**另外两条独立通路**（`rt.rs` 的逐轨声相平滑对 ／ 逐边发送量
    /// 武装表），不占参数表的槽位 ⇒ 批次可以更大。**每跳仍然只有一次 `publish`
    /// （一条批）**，这条纪律不变。
    ///
    /// 容量 = `PARAM_SLOTS × 3 ＋ SEND_SLOTS ＋ PARAM_SLOTS` = **128**：
    /// 前半是"音量 1 ＋ 声相 2"（每条引擎轨），中半是**引擎发送量表的行数上限**
    /// （`SendGain` 事件最多只对表里的边有落点），后 `PARAM_SLOTS` 是**通道条落点**
    /// （一条轨只有一个通道条来源 ⇒ 每轨至多一条）。⚠ 同一台设备上用**多个拼写**
    /// 各开一条泳道（`output_gain_db` 与 `fader_db` 并存）这类畸形工程会超出上限
    /// ⇒ 超过的部分逐条计进 `automation_dropped`（⛔ 不静默），与发送量那半条同口径。
    const fn automation_batch_capacity() -> usize {
        PARAM_SLOTS * 3 + SEND_SLOTS + PARAM_SLOTS
    }

    /// **把工程里的自动化泳道采样成 `SetParam` 事件并下发**（裁决 R55／R68／P4=(b)）。
    ///
    /// * **采样时点** = [`Self::transport`] 的 `position_ticks`（RT→UI 镜面 = **音频时钟**）
    ///   ⇒ 没有任何墙钟输入，同一个时点给出同一批值（幂等）；
    /// * **工程缓存**：`Some(project)` 更新缓存，`None` 跳用缓存 —— 生产的 16 ms 定时器
    ///   只在"标记变了"的那一跳才 `try_project()`（成本契约），⛔ 采样**不得**挂在入参上；
    /// * 一条轨最多 **3** 条事件：音量 1 条 + 声相 2 条（左/右**绝对**增益，语义是**替换**）；
    ///   ⭐ **`#261`**：另外每一条**有实时落点**的 `SendGain` 边再加 1 条（见下第三块）；
    ///   ⭐ **S1 第一片**：再加**至多 1 条** `output_gain_db`（见下第四块，谓词与
    ///   [`unapplied_automation_lanes`] 共用 ⇒ 没有落点的一条都不发）；
    /// * ⭐ **`#260`**：音量与声相是**两块并列的采样**（各自独立的 `if let`）⇒
    ///   只有声相泳道（或只有音量泳道）的轨也各自下发；⛔ 声相**不**因音量泳道缺失 /
    ///   关闭 / 这一跳没有值 / 值非法而被跳过（修前正是那样，`continue` 跳过了整段）；
    /// * 声相值由引擎公开的 [`centered_pan_gains`] 与 [`PanLaw::from_model`] 在**控制侧**
    ///   算好（超越函数⛔ 不进音频线程），并 `max(0.0)` 钳位（硬右的左增益实测是负的）；
    /// * 返回**实际写入**的事件条数（没写进去的记进 [`Self::automation_counts`] 的第二个数）。
    ///   ⛔ **不加 `#[must_use]`**：生产调用点（`host.rs` 的 `tick`）刻意忽略返回值，
    ///   加了会在 `-D warnings` 下把整条腿弄红。
    /// * ⭐ **`#259`**：每跳还重采一次**实时引擎不执行**的泳道数（本单只点名 `SendGain`，
    ///   顺带按目标分开数 `DeviceParam` / `Macro`），存进 [`Self::automation_unapplied`]；
    ///   它**不产生任何事件**、⛔ 不改一个音频字节。
    pub fn publish_automation(&mut self, project: Option<&YebanProjectV1>) -> usize {
        // **工程缓存（R68 修的那一处）**：生产路径只在"标记变了"的那一跳才 `try_project()`
        // ⇒ 其余各跳传的是 `None`。若采样直接挂在入参上，自动化就**只在工程改动的那一跳
        // 生效** —— 那不是"没采集"，是**静默丢失**。因此：`Some(..)` 时更新缓存，
        // 之后每一跳都用缓存里的那一份采样（克隆仍只发生在本来就克隆的那一跳）。
        if let Some(project) = project {
            self.automation_project = Some(project.clone());
            // 工程可能改了 ⇒ 上次写进去的值可能已过期，下一批全量重发（去重缓存清掉）。
            self.automation_last_values.clear();
        }
        let Some(project) = self.automation_project.as_ref() else {
            // 没有工程缓存 ⇒ 没有泳道可数（把读数归零，⛔ 不留下上一份工程的旧值）。
            self.automation_unapplied = UnappliedAutomationLanes::default();
            return 0;
        };
        // ⭐ `#259`：先数"这一份工程里实时引擎**不执行**的泳道"（gauge，每跳重采）。
        // 它与下面的采样循环是两个问题：采样循环只发**落地了的**两条目标；
        // 这里数的是**没有落点**的那几条 —— 数出来才有读数，⛔ 不是静默跳过。
        self.automation_unapplied = unapplied_automation_lanes(project);
        let tick = self.transport().position_ticks;
        let batch_capacity = Self::automation_batch_capacity();
        // ⚠ `vec!` 而不是定长栈数组：`PARAM_SLOTS` 随声部槽一起从 16 提到 1024
        // ⇒ 容量 4160 项，栈上放不下（也不该放：本函数跑在 UI 定时器上，
        // ⛔ 不是音频线程 [MUST-GATE-001]）。分配一次，与批的生命周期同长。
        let mut batch = vec![EngineEvent::Idle; batch_capacity];
        let mut len = 0usize;
        let mut dropped = 0u64;
        for track in project.tracks.values() {
            // ---- 1. 音量（`TrackVolume`，每条轨**至多 1 条**事件）----
            //
            // ⚠ ⭐ **`#260`：这是两个并列的块，不是一个嵌套的块。**
            // 修前声相段（下一段）写在这个块**里面**（在 `let Some(lane) = … else { continue }`
            // 之后）⇒ "只有声相泳道、没有音量泳道"的轨被 `continue` 整段跳过
            // ⇒ 声相自动化**一条都不下发**。两块现在各自独立 `if let`：互不依赖。
            // ⛔ 也**不**用 `continue` 表达"这一条无效"（那会顺带跳过声相）：
            // 音量这一条只丢它自己，声相照旧采样。每轨最多仍是 **3** 条
            // （音量 1 ＋ 声相 2）⇒ [`Self::automation_batch_capacity`] 的 48 不变。
            // ⭐ T-FIX-2012325：音量取**合成值**（本泳道＋宏级联偏移；无泳道但有级联
            // 时基值 = 静态推子）—— 与离线 `TrackGainAutomation::composed_db_at`
            // 同一条公式 ⇒ 含宏自动化的工程监听与导出同一值。
            let volume_target = AutomationTarget::TrackVolume { track_id: track.id };
            if let (Some(automated_db), _) =
                realtime_composed_value_at(project, &volume_target, tick)
            {
                let static_gain = db_to_gain(track.volume_db);
                let gain = if static_gain.is_finite() && static_gain > 0.0 {
                    db_to_gain(automated_db) / static_gain
                } else {
                    // R61-1：静态不可闻（非有限 / 0）⇒ 直接用自动化的绝对值。
                    db_to_gain(automated_db)
                };
                // 无效值（非有限 / 负）与"批满了"都只丢这一条 ⇒ 合成一个条件
                // （⛔ 两个相同的分支会被 `clippy::if_same_then_else` 判红）。
                if !gain.is_finite() || gain < 0.0 || len == batch_capacity {
                    dropped += 1;
                } else {
                    let slot = if track.id == project.master_bus_track_id {
                        MASTER_GAIN_SLOT
                    } else {
                        TRACK_GAIN_SLOT
                    };
                    batch[len] = EngineEvent::SetParam {
                        target: ParamAddress::new(track.id, slot),
                        value: gain,
                    };
                    len += 1;
                }
            }

            // ---- 2. 声相（裁决 P4=(b)）：一条轨**两条**事件（左 / 右**绝对**增益）----
            //
            // 语义是**替换**：泳道给的是声相位置，这里的 `centered_pan_gains` 就是引擎在
            // 快照边界用的同一个公开函数（同一个衰减律，`PanLaw::from_model(工程)`
            // ⇒ `pan == 0` 逐位 `(1, 1)`，`pan != 0` 走曲线）⇒ 值域与引擎内部一致，
            // ⛔ 不做任何分量相除。
            // ⭐ `#300`：修前这里用**裸** `pan_gains` ⇒ 自动化经过 `pan == 0` 时发
            // `0.707/0.707`，而源侧静态已是 `(1, 1)` / 离线自动化也是 `(1, 1)`
            // ⇒ "自动化过中心"仍差 3 dB。现在两条腿共用同一条落点规则。
            // ⭐ T-FIX-537：母线**也**进声相（修前这里跳过它 ⇒ 实时监听静默丢声相，
            // 而离线导出经 `TrackPanAutomation` 有落点）。母线用**自己的一对槽位**
            // （`MASTER_PAN_LEFT/RIGHT_SLOT` = 6/7）：引擎的逐轨声相表
            // （`armed_pan_gains`）明确排除母线，母线声相是**母线级**的一级，
            // 落点在 3a'⁰（与静态主总线声相同一位置，推子之前）；两条事件的**值**
            // 与逐轨声相同一个公式（`centered_pan_gains`，`pan == 0 ⇒ (1, 1)`）
            // ⇒ 同一 tick 的左右增益与离线 `apply_pan_block` 逐位相同。
            // 槽位号与实体**不通用**（单一归属：串用一律未映射）：逐轨走 2/3，母线走 6/7。
            // ⭐ `#260`：这一段**不再**嵌在音量块里（见上）—— 没有音量泳道也照样采样。
            let (left_slot, right_slot) = if track.id == project.master_bus_track_id {
                (MASTER_PAN_LEFT_SLOT, MASTER_PAN_RIGHT_SLOT)
            } else {
                (TRACK_PAN_LEFT_SLOT, TRACK_PAN_RIGHT_SLOT)
            };
            {
                let pan_target = AutomationTarget::TrackPan { track_id: track.id };
                if let (Some(pan), has_cascade) =
                    realtime_composed_value_at(project, &pan_target, tick)
                {
                    // ⭐ T-FIX-2012325：有宏级联时把声相钳到 `-1.0..=1.0`（与离线
                    // `composed_pan_at` 同一条钳制；无级联时不碰既有泳道的值）。
                    let pan = if has_cascade {
                        pan.clamp(-1.0, 1.0)
                    } else {
                        pan
                    };
                    let (left, right) =
                        centered_pan_gains(pan, PanLaw::from_model(project.audio_config.pan_law));
                    // ⚠ **必须 clamp 到 `>= 0`**：硬右时曲线左增益实测是
                    // `-4.371139e-8`（f32 的 `π/2` 不精确，见 `mixer` 的端点判据）⇒
                    // 不 clamp 会被引擎"有限且非负"的值规则拒掉（静默丢失）。
                    for (slot, value) in [(left_slot, left.max(0.0)), (right_slot, right.max(0.0))]
                    {
                        if !value.is_finite() || len == batch_capacity {
                            dropped += 1;
                            continue;
                        }
                        batch[len] = EngineEvent::SetParam {
                            target: ParamAddress::new(track.id, slot),
                            value,
                        };
                        len += 1;
                    }
                }
            }

            // ---- 3. ⭐ 发送量（`SendGain`，任务单 `#261`）：**每对 (轨, 边) 一条** ----
            //
            // 地址的 `entity` 是**边身份**（⛔ 不是轨身份）—— 实时侧的武装表按边开槽，
            // 所以"同一条轨的发送边与直连边"是两条独立的自动化通路（`#258` 的否决判据）。
            //
            // **换域**（与音量那一支**不同**）：本槽位收的是**线性绝对增益**
            // ⇒ 直接 `db_to_gain(自动化 dB)`，⛔ **不除以**静态边增益。
            // 理由：静态边增益在实时侧是"武装时的吸附点"（`snap_to`），
            // 而 `SendGain` 泳道表达的就是"这条发送量应该是多少"（绝对值）
            // —— 与声相两条绝对增益同一条口径（裁决 2）。
            //
            // `read_enabled:false` ⇒ **不发**（等于没有这条泳道 ⇒ 引擎保持静态边增益，裁决 4）。
            //
            // ⚠ 与声相跳过母线**同一条先例**：边在实时侧没有落点（不存在 / 侧链 /
            // 源是母线 / 源不是可渲染音轨）时**不发** —— 否则每一跳都会产生一条被判
            // `Unmapped` 的事件（读数上像缺陷）。这类泳道由
            // [`unapplied_automation_lanes`] 的 `send_gain` 计数（**不静默**）。
            for lane in track.automation_lanes.values() {
                let AutomationTarget::SendGain { edge_id, .. } = lane.target else {
                    continue;
                };
                if !lane.read_enabled || !send_gain_lands(project, edge_id) {
                    continue;
                }
                // ⭐ T-FIX-2012325：发送量取合成值（本泳道＋宏级联偏移）。
                let Some(automated_db) = realtime_composed_value_at(project, &lane.target, tick).0
                else {
                    continue;
                };
                // **绝对值**（裁决 2）：音频线程只乘、无除法。
                let value = db_to_gain(automated_db);
                if !value.is_finite() || value < 0.0 || len == batch_capacity {
                    dropped += 1;
                    continue;
                }
                batch[len] = EngineEvent::SetParam {
                    target: ParamAddress::new(edge_id, SEND_GAIN_SLOT),
                    value,
                };
                len += 1;
            }

            // ---- 4. ⭐ 设备参数 `output_gain_db`（S1 第一片）：**每轨至多一条** ----
            //
            // 地址的 `entity` 是**轨身份**（与音量／声相同；实时侧的通道条武装表
            // `armed_strips` 正是按轨查的），槽位 [`STRIP_OUTPUT_GAIN_SLOT`] = 5。
            //
            // **换域 = 绝对值**（与发送量 `#261` 同一条口径，⛔ 不是音量的"÷ 静态值"）：
            // `value = db_to_gain(sanitised_output_gain_db(自动化 dB))`。
            // 先钳制再换算，用的正是**离线渲染那一次**钳制
            // （`StripField::sanitise` → `ChannelStripParams::sanitised`）与**同一个**
            // `db_to_gain`（引擎转发的那份就是 `yeban_dsp::math::db_to_gain`，
            // 由 `the_forwarded_db_to_gain_is_literally_the_dsp_function` 钉住）
            // ⇒ 监听的 `10^(db/20)` 与导出的 `10^(db/20)` **逐位相同**。
            // ⚠ 换算与钳制都发生在**控制侧**：超越函数⛔ 不进音频线程
            // （[ADR-0001 D32]，与声相 `(左, 右)` 增益同一条纪律）。
            //
            // 落点条件（谓词与 [`unapplied_automation_lanes`] **同一个函数**）：
            // 名字被离线的拼写表认成 `OutputGainDb` ＋ `slot_index` 指的就是该轨
            // **通道条来源**那台设备 ⇒ 不满足就**不发**（不发＝没有落点＝计数，
            // ⛔ 不是发一条让引擎判 `Unmapped` 的假事件）。
            // `read_enabled:false` ⇒ 不发（与音量／声相／发送量同一条裁决 4）。
            for lane in track.automation_lanes.values() {
                let AutomationTarget::DeviceParam {
                    track_id: lane_track,
                    slot_index,
                    param_index,
                } = lane.target
                else {
                    continue;
                };
                if !lane.read_enabled
                    || !strip_output_gain_lands(project, lane_track, slot_index, param_index)
                {
                    continue;
                }
                // ⭐ T-FIX-2012325：设备参数取合成值（本泳道＋宏级联偏移）。
                let Some(automated_db) = realtime_composed_value_at(project, &lane.target, tick).0
                else {
                    continue;
                };
                // **先钳制后换算**（与离线同一次 `sanitised()`）⇒ 非有限 / 越界的值
                // 归到器件的合法域，永远不会把一个 `NaN` 送进音频线程。
                let value = db_to_gain(sanitised_output_gain_db(automated_db));
                if !value.is_finite() || value < 0.0 || len == batch_capacity {
                    // 前两个条件在钳制后**不该**成立（`db_to_gain` 有限域内产出正值）
                    // ⇒ 留作值规则的最后一道，与发送量逐字同形；第三个是批满。
                    dropped += 1;
                    continue;
                }
                batch[len] = EngineEvent::SetParam {
                    target: ParamAddress::new(lane_track, STRIP_OUTPUT_GAIN_SLOT),
                    value,
                };
                len += 1;
            }
        }
        // ---- 5. ⭐ 宏级联独占目标（T-FIX-2012325）：没有自己泳道的 `SendGain` /
        // `DeviceParam` 目标 —— 离线按静态值＋级联偏移求值，实时也要下发同一值。
        // 有自己泳道的目标已在上面 3/4 节里处理（⛔ 不重发）；`TrackVolume` /
        // `TrackPan` 的独占目标已在 1/2 节里处理（那两节按轨走，合成值 helper
        // 已含"无泳道但有级联"一支）。本节只枚举映射表（`BTreeSet` 一次分配，
        // 与本函数已有的 `vec!` 批同在 UI 定时器上，⛔ 不进音频线程）。
        for target in yeban_render::automation::macro_mapped_targets(project) {
            // 有本泳道 ⇒ 1–4 节已处理；无本泳道才走这里。
            if project.automation_lane(&target).is_some() {
                continue;
            }
            match target {
                AutomationTarget::SendGain { edge_id, .. } => {
                    if !send_gain_lands(project, edge_id) {
                        continue;
                    }
                    let Some(automated_db) = realtime_composed_value_at(project, &target, tick).0
                    else {
                        continue;
                    };
                    // **绝对值**（与第 3 节同一口径）：音频线程只乘、无除法。
                    let value = db_to_gain(automated_db);
                    if !value.is_finite() || value < 0.0 || len == batch_capacity {
                        dropped += 1;
                        continue;
                    }
                    batch[len] = EngineEvent::SetParam {
                        target: ParamAddress::new(edge_id, SEND_GAIN_SLOT),
                        value,
                    };
                    len += 1;
                }
                AutomationTarget::DeviceParam {
                    track_id,
                    slot_index,
                    param_index,
                } => {
                    if !strip_output_gain_lands(project, track_id, slot_index, param_index) {
                        continue;
                    }
                    let Some(automated_db) = realtime_composed_value_at(project, &target, tick).0
                    else {
                        continue;
                    };
                    // **先钳制后换算**（与第 4 节同一口径）。
                    let value = db_to_gain(sanitised_output_gain_db(automated_db));
                    if !value.is_finite() || value < 0.0 || len == batch_capacity {
                        dropped += 1;
                        continue;
                    }
                    batch[len] = EngineEvent::SetParam {
                        target: ParamAddress::new(track_id, STRIP_OUTPUT_GAIN_SLOT),
                        value,
                    };
                    len += 1;
                }
                // `TrackVolume` / `TrackPan` 的独占目标已在 1/2 节处理；
                // `Macro` / `MidiCc` 目标在实时侧没有落点。
                _ => {}
            }
        }
        // ⭐ 去重：采样是位置的纯函数 ⇒ 停住时每一跳都是同一批值。原样重发会把 256 条
        // 的环在约 1 s 内灌满，之后走带命令一条都写不进去（控制面驱动下走带永久失灵，
        // 实测见 `automation_lanes_are_sampled_from_the_audio_clock_and_published`）。
        // 只留与上次成功写入不同的条目；写失败的条目不进缓存，下一跳重发。
        let mut kept = 0usize;
        for i in 0..len {
            let keep = match batch[i] {
                EngineEvent::SetParam { target, value } => !self
                    .automation_last_values
                    .iter()
                    .any(|(t, v)| *t == target && *v == value),
                _ => true,
            };
            if keep {
                batch[kept] = batch[i];
                kept += 1;
            }
        }
        len = kept;
        let written = if len == 0 {
            0
        } else {
            self.events
                .as_mut()
                .map_or(0, |sender| sender.publish(&batch[..len]))
        };
        // 只把**真的写进去**的前 `written` 条记进缓存（`publish` 写的是前缀；没写进去
        // 的下一跳重发 —— 与 `automation_dropped` 同一口径）。
        for event in &batch[..written] {
            if let EngineEvent::SetParam { target, value } = event {
                match self
                    .automation_last_values
                    .iter_mut()
                    .find(|(t, _)| *t == *target)
                {
                    Some(slot) => slot.1 = *value,
                    None => self.automation_last_values.push((*target, *value)),
                }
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

    /// 最近一份工程缓存（`automation_project` 字段）的**只读**句柄。
    ///
    /// 谁在读：`host::ProductionLoop::tick` —— 走带推进的那一跳要把自动化泳道的
    /// 「当前值」标签跟到播放头，而那一跳拿不到工程（生产路径只在标记变了的那一跳
    /// `try_project()`）。⛔ 这不是第二份缓存：读的就是 [`Self::publish_automation`]
    /// 留下的那一份，克隆次数与既有成本契约一位不变。
    #[must_use]
    pub fn automation_project(&self) -> Option<&YebanProjectV1> {
        self.automation_project.as_ref()
    }

    /// ⭐ **`#259` 的读数**：最近一跳**实时引擎不执行**的自动化泳道**总数**（gauge）。
    ///
    /// ⚠ 与 [`Self::automation_counts`] 的**形状不同**：那两个是**累计事件条数**
    /// （写进 SPSC / 丢弃），这个是**当前工程里没落地的泳道条数** —— 每跳重采、
    /// ⛔ 不累加。理由见 [`UnappliedAutomationLanes`]：60 Hz 的累计计数读不出"有几条"。
    ///
    /// 没有工程缓存（还没有调用过 `publish_automation(Some(..))`）时是 `0`。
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
    ///
    /// 判据与诊断的读口。音频线程走的仍然是
    /// [`yeban_engine::snapshot::SnapshotReader::begin_block`] —— 本函数不参与那条路径。
    #[must_use]
    pub fn current_snapshot(&self) -> Option<std::sync::Arc<EngineSnapshot>> {
        self.slot.as_ref().map(|slot| slot.current())
    }

    /// 引擎累计统计（没有引擎时 `None`）。
    ///
    /// `EngineStats::snapshot_switches` 是"音频读路径真的换了快照"的见证
    /// （它是 `SnapshotReader::begin_block` 里计的数）。
    ///
    /// ⭐ **stage 25 起设备腿也读得到**：控制驱动（`runtime` 在手里）读同线程的
    /// [`EngineRuntime::stats`]；设备腿（运行时在 cpal 回调线程上）读
    /// [`yeban_engine::stats_mirror::EngineStatsMirror`] —— 那一份**不是**第二份统计，
    /// 就是引擎每量子 `publish` 出来的同一批读数（见 `stats_mirror` 模块文档）。
    ///
    /// ⛔ 没有引擎时仍然是 `None`（不编造冷值）。
    #[must_use]
    pub fn engine_stats(&self) -> Option<EngineStats> {
        if let Some(runtime) = self.runtime.as_deref() {
            return Some(runtime.stats());
        }
        self.stats_mirror.as_ref().map(|mirror| mirror.read())
    }

    // -----------------------------------------------------------------------
    // 走带（`line/transport-engine`）
    // -----------------------------------------------------------------------

    /// ⭐ **stage 25**：**app 侧性能台账的一行**（引擎健康读数的唯一消费口径）。
    ///
    /// 为什么要有它（⛔ 不是"再数一遍"）：引擎侧 `EngineStats` 的字段已经很多，
    /// 而界面 / 诊断包 / 外部工具真正关心的是**这七个数**：量子数、分声道渲染帧数、
    /// 总线插入链帧数、通道条插入链帧数、PDC 对齐帧数、PDC 链补偿峰值与吃到补偿的节点数。
    /// 这里做的是**同一份读数的搬运**（`engine_stats()` ＋ 快照里的 `PdcPlan`），
    /// 一个数都不由 app 自己推算。
    ///
    /// 三条 newer 读数（`stereo_track_frames` / `bus_insert_frames` /
    /// `pdc_chain_compensation_max`）在 stage 18／20／21 才进引擎、在 stage 25 才
    /// **接到 app**：之前它们只在引擎内部数着，控制面（含设备腿）完全看不见。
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
                // `chain_compensations()` 是 `(节点, 补偿量)` 的迭代器（不是 `&BTreeMap`）。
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
        })
    }

    /// 当前走带读数（**来自引擎**；还没有引擎时是中性冷值）。
    ///
    /// 它读的是 [`TransportMirror`]（原子 seqlock），不是界面自己的状态 ——
    /// "播放中"这个显示值只有一个事实源。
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
    /// **同一个** `Arc`）。
    ///
    /// 控制线程经它写开关（原子）；实时线程经运行时里那一份读。设备腿上运行时
    /// 归 cpal 回调线程所有时，这份句柄仍可写。
    #[must_use]
    pub fn monitor_controls(&self) -> std::sync::Arc<MonitorControls> {
        std::sync::Arc::clone(&self.monitor_controls)
    }

    /// 当前这一代运行时里的 MIDI CC 会话表快照（控制驱动腿可读；设备腿为 `None`）。
    ///
    /// 只服务诊断与判据：读的是**引擎真的持有的表**，⛔ 不是宿主镜面 —— 换代交接
    /// 丢了就能看见 `None`（T-FIX-2003135）。
    #[must_use]
    pub fn engine_control_change(&self) -> Option<ControlChangeState> {
        self.runtime
            .as_ref()
            .map(|runtime| runtime.control_change_state())
    }

    /// DIM 开关写进引擎（控制室回调的落点；`&self` 即可 —— 原子，⛔ 不需要
    /// 运行时在控制线程手里）。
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

    /// 监听总线选择写进引擎（MON A/B 回调的落点；`&self` 即可 —— 原子，⛔ 不需要
    /// 运行时在控制线程手里；设备腿上也生效）。
    pub fn set_monitor_bus(&self, bus: MonitorBus) {
        self.monitor_controls.set_bus(bus);
    }

    /// 当前选中的监听总线（控制面读口）。
    #[must_use]
    pub fn monitor_bus(&self) -> MonitorBus {
        self.monitor_controls.bus()
    }

    /// 某路监听总线的增益 trim 写进引擎（校准口；当前 UI 未暴露，由判据与后续
    /// 校准面调用；非法值由 `MonitorControls` 钳到安全值）。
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

    /// 输入监听开关的共享句柄（T-FIX-2005372；与 `EngineRuntime` 里那一份是
    /// **同一个** `Arc`）。
    ///
    /// 控制线程经它写开关（原子）；实时线程经运行时里那一份读。设备腿上运行时
    /// 归 cpal 回调线程所有时，这份句柄仍可写。
    #[must_use]
    pub fn input_monitor_controls(&self) -> std::sync::Arc<InputMonitorControls> {
        std::sync::Arc::clone(&self.input_monitor_controls)
    }

    /// 输入监听交接的抽头（T-FIX-2005449；录音接线读它，见 `host.rs` 的默认接线）。
    ///
    /// `None` = 经 `Default` 直接构造的宿主（判据用）⇒ 录音接线走旧工厂。
    #[must_use]
    pub fn input_monitor_tap(&self) -> Option<std::sync::Arc<InputMonitorTap>> {
        self.input_monitor_tap.as_ref().map(std::sync::Arc::clone)
    }

    /// 把输入监听交接面装进新一代运行时（T-FIX-2005449）。
    ///
    /// 在 `reload` / `open_device_on` 里、`sync_input_monitor_controls` 之后、
    /// 运行时被 move 走（装机 / 交给设备回调）之前调。顺序：
    ///
    /// 1. 旧运行时在手（控制驱动换代）⇒ 把它的交接件取回来（消费端 + 退役生产端
    ///    + 暂存的新／旧接收端），再把**已装的**接收端也取回来；
    /// 2. 已装的先重投（它最旧），暂存的后重投（它最新 ⇒ 安装时"最新者胜"），
    ///    投不进去（交接环满）⇒ 抽头暂存它，`next_block` 与心跳里重试 ——
    ///    重投失败**不**让换代失败；
    /// 3. 旧运行时的暂存退役接收端 ⇒ 在控制线程上直接释放（合法 —— 那就是
    ///    退役队列的本职；只在它真的出现时打一行 `eprintln`，因为它意味着
    ///    换代那一刻退役环是满的）；
    /// 4. 把（取回的或宿主持有的）消费端 + 退役生产端装进新运行时。
    ///
    /// 设备腿换代（`self.runtime` 是 `None`）⇒ 第 1 步取不到旧运行时：旧设备腿
    /// 的接收端随 `close_device()` 在**后端线程**上释放（合法，⛔ 不是 RT 线程），
    /// 监听在下一次流打开／重建时经抽头重新投递 —— 生产端自己的
    /// `dropped_frames` 计数是响亮的信号（环的消费端没了 ⇒ 推入失败计数涨）。
    fn carry_input_monitor_handover(&mut self, runtime: &mut EngineRuntime) {
        // 1. 旧运行时在手（控制驱动换代）⇒ 取回交接件 + 已装的接收端。
        //    （`take_input_monitor_handover` 返回 `None` ⇒ 旧运行时没装过交接面。）
        let (mut handover, installed) = match self.runtime.as_mut() {
            Some(old) => (
                old.take_input_monitor_handover(),
                old.take_input_monitor_receiver(),
            ),
            None => (None, None),
        };
        // 2. 已装的先重投，暂存的后重投（最新者胜）。
        //    （没有抽头 ⇒ 取回的接收端在这里被丢 —— 控制线程，合法；产品里
        //    没抽头就不会有人装过接收端，这条路只在判据的直接 attach 下出现。）
        if let Some(tap) = self.input_monitor_tap.as_ref() {
            if let Some(receiver) = installed {
                tap.offer(receiver);
            }
            if let Some(staged) = handover.as_mut().and_then(|carry| carry.staged.take()) {
                tap.offer(staged);
            }
        }
        // 3. 旧运行时的暂存退役接收端 ⇒ 控制线程上直接释放（只在出现时打一行）。
        if let Some(pending) = handover
            .as_mut()
            .and_then(|carry| carry.pending_retire.take())
        {
            eprintln!(
                "INPUT-MONITOR-HANDOVER direction=control action=drop-pending-retire reason=retire-ring-full-at-reload"
            );
            drop(pending);
        }
        // 4. 把（取回的或宿主持有的）交接件装进新运行时。
        //    （宿主字段在这里被 `take()` 消费 —— 它们现在活在新运行时里；
        //    下一次换代从那一代运行时取回。）
        let (consumer, retire) = match handover {
            Some(carry) => (Some(carry.consumer), Some(carry.retire)),
            None => (
                self.input_monitor_handover_consumer.take(),
                self.input_monitor_retire_producer.take(),
            ),
        };
        if let (Some(consumer), Some(retire)) = (consumer, retire) {
            runtime.attach_input_monitor_handover(consumer, retire);
        }
    }

    /// 输入监听总开关写进引擎（监听面板回调的落点；`&self` 即可 —— 原子，⛔ 不需要
    /// 运行时在控制线程手里；设备腿上也生效）。关 ⇒ 监听不出声（判据 IM2）。
    pub fn set_input_monitor_enabled(&self, enabled: bool) {
        self.input_monitor_controls.set_enabled(enabled);
    }

    /// 输入监听武装写进引擎（监听面板回调的落点）。未武装 ⇒ 监听不出声（判据 IM3）。
    pub fn set_input_monitor_armed(&self, armed: bool) {
        self.input_monitor_controls.set_armed(armed);
    }

    /// 输入监听增益写进引擎（监听面板回调的落点；非法值由 `InputMonitorControls`
    /// 钳到安全值；判据 IM6）。
    pub fn set_input_monitor_gain(&self, gain: f32) {
        self.input_monitor_controls.set_gain(gain);
    }

    /// 输入设备丢失标志写进引擎（输入侧端点看护的落点；置位 ⇒ 监听静默 ＋ 状态
    /// `DeviceLost`，判据 IM5；恢复由拆分 A 的恢复面清掉）。
    pub fn set_input_monitor_device_lost(&self, lost: bool) {
        self.input_monitor_controls.set_device_lost(lost);
    }

    /// 输入监听的状态（控制面读口；开关态的镜像）。
    ///
    /// ⚠ 这是**开关态**的读口：`Active` 只表示“开关开 ＋ 已武装 ＋ 未丢设备”，
    /// 不保证真有声 —— 接收端未装时运行时里的状态是 `Idle`（判据 IM7；运行时的
    /// [`EngineRuntime::input_monitor_status`] 才是含接收端的权威读口）。
    #[must_use]
    pub fn input_monitor_status(&self) -> InputMonitorStatus {
        self.input_monitor_controls.status()
    }

    /// 把宿主记住的监听开关拷进新运行时的那一份，并把宿主的句柄换成新运行时的
    /// 那一份（T-FIX-2005372；与 [`Self::sync_monitor_controls`] 同一条镜面纪律）。
    ///
    /// 必须在运行时被 move 走（装机 / 交给设备回调）**之前**调：之后控制面就再也
    /// 拿不到 `&mut EngineRuntime` 了。换代不静默归零：用户开着监听换工程 / 换
    /// 设备，监听仍是开的（与界面属性一致）。
    fn sync_input_monitor_controls(&mut self, runtime: &EngineRuntime) {
        let controls = std::sync::Arc::clone(runtime.input_monitor_controls());
        controls.copy_from(&self.input_monitor_controls);
        self.input_monitor_controls = controls;
        // ⭐ T-FIX-2005449：抽头跟上新 Arc —— 之后建的监听抽头对用新 Arc 的
        // 开关值（旧 Arc 上的写入再也到不了引擎）。
        if let Some(tap) = self.input_monitor_tap.as_ref() {
            tap.set_controls(std::sync::Arc::clone(&self.input_monitor_controls));
        }
    }

    /// 把宿主记住的监听开关拷进新运行时的那一份，并把宿主的句柄换成新运行时的
    /// 那一份（T-FIX-190；与 `transport_mirror` 的"构造期克隆"同一条镜面纪律）。
    ///
    /// 必须在运行时被 move 走（装机 / 交给设备回调）**之前**调：之后控制面就再也
    /// 拿不到 `&mut EngineRuntime` 了。换代不静默归零：用户开着 DIM 换工程 / 换
    /// 设备，DIM 仍是开的（与界面属性一致）。
    fn sync_monitor_controls(&mut self, runtime: &EngineRuntime) {
        let controls = std::sync::Arc::clone(runtime.monitor_controls());
        controls.copy_from(&self.monitor_controls);
        self.monitor_controls = controls;
    }

    /// 把宿主记住的频段独奏 desired 值重新 apply 到新运行时（T-FIX-2003136）。
    ///
    /// 必须在运行时被 move 走之前调：`reload` 与 `open_device_on` 都会造一份新的
    /// `EngineRuntime`，它的 `band_solo` 构造期未激活；不在这里交接，滤波器会被
    /// 静默清空而界面仍显示独奏。与 `monitor_controls` 同一条"换代不静默归零"纪律。
    fn restore_band_solo(&self, runtime: &mut EngineRuntime) {
        runtime.set_band_solo(self.desired_band_solo);
    }

    /// 是否有一代活着的引擎（走带命令只有在这种情况下才发得出去）。
    ///
    /// ⚠ 设备腿活跃时 `runtime` 是 `None`（它在 cpal 回调线程上），因此这里的判据
    /// **不能**只看 `runtime` —— 否则"接了声卡"会让走带整体失能。
    #[must_use]
    pub fn transport_ready(&self) -> bool {
        self.has_engine() && self.events.is_some()
    }

    /// 发一批走带命令，返回**命令应用之后**的读数。
    ///
    /// 为什么"发完还要让边界到来"：命令是在**量子边界**由实时侧出队应用的
    /// （`EngineRuntime::render_block` 第 1 步）。没有设备回调时，唯一让边界到来的
    /// 方式就是控制面显式推量子。
    ///
    /// 两种驱动形态在这里**分开**（本票新增；见模块文档的形态表）：
    ///
    /// | 形态 | 让命令生效的方式 | `quanta_pumped` |
    /// | :--- | :--- | :--- |
    /// | 控制驱动（无声卡 / 开设备失败） | 控制面 `pump(1)`（既有形态，一位没变） | `1` |
    /// | 设备腿（有声卡） | **设备回调**在下一个块边界出队（等 `commands_applied` 前进） | `0` |
    ///
    /// 设备腿那一支**必须等确认**：不等就会把"命令之前"的状态画回界面（UI 的假读数）。
    /// 等待是**有界的**（[`DEVICE_COMMAND_TIMEOUT`]，250 ms ≈ 回调周期的 25–80 倍），
    /// 超时**不换来源**，如实返回引擎此刻的读数。
    ///
    /// 控制驱动的**已知代价**：走带位置会因此前进一个运行时量子（128 帧）—— 那是
    /// "没有声卡"形态的代价，不是走带的语义。设备腿形态没有这个代价（推进由真实时钟给出）。
    pub fn send_transport(&mut self, commands: &[TransportCommand]) -> TransportReading {
        let (dispatch, reading) = self.dispatch_transport(commands);
        self.last_transport_dispatch = dispatch;
        reading
    }

    /// ⭐ L-01：**GUI 专用**非阻塞走带派发。
    ///
    /// 只把命令写进 SPSC（环满时进 pending 队列）就返回，⛔ 不再在看不见的
    /// `instant` 上 `sleep` 等设备回调。返回的是**乐观读数**（按命令后置条件投影），
    /// 由 [`Self::gui_transport_frame`] 在 60 Hz 心跳里用镜面校正；1 s 未确认则回弹。
    ///
    /// 判据契约：设备镜面不推进时本函数也必须 `< 1 ms` 返回（不读时钟等确认）。
    pub fn send_transport_nonblocking(
        &mut self,
        commands: &[TransportCommand],
    ) -> TransportReading {
        let (dispatch, reading) = self.dispatch_transport_nowait(commands);
        self.last_transport_dispatch = dispatch;
        reading
    }

    /// ⭐ `T-FIX-271`：上一次走带批次的如实落点。
    ///
    /// 判据与将来的界面都用它区分三种"没有生效"：没有通道（冷读）、环满丢命令
    /// （[`TransportDispatch::is_dropped`]）、写进去了但后置条件没在读数上成立。
    #[must_use]
    pub const fn last_transport_dispatch(&self) -> TransportDispatch {
        self.last_transport_dispatch
    }

    /// 发一批走带命令，**同时**交回"这批到底落没落地"。
    ///
    /// ## 回执口径（`T-FIX-271` 的全部内容）
    ///
    /// 旧实现两条腿都只等 `TransportReading::commands_applied` 这个**全局累计计数**
    /// 到 `当前 + 本批条数`，且把 `publish` 的返回值与等待结果都丢掉。计数没有批次身份：
    /// 环里残留的旧 `Stop`/`Seek` 被应用时也会 +1 ⇒ 本该失败的一次 `Play`（环满，
    /// 一条都没写进去）会被旧事件"补票"成成功（`_confirmed = true`），界面拿到的是
    /// 旧/新混合读数，看起来"播放已开始"而引擎其实停着。
    ///
    /// 现在三条如实分开：
    ///
    /// 1. **写进去几条**：`EventSender::publish` 返回实际写入条数（满环只写前缀），
    ///    ⛔ 不再丢弃；没全写进去 ⇒ 本批不可能"已落地"，直接报告
    ///    [`TransportDispatch::is_dropped`]，⛔ 不再等任何计数；
    /// 2. **后置条件**：等的是"命令执行完之后读数该长什么样"
    ///    （[`TransportExpectation`]：`Play` ⇒ `Playing`、`Stop` ⇒ `Stopped`、
    ///    `SeekTicks(t)` ⇒ 位置 `t`），⛔ 不是计数；
    /// 3. **控制腿**：命令由本线程 `pump(1)` 出队应用 ⇒ 判据读的是应用后的读数；
    ///    环满时先泵一次腾空间再补写剩余（设备腿⛔ 不许推量子，如实报告丢弃）。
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
            // 没有通道 ⇒ 任何旧的待确认乐观态都没有镜面可校正，必须清掉。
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
        let events: Vec<EngineEvent> = commands
            .iter()
            .map(|command| EngineEvent::Transport { command: *command })
            .collect();
        // ⚠ 借 `events` 的段落只包住 publish：下面要用 `&mut self` 推量子 / 轮询。
        let mut written = match self.events.as_mut() {
            Some(sender) => sender.publish(&events),
            None => 0,
        };
        let control = self.runtime.is_some();
        let mut pumped = 0u64;
        if control {
            // 控制腿：环满时**先泵再补写**，有界（[`CONTROL_TRANSPORT_RETRY_PUMPS`]）。
            // 每次 `pump(1)` 让读者出队一个量子的旧事件，腾出空间后立刻补写尾巴。
            let mut attempts = 0u64;
            while written < requested && attempts < CONTROL_TRANSPORT_RETRY_PUMPS {
                self.pump(1);
                pumped += 1;
                attempts += 1;
                if let Some(sender) = self.events.as_mut() {
                    written += sender.publish(&events[written..]);
                }
            }
            // 收尾推一个量子（既有形态）：让本次已写进去的命令在返回前应用。
            self.pump(1);
            pumped += 1;
            // ⭐ `ISS-MX3GKUZ7-72E1F2`：命令已在本线程落地 ⇒ 墙钟基准在此重建。
            // 落在**推量子之后**：本量子已经推过，锚点若取在推之前会把这一段算两次。
            self.reanchor_wall_clock_after_transport();
        }
        // ⭐ `T-FIX-240`：**仍未进环的尾巴**交给 pending 队列，等后续 `pump`（控制腿）
        // 或 `heartbeat`（设备腿，⛔ 不推量子）腾出空间后补写；超过上限的部分或
        // 超期未补写的部分才记为真丢。
        let mut pending = 0usize;
        if written < requested {
            let room = PENDING_TRANSPORT_CAP.saturating_sub(self.pending_transport.len());
            let enqueue = (requested - written).min(room);
            for event in &events[written..written + enqueue] {
                self.pending_transport.push(*event);
            }
            self.transport_dropped_total += (requested - written - enqueue) as u64;
            if self.pending_transport_expectation.is_none() {
                // 后置条件按**整批**算（队列里的尾巴排在已写命令之后执行）。
                self.pending_transport_expectation = Some(TransportExpectation::of(commands));
                self.pending_transport_deadline =
                    Some(std::time::Instant::now() + PENDING_TRANSPORT_TIMEOUT);
            }
            pending = enqueue;
        }
        let expectation = TransportExpectation::of(commands);
        let mut actual_after_dispatch = self.transport();
        let confirmed = if written == requested {
            if control {
                // 控制腿：命令已经在本线程的量子边界应用 ⇒ 直接读读数。
                expectation.satisfied_by(&actual_after_dispatch)
            } else if wait {
                // 兼容路径（无头 CLI / 判据）：等回调把后置条件做出来（有界）。
                let confirmed = self.await_device_commands(&expectation);
                // 等待期间镜面可能已经前进 ⇒ 回执/动作日志必须用等待后的真实读数。
                actual_after_dispatch = self.transport();
                confirmed
            } else {
                // GUI 路径：先看镜面有没有已经做出后置条件；没有就交给心跳。
                expectation.satisfied_by(&actual_after_dispatch)
            }
        } else {
            false
        };
        let mut reading = actual_after_dispatch;
        if confirmed {
            // 任何一次真实确认都让旧的乐观槽退场（避免旧 Play 的乐观态压住新 Stop）。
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
            // 一条都没接收（硬丢）⇒ 旧的乐观槽已不代表本批，清掉让界面看真实读数。
            self.pending_expectation = None;
        }
        // 动作日志只记**真实镜面**读数（乐观态是界面显示，⛔ 不是引擎事实）。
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
    ///
    /// 三条口径：
    ///
    /// 1. **只在 W 有空间时补写**（`publish` 自己只写前缀 ⇒ 这里的返回值照收）；
    /// 2. 队列空了**且后置条件成立** ⇒ 清掉期望与期限（本批真的落地了）；
    /// 3. 队列空了但后置条件**迟迟不成立**、或过了期限还有剩余 ⇒ 记为真丢
    ///    （`transport_dropped_total`）并清空 —— 界面才有"没生效"可报。
    ///
    /// ⚠ 设备腿也走这里（`heartbeat` 调用）：只 `publish`，⛔ 不推量子。
    fn flush_pending_transport(&mut self) {
        if self.pending_transport.is_empty() {
            self.pending_transport_expectation = None;
            self.pending_transport_deadline = None;
            return;
        }
        // 过了期限还有剩余 ⇒ 记为真丢并清空（界面据此报"没生效"）。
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
            // 尾巴全部进了环 ⇒ 本批"送达"完成；**执行**由引擎自己的量子边界负责，
            // ⛔ 不在控制线程里假装已生效（`confirmed` 仍只看 `dispatch` 当时的读数）。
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
    ///
    /// - 没有待确认槽 ⇒ 返回镜面真实读数；
    /// - 镜面已做出后置条件 ⇒ 清槽，返回真实读数；
    /// - 超过 [`GUI_TRANSPORT_CONFIRM_TIMEOUT`] ⇒ 清槽，返回真实读数且 `timed_out=true`
    ///   （调用方据此写状态栏告警，⛔ 不再让乐观态压住真实状态）；
    /// - 否则返回乐观读数（`pending=true`），让界面在声音真正出来前就有响应。
    pub fn gui_transport_frame(&mut self) -> GuiTransportFrame {
        self.gui_transport_frame_at(std::time::Instant::now())
    }

    /// 判据可注入 `now` 的版本（避免测试真的 `sleep` 1 s）。
    fn gui_transport_frame_at(&mut self, now: std::time::Instant) -> GuiTransportFrame {
        let actual = self.transport();
        let Some(pending) = self.pending_expectation else {
            return GuiTransportFrame {
                reading: actual,
                pending: false,
                timed_out: false,
                waited: None,
            };
        };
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
    ///
    /// 只给判据用（`#[doc(hidden)]`）：生产路径的环由 `reload` / `open_device` 建，
    /// ⛔ 不在这里再造第二条。它让"设备腿形态（不推量子）＋ 环满"在无声卡机器上可造，
    /// 从而证明 pending 队列与超期丢弃的整条回执链。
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
    ///
    /// 两种驱动形态各走**唯一**通路，⛔ 不新造第二条：
    ///
    /// * 控制驱动（`runtime` 在手里）⇒ 直接
    ///   [`yeban_engine::rt::EngineRuntime::queue_scene_launch`]：生效帧由引擎算，
    ///   本函数**不**推量子（与 [`Self::send_engine_events`] 一样只负责"送到"）；
    /// * 设备腿（`runtime == None`，它在 cpal 回调线程上）⇒ 把
    ///   [`EngineEvent::SceneLaunch`] 写进**既有**的事件环 —— 那是
    ///   [ARCH-RT-001] 允许的唯一跨线程通路，也是"接了声卡的机器上用户按一下真的会生效"
    ///   的关键（给按钮接一个只有控制驱动才工作的回调等于假接线）。
    ///
    /// 返回值如实报告落点（[`SceneLaunchDisposition`]）：没有引擎 / 环满都**不假装成功**。
    ///
    /// ⚠ 本函数不阻塞、**不**等命令生效（那要等下一次量子边界）；判据要观察"真的生效"
    /// 时自己推量子（控制驱动）或等设备回调（设备腿）。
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
        let Some(sender) = self.events.as_mut() else {
            return SceneLaunchDisposition::NoEngine;
        };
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
    ///
    /// 只把**目标摆放**留在这条轨上、其余轨的摆放全部拿掉，投影成一份快照；
    /// 再把该摆放的时间轴起点平移到 `switch_tick`（量化边界）。第二分支在
    /// 同一根既有渲染管道上等功率切入 ⇒ 播放的只有这一格片段；片段时值走完
    /// 后由实时侧自动关回主线（见 `EngineRuntime::begin_clip_launch`）。
    ///
    /// 返回 [`ClipLaunchDisposition`]；没有引擎、槽位不存在、分支忙、时值为零、
    /// 环满、投影失败全部如实报告，⛔ 不静默报成功。
    ///
    /// # Errors
    ///
    /// 本函数不返回 `Result`；失败原因在返回值的变体里。
    pub fn queue_clip_launch(
        &mut self,
        track_id: EntityId,
        placement_id: EntityId,
        quantization: LaunchQuantization,
        time_signature: TimeSignature,
    ) -> ClipLaunchDisposition {
        let Some(project) = self.last_project.clone() else {
            return ClipLaunchDisposition::NoEngine;
        };
        let project = &project;
        let Some(reading) = self.transport_mirror.as_ref().map(|mirror| mirror.read()) else {
            return ClipLaunchDisposition::NoEngine;
        };
        let start_transport = !reading.state.is_running();
        let Some(track) = project.tracks.get(&track_id) else {
            return ClipLaunchDisposition::SlotNotFound;
        };
        let Some(placement) = track.clips.get(&placement_id).copied() else {
            return ClipLaunchDisposition::SlotNotFound;
        };
        let duration_ticks = placement.duration_ticks;
        if duration_ticks == 0 {
            return ClipLaunchDisposition::EmptySpan;
        }
        let bar_grid = if project.time_signature_map.is_empty() {
            None
        } else {
            let Some(grid) = yeban_model::BarGrid::new(time_signature, &project.time_signature_map)
            else {
                return ClipLaunchDisposition::ProjectionError;
            };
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
        // 停住态点击：量化点只是**起播时刻**，走带从当前停住位置开始跑；
        // 片段必须摆在这个停住位置（通常是 0），否则起播后还要空等一个量化档才响。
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

        // 只留目标摆放：其余轨清空；目标摆放起点平移到量化边界（停住态是 0）。
        let mut filtered = project.clone();
        for target in filtered.tracks.values_mut() {
            target.clips.clear();
        }
        let Some(target_track) = filtered.tracks.get_mut(&track_id) else {
            return ClipLaunchDisposition::SlotNotFound;
        };
        let mut launched = placement;
        launched.start_tick = clip_start_tick;
        target_track.clips.insert(placement_id, launched);
        // take 组引用的是原摆放；过滤后的工程只剩这一条，分组描述不再参与发声。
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

        let snapshot = match EngineSnapshot::from_project(&filtered, 2) {
            Ok(snapshot) => std::sync::Arc::new(snapshot),
            Err(_) => return ClipLaunchDisposition::ProjectionError,
        };
        let snapshot = match self.arm_pending_sfz_into_snapshot((*snapshot).clone()) {
            Ok(snapshot) => std::sync::Arc::new(snapshot),
            Err(_) => return ClipLaunchDisposition::ProjectionError,
        };
        let snapshot =
            std::sync::Arc::new(self.arm_audio_clips_into_snapshot(&filtered, (*snapshot).clone()));

        if let Some(runtime) = self.runtime.as_deref_mut() {
            // 盲听 A/B 正占着第二分支 ⇒ 响亮拒绝，⛔ 不发布过滤快照污染它。
            if runtime.is_auditioning() || runtime.is_clip_launching() {
                return ClipLaunchDisposition::Busy;
            }
            if self.audition_branch.is_none() {
                let Some(main_snapshot) = self.slot.as_ref().map(|slot| slot.current()) else {
                    return ClipLaunchDisposition::NoEngine;
                };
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

        // 设备腿：运行时不在本线程，只能读镜面；已在响就响亮拒绝。
        if self.is_clip_launching() == Some(true) {
            return ClipLaunchDisposition::Busy;
        }
        let Some(branch) = self.audition_branch.as_mut() else {
            return ClipLaunchDisposition::NoBranch;
        };
        branch.proposal_slot.publish((*snapshot).clone());
        branch.proposal_snapshot = snapshot;
        let Some(sender) = self.events.as_mut() else {
            return ClipLaunchDisposition::NoEngine;
        };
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
    ///
    /// 与 [`Self::queue_scene_launch`] 同一条双腿口径：运行时还在本线程时直接调
    /// `EngineRuntime::set_band_solo`，设备腿（运行时已 move 进 cpal 回调）时写进
    /// 既有的事件环 `EngineEvent::BandSolo`。`Some(band)`（0..8，Sub → Air）独奏
    /// 该频段，`None` 关闭（直通）。返回值如实报告落点（[`BandSoloDisposition`]）：
    /// 没有引擎 / 环满都不假装成功。调用方（总览面板）只在送达时才翻 UI 的独奏态。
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
        // 只有真的送达才记住 desired：环满/无引擎时 UI 也不会翻独奏态，二者同真值。
        if disposition.is_delivered() {
            self.desired_band_solo = band;
        }
        disposition
    }

    /// 频段独奏（Songmap follow-ons (a)）：引擎侧当前独奏的频段。
    ///
    /// 外层 `None` = 没有引擎可问（设备腿活跃时也是 `None`：那一代的
    /// `EngineRuntime` 在 cpal 回调线程上，与 [`Self::has_pending_scene_launch`]
    /// 同一条已知限制，不是本函数新造的）。控制面显示独奏态以
    /// `MainWindow.song-overview-band-solo` 为准，不拿这个读口当 UI 事实源。
    #[must_use]
    pub fn band_solo(&self) -> Option<Option<u8>> {
        self.runtime.as_deref().map(EngineRuntime::band_solo)
    }

    /// ⭐ 任务单 `#283`：引擎侧**有没有**排队的场景启动（判据读口）。
    ///
    /// ⚠ **设备腿活跃时返回 `None`**：那一代的 `EngineRuntime` 在 cpal 回调线程上
    /// （与 [`Self::engine_stats`] 同一条已知限制，⛔ 不是本函数新造的）。
    #[must_use]
    pub fn has_pending_scene_launch(&self) -> Option<bool> {
        self.runtime
            .as_deref()
            .map(EngineRuntime::has_pending_scene_launch)
    }

    /// ⭐ 任务单 `#283`：引擎累计**真的生效**过的场景启动次数（判据读口）。
    ///
    /// ⚠ 设备腿活跃时返回 `None`（同 [`Self::engine_stats`]）。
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
    /// `TransportMirror` 的原子指示而不是 `&mut EngineRuntime`）。
    ///
    /// `None` = 还没有引擎；`Some(false)` = 引擎在、当前没有片段在响。
    #[must_use]
    pub fn is_clip_launching(&self) -> Option<bool> {
        self.transport_mirror
            .as_ref()
            .map(|mirror| mirror.clip_launch_active())
    }

    /// 等设备回调把**至少** `expected` 条命令应用掉（控制线程，有界轮询）。
    ///
    /// 判据是引擎自己的读数（[`TransportReading::commands_applied`]）前进，不是猜意图：
    /// 每条命令（含幂等的 `Play`/`Stop`）都会让那个计数器 `+1`（`Transport::apply`）。
    /// 返回"是否在超时之前确认"。超时不是错误：调用方仍会读到引擎此刻的**真实**读数。
    fn await_device_commands(&self, expectation: &TransportExpectation) -> bool {
        let Some(mirror) = self.transport_mirror.as_ref() else {
            return false;
        };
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
    ///
    /// 它是"走带路径的控制线程推量子"：推完顺带 `drain` 一次退役队列（历史形态，见
    /// [`Self::drive_audio`]）。没有引擎时返回 0（不 panic、不假装推进过）。
    ///
    /// ⚠ **设备腿活跃时恒返回 0**：那一代的 `EngineRuntime` 在 cpal 回调线程上，
    /// 控制面推不了、也**不许**推（推了就是第二条音频路径）。推进由真实时钟负责。
    pub fn pump(&mut self, quanta: u64) -> u64 {
        // ⭐ `T-FIX-240`：先补写 pending 的走带尾巴，再推量子 —— 补写进去的事件
        // 因此能在**本次**量子里被执行，满环上的 Play 不会拖到下一跳才生效。
        self.flush_pending_transport();
        let driven = self.drive_audio(quanta);
        self.drain_retired();
        driven
    }

    /// 只推量子、**不**排空退役队列（返回实际推进数；没有引擎时 0）。
    ///
    /// 它模拟的是**设备回调**：回调在每个块边界只做"读者无锁换快照 + 把旧快照
    /// `push` 进退役队列"（[`crate::engine_host`] 模块文档的接线图），**释放是心跳的事**
    /// （[`Self::heartbeat`]）。生产 GUI 里音频侧由设备时钟驱动、控制线程不再调
    /// `pump`，因此"读者换了快照、但还没人回收"这个窗口是真实存在的 —— 判据用本函数
    /// 把它造出来，用来证明心跳的 `drain` 腿有牙。
    ///
    /// ⚠ 设备腿活跃时返回 0（运行时不在控制线程手里）。
    pub fn drive_audio(&mut self, quanta: u64) -> u64 {
        let Some(runtime) = self.runtime.as_mut() else {
            return 0;
        };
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
    ///
    /// 只在**控制驱动**（`runtime` 在手里）且走带**播放中**时泵送；设备腿
    /// （`runtime == None`）恒返回 0 —— 推进由音频时钟负责，**绝不双泵**。
    /// 停住 / 无引擎时清掉锚点与余帧，下一次播放从零开始计（暂停期间不欠量）。
    ///
    /// 速率：每量子 [`DEFAULT_BLOCK_FRAMES`] 帧，采样率取**快照自己的**
    /// `sample_rate()` ⇒ 每秒量子数 = `sample_rate / 128`（48 kHz ⇒ 375 量子/秒）。
    /// 余帧进位（见 `wall_clock_pump_debt_frames` 字段）⇒ 长期平均速率与墙钟一致。
    ///
    /// 每跳上限 [`WALL_CLOCK_PUMP_MAX_QUANTA_PER_TICK`] 个量子（卡顿追赶有界）。
    /// 返回实际推进的量子数。
    ///
    /// ⚠ 本函数**不**由 [`crate::host::ProductionLoop::tick`] 调 —— tick 是确定性的
    /// （只由显式泵送推进，既有判据据此钉"没有推量子 ⇒ 位置不变"）；墙钟泵送只挂在
    /// 生产 16 ms 定时器上（`src/main.rs` 的心跳闭包），⛔ 不进任何判据路径。
    /// 本函数**不新建线程、不新建定时器**：复用既有的 16 ms 心跳节拍。
    pub fn pump_wall_clock(&mut self) -> u64 {
        let now = std::time::Instant::now();
        // ⭐ `ISS-MX3GKUZ7-72E1F2`：**门要在立锚之前**。旧实现先 `replace(now)` 立锚、
        // 再在 [`Self::pump_wall_clock_for`] 的门里清锚点 ⇒"启动后第一个停止心跳"
        // 会留下一个锚点（第二次才被清）；若 Play 落在这两跳之间，第一个播放心跳
        // 会把**停止期间**的墙钟算进播放，位置凭空前进。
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
    ///
    /// 抽成一处是为了让 [`Self::pump_wall_clock`] 的立锚前门、
    /// [`Self::pump_wall_clock_for`] 的门、以及
    /// [`Self::reanchor_wall_clock_after_transport`] 的判定**共用同一条口径**：
    /// ⛔ 不许任何一处另写一套"算不算在跑"的判断。
    fn wall_clock_is_pumpable(&self) -> bool {
        self.runtime.is_some() && self.transport().state.is_running()
    }

    /// 丢掉墙钟锚点与余帧（停住 / 设备腿 / 换代）。
    fn reset_wall_clock_anchor(&mut self) {
        self.wall_clock_pump_last = None;
        self.wall_clock_pump_debt_frames = 0.0;
    }

    /// ⭐ `ISS-MX3GKUZ7-72E1F2`：**一批走带命令之后重建墙钟基准**。
    ///
    /// ## 为什么必须在命令落地点上做
    ///
    /// 控制驱动里一条命令改变了"位置 ⇄ 墙钟"的对应关系：`SeekTicks` 把位置直接搬到
    /// 目标、`pump(1)` 又在同一量子内推进 128 帧（[`Self::send_transport`] 文档登记的
    /// 已知代价）。旧锚点是**命令之前**的时刻、旧余帧是命令之前的零头 —— 两者都已
    /// 失去意义。不重建，下一跳 [`Self::pump_wall_clock`] 会按"旧锚点 → 现在"的完整
    /// elapsed 再泵一遍，把命令之前那段墙钟**二次计入**：
    ///
    /// * 播放中 Seek 到 0（锚点后 8 ms 发令、16 ms 心跳）：应得 384 帧，实得 896 帧
    ///   ⇒ 超出 512 帧 ≈ 10.7 ms（65 BPM ≈ 11.1 tick，120 BPM ≈ 20.5 tick）；
    /// * 4 ms 快速暂停再恢复：暂停区间被补进恢复后的第一次泵送 ⇒ 多 192 帧。
    ///
    /// ## 口径
    ///
    /// * 播放中：锚点 = **现在**、余帧清零 ⇒ 从命令落地点开始计，长期速率不变；
    /// * 停住 / 设备腿：清空锚点（"暂停期间不欠量"），下一次 Play 由
    ///   [`Self::pump_wall_clock`] 重新立锚。
    fn reanchor_wall_clock_after_transport(&mut self) {
        self.wall_clock_pump_debt_frames = 0.0;
        if self.wall_clock_is_pumpable() {
            self.wall_clock_pump_last = Some(std::time::Instant::now());
        } else {
            self.reset_wall_clock_anchor();
        }
    }

    /// 可注入时长的泵送核（判据入口；生产只走 [`Self::pump_wall_clock`]）。
    ///
    /// 门：控制驱动 + 播放中才泵；其余形态清掉锚点与余帧、返回 0（暂停期间不欠量）。
    /// 采样率取快照自己的 `sample_rate()`；没有快照 ⇒ 0（⛔ 不猜采样率）。
    fn pump_wall_clock_for(&mut self, elapsed: std::time::Duration) -> u64 {
        if !self.wall_clock_is_pumpable() {
            self.reset_wall_clock_anchor();
            return 0;
        }
        let Some(sample_rate) = self.slot.as_ref().map(|slot| slot.current().sample_rate()) else {
            return 0;
        };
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
    ///
    /// ⛔ 本函数**不新建通道**、⛔ 不新造第二条路径：[`Self::send_transport`] 用的就是这一条
    /// SPSC（[`ARCH-RT-001`] 的"UI/模型线程 → 音频线程"唯一通路）。音符走同一个环 ⇒
    /// "弹一下键盘"与"按一下播放"在引擎侧是**同一种东西**。
    ///
    /// ⭐ 引擎侧自 `eca718ab` 起**真的消费** `NoteOn` / `NoteOff`
    /// （`rt.rs` 的两条分支 + `SynthEngine::note_on/note_off`）⇒ 写进去就会**作用到合成**。
    ///
    /// 已向引擎事件通道发起的批量写调用数(结构性读数)。
    ///
    /// ⚠ `send_engine_events` 的返回值是"本次真正写进环形缓冲的条数", 队列满时可为 0;
    /// 但 `EventSender::publish` 对**每次调用**都记账 ⇒ 判据用本读数证明"试听回调
    /// 真的走到了引擎事件通道", ⛔ 不依赖队列此刻是否有空位。
    #[must_use]
    pub fn event_bulk_push_calls(&self) -> u64 {
        self.events
            .as_ref()
            .map_or(0, |sender| sender.bulk_push_calls())
    }

    /// 把音符/参数事件推给实时引擎(与 `--midi-in` 的"弹一下就响"同一条通道)。
    ///
    /// 返回**真正写进环**的条数（环满时少写 ⇒ 调用方能看出"没全进去"，⛔ 不假装成功）。
    pub fn send_engine_events(&mut self, events: &[EngineEvent]) -> usize {
        let written = match self.events.as_mut() {
            Some(sender) => sender.publish(events),
            None => 0,
        };
        // T-FIX-2003135：只把**真的写进环**的 CC 记进换代镜面（环满丢掉的尾巴
        // 不算"已送达"）；返回值仍是 `publish` 的实际条数。
        for event in events.get(..written).unwrap_or_default() {
            if let EngineEvent::ControlChange { controller, value } = event {
                self.control_change.apply(*controller, *value);
            }
        }
        written
    }

    /// ⭐ **离线渲染**：把 `quanta` 个量子推进运行时，并把**真实输出**取回来。
    ///
    /// 与 [`Self::drive_audio`] 的关系：那一个把输出**丢掉**（它只回答"推了多少步"）；
    /// 本函数把输出交回调用方 ⇒ 控制侧（离线导出 / 判据）能听见引擎**真的**发出了什么。
    /// 两者走**同一个** `EngineRuntime::process_quantum`，⛔ 不存在第二条渲染路径。
    ///
    /// `out` 按交错 `channels` 声道解释；实际推进的量子数取
    /// `min(quanta, out.len() / (channels * DEFAULT_BLOCK_FRAMES))` ⇒ 缓冲不足时**少推**，
    /// ⛔ 不 panic、⛔ 不越界。
    ///
    /// ⚠ 只允许**控制侧**（离线导出 / 判据）调用；⛔ 设备腿活跃时恒返回 0
    /// （那一代的运行时在 cpal 回调线程手里，控制面推不了、也不许推）。
    pub fn render_into(&mut self, out: &mut [f32], channels: u16, quanta: u64) -> u64 {
        let channels = channels.max(1);
        let block = DEFAULT_BLOCK_FRAMES * usize::from(channels);
        let capacity = u64::try_from(out.len() / block).unwrap_or(0);
        let quanta = quanta.min(capacity);
        let Some(runtime) = self.runtime.as_mut() else {
            return 0;
        };
        // ⭐ T-FIX-190：离线渲染旁通监听级 —— DIM/MONO/SIDE 是"听到的"那条路的
        // 开关，⛔ 不许进导出文件（`--midi-in-render` 也经这里落盘）。设备腿活跃时
        // 本函数恒返回 0（运行时不在手里）⇒ 置位/复位与渲染在同一线程，⛔ 无竞态。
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
    ///
    /// 交给调用方（[`crate::midi_notes`]）用**同一把尺子**算"第几个量子"，⛔ 不让它猜常量。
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
    /// 因此它们在**同一个量子边界**按 FIFO 一起生效 —— 不存在"停住了但还在半路"的中间态。
    pub fn stop_and_rewind(&mut self) -> TransportReading {
        self.send_transport(&[TransportCommand::Stop, TransportCommand::SeekTicks(0)])
    }

    /// ⭐ L-01：GUI 停止并回起点（非阻塞）。
    pub fn stop_and_rewind_nonblocking(&mut self) -> TransportReading {
        self.send_transport_nonblocking(&[TransportCommand::Stop, TransportCommand::SeekTicks(0)])
    }

    /// ⭐ T-FIX-2004162：**从起点重新起播**（结尾态按一次 `Space` 的落点）。
    ///
    /// `SeekTicks(0)` 与 `Play` 放进**同一条批量**（同一个量子边界按 FIFO 生效）——
    /// ⛔ 不发两条命令，否则存在"先 Play 到结尾、下一跳再 Seek"的自停中间态。
    pub fn restart_from_start(&mut self) -> TransportReading {
        self.send_transport(&[TransportCommand::SeekTicks(0), TransportCommand::Play])
    }

    /// ⭐ L-01：GUI 从起点重新起播（非阻塞）。
    pub fn restart_from_start_nonblocking(&mut self) -> TransportReading {
        self.send_transport_nonblocking(&[TransportCommand::SeekTicks(0), TransportCommand::Play])
    }

    /// 播放 / 停住的切换（界面 `toggle-play` 的落点）。
    ///
    /// 判断依据是**引擎读数**（不是界面属性）：
    /// 读数说 Playing ⇒ 发 `Stop`；否则发 `Play`。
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
    ///
    /// 返回本次释放的条数。生产路径的正规调用点是 60Hz 心跳（[`Self::heartbeat`]）；
    /// 保留本函数是因为 [`Self::pump`]（走带路径）与 [`Self::reload`] 末尾也要它。
    ///
    /// ⭐ T-FIX-2007163 返工：这里排空的条数同样计进宿主侧累计（与心跳共用
    /// [`Self::note_retire_drain`]）—— 否则 `pump` 的合法排空会在静止点对账里
    /// 被误判成"宿主少记了"。它**不**碰排空的量子前驱（间隔只在心跳内算）。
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
mod tests {
    use super::*;
    use yeban_model::project::YebanProjectV1;
    use yeban_model::{
        AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, CurveType,
        EntityId, MacroMapping, MacroParameter, Op,
    };

    use crate::bridge::{ViewState, demo_id, demo_project};
    use crate::undo::{UndoPort, UndoSession};

    /// 会话打开时刻（与 app / MCP 侧既有夹具同一个常量）。
    const NOW: u64 = 1_760_000_000_000;

    /// 判据 1：重建真的推量子，且**每量子恰好一次**批量发布、帧数 = 非母线轨 + 1。
    #[test]
    fn reload_runs_quanta_and_respects_the_publishing_contract() {
        let project = demo_project();
        let view = ViewState::from_project(&project).expect("投影");
        let mut host = EngineHost::new();
        assert_eq!(host.generation(), 0);
        assert!(!host.has_engine());

        let rebuild = host.reload(&project, 16).expect("重建");
        assert_eq!(rebuild.generation, 1);
        assert_eq!(rebuild.revision, 1);
        assert_eq!(rebuild.quanta, 16);
        assert_eq!(rebuild.meter_bulk_publishes, 16, "每量子恰好一次批量发布");
        // 非母线轨（投影里的 tracks）+ 母线 1 条。
        assert_eq!(rebuild.non_bus_tracks(), view.tracks.len());
        assert_eq!(
            rebuild.meter_frames,
            16 * (view.tracks.len() as u64 + 1),
            "帧数 = 量子数 × (非母线轨数 + 1)"
        );
        assert_eq!(rebuild.meter_capacity_drops, 0);
        assert!(host.has_engine());
        assert_eq!(host.generation(), 1);
    }

    /// ⭐ T-FIX-259（`[ARCH-RT-005]` 宿主口）：盲听开关在**控制驱动形态**的四态。
    ///
    /// 设备腿形态（`open_device` 之后 `runtime == None`）本机造不出来（要真声卡），
    /// 与 `queue_scene_launch_reports_where_the_request_landed` 的登记同一口径；
    /// 那一格的等价读数是 `Unavailable`——没有引擎的宿主在产品里就是那个形状。
    #[test]
    fn audition_toggle_reports_unavailable_without_an_engine() {
        let project = demo_project();
        let mut host = EngineHost::new();
        assert!(!host.has_engine());
        assert!(!host.is_auditioning());
        assert_eq!(
            host.toggle_audition(&project, &project),
            AuditionOutcome::Unavailable,
            "没有引擎时盲听如实不可用（⛔ 不假装开始过）"
        );
        assert!(!host.is_auditioning());
    }

    /// ⭐ T-FIX-259：控制驱动形态上 Started → Stopped → 再 Started 的**结构性**闭环
    /// （真实听感本机无法验证 —— 无声卡监听回路，`audition.rs` 模块文档同一登记；
    /// 本判据证的是"产品的那一个 runtime 上真的能准入/退回"）。
    #[test]
    fn audition_toggles_started_stopped_and_reuses_the_branch() {
        let project = demo_project();
        let mut host = EngineHost::new();
        host.reload(&project, 4).expect("重建");
        assert!(!host.is_auditioning());
        // 主线与分支同内容 ⇒ 拓扑比对通过 ⇒ Started。
        assert_eq!(
            host.toggle_audition(&project, &project),
            AuditionOutcome::Started
        );
        assert!(host.is_auditioning());
        // 在跑 ⇒ 再按 = 结束回主线。
        assert_eq!(
            host.toggle_audition(&project, &project),
            AuditionOutcome::Stopped
        );
        assert!(!host.is_auditioning());
        // 结束后再按 = **复用同一分支**重新开始（attach 每代至多一次的纪律被走到）。
        assert_eq!(
            host.toggle_audition(&project, &project),
            AuditionOutcome::Started
        );
        assert!(host.is_auditioning());
        // 换代清空：分支与盲听态都不跨代（新运行时手里没有分支）。
        host.reload(&project, 4).expect("重建");
        assert!(!host.is_auditioning());
    }

    /// ⭐ T-FIX-259：拓扑不一致必须**逐值响亮拒绝**（提案少一条轨 ⇒ DeviceChain），
    /// 且拒绝后盲听态不残留（引擎 `end_audition` 清干净）。
    #[test]
    fn audition_toggle_refuses_topology_mismatch_by_value() {
        let project = demo_project();
        let mut variant = project.clone();
        let first_track = variant
            .tracks
            .keys()
            .next()
            .cloned()
            .expect("demo 工程至少一条轨");
        variant.tracks.remove(&first_track);
        let mut host = EngineHost::new();
        host.reload(&project, 4).expect("重建");
        match host.toggle_audition(&project, &variant) {
            AuditionOutcome::Refused(mismatch) => {
                assert_eq!(
                    mismatch.as_str(),
                    "device-chain",
                    "少一条轨的提案必须以 device-chain 逐值拒绝"
                );
            }
            other => panic!("拓扑不一致必须拒绝，实际 {other:?}"),
        }
        assert!(
            !host.is_auditioning(),
            "拒绝后盲听态不得残留（不留半个分支）"
        );
    }

    /// ⭐ 任务单 `#283`：产品 API 的落点**如实报告**（没引擎 ⇒ `NoEngine`；控制驱动 ⇒
    /// `Direct` ＋ 请求真的武装在运行时上）。
    ///
    /// 设备腿那一格（`QueuedToDevice`）**不在本判据里**：它要求 `runtime == None`，而
    /// 那一形态只有在真声卡打开之后才存在（[`EngineHost::open_device`] 把运行时 move
    /// 进 cpal 回调）⇒ 本机 / CI 都造不出来。消费侧的等价性由 `yeban-engine` 的
    /// `a_scene_launch_sent_through_the_event_ring_fires_like_the_control_call` 钉住。
    #[test]
    fn queue_scene_launch_reports_where_the_request_landed() {
        let request = SceneLaunchRequest {
            scene_id: None,
            tempo_bpm: 140.0,
            quantization: LaunchQuantization::Bar,
            time_signature: TimeSignature {
                numerator: 4,
                denominator: 4,
            },
        };
        let mut host = EngineHost::new();
        assert_eq!(
            host.queue_scene_launch(request),
            SceneLaunchDisposition::NoEngine,
            "没有引擎 ⇒ ⛔ 不假装成功"
        );
        assert_eq!(host.has_pending_scene_launch(), None);
        assert_eq!(host.scene_launches_applied(), None);

        let project = demo_project();
        host.reload(&project, 0).expect("重建");
        assert_eq!(
            host.queue_scene_launch(request),
            SceneLaunchDisposition::Direct,
            "控制驱动 ⇒ 直接调运行时的 queue_scene_launch"
        );
        assert_eq!(
            host.has_pending_scene_launch(),
            Some(true),
            "请求必须真的武装在运行时上"
        );
        assert_eq!(host.scene_launches_applied(), Some(0), "⛔ 还没到点生效");
    }

    /// 判据 2：连着重建两次 ⇒ 代数是 1、2，且每次都给一条**新**队列。
    #[test]
    fn a_second_reload_advances_the_generation_and_hands_out_a_new_queue() {
        let project = demo_project();
        let mut host = EngineHost::new();
        let first = host.reload(&project, 4).expect("第一代");
        assert_eq!(first.generation, 1);
        assert_eq!(first.revision, 1);
        assert_eq!(first.quanta, 4);

        let second = host.reload(&project, 2).expect("第二代");
        assert_eq!(second.generation, 2);
        assert_eq!(second.revision, 2);
        assert_eq!(second.quanta, 2, "统计是**这一代**的, 不是累加的");
        assert_eq!(second.meter_bulk_publishes, 2);
        assert_eq!(
            second.meter_frames,
            2 * (second.non_bus_tracks() as u64 + 1)
        );
    }

    /// 判据 3：**失败必须上报**，而且旧的一代原样保留（不做半更新）。
    #[test]
    fn a_project_without_a_master_bus_is_an_explicit_error_and_keeps_the_old_engine() {
        let good = demo_project();
        let mut host = EngineHost::new();
        host.reload(&good, 3).expect("先装一代好的");
        assert_eq!(host.generation(), 1);

        // `YebanProjectV1::default()` 的 `master_bus_track_id` 是 nil ⇒ NoMasterBus。
        let error = host
            .reload(&YebanProjectV1::default(), 3)
            .expect_err("没有主总线必须报错");
        assert!(
            matches!(error, EngineHostError::Snapshot(SnapshotError::NoMasterBus)),
            "实际错误: {error:?}"
        );
        assert_eq!(host.generation(), 1, "失败不得推进代数");
        assert!(host.has_engine(), "失败不得把旧引擎清空");
    }

    /// 判据 4：`quanta = 0` 是合法的（只重建、不推进）—— 报告里就是 0，不是 panic。
    #[test]
    fn zero_quanta_rebuilds_without_advancing() {
        let mut host = EngineHost::new();
        let rebuild = host.reload(&demo_project(), 0).expect("重建");
        assert_eq!(rebuild.quanta, 0);
        assert_eq!(rebuild.meter_bulk_publishes, 0);
        assert_eq!(rebuild.meter_frames, 0);
        assert_eq!(rebuild.generation, 1);
        assert!(host.has_engine());
    }

    /// 判据 5：**运行时量子长度 = `[ARCH-DET-001]` 的 `DEFAULT_BLOCK_FRAMES`**，
    /// 而快照声明的 `block_size` 是模型层的另一个概念（演示工程声明 256）。
    ///
    /// 这条判据把第一版的真错误钉住：按"快照声明的块长"分配输出缓冲 ⇒ 一次
    /// `process_quantum` 推进 2 个量子 ⇒ `meter_bulk_publishes` 翻倍。
    #[test]
    fn the_runtime_quantum_is_the_det_block_not_the_declared_block_size() {
        let project = demo_project();
        let snapshot = EngineSnapshot::from_project(&project, 1).expect("快照");
        assert!(snapshot.block_size_matches_enum(), "声明值必须是合法枚举");
        assert_eq!(snapshot.channels(), 2, "引擎快照恒以立体声投影");
        assert_eq!(
            yeban_engine::block::DEFAULT_BLOCK_FRAMES,
            128,
            "运行时量子长度是 [ARCH-DET-001] 的固定 128"
        );
        assert_eq!(
            snapshot.block_frames(),
            256,
            "演示工程声明的 block_size 是 256（与运行时量子不是同一个数）"
        );
        // 一次 `reload(.., 1)` 必须恰好推进 **1** 个量子（而不是 2）。
        let mut host = EngineHost::new();
        let rebuild = host.reload(&project, 1).expect("重建");
        assert_eq!(rebuild.quanta, 1);
        assert_eq!(rebuild.meter_bulk_publishes, 1);
        assert_eq!(rebuild.meter_frames, rebuild.non_bus_tracks() as u64 + 1);
    }

    /// 判据 6：退役队列被 drain（返回 0 而不是 panic；本线程内不产生退役项）。
    #[test]
    fn retire_queue_is_drained_without_panicking() {
        let mut host = EngineHost::new();
        assert_eq!(host.drain_retired(), 0, "没有引擎时是 0");
        host.reload(&demo_project(), 2).expect("重建");
        assert_eq!(host.drain_retired(), 0, "同线程内换快照不产生退役项");
    }

    /// ⭐ T-FIX-2007163 返工：排空间隔读数会更新，静止点对账会出现且对得上。
    ///
    /// 驱动（控制腿，量子数全程手算）：`reload(.., 0)` ⇒ 量子 0；两次"改音量 →
    /// 发布 → 推 1 个量子 → 心跳"各排空 1 条旧快照（量子 1 与量子 2）；再推 2 个
    /// 量子到量子 4，心跳到静止点；最后 `reload` 换代，三条读数回到 `None`。
    #[test]
    fn retire_drain_interval_and_quiescent_reconciliation_update() {
        let (port, mut host, track_id, before_db) = mixer_fixture();

        // —— 第 1 次排空（量子 1）：发布后、读者还没换快照 ⇒ 本跳无排空。
        commit_volume(&port, track_id, before_db, before_db - 6.0, 0);
        let mark = EditMark::from_display(&port.display());
        let outcome = host
            .publish_project(&port.project(), mark)
            .expect("增量发布");
        assert_eq!(outcome, PublishOutcome::Published(2), "版本号 = 1 + 1");
        let tick = host.heartbeat();
        assert_eq!(tick.retired, 0, "读者还没走过新纪元 ⇒ 本跳无排空");
        assert_eq!(
            tick.retire_drain_interval_quanta, None,
            "无排空 ⇒ interval None"
        );
        assert_eq!(
            tick.retire_quanta_since_drain, None,
            "从未排空 ⇒ since None"
        );
        assert_eq!(tick.retire_reconciliation, None, "无排空 ⇒ 没有对账");

        assert_eq!(host.drive_audio(1), 1, "推 1 个量子（量子 0 → 1）");
        assert_eq!(host.engine_stats().expect("统计").quanta, 1);
        let tick = host.heartbeat();
        assert_eq!(tick.retired, 1, "读者交出的旧快照由心跳排空");
        assert_eq!(
            tick.retire_drain_interval_quanta, None,
            "首个非空排空无前驱"
        );
        assert_eq!(tick.retire_quanta_since_drain, Some(0), "排空后那一跳是 0");
        assert_eq!(tick.retire_reconciliation, None, "刚排空不是静止点");
        assert_eq!(host.engine_stats().expect("统计").retire_drained, 1);

        // —— 第 2 次排空（量子 2）：间隔 = 2 − 1 = 1；排空前那一跳 since 仍是 0。
        commit_volume(&port, track_id, before_db - 6.0, before_db - 12.0, 1);
        let mark = EditMark::from_display(&port.display());
        let outcome = host
            .publish_project(&port.project(), mark)
            .expect("增量发布");
        assert_eq!(outcome, PublishOutcome::Published(3), "版本号 = 2 + 1");
        let tick = host.heartbeat();
        assert_eq!(tick.retired, 0, "读者还没换到第 3 版 ⇒ 本跳无排空");
        assert_eq!(
            tick.retire_drain_interval_quanta, None,
            "无排空 ⇒ interval None"
        );
        assert_eq!(
            tick.retire_quanta_since_drain,
            Some(0),
            "量子没动 ⇒ since 仍是 0"
        );
        assert_eq!(
            tick.retire_reconciliation, None,
            "还没跨过一个量子 ⇒ 没有对账"
        );

        assert_eq!(host.drive_audio(1), 1, "推 1 个量子（量子 1 → 2）");
        let tick = host.heartbeat();
        assert_eq!(tick.retired, 1, "第 2 条旧快照由心跳排空");
        assert_eq!(tick.retire_drain_interval_quanta, Some(1), "间隔 = 2 − 1");
        assert_eq!(tick.retire_quanta_since_drain, Some(0), "排空后那一跳是 0");
        assert_eq!(tick.retire_reconciliation, None, "刚排空不是静止点");
        assert_eq!(host.engine_stats().expect("统计").retire_drained, 2);

        // —— 静止点（量子 4）：无新排空、队列为空、排空后跨过 2 个量子 ⇒ 对账出现且对上。
        assert_eq!(host.drive_audio(2), 2, "推 2 个量子（量子 2 → 4）");
        let tick = host.heartbeat();
        assert_eq!(tick.retired, 0, "静止点本跳无新排空");
        assert_eq!(
            tick.retire_drain_interval_quanta, None,
            "无排空 ⇒ interval None"
        );
        assert_eq!(tick.retire_quanta_since_drain, Some(2), "since 随量子推进");
        let reconciliation = tick
            .retire_reconciliation
            .expect("静止点必须给对账（无排空 + 队列空 + 跨过一个量子）");
        assert_eq!(reconciliation.host_drained, 2, "宿主累计排空 2 条");
        assert_eq!(reconciliation.engine_drained, 2, "引擎累计排空 2 条");
        assert_eq!(reconciliation.host_pending, 0, "静止点队列为空");
        assert_eq!(reconciliation.engine_pending, 0, "镜像余量与精确读恒等");
        assert!(reconciliation.matched(), "两对数都对上");
        reconciliation.assert_matched();

        // —— 换代重置：`reload` 之后三条读数回到 `None`（前驱与累计不清零会串代）。
        host.reload(&demo_project(), 0).expect("重建");
        let tick = host.heartbeat();
        assert_eq!(tick.retired, 0, "新一代没有退役项");
        assert_eq!(
            tick.retire_drain_interval_quanta, None,
            "换代后 interval 回到 None"
        );
        assert_eq!(
            tick.retire_quanta_since_drain, None,
            "换代后 since 回到 None"
        );
        assert_eq!(tick.retire_reconciliation, None, "换代后对账回到 None");
        assert_eq!(
            host.engine_stats().expect("统计").retire_drained,
            0,
            "新一代统计从 0 起"
        );
    }

    /// ⭐ T-FIX-2007163 返工：对账不一致会响亮失败。
    ///
    /// 对不上的两种形态（累计排空数不等 / 队列余量不等）各自都必须让
    /// `assert_matched()` panic，且 panic 信息里带两对数；对得上的那一份调
    /// `assert_matched()` 必须安静通过（不是"一律 panic"）。
    #[test]
    fn retire_reconciliation_mismatch_fails_loudly() {
        let matched = RetireReconciliation {
            host_drained: 2,
            engine_drained: 2,
            host_pending: 0,
            engine_pending: 0,
        };
        assert!(matched.matched(), "两对数相等 ⇒ 对得上");
        matched.assert_matched();

        let mismatches = [
            (
                "累计排空数不等",
                RetireReconciliation {
                    host_drained: 2,
                    engine_drained: 3,
                    host_pending: 0,
                    engine_pending: 0,
                },
            ),
            (
                "队列余量不等",
                RetireReconciliation {
                    host_drained: 2,
                    engine_drained: 2,
                    host_pending: 0,
                    engine_pending: 1,
                },
            ),
        ];
        for (label, reconciliation) in mismatches {
            assert!(!reconciliation.matched(), "{label}：必须判为对不上");
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                reconciliation.assert_matched();
            }));
            let error = caught.expect_err(&format!("{label}：不一致必须响亮失败"));
            let message = error
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| error.downcast_ref::<&str>().copied())
                .unwrap_or("");
            assert!(
                message.contains("retire reconciliation mismatch"),
                "{label}：panic 信息必须点名对账不一致，实得 {message:?}",
            );
            assert!(
                message.contains("host_drained=2") && message.contains("engine_drained="),
                "{label}：panic 信息必须带两对数，实得 {message:?}",
            );
        }
    }

    // -----------------------------------------------------------------------
    // 编辑 ⇒ 发声（本票新增的判据 7–10）
    // -----------------------------------------------------------------------

    /// 判据 7–9 的夹具：一条真的撤销会话 + 一代真的引擎 + 一条真的轨道。
    ///
    /// 返回 `(端口, 引擎, 轨道身份, 起点音量 dB)`。端口是 `UndoPort`（**混音台写入面的
    /// 同一条路径**，`host::wire_mixer_edit` 用的就是它）；引擎是 `reload(.., 0)`
    /// 出来的一代（0 个量子 ⇒ 不空转），并且已经用 [`EngineHost::mark_applied`] 记下
    /// "初始快照已经反映开局标记"。
    fn mixer_fixture() -> (UndoPort, EngineHost, EntityId, f32) {
        let project = demo_project();
        let track_id = *project.tracks.keys().next().expect("演示工程至少一条轨道");
        let volume_db = project.tracks[&track_id].volume_db;
        let port = UndoPort::new(
            UndoSession::open("<判据>", "yeban-app", project.clone(), NOW).expect("打开撤销会话"),
        );
        let mut host = EngineHost::new();
        host.reload(&project, 0).expect("重建引擎");
        host.mark_applied(EditMark::from_display(&port.display()));
        (port, host, track_id, volume_db)
    }

    /// 经 `UndoPort::commit_ops` 改一条轨道的音量（**混音台推子松手的同一条路径**）。
    fn commit_volume(port: &UndoPort, track_id: EntityId, old_val: f32, new_val: f32, step: u64) {
        port.commit_ops(
            NOW + step + 1,
            "mixer: set track volume",
            vec![Op::SetParam {
                target: AutomationTarget::TrackVolume { track_id },
                old_val,
                new_val,
            }],
        )
        .expect("音量提交必须成功");
    }

    /// 判据 7（**编辑 ⇒ 发声**，本票的端到端）：经 `UndoPort::commit_ops` 改一个混音参数
    /// ⇒ 增量发布 ⇒ 快照里那**一个字段**真的换了，而且音频读路径在下一个块边界换了快照。
    ///
    /// 起点 / 终点都是**字面读数**：`EngineSnapshot::track(id).volume_db()`（dB，f32）。
    #[test]
    fn a_mixer_edit_reaches_the_engine_snapshot_and_the_reader_switches() {
        let (port, mut host, track_id, before_db) = mixer_fixture();
        let before = host
            .current_snapshot()
            .expect("有引擎必有快照")
            .track(&track_id)
            .expect("快照里有这条轨道")
            .volume_db();
        assert_eq!(before, before_db, "起点：快照里的音量 = 工程里的音量");

        let new_db = before_db - 6.0;
        commit_volume(&port, track_id, before_db, new_db, 0);
        assert_eq!(
            port.project().tracks[&track_id].volume_db,
            new_db,
            "工程真的改了（模型侧读数）"
        );

        // —— 控制线程的一跳：按需发布 + 回收（生产 60Hz 定时器调的就是这三步）——
        let mark = EditMark::from_display(&port.display());
        assert!(host.should_publish(mark), "工程改过 ⇒ 这一跳必须发布");
        let outcome = host
            .publish_project(&port.project(), mark)
            .expect("增量发布");
        assert_eq!(
            outcome,
            PublishOutcome::Published(2),
            "增量发布的版本号 = 快照版本号 + 1"
        );
        assert_eq!(
            host.generation(),
            1,
            "增量发布**不**推进代数（不是 reload）"
        );
        let tick = host.heartbeat();
        assert_eq!(tick.published, 2, "槽里累计发布 2 次（reload 1 + 增量 1）");
        assert_eq!(
            tick.pending_len, 1,
            "读者还没走过这个纪元 ⇒ 那一份必须保持存活（`prune` 不得提前释放）"
        );
        assert_eq!(tick.released, 0, "读者没确认之前一条都不许释放");
        assert!(!host.should_publish(mark), "同一个标记不会再发第二次");

        let after = host
            .current_snapshot()
            .expect("有引擎必有快照")
            .track(&track_id)
            .expect("快照里有这条轨道")
            .volume_db();
        assert_ne!(
            after, before,
            "改音量之后快照里那一个字段必须不同 —— 这就是「编辑 ⇒ 发声」的断点"
        );
        assert_eq!(after, new_db, "快照读到的就是新的那一版");

        // 音频读路径（`begin_block`）真的换了快照：`snapshot_switches` 由它计数。
        let switches_before = host
            .engine_stats()
            .expect("有引擎必有统计")
            .snapshot_switches;
        assert_eq!(host.drive_audio(1), 1, "推一个量子");
        assert_eq!(
            host.engine_stats().expect("统计").snapshot_switches,
            switches_before + 1,
            "下一个块边界必须换到新快照"
        );
        let tick = host.heartbeat();
        assert_eq!(tick.retired, 1, "读者交出的旧快照由心跳排空并 Drop");
        assert_eq!(
            tick.released, 1,
            "读者走过之后，写者侧那一份也在同一跳被回收"
        );
        assert_eq!(tick.pending_len, 0, "回收之后清单回到基线 0");
        // 交付报告要的是**字面读数**：`--nocapture` 时这一行会打出来。
        println!(
            "[engine-snapshot] 音量 {before:.1} → {after:.1} dB; published={} pending_len={} \
             pruned={} switches={}",
            tick.published,
            tick.pending_len,
            tick.pruned,
            host.engine_stats().expect("统计").snapshot_switches,
        );
    }

    /// ⭐ **T-FIX-2005315**：计划有效性是纯函数 —— 只认"开着 + 正长区间"。
    #[test]
    fn loop_plan_is_active_only_for_a_positive_range() {
        assert!(
            !LoopPlan::default().is_active(),
            "默认 = 关 + 零区间 ⇒ 不卷"
        );
        assert!(
            !LoopPlan {
                enabled: true,
                start_tick: 100,
                end_tick: 100,
            }
            .is_active(),
            "零长区间（end == start）⛔ 不许当有效"
        );
        assert!(
            !LoopPlan {
                enabled: true,
                start_tick: 200,
                end_tick: 100,
            }
            .is_active(),
            "倒置区间（end < start）⛔ 不许当有效"
        );
        assert!(
            !LoopPlan {
                enabled: false,
                start_tick: 100,
                end_tick: 200,
            }
            .is_active(),
            "开关关着 ⇒ 区间再对也不卷"
        );
        assert!(
            LoopPlan {
                enabled: true,
                start_tick: 100,
                end_tick: 200,
            }
            .is_active(),
            "开着 + 正长区间 ⇒ 必须卷"
        );
    }

    /// ⭐ **T-FIX-2005315**：播放越过 `end_tick` ⇒ 心跳发**真的** `SeekTicks` 回卷，
    /// 落点在 `[start, end)` 内（保留越界相位），且仍在播放。
    #[test]
    fn loop_plan_wraps_the_engine_clock_at_the_cycle_end() {
        let (_port, mut host, _track, _db) = mixer_fixture();
        host.set_loop_plan(LoopPlan {
            enabled: true,
            start_tick: 1_000,
            end_tick: 2_000,
        });
        host.play();
        host.seek(1_990);
        // 让 Play / SeekTicks 真的在实时侧生效。
        assert_eq!(host.pump(1), 1, "推一个量子");
        let commands_before_wrap = host.transport().commands_applied;

        // 一个量子 ≈ 5.12 tick @120 BPM ⇒ 三次心跳内必然越过 2000。
        let mut wrapped = None;
        for _step in 0..6 {
            host.pump(1);
            host.heartbeat();
            let reading = host.transport();
            if !(1_000..2_000).contains(&reading.position_ticks) {
                continue;
            }
            wrapped = Some(reading);
            break;
        }
        let reading = wrapped.expect("越过 2000 之后必须回卷到 [1000, 2000)");
        assert!(
            reading.state.is_running(),
            "回卷不是停止：必须仍在播放（这是缺陷单的核心）"
        );
        assert!(
            (1_000..2_000).contains(&reading.position_ticks),
            "回卷落点必须在 [1000, 2000)，实得 {}",
            reading.position_ticks
        );
        assert!(
            host.transport().commands_applied > commands_before_wrap,
            "回卷必须走真的走带命令（SeekTicks），⛔ 不是只改读数"
        );
        assert_eq!(host.loop_plan().end_tick, 2_000, "计划原样留在宿主");

        // 再推一段，仍不应跑出区间（卷一次不算完）。
        for _step in 0..4 {
            host.pump(1);
            host.heartbeat();
            let reading = host.transport();
            assert!(
                reading.position_ticks < 2_000,
                "循环开着时位置不许越过终点，实得 {}",
                reading.position_ticks
            );
        }
    }

    /// ⭐ **T-FIX-2005315** 负向判据：关掉循环 ⇒ 位置照旧越过终点（⛔ 不许偷偷卷）。
    #[test]
    fn loop_plan_off_leaves_the_clock_past_the_end() {
        let (_port, mut host, _track, _db) = mixer_fixture();
        host.set_loop_plan(LoopPlan {
            enabled: false,
            start_tick: 1_000,
            end_tick: 2_000,
        });
        host.play();
        host.seek(1_990);
        host.pump(1);
        for _step in 0..4 {
            host.pump(1);
            host.heartbeat();
        }
        let reading = host.transport();
        assert!(
            reading.position_ticks >= 2_000,
            "循环关着 ⇒ 位置必须越过 2000（旧的停止行为不变），实得 {}",
            reading.position_ticks
        );
        assert!(reading.state.is_running(), "关循环不等于停播");
    }

    /// 判据 8（**发布了必须回收**，本票的回归基线）：连续 100 次编辑。
    ///
    /// 逐跳探针（不是只读末值）：每一跳都断言"这一跳发布了 1 份、释放了 1 份、
    /// 清单回到基线"。因此"某一跳不发布"或"某一跳不回收"都会在**那一跳**当场变红。
    ///
    /// 判据阈值与理由：`pending_len == 0`（**严格等于**基线 0，无容差）。本夹具在每次
    /// 发布之后、心跳之前恰好推**一个**量子 ⇒ 读者的 `reader_done` 覆盖该条目的
    /// `retired_at`（这正是 `prune` 的释放条件）⇒ 任何非零都意味着"发了没回收"。
    /// 生产形态的界是"设备时钟让读者落后多少"，不是本判据的容差。
    #[test]
    fn a_hundred_edits_leave_nothing_pending_on_the_writer_side() {
        const EDITS: u32 = 100;
        let (port, mut host, track_id, start_db) = mixer_fixture();
        let baseline = host.snapshot_counts().expect("有引擎必有计数");
        assert_eq!(baseline.published, 1, "reload 之后槽里只有那一份初始快照");
        assert_eq!(baseline.pending_len, 0, "基线：写者侧清单为空");
        assert_eq!(baseline.pruned, 0, "基线：还没回收过");
        assert_eq!(baseline.retire_dropped, 0, "基线：还没 Drop 过旧快照");

        let mut current_db = start_db;
        let mut max_pending = 0_usize;
        for step in 0..EDITS {
            let next_db = current_db - 0.5;
            commit_volume(&port, track_id, current_db, next_db, u64::from(step));
            current_db = next_db;

            let mark = EditMark::from_display(&port.display());
            assert!(
                host.should_publish(mark),
                "第 {step} 跳：提交之后标记必须变（否则这一跳不会发布）"
            );
            host.publish_project(&port.project(), mark)
                .expect("增量发布");
            // 设备回调：读者在块边界换快照（旧快照进退役队列），**不**回收。
            assert_eq!(host.drive_audio(1), 1, "第 {step} 跳：推一个量子");

            let tick = host.heartbeat();
            assert_eq!(
                tick.released, 1,
                "第 {step} 跳：心跳必须释放写者侧那一条（发布了不回收 = 这里红）"
            );
            assert_eq!(
                tick.pending_len, 0,
                "第 {step} 跳：写者侧清单必须回到基线 0"
            );
            assert_eq!(
                tick.retired, 1,
                "第 {step} 跳：心跳必须排空退役队列并 Drop（不排空 = 这里红）"
            );
            assert_eq!(tick.retire_pending, 0, "第 {step} 跳：退役队列必须为空");
            max_pending = max_pending.max(tick.pending_len);
        }

        let end = host.snapshot_counts().expect("有引擎必有计数");
        assert_eq!(
            end.published,
            1 + u64::from(EDITS),
            "发布次数 = 基线 1 + 编辑 {EDITS} 次"
        );
        assert_eq!(
            end.pruned,
            u64::from(EDITS),
            "每一次发布都在同一跳被回收（累计释放条数）"
        );
        assert_eq!(end.pending_len, 0, "编辑结束：写者侧清单回到基线");
        assert_eq!(
            end.retire_dropped,
            u64::from(EDITS),
            "读者交出的每一份旧快照都真的 Drop 了"
        );
        assert_eq!(end.retire_pending, 0, "编辑结束：退役队列为空");
        assert_eq!(max_pending, 0, "全程逐跳没有一次积压（不是只看末值）");
        // 音频读路径真的换了 100 次快照（不是"发了但读者看不见"）。
        assert_eq!(
            host.engine_stats().expect("统计").snapshot_switches,
            u64::from(EDITS),
            "每一次编辑之后的下一个块边界都换到了新快照"
        );
        // 末值探针：最后那一版仍在快照里（逐跳改的是不同的值）。
        assert_eq!(
            host.current_snapshot()
                .expect("快照")
                .track(&track_id)
                .expect("轨道")
                .volume_db(),
            current_db,
            "第 {EDITS} 次编辑的字段值必须留在当前快照里"
        );
        assert_eq!(current_db, start_db - 0.5 * EDITS as f32);
        // 交付报告要的是**字面读数**：`--nocapture` 时这一行会打出来。
        println!(
            "[snapshot-heartbeat] edits={EDITS} published={} pruned={} pending_len={} \
             retire_dropped={} retire_pending={} switches={} max_pending={max_pending}",
            end.published,
            end.pruned,
            end.pending_len,
            end.retire_dropped,
            end.retire_pending,
            host.engine_stats().expect("统计").snapshot_switches,
        );
    }

    /// 判据 9：投影失败时**当前快照一位不动**（版本号 / 发布计数都不推进）。
    #[test]
    fn a_failed_incremental_publish_keeps_the_current_snapshot() {
        let project = demo_project();
        let track_id = *project.tracks.keys().next().expect("轨道");
        let before_db = project.tracks[&track_id].volume_db;
        let mut host = EngineHost::new();
        host.reload(&project, 0).expect("重建");

        // `YebanProjectV1::default()` 的 `master_bus_track_id` 是 nil ⇒ NoMasterBus。
        let error = host
            .publish_project(&YebanProjectV1::default(), EditMark::new(None, 7))
            .expect_err("没有主总线的工程不可能发布");
        assert!(
            matches!(error, EngineHostError::Snapshot(SnapshotError::NoMasterBus)),
            "实际错误: {error:?}"
        );
        let counts = host.snapshot_counts().expect("有引擎必有计数");
        assert_eq!(counts.published, 1, "失败不得推进发布计数");
        assert_eq!(counts.revision, 1, "失败不得推进快照版本号");
        assert_eq!(counts.pending_len, 0, "失败不得留下待回收条目");
        assert_eq!(
            host.current_snapshot()
                .expect("快照")
                .track(&track_id)
                .expect("轨道")
                .volume_db(),
            before_db,
            "失败之后当前快照仍是老那一份"
        );
    }

    /// ⭐ 判据（**stage 25**）：性能台账是**引擎读数的搬运**，不是第二份统计。
    ///
    /// 钉三件事：
    /// 1. 没有引擎 ⇒ `None`（⛔ 不编造冷值）；
    /// 2. 控制驱动 ⇒ `source = Runtime`，七个字段与 `engine_stats()` **逐字段相等**
    ///    （除两个来自快照 `PdcPlan` 的以外 —— 它们必须与快照里的计划一致）；
    /// 3. 设备腿的等价性（`source = Mirror`）在 `yeban-engine` 侧由
    ///    `stats_mirror` 的静止点判据钉住：镜像与 `stats()` 逐字段相等（本机造不出设备腿）。
    #[test]
    fn performance_ledger_carries_engine_readings_verbatim() {
        let project = demo_project();
        let mut host = EngineHost::new();
        assert!(
            host.performance_ledger().is_none(),
            "没有引擎 ⇒ 台账必须是 `None`（⛔ 不编造冷值）"
        );

        host.reload(&project, 4).expect("重建");
        let ledger = host.performance_ledger().expect("有引擎必有台账");
        let stats = host.engine_stats().expect("控制驱动必有统计");
        assert_eq!(ledger.source, LedgerSource::Runtime);
        assert_eq!(ledger.quanta, stats.quanta, "量子数必须逐字等于引擎读数");
        assert_eq!(ledger.quanta, 4, "reload 推了 4 个量子");
        assert_eq!(ledger.stereo_track_frames, stats.stereo_track_frames);
        assert_eq!(ledger.bus_insert_frames, stats.bus_insert_frames);
        assert_eq!(ledger.insert_strip_frames, stats.insert_strip_frames);
        assert_eq!(ledger.pdc_alignment_frames, stats.pdc_alignment_frames);

        // 两条来自快照 `PdcPlan` 的读数必须与快照里的计划**逐字一致**。
        let snapshot = host.current_snapshot().expect("有引擎必有快照");
        let mut peak = 0u32;
        let mut nodes = 0usize;
        for (_node, shift) in snapshot.pdc().chain_compensations() {
            peak = peak.max(*shift);
            if *shift > 0 {
                nodes += 1;
            }
        }
        assert_eq!(ledger.pdc_chain_compensation_max, peak);
        assert_eq!(ledger.pdc_compensated_nodes, nodes);
        assert_eq!(
            ledger.pdc_edge_compensation_max,
            snapshot.pdc().max_edge_compensation(),
            "逐边补偿峰值必须与快照计划逐字一致"
        );

        // 再推量子 ⇒ 量子数前进（台账跟着引擎走，⛔ 不是一次性快照）。
        host.pump(2);
        let moved = host.performance_ledger().expect("有引擎必有台账");
        assert_eq!(moved.quanta, ledger.quanta + 2, "台账必须反映最新读数");
    }

    /// 判据 10：没有引擎时心跳是**中性**的（全 0，不 panic），发布如实报 `NoEngine`。
    #[test]
    fn heartbeat_without_an_engine_is_neutral_and_publish_is_refused() {
        let mut host = EngineHost::new();
        assert_eq!(
            host.heartbeat(),
            HeartbeatReadings {
                published: 0,
                pending_len: 0,
                pruned: 0,
                released: 0,
                retired: 0,
                retire_pending: 0,
                monitor_retired: 0,
                // ⭐ T-FIX-2007163 返工：没有引擎时三条退役排空读数全是 `None`。
                retire_drain_interval_quanta: None,
                retire_quanta_since_drain: None,
                retire_reconciliation: None,
            }
        );
        assert!(host.snapshot_counts().is_none());
        assert!(host.current_snapshot().is_none());
        assert!(host.engine_stats().is_none());
        let error = host
            .publish_project(&demo_project(), EditMark::new(None, 0))
            .expect_err("没有引擎时发布必须报错");
        assert!(matches!(error, EngineHostError::NoEngine), "{error:?}");
    }

    /// 判据（**R55**）：自动化泳道被采样成 `SetParam` 下发，且四条边界都成立。
    ///
    /// 1. **开着的** `TrackVolume` 泳道 ⇒ 至少下发 1 条；
    /// 2. 同一个采样时点再发一次 ⇒ **0 条**（值没变就不重发；原样重发会灌满 256 条的
    ///    环、让走带命令写不进去 —— 控制面驱动下走带永久失灵的根因）；
    /// 3. 位置变了 ⇒ `None` 跳从缓存工程里采出**新值**并下发（R68 的原意：`None` 跳
    ///    照常采样，⛔ 不是"采样挂在入参上"的静默丢失）；
    /// 4. `read_enabled = false` ⇒ **一条都不发**（关掉的泳道是"没有值"，不是"值等于 0"）。
    ///
    /// 采样时点是 `EngineHost::transport().position_ticks`（RT→UI 镜面 = 音频时钟）；
    /// 本判据**不注入任何时钟**（`reload` 推 4 个量子 ⇒ 手算得 20 tick）。
    /// ⚠ 本判据**只能由 CI 执行**（`yeban-app` 依赖 Slint，`AGENTS.md §5` 禁止本机编译）。
    #[test]
    fn automation_lanes_are_sampled_from_the_audio_clock_and_published() {
        let mut project = demo_project();
        // **机械找出**那条带着"开着的 TrackVolume 泳道"的轨（⛔ 不用 `keys().next()`：
        // `BTreeMap` 的首键可能是主总线，而 demo 夹具的 TrackVolume 泳道挂在 slot 0 那条轨上）。
        let mut enabled: Vec<EntityId> = project
            .tracks
            .iter()
            .filter(|(_, track)| {
                track.automation_lanes.values().any(|lane| {
                    lane.read_enabled && matches!(lane.target, AutomationTarget::TrackVolume { .. })
                })
            })
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(
            enabled.len(),
            1,
            "夹具前提：demo 工程恰好有一条**开着的** TrackVolume 泳道（实得 {}）",
            enabled.len()
        );
        let track = enabled.remove(0);
        let target = AutomationTarget::TrackVolume { track_id: track };
        let point = |tick: u64, value: f32| AutomationPoint {
            id: EntityId::new(),
            tick,
            value,
            curve: CurveType::Linear,
        };
        let lane = |read_enabled: bool| AutomationLane {
            target,
            points: std::collections::BTreeMap::from([
                (EntityId::new(), point(0, -12.0)),
                (EntityId::new(), point(960, 0.0)),
            ]),
            read_enabled,
            write_mode: AutomationWriteMode::Off,
            domain: None,
        };
        project
            .tracks
            .get_mut(&track)
            .expect("那条轨必须在")
            .automation_lanes
            .insert(target, lane(true));

        let mut host = EngineHost::new();
        host.reload(&project, 4).expect("重建");
        // 采样时点来自 **RT→UI 镜面**（音频时钟），不是墙钟：`reload` 推 4 个量子
        // = 512 帧；120 BPM / 960 PPQ / 48 kHz 下 **1 tick = 25 帧** ⇒ **20 tick**
        // （可手算、与机器速度无关）。这条断言同时是"时点真的来自音频时钟"的证据。
        let expected_tick = (4 * DEFAULT_BLOCK_FRAMES / 25) as u64;
        assert_eq!(
            host.transport().position_ticks,
            expected_tick,
            "采样时点必须由音频时钟（4 量子 = 512 帧 = 20 tick）给出"
        );
        // R58：等号判据要有一条 `assert_ne!` 落在**同一个**表达式上。这里它同时钉住一条
        // **实测教训**：`reload` 之后 `position_ticks` **不是 0**（曾经的错误假设在 CI 上红过）。
        assert_ne!(
            host.transport().position_ticks,
            0,
            "时点不得是「停住不动」的 0（`reload` 会推量子 ⇒ 它必须前进）"
        );
        // 第 1 跳传 `Some`（= 生产在"标记变了"那一跳的形态）⇒ 更新缓存并下发。
        let written = host.publish_automation(Some(&project));
        assert!(written >= 1, "开着的泳道必须至少下发一条（实得 {written}）");
        // ⭐ **去重**：同一个采样时点再发一次 ⇒ 值一位没变 ⇒ **0 条**。原样重发会把
        // 256 条的环在约 1 s 内灌满，之后走带命令一条都写不进去（控制面驱动下走带
        // 永久失灵 —— 本修的根因）。`None` 跳返回 0 在这里是"没变"，⛔ 不是 R68 的
        // 静默丢失（见下一步：位置变了，`None` 跳必须下发新值）。
        let again = host.publish_automation(None);
        assert_eq!(again, 0, "同一时点重采必须 0 条（值没变就不重发）");
        // R58：同一条 `==` 上的 `assert_ne!` —— 证明这一跳不是原样重发上一批。
        assert_ne!(
            again, written,
            "去重的一跳不得原样重发上一批（实得 {again}，上一批 {written}）"
        );
        assert_eq!(
            host.automation_counts(),
            (written as u64, 0),
            "去重的一跳不得产生任何计数"
        );
        // ⭐ **R68 的原意**（`None` 跳照常从缓存工程里采样）：位置变了 ⇒ 采样值变了 ⇒
        // `None` 跳必须下发新值。`seek(960)` 把时点搬到泳道第二点（0.0 dB），与
        // 20 tick 处的 -11.75 dB 不同。
        host.seek(960);
        let moved = host.publish_automation(None);
        assert!(
            moved >= 1,
            "`None` 跳在位置变了之后必须下发新值（实得 {moved}）"
        );
        assert_eq!(
            host.automation_counts(),
            ((written + moved) as u64, 0),
            "计数必须逐条对得上，且这一路没有丢"
        );

        // 关掉**所有**读开关（音量那条 + 声相那条）⇒ 一条都不发，且不产生任何计数。
        // （demo 夹具的 slot 0 是 TrackVolume、slot 1 是 TrackPan ⇒ 两条都要关，
        // 否则剩下的那条会照发，`written == 0` 就不成立。）
        let before = host.automation_counts();
        let enabled_before = project
            .tracks
            .values()
            .flat_map(|track| track.automation_lanes.values())
            .filter(|lane| lane.read_enabled)
            .count();
        for lane in project
            .tracks
            .values_mut()
            .flat_map(|track| track.automation_lanes.values_mut())
        {
            lane.read_enabled = false;
        }
        let enabled_after = project
            .tracks
            .values()
            .flat_map(|track| track.automation_lanes.values())
            .filter(|lane| lane.read_enabled)
            .count();
        assert_eq!(enabled_after, 0, "关灯之后不得还有开着的泳道");
        // R58：同一条 `==` 上的 `assert_ne!` 必须是**真探针**（R69）—— 用"关灯前 ≠ 关灯后"
        // 证明这次关灯真的改了状态。⛔ 写成 `count != 0` 是**假探针**（关灯后它恒为 0 ⇒ 必红，
        // 正是上一轮 CI 抓到的那条）。
        assert_ne!(
            enabled_before, enabled_after,
            "关灯必须真的把「开着」的条数从 {enabled_before} 变成 0"
        );
        assert_eq!(
            host.publish_automation(Some(&project)),
            0,
            "关掉的泳道不得下发"
        );
        assert_eq!(
            host.publish_automation(None),
            0,
            "关掉的泳道在 `None` 跳也不得下发"
        );
        assert_eq!(host.automation_counts(), before, "关掉的泳道不产生任何计数");
    }

    /// 判据（**墙钟泵送**）：控制面模式下播放时，墙钟泵送按真实时间推进播放头。
    ///
    /// 1. 停住时泵送返回 0、位置不动（暂停期间不欠量）；
    /// 2. 播放时 `50 ms` ⇒ 18 量子（48 kHz：2400 帧 ÷ 128 = 18.75，取整 18），
    ///    播放头前进约 92 tick（18 量子 × 128 帧 ÷ 25 帧/tick），`transport_quanta`
    ///    恰好 +18（50 ms 是单跳能足额泵出的时长：100 ms 要 37 量子，超每跳上限 32，
    ///    那是第 4 步的用例）；
    /// 3. 余帧进位：两次 `10 ms`（各 480 帧 = 3.75 量子）共泵 7 量子（不是 3 + 3）；
    /// 4. 每跳上限：`1 s` 的一次性泵送被截到 32 量子，余帧留待后跳追赶；
    /// 5. 再停住 ⇒ 泵送返回 0、位置不动，且停住期间的时长不欠账。
    ///
    /// 时长是**注入的**（`pump_wall_clock_for`），与机器速度无关。夹具前提与 R55
    /// 判据同一份：demo 工程 120 BPM / 960 PPQ / 48 kHz（采样率现读快照，⛔ 不写死
    /// 48000 —— 期望量子数由它现算；余帧与 tick 区间按 48 kHz / 120 BPM 手算，
    /// 因此先断言夹具前提）。位置增量的断言是**区间**（88..=95 tick）：引擎用有理数
    /// 余数进位，单量子 5.12 tick 的零头在 18 个量子里攒出 ±5 tick 的取整差。
    #[test]
    fn wall_clock_pump_advances_the_playhead_while_playing() {
        let project = demo_project();
        let mut host = EngineHost::new();
        host.reload(&project, 4).expect("重建");
        // ⚠ 新引擎沿用"自由跑"默认值（`Playing`，见模块文档"加载即停住"那一段），
        // 因此先显式 `stop()` 立住"停住"前提 —— 与生产 `main.rs` 在装配期调 `stop()`
        // 是同一步；不先停，门看到的就是播放态。
        host.stop();
        let sample_rate = host
            .current_snapshot()
            .expect("重建后必有快照")
            .sample_rate();
        assert_eq!(
            sample_rate, 48_000,
            "夹具前提：demo 工程是 48 kHz（余帧与 tick 区间按它手算）"
        );
        // 量子数期望值的算式（与实现同一把尺子）：`经过秒数 × 采样率 ÷ 128`，取整。
        let quanta_for = |millis: u64| -> u64 {
            (millis as f64 / 1000.0 * f64::from(sample_rate) / DEFAULT_BLOCK_FRAMES as f64) as u64
        };

        // 1. 停住时不泵（锚点也没立起来）。
        assert_eq!(
            host.pump_wall_clock_for(std::time::Duration::from_millis(100)),
            0,
            "停住时墙钟泵送必须返回 0"
        );
        let stopped_ticks = host.transport().position_ticks;

        // 公共入口第一跳只立锚点、不泵（确定性：与墙钟无关）。
        let playing = host.play();
        assert!(
            playing.state.is_running(),
            "play() 之后必须是播放态（实得 {:?}）",
            playing.state
        );
        assert_eq!(host.pump_wall_clock(), 0, "锚点刚立的第一跳只记时、不泵");

        // 2. 播放时 50 ms ⇒ 18 量子，播放头与 `transport_quanta` 同步前进。
        let quanta_before = host
            .engine_stats()
            .expect("控制驱动必有统计")
            .transport_quanta;
        let ticks_before = host.transport().position_ticks;
        let pumped = host.pump_wall_clock_for(std::time::Duration::from_millis(50));
        assert_eq!(pumped, quanta_for(50), "50 ms 必须泵出期望的量子数");
        assert_eq!(
            host.engine_stats()
                .expect("控制驱动必有统计")
                .transport_quanta,
            quanta_before + pumped,
            "`transport_quanta` 必须恰好 +{pumped}"
        );
        let tick_delta = host.transport().position_ticks - ticks_before;
        assert!(
            (88..=95).contains(&tick_delta),
            "18 量子必须让播放头前进约 92 tick（实得 {tick_delta}）"
        );
        assert_ne!(
            host.transport().position_ticks,
            stopped_ticks,
            "泵送后位置必须离开停住时的 tick"
        );

        // 3. 余帧进位：先停住清掉上一步的余帧（96 帧），再播，两次 10 ms 共泵 7 量子。
        host.stop();
        assert_eq!(
            host.pump_wall_clock_for(std::time::Duration::from_millis(100)),
            0,
            "停住后泵送必须返回 0（且清掉余帧）"
        );
        let playing = host.play();
        assert!(playing.state.is_running(), "再 play() 必须是播放态");
        let first = host.pump_wall_clock_for(std::time::Duration::from_millis(10));
        let second = host.pump_wall_clock_for(std::time::Duration::from_millis(10));
        assert_eq!(first, 3, "第一个 10 ms：480 帧 = 3.75 量子 ⇒ 3");
        assert_eq!(second, 4, "第二个 10 ms：480 + 96 余帧 = 4.5 量子 ⇒ 4");
        assert_eq!(
            first + second,
            7,
            "两次 10 ms 共 20 ms = 7.5 量子 ⇒ 7（无进位会是 6）"
        );

        // 4. 每跳上限：1 s 一次性泵送被截到 32 量子，余帧留待后跳追赶。
        let capped = host.pump_wall_clock_for(std::time::Duration::from_secs(1));
        assert_eq!(
            capped, WALL_CLOCK_PUMP_MAX_QUANTA_PER_TICK,
            "1 s 的泵送必须被截到每跳上限"
        );
        let follow_up = host.pump_wall_clock_for(std::time::Duration::ZERO);
        assert_eq!(
            follow_up, WALL_CLOCK_PUMP_MAX_QUANTA_PER_TICK,
            "余帧必须留待后跳追赶（不是丢掉）"
        );

        // 5. 再停住 ⇒ 泵送返回 0、位置不动，且停住期间的时长不欠账。
        let ticks_before_stop = host.transport().position_ticks;
        host.stop();
        assert_eq!(
            host.pump_wall_clock_for(std::time::Duration::from_secs(1)),
            0,
            "停住后 1 s 的泵送也必须返回 0"
        );
        assert_eq!(
            host.transport().position_ticks,
            ticks_before_stop,
            "停住时泵送不得移动位置"
        );
        let playing = host.play();
        assert!(playing.state.is_running(), "第三次 play() 必须是播放态");
        assert_eq!(
            host.pump_wall_clock_for(std::time::Duration::from_millis(50)),
            quanta_for(50),
            "恢复播放只泵这一跳的 50 ms，停住期间的 1 s 不欠账"
        );
    }

    // ---------------------------------------------------------------------
    // 任务单 `#260`：`TrackPan` 必须**独立于** `TrackVolume` 被采样
    // ---------------------------------------------------------------------

    /// 只有一条开着的 `TrackPan` 泳道、**没有**任何 `TrackVolume` 泳道的轨。
    ///
    /// demo 工程（`yeban_model::samples::demo_automation_lanes`）的**贝斯轨**（slot 1）
    /// 就是这种轨 ⇒ 它是 `#260` 的复现夹具，⛔ 不另造夹具（否则测的就不是产品工程）。
    fn pan_only_track(project: &YebanProjectV1) -> EntityId {
        let mut found: Vec<EntityId> = Vec::new();
        for (id, track) in &project.tracks {
            let has_enabled_pan = track.automation_lanes.values().any(|lane| {
                lane.read_enabled && matches!(lane.target, AutomationTarget::TrackPan { .. })
            });
            let has_volume = track
                .automation_lanes
                .keys()
                .any(|target| matches!(target, AutomationTarget::TrackVolume { .. }));
            if has_enabled_pan && !has_volume {
                found.push(*id);
            }
        }
        assert_eq!(
            found.len(),
            1,
            "夹具前提：demo 恰好一条「只有声相泳道」的轨（实得 {found:?}）"
        );
        found.remove(0)
    }

    /// 只有一条开着的 `TrackVolume` 泳道、**没有**任何 `TrackPan` 泳道的轨（demo slot 0）。
    fn volume_only_track(project: &YebanProjectV1) -> EntityId {
        let mut found: Vec<EntityId> = Vec::new();
        for (id, track) in &project.tracks {
            let has_enabled_volume = track.automation_lanes.values().any(|lane| {
                lane.read_enabled && matches!(lane.target, AutomationTarget::TrackVolume { .. })
            });
            let has_pan = track
                .automation_lanes
                .keys()
                .any(|target| matches!(target, AutomationTarget::TrackPan { .. }));
            if has_enabled_volume && !has_pan {
                found.push(*id);
            }
        }
        assert_eq!(
            found.len(),
            1,
            "夹具前提：demo 恰好一条「只有音量泳道」的轨（实得 {found:?}）"
        );
        found.remove(0)
    }

    /// 把宿主的命令通道换成判据自己的一条，返回这一跳**真正写进 SPSC 的**事件。
    ///
    /// 这是判据读 `publish_automation` **值**的唯一入口（返回值只有条数）；替换的只是
    /// 通道的消费端 —— `publish_automation` 的代码一位没动。
    fn captured_automation_events(
        host: &mut EngineHost,
        project: &YebanProjectV1,
    ) -> Vec<EngineEvent> {
        let (sender, mut receiver) = event_channel(EVENT_CAPACITY);
        host.events = Some(sender);
        let written = host.publish_automation(Some(project));
        let mut scratch = [EngineEvent::Idle; 8];
        let drained = receiver.drain_into(&mut scratch);
        assert_eq!(drained, written, "写进去的条数与读回来的必须一致");
        assert_eq!(receiver.pending(), 0, "一条判据只取这一跳，通道必须取空");
        scratch[..drained].to_vec()
    }

    /// 事件 → `(实体, 槽位, 值)`；⛔ 非 `SetParam` 一律 panic（不静默过滤）。
    fn param_events(events: &[EngineEvent]) -> Vec<(EntityId, u16, f32)> {
        events
            .iter()
            .map(|event| match event {
                EngineEvent::SetParam { target, value } => (target.entity, target.slot, *value),
                other => panic!("自动化只允许下发 SetParam，实得 {other:?}"),
            })
            .collect()
    }

    /// 给一条轨补一条宏参数＋一条 `Macro` 泳道（T-FIX-2012325 判据夹具）。
    ///
    /// 宏参数 push 进轨的 `macros`（下标即 `macro_index`），泳道以
    /// `AutomationTarget::Macro { track_id, macro_index }` 为键插进同一条轨。
    /// ⚠ `points` 的键必须是点自己的 `id`（与 `automation_points` 同一条规则）。
    fn add_macro_lane(
        project: &mut YebanProjectV1,
        track_id: EntityId,
        mappings: Vec<MacroMapping>,
        points: &[(u64, f32)],
        read_enabled: bool,
    ) {
        let track = project.tracks.get_mut(&track_id).expect("宏所在的轨必须在");
        let macro_index = track.macros.len();
        track.macros.push(MacroParameter {
            name: "Macro".to_owned(),
            value: 0.0,
            mappings,
        });
        let target = AutomationTarget::Macro {
            track_id,
            macro_index,
        };
        track.automation_lanes.insert(
            target,
            AutomationLane {
                target,
                points: automation_points(points),
                read_enabled,
                write_mode: AutomationWriteMode::Off,
                domain: None,
            },
        );
    }

    /// ⭐ T-FIX-2012325：宏级联进实时音量 —— 实时下发增益与离线
    /// `TrackGainAutomation::last_db` 同一值（监听与导出同一口径）。
    ///
    /// 夹具：鼓轨（静态推子 -3.2 dB）音量泳道 tick 0 = -3.2 dB；宏 `depth = 6.0`、
    /// tick 0 宏值 1.0 ⇒ 级联偏移 +6 dB ⇒ 合成值 2.8 dB。
    /// 修前实时只发泳道值（增益 1.0）；修后发合成值。
    #[test]
    fn macro_cascade_is_published_in_realtime_and_matches_offline() {
        let mut project = demo_project();
        let drums = demo_id("T1");
        add_macro_lane(
            &mut project,
            drums,
            vec![MacroMapping {
                target: AutomationTarget::TrackVolume { track_id: drums },
                depth: 6.0,
            }],
            &[(0, 1.0), (960, 0.0)],
            true,
        );
        // 离线：同一工程、同一 tick 的合成 dB。
        let mut offline =
            yeban_render::automation::TrackGainAutomation::new(&project, drums, 48_000);
        assert!(!offline.is_identity(), "有非零宏级联 ⇒ 不得走恒等快路径");
        let mut probe = vec![1.0_f32; 1];
        offline.apply_ratio_block(&mut probe, 0, 1, 1);
        let offline_db = offline.last_db().expect("首块必须有合成 dB");
        assert!(
            (offline_db - 2.8).abs() < 1e-6,
            "离线合成值应为 2.8 dB，实得 {offline_db}"
        );
        // 实时：同一工程、同一 tick 下发的增益。
        let mut host = EngineHost::new();
        let events = captured_automation_events(&mut host, &project);
        let params = param_events(&events);
        let gain = params
            .iter()
            .find(|(entity, slot, _)| *entity == drums && *slot == TRACK_GAIN_SLOT)
            .map(|(_, _, value)| *value)
            .expect("鼓轨音量必须下发一条");
        let expected = db_to_gain(offline_db) / db_to_gain(-3.2);
        assert!(
            (gain - expected).abs() < 1e-6,
            "实时增益 {gain} 必须等于离线合成值换算 {expected}"
        );
        // 真探针：修前这里是 1.0（只有泳道值 -3.2 dB ÷ 静态 -3.2 dB）。
        assert!(
            (gain - 1.0).abs() > 0.5,
            "级联必须真的移动了增益（实得 {gain}，修前为 1.0）"
        );
    }

    /// ⭐ T-FIX-2012325：无本泳道、只有宏级联的目标 —— 实时也要下发静态值＋偏移。
    ///
    /// 夹具：铺底轨（静态推子 -8.4 dB）**没有**音量泳道；宏在鼓轨上，映射到
    /// 铺底音量，`depth = 6.0`、tick 0 宏值 1.0 ⇒ 合成值 -2.4 dB。
    /// 修前这类目标一条都不发（监听静默丢宏）；修后发一条。
    #[test]
    fn macro_only_volume_target_is_published_in_realtime() {
        let mut project = demo_project();
        let drums = demo_id("T1");
        let pad = demo_id("T3");
        add_macro_lane(
            &mut project,
            drums,
            vec![MacroMapping {
                target: AutomationTarget::TrackVolume { track_id: pad },
                depth: 6.0,
            }],
            &[(0, 1.0), (960, 0.0)],
            true,
        );
        // 离线对照：同一工程、同一 tick 的合成 dB。
        let mut offline = yeban_render::automation::TrackGainAutomation::new(&project, pad, 48_000);
        assert!(!offline.is_identity(), "有非零宏级联 ⇒ 不得走恒等快路径");
        let mut probe = vec![1.0_f32; 1];
        offline.apply_ratio_block(&mut probe, 0, 1, 1);
        let offline_db = offline.last_db().expect("首块必须有合成 dB");
        assert!(
            (offline_db - (-2.4)).abs() < 1e-6,
            "离线合成值应为 -2.4 dB，实得 {offline_db}"
        );
        // 实时：铺底轨必须有一条音量事件（修前一条都没有）。
        let mut host = EngineHost::new();
        let events = captured_automation_events(&mut host, &project);
        let params = param_events(&events);
        let gain = params
            .iter()
            .find(|(entity, slot, _)| *entity == pad && *slot == TRACK_GAIN_SLOT)
            .map(|(_, _, value)| *value)
            .expect("无本泳道的级联独占目标必须下发一条");
        let expected = db_to_gain(offline_db) / db_to_gain(-8.4);
        assert!(
            (gain - expected).abs() < 1e-6,
            "实时增益 {gain} 必须等于离线合成值换算 {expected}"
        );
    }

    /// ⭐ T-FIX-2012325：宏级联进实时声相 —— 合成声相值与越界钳制。
    ///
    /// 贝斯轨声相泳道 tick 0 = -1.0（硬左）；宏 `depth = 0.5`、tick 0 宏值 1.0
    /// ⇒ 合成声相 -0.5。另起一例：铺底轨无声相泳道（静态声相 0.0），宏映射
    /// `depth = 1.8` ⇒ 合成 1.8，钳到 1.0（与离线 `composed_pan_at` 同一条钳制）。
    #[test]
    fn macro_cascade_pan_is_published_and_clamped() {
        let mut project = demo_project();
        let bass = demo_id("T2");
        let drums = demo_id("T1");
        let pad = demo_id("T3");
        let law = PanLaw::from_model(project.audio_config.pan_law);
        add_macro_lane(
            &mut project,
            bass,
            vec![MacroMapping {
                target: AutomationTarget::TrackPan { track_id: bass },
                depth: 0.5,
            }],
            &[(0, 1.0), (960, 0.0)],
            true,
        );
        add_macro_lane(
            &mut project,
            drums,
            vec![MacroMapping {
                target: AutomationTarget::TrackPan { track_id: pad },
                depth: 1.8,
            }],
            &[(0, 1.0), (960, 0.0)],
            true,
        );
        let mut host = EngineHost::new();
        let events = captured_automation_events(&mut host, &project);
        let params = param_events(&events);
        // 贝斯：合成声相 -0.5 ⇒ 等功率左右增益。
        let (expected_left, expected_right) = centered_pan_gains(-0.5, law);
        let bass_left = params
            .iter()
            .find(|(entity, slot, _)| *entity == bass && *slot == TRACK_PAN_LEFT_SLOT)
            .map(|(_, _, value)| *value)
            .expect("贝斯左声相必须下发");
        let bass_right = params
            .iter()
            .find(|(entity, slot, _)| *entity == bass && *slot == TRACK_PAN_RIGHT_SLOT)
            .map(|(_, _, value)| *value)
            .expect("贝斯右声相必须下发");
        assert!(
            (bass_left - expected_left.max(0.0)).abs() < 1e-6,
            "贝斯左增益 {bass_left} 应为 {expected_left}",
        );
        assert!(
            (bass_right - expected_right.max(0.0)).abs() < 1e-6,
            "贝斯右增益 {bass_right} 应为 {expected_right}",
        );
        // 铺底：合成 1.8 钳到 1.0（硬右）⇒ 左 0、右 1。
        let pad_left = params
            .iter()
            .find(|(entity, slot, _)| *entity == pad && *slot == TRACK_PAN_LEFT_SLOT)
            .map(|(_, _, value)| *value)
            .expect("铺底左声相必须下发");
        let pad_right = params
            .iter()
            .find(|(entity, slot, _)| *entity == pad && *slot == TRACK_PAN_RIGHT_SLOT)
            .map(|(_, _, value)| *value)
            .expect("铺底右声相必须下发");
        assert_eq!(pad_left, 0.0, "钳到硬右时左增益必须为 0");
        assert!(
            (pad_right - 1.0).abs() < 1e-6,
            "钳到硬右时右增益必须为 1，实得 {pad_right}"
        );
    }

    /// ⭐ T-FIX-2012325：`Macro` 泳道的未落地判定跟级联落点走 —— 有落地映射
    /// 不计，未映射 / 指无落点目标 / `depth == 0` / 空泳道仍计。
    #[test]
    fn macro_lane_unapplied_predicate_follows_the_cascade_landing() {
        let mut project = demo_project();
        let drums = demo_id("T1");
        let bass = demo_id("T2");
        let pad = demo_id("T3");
        let lead = demo_id("T4");
        let strings = demo_id("T5");
        // (a) 有落地映射（鼓轨音量，depth 6.0）⇒ 不计。
        add_macro_lane(
            &mut project,
            drums,
            vec![MacroMapping {
                target: AutomationTarget::TrackVolume { track_id: drums },
                depth: 6.0,
            }],
            &[(0, 1.0)],
            true,
        );
        // (b) 无映射 ⇒ 计。
        add_macro_lane(&mut project, bass, vec![], &[(0, 1.0)], true);
        // (c) 指 MidiCc（实时无落点）⇒ 计。
        add_macro_lane(
            &mut project,
            pad,
            vec![MacroMapping {
                target: AutomationTarget::MidiCc {
                    track_id: pad,
                    controller: 7,
                    channel: None,
                },
                depth: 6.0,
            }],
            &[(0, 1.0)],
            true,
        );
        // (d) depth == 0 ⇒ 计。
        add_macro_lane(
            &mut project,
            lead,
            vec![MacroMapping {
                target: AutomationTarget::TrackVolume { track_id: lead },
                depth: 0.0,
            }],
            &[(0, 1.0)],
            true,
        );
        // (e) 空泳道（有点才有宏值）⇒ 计。
        add_macro_lane(
            &mut project,
            strings,
            vec![MacroMapping {
                target: AutomationTarget::TrackVolume { track_id: strings },
                depth: 6.0,
            }],
            &[],
            true,
        );
        // ⚠ 不用闭包取泳道：闭包省略的生命周期不把返回引用绑到入参上，
        // 直接绑五个引用（与 `&project` 同为共享借用，无冲突）。
        let macro_lane = |track_id: EntityId| AutomationTarget::Macro {
            track_id,
            macro_index: 0,
        };
        let drums_lane = project
            .automation_lane(&macro_lane(drums))
            .expect("宏泳道必须在");
        let bass_lane = project
            .automation_lane(&macro_lane(bass))
            .expect("宏泳道必须在");
        let pad_lane = project
            .automation_lane(&macro_lane(pad))
            .expect("宏泳道必须在");
        let lead_lane = project
            .automation_lane(&macro_lane(lead))
            .expect("宏泳道必须在");
        let strings_lane = project
            .automation_lane(&macro_lane(strings))
            .expect("宏泳道必须在");
        assert!(
            !automation_lane_is_unapplied(&project, drums_lane),
            "有落地映射的宏泳道不得计未落地"
        );
        assert!(
            automation_lane_is_unapplied(&project, bass_lane),
            "无映射的宏泳道必须计未落地"
        );
        assert!(
            automation_lane_is_unapplied(&project, pad_lane),
            "指 MidiCc 的宏泳道必须计未落地"
        );
        assert!(
            automation_lane_is_unapplied(&project, lead_lane),
            "depth == 0 的宏泳道必须计未落地"
        );
        assert!(
            automation_lane_is_unapplied(&project, strings_lane),
            "空泳道的宏泳道必须计未落地"
        );
        let breakdown = unapplied_automation_lanes(&project);
        assert_eq!(
            breakdown.macro_lanes, 4,
            "四条无落地宏泳道（b/c/d/e），实得 {}",
            breakdown.macro_lanes
        );
    }

    /// 一个自动化点（判据夹具）。
    fn automation_point(tick: u64, value: f32) -> AutomationPoint {
        AutomationPoint {
            id: EntityId::new(),
            tick,
            value,
            curve: CurveType::Linear,
        }
    }

    /// 一串点 → 泳道的 `points` 表。
    ///
    /// ⚠ **键必须是点自己的 `id`**（`points: BTreeMap<EntityId, AutomationPoint>`）——
    /// 键与内嵌 id 不一致会被 `project.validate()` 判 `EntityKeyMismatch`。
    fn automation_points(points: &[(u64, f32)]) -> BTreeMap<EntityId, AutomationPoint> {
        points
            .iter()
            .map(|(tick, value)| {
                let point = automation_point(*tick, *value);
                (point.id, point)
            })
            .collect()
    }

    /// ⭐ **`#260` 判据 1 + 2**：**只有声相泳道**的轨 ⇒ 修前 **0 条**、修后 **2 条**
    /// （`TRACK_PAN_LEFT_SLOT` ＋ `TRACK_PAN_RIGHT_SLOT`），值落在等功率曲线上。
    ///
    /// demo 贝斯轨在 tick 0 的声相是 **-1.0**（硬左）⇒ 等功率 `(cos 0, sin 0) = (1.0, 0.0)`。
    /// 采样时点 = `transport().position_ticks`；本判据不建引擎 ⇒ 它是 `cold()` 的 **0**
    /// （⛔ 不注入墙钟：`#260` 只改"哪些泳道被采样"，不改采样时点）。
    #[test]
    fn pan_automation_is_sampled_without_a_volume_lane() {
        let project = demo_project();
        let bass = pan_only_track(&project);
        let mut host = EngineHost::new();
        let events = captured_automation_events(&mut host, &project);
        let params = param_events(&events);
        println!("### #260 pan-only events = {params:?}");
        let bass_events: Vec<(EntityId, u16, f32)> = params
            .iter()
            .copied()
            .filter(|(entity, _, _)| *entity == bass)
            .collect();
        // ⚠ 总数里还有 demo **另一条轨**（鼓，slot 0）的音量 1 条 —— 那是既有行为，
        //    本判据只对贝斯轨这一格下断言（⛔ 不看总数就以为"多发"）。
        assert_eq!(
            bass_events.len(),
            2,
            "修前这条轨恒为 0 条（声相段嵌在 `TrackVolume` 分支的 `if let` 里面，\
             音量泳道缺失时 `continue` 把整段跳过了）"
        );
        assert_eq!(
            bass_events,
            vec![
                (bass, TRACK_PAN_LEFT_SLOT, 1.0),
                (bass, TRACK_PAN_RIGHT_SLOT, 0.0),
            ],
            "声相 = -1.0 ⇒ 等功率曲线 (cos 0, sin 0) = (1.0, 0.0)"
        );
        assert_eq!(
            params.len(),
            3,
            "同一次采样里 demo 鼓轨的音量 1 条 ＋ 贝斯声相 2 条"
        );
        assert_eq!(host.automation_counts(), (3, 0), "三条都写进去了、没有丢");
        assert_eq!(host.automation_unapplied(), 0, "声相泳道不是「未落地」");
    }

    /// ⭐ **`#260` 判据 2（值）**：没有音量泳道的轨，声相仍由**同一个** `pan_gains`
    /// 折成**绝对**左右增益（等功率 −3 dB：`L² + R² = 1`）。
    ///
    /// 值用**独立字面量**断言（`cos(π/8)` / `sin(π/8)`），⛔ 不在判据里调 `pan_gains`
    /// 自证（那等于用被测函数证明被测函数）。
    #[test]
    fn a_pan_only_lane_lands_on_the_equal_power_curve() {
        let mut project = demo_project();
        let bass = pan_only_track(&project);
        let target = AutomationTarget::TrackPan { track_id: bass };
        let lane = project
            .tracks
            .get_mut(&bass)
            .expect("贝斯轨必须在")
            .automation_lanes
            .get_mut(&target)
            .expect("声相泳道必须在");
        // 平直 -0.5 ⇒ tick 0 处没有插值歧义；θ = (pan + 1)·π/4 = π/8。
        lane.points = automation_points(&[(0, -0.5), (1_920, -0.5)]);
        let mut host = EngineHost::new();
        let params = param_events(&captured_automation_events(&mut host, &project));
        let bass_events: Vec<(EntityId, u16, f32)> = params
            .iter()
            .copied()
            .filter(|(entity, _, _)| *entity == bass)
            .collect();
        assert_eq!(bass_events.len(), 2, "左 + 右两条");
        let left = bass_events[0].2;
        let right = bass_events[1].2;
        println!("### #260 pan=-0.5 ⇒ L={left:.7} R={right:.7}");
        assert!(
            (left - 0.923_879_5).abs() < 1e-6,
            "左增益 {left} ≠ cos(π/8)"
        );
        assert!(
            (right - 0.382_683_43).abs() < 1e-6,
            "右增益 {right} ≠ sin(π/8)"
        );
        assert!(
            (left * left + right * right - 1.0).abs() < 1e-6,
            "等功率 −3 dB：L² + R² 必须 = 1（实得 {}）",
            left * left + right * right
        );
    }

    /// ⭐ **`#260` 判据 3（正对照）**：音量 ＋ 声相**两条都有**的轨 ⇒ **3 条**事件，
    /// 顺序 `[增益, 声相左, 声相右]`、值与修前**逐位相同**（修前它走的就是这条路）。
    ///
    /// 这里补上的那条音量泳道就是 `#259` 的**绕法**（`tests/automation_unapplied.rs` 的
    /// `insert_volume_lane`）在单测侧的等价物；本判据证明它触发的仍是同一批事件，
    /// 因此 `#260` 的修法对这组输入**零字节变化**。
    #[test]
    fn a_track_with_both_lanes_keeps_its_three_events() {
        let mut project = demo_project();
        let bass = pan_only_track(&project);
        let target = AutomationTarget::TrackVolume { track_id: bass };
        project
            .tracks
            .get_mut(&bass)
            .expect("贝斯轨必须在")
            .automation_lanes
            .insert(
                target,
                AutomationLane {
                    target,
                    points: automation_points(&[(0, -3.0), (1_920, -3.0)]),
                    read_enabled: true,
                    write_mode: AutomationWriteMode::Off,
                    domain: None,
                },
            );
        let mut host = EngineHost::new();
        let params = param_events(&captured_automation_events(&mut host, &project));
        println!("### #260 both-lanes events = {params:?}");
        let bass_events: Vec<(EntityId, u16, f32)> = params
            .iter()
            .copied()
            .filter(|(entity, _, _)| *entity == bass)
            .collect();
        assert_eq!(bass_events.len(), 3, "每条轨：音量 1 ＋ 声相 2");
        // demo 贝斯静态 -6 dB、自动化 -3 dB ⇒ 比率 = 10^(3/20) = 1.4125376。
        assert_eq!(bass_events[0].0, bass);
        assert_eq!(bass_events[0].1, TRACK_GAIN_SLOT);
        assert!(
            (bass_events[0].2 - 1.412_537_6).abs() < 1e-6,
            "3 dB 的线性比 = {}",
            bass_events[0].2
        );
        assert_eq!(
            bass_events[1],
            (bass, TRACK_PAN_LEFT_SLOT, 1.0),
            "顺序必须是 [增益, 声相左, 声相右]（修前修后逐位相同）"
        );
        assert_eq!(bass_events[2], (bass, TRACK_PAN_RIGHT_SLOT, 0.0));
        assert_eq!(params.len(), 4, "贝斯 3 条 ＋ demo 鼓轨的音量 1 条");
        assert_eq!(host.automation_counts(), (4, 0));
    }

    /// ⭐ **`#260` 判据 4**：**只有音量泳道**的轨 ⇒ 仍只发 **1** 条（⛔ 不多发）。
    #[test]
    fn a_track_with_only_a_volume_lane_still_publishes_one_event() {
        let project = demo_project();
        let drums = volume_only_track(&project);
        let mut host = EngineHost::new();
        let params = param_events(&captured_automation_events(&mut host, &project));
        println!("### #260 volume-only events = {params:?}");
        let drums_events: Vec<(EntityId, u16, f32)> = params
            .iter()
            .copied()
            .filter(|(entity, _, _)| *entity == drums)
            .collect();
        assert_eq!(
            drums_events.len(),
            1,
            "只有音量 ⇒ 一条，⛔ 不因为并列结构多发"
        );
        // demo slot 0 的自动化点 A1 与静态值同为 -3.2 dB ⇒ 比率恰为 1.0。
        assert_eq!(drums_events[0], (drums, TRACK_GAIN_SLOT, 1.0));
        assert_eq!(
            params.len(),
            3,
            "同一次采样里鼓 1 条 ＋ 贝斯声相 2 条（修前是 1 条：声相被跳过）"
        );
    }

    /// ⭐ **`#261` 判据**：一条开着的 `SendGain` 泳道（边在实时侧**有落点**）⇒
    /// ① 它**真的**下发一条 `SetParam { entity: <边>, slot: 4, value: db_to_gain(-6 dB) }`；
    /// ② `send-gain` 的 gauge **不**再数它（它落地了）；③ 声相照发 2 条。
    ///
    /// ⚠ 修前（`#259`/`#260`）这里断言的是"数 1、⛔ 不产生事件" —— 那在当时是实话；
    /// 本单把发送量接进实时侧 ⇒ 旧断言会变成假读数，故按新裁决改写（⛔ 不删判据）。
    #[test]
    fn a_send_gain_lane_lands_as_an_edge_address() {
        let mut project = demo_project();
        let bass = pan_only_track(&project);
        let edge = crate::bridge::demo_id("R1");
        let target = AutomationTarget::SendGain {
            track_id: bass,
            edge_id: edge,
        };
        project
            .tracks
            .get_mut(&bass)
            .expect("贝斯轨必须在")
            .automation_lanes
            .insert(
                target,
                AutomationLane {
                    target,
                    points: automation_points(&[(0, -6.0)]),
                    read_enabled: true,
                    write_mode: AutomationWriteMode::Off,
                    domain: None,
                },
            );
        assert_eq!(
            unapplied_automation_lanes(&project).send_gain,
            0,
            "#261：有落点的 SendGain 已落地 ⇒ 不再计入「未落地」"
        );
        let mut host = EngineHost::new();
        let events = captured_automation_events(&mut host, &project);
        let params = param_events(&events);
        // 地址的 `entity` 是**边身份**（⛔ 不是轨身份）—— 这就是跨边独立的寻址单位。
        assert_eq!(
            params
                .iter()
                .filter(|(entity, slot, _)| *entity == edge && *slot == SEND_GAIN_SLOT)
                .count(),
            1,
            "每条有落点的 SendGain 边恰好一条事件（地址 = 边身份）"
        );
        let value = params
            .iter()
            .find(|(entity, slot, _)| *entity == edge && *slot == SEND_GAIN_SLOT)
            .map(|(_, _, value)| *value)
            .expect("上面刚数过 1 条");
        assert_eq!(
            value,
            db_to_gain(-6.0),
            "**绝对值**语义：值 = db_to_gain(泳道 dB)，⛔ 不除以静态边增益"
        );
        let bass_events: Vec<(EntityId, u16, f32)> = params
            .iter()
            .copied()
            .filter(|(entity, _, _)| *entity == bass)
            .collect();
        assert_eq!(bass_events.len(), 2, "贝斯声相仍是 2 条（发送量不挤掉它）");
        assert_eq!(params.len(), 4, "贝斯声相 2 ＋ 鼓音量 1 ＋ 发送量 1");
        assert_eq!(host.automation_counts(), (4, 0), "四条都真的写进 SPSC");
        assert_eq!(host.automation_unapplied(), 0);
        assert_eq!(host.automation_unapplied_breakdown().send_gain, 0);
        assert_eq!(host.automation_unapplied_breakdown().device_param, 0);
        assert_eq!(host.automation_unapplied_breakdown().macro_lanes, 0);
    }

    /// ⭐ **`#261` 判据（负对照）**：泳道的边**没有实时落点**（这里用一个不存在的
    /// 边身份）⇒ ① 不下发事件；② `send-gain` 数 1（不静默）；③ 声相照旧。
    #[test]
    fn a_send_gain_lane_without_a_landing_is_counted_and_publishes_nothing() {
        let mut project = demo_project();
        let bass = pan_only_track(&project);
        let target = AutomationTarget::SendGain {
            track_id: bass,
            edge_id: EntityId::new(),
        };
        project
            .tracks
            .get_mut(&bass)
            .expect("贝斯轨必须在")
            .automation_lanes
            .insert(
                target,
                AutomationLane {
                    target,
                    points: automation_points(&[(0, -6.0)]),
                    read_enabled: true,
                    write_mode: AutomationWriteMode::Off,
                    domain: None,
                },
            );
        assert_eq!(unapplied_automation_lanes(&project).send_gain, 1);
        let mut host = EngineHost::new();
        let events = captured_automation_events(&mut host, &project);
        let params = param_events(&events);
        assert_eq!(
            params.len(),
            3,
            "没有落点的 SendGain 不产生事件（贝斯声相 2 ＋ 鼓音量 1）"
        );
        assert_eq!(host.automation_counts(), (3, 0));
        assert_eq!(host.automation_unapplied(), 1);
        assert_eq!(host.automation_unapplied_breakdown().send_gain, 1);
    }
    // ⭐⭐ T-FIX-271：走带回执**不得**用全局累计计数给被丢弃的命令补票。

    /// 判据：环满 ＋ 环里残留旧 `Stop`，本批 `Play` 一条都没写进去 ⇒
    /// 旧 `Stop` 被应用时把 `commands_applied` 推过目标，也**不构成**"本批已生效"。
    ///
    /// 这是活尖端缺陷的直接复现（缺陷三处：`publish` 返回值被丢、
    /// `await_device_commands` 只等累计计数、`Transport::apply` 对任何事件 +1）。
    /// 设备腿在本机造不出来（要真声卡），所以本判据**手工装配**设备腿的等价形态：
    /// 有命令通道 + 有读数镜面、没有控制线程里的运行时（⛔ 不推量子）。
    #[test]
    fn a_stale_stop_in_a_full_ring_cannot_vouch_for_a_dropped_play() {
        use std::sync::Arc;
        use yeban_engine::transport::{Transport, TransportMirror};

        let (mut sender, mut receiver) = event_channel(2);
        // 环里先塞满两条**旧** `Stop`（回调还没消费，但已经在环里）。
        for _ in 0..2 {
            let wrote = sender.publish(&[EngineEvent::Transport {
                command: TransportCommand::Stop,
            }]);
            assert_eq!(wrote, 1, "灌环必须真的写进去");
        }

        let mirror = Arc::new(TransportMirror::new());
        let mut host = EngineHost::new();
        host.events = Some(sender);
        host.transport_mirror = Some(Arc::clone(&mirror));

        // "音频回调"：稍后把环里的旧事件应用掉并发布读数（计数前进、状态仍是 Stopped）。
        let consumer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let mut transport = Transport::stopped(48_000, 120.0);
            let mut scratch = [EngineEvent::Idle; 8];
            let mut applied = 0usize;
            while receiver.drain_with(&mut scratch, |event| {
                if let EngineEvent::Transport { command } = event {
                    transport.apply(command);
                    applied += 1;
                }
            }) > 0
            {}
            transport.publish(&mirror);
            applied
        });

        // 环满 ⇒ 这条 `Play` 一条都写不进去。旧实现仍会"等计数"（250 ms），
        // 被环里的旧 `Stop` 补票成"已确认"。
        let reading = host.send_transport(&[TransportCommand::Play]);
        let dispatch = host.last_transport_dispatch();
        let applied = consumer.join().expect("回调线程");

        assert_eq!(dispatch.requested, 1);
        assert_eq!(
            dispatch.written, 0,
            "环满时 publish 一条都写不进去 —— 这个事实必须如实记录，⛔ 不能再被丢弃"
        );
        assert!(
            dispatch.is_dropped(),
            "本批被环丢掉了：调用方必须能看见（is_dropped）"
        );
        assert!(
            !dispatch.confirmed,
            "本批一条都没写进去 ⇒ 不得被判为'已确认'（旧实现正是被旧 Stop 的计数补票）"
        );
        assert!(
            !dispatch.is_success(),
            "被丢弃的 Play 不得报成功 —— 旧事件的计数不是本批的证据"
        );
        let after = host.transport();
        assert_eq!(applied, 2, "旧 Stop 真的被应用了（这是补票的来源）");
        assert_eq!(
            after.commands_applied, 2,
            "计数确实被旧事件推过了旧实现的目标（1）"
        );
        assert_eq!(
            after.state,
            TransportState::Stopped,
            "Play 从未落地 ⇒ 引擎仍是停住"
        );
        assert_eq!(
            reading.state,
            TransportState::Stopped,
            "返回值也必须是引擎此刻的真实读数（⛔ 不是'看起来在播'）"
        );
    }

    /// ⭐ `T-FIX-240`：**满环上的 Play 不会就此消失** —— 尾巴留在 pending 队列，
    /// 读者排空旧事件后由心跳补写进环，Play 最终真的生效。
    ///
    /// 设备腿形态（没有控制线程里的运行时）：本线程⛔ 不推量子，因此初始 `publish`
    /// 铁定一条都写不进去 —— 这正是缺陷单"点了播放没反应"的现场。
    #[test]
    fn a_play_dropped_by_a_full_ring_is_retried_until_it_lands() {
        use yeban_engine::transport::{Transport, TransportState};

        let (mut sender, mut receiver) = event_channel(2);
        for _ in 0..2 {
            let wrote = sender.publish(&[EngineEvent::Transport {
                command: TransportCommand::Stop,
            }]);
            assert_eq!(wrote, 1, "灌环必须真的写进去");
        }
        let mut host = EngineHost::new();
        host.events = Some(sender);

        let reading = host.send_transport(&[TransportCommand::Play]);
        let dispatch = host.last_transport_dispatch();
        assert_eq!(dispatch.written, 0, "满环时这条 Play 一条都写不进去");
        assert_eq!(reading.state, TransportState::Stopped, "此刻确实还没生效");

        // 读者把环里的旧 `Stop` 排空（回调的等价形态）。
        let mut transport = Transport::stopped(48_000, 120.0);
        let mut scratch = [EngineEvent::Idle; 8];
        let mut first = 0usize;
        while receiver.drain_with(&mut scratch, |event| {
            if let EngineEvent::Transport { command } = event {
                transport.apply(command);
                first += 1;
            }
        }) > 0
        {}
        assert_eq!(first, 2, "旧事件真的被应用了");

        // 心跳把 pending 补写进已腾空的环（设备腿⛔ 不推量子，只写环）。
        host.heartbeat();

        // 读者再排一次：Play 这一次真的落地。
        let mut second = 0usize;
        while receiver.drain_with(&mut scratch, |event| {
            if let EngineEvent::Transport { command } = event {
                transport.apply(command);
                second += 1;
            }
        }) > 0
        {}
        assert_eq!(second, 1, "补写进去的 Play 必须真的被应用");
        assert_eq!(
            transport.state(),
            TransportState::Playing,
            "满环上的 Play 必须**最终生效**（缺陷单的核心要求）"
        );
    }

    /// ⭐ L-01 判据：设备镜面**不推进**时，GUI 非阻塞派发也必须 `< 5 ms` 返回，
    /// 当帧显示乐观态；超过 1 s 后由心跳回弹镜面真实读数并 `timed_out`。
    #[test]
    fn gui_transport_dispatch_is_immediate_and_rolls_back_when_mirror_stalls() {
        use std::sync::Arc;
        use yeban_engine::transport::TransportMirror;

        let (sender, _receiver) = event_channel(2);
        let mirror = Arc::new(TransportMirror::new());
        let mut host = EngineHost::new();
        host.events = Some(sender);
        host.transport_mirror = Some(Arc::clone(&mirror));

        let started = std::time::Instant::now();
        let reading = host.send_transport_nonblocking(&[TransportCommand::Play]);
        let elapsed = started.elapsed();
        let dispatch = host.last_transport_dispatch();

        assert!(
            elapsed < std::time::Duration::from_millis(5),
            "GUI 派发不得等待设备回调：实际 {elapsed:?}"
        );
        assert_eq!(dispatch.written, 1, "一条命令应写进环");
        assert!(
            !dispatch.confirmed,
            "镜面还没推进 ⇒ 本批后置条件尚未成立（不能假装成功）"
        );
        assert_eq!(
            reading.state,
            TransportState::Playing,
            "当帧必须给界面乐观态（按钮先亮）"
        );
        assert!(
            host.pending_expectation.is_some(),
            "乐观态必须进待确认槽，交心跳校正"
        );

        // 镜面仍停在 Stopped：窗口内心跳继续显示乐观态。
        let frame = host.gui_transport_frame_at(std::time::Instant::now());
        assert!(frame.pending, "1 s 内仍待确认");
        assert_eq!(frame.reading.state, TransportState::Playing);

        // 注入 1 s 之后的时刻（不真的 sleep）：回弹真实读数并置 timed_out。
        let frame = host.gui_transport_frame_at(
            std::time::Instant::now() + std::time::Duration::from_millis(1_100),
        );
        assert!(frame.timed_out, "超时必须回弹，⛔ 不能永远乐观");
        assert!(!frame.pending);
        assert_eq!(
            frame.reading.state,
            TransportState::Stopped,
            "回弹的必须是镜面真实读数（镜面没推进 ⇒ 仍是 Stopped）"
        );
        assert!(host.pending_expectation.is_none(), "回弹后槽必须清空");
    }

    /// ⭐ L-01 判据：镜面真的做出后置条件 ⇒ 下一帧转真实读数并清槽（不误报超时）。
    #[test]
    fn gui_transport_frame_confirms_when_the_mirror_reaches_the_post_condition() {
        use std::sync::Arc;
        use yeban_engine::transport::{Transport, TransportMirror};

        let (sender, _receiver) = event_channel(2);
        let mirror = Arc::new(TransportMirror::new());
        let mut host = EngineHost::new();
        host.events = Some(sender);
        host.transport_mirror = Some(Arc::clone(&mirror));

        let _ = host.send_transport_nonblocking(&[TransportCommand::Play]);
        assert!(host.pending_expectation.is_some());

        let mut transport = Transport::stopped(48_000, 120.0);
        transport.apply(TransportCommand::Play);
        transport.publish(&mirror);

        let frame = host.gui_transport_frame_at(std::time::Instant::now());
        assert!(!frame.pending);
        assert!(!frame.timed_out);
        assert_eq!(frame.reading.state, TransportState::Playing);
        assert!(frame.waited.is_some(), "确认帧应带等待时长回执");
        assert!(host.pending_expectation.is_none());
    }

    /// ⭐ L-01 回执用的**改动前后耗时**：旧同步路径在设备腿不推进时必须等满
    /// `DEVICE_COMMAND_TIMEOUT`；新 GUI 路径同场景 `< 5 ms`。
    #[test]
    fn gui_transport_dispatch_receipt_measures_before_and_after() {
        use std::sync::Arc;
        use yeban_engine::transport::TransportMirror;

        let make_host = || {
            let (sender, _receiver) = event_channel(2);
            let mirror = Arc::new(TransportMirror::new());
            let mut host = EngineHost::new();
            host.events = Some(sender);
            host.transport_mirror = Some(mirror);
            host
        };

        let mut old = make_host();
        let started = std::time::Instant::now();
        let _ = old.send_transport(&[TransportCommand::Play]);
        let before = started.elapsed();

        let mut new = make_host();
        let started = std::time::Instant::now();
        let _ = new.send_transport_nonblocking(&[TransportCommand::Play]);
        let after = started.elapsed();

        println!("L-01 timing: before(blocking)={before:?}, after(nonblocking)={after:?}");
        assert!(
            before >= DEVICE_COMMAND_TIMEOUT,
            "旧路径应等满设备确认超时，实测 {before:?}"
        );
        assert!(
            after < std::time::Duration::from_millis(5),
            "新 GUI 路径必须 < 5 ms，实测 {after:?}"
        );
    }

    /// 判据：回执问的是**后置条件**，⛔ 不是累计计数。
    #[test]
    fn the_batch_receipt_asks_the_post_condition_not_the_cumulative_counter() {
        let playing = TransportReading {
            state: TransportState::Playing,
            position_ticks: 4_096,
            ..TransportReading::cold()
        };
        // 旧事件把计数推到 9，但状态仍是停住 —— 对 `Play` 来说**没有**落地。
        let stopped_with_stale_counter = TransportReading {
            state: TransportState::Stopped,
            commands_applied: 9,
            ..TransportReading::cold()
        };
        assert!(
            !TransportExpectation::of(&[TransportCommand::Play])
                .satisfied_by(&stopped_with_stale_counter),
            "计数再大也不能证明 Play 生效"
        );
        assert!(
            TransportExpectation::of(&[TransportCommand::Play]).satisfied_by(&playing),
            "Play 的后置条件就是状态变 Playing"
        );

        assert!(
            TransportExpectation::of(&[TransportCommand::Stop, TransportCommand::SeekTicks(0)])
                .satisfied_by(&stopped_with_stale_counter),
            "停住并回起点：状态 Stopped ＋ 位置 0"
        );
        assert!(
            !TransportExpectation::of(&[TransportCommand::SeekTicks(1_000)])
                .satisfied_by(&stopped_with_stale_counter),
            "定位的后置条件是位置真的到了，⛔ 不看计数"
        );
    }

    /// 判据（正例）：控制腿（无设备）上 `Play` 真的落地 ⇒ 落点报成功，读数是在播。
    #[test]
    fn the_control_leg_reports_success_only_when_play_really_landed() {
        let project = demo_project();
        let mut host = EngineHost::new();
        host.reload(&project, 0).expect("重建");
        assert!(host.has_engine());

        let reading = host.send_transport(&[TransportCommand::Play]);
        let dispatch = host.last_transport_dispatch();
        assert!(dispatch.channel, "控制腿有命令通道");
        assert_eq!(dispatch.written, 1, "一条命令，一条写进去");
        assert!(dispatch.is_success(), "真的落地了才报成功：{dispatch:?}");
        assert_eq!(reading.state, TransportState::Playing);
    }

    // ---------------------------------------------------------------------
    // T-FIX-537：主总线 `TrackPan` 必须**实时**落地（不再静默跳过、读数也不计）
    // ---------------------------------------------------------------------

    /// 往 demo 工程的**主总线**轨上加一条 `TrackPan` 泳道（平直值，tick 0 处无插值歧义）。
    fn insert_master_pan_lane(project: &mut YebanProjectV1, pan: f32) {
        let master = project.master_bus_track_id;
        let target = AutomationTarget::TrackPan { track_id: master };
        project
            .tracks
            .get_mut(&master)
            .expect("主总线轨必须在")
            .automation_lanes
            .insert(
                target,
                AutomationLane {
                    target,
                    points: automation_points(&[(0, pan), (1_920, pan)]),
                    read_enabled: true,
                    write_mode: AutomationWriteMode::Off,
                    domain: None,
                },
            );
    }

    /// ⭐ **T-FIX-537 判据 1（值）**：主总线 `TrackPan` 泳道 ⇒ 修前 **0 条**、修后 **2 条**
    /// （`MASTER_PAN_LEFT_SLOT` ＋ `MASTER_PAN_RIGHT_SLOT`），值与离线导出**逐位相同**。
    ///
    /// 平直 -0.5 ⇒ tick 0 处没有插值歧义；离线侧 `TrackPanAutomation::apply_pan_block`
    /// 在同一 tick 上给的正是 `centered_pan_gains(pan, |p| pan_gains(p, law))` ——
    /// 本判据按离线那条式子**逐位**断言实时事件的值（`to_bits`），⛔ 不只断言"在曲线上"。
    /// `pan == 0` 的居中规则由判据 2 钉死。
    #[test]
    fn master_bus_trackpan_is_published_with_offline_bitwise_gains() {
        let mut project = demo_project();
        insert_master_pan_lane(&mut project, -0.5);
        let master = project.master_bus_track_id;
        let mut host = EngineHost::new();
        let params = param_events(&captured_automation_events(&mut host, &project));
        println!("### #537 master-pan events = {params:?}");
        let master_events: Vec<(EntityId, u16, f32)> = params
            .iter()
            .copied()
            .filter(|(entity, _, _)| *entity == master)
            .collect();
        assert_eq!(
            master_events.len(),
            2,
            "修前主总线声相恒为 0 条（声相分支跳过母线）；修后左 + 右两条"
        );
        // 离线公式（`yeban_render::automation::centered_pan_gains`，曲线闭包是
        // 引擎的 `pan_gains`）：同一 tick 的值必须与实时事件逐位相同。
        let law = PanLaw::from_model(project.audio_config.pan_law);
        let (expected_left, expected_right) =
            yeban_render::automation::centered_pan_gains(-0.5, |pan| {
                yeban_engine::mixer::pan_gains(pan, law)
            });
        assert_eq!(
            master_events[0],
            (master, MASTER_PAN_LEFT_SLOT, expected_left),
            "主总线声相左增益必须与离线逐位相同"
        );
        assert_eq!(
            master_events[1],
            (master, MASTER_PAN_RIGHT_SLOT, expected_right),
            "主总线声相右增益必须与离线逐位相同"
        );
        // 同一条值也等于引擎侧的 `centered_pan_gains`（两条腿共用同一条落点规则），
        // 并且等于独立字面量（⛔ 不在判据里只调被测函数自证）。
        let (engine_left, engine_right) = centered_pan_gains(-0.5, law);
        assert_eq!(expected_left.to_bits(), engine_left.to_bits());
        assert_eq!(expected_right.to_bits(), engine_right.to_bits());
        assert!(
            (engine_left - 0.923_879_5).abs() < 1e-6,
            "左增益 {engine_left} ≠ cos(π/8)"
        );
        assert!(
            (engine_right - 0.382_683_43).abs() < 1e-6,
            "右增益 {engine_right} ≠ sin(π/8)"
        );
        assert_eq!(
            params.len(),
            5,
            "同一次采样里鼓音量 1 ＋ 贝斯声相 2 ＋ 主总线声相 2"
        );
        assert_eq!(host.automation_counts(), (5, 0), "五条都写进去了、没有丢");
        assert_eq!(
            host.automation_unapplied(),
            0,
            "主总线声相泳道不是「未落地」"
        );
    }

    /// ⭐ **T-FIX-537 判据 2（居中规则＋关灯）**：主总线声相 `pan == 0` ⇒ `(1, 1)`
    /// （⛔ 不是 `0.707/0.707`：自动化过中心不得差 3 dB）；关掉读开关 ⇒ 0 条。
    #[test]
    fn master_bus_trackpan_at_center_is_identity_and_disabled_publishes_nothing() {
        let mut project = demo_project();
        insert_master_pan_lane(&mut project, 0.0);
        let master = project.master_bus_track_id;
        let mut host = EngineHost::new();
        let params = param_events(&captured_automation_events(&mut host, &project));
        let master_events: Vec<(EntityId, u16, f32)> = params
            .iter()
            .copied()
            .filter(|(entity, _, _)| *entity == master)
            .collect();
        assert_eq!(
            master_events.len(),
            2,
            "居中也要发两条（绝对增益，不是省略）"
        );
        assert_eq!(
            master_events,
            vec![
                (master, MASTER_PAN_LEFT_SLOT, 1.0),
                (master, MASTER_PAN_RIGHT_SLOT, 1.0),
            ],
            "pan == 0 ⇒ 逐位 (1, 1)：与离线 `centered_pan_gains` 同一条规则"
        );
        assert_eq!(host.automation_unapplied(), 0);

        // 关灯：主总线声相泳道关掉 ⇒ 一条都不发（其余泳道照旧）。
        let target = AutomationTarget::TrackPan { track_id: master };
        project
            .tracks
            .get_mut(&master)
            .expect("主总线轨必须在")
            .automation_lanes
            .get_mut(&target)
            .expect("主总线声相泳道必须在")
            .read_enabled = false;
        let params = param_events(&captured_automation_events(&mut host, &project));
        assert_eq!(
            params
                .iter()
                .filter(|(entity, _, _)| *entity == master)
                .count(),
            0,
            "关掉的主总线声相泳道不得下发"
        );
        assert_eq!(params.len(), 3, "鼓音量 1 ＋ 贝斯声相 2（主总线 0 条）");
    }
    #[test]
    fn device_health_read_never_waits_for_a_slow_probe() {
        use std::time::{Duration, Instant};

        let watch = super::DeviceHealthWatch::start_with(|| {
            std::thread::sleep(Duration::from_millis(300));
            super::EndpointHealth::Ok
        });
        let started = Instant::now();
        for _ in 0..5 {
            let read = watch.read();
            assert!(read.is_some(), "槽里始终有一个判决，⛔ 不返回 None");
            assert!(
                started.elapsed() < Duration::from_millis(100),
                "UI 读端点槽被后台枚举拖住了: {:?}",
                started.elapsed()
            );
        }
        drop(watch);
    }
}
