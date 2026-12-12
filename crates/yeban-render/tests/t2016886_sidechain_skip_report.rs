//! `T-FIX-2016886`（ADR 4148）：**侧链边被渲染跳过时必须响亮报告**。
//!
//! 判据两件事，缺一不可：
//! 1. 每条跳过的边都在 `plan.sidechain_skips()` 里点名（边 id、源/目的、稳定原因线名）；
//! 2. 加报告**不改渲染结果**：胜者规则与母带样本与"只留生效边"的工程逐样本一致。

use std::collections::{BTreeMap, BTreeSet};

use yeban_model::{EntityId, RoutingEdge, RoutingGraph, RoutingKind};
use yeban_render::render::{
    AudioSource, BlockContext, LaneKeyLayout, RenderError, RenderOptions, RenderPlan,
    SidechainSkip, SidechainSkipKind,
};

const SR: u32 = 48_000;

fn node(seed: u8) -> EntityId {
    let mut text = [b'0'; 26];
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    for position in 0..4 {
        text[25 - position] = ALPHABET[((seed as u32 >> (5 * position)) & 0x1F) as usize];
    }
    core::str::from_utf8(&text)
        .expect("ASCII")
        .parse()
        .expect("合法 ULID")
}

fn edge(
    id: u8,
    source: EntityId,
    destination: EntityId,
    lanes: (Option<u8>, Option<u8>),
) -> RoutingEdge {
    sidechain(id, source, destination, lanes)
}

/// 一条武装的 lane 布局：单组 `[0, 1, 2]`（键 0/1/2 都归这组）。
fn armed_layout() -> LaneKeyLayout {
    LaneKeyLayout {
        groups: vec![vec![0, 1, 2]],
        armed_groups: vec![true],
    }
}

fn to_bus(id: u8, source: EntityId, destination: EntityId) -> RoutingEdge {
    let mut edge = sidechain(id, source, destination, (None, None));
    edge.kind = RoutingKind::TrackToBus;
    edge
}

fn sidechain(
    id: u8,
    source: EntityId,
    destination: EntityId,
    lanes: (Option<u8>, Option<u8>),
) -> RoutingEdge {
    RoutingEdge {
        id: node(id),
        source_node: source,
        destination_node: destination,
        kind: RoutingKind::Sidechain,
        gain_db: None,
        source_lane: lanes.0,
        dest_lane: lanes.1,
    }
}

/// 4 节点图：`A`/`C` 为源轨，`B` 为**启用压缩**的目的轨，`D` 为**未启用压缩**的目的轨。
struct Fixture {
    graph: RoutingGraph,
    master: EntityId,
    a: EntityId,
    b: EntityId,
    c: EntityId,
    d: EntityId,
    /// 胜出的那条（`A -> B`）。
    winner: EntityId,
    /// 因目的已有键路由而失去的（`C -> B`）。
    losing: EntityId,
    /// 因目的未启用压缩器而跳过的（`A -> D`）。
    unarmed: EntityId,
    /// 只给一端 lane 的（lane 级要求两端）。
    lane_half: EntityId,
    /// 两端都给 lane 但跨轨（lane 键只在同轨内成立）。
    lane_cross: EntityId,
}

fn fixture() -> Fixture {
    let master = node(1);
    let a = node(2);
    let b = node(3);
    let c = node(4);
    let d = node(5);
    let winner = node(10);
    let losing = node(11);
    let unarmed = node(12);
    let lane_half = node(13);
    let lane_cross = node(14);
    let nodes = vec![master, a, b, c, d];
    // 四条轨都要能到 master，否则整条链被剪枝、边一律 `endpointNotRendered`。
    let mut edges = vec![
        to_bus(1, a, master),
        to_bus(2, b, master),
        to_bus(3, c, master),
        to_bus(4, d, master),
    ];
    edges.extend([
        edge(10, a, b, (None, None)),
        edge(11, c, b, (None, None)),
        edge(12, a, d, (None, None)),
        edge(13, a, b, (Some(0), None)),
        edge(14, a, b, (Some(0), Some(1))),
    ]);
    let graph = RoutingGraph {
        nodes,
        edges: edges.into_iter().map(|edge| (edge.id, edge)).collect(),
    };
    Fixture {
        graph,
        master,
        a,
        b,
        c,
        d,
        winner,
        losing,
        unarmed,
        lane_half,
        lane_cross,
    }
}

struct BufferSource {
    mono: Vec<f32>,
    position: usize,
}

impl BufferSource {
    fn new(mono: Vec<f32>) -> Self {
        Self { mono, position: 0 }
    }
}

impl AudioSource for BufferSource {
    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        for frame in 0..context.frames {
            let value = self.mono.get(self.position + frame).copied().unwrap_or(0.0);
            for channel in 0..context.channels {
                out[frame * context.channels + channel] = value;
            }
        }
        self.position += context.frames;
        Ok(())
    }
}

fn tone(frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|index| {
            let phase = 2.0 * core::f64::consts::PI * 220.0 * index as f64 / f64::from(SR);
            (0.3 * phase.sin()) as f32
        })
        .collect()
}

/// 编译 + 挂键 + 渲染母带（`armed` 只含 `B`，等价于"只有 B 轨开了压缩器"）。
fn render(fixture: &Fixture, keep: Option<&BTreeSet<EntityId>>) -> (Vec<f32>, Vec<SidechainSkip>) {
    let graph = keep.map_or_else(
        || fixture.graph.clone(),
        |keep| RoutingGraph {
            nodes: fixture.graph.nodes.clone(),
            edges: fixture
                .graph
                .edges
                .iter()
                // 只剪侧链边：到 master 的路由必须留下，否则整条链被剪枝。
                .filter(|(id, edge)| edge.kind != RoutingKind::Sidechain || keep.contains(id))
                .map(|(id, edge)| (*id, *edge))
                .collect(),
        },
    );
    let options = RenderOptions::l1(512, 2, SR, 0x1688).with_threads(1);
    let mut plan = RenderPlan::compile_with_latencies_and_inserts(
        &graph,
        fixture.master,
        options,
        &BTreeMap::new(),
        &BTreeMap::new(),
    )
    .expect("编译");
    let armed: BTreeSet<EntityId> = [fixture.b].into_iter().collect();
    plan.attach_key_armed_nodes(&armed);
    // 目的轨没有 lane 布局 ⇒ `lane_cross` 会再报一条 `laneNoLayout`；
    // 这里给 `B` 一份空布局，让跨轨那一条停在 `laneCrossTrack`（判据只认第一个分支）。
    let mut layouts: BTreeMap<EntityId, LaneKeyLayout> = BTreeMap::new();
    layouts.insert(fixture.b, armed_layout());
    plan.attach_lane_key_routes(&layouts);
    let skips = plan.sidechain_skips().to_vec();
    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    sources.insert(fixture.a, Box::new(BufferSource::new(tone(512))));
    sources.insert(fixture.c, Box::new(BufferSource::new(tone(512))));
    sources.insert(fixture.b, Box::new(BufferSource::new(vec![0.0; 512])));
    sources.insert(fixture.d, Box::new(BufferSource::new(vec![0.0; 512])));
    let output = plan.execute(sources).expect("渲染");
    (output.samples, skips)
}

#[test]
fn every_skipped_sidechain_edge_is_named_with_its_reason() {
    let fixture = fixture();
    let (_, skips) = render(&fixture, None);
    let named: Vec<(EntityId, SidechainSkipKind)> =
        skips.iter().map(|skip| (skip.edge, skip.kind)).collect();

    // 胜出者不报；其余四条各报一条，原因与分支一一对应。
    assert!(
        !named.iter().any(|(edge, _)| *edge == fixture.winner),
        "生效的边不得报跳过: {named:?}"
    );
    assert!(
        named.contains(&(fixture.losing, SidechainSkipKind::DestAlreadyRouted)),
        "重复目的轨的边必须报 destAlreadyRouted: {named:?}"
    );
    assert!(
        named.contains(&(fixture.unarmed, SidechainSkipKind::DestNotArmed)),
        "目的轨没开压缩器的边必须报 destNotArmed: {named:?}"
    );
    assert!(
        named.contains(&(fixture.lane_half, SidechainSkipKind::LaneIncomplete)),
        "只给一端 lane 的边必须报 laneIncomplete: {named:?}"
    );
    assert!(
        named.contains(&(fixture.lane_cross, SidechainSkipKind::LaneCrossTrack)),
        "跨轨的 lane 边必须报 laneCrossTrack: {named:?}"
    );
    assert_eq!(
        named.len(),
        4,
        "不得重复刷屏（同边同原因只一条）: {named:?}"
    );
    for skip in &skips {
        assert!(
            skip.report_line().contains(skip.kind.as_str()),
            "诊断行必须带稳定线名: {}",
            skip.report_line()
        );
    }
}

#[test]
fn diagnostics_do_not_change_the_winner_rule_or_the_master() {
    let fixture = fixture();
    let (with_all, skips) = render(&fixture, None);
    let only_winner: BTreeSet<EntityId> = [fixture.winner].into_iter().collect();
    let (only_winner_samples, only_winner_skips) = render(&fixture, Some(&only_winner));

    assert!(!skips.is_empty(), "带被跳过边的工程必须有诊断");
    assert!(
        only_winner_skips.is_empty(),
        "只留生效边的工程不该有任何跳过诊断: {only_winner_skips:?}"
    );
    assert_eq!(
        with_all, only_winner_samples,
        "加报告不得改变母带样本（逐样本相同）"
    );
}

#[test]
fn skipped_lane_edge_keeps_lane_group_reason() {
    // 同一目的分组已有 lane 键路由时，后到的 lane 边报 `laneGroupAlreadyRouted`。
    let fixture = fixture();
    let mut graph = fixture.graph.clone();
    let first = edge(20, fixture.a, fixture.a, (Some(0), Some(1)));
    let second = edge(21, fixture.a, fixture.a, (Some(2), Some(1)));
    graph.edges.insert(first.id, first);
    graph.edges.insert(second.id, second);
    let options = RenderOptions::l1(256, 2, SR, 0x1688).with_threads(1);
    let mut plan = RenderPlan::compile_with_latencies_and_inserts(
        &graph,
        fixture.master,
        options,
        &BTreeMap::new(),
        &BTreeMap::new(),
    )
    .expect("编译");
    // `A` 自己开压缩器：lane 键只喂同轨分组。
    let armed: BTreeSet<EntityId> = [fixture.b, fixture.a].into_iter().collect();
    plan.attach_key_armed_nodes(&armed);
    let mut layouts: BTreeMap<EntityId, LaneKeyLayout> = BTreeMap::new();
    layouts.insert(fixture.a, armed_layout());
    plan.attach_lane_key_routes(&layouts);

    let named: Vec<(EntityId, SidechainSkipKind)> = plan
        .sidechain_skips()
        .iter()
        .map(|skip| (skip.edge, skip.kind))
        .collect();
    assert!(
        named.contains(&(node(21), SidechainSkipKind::LaneGroupAlreadyRouted)),
        "同轨同分组后到的 lane 边必须报 laneGroupAlreadyRouted: {named:?}"
    );
    assert_eq!(
        plan.lane_key_evaluated_edge_ids(),
        vec![node(20)],
        "胜者规则不变：先声明的 lane 边仍生效"
    );
}
