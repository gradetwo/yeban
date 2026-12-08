//! ⭐ **零分配窗口（输出侧）**：⭐ `MidiOutputSession::send` 在**构造之后**的发送路径上
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use yeban_midi_io::output::{LoopbackSink, MidiOutputMessage, MidiOutputSession, MidiOutputSink};

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
    static DEALLOCS: Cell<u64> = const { Cell::new(0) };
}

/// ⭐ 计数型分配器：⭐ 只把统计转发给 [`System`]（⛔ 不做任何指针运算）。
struct CountingAllocator;

// SAFETY: 本实现**不改变** `System` 的任何行为 —— 它只在窗口内先自增计数，
// 然后把**原样的** `layout` 交给 `System`，并原样返回它的指针/执行它的释放。
// ⛔ 不缓存、⛔ 不重排、⛔ 不改对齐。
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.with(Cell::get) {
            ALLOCS.with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: `layout` 由调用方按 `GlobalAlloc` 契约给出，本实现**原样**转交
        // `System.alloc`（⛔ 不修改、⛔ 不缓存），并把它的返回值**原样**透传。
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ARMED.with(Cell::get) {
            DEALLOCS.with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: `(ptr, layout)` 由调用方按 `GlobalAlloc` 契约给出（⭐ 必是
        // `System.alloc` 先前返回的那一对），本实现**原样**转交 `System.dealloc`。
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// ⭐ 窗口内实测的 `(allocations, deallocations)`。
fn measure_window<F: FnOnce() -> T, T>(body: F) -> (u64, u64, T) {
    ALLOCS.with(|c| c.set(0));
    DEALLOCS.with(|c| c.set(0));
    ARMED.with(|c| c.set(true));
    let produced = body();
    ARMED.with(|c| c.set(false));
    (ALLOCS.with(Cell::get), DEALLOCS.with(Cell::get), produced)
}

/// ⭐ 只计数、不落盘的发送端（⭐ 零分配探针的替身）。
struct NullSink;

impl MidiOutputSink for NullSink {
    fn send(&mut self, _bytes: &[u8]) -> Result<(), yeban_midi_io::MidiOutputError> {
        Ok(())
    }
}

/// 判据 ①：⭐ **发送 10_000 条 ⇒ 窗口内零分配、零释放**。
#[test]
fn sending_never_allocates_inside_the_window() {
    let mut session = MidiOutputSession::with_sink("test-port".to_owned(), 0, Box::new(NullSink));
    let message = MidiOutputMessage::note_on(0, 60, 100).expect("合法");
    let window = 10_000u64;

    let (allocs, deallocs, produced) = measure_window(|| {
        for _ in 0..window {
            session.send(message).expect("替身不失败");
        }
        window
    });

    assert_eq!(allocs, 0, "发送路径分配了 {allocs} 次（红线 7）");
    assert_eq!(deallocs, 0, "发送路径释放了 {deallocs} 次（红线 7）");
    assert_eq!(produced, window);
    assert_eq!(session.sent_messages(), window, "窗口必须真的发了");
}

/// 判据 ②（⭐ 反向对照）：⭐ **回环本身会分配** —— 证明探针**真的在量**
#[test]
fn the_loopback_sink_does_allocate_so_the_probe_is_not_vacuous() {
    let mut session =
        MidiOutputSession::with_sink("test-port".to_owned(), 0, Box::new(LoopbackSink::new()));
    let message = MidiOutputMessage::note_on(0, 60, 100).expect("合法");
    let (allocs, _, _) = measure_window(|| {
        for _ in 0..100 {
            session.send(message).expect("回环不失败");
        }
    });
    assert!(
        allocs > 0,
        "回环的 Vec 增长必须被量到（allocs={allocs}）—— 否则探针本身是空的"
    );
}
