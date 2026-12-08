//! # yeban-engine — 实时音频引擎
//!
//! 本 crate 是实时音频权威：cpal 流宿主、`rtrb` 无锁 SPSC、`Arc<EngineSnapshot>`
//! 原子交换与退役回收队列、内部 PDC 延迟补偿、FTZ/DAZ 浮点环境
//! [ARCH-RT-001..005, ARCH-PDC-001..002, ROAD-M2-001..008]。
//!
//! 本 crate **不属于** `#![forbid(unsafe_code)]` 名单（名单为 model/theory/dsp/render）：
//! FTZ/DAZ 设置与快照原子指针的引用计数操作需要 `unsafe`，但每一处都必须附
//! `// SAFETY:` 证明 [AGENTS.md §2 红线 8]。实时回调内禁止任何分配/释放/锁等待/阻塞 I/O
//! [AGENTS.md §2 红线 7]。
//!
//! ## 模块地图
//!
//! | 模块 | 内容 | 规范 ID |
//! | :--- | :--- | :--- |
//! | [`block`] | 固定块长 `AudioBlock` 与栈上 `[f32; N]` 缓冲约定 | [ARCH-RT-001]、[ARCH-DET-001]、[ROAD-M2-007] |
//! | [`fpu`] | FTZ / DAZ 浮点环境开关（x86 MXCSR / aarch64 FPCR） | [ARCH-RT-003]、[ROAD-M2-003] |
//! | [`graph`] | `RoutingGraph` 拓扑排序、关键路径 `L_max`、`D_i` 分配、环形延迟线 | [ARCH-PDC-001]、[ROAD-M2-004] |
//! | [`latency`] | `BASELINE-005` 的**纯计算**一半：标称时延换算、回调抖动统计、机器可读行、以及"没测到 ≠ 达标"的判定（**零 cpal 依赖**，可用 `rustc --test` 单跑）＋ `--loopback` 腿的线性 chirp 与归一化互相关检测器（[`latency::detect_delay_frames`]） | [BASELINE-005]、[ARCH-PDC-002] |
//! | [`level`] | **再导出** `yeban_dsp::meter` 的电平口径（峰值/峰值保持/RMS/平滑/dBFS/钳位/取最新/真峰值）——本 crate 不再持有实现 | [ARCH-UI-002]、[ROAD-M2-008] |
//! | [`insert`] | **每轨插入器件**：`InternalEffect` 设备 → 通道条（`yeban_dsp::channel_strip` 的再导出 + 约定参数名投影；其动态级即 `yeban_dsp::compressor`）＋ 混响（`yeban_dsp::reverb` 的再导出；延迟线只在构造期分配） | [ARCH-RT-001]、[ARCH-DET-001]、[ROAD-M2-006] |
//! | [`drums`] | **每轨鼓机音源**：`InternalInstrument` 设备 + **写全的五个键位名** → `yeban_dsp::drums`（再导出 + 约定参数名投影）。驱动源是**轨道自己的音符调度表**，位置在插入链**之前**；映射不完整 ⇒ 不武装 ⇒ 逐位不变 | [ARCH-RT-001]、[ARCH-RT-004]、[ARCH-DSP-001]、[ARCH-DET-001] |
//! | [`sfz_instrument`] | **每轨 SFZ 音源**：`yeban-sfz` 的摊平表（`PreparedSfz`：区域位掩码 + 预计算速率/增益 + **去重的多采样样本表** ＋ `span` 起点/终点）＋ 定长声部池 `SfzVoicePool`；快照侧只读 `SfzPlan`、分派次序 **鼓机 ＞ SFZ ＞ 复音**；模型给**路径**（`TrackV3.sampler`）⇒ 快照携带"待摊平"项 `PendingSfz`，摊平仍全在**控制侧**（⛔ 引擎不读盘）后经 `EngineSnapshot::with_sfz` ＋ `SfzPlan::prepare_with_samples` 注入；⭐ 循环（`loop_mode`／`loop_start`／`loop_end`）**已实现**（任务 `#91`，判据 `S28`～`S33`）、⭐ 幅度包络（五个 `ampeg_*`）**已实现**（任务 `#92`，判据 `S34`～`S38`），详见 [`sfz_instrument`] 模块文档 | [ARCH-RT-001]、[ROAD-M2-005]、[MUST-GATE-001] |
//! | [`audio_clip`] | ⭐ **每轨音频片段**（`ClipContent::Audio`，任务单 `#135`）：`from_project` 把摆放投影成**绝对帧区间 ＋ 增益 ＋ 素材哈希**，PCM 由控制侧解码后经 `EngineSnapshot::with_audio_asset` 以 `Arc<[f32]>` 注入 ⇒ 实时回调零分配/零 I/O；⛔ 无逐样本游标（位置由走带绝对帧导出）⇒ `EngineRuntime` **＋0 B** | [ARCH-RT-001]、[ARCH-DET-002]、[MUST-GATE-001] |
//! | [`ring`] | UI/模型 → 音频线程的批量无锁 SPSC 事件通道 | [ARCH-RT-001]、[ROAD-M2-007] |
//! | [`routing`] | ⭐ **实时路由计划**（任务单 `#154`）：`RoutingGraph` 的边 → 每个可渲染节点的去向与线性增益；没有音频出边 ⇒ 直连 master（接线前行为） | [MODEL-AST-004]、[ARCH-RT-001] |
//! | [`cc_state`] | **MIDI CC 的会话运行态表**（定长 `[u8; 128]` ＋ 128 位"收到过"位图）：`EngineEvent::ControlChange` 的落点，实时 SFZ 通路的 CC 探针来源 | [ARCH-RT-001]、[MODEL-ISO-001] |
//! | [`param`] | **实时侧参数目标表**：`SetParam` 事件 → 逐样本**平滑**的增益乘子（逐轨槽位 ＋ **主总线**槽位；`yeban_dsp::smoothing` 的消费者） | [ARCH-DSP-001]、[ARCH-RT-001]、[ROAD-M2-007] |
//! | [`snapshot`] | 不可变 `EngineSnapshot`、原子交换槽、退役回收队列 | [ARCH-RT-002]、[ROAD-M2-002] |
//! | [`meter`] | VU / 峰值电平独立高容量 SPSC、每节点电平状态机、UI 60Hz 抽干 | [ARCH-UI-002]、[ROAD-M2-008] |
//! | [`synth`] | 静态预分配声部池与逐样本合成（**真的出声**：整数相位波表 + ADSR + 力度增益；波形可选、双振荡器） | [ARCH-RT-001]、[ARCH-RT-004]、[ARCH-DET-001]、[ROAD-M2-005]、[ROAD-M2-006] |
//! | [`transport`] | **确定性走带状态机**（960 PPQ 整数 tick：`Play`/`Stop`/`SeekTicks`）+ RT→UI 原子读数镜面 | [ARCH-RT-001]、[ARCH-DET-001]、[MODEL-ISO-001]、[ROAD-M2-001] |
//! | [`rt`] | 渲染量子驱动（`EngineRuntime`），**不依赖 cpal** | [ARCH-TOP-002]、[ARCH-RT-001] |
//! | [`rt_probe`] | 实时路径的**可插桩边界**：见证型锁探针 + 单一诊断/I-O 出口 + 线程窗口与外线程计数 | [ARCH-RT-001]、[MUST-GATE-001] |
//! | [`stats_mirror`] | [`rt::EngineStats`] 的**跨线程只读镜像**（一个字段一个原子量；设备腿活跃时控制面仍可读引擎健康读数） | [ARCH-TOP-002]、[ARCH-RT-001]、[ROAD-M2-001] |
//! | `device` | cpal 宿主、配置协商、`NullBackend`（**feature `device`**） | [ARCH-TOP-002]、[ROAD-M2-001] |
//!
//! ## Cargo features：设备 I/O 与 PDC 算法必须能分开消费
//!
//! [docs/adr/ADR-0001 D19] 裁决：PDC 算法（[`graph`]）**不得**引用 cpal，
//! 这样纯离线渲染器 `yeban-render` 可以 `default-features = false` 依赖本 crate，
//! 拿到同一份拓扑排序 + 关键路径 + 环形延迟线，而不被拖入整条声卡驱动栈。
//!
//! | feature | 默认 | 作用 |
//! | :--- | :---: | :--- |
//! | `device` | ✅ | 编译 `cpal` 与 `device` 模块（声卡宿主、配置协商、`NullBackend`） |
//!
//! 关掉 `device` 后仍然可用的公共面：`audio_clip` / `block` / `fpu` / `graph` / `insert` / `latency` / `ring` /
//! `routing` / `snapshot` / `meter` / `synth` / `rt` / `rt_probe` / `param` —— 也就是说"PDC 算法 + 快照交换 + SPSC + **声部合成**
//! + **每轨插入** + **参数目标表** + 渲染量子驱动 + `BASELINE-005` 的纯计算判定"全部可用，只是没有声卡。**判据全部跑在这一侧**（CI 与本机的主路径）。
//!
//! ⚠ [`latency`] 是 `BASELINE-005` 的**工具**那一半，**不是**门禁本身：门禁要求的是
//! **硬件往返时延**。默认腿（`measure_latency` 不带 `--loopback`）测不到它 ——
//! cpal 0.18.2 不暴露硬件时延 API、也没有物理回环；`--loopback` 腿能补上**主机观测的
//! callback→callback 往返**（线性 chirp + 归一化互相关 + 采集比对，见
//! [`latency::detect_delay_frames`]），但那只含驱动缓冲、**不含** DAC/ADC 模拟段。
//! 因此 [`latency::Verdict::WithinTarget`] 在没有**回环证据**时**不可达** ——
//! 这是刻意的，详见 `docs/ledger/audio-latency-notes.md`。
//!
//! **电平口径不在这条 feature 切分的两侧**：它已经上移到零重依赖的 `yeban-dsp`
//! （`yeban_dsp::meter`），本 crate 的 [`level`] 只剩 `pub use`。因此无论 `device`
//! 开或关，电平读数都是同一份实现；混音台/母带/导出也可以直接复用，不必拖入 cpal。
//!
//! ## 线程拓扑（[ARCH-TOP-002]）
//!
//! ```text
//!  [Model / UI 线程]                        [cpal 实时回调线程]
//!        │  publish(snapshot)                     │
//!        ├──────────────► SnapshotSlot.ptr ───────┤ load(Acquire) + Arc 克隆
//!        │                                       │
//!        │  EventSender ──(rtrb, 批量)──────────► EventReceiver
//!        │                                       │
//!        │                                       ├──► MeterPublisher ──► MeterCollector
//!        │                                       │        (rtrb 高容量)
//!        ◄── RetireQueue.drain() ◄───────────────┘ push(旧 Arc<EngineSnapshot>)
//!            (60Hz, 主线程 Drop)
//! ```
//!
//! ## 设计边界（本切片**没有**证明的东西）
//!
//! 1. **声部合成已接入（合成器是最小实现）**：`process_quantum` 现在真的把
//!    **工程的 MIDI 音符**变成样本 —— 模型 → 快照（tick → 样本位置、确定性概率触发、
//!    力度/音量增益）→ 实时侧（整数相位波表读数 + ADSR）→ 逐轨电平 → 立体声母线。
//!    仍然**没有**的：采样播放与 `yeban-sfz` 接入、循环片段展开
//!    （滤波器 / 声相定律 / 母线限制器 / 3 ms 窃取淡出 / 走带与节拍器已由后续切片接通；
//!    `osc1` 电平/失谐投影已由 `line/engine-5` 接通 —— 六个振荡器键见
//!    [`synth::ToneParams`] 的投影规则；**参数自动化平滑已由 `line/engine-6` 接通**
//!    —— `yeban_dsp::smoothing` 的消费者是 [`param`]，它把 `SetParam` 事件变成
//!    逐样本平滑的逐轨增益乘子）。
//!    详见 [`synth`] 的模块文档 §4 与 `docs/ledger/engine-sound-notes.md`。
//!
//!    ⭐ ⭐ **追加修订段（任务单 `#135`，台账第 278 条：⛔ 不改上一段原文）**：上段
//!    "仍然没有的"里，`yeban-sfz` 接入**早已**由 [`sfz_instrument`] 落地（`#66` 起），
//!    而 `ClipContent::Audio` 的采样播放**现在也已**在实时侧发声 —— 走
//!    [`audio_clip`]，⛔ 不经过声部池：摆放被投影成绝对帧区间，PCM 由控制侧注入
//!    （`Arc<[f32]>`），实时逐轨路径只做"绝对帧 → 素材帧 → 乘加"。
//!    ⚠ 默认口径仍静音：控制侧**没有注入 PCM** 时（`from_project` 只投影事实、
//!    解码与读盘在控制侧）`audio_clips` 里的摆放 `pcm == None` ⇒ 输出与接线前逐位相同；
//!    ⛔ 引擎仍然不读盘、⛔ 不重采样、⛔ 不展开 `loop_config`。
//!
//!    ⭐ ⭐ **追加修订段（任务单 `#246`，台账第 278 条：⛔ 不改上一段原文）**：上段
//!    最后一句的 `loop_config` 部分描述的是 `#246` 之前的事实，现仍逐字保留。自
//!    `#246` 起片段循环语义由 [ADR-0010] D1–D3 落定并**下移到 `yeban-model`**
//!    （`ClipPlacement::loop_repeat` / `note_copies`）；[`snapshot`] 的 MIDI 排程
//!    按它**真的展开**多条副本 ⇒ 监听音频真的重复。⚠ 音频循环仍不做（D4 的
//!    `source_offset` 是二期）。
//!
//!    ⭐ ⭐ **追加修订段（任务单 `#249` / `[ADR-0010 D4]`：⛔ 不改上一段原文）**：上一段
//!    最后一句描述的是 `#249` 之前的事实，现仍逐字保留。自 `#249` 起 [`audio_clip`]
//!    按**同一份** `ClipPlacement::loop_repeat` 展开音频摆放，
//!    `AudioClipSpan::source_offset` 指向每遍的素材起点 ⇒ 实时监听里音频片段**真的循环**。
//!    非循环工程仍只产生一个 `source_offset == 0` 的 span ⇒ 与展开之前**逐位相同**。
//! 2. **走带已实现（本切片）**：播放头由 [`rt::EngineRuntime`] 自己持有
//!    （[MODEL-ISO-001] 禁止把挥发性走带状态放进快照），每量子按 [`transport`] 的
//!    整数有理数推进 tick；`Play`/`Stop`/`Pause`/`SeekTicks` 经既有的无锁事件通道
//!    在量子边界生效，停住时输出静音且时钟冻结。**节拍器已接入**（[`metronome`]）：
//!    `transport.metronome_enabled` 投影成快照里的 [`metronome::MetronomePlan`]
//!    （点击波形与拍栅格都在**构造期**算好），实时侧只做"比对 tick + 混一个短包络"；
//!    关掉时整段跳过 ⇒ 输出逐位不变（判据见 `tests/metronome_render.rs`）。
//!    **仍未实现**：预备拍（count-in，`transport.count_in_bars`）、录音
//!    （[`transport::TransportState::Recording`] 已预留但没有入口）、
//!    循环播放、BPM 自动化、时间码显示（UI 侧只做了"从引擎读数格式化"）。
//!    边界见 `docs/ledger/transport-engine-notes.md`。
//!    ⭐ 追加修订段（T-FIX-748）：预备拍的**发声**由 app 侧联动实现——起录时
//!    `yeban-app::host::RecordControl` 启动走带并经
//!    `EngineHost::publish_metronome_override` 强制一份节拍器计划，预备拍结束
//!    （播放头到达起录 tick 或兜底期限）自动恢复起录前走带/节拍器状态；引擎本层
//!    仍不持有预备拍状态（无 RT 倒计时），`count_in_bars` 仍只由 app 侧取数。
//! 2. **实时线程优先级**（[ROAD-M2-001]）**已实现**（2026-11-24，T-FIX-93 第 1 项）：
//!    [`rt_priority`] 模块 —— Linux `sched_setscheduler` / macOS
//!    `thread_policy_set(THREAD_TIME_CONSTRAINT_POLICY)`，结构化响亮失败，
//!    `libc` 依赖经管理侧 T-FIX-93 裁决准许（解锁 `engine-rt-notes.md` §5.2 N3）。
//!    **线程覆盖边界不变**：cpal 0.18 自有回调线程无注入钩子，由宿主在自有线程上显式调用；
//!    Windows 走 cpal `realtime` feature（WASAPI）。
//! 3. **独占模式**（WASAPI Exclusive）cpal 0.18 无 API；`ShareMode::RequireExclusive`
//!    会返回明确错误而不是假装成功。
//! 4. **采样格式**只支持 `f32`（协商失败会返回 `device::DeviceError`），
//!    `i16`/`u16` 的 `FromSample` 转换路径留给后续切片。
//! 5. **PDC 的节点延迟来源**：规范 [ARCH-PDC-001] 要求的
//!    `DeviceDefinition::latency_samples` **已经存在于 `yeban-model`**，
//!    而且是**必需字段** [ADR-0001 D43]（**缺字段由反序列化直接报错**）
//!    ⇒ "未上报"这个状态不存在，读到的 `0` 就是"真的零延迟"。
//!    [`graph::LatencyTable::from_project`] / `from_tracks` 直接按设备链汇总它
//!    ⇒ **默认路径不再需要外部注入**。
//!
//! 规范来源 (Normative):
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §3（`ARCH-RT-001..005`、
//!   `ARCH-PDC-001..002`、`ARCH-TOP-002`、`ARCH-DET-001`）
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` `ROAD-M2-001..008`
//! - `docs/ledger/engine-rt-notes.md`（API 核验出处）
#![deny(missing_docs)]
// 红线 8 [AGENTS.md §2] 只对 model/theory/dsp/render 强制 forbid(unsafe_code)。
// 本 crate 需要 FTZ/DAZ 的 MXCSR/FPCR 写入与快照指针的引用计数操作, 因此**不能**
// 加 forbid —— 但 guard G03 的名单里也没有它, 见 scripts/guards/policy_check.py。

#[allow(unused_macros)]
macro_rules! some_or_return {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => return,
        }
    };
    ($opt:expr, $ret:expr) => {
        match $opt {
            Some(v) => v,
            None => return $ret,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_return {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return,
        }
    };
    ($res:expr, $ret:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return $ret,
        }
    };
}
#[allow(unused_macros)]
macro_rules! some_or_continue {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => continue,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_continue {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => continue,
        }
    };
}

pub mod audio_clip;
pub mod bend_state;
pub mod block;
pub mod cc_state;
#[cfg(feature = "device")]
pub mod device;
pub mod drums;
pub mod external;
pub mod fpu;
pub mod graph;
pub mod input_monitor;
pub mod insert;
pub mod latency;
pub mod level;
pub mod meter;
pub mod metronome;
pub mod mixer;
pub mod param;
pub use yeban_record as record;
pub mod resample;
pub mod ring;
pub mod routing;
pub mod rt;
pub mod rt_priority;
pub mod rt_probe;
pub mod sfz_instrument;
pub mod snapshot;
pub mod stats_mirror;
pub mod synth;
pub mod transport;

/// 本 crate 实现的规范需求 ID（规格 → 测试映射的单一事实源，测试里逐条引用）。
///
/// 与 `docs/ledger/engine-rt-notes.md` §4 的判据表一一对应。
pub const IMPLEMENTED_SPEC_IDS: &[&str] = &[
    "ARCH-RT-001",   // 零分配/零锁/零阻塞 I/O + rtrb 批量 API
    "ARCH-RT-002",   // EngineSnapshot 原子交换 + 退役回收队列
    "ARCH-RT-003",   // FTZ/DAZ
    "ARCH-PDC-001",  // 延迟上报与关键路径对齐
    "ARCH-PDC-002",  // 环形延迟线（时延预算的补偿实现）
    "ARCH-TOP-002",  // 线程模型与通信隔离
    "ARCH-UI-002",   // 电平独立 SPSC + 真峰值/RMS 计量 + UI 取最新
    "ARCH-DET-001",  // L1：固定 128 采样块长 + 逐位确定性
    "MODEL-ISO-001", // 挥发性走带状态不进模型投影（`transport` 自己持有）
    "ARCH-RT-004",   // 声部窃取（静态声部池 + 3ms 窃取淡出已接入；0 帧＝判据注入硬窃取）
    "ARCH-RT-005",   // A/B 盲听：等功率 30ms 瞬切 + 2048 预滚 + 下一拍对齐 + 第二分支持有/准入
    "ROAD-M2-005",   // 静态预分配声部池（SFZ 采样源待接入）
    "ROAD-M2-006",   // 单轨音符触发稳定发声（内置波表；323 款乐器待接入）
    "ROAD-M2-001",   // 音频调度核心（宿主部分）
    "ROAD-M2-002",   // 双缓冲快照原子交换
    "ROAD-M2-003",   // FTZ/DAZ 强制统一
    "ROAD-M2-004",   // 内部 PDC 总架构
    "ROAD-M2-007",   // 批量无锁环形队列
    "ROAD-M2-008",   // VU/峰值电平独立 SPSC + 60Hz 抽干
];
