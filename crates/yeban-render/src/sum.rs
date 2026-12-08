//! 确定性有序归约核 [ARCH-DET-002]。

/// `output[i] += input[i] * gain` —— 与 `yeban_dsp::block::accumulate` 同语义。
#[inline]
pub fn accumulate_into(input: &[f32], output: &mut [f32], gain: f32) {
    if gain == 1.0 {
        for (out, inp) in output.iter_mut().zip(input) {
            *out += *inp;
        }
        return;
    }
    for (out, inp) in output.iter_mut().zip(input) {
        *out += *inp * gain;
    }
}

/// 按排序键升序把 `(key, value)` 折成固定顺序的 `Vec<value>`。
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
pub fn reduce_ordered(contributions: &[(&[f32], f32)], out: &mut [f32]) {
    for (input, gain) in contributions {
        accumulate_into(input, out, *gain);
    }
}

/// 把 `f32` 样本按小端 IEEE-754 位型折叠成 64 位 FNV-1a 指纹。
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
