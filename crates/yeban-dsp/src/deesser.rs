//! **专属人声齿音消除器（De-Esser）** [ARCH-DSP-001, ARCH-RT-001, ARCH-DET-001]。
//!
//! - 高频侧链检波（带通/高通，默认 6.5 kHz），支持侧链监听（`listen`）以便精准定位齿音频点。
//! - 支持 **Split-Band（分频模式，默认）** 与 **Wideband（宽带模式）** 切换：分频模式仅压低目标齿音频带，
//!   完整保留人声基频温度与 12 kHz 以上空气感。
//! - 纯 `libm` 数学、零堆分配、实时安全。

use crate::math::flush_denormal;

/// 齿音消除参数的定义域与缺省（**唯一事实源**，T-FIX-2019995）。
///
/// MCP 契约（`yeban-mcp` 的 `effect_params.rs`）经
/// `yeban_model::effect_defaults` 转发本表，不再各自维护字面量；
/// `sanitised` 的钳制域与 `DEFAULT` 的缺省也取自本表。
pub mod spec {
    /// 齿音中心频率（Hz）。
    pub const FREQ_HZ: (f32, f32) = (3000.0, 12_000.0);
    /// 中心频率缺省（Hz）。
    pub const FREQ_HZ_DEFAULT: f32 = 6500.0;
    /// 齿音带通 Q 值。
    pub const Q: (f32, f32) = (0.5, 8.0);
    /// Q 缺省。
    pub const Q_DEFAULT: f32 = 1.4;
    /// 触发阈值（dBFS）。
    pub const THRESHOLD_DB: (f32, f32) = (-60.0, 0.0);
    /// 阈值缺省（dBFS）。
    pub const THRESHOLD_DB_DEFAULT: f32 = -24.0;
    /// 最大衰减深度（dB，0 = 旁通）。
    pub const RANGE_DB: (f32, f32) = (0.0, 24.0);
    /// 衰减深度缺省（dB，旁通）。
    pub const RANGE_DB_DEFAULT: f32 = 0.0;
    /// 压缩比（`:1`）。
    pub const RATIO: (f32, f32) = (1.0, 20.0);
    /// 压缩比缺省（`:1`）。
    pub const RATIO_DEFAULT: f32 = 6.0;
    /// 分频/宽带切换（1=分频 0=宽带）。
    pub const SPLIT_BAND: (f32, f32) = (0.0, 1.0);
    /// 分频开关缺省（分频）。
    pub const SPLIT_BAND_DEFAULT: f32 = 1.0;
    /// 侧链监听开关（0/1）。
    pub const LISTEN: (f32, f32) = (0.0, 1.0);
    /// 监听开关缺省（关）。
    pub const LISTEN_DEFAULT: f32 = 0.0;
    /// 检波起振时间（ms）。
    pub const ATTACK_MS: (f32, f32) = (0.1, 50.0);
    /// 起振缺省（ms）。
    pub const ATTACK_MS_DEFAULT: f32 = 1.5;
    /// 检波释放时间（ms）。
    pub const RELEASE_MS: (f32, f32) = (5.0, 500.0);
    /// 释放缺省（ms）。
    pub const RELEASE_MS_DEFAULT: f32 = 45.0;
}

/// De-Esser 参数（`Copy`，离线与实时共享）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeEsserParams {
    /// 齿音中心频率（Hz，3000..=12000，默认 6500）。
    pub freq_hz: f32,
    /// 触发阈值（dBFS，-60..=0，默认 -24）。
    pub threshold_db: f32,
    /// 最大衰减深度（dB，0..=24，默认 0 = 旁通）。
    pub range_db: f32,
    /// 压缩比（1.0..=20.0，默认 6.0）。
    pub ratio: f32,
    /// 分频模式（`true` = 仅压齿音频带，`false` = 宽带压低）。默认 `true`。
    pub split_band: bool,
    /// 侧链监听（`true` = 输出高频检波信号用于扫频定位）。默认 `false`。
    pub listen: bool,
    /// 齿音带通 Q 值（0.5..=8.0，默认 1.4）。
    pub q: f32,
    /// 检波起振时间（ms，0.1..=50，默认 1.5）。
    pub attack_ms: f32,
    /// 检波释放时间（ms，5..=500，默认 45）。
    pub release_ms: f32,
}

impl DeEsserParams {
    /// 默认参数（`range_db = 0.0` 为旁通；数值取自 [`spec`]）。
    pub const DEFAULT: Self = Self {
        freq_hz: spec::FREQ_HZ_DEFAULT,
        threshold_db: spec::THRESHOLD_DB_DEFAULT,
        range_db: spec::RANGE_DB_DEFAULT,
        ratio: spec::RATIO_DEFAULT,
        split_band: true,
        listen: false,
        q: spec::Q_DEFAULT,
        attack_ms: spec::ATTACK_MS_DEFAULT,
        release_ms: spec::RELEASE_MS_DEFAULT,
    };

    /// 一键插入种子（T-FIX-2019995）：契约缺省与 DSP 缺省统一到旁通
    /// （`range_db = 0`）后，新插入的齿音消除按本组可听值播种
    /// （等于统一前的契约缺省：阈值 −20 dB、深度 8 dB、Q 2.0），
    /// 「插上即听见」的第一声不变。既有工程与 MCP 显式参数不走这里。
    pub const INSERT_SEED: Self = Self {
        threshold_db: -20.0,
        range_db: 8.0,
        q: 2.0,
        ..Self::DEFAULT
    };

    /// 钳制到合法范围并清洗非有限值。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            freq_hz: clamp_finite(
                self.freq_hz,
                spec::FREQ_HZ.0,
                spec::FREQ_HZ.1,
                spec::FREQ_HZ_DEFAULT,
            ),
            threshold_db: clamp_finite(
                self.threshold_db,
                spec::THRESHOLD_DB.0,
                spec::THRESHOLD_DB.1,
                spec::THRESHOLD_DB_DEFAULT,
            ),
            range_db: clamp_finite(
                self.range_db,
                spec::RANGE_DB.0,
                spec::RANGE_DB.1,
                spec::RANGE_DB_DEFAULT,
            ),
            ratio: clamp_finite(
                self.ratio,
                spec::RATIO.0,
                spec::RATIO.1,
                spec::RATIO_DEFAULT,
            ),
            split_band: self.split_band,
            listen: self.listen,
            q: clamp_finite(self.q, spec::Q.0, spec::Q.1, spec::Q_DEFAULT),
            attack_ms: clamp_finite(
                self.attack_ms,
                spec::ATTACK_MS.0,
                spec::ATTACK_MS.1,
                spec::ATTACK_MS_DEFAULT,
            ),
            release_ms: clamp_finite(
                self.release_ms,
                spec::RELEASE_MS.0,
                spec::RELEASE_MS.1,
                spec::RELEASE_MS_DEFAULT,
            ),
        }
    }

    /// 是否生效（`range_db > 0` 或 `listen` 开启）。
    #[must_use]
    pub fn is_active(self) -> bool {
        let s = self.sanitised();
        s.listen || (s.range_db > 0.0 && s.ratio > 1.0)
    }
}

impl Default for DeEsserParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Clone, Copy, Debug)]
struct Bq {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
}

impl Bq {
    const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }

    fn bandpass(&mut self, sr: f32, freq: f32, q: f32) {
        let w0 = core::f32::consts::TAU * (freq / sr).clamp(0.001, 0.45);
        let alpha = libm::sinf(w0) / (2.0 * q.max(0.3));
        let cos_w0 = libm::cosf(w0);
        let a0 = 1.0 + alpha;
        self.b0 = alpha / a0;
        self.b1 = 0.0;
        self.b2 = -alpha / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    #[inline(always)]
    fn tick_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        let yl = self.b0 * l + self.z1_l;
        self.z1_l = flush_denormal(self.b1 * l - self.a1 * yl + self.z2_l);
        self.z2_l = flush_denormal(self.b2 * l - self.a2 * yl);

        let yr = self.b0 * r + self.z1_r;
        self.z1_r = flush_denormal(self.b1 * r - self.a1 * yr + self.z2_r);
        self.z2_r = flush_denormal(self.b2 * r - self.a2 * yr);
        (yl, yr)
    }
}

/// 专属齿音消除器运行态（零堆分配）。
#[derive(Clone, Copy, Debug)]
pub struct DeEsser {
    sample_rate: f32,
    params: DeEsserParams,
    det_bp: Bq,
    split_bp: Bq,
    last_freq_bits: u32,
    last_q_bits: u32,
    last_attack_bits: u32,
    last_release_bits: u32,
    env: f32,
    gain_smooth: f32,
    max_reduction_db: f32,
    /// 逐帧线性增益和与计入帧数（平均衰减读数，T-FIX-2020453）。
    gain_sum: f64,
    meter_frames: u64,
    atk: f32,
    rel: f32,
    g_coeff: f32,
    slope: f32,
    thresh_lin: f32,
    min_gain: f32,
    range_ceiling_lin: f32,
}

impl DeEsser {
    /// 构造默认旁通的 De-Esser。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let sr = sanitise_sr(sample_rate);
        let mut s = Self {
            sample_rate: sr,
            params: DeEsserParams::DEFAULT,
            det_bp: Bq::identity(),
            split_bp: Bq::identity(),
            last_freq_bits: 0,
            last_q_bits: 0,
            last_attack_bits: spec::ATTACK_MS_DEFAULT.to_bits(),
            last_release_bits: spec::RELEASE_MS_DEFAULT.to_bits(),
            env: 0.0,
            gain_smooth: 1.0,
            max_reduction_db: 0.0,
            gain_sum: 0.0,
            meter_frames: 0,
            atk: libm::expf(-1.0 / ((spec::ATTACK_MS_DEFAULT * 0.001) * sr).max(1.0)),
            rel: libm::expf(-1.0 / ((spec::RELEASE_MS_DEFAULT * 0.001) * sr).max(1.0)),
            g_coeff: libm::expf(-1.0 / (0.002 * sr).max(1.0)),
            slope: 0.0,
            thresh_lin: 1.0,
            min_gain: 1.0,
            range_ceiling_lin: f32::INFINITY,
        };
        s.update_gain_curve();
        s.update_filters();
        s
    }

    /// 设置采样率（零分配）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sanitise_sr(sample_rate);
        if sr.to_bits() != self.sample_rate.to_bits() {
            self.sample_rate = sr;
            let p = self.params;
            self.atk = libm::expf(-1.0 / ((p.attack_ms * 0.001) * sr).max(1.0));
            self.rel = libm::expf(-1.0 / ((p.release_ms * 0.001) * sr).max(1.0));
            self.last_attack_bits = p.attack_ms.to_bits();
            self.last_release_bits = p.release_ms.to_bits();
            self.g_coeff = libm::expf(-1.0 / (0.002 * sr).max(1.0));
            self.last_freq_bits = 0;
            self.last_q_bits = 0;
            self.update_filters();
        }
    }

    /// 更新参数（零分配）。
    pub fn set_params(&mut self, params: DeEsserParams) {
        self.params = params.sanitised();
        self.update_gain_curve();
        self.update_filters();
        self.update_ballistics();
    }

    fn update_ballistics(&mut self) {
        let sr = self.sample_rate;
        let atk_bits = self.params.attack_ms.to_bits();
        if atk_bits != self.last_attack_bits {
            self.last_attack_bits = atk_bits;
            self.atk = libm::expf(-1.0 / ((self.params.attack_ms * 0.001) * sr).max(1.0));
        }
        let rel_bits = self.params.release_ms.to_bits();
        if rel_bits != self.last_release_bits {
            self.last_release_bits = rel_bits;
            self.rel = libm::expf(-1.0 / ((self.params.release_ms * 0.001) * sr).max(1.0));
        }
    }

    fn update_gain_curve(&mut self) {
        self.slope = 1.0 - 1.0 / self.params.ratio.max(1.0);
        self.thresh_lin = libm::powf(10.0, self.params.threshold_db / 20.0);
        self.min_gain = libm::powf(10.0, -self.params.range_db / 20.0);
        self.range_ceiling_lin = if self.slope > 0.0 {
            self.thresh_lin * libm::powf(10.0, self.params.range_db / (20.0 * self.slope))
        } else {
            f32::INFINITY
        };
    }

    /// 读取当前参数。
    #[must_use]
    pub const fn params(&self) -> DeEsserParams {
        self.params
    }

    /// 当前齿音增益衰减量（dB，`<= 0.0`），供仪表与测试观测。
    #[must_use]
    pub fn gain_reduction_db(&self) -> f32 {
        if !self.params.is_active() || self.gain_smooth >= 0.9999 {
            return 0.0;
        }
        (20.0 * libm::log10f(self.gain_smooth.clamp(1.0e-6, 1.0))).min(0.0)
    }

    /// 全程最大齿音衰减量（dB，非负数 `>= 0.0`，与其他动态处理器统一符号口径）[P1-7]。
    #[must_use]
    pub const fn max_reduction_db(&self) -> f32 {
        self.max_reduction_db
    }

    /// 平均齿音衰减量（dB，非负数）：逐帧线性增益均值换算 dB；
    /// 未计入帧时 `None`。
    #[must_use]
    pub fn mean_reduction_db(&self) -> Option<f32> {
        if self.meter_frames == 0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation)]
        let mean_gain = (self.gain_sum / self.meter_frames as f64) as f32;
        Some((-20.0 * libm::log10f(mean_gain.clamp(1.0e-6, 1.0))).max(0.0))
    }

    /// 清空滤波与包络状态。
    pub fn reset(&mut self) {
        self.det_bp.reset();
        self.split_bp.reset();
        self.env = 0.0;
        self.gain_smooth = 1.0;
        self.max_reduction_db = 0.0;
        self.gain_sum = 0.0;
        self.meter_frames = 0;
    }

    fn update_filters(&mut self) {
        let freq_bits = self.params.freq_hz.to_bits();
        let q_bits = self.params.q.to_bits();
        if freq_bits != self.last_freq_bits || q_bits != self.last_q_bits {
            let det_q = (self.params.q * 1.55).clamp(0.7, 10.0);
            self.det_bp
                .bandpass(self.sample_rate, self.params.freq_hz, det_q);
            self.split_bp
                .bandpass(self.sample_rate, self.params.freq_hz, self.params.q);
            self.last_freq_bits = freq_bits;
            self.last_q_bits = q_bits;
        }
    }

    /// 原地处理立体声块。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        if !self.params.is_active() {
            return;
        }
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        if self.params.listen {
            for (l_slot, r_slot) in left[..frames].iter_mut().zip(&mut right[..frames]) {
                let l = if l_slot.is_finite() { *l_slot } else { 0.0 };
                let r = if r_slot.is_finite() { *r_slot } else { 0.0 };
                let (dl, dr) = self.det_bp.tick_stereo(l, r);
                *l_slot = dl;
                *r_slot = dr;
            }
            return;
        }
        let atk = self.atk; // 1.5 ms 快速抓齿音
        let rel = self.rel; // 45 ms 自然恢复
        let thresh_lin = self.thresh_lin;
        let min_gain = self.min_gain;
        let range_ceiling_lin = self.range_ceiling_lin;
        let slope = self.slope;
        let split = self.params.split_band;

        let mut env = self.env;
        let mut g_smooth = self.gain_smooth;
        let mut min_g_smooth = 1.0_f32;
        let mut gain_sum = self.gain_sum;
        let mut meter_frames = self.meter_frames;
        let g_coeff = self.g_coeff;

        for (l_slot, r_slot) in left[..frames].iter_mut().zip(&mut right[..frames]) {
            let l = if l_slot.is_finite() { *l_slot } else { 0.0 };
            let r = if r_slot.is_finite() { *r_slot } else { 0.0 };
            let (dl, dr) = self.det_bp.tick_stereo(l, r);
            let level = dl.abs().max(dr.abs());
            let c = if level > env { atk } else { rel };
            env = flush_denormal(c * env + (1.0 - c) * level);

            let target_gain = if env > thresh_lin && slope > 0.0 {
                if env >= range_ceiling_lin {
                    min_gain
                } else {
                    libm::exp2f(slope * libm::log2f(thresh_lin / env)).max(min_gain)
                }
            } else {
                1.0
            };
            g_smooth = g_coeff * g_smooth + (1.0 - g_coeff) * target_gain;
            if g_smooth < min_g_smooth {
                min_g_smooth = g_smooth;
            }
            gain_sum += f64::from(g_smooth.clamp(0.0, 1.0));
            meter_frames = meter_frames.saturating_add(1);

            if split {
                let (sl, sr_s) = self.split_bp.tick_stereo(l, r);
                let cut = 1.0 - g_smooth;
                *l_slot = l - sl * cut;
                *r_slot = r - sr_s * cut;
            } else {
                *l_slot = l * g_smooth;
                *r_slot = r * g_smooth;
            }
        }
        self.env = env;
        self.gain_smooth = g_smooth;
        self.gain_sum = gain_sum;
        self.meter_frames = meter_frames;
        if min_g_smooth < 0.9999 {
            let gr_db = (-20.0 * libm::log10f(min_g_smooth.clamp(1.0e-6, 1.0))).max(0.0);
            if gr_db > self.max_reduction_db {
                self.max_reduction_db = gr_db;
            }
        }
    }

    /// 原地处理单声道块。
    pub fn process_mono(&mut self, mono: &mut [f32]) {
        if !self.params.is_active() {
            return;
        }
        let mut scratch = [0.0f32; 256];
        let mut off = 0;
        while off < mono.len() {
            let n = scratch.len().min(mono.len() - off);
            scratch[..n].copy_from_slice(&mono[off..off + n]);
            self.process_stereo(&mut mono[off..off + n], &mut scratch[..n]);
            off += n;
        }
    }
}

#[inline]
fn clamp_finite(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback
    }
}

#[inline]
fn sanitise_sr(sr: f32) -> f32 {
    if sr.is_finite() && sr >= 8000.0 {
        sr.min(384_000.0)
    } else {
        crate::DEFAULT_SAMPLE_RATE_F32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_band_deesser_tames_sibilance_while_preserving_vocal_body() {
        let sr = 48_000.0_f32;
        let mut ds = DeEsser::new(sr);
        ds.set_params(DeEsserParams {
            freq_hz: 6500.0,
            threshold_db: -24.0,
            range_db: 12.0,
            ratio: 8.0,
            split_band: true,
            listen: false,
            ..DeEsserParams::DEFAULT
        });

        let n = 4096;
        // 6.5 kHz 齿音测试信号应被显著压低
        let sib: Vec<f32> = (0..n)
            .map(|i| 0.5 * libm::sinf(core::f32::consts::TAU * 6500.0 * i as f32 / sr))
            .collect();
        let mut sl = sib.clone();
        let mut sr_buf = sib.clone();
        ds.process_stereo(&mut sl, &mut sr_buf);
        let rms_sib_in =
            (sib[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        let rms_sib_out =
            (sl[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        assert!(
            rms_sib_out < rms_sib_in * 0.5,
            "6.5 kHz 齿音必须被有效压低: in={rms_sib_in}, out={rms_sib_out}"
        );

        // 400 Hz 人声基频在分频模式下应几乎无损通过
        ds.reset();
        let body: Vec<f32> = (0..n)
            .map(|i| 0.5 * libm::sinf(core::f32::consts::TAU * 400.0 * i as f32 / sr))
            .collect();
        let mut bl = body.clone();
        let mut br = body.clone();
        ds.process_stereo(&mut bl, &mut br);
        let rms_body_in =
            (body[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        let rms_body_out =
            (bl[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        assert!(
            (rms_body_out - rms_body_in).abs() < 0.02,
            "400 Hz 基频不应被分频 De-Esser 误伤: in={rms_body_in}, out={rms_body_out}"
        );
    }

    #[test]
    fn linear_gain_curve_matches_db_reference_across_regimes() {
        let mut ds = DeEsser::new(48_000.0);
        let params = DeEsserParams {
            threshold_db: -24.0,
            range_db: 12.0,
            ratio: 6.0,
            ..DeEsserParams::DEFAULT
        };
        ds.set_params(params);
        for &env in &[1e-6_f32, 0.01, 0.06, 0.064, 0.12, 0.25, 0.5, 1.0, 2.0] {
            let db = 20.0 * libm::log10f(env);
            let over = (db - params.threshold_db).max(0.0);
            let gr_db = (over * ds.slope).min(params.range_db);
            let expected = if gr_db > 0.0 {
                libm::powf(10.0, -gr_db / 20.0)
            } else {
                1.0
            };
            let actual = if env > ds.thresh_lin && ds.slope > 0.0 {
                if env >= ds.range_ceiling_lin {
                    ds.min_gain
                } else {
                    libm::powf(ds.thresh_lin / env, ds.slope).max(ds.min_gain)
                }
            } else {
                1.0
            };
            assert!(
                (actual - expected).abs() < 1e-5,
                "env={env}: actual={actual}, expected={expected}"
            );
        }
    }
    #[test]
    fn attack_and_release_ms_change_envelope_timing_and_clamp() {
        let sr = 48_000.0_f32;
        let mk = |attack_ms: f32, release_ms: f32| {
            let mut ds = DeEsser::new(sr);
            ds.set_params(DeEsserParams {
                threshold_db: -30.0,
                range_db: 12.0,
                ratio: 6.0,
                attack_ms,
                release_ms,
                ..DeEsserParams::DEFAULT
            });
            ds
        };
        let mut fast = mk(0.1, 20.0);
        let mut slow = mk(40.0, 20.0);
        assert!(
            fast.atk < slow.atk,
            "faster attack must yield smaller smoothing coeff"
        );
        let burst: Vec<f32> = (0..480)
            .map(|i| 0.08 * libm::sinf(core::f32::consts::TAU * 7500.0 * i as f32 / sr))
            .collect();
        let mut fl = burst.clone();
        let mut fr = burst.clone();
        let mut sl = burst;
        let mut sr_b = fr.clone();
        fast.process_stereo(&mut fl, &mut fr);
        slow.process_stereo(&mut sl, &mut sr_b);
        assert!(
            fast.gain_reduction_db() < slow.gain_reduction_db(),
            "fast attack should detect and reduce more"
        );
        let clamped = DeEsserParams {
            attack_ms: -1.0,
            release_ms: 1000.0,
            ..DeEsserParams::DEFAULT
        }
        .sanitised();
        assert_eq!(clamped.attack_ms, spec::ATTACK_MS.0);
        assert_eq!(clamped.release_ms, spec::RELEASE_MS.1);
    }
}
