//! 调制类时间效果：合唱（chorus）、镶边（flanger）与颤音（vibrato）。
//!
//! 三者共用同一条**短延迟线**与一个 LFO：区别只在默认基延迟、深度、反馈与
//! 干湿比（见 [`ModulationKind`]）。这样三件设备在模型层可以各用一组参数名，
//! 到 DSP 层只走同一份零分配实现，离线与实时不会因为“两套算法”而分叉。
//!
//! ## 纪律
//!
//! - **零分配**：延迟线在构造期按固定上限 [`MAX_DELAY_SAMPLES`] 建好；
//!   `set_params` / `process_*` 只写数组与标量。
//! - **无全局状态**：LFO 相位与写游标都是实例字段；左右各一条线、一次推进。
//! - **确定性**：LFO 用 `libm::sinf`，属于 [ARCH-DET-001] 的纯 Rust libm。
//! - **通道口径**：单声道入口只推进左线；立体声入口左右各一条线，右线 LFO
//!   带 `stereo_phase` 偏移（合唱的宽度来源，镶边/颤音可关）。
//!
//! ## 器件语义
//!
//! - `mix = 0` ⇒ 直通且**不推进**状态（由调用点守门；`process_*` 自己也早返回）。
//! - `rate_hz = 0` ⇒ LFO 不动，等价于固定短延迟。
//! - 延迟读数 = `delay_ms + depth_ms · sin(phase)`，钳在 `[1 sample, 40 ms]`；
//!   线性插值读，避免参数突变时的拉链。
//!
//! 任务单 `T-FIX-2012500`（DSP-G01）的接线点：投影在 `yeban-mix`，轨道链在
//! `yeban-render::inserts` 与 `yeban-engine::rt`，两侧都只调本模块。

/// 延迟线容量上限（帧）。40 ms @ 192 kHz = 7680 帧，留 512 帧余量。
pub const MAX_DELAY_SAMPLES: usize = 8192;

/// 最大基延迟（ms）。与 [`MAX_DEPTH_MS`] 相加不超过 40 ms。
pub const MAX_DELAY_MS: f32 = 30.0;

/// 最大调制深度（ms）。
pub const MAX_DEPTH_MS: f32 = 10.0;

/// 最大 LFO 速率（Hz）。
pub const MAX_RATE_HZ: f32 = 20.0;

/// 三种调制效果的族。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModulationKind {
    /// 合唱：较长的基延迟、较浅的反馈、干湿混合。
    Chorus,
    /// 镶边：短基延迟、较强反馈，梳状峰谷更明显。
    Flanger,
    /// 颤音：全湿，只调频率不混干声。
    Vibrato,
}

impl ModulationKind {
    /// 设备参数名的族前缀（小写）。
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Chorus => "chorus_",
            Self::Flanger => "flanger_",
            Self::Vibrato => "vibrato_",
        }
    }
}

/// 一件调制效果的参数（`Copy`，构造期投影出来的纯数据）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModulationParams {
    /// 族。
    pub kind: ModulationKind,
    /// LFO 速率（Hz）。
    pub rate_hz: f32,
    /// 调制深度（ms）。
    pub depth_ms: f32,
    /// 基延迟（ms）。
    pub delay_ms: f32,
    /// 反馈量（−0.9..=0.9；负值反相）。
    pub feedback: f32,
    /// 干湿比（0 = 干，1 = 湿）。
    pub mix: f32,
    /// 右声道 LFO 相对左声道的相位偏移（0..=1 个周期）。
    pub stereo_phase: f32,
}

impl ModulationParams {
    /// 某一族的舞台默认值（未写旋钮时用这一份）。
    #[must_use]
    pub const fn for_kind(kind: ModulationKind) -> Self {
        match kind {
            ModulationKind::Chorus => Self {
                kind,
                rate_hz: 0.5,
                depth_ms: 8.0,
                delay_ms: 15.0,
                feedback: 0.0,
                mix: 0.4,
                stereo_phase: 0.5,
            },
            ModulationKind::Flanger => Self {
                kind,
                rate_hz: 0.3,
                depth_ms: 4.0,
                delay_ms: 1.0,
                feedback: 0.4,
                mix: 0.5,
                stereo_phase: 0.0,
            },
            ModulationKind::Vibrato => Self {
                kind,
                rate_hz: 5.0,
                depth_ms: 4.0,
                delay_ms: 5.0,
                feedback: 0.0,
                mix: 1.0,
                stereo_phase: 0.0,
            },
        }
    }

    /// 把非有限值与越界值钳到有定义的域（离线/实时同口径）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            kind: self.kind,
            rate_hz: sanitise(self.rate_hz, 0.0, MAX_RATE_HZ),
            depth_ms: sanitise(self.depth_ms, 0.0, MAX_DEPTH_MS),
            delay_ms: sanitise(self.delay_ms, 0.0, MAX_DELAY_MS),
            feedback: sanitise(self.feedback, -0.9, 0.9),
            mix: sanitise(self.mix, 0.0, 1.0),
            stereo_phase: sanitise(self.stereo_phase, 0.0, 1.0),
        }
    }

    /// 本件是否会产生可听变化（`mix = 0` 时器件不推进）。
    #[must_use]
    pub fn is_active(self) -> bool {
        self.sanitised().mix > 0.0
    }
}

impl Default for ModulationParams {
    fn default() -> Self {
        Self::for_kind(ModulationKind::Chorus)
    }
}

fn sanitise(value: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        min
    }
}

/// 调制效果的运行态。延迟线容量固定，`set_sample_rate` 不分配。
#[derive(Clone, Debug)]
pub struct Modulation {
    sample_rate: f32,
    params: ModulationParams,
    left: Vec<f32>,
    right: Vec<f32>,
    write: usize,
    phase: f32,
    idle_silent: bool,
}

impl Modulation {
    /// 按固定容量建一条延迟线；`sample_rate` 只影响延迟帧换算。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate: if sample_rate.is_finite() && sample_rate > 0.0 {
                sample_rate
            } else {
                48_000.0
            },
            params: ModulationParams::default(),
            left: vec![0.0; MAX_DELAY_SAMPLES],
            right: vec![0.0; MAX_DELAY_SAMPLES],
            write: 0,
            phase: 0.0,
            idle_silent: true,
        }
    }

    /// 改采样率（只写标量，不重分配；调用点负责是否在实时线程调用）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        if sample_rate.is_finite() && sample_rate > 0.0 {
            self.sample_rate = sample_rate;
        }
    }

    /// 写参数（`sanitised` 后再存）。
    pub fn set_params(&mut self, params: ModulationParams) {
        self.params = params.sanitised();
    }

    /// 读当前参数。
    #[must_use]
    pub fn params(&self) -> ModulationParams {
        self.params
    }

    /// 清空延迟线与 LFO 相位（换主人时用，零分配）。
    pub fn reset(&mut self) {
        self.left.fill(0.0);
        self.right.fill(0.0);
        self.write = 0;
        self.phase = 0.0;
        self.idle_silent = true;
    }

    /// 本件是否会产生可听变化。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.params.is_active()
    }

    /// 单声道：只推进左线。
    pub fn process_mono(&mut self, buffer: &mut [f32]) {
        if !self.is_active() {
            return;
        }
        let frames = buffer.len();
        if frames == 0 {
            return;
        }
        let inc = self.phase_increment();
        let input_silent = buffer.iter().all(|&s| s.to_bits() == 0);
        if self.idle_silent && input_silent {
            self.write = (self.write + frames) & (MAX_DELAY_SAMPLES - 1);
            if inc != 0.0 {
                self.phase = (self.phase + inc * frames as f32).rem_euclid(core::f32::consts::TAU);
            }
            return;
        }
        if !input_silent {
            self.idle_silent = false;
        }
        let mut phase = self.phase;
        let delay = self.delay_frames();
        let depth = self.depth_frames();
        let feedback = self.params.feedback;
        let mix = self.params.mix;
        let dry = 1.0 - mix;
        let (mut sin_p, mut cos_p) = libm::sincos(f64::from(phase));
        let (sin_inc, cos_inc) = libm::sincos(f64::from(inc));
        let max = (MAX_DELAY_SAMPLES - 2) as f32;
        let mut write = self.write;
        for sample in buffer.iter_mut() {
            let wet = read_with_sin(&self.left, write, sin_p as f32, delay, depth, max);
            let input = *sample;
            let fb = input + wet * feedback;
            self.left[write] = if fb.abs() < f32::MIN_POSITIVE {
                0.0
            } else {
                fb
            };
            write = (write + 1) & (MAX_DELAY_SAMPLES - 1);
            *sample = input * dry + wet * mix;
            let next_sin = sin_p * cos_inc + cos_p * sin_inc;
            let next_cos = cos_p * cos_inc - sin_p * sin_inc;
            sin_p = next_sin;
            cos_p = next_cos;
            phase = advance(phase, inc);
        }
        self.write = write;
        self.phase = phase;
    }

    /// 立体声：左右各一条线、一次推进；右线相位带偏移。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        if !self.is_active() {
            return;
        }
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        let inc = self.phase_increment();
        let input_silent = left[..frames].iter().all(|&s| s.to_bits() == 0)
            && right[..frames].iter().all(|&s| s.to_bits() == 0);
        if self.idle_silent && input_silent {
            self.write = (self.write + frames) & (MAX_DELAY_SAMPLES - 1);
            if inc != 0.0 {
                self.phase = (self.phase + inc * frames as f32).rem_euclid(core::f32::consts::TAU);
            }
            return;
        }
        if !input_silent {
            self.idle_silent = false;
        }
        let mut phase = self.phase;
        let delay = self.delay_frames();
        let depth = self.depth_frames();
        let feedback = self.params.feedback;
        let mix = self.params.mix;
        let dry = 1.0 - mix;
        let right_offset = self.params.stereo_phase * core::f32::consts::TAU;
        let (mut sin_p, mut cos_p) = libm::sincos(f64::from(phase));
        let (sin_inc, cos_inc) = libm::sincos(f64::from(inc));
        let (sin_off, cos_off) = libm::sincos(f64::from(right_offset));
        let max = (MAX_DELAY_SAMPLES - 2) as f32;
        let mut write = self.write;
        for (l_slot, r_slot) in left[..frames].iter_mut().zip(&mut right[..frames]) {
            let sin_l = sin_p as f32;
            let sin_r = (sin_p * cos_off + cos_p * sin_off) as f32;
            let wet_l = read_with_sin(&self.left, write, sin_l, delay, depth, max);
            let wet_r = read_with_sin(&self.right, write, sin_r, delay, depth, max);
            let in_l = *l_slot;
            let in_r = *r_slot;
            let fb_l = in_l + wet_l * feedback;
            let fb_r = in_r + wet_r * feedback;
            self.left[write] = if fb_l.abs() < f32::MIN_POSITIVE {
                0.0
            } else {
                fb_l
            };
            self.right[write] = if fb_r.abs() < f32::MIN_POSITIVE {
                0.0
            } else {
                fb_r
            };
            write = (write + 1) & (MAX_DELAY_SAMPLES - 1);
            *l_slot = in_l * dry + wet_l * mix;
            *r_slot = in_r * dry + wet_r * mix;
            let next_sin = sin_p * cos_inc + cos_p * sin_inc;
            let next_cos = cos_p * cos_inc - sin_p * sin_inc;
            sin_p = next_sin;
            cos_p = next_cos;
            phase = advance(phase, inc);
        }
        self.write = write;
        self.phase = phase;
    }

    fn phase_increment(&self) -> f32 {
        self.params.rate_hz * core::f32::consts::TAU / self.sample_rate
    }

    fn delay_frames(&self) -> f32 {
        (self.params.delay_ms * 0.001 * self.sample_rate).max(1.0)
    }

    fn depth_frames(&self) -> f32 {
        self.params.depth_ms * 0.001 * self.sample_rate
    }
}

#[inline]
fn read_with_sin(
    line: &[f32],
    write: usize,
    sin_val: f32,
    delay: f32,
    depth: f32,
    max: f32,
) -> f32 {
    let frames = (delay + depth * sin_val).clamp(1.0, max);
    let i0 = frames as usize;
    let frac = frames - i0 as f32;
    let idx0 = (write + MAX_DELAY_SAMPLES - i0) & (MAX_DELAY_SAMPLES - 1);
    let idx1 = idx0.wrapping_sub(1) & (MAX_DELAY_SAMPLES - 1);
    line[idx0] * (1.0 - frac) + line[idx1] * frac
}

fn advance(phase: f32, inc: f32) -> f32 {
    let next = phase + inc;
    if next >= core::f32::consts::TAU {
        next - core::f32::consts::TAU
    } else if next < 0.0 {
        next + core::f32::consts::TAU
    } else {
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(kind: ModulationKind) -> ModulationParams {
        ModulationParams::for_kind(kind).sanitised()
    }

    #[test]
    fn chorus_changes_a_dc_block_and_keeps_gain_bounded() {
        let mut fx = Modulation::new(48_000.0);
        fx.set_params(params(ModulationKind::Chorus));
        let mut block = vec![0.25f32; 512];
        let original = block.clone();
        fx.process_mono(&mut block);
        assert_ne!(block, original, "chorus 必须真的调制");
        assert!(block.iter().all(|s| s.is_finite()));
        assert!(block.iter().any(|s| (*s - 0.25).abs() > 1e-6));
    }

    #[test]
    fn vibrato_is_full_wet_and_zero_mix_is_passthrough() {
        let mut vibrato = Modulation::new(48_000.0);
        vibrato.set_params(params(ModulationKind::Vibrato));
        assert_eq!(vibrato.params().mix.to_bits(), 1.0f32.to_bits());
        let mut zero = Modulation::new(48_000.0);
        let mut p = params(ModulationKind::Flanger);
        p.mix = 0.0;
        zero.set_params(p);
        let original = vec![0.3f32; 128];
        let mut block = original.clone();
        zero.process_mono(&mut block);
        assert_eq!(block, original, "mix = 0 必须不推进、不改变");
        assert!(!zero.is_active());
    }

    #[test]
    fn stereo_phase_decorrelates_left_and_right() {
        let mut fx = Modulation::new(48_000.0);
        fx.set_params(params(ModulationKind::Chorus));
        let mut left = vec![0.2f32; 1024];
        let mut right = left.clone();
        fx.process_stereo(&mut left, &mut right);
        assert!(left.iter().zip(&right).any(|(l, r)| (*l - *r).abs() > 1e-6));
        assert!(left.iter().all(|s| s.is_finite()));
        assert!(right.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn non_finite_params_are_sanitised() {
        let p = ModulationParams {
            kind: ModulationKind::Chorus,
            rate_hz: f32::NAN,
            depth_ms: f32::INFINITY,
            delay_ms: -1.0,
            feedback: 2.0,
            mix: f32::NAN,
            stereo_phase: -3.0,
        }
        .sanitised();
        assert_eq!(p.rate_hz.to_bits(), 0.0f32.to_bits());
        assert_eq!(p.depth_ms.to_bits(), 0.0f32.to_bits(), "非有限值归到下界");
        assert_eq!(p.delay_ms.to_bits(), 0.0f32.to_bits());
        assert_eq!(p.feedback.to_bits(), 0.9f32.to_bits());
        assert_eq!(p.mix.to_bits(), 0.0f32.to_bits());
        assert_eq!(p.stereo_phase.to_bits(), 0.0f32.to_bits());
    }
}
