//! 音频实时线程**零分配、无锁唤醒的多核并行子图调度池**。
//!
//! # 设计约束
//! - **零堆分配（RT 路径）**：工作线程与状态在构造期一次性分配，[`RtSubgraphPool::execute_wave`]
//!   运行期不分配任何堆内存、不持互斥锁，满足 `[MUST-GATE-001]`。
//! - **跨核一致 FTZ/DAZ**：每个工作线程启动时统一调用 [`crate::fpu::enable_ftz_daz`]，
//!   保证不同核心上的次正规数行为一致 `[ARCH-RT-003]`。
//! - **确定性归约**：本池只负责并行执行同一拓扑波次内**互不依赖**的子图节点；各节点写入
//!   各自独立的预分配暂存缓冲，波次屏障结束后由音频线程按确定性槽位顺序汇入总线与主总线
//!   `[ARCH-DET-001]`。

use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle, Thread};

/// 实时并行子图工作线程数硬上限（避免核心数极大时过度竞争 L3 缓存与调度延迟）。
pub const MAX_RT_WORKERS: usize = 16;

/// 工作线程在进入 `thread::park()` 之前的自旋次数（覆盖连续音频量子间隔，避免频繁内核唤醒）。
const WORKER_SPIN_ITERS: usize = 512;

/// 音频主线程在波次屏障上连续自旋多少次后让出时间片，避免优先级反转时饿死被抢占的工作线程。
const BARRIER_SPIN_BEFORE_YIELD: u32 = 2048;

/// 单次波次统计快照（诊断与压测观测用）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RtPoolStats {
    /// 构造期拉起的工作线程数（不含音频主线程自身）。
    pub worker_count: usize,
    /// 通过多核波次派发的总次数（`task_count >= 2 && worker_count > 0`）。
    pub waves_dispatched: u64,
    /// 由工作线程完成的子图任务数。
    pub tasks_executed_on_workers: u64,
    /// 由调用线程（音频主线程）原地完成的子图任务数。
    pub tasks_executed_inline: u64,
    /// 成功提升至 OS 实时调度优先级的工作线程数（无权限环境为 0，绝不阻断渲染）。
    pub workers_rt_promoted: usize,
    /// OS 实时调度优先级提升失败的工作线程数（便于诊断权限不足或优先级反转风险）。
    pub workers_rt_promotion_failed: usize,
    /// 波次屏障因等待工作线程而触发有界让出（`yield_now`）的累计次数。
    pub barrier_yields: u64,
}

type TrampolineFn = unsafe fn(*const (), usize);

struct SharedState {
    /// 单调递增的波次纪元；偶数 = 波次关闭/空闲，奇数 = 波次开放/可认领。
    epoch: AtomicU64,
    /// 当前仍在执行某开放波次（可能访问 `job_fn`/`job_ctx`/`next_item`）的工作线程数。
    active_workers: AtomicUsize,
    /// 下一个待认领的任务下标（`0..task_count`）。
    next_item: AtomicUsize,
    /// 本波次尚未完成的任务数（归零即波次屏障完成）。
    remaining: AtomicUsize,
    /// 本波次总任务数。
    task_count: AtomicUsize,
    /// 当前作用域闭包的跳板函数指针（波次外为空）。
    job_fn: AtomicPtr<()>,
    /// 当前作用域闭包的数据指针（波次外为空）。
    job_ctx: AtomicPtr<()>,
    /// 波次重入/并发保护哨兵：防止嵌套或并发 `execute_wave` 覆写活动跳板指针。
    in_wave: AtomicBool,
    /// 析构停机标记。
    shutdown: AtomicBool,
    /// 每个工作线程的休眠标记（无锁 `park/unpark` 协调）。
    parked: Box<[AtomicBool]>,
    /// 诊断：派发的多核波次数。
    waves_dispatched: AtomicU64,
    /// 诊断：工作线程执行的任务数。
    tasks_executed_on_workers: AtomicU64,
    /// 诊断：音频主线程执行的任务数。
    tasks_executed_inline: AtomicU64,
    /// 诊断：成功提升至 OS 实时调度优先级的工作线程数。
    workers_rt_promoted: AtomicUsize,
    /// 诊断：提升至 OS 实时调度优先级失败的工作线程数。
    workers_rt_promotion_failed: AtomicUsize,
    /// 诊断：波次屏障有界自旋后让出时间片的累计次数。
    barrier_yields: AtomicU64,
}

// SAFETY: `SharedState` 内部所有字段均为原子类型或只读 `Box<[AtomicBool]>`；
// `job_fn` / `job_ctx` 仅在 `execute_wave` 作用域内有效，且屏障保证返回前全部工作线程已停止访问。
unsafe impl Send for SharedState {}
// SAFETY: `SharedState` 内部所有字段均为原子类型或只读 `Box<[AtomicBool]>`；
// `job_fn` / `job_ctx` 仅在 `execute_wave` 作用域内有效，且屏障保证返回前全部工作线程已停止访问。
unsafe impl Sync for SharedState {}

/// 音频实时多核并行子图调度池。
pub struct RtSubgraphPool {
    shared: Arc<SharedState>,
    workers: Vec<JoinHandle<()>>,
    worker_threads: Vec<Thread>,
}

impl core::fmt::Debug for RtSubgraphPool {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RtSubgraphPool")
            .field("worker_count", &self.workers.len())
            .field("stats", &self.stats())
            .finish()
    }
}

impl RtSubgraphPool {
    /// 按指定工作线程数创建调度池（`0` 表示纯单线程原地执行，不拉起任何工作线程）。
    #[must_use]
    pub fn new(worker_count: usize) -> Self {
        let count = worker_count.min(MAX_RT_WORKERS);
        let parked: Vec<AtomicBool> = (0..count).map(|_| AtomicBool::new(false)).collect();
        let shared = Arc::new(SharedState {
            epoch: AtomicU64::new(0),
            active_workers: AtomicUsize::new(0),
            next_item: AtomicUsize::new(0),
            remaining: AtomicUsize::new(0),
            task_count: AtomicUsize::new(0),
            job_fn: AtomicPtr::new(core::ptr::null_mut()),
            job_ctx: AtomicPtr::new(core::ptr::null_mut()),
            in_wave: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            parked: parked.into_boxed_slice(),
            waves_dispatched: AtomicU64::new(0),
            tasks_executed_on_workers: AtomicU64::new(0),
            tasks_executed_inline: AtomicU64::new(0),
            workers_rt_promoted: AtomicUsize::new(0),
            workers_rt_promotion_failed: AtomicUsize::new(0),
            barrier_yields: AtomicU64::new(0),
        });

        let mut workers = Vec::with_capacity(count);
        let mut worker_threads = Vec::with_capacity(count);
        for worker_id in 0..count {
            let shared_clone = Arc::clone(&shared);
            let builder = thread::Builder::new().name(format!("yeban-rt-worker-{worker_id}"));
            if let Ok(handle) = builder.spawn(move || worker_loop(worker_id, shared_clone)) {
                worker_threads.push(handle.thread().clone());
                workers.push(handle);
            }
        }

        Self {
            shared,
            workers,
            worker_threads,
        }
    }

    /// 按主机可用 CPU 核数自动创建调度池（保留 1 核给音频主线程，上限 [`MAX_RT_WORKERS`]）。
    #[must_use]
    pub fn auto() -> Self {
        let workers = thread::available_parallelism()
            .map(|n| n.get().saturating_sub(1))
            .unwrap_or(0)
            .min(MAX_RT_WORKERS);
        Self::new(workers)
    }

    /// 实际拉起的工作线程数（不含音频主线程自身）。
    #[must_use]
    pub fn worker_count(&self) -> usize {
        self.workers.len()
    }

    /// 读取当前调度池的原子统计快照（零分配、无锁）。
    #[must_use]
    pub fn stats(&self) -> RtPoolStats {
        RtPoolStats {
            worker_count: self.workers.len(),
            waves_dispatched: self.shared.waves_dispatched.load(Ordering::Relaxed),
            tasks_executed_on_workers: self
                .shared
                .tasks_executed_on_workers
                .load(Ordering::Relaxed),
            tasks_executed_inline: self.shared.tasks_executed_inline.load(Ordering::Relaxed),
            workers_rt_promoted: self.shared.workers_rt_promoted.load(Ordering::Relaxed),
            workers_rt_promotion_failed: self
                .shared
                .workers_rt_promotion_failed
                .load(Ordering::Relaxed),
            barrier_yields: self.shared.barrier_yields.load(Ordering::Relaxed),
        }
    }

    /// 在当前音频波次中并行执行 `task_count` 个互不依赖的子图任务（下标 `0..task_count`）。
    ///
    /// - 当 `task_count <= 1` 或工作线程数为 `0` 时，直接原地顺序执行，零同步开销。
    /// - 当 `task_count >= 2 && worker_count > 0` 时，音频主线程与工作线程共同认领任务并等待
    ///   全部任务完成后才返回；全程**零堆分配、零互斥锁**。
    pub fn execute_wave<F>(&self, task_count: usize, f: F)
    where
        F: Fn(usize) + Sync,
    {
        if task_count == 0 {
            return;
        }
        if self.workers.is_empty() || task_count <= 1 {
            for index in 0..task_count {
                f(index);
            }
            self.shared
                .tasks_executed_inline
                .fetch_add(task_count as u64, Ordering::Relaxed);
            return;
        }

        if self.shared.in_wave.swap(true, Ordering::AcqRel) {
            for index in 0..task_count {
                f(index);
            }
            self.shared
                .tasks_executed_inline
                .fetch_add(task_count as u64, Ordering::Relaxed);
            return;
        }
        struct WaveGuard<'a>(&'a AtomicBool);
        impl Drop for WaveGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _wave_guard = WaveGuard(&self.shared.in_wave);

        unsafe fn trampoline<F: Fn(usize) + Sync>(ctx: *const (), index: usize) {
            // SAFETY: `ctx` 指向调用方栈上的 `f: F`，且 `execute_wave` 在全部工作线程
            // 完成（`remaining == 0`）后才返回并释放栈帧；`F: Sync` 保证多线程并发共享引用安全。
            let func = unsafe { &*ctx.cast::<F>() };
            func(index);
        }

        let fn_ptr = trampoline::<F> as TrampolineFn as *mut ();
        let ctx_ptr = (&raw const f).cast::<()>().cast_mut();

        self.shared.job_fn.store(fn_ptr, Ordering::Relaxed);
        self.shared.job_ctx.store(ctx_ptr, Ordering::Relaxed);
        self.shared.task_count.store(task_count, Ordering::Relaxed);
        self.shared.next_item.store(0, Ordering::Relaxed);
        self.shared.remaining.store(task_count, Ordering::Release);
        self.shared.waves_dispatched.fetch_add(1, Ordering::Relaxed);

        // 发布新波次纪元（SeqCst 与工作线程休眠前双检配对，杜绝丢唤醒）。
        self.shared.epoch.fetch_add(1, Ordering::SeqCst);

        // 仅唤醒确实进入 `park()` 的工作线程（无锁）。
        let wake_count = self.worker_threads.len().min(task_count.saturating_sub(1));
        for (i, thread_handle) in self.worker_threads.iter().enumerate() {
            if i >= wake_count && !self.shared.parked[i].load(Ordering::Relaxed) {
                continue;
            }
            if self.shared.parked[i].swap(false, Ordering::SeqCst) {
                thread_handle.unpark();
            }
        }

        // 音频主线程自身也作为 0 号工人参与执行，消除派发等待空窗。
        loop {
            let index = self.shared.next_item.fetch_add(1, Ordering::AcqRel);
            if index >= task_count {
                break;
            }
            f(index);
            self.shared
                .tasks_executed_inline
                .fetch_add(1, Ordering::Relaxed);
            self.shared.remaining.fetch_sub(1, Ordering::Release);
        }

        // 等待全部工作线程结束本波次任务（有界自旋 + 让出时间片，防优先级反转活锁，同时严守确定性屏障）。
        let mut spins = 0_u32;
        while self.shared.remaining.load(Ordering::Acquire) != 0 {
            if spins < BARRIER_SPIN_BEFORE_YIELD {
                spins += 1;
                core::hint::spin_loop();
            } else {
                self.shared.barrier_yields.fetch_add(1, Ordering::Relaxed);
                thread::yield_now();
                spins = 0;
            }
        }

        // 屏障已达：先关闭当前波次（epoch 变为偶数），再等待所有已进入的工作线程彻底退出本波次作用域，
        // 避免被抢占的旧波次工人醒来后继续用旧 task_count 认领下一波次的任务造成越界或 UAF。
        self.shared.epoch.fetch_add(1, Ordering::SeqCst);
        let mut drain_spins = 0_u32;
        while self.shared.active_workers.load(Ordering::SeqCst) != 0 {
            if drain_spins < BARRIER_SPIN_BEFORE_YIELD {
                drain_spins += 1;
                core::hint::spin_loop();
            } else {
                self.shared.barrier_yields.fetch_add(1, Ordering::Relaxed);
                thread::yield_now();
                drain_spins = 0;
            }
        }

        // 所有工作线程均已离开波次，安全清空作用域指针后再退出。
        self.shared
            .job_fn
            .store(core::ptr::null_mut(), Ordering::Release);
        self.shared
            .job_ctx
            .store(core::ptr::null_mut(), Ordering::Release);
    }
}

impl Drop for RtSubgraphPool {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        // +2 保持 epoch 奇偶不变（避免停机唤醒意外伪造成开放波次）。
        self.shared.epoch.fetch_add(2, Ordering::SeqCst);
        for (i, thread_handle) in self.worker_threads.iter().enumerate() {
            self.shared.parked[i].store(false, Ordering::SeqCst);
            thread_handle.unpark();
        }
        for handle in self.workers.drain(..) {
            // 不 join：池可能由任意 thread_local（录音/输入监听槽）在进程退出时
            // 间接 drop，此处 join 会触发 std 的 "threads should not terminate
            // unexpectedly"。shutdown/unpark 已发出，worker 会自行退出；丢弃句柄即 detach。
            drop(handle);
        }
    }
}

fn worker_rt_spec() -> crate::rt_priority::RtPrioritySpec {
    #[cfg(target_os = "macos")]
    let macos_time_constraint = Some(crate::rt_priority::MacosTimeConstraint {
        period_us: 2_667,
        computation_us: 2_000,
        constraint_us: 2_400,
        preemptible: true,
    });
    #[cfg(not(target_os = "macos"))]
    let macos_time_constraint = None;
    crate::rt_priority::RtPrioritySpec {
        scheduler: crate::rt_priority::RtScheduler::Fifo,
        priority: 60,
        macos: macos_time_constraint,
    }
}

fn worker_loop(worker_id: usize, shared: Arc<SharedState>) {
    // 跨核一致启用 FTZ/DAZ，保证次正规数浮点行为与音频主线程一致 [ARCH-RT-003]。
    let _ = crate::fpu::enable_ftz_daz();
    // 尝试将并行音频工作线程提升至 OS 实时调度优先级（失败不阻断，结构化计数可观测）。
    if crate::rt_priority::set_current_thread_realtime(&worker_rt_spec()).is_ok() {
        shared.workers_rt_promoted.fetch_add(1, Ordering::Relaxed);
    } else {
        shared
            .workers_rt_promotion_failed
            .fetch_add(1, Ordering::Relaxed);
    }

    let mut seen_epoch = shared.epoch.load(Ordering::Acquire);
    loop {
        if shared.shutdown.load(Ordering::Acquire) {
            return;
        }

        let current_epoch = shared.epoch.load(Ordering::Acquire);
        if current_epoch == seen_epoch {
            let mut woke = false;
            for _ in 0..WORKER_SPIN_ITERS {
                if shared.shutdown.load(Ordering::Acquire) {
                    return;
                }
                let next_epoch = shared.epoch.load(Ordering::Acquire);
                if next_epoch != seen_epoch {
                    woke = true;
                    break;
                }
                core::hint::spin_loop();
            }
            if !woke {
                shared.parked[worker_id].store(true, Ordering::SeqCst);
                if shared.epoch.load(Ordering::SeqCst) == seen_epoch
                    && !shared.shutdown.load(Ordering::SeqCst)
                {
                    thread::park();
                }
                shared.parked[worker_id].store(false, Ordering::SeqCst);
            }
            continue;
        }

        seen_epoch = current_epoch;
        // 偶数纪元表示波次已关闭或空闲，绝不得读取跳板指针或认领任务。
        if current_epoch & 1 == 0 {
            continue;
        }

        struct ActiveGuard<'a>(&'a AtomicUsize);
        impl Drop for ActiveGuard<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        shared.active_workers.fetch_add(1, Ordering::SeqCst);
        let _active_guard = ActiveGuard(&shared.active_workers);
        // SeqCst 双检：若主线程在我们置位前已关闭该波次，则立即退出而不触碰跳板/上下文。
        if shared.epoch.load(Ordering::SeqCst) != current_epoch {
            continue;
        }

        let task_count = shared.task_count.load(Ordering::Acquire);
        let fn_raw = shared.job_fn.load(Ordering::Acquire);
        let ctx_raw = shared.job_ctx.load(Ordering::Acquire);
        if fn_raw.is_null() || ctx_raw.is_null() {
            continue;
        }

        // SAFETY: `_active_guard` 已登记且确认 `epoch == current_epoch`（奇数开放态），
        // `execute_wave` 在关闭波次并等待 `active_workers == 0` 之前不会释放 `ctx_raw` 或改写跳板。
        let trampoline: TrampolineFn = unsafe { core::mem::transmute(fn_raw) };

        loop {
            if shared.epoch.load(Ordering::Acquire) != current_epoch {
                break;
            }
            let index = shared.next_item.fetch_add(1, Ordering::AcqRel);
            if index >= task_count {
                break;
            }
            // SAFETY: `index < task_count`，且 `_active_guard` 阻止波次上下文失效。
            unsafe {
                trampoline(ctx_raw.cast_const(), index);
            }
            shared
                .tasks_executed_on_workers
                .fetch_add(1, Ordering::Relaxed);
            shared.remaining.fetch_sub(1, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicU32;

    #[test]
    fn parallel_wave_matches_serial_and_uses_workers() {
        let pool = RtSubgraphPool::new(3);
        assert_eq!(pool.worker_count(), 3);

        let outputs: Vec<AtomicU32> = (0..32).map(|_| AtomicU32::new(0)).collect();
        for round in 0..20u32 {
            pool.execute_wave(outputs.len(), |idx| {
                // 模拟少量 DSP 浮点计算
                let mut acc = (idx as f32 + round as f32) * 0.125;
                for _ in 0..256 {
                    acc = acc * 0.999 + 0.001;
                }
                outputs[idx].store(acc.to_bits(), Ordering::Relaxed);
            });
            for (idx, cell) in outputs.iter().enumerate() {
                let mut expected = (idx as f32 + round as f32) * 0.125;
                for _ in 0..256 {
                    expected = expected * 0.999 + 0.001;
                }
                assert_eq!(cell.load(Ordering::Relaxed), expected.to_bits());
            }
        }
        let stats = pool.stats();
        assert_eq!(stats.waves_dispatched, 20);
        assert_eq!(
            stats.tasks_executed_inline + stats.tasks_executed_on_workers,
            20 * 32
        );
    }

    #[test]
    fn zero_worker_pool_runs_inline_deterministically() {
        let pool = RtSubgraphPool::new(0);
        let mut hits = [0usize; 8];
        let ptrs: Vec<AtomicUsize> = hits.iter().map(|_| AtomicUsize::new(0)).collect();
        pool.execute_wave(ptrs.len(), |i| {
            ptrs[i].store(i + 1, Ordering::Relaxed);
        });
        for (i, cell) in ptrs.iter().enumerate() {
            hits[i] = cell.load(Ordering::Relaxed);
        }
        assert_eq!(hits, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(pool.stats().waves_dispatched, 0);
        assert_eq!(pool.stats().tasks_executed_inline, 8);
    }

    #[test]
    fn nested_execute_wave_falls_back_inline_without_ub() {
        let pool = RtSubgraphPool::new(2);
        let outer_sum = AtomicUsize::new(0);
        let inner_sum = AtomicUsize::new(0);
        pool.execute_wave(4, |outer_idx| {
            outer_sum.fetch_add(outer_idx + 1, Ordering::Relaxed);
            // Nested call with a different closure type must not clobber the active trampoline.
            pool.execute_wave(3, |inner_idx| {
                inner_sum.fetch_add((outer_idx + 1) * (inner_idx + 1), Ordering::Relaxed);
            });
        });
        assert_eq!(outer_sum.load(Ordering::Relaxed), 1 + 2 + 3 + 4);
        assert_eq!(
            inner_sum.load(Ordering::Relaxed),
            (1 + 2 + 3 + 4) * (1 + 2 + 3)
        );
    }

    #[test]
    fn alternating_wave_sizes_never_pass_out_of_bounds_index() {
        let pool = RtSubgraphPool::new(4);
        let sizes = [8usize, 2, 16, 2, 5, 2];
        for round in 0..500usize {
            let n = sizes[round % sizes.len()];
            let slots: Vec<AtomicUsize> = (0..n).map(|_| AtomicUsize::new(0)).collect();
            let slice = &slots[..];
            pool.execute_wave(n, |idx| {
                assert!(
                    idx < slice.len(),
                    "round {round}: worker received idx={idx} >= len={}",
                    slice.len()
                );
                let prev = slice[idx].fetch_add(1, Ordering::Relaxed);
                assert_eq!(prev, 0, "round {round}: slot {idx} executed twice");
            });
            for (i, cell) in slice.iter().enumerate() {
                assert_eq!(
                    cell.load(Ordering::Relaxed),
                    1,
                    "round {round}: slot {i} was not executed exactly once"
                );
            }
        }
    }
}
