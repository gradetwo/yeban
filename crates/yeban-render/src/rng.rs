//! 确定性随机源到抖动接口的适配 [ARCH-DET-001]。
//!
//! ## 为什么随机源不写在算法模块里
//!
//! [ARCH-DET-001] 把"使用固定种子 PRNG (`rand_xoshiro`)"列为 L1 位级一致的前提。
//! 种子的所有权因此属于**会话/工程层**（`YebanProjectV1::rng_seed` +
//! [MODEL-AST-005] 的 `probability` 判定契约), 不属于一个算法模块。
//! [`crate::dither`] 因此只定义 [`crate::dither::DitherRng`] trait, 由这里接线。
//!
//! ## 为什么复用 `yeban_dsp::noise::Rng` 而不是自建
//!
//! 工作区里已经有且只有一个确定性 xorshift32 实现（`yeban-dsp`, 移植自
//! `synth-core` 的 `dsp/util.rs`）。再写第三个 PRNG 会让"跨模块同序"变成一个
//! 需要人工维护的巧合。因此这里只做适配, 不复制算法 —— 也顺带满足
//! [ARCH-DET-001] "统一启用纯 Rust `libm`" 之外的另一条纪律: **确定性实现只有一份**。

use yeban_dsp::noise::Rng;
use yeban_model::EntityId;

use crate::dither::DitherRng;

/// 生产用确定性抖动用随机源。
///
/// 状态可以取出 ([`Self::state`]) 并存档以复现一段渲染 —— 导出中断后重跑同一段
/// 时, 必须从同一个状态续起, 否则前后两段抖动序列会错位。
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
///
/// 为什么需要派生而不是"所有轨道共用工程种子": 共用种子会让每条轨道拿到**同一条**
/// 抖动序列, 于是各轨的量化噪声完全相关 —— 在总线上相加时, 噪声是相干叠加
/// (`+6 dB` @ 2 轨) 而不是非相干叠加 (`+3 dB`)。按节点派生让噪声去相关,
/// 同时仍然完全可复现 (同一工程 + 同一节点 => 同一种子)。
///
/// 实现是 FNV-1a 折叠 + splitmix64 终混: 只用整数运算, 跨平台逐位相同。
#[must_use]
pub fn dither_seed(project_seed: u64, node: EntityId) -> u32 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in project_seed.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    // 用规范文本而不是内部表示: 这是**对外承诺**的身份形式 [MODEL-AST-001],
    // 因此不同版本的 `ulid` 内部布局变化不会改变种子。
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
    // 取低 32 位: `Rng::new` 会把 0 换成非零常数, 因此无需在这里避开 0。
    (mixed & 0xFFFF_FFFF) as u32
}

/// 由种子与节点构造一个抖动源。
#[must_use]
pub fn dither_rng_for(project_seed: u64, node: EntityId) -> DeterministicDitherRng {
    DeterministicDitherRng::new(dither_seed(project_seed, node))
}
