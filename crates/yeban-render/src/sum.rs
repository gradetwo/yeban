//! 确定性有序归约核 [ARCH-DET-002]。
//!
//! ## 为什么需要它
//!
//! 浮点加法**不满足结合律**: `(a + b) + c != a + (b + c)`。并行渲染里, 各轨道缓冲
//! 由不同线程算出, 如果"谁先算完谁先加", 那么同一份输入在不同运行/不同线程数下
//! 会得到最低有效位 (LSB) 不同的输出 —— L1 bit-exact 契约立刻失效。
//!
//! 架构规范用一句话钉死了这件事:
//!
//! > **[ARCH-DET-002]** 在汇聚到父总线及 Master 母带总线时, 所有并行音频缓冲区的
//! > 加法求和严格按照音轨排序键 (基于 `EntityId` 的确定性字典序) 执行**单线程固定
//! > 顺序串行累加**。
//!
//! 本模块就是那句话的可执行形式, 并且**刻意不依赖 rayon**:
//!
//! - [`fixed_order`] 把"带排序键的贡献集合"折成固定顺序的序列 —— 顺序只由键决定,
//!   与产生顺序、完成顺序、线程数无关;
//! - [`reduce_ordered`] 按**传入的**顺序串行累加 —— 它从不重排, 因此"顺序即结果";
//! - [`accumulate_into`] 是单条贡献的累加原语, 与 [`yeban_dsp::block::accumulate`]
//!   语义相同 (渲染路径只走本函数, 并由 `sum.rs` 的一致性测试钉住两者等价)。
//!
//! 归约核是**纯计算**, 因此可以用 `rustc --edition 2024 --test src/sum.rs` 单独执行,
//! 包括"任意产生顺序 -> 逐位相同"与"故意按完成顺序归约 -> 必红"两条判据
//! (见 `docs/ledger/render-master-notes.md` §5)。

/// `output[i] += input[i] * gain` —— 与 `yeban_dsp::block::accumulate` 同语义。
///
/// 按最短长度工作, 因此尾部永远不会越界; 不分配、不 panic。
#[inline]
pub fn accumulate_into(input: &[f32], output: &mut [f32], gain: f32) {
    for (out, inp) in output.iter_mut().zip(input) {
        *out += *inp * gain;
    }
}

/// 按排序键升序把 `(key, value)` 折成固定顺序的 `Vec<value>`。
///
/// 这是 [ARCH-DET-002] 的"确定性字典序"落点: 输出顺序只由键的全序决定,
/// 与输入顺序、产生顺序、线程完成顺序无关。
///
/// ## 键必须唯一（硬要求, 不是建议）
///
/// 排序是**稳定**的: 键相等时保留输入的相对顺序。也就是说, 重复键会让结果重新
/// 依赖输入顺序 —— 那正是 [ARCH-DET-002] 要消灭的不确定性。因此本函数在排序后
/// **断言键严格递增**。
///
/// 这里刻意用 `assert!` 而不是 `debug_assert!`: 确定性契约不允许在 release 构建里
/// 静默退化。"重复键"不是性能问题 (每个总线只在构建渲染计划时排一次序),
/// 而是"输出会随线程数变化"的缺陷。
///
/// 调用方用复合键保证唯一, 例如 `(source_node, edge_id)` —— 边身份本身唯一,
/// 因此这个键一定唯一。
///
/// # Panics
///
/// `items` 中出现相等的键时 panic。
#[must_use]
pub fn fixed_order<K, T>(items: impl IntoIterator<Item = (K, T)>) -> Vec<T>
where
    K: Ord,
{
    let mut keyed: Vec<(K, T)> = items.into_iter().collect();
    keyed.sort_by(|left, right| left.0.cmp(&right.0));
    for pair in keyed.windows(2) {
        assert!(
            pair[0].0 < pair[1].0,
            "fixed_order 的键必须唯一: 重复键会让结果重新依赖输入顺序 [ARCH-DET-002]"
        );
    }
    keyed.into_iter().map(|(_, value)| value).collect()
}

/// 按传入顺序**串行**累加全部贡献: `out[i] += Σ_k input_k[i] * gain_k`。
///
/// 顺序完全由 `contributions` 给出 —— 本函数从不重排, 也不并行。
/// 调用方必须先把贡献排成 [ARCH-DET-002] 的固定顺序 (见 [`fixed_order`]).
///
/// 长度不一致的贡献只按最短长度参与 (与 [`accumulate_into`] 一致),
/// 因此末尾的静音块不会污染结果。
pub fn reduce_ordered(contributions: &[(&[f32], f32)], out: &mut [f32]) {
    for (input, gain) in contributions {
        accumulate_into(input, out, *gain);
    }
}

/// 把 `f32` 样本按小端 IEEE-754 位型折叠成 64 位 FNV-1a 指纹。
///
/// **非密码学**用途, 只在测试里回答"两个缓冲是否逐位相同"。L1 契约要求的
/// SHA-256 位级哈希由 `render::RenderDigest` 提供 (那里才是对外承诺)。
///
/// `+0.0` 与 `-0.0` 的位型不同 -> 指纹不同。这是**刻意的**: bit-exact 就是 bit-exact。
#[must_use]
pub fn fingerprint(samples: &[f32]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01B3;
    let mut hash = OFFSET_BASIS;
    for &sample in samples {
        for byte in sample.to_bits().to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
    }
    hash
}
