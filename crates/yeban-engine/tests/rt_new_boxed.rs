//! 判据：`EngineRuntime` 的**装箱构造**（[`EngineRuntime::new_boxed`]，任务单 `#73`）。
//!
//! ## 这一条在防什么
//!
//! Windows 主线程默认栈 ≈ **1 MiB**（PE 头 `StackReserve`），而 macOS / Linux ≈ 8 MiB
//! ⇒ "本机绿"会掩盖一类**只在新平台红**的栈溢出。`EngineRuntime` 的值尺寸是
//! `180144 B`（⭐ 任务单 `#107` 的 CC 表 ＋144 B；本文件也有这条读数），而 `EngineRuntime::new` **按值返回** ⇒ 每个调用点
//! 都要在自己的栈帧里留一份 180144 B 的返回值位；`yeban-app` 的 GUI 那条链
//! （`host::ProductionLoop::start` → `EngineHost::reload`／`open_device` →
//! `engine_host::fresh_runtime` → `EngineRuntime::new`）在**打开设备之前**就已越过
//! 1 MiB ⇒ 开界面即崩（台账 R725 的逐帧读数）。
//!
//! ## 三条判据
//!
//! | # | 判据 | 口径 |
//! | :- | :--- | :--- |
//! | ① | **1 MiB 栈直构** | `std::thread::Builder::stack_size(1 << 20)` 上构造 ＋ 渲染 4 个量子 ⇒ 必须成功 |
//! | ② | **崩溃阈值（二分）** | 两条构造路径各在**子进程**里二分"最小可构造栈"⇒ `new_boxed` 必须**严格低于** `new`（Windows 例外：见下修订注，只断言 `<=`），且 ≤ 1024 KiB |
//! | ③ | **等价性** | 同一夹具、同一量子数 ⇒ `new_boxed` 与按值构造的左右声道**逐位相同**（指纹相等） |
//!
//! ⚠ 为什么 ② 必须走子进程：栈溢出是 `abort`（`fatal runtime error: stack overflow`）
//! ⇒ ⛔ 在判据进程内测不出"崩"那一侧。做法与 `#72` 的 `ulimit -s` 手法同源，只是把
//! "压系统栈限额"换成"显式 `stack_size`"，读数因此精确到 KiB。
//!
//! ⚠ 两条路在判据里是**对称**的：各有一只同形的 `fresh_runtime_*`（对应
//! `engine_host::fresh_runtime`）与一只 `render_*`，唯一差别是"按值还是装箱"。
//! ⛔ 不给出"按值那条多背一份载体"的不对称夹具 —— 那会把阈值差读成假的。
//!
//! ## 本机读数（`-C opt-level=0`，判据二进制实测）
//!
//! | 读法 | `new`（按值） | `new_boxed`（装箱） |
//! | :--- | ---: | ---: |
//! | 自身栈帧（`objdump` 读序言 `sub sp`） | **`224 B`**（改动前 `359312 B`） | **`304 B`** |
//! | 构造期峰值（＋ `write_into` `176416 B` ＋ 器件帧 `129984 B`） | ≈ `306928 B` | ≈ `306704 B` |
//! | **调用者**还要为返回值位留一份 | `180144 B` | ⛔ **0**（只有一个 `Box` 指针） |
//! | 最小可构造栈（本文件 ② 二分） | **`512 KiB`** | **`336 KiB`** |
//!
//! ⇒ ⭐ 装箱把"构造 ＋ 一个量子"的栈阈值压下去 **`176 KiB`**（＝那 180144 B 的返回值位所在的
//! 16 KiB 档；⭐ 任务单 `#107` 的 ＋144 B **没有跨档** ⇒ 本读数不变）。
//! ⚠ 本夹具是**单层**按值交接 ⇒ `new` 在 1 MiB 下**不崩**（阈值 512 KiB）；产物里
//! 真正越过 1 MiB 的是 `yeban-app` 那条**多层**按值交接的 GUI 链（台账 R725 实测逐帧：
//! `start` `543360 B`／`reload` `744528 B`／`fresh_runtime` `360992 B`）——
//! 那半边是**下一单**（app 侧装箱）的事，本单只交引擎侧那一半。
//!
//! ⚠ **修订（任务单 `#173`）**：`EngineRuntime` 的值尺寸现在是 **181 936 B**
//! （`#107` 的 180144 ＋ 主总线插入槽位/计数 **＋1792**）⇒ 本文档表格里的
//! `180144` 是 `#73`/`#107` 当时的实测读数（⛔ 不删）；**阈值差（176 KiB）未重测**，
//! 本文件的可执行判据里没有钉那个差值（只钉 `new_boxed < new` 与 ≤ 1024 KiB）。
//!
//! ⚠ **修订（侧链 v1）**：值尺寸再 **＋32 B**（键抽头池指针 8 B ＋ 填充标记 16 B
//! ＋ 布局对齐填充 8 B；堆上 8192 B 不计入值尺寸）⇒ 仍在 1024 KiB 门槛内；
//! 逐位等价判据钉的尺寸同步改为 `186768`。
//!
//! ⚠ **修订（Anatomy 支 Windows 单腿红，2026-11-06）**：分支上 Windows 两次
//! 测得 `new=208 KiB / new_boxed=208 KiB`（下降 0 KiB），`boxed < by_value`
//! 在 246 行崩；同一分支 Linux 测得 `224 / 176 KiB`（下降 48 KiB），主干
//! Linux `192 / 144 KiB`（下降 48 KiB）。根因不是装箱失效：Anatomy 让
//! `DrumMachine<16>` 从 14384 B 长到 23904 B（每槽 `Generator` 多一个
//! `AnatomyVoice`），构造期栈两边同涨约 19 KiB，差值仍是 48 KiB；但
//! Windows 的线程栈保留按 64 KiB 分配粒度取整（另有一页守卫页），45 KiB
//! 的差值不到一个桶，两边落在同一桶里就量不出严格小于。⇒ 严格小于只在
//! Linux/macOS 断言；Windows 断言 `boxed <= by_value`，另由 ①（1 MiB 下
//! 构造＋渲染）与 ③（尺寸钉 47920 ＋逐位等价）继续覆盖 Windows 腿。
//!
//! ⛔ 本文件**不测** `new_boxed` 与 `new` 的内部结构，只测它们的**栈用量**与**输出**。

mod support;

use std::process::{Command, Stdio};
use std::sync::Arc;

use support::{Fixture, NoteSpec};
use yeban_engine::meter::{MeterPublisher, meter_channel};
use yeban_engine::ring::{EventReceiver, event_channel};
use yeban_engine::rt::EngineRuntime;
use yeban_engine::snapshot::{EngineSnapshot, RetireProducer, SnapshotSlot, retire_channel};
use yeban_model::YebanProjectV1;

/// 子进程探针的模式开关（父进程不设它 ⇒ 探针入口在父进程里是一个空判据）。
const PROBE_MODE: &str = "YB_ENGINE_CTOR_STACK_PROBE";
/// 探针要用的栈大小（KiB）。
const PROBE_KIB: &str = "YB_ENGINE_CTOR_STACK_KIB";
/// 探针入口的测试名（父进程用 `--exact` 只跑它）。
const PROBE_TEST: &str = "ctor_stack_probe_child";
/// Windows 主线程默认栈（PE 头 `StackReserve`，≈ 1 MiB）—— 本文件的目标平台档位。
const WINDOWS_MAIN_STACK_KIB: usize = 1024;
/// 二分的上界：4 MiB。它必须**够**（不够说明夹具坏了，而不是栈的问题）。
const PROBE_MAX_KIB: usize = 4096;
/// 二分的粒度（KiB）。
const PROBE_STEP_KIB: usize = 16;

/// 两条构造路径。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ctor {
    /// 既有 API：**按值返回** ⇒ 调用点要留 `180144 B` 的返回值位。
    ByValue,
    /// 本单新增：**直接在堆上**构造 ⇒ 栈上只有一个 `Box` 指针。
    Boxed,
}

impl Ctor {
    /// 探针协议里的名字。
    const fn probe_value(self) -> &'static str {
        match self {
            Self::ByValue => "value",
            Self::Boxed => "boxed",
        }
    }
}

/// 与 `yeban-app` 的 `engine_host::fresh_runtime` **同形**：按值交出一份运行时。
#[inline(never)]
fn fresh_runtime_value(
    slot: &Arc<SnapshotSlot>,
    retire: RetireProducer,
    events: EventReceiver,
    meters: MeterPublisher,
) -> EngineRuntime {
    EngineRuntime::new(slot, retire, events, meters)
}

/// 同形的一只，但**装箱**交出（本单新增的那条路）。
#[inline(never)]
fn fresh_runtime_boxed(
    slot: &Arc<SnapshotSlot>,
    retire: RetireProducer,
    events: EventReceiver,
    meters: MeterPublisher,
) -> Box<EngineRuntime> {
    EngineRuntime::new_boxed(slot, retire, events, meters)
}

/// 按值那条路：构造 ＋ 渲染，并在这只函数的**帧里**把值管到底（⛔ 不让它逃出去）。
#[inline(never)]
fn render_by_value(
    slot: &Arc<SnapshotSlot>,
    retire: RetireProducer,
    events: EventReceiver,
    meters: MeterPublisher,
    quanta: usize,
) -> support::Render {
    let mut runtime = fresh_runtime_value(slot, retire, events, meters);
    render_quanta(&mut runtime, quanta)
}

/// 装箱那条路（与 [`render_by_value`] 逐字同形，只差构造入口）。
#[inline(never)]
fn render_boxed(
    slot: &Arc<SnapshotSlot>,
    retire: RetireProducer,
    events: EventReceiver,
    meters: MeterPublisher,
    quanta: usize,
) -> support::Render {
    let mut runtime = fresh_runtime_boxed(slot, retire, events, meters);
    render_quanta(&mut runtime, quanta)
}

/// 推 `quanta` 个量子并收下读数（两只 `render_*` 共用；只接引用 ⇒ 栈上不搬大值）。
fn render_quanta(runtime: &mut EngineRuntime, quanta: usize) -> support::Render {
    let mut left = Vec::with_capacity(quanta * 128);
    let mut right = Vec::with_capacity(quanta * 128);
    let mut out = vec![0.0f32; 128 * 2];
    for _ in 0..quanta {
        out.fill(0.0);
        runtime.process_quantum(&mut out, 2);
        for frame in 0..128 {
            left.push(out[frame * 2]);
            right.push(out[frame * 2 + 1]);
        }
    }
    support::Render {
        left,
        right,
        stats: runtime.stats(),
        revision: runtime.revision(),
    }
}

/// 走**产品路径**渲染 `quanta` 个量子（与 `support::render` 同口径，只把构造入口参数化）。
#[must_use]
fn render_via(ctor: Ctor, project: &YebanProjectV1, quanta: usize) -> support::Render {
    let snapshot = EngineSnapshot::from_project(project, 1).expect("夹具必须能编译成快照");
    let slot = SnapshotSlot::new(snapshot);
    let (retire, _queue) = retire_channel(64);
    let (_sender, receiver) = event_channel(64);
    let (publisher, _collector) = meter_channel(4096);
    match ctor {
        Ctor::ByValue => render_by_value(&slot, retire, receiver, publisher, quanta),
        Ctor::Boxed => render_boxed(&slot, retire, receiver, publisher, quanta),
    }
}

/// 判据夹具：主总线 ＋ 一条 MIDI 轨 ＋ 三个**不重叠**的音符。
///
/// 三个音符是为了让"逐位相同"这条判据真的覆盖合成器与电平：全零输出也能指纹相等。
fn fixture() -> Fixture {
    support::note_project(&[
        NoteSpec::at(0, 960, 60, 100),
        NoteSpec::at(960, 960, 64, 90),
        NoteSpec::at(1920, 480, 67, 80),
    ])
}

/// ① Windows 主线程默认栈（1 MiB）下，`new_boxed` 必须能构造**并**渲染。
///
/// ⚠ 这条判据就是"把 Windows 才崩变成本机可判"：`stack_size(1 << 20)` 直接给出
/// 目标平台的那一档，不需要 `ulimit`。
#[test]
fn new_boxed_constructs_on_a_one_mib_stack() {
    let fixture = fixture();
    let quanta = 4;
    let handle = std::thread::Builder::new()
        .stack_size(WINDOWS_MAIN_STACK_KIB * 1024)
        .spawn(move || {
            let render = render_via(Ctor::Boxed, &fixture.project, quanta);
            (render.fingerprint(), render.nonzero(), render.stats.quanta)
        })
        .expect("1 MiB 线程必须能启动");
    let (fingerprint, nonzero, quanta_done) = handle
        .join()
        .expect("1 MiB 栈上构造 new_boxed 不许崩（那正是本单要修的东西）");
    println!(
        "[rt-boxed/1mib] new_boxed @{WINDOWS_MAIN_STACK_KIB} KiB: ok  \
         fingerprint={fingerprint:#018x} nonzero={nonzero} quanta={quanta_done}"
    );
    assert_eq!(quanta_done, quanta as u64, "四个量子必须真的跑完");
    assert!(nonzero > 0, "夹具必须真的出声（否则指纹相等没有牙齿）");
}

/// ② 崩溃阈值（子进程二分）＋ 1 MiB 那一档的直读。
#[test]
fn boxed_constructor_lowers_the_crash_threshold() {
    if std::env::var(PROBE_MODE).is_ok() {
        // 探针子进程里 `--exact` 只跑 `ctor_stack_probe_child`；本判据不会被选中。
        return;
    }
    let by_value = threshold_kib(Ctor::ByValue);
    let boxed = threshold_kib(Ctor::Boxed);
    let by_value_at_default = probe(Ctor::ByValue, WINDOWS_MAIN_STACK_KIB);
    let boxed_at_default = probe(Ctor::Boxed, WINDOWS_MAIN_STACK_KIB);
    println!(
        "[rt-boxed/stack] 最小可构造栈（构造 ＋ 一个量子）：new={by_value} KiB / \
         new_boxed={boxed} KiB ⇒ 下降 {} KiB",
        by_value.saturating_sub(boxed)
    );
    println!(
        "[rt-boxed/stack] @{WINDOWS_MAIN_STACK_KIB} KiB（Windows 主线程默认）: \
         new={} / new_boxed={}",
        reading(by_value_at_default),
        reading(boxed_at_default)
    );
    assert!(
        boxed_at_default,
        "new_boxed 必须能在 Windows 主线程默认栈（{WINDOWS_MAIN_STACK_KIB} KiB）下构造"
    );
    // Windows 上线程栈保留按 64 KiB 分配粒度取整（另有一页守卫页），二分的
    // 16 KiB 读数只能落在 64 KiB 的桶里；装箱省下的栈（`size_of::<EngineRuntime>()`
    // = 45840 B ≈ 45 KiB）不到一个桶 ⇒ 严格小于在 Windows 上量不出来。
    // Windows 腿只断言不劣于按值；严格小于仍由 Linux/macOS 腿在 CI 里钉。
    if cfg!(windows) {
        assert!(
            boxed <= by_value,
            "装箱构造不许比按值更费栈：new={by_value} KiB, new_boxed={boxed} KiB"
        );
    } else {
        assert!(
            boxed < by_value,
            "装箱构造必须把栈阈值压下来：new={by_value} KiB, new_boxed={boxed} KiB"
        );
    }
    assert!(
        boxed <= WINDOWS_MAIN_STACK_KIB,
        "new_boxed 的阈值（{boxed} KiB）必须落在目标平台默认栈之内"
    );
}

/// ③ 等价性（逐位）＋ 尺寸照打。
#[test]
fn boxed_constructor_is_bit_identical_to_by_value() {
    let fixture = fixture();
    let quanta = 64;
    let by_value = render_via(Ctor::ByValue, &fixture.project, quanta);
    let boxed = render_via(Ctor::Boxed, &fixture.project, quanta);
    println!(
        "[rt-boxed/equiv] size_of EngineRuntime={} SynthEngine={} quanta={quanta} \
         new={:#018x} new_boxed={:#018x}",
        core::mem::size_of::<EngineRuntime>(),
        core::mem::size_of::<yeban_engine::synth::SynthEngine>(),
        by_value.fingerprint(),
        boxed.fingerprint(),
    );
    // T-FIX-2004827: EngineRuntime 现读 52_704 B = 52_656 + 48 B（T-FIX-2004761 场景启动字段 active_scene_id/scene_slots_applied，提交 c84d56d63；实测）。
    // T-FIX-2005367: EngineRuntime 现读 52_752 B = 52_704 + 48 B（b33ada06c 实时弯音片：SynthEngine.live_bend: Option<(EntityId, u8)>；bisect + 字段探针实测，归因见本判据注释）。
    // T-FIX-2005298: EngineRuntime 现读 57_312 B = 52_752 + 4_560 B（磁带块 3_364：池/武装表 44 + tape_io 1_024 + tape_upsampled 1_024 + tape_scratch 1_272；延迟块 1_084：池/武装表/参数 60 + delay_scratch 1_024；5 个新计数 40；lane 池/武装表 80；字段合计 4_568，布局重排抵消 8）。
    // T-FIX-2005372: EngineRuntime 现读 57_360 B = 57_312 + 48 B（输入监听片：input_monitor: Arc<InputMonitorControls> 8 B + input_monitor_receiver: Option<RecordReceiver> 32 B；字段本体 40 B，叠加后对齐填充 +8 B，实测 +48 B）。红线 204_800 B 不变，余量 147_440 B。
    // T-FIX-2005449: EngineRuntime 现读 57_488 B = 57_360 + 128 B（交接片：input_monitor_handover: Option<InputMonitorHandoverConsumer> 24 B + input_monitor_retire: Option<InputMonitorRetireProducer> 24 B + input_monitor_staged / input_monitor_pending_retire: Option<RecordReceiver> 各 32 B + input_monitor_handover_stats 24 B；字段本体 136 B，8 B 落进既有对齐填充；字段探针实测）。红线 204_800 B 不变，余量 147_312 B。
    // T-FIX-2006223: EngineRuntime 现读 57_504 B = 57_488 + 16 B（右声道键抽头池 key_taps_r: Box<[[f32; 128]; 16]> 瘦指针 8 B ＋ 布局对齐填充 8 B，实测；堆上 8192 B 不计入值尺寸）。红线 204_800 B 不变，余量 147_296 B。
    // T-FIX-2006378: EngineRuntime 现读 57_536 B = 57_504 + 32 B（新增 3 个响亮计数器 insert_strip_capacity_drops / insert_sample_delay_capacity_drops / insert_lane_multi_device_drops，各 u64 8 B ＝ 24 B，布局对齐填充 8 B；实测）。红线 204800 不变，余量 147264 B。
    assert_eq!(
        core::mem::size_of::<EngineRuntime>(),
        57_536,
        "⭐ T-FIX-2004937 返工重钉：52_656 → 52_704（T-FIX-2004761 场景启动片后基线实测已是 52704 B，原钉值过期；本单 EQ 不动 EngineRuntime）。**T-FIX-68 两容量计数 ＋16 ⇒ 47904；T-FIX-238 回调观测 ＋16 ⇒ 47920**；**`P2`（轨道槽可配）之后从 200112 降到 45648，`P6` 之后为 45680**：声部池/插入池/混响池/卷积池/\
         声相表/键抽头表改成构造期堆分配（`Box<[_]>`）⇒ 结构体只剩瘦指针。\
         ⚠ 逐位相等判据仍然成立：它比的是**音频输出与统计**，⛔ 不是结构体字节。\
         历史读数（⛔ 不删）：装箱构造不该改布局：`EngineRuntime` 的现读尺寸是 194960 B（⭐ **round-robin 片**\
         16 槽 × 512 B = ＋8192 ⇒ 186768 ＋ 8192）\
         （`#107` 的 CC 表 ＋144 → 180144；`#173` 的主总线插入槽位 ＋1792 → 181936；\
         `#261` 的逐边发送量表/平滑器/重放副本 ＋4784 → 186720；\
         ⭐ **S1 第一片**的两个 `u64` 事件计数 ＋16 → 186736；\
         ⭐ 侧链 v1 的键抽头池指针 ＋ 填充标记 ＋ 对齐填充 ＋32 → 186768；\
         ⭐ **通道条 hpf/dyn-eq/width 片** ＋3536 B ⇒ 198496 B（通道条 ＋208 × 17 内联槽位）；门槛改为 200 KiB = 204800）；⭐ **portamento 片** ＋256 B ⇒ 198752 B（池 ＋8，实测）；⭐ **mono-maker 片（`#344`）** ＋544 B ⇒ 199296 B（通道条 ＋32 × 17 内联槽位：side 低通 biquad 5 系数 ＋ 4 状态 ＝ 36 B，对齐后 ＋32）；⭐ **nightfall 片** ＋816 B ⇒ 200112 B（通道条 ＋48 × 17 内联槽位，实测；余量 4688 B）；⭐ **`P6` 插入式限制器片** ＋32 B ⇒ **45680 B**（母线限制器新增 `ceiling: f32` ＋ `true_peak: bool` ＋ `history: [[f32; 3]; 2]`，越过既有对齐填充；窗口已改常量泛型 `Limiter<const W: usize>`，192 帧的环与峰队列**只**长在 `InsertLimiter` 上，运行时不背）； ⭐ **相位对齐片（手动层）＋160 B ⇒ 45 840 B**：`EngineRuntime` 新增 9 个字段：`phase_bank: PhaseBank` 72 B（实测；两条 `Vec` ＋ `armed`／`rebindings`／`processed_blocks` 3 个计数器）、`phase_unarmed_nodes`／`phase_clamped_frames` 各 8 B、`sample_delay_pool: Box<[SampleDelay]>` 与 `armed_sample_delays: Box<[(EntityId, bool)]>` 各 16 B（胖指针）、`armed_sample_delay_slots`／`sample_delay_capacity`／`insert_sample_delay_frames`／`insert_sample_delay_capacity_rejects` 各 8 B；字段本身合计 152 B，余 8 B 为字段重排后的布局填充；延迟线本体在构造期按上限堆分配，⛔ 回调内零分配 [MUST-GATE-001]；余量 204800 − 45840 = 158960 B。⭐ **频段独奏片（Songmap follow-ons (a)）＋48 B ⇒ 45 888 B**：新增 band_solo: BandSoloFilter（Biquad 36 B ＋ sample_rate 4 B ＋ Option<usize> 16 B ＝ 56 B，布局重排后落进 8 B 既有填充，实测 ＋48 B；余量 204800 − 45888 = 158912 B）。 ⭐ **pan stage 4 片 ＋512 B ⇒ 46 400 B**：`EngineRuntime` 新增 `track_scratch_r`（`[f32; 128]` ＝ 512 B，实时回调源侧分声道的右声道暂存）；余量 204800 − 46480 = 158320 B。 ⭐ **逐边 PDC 残余两形状修复片 ＋16 B ⇒ 46 496 B**：`EngineRuntime` 新增 `node_stash: Box<[AudioBlock<DEFAULT_BLOCK_FRAMES>]>`（胖指针 16 B）—— 有入边且非处理型总线节点的自有内容暂存池，与 `routing_buses` 同尺寸；池本体构造期堆分配 ⇒ 回调内零分配 [MUST-GATE-001] 不变；余量 204800 − 46496 = 158304 B。⭐ **逐件＋侧链期 5 片 ＋1392 B ⇒ 52 608 B**：lane 组链一族（记账见 `tests/audio_clip_render.rs` 的 A8：胖指针 192 B ＋组暂存对 1024 B ＋标量 80 B ＋布局填充 96 B）；余量 204800 − 52608 = 152192 B。 ⭐ **T-FIX-523/T-FIX-559 归因 ＋4688 B ⇒ 52 608 B**：BS.1770 真实响度片（`MeterBank.loudness: Option<GatedLoudness>`，bisect 实测 ＋4624 B）＋ 主总线 TrackPan 实时片（`EngineRuntime` 新增 5 个字段，＋64 B）；红线 204800 不变，余量 204800 − 52608 = 152192 B。 ⭐ **192 kHz K 加权标定片（提交 5d33d5ad）＋16 B ⇒ 52 624 B**：`KWeighting.calibration_gain: f64` 经 `GatedLoudness.k` → `MeterBank.loudness` 嵌套进入 `EngineRuntime`，16 B 对齐实测 +16 B（bisect 见 `tests/audio_clip_render.rs` 的 A8 同名归因）；余量 204800 − 52624 = 152176 B。 ⭐ **表头真峰值片（提交 d4d8538a9，T-FIX-2003941）＋16 B ⇒ 52 640 B**：`MeterBank` 新增 `tp_prev_l`／`tp_prev_r`（`[f32; 3]` × 2）；字段本体 24 B，因 16 B 对齐在父结构上实测 ＋16 B。 ⭐ **逐格片段激发片（提交 1607632fc，T-FIX-2004298）＋16 B ⇒ 52 656 B**：`EngineRuntime` 新增 `clip_launch_end_frame: Option<u64>`；三个 `bool` 落进既有填充，⛔ 不加字节。红线 204800 不变，余量 204800 − 52656 = 152144 B。 ⭐ **实时弯音片（提交 b33ada06c，任务单 #136）＋48 B ⇒ 52_752 B**：`SynthEngine` 新增 `live_bend: Option<(EntityId, u8)>`；`EntityId` 是 `Ulid`（16 B 对齐）⇒ 元组 32 B ＋判别字节 ⇒ 48 B；`EngineRuntime.synth` 是内联 `SynthEngine`（`rt.rs:3741`）故 ＋48 B。bisect 实测：`75c7e0088` 现读 52_704 B、`b33ada06c` 首红 52_752 B；字段探针实测：`SynthEngine` 256 → 304 B（＋48）、`EngineEvent` 恒 48 B（`PitchBend` 变体落进既有最大变体，`scratch_events: [EngineEvent; 128]` 不动）、`PolySynth` 恒 6312 B（`live_bend_cents: f32` 落进尾填充）、`SfzVoicePool` 恒 17048 B（`pitch_wheel: Option<u8>` 落进填充）；`PreparedRegion` ＋8 B（`bend_up/down_cents` 两 `i32`）只在堆上 `Vec<PreparedRegion>` 里，⛔ 不进运行时。红线 204800 不变，余量 204800 − 52752 = 152048 B。"
    );
    assert_eq!(
        boxed.fingerprint(),
        by_value.fingerprint(),
        "两条构造路径的左右声道必须逐位相同"
    );
    assert_eq!(boxed.left_bits(), by_value.left_bits());
    assert_eq!(boxed.frames(), by_value.frames());
    assert_eq!(boxed.nonzero(), by_value.nonzero());
    assert_eq!(boxed.revision, by_value.revision);
    assert_eq!(boxed.stats.quanta, by_value.stats.quanta);
    assert_eq!(boxed.stats.meter_frames, by_value.stats.meter_frames);
    assert_eq!(
        boxed.stats.insert_convolution_rejects,
        by_value.stats.insert_convolution_rejects
    );
    assert!(boxed.nonzero() > 0, "夹具必须真的出声");
}

/// 探针入口：**只**在父进程设了 [`PROBE_MODE`] 时干活（否则父进程里它是一个空判据）。
///
/// 它把"夹具 ＋ 通道"在**大栈**上建好，再在 `kib` KiB 的线程上跑
/// **构造 ＋ 一个量子** —— 于是这个线程的栈需求就是那两件事的需求。
#[test]
fn ctor_stack_probe_child() {
    let Ok(mode) = std::env::var(PROBE_MODE) else {
        return;
    };
    let kib: usize = std::env::var(PROBE_KIB)
        .expect("探针必须给出栈大小")
        .parse()
        .expect("栈大小必须是整数 KiB");
    let ctor = match mode.as_str() {
        "value" => Ctor::ByValue,
        "boxed" => Ctor::Boxed,
        other => panic!("未知探针模式 {other}"),
    };
    let fixture = fixture();
    let snapshot = EngineSnapshot::from_project(&fixture.project, 1).expect("夹具必须能编译成快照");
    let slot = SnapshotSlot::new(snapshot);
    let (retire, queue) = retire_channel(64);
    let (_sender, receiver) = event_channel(64);
    let (publisher, _collector) = meter_channel(4096);
    let handle = std::thread::Builder::new()
        .stack_size(kib * 1024)
        .spawn(move || {
            let render = match ctor {
                Ctor::ByValue => render_by_value(&slot, retire, receiver, publisher, 1),
                Ctor::Boxed => render_boxed(&slot, retire, receiver, publisher, 1),
            };
            render.stats.quanta
        })
        .expect("小栈线程必须能启动");
    let quanta = handle.join().expect("小栈线程里的构造不许 panic");
    assert_eq!(quanta, 1, "一个量子必须真的跑完");
    drop(queue);
    println!("[rt-boxed/probe] {mode} @{kib} KiB: ok");
}

/// 二分出"构造 ＋ 一个量子"能跑完的**最小**栈（KiB，[`PROBE_STEP_KIB`] 粒度）。
fn threshold_kib(ctor: Ctor) -> usize {
    let (mut lo, mut hi) = (PROBE_STEP_KIB, PROBE_MAX_KIB);
    assert!(
        probe(ctor, hi),
        "{ctor:?} 在 {hi} KiB 下都跑不完 ⇒ 夹具/采样有问题，⛔ 不是栈阈值"
    );
    while hi - lo > PROBE_STEP_KIB {
        let mid = (lo + hi) / 2 / PROBE_STEP_KIB * PROBE_STEP_KIB;
        if probe(ctor, mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

/// 在**子进程**里用 `kib` KiB 的栈跑一次探针；返回它是否跑完。
///
/// ⚠ 栈溢出会 abort 整个进程 ⇒ 只能这么测；`status.success() == false` 既涵盖
/// 段错误也涵盖判据失败，两者对"这个栈够不够"是同一个答案。
/// ⚠ 子进程的 stdout/stderr 一律**丢掉**：否则十六次探针的输出会混进判据日志
/// （"按测试二进制分组对账"要的是干净的 `test result:` 行）。
fn probe(ctor: Ctor, kib: usize) -> bool {
    let exe = std::env::current_exe().expect("current_exe 必须可读");
    let status = Command::new(exe)
        .args(["--exact", PROBE_TEST])
        .env(PROBE_MODE, ctor.probe_value())
        .env(PROBE_KIB, kib.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("探针子进程必须能启动");
    status.success()
}

/// 把"跑完了没有"翻译成人读的读数。
const fn reading(ok: bool) -> &'static str {
    if ok {
        "绿（构造＋一个量子跑完）"
    } else {
        "红（栈溢出/abort）"
    }
}
