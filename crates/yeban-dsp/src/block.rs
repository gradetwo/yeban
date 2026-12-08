//! 定长块的标量混音原语。[ARCH-RT-001]
//!
//! Ported from synth-core (MIT, Copyright (c) 2026 GROOVE SYNTH GS-1 contributors)
//! `src/dsp/simd.rs`（**仅标量路径**）。
//!
//! ## 与来源的差异
//!
//! 来源在 `wasm32` + `simd128` 下有 `unsafe` 的 `core::arch::wasm32` 向量路径与
//! 标量回退。夜半是**纯血 Rust**：`#![forbid(unsafe_code)]` 是硬红线
//! [AGENTS.md 红线 8]，因此这里只保留标量实现（来源里那部分本来就是尾块与
//! 非 wasm 目标的实际执行路径）。向量化留给编译器自动向量化——它不需要 `unsafe`。
//!
//! 所有函数都**按最短长度**工作，不做 `debug_assert` 之外的假设、不分配、不 panic。

/// `output[i] += input[i] * gain`（给总线累加一条轨道）。
///
/// `zip` 天然按 `input.len()` 与 `output.len()` 的较小者处理，因此尾部永远不会越界。
#[inline]
pub fn accumulate(input: &[f32], output: &mut [f32], gain: f32) {
    for (out, inp) in output.iter_mut().zip(input) {
        *out += *inp * gain;
    }
}

/// `output[i] = input[i] * gain`。
#[inline]
pub fn scale_into(input: &[f32], output: &mut [f32], gain: f32) {
    for (out, inp) in output.iter_mut().zip(input) {
        *out = *inp * gain;
    }
}

/// `out[i] = a[i] * ga + b[i] * gb`（双振荡器混音）。
#[inline]
pub fn mix2_into(a: &[f32], b: &[f32], out: &mut [f32], ga: f32, gb: f32) {
    for ((slot, &av), &bv) in out.iter_mut().zip(a).zip(b) {
        *slot = av * ga + bv * gb;
    }
}

/// 块内绝对值峰值（电平表用）。
#[inline]
#[must_use]
pub fn peak(samples: &[f32]) -> f32 {
    let mut peak = 0.0f32;
    for &sample in samples {
        let magnitude = sample.abs();
        if magnitude > peak {
            peak = magnitude;
        }
    }
    peak
}
