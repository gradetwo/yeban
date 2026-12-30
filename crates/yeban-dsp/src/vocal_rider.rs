//! 前瞻式自动人声电平骑乘器（Lookahead Vocal Rider）。
//!
//! 专为大动态人声（主歌低吟 → 副歌嘶喊 → 桥段念白 / 气声）设计：
//! - **人声频段侧链检测**（150 Hz HPF + 4.5 kHz LPF + 25 ms RMS 包络），避免低频喷麦与齿音误触发；
//! - **静音/呼吸门控**（`gate_db` 配合 6 dB 软拐点），句间停顿与换气时平滑回到 `0 dB` 不抬噪；
//! - **可调前瞻延迟线**（`0..=20 ms`，构造期一次性预分配，音频回调零分配），在突袭高音到达前先动推子；
//! - **独立上下推子限幅**（`max_boost_db` / `max_cut_db`）与可调骑乘速度（`speed_ms`）。

#![forbid(unsafe_code)]

use crate::math::{db_to_gain, flush_denormal};
use crate::smoothing::ParamSmoother;

/// `10 * log10(2)`，与 `crate::math::gain_to_db`（`6.020_6 * log2f`）同口径，省去逐样本 `sqrtf`。
const DB_PER_POWER_OCTAVE: f32 = 3.010_3;

/// 最大前瞻时长（ms）。
pub const MAX_LOOKAHEAD_MS: f32 = 20.0;
/// 最小目标电平（dBFS）。
pub const MIN_TARGET_DB: f32 = -36.0;
/// 最大目标电平（dBFS）。
pub const MAX_TARGET_DB: f32 = -6.0;
/// 最大单向推子增益/衰减行程（dB）。
pub const MAX_RANGE_DB: f32 = 18.0;
/// 最小门控阈值（dBFS）。
pub const MIN_GATE_DB: f32 = -60.0;
/// 最大门控阈值（dBFS）。
pub const MAX_GATE_DB: f32 = -18.0;
/// 最小骑乘响应时间（ms）。
pub const MIN_SPEED_MS: f32 = 15.0;
/// 最大骑乘响应时间（ms）。
pub const MAX_SPEED_MS: f32 = 400.0;
/// 最小输出微调（dB）。
pub const MIN_OUTPUT_DB: f32 = -12.0;
/// 最大输出微调（dB）。
pub const MAX_OUTPUT_DB: f32 = 12.0;

/// 自动人声电平骑乘器参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VocalRiderParams {
    /// 器件总开关（`false` = 零延迟直通，等同旁通；默认 `true`）。
    pub enabled: bool,
    /// 目标人声 RMS 电平（dBFS，`-36.0..=-6.0`，默认 `-18.0`）。
    pub target_db: f32,
    /// 最大自动提升量（dB，`0.0..=18.0`，默认 `9.0`）。
    pub max_boost_db: f32,
    /// 最大自动衰减量（dB，`0.0..=18.0`，默认 `9.0`）。
    pub max_cut_db: f32,
    /// 静音/呼吸门控阈值（dBFS，`-60.0..=-18.0`，默认 `-42.0`）。低于该电平平滑回 0 dB。
    pub gate_db: f32,
    /// 推子骑乘速度（ms，`15.0..=400.0`，默认 `80.0`）。越小跟字越紧，越大越偏乐句级。
    pub speed_ms: f32,
    /// 前瞻时间（ms，`0.0..=20.0`，默认 `10.0`）。
    pub lookahead_ms: f32,
    /// 输出电平微调（dB，`-12.0..=12.0`，默认 `0.0`）。
    pub output_db: f32,
    /// 干湿混合比（`0.0..=1.0`，默认 `1.0`）。
    pub mix: f32,
    /// 输出硬上限（dBFS，−24..=0，默认 0）：开启且 mix>0 时按 ±ceiling 限幅。
    pub ceiling_db: f32,
}

impl VocalRiderParams {
    /// 出厂默认参数：`-18 dBFS` 目标、`±9 dB` 推子行程、`-42 dBFS` 呼吸门控、`80 ms` 速度、`10 ms` 前瞻。
    pub const DEFAULT: Self = Self {
        enabled: true,
        target_db: -18.0,
        max_boost_db: 9.0,
        max_cut_db: 9.0,
        gate_db: -42.0,
        speed_ms: 80.0,
        lookahead_ms: 10.0,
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
        Self {
            enabled: self.enabled,
            target_db: clamp_or(
                self.target_db,
                MIN_TARGET_DB,
                MAX_TARGET_DB,
                Self::DEFAULT.target_db,
            ),
            max_boost_db: clamp_or(
                self.max_boost_db,
                0.0,
                MAX_RANGE_DB,
                Self::DEFAULT.max_boost_db,
            ),
            max_cut_db: clamp_or(self.max_cut_db, 0.0, MAX_RANGE_DB, Self::DEFAULT.max_cut_db),
            gate_db: clamp_or(
                self.gate_db,
                MIN_GATE_DB,
                MAX_GATE_DB,
                Self::DEFAULT.gate_db,
            ),
            speed_ms: clamp_or(
                self.speed_ms,
                MIN_SPEED_MS,
                MAX_SPEED_MS,
                Self::DEFAULT.speed_ms,
            ),
            lookahead_ms: clamp_or(
                self.lookahead_ms,
                0.0,
                MAX_LOOKAHEAD_MS,
                Self::DEFAULT.lookahead_ms,
            ),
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
    /// 参数是否处于激活态（`enabled` 且 `mix > 0`）。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.enabled && self.mix > 1e-4
    }
}

impl VocalRiderParams {
    /// 按给定采样率推导前瞻延迟（帧数），与 [`VocalRider::latency_frames`] 及 PDC 上报口径一致。
    #[must_use]
    pub fn latency_frames(self, sample_rate: u32) -> u32 {
        let sr = if sample_rate >= 8_000 {
            sample_rate as f32
        } else {
            crate::DEFAULT_SAMPLE_RATE_F32
        };
        let p = self.sanitised();
        if !p.is_active() {
            return 0;
        }
        libm::roundf(sr * (p.lookahead_ms * 0.001)).max(0.0) as u32
    }
}

impl Default for VocalRiderParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 前瞻式自动人声电平骑乘处理器（零分配实时安全）。
#[derive(Clone, Debug)]
pub struct VocalRider {
    sample_rate: f32,
    params: VocalRiderParams,
    /// 前瞻立体声延迟线（左/右交替或分平面），构造期一次性分配。
    delay_l: Vec<f32>,
    delay_r: Vec<f32>,
    delay_mask: usize,
    delay_write: usize,
    lookahead_frames: usize,
    /// 侧链人声带通（150 Hz 一阶 HPF + 4.5 kHz 一阶 LPF）。
    sc_hpf_alpha: f32,
    sc_lpf_alpha: f32,
    sc_hp_prev_in: f32,
    sc_hp_prev_out: f32,
    sc_lp_state: f32,
    /// 短时 RMS 平方包络（~25 ms）。
    rms_alpha: f32,
    rms_sq: f32,
    /// 推子平滑状态（dB）。
    ride_gain_db: f32,
    /// 上一次 `db_to_gain(ride_gain_db)` 缓存，避免稳态/钳位时逐样本 `exp2f`。
    last_ride_gain_db_bits: u32,
    last_ride_gain_lin: f32,
    attack_coeff: f32,
    release_coeff: f32,
    output_gain: f32,
    mix_smooth: ParamSmoother,
    out_gain_smooth: ParamSmoother,
    params_primed: bool,
    ceiling_gain: f32,
    /// 零延迟立体声联动峰值天花板包络（替代硬截幅，防止人声嘶喊触顶时产生数字削波失真）。
    ceil_env: f32,
    ceil_hold_left: u32,
    ceil_hold_samples: u32,
    ceil_release_coeff: f32,
    /// `gate_db - 3 dB` 对应的功率下界守卫：`rms_sq <= gate_lo_sq_guard` 时 `activity == 0`，跳过 `log2f`。
    gate_lo_sq_guard: f32,
}

impl VocalRider {
    /// 构造并预分配前瞻延迟线（最多 `MAX_LOOKAHEAD_MS`）。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let sr = if sample_rate.is_finite() && sample_rate >= 8_000.0 {
            sample_rate
        } else {
            crate::DEFAULT_SAMPLE_RATE_F32
        };
        let max_frames = ((libm::ceilf(sr * (MAX_LOOKAHEAD_MS * 0.001)) as usize).max(1) + 4)
            .next_power_of_two();
        let mut s = Self {
            sample_rate: sr,
            params: VocalRiderParams::DEFAULT,
            delay_l: vec![0.0; max_frames],
            delay_r: vec![0.0; max_frames],
            delay_mask: max_frames - 1,
            delay_write: 0,
            lookahead_frames: 0,
            sc_hpf_alpha: 0.0,
            sc_lpf_alpha: 0.0,
            sc_hp_prev_in: 0.0,
            sc_hp_prev_out: 0.0,
            sc_lp_state: 0.0,
            rms_alpha: 0.0,
            rms_sq: 0.0,
            ride_gain_db: 0.0,
            last_ride_gain_db_bits: 0.0f32.to_bits(),
            last_ride_gain_lin: 1.0,
            attack_coeff: 0.0,
            release_coeff: 0.0,
            output_gain: 1.0,
            mix_smooth: ParamSmoother::const_with_value(VocalRiderParams::DEFAULT.mix),
            out_gain_smooth: ParamSmoother::const_with_value(1.0),
            params_primed: false,
            ceiling_gain: 1.0,
            ceil_env: 0.0,
            ceil_hold_left: 0,
            ceil_hold_samples: 72,
            ceil_release_coeff: 0.999,
            gate_lo_sq_guard: 0.0,
        };
        s.recompute_fixed_coeffs();
        s.set_params(VocalRiderParams::DEFAULT);
        s
    }

    fn recompute_fixed_coeffs(&mut self) {
        let dt = 1.0 / self.sample_rate;
        let rc_hp = 1.0 / (2.0 * core::f32::consts::PI * 150.0);
        self.sc_hpf_alpha = rc_hp / (rc_hp + dt);
        let rc_lp = 1.0 / (2.0 * core::f32::consts::PI * 4_500.0);
        self.sc_lpf_alpha = dt / (rc_lp + dt);
        // 25 ms RMS 积分窗口
        self.rms_alpha = 1.0 - libm::expf(-1.0 / (0.025 * self.sample_rate));
        // 峰值天花板保护：1.5 ms 保持 + 30 ms 平滑释放
        self.ceil_hold_samples = libm::roundf(0.001_5 * self.sample_rate).max(1.0) as u32;
        self.ceil_release_coeff = libm::expf(-1.0 / (0.030 * self.sample_rate));
        self.mix_smooth.set_sample_rate(self.sample_rate);
        self.out_gain_smooth.set_sample_rate(self.sample_rate);
    }

    /// 更新采样率（零堆分配，适用于实时池复用）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = if sample_rate.is_finite() && sample_rate >= 8_000.0 {
            sample_rate
        } else {
            crate::DEFAULT_SAMPLE_RATE_F32
        };
        if (self.sample_rate - sr).abs() < 1e-3 {
            return;
        }
        self.sample_rate = sr;
        self.recompute_fixed_coeffs();
        self.set_params(self.params);
    }

    /// 更新参数（零分配，可安全在音频线程调用）。
    pub fn set_params(&mut self, params: VocalRiderParams) {
        let p = params.sanitised();
        let was_enabled = self.params.enabled;
        self.params = p;
        let cap = self.delay_l.len().saturating_sub(1);
        let desired = if p.enabled {
            libm::roundf(self.sample_rate * (p.lookahead_ms * 0.001)) as usize
        } else {
            0
        };
        self.lookahead_frames = desired.min(cap);
        if was_enabled && !p.enabled {
            self.delay_l.fill(0.0);
            self.delay_r.fill(0.0);
            self.ride_gain_db = 0.0;
        }

        let release_s = (p.speed_ms * 0.001).max(0.005);
        let attack_s = (release_s * 0.45).max(0.003);
        self.attack_coeff = 1.0 - libm::expf(-1.0 / (attack_s * self.sample_rate));
        self.release_coeff = 1.0 - libm::expf(-1.0 / (release_s * self.sample_rate));
        self.output_gain = db_to_gain(p.output_db);
        if self.params_primed {
            self.mix_smooth.set_target(p.mix);
            self.out_gain_smooth.set_target(self.output_gain);
        } else {
            self.mix_smooth.snap_to(p.mix);
            self.out_gain_smooth.snap_to(self.output_gain);
        }
        self.ceiling_gain = db_to_gain(p.ceiling_db);
        let gate_lo_lin = db_to_gain(p.gate_db - 3.0) * (1.0 - 1.0e-5);
        self.gate_lo_sq_guard = gate_lo_lin * gate_lo_lin;
    }

    /// 当前参数副本。
    #[must_use]
    pub const fn params(&self) -> VocalRiderParams {
        self.params
    }

    /// 当前前瞻延迟（帧数），供 PDC 对齐上报。
    #[must_use]
    pub const fn latency_frames(&self) -> usize {
        self.lookahead_frames
    }

    /// 最近一次计算得到的实时推子增益（dB，用于观测与测试）。
    #[must_use]
    pub const fn current_gain_db(&self) -> f32 {
        self.ride_gain_db
    }

    /// 清空内部延迟线与包络状态。
    pub fn reset(&mut self) {
        self.delay_l.fill(0.0);
        self.delay_r.fill(0.0);
        self.delay_write = 0;
        self.sc_hp_prev_in = 0.0;
        self.sc_hp_prev_out = 0.0;
        self.sc_lp_state = 0.0;
        self.rms_sq = 0.0;
        self.ride_gain_db = 0.0;
        self.last_ride_gain_db_bits = 0.0f32.to_bits();
        self.last_ride_gain_lin = 1.0;
        self.ceil_env = 0.0;
        self.ceil_hold_left = 0;
        self.params_primed = false;
        self.mix_smooth.snap_to(self.params.mix);
        self.out_gain_smooth.snap_to(self.output_gain);
    }

    /// 仅推进侧链检波与推子包络（供 `process_stereo` 与离线 `bake_volume_automation` 共用）。
    #[inline]
    fn advance_detector_stereo(&mut self, in_l: f32, in_r: f32) {
        // 1. 侧链人声带通（150 Hz–4.5 kHz）与短时 RMS 检测（吃当前未延迟信号 ⇒ 实现前瞻）
        let mono = 0.5 * (in_l + in_r);
        let hp = self.sc_hpf_alpha * (self.sc_hp_prev_out + mono - self.sc_hp_prev_in);
        self.sc_hp_prev_in = mono;
        self.sc_hp_prev_out = flush_denormal(hp);
        self.sc_lp_state =
            flush_denormal(self.sc_lp_state + self.sc_lpf_alpha * (hp - self.sc_lp_state));
        let sc = self.sc_lp_state;
        self.rms_sq = flush_denormal(self.rms_sq + self.rms_alpha * (sc * sc - self.rms_sq));

        // 2 & 3. 静音/呼吸软门控权重（gate_db - 3 dB 到 gate_db + 3 dB 线性过渡）与目标推子增益
        let desired_gain_db = if self.rms_sq <= self.gate_lo_sq_guard {
            0.0
        } else {
            let env_db = DB_PER_POWER_OCTAVE * libm::log2f(self.rms_sq.max(1e-12));
            let gate_lo = self.params.gate_db - 3.0;
            let activity = ((env_db - gate_lo) * (1.0 / 6.0)).clamp(0.0, 1.0);
            let raw_delta_db = (self.params.target_db - env_db)
                .clamp(-self.params.max_cut_db, self.params.max_boost_db);
            raw_delta_db * activity
        };

        // 4. 非对称推子平滑（衰减更快防嘶喊爆头，提升更柔和保气口自然）
        let coeff = if desired_gain_db < self.ride_gain_db {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.ride_gain_db =
            flush_denormal(self.ride_gain_db + coeff * (desired_gain_db - self.ride_gain_db));
    }

    /// 处理单帧立体声采样（零分配）。
    #[inline]
    pub fn process_stereo(&mut self, left: f32, right: f32) -> (f32, f32) {
        let in_l = if left.is_finite() { left } else { 0.0 };
        let in_r = if right.is_finite() { right } else { 0.0 };
        if !self.params.enabled {
            return (in_l, in_r);
        }
        self.advance_detector_stereo(in_l, in_r);

        // 5. 前瞻延迟线读取（2 的幂长度 + 位掩码，免逐样本整数取模）
        let mask = self.delay_mask;
        let write = self.delay_write;
        self.delay_l[write] = in_l;
        self.delay_r[write] = in_r;
        let read_idx = write.wrapping_sub(self.lookahead_frames) & mask;
        let dry_l = self.delay_l[read_idx];
        let dry_r = self.delay_r[read_idx];
        self.delay_write = (write + 1) & mask;

        // 6. 应用骑乘增益 + 输出微调 + 干湿混合（全干或推子归零时免 exp2f；live 阶跃经 5 ms 平滑）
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
            return (dry_l, dry_r);
        }
        let gain = if self.ride_gain_db == 0.0 {
            out_gain
        } else {
            let bits = self.ride_gain_db.to_bits();
            if bits != self.last_ride_gain_db_bits {
                self.last_ride_gain_db_bits = bits;
                self.last_ride_gain_lin = db_to_gain(self.ride_gain_db);
            }
            self.last_ride_gain_lin * out_gain
        };
        let effective_gain = (1.0 - mix) + gain * mix;
        let ceil = self.ceiling_gain;
        let raw_l = dry_l * effective_gain;
        let raw_r = dry_r * effective_gain;
        let ax = raw_l.abs().max(raw_r.abs());
        let decayed = if self.ceil_hold_left > 0 {
            self.ceil_hold_left -= 1;
            self.ceil_env
        } else {
            flush_denormal(self.ceil_env * self.ceil_release_coeff)
        };
        if ax >= decayed {
            self.ceil_env = ax;
            self.ceil_hold_left = self.ceil_hold_samples;
        } else {
            self.ceil_env = decayed;
        }
        if self.ceil_env > ceil {
            let scale = ceil / self.ceil_env;
            (
                (raw_l * scale).clamp(-ceil, ceil),
                (raw_r * scale).clamp(-ceil, ceil),
            )
        } else {
            (raw_l, raw_r)
        }
    }

    /// 就地处理立体声块（零分配）。
    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        for i in 0..n {
            let (l, r) = self.process_stereo(left[i], right[i]);
            left[i] = l;
            right[i] = r;
        }
    }

    /// 就地处理单声道块（零分配）。
    pub fn process_mono(&mut self, mono: &mut [f32]) {
        for s in mono.iter_mut() {
            let (l, _) = self.process_stereo(*s, *s);
            *s = l;
        }
    }
    /// 离线分析立体声人声并返回可烘焙至音量自动化轨的 `(frame, gain_db)` 关键点序列。
    ///
    /// - `step_frames`：采样网格步长（默认推荐 `16` 帧，传入 `0` 自动回落到 `16`）；
    /// - `min_delta_db`：稀疏抽稀阈值（dB），相邻输出点变化小于该阈值时自动省略以保持曲线简洁；
    /// - 内部自动补偿 `lookahead_frames` 前瞻偏移，确保烘焙后的自动化曲线与原始干声相位对齐；
    /// - **仅用于离线分析/烘焙**（会分配 `Vec`），不得在实时音频回调中调用。
    #[must_use]
    pub fn bake_volume_automation(
        &self,
        left: &[f32],
        right: &[f32],
        step_frames: usize,
        min_delta_db: f32,
    ) -> Vec<(u64, f32)> {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return Vec::new();
        }
        let step = if step_frames == 0 { 16 } else { step_frames };
        let eps = if min_delta_db.is_finite() {
            min_delta_db.max(0.0)
        } else {
            0.25
        };

        let mut rider = self.clone();
        rider.reset();
        let lookahead = rider.latency_frames();

        let mut points: Vec<(u64, f32)> = Vec::new();
        let mut last_emitted: Option<(u64, f32)> = None;

        for i in 0..frames {
            let in_l = if left[i].is_finite() { left[i] } else { 0.0 };
            let in_r = if right[i].is_finite() { right[i] } else { 0.0 };
            rider.advance_detector_stereo(in_l, in_r);
            if i < lookahead {
                continue;
            }
            let aligned_frame = (i - lookahead) as u64;
            let is_last = i + 1 == frames;
            if !aligned_frame.is_multiple_of(step as u64) && !is_last {
                continue;
            }
            let gain_db = (rider.current_gain_db() + rider.params.output_db) * rider.params.mix;
            let should_emit = match last_emitted {
                None => true,
                Some((_, prev_db)) => is_last || (gain_db - prev_db).abs() >= eps,
            };
            if should_emit {
                points.push((aligned_frame, gain_db));
                last_emitted = Some((aligned_frame, gain_db));
            }
        }
        points
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::gain_to_db;

    fn sine_rms_db(samples: &[f32]) -> f32 {
        let sum_sq: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        let rms = libm::sqrt((sum_sq / samples.len().max(1) as f64).max(1e-18)) as f32;
        gain_to_db(rms)
    }

    #[test]
    fn vocal_rider_levels_whisper_and_shout_toward_target_without_pumping_silence() {
        let sr = 48_000.0;
        let mut rider = VocalRider::new(sr);
        rider.set_params(VocalRiderParams {
            enabled: true,
            target_db: -18.0,
            max_boost_db: 12.0,
            max_cut_db: 12.0,
            gate_db: -42.0,
            speed_ms: 40.0,
            lookahead_ms: 10.0,
            output_db: 0.0,
            mix: 1.0,
            ceiling_db: 0.0,
        });
        assert_eq!(rider.latency_frames(), 480);
        assert_eq!(rider.params().latency_frames(48_000), 480);
        assert_eq!(
            VocalRiderParams {
                lookahead_ms: 0.0,
                ..VocalRiderParams::DEFAULT
            }
            .latency_frames(48_000),
            0
        );

        let freq = 440.0_f32;
        let seg = 16_000usize; // ~333 ms per phrase

        // 1. Quiet verse (-30 dBFS RMS) -> should be boosted substantially toward -18 dBFS
        let quiet_amp = db_to_gain(-30.0) * core::f32::consts::SQRT_2;
        let mut quiet_out = Vec::with_capacity(seg);
        for i in 0..seg {
            let s = quiet_amp * libm::sinf(2.0 * core::f32::consts::PI * freq * i as f32 / sr);
            let (l, _) = rider.process_stereo(s, s);
            quiet_out.push(l);
        }
        let quiet_rms_db = sine_rms_db(&quiet_out[seg / 2..]);
        assert!(
            quiet_rms_db > -22.5 && quiet_rms_db < -14.5,
            "quiet vocal should ride up near -18 dBFS, got {quiet_rms_db:.2} dBFS"
        );

        // 2. Loud chorus (-6 dBFS RMS) -> should be cut substantially toward -18 dBFS
        let loud_amp = db_to_gain(-6.0) * core::f32::consts::SQRT_2;
        let mut loud_out = Vec::with_capacity(seg);
        for i in 0..seg {
            let s = loud_amp * libm::sinf(2.0 * core::f32::consts::PI * freq * i as f32 / sr);
            let (l, _) = rider.process_stereo(s, s);
            loud_out.push(l);
        }
        let loud_rms_db = sine_rms_db(&loud_out[seg / 2..]);
        assert!(
            loud_rms_db > -22.5 && loud_rms_db < -14.5,
            "loud vocal should ride down near -18 dBFS, got {loud_rms_db:.2} dBFS"
        );

        // Dynamic gap between verse and chorus shrank from 24 dB to < 6 dB
        assert!(
            (loud_rms_db - quiet_rms_db).abs() < 6.0,
            "dynamic range should tighten dramatically: quiet={quiet_rms_db:.2}, loud={loud_rms_db:.2}"
        );

        // 3. Breath / room tone (-54 dBFS) -> gate holds rider near 0 dB (no noise pumping)
        let noise_amp = db_to_gain(-54.0) * core::f32::consts::SQRT_2;
        for i in 0..seg * 2 {
            let s = noise_amp * libm::sinf(2.0 * core::f32::consts::PI * freq * i as f32 / sr);
            let _ = rider.process_stereo(s, s);
        }
        assert!(
            rider.current_gain_db().abs() < 1.0,
            "silence/breath below gate should relax back toward 0 dB, got {:.2} dB",
            rider.current_gain_db()
        );
    }
    #[test]
    fn vocal_rider_bake_volume_automation_tracks_whisper_to_shout_dynamics() {
        let sr = 48_000.0_f32;
        let mut rider = VocalRider::new(sr);
        rider.set_params(VocalRiderParams {
            target_db: -18.0,
            max_boost_db: 9.0,
            max_cut_db: 9.0,
            gate_db: -42.0,
            speed_ms: 40.0,
            lookahead_ms: 10.0,
            ..VocalRiderParams::DEFAULT
        });

        // 前 0.25s 轻声低吟（-28 dBFS）→ 后 0.25s 副歌嘶喊（-8 dBFS）
        let half = 12_000usize;
        let total = half * 2;
        let mut sig = vec![0.0_f32; total];
        for (i, sample) in sig.iter_mut().enumerate() {
            let amp = if i < half { 0.056 } else { 0.56 };
            *sample = amp * libm::sinf(core::f32::consts::TAU * 440.0 * i as f32 / sr);
        }

        let pts = rider.bake_volume_automation(&sig, &sig, 16, 0.25);
        assert!(
            pts.len() >= 4,
            "应生成多段骑乘自动化关键点: len={}",
            pts.len()
        );
        // 轻声段中后部应为正向提升
        let whisper_gain = pts
            .iter()
            .filter(|(f, _)| *f >= 6000 && *f < 11000)
            .map(|(_, g)| *g)
            .fold(f32::NEG_INFINITY, f32::max);
        // 嘶喊段中后部应为负向衰减
        let shout_gain = pts
            .iter()
            .filter(|(f, _)| *f >= 18000)
            .map(|(_, g)| *g)
            .fold(f32::INFINITY, f32::min);
        assert!(
            whisper_gain > 2.5,
            "低吟段烘焙增益应为正向提升: {whisper_gain} dB"
        );
        assert!(
            shout_gain < -2.5,
            "嘶喊段烘焙增益应为负向衰减: {shout_gain} dB"
        );

        // step_frames == 0 应按文档约定回落到 16，与显式传入 16 结果一致
        let pts_default_step = rider.bake_volume_automation(&sig, &sig, 0, 0.25);
        assert_eq!(pts_default_step, pts);
    }

    #[test]
    fn vocal_rider_disabled_is_zero_latency_and_transparent() {
        let mut rider = VocalRider::new(48_000.0);
        let params = VocalRiderParams {
            enabled: false,
            lookahead_ms: 10.0,
            output_db: 6.0,
            ..VocalRiderParams::DEFAULT
        };
        assert_eq!(params.latency_frames(48_000), 0);
        rider.set_params(params);
        assert_eq!(rider.latency_frames(), 0);
        assert!(!rider.params.is_active());
        let (l, r) = rider.process_stereo(0.42, -0.31);
        assert_eq!(l, 0.42);
        assert_eq!(r, -0.31);
    }

    #[test]
    fn vocal_rider_mix_zero_is_transparent() {
        let mut rider = VocalRider::new(48_000.0);
        rider.set_params(VocalRiderParams {
            lookahead_ms: 0.0,
            output_db: 6.0,
            mix: 0.0,
            ..VocalRiderParams::DEFAULT
        });
        let (l, r) = rider.process_stereo(0.42, -0.31);
        assert_eq!(l, 0.42);
        assert_eq!(r, -0.31);
    }
    #[test]
    fn vocal_rider_ceiling_bounds_boosted_target() {
        let sr = 48_000.0;
        let run = |ceiling_db: f32| {
            let mut rider = VocalRider::new(sr);
            rider.set_params(VocalRiderParams {
                target_db: -6.0,
                max_boost_db: 18.0,
                max_cut_db: 9.0,
                output_db: 12.0,
                ceiling_db,
                ..VocalRiderParams::DEFAULT
            });
            let mut peak = 0.0f32;
            for i in 0..24_000 {
                let s = 0.08 * libm::sinf(core::f32::consts::TAU * 1000.0 * i as f32 / sr);
                let (l, r) = rider.process_stereo(s, s);
                peak = peak.max(l.abs()).max(r.abs());
            }
            peak
        };
        let unlimited = run(0.0);
        assert!(
            unlimited <= 1.0 + 1e-5,
            "默认 0 dBFS ceiling 应钳住推爆: {unlimited}"
        );
        let ceil = 10f32.powf(-12.0 / 20.0);
        let limited = run(-12.0);
        assert!(
            limited <= ceil + 1e-5,
            "ceiling -12 应钳到 -12 dBFS: {limited}"
        );
    }

    #[test]
    fn vocal_rider_ceiling_guard_limits_smoothly_without_hard_clip_aliasing() {
        let sr = 48_000.0_f32;
        let mut rider = VocalRider::new(sr);
        rider.set_params(VocalRiderParams {
            enabled: true,
            target_db: -6.0,
            max_boost_db: 12.0,
            max_cut_db: 0.0,
            gate_db: -50.0,
            speed_ms: 40.0,
            lookahead_ms: 10.0,
            output_db: 6.0,
            mix: 1.0,
            ceiling_db: -6.0,
        });
        let ceil = db_to_gain(-6.0);
        let n = 24_000usize;
        let mut l: Vec<f32> = (0..n)
            .map(|i| 0.5 * (core::f32::consts::TAU * 1000.0 * i as f32 / sr).sin())
            .collect();
        let mut r = l.clone();
        rider.process_block(&mut l, &mut r);
        let peak = l.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        assert!(
            peak <= ceil + 1e-5,
            "输出峰值不得超过天花板：peak={peak}, ceil={ceil}"
        );
        // Steady-state 1 kHz sine after envelope settles should have very low 3rd harmonic THD (< -35 dB)
        // whereas hard clipping at ~2x ceiling creates ~-10 dB 3rd harmonic!
        let slice = &l[12_000..20_000];
        let dft_mag = |f: f32| -> f64 {
            let mut re = 0.0f64;
            let mut im = 0.0f64;
            let w = core::f64::consts::TAU * f64::from(f) / f64::from(sr);
            for (i, &v) in slice.iter().enumerate() {
                let win =
                    0.5 - 0.5 * (core::f64::consts::TAU * i as f64 / slice.len() as f64).cos();
                re += f64::from(v) * win * (w * i as f64).cos();
                im -= f64::from(v) * win * (w * i as f64).sin();
            }
            (re * re + im * im).sqrt()
        };
        let f1 = dft_mag(1000.0);
        let f3 = dft_mag(3000.0);
        let ratio_db = 20.0 * (f3 / f1.max(1e-12)).log10();
        assert!(
            ratio_db < -40.0,
            "包络天花板限幅应消除硬削波三次谐波：3rd/1st={ratio_db:.1} dB"
        );
    }

    #[test]
    fn live_mix_and_output_step_is_smoothed() {
        let sr = 48_000.0;
        let mut rider = VocalRider::new(sr);
        let mut p = VocalRiderParams {
            enabled: true,
            lookahead_ms: 0.0,
            mix: 0.0,
            output_db: -6.0,
            ..VocalRiderParams::DEFAULT
        };
        rider.set_params(p);
        let mut l1 = vec![0.35_f32; 512];
        let mut r1 = l1.clone();
        rider.process_block(&mut l1, &mut r1);
        let last_before = l1[511];

        p.mix = 1.0;
        p.output_db = 6.0;
        rider.set_params(p);
        let mut l2 = vec![0.35_f32; 512];
        let mut r2 = l2.clone();
        rider.process_block(&mut l2, &mut r2);
        let boundary_jump = (l2[0] - last_before).abs();
        assert!(
            boundary_jump < 0.05,
            "live mix/output_db step should be smoothed without click: jump={boundary_jump:.5}"
        );
    }

    #[test]
    fn latency_frames_matches_is_active_for_zero_mix() {
        let inactive_mix = VocalRiderParams {
            enabled: true,
            mix: 0.0,
            lookahead_ms: 10.0,
            ..VocalRiderParams::DEFAULT
        };
        assert!(!inactive_mix.is_active());
        assert_eq!(inactive_mix.latency_frames(48_000), 0);

        let active = VocalRiderParams {
            enabled: true,
            mix: 1.0,
            lookahead_ms: 10.0,
            ..VocalRiderParams::DEFAULT
        };
        assert!(active.is_active());
        assert_eq!(active.latency_frames(48_000), 480);
    }
}
