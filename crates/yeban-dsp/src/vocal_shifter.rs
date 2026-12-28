//! 实时插入式共振峰移调 / 人声质地塑形器（Formant-Preserving Pitch & Formant Insert，Little AlterBoy 风格）。
//!
//! 专为实时插入链设计（构造期一次性预分配、音频回调零堆分配、纯 `libm` 确定性）：
//! - **整八度无毛刺实时移调**（`pitch_st`: `-12.0..=+12.0` 半音，`detune_cents`: `-50.0..=+50.0` 音分）：
//!   4 抽头等功率 Hann 窗 + 4 点 Hermite 三次插值延迟线移调器，支持下八度暗嗓或上八度空灵气声铺底；
//! - **独立共振峰塑形与保共振峰补偿**（`formant_st`: `-12.0..=+12.0` 半音，`formant_link` 开关）：
//!   12 段对数分布 SVF 滤波器组实时提取原声与移调后信号的频谱包络，按目标共振峰偏移率对频谱包络进行重映射与平滑补偿；
//! - **电子管微饱和驱动**（`drive`: `0.0..=1.0`）+ **干湿混合**（`mix`: `0.0..=1.0`）+ **输出微调**（`output_db`）。

#![forbid(unsafe_code)]

use crate::math::{db_to_gain, flush_denormal, hermite4, semitone_ratio};

/// 最小/最大半音移调范围。
pub const MIN_PITCH_ST: f32 = -12.0;
/// 最大半音移调范围。
pub const MAX_PITCH_ST: f32 = 12.0;
/// 最小/最大微调音分范围。
pub const MIN_DETUNE_CENTS: f32 = -50.0;
/// 最大微调音分范围。
pub const MAX_DETUNE_CENTS: f32 = 50.0;
/// 最小/最大共振峰偏移范围（半音）。
pub const MIN_FORMANT_ST: f32 = -12.0;
/// 最大共振峰偏移范围（半音）。
pub const MAX_FORMANT_ST: f32 = 12.0;
/// 最小输出微调（dB）。
pub const MIN_OUTPUT_DB: f32 = -12.0;
/// 最大输出微调（dB）。
pub const MAX_OUTPUT_DB: f32 = 12.0;

/// 实时共振峰包络分析的频段数（120 Hz – 7200 Hz 对数分布，覆盖胸声与 F1/F2/F3 共振峰）。
const FORMANT_BANDS: usize = 12;
/// 12 段共振峰中心频率（Hz，公比约 1.45 ≈ 半个八度，覆盖人声主要共振峰域）。
const BAND_FREQS_HZ: [f32; FORMANT_BANDS] = [
    125.0, 185.0, 270.0, 395.0, 580.0, 850.0, 1250.0, 1830.0, 2680.0, 3920.0, 5350.0, 7200.0,
];
/// 相邻频段的半音间距（`12 * log2(7200/125) / 11 ≈ 6.38` 半音）。
const BAND_STEP_SEMITONES: f32 = 6.38;

/// 实时共振峰移调器参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VocalShifterParams {
    /// 音高偏移（半音，`-12.0..=+12.0`，默认 `0.0`）。
    pub pitch_st: f32,
    /// 精细音高微调（音分，`-50.0..=+50.0`，默认 `0.0`）。
    pub detune_cents: f32,
    /// 共振峰偏移（半音，`-12.0..=+12.0`，默认 `0.0`）。负值更暗沉厚实，正值更空灵轻盈。
    pub formant_st: f32,
    /// 共振峰联动开关：`0.0` = 独立/自动保共振峰（Little AlterBoy 默认），`1.0` = 随音高联动后再叠加 `formant_st`。
    pub formant_link: f32,
    /// 模拟电子管驱动（`0.0..=1.0`，默认 `0.0`）。
    pub drive: f32,
    /// 输出电平微调（dB，`-12.0..=12.0`，默认 `0.0`）。
    pub output_db: f32,
    /// 干湿混合比（`0.0..=1.0`，默认 `1.0`）。
    pub mix: f32,
    /// 输出硬上限（dBFS，`-24.0..=0.0`，默认 `0.0`）：干湿相加后按 ±ceiling 钳制，防止移调/共振峰推爆。
    pub ceiling_db: f32,
}

impl VocalShifterParams {
    /// 出厂默认参数：0 半音直通、保共振峰模式、无驱动、100% 湿声。
    pub const DEFAULT: Self = Self {
        pitch_st: 0.0,
        detune_cents: 0.0,
        formant_st: 0.0,
        formant_link: 0.0,
        drive: 0.0,
        output_db: 0.0,
        mix: 1.0,
        ceiling_db: 0.0,
    };

    /// 钳制所有字段到合法区间并过滤 NaN/Inf。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let clamp_or = |v: f32, lo: f32, hi: f32, def: f32| -> f32 {
            if v.is_finite() { v.clamp(lo, hi) } else { def }
        };
        let link = if self.formant_link.is_finite() && self.formant_link >= 0.5 {
            1.0
        } else {
            0.0
        };
        Self {
            pitch_st: clamp_or(
                self.pitch_st,
                MIN_PITCH_ST,
                MAX_PITCH_ST,
                Self::DEFAULT.pitch_st,
            ),
            detune_cents: clamp_or(
                self.detune_cents,
                MIN_DETUNE_CENTS,
                MAX_DETUNE_CENTS,
                Self::DEFAULT.detune_cents,
            ),
            formant_st: clamp_or(
                self.formant_st,
                MIN_FORMANT_ST,
                MAX_FORMANT_ST,
                Self::DEFAULT.formant_st,
            ),
            formant_link: link,
            drive: clamp_or(self.drive, 0.0, 1.0, Self::DEFAULT.drive),
            output_db: clamp_or(
                self.output_db,
                MIN_OUTPUT_DB,
                MAX_OUTPUT_DB,
                Self::DEFAULT.output_db,
            ),
            mix: clamp_or(self.mix, 0.0, 1.0, Self::DEFAULT.mix),
            ceiling_db: clamp_or(self.ceiling_db, -24.0, 0.0, Self::DEFAULT.ceiling_db),
        }
    }
    /// 参数是否处于激活态（`mix > 0`）。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.mix > 1e-4
    }

    /// 按给定采样率推导实时移调颗粒窗引入的群延迟（帧数），供 PDC 对齐上报。
    /// 当未激活或音高偏移量为 0（仅做零延迟共振峰/驱动）时返回 `0`。
    #[must_use]
    pub fn latency_frames(self, sample_rate: u32) -> u32 {
        let p = self.sanitised();
        if !p.is_active() {
            return 0;
        }
        let total_pitch_st = p.pitch_st + p.detune_cents * 0.01;
        if total_pitch_st.abs() <= 1e-4 {
            return 0;
        }
        let sr = if sample_rate >= 8_000 {
            sample_rate as f32
        } else {
            crate::DEFAULT_SAMPLE_RATE_F32
        };
        let grain_frames = (sr * 0.032).clamp(256.0, 8192.0);
        libm::roundf(2.0 + 0.5 * grain_frames).max(0.0) as u32
    }
}

impl Default for VocalShifterParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 轻量二阶 TPT SVF 带通滤波器（零分配、音频热路径内联）。
#[derive(Clone, Copy, Debug, Default)]
struct BandSvf {
    g: f32,
    k: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    ic1eq: f32,
    ic2eq: f32,
}

impl BandSvf {
    fn new(freq_hz: f32, q: f32, sample_rate: f32) -> Self {
        let mut s = Self::default();
        s.set_freq_q(freq_hz, q, sample_rate);
        s
    }

    fn set_freq_q(&mut self, freq_hz: f32, q: f32, sample_rate: f32) {
        let clamped_f = freq_hz.clamp(20.0, sample_rate * 0.44);
        let g = libm::tanf(core::f32::consts::PI * clamped_f / sample_rate);
        let k = 1.0 / q.max(0.5);
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        self.g = g;
        self.k = k;
        self.a1 = a1;
        self.a2 = a2;
        self.a3 = a3;
    }

    fn reset(&mut self) {
        self.ic1eq = 0.0;
        self.ic2eq = 0.0;
    }

    #[inline]
    fn process_bandpass(&mut self, x: f32) -> f32 {
        let v3 = x - self.ic2eq;
        let v1 = self.a1 * self.ic1eq + self.a2 * v3;
        let v2 = self.ic2eq + self.a2 * self.ic1eq + self.a3 * v3;
        self.ic1eq = flush_denormal(2.0 * v1 - self.ic1eq);
        self.ic2eq = flush_denormal(2.0 * v2 - self.ic2eq);
        // 归一化带通增益（在中心频率处增益为 1.0）
        self.k * v1
    }
}

/// 4 点 Hermite 三次插值同步读取立体声环形缓冲（共享抽头下标，无逐样本取模）。
#[inline]
fn read_hermite_stereo(
    ring_l: &[f32],
    ring_r: &[f32],
    write_pos: usize,
    delay_samples: f32,
) -> (f32, f32) {
    let len = ring_l.len();
    let d_int = libm::floorf(delay_samples) as usize;
    let frac = delay_samples - d_int as f32;

    let (i0, i1, i2, i3) = if d_int >= 1 && d_int + 2 < len {
        let i1 = if write_pos >= d_int {
            write_pos - d_int
        } else {
            write_pos + len - d_int
        };
        let i0 = if i1 + 1 == len { 0 } else { i1 + 1 };
        let i2 = if i1 == 0 { len - 1 } else { i1 - 1 };
        let i3 = if i2 == 0 { len - 1 } else { i2 - 1 };
        (i0, i1, i2, i3)
    } else {
        let idx = |offset: usize| -> usize { (write_pos + len * 2 - offset) % len };
        (
            idx(d_int.saturating_sub(1)),
            idx(d_int),
            idx(d_int + 1),
            idx(d_int + 2),
        )
    };

    (
        hermite4(ring_l[i0], ring_l[i1], ring_l[i2], ring_l[i3], frac),
        hermite4(ring_r[i0], ring_r[i1], ring_r[i2], ring_r[i3], frac),
    )
}

/// 实时共振峰移调与人声质地塑形处理器（零分配实时安全）。
#[derive(Clone, Debug)]
pub struct VocalShifter {
    params: VocalShifterParams,
    /// 4 抽头粒化移调延迟线（左/右声道，约 60 ms 环形缓冲）。
    ring_l: Vec<f32>,
    ring_r: Vec<f32>,
    write_pos: usize,
    grain_frames: f32,
    phase: f32,
    phase_inc: f32,
    /// 共振峰分析/重塑滤波器组（干声分析单声道 + 湿声重塑左/右双声道）。
    dry_bands: [BandSvf; FORMANT_BANDS],
    wet_bands_l: [BandSvf; FORMANT_BANDS],
    wet_bands_r: [BandSvf; FORMANT_BANDS],
    /// 各频段包络跟踪器与平滑增益。
    dry_env: [f32; FORMANT_BANDS],
    wet_env: [f32; FORMANT_BANDS],
    band_gain: [f32; FORMANT_BANDS],
    env_alpha: f32,
    gain_alpha: f32,
    /// 高频空气直通一阶高通（> 6.5 kHz，保证齿音/气声通透不闷）。
    air_hpf_alpha: f32,
    air_prev_in_l: f32,
    air_prev_out_l: f32,
    air_prev_in_r: f32,
    air_prev_out_r: f32,
    /// 电子管非对称驱动后一阶 15 Hz DC 阻断滤波器，消除交流信号经偏置 tanh 产生的直流偏移。
    dc_hpf_alpha: f32,
    dc_prev_in_l: f32,
    dc_prev_out_l: f32,
    dc_prev_in_r: f32,
    dc_prev_out_r: f32,
    output_gain: f32,
    ceiling_gain: f32,
    drive_active: bool,
    drive_pre: f32,
    drive_bias: f32,
    drive_bias_tanh: f32,
    drive_inv_comp: f32,
    need_pitch: bool,
    need_formant: bool,
    air_gain: f32,
    formant_map: [(usize, usize, f32); FORMANT_BANDS],
}

impl VocalShifter {
    /// 构造并预分配延迟线与 12 段共振峰滤波器组。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let sr = if sample_rate.is_finite() && sample_rate >= 8_000.0 {
            sample_rate
        } else {
            crate::DEFAULT_SAMPLE_RATE_F32
        };
        // 32 ms 颗粒窗（4 抽头等功率 Hann 窗，有效延迟约 16 ms），缓冲 64 ms 余量充足
        let grain_frames = (sr * 0.032).clamp(256.0, 8192.0);
        let ring_len = (libm::ceilf(grain_frames * 2.2) as usize).max(512) + 8;

        let make_bank = || -> [BandSvf; FORMANT_BANDS] {
            let mut bank = [BandSvf::default(); FORMANT_BANDS];
            for (i, &f) in BAND_FREQS_HZ.iter().enumerate() {
                // Q = 2.2 使相邻对数频段在 -3 dB 处平滑交叠，总和响应平坦
                bank[i] = BandSvf::new(f, 2.2, sr);
            }
            bank
        };

        let dt = 1.0 / sr;
        let rc_air = 1.0 / (2.0 * core::f32::consts::PI * 6_500.0);
        let air_hpf_alpha = rc_air / (rc_air + dt);
        let rc_dc = 1.0 / (2.0 * core::f32::consts::PI * 15.0);
        let dc_hpf_alpha = rc_dc / (rc_dc + dt);
        let env_alpha = 1.0 - libm::expf(-1.0 / (0.008 * sr));
        let gain_alpha = 1.0 - libm::expf(-1.0 / (0.006 * sr));

        let mut s = Self {
            params: VocalShifterParams::DEFAULT,
            ring_l: vec![0.0; ring_len],
            ring_r: vec![0.0; ring_len],
            write_pos: 0,
            grain_frames,
            phase: 0.0,
            phase_inc: 0.0,
            dry_bands: make_bank(),
            wet_bands_l: make_bank(),
            wet_bands_r: make_bank(),
            dry_env: [1e-5; FORMANT_BANDS],
            wet_env: [1e-5; FORMANT_BANDS],
            band_gain: [1.0; FORMANT_BANDS],
            env_alpha,
            gain_alpha,
            air_hpf_alpha,
            air_prev_in_l: 0.0,
            air_prev_out_l: 0.0,
            air_prev_in_r: 0.0,
            air_prev_out_r: 0.0,
            dc_hpf_alpha,
            dc_prev_in_l: 0.0,
            dc_prev_out_l: 0.0,
            dc_prev_in_r: 0.0,
            dc_prev_out_r: 0.0,
            output_gain: 1.0,
            ceiling_gain: 1.0,
            drive_active: false,
            drive_pre: 1.0,
            drive_bias: 0.0,
            drive_bias_tanh: 0.0,
            drive_inv_comp: 1.0,
            need_pitch: false,
            need_formant: false,
            air_gain: 0.45,
            formant_map: [(0, 0, 0.0); FORMANT_BANDS],
        };
        s.set_params(VocalShifterParams::DEFAULT);
        s
    }

    /// 更新采样率（零堆分配，适用于实时池复用）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = if sample_rate.is_finite() && sample_rate >= 8_000.0 {
            sample_rate
        } else {
            crate::DEFAULT_SAMPLE_RATE_F32
        };
        let max_grain = ((self.ring_l.len().saturating_sub(8)) as f32 / 2.2).max(256.0);
        self.grain_frames = (sr * 0.032).clamp(256.0, max_grain);
        for (i, &f) in BAND_FREQS_HZ.iter().enumerate() {
            self.dry_bands[i].set_freq_q(f, 2.2, sr);
            self.wet_bands_l[i].set_freq_q(f, 2.2, sr);
            self.wet_bands_r[i].set_freq_q(f, 2.2, sr);
        }
        let dt = 1.0 / sr;
        let rc_air = 1.0 / (2.0 * core::f32::consts::PI * 6_500.0);
        self.air_hpf_alpha = rc_air / (rc_air + dt);
        let rc_dc = 1.0 / (2.0 * core::f32::consts::PI * 15.0);
        self.dc_hpf_alpha = rc_dc / (rc_dc + dt);
        self.env_alpha = 1.0 - libm::expf(-1.0 / (0.008 * sr));
        self.gain_alpha = 1.0 - libm::expf(-1.0 / (0.006 * sr));
        self.set_params(self.params);
    }

    /// 更新参数（零分配，可安全在音频线程调用）。
    pub fn set_params(&mut self, params: VocalShifterParams) {
        let p = params.sanitised();
        self.params = p;
        let total_st = p.pitch_st + p.detune_cents * 0.01;
        let pitch_ratio = semitone_ratio(total_st);
        // 延迟指针相对写指针的推进速度：(1 - pitch_ratio) / grain_frames
        self.phase_inc = (1.0 - pitch_ratio) / self.grain_frames;
        self.output_gain = db_to_gain(p.output_db);
        self.ceiling_gain = db_to_gain(p.ceiling_db);
        self.drive_active = p.drive > 1e-4;
        if !self.drive_active {
            self.dc_prev_in_l = 0.0;
            self.dc_prev_out_l = 0.0;
            self.dc_prev_in_r = 0.0;
            self.dc_prev_out_r = 0.0;
        }
        self.drive_pre = 1.0 + p.drive * 4.5;
        self.drive_bias = p.drive * 0.08;
        self.drive_bias_tanh = if self.drive_active {
            crate::math::fast_tanh_pade76(self.drive_bias)
        } else {
            0.0
        };
        self.drive_inv_comp = 1.0 / (1.0 + p.drive * 1.45);
        self.need_pitch = total_st.abs() > 1e-4;
        let target_formant_shift_st = if p.formant_link >= 0.5 {
            total_st + p.formant_st
        } else {
            p.formant_st
        };
        let net_formant_correction_st = target_formant_shift_st - total_st;
        self.need_formant = net_formant_correction_st.abs() > 0.05 || p.formant_st.abs() > 0.05;
        self.air_gain = (0.45 * db_to_gain(target_formant_shift_st * 0.5)).clamp(0.12, 1.2);
        let shift_bins = target_formant_shift_st / BAND_STEP_SEMITONES;
        for (i, slot) in self.formant_map.iter_mut().enumerate() {
            let src_pos = (i as f32 - shift_bins).clamp(0.0, (FORMANT_BANDS - 1) as f32);
            let lo = libm::floorf(src_pos) as usize;
            let hi = (lo + 1).min(FORMANT_BANDS - 1);
            let frac = src_pos - lo as f32;
            *slot = (lo, hi, frac);
        }
    }

    /// 当前参数副本。
    #[must_use]
    pub const fn params(&self) -> VocalShifterParams {
        self.params
    }

    /// 当前颗粒窗移调引入的有效群延迟（帧数），与 [`VocalShifterParams::latency_frames`] 同源。
    #[must_use]
    pub fn latency_frames(&self) -> usize {
        if !self.params.is_active() {
            return 0;
        }
        let total_pitch_st = self.params.pitch_st + self.params.detune_cents * 0.01;
        if total_pitch_st.abs() <= 1e-4 {
            return 0;
        }
        libm::roundf(2.0 + 0.5 * self.grain_frames).max(0.0) as usize
    }

    /// 清空延迟线与滤波器状态。
    pub fn reset(&mut self) {
        self.ring_l.fill(0.0);
        self.ring_r.fill(0.0);
        self.write_pos = 0;
        self.phase = 0.0;
        for i in 0..FORMANT_BANDS {
            self.dry_bands[i].reset();
            self.wet_bands_l[i].reset();
            self.wet_bands_r[i].reset();
            self.dry_env[i] = 1e-5;
            self.wet_env[i] = 1e-5;
            self.band_gain[i] = 1.0;
        }
        self.air_prev_in_l = 0.0;
        self.air_prev_out_l = 0.0;
        self.air_prev_in_r = 0.0;
        self.air_prev_out_r = 0.0;
        self.dc_prev_in_l = 0.0;
        self.dc_prev_out_l = 0.0;
        self.dc_prev_in_r = 0.0;
        self.dc_prev_out_r = 0.0;
    }

    /// 电子管非对称微饱和（Little AlterBoy Drive 风格，带自动电平补偿与 15 Hz DC 阻断）。
    #[inline]
    fn apply_tube_drive_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        if !self.drive_active {
            return (l, r);
        }
        let sl = (crate::math::fast_tanh_pade76(l * self.drive_pre + self.drive_bias)
            - self.drive_bias_tanh)
            * self.drive_inv_comp;
        let sr = (crate::math::fast_tanh_pade76(r * self.drive_pre + self.drive_bias)
            - self.drive_bias_tanh)
            * self.drive_inv_comp;
        let out_l =
            flush_denormal(self.dc_hpf_alpha * (self.dc_prev_out_l + sl - self.dc_prev_in_l));
        self.dc_prev_in_l = sl;
        self.dc_prev_out_l = out_l;
        let out_r =
            flush_denormal(self.dc_hpf_alpha * (self.dc_prev_out_r + sr - self.dc_prev_in_r));
        self.dc_prev_in_r = sr;
        self.dc_prev_out_r = out_r;
        (out_l, out_r)
    }

    /// 处理单帧立体声采样（零分配；调用方传入预计算 `cos(2π * phase)`）。
    #[inline]
    fn process_stereo_with_cos(&mut self, left: f32, right: f32, cos_ph0: f32) -> (f32, f32) {
        let in_l = if left.is_finite() { left } else { 0.0 };
        let in_r = if right.is_finite() { right } else { 0.0 };

        // 写入环形缓冲
        self.ring_l[self.write_pos] = in_l;
        self.ring_r[self.write_pos] = in_r;

        // 1. 双抽头严格互补 Hann 窗移调（相位差 0.5，w0 + w1 ≡ 1.0，避免多抽头梳状抵消）
        let (pit_l, pit_r) = if self.need_pitch {
            let ph0 = self.phase;
            let mut ph1 = self.phase + 0.5;
            if ph1 >= 1.0 {
                ph1 -= 1.0;
            }
            let w0 = 0.5 * (1.0 - cos_ph0);
            let w1 = 1.0 - w0;
            let d0 = 2.0 + ph0 * self.grain_frames;
            let d1 = 2.0 + ph1 * self.grain_frames;
            let (l0, r0) = read_hermite_stereo(&self.ring_l, &self.ring_r, self.write_pos, d0);
            let (l1, r1) = read_hermite_stereo(&self.ring_l, &self.ring_r, self.write_pos, d1);
            self.phase += self.phase_inc;
            if self.phase >= 1.0 || self.phase < 0.0 {
                self.phase -= libm::floorf(self.phase);
            }
            (w0 * l0 + w1 * l1, w0 * r0 + w1 * r1)
        } else {
            (in_l, in_r)
        };

        // 推进写指针
        self.write_pos += 1;
        if self.write_pos == self.ring_l.len() {
            self.write_pos = 0;
        }

        // 2. 共振峰保真 / 独立偏移重塑（参数相关映射与空气增益已在 set_params 预计算）
        let (shaped_l, shaped_r) = if self.need_formant {
            let dry_mono = 0.5 * (in_l + in_r);
            let mut wet_band_l = [0.0_f32; FORMANT_BANDS];
            let mut wet_band_r = [0.0_f32; FORMANT_BANDS];

            for i in 0..FORMANT_BANDS {
                let d_b = self.dry_bands[i].process_bandpass(dry_mono);
                let wl = self.wet_bands_l[i].process_bandpass(pit_l);
                let wr = self.wet_bands_r[i].process_bandpass(pit_r);
                wet_band_l[i] = wl;
                wet_band_r[i] = wr;

                let w_abs = 0.5 * (wl.abs() + wr.abs());
                self.dry_env[i] = flush_denormal(
                    self.dry_env[i] + self.env_alpha * (d_b.abs() - self.dry_env[i]),
                );
                self.wet_env[i] =
                    flush_denormal(self.wet_env[i] + self.env_alpha * (w_abs - self.wet_env[i]));
            }

            // 按目标共振峰偏移对干声包络做对数频率采样
            let mut recon_l = 0.0_f32;
            let mut recon_r = 0.0_f32;

            for i in 0..FORMANT_BANDS {
                let (lo, hi, frac) = self.formant_map[i];
                let target_env = self.dry_env[lo] * (1.0 - frac) + self.dry_env[hi] * frac;

                let desired_g = ((target_env + 1e-4) / (self.wet_env[i] + 1e-4)).clamp(0.15, 6.0);
                self.band_gain[i] = flush_denormal(
                    self.band_gain[i] + self.gain_alpha * (desired_g - self.band_gain[i]),
                );
                recon_l += wet_band_l[i] * self.band_gain[i];
                recon_r += wet_band_r[i] * self.band_gain[i];
            }

            // 叠加 >6.5 kHz 空气频段，保留气声与唇齿细节
            let air_l = self.air_hpf_alpha * (self.air_prev_out_l + pit_l - self.air_prev_in_l);
            self.air_prev_in_l = pit_l;
            self.air_prev_out_l = flush_denormal(air_l);
            let air_r = self.air_hpf_alpha * (self.air_prev_out_r + pit_r - self.air_prev_in_r);
            self.air_prev_in_r = pit_r;
            self.air_prev_out_r = flush_denormal(air_r);

            // 12 段叠加归一化 + 随共振峰偏移加权的空气层
            (
                recon_l * 0.65 + air_l * self.air_gain,
                recon_r * 0.65 + air_r * self.air_gain,
            )
        } else {
            (pit_l, pit_r)
        };

        // 3. 电子管驱动 + 输出增益 + 干湿混合（全干时免 tanhf）
        let mix = self.params.mix;
        if mix == 0.0 {
            return (in_l, in_r);
        }
        let wet_gain = self.output_gain * mix;
        let dry = 1.0 - mix;
        let ceiling = self.ceiling_gain;
        let (driven_l, driven_r) = self.apply_tube_drive_stereo(shaped_l, shaped_r);
        (
            (in_l * dry + driven_l * wet_gain).clamp(-ceiling, ceiling),
            (in_r * dry + driven_r * wet_gain).clamp(-ceiling, ceiling),
        )
    }

    /// 处理单帧立体声采样（零分配）。
    #[inline]
    pub fn process_stereo(&mut self, left: f32, right: f32) -> (f32, f32) {
        let cos_ph0 = if self.need_pitch {
            libm::cosf(core::f32::consts::TAU * self.phase)
        } else {
            1.0
        };
        self.process_stereo_with_cos(left, right, cos_ph0)
    }

    /// 就地处理立体声块（零分配；块内用 f64 正交旋转递推替代逐样本 `libm::cosf`）。
    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        if n == 0 {
            return;
        }
        if !self.need_pitch {
            for i in 0..n {
                let (l, r) = self.process_stereo_with_cos(left[i], right[i], 1.0);
                left[i] = l;
                right[i] = r;
            }
            return;
        }
        let tau = core::f64::consts::TAU;
        let (mut sin_p, mut cos_p) = libm::sincos(tau * f64::from(self.phase));
        let (sin_inc, cos_inc) = libm::sincos(tau * f64::from(self.phase_inc));
        for i in 0..n {
            let (l, r) = self.process_stereo_with_cos(left[i], right[i], cos_p as f32);
            left[i] = l;
            right[i] = r;
            let next_sin = sin_p * cos_inc + cos_p * sin_inc;
            let next_cos = cos_p * cos_inc - sin_p * sin_inc;
            sin_p = next_sin;
            cos_p = next_cos;
        }
    }

    /// 就地处理单声道块（零分配；块内用 f64 正交旋转递推替代逐样本 `libm::cosf`）。
    pub fn process_mono(&mut self, mono: &mut [f32]) {
        if mono.is_empty() {
            return;
        }
        if !self.need_pitch {
            for s in mono.iter_mut() {
                let (l, _) = self.process_stereo_with_cos(*s, *s, 1.0);
                *s = l;
            }
            return;
        }
        let tau = core::f64::consts::TAU;
        let (mut sin_p, mut cos_p) = libm::sincos(tau * f64::from(self.phase));
        let (sin_inc, cos_inc) = libm::sincos(tau * f64::from(self.phase_inc));
        for s in mono.iter_mut() {
            let (l, _) = self.process_stereo_with_cos(*s, *s, cos_p as f32);
            *s = l;
            let next_sin = sin_p * cos_inc + cos_p * sin_inc;
            let next_cos = cos_p * cos_inc - sin_p * sin_inc;
            sin_p = next_sin;
            cos_p = next_cos;
        }
    }
}


/// 音阶锁定实时修音/电音人声参数（Hard-Tune / Auto-Tune 满上，借鉴 HEMRecords《把 Auto-Tune 给满上》）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HardTuneParams {
    /// 12 音高类位掩码（bit 0 = C, bit 1 = C#, …, bit 11 = B；`0x0FFF` = 半音阶全开）。
    pub scale_mask: u16,
    /// 回正速度（毫秒，`0.0` = 瞬间台阶电音，`40.0..=80.0` = 自然流行修音）。
    pub retune_speed_ms: f32,
    /// 修正强度（`0.0..=1.0`，`1.0` = 100% 锁死音阶音）。
    pub amount: f32,
    /// 是否锁定共振峰（避免大幅拉音高时产生花栗鼠音色）。
    pub preserve_formant: bool,
}

impl HardTuneParams {
    /// Trap / Hyperpop 经典硬电音预设（0 ms 瞬时锁调）。
    #[must_use]
    pub const fn hard_tune_trap(scale_mask: u16) -> Self {
        Self {
            scale_mask: if scale_mask == 0 { 0x0FFF } else { scale_mask },
            retune_speed_ms: 0.0,
            amount: 1.0,
            preserve_formant: true,
        }
    }

    /// 流行人声自然修音预设（45 ms 平滑回正、80% 强度）。
    #[must_use]
    pub const fn natural_pop(scale_mask: u16) -> Self {
        Self {
            scale_mask: if scale_mask == 0 { 0x0FFF } else { scale_mask },
            retune_speed_ms: 45.0,
            amount: 0.80,
            preserve_formant: true,
        }
    }

    /// 现场/修音平滑过渡预设（85 ms 慢速回正、55% 修正强度、锁定共振峰；对应 HEMRecords《如何实现真唱与假唱的自然过渡》）。
    #[must_use]
    pub const fn live_comp_blend(scale_mask: u16) -> Self {
        Self {
            scale_mask: if scale_mask == 0 { 0x0FFF } else { scale_mask },
            retune_speed_ms: 85.0,
            amount: 0.55,
            preserve_formant: true,
        }
    }

    /// Hyperpop 极速电子共振峰解锁预设（0 ms 瞬时锁调、共振峰随音高联动）。
    #[must_use]
    pub const fn hyperpop_chipmunk(scale_mask: u16) -> Self {
        Self {
            scale_mask: if scale_mask == 0 { 0x0FFF } else { scale_mask },
            retune_speed_ms: 0.0,
            amount: 1.0,
            preserve_formant: false,
        }
    }
}

/// 零分配实时音高锁调量化器：把输入连续 MIDI 音高按 `scale_mask` 与 `retune_speed_ms`
/// 实时计算成送给 [`VocalShifter`] 的半音偏移量。
#[derive(Clone, Copy, Debug)]
pub struct HardTuneQuantizer {
    sample_rate: f32,
    smoothed_shift_st: f32,
}

impl HardTuneQuantizer {
    /// 按给定采样率构造零分配锁调量化器。
    #[must_use]
    pub const fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate: if sample_rate > 1.0 { sample_rate } else { 48_000.0 },
            smoothed_shift_st: 0.0,
        }
    }

    /// 重置平滑状态。
    pub fn reset(&mut self) {
        self.smoothed_shift_st = 0.0;
    }

    /// 求距离 `midi_pitch` 最近的允许音阶音高（半音，浮点数）。
    #[must_use]
    pub fn nearest_scale_midi(midi_pitch: f32, scale_mask: u16) -> f32 {
        if !midi_pitch.is_finite() {
            return 60.0;
        }
        let clamped = midi_pitch.clamp(-128.0, 256.0);
        let mask = if scale_mask & 0x0FFF == 0 {
            0x0FFF
        } else {
            scale_mask & 0x0FFF
        };
        let base = libm::floorf(clamped) as i32;
        let mut best_note = base;
        let mut best_dist = f32::INFINITY;
        for cand in (base - 6)..=(base + 7) {
            let pc = cand.rem_euclid(12) as u16;
            if (mask & (1u16 << pc)) != 0 {
                let d = (cand as f32 - clamped).abs();
                if d < best_dist {
                    best_dist = d;
                    best_note = cand;
                }
            }
        }
        best_note as f32
    }

    /// 给定当前检测音高（连续 MIDI 值）与本块帧数，返回平滑后的移调量（半音，钳制于 `−12..=+12`）。
    pub fn process_pitch_block(
        &mut self,
        detected_midi: f32,
        frames: usize,
        params: HardTuneParams,
    ) -> f32 {
        if !detected_midi.is_finite() {
            return 0.0;
        }
        let target_midi = Self::nearest_scale_midi(detected_midi, params.scale_mask);
        let amount = if params.amount.is_finite() {
            params.amount.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let target_shift = ((target_midi - detected_midi) * amount).clamp(-12.0, 12.0);
        let speed_ms = if params.retune_speed_ms.is_finite() {
            params.retune_speed_ms.max(0.0)
        } else {
            0.0
        };
        if speed_ms <= 0.5 {
            self.smoothed_shift_st = target_shift;
        } else {
            let dt = (frames.max(1) as f32) / self.sample_rate;
            let tau = speed_ms / 1000.0;
            let coeff = 1.0 - libm::expf(-dt / tau);
            self.smoothed_shift_st += (target_shift - self.smoothed_shift_st) * coeff;
        }
        self.smoothed_shift_st
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zero_crossing_freq_hz(samples: &[f32], sample_rate: f32) -> f32 {
        let mut crossings = 0usize;
        for w in samples.windows(2) {
            if w[0] <= 0.0 && w[1] > 0.0 {
                crossings += 1;
            }
        }
        crossings as f32 * sample_rate / samples.len().max(1) as f32
    }

    fn spectral_centroid_approx(samples: &[f32], sr: f32) -> f32 {
        // 用一阶差分比值估算高频能量占比（近似谱质心代理）
        let mut energy = 0.0_f64;
        let mut diff_energy = 0.0_f64;
        for w in samples.windows(2) {
            let x = f64::from(w[1]);
            let d = f64::from(w[1] - w[0]);
            energy += x * x;
            diff_energy += d * d;
        }
        let ratio = (diff_energy / energy.max(1e-18)).sqrt();
        (ratio as f32) * sr / (2.0 * core::f32::consts::PI)
    }

    #[test]
    fn vocal_shifter_shifts_full_octave_down_and_up_cleanly() {
        let sr = 48_000.0;
        let in_freq = 440.0_f32;
        let n = 16_000usize;

        // Octave down (-12 st) with formant_link = 1 (pure pitch check)
        let mut down = VocalShifter::new(sr);
        down.set_params(VocalShifterParams {
            pitch_st: -12.0,
            formant_link: 1.0,
            ..VocalShifterParams::DEFAULT
        });
        let mut out_down = Vec::with_capacity(n);
        for i in 0..n {
            let s = 0.5 * libm::sinf(2.0 * core::f32::consts::PI * in_freq * i as f32 / sr);
            let (l, _) = down.process_stereo(s, s);
            assert!(l.is_finite());
            out_down.push(l);
        }
        let f_down = zero_crossing_freq_hz(&out_down[n / 2..], sr);
        assert!(
            (f_down - 220.0).abs() < 25.0,
            "expected ~220 Hz for -12 st shift, got {f_down:.1} Hz"
        );

        // Octave up (+12 st)
        let mut up = VocalShifter::new(sr);
        up.set_params(VocalShifterParams {
            pitch_st: 12.0,
            formant_link: 1.0,
            ..VocalShifterParams::DEFAULT
        });
        let mut out_up = Vec::with_capacity(n);
        for i in 0..n {
            let s = 0.5 * libm::sinf(2.0 * core::f32::consts::PI * in_freq * i as f32 / sr);
            let (l, _) = up.process_stereo(s, s);
            assert!(l.is_finite());
            out_up.push(l);
        }
        let f_up = zero_crossing_freq_hz(&out_up[n / 2..], sr);
        assert!(
            (f_up - 880.0).abs() < 40.0,
            "expected ~880 Hz for +12 st shift, got {f_up:.1} Hz"
        );
    }

    #[test]
    fn vocal_shifter_formant_shift_darkens_and_brightens_timbre_monotonically() {
        let sr = 48_000.0;
        let n = 16_000usize;
        // 复合谐波测试信号（模拟人声基频 + 共振峰谐波）
        let input: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / sr;
                let mut v = 0.0_f32;
                for h in 1..=12 {
                    let f = 200.0 * h as f32;
                    v += (0.25 / h as f32) * libm::sinf(2.0 * core::f32::consts::PI * f * t);
                }
                v
            })
            .collect();

        let run_formant = |formant_st: f32| -> f32 {
            let mut sh = VocalShifter::new(sr);
            sh.set_params(VocalShifterParams {
                pitch_st: 0.0,
                formant_st,
                formant_link: 0.0,
                drive: 0.2,
                mix: 1.0,
                ..VocalShifterParams::DEFAULT
            });
            let mut out = Vec::with_capacity(n);
            for &s in &input {
                let (l, _) = sh.process_stereo(s, s);
                assert!(l.is_finite());
                out.push(l);
            }
            spectral_centroid_approx(&out[n / 2..], sr)
        };

        let c_dark = run_formant(-6.0);
        let c_bright = run_formant(6.0);
        assert!(
            c_bright > c_dark * 1.15,
            "positive formant shift should brighten vocal spectrum: dark={c_dark:.1} Hz, bright={c_bright:.1} Hz"
        );
    }
    #[test]
    fn vocal_shifter_latency_frames_tracks_active_pitch_shift() {
        let sr = 48_000u32;
        let mut sh = VocalShifter::new(sr as f32);
        // 默认 0 半音直通：无移调延迟
        assert_eq!(sh.latency_frames(), 0);
        assert_eq!(VocalShifterParams::DEFAULT.latency_frames(sr), 0);

        // 启用低八度移调：上报 2 + 0.5 * 1536 = 770 帧（~16 ms）
        let p = VocalShifterParams {
            pitch_st: -12.0,
            mix: 0.5,
            ..VocalShifterParams::DEFAULT
        };
        sh.set_params(p);
        assert_eq!(p.latency_frames(sr), 770);
        assert_eq!(sh.latency_frames(), 770);

        // mix = 0 时回落 0 延迟
        let dry = VocalShifterParams { mix: 0.0, ..p };
        sh.set_params(dry);
        assert_eq!(dry.latency_frames(sr), 0);
        assert_eq!(sh.latency_frames(), 0);
    }

    #[test]
    fn vocal_shifter_process_block_matches_sample_by_sample() {
        let sr = 48_000.0_f32;
        let params = VocalShifterParams {
            pitch_st: 5.0,
            formant_st: -2.0,
            drive: 0.35,
            mix: 0.75,
            ..VocalShifterParams::DEFAULT
        };
        let mut s_sample = VocalShifter::new(sr);
        let mut s_block = VocalShifter::new(sr);
        s_sample.set_params(params);
        s_block.set_params(params);

        let n = 1024usize;
        let mut l_block: Vec<f32> = (0..n)
            .map(|i| 0.4 * libm::sinf(core::f32::consts::TAU * 330.0 * i as f32 / sr))
            .collect();
        let mut r_block: Vec<f32> = (0..n)
            .map(|i| 0.35 * libm::cosf(core::f32::consts::TAU * 440.0 * i as f32 / sr))
            .collect();
        let mut l_sample = l_block.clone();
        let mut r_sample = r_block.clone();

        for i in 0..n {
            let (l, r) = s_sample.process_stereo(l_sample[i], r_sample[i]);
            l_sample[i] = l;
            r_sample[i] = r;
        }
        s_block.process_block(&mut l_block, &mut r_block);

        let max_err = l_sample
            .iter()
            .zip(&l_block)
            .chain(r_sample.iter().zip(&r_block))
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_err < 1.0e-4,
            "process_block orthogonal rotation diverged from process_stereo: max_err={max_err}"
        );
    }
    #[test]
    fn vocal_shifter_ceiling_bounds_formant_and_output_gain() {
        let sr = 48_000.0_f32;
        let mut sh = VocalShifter::new(sr);
        sh.set_params(VocalShifterParams {
            pitch_st: 12.0,
            formant_st: 12.0,
            formant_link: 1.0,
            drive: 1.0,
            output_db: 12.0,
            mix: 1.0,
            ceiling_db: -6.0,
            ..VocalShifterParams::DEFAULT
        });
        let ceiling = 10f32.powf(-6.0 / 20.0);
        let mut peak = 0.0f32;
        for i in 0..4096 {
            let s = 0.6 * libm::sinf(core::f32::consts::TAU * 440.0 * i as f32 / sr);
            let (l, r) = sh.process_stereo(s, s);
            assert!(l.abs() <= ceiling + 1e-5, "left exceeded ceiling: {l}");
            assert!(r.abs() <= ceiling + 1e-5, "right exceeded ceiling: {r}");
            peak = peak.max(l.abs());
        }
        assert!(peak <= ceiling + 1e-5);
    }

    #[test]
    fn hard_tune_quantizer_snaps_to_scale_with_zero_and_smooth_retune() {
        let c_major = (1 << 0) | (1 << 2) | (1 << 4) | (1 << 5) | (1 << 7) | (1 << 9) | (1 << 11);
        let mut q = HardTuneQuantizer::new(48_000.0);
        let shift_hard = q.process_pitch_block(61.1, 256, HardTuneParams::hard_tune_trap(c_major));
        assert!((shift_hard - 0.9).abs() < 1e-4, "expected +0.9 st hard snap, got {shift_hard}");
        q.reset();
        let shift_smooth = q.process_pitch_block(61.1, 256, HardTuneParams::natural_pop(c_major));
        assert!(shift_smooth > 0.0 && shift_smooth < 0.72, "smooth pop retune should ramp gradually, got {shift_smooth}");
    }

    #[test]
    fn vocal_shifter_tube_drive_blocks_asymmetric_dc_offset() {
        let sr = 48_000.0_f32;
        let mut sh = VocalShifter::new(sr);
        sh.set_params(VocalShifterParams {
            pitch_st: 0.0,
            formant_st: -4.0,
            drive: 1.0,
            mix: 1.0,
            ..VocalShifterParams::DEFAULT
        });
        let n = 48_000usize;
        let mut sum_l = 0.0_f64;
        let mut sum_r = 0.0_f64;
        for i in 0..n {
            let s = 0.65 * libm::sinf(core::f32::consts::TAU * 220.0 * i as f32 / sr);
            let (l, r) = sh.process_stereo(s, s);
            assert!(l.is_finite() && r.is_finite());
            if i >= n / 2 {
                sum_l += f64::from(l);
                sum_r += f64::from(r);
            }
        }
        let dc_l = (sum_l / (n / 2) as f64).abs();
        let dc_r = (sum_r / (n / 2) as f64).abs();
        assert!(
            dc_l < 1.0e-3 && dc_r < 1.0e-3,
            "tube drive DC blocker must keep steady-state DC < 1e-3, got dc_l={dc_l:.5} dc_r={dc_r:.5}"
        );
    }
}
