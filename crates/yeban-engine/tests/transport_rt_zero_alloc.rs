//! 走带推进的**运行期**零分配断言（[MUST-GATE-001] / 红线 7）。

use std::alloc::{GlobalAlloc, Layout, System};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_engine::meter::meter_channel;
use yeban_engine::ring::{EngineEvent, TransportCommand, event_channel};
use yeban_engine::rt::EngineRuntime;
use yeban_engine::snapshot::{EngineSnapshot, SnapshotSlot, retire_channel};
use yeban_engine::transport::TransportState;

/// 包住 [`System`] 的计数型分配器。
struct CountingAllocator;

/// `true` 时才开始计数 —— 只在被测窗口内打开。
static ARMED: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: 每个方法都只是"计数 + 原样转发给 `System`"，不改变指针/布局语义，
// 也不持有任何跨调用状态（计数器是原子量）。`unsafe` 块的边界就是 `System` 的调用本身。
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: 由调用方保证 `layout` 合法（`GlobalAlloc` 的契约）。
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ARMED.load(Ordering::Relaxed) {
            DEALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: 由调用方保证 `ptr` 来自本分配器且 `layout` 与分配时一致。
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ARMED.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: 由调用方保证 `ptr`/`layout` 合法且 `new_size > 0`。
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// 在"必须零分配"的窗口内执行 `body`，返回 `(allocations, deallocations)`。
fn measure<F: FnOnce()>(label: &str, body: F) -> (usize, usize) {
    ALLOCATIONS.store(0, Ordering::SeqCst);
    DEALLOCATIONS.store(0, Ordering::SeqCst);
    ARMED.store(true, Ordering::SeqCst);
    body();
    ARMED.store(false, Ordering::SeqCst);
    let allocations = ALLOCATIONS.load(Ordering::SeqCst);
    let deallocations = DEALLOCATIONS.load(Ordering::SeqCst);
    println!(
        "[MUST-GATE-001·transport] {label}: allocations={allocations} deallocations={deallocations}"
    );
    (allocations, deallocations)
}

/// 在**显式 ≥16 MiB 栈**的线程里跑 `main` 主体（Windows/macOS 主线程默认栈较小，
/// `harness = false` 绕过 libtest 不会自动套用 `RUST_MIN_STACK`），并原样返回 [`ExitCode`]。
fn run_main_with_rt_stack(body: impl FnOnce() -> ExitCode + Send + 'static) -> ExitCode {
    const MIN_RT_TEST_STACK: usize = 16 * 1024 * 1024;
    let stack_size = std::env::var("RUST_MIN_STACK")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .map_or(MIN_RT_TEST_STACK, |v| v.max(MIN_RT_TEST_STACK));
    std::thread::Builder::new()
        .stack_size(stack_size)
        .spawn(body)
        .expect("起判据线程")
        .join()
        .expect("判据线程不得 panic")
}

fn main() -> ExitCode {
    run_main_with_rt_stack(judgement_body)
}

fn judgement_body() -> ExitCode {
    let mut failures: Vec<String> = Vec::new();

    let project = yeban_model::samples::filled_project();
    let snapshot = EngineSnapshot::from_project(&project, 1).expect("夹具工程必须能编译成快照");
    let slot = SnapshotSlot::new(snapshot);
    let (retire, mut queue) = retire_channel(64);
    let (mut sender, receiver) = event_channel(64);
    let (publisher, _collector) = meter_channel(4096);
    let mut runtime = EngineRuntime::new(&slot, retire, receiver, publisher);
    let mut output = vec![0.0f32; DEFAULT_BLOCK_FRAMES * 2];

    runtime.process_quantum(&mut output, 2);

    let mut playing_quanta = 0usize;
    for round in 0..200u64 {
        let command = match round % 4 {
            0 => TransportCommand::Stop,
            1 => TransportCommand::Play,
            2 => TransportCommand::SeekTicks(round * 37),
            _ => TransportCommand::Play,
        };
        let batch = [EngineEvent::Transport { command }];
        assert_eq!(sender.publish(&batch), 1, "命令必须被通道接受");

        if matches!(command, TransportCommand::Play) {
            playing_quanta += 1;
        }
        let (allocations, deallocations) = measure("命令应用 + 1 量子", || {
            runtime.process_quantum(&mut output, 2);
        });
        if allocations != 0 {
            failures.push(format!(
                "走带命令应用 + 渲染窗口内分配了 {allocations} 次（round={round}, {command:?}）"
            ));
        }
        if deallocations != 0 {
            failures.push(format!(
                "走带命令应用 + 渲染窗口内释放了 {deallocations} 次（round={round}, {command:?}）"
            ));
        }
    }
    if playing_quanta == 0 {
        failures.push("夹具里没有任何 Play —— 这条判据会变成'什么都没跑'的假绿".to_owned());
    }

    let snapshot = EngineSnapshot::from_project(&project, 2).expect("等价快照");
    slot.publish(snapshot);
    runtime.process_quantum(&mut output, 2);
    queue.drain(64);
    let _ = sender.publish(&[EngineEvent::Transport {
        command: TransportCommand::Play,
    }]);
    runtime.process_quantum(&mut output, 2);

    let (allocations, deallocations) = measure("播放中的 10_000 个量子", || {
        for _ in 0..10_000 {
            runtime.process_quantum(&mut output, 2);
        }
    });
    if allocations != 0 {
        failures.push(format!(
            "播放窗口内发生了 {allocations} 次堆分配 —— 一票否决"
        ));
    }
    if deallocations != 0 {
        failures.push(format!(
            "播放窗口内发生了 {deallocations} 次堆释放 —— 一票否决"
        ));
    }

    let _ = sender.publish(&[EngineEvent::Transport {
        command: TransportCommand::Stop,
    }]);
    runtime.process_quantum(&mut output, 2);
    let frozen = runtime.position_ticks();
    let (allocations, deallocations) = measure("停住时的 1_000 个量子", || {
        for _ in 0..1_000 {
            runtime.process_quantum(&mut output, 2);
        }
    });
    if allocations != 0 || deallocations != 0 {
        failures.push(format!(
            "停住窗口内 alloc={allocations} dealloc={deallocations} —— 一票否决"
        ));
    }

    let stats = runtime.stats();
    if stats.quanta < 11_000 {
        failures.push(format!("只处理了 {} 个量子，未达到压测规模", stats.quanta));
    }
    if stats.transport_commands < 200 {
        failures.push(format!(
            "只应用了 {} 条走带命令，命令路径可能根本没被覆盖",
            stats.transport_commands
        ));
    }
    if stats.transport_state != TransportState::Stopped {
        failures.push(format!(
            "场景 3 之后状态应为 Stopped，实际 {:?}",
            stats.transport_state
        ));
    }
    if runtime.position_ticks() != frozen {
        failures.push("停住窗口内位置发生了变化 —— 判据 ⑩ 的负向断言失败".to_owned());
    }
    if stats.transport_quanta == 0 {
        failures.push("没有任何推进量子 —— 走带推进路径未被覆盖".to_owned());
    }

    let scene_id = *project
        .scenes
        .keys()
        .next()
        .expect("夹具必须至少有一个场景");
    runtime.queue_scene_launch(
        Some(scene_id),
        128.0,
        yeban_model::LaunchQuantization::Off,
        yeban_model::TimeSignature {
            numerator: 4,
            denominator: 4,
        },
    );
    let _ = sender.publish(&[EngineEvent::Transport {
        command: TransportCommand::Play,
    }]);
    runtime.process_quantum(&mut output, 2);
    if runtime.playback_owner() != yeban_model::PlaybackOwner::SessionScene(scene_id) {
        failures.push(format!(
            "回编曲零分配场景的前提未成立：场景启动后 playback_owner={:?}（应为 SessionScene）",
            runtime.playback_owner()
        ));
    }
    let at_tick = runtime.position_ticks() + 100;
    let _ = sender.publish(&[EngineEvent::Transport {
        command: TransportCommand::HandoffToTimeline { at_tick },
    }]);
    let (allocations, deallocations) = measure("回编曲武装 + 到点生效窗口", || {
        while runtime.position_ticks() < at_tick {
            runtime.process_quantum(&mut output, 2);
        }
        runtime.process_quantum(&mut output, 2);
    });
    if allocations != 0 || deallocations != 0 {
        failures.push(format!(
            "回编曲窗口内 alloc={allocations} dealloc={deallocations} —— 一票否决"
        ));
    }
    if runtime.handoffs_applied() != 1 {
        failures.push(format!(
            "回编曲应恰好生效一次，实际 handoffs_applied={}",
            runtime.handoffs_applied()
        ));
    }
    if runtime.playback_owner() != yeban_model::PlaybackOwner::Timeline {
        failures.push(format!(
            "回编曲后 playback_owner={:?}（应为 Timeline）",
            runtime.playback_owner()
        ));
    }
    println!(
        "[MUST-GATE-001·transport] 汇总: quanta={} commands={} transport_quanta={} position_ticks={}",
        stats.quanta, stats.transport_commands, stats.transport_quanta, stats.position_ticks
    );

    let mirror = Arc::clone(runtime.transport_mirror());
    let (allocations, deallocations) = measure("镜面读数 ×1_000", || {
        for _ in 0..1_000 {
            let reading = mirror.read();
            std::hint::black_box(reading.position_ticks);
        }
    });
    if allocations != 0 || deallocations != 0 {
        failures.push(format!(
            "读数窗口内 alloc={allocations} dealloc={deallocations}"
        ));
    }

    if failures.is_empty() {
        println!(
            "[MUST-GATE-001·transport] ok: 命令应用 200 轮 + 播放 10,000 量子 + 停住 1,000 量子 + 读数 1,000 次，全程零分配零释放"
        );
        ExitCode::SUCCESS
    } else {
        for failure in &failures {
            eprintln!("[MUST-GATE-001·transport] FAIL: {failure}");
        }
        ExitCode::FAILURE
    }
}
