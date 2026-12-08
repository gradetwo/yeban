//! 定长块的标量混音原语。[ARCH-RT-001]

/// `output[i] += input[i] * gain`（给总线累加一条轨道）。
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
