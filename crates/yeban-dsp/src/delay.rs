//! 立体声延迟：ping-pong 交叉馈送 + 反馈路径里的高频阻尼。[ARCH-RT-001]

use crate::math::finite_or_zero;
use crate::math::flush_denormal;
use crate::smoothing::ParamSmoother;

/// 延迟线能装下的最长时间（秒）。20 BPM 的四分音符要 3 s，
pub const MAX_DELAY_SECONDS: f32 = 2.0;

/// 延迟线长度的硬上限，免得 192 kHz 宿主每声道占 1.5 MB。
const MAX_DELAY_SAMPLES: usize = 192_000;

/// 延迟时间滑行的一阶时间常数（秒，约 26 ms，按采样率自适应换算）。
const TIME_SLEW_TAU_S: f32 = 0.026;

/// 反馈低通的范围下限：1.0 = 全开，[`DAMP_MIN`] = 重阻尼。
const DAMP_MIN: f32 = 0.05;
/// 反馈高通截止频率（Hz）：清理长反馈回声中堆积的直流与次低频浑浊，不影响干声。
const FEEDBACK_HPF_HZ: f32 = 120.0;

/// 延迟参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DelayParams {
    /// 延迟时间（秒）。
    pub time_s: f32,
    /// 回声重复次数对应的反馈量，0..0.95；再高这条线就不衰减了。
    pub feedback: f32,
    /// 叠加到干信号上的湿电平（与被替换掉的延迟同一约定，既有音色因此保持平衡）。
    pub mix: f32,
    /// 0 = 明亮的重复，1 = 每一次重复都失去高频。
    pub damp: f32,
    /// 交叉馈送两个声道，让回声左右交替。
    pub ping_pong: bool,
    /// 湿声输出增益（dB，−24..=24，缺省 0）：只作用于延迟湿声，用于压低/抬升回声。
    pub output_db: f32,
    /// 输出硬上限（dBFS，−24..=0，缺省 0）：干声 + 湿声混合后按 ±ceiling 限幅。
    pub ceiling_db: f32,
}

impl DelayParams {
    /// 默认（与契约 `DelayStageParams::default` 一致）：300 ms、反馈 0.3、湿 0、无阻尼、乒乓交叉。
    /// 湿 0 使静态 `delay_mix: 0` 的强制实例化只建级、不出湿声，自动化泳道再抬 mix。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            time_s: 0.3,
            feedback: 0.3,
            mix: 0.0,
            damp: 0.0,
            ping_pong: true,
            output_db: 0.0,
            ceiling_db: 0.0,
        }
    }
}

impl Default for DelayParams {
    fn default() -> Self {
        Self::new()
    }
}

/// 立体声延迟线（两条线各自独立，状态互不共享）。
pub struct Delay {
    lines: [Vec<f32>; 2],
    /// 阻尼滤波器的一极点状态，每声道一个。
    damp_state: [f32; 2],
    /// 反馈高通的一极点低频跟踪状态，每声道一个（用于消除长反馈低频淤积）。
    hpf_state: [f32; 2],
    /// 反馈高通的一极点系数（由 `sample_rate` 与 `FEEDBACK_HPF_HZ` 导出）。
    hpf_coeff: f32,
    /// 延迟时间滑行的一极点系数（由 `sample_rate` 与 `TIME_SLEW_TAU_S` 导出）。
    time_slew: f32,
    index: usize,
    /// 当前（已滑行的）与目标的延迟量，单位样本。
    samples: f32,
    target: f32,
    sample_rate: f32,
    ready: bool,
    /// 延迟线与阻尼态全零且尚未收到非零输入：全零块可直接跳过逐样本插值与滤波。
    idle_silent: bool,
    cached_output_db_bits: u32,
    cached_wet_gain: f32,
    cached_ceiling_db_bits: u32,
    cached_ceiling: f32,
    /// `mix` / `feedback` / `damp` / `wet_gain` 的 τ ≈ 5 ms 实时平滑器。
    mix_smooth: ParamSmoother,
    feedback_smooth: ParamSmoother,
    damp_smooth: ParamSmoother,
    wet_gain_smooth: ParamSmoother,
    /// 首个活跃块是否已吸附平滑器初值（避免初始静态测试产生冷启动斜坡）。
    params_primed: bool,
}

impl Delay {
    /// 构造一个**未配置**的实例（直通）。缓冲区在 [`Self::configure`] 里分配。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            lines: [Vec::new(), Vec::new()],
            damp_state: [0.0; 2],
            hpf_state: [0.0; 2],
            hpf_coeff: 0.0156, // ~120 Hz @ 48 kHz
            time_slew: 0.0008, // ~26 ms @ 48 kHz
            index: 0,
            samples: 0.0,
            target: 0.0,
            sample_rate: crate::DEFAULT_SAMPLE_RATE_F32,
            ready: false,
            idle_silent: true,
            cached_output_db_bits: 0.0_f32.to_bits(),
            cached_wet_gain: 1.0,
            cached_ceiling_db_bits: 0.0_f32.to_bits(),
            cached_ceiling: 1.0,
            mix_smooth: ParamSmoother::const_with_value(0.0),
            feedback_smooth: ParamSmoother::const_with_value(0.3),
            damp_smooth: ParamSmoother::const_with_value(0.0),
            wet_gain_smooth: ParamSmoother::const_with_value(1.0),
            params_primed: false,
        }
    }

    /// 按 `sample_rate` 分配两条延迟线 [ARCH-RT-001]。
    pub fn configure(&mut self, sample_rate: f32) {
        let sample_rate = crate::math::sanitise_sample_rate(sample_rate);
        let max = ((MAX_DELAY_SECONDS * sample_rate) as usize).clamp(64, MAX_DELAY_SAMPLES);
        for line in self.lines.iter_mut() {
            line.clear();
            line.resize(max + 2, 0.0);
        }
        self.index = 0;
        self.samples = 0.0;
        self.target = 0.0;
        self.sample_rate = sample_rate;
        self.damp_state = [0.0; 2];
        self.hpf_state = [0.0; 2];
        self.hpf_coeff = (1.0
            - libm::expf(-core::f32::consts::TAU * FEEDBACK_HPF_HZ / sample_rate))
        .clamp(1e-5, 0.5);
        self.time_slew =
            (1.0 - libm::expf(-1.0 / (TIME_SLEW_TAU_S * sample_rate))).clamp(1e-5, 0.5);
        self.mix_smooth.set_sample_rate(sample_rate);
        self.feedback_smooth.set_sample_rate(sample_rate);
        self.damp_smooth.set_sample_rate(sample_rate);
        self.wet_gain_smooth.set_sample_rate(sample_rate);
        self.params_primed = false;
        self.ready = true;
        self.idle_silent = true;
    }

    /// 是否已经过 [`Self::configure`]。
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.ready
    }

    /// 清空延迟线、阻尼状态**与抽头位置**（不重新分配）。
    pub fn reset(&mut self) {
        for line in self.lines.iter_mut() {
            line.fill(0.0);
        }
        self.damp_state = [0.0; 2];
        self.hpf_state = [0.0; 2];
        self.index = 0;
        self.samples = 0.0;
        self.target = 0.0;
        self.params_primed = false;
        self.idle_silent = true;
    }

    /// 本实例能产生的最长延迟（秒）。
    #[must_use]
    pub fn max_seconds(&self) -> f32 {
        self.lines[0].len().saturating_sub(2) as f32 / self.sample_rate
    }

    /// 计算一次双声道共用的四点 Catmull-Rom / Hermite 三次插值抽头位置与小数权（绝不 panic）。
    #[inline]
    fn read_tap_hermite4(
        len: usize,
        index: usize,
        delay: f32,
    ) -> (usize, usize, usize, usize, f32) {
        let mut position = index as f32 - delay;
        while position < 0.0 {
            position += len as f32;
        }
        let mut idx0 = position as usize;
        let fraction = position - idx0 as f32;
        if idx0 >= len {
            idx0 %= len;
        }
        let idx_m1 = if idx0 == 0 { len - 1 } else { idx0 - 1 };
        let idx1 = if idx0 + 1 == len { 0 } else { idx0 + 1 };
        let idx2 = if idx1 + 1 == len { 0 } else { idx1 + 1 };
        (idx_m1, idx0, idx1, idx2, fraction)
    }

    /// 原地处理一个块：湿信号以 `mix` **叠加**到干信号上。
    pub fn process(&mut self, params: DelayParams, left: &mut [f32], right: &mut [f32]) {
        if !self.ready || self.lines[0].is_empty() {
            return;
        }
        let len = self.lines[0].len();
        let max = (len.saturating_sub(3)) as f32;
        let time = if params.time_s.is_finite() {
            params.time_s.clamp(0.001, self.max_seconds())
        } else {
            0.001
        };
        let target = (time * self.sample_rate).min(max);
        if self.samples <= 0.0 {
            self.samples = target;
        }
        self.target = target;
        if self.idle_silent {
            let mut all_zero = true;
            for (&l, &r) in left.iter().zip(right.iter()) {
                if crate::math::finite_or_zero(l) != 0.0 || crate::math::finite_or_zero(r) != 0.0 {
                    all_zero = false;
                    break;
                }
            }
            if all_zero {
                let n = left.len().min(right.len());
                left[..n].fill(0.0);
                right[..n].fill(0.0);
                self.samples = target;
                return;
            }
            self.idle_silent = false;
        }
        let feedback = if params.feedback.is_finite() {
            params.feedback.clamp(0.0, 0.95)
        } else {
            0.0
        };
        let mix = if params.mix.is_finite() {
            params.mix.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let damp = if params.damp.is_finite() {
            params.damp.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let output_db = if params.output_db.is_finite() {
            params.output_db.clamp(-24.0, 24.0)
        } else {
            0.0
        };
        let out_bits = output_db.to_bits();
        if out_bits != self.cached_output_db_bits {
            self.cached_output_db_bits = out_bits;
            self.cached_wet_gain = if output_db == 0.0 {
                1.0
            } else {
                libm::powf(10.0, output_db * 0.05)
            };
        }
        let ceiling_db = if params.ceiling_db.is_finite() {
            params.ceiling_db.clamp(-24.0, 0.0)
        } else {
            0.0
        };
        let ceil_bits = ceiling_db.to_bits();
        if ceil_bits != self.cached_ceiling_db_bits {
            self.cached_ceiling_db_bits = ceil_bits;
            self.cached_ceiling = if ceiling_db == 0.0 {
                1.0
            } else {
                libm::powf(10.0, ceiling_db * 0.05)
            };
        }
        let wet_gain = self.cached_wet_gain;
        let ceiling = self.cached_ceiling;
        if !self.params_primed {
            self.mix_smooth.snap_to(mix);
            self.feedback_smooth.snap_to(feedback);
            self.damp_smooth.snap_to(damp);
            self.wet_gain_smooth.snap_to(wet_gain);
            self.params_primed = true;
        } else {
            self.mix_smooth.set_target(mix);
            self.feedback_smooth.set_target(feedback);
            self.damp_smooth.set_target(damp);
            self.wet_gain_smooth.set_target(wet_gain);
        }
        let settled = self.mix_smooth.is_settled()
            && self.feedback_smooth.is_settled()
            && self.damp_smooth.is_settled()
            && self.wet_gain_smooth.is_settled();

        let [line_l, line_r] = &mut self.lines;
        let mut index = self.index;
        let mut damp_l = self.damp_state[0];
        let mut damp_r = self.damp_state[1];
        let mut hpf_l = self.hpf_state[0];
        let mut hpf_r = self.hpf_state[1];
        let hpf_coeff = self.hpf_coeff;
        let ping_pong = params.ping_pong;

        if settled && self.samples == self.target && self.samples == (self.samples as usize) as f32
        {
            let damp_coeff = 1.0 - damp * (1.0 - DAMP_MIN);
            let wet_scale = mix * wet_gain;
            let offset = (self.samples as usize) % len;
            let mut read_idx = if index >= offset {
                index - offset
            } else {
                index + len - offset
            };
            for (dry_l, dry_r) in left.iter_mut().zip(right.iter_mut()) {
                let input_l = finite_or_zero(*dry_l);
                let input_r = finite_or_zero(*dry_r);
                let delayed_l = line_l[read_idx];
                let delayed_r = line_r[read_idx];

                let dl = damp_l + (delayed_l - damp_l) * damp_coeff;
                let dr = damp_r + (delayed_r - damp_r) * damp_coeff;
                damp_l = flush_denormal(dl);
                damp_r = flush_denormal(dr);

                hpf_l += (damp_l - hpf_l) * hpf_coeff;
                hpf_r += (damp_r - hpf_r) * hpf_coeff;
                if hpf_l.abs() < f32::MIN_POSITIVE {
                    hpf_l = 0.0;
                }
                if hpf_r.abs() < f32::MIN_POSITIVE {
                    hpf_r = 0.0;
                }
                let fb_l = damp_l - hpf_l;
                let fb_r = damp_r - hpf_r;

                if ping_pong {
                    let mono = (input_l + input_r) * 0.5;
                    let wl = mono + fb_r * feedback;
                    let wr = fb_l * feedback;
                    line_l[index] = flush_denormal(wl);
                    line_r[index] = flush_denormal(wr);
                } else {
                    let wl = input_l + fb_l * feedback;
                    let wr = input_r + fb_r * feedback;
                    line_l[index] = flush_denormal(wl);
                    line_r[index] = flush_denormal(wr);
                }

                *dry_l = (input_l + delayed_l * wet_scale).clamp(-ceiling, ceiling);
                *dry_r = (input_r + delayed_r * wet_scale).clamp(-ceiling, ceiling);

                index += 1;
                if index == len {
                    index = 0;
                }
                read_idx += 1;
                if read_idx == len {
                    read_idx = 0;
                }
            }
            self.index = index;
            self.damp_state = [damp_l, damp_r];
            self.hpf_state = [hpf_l, hpf_r];
            return;
        }

        let mut samples = self.samples;
        let target = self.target;
        let time_slew = self.time_slew;
        let mut mix_sm = self.mix_smooth;
        let mut fb_sm = self.feedback_smooth;
        let mut damp_sm = self.damp_smooth;
        let mut wg_sm = self.wet_gain_smooth;
        let is_int_steady = samples == target && samples == (samples as usize) as f32;
        let mut read_idx = if is_int_steady {
            let offset = (samples as usize) % len;
            if index >= offset {
                index - offset
            } else {
                index + len - offset
            }
        } else {
            0
        };
        for (dry_l, dry_r) in left.iter_mut().zip(right.iter_mut()) {
            let input_l = finite_or_zero(*dry_l);
            let input_r = finite_or_zero(*dry_r);
            let (delayed_l, delayed_r) = if is_int_steady {
                (line_l[read_idx], line_r[read_idx])
            } else {
                let (idx_m1, idx0, idx1, idx2, fraction) =
                    Self::read_tap_hermite4(len, index, samples);
                (
                    crate::math::hermite4(
                        line_l[idx_m1],
                        line_l[idx0],
                        line_l[idx1],
                        line_l[idx2],
                        fraction,
                    ),
                    crate::math::hermite4(
                        line_r[idx_m1],
                        line_r[idx0],
                        line_r[idx1],
                        line_r[idx2],
                        fraction,
                    ),
                )
            };

            let cur_mix = mix_sm.process();
            let cur_fb = fb_sm.process();
            let cur_damp = damp_sm.process();
            let cur_wg = wg_sm.process();
            let damp_coeff = 1.0 - cur_damp * (1.0 - DAMP_MIN);

            let dl = damp_l + (delayed_l - damp_l) * damp_coeff;
            let dr = damp_r + (delayed_r - damp_r) * damp_coeff;
            damp_l = flush_denormal(dl);
            damp_r = flush_denormal(dr);

            hpf_l += (damp_l - hpf_l) * hpf_coeff;
            hpf_r += (damp_r - hpf_r) * hpf_coeff;
            if hpf_l.abs() < f32::MIN_POSITIVE {
                hpf_l = 0.0;
            }
            if hpf_r.abs() < f32::MIN_POSITIVE {
                hpf_r = 0.0;
            }
            let fb_l = damp_l - hpf_l;
            let fb_r = damp_r - hpf_r;

            if ping_pong {
                let mono = (input_l + input_r) * 0.5;
                let wl = mono + fb_r * cur_fb;
                let wr = fb_l * cur_fb;
                line_l[index] = flush_denormal(wl);
                line_r[index] = flush_denormal(wr);
            } else {
                let wl = input_l + fb_l * cur_fb;
                let wr = input_r + fb_r * cur_fb;
                line_l[index] = flush_denormal(wl);
                line_r[index] = flush_denormal(wr);
            }

            let wet_scale = cur_mix * cur_wg;
            *dry_l = (input_l + delayed_l * wet_scale).clamp(-ceiling, ceiling);
            *dry_r = (input_r + delayed_r * wet_scale).clamp(-ceiling, ceiling);

            index += 1;
            if index == len {
                index = 0;
            }
            if is_int_steady {
                read_idx += 1;
                if read_idx == len {
                    read_idx = 0;
                }
            } else {
                samples += (target - samples) * time_slew;
            }
        }
        if (target - samples).abs() < 1e-4 {
            samples = target;
        }
        self.index = index;
        self.samples = samples;
        self.damp_state = [damp_l, damp_r];
        self.hpf_state = [hpf_l, hpf_r];
        self.mix_smooth = mix_sm;
        self.feedback_smooth = fb_sm;
        self.damp_smooth = damp_sm;
        self.wet_gain_smooth = wg_sm;
    }

    /// 原地单声道快速路径（非 ping-pong 场景跳过立体声 scratch 拷贝与双线处理，零分配）。
    pub fn process_mono(&mut self, params: DelayParams, mono: &mut [f32]) {
        if !self.ready || self.lines[0].is_empty() {
            return;
        }
        let len = self.lines[0].len();
        let max = (len.saturating_sub(3)) as f32;
        let time = if params.time_s.is_finite() {
            params.time_s.clamp(0.001, self.max_seconds())
        } else {
            0.001
        };
        let target = (time * self.sample_rate).min(max);
        if self.samples <= 0.0 {
            self.samples = target;
        }
        self.target = target;
        if self.idle_silent {
            if mono.iter().all(|&s| finite_or_zero(s) == 0.0) {
                mono.fill(0.0);
                self.samples = target;
                return;
            }
            self.idle_silent = false;
        }
        let feedback = if params.feedback.is_finite() {
            params.feedback.clamp(0.0, 0.95)
        } else {
            0.0
        };
        let mix = if params.mix.is_finite() {
            params.mix.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let damp = if params.damp.is_finite() {
            params.damp.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let output_db = if params.output_db.is_finite() {
            params.output_db.clamp(-24.0, 24.0)
        } else {
            0.0
        };
        let out_bits = output_db.to_bits();
        if out_bits != self.cached_output_db_bits {
            self.cached_output_db_bits = out_bits;
            self.cached_wet_gain = if output_db == 0.0 {
                1.0
            } else {
                libm::powf(10.0, output_db * 0.05)
            };
        }
        let ceiling_db = if params.ceiling_db.is_finite() {
            params.ceiling_db.clamp(-24.0, 0.0)
        } else {
            0.0
        };
        let ceil_bits = ceiling_db.to_bits();
        if ceil_bits != self.cached_ceiling_db_bits {
            self.cached_ceiling_db_bits = ceil_bits;
            self.cached_ceiling = if ceiling_db == 0.0 {
                1.0
            } else {
                libm::powf(10.0, ceiling_db * 0.05)
            };
        }
        let wet_gain = self.cached_wet_gain;
        let ceiling = self.cached_ceiling;
        if !self.params_primed {
            self.mix_smooth.snap_to(mix);
            self.feedback_smooth.snap_to(feedback);
            self.damp_smooth.snap_to(damp);
            self.wet_gain_smooth.snap_to(wet_gain);
            self.params_primed = true;
        } else {
            self.mix_smooth.set_target(mix);
            self.feedback_smooth.set_target(feedback);
            self.damp_smooth.set_target(damp);
            self.wet_gain_smooth.set_target(wet_gain);
        }
        let settled = self.mix_smooth.is_settled()
            && self.feedback_smooth.is_settled()
            && self.damp_smooth.is_settled()
            && self.wet_gain_smooth.is_settled();

        let line = &mut self.lines[0];
        let mut index = self.index;
        let mut damp_s = self.damp_state[0];
        let mut hpf_s = self.hpf_state[0];
        let hpf_coeff = self.hpf_coeff;

        if settled && self.samples == self.target && self.samples == (self.samples as usize) as f32
        {
            let damp_coeff = 1.0 - damp * (1.0 - DAMP_MIN);
            let wet_scale = mix * wet_gain;
            let offset = (self.samples as usize) % len;
            let mut read_idx = if index >= offset {
                index - offset
            } else {
                index + len - offset
            };
            for dry in mono.iter_mut() {
                let input = finite_or_zero(*dry);
                let delayed = line[read_idx];
                damp_s = flush_denormal(damp_s + (delayed - damp_s) * damp_coeff);
                hpf_s += (damp_s - hpf_s) * hpf_coeff;
                if hpf_s.abs() < f32::MIN_POSITIVE {
                    hpf_s = 0.0;
                }
                let fb = damp_s - hpf_s;
                line[index] = flush_denormal(input + fb * feedback);
                *dry = (input + delayed * wet_scale).clamp(-ceiling, ceiling);
                index += 1;
                if index == len {
                    index = 0;
                }
                read_idx += 1;
                if read_idx == len {
                    read_idx = 0;
                }
            }
            self.index = index;
            self.damp_state[0] = damp_s;
            self.hpf_state[0] = hpf_s;
            return;
        }

        let mut samples = self.samples;
        let target = self.target;
        let time_slew = self.time_slew;
        let mut mix_sm = self.mix_smooth;
        let mut fb_sm = self.feedback_smooth;
        let mut damp_sm = self.damp_smooth;
        let mut wg_sm = self.wet_gain_smooth;
        let is_int_steady = samples == target && samples == (samples as usize) as f32;
        let mut read_idx = if is_int_steady {
            let offset = (samples as usize) % len;
            if index >= offset {
                index - offset
            } else {
                index + len - offset
            }
        } else {
            0
        };
        for dry in mono.iter_mut() {
            let input = finite_or_zero(*dry);
            let delayed = if is_int_steady {
                line[read_idx]
            } else {
                let (idx_m1, idx0, idx1, idx2, fraction) =
                    Self::read_tap_hermite4(len, index, samples);
                crate::math::hermite4(line[idx_m1], line[idx0], line[idx1], line[idx2], fraction)
            };
            let cur_mix = mix_sm.process();
            let cur_fb = fb_sm.process();
            let cur_damp = damp_sm.process();
            let cur_wg = wg_sm.process();
            let damp_coeff = 1.0 - cur_damp * (1.0 - DAMP_MIN);
            damp_s = flush_denormal(damp_s + (delayed - damp_s) * damp_coeff);
            hpf_s += (damp_s - hpf_s) * hpf_coeff;
            if hpf_s.abs() < f32::MIN_POSITIVE {
                hpf_s = 0.0;
            }
            let fb = damp_s - hpf_s;
            line[index] = flush_denormal(input + fb * cur_fb);
            *dry = (input + delayed * cur_mix * cur_wg).clamp(-ceiling, ceiling);
            index += 1;
            if index == len {
                index = 0;
            }
            if is_int_steady {
                read_idx += 1;
                if read_idx == len {
                    read_idx = 0;
                }
            } else {
                samples += (target - samples) * time_slew;
            }
        }
        if (target - samples).abs() < 1e-4 {
            samples = target;
        }
        self.index = index;
        self.samples = samples;
        self.damp_state[0] = damp_s;
        self.hpf_state[0] = hpf_s;
        self.mix_smooth = mix_sm;
        self.feedback_smooth = fb_sm;
        self.damp_smooth = damp_sm;
        self.wet_gain_smooth = wg_sm;
    }
}

impl Default for Delay {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{Delay, DelayParams};
    use crate::device_param::{DelayStageParams, delay_params_from_stage};

    /// 渲染缺省必须与契约缺省（`DelayStageParams::default` 经投影）逐字段一致：
    /// 静态 `delay_mix: 0` 被强制实例化时只建级、不出湿声，自动化泳道再抬 mix。
    #[test]
    fn default_params_match_contract_defaults() {
        assert_eq!(
            DelayParams::default(),
            delay_params_from_stage(&DelayStageParams::default(), 120.0)
        );
        assert_eq!(DelayParams::new(), DelayParams::default());
    }

    /// 缺省 mix 为 0 ⇒ 处理后逐样本等于干声；显式 mix 0.2 时延迟尾巴可听（红绿对照）。
    #[test]
    fn default_mix_is_dry_only_while_explicit_mix_echoes() {
        let frames = 20_000;
        let mut impulse = vec![0.0f32; frames];
        impulse[0] = 1.0;

        let mut dry_l = impulse.clone();
        let mut dry_r = vec![0.0f32; frames];
        let mut delay = Delay::new();
        delay.configure(48_000.0);
        delay.process(DelayParams::default(), &mut dry_l, &mut dry_r);
        assert!(dry_l == impulse, "default mix must add no wet signal");
        assert!(dry_r.iter().all(|&s| s == 0.0));

        let mut wet_l = impulse.clone();
        let mut wet_r = vec![0.0f32; frames];
        let mut delay = Delay::new();
        delay.configure(48_000.0);
        delay.process(
            DelayParams {
                mix: 0.2,
                ..DelayParams::default()
            },
            &mut wet_l,
            &mut wet_r,
        );
        let peak = wet_l[1..]
            .iter()
            .chain(wet_r[1..].iter())
            .fold(0.0f32, |a, &s| a.max(s.abs()));
        assert!(
            peak > 0.0,
            "explicit mix 0.2 must produce an audible echo tail, peak={peak}"
        );
    }

    #[test]
    fn feedback_hpf_cleans_sub_bass_buildup_in_long_repeats() {
        let sr = 48_000.0_f32;
        let frames = 48_000;
        let burst = 4_800; // 100 ms burst
        let run_tail_rms = |freq_hz: f32| {
            let mut l = vec![0.0_f32; frames];
            let mut r = vec![0.0_f32; frames];
            for i in 0..burst {
                let s = 0.5 * libm::sinf(core::f32::consts::TAU * freq_hz * i as f32 / sr);
                l[i] = s;
                r[i] = s;
            }
            let mut delay = Delay::new();
            delay.configure(sr);
            delay.process(
                DelayParams {
                    time_s: 0.1,
                    feedback: 0.75,
                    mix: 1.0,
                    damp: 0.0,
                    ping_pong: false,
                    output_db: 0.0,
                    ceiling_db: 0.0,
                },
                &mut l,
                &mut r,
            );
            // 测量第 4~8 次回声（0.4s..0.9s）的 RMS
            let slice = &l[19_200..43_200];
            let e: f32 = slice.iter().map(|&x| x * x).sum();
            (e / slice.len() as f32).sqrt()
        };
        let sub_rms = run_tail_rms(45.0);
        let mid_rms = run_tail_rms(1_000.0);
        assert!(
            sub_rms < mid_rms * 0.35,
            "feedback HPF should attenuate 45 Hz sub buildup far more than 1 kHz: sub={sub_rms:.4} mid={mid_rms:.4}"
        );
    }

    #[test]
    fn fractional_delay_hermite4_preserves_hf_across_feedback_repeats() {
        // 133 BPM 1/16 note @ 48 kHz ≈ 5413.53 样本（半样本偏移最恶劣情况）：
        // 2 点线性插值在 10 kHz 下每轮衰减 ~2.4 dB，5 轮后损失 ~12 dB（幅度剩 ~0.25）；
        // 4 点 Hermite 插值应保持极高高频保真度。
        let sr = 48_000.0_f32;
        let delay_samples = 5413.5_f32;
        let time_s = delay_samples / sr;
        let burst = 2_048;
        let frames = (delay_samples * 5.0) as usize + burst;
        let mut l = vec![0.0_f32; frames];
        let mut r = vec![0.0_f32; frames];
        for i in 0..burst {
            let s = 0.5 * libm::sinf(core::f32::consts::TAU * 10_000.0 * i as f32 / sr);
            l[i] = s;
            r[i] = s;
        }
        let mut delay = Delay::new();
        delay.configure(sr);
        delay.process(
            DelayParams {
                time_s,
                feedback: 0.90,
                mix: 1.0,
                damp: 0.0,
                ping_pong: false,
                output_db: 0.0,
                ceiling_db: 0.0,
            },
            &mut l,
            &mut r,
        );
        // 第 4 次回声区间
        let start = (delay_samples * 4.0) as usize + 256;
        let end = start + 1024;
        let rms4 =
            (l[start..end].iter().map(|&x| x * x).sum::<f32>() / (end - start) as f32).sqrt();
        // 理论无插值损耗幅度：0.5 / sqrt(2) * 0.9^4 ≈ 0.232
        assert!(
            rms4 > 0.19,
            "10 kHz 经 4 次半样本分数延迟反馈后仍应保持高保真，实际 rms4={rms4:.4}"
        );
    }
    #[test]
    fn delay_output_db_trims_wet_and_ceiling_bounds_sum() {
        let sr = 48_000.0_f32;
        let frames = 2000usize;
        let run = |params: DelayParams| {
            let mut l = vec![0.0f32; frames];
            let mut r = vec![0.0f32; frames];
            l[0] = 0.9;
            r[0] = 0.9;
            let mut delay = Delay::new();
            delay.configure(sr);
            delay.process(params, &mut l, &mut r);
            let wet_peak = l[600..900].iter().fold(0.0f32, |a, &v| a.max(v.abs()));
            (l, r, wet_peak)
        };
        let base = DelayParams {
            time_s: 0.0125, // 600 samples
            feedback: 0.0,
            mix: 1.0,
            damp: 0.0,
            ping_pong: false,
            output_db: 0.0,
            ceiling_db: 0.0,
        };
        let (_, _, peak_base) = run(base);
        let (_, _, peak_minus6) = run(DelayParams {
            output_db: -6.0,
            ..base
        });
        assert!(peak_base > 0.5, "基准回声应可闻: {peak_base}");
        let ratio = peak_minus6 / peak_base;
        assert!(
            (ratio - 0.501).abs() < 0.03,
            "output_db=-6 应约 0.5x 湿声: ratio={ratio}"
        );
        let ceil = 10f32.powf(-12.0 / 20.0);
        let (l, r, _) = run(DelayParams {
            ceiling_db: -12.0,
            ..base
        });
        assert!(l.iter().chain(r.iter()).all(|v| v.abs() <= ceil + 1e-5));
    }

    #[test]
    fn time_slew_is_consistent_across_sample_rates() {
        let measure_progress = |sr: f32| -> f32 {
            let mut delay = Delay::new();
            delay.configure(sr);
            let mut l = vec![0.1_f32; 64];
            let mut r = vec![0.1_f32; 64];
            let p1 = DelayParams {
                time_s: 0.10,
                feedback: 0.0,
                mix: 0.5,
                damp: 0.0,
                ping_pong: false,
                output_db: 0.0,
                ceiling_db: 0.0,
            };
            delay.process(p1, &mut l, &mut r);
            let start = delay.samples;
            let frames_one_tau = (super::TIME_SLEW_TAU_S * sr).round() as usize;
            let mut l2 = vec![0.1_f32; frames_one_tau];
            let mut r2 = vec![0.1_f32; frames_one_tau];
            let p2 = DelayParams { time_s: 0.30, ..p1 };
            delay.process(p2, &mut l2, &mut r2);
            (delay.samples - start) / (delay.target - start)
        };
        let prog_48k = measure_progress(48_000.0);
        let prog_192k = measure_progress(192_000.0);
        let expected = 1.0 - (-1.0_f32).exp();
        assert!(
            (prog_48k - expected).abs() < 0.02,
            "48 kHz progress {prog_48k:.4} != {expected:.4}"
        );
        assert!(
            (prog_192k - expected).abs() < 0.02,
            "192 kHz progress {prog_192k:.4} != {expected:.4}"
        );
        assert!(
            (prog_48k - prog_192k).abs() < 0.01,
            "slew mismatch across sample rates: 48k={prog_48k:.4} vs 192k={prog_192k:.4}"
        );
    }

    #[test]
    fn process_mono_matches_non_ping_pong_stereo_and_mix_smooths() {
        let sr = 48_000.0;
        let mut stereo = Delay::new();
        stereo.configure(sr);
        let mut mono_d = Delay::new();
        mono_d.configure(sr);

        let params = DelayParams {
            time_s: 0.01,
            feedback: 0.45,
            mix: 0.5,
            damp: 0.25,
            ping_pong: false,
            output_db: 0.0,
            ceiling_db: 0.0,
        };
        let mut sl = vec![0.0f32; 2048];
        let mut sr_buf = vec![0.0f32; 2048];
        let mut m = vec![0.0f32; 2048];
        for i in 0..2048 {
            let v = if i < 64 {
                (i as f32 * 0.1).sin() * 0.5
            } else {
                0.0
            };
            sl[i] = v;
            sr_buf[i] = v;
            m[i] = v;
        }
        stereo.process(params, &mut sl, &mut sr_buf);
        mono_d.process_mono(params, &mut m);
        for i in 0..2048 {
            assert!(
                (sl[i] - m[i]).abs() < 1e-6,
                "mono vs stereo mismatch at {i}: {} vs {}",
                m[i],
                sl[i]
            );
        }

        // 实时跳变 mix 0.5 -> 0.0 应平滑过渡而非首样本阶跃
        let mut next_params = params;
        next_params.mix = 0.0;
        let mut tail = vec![0.0f32; 1024];
        mono_d.process_mono(next_params, &mut tail);
        let max_d1 = tail
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(max_d1 < 0.05, "live mix step caused click: max_d1={max_d1}");
    }
}
