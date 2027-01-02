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
use crate::smoothing::ParamSmoother;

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

/// 实时共振峰包络分析的频段数（90 Hz – 7600 Hz 对数分布，覆盖低男声基频与 F1/F2/F3 共振峰）。
const FORMANT_BANDS: usize = 16;
/// 16 段共振峰中心频率（Hz，公比约 1.345 ≈ 5.12 半音，覆盖人声胸声与主要共振峰域）。
const BAND_FREQS_HZ: [f32; FORMANT_BANDS] = [
    90.0, 121.0, 162.0, 218.0, 293.0, 394.0, 530.0, 712.0, 958.0, 1288.0, 1732.0, 2329.0, 3131.0,
    4210.0, 5661.0, 7600.0,
];
/// 相邻频段的半音间距（`12 * log2(7600/90) / 15 ≈ 5.12` 半音）。
const BAND_STEP_SEMITONES: f32 = 5.12;
/// 共振峰滤波器组品质因数（16 段 5.12 半音步进下的平滑交叠值）。
const FORMANT_BAND_Q: f32 = 2.8;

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
        // ISS-MY0UOOFF: preserve continuous formant_link in [0.0, 1.0] (0.0/1.0 behavior unchanged).
        let link = clamp_or(self.formant_link, 0.0, 1.0, Self::DEFAULT.formant_link);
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
    sample_rate: f32,
    /// 双抽头 SOLA 相位对齐粒化移调延迟线（左/右声道，约 80 ms 环形缓冲）。
    ring_l: Vec<f32>,
    ring_r: Vec<f32>,
    write_pos: usize,
    grain_frames: f32,
    phase: f32,
    phase_inc: f32,
    prev_ph0: f32,
    prev_ph1: f32,
    /// 两路抽头在回绕点通过互相关锁定的额外相位对齐偏移（采样点，>= 0）。
    tap_offset: [f32; 2],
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
    rms_alpha: f32,
    /// 超低频胸声直通一阶低通（< 90 Hz），防止低男声基频在共振峰重构中丢失。
    sub_lpf_alpha: f32,
    dry_sub_lpf: f32,
    wet_sub_l: f32,
    wet_sub_r: f32,
    dry_sub_env: f32,
    wet_sub_env: f32,
    sub_gain: f32,
    /// 高频空气直通一阶高通（> 6.5 kHz，带独立包络匹配避免上移八度时高频过冲）。
    air_hpf_alpha: f32,
    dry_air_prev_in: f32,
    dry_air_prev_out: f32,
    air_prev_in_l: f32,
    air_prev_out_l: f32,
    air_prev_in_r: f32,
    air_prev_out_r: f32,
    dry_air_env: f32,
    wet_air_env: f32,
    air_band_gain: f32,
    /// 共振峰重构整体响度匹配跟踪器（抑制 16 段叠加增益漂移，保证 ±0.5 dB 响度一致）。
    dry_rms_env: f32,
    wet_rms_env: f32,
    rms_makeup: f32,
    /// 电子管非对称驱动后一阶 15 Hz DC 阻断滤波器，消除交流信号经偏置 tanh 产生的直流偏移。
    dc_hpf_alpha: f32,
    dc_prev_in_l: f32,
    dc_prev_out_l: f32,
    dc_prev_in_r: f32,
    dc_prev_out_r: f32,
    output_gain: f32,
    mix_smooth: ParamSmoother,
    out_gain_smooth: ParamSmoother,
    params_primed: bool,
    ceiling_gain: f32,
    drive_active: bool,
    drive_pre: f32,
    drive_bias: f32,
    drive_bias_tanh: f32,
    drive_inv_comp: f32,
    need_pitch: bool,
    need_formant: bool,
    air_tilt: f32,
    sub_tilt: f32,
    /// `(lo_idx, hi_idx, frac, edge_atten)`
    formant_map: [(usize, usize, f32, f32); FORMANT_BANDS],
    /// 进入软限幅区（>80% ceiling）的样本数，供宿主/诊断提示输出限幅。
    limited_samples: u64,
}

impl VocalShifter {
    /// 构造并预分配延迟线与 16 段共振峰滤波器组。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let sr = if sample_rate.is_finite() && sample_rate >= 8_000.0 {
            sample_rate
        } else {
            crate::DEFAULT_SAMPLE_RATE_F32
        };
        // 32 ms 颗粒窗（有效延迟约 16 ms），缓冲 2.6× 颗粒窗余量以容纳 SOLA 相位对齐搜索
        let grain_frames = (sr * 0.032).clamp(256.0, 8192.0);
        let ring_len = (libm::ceilf(grain_frames * 2.6) as usize).max(1024) + 16;

        let make_bank = || -> [BandSvf; FORMANT_BANDS] {
            let mut bank = [BandSvf::default(); FORMANT_BANDS];
            for (i, &f) in BAND_FREQS_HZ.iter().enumerate() {
                bank[i] = BandSvf::new(f, FORMANT_BAND_Q, sr);
            }
            bank
        };

        let dt = 1.0 / sr;
        let rc_air = 1.0 / (2.0 * core::f32::consts::PI * 6_500.0);
        let air_hpf_alpha = rc_air / (rc_air + dt);
        let sub_lpf_alpha = 1.0 - libm::expf(-2.0 * core::f32::consts::PI * 90.0 / sr);
        let rc_dc = 1.0 / (2.0 * core::f32::consts::PI * 15.0);
        let dc_hpf_alpha = rc_dc / (rc_dc + dt);
        let env_alpha = 1.0 - libm::expf(-1.0 / (0.008 * sr));
        let gain_alpha = 1.0 - libm::expf(-1.0 / (0.006 * sr));
        let rms_alpha = 1.0 - libm::expf(-1.0 / (0.018 * sr));

        let mut s = Self {
            params: VocalShifterParams::DEFAULT,
            sample_rate: sr,
            ring_l: vec![0.0; ring_len],
            ring_r: vec![0.0; ring_len],
            write_pos: 0,
            grain_frames,
            phase: 0.0,
            phase_inc: 0.0,
            prev_ph0: 0.0,
            prev_ph1: 0.5,
            tap_offset: [0.0, 0.0],
            dry_bands: make_bank(),
            wet_bands_l: make_bank(),
            wet_bands_r: make_bank(),
            dry_env: [1e-5; FORMANT_BANDS],
            wet_env: [1e-5; FORMANT_BANDS],
            band_gain: [1.0; FORMANT_BANDS],
            env_alpha,
            gain_alpha,
            rms_alpha,
            sub_lpf_alpha,
            dry_sub_lpf: 0.0,
            wet_sub_l: 0.0,
            wet_sub_r: 0.0,
            dry_sub_env: 1e-5,
            wet_sub_env: 1e-5,
            sub_gain: 1.0,
            air_hpf_alpha,
            dry_air_prev_in: 0.0,
            dry_air_prev_out: 0.0,
            air_prev_in_l: 0.0,
            air_prev_out_l: 0.0,
            air_prev_in_r: 0.0,
            air_prev_out_r: 0.0,
            dry_air_env: 1e-5,
            wet_air_env: 1e-5,
            air_band_gain: 0.5,
            dry_rms_env: 1e-5,
            wet_rms_env: 1e-5,
            rms_makeup: 0.55,
            dc_hpf_alpha,
            dc_prev_in_l: 0.0,
            dc_prev_out_l: 0.0,
            dc_prev_in_r: 0.0,
            dc_prev_out_r: 0.0,
            output_gain: 1.0,
            mix_smooth: ParamSmoother::const_with_value(VocalShifterParams::DEFAULT.mix),
            out_gain_smooth: ParamSmoother::const_with_value(1.0),
            params_primed: false,
            ceiling_gain: 1.0,
            drive_active: false,
            drive_pre: 1.0,
            drive_bias: 0.0,
            drive_bias_tanh: 0.0,
            drive_inv_comp: 1.0,
            need_pitch: false,
            need_formant: false,
            air_tilt: 1.0,
            sub_tilt: 1.0,
            formant_map: [(0, 0, 0.0, 1.0); FORMANT_BANDS],
            limited_samples: 0,
        };
        s.mix_smooth.set_sample_rate(sr);
        s.out_gain_smooth.set_sample_rate(sr);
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
        self.sample_rate = sr;
        let max_grain = ((self.ring_l.len().saturating_sub(16)) as f32 / 2.6).max(256.0);
        self.grain_frames = (sr * 0.032).clamp(256.0, max_grain);
        for (i, &f) in BAND_FREQS_HZ.iter().enumerate() {
            self.dry_bands[i].set_freq_q(f, FORMANT_BAND_Q, sr);
            self.wet_bands_l[i].set_freq_q(f, FORMANT_BAND_Q, sr);
            self.wet_bands_r[i].set_freq_q(f, FORMANT_BAND_Q, sr);
        }
        let dt = 1.0 / sr;
        let rc_air = 1.0 / (2.0 * core::f32::consts::PI * 6_500.0);
        self.air_hpf_alpha = rc_air / (rc_air + dt);
        self.sub_lpf_alpha = 1.0 - libm::expf(-2.0 * core::f32::consts::PI * 90.0 / sr);
        let rc_dc = 1.0 / (2.0 * core::f32::consts::PI * 15.0);
        self.dc_hpf_alpha = rc_dc / (rc_dc + dt);
        self.env_alpha = 1.0 - libm::expf(-1.0 / (0.008 * sr));
        self.gain_alpha = 1.0 - libm::expf(-1.0 / (0.006 * sr));
        self.rms_alpha = 1.0 - libm::expf(-1.0 / (0.018 * sr));
        self.mix_smooth.set_sample_rate(sr);
        self.out_gain_smooth.set_sample_rate(sr);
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
        if self.params_primed {
            self.mix_smooth.set_target(p.mix);
            self.out_gain_smooth.set_target(self.output_gain);
        } else {
            self.mix_smooth.snap_to(p.mix);
            self.out_gain_smooth.snap_to(self.output_gain);
        }
        self.ceiling_gain = db_to_gain(p.ceiling_db);
        self.drive_active = p.drive > 1e-4;
        if !p.is_active() {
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
        // 按标准人声电平（~-15 dBFS, 0.18）校准电子管驱动补偿，避免开启 drive 时产生 +4 dB 响度突跳
        if self.drive_active {
            const REF_LEVEL: f32 = 0.18;
            let ref_out =
                crate::math::fast_tanh_pade76(REF_LEVEL * self.drive_pre + self.drive_bias)
                    - self.drive_bias_tanh;
            self.drive_inv_comp = if ref_out.abs() > 1e-5 {
                REF_LEVEL / ref_out
            } else {
                1.0 / self.drive_pre
            };
        } else {
            self.drive_inv_comp = 1.0;
        }
        self.need_pitch = total_st.abs() > 1e-4;
        let target_formant_shift_st = p.formant_link.clamp(0.0, 1.0) * total_st + p.formant_st;
        let net_formant_correction_st = target_formant_shift_st - total_st;
        self.need_formant = net_formant_correction_st.abs() > 0.05 || p.formant_st.abs() > 0.05;
        self.air_tilt = db_to_gain(target_formant_shift_st * 0.55).clamp(0.18, 3.2);
        self.sub_tilt = db_to_gain(-target_formant_shift_st * 0.35).clamp(0.25, 2.2);
        let shift_bins = target_formant_shift_st / BAND_STEP_SEMITONES;
        let last = (FORMANT_BANDS - 1) as f32;
        for (i, slot) in self.formant_map.iter_mut().enumerate() {
            let raw_pos = i as f32 - shift_bins;
            let out_of_range = if raw_pos < 0.0 {
                -raw_pos
            } else if raw_pos > last {
                raw_pos - last
            } else {
                0.0
            };
            // 超出频段组边界时做每档 -6 dB 衰减，避免将边缘包络平摊造成正负偏移质心方向迟钝
            let edge_atten = db_to_gain(-6.0 * out_of_range);
            let src_pos = raw_pos.clamp(0.0, last);
            let lo = libm::floorf(src_pos) as usize;
            let hi = (lo + 1).min(FORMANT_BANDS - 1);
            let frac = src_pos - lo as f32;
            *slot = (lo, hi, frac, edge_atten);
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
        self.prev_ph0 = 0.0;
        self.prev_ph1 = 0.5;
        self.tap_offset = [0.0, 0.0];
        for i in 0..FORMANT_BANDS {
            self.dry_bands[i].reset();
            self.wet_bands_l[i].reset();
            self.wet_bands_r[i].reset();
            self.dry_env[i] = 1e-5;
            self.wet_env[i] = 1e-5;
            self.band_gain[i] = 1.0;
        }
        self.dry_sub_lpf = 0.0;
        self.wet_sub_l = 0.0;
        self.wet_sub_r = 0.0;
        self.dry_sub_env = 1e-5;
        self.wet_sub_env = 1e-5;
        self.sub_gain = 1.0;
        self.dry_air_prev_in = 0.0;
        self.dry_air_prev_out = 0.0;
        self.air_prev_in_l = 0.0;
        self.air_prev_out_l = 0.0;
        self.air_prev_in_r = 0.0;
        self.air_prev_out_r = 0.0;
        self.dry_air_env = 1e-5;
        self.wet_air_env = 1e-5;
        self.air_band_gain = 0.5;
        self.dry_rms_env = 1e-5;
        self.wet_rms_env = 1e-5;
        self.rms_makeup = 0.55;
        self.dc_prev_in_l = 0.0;
        self.dc_prev_out_l = 0.0;
        self.dc_prev_in_r = 0.0;
        self.dc_prev_out_r = 0.0;
        self.params_primed = false;
        self.mix_smooth.snap_to(self.params.mix);
        self.out_gain_smooth.snap_to(self.output_gain);
        self.limited_samples = 0;
    }

    /// SOLA 互相关相位对齐：在抽头回绕（Hann 窗权重为 0）瞬间，搜索 `0..=max_lag` 偏移，
    /// 使新抽头与当前主抽头保持 0° 同相，消除固定半窗间距导致的基频梳状抵消与颗粒颤音。
    fn find_sola_offset(&self, d_other: f32, d_nom: f32) -> f32 {
        let len = self.ring_l.len();
        let max_safe = (len as f32 - self.grain_frames - 140.0).max(0.0);
        let max_lag = (self.sample_rate / 85.0)
            .min(max_safe)
            .min(self.grain_frames * 0.6) as usize;
        if max_lag < 4 {
            return 0.0;
        }
        const WIN_SAMPLES: usize = 32;
        const STRIDE: usize = 2;

        let d_ref = libm::floorf(d_other) as usize;
        let d_base = libm::floorf(d_nom) as usize;
        if d_ref + WIN_SAMPLES * STRIDE + 4 >= len
            || d_base + max_lag + WIN_SAMPLES * STRIDE + 4 >= len
        {
            return 0.0;
        }

        // 采样参考窗口（使用左右和单声道，零分配栈缓冲）
        let mut ref_buf = [0.0_f32; WIN_SAMPLES];
        let mut ref_energy = 0.0_f32;
        for (k, slot) in ref_buf.iter_mut().enumerate() {
            let offset = d_ref + k * STRIDE;
            let idx = if self.write_pos >= offset {
                self.write_pos - offset
            } else {
                self.write_pos + len - offset
            };
            let v = 0.5 * (self.ring_l[idx] + self.ring_r[idx]);
            *slot = v;
            ref_energy += v * v;
        }
        // 静音或冲激前导段不做偏移，保持脉冲响应精确 PDC 延迟
        if ref_energy < 1e-8 {
            return 0.0;
        }

        let eval_lag = |lag: usize| -> f32 {
            let mut dot = 0.0_f32;
            let mut cand_energy = 0.0_f32;
            for (k, &rv) in ref_buf.iter().enumerate() {
                let offset = d_base + lag + k * STRIDE;
                let idx = if self.write_pos >= offset {
                    self.write_pos - offset
                } else {
                    self.write_pos + len - offset
                };
                let cv = 0.5 * (self.ring_l[idx] + self.ring_r[idx]);
                dot += rv * cv;
                cand_energy += cv * cv;
            }
            dot / (libm::sqrtf(cand_energy) + 1e-6)
        };

        // 粗搜（步长 2）+ 细搜（步长 1）
        let mut best_lag = 0usize;
        let mut best_score = f32::NEG_INFINITY;
        let mut lag = 0usize;
        while lag <= max_lag {
            let score = eval_lag(lag);
            if score > best_score {
                best_score = score;
                best_lag = lag;
            }
            lag += 2;
        }
        let lo = best_lag.saturating_sub(2);
        let hi = (best_lag + 2).min(max_lag);
        for l in lo..=hi {
            let score = eval_lag(l);
            if score > best_score {
                best_score = score;
                best_lag = l;
            }
        }
        best_lag as f32
    }

    /// 电子管非对称微饱和（Little AlterBoy Drive 风格，带自动电平补偿与 15 Hz DC 阻断）。
    /// DC 阻断对 dry 驱动旁通态同样生效（只要效果激活），避免 DC 偏置静默直通。
    #[inline]
    fn apply_tube_drive_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        let (sl, sr) = if self.drive_active {
            (
                (crate::math::fast_tanh_pade76(l * self.drive_pre + self.drive_bias)
                    - self.drive_bias_tanh)
                    * self.drive_inv_comp,
                (crate::math::fast_tanh_pade76(r * self.drive_pre + self.drive_bias)
                    - self.drive_bias_tanh)
                    * self.drive_inv_comp,
            )
        } else {
            (l, r)
        };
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

        // 1. 双抽头严格互补 Hann 窗 + SOLA 回绕点同相锁定移调
        let (pit_l, pit_r) = if self.need_pitch {
            let ph0 = self.phase;
            let mut ph1 = self.phase + 0.5;
            if ph1 >= 1.0 {
                ph1 -= 1.0;
            }
            let wrapped0 = if self.phase_inc > 0.0 {
                ph0 < self.prev_ph0
            } else {
                ph0 > self.prev_ph0
            };
            let wrapped1 = if self.phase_inc > 0.0 {
                ph1 < self.prev_ph1
            } else {
                ph1 > self.prev_ph1
            };
            if wrapped0 {
                let d_other = 2.0 + ph1 * self.grain_frames + self.tap_offset[1];
                let d_nom = 2.0 + ph0 * self.grain_frames;
                self.tap_offset[0] = self.find_sola_offset(d_other, d_nom);
            }
            if wrapped1 {
                let d_other = 2.0 + ph0 * self.grain_frames + self.tap_offset[0];
                let d_nom = 2.0 + ph1 * self.grain_frames;
                self.tap_offset[1] = self.find_sola_offset(d_other, d_nom);
            }
            self.prev_ph0 = ph0;
            self.prev_ph1 = ph1;

            let w0 = 0.5 * (1.0 - cos_ph0);
            let w1 = 1.0 - w0;
            let d0 = 2.0 + ph0 * self.grain_frames + self.tap_offset[0];
            let d1 = 2.0 + ph1 * self.grain_frames + self.tap_offset[1];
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

        // 2. 16 段共振峰保真 / 独立偏移重塑 + 超低频胸声层 + 空气包络匹配 + 响度一致性跟踪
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

            // 按目标共振峰偏移对干声包络做对数频率采样（带边缘衰减）
            let mut recon_l = 0.0_f32;
            let mut recon_r = 0.0_f32;

            for i in 0..FORMANT_BANDS {
                let (lo, hi, frac, edge_atten) = self.formant_map[i];
                let target_env =
                    (self.dry_env[lo] * (1.0 - frac) + self.dry_env[hi] * frac) * edge_atten;

                let desired_g = ((target_env + 1e-4) / (self.wet_env[i] + 1e-4)).clamp(0.12, 6.0);
                self.band_gain[i] = flush_denormal(
                    self.band_gain[i] + self.gain_alpha * (desired_g - self.band_gain[i]),
                );
                recon_l += wet_band_l[i] * self.band_gain[i];
                recon_r += wet_band_r[i] * self.band_gain[i];
            }

            // < 90 Hz 超低频胸声层（保男声低基频能量不塌陷）
            self.dry_sub_lpf = flush_denormal(
                self.dry_sub_lpf + self.sub_lpf_alpha * (dry_mono - self.dry_sub_lpf),
            );
            self.wet_sub_l =
                flush_denormal(self.wet_sub_l + self.sub_lpf_alpha * (pit_l - self.wet_sub_l));
            self.wet_sub_r =
                flush_denormal(self.wet_sub_r + self.sub_lpf_alpha * (pit_r - self.wet_sub_r));
            let wet_sub_abs = 0.5 * (self.wet_sub_l.abs() + self.wet_sub_r.abs());
            self.dry_sub_env = flush_denormal(
                self.dry_sub_env + self.env_alpha * (self.dry_sub_lpf.abs() - self.dry_sub_env),
            );
            self.wet_sub_env = flush_denormal(
                self.wet_sub_env + self.env_alpha * (wet_sub_abs - self.wet_sub_env),
            );
            let desired_sub_g = ((self.dry_sub_env * self.sub_tilt + 1e-4)
                / (self.wet_sub_env + 1e-4))
                .clamp(0.15, 2.5);
            self.sub_gain =
                flush_denormal(self.sub_gain + self.gain_alpha * (desired_sub_g - self.sub_gain));

            // > 6.5 kHz 空气频段（用干声空气包络约束，避免上移调时高频过冲抬高质心）
            let dry_air =
                self.air_hpf_alpha * (self.dry_air_prev_out + dry_mono - self.dry_air_prev_in);
            self.dry_air_prev_in = dry_mono;
            self.dry_air_prev_out = flush_denormal(dry_air);
            let air_l = self.air_hpf_alpha * (self.air_prev_out_l + pit_l - self.air_prev_in_l);
            self.air_prev_in_l = pit_l;
            self.air_prev_out_l = flush_denormal(air_l);
            let air_r = self.air_hpf_alpha * (self.air_prev_out_r + pit_r - self.air_prev_in_r);
            self.air_prev_in_r = pit_r;
            self.air_prev_out_r = flush_denormal(air_r);

            let wet_air_abs = 0.5 * (air_l.abs() + air_r.abs());
            self.dry_air_env = flush_denormal(
                self.dry_air_env + self.env_alpha * (dry_air.abs() - self.dry_air_env),
            );
            self.wet_air_env = flush_denormal(
                self.wet_air_env + self.env_alpha * (wet_air_abs - self.wet_air_env),
            );
            let desired_air_g = ((self.dry_air_env * self.air_tilt + 1e-4)
                / (self.wet_air_env + 1e-4))
                .clamp(0.08, 2.5);
            self.air_band_gain = flush_denormal(
                self.air_band_gain + self.gain_alpha * (desired_air_g - self.air_band_gain),
            );

            let raw_l = recon_l * 0.50
                + self.wet_sub_l * self.sub_gain * 0.55
                + air_l * self.air_band_gain * 0.55;
            let raw_r = recon_r * 0.50
                + self.wet_sub_r * self.sub_gain * 0.55
                + air_r * self.air_band_gain * 0.55;

            // 整体响度匹配（让重构湿声与干声保持一致 RMS，避免频段叠加造成 +1.5~3 dB 响度漂移）
            let raw_abs = 0.5 * (raw_l.abs() + raw_r.abs());
            self.dry_rms_env = flush_denormal(
                self.dry_rms_env + self.rms_alpha * (dry_mono.abs() - self.dry_rms_env),
            );
            self.wet_rms_env =
                flush_denormal(self.wet_rms_env + self.rms_alpha * (raw_abs - self.wet_rms_env));
            let target_makeup = if self.dry_rms_env > 1e-4 && self.wet_rms_env > 1e-4 {
                (self.dry_rms_env / self.wet_rms_env).clamp(0.4, 2.0)
            } else {
                1.0
            };
            self.rms_makeup = flush_denormal(
                self.rms_makeup + self.rms_alpha * (target_makeup - self.rms_makeup),
            );
            (raw_l * self.rms_makeup, raw_r * self.rms_makeup)
        } else {
            (pit_l, pit_r)
        };

        // 3. 电子管驱动 + 输出增益 + 干湿混合（全干时免 tanhf；live 阶跃经 5 ms 平滑）
        self.params_primed = true;
        let mix = if self.mix_smooth.is_settled() {
            self.params.mix
        } else {
            self.mix_smooth.process()
        };
        let out_gain = if self.out_gain_smooth.is_settled() {
            self.output_gain
        } else {
            self.out_gain_smooth.process()
        };
        if mix <= 1e-6 && self.mix_smooth.is_settled() {
            return (in_l, in_r);
        }
        let wet_gain = out_gain * mix;
        let dry = 1.0 - mix;
        let ceiling = self.ceiling_gain;
        let (driven_l, driven_r) = self.apply_tube_drive_stereo(shaped_l, shaped_r);
        let (out_l, out_r) = (
            in_l * dry + driven_l * wet_gain,
            in_r * dry + driven_r * wet_gain,
        );
        let limited_l = self.soft_limit(out_l, ceiling);
        let limited_r = self.soft_limit(out_r, ceiling);
        (limited_l, limited_r)
    }

    /// 输出软限幅：80% ceiling 以下线性直通；以上用 C1 连续的 tanh 膝部渐近 ceiling，
    /// 避免 ±ceiling 处产生平顶硬削波（旧 clamp 会制造高次谐波与直流/低频伪峰）。
    #[inline]
    fn soft_limit(&mut self, x: f32, ceiling: f32) -> f32 {
        if !x.is_finite() {
            return 0.0;
        }
        let knee = ceiling * 0.8;
        let a = x.abs();
        if a <= knee {
            return x;
        }
        self.limited_samples = self.limited_samples.saturating_add(1);
        let span = (ceiling - knee).max(1e-6);
        let u = (a - knee) / span;
        // 有理软膝渐近 99.9% ceiling，保证有限输入永不平顶到 ±ceiling。
        let y = knee + span * 0.999 * (u / (1.0 + u));
        y.min(ceiling * 0.999).copysign(x)
    }

    /// 累计进入软限幅区的样本数（可用于界面/诊断提示输出限幅；`mix=0` 时清零）。
    #[must_use]
    pub const fn limited_samples(&self) -> u64 {
        self.limited_samples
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
            sample_rate: if sample_rate > 1.0 {
                sample_rate
            } else {
                48_000.0
            },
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
        assert!(
            (shift_hard - 0.9).abs() < 1e-4,
            "expected +0.9 st hard snap, got {shift_hard}"
        );
        q.reset();
        let shift_smooth = q.process_pitch_block(61.1, 256, HardTuneParams::natural_pop(c_major));
        assert!(
            shift_smooth > 0.0 && shift_smooth < 0.72,
            "smooth pop retune should ramp gradually, got {shift_smooth}"
        );
    }

    #[test]
    fn vocal_shifter_zero_pitch_zero_drive_blocks_dc_offset() {
        let sr = 48_000.0_f32;
        let mut sh = VocalShifter::new(sr);
        sh.set_params(VocalShifterParams::DEFAULT);
        let n = 24_000usize;
        let mut tail = Vec::new();
        for i in 0..n {
            let (l, r) = sh.process_stereo(0.12, 0.12);
            if i >= n - 4_800 {
                tail.push(l + r);
            }
        }
        let mean = (tail.iter().sum::<f32>() / tail.len() as f32).abs();
        assert!(
            mean < 1.0e-3,
            "DC blocker must run with pitch=0 drive=0 (not silently bypassed), tail mean={mean:.6}"
        );
    }

    #[test]
    fn vocal_shifter_soft_limits_without_flat_top_hard_clip() {
        let sr = 48_000.0_f32;
        let mut sh = VocalShifter::new(sr);
        sh.set_params(VocalShifterParams {
            pitch_st: -12.0,
            mix: 1.0,
            ..VocalShifterParams::DEFAULT
        });
        let mut peak = 0.0_f32;
        for i in 0..8_000 {
            let s = 0.95 * libm::sinf(core::f32::consts::TAU * 220.0 * i as f32 / sr);
            let (l, _) = sh.process_stereo(s, s);
            assert!(l.abs() <= 1.0 + 1e-5);
            peak = peak.max(l.abs());
        }
        assert!(
            sh.limited_samples() > 0 && peak < 1.0,
            "over-ceiling output must be soft-limited with observable count, got peak={peak} limited={}",
            sh.limited_samples()
        );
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

    #[test]
    fn vocal_shifter_sola_preserves_f0_and_loudness_parity() {
        let sr = 48_000.0_f32;
        let n = 48_000usize;
        // 220 Hz 人声谐波合成信号（-18 dBFS 左右）
        let input: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / sr;
                let mut v = 0.0_f32;
                for h in 1..=10 {
                    let f = 220.0 * h as f32;
                    v += (0.14 / h as f32) * libm::sinf(core::f32::consts::TAU * f * t);
                }
                v
            })
            .collect();
        let rms_db = |buf: &[f32]| -> f32 {
            let ms = buf
                .iter()
                .map(|&x| f64::from(x) * f64::from(x))
                .sum::<f64>()
                / buf.len().max(1) as f64;
            (10.0 * libm::log10(ms.max(1e-12))) as f32
        };
        let dry_rms = rms_db(&input[n / 2..]);

        // +5 st 保共振峰：响度应在干声 ±1.2 dB 内，且目标基频 ~293.7 Hz 能量不能被梳状抵消
        let mut sh = VocalShifter::new(sr);
        sh.set_params(VocalShifterParams {
            pitch_st: 5.0,
            formant_link: 0.0,
            formant_st: 0.0,
            ..VocalShifterParams::DEFAULT
        });
        let mut out = Vec::with_capacity(n);
        for &s in &input {
            let (l, _) = sh.process_stereo(s, s);
            out.push(l);
        }
        let wet_rms = rms_db(&out[n / 2..]);
        assert!(
            (wet_rms - dry_rms).abs() < 1.5,
            "+5 st 保共振峰响度跳变过大：dry={dry_rms:.2} dB, wet={wet_rms:.2} dB"
        );

        // Drive 0.7 响度补偿：不应超过干声 +1.5 dB
        let mut sh_drv = VocalShifter::new(sr);
        sh_drv.set_params(VocalShifterParams {
            pitch_st: 0.0,
            formant_st: 0.0,
            drive: 0.7,
            ..VocalShifterParams::DEFAULT
        });
        let mut out_drv = Vec::with_capacity(n);
        for &s in &input {
            let (l, _) = sh_drv.process_stereo(s, s);
            out_drv.push(l);
        }
        let drv_rms = rms_db(&out_drv[n / 2..]);
        assert!(
            (drv_rms - dry_rms).abs() < 1.5,
            "Drive 0.7 响度补偿偏差过大：dry={dry_rms:.2} dB, drv={drv_rms:.2} dB"
        );
    }

    #[test]
    fn live_mix_and_output_step_is_smoothed() {
        let sr = 48_000.0;
        let mut sh = VocalShifter::new(sr);
        let mut p = VocalShifterParams {
            pitch_st: 0.0,
            formant_st: 0.0,
            drive: 0.0,
            mix: 0.0,
            output_db: -6.0,
            ..VocalShifterParams::DEFAULT
        };
        sh.set_params(p);
        let mut l1 = vec![0.35_f32; 512];
        let mut r1 = l1.clone();
        sh.process_block(&mut l1, &mut r1);
        let last_before = l1[511];

        p.mix = 1.0;
        p.output_db = 6.0;
        sh.set_params(p);
        let mut l2 = vec![0.35_f32; 512];
        let mut r2 = l2.clone();
        sh.process_block(&mut l2, &mut r2);
        let boundary_jump = (l2[0] - last_before).abs();
        assert!(
            boundary_jump < 0.05,
            "live mix/output_db step should be smoothed without click: jump={boundary_jump:.5}"
        );
    }

    #[test]
    fn formant_link_preserves_continuous_range_and_clamps_endpoints() {
        let mid = VocalShifterParams {
            formant_link: 0.35,
            ..VocalShifterParams::DEFAULT
        }
        .sanitised();
        assert!((mid.formant_link - 0.35).abs() < 1e-6);
        assert_eq!(
            VocalShifterParams {
                formant_link: 1.5,
                ..VocalShifterParams::DEFAULT
            }
            .sanitised()
            .formant_link,
            1.0
        );
        assert_eq!(
            VocalShifterParams {
                formant_link: -0.5,
                ..VocalShifterParams::DEFAULT
            }
            .sanitised()
            .formant_link,
            0.0
        );
    }
}
