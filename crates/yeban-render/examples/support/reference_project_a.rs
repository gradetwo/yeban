//! **参考工程 A 的唯一构造**（`BASELINE-001` 性能基准与 `MUST-GATE-002/003`

use std::collections::BTreeMap;
use std::str::FromStr as _;

use yeban_model::{EntityId, RoutingEdge, RoutingGraph, RoutingKind};
use yeban_render::render::{AudioSource, BlockContext, RenderError};

/// Crockford Base32 字母表（与 `yeban-model` 的手写 ULID 编解码一致）。
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// 造一个合法的 ULID 文本（与仓库其它判据同一手法，避免依赖随机数）。
pub fn ulid(index: u32) -> EntityId {
    let mut text = [b'0'; 26];
    for position in 0..4 {
        text[25 - position] = CROCKFORD[((index >> (5 * position)) & 0x1F) as usize];
    }
    EntityId::from_str(core::str::from_utf8(&text).expect("ASCII")).expect("合法 ULID")
}

/// `splitmix64`：固定种子的确定性 PRNG（`[ARCH-DET-001]` 要求渲染不引入真熵源）。
const fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// 参考工程 A 的样本源：每块做一点浮点运算，避免"常量填充被优化成 memset"。
pub struct ToneSource {
    seed: u64,
    phase: u64,
    step: u64,
}

impl ToneSource {
    /// 用固定种子与固定相位步长造一条轨道的样本源。
    pub fn new(seed: u64, step: u64) -> Self {
        Self {
            seed,
            phase: 0,
            step,
        }
    }
}

impl AudioSource for ToneSource {
    fn render_block(&mut self, _context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        for (index, sample) in out.iter_mut().enumerate() {
            if index.is_multiple_of(8) {
                self.phase = self.phase.wrapping_add(self.step);
            }
            let noise = (next(&mut self.seed) >> 40) as f32 / 16_777_216.0 - 0.5;
            let carrier = ((self.phase % 480) as f32 / 480.0) - 0.5;
            *sample = carrier * 0.5 + noise * 0.001;
        }
        Ok(())
    }
}

/// 参考工程 A 的形状：`tracks` 条轨道 → 一条母线（星形），母线即 master。
pub fn reference_project(
    tracks: u32,
    gain_db: Option<f32>,
) -> (RoutingGraph, EntityId, Vec<EntityId>) {
    let master = ulid(0xFFFF);
    let mut nodes = vec![master];
    let mut edges = BTreeMap::new();
    let mut sources = Vec::new();
    for index in 1..=tracks {
        let track = ulid(index);
        nodes.push(track);
        sources.push(track);
        let edge = RoutingEdge {
            id: ulid(0x8000 - index),
            source_node: track,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db,
            source_lane: None,
            dest_lane: None,
        };
        edges.insert(edge.id, edge);
    }
    (RoutingGraph { nodes, edges }, master, sources)
}

/// 参考工程 A 的**确定性**样本源装配：第 `index` 条轨道给不同的相位步长，
#[must_use]
pub fn tone_sources(source_nodes: &[EntityId]) -> BTreeMap<EntityId, Box<dyn AudioSource>> {
    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    for (index, node) in source_nodes.iter().enumerate() {
        let step = 1 + (index as u64 % 97);
        sources.insert(
            *node,
            Box::new(ToneSource::new(0x1234_5678 + index as u64, step)),
        );
    }
    sources
}
