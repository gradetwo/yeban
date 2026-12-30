//! # 二胡弓弦粘滑数字波导与六角蟒皮共振物理建模声部
//!
//! 参考 McIntyre–Schumacher–Woodhouse (1983) 与 Julius O. Smith 双向弓弦波导架构：
//! - 琴枕（nut）与琴码（bridge）双段 3 阶 Lagrange 分数延迟线，支持无品连续滑音、上滑音与压揉；
//! - 双曲线 stick-slip 弓表非线性耦合（自然产生 Helmholtz 粘滑泛音与起音咬弦，无需解析锯齿波）；
//! - 极短非连奏松香起振瞬态（延音阶段零持续白噪，彻底消除“沙沙”底噪）；
//! - 6 模态二胡六角木筒与蟒皮平行共振滤波器组（Helmholtz 腔体 `315 Hz`、蟒皮主模态 `525 Hz`、
//!   喉音歌唱共振峰 `1340 Hz` 与琴码明亮度 `2150 / 2850 Hz`）。
//!
//! 全程零堆分配、纯 `libm`、无 `unsafe`。

/// 2 的幂次波导延迟环长度（48 kHz 下足够容纳低至约 90 Hz 的双段弦长）。
const ERHU_BUF_LEN: usize = 1024;
/// 环缓冲索引掩码。
const ERHU_BUF_MASK: usize = ERHU_BUF_LEN - 1;
/// 六角琴筒与蟒皮共振模态数。
const ERHU_BODY_MODES: usize = 6;

/// 轻量化双二阶滤波器（Direct Form II Transposed）。
#[derive(Debug, Clone, Copy)]
struct ErhuBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl ErhuBiquad {
    const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    fn set_bandpass(&mut self, sr: f32, freq: f32, q: f32) {
        let fc = freq.clamp(40.0, sr * 0.45);
        let q = q.max(0.4);
        let w0 = core::f32::consts::TAU * fc / sr;
        let alpha = libm::sinf(w0) / (2.0 * q);
        let cosw = libm::cosf(w0);
        let a0 = 1.0 + alpha;
        let inv = 1.0 / a0;
        // 恒定 0 dB 峰值增益带通
        self.b0 = alpha * inv;
        self.b1 = 0.0;
        self.b2 = -alpha * inv;
        self.a1 = (-2.0 * cosw) * inv;
        self.a2 = (1.0 - alpha) * inv;
    }

    fn set_highpass(&mut self, sr: f32, freq: f32, q: f32) {
        let fc = freq.clamp(25.0, sr * 0.42);
        let q = q.max(0.4);
        let w0 = core::f32::consts::TAU * fc / sr;
        let alpha = libm::sinf(w0) / (2.0 * q);
        let cosw = libm::cosf(w0);
        let a0 = 1.0 + alpha;
        let inv = 1.0 / a0;
        self.b0 = ((1.0 + cosw) * 0.5) * inv;
        self.b1 = -(1.0 + cosw) * inv;
        self.b2 = ((1.0 + cosw) * 0.5) * inv;
        self.a1 = (-2.0 * cosw) * inv;
        self.a2 = (1.0 - alpha) * inv;
    }

    fn set_lowpass(&mut self, sr: f32, freq: f32, q: f32) {
        let fc = freq.clamp(120.0, sr * 0.45);
        let q = q.max(0.4);
        let w0 = core::f32::consts::TAU * fc / sr;
        let alpha = libm::sinf(w0) / (2.0 * q);
        let cosw = libm::cosf(w0);
        let a0 = 1.0 + alpha;
        let inv = 1.0 / a0;
        self.b0 = ((1.0 - cosw) * 0.5) * inv;
        self.b1 = (1.0 - cosw) * inv;
        self.b2 = ((1.0 - cosw) * 0.5) * inv;
        self.a1 = (-2.0 * cosw) * inv;
        self.a2 = (1.0 - alpha) * inv;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        let z1 = self.b1 * x - self.a1 * y + self.z2;
        let z2 = self.b2 * x - self.a2 * y;
        self.z1 = flush_denormal(z1);
        self.z2 = flush_denormal(z2);
        y
    }
}

/// 3 阶 Lagrange 分数延迟线（无品滑音与压揉音高平滑跟踪）。
#[derive(Debug, Clone)]
struct FracDelay {
    buf: [f32; ERHU_BUF_LEN],
    write_pos: usize,
}

impl FracDelay {
    const fn new() -> Self {
        Self {
            buf: [0.0; ERHU_BUF_LEN],
            write_pos: 0,
        }
    }

    fn reset(&mut self) {
        self.buf = [0.0; ERHU_BUF_LEN];
        self.write_pos = 0;
    }

    #[inline]
    fn push(&mut self, x: f32) {
        self.buf[self.write_pos] = flush_denormal(x);
        self.write_pos = (self.write_pos + 1) & ERHU_BUF_MASK;
    }

    #[inline]
    fn read_lagrange3(&self, delay_samples: f32) -> f32 {
        let d = delay_samples.clamp(2.0, (ERHU_BUF_LEN - 6) as f32);
        let d_int = d as usize;
        let f = d - d_int as f32;
        // read center around write_pos - 1 - d_int
        let base = (self.write_pos + ERHU_BUF_LEN - 1 - d_int) & ERHU_BUF_MASK;
        let y0 = self.buf[(base + 1) & ERHU_BUF_MASK];
        let y1 = self.buf[base];
        let y2 = self.buf[(base + ERHU_BUF_LEN - 1) & ERHU_BUF_MASK];
        let y3 = self.buf[(base + ERHU_BUF_LEN - 2) & ERHU_BUF_MASK];

        // 标准 4 点 Lagrange 插值（t = f ∈ [0, 1)，在 y1..y2 间插值）
        let t = f;
        let c0 = -t * (t - 1.0) * (t - 2.0) * (1.0 / 6.0);
        let c1 = (t + 1.0) * (t - 1.0) * (t - 2.0) * 0.5;
        let c2 = -(t + 1.0) * t * (t - 2.0) * 0.5;
        let c3 = (t + 1.0) * t * (t - 1.0) * (1.0 / 6.0);
        c0 * y0 + c1 * y1 + c2 * y2 + c3 * y3
    }
}

#[inline]
fn flush_denormal(x: f32) -> f32 {
    if x.is_finite() && x.abs() >= 1e-20 {
        x
    } else {
        0.0
    }
}

#[inline]
fn soft_clip(x: f32) -> f32 {
    let x = x.clamp(-4.0, 4.0);
    libm::tanhf(x)
}

/// 二胡弓弦粘滑物理建模参数（六角琴筒与蟒皮共振特征）。
const BODY_MODE_SPEC: [(f32, f32, f32); ERHU_BODY_MODES] = [
    (315.0, 3.6, 0.88),  // Helmholtz 筒腔空气共振（托稳 D4/E4 基频）
    (530.0, 4.0, 1.05),  // 蟒皮主振动模态
    (910.0, 3.9, 0.70),  // 中低音过渡木腔共振
    (1340.0, 4.5, 1.22), // 二胡标志性“嗓子”歌唱喉音共振峰
    (2200.0, 3.8, 0.56), // 琴码-蟒皮耦合明亮度
    (2900.0, 3.3, 0.24), // 高频泛音柔和通透度
];

/// 二胡双段数字波导 + 蟒皮多模态共振声部。
#[derive(Debug, Clone)]
pub struct ErhuDwgVoice {
    sr: f32,
    active: bool,
    gate: bool,
    nut_delay: FracDelay,
    bridge_delay: FracDelay,
    bridge_lp: f32,
    nut_lp: f32,
    body_modes: [ErhuBiquad; ERHU_BODY_MODES],
    body_gains: [f32; ERHU_BODY_MODES],
    out_hp: ErhuBiquad,
    out_lp1: ErhuBiquad,
    out_lp2: ErhuBiquad,
    current_f0: f32,
    target_f0: f32,
    porta_coeff: f32,
    env: f32,
    attack_coeff: f32,
    release_coeff: f32,
    vel_norm: f32,
    bow_pos: f32,
    bow_offset: f32,
    scoop_semis: f32,
    scoop_env: f32,
    scoop_decay: f32,
    vib_phase: f32,
    vib_rate_hz: f32,
    vib_depth_cents: f32,
    vib_asym: f32,
    vib_amp_mod: f32,
    vib_delay_samples: u32,
    vib_age: u32,
    vib_env: f32,
    trans_env: f32,
    trans_decay: f32,
    drift_lp: f32,
    rng: u32,
}

impl Default for ErhuDwgVoice {
    fn default() -> Self {
        Self::new()
    }
}

impl ErhuDwgVoice {
    /// 创建零堆分配的二胡物理建模声部。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            sr: 48_000.0,
            active: false,
            gate: false,
            nut_delay: FracDelay::new(),
            bridge_delay: FracDelay::new(),
            bridge_lp: 0.0,
            nut_lp: 0.0,
            body_modes: [ErhuBiquad::identity(); ERHU_BODY_MODES],
            body_gains: [0.58, 1.02, 0.56, 1.25, 0.54, 0.28],
            out_hp: ErhuBiquad::identity(),
            out_lp1: ErhuBiquad::identity(),
            out_lp2: ErhuBiquad::identity(),
            current_f0: 293.66,
            target_f0: 293.66,
            porta_coeff: 0.002,
            env: 0.0,
            attack_coeff: 0.0008,
            release_coeff: 0.0005,
            vel_norm: 0.8,
            bow_pos: 0.135,
            bow_offset: 0.001,
            scoop_semis: -0.35,
            scoop_env: 0.0,
            scoop_decay: 0.9994,
            vib_phase: 0.0,
            vib_rate_hz: 5.35,
            vib_depth_cents: 26.0,
            vib_asym: 0.62,
            vib_amp_mod: 0.14,
            vib_delay_samples: 5500,
            vib_age: 0,
            vib_env: 0.0,
            trans_env: 0.0,
            trans_decay: 0.997,
            drift_lp: 0.0,
            rng: 0x5EED_E4C7,
        }
    }

    fn next_noise(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        ((x as f32) * (1.0 / 2_147_483_648.0)) - 1.0
    }

    fn configure_filters(&mut self, sr: f32) {
        let sr = if sr.is_finite() && sr >= 8_000.0 {
            sr
        } else {
            48_000.0
        };
        self.sr = sr;
        for (i, &(freq, q, gain)) in BODY_MODE_SPEC.iter().enumerate() {
            self.body_modes[i].set_bandpass(sr, freq, q);
            self.body_gains[i] = gain;
        }
        self.out_hp.set_highpass(sr, 210.0, 0.72);
        self.out_lp1.set_lowpass(sr, 3950.0, 0.72);
        self.out_lp2.set_lowpass(sr, 3650.0, 0.65);
    }

    /// 触发音符（`legato = true` 时保持弓速与波导振荡连贯，实现自然滑音）。
    #[allow(clippy::too_many_arguments)]
    pub fn note_on(
        &mut self,
        sample_rate: f32,
        f0_hz: f32,
        velocity: u8,
        legato: bool,
        attack_ms: f32,
        release_ms: f32,
        portamento_ms: f32,
        bow_pos: f32,
        vib_rate_hz: f32,
        vib_depth_cents: f32,
        vib_delay_ms: f32,
    ) {
        self.configure_filters(sample_rate);
        let f0 = f0_hz.clamp(120.0, self.sr * 0.14);
        self.vel_norm = (f32::from(velocity.clamp(1, 127)) / 127.0).clamp(0.10, 1.0);
        self.bow_pos = bow_pos.clamp(0.10, 0.18);
        self.vib_rate_hz = vib_rate_hz.clamp(3.0, 8.0);
        self.vib_depth_cents = vib_depth_cents.clamp(0.0, 48.0);
        self.vib_delay_samples = (vib_delay_ms.max(20.0) * 0.001 * self.sr) as u32;

        let atk_s = (attack_ms.max(18.0) * 0.001 * self.sr).max(64.0);
        let rel_s = (release_ms.max(30.0) * 0.001 * self.sr).max(128.0);
        let porta_s = (portamento_ms.max(16.0) * 0.001 * self.sr).max(64.0);
        self.attack_coeff = 1.0 - libm::expf(-2.6 / atk_s);
        self.release_coeff = 1.0 - libm::expf(-3.2 / rel_s);
        self.porta_coeff = 1.0 - libm::expf(-3.0 / porta_s);

        // 轻微起弓压弦瞬态（约 18 ms，仅非连奏时触发，延音阶段彻底归零）
        let tr_s = (0.018 * self.sr).max(64.0);
        self.trans_decay = libm::expf(-3.2 / tr_s);
        let sc_s = (0.075 * self.sr).max(64.0);
        self.scoop_decay = libm::expf(-3.0 / sc_s);

        self.target_f0 = f0;
        self.gate = true;
        self.active = true;

        if !legato {
            self.current_f0 = f0;
            self.nut_delay.reset();
            self.bridge_delay.reset();
            self.bridge_lp = 0.0;
            self.nut_lp = 0.0;
            for b in &mut self.body_modes {
                b.reset();
            }
            self.out_hp.reset();
            self.out_lp1.reset();
            self.out_lp2.reset();
            self.env = 0.0;
            self.vib_age = 0;
            self.vib_env = 0.0;
            self.vib_phase = 0.0;
            self.scoop_semis = -0.32;
            self.scoop_env = 1.0;
            self.trans_env = 1.0;
            // 注入轻微非对称初始波，帮助 stick-slip 稳定锁定基频 f0（避免偶次谐波锁频）
            let seed = 0.008 * self.vel_norm;
            self.nut_delay.push(seed);
        } else {
            self.scoop_env = 0.0;
            self.trans_env = 0.18;
            self.vib_age = self.vib_age.min(self.vib_delay_samples / 2);
        }
    }

    /// 重置声部状态。
    pub fn reset(&mut self) {
        self.active = false;
        self.gate = false;
        self.env = 0.0;
        self.nut_delay.reset();
        self.bridge_delay.reset();
        self.bridge_lp = 0.0;
        self.nut_lp = 0.0;
    }

    /// 抬弓释放。
    pub fn note_off(&mut self) {
        self.gate = false;
    }

    /// 声部是否仍在发声。
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// 逐样本渲染单声道二胡物理建模输出。
    #[inline]
    pub fn process_sample(&mut self) -> f32 {
        if !self.active {
            return 0.0;
        }

        // 1. 滑音与压揉音高轨迹
        self.current_f0 += (self.target_f0 - self.current_f0) * self.porta_coeff;
        self.scoop_env = flush_denormal(self.scoop_env * self.scoop_decay);

        if self.gate {
            let target_env = self.vel_norm;
            self.env += (target_env - self.env) * self.attack_coeff;
            self.vib_age = self.vib_age.saturating_add(1);
            if self.vib_age >= self.vib_delay_samples {
                let vib_rise = 1.0 / (0.14 * self.sr).max(64.0);
                self.vib_env = (self.vib_env + vib_rise).min(1.0);
            }
        } else {
            self.env = flush_denormal(self.env * (1.0 - self.release_coeff));
            self.vib_env = flush_denormal(self.vib_env * 0.9992);
        }

        let n_white = self.next_noise();
        // 极慢手腕微漂移（不引入音频段噪声）
        self.drift_lp = flush_denormal(self.drift_lp + (n_white - self.drift_lp) * 0.00025);

        self.vib_phase += core::f32::consts::TAU * self.vib_rate_hz / self.sr;
        if self.vib_phase >= core::f32::consts::TAU {
            self.vib_phase -= core::f32::consts::TAU;
        }
        let vib_sin = libm::sinf(self.vib_phase);
        let vib_shaped = vib_sin + self.vib_asym * (0.5 * (1.0 + vib_sin) - 0.5);
        let vib_semis = (self.vib_depth_cents / 100.0) * self.vib_env * vib_shaped;

        let total_semis = self.scoop_semis * self.scoop_env + vib_semis + self.drift_lp * 0.04;
        let f_inst =
            (self.current_f0 * libm::powf(2.0, total_semis / 12.0)).clamp(110.0, self.sr * 0.14);

        // 2. 双段延迟线长度（扣除 Lagrange 1.0 样本与反射滤波 ~0.4 样本相位延迟）
        let base_period = (self.sr / f_inst - 1.45).clamp(24.0, (ERHU_BUF_LEN - 12) as f32);
        let bridge_len = (base_period * self.bow_pos).clamp(3.0, base_period - 4.0);
        let nut_len = (base_period - bridge_len).clamp(4.0, (ERHU_BUF_LEN - 8) as f32);

        let v_nut_in = self.nut_delay.read_lagrange3(nut_len);
        let v_bridge_in = self.bridge_delay.read_lagrange3(bridge_len);

        // 3. 弓弦边界低通阻尼（钢丝缠弦 + 琴码/琴枕损耗，抑制高频尖刺并稳住基频）
        let damp_alpha = (0.34 + 0.14 * (f_inst / 880.0).clamp(0.0, 1.0)).clamp(0.28, 0.56);
        self.nut_lp = flush_denormal(self.nut_lp + (v_nut_in - self.nut_lp) * damp_alpha);
        self.bridge_lp =
            flush_denormal(self.bridge_lp + (v_bridge_in - self.bridge_lp) * (damp_alpha * 0.90));

        // 正确的 STK 符号约定：从桥/枕反射回来乘 -1
        let nut_refl = -0.992 * self.nut_lp;
        let bridge_refl = -0.975 * self.bridge_lp;

        // 4. 弓速与双曲线 stick-slip 弓表（McIntyre / Smith STK 模型）
        let dyn_mod = (1.0 + self.vib_amp_mod * self.vib_env * vib_sin).clamp(0.60, 1.40);
        let bow_vel = (0.115 * self.env * dyn_mod).clamp(0.0, 0.19);
        // 仅在起弓瞬态给极微弱松香扰动帮助平滑起振，延音阶段严格为零
        self.trans_env = flush_denormal(self.trans_env * self.trans_decay);
        let start_nudge = n_white * 0.008 * self.trans_env * self.vel_norm;

        let string_vel = nut_refl + bridge_refl;
        let delta_v = bow_vel - string_vel + start_nudge;

        // 经典 STK 弓表斜率（稳锁基频 f0 Helmholtz 波形）
        let slope = (5.0 - 2.8 * self.env).clamp(2.2, 5.0);
        let x = (delta_v * slope + self.bow_offset).abs() + 1e-4;
        let refl = libm::powf(x, -4.0).clamp(0.01, 0.98);
        let new_vel = delta_v * refl;

        let to_nut = soft_clip((bridge_refl + new_vel) * 1.4) * (1.0 / 1.4);
        let to_bridge = soft_clip((nut_refl + new_vel) * 1.4) * (1.0 / 1.4);

        self.nut_delay.push(to_nut);
        self.bridge_delay.push(to_bridge);

        // 琴码辐射信号
        let bridge_out = self.bridge_lp * 2.2;

        // 5. 六角木筒与蟒皮 6 模态平行共振腔 + 顺滑滚降
        let mut body_sum = 0.0_f32;
        for (i, b) in self.body_modes.iter_mut().enumerate() {
            body_sum += b.process(bridge_out) * self.body_gains[i];
        }
        let raw_mix = bridge_out * 0.34 + body_sum * 0.58;
        let hp = self.out_hp.process(raw_mix);
        let lp = self.out_lp2.process(self.out_lp1.process(hp));
        let out = soft_clip(lp * (1.15 * (0.20 + 0.80 * self.env.min(1.0))));

        if !self.gate && self.env < 1e-4 && out.abs() < 1e-5 {
            self.active = false;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erhu_dwg_renders_clean_pitched_sustain_and_slides() {
        let mut v = ErhuDwgVoice::new();
        let sr = 48_000.0;
        v.note_on(
            sr, 293.66, 92, false, 65.0, 120.0, 60.0, 0.135, 5.4, 24.0, 110.0,
        );
        let mut max_amp = 0.0f32;
        let mut rms_acc = 0.0f32;
        let n = 24_000;
        for i in 0..n {
            if i == 12_000 {
                v.note_on(
                    sr, 440.0, 96, true, 65.0, 120.0, 75.0, 0.135, 5.4, 24.0, 110.0,
                );
            }
            let s = v.process_sample();
            assert!(s.is_finite());
            max_amp = max_amp.max(s.abs());
            if i > 6000 {
                rms_acc += s * s;
            }
        }
        let rms = libm::sqrtf(rms_acc / 18_000.0);
        assert!(max_amp > 0.05 && max_amp <= 1.0, "max_amp={max_amp}");
        assert!(rms > 0.02, "rms={rms}");

        v.note_off();
        for _ in 0..48_000 {
            let _ = v.process_sample();
        }
        assert!(!v.is_active(), "voice should deactivate after release");
    }
}
