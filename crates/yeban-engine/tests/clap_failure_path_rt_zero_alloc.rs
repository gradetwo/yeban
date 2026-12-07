//! LAT-R03：CLAP 失败路径零分配 / 零锁 / 首次失败旁通。
//!
//! 判据（任务验收）：
//!
//! 1. 计数分配器 + 每块报错桩插件：失败后分配/锁计数为 0；
//! 2. `rt_zero_alloc` 必过（既有套件，见 `tests/rt_zero_alloc.rs`，本文件不重复）；
//! 3. 旁通后终态可见：效果器只被调用一次、后续块干声直通、`has_failed`、
//!    原子错误码、`last_error()` 完整消息。
//!
//! 仪器与 `tests/rt_zero_alloc.rs` 同款：计数型全局分配器（按线程武装）+
//! `yeban_engine::rt_probe`（每块一次 `quantum_enter` 位置见证 +
//! `lock_try_successes` 能力见证）。
//!
//! # 锁计数的诚实说明
//!
//! `std::sync::Mutex` 的加锁没有全局钩子，探针只能计数“阻塞式加锁”这一
//! 类操作（`RtLockProbe::lock`）。因此锁判据由三部分共同支撑：
//! （a）探针窗口 `lock_blocking_attempts == 0 && lock_waits == 0`；
//! （b）结构性：`ExternalEffectSlot` 已没有任何 `Mutex` 字段（核对脚本 grep）；
//! （c）行为：效果器只被调用一次——旧代码每块重试、每块取锁的循环已被旁通消除。
//! 正对照（本文件末尾）证明分配计数器与锁探针各自有判别力。

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use yeban_engine::external::{
    EXTERNAL_EFFECT_PROCESS_FAILED, ExternalEffect, ExternalEffectError, ExternalEffectSlot,
};
use yeban_engine::rt_probe;

// ---------------------------------------------------------------------------
// 计数型全局分配器（按线程武装；与 tests/rt_zero_alloc.rs 同款）
// ---------------------------------------------------------------------------

struct CountingAllocator;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
    static DEALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

fn alloc_armed_here() -> bool {
    ARMED.try_with(Cell::get).unwrap_or(false)
}

// SAFETY: 每个方法都只是“按线程计数 + 原样转发给 `System`”。
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if alloc_armed_here() {
            let _ = ALLOCATIONS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: 由调用方保证 `layout` 合法（`GlobalAlloc` 的契约）。
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if alloc_armed_here() {
            let _ = DEALLOCATIONS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: 由调用方保证 `ptr` 来自本分配器且 `layout` 与分配时一致。
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if alloc_armed_here() {
            let _ = ALLOCATIONS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: 由调用方保证 `ptr`/`layout` 合法且 `new_size > 0`。
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn arm_allocator() {
    ALLOCATIONS.with(|count| count.set(0));
    DEALLOCATIONS.with(|count| count.set(0));
    ARMED.with(|armed| armed.set(true));
}

fn disarm_allocator() -> (u64, u64) {
    ARMED.with(|armed| armed.set(false));
    (ALLOCATIONS.with(Cell::get), DEALLOCATIONS.with(Cell::get))
}

// ---------------------------------------------------------------------------
// 每块都报错的桩插件（调用次数由共享计数器记录）
// ---------------------------------------------------------------------------

struct AlwaysFail {
    calls: Arc<AtomicUsize>,
}

impl ExternalEffect for AlwaysFail {
    fn name(&self) -> &str {
        "AlwaysFail"
    }

    fn process(
        &mut self,
        frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<(), ExternalEffectError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        left[..frames].fill(0.75);
        right[..frames].fill(0.75);
        Err(ExternalEffectError::from_display(
            EXTERNAL_EFFECT_PROCESS_FAILED,
            "CLAP 实时处理失败",
            &"bad clap",
        ))
    }
}

fn failing_slot() -> (ExternalEffectSlot, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let slot = ExternalEffectSlot::new(
        yeban_model::EntityId::new(),
        Box::new(AlwaysFail {
            calls: Arc::clone(&calls),
        }),
        false,
    );
    (slot, calls)
}

/// 1000 块 × 128 帧：失败路径分配/锁/I-O 全 0。
#[test]
fn clap_failure_path_alloc_and_lock_counts_are_zero() {
    const BLOCKS: usize = 1000;
    const FRAMES: usize = 128;

    // 窗口之外建槽、预分配缓冲、声明 RT 线程（顺带温暖探针锁，把首次加锁的
    // 一次性开销挤出测量窗口）。
    let (slot, calls) = failing_slot();
    let mut left = [0.5_f32; FRAMES];
    let mut right = [0.5_f32; FRAMES];
    rt_probe::declare_rt_thread();

    rt_probe::reset_current_thread();
    rt_probe::watch_current_thread();
    arm_allocator();
    for _ in 0..BLOCKS {
        rt_probe::quantum_enter();
        let _ = slot.process(FRAMES, &mut left, &mut right);
    }
    let (allocations, deallocations) = disarm_allocator();
    rt_probe::unwatch_current_thread();
    let window = rt_probe::window_current_thread();

    assert_eq!(
        window.quanta_visits, BLOCKS as u64,
        "位置见证：探针确实走到了每一块"
    );
    assert_eq!(
        window.lock_try_successes + window.lock_try_failures,
        BLOCKS as u64,
        "能力见证：每块都尝试操作那把锁"
    );
    assert!(
        window.lock_try_successes > 0,
        "能力见证：这条路径真的能操作那把锁，因此阻塞锁 0 是测出来的 0；\
         不断言恰好等于块数——同二进制的正对照测试可能在另一线程上瞬间持有探针锁，\
         导致某次 try_lock 失败（只计入 lock_try_failures，不影响阻塞锁读数）"
    );
    assert_eq!(allocations, 0, "失败路径堆分配必须为 0");
    assert_eq!(deallocations, 0, "失败路径堆释放必须为 0");
    assert_eq!(
        window.lock_blocking_attempts, 0,
        "失败路径阻塞式加锁必须为 0"
    );
    assert_eq!(window.lock_waits, 0, "失败路径锁等待必须为 0");
    assert_eq!(window.io_requests, 0, "失败路径 I/O 请求必须为 0");
    assert_eq!(window.io_ops, 0, "失败路径 I/O 发生必须为 0");
    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "1000 块只调用效果器一次：首次失败后旁通，不再重试"
    );
    assert!(slot.has_failed());
    assert_eq!(slot.error_code(), EXTERNAL_EFFECT_PROCESS_FAILED);
    // 控制线程格式化（窗口之外，可分配）。
    assert_eq!(
        slot.last_error().as_deref(),
        Some("CLAP 实时处理失败（AlwaysFail）：bad clap")
    );
}

/// 旁通后终态可见：首块置静音，后续块干声直通，错误记录保持首次那一条。
#[test]
fn clap_failure_bypass_final_state_is_visible() {
    let (slot, calls) = failing_slot();

    // 首块：失败、置静音。
    let mut left = [1.0_f32; 4];
    let mut right = [1.0_f32; 4];
    assert!(!slot.process(4, &mut left, &mut right));
    assert_eq!(left, [0.0; 4]);
    assert_eq!(right, [0.0; 4]);
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    // 后续块：旁通，干声直通。
    for _ in 0..3 {
        let mut left = [0.5_f32; 4];
        let mut right = [0.5_f32; 4];
        assert!(!slot.process(4, &mut left, &mut right));
        assert_eq!(left, [0.5; 4], "旁通后干声直通，不得改动缓冲");
        assert_eq!(right, [0.5; 4]);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 1, "不再重试");
    assert!(slot.has_failed());
    assert_eq!(slot.error_code(), EXTERNAL_EFFECT_PROCESS_FAILED);
    assert_eq!(
        slot.last_error().as_deref(),
        Some("CLAP 实时处理失败（AlwaysFail）：bad clap"),
        "旁通后错误记录保持首次失败那一条"
    );
}

/// 正对照：分配计数器与锁探针各自有判别力（读数非 0 时能变红）。
#[test]
fn counting_instruments_have_teeth() {
    // 分配计数器：窗口内一次 format! 必须被数到。
    arm_allocator();
    let probe = format!("teeth-{}", 1);
    assert!(!probe.is_empty());
    drop(probe);
    let (allocations, deallocations) = disarm_allocator();
    assert!(allocations >= 1, "分配计数器必须数到 format! 的堆分配");
    assert!(deallocations >= 1, "分配计数器必须数到 drop 的堆释放");

    // 锁探针：窗口内一次阻塞式加锁必须被数到。
    rt_probe::declare_rt_thread();
    rt_probe::reset_current_thread();
    rt_probe::watch_current_thread();
    let _guard = rt_probe::rt_path_lock().lock();
    drop(_guard);
    rt_probe::unwatch_current_thread();
    let window = rt_probe::window_current_thread();
    assert_eq!(
        window.lock_blocking_attempts, 1,
        "锁探针必须数到一次阻塞式加锁"
    );
}
