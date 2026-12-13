//! 磁带饱和（链级饱和器；设计文档 `docs/adr/ADR-0062`，状态 `Proposed`）。

use crate::math::{db_to_gain, finite_or_zero, pade_tanh, pade_tanh_slope, sanitise_sample_rate};

/// 工作点斜率的下界（`#347`）：归一化增益最多 `+18 dB`。
const MIN_ASYMMETRY_SLOPE: f32 = 1.0 / 8.0;
use crate::oversample::{OS_LATENCY, OS_TAPS, Oversampler2x};

/// `tape_trim_db` 的合法域（dB）。
pub const TAPE_TRIM_MIN_DB: f32 = -24.0;
/// `tape_trim_db` 的合法域（dB）。
pub const TAPE_TRIM_MAX_DB: f32 = 24.0;
/// `tape_hf_hz` 的合法域（Hz）。
pub const TAPE_HF_MIN_HZ: f32 = 2000.0;
/// `tape_hf_hz` 的合法域（Hz）；≥ 该值时湿路低通旁通（恒等）。
pub const TAPE_HF_MAX_HZ: f32 = 20_000.0;
/// `tape_asym` 的合法域（无量纲）。`0` ＝ 对称（纯奇次谐波）。
pub const TAPE_ASYM_MAX: f32 = 0.5;

/// `tape_wow_rate_hz` 的合法域（Hz）：走带偏心的转速量级。
pub const TAPE_WOW_RATE_MIN_HZ: f32 = 0.05;
/// `tape_wow_rate_hz` 的合法域（Hz）。
pub const TAPE_WOW_RATE_MAX_HZ: f32 = 2.0;
/// `tape_wow_depth_ms` 的合法域（ms）：延迟峰值偏离。
pub const TAPE_WOW_DEPTH_MAX_MS: f32 = 8.0;
/// `tape_flutter_rate_hz` 的合法域（Hz）：电机抖动的量级。
pub const TAPE_FLUTTER_RATE_MIN_HZ: f32 = 2.0;
/// `tape_flutter_rate_hz` 的合法域（Hz）。
pub const TAPE_FLUTTER_RATE_MAX_HZ: f32 = 15.0;
/// `tape_flutter_depth_ms` 的合法域（ms）：延迟峰值偏离。
pub const TAPE_FLUTTER_DEPTH_MAX_MS: f32 = 2.0;
/// `tape_seed` 的合法域（整数，与 `noise_seed` 同口径）。
pub const TAPE_SEED_MAX: f32 = 16_777_215.0;

/// wow/flutter 延迟线长度（样本 / 声道，环形缓冲）。
const MOD_BUFFER_LEN: usize = 8_192;

/// 调制中心延迟的安全边距（ms）：保证调制摆幅最大时延迟仍 ≥ 此值，
const MOD_MARGIN_MS: f32 = 0.5;

/// splitmix32 终结器：把 `(seed, index)` 压成均匀分布的 `u32`。
fn seed_hash(seed: u32, index: u32) -> u32 {
    let mut z = seed
        .wrapping_add(index.wrapping_mul(0x9E37_79B9))
        .wrapping_add(0x9E37_79B9);
    z = (z ^ (z >> 16)).wrapping_mul(0x21F0_AAAD);
    z = (z ^ (z >> 15)).wrapping_mul(0x735A_2D97);
    z ^ (z >> 15)
}

/// `(seed, index)` → `[0, 1)` 的均匀值（取哈希高 24 位 ⇒ binary32 可精确表示）。
fn seed_unit(seed: u32, index: u32) -> f32 {
    (seed_hash(seed, index) >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// `(seed, segment)` → `[−1, 1]` 的漂移端点值（盐与相位错开，互不相关）。
fn seed_signed(seed: u32, segment: u32) -> f32 {
    seed_unit(seed ^ 0xD1B5_4A32, segment) * 2.0 - 1.0
}

/// 磁带饱和参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TapeParams {
    /// 饱和驱动（0..1）。`0` = 不饱和（级不建，见模块文档）。
    pub drive: f32,
    /// 干湿比（0..1）。`0` = 全干（级不建，见模块文档）。
    pub mix: f32,
    /// 输出补偿增益（dB，−24..+24）。
    pub trim_db: f32,
    /// 湿路低通截止频率（Hz，2000..20000；≥ 20000 旁通）。
    pub hf_hz: f32,
    /// ⭐ **曲线不对称量**（`tape_asym`，0..=0.5）。`0` ＝ 对称（纯奇次谐波）。
    pub asym: f32,
    /// wow 速率（Hz，0.05..=2）。深度为 0 时不生效。
    pub wow_rate_hz: f32,
    /// ⭐ **wow 深度**（ms，0..=8）：延迟线长度的慢速峰值偏离。
    pub wow_depth_ms: f32,
    /// flutter 速率（Hz，2..=15）。深度为 0 时不生效。
    pub flutter_rate_hz: f32,
    /// ⭐ **flutter 深度**（ms，0..=2）：延迟线长度的快速峰值偏离。
    pub flutter_depth_ms: f32,
    /// 调制种子（整数，0..=2²⁴−1）：wow/flutter 相位与随机漂移的唯一来源。
    pub seed: f32,
}

impl TapeParams {
    /// 缺省：全干、无驱动、无补偿、湿路低通旁通 ⇒ 级不建（恒等）。
    pub const DEFAULT: Self = Self {
        drive: 0.0,
        mix: 0.0,
        trim_db: 0.0,
        hf_hz: TAPE_HF_MAX_HZ,
        asym: 0.0,
        wow_rate_hz: 0.5,
        wow_depth_ms: 0.0,
        flutter_rate_hz: 6.0,
        flutter_depth_ms: 0.0,
        seed: 0.0,
    };

    /// 缺省参数。
    #[must_use]
    pub const fn new() -> Self {
        Self::DEFAULT
    }

    /// 钳制表（与 [`TapeSaturation::set_params`] 同一次；判据钉死）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let finite_or = |value: f32, low: f32, high: f32| {
            if value.is_finite() {
                value.clamp(low, high)
            } else {
                low
            }
        };
        Self {
            drive: finite_or(self.drive, 0.0, 1.0),
            mix: finite_or(self.mix, 0.0, 1.0),
            trim_db: finite_or(self.trim_db, TAPE_TRIM_MIN_DB, TAPE_TRIM_MAX_DB),
            hf_hz: finite_or(self.hf_hz, TAPE_HF_MIN_HZ, TAPE_HF_MAX_HZ),
            asym: finite_or(self.asym, 0.0, TAPE_ASYM_MAX),
            wow_rate_hz: finite_or(self.wow_rate_hz, TAPE_WOW_RATE_MIN_HZ, TAPE_WOW_RATE_MAX_HZ),
            wow_depth_ms: finite_or(self.wow_depth_ms, 0.0, TAPE_WOW_DEPTH_MAX_MS),
            flutter_rate_hz: finite_or(
                self.flutter_rate_hz,
                TAPE_FLUTTER_RATE_MIN_HZ,
                TAPE_FLUTTER_RATE_MAX_HZ,
            ),
            flutter_depth_ms: finite_or(self.flutter_depth_ms, 0.0, TAPE_FLUTTER_DEPTH_MAX_MS),
            seed: finite_or(self.seed, 0.0, TAPE_SEED_MAX).floor(),
        }
    }
}

impl Default for TapeParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 磁带饱和器（立体声，两声道各一台过采样器＋一阶湿路低通）。
pub struct TapeSaturation {
    /// 已 `sanitised` 的参数（`set_params` 的唯一入口保证）。
    params: TapeParams,
    oversampler_l: Oversampler2x,
    oversampler_r: Oversampler2x,
    /// 湿路一阶低通状态，每声道一个。
    lp_state: [f32; 2],
    /// 湿路低通系数（`1 − exp(−2π·fc/fs)`）；旁通时不用它。
    lp_coeff: f32,
    /// 湿路低通是否旁通（`hf_hz ≥ 20000`）。
    wet_bypass: bool,
    /// 预计算的线性输出微调增益（免每块双声道各跑一次 `db_to_gain` / `powf`）。
    trim_gain: f32,
    sample_rate: f32,
    ready: bool,
    /// 过采样与低通历史全零且尚未收到非零音频：无调制时全零块可跳过 2× 过采样与饱和。
    idle_silent: bool,
    /// wow/flutter 调制延迟线（每声道一条环形缓冲）。
    delay_line: [[f32; MOD_BUFFER_LEN]; 2],
    /// 延迟线写位置（两声道共用）。
    delay_pos: usize,
    /// 自 `configure` / `reset` 起的帧计数：调制相位与漂移的唯一时间基。
    frame: u64,
}

impl TapeSaturation {
    /// 构造一个**未配置**的实例（直通）。采样率在 [`Self::configure`] 里定。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            params: TapeParams::DEFAULT,
            oversampler_l: Oversampler2x::new(),
            oversampler_r: Oversampler2x::new(),
            lp_state: [0.0; 2],
            lp_coeff: 0.0,
            wet_bypass: true,
            trim_gain: 1.0,
            sample_rate: 0.0,
            ready: false,
            idle_silent: true,
            delay_line: [[0.0; MOD_BUFFER_LEN]; 2],
            delay_pos: 0,
            frame: 0,
        }
    }

    /// 按 `sample_rate` 定采样率并清零全部时间状态（过采样历史、滤波器状态）。
    pub fn configure(&mut self, sample_rate: f32) {
        self.sample_rate = sanitise_sample_rate(sample_rate);
        self.reset();
        self.refresh_filter();
        self.ready = true;
        self.idle_silent = true;
    }

    /// 是否已经过 [`Self::configure`]。
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.ready
    }

    /// 写参数（`sanitised()` 后存入，仅在对应字段变化时重算滤波系数与 trim 增益）。
    pub fn set_params(&mut self, params: TapeParams) {
        let next = params.sanitised();
        if next == self.params {
            return;
        }
        let prev_hf = self.params.hf_hz;
        let prev_trim = self.params.trim_db;
        self.params = next;
        if next.hf_hz != prev_hf {
            self.refresh_filter();
        }
        if next.trim_db != prev_trim {
            self.trim_gain = db_to_gain(next.trim_db);
        }
    }

    /// 当前参数（已 `sanitised`）。
    #[must_use]
    pub const fn params(&self) -> TapeParams {
        self.params
    }

    /// 本级是否执行：`drive > 0` 且 `mix > 0`（读的是已 `sanitised` 的值）。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.params.drive > 0.0 && self.params.mix > 0.0
    }

    /// 本级执行时引入的处理延迟（帧），恒为 [`OS_LATENCY`] [ARCH-PDC-001]。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        OS_LATENCY
    }

    /// wow/flutter 调制是否武装：任一深度 > 0（读的是已 `sanitised` 的值）。
    #[must_use]
    pub fn modulation_active(&self) -> bool {
        self.params.wow_depth_ms > 0.0 || self.params.flutter_depth_ms > 0.0
    }

    /// 调制中心延迟（ms）：两深度之和 + 安全边距；未武装时为 0。
    fn modulation_center_ms(&self) -> f32 {
        if self.modulation_active() {
            self.params.wow_depth_ms + self.params.flutter_depth_ms + MOD_MARGIN_MS
        } else {
            0.0
        }
    }

    /// 调制段引入的延迟（帧，名义值 = 中心延迟按当前采样率换算、四舍五入）。
    #[must_use]
    pub fn modulation_latency_samples(&self) -> usize {
        if self.sample_rate > 0.0 {
            (self.modulation_center_ms() * self.sample_rate / 1000.0).round() as usize
        } else {
            0
        }
    }

    /// 把一对已下采样的声道块送进调制延迟线（两声道同调制，见模块文档）。
    fn apply_modulation(&mut self, left: &mut [f32], right: &mut [f32]) {
        const MASK: usize = MOD_BUFFER_LEN - 1;
        let ms_to_samples = self.sample_rate / 1000.0;
        let center = self.modulation_center_ms() * ms_to_samples;
        let max_delay = (MOD_BUFFER_LEN - 2) as f32;
        let mut pos = self.delay_pos;
        let mut frame = self.frame;

        let params = &self.params;
        let seed = params.seed as u32;
        let sr_f64 = f64::from(self.sample_rate);
        let tau_f64 = core::f64::consts::TAU;
        let t0 = frame as f64 / sr_f64;

        let has_wow = params.wow_depth_ms > 0.0;
        let wow_depth = params.wow_depth_ms;
        let (mut wow_sin, mut wow_cos, wow_sin_inc, wow_cos_inc, period_frames) = if has_wow {
            let phase0 = tau_f64 * f64::from(params.wow_rate_hz) * t0
                + tau_f64 * f64::from(seed_unit(seed, 1));
            let inc = tau_f64 * f64::from(params.wow_rate_hz) / sr_f64;
            let (s0, c0) = libm::sincos(phase0);
            let (si, ci) = libm::sincos(inc);
            let pf = (self.sample_rate / params.wow_rate_hz).max(1.0);
            (s0, c0, si, ci, pf)
        } else {
            (0.0, 1.0, 0.0, 1.0, 1.0)
        };
        let mut cached_seg = u32::MAX;
        let mut seg_a = 0.0f32;
        let mut seg_b = 0.0f32;

        let has_flutter = params.flutter_depth_ms > 0.0;
        let flutter_depth = params.flutter_depth_ms;
        let (mut flut_sin, mut flut_cos, flut_sin_inc, flut_cos_inc) = if has_flutter {
            let phase0 = tau_f64 * f64::from(params.flutter_rate_hz) * t0
                + tau_f64 * f64::from(seed_unit(seed, 2));
            let inc = tau_f64 * f64::from(params.flutter_rate_hz) / sr_f64;
            let (s0, c0) = libm::sincos(phase0);
            let (si, ci) = libm::sincos(inc);
            (s0, c0, si, ci)
        } else {
            (0.0, 1.0, 0.0, 1.0)
        };

        let [line_l, line_r] = &mut self.delay_line;
        for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
            line_l[pos] = *l_slot;
            line_r[pos] = *r_slot;

            let wow = if has_wow {
                let p = frame as f32 / period_frames;
                let seg_f = p.floor();
                let seg_u = seg_f as u32;
                if seg_u != cached_seg {
                    cached_seg = seg_u;
                    seg_a = seed_signed(seed, seg_u);
                    seg_b = seed_signed(seed, seg_u.wrapping_add(1));
                }
                let frac = p - seg_f;
                let smooth = frac * frac * (3.0 - 2.0 * frac);
                let drift = seg_a + (seg_b - seg_a) * smooth;
                let w = wow_depth * (0.75 * wow_sin as f32 + 0.25 * drift);
                let ns = wow_sin * wow_cos_inc + wow_cos * wow_sin_inc;
                let nc = wow_cos * wow_cos_inc - wow_sin * wow_sin_inc;
                wow_sin = ns;
                wow_cos = nc;
                w
            } else {
                0.0
            };
            let flutter = if has_flutter {
                let fl = flutter_depth * flut_sin as f32;
                let ns = flut_sin * flut_cos_inc + flut_cos * flut_sin_inc;
                let nc = flut_cos * flut_cos_inc - flut_sin * flut_sin_inc;
                flut_sin = ns;
                flut_cos = nc;
                fl
            } else {
                0.0
            };

            let offset = (wow + flutter) * ms_to_samples;
            let delay = (center + offset).clamp(0.0, max_delay);
            let back = delay as usize;
            let frac = delay - back as f32;
            let here = (pos + MOD_BUFFER_LEN - back) & MASK;
            let older = (here + MASK) & MASK;
            let a0 = line_l[here];
            let b0 = line_l[older];
            *l_slot = a0 + (b0 - a0) * frac;
            let a1 = line_r[here];
            let b1 = line_r[older];
            *r_slot = a1 + (b1 - a1) * frac;
            pos = (pos + 1) & MASK;
            frame += 1;
        }
        self.delay_pos = pos;
        self.frame = frame;
    }

    /// 清空全部时间状态（过采样历史、滤波器状态、调制延迟线与帧计数），
    pub fn reset(&mut self) {
        self.oversampler_l.reset();
        self.oversampler_r.reset();
        self.lp_state = [0.0; 2];
        self.idle_silent = true;
        self.delay_line = [[0.0; MOD_BUFFER_LEN]; 2];
        self.delay_pos = 0;
        self.frame = 0;
    }

    /// 按当前参数重算湿路低通系数与旁通位（`configure` / `set_params` 共用）。
    fn refresh_filter(&mut self) {
        self.wet_bypass = self.params.hf_hz >= TAPE_HF_MAX_HZ;
        if self.sample_rate > 0.0 {
            self.lp_coeff = 1.0
                - libm::expf(-2.0 * core::f32::consts::PI * self.params.hf_hz / self.sample_rate);
        }
    }

    /// 对一个声道的上采样缓冲原地做饱和（湿路低通＋`pade_tanh`＋干湿＋补偿）。
    fn saturate_channel(&mut self, channel: usize, samples: &mut [f32]) {
        let g = 1.0 + 9.0 * self.params.drive;
        let asym = self.params.asym;
        let bias = pade_tanh(g * asym) / g;
        let slope = pade_tanh_slope(g * asym).clamp(MIN_ASYMMETRY_SLOPE, 1.0);
        let normalise = 1.0 / slope;
        let trim = self.trim_gain;
        let mix = self.params.mix;
        let coeff = self.lp_coeff;
        let bypass = self.wet_bypass;
        let dry = 1.0 - mix;
        if bypass {
            for slot in samples.iter_mut() {
                let x = finite_or_zero(*slot);
                let y_sat = (pade_tanh(g * (x + asym)) / g - bias) * normalise;
                *slot = (dry * x + mix * y_sat) * trim;
            }
        } else {
            let mut state = self.lp_state[channel];
            for slot in samples.iter_mut() {
                let x = finite_or_zero(*slot);
                let next = state + (x - state) * coeff;
                state = if next.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    next
                };
                let y_sat = (pade_tanh(g * (state + asym)) / g - bias) * normalise;
                *slot = (dry * x + mix * y_sat) * trim;
            }
            self.lp_state[channel] = state;
        }
    }

    /// 原地处理一个立体声块（`left.len() == right.len()`，取两者较短者）。
    pub fn process(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        upsampled: &mut [f32],
        scratch: &mut [f32],
    ) {
        if !self.ready {
            return;
        }
        let n = left.len().min(right.len());
        if n == 0 || upsampled.len() < n * 2 || scratch.len() < OS_TAPS - 1 + n * 2 {
            return;
        }
        for sample in &mut left[..n] {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
        for sample in &mut right[..n] {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
        if self.idle_silent
            || (self.lp_state[0] == 0.0
                && self.lp_state[1] == 0.0
                && self.oversampler_l.is_silent()
                && self.oversampler_r.is_silent())
        {
            let all_zero =
                left[..n].iter().all(|&s| s == 0.0) && right[..n].iter().all(|&s| s == 0.0);
            if all_zero {
                self.idle_silent = true;
                if !self.modulation_active() {
                    return;
                }
                self.apply_modulation(&mut left[..n], &mut right[..n]);
                return;
            }
            self.idle_silent = false;
        }
        self.oversampler_l
            .upsample(&left[..n], &mut upsampled[..n * 2], scratch);
        self.saturate_channel(0, &mut upsampled[..n * 2]);
        self.oversampler_l
            .downsample(&upsampled[..n * 2], &mut left[..n], scratch);
        self.oversampler_r
            .upsample(&right[..n], &mut upsampled[..n * 2], scratch);
        self.saturate_channel(1, &mut upsampled[..n * 2]);
        self.oversampler_r
            .downsample(&upsampled[..n * 2], &mut right[..n], scratch);
        if self.modulation_active() {
            self.apply_modulation(&mut left[..n], &mut right[..n]);
        }
    }
}

impl Default for TapeSaturation {
    fn default() -> Self {
        Self::new()
    }
}
