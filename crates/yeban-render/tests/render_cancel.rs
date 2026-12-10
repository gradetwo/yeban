//! T-FIX-2016184：渲染执行期间的取消必须在**一块以内**收尾，而不是等整条
//! 渲染结束。基线行为：`RenderPlan::execute(_with_progress)` 根本不接受取消
//! 令牌，`RenderError::Cancelled` 在全仓库无人构造——分轨导出取消时，正在
//! 渲的那条分轨要等整条渲完才停（实测收尾 25–36 秒）。
//!
//! 判据：慢速源（每块 5ms）× 10 秒音频 ≈ 19 秒不取消渲染；300ms 后置位
//! 取消令牌，`execute_with_progress_cancellable` 必须在 5 秒内返回
//! `Err(RenderError::Cancelled)`（单线程与并行两路各一）。

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use yeban_model::{EntityId, RoutingEdge, RoutingGraph, RoutingKind};
use yeban_render::render::{AudioSource, BlockContext, RenderError, RenderOptions, RenderPlan};

/// 每块固定耗时的人造慢速源（模拟长工程里一条分轨的渲染成本）。
struct SlowSource {
    sleep_per_block: Duration,
}

impl AudioSource for SlowSource {
    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        std::thread::sleep(self.sleep_per_block);
        out.fill(0.0);
        let _ = context;
        Ok(())
    }
}

/// 星形图：`count` 条源轨 → 同一条 master。
fn star_graph(count: u32) -> (RoutingGraph, EntityId, Vec<EntityId>) {
    let master = EntityId::new();
    let mut nodes = vec![master];
    let mut edges = BTreeMap::new();
    let mut sources = Vec::new();
    for _ in 0..count {
        let track = EntityId::new();
        nodes.push(track);
        sources.push(track);
        let edge = RoutingEdge {
            id: EntityId::new(),
            source_node: track,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        };
        edges.insert(edge.id, edge);
    }
    (RoutingGraph { nodes, edges }, master, sources)
}

fn slow_sources(
    nodes: &[EntityId],
    sleep_per_block: Duration,
) -> BTreeMap<EntityId, Box<dyn AudioSource>> {
    nodes
        .iter()
        .map(|node| {
            (
                *node,
                Box::new(SlowSource { sleep_per_block }) as Box<dyn AudioSource>,
            )
        })
        .collect()
}

/// 取消收尾上限：慢速渲染不取消约 19 秒，取消后必须远快于此。
const CANCEL_TAIL_LIMIT: Duration = Duration::from_secs(5);

/// 单线程路：300ms 后置位，须在 5 秒内以 `Cancelled` 返回。
#[test]
fn cancel_during_single_thread_render_returns_quickly() {
    let frames = 48_000u64 * 10;
    let (graph, master, sources) = star_graph(1);
    let options = RenderOptions::l1(frames, 2, 48_000, 0x5EED).with_threads(1);
    let mut plan = RenderPlan::compile(&graph, master, options).expect("图应可编译");
    let cancel = Arc::new(AtomicBool::new(false));
    let setter = Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        setter.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let result = plan.execute_with_progress_cancellable(
        slow_sources(&sources, Duration::from_millis(5)),
        None,
        Some(&cancel),
    );
    let elapsed = started.elapsed();
    assert!(
        matches!(result, Err(RenderError::Cancelled)),
        "取消后应返回 RenderError::Cancelled，实际 {result:?}"
    );
    assert!(
        elapsed < CANCEL_TAIL_LIMIT,
        "取消收尾应 < {:?}，实际 {:?}（不取消约 19 秒）",
        CANCEL_TAIL_LIMIT,
        elapsed
    );
}

/// 并行路：两条源轨、2 线程，300ms 后置位，须在 5 秒内以 `Cancelled` 返回。
#[test]
fn cancel_during_parallel_render_returns_quickly() {
    let frames = 48_000u64 * 10;
    let (graph, master, sources) = star_graph(2);
    let options = RenderOptions::l1(frames, 2, 48_000, 0x5EED).with_threads(2);
    let mut plan = RenderPlan::compile(&graph, master, options).expect("图应可编译");
    let cancel = Arc::new(AtomicBool::new(false));
    let setter = Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        setter.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let result = plan.execute_with_progress_cancellable(
        slow_sources(&sources, Duration::from_millis(5)),
        None,
        Some(&cancel),
    );
    let elapsed = started.elapsed();
    assert!(
        matches!(result, Err(RenderError::Cancelled)),
        "取消后应返回 RenderError::Cancelled，实际 {result:?}"
    );
    assert!(
        elapsed < CANCEL_TAIL_LIMIT,
        "取消收尾应 < {:?}，实际 {:?}（不取消约 19 秒）",
        CANCEL_TAIL_LIMIT,
        elapsed
    );
}

/// 对照：不置位时短渲染正常完成（新入口不改变无取消行为）。
#[test]
fn short_render_without_cancel_completes() {
    let frames = 128u64 * 10;
    let (graph, master, sources) = star_graph(1);
    let options = RenderOptions::l1(frames, 2, 48_000, 0x5EED).with_threads(1);
    let mut plan = RenderPlan::compile(&graph, master, options).expect("图应可编译");
    let result = plan.execute_with_progress_cancellable(
        slow_sources(&sources, Duration::from_millis(1)),
        None,
        None,
    );
    assert!(result.is_ok(), "无取消的短渲染应成功，实际 {result:?}");
}
