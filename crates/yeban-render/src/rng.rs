//! 确定性随机源到抖动接口的适配 [ARCH-DET-001]。

use yeban_dsp::noise::Rng;
use yeban_model::EntityId;

use crate::dither::DitherRng;

/// 生产用确定性抖动用随机源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeterministicDitherRng {
    rng: Rng,
}

impl DeterministicDitherRng {
    /// 用给定种子构造（`seed == 0` 由 `yeban_dsp::noise::Rng` 替换为非零常数）。
    #[must_use]
    pub const fn new(seed: u32) -> Self {
        Self {
            rng: Rng::new(seed),
        }
    }

    /// 当前内部状态, 用于存档/回放。
    #[must_use]
    pub const fn state(&self) -> u32 {
        self.rng.state()
    }
}

impl DitherRng for DeterministicDitherRng {
    #[inline]
    fn next_unit(&mut self) -> f32 {
        self.rng.next_unit()
    }
}

/// 由工程种子与节点身份派生该节点自己的抖动种子。
#[must_use]
pub fn dither_seed(project_seed: u64, node: EntityId) -> u32 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in project_seed.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    for byte in node.to_canonical_string().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    let mut mixed = hash;
    mixed ^= mixed >> 30;
    mixed = mixed.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    mixed ^= mixed >> 27;
    mixed = mixed.wrapping_mul(0x94d0_49bb_1331_11eb);
    mixed ^= mixed >> 31;
    (mixed & 0xFFFF_FFFF) as u32
}

/// 由种子与节点构造一个抖动源。
#[must_use]
pub fn dither_rng_for(project_seed: u64, node: EntityId) -> DeterministicDitherRng {
    DeterministicDitherRng::new(dither_seed(project_seed, node))
}
